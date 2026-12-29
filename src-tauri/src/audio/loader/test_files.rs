//! Files used by the loader tests.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use hound::{SampleFormat, WavSpec, WavWriter};

/// Unique temporary folder, deleted at the end of the test.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("stagelock-{}-{id}", std::process::id()));
        std::fs::create_dir(&path).expect("create temporary folder");
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // Leftovers in the temporary folder do not invalidate the test.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 0.5 s stereo files at 44.1 kHz, generated with FFmpeg 9.1 from the same WAV: a 0.8 pulse
/// centered on frame 11,025 of the left channel and its inverted half on the right.
pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

pub fn write_wav(path: &Path, spec: WavSpec, frames: usize, signal: impl Fn(usize, usize) -> f32) {
    let mut writer = WavWriter::create(path, spec).expect("create WAV");
    let scale = 2_f64.powi(i32::from(spec.bits_per_sample) - 1);
    for frame in 0..frames {
        for channel in 0..usize::from(spec.channels) {
            let value = signal(frame, channel);
            match spec.sample_format {
                SampleFormat::Float => writer.write_sample(value),
                SampleFormat::Int => writer.write_sample((f64::from(value) * scale) as i32),
            }
            .expect("write sample");
        }
    }
    writer.finalize().expect("finalize WAV");
}

#[derive(Debug, Clone, Copy)]
pub enum AiffFormat {
    /// Classic AIFF, with this many bits.
    Pcm(u16),
    /// AIFF-C `sowt`, common on macOS.
    LittleEndian16,
    /// AIFF-C `fl32`.
    Float32,
}

/// Writes an AIFF with a marker after the audio, as DAWs do.
pub fn write_aiff(
    path: &Path,
    format: AiffFormat,
    sample_rate: u32,
    channels: usize,
    frames: usize,
    signal: impl Fn(usize, usize) -> f32,
) {
    let (bits, compression): (u16, Option<&[u8; 4]>) = match format {
        AiffFormat::Pcm(bits) => (bits, None),
        AiffFormat::LittleEndian16 => (16, Some(b"sowt")),
        AiffFormat::Float32 => (32, Some(b"fl32")),
    };

    let mut common = (channels as u16).to_be_bytes().to_vec();
    common.extend((frames as u32).to_be_bytes());
    common.extend(bits.to_be_bytes());
    // Rate as an 80-bit float.
    let shift = sample_rate.leading_zeros();
    common.extend((16_383 + 31 - shift as u16).to_be_bytes());
    common.extend((u64::from(sample_rate << shift) << 32).to_be_bytes());
    if let Some(compression) = compression {
        common.extend(compression);
        common.extend([0, 0]);
    }

    // Offset and block size, both zero.
    let mut sound = vec![0; 8];
    for frame in 0..frames {
        for channel in 0..channels {
            let value = signal(frame, channel);
            let integer = (f64::from(value) * 2_f64.powi(i32::from(bits) - 1)) as i32;
            match format {
                AiffFormat::Pcm(bits) => {
                    let bytes = (integer << (32 - bits)).to_be_bytes();
                    sound.extend(&bytes[..usize::from(bits / 8)]);
                }
                AiffFormat::LittleEndian16 => sound.extend((integer as i16).to_le_bytes()),
                AiffFormat::Float32 => sound.extend(value.to_be_bytes()),
            }
        }
    }
    let marker = b"\0\x01\0\x01\0\0\0\x64\x05Verse";

    let form = if compression.is_some() {
        b"AIFC"
    } else {
        b"AIFF"
    };
    let mut body = form.to_vec();
    for (tag, content) in [(b"COMM", &common[..]), (b"SSND", &sound), (b"MARK", marker)] {
        body.extend(tag);
        body.extend((content.len() as u32).to_be_bytes());
        body.extend(content);
        if content.len() % 2 == 1 {
            body.push(0);
        }
    }
    let mut file = b"FORM".to_vec();
    file.extend((body.len() as u32).to_be_bytes());
    file.extend(body);
    std::fs::write(path, file).expect("write AIFF");
}

/// Frame with the highest amplitude.
pub fn pulse_position(samples: &[f32]) -> usize {
    samples
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
        .map_or(0, |(position, _)| position)
}
