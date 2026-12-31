//! Show sequence: the order of the songs, the settings of each one and preloading.
//!
//! The engine only receives the ready songs that come right after the current one. One that is not
//! ready breaks the queue: none is ever skipped.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::click::sound::{ClickFiles, ClickSounds};
use super::click::tempo::{BeatGrid, TempoMap};
use super::engine::clock::{SongId, TransportState};
use super::engine::life_tone::LifeToneSettings;
use super::engine::mixer::TrackSettings;
use super::engine::timeline::{Action, AtEnd, convert_frame};
use super::engine::{ClickSetup, Engine, EngineError, RescueMoment, SongSetup};
use super::loader::priority::LowPriority;
use super::loader::{LoadError, RejectedFile, Song, SongSummary, load_folder, memory};
use crate::message::{Explain, Message};

/// How often the thread follows the engine when there is nothing to load.
const TICK: Duration = Duration::from_millis(100);
/// Wait before trying again when RAM is not enough: another program may have freed some.
const MEMORY_RETRY: Duration = Duration::from_secs(10);
/// Time for the callback to return a discarded song.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(2);
/// If the system refuses to keep a song in physical memory, interval between the attempts. The song
/// is also read, so that it does not go to the disk.
const KEEP_RESIDENT: Duration = Duration::from_secs(30);

/// Identifies a sequence item for as long as the sequence exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryId(u32);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackEntry {
    /// File name. By index, a missing file would send the guide to another track's output.
    pub name: String,
    pub settings: TrackSettings,
}

/// Click of a song.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClickEntry {
    pub map: TempoMap,
    /// Volume, mute, solo and output.
    pub settings: TrackSettings,
}

/// Named place in the song, to go straight to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Marker {
    pub name: String,
    pub at: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EntrySettings {
    pub tracks: Vec<TrackEntry>,
    pub at_end: AtEnd,
    pub actions: Vec<Action>,
    pub markers: Vec<Marker>,
    /// `None`: no click.
    pub click: Option<ClickEntry>,
    /// Rate used to count the frames above. Zero: the output's.
    pub sample_rate: u32,
}

/// What is saved of a show, without anything that belongs to this computer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Show {
    /// Folder and settings of each song, in order.
    pub songs: Vec<(PathBuf, EntrySettings)>,
    pub click_files: ClickFiles,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum SequenceError {
    #[error("the song is no longer in the sequence")]
    NoEntry,
    #[error("the song is in use; change to another song first")]
    InUse,
    #[error("the song is not ready to play yet")]
    NotReady,
    #[error("the marker does not exist")]
    NoMarker,
    #[error("the song is playing; pause or stop it first")]
    Playing,
    #[error("while the song is playing, the jump point must be given")]
    NeedsMoment,
    /// Reason given by the engine or by the tempo map.
    #[error("{0}")]
    Refused(Message),
    #[error(transparent)]
    Engine(#[from] EngineError),
}

impl Explain for SequenceError {
    fn explain(&self) -> Message {
        match self {
            Self::NoEntry => Message::new("sequence.noEntry", self),
            Self::InUse => Message::new("sequence.inUse", self),
            Self::NotReady => Message::new("sequence.notReady", self),
            Self::NoMarker => Message::new("sequence.noMarker", self),
            Self::Playing => Message::new("sequence.playing", self),
            Self::NeedsMoment => Message::new("sequence.needsMoment", self),
            Self::Refused(reason) => reason.clone(),
            Self::Engine(error) => error.explain(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum EntryState {
    /// Waiting to load. There is a reason if memory is short.
    Waiting {
        reason: Option<Message>,
    },
    /// From 0 to 1.
    Loading {
        fraction: f32,
    },
    Ready,
    /// Loaded, but these tracks have no output defined.
    NeedsRouting {
        tracks: Vec<String>,
    },
    Failed {
        reason: Message,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryStatus {
    pub id: EntryId,
    pub folder: PathBuf,
    /// Not in the show yet: the operator is still choosing its outputs.
    pub draft: bool,
    pub state: EntryState,
    pub settings: EntrySettings,
    /// `None` if it is not in memory.
    pub song: Option<SongSummary>,
    /// Configured tracks whose file was not loaded. The UI should warn about them.
    pub absent_tracks: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SequenceStatus {
    pub entries: Vec<EntryStatus>,
    /// Last song in the engine that belongs to the sequence.
    pub current: Option<EntryId>,
    /// The next song, if it cannot play yet. The engine will stop in silence at the end of the
    /// current one.
    pub blocked: Option<EntryId>,
    pub click_files: ClickFiles,
    /// Click sounds that could not be used: the synthesized one plays instead. The UI should warn
    /// about them.
    pub rejected_click_files: Vec<RejectedFile>,
    /// The system refused to keep the current or the next song in physical memory. The UI should
    /// warn about it.
    pub unpinned: Option<Message>,
}

enum Problem {
    NeedsRouting(Vec<String>),
    /// Settings refused by the engine. Cleared when reconfiguring or changing outputs.
    Settings(Message),
    Load(Message),
}

struct Entry {
    id: EntryId,
    folder: PathBuf,
    /// Loads like the others, but is not saved. Ends when its settings are confirmed.
    draft: bool,
    settings: EntrySettings,
    setup: Option<Arc<SongSetup>>,
    problem: Option<Problem>,
}

struct LoadedClick {
    sounds: Arc<ClickSounds>,
    rejected: Vec<RejectedFile>,
}

struct Loading {
    folder: PathBuf,
    cancel: Arc<AtomicBool>,
    /// `f32` bits. Atomic so the low-priority thread does not compete for the lock.
    fraction: Arc<AtomicU32>,
}

/// Memory cannot hold this song right now.
struct Full {
    folder: PathBuf,
    reason: Message,
    since: Instant,
}

#[derive(Default)]
struct State {
    entries: Vec<Entry>,
    next_id: u32,
    /// Rate of the last open output.
    sample_rate: Option<u32>,
    /// Which output was open when the engine was last checked.
    output: u64,
    current: Option<EntryId>,
    /// Requested by the operator before it was ready.
    wanted: Option<EntryId>,
    /// Songs in memory, by folder, all at the output rate.
    songs: Vec<(PathBuf, Arc<Song>)>,
    loading: Option<Loading>,
    /// Songs that did not fit. While there are any, only the urgent ones are tried.
    full: Vec<Full>,
    click_files: ClickFiles,
    /// At the output rate. `None` until the loading thread prepares them.
    click: Option<LoadedClick>,
    unpinned: Option<Message>,
    /// To be freed without holding the lock.
    unused: Vec<Arc<Song>>,
}

impl State {
    fn index(&self, id: EntryId) -> Result<usize, SequenceError> {
        let index = self.entries.iter().position(|entry| entry.id == id);
        index.ok_or(SequenceError::NoEntry)
    }

    fn entry(&mut self, id: EntryId) -> Result<&mut Entry, SequenceError> {
        let entry = self.entries.iter_mut().find(|entry| entry.id == id);
        entry.ok_or(SequenceError::NoEntry)
    }

    fn song(&self, folder: &Path) -> Option<&Arc<Song>> {
        let found = self.songs.iter().find(|(path, _)| path == folder);
        found.map(|(_, song)| song)
    }

    fn current_index(&self) -> Option<usize> {
        self.index(self.current?).ok()
    }

    fn wanted_index(&self) -> Option<usize> {
        self.index(self.wanted?).ok()
    }

    /// First song after the current one.
    fn next_index(&self) -> usize {
        self.current_index().map_or(0, |index| index + 1)
    }

    /// The current song, the one requested by the operator and the next: they may use all the
    /// available memory.
    fn urgent(&self) -> impl Iterator<Item = usize> {
        [
            self.current_index(),
            self.wanted_index(),
            Some(self.next_index()),
        ]
        .into_iter()
        .flatten()
        .filter(|&index| index < self.entries.len())
    }

    /// Folders from the most to the least needed, without duplicates. Songs already played are left
    /// out.
    fn priorities(&self) -> Vec<&Path> {
        let count = self.entries.len();
        let after_wanted = self.wanted_index().map_or(count..count, |i| i..count);
        let mut folders: Vec<&Path> = Vec::new();
        let order = self
            .urgent()
            .chain(after_wanted)
            .chain(self.next_index()..count);
        for index in order {
            let folder = self.entries[index].folder.as_path();
            if !folders.contains(&folder) {
                folders.push(folder);
            }
        }
        folders
    }

    /// Next folder to load.
    fn next_load(&self) -> Option<PathBuf> {
        let failed = |folder: &Path| {
            let mut entries = self.entries.iter().filter(|entry| entry.folder == folder);
            entries.any(|entry| matches!(entry.problem, Some(Problem::Load(_))))
        };
        let allowed = |folder: &Path| {
            self.full.is_empty()
                || (self.full.iter().all(|full| full.folder != folder)
                    && self.urgent().any(|i| self.entries[i].folder == folder))
        };
        let mut folders = self.priorities().into_iter();
        let next = folders
            .find(|folder| self.song(folder).is_none() && !failed(folder) && allowed(folder));
        next.map(Path::to_path_buf)
    }

    /// Discards songs less needed than `folder` until `bytes` are freed. If all of them are not
    /// enough, discards none.
    fn evict(&mut self, folder: &Path, bytes: u64) -> Option<Vec<Weak<Song>>> {
        let priorities = self.priorities();
        let rank = |folder: &Path| priorities.iter().position(|other| *other == folder);
        let own_rank = rank(folder)?;
        let entry_index = |folder: &Path| {
            let index = self.entries.iter().position(|entry| entry.folder == folder);
            index.unwrap_or(0)
        };
        // First the ones already played, from oldest to newest; then the most distant ones.
        let mut candidates: Vec<_> = self
            .songs
            .iter()
            .filter(|(path, _)| rank(path).is_none_or(|rank| rank > own_rank))
            .map(|(path, song)| {
                let order = match rank(path) {
                    None => (0, entry_index(path)),
                    Some(rank) => (1, usize::MAX - rank),
                };
                (order, path.clone(), song.bytes())
            })
            .collect();
        candidates.sort_by_key(|(order, ..)| *order);
        let mut freed = 0;
        let mut chosen = Vec::new();
        for (_, path, size) in candidates {
            if freed >= bytes {
                break;
            }
            freed += size;
            chosen.push(path);
        }
        if freed < bytes {
            return None;
        }
        Some(chosen.iter().filter_map(|path| self.forget(path)).collect())
    }

    /// Removes the song from memory. It is only freed once the engine stops using it too.
    fn forget(&mut self, folder: &Path) -> Option<Weak<Song>> {
        for entry in &mut self.entries {
            if entry.folder == folder {
                entry.setup = None;
            }
        }
        let index = self.songs.iter().position(|(path, _)| path == folder)?;
        let (_, song) = self.songs.swap_remove(index);
        let weak = Arc::downgrade(&song);
        self.unused.push(song);
        Some(weak)
    }

    /// Brings the state in line with the engine and sends it the upcoming songs.
    fn refresh(&mut self, engine: &Engine) {
        // Without an output there is no way to know the rate. What is in memory stays there.
        let Some(sample_rate) = engine.sample_rate() else {
            return;
        };
        if self.sample_rate.replace(sample_rate) != Some(sample_rate) {
            let folders: Vec<_> = self.songs.iter().map(|(path, _)| path.clone()).collect();
            for folder in folders {
                self.forget(&folder);
            }
            for entry in &mut self.entries {
                entry.problem = None;
            }
            self.full.clear();
            self.click = None;
            self.cancel_loading();
        }
        let output = engine.outputs_opened();
        if std::mem::replace(&mut self.output, output) != output {
            // Another interface may have the outputs that were missing.
            self.forget_refusals();
        }
        let playing = engine.current();
        if let Some((_, tag)) = playing
            && self.current != Some(EntryId(tag))
            && self.index(EntryId(tag)).is_ok()
        {
            self.current = Some(EntryId(tag));
            self.full.clear();
        }
        self.wanted.take_if(|wanted| self.current == Some(*wanted));

        let sounds = self.click.as_ref().map(|click| &click.sounds);
        let songs = &self.songs;
        for entry in &mut self.entries {
            // The one in the engine holds the settings in use; it gets the new sounds when it
            // returns there.
            if playing.is_none_or(|(_, tag)| tag != entry.id.0) {
                entry.drop_old_click(sounds);
            }
            if entry.settings.click.is_some() && sounds.is_none() {
                continue;
            }
            if entry.setup.is_none()
                && entry.problem.is_none()
                && let Some((_, song)) = songs.iter().find(|(path, _)| *path == entry.folder)
            {
                match entry.prepare(song, engine, sounds) {
                    Ok(setup) => entry.setup = Some(setup),
                    Err(problem) => entry.problem = Some(problem),
                }
            }
        }
        if let Some((song, _)) = playing {
            let following = self.entries.get(self.next_index()..).unwrap_or_default();
            let ready = following.iter().map_while(|entry| entry.setup.clone());
            let ready: Vec<_> = ready.collect();
            let more_pending = ready.len() < following.len();
            // If the song has just changed or the output was lost, the next call fixes it.
            if let Err(error) = engine.set_queue(song, &ready, more_pending) {
                tracing::debug!(%error, "queue not sent yet");
            }
        }
    }

    /// Lets the engine evaluate again the settings it refused.
    fn forget_refusals(&mut self) {
        for entry in &mut self.entries {
            entry
                .problem
                .take_if(|problem| matches!(problem, Problem::Settings(_)));
        }
    }

    fn forget_load_failure(&mut self, folder: &Path) {
        for entry in &mut self.entries {
            if entry.folder == folder {
                entry
                    .problem
                    .take_if(|problem| matches!(problem, Problem::Load(_)));
            }
        }
    }

    fn cancel_loading(&self) {
        if let Some(loading) = &self.loading {
            loading.cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl Entry {
    /// If the click sounds changed, the setup has to be rebuilt.
    fn drop_old_click(&mut self, sounds: Option<&Arc<ClickSounds>>) {
        if let Some(sounds) = sounds {
            self.setup.take_if(|setup| !setup.uses_sounds(sounds));
        }
    }

    fn uses_output(&self, output: u16) -> bool {
        let tracks = self.settings.tracks.iter().map(|track| &track.settings);
        let click = self.settings.click.iter().map(|click| &click.settings);
        tracks.chain(click).any(|track| track.output.covers(output))
    }

    fn prepare(
        &self,
        song: &Arc<Song>,
        engine: &Engine,
        sounds: Option<&Arc<ClickSounds>>,
    ) -> Result<Arc<SongSetup>, Problem> {
        let mut tracks = Vec::with_capacity(song.stems.len());
        let mut missing = Vec::new();
        for stem in &song.stems {
            let found = self.settings.tracks.iter().find(|t| t.name == stem.name);
            match found {
                Some(track) => tracks.push(track.settings),
                None => missing.push(stem.name.clone()),
            }
        }
        if !missing.is_empty() {
            return Err(Problem::NeedsRouting(missing));
        }
        let (from, to) = (self.settings.sample_rate, song.sample_rate);
        let frames = song.frames() as u64;
        let actions = self.settings.actions.iter();
        let actions: Vec<_> = actions.map(|a| a.at_rate(from, to, frames)).collect();
        let at_end = self.settings.at_end.at_rate(from, to);
        let click = match (&self.settings.click, sounds) {
            (Some(_), None) => {
                let reason = "the click sounds have not loaded yet; try again";
                return Err(Problem::Settings(Message::new(
                    "sequence.soundsLoading",
                    reason,
                )));
            }
            (Some(click), Some(sounds)) => Some(ClickSetup {
                grid: BeatGrid::new(&click.map, from, frames, to)
                    .map_err(|error| Problem::Settings(error.into()))?,
                sounds: Arc::clone(sounds),
                settings: click.settings,
            }),
            (None, _) => None,
        };
        engine
            .setup(
                Arc::clone(song),
                &tracks,
                &actions,
                at_end,
                click,
                self.id.0,
            )
            .map_err(|error| Problem::Settings(error.into()))
    }
}

/// Access to the sequence, shared by the UI commands and the loading thread.
#[derive(Clone)]
pub struct Sequence(Arc<Shared>);

struct Shared {
    engine: Engine,
    state: Mutex<State>,
    changed: Condvar,
}

impl Sequence {
    /// Creates the sequence and the thread that loads it, which lives until the app exits.
    pub fn spawn(engine: Engine) -> std::io::Result<Self> {
        let sequence = Self::new(engine);
        let preloader = Preloader::new(
            sequence.clone(),
            Box::new(memory::available_bytes),
            memory::total_bytes() / 2,
        );
        std::thread::Builder::new()
            .name("audio-preload".into())
            .spawn(move || preloader.run())?;
        Ok(sequence)
    }

    /// Without the loading thread.
    #[cfg(test)]
    pub fn idle(engine: Engine) -> Self {
        Self::new(engine)
    }

    fn new(engine: Engine) -> Self {
        Self(Arc::new(Shared {
            engine,
            state: Mutex::default(),
            changed: Condvar::new(),
        }))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        let state = self.0.state.lock();
        state.unwrap_or_else(PoisonError::into_inner)
    }

    /// Applies a change and passes it on to the engine and the loader.
    fn edit<T>(
        &self,
        change: impl FnOnce(&mut State, &Engine) -> Result<T, SequenceError>,
    ) -> Result<T, SequenceError> {
        let mut state = self.state();
        // The callback may have moved to another song.
        state.refresh(&self.0.engine);
        let result = change(&mut state, &self.0.engine)?;
        state.full.clear();
        state.refresh(&self.0.engine);
        let next = state.next_load();
        if state.loading.as_ref().map(|loading| &loading.folder) != next.as_ref() {
            state.cancel_loading();
        }
        let unused = std::mem::take(&mut state.unused);
        drop(state);
        drop(unused);
        self.0.changed.notify_all();
        Ok(result)
    }

    /// The show as it would be saved now.
    pub fn show(&self) -> Show {
        let state = self.state();
        let songs = state.entries.iter().filter(|entry| !entry.draft);
        let songs = songs.map(|entry| {
            let mut settings = entry.settings.clone();
            if settings.sample_rate == 0 {
                // In a file, "the rate of the output" would mean nothing.
                settings.sample_rate = state.sample_rate.unwrap_or(0);
            }
            (entry.folder.clone(), settings)
        });
        Show {
            songs: songs.collect(),
            click_files: state.click_files.clone(),
        }
    }

    /// Changes the whole show. Refused while a song is playing; one that is paused leaves the
    /// engine. The files are read again.
    pub fn replace(&self, show: Show) -> Result<(), SequenceError> {
        self.edit(|state, engine| {
            engine.unload().map_err(|error| match error {
                EngineError::Playing => SequenceError::Playing,
                error => error.into(),
            })?;
            let songs = std::mem::take(&mut state.songs);
            state.unused.extend(songs.into_iter().map(|(_, song)| song));
            state.cancel_loading();
            state.current = None;
            state.wanted = None;
            if state.click_files != show.click_files {
                state.click_files = show.click_files;
                state.click = None;
            }
            state.entries.clear();
            for (folder, settings) in show.songs {
                state.next_id += 1;
                state.entries.push(Entry {
                    id: EntryId(state.next_id),
                    folder,
                    draft: false,
                    settings,
                    setup: None,
                    problem: None,
                });
            }
            Ok(())
        })
    }

    /// Inserts before position `index`, or at the end if it does not exist. A `draft` starts
    /// loading, but is only part of the show once `configure` or `set_track` confirms it.
    pub fn insert(
        &self,
        index: usize,
        folder: PathBuf,
        settings: EntrySettings,
        draft: bool,
    ) -> Result<EntryId, SequenceError> {
        self.edit(|state, _| {
            state.next_id += 1;
            let id = EntryId(state.next_id);
            let index = index.min(state.entries.len());
            // Inserting a folder that failed again means asking for another attempt.
            state.forget_load_failure(&folder);
            let entry = Entry {
                id,
                folder,
                draft,
                settings,
                setup: None,
                problem: None,
            };
            state.entries.insert(index, entry);
            Ok(id)
        })
    }

    /// Moves the song to position `index`, counted without it.
    pub fn move_to(&self, id: EntryId, index: usize) -> Result<(), SequenceError> {
        self.edit(|state, _| {
            let from = state.index(id)?;
            let entry = state.entries.remove(from);
            state.entries.insert(index.min(state.entries.len()), entry);
            Ok(())
        })
    }

    pub fn remove(&self, id: EntryId) -> Result<(), SequenceError> {
        self.edit(|state, _| {
            let index = state.index(id)?;
            if state.current == Some(id) {
                return Err(SequenceError::InUse);
            }
            let removed = state.entries.remove(index);
            if state.entries.iter().all(|e| e.folder != removed.folder) {
                state.forget(&removed.folder);
            }
            Ok(())
        })
    }

    /// Replaces the settings. If the song is in the engine, use `set_track`, `set_at_end`,
    /// `set_markers`, `set_click` and `set_click_track`.
    pub fn configure(&self, id: EntryId, settings: EntrySettings) -> Result<(), SequenceError> {
        self.edit(|state, engine| {
            if engine.current().is_some_and(|(_, tag)| tag == id.0) {
                return Err(SequenceError::InUse);
            }
            let entry = state.entry(id)?;
            entry.settings = settings;
            entry.draft = false;
            entry.setup = None;
            entry
                .problem
                .take_if(|problem| !matches!(problem, Problem::Load(_)));
            Ok(())
        })
    }

    /// Changes what happens at the end, even while the song is playing.
    pub fn set_at_end(&self, id: EntryId, at_end: AtEnd) -> Result<(), SequenceError> {
        self.edit(|state, engine| {
            let rate = engine.sample_rate();
            let entry = state.entry(id)?;
            entry.settings.at_end = at_end;
            if let (Some(setup), Some(rate)) = (&entry.setup, rate) {
                setup.set_at_end(at_end.at_rate(entry.settings.sample_rate, rate));
            }
            Ok(())
        })
    }

    pub fn set_markers(&self, id: EntryId, markers: Vec<Marker>) -> Result<(), SequenceError> {
        self.edit(|state, _| {
            state.entry(id)?.settings.markers = markers;
            Ok(())
        })
    }

    /// Replaces the tempo map and click settings. The song in the engine must not be playing; it
    /// stays stopped at the same position.
    pub fn set_click(&self, id: EntryId, click: Option<ClickEntry>) -> Result<(), SequenceError> {
        self.edit(|state, engine| {
            let sounds = state.click.as_ref().map(|click| Arc::clone(&click.sounds));
            let status = engine.status();
            let in_engine = engine.current().is_some_and(|(_, tag)| tag == id.0);
            if in_engine && status.state.is_running() {
                return Err(SequenceError::Playing);
            }
            let song = state.song(&state.entries[state.index(id)?].folder).cloned();
            let entry = state.entry(id)?;
            let previous = std::mem::replace(&mut entry.settings.click, click);
            let Some(song) = song.filter(|_| in_engine) else {
                entry.setup = None;
                entry
                    .problem
                    .take_if(|problem| !matches!(problem, Problem::Load(_)));
                return Ok(());
            };
            // If refused, everything stays as it was: the sequence must not lose its link to the
            // song in the engine.
            let result = match entry.prepare(&song, engine, sounds.as_ref()) {
                Ok(setup) => engine
                    .cue(&setup)
                    .map(|song| (song, setup))
                    .map_err(SequenceError::from),
                Err(Problem::Settings(reason) | Problem::Load(reason)) => {
                    Err(SequenceError::Refused(reason))
                }
                Err(Problem::NeedsRouting(_)) => Err(SequenceError::NotReady),
            };
            match result {
                Ok((song, setup)) => {
                    entry.setup = Some(setup);
                    entry.problem = None;
                    Ok(engine.seek(song, status.position_frames)?)
                }
                Err(error) => {
                    entry.settings.click = previous;
                    Err(error)
                }
            }
        })
    }

    /// Replaces the click sounds for the whole show. The song in the engine keeps the current ones
    /// until it is placed there again.
    pub fn set_click_files(&self, files: ClickFiles) -> Result<(), SequenceError> {
        self.edit(|state, _| {
            state.click_files = files;
            state.click = None;
            // These are short files: they do not wait for the song being loaded, which restarts
            // afterwards.
            state.cancel_loading();
            Ok(())
        })
    }

    /// Turns the life tone on, adjusts it or turns it off. No song in the show may use its output.
    pub fn set_life_tone(&self, settings: Option<LifeToneSettings>) -> Result<(), SequenceError> {
        self.edit(|state, engine| {
            if let Some(tone) = settings
                && state.entries.iter().any(|e| e.uses_output(tone.output))
            {
                return Err(EngineError::OutputInUse(tone.output).into());
            }
            engine.set_life_tone(settings)?;
            // A song refused because of the tone's previous output may be fine now.
            state.forget_refusals();
            Ok(())
        })
    }

    /// Reads the files again after they were fixed.
    pub fn reload(&self, id: EntryId) -> Result<(), SequenceError> {
        self.edit(|state, _| {
            let folder = state.entry(id)?.folder.clone();
            if let Some(current) = state.current_index()
                && state.entries[current].folder == folder
            {
                return Err(SequenceError::InUse);
            }
            state.forget(&folder);
            for entry in &mut state.entries {
                if entry.folder == folder {
                    entry.problem = None;
                }
            }
            if state.loading.as_ref().is_some_and(|l| l.folder == folder) {
                // It may have already read the old version of some file.
                state.cancel_loading();
            }
            Ok(())
        })
    }

    /// Puts the song in the engine, stopped at the beginning. If it is not ready, it moves to the
    /// front of the loading order and the request must be repeated.
    pub fn go_to(&self, id: EntryId) -> Result<SongId, SequenceError> {
        self.edit(|state, engine| {
            let index = state.index(id)?;
            let sounds = state.click.as_ref().map(|click| Arc::clone(&click.sounds));
            state.entries[index].drop_old_click(sounds.as_ref());
            state.refresh(engine);
            let Some(setup) = state.entries[index].setup.clone() else {
                state.wanted = Some(id);
                return Ok(None);
            };
            let song = engine.cue(&setup)?;
            state.wanted = None;
            state.current = Some(id);
            Ok(Some(song))
        })?
        .ok_or(SequenceError::NotReady)
    }

    /// Goes to a marker of the current song. Immediately if it is stopped; if playing, only on
    /// reaching frame `at`, so the band does not lose the beat. Without `at`, waits for `moment` and
    /// enters in the marker's bar.
    pub fn go_to_marker(
        &self,
        song: SongId,
        marker: usize,
        at: Option<u64>,
        moment: RescueMoment,
    ) -> Result<(), SequenceError> {
        let (state, engine) = (self.state(), &self.0.engine);
        let id = self.entry_of(song)?;
        let rate = engine.sample_rate().ok_or(EngineError::NoOutput)?;
        let settings = &state.entries[state.index(id)?].settings;
        let marker = settings.markers.get(marker);
        let marker = marker.ok_or(SequenceError::NoMarker)?;
        let to = convert_frame(marker.at, settings.sample_rate, rate);
        if engine.status().state == TransportState::Playing {
            let result = match at {
                Some(at) => engine.schedule_jump(song, at, to),
                None => engine.jump_to_bar_of(song, to, moment),
            };
            result.map_err(|error| match error {
                EngineError::NoTempoMap => SequenceError::NeedsMoment,
                error => error.into(),
            })
        } else {
            Ok(engine.seek(song, to)?)
        }
    }

    /// Item of the current song, if it is still this one. Check before changing anything in the
    /// engine: afterwards, the callback may have already moved to the next one.
    fn entry_of(&self, song: SongId) -> Result<EntryId, SequenceError> {
        match self.0.engine.current() {
            Some((current, tag)) if current == song => Ok(EntryId(tag)),
            Some(_) => Err(EngineError::SongChanged.into()),
            None if self.0.engine.sample_rate().is_none() => Err(EngineError::NoOutput.into()),
            None => Err(EngineError::NoSong.into()),
        }
    }

    /// Adjusts a track of a song and stores the setting. It takes effect at once if the song is
    /// playing; any other song will play with it, and what is playing does not change.
    pub fn set_track(
        &self,
        id: EntryId,
        name: &str,
        settings: TrackSettings,
    ) -> Result<(), SequenceError> {
        self.adjust(
            id,
            |engine, setup| match setup.stem_index(name) {
                Some(index) => engine.set_track(setup, index, settings),
                None => Ok(()),
            },
            |stored| {
                match stored.tracks.iter_mut().find(|track| track.name == name) {
                    Some(track) => track.settings = settings,
                    None => stored.tracks.push(TrackEntry {
                        name: name.to_owned(),
                        settings,
                    }),
                }
                Ok(())
            },
        )
    }

    /// Adjusts the click of a song, like `set_track`.
    pub fn set_click_track(
        &self,
        id: EntryId,
        settings: TrackSettings,
    ) -> Result<(), SequenceError> {
        self.adjust(
            id,
            |engine, setup| engine.set_click(setup, settings),
            |stored| {
                let click = stored.click.as_mut().ok_or(EngineError::NoClick)?;
                click.settings = settings;
                Ok(())
            },
        )
    }

    /// Changes a prepared song in place: rebuilding it would send the whole queue to the callback
    /// again, on every fader movement.
    fn adjust(
        &self,
        id: EntryId,
        apply: impl FnOnce(&Engine, &SongSetup) -> Result<(), EngineError>,
        store: impl FnOnce(&mut EntrySettings) -> Result<(), EngineError>,
    ) -> Result<(), SequenceError> {
        let mut state = self.state();
        let entry = state.entry(id)?;
        if let Some(setup) = &entry.setup {
            apply(&self.0.engine, setup)?;
            return Ok(store(&mut entry.settings)?);
        }
        drop(state);
        self.edit(|state, _| {
            let entry = state.entry(id)?;
            store(&mut entry.settings)?;
            entry.draft = false;
            entry
                .problem
                .take_if(|problem| !matches!(problem, Problem::Load(_)));
            Ok(())
        })
    }

    pub fn status(&self) -> SequenceStatus {
        let mut state = self.state();
        state.refresh(&self.0.engine);
        let state = &*state;
        let next = state.entries.get(state.next_index());
        SequenceStatus {
            entries: state.entries.iter().map(|e| state.describe(e)).collect(),
            current: state.current,
            blocked: next
                .filter(|entry| entry.setup.is_none())
                .map(|entry| entry.id),
            click_files: state.click_files.clone(),
            rejected_click_files: state
                .click
                .as_ref()
                .map(|click| click.rejected.clone())
                .unwrap_or_default(),
            unpinned: state.unpinned.clone(),
        }
    }
}

impl State {
    fn describe(&self, entry: &Entry) -> EntryStatus {
        let loading = self.loading.as_ref().filter(|l| l.folder == entry.folder);
        let state = match &entry.problem {
            _ if entry.setup.is_some() => EntryState::Ready,
            Some(Problem::NeedsRouting(tracks)) => EntryState::NeedsRouting {
                tracks: tracks.clone(),
            },
            Some(Problem::Settings(reason) | Problem::Load(reason)) => EntryState::Failed {
                reason: reason.clone(),
            },
            None => match loading {
                Some(loading) => EntryState::Loading {
                    fraction: f32::from_bits(loading.fraction.load(Ordering::Relaxed)),
                },
                None => {
                    let full = self.full.iter().find(|f| f.folder == entry.folder);
                    EntryState::Waiting {
                        reason: full.map(|full| full.reason.clone()),
                    }
                }
            },
        };
        let song = self.song(&entry.folder);
        let absent = |track: &&TrackEntry| {
            song.is_some_and(|song| song.stems.iter().all(|stem| stem.name != track.name))
        };
        let absent = entry.settings.tracks.iter().filter(absent);
        EntryStatus {
            id: entry.id,
            folder: entry.folder.clone(),
            draft: entry.draft,
            state,
            settings: entry.settings.clone(),
            song: song.map(|song| song.summary()),
            absent_tracks: absent.map(|track| track.name.clone()).collect(),
        }
    }
}

type AvailableMemory = Box<dyn Fn() -> Result<u64, LoadError> + Send>;

struct Preloader {
    sequence: Sequence,
    available: AvailableMemory,
    /// How much the songs may take up when loading non-urgent ones. The rest is left for video and
    /// the system.
    shared_limit: u64,
}

impl Preloader {
    fn new(sequence: Sequence, available: AvailableMemory, shared_limit: u64) -> Self {
        Self {
            sequence,
            available,
            shared_limit,
        }
    }

    fn run(self) {
        let mut last_attempt = Instant::now();
        loop {
            let loaded = self.step();
            let again = last_attempt.elapsed() > KEEP_RESIDENT;
            if again {
                last_attempt = Instant::now();
            }
            self.keep_resident(again);
            if loaded {
                continue;
            }
            let state = self.sequence.state();
            // A missed notification only delays the work until the next interval.
            drop(self.sequence.0.changed.wait_timeout(state, TICK));
        }
    }

    /// Keeps the current and the next song in physical memory, and only them. `again` insists on
    /// the ones the system refused.
    fn keep_resident(&self, again: bool) {
        let (needed, others) = {
            let state = self.sequence.state();
            let indexes = [state.current_index(), Some(state.next_index())];
            let entries = indexes.into_iter().flatten();
            let entries = entries.filter_map(|index| state.entries.get(index));
            let songs = entries.filter_map(|entry| state.song(&entry.folder).cloned());
            let needed: Vec<_> = songs.collect();
            let others = state.songs.iter().map(|(_, song)| song);
            let others = others.filter(|song| needed.iter().all(|n| !Arc::ptr_eq(n, song)));
            let others: Vec<_> = others.cloned().collect();
            (needed, others)
        };
        // Without holding the lock: a song that went to the disk takes a while to come back.
        for song in &others {
            song.pin.unpin();
        }
        for song in &needed {
            if song.pin.is_pinned() || (song.pin.was_tried() && !again) {
                continue;
            }
            song.keep_in_memory();
            if !song.pin.is_pinned() {
                song.touch();
            }
        }
        let refusal = needed.iter().find_map(|song| song.pin.refusal());
        let unpinned = refusal.map(|detail| {
            let text = format!(
                "the system refused to keep the song in physical memory ({detail}); the sound may \
                 glitch after a long pause, so close other programs"
            );
            Message::new("sequence.unpinned", text).with("detail", detail)
        });
        let mut state = self.sequence.state();
        if state.unpinned != unpinned {
            if let Some(reason) = &unpinned {
                tracing::warn!(%reason);
            }
            state.unpinned = unpinned;
        }
    }

    /// Prepares the click sounds, if they are missing.
    fn load_click(&self) {
        let engine = &self.sequence.0.engine;
        let (files, sample_rate) = {
            let mut state = self.sequence.state();
            state.refresh(engine);
            let Some(sample_rate) = state.sample_rate.filter(|_| state.click.is_none()) else {
                return;
            };
            (state.click_files.clone(), sample_rate)
        };
        let (sounds, rejected) = ClickSounds::load(&files, sample_rate);
        let mut state = self.sequence.state();
        // If they changed in the meantime, the next call prepares them again.
        if state.click_files == files && state.sample_rate == Some(sample_rate) {
            state.click = Some(LoadedClick {
                sounds: Arc::new(sounds),
                rejected,
            });
            state.refresh(engine);
        }
    }

    /// Follows the engine and loads one song at most. False if there was nothing to load.
    fn step(&self) -> bool {
        let engine = &self.sequence.0.engine;
        engine.collect_unused();
        self.load_click();
        let mut state = self.sequence.state();
        state.refresh(engine);
        state
            .full
            .retain(|full| full.since.elapsed() <= MEMORY_RETRY);
        let unused = std::mem::take(&mut state.unused);
        let job = state.next_load().zip(engine.sample_rate());
        let Some((folder, sample_rate)) = job else {
            drop(state);
            drop(unused);
            return false;
        };
        let urgent = state.urgent().any(|i| state.entries[i].folder == folder);
        let limit = if urgent {
            u64::MAX
        } else {
            let used: u64 = state.songs.iter().map(|(_, song)| song.bytes()).sum();
            memory::with_reserve(self.shared_limit.saturating_sub(used))
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let fraction = Arc::new(AtomicU32::new(0));
        state.loading = Some(Loading {
            folder: folder.clone(),
            cancel: Arc::clone(&cancel),
            fraction: Arc::clone(&fraction),
        });
        drop(state);
        drop(unused);

        let available = || (self.available)().map(|bytes| bytes.min(limit));
        let result = {
            let _priority = LowPriority::enter();
            load_folder(&folder, sample_rate, available, &cancel, |progress| {
                fraction.store((progress.fraction as f32).to_bits(), Ordering::Relaxed);
            })
        };
        let evicted = self.finish_load(folder, sample_rate, result);
        engine.collect_unused();
        self.wait_for_release(&evicted);
        true
    }

    /// Stores the song or the reason for the failure. Returns what was discarded to make room.
    fn finish_load(
        &self,
        folder: PathBuf,
        sample_rate: u32,
        result: Result<Song, LoadError>,
    ) -> Vec<Weak<Song>> {
        let mut evicted = Vec::new();
        let mut state = self.sequence.state();
        let loading = state.loading.take();
        // The cancel request may have arrived after the last read.
        let cancelled = loading.is_some_and(|l| l.cancel.load(Ordering::Relaxed));
        // The song may have been removed, or the output changed, during loading.
        let still_needed = state.entries.iter().any(|entry| entry.folder == folder)
            && state.sample_rate == Some(sample_rate);
        match result {
            Ok(song) if still_needed && !cancelled => state.songs.push((folder, Arc::new(song))),
            Ok(song) => state.unused.push(Arc::new(song)),
            Err(LoadError::Cancelled) => {}
            Err(error @ (LoadError::NotEnoughMemory { .. } | LoadError::OutOfMemory)) => {
                let missing = match error {
                    LoadError::NotEnoughMemory { required, usable } => required - usable,
                    // There is no telling how much is missing: frees one song at a time.
                    _ => 1,
                };
                match state.evict(&folder, missing) {
                    Some(songs) => evicted = songs,
                    None => {
                        tracing::info!(?folder, %error, "not enough memory to preload");
                        state.full.push(Full {
                            folder,
                            reason: error.explain(),
                            since: Instant::now(),
                        });
                    }
                }
            }
            Err(error) => {
                tracing::warn!(?folder, %error, "song not loaded");
                for entry in &mut state.entries {
                    if entry.folder == folder {
                        entry.problem = Some(Problem::Load(error.explain()));
                    }
                }
            }
        }
        state.refresh(&self.sequence.0.engine);
        let unused = std::mem::take(&mut state.unused);
        drop(state);
        drop(unused);
        evicted
    }

    /// Waits for the callback to return the discarded songs, to avoid discarding others needlessly.
    fn wait_for_release(&self, songs: &[Weak<Song>]) {
        let start = Instant::now();
        while songs.iter().any(|song| song.strong_count() > 0) && start.elapsed() < RELEASE_TIMEOUT
        {
            std::thread::sleep(Duration::from_millis(10));
            self.sequence.0.engine.collect_unused();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU64;

    use super::*;
    use crate::audio::click::tempo::TempoChange;
    use crate::audio::engine::mixer::OutputRoute;
    use crate::audio::engine::output::simulated::{self, SimulatedDevice};
    use crate::audio::engine::output::{OpenOutput, OutputRequest};
    use crate::audio::engine::timeline::Repeat;
    use crate::audio::loader::test_files::{TempDir, write_wav};

    const RATE: u32 = 48_000;
    const FRAMES: usize = 9600;
    /// One mono track in 24 bits.
    const SONG_BYTES: u64 = FRAMES as u64 * 3;

    struct Show {
        root: TempDir,
        engine: Engine,
        sequence: Sequence,
        preloader: Preloader,
        /// Free RAM beyond the system reserve.
        free: Arc<AtomicU64>,
        device: SimulatedDevice,
        _output: OpenOutput,
    }

    fn open(engine: &Engine, sample_rate: u32) -> (OpenOutput, SimulatedDevice) {
        let request = OutputRequest {
            device_id: "asio:Test".into(),
            sample_rate,
            buffer_frames: None,
        };
        let mut device = None;
        let output = engine.open_output(sample_rate, |renderer| {
            let (output, simulated) = simulated::open(&request, renderer);
            device = Some(simulated);
            Ok(output)
        });
        (output.expect("open"), device.expect("device"))
    }

    fn settings(at_end: AtEnd) -> EntrySettings {
        EntrySettings {
            tracks: vec![track("a.wav", 0)],
            at_end,
            ..EntrySettings::default()
        }
    }

    fn track(name: &str, output: u16) -> TrackEntry {
        TrackEntry {
            name: name.into(),
            settings: TrackSettings {
                gain: 1.0,
                muted: false,
                solo: false,
                output: OutputRoute::Mono(output),
            },
        }
    }

    impl Show {
        /// Non-urgent songs may bring the total in memory up to `limit` songs.
        fn new(limit: u64) -> Self {
            let engine = Engine::default();
            let (output, device) = open(&engine, RATE);
            let sequence = Sequence::new(engine.clone());
            let free = Arc::new(AtomicU64::new(1 << 40));
            let bytes = Arc::clone(&free);
            let available = move || Ok(memory::with_reserve(bytes.load(Ordering::Relaxed)));
            let preloader = Preloader::new(
                sequence.clone(),
                Box::new(available),
                limit * SONG_BYTES + SONG_BYTES / 2,
            );
            Self {
                root: TempDir::new(),
                engine,
                sequence,
                preloader,
                free,
                device,
                _output: output,
            }
        }

        /// Creates the folder with these files.
        fn folder(&self, name: &str, files: &[&str]) -> PathBuf {
            let folder = self.root.join(name);
            std::fs::create_dir_all(&folder).expect("create folder");
            let spec = hound::WavSpec {
                channels: 1,
                sample_rate: RATE,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            for file in files {
                write_wav(&folder.join(file), spec, FRAMES, |_, _| 0.1);
            }
            folder
        }

        fn add(&self, name: &str) -> EntryId {
            let folder = self.folder(name, &["a.wav"]);
            let added = self
                .sequence
                .insert(usize::MAX, folder, settings(AtEnd::Continue), false);
            added.expect("insert")
        }

        fn load_all(&self) {
            while self.preloader.step() {}
        }

        fn states(&self) -> Vec<EntryState> {
            let status = self.sequence.status();
            status.entries.into_iter().map(|e| e.state).collect()
        }

        /// Which ones are ready.
        fn ready(&self) -> Vec<bool> {
            let states = self.states();
            states.iter().map(|s| *s == EntryState::Ready).collect()
        }

        fn start(&mut self, id: EntryId) {
            self.sequence.go_to(id).expect("cue in the engine");
            self.engine.play().expect("play");
            self.device.run(100);
        }

        fn current(&self) -> Option<EntryId> {
            self.sequence.status().current
        }
    }

    #[test]
    fn songs_play_in_order_without_commands() {
        let mut show = Show::new(10);
        let ids = [show.add("1"), show.add("2"), show.add("3")];
        show.load_all();
        show.start(ids[0]);
        for id in ids {
            assert_eq!(show.current(), Some(id));
            assert_eq!(show.engine.status().state, TransportState::Playing);
            show.device.run(FRAMES);
        }
        assert_eq!(show.current(), Some(ids[2]));
        assert_eq!(show.engine.status().state, TransportState::Stopped);
        assert_eq!(show.engine.status().position_frames, 0);
    }

    #[test]
    fn the_order_can_change_while_playing() {
        let mut show = Show::new(10);
        let ids: Vec<_> = ["1", "2", "3", "4"].map(|name| show.add(name)).into();
        show.load_all();
        show.start(ids[0]);
        show.sequence.move_to(ids[3], 1).expect("move");
        show.sequence.remove(ids[1]).expect("remove");
        assert_eq!(show.sequence.remove(ids[0]), Err(SequenceError::InUse));
        let new = show
            .sequence
            .insert(
                2,
                show.folder("5", &["a.wav"]),
                settings(AtEnd::Stop),
                false,
            )
            .expect("insert");
        show.load_all();
        let mut order = Vec::new();
        for _ in 0..4 {
            order.extend(show.current());
            show.device.run(FRAMES);
        }
        assert_eq!(order, [ids[0], ids[3], new, ids[2]]);
    }

    #[test]
    fn removing_a_song_as_it_starts_does_not_repeat_the_others() {
        let mut show = Show::new(10);
        let ids = [show.add("1"), show.add("2"), show.add("3")];
        show.load_all();
        show.start(ids[0]);
        show.sequence.remove(ids[1]).expect("remove");
        // The whole block uses the old list: the command arrives in the next one.
        assert_eq!(show.current(), Some(ids[0]));
        show.device.run(FRAMES);
        assert_eq!(show.current(), Some(ids[2]));
        show.device.run(FRAMES);
        assert_eq!(show.engine.status().state, TransportState::Stopped);
    }

    #[test]
    fn a_track_without_a_route_never_plays() {
        let mut show = Show::new(10);
        let first = show.add("1");
        let folder = show.folder("2", &["a.wav", "guide.wav"]);
        let second = show
            .sequence
            .insert(1, folder, settings(AtEnd::Stop), false)
            .expect("insert");
        show.load_all();
        let missing = EntryState::NeedsRouting {
            tracks: vec!["guide.wav".into()],
        };
        assert_eq!(show.states()[1], missing);
        show.start(first);
        assert_eq!(show.sequence.status().blocked, Some(second));
        show.device.run(2 * FRAMES);
        let status = show.engine.status();
        assert_eq!(status.state, TransportState::Stopped);
        assert_eq!(status.position_frames, FRAMES as u64);

        // Once routed, it is prepared, but does not start by itself.
        let routed = EntrySettings {
            tracks: vec![track("guide.wav", 1), track("a.wav", 0)],
            ..EntrySettings::default()
        };
        show.sequence.configure(second, routed).expect("configure");
        show.device.run(100);
        assert_eq!(show.current(), Some(second));
        assert_eq!(show.engine.status().state, TransportState::Stopped);
        let tracks = show.engine.mixer_status().tracks;
        let routes: Vec<_> = tracks
            .iter()
            .map(|t| (t.name.as_str(), t.settings.output))
            .collect();
        let expected = [
            ("a.wav", OutputRoute::Mono(0)),
            ("guide.wav", OutputRoute::Mono(1)),
        ];
        assert_eq!(routes, expected);
    }

    #[test]
    fn a_missing_file_is_reported_and_does_not_shift_the_routes() {
        let show = Show::new(10);
        let folder = show.folder("1", &["b.wav"]);
        let configured = EntrySettings {
            tracks: vec![track("a.wav", 0), track("b.wav", 1)],
            ..EntrySettings::default()
        };
        let id = show
            .sequence
            .insert(0, folder, configured, false)
            .expect("insert");
        show.load_all();
        assert_eq!(show.sequence.status().entries[0].absent_tracks, ["a.wav"]);
        show.sequence.go_to(id).expect("cue in the engine");
        let track = &show.engine.mixer_status().tracks[0];
        assert_eq!(track.settings.output, OutputRoute::Mono(1));
    }

    #[test]
    fn a_broken_song_is_never_skipped_and_can_be_reloaded() {
        let mut show = Show::new(10);
        let first = show.add("1");
        let broken = show.root.join("2");
        let id = show
            .sequence
            .insert(1, broken, settings(AtEnd::Stop), false)
            .expect("insert");
        show.add("3");
        show.load_all();
        assert!(matches!(show.states()[1], EntryState::Failed { .. }));
        assert_eq!(show.ready(), [true, false, true]);
        show.start(first);
        show.device.run(2 * FRAMES);
        assert_eq!(show.current(), Some(first));

        show.folder("2", &["a.wav"]);
        show.sequence.reload(id).expect("reload");
        show.load_all();
        assert_eq!(show.ready(), [true; 3]);
    }

    #[test]
    fn memory_goes_to_the_nearest_songs_and_played_ones_leave_first() {
        let mut show = Show::new(3);
        let ids: Vec<_> = ["1", "2", "3", "4", "5"].map(|name| show.add(name)).into();
        show.load_all();
        assert_eq!(show.ready(), [true, true, true, false, false]);
        assert!(matches!(
            &show.states()[3],
            EntryState::Waiting { reason: Some(_) }
        ));

        show.start(ids[0]);
        show.device.run(FRAMES);
        assert_eq!(show.current(), Some(ids[1]));
        show.device.run(1);
        show.load_all();
        assert_eq!(show.ready(), [false, true, true, true, false]);

        // Brought forward, but not as the next one, it takes the place of the most distant song.
        show.sequence.move_to(ids[4], 3).expect("move");
        show.device.run(1);
        show.load_all();
        let status = show.sequence.status();
        let ready: Vec<_> = status
            .entries
            .iter()
            .filter(|entry| entry.state == EntryState::Ready)
            .map(|entry| entry.id)
            .collect();
        assert_eq!(ready, [ids[1], ids[2], ids[4]]);
    }

    #[cfg(windows)]
    #[test]
    fn only_the_current_and_the_next_song_are_pinned() {
        let mut show = Show::new(10);
        let ids: Vec<_> = ["1", "2", "3", "4"].map(|name| show.add(name)).into();
        show.load_all();
        let pinned = |show: &Show| {
            show.preloader.keep_resident(false);
            let state = show.sequence.state();
            let songs = state.entries.iter().map(|entry| state.song(&entry.folder));
            let pinned = songs.map(|song| song.is_some_and(|song| song.pin.is_pinned()));
            pinned.collect::<Vec<_>>()
        };
        // Before any song is in the engine, the next one is the first.
        assert_eq!(pinned(&show), [true, false, false, false]);
        show.start(ids[0]);
        assert_eq!(pinned(&show), [true, true, false, false]);
        show.device.run(FRAMES);
        assert_eq!(show.current(), Some(ids[1]));
        assert_eq!(pinned(&show), [false, true, true, false]);

        show.sequence.move_to(ids[3], 2).expect("move");
        let status = show.sequence.status();
        assert_eq!(status.entries[2].id, ids[3]);
        assert_eq!(pinned(&show), [false, true, true, false]);
        assert_eq!(status.unpinned, None);
    }

    #[test]
    fn the_next_song_may_use_all_the_free_memory_but_not_more() {
        let mut show = Show::new(0);
        let ids = [show.add("1"), show.add("2"), show.add("3")];
        show.free.store(SONG_BYTES - 1, Ordering::Relaxed);
        show.load_all();
        assert_eq!(show.ready(), [false; 3]);

        show.free.store(SONG_BYTES, Ordering::Relaxed);
        // A change in the sequence allows another attempt.
        show.sequence
            .set_markers(ids[0], Vec::new())
            .expect("change");
        show.load_all();
        assert_eq!(show.ready(), [true, false, false]);
        show.start(ids[0]);
        show.load_all();
        assert_eq!(show.ready(), [true, true, false]);
    }

    #[test]
    fn a_more_urgent_song_cancels_the_one_being_loaded() {
        let mut show = Show::new(10);
        let ids = [show.add("1"), show.add("2")];
        let sequence = show.sequence.clone();
        let moved = AtomicBool::new(false);
        show.preloader.available = Box::new(move || {
            if !moved.swap(true, Ordering::Relaxed) {
                sequence.move_to(ids[1], 0).expect("move");
            }
            Ok(1 << 40)
        });

        assert!(show.preloader.step());
        assert_eq!(show.ready(), [false, false]);
        assert!(show.preloader.step());
        assert_eq!(show.ready(), [true, false]);
        assert_eq!(show.sequence.status().entries[0].id, ids[1]);
    }

    #[test]
    fn a_song_that_is_not_ready_can_be_requested() {
        let show = Show::new(0);
        let ids = [show.add("1"), show.add("2"), show.add("3")];
        assert_eq!(show.sequence.go_to(ids[2]), Err(SequenceError::NotReady));
        show.load_all();
        assert_eq!(show.ready(), [true, false, true]);
        show.sequence.go_to(ids[2]).expect("cue in the engine");
        assert_eq!(show.current(), Some(ids[2]));
    }

    #[test]
    fn positions_follow_the_sample_rate_of_the_output() {
        let mut show = Show::new(10);
        let id = show.add("1");
        let folder_settings = EntrySettings {
            sample_rate: 96_000,
            actions: vec![
                Action::Stop { at: 2000 },
                Action::Repeat(Repeat {
                    start: 4000,
                    end: 19_200,
                    passes: Some(2),
                }),
            ],
            markers: vec![Marker {
                name: "Chorus".into(),
                at: 8000,
            }],
            ..settings(AtEnd::Stop)
        };
        show.sequence
            .configure(id, folder_settings)
            .expect("configure");
        show.load_all();
        show.start(id);
        show.device.run(5000);
        assert_eq!(show.engine.status().position_frames, 1000);

        let song = show.engine.status().song.expect("song");
        show.sequence
            .go_to_marker(song, 0, None, RescueMoment::Bar)
            .expect("marker");
        show.device.run(1);
        assert_eq!(show.engine.status().position_frames, 4000);
        let missing = show.sequence.go_to_marker(song, 1, None, RescueMoment::Bar);
        assert_eq!(missing, Err(SequenceError::NoMarker));
    }

    #[test]
    fn a_marker_never_interrupts_a_playing_song() {
        let mut show = Show::new(10);
        let id = show.add("1");
        let marker = Marker {
            name: "Ending".into(),
            at: 8000,
        };
        show.sequence
            .set_markers(id, vec![marker])
            .expect("markers");
        show.load_all();
        show.start(id);
        let song = show.engine.status().song.expect("song");
        let refused = show.sequence.go_to_marker(song, 0, None, RescueMoment::Bar);
        assert_eq!(refused, Err(SequenceError::NeedsMoment));
        show.sequence
            .go_to_marker(song, 0, Some(6000), RescueMoment::Bar)
            .expect("schedule");
        show.device.run(5900);
        assert_eq!(show.engine.status().position_frames, 6000 + 2000);
    }

    #[test]
    fn live_changes_are_kept_in_the_sequence() {
        let mut show = Show::new(10);
        let ids = [show.add("1"), show.add("2")];
        show.load_all();
        show.start(ids[0]);
        let quieter = TrackSettings {
            gain: 0.5,
            ..track("a.wav", 1).settings
        };
        show.sequence
            .set_track(ids[0], "a.wav", quieter)
            .expect("adjust");
        show.sequence
            .set_at_end(ids[0], AtEnd::Stop)
            .expect("change the end");
        let changed = show.sequence.status().entries.remove(0).settings;
        assert_eq!(changed.tracks[0].settings, quieter);
        assert_eq!(changed.at_end, AtEnd::Stop);
        show.device.run(FRAMES);
        assert_eq!(show.current(), Some(ids[1]));
        assert_eq!(show.engine.status().state, TransportState::Stopped);
    }

    #[test]
    fn the_next_song_can_be_adjusted_without_touching_the_current_one() {
        let mut show = Show::new(10);
        let ids = [show.add("1"), show.add("2")];
        let quieter = |gain| TrackSettings {
            gain,
            ..track("a.wav", 0).settings
        };
        // Before it loads, the setting is only stored.
        let set = |show: &Show, gain| show.sequence.set_track(ids[1], "a.wav", quieter(gain));
        set(&show, 0.7).expect("store");
        show.load_all();
        show.start(ids[0]);
        let before = show.engine.mixer_status().tracks;
        set(&show, 0.5).expect("adjust");
        assert_eq!(show.engine.mixer_status().tracks, before);
        assert_eq!(show.ready(), [true, true]);
        let refused = show
            .sequence
            .set_track(ids[1], "a.wav", track("a.wav", 9).settings);
        assert_eq!(refused, Err(EngineError::Route(0).into()));
        show.device.run(FRAMES);
        assert_eq!(show.current(), Some(ids[1]));
        assert_eq!(show.engine.mixer_status().tracks[0].settings, quieter(0.5));
    }

    #[test]
    fn another_sample_rate_reloads_the_songs() {
        let mut show = Show::new(10);
        let id = show.add("1");
        show.load_all();
        show.engine.disconnect(true).expect("disconnect");
        let (output, device) = open(&show.engine, 44_100);
        show._output = output;
        show.device = device;
        assert_eq!(show.ready(), [false]);
        show.load_all();
        let song = show.sequence.status().entries.remove(0).song;
        assert_eq!(song.expect("loaded").sample_rate, 44_100);
        show.start(id);
        assert_eq!(show.engine.status().position_frames, 100);
    }

    /// Bars of one eighth note at 400 BPM, 3600 frames each: they fit in the test songs.
    fn click(output: u16) -> ClickEntry {
        ClickEntry {
            map: TempoMap {
                first_beat: 0,
                changes: vec![TempoChange {
                    bar: 0,
                    beat: 0,
                    bpm: 400.0,
                    beats: 1,
                    unit: 8,
                    gradual: false,
                }],
            },
            settings: track("", output).settings,
        }
    }

    #[test]
    fn the_click_is_stored_and_adjusted_with_the_song() {
        let mut show = Show::new(10);
        let id = show.add("1");
        show.sequence
            .set_click(id, Some(click(1)))
            .expect("set the click");
        show.load_all();
        show.start(id);
        assert!(show.engine.mixer_status().click.is_some());
        assert_eq!(
            show.sequence.set_click(id, None),
            Err(SequenceError::Playing)
        );
        let quieter = TrackSettings {
            gain: 0.5,
            ..click(1).settings
        };
        show.sequence.set_click_track(id, quieter).expect("adjust");
        let stored = show.sequence.status().entries.remove(0).settings.click;
        assert_eq!(stored.expect("click").settings, quieter);

        // While paused, it accepts another map without losing the position.
        show.engine.pause().expect("pause");
        show.device.run(1000);
        let position = show.engine.status().position_frames;
        assert!(position > 0);
        show.sequence.set_click(id, None).expect("remove the click");
        show.device.run(10);
        assert_eq!(show.engine.status().position_frames, position);
        assert_eq!(show.engine.mixer_status().click, None);
        assert_eq!(show.current(), Some(id));
    }

    #[test]
    fn a_refused_click_changes_nothing_in_the_song_being_played() {
        let mut show = Show::new(10);
        let ids = [show.add("1"), show.add("2")];
        show.sequence
            .set_click(ids[0], Some(click(0)))
            .expect("click");
        show.load_all();
        show.start(ids[0]);
        show.engine.pause().expect("pause");
        show.device.run(1000);
        let mut bad = click(0);
        bad.map.changes[0].gradual = true;
        let refused = show.sequence.set_click(ids[0], Some(bad));
        assert!(matches!(refused, Err(SequenceError::Refused(_))));
        // With the sounds still loading, the song must not end up without a click.
        show.sequence
            .set_click_files(ClickFiles::default())
            .expect("change the sounds");
        let refused = show.sequence.set_click(ids[0], Some(click(0)));
        assert!(matches!(refused, Err(SequenceError::Refused(_))));
        assert!(show.engine.mixer_status().click.is_some());
        let stored = show.sequence.status().entries.remove(0).settings;
        assert_eq!(stored.click, Some(click(0)));

        // Later changes still reach the engine.
        show.sequence
            .set_at_end(ids[0], AtEnd::Stop)
            .expect("change the end");
        show.engine.play().expect("play");
        show.device.run(FRAMES);
        assert_eq!(show.engine.status().state, TransportState::Stopped);
    }

    #[test]
    fn another_interface_gives_refused_songs_a_new_chance() {
        let mut show = Show::new(10);
        let folder = show.folder("1", &["a.wav"]);
        let far = EntrySettings {
            tracks: vec![track("a.wav", 1)],
            ..EntrySettings::default()
        };
        let tone = LifeToneSettings {
            output: 1,
            level_db: -12.0,
        };
        show.engine.set_life_tone(Some(tone)).expect("turn on");
        show.sequence.insert(0, folder, far, false).expect("insert");
        show.load_all();
        assert!(matches!(show.states()[0], EntryState::Failed { .. }));
        show.engine.set_life_tone(None).expect("turn off");
        assert_eq!(show.ready(), [false]);
        show.engine.disconnect(true).expect("disconnect");
        (show._output, show.device) = open(&show.engine, RATE);
        assert_eq!(show.ready(), [true]);
    }

    #[test]
    fn a_requested_song_loads_even_if_the_next_one_does_not_fit() {
        let mut show = Show::new(0);
        let first = show.add("1");
        let big = show.folder("2", &["a.wav", "b.wav"]);
        show.sequence
            .insert(1, big, settings(AtEnd::Stop), false)
            .expect("insert");
        let last = show.add("3");
        show.free.store(SONG_BYTES, Ordering::Relaxed);
        show.load_all();
        show.start(first);
        assert_eq!(show.sequence.go_to(last), Err(SequenceError::NotReady));
        show.load_all();
        show.sequence.go_to(last).expect("cue in the engine");
        assert_eq!(show.current(), Some(last));
    }

    #[test]
    fn reloading_discards_a_load_that_was_already_running() {
        let mut show = Show::new(10);
        let id = show.add("1");
        let sequence = show.sequence.clone();
        let reloaded = AtomicBool::new(false);
        show.preloader.available = Box::new(move || {
            if !reloaded.swap(true, Ordering::Relaxed) {
                sequence.reload(id).expect("reload");
            }
            Ok(1 << 40)
        });
        assert!(show.preloader.step());
        assert_eq!(show.ready(), [false]);
        show.load_all();
        assert_eq!(show.ready(), [true]);
    }

    #[test]
    fn a_folder_that_failed_is_tried_again_when_inserted_again() {
        let show = Show::new(10);
        let folder = show.root.join("1");
        let insert = || {
            let added = show
                .sequence
                .insert(0, folder.clone(), settings(AtEnd::Stop), false);
            added.expect("insert");
            show.load_all();
        };
        insert();
        assert_eq!(show.ready(), [false]);
        show.folder("1", &["a.wav"]);
        insert();
        assert_eq!(show.ready(), [true, true]);
    }

    #[test]
    fn a_bad_tempo_map_is_reported() {
        let show = Show::new(10);
        let id = show.add("1");
        let mut bad = click(0);
        bad.map.changes.clear();
        show.sequence.set_click(id, Some(bad)).expect("store");
        show.load_all();
        assert!(matches!(show.states()[0], EntryState::Failed { .. }));
        show.sequence.set_click(id, Some(click(0))).expect("fix");
        assert_eq!(show.ready(), [true]);
    }

    #[test]
    fn new_click_sounds_reach_the_songs_and_bad_files_are_reported() {
        let mut show = Show::new(10);
        let ids = [show.add("1"), show.add("2")];
        for id in ids {
            show.sequence.set_click(id, Some(click(0))).expect("click");
        }
        show.load_all();
        show.start(ids[0]);
        let files = ClickFiles {
            strong: Some(show.root.join("missing.wav")),
            weak: None,
        };
        show.sequence
            .set_click_files(files.clone())
            .expect("change the sounds");
        // The next song stays ready while the sounds load.
        assert_eq!(show.ready(), [true, true]);
        show.load_all();
        let status = show.sequence.status();
        assert_eq!(status.click_files, files);
        assert_eq!(status.rejected_click_files.len(), 1);
        assert_eq!(show.ready(), [true, true]);
        let sounds = Arc::clone(&show.sequence.state().click.as_ref().expect("sounds").sounds);
        let updated = |show: &Show| {
            let state = show.sequence.state();
            let setups = state.entries.iter().map(|e| e.setup.as_ref());
            setups
                .map(|setup| setup.expect("ready").uses_sounds(&sounds))
                .collect::<Vec<_>>()
        };
        assert_eq!(updated(&show), [false, true]);
        show.sequence.go_to(ids[0]).expect("cue again");
        assert_eq!(updated(&show), [true, true]);
    }

    #[test]
    fn a_marker_waits_for_the_bar_when_there_is_a_tempo_map() {
        let mut show = Show::new(10);
        let id = show.add("1");
        // 3600-frame bars. The marker was placed slightly before the downbeat.
        show.sequence.set_click(id, Some(click(0))).expect("click");
        let marker = Marker {
            name: "Chorus".into(),
            at: 7100,
        };
        show.sequence
            .set_markers(id, vec![marker])
            .expect("markers");
        // The minimum notice is 4800 frames: the jump is set for frame 7200.
        show.load_all();
        show.start(id);
        let song = show.engine.status().song.expect("song");
        show.sequence
            .go_to_marker(song, 0, None, RescueMoment::Bar)
            .expect("schedule");
        show.device.run(7099);
        assert_eq!(show.engine.status().position_frames, 7199);
        show.device.run(11);
        assert_eq!(show.engine.status().position_frames, 7210);
        assert!(!show.engine.status().jump_scheduled);
    }

    #[test]
    fn the_life_tone_output_is_never_shared() {
        let show = Show::new(10);
        let tone = |output| {
            Some(LifeToneSettings {
                output,
                level_db: -12.0,
            })
        };
        let id = show.add("1");
        let in_use = |output| Err(EngineError::OutputInUse(output).into());
        assert_eq!(show.sequence.set_life_tone(tone(0)), in_use(0));
        show.sequence.set_life_tone(tone(1)).expect("turn on");
        show.sequence.set_click(id, Some(click(1))).expect("store");
        show.load_all();
        assert!(matches!(show.states()[0], EntryState::Failed { .. }));
        show.sequence.set_life_tone(None).expect("turn off");
        assert_eq!(show.ready(), [true]);
        assert_eq!(show.sequence.set_life_tone(tone(1)), in_use(1));
    }

    #[test]
    fn opening_another_show_waits_for_the_song_to_stop() {
        let mut show = Show::new(10);
        let first = show.add("1");
        show.add("2");
        show.load_all();
        show.start(first);
        let next = super::Show {
            songs: vec![(
                show.folder("3", &["a.wav"]),
                EntrySettings {
                    sample_rate: RATE,
                    ..settings(AtEnd::Stop)
                },
            )],
            ..super::Show::default()
        };
        let before = show.sequence.show();
        assert_eq!(
            show.sequence.replace(next.clone()),
            Err(SequenceError::Playing)
        );
        assert_eq!(show.sequence.show(), before);
        assert_eq!(show.engine.status().state, TransportState::Playing);

        show.engine.pause().expect("pause");
        show.device.run(1000);
        show.sequence.replace(next.clone()).expect("replace");
        show.device.run(1000);
        show.load_all();
        assert_eq!(show.sequence.show(), next);
        assert_eq!(show.ready(), [true]);
        assert_eq!(show.current(), None);
        // The song of the previous show can no longer play.
        assert_eq!(show.engine.play(), Err(EngineError::NoSong));
        let id = show.sequence.status().entries[0].id;
        show.start(id);
        assert_eq!(show.current(), Some(id));
    }

    #[test]
    fn a_song_whose_outputs_are_being_chosen_is_not_part_of_the_show() {
        let show = Show::new(10);
        let folder = show.folder("1", &["a.wav"]);
        let id = show
            .sequence
            .insert(0, folder.clone(), EntrySettings::default(), true)
            .expect("insert");
        show.load_all();
        assert_eq!(show.sequence.show(), super::Show::default());

        let chosen = settings(AtEnd::Stop);
        show.sequence
            .configure(id, chosen.clone())
            .expect("configure");
        // The rate is stored even if it was not given: the frames depend on it.
        let saved = EntrySettings {
            sample_rate: RATE,
            ..chosen
        };
        assert_eq!(show.sequence.show().songs, [(folder, saved)]);
    }
}
