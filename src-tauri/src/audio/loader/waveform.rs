//! Summary of the audio of a track, for the screen to draw. Computed while the files are loaded or
//! examined, never in the audio callback.

use super::Song;
use super::pcm::{Pcm, Sample};

/// Peaks per second of audio.
pub const PEAKS_PER_SECOND: u32 = 50;
/// Frames grouped before the sample rate is known.
const GROUP: usize = 64;

/// Highest level of each stretch of a track, from 0 to 255 (0 dBFS), with its channels together. It
/// does not depend on the sample rate, so the same file always looks the same.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Waveform(Vec<u8>);

impl Waveform {
    fn new<'a>(channels: impl Iterator<Item = &'a Peaks>, sample_rate: u32) -> Self {
        let mut levels: Vec<u8> = Vec::new();
        for channel in channels {
            for (index, &peak) in channel.groups.iter().enumerate() {
                let frame = index as u64 * GROUP as u64;
                let stretch = frame * u64::from(PEAKS_PER_SECOND) / u64::from(sample_rate.max(1));
                let stretch = stretch as usize;
                if levels.len() <= stretch {
                    levels.resize(stretch + 1, 0);
                }
                levels[stretch] = levels[stretch].max(peak);
            }
        }
        Self(levels)
    }

    pub fn levels(&self) -> &[u8] {
        &self.0
    }
}

/// Peaks of one channel, as its samples arrive.
#[derive(Debug, Default)]
pub struct Peaks {
    groups: Vec<u8>,
    frames: usize,
}

impl Peaks {
    pub fn add<T: Sample>(&mut self, samples: &[T]) {
        // Completes the group left open by the previous samples.
        let open = self.frames.next_multiple_of(GROUP) - self.frames;
        let (first, others) = samples.split_at(open.min(samples.len()));
        if let Some(peak) = self.groups.last_mut() {
            *peak = level(first).max(*peak);
        }
        self.groups.extend(others.chunks(GROUP).map(level));
        self.frames += samples.len();
    }

    pub fn waveform(channels: &[impl AsRef<Self>], sample_rate: u32) -> Waveform {
        Waveform::new(channels.iter().map(AsRef::as_ref), sample_rate)
    }
}

/// Rounded up, so that only silence is zero.
fn level<T: Sample>(samples: &[T]) -> u8 {
    let peak = samples.iter().fold(0.0_f32, |peak, sample| {
        let value = sample.value().abs();
        // Faster than `f32::max`, which cares about NaN. There is none here.
        if value > peak { value } else { peak }
    });
    (peak * 255.0).ceil() as u8
}

impl AsRef<Self> for Peaks {
    fn as_ref(&self) -> &Self {
        self
    }
}

impl Song {
    /// Name and waveform of each track. Goes through all the audio.
    pub fn waveforms(&self) -> Vec<(String, Waveform)> {
        let stems = self.stems.iter().map(|stem| {
            let channels: Vec<_> = stem.channels.iter().map(peaks_of).collect();
            (
                stem.name.clone(),
                Peaks::waveform(&channels, self.sample_rate),
            )
        });
        stems.collect()
    }
}

fn peaks_of(channel: &Pcm) -> Peaks {
    let mut peaks = Peaks::default();
    match channel {
        Pcm::Packed(samples) => peaks.add(samples),
        Pcm::Float(samples) => peaks.add(samples),
    }
    peaks
}

#[cfg(test)]
mod tests {
    use super::super::pcm::stored;
    use super::*;

    fn waveform(channels: &[&[f32]], sample_rate: u32) -> Waveform {
        let channels: Vec<_> = channels.iter().map(|c| peaks_of(&stored(c))).collect();
        Peaks::waveform(&channels, sample_rate)
    }

    /// One second of silence with a pulse at this moment.
    fn pulse(sample_rate: u32, seconds: f64, value: f32) -> Vec<f32> {
        let mut samples = vec![0.0; sample_rate as usize];
        samples[(seconds * f64::from(sample_rate)) as usize] = value;
        samples
    }

    #[test]
    fn a_pulse_is_in_the_same_place_at_any_rate() {
        for sample_rate in [8000, 11_025, 44_100, 48_000, 96_000, 192_000] {
            let found = waveform(&[&pulse(sample_rate, 0.51, -0.5)], sample_rate);

            assert_eq!(found.levels().len(), 50, "{sample_rate}");
            let loud = found.levels().iter().enumerate().filter(|(_, l)| **l > 0);
            assert_eq!(loud.collect::<Vec<_>>(), [(25, &128)], "{sample_rate}");
        }
    }

    #[test]
    fn the_channels_of_a_track_are_drawn_together() {
        let (left, right) = (pulse(48_000, 0.11, 0.25), pulse(48_000, 0.91, -1.5));

        let found = waveform(&[&left, &right], 48_000);

        assert_eq!(found.levels()[5], 64);
        // Above 0 dBFS, it only fills the height.
        assert_eq!(found.levels()[45], 255);
    }

    #[test]
    fn samples_may_arrive_in_pieces_of_any_size() {
        let samples: Vec<f32> = (0..10_000).map(|n| (n % 700) as f32 / 700.0).collect();
        let mut pieces = Peaks::default();
        for piece in samples.chunks(37) {
            pieces.add(piece);
        }

        assert_eq!(
            Peaks::waveform(&[pieces], 48_000),
            waveform(&[&samples], 48_000)
        );
    }
}
