import { useState } from "react";
import { type EntryStatus, engine, type OutputRoute } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { live, mixer, sequence, useChannels, useDefaultRoute, useRunning } from "../status.ts";
import { Button, Field, NumberInput, Panel, RouteSelect, Select, useActions } from "../ui.tsx";
import { folderName } from "../units.ts";
import { TrackControls } from "./TrackControls.tsx";

const UNITS = [1, 2, 4, 8, 16];

/** Needs a `key` with the song, since the form starts from its settings. */
export function ClickPanel({ entry, isCurrent }: { entry: EntryStatus; isCurrent: boolean }) {
  const { t } = useI18n();
  const { run } = useActions();
  const running = useRunning() && isCurrent;
  const channels = useChannels();
  const { click, sampleRate } = entry.settings;
  const start = click?.map.changes[0];
  const [bpm, setBpm] = useState(String(start?.bpm ?? 120));
  const [beats, setBeats] = useState(String(start?.beats ?? 4));
  const [unit, setUnit] = useState(start?.unit ?? 4);
  const [firstBeat, setFirstBeat] = useState(
    String(click ? Number((click.map.firstBeat / sampleRate).toFixed(3)) : 0),
  );
  const [output, setOutput] = useState<OutputRoute | null>(null);
  const [busy, setBusy] = useState(false);
  const suggested = useDefaultRoute();
  const route = output ?? click?.settings.output ?? suggested;
  const numbers = [bpm, beats, firstBeat].map((text) => (text.trim() ? Number(text) : Number.NaN));
  const [tempo = Number.NaN, count = Number.NaN, seconds = Number.NaN] = numbers;
  const valid = tempo > 0 && Number.isInteger(count) && count > 0 && seconds >= 0;

  async function apply() {
    if (!route || !valid) {
      return;
    }
    const change = { bar: 0, beat: 0, bpm: tempo, beats: count, unit, gradual: false };
    const map = { firstBeat: Math.round(seconds * sampleRate), changes: [change] };
    const settings = { gain: 1, muted: false, solo: false, ...click?.settings, output: route };
    setBusy(true);
    if (await run(() => engine.setSongClick(entry.id, { map, settings }))) {
      setOutput(null);
    }
    await Promise.all([sequence, live, mixer].map((polled) => polled.refresh()));
    setBusy(false);
  }

  return (
    <Panel title={t("click.titleOf", { name: folderName(entry.folder) })}>
      {!click && <p className="text-neutral-300">{t("click.off")}</p>}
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
        <Field label={t("click.beats")}>
          <NumberInput
            min={1}
            max={32}
            value={beats}
            onChange={({ target }) => setBeats(target.value)}
          />
        </Field>
        <Field label={t("click.unit")}>
          <Select value={unit} onChange={({ target }) => setUnit(Number(target.value))}>
            {UNITS.map((unit) => (
              <option key={unit} value={unit}>
                {unit}
              </option>
            ))}
          </Select>
        </Field>
        <Field label={t("click.firstBeat")}>
          <NumberInput
            min={0}
            step="any"
            value={firstBeat}
            onChange={({ target }) => setFirstBeat(target.value)}
          />
        </Field>
        {!click && (
          <RouteSelect
            label={t("tracks.outputOf", { name: t("click.title") })}
            route={route}
            channels={channels}
            onChange={setOutput}
          />
        )}
        <Button disabled={busy || running || !route || !valid} onClick={apply}>
          {t(click ? "click.apply" : "click.enable")}
        </Button>
      </div>
      {running && <p className="text-neutral-300">{t("click.whilePlaying")}</p>}
      {click && (
        <ul>
          <TrackControls
            key={entry.id}
            name={t("click.title")}
            settings={click.settings}
            send={(settings) => engine.setClickTrack(entry.id, settings)}
          />
        </ul>
      )}
      {click && <p className="text-neutral-300 text-sm">{t("click.muteHint")}</p>}
    </Panel>
  );
}
