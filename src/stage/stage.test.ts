import { expect, test } from "vitest";
import type { SongBeats, TempoMap } from "../engine.ts";
import { moved, movesTo, swapped } from "./order.ts";
import { clock, placeAt, tempoAt } from "./timing.ts";

/** Applies the moves as `Sequence::move_to` does. */
function apply(all: number[], wanted: number[]): number[] {
  return movesTo(all, wanted).reduce((order, { id, index }) => moved(order, id, index), all);
}

test("a song dragged anywhere takes a single move", () => {
  const show = [1, 2, 3, 4, 5];
  for (const id of show) {
    for (let to = 0; to < show.length; to++) {
      const wanted = moved(show, id, to);
      expect(wanted.indexOf(id)).toBe(to);
      expect(apply(show, wanted)).toEqual(wanted);
      expect(movesTo(show, wanted).length).toBeLessThanOrEqual(1);
    }
  }
});

test("swaps two songs, and undoes it", () => {
  const show = [1, 2, 3, 4, 5];
  const wanted = swapped(show, 5, 2);
  expect(wanted).toEqual([1, 5, 3, 4, 2]);
  expect(apply(show, wanted)).toEqual(wanted);
  expect(apply(wanted, show)).toEqual(show);
});

test("songs that are not on the screen do not get in the way", () => {
  // 9 is still being prepared, and 7 was removed.
  const shown = apply([1, 9, 2, 3], [3, 7, 1, 2]).filter((id) => id !== 9);
  expect(shown).toEqual([3, 1, 2]);
});

const change = { bar: 0, beat: 0, bpm: 60, beats: 2, unit: 4, gradual: false };

test("follows bars, beats and time signatures", () => {
  // A pickup of half a second, a bar of 2/4 and then 3/8.
  const grid: SongBeats = { beats: [0.5, 1.5, 2.5, 3, 3.5, 4], bars: [0, 2, 5] };
  const tempo: TempoMap = {
    firstBeat: 0,
    changes: [change, { ...change, bar: 1, beats: 3, unit: 8 }],
  };

  expect(placeAt(grid, 0.4)).toBeNull();
  expect(placeAt(grid, 0.5)).toEqual({ bar: 0, beat: 0 });
  expect(placeAt(grid, 2.4)).toEqual({ bar: 0, beat: 1 });
  expect(placeAt(grid, 3.6)).toEqual({ bar: 1, beat: 2 });
  expect(placeAt(grid, 99)).toEqual({ bar: 2, beat: 0 });
  expect(placeAt({ beats: [], bars: [] }, 1)).toBeNull();
  expect(tempoAt(tempo, grid, 0)).toEqual({ bpm: 60, beats: 2, unit: 4 });
  expect(tempoAt(tempo, grid, 2.5)).toEqual({ bpm: 60, beats: 3, unit: 8 });
});

test("a gradual change shows the tempo of the moment", () => {
  const grid: SongBeats = { beats: [0, 1, 2, 3, 4], bars: [0, 2, 4] };
  const tempo: TempoMap = {
    firstBeat: 0,
    changes: [
      { ...change, gradual: true },
      { ...change, bar: 1, beat: 1, bpm: 90 },
    ],
  };

  expect(tempoAt(tempo, grid, 1.5)?.bpm).toBe(75);
  expect(tempoAt(tempo, grid, 3)?.bpm).toBe(90);
  expect(tempoAt(tempo, grid, 4)?.bpm).toBe(90);
});

test("writes times as a clock", () => {
  expect(clock(62.9)).toBe("1:02");
  expect(clock(61.1, Math.ceil)).toBe("1:02");
  expect(clock(-1)).toBe("0:00");
});
