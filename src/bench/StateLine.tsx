import type { EntryState } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";

export function StateLine({ state }: { state: EntryState }) {
  const { t, explain } = useI18n();
  if (state === "ready") {
    return <p className="text-green-400">{t("songs.ready")}</p>;
  }
  if ("loading" in state) {
    const { fraction } = state.loading;
    return (
      <p className="flex items-center gap-3">
        <progress value={fraction} aria-label={t("songs.loading")} />
        {t("songs.loading")} {Math.floor(fraction * 100)}%
      </p>
    );
  }
  if ("needsRouting" in state) {
    return <p className="text-amber-300">{t("songs.needsRouting")}</p>;
  }
  if ("failed" in state) {
    return <p className="whitespace-pre-line text-red-400">{explain(state.failed.reason)}</p>;
  }
  const { reason } = state.waiting;
  return <p className="text-amber-300">{reason ? explain(reason) : t("songs.waiting")}</p>;
}
