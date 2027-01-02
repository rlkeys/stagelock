mod audio;
mod message;
mod pedal;
mod settings;
mod show;
#[cfg(test)]
mod test_alloc;

use std::io;
use std::path::{Path, PathBuf};

use audio::EngineInfo;
use audio::click::sound::ClickFiles;
use audio::click::tempo::TempoMap;
use audio::control::{AudioControl, AudioControlError, OutputStatus};
use audio::device::DeviceList;
use audio::engine::clock::SongId;
use audio::engine::life_tone::LifeToneSettings;
use audio::engine::mixer::TrackSettings;
use audio::engine::output::{OutputInfo, OutputRequest};
use audio::engine::timeline::{Action, AtEnd};
use audio::engine::{Engine, HoldSilence, LifeToneStatus, LiveStatus, MixerStatus, RescueMoment};
use audio::loader;
use audio::sequence::{
    EntryId, EntrySettings, Marker, Sequence, SequenceStatus, ShowClick, SongBeats, SongWaveform,
    Trim,
};
use audio::watchdog;
use message::Message;
use pedal::{Pedals, Press};
use settings::{SavedOutput, Settings};
use show::{ShowError, ShowKeeper, ShowStatus};
use tauri::ipc::Channel;
use tauri::{Manager, RunEvent, State, WebviewWindow, Wry};
use tauri_plugin_dialog::{DialogExt, FileDialogBuilder};

/// Runs something that may take a while without holding up the UI.
async fn blocking<T, E>(task: impl FnOnce() -> Result<T, E> + Send + 'static) -> Result<T, Message>
where
    T: Send + 'static,
    E: Into<Message> + Send + 'static,
{
    match tauri::async_runtime::spawn_blocking(task).await {
        Ok(result) => result.map_err(Into::into),
        Err(error) => Err(Message::new("app.internal", &error).with("detail", error.to_string())),
    }
}

#[tauri::command]
fn engine_info(audio: State<'_, AudioControl>) -> EngineInfo {
    audio.info().clone()
}

#[tauri::command]
async fn list_audio_devices(audio: State<'_, AudioControl>) -> Result<DeviceList, Message> {
    let audio = audio.inner().clone();
    blocking(move || audio.list_devices()).await
}

/// Asks for the folder of a song. `None` if the operator gave up.
#[tauri::command]
async fn pick_folder(window: WebviewWindow) -> Result<Option<PathBuf>, Message> {
    blocking(move || {
        let folder = window.dialog().file().set_parent(&window);
        let folder = folder.blocking_pick_folder();
        Ok::<_, Message>(folder.and_then(|folder| folder.into_path().ok()))
    })
    .await
}

#[tauri::command(async)]
fn show_status(show: State<'_, ShowKeeper>) -> ShowStatus {
    show.status()
}

/// Starts an empty show. Without `discard`, refused if there are unsaved changes.
#[tauri::command(async)]
fn new_show(show: State<'_, ShowKeeper>, discard: bool) -> Result<(), Message> {
    Ok(show.create(discard)?)
}

/// Asks for a show and opens it. Without `discard`, refused if there are unsaved changes. False if
/// the operator gave up.
#[tauri::command]
async fn open_show(
    window: WebviewWindow,
    show: State<'_, ShowKeeper>,
    discard: bool,
) -> Result<bool, Message> {
    let show = show.inner().clone();
    blocking(move || {
        let Some(path) = show_dialog(&window, &show).blocking_pick_file() else {
            return Ok(false);
        };
        let path = path.into_path().map_err(io::Error::other);
        show.open(path.map_err(ShowError::Read)?, discard)?;
        Ok::<_, ShowError>(true)
    })
    .await
}

/// Saves the show, asking where if it has no file, if the file is gone or with `choose`. False if the operator gave
/// up.
#[tauri::command]
async fn save_show(
    window: WebviewWindow,
    show: State<'_, ShowKeeper>,
    choose: bool,
) -> Result<bool, Message> {
    let show = show.inner().clone();
    blocking(move || {
        let path = match show.save_target().filter(|_| !choose) {
            Some(path) => path,
            None => {
                let mut dialog = show_dialog(&window, &show);
                if let Some(path) = show.path()
                    && let Some(name) = path.with_extension(show::EXTENSION).file_name()
                {
                    dialog = dialog.set_file_name(name.to_string_lossy());
                }
                let Some(path) = dialog.blocking_save_file() else {
                    return Ok(false);
                };
                let path = path.into_path().map_err(io::Error::other);
                path.map_err(ShowError::Write)?
            }
        };
        show.save(path)?;
        Ok::<_, ShowError>(true)
    })
    .await
}

/// Starts in the folder of the current show.
fn show_dialog(window: &WebviewWindow, show: &ShowKeeper) -> FileDialogBuilder<Wry> {
    let dialog = window.dialog().file().set_parent(window);
    let dialog = dialog.add_filter("StageLock", &[show::EXTENSION]);
    match show.path().as_deref().and_then(Path::parent) {
        Some(folder) => dialog.set_directory(folder),
        None => dialog,
    }
}

/// Names of the tracks in a folder, to choose their outputs before the song loads.
#[tauri::command]
async fn list_tracks(folder: PathBuf) -> Result<Vec<String>, Message> {
    blocking(move || loader::list_stems(&folder)).await
}

// Commands without `async` run on the window's thread. Whatever uses the sequence may wait for its
// lock or free gigabytes, so it stays out of there; the transport stays in, to keep its order.

/// Songs in the show, in order, with their loading progress.
#[tauri::command(async)]
fn sequence_status(sequence: State<'_, Sequence>) -> SequenceStatus {
    sequence.status()
}

/// Beats of a song, to ask for whenever its tempo or its length changes.
#[tauri::command(async)]
fn song_beats(sequence: State<'_, Sequence>, id: EntryId) -> Result<SongBeats, Message> {
    Ok(sequence.beats(id)?)
}

/// Waveform of each track of a song, to ask for whenever it becomes `drawable`.
#[tauri::command(async)]
fn song_waveform(sequence: State<'_, Sequence>, id: EntryId) -> Result<SongWaveform, Message> {
    Ok(sequence.waveform(id)?)
}

/// Inserts a folder of stems before position `index`. It is loaded in the background. A `draft` is
/// only part of the show after `configure_song`.
#[tauri::command(async)]
fn insert_song(
    sequence: State<'_, Sequence>,
    index: usize,
    folder: PathBuf,
    settings: EntrySettings,
    draft: bool,
) -> Result<EntryId, Message> {
    Ok(sequence.insert(index, folder, settings, draft)?)
}

#[tauri::command(async)]
fn move_song(sequence: State<'_, Sequence>, id: EntryId, index: usize) -> Result<(), Message> {
    Ok(sequence.move_to(id, index)?)
}

#[tauri::command(async)]
fn remove_song(sequence: State<'_, Sequence>, id: EntryId) -> Result<(), Message> {
    Ok(sequence.remove(id)?)
}

/// Replaces the settings of a song that is not playing.
#[tauri::command(async)]
fn configure_song(
    sequence: State<'_, Sequence>,
    id: EntryId,
    settings: EntrySettings,
) -> Result<(), Message> {
    Ok(sequence.configure(id, settings)?)
}

/// Changes what happens at the end of the song, even while it is playing.
#[tauri::command(async)]
fn set_song_end(sequence: State<'_, Sequence>, id: EntryId, at_end: AtEnd) -> Result<(), Message> {
    Ok(sequence.set_at_end(id, at_end)?)
}

#[tauri::command(async)]
fn set_song_markers(
    sequence: State<'_, Sequence>,
    id: EntryId,
    markers: Vec<Marker>,
) -> Result<(), Message> {
    Ok(sequence.set_markers(id, markers)?)
}

/// Replaces the stops and the repeated sections, with the song stopped or paused.
#[tauri::command(async)]
fn set_song_actions(
    sequence: State<'_, Sequence>,
    id: EntryId,
    actions: Vec<Action>,
) -> Result<(), Message> {
    Ok(sequence.set_actions(id, actions)?)
}

/// Replaces the tempo map, with the song stopped or paused.
#[tauri::command(async)]
fn set_song_tempo(
    sequence: State<'_, Sequence>,
    id: EntryId,
    tempo: Option<TempoMap>,
) -> Result<(), Message> {
    Ok(sequence.set_tempo(id, tempo)?)
}

/// Cuts the start and the end of the song, with the song stopped or paused.
#[tauri::command(async)]
fn set_song_trim(
    sequence: State<'_, Sequence>,
    id: EntryId,
    trim: Trim,
    tempo: Option<TempoMap>,
) -> Result<(), Message> {
    Ok(sequence.set_trim(id, trim, tempo)?)
}

/// Whether the song does without the click of the show, even while it is playing.
#[tauri::command(async)]
fn set_without_click(
    sequence: State<'_, Sequence>,
    id: EntryId,
    without: bool,
) -> Result<(), Message> {
    Ok(sequence.set_without_click(id, without)?)
}

/// Changes volume, mute and output of the click of the whole show, even while a song is playing.
/// May be called on every fader movement.
#[tauri::command(async)]
fn set_show_click(sequence: State<'_, Sequence>, click: ShowClick) -> Result<(), Message> {
    Ok(sequence.set_show_click(click)?)
}

/// Replaces the click sounds for the whole show.
#[tauri::command(async)]
fn set_click_files(sequence: State<'_, Sequence>, files: ClickFiles) -> Result<(), Message> {
    Ok(sequence.set_click_files(files)?)
}

/// Turns the life tone on, adjusts it or turns it off (`null`).
#[tauri::command(async)]
fn set_life_tone(
    sequence: State<'_, Sequence>,
    settings: Option<LifeToneSettings>,
) -> Result<(), Message> {
    Ok(sequence.set_life_tone(settings)?)
}

/// Resumes the life tone after a fault.
#[tauri::command]
fn rearm_life_tone(engine: State<'_, Engine>) -> Result<(), Message> {
    Ok(engine.rearm_life_tone()?)
}

#[tauri::command(async)]
fn life_tone_status(engine: State<'_, Engine>) -> LifeToneStatus {
    engine.life_tone_status()
}

/// Reads the files of a song again after it failed or changed.
#[tauri::command(async)]
fn reload_song(sequence: State<'_, Sequence>, id: EntryId) -> Result<(), Message> {
    Ok(sequence.reload(id)?)
}

/// Examines the files of the whole show again, with the song stopped or paused.
#[tauri::command(async)]
fn check_show(sequence: State<'_, Sequence>) -> Result<(), Message> {
    Ok(sequence.check_again()?)
}

/// Opens the audio interface, in silence, and keeps it for the next sessions. Refused while a song
/// is playing.
#[tauri::command]
async fn open_output(
    audio: State<'_, AudioControl>,
    settings: State<'_, Settings>,
    request: OutputRequest,
) -> Result<OutputInfo, Message> {
    let (audio, settings) = (audio.inner().clone(), settings.inner().clone());
    blocking(move || {
        let info = audio.open_output(request.clone())?;
        let sample_rate = info.sample_rate;
        settings.remember_output(
            &info,
            OutputRequest {
                sample_rate,
                ..request
            },
        );
        Ok::<_, AudioControlError>(info)
    })
    .await
}

/// Last interface opened, in this session or in a previous one.
#[tauri::command(async)]
fn saved_output(settings: State<'_, Settings>) -> Option<SavedOutput> {
    settings.output()
}

/// Opens the panel of the ASIO driver in use and only returns when it is closed.
#[tauri::command]
async fn open_driver_panel(audio: State<'_, AudioControl>) -> Result<(), Message> {
    let audio = audio.inner().clone();
    blocking(move || audio.open_panel()).await
}

#[tauri::command]
async fn close_output(audio: State<'_, AudioControl>) -> Result<(), Message> {
    let audio = audio.inner().clone();
    blocking(move || audio.close_output()).await
}

/// Output state, xruns and callback load.
#[tauri::command(async)]
fn output_status(audio: State<'_, AudioControl>) -> OutputStatus {
    audio.output_status()
}

/// Puts the song in the engine, stopped at the beginning.
#[tauri::command(async)]
fn go_to_song(sequence: State<'_, Sequence>, id: EntryId) -> Result<SongId, Message> {
    Ok(sequence.go_to(id)?)
}

/// Goes to a marker of the current song. While it is playing, `at` is the frame where the jump
/// happens; without it, the jump waits for `moment`.
#[tauri::command(async)]
fn go_to_marker(
    sequence: State<'_, Sequence>,
    song: SongId,
    marker: usize,
    at: Option<u64>,
    moment: RescueMoment,
) -> Result<(), Message> {
    Ok(sequence.go_to_marker(song, marker, at, moment)?)
}

/// Changes volume, mute, solo and output of a track of any song, even while it is playing. May be
/// called on every fader movement.
#[tauri::command(async)]
fn set_track(
    sequence: State<'_, Sequence>,
    id: EntryId,
    name: String,
    settings: TrackSettings,
) -> Result<(), Message> {
    Ok(sequence.set_track(id, &name, settings)?)
}

/// Whether a track goes on sounding while its song is held in silence, from the next hold on.
#[tauri::command(async)]
fn set_while_held(
    sequence: State<'_, Sequence>,
    id: EntryId,
    name: String,
    sounds: bool,
) -> Result<(), Message> {
    Ok(sequence.set_while_held(id, &name, sounds)?)
}

/// Changes the volume of all the tracks of a song together, like `set_track`. The click keeps its
/// own.
#[tauri::command(async)]
fn set_song_gain(sequence: State<'_, Sequence>, id: EntryId, gain: f32) -> Result<(), Message> {
    Ok(sequence.set_gain(id, gain)?)
}

/// Changes the volume of consecutive physical outputs, from `first` on. The life tone is not
/// affected.
#[tauri::command]
fn set_output_volumes(
    engine: State<'_, Engine>,
    first: u16,
    gains: Vec<f32>,
) -> Result<(), Message> {
    Ok(engine.set_output_volumes(first, &gains)?)
}

#[tauri::command(async)]
fn mixer_status(engine: State<'_, Engine>) -> MixerStatus {
    engine.mixer_status()
}

#[tauri::command]
fn play(engine: State<'_, Engine>) -> Result<(), Message> {
    Ok(engine.play()?)
}

#[tauri::command]
fn pause(engine: State<'_, Engine>) -> Result<(), Message> {
    Ok(engine.pause()?)
}

#[tauri::command]
fn stop(engine: State<'_, Engine>) -> Result<(), Message> {
    Ok(engine.stop()?)
}

#[tauri::command]
fn seek(engine: State<'_, Engine>, song: SongId, frame: u64) -> Result<(), Message> {
    Ok(engine.seek(song, frame)?)
}

/// On reaching `at`, continues from `to` without losing the beat.
#[tauri::command]
fn schedule_jump(engine: State<'_, Engine>, song: SongId, at: u64, to: u64) -> Result<(), Message> {
    Ok(engine.schedule_jump(song, at, to)?)
}

#[tauri::command]
fn cancel_jump(engine: State<'_, Engine>) -> Result<(), Message> {
    Ok(engine.cancel_jump()?)
}

/// Moves forward or back (negative) by this many bars, at the end of the current one or on the next
/// beat.
///
/// Returns the master clock when the order arrived, to measure how long the correction takes.
#[tauri::command]
fn jump_bars(
    engine: State<'_, Engine>,
    song: SongId,
    bars: i32,
    moment: RescueMoment,
) -> Result<u64, Message> {
    let arrived = engine.device_frames();
    engine.jump_bars(song, bars, moment)?;
    Ok(arrived)
}

/// At the end of the current bar, goes to the start of the bar containing `frame`.
#[tauri::command]
fn jump_to_bar_of(engine: State<'_, Engine>, song: SongId, frame: u64) -> Result<(), Message> {
    Ok(engine.jump_to_bar_of(song, frame, RescueMoment::Bar)?)
}

/// Repeats the last bars, including the current one, until `release_repeat`, with every track or in
/// `silence`. Returns the same as `jump_bars`.
#[tauri::command]
fn hold_bars(
    engine: State<'_, Engine>,
    song: SongId,
    bars: u32,
    moment: RescueMoment,
    silence: Option<HoldSilence>,
) -> Result<u64, Message> {
    let arrived = engine.device_frames();
    engine.hold_bars(song, bars, moment, silence.as_ref())?;
    Ok(arrived)
}

/// Repeats a section of the current song until `release_repeat`.
#[tauri::command]
fn hold_section(
    engine: State<'_, Engine>,
    song: SongId,
    start: u64,
    end: u64,
) -> Result<(), Message> {
    Ok(engine.hold(song, start, end)?)
}

#[tauri::command]
fn release_repeat(engine: State<'_, Engine>) -> Result<(), Message> {
    Ok(engine.release_repeat()?)
}

/// Sends each press of a pedal on these MIDI ports to `screen`, which takes the place of the one
/// before. Without `ports`, listens to all of them.
#[tauri::command]
fn listen_to_pedals(pedals: State<'_, Pedals>, ports: Option<Vec<String>>, screen: Channel<Press>) {
    pedals.listen(ports, screen);
}

/// Position and levels, for the screen to follow.
#[tauri::command(async)]
fn live_status(engine: State<'_, Engine>) -> LiveStatus {
    engine.live_status()
}

/// Answers an ASIO driver query, if this process was started for that.
#[cfg(windows)]
pub use audio::asio_probe::run_if_requested as run_asio_probe_if_requested;

pub fn run() {
    tracing_subscriber::fmt::init();
    let engine = Engine::default();
    let audio = AudioControl::spawn(engine.clone()).expect("failed to start audio control");
    let sequence = Sequence::spawn(engine.clone()).expect("failed to start preloading");
    let pedals = Pedals::spawn().expect("failed to start the pedals");
    watchdog::spawn(engine.clone()).expect("failed to start the audio watchdog");
    #[cfg(windows)]
    audio::console::close_output_on_exit(audio.clone());
    tracing::info!(info = ?audio.info(), "starting StageLock");

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(audio.clone())
        .manage(engine)
        .manage(sequence.clone())
        .manage(pedals)
        .invoke_handler(tauri::generate_handler![
            engine_info,
            list_audio_devices,
            pick_folder,
            list_tracks,
            show_status,
            new_show,
            open_show,
            save_show,
            sequence_status,
            song_beats,
            song_waveform,
            insert_song,
            move_song,
            remove_song,
            configure_song,
            set_song_end,
            set_song_markers,
            set_song_actions,
            set_song_tempo,
            set_song_trim,
            set_without_click,
            set_show_click,
            set_click_files,
            set_life_tone,
            rearm_life_tone,
            life_tone_status,
            reload_song,
            check_show,
            open_output,
            saved_output,
            open_driver_panel,
            close_output,
            output_status,
            go_to_song,
            go_to_marker,
            set_track,
            set_while_held,
            set_song_gain,
            set_output_volumes,
            mixer_status,
            play,
            pause,
            stop,
            seek,
            schedule_jump,
            cancel_jump,
            jump_bars,
            jump_to_bar_of,
            hold_bars,
            hold_section,
            release_repeat,
            listen_to_pedals,
            live_status
        ])
        .build(tauri::generate_context!())
        .expect("failed to start the Tauri application");

    // The tests use a folder of their own, so they never touch the show of the operator.
    let data = match std::env::var_os("STAGELOCK_DATA_DIR") {
        Some(folder) => folder.into(),
        None => app
            .path()
            .app_data_dir()
            .expect("failed to find the data folder"),
    };
    let show = ShowKeeper::spawn(sequence, &data).expect("failed to start keeping the show");
    // The windows only exist once the app runs, so no command arrives before this.
    app.manage(show.clone());
    let settings = Settings::load(&data);
    // Opening a driver that another StageLock is using could interrupt its show.
    if let Some(saved) = settings.output().filter(|_| show.is_only_app()) {
        audio.restore_output(saved.request);
    }
    app.manage(settings);
    app.run(move |_, event| {
        if matches!(event, RunEvent::Exit) {
            audio.shutdown();
            show.keep();
        }
    });
}
