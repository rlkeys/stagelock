import { invoke } from "@tauri-apps/api/core";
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

export interface OutputInfo {
  deviceId: string;
  name: string;
  host: string;
  channels: number;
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
  state: "closed" | "open" | "reconnecting" | "notResponding";
  info: OutputInfo | null;
  lastError: Message | null;
  reconnections: number;
  health: HealthStatus | null;
}

export interface TransportStatus {
  state: "stopped" | "playing" | "paused" | "waiting";
  song: number | null;
  positionFrames: number;
  deviceFrames: number;
  sampleRate: number | null;
  songFrames: number | null;
  waitFrames: number;
  repeating: boolean;
  jumpScheduled: boolean;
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

export interface ClickEntry {
  map: { firstBeat: number; changes: TempoChange[] };
  settings: TrackSettings;
}

export interface EntrySettings {
  tracks: { name: string; settings: TrackSettings }[];
  click: ClickEntry | null;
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
  state: EntryState;
  settings: EntrySettings;
  song: {
    sampleRate: number;
    frames: number;
    stems: { name: string; channels: number; frames: number; unknownDelay: boolean }[];
    rejectedFiles: { name: string; reason: Message }[];
  } | null;
  absentTracks: string[];
}

export interface SequenceStatus {
  entries: EntryStatus[];
  current: number | null;
}

/** When a correction takes effect: at the end of the bar or on the next beat. */
export type RescueMoment = "bar" | "beat";

/** Commands in `src-tauri/src/lib.rs`. */
export const engine = {
  info: () => invoke<EngineInfo>("engine_info"),
  listDevices: () => invoke<DeviceList>("list_audio_devices"),
  openOutput: (request: OutputRequest) => invoke<OutputInfo>("open_output", { request }),
  closeOutput: () => invoke<void>("close_output"),
  outputStatus: () => invoke<OutputStatus>("output_status"),
  liveStatus: () => invoke<LiveStatus>("live_status"),
  mixerStatus: () => invoke<MixerStatus>("mixer_status"),

  setOutputVolumes: (first: number, gains: number[]) =>
    invoke<void>("set_output_volumes", { first, gains }),

  pickFolder: () => invoke<string | null>("pick_folder"),
  sequenceStatus: () => invoke<SequenceStatus>("sequence_status"),
  insertSong: (index: number, folder: string, settings: Partial<EntrySettings>) =>
    invoke<number>("insert_song", { index, folder, settings }),
  removeSong: (id: number) => invoke<void>("remove_song", { id }),
  reloadSong: (id: number) => invoke<void>("reload_song", { id }),
  configureSong: (id: number, settings: EntrySettings) =>
    invoke<void>("configure_song", { id, settings }),
  goToSong: (id: number) => invoke<number>("go_to_song", { id }),

  setTrack: (song: number, index: number, settings: TrackSettings) =>
    invoke<void>("set_track", { song, index, settings }),
  setSongClick: (id: number, click: ClickEntry) => invoke<void>("set_song_click", { id, click }),
  setClickTrack: (song: number, settings: TrackSettings) =>
    invoke<void>("set_click_track", { song, settings }),

  lifeToneStatus: () => invoke<LifeToneStatus>("life_tone_status"),
  setLifeTone: (settings: LifeToneSettings | null) => invoke<void>("set_life_tone", { settings }),
  rearmLifeTone: () => invoke<void>("rearm_life_tone"),

  play: () => invoke<void>("play"),
  pause: () => invoke<void>("pause"),
  stop: () => invoke<void>("stop"),
  seek: (song: number, frame: number) => invoke<void>("seek", { song, frame }),
  jumpToBarOf: (song: number, frame: number) => invoke<void>("jump_to_bar_of", { song, frame }),
  /** Like `holdBars`, returns the master clock when the order arrived. */
  jumpBars: (song: number, bars: number, moment: RescueMoment) =>
    invoke<number>("jump_bars", { song, bars, moment }),
  holdBars: (song: number, bars: number, moment: RescueMoment) =>
    invoke<number>("hold_bars", { song, bars, moment }),
  releaseRepeat: () => invoke<void>("release_repeat"),
  cancelJump: () => invoke<void>("cancel_jump"),
};
