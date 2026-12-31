//! RAM calculation and budget. The audio stays entirely in memory during the show.

use serde::Serialize;
use sysinfo::{MemoryRefreshKind, System};

use super::LoadError;
use super::decode::StemInfo;
use super::pcm::Packed;
use super::resample::resampled_frames;

/// RAM that must be left for the system and the app's other buffers.
const RESERVE_BYTES: u64 = 1 << 30;

/// Physical RAM free right now; loaded songs are already discounted.
pub fn available_bytes() -> Result<u64, LoadError> {
    let mut system = System::new().map_err(|error| LoadError::MemoryQuery(error.to_string()))?;
    system.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
    Ok(system.available_memory())
}

/// Installed RAM, or zero if it cannot be determined.
pub fn total_bytes() -> u64 {
    let Ok(mut system) = System::new() else {
        return 0;
    };
    system.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
    system.total_memory()
}

/// Free memory that allows `bytes` to be used, after the system reserve.
pub fn with_reserve(bytes: u64) -> u64 {
    bytes.saturating_add(RESERVE_BYTES)
}

fn pcm_bytes<T>(frames: u64, channels: usize) -> u64 {
    frames
        .saturating_mul(channels as u64)
        .saturating_mul(size_of::<T>() as u64)
}

/// Memory of a song.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Need {
    /// Once loaded.
    pub bytes: u64,
    /// While it loads: also what resampling the largest stem takes, since they are processed one at
    /// a time.
    pub peak: u64,
}

/// Memory of a song with these stems, in 24 bits. The ones marked as having peaks above 0 dBFS take
/// a third more.
pub fn need<'a>(stems: impl IntoIterator<Item = (&'a StemInfo, bool)>, target_rate: u32) -> Need {
    let mut bytes = 0_u64;
    let mut largest_work = 0;
    for (stem, loud) in stems {
        let frames = resampled_frames(stem.frames, stem.sample_rate, target_rate);
        bytes = bytes.saturating_add(if loud {
            pcm_bytes::<f32>(frames, stem.channels)
        } else {
            pcm_bytes::<Packed>(frames, stem.channels)
        });
        if stem.sample_rate != target_rate {
            // The original and one converted channel at a time.
            let work = pcm_bytes::<f32>(stem.frames, stem.channels)
                .saturating_add(pcm_bytes::<f32>(frames, 1));
            largest_work = largest_work.max(work);
        }
    }
    Need {
        bytes,
        peak: bytes.saturating_add(largest_work),
    }
}

/// Peak RAM of a load. Whether a stem has peaks above 0 dBFS is only known after decoding it: the
/// memory is checked again before each stem.
pub fn required_bytes<'a>(stems: impl IntoIterator<Item = &'a StemInfo>, target_rate: u32) -> u64 {
    need(stems.into_iter().map(|stem| (stem, false)), target_rate).peak
}

/// Whether songs fit in the memory of this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Fit {
    Yes,
    /// Closing other programs may solve it.
    NotNow,
    /// Not even with nothing else open.
    Never,
}

/// Memory the songs can use, already without the system reserve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    /// Right now, counting what the loaded songs take, since they give way to others.
    pub now: u64,
    /// With no other program open.
    most: u64,
}

impl Room {
    /// `held` is what the loaded songs take. `total` is the installed RAM, or zero if unknown.
    pub fn new(available: u64, held: u64, total: u64) -> Self {
        let most = match total {
            0 => u64::MAX,
            total => total.saturating_sub(RESERVE_BYTES),
        };
        // Part of a loaded song may be on the disk, and then it is counted twice.
        let now = available.saturating_sub(RESERVE_BYTES).saturating_add(held);
        Self {
            now: now.min(most),
            most,
        }
    }

    pub fn fit(self, bytes: u64) -> Fit {
        if bytes <= self.now {
            Fit::Yes
        } else if bytes <= self.most {
            Fit::NotNow
        } else {
            Fit::Never
        }
    }
}

pub fn check_budget(required: u64, available: u64) -> Result<(), LoadError> {
    let usable = available.saturating_sub(RESERVE_BYTES);
    if required > usable {
        return Err(LoadError::NotEnoughMemory { required, usable });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stem(sample_rate: u32, channels: usize, frames: u64) -> StemInfo {
        StemInfo {
            sample_rate,
            channels,
            frames,
            delay: 0,
            padding: 0,
            unknown_delay: false,
        }
    }

    #[test]
    fn counts_every_final_buffer() {
        let stems = vec![stem(48_000, 2, 5 * 60 * 48_000); 12];

        assert_eq!(required_bytes(&stems, 48_000), 1_036_800_000);
    }

    #[test]
    fn adds_only_the_largest_stem_being_resampled() {
        let stems = [
            stem(44_100, 1, 44_100),
            stem(44_100, 2, 44_100),
            stem(48_000, 2, 48_000),
        ];

        assert_eq!(
            required_bytes(&stems, 48_000),
            48_000 * 5 * 3 + (44_100 * 2 + 48_000) * 4
        );
    }

    #[test]
    fn absurd_durations_do_not_overflow() {
        assert_eq!(
            required_bytes(&[stem(44_100, 2, u64::MAX)], 48_000),
            u64::MAX
        );
    }

    #[test]
    fn keeps_a_reserve_for_the_system() {
        assert!(check_budget(1000, RESERVE_BYTES + 1000).is_ok());
        assert!(matches!(
            check_budget(1001, RESERVE_BYTES + 1000),
            Err(LoadError::NotEnoughMemory {
                required: 1001,
                usable: 1000
            })
        ));
        assert!(check_budget(1, 0).is_err());
    }

    #[test]
    fn a_loud_stem_takes_a_third_more() {
        let stem = stem(48_000, 2, 1000);

        let need = need([(&stem, false), (&stem, true)], 48_000);

        assert_eq!((need.bytes, need.peak), (6000 + 8000, 6000 + 8000));
    }

    #[test]
    fn tells_whether_closing_programs_would_help() {
        let room = Room::new(RESERVE_BYTES + 100, 50, RESERVE_BYTES + 400);

        assert_eq!(room.fit(150), Fit::Yes);
        assert_eq!(room.fit(151), Fit::NotNow);
        assert_eq!(room.fit(401), Fit::Never);
        // Without knowing the installed RAM, there is always hope.
        assert_eq!(Room::new(0, 50, 0).fit(u64::MAX), Fit::NotNow);
        // Never more than the computer has.
        assert_eq!(
            Room::new(RESERVE_BYTES + 400, 100, RESERVE_BYTES + 400).now,
            400
        );
    }

    #[test]
    fn reads_the_available_memory_of_this_machine() {
        assert!(available_bytes().expect("available RAM") > 0);
    }
}
