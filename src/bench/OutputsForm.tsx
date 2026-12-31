import { useState } from "react";
import { type EntryStatus, engine, type OutputRoute } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { sequence, useChannels, useDefaultRoute } from "../status.ts";
import { Button, RouteSelect, useActions } from "../ui.tsx";
import { folderName } from "../units.ts";
import { MemoryLine } from "./MemoryLine.tsx";
import { StateLine } from "./StateLine.tsx";

/** A song whose outputs are being chosen. */
export interface Draft {
  id: number;
  folder: string;
  names: string[];
  /** Not in the show yet: it is only loading, to be ready sooner. */
  isNew: boolean;
  sampleRate: number;
}

/** Not a modal: Stop, Pause and Live Rescue must stay at hand while another song plays. */
export function OutputsForm({
  draft,
  entry,
  onDone,
}: {
  draft: Draft;
  entry: EntryStatus | undefined;
  onDone: (accepted: boolean) => void;
}) {
  const { t } = useI18n();
  const { run } = useActions();
  const channels = useChannels();
  const suggested = useDefaultRoute();
  const [chosen, setChosen] = useState<Record<string, OutputRoute>>({});
  const [busy, setBusy] = useState(false);
  const saved = entry?.settings.tracks ?? [];
  const tracks = draft.names.map((name) => {
    const settings = saved.find((track) => track.name === name)?.settings;
    // Only the first time: a track added later must not start to sound by itself.
    const first = saved.length === 0 ? suggested : null;
    return {
      name,
      settings,
      route: chosen[name] ?? settings?.output ?? first,
      added: saved.length > 0 && !settings,
    };
  });
  const complete = tracks.every(({ route }) => route !== null);

  async function finish(accepted: boolean, action: () => Promise<unknown>) {
    setBusy(true);
    const done = await run(action);
    await sequence.refresh();
    setBusy(false);
    if (done) {
      onDone(accepted);
    }
  }

  const accept = () =>
    finish(true, async () => {
      const routed = tracks.flatMap(({ name, settings, route }) =>
        route
          ? [{ name, settings: { gain: 1, muted: false, solo: false, ...settings, output: route } }]
          : [],
      );
      // The settings of a missing file are kept, in case it comes back.
      const missing = saved.filter(({ name }) => !draft.names.includes(name));
      const others = entry?.settings ?? {
        click: null,
        atEnd: "stop" as const,
        sampleRate: draft.sampleRate,
      };
      await engine.configureSong(draft.id, { ...others, tracks: [...missing, ...routed] });
      if (!draft.isNew) {
        await engine.reloadSong(draft.id);
      }
    });
  const cancel = () =>
    finish(false, async () => {
      if (draft.isNew) {
        await engine.removeSong(draft.id);
      }
    });

  return (
    <form
      aria-label={t("outputsForm.title", { name: folderName(draft.folder) })}
      className="flex flex-col gap-3 rounded border-2 border-amber-300 p-3"
      onSubmit={(event) => {
        event.preventDefault();
        void accept();
      }}
    >
      <h3 className="truncate font-semibold text-lg" title={draft.folder}>
        {t("outputsForm.title", { name: folderName(draft.folder) })}
      </h3>
      <p className="text-neutral-300">{t("outputsForm.hint")}</p>
      <ul className="flex flex-col gap-2">
        {tracks.map(({ name, route, added }) => (
          <li key={name} className="flex flex-wrap items-center gap-3">
            <span className="w-60 truncate" title={name}>
              {name}
            </span>
            <RouteSelect
              label={t("tracks.outputOf", { name })}
              route={route}
              channels={channels}
              disabled={busy}
              onChange={(output) => setChosen((all) => ({ ...all, [name]: output }))}
            />
            {added && (
              <span className="font-semibold text-amber-300">{t("outputsForm.added")}</span>
            )}
          </li>
        ))}
      </ul>
      {!complete && <p className="text-amber-300">{t("outputsForm.incomplete")}</p>}
      {draft.isNew && entry && !isUnrouted(entry) && <StateLine state={entry.state} />}
      {draft.isNew && entry && <MemoryLine memory={entry.memory} />}
      <div className="flex gap-3">
        <Button type="submit" disabled={busy || !complete}>
          {t(draft.isNew ? "outputsForm.add" : "outputsForm.update")}
        </Button>
        <Button disabled={busy} onClick={cancel}>
          {t("outputsForm.cancel")}
        </Button>
      </div>
    </form>
  );
}

/** Loaded, and only waiting for this form. */
function isUnrouted({ state }: EntryStatus): boolean {
  return state !== "ready" && "needsRouting" in state;
}
