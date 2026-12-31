import type { EntrySettings, SongBeats, SongWaveform, TempoMap } from "../engine.ts";
import { isClickTrack, isGuideTrack } from "../units.ts";
import { placeAt } from "./timing.ts";

/** Below these heights, the waveform and the tempo scroll instead of shrinking. */
const WAVE = 92;
const LANE = 56;
const RULER = 26;
/** On each side, only for the handle of the line of the present. */
const EDGE = 12;
/** Where the line of the present stays, as a part of the width: there is more to see ahead. */
const NOW = 0.42;
/** Further than this from the clock, the song has jumped. */
const JUMP_SECONDS = 0.12;

const INK = "#0a0b0f";
const TEXT = "#cfd2da";
const SOFT = "#8b91a1";
const AMBER = "#d8973a";
const MINT = "#47a898";
const COMING = "#5f667a";
/** Seconds around a peak that make the body of the sound. */
const BODY_SECONDS = 0.06;
/** Below 1, quiet sounds are taller, closer to how they are heard: a few hits would flatten them. */
const CURVE = 0.7;
const NEUTRAL = "#a9adb9";

/** By the first word of the name, without accents. The others are neutral. */
const TONES: Record<string, string> = {};
for (const [color, words] of [
  ["#6b95d4", "intro introducao tema theme solo"],
  [MINT, "voz verso estrofe verse vocal"],
  ["#9482d0", "refrao coro chorus hook"],
  ["#c9769f", "final fim ending outro coda"],
] as const) {
  for (const word of words.split(" ")) {
    TONES[word] = color;
  }
}

export function markerTone(name: string): string {
  const plain = name.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
  return TONES[plain.match(/[a-z]+/)?.[0] ?? ""] ?? NEUTRAL;
}

/** Position shown at an instant, in milliseconds of the screen. */
export interface Motion {
  at: number;
  seconds: number;
}

/**
 * Follows the clock between two reads. Small differences are corrected little by little, so that
 * the waveform does not shake. `measured` is `null` when there is no new read.
 */
export function advance(last: Motion | null, at: number, measured: number | null): Motion {
  if (!last) {
    return { at, seconds: measured ?? 0 };
  }
  const expected = last.seconds + (at - last.at) / 1000;
  if (measured === null) {
    return { at, seconds: expected };
  }
  const gap = measured - expected;
  return { at, seconds: Math.abs(gap) > JUMP_SECONDS ? measured : expected + gap * 0.15 };
}

/** A beat takes about the same space in every song, but the time always runs at a readable pace. */
export function pixelsPerSecond(grid: SongBeats | null): number {
  const [first, last] = [grid?.beats[0], grid?.beats.at(-1)];
  if (!grid || first === undefined || last === undefined || last <= first) {
    return 60;
  }
  const beat = (last - first) / (grid.beats.length - 1);
  return Math.min(Math.max(42 / beat, 40), 110);
}

/** Heights from 0 to 1, one per peak of the waveform. */
export interface Envelope {
  perSecond: number;
  /** The loudest instants. */
  peaks: number[];
  /** About how loud it sounds, worked out from the peaks. */
  body: number[];
}

/**
 * Relative to the loudest peak: a quiet song is as readable as the others. Leaves out what the
 * audience does not hear: silent tracks, the guide and clicks.
 */
export function envelope(
  { peaksPerSecond, tracks }: SongWaveform,
  settings: EntrySettings["tracks"],
): Envelope {
  const solo = settings.some(({ settings }) => settings.solo);
  const audible = tracks.filter(({ name }) => {
    const track = settings.find((track) => track.name.toLowerCase() === name.toLowerCase());
    const silent = track && (track.settings.muted || (solo && !track.settings.solo));
    return !silent && !isClickTrack(name) && !isGuideTrack(name);
  });
  const length = Math.max(0, ...audible.map(({ peaks }) => peaks.length));
  // Tracks are independent sounds: together, their powers add up.
  const powers = Array.from({ length }, (_, index) =>
    audible.reduce((sum, { peaks }) => sum + (peaks[index] ?? 0) ** 2, 0),
  );
  const top = powers.reduce((top, power) => Math.max(top, power), 0) || 1;
  const height = (power: number) => Math.sqrt(power / top) ** CURVE;
  const around = Math.round(BODY_SECONDS * peaksPerSecond);
  return {
    perSecond: peaksPerSecond,
    peaks: powers.map(height),
    body: powers.map((power, index) => {
      const near = powers.slice(Math.max(0, index - around), index + around + 1);
      const mean = near.reduce((sum, power) => sum + power, 0) / near.length;
      // A wave sounds quieter than its peaks, as a sine does by 3 dB.
      return height(Math.min(power, mean / 2));
    }),
  };
}

export interface TempoLane {
  low: number;
  high: number;
  /** Two at the same instant when the tempo changes at once. */
  points: { seconds: number; bpm: number }[];
  changes: { seconds: number; kind: "faster" | "slower" | "sudden"; bpm: number }[];
}

/** `null` if the tempo is always the same. */
export function tempoLane({ changes }: TempoMap, grid: SongBeats): TempoLane | null {
  const known = changes.flatMap((change) => {
    const seconds = grid.beats[(grid.bars[change.bar] ?? Number.NaN) + change.beat];
    // Past the end of the song, it never applies.
    return seconds === undefined ? [] : [{ ...change, seconds }];
  });
  const lane: TempoLane = { low: Infinity, high: -Infinity, points: [], changes: [] };
  known.forEach(({ seconds, bpm, gradual }, index) => {
    const [before, next] = [known[index - 1], known[index + 1]];
    if (before && !before.gradual && before.bpm !== bpm) {
      lane.points.push({ seconds, bpm: before.bpm });
    }
    lane.points.push({ seconds, bpm });
    lane.low = Math.min(lane.low, bpm);
    lane.high = Math.max(lane.high, bpm);
    if (gradual && next && next.bpm !== bpm) {
      const kind = next.bpm > bpm ? "faster" : "slower";
      lane.changes.push({ seconds, kind, bpm: next.bpm });
    } else if (before && !before.gradual && before.bpm !== bpm) {
      lane.changes.push({ seconds, kind: "sudden", bpm });
    }
  });
  return lane.high > lane.low ? lane : null;
}

/** What does not change while the song plays. */
export interface Tape {
  /** Length of the song, in seconds. */
  length: number;
  /** Pixels per second. */
  scale: number;
  grid: SongBeats | null;
  envelope: Envelope;
  markers: { name: string; seconds: number }[];
  lane: TempoLane | null;
  text: {
    change: (change: TempoLane["changes"][number]) => string;
    bar: (bar: number) => string;
    time: (seconds: number) => string;
  };
}

export interface View {
  width: number;
  height: number;
  /** How much was scrolled vertically. */
  scroll: number;
  pixelRatio: number;
  font: string;
  seconds: number;
  /** Where a waiting jump lands. */
  landing: number | null;
  /** Section that repeats. */
  section: readonly [number, number] | null;
}

/** Name of a marker on the screen, to be pressed. */
export interface Flag {
  marker: number;
  left: number;
  right: number;
  top: number;
  bottom: number;
}

/**
 * Pixels of the song hidden before the left edge. At the start and at the end of the song nothing
 * scrolls, and the line of the present moves instead: there is no empty space.
 */
export function hiddenPixels(seconds: number, scale: number, length: number, width: number) {
  const end = Math.max(0, length * scale - width);
  return Math.min(Math.max(0, seconds * scale - width * NOW), end);
}

export function tapeHeight(tape: Tape, available: number): number {
  return Math.max(available, RULER + WAVE + (tape.lane ? LANE : 0) + 2);
}

/** Draws what is visible and returns the names of the markers. */
export function drawTape(g: CanvasRenderingContext2D, tape: Tape, view: View): Flag[] {
  const { height, scroll, pixelRatio, font } = view;
  const width = view.width - 2 * EDGE;
  const { scale, grid, length } = tape;
  g.setTransform(pixelRatio, 0, 0, pixelRatio, EDGE * pixelRatio, 0);
  g.clearRect(-EDGE, 0, view.width, height);

  // Everything moves by whole pixels and together, so nothing shakes.
  const snap = (value: number) => Math.round(value * pixelRatio) / pixelRatio;
  const hidden = snap(hiddenPixels(view.seconds, scale, length, width));
  const x = (seconds: number) => snap(seconds * scale) - hidden;
  const now = x(view.seconds);
  const from = hidden / scale;
  const to = Math.min(length, (hidden + width) / scale);

  const lane = tape.lane ? LANE : 0;
  const body = tapeHeight(tape, height) - RULER - 2;
  const wave = body - lane;
  const [left, right] = [Math.max(0, x(0)), Math.min(width, x(length))];

  const bars = visibleBars(grid, from, to);
  const flags: Flag[] = [];

  g.save();
  g.beginPath();
  g.rect(0, RULER, width, height - RULER);
  g.clip();
  g.translate(0, RULER - scroll);

  g.save();
  g.beginPath();
  g.roundRect(left, 0, Math.max(0, right - left), body, 10);
  g.clip();
  g.fillStyle = "#12151b";
  g.fillRect(left, 0, right - left, body);

  for (const { beats } of bars) {
    beats.forEach((seconds, beat) => {
      g.fillStyle = beat === 0 ? "#ffffff3a" : "#ffffff0f";
      g.fillRect(x(seconds), 0, 1, body);
    });
  }
  drawWave(g, tape, { from, to, now, x, width, middle: wave / 2 + 10, reach: wave / 2 - 16 });
  if (tape.lane) {
    drawLane(g, tape, tape.lane, { x, top: wave, width, font });
  }

  // A marker is a point: a line and its name at the start, and nothing after.
  g.font = `600 13px ${font}`;
  tape.markers.forEach(({ name, seconds }, marker) => {
    const start = x(seconds);
    const label = g.measureText(name).width + 18;
    if (start + label < 0 || start > width) {
      return;
    }
    g.fillStyle = markerTone(name);
    g.fillRect(start, 0, 3, wave);
    g.beginPath();
    g.roundRect(start, 0, label, 24, [0, 0, 6, 0]);
    g.fill();
    g.fillStyle = INK;
    g.fillText(name, start + 10, 17);
    const top = RULER - scroll;
    flags.push({ marker, left: start + EDGE, right: start + label + EDGE, top, bottom: top + 24 });
  });
  g.restore();

  const outline = (start: number, end: number, color: string) => {
    g.strokeStyle = color;
    g.lineWidth = 3;
    g.beginPath();
    g.roundRect(x(start) + 1.5, 1.5, x(end) - x(start) - 3, wave - 3, 6);
    g.stroke();
  };
  if (view.section) {
    const [start, end] = view.section;
    g.fillStyle = `${AMBER}26`;
    g.fillRect(x(start), 0, x(end) - x(start), wave);
    outline(start, end, AMBER);
  }
  const landing = view.landing === null ? null : landingBar(grid, view.landing, length);
  const away = landing && (x(landing.start) > width - 20 || x(landing.end) < 20);
  if (landing && !away) {
    outline(landing.start, landing.end, TEXT);
  }
  g.restore();

  // The ruler and the line of the present do not scroll vertically.
  g.font = `12px ${font}`;
  g.fillStyle = SOFT;
  let free = -1;
  const label = (text: string, seconds: number) => {
    if (x(seconds) >= free) {
      g.fillText(text, x(seconds) + 1, 16);
      free = x(seconds) + g.measureText(text).width + 8;
    }
  };
  for (const { bar, beats } of bars) {
    label(String(bar + 1), beats[0] ?? 0);
  }
  if (!grid) {
    for (let mark = Math.ceil(from / 5) * 5; mark < to; mark += 5) {
      label(tape.text.time(mark), mark);
    }
  }
  if (landing && away) {
    const text = tape.text.bar(landing.bar + 1);
    const box = g.measureText(text).width + 12;
    const edge = x(landing.end) < 20 ? 0 : width - box;
    g.fillStyle = TEXT;
    g.beginPath();
    g.roundRect(edge, 2, box, 20, 6);
    g.fill();
    g.fillStyle = INK;
    g.fillText(text, edge + 6, 16);
  }
  g.fillStyle = TEXT;
  g.fillRect(now - 1.5, 8, 3, height - 8);
  g.beginPath();
  g.moveTo(now - 9, 2);
  g.lineTo(now + 9, 2);
  g.lineTo(now + 9, 5);
  g.lineTo(now + 1.5, 14);
  g.lineTo(now - 1.5, 14);
  g.lineTo(now - 9, 5);
  g.fill();
  return flags;
}

/** Bars with some part between two instants, and where their beats are. */
function visibleBars(
  grid: SongBeats | null,
  from: number,
  to: number,
): { bar: number; beats: number[] }[] {
  const found = [];
  if (grid) {
    for (let bar = placeAt(grid, from)?.bar ?? 0; bar < grid.bars.length; bar++) {
      const beats = grid.beats.slice(grid.bars[bar], grid.bars[bar + 1]);
      if ((beats[0] ?? to) >= to) {
        break;
      }
      found.push({ bar, beats });
    }
  }
  return found;
}

/** The bar with an instant. The last one goes to the end of the song. */
export function landingBar(
  grid: SongBeats | null,
  seconds: number,
  length: number,
): { bar: number; start: number; end: number } | null {
  // The beats and the clock are rounded in different ways.
  const bar = grid && placeAt(grid, seconds + 0.001)?.bar;
  if (!grid || bar === undefined || bar === null) {
    return null;
  }
  const time = (bar: number) => grid.beats[grid.bars[bar] ?? Number.NaN] ?? length;
  return { bar, start: time(bar), end: time(bar + 1) };
}

/** The peaks and, inside them and stronger, the body of the sound. */
function drawWave(
  g: CanvasRenderingContext2D,
  { envelope: { perSecond, peaks, body }, length }: Tape,
  area: {
    from: number;
    to: number;
    now: number;
    x: (seconds: number) => number;
    width: number;
    middle: number;
    reach: number;
  },
) {
  const first = Math.max(0, Math.floor(area.from * perSecond) - 1);
  const last = Math.min(peaks.length, Math.ceil(area.to * perSecond) + 2);
  const shape = (heights: number[]) => {
    const path = new Path2D();
    const side = (index: number, up: number) =>
      path.lineTo(
        area.x((index + 0.5) / perSecond),
        area.middle - up * Math.max(0.5, (heights[index] ?? 0) * area.reach),
      );
    for (let index = first; index < last; index++) {
      side(index, 1);
    }
    for (let index = last - 1; index >= first; index--) {
      side(index, -1);
    }
    return path;
  };
  const [outer, inner] = [shape(peaks), shape(body)];
  const start = Math.max(0, area.x(0));
  const end = Math.min(area.width, area.x(length));
  for (const [color, left, right] of [
    [AMBER, start, area.now],
    [COMING, area.now, end],
  ] as const) {
    g.save();
    g.beginPath();
    g.rect(left, area.middle - area.reach, Math.max(0, right - left), 2 * area.reach);
    g.clip();
    g.fillStyle = `${color}80`;
    g.fill(outer);
    g.fillStyle = color;
    g.fill(inner);
    g.restore();
  }
}

/** Only the changes: the current tempo is already at the top of the screen. */
function drawLane(
  g: CanvasRenderingContext2D,
  { length, text }: Tape,
  { low, high, points, changes }: TempoLane,
  {
    x,
    top,
    width,
    font,
  }: { x: (seconds: number) => number; top: number; width: number; font: string },
) {
  const y = (bpm: number) => top + LANE - 10 - (22 * (bpm - low)) / (high - low);
  const line = new Path2D();
  line.moveTo(x(0), y(points[0]?.bpm ?? low));
  for (const { seconds, bpm } of points) {
    line.lineTo(x(seconds), y(bpm));
  }
  line.lineTo(x(length), y(points.at(-1)?.bpm ?? low));
  const area = new Path2D(line);
  area.lineTo(x(length), top + LANE);
  area.lineTo(x(0), top + LANE);

  g.fillStyle = "#141a1f";
  g.fillRect(x(0), top, x(length) - x(0), LANE);
  g.fillStyle = `${MINT}33`;
  g.fill(area);
  g.lineWidth = 2;
  g.lineJoin = "round";
  g.strokeStyle = MINT;
  g.stroke(line);

  g.font = `600 13px ${font}`;
  for (const change of changes) {
    const start = x(change.seconds);
    if (start > -200 && start < width) {
      g.fillStyle = MINT;
      g.fillRect(start, top, 2, LANE);
      g.fillStyle = "#a5c9c1";
      g.fillText(text.change(change), start + 9, top + 18);
    }
  }
}
