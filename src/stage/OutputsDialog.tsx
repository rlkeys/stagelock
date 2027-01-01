import { useState } from "react";
import { type EntrySettings, type EntryStatus, engine, type OutputRoute } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { sequence, useChannels, useSuggestRoute } from "../status.ts";
import { Button, RouteSelect, useActions } from "../ui.tsx";
import { folderName, isClickTrack, trackByName } from "../units.ts";
import { Dialog } from "./Dialog.tsx";
import { UNCUT } from "./plan.ts";
import { useReasons } from "./reasons.ts";

/** A song whose outputs are being chosen. */
export interface Draft {
  id: number;
  folder: string;
  names: string[];
  /** Not in the show yet: it is only loading, to be ready sooner. */
  isNew: boolean;
  sampleRate: number;
  /** Song before a new one: the same file names go to the same outputs. */
  previous: EntrySettings | null;
}

const CLICKS = ["file", "app"] as const;

/**
 * The answer given in the previous song, if it was asked. Otherwise a new song plays as it was
 * recorded, and one already in the show stays as it is.
 */
function usualClick({ isNew, previous }: Draft, current?: EntrySettings): "file" | "app" {
  if (!isNew) {
    return current?.withoutClick ? "file" : "app";
  }
  const clicks = previous?.tracks.filter(({ name }) => isClickTrack(name)) ?? [];
  const replaced = clicks.length > 0 && clicks.every(({ settings }) => settings.muted);
  return replaced && !previous?.withoutClick ? "app" : "file";
}

/** Needs a `key` with the song. */
export function OutputsDialog({
  draft,
  entry,
  onAccepted,
  onCancel,
}: {
  draft: Draft;
  entry: EntryStatus | undefined;
  onAccepted: () => void;
  onCancel: () => void;
}) {
  const { t } = useI18n();
  const { run } = useActions();
  const reasonsOf = useReasons();
  const channels = useChannels();
  const suggest = useSuggestRoute();
  const [chosen, setChosen] = useState<Record<string, OutputRoute>>({});
  const [busy, setBusy] = useState(false);
  const saved = entry?.settings.tracks ?? [];
  const tracks = draft.names.map((name) => {
    const known = saved.find((track) => track.name === name);
    const settings = known?.settings;
    const before = trackByName(draft.previous?.tracks ?? [], name)?.settings.output;
    // Only the first time: a track added later must not start to sound by itself.
    const first = saved.length === 0 ? suggest(before) : null;
    return {
      name,
      settings,
      whileHeld: (known ?? trackByName(draft.previous?.tracks ?? [], name))?.whileHeld,
      route: chosen[name] ?? settings?.output ?? first,
      added: saved.length > 0 && !settings,
      inherited: first !== null && before !== undefined && !chosen[name],
    };
  });
  // Those files have a click of their own, and two clicks must never sound together.
  const clicks = tracks.filter(({ name, settings }) => !settings && isClickTrack(name));
  const [answer, setAnswer] = useState<"file" | "app" | null>(null);
  const clickFrom = answer ?? usualClick(draft, entry?.settings);
  const complete = tracks.every(({ route }) => route !== null);
  // The only reasons that matter now are about its files.
  const reasons = draft.isNew && entry && isBroken(entry) ? reasonsOf([entry], 0) : [];

  async function accept() {
    setBusy(true);
    const done = await run(async () => {
      const routed = tracks.flatMap(({ name, settings, whileHeld, route }) => {
        const muted = clickFrom === "app" && isClickTrack(name);
        return route
          ? [
              {
                name,
                settings: { gain: 1, muted, solo: false, ...settings, output: route },
                whileHeld,
              },
            ]
          : [];
      });
      // The settings of a missing file are kept, in case it comes back.
      const missing = saved.filter(({ name }) => !draft.names.includes(name));
      const others = entry?.settings ?? {
        gain: 1,
        tempo: null,
        withoutClick: false,
        trim: UNCUT,
        actions: [],
        markers: [],
        atEnd: "stop" as const,
        sampleRate: draft.sampleRate,
      };
      await engine.configureSong(draft.id, {
        ...others,
        withoutClick: clicks.length > 0 ? clickFrom === "file" : others.withoutClick,
        tracks: [...missing, ...routed],
      });
      if (!draft.isNew) {
        await engine.reloadSong(draft.id);
      }
    });
    await sequence.refresh();
    setBusy(false);
    if (done) {
      onAccepted();
    }
  }

  return (
    <Dialog
      title={t("outputsForm.title", { name: folderName(draft.folder) })}
      hint={draft.folder}
      onClose={onCancel}
      footer={
        <>
          {!complete && <p className="min-w-0 flex-1 text-amber">{t("outputsForm.incomplete")}</p>}
          <Button className="ml-auto" disabled={busy} onClick={onCancel}>
            {t("outputsForm.cancel")}
          </Button>
          <Button look="main" disabled={busy || !complete} onClick={accept}>
            {t(draft.isNew ? "outputsForm.add" : "outputsForm.update")}
          </Button>
        </>
      }
    >
      <p className="text-soft">{t("outputsForm.hint")}</p>
      {reasons.map((reason) => (
        <p key={reason} className="whitespace-pre-line text-alert">
          {reason}
        </p>
      ))}
      <ul className="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-3.5 gap-y-2">
        {tracks.map(({ name, route, added, inherited }) => (
          <li key={name} className="contents">
            <span className="min-w-0">
              <span className="block truncate" title={name}>
                {name}
              </span>
              {inherited && (
                <small className="text-soft text-xs">{t("outputsForm.inherited")}</small>
              )}
              {added && <small className="text-amber text-xs">{t("outputsForm.added")}</small>}
            </span>
            <RouteSelect
              label={t("tracks.outputOf", { name })}
              className="w-56"
              route={route}
              channels={channels}
              disabled={busy}
              onChange={(output) => setChosen((all) => ({ ...all, [name]: output }))}
            />
          </li>
        ))}
      </ul>
      {clicks.length > 0 && (
        <fieldset className="flex flex-col gap-1.5">
          <legend className="mb-1.5">
            {t("outputsForm.click", { names: clicks.map(({ name }) => name).join(", ") })}
          </legend>
          {CLICKS.map((option) => (
            <label key={option} className="flex items-baseline gap-2">
              <input
                type="radio"
                name="click"
                className="accent-amber"
                checked={clickFrom === option}
                disabled={busy}
                onChange={() => setAnswer(option)}
              />
              <span>
                {t(`outputsForm.click.${option}`)}
                <small className="block text-soft text-xs">
                  {t(`outputsForm.click.${option}Hint`)}
                </small>
              </span>
            </label>
          ))}
        </fieldset>
      )}
    </Dialog>
  );
}

function isBroken({ state, rejectedFiles, memory }: EntryStatus): boolean {
  const failed = state !== "ready" && "failed" in state;
  return failed || rejectedFiles.length > 0 || memory?.fit === "never" || memory?.fit === "notNow";
}
