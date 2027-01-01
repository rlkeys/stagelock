import { expect, test } from "vitest";
import type { EntryStatus, TempoChange } from "../engine.ts";
import {
  addChange,
  addMarker,
  addRepeat,
  addStop,
  barAt,
  beatLinesOf,
  dragged,
  edgeLines,
  firstBarOf,
  type Grip,
  hasLooseRepeat,
  isCut,
  linesOf,
  moveEdge,
  moveItem,
  neighborsOf,
  type Plan,
  plannedPasses,
  previewOf,
  removeItem,
  type Song,
  secondsAt,
  snapFirstBeat,
  snapTo,
  songOf,
  tidyChanges,
  UNCUT,
} from "./plan.ts";

const start: TempoChange = { bar: 0, beat: 0, bpm: 120, beats: 4, unit: 4, gradual: false };
/** 10 bars of 2 s, from 1 s on, and half a second left at the end. */
const song: Song = {
  sampleRate: 1000,
  length: 21.5,
  from: 0,
  until: 21.5,
  grid: {
    beats: Array.from({ length: 41 }, (_, beat) => 1 + beat / 2),
    bars: Array.from({ length: 11 }, (_, bar) => bar * 4),
  },
};
const empty: Plan = {
  markers: [],
  actions: [],
  tempo: { firstBeat: 1000, changes: [start] },
  atEnd: "stop",
  trim: UNCUT,
};
const repeat = (start: number, end: number, passes: number | null = 2) => ({
  repeat: { start, end, passes },
});

test("sticks to the nearest bar and to the end of the song, unless it is free", () => {
  const snap = (seconds: number) => snapTo(seconds, linesOf(song));
  expect([snap(0), snap(3.9), snap(4.1), snap(21.4)]).toEqual([1, 3, 5, 21.5]);
  expect(snapTo(3.9, null)).toBe(3.9);
  expect(linesOf({ ...song, grid: null })).toBeNull();
});

test("a place and its bar are the same thing", () => {
  expect(barAt(song, 3.4999)).toEqual({ bar: 1, beat: 1 });
  expect(barAt(song, 0.5)).toBeNull();
  expect(barAt(song, 21.5)).toEqual({ bar: 11, beat: 0 });
  expect(secondsAt(song, 1, 1)).toBe(3.5);
  expect(secondsAt(song, 11, 0)).toBe(21.5);
  // It is at the end of the song, where the bar is not whole.
  expect(secondsAt(song, 10, 1)).toBeNull();
  expect(secondsAt(song, 1, 4)).toBeNull();
  expect(secondsAt(song, 1.5, 0)).toBeNull();
});

test("nothing is added twice in the same place", () => {
  const first = addMarker(empty, "Chorus", 3, song);
  expect(first?.plan.markers).toEqual([{ name: "Chorus", at: 3000 }]);
  const again = first && addMarker(first.plan, "Other", 3, song);
  expect(again).toEqual({ plan: first?.plan, item: { kind: "marker", index: 0 } });
  const stop = addStop(empty, 3, song);
  expect(stop && addStop(stop.plan, 3, song)?.plan).toBe(stop?.plan);
  expect(addMarker(empty, "Late", 21.5, song)).toBeNull();
  expect(addStop(empty, 0, song)).toBeNull();
});

test("a new section has four bars, or as many as fit", () => {
  const added = (plan: Plan, seconds: number) =>
    addRepeat(plan, seconds, song)?.plan.actions.at(-1);
  expect(added(empty, 3)).toEqual(repeat(3000, 11_000));
  expect(added(empty, 19)).toEqual(repeat(19_000, 21_500));
  expect(added({ ...empty, actions: [repeat(5000, 9000)] }, 3)).toEqual(repeat(3000, 5000));
  const inside = addRepeat({ ...empty, actions: [repeat(5000, 9000)] }, 7, song);
  expect(inside?.item).toEqual({ kind: "action", index: 0 });
  expect(addRepeat({ ...empty, tempo: null }, 2, { ...song, grid: null })?.plan.actions).toEqual([
    repeat(2000, 10_000),
  ]);
});

test("a section moves whole or by its ends, and stays in the song", () => {
  const plan = { ...empty, actions: [repeat(3000, 7000)] };
  const move = (part: "start" | "end" | "whole", seconds: number) =>
    moveItem(plan, { kind: "action", index: 0 }, part, seconds, song).actions[0];
  expect(move("start", 5)).toEqual(repeat(5000, 7000));
  expect(move("start", 7)).toEqual(repeat(3000, 7000));
  expect(move("end", 99)).toEqual(repeat(3000, 21_500));
  expect(move("whole", 9)).toEqual(repeat(9000, 13_000));
  expect(move("whole", 21)).toEqual(repeat(3000, 7000));
});

test("the first beat moves a whole number of beats, and never before the song", () => {
  const snap = (seconds: number, firstBeat: number) =>
    snapFirstBeat({ firstBeat, changes: [start] }, seconds, 1000);
  expect([snap(0.6, 0), snap(0.2, 0), snap(1.6, 100)]).toEqual([0.5, 0, 1.6]);
  expect([snap(-3, 1000), snap(-3, 0)]).toEqual([0, 0]);
  expect(snap(-3, 1100)).toBeCloseTo(0.1);
});

test("with Ctrl, a drag goes on slowly from where it was, and sticks again without it", () => {
  const stick = (seconds: number, free: boolean) => snapTo(seconds, free ? null : linesOf(song));
  const follow = (grip: Grip, x: number, fine: boolean) => dragged(grip, x, 80, fine, stick);

  const start = { x: 0, seconds: 15, shown: 15, fine: false };
  const onBar = follow(start, 100, false);
  expect(onBar.shown).toBe(17);
  const fine = follow(onBar, 100, true);
  expect(fine.shown).toBe(17);
  // Every hundredth can be reached: a pixel is much less than that.
  expect(follow(fine, 101, true).shown).toBeCloseTo(17.00125);
  const placed = follow(fine, 180, true);
  expect(placed.shown).toBeCloseTo(17.1);
  // The key was released just before the button, and the pointer shook.
  expect(follow(follow(placed, 181, false), 183, false).shown).toBeCloseTo(17.1);
  expect(follow(placed, 190, false).shown).toBe(17);
  expect(follow(placed, 280, false)).toMatchObject({ shown: 19, fine: false });
});

test("the point where the next song starts moves the overlap", () => {
  const plan: Plan = { ...empty, atEnd: { overlap: 500 } };
  const next = { kind: "next", index: 0 } as const;
  expect(moveItem(plan, next, "whole", 19, song).atEnd).toEqual({ overlap: 2500 });
  expect(moveItem(plan, next, "whole", 0, song)).toBe(plan);
  expect(snapTo(18.4, beatLinesOf(song))).toBe(18.5);
  expect(snapTo(21.4, beatLinesOf(song))).toBe(21.5);
  // Exact on a beat, and in hundredths of a second anywhere else.
  const grid = { beats: [1, 19.0268], bars: [0, 1] };
  const sticks = (seconds: number) => snapTo(seconds, linesOf({ ...song, grid }));
  const onBeat = moveItem(plan, next, "whole", sticks(18.9), { ...song, grid });
  expect(onBeat.atEnd).toEqual({ overlap: 2473 });
  expect(moveItem(plan, next, "whole", 16.4968, song).atEnd).toEqual({ overlap: 5000 });
  const marked: Plan = { ...empty, markers: [{ name: "A", at: 0 }] };
  const marker = { kind: "marker", index: 0 } as const;
  expect(moveItem(marked, marker, "whole", 3.9068, song).markers[0]?.at).toBe(3910);
  expect(moveItem(plan, next, "whole", 21.499, song)).toBe(plan);
  expect(moveItem(plan, next, "whole", 0.001, song)).toBe(plan);
  expect(removeItem(plan, next).atEnd).toBe("continue");
});

test("changes of tempo stay in order", () => {
  const added = addChange(empty, 5, song);
  expect(added?.item).toEqual({ kind: "tempo", index: 1 });
  expect(added?.plan.tempo?.changes).toEqual([start, { ...start, bar: 2 }]);
  if (!added) {
    return;
  }
  const move = (index: number, seconds: number) =>
    moveItem(added.plan, { kind: "tempo", index }, "whole", seconds, song).tempo;
  expect(move(1, 7.5)?.changes[1]).toEqual({ ...start, bar: 3, beat: 1 });
  expect(move(1, 1)).toBe(added.plan.tempo);
  expect(move(0, 1.25)?.firstBeat).toBe(1250);
  // The first one is the tempo of the song: it cannot be left without.
  expect(removeItem(empty, { kind: "tempo", index: 0 })).toBe(empty);
  expect(addChange({ ...empty, tempo: null }, 5, { ...song, grid: null })).toBeNull();
});

test("another time signature only starts with a bar", () => {
  const waltz = { ...start, bar: 2, beats: 3 };
  const tempo = { firstBeat: 1000, changes: [start, waltz] };
  const moved = moveItem({ ...empty, tempo }, { kind: "tempo", index: 1 }, "whole", 7.5, song);
  expect(moved.tempo?.changes[1]).toEqual({ ...waltz, bar: 3 });
  // What comes in the middle of a bar has the signature of that bar.
  expect(tidyChanges([start, { ...waltz, beat: 1 }])[1]?.beats).toBe(4);
});

test("a gradual change always has where to go", () => {
  const ramp = { ...start, gradual: true };
  const changes = [ramp, { ...start, bar: 4, bpm: 140 }];
  const plan = { ...empty, tempo: { firstBeat: 1000, changes } };
  expect(removeItem(plan, { kind: "tempo", index: 1 }).tempo?.changes).toEqual([start]);
  // Halfway, both halves are gradual.
  const added = addChange(plan, 5, song)?.plan.tempo?.changes;
  expect(added?.map(({ gradual }) => gradual)).toEqual([true, true, false]);
  expect(added?.[1]?.bpm).toBeCloseTo(130);
});

test("tells when a section is not on the beats", () => {
  const loose = (start: number, end: number) =>
    hasLooseRepeat({ ...empty, actions: [repeat(start, end)] }, song);
  expect(loose(3000, 7500)).toBe(false);
  expect(loose(3000, 7300)).toBe(true);
  expect(loose(2900, 7000)).toBe(true);
  // 21.5 has no beat: the last one is at 21.
  expect(loose(3000, 21_500)).toBe(true);
  expect(hasLooseRepeat(empty, song)).toBe(false);
});

test("tells a prepared repeat from one of the operator", () => {
  const settings = {
    gain: 1,
    tracks: [],
    withoutClick: false,
    sampleRate: 1000,
    ...empty,
    actions: [repeat(3000, 7000, 4)],
  };
  const passes = (section: [number, number] | null) =>
    plannedPasses(settings, { section, sampleRate: 2000 });
  expect(passes([6000, 14_000])).toBe(4);
  expect(passes([6000, 10_000])).toBeNull();
  expect(passes(null)).toBeNull();
});

test("finds the markers before and after a position", () => {
  const marker = (name: string, seconds: number) => ({ name, at: seconds * 1000 });
  // Bars 0, 2 and 5. The last one is a little before its bar.
  const markers = [marker("C", 10.9), marker("A", 0.5), marker("B", 5)];
  const settings = { sampleRate: 1000, markers, trim: UNCUT };
  const entry = { seconds: 21.5, settings } as EntryStatus;
  const names = (seconds: number, grid = song.grid) => {
    const { previous, next } = neighborsOf(entry, grid, seconds);
    return [previous?.name, next?.name];
  };
  expect(names(0)).toEqual([undefined, "A"]);
  expect(names(1)).toEqual([undefined, "B"]);
  expect(names(4)).toEqual(["A", "B"]);
  // In its first bar, a part is not the previous one yet.
  expect(names(6.9)).toEqual(["A", "C"]);
  expect(names(7)).toEqual(["B", "C"]);
  expect(names(11)).toEqual(["B", undefined]);
  expect(names(20)).toEqual(["C", undefined]);

  // Stopped, the song goes to the exact place, so what counts is the time.
  expect(names(0.5, null)).toEqual([undefined, "B"]);
  expect(names(5.1, null)).toEqual(["B", "C"]);
});

/** The song as the backend gives it back, with its beats counted from the tempo map. */
const songWith = ({ tempo, trim }: Plan): Song => {
  const firstBeat = (tempo?.firstBeat ?? 0) / 1000;
  const beats = Array.from({ length: 60 }, (_, beat) => firstBeat + beat / 2);
  const inside = beats.filter((seconds) => seconds < 21.5);
  const bars = inside.flatMap((_, beat) => (beat % 4 === 0 ? [beat] : []));
  return songOf(trim, { ...song, grid: { beats: inside, bars } });
};
const cutAt = (plan: Plan, seconds: number) => moveEdge(plan, "start", seconds, songWith(plan));

test("the end is cut at a bar, and dragged back to the end of the files nothing is cut", () => {
  const cut = moveEdge(empty, "end", 17, song);
  expect(cut.trim).toEqual({ start: 0, end: 17_000, beats: 0 });
  expect(songOf(cut.trim, song).until).toBe(17);
  expect(moveEdge(cut, "end", 30, songOf(cut.trim, song)).trim).toEqual(UNCUT);
  // Something is always left.
  expect(moveEdge(cut, "end", -5, songOf(cut.trim, song)).trim.end).toBe(1000);
  expect(moveEdge(empty, "end", 16.4968, song).trim.end).toBe(16_500);
  // Files replaced by shorter ones play whole.
  expect(songOf({ ...UNCUT, start: 30_000 }, song)).toEqual(song);
});

test("the start sticks to the beats, which go on before the first one", () => {
  expect(edgeLines("start", empty.tempo, song)?.slice(0, 5)).toEqual([0, 0, 0.5, 1, 1.5]);
  expect(edgeLines("end", empty.tempo, song)).toEqual(linesOf(song));
  expect(edgeLines("start", null, { ...song, grid: null })).toBeNull();
});

test("the count starts at the cut, and goes back with it", () => {
  // There is only silence before the first beat.
  const silence = cutAt(empty, 0.5);
  expect([silence.tempo, silence.trim]).toEqual([empty.tempo, { ...UNCUT, start: 500 }]);

  // One extra beat.
  const extra = cutAt(empty, 1.5);
  expect([extra.tempo?.firstBeat, extra.trim.beats]).toEqual([1500, 1]);
  // The bars follow it while it is dragged.
  expect(previewOf(extra, empty, song).grid?.bars.slice(0, 2)).toEqual([1, 5]);
  expect(previewOf(empty, empty, song).grid).toBe(song.grid);
  // Too far, and then back to the same place.
  const far = cutAt(extra, 4);
  expect([far.tempo?.firstBeat, far.trim.beats]).toEqual([2000, 2]);
  expect(cutAt(far, 1.5)).toEqual(extra);
  expect(cutAt(far, 0)).toEqual(empty);

  // Whole bars do not change the map: they are only left out of the count.
  const bars = cutAt(empty, 5);
  expect([bars.tempo, bars.trim.beats]).toEqual([empty.tempo, 0]);
  expect(firstBarOf(songWith(bars))).toBe(2);
  expect(firstBarOf(songWith(extra))).toBe(0);
});

test("a cut leaves the changes of tempo where they are in the recording", () => {
  const faster = { ...start, bar: 3, bpm: 130 };
  const waltz = { ...start, bar: 6, beats: 3 };
  const plan: Plan = { ...empty, tempo: { firstBeat: 1000, changes: [start, faster, waltz] } };
  const cut = cutAt(plan, 1.5);
  // One beat less before it. A time signature can only change at the start of a bar.
  expect(cut.tempo?.changes).toEqual([start, { ...faster, bar: 2, beat: 3 }, waltz]);
  expect(cutAt(cut, 0)).toEqual(plan);
  const gradual: Plan = {
    ...empty,
    tempo: { firstBeat: 1000, changes: [{ ...start, gradual: true }, faster] },
  };
  expect(cutAt(gradual, 1.5).tempo).toEqual(gradual.tempo);
});

test("what is in a cut part stays there, without effect, and nothing is added there", () => {
  const kept = songOf({ start: 3000, end: 17_000, beats: 0 }, song);
  expect([isCut(kept, 1), isCut(kept, 3), isCut(kept, 17), isCut(kept, 19)]).toEqual([
    true,
    false,
    true,
    true,
  ]);
  expect([isCut(kept, 1, 5), isCut(kept, 3, 17), isCut(song, 0, 21.5)]).toEqual([
    true,
    false,
    false,
  ]);
  expect(addMarker(empty, "Early", 1, kept)).toBeNull();
  expect(addStop(empty, 3, kept)).toBeNull();
  expect(addRepeat(empty, 15, kept)?.plan.actions).toEqual([repeat(15_000, 17_000)]);
  const next = { kind: "next", index: 0 } as const;
  expect(moveItem(empty, next, "whole", 15, kept).atEnd).toEqual({ overlap: 2000 });
});
