import type { SongBeats, TempoChange, TempoMap } from "../engine.ts";

/** How many values of an ascending list are not after `value`. */
function countUpTo(values: readonly number[], value: number): number {
  let [low, high] = [0, values.length];
  while (low < high) {
    const middle = (low + high) >> 1;
    if ((values[middle] ?? Number.POSITIVE_INFINITY) <= value) {
      low = middle + 1;
    } else {
      high = middle;
    }
  }
  return low;
}

/** Bar and beat at a position, from 0. `null` before the first beat. */
export function placeAt(grid: SongBeats, seconds: number): { bar: number; beat: number } | null {
  const index = countUpTo(grid.beats, seconds) - 1;
  const bar = countUpTo(grid.bars, index) - 1;
  const start = grid.bars[bar];
  return start === undefined ? null : { bar, beat: index - start };
}

/** Last change that already applies at this beat, and the one after it. */
function changesAt(
  { changes }: TempoMap,
  { bar, beat }: { bar: number; beat: number },
): [TempoChange | undefined, TempoChange | undefined] {
  const index = changes.findLastIndex(
    (change) => change.bar < bar || (change.bar === bar && change.beat <= beat),
  );
  return [changes[Math.max(index, 0)], changes[Math.max(index, 0) + 1]];
}

/** Tempo and time signature at a position. Before the first beat, the ones it will start with. */
export function tempoAt(
  tempo: TempoMap,
  grid: SongBeats,
  seconds: number,
): { bpm: number; beats: number; unit: number } | null {
  const place = placeAt(grid, seconds) ?? { bar: 0, beat: 0 };
  const [change, next] = changesAt(tempo, place);
  if (!change) {
    return null;
  }
  const { beats, unit } = change;
  const time = ({ bar, beat }: TempoChange) => grid.beats[(grid.bars[bar] ?? Number.NaN) + beat];
  const [start, end] = [time(change), next && time(next)];
  if (!change.gradual || !next || start === undefined || end === undefined) {
    return { bpm: change.bpm, beats, unit };
  }
  // The tempo varies equally every second.
  const part = Math.min(Math.max((seconds - start) / (end - start), 0), 1);
  return { bpm: change.bpm + (next.bpm - change.bpm) * part, beats, unit };
}

/** `1:02`. Rounded up when it counts down, so that it reaches zero at the end. */
export function clock(seconds: number, round: (value: number) => number = Math.floor): string {
  const whole = Math.max(0, round(seconds));
  return `${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, "0")}`;
}
