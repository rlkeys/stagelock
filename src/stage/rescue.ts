import { useState } from "react";
import { engine, type RescueMoment } from "../engine.ts";
import { usePolled } from "../polling.ts";
import { usePreference } from "../preferences.ts";
import { live, mixer, useTransport } from "../status.ts";
import { useActions } from "../ui.tsx";

const MOMENTS = ["bar", "beat"] as const;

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
  const [moment] = usePreference("rescueMoment", MOMENTS);
  const [bars, setBars] = useState(1);
  const [last, setLast] = useState<Order | null>(null);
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

  return {
    available,
    bars,
    setBars,
    order,
    waiting,
    held,
    back: () => send("back", (song) => engine.jumpBars(song, -bars, moment)),
    ahead: () => send("ahead", (song) => engine.jumpBars(song, bars, moment)),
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
        send("hold", (song) => engine.holdBars(song, bars, moment));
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
