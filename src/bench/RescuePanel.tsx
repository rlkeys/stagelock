import { useEffect, useRef, useState } from "react";
import { engine, type RescueMoment } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { usePreference } from "../preferences.ts";
import { live, mixer, output, useTransport } from "../status.ts";
import { Button, Field, NumberInput, Panel, PressButton, useActions } from "../ui.tsx";
import { type PendingRescue, rescueTime } from "../units.ts";

const KEPT = 8;
/** In the order of the buttons. */
const KINDS = ["back", "hold", "ahead"] as const;
const MOMENTS = ["bar", "beat"] as const;

interface Measured {
  id: number;
  kind: PendingRescue["kind"];
  bars: number;
  millis: number;
}

export function RescuePanel() {
  const { t, number } = useI18n();
  const { run } = useActions();
  const song = useTransport("song");
  const playing = useTransport("state") === "playing";
  const repeating = useTransport("repeating") ?? false;
  const jumping = useTransport("jumpScheduled") ?? false;
  const hasMap = usePolled(mixer, ({ click }) => click !== null) ?? false;
  const reported = usePolled(output, ({ health }) => health?.latencyMs ?? null);
  const [moment, setMoment] = usePreference("rescueMoment", MOMENTS);
  const [bars, setBars] = useState("1");
  const [pending, setPending] = useState<PendingRescue | null>(null);
  const [measured, setMeasured] = useState<Measured[]>([]);
  const nextId = useRef(0);
  const count = Number(bars);
  const ready = playing && hasMap && Number.isInteger(count) && count > 0;

  useEffect(() => {
    if (!pending) {
      return;
    }
    return live.subscribe(() => {
      const status = live.get();
      const time = status && rescueTime(pending, status.transport, reported ?? 0);
      if (time === null) {
        return;
      }
      setPending(null);
      if (time !== "lost") {
        nextId.current += 1;
        const { kind, bars } = pending;
        const latest = { id: nextId.current, kind, bars, millis: time };
        setMeasured((all) => [latest, ...all].slice(0, KEPT));
      }
    });
  }, [pending, reported]);

  const order = (
    kind: PendingRescue["kind"],
    send: (song: number, bars: number, moment: RescueMoment) => Promise<number>,
  ) =>
    run(async () => {
      if (song !== null) {
        const arrived = await send(song, count, moment);
        setPending({ kind, bars: count, moment, song, arrived });
      }
    });
  const cancel = (action: () => Promise<unknown>) => {
    setPending(null);
    return run(action);
  };

  return (
    <Panel title={t("rescue.title")}>
      <fieldset className="flex flex-wrap items-center gap-3">
        <legend className="mb-1 text-neutral-300 text-sm">{t("rescue.timing")}</legend>
        {MOMENTS.map((option) => (
          <Button
            key={option}
            active={moment === option}
            aria-pressed={moment === option}
            onClick={() => setMoment(option)}
          >
            {t(`rescue.timing.${option}`)}
          </Button>
        ))}
      </fieldset>
      <p>{t(`rescue.hint.${moment}`)}</p>
      <ul className="text-neutral-300 text-sm">
        {KINDS.map((kind) => (
          <li key={kind}>
            <strong>
              {t(`rescue.${kind}`)}
              {kind !== "hold" && " 1"}:
            </strong>{" "}
            {t(`rescue.where.${moment}.${kind}`)}
          </li>
        ))}
      </ul>
      <div className="flex flex-wrap items-end gap-3">
        <Field label={t("rescue.bars")}>
          <NumberInput min={1} value={bars} onChange={({ target }) => setBars(target.value)} />
        </Field>
        <PressButton
          className="text-xl"
          disabled={!ready}
          onPress={() =>
            order("back", (song, bars, moment) => engine.jumpBars(song, -bars, moment))
          }
        >
          {t("rescue.back")}
        </PressButton>
        <PressButton
          className="text-xl"
          active={repeating}
          disabled={!ready}
          onPress={() => order("hold", engine.holdBars)}
        >
          {t("rescue.hold")}
        </PressButton>
        <Button
          className="text-xl"
          disabled={!repeating}
          onClick={() => cancel(engine.releaseRepeat)}
        >
          {t("rescue.release")}
        </Button>
        <PressButton
          className="text-xl"
          disabled={!ready}
          onPress={() => order("ahead", engine.jumpBars)}
        >
          {t("rescue.ahead")}
        </PressButton>
        <Button disabled={!jumping} onClick={() => cancel(engine.cancelJump)}>
          {t("rescue.cancel")}
        </Button>
      </div>
      <p aria-live="polite" className="text-amber-300">
        {jumping && t("rescue.jumping")} {repeating && t("rescue.repeating")}
      </p>
      {!hasMap && <p className="text-neutral-300">{t("rescue.needsMap")}</p>}
      {measured.length > 0 && (
        <>
          <h3 className="font-semibold">{t("rescue.times")}</h3>
          <ol className="tabular-nums">
            {measured.map(({ id, kind, bars, millis }) => (
              <li key={id}>
                {t(`rescue.${kind}`)} ({bars}): {number(Math.round(millis))} ms
              </li>
            ))}
          </ol>
          <p className="text-neutral-300 text-sm">
            {t(reported === null ? "rescue.withoutLatency" : "rescue.withLatency")}
          </p>
        </>
      )}
    </Panel>
  );
}
