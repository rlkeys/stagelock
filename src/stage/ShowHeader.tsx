import { type ReactNode, useEffect, useEffectEvent, useState } from "react";
import { type EntryStatus, engine } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { live, mixer, sequence, show, useRunning } from "../status.ts";
import { Button, useActions } from "../ui.tsx";
import { formatBytes, showName } from "../units.ts";
import { Icon, type IconName } from "./icons.tsx";
import { POPOVER_BUTTON, Popover } from "./Popover.tsx";

type Change = "new" | "open";
/** The options of the show, or the question about the changes that were not saved. */
export type ShowPanel = "options" | Change;

/** Name of the show, and what can be done with its file. */
export function ShowHeader({
  entries,
  panel,
  disabled,
  onPanel,
  onChanged,
}: {
  entries: EntryStatus[];
  panel: ShowPanel | null;
  /** There is a dialog that must not be lost. */
  disabled: boolean;
  onPanel: (panel: ShowPanel | null) => void;
  /** Another show took the place of the current one. */
  onChanged: () => void;
}) {
  const { t } = useI18n();
  const { run } = useActions();
  const running = useRunning();
  const path = usePolled(show, ({ path }) => path);
  const unsaved = usePolled(show, ({ unsaved }) => unsaved);
  const [busy, setBusy] = useState(false);
  const locked = disabled || busy || running || unsaved === null;
  const close = () => onPanel(null);

  async function attempt(action: () => Promise<unknown>) {
    close();
    setBusy(true);
    await run(action);
    await Promise.all([show, sequence, live, mixer].map((polled) => polled.refresh()));
    setBusy(false);
  }
  const save = (choose: boolean) => attempt(() => engine.saveShow(choose));
  const change = (kind: Change, { saveFirst = false, discard = false } = {}) =>
    attempt(async () => {
      if (saveFirst && !(await engine.saveShow(false))) {
        return;
      }
      if (kind === "new") {
        await engine.newShow(discard);
        onChanged();
      } else if (await engine.openShow(discard)) {
        onChanged();
      }
    });
  const request = (kind: Change) => {
    if (unsaved) {
      onPanel(kind);
    } else {
      void change(kind);
    }
  };
  const asking = panel === "options" ? null : panel;

  const onKeyDown = useEffectEvent((event: KeyboardEvent) => {
    const { ctrlKey, metaKey, altKey, shiftKey, repeat, key } = event;
    const kind = ({ n: "new", o: "open" } as Record<string, Change>)[key.toLowerCase()];
    if (!kind || !(ctrlKey || metaKey) || altKey || shiftKey) {
      return;
    }
    event.preventDefault();
    if (running && !disabled) {
      // It tells why not.
      onPanel("options");
    } else if (!locked && !repeat) {
      request(kind);
    }
  });
  useEffect(() => {
    const listener = (event: KeyboardEvent) => onKeyDown(event);
    window.addEventListener("keydown", listener);
    return () => window.removeEventListener("keydown", listener);
  }, []);

  return (
    <header className="relative flex h-16 shrink-0 items-center gap-2 border-ink border-r border-b bg-panel pr-3 pl-4.5 compact:h-13">
      <h1
        className="line-clamp-2 min-w-0 font-semibold text-name leading-5 wrap-anywhere"
        title={path ?? undefined}
      >
        {path ? showName(path) : t("show.untitled")}
      </h1>
      {unsaved && (
        <span
          role="img"
          className="size-1.5 shrink-0 rounded-full bg-soft"
          aria-label={t("stage.unsaved")}
          title={t("stage.unsaved")}
        />
      )}
      <button
        type="button"
        {...POPOVER_BUTTON}
        className={`ml-auto grid size-7 shrink-0 place-items-center rounded-control enabled:hover:bg-key-up disabled:text-off ${panel === "options" ? "bg-key-up" : ""}`}
        title={t("show.options")}
        aria-label={t("show.options")}
        aria-expanded={panel === "options"}
        disabled={disabled}
        onClick={() => onPanel(panel === "options" ? null : "options")}
      >
        <Icon name="menu" size={18} />
      </button>
      {panel === "options" && (
        <Popover
          label={t("show.options")}
          className="absolute top-full left-3 w-72 p-1.5"
          onClose={close}
        >
          <Item icon="new" shortcut="Ctrl+N" disabled={locked} onPress={() => request("new")}>
            {t("show.new")}
          </Item>
          <Item icon="open" shortcut="Ctrl+O" disabled={locked} onPress={() => request("open")}>
            {t("show.open")}
          </Item>
          <Item icon="save" shortcut="Ctrl+S" disabled={busy} onPress={() => save(false)}>
            {t("show.save")}
          </Item>
          <Item icon="saveAs" shortcut="Ctrl+Shift+S" disabled={busy} onPress={() => save(true)}>
            {t("show.saveAs")}
          </Item>
          {running && (
            <p className="px-3 pt-1 pb-1.5 text-soft text-xs">{t("show.whilePlaying")}</p>
          )}
          {entries.length > 0 && <Check entries={entries} />}
        </Popover>
      )}
      {asking && (
        <Popover label={t("show.ask")} className="absolute top-full left-3 w-80" onClose={close}>
          <div role="alert" className="flex flex-wrap gap-2 p-4">
            <p className="basis-full pb-1">{t("show.ask")}</p>
            <Button
              look="main"
              disabled={locked}
              onClick={() => change(asking, { saveFirst: true })}
            >
              {t("show.ask.save")}
            </Button>
            <Button disabled={locked} onClick={() => change(asking, { discard: true })}>
              {t("show.ask.discard")}
            </Button>
            <Button onClick={close}>{t("show.ask.cancel")}</Button>
          </div>
        </Popover>
      )}
    </header>
  );
}

function Item({
  icon,
  shortcut,
  disabled,
  onPress,
  children,
}: {
  icon: IconName;
  shortcut?: string;
  disabled: boolean;
  onPress: () => void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      className="flex h-8 shrink-0 items-center gap-3 rounded-control px-3 text-left enabled:hover:bg-key disabled:text-off"
      disabled={disabled}
      onClick={onPress}
    >
      <Icon name={icon} />
      {children}
      {shortcut && <kbd className="ml-auto font-sans text-soft text-xs">{shortcut}</kbd>}
    </button>
  );
}

/** Progress of the check of the whole show, and the memory it may use. */
function Check({ entries }: { entries: EntryStatus[] }) {
  const { t, number } = useI18n();
  const { run } = useActions();
  const running = useRunning();
  const memory = usePolled(sequence, ({ memory }) => memory);
  const total = entries.length;
  const done = entries.filter(({ checked }) => checked).length;
  const again = () =>
    run(async () => {
      await engine.checkShow();
      await sequence.refresh();
    });
  return (
    <>
      <hr className="mx-3 my-1.5 border-key" />
      <Item icon="check" disabled={running} onPress={again}>
        {t("check.again")}
      </Item>
      <p className="px-3 pt-0.5 pb-2 text-soft text-xs">
        {t(done === total ? "check.done" : running ? "check.paused" : "check.progress", {
          done,
          total,
        })}
        {memory && ` ${t("check.memory", { size: formatBytes(memory.usable, number) })}`}
      </p>
    </>
  );
}
