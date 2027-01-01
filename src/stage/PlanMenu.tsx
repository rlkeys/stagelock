import { type ReactNode, useEffect, useEffectEvent } from "react";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { Popover } from "./Popover.tsx";
import { ADDABLE, type Addable, barAt, canRemove, type Item, type Song } from "./plan.ts";
import { clock } from "./timing.ts";
import { canChange } from "./usePlan.ts";

export interface MenuPlace {
  /** On the screen. */
  x: number;
  y: number;
  /** Where something new goes. */
  seconds: number;
  /** What was pressed. */
  item: Item | null;
}

const WIDTH = 280;
const HEIGHT = 378;
/** The controls of the show are never covered. */
const CONTROLS = 68;

/** Everything that can be done at a place of the timeline, with its keys. */
export function PlanMenu({
  place: { x, y, seconds, item },
  song,
  running,
  onAdd,
  onEdit,
  onDelete,
  onUndo,
  onClose,
}: {
  place: MenuPlace;
  song: Song;
  /** This song is playing. */
  running: boolean;
  onAdd: (kind: Addable) => void;
  /** `null`: there is no need, since it is already on the screen. */
  onEdit: ((item: Item) => void) | null;
  onDelete: (item: Item) => void;
  onUndo: (() => void) | null;
  onClose: () => void;
}) {
  const { t } = useI18n();
  const onKeyDown = useEffectEvent((event: KeyboardEvent) => {
    if (event.key === "Escape") {
      onClose();
    }
  });
  useEffect(() => {
    const listener = (event: KeyboardEvent) => onKeyDown(event);
    window.addEventListener("keydown", listener);
    return () => window.removeEventListener("keydown", listener);
  }, []);

  const bar = barAt(song, seconds);
  const choose = (action: () => void) => () => {
    onClose();
    action();
  };
  return (
    <Popover
      label={t("editor.title")}
      className="fixed p-1.5"
      style={{
        width: WIDTH,
        left: `min(${x}px, calc(100vw - ${WIDTH + 8}px))`,
        top: `max(8px, min(${y}px, calc(100vh - ${HEIGHT + CONTROLS}px)))`,
      }}
      onClose={onClose}
    >
      <div role="menu" aria-label={t("editor.title")} className="flex flex-col">
        {item && (
          <>
            {onEdit && (
              <Entry disabled={!canChange(item.kind, running)} onPress={choose(() => onEdit(item))}>
                {t("editor.edit")}
              </Entry>
            )}
            {canRemove(item) && (
              <Entry
                disabled={!canChange(item.kind, running)}
                onPress={choose(() => onDelete(item))}
              >
                {t("editor.delete")}
              </Entry>
            )}
            <hr className="my-1 border-off" />
          </>
        )}
        <p className="px-2.5 py-1 text-soft text-xs">
          {t("editor.addAt", {
            place: bar ? t("stage.bar", { bar: bar.bar + 1 }) : clock(seconds),
          })}
        </p>
        {Object.entries(ADDABLE).map(([key, kind]) => (
          <Entry
            key={kind}
            shortcut={key.toUpperCase()}
            title={t(`editor.${kind}Hint`)}
            disabled={!canChange(kind, running) || (kind === "tempo" && !song.grid)}
            onPress={choose(() => onAdd(kind))}
          >
            {t(`editor.${kind}`)}
          </Entry>
        ))}
        {running && <p className="px-2.5 py-1 text-soft text-xs">{t("editor.pauseFirst")}</p>}
        <hr className="my-1 border-off" />
        {song.grid && <p className="px-2.5 py-1 text-soft text-xs">{t("editor.dragHint")}</p>}
        <Entry shortcut="Ctrl+Z" disabled={!onUndo} onPress={choose(() => onUndo?.())}>
          {t("editor.undo")}
        </Entry>
      </div>
    </Popover>
  );
}

function Entry({
  shortcut,
  title,
  disabled,
  onPress,
  children,
}: {
  shortcut?: string;
  title?: string;
  disabled: boolean;
  onPress: () => void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      role="menuitem"
      title={title}
      disabled={disabled}
      className="flex h-7.5 items-center rounded-control px-2.5 text-left enabled:hover:bg-key-up disabled:text-soft/50"
      onClick={onPress}
    >
      <span className="mr-auto">{children}</span>
      {shortcut && <kbd className="font-sans text-soft text-xs">{shortcut}</kbd>}
    </button>
  );
}
