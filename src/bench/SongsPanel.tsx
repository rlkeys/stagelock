import { useState } from "react";
import { type EntryStatus, engine } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { live, mixer, sequence, useRunning, useTransport } from "../status.ts";
import { Button, Panel, useActions } from "../ui.tsx";
import { folderName } from "../units.ts";
import { EndControl } from "./EndControl.tsx";
import { type Draft, OutputsForm } from "./OutputsForm.tsx";
import { StateLine } from "./StateLine.tsx";

export function SongsPanel({
  entries,
  draft,
  onDraft,
  onAdded,
  current,
  selected,
  onSelect,
}: {
  entries: EntryStatus[];
  draft: Draft | null;
  onDraft: (draft: Draft | null) => void;
  /** A new song has just entered the show. */
  onAdded: (id: number) => void;
  /** The one in the engine. */
  current: number | null;
  selected: number | null;
  onSelect: (id: number) => void;
}) {
  const { t, explain } = useI18n();
  const { run } = useActions();
  const running = useRunning();
  const sampleRate = useTransport("sampleRate");
  const drafted = usePolled(sequence, ({ entries }) => entries.find(({ id }) => id === draft?.id));
  const unpinned = usePolled(sequence, ({ unpinned }) => unpinned);
  /** Until the form opens: a second folder would take its place. */
  const [picking, setPicking] = useState(false);

  const change = (action: () => Promise<unknown>) =>
    run(async () => {
      await action();
      await Promise.all([sequence, live, mixer].map((polled) => polled.refresh()));
    });

  async function add() {
    setPicking(true);
    await change(insert);
    setPicking(false);
  }

  const insert = async () => {
    const folder = await engine.pickFolder();
    if (folder && sampleRate) {
      const names = await engine.listTracks(folder);
      const id = await engine.draftSong(entries.length, folder, { sampleRate });
      onDraft({ id, folder, names, isNew: true, sampleRate });
    }
  };

  const update = ({ id, folder, settings }: EntryStatus) =>
    run(async () => {
      const names = await engine.listTracks(folder);
      onDraft({ id, folder, names, isNew: false, sampleRate: settings.sampleRate });
    });

  return (
    <Panel title={t("songs.title")}>
      <div className="flex items-center gap-3">
        <Button disabled={!sampleRate || draft !== null || picking} onClick={add}>
          {t("songs.add")}
        </Button>
        <p className="text-neutral-300">{t(sampleRate ? "songs.addHint" : "songs.needsOutput")}</p>
      </div>
      {unpinned && (
        <p role="alert" className="text-amber-300">
          {explain(unpinned)}
        </p>
      )}
      {draft && (
        <OutputsForm
          key={draft.id}
          draft={draft}
          entry={drafted ?? undefined}
          onDone={(accepted) => {
            onDraft(null);
            if (accepted && draft.isNew) {
              onAdded(draft.id);
            }
          }}
        />
      )}
      <ul className="flex flex-col gap-2">
        {entries.map((entry) => (
          <li
            key={entry.id}
            className={`flex flex-col gap-2 rounded border-2 p-3 ${entry.id === selected ? "border-white" : "border-neutral-700"}`}
          >
            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                aria-pressed={entry.id === selected}
                onClick={() => onSelect(entry.id)}
                className="min-w-0 basis-full truncate text-left font-semibold text-lg"
                title={entry.folder}
              >
                {folderName(entry.folder)}
              </button>
              {entry.id === current && (
                <span className="font-semibold text-green-400">{t("songs.current")}</span>
              )}
              <Button
                disabled={running || entry.state !== "ready"}
                onClick={() => change(() => engine.goToSong(entry.id))}
              >
                {t("songs.cue")}
              </Button>
              <Button
                disabled={entry.id === current || draft !== null}
                onClick={() => update(entry)}
              >
                {t("songs.update")}
              </Button>
              <Button
                disabled={entry.id === current || entry.id === draft?.id}
                onClick={() => change(() => engine.removeSong(entry.id))}
              >
                {t("songs.remove")}
              </Button>
            </div>
            {running && entry.id !== current && entry.state === "ready" && (
              <p className="text-neutral-300 text-sm">{t("songs.cueBlocked")}</p>
            )}
            <EndControl entry={entry} />
            <EntryDetails entry={entry} />
          </li>
        ))}
      </ul>
    </Panel>
  );
}

function EntryDetails({ entry }: { entry: EntryStatus }) {
  const { t, explain } = useI18n();
  // A faulty file is already explained above.
  const faulty = entry.song?.rejectedFiles.map(({ name }) => name) ?? [];
  const absent = entry.absentTracks.filter((name) => !faulty.includes(name));
  const delayed = entry.song?.stems.filter((stem) => stem.unknownDelay) ?? [];
  return (
    <div className="flex flex-col gap-1 text-sm">
      <StateLine state={entry.state} />
      {!entry.settings.click && <p className="text-neutral-300">{t("songs.noClick")}</p>}
      {entry.song?.rejectedFiles.map(({ name, reason }) => (
        <p key={name} className="text-red-400">
          {name}: {explain(reason)}
        </p>
      ))}
      {absent.length > 0 && (
        <p className="text-red-400">{t("songs.absent", { names: absent.join(", ") })}</p>
      )}
      {delayed.length > 0 && (
        <p className="text-amber-300">
          {t("songs.unknownDelay", { names: delayed.map((stem) => stem.name).join(", ") })}
        </p>
      )}
    </div>
  );
}
