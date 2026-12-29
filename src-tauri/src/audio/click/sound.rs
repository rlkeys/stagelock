//! Click sounds, ready in memory before Play.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::audio::loader::{RejectedFile, load_sound};

const LENGTH_MS: u32 = 30;

/// Files that replace the synthesized sound. They apply to the whole show.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ClickFiles {
    pub strong: Option<PathBuf>,
    pub weak: Option<PathBuf>,
}

/// Strong and weak beat sounds, mono, at the device rate.
#[derive(Debug)]
pub struct ClickSounds {
    pub strong: Vec<f32>,
    pub weak: Vec<f32>,
}

impl ClickSounds {
    pub fn synthesized(sample_rate: u32) -> Self {
        Self {
            strong: synthesize(1760.0, 0.8, sample_rate),
            weak: synthesize(1320.0, 0.5, sample_rate),
        }
    }

    /// A bad file must not leave the band without a click: the synthesized sound takes its place.
    pub fn load(files: &ClickFiles, sample_rate: u32) -> (Self, Vec<RejectedFile>) {
        let mut sounds = Self::synthesized(sample_rate);
        let mut rejected = Vec::new();
        for (path, sound) in [
            (&files.strong, &mut sounds.strong),
            (&files.weak, &mut sounds.weak),
        ] {
            let Some(path) = path else {
                continue;
            };
            match load_sound(path, sample_rate) {
                Ok(loaded) => *sound = loaded,
                Err(file) => rejected.push(file),
            }
        }
        (sounds, rejected)
    }
}

/// Sine wave that starts at zero and fades out gradually, without pops.
fn synthesize(frequency: f64, level: f64, sample_rate: u32) -> Vec<f32> {
    let frames = sample_rate * LENGTH_MS / 1000;
    let step = std::f64::consts::TAU * frequency / f64::from(sample_rate);
    (0..frames)
        .map(|frame| {
            let left = 1.0 - f64::from(frame) / f64::from(frames);
            (level * left * left * (f64::from(frame) * step).sin()) as f32
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::loader::test_files::{TempDir, write_wav};

    fn wav(dir: &TempDir, name: &str, frames: usize, signal: impl Fn(usize) -> f32) -> PathBuf {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let path = dir.join(name);
        write_wav(&path, spec, frames, |frame, _| signal(frame));
        path
    }

    #[test]
    fn the_synthesized_sounds_differ_and_do_not_click() {
        for rate in [44_100, 192_000] {
            let sounds = ClickSounds::synthesized(rate);
            assert_ne!(sounds.strong, sounds.weak);
            for sound in [sounds.strong, sounds.weak] {
                assert_eq!(sound.len() as u32, rate * LENGTH_MS / 1000);
                assert_eq!(sound[0], 0.0);
                assert!(sound[sound.len() - 1].abs() < 0.001);
                assert!(sound.iter().all(|sample| sample.abs() < 0.8));
            }
        }
    }

    #[test]
    fn files_replace_the_sounds_without_their_leading_silence() {
        let dir = TempDir::new();
        let signal = |frame| if frame < 500 { 0.0001 } else { 0.5 };
        let files = ClickFiles {
            strong: Some(wav(&dir, "strong.wav", 1000, signal)),
            weak: None,
        };
        let (sounds, rejected) = ClickSounds::load(&files, 48_000);
        assert_eq!(sounds.strong, [0.5; 500]);
        assert_eq!(sounds.weak, ClickSounds::synthesized(48_000).weak);
        assert!(rejected.is_empty());

        let (sounds, _) = ClickSounds::load(&files, 96_000);
        assert_eq!(sounds.strong.len(), 1000);
        assert!(
            sounds.strong[0] > 0.2,
            "the attack starts on the first frame"
        );
    }

    #[test]
    fn bad_files_are_reported_and_keep_the_synthesized_sound() {
        let dir = TempDir::new();
        let broken = dir.join("broken.wav");
        std::fs::write(&broken, b"nothing").expect("write");
        for bad in [
            dir.join("missing.wav"),
            broken,
            wav(&dir, "long.wav", 48_000 * 2 + 1, |_| 0.5),
            wav(&dir, "silent.wav", 1000, |_| 0.0),
        ] {
            let files = ClickFiles {
                strong: None,
                weak: Some(bad.clone()),
            };
            let (sounds, rejected) = ClickSounds::load(&files, 48_000);
            assert_eq!(sounds.weak, ClickSounds::synthesized(48_000).weak);
            assert_eq!(rejected.len(), 1, "{bad:?}");
        }
    }
}
