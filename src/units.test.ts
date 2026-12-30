import { expect, test } from "vitest";
import type { TransportStatus } from "./engine.ts";
import {
  bufferSizes,
  dbToGain,
  formatTime,
  gainToDb,
  MAX_DB,
  MIN_DB,
  type PendingRescue,
  parseRoute,
  rescueTime,
  routeKey,
  routesOf,
} from "./units.ts";

test("converts the volume both ways, with silence at the bottom", () => {
  expect(dbToGain(0)).toBe(1);
  expect(dbToGain(MIN_DB)).toBe(0);
  expect(gainToDb(0)).toBe(MIN_DB);
  expect(gainToDb(dbToGain(-12))).toBeCloseTo(-12);
  // The engine refuses more than 2.
  expect(dbToGain(MAX_DB)).toBeLessThanOrEqual(2);
});

test("formats the position", () => {
  expect(formatTime(0, 48_000)).toBe("0:00.000");
  expect(formatTime(48_000 * 62 + 24_000, 48_000)).toBe("1:02.500");
  expect(formatTime(47_999, 48_000)).toBe("0:00.999");
});

test("offers only outputs that exist, and recognizes each one", () => {
  expect(routesOf(3)).toEqual([{ pair: 0 }, { mono: 0 }, { mono: 1 }, { mono: 2 }]);
  for (const route of routesOf(16)) {
    expect(parseRoute(routeKey(route))).toEqual(route);
  }
  expect(parseRoute("")).toBeNull();
});

test("offers buffer sizes the driver accepts", () => {
  expect(bufferSizes({ min: 64, max: 512, preferred: 256, step: null })).toEqual([
    64, 128, 256, 512,
  ]);
  expect(bufferSizes({ min: 144, max: 480, preferred: 240, step: 48 })).toEqual([144, 240, 480]);
  expect(bufferSizes({ min: 256, max: 256, preferred: null, step: null })).toEqual([256]);
});

const transport: TransportStatus = {
  state: "playing",
  song: 1,
  positionFrames: 0,
  deviceFrames: 0,
  sampleRate: 48_000,
  songFrames: 1,
  waitFrames: 0,
  repeating: false,
  jumpScheduled: false,
  correctedFrames: null,
};
const jump: PendingRescue = {
  kind: "back",
  bars: 1,
  moment: "bar",
  song: 1,
  arrived: 48_000,
};

test("measures a correction from the order to the speakers", () => {
  const time = (change: Partial<TransportStatus>, pending = jump) =>
    rescueTime(pending, { ...transport, ...change }, 10);

  expect(time({})).toBeNull();
  // From an earlier correction.
  expect(time({ correctedFrames: 40_000 })).toBeNull();
  expect(time({ correctedFrames: 72_000 })).toBe(510);
  // Another turn of the held section, before the jump.
  expect(time({ correctedFrames: 72_000, jumpScheduled: true })).toBeNull();
  const hold: PendingRescue = { ...jump, kind: "hold" };
  expect(time({ correctedFrames: 72_000, jumpScheduled: true }, hold)).toBe(510);
  const onBeat: PendingRescue = { ...hold, moment: "beat" };
  expect(time({ correctedFrames: 72_000, jumpScheduled: true }, onBeat)).toBeNull();
  expect(time({ correctedFrames: 72_000, song: 2 })).toBe("lost");
  expect(time({ state: "paused" })).toBe("lost");
});
