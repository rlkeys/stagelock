import type { EntrySettings, SongBeats, SongWaveform, TempoMap } from "../engine.ts";
import { isClickTrack, isGuideTrack } from "../units.ts";
import { placeAt } from "./timing.ts";

/** Below these heights, the waveform and the tempo scroll instead of shrinking. */
const WAVE = 92;
const LANE = 56;
/** Of the line of the tempo over the waveform: the highest and the lowest. */
const TEMPO: [number, number] = [32, 46];
export const RULER = 26;
/** On each side, only for the handle of the line of the present. */
export const EDGE = 12;
/** Where the line of the present stays, as a part of the width: there is more to see ahead. */
const NOW = 0.42;
/** Further than this from the clock, the song has jumped. */
const JUMP_SECONDS = 0.12;

const INK = "#0a0b0f";
const TEXT = "#cfd2da";
const SOFT = "#8b91a1";
export const AMBER = "#d8973a";
const ALERT = "#dc6470";
const MINT = "#47a898";
export const COMING = "#5f667a";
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
  return { at, seconds: Math.abs(gap) > JUMP_SECONDS ? measured : expected + gap * 0.08 };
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
  changes: LaneChange[];
}

export interface LaneChange {
  seconds: number;
  /** `null` if the BPM does not change from here, such as where a gradual change ends. */
  kind: "gradual" | "sudden" | null;
  bpm: number;
  /** The new time signature, if it changes. */
  signature: string | null;
}

/** `null` without any change: the tempo and the time signature are already on top. */
export function tempoLane({ changes }: TempoMap, grid: SongBeats): TempoLane | null {
  const known = changes.flatMap((change) => {
    const seconds = grid.beats[(grid.bars[change.bar] ?? Number.NaN) + change.beat];
    // Past the end of the song, it never applies.
    return seconds === undefined ? [] : [{ ...change, seconds }];
  });
  const lane: TempoLane = { low: Infinity, high: -Infinity, points: [], changes: [] };
  known.forEach(({ seconds, bpm, beats, unit, gradual }, index) => {
    const [before, next] = [known[index - 1], known[index + 1]];
    if (before && !before.gradual && before.bpm !== bpm) {
      lane.points.push({ seconds, bpm: before.bpm });
    }
    lane.points.push({ seconds, bpm });
    lane.low = Math.min(lane.low, bpm);
    lane.high = Math.max(lane.high, bpm);
    const sameSignature = !before || (before.beats === beats && before.unit === unit);
    const signature = sameSignature ? null : `${beats}/${unit}`;
    if (gradual && next && next.bpm !== bpm) {
      lane.changes.push({ seconds, kind: "gradual", bpm: next.bpm, signature });
    } else if (before) {
      const kind = !before.gradual && before.bpm !== bpm ? "sudden" : null;
      lane.changes.push({ seconds, kind, bpm, signature });
    }
  });
  return lane.changes.length > 0 ? lane : null;
}

/** Something that happens by itself when the song gets there. */
export interface Sign {
  kind: "stop" | "repeat" | "next";
  seconds: number;
  /** Of a section. */
  end: number | null;
  text: string;
}

const SIGNS = { stop: ALERT, repeat: AMBER, next: MINT };
/** Beats closer than this only darken the screen. */
const MIN_BEAT = 6;
/** Pixels between the lines of what was cut. */
const HATCH = 10;

/** What does not change while the song plays. */
export interface Tape {
  /** Length of the files of the song, in seconds. */
  length: number;
  /** What plays of it. */
  from: number;
  until: number;
  /** In the editor: what was cut is drawn too, dimmed, and the tempo has a lane below. */
  editing: boolean;
  /** The bar where it starts, from 0. */
  firstBar: number;
  /** Pixels per second. */
  scale: number;
  grid: SongBeats | null;
  envelope: Envelope;
  /** With their place in the settings of the song. */
  markers: { name: string; seconds: number; index: number }[];
  signs: Sign[];
  lane: TempoLane | null;
  text: {
    change: (change: LaneChange) => string;
    bar: (bar: number) => string;
    time: (seconds: number) => string;
  };
}

/** A stretch of the song, wider than the screen, which then only slides. */
export interface View {
  width: number;
  height: number;
  /** How much was scrolled vertically. */
  scroll: number;
  pixelRatio: number;
  font: string;
  /** Pixels of the song before the left edge. */
  start: number;
  /** Color of the waveform. */
  color: string;
  /** Where a waiting jump lands. */
  landing: number | null;
  /** Section that repeats. */
  section: readonly [number, number] | null;
}

/** The name of a marker on the stretch, to be pressed. */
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

/** Pixels up or down along the ruler that make the song about 2.7 times closer or farther. */
const ZOOM_PIXELS = 100;
export const MAX_SCALE = 240;

/** Closer when dragged down. Never farther than the whole song, nor closer than what is useful. */
export function zoomed(scale: number, pixels: number, length: number, width: number): number {
  const fit = Math.min(width / Math.max(length, 1), MAX_SCALE);
  return Math.min(Math.max(scale * Math.exp(pixels / ZOOM_PIXELS), fit), MAX_SCALE);
}

/** Only in the editor: on the stage, a lane was left out of sight when the window was short. */
function laneHeight({ editing, lane }: Tape): number {
  return editing && lane ? LANE : 0;
}

export function tapeHeight(tape: Tape, available: number): number {
  return Math.max(available, RULER + WAVE + laneHeight(tape) + 2);
}

/** Draws a stretch and returns what can be pressed in it. */
export function drawTape(g: CanvasRenderingContext2D, tape: Tape, view: View): Flag[] {
  const { width, height, scroll, pixelRatio, font, start: hidden } = view;
  const { scale, grid, length } = tape;
  g.setTransform(pixelRatio, 0, 0, pixelRatio, 0, 0);
  g.clearRect(0, 0, width, height);

  const snap = (value: number) => Math.round(value * pixelRatio) / pixelRatio;
  const x = (seconds: number) => snap(seconds * scale) - hidden;
  const [first, last] = tape.editing ? [0, length] : [tape.from, tape.until];
  const from = Math.max(first, hidden / scale);
  const to = Math.min(last, (hidden + width) / scale);

  const body = tapeHeight(tape, height) - RULER - 2;
  const wave = body - laneHeight(tape);
  const [left, right] = [Math.max(0, x(first)), Math.min(width, x(last))];

  const bars = visibleBars(grid, from, to);
  const flags: Flag[] = [];
  g.save();
  g.beginPath();
  g.rect(0, RULER, width, height - RULER);
  g.clip();
  g.translate(0, RULER - scroll);

  g.save();
  g.beginPath();
  g.rect(left, 0, Math.max(0, right - left), body);
  g.clip();
  g.fillStyle = "#12151b";
  g.fillRect(left, 0, right - left, body);

  for (const { beats } of bars) {
    const [first = 0, second = Number.POSITIVE_INFINITY] = beats;
    const shown = (second - first) * scale < MIN_BEAT ? beats.slice(0, 1) : beats;
    shown.forEach((seconds, beat) => {
      g.fillStyle = beat === 0 ? "#ffffff3a" : "#ffffff0f";
      g.fillRect(x(seconds), 0, 1, body);
    });
  }
  const cuts = [
    { start: 0, end: tape.from },
    { start: tape.until, end: length },
  ].filter(({ start, end }) => tape.editing && end > start && end > from && start < to);
  const waveIn = (start: number, end: number, color: string) => {
    g.save();
    g.beginPath();
    g.rect(x(start), 0, x(end) - x(start), body);
    g.clip();
    drawWave(g, tape, { from, to, x, color, middle: wave / 2 + 10, reach: wave / 2 - 16 });
    g.restore();
  };
  waveIn(tape.from, tape.until, view.color);
  for (const { start, end } of cuts) {
    // Never as if it had been played.
    waveIn(start, end, COMING);
  }
  if (tape.lane) {
    if (tape.editing) {
      drawLane(g, tape, tape.lane, { x, top: wave });
    } else {
      drawTempo(g, tape, tape.lane, { x, width, font });
    }
  }

  drawSigns(g, tape.signs, { x, bottom: wave, width, font });

  // A marker is a point: a line and its name at the start, and nothing after.
  g.font = `600 13px ${font}`;
  tape.markers.forEach(({ name, seconds, index }) => {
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
    // The song is drawn below the ruler, and scrolls.
    const top = RULER - scroll;
    flags.push({ marker: index, left: start, right: start + label, top, bottom: top + 24 });
  });
  for (const { start, end } of cuts) {
    drawCut(g, Math.max(x(start), 0), Math.min(x(end), width), body, hidden);
  }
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
  const landing = view.landing === null ? null : landingBar(grid, view.landing, tape.until);
  if (landing) {
    outline(landing.start, landing.end, TEXT);
  }
  g.restore();

  // The ruler does not scroll vertically.
  g.font = `12px ${font}`;
  g.fillStyle = SOFT;
  let free = Number.NEGATIVE_INFINITY;
  const label = (text: string, seconds: number) => {
    if (x(seconds) >= free) {
      g.fillText(text, x(seconds) + 1, 16);
      free = x(seconds) + g.measureText(text).width + 8;
    }
  };
  for (const { bar, beats } of bars) {
    if (bar >= tape.firstBar && (beats[0] ?? 0) < tape.until) {
      label(String(bar + 1 - tape.firstBar), beats[0] ?? 0);
    }
  }
  if (!grid) {
    const first = Math.max(0, Math.ceil((from - tape.from) / 5) * 5);
    for (let mark = first; tape.from + mark < Math.min(to, tape.until); mark += 5) {
      label(tape.text.time(mark), tape.from + mark);
    }
  }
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
  return { bar, start: time(bar), end: Math.min(time(bar + 1), length) };
}

/** The peaks and, inside them and stronger, the body of the sound. */
function drawWave(
  g: CanvasRenderingContext2D,
  { envelope: { perSecond, peaks, body } }: Tape,
  area: {
    from: number;
    to: number;
    x: (seconds: number) => number;
    color: string;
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
  g.fillStyle = `${area.color}80`;
  g.fill(shape(peaks));
  g.fillStyle = area.color;
  g.fill(shape(body));
}

/** What was cut, with everything in it: dark, with diagonal lines that slide with the song. */
function drawCut(
  g: CanvasRenderingContext2D,
  left: number,
  right: number,
  height: number,
  hidden: number,
) {
  g.save();
  g.beginPath();
  g.rect(left, 0, right - left, height);
  g.clip();
  g.fillStyle = `${INK}b3`;
  g.fillRect(left, 0, right - left, height);
  g.strokeStyle = "#ffffff14";
  g.lineWidth = 1;
  g.beginPath();
  const first =
    left - ((((left + hidden) % HATCH) + HATCH) % HATCH) - Math.ceil(height / HATCH) * HATCH;
  for (let line = first; line < right; line += HATCH) {
    g.moveTo(line, height);
    g.lineTo(line + height, 0);
  }
  g.stroke();
  g.restore();
}

/** At the bottom of the waveform: the markers are at the top. */
function drawSigns(
  g: CanvasRenderingContext2D,
  signs: Sign[],
  {
    x,
    bottom,
    width,
    font,
  }: { x: (seconds: number) => number; bottom: number; width: number; font: string },
) {
  g.font = `600 12px ${font}`;
  for (const { kind, seconds, end, text } of signs) {
    const start = x(seconds);
    const label = g.measureText(text).width + 16;
    const until = end === null ? start + label : x(end);
    if (Math.max(until, start + label) < 0 || start > width) {
      continue;
    }
    g.fillStyle = SIGNS[kind];
    g.fillRect(start, 0, 2, bottom);
    if (end !== null) {
      g.fillRect(until - 2, 0, 2, bottom);
      g.fillRect(start, bottom - 3, until - start, 3);
    }
    // A stop may be where a section starts: one name above the other.
    const under = end === null ? bottom - 22 : bottom;
    g.fillRect(start, under - 20, label, 20);
    g.fillStyle = INK;
    g.fillText(text, start + 8, under - 6);
  }
}

/** The height of the tempo at each instant, over the whole song. */
function tempoLine(
  { length }: Tape,
  { low, high, points }: TempoLane,
  x: (seconds: number) => number,
  [top, bottom]: [number, number],
): { line: Path2D; y: (bpm: number) => number } {
  const y = (bpm: number) => bottom - ((bottom - top) * (bpm - low)) / (high - low || 1);
  const line = new Path2D();
  line.moveTo(x(0), y(points[0]?.bpm ?? low));
  for (const { seconds, bpm } of points) {
    line.lineTo(x(seconds), y(bpm));
  }
  line.lineTo(x(length), y(points.at(-1)?.bpm ?? low));
  return { line, y };
}

/** In the editor, below the waveform. Its changes are buttons, over the drawing. */
function drawLane(
  g: CanvasRenderingContext2D,
  tape: Tape,
  lane: TempoLane,
  { x, top }: { x: (seconds: number) => number; top: number },
) {
  const { line } = tempoLine(tape, lane, x, [top + LANE - 32, top + LANE - 10]);
  const [start, end] = [x(0), x(tape.length)];
  const area = new Path2D(line);
  area.lineTo(end, top + LANE);
  area.lineTo(start, top + LANE);

  g.fillStyle = "#14161d";
  g.fillRect(start, top, end - start, LANE);
  // Neutral: green is for what plays and what works.
  g.fillStyle = `${SOFT}33`;
  g.fill(area);
  g.lineWidth = 2;
  g.lineJoin = "round";
  g.strokeStyle = SOFT;
  g.stroke(line);
}

/** On the stage, over the waveform: between the names of the markers and the signs. */
function drawTempo(
  g: CanvasRenderingContext2D,
  tape: Tape,
  lane: TempoLane,
  { x, width, font }: { x: (seconds: number) => number; width: number; font: string },
) {
  const { line, y } = tempoLine(tape, lane, x, TEMPO);
  g.lineJoin = "round";
  // Dark around it, to stand out from the waveform.
  g.lineWidth = 6;
  g.strokeStyle = `${INK}b3`;
  g.stroke(line);
  g.lineWidth = 2;
  g.strokeStyle = TEXT;
  g.stroke(line);

  g.font = `600 12px ${font}`;
  for (const change of lane.changes) {
    const start = x(change.seconds);
    if (start < -200 || start > width) {
      continue;
    }
    const text = tape.text.change(change);
    // Where a gradual change starts, the line is not at its BPM yet.
    const at = y(lane.points.findLast(({ seconds }) => seconds <= change.seconds)?.bpm ?? lane.low);
    g.fillStyle = `${INK}d9`;
    g.beginPath();
    g.roundRect(start + 6, at + 5, g.measureText(text).width + 14, 18, 4);
    g.fill();
    g.fillStyle = TEXT;
    g.beginPath();
    g.arc(start + 1, at, 4, 0, 2 * Math.PI);
    g.fill();
    g.fillText(text, start + 13, at + 18);
  }
}
