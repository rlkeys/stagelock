import { useState } from "react";
import { type EntryStatus, engine, type OutputRoute } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { mixer, sequence, useChannels } from "../status.ts";
import { Panel, RouteSelect, useActions } from "../ui.tsx";
import { TrackControls } from "./TrackControls.tsx";

export function TracksPanel({ entry, song }: { entry: EntryStatus; song: number | null }) {
  const { t } = useI18n();
  return (
    <Panel title={t("tracks.title")}>
      {song === null ? <Routing entry={entry} /> : <Mixer song={song} />}
    </Panel>
  );
}

function Mixer({ song }: { song: number }) {
  const tracks = usePolled(mixer, ({ tracks }) => tracks) ?? [];
  return (
    <ul className="flex flex-col gap-3">
      {tracks.map(({ name, settings, outputAvailable }, index) => (
        <TrackControls
          key={`${song}:${name}`}
          name={name}
          settings={settings}
          available={outputAvailable}
          send={(settings) => engine.setTrack(song, index, settings)}
        />
      ))}
    </ul>
  );
}

/** Before the song goes to the engine. No output is suggested: the guide must not reach the audience. */
function Routing({ entry }: { entry: EntryStatus }) {
  const { t } = useI18n();
  const { run } = useActions();
  const channels = useChannels();
  // One change at a time: each one sends the settings of every track.
  const [busy, setBusy] = useState(false);

  async function choose(name: string, output: OutputRoute) {
    const { tracks } = entry.settings;
    const previous = tracks.find((track) => track.name === name)?.settings;
    const settings = { gain: 1, muted: false, solo: false, ...previous, output };
    const others = tracks.filter((track) => track.name !== name);
    setBusy(true);
    await run(() =>
      engine.configureSong(entry.id, {
        ...entry.settings,
        tracks: [...others, { name, settings }],
      }),
    );
    await sequence.refresh();
    setBusy(false);
  }

  if (!entry.song) {
    return <p className="text-neutral-300">{t("tracks.notLoaded")}</p>;
  }
  return (
    <>
      <p className="text-neutral-300">{t("tracks.routingHint")}</p>
      <ul className="flex flex-col gap-3">
        {entry.song.stems.map(({ name }) => (
          <li key={name} className="flex items-center gap-3">
            <span className="w-60 truncate" title={name}>
              {name}
            </span>
            <RouteSelect
              label={t("tracks.outputOf", { name })}
              route={
                entry.settings.tracks.find((track) => track.name === name)?.settings.output ?? null
              }
              channels={channels}
              disabled={busy}
              onChange={(output) => choose(name, output)}
            />
          </li>
        ))}
      </ul>
    </>
  );
}
