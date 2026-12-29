import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { output } from "../status.ts";
import { Panel } from "../ui.tsx";

export function MetersPanel() {
  const { t, number } = useI18n();
  const health = usePolled(output, ({ health }) => health);
  const reconnections = usePolled(output, ({ reconnections }) => reconnections) ?? 0;
  const percent = (fraction: number) => `${number(Math.round(fraction * 1000) / 10)}%`;
  const rows: [string, string, boolean][] = health
    ? [
        [t("meters.xruns"), number(health.driverXruns), health.driverXruns > 0],
        [t("meters.late"), number(health.late), health.late > 0],
        [t("meters.overDeadline"), number(health.overDeadline), health.overDeadline > 0],
        [t("meters.averageLoad"), percent(health.averageLoad), false],
        [t("meters.worstLoad"), percent(health.worstLoad), health.worstLoad > 0.5],
        [
          t("meters.latency"),
          health.latencyMs === null
            ? t("unknown")
            : `${number(Math.round(health.latencyMs * 10) / 10)} ms`,
          false,
        ],
        [t("meters.reconnections"), number(reconnections), reconnections > 0],
      ]
    : [];
  return (
    <Panel title={t("meters.title")}>
      {!health && <p className="text-neutral-300">{t("meters.noOutput")}</p>}
      <dl className="grid grid-cols-[1fr_auto] gap-x-4 gap-y-1 tabular-nums">
        {rows.map(([name, value, alarming]) => (
          <div key={name} className="contents">
            <dt className="text-neutral-300">{name}</dt>
            <dd className={`text-right ${alarming ? "font-bold text-red-400" : ""}`}>{value}</dd>
          </div>
        ))}
      </dl>
    </Panel>
  );
}
