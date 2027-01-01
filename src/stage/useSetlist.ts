import { useEffect, useEffectEvent, useState } from "react";
import { type EntrySettings, type EntryStatus, engine } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { live, mixer, sequence, useRunning, useTransport } from "../status.ts";
import { useActions } from "../ui.tsx";
import { folderName } from "../units.ts";
import { moved, movesTo, swapped } from "./order.ts";
import { clock } from "./timing.ts";

interface Undo {
  text: string;
  /** Order before the change. */
  order?: number[];
  removed?: { index: number; folder: string; settings: EntrySettings };
}

export type SetlistActions = ReturnType<typeof useSetlist>;

/** The songs of the show and everything that can be done to them. */
export function useSetlist(entries: EntryStatus[], current: number | null) {
  const { t } = useI18n();
  const { run } = useActions();
  const [selection, setSelection] = useState<number[]>([]);
  // The screen follows the show: only a song chosen to be prepared stays selected.
  const [followed, setFollowed] = useState(current);
  if (current !== followed) {
    setFollowed(current);
    if (selection.length === 1 && selection[0] === followed) {
      setSelection([]);
    }
  }
  const running = useRunning();
  /** Goes to the stage as soon as it is ready. */
  const [chosen, setChosen] = useState<number | null>(null);
  /** A paused song that gave way to another one, and where it was. */
  const [left, setLeft] = useState<{ id: number; seconds: number; played: number } | null>(null);
  // What was being prepared no longer matters, and must never interrupt what plays.
  if (running && (chosen !== null || left)) {
    setChosen(null);
    setLeft(null);
  }
  const [undo, setUndo] = useState<Undo | null>(null);
  /** Order shown until the backend confirms it. */
  const [wanted, setWanted] = useState<number[] | null>(null);

  const byId = new Map(entries.map((entry) => [entry.id, entry]));
  const saved = entries.map(({ id }) => id);
  const matches = (order: number[]) =>
    order.length === saved.length && order.every((id) => byId.has(id));
  const order = wanted && matches(wanted) ? wanted : saved;
  const canUndo = undo !== null && (!undo.order || matches(undo.order));
  const nameOf = (id: number) => folderName(byId.get(id)?.folder ?? "");

  async function reorder(next: number[], text: string | null) {
    setUndo(text === null ? null : { text, order });
    setWanted(next);
    await run(async () => {
      const { entries } = await engine.sequenceStatus();
      const all = entries.map(({ id }) => id);
      for (const { id, index } of movesTo(all, next)) {
        await engine.moveSong(id, index);
      }
    });
    await sequence.refresh();
    setWanted(null);
  }

  /** It waits for Play. */
  const goTo = (id: number) =>
    run(async () => {
      await engine.goToSong(id);
      setSelection([]);
      await Promise.all([sequence, live, mixer].map((polled) => polled.refresh()));
    });

  const show = useEffectEvent(async (id: number) => {
    setChosen(null);
    if (id === current) {
      return;
    }
    const { state, positionFrames = 0, startFrames = 0, sampleRate } = live.get()?.transport ?? {};
    const played = positionFrames - startFrames;
    if (current !== null && state === "paused" && sampleRate && played > 0) {
      const seconds = positionFrames / sampleRate;
      setLeft({ id: current, seconds, played: played / sampleRate });
    }
    await run(async () => {
      await engine.goToSong(id);
      await Promise.all([sequence, live, mixer].map((polled) => polled.refresh()));
    });
  });
  const hasOutput = Boolean(useTransport("sampleRate"));
  const isReady = hasOutput && chosen !== null && byId.get(chosen)?.state === "ready";
  useEffect(() => {
    if (chosen !== null && isReady) {
      void show(chosen);
    }
  }, [chosen, isReady]);

  const canReturn = left !== null && !running && left.id !== current && byId.has(left.id);

  return {
    songs: order.flatMap((id) => byId.get(id) ?? []),
    /** Up to two, the oldest first. */
    selected: selection.filter((id) => byId.has(id)),
    select: setSelection,
    /** Selects it and, if nothing plays, puts it on the stage, where it can be edited. */
    choose: (id: number) => {
      setSelection([id]);
      // Without an output, no song can be there.
      if (running || !live.get()?.transport.sampleRate) {
        return;
      }
      setChosen(id === current ? null : id);
      if (byId.get(id)?.state !== "ready") {
        // It is refused, but makes the song the next one to load.
        engine.goToSong(id).catch(() => {});
      }
    },
    goTo,
    /** Puts it on the stage as soon as it is ready. */
    cue: setChosen,
    returnText: canReturn
      ? t("stage.returnTo", { name: nameOf(left.id), time: clock(left.played) })
      : null,
    /** To the paused song, at the same position. */
    returnToLeft: () =>
      run(async () => {
        const rate = live.get()?.transport.sampleRate;
        if (left && rate) {
          const song = await engine.goToSong(left.id);
          await engine.seek(song, Math.round(left.seconds * rate));
          setLeft(null);
          setSelection([]);
          await Promise.all([sequence, live, mixer].map((polled) => polled.refresh()));
        }
      }),
    move: (id: number, to: number) => {
      if (to >= 0 && to < order.length && order.indexOf(id) !== to) {
        void reorder(moved(order, id, to), t("stage.undo.move", { name: nameOf(id) }));
      }
    },
    swap: (first: number, second: number) => {
      void reorder(swapped(order, first, second), t("stage.undo.swap"));
      setSelection([]);
    },
    remove: async (id: number) => {
      const index = order.indexOf(id);
      const neighbor = order[index + 1] ?? order[index - 1] ?? null;
      const removed = await run(async () => {
        const { entries } = await engine.sequenceStatus();
        const index = entries.findIndex((entry) => entry.id === id);
        const entry = entries[index];
        await engine.removeSong(id);
        if (entry) {
          const { folder, settings } = entry;
          const text = t("stage.undo.remove", { name: nameOf(id) });
          setUndo({ text, removed: { index, folder, settings } });
        }
      });
      await Promise.all([sequence, live, mixer].map((polled) => polled.refresh()));
      if (removed && id === current) {
        setChosen(neighbor);
      }
    },
    undoText: canUndo ? undo.text : null,
    undo: async () => {
      if (undo?.order) {
        await reorder(undo.order, null);
      } else if (undo?.removed) {
        const { index, folder, settings } = undo.removed;
        setUndo(null);
        await run(() => engine.restoreSong(index, folder, settings));
        await sequence.refresh();
      }
    },
    /** Another show took the place of this one. */
    forget: () => {
      setSelection([]);
      setChosen(null);
      setLeft(null);
      setUndo(null);
    },
  };
}
