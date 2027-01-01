import { type ComponentProps, createContext, type ReactNode, useContext, useState } from "react";
import {
  type EntryStatus,
  engine,
  type OutputRoute,
  type ShowClick,
  type SongWaveform,
  type TrackSettings,
} from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { useDraft, usePolled } from "../polling.ts";
import { usePreference } from "../preferences.ts";
import { lifeTone, live, mixer, sequence, useChannels } from "../status.ts";
import {
  RouteSelect,
  shortRoute,
  useActions,
  useFullRouteName,
  useVolumeText,
  VolumeFader,
} from "../ui.tsx";
import {
  folderName,
  gainToDb,
  MAX_DB,
  MIN_DB,
  outputsInUse,
  routeExists,
  soundsWhileHeld,
} from "../units.ts";
import { Icon } from "./icons.tsx";
import { levelAt } from "./waveform.ts";

/** One channel per row, with room for long names, instead of one per column. */
const InRows = createContext<"tracks" | "outputs" | null>(null);

/** With more pairs of outputs than this, they take less room in rows too. */
const MAX_COLUMNS = 2;

/** A song over its tracks and, always in the same place, the click and the volume of each output. */
export function Mixer({
  entry,
  playing,
}: {
  entry: EntryStatus | undefined;
  /** Waveform of the song, if it is the one in the engine. `null` for the others. */
  playing: { waveform: SongWaveform | null } | null;
}) {
  const { t } = useI18n();
  const tracks = entry?.settings.tracks ?? [];
  // Without the song in memory, the ones already configured.
  const names = (entry?.song?.stems ?? tracks).map(({ name }) => name);
  const solo = tracks.some(({ settings }) => settings.solo);
  const [layout, setLayout] = usePreference("mixerLayout", ["rows", "columns"]);
  const other = layout === "rows" ? "columns" : "rows";
  const click = usePolled(sequence, ({ click }) => click);
  const gains = usePolled(mixer, ({ outputGains }) => outputGains) ?? [];
  const pairs = gains.flatMap((_, first) =>
    first % 2 === 0 ? [{ first, gains: gains.slice(first, first + 2) }] : [],
  );
  const inRows = layout === "rows";
  const outputsInRows = inRows && pairs.length > MAX_COLUMNS;
  const [wideOutputs, setWideOutputs] = useState(false);
  const wide = outputsInRows && wideOutputs;
  const width = wide ? "narrow" : "widen";
  const collapsible = pairs.length > MAX_COLUMNS;
  const entries = usePolled(sequence, ({ entries }) => entries);
  const used = entries && click && outputsInUse(entries, click);
  const tone = usePolled(lifeTone, ({ settings }) => settings?.output ?? null);
  // Once its volume is changed, a pair stays: it must not vanish when the fader comes back to 0 dB.
  const [changed, setChanged] = useState<number[]>([]);
  const justChanged = pairs.filter(
    ({ first, gains }) => gains.some((gain) => gain !== 1) && !changed.includes(first),
  );
  if (justChanged.length > 0) {
    setChanged([...changed, ...justChanged.map(({ first }) => first)]);
  }
  const unused = pairs.filter(
    ({ first, gains }) =>
      collapsible &&
      used &&
      !changed.includes(first) &&
      !gains.some((_, side) => used.includes(first + side) || tone === first + side),
  );
  // With nothing in use yet, the first pair is still there.
  const spare = unused.length === pairs.length ? unused.slice(1) : unused;
  const [allOutputs, setAllOutputs] = useState(false);
  const shown = allOutputs ? pairs : pairs.filter((pair) => !spare.includes(pair));
  const note = playing ? undefined : t("tracks.notCurrent");
  const tool = (
    <button
      type="button"
      className="-ml-1.5 grid size-6 shrink-0 place-items-center rounded-control text-soft hover:bg-key-up hover:text-text"
      title={t(`mixer.${other}`)}
      aria-label={t(`mixer.${other}`)}
      onClick={() => setLayout(other)}
    >
      <Icon name={other} size={14} />
    </button>
  );
  return (
    <section
      aria-label={t("mixer.title")}
      className="flex h-[clamp(21rem,50vh,44rem)] min-h-56 justify-between gap-4 border-ink border-t bg-panel px-6 py-3.5 compact:h-[clamp(18rem,45vh,44rem)] compact:gap-3 compact:px-4 compact:py-2"
    >
      {entry ? (
        <Group
          name={folderName(entry.folder)}
          className={inRows ? "@container min-w-0 max-w-5xl flex-1" : "min-w-0"}
          line={playing ? "bg-amber" : "bg-soft"}
          tall={inRows}
          header={
            inRows ? (
              <SongHeader
                key={entry.id}
                id={entry.id}
                name={folderName(entry.folder)}
                note={note}
                confirmed={entry.settings.gain}
                tool={tool}
              />
            ) : (
              <div className="flex min-w-0 items-center gap-1.5 px-3">
                {tool}
                <h2 className="truncate font-semibold">{folderName(entry.folder)}</h2>
                {note && <Note>{note}</Note>}
              </div>
            )
          }
        >
          <InRows value={inRows ? "tracks" : null}>
            <div className={inRows ? ROWS : "contents"}>
              {!inRows && (
                <div className="flex shrink-0 rounded-bl-panel bg-key/70 px-3 py-2.5 compact:px-2 compact:py-1.5">
                  <SongVolume key={entry.id} id={entry.id} confirmed={entry.settings.gain} />
                </div>
              )}
              {/* Every track is under the song. */}
              <div className={inRows ? LIST : STRIPS}>
                {names.map((name) => {
                  const key = `${entry.id}:${name}`;
                  const track = tracks.find((track) => track.name === name);
                  return track ? (
                    <Track
                      key={key}
                      id={entry.id}
                      name={name}
                      confirmed={track.settings}
                      whileHeld={soundsWhileHeld(track)}
                      waveform={playing?.waveform ?? null}
                      silenced={solo && !track.settings.solo}
                      songGain={entry.settings.gain}
                    />
                  ) : (
                    <Unrouted key={key} id={entry.id} name={name} />
                  );
                })}
              </div>
            </div>
          </InRows>
        </Group>
      ) : (
        <span />
      )}
      <Group
        name={t("mixer.show")}
        className={
          outputsInRows
            ? `${SLIDE} ${wide ? WIDE : NARROW}`
            : `shrink-0 ${inRows ? "max-w-[min(50%,100%-26rem)]" : "max-w-1/2"}`
        }
        line="bg-off"
        tall={inRows}
        header={
          <div className="flex min-w-0 flex-1 items-center justify-between px-3">
            <h2 className="truncate font-semibold">{t("mixer.show")}</h2>
            {/* At the edge that stays still, so pressing it again undoes it. */}
            {outputsInRows && (
              <button
                type="button"
                className="-mr-1.5 grid size-6 shrink-0 place-items-center rounded-control text-soft hover:bg-key-up hover:text-text"
                title={t(`mixer.${width}`)}
                aria-label={t(`mixer.${width}`)}
                onClick={() => setWideOutputs(!wideOutputs)}
              >
                <Icon name={width} size={14} />
              </button>
            )}
          </div>
        }
      >
        <InRows value={outputsInRows ? "outputs" : null}>
          <div className={outputsInRows ? ROWS : "contents"}>
            <div className={outputsInRows ? LIST : STRIPS}>
              {click && <Click confirmed={click} />}
              {shown.map(({ first, gains }) => (
                <Master key={`${first}:${gains.length}`} first={first} confirmed={gains} />
              ))}
              {spare.length > 0 && (
                <SpareOutputs
                  count={spare.reduce((count, { gains }) => count + gains.length, 0)}
                  open={allOutputs}
                  onPress={() => setAllOutputs(!allOutputs)}
                />
              )}
            </div>
          </div>
        </InRows>
      </Group>
    </section>
  );
}

/** Only the outputs have a width of their own: the song takes what is left. */
const SLIDE =
  "max-w-5xl shrink-0 transition-[width] duration-200 ease-out motion-reduce:transition-none";
// Without `vw`, which would also make the width slide behind the window while it is resized.
// It gives way before the song gets too narrow to show where the tracks go (`TRACK_COLUMNS`).
const NARROW = "w-[min(clamp(22.5rem,37%,36rem),100%-26rem)] compact:w-[min(19rem,100%-26rem)]";
const WIDE = "w-[calc(99%-clamp(18rem,34%,34rem))] compact:w-[calc(100%-18.25rem)]";

const STRIPS =
  "flex min-w-0 gap-5 overflow-x-auto overflow-y-hidden px-4 py-2.5 compact:gap-3 compact:px-3 compact:py-1.5 [scrollbar-color:var(--color-off)_transparent] [scrollbar-width:thin]";

const ROWS =
  "min-w-0 flex-1 overflow-y-auto [scrollbar-color:var(--color-off)_transparent] [scrollbar-gutter:stable] [scrollbar-width:thin]";

/** The rows share the height that is left, up to a limit. */
const LIST = "flex min-h-full flex-col py-1";

/** As short as it can be: the scale already tells the unit. */
function RowVolume({ volume }: { volume: string | undefined }) {
  const { t } = useI18n();
  return (
    <span className="whitespace-nowrap text-right text-soft text-xs" title={volume}>
      {volume === t("tracks.silent") ? "-∞" : volume?.replace(/\s*dB$/, "")}
    </span>
  );
}

/** It gives way to the name of the song. */
const Note = ({ children }: { children: string }) => (
  <p className="min-w-0 truncate text-amber text-xs" title={children}>
    {children}
  </p>
);

/**
 * The song, in the header, is aligned with its tracks. When the outputs take most of the
 * width, and the song is too narrow, the tracks do not show where they go.
 */
const TRACK_COLUMNS =
  "grid items-center gap-2 px-3 grid-cols-[minmax(0,1fr)_58px_clamp(80px,22%,170px)_32px_24px] @max-[24rem]:grid-cols-[minmax(0,1fr)_80px_32px_24px]";

/** At most, in the height of a row. */
const TWO_LINES = "line-clamp-2 [overflow-wrap:anywhere] leading-[14px]";

/** Channels that belong together, under the name of what they belong to. */
function Group({
  name,
  header,
  line,
  tall,
  className,
  children,
}: {
  name: string;
  header: ReactNode;
  /** Color of the line on top. */
  line: string;
  /** With room for a fader in the header. */
  tall: boolean;
  className: string;
  children: ReactNode;
}) {
  return (
    <section
      aria-label={name}
      className={`flex flex-col overflow-hidden rounded-panel bg-bar ${className}`}
    >
      <span className={`h-0.5 shrink-0 ${line}`} />
      <header
        className={`flex shrink-0 items-center bg-key ${tall ? "h-9 compact:h-8" : "h-7 compact:h-6"}`}
      >
        {header}
      </header>
      <div className="flex min-h-0 flex-1">{children}</div>
    </section>
  );
}

/** As in REAPER, a small meter stands next to the fader. */
const ROW_FADER =
  "grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-2 [&>:last-child]:col-start-2";

/** Name, output, fader and buttons, one above the other or, in rows, side by side. */
function Strip({
  name,
  hint = name,
  off = false,
  alert = false,
  route,
  fader,
  volume,
  buttons,
}: {
  name: string;
  hint?: string;
  /** It does not sound now, on purpose. */
  off?: boolean;
  alert?: boolean;
  route?: ReactNode;
  fader?: ReactNode;
  volume?: string;
  buttons?: ReactNode;
}) {
  const rows = useContext(InRows);
  if (rows) {
    const title = (
      <span
        className={`font-semibold ${rows === "tracks" ? TWO_LINES : "shrink-0"} ${off ? "opacity-50" : ""} ${alert ? "text-alert" : ""}`}
        title={hint}
      >
        {name}
      </span>
    );
    return (
      <div
        className={`max-h-11 min-h-8 flex-1 compact:min-h-7.5 ${off ? "[--cap:#5d6373]" : ""} ${
          rows === "tracks"
            ? TRACK_COLUMNS
            : "grid grid-cols-[96px_minmax(0,1fr)_32px_24px] items-center gap-2 px-3"
        }`}
      >
        {rows === "tracks" ? (
          <>
            {title}
            <span className="@max-[24rem]:hidden">{route}</span>
          </>
        ) : (
          // Only the click has an output to choose, and its name is short.
          <span className="flex min-w-0 items-center gap-2 whitespace-nowrap">
            {title}
            <span className="min-w-0 flex-1 truncate empty:hidden">{route}</span>
          </span>
        )}
        <div className={`${ROW_FADER} ${rows === "outputs" ? "[&>:last-child]:min-w-2.75" : ""}`}>
          {fader}
        </div>
        <RowVolume volume={volume} />
        {/* Mute over solo, as a single piece: side by side they would take room from the names. */}
        <span
          className={
            rows === "tracks"
              ? "my-0.5 flex flex-col gap-px self-stretch overflow-hidden rounded-control"
              : "flex gap-1"
          }
        >
          {buttons}
        </span>
      </div>
    );
  }
  return (
    <div
      className={`grid w-19 shrink-0 grid-rows-[18px_28px_minmax(40px,1fr)_16px_24px] gap-2.5 compact:gap-1.5 ${off ? "[--cap:#5d6373]" : ""}`}
    >
      <span
        className={`w-full truncate text-center font-semibold ${off ? "opacity-50" : ""} ${alert ? "text-alert" : ""}`}
        title={hint}
      >
        {name}
      </span>
      <span className="text-center">{route}</span>
      <div className="flex min-h-0 justify-between">{fader}</div>
      <span className="text-center text-soft text-xs">{volume}</span>
      <span className="flex gap-1">{buttons}</span>
    </div>
  );
}

function Toggle({
  label,
  on,
  color,
  onPress,
  children,
}: {
  label: string;
  on: boolean;
  color: string;
  onPress: () => void;
  children: ReactNode;
}) {
  const size =
    useContext(InRows) === "tracks"
      ? "w-full flex-1 text-[10px]"
      : "h-6 flex-1 rounded-control text-xs";
  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      aria-pressed={on}
      className={`grid place-items-center font-semibold leading-none ${size} ${on ? color : "bg-key hover:bg-key-up"}`}
      onClick={onPress}
    >
      {children}
    </button>
  );
}

/** Half of the cap of a fader: its middle never reaches the ends. The scale and the meters follow. */
const CAP = 7;
const MARKS = Array.from({ length: (MAX_DB - MIN_DB) / 6 + 1 }, (_, step) => MAX_DB - 6 * step);
/** From here on, it is close to clipping. */
const HOT_DB = -3;

/** From the bottom, as a part of the height. */
const heightOf = (db: number, maxDb: number) => (db - MIN_DB) / (maxDb - MIN_DB);

/** Where a level is, from the bottom of a fader. */
const placeOf = (db: number, maxDb: number) =>
  `calc(${CAP}px + (100% - ${2 * CAP}px) * ${heightOf(db, maxDb)})`;

/** Between the fader and the meter, since it is for both. In rows, the value is next to the fader. */
function Scale({ maxDb }: { maxDb: number }) {
  if (useContext(InRows)) {
    return null;
  }
  return (
    <span
      aria-hidden
      className="scale relative w-4 text-[9px] text-soft leading-none compact:text-[8px]"
    >
      {MARKS.filter((db) => db <= maxDb).map((db) => (
        <span
          key={db}
          className={`absolute right-0 translate-y-1/2 ${db === 0 ? "text-text" : ""} ${db % 12 === 0 ? "" : "fine"}`}
          style={{ bottom: placeOf(db, maxDb) }}
        >
          {db > 0 ? `+${db}` : db}
        </span>
      ))}
    </span>
  );
}

/** With a line at 0 dB, behind the cap. */
function Fader(props: Omit<ComponentProps<typeof VolumeFader>, "className">) {
  if (useContext(InRows)) {
    return (
      <span className="relative flex">
        <span
          className="absolute inset-y-0.5 w-px bg-off"
          style={{ left: placeOf(0, props.maxDb) }}
        />
        <VolumeFader className="flat relative" {...props} />
      </span>
    );
  }
  return (
    <span className="relative">
      <span
        className="absolute inset-x-0.5 h-px bg-off"
        style={{ bottom: placeOf(0, props.maxDb) }}
      />
      <VolumeFader className="upright relative" {...props} />
    </span>
  );
}

/** `level` is from 0 to 1, on the same scale as a fader up to `maxDb`. */
function Meter({ label, level, maxDb }: { label: string; level: number; maxDb: number }) {
  const db = gainToDb(level);
  const hot = `${100 * heightOf(HOT_DB, maxDb)}%`;
  const inRows = useContext(InRows) !== null;
  return (
    // biome-ignore lint/a11y/useSemanticElements: <meter> cannot be animated with a transform
    <span
      role="meter"
      aria-label={label}
      aria-valuemin={MIN_DB}
      aria-valuemax={0}
      aria-valuenow={Math.min(0, Math.round(db))}
      className={`w-1.25 ${inRows ? "h-5.5" : ""}`}
      style={{
        marginBlock: inRows ? 0 : CAP,
        background: `linear-gradient(0deg, var(--color-mint) ${hot}, var(--color-amber) ${hot})`,
      }}
    >
      {/* What the sound does not reach. */}
      <span
        className="block h-full origin-top bg-ink transition-transform duration-75"
        style={{ transform: `scaleY(${1 - Math.min(1, heightOf(db, maxDb))})` }}
      />
    </span>
  );
}

const plainName = (file: string) => file.replace(/\.[^.]+$/, "");

/** Needs a `key` with the song and the track. */
function Track({
  id,
  name,
  confirmed,
  whileHeld,
  waveform,
  silenced,
  songGain,
}: {
  id: number;
  name: string;
  confirmed: TrackSettings;
  /** It goes on sounding while the song is held in silence. */
  whileHeld: boolean;
  waveform: SongWaveform | null;
  /** By the solo of another track. */
  silenced: boolean;
  songGain: number;
}) {
  const { t } = useI18n();
  const { run } = useActions();
  const channels = useChannels();
  const [settings, change] = useDraft(
    confirmed,
    (settings) => engine.setTrack(id, name, settings),
    () => Promise.all([mixer.refresh(), sequence.refresh()]),
  );
  const set = (part: Partial<TrackSettings>) => run(() => change({ ...settings, ...part }));
  const { gain, muted, solo, output } = settings;
  const exists = routeExists(output, channels);
  const sounds = !muted && !silenced && exists;
  return (
    <Strip
      name={plainName(name)}
      hint={name}
      off={!sounds}
      route={
        <RouteSelect
          short
          className={`w-full text-xs ${exists ? "" : "text-alert"}`}
          label={t("tracks.outputOf", { name })}
          title={exists ? undefined : t("tracks.unavailable")}
          route={output}
          channels={channels}
          onChange={(output) => set({ output })}
        />
      }
      fader={
        <>
          <Fader
            label={t("tracks.volumeOf", { name })}
            gain={gain}
            maxDb={MAX_DB}
            onChange={(gain) => set({ gain })}
          />
          <Scale maxDb={MAX_DB} />
          <TrackMeter
            name={name}
            waveform={waveform}
            gain={sounds ? gain * songGain : 0}
            whileHeld={whileHeld}
          />
        </>
      }
      volume={useVolumeText()(gain)}
      buttons={
        <>
          <Toggle
            label={t("tracks.muteOf", { name })}
            on={muted}
            color="bg-alert text-ink"
            onPress={() => set({ muted: !muted })}
          >
            M
          </Toggle>
          <Toggle
            label={t("tracks.soloOf", { name })}
            on={solo}
            color="bg-[#6b95d4] text-ink"
            onPress={() => set({ solo: !solo })}
          >
            S
          </Toggle>
        </>
      }
    />
  );
}

/** From the waveform: the engine only measures what leaves each output. */
function TrackMeter({
  name,
  waveform,
  gain,
  whileHeld,
}: {
  name: string;
  waveform: SongWaveform | null;
  gain: number;
  whileHeld: boolean;
}) {
  const { t } = useI18n();
  const level = usePolled(live, ({ transport }) => {
    const { state, positionFrames, sampleRate, silenced } = transport;
    const sounds = state === "playing" && gain > 0 && (whileHeld || !silenced);
    return waveform && sampleRate && sounds
      ? levelAt(waveform, name, positionFrames / sampleRate) * gain
      : 0;
  });
  return <Meter label={t("mixer.levelOf", { name })} level={level ?? 0} maxDb={MAX_DB} />;
}

/** A track that was not there when the outputs were chosen: it must not start to sound by itself. */
function Unrouted({ id, name }: { id: number; name: string }) {
  const { t } = useI18n();
  const { run } = useActions();
  const channels = useChannels();
  const choose = (output: OutputRoute) =>
    run(async () => {
      await engine.setTrack(id, name, { gain: 1, muted: false, solo: false, output });
      await sequence.refresh();
    });
  return (
    <Strip
      name={plainName(name)}
      hint={name}
      alert
      route={
        <RouteSelect
          short
          className="w-full text-alert text-xs"
          label={t("tracks.outputOf", { name })}
          route={null}
          channels={channels}
          onChange={choose}
        />
      }
    />
  );
}

/** Over all of its tracks. It does not change the click, which is the same in every song. */
function useSongVolume(id: number, confirmed: number) {
  const { t } = useI18n();
  const { run } = useActions();
  const [gain, change] = useDraft(
    confirmed,
    (gain) => engine.setSongGain(id, gain),
    sequence.refresh,
  );
  const fader = (
    <>
      <Fader
        label={t("tracks.song")}
        gain={gain}
        maxDb={MAX_DB}
        onChange={(gain) => run(() => change(gain))}
      />
      <Scale maxDb={MAX_DB} />
      <span className="w-1.25" />
    </>
  );
  return { fader, volume: useVolumeText()(gain) };
}

/** Needs a `key` with the song. */
function SongVolume({ id, confirmed }: { id: number; confirmed: number }) {
  const { t } = useI18n();
  return (
    <Strip name={t("mixer.song")} hint={t("tracks.songHint")} {...useSongVolume(id, confirmed)} />
  );
}

/** In rows, the volume of the song is next to its name. Needs a `key` with the song. */
function SongHeader({
  id,
  name,
  note,
  confirmed,
  tool,
}: {
  id: number;
  name: string;
  note: string | undefined;
  confirmed: number;
  tool: ReactNode;
}) {
  const { t } = useI18n();
  const { fader, volume } = useSongVolume(id, confirmed);
  return (
    <InRows value="tracks">
      {/* The same gutter as the list below, or the columns would not match. */}
      <div className="min-w-0 flex-1 overflow-hidden [scrollbar-gutter:stable] [scrollbar-width:thin]">
        <div className={TRACK_COLUMNS}>
          <span className="col-span-2 flex min-w-0 @max-[24rem]:col-span-1 items-center gap-1.5">
            {tool}
            <h2
              className={`max-w-[calc(100%-1.5rem)] shrink-0 font-semibold ${TWO_LINES}`}
              title={name}
            >
              {name}
            </h2>
            {note && <Note>{note}</Note>}
          </span>
          <div className={ROW_FADER} title={t("tracks.songHint")}>
            {fader}
          </div>
          <RowVolume volume={volume} />
        </div>
      </div>
    </InRows>
  );
}

/** One click for the whole show: the songs only give it their tempo. */
function Click({ confirmed }: { confirmed: ShowClick }) {
  const { t } = useI18n();
  const { run } = useActions();
  const channels = useChannels();
  const [click, change] = useDraft(confirmed, engine.setShowClick, () =>
    Promise.all([sequence.refresh(), mixer.refresh()]),
  );
  const set = (part: Partial<ShowClick>) => run(() => change({ ...click, ...part }));
  const { gain, muted, output } = click;
  const name = t("click.title");
  const problem = !output
    ? t("click.noOutput")
    : routeExists(output, channels)
      ? undefined
      : t("click.unavailable");
  return (
    <Strip
      name={name}
      hint={t("click.hint")}
      off={muted || problem !== undefined}
      route={
        <RouteSelect
          short
          className={`w-full text-xs ${problem ? "text-alert" : ""}`}
          label={t("tracks.outputOf", { name })}
          title={problem}
          route={output}
          channels={channels}
          onChange={(output) => set({ output })}
        />
      }
      fader={
        <>
          <Fader
            label={t("tracks.volumeOf", { name })}
            gain={gain}
            maxDb={MAX_DB}
            onChange={(gain) => set({ gain })}
          />
          <Scale maxDb={MAX_DB} />
          <span className="w-1.25" />
        </>
      }
      volume={useVolumeText()(gain)}
      buttons={
        <Toggle
          label={t("tracks.muteOf", { name })}
          on={muted}
          color="bg-alert text-ink"
          onPress={() => set({ muted: !muted })}
        >
          M
        </Toggle>
      }
    />
  );
}

/**
 * Two outputs with one fader or, for a guide on one and a click on the other, one each. On an
 * interface with an odd number of outputs, the last one is alone.
 */
function Master({ first, confirmed }: { first: number; confirmed: number[] }) {
  const { t } = useI18n();
  const { run } = useActions();
  const [separate, setSeparate] = useState(false);
  const volumeText = useVolumeText();
  const fullName = useFullRouteName();
  const inRows = useContext(InRows) !== null;
  const tone = usePolled(lifeTone, ({ settings }) => settings?.output ?? null);
  const clipped =
    usePolled(mixer, ({ clippedSamples }) =>
      Math.max(0, ...clippedSamples.slice(first, first + 2)),
    ) ?? 0;
  const [gains, change] = useDraft(
    confirmed,
    (gains) => engine.setOutputVolumes(first, gains),
    mixer.refresh,
  );
  const isPair = gains.length === 2;
  const hasTone = tone !== null && tone >= first && tone < first + gains.length;
  // Different volumes were set apart, even if the screen has been reloaded since.
  const linked = isPair && !hasTone && !separate && gains[0] === gains[1];
  const set = (gains: number[]) => run(() => change(gains));

  function toggle() {
    setSeparate(linked);
    if (!linked) {
      // The quieter one wins: linking must never make anything louder.
      const gain = Math.min(...gains);
      void set(gains.map(() => gain));
    }
  }

  const strips = linked ? [gains] : gains.map((gain) => [gain]);
  return strips.map((group, index) => {
    const output = first + index;
    const outputs = group.map((_, side) => output + side);
    const numbers = outputs.map((output) => output + 1).join("-");
    const [gain = 1] = group;
    const isTone = hasTone && output === tone;
    const route = linked ? { pair: output } : { mono: output };
    return (
      <Strip
        key={numbers}
        name={
          inRows
            ? shortRoute(route)
            : linked
              ? t("route.pair", { left: output + 1, right: output + 2 })
              : t("route.mono", { output: output + 1 })
        }
        hint={`${fullName(route)}\n${clipped > 0 ? t("outputs.clipped", { count: clipped }) : t("outputs.title")}`}
        alert={clipped > 0}
        route={isTone && <span className="text-soft text-xs">{t("outputs.lifeTone")}</span>}
        fader={
          <>
            {!isTone && (
              <Fader
                label={t("outputs.volumeOf", { output: numbers })}
                gain={gain}
                maxDb={0}
                onChange={(gain) =>
                  set(gains.map((other, side) => (linked || side === index ? gain : other)))
                }
              />
            )}
            <Scale maxDb={0} />
            <span className="flex justify-end gap-px">
              {outputs.map((output) => (
                <OutputMeter key={output} output={output} />
              ))}
            </span>
          </>
        }
        volume={isTone ? undefined : volumeText(gain)}
        buttons={
          isPair &&
          !hasTone &&
          index === 0 && (
            <Toggle
              label={t("outputs.linkOf", { left: first + 1, right: first + 2 })}
              on={linked}
              color="text-soft hover:bg-key-up"
              onPress={toggle}
            >
              <Icon name="link" size={14} />
            </Toggle>
          )
        }
      />
    );
  });
}

/** The outputs that nothing in the show uses, in a single line. In rows, it stays in sight while they are open. */
function SpareOutputs({
  count,
  open,
  onPress,
}: {
  count: number;
  open: boolean;
  onPress: () => void;
}) {
  const { t } = useI18n();
  const inRows = useContext(InRows) !== null;
  return (
    <button
      type="button"
      aria-expanded={open}
      className={`flex shrink-0 items-center gap-1.5 bg-bar text-soft text-xs hover:text-text ${
        inRows ? "sticky bottom-0 h-8 px-3" : "w-19 flex-col justify-center text-center"
      }`}
      onClick={onPress}
    >
      <span className={inRows ? (open ? "rotate-180" : "") : open ? "rotate-90" : "-rotate-90"}>
        <Icon name="more" size={14} />
      </span>
      {open ? t("outputs.hideUnused") : t("outputs.unused", { count })}
    </button>
  );
}

function OutputMeter({ output }: { output: number }) {
  const { t } = useI18n();
  const level = usePolled(live, ({ levels }) => levels[output] ?? 0);
  return (
    <Meter label={t("outputs.levelOf", { output: output + 1 })} level={level ?? 0} maxDb={0} />
  );
}
