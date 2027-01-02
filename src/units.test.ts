import { expect, test } from "vitest";
import type { EntrySettings, EntryStatus, OutputRoute, TransportStatus } from "./engine.ts";
import {
  addTap,
  beatSeconds,
  bufferSizes,
  dbToGain,
  defaultRoute,
  formatBytes,
  gainToDb,
  gapOf,
  isClickTrack,
  MAX_DB,
  MIN_DB,
  outputsInUse,
  type PendingRescue,
  parseRoute,
  pendingOf,
  rateToOpen,
  rescueTime,
  routeExists,
  routeKey,
  routeLabel,
  routesOf,
  severityOf,
  showName,
  soundsWhileHeld,
  suggestRoute,
  tappedBpm,
  trackByName,
} from "./units.ts";

test("converts the volume both ways, with silence at the bottom", () => {
  expect(dbToGain(0)).toBe(1);
  expect(dbToGain(MIN_DB)).toBe(0);
  expect(gainToDb(0)).toBe(MIN_DB);
  expect(gainToDb(dbToGain(-12))).toBeCloseTo(-12);
  // The engine refuses more than 2.
  expect(dbToGain(MAX_DB)).toBeLessThanOrEqual(2);
});

test("offers only outputs that exist, and recognizes each one", () => {
  expect(routesOf(3)).toEqual([{ pair: 0 }, { mono: 0 }, { mono: 1 }, { mono: 2 }]);
  for (const route of routesOf(16)) {
    expect(parseRoute(routeKey(route))).toEqual(route);
  }
  expect(parseRoute("")).toBeNull();
});

test("suggests outputs 1-2, unless the life tone uses them", () => {
  expect(defaultRoute(8, null)).toEqual({ pair: 0 });
  expect(defaultRoute(8, 2)).toEqual({ pair: 0 });
  expect(defaultRoute(1, null)).toEqual({ mono: 0 });
  expect(defaultRoute(0, null)).toBeNull();
  for (const lifeTone of [0, 1]) {
    expect(defaultRoute(2, lifeTone)).toBeNull();
  }
});

test("warns about outputs the interface does not have", () => {
  expect(routeExists({ pair: 0 }, 2)).toBe(true);
  expect(routeExists({ pair: 2 }, 3)).toBe(false);
  expect(routeExists({ mono: 2 }, 3)).toBe(true);
  expect(routeExists({ mono: 3 }, 3)).toBe(false);
  expect(routeExists({ mono: 3 }, 0)).toBe(true);
});

const transport: TransportStatus = {
  state: "playing",
  song: 1,
  positionFrames: 0,
  deviceFrames: 0,
  sampleRate: 48_000,
  startFrames: 0,
  songFrames: 1,
  waitFrames: 0,
  endingFrames: 0,
  repeating: false,
  jumpScheduled: false,
  section: null,
  silenced: false,
  jumpTo: null,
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

test("a show is called by its file, on any system", () => {
  expect(showName("C:\\shows\\Tour v1.2.stage")).toBe("Tour v1.2");
  expect(showName("/shows/tour.stage")).toBe("tour");
});

const good: EntryStatus = {
  id: 1,
  folder: "song",
  draft: false,
  state: { waiting: { reason: null } },
  settings: {
    gain: 1,
    tracks: [],
    tempo: null,
    withoutClick: false,
    trim: { start: 0, end: null, beats: 0 },
    actions: [],
    markers: [],
    atEnd: "stop",
    sampleRate: 48_000,
  },
  song: null,
  seconds: null,
  checked: true,
  drawable: true,
  unreadable: null,
  rejectedFiles: [],
  absentTracks: [],
  unroutedTracks: [],
  unknownDelay: [],
  missingOutputs: [],
  memory: { bytes: 1, fit: "yes", withNext: "yes" },
};

test("measures the gap between songs, negative when they overlap", () => {
  const gap = (atEnd: EntrySettings["atEnd"]) => gapOf({ ...good.settings, atEnd });
  expect(gap("stop")).toBe(0);
  expect(gap("continue")).toBe(0);
  expect(gap({ continueAfter: 96_000 })).toBe(2);
  expect(gap({ overlap: 24_000 })).toBe(-0.5);
});

test("tells problems from warnings in a song", () => {
  const joined = { ...good.settings, atEnd: "continue" as const };
  const apart = { bytes: 1, fit: "yes" as const, withNext: "notNow" as const };

  expect(severityOf(good)).toBeNull();
  expect(severityOf({ ...good, state: "ready", memory: null })).toBeNull();
  expect(severityOf({ ...good, unknownDelay: ["a.mp3"] })).toBe("warning");
  expect(severityOf({ ...good, memory: apart })).toBe("warning");
  expect(severityOf({ ...good, memory: apart, settings: joined })).toBe("problem");
  expect(severityOf({ ...good, memory: { ...apart, fit: "never", withNext: null } })).toBe(
    "problem",
  );
  expect(severityOf({ ...good, absentTracks: ["a.wav"] })).toBe("problem");
  expect(severityOf({ ...good, state: { needsRouting: { tracks: ["a.wav"] } } })).toBe("problem");
});

test("points out what a song seems to be missing", () => {
  const settings = { gain: 1, muted: false, solo: false, output: { pair: 0 } };
  const tempo = { firstBeat: 0, changes: [] };
  const song = (change: Partial<EntrySettings>): EntryStatus => ({
    ...good,
    settings: { ...good.settings, ...change },
  });
  const review = (...songs: Partial<EntrySettings>[]) => {
    const entries = songs.map(song);
    return entries.map((_, index) => pendingOf(entries, index));
  };

  // All alike: it is on purpose.
  expect(review({}, {}, {})).toEqual([[], [], []]);
  expect(review({ tempo }, {})).toEqual([[], ["tempo"]]);
  const recorded = { tracks: [{ name: "Click.wav", settings }] };
  const muted = { tracks: [{ name: "Click.wav", settings: { ...settings, muted: true } }] };
  expect(review({ ...recorded, tempo })).toEqual([["twoClicks"]]);
  expect(review({ ...recorded, tempo, withoutClick: true })).toEqual([[]]);
  expect(review(recorded)).toEqual([[]]);
  expect(review(muted)).toEqual([["lostClick"]]);
  expect(review({ ...muted, tempo })).toEqual([[]]);
  // Stopping is never pointed out, even when all the others go on.
  const joined = { atEnd: "continue" as const };
  expect(review(joined, {}, joined, joined)).toEqual([[], [], [], []]);
  const solo = { name: "a.wav", settings: { ...settings, solo: true } };
  expect(review({ tracks: [solo], gain: 0 })).toEqual([["solo", "silent"]]);
});

test("recognizes a click by the name of the file", () => {
  const clicks = [
    "Click.wav",
    "01 click track.wav",
    "ClickTrack.flac",
    "METRÔNOMO.mp3",
    "clk_L.wav",
  ];
  expect(clicks.filter(isClickTrack)).toEqual(clicks);
  expect(["Guia.wav", "clicheé.wav", "drums.wav", "clarinet.wav"].filter(isClickTrack)).toEqual([]);
});

test("knows how long a beat is", () => {
  expect(beatSeconds(120, 4)).toBe(0.5);
  // Eighth notes, in 6/8.
  expect(beatSeconds(120, 8)).toBe(0.25);
});

test("finds the tempo from the taps", () => {
  const tapAll = (times: number[]) => times.reduce(addTap, []);

  expect(tappedBpm(tapAll([0]), 4)).toBeNull();
  // Uneven taps, as from a person.
  expect(tappedBpm(tapAll([0, 510, 990, 1505, 2000]), 4)).toBe(120);
  // Eighth notes: the BPM is of quarter notes.
  expect(tappedBpm(tapAll([0, 250, 500]), 8)).toBe(120);
  // A pause starts over.
  expect(tappedBpm(tapAll([0, 500, 9000, 10_000]), 4)).toBe(60);
});

test("a new song follows the outputs of the previous one", () => {
  const settings = { gain: 1, muted: false, solo: false, output: { pair: 2 } };
  const previous = [{ name: "Guide.wav", settings }];

  expect(trackByName(previous, "guide.WAV")?.settings.output).toEqual({ pair: 2 });
  expect(trackByName(previous, "drums.wav")).toBeUndefined();
  expect(suggestRoute({ pair: 2 }, 4, null)).toEqual({ pair: 2 });
  expect(suggestRoute(undefined, 4, null)).toEqual({ pair: 0 });
  // Never to 1-2, where the audience would hear it.
  expect(suggestRoute({ pair: 2 }, 2, null)).toBeNull();
  expect(suggestRoute({ pair: 2 }, 4, 3)).toBeNull();
  expect(suggestRoute({ mono: 2 }, 4, 3)).toEqual({ mono: 2 });
});

test("joins the names the driver gives to a pair", () => {
  const pair = (left: string, right: string) => routeLabel({ pair: 0 }, [left, right]);

  expect(pair("Main L", "Main R")).toBe("Main L/R");
  expect(pair("Line 9", "Line 10")).toBe("Line 9-10");
  expect(pair("ADAT 1", "ADAT 5")).toBe("ADAT 1/5");
  expect(pair("Main", "Phones")).toBe("Main / Phones");
  expect(pair("Out", "Out")).toBe("Out");
  expect(pair("", "Phones")).toBe("Phones");
  expect(routeLabel({ mono: 1 }, ["Main L", "Main R"])).toBe("Main R");
  // WASAPI has no names.
  expect(routeLabel({ pair: 2 }, [])).toBe("");
});

test("offers only the buffer sizes of the interface", () => {
  expect(bufferSizes({ min: 15, max: 300, preferred: null, step: null })).toEqual([
    32, 64, 128, 256,
  ]);
});

test("shows memory in MB up to 1 GB", () => {
  expect(formatBytes(86_400_000, String)).toBe("87 MB");
  expect(formatBytes(2_764_800_000, String)).toBe("2.8 GB");
});

test("the guide and the click go on while holding in silence, unless the operator says otherwise", () => {
  const sounds = (name: string, whileHeld?: boolean) => soundsWhileHeld({ name, whileHeld });
  expect(["Guide.wav", "click.wav", "Guia.mp3"].every((name) => sounds(name))).toBe(true);
  expect(sounds("Drums.wav")).toBe(false);
  expect(sounds("Drums.wav", true)).toBe(true);
  expect(sounds("Guide.wav", false)).toBe(false);
});

test("finds the outputs in use in any song and by the click", () => {
  const track = (output: OutputRoute) => ({
    name: "a.wav",
    settings: { gain: 1, muted: true, solo: false, output },
  });
  const song = (...outputs: OutputRoute[]) => ({
    settings: { tracks: outputs.map(track) } as EntrySettings,
  });
  const click = { gain: 1, muted: false, output: null };
  expect(outputsInUse([], click)).toEqual([]);
  expect(
    outputsInUse([song({ pair: 2 }), song({ mono: 7 })], { ...click, output: { mono: 4 } }),
  ).toEqual([4, 2, 3, 7]);
});

test("does not insist on a sample rate that the interface no longer takes", () => {
  expect(rateToOpen(48_000, 44_100, [44_100])).toBe(44_100);
  expect(rateToOpen(48_000, 44_100, [44_100, 48_000])).toBe(48_000);
  expect(rateToOpen(null, 48_000, [44_100, 48_000])).toBe(48_000);
  expect(rateToOpen(48_000, null, [44_100])).toBe(44_100);
  // Before the list is ready.
  expect(rateToOpen(48_000, null, [])).toBe(48_000);
  expect(rateToOpen(null, null, [])).toBeNull();
});
