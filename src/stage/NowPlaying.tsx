import { type ReactNode, useEffect, useState } from "react";
import { type EntryStatus, engine, type SongBeats } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { live, sequence, useTransport } from "../status.ts";
import { folderName, gapOf, rounded } from "../units.ts";
import { Icon } from "./icons.tsx";
import { firstBarOf, markersInOrder, plannedPasses, rateOf, songOf } from "./plan.ts";
import type { Rescue } from "./rescue.ts";
import { markerTone } from "./tape.ts";
import { clock, placeAt, tempoAt } from "./timing.ts";

/**
 * Beats of a song. `null` without a tempo or while they are not known. After a change of tempo, the
 * ones from before stay until the new ones arrive: without any, what depends on them would blink.
 */
export function useBeats(entry: EntryStatus | undefined): SongBeats | null {
  const [found, setFound] = useState<{ id: number; grid: SongBeats } | null>(null);
  const id = entry?.id;
  const tempo = entry?.settings.tempo;
  const key = tempo && entry.seconds ? JSON.stringify([id, entry.seconds, tempo]) : null;
  useEffect(() => {
    if (key === null || id === undefined) {
      return;
    }
    let wanted = true;
    engine.songBeats(id).then(
      (grid) => wanted && setFound({ id, grid }),
      // The song is gone, or its state already tells what is wrong with the tempo.
      () => wanted && setFound(null),
    );
    return () => {
      wanted = false;
    };
  }, [key, id]);
  if (key === null || !found || found.id !== id || found.grid.beats.length === 0) {
    return null;
  }
  return found.grid;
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
    <header className="grid h-16 shrink-0 grid-cols-[minmax(0,1fr)_auto] content-center items-center gap-x-4 border-ink border-b bg-panel px-6 compact:h-13 compact:gap-x-3 compact:px-4">
      <h1 className="truncate font-display font-semibold text-xl leading-7">
        {entry ? folderName(entry.folder) : t("stage.noSong")}
      </h1>
      {entry && <Tempo entry={entry} />}
      <p aria-live="polite" className="truncate text-soft">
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
  const silenced = useTransport("silenced");
  const wait = usePolled(live, ({ transport }) =>
    transport.state === "waiting" && transport.sampleRate
      ? Math.ceil(transport.waitFrames / transport.sampleRate)
      : null,
  );
  const ending = usePolled(sequence, ({ entries, ending }) => {
    const song = entries.find(({ id }) => id === ending);
    return song ? folderName(song.folder) : null;
  });
  const left = usePolled(live, ({ transport }) =>
    Math.ceil(transport.endingFrames / (transport.sampleRate ?? 48_000)),
  );
  const passes = usePolled(live, ({ transport }) =>
    entry ? plannedPasses(entry.settings, transport) : null,
  );
  if (!entry) {
    return null;
  }
  if (wait !== null) {
    return t("stage.waiting", { seconds: wait });
  }
  if (waiting) {
    const { kind, bars, moment, name = "" } = order ?? { kind: "position", bars: 0, moment: "bar" };
    return (
      <span className="text-text">
        {t(`stage.jump.${kind}`, { bars, name, when: t(`stage.when.${moment}`) })}
      </span>
    );
  }
  if (held && passes !== null) {
    return <span className="text-amber">{t("stage.repeating", { passes })}</span>;
  }
  if (held) {
    const text = t(silenced ? "stage.heldSilent" : "stage.held");
    return <span className="text-amber">{text}</span>;
  }
  if (ending && left) {
    return t("stage.ending", { name: ending, seconds: left });
  }
  if (!next) {
    return t("stage.next.last");
  }
  const { atEnd } = entry.settings;
  const gap = gapOf(entry.settings);
  const timed = gap < 0 ? "overlap" : "continueAfter";
  const kind = typeof atEnd === "string" ? atEnd : timed;
  const name = folderName(next.folder);
  const label = (
    <span
      className={`shrink-0 rounded-control px-1.5 font-semibold text-xs ${kind === "stop" ? "bg-key text-soft" : "bg-mint/25 text-mint"}`}
    >
      {t(`stage.next.${kind}`, { seconds: number(rounded(Math.abs(gap), 2)) })}
    </span>
  );
  // In the order it happens: a pause comes before the song. A long name is cut, but never the label.
  const paused = kind === "stop" || kind === "continueAfter";
  return (
    <span className="flex items-center gap-2">
      {paused && label}
      <span className="truncate">{paused ? `→ ${name}` : t("stage.next", { name })}</span>
      {!paused && label}
    </span>
  );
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
  const first = firstBarOf({ grid, from: entry.settings.trim.start / rateOf(entry.settings) });
  return (
    <div className="row-span-2 flex gap-1.5 whitespace-nowrap text-name leading-none">
      {now && (
        <>
          <Box>
            {number(Math.round(now.bpm))}
            <small className="font-normal font-sans text-soft text-xs">BPM</small>
          </Box>
          <Box>
            {now.beats}/{now.unit}
          </Box>
        </>
      )}
      <Box title={t("stage.beat")}>
        <span className="min-w-[2ch] text-right">
          {place && place.bar >= first ? place.bar + 1 - first : "–"}
        </span>
        <Beats count={now?.beats ?? 0} current={place?.beat ?? null} />
      </Box>
    </div>
  );
}

function Box({ title, children }: { title?: string; children: ReactNode }) {
  return (
    <span
      title={title}
      className="flex h-7.5 items-center gap-1.5 rounded-control bg-ink px-2.5 compact:h-7"
    >
      {children}
    </span>
  );
}

/** One dot for each beat of the bar, with the current one lit. */
function Beats({ count, current }: { count: number; current: number | null }) {
  const size = count > 6 ? "size-1" : "size-1.5";
  return (
    <span
      role="img"
      aria-label={current === null ? "–" : `${current + 1}/${count}`}
      className="flex gap-1"
    >
      {Array.from({ length: count }, (_, beat) => (
        <span
          // biome-ignore lint/suspicious/noArrayIndexKey: a beat is its position
          key={beat}
          className={`rounded-full ${size} ${beat === current ? "bg-amber" : "bg-off"}`}
        />
      ))}
    </span>
  );
}

/** At the end of the line of the song, as in any player: there, it explains itself. */
function Remaining() {
  const { t } = useI18n();
  const text = usePolled(live, ({ transport }) => {
    const { songFrames, positionFrames, sampleRate } = transport;
    return songFrames !== null && sampleRate
      ? `-${clock((songFrames - positionFrames) / sampleRate, Math.ceil)}`
      : "";
  });
  return (
    <span title={t("stage.remaining")} className="min-w-[5ch] text-right text-name leading-5">
      {text}
    </span>
  );
}

/** The whole song. Pressing it goes there: while playing, at the end of the bar. */
export function SongLine({
  entry,
  rescue,
  onEdit,
}: {
  entry: EntryStatus | undefined;
  rescue: Rescue;
  /** `null` while there is another dialog that must not be lost. */
  onEdit: (() => void) | null;
}) {
  const { t } = useI18n();
  const position = useTransport("positionFrames") ?? 0;
  const start = useTransport("startFrames") ?? 0;
  const end = useTransport("songFrames") ?? 0;
  const total = end - start;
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

  const part = (frame: number) => `${(100 * (frame - start)) / Math.max(total, 1)}%`;
  return (
    <div className="mt-3 flex shrink-0 items-end gap-3 compact:mt-2">
      <div className="min-w-0 flex-1">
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
            aria-valuetext={clock(((target ?? position) - start) / rate)}
            min={start}
            max={Math.max(end, start + 1)}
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
      {entry && <Remaining />}
      {entry && (
        <button
          type="button"
          className="-mb-1 grid size-7 shrink-0 place-items-center rounded-control enabled:hover:bg-key-up disabled:text-off"
          title={t("editor.openHint")}
          aria-label={t("editor.title")}
          disabled={!onEdit}
          onClick={onEdit ?? undefined}
        >
          <Icon name="edit" />
        </button>
      )}
    </div>
  );
}

/** Names of the markers, over the line of the whole song. */
function Markers({ entry, rescue }: { entry: EntryStatus; rescue: Rescue }) {
  const { settings, seconds } = entry;
  const sampleRate = rateOf(settings);
  const { from, until } = songOf(settings.trim, { sampleRate, length: seconds ?? 0, grid: null });
  const markers = markersInOrder(entry);
  if (markers.length === 0) {
    return null;
  }
  const part = (at: number) => (100 * (at / sampleRate - from)) / (until - from);
  return (
    <div className="relative -mb-2 h-5.5 text-xs leading-4">
      {markers.map(({ name, at, index }, order) => (
        <button
          key={index}
          type="button"
          title={order < 9 ? `${name} (${order + 1})` : name}
          disabled={!rescue.canGoToMarker}
          className="absolute top-0 h-full truncate pr-1.5 pb-1 text-left hover:brightness-125 disabled:opacity-60"
          style={{
            left: `${part(at)}%`,
            // Up to the next one: names never cover each other.
            width: `${part(markers[order + 1]?.at ?? until * sampleRate) - part(at)}%`,
            color: markerTone(name),
          }}
          onClick={() => rescue.goToMarker(index, name)}
        >
          {order < 9 && <span className="mr-1 text-soft">{order + 1}</span>}
          {name}
          <span className="absolute bottom-0 left-0 h-1.5 w-0.5 bg-current" />
        </button>
      ))}
    </div>
  );
}
