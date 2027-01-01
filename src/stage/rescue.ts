import { useEffect, useRef, useState } from "react";
import {
  type EntryStatus,
  engine,
  type HoldSilence,
  type RescueMoment,
  type TransportStatus,
} from "../engine.ts";
import { usePolled } from "../polling.ts";
import { usePreference } from "../preferences.ts";
import { live, mixer, output, useTransport } from "../status.ts";
import { useActions } from "../ui.tsx";
import { type PendingRescue, rescueTime, soundsWhileHeld } from "../units.ts";
import { useBeats } from "./NowPlaying.tsx";
import { markersInOrder, neighborsOf } from "./plan.ts";

export const MOMENTS = ["bar", "beat"] as const;

/** What the tracks do while some bars are held. */
export const HOLD_SOUNDS = ["sound", "silence", "silenceFade"] as const;
export type HoldSound = (typeof HOLD_SOUNDS)[number];
export const useHoldSound = () => usePreference<HoldSound>("holdSound", HOLD_SOUNDS);

export type OrderKind = PendingRescue["kind"] | "position" | "marker";

export interface Order {
  kind: OrderKind;
  /** Of a correction. */
  bars: number;
  moment: RescueMoment;
  /** Of the marker. */
  name?: string;
  /** The button that ordered it. */
  by?: "previous" | "next";
}

export interface Rescue {
  /** The song is playing and has a tempo. */
  available: boolean;
  /** When what the operator orders happens. */
  moment: RescueMoment;
  setMoment: (moment: RescueMoment) => void;
  /** Milliseconds the last correction took to be heard. */
  lastTime: number | null;
  holdSound: HoldSound;
  setHoldSound: (sound: HoldSound) => void;
  /** Ordered and still waiting for the bar or the beat. `null` after reloading the screen too. */
  order: Order | null;
  /** Some jump is waiting. */
  waiting: boolean;
  /** Repeating until released. */
  held: boolean;
  /** Released, and finishing what it repeated. */
  leaving: boolean;
  /** One bar. Pressed again before the jump, one more. */
  back: () => void;
  ahead: () => void;
  /** Holds, or releases what is held. */
  hold: () => void;
  goTo: (frame: number) => Promise<unknown>;
  /** While playing, a song without a tempo has no bar to wait for. */
  canGoToMarker: boolean;
  goToMarker: (marker: number, name: string) => void;
  /** Names of the markers that `goToPrevious` and `goToNext` go to. `null` if there is none. */
  previous: string | null;
  next: string | null;
  goToPrevious: () => void;
  goToNext: () => void;
  cancel: () => void;
}

/** How the song was when a held section was released. */
type Released = Pick<TransportStatus, "song" | "correctedFrames"> & { section: [number, number] };

/** Still inside the section, without having gone back or anywhere else since. */
function isFinishing({ song, section, correctedFrames }: Released, now: TransportStatus): boolean {
  const [start, end] = section;
  return (
    now.state === "playing" &&
    now.song === song &&
    now.correctedFrames === correctedFrames &&
    now.positionFrames >= start &&
    now.positionFrames < end
  );
}

/** `entry`: the song in the engine. */
export function useRescue(entry: EntryStatus | undefined): Rescue {
  const { run } = useActions();
  const song = useTransport("song");
  const state = useTransport("state");
  const waiting = useTransport("jumpScheduled") ?? false;
  const held = useTransport("repeating") ?? false;
  const hasTempo = usePolled(mixer, ({ click }) => click !== null) ?? false;
  const [moment, setMoment] = usePreference("rescueMoment", MOMENTS);
  const [holdSound, setHoldSound] = useHoldSound();
  const [last, setLast] = useState<Order | null>(null);
  const newest = useRef<Order | null>(null);
  const [released, release] = useState<Released | null>(null);
  const grid = useBeats(entry);
  const { lastTime, measure } = useRescueTime();
  const available = song !== null && state === "playing" && hasTempo;
  const order = waiting ? last : null;
  const finishing =
    usePolled(live, ({ transport }) => released !== null && isFinishing(released, transport)) ??
    false;
  useEffect(() => {
    if (!finishing) {
      release(null);
    }
  }, [finishing]);
  const canGoToMarker = available || state === "stopped" || state === "paused";

  const change = (action: () => Promise<unknown>) =>
    run(async () => {
      await action();
      await live.refresh();
    });
  const remember = (ordered: Order) => {
    newest.current = ordered;
    setLast(ordered);
  };

  const correct = (
    kind: PendingRescue["kind"],
    action: (song: number, bars: number) => Promise<number>,
  ) => {
    if (song === null || !available) {
      return;
    }
    void change(async () => {
      // The jump may have just happened, or the last order may have just arrived.
      await live.refresh();
      const before = live.get()?.transport.jumpScheduled ? newest.current : null;
      const bars = kind !== "hold" && before?.kind === kind ? before.bars + 1 : 1;
      const arrived = await action(song, bars);
      remember({ kind, bars, moment });
      measure({ kind, bars, moment, song, arrived });
    });
  };
  const goToMarker = (marker: number, name: string, by?: Order["by"]) => {
    if (song !== null && canGoToMarker) {
      remember({ kind: "marker", bars: 0, moment, name, by });
      void change(() => engine.goToMarker(song, marker, moment));
    }
  };
  /** From a marker it is already going to, so pressing again goes one further. */
  const neighborsIn = ({ jumpTo, positionFrames, sampleRate }: TransportStatus) => {
    const from = order?.kind === "marker" && jumpTo !== null ? jumpTo : positionFrames;
    const beats = state === "playing" ? grid : null;
    return entry && canGoToMarker && sampleRate
      ? neighborsOf(entry, beats, from / sampleRate)
      : null;
  };
  const markerAt = (index: number | null) =>
    entry && markersInOrder(entry).find((marker) => marker.index === index);
  const previous = markerAt(
    usePolled(live, ({ transport }) => neighborsIn(transport)?.previous?.index ?? null),
  );
  const next = markerAt(
    usePolled(live, ({ transport }) => neighborsIn(transport)?.next?.index ?? null),
  );
  const silence: HoldSilence | null =
    holdSound === "sound"
      ? null
      : {
          keep: (entry?.settings.tracks ?? []).filter(soundsWhileHeld).map(({ name }) => name),
          fade: holdSound === "silenceFade",
        };
  const cancel = () => {
    if (waiting) {
      void change(engine.cancelJump);
    }
  };

  return {
    available,
    moment,
    setMoment,
    lastTime,
    holdSound,
    setHoldSound,
    order,
    waiting,
    held,
    leaving: finishing && !held,
    back: () => correct("back", (song, bars) => engine.jumpBars(song, -bars, moment)),
    ahead: () => correct("ahead", (song, bars) => engine.jumpBars(song, bars, moment)),
    hold: () => {
      if (order?.kind === "hold") {
        // It may take effect between one and the other.
        void change(async () => {
          await engine.cancelJump();
          await engine.releaseRepeat();
        });
      } else if (held) {
        const transport = live.get()?.transport;
        release(transport?.section ? { ...transport, section: transport.section } : null);
        void change(engine.releaseRepeat);
      } else {
        correct("hold", (song, bars) => engine.holdBars(song, bars, moment, silence));
      }
    },
    goTo: async (frame) => {
      if (state === "playing") {
        if (song !== null && available) {
          remember({ kind: "position", bars: 0, moment: "bar" });
          void change(() => engine.jumpToBarOf(song, frame));
        }
      } else if (song !== null) {
        await change(() => engine.seek(song, frame));
      }
    },
    canGoToMarker,
    goToMarker,
    previous: previous?.name ?? null,
    next: next?.name ?? null,
    goToPrevious: () => previous && goToMarker(previous.index, previous.name, "previous"),
    goToNext: () => next && goToMarker(next.index, next.name, "next"),
    cancel,
  };
}

/** Follows an order until it is heard. */
function useRescueTime() {
  const [pending, measure] = useState<PendingRescue | null>(null);
  const [lastTime, setLastTime] = useState<number | null>(null);
  useEffect(() => {
    if (!pending) {
      return;
    }
    return live.subscribe(() => {
      const status = live.get();
      const latency = output.get()?.health?.latencyMs ?? 0;
      const time = status && rescueTime(pending, status.transport, latency);
      if (time !== null) {
        measure(null);
        if (time !== "lost") {
          setLastTime(time);
        }
      }
    });
  }, [pending]);
  return { lastTime, measure };
}
