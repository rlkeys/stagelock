import { useEffect, useEffectEvent, useState } from "react";
import { engine } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { live, mixer, sequence, show, useRunning } from "../status.ts";
import { Button, Panel, useActions } from "../ui.tsx";
import { showName } from "../units.ts";

type Change = "new" | "open";

export function ShowPanel({
  choosing,
  onChanged,
}: {
  /** The outputs of a song are being chosen. */
  choosing: boolean;
  /** Another show took the place of the current one. */
  onChanged: () => void;
}) {
  const { t, explain } = useI18n();
  const { run } = useActions();
  const running = useRunning();
  const status = usePolled(show, (status) => status);
  const [busy, setBusy] = useState(false);
  /** Waiting for the operator to decide about the unsaved changes. */
  const [asking, setAsking] = useState<Change | null>(null);
  const blocked = busy || running || choosing || !status;

  async function attempt(action: () => Promise<unknown>) {
    setBusy(true);
    await run(action);
    await Promise.all([show, sequence, live, mixer].map((polled) => polled.refresh()));
    setBusy(false);
  }

  const save = (choose: boolean) => attempt(() => engine.saveShow(choose));

  const change = (kind: Change, { saveFirst = false, discard = false } = {}) =>
    attempt(async () => {
      setAsking(null);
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
    if (status?.unsaved) {
      setAsking(kind);
    } else {
      void change(kind);
    }
  };

  const onKeyDown = useEffectEvent((event: KeyboardEvent) => {
    if ((event.ctrlKey || event.metaKey) && !event.altKey && event.key.toLowerCase() === "s") {
      // Otherwise the WebView would offer to save the page.
      event.preventDefault();
      if (!busy && !event.repeat) {
        void save(event.shiftKey);
      }
    }
  });
  useEffect(() => {
    const listener = (event: KeyboardEvent) => onKeyDown(event);
    window.addEventListener("keydown", listener);
    return () => window.removeEventListener("keydown", listener);
  }, []);

  return (
    <Panel title={t("show.title")}>
      <div className="flex flex-wrap items-center gap-3">
        <p className="min-w-0 truncate font-semibold text-lg" title={status?.path ?? undefined}>
          {status?.path ? showName(status.path) : t("show.untitled")}
        </p>
        {status && (status.unsaved || status.path) && (
          <p className={status.unsaved ? "text-amber-300" : "text-neutral-300"}>
            {t(status.unsaved ? "show.unsaved" : "show.saved")}
          </p>
        )}
      </div>
      <div className="flex flex-wrap gap-3">
        <Button disabled={blocked} onClick={() => request("new")}>
          {t("show.new")}
        </Button>
        <Button disabled={blocked} onClick={() => request("open")}>
          {t("show.open")}
        </Button>
        <Button disabled={busy} onClick={() => save(false)}>
          {t("show.save")}
        </Button>
        <Button disabled={busy} onClick={() => save(true)}>
          {t("show.saveAs")}
        </Button>
      </div>
      {status?.missing && (
        <p role="alert" className="text-amber-300">
          {t("show.missing")}
        </p>
      )}
      {running && <p className="text-neutral-300 text-sm">{t("show.whilePlaying")}</p>}
      {choosing && <p className="text-neutral-300 text-sm">{t("show.whileChoosing")}</p>}
      {asking && (
        <div
          role="alert"
          className="flex flex-wrap items-center gap-3 rounded border-2 border-amber-300 p-3"
        >
          <p className="basis-full">{t("show.ask")}</p>
          <Button disabled={blocked} onClick={() => change(asking, { saveFirst: true })}>
            {t("show.ask.save")}
          </Button>
          <Button disabled={blocked} onClick={() => change(asking, { discard: true })}>
            {t("show.ask.discard")}
          </Button>
          <Button onClick={() => setAsking(null)}>{t("show.ask.cancel")}</Button>
        </div>
      )}
      {status?.problem && (
        <p role="alert" className="text-red-400">
          {explain(status.problem)}
        </p>
      )}
    </Panel>
  );
}
