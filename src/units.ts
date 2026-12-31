import type {
  BufferSizeRange,
  EntrySettings,
  EntryStatus,
  OutputRoute,
  RescueMoment,
  TransportStatus,
} from "./engine.ts";

/** At this level and below, the fader is silent. */
export const MIN_DB = -60;
export const MAX_DB = 6;
/** Above 0 dB, to level songs recorded at different volumes. */
export const MAX_SONG_DB = 12;

export function gainToDb(gain: number): number {
  return gain > 0 ? Math.max(MIN_DB, 20 * Math.log10(gain)) : MIN_DB;
}

export function dbToGain(db: number): number {
  return db <= MIN_DB ? 0 : 10 ** (db / 20);
}

/** `1:02.345` */
export function formatTime(frames: number, sampleRate: number): string {
  const millis = Math.floor((frames * 1000) / sampleRate);
  const minutes = Math.floor(millis / 60_000);
  const seconds = String(Math.floor(millis / 1000) % 60).padStart(2, "0");
  return `${minutes}:${seconds}.${String(millis % 1000).padStart(3, "0")}`;
}

/** Every stereo pair and every single output of an interface. */
export function routesOf(channels: number): OutputRoute[] {
  const outputs = Array.from({ length: channels }, (_, output) => output);
  const pairs = outputs.filter((output) => output % 2 === 0 && output + 1 < channels);
  return [...pairs.map((pair) => ({ pair })), ...outputs.map((mono) => ({ mono }))];
}

/**
 * Outputs 1-2, or the only one there is. `null` if the life tone is using them, since its output is
 * exclusive, or if no interface is open.
 */
export function defaultRoute(channels: number, lifeTone: number | null): OutputRoute | null {
  if (channels === 0 || (lifeTone !== null && lifeTone < Math.min(channels, 2))) {
    return null;
  }
  return channels === 1 ? { mono: 0 } : { pair: 0 };
}

/** Whether the open interface has it. Without one, there is nothing to warn about yet. */
export function routeExists(route: OutputRoute, channels: number): boolean {
  const last = "pair" in route ? route.pair + 1 : route.mono;
  return channels === 0 || last < channels;
}

/** The song before may have used an output that this interface does not have or that is now reserved. */
function routeIsFree(route: OutputRoute, channels: number, lifeTone: number | null): boolean {
  const first = "pair" in route ? route.pair : route.mono;
  const last = "pair" in route ? route.pair + 1 : route.mono;
  const reserved = lifeTone !== null && lifeTone >= first && lifeTone <= last;
  return routeExists(route, channels) && !reserved;
}

/**
 * Output for something that the previous song sent to `before`. If that one cannot be used, none is
 * suggested: falling back to 1-2 could send the guide to the audience.
 */
export function suggestRoute(
  before: OutputRoute | undefined,
  channels: number,
  lifeTone: number | null,
): OutputRoute | null {
  if (!before) {
    return defaultRoute(channels, lifeTone);
  }
  return routeIsFree(before, channels, lifeTone) ? before : null;
}

/** Output of the track with this file name. Case does not matter, as in Windows. */
export function routeByName(
  tracks: EntrySettings["tracks"],
  name: string,
): OutputRoute | undefined {
  const wanted = name.toLowerCase();
  return tracks.find((track) => track.name.toLowerCase() === wanted)?.settings.output;
}

/** Identifies a route in a `<select>`. */
export function routeKey(route: OutputRoute): string {
  return "pair" in route ? `pair:${route.pair}` : `mono:${route.mono}`;
}

export function parseRoute(key: string): OutputRoute | null {
  const [, kind, output] = key.match(/^(pair|mono):(\d+)$/) ?? [];
  if (output === undefined) {
    return null;
  }
  return kind === "pair" ? { pair: Number(output) } : { mono: Number(output) };
}

/** Buffer sizes to offer: the limits, the preferred one and the powers of two between them. */
export function bufferSizes({ min, max, preferred, step }: BufferSizeRange): number[] {
  const powers = Array.from({ length: 14 }, (_, exponent) => 2 ** exponent).filter(
    (size) => size > min && size < max && (!step || (size - min) % step === 0),
  );
  const sizes = new Set([min, ...powers, max]);
  if (preferred !== null) {
    sizes.add(preferred);
  }
  return [...sizes].sort((a, b) => a - b);
}

/** A correction ordered by the operator and not heard yet. */
export interface PendingRescue {
  kind: "hold" | "back" | "ahead";
  bars: number;
  moment: RescueMoment;
  song: number;
  /** Master clock when the order arrived. */
  arrived: number;
}

/**
 * Milliseconds from the order until the correction leaves the speakers. `null` if it has not
 * happened yet and `"lost"` if it no longer will.
 */
export function rescueTime(
  pending: PendingRescue,
  transport: TransportStatus,
  latencyMs: number,
): number | "lost" | null {
  const { correctedFrames, sampleRate, song, state, jumpScheduled } = transport;
  if (song !== pending.song || state !== "playing" || !sampleRate) {
    return "lost";
  }
  // While a jump waits, what took effect was another turn of a section being held. A hold only
  // jumps on the beat.
  const jumps = pending.kind !== "hold" || pending.moment !== "bar";
  const waiting = jumps && jumpScheduled;
  if (waiting || correctedFrames === null || correctedFrames <= pending.arrived) {
    return null;
  }
  return ((correctedFrames - pending.arrived) * 1000) / sampleRate + latencyMs;
}

/** `problem`: something will not sound, or the show will stop. */
export function severityOf(entry: EntryStatus): "problem" | "warning" | null {
  const { state, memory, settings } = entry;
  const broken = state !== "ready" && ("failed" in state || "needsRouting" in state);
  const files = [entry.rejectedFiles, entry.absentTracks, entry.unroutedTracks];
  const alone = !memory?.fit || memory.fit === "yes";
  const apart = Boolean(memory?.withNext && memory.withNext !== "yes");
  if (
    broken ||
    entry.unreadable ||
    files.some((names) => names.length > 0) ||
    entry.missingOutputs.length > 0 ||
    !alone ||
    (apart && settings.atEnd !== "stop")
  ) {
    return "problem";
  }
  return apart || entry.unknownDelay.length > 0 ? "warning" : null;
}

/** Whether the name of a file says that it is a click. */
export function isClickTrack(name: string): boolean {
  const plain = name.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
  return /(^|[^a-z])(click|clique|metronom|(clic|clk)([^a-z]|$))/.test(plain);
}

/** Whether the name of a file says that it is the guide, which only the band hears. */
export function isGuideTrack(name: string): boolean {
  return /(^|[^a-z])(guias?|guides?|cues?)([^a-z]|$)/.test(name.toLowerCase());
}

/** Taps further apart than this start another count. */
const TAP_LIMIT_MS = 3000;
const KEPT_TAPS = 16;

export function addTap(taps: number[], now: number): number[] {
  const last = taps.at(-1);
  const going = last !== undefined && now - last <= TAP_LIMIT_MS;
  return going ? [...taps, now].slice(-KEPT_TAPS) : [now];
}

/**
 * Tempo in quarter notes of whoever taps each beat, whose note is `unit`. Whole: tapping is no more
 * precise than that.
 */
export function tappedBpm(taps: number[], unit: number): number | null {
  const [first, last] = [taps[0], taps.at(-1)];
  if (first === undefined || last === undefined || last <= first) {
    return null;
  }
  const beats = ((taps.length - 1) * 60_000) / (last - first);
  return Math.round((beats * 4) / unit);
}

/** Something the operator may have forgotten in a song that works. */
export type Pending = "tempo" | "end" | "solo" | "silent" | "twoClicks" | "lostClick";

/**
 * What to review in the song at `index`. The tempo and the end are compared with the other songs: a
 * show without any tempo, or that stops after every song, is that way on purpose.
 */
export function pendingOf(entries: EntryStatus[], index: number): Pending[] {
  const settings = entries[index]?.settings;
  if (!settings) {
    return [];
  }
  const { tracks, tempo, withoutClick, atEnd, gain } = settings;
  const others = entries.filter((_, other) => other !== index).map(({ settings }) => settings);
  const isLast = index === entries.length - 1;
  // The last one has nothing to go on to.
  const followed = isLast ? [] : others.slice(0, -1);
  const joined = followed.filter(({ atEnd }) => atEnd !== "stop").length;
  const clicks = tracks.filter(({ name }) => isClickTrack(name));
  const recorded = clicks.some(({ settings }) => !settings.muted);
  const synthesized = tempo !== null && !withoutClick;
  const found: [Pending, boolean][] = [
    ["solo", tracks.some(({ settings }) => settings.solo)],
    ["silent", gain === 0],
    ["twoClicks", recorded && synthesized],
    ["lostClick", clicks.length > 0 && !recorded && !synthesized],
    ["tempo", !tempo && others.some(({ tempo }) => tempo)],
    ["end", atEnd === "stop" && joined * 2 > followed.length],
  ];
  return found.filter(([, applies]) => applies).map(([pending]) => pending);
}

/** In the units of the messages of the backend: 1 GB is a billion bytes. */
export function formatBytes(bytes: number, number: (value: number) => string): string {
  const megabytes = Math.ceil(bytes / 1_000_000);
  return megabytes < 1000
    ? `${number(megabytes)} MB`
    : `${number(Math.round(megabytes / 100) / 10)} GB`;
}

export function folderName(folder: string): string {
  return folder.split(/[\\/]/).filter(Boolean).at(-1) ?? folder;
}

export function showName(path: string): string {
  return folderName(path).replace(/\.stage$/i, "");
}
