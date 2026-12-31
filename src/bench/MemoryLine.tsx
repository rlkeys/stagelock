import type { EntryMemory } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { formatBytes } from "../units.ts";

/** How much memory a song takes, and whether it fits. */
export function MemoryLine({ memory }: { memory: EntryMemory | null }) {
  const { t, number } = useI18n();
  if (!memory) {
    return null;
  }
  const { bytes, fit } = memory;
  const size = formatBytes(bytes, number);
  if (fit === null || fit === "yes") {
    return <p className="text-neutral-300">{t(fit ? "songs.fits" : "songs.memory", { size })}</p>;
  }
  return (
    <p className="text-red-400">
      {t("songs.memory", { size })}. {t(`songs.fit.${fit}`)}
    </p>
  );
}
