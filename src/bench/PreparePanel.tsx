import type { ReactNode } from "react";
import type { EntryStatus } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { EndControl } from "./EndControl.tsx";
import { TempoStep } from "./TempoStep.tsx";
import { TracksStep } from "./TracksStep.tsx";

/** Every step to prepare a song, in order and in a single place. Needs a `key` with the song. */
export function PreparePanel({
  entry,
  isCurrent,
  choosing,
}: {
  entry: EntryStatus;
  isCurrent: boolean;
  /** Its outputs are being chosen in the form. */
  choosing: boolean;
}) {
  const { t } = useI18n();
  return (
    <div className="flex flex-col gap-4 border-neutral-600 border-t pt-3">
      {!choosing && (
        <Step number={1} title={t("prepare.tracks")}>
          <TracksStep entry={entry} isCurrent={isCurrent} />
        </Step>
      )}
      <Step number={2} title={t("prepare.tempo")}>
        <TempoStep entry={entry} isCurrent={isCurrent} />
      </Step>
      <Step number={3} title={t("prepare.end")}>
        <EndControl entry={entry} />
      </Step>
    </div>
  );
}

function Step({ number, title, children }: { number: number; title: string; children: ReactNode }) {
  return (
    <section aria-label={title} className="flex flex-col gap-3">
      <h3 className="font-semibold text-lg">
        {number}. {title}
      </h3>
      {children}
    </section>
  );
}
