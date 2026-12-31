import { useCallback, useEffect, useState } from "react";
import { CheckPanel } from "./bench/CheckPanel.tsx";
import { ClickPanel } from "./bench/ClickPanel.tsx";
import { InterfacePanel } from "./bench/InterfacePanel.tsx";
import { LifeTonePanel } from "./bench/LifeTonePanel.tsx";
import { MetersPanel } from "./bench/MetersPanel.tsx";
import type { Draft } from "./bench/OutputsForm.tsx";
import { OutputsPanel } from "./bench/OutputsPanel.tsx";
import { RescuePanel } from "./bench/RescuePanel.tsx";
import { ShowPanel } from "./bench/ShowPanel.tsx";
import { SongsPanel } from "./bench/SongsPanel.tsx";
import { TracksPanel } from "./bench/TracksPanel.tsx";
import { TransportPanel } from "./bench/TransportPanel.tsx";
import { type EngineInfo, engine } from "./engine.ts";
import { useI18n } from "./i18n/I18nProvider.tsx";
import { isLocale, LOCALES } from "./i18n/translate.ts";
import { usePolled } from "./polling.ts";
import { live, mixer, sequence, useTransport } from "./status.ts";
import { ActionsProvider, Button, Select, useActions } from "./ui.tsx";

const FREEZE_MS = 10_000;

export function App() {
  return (
    <ActionsProvider>
      <main className="flex min-h-screen flex-col gap-4 bg-black p-4 pb-28 text-white">
        <Header />
        <Bench />
      </main>
    </ActionsProvider>
  );
}

function Bench() {
  const [chosen, setChosen] = useState<number | null>(null);
  const { run } = useActions();
  const [draft, setDraft] = useState<Draft | null>(null);
  /** Placed in the empty engine as soon as it loads. */
  const [first, setFirst] = useState<number | null>(null);
  const all = usePolled(sequence, ({ entries }) => entries) ?? [];
  const entries = all.filter(({ draft }) => !draft);
  const last = usePolled(sequence, ({ current }) => current);
  const song = useTransport("song");
  // The sequence remembers the song even after the engine has let go of it.
  const current = song === null ? null : last;
  const entry =
    entries.find(({ id }) => id === chosen) ??
    entries.find(({ id }) => id === current) ??
    entries[0];
  const firstIsReady = all.some(({ id, state }) => id === first && state === "ready");

  const state = useTransport("state");

  /** The first song of the show, ready to play like one just added. */
  const cueFirst = useCallback(async () => {
    // Otherwise the song that has just left the engine would seem to be there.
    await live.refresh();
    const { entries } = await engine.sequenceStatus();
    setFirst(entries.find(({ draft }) => !draft)?.id ?? null);
  }, []);

  useEffect(() => {
    // The show of the last session, or the one that was already there before reloading the screen.
    void run(async () => {
      const { entries } = await engine.sequenceStatus();
      // The panel where its outputs were being chosen is gone. The song may be gone too.
      await Promise.allSettled(
        entries.filter(({ draft }) => draft).map(({ id }) => engine.removeSong(id)),
      );
      await cueFirst();
    });
  }, [run, cueFirst]);

  useEffect(() => {
    // Until the state is known, a song may be playing.
    if (first === null || state === null || (song === null && !firstIsReady)) {
      return;
    }
    setFirst(null);
    // Another song may have been placed there in the meantime.
    if (song === null) {
      void run(async () => {
        await engine.goToSong(first);
        await Promise.all([sequence, live, mixer].map((polled) => polled.refresh()));
      });
    }
  }, [first, firstIsReady, song, state, run]);

  const isCurrent = entry !== undefined && entry.id === current;

  return (
    <div className="grid items-start gap-4 md:grid-cols-2">
      <div className="flex min-w-0 flex-col gap-4">
        <ShowPanel
          choosing={draft !== null}
          onChanged={() => {
            setChosen(null);
            void run(cueFirst);
          }}
        />
        <InterfacePanel />
        <CheckPanel entries={entries} />
        <SongsPanel
          entries={entries}
          draft={draft}
          onDraft={setDraft}
          onAdded={(id) => {
            setChosen(id);
            setFirst(song === null ? id : null);
          }}
          current={current}
          selected={entry?.id ?? null}
          onSelect={setChosen}
        />
        {entry && entry.id !== draft?.id && <TracksPanel entry={entry} isCurrent={isCurrent} />}
        {entry && <ClickPanel key={entry.id} entry={entry} isCurrent={isCurrent} />}
      </div>
      <div className="flex min-w-0 flex-col gap-4">
        <TransportPanel />
        <RescuePanel />
        <OutputsPanel />
        <MetersPanel />
        <LifeTonePanel />
      </div>
    </div>
  );
}

function Header() {
  const { t, explain, locale, setLocale } = useI18n();
  const [info, setInfo] = useState<EngineInfo | null>(null);
  const [failure, setFailure] = useState<{ cause: unknown } | null>(null);
  const lost = usePolled(live, () => live.error());

  useEffect(() => {
    engine.info().then(setInfo, (cause: unknown) => setFailure({ cause }));
  }, []);

  const problem = failure?.cause ?? lost;
  return (
    <header className="flex flex-wrap items-center gap-4">
      <h1 className="font-bold text-2xl">StageLock</h1>
      {info && (
        <p className="text-neutral-300 text-sm">
          {t("engine.version", { version: info.version })} · {info.audioHosts.join(", ")}
        </p>
      )}
      {problem ? (
        <p role="alert" className="text-red-400">
          {t("engine.failed", { error: explain(problem) })}
        </p>
      ) : null}
      <div className="ml-auto flex items-center gap-3">
        {import.meta.env.DEV && <Button onClick={freeze}>{t("freeze")}</Button>}
        <Select
          aria-label={t("language")}
          value={locale}
          onChange={({ target }) => isLocale(target.value) && setLocale(target.value)}
        >
          {Object.entries(LOCALES).map(([code, name]) => (
            <option key={code} value={code} lang={code}>
              {name}
            </option>
          ))}
        </Select>
      </div>
    </header>
  );
}

/** Hangs the screen on purpose, to check that the audio does not notice. */
function freeze() {
  const end = performance.now() + FREEZE_MS;
  while (performance.now() < end) {
    // Busy on purpose.
  }
}
