import type {
  Action,
  AtEnd,
  EntrySettings,
  EntryStatus,
  Marker,
  Repeat,
  SongBeats,
  TempoChange,
  TempoMap,
  TransportStatus,
  Trim,
} from "../engine.ts";
import { beatSeconds } from "../units.ts";
import { placeAt, tempoAt } from "./timing.ts";

/** What the timeline of a song has, which is what its editor changes. */
export interface Plan {
  markers: Marker[];
  actions: Action[];
  tempo: TempoMap | null;
  atEnd: AtEnd;
  trim: Trim;
}

/** One of the two ends of a song, which are dragged to cut it. */
export type Edge = "start" | "end";

/** Something on the timeline, by its place in the plan. `next` is where the next song starts. */
export type Item =
  { kind: "marker" | "action" | "tempo"; index: number } | { kind: "next"; index: 0 };

/** What of a repeated section moves. Everything else moves whole. */
export type Part = "start" | "end" | "whole";

/** What is needed to turn seconds into frames and bars. */
export interface Song {
  sampleRate: number;
  /** Of its files, in seconds. */
  length: number;
  /** What plays of it. */
  from: number;
  until: number;
  grid: SongBeats | null;
}

const NEW_REPEAT_BARS = 4;
const NEW_REPEAT_SECONDS = 8;
/** Beats and frames are rounded in different ways. */
const CLOSE = 0.001;
/** What is left of a song is never shorter than this, in seconds. */
const SHORTEST = 1;

export function planOf({ markers, actions, tempo, atEnd, trim }: EntrySettings): Plan {
  return { markers, actions, tempo, atEnd, trim };
}

export const UNCUT: Trim = { start: 0, end: null, beats: 0 };

export function songOf(
  { start, end }: Trim,
  { sampleRate, length, grid }: Pick<Song, "sampleRate" | "length" | "grid">,
): Song {
  const from = start / sampleRate;
  const until = end === null ? length : Math.min(end / sampleRate, length);
  // The files may have been replaced by shorter ones: as in the engine, nothing is cut.
  const kept = until - from < 0.1 ? { from: 0, until: length } : { from, until };
  return { sampleRate, length, grid, ...kept };
}

/**
 * The song while a change to its plan is being dragged. The beats only come back from the engine
 * after it is released: until then, the bars are moved here, so that they follow the cut.
 */
export function previewOf(plan: Plan, saved: Plan, song: Song): Song {
  const moved = plan.trim.start === saved.trim.start ? 0 : plan.trim.beats - saved.trim.beats;
  const grid = song.grid && {
    ...song.grid,
    bars: song.grid.bars
      .map((bar) => bar + moved)
      .filter((bar) => song.grid?.beats[bar] !== undefined),
  };
  return songOf(plan.trim, moved ? { ...song, grid } : song);
}

/** How long a song plays. `null` until its files are examined. */
export function secondsOf({ settings, seconds }: Pick<EntryStatus, "settings" | "seconds">) {
  if (seconds === null) {
    return null;
  }
  const { from, until } = songOf(settings.trim, {
    sampleRate: rateOf(settings),
    length: seconds,
    grid: null,
  });
  return until - from;
}

/** The bar where the song starts, from 0: what was cut is not counted. */
export function firstBarOf({ grid, from }: Pick<Song, "grid" | "from">): number {
  const bars = from > 0 ? grid?.bars : undefined;
  const first = bars?.findIndex((bar) => (grid?.beats[bar] ?? 0) >= from - CLOSE) ?? 0;
  return Math.max(first, 0);
}

/** The rate used to count the frames of these settings. */
export const rateOf = ({ sampleRate }: EntrySettings) => sampleRate || 48_000;

const framesOf = (seconds: number, { sampleRate }: Song) => Math.round(seconds * sampleRate);

/** The markers inside the song, in the order they are heard, with their place in the settings. */
export function markersInOrder({ settings, seconds }: EntryStatus) {
  const sampleRate = rateOf(settings);
  const song = { sampleRate, length: seconds ?? 0, grid: null };
  const { from, until } = songOf(settings.trim, song);
  return settings.markers
    .map((marker, index) => ({ ...marker, index }))
    .filter(({ at }) => at / sampleRate >= from - CLOSE && at / sampleRate < until)
    .sort((a, b) => a.at - b.at);
}

/** Bar where a jump to a marker lands: the one of its nearest beat, as in the engine. */
function landingBar(grid: SongBeats, seconds: number): number {
  const place = placeAt(grid, seconds);
  const index = place ? (grid.bars[place.bar] ?? 0) + place.beat : -1;
  const before = grid.beats[index] ?? Number.NEGATIVE_INFINITY;
  const after = grid.beats[index + 1] ?? Number.POSITIVE_INFINITY;
  const nearest = after - seconds < seconds - before ? after : before;
  return placeAt(grid, nearest + CLOSE)?.bar ?? 0;
}

/**
 * Markers before and after a position. With the beats, for a song that is playing, they are told
 * apart by bar, since jumps land on the start of one: in the first bar of a part, the previous
 * marker is the part before.
 */
export function neighborsOf(entry: EntryStatus, grid: SongBeats | null, seconds: number) {
  const rate = rateOf(entry.settings);
  const placeOf = (at: number) => (grid ? landingBar(grid, at / rate) : at / rate);
  const now = grid ? (placeAt(grid, seconds + CLOSE)?.bar ?? -1) : seconds;
  const markers = markersInOrder(entry);
  return {
    previous: markers.findLast(({ at }) => placeOf(at) < now - CLOSE),
    next: markers.find(({ at }) => placeOf(at) > now + CLOSE),
  };
}

/** The start of each bar, where things stick. `null` without a tempo: anywhere. */
export function linesOf({ grid, length }: Pick<Song, "grid" | "length">): number[] | null {
  return grid && [...grid.bars.map((bar) => grid.beats[bar] ?? length), length];
}

/** Where the next song sticks: a pickup starts on any beat. `null` without a tempo: anywhere. */
export function beatLinesOf({ grid, length }: Pick<Song, "grid" | "length">): number[] | null {
  return grid && [...grid.beats, length];
}

export function snapTo(seconds: number, lines: number[] | null): number {
  if (!lines) {
    return seconds;
  }
  return lines.reduce(
    (best, line) => (Math.abs(line - seconds) < Math.abs(best - seconds) ? line : best),
    lines[0] ?? seconds,
  );
}

/** Bar and beat of a place, from 0. The end of the song counts as the start of one more bar. */
export function barAt(song: Song, seconds: number): { bar: number; beat: number } | null {
  if (!song.grid) {
    return null;
  }
  if (seconds > song.length - CLOSE) {
    return { bar: song.grid.bars.length, beat: 0 };
  }
  return placeAt(song.grid, seconds + CLOSE);
}

/** The opposite of `barAt`. `null` if the song does not have that beat. */
export function secondsAt({ grid, length }: Song, bar: number, beat: number): number | null {
  if (!grid || !Number.isInteger(bar) || !Number.isInteger(beat) || beat < 0) {
    return null;
  }
  if (bar === grid.bars.length && beat === 0) {
    return length;
  }
  const start = grid.bars[bar];
  const end = grid.bars[bar + 1] ?? grid.beats.length;
  return start === undefined || start + beat >= end ? null : (grid.beats[start + beat] ?? null);
}

/**
 * Where an edge of the song sticks: the end to the bars, and the start to the beats, since the bars
 * may still be wrong there. Before the first beat, they go on at its tempo. `null` without a tempo.
 */
export function edgeLines(edge: Edge, tempo: TempoMap | null, song: Song): number[] | null {
  const bars = linesOf(song);
  const [first] = tempo?.changes ?? [];
  if (edge === "end" || !bars || !tempo || !first) {
    return bars;
  }
  const beat = beatSeconds(first.bpm, first.unit);
  const start = tempo.firstBeat / song.sampleRate;
  const before = Array.from({ length: Math.floor(start / beat + CLOSE) }, (_, count) =>
    Math.max(0, start - (count + 1) * beat),
  );
  return [0, ...before.reverse(), ...(song.grid?.beats ?? [])];
}

/**
 * Cuts the song at an instant, or brings back what was cut. Exact where it sticks and, anywhere
 * else, in hundredths of a second.
 */
export function moveEdge(plan: Plan, edge: Edge, seconds: number, song: Song): Plan {
  const { from, until, length } = song;
  const onLine = edgeLines(edge, plan.tempo, song)?.includes(seconds);
  const place = onLine ? seconds : Math.round(seconds * 100) / 100;
  if (edge === "end") {
    const end = Math.max(place, Math.min(from + SHORTEST, length));
    const trim = { ...plan.trim, end: end >= length - CLOSE ? null : framesOf(end, song) };
    return { ...plan, trim };
  }
  const start = Math.max(0, Math.min(place, until - SHORTEST));
  const trim = { ...plan.trim, start: framesOf(start, song) };
  return countFrom(start, { ...plan, trim }, song);
}

/**
 * Makes a bar start at the cut, by moving the first beat less than a bar: whole bars that were cut
 * do not change the count. Every beat and every change of tempo stays on the same place of the
 * recording, and everything goes back to where it was when the cut does.
 */
function countFrom(start: number, plan: Plan, { grid, sampleRate }: Song): Plan {
  const { tempo, trim } = plan;
  const [first, ...others] = tempo?.changes ?? [];
  if (!tempo || !first || !grid) {
    return plan;
  }
  const beat = beatSeconds(first.bpm, first.unit);
  /** Beats of the recording, before any was moved. */
  const origin = tempo.firstBeat / sampleRate - trim.beats * beat;
  const placeOf = (change: TempoChange) => change.bar * first.beats + change.beat + trim.beats;
  const turn = others.findIndex((change) => !sameSignature(first, change));
  const before = turn < 0 ? others : others.slice(0, turn);
  const after = turn < 0 ? [] : others.slice(turn);
  /** Where the count starts again by itself. */
  const limit = after[0] ? placeOf(after[0]) - trim.beats : Number.POSITIVE_INFINITY;

  const next = grid.beats.findIndex((seconds) => seconds >= start - CLOSE);
  const early = Math.ceil((start - origin) / beat - CLOSE);
  const cut = next > 0 ? next + trim.beats : next < 0 ? Number.POSITIVE_INFINITY : early;
  const wanted = cut > 0 && cut < limit ? cut % first.beats : 0;
  const fits = !first.gradual && before.every((change) => placeOf(change) > wanted);
  const beats = fits ? wanted : 0;
  const moved = before.map((change) => {
    const place = placeOf(change) - beats;
    return { ...change, bar: Math.floor(place / first.beats), beat: place % first.beats };
  });
  return {
    ...plan,
    trim: { ...trim, beats },
    tempo: {
      firstBeat: Math.max(0, Math.round((origin + beats * beat) * sampleRate)),
      changes: [first, ...moved, ...after],
    },
  };
}

/** `null` if it is past the end of the song, where it never applies. */
export function changeSeconds(tempo: TempoMap, index: number, song: Song): number | null {
  const change = tempo.changes[index];
  if (!change || index === 0) {
    // Also while it is being dragged, when the beats still are where they were.
    return tempo.firstBeat / song.sampleRate;
  }
  const seconds = secondsAt(song, change.bar, change.beat);
  return seconds === song.length ? null : seconds;
}

/** Whether something has no effect, since it is in a part that was cut. */
export function isCut({ from, until, length }: Song, start: number, end = start): boolean {
  return start < from - CLOSE || end > until + CLOSE || (until < length && start > until - CLOSE);
}

/** How long before the end of the song the next one starts, in frames. */
export const overlapOf = (atEnd: AtEnd): number | null =>
  typeof atEnd === "object" && "overlap" in atEnd ? atEnd.overlap : null;

const replaced = <T>(list: T[], index: number, value: T) =>
  list.map((old, place) => (place === index ? value : old));

const sameSignature = (a: TempoChange | undefined, b: TempoChange) =>
  a?.beats === b.beats && a.unit === b.unit;

/**
 * Keeps what a map needs to be valid: a time signature only changes at the start of a bar, and the
 * last change has nowhere to move to gradually.
 */
export function tidyChanges(changes: TempoChange[]): TempoChange[] {
  const tidy: TempoChange[] = [];
  for (const change of changes) {
    const { beats, unit } = (change.beat > 0 && tidy.at(-1)) || change;
    tidy.push({
      ...change,
      beats,
      unit,
      gradual: change.gradual && tidy.length < changes.length - 1,
    });
  }
  return tidy;
}

/**
 * Where the first beat sticks: a whole number of beats from where it is now. The bars come from it,
 * so they cannot be used, and a click that already falls on the beats goes on doing so.
 */
export function snapFirstBeat(tempo: TempoMap, seconds: number, sampleRate: number): number {
  const now = tempo.firstBeat / sampleRate;
  const [first] = tempo.changes;
  if (!first) {
    return now;
  }
  const beat = beatSeconds(first.bpm, first.unit);
  const fewest = -Math.floor(now / beat + CLOSE);
  return Math.max(0, now + Math.max(Math.round((seconds - now) / beat), fewest) * beat);
}

/** How much slower than the pointer things move with Ctrl. A pixel is more than a hundredth. */
const FINE = 0.1;

/** Pixels the pointer has to move before a press becomes a drag. */
export const DRAG_START = 4;

/** What holds something that is being dragged. */
export interface Grip {
  /** Of the pointer. */
  x: number;
  /** Where it would be if it did not stick. */
  seconds: number;
  /** Where it is. */
  shown: number;
  fine: boolean;
}

/** Ctrl. Not Shift: pressed a few times, it makes Windows offer Sticky Keys. */
export const isFine = ({ ctrlKey, metaKey }: { ctrlKey: boolean; metaKey: boolean }) =>
  ctrlKey || metaKey;

/**
 * Follows the pointer. When the key of a `fine` drag is released, it only sticks again once the
 * pointer moves on: if the button is released right after the key, it stays where it was put.
 */
export function dragged(
  grip: Grip,
  x: number,
  scale: number,
  fine: boolean,
  stick: (seconds: number, free: boolean) => number,
): Grip {
  if (grip.fine && !fine && Math.abs(x - grip.x) < DRAG_START) {
    return grip;
  }
  const from = fine && !grip.fine ? grip.shown : grip.seconds;
  const seconds = from + ((x - grip.x) / scale) * (fine ? FINE : 1);
  return { x, seconds, shown: stick(seconds, fine), fine };
}

/**
 * Moves something to an instant: exact on a beat and, anywhere else, in hundredths of a second. The
 * first beat is always exact, since the bars come from it, and for the next song, it is how long it
 * overlaps this one that is rounded. The plan comes back as it was if it cannot be there.
 */
export function moveItem(plan: Plan, item: Item, part: Part, seconds: number, song: Song): Plan {
  const { from, until } = song;
  const last = until - 1 / song.sampleRate;
  const onLine =
    seconds === from || seconds === until || song.grid?.beats.includes(seconds) === true;
  const isFirstBeat = item.kind === "tempo" && item.index === 0;
  const tidy = (value: number) => (onLine || isFirstBeat ? value : Math.round(value * 100) / 100);
  const place = tidy(seconds);
  const at = framesOf(Math.min(Math.max(place, isFirstBeat ? 0 : from), last), song);
  if (item.kind === "marker") {
    const marker = plan.markers[item.index];
    return marker
      ? { ...plan, markers: replaced(plan.markers, item.index, { ...marker, at }) }
      : plan;
  }
  if (item.kind === "next") {
    const overlap = framesOf(tidy(until - seconds), song);
    const fits = overlap > 0 && overlap < framesOf(until - from, song);
    return fits ? { ...plan, atEnd: { overlap } } : plan;
  }
  if (item.kind === "tempo") {
    return moveChange(plan, item.index, seconds, at, song);
  }
  const action = plan.actions[item.index];
  if (!action) {
    return plan;
  }
  if ("stop" in action) {
    return at > framesOf(from, song)
      ? { ...plan, actions: replaced(plan.actions, item.index, { stop: { at } }) }
      : plan;
  }
  const moved = moveRepeat(action.repeat, part, place, song);
  return moved ? { ...plan, actions: replaced(plan.actions, item.index, { repeat: moved }) } : plan;
}

function moveRepeat(repeat: Repeat, part: Part, seconds: number, song: Song): Repeat | null {
  const total = framesOf(song.until, song);
  const to = Math.min(Math.max(framesOf(seconds, song), framesOf(song.from, song)), total);
  if (part === "start") {
    return to < repeat.end ? { ...repeat, start: to } : null;
  }
  if (part === "end") {
    return to > repeat.start ? { ...repeat, end: to } : null;
  }
  // The same number of bars, which may not take the same time somewhere else.
  const [start, end] = [repeat.start, repeat.end].map((frame) =>
    barAt(song, frame / song.sampleRate),
  );
  const target = barAt(song, seconds);
  const whole = start && end && target && start.beat === end.beat && target.beat === start.beat;
  const until = whole
    ? secondsAt(song, target.bar + end.bar - start.bar, target.beat)
    : seconds + (repeat.end - repeat.start) / song.sampleRate;
  if (until === null || framesOf(until, song) > total) {
    return null;
  }
  return { ...repeat, start: to, end: framesOf(until, song) };
}

function moveChange(plan: Plan, index: number, seconds: number, at: number, song: Song): Plan {
  const { tempo } = plan;
  const change = tempo?.changes[index];
  if (!tempo || !change) {
    return plan;
  }
  if (index === 0) {
    // Chosen by hand, it no longer goes back with the cut.
    return { ...plan, tempo: { ...tempo, firstBeat: at }, trim: { ...plan.trim, beats: 0 } };
  }
  const place = barAt(song, seconds);
  const before = tempo.changes[index - 1];
  const after = tempo.changes[index + 1];
  if (!place || !song.grid || place.bar >= song.grid.bars.length) {
    return plan;
  }
  const { bar } = place;
  const beat = sameSignature(before, change) ? place.beat : 0;
  const isAfter = (other: TempoChange) =>
    bar > other.bar || (bar === other.bar && beat > other.beat);
  const isBefore = (other: TempoChange) =>
    bar < other.bar || (bar === other.bar && beat < other.beat);
  // One change never crosses another: what is gradual would move to somewhere else.
  if ((before && !isAfter(before)) || (after && !isBefore(after))) {
    return plan;
  }
  const changes = replaced(tempo.changes, index, { ...change, bar, beat });
  return { ...plan, tempo: { ...tempo, changes: tidyChanges(changes) } };
}

export function removeItem(plan: Plan, { kind, index }: Item): Plan {
  const without = <T>(list: T[]) => list.filter((_, place) => place !== index);
  switch (kind) {
    case "marker":
      return { ...plan, markers: without(plan.markers) };
    case "action":
      return { ...plan, actions: without(plan.actions) };
    case "next":
      // It still starts by itself, but only at the end.
      return { ...plan, atEnd: "continue" };
    case "tempo":
      // The first one is the tempo of the song.
      return plan.tempo && index > 0
        ? { ...plan, tempo: { ...plan.tempo, changes: tidyChanges(without(plan.tempo.changes)) } }
        : plan;
  }
}

/** The plan with something new and what to select: the one already there, if there is. */
export type Added = { plan: Plan; item: Item } | null;

export function addMarker(plan: Plan, name: string, seconds: number, song: Song): Added {
  const at = framesOf(seconds, song);
  if (at < framesOf(song.from, song) || at >= framesOf(song.until, song)) {
    return null;
  }
  const same = plan.markers.findIndex((marker) => marker.at === at);
  return same >= 0
    ? { plan, item: { kind: "marker", index: same } }
    : {
        plan: { ...plan, markers: [...plan.markers, { name, at }] },
        item: { kind: "marker", index: plan.markers.length },
      };
}

export function addStop(plan: Plan, seconds: number, song: Song): Added {
  const at = framesOf(seconds, song);
  if (at <= framesOf(song.from, song) || at >= framesOf(song.until, song)) {
    return null;
  }
  const same = plan.actions.findIndex((action) => "stop" in action && action.stop.at === at);
  return same >= 0
    ? { plan, item: { kind: "action", index: same } }
    : withAction(plan, { stop: { at } });
}

const withAction = (plan: Plan, action: Action): Added => ({
  plan: { ...plan, actions: [...plan.actions, action] },
  item: { kind: "action", index: plan.actions.length },
});

/** A few bars, played twice, without touching the section that comes next. */
export function addRepeat(plan: Plan, seconds: number, song: Song): Added {
  const start = framesOf(seconds, song);
  const repeats = plan.actions.map((action) => ("repeat" in action ? action.repeat : null));
  const inside = repeats.findIndex((other) => other && start >= other.start && start < other.end);
  if (inside >= 0) {
    return { plan, item: { kind: "action", index: inside } };
  }
  const place = barAt(song, seconds);
  const bars = place && secondsAt(song, place.bar + NEW_REPEAT_BARS, place.beat);
  const wanted = place ? (bars ?? song.until) : seconds + NEW_REPEAT_SECONDS;
  const following = repeats.flatMap((other) => (other && other.start > start ? [other.start] : []));
  const end = Math.min(framesOf(Math.min(wanted, song.until), song), ...following);
  return end > start ? withAction(plan, { repeat: { start, end, passes: 2 } }) : null;
}

/** A change to the tempo that was already there, to be edited. */
export function addChange(plan: Plan, seconds: number, song: Song): Added {
  const { tempo } = plan;
  const place = barAt(song, seconds);
  const now = tempo && song.grid && tempoAt(tempo, song.grid, seconds + CLOSE);
  if (!now || !place || !song.grid || place.bar >= song.grid.bars.length) {
    return null;
  }
  const same = tempo.changes.findIndex(({ bar, beat }) => bar === place.bar && beat === place.beat);
  if (same >= 0) {
    return { plan, item: { kind: "tempo", index: same } };
  }
  const before = tempo.changes.filter(
    ({ bar, beat }) => bar < place.bar || (bar === place.bar && beat < place.beat),
  );
  // Inside a gradual change, what is left of it goes on being gradual.
  const gradual = before.at(-1)?.gradual ?? false;
  const change = { ...place, ...now, bpm: Math.round(now.bpm * 100) / 100, gradual };
  const changes = [...before, change, ...tempo.changes.slice(before.length)];
  return {
    plan: { ...plan, tempo: { ...tempo, changes: tidyChanges(changes) } },
    item: { kind: "tempo", index: before.length },
  };
}

/**
 * Whether some section starts or ends between two beats, where the count would break. A new tempo
 * moves the beats, but not what was already on the timeline.
 */
export function hasLooseRepeat({ actions }: Plan, { grid, sampleRate }: Song): boolean {
  const beats = grid?.beats ?? [];
  const loose = (frame: number) => {
    const seconds = frame / sampleRate;
    return Math.abs(snapTo(seconds, beats) - seconds) > CLOSE;
  };
  return (
    beats.length > 0 &&
    actions.some(
      (action) => "repeat" in action && (loose(action.repeat.start) || loose(action.repeat.end)),
    )
  );
}

/** How many times the section being repeated plays, if that was prepared. */
export function plannedPasses(
  settings: EntrySettings,
  { section, sampleRate }: Pick<TransportStatus, "section" | "sampleRate">,
): number | null {
  if (!section || !sampleRate) {
    return null;
  }
  const same = (planned: number, now: number) =>
    Math.abs(planned / rateOf(settings) - now / sampleRate) < CLOSE;
  for (const action of settings.actions) {
    if (
      "repeat" in action &&
      same(action.repeat.start, section[0]) &&
      same(action.repeat.end, section[1])
    ) {
      return action.repeat.passes;
    }
  }
  return null;
}

/** What can be put on a timeline, by the key that does it. */
export const ADDABLE = { m: "marker", s: "stop", r: "repeat", t: "tempo", n: "next" } as const;
export type Addable = (typeof ADDABLE)[keyof typeof ADDABLE];

/** The first tempo is the one of the whole song: there is always one. */
export const canRemove = (item: Item) => item.kind !== "tempo" || item.index > 0;

export function addItem(
  plan: Plan,
  kind: Addable,
  seconds: number,
  song: Song,
  /** Of a marker, until the operator chooses another one. */
  name: string,
): Added {
  switch (kind) {
    case "marker":
      return addMarker(plan, name, seconds, song);
    case "stop":
      return addStop(plan, seconds, song);
    case "repeat":
      return addRepeat(plan, seconds, song);
    case "tempo":
      return addChange(plan, seconds, song);
    case "next": {
      const item: Item = { kind: "next", index: 0 };
      const moved = moveItem(plan, item, "whole", seconds, song);
      return moved === plan ? null : { plan: moved, item };
    }
  }
}

/** The engine takes these ready made: they only change with the song stopped or paused. */
export const needsPause = (kind: Item["kind"] | Addable) => kind !== "marker" && kind !== "next";

export const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
