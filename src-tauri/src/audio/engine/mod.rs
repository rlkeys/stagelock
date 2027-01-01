//! Playback engine: transport, master clock and audio output.
//!
//! Transport commands go straight to the callback through a lock-free queue. They do not go through
//! `audio-control`, which may be busy for seconds listing devices.

pub mod clock;
pub mod health;
pub mod life_tone;
pub mod master;
pub mod mixer;
pub mod output;
mod render;
pub mod timeline;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};

use rtrb::{Consumer, Producer, RingBuffer};
use serde::{Deserialize, Serialize};

use super::click::ClickTrack;
use super::click::sound::ClickSounds;
use super::click::tempo::BeatGrid;
use super::loader::Song;
use clock::{EngineClock, SongId, Transport, TransportState};
use health::{HealthStatus, OutputStats};
use life_tone::{LEVEL_DB, LifeTone, LifeToneFault, LifeToneSettings, ToneGenerator};
use master::{Master, OutputVolumes};
use mixer::{Deck, MAX_GAIN, MAX_SONG_GAIN, MixControls, OutputRoute, Silence, TrackSettings};
use output::{OpenOutput, OutputError};
pub use render::Renderer;
use render::{Command, Hold, Jump, Queues, Retired, Upcoming};
use timeline::{AtEnd, Kept, Repeat, Timeline, TimelineError};

use crate::message::{Explain, Message};

const COMMAND_QUEUE: usize = 64;
const RETIRED_QUEUE: usize = 8;
/// Minimum notice for a jump, so the order reaches the callback in time.
const JUMP_NOTICE_MS: u64 = 100;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum EngineError {
    #[error("no audio output is open")]
    NoOutput,
    #[error("no song is ready to play")]
    NoSong,
    #[error("the song was loaded at {song} Hz, but the output runs at {output} Hz; load it again")]
    SampleRate { song: u32, output: u32 },
    #[error("the song has {expected} tracks, but settings were given for {given}")]
    TrackCount { expected: usize, given: usize },
    #[error("track {} does not exist", .0 + 1)]
    NoTrack(usize),
    #[error("invalid volume on track {}", .0 + 1)]
    Gain(usize),
    #[error("the output chosen for track {} does not exist on this interface", .0 + 1)]
    Route(usize),
    #[error("invalid song volume")]
    SongGain,
    #[error("invalid output volume")]
    MasterGain,
    #[error("the output does not exist on this interface")]
    MasterRoute,
    #[error("the song has no click")]
    NoClick,
    #[error("the song has no tempo map")]
    NoTempoMap,
    #[error("invalid click volume")]
    ClickGain,
    #[error("the output chosen for the click does not exist on this interface")]
    ClickRoute,
    #[error("output {} is reserved for the life tone", .0 + 1)]
    ReservedOutput(u16),
    #[error("output {} is already in use; the life tone needs one of its own", .0 + 1)]
    OutputInUse(u16),
    #[error("the output chosen for the life tone does not exist on this interface")]
    ToneRoute,
    #[error("the life tone level must be between {} and {} dBFS", LEVEL_DB.start(), LEVEL_DB.end())]
    ToneLevel,
    #[error("the audio output is not responding")]
    NotResponding,
    #[error("the song has already changed")]
    SongChanged,
    #[error("the destination is outside the song")]
    OutOfSong,
    #[error("the jump point has already passed or is too close")]
    TooLate,
    #[error(transparent)]
    Timeline(#[from] TimelineError),
    #[error("stop playback before changing or closing the audio output")]
    Playing,
    #[error("close the panel of the driver first")]
    PanelOpen,
    #[error("stop the song and turn off the life tone before opening the panel of the driver")]
    PanelBlocked,
}

impl Explain for EngineError {
    fn explain(&self) -> Message {
        match self {
            Self::NoOutput => Message::new("engine.noOutput", self),
            Self::NoSong => Message::new("engine.noSong", self),
            Self::SampleRate { song, output } => Message::new("engine.sampleRate", self)
                .with("song", song)
                .with("output", output),
            Self::TrackCount { expected, given } => Message::new("engine.trackCount", self)
                .with("expected", expected)
                .with("given", given),
            Self::NoTrack(index) => Message::new("engine.noTrack", self).with("track", index + 1),
            Self::Gain(index) => Message::new("engine.gain", self).with("track", index + 1),
            Self::Route(index) => Message::new("engine.route", self).with("track", index + 1),
            Self::SongGain => Message::new("engine.songGain", self),
            Self::MasterGain => Message::new("engine.masterGain", self),
            Self::MasterRoute => Message::new("engine.masterRoute", self),
            Self::NoClick => Message::new("engine.noClick", self),
            Self::NoTempoMap => Message::new("engine.noTempoMap", self),
            Self::ClickGain => Message::new("engine.clickGain", self),
            Self::ClickRoute => Message::new("engine.clickRoute", self),
            Self::ReservedOutput(output) => {
                Message::new("engine.reservedOutput", self).with("output", output + 1)
            }
            Self::OutputInUse(output) => {
                Message::new("engine.outputInUse", self).with("output", output + 1)
            }
            Self::ToneRoute => Message::new("engine.toneRoute", self),
            Self::ToneLevel => Message::new("engine.toneLevel", self)
                .with("min", LEVEL_DB.start())
                .with("max", LEVEL_DB.end()),
            Self::NotResponding => Message::new("engine.notResponding", self),
            Self::SongChanged => Message::new("engine.songChanged", self),
            Self::OutOfSong => Message::new("engine.outOfSong", self),
            Self::TooLate => Message::new("engine.tooLate", self),
            Self::Timeline(error) => error.explain(),
            Self::Playing => Message::new("engine.playing", self),
            Self::PanelOpen => Message::new("engine.panelOpen", self),
            Self::PanelBlocked => Message::new("engine.panelBlocked", self),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransportStatus {
    pub state: TransportState,
    /// Identifies the song in commands. `None` without a prepared song.
    pub song: Option<SongId>,
    pub position_frames: u64,
    /// Master clock: frames delivered to the device.
    pub device_frames: u64,
    /// `None` without an open output.
    pub sample_rate: Option<u32>,
    /// Where the song starts, which is not zero if its start was cut. The position counts from the
    /// start of its files.
    pub start_frames: u64,
    /// Where the song ends. `None` without a prepared song.
    pub song_frames: Option<u64>,
    /// Silence left before the next song, in the `waiting` state.
    pub wait_frames: u64,
    /// What is left of the previous song, if it goes on underneath this one. Zero if not.
    pub ending_frames: u64,
    /// Inside a section that will repeat.
    pub repeating: bool,
    /// Its start and end, also while the jump that starts it waits.
    pub section: Option<(u64, u64)>,
    pub jump_scheduled: bool,
    /// Where the scheduled jump lands.
    pub jump_to: Option<u64>,
    /// Some tracks are silent while a section is held.
    pub silenced: bool,
    /// Master clock when the operator's last jump or repeat took effect.
    pub corrected_frames: Option<u64>,
}

/// What the screen follows many times per second.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveStatus {
    pub transport: TransportStatus,
    /// Peak at each physical output since the previous call, from 0 to 1. Empty without an open
    /// output.
    pub levels: Vec<f32>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackStatus {
    pub name: String,
    pub settings: TrackSettings,
    /// False if the chosen output does not exist on the open interface: the track stays silent.
    pub output_available: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MixerStatus {
    /// Empty without a prepared song.
    pub tracks: Vec<TrackStatus>,
    /// `None` if the song has no click.
    pub click: Option<ClickStatus>,
    /// Samples clipped at each physical output since the interface was opened.
    pub clipped_samples: Vec<u64>,
    /// Linear gain of each physical output, from 0 to 1.
    pub output_gains: Vec<f32>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClickStatus {
    pub settings: TrackSettings,
    /// As in `TrackStatus`.
    pub output_available: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LifeToneStatus {
    /// `None` if it is off.
    pub settings: Option<LifeToneSettings>,
    /// What silenced it, until it is rearmed.
    pub fault: Option<LifeToneFault>,
    /// Whether it is being sent to the interface.
    pub sounding: bool,
}

/// When a correction takes effect while the song is playing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RescueMoment {
    /// At the end of the current bar, whatever the moment of the press.
    Bar,
    /// On the next beat, which becomes beat 1. If it is too close, on the one after it.
    Beat,
}

/// Silences the tracks while the operator holds some bars.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct HoldSilence {
    /// Names of the tracks that go on sounding, such as the guide. The click of the show always does.
    pub keep: Vec<String>,
    /// The others come back over one bar, and not at once.
    pub fade: bool,
}

/// Engine state for the watchdog.
pub struct Probe {
    pub accepts_commands: bool,
    /// `None` without an open output.
    pub health: Option<HealthStatus>,
}

/// Engine control, shared by the UI commands and `audio-control`.
#[derive(Clone, Default)]
pub struct Engine(Arc<Shared>);

#[derive(Default)]
struct Shared {
    clock: Arc<EngineClock>,
    /// Never used by the callback. Serializes command senders, since the queue accepts a single
    /// producer.
    control: Mutex<Control>,
    life_tone: Arc<LifeTone>,
    volumes: Arc<OutputVolumes>,
}

/// Click of a song, for `Engine::setup`.
pub struct ClickSetup {
    pub grid: BeatGrid,
    pub sounds: Arc<ClickSounds>,
    pub settings: TrackSettings,
}

/// Song with its track settings and timeline, ready for the engine.
pub struct SongSetup {
    song: Arc<Song>,
    /// Shared with the callback.
    controls: Arc<MixControls>,
    timeline: Arc<Timeline>,
    click: Option<Arc<ClickTrack>>,
    /// Number given by whoever built the song, to recognize it later.
    tag: u32,
}

impl SongSetup {
    /// Takes effect even while the song is playing.
    pub fn set_at_end(&self, at_end: AtEnd) {
        self.timeline.set_at_end(at_end);
    }

    /// Whether the song's click, if any, uses these sounds.
    pub fn uses_sounds(&self, sounds: &Arc<ClickSounds>) -> bool {
        let mut click = self.click.iter();
        click.all(|click| Arc::ptr_eq(&click.sounds, sounds))
    }

    fn uses_output(&self, output: u16) -> bool {
        let click = self.click.iter().flat_map(|click| click.controls.iter());
        let mut tracks = self.controls.iter().chain(click);
        tracks.any(|track| track.output.covers(output))
    }

    /// What plays of the song.
    pub fn kept(&self) -> Kept {
        self.timeline.kept(self.song.frames() as u64)
    }

    pub fn stem_index(&self, name: &str) -> Option<usize> {
        self.song.stems.iter().position(|stem| stem.name == name)
    }

    /// `bar` is the length of the last bar being held.
    fn silence(&self, wanted: &HoldSilence, bar: u64) -> Silence {
        let kept = wanted.keep.iter().filter_map(|name| self.stem_index(name));
        Silence {
            keep: kept.fold(0, |keep, index| keep | 1 << index),
            rise: if wanted.fade {
                u32::try_from(bar).unwrap_or(u32::MAX)
            } else {
                0
            },
        }
    }
}

#[derive(Clone)]
struct Item {
    id: SongId,
    setup: Arc<SongSetup>,
}

impl Item {
    fn deck(&self) -> Deck {
        Deck::new(
            self.id,
            Arc::clone(&self.setup.song),
            Arc::clone(&self.setup.controls),
            Arc::clone(&self.setup.timeline),
            self.setup.click.clone(),
        )
    }
}

/// List of upcoming songs that the callback may still use.
struct SentList {
    serial: u64,
    items: Vec<Item>,
}

struct Control {
    output: Option<Link>,
    retired: Option<Consumer<Retired>>,
    /// Returned by the callback, to be freed without holding the lock.
    unused: Vec<Retired>,
    current: Option<Item>,
    /// Goes on underneath the current one until its end.
    ending: Option<Item>,
    queue: Vec<Item>,
    /// There are songs after the queue that are not ready yet.
    more_pending: bool,
    /// The callback has not received the current queue yet.
    queue_changed: bool,
    /// From oldest to newest.
    sent: Vec<SentList>,
    last_serial: u64,
    next_id: SongId,
    life_tone: Option<LifeToneSettings>,
    /// A change in the panel of the driver may stop the sound: nothing plays while it is open.
    panel_open: bool,
    outputs_opened: u64,
    /// Last jump sent to the callback, which only tells whether it is still waiting.
    last_jump: Option<(SongId, Jump)>,
    /// Where the current song will be, until the callback receives it.
    cued_at: u64,
}

impl Default for Control {
    fn default() -> Self {
        Self {
            output: None,
            retired: None,
            unused: Vec::new(),
            current: None,
            ending: None,
            queue: Vec::new(),
            more_pending: false,
            queue_changed: false,
            sent: Vec::new(),
            last_serial: 0,
            next_id: SongId::FIRST,
            life_tone: None,
            panel_open: false,
            outputs_opened: 0,
            last_jump: None,
            cued_at: 0,
        }
    }
}

impl Control {
    fn schedule(&mut self, song: SongId, jump: Jump) -> Result<(), EngineError> {
        let output = self.output.as_mut().ok_or(EngineError::NoOutput)?;
        output.send(Command::ScheduleJump { song, jump })?;
        self.last_jump = Some((song, jump));
        Ok(())
    }

    fn plays_at(&self, sample_rate: u32) -> bool {
        let song = self.current.as_ref().map(|item| &item.setup.song);
        song.is_some_and(|song| song.sample_rate == sample_rate)
    }

    fn item(&mut self, setup: &Arc<SongSetup>) -> Item {
        let id = self.next_id;
        self.next_id = id.next();
        Item {
            id,
            setup: Arc::clone(setup),
        }
    }

    /// Catches up with songs the callback changed by itself. Returns the transport state it relied
    /// on.
    fn sync(&mut self, clock: &EngineClock) -> Transport {
        // Read before the queue: a list replaced before this read has already been returned.
        let now = clock.now();
        let playing = now.song;
        self.follow_ending(clock.ending().map(|(song, _)| song));
        if let Some(retired) = &mut self.retired {
            while let Ok(unused) = retired.pop() {
                if let Retired::Upcoming(list) = &unused {
                    self.sent.retain(|sent| sent.serial != list.serial);
                }
                self.unused.push(unused);
            }
        }
        if playing != self.current.as_ref().map(|item| item.id) {
            // The oldest list is the one in use; the others have not been read yet.
            let found = self.sent.iter().find_map(|list| {
                let index = list
                    .items
                    .iter()
                    .position(|item| Some(item.id) == playing)?;
                list.items.get(..=index)
            });
            // Without it, the callback has not received the last change yet.
            if let Some(played) = found {
                self.current = played.last().cloned();
                self.queue
                    .retain(|item| played.iter().all(|played| played.id != item.id));
                // Replacing the list also frees the memory of the songs it has already played.
                self.queue_changed = true;
            }
        }
        if self.queue_changed {
            self.send_queue();
        }
        now
    }

    /// Before the lists are forgotten and the current song changes: it is in one or the other.
    fn follow_ending(&mut self, ending: Option<SongId>) {
        if self.ending.as_ref().map(|item| item.id) != ending {
            let sent = self.sent.iter().flat_map(|list| &list.items);
            let mut known = self.current.iter().chain(sent);
            self.ending = known.find(|item| Some(item.id) == ending).cloned();
        }
    }

    fn upcoming(&mut self) -> Option<Box<Upcoming>> {
        let after = self.current.as_ref()?.id;
        self.last_serial += 1;
        let decks = self.queue.iter().map(Item::deck).collect();
        let list = Upcoming::new(self.last_serial, after, decks, self.more_pending);
        Some(Box::new(list))
    }

    /// If the command queue is full, tries again on the next call.
    fn send_queue(&mut self) {
        if self.output.is_none() {
            return;
        }
        let Some(upcoming) = self.upcoming() else {
            return;
        };
        let sent = self
            .output
            .as_mut()
            .map(|o| o.send(Command::Queue(upcoming)));
        if sent == Some(Ok(())) {
            self.remember_sent();
        }
    }

    fn remember_sent(&mut self) {
        self.queue_changed = false;
        self.sent.push(SentList {
            serial: self.last_serial,
            items: self.queue.clone(),
        });
    }

    /// `missing` is the error if the output does not exist on the open interface.
    fn check_route(&self, route: OutputRoute, missing: EngineError) -> Result<(), EngineError> {
        let output = self.output.as_ref().ok_or(EngineError::NoOutput)?;
        if !route.is_valid() || !route.exists_on(output.stats.clips.channels()) {
            return Err(missing);
        }
        match self.life_tone {
            Some(tone) if route.covers(tone.output) => {
                Err(EngineError::ReservedOutput(tone.output))
            }
            _ => Ok(()),
        }
    }

    /// The output and the current song, if it is this one.
    fn output_for(&mut self, song: SongId) -> Result<(&mut Link, &Item), EngineError> {
        let output = self.output.as_mut().ok_or(EngineError::NoOutput)?;
        let item = self.current.as_ref().ok_or(EngineError::NoSong)?;
        if item.id != song {
            return Err(EngineError::SongChanged);
        }
        Ok((output, item))
    }
}

struct Link {
    commands: Producer<Command>,
    sample_rate: u32,
    stats: Arc<OutputStats>,
}

impl Link {
    fn check_rate(&self, song: &Song) -> Result<(), EngineError> {
        if song.sample_rate == self.sample_rate {
            return Ok(());
        }
        Err(EngineError::SampleRate {
            song: song.sample_rate,
            output: self.sample_rate,
        })
    }

    fn send(&mut self, command: Command) -> Result<(), EngineError> {
        self.commands
            .push(command)
            .map_err(|_| EngineError::NotResponding)
    }
}

impl Engine {
    fn control(&self) -> MutexGuard<'_, Control> {
        self.synced().0
    }

    fn synced(&self) -> (MutexGuard<'_, Control>, Transport) {
        let control = self.0.control.lock();
        let mut control = control.unwrap_or_else(PoisonError::into_inner);
        let now = control.sync(&self.0.clock);
        (control, now)
    }

    /// Frees what the callback returned and sends pending queue changes. Call periodically, outside
    /// the callback.
    pub fn collect_unused(&self) {
        let unused = std::mem::take(&mut self.control().unused);
        // Freeing gigabytes may take a while: the lock has already been released.
        drop(unused);
    }

    /// Opens the device and starts sending commands to it. The previous output must already be
    /// closed. Only `audio-control` keeps the result; close it with `close_output`.
    pub fn open_output(
        &self,
        sample_rate: u32,
        open: impl FnOnce(Renderer) -> Result<OpenOutput, OutputError>,
    ) -> Result<OpenOutput, OutputError> {
        let (renderer, commands) = self.prepare(sample_rate);
        let device = open(renderer)?;
        self.connect(commands, sample_rate, Arc::clone(&device.stats));
        Ok(device)
    }

    /// Closes the device. Use `disconnect` first.
    pub fn close_output(&self, output: OpenOutput) {
        drop(output);
        self.rewind();
        self.collect_unused();
    }

    /// Closes a device that failed. The song that was playing stays paused where it stopped.
    pub fn close_lost_output(&self, output: OpenOutput) {
        drop(output);
        let now = self.0.clock.now();
        // Only the current song can go on in the next output.
        self.0.clock.set_ending(None);
        if now.state.is_running() {
            self.0.clock.set_transport(Transport {
                state: TransportState::Paused,
                ..now
            });
        }
        self.collect_unused();
    }

    /// Goes back to the beginning without the callback, which updates the transport while an output
    /// is open.
    pub fn rewind(&self) {
        let control = self.control();
        self.rewind_to(control.current.as_ref());
    }

    fn rewind_to(&self, current: Option<&Item>) {
        self.0.clock.set_ending(None);
        self.0.clock.set_transport(Transport {
            state: TransportState::Stopped,
            song: current.map(|item| item.id),
            position: current.map_or(0, |item| item.setup.kept().start),
        });
    }

    /// Creates the processing for a new output, with the current song and queue if they suit the
    /// rate. The position left by a failed output is kept.
    fn prepare(&self, sample_rate: u32) -> (Renderer, Producer<Command>) {
        let (commands, command_receiver) = RingBuffer::new(COMMAND_QUEUE);
        let (retired_sender, retired) = RingBuffer::new(RETIRED_QUEUE);
        let mut control = self.control();
        // `control` has already collected everything from the previous output.
        control.retired = Some(retired);
        control.sent.clear();
        // The song is unusable at another rate, but it is only discarded if the output really
        // opens.
        let usable = control.plays_at(sample_rate);
        let upcoming = if usable { control.upcoming() } else { None };
        if upcoming.is_some() {
            control.remember_sent();
        }
        let renderer = Renderer::new(
            Queues {
                commands: command_receiver,
                retired: retired_sender,
            },
            Arc::clone(&self.0.clock),
            control
                .current
                .as_ref()
                .filter(|_| usable)
                .map(|item| Box::new(item.deck())),
            upcoming,
            Master::new(Arc::clone(&self.0.volumes), sample_rate),
            ToneGenerator::new(Arc::clone(&self.0.life_tone), sample_rate),
            sample_rate,
        );
        (renderer, commands)
    }

    fn connect(&self, commands: Producer<Command>, sample_rate: u32, stats: Arc<OutputStats>) {
        let mut control = self.control();
        if !control.plays_at(sample_rate) {
            control.current = None;
            control.queue.clear();
            control.more_pending = false;
            control.queue_changed = false;
        }
        control.outputs_opened += 1;
        control.output = Some(Link {
            commands,
            sample_rate,
            stats,
        });
    }

    /// Stops sending commands to an output that failed, before `close_lost_output`.
    pub fn release_output(&self) {
        self.0.life_tone.trip(LifeToneFault::OutputLost);
        self.control().output = None;
    }

    /// Stops sending commands, before closing the output. Refused during playback, unless the app
    /// is exiting (`force`).
    pub fn disconnect(&self, force: bool) -> Result<(), EngineError> {
        let mut control = self.control();
        if !force && self.0.clock.now().state.is_running() {
            return Err(EngineError::Playing);
        }
        control.output = None;
        Ok(())
    }

    /// Before opening the panel of the driver. Nothing plays until `panel_closed`.
    pub fn block_for_panel(&self) -> Result<(), EngineError> {
        let (mut control, now) = self.synced();
        if control.output.is_none() {
            return Err(EngineError::NoOutput);
        }
        if now.state.is_running() || control.life_tone.is_some() {
            return Err(EngineError::PanelBlocked);
        }
        control.panel_open = true;
        Ok(())
    }

    pub fn panel_closed(&self) {
        self.control().panel_open = false;
    }

    /// Gathers a song and its settings for `cue` and `set_queue`.
    ///
    /// Requires settings for every track: the guide and the click never go to a default output.
    pub fn setup(
        &self,
        song: Arc<Song>,
        tracks: &[TrackSettings],
        timeline: Timeline,
        click: Option<ClickSetup>,
        tag: u32,
    ) -> Result<Arc<SongSetup>, EngineError> {
        let control = self.control();
        let output = control.output.as_ref().ok_or(EngineError::NoOutput)?;
        output.check_rate(&song)?;
        if tracks.len() != song.stems.len() {
            return Err(EngineError::TrackCount {
                expected: song.stems.len(),
                given: tracks.len(),
            });
        }
        for (index, track) in tracks.iter().enumerate() {
            check_gain(index, track)?;
            control.check_route(track.output, EngineError::Route(index))?;
        }
        if let Some(click) = &click {
            check_click_gain(&click.settings)?;
            // Muted, it only gives the tempo, and may not have an output yet.
            if !click.settings.muted {
                control.check_route(click.settings.output, EngineError::ClickRoute)?;
            }
        }
        let click = click.map(|click| {
            let ClickSetup {
                grid,
                sounds,
                settings,
            } = click;
            Arc::new(ClickTrack::new(grid, sounds, settings, song.sample_rate))
        });
        Ok(Arc::new(SongSetup {
            song,
            controls: Arc::new(MixControls::new(tracks)),
            timeline: Arc::new(timeline),
            click,
            tag,
        }))
    }

    /// Puts the song in the engine, stopped at the beginning, and empties the queue. If another one
    /// is playing, it fades out.
    pub fn cue(&self, setup: &Arc<SongSetup>) -> Result<SongId, EngineError> {
        let mut control = self.control();
        let item = control.item(setup);
        let output = control.output.as_mut().ok_or(EngineError::NoOutput)?;
        output.check_rate(&setup.song)?;
        output.send(Command::Cue(Box::new(item.deck())))?;
        let id = item.id;
        control.current = Some(item);
        control.cued_at = setup.kept().start;
        control.queue.clear();
        control.more_pending = false;
        control.queue_changed = false;
        control.sent.clear();
        Ok(id)
    }

    /// Takes the song and the queue out of the engine. Refused while playing.
    pub fn unload(&self) -> Result<(), EngineError> {
        let (mut control, now) = self.synced();
        if now.state.is_running() {
            return Err(EngineError::Playing);
        }
        match &mut control.output {
            Some(output) => output.send(Command::Unload)?,
            // There is no callback to update the transport.
            None => self.rewind_to(None),
        }
        control.current = None;
        control.cued_at = 0;
        control.queue.clear();
        control.more_pending = false;
        control.queue_changed = false;
        control.sent.clear();
        Ok(())
    }

    /// Sets the songs that come after the current one, without affecting it. `more_pending` tells
    /// that others follow them but are not loaded yet.
    ///
    /// Fails if the current song is no longer `after`: whoever built the list must rebuild it.
    pub fn set_queue(
        &self,
        after: SongId,
        setups: &[Arc<SongSetup>],
        more_pending: bool,
    ) -> Result<(), EngineError> {
        let mut control = self.control();
        let (output, _) = control.output_for(after)?;
        for setup in setups {
            output.check_rate(&setup.song)?;
        }
        let queued = control.queue.iter().map(|item| &item.setup);
        if control.more_pending == more_pending
            && queued.len() == setups.len()
            && queued.zip(setups).all(|(a, b)| Arc::ptr_eq(a, b))
        {
            return Ok(());
        }
        // Songs already in the queue keep their number, for the UI and for `sync`.
        let mut known = std::mem::take(&mut control.queue);
        for setup in setups {
            let index = known
                .iter()
                .position(|item| Arc::ptr_eq(&item.setup, setup));
            let item = match index {
                Some(index) => known.swap_remove(index),
                None => control.item(setup),
            };
            control.queue.push(item);
        }
        control.more_pending = more_pending;
        control.queue_changed = true;
        control.send_queue();
        Ok(())
    }

    /// Changes the settings of a track, in any transport state. If the song is not the current one,
    /// they apply when it plays.
    pub fn set_track(
        &self,
        setup: &SongSetup,
        index: usize,
        settings: TrackSettings,
    ) -> Result<(), EngineError> {
        let current = setup.controls.get(index);
        let current = current.ok_or(EngineError::NoTrack(index))?;
        check_gain(index, &settings)?;
        let control = self.control();
        // After changing interfaces, the current output may not exist; the volume can still change.
        if settings.output != current.output {
            control.check_route(settings.output, EngineError::Route(index))?;
        }
        setup.controls.set(index, settings);
        Ok(())
    }

    /// Changes the volume of all the tracks of a song together, like `set_track`. The click keeps
    /// its own.
    pub fn set_song_gain(&self, setup: &SongSetup, gain: f32) -> Result<(), EngineError> {
        // NaN is out of range too.
        if !(0.0..=MAX_SONG_GAIN).contains(&gain) {
            return Err(EngineError::SongGain);
        }
        setup.controls.set_song_gain(gain);
        Ok(())
    }

    /// Changes the click settings of a song, like `set_track`. A muted click may have any output.
    pub fn set_click(&self, setup: &SongSetup, settings: TrackSettings) -> Result<(), EngineError> {
        let click = setup.click.as_ref().ok_or(EngineError::NoClick)?;
        let current = click.controls.get(0).ok_or(EngineError::NoClick)?;
        check_click_gain(&settings)?;
        let control = self.control();
        // While muted, its output was not checked.
        if !settings.muted && (current.muted || settings.output != current.output) {
            control.check_route(settings.output, EngineError::ClickRoute)?;
        }
        click.controls.set(0, settings);
        Ok(())
    }

    /// Volume of consecutive physical outputs, from `first` on, after the mix. The two sides of a
    /// pair change together.
    pub fn set_output_volumes(&self, first: u16, gains: &[f32]) -> Result<(), EngineError> {
        if !gains.iter().all(|gain| (0.0..=1.0).contains(gain)) {
            return Err(EngineError::MasterGain);
        }
        let control = self.control();
        let link = control.output.as_ref().ok_or(EngineError::NoOutput)?;
        let first = usize::from(first);
        if first + gains.len() > link.stats.clips.channels() {
            return Err(EngineError::MasterRoute);
        }
        self.0.volumes.set(first, gains);
        Ok(())
    }

    /// Turns the life tone on, adjusts it or turns it off (`None`). Its output cannot have another
    /// use.
    pub fn set_life_tone(&self, settings: Option<LifeToneSettings>) -> Result<(), EngineError> {
        let mut control = self.control();
        if let Some(LifeToneSettings { output, level_db }) = settings {
            if control.panel_open {
                return Err(EngineError::PanelOpen);
            }
            let link = control.output.as_ref().ok_or(EngineError::NoOutput)?;
            if usize::from(output) >= link.stats.clips.channels() {
                return Err(EngineError::ToneRoute);
            }
            if !LEVEL_DB.contains(&level_db) {
                return Err(EngineError::ToneLevel);
            }
            let playing = control.current.iter().chain(&control.ending);
            let mut items = playing.chain(&control.queue);
            if items.any(|item| item.setup.uses_output(output)) {
                return Err(EngineError::OutputInUse(output));
            }
        }
        control.life_tone = settings;
        self.0.life_tone.set(settings);
        Ok(())
    }

    /// Resumes the tone after a fault. If the fault persists, it is silenced again.
    ///
    /// Refused without an open output: the tone would come back by itself when the interface
    /// reconnected.
    pub fn rearm_life_tone(&self) -> Result<(), EngineError> {
        let control = self.control();
        if control.output.is_none() {
            return Err(EngineError::NoOutput);
        }
        self.0.life_tone.rearm();
        Ok(())
    }

    pub fn life_tone_status(&self) -> LifeToneStatus {
        let control = self.control();
        let fault = self.0.life_tone.fault();
        let channels = control.output.as_ref().map(|o| o.stats.clips.channels());
        let available = control
            .life_tone
            .zip(channels)
            .is_some_and(|(tone, channels)| usize::from(tone.output) < channels);
        LifeToneStatus {
            settings: control.life_tone,
            fault,
            sounding: available && fault.is_none(),
        }
    }

    pub fn life_tone(&self) -> &LifeTone {
        &self.0.life_tone
    }

    /// Checks without waiting. `None` if the engine is busy.
    pub fn probe(&self) -> Option<Probe> {
        let control = match self.0.control.try_lock() {
            Ok(control) => control,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        let output = control.output.as_ref();
        Some(Probe {
            accepts_commands: output.is_none_or(|output| output.commands.slots() > 0),
            health: output.map(|output| output.stats.health.status()),
        })
    }

    pub fn mixer_status(&self) -> MixerStatus {
        let control = self.control();
        let clips = control.output.as_ref().map(|output| &output.stats.clips);
        let channels = clips.map_or(0, |clips| clips.channels());
        let tracks = control.current.iter().flat_map(|item| {
            let setup = &item.setup;
            let stems = setup.song.stems.iter().zip(setup.controls.iter());
            stems.map(|(stem, settings)| TrackStatus {
                name: stem.name.clone(),
                settings,
                output_available: settings.output.exists_on(channels),
            })
        });
        MixerStatus {
            tracks: tracks.collect(),
            click: control.current.as_ref().and_then(|item| {
                let settings = item.setup.click.as_ref()?.controls.get(0)?;
                Some(ClickStatus {
                    settings,
                    output_available: settings.output.exists_on(channels),
                })
            }),
            clipped_samples: clips.map(|clips| clips.totals()).unwrap_or_default(),
            output_gains: self.0.volumes.iter().take(channels).collect(),
        }
    }

    /// `None` without an open output.
    pub fn sample_rate(&self) -> Option<u32> {
        let control = self.control();
        control.output.as_ref().map(|output| output.sample_rate)
    }

    /// Channels of the interface. `None` without an open output.
    pub fn output_channels(&self) -> Option<usize> {
        let control = self.control();
        let output = control.output.as_ref()?;
        Some(output.stats.clips.channels())
    }

    /// Changes each time an output opens.
    pub fn outputs_opened(&self) -> u64 {
        self.control().outputs_opened
    }

    /// Current song and the number it was given in `setup`.
    pub fn current(&self) -> Option<(SongId, u32)> {
        let control = self.control();
        let item = control.current.as_ref()?;
        Some((item.id, item.setup.tag))
    }

    /// Number given in `setup` to the song that goes on underneath the current one, if any.
    pub fn ending(&self) -> Option<u32> {
        self.control().ending.as_ref().map(|item| item.setup.tag)
    }

    /// `None` without an open output.
    pub fn output_health(&self) -> Option<HealthStatus> {
        let control = self.control();
        let output = control.output.as_ref()?;
        Some(output.stats.health.status())
    }

    pub fn play(&self) -> Result<(), EngineError> {
        // Checked under the same lock that sends the command: the panel cannot open in between.
        self.send_if(Command::Play, |control| {
            if control.panel_open {
                Err(EngineError::PanelOpen)
            } else {
                Ok(())
            }
        })
    }

    pub fn pause(&self) -> Result<(), EngineError> {
        self.send_with_song(Command::Pause)
    }

    pub fn stop(&self) -> Result<(), EngineError> {
        self.send_with_song(Command::Stop)
    }

    /// Positions outside the song count as its start or its end.
    pub fn seek(&self, song: SongId, frame: u64) -> Result<(), EngineError> {
        let mut control = self.control();
        let (output, item) = control.output_for(song)?;
        let Kept { start, end } = item.setup.kept();
        let frame = frame.min(end).max(start);
        output.send(Command::Seek { song, frame })?;
        control.cued_at = frame;
        Ok(())
    }

    /// On reaching `at`, continues from `to` without losing the beat. Replaces any jump scheduled
    /// before.
    pub fn schedule_jump(&self, song: SongId, at: u64, to: u64) -> Result<(), EngineError> {
        let (mut control, now) = self.synced();
        let (output, item) = control.output_for(song)?;
        let Kept { start, end } = item.setup.kept();
        if at > end || !(start..end).contains(&to) {
            return Err(EngineError::OutOfSong);
        }
        check_notice(now, song, at, output.sample_rate)?;
        let hold = None;
        let jump = Jump { at, to, hold };
        control.schedule(song, jump)
    }

    /// Moves `bars` bars forward (or back, if negative).
    ///
    /// At the end of the bar, going back 1 repeats the bar being played and going forward 1 skips
    /// the next one. On the beat, they count from the beat of the jump: to the last beat 1 before it,
    /// or to the first one after it.
    pub fn jump_bars(
        &self,
        song: SongId,
        bars: i32,
        moment: RescueMoment,
    ) -> Result<(), EngineError> {
        if moment == RescueMoment::Bar {
            return self.jump_at_bar(song, |grid, next| {
                let target = next.saturating_add_signed(bars as isize);
                grid.bar_start(target).ok_or(EngineError::OutOfSong)
            });
        }
        let count = bars.unsigned_abs().max(1) as usize;
        self.jump_on_beat(song, |grid, beat, _| {
            let downbeat = if bars < 0 {
                grid.bar_before(beat, count)
            } else {
                grid.bar_after(beat, count)
            };
            Ok((downbeat.ok_or(EngineError::OutOfSong)?, None))
        })
    }

    /// Goes to the start of the bar containing `frame`.
    pub fn jump_to_bar_of(
        &self,
        song: SongId,
        frame: u64,
        moment: RescueMoment,
    ) -> Result<(), EngineError> {
        let bar = |grid: &BeatGrid| grid.bar_of(frame).ok_or(EngineError::OutOfSong);
        if moment == RescueMoment::Bar {
            return self.jump_at_bar(song, |grid, _| bar(grid));
        }
        self.jump_on_beat(song, |grid, _, _| Ok((bar(grid)?, None)))
    }

    /// Schedules a jump for the next beat. `target` receives that beat and the repeating section
    /// containing the position, and gives the destination and the section to hold from there on.
    fn jump_on_beat(
        &self,
        song: SongId,
        target: impl FnOnce(
            &BeatGrid,
            u64,
            Option<(u64, u64)>,
        ) -> Result<(u64, Option<Hold>), EngineError>,
    ) -> Result<(), EngineError> {
        let (mut control, now) = self.synced();
        let (output, item) = control.output_for(song)?;
        let click = item.setup.click.as_ref().ok_or(EngineError::NoTempoMap)?;
        let frames = item.setup.kept().end;
        let repeating = self.0.clock.repeating().filter(|_| now.song == Some(song));
        let earliest = notice_limit(now, song, output.sample_rate);
        let at = next_beat(&click.grid, earliest, repeating).ok_or(EngineError::TooLate)?;
        let (to, hold) = target(&click.grid, at, repeating)?;
        if to >= frames {
            return Err(EngineError::OutOfSong);
        }
        if let Some(hold) = &hold {
            check_hold(hold, frames, output.sample_rate)?;
        }
        let jump = Jump { at, to, hold };
        control.schedule(song, jump)
    }

    /// Schedules a jump for the end of the current bar. `target` receives the bar that would start
    /// there.
    fn jump_at_bar(
        &self,
        song: SongId,
        target: impl FnOnce(&BeatGrid, usize) -> Result<u64, EngineError>,
    ) -> Result<(), EngineError> {
        let (mut control, now) = self.synced();
        let (output, item) = control.output_for(song)?;
        let click = item.setup.click.as_ref().ok_or(EngineError::NoTempoMap)?;
        let (next, at) = self.next_bar(&click.grid, now, song, output.sample_rate)?;
        let to = target(&click.grid, next)?;
        if to >= item.setup.kept().end {
            return Err(EngineError::OutOfSong);
        }
        let hold = None;
        let jump = Jump { at, to, hold };
        control.schedule(song, jump)
    }

    /// Repeats the last `bars` bars, including the current one, until `release_repeat`.
    ///
    /// On the beat, the current bar starts again there. With `silence`, the tracks go silent when
    /// the song first goes back.
    pub fn hold_bars(
        &self,
        song: SongId,
        bars: u32,
        moment: RescueMoment,
        silence: Option<&HoldSilence>,
    ) -> Result<(), EngineError> {
        if moment != RescueMoment::Bar {
            let setup = Arc::clone(&self.control().output_for(song)?.1.setup);
            return self.jump_on_beat(song, |grid, beat, repeating| {
                let bar = |bar| grid.bar_start(bar).ok_or(EngineError::OutOfSong);
                // The end of a loop is also its start, which is the section being held.
                let beat = match repeating {
                    Some((start, end)) if beat == end => start,
                    _ => beat,
                };
                let current = grid.bar_at(beat).ok_or(EngineError::OutOfSong)?;
                let (landing, end) = (bar(current)?, bar(current + 1)?);
                let hold = Hold {
                    start: bar((current + 1).saturating_sub(bars.max(1) as usize))?,
                    end,
                    silence: silence.map(|wanted| setup.silence(wanted, end - landing)),
                };
                Ok((landing, Some(hold)))
            });
        }
        let (mut control, now) = self.synced();
        let (output, item) = control.output_for(song)?;
        let click = item.setup.click.as_ref().ok_or(EngineError::NoTempoMap)?;
        let (next, _) = self.next_bar(&click.grid, now, song, output.sample_rate)?;
        // Before the first beat there is no current bar yet: holds the first one.
        let next = next.max(1);
        let first = next.saturating_sub(bars.max(1) as usize);
        let bar = |bar| click.grid.bar_start(bar).ok_or(EngineError::OutOfSong);
        let (start, end) = (bar(first)?, bar(next)?);
        let last = end - bar(next - 1)?;
        let silence = silence.map(|wanted| item.setup.silence(wanted, last));
        let hold = Hold {
            start,
            end,
            silence,
        };
        let frames = item.setup.kept().end;
        check_hold(&hold, frames, output.sample_rate)?;
        output.send(Command::Hold { song, hold })
    }

    /// End of the current bar and the number of the bar that starts there. If it is too close, the
    /// next one is used. In a repeating section, it is one of the section's own bars: on this pass
    /// if there is time, otherwise on the next.
    fn next_bar(
        &self,
        grid: &BeatGrid,
        now: Transport,
        song: SongId,
        sample_rate: u32,
    ) -> Result<(usize, u64), EngineError> {
        let after = |frame| {
            let bar = grid.next_bar(frame)?;
            Some((bar, grid.bar_start(bar)?))
        };
        let next = after(notice_limit(now, song, sample_rate));
        let repeating = self.0.clock.repeating().filter(|_| now.song == Some(song));
        if let Some((start, end)) = repeating
            && next.is_none_or(|(_, at)| at > end)
            && let Some(inside) = after(start).filter(|(_, at)| *at <= end)
        {
            return Ok(inside);
        }
        next.ok_or(EngineError::TooLate)
    }

    pub fn cancel_jump(&self) -> Result<(), EngineError> {
        self.send_with_song(Command::CancelJump)
    }

    /// Repeats the section until `release_repeat`, without changing the song's timeline.
    pub fn hold(&self, song: SongId, start: u64, end: u64) -> Result<(), EngineError> {
        let (mut control, now) = self.synced();
        let (output, item) = control.output_for(song)?;
        let silence = None;
        let hold = Hold {
            start,
            end,
            silence,
        };
        let frames = item.setup.kept().end;
        if start < item.setup.kept().start {
            return Err(EngineError::OutOfSong);
        }
        check_hold(&hold, frames, output.sample_rate)?;
        check_notice(now, song, end, output.sample_rate)?;
        output.send(Command::Hold { song, hold })
    }

    /// Leaves the repeated section at the end of the current pass.
    pub fn release_repeat(&self) -> Result<(), EngineError> {
        self.send_with_song(Command::ReleaseRepeat)
    }

    fn send_with_song(&self, command: Command) -> Result<(), EngineError> {
        self.send_if(command, |_| Ok(()))
    }

    fn send_if(
        &self,
        command: Command,
        check: impl FnOnce(&Control) -> Result<(), EngineError>,
    ) -> Result<(), EngineError> {
        let mut control = self.control();
        check(&control)?;
        let has_song = control.current.is_some();
        let output = control.output.as_mut().ok_or(EngineError::NoOutput)?;
        if !has_song {
            return Err(EngineError::NoSong);
        }
        output.send(command)
    }

    pub fn status(&self) -> TransportStatus {
        let (control, now) = self.synced();
        let song = control.current.as_ref().map(|item| item.id);
        let kept = control.current.as_ref().map(|item| item.setup.kept());
        // A change requested just now has not reached the callback yet.
        let now = Some(now).filter(|now| now.song == song);
        let activity = now.map(|_| self.0.clock.activity()).unwrap_or_default();
        let jump = control
            .last_jump
            .filter(|(target, _)| activity.jump_scheduled && Some(*target) == song)
            .map(|(_, jump)| jump);
        let hold = jump.and_then(|jump| jump.hold);
        let section = self.0.clock.repeating();
        let section = section.or(hold.map(|hold| (hold.start, hold.end)));
        TransportStatus {
            state: now.map_or(TransportState::Stopped, |now| now.state),
            song,
            position_frames: now.map_or(control.cued_at, |now| now.position),
            device_frames: self.0.clock.device_frames(),
            sample_rate: control.output.as_ref().map(|output| output.sample_rate),
            start_frames: kept.map_or(0, |kept| kept.start),
            song_frames: kept.map(|kept| kept.end),
            wait_frames: activity.wait,
            ending_frames: self.0.clock.ending().map_or(0, |(_, left)| left),
            repeating: activity.repeating,
            section: section.filter(|_| activity.repeating),
            jump_scheduled: activity.jump_scheduled,
            jump_to: jump.map(|jump| jump.to),
            silenced: activity.silenced,
            corrected_frames: self.0.clock.corrected(),
        }
    }

    /// Clears the level meters: only the main screen may call it.
    pub fn live_status(&self) -> LiveStatus {
        let transport = self.status();
        let control = self.control();
        let output = control.output.as_ref();
        LiveStatus {
            transport,
            levels: output.map(|o| o.stats.levels.take()).unwrap_or_default(),
        }
    }

    /// Master clock.
    pub fn device_frames(&self) -> u64 {
        self.0.clock.device_frames()
    }
}

/// First beat after `earliest`. Past the end of a repeating section, it is one of the section's own
/// beats, on the next pass.
fn next_beat(grid: &BeatGrid, earliest: u64, repeating: Option<(u64, u64)>) -> Option<u64> {
    let after = |frame| grid.beats_from(frame + 1).next();
    let Some((start, end)) = repeating else {
        return after(earliest);
    };
    let place = if earliest < end {
        earliest
    } else {
        start + (earliest - end) % (end - start)
    };
    after(place).filter(|&beat| beat <= end).or(Some(end))
}

/// Frame after which there is still time to schedule something.
fn notice_limit(now: Transport, song: SongId, sample_rate: u32) -> u64 {
    let position = if now.song == Some(song) {
        now.position
    } else {
        0
    };
    let notice = if now.state == TransportState::Playing {
        u64::from(sample_rate) * JUMP_NOTICE_MS / 1000
    } else {
        0
    };
    position + notice
}

fn check_notice(
    now: Transport,
    song: SongId,
    at: u64,
    sample_rate: u32,
) -> Result<(), EngineError> {
    if at > notice_limit(now, song, sample_rate) {
        Ok(())
    } else {
        Err(EngineError::TooLate)
    }
}

fn check_hold(hold: &Hold, song_frames: u64, sample_rate: u32) -> Result<(), TimelineError> {
    let repeat = Repeat {
        start: hold.start,
        end: hold.end,
        passes: None,
    };
    timeline::check_repeat(&repeat, song_frames, sample_rate)
}

fn check_click_gain(click: &TrackSettings) -> Result<(), EngineError> {
    check_gain(0, click).map_err(|_| EngineError::ClickGain)
}

fn check_gain(index: usize, track: &TrackSettings) -> Result<(), EngineError> {
    // NaN is out of range too.
    if (0.0..=MAX_GAIN).contains(&track.gain) {
        Ok(())
    } else {
        Err(EngineError::Gain(index))
    }
}

#[cfg(test)]
mod tests {
    use super::RescueMoment::{Bar, Beat};
    use super::mixer::OutputRoute::{self, Mono, Pair};
    use super::*;
    use crate::audio::click::tempo::{TempoChange, TempoMap};
    use crate::audio::click::tests::test_click;
    use crate::audio::loader::Stem;
    use crate::audio::loader::pcm::Pcm;
    use crate::test_alloc::live_bytes;
    use assert_no_alloc::assert_no_alloc;

    impl Engine {
        /// Without timeline actions.
        pub fn cue_song(
            &self,
            song: Arc<Song>,
            tracks: &[TrackSettings],
        ) -> Result<SongId, EngineError> {
            self.cue(&self.setup(song, tracks, Timeline::default(), None, 0)?)
        }

        /// Blocks every command while `during` runs.
        pub fn while_locked(&self, during: impl FnOnce()) {
            let _control = self.0.control.lock();
            during();
        }

        pub fn set_current_track(
            &self,
            index: usize,
            settings: TrackSettings,
        ) -> Result<(), EngineError> {
            self.set_track(&self.current_setup(), index, settings)
        }

        fn current_setup(&self) -> Arc<SongSetup> {
            let control = self.control();
            let item = control.current.as_ref().expect("current song");
            Arc::clone(&item.setup)
        }
    }

    fn song(sample_rate: u32) -> Arc<Song> {
        Arc::new(Song {
            sample_rate,
            stems: vec![Stem {
                name: String::new(),
                channels: vec![Pcm::Float(vec![1.0; 1000])],
                unknown_delay: false,
            }],
            rejected_files: Vec::new(),
            pin: Default::default(),
        })
    }

    fn track(output: OutputRoute) -> TrackSettings {
        TrackSettings {
            gain: 1.0,
            muted: false,
            solo: false,
            output,
        }
    }

    fn stats(channels: u16) -> Arc<OutputStats> {
        Arc::new(OutputStats::new(channels, 48_000))
    }

    #[test]
    fn explains_why_a_command_was_refused() {
        let engine = Engine::default();
        assert_eq!(engine.play(), Err(EngineError::NoOutput));
        assert_eq!(
            engine.cue_song(song(48_000), &[track(Pair(0))]),
            Err(EngineError::NoOutput)
        );

        let (_renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(2));
        assert_eq!(engine.play(), Err(EngineError::NoSong));
        assert_eq!(
            engine.cue_song(song(44_100), &[track(Pair(0))]),
            Err(EngineError::SampleRate {
                song: 44_100,
                output: 48_000
            })
        );
        engine
            .cue_song(song(48_000), &[track(Pair(0))])
            .expect("cue");
        for _ in 1..COMMAND_QUEUE {
            engine.play().expect("queue with room");
        }
        assert_eq!(engine.play(), Err(EngineError::NotResponding));
    }

    #[test]
    fn the_output_cannot_be_replaced_while_playing_unless_forced() {
        let engine = Engine::default();
        let (mut renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(2));
        engine
            .cue_song(song(48_000), &[track(Pair(0))])
            .expect("cue");
        engine.play().expect("play");
        renderer.take_commands();
        renderer.process(&mut [0.0; 20], 2);

        assert_eq!(engine.disconnect(false), Err(EngineError::Playing));
        assert_eq!(engine.status().sample_rate, Some(48_000));
        assert_eq!(engine.disconnect(true), Ok(()));
        assert_eq!(engine.play(), Err(EngineError::NoOutput));
    }

    #[test]
    fn nothing_plays_while_the_panel_of_the_driver_is_open() {
        let engine = Engine::default();
        assert_eq!(engine.block_for_panel(), Err(EngineError::NoOutput));
        let (mut renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(3));
        engine
            .cue_song(song(48_000), &[track(Pair(0))])
            .expect("cue");
        let mut run = || {
            renderer.take_commands();
            renderer.process(&mut [0.0; 30], 3);
        };
        let tone = Some(LifeToneSettings {
            output: 2,
            level_db: -12.0,
        });

        engine.play().expect("play");
        run();
        assert_eq!(engine.block_for_panel(), Err(EngineError::PanelBlocked));
        engine.pause().expect("pause");
        run();
        engine.set_life_tone(tone).expect("turn on");
        assert_eq!(engine.block_for_panel(), Err(EngineError::PanelBlocked));
        engine.set_life_tone(None).expect("turn off");

        engine.block_for_panel().expect("nothing sounds");
        assert_eq!(engine.play(), Err(EngineError::PanelOpen));
        assert_eq!(engine.set_life_tone(tone), Err(EngineError::PanelOpen));
        run();
        assert_eq!(engine.status().state, TransportState::Paused);

        engine.panel_closed();
        engine.play().expect("play again");
        run();
        assert_eq!(engine.status().state, TransportState::Playing);
    }

    #[test]
    fn unloading_never_interrupts_a_song_and_also_works_without_an_output() {
        let engine = Engine::default();
        let (mut renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(2));
        let mut run = || {
            renderer.take_commands();
            renderer.process(&mut [0.0; 200], 2);
        };
        let cue = || engine.cue_song(song(48_000), &[track(Pair(0))]);
        cue().expect("cue");
        engine.play().expect("play");
        run();
        assert_eq!(engine.unload(), Err(EngineError::Playing));
        engine.stop().expect("stop");
        run();
        assert_eq!(engine.unload(), Ok(()));
        run();
        assert_eq!(engine.current(), None);
        assert_eq!(engine.play(), Err(EngineError::NoSong));

        cue().expect("cue");
        engine.disconnect(false).expect("disconnect");
        assert_eq!(engine.unload(), Ok(()));
        assert_eq!(engine.current(), None);
        assert_eq!(engine.status().song, None);
    }

    #[test]
    fn a_new_output_keeps_the_song_and_the_clock_if_the_rate_matches() {
        let engine = Engine::default();
        let (mut renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(2));
        engine
            .cue_song(song(48_000), &[track(Pair(0))])
            .expect("cue");
        renderer.process(&mut [0.0; 20], 2);

        let (mut renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(2));
        engine.play().expect("play");
        let mut out = [0.0; 20];
        renderer.take_commands();
        renderer.process(&mut out, 2);
        assert_eq!(out, [1.0; 20]);
        assert_eq!(engine.status().device_frames, 20);

        // Another rate only discards the song if the output opens.
        let (_renderer, commands) = engine.prepare(44_100);
        assert_eq!(engine.status().song_frames, Some(1000));
        engine.connect(commands, 44_100, stats(2));
        assert_eq!(engine.status().song_frames, None);
    }

    #[test]
    fn invalid_mixer_settings_are_refused_and_change_nothing() {
        let engine = Engine::default();
        let (_renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(4));
        assert_eq!(
            engine.cue_song(song(48_000), &[]),
            Err(EngineError::TrackCount {
                expected: 1,
                given: 0
            })
        );
        assert_eq!(
            engine.cue_song(song(48_000), &[track(Mono(4))]),
            Err(EngineError::Route(0))
        );
        assert_eq!(engine.mixer_status().tracks, []);

        engine
            .cue_song(song(48_000), &[track(Pair(2))])
            .expect("cue");
        let before = engine.mixer_status();
        for gain in [-0.1, MAX_GAIN + 0.1, f32::NAN, f32::INFINITY] {
            let settings = TrackSettings {
                gain,
                ..track(Pair(2))
            };
            assert_eq!(
                engine.set_current_track(0, settings),
                Err(EngineError::Gain(0))
            );
        }
        for output in [Mono(4), Pair(1), Pair(4)] {
            assert_eq!(
                engine.set_current_track(0, track(output)),
                Err(EngineError::Route(0))
            );
        }
        assert_eq!(
            engine.set_current_track(1, track(Mono(0))),
            Err(EngineError::NoTrack(1))
        );
        let setup = engine.current_setup();
        for gain in [-0.1, MAX_SONG_GAIN + 0.1, f32::NAN] {
            let refused = engine.set_song_gain(&setup, gain);
            assert_eq!(refused, Err(EngineError::SongGain));
        }
        assert_eq!(setup.controls.song_gain(), 1.0);
        assert_eq!(engine.mixer_status(), before);
    }

    #[test]
    fn settings_survive_a_smaller_interface_and_missing_outputs_stay_silent() {
        let engine = Engine::default();
        let (_renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(4));
        engine
            .cue_song(song(48_000), &[track(Mono(3))])
            .expect("cue");
        assert!(engine.mixer_status().tracks[0].output_available);

        let (mut renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(2));
        let quieter = TrackSettings {
            gain: 0.5,
            ..track(Mono(3))
        };
        engine
            .set_current_track(0, quieter)
            .expect("change only the volume");
        let status = engine.mixer_status();
        assert_eq!(status.tracks[0].settings, quieter);
        assert!(!status.tracks[0].output_available);

        engine.play().expect("play");
        let mut out = [9.0; 20];
        renderer.take_commands();
        renderer.process(&mut out, 2);
        assert_eq!(out, [0.0; 20]);
    }

    /// The callback returns everything it receives, and nothing is left over when changing songs or
    /// reopening the output.
    #[test]
    fn memory_returns_to_the_initial_level_after_many_songs_and_outputs() {
        let engine = Engine::default();
        let cycle = || {
            let mut out = [0_i32; 1024];
            let (renderer, commands) = engine.prepare(48_000);
            let stats = stats(2);
            engine.connect(commands, 48_000, Arc::clone(&stats));
            let mut callback = output::Callback::new(renderer, stats);
            for _ in 0..3 {
                engine
                    .cue_song(song(48_000), &[track(Pair(0))])
                    .expect("cue");
                engine.play().expect("play");
                assert_no_alloc(|| callback.fill(&mut out));
                engine.collect_unused();
            }
            engine.disconnect(true).expect("disconnect");
        };
        // The first cycles include what is allocated only once.
        cycle();
        cycle();
        let baseline = live_bytes();
        for _ in 0..500 {
            cycle();
        }
        assert_eq!(live_bytes(), baseline);
    }

    /// 1000-frame songs joined together; the sample value identifies each one.
    struct Show {
        engine: Engine,
        renderer: Renderer,
        setups: Vec<Arc<SongSetup>>,
        first: SongId,
    }

    impl Show {
        /// Plays the first of `count` songs, with `queued` in the queue.
        fn new(count: usize, queued: &[usize]) -> Self {
            let engine = Engine::default();
            let (renderer, commands) = engine.prepare(48_000);
            engine.connect(commands, 48_000, stats(2));
            let setup = |index: usize| {
                let song = Song {
                    sample_rate: 48_000,
                    stems: vec![Stem {
                        name: String::new(),
                        channels: vec![Pcm::Float(vec![index as f32; 1000])],
                        unknown_delay: false,
                    }],
                    rejected_files: Vec::new(),
                    pin: Default::default(),
                };
                let tracks = [track(Pair(0))];
                engine
                    .setup(
                        Arc::new(song),
                        &tracks,
                        Timeline::ending(AtEnd::Continue),
                        None,
                        0,
                    )
                    .expect("cue")
            };
            let setups: Vec<_> = (0..count).map(setup).collect();
            let first = engine.cue(&setups[0]).expect("cue");
            let show = Self {
                engine,
                renderer,
                setups,
                first,
            };
            show.set_queue(queued).expect("queue");
            show.engine.play().expect("play");
            show
        }

        fn set_queue(&self, queued: &[usize]) -> Result<(), EngineError> {
            let setups: Vec<_> = queued
                .iter()
                .map(|&index| Arc::clone(&self.setups[index]))
                .collect();
            let song = self.engine.status().song.expect("current song");
            self.engine.set_queue(song, &setups, false)
        }

        fn process(&mut self, frames: usize) -> f32 {
            let mut out = vec![0.0; frames * 2];
            self.renderer.process(&mut out, 2);
            out[frames * 2 - 1]
        }

        /// One callback; returns the last sample.
        fn run(&mut self, frames: usize) -> f32 {
            self.renderer.take_commands();
            self.process(frames)
        }

        /// What plays every 1000 frames, starting halfway through the current song.
        fn order(&mut self, count: usize) -> Vec<f32> {
            (0..count)
                .map(|_| {
                    // As `audio-control` does, several times per song.
                    self.engine.collect_unused();
                    self.run(1000)
                })
                .collect()
        }
    }

    #[test]
    fn the_queue_can_change_while_a_song_plays() {
        let mut show = Show::new(5, &[1, 2, 3]);
        assert_eq!(show.run(500), 0.0);
        show.set_queue(&[3, 1, 4]).expect("reorder");
        assert_eq!(show.engine.status().position_frames, 500);
        assert_eq!(show.order(3), [3.0, 1.0, 4.0]);
        assert_ne!(show.engine.status().song, Some(show.first));
    }

    /// The callback advances after the `Engine` sends the list and before receiving it.
    #[test]
    fn a_queue_change_that_crosses_with_an_advance_loses_and_repeats_nothing() {
        for (edited, expected) in [
            // Reordered: 1 has already started and does not play again.
            (vec![2, 1, 3], vec![1.0, 2.0, 3.0]),
            // Removed too late: it keeps playing, and the others follow.
            (vec![3, 2], vec![1.0, 3.0, 2.0]),
            (vec![4, 1], vec![1.0, 4.0]),
        ] {
            let mut show = Show::new(5, &[1, 2, 3]);
            show.run(500);
            show.set_queue(&edited).expect("edit");
            let mut order = vec![show.process(1000)];
            order.extend(show.order(expected.len() - 1));
            assert_eq!(order, expected, "edit {edited:?}");
        }
    }

    #[test]
    fn several_songs_may_pass_before_the_engine_notices() {
        let mut show = Show::new(5, &[1, 2, 3]);
        show.run(500);
        show.set_queue(&[1, 2, 3, 4]).expect("append");
        assert_eq!(show.process(2000), 2.0);
        assert_eq!(show.order(2), [3.0, 4.0]);
    }

    #[test]
    fn commands_for_the_previous_song_are_refused() {
        let mut show = Show::new(2, &[1]);
        show.run(1500);
        let old = show.first;
        let engine = &show.engine;
        let refused = Err(EngineError::SongChanged);
        assert_eq!(engine.seek(old, 0), refused);
        assert_eq!(engine.schedule_jump(old, 900, 0), refused);
        assert_eq!(engine.set_queue(old, &[], false), refused);
    }

    #[test]
    fn a_reopened_output_keeps_the_song_that_was_playing_and_the_queue() {
        let mut show = Show::new(4, &[1, 2]);
        // Advances without the `Engine` being asked before the failure.
        show.run(1500);
        let (renderer, commands) = show.engine.prepare(48_000);
        show.renderer = renderer;
        show.engine.connect(commands, 48_000, stats(2));
        assert_eq!(show.engine.status().position_frames, 500);
        show.engine.play().expect("resume");
        assert_eq!(show.order(2), [2.0, 0.0]);
    }

    #[test]
    fn cueing_forgets_the_old_queue() {
        let mut show = Show::new(4, &[1, 2]);
        show.run(500);
        show.engine.cue(&show.setups[3]).expect("change");
        // The callback still advances in the old queue before receiving the change.
        assert_eq!(show.process(1000), 1.0);
        let song = show.engine.status().song;
        show.run(1000);
        assert_eq!(show.engine.status().song, song);
        show.engine.play().expect("play");
        assert_eq!(show.run(500), 3.0);
        assert_eq!(show.run(1000), 0.0);
        assert_eq!(show.engine.status().state, TransportState::Stopped);
    }

    #[test]
    fn jumps_and_holds_are_validated() {
        let engine = Engine::default();
        let (mut renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(2));
        let long = Arc::new(Song {
            sample_rate: 48_000,
            stems: vec![Stem {
                name: String::new(),
                channels: vec![Pcm::Float(vec![1.0; 50_000])],
                unknown_delay: false,
            }],
            rejected_files: Vec::new(),
            pin: Default::default(),
        });
        let song = engine.cue_song(long, &[track(Pair(0))]).expect("cue");
        engine.play().expect("play");
        renderer.take_commands();
        renderer.process(&mut [0.0; 20_000], 2);

        let jump = |at, to| engine.schedule_jump(song, at, to);
        assert_eq!(jump(14_800, 0), Err(EngineError::TooLate));
        assert_eq!(jump(50_001, 0), Err(EngineError::OutOfSong));
        assert_eq!(jump(20_000, 50_000), Err(EngineError::OutOfSong));
        assert_eq!(jump(14_801, 0), Ok(()));
        assert_eq!(engine.hold(song, 0, 14_800), Err(EngineError::TooLate));
        assert_eq!(
            engine.hold(song, 20_000, 20_100),
            Err(EngineError::Timeline(TimelineError::ShortRepeat))
        );
        assert_eq!(engine.hold(song, 5000, 20_000), Ok(()));
        renderer.take_commands();
        renderer.process(&mut [0.0; 20], 2);
        let status = engine.status();
        assert!(status.repeating && status.jump_scheduled);
        assert_eq!(
            (status.section, status.jump_to),
            (Some((5000, 20_000)), Some(0))
        );
        engine.cancel_jump().expect("cancel");
        engine.release_repeat().expect("release");
        renderer.take_commands();
        renderer.process(&mut [0.0; 20], 2);
        let status = engine.status();
        assert!(!status.repeating && !status.jump_scheduled);
        assert_eq!((status.section, status.jump_to), (None, None));
    }

    #[test]
    fn memory_does_not_grow_with_advances_and_queue_changes() {
        let mut show = Show::new(2, &[]);
        let mut cycle = || {
            show.set_queue(&[1]).expect("queue");
            show.run(700);
            show.set_queue(&[1, 0]).expect("queue");
            show.run(700);
            show.set_queue(&[0]).expect("queue");
            show.run(700);
            show.engine.play().expect("play");
            show.run(1);
            show.engine.collect_unused();
        };
        for _ in 0..50 {
            cycle();
        }
        let baseline = live_bytes();
        for _ in 0..500 {
            cycle();
        }
        let grown = live_bytes() as i64 - baseline as i64;
        assert!(grown.abs() < 5000, "{grown} bytes");
    }

    /// 48,000-frame bars, with the click on output 2.
    fn clicking_setup(engine: &Engine) -> Arc<SongSetup> {
        let frames = 48_000 * 5;
        let click = test_click(frames, 100, Mono(1));
        let long = Arc::new(Song {
            sample_rate: 48_000,
            stems: vec![Stem {
                name: String::new(),
                channels: vec![Pcm::Float(vec![0.0; frames as usize])],
                unknown_delay: false,
            }],
            rejected_files: Vec::new(),
            pin: Default::default(),
        });
        let click = ClickSetup {
            grid: click.grid,
            sounds: click.sounds,
            settings: track(Mono(1)),
        };
        let tracks = [track(Mono(0))];
        engine
            .setup(long, &tracks, Timeline::default(), Some(click), 0)
            .expect("cue")
    }

    #[test]
    fn rescues_wait_for_the_bar_and_land_on_a_strong_beat() {
        type Rescue = fn(&Engine, SongId) -> Result<(), EngineError>;
        // Position of the request, the request, the end of the bar where it acts, and the position
        // 1 frame after it.
        let cases: [(usize, Rescue, usize, u64); 8] = [
            (100_000, |e, s| e.jump_bars(s, -2, Bar), 144_000, 48_001),
            (100_000, |e, s| e.jump_bars(s, -9, Bar), 144_000, 1),
            (100_000, |e, s| e.jump_bars(s, 1, Bar), 144_000, 192_001),
            (
                100_000,
                |e, s| e.hold_bars(s, 1, Bar, None),
                144_000,
                96_001,
            ),
            (
                100_000,
                |e, s| e.hold_bars(s, 2, Bar, None),
                144_000,
                48_001,
            ),
            (
                100_000,
                |e, s| e.jump_to_bar_of(s, 47_000, Bar),
                144_000,
                48_001,
            ),
            // Less than 100 ms before the end of the bar, the next one is used.
            (140_000, |e, s| e.jump_bars(s, -1, Bar), 192_000, 144_001),
            (
                140_000,
                |e, s| e.hold_bars(s, 1, Bar, None),
                192_000,
                144_001,
            ),
        ];
        for (index, (at, rescue, end, expected)) in cases.into_iter().enumerate() {
            let engine = Engine::default();
            let (mut renderer, commands) = engine.prepare(48_000);
            engine.connect(commands, 48_000, stats(2));
            let song = engine.cue(&clicking_setup(&engine)).expect("cue");
            engine.play().expect("play");
            let mut run = |frames: usize| {
                let mut out = vec![0.0; frames * 2];
                renderer.take_commands();
                renderer.process(&mut out, 2);
                out[frames * 2 - 1]
            };
            run(at);
            rescue(&engine, song).expect("request");
            // The downbeat attack plays in full on the frame after the end of the bar.
            assert_eq!(run(end - at), 0.0);
            assert_eq!(run(1), 1.0, "case {index}");
            assert_eq!(engine.status().position_frames, expected, "case {index}");
        }
    }

    #[test]
    fn a_rescue_near_the_end_of_a_loop_never_leaves_it_waiting() {
        // Frames left in the section when the request arrives, and whether there is still time on
        // this pass.
        for (left, in_time) in [(1000, true), (100, false)] {
            let engine = Engine::default();
            let (mut renderer, commands) = engine.prepare(48_000);
            engine.connect(commands, 48_000, stats(2));
            let song = engine.cue(&clicking_setup(&engine)).expect("cue");
            engine.play().expect("play");
            let mut run = |frames: usize| {
                renderer.take_commands();
                renderer.process(&mut vec![0.0; frames * 2], 2);
            };
            run(1000);
            engine.hold_bars(song, 1, Bar, None).expect("hold");
            run(47_000 - left);
            engine.jump_bars(song, 1, Bar).expect("skip ahead");
            run(left + 1);
            if !in_time {
                // The loop crossfade had already started.
                assert_eq!(engine.status().position_frames, 1);
                run(48_000);
            }
            let status = engine.status();
            assert_eq!(status.position_frames, 96_001);
            assert!(!status.jump_scheduled && !status.repeating);
        }
    }

    /// The engine playing a song with a click.
    struct Stage {
        engine: Engine,
        renderer: Renderer,
        song: SongId,
    }

    impl Stage {
        fn new(setup: impl FnOnce(&Engine) -> Arc<SongSetup>) -> Self {
            let engine = Engine::default();
            let (renderer, commands) = engine.prepare(48_000);
            engine.connect(commands, 48_000, stats(2));
            let song = engine.cue(&setup(&engine)).expect("cue");
            engine.play().expect("play");
            Self {
                engine,
                renderer,
                song,
            }
        }

        /// Returns the output of the click.
        fn run(&mut self, frames: usize) -> Vec<f32> {
            let mut out = vec![0.0; frames * 2];
            assert_no_alloc(|| {
                self.renderer.take_commands();
                self.renderer.process(&mut out, 2);
            });
            out.chunks(2).map(|frame| frame[1]).collect()
        }

        fn position(&self) -> u64 {
            self.engine.status().position_frames
        }
    }

    /// A silent song with the click of this map on output 2.
    fn mapped_setup(engine: &Engine, frames: u64, changes: &[TempoChange]) -> Arc<SongSetup> {
        let map = TempoMap {
            first_beat: 0,
            changes: changes.to_vec(),
        };
        let silent = Arc::new(Song {
            sample_rate: 48_000,
            stems: vec![Stem {
                name: String::new(),
                channels: vec![Pcm::Float(vec![0.0; frames as usize])],
                unknown_delay: false,
            }],
            rejected_files: Vec::new(),
            pin: Default::default(),
        });
        let click = ClickSetup {
            grid: BeatGrid::new(&map, 0, frames, 48_000).expect("map"),
            sounds: test_click(48_000, 100, Mono(1)).sounds,
            settings: track(Mono(1)),
        };
        let tracks = [track(Mono(0))];
        engine
            .setup(silent, &tracks, Timeline::default(), Some(click), 0)
            .expect("setup")
    }

    fn tempo(bar: u32, bpm: f64, beats: u32, unit: u32) -> TempoChange {
        TempoChange {
            bar,
            beat: 0,
            bpm,
            beats,
            unit,
            gradual: false,
        }
    }

    type Rescue = fn(&Engine, SongId, RescueMoment) -> Result<(), EngineError>;

    #[test]
    fn a_correction_on_the_next_beat_always_lands_on_a_strong_one() {
        const BACK: Rescue = |e, s, m| e.jump_bars(s, -1, m);
        const AHEAD: Rescue = |e, s, m| e.jump_bars(s, 1, m);
        // Beats of 12,000 frames, in bars of 48,000. Position of the request, the request, the
        // frame where it acts and where it lands.
        let cases: [(usize, Rescue, usize, u64); 10] = [
            // Anywhere in beat 1: jumps on beat 2.
            (96_500, BACK, 108_000, 96_000),
            (102_000, BACK, 108_000, 96_000),
            // Less than 100 ms before beat 4: jumps on the next bar, and not to beat 2.
            (130_000, BACK, 144_000, 96_000),
            (95_000, BACK, 108_000, 96_000),
            (125_000, AHEAD, 132_000, 144_000),
            // On the downbeat of the tracks, it is a whole bar.
            (85_000, BACK, 96_000, 48_000),
            (85_000, AHEAD, 96_000, 144_000),
            // Two bars.
            (97_000, |e, s, m| e.jump_bars(s, -2, m), 108_000, 48_000),
            // A place chosen in the song.
            (97_000, |e, s, m| e.jump_to_bar_of(s, 1000, m), 108_000, 0),
            // The first bar has nothing before it.
            (1000, |e, s, m| e.jump_bars(s, -9, m), 12_000, 0),
        ];
        for (index, (position, rescue, at, to)) in cases.into_iter().enumerate() {
            let mut stage = Stage::new(clicking_setup);
            stage.run(position);
            rescue(&stage.engine, stage.song, Beat).expect("request");
            stage.run(at - position);
            assert_eq!(stage.position(), to, "case {index}");
            // The strong beat plays in full.
            assert_eq!(stage.run(1), [1.0], "case {index}");
        }
    }

    #[test]
    fn a_hold_on_the_beat_starts_the_bar_again_and_repeats_it() {
        let mut stage = Stage::new(clicking_setup);
        stage.run(100_000);
        stage
            .engine
            .hold_bars(stage.song, 1, Beat, None)
            .expect("hold");
        stage.run(8000);
        assert_eq!(stage.position(), 96_000);
        stage.run(48_000);
        assert_eq!(stage.position(), 96_000);
        // Holding again on the last beat of the loop changes nothing.
        stage.run(40_000);
        stage
            .engine
            .hold_bars(stage.song, 1, Beat, None)
            .expect("hold");
        stage.run(8000 + 48_000);
        assert_eq!(stage.position(), 96_000);
        assert!(stage.engine.status().repeating);
        assert!(!stage.engine.status().jump_scheduled);

        // On the last beat of the bar, the next one is already on time: it plays without a jump
        // and only then goes back, here by two bars.
        let mut stage = Stage::new(clicking_setup);
        stage.run(88_000);
        stage
            .engine
            .hold_bars(stage.song, 2, Beat, None)
            .expect("hold");
        stage.run(55_000);
        assert_eq!(stage.position(), 143_000);
        stage.run(1000);
        assert_eq!(stage.position(), 48_000);
    }

    #[test]
    fn a_correction_on_the_beat_leaves_a_loop() {
        // Frames left in the loop at the request, and until the jump: at its end or, without
        // enough notice, on beat 2 of the next pass.
        for (left, wait) in [(8000, 8000), (1000, 13_000)] {
            let mut stage = Stage::new(clicking_setup);
            stage.run(50_000);
            stage
                .engine
                .hold_bars(stage.song, 1, Bar, None)
                .expect("hold");
            stage.run(46_000 + 48_000 - left);
            stage.engine.jump_bars(stage.song, -1, Beat).expect("back");
            stage.run(wait);
            assert_eq!(stage.position(), 48_000, "{left} left");
            stage.run(60_000);
            assert_eq!(stage.position(), 108_000, "{left} left");
        }
        // In a loop of two bars, the beat of the next pass is behind the position.
        let mut stage = Stage::new(clicking_setup);
        stage.run(100_000);
        stage
            .engine
            .hold_bars(stage.song, 2, Bar, None)
            .expect("hold");
        stage.run(40_000);
        stage.engine.jump_bars(stage.song, 1, Beat).expect("ahead");
        stage.run(4000 + 12_000);
        assert_eq!(stage.position(), 96_000);
        stage.run(60_000);
        assert_eq!(stage.position(), 156_000);
    }

    #[test]
    fn corrections_on_the_beat_follow_the_tempo_map() {
        // 3 bars of 4/4 at 120 (24,000 per beat) and then 6/8.
        let changes = [tempo(0, 120.0, 4, 4), tempo(3, 120.0, 6, 8)];
        let mut stage = Stage::new(|e| mapped_setup(e, 480_000, &changes));
        stage.run(228_000);
        stage.engine.jump_bars(stage.song, 1, Beat).expect("ahead");
        stage.run(12_000);
        assert_eq!(stage.position(), 288_000);

        // 400 BPM: 7200 frames per beat. The one at 43,200 is too close.
        let mut stage = Stage::new(|e| mapped_setup(e, 480_000, &[tempo(0, 400.0, 4, 4)]));
        stage.run(39_000);
        stage.engine.jump_bars(stage.song, -1, Beat).expect("back");
        stage.run(50_400 - 39_000);
        assert_eq!(stage.position(), 28_800);
    }

    #[test]
    fn corrections_on_the_beat_that_make_no_sense_are_refused() {
        let mut stage = Stage::new(clicking_setup);
        let song = stage.song;
        // In the last bar there is none ahead, and after the last beat nowhere to jump.
        stage.run(200_000);
        let ahead = stage.engine.jump_bars(song, 1, Beat);
        assert_eq!(ahead, Err(EngineError::OutOfSong));
        stage.run(38_000);
        let late = stage.engine.jump_bars(song, -1, Beat);
        assert_eq!(late, Err(EngineError::TooLate));
    }

    #[test]
    fn a_song_chosen_while_the_output_was_failing_starts_from_the_beginning() {
        let mut show = Show::new(2, &[]);
        show.run(500);
        let second = show.engine.cue(&show.setups[1]).expect("change");
        // The callback died before receiving the change.
        let (renderer, commands) = show.engine.prepare(48_000);
        show.renderer = renderer;
        show.engine.connect(commands, 48_000, stats(2));
        show.run(10);
        let status = show.engine.status();
        assert_eq!(status.song, Some(second));
        assert_eq!(status.position_frames, 0);
        assert_eq!(status.state, TransportState::Stopped);
    }

    #[test]
    fn rescues_that_make_no_sense_are_refused() {
        let engine = Engine::default();
        let (mut renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(2));
        let plain = engine
            .cue_song(song(48_000), &[track(Pair(0))])
            .expect("cue");
        assert_eq!(
            engine.jump_bars(plain, 1, Bar),
            Err(EngineError::NoTempoMap)
        );
        assert_eq!(
            engine.hold_bars(plain, 1, Bar, None),
            Err(EngineError::NoTempoMap)
        );
        assert_eq!(
            engine.set_click(&engine.current_setup(), track(Mono(0))),
            Err(EngineError::NoClick)
        );

        let song = engine.cue(&clicking_setup(&engine)).expect("cue");
        engine.play().expect("play");
        renderer.take_commands();
        renderer.process(&mut vec![0.0; 100_000 * 2], 2);
        assert_eq!(engine.jump_bars(song, 2, Bar), Err(EngineError::OutOfSong));
        // In the last bar, too close to the end of the song, there is no bar line left to jump at.
        renderer.process(&mut vec![0.0; 138_000 * 2], 2);
        assert_eq!(engine.jump_bars(song, -1, Bar), Err(EngineError::TooLate));
    }

    #[test]
    fn each_output_has_its_own_volume_except_for_the_life_tone() {
        let engine = Engine::default();
        assert_eq!(
            engine.set_output_volumes(0, &[0.5]),
            Err(EngineError::NoOutput)
        );
        let (mut renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(3));
        for gain in [-0.1, 1.1, f32::NAN] {
            let refused = engine.set_output_volumes(0, &[0.5, gain]);
            assert_eq!(refused, Err(EngineError::MasterGain));
        }
        assert_eq!(
            engine.set_output_volumes(2, &[0.5, 0.5]),
            Err(EngineError::MasterRoute)
        );
        assert_eq!(engine.mixer_status().output_gains, [1.0; 3]);

        engine
            .cue_song(song(48_000), &[track(Pair(0))])
            .expect("cue");
        let tone = LifeToneSettings {
            output: 2,
            level_db: 0.0,
        };
        engine.set_life_tone(Some(tone)).expect("turn on");
        engine
            .set_output_volumes(0, &[0.5, 0.0, 0.0])
            .expect("volumes");
        engine.play().expect("play");
        // The first block has the ramp.
        for block in 0..2 {
            let mut out = vec![0.0_f32; 480 * 3];
            renderer.take_commands();
            renderer.process(&mut out, 3);
            if block == 1 {
                assert!(out.chunks(3).all(|frame| frame[..2] == [0.5, 0.0]));
                assert!(out.chunks(3).any(|frame| frame[2] == 1.0));
            }
        }
        assert_eq!(engine.mixer_status().output_gains, [0.5, 0.0, 0.0]);
    }

    #[test]
    fn the_life_tone_ignores_the_transport_and_owns_its_output() {
        let engine = Engine::default();
        let tone = |output, level_db| Some(LifeToneSettings { output, level_db });
        assert_eq!(
            engine.set_life_tone(tone(2, -12.0)),
            Err(EngineError::NoOutput)
        );
        let (mut renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(3));
        engine.cue(&clicking_setup(&engine)).expect("cue");
        for (settings, error) in [
            (tone(3, -12.0), EngineError::ToneRoute),
            (tone(2, f32::NAN), EngineError::ToneLevel),
            (tone(2, 0.1), EngineError::ToneLevel),
            (tone(0, -12.0), EngineError::OutputInUse(0)),
            (tone(1, -12.0), EngineError::OutputInUse(1)),
        ] {
            assert_eq!(engine.set_life_tone(settings), Err(error));
        }
        engine.set_life_tone(tone(2, 0.0)).expect("turn on");
        let reserved = Err(EngineError::ReservedOutput(2));
        assert_eq!(engine.set_current_track(0, track(Mono(2))), reserved);
        let setup = engine.current_setup();
        assert_eq!(engine.set_click(&setup, track(Mono(2))), reserved);
        let muted = TrackSettings {
            muted: true,
            ..track(Mono(2))
        };
        engine.set_click(&setup, muted).expect("mute");
        assert_eq!(engine.set_click(&setup, track(Mono(2))), reserved);
        engine.set_click(&setup, track(Mono(1))).expect("unmute");

        let mut run = |command: Option<Result<(), EngineError>>| {
            command.transpose().expect("command");
            let mut out = vec![0.0; 480 * 3];
            renderer.take_commands();
            renderer.process(&mut out, 3);
            out.chunks(3).map(|frame| frame[2]).collect::<Vec<_>>()
        };
        run(None);
        // A whole number of periods per block: the tone is identical in all of them.
        let reference = run(None);
        assert!(reference.contains(&1.0));
        for command in [Engine::play, Engine::pause, Engine::play, Engine::stop] {
            assert_eq!(run(Some(command(&engine))), reference);
        }
        engine.cue(&clicking_setup(&engine)).expect("change");
        assert_eq!(run(None), reference);
        assert!(engine.life_tone_status().sounding);
    }

    /// 2 s per bar at 120 BPM: 96000 frames, with a beat every 24000.
    fn four_four() -> Stage {
        Stage::new(|engine| mapped_setup(engine, 48_000 * 60, &[tempo(0, 120.0, 4, 4)]))
    }

    #[test]
    fn only_the_chosen_tracks_go_on_while_holding_in_silence() {
        let silence = |keep: &[&str], fade| HoldSilence {
            keep: keep.iter().map(|name| (*name).into()).collect(),
            fade,
        };
        let stage = four_four();
        let item = stage.engine.control().current.clone().expect("song");
        // Its only track has no name.
        let masks = [(&[""][..], 1), (&["other"], 0), (&[], 0)];
        for (keep, mask) in masks {
            let chosen = item.setup.silence(&silence(keep, false), 96_000);
            assert_eq!((chosen.keep, chosen.rise), (mask, 0));
        }
        assert_eq!(item.setup.silence(&silence(&[], true), 96_000).rise, 96_000);

        for moment in [Bar, Beat] {
            let mut stage = four_four();
            stage.run(10_000);
            let silence = silence(&[], false);
            let held = stage
                .engine
                .hold_bars(stage.song, 1, moment, Some(&silence));
            held.expect("hold");
            stage.run(1000);
            assert!(!stage.engine.status().silenced);
            stage.run(96_000);
            assert!(stage.engine.status().silenced);
            stage.engine.release_repeat().expect("release");
            stage.run(96_000);
            assert!(!stage.engine.status().silenced);
        }
    }
}
