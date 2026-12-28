mod audio;

use audio::EngineInfo;
use audio::control::AudioControl;
use audio::device::DeviceList;
use tauri::State;

#[tauri::command]
fn engine_info(audio: State<'_, AudioControl>) -> EngineInfo {
    audio.info().clone()
}

#[tauri::command]
async fn list_audio_devices(audio: State<'_, AudioControl>) -> Result<DeviceList, String> {
    let audio = audio.inner().clone();
    tauri::async_runtime::spawn_blocking(move || audio.list_devices())
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

/// Atende à consulta de um driver ASIO, se este processo foi iniciado para isso.
#[cfg(windows)]
pub use audio::asio_probe::run_if_requested as run_asio_probe_if_requested;

pub fn run() {
    tracing_subscriber::fmt::init();
    let audio = AudioControl::spawn().expect("falha ao iniciar o controle de áudio");
    tracing::info!(info = ?audio.info(), "iniciando StageLock");

    tauri::Builder::default()
        .manage(audio)
        .invoke_handler(tauri::generate_handler![engine_info, list_audio_devices])
        .run(tauri::generate_context!())
        .expect("falha ao iniciar a aplicação Tauri");
}
