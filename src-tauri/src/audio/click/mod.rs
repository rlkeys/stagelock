//! Click (metronome) of a song, computed from the song position.
//!
//! Since each sample depends only on the position, the click stays on the beat after a seek,
//! repeat, jump or song change, with no state to correct.

pub mod sound;
pub mod tempo;

use std::sync::Arc;

use super::engine::mixer::{MixControls, TrackSettings};
use super::engine::timeline::fade_frames;
use sound::ClickSounds;
use tempo::{Beat, BeatGrid};

/// Click ready for the callback.
#[derive(Debug)]
pub struct ClickTrack {
    pub grid: BeatGrid,
    pub sounds: Arc<ClickSounds>,
    /// A single track.
    pub controls: MixControls,
    /// Fade length of a sound cut off by the next beat.
    fade: u64,
}

impl ClickTrack {
    pub fn new(
        grid: BeatGrid,
        sounds: Arc<ClickSounds>,
        settings: TrackSettings,
        sample_rate: u32,
    ) -> Self {
        Self {
            grid,
            sounds,
            controls: MixControls::new(&[settings]),
            fade: u64::from(fade_frames(sample_rate)),
        }
    }

    /// Sample at a song position.
    pub fn sample(&self, position: u64) -> f32 {
        let (Some(beat), previous) = self.grid.beats_at(position) else {
            return 0.0;
        };
        let mut sample = self.sound(beat, position);
        let elapsed = position - beat.frame;
        if elapsed < self.fade
            && let Some(previous) = previous
        {
            let left = (self.fade - elapsed) as f32 / (self.fade + 1) as f32;
            sample += self.sound(previous, position) * left;
        }
        sample
    }

    fn sound(&self, beat: Beat, position: u64) -> f32 {
        let sound = if beat.strong {
            &self.sounds.strong
        } else {
            &self.sounds.weak
        };
        let index = usize::try_from(position.saturating_sub(beat.frame)).ok();
        let sample = index.and_then(|index| sound.get(index));
        sample.copied().unwrap_or(0.0)
    }
}

#[cfg(test)]
pub mod tests {
    use super::tempo::{TempoChange, TempoMap};
    use super::*;
    use crate::audio::engine::mixer::OutputRoute;

    /// 4/4 at 240 BPM and 48 kHz: 12,000 frames per beat. Strong 1.0 and weak 0.5, `length` frames
    /// long.
    pub fn test_click(song_frames: u64, length: usize, output: OutputRoute) -> ClickTrack {
        let map = TempoMap {
            first_beat: 0,
            changes: vec![TempoChange {
                bar: 0,
                beat: 0,
                bpm: 240.0,
                beats: 4,
                unit: 4,
                gradual: false,
            }],
        };
        let sounds = ClickSounds {
            strong: vec![1.0; length],
            weak: vec![0.5; length],
        };
        let settings = TrackSettings {
            gain: 1.0,
            muted: false,
            solo: false,
            output,
        };
        let grid = BeatGrid::new(&map, 0, song_frames, 48_000).expect("map");
        ClickTrack::new(grid, Arc::new(sounds), settings, 48_000)
    }

    #[test]
    fn a_long_sound_gives_way_to_the_next_beat_without_a_jump() {
        let click = test_click(48_000, 48_000, OutputRoute::Mono(0));
        assert_eq!(click.sample(0), 1.0);
        assert_eq!(click.sample(11_999), 1.0);
        // The new attack plays in full, and the old sound fades out in 5 ms.
        assert!(click.sample(12_000) > 1.49);
        assert_eq!(click.sample(12_240), 0.5);
        let fade: Vec<_> = (12_000..12_241).map(|at| click.sample(at)).collect();
        assert!(fade.windows(2).all(|p| p[0] > p[1] && p[0] - p[1] < 0.005));
    }
}
