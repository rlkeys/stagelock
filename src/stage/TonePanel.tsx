import { useState } from "react";
import { engine } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { lifeTone, useChannels } from "../status.ts";
import { Button, NumberInput, Select, useActions, useFullRouteName } from "../ui.tsx";
import { Line, Popover } from "./Popover.tsx";

/** Only turned on by a button: a tone in the wrong output could reach the audience. */
export function TonePanel({ onClose }: { onClose: () => void }) {
  const { t } = useI18n();
  const { run } = useActions();
  const channels = useChannels();
  const name = useFullRouteName();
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
    <Popover
      label={t("tone.title")}
      className="fixed top-10 right-3 w-84 gap-2 px-4.5 py-3.5"
      onClose={onClose}
    >
      <Line label={t("tone.output")}>
        <Select
          aria-label={t("tone.output")}
          value={tone ?? ""}
          onChange={({ target }) => setChosen(Number(target.value))}
        >
          <option value="" disabled>
            {t("output.choose")}
          </option>
          {tone !== null && tone >= channels && (
            // Not in this interface, or there is none open.
            <option value={tone}>{name({ mono: tone })}</option>
          )}
          {Array.from({ length: channels }, (_, output) => (
            // biome-ignore lint/suspicious/noArrayIndexKey: the index is the output itself
            <option key={output} value={output}>
              {name({ mono: output })}
            </option>
          ))}
        </Select>
      </Line>
      <Line label={t("tone.level")}>
        <NumberInput
          className="w-14"
          aria-label={t("tone.level")}
          value={level}
          onChange={({ target }) => setTyped(target.value)}
        />
      </Line>
      <div className="flex min-h-7 items-center gap-2">
        <span className={`mr-auto text-xs ${status?.sounding ? "text-mint" : "text-soft"}`}>
          {t(status?.sounding ? "tone.sounding" : "tone.silent")}
        </span>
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
    </Popover>
  );
}
