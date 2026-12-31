import { useEffect, useRef, useState } from "react";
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
import { TransportPanel } from "./bench/TransportPanel.tsx";
import { type EngineInfo, engine } from "./engine.ts";
import { dropDrafts, useFirstSong } from "./firstSong.ts";
import { useI18n } from "./i18n/I18nProvider.tsx";
import { isLocale, LOCALES } from "./i18n/translate.ts";
import { usePolled } from "./polling.ts";
import { usePreference } from "./preferences.ts";
import { Stage } from "./stage/Stage.tsx";
import { live, sequence, show, useTransport } from "./status.ts";
import { ActionsProvider, Button, Select, useActions } from "./ui.tsx";

const FREEZE_MS = 10_000;

/** The first one is the default. The bench goes away when the stage screen does all it does. */
const VIEWS = ["stage", "bench"] as const;

export function App() {
  return (
    <ActionsProvider>
      <Screen />
    </ActionsProvider>
  );
}

function Screen() {
  const { t } = useI18n();
  const { run } = useActions();
  const [view, setView] = usePreference("view", VIEWS);
  const { cueFirst, cueIfEmpty } = useFirstSong();
  useSaveShortcut();
  if (view === "stage") {
    return (
      <Stage
        tools={
          <button
            type="button"
            className="rounded-full px-3 py-1 text-soft hover:bg-key hover:text-text"
            onClick={() => setView("bench")}
          >
            {t("stage.bench")}
          </button>
        }
      />
    );
  }
  return (
    <main className="flex min-h-screen flex-col gap-4 bg-black p-4 pb-28 text-white">
      <Header
        onLeave={() => {
          void run(dropDrafts);
          setView("stage");
        }}
      />
      <Bench cueFirst={cueFirst} cueIfEmpty={cueIfEmpty} />
    </main>
  );
}

/** Ctrl+S saves the show and Ctrl+Shift+S asks where. */
function useSaveShortcut() {
  const { run } = useActions();
  const saving = useRef(false);
  useEffect(() => {
    const listener = async (event: KeyboardEvent) => {
      const { ctrlKey, metaKey, altKey, shiftKey, repeat, key } = event;
      if (!(ctrlKey || metaKey) || altKey || key.toLowerCase() !== "s") {
        return;
      }
      // Otherwise the WebView would offer to save the page.
      event.preventDefault();
      if (saving.current || repeat) {
        return;
      }
      saving.current = true;
      await run(() => engine.saveShow(shiftKey));
      await show.refresh();
      saving.current = false;
    };
    window.addEventListener("keydown", listener);
    return () => window.removeEventListener("keydown", listener);
  }, [run]);
}

function Bench({ cueFirst, cueIfEmpty }: ReturnType<typeof useFirstSong>) {
  const [chosen, setChosen] = useState<number | null>(null);
  const { run } = useActions();
  const [draft, setDraft] = useState<Draft | null>(null);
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
            cueIfEmpty(id);
          }}
          current={current}
          selected={entry?.id ?? null}
          onSelect={setChosen}
        />
      </div>
      <div className="flex min-w-0 flex-col gap-4">
        <TransportPanel />
        <RescuePanel />
        <ClickPanel />
        <OutputsPanel />
        <MetersPanel />
        <LifeTonePanel />
      </div>
    </div>
  );
}

function Header({ onLeave }: { onLeave: () => void }) {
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
      <Button onClick={onLeave}>{t("stage.stage")}</Button>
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
