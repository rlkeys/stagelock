import { useRef, useState } from "react";
import type { PedalPress } from "../engine.ts";

/** What a pedal can do. */
export const PEDAL_ACTIONS = ["play", "stop", "previous", "back", "hold", "ahead", "next"] as const;
export type PedalAction = (typeof PEDAL_ACTIONS)[number];

/** Many pedals are a keyboard for the computer. The others are MIDI. */
export type Trigger = { key: string } | PedalPress;

export type Bindings = Partial<Record<PedalAction, Trigger>>;

/** Two presses closer than this are one, from a worn switch. */
const BOUNCE_MS = 60;
const STORED = "pedal";

/** Keys that are only held together with others. */
export const isModifier = (key: string) =>
  ["Shift", "Control", "Alt", "AltGraph", "Meta"].includes(key);

/** The same with Caps Lock on. */
export const keyTrigger = (key: string): Trigger => ({
  key: key.length === 1 ? key.toLowerCase() : key,
});

export function sameTrigger(a: Trigger, b: Trigger): boolean {
  if ("key" in a || "key" in b) {
    return "key" in a && "key" in b && a.key === b.key;
  }
  return a.port === b.port && a.kind === b.kind && a.channel === b.channel && a.number === b.number;
}

export function actionOf(bindings: Bindings, trigger: Trigger): PedalAction | undefined {
  return PEDAL_ACTIONS.find((action) => {
    const bound = bindings[action];
    return bound && sameTrigger(bound, trigger);
  });
}

/** A press does one thing: the action that had it loses it. */
export function bind(bindings: Bindings, action: PedalAction, trigger: Trigger): Bindings {
  const before = actionOf(bindings, trigger);
  const others = before ? unbind(bindings, before) : bindings;
  return { ...others, [action]: trigger };
}

export function unbind(bindings: Bindings, action: PedalAction): Bindings {
  const { [action]: _, ...others } = bindings;
  return others;
}

/** MIDI ports in use. The others stay free for other programs. */
export function portsOf(bindings: Bindings): string[] {
  const ports = Object.values(bindings).flatMap((bound) => ("port" in bound ? [bound.port] : []));
  return [...new Set(ports)].sort();
}

function isTrigger(value: unknown): value is Trigger {
  if (typeof value !== "object" || value === null) {
    return false;
  }
  const { key, port, kind, channel, number } = value as Record<string, unknown>;
  return (
    typeof key === "string" ||
    (typeof port === "string" &&
      (kind === "note" || kind === "control" || kind === "program") &&
      typeof channel === "number" &&
      typeof number === "number")
  );
}

/** Leaves out what it does not understand. */
export function parseBindings(text: string | null): Bindings {
  try {
    const stored: unknown = JSON.parse(text ?? "{}");
    const entries = Object.entries(stored ?? {});
    return Object.fromEntries(
      entries.filter(
        ([action, bound]) => PEDAL_ACTIONS.some((known) => known === action) && isTrigger(bound),
      ),
    );
  } catch {
    return {};
  }
}

export type Pedal = ReturnType<typeof usePedal>;

/** The pedal of this operator, kept on this computer. */
export function usePedal() {
  const [bindings, setBindings] = useState(() => parseBindings(localStorage.getItem(STORED)));
  /** The next press chooses what does this. */
  const [learning, learn] = useState<PedalAction | null>(null);
  const last = useRef<{ trigger: Trigger; at: number } | null>(null);
  const change = (next: Bindings) => {
    localStorage.setItem(STORED, JSON.stringify(next));
    setBindings(next);
  };
  return {
    bindings,
    learning,
    learn,
    forget: (action: PedalAction) => change(unbind(bindings, action)),
    /** What to do now, if anything. */
    press: (trigger: Trigger): PedalAction | null => {
      const at = performance.now();
      const before = last.current;
      last.current = { trigger, at };
      if (before && at - before.at < BOUNCE_MS && sameTrigger(before.trigger, trigger)) {
        return null;
      }
      if (learning) {
        change(bind(bindings, learning, trigger));
        learn(null);
        return null;
      }
      return actionOf(bindings, trigger) ?? null;
    },
  };
}
