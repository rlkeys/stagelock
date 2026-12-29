//! Priority of the threads that load songs and watch the audio.

/// Lowers the priority of the current thread for as long as it exists, so loading yields the CPU to
/// the audio and the UI. Does nothing on macOS: the CoreAudio thread is already real-time.
pub struct LowPriority {
    #[cfg(windows)]
    previous: Option<i32>,
}

#[cfg(windows)]
mod system {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, GetThreadPriority, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        THREAD_PRIORITY_HIGHEST,
    };

    /// Value returned by `GetThreadPriority` on failure.
    const UNKNOWN: i32 = i32::MAX;

    pub fn current() -> Option<i32> {
        // SAFETY: the pseudo-handle of the current thread is always valid.
        let priority = unsafe { GetThreadPriority(GetCurrentThread()) };
        (priority != UNKNOWN).then_some(priority)
    }

    pub fn set(priority: i32) -> bool {
        // SAFETY: the pseudo-handle of the current thread is always valid.
        unsafe { SetThreadPriority(GetCurrentThread(), priority) != 0 }
    }

    pub fn lower() -> bool {
        set(THREAD_PRIORITY_BELOW_NORMAL)
    }

    pub fn raise() -> bool {
        set(THREAD_PRIORITY_HIGHEST)
    }
}

/// Raises the priority of the current thread, so it runs even when the CPU is busy.
pub fn raise_current_thread() {
    #[cfg(windows)]
    if !system::raise() {
        tracing::warn!("could not raise the thread priority");
    }
}

impl LowPriority {
    pub fn enter() -> Self {
        #[cfg(windows)]
        {
            Self {
                previous: system::current().filter(|_| system::lower()),
            }
        }
        #[cfg(not(windows))]
        Self {}
    }
}

#[cfg(windows)]
impl Drop for LowPriority {
    fn drop(&mut self) {
        // The thread belongs to a pool and will be used for other things.
        if let Some(previous) = self.previous {
            system::set(previous);
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn the_previous_priority_is_restored() {
        let before = system::current().expect("thread priority");
        let low = LowPriority::enter();
        assert!(system::current().expect("thread priority") < before);
        drop(low);
        assert_eq!(system::current(), Some(before));
    }
}
