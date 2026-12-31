import { type ReactNode, useState } from "react";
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
import { lifeTone, live, mixer, sequence, useChannels } from "../status.ts";
import { RouteSelect, useActions, useVolumeText, VolumeFader } from "../ui.tsx";
import { folderName, gainToDb, MAX_DB, MIN_DB, routeExists } from "../units.ts";
import { Icon } from "./icons.tsx";
import { levelAt } from "./waveform.ts";

/** Tracks of a song and, always in the same place, the click and the volume of each output. */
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
  const click = usePolled(sequence, ({ click }) => click);
  const gains = usePolled(mixer, ({ outputGains }) => outputGains) ?? [];
  const pairs = gains.flatMap((_, first) =>
    first % 2 === 0 ? [{ first, gains: gains.slice(first, first + 2) }] : [],
  );
  return (
    <section
      aria-label={t("mixer.title")}
      className="-mx-2 mb-4.5 flex h-76 shrink-0 flex-col gap-2 rounded-[14px] bg-panel px-4.5 py-3 compact:-mx-1.5 compact:mb-3 compact:h-62 compact:px-3.5 compact:py-2"
    >
      {entry && !playing && (
        <header className="flex shrink-0 items-baseline gap-3">
          <h2 className="truncate font-semibold text-sm">{folderName(entry.folder)}</h2>
          <p className="truncate text-amber">{t("tracks.notCurrent")}</p>
        </header>
      )}
      <div className="flex min-h-0 flex-1">
        <div className={`${STRIPS} min-w-0 flex-1`}>
          {entry &&
            names.map((name) => {
              const key = `${entry.id}:${name}`;
              const settings = tracks.find((track) => track.name === name)?.settings;
              return settings ? (
                <Track
                  key={key}
                  id={entry.id}
                  name={name}
                  confirmed={settings}
                  waveform={playing?.waveform ?? null}
                  silenced={solo && !settings.solo}
                  songGain={entry.settings.gain}
                />
              ) : (
                <Unrouted key={key} id={entry.id} name={name} />
              );
            })}
        </div>
        <div className={`${STRIPS} max-w-1/2 shrink-0 border-key border-l pl-3.5`}>
          {click && <Click confirmed={click} />}
          {pairs.map(({ first, gains }) => (
            <Master key={`${first}:${gains.length}`} first={first} confirmed={gains} />
          ))}
        </div>
      </div>
    </section>
  );
}

const STRIPS =
  "flex gap-1 overflow-x-auto overflow-y-hidden [scrollbar-color:var(--color-off)_transparent] [scrollbar-width:thin]";

/** Name, output, fader and buttons, one above the other. */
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
  return (
    <div
      className={`grid w-19.5 shrink-0 grid-rows-[18px_24px_minmax(40px,1fr)_17px_24px] justify-items-center gap-1.5 pb-0.5 compact:w-17 ${off ? "[--fill:#5d6373]" : ""}`}
    >
      <span
        className={`w-full truncate text-center font-semibold ${off ? "opacity-50" : ""} ${alert ? "text-alert" : ""}`}
        title={hint}
      >
        {name}
      </span>
      <span>{route}</span>
      <div className="flex min-h-0 gap-1.5">{fader}</div>
      <span className="text-soft text-xs">{volume}</span>
      <span className="flex gap-1.5">{buttons}</span>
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
  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      aria-pressed={on}
      className={`grid size-6 place-items-center rounded-full font-semibold text-[11px] ${on ? `${color} text-ink` : "bg-key hover:bg-key-up"}`}
      onClick={onPress}
    >
      {children}
    </button>
  );
}

/** `level` is from 0 to 1. */
function Meter({ label, level }: { label: string; level: number }) {
  const db = gainToDb(level);
  return (
    // biome-ignore lint/a11y/useSemanticElements: <meter> cannot be animated with a transform
    <span
      role="meter"
      aria-label={label}
      aria-valuemin={MIN_DB}
      aria-valuemax={0}
      aria-valuenow={Math.min(0, Math.round(db))}
      className="h-full w-0.75 overflow-hidden rounded-xs bg-key"
    >
      <span
        className={`block h-full origin-bottom transition-transform duration-75 ${db > -3 ? "bg-amber" : "bg-mint"}`}
        style={{ transform: `scaleY(${Math.min(1, 1 - db / MIN_DB)})` }}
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
  waveform,
  silenced,
  songGain,
}: {
  id: number;
  name: string;
  confirmed: TrackSettings;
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
          className={`w-13.5 text-xs ${exists ? "" : "text-alert"}`}
          label={t("tracks.outputOf", { name })}
          title={exists ? undefined : t("tracks.unavailable")}
          route={output}
          channels={channels}
          onChange={(output) => set({ output })}
        />
      }
      fader={
        <>
          <VolumeFader
            className="upright"
            label={t("tracks.volumeOf", { name })}
            gain={gain}
            maxDb={MAX_DB}
            onChange={(gain) => set({ gain })}
          />
          <TrackMeter name={name} waveform={waveform} gain={sounds ? gain * songGain : 0} />
        </>
      }
      volume={useVolumeText()(gain)}
      buttons={
        <>
          <Toggle
            label={t("tracks.muteOf", { name })}
            on={muted}
            color="bg-alert"
            onPress={() => set({ muted: !muted })}
          >
            M
          </Toggle>
          <Toggle
            label={t("tracks.soloOf", { name })}
            on={solo}
            color="bg-[#6b95d4]"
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
}: {
  name: string;
  waveform: SongWaveform | null;
  gain: number;
}) {
  const { t } = useI18n();
  const level = usePolled(live, ({ transport: { state, positionFrames, sampleRate } }) =>
    waveform && state === "playing" && sampleRate && gain > 0
      ? levelAt(waveform, name, positionFrames / sampleRate) * gain
      : 0,
  );
  return <Meter label={t("mixer.levelOf", { name })} level={level ?? 0} />;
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
          className="w-13.5 text-alert text-xs"
          label={t("tracks.outputOf", { name })}
          route={null}
          channels={channels}
          onChange={choose}
        />
      }
    />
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
          className={`w-13.5 text-xs ${problem ? "text-alert" : ""}`}
          label={t("tracks.outputOf", { name })}
          title={problem}
          route={output}
          channels={channels}
          onChange={(output) => set({ output })}
        />
      }
      fader={
        <VolumeFader
          className="upright"
          label={t("tracks.volumeOf", { name })}
          gain={gain}
          maxDb={MAX_DB}
          onChange={(gain) => set({ gain })}
        />
      }
      volume={useVolumeText()(gain)}
      buttons={
        <Toggle
          label={t("tracks.muteOf", { name })}
          on={muted}
          color="bg-alert"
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
    return (
      <Strip
        key={numbers}
        name={
          linked
            ? t("route.pair", { left: output + 1, right: output + 2 })
            : t("route.mono", { output: output + 1 })
        }
        hint={clipped > 0 ? t("outputs.clipped", { count: clipped }) : t("outputs.title")}
        alert={clipped > 0}
        route={isTone && <span className="text-soft text-xs">{t("outputs.lifeTone")}</span>}
        fader={
          <>
            {!isTone && (
              <VolumeFader
                className="upright"
                label={t("outputs.volumeOf", { output: numbers })}
                gain={gain}
                maxDb={0}
                onChange={(gain) =>
                  set(gains.map((other, side) => (linked || side === index ? gain : other)))
                }
              />
            )}
            <span className="flex gap-0.5">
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
              color="bg-soft"
              onPress={toggle}
            >
              <Icon name="link" size={12} />
            </Toggle>
          )
        }
      />
    );
  });
}

function OutputMeter({ output }: { output: number }) {
  const { t } = useI18n();
  const level = usePolled(live, ({ levels }) => levels[output] ?? 0);
  return <Meter label={t("outputs.levelOf", { output: output + 1 })} level={level ?? 0} />;
}
