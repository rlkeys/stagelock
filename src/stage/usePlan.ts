import { useEffect, useEffectEvent, useRef, useState } from "react";
import { type EntryStatus, engine } from "../engine.ts";
import { live, mixer, output, sequence } from "../status.ts";
import { useActions } from "../ui.tsx";
import { ADDABLE, type Addable, needsPause, type Plan, planOf, same, UNCUT } from "./plan.ts";

const MAX_UNDO = 50;
const EMPTY: Plan = { markers: [], actions: [], tempo: null, atEnd: "stop", trim: UNCUT };

interface Edits {
  /** The song they belong to. */
  id: number | undefined;
  /** Until the backend confirms it. */
  draft: Plan | null;
  history: Plan[];
}

export type Planner = ReturnType<typeof usePlan>;

/** The plan of a song, shown as the operator left it, and the changes that can be undone. */
export function usePlan(entry: EntryStatus | undefined) {
  const { run } = useActions();
  const id = entry?.id;
  const [stored, setStored] = useState<Edits>({ id, draft: null, history: [] });
  const edits = stored.id === id ? stored : { id, draft: null, history: [] };
  /** One change at a time, in order. */
  const queue = useRef<Promise<unknown>>(Promise.resolve());
  const plan = edits.draft ?? (entry ? planOf(entry.settings) : EMPTY);

  const send = async (id: number, next: Plan, before: Plan) => {
    if (!same(next.trim, before.trim)) {
      await engine.setSongTrim(id, next.trim, next.tempo);
    } else if (!same(next.tempo, before.tempo)) {
      await engine.setSongTempo(id, next.tempo);
    }
    if (!same(next.actions, before.actions)) {
      await engine.setSongActions(id, next.actions);
    }
    if (!same(next.markers, before.markers)) {
      await engine.setSongMarkers(id, next.markers);
    }
    if (!same(next.atEnd, before.atEnd)) {
      await engine.setSongEnd(id, next.atEnd);
    }
  };
  const change = (next: Plan, history: Plan[]) => {
    if (id === undefined) {
      return;
    }
    const before = plan;
    setStored({ id, draft: next, history });
    queue.current = queue.current.then(async () => {
      const done = await run(() => send(id, next, before));
      await Promise.all([sequence, live, mixer].map((polled) => polled.refresh()));
      setStored((now) =>
        now.id === id && now.draft === next
          ? { id, draft: null, history: done ? now.history : edits.history }
          : now,
      );
    });
  };

  const previous = edits.history.at(-1);
  return {
    plan,
    apply: (next: Plan) => {
      if (!same(next, plan)) {
        change(next, [...edits.history, plan].slice(-MAX_UNDO));
      }
    },
    undo: previous ? () => change(previous, edits.history.slice(0, -1)) : null,
  };
}

/** Where the song in the engine is for whoever listens: what is heard left it a little earlier. */
export function heardAt(): number {
  const transport = live.get()?.transport;
  if (!transport?.sampleRate) {
    return 0;
  }
  const late = transport.state === "playing" ? (output.get()?.health?.latencyMs ?? 0) / 1000 : 0;
  return Math.max(0, transport.positionFrames / transport.sampleRate - late);
}

/** M, S, R, T and N add; Delete removes; Ctrl+Z undoes. */
export function usePlanKeys(
  running: boolean,
  actions: { add: (kind: Addable) => void; undo: () => void; remove: () => void },
) {
  const onKeyDown = useEffectEvent((event: KeyboardEvent) => {
    const { target, repeat, altKey, shiftKey } = event;
    const typing =
      target instanceof HTMLElement &&
      target.matches("select, textarea, input:not([type=range], [type=checkbox])");
    if (typing || repeat || altKey || shiftKey) {
      return;
    }
    const key = event.key.toLowerCase();
    if (event.ctrlKey || event.metaKey) {
      if (key === "z") {
        event.preventDefault();
        actions.undo();
      }
      return;
    }
    const kind = Object.entries(ADDABLE).find(([letter]) => letter === key)?.[1];
    // On stage, a key pressed by mistake must not change what comes next. A marker is harmless.
    if (kind && (!running || kind === "marker")) {
      // The letter must not be typed in the name that is about to get the focus.
      event.preventDefault();
      actions.add(kind);
    } else if (key === "delete") {
      actions.remove();
    }
  });
  useEffect(() => {
    const listener = (event: KeyboardEvent) => onKeyDown(event);
    window.addEventListener("keydown", listener);
    return () => window.removeEventListener("keydown", listener);
  }, []);
}

/** Whether something can change now. `running`: its song is playing. */
export const canChange = (kind: Parameters<typeof needsPause>[0], running: boolean) =>
  !running || !needsPause(kind);
