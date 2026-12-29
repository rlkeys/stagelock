//! Keeps the screen on and the computer awake while the audio output is in use.
//!
//! The operator must not find the screen off; besides, turning it back on can hold the system for
//! more than one buffer and delay the audio: measured in 3 out of 10 attempts, about 1.5 s after it
//! lit up.
//!
//! It does not stop anyone from turning off the screen or suspending the computer on purpose. On
//! macOS it does nothing yet.

use std::marker::PhantomData;

/// The request lasts as long as this value exists, on the thread that created it.
pub struct KeepAwake {
    /// Windows keeps the request per thread: the value cannot move to another one.
    _same_thread: PhantomData<*const ()>,
}

#[cfg(windows)]
mod system {
    use windows_sys::Win32::System::Power::{
        ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, EXECUTION_STATE,
        SetThreadExecutionState,
    };

    pub const AWAKE: EXECUTION_STATE = ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED;
    pub const NORMAL: EXECUTION_STATE = ES_CONTINUOUS;

    /// Returns the previous state, or zero on failure.
    pub fn set(state: EXECUTION_STATE) -> EXECUTION_STATE {
        // SAFETY: the function only takes flags and does not access app memory.
        unsafe { SetThreadExecutionState(state) }
    }
}

impl KeepAwake {
    pub fn start() -> Self {
        #[cfg(windows)]
        if system::set(system::AWAKE) == 0 {
            tracing::warn!("could not keep the screen on");
        }
        Self {
            _same_thread: PhantomData,
        }
    }
}

#[cfg(windows)]
impl Drop for KeepAwake {
    fn drop(&mut self) {
        system::set(system::NORMAL);
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn the_request_lasts_only_while_the_value_exists() {
        let awake = KeepAwake::start();
        assert_eq!(system::set(system::AWAKE), system::AWAKE);
        drop(awake);
        assert_eq!(system::set(system::NORMAL), system::NORMAL);
    }
}
