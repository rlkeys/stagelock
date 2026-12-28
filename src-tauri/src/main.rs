// Evita abrir um console junto com a janela no Windows em release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    rl_stagelock_lib::run();
}
