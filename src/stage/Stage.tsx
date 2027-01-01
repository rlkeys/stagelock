import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { type EntryStatus, engine } from "../engine.ts";
import { useFirstSong } from "../firstSong.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { usePreference } from "../preferences.ts";
import { live, mixer, output, sequence, useRunning, useTransport } from "../status.ts";
import { useActions } from "../ui.tsx";
import { Alerts, UrgentAlerts } from "./Alerts.tsx";
import { useBrightness } from "./brightness.ts";
import { Controls } from "./Controls.tsx";
import { CoveredAlerts } from "./Dialog.tsx";
import { ItemDialog, useInPlace } from "./InPlace.tsx";
import { InterfaceDialog } from "./InterfaceDialog.tsx";
import { Icon } from "./icons.tsx";
import { MeasurementsDialog } from "./MeasurementsDialog.tsx";
import { Mixer } from "./Mixer.tsx";
import { NowPlaying, SongLine } from "./NowPlaying.tsx";
import { OpeningCover } from "./OpeningCover.tsx";
import { type Draft, OutputsDialog } from "./OutputsDialog.tsx";
import { PedalDialog } from "./PedalDialog.tsx";
import { usePedal } from "./pedal.ts";
import type { Item } from "./plan.ts";
import { useRescue } from "./rescue.ts";
import { Setlist } from "./Setlist.tsx";
import { SettingsPanel } from "./SettingsPanel.tsx";
import { ShowHeader, type ShowPanel } from "./ShowHeader.tsx";
import { SongDialog } from "./SongDialog.tsx";
import { Timeline } from "./Timeline.tsx";
import { TimelineEditor } from "./TimelineEditor.tsx";
import { TitleBar } from "./TitleBar.tsx";
import { TonePanel } from "./TonePanel.tsx";
import { useSetlist } from "./useSetlist.ts";
import { useWaveform } from "./waveform.ts";

type Open =
  | { kind: "tone" | "settings" | "interface" | "measurements" | "pedal" }
  | { kind: "show"; panel: ShowPanel }
  | { kind: "song" | "timeline"; id: number }
  | { kind: "item"; item: Item }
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
  const rescue = useRescue(entry);
  const pedal = usePedal();
  const setlist = useSetlist(entries, entry?.id ?? null);
  // When the next song starts by itself, the callback is the first to know.
  useEffect(() => {
    if (song !== null) {
      void sequence.refresh();
      void mixer.refresh();
    }
  }, [song]);
  const { cueFirst, cueIfEmpty } = useFirstSong();
  const [brightness, setBrightness] = useBrightness();
  const [open, setOpen] = useState<Open | null>(null);
  const running = useRunning();
  const changing = open?.kind === "interface";
  const opening = usePolled(output, ({ state }) => state === "opening") === true && !running;
  useEffect(() => {
    // Play was pressed at the same moment: the controls must never be off while a song plays.
    if (running && changing) {
      setOpen(null);
    }
  }, [running, changing]);
  /** Until the outputs can be chosen: a second folder would take their place. */
  const [picking, setPicking] = useState(false);

  const [mixerChoice, setMixerChoice] = usePreference("mixer", ["auto", "open", "closed"]);
  const tall = useSyncExternalStore(watchHeight, () => TALL.matches);
  const mixing = mixerChoice === "auto" ? tall : mixerChoice === "open";
  const [only, another] = setlist.selected;
  const mixed = (another === undefined && entries.find(({ id }) => id === only)) || entry;

  const inPlace = useInPlace({
    entry,
    enabled: open === null && !picking && !opening,
    onItem: (item) => setOpen({ kind: "item", item }),
  });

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
    // on a field, where the shortcuts do not work. The field is only left on release: what it
    // sends may change the size of a dialog, and the button would move away before the click.
    const keepFocus = (event: MouseEvent) => {
      if (event.target instanceof Element && event.target.closest("button")) {
        event.preventDefault();
        const focused = document.activeElement;
        if (focused instanceof HTMLElement) {
          window.addEventListener("mouseup", () => focused.blur(), { capture: true, once: true });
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

  const chooseInterface = () => {
    if (!running) {
      setOpen({ kind: "interface" });
    }
  };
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
    if (!isNew && last !== null && live.get()?.transport.song === null) {
      // It was on the stage, and left it to be loaded again.
      setlist.cue(last);
    }
    // What is left is there: the tempo, the end and the volume.
    setOpen(isNew ? { kind: "song", id } : null);
  };

  /** Around the picture of the button. */
  const [beforeAdd, afterAdd] = t("stage.emptyHint").split("+");
  const covered = (
    <UrgentAlerts
      // The outputs being chosen would be lost.
      onInterface={open?.kind === "outputs" ? undefined : chooseInterface}
      hasOutput={open?.kind !== "interface"}
    />
  );
  return (
    <CoveredAlerts value={covered}>
      <div className="flex h-screen [--side:310px] compact:[--side:236px] select-none flex-col overflow-hidden bg-desk text-[13px] text-text tabular-nums leading-[1.35]">
        <TitleBar
          panel={open?.kind === "tone" || open?.kind === "settings" ? open.kind : null}
          disabled={choosing || opening}
          onInterface={chooseInterface}
          onPanel={(kind) => setOpen(open?.kind === kind ? null : { kind })}
        />
        <div className="grid min-h-0 flex-1 grid-cols-[var(--side)_minmax(0,1fr)]">
          <div className="flex min-h-0 flex-col bg-ink">
            <ShowHeader
              entries={entries}
              panel={open?.kind === "show" ? open.panel : null}
              disabled={choosing || changing || opening}
              onPanel={(panel) => setOpen(panel && { kind: "show", panel })}
              onChanged={() => {
                setlist.forget();
                void run(cueFirst);
              }}
            />
            <section aria-labelledby="songs" className="flex min-h-0 flex-1 flex-col">
              <header className="mb-1.5 flex h-8 shrink-0 items-center justify-between bg-bar pr-3 pl-4.5">
                <h2 id="songs" className="font-semibold">
                  {t("songs.title")}
                  {entries.length > 0 && (
                    <span className="ml-2 font-normal text-soft">{entries.length}</span>
                  )}
                </h2>
                <button
                  type="button"
                  className="grid size-7 place-items-center rounded-control enabled:hover:bg-key-up disabled:text-off"
                  title={`${t("songs.add")}\n${t(sampleRate ? "songs.addHint" : "songs.needsOutput")}`}
                  aria-label={t("songs.add")}
                  disabled={choosing}
                  onClick={add}
                >
                  <Icon name="add" />
                </button>
              </header>
              {all && entries.length === 0 && (
                <div className="flex flex-col gap-1.5 px-4.5 pt-1.5">
                  <p>{t("stage.empty")}</p>
                  <p className="text-soft">
                    {beforeAdd}
                    <span className="mx-1 inline-grid size-5.5 place-items-center rounded-control bg-key align-middle text-text">
                      <Icon name="add" size={14} />
                    </span>
                    {afterAdd}
                  </p>
                </div>
              )}
              <Setlist
                setlist={setlist}
                locked={changing || opening}
                current={entry?.id ?? null}
                onSetup={choosing ? null : (id) => setOpen({ kind: "song", id })}
              />
            </section>
          </div>
          <main className="relative flex min-h-0 min-w-0 flex-col">
            <NowPlaying entry={entry} next={entries[index + 1]} rescue={rescue} />
            <div className="flex min-h-0 flex-1 flex-col px-6 compact:px-4">
              <div className="mt-2 max-h-2/5 shrink-0 overflow-y-auto has-[>ul:empty]:hidden">
                <Alerts entries={entries} onInterface={chooseInterface} />
              </div>
              <SongLine
                entry={entry}
                rescue={rescue}
                onItem={inPlace.openItem}
                onEdit={
                  entry && open === null && !picking
                    ? () => setOpen({ kind: "timeline", id: entry.id })
                    : null
                }
              />
              {entry && (
                <Timeline entry={entry} waveform={waveform} rescue={rescue} inPlace={inPlace} />
              )}
            </div>
            {mixing && <Mixer entry={mixed} playing={mixed === entry ? { waveform } : null} />}
            <Controls
              entry={entry}
              rescue={rescue}
              pedal={pedal}
              locked={(changing && !running) || opening}
              covered={opening}
              mixing={mixing}
              onMixer={() => setMixerChoice(mixing ? "closed" : "open")}
              onEscape={close}
            />
          </main>
        </div>
        {(open?.kind === "song" ||
          open?.kind === "timeline" ||
          open?.kind === "item" ||
          open?.kind === "outputs" ||
          open?.kind === "interface" ||
          open?.kind === "measurements" ||
          open?.kind === "pedal") && (
          // Fades in, since a double click has just changed the song behind it. Here, and not in
          // each dialog, so that going from one to another does not blink. `will-change` stays after
          // it: the text would be drawn in another way at the end, which looks like a tremble.
          <div className="fixed inset-x-0 top-8.5 bottom-16 z-10 compact:bottom-13 will-change-[opacity] starting:opacity-0 transition-opacity duration-150 ease-out motion-reduce:transition-none">
            <div className="absolute top-full left-0 h-16 w-(--side) bg-ink/75" />
            {open?.kind === "song" && (
              <SongDialog
                key={open.id}
                entries={entries}
                id={open.id}
                isCurrent={open.id === last}
                onTimeline={() => setOpen({ kind: "timeline", id: open.id })}
                onUpdateTracks={updateTracks}
                onRemove={() => {
                  close();
                  void setlist.remove(open.id);
                }}
                onClose={close}
              />
            )}
            {open?.kind === "timeline" && (
              <TimelineEditor
                key={open.id}
                entry={entries.find(({ id }) => id === open.id)}
                isCurrent={open.id === entry?.id}
                onSettings={() => setOpen({ kind: "song", id: open.id })}
                onClose={close}
              />
            )}
            {open?.kind === "item" && (
              <ItemDialog item={open.item} inPlace={inPlace} onClose={close} />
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
            {open?.kind === "pedal" && <PedalDialog pedal={pedal} onClose={close} />}
          </div>
        )}
        {inPlace.menu}
        {open?.kind === "tone" && <TonePanel onClose={close} />}
        {open?.kind === "settings" && (
          <SettingsPanel
            rescue={rescue}
            brightness={brightness}
            onBrightness={setBrightness}
            onPedal={() => setOpen({ kind: "pedal" })}
            onMeasurements={() => setOpen({ kind: "measurements" })}
            onClose={close}
          />
        )}
        {opening && <OpeningCover />}
      </div>
    </CoveredAlerts>
  );
}
