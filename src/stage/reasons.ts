import type { EntryStatus } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { useRouteName } from "../ui.tsx";
import { pendingOf } from "../units.ts";

/** Everything the operator should know about the song at `index`, the most serious first. */
export function useReasons(): (entries: EntryStatus[], index: number) => string[] {
  const { t, explain } = useI18n();
  const routeName = useRouteName();
  return (entries, index) => {
    const entry = entries[index];
    if (!entry) {
      return [];
    }
    const { state, memory, settings, unreadable } = entry;
    const reasons: string[] = [];
    if (state !== "ready" && "failed" in state) {
      reasons.push(explain(state.failed.reason));
    }
    if (unreadable) {
      reasons.push(t("songs.unreadable", { reason: explain(unreadable) }));
    }
    for (const { name, reason } of entry.rejectedFiles) {
      reasons.push(`${name}: ${explain(reason)}`);
    }
    const faulty = entry.rejectedFiles.map(({ name }) => name);
    const absent = entry.absentTracks.filter((name) => !faulty.includes(name));
    if (absent.length > 0) {
      reasons.push(t("songs.absent", { names: absent.join(", ") }));
    }
    if (entry.unroutedTracks.length > 0) {
      reasons.push(t("songs.unrouted", { names: entry.unroutedTracks.join(", ") }));
    }
    for (const { output, reserved, tracks, click } of entry.missingOutputs) {
      const names = [...tracks, ...(click ? [t("click.title")] : [])].join(", ");
      const key = reserved ? "songs.outputReserved" : "songs.outputMissing";
      reasons.push(t(key, { output: routeName(output), names }));
    }
    if (memory?.fit === "notNow" || memory?.fit === "never") {
      reasons.push(t(`songs.fit.${memory.fit}`));
    }
    if (memory?.withNext && memory.withNext !== "yes") {
      reasons.push(t(settings.atEnd === "stop" ? "songs.apart" : "songs.apart.joined"));
    }
    if (entry.unknownDelay.length > 0) {
      reasons.push(t("songs.unknownDelay", { names: entry.unknownDelay.join(", ") }));
    }
    return [...reasons, ...pendingOf(entries, index).map((pending) => t(`pending.${pending}`))];
  };
}
