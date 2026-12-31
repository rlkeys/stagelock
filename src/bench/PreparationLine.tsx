import type { EntryStatus } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { useVolumeText } from "../ui.tsx";
import type { Pending } from "../units.ts";

/** How each step of a song was left, and what seems to have been forgotten. */
export function PreparationLine({ entry, pending }: { entry: EntryStatus; pending: Pending[] }) {
  const { t, number } = useI18n();
  const volumeText = useVolumeText();
  const { tracks, tempo, withoutClick, atEnd, gain, sampleRate } = entry.settings;
  const start = tempo?.changes[0];
  const steps: { text: string; about: Pending[] }[] = [
    { text: t("summary.tracks", { count: tracks.length }), about: ["solo"] },
    { text: t("summary.volume", { volume: volumeText(gain) }), about: ["silent"] },
    {
      text: start
        ? t(withoutClick ? "summary.tempo.withoutClick" : "summary.tempo", {
            bpm: number(start.bpm),
            beats: start.beats,
            unit: start.unit,
          })
        : t("summary.noTempo"),
      about: ["tempo", "twoClicks", "lostClick"],
    },
    {
      text:
        typeof atEnd === "object"
          ? t("summary.continueAfter", { seconds: number(atEnd.continueAfter / sampleRate) })
          : t(`summary.${atEnd}`),
      about: ["end"],
    },
  ];
  return (
    <>
      <ul className="flex flex-wrap gap-2 text-sm">
        {steps.map(({ text, about }) => (
          <li
            key={about[0]}
            className={`rounded border px-2 py-0.5 ${
              about.some((step) => pending.includes(step))
                ? "border-amber-300 font-semibold text-amber-300"
                : "border-neutral-600 text-neutral-300"
            }`}
          >
            {text}
          </li>
        ))}
      </ul>
      {pending.map((step) => (
        <p key={step} className="text-amber-300 text-sm">
          {t(`pending.${step}`)}
        </p>
      ))}
    </>
  );
}
