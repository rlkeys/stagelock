import { type EntryState, type EntryStatus, engine } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { live, mixer, sequence, useRunning, useTransport } from "../status.ts";
import { Button, Panel, useActions } from "../ui.tsx";

export function SongsPanel({
  entries,
  current,
  selected,
  onSelect,
}: {
  entries: EntryStatus[];
  /** The one in the engine. */
  current: number | null;
  selected: number | null;
  onSelect: (id: number) => void;
}) {
  const { t } = useI18n();
  const { run } = useActions();
  const running = useRunning();
  const sampleRate = useTransport("sampleRate");

  const change = (action: () => Promise<unknown>) =>
    run(async () => {
      await action();
      await Promise.all([sequence, live, mixer].map((polled) => polled.refresh()));
    });

  const add = () =>
    change(async () => {
      const folder = await engine.pickFolder();
      if (folder && sampleRate) {
        onSelect(await engine.insertSong(entries.length, folder, { sampleRate }));
      }
    });

  return (
    <Panel title={t("songs.title")}>
      <div className="flex items-center gap-3">
        <Button disabled={!sampleRate} onClick={add}>
          {t("songs.add")}
        </Button>
        {!sampleRate && <p className="text-neutral-300">{t("songs.needsOutput")}</p>}
      </div>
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
                disabled={entry.id === current}
                onClick={() => change(() => engine.reloadSong(entry.id))}
              >
                {t("songs.reload")}
              </Button>
              <Button
                disabled={entry.id === current}
                onClick={() => change(() => engine.removeSong(entry.id))}
              >
                {t("songs.remove")}
              </Button>
            </div>
            <EntryDetails entry={entry} />
          </li>
        ))}
      </ul>
    </Panel>
  );
}

function EntryDetails({ entry }: { entry: EntryStatus }) {
  const { t, explain } = useI18n();
  const delayed = entry.song?.stems.filter((stem) => stem.unknownDelay) ?? [];
  return (
    <div className="flex flex-col gap-1 text-sm">
      <StateLine state={entry.state} />
      {entry.song?.rejectedFiles.map(({ name, reason }) => (
        <p key={name} className="text-red-400">
          {name}: {explain(reason)}
        </p>
      ))}
      {entry.absentTracks.length > 0 && (
        <p className="text-red-400">
          {t("songs.absent", { names: entry.absentTracks.join(", ") })}
        </p>
      )}
      {delayed.length > 0 && (
        <p className="text-amber-300">
          {t("songs.unknownDelay", { names: delayed.map((stem) => stem.name).join(", ") })}
        </p>
      )}
    </div>
  );
}

function StateLine({ state }: { state: EntryState }) {
  const { t, explain } = useI18n();
  if (state === "ready") {
    return <p className="text-green-400">{t("songs.ready")}</p>;
  }
  if ("loading" in state) {
    const { fraction } = state.loading;
    return (
      <p className="flex items-center gap-3">
        <progress value={fraction} aria-label={t("songs.loading")} />
        {t("songs.loading")} {Math.floor(fraction * 100)}%
      </p>
    );
  }
  if ("needsRouting" in state) {
    return <p className="text-amber-300">{t("songs.needsRouting")}</p>;
  }
  if ("failed" in state) {
    return <p className="whitespace-pre-line text-red-400">{explain(state.failed.reason)}</p>;
  }
  const { reason } = state.waiting;
  return <p className="text-amber-300">{reason ? explain(reason) : t("songs.waiting")}</p>;
}

function folderName(folder: string): string {
  return folder.split(/[\\/]/).filter(Boolean).at(-1) ?? folder;
}
