import { useState } from "react";
import { engine } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { useDraft, usePolled } from "../polling.ts";
import { lifeTone, live, mixer } from "../status.ts";
import { Button, Panel, useActions, VolumeFader } from "../ui.tsx";
import { gainToDb, MIN_DB } from "../units.ts";

/** Volume and level of each physical output, in stereo pairs. */
export function OutputsPanel() {
  const { t } = useI18n();
  const gains = usePolled(mixer, ({ outputGains }) => outputGains) ?? [];
  const pairs = gains.flatMap((_, first) =>
    first % 2 === 0 ? [{ first, gains: gains.slice(first, first + 2) }] : [],
  );
  return (
    <Panel title={t("outputs.title")}>
      {pairs.length === 0 && <p className="text-neutral-300">{t("meters.noOutput")}</p>}
      <div className="flex flex-wrap gap-4">
        {pairs.map(({ first, gains }) => (
          <Pair key={`${first}:${gains.length}`} first={first} confirmed={gains} />
        ))}
      </div>
    </Panel>
  );
}

/** On an interface with an odd number of outputs, the last one is alone. */
function Pair({ first, confirmed }: { first: number; confirmed: number[] }) {
  const { t } = useI18n();
  const { run } = useActions();
  const [separate, setSeparate] = useState(false);
  const [gains, change] = useDraft(
    confirmed,
    (gains) => engine.setOutputVolumes(first, gains),
    mixer.refresh,
  );
  const isPair = gains.length === 2;
  // Different volumes were set apart, even if the screen has been reloaded since.
  const linked = isPair && !separate && gains[0] === gains[1];
  const set = (gains: number[]) => run(() => change(gains));

  function toggle() {
    setSeparate(linked);
    if (!linked) {
      // The quieter one wins: linking must never make anything louder.
      const gain = Math.min(...gains);
      void set(gains.map(() => gain));
    }
  }

  return (
    <div className="flex flex-col items-center gap-2 rounded border border-neutral-700 p-3">
      <div className="flex gap-2">
        {gains.map((gain, side) => (
          <Strip
            // biome-ignore lint/suspicious/noArrayIndexKey: the index is the side itself
            key={side}
            output={first + side}
            side={isPair ? ["L", "R"][side] : undefined}
            gain={gain}
            onChange={(gain) =>
              set(gains.map((other, index) => (linked || index === side ? gain : other)))
            }
          />
        ))}
      </div>
      {isPair && (
        <Button
          active={linked}
          aria-pressed={linked}
          aria-label={t("outputs.linkOf", { left: first + 1, right: first + 2 })}
          onClick={toggle}
        >
          {t("outputs.link")}
        </Button>
      )}
    </div>
  );
}

function Strip({
  output,
  side,
  gain,
  onChange,
}: {
  output: number;
  side: string | undefined;
  gain: number;
  onChange: (gain: number) => void;
}) {
  const { t, number } = useI18n();
  const db = gainToDb(usePolled(live, ({ levels }) => levels[output] ?? 0) ?? 0);
  const clips = usePolled(mixer, ({ clippedSamples }) => clippedSamples[output] ?? 0) ?? 0;
  const isLifeTone = usePolled(lifeTone, ({ settings }) => settings?.output === output) ?? false;
  return (
    <div className="flex w-20 flex-col items-center gap-1">
      <span className="font-semibold">
        {output + 1}
        {side && ` ${side}`}
      </span>
      <div className="flex flex-wrap justify-center gap-x-3 gap-y-1">
        {/* biome-ignore lint/a11y/useSemanticElements: <meter> cannot be animated with a transform */}
        <span
          role="meter"
          aria-label={t("outputs.levelOf", { output: output + 1 })}
          aria-valuemin={MIN_DB}
          aria-valuemax={0}
          aria-valuenow={Math.round(db)}
          className="h-40 w-3 overflow-hidden rounded bg-neutral-800"
        >
          <span
            className={`block h-full origin-bottom transition-transform duration-75 ${db > -3 ? "bg-amber-300" : "bg-green-400"}`}
            style={{ transform: `scaleY(${1 - db / MIN_DB})` }}
          />
        </span>
        {isLifeTone ? (
          <span className="w-20 text-center text-neutral-300 text-sm">{t("outputs.lifeTone")}</span>
        ) : (
          <VolumeFader
            label={t("outputs.volumeOf", { output: output + 1 })}
            gain={gain}
            maxDb={0}
            vertical
            onChange={onChange}
          />
        )}
      </div>
      {clips > 0 && (
        <span className="text-center text-red-400 text-sm">
          {t("outputs.clipped", { count: number(clips) })}
        </span>
      )}
    </div>
  );
}
