mod audio;
#[cfg(test)]
mod test_alloc;

use std::path::PathBuf;

use audio::EngineInfo;
use audio::control::{AudioControl, OutputStatus};
use audio::device::DeviceList;
use audio::engine::clock::SongId;
use audio::engine::mixer::TrackSettings;
use audio::engine::output::{OutputInfo, OutputRequest};
use audio::engine::timeline::AtEnd;
use audio::engine::{Engine, MixerStatus, TransportStatus};
use audio::sequence::{EntryId, EntrySettings, Marker, Sequence, SequenceStatus};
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

/// Músicas do show, na ordem, com o andamento do carregamento.
#[tauri::command]
fn sequence_status(sequence: State<'_, Sequence>) -> SequenceStatus {
    sequence.status()
}

/// Insere uma pasta de stems antes da posição `index`. Ela é carregada em segundo plano.
#[tauri::command]
fn insert_song(
    sequence: State<'_, Sequence>,
    index: usize,
    folder: PathBuf,
    settings: EntrySettings,
) -> Result<EntryId, String> {
    sequence
        .insert(index, folder, settings)
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn move_song(sequence: State<'_, Sequence>, id: EntryId, index: usize) -> Result<(), String> {
    sequence
        .move_to(id, index)
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn remove_song(sequence: State<'_, Sequence>, id: EntryId) -> Result<(), String> {
    sequence.remove(id).map_err(|error| error.to_string())
}

/// Substitui os ajustes de uma música que não está no motor.
#[tauri::command]
fn configure_song(
    sequence: State<'_, Sequence>,
    id: EntryId,
    settings: EntrySettings,
) -> Result<(), String> {
    sequence
        .configure(id, settings)
        .map_err(|error| error.to_string())
}

/// Muda o que ocorre no fim da música, mesmo com ela tocando.
#[tauri::command]
fn set_song_end(sequence: State<'_, Sequence>, id: EntryId, at_end: AtEnd) -> Result<(), String> {
    sequence
        .set_at_end(id, at_end)
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn set_song_markers(
    sequence: State<'_, Sequence>,
    id: EntryId,
    markers: Vec<Marker>,
) -> Result<(), String> {
    sequence
        .set_markers(id, markers)
        .map_err(|error| error.to_string())
}

/// Lê de novo os arquivos de uma música que falhou ou mudou.
#[tauri::command]
fn reload_song(sequence: State<'_, Sequence>, id: EntryId) -> Result<(), String> {
    sequence.reload(id).map_err(|error| error.to_string())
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

/// Coloca a música no motor, parada no início.
#[tauri::command]
fn go_to_song(sequence: State<'_, Sequence>, id: EntryId) -> Result<SongId, String> {
    sequence.go_to(id).map_err(|error| error.to_string())
}

/// Vai a uma marcação da música atual. Com ela tocando, `at` é o frame em que o salto ocorre.
#[tauri::command]
fn go_to_marker(
    sequence: State<'_, Sequence>,
    song: SongId,
    marker: usize,
    at: Option<u64>,
) -> Result<(), String> {
    sequence
        .go_to_marker(song, marker, at)
        .map_err(|error| error.to_string())
}

/// Altera volume, mute, solo e saída de uma pista. Pode ser chamado a cada movimento do fader.
#[tauri::command]
fn set_track(
    sequence: State<'_, Sequence>,
    song: SongId,
    index: usize,
    settings: TrackSettings,
) -> Result<(), String> {
    sequence
        .set_track(song, index, settings)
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
fn seek(engine: State<'_, Engine>, song: SongId, frame: u64) -> Result<(), String> {
    engine.seek(song, frame).map_err(|error| error.to_string())
}

/// Ao chegar a `at`, segue de `to`, sem perder o tempo.
#[tauri::command]
fn schedule_jump(engine: State<'_, Engine>, song: SongId, at: u64, to: u64) -> Result<(), String> {
    engine
        .schedule_jump(song, at, to)
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn cancel_jump(engine: State<'_, Engine>) -> Result<(), String> {
    engine.cancel_jump().map_err(|error| error.to_string())
}

/// Repete um trecho da música atual até `release_repeat`.
#[tauri::command]
fn hold_section(
    engine: State<'_, Engine>,
    song: SongId,
    start: u64,
    end: u64,
) -> Result<(), String> {
    engine
        .hold(song, start, end)
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn release_repeat(engine: State<'_, Engine>) -> Result<(), String> {
    engine.release_repeat().map_err(|error| error.to_string())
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
    let sequence = Sequence::spawn(engine.clone()).expect("falha ao iniciar o pré-carregamento");
    tracing::info!(info = ?audio.info(), "iniciando StageLock");

    tauri::Builder::default()
        .manage(audio.clone())
        .manage(engine)
        .manage(sequence)
        .invoke_handler(tauri::generate_handler![
            engine_info,
            list_audio_devices,
            sequence_status,
            insert_song,
            move_song,
            remove_song,
            configure_song,
            set_song_end,
            set_song_markers,
            reload_song,
            open_output,
            close_output,
            output_status,
            go_to_song,
            go_to_marker,
            set_track,
            mixer_status,
            play,
            pause,
            stop,
            seek,
            schedule_jump,
            cancel_jump,
            hold_section,
            release_repeat,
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
