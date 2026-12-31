import { type EntryStatus, engine } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { sequence, useChannels, useRunning } from "../status.ts";
import { Button, Panel, useActions } from "../ui.tsx";
import { folderName, formatBytes, pendingOf, severityOf } from "../units.ts";

/** What has to be solved before going on stage. The list of songs has the details. */
export function CheckPanel({ entries }: { entries: EntryStatus[] }) {
  const { t, explain, number } = useI18n();
  const { run } = useActions();
  const running = useRunning();
  const channels = useChannels();
  const memory = usePolled(sequence, ({ memory }) => memory);
  const clickFiles = usePolled(sequence, ({ rejectedClickFiles }) => rejectedClickFiles) ?? [];
  const noOutput =
    usePolled(sequence, ({ click }) => !click.muted && click.output === null) ?? false;
  if (entries.length === 0) {
    return null;
  }
  const total = entries.length;
  const done = entries.filter(({ checked }) => checked).length;
  const namesOf = (severity: "problem" | "warning") =>
    entries
      .filter((entry) => severityOf(entry) === severity)
      .map(({ folder }) => folderName(folder))
      .join(", ");
  const problems = namesOf("problem");
  const warnings = namesOf("warning");
  const pending = entries
    .filter((_, index) => pendingOf(entries, index).length > 0)
    .map(({ folder }) => folderName(folder))
    .join(", ");
  const silentClick =
    noOutput && entries.some(({ settings }) => settings.tempo && !settings.withoutClick);
  const good =
    !silentClick && !problems && !warnings && clickFiles.length === 0 && !memory?.closePrograms;

  const again = () =>
    run(async () => {
      await engine.checkShow();
      await sequence.refresh();
    });

  return (
    <Panel title={t("check.title")}>
      {done < total && (
        <p className="text-amber-300">
          {t(running ? "check.paused" : "check.progress", { done, total })}
        </p>
      )}
      {problems && <p className="text-red-400">{t("check.problems", { names: problems })}</p>}
      {silentClick && <p className="text-red-400">{t("click.noOutput")}</p>}
      {warnings && <p className="text-amber-300">{t("check.warnings", { names: warnings })}</p>}
      {pending && <p className="text-amber-300">{t("check.pending", { names: pending })}</p>}
      {clickFiles.length > 0 && (
        <div className="text-red-400">
          <p>{t("check.clickFiles")}</p>
          {clickFiles.map(({ name, reason }) => (
            <p key={name}>
              {name}: {explain(reason)}
            </p>
          ))}
        </div>
      )}
      {good && done === total && channels > 0 && (
        <p className="text-green-400">{t("check.good", { total })}</p>
      )}
      {channels === 0 && <p className="text-amber-300">{t("check.needsOutput")}</p>}
      {memory && (
        <p className="text-neutral-300">
          {t("check.memory", { size: formatBytes(memory.usable, number) })}
        </p>
      )}
      {memory?.closePrograms && <p className="text-amber-300">{t("check.closePrograms")}</p>}
      <div>
        <Button disabled={running} onClick={again}>
          {t("check.again")}
        </Button>
      </div>
    </Panel>
  );
}
