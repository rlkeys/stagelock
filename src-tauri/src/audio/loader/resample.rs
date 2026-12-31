//! Offline resampling, done only once during loading.

use std::sync::atomic::{AtomicBool, Ordering};

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler};

use super::StemError;
use super::pcm::Channel;

/// Input frames per block. Large blocks give a more precise filter; the latency they add does not
/// matter here.
const MIN_BLOCK_FRAMES: usize = 4096;

/// Length after resampling, rounded up. Uses integers because floating point is off by one frame
/// for some lengths, which would make stems of the same song differ.
pub fn resampled_frames(frames: u64, from: u32, to: u32) -> u64 {
    if from == to {
        return frames;
    }
    let exact = (u128::from(frames) * u128::from(to)).div_ceil(u128::from(from));
    u64::try_from(exact).unwrap_or(u64::MAX)
}

/// Converts one channel at a time and frees each original as soon as it is done.
pub fn resample<C: Channel>(
    channels: Vec<Vec<f32>>,
    from: u32,
    to: u32,
    cancel: &AtomicBool,
    mut on_channel: impl FnMut(),
) -> Result<Vec<C>, StemError> {
    let internal = |error: String| StemError::Internal(error);
    let mut resampler = Fft::<f32>::new_custom(
        from as usize,
        to as usize,
        block_frames(from, to),
        1,
        1,
        rubato::WindowFunction::BlackmanHarris2,
        FixedSync::Both,
    )
    .map_err(|error| internal(error.to_string()))?;

    let mut converted = Vec::with_capacity(channels.len());
    for source in channels {
        if cancel.load(Ordering::Relaxed) {
            return Err(StemError::Cancelled);
        }
        let frames = usize::try_from(resampled_frames(source.len() as u64, from, to))
            .map_err(|_| StemError::OutOfMemory)?;
        let capacity = resampler.process_all_needed_output_len(source.len());
        let mut output = Vec::new();
        output
            .try_reserve_exact(capacity)
            .map_err(|_| StemError::OutOfMemory)?;
        output.resize(capacity, 0.0);

        let input = InterleavedSlice::new(&source, 1, source.len())
            .map_err(|error| internal(error.to_string()))?;
        let mut target = InterleavedSlice::new_mut(&mut output, 1, capacity)
            .map_err(|error| internal(error.to_string()))?;
        resampler
            .process_all_into_buffer(&input, &mut target, source.len(), None)
            .map_err(|error| internal(error.to_string()))?;
        resampler.reset();

        let mut channel = C::reserved(frames)?;
        channel.append(output.get(..frames).unwrap_or(&output))?;
        converted.push(channel);
        on_channel();
    }
    Ok(converted)
}

/// The resampler delay is half the output block: an even number of minimum units keeps it whole and
/// avoids a half-sample misalignment.
fn block_frames(from: u32, to: u32) -> usize {
    let unit = (from / gcd(from, to)) as usize;
    unit * MIN_BLOCK_FRAMES.div_ceil(unit).next_multiple_of(2)
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    const RATES: [(u32, u32); 7] = [
        (44_100, 48_000),
        (48_000, 44_100),
        (96_000, 44_100),
        (88_200, 48_000),
        (192_000, 44_100),
        (22_050, 48_000),
        (32_000, 44_100),
    ];

    fn convert(source: Vec<f32>, from: u32, to: u32) -> Vec<f32> {
        resample(vec![source], from, to, &AtomicBool::new(false), || {})
            .expect("resampling")
            .remove(0)
    }

    #[test]
    fn duration_is_exact_even_where_floating_point_is_not() {
        let wrong_in_f64 = (1..200_000_u64)
            .find(|&n| {
                (48_000.0 / 44_100.0 * n as f64).ceil() as u64
                    != resampled_frames(n, 44_100, 48_000)
            })
            .expect("there are lengths where f64 is wrong");

        for frames in [1, 100, 44_099, 44_100, 44_101, wrong_in_f64] {
            let expected = (frames * 48_000).div_ceil(44_100);
            let output = convert(vec![0.0; frames as usize], 44_100, 48_000);
            assert_eq!(output.len() as u64, expected, "{frames} frames");
        }
        assert_eq!(resampled_frames(44_100, 44_100, 48_000), 48_000);
        assert_eq!(resampled_frames(77, 48_000, 48_000), 77);
    }

    #[test]
    fn keeps_time_level_and_frequency() {
        for (from, to) in RATES {
            let source = (0..from)
                .map(|n| (0.5 * (TAU * 1000.0 * f64::from(n) / f64::from(from)).sin()) as f32)
                .collect();

            let output = convert(source, from, to);

            // Away from the edges, the sine must match the ideal one, including its phase.
            let margin = to as usize / 10;
            for (n, &sample) in output
                .iter()
                .enumerate()
                .take(to as usize - margin)
                .skip(margin)
            {
                let ideal = 0.5 * (TAU * 1000.0 * n as f64 / f64::from(to)).sin();
                let error = (f64::from(sample) - ideal).abs();
                assert!(error < 1e-3, "{from} -> {to}, frame {n}: error {error}");
            }
        }
    }

    #[test]
    fn channels_do_not_affect_each_other() {
        let tone: Vec<f32> = (0..10_000).map(|n| (n as f32 * 0.05).sin()).collect();
        let cancel = AtomicBool::new(false);
        let mut finished = 0;

        let output: Vec<Vec<f32>> = resample(
            vec![tone.clone(), vec![0.0; 10_000], tone],
            44_100,
            48_000,
            &cancel,
            || finished += 1,
        )
        .expect("resampling");

        assert_eq!(finished, 3);
        assert_eq!(output[0], output[2]);
        assert!(output[1].iter().all(|&s| s == 0.0));
    }

    #[test]
    fn stops_when_cancelled() {
        let result = resample::<Vec<f32>>(
            vec![vec![0.0; 100]],
            44_100,
            48_000,
            &AtomicBool::new(true),
            || {},
        );

        assert!(matches!(result, Err(StemError::Cancelled)));
    }
}
