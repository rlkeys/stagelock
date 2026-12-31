import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { type EntryStatus, engine } from "../engine.ts";
import { useFirstSong } from "../firstSong.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { usePreference } from "../preferences.ts";
import { live, mixer, output, sequence, show, useTransport } from "../status.ts";
import { useActions } from "../ui.tsx";
import { showName } from "../units.ts";
import { Alerts, UrgentAlerts } from "./Alerts.tsx";
import { useBrightness } from "./brightness.ts";
import { Controls } from "./Controls.tsx";
import { CoveredAlerts } from "./Dialog.tsx";
import { InterfaceDialog } from "./InterfaceDialog.tsx";
import { Icon } from "./icons.tsx";
import { MeasurementsDialog } from "./MeasurementsDialog.tsx";
import { Menu } from "./Menu.tsx";
import { Mixer } from "./Mixer.tsx";
import { NowPlaying, SongLine } from "./NowPlaying.tsx";
import { type Draft, OutputsDialog } from "./OutputsDialog.tsx";
import { useRescue } from "./rescue.ts";
import { Setlist } from "./Setlist.tsx";
import { SongDialog } from "./SongDialog.tsx";
import { Timeline } from "./Timeline.tsx";
import { useSetlist } from "./useSetlist.ts";
import { useWaveform } from "./waveform.ts";

type Open =
  | { kind: "menu" | "interface" | "measurements" }
  | { kind: "song"; id: number }
  | { kind: "outputs"; draft: Draft };

/** Room for the mixer without squeezing the timeline. */
const TALL = window.matchMedia("(height >= 700px)");
const watchHeight = (listener: () => void) => {
  TALL.addEventListener("change", listener);
  return () => TALL.removeEventListener("change", listener);
};

/** The screen for preparing and running the show. */
export function Stage() {
  const { t } = useI18n();
  const { run } = useActions();
  const all = usePolled(sequence, ({ entries }) => entries);
  const entries = (all ?? []).filter(({ draft }) => !draft);
  const last = usePolled(sequence, ({ current }) => current);
  const song = useTransport("song");
  // The sequence remembers the song even after the engine has let go of it.
  const index = song === null ? -1 : entries.findIndex(({ id }) => id === last);
  const entry = entries[index];
  const waveform = useWaveform(entry);
  const path = usePolled(show, ({ path }) => path);
  const unsaved = usePolled(show, ({ unsaved }) => unsaved);
  const rescue = useRescue();
  const setlist = useSetlist(entries);
  const { cueFirst, cueIfEmpty } = useFirstSong();
  const [brightness, setBrightness] = useBrightness();
  const [open, setOpen] = useState<Open | null>(null);
  /** Until the outputs can be chosen: a second folder would take their place. */
  const [picking, setPicking] = useState(false);

  const [mixerChoice, setMixerChoice] = usePreference("mixer", ["auto", "open", "closed"]);
  const tall = useSyncExternalStore(watchHeight, () => TALL.matches);
  const mixing = mixerChoice === "auto" ? tall : mixerChoice === "open";
  const [only, another] = setlist.selected;
  const mixed = (another === undefined && entries.find(({ id }) => id === only)) || entry;

  /** Its outputs must be confirmed or given up first. */
  const choosing = open?.kind === "outputs" || picking;

  // The first time the app opens, there is no interface to go back to.
  const [asked, setAsked] = usePreference("interface", ["ask", "asked"]);
  useEffect(() => {
    if (asked === "ask") {
      engine.savedOutput().then(
        (saved) => !saved && setOpen({ kind: "interface" }),
        // The warnings already tell that the engine does not answer.
        () => {},
      );
    }
  }, [asked]);

  // Nor when the one of the last session does not open. Only at the start: later on, the dialog
  // would cover the song in the middle of the show.
  const outputState = usePolled(output, ({ state }) => state);
  const outputFailed = usePolled(output, ({ lastError }) => lastError !== null);
  const starting = useRef(true);
  useEffect(() => {
    if (open || outputState === "open") {
      starting.current = false;
    } else if (starting.current && outputState === "closed" && outputFailed) {
      setOpen({ kind: "interface" });
    }
  }, [open, outputState, outputFailed]);

  useEffect(() => {
    // A mouse click must not leave the focus on a button, where Enter would press it again, nor
    // on a field, where the shortcuts do not work.
    const keepFocus = (event: MouseEvent) => {
      if (event.target instanceof Element && event.target.closest("button")) {
        event.preventDefault();
        if (document.activeElement instanceof HTMLElement) {
          document.activeElement.blur();
        }
      }
    };
    window.addEventListener("mousedown", keepFocus);
    return () => window.removeEventListener("mousedown", keepFocus);
  }, []);

  function close() {
    if (open?.kind === "outputs") {
      const { id, isNew } = open.draft;
      if (isNew) {
        void run(async () => {
          await engine.removeSong(id);
          await sequence.refresh();
        });
      }
    }
    if (open?.kind === "interface") {
      setAsked("asked");
    }
    setOpen(null);
  }

  const chooseInterface = () => setOpen({ kind: "interface" });
  const sampleRate = useTransport("sampleRate");

  async function add() {
    if (!sampleRate) {
      // Without it, there are no outputs to choose from.
      chooseInterface();
      return;
    }
    setOpen(null);
    setPicking(true);
    await run(async () => {
      const folder = await engine.pickFolder();
      if (folder) {
        const names = await engine.listTracks(folder);
        const id = await engine.draftSong(entries.length, folder, { sampleRate });
        const previous = entries.at(-1)?.settings ?? null;
        await sequence.refresh();
        const draft = { id, folder, names, isNew: true, sampleRate, previous };
        setOpen({ kind: "outputs", draft });
      }
    });
    setPicking(false);
  }

  const updateTracks = ({ id, folder, settings: { sampleRate } }: EntryStatus) =>
    run(async () => {
      const names = await engine.listTracks(folder);
      const draft = { id, folder, names, isNew: false, sampleRate, previous: null };
      setOpen({ kind: "outputs", draft });
    });

  const accept = async ({ id, isNew }: Draft) => {
    if (isNew) {
      cueIfEmpty(id);
      setlist.select([id]);
    }
    await Promise.all([live, mixer].map((polled) => polled.refresh()));
    // What is left is there: the tempo, the end and the volume.
    setOpen(isNew ? { kind: "song", id } : null);
  };

  const covered = (
    <UrgentAlerts
      // The menu has its own button, and the outputs being chosen would be lost.
      onInterface={open?.kind === "outputs" || open?.kind === "menu" ? undefined : chooseInterface}
      hasOutput={open?.kind !== "interface"}
    />
  );
  return (
    <CoveredAlerts value={covered}>
      <div className="grid h-screen select-none grid-cols-[310px_minmax(0,1fr)] overflow-hidden bg-desk text-[13px] text-text tabular-nums leading-[1.35] compact:grid-cols-[236px_minmax(0,1fr)]">
        <section aria-label={t("songs.title")} className="flex min-h-0 flex-col bg-ink">
          <header className="flex h-13.5 shrink-0 items-center gap-2 pr-3 pl-4.5">
            <h1 className="min-w-0 truncate font-semibold text-sm" title={path ?? undefined}>
              {path ? showName(path) : t("show.untitled")}
            </h1>
            {unsaved && (
              <span
                role="img"
                className="size-1.5 shrink-0 rounded-full bg-soft"
                aria-label={t("stage.unsaved")}
                title={t("stage.unsaved")}
              />
            )}
            <span className="ml-auto flex shrink-0 items-center gap-1">
              <button
                type="button"
                className={HEADER_BUTTON}
                title={t(sampleRate ? "songs.addHint" : "songs.needsOutput")}
                aria-label={t("songs.add")}
                disabled={choosing}
                onClick={add}
              >
                <Icon name="add" />
              </button>
              <button
                type="button"
                className={HEADER_BUTTON}
                title={t("menu.title")}
                aria-label={t("menu.title")}
                aria-expanded={open?.kind === "menu"}
                disabled={choosing}
                onClick={() => setOpen({ kind: "menu" })}
              >
                <Icon name="menu" size={16} />
              </button>
            </span>
          </header>
          {all && entries.length === 0 && <p className="px-4.5 text-soft">{t("stage.empty")}</p>}
          <Setlist
            setlist={setlist}
            current={entry?.id ?? null}
            onSetup={choosing ? null : (id) => setOpen({ kind: "song", id })}
          />
        </section>
        <main className="relative flex min-h-0 min-w-0 flex-col px-6 pt-4.5 pb-5 compact:px-4 compact:pt-3 compact:pb-3.5">
          <NowPlaying entry={entry} next={entries[index + 1]} rescue={rescue} />
          <div className="mt-3 max-h-2/5 shrink-0 overflow-y-auto has-[>ul:empty]:hidden">
            <Alerts entries={entries} onInterface={chooseInterface} />
          </div>
          <SongLine entry={entry} rescue={rescue} />
          {entry ? (
            <Timeline entry={entry} waveform={waveform} rescue={rescue} />
          ) : (
            <div className="flex-1" />
          )}
          {mixing && <Mixer entry={mixed} playing={mixed === entry ? { waveform } : null} />}
          <Controls
            rescue={rescue}
            mixing={mixing}
            onMixer={() => setMixerChoice(mixing ? "closed" : "open")}
            onEscape={close}
          />
          <div className="absolute inset-x-0 top-0 bottom-23 empty:hidden compact:bottom-17">
            {open?.kind === "song" && (
              <SongDialog
                key={open.id}
                entries={entries}
                id={open.id}
                isCurrent={open.id === last}
                onUpdateTracks={updateTracks}
                onRemove={() => {
                  close();
                  void setlist.remove(open.id);
                }}
                onClose={close}
              />
            )}
            {open?.kind === "outputs" && (
              <OutputsDialog
                key={open.draft.id}
                draft={open.draft}
                entry={all?.find(({ id }) => id === open.draft.id)}
                onAccepted={() => accept(open.draft)}
                onCancel={close}
              />
            )}
            {open?.kind === "interface" && <InterfaceDialog onClose={close} />}
            {open?.kind === "measurements" && (
              <MeasurementsDialog rescue={rescue} onClose={close} />
            )}
          </div>
        </main>
        {open?.kind === "menu" && (
          <Menu
            entries={entries}
            rescue={rescue}
            brightness={brightness}
            onBrightness={setBrightness}
            onInterface={chooseInterface}
            onMeasurements={() => setOpen({ kind: "measurements" })}
            onChanged={() => {
              setlist.forget();
              void run(cueFirst);
            }}
            onClose={close}
          />
        )}
      </div>
    </CoveredAlerts>
  );
}

const HEADER_BUTTON =
  "grid size-6.5 place-items-center rounded-full enabled:hover:bg-key-up disabled:text-off";
