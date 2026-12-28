mod audio;

use std::path::PathBuf;

use audio::EngineInfo;
use audio::control::AudioControl;
use audio::device::DeviceList;
use audio::loader::library::SongLibrary;
use audio::loader::{LoadProgress, SongSummary};
use tauri::State;
use tauri::ipc::Channel;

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

/// Carrega os stems de uma pasta na taxa do dispositivo. Cancela um carregamento em andamento.
#[tauri::command]
async fn load_song(
    library: State<'_, SongLibrary>,
    folder: PathBuf,
    sample_rate: u32,
    on_progress: Channel<LoadProgress>,
) -> Result<SongSummary, String> {
    let library = library.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        library.load(&folder, sample_rate, |progress| {
            // A janela pode ter sido fechada; o carregamento não depende dela.
            let _ = on_progress.send(progress);
        })
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
fn cancel_song_load(library: State<'_, SongLibrary>) {
    library.cancel();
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
        .manage(SongLibrary::default())
        .invoke_handler(tauri::generate_handler![
            engine_info,
            list_audio_devices,
            load_song,
            cancel_song_load
        ])
        .run(tauri::generate_context!())
        .expect("falha ao iniciar a aplicação Tauri");
}
