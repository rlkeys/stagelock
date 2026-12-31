//! Keeps the audio of a song in physical memory.
//!
//! When memory is short, Windows moves to the disk what has not been used for a while, and reading
//! it back takes longer than a buffer: a song paused for long could glitch when it resumed. Pinned
//! memory is never moved. On macOS it does nothing yet.

use std::io;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// State of a song. The callback never looks at it.
#[derive(Debug, Default)]
pub struct SongPin(Mutex<Option<io::Result<Pin>>>);

impl SongPin {
    fn state(&self) -> MutexGuard<'_, Option<io::Result<Pin>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Pins these buffers, unless they already are.
    pub fn pin<'a>(&self, buffers: impl Iterator<Item = &'a [u8]>) {
        let mut state = self.state();
        if !matches!(*state, Some(Ok(_))) {
            *state = Some(Pin::new(buffers));
        }
    }

    pub fn unpin(&self) {
        *self.state() = None;
    }

    /// Whether the system was already asked, even if it refused.
    pub fn was_tried(&self) -> bool {
        self.state().is_some()
    }

    pub fn is_pinned(&self) -> bool {
        matches!(*self.state(), Some(Ok(_)))
    }

    /// Why the system refused. `None` too where pinning does not exist.
    pub fn refusal(&self) -> Option<String> {
        match &*self.state() {
            Some(Err(error)) if error.kind() != io::ErrorKind::Unsupported => {
                Some(error.to_string())
            }
            _ => None,
        }
    }
}

#[cfg(windows)]
use system::Pin;

#[cfg(windows)]
mod system {
    use std::io;
    use std::sync::{Mutex, PoisonError};

    use windows_sys::Win32::System::Memory::{
        GetProcessWorkingSetSizeEx, SetProcessWorkingSetSizeEx, VirtualLock, VirtualUnlock,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    pub const PAGE: usize = 4096;
    /// Pinned at a time. Small, so the memory of the process is never held for long: 0.4 ms at
    /// most, measured on 2026-12-31.
    const CHUNK: usize = 1 << 20;
    /// Memory guaranteed to the process beyond what is pinned. Without some, Windows refuses.
    const MARGIN: usize = 32 << 20;

    /// Bytes pinned by the whole process.
    static PINNED: Mutex<usize> = Mutex::new(0);

    /// Lasts as long as this value exists, which must be freed before the buffers.
    #[derive(Debug)]
    pub struct Pin {
        /// Start and size of each piece, in whole pages.
        chunks: Vec<(usize, usize)>,
        reserved: usize,
    }

    impl Pin {
        pub fn new<'a>(buffers: impl Iterator<Item = &'a [u8]>) -> io::Result<Self> {
            let ranges = page_ranges(buffers);
            let reserved = ranges.iter().map(|(start, end)| end - start).sum();
            change_reserve(|pinned| pinned + reserved)?;
            // From here on, dropping it undoes what was done.
            let mut pin = Self {
                chunks: Vec::new(),
                reserved,
            };
            for (start, end) in ranges {
                for chunk in (start..end).step_by(CHUNK) {
                    let size = CHUNK.min(end - chunk);
                    // SAFETY: only affects where the pages are kept, not their contents. They
                    // belong to buffers that are alive.
                    if unsafe { VirtualLock(chunk as *const _, size) } == 0 {
                        return Err(io::Error::last_os_error());
                    }
                    pin.chunks.push((chunk, size));
                }
            }
            Ok(pin)
        }
    }

    impl Drop for Pin {
        fn drop(&mut self) {
            for &(start, size) in &self.chunks {
                // SAFETY: as in `new`; the buffers are freed after this value.
                if unsafe { VirtualUnlock(start as *const _, size) } == 0 {
                    let error = io::Error::last_os_error();
                    tracing::debug!(%error, "memory not released");
                }
            }
            if let Err(error) = change_reserve(|pinned| pinned.saturating_sub(self.reserved)) {
                tracing::debug!(%error, "memory reserve not reduced");
            }
        }
    }

    /// Pages of the buffers, without repeating one shared by two of them: Windows does not count
    /// how many times a page was pinned.
    fn page_ranges<'a>(buffers: impl Iterator<Item = &'a [u8]>) -> Vec<(usize, usize)> {
        let mut ranges: Vec<_> = buffers
            .filter(|buffer| !buffer.is_empty())
            .map(|buffer| {
                let start = buffer.as_ptr().addr();
                let end = start + size_of_val(buffer);
                (start / PAGE * PAGE, end.next_multiple_of(PAGE))
            })
            .collect();
        ranges.sort_unstable();
        ranges.dedup_by(|next, previous| {
            let joined = next.0 <= previous.1;
            if joined {
                previous.1 = previous.1.max(next.1);
            }
            joined
        });
        ranges
    }

    /// Tells Windows how much memory the process must always have: it only pins within that.
    fn change_reserve(change: impl FnOnce(usize) -> usize) -> io::Result<()> {
        let mut pinned = PINNED.lock().unwrap_or_else(PoisonError::into_inner);
        let total = change(*pinned);
        let (mut minimum, mut maximum, mut flags) = (0, 0, 0);
        // SAFETY: the pseudo-handle is always valid, and so are the pointers to local variables.
        let done = unsafe {
            let process = GetCurrentProcess();
            GetProcessWorkingSetSizeEx(process, &mut minimum, &mut maximum, &mut flags) != 0 && {
                minimum = total + MARGIN;
                // Never reduced: Windows could take memory in use from the process.
                maximum = maximum.max(minimum + MARGIN);
                SetProcessWorkingSetSizeEx(process, minimum, maximum, 0) != 0
            }
        };
        if !done {
            return Err(io::Error::last_os_error());
        }
        *pinned = total;
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn an_impossible_reserve_is_refused() {
            assert!(change_reserve(|pinned| pinned + (1 << 44)).is_err());
        }

        #[test]
        fn buffers_that_share_pages_become_one_range() {
            let samples = vec![0_u8; 32 * PAGE];
            let (first, rest) = samples.split_at(100);
            let (second, rest) = rest.split_at(4 * PAGE);
            let far = &rest[16 * PAGE..];

            let ranges = page_ranges([far, second, &[], first].into_iter());

            assert_eq!(ranges.len(), 2);
            assert_eq!(ranges[0].0, samples.as_ptr().addr() / PAGE * PAGE);
            assert!(ranges[0].1 < ranges[1].0);
            assert!(ranges.iter().all(|(a, b)| a % PAGE == 0 && b % PAGE == 0));
        }
    }
}

#[cfg(not(windows))]
#[derive(Debug)]
struct Pin;

#[cfg(not(windows))]
impl Pin {
    fn new<'a>(_: impl Iterator<Item = &'a [u8]>) -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::time::{Duration, Instant};

    use windows_sys::Win32::System::ProcessStatus::{
        K32EmptyWorkingSet, K32QueryWorkingSetEx, PSAPI_WORKING_SET_EX_INFORMATION,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    use super::system::PAGE;
    use super::*;
    use crate::audio::loader::memory;
    use crate::audio::loader::pcm::bytes_of;

    /// Whether every page is in the physical memory of the process.
    fn resident(buffer: &[u8]) -> bool {
        buffer.iter().step_by(PAGE).all(|byte| {
            let mut page = PSAPI_WORKING_SET_EX_INFORMATION {
                VirtualAddress: std::ptr::from_ref(byte).cast_mut().cast(),
                ..Default::default()
            };
            let size = size_of_val(&page) as u32;
            // SAFETY: the pseudo-handle is always valid, and the size is that of `page`.
            let done =
                unsafe { K32QueryWorkingSetEx(GetCurrentProcess(), (&raw mut page).cast(), size) };
            assert_ne!(done, 0, "{}", io::Error::last_os_error());
            // SAFETY: every bit pattern is valid. The lowest bit tells that it is in memory.
            unsafe { page.VirtualAttributes.Flags & 1 == 1 }
        })
    }

    /// Asks Windows to take from the process everything that is not pinned.
    fn empty_working_set() {
        // SAFETY: the pseudo-handle is always valid.
        assert_ne!(unsafe { K32EmptyWorkingSet(GetCurrentProcess()) }, 0);
    }

    #[test]
    fn only_pinned_memory_stays_when_the_system_asks_for_it_back() {
        // More than one chunk each, and not a whole number of them.
        let (kept, other) = (vec![1_u8; 2_800_000], vec![1_u8; 2_800_000]);
        let pin = SongPin::default();
        pin.pin([kept.as_slice()].into_iter());
        assert_eq!(pin.refusal(), None);
        assert!(pin.is_pinned());

        empty_working_set();
        assert!(resident(&kept));
        assert!(!resident(&other));

        pin.unpin();
        assert!(!pin.was_tried());
        empty_working_set();
        assert!(!resident(&kept));
    }

    #[test]
    fn a_refused_song_can_be_tried_again() {
        // What Windows answers when it cannot guarantee that much memory.
        let refused = io::Error::from_raw_os_error(1450);
        let pin = SongPin(Mutex::new(Some(Err(refused))));
        assert!(pin.was_tried() && !pin.is_pinned());
        assert!(pin.refusal().is_some());

        let samples = vec![1_u8; 2_800_000];
        pin.pin([samples.as_slice()].into_iter());
        assert!(pin.is_pinned());
        assert_eq!(pin.refusal(), None);
    }

    /// Manual test: fills the memory of the computer during a long pause and then reads a song as
    /// the callback would, pinned and not pinned.
    ///
    /// `cargo test --release -- --ignored --nocapture memory_pressure`
    ///
    /// `STAGELOCK_PAUSE` is the pause, in seconds (60 by default). It can also be run just to fill
    /// the memory while the app is paused.
    #[test]
    #[ignore = "fills the memory of the computer"]
    fn a_long_pause_under_memory_pressure() {
        const BUFFER: usize = 320;
        const CHANNELS: usize = 24;
        let pause = std::env::var("STAGELOCK_PAUSE").map_or(60, |s| s.parse().expect("seconds"));
        // Noise, which Windows cannot compress.
        let mut seed = 1_u32;
        let mut noise = |samples: usize| -> Vec<f32> {
            let next = |_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed as f32 / u32::MAX as f32
            };
            (0..samples).map(next).collect()
        };
        // 12 stereo stems of 1 minute each.
        let mut song = || -> Vec<Vec<f32>> { (0..CHANNELS).map(|_| noise(60 * 48_000)).collect() };
        let (pinned, other) = (song(), song());
        let pin = SongPin::default();
        let start = Instant::now();
        pin.pin(pinned.iter().map(|channel| bytes_of(channel)));
        println!("pinned in {:?}: {:?}", start.elapsed(), pin.refusal());
        assert!(pin.is_pinned());
        // What Windows does to the memory of a program left aside, before moving it to the disk.
        empty_working_set();

        let available = || memory::available_bytes().expect("available RAM");
        let start = Instant::now();
        let mut ballast = Vec::new();
        let mut lowest = u64::MAX;
        while start.elapsed() < Duration::from_secs(pause) {
            lowest = lowest.min(available());
            // Leaves enough for the computer to go on working.
            if available() > 400_000_000 && ballast.len() < 160 {
                ballast.push(noise(16_000_000));
                continue;
            }
            // In use, so the oldest memory is what leaves.
            for block in &ballast {
                let pages = block.iter().step_by(PAGE / size_of::<f32>());
                std::hint::black_box(pages.sum::<f32>());
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        println!(
            "{} MB used to fill the memory, {} MB available at least",
            ballast.len() * 64,
            lowest / 1_000_000
        );

        // Time to read each buffer from every channel, for 5 s of music.
        let resume = |song: &[Vec<f32>]| {
            let buffers = (0..5 * 48_000 / BUFFER).map(|index| {
                let start = Instant::now();
                for channel in song {
                    let samples = &channel[index * BUFFER..][..BUFFER];
                    std::hint::black_box(samples.iter().sum::<f32>());
                }
                start.elapsed()
            });
            buffers.max().unwrap_or_default()
        };
        let deadline = Duration::from_secs_f64(BUFFER as f64 / 48_000.0);
        let worst = resume(&pinned);
        println!(
            "worst buffer: {worst:?} pinned, {:?} not pinned",
            resume(&other)
        );
        println!("deadline: {deadline:?}");
        assert!(pinned.iter().all(|channel| resident(bytes_of(channel))));
        assert!(worst < deadline / 2);
    }
}
