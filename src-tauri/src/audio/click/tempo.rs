//! Tempo map of a song and the position of each beat, in frames.
//!
//! Computed outside the callback, which only looks up the finished table.

use serde::{Deserialize, Serialize};

use crate::audio::engine::timeline::{Kept, close_frames};
use crate::message::{Explain, Message};

const BPM: std::ops::RangeInclusive<f64> = 20.0..=400.0;
const MAX_BEATS: u32 = 32;
const UNITS: [u32; 5] = [1, 2, 4, 8, 16];

/// Tempo of the song. Stems are never stretched: the click adapts to them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TempoMap {
    /// Frame of the first beat of bar 0. There is no click before it, only silence or a pickup.
    pub first_beat: u64,
    /// In order. The first one is at the start of bar 0.
    pub changes: Vec<TempoChange>,
}

/// Tempo and time signature that apply from a given beat on.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TempoChange {
    /// Counted from 0.
    pub bar: u32,
    /// Beat of the bar, counted from 0. The time signature can only change on beat 0.
    #[serde(default)]
    pub beat: u32,
    /// Quarter notes per minute, whatever the time signature.
    pub bpm: f64,
    /// Numerator of the time signature: beats per bar.
    pub beats: u32,
    /// Denominator of the time signature: the note value of each beat.
    pub unit: u32,
    /// The tempo moves gradually to that of the next change, at a constant rate over time.
    #[serde(default)]
    pub gradual: bool,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum TempoError {
    #[error("the tempo map must start at the first bar")]
    Start,
    #[error("the tempo changes are out of order")]
    Order,
    #[error("the tempo must be between {} and {} BPM", BPM.start(), BPM.end())]
    Bpm,
    #[error("the time signature is not valid")]
    Signature,
    #[error("the time signature can only change at the start of a bar")]
    SignatureInsideBar,
    #[error("there is a tempo change on a beat the bar does not have")]
    NoBeat,
    #[error("a gradual change is missing its final tempo")]
    OpenRamp,
    #[error("the first beat is outside the song")]
    OutOfSong,
}

impl Explain for TempoError {
    fn explain(&self) -> Message {
        match self {
            Self::Start => Message::new("tempo.start", self),
            Self::Order => Message::new("tempo.order", self),
            Self::Bpm => Message::new("tempo.bpm", self)
                .with("min", BPM.start())
                .with("max", BPM.end()),
            Self::Signature => Message::new("tempo.signature", self),
            Self::SignatureInsideBar => Message::new("tempo.signatureInsideBar", self),
            Self::NoBeat => Message::new("tempo.noBeat", self),
            Self::OpenRamp => Message::new("tempo.openRamp", self),
            Self::OutOfSong => Message::new("tempo.outOfSong", self),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Beat {
    pub frame: u64,
    /// First beat of the bar.
    pub strong: bool,
}

/// Beats and bars of a song, in order.
#[derive(Debug)]
pub struct BeatGrid {
    beats: Box<[Beat]>,
    /// Start of each bar. The last one may be the very end of the song.
    bars: Box<[u64]>,
}

/// Section between two changes.
struct Section {
    change: TempoChange,
    /// Seconds since the first beat.
    start: f64,
    /// Tempo slope, in BPM per second.
    slope: f64,
}

impl Section {
    fn new(change: TempoChange, next: Option<&TempoChange>, start: f64) -> Self {
        let mut section = Self {
            change,
            start,
            slope: 0.0,
        };
        if let Some(next) = next.filter(|_| change.gradual) {
            let duration = 120.0 * section.quarters(next.bar, next.beat) / (change.bpm + next.bpm);
            section.slope = (next.bpm - change.bpm) / duration;
        }
        section
    }

    /// Quarter notes from the start of the section to a beat.
    fn quarters(&self, bar: u32, beat: u32) -> f64 {
        let change = &self.change;
        let bars = f64::from(bar) - f64::from(change.bar);
        let beats = bars * f64::from(change.beats) + f64::from(beat) - f64::from(change.beat);
        beats * 4.0 / f64::from(change.unit)
    }

    /// Time of a beat. Always computed from the start of the section, so errors do not accumulate.
    fn time(&self, bar: u32, beat: u32) -> f64 {
        let quarters = self.quarters(bar, beat);
        let bpm = self.change.bpm;
        // Root of slope/2·t² + bpm·t = 60·quarters, in the form that also holds for a zero slope.
        let root = (bpm * bpm + 120.0 * self.slope * quarters).max(0.0).sqrt();
        self.start + 120.0 * quarters / (bpm + root)
    }
}

impl TempoChange {
    fn at(&self) -> (u32, u32) {
        (self.bar, self.beat)
    }
}

impl TempoMap {
    fn check(&self) -> Result<(), TempoError> {
        if self
            .changes
            .first()
            .is_none_or(|change| change.at() != (0, 0))
        {
            return Err(TempoError::Start);
        }
        if self
            .changes
            .windows(2)
            .any(|pair| pair[0].at() >= pair[1].at())
        {
            return Err(TempoError::Order);
        }
        for change in &self.changes {
            // NaN is out of range too.
            if !BPM.contains(&change.bpm) {
                return Err(TempoError::Bpm);
            }
            if !(1..=MAX_BEATS).contains(&change.beats) || !UNITS.contains(&change.unit) {
                return Err(TempoError::Signature);
            }
        }
        for pair in self.changes.windows(2) {
            let (previous, change) = (&pair[0], &pair[1]);
            if change.beat == 0 {
                continue;
            }
            if (change.beats, change.unit) != (previous.beats, previous.unit) {
                return Err(TempoError::SignatureInsideBar);
            }
            if change.beat >= change.beats {
                return Err(TempoError::NoBeat);
            }
        }
        if self.changes.last().is_some_and(|change| change.gradual) {
            return Err(TempoError::OpenRamp);
        }
        Ok(())
    }
}

impl BeatGrid {
    /// `map_rate` is the rate used to count the first beat; zero if it is the song's.
    pub fn new(
        map: &TempoMap,
        map_rate: u32,
        song_frames: u64,
        sample_rate: u32,
    ) -> Result<Self, TempoError> {
        map.check()?;
        let rate = f64::from(sample_rate);
        let map_rate = if map_rate == 0 { sample_rate } else { map_rate };
        let first = map.first_beat as f64 * rate / f64::from(map_rate);
        // The only rounding.
        let frame = |time: f64| (first + time * rate).round() as u64;
        if frame(0.0) >= song_frames {
            return Err(TempoError::OutOfSong);
        }

        let mut beats = Vec::new();
        let mut bars = Vec::new();
        let mut start = 0.0;
        let mut changes = map.changes.iter().peekable();
        'song: while let Some(&change) = changes.next() {
            let next = changes.peek().copied();
            let section = Section::new(change, next, start);
            let (mut bar, mut beat) = change.at();
            while next.is_none_or(|next| (bar, beat) < next.at()) {
                let frame = frame(section.time(bar, beat));
                if beat == 0 && frame <= song_frames {
                    bars.push(frame);
                }
                if frame >= song_frames {
                    break 'song;
                }
                beats.push(Beat {
                    frame,
                    strong: beat == 0,
                });
                beat += 1;
                if beat == change.beats {
                    (bar, beat) = (bar + 1, 0);
                }
            }
            if let Some(next) = next {
                start = section.time(next.bar, next.beat);
            }
        }
        Ok(Self {
            beats: beats.into(),
            bars: bars.into(),
        })
    }

    /// Only what plays of a song whose start or end was cut. The bars are the same ones.
    pub fn within(mut self, kept: Kept, song_frames: u64, sample_rate: u32) -> Self {
        let close = close_frames(sample_rate);
        let Kept { start, end } = kept;
        let after = |frame: u64| start == 0 || frame + close >= start;
        let beats = self
            .beats
            .iter()
            .filter(|beat| after(beat.frame) && (end >= song_frames || beat.frame + close < end));
        let beats = beats.map(|beat| Beat {
            frame: beat.frame.max(start),
            ..*beat
        });
        self.beats = beats.collect();
        let bars = self.bars.iter().copied();
        let bars = bars.filter(|&bar| after(bar) && bar <= end + close);
        self.bars = bars.map(|bar| bar.clamp(start, end)).collect();
        self
    }

    pub fn beats(&self) -> &[Beat] {
        &self.beats
    }

    /// The beat sounding at `position` and the one before it.
    pub fn beats_at(&self, position: u64) -> (Option<Beat>, Option<Beat>) {
        let count = self.beats.partition_point(|beat| beat.frame <= position);
        let back = |n: usize| {
            let index = count.checked_sub(n)?;
            self.beats.get(index).copied()
        };
        (back(1), back(2))
    }

    /// First bar that starts after `position`.
    pub fn next_bar(&self, position: u64) -> Option<usize> {
        let index = self.bars.partition_point(|&start| start <= position);
        (index < self.bars.len()).then_some(index)
    }

    pub fn bar_start(&self, bar: usize) -> Option<u64> {
        self.bars.get(bar).copied()
    }

    /// Bar containing `position`.
    pub fn bar_at(&self, position: u64) -> Option<usize> {
        let count = self.bars.partition_point(|&start| start <= position);
        count.checked_sub(1)
    }

    /// Start of the `count`-th bar that starts before `position`, or of the first one if there are
    /// not that many. `None` if there is none.
    pub fn bar_before(&self, position: u64, count: usize) -> Option<u64> {
        let earlier = self.bars.partition_point(|&start| start < position);
        self.bar_start(earlier.checked_sub(1)?.min(earlier.saturating_sub(count)))
    }

    /// Start of the `count`-th bar that starts after `position`.
    pub fn bar_after(&self, position: u64, count: usize) -> Option<u64> {
        let first = self.bars.partition_point(|&start| start <= position);
        self.bar_start(first.checked_add(count.checked_sub(1)?)?)
    }

    /// Beats from `position` on, including one at that very frame.
    pub fn beats_from(&self, position: u64) -> impl Iterator<Item = u64> {
        let first = self.beats.partition_point(|beat| beat.frame < position);
        self.beats.iter().skip(first).map(|beat| beat.frame)
    }

    pub fn nearest_beat(&self, position: u64) -> Option<u64> {
        let (before, _) = self.beats_at(position);
        let after = self.beats_from(position).next();
        match (before.map(|beat| beat.frame), after) {
            (Some(before), Some(after)) if after - position < position - before => Some(after),
            (before, after) => before.or(after),
        }
    }

    /// Start of the bar a marker refers to. A marker placed by hand slightly before the downbeat
    /// belongs to the bar that starts there.
    pub fn bar_of(&self, marker: u64) -> Option<u64> {
        self.bar_start(self.bar_at(self.nearest_beat(marker)?)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(bar: u32, bpm: f64, beats: u32, unit: u32) -> TempoChange {
        TempoChange {
            bar,
            beat: 0,
            bpm,
            beats,
            unit,
            gradual: false,
        }
    }

    fn map(first_beat: u64, changes: &[TempoChange]) -> TempoMap {
        TempoMap {
            first_beat,
            changes: changes.to_vec(),
        }
    }

    #[test]
    fn only_the_beats_of_what_was_kept_are_left() {
        // A beat every 24,000 frames.
        let whole = grid(&map(0, &[change(0, 120.0, 4, 4)]), 480_000, 48_000);
        let kept = Kept {
            start: 96_001,
            end: 288_000,
        };
        let left = whole.within(kept, 480_000, 48_000);
        assert_eq!(*left.bars, [96_001, 192_000, 288_000]);
        assert_eq!(left.beats.len(), 8);
        assert_eq!((left.beats[0].frame, left.beats[0].strong), (96_001, true));
        assert_eq!(left.beats[7].frame, 264_000);
        // There is nothing to go back to before the start.
        assert_eq!(left.bar_before(150_000, 9), Some(96_001));
    }

    fn grid(map: &TempoMap, frames: u64, rate: u32) -> BeatGrid {
        BeatGrid::new(map, 0, frames, rate).expect("valid map")
    }

    #[test]
    fn beats_stay_exact_after_hours() {
        for rate in [44_100, 48_000, 96_000, 192_000] {
            let song = u64::from(rate) * 3600 * 10;
            let grid = grid(&map(777, &[change(0, 127.3, 4, 4)]), song, rate);
            assert!(grid.beats.len() > 76_000);
            for (index, beat) in grid.beats.iter().enumerate() {
                // 127.3 BPM in integers: each beat lasts 600/1273 s.
                let exact = index as u128 * 600 * u128::from(rate);
                let error = (u128::from(beat.frame) - 777) * 1273;
                assert!(error.abs_diff(exact) * 2 <= 1273 + 1, "beat {index}");
                assert_eq!(beat.strong, index % 4 == 0);
            }
        }
    }

    #[test]
    fn signatures_and_tempos_change_at_the_bar() {
        // 2 bars of 4/4 at 120, 1 of 6/8 at 120 and the rest in 3/4 at 60.
        let changes = [
            change(0, 120.0, 4, 4),
            change(2, 120.0, 6, 8),
            change(3, 60.0, 3, 4),
        ];
        let grid = grid(&map(1000, &changes), 48_000 * 12, 48_000);
        let bars = [0, 96_000, 192_000, 264_000, 408_000, 552_000];
        assert_eq!(*grid.bars, bars.map(|frame| frame + 1000));
        let spacing: Vec<_> = grid
            .beats
            .windows(2)
            .map(|pair| pair[1].frame - pair[0].frame)
            .collect();
        assert_eq!(spacing[..8], [24_000; 8]);
        assert_eq!(spacing[8..14], [12_000; 6]);
        assert!(spacing[14..].iter().all(|&frames| frames == 48_000));
    }

    #[test]
    fn a_gradual_change_moves_evenly_and_arrives_on_the_bar() {
        for (from, to) in [(60.0, 180.0), (180.0, 60.0)] {
            let ramp = TempoChange {
                gradual: true,
                ..change(0, from, 4, 4)
            };
            let grid = grid(&map(0, &[ramp, change(5, to, 4, 4)]), 48_000 * 60, 48_000);
            // 20 beats at an average of 120 BPM take 10 s.
            assert_eq!(grid.bars[5], 480_000);
            for (index, beat) in grid.beats[..=20].iter().enumerate() {
                let t = beat.frame as f64 / 48_000.0;
                let slope = (to - from) / 10.0;
                let beats = (from * t + slope * t * t / 2.0) / 60.0;
                assert!((beats - index as f64).abs() < 1e-4, "beat {index}: {beats}");
            }
            let after = grid.beats[21].frame - grid.beats[20].frame;
            assert_eq!(after, (48_000.0 * 60.0 / to) as u64);
        }
    }

    #[test]
    fn the_tempo_can_change_on_any_beat() {
        // 120 BPM up to the third beat of bar 1; 60 from there on.
        let slower = TempoChange {
            beat: 2,
            ..change(1, 60.0, 4, 4)
        };
        let changes = [change(0, 120.0, 4, 4), slower];
        let grid = grid(&map(0, &changes), 48_000 * 10, 48_000);
        assert_eq!(*grid.bars, [0, 96_000, 240_000, 432_000]);
        let frames: Vec<_> = grid.beats.iter().map(|beat| beat.frame).collect();
        assert_eq!(frames[4..9], [96_000, 120_000, 144_000, 192_000, 240_000]);
        let strong = grid.beats.iter().map(|beat| beat.strong);
        assert!(strong.enumerate().all(|(i, strong)| strong == (i % 4 == 0)));
    }

    /// Times computed by REAPER 7.86 with `reaper_tempo.lua`, in the same folder.
    #[test]
    fn gradual_changes_match_reaper() {
        let reference = include_str!("../../../tests/fixtures/reaper_tempo.txt");
        let ramp = |change| TempoChange {
            gradual: true,
            ..change
        };
        let changes = [
            change(0, 100.0, 4, 4),
            ramp(change(2, 100.0, 4, 4)),
            change(10, 140.0, 4, 4),
            TempoChange {
                beat: 2,
                ..ramp(change(12, 140.0, 4, 4))
            },
            change(14, 60.0, 4, 4),
            ramp(change(15, 90.0, 6, 8)),
            change(19, 150.0, 6, 8),
        ];
        let grid = grid(&map(0, &changes), 48_000 * 60, 48_000);
        assert_eq!(reference.lines().count(), 96);
        for (line, beat) in reference.lines().zip(&grid.beats) {
            let fields: Vec<f64> = line
                .split(' ')
                .map(|field| field.parse().expect("number"))
                .collect();
            assert_eq!(beat.strong, fields[1] == 0.0, "{line}");
            let error = beat.frame as f64 - fields[2] * 48_000.0;
            assert!(error.abs() < 0.51, "{line}: {error} frames");
        }
    }

    #[test]
    fn the_first_beat_follows_the_sample_rate() {
        let map = map(44_100, &[change(0, 120.0, 4, 4)]);
        let grid = BeatGrid::new(&map, 44_100, 480_000, 48_000).expect("map");
        assert_eq!(grid.beats[0].frame, 48_000);
        assert_eq!(grid.beats[1].frame, 72_000);
    }

    #[test]
    fn refuses_maps_that_make_no_sense() {
        let ramp = TempoChange {
            gradual: true,
            ..change(0, 120.0, 4, 4)
        };
        let ok = change(0, 120.0, 4, 4);
        for (changes, error) in [
            (vec![], TempoError::Start),
            (vec![change(1, 120.0, 4, 4)], TempoError::Start),
            (vec![ok, change(0, 90.0, 4, 4)], TempoError::Order),
            (vec![change(0, f64::NAN, 4, 4)], TempoError::Bpm),
            (vec![change(0, 0.0, 4, 4)], TempoError::Bpm),
            (vec![change(0, 120.0, 0, 4)], TempoError::Signature),
            (vec![change(0, 120.0, 4, 3)], TempoError::Signature),
            (vec![ramp], TempoError::OpenRamp),
            (vec![TempoChange { beat: 1, ..ok }], TempoError::Start),
            (vec![ok, TempoChange { beat: 4, ..ok }], TempoError::NoBeat),
            (
                vec![
                    ok,
                    TempoChange {
                        beat: 1,
                        ..change(3, 90.0, 3, 4)
                    },
                ],
                TempoError::SignatureInsideBar,
            ),
        ] {
            let result = BeatGrid::new(&map(0, &changes), 0, 1000, 48_000);
            assert_eq!(result.err(), Some(error), "{changes:?}");
        }
        let late = BeatGrid::new(&map(1000, &[ok]), 0, 1000, 48_000);
        assert_eq!(late.err(), Some(TempoError::OutOfSong));
    }

    #[test]
    fn finds_bars_around_a_position() {
        // Bars at 1000, 97,000 and 193,000.
        let grid = grid(&map(1000, &[change(0, 120.0, 4, 4)]), 200_000, 48_000);
        assert_eq!(grid.next_bar(0), Some(0));
        assert_eq!(grid.next_bar(1000), Some(1));
        assert_eq!(grid.next_bar(193_000), None);
        for (marker, bar) in [
            (0, 1000),
            (50_000, 1000),
            (84_900, 1000),
            (85_100, 97_000),
            (97_000, 97_000),
            (97_500, 97_000),
            (199_999, 193_000),
        ] {
            assert_eq!(grid.bar_of(marker), Some(bar), "marker at {marker}");
        }
        assert_eq!(grid.bar_at(999), None);
        assert_eq!(grid.bar_at(97_000), Some(1));
        // A bar that starts at the position itself is neither before nor after it.
        assert_eq!(grid.bar_before(1000, 1), None);
        assert_eq!(grid.bar_before(97_000, 1), Some(1000));
        assert_eq!(grid.bar_before(97_001, 1), Some(97_000));
        assert_eq!(grid.bar_before(193_000, 9), Some(1000));
        assert_eq!(grid.bar_after(1000, 1), Some(97_000));
        assert_eq!(grid.bar_after(999, 2), Some(97_000));
        assert_eq!(grid.bar_after(97_000, 2), None);
    }

    #[test]
    fn finds_beats_around_a_position() {
        // Beats every 24,000 frames, from 1000 to 193,000.
        let grid = grid(&map(1000, &[change(0, 120.0, 4, 4)]), 200_000, 48_000);
        for (position, nearest) in [
            (0, 1000),
            (12_999, 1000),
            (13_001, 25_000),
            (25_000, 25_000),
            (199_999, 193_000),
        ] {
            assert_eq!(grid.nearest_beat(position), Some(nearest), "at {position}");
        }
        assert_eq!(grid.beats_from(25_000).next(), Some(25_000));
        assert_eq!(grid.beats_from(25_001).next(), Some(49_000));
        assert_eq!(grid.beats_from(193_001).next(), None);
    }
}
