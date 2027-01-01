import { useMemo, useState } from "react";
import type { EntryStatus } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePreference } from "../preferences.ts";
import { useRunning } from "../status.ts";
import { Button } from "../ui.tsx";
import { Dialog } from "./Dialog.tsx";
import { useBeats } from "./NowPlaying.tsx";
import { Properties } from "./PlanFields.tsx";
import { type MenuPlace, PlanMenu } from "./PlanMenu.tsx";
import {
  type Addable,
  addItem,
  canRemove,
  type Item,
  linesOf,
  rateOf,
  removeItem,
  SNAPS,
  type Song,
  snapTo,
} from "./plan.ts";
import { canChange, heardAt, usePlan, usePlanKeys } from "./usePlan.ts";

export type InPlace = ReturnType<typeof useInPlace>;

/** Edits the song on stage on its own timeline: a menu, keys and dragging. */
export function useInPlace({
  entry,
  enabled,
  onItem,
}: {
  entry: EntryStatus | undefined;
  /** Nothing covers the timeline. */
  enabled: boolean;
  /** Something needs more than a place. */
  onItem: (item: Item) => void;
}) {
  const { t } = useI18n();
  const { plan, apply, undo } = usePlan(entry);
  const running = useRunning();
  const grid = useBeats(entry);
  const length = entry?.seconds ?? 0;
  const [snap, setSnap] = usePreference("snap", SNAPS);
  const [menu, setMenu] = useState<MenuPlace | null>(null);
  const song: Song = { sampleRate: entry ? rateOf(entry.settings) : 48_000, length, grid };
  const lines = useMemo(() => linesOf({ sampleRate: 1, length, grid }, snap), [length, grid, snap]);
  const stick = (seconds: number) => Math.min(Math.max(snapTo(seconds, lines), 0), length);

  const add = (kind: Addable, seconds: number, ask: boolean) => {
    const name = `${t("editor.marker")} ${plan.markers.length + 1}`;
    const added = addItem(plan, kind, stick(seconds), song, name);
    if (added) {
      apply(added.plan);
      if (ask && ASKS.includes(kind)) {
        onItem(added.item);
      }
    }
  };
  usePlanKeys(enabled && length > 0, running, {
    // Markers added in time with the music come one after the other: they are named later.
    add: (kind) => add(kind, heardAt(), !running),
    undo: () => undo?.(),
  });

  return {
    plan,
    apply,
    song,
    running,
    stick,
    openItem: onItem,
    openMenu: (place: MenuPlace) => {
      if (length > 0) {
        setMenu({ ...place, seconds: stick(place.seconds) });
      }
    },
    menu: menu && enabled && (
      <PlanMenu
        place={menu}
        song={song}
        running={running}
        snap={snap}
        onSnap={setSnap}
        onAdd={(kind) => add(kind, menu.seconds, true)}
        onEdit={onItem}
        onDelete={(item) => apply(removeItem(plan, item))}
        onUndo={undo}
        onClose={() => setMenu(null)}
      />
    ),
  };
}

/** They have more to choose than a place. */
const ASKS: readonly Addable[] = ["marker", "repeat", "tempo"];

const TITLES = { marker: "editor.marker", tempo: "editor.tempo", next: "editor.next" } as const;

/** For what needs more than a place: a name, a tempo, how many times. */
export function ItemDialog({
  item,
  inPlace: { plan, apply, song, running },
  onClose,
}: {
  item: Item;
  inPlace: InPlace;
  onClose: () => void;
}) {
  const { t } = useI18n();
  const action = item.kind === "action" ? plan.actions[item.index] : undefined;
  const title =
    item.kind === "action"
      ? t(action && "stop" in action ? "editor.stop" : "editor.repeat")
      : t(TITLES[item.kind]);
  const disabled = !canChange(item.kind, running);
  return (
    <Dialog
      title={title}
      onClose={onClose}
      footer={
        <>
          {canRemove(item) && (
            <Button
              disabled={disabled}
              onClick={() => {
                apply(removeItem(plan, item));
                onClose();
              }}
            >
              {t("editor.delete")}
            </Button>
          )}
          <Button look="main" className="ml-auto" onClick={onClose}>
            {t("setup.done")}
          </Button>
        </>
      }
    >
      <div className="flex flex-wrap items-center gap-2">
        <Properties
          item={item}
          plan={plan}
          song={song}
          disabled={disabled}
          focus={!running}
          onChange={apply}
          onDone={onClose}
        />
      </div>
      {disabled && <p className="text-soft">{t("editor.pauseFirst")}</p>}
    </Dialog>
  );
}
