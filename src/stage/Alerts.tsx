import { type EntryStatus, engine } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import type { TextKey } from "../i18n/translate.ts";
import { usePolled } from "../polling.ts";
import { lifeTone, live, output, sequence, show, useRunning } from "../status.ts";
import { Button, useActions } from "../ui.tsx";
import { folderName } from "../units.ts";
import { Icon } from "./icons.tsx";

interface Alert {
  text: string;
  /** Nothing is wrong yet. */
  calm?: boolean;
  action?: { name: TextKey; run: () => void };
}

/** What may stop the show or lose work. Nothing here goes away by itself while it is true. */
export function Alerts({
  entries,
  onInterface,
}: {
  entries: EntryStatus[];
  onInterface: () => void;
}) {
  const { t, explain } = useI18n();
  const { run } = useActions();
  const running = useRunning();
  const lost = usePolled(live, () => live.error());
  const state = usePolled(output, ({ state }) => state);
  const outputError = usePolled(output, ({ lastError }) => lastError);
  const fault = usePolled(lifeTone, ({ fault }) => fault);
  const problem = usePolled(show, ({ problem }) => problem);
  const missing = usePolled(show, ({ missing }) => missing);
  const unpinned = usePolled(sequence, ({ unpinned }) => unpinned);
  const blocked = usePolled(sequence, ({ blocked }) => blocked);
  const closePrograms = usePolled(sequence, ({ memory }) => memory?.closePrograms ?? false);
  const clickFiles = usePolled(sequence, ({ rejectedClickFiles }) => rejectedClickFiles);
  const silentClick = usePolled(
    sequence,
    ({ click, entries }) =>
      click.output === null &&
      entries.some(({ settings }) => settings.tempo && !settings.withoutClick),
  );

  const alerts: Alert[] = [];
  if (lost) {
    alerts.push({ text: t("engine.failed", { error: explain(lost) }) });
  }
  if (state && state !== "open") {
    const reason = state !== "opening" && outputError ? ` (${explain(outputError)})` : "";
    alerts.push({
      text: `${t("stage.output", { state: t(`output.state.${state}`) })}${reason}`,
      calm: state === "opening" || (state === "closed" && !outputError),
      action: state === "closed" ? { name: "stage.chooseOutput", run: onInterface } : undefined,
    });
  }
  if (fault) {
    const rearm = () =>
      run(async () => {
        await engine.rearmLifeTone();
        await lifeTone.refresh();
      });
    alerts.push({
      text: `${t("tone.title")}: ${t(`tone.fault.${fault}`)}`,
      action: { name: "tone.rearm", run: rearm },
    });
  }
  const next = running && entries.find(({ id }) => id === blocked);
  if (next) {
    alerts.push({ text: t("stage.blocked", { name: folderName(next.folder) }) });
  }
  if (problem) {
    alerts.push({ text: explain(problem) });
  }
  if (missing) {
    alerts.push({ text: t("show.missing") });
  }
  if (unpinned) {
    alerts.push({ text: explain(unpinned) });
  }
  if (closePrograms) {
    alerts.push({ text: t("check.closePrograms") });
  }
  if (silentClick) {
    alerts.push({ text: t("click.noOutput") });
  }
  for (const { name, reason } of clickFiles ?? []) {
    alerts.push({ text: `${t("check.clickFiles")} ${name}: ${explain(reason)}` });
  }
  return (
    <ul role="alert" className="flex flex-col gap-1.5 empty:hidden">
      {alerts.map(({ text, calm, action }) => (
        <li
          key={text}
          className={`flex items-start gap-2 first:mt-4 last:mb-1 ${calm ? "text-soft" : "text-alert"}`}
        >
          <span className="mt-0.5 shrink-0">
            <Icon name={calm ? "missing" : "error"} />
          </span>
          <span>{text}</span>
          {action && (
            <Button className="-my-1 text-text" onClick={action.run}>
              {t(action.name)}
            </Button>
          )}
        </li>
      ))}
    </ul>
  );
}
