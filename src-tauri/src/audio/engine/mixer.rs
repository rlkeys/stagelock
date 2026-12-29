//! Mixer: volume, mute, solo e roteamento de cada pista para as saídas físicas.
//!
//! A UI escreve os ajustes em atômicos, que a callback lê uma vez por chamada: arrastar um fader não
//! ocupa a fila de comandos do transporte. As mudanças são suavizadas para não gerar cliques.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use super::clock::SongId;
use super::timeline::Timeline;
use crate::audio::click::ClickTrack;
use crate::audio::loader::{Song, Stem};

/// Cerca de +6 dB.
pub const MAX_GAIN: f32 = 2.0;
const RAMP_MS: u32 = 10;

/// Destino de uma pista. As saídas são contadas a partir de 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutputRoute {
    /// Uma saída. Pistas estéreo são somadas e atenuadas em 6 dB.
    Mono(u16),
    /// Par estéreo que começa nesta saída, sempre par (0, 2, 4...). Pistas mono vão para os dois
    /// lados.
    Pair(u16),
}

impl OutputRoute {
    /// Se a saída existe em um dispositivo com `channels` canais. Em um dispositivo mono, o primeiro
    /// par é somado na única saída.
    pub fn exists_on(self, channels: usize) -> bool {
        match self {
            Self::Mono(channel) => usize::from(channel) < channels,
            Self::Pair(first) => usize::from(first) + 1 < channels || (first == 0 && channels == 1),
        }
    }

    /// Se usa esta saída física.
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
    /// Ganho linear, de 0 a `MAX_GAIN`.
    pub gain: f32,
    /// Prevalece sobre o solo.
    pub muted: bool,
    /// Havendo alguma pista em solo, só elas soam.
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

/// Ajustes das pistas de uma música, compartilhados com a callback. Cada pista ocupa um só atômico,
/// para que seus ajustes nunca sejam lidos pela metade.
#[derive(Debug)]
pub struct MixControls(Box<[AtomicU64]>);

impl MixControls {
    pub fn new(tracks: &[TrackSettings]) -> Self {
        Self(tracks.iter().map(|t| AtomicU64::new(t.pack())).collect())
    }

    pub fn get(&self, index: usize) -> Option<TrackSettings> {
        let track = self.0.get(index)?;
        Some(TrackSettings::unpack(track.load(Ordering::Relaxed)))
    }

    /// Ignora pistas inexistentes.
    pub fn set(&self, index: usize, settings: TrackSettings) {
        if let Some(track) = self.0.get(index) {
            track.store(settings.pack(), Ordering::Relaxed);
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = TrackSettings> {
        self.0
            .iter()
            .map(|track| TrackSettings::unpack(track.load(Ordering::Relaxed)))
    }
}

/// Passagem de um ponto a outro da música. Ao fim dela, o som que antecede o destino já substituiu o
/// que tocava: o primeiro ataque do destino soa inteiro e o tempo não muda.
#[derive(Debug, Clone, Copy)]
pub struct Crossfade {
    /// Frame em que o salto ocorre.
    pub at: u64,
    pub to: u64,
    /// Duração, contada até o salto.
    pub frames: u64,
}

impl Crossfade {
    /// Depende só da posição, e não do tamanho dos blocos.
    fn blend(&self, at: impl Fn(u64) -> f32, position: u64) -> f32 {
        let left = self.at.saturating_sub(position);
        let weight = (self.frames + 1).saturating_sub(left) as f32 / self.frames as f32;
        let incoming = self.to.checked_sub(left).map_or(0.0, &at);
        at(position) * (1.0 - weight) + incoming * weight
    }

    fn sample(&self, channel: &[f32], position: u64) -> f32 {
        let at = |frame| {
            let frame = usize::try_from(frame).ok();
            let sample = frame.and_then(|frame| channel.get(frame));
            sample.copied().unwrap_or(0.0)
        };
        self.blend(at, position)
    }
}

/// De onde vem o som de uma pista.
#[derive(Clone, Copy)]
enum Source<'a> {
    Stem(&'a Stem),
    Click(&'a ClickTrack),
}

/// Música preparada para a callback, com o estado da mixagem. Criar e descartar fora dela.
pub struct Deck {
    pub id: SongId,
    pub song: Arc<Song>,
    pub timeline: Arc<Timeline>,
    /// Duração da música.
    pub frames: u64,
    controls: Arc<MixControls>,
    tracks: Vec<TrackMix>,
    click: Option<(Arc<ClickTrack>, TrackMix)>,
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
        let mut deck = Self {
            id,
            frames: song.frames() as u64,
            song,
            timeline,
            controls,
            tracks,
            click,
            ramp_frames,
        };
        deck.read_controls();
        deck.skip_ramps();
        deck
    }

    /// Lê os ajustes atuais. Chamar uma vez no início de cada callback.
    pub fn read_controls(&mut self) {
        let click = self.click.as_mut();
        let click = click.and_then(|(click, mix)| Some((mix, click.controls.get(0)?)));
        let any_solo = self.controls.iter().any(|track| track.solo)
            || click.as_ref().is_some_and(|(_, settings)| settings.solo);
        let tracks = self.tracks.iter_mut().zip(self.controls.iter());
        for (track, settings) in tracks.chain(click) {
            let audible = !settings.muted && (settings.solo || !any_solo);
            track.wanted_gain = if audible { settings.gain } else { 0.0 };
            track.wanted_output = settings.output;
            track.aim(self.ramp_frames);
        }
    }

    /// Aplica os ajustes de imediato. Usar só em silêncio.
    pub fn skip_ramps(&mut self) {
        let click = self.click.as_mut().map(|(_, mix)| mix);
        for track in self.tracks.iter_mut().chain(click) {
            track.skip_ramp();
        }
    }

    /// Soma as pistas em `run`, intercalado em `channels` canais, a partir do frame `start` da
    /// música. O trecho não pode ultrapassar o fim do crossfade, se houver.
    pub fn mix(
        &mut self,
        start: usize,
        run: &mut [f32],
        channels: usize,
        crossfade: Option<Crossfade>,
    ) {
        for (track, stem) in self.tracks.iter_mut().zip(&self.song.stems) {
            let stem = Source::Stem(stem);
            track.mix(stem, start, run, channels, crossfade, self.ramp_frames);
        }
        if let Some((click, track)) = &mut self.click {
            let click = Source::Click(click);
            track.mix(click, start, run, channels, crossfade, self.ramp_frames);
        }
    }
}

struct TrackMix {
    /// Saída em uso. Só muda com a pista em silêncio.
    output: OutputRoute,
    /// Ganho aplicado ao último frame.
    gain: f32,
    /// Fim da rampa atual, a `remaining` frames de distância.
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

    /// Inicia a rampa rumo aos ajustes desejados. Para trocar de saída, vai antes ao silêncio.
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
        crossfade: Option<Crossfade>,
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
            self.add(source, start, segment, channels, crossfade);
            if self.remaining > 0 {
                self.remaining = self.remaining.saturating_sub(frames as u32);
                self.gain = self.gain_at(self.remaining);
                if self.remaining == 0 {
                    // Se era o silêncio antes de uma troca de saída, começa a rampa de volta.
                    self.aim(ramp_frames);
                }
            }
            start = start.saturating_add(frames);
            run = tail;
        }
    }

    /// Calculado a partir do fim da rampa: não acumula erro nem depende do tamanho dos blocos.
    fn gain_at(&self, remaining: u32) -> f32 {
        self.goal - self.step * remaining as f32
    }

    /// Soma um trecho que não ultrapassa o fim da rampa.
    fn add(
        &self,
        source: Source<'_>,
        start: usize,
        segment: &mut [f32],
        channels: usize,
        crossfade: Option<Crossfade>,
    ) {
        // Uma saída que o dispositivo não tem fica em silêncio: desviar a guia ou o click para
        // outra poderia mandá-los ao público.
        if !self.output.exists_on(channels) || (self.remaining == 0 && self.gain == 0.0) {
            return;
        }
        let stem = match source {
            Source::Stem(stem) => stem,
            Source::Click(click) => {
                let samples = (start as u64..).map(|position| {
                    let sample = match crossfade {
                        Some(crossfade) => crossfade.blend(|at| click.sample(at), position),
                        None => click.sample(position),
                    };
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
        if let Some(crossfade) = crossfade {
            let samples = (start as u64..).map(|position| {
                (
                    crossfade.sample(left, position),
                    crossfade.sample(right, position),
                )
            });
            self.write(segment, channels, samples);
            return;
        }
        // Um stem mais curto que a música já pode ter terminado.
        let left = left.get(start..).unwrap_or_default();
        let right = right.get(start..).unwrap_or_default();
        let samples = left.iter().copied().zip(right.iter().copied());
        self.write(segment, channels, samples);
    }

    /// Soma as amostras (esquerda, direita) nas saídas da pista, com o ganho dela.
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

    /// Cada pista é uma lista de canais com valor constante.
    fn deck(tracks: &[(&[f32], TrackSettings)]) -> Deck {
        let stems = tracks.iter().map(|(values, _)| Stem {
            name: String::new(),
            channels: values.iter().map(|&value| vec![value; 10_000]).collect(),
            unknown_delay: false,
        });
        let song = Song {
            sample_rate: RATE,
            stems: stems.collect(),
            rejected_files: Vec::new(),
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
        assert_eq!(mono.expect("rota"), Mono(2));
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
                assert_eq!(frame, expected, "{channels} canais");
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
        // (mute, solo) de cada pista e quais devem soar.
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
            // Também muda de ideia no meio da rampa.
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
        assert!(step <= 1.01 / RAMP as f32, "salto de {step}");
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
