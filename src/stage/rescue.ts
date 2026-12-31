import { useEffect, useState } from "react";
import { engine, type RescueMoment } from "../engine.ts";
import { usePolled } from "../polling.ts";
import { usePreference } from "../preferences.ts";
import { live, mixer, output, useTransport } from "../status.ts";
import { useActions } from "../ui.tsx";
import { type PendingRescue, rescueTime } from "../units.ts";

export const MOMENTS = ["bar", "beat"] as const;

export type OrderKind = "back" | "hold" | "ahead" | "position" | "marker";

export interface Order {
  kind: OrderKind;
  bars: number;
  moment: RescueMoment;
  /** Of the marker. */
  name?: string;
}

export interface Rescue {
  /** The song is playing and has a tempo. */
  available: boolean;
  /** When what the operator orders happens. */
  moment: RescueMoment;
  setMoment: (moment: RescueMoment) => void;
  /** Milliseconds the last correction took to be heard. */
  lastTime: number | null;
  bars: number;
  setBars: (bars: number) => void;
  /** Ordered and still waiting for the bar or the beat. `null` after reloading the screen too. */
  order: Order | null;
  /** Some jump is waiting. */
  waiting: boolean;
  /** Repeating until released. */
  held: boolean;
  back: () => void;
  ahead: () => void;
  /** Holds, or releases what is held. */
  hold: () => void;
  goTo: (frame: number) => Promise<unknown>;
  /** While playing, a song without a tempo has no bar to wait for. */
  canGoToMarker: boolean;
  goToMarker: (marker: number, name: string) => void;
  cancel: () => void;
}

export function useRescue(): Rescue {
  const { run } = useActions();
  const song = useTransport("song");
  const state = useTransport("state");
  const waiting = useTransport("jumpScheduled") ?? false;
  const held = useTransport("repeating") ?? false;
  const hasTempo = usePolled(mixer, ({ click }) => click !== null) ?? false;
  const [moment, setMoment] = usePreference("rescueMoment", MOMENTS);
  const [bars, setBars] = useState(1);
  const [last, setLast] = useState<Order | null>(null);
  const { lastTime, measure } = useRescueTime();
  const available = song !== null && state === "playing" && hasTempo;
  const order = waiting ? last : null;
  const canGoToMarker = available || state === "stopped" || state === "paused";

  const change = (action: () => Promise<unknown>) =>
    run(async () => {
      await action();
      await live.refresh();
    });
  const send = (kind: OrderKind, action: (song: number) => Promise<unknown>, when = moment) => {
    if (song === null || !available) {
      return;
    }
    setLast({ kind, bars, moment: when });
    void change(() => action(song));
  };

  const correct = (kind: PendingRescue["kind"], action: (song: number) => Promise<number>) =>
    send(kind, async (song) => measure({ kind, bars, moment, song, arrived: await action(song) }));

  return {
    available,
    moment,
    setMoment,
    lastTime,
    bars,
    setBars,
    order,
    waiting,
    held,
    back: () => correct("back", (song) => engine.jumpBars(song, -bars, moment)),
    ahead: () => correct("ahead", (song) => engine.jumpBars(song, bars, moment)),
    hold: () => {
      if (order?.kind === "hold") {
        // It may take effect between one and the other.
        void change(async () => {
          await engine.cancelJump();
          await engine.releaseRepeat();
        });
      } else if (held) {
        void change(engine.releaseRepeat);
      } else {
        correct("hold", (song) => engine.holdBars(song, bars, moment));
      }
    },
    goTo: async (frame) => {
      if (state === "playing") {
        send("position", (song) => engine.jumpToBarOf(song, frame), "bar");
      } else if (song !== null) {
        await change(() => engine.seek(song, frame));
      }
    },
    canGoToMarker,
    goToMarker: (marker, name) => {
      if (song !== null && canGoToMarker) {
        setLast({ kind: "marker", bars, moment, name });
        void change(() => engine.goToMarker(song, marker, moment));
      }
    },
    cancel: () => {
      if (waiting) {
        void change(engine.cancelJump);
      }
    },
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
