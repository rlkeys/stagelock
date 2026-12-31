import { useEffect, useState } from "react";
import { type EngineInfo, engine } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { output } from "../status.ts";
import { Button } from "../ui.tsx";
import { Dialog } from "./Dialog.tsx";
import type { Rescue } from "./rescue.ts";

const FREEZE_MS = 10_000;

/** How the audio is doing. */
export function MeasurementsDialog({ rescue, onClose }: { rescue: Rescue; onClose: () => void }) {
  const { t, number } = useI18n();
  const health = usePolled(output, ({ health }) => health);
  const reconnections = usePolled(output, ({ reconnections }) => reconnections) ?? 0;
  const [info, setInfo] = useState<EngineInfo | null>(null);
  useEffect(() => {
    engine.info().then(setInfo, () => {});
  }, []);

  const percent = (fraction: number) => `${number(Math.round(fraction * 1000) / 10)}%`;
  const millis = (value: number) => `${number(Math.round(value * 10) / 10)} ms`;
  const rows: [string, string, boolean][] = health
    ? [
        [t("meters.xruns"), number(health.driverXruns), health.driverXruns > 0],
        [t("meters.late"), number(health.late), health.late > 0],
        [t("meters.overDeadline"), number(health.overDeadline), health.overDeadline > 0],
        [t("meters.averageLoad"), percent(health.averageLoad), false],
        [t("meters.worstLoad"), percent(health.worstLoad), health.worstLoad > 0.5],
        [
          t("meters.latency"),
          health.latencyMs === null ? t("unknown") : millis(health.latencyMs),
          false,
        ],
        [t("meters.reconnections"), number(reconnections), reconnections > 0],
      ]
    : [];
  if (rescue.lastTime !== null) {
    rows.push([t("meters.rescue"), millis(rescue.lastTime), false]);
  }
  return (
    <Dialog
      title={t("meters.title")}
      onClose={onClose}
      footer={
        <>
          <span className="text-soft">
            StageLock {info?.version} ({info?.audioHosts.join(", ")})
          </span>
          {import.meta.env.DEV && (
            <Button className="ml-auto" onClick={freeze}>
              {t("freeze")}
            </Button>
          )}
        </>
      }
    >
      {!health && <p className="text-soft">{t("meters.noOutput")}</p>}
      <dl className="grid grid-cols-[1fr_auto] gap-x-4 gap-y-1.5">
        {rows.map(([name, value, alarming]) => (
          <div key={name} className="contents">
            <dt className="text-soft">{name}</dt>
            <dd className={`text-right ${alarming ? "font-semibold text-alert" : ""}`}>{value}</dd>
          </div>
        ))}
      </dl>
    </Dialog>
  );
}

/** Hangs the screen on purpose, to check that the audio does not notice. */
function freeze() {
  const end = performance.now() + FREEZE_MS;
  while (performance.now() < end) {
    // Busy on purpose.
  }
}
