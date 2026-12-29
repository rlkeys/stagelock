import { useState } from "react";
import { engine } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { live, mixer, useRunning, useTransport } from "../status.ts";
import { Button, Panel, useActions } from "../ui.tsx";
import { formatTime } from "../units.ts";

export function TransportPanel() {
  const { t } = useI18n();
  const { run } = useActions();
  const state = useTransport("state") ?? "stopped";
  const song = useTransport("song");
  const running = useRunning();
  const change = (action: () => Promise<unknown>) =>
    run(async () => {
      await action();
      await live.refresh();
    });
  return (
    <Panel title={t("transport.title")}>
      <div className="flex flex-wrap items-center gap-3">
        <Button
          className="text-xl"
          active={running}
          disabled={song === null}
          onClick={() => change(engine.play)}
        >
          {t("transport.play")}
        </Button>
        <Button
          className="text-xl"
          active={state === "paused"}
          disabled={song === null}
          onClick={() => change(engine.pause)}
        >
          {t("transport.pause")}
        </Button>
        <Button className="text-xl" disabled={song === null} onClick={() => change(engine.stop)}>
          {t("transport.stop")}
        </Button>
        <p className="text-lg">{t(`transport.state.${state}`)}</p>
      </div>
      <Position />
    </Panel>
  );
}

function Position() {
  const { t } = useI18n();
  const { run } = useActions();
  const position = useTransport("positionFrames") ?? 0;
  const total = useTransport("songFrames") ?? 0;
  const sampleRate = useTransport("sampleRate") ?? 48_000;
  const state = useTransport("state");
  const song = useTransport("song");
  const hasMap = usePolled(mixer, ({ click }) => click !== null) ?? false;
  /** Where the operator is dragging to. Only sent on release. */
  const [target, setTarget] = useState<number | null>(null);
  const allowed = song !== null && state !== "waiting" && (state !== "playing" || hasMap);

  async function commit() {
    if (target === null || song === null) {
      return;
    }
    // While playing, every jump waits for the end of the bar.
    const jump = state === "playing" ? engine.jumpToBarOf : engine.seek;
    await run(() => jump(song, target));
    await live.refresh();
    setTarget(null);
  }

  return (
    <>
      <p className="font-bold text-4xl tabular-nums">
        {formatTime(target ?? position, sampleRate)}
        <span className="font-normal text-neutral-300 text-xl">
          {" / "}
          {formatTime(total, sampleRate)}
        </span>
      </p>
      <input
        type="range"
        aria-label={t("transport.seek")}
        aria-valuetext={formatTime(target ?? position, sampleRate)}
        min={0}
        max={Math.max(total, 1)}
        step={Math.round(sampleRate / 10)}
        value={target ?? position}
        disabled={!allowed}
        onChange={(event) => setTarget(event.target.valueAsNumber)}
        onPointerUp={commit}
        onKeyUp={commit}
        onBlur={commit}
      />
      <p className="text-neutral-300 text-sm">
        {t(hasMap ? "transport.seekHint" : "transport.seekNeedsMap")}
      </p>
    </>
  );
}
