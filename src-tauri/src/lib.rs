mod audio;

use audio::EngineInfo;

#[tauri::command]
fn engine_info() -> EngineInfo {
    EngineInfo::collect()
}

pub fn run() {
    tracing_subscriber::fmt::init();
    tracing::info!(info = ?EngineInfo::collect(), "iniciando StageLock");

    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![engine_info])
        .run(tauri::generate_context!())
        .expect("falha ao iniciar a aplicação Tauri");
}
