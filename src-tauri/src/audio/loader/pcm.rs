//! How the audio of a song is stored: 24 bits per sample, which takes a quarter less memory than
//! `f32`. The mix is always done in `f32`.

use super::StemError;
use super::waveform::Peaks;

const FULL_SCALE: f32 = 8_388_608.0;
const MAX_24: i32 = 8_388_607;

/// A stored sample.
pub trait Sample: Copy {
    fn value(self) -> f32;
}

impl Sample for f32 {
    fn value(self) -> f32 {
        self
    }
}

/// Little-endian, without alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct Packed([u8; 3]);

impl Packed {
    /// Exact for audio of up to 24 bits. The sample must be within ±1; 1 itself becomes the highest
    /// value.
    fn new(sample: f32) -> Self {
        let integer = ((sample * FULL_SCALE).round() as i32).min(MAX_24);
        let [low, middle, high, _] = integer.to_le_bytes();
        Self([low, middle, high])
    }
}

impl Sample for Packed {
    #[inline]
    fn value(self) -> f32 {
        let [low, middle, high] = self.0;
        // In the highest bytes, so the sign needs no care. An `f32` holds 24 bits without rounding.
        i32::from_le_bytes([0, low, middle, high]) as f32 * (1.0 / (FULL_SCALE * 256.0))
    }
}

/// The memory these samples take.
pub fn bytes_of<T: Sample>(samples: &[T]) -> &[u8] {
    // SAFETY: neither type of sample has padding, and any byte is a valid `u8`.
    unsafe { samples.align_to().1 }
}

/// Where the samples of a channel are written while loading.
pub trait Channel: Sized {
    /// Empty, with room for this many frames.
    fn reserved(frames: usize) -> Result<Self, StemError>;
    fn append(&mut self, samples: &[f32]) -> Result<(), StemError>;
    fn frames(&self) -> usize;
}

fn reserve<T>(frames: usize) -> Result<Vec<T>, StemError> {
    let mut samples = Vec::new();
    samples
        .try_reserve_exact(frames)
        .map_err(|_| StemError::OutOfMemory)?;
    Ok(samples)
}

impl Channel for Vec<f32> {
    fn reserved(frames: usize) -> Result<Self, StemError> {
        reserve(frames)
    }

    fn append(&mut self, samples: &[f32]) -> Result<(), StemError> {
        self.extend_from_slice(samples);
        Ok(())
    }

    fn frames(&self) -> usize {
        self.len()
    }
}

/// Goes through the samples of a channel without keeping them.
#[derive(Debug, Default)]
pub struct Measured {
    frames: usize,
    loud: bool,
    peaks: Peaks,
}

impl AsRef<Peaks> for Measured {
    fn as_ref(&self) -> &Peaks {
        &self.peaks
    }
}

impl Measured {
    /// Has peaks above 0 dBFS.
    pub fn is_loud(&self) -> bool {
        self.loud
    }
}

impl Channel for Measured {
    fn reserved(_frames: usize) -> Result<Self, StemError> {
        Ok(Self::default())
    }

    fn append(&mut self, samples: &[f32]) -> Result<(), StemError> {
        self.frames += samples.len();
        self.loud |= samples.iter().any(|sample| sample.abs() > 1.0);
        self.peaks.add(samples);
        Ok(())
    }

    fn frames(&self) -> usize {
        self.frames
    }
}

/// Audio of one channel of a track.
#[derive(Debug)]
pub enum Pcm {
    Packed(Vec<Packed>),
    /// For peaks above 0 dBFS, which 24 bits would clip. They are possible in MP3, in float files
    /// and after resampling.
    Float(Vec<f32>),
}

impl Channel for Pcm {
    fn reserved(frames: usize) -> Result<Self, StemError> {
        Ok(Self::Packed(reserve(frames)?))
    }

    /// From the first peak above 0 dBFS on, the whole channel is in `f32`.
    fn append(&mut self, samples: &[f32]) -> Result<(), StemError> {
        if let Self::Packed(packed) = self {
            if samples.iter().all(|sample| sample.abs() <= 1.0) {
                packed.extend(samples.iter().map(|&sample| Packed::new(sample)));
                return Ok(());
            }
            let mut float = reserve(packed.capacity())?;
            float.extend(packed.iter().map(|sample| sample.value()));
            *self = Self::Float(float);
        }
        if let Self::Float(float) = self {
            float.extend_from_slice(samples);
        }
        Ok(())
    }

    fn frames(&self) -> usize {
        match self {
            Self::Packed(samples) => samples.len(),
            Self::Float(samples) => samples.len(),
        }
    }
}

impl Pcm {
    #[inline]
    pub fn get(&self, frame: usize) -> Option<f32> {
        match self {
            Self::Packed(samples) => samples.get(frame).map(|sample| sample.value()),
            Self::Float(samples) => samples.get(frame).copied(),
        }
    }

    /// The memory it takes.
    pub fn bytes(&self) -> &[u8] {
        match self {
            Self::Packed(samples) => bytes_of(samples),
            Self::Float(samples) => bytes_of(samples),
        }
    }
}

/// Stores the samples as the loader does.
#[cfg(test)]
pub fn stored(samples: &[f32]) -> Pcm {
    let mut channel = Pcm::reserved(samples.len()).expect("memory");
    channel.append(samples).expect("memory");
    channel
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(channel: &Pcm) -> Vec<f32> {
        let samples = (0..channel.frames()).map(|frame| channel.get(frame));
        samples.map(|sample| sample.expect("sample")).collect()
    }

    #[test]
    fn audio_of_up_to_24_bits_loses_nothing() {
        let extremes = [-8_388_608, -8_388_607, -1, 0, 1, 8_388_606, 8_388_607];
        let samples: Vec<_> = (-8_388_608..8_388_607)
            .step_by(997)
            .chain(extremes)
            .map(|integer| integer as f32 / FULL_SCALE)
            .collect();

        let channel = stored(&samples);

        assert!(matches!(channel, Pcm::Packed(_)));
        assert_eq!(read(&channel), samples);
        assert_eq!(channel.bytes().len(), samples.len() * 3);
        assert_eq!(channel.get(samples.len()), None);
    }

    #[test]
    fn full_scale_and_finer_samples_are_off_by_one_step_at_most() {
        let samples = [1.0, -1.0, 0.1, -0.7, 1e-9];

        let channel = stored(&samples);

        assert!(matches!(channel, Pcm::Packed(_)));
        for (stored, original) in read(&channel).iter().zip(samples) {
            assert!((stored - original).abs() <= 1.0 / FULL_SCALE, "{original}");
        }
    }

    #[test]
    fn a_peak_above_full_scale_is_kept_with_what_came_before_it() {
        let mut channel = stored(&[0.25, -0.5]);
        channel.append(&[0.125, -1.5]).expect("memory");
        channel.append(&[0.1]).expect("memory");

        assert!(matches!(channel, Pcm::Float(_)));
        assert_eq!(read(&channel), [0.25, -0.5, 0.125, -1.5, 0.1]);
        assert_eq!(channel.bytes().len(), 5 * 4);
    }
}
