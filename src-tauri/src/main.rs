// Prevents a console from opening along with the window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    #[cfg(windows)]
    if rl_stagelock_lib::run_asio_probe_if_requested() {
        return;
    }
    rl_stagelock_lib::run();
}
