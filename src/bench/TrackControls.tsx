import type { TrackSettings } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { useDraft } from "../polling.ts";
import { mixer, sequence, useChannels } from "../status.ts";
import { Button, RouteSelect, useActions, VolumeFader } from "../ui.tsx";
import { MAX_DB } from "../units.ts";

/**
 * Volume, mute, solo and output of a track or click in the engine, even while it plays. Needs a
 * `key` with the song and the track.
 */
export function TrackControls({
  name,
  settings,
  available,
  send,
}: {
  name: string;
  settings: TrackSettings;
  /** Whether the interface has the chosen output. */
  available: boolean;
  send: (settings: TrackSettings) => Promise<unknown>;
}) {
  const { t } = useI18n();
  const { run } = useActions();
  const channels = useChannels();
  const [shown, change] = useDraft(settings, send, () =>
    Promise.all([mixer.refresh(), sequence.refresh()]),
  );
  const set = (part: Partial<TrackSettings>) => run(() => change({ ...shown, ...part }));

  return (
    <li className="flex flex-wrap items-center gap-3">
      <span className="w-40 truncate" title={name}>
        {name}
      </span>
      <RouteSelect
        label={t("tracks.outputOf", { name })}
        route={shown.output}
        channels={channels}
        onChange={(output) => set({ output })}
      />
      <VolumeFader
        label={t("tracks.volumeOf", { name })}
        gain={shown.gain}
        maxDb={MAX_DB}
        onChange={(gain) => set({ gain })}
      />
      <Button
        active={shown.muted}
        aria-pressed={shown.muted}
        aria-label={t("tracks.muteOf", { name })}
        onClick={() => set({ muted: !shown.muted })}
      >
        {t("tracks.mute")}
      </Button>
      <Button
        active={shown.solo}
        aria-pressed={shown.solo}
        aria-label={t("tracks.soloOf", { name })}
        onClick={() => set({ solo: !shown.solo })}
      >
        {t("tracks.solo")}
      </Button>
      {!available && <span className="text-red-400">{t("tracks.unavailable")}</span>}
    </li>
  );
}
