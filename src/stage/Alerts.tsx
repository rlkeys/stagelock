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
  /** About the audio interface. */
  isOutput?: boolean;
  action?: { name: TextKey; run: () => void };
}

/** What leaves the show without sound or without its backup. */
export function UrgentAlerts({
  onInterface,
  hasOutput = true,
}: {
  /** Without it, the interface cannot be chosen from here. */
  onInterface?: () => void;
  /** Off where the state of the interface is already on the screen. */
  hasOutput?: boolean;
}) {
  const alerts = useUrgent(onInterface);
  return <List alerts={alerts.filter(({ isOutput }) => hasOutput || !isOutput)} />;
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
  const running = useRunning();
  const urgent = useUrgent(onInterface);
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

  const alerts = [...urgent];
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
  return <List alerts={alerts} />;
}

function useUrgent(onInterface: (() => void) | undefined): Alert[] {
  const { t, explain } = useI18n();
  const { run } = useActions();
  const lost = usePolled(live, () => live.error());
  const state = usePolled(output, ({ state }) => state);
  const outputError = usePolled(output, ({ lastError }) => lastError);
  const fault = usePolled(lifeTone, ({ fault }) => fault);
  const panelOpen = usePolled(output, ({ panelOpen }) => panelOpen);

  const alerts: Alert[] = [];
  if (lost) {
    alerts.push({ text: t("engine.failed", { error: explain(lost) }) });
  }
  if (state && state !== "open") {
    const failed = (state === "closed" || state === "reconnecting") && outputError;
    alerts.push({
      text: failed
        ? t(`stage.noSound.${state}`, { reason: explain(outputError) })
        : t(`stage.output.${state}`),
      calm: state === "opening" || (state === "closed" && !outputError),
      isOutput: true,
      action:
        state === "closed" && onInterface
          ? { name: "stage.chooseOutput", run: onInterface }
          : undefined,
    });
  }
  if (panelOpen) {
    alerts.push({ text: t("output.panelOpen"), isOutput: true });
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
  return alerts;
}

function List({ alerts }: { alerts: Alert[] }) {
  const { t } = useI18n();
  return (
    <ul role="alert" className="flex shrink-0 flex-col gap-1.5 py-1 empty:hidden">
      {alerts.map(({ text, calm, action }) => (
        <li key={text} className={`flex items-start gap-2 ${calm ? "text-soft" : "text-alert"}`}>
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
