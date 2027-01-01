//! Master clock and transport position, published by the audio callback.

use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TransportState {
    Stopped,
    Playing,
    Paused,
    /// The song has ended and the next one starts by itself after a silence.
    Waiting,
}

const STATE_BITS: u32 = 2;
const SONG_BITS: u32 = 19;

/// A song placed in the engine. The same song placed twice gets different numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SongId(u32);

impl SongId {
    pub const FIRST: Self = Self(1);

    /// Only repeats after hundreds of thousands of songs.
    pub fn next(self) -> Self {
        Self(self.0 % ((1 << SONG_BITS) - 1) + 1)
    }
}

/// Transport state at a single instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transport {
    pub state: TransportState,
    pub song: Option<SongId>,
    pub position: u64,
}

/// What is about to change the course of the song, for the UI.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Activity {
    /// Silence left before the next song.
    pub wait: u64,
    /// Inside a section that will repeat.
    pub repeating: bool,
    pub jump_scheduled: bool,
    /// Some tracks are silent because a section is being held.
    pub silenced: bool,
}

/// Only the callback writes, except when no output is open.
#[derive(Debug, Default)]
pub struct EngineClock {
    /// Frames delivered to the device since the app started. Never goes back, not even when the
    /// output changes.
    device_frames: AtomicU64,
    /// Position, song and state in a single value, so they are never read from different moments.
    transport: AtomicU64,
    activity: AtomicU64,
    /// Start and end of the repeating section, 32 bits each. Zero if there is none.
    repeating: AtomicU64,
    /// Master clock when the operator's last jump or repeat took effect. Zero if there was none.
    corrected: AtomicU64,
    /// Frames left and number of the previous song, if it goes on underneath the current one. Zero
    /// if none does.
    ending: AtomicU64,
}

impl TransportState {
    /// Whether there is sound, or it will return without an operator command.
    pub fn is_running(self) -> bool {
        matches!(self, Self::Playing | Self::Waiting)
    }
}

impl EngineClock {
    pub fn device_frames(&self) -> u64 {
        self.device_frames.load(Ordering::Acquire)
    }

    pub fn now(&self) -> Transport {
        let packed = self.transport.load(Ordering::Acquire);
        let state = match packed & ((1 << STATE_BITS) - 1) {
            1 => TransportState::Playing,
            2 => TransportState::Paused,
            3 => TransportState::Waiting,
            _ => TransportState::Stopped,
        };
        let song = (packed >> STATE_BITS) as u32 & ((1 << SONG_BITS) - 1);
        Transport {
            state,
            song: (song != 0).then_some(SongId(song)),
            position: packed >> (STATE_BITS + SONG_BITS),
        }
    }

    #[cfg(test)]
    pub fn transport(&self) -> (TransportState, u64) {
        let now = self.now();
        (now.state, now.position)
    }

    pub fn activity(&self) -> Activity {
        let packed = self.activity.load(Ordering::Relaxed);
        Activity {
            wait: packed >> 3,
            repeating: packed & 1 != 0,
            jump_scheduled: packed & 2 != 0,
            silenced: packed & 4 != 0,
        }
    }

    pub(super) fn set_activity(&self, activity: Activity) {
        let packed = (activity.wait << 3)
            | (u64::from(activity.silenced) << 2)
            | (u64::from(activity.jump_scheduled) << 1)
            | u64::from(activity.repeating);
        self.activity.store(packed, Ordering::Relaxed);
    }

    /// Section containing the position, which playback will not leave by itself.
    pub fn repeating(&self) -> Option<(u64, u64)> {
        let packed = self.repeating.load(Ordering::Relaxed);
        (packed != 0).then_some((packed >> 32, packed & u64::from(u32::MAX)))
    }

    /// A song that fits in memory never exceeds 32 bits; if one did, nothing would be reported.
    pub(super) fn set_repeating(&self, section: Option<(u64, u64)>) {
        let packed = section
            .filter(|(_, end)| *end <= u64::from(u32::MAX))
            .map_or(0, |(start, end)| (start << 32) | end);
        self.repeating.store(packed, Ordering::Relaxed);
    }

    /// Master clock when the last correction made by the operator took effect.
    pub fn corrected(&self) -> Option<u64> {
        let frame = self.corrected.load(Ordering::Relaxed);
        (frame != 0).then_some(frame)
    }

    pub(super) fn set_corrected(&self, frame: u64) {
        self.corrected.store(frame, Ordering::Relaxed);
    }

    /// Previous song that goes on underneath the current one, and how many frames it has left.
    pub fn ending(&self) -> Option<(SongId, u64)> {
        let packed = self.ending.load(Ordering::Acquire);
        let song = packed as u32 & ((1 << SONG_BITS) - 1);
        (song != 0).then_some((SongId(song), packed >> SONG_BITS))
    }

    pub(super) fn set_ending(&self, ending: Option<(SongId, u64)>) {
        let packed = ending.map_or(0, |(song, left)| (left << SONG_BITS) | u64::from(song.0));
        self.ending.store(packed, Ordering::Release);
    }

    pub(super) fn advance_device(&self, frames: u64) {
        self.device_frames.fetch_add(frames, Ordering::Release);
    }

    pub(super) fn set_transport(&self, now: Transport) {
        let state = match now.state {
            TransportState::Stopped => 0,
            TransportState::Playing => 1,
            TransportState::Paused => 2,
            TransportState::Waiting => 3,
        };
        let song = now.song.map_or(0, |song| u64::from(song.0));
        self.transport.store(
            (now.position << (STATE_BITS + SONG_BITS)) | (song << STATE_BITS) | state,
            Ordering::Release,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_and_state_are_read_back_together() {
        let clock = EngineClock::default();
        assert_eq!(clock.transport(), (TransportState::Stopped, 0));

        // One year at 192 kHz.
        let position = 192_000 * 60 * 60 * 24 * 365;
        for state in [
            TransportState::Playing,
            TransportState::Paused,
            TransportState::Waiting,
            TransportState::Stopped,
        ] {
            for song in [
                None,
                Some(SongId::FIRST),
                Some(SongId((1 << SONG_BITS) - 1)),
            ] {
                let now = Transport {
                    state,
                    song,
                    position,
                };
                clock.set_transport(now);
                assert_eq!(clock.now(), now);
            }
        }
    }

    #[test]
    fn song_numbers_wrap_without_using_zero() {
        assert_eq!(SongId((1 << SONG_BITS) - 1).next(), SongId::FIRST);
    }

    #[test]
    fn activity_is_read_back() {
        let clock = EngineClock::default();
        for active in 0..3 {
            let activity = Activity {
                wait: 1 << 40,
                repeating: active == 0,
                jump_scheduled: active == 1,
                silenced: active == 2,
            };
            clock.set_activity(activity);
            assert_eq!(clock.activity(), activity);
        }
    }

    #[test]
    fn the_song_that_is_ending_is_read_back() {
        let clock = EngineClock::default();
        assert_eq!(clock.ending(), None);
        for ending in [Some((SongId((1 << SONG_BITS) - 1), 1 << 40)), None] {
            clock.set_ending(ending);
            assert_eq!(clock.ending(), ending);
        }
    }
}
