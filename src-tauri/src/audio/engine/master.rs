//! Master: the volume of each physical output, after the mix. The life tone does not go through it.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

/// More than any interface has. The volumes exist before the interface is known.
const MAX_OUTPUTS: usize = 256;
const RAMP_MS: u32 = 10;

/// Volume of each output, from 0 to 1. It outlives any open output.
#[derive(Debug)]
pub struct OutputVolumes(Box<[AtomicU32]>);

impl Default for OutputVolumes {
    fn default() -> Self {
        let full = || AtomicU32::new(1.0_f32.to_bits());
        Self((0..MAX_OUTPUTS).map(|_| full()).collect())
    }
}

impl OutputVolumes {
    pub fn iter(&self) -> impl Iterator<Item = f32> {
        let read = |volume: &AtomicU32| f32::from_bits(volume.load(Ordering::Relaxed));
        self.0.iter().map(read)
    }

    /// Consecutive outputs, from `first` on. Ignores the ones that do not exist.
    pub(super) fn set(&self, first: usize, gains: &[f32]) {
        for (volume, gain) in self.0.iter().skip(first).zip(gains) {
            volume.store(gain.to_bits(), Ordering::Relaxed);
        }
    }
}

/// Smooths the changes of one output, to avoid clicks.
struct Ramp {
    /// End of the current ramp, `remaining` frames away.
    goal: f32,
    step: f32,
    remaining: u32,
}

impl Ramp {
    /// Computed from the end of the ramp: it accumulates no error.
    fn gain(&self) -> f32 {
        self.goal - self.step * self.remaining as f32
    }
}

/// Applies the volumes in the callback.
pub struct Master {
    volumes: Arc<OutputVolumes>,
    ramps: Box<[Ramp]>,
    ramp_frames: u32,
}

impl Master {
    pub fn new(volumes: Arc<OutputVolumes>, sample_rate: u32) -> Self {
        let still = |goal| Ramp {
            goal,
            step: 0.0,
            remaining: 0,
        };
        Self {
            ramps: volumes.iter().map(still).collect(),
            volumes,
            ramp_frames: (sample_rate * RAMP_MS / 1000).max(1),
        }
    }

    /// Call once at the start of each callback.
    pub fn read_volumes(&mut self) {
        for (ramp, wanted) in self.ramps.iter_mut().zip(self.volumes.iter()) {
            if wanted != ramp.goal {
                ramp.step = (wanted - ramp.gain()) / self.ramp_frames as f32;
                ramp.goal = wanted;
                ramp.remaining = self.ramp_frames;
            }
        }
    }

    pub fn apply(&mut self, out: &mut [f32], channels: usize) {
        for (channel, ramp) in self.ramps.iter_mut().enumerate().take(channels) {
            if ramp.remaining == 0 && ramp.goal == 1.0 {
                continue;
            }
            for sample in out.iter_mut().skip(channel).step_by(channels) {
                ramp.remaining = ramp.remaining.saturating_sub(1);
                *sample *= ramp.gain();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use assert_no_alloc::assert_no_alloc;

    use super::*;

    #[test]
    fn changes_are_smooth_and_do_not_depend_on_the_block_size() {
        let render = |block: usize| {
            let volumes = Arc::new(OutputVolumes::default());
            let mut master = Master::new(Arc::clone(&volumes), 48_000);
            let mut out = vec![1.0; 240 * 5 * 2];
            // The second change arrives halfway through the first ramp. The right side stays still.
            for (part, gain) in out.chunks_mut(240 * 2).zip([1.0, 0.0, 0.5, 0.5, 1.0]) {
                volumes.set(0, &[gain]);
                assert_no_alloc(|| {
                    for run in part.chunks_mut(block * 2) {
                        master.read_volumes();
                        master.apply(run, 2);
                    }
                });
            }
            out
        };
        let reference = render(1);
        for block in [7, 64, 240] {
            assert!(render(block) == reference, "block of {block}");
        }
        assert!(
            reference
                .iter()
                .skip(1)
                .step_by(2)
                .all(|&right| right == 1.0)
        );
        let left: Vec<f32> = reference.iter().copied().step_by(2).collect();
        assert_eq!(left[..240], [1.0; 240]);
        assert_eq!(left[240 * 4 - 1], 0.5);
        for pair in left.windows(2) {
            assert!((pair[0] - pair[1]).abs() < 1.01 / 480.0);
        }
    }

    #[test]
    fn a_new_output_starts_at_the_chosen_volumes() {
        let volumes = Arc::new(OutputVolumes::default());
        volumes.set(1, &[0.25, 0.5]);
        let mut out = [1.0; 6];
        Master::new(volumes, 48_000).apply(&mut out, 3);
        assert_eq!(out, [1.0, 0.25, 0.5, 1.0, 0.25, 0.5]);
    }
}
