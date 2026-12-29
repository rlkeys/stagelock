import { useState } from "react";
import { engine, type OutputRoute } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { lifeTone, useChannels } from "../status.ts";
import { Button, Field, NumberInput, Panel, Select, useActions } from "../ui.tsx";
import { routesOf } from "../units.ts";

const isMono = (route: OutputRoute) => "mono" in route;

export function LifeTonePanel() {
  const { t } = useI18n();
  const { run } = useActions();
  const channels = useChannels();
  const status = usePolled(lifeTone, (status) => status);
  const [chosen, setChosen] = useState<number | null>(null);
  const [typed, setTyped] = useState<string | null>(null);
  const output = chosen ?? status?.settings?.output ?? null;
  const level = typed ?? String(status?.settings?.levelDb ?? -12);
  const levelDb = level.trim() ? Number(level) : Number.NaN;

  const change = (action: () => Promise<unknown>) =>
    run(async () => {
      await action();
      await lifeTone.refresh();
    });

  return (
    <Panel title={t("tone.title")}>
      <div className="flex flex-wrap items-end gap-3">
        <Field label={t("tone.output")}>
          <Select value={output ?? ""} onChange={({ target }) => setChosen(Number(target.value))}>
            <option value="" disabled>
              {t("route.choose")}
            </option>
            {routesOf(channels)
              .filter(isMono)
              .map((_, output) => (
                // biome-ignore lint/suspicious/noArrayIndexKey: the index is the output itself
                <option key={output} value={output}>
                  {t("route.mono", { output: output + 1 })}
                </option>
              ))}
          </Select>
        </Field>
        <Field label={t("tone.level")}>
          <NumberInput
            min={-60}
            max={0}
            step="any"
            value={level}
            onChange={({ target }) => setTyped(target.value)}
          />
        </Field>
        <Button
          disabled={!channels || output === null || Number.isNaN(levelDb)}
          onClick={() => {
            if (output !== null) {
              void change(() => engine.setLifeTone({ output, levelDb }));
            }
          }}
        >
          {t(status?.settings ? "tone.apply" : "tone.enable")}
        </Button>
        <Button disabled={!status?.settings} onClick={() => change(() => engine.setLifeTone(null))}>
          {t("tone.disable")}
        </Button>
        <Button
          active={Boolean(status?.fault)}
          disabled={!status?.fault}
          onClick={() => change(engine.rearmLifeTone)}
        >
          {t("tone.rearm")}
        </Button>
      </div>
      <p className={status?.sounding ? "text-green-400" : "text-neutral-300"}>
        {t(status?.sounding ? "tone.sounding" : "tone.silent")}
      </p>
      {status?.fault && (
        <p role="alert" className="text-red-400">
          {t(`tone.fault.${status.fault}`)}
        </p>
      )}
    </Panel>
  );
}
