import { useEffect, useEffectEvent, useRef, useState } from "react";
import { type AtEnd, type EntryStatus, engine, type TempoMap } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { useDraft } from "../polling.ts";
import { live, mixer, sequence, useRunning } from "../status.ts";
import {
  Button,
  NumberInput,
  pressProps,
  Row,
  Select,
  useActions,
  useVolumeText,
  VolumeFader,
} from "../ui.tsx";
import {
  addTap,
  folderName,
  formatBytes,
  gapOf,
  MAX_DB,
  rounded,
  soundsWhileHeld,
  tappedBpm,
} from "../units.ts";
import { Dialog } from "./Dialog.tsx";
import { useReasons } from "./reasons.ts";
import { useHoldSound } from "./rescue.ts";

const UNITS = [1, 2, 4, 8, 16];
const KINDS = ["stop", "continue", "continueAfter", "overlap"] as const;
const DEFAULT_GAP = 5;

const toNumber = (text: string) => (text.trim() ? Number(text) : Number.NaN);

/** Settings of a song, which take effect at once. Needs a `key` with the song. */
export function SongDialog({
  entries,
  id,
  isCurrent,
  onTimeline,
  onUpdateTracks,
  onRemove,
  onClose,
}: {
  entries: EntryStatus[];
  id: number;
  /** The one in the engine. */
  isCurrent: boolean;
  onTimeline: () => void;
  onUpdateTracks: (entry: EntryStatus) => void;
  onRemove: () => void;
  onClose: () => void;
}) {
  const { t, number } = useI18n();
  const reasonsOf = useReasons();
  const running = useRunning();
  const index = entries.findIndex((entry) => entry.id === id);
  const entry = entries[index];
  if (!entry) {
    return null;
  }
  const { memory } = entry;
  const playing = running && isCurrent;
  return (
    <Dialog
      title={folderName(entry.folder)}
      hint={entry.folder}
      onClose={onClose}
      footer={
        <>
          {playing ? (
            <p className="min-w-0 flex-1 text-soft">{t("setup.inUse")}</p>
          ) : (
            <>
              <Button onClick={onRemove}>{t("setup.remove")}</Button>
              <Button onClick={() => onUpdateTracks(entry)}>{t("songs.update")}</Button>
            </>
          )}
          <Button look="main" className="ml-auto" onClick={onClose}>
            {t("setup.done")}
          </Button>
        </>
      }
    >
      {reasonsOf(entries, index).map((reason) => (
        <p key={reason} className="whitespace-pre-line text-alert">
          {reason}
        </p>
      ))}
      <div className="grid grid-cols-[124px_minmax(0,1fr)] items-center gap-x-3.5 gap-y-3">
        <Tempo entry={entry} isCurrent={isCurrent} />
        <Row label={t("editor.title")}>
          <Button onClick={onTimeline}>{t("editor.open")}</Button>
          <span className="text-soft">{t("editor.summary", countsOf(entry.settings))}</span>
        </Row>
        <End entry={entry} />
        <Volume entry={entry} />
        <ShowClick entry={entry} />
        <WhileHeld entry={entry} />
        {memory && (
          <Row label={t("setup.memory")}>
            <span className="text-soft">{formatBytes(memory.bytes, number)}</span>
          </Row>
        )}
      </div>
    </Dialog>
  );
}

function countsOf({ markers, actions }: EntryStatus["settings"]) {
  const stops = actions.filter((action) => "stop" in action).length;
  return { markers: markers.length, stops, repeats: actions.length - stops };
}

/** Sent when a field is left and, whatever was typed last, when the dialog closes. */
function Tempo({ entry, isCurrent }: { entry: EntryStatus; isCurrent: boolean }) {
  const { t } = useI18n();
  const { run } = useActions();
  const locked = useRunning() && isCurrent;
  const { tempo, sampleRate } = entry.settings;
  const [start, ...rest] = tempo?.changes ?? [];
  const [bpm, setBpm] = useState(start ? String(start.bpm) : "");
  const [beats, setBeats] = useState(String(start?.beats ?? 4));
  const [unit, setUnit] = useState(start?.unit ?? 4);
  const [firstBeat, setFirstBeat] = useState(
    String(tempo ? Number((tempo.firstBeat / sampleRate).toFixed(3)) : 0),
  );
  const [taps, setTaps] = useState<number[]>([]);
  const changed = useRef(false);

  const [typed, count, seconds] = [toNumber(bpm), toNumber(beats), toNumber(firstBeat)];
  const wrong = {
    bpm: bpm !== "" && !(typed >= 20 && typed <= 400),
    beats: !(Number.isInteger(count) && count >= 1 && count <= 32),
    firstBeat: !(seconds >= 0),
  };

  const send = async (unit: number) => {
    if (!changed.current || !bpm || wrong.bpm || wrong.beats || wrong.firstBeat) {
      return;
    }
    changed.current = false;
    // The other changes of the song stay where they are.
    const first = { bar: 0, beat: 0, gradual: false, ...start, bpm: typed, beats: count, unit };
    const map: TempoMap = {
      firstBeat: Math.round(seconds * sampleRate),
      changes: [first, ...rest],
    };
    await run(() => engine.setSongTempo(entry.id, map));
    await Promise.all([sequence, live, mixer].map((polled) => polled.refresh()));
  };
  const sendLast = useEffectEvent(() => void send(unit));
  useEffect(() => () => sendLast(), []);

  const type = (set: (text: string) => void) => (text: string) => {
    changed.current = true;
    set(text);
  };
  const field = (bad: boolean) => (bad ? "text-alert" : "");
  const tap = () => {
    const next = addTap(taps, performance.now());
    setTaps(next);
    const tapped = tappedBpm(next, unit);
    if (tapped !== null) {
      type(setBpm)(String(tapped));
    }
  };

  return (
    <>
      <Row label={t("setup.tempo")}>
        <NumberInput
          aria-label="BPM"
          disabled={locked}
          className={field(wrong.bpm)}
          value={bpm}
          onChange={({ target }) => type(setBpm)(target.value)}
          onBlur={() => send(unit)}
        />
        BPM
        <Button title={t("tempo.tapHint")} {...pressProps(tap, locked)}>
          {t("tempo.tap")}
        </Button>
        {locked && <p className="basis-full text-soft">{t("setup.locked")}</p>}
        {rest.length > 0 && <p className="basis-full text-soft">{t("setup.tempoChanges")}</p>}
      </Row>
      <Row label={t("setup.signature")}>
        <NumberInput
          aria-label={t("tempo.beats")}
          disabled={locked}
          className={`w-12 ${field(wrong.beats)}`}
          value={beats}
          onChange={({ target }) => type(setBeats)(target.value)}
          onBlur={() => send(unit)}
        />
        /
        <Select
          aria-label={t("tempo.unit")}
          disabled={locked}
          value={unit}
          onChange={({ target }) => {
            const chosen = Number(target.value);
            changed.current = true;
            setUnit(chosen);
            void send(chosen);
          }}
        >
          {UNITS.map((unit) => (
            <option key={unit}>{unit}</option>
          ))}
        </Select>
      </Row>
      <Row label={t("setup.firstBeat")}>
        <NumberInput
          aria-label={t("setup.firstBeat")}
          disabled={locked}
          className={field(wrong.firstBeat)}
          value={firstBeat}
          onChange={({ target }) => type(setFirstBeat)(target.value)}
          onBlur={() => send(unit)}
        />
        {t("setup.seconds")}
      </Row>
    </>
  );
}

/** What happens when the song ends, even while it plays. */
function End({ entry }: { entry: EntryStatus }) {
  const { t } = useI18n();
  const { run } = useActions();
  const { atEnd, sampleRate } = entry.settings;
  const kind = typeof atEnd === "string" ? atEnd : "overlap" in atEnd ? "overlap" : "continueAfter";
  const saved = rounded(Math.abs(gapOf(entry.settings)), 2);
  const [gap, setGap] = useState(String(saved || DEFAULT_GAP));

  const send = (atEnd: AtEnd) =>
    run(async () => {
      await engine.setSongEnd(entry.id, atEnd);
      await sequence.refresh();
    });
  /** The next song cannot start before this one. */
  const fits = (kind: "continueAfter" | "overlap", seconds: number) =>
    seconds > 0 && (kind !== "overlap" || entry.seconds === null || seconds < entry.seconds);
  const time = (kind: "continueAfter" | "overlap", text: string) => {
    setGap(text);
    const seconds = toNumber(text);
    if (fits(kind, seconds)) {
      const frames = Math.round(seconds * sampleRate);
      void send(kind === "overlap" ? { overlap: frames } : { continueAfter: frames });
    }
  };

  return (
    <Row label={t("end.title")}>
      <Select
        aria-label={t("end.title")}
        value={kind}
        onChange={({ target }) => {
          const chosen = KINDS.find((kind) => kind === target.value);
          if (chosen === "continueAfter" || chosen === "overlap") {
            const short = entry.seconds !== null && entry.seconds <= DEFAULT_GAP;
            time(chosen, String(chosen === "overlap" && short ? 1 : DEFAULT_GAP));
          } else if (chosen) {
            void send(chosen);
          }
        }}
      >
        {KINDS.map((kind) => (
          <option key={kind} value={kind}>
            {t(`end.${kind}`)}
          </option>
        ))}
      </Select>
      {(kind === "continueAfter" || kind === "overlap") && (
        <>
          <NumberInput
            aria-label={t(kind === "overlap" ? "end.overlapSeconds" : "end.seconds")}
            className={fits(kind, toNumber(gap)) ? "" : "text-alert"}
            value={gap}
            // Hundredths of a second, as when it is dragged with Ctrl.
            onChange={({ target }) => time(kind, target.value.replace(/(\.\d\d)\d+$/, "$1"))}
          />
          {t("setup.seconds")}
        </>
      )}
    </Row>
  );
}

function Volume({ entry: { id, settings } }: { entry: EntryStatus }) {
  const { t } = useI18n();
  const { run } = useActions();
  const [gain, change] = useDraft(
    settings.gain,
    (gain) => engine.setSongGain(id, gain),
    sequence.refresh,
  );
  const text = useVolumeText()(gain);
  return (
    <Row label={t("tracks.song")}>
      <span className="flex flex-1 items-center" title={t("tracks.songHint")}>
        <VolumeFader
          label={t("tracks.song")}
          className="flex-1"
          gain={gain}
          maxDb={MAX_DB}
          onChange={(gain) => run(() => change(gain))}
        />
        <span className="w-16 text-right">{text}</span>
      </span>
    </Row>
  );
}

function ShowClick({ entry: { id, settings } }: { entry: EntryStatus }) {
  const { t } = useI18n();
  const { run } = useActions();
  const toggle = () =>
    run(async () => {
      await engine.setWithoutClick(id, !settings.withoutClick);
      await sequence.refresh();
    });
  return (
    <Row label={t("click.show")}>
      <label className="flex items-center gap-2" title={t("tempo.withoutClickHint")}>
        <input
          type="checkbox"
          className="size-4 accent-amber"
          checked={!settings.withoutClick}
          onChange={toggle}
        />
        {t("setup.click")}
      </label>
    </Row>
  );
}

/** Which tracks go on while holding. Only asked from those who hold in silence. */
function WhileHeld({ entry: { id, settings } }: { entry: EntryStatus }) {
  const { t } = useI18n();
  const { run } = useActions();
  const [holdSound] = useHoldSound();
  if (holdSound === "sound" || settings.tracks.length === 0) {
    return null;
  }
  return (
    <Row label={t("hold.keep")}>
      {settings.tracks.map((track) => {
        const sounds = soundsWhileHeld(track);
        const toggle = () =>
          run(async () => {
            await engine.setWhileHeld(id, track.name, !sounds);
            await sequence.refresh();
          });
        return (
          <label key={track.name} className="flex min-w-0 items-center gap-2" title={track.name}>
            <input
              type="checkbox"
              className="size-4 shrink-0 accent-amber"
              checked={sounds}
              onChange={toggle}
            />
            <span className="truncate">{track.name.replace(/\.[^.]+$/, "")}</span>
          </label>
        );
      })}
    </Row>
  );
}
