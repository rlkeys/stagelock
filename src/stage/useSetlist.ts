import { useState } from "react";
import { type EntrySettings, type EntryStatus, engine } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { live, mixer, sequence } from "../status.ts";
import { useActions } from "../ui.tsx";
import { folderName } from "../units.ts";
import { moved, movesTo, swapped } from "./order.ts";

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

  /** `play`: at once. Otherwise it waits for Play. */
  const goTo = (id: number, play: boolean) =>
    run(async () => {
      await engine.goToSong(id);
      if (play) {
        await engine.play();
      }
      setSelection([]);
      await Promise.all([sequence, live, mixer].map((polled) => polled.refresh()));
    });

  return {
    songs: order.flatMap((id) => byId.get(id) ?? []),
    /** Up to two, the oldest first. */
    selected: selection.filter((id) => byId.has(id)),
    select: setSelection,
    goTo,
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
      await run(async () => {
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
      await sequence.refresh();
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
      setUndo(null);
    },
  };
}
