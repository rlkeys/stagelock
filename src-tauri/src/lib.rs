mod audio;
#[cfg(test)]
mod test_alloc;

use std::path::PathBuf;

use audio::EngineInfo;
use audio::control::{AudioControl, OutputStatus};
use audio::device::DeviceList;
use audio::engine::mixer::TrackSettings;
use audio::engine::output::{OutputInfo, OutputRequest};
use audio::engine::{Engine, MixerStatus, TransportStatus};
use audio::loader::library::SongLibrary;
use audio::loader::{LoadProgress, SongSummary};
use tauri::ipc::Channel;
use tauri::{RunEvent, State};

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

/// Abre a interface de áudio, em silêncio. Recusa se uma música estiver tocando.
#[tauri::command]
async fn open_output(
    audio: State<'_, AudioControl>,
    request: OutputRequest,
) -> Result<OutputInfo, String> {
    let audio = audio.inner().clone();
    tauri::async_runtime::spawn_blocking(move || audio.open_output(request))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

#[tauri::command]
async fn close_output(audio: State<'_, AudioControl>) -> Result<(), String> {
    let audio = audio.inner().clone();
    tauri::async_runtime::spawn_blocking(move || audio.close_output())
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

/// Estado da saída, xruns e carga da callback.
#[tauri::command]
fn output_status(audio: State<'_, AudioControl>) -> OutputStatus {
    audio.output_status()
}

/// Coloca no motor a última música carregada, parada no início. `tracks` segue a ordem dos stems.
#[tauri::command]
fn cue_song(
    library: State<'_, SongLibrary>,
    engine: State<'_, Engine>,
    tracks: Vec<TrackSettings>,
) -> Result<(), String> {
    let song = library.current().ok_or("nenhuma música foi carregada")?;
    engine.cue(song, &tracks).map_err(|error| error.to_string())
}

/// Altera volume, mute, solo e saída de uma pista. Pode ser chamado a cada movimento do fader.
#[tauri::command]
fn set_track(
    engine: State<'_, Engine>,
    index: usize,
    settings: TrackSettings,
) -> Result<(), String> {
    engine
        .set_track(index, settings)
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn mixer_status(engine: State<'_, Engine>) -> MixerStatus {
    engine.mixer_status()
}

#[tauri::command]
fn play(engine: State<'_, Engine>) -> Result<(), String> {
    engine.play().map_err(|error| error.to_string())
}

#[tauri::command]
fn pause(engine: State<'_, Engine>) -> Result<(), String> {
    engine.pause().map_err(|error| error.to_string())
}

#[tauri::command]
fn stop(engine: State<'_, Engine>) -> Result<(), String> {
    engine.stop().map_err(|error| error.to_string())
}

#[tauri::command]
fn seek(engine: State<'_, Engine>, frame: u64) -> Result<(), String> {
    engine.seek(frame).map_err(|error| error.to_string())
}

#[tauri::command]
fn transport_status(engine: State<'_, Engine>) -> TransportStatus {
    engine.status()
}

/// Atende à consulta de um driver ASIO, se este processo foi iniciado para isso.
#[cfg(windows)]
pub use audio::asio_probe::run_if_requested as run_asio_probe_if_requested;

pub fn run() {
    tracing_subscriber::fmt::init();
    let engine = Engine::default();
    let audio = AudioControl::spawn(engine.clone()).expect("falha ao iniciar o controle de áudio");
    tracing::info!(info = ?audio.info(), "iniciando StageLock");

    tauri::Builder::default()
        .manage(audio.clone())
        .manage(engine)
        .manage(SongLibrary::default())
        .invoke_handler(tauri::generate_handler![
            engine_info,
            list_audio_devices,
            load_song,
            cancel_song_load,
            open_output,
            close_output,
            output_status,
            cue_song,
            set_track,
            mixer_status,
            play,
            pause,
            stop,
            seek,
            transport_status
        ])
        .build(tauri::generate_context!())
        .expect("falha ao iniciar a aplicação Tauri")
        .run(move |_, event| {
            if matches!(event, RunEvent::Exit) {
                audio.shutdown();
            }
        });
}
