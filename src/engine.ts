import { Channel, invoke } from "@tauri-apps/api/core";
import type { Message } from "./i18n/translate.ts";

/** Mirrors `EngineInfo` in `src-tauri/src/audio/mod.rs`. */
export interface EngineInfo {
  version: string;
  audioHosts: string[];
}

/** The types below mirror `src-tauri/src/audio/device.rs`. */
export interface BufferSizeRange {
  min: number;
  max: number;
  preferred: number | null;
  step: number | null;
}

export interface OutputDevice {
  id: string;
  name: string;
  host: string;
  maxOutputChannels: number;
  sampleRates: number[];
  defaultSampleRate: number | null;
  bufferSize: BufferSizeRange | null;
}

export interface DeviceIssue {
  host: string;
  device: string | null;
  message: Message;
}

export interface DeviceList {
  devices: OutputDevice[];
  issues: DeviceIssue[];
}

/** The types below mirror `src-tauri/src/audio/engine` and `control.rs`. */
export interface OutputRequest {
  deviceId: string;
  sampleRate: number;
  bufferFrames: number | null;
}

/** Last interface opened, in this session or in a previous one. */
export interface SavedOutput {
  name: string;
  host: string;
  request: OutputRequest;
}

export interface OutputInfo {
  deviceId: string;
  name: string;
  host: string;
  channels: number;
  /** Given by the driver, in order. Empty if the system has none. */
  outputNames: string[];
  /** The ones it accepts. Empty if they are only known from the listing. */
  sampleRates: number[];
  sampleRate: number;
  bufferFrames: number | null;
  sampleFormat: string;
}

export interface HealthStatus {
  callbacks: number;
  averageLoad: number;
  worstLoad: number;
  overHalf: number;
  overDeadline: number;
  late: number;
  driverXruns: number;
  lostErrors: number;
  latencyMs: number | null;
}

export interface OutputStatus {
  state: "closed" | "opening" | "open" | "reconnecting" | "notResponding";
  info: OutputInfo | null;
  lastError: Message | null;
  reconnections: number;
  /** The panel of the driver is open: nothing plays. */
  panelOpen: boolean;
  health: HealthStatus | null;
}

export interface TransportStatus {
  state: "stopped" | "playing" | "paused" | "waiting";
  song: number | null;
  positionFrames: number;
  deviceFrames: number;
  sampleRate: number | null;
  /** Where the song starts. The position counts from the start of its files. */
  startFrames: number;
  /** Where it ends. */
  songFrames: number | null;
  waitFrames: number;
  /** What is left of the previous song, if it goes on underneath this one. */
  endingFrames: number;
  repeating: boolean;
  /** Start and end of what repeats, also while the jump that starts it waits. */
  section: [number, number] | null;
  jumpScheduled: boolean;
  /** Where the scheduled jump lands. */
  jumpTo: number | null;
  /** Some tracks are silent while a section is held. */
  silenced: boolean;
  correctedFrames: number | null;
}

export interface LiveStatus {
  transport: TransportStatus;
  levels: number[];
}

/** Outputs are counted from 0. */
export type OutputRoute = { mono: number } | { pair: number };

export interface TrackSettings {
  gain: number;
  muted: boolean;
  solo: boolean;
  output: OutputRoute;
}

export interface MixerStatus {
  tracks: { name: string; settings: TrackSettings; outputAvailable: boolean }[];
  click: { settings: TrackSettings; outputAvailable: boolean } | null;
  clippedSamples: number[];
  /** One per physical output, from 0 to 1. */
  outputGains: number[];
}

export interface LifeToneSettings {
  output: number;
  levelDb: number;
}

export interface LifeToneStatus {
  settings: LifeToneSettings | null;
  fault: "watchdog" | "overload" | "commands" | "outputLost" | null;
  sounding: boolean;
}

/** The types below mirror `src-tauri/src/audio/sequence.rs`, `loader` and `click/tempo.rs`. */
export interface TempoChange {
  bar: number;
  beat: number;
  bpm: number;
  beats: number;
  unit: number;
  gradual: boolean;
}

export interface TempoMap {
  firstBeat: number;
  changes: TempoChange[];
}

/** Click of the whole show. */
export interface ShowClick {
  gain: number;
  muted: boolean;
  /** `null`: not chosen yet, so it does not sound. */
  output: OutputRoute | null;
}

/**
 * What happens at the end of a song. The silence before the next one, or how long before the end it
 * starts, is in frames.
 */
export type AtEnd = "stop" | "continue" | { continueAfter: number } | { overlap: number };

/** Named place in a song. `at` is in frames. */
export interface Marker {
  name: string;
  at: number;
}

/** Section from `start` up to but not including `end`, in frames. */
export interface Repeat {
  start: number;
  end: number;
  /** Times the section plays. `null`: until released. */
  passes: number | null;
}

/** Happens by itself when the song gets there. */
export type Action = { stop: { at: number } } | { repeat: Repeat };

/** What was cut at the start and at the end of a song, in frames. Its files never change. */
export interface Trim {
  start: number;
  /** `null`: at the end of the files. */
  end: number | null;
  /** Beats the first beat was moved ahead, less than a bar, so that a bar starts at the cut. */
  beats: number;
}

export interface EntrySettings {
  /** Volume of all the tracks together. The click keeps its own. */
  gain: number;
  /** `whileHeld`: whether it sounds while held in silence. Without it, its name decides. */
  tracks: { name: string; settings: TrackSettings; whileHeld?: boolean }[];
  tempo: TempoMap | null;
  trim: Trim;
  /** The click of the show does not sound in this song. */
  withoutClick: boolean;
  actions: Action[];
  markers: Marker[];
  atEnd: AtEnd;
  /** Rate used to count frames. */
  sampleRate: number;
}

export type EntryState =
  | "ready"
  | { waiting: { reason: Message | null } }
  | { loading: { fraction: number } }
  | { needsRouting: { tracks: string[] } }
  | { failed: { reason: Message } };

export interface EntryStatus {
  id: number;
  folder: string;
  /** Not in the show yet: its outputs are still being chosen. */
  draft: boolean;
  state: EntryState;
  settings: EntrySettings;
  song: {
    sampleRate: number;
    frames: number;
    stems: { name: string; channels: number; frames: number; unknownDelay: boolean }[];
  } | null;
  /** Length of the song. `null` until its files are examined. */
  seconds: number | null;
  /** All its files were read to the end. What follows is known even if it is not in memory. */
  checked: boolean;
  /** `song_waveform` has its waveforms. */
  drawable: boolean;
  /** It is in memory, but could not be loaded again. */
  unreadable: Message | null;
  rejectedFiles: { name: string; reason: Message }[];
  absentTracks: string[];
  unroutedTracks: string[];
  unknownDelay: string[];
  missingOutputs: MissingOutput[];
  /** `null` until its files are examined. */
  memory: EntryMemory | null;
}

export interface MissingOutput {
  output: OutputRoute;
  /** It exists, but only the life tone may use it. */
  reserved: boolean;
  tracks: string[];
  click: boolean;
}

/** `notNow`: closing other programs may solve it. */
export type Fit = "yes" | "notNow" | "never";

export interface EntryMemory {
  bytes: number;
  fit: Fit | null;
  /** Whether the next song can load while this one plays. */
  withNext: Fit | null;
}

export interface SequenceStatus {
  entries: EntryStatus[];
  current: number | null;
  /** The previous song, while it goes on underneath the current one. */
  ending: number | null;
  /** The next song, if it cannot play yet. */
  blocked: number | null;
  click: ShowClick;
  /** Click sounds replaced by the synthesized one. */
  rejectedClickFiles: { name: string; reason: Message }[];
  /** The current or the next song may leave the physical memory. */
  unpinned: Message | null;
  /** What the songs can use now. */
  memory: { usable: number; closePrograms: boolean } | null;
}

/** Where each beat of a song is. */
export interface SongBeats {
  /** In seconds. */
  beats: number[];
  /** First beat of each bar, as a position in `beats`. */
  bars: number[];
}

/** Loudness of each track along the song. */
export interface SongWaveform {
  peaksPerSecond: number;
  /** From 0 to 255. */
  tracks: { name: string; peaks: number[] }[];
}

/** Mirrors `ShowStatus` in `src-tauri/src/show.rs`. */
export interface ShowStatus {
  path: string | null;
  /** The file is gone: the show is only in the copy the app keeps. */
  missing: boolean;
  unsaved: boolean;
  problem: Message | null;
}

/** When a correction takes effect: at the end of the bar or on the next beat. */
export type RescueMoment = "bar" | "beat";

/** Silences the tracks while holding, except the ones in `keep` and the click of the show. */
export interface HoldSilence {
  keep: string[];
  /** They come back over one bar, and not at once. */
  fade: boolean;
}

/** Mirrors `Press` in `src-tauri/src/pedal.rs`. */
export interface PedalPress {
  port: string;
  kind: "note" | "control" | "program";
  channel: number;
  number: number;
}

/** Commands in `src-tauri/src/lib.rs`. */
export const engine = {
  info: () => invoke<EngineInfo>("engine_info"),
  listDevices: () => invoke<DeviceList>("list_audio_devices"),
  openOutput: (request: OutputRequest) => invoke<OutputInfo>("open_output", { request }),
  savedOutput: () => invoke<SavedOutput | null>("saved_output"),
  /** Of the interface in use. Only returns when the panel is closed. */
  openDriverPanel: () => invoke<void>("open_driver_panel"),
  closeOutput: () => invoke<void>("close_output"),
  outputStatus: () => invoke<OutputStatus>("output_status"),
  liveStatus: () => invoke<LiveStatus>("live_status"),
  mixerStatus: () => invoke<MixerStatus>("mixer_status"),

  setOutputVolumes: (first: number, gains: number[]) =>
    invoke<void>("set_output_volumes", { first, gains }),

  showStatus: () => invoke<ShowStatus>("show_status"),
  /** Unsaved changes are only lost with `discard`. */
  newShow: (discard: boolean) => invoke<void>("new_show", { discard }),
  /** Like `saveShow`, false if the operator gave up choosing the file. */
  openShow: (discard: boolean) => invoke<boolean>("open_show", { discard }),
  /** Asks for the file if there is none yet, or with `choose`. */
  saveShow: (choose: boolean) => invoke<boolean>("save_show", { choose }),

  pickFolder: () => invoke<string | null>("pick_folder"),
  /** In the order a person would list them. */
  listTracks: (folder: string) => invoke<string[]>("list_tracks", { folder }),
  sequenceStatus: () => invoke<SequenceStatus>("sequence_status"),
  /** Empty without a tempo or until its files are examined. */
  songBeats: (id: number) => invoke<SongBeats>("song_beats", { id }),
  /** Without tracks until the song is `drawable`. */
  songWaveform: (id: number) => invoke<SongWaveform>("song_waveform", { id }),
  /** `index` is counted without the song that moves. */
  moveSong: (id: number, index: number) => invoke<void>("move_song", { id, index }),
  /** Only enters the show with `configureSong`. */
  draftSong: (index: number, folder: string, settings: Partial<EntrySettings>) =>
    invoke<number>("insert_song", { index, folder, settings, draft: true }),
  /** Puts back one that was removed. */
  restoreSong: (index: number, folder: string, settings: EntrySettings) =>
    invoke<number>("insert_song", { index, folder, settings, draft: false }),
  removeSong: (id: number) => invoke<void>("remove_song", { id }),
  reloadSong: (id: number) => invoke<void>("reload_song", { id }),
  /** Examines the files of the whole show again. Refused while playing. */
  checkShow: () => invoke<void>("check_show"),
  configureSong: (id: number, settings: EntrySettings) =>
    invoke<void>("configure_song", { id, settings }),
  goToSong: (id: number) => invoke<number>("go_to_song", { id }),

  /** Any song: what is playing only changes if it is this one. */
  setTrack: (id: number, name: string, settings: TrackSettings) =>
    invoke<void>("set_track", { id, name, settings }),
  /** Whether it goes on sounding while the song is held in silence. */
  setWhileHeld: (id: number, name: string, sounds: boolean) =>
    invoke<void>("set_while_held", { id, name, sounds }),
  setSongGain: (id: number, gain: number) => invoke<void>("set_song_gain", { id, gain }),
  /** Refused while the song plays, like `setSongTempo`. */
  setSongActions: (id: number, actions: Action[]) =>
    invoke<void>("set_song_actions", { id, actions }),
  setSongTempo: (id: number, tempo: TempoMap | null) =>
    invoke<void>("set_song_tempo", { id, tempo }),
  /** The tempo comes along: its first beat may follow the start. */
  setSongTrim: (id: number, trim: Trim, tempo: TempoMap | null) =>
    invoke<void>("set_song_trim", { id, trim, tempo }),
  /** Any time, like `setSongEnd`. */
  setSongMarkers: (id: number, markers: Marker[]) =>
    invoke<void>("set_song_markers", { id, markers }),
  setWithoutClick: (id: number, without: boolean) =>
    invoke<void>("set_without_click", { id, without }),
  /** Any time, for all the songs. */
  setShowClick: (click: ShowClick) => invoke<void>("set_show_click", { click }),
  setSongEnd: (id: number, atEnd: AtEnd) => invoke<void>("set_song_end", { id, atEnd }),

  lifeToneStatus: () => invoke<LifeToneStatus>("life_tone_status"),
  setLifeTone: (settings: LifeToneSettings | null) => invoke<void>("set_life_tone", { settings }),
  rearmLifeTone: () => invoke<void>("rearm_life_tone"),

  play: () => invoke<void>("play"),
  pause: () => invoke<void>("pause"),
  stop: () => invoke<void>("stop"),
  seek: (song: number, frame: number) => invoke<void>("seek", { song, frame }),
  jumpToBarOf: (song: number, frame: number) => invoke<void>("jump_to_bar_of", { song, frame }),
  /** While playing, waits for `moment`. */
  goToMarker: (song: number, marker: number, moment: RescueMoment) =>
    invoke<void>("go_to_marker", { song, marker, at: null, moment }),
  /** Like `holdBars`, returns the master clock when the order arrived. */
  jumpBars: (song: number, bars: number, moment: RescueMoment) =>
    invoke<number>("jump_bars", { song, bars, moment }),
  holdBars: (song: number, bars: number, moment: RescueMoment, silence: HoldSilence | null) =>
    invoke<number>("hold_bars", { song, bars, moment, silence }),
  releaseRepeat: () => invoke<void>("release_repeat"),
  cancelJump: () => invoke<void>("cancel_jump"),

  /** MIDI ports to listen to, or `null` for all. Takes the place of the previous call. */
  listenToPedals: (ports: string[] | null, onPress: (press: PedalPress) => void) =>
    invoke<void>("listen_to_pedals", { ports, screen: new Channel(onPress) }),
};
