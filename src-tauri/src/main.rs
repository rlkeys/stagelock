// Evita abrir um console junto com a janela no Windows em release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    #[cfg(windows)]
    if rl_stagelock_lib::run_asio_probe_if_requested() {
        return;
    }
    rl_stagelock_lib::run();
}
