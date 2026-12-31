//! Closes the output when the app is ended from its console, such as with Ctrl+C during
//! development. Closing the window and ending the Windows session already go through the normal exit.

use std::sync::OnceLock;

use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
use windows_sys::core::BOOL;

use super::control::AudioControl;

static AUDIO: OnceLock<AudioControl> = OnceLock::new();

pub fn close_output_on_exit(audio: AudioControl) {
    if AUDIO.set(audio).is_err() {
        return;
    }
    // SAFETY: the handler is a function that lives as long as the process.
    if unsafe { SetConsoleCtrlHandler(Some(on_exit), 1) } == 0 {
        tracing::warn!("could not watch for the end of the console");
    }
}

/// Runs on a thread created by Windows. Returning zero lets the process end.
unsafe extern "system" fn on_exit(_event: u32) -> BOOL {
    if let Some(audio) = AUDIO.get() {
        audio.shutdown();
    }
    0
}
