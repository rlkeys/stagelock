//! Timeline of a song: what happens at the end and the actions tied to a position.
//!
//! Built and validated outside the callback, which only reads it.

use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::message::{Explain, Message};

const FADE_MS: u32 = 5;
const MIN_REPEAT_MS: u32 = 100;
const MIN_SONG_MS: u32 = 100;

/// Length of the transport fades and of the crossfade in jumps and repeats.
pub fn fade_frames(sample_rate: u32) -> u32 {
    (sample_rate * FADE_MS / 1000).max(1)
}

/// Nearest frame at another rate. Zero in `from` means it is already at the right rate.
pub fn convert_frame(frame: u64, from: u32, to: u32) -> u64 {
    if from == 0 || from == to {
        return frame;
    }
    let (from, to) = (u128::from(from), u128::from(to));
    let converted = (u128::from(frame) * to + from / 2) / from;
    u64::try_from(converted).unwrap_or(u64::MAX)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AtEnd {
    /// Prepares the next song, stopped at the beginning.
    #[default]
    Stop,
    /// Joins the next song at the following frame.
    Continue,
    /// Joins the next song after a silence, in frames.
    ContinueAfter(u64),
    /// Starts the next song this many frames before the end. This one goes on underneath it.
    Overlap(u64),
}

impl AtEnd {
    const TAG_BITS: u32 = 2;

    pub fn at_rate(self, from: u32, to: u32) -> Self {
        match self {
            Self::ContinueAfter(frames) => Self::ContinueAfter(convert_frame(frames, from, to)),
            Self::Overlap(frames) => Self::Overlap(convert_frame(frames, from, to)),
            other => other,
        }
    }

    fn pack(self) -> u64 {
        match self {
            Self::Stop => 0,
            Self::Continue | Self::ContinueAfter(0) | Self::Overlap(0) => 1,
            Self::ContinueAfter(frames) => (frames << Self::TAG_BITS) | 2,
            Self::Overlap(frames) => (frames << Self::TAG_BITS) | 3,
        }
    }

    fn unpack(packed: u64) -> Self {
        match packed & ((1 << Self::TAG_BITS) - 1) {
            1 => Self::Continue,
            2 => Self::ContinueAfter(packed >> Self::TAG_BITS),
            3 => Self::Overlap(packed >> Self::TAG_BITS),
            _ => Self::Stop,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    /// Pauses at this frame, already in silence. Play continues from it.
    Stop {
        at: u64,
    },
    Repeat(Repeat),
}

impl Action {
    /// Rounding must not push the end of a section past the end of the song.
    pub fn at_rate(self, from: u32, to: u32, song_frames: u64) -> Self {
        let convert = |frame| match convert_frame(frame, from, to) {
            converted if converted == song_frames + 1 && from != to => song_frames,
            converted => converted,
        };
        match self {
            Self::Stop { at } => Self::Stop { at: convert(at) },
            Self::Repeat(repeat) => Self::Repeat(Repeat {
                start: convert(repeat.start),
                end: convert(repeat.end),
                ..repeat
            }),
        }
    }
}

/// Repeated section, from `start` up to but not including `end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repeat {
    pub start: u64,
    pub end: u64,
    /// Total times the section plays. `None`: until the operator releases it.
    pub passes: Option<u32>,
}

/// What plays of a song, in frames of its files: from `start` up to but not including `end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kept {
    pub start: u64,
    pub end: u64,
}

impl Kept {
    pub fn whole(song_frames: u64) -> Self {
        Self {
            start: 0,
            end: song_frames,
        }
    }

    pub fn check(self, sample_rate: u32) -> Result<(), TimelineError> {
        let shortest = u64::from(sample_rate * MIN_SONG_MS / 1000);
        if self.end.saturating_sub(self.start) < shortest {
            return Err(TimelineError::ShortSong);
        }
        Ok(())
    }

    /// What is left of an action, if it still has an effect. One that only crosses an edge because
    /// of the rounding of its rate is kept.
    fn clip(self, action: Action, song_frames: u64, sample_rate: u32) -> Option<Action> {
        let close = close_frames(sample_rate);
        let Self { start, end } = self;
        match action {
            Action::Stop { at } => {
                let after = start == 0 || at > start + close;
                let before = end >= song_frames || at + close < end;
                (after && before).then_some(action)
            }
            Action::Repeat(repeat) => {
                let inside = repeat.start + close >= start
                    && (end >= song_frames || repeat.end <= end + close);
                inside.then_some(Action::Repeat(Repeat {
                    start: repeat.start.max(start),
                    end: if end < song_frames {
                        repeat.end.min(end)
                    } else {
                        repeat.end
                    },
                    ..repeat
                }))
            }
        }
    }
}

/// Beats and places are rounded in different ways: closer than this, they are the same.
pub fn close_frames(sample_rate: u32) -> u64 {
    u64::from(sample_rate / 1000)
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum TimelineError {
    #[error("there is an action outside the song")]
    OutOfSong,
    #[error("the repeated section must be at least {MIN_REPEAT_MS} ms long")]
    ShortRepeat,
    #[error("a section must play at least 2 times to be repeated")]
    Passes,
    #[error("there are overlapping repeated sections")]
    Overlap,
    #[error("there is a stop too close to the start or end of a repeated section")]
    StopNearRepeat,
    #[error("what is left of the song must be at least {MIN_SONG_MS} ms long")]
    ShortSong,
}

impl Explain for TimelineError {
    fn explain(&self) -> Message {
        match self {
            Self::OutOfSong => Message::new("timeline.outOfSong", self),
            Self::ShortRepeat => {
                Message::new("timeline.shortRepeat", self).with("min", MIN_REPEAT_MS)
            }
            Self::Passes => Message::new("timeline.passes", self),
            Self::Overlap => Message::new("timeline.overlap", self),
            Self::StopNearRepeat => Message::new("timeline.stopNearRepeat", self),
            Self::ShortSong => Message::new("timeline.shortSong", self).with("min", MIN_SONG_MS),
        }
    }
}

#[derive(Debug, Default)]
pub struct Timeline {
    /// In order, without duplicates.
    stops: Box<[u64]>,
    /// In order, without overlaps.
    repeats: Box<[Repeat]>,
    /// May change while the song is playing.
    at_end: AtomicU64,
    /// `None`: the whole song.
    kept: Option<Kept>,
}

impl Timeline {
    pub fn new(
        actions: &[Action],
        at_end: AtEnd,
        song_frames: u64,
        sample_rate: u32,
    ) -> Result<Self, TimelineError> {
        let mut stops = Vec::new();
        let mut repeats = Vec::new();
        for action in actions {
            match *action {
                Action::Stop { at } if at == 0 || at >= song_frames => {
                    return Err(TimelineError::OutOfSong);
                }
                Action::Stop { at } => stops.push(at),
                Action::Repeat(repeat) => {
                    check_repeat(&repeat, song_frames, sample_rate)?;
                    repeats.push(repeat);
                }
            }
        }
        stops.sort_unstable();
        stops.dedup();
        repeats.sort_unstable_by_key(|repeat| repeat.start);
        if repeats.windows(2).any(|pair| pair[1].start < pair[0].end) {
            return Err(TimelineError::Overlap);
        }
        // The fade of a stop cannot cross a jump. Stopping exactly at the start is allowed.
        let fade = u64::from(fade_frames(sample_rate));
        let too_close = |stop: u64, repeat: &Repeat| {
            (stop > repeat.start && stop - repeat.start < fade) || stop.abs_diff(repeat.end) < fade
        };
        if stops
            .iter()
            .any(|&stop| repeats.iter().any(|repeat| too_close(stop, repeat)))
        {
            return Err(TimelineError::StopNearRepeat);
        }
        Ok(Self {
            stops: stops.into(),
            repeats: repeats.into(),
            at_end: AtomicU64::new(at_end.pack()),
            kept: None,
        })
    }

    /// Of a song whose start or end was cut. What is in the cut parts has no effect.
    pub fn trimmed(
        actions: &[Action],
        at_end: AtEnd,
        song_frames: u64,
        kept: Kept,
        sample_rate: u32,
    ) -> Result<Self, TimelineError> {
        let actions = actions.iter();
        let actions = actions.filter_map(|action| kept.clip(*action, song_frames, sample_rate));
        let actions: Vec<_> = actions.collect();
        Ok(Self {
            kept: Some(kept),
            ..Self::new(&actions, at_end, song_frames, sample_rate)?
        })
    }

    pub fn kept(&self, song_frames: u64) -> Kept {
        self.kept.unwrap_or(Kept::whole(song_frames))
    }

    pub fn at_end(&self) -> AtEnd {
        AtEnd::unpack(self.at_end.load(Ordering::Relaxed))
    }

    pub fn set_at_end(&self, at_end: AtEnd) {
        self.at_end.store(at_end.pack(), Ordering::Relaxed);
    }

    /// First stop after `position`. The one at that very frame has already been honored.
    pub fn next_stop(&self, position: u64) -> Option<u64> {
        let index = self.stops.partition_point(|&stop| stop <= position);
        self.stops.get(index).copied()
    }

    /// Repeated section containing `position` or, if none does, the next one.
    pub fn next_repeat(&self, position: u64) -> Option<Repeat> {
        let index = self.repeats.partition_point(|r| r.end <= position);
        self.repeats.get(index).copied()
    }
}

/// Validation of a section, whether or not it is on the timeline.
pub fn check_repeat(
    repeat: &Repeat,
    song_frames: u64,
    sample_rate: u32,
) -> Result<(), TimelineError> {
    if repeat.end > song_frames {
        return Err(TimelineError::OutOfSong);
    }
    let shortest = u64::from(sample_rate * MIN_REPEAT_MS / 1000);
    if repeat.end.saturating_sub(repeat.start) < shortest {
        return Err(TimelineError::ShortRepeat);
    }
    if repeat.passes.is_some_and(|passes| passes < 2) {
        return Err(TimelineError::Passes);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Timeline {
        /// Without actions.
        pub fn ending(at_end: AtEnd) -> Self {
            Self::new(&[], at_end, 0, RATE).expect("empty")
        }
    }

    const RATE: u32 = 48_000;
    const FRAMES: u64 = 100_000;

    #[test]
    fn what_is_in_a_cut_part_has_no_effect() {
        let kept = Kept {
            start: 20_000,
            end: 80_000,
        };
        let actions = [
            Action::Stop { at: 10_000 },
            Action::Stop { at: 20_001 },
            Action::Stop { at: 90_000 },
            Action::Stop { at: 50_000 },
            repeat(5_000, 30_000),
            repeat(70_000, 90_000),
            // Only past the edge because of the rounding.
            repeat(60_000, 80_001),
        ];
        let timeline = Timeline::trimmed(&actions, AtEnd::Stop, FRAMES, kept, RATE);
        let timeline = timeline.expect("valid");
        assert_eq!(timeline.kept(FRAMES), kept);
        assert_eq!(*timeline.stops, [50_000]);
        let [left] = *timeline.repeats else {
            panic!("{:?}", timeline.repeats);
        };
        assert_eq!((left.start, left.end), (60_000, 80_000));
        assert_eq!(Kept::whole(FRAMES).check(RATE), Ok(()));
        let short = Kept {
            start: 79_999,
            ..kept
        };
        assert_eq!(short.check(RATE), Err(TimelineError::ShortSong));
    }

    fn repeat(start: u64, end: u64) -> Action {
        Action::Repeat(Repeat {
            start,
            end,
            passes: None,
        })
    }

    fn build(actions: &[Action]) -> Result<Timeline, TimelineError> {
        Timeline::new(actions, AtEnd::Stop, FRAMES, RATE)
    }

    #[test]
    fn finds_actions_given_in_any_order() {
        let timeline = build(&[
            repeat(30_000, 40_000),
            Action::Stop { at: 26_000 },
            repeat(10_000, 20_000),
            Action::Stop { at: 5000 },
            repeat(20_000, 24_800),
        ])
        .expect("timeline");

        assert_eq!(timeline.next_stop(0), Some(5000));
        assert_eq!(timeline.next_stop(5000), Some(26_000));
        assert_eq!(timeline.next_stop(26_000), None);
        let start = |position| timeline.next_repeat(position).map(|repeat| repeat.start);
        assert_eq!(start(0), Some(10_000));
        assert_eq!(start(10_000), Some(10_000));
        assert_eq!(start(19_999), Some(10_000));
        assert_eq!(start(20_000), Some(20_000));
        assert_eq!(start(40_000), None);
    }

    #[test]
    fn refuses_what_could_not_be_played_without_clicks() {
        use TimelineError::*;
        let once = Action::Repeat(Repeat {
            start: 0,
            end: 10_000,
            passes: Some(1),
        });
        for (actions, error) in [
            (vec![Action::Stop { at: 0 }], OutOfSong),
            (vec![Action::Stop { at: FRAMES }], OutOfSong),
            (vec![repeat(0, FRAMES + 1)], OutOfSong),
            (vec![repeat(1000, 1000 + 4799)], ShortRepeat),
            (vec![repeat(9000, 1000)], ShortRepeat),
            (vec![once], Passes),
            (vec![repeat(0, 10_000), repeat(9999, 20_000)], Overlap),
        ] {
            assert_eq!(build(&actions).err(), Some(error), "{actions:?}");
        }
        for (at, allowed) in [
            (10_000, true),
            (10_001, false),
            (10_239, false),
            (10_240, true),
            (19_760, true),
            (19_761, false),
            (20_000, false),
            (20_239, false),
            (20_240, true),
        ] {
            let result = build(&[repeat(10_000, 20_000), Action::Stop { at }]);
            assert_eq!(result.is_ok(), allowed, "stop at {at}");
        }
        assert!(build(&[repeat(0, FRAMES)]).is_ok());
    }

    #[test]
    fn the_end_behavior_can_change_at_any_time() {
        let timeline = Timeline::default();
        assert_eq!(timeline.at_end(), AtEnd::Stop);
        for at_end in [
            AtEnd::Continue,
            AtEnd::ContinueAfter(RATE.into()),
            AtEnd::Overlap(RATE.into()),
            AtEnd::Stop,
        ] {
            timeline.set_at_end(at_end);
            assert_eq!(timeline.at_end(), at_end);
        }
        timeline.set_at_end(AtEnd::ContinueAfter(0));
        assert_eq!(timeline.at_end(), AtEnd::Continue);
    }

    #[test]
    fn frames_are_converted_between_rates() {
        assert_eq!(convert_frame(44_100, 44_100, 48_000), 48_000);
        assert_eq!(convert_frame(1, 48_000, 44_100), 1);
        assert_eq!(convert_frame(77, 0, 48_000), 77);
        assert_eq!(convert_frame(u64::MAX, 1, 48_000), u64::MAX);
        let end = Action::Repeat(Repeat {
            start: 0,
            end: 48_001,
            passes: None,
        });
        assert_eq!(
            end.at_rate(96_000, 48_000, 24_000),
            Action::Repeat(Repeat {
                start: 0,
                end: 24_000,
                passes: None
            })
        );
    }

    #[test]
    fn uses_the_json_format_expected_from_the_ui() {
        let json = serde_json::json!([
            { "stop": { "at": 5 } },
            { "repeat": { "start": 1, "end": 2, "passes": null } }
        ]);
        let actions = [
            Action::Stop { at: 5 },
            Action::Repeat(Repeat {
                start: 1,
                end: 2,
                passes: None,
            }),
        ];
        assert_eq!(serde_json::to_value(actions).expect("JSON"), json);
        let after = serde_json::to_value(AtEnd::ContinueAfter(9)).expect("JSON");
        assert_eq!(after, serde_json::json!({ "continueAfter": 9 }));
        let overlap = serde_json::to_value(AtEnd::Overlap(9)).expect("JSON");
        assert_eq!(overlap, serde_json::json!({ "overlap": 9 }));
    }
}
