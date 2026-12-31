import { useEffect, useState } from "react";
import { type EntryStatus, engine, type SongBeats } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { live, useTransport } from "../status.ts";
import { folderName } from "../units.ts";
import type { Rescue } from "./rescue.ts";
import { markerTone } from "./tape.ts";
import { clock, placeAt, tempoAt } from "./timing.ts";

/** Beats of a song. `null` without a tempo or while they are not known. */
export function useBeats(entry: EntryStatus | undefined): SongBeats | null {
  const [found, setFound] = useState<{ key: string; grid: SongBeats } | null>(null);
  const id = entry?.id;
  const tempo = entry?.settings.tempo;
  const key = tempo && entry.seconds ? JSON.stringify([id, entry.seconds, tempo]) : null;
  useEffect(() => {
    if (key === null || id === undefined) {
      return;
    }
    let wanted = true;
    engine.songBeats(id).then(
      (grid) => wanted && setFound({ key, grid }),
      // The song is gone, or its state already tells what is wrong with the tempo.
      () => {},
    );
    return () => {
      wanted = false;
    };
  }, [key, id]);
  return found && found.key === key && found.grid.beats.length > 0 ? found.grid : null;
}

export function NowPlaying({
  entry,
  next,
  rescue,
}: {
  /** The one in the engine. */
  entry: EntryStatus | undefined;
  next: EntryStatus | undefined;
  rescue: Rescue;
}) {
  const { t } = useI18n();
  return (
    <header className="grid grid-cols-[minmax(0,1fr)_auto_auto] items-end gap-x-9 compact:gap-x-5">
      <h1 className="truncate font-display font-semibold text-[34px] leading-[1.15] compact:text-[26px]">
        {entry ? folderName(entry.folder) : t("stage.noSong")}
      </h1>
      {entry && <Tempo entry={entry} />}
      {entry && <Remaining />}
      <p aria-live="polite" className="truncate text-[15px] text-soft">
        <Next entry={entry} next={next} rescue={rescue} />
      </p>
    </header>
  );
}

/** What is about to happen. */
function Next({
  entry,
  next,
  rescue,
}: {
  entry: EntryStatus | undefined;
  next: EntryStatus | undefined;
  rescue: Rescue;
}) {
  const { t, number } = useI18n();
  const { order, waiting, held } = rescue;
  const gap = usePolled(live, ({ transport }) =>
    transport.state === "waiting" && transport.sampleRate
      ? Math.ceil(transport.waitFrames / transport.sampleRate)
      : null,
  );
  if (!entry) {
    return null;
  }
  if (gap !== null) {
    return t("stage.waiting", { seconds: gap });
  }
  if (waiting) {
    const { kind, bars, moment, name = "" } = order ?? { kind: "position", bars: 0, moment: "bar" };
    return (
      <span className="text-text">
        {t(`stage.jump.${kind}`, { bars, name, when: t(`stage.when.${moment}`) })}
      </span>
    );
  }
  if (held) {
    return <span className="text-amber">{t("stage.held")}</span>;
  }
  if (!next) {
    return t("stage.next.last");
  }
  const { atEnd, sampleRate } = entry.settings;
  const name = folderName(next.folder);
  return typeof atEnd === "object"
    ? t("stage.next.continueAfter", {
        seconds: number(atEnd.continueAfter / (sampleRate || 48_000)),
        name,
      })
    : t(`stage.next.${atEnd}`, { name });
}

function Tempo({ entry }: { entry: EntryStatus }) {
  const { t, number } = useI18n();
  const grid = useBeats(entry);
  const { tempo } = entry.settings;
  const seconds = usePolled(live, ({ transport }) =>
    transport.sampleRate ? transport.positionFrames / transport.sampleRate : 0,
  );
  if (!grid || !tempo) {
    return <span className="row-span-2" />;
  }
  const now = tempoAt(tempo, grid, seconds ?? 0);
  const place = placeAt(grid, seconds ?? 0);
  return (
    <p className="row-span-2 flex items-baseline gap-4 whitespace-nowrap pb-1 font-display font-light text-[26px] leading-none compact:gap-3 compact:text-xl">
      {now && (
        <>
          <span>
            {number(Math.round(now.bpm))}
            <small className="ml-1.5 font-normal font-sans text-[13px] text-soft">BPM</small>
          </span>
          <span>
            {now.beats}/{now.unit}
          </span>
        </>
      )}
      <span title={t("stage.beat")} className="min-w-[3ch] text-right">
        {place ? `${place.bar + 1}.${place.beat + 1}` : "–"}
      </span>
    </p>
  );
}

function Remaining() {
  const { t } = useI18n();
  const text = usePolled(live, ({ transport }) => {
    const { songFrames, positionFrames, sampleRate } = transport;
    return songFrames !== null && sampleRate
      ? `-${clock((songFrames - positionFrames) / sampleRate, Math.ceil)}`
      : "";
  });
  return (
    <p
      title={t("stage.remaining")}
      className="row-span-2 font-display font-light text-[50px] leading-none compact:text-[38px]"
    >
      {text}
    </p>
  );
}

/** The whole song. Pressing it goes there: while playing, at the end of the bar. */
export function SongLine({ entry, rescue }: { entry: EntryStatus | undefined; rescue: Rescue }) {
  const { t } = useI18n();
  const position = useTransport("positionFrames") ?? 0;
  const total = useTransport("songFrames") ?? 0;
  const rate = useTransport("sampleRate") ?? 48_000;
  const state = useTransport("state");
  /** Where the operator is dragging to. Only sent on release. */
  const [target, setTarget] = useState<number | null>(null);
  const allowed = total > 0 && state !== "waiting" && (state !== "playing" || rescue.available);

  async function commit() {
    if (target !== null) {
      await rescue.goTo(target);
      setTarget(null);
    }
  }

  const part = (frame: number) => `${(100 * frame) / Math.max(total, 1)}%`;
  return (
    <div className="mt-5 compact:mt-3">
      {entry && <Markers entry={entry} rescue={rescue} />}
      <div
        className="relative h-5"
        title={t(rescue.available ? "transport.seekHint" : "transport.seekNeedsMap")}
      >
        <div className="absolute inset-x-0 top-2 h-1 rounded-full bg-key">
          <div className="h-full rounded-full bg-amber" style={{ width: part(position) }} />
        </div>
        {target !== null && (
          <span
            className="absolute top-0.5 h-4 w-0.5 rounded-full bg-text"
            style={{ left: part(target) }}
          />
        )}
        <input
          type="range"
          className="absolute inset-0 w-full cursor-pointer opacity-0 disabled:cursor-default"
          aria-label={t("transport.seek")}
          aria-valuetext={clock((target ?? position) / rate)}
          min={0}
          max={Math.max(total, 1)}
          step={Math.round(rate / 10)}
          value={target ?? position}
          disabled={!allowed}
          onChange={(event) => setTarget(event.target.valueAsNumber)}
          onPointerUp={commit}
          onKeyUp={commit}
          onBlur={commit}
        />
      </div>
    </div>
  );
}

/** Names of the markers, over the line of the whole song. */
function Markers({ entry, rescue }: { entry: EntryStatus; rescue: Rescue }) {
  const { settings, seconds } = entry;
  const total = (seconds ?? 0) * settings.sampleRate;
  const markers = settings.markers
    .map((marker, index) => ({ ...marker, index }))
    .filter(({ at }) => at < total)
    .sort((a, b) => a.at - b.at);
  if (markers.length === 0) {
    return null;
  }
  const part = (at: number) => (100 * at) / total;
  return (
    <div className="relative -mb-2 h-5.5 text-xs leading-4">
      {markers.map(({ name, at, index }, order) => (
        <button
          key={index}
          type="button"
          title={name}
          disabled={!rescue.canGoToMarker}
          className="absolute top-0 h-full truncate pr-1.5 pb-1 text-left hover:brightness-125 disabled:opacity-60"
          style={{
            left: `${part(at)}%`,
            // Up to the next one: names never cover each other.
            width: `${part(markers[order + 1]?.at ?? total) - part(at)}%`,
            color: markerTone(name),
          }}
          onClick={() => rescue.goToMarker(index, name)}
        >
          {name}
          <span className="absolute bottom-0 left-0 h-1.5 w-0.5 bg-current" />
        </button>
      ))}
    </div>
  );
}
