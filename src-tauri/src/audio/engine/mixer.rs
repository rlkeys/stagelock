//! Mixer: volume, mute, solo and routing of each track to the physical outputs.
//!
//! The UI writes the settings to atomics, which the callback reads once per call: dragging a fader
//! does not fill the transport command queue. Changes are smoothed to avoid clicks.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use super::clock::SongId;
use super::timeline::Timeline;
use crate::audio::click::ClickTrack;
use crate::audio::loader::pcm::{Pcm, Sample};
use crate::audio::loader::{MAX_TRACKS, Song, Stem};

/// About +6 dB.
pub const MAX_GAIN: f32 = 2.0;
/// About +12 dB, to level songs recorded at different volumes.
pub const MAX_SONG_GAIN: f32 = 4.0;
const RAMP_MS: u32 = 10;
/// Fade of the tracks where the start or the end of a song was cut. Short enough to keep an attack.
const EDGE_MS: u32 = 2;

/// Destination of a track. Outputs are counted from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutputRoute {
    /// One output. Stereo tracks are summed and attenuated by 6 dB.
    Mono(u16),
    /// Stereo pair starting at this output, always even (0, 2, 4...). Mono tracks go to both sides.
    Pair(u16),
}

impl OutputRoute {
    /// Whether the output exists on a device with `channels` channels. On a mono device, the first
    /// pair is summed into the only output.
    pub fn exists_on(self, channels: usize) -> bool {
        match self {
            Self::Mono(channel) => usize::from(channel) < channels,
            Self::Pair(first) => usize::from(first) + 1 < channels || (first == 0 && channels == 1),
        }
    }

    /// Whether it uses this physical output.
    pub fn covers(self, channel: u16) -> bool {
        match self {
            Self::Mono(own) => own == channel,
            Self::Pair(first) => channel.checked_sub(first).is_some_and(|side| side < 2),
        }
    }

    pub fn is_valid(self) -> bool {
        match self {
            Self::Mono(_) => true,
            Self::Pair(first) => first % 2 == 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackSettings {
    /// Linear gain, from 0 to `MAX_GAIN`.
    pub gain: f32,
    /// Takes precedence over solo.
    pub muted: bool,
    /// If any track is soloed, only soloed tracks sound.
    pub solo: bool,
    pub output: OutputRoute,
}

impl TrackSettings {
    const MUTED: u64 = 1;
    const SOLO: u64 = 1 << 1;
    const PAIR: u64 = 1 << 2;
    const CHANNEL_SHIFT: u32 = 16;
    const GAIN_SHIFT: u32 = 32;

    fn pack(self) -> u64 {
        let (channel, pair) = match self.output {
            OutputRoute::Mono(channel) => (channel, 0),
            OutputRoute::Pair(first) => (first, Self::PAIR),
        };
        let muted = if self.muted { Self::MUTED } else { 0 };
        let solo = if self.solo { Self::SOLO } else { 0 };
        (u64::from(self.gain.to_bits()) << Self::GAIN_SHIFT)
            | (u64::from(channel) << Self::CHANNEL_SHIFT)
            | pair
            | solo
            | muted
    }

    fn unpack(packed: u64) -> Self {
        let channel = (packed >> Self::CHANNEL_SHIFT) as u16;
        Self {
            gain: f32::from_bits((packed >> Self::GAIN_SHIFT) as u32),
            muted: packed & Self::MUTED != 0,
            solo: packed & Self::SOLO != 0,
            output: if packed & Self::PAIR != 0 {
                OutputRoute::Pair(channel)
            } else {
                OutputRoute::Mono(channel)
            },
        }
    }
}

/// Track settings of a song, shared with the callback. Each track takes a single atomic, so its
/// settings are never read halfway through a change.
#[derive(Debug)]
pub struct MixControls {
    tracks: Box<[AtomicU64]>,
    /// `f32` bits. Multiplies the volume of every track.
    song_gain: AtomicU32,
}

impl MixControls {
    pub fn new(tracks: &[TrackSettings]) -> Self {
        Self {
            tracks: tracks.iter().map(|t| AtomicU64::new(t.pack())).collect(),
            song_gain: AtomicU32::new(1.0_f32.to_bits()),
        }
    }

    pub fn song_gain(&self) -> f32 {
        f32::from_bits(self.song_gain.load(Ordering::Relaxed))
    }

    pub fn set_song_gain(&self, gain: f32) {
        self.song_gain.store(gain.to_bits(), Ordering::Relaxed);
    }

    pub fn get(&self, index: usize) -> Option<TrackSettings> {
        let track = self.tracks.get(index)?;
        Some(TrackSettings::unpack(track.load(Ordering::Relaxed)))
    }

    /// Ignores tracks that do not exist.
    pub fn set(&self, index: usize, settings: TrackSettings) {
        if let Some(track) = self.tracks.get(index) {
            track.store(settings.pack(), Ordering::Relaxed);
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = TrackSettings> {
        self.tracks
            .iter()
            .map(|track| TrackSettings::unpack(track.load(Ordering::Relaxed)))
    }
}

/// Transition from one point of the song to another. By its end, the sound that precedes the
/// destination has already replaced what was playing: the first attack at the destination plays in
/// full and the timing does not change.
#[derive(Debug, Clone, Copy)]
pub struct Crossfade {
    /// Frame where the jump happens.
    pub at: u64,
    pub to: u64,
    /// Length, counted up to the jump.
    pub frames: u64,
    /// What sounds from the destination on.
    pub into: Hush,
}

impl Crossfade {
    /// Depends only on the position, not on the block size. Each side has its own gain.
    fn blend(&self, at: impl Fn(u64) -> f32, position: u64, before: f32, after: f32) -> f32 {
        let left = self.at.saturating_sub(position);
        let weight = (self.frames + 1).saturating_sub(left) as f32 / self.frames as f32;
        let incoming = self.to.checked_sub(left).map_or(0.0, &at);
        at(position) * (1.0 - weight) * before + incoming * weight * after
    }
}

/// How the tracks go silent while the operator holds a section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Silence {
    /// Tracks that go on sounding, one bit each.
    pub keep: u32,
    /// Frames the others take to come back. Zero: at once.
    pub rise: u32,
}

// Each track needs a bit in `Silence::keep`.
const _: () = assert!(MAX_TRACKS <= u32::BITS as usize);

/// What a hold does to the tracks now. The click of the show is never affected.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Hush {
    #[default]
    Open,
    Silent(Silence),
    /// Coming back, this many frames ago.
    Rising(Silence, u32),
}

impl Hush {
    pub fn advanced(self, frames: u64) -> Self {
        match self {
            Self::Rising(silence, done) => {
                let done = u64::from(done) + frames;
                match u32::try_from(done) {
                    Ok(done) if done < silence.rise => Self::Rising(silence, done),
                    _ => Self::Open,
                }
            }
            other => other,
        }
    }

    /// The hold is over: the tracks start to come back.
    pub fn lifted(self) -> Self {
        match self {
            Self::Silent(silence) if silence.rise > 0 => Self::Rising(silence, 0),
            Self::Silent(_) => Self::Open,
            other => other,
        }
    }

    /// As `lifted`, without a crossfade before it: takes at least this long, to avoid a pop.
    pub fn interrupted(self, rise: u32) -> Self {
        match self {
            Self::Silent(silence) => Self::Silent(Silence {
                rise: silence.rise.max(rise),
                ..silence
            })
            .lifted(),
            other => other,
        }
    }

    /// Gain of a track this many frames ahead.
    fn gain(self, track: usize, ahead: u32) -> f32 {
        let keeps = |silence: Silence| silence.keep.checked_shr(track as u32).unwrap_or(0) & 1 == 1;
        match self {
            Self::Silent(silence) if !keeps(silence) => 0.0,
            Self::Rising(silence, done) if !keeps(silence) => {
                let done = done.saturating_add(ahead).saturating_add(1);
                (done as f32 / silence.rise as f32).min(1.0)
            }
            _ => 1.0,
        }
    }
}

/// The cuts at the start and at the end of a song. `None`: the recording starts or ends there.
#[derive(Clone, Copy)]
struct Edges {
    start: Option<u64>,
    end: Option<u64>,
    /// Length of the fades, inside what was kept.
    frames: u64,
}

impl Edges {
    /// What was cut is silent, since a crossfade also reads what comes before its destination.
    fn gain(&self, position: u64) -> f32 {
        let rise = self.start.map_or(1.0, |start| {
            let done = (position + 1).saturating_sub(start).min(self.frames);
            done as f32 / self.frames as f32
        });
        let fall = self.end.map_or(1.0, |end| {
            end.saturating_sub(position).min(self.frames) as f32 / self.frames as f32
        });
        rise * fall
    }

    /// Whether a stretch plays as it is.
    fn spare(&self, from: u64, frames: u64) -> bool {
        self.start.is_none_or(|start| from >= start + self.frames)
            && self
                .end
                .is_none_or(|end| from + frames + self.frames <= end)
    }
}

/// How a stretch of a track is read.
#[derive(Clone, Copy)]
struct Passage {
    crossfade: Option<Crossfade>,
    hush: Hush,
    track: usize,
    /// `None` away from them.
    edges: Option<Edges>,
}

impl Passage {
    /// The recording as it is.
    fn is_plain(&self) -> bool {
        self.crossfade.is_none()
            && self.edges.is_none()
            && (self.hush == Hush::Open || self.before(0) == 1.0)
    }

    fn is_silent(&self) -> bool {
        let after = self
            .crossfade
            .map_or(0.0, |crossfade| self.after(&crossfade));
        matches!(self.hush, Hush::Silent(_)) && self.before(0) == 0.0 && after == 0.0
    }

    fn before(&self, ahead: u32) -> f32 {
        self.hush.gain(self.track, ahead)
    }

    fn after(&self, crossfade: &Crossfade) -> f32 {
        crossfade.into.gain(self.track, 0)
    }

    /// `ahead` is counted from the start of the stretch.
    fn sample(&self, at: impl Fn(u64) -> f32, position: u64, ahead: u32) -> f32 {
        let before = self.before(ahead);
        let at = |position| match &self.edges {
            Some(edges) => at(position) * edges.gain(position),
            None => at(position),
        };
        match &self.crossfade {
            Some(crossfade) => crossfade.blend(at, position, before, self.after(crossfade)),
            None => at(position) * before,
        }
    }
}

/// Silent past the end, since a stem may be shorter than the song.
fn stored(channel: &Pcm) -> impl Fn(u64) -> f32 {
    |frame| {
        let frame = usize::try_from(frame).ok();
        let sample = frame.and_then(|frame| channel.get(frame));
        sample.unwrap_or(0.0)
    }
}

/// Where the sound of a track comes from.
#[derive(Clone, Copy)]
enum Source<'a> {
    Stem(&'a Stem),
    Click(&'a ClickTrack),
}

/// Song prepared for the callback, with the mix state. Create and drop it outside the callback.
pub struct Deck {
    pub id: SongId,
    pub song: Arc<Song>,
    pub timeline: Arc<Timeline>,
    /// Where the song starts. Not zero if its start was cut.
    pub start: u64,
    /// Where the song ends.
    pub frames: u64,
    edges: Edges,
    controls: Arc<MixControls>,
    tracks: Vec<TrackMix>,
    click: Option<(Arc<ClickTrack>, TrackMix)>,
    /// Whatever its settings, the click does not sound.
    without_click: bool,
    /// Advances with what is mixed.
    pub hush: Hush,
    ramp_frames: u32,
}

impl Deck {
    pub fn new(
        id: SongId,
        song: Arc<Song>,
        controls: Arc<MixControls>,
        timeline: Arc<Timeline>,
        click: Option<Arc<ClickTrack>>,
    ) -> Self {
        let tracks = controls.iter().map(TrackMix::new).collect();
        let click = click.and_then(|click| {
            let mix = TrackMix::new(click.controls.get(0)?);
            Some((click, mix))
        });
        let ramp_frames = (song.sample_rate * RAMP_MS / 1000).max(1);
        let recorded = song.frames() as u64;
        let kept = timeline.kept(recorded);
        let mut deck = Self {
            id,
            start: kept.start,
            frames: kept.end,
            edges: Edges {
                start: Some(kept.start).filter(|start| *start > 0),
                end: Some(kept.end).filter(|end| *end < recorded),
                frames: u64::from(song.sample_rate * EDGE_MS / 1000).max(1),
            },
            song,
            timeline,
            controls,
            tracks,
            click,
            without_click: false,
            hush: Hush::Open,
            ramp_frames,
        };
        deck.read_controls();
        deck.skip_ramps();
        deck
    }

    /// Reads the current settings. Call once at the start of each callback.
    pub fn read_controls(&mut self) {
        let click = self.click.as_mut();
        let click = click.and_then(|(click, mix)| Some((mix, click.controls.get(0)?)));
        let any_solo = self.controls.iter().any(|track| track.solo)
            || click.as_ref().is_some_and(|(_, settings)| settings.solo);
        let song_gain = self.controls.song_gain();
        let tracks = self.tracks.iter_mut().zip(self.controls.iter());
        let tracks = tracks.map(|(track, settings)| (track, settings, song_gain));
        // The click is not part of the recording: it sounds the same in every song.
        let click_gain = if self.without_click { 0.0 } else { 1.0 };
        let click = click.map(|(track, settings)| (track, settings, click_gain));
        for (track, settings, song_gain) in tracks.chain(click) {
            let audible = !settings.muted && (settings.solo || !any_solo);
            track.wanted_gain = if audible {
                settings.gain * song_gain
            } else {
                0.0
            };
            track.wanted_output = settings.output;
            track.aim(self.ramp_frames);
        }
    }

    /// Silences the click from here on: another song now gives the tempo.
    pub fn leave_click(&mut self) {
        self.without_click = true;
        self.read_controls();
    }

    /// Applies the settings immediately. Use only in silence.
    pub fn skip_ramps(&mut self) {
        let click = self.click.as_mut().map(|(_, mix)| mix);
        for track in self.tracks.iter_mut().chain(click) {
            track.skip_ramp();
        }
    }

    /// Adds the tracks to `run`, interleaved in `channels` channels, from song frame `start` on.
    /// The run must not go past the end of the crossfade, if there is one.
    pub fn mix(
        &mut self,
        start: usize,
        run: &mut [f32],
        channels: usize,
        crossfade: Option<Crossfade>,
    ) {
        let hush = self.hush;
        let frames = run.len().checked_div(channels).unwrap_or(0) as u64;
        let edges = self.edges;
        // A crossfade also reads from somewhere else.
        let away = crossfade.is_none() && edges.spare(start as u64, frames);
        let edges = (!away).then_some(edges);
        for (index, (track, stem)) in self.tracks.iter_mut().zip(&self.song.stems).enumerate() {
            let stem = Source::Stem(stem);
            let passage = Passage {
                crossfade,
                hush,
                track: index,
                edges,
            };
            track.mix(stem, start, run, channels, passage, self.ramp_frames);
        }
        if let Some((click, track)) = &mut self.click {
            let click = Source::Click(click);
            let passage = Passage {
                crossfade: crossfade.map(|crossfade| Crossfade {
                    into: Hush::Open,
                    ..crossfade
                }),
                hush: Hush::Open,
                track: 0,
                edges: None,
            };
            track.mix(click, start, run, channels, passage, self.ramp_frames);
        }
        self.hush = hush.advanced(frames);
    }
}

struct TrackMix {
    /// Output in use. Only changes while the track is silent.
    output: OutputRoute,
    /// Gain applied to the last frame.
    gain: f32,
    /// End of the current ramp, `remaining` frames away.
    goal: f32,
    step: f32,
    remaining: u32,
    wanted_gain: f32,
    wanted_output: OutputRoute,
}

impl TrackMix {
    fn new(settings: TrackSettings) -> Self {
        Self {
            output: settings.output,
            gain: 0.0,
            goal: 0.0,
            step: 0.0,
            remaining: 0,
            wanted_gain: 0.0,
            wanted_output: settings.output,
        }
    }

    /// Starts the ramp towards the wanted settings. To change outputs, it goes to silence first.
    fn aim(&mut self, ramp_frames: u32) {
        if self.gain == 0.0 {
            self.output = self.wanted_output;
        }
        let goal = if self.output == self.wanted_output {
            self.wanted_gain
        } else {
            0.0
        };
        if goal != self.goal {
            self.goal = goal;
            self.step = (goal - self.gain) / ramp_frames as f32;
            self.remaining = ramp_frames;
        }
    }

    fn skip_ramp(&mut self) {
        self.output = self.wanted_output;
        self.goal = self.wanted_gain;
        self.gain = self.goal;
        self.remaining = 0;
    }

    fn mix(
        &mut self,
        source: Source<'_>,
        mut start: usize,
        mut run: &mut [f32],
        channels: usize,
        mut passage: Passage,
        ramp_frames: u32,
    ) {
        while !run.is_empty() {
            let available = run.len() / channels;
            let frames = if self.remaining > 0 {
                available.min(self.remaining as usize)
            } else {
                available
            };
            if frames == 0 {
                return;
            }
            let Some((segment, tail)) = run.split_at_mut_checked(frames * channels) else {
                return;
            };
            self.add(source, start, segment, channels, passage);
            if self.remaining > 0 {
                self.remaining = self.remaining.saturating_sub(frames as u32);
                self.gain = self.gain_at(self.remaining);
                if self.remaining == 0 {
                    // If this was the silence before an output change, starts the ramp back up.
                    self.aim(ramp_frames);
                }
            }
            passage.hush = passage.hush.advanced(frames as u64);
            start = start.saturating_add(frames);
            run = tail;
        }
    }

    /// Computed from the end of the ramp: it accumulates no error and does not depend on block
    /// size.
    fn gain_at(&self, remaining: u32) -> f32 {
        self.goal - self.step * remaining as f32
    }

    /// Adds a stretch that does not go past the end of the ramp.
    fn add(
        &self,
        source: Source<'_>,
        start: usize,
        segment: &mut [f32],
        channels: usize,
        passage: Passage,
    ) {
        // An output the device does not have stays silent: diverting the guide or click to another
        // one could send them to the audience.
        let silent = (self.remaining == 0 && self.gain == 0.0) || passage.is_silent();
        if !self.output.exists_on(channels) || silent {
            return;
        }
        let positions = (start as u64..).zip(0_u32..);
        let stem = match source {
            Source::Stem(stem) => stem,
            Source::Click(click) => {
                let samples = positions.map(|(position, ahead)| {
                    let sample = passage.sample(|at| click.sample(at), position, ahead);
                    (sample, sample)
                });
                self.write(segment, channels, samples);
                return;
            }
        };
        let Some(left) = stem.channels.first() else {
            return;
        };
        let right = stem.channels.get(1).unwrap_or(left);
        if !passage.is_plain() {
            let samples = positions.map(|(position, ahead)| {
                (
                    passage.sample(stored(left), position, ahead),
                    passage.sample(stored(right), position, ahead),
                )
            });
            self.write(segment, channels, samples);
            return;
        }
        // The type is resolved here, once per stretch, and not at every sample.
        match (left, right) {
            (Pcm::Packed(left), Pcm::Packed(right)) => {
                self.write_stored(segment, channels, start, left, right);
            }
            (Pcm::Float(left), Pcm::Float(right)) => {
                self.write_stored(segment, channels, start, left, right);
            }
            (Pcm::Packed(left), Pcm::Float(right)) => {
                self.write_stored(segment, channels, start, left, right);
            }
            (Pcm::Float(left), Pcm::Packed(right)) => {
                self.write_stored(segment, channels, start, left, right);
            }
        }
    }

    fn write_stored(
        &self,
        segment: &mut [f32],
        channels: usize,
        start: usize,
        left: &[impl Sample],
        right: &[impl Sample],
    ) {
        // A stem shorter than the song may have ended already.
        let left = left.get(start..).unwrap_or_default().iter();
        let right = right.get(start..).unwrap_or_default().iter();
        let samples = left.zip(right);
        let samples = samples.map(|(left, right)| (left.value(), right.value()));
        self.write(segment, channels, samples);
    }

    /// Adds the (left, right) samples to the track's outputs, with its gain.
    fn write(
        &self,
        segment: &mut [f32],
        channels: usize,
        samples: impl Iterator<Item = (f32, f32)>,
    ) {
        let mut remaining = self.remaining;
        let frames = segment.chunks_exact_mut(channels).zip(samples);
        let frames = frames.map(|(frame, (left, right))| {
            remaining = remaining.saturating_sub(1);
            let gain = self.gain_at(remaining);
            (frame, left * gain, right * gain)
        });
        match self.output {
            OutputRoute::Pair(first) if channels > 1 => {
                let first = usize::from(first);
                for (frame, left, right) in frames {
                    if let Some([out_left, out_right]) = frame.get_mut(first..first + 2) {
                        *out_left += left;
                        *out_right += right;
                    }
                }
            }
            OutputRoute::Mono(channel) | OutputRoute::Pair(channel) => {
                for (frame, left, right) in frames {
                    if let Some(out) = frame.get_mut(usize::from(channel)) {
                        *out += (left + right) * 0.5;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::OutputRoute::{Mono, Pair};
    use super::*;
    use crate::audio::loader::pcm::stored;

    const RATE: u32 = 48_000;
    const RAMP: usize = 480;

    fn to(output: OutputRoute) -> TrackSettings {
        TrackSettings {
            gain: 1.0,
            muted: false,
            solo: false,
            output,
        }
    }

    /// Each track is a list of channels with a constant value.
    fn deck(tracks: &[(&[f32], TrackSettings)]) -> Deck {
        let stems = tracks.iter().map(|(values, _)| Stem {
            name: String::new(),
            channels: values
                .iter()
                .map(|&v| Pcm::Float(vec![v; 10_000]))
                .collect(),
            unknown_delay: false,
        });
        let song = Song {
            sample_rate: RATE,
            stems: stems.collect(),
            rejected_files: Vec::new(),
            pin: Default::default(),
        };
        let settings: Vec<_> = tracks.iter().map(|(_, settings)| *settings).collect();
        Deck::new(
            SongId::FIRST,
            Arc::new(song),
            Arc::new(MixControls::new(&settings)),
            Arc::default(),
            None,
        )
    }

    fn render(deck: &mut Deck, frames: usize, channels: usize) -> Vec<f32> {
        let mut out = vec![0.0; frames * channels];
        deck.read_controls();
        deck.mix(0, &mut out, channels, None);
        out
    }

    fn channel(out: &[f32], channels: usize, index: usize) -> Vec<f32> {
        out.chunks(channels).map(|frame| frame[index]).collect()
    }

    fn largest_step(samples: &[f32]) -> f32 {
        samples
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max)
    }

    #[test]
    fn settings_survive_being_packed() {
        for output in [Mono(0), Mono(u16::MAX), Pair(0), Pair(62)] {
            for (muted, solo) in [(false, false), (true, false), (false, true), (true, true)] {
                let settings = TrackSettings {
                    gain: 0.123,
                    muted,
                    solo,
                    output,
                };
                assert_eq!(TrackSettings::unpack(settings.pack()), settings);
            }
        }
    }

    #[test]
    fn uses_the_json_format_expected_from_the_ui() {
        let json = serde_json::json!({
            "gain": 1.0, "muted": false, "solo": false, "output": { "pair": 0 }
        });
        assert_eq!(serde_json::to_value(to(Pair(0))).expect("JSON"), json);
        let mono = serde_json::from_str::<OutputRoute>(r#"{"mono":2}"#);
        assert_eq!(mono.expect("route"), Mono(2));
    }

    #[test]
    fn each_track_reaches_only_its_own_outputs() {
        let tracks: [(&[f32], _); 3] = [
            (&[0.1, 0.2], to(Pair(0))),
            (&[0.3], to(Mono(2))),
            (&[0.4], to(Mono(3))),
        ];
        for channels in [1, 2, 4, 8, 32] {
            let out = render(&mut deck(&tracks), 4, channels);
            let mut expected = vec![0.0; channels];
            if channels == 1 {
                expected[0] = (0.1 + 0.2) * 0.5;
            } else {
                for (out, value) in expected.iter_mut().zip([0.1, 0.2, 0.3, 0.4]) {
                    *out = value;
                }
            }
            for frame in out.chunks(channels) {
                assert_eq!(frame, expected, "{channels} channels");
            }
        }
    }

    #[test]
    fn converts_between_mono_and_stereo() {
        let out = render(
            &mut deck(&[(&[0.5, 0.25], to(Mono(1))), (&[0.5], to(Pair(2)))]),
            1,
            4,
        );
        assert_eq!(out, [0.0, 0.375, 0.5, 0.5]);
    }

    #[test]
    fn mute_wins_over_solo_and_solo_silences_the_others() {
        // (mute, solo) of each track and which ones should sound.
        for (flags, audible) in [
            ([(false, false), (false, false)], [true, true]),
            ([(true, false), (false, false)], [false, true]),
            ([(false, true), (false, false)], [true, false]),
            ([(false, true), (false, true)], [true, true]),
            ([(true, true), (false, false)], [false, false]),
        ] {
            let track = |index: usize| TrackSettings {
                muted: flags[index].0,
                solo: flags[index].1,
                ..to(Mono(index as u16))
            };
            let out = render(&mut deck(&[(&[1.0], track(0)), (&[1.0], track(1))]), 1, 2);
            assert_eq!([out[0] == 1.0, out[1] == 1.0], audible, "{flags:?}");
        }
    }

    #[test]
    fn sounds_the_same_however_the_channels_are_stored() {
        let wave = |step: usize| -> Vec<f32> {
            let samples = (0..2000).map(|n| (n * step % 4096) as f32 / 4096.0 - 0.5);
            samples.collect()
        };
        let (left, right) = (wave(7), wave(31));
        let render = |channels: Vec<Pcm>| {
            let song = Song {
                sample_rate: RATE,
                stems: vec![Stem {
                    name: String::new(),
                    channels,
                    unknown_delay: false,
                }],
                rejected_files: Vec::new(),
                pin: Default::default(),
            };
            let controls = Arc::new(MixControls::new(&[to(Pair(0))]));
            let song = Arc::new(song);
            let mut deck = Deck::new(SongId::FIRST, song, controls, Arc::default(), None);
            // Past the end of the song and, in the second one, during a jump.
            let mut out = vec![0.0; 2 * 1500 + 2 * 100];
            let (plain, jump) = out.split_at_mut(2 * 1500);
            let crossfade = Crossfade {
                at: 1100,
                to: 200,
                frames: 100,
                into: Hush::Open,
            };
            assert_no_alloc::assert_no_alloc(|| {
                deck.mix(700, plain, 2, None);
                deck.mix(1000, jump, 2, Some(crossfade));
            });
            out
        };
        let float = |samples: &[f32]| Pcm::Float(samples.to_vec());

        let expected = render(vec![float(&left), float(&right)]);

        assert_eq!(expected[..2], [left[700], right[700]]);
        assert!(render(vec![stored(&left), stored(&right)]) == expected);
        assert!(render(vec![stored(&left), float(&right)]) == expected);
        assert!(render(vec![float(&left), stored(&right)]) == expected);
    }

    #[test]
    fn changes_are_smooth_and_reach_the_exact_value() {
        let mut deck = deck(&[(&[1.0], to(Mono(0))), (&[0.0], to(Mono(0)))]);
        let mut out = render(&mut deck, 10, 1);
        for (settings, expected) in [
            (
                TrackSettings {
                    gain: 0.3,
                    ..to(Mono(0))
                },
                0.3,
            ),
            (
                TrackSettings {
                    muted: true,
                    ..to(Mono(0))
                },
                0.0,
            ),
            (to(Mono(0)), 1.0),
        ] {
            deck.controls.set(0, settings);
            // Also changes its mind halfway through the ramp.
            out.extend(render(&mut deck, 100, 1));
            deck.controls.set(0, to(Mono(0)));
            out.extend(render(&mut deck, 77, 1));
            deck.controls.set(0, settings);
            out.extend(render(&mut deck, RAMP, 1));
            assert_eq!(out.last(), Some(&expected));
        }
        deck.controls.set(
            1,
            TrackSettings {
                solo: true,
                ..to(Mono(0))
            },
        );
        out.extend(render(&mut deck, RAMP, 1));
        assert_eq!(out.last(), Some(&0.0));

        let step = largest_step(&out);
        assert!(step <= 1.01 / RAMP as f32, "step of {step}");
    }

    #[test]
    fn the_volume_of_the_song_changes_every_track_smoothly() {
        let half = TrackSettings {
            gain: 0.5,
            ..to(Mono(1))
        };
        let mut deck = deck(&[(&[0.1], to(Mono(0))), (&[0.1], half)]);
        let mut out = render(&mut deck, 10, 2);
        deck.controls.set_song_gain(4.0);
        out.extend(render(&mut deck, RAMP, 2));

        assert_eq!(out[..2], [0.1, 0.05]);
        assert_eq!(out[out.len() - 2..], [0.4, 0.2]);
        assert!(largest_step(&channel(&out, 2, 0)) <= 0.303 / RAMP as f32);
    }

    #[test]
    fn rerouting_fades_out_before_fading_in_elsewhere() {
        let mut deck = deck(&[(&[1.0], to(Mono(0)))]);
        render(&mut deck, 10, 2);
        deck.controls.set(0, to(Mono(1)));
        let out = render(&mut deck, 2 * RAMP, 2);

        let (old, new) = (channel(&out, 2, 0), channel(&out, 2, 1));
        assert!(old[0] > 0.99);
        assert_eq!(old[RAMP - 1..], vec![0.0; RAMP + 1]);
        assert_eq!(new[..RAMP], vec![0.0; RAMP]);
        assert_eq!(new[2 * RAMP - 1], 1.0);
        for side in [old, new] {
            assert!(largest_step(&side) <= 1.01 / RAMP as f32);
        }
    }

    #[test]
    fn moving_a_fader_does_not_delay_a_route_change() {
        let mut deck = deck(&[(&[1.0], to(Mono(0)))]);
        render(&mut deck, 10, 2);
        let mut out = Vec::new();
        for i in 0..RAMP / 10 {
            let gain = 1.0 - i as f32 / 1000.0;
            deck.controls.set(
                0,
                TrackSettings {
                    gain,
                    ..to(Mono(1))
                },
            );
            out = render(&mut deck, 10, 2);
        }
        assert_eq!(out[out.len() - 2..], [0.0, 0.0]);
        assert!(render(&mut deck, 10, 2)[19] > 0.0);
    }
}
