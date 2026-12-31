import { type EntryStatus, engine, type OutputRoute } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { useDraft } from "../polling.ts";
import { sequence, useChannels } from "../status.ts";
import { RouteSelect, useActions, VolumeFader } from "../ui.tsx";
import { MAX_SONG_DB } from "../units.ts";
import { TrackControls } from "./TrackControls.tsx";

/** Volume of the song and settings of its tracks. */
export function TracksStep({ entry, isCurrent }: { entry: EntryStatus; isCurrent: boolean }) {
  const { t } = useI18n();
  const { tracks } = entry.settings;
  // Without the song in memory, the ones already configured.
  const names = (entry.song?.stems ?? tracks).map(({ name }) => name);
  return (
    <>
      {!isCurrent && <p className="text-amber-300">{t("tracks.notCurrent")}</p>}
      <SongVolume key={entry.id} id={entry.id} gain={entry.settings.gain} />
      <ul className="flex flex-col gap-3">
        {names.map((name) => {
          const key = `${entry.id}:${name}`;
          const settings = tracks.find((track) => track.name === name)?.settings;
          return settings ? (
            <TrackControls
              key={key}
              name={name}
              settings={settings}
              send={(settings) => engine.setTrack(entry.id, name, settings)}
            />
          ) : (
            <Unrouted key={key} id={entry.id} name={name} />
          );
        })}
      </ul>
    </>
  );
}

function SongVolume({ id, gain }: { id: number; gain: number }) {
  const { t } = useI18n();
  const { run } = useActions();
  const [shown, change] = useDraft(gain, (gain) => engine.setSongGain(id, gain), sequence.refresh);
  return (
    <div>
      <div className="flex flex-wrap items-center gap-3">
        <span className="w-40 font-semibold">{t("tracks.song")}</span>
        <VolumeFader
          label={t("tracks.song")}
          gain={shown}
          maxDb={MAX_SONG_DB}
          onChange={(gain) => run(() => change(gain))}
        />
      </div>
      <p className="text-neutral-300 text-sm">{t("tracks.songHint")}</p>
    </div>
  );
}

/** A track that was not there when the outputs were chosen: it must not start to sound by itself. */
function Unrouted({ id, name }: { id: number; name: string }) {
  const { t } = useI18n();
  const { run } = useActions();
  const channels = useChannels();
  const choose = (output: OutputRoute) =>
    run(async () => {
      await engine.setTrack(id, name, { gain: 1, muted: false, solo: false, output });
      await sequence.refresh();
    });
  return (
    <li className="flex items-center gap-3">
      <span className="w-40 truncate" title={name}>
        {name}
      </span>
      <RouteSelect
        label={t("tracks.outputOf", { name })}
        route={null}
        channels={channels}
        onChange={choose}
      />
    </li>
  );
}
