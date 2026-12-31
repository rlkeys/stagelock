import { useState } from "react";
import { type EntryStatus, engine } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { live, mixer, sequence, useRunning } from "../status.ts";
import { Button, Field, NumberInput, PressButton, Select, useActions } from "../ui.tsx";
import { addTap, tappedBpm } from "../units.ts";

const UNITS = [1, 2, 4, 8, 16];

/** Needs a `key` with the song, since the form starts from its settings. */
export function TempoStep({ entry, isCurrent }: { entry: EntryStatus; isCurrent: boolean }) {
  const { t } = useI18n();
  const { run } = useActions();
  const running = useRunning() && isCurrent;
  const hasOutput = usePolled(sequence, ({ click }) => click.output !== null) ?? true;
  const { tempo, sampleRate, withoutClick } = entry.settings;
  const start = tempo?.changes[0];
  const [bpm, setBpm] = useState(String(start?.bpm ?? 120));
  const [beats, setBeats] = useState(String(start?.beats ?? 4));
  const [unit, setUnit] = useState(start?.unit ?? 4);
  const [firstBeat, setFirstBeat] = useState(
    String(tempo ? Number((tempo.firstBeat / sampleRate).toFixed(3)) : 0),
  );
  const [taps, setTaps] = useState<number[]>([]);
  const [busy, setBusy] = useState(false);
  const numbers = [bpm, beats, firstBeat].map((text) => (text.trim() ? Number(text) : Number.NaN));
  const [typed = Number.NaN, count = Number.NaN, seconds = Number.NaN] = numbers;
  const valid = typed > 0 && Number.isInteger(count) && count > 0 && seconds >= 0;

  function tap() {
    const next = addTap(taps, performance.now());
    setTaps(next);
    const tapped = tappedBpm(next, unit);
    if (tapped !== null) {
      setBpm(String(tapped));
    }
  }

  async function apply() {
    if (!valid) {
      return;
    }
    const change = { bar: 0, beat: 0, bpm: typed, beats: count, unit, gradual: false };
    const map = { firstBeat: Math.round(seconds * sampleRate), changes: [change] };
    setBusy(true);
    await run(() => engine.setSongTempo(entry.id, map));
    await Promise.all([sequence, live, mixer].map((polled) => polled.refresh()));
    setBusy(false);
  }

  const toggleClick = () =>
    run(async () => {
      await engine.setWithoutClick(entry.id, !withoutClick);
      await sequence.refresh();
    });

  return (
    <>
      {!tempo && <p className="text-neutral-300">{t("tempo.none")}</p>}
      <div className="flex flex-wrap items-end gap-3">
        <Field label="BPM">
          <NumberInput
            min={20}
            max={400}
            step="any"
            value={bpm}
            onChange={({ target }) => setBpm(target.value)}
          />
        </Field>
        <PressButton onPress={tap}>{t("tempo.tap")}</PressButton>
        <Field label={t("tempo.beats")}>
          <NumberInput
            min={1}
            max={32}
            value={beats}
            onChange={({ target }) => setBeats(target.value)}
          />
        </Field>
        <Field label={t("tempo.unit")}>
          <Select value={unit} onChange={({ target }) => setUnit(Number(target.value))}>
            {UNITS.map((unit) => (
              <option key={unit} value={unit}>
                {unit}
              </option>
            ))}
          </Select>
        </Field>
        <Field label={t("tempo.firstBeat")}>
          <NumberInput
            min={0}
            step="any"
            value={firstBeat}
            onChange={({ target }) => setFirstBeat(target.value)}
          />
        </Field>
        <Button disabled={busy || running || !valid} onClick={apply}>
          {t("tempo.apply")}
        </Button>
      </div>
      <p className="text-neutral-300 text-sm">{t("tempo.tapHint")}</p>
      {running && <p className="text-neutral-300">{t("tempo.whilePlaying")}</p>}
      <div className="flex flex-wrap items-center gap-3">
        <Button active={withoutClick} aria-pressed={withoutClick} onClick={toggleClick}>
          {t("tempo.withoutClick")}
        </Button>
        <p className="text-neutral-300 text-sm">{t("tempo.withoutClickHint")}</p>
      </div>
      {tempo && !withoutClick && !hasOutput && (
        <p className="text-amber-300">{t("click.noOutput")}</p>
      )}
    </>
  );
}
