//! Panel of the ASIO driver in use, opened by the app itself, as other audio programs do.
//!
//! It has its own thread, since some drivers only return when the panel is closed, and others leave
//! windows that depend on the thread that opened them. Others start a program of their own.

use std::collections::HashSet;
use std::io;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HWND, INVALID_HANDLE_VALUE, LPARAM};
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EnumWindows, GetWindowThreadProcessId, IsWindowVisible, MSG, PM_REMOVE,
    PeekMessageW, PostMessageW, TranslateMessage, WM_CLOSE,
};
use windows_sys::core::BOOL;

use super::asio_sdk;
use super::device::DriverError;

/// Time for the window to appear, in drivers that do not wait for it.
const APPEAR_LIMIT: Duration = Duration::from_secs(5);
/// Time without a window after which the panel was closed: one may give way to another.
const GONE_LIMIT: Duration = Duration::from_millis(250);
/// A driver that took longer than this to return was waiting for its panel to be closed.
const WAITED: Duration = Duration::from_secs(1);
const PUMP_INTERVAL: Duration = Duration::from_millis(10);
const WINDOWS_INTERVAL: Duration = Duration::from_millis(50);
/// The panel may open another window when it is asked to close.
const CLOSE_INTERVAL: Duration = Duration::from_millis(200);
const CLOSE_LIMIT: Duration = Duration::from_secs(2);

/// Open panel. The driver must stay loaded until it is closed.
pub struct DriverPanel {
    before: Before,
    closed: Receiver<Result<(), DriverError>>,
}

impl DriverPanel {
    /// Of the driver that is loaded.
    pub fn open() -> Result<Self, DriverError> {
        Self::start(asio_sdk::open_panel).map_err(|error| DriverError::Spawn(error.to_string()))
    }

    fn start(show: impl FnOnce() -> bool + Send + 'static) -> io::Result<Self> {
        let before = Before::now();
        let (sender, closed) = mpsc::channel();
        let seen = before.clone();
        thread::Builder::new()
            .name("asio-panel".into())
            .spawn(move || {
                // SAFETY: undone below, on this same thread, if it worked.
                let com =
                    unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
                let start = Instant::now();
                let result = if show() {
                    wait_for_windows(&seen, start.elapsed() > WAITED);
                    Ok(())
                } else {
                    Err(DriverError::NoPanel)
                };
                if com >= 0 {
                    // SAFETY: matches the call above.
                    unsafe { CoUninitialize() };
                }
                // The app may be exiting.
                let _ = sender.send(result);
            })?;
        Ok(Self { before, closed })
    }

    /// `None` while it is open.
    pub fn result(&mut self) -> Option<Result<(), DriverError>> {
        match self.closed.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Ok(())),
        }
    }

    /// Asks the panel to close, as the X of its window does. False if it is still open after 2 s.
    pub fn close(&mut self) -> bool {
        let limit = Instant::now() + CLOSE_LIMIT;
        while Instant::now() < limit {
            for window in self.before.new_windows() {
                // SAFETY: a window that no longer exists only makes the call fail.
                unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
            }
            match self.closed.recv_timeout(CLOSE_INTERVAL) {
                Ok(_) | Err(RecvTimeoutError::Disconnected) => return true,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        false
    }
}

/// Keeps the windows of the driver working until the last one is closed.
fn wait_for_windows(before: &Before, already_closed: bool) {
    let wait = if already_closed {
        GONE_LIMIT
    } else {
        APPEAR_LIMIT
    };
    let mut limit = Instant::now() + wait;
    let mut next_look = Instant::now();
    loop {
        pump_messages();
        let now = Instant::now();
        if now >= next_look {
            next_look = now + WINDOWS_INTERVAL;
            if !before.new_windows().is_empty() {
                limit = now + GONE_LIMIT;
            } else if now > limit {
                return;
            }
        }
        thread::sleep(PUMP_INTERVAL);
    }
}

fn pump_messages() {
    let mut message = MSG::default();
    // SAFETY: `message` is valid for the three calls, all on this thread.
    unsafe {
        while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

/// What the app already had before the panel, to tell the windows of the panel from its own.
#[derive(Clone)]
struct Before {
    /// Threads of this process with a visible window.
    threads: HashSet<u32>,
    /// Programs started by this one, such as the ones of the WebView.
    children: HashSet<u32>,
}

impl Before {
    fn now() -> Self {
        // SAFETY: has no requirements.
        let own = unsafe { GetCurrentProcessId() };
        let windows = visible_windows().into_iter();
        Self {
            threads: windows
                .filter(|window| window.process == own)
                .map(|window| window.thread)
                .collect(),
            children: children_of(own),
        }
    }

    fn new_windows(&self) -> Vec<HWND> {
        // SAFETY: has no requirements.
        let own = unsafe { GetCurrentProcessId() };
        let children = children_of(own);
        let is_new = |window: &Window| {
            if window.process == own {
                !self.threads.contains(&window.thread)
            } else {
                children.contains(&window.process) && !self.children.contains(&window.process)
            }
        };
        let windows = visible_windows().into_iter().filter(is_new);
        windows.map(|window| window.handle).collect()
    }
}

struct Window {
    handle: HWND,
    thread: u32,
    process: u32,
}

/// Of every program.
fn visible_windows() -> Vec<Window> {
    unsafe extern "system" fn collect(handle: HWND, found: LPARAM) -> BOOL {
        let mut process = 0;
        // SAFETY: `found` is the pointer given to `EnumWindows`, which ends before it does.
        unsafe {
            if IsWindowVisible(handle) != 0 {
                let thread = GetWindowThreadProcessId(handle, &mut process);
                (*(found as *mut Vec<Window>)).push(Window {
                    handle,
                    thread,
                    process,
                });
            }
        }
        1
    }
    let mut found = Vec::new();
    // SAFETY: `collect` only uses the pointer during this call.
    unsafe { EnumWindows(Some(collect), &raw mut found as LPARAM) };
    found
}

fn children_of(parent: u32) -> HashSet<u32> {
    let mut found = HashSet::new();
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: `entry` has its size, as required, and the snapshot is closed only at the end.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return found;
        }
        let mut more = Process32FirstW(snapshot, &mut entry);
        while more != 0 {
            if entry.th32ParentProcessID == parent {
                found.insert(entry.th32ProcessID);
            }
            more = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
    }
    found
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};

    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, IsWindow, WS_VISIBLE};
    use windows_sys::w;

    use super::*;

    const FAKE_ENV: &str = "STAGELOCK_FAKE_ASIO_PANEL";

    fn create_window() -> HWND {
        let none = std::ptr::null_mut();
        // SAFETY: a class of the system, with no parent, menu or data.
        let window = unsafe {
            CreateWindowExW(
                0,
                w!("STATIC"),
                w!("StageLock test"),
                WS_VISIBLE,
                0,
                0,
                200,
                100,
                none,
                none,
                none,
                std::ptr::null(),
            )
        };
        assert!(!window.is_null());
        window
    }

    fn run_window() {
        let window = create_window();
        // SAFETY: accepts any handle.
        while unsafe { IsWindow(window) } != 0 {
            pump_messages();
            thread::sleep(PUMP_INTERVAL);
        }
    }

    /// Not a test in itself: this is the program that some drivers start as their panel.
    #[test]
    fn fake_panel_program() {
        if std::env::var_os(FAKE_ENV).is_some() {
            run_window();
        }
    }

    fn start_program() -> bool {
        Command::new(std::env::current_exe().expect("test executable"))
            .args(["--exact", "audio::asio_panel::tests::fake_panel_program"])
            .env(FAKE_ENV, "1")
            .stdout(Stdio::null())
            .spawn()
            .is_ok()
    }

    /// One after the other, since each one would see the windows of the others.
    #[test]
    fn follows_each_kind_of_panel_until_it_is_closed() {
        type Show = fn() -> bool;
        let kinds: [(&str, Show); 3] = [
            ("returns at once", || !create_window().is_null()),
            ("returns when closed", || {
                run_window();
                true
            }),
            ("another program", start_program),
        ];
        for (kind, show) in kinds {
            let mut panel = DriverPanel::start(show).expect("start");
            thread::sleep(GONE_LIMIT + Duration::from_secs(1));
            assert!(panel.result().is_none(), "{kind}: still open");
            assert!(panel.close(), "{kind}: closes when asked");
        }

        let mut refused = DriverPanel::start(|| false).expect("start");
        thread::sleep(Duration::from_millis(200));
        assert!(matches!(refused.result(), Some(Err(DriverError::NoPanel))));
    }
}
