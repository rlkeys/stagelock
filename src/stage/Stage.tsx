import { type ReactNode, useEffect } from "react";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { sequence, show, useTransport } from "../status.ts";
import { showName } from "../units.ts";
import { Alerts } from "./Alerts.tsx";
import { Controls } from "./Controls.tsx";
import { NowPlaying, SongLine } from "./NowPlaying.tsx";
import { useRescue } from "./rescue.ts";
import { Setlist } from "./Setlist.tsx";
import { Timeline } from "./Timeline.tsx";

/** The screen for running the show. `tools` go next to the name of the show. */
export function Stage({ tools }: { tools: ReactNode }) {
  const { t } = useI18n();
  const all = usePolled(sequence, ({ entries }) => entries);
  const entries = (all ?? []).filter(({ draft }) => !draft);
  const last = usePolled(sequence, ({ current }) => current);
  const song = useTransport("song");
  // The sequence remembers the song even after the engine has let go of it.
  const index = song === null ? -1 : entries.findIndex(({ id }) => id === last);
  const entry = entries[index];
  const path = usePolled(show, ({ path }) => path);
  const unsaved = usePolled(show, ({ unsaved }) => unsaved);
  const rescue = useRescue();

  useEffect(() => {
    // A mouse click must not leave the focus on a button, where Enter would press it again.
    const keepFocus = (event: MouseEvent) => {
      if (event.target instanceof Element && event.target.closest("button")) {
        event.preventDefault();
      }
    };
    window.addEventListener("mousedown", keepFocus);
    return () => window.removeEventListener("mousedown", keepFocus);
  }, []);

  return (
    <div className="grid h-screen select-none grid-cols-[310px_minmax(0,1fr)] overflow-hidden bg-desk text-[13px] text-text tabular-nums leading-[1.35] compact:grid-cols-[236px_minmax(0,1fr)]">
      <section aria-label={t("songs.title")} className="flex min-h-0 flex-col bg-ink">
        <header className="flex h-13.5 shrink-0 items-center gap-2 pr-3 pl-4.5">
          <h2 className="min-w-0 truncate font-semibold text-sm" title={path ?? undefined}>
            {path ? showName(path) : t("show.untitled")}
          </h2>
          {unsaved && (
            <span
              role="img"
              className="size-1.5 shrink-0 rounded-full bg-soft"
              aria-label={t("stage.unsaved")}
              title={t("stage.unsaved")}
            />
          )}
          <span className="ml-auto flex shrink-0 items-center">{tools}</span>
        </header>
        {all && entries.length === 0 && <p className="px-4.5 text-soft">{t("stage.empty")}</p>}
        <Setlist entries={entries} current={entry?.id ?? null} />
      </section>
      <main className="flex min-h-0 min-w-0 flex-col px-6 pt-4.5 pb-5 compact:px-4 compact:pt-3 compact:pb-3.5">
        <NowPlaying entry={entry} next={entries[index + 1]} rescue={rescue} />
        <SongLine entry={entry} rescue={rescue} />
        <div className="max-h-2/5 shrink-0 overflow-y-auto">
          <Alerts entries={entries} />
        </div>
        {entry ? <Timeline entry={entry} rescue={rescue} /> : <div className="flex-1" />}
        <Controls rescue={rescue} />
      </main>
    </div>
  );
}
