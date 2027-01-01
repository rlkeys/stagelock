//! Show sequence: the order of the songs, the settings of each one and preloading.
//!
//! The engine only receives the ready songs that come right after the current one. One that is not
//! ready breaks the queue: none is ever skipped.
//!
//! The files of the whole show are also examined, including those of songs that are not loaded yet,
//! so that the problems appear before going on stage.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::click::sound::{ClickFiles, ClickSounds};
use super::click::tempo::{BeatGrid, TempoMap};
use super::engine::clock::{SongId, TransportState};
use super::engine::life_tone::LifeToneSettings;
use super::engine::mixer::{OutputRoute, TrackSettings};
use super::engine::timeline::{Action, AtEnd, Kept, Timeline, convert_frame};
use super::engine::{ClickSetup, Engine, EngineError, RescueMoment, SongSetup};
use super::loader::memory::{Fit, Need, Room};
use super::loader::priority::LowPriority;
use super::loader::{
    FolderCheck, LoadError, PEAKS_PER_SECOND, RejectedFile, Song, SongSummary, StemFile,
    load_folder, memory,
};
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
/// How often the free memory is measured, for the check of the show.
const MEASURE_MEMORY: Duration = Duration::from_secs(2);
/// With less than this left by the two songs in a row that take the most, it is better to close
/// other programs.
const TIGHT_BYTES: u64 = 512 << 20;
/// To estimate the memory of a song before any output is open, if its settings have no rate.
const USUAL_SAMPLE_RATE: u32 = 48_000;

/// Identifies a sequence item for as long as the sequence exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryId(u32);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackEntry {
    /// File name. By index, a missing file would send the guide to another track's output.
    pub name: String,
    pub settings: TrackSettings,
    /// Whether it goes on sounding while the operator holds some bars in silence. `None`: not
    /// chosen, so the screen decides by the name of the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub while_held: Option<bool>,
}

/// Click of the whole show. Each song only gives it the tempo.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowClick {
    pub gain: f32,
    pub muted: bool,
    /// `None`: not chosen yet, so it does not sound.
    pub output: Option<OutputRoute>,
}

impl Default for ShowClick {
    fn default() -> Self {
        Self {
            gain: 1.0,
            muted: false,
            output: None,
        }
    }
}

impl ShowClick {
    /// No interface has it. Only for a click that is muted.
    const NO_OUTPUT: OutputRoute = OutputRoute::Mono(u16::MAX);

    /// Muted, it still gives the tempo to Live Rescue.
    fn in_song(self, song: &EntrySettings) -> TrackSettings {
        TrackSettings {
            gain: self.gain,
            muted: self.muted || song.without_click || self.output.is_none(),
            solo: false,
            output: self.output.unwrap_or(Self::NO_OUTPUT),
        }
    }
}

/// Named place in the song, to go straight to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Marker {
    pub name: String,
    pub at: u64,
}

/// What was cut at the start and at the end of a song, whose files are never changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Trim {
    /// Frame where the song starts.
    pub start: u64,
    /// Frame where it ends. `None`: at the end of its files.
    pub end: Option<u64>,
    /// How many beats the first beat of the tempo map was moved ahead, less than a bar, so that a
    /// bar starts at the cut. The screen takes them back when the cut moves.
    pub beats: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EntrySettings {
    /// Volume of all the tracks together, from 0 to `MAX_SONG_GAIN`, to level the songs of the show.
    /// The click is not affected.
    pub gain: f32,
    pub tracks: Vec<TrackEntry>,
    pub at_end: AtEnd,
    pub actions: Vec<Action>,
    pub markers: Vec<Marker>,
    /// For the click and Live Rescue.
    pub tempo: Option<TempoMap>,
    pub trim: Trim,
    /// The click of the show does not sound in this song. Its tracks may already have one.
    pub without_click: bool,
    /// Rate used to count the frames above. Zero: the output's.
    pub sample_rate: u32,
}

impl Default for EntrySettings {
    fn default() -> Self {
        Self {
            gain: 1.0,
            tracks: Vec::new(),
            at_end: AtEnd::default(),
            actions: Vec::new(),
            markers: Vec::new(),
            tempo: None,
            trim: Trim::default(),
            without_click: false,
            sample_rate: 0,
        }
    }
}

impl EntrySettings {
    /// The actions of a song of this length, counted at its rate.
    fn actions_at(&self, sample_rate: u32, song_frames: u64) -> Vec<Action> {
        let actions = self.actions.iter();
        actions
            .map(|action| action.at_rate(self.sample_rate, sample_rate, song_frames))
            .collect()
    }

    /// What plays of a song of this length, counted at its rate.
    fn kept_at(&self, sample_rate: u32, song_frames: u64) -> Kept {
        let convert = |frame| convert_frame(frame, self.sample_rate, sample_rate);
        let end = self.trim.end.map_or(song_frames, convert);
        Kept {
            start: convert(self.trim.start),
            end: end.min(song_frames),
        }
    }
}

/// What is saved of a show, without anything that belongs to this computer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Show {
    /// Folder and settings of each song, in order.
    pub songs: Vec<(PathBuf, EntrySettings)>,
    pub click: ShowClick,
    pub click_files: ClickFiles,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum SequenceError {
    #[error("the song is no longer in the sequence")]
    NoEntry,
    #[error("the song is playing; pause or stop it first")]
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
    /// Length of the song. `None` until its files are examined.
    pub seconds: Option<f64>,
    /// All its files were examined to the end. What follows is what was found, even if the song is
    /// not in memory, and the UI should warn about it.
    pub checked: bool,
    /// `Sequence::waveform` has its waveforms.
    pub drawable: bool,
    /// The song is in memory, but could not be loaded again.
    pub unreadable: Option<Message>,
    pub rejected_files: Vec<RejectedFile>,
    /// Configured tracks without a usable file.
    pub absent_tracks: Vec<String>,
    /// Files without an output defined.
    pub unrouted_tracks: Vec<String>,
    /// MP3 files that may sound late relative to the others.
    pub unknown_delay: Vec<String>,
    /// Empty without an open output.
    pub missing_outputs: Vec<MissingOutput>,
    /// `None` until its files are examined.
    pub memory: Option<EntryMemory>,
}

/// Where each beat of a song is, for the screen to follow.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SongBeats {
    /// In seconds.
    pub beats: Vec<f64>,
    /// First beat of each bar, as a position in `beats`.
    pub bars: Vec<usize>,
}

/// For the screen to draw. The volumes are not included.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SongWaveform {
    pub peaks_per_second: u32,
    pub tracks: Vec<TrackWaveform>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackWaveform {
    pub name: String,
    /// From 0 to 255 (0 dBFS).
    pub peaks: Vec<u8>,
}

/// Tracks that cannot sound because of their output.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingOutput {
    pub output: OutputRoute,
    /// It exists, but only the life tone may use it.
    pub reserved: bool,
    pub tracks: Vec<String>,
    pub click: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryMemory {
    pub bytes: u64,
    /// `None` until the free memory is measured.
    pub fit: Option<Fit>,
    /// Whether the next song can load while this one plays. `None` if unknown, or if one of them
    /// does not fit even alone.
    pub with_next: Option<Fit>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryStatus {
    /// What the songs can use now, in bytes.
    pub usable: u64,
    /// Closing other programs would help.
    pub close_programs: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SequenceStatus {
    pub entries: Vec<EntryStatus>,
    /// Last song in the engine that belongs to the sequence.
    pub current: Option<EntryId>,
    /// The previous song, while it goes on underneath the current one.
    pub ending: Option<EntryId>,
    /// The next song, if it cannot play yet. The engine will stop in silence at the end of the
    /// current one.
    pub blocked: Option<EntryId>,
    pub click: ShowClick,
    pub click_files: ClickFiles,
    /// Click sounds that could not be used: the synthesized one plays instead. The UI should warn
    /// about them.
    pub rejected_click_files: Vec<RejectedFile>,
    /// The system refused to keep the current or the next song in physical memory. The UI should
    /// warn about it.
    pub unpinned: Option<Message>,
    /// `None` until it is measured.
    pub memory: Option<MemoryStatus>,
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
    show_click: ShowClick,
    click_files: ClickFiles,
    /// At the output rate. `None` until the loading thread prepares them.
    click: Option<LoadedClick>,
    unpinned: Option<Message>,
    /// What is known about the files of each folder, or why it cannot be loaded.
    checks: Vec<(PathBuf, Result<FolderCheck, Message>)>,
    /// Cancels the check that is running.
    checking: Option<Arc<AtomicBool>>,
    room: Option<Room>,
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

    fn check(&self, folder: &Path) -> Option<&Result<FolderCheck, Message>> {
        let found = self.checks.iter().find(|(path, _)| path == folder);
        found.map(|(_, check)| check)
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
        let allowed = |folder: &Path| {
            self.full.is_empty()
                || (self.full.iter().all(|full| full.folder != folder)
                    && self.urgent().any(|i| self.entries[i].folder == folder))
        };
        let mut folders = self.priorities().into_iter();
        let next = folders
            .find(|folder| self.song(folder).is_none() && !self.failed(folder) && allowed(folder));
        next.map(Path::to_path_buf)
    }

    fn failed(&self, folder: &Path) -> bool {
        let mut entries = self.entries.iter().filter(|entry| entry.folder == folder);
        entries.any(|entry| matches!(entry.problem, Some(Problem::Load(_))))
    }

    /// Next folder to examine, which takes little time. Only `urgent`, if there is one: it is about
    /// to load.
    fn next_look(&self, urgent: Option<&Path>) -> Option<PathBuf> {
        let unknown = |folder: &&Path| self.check(folder).is_none();
        let next = match urgent {
            Some(folder) => Some(folder).filter(unknown),
            None => {
                let all = self.entries.iter().map(|entry| entry.folder.as_path());
                self.priorities().into_iter().chain(all).find(unknown)
            }
        };
        next.map(Path::to_path_buf)
    }

    /// Next file to read to the end, and its folder.
    fn next_read(&self) -> Option<(PathBuf, StemFile)> {
        self.checks.iter().find_map(|(folder, check)| {
            let file = check.as_ref().ok()?.next_unread()?;
            Some((folder.clone(), file.clone()))
        })
    }

    /// A folder that cannot be loaded is not tried again by itself.
    fn set_check(&mut self, folder: PathBuf, check: Result<FolderCheck, Message>) {
        if let Err(reason) = &check
            && self.song(&folder).is_none()
        {
            tracing::warn!(?folder, %reason, "the song cannot be loaded");
            for entry in &mut self.entries {
                if entry.folder == folder {
                    entry.problem = Some(Problem::Load(reason.clone()));
                }
            }
        }
        self.checks.retain(|(path, _)| *path != folder);
        self.checks.push((folder, check));
    }

    fn cancel_check(&self) {
        if let Some(cancel) = &self.checking {
            cancel.store(true, Ordering::Relaxed);
        }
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
            self.checks.retain(|(_, check)| check.is_ok());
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
        let click = self.show_click;
        for entry in &mut self.entries {
            // The one in the engine holds the settings in use; it gets the new sounds when it
            // returns there.
            if playing.is_none_or(|(_, tag)| tag != entry.id.0) {
                entry.drop_old_click(sounds);
            }
            if entry.settings.tempo.is_some() && sounds.is_none() {
                continue;
            }
            if entry.setup.is_none()
                && entry.problem.is_none()
                && let Some((_, song)) = songs.iter().find(|(path, _)| *path == entry.folder)
            {
                match entry.prepare(song, engine, sounds, click) {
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
        self.checks
            .retain(|(path, check)| path != folder || check.is_ok());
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
        let mut tracks = self.settings.tracks.iter();
        tracks.any(|track| track.settings.output.covers(output))
    }

    fn prepare(
        &self,
        song: &Arc<Song>,
        engine: &Engine,
        sounds: Option<&Arc<ClickSounds>>,
        click: ShowClick,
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
        let actions = self.settings.actions_at(to, frames);
        let at_end = self.settings.at_end.at_rate(from, to);
        // The files may have been replaced by shorter ones since.
        let kept = self.settings.kept_at(to, frames);
        let kept = kept.check(to).map_or(Kept::whole(frames), |()| kept);
        let timeline = Timeline::trimmed(&actions, at_end, frames, kept, to)
            .map_err(|error| Problem::Settings(error.into()))?;
        let click = match (&self.settings.tempo, sounds) {
            (Some(_), None) => {
                let reason = "the click sounds have not loaded yet; try again";
                return Err(Problem::Settings(Message::new(
                    "sequence.soundsLoading",
                    reason,
                )));
            }
            (Some(tempo), Some(sounds)) => Some(ClickSetup {
                grid: BeatGrid::new(tempo, from, frames, to)
                    .map_err(|error| Problem::Settings(error.into()))?
                    .within(kept, frames, to),
                sounds: Arc::clone(sounds),
                settings: click.in_song(&self.settings),
            }),
            (None, _) => None,
        };
        let setup = engine.setup(Arc::clone(song), &tracks, timeline, click, self.id.0);
        setup
            .and_then(|setup| {
                engine.set_song_gain(&setup, self.settings.gain)?;
                Ok(setup)
            })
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

/// Takes the song out of the engine, so that it can be changed. Refused while playing.
fn release(engine: &Engine) -> Result<(), SequenceError> {
    engine.unload().map_err(|error| match error {
        EngineError::Playing => SequenceError::InUse,
        error => error.into(),
    })
}

impl Sequence {
    /// Creates the sequence and the thread that loads it, which lives until the app exits.
    pub fn spawn(engine: Engine) -> std::io::Result<Self> {
        let sequence = Self::new(engine);
        let preloader = Preloader::new(
            sequence.clone(),
            Box::new(memory::available_bytes),
            memory::total_bytes(),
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
        // It restarts from the same file, unless there is something to load.
        state.cancel_check();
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
            click: state.show_click,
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
            state.checks.clear();
            state.cancel_loading();
            state.current = None;
            state.wanted = None;
            state.show_click = show.click;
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

    /// Refused if the song is playing. If it is only in the engine, it leaves it, and the song that
    /// takes its place becomes the first one to load.
    pub fn remove(&self, id: EntryId) -> Result<(), SequenceError> {
        self.edit(|state, engine| {
            let index = state.index(id)?;
            if engine.current().is_some_and(|(_, tag)| tag == id.0) {
                release(engine)?;
            }
            let removed = state.entries.remove(index);
            if state.current == Some(id) {
                state.current = None;
                let neighbor = state.entries.get(index).or(state.entries.last());
                state.wanted = neighbor.map(|entry| entry.id);
            }
            if state.entries.iter().all(|e| e.folder != removed.folder) {
                state.forget(&removed.folder);
            }
            Ok(())
        })
    }

    /// Replaces the settings. Refused if the song is playing; if it is only in the engine, it leaves
    /// it. To change it there, use `set_track`, `set_gain`, `set_at_end`, `set_markers`,
    /// `set_actions`, `set_tempo` and `set_without_click`.
    pub fn configure(&self, id: EntryId, settings: EntrySettings) -> Result<(), SequenceError> {
        self.edit(|state, engine| {
            state.index(id)?;
            if engine.current().is_some_and(|(_, tag)| tag == id.0) {
                release(engine)?;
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

    /// Replaces the tempo map, under the conditions of `replan`.
    pub fn set_tempo(&self, id: EntryId, tempo: Option<TempoMap>) -> Result<(), SequenceError> {
        self.replan(
            id,
            |settings| {
                let first = |tempo: &Option<TempoMap>| tempo.as_ref().map(|map| map.first_beat);
                if first(&tempo) != first(&settings.tempo) {
                    // It was chosen now: it no longer goes back with the cut.
                    settings.trim.beats = 0;
                }
                settings.tempo = tempo;
            },
            |settings, frames, rate| match &settings.tempo {
                Some(tempo) => BeatGrid::new(tempo, settings.sample_rate, frames, rate)
                    .map(drop)
                    .map_err(Into::into),
                None => Ok(()),
            },
        )
    }

    /// Cuts the start and the end of a song, under the conditions of `replan`. The tempo map comes
    /// along, since its first beat may follow the start.
    pub fn set_trim(
        &self,
        id: EntryId,
        trim: Trim,
        tempo: Option<TempoMap>,
    ) -> Result<(), SequenceError> {
        self.replan(
            id,
            |settings| {
                settings.trim = trim;
                settings.tempo = tempo;
            },
            |settings, frames, rate| {
                settings.kept_at(rate, frames).check(rate)?;
                if let Some(tempo) = &settings.tempo {
                    BeatGrid::new(tempo, settings.sample_rate, frames, rate)?;
                }
                Ok(())
            },
        )
    }

    /// Replaces the stops and the repeated sections, under the conditions of `replan`.
    pub fn set_actions(&self, id: EntryId, actions: Vec<Action>) -> Result<(), SequenceError> {
        self.replan(
            id,
            |settings| settings.actions = actions,
            |settings, frames, rate| {
                Timeline::new(
                    &settings.actions_at(rate, frames),
                    AtEnd::Stop,
                    frames,
                    rate,
                )
                .map(drop)
                .map_err(Into::into)
            },
        )
    }

    /// Changes what the engine receives ready made. The song in the engine must not be playing; it
    /// stays stopped at the same position.
    ///
    /// A change that could not be played is refused and nothing changes. `check` receives the
    /// length of the song and its rate, and is only for what changed: the rest may be waiting for
    /// its own correction. Until the files are examined, the length is not known and it is stored
    /// as it is.
    fn replan(
        &self,
        id: EntryId,
        change: impl FnOnce(&mut EntrySettings),
        check: impl FnOnce(&EntrySettings, u64, u32) -> Result<(), Message>,
    ) -> Result<(), SequenceError> {
        self.edit(|state, engine| {
            let click = state.show_click;
            let sounds = state.click.as_ref().map(|click| Arc::clone(&click.sounds));
            let status = engine.status();
            let in_engine = engine.current().is_some_and(|(_, tag)| tag == id.0);
            if in_engine && status.state.is_running() {
                return Err(SequenceError::Playing);
            }
            let index = state.index(id)?;
            let entry = &state.entries[index];
            let mut settings = entry.settings.clone();
            change(&mut settings);
            let song = state.song(&entry.folder).filter(|_| in_engine).cloned();
            let Some(song) = song else {
                if let Some(seconds) = state.seconds(entry) {
                    let rate = state.sample_rate.unwrap_or(USUAL_SAMPLE_RATE);
                    let frames = (seconds * f64::from(rate)).round() as u64;
                    check(&settings, frames, rate).map_err(SequenceError::Refused)?;
                }
                let entry = &mut state.entries[index];
                entry.settings = settings;
                entry.setup = None;
                entry
                    .problem
                    .take_if(|problem| !matches!(problem, Problem::Load(_)));
                return Ok(());
            };
            let entry = &mut state.entries[index];
            let previous = std::mem::replace(&mut entry.settings, settings);
            // If refused, everything stays as it was: the sequence must not lose its link to the
            // song in the engine.
            let checked = check(&entry.settings, song.frames() as u64, song.sample_rate);
            let prepared = checked
                .map_err(Problem::Settings)
                .and_then(|()| entry.prepare(&song, engine, sounds.as_ref(), click));
            let result = match prepared {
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
                    // At its start, it stays there, even if the start is now somewhere else.
                    if status.position_frames != status.start_frames {
                        engine.seek(song, status.position_frames)?;
                    }
                    Ok(())
                }
                Err(error) => {
                    entry.settings = previous;
                    Err(error)
                }
            }
        })
    }

    /// Changes the click of the whole show, even while a song is playing. May be called on every
    /// fader movement.
    pub fn set_show_click(&self, click: ShowClick) -> Result<(), SequenceError> {
        let mut state = self.state();
        let engine = &self.0.engine;
        if let (Some(output), Some(tone)) = (click.output, engine.life_tone_status().settings)
            && output.covers(tone.output)
        {
            return Err(EngineError::ReservedOutput(tone.output).into());
        }
        // All of them have the same output, so none is refused after another one has changed.
        for entry in &state.entries {
            if let (Some(setup), Some(_)) = (&entry.setup, &entry.settings.tempo) {
                engine.set_click(setup, click.in_song(&entry.settings))?;
            }
        }
        state.show_click = click;
        // A song refused because of the previous output may be fine now.
        state.forget_refusals();
        state.refresh(engine);
        Ok(())
    }

    /// Whether the song does without the click of the show, even while it is playing.
    pub fn set_without_click(&self, id: EntryId, without: bool) -> Result<(), SequenceError> {
        let mut state = self.state();
        let engine = &self.0.engine;
        let click = state.show_click;
        let entry = state.entry(id)?;
        let previous = std::mem::replace(&mut entry.settings.without_click, without);
        if let (Some(setup), Some(_)) = (&entry.setup, &entry.settings.tempo)
            && let Err(error) = engine.set_click(setup, click.in_song(&entry.settings))
        {
            entry.settings.without_click = previous;
            return Err(error.into());
        }
        state.forget_refusals();
        state.refresh(engine);
        Ok(())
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
                && (state.entries.iter().any(|e| e.uses_output(tone.output))
                    || (state.show_click.output).is_some_and(|click| click.covers(tone.output)))
            {
                return Err(EngineError::OutputInUse(tone.output).into());
            }
            engine.set_life_tone(settings)?;
            // A song refused because of the tone's previous output may be fine now.
            state.forget_refusals();
            Ok(())
        })
    }

    /// Reads the files again after they were fixed. Refused if they are playing; if they are only
    /// in the engine, they leave it.
    pub fn reload(&self, id: EntryId) -> Result<(), SequenceError> {
        self.edit(|state, engine| {
            let folder = state.entry(id)?.folder.clone();
            if let Some((_, tag)) = engine.current()
                && state.entry(EntryId(tag)).is_ok_and(|e| e.folder == folder)
            {
                release(engine)?;
            }
            state.forget(&folder);
            state.checks.retain(|(path, _)| *path != folder);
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

    /// Examines the files of the whole show again, as when it was opened. Songs loaded without some
    /// of their files are loaded again, so it is refused while playing.
    pub fn check_again(&self) -> Result<(), SequenceError> {
        self.edit(|state, engine| {
            if engine.status().state.is_running() {
                return Err(SequenceError::Playing);
            }
            state.checks.clear();
            let current = state.current_index().map(|i| &state.entries[i].folder);
            let incomplete = state.entries.iter().filter(|entry| {
                let song = state.song(&entry.folder);
                Some(&entry.folder) != current
                    && song.is_some_and(|song| {
                        !song.rejected_files.is_empty()
                            || entry.settings.tracks.iter().any(|t| !song.has(&t.name))
                    })
            });
            let incomplete: Vec<_> = incomplete.map(|entry| entry.folder.clone()).collect();
            for folder in incomplete {
                state.forget(&folder);
            }
            for entry in &mut state.entries {
                entry
                    .problem
                    .take_if(|problem| matches!(problem, Problem::Load(_)));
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
                        while_held: None,
                    }),
                }
                Ok(())
            },
        )
    }

    /// Whether a track goes on sounding while its song is held in silence. Applies from the next
    /// hold on.
    pub fn set_while_held(
        &self,
        id: EntryId,
        name: &str,
        sounds: bool,
    ) -> Result<(), SequenceError> {
        self.adjust(
            id,
            |_, _| Ok(()),
            |stored| {
                let track = stored.tracks.iter_mut().find(|track| track.name == name);
                if let Some(track) = track {
                    track.while_held = Some(sounds);
                }
                Ok(())
            },
        )
    }

    /// Adjusts the volume of all the tracks of a song together, like `set_track`.
    pub fn set_gain(&self, id: EntryId, gain: f32) -> Result<(), SequenceError> {
        self.adjust(
            id,
            |engine, setup| engine.set_song_gain(setup, gain),
            |stored| {
                stored.gain = gain;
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

    /// Beats of a song. None without a tempo or until its files are examined.
    pub fn beats(&self, id: EntryId) -> Result<SongBeats, SequenceError> {
        let state = self.state();
        let entry = &state.entries[state.index(id)?];
        let (Some(tempo), Some(seconds)) = (&entry.settings.tempo, state.seconds(entry)) else {
            return Ok(SongBeats::default());
        };
        let frames = (seconds * f64::from(USUAL_SAMPLE_RATE)).round() as u64;
        let grid = BeatGrid::new(tempo, entry.settings.sample_rate, frames, USUAL_SAMPLE_RATE);
        let grid = grid.map_err(|error| SequenceError::Refused(error.into()))?;
        let beats = grid.beats().iter();
        let strong = beats.clone().enumerate().filter(|(_, beat)| beat.strong);
        Ok(SongBeats {
            bars: strong.map(|(index, _)| index).collect(),
            beats: beats
                .map(|beat| beat.frame as f64 / f64::from(USUAL_SAMPLE_RATE))
                .collect(),
        })
    }

    /// Waveform of each track of a song. Empty until it is `drawable`.
    pub fn waveform(&self, id: EntryId) -> Result<SongWaveform, SequenceError> {
        let state = self.state();
        let folder = &state.entries[state.index(id)?].folder;
        let files = state.check(folder).and_then(|check| check.as_ref().ok());
        let tracks = files.and_then(FolderCheck::waveforms).unwrap_or_default();
        Ok(SongWaveform {
            peaks_per_second: PEAKS_PER_SECOND,
            tracks: tracks
                .into_iter()
                .map(|(name, waveform)| TrackWaveform {
                    name: name.to_owned(),
                    peaks: waveform.levels().to_vec(),
                })
                .collect(),
        })
    }

    pub fn status(&self) -> SequenceStatus {
        let mut state = self.state();
        let engine = &self.0.engine;
        state.refresh(engine);
        let channels = engine.output_channels();
        let tone = engine.life_tone_status().settings.map(|tone| tone.output);
        let state = &*state;
        let next = state.entries.get(state.next_index());
        let describe = |(index, entry)| EntryStatus {
            missing_outputs: match channels {
                Some(channels) => state.missing_outputs(entry, channels, tone),
                None => Vec::new(),
            },
            memory: state.memory_of(index),
            ..state.describe(entry)
        };
        SequenceStatus {
            entries: state.entries.iter().enumerate().map(describe).collect(),
            current: state.current,
            ending: engine.ending().map(EntryId),
            blocked: next
                .filter(|entry| entry.setup.is_none())
                .map(|entry| entry.id),
            click: state.show_click,
            click_files: state.click_files.clone(),
            rejected_click_files: state
                .click
                .as_ref()
                .map(|click| click.rejected.clone())
                .unwrap_or_default(),
            unpinned: state.unpinned.clone(),
            memory: state.memory_status(),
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
        let check = self.check(&entry.folder);
        let files = check.and_then(|check| check.as_ref().ok());
        let mut rejected = song.map_or_else(Vec::new, |song| song.rejected_files.clone());
        for file in files.map_or(&[][..], FolderCheck::rejected) {
            if rejected.iter().all(|other| other.name != file.name) {
                rejected.push(file.clone());
            }
        }
        let tracks = &entry.settings.tracks;
        let absent = tracks.iter().filter(|track| !self.has_file(entry, track));
        let names = files.into_iter().flat_map(FolderCheck::names);
        let unrouted = names.filter(|name| tracks.iter().all(|track| track.name != *name));
        let delayed = files.into_iter().flat_map(FolderCheck::unknown_delay);
        EntryStatus {
            id: entry.id,
            folder: entry.folder.clone(),
            draft: entry.draft,
            state,
            settings: entry.settings.clone(),
            song: song.map(|song| song.summary()),
            seconds: self.seconds(entry),
            checked: match check {
                Some(Ok(check)) => check.next_unread().is_none(),
                Some(Err(_)) => true,
                None => false,
            },
            drawable: files.is_some_and(|files| files.waveforms().is_some()),
            unreadable: check
                .filter(|_| song.is_some())
                .and_then(|check| check.as_ref().err().cloned()),
            rejected_files: rejected,
            absent_tracks: absent.map(|track| track.name.clone()).collect(),
            unrouted_tracks: unrouted.map(Into::into).collect(),
            unknown_delay: delayed.map(Into::into).collect(),
            missing_outputs: Vec::new(),
            memory: None,
        }
    }

    /// Whether the track can sound, as far as is known.
    fn has_file(&self, entry: &Entry, track: &TrackEntry) -> bool {
        let loaded = self.song(&entry.folder);
        let found = match self.check(&entry.folder) {
            Some(Ok(check)) => check.has(&track.name),
            _ => true,
        };
        found && loaded.is_none_or(|song| song.has(&track.name))
    }

    /// `tone` is the output of the life tone, which no song may use.
    fn missing_outputs(
        &self,
        entry: &Entry,
        channels: usize,
        tone: Option<u16>,
    ) -> Vec<MissingOutput> {
        let tracks = entry.settings.tracks.iter();
        let tracks = tracks.filter(|track| self.has_file(entry, track));
        let tracks = tracks.map(|track| (Some(&track.name), track.settings.output));
        let click = self.show_click.in_song(&entry.settings);
        let click =
            (entry.settings.tempo.is_some() && !click.muted).then_some((None, click.output));
        let mut missing: Vec<MissingOutput> = Vec::new();
        for (track, output) in tracks.chain(click) {
            let exists = output.exists_on(channels);
            if exists && !tone.is_some_and(|tone| output.covers(tone)) {
                continue;
            }
            let index = missing.iter().position(|other| other.output == output);
            let index = index.unwrap_or_else(|| {
                missing.push(MissingOutput {
                    output,
                    reserved: exists,
                    tracks: Vec::new(),
                    click: false,
                });
                missing.len() - 1
            });
            match track {
                Some(name) => missing[index].tracks.push(name.clone()),
                None => missing[index].click = true,
            }
        }
        missing
    }

    fn seconds(&self, entry: &Entry) -> Option<f64> {
        if let Some(song) = self.song(&entry.folder) {
            return Some(song.frames() as f64 / f64::from(song.sample_rate));
        }
        let check = self.check(&entry.folder)?.as_ref().ok()?;
        Some(check.seconds())
    }

    fn need(&self, entry: &Entry) -> Option<Need> {
        if let Some(Ok(check)) = self.check(&entry.folder) {
            let rates = [self.sample_rate, Some(entry.settings.sample_rate)];
            let rate = rates.into_iter().flatten().find(|&rate| rate > 0);
            return Some(check.need(rate.unwrap_or(USUAL_SAMPLE_RATE)));
        }
        let bytes = self.song(&entry.folder)?.bytes();
        Some(Need { bytes, peak: bytes })
    }

    /// Memory taken while the song after `index` loads, with this one playing.
    fn need_with_next(&self, index: usize) -> Option<u64> {
        let (entry, next) = (self.entries.get(index)?, self.entries.get(index + 1)?);
        let (own, other) = (self.need(entry)?, self.need(next)?);
        Some(if entry.folder == next.folder {
            own.peak
        } else {
            own.bytes.saturating_add(other.peak)
        })
    }

    fn memory_of(&self, index: usize) -> Option<EntryMemory> {
        let need = self.need(self.entries.get(index)?)?;
        let fit = self.room.map(|room| room.fit(need.peak));
        let next = self.entries.get(index + 1).and_then(|next| self.need(next));
        let alone = |room: &Room| {
            fit == Some(Fit::Yes) && next.is_some_and(|next| room.fit(next.peak) == Fit::Yes)
        };
        let room = self.room.filter(alone);
        Some(EntryMemory {
            bytes: need.bytes,
            fit,
            with_next: room
                .zip(self.need_with_next(index))
                .map(|(room, bytes)| room.fit(bytes)),
        })
    }

    fn memory_status(&self) -> Option<MemoryStatus> {
        let room = self.room?;
        let alone = self.entries.iter().filter_map(|entry| self.need(entry));
        let pairs = (0..self.entries.len()).filter_map(|index| self.need_with_next(index));
        let mut needs = alone.map(|need| need.peak).chain(pairs);
        Some(MemoryStatus {
            usable: room.now,
            close_programs: needs.any(|bytes| match room.fit(bytes) {
                Fit::Yes => room.now - bytes < TIGHT_BYTES,
                Fit::NotNow => true,
                Fit::Never => false,
            }),
        })
    }
}

type AvailableMemory = Box<dyn Fn() -> Result<u64, LoadError> + Send>;

struct Preloader {
    sequence: Sequence,
    available: AvailableMemory,
    /// How much the songs may take up when loading non-urgent ones. The rest is left for video and
    /// the system.
    shared_limit: u64,
    /// Installed RAM, or zero if unknown.
    total: u64,
}

impl Preloader {
    fn new(sequence: Sequence, available: AvailableMemory, total: u64) -> Self {
        Self {
            sequence,
            available,
            shared_limit: total / 2,
            total,
        }
    }

    fn run(self) {
        let mut last_attempt = Instant::now();
        let mut last_measure: Option<Instant> = None;
        loop {
            if last_measure.is_none_or(|last| last.elapsed() > MEASURE_MEMORY) {
                last_measure = Some(Instant::now());
                self.measure_memory();
            }
            let worked = self.step();
            let again = last_attempt.elapsed() > KEEP_RESIDENT;
            if again {
                last_attempt = Instant::now();
            }
            self.keep_resident(again);
            if worked {
                continue;
            }
            let state = self.sequence.state();
            // A missed notification only delays the work until the next interval.
            drop(self.sequence.0.changed.wait_timeout(state, TICK));
        }
    }

    /// Keeps the current and the next song in physical memory, and only them, besides one that is
    /// still ending. `again` insists on the ones the system refused.
    fn keep_resident(&self, again: bool) {
        let (needed, others) = {
            let state = self.sequence.state();
            let ending = self.sequence.0.engine.ending();
            let ending = ending.and_then(|tag| state.index(EntryId(tag)).ok());
            let indexes = [ending, state.current_index(), Some(state.next_index())];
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

    /// Only between loads: halfway through one, part of the song would count as taken by other
    /// programs.
    fn measure_memory(&self) {
        match (self.available)() {
            Ok(available) => {
                let mut state = self.sequence.state();
                let held = state.songs.iter().map(|(_, song)| song.bytes()).sum();
                state.room = Some(Room::new(available, held, self.total));
            }
            Err(error) => tracing::warn!(%error, "free memory not measured"),
        }
    }

    /// Examines a folder, without reading the audio.
    fn look(&self, folder: PathBuf, cancel: &AtomicBool) {
        let check = {
            let _priority = LowPriority::enter();
            FolderCheck::look(&folder, cancel)
        };
        let mut state = self.sequence.state();
        state.checking = None;
        // Whatever cancelled it may have asked for the files to be read again.
        if !cancel.load(Ordering::Relaxed) {
            state.set_check(folder, check.map_err(|error| error.explain()));
        }
    }

    /// Reads a file to the end, to find damage that its header does not show.
    fn read(&self, folder: PathBuf, file: &StemFile, cancel: &AtomicBool) {
        let result = {
            let _priority = LowPriority::enter();
            file.read_through(cancel)
        };
        let mut state = self.sequence.state();
        state.checking = None;
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let checks = state.checks.iter_mut().find(|(path, _)| *path == folder);
        if let Some((_, Ok(check))) = checks
            && let Err(error) = check.record(&file.name, result)
        {
            state.set_check(folder, Err(error.explain()));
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

    /// Follows the engine and loads one song, or examines one folder or file, at most. False if there
    /// was nothing to do.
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
        let State {
            checks, entries, ..
        } = &mut *state;
        checks.retain(|(folder, _)| entries.iter().any(|entry| entry.folder == *folder));
        let job = state.next_load().zip(engine.sample_rate());
        let urgent = job.as_ref().is_some_and(|(folder, _)| {
            let mut urgent = state.urgent();
            urgent.any(|i| state.entries[i].folder == *folder)
        });
        let soon = job.as_ref().filter(|_| urgent);
        if let Some(folder) = state.next_look(soon.map(|(folder, _)| folder.as_path())) {
            let cancel = Arc::new(AtomicBool::new(false));
            state.checking = Some(Arc::clone(&cancel));
            drop(state);
            drop(unused);
            self.look(folder, &cancel);
            return true;
        }
        let Some((folder, sample_rate)) = job else {
            // The disk is left alone while a song plays, except for what has to load.
            let running = engine.status().state.is_running();
            let next = state.next_read().filter(|_| !running);
            let cancel = Arc::new(AtomicBool::new(false));
            state.checking = next.as_ref().map(|_| Arc::clone(&cancel));
            drop(state);
            drop(unused);
            let Some((folder, file)) = next else {
                return false;
            };
            self.read(folder, &file, &cancel);
            return true;
        };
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
        let evicted = self.finish_load(folder.clone(), sample_rate, result);
        self.draw(&folder);
        engine.collect_unused();
        self.wait_for_release(&evicted);
        true
    }

    /// Computes the waveforms of a song that has just loaded. It can already play meanwhile.
    fn draw(&self, folder: &Path) {
        let song = self.sequence.state().song(folder).cloned();
        let Some(song) = song else {
            return;
        };
        let waveforms = {
            let _priority = LowPriority::enter();
            song.waveforms()
        };
        let mut state = self.sequence.state();
        let current = state.song(folder);
        // It may have been replaced in the meantime.
        if current.is_some_and(|current| Arc::ptr_eq(current, &song))
            && let Some((_, Ok(check))) = state.checks.iter_mut().find(|(path, _)| path == folder)
        {
            check.draw(waveforms);
        }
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
            Ok(song) if still_needed && !cancelled => {
                // If the folder has changed since it was examined, it is examined again.
                state.checks.retain_mut(|(path, check)| {
                    *path != folder || check.as_mut().is_ok_and(|check| check.confirm(&song))
                });
                state.songs.push((folder, Arc::new(song)));
            }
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
            Err(error) => state.set_check(folder, Err(error.explain())),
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
            while_held: None,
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
                2 * limit * SONG_BYTES + SONG_BYTES,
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
    fn overlapping_songs_are_both_under_control() {
        let mut show = Show::new(10);
        let ids = [show.add("1"), show.add("2"), show.add("3")];
        show.sequence
            .set_at_end(ids[0], AtEnd::Overlap(FRAMES as u64 / 2))
            .expect("overlap");
        show.load_all();
        show.start(ids[0]);
        assert_eq!(show.sequence.status().ending, None);
        show.device.run(FRAMES / 2);

        let status = show.sequence.status();
        assert_eq!(
            (status.current, status.ending),
            (Some(ids[1]), Some(ids[0]))
        );
        assert_eq!(show.engine.status().ending_frames, FRAMES as u64 / 2 - 100);
        // Its output is still in use, even after it leaves the show.
        let moved = track("a.wav", 1).settings;
        show.sequence
            .set_track(ids[0], "a.wav", moved)
            .expect("change the song that is ending");
        show.sequence.remove(ids[0]).expect("remove");
        let tone = LifeToneSettings {
            output: 1,
            level_db: *super::super::engine::life_tone::LEVEL_DB.start(),
        };
        assert_eq!(
            show.engine.set_life_tone(Some(tone)),
            Err(EngineError::OutputInUse(1))
        );

        show.device.run(FRAMES / 2);
        assert_eq!(show.sequence.status().ending, None);
        assert_eq!(show.engine.set_life_tone(Some(tone)), Ok(()));
        assert_eq!(show.current(), Some(ids[1]));
        show.device.run(FRAMES / 2);
        assert_eq!(show.current(), Some(ids[2]));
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
    fn a_song_that_is_not_playing_can_be_removed_from_the_engine() {
        let mut show = Show::new(10);
        let ids: Vec<_> = ["1", "2", "3"].map(|name| show.add(name)).into();
        show.load_all();
        show.start(ids[1]);
        assert_eq!(show.sequence.remove(ids[1]), Err(SequenceError::InUse));
        assert_eq!(show.engine.status().state, TransportState::Playing);

        show.engine.pause().expect("pause");
        show.device.run(100);
        show.sequence.remove(ids[1]).expect("remove");
        show.device.run(100);
        assert_eq!(show.current(), None);
        assert_eq!(show.engine.play(), Err(EngineError::NoSong));
        // The next one takes its place and, at the end of the show, the previous one.
        assert_eq!(show.sequence.state().wanted, Some(ids[2]));
        show.sequence.go_to(ids[2]).expect("cue in the engine");
        show.sequence.remove(ids[2]).expect("remove");
        assert_eq!(show.sequence.state().wanted, Some(ids[0]));
        show.sequence.go_to(ids[0]).expect("cue in the engine");
        show.sequence.remove(ids[0]).expect("remove the only one");
        assert_eq!(show.sequence.state().wanted, None);
    }

    #[test]
    fn a_song_that_is_not_playing_can_be_updated_in_the_engine() {
        let mut show = Show::new(10);
        let id = show.add("1");
        show.load_all();
        show.start(id);
        let changed = settings(AtEnd::Stop);
        let refused = show.sequence.configure(id, changed.clone());
        assert_eq!(refused, Err(SequenceError::InUse));
        assert_eq!(show.sequence.reload(id), Err(SequenceError::InUse));
        assert_eq!(show.ready(), [true]);

        show.engine.pause().expect("pause");
        show.device.run(100);
        show.sequence.configure(id, changed).expect("configure");
        show.sequence.reload(id).expect("reload");
        show.device.run(100);
        assert_eq!(show.ready(), [false]);
        assert_eq!(show.engine.play(), Err(EngineError::NoSong));
        show.load_all();
        show.start(id);
        assert_eq!(show.current(), Some(id));
        assert_eq!(show.engine.status().state, TransportState::Playing);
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

        // Each folder is examined before it is loaded.
        assert!(show.preloader.step());
        assert!(show.preloader.step());
        assert_eq!(show.ready(), [false, false]);
        assert!(show.preloader.step());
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
    fn each_song_plays_at_its_own_volume() {
        let mut show = Show::new(10);
        let ids = [show.add("1"), show.add("2")];
        // Before it loads, the volume is only stored.
        show.sequence.set_gain(ids[1], 2.0).expect("store");
        show.load_all();
        show.start(ids[0]);
        // The files have 0.1.
        let level = |show: &mut Show, frames| {
            show.device.run(frames);
            show.engine.live_status();
            show.device.run(100);
            show.engine.live_status().levels[0]
        };
        assert!((level(&mut show, 1000) - 0.1).abs() < 0.001);
        show.sequence.set_gain(ids[0], 3.0).expect("adjust");
        assert!((level(&mut show, 1000) - 0.3).abs() < 0.001);
        let refused = show.sequence.set_gain(ids[0], 5.0);
        assert_eq!(refused, Err(EngineError::SongGain.into()));
        let gains = show.sequence.status().entries;
        assert_eq!(gains.iter().map(|e| e.settings.gain).sum::<f32>(), 5.0);

        show.device.run(FRAMES);
        assert_eq!(show.current(), Some(ids[1]));
        assert!((level(&mut show, 100) - 0.2).abs() < 0.001);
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
    fn tempo() -> TempoMap {
        TempoMap {
            first_beat: 0,
            changes: vec![TempoChange {
                bar: 0,
                beat: 0,
                bpm: 400.0,
                beats: 1,
                unit: 8,
                gradual: false,
            }],
        }
    }

    #[test]
    fn a_trimmed_song_starts_and_ends_at_its_cuts() {
        let mut show = Show::new(10);
        let (id, next) = (show.add("1"), show.add("2"));
        show.load_all();
        show.sequence.go_to(id).expect("cue");
        show.device.run(100);
        let trim = Trim {
            start: 1000,
            end: Some(8000),
            beats: 0,
        };
        show.sequence
            .set_trim(id, trim, Some(tempo()))
            .expect("trim");
        show.device.run(100);
        let status = show.engine.status();
        assert_eq!(
            (status.start_frames, status.song_frames),
            (1000, Some(8000))
        );
        assert_eq!(status.position_frames, 1000);

        show.engine.play().expect("play");
        show.device.run(100);
        assert_eq!(
            show.sequence.set_trim(id, Trim::default(), None),
            Err(SequenceError::Playing)
        );
        show.device.run(7000);
        assert_eq!(show.current(), Some(next));

        show.sequence.go_to(id).expect("cue");
        show.device.run(1000);
        // Too little would be left: nothing changes.
        let short = Trim {
            start: 7000,
            ..trim
        };
        let refused = show.sequence.set_trim(id, short, None);
        assert!(matches!(refused, Err(SequenceError::Refused(_))));
        assert_eq!(show.sequence.show().songs[0].1.trim, trim);
        assert_eq!(show.ready(), [true, true]);

        // The first beat goes back with the cut, unless it was set by hand since.
        let moved = Trim { beats: 1, ..trim };
        let map = |first_beat| {
            Some(TempoMap {
                first_beat,
                ..tempo()
            })
        };
        let beats = |show: &Show| show.sequence.show().songs[0].1.trim.beats;
        show.sequence.set_trim(id, moved, map(1000)).expect("trim");
        show.sequence.set_tempo(id, map(1000)).expect("same");
        assert_eq!(beats(&show), 1);
        show.sequence.set_tempo(id, map(1200)).expect("by hand");
        assert_eq!(beats(&show), 0);

        // What was cut comes back, and the song is still at its start.
        show.sequence
            .set_trim(id, Trim::default(), None)
            .expect("bring back");
        show.device.run(100);
        let status = show.engine.status();
        assert_eq!(
            (status.position_frames, status.song_frames),
            (0, Some(9600))
        );
    }

    fn click(output: u16) -> ShowClick {
        ShowClick {
            output: Some(OutputRoute::Mono(output)),
            ..ShowClick::default()
        }
    }

    #[test]
    fn the_tempo_can_change_while_paused_and_not_while_playing() {
        let mut show = Show::new(10);
        let id = show.add("1");
        show.sequence
            .set_tempo(id, Some(tempo()))
            .expect("set the tempo");
        show.load_all();
        show.start(id);
        assert!(show.engine.mixer_status().click.is_some());
        assert_eq!(
            show.sequence.set_tempo(id, None),
            Err(SequenceError::Playing)
        );

        // While paused, it accepts another map without losing the position.
        show.engine.pause().expect("pause");
        show.device.run(1000);
        let position = show.engine.status().position_frames;
        assert!(position > 0);
        show.sequence.set_tempo(id, None).expect("remove the tempo");
        show.device.run(10);
        assert_eq!(show.engine.status().position_frames, position);
        assert_eq!(show.engine.mixer_status().click, None);
        assert_eq!(show.current(), Some(id));
    }

    #[test]
    fn actions_can_change_except_while_the_song_plays() {
        let mut show = Show::new(10);
        let ids = [show.add("1"), show.add("2")];
        show.load_all();
        show.start(ids[0]);
        let stop = |at| vec![Action::Stop { at }];
        let refused = show.sequence.set_actions(ids[0], stop(5000));
        assert_eq!(refused, Err(SequenceError::Playing));
        show.sequence.set_actions(ids[1], stop(4000)).expect("next");
        assert_eq!(show.ready(), [true, true]);

        show.engine.pause().expect("pause");
        show.device.run(1000);
        let position = show.engine.status().position_frames;
        show.sequence
            .set_actions(ids[0], stop(5000))
            .expect("paused");
        show.device.run(10);
        assert_eq!(show.engine.status().position_frames, position);
        show.engine.play().expect("play");
        show.device.run(FRAMES);
        assert_eq!(show.engine.status().state, TransportState::Paused);
        assert_eq!(show.engine.status().position_frames, 5000);

        // The next song still follows, with what was changed while the other one played.
        show.engine.play().expect("go on");
        show.device.run(FRAMES + 1000);
        assert_eq!(show.current(), Some(ids[1]));
        assert_eq!(show.engine.status().state, TransportState::Paused);
        assert_eq!(show.engine.status().position_frames, 4000);
    }

    #[test]
    fn changes_before_the_callback_answers_keep_the_position() {
        let mut show = Show::new(10);
        let id = show.add("1");
        show.load_all();
        show.start(id);
        show.engine.pause().expect("pause");
        show.device.run(1000);
        let position = show.engine.status().position_frames;
        assert!(position > 0);
        for at in [4000, 5000] {
            let actions = vec![Action::Stop { at }];
            show.sequence.set_actions(id, actions).expect("paused");
            assert_eq!(show.engine.status().position_frames, position);
        }
        show.device.run(10);
        assert_eq!(show.engine.status().position_frames, position);
    }

    #[test]
    fn a_timeline_that_cannot_be_played_is_refused() {
        let mut show = Show::new(10);
        let ids = [show.add("1"), show.add("2")];
        show.load_all();
        show.start(ids[0]);
        show.engine.pause().expect("pause");
        show.device.run(1000);
        let mut bad_tempo = tempo();
        bad_tempo.changes.clear();
        // Both the one in the engine and another one.
        for id in ids {
            let late = vec![Action::Stop { at: FRAMES as u64 }];
            let refused = show.sequence.set_actions(id, late);
            assert!(matches!(
                refused,
                Err(SequenceError::Refused(_) | SequenceError::Engine(_))
            ));
            let refused = show.sequence.set_tempo(id, Some(bad_tempo.clone()));
            assert!(matches!(refused, Err(SequenceError::Refused(_))));
        }
        assert_eq!(show.ready(), [true, true]);
        for entry in show.sequence.status().entries {
            assert_eq!(
                (entry.settings.actions, entry.settings.tempo),
                (vec![], None)
            );
        }
    }

    #[test]
    fn one_click_serves_every_song_of_the_show() {
        let mut show = Show::new(10);
        let ids = [show.add("1"), show.add("2"), show.add("3")];
        for id in [ids[0], ids[1]] {
            show.sequence.set_tempo(id, Some(tempo())).expect("tempo");
        }
        show.load_all();
        // Without an output, it is silent and does not get in the way of the songs.
        assert_eq!(show.ready(), [true; 3]);
        show.start(ids[0]);
        let click_now = |show: &Show| show.engine.mixer_status().click.expect("tempo").settings;
        assert!(click_now(&show).muted);

        let quieter = ShowClick {
            gain: 0.5,
            ..click(1)
        };
        show.sequence.set_show_click(quieter).expect("choose");
        let expected = TrackSettings {
            gain: 0.5,
            ..track("", 1).settings
        };
        assert_eq!(click_now(&show), expected);
        let refused = show.sequence.set_show_click(click(9));
        assert_eq!(refused, Err(EngineError::ClickRoute.into()));
        assert_eq!(show.sequence.status().click, quieter);

        // One song does without it, and only that one.
        show.sequence
            .set_without_click(ids[1], true)
            .expect("without");
        assert!(!click_now(&show).muted);
        show.device.run(FRAMES);
        assert_eq!(show.current(), Some(ids[1]));
        assert!(click_now(&show).muted);
        show.sequence
            .set_without_click(ids[1], false)
            .expect("with");
        assert_eq!(click_now(&show), expected);
        assert_eq!(show.engine.status().state, TransportState::Playing);
    }

    #[test]
    fn a_click_without_its_output_is_solved_once_for_all_songs() {
        let show = Show::new(10);
        let ids = [show.add("1"), show.add("2")];
        for id in ids {
            show.sequence.set_tempo(id, Some(tempo())).expect("tempo");
        }
        show.sequence.set_show_click(click(9)).expect("store");
        show.load_all();
        assert_eq!(show.ready(), [false, false]);
        show.sequence.set_without_click(ids[0], true).expect("skip");
        assert_eq!(show.ready(), [true, false]);
        show.sequence.set_show_click(click(1)).expect("fix");
        assert_eq!(show.ready(), [true, true]);
    }

    #[test]
    fn a_refused_click_changes_nothing_in_the_song_being_played() {
        let mut show = Show::new(10);
        let ids = [show.add("1"), show.add("2")];
        show.sequence
            .set_tempo(ids[0], Some(tempo()))
            .expect("tempo");
        show.load_all();
        show.start(ids[0]);
        show.engine.pause().expect("pause");
        show.device.run(1000);
        let mut bad = tempo();
        bad.changes[0].gradual = true;
        let refused = show.sequence.set_tempo(ids[0], Some(bad));
        assert!(matches!(refused, Err(SequenceError::Refused(_))));
        // With the sounds still loading, the song must not end up without a click.
        show.sequence
            .set_click_files(ClickFiles::default())
            .expect("change the sounds");
        let refused = show.sequence.set_tempo(ids[0], Some(tempo()));
        assert!(matches!(refused, Err(SequenceError::Refused(_))));
        assert!(show.engine.mixer_status().click.is_some());
        let stored = show.sequence.status().entries.remove(0).settings;
        assert_eq!(stored.tempo, Some(tempo()));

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
        let mut bad = tempo();
        bad.changes.clear();
        show.sequence.set_tempo(id, Some(bad)).expect("store");
        show.load_all();
        assert!(matches!(show.states()[0], EntryState::Failed { .. }));
        show.sequence.set_tempo(id, Some(tempo())).expect("fix");
        assert_eq!(show.ready(), [true]);
    }

    #[test]
    fn new_click_sounds_reach_the_songs_and_bad_files_are_reported() {
        let mut show = Show::new(10);
        let ids = [show.add("1"), show.add("2")];
        for id in ids {
            show.sequence.set_tempo(id, Some(tempo())).expect("tempo");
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
        show.sequence.set_tempo(id, Some(tempo())).expect("tempo");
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
        let reserved = Err(EngineError::ReservedOutput(1).into());
        assert_eq!(show.sequence.set_show_click(click(1)), reserved);
        // A show prepared elsewhere may ask for the same output.
        show.sequence.set_tempo(id, Some(tempo())).expect("store");
        let mut saved = show.sequence.show();
        saved.click = click(1);
        show.sequence.replace(saved).expect("open");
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

    #[test]
    fn problems_appear_even_in_songs_that_are_not_loaded() {
        let mut show = Show::new(0);
        show.engine.disconnect(true).expect("disconnect");
        let good = show.add("1");
        let folder = show.folder("2", &["a.wav", "new.wav"]);
        std::fs::write(folder.join("bad.wav"), b"not audio").expect("write");
        let configured = EntrySettings {
            tracks: vec![track("a.wav", 0), track("bad.wav", 0), track("gone.wav", 0)],
            ..EntrySettings::default()
        };
        let insert = |folder, settings| {
            let added = show.sequence.insert(usize::MAX, folder, settings, false);
            added.expect("insert")
        };
        insert(folder, configured);
        insert(show.root.join("3"), settings(AtEnd::Stop));
        assert!(show.sequence.status().entries.iter().all(|e| !e.checked));

        show.load_all();
        let entries = show.sequence.status().entries;
        assert!(entries.iter().all(|e| e.checked && e.song.is_none()));
        assert_eq!(entries[0].absent_tracks, [""; 0]);
        assert_eq!(entries[1].rejected_files[0].name, "bad.wav");
        assert_eq!(entries[1].absent_tracks, ["bad.wav", "gone.wav"]);
        assert_eq!(entries[1].unrouted_tracks, ["new.wav"]);
        assert!(matches!(entries[2].state, EntryState::Failed { .. }));

        // The other problems do not get in the way of the good one.
        (show._output, show.device) = open(&show.engine, RATE);
        show.load_all();
        show.start(good);
        assert_eq!(show.current(), Some(good));
    }

    #[test]
    fn the_whole_files_are_only_read_with_the_song_stopped() {
        let mut show = Show::new(1);
        let first = show.add("1");
        show.add("2");
        show.add("3");
        let checked = |show: &Show| {
            let entries = show.sequence.status().entries;
            entries.iter().map(|e| e.checked).collect::<Vec<_>>()
        };
        // Until the first one is loaded.
        while !show.ready()[0] {
            assert!(show.preloader.step());
        }
        show.free.store(0, Ordering::Relaxed);
        show.start(first);
        show.load_all();
        assert_eq!(checked(&show), [true, false, false]);
        assert_eq!(show.sequence.check_again(), Err(SequenceError::Playing));

        show.engine.pause().expect("pause");
        show.device.run(1000);
        show.load_all();
        assert_eq!(checked(&show), [true; 3]);
        assert_eq!(show.ready(), [true, false, false]);
    }

    #[test]
    fn the_length_and_the_beats_do_not_need_the_song_in_memory() {
        let show = Show::new(10);
        show.free.store(0, Ordering::Relaxed);
        let id = show.add("1");
        let seconds = |show: &Show| show.sequence.status().entries[0].seconds;
        assert_eq!(seconds(&show), None);
        assert_eq!(show.sequence.beats(id), Ok(SongBeats::default()));
        show.load_all();
        assert_eq!(show.ready(), [false]);
        assert_eq!(seconds(&show), Some(0.2));
        assert_eq!(show.sequence.beats(id), Ok(SongBeats::default()));

        // 0.15 s per beat, from 0.01 s on. The rate of the map is not the one of the file.
        let tempo = TempoMap {
            first_beat: 441,
            changes: vec![TempoChange {
                bar: 0,
                beat: 0,
                bpm: 400.0,
                beats: 1,
                unit: 4,
                gradual: false,
            }],
        };
        let settings = EntrySettings {
            tempo: Some(tempo),
            sample_rate: 44_100,
            ..settings(AtEnd::Stop)
        };
        show.sequence.configure(id, settings).expect("configure");
        let found = show.sequence.beats(id).expect("beats");
        assert_eq!(found.beats, [0.01, 0.16]);
        assert_eq!(found.bars, [0, 1]);
    }

    #[test]
    fn the_waveform_does_not_need_the_song_in_memory() {
        let mut show = Show::new(10);
        let loaded = show.add("1");
        let unloaded = show.add("2");
        let levels = |show: &Show, id| {
            let waveform = show.sequence.waveform(id).expect("waveform");
            let tracks = waveform.tracks.into_iter();
            tracks.map(|track| track.peaks).collect::<Vec<_>>()
        };
        assert!(levels(&show, loaded).is_empty());
        while !show.ready()[0] {
            assert!(show.preloader.step());
        }
        // 0.2 s at a constant level.
        assert_eq!(levels(&show, loaded), [[26; 10]]);

        // While a song plays, the disk is left alone.
        show.free.store(0, Ordering::Relaxed);
        show.start(loaded);
        show.load_all();
        assert!(levels(&show, unloaded).is_empty());

        show.engine.pause().expect("pause");
        show.device.run(1000);
        show.load_all();
        assert_eq!(show.ready(), [true, false]);
        assert_eq!(levels(&show, unloaded), [[26; 10]]);
        assert!(show.sequence.waveform(EntryId(99)).is_err());
    }

    #[test]
    fn checking_again_finds_what_has_changed() {
        let mut show = Show::new(10);
        let first = show.add("1");
        show.add("2");
        let folder = show.folder("3", &["a.wav"]);
        let two = EntrySettings {
            tracks: vec![track("a.wav", 0), track("b.wav", 1)],
            ..EntrySettings::default()
        };
        show.sequence.insert(2, folder, two, false).expect("insert");
        show.add("4");
        std::fs::remove_dir_all(show.root.join("4")).expect("remove");
        show.load_all();
        show.start(first);
        show.engine.pause().expect("pause");
        show.device.run(1000);
        assert_eq!(show.ready(), [true, true, true, false]);

        std::fs::remove_dir_all(show.root.join("2")).expect("remove");
        show.folder("3", &["a.wav", "b.wav"]);
        show.folder("4", &["a.wav"]);
        show.sequence.check_again().expect("check");
        show.load_all();

        // The second is still in memory, so it can play.
        assert_eq!(show.ready(), [true; 4]);
        let entries = show.sequence.status().entries;
        assert!(entries.iter().all(|e| e.checked));
        assert!(entries[1].unreadable.is_some());
        assert_eq!(entries[2].absent_tracks, [""; 0]);
        assert_eq!(entries[2].song.as_ref().expect("loaded").stems.len(), 2);
        assert_eq!(show.current(), Some(first));
    }

    #[test]
    fn outputs_the_interface_does_not_have_are_grouped() {
        let show = Show::new(0);
        show.engine
            .set_life_tone(Some(LifeToneSettings {
                output: 1,
                level_db: -12.0,
            }))
            .expect("turn on");
        show.add("1");
        let far = EntrySettings {
            tracks: vec![
                track("a.wav", 900),
                track("b.wav", 1),
                track("c.wav", 900),
                track("gone.wav", 901),
            ],
            tempo: Some(tempo()),
            ..EntrySettings::default()
        };
        let folder = show.folder("2", &["a.wav", "b.wav", "c.wav"]);
        show.sequence.insert(1, folder, far, false).expect("insert");
        show.sequence.set_show_click(click(900)).expect("store");
        show.load_all();

        let entries = show.sequence.status().entries;
        assert_eq!(entries[0].missing_outputs, []);
        let missing = |output, reserved, tracks: &[&str], click| MissingOutput {
            output: OutputRoute::Mono(output),
            reserved,
            tracks: tracks.iter().map(|&name| name.into()).collect(),
            click,
        };
        assert_eq!(
            entries[1].missing_outputs,
            [
                missing(900, false, &["a.wav", "c.wav"], true),
                missing(1, true, &["b.wav"], false),
            ]
        );
    }

    #[test]
    fn memory_is_judged_for_each_song_and_for_two_in_a_row() {
        let mut show = Show::new(10);
        show.preloader.total = memory::with_reserve(6 * SONG_BYTES);
        let names = [
            "a.wav", "b.wav", "c.wav", "d.wav", "e.wav", "f.wav", "g.wav",
        ];
        let add = |name: &str, tracks: usize| {
            let settings = EntrySettings {
                tracks: names.iter().map(|name| track(name, 0)).collect(),
                ..EntrySettings::default()
            };
            let folder = show.folder(name, &names[..tracks]);
            let added = show.sequence.insert(usize::MAX, folder, settings, false);
            added.expect("insert")
        };
        let ids = [add("1", 1), add("2", 3), add("3", 4), add("4", 7)];
        show.free.store(3 * SONG_BYTES, Ordering::Relaxed);
        show.load_all();
        let fits = |show: &Show| {
            let entries = show.sequence.status().entries;
            let memory = entries.into_iter().map(|e| e.memory.expect("examined"));
            memory.map(|m| (m.fit, m.with_next)).collect::<Vec<_>>()
        };
        assert_eq!(fits(&show), [(None, None); 4]);
        let bytes = show.sequence.status().entries[1]
            .memory
            .as_ref()
            .map(|m| m.bytes);
        assert_eq!(bytes, Some(3 * SONG_BYTES));

        // What is loaded gives way to other songs, so it counts as free.
        let held: u64 = {
            let state = show.sequence.state();
            state.songs.iter().map(|(_, song)| song.bytes()).sum()
        };
        show.free.store(4 * SONG_BYTES - held, Ordering::Relaxed);
        show.preloader.measure_memory();
        let (yes, not_now, never) = (Some(Fit::Yes), Some(Fit::NotNow), Some(Fit::Never));
        let expected = [(yes, yes), (yes, never), (yes, None), (never, None)];
        assert_eq!(fits(&show), expected);
        let memory = show.sequence.status().memory.expect("measured");
        assert_eq!(memory.usable, 4 * SONG_BYTES);

        // Another order gives another answer.
        show.sequence.move_to(ids[0], 2).expect("move");
        let expected = [(yes, never), (yes, not_now), (yes, None), (never, None)];
        assert_eq!(fits(&show), expected);
    }
}
