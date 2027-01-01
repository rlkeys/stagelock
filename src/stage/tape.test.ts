import { expect, test } from "vitest";
import type { SongBeats, TempoMap } from "../engine.ts";
import {
  advance,
  envelope,
  hiddenPixels,
  landingBar,
  markerTone,
  pixelsPerSecond,
  tempoLane,
  zoomed,
} from "./tape.ts";
import { levelAt } from "./waveform.ts";

const settings = { gain: 1, muted: false, solo: false, output: { mono: 0 } };
const change = { bar: 0, beat: 0, bpm: 120, beats: 2, unit: 4, gradual: false };

test("runs by itself between two reads and corrects itself little by little", () => {
  const start = advance(null, 1000, 10);
  expect(advance(start, 1500, null).seconds).toBeCloseTo(10.5);
  const corrected = advance(start, 1500, 10.52).seconds;
  expect(corrected).toBeGreaterThan(10.5);
  expect(corrected).toBeLessThan(10.51);
  // A jump is shown at once.
  expect(advance(start, 1500, 4).seconds).toBe(4);
});

test("the song fills the width, and only scrolls away from its ends", () => {
  // 100 s at 10 pixels per second, in 500 pixels.
  const hidden = (seconds: number) => hiddenPixels(seconds, 10, 100, 500);
  expect(hidden(0)).toBe(0);
  expect(hidden(20)).toBe(0);
  expect(hidden(50) - hidden(40)).toBe(100);
  expect(hidden(90)).toBe(500);
  expect(hidden(100)).toBe(500);
  // It all fits.
  expect(hiddenPixels(30, 10, 40, 500)).toBe(0);
});

test("zooms between the whole song and the closest useful view", () => {
  // 100 s in 500 pixels.
  expect(zoomed(50, 0, 100, 500)).toBe(50);
  expect(zoomed(50, 100, 100, 500)).toBeCloseTo(50 * Math.E);
  expect(zoomed(50, -9999, 100, 500)).toBe(5);
  expect(zoomed(50, 9999, 100, 500)).toBe(240);
});

test("a beat takes the same space, within limits", () => {
  const every = (seconds: number): SongBeats => ({ beats: [0, seconds, 2 * seconds], bars: [0] });
  expect(pixelsPerSecond(every(0.5)) * 0.5).toBeCloseTo(42);
  expect(pixelsPerSecond(every(0.2))).toBe(110);
  expect(pixelsPerSecond(every(3))).toBe(40);
  expect(pixelsPerSecond(null)).toBe(60);
  expect(pixelsPerSecond({ beats: [1], bars: [0] })).toBe(60);
});

test("draws only what the audience hears", () => {
  const track = (name: string, peaks: number[]) => ({ name, peaks });
  const waveform = {
    peaksPerSecond: 1,
    tracks: [track("Drums.wav", [100, 50]), track("Guia.wav", [255, 255]), track("Bass.wav", [0])],
  };
  const named = (name: string, change = {}) => ({ name, settings: { ...settings, ...change } });
  const peaks = (tracks: ReturnType<typeof named>[]) => envelope(waveform, tracks).peaks;
  expect(peaks([named("drums.wav"), named("Bass.wav")])).toEqual([1, 0.5 ** 0.7]);
  expect(peaks([named("Drums.wav", { muted: true })])).toEqual([0]);
  expect(peaks([named("Drums.wav"), named("Bass.wav", { solo: true })])).toEqual([0]);
  expect(envelope({ peaksPerSecond: 50, tracks: [] }, []).peaks).toEqual([]);
});

test("the body of the sound stays inside its peaks", () => {
  const tracks = [
    { name: "Drums.wav", peaks: [0, 0, 0, 0, 200, 0, 0, 0, 0, 100, 100, 100, 100, 100, 100, 100] },
  ];
  const { peaks, body } = envelope({ peaksPerSecond: 50, tracks }, []);
  expect(body.every((height, index) => height <= (peaks[index] ?? 0))).toBe(true);
  // A short hit sounds quieter than its peak tells, more than a steady sound does.
  expect((body[4] ?? 1) / (peaks[4] ?? 1)).toBeLessThan(0.5);
  expect((body[12] ?? 0) / (peaks[12] ?? 1)).toBeCloseTo(Math.SQRT1_2 ** 0.7);
});

test("shows the tempo only when it changes", () => {
  const grid: SongBeats = { beats: [0, 1, 2, 3, 4, 5], bars: [0, 2, 4] };
  const map = (...changes: TempoMap["changes"]) => tempoLane({ firstBeat: 0, changes }, grid);

  expect(map(change)).toBeNull();
  // Only the time signature.
  expect(map(change, { ...change, bar: 1, beats: 3 })?.changes).toEqual([
    { seconds: 2, kind: null, bpm: 120, signature: "3/4", index: 1 },
  ]);
  // After the end of the song.
  expect(map(change, { ...change, bar: 9, bpm: 90 })).toBeNull();
  expect(map(change, { ...change, bar: 1, bpm: 90 })).toEqual({
    low: 90,
    high: 120,
    points: [
      { seconds: 0, bpm: 120 },
      { seconds: 2, bpm: 120 },
      { seconds: 2, bpm: 90 },
    ],
    changes: [{ seconds: 2, kind: "sudden", bpm: 90, signature: null, index: 1 }],
  });
  const ramp = map({ ...change, gradual: true }, { ...change, bar: 1, beat: 1, bpm: 140 });
  expect(ramp?.points).toEqual([
    { seconds: 0, bpm: 120 },
    { seconds: 3, bpm: 140 },
  ]);
  expect(ramp?.changes).toEqual([
    { seconds: 0, kind: "faster", bpm: 140, signature: null, index: 0 },
    { seconds: 3, kind: null, bpm: 140, signature: null, index: 1 },
  ]);
});

test("finds the bar where a jump lands", () => {
  const grid: SongBeats = { beats: [0, 1, 2, 3], bars: [0, 2] };
  expect(landingBar(grid, 1.9999, 3.5)).toEqual({ bar: 1, start: 2, end: 3.5 });
  expect(landingBar(grid, 1, 3.5)).toEqual({ bar: 0, start: 0, end: 2 });
  expect(landingBar(null, 1, 3.5)).toBeNull();
});

test("the same part of the song has the same color", () => {
  expect(markerTone("Refrão 2")).toBe(markerTone("REFRAO"));
  expect(markerTone("Chorus")).toBe(markerTone("Refrão"));
  expect(markerTone("Voz entra")).not.toBe(markerTone("Refrão"));
  expect(markerTone("Convenção")).toBe(markerTone("8"));
});

test("the meter of a track follows its waveform", () => {
  const waveform = { peaksPerSecond: 50, tracks: [{ name: "a.wav", peaks: [255, 0, 0, 0, 51] }] };
  expect(levelAt(waveform, "a.wav", 0)).toBe(1);
  expect(levelAt(waveform, "a.wav", 0.07)).toBe(1);
  expect(levelAt(waveform, "a.wav", 0.08)).toBe(0.2);
  expect(levelAt(waveform, "a.wav", 9)).toBe(0);
  expect(levelAt(waveform, "b.wav", 0)).toBe(0);
});
