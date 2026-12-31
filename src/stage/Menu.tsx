import { type ReactNode, useContext, useState } from "react";
import { type EntryStatus, engine } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { isLocale, LOCALES } from "../i18n/translate.ts";
import { usePolled } from "../polling.ts";
import {
  lifeTone,
  live,
  mixer,
  output,
  sequence,
  show,
  useChannels,
  useRunning,
} from "../status.ts";
import { Button, NumberInput, Select, Slider, useActions } from "../ui.tsx";
import { formatBytes } from "../units.ts";
import { MAX_BRIGHTNESS, MIN_BRIGHTNESS } from "./brightness.ts";
import { CoveredAlerts } from "./Dialog.tsx";
import { MOMENTS, type Rescue } from "./rescue.ts";

type Change = "new" | "open";

/** What is rarely changed. Closed by pressing outside of it, too. */
export function Menu({
  entries,
  rescue,
  brightness,
  onBrightness,
  onInterface,
  onMeasurements,
  onChanged,
  onClose,
}: {
  entries: EntryStatus[];
  rescue: Rescue;
  brightness: number;
  onBrightness: (percent: number) => void;
  onInterface: () => void;
  onMeasurements: () => void;
  /** Another show took the place of the current one. */
  onChanged: () => void;
  onClose: () => void;
}) {
  const { t, locale, setLocale } = useI18n();
  const alerts = useContext(CoveredAlerts);
  const name = usePolled(output, ({ state, info }) =>
    state === "open" ? (info?.name ?? null) : null,
  );
  return (
    <>
      <div className="fixed inset-0 z-20" onPointerDown={onClose} />
      <section
        aria-label={t("menu.title")}
        className="fixed top-3 left-80 z-30 flex max-h-[calc(100vh-24px)] w-92 flex-col gap-3 overflow-y-auto rounded-2xl bg-panel px-4.5 py-4 shadow-[0_0_0_1px_var(--color-off),0_16px_40px_#000b] compact:left-61"
      >
        {alerts}
        <ShowFile onChanged={onChanged} />
        <Line label={t("output.device")}>
          <Button className="max-w-52 truncate" title={name ?? undefined} onClick={onInterface}>
            {name ?? t("output.choose")}
          </Button>
        </Line>
        <div className="flex flex-col gap-1.5">
          <Line label={t("menu.moment")}>
            <Select
              aria-label={t("menu.moment")}
              value={rescue.moment}
              onChange={({ target }) => {
                const chosen = MOMENTS.find((moment) => moment === target.value);
                if (chosen) {
                  rescue.setMoment(chosen);
                }
              }}
            >
              {MOMENTS.map((moment) => (
                <option key={moment} value={moment}>
                  {t(`rescue.timing.${moment}`)}
                </option>
              ))}
            </Select>
          </Line>
          <p className="text-soft text-xs">{t(`rescue.hint.${rescue.moment}`)}</p>
        </div>
        <LifeTone />
        <Line label={t("menu.brightness")}>
          <Slider
            className="w-28"
            aria-label={t("menu.brightness")}
            min={MIN_BRIGHTNESS}
            max={MAX_BRIGHTNESS}
            step={5}
            value={brightness}
            onChange={({ target }) => onBrightness(target.valueAsNumber)}
          />
          <span className="w-10 text-right">{brightness}%</span>
        </Line>
        <Line label={t("language")}>
          <Select
            aria-label={t("language")}
            value={locale}
            onChange={({ target }) => isLocale(target.value) && setLocale(target.value)}
          >
            {Object.entries(LOCALES).map(([code, name]) => (
              <option key={code} value={code} lang={code}>
                {name}
              </option>
            ))}
          </Select>
        </Line>
        <Check entries={entries} />
        <Line label={t("meters.title")}>
          <Button onClick={onMeasurements}>{t("menu.show")}</Button>
        </Line>
      </section>
    </>
  );
}

function Line({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex min-h-7 items-center gap-2">
      <span className="mr-auto">{label}</span>
      {children}
    </div>
  );
}

function ShowFile({ onChanged }: { onChanged: () => void }) {
  const { t } = useI18n();
  const { run } = useActions();
  const running = useRunning();
  const status = usePolled(show, (status) => status);
  const [busy, setBusy] = useState(false);
  /** Waiting for the operator to decide about the unsaved changes. */
  const [asking, setAsking] = useState<Change | null>(null);
  const blocked = busy || running || !status;

  async function attempt(action: () => Promise<unknown>) {
    setBusy(true);
    await run(action);
    await Promise.all([show, sequence, live, mixer].map((polled) => polled.refresh()));
    setBusy(false);
  }
  const save = (choose: boolean) => attempt(() => engine.saveShow(choose));
  const change = (kind: Change, { saveFirst = false, discard = false } = {}) =>
    attempt(async () => {
      setAsking(null);
      if (saveFirst && !(await engine.saveShow(false))) {
        return;
      }
      if (kind === "new") {
        await engine.newShow(discard);
        onChanged();
      } else if (await engine.openShow(discard)) {
        onChanged();
      }
    });
  const request = (kind: Change) => {
    if (status?.unsaved) {
      setAsking(kind);
    } else {
      void change(kind);
    }
  };

  return (
    <div className="flex flex-col gap-2">
      <div className="flex justify-between">
        <Button disabled={blocked} onClick={() => request("new")}>
          {t("show.new")}
        </Button>
        <Button disabled={blocked} onClick={() => request("open")}>
          {t("show.open")}
        </Button>
        <Button disabled={busy} onClick={() => save(false)}>
          {t("show.save")}
        </Button>
        <Button disabled={busy} onClick={() => save(true)}>
          {t("show.saveAs")}
        </Button>
      </div>
      {running && <p className="text-soft text-xs">{t("show.whilePlaying")}</p>}
      {asking && (
        <div role="alert" className="flex flex-wrap gap-2 rounded-xl bg-ink p-3">
          <p className="basis-full">{t("show.ask")}</p>
          <Button
            look="main"
            disabled={blocked}
            onClick={() => change(asking, { saveFirst: true })}
          >
            {t("show.ask.save")}
          </Button>
          <Button disabled={blocked} onClick={() => change(asking, { discard: true })}>
            {t("show.ask.discard")}
          </Button>
          <Button onClick={() => setAsking(null)}>{t("show.ask.cancel")}</Button>
        </div>
      )}
    </div>
  );
}

/** Only turned on by a button: a tone in the wrong output could reach the audience. */
function LifeTone() {
  const { t } = useI18n();
  const { run } = useActions();
  const channels = useChannels();
  const status = usePolled(lifeTone, (status) => status);
  const [chosen, setChosen] = useState<number | null>(null);
  const [typed, setTyped] = useState<string | null>(null);
  const settings = status?.settings ?? null;
  const tone = chosen ?? settings?.output ?? null;
  const level = typed ?? String(settings?.levelDb ?? -12);
  const levelDb = level.trim() ? Number(level) : Number.NaN;
  const changed = tone !== settings?.output || levelDb !== settings?.levelDb;

  const change = (action: () => Promise<unknown>) =>
    run(async () => {
      await action();
      await lifeTone.refresh();
    });

  return (
    <div className="flex flex-col gap-1.5">
      <Line label={t("tone.title")}>
        <Select
          aria-label={t("tone.output")}
          title={t("tone.output")}
          value={tone ?? ""}
          onChange={({ target }) => setChosen(Number(target.value))}
        >
          <option value="" disabled>
            {t("tone.output")}
          </option>
          {Array.from({ length: channels }, (_, output) => (
            // biome-ignore lint/suspicious/noArrayIndexKey: the index is the output itself
            <option key={output} value={output}>
              {t("route.mono", { output: output + 1 })}
            </option>
          ))}
        </Select>
      </Line>
      <div className="flex items-center gap-2">
        <span className={`mr-auto text-xs ${status?.sounding ? "text-mint" : "text-soft"}`}>
          {t(status?.sounding ? "tone.sounding" : "tone.silent")}
        </span>
        <NumberInput
          className="w-14"
          aria-label={t("tone.level")}
          title={t("tone.level")}
          value={level}
          onChange={({ target }) => setTyped(target.value)}
        />
        dBFS
        {(!settings || changed) && (
          <Button
            disabled={!channels || tone === null || !(levelDb >= -60 && levelDb <= 0)}
            onClick={() =>
              tone !== null && change(() => engine.setLifeTone({ output: tone, levelDb }))
            }
          >
            {t(settings ? "tone.apply" : "tone.enable")}
          </Button>
        )}
        {settings && (
          <Button
            onClick={() => {
              setChosen(null);
              void change(() => engine.setLifeTone(null));
            }}
          >
            {t("tone.disable")}
          </Button>
        )}
      </div>
    </div>
  );
}

/** Progress of the check of the whole show, and the memory it may use. */
function Check({ entries }: { entries: EntryStatus[] }) {
  const { t, number } = useI18n();
  const { run } = useActions();
  const running = useRunning();
  const memory = usePolled(sequence, ({ memory }) => memory);
  const total = entries.length;
  const done = entries.filter(({ checked }) => checked).length;
  if (total === 0) {
    return null;
  }
  const again = () =>
    run(async () => {
      await engine.checkShow();
      await sequence.refresh();
    });
  return (
    <div className="flex flex-col gap-1.5">
      <Line label={t("check.title")}>
        <Button disabled={running} onClick={again}>
          {t("check.again")}
        </Button>
      </Line>
      <p className="text-soft text-xs">
        {t(done === total ? "check.done" : running ? "check.paused" : "check.progress", {
          done,
          total,
        })}
        {memory && ` ${t("check.memory", { size: formatBytes(memory.usable, number) })}`}
      </p>
    </div>
  );
}
