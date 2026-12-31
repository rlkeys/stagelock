import type { EntryStatus } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { lifeTone, live, output, sequence, show, useRunning } from "../status.ts";
import { folderName } from "../units.ts";
import { Icon } from "./icons.tsx";

/** What may stop the show or lose work. Nothing here goes away by itself while it is true. */
export function Alerts({ entries }: { entries: EntryStatus[] }) {
  const { t, explain } = useI18n();
  const running = useRunning();
  const lost = usePolled(live, () => live.error());
  const state = usePolled(output, ({ state }) => state);
  const outputError = usePolled(output, ({ lastError }) => lastError);
  const fault = usePolled(lifeTone, ({ fault }) => fault);
  const problem = usePolled(show, ({ problem }) => problem);
  const missing = usePolled(show, ({ missing }) => missing);
  const unpinned = usePolled(sequence, ({ unpinned }) => unpinned);
  const blocked = usePolled(sequence, ({ blocked }) => blocked);
  const silentClick = usePolled(
    sequence,
    ({ click, entries }) =>
      click.output === null &&
      entries.some(({ settings }) => settings.tempo && !settings.withoutClick),
  );

  const alerts: string[] = [];
  if (lost) {
    alerts.push(t("engine.failed", { error: explain(lost) }));
  }
  if (state && state !== "open") {
    const reason = state !== "opening" && outputError ? ` (${explain(outputError)})` : "";
    alerts.push(`${t("stage.output", { state: t(`output.state.${state}`) })}${reason}`);
  }
  if (fault) {
    alerts.push(`${t("tone.title")}: ${t(`tone.fault.${fault}`)}`);
  }
  const next = running && entries.find(({ id }) => id === blocked);
  if (next) {
    alerts.push(t("stage.blocked", { name: folderName(next.folder) }));
  }
  if (problem) {
    alerts.push(explain(problem));
  }
  if (missing) {
    alerts.push(t("show.missing"));
  }
  if (unpinned) {
    alerts.push(explain(unpinned));
  }
  if (silentClick) {
    alerts.push(t("click.noOutput"));
  }
  return (
    <ul role="alert" className="flex flex-col gap-1.5 text-alert">
      {alerts.map((text) => (
        <li key={text} className="flex first:mt-3 items-start gap-2">
          <span className="mt-0.5 shrink-0">
            <Icon name="error" />
          </span>
          {text}
        </li>
      ))}
    </ul>
  );
}
