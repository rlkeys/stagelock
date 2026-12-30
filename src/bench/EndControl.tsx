import { useState } from "react";
import { type AtEnd, type EntryStatus, engine } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { sequence } from "../status.ts";
import { Field, NumberInput, Select, useActions } from "../ui.tsx";

const KINDS = ["stop", "continue", "continueAfter"] as const;
const DEFAULT_SECONDS = 5;

/** What happens when the song ends, even while it plays. Needs a `key` with the song. */
export function EndControl({ entry }: { entry: EntryStatus }) {
  const { t } = useI18n();
  const { run } = useActions();
  const { atEnd, sampleRate } = entry.settings;
  const waits = typeof atEnd === "object";
  const [seconds, setSeconds] = useState(
    String(waits ? atEnd.continueAfter / sampleRate : DEFAULT_SECONDS),
  );

  const send = (atEnd: AtEnd) =>
    run(async () => {
      await engine.setSongEnd(entry.id, atEnd);
      await sequence.refresh();
    });
  const wait = (text: string) => {
    const value = text.trim() ? Number(text) : Number.NaN;
    return value > 0 ? send({ continueAfter: Math.round(value * sampleRate) }) : undefined;
  };

  return (
    <div className="flex flex-wrap items-end gap-3">
      <Field label={t("end.title")}>
        <Select
          value={waits ? "continueAfter" : atEnd}
          onChange={({ target }) => {
            const kind = KINDS.find((kind) => kind === target.value);
            if (kind === "continueAfter") {
              setSeconds(String(DEFAULT_SECONDS));
              void wait(String(DEFAULT_SECONDS));
            } else if (kind) {
              void send(kind);
            }
          }}
        >
          {KINDS.map((kind) => (
            <option key={kind} value={kind}>
              {t(`end.${kind}`)}
            </option>
          ))}
        </Select>
      </Field>
      {waits && (
        <Field label={t("end.seconds")}>
          <NumberInput
            min={0.1}
            step="any"
            value={seconds}
            onChange={({ target }) => {
              setSeconds(target.value);
              void wait(target.value);
            }}
          />
        </Field>
      )}
    </div>
  );
}
