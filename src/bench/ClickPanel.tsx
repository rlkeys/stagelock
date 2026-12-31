import { engine, type ShowClick } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { useDraft, usePolled } from "../polling.ts";
import { mixer, sequence, useChannels } from "../status.ts";
import { Button, Panel, RouteSelect, useActions, VolumeFader } from "../ui.tsx";
import { MAX_DB, routeExists } from "../units.ts";

/** One click for the whole show: the songs only give it their tempo. */
export function ClickPanel() {
  const { t } = useI18n();
  const click = usePolled(sequence, ({ click }) => click);
  return (
    <Panel title={t("click.show")}>
      {click && <Controls confirmed={click} />}
      <p className="text-neutral-300 text-sm">{t("click.hint")}</p>
    </Panel>
  );
}

function Controls({ confirmed }: { confirmed: ShowClick }) {
  const { t } = useI18n();
  const { run } = useActions();
  const channels = useChannels();
  const [click, change] = useDraft(confirmed, engine.setShowClick, () =>
    Promise.all([sequence.refresh(), mixer.refresh()]),
  );
  const set = (part: Partial<ShowClick>) => run(() => change({ ...click, ...part }));
  const name = t("click.title");
  return (
    <>
      <div className="flex flex-wrap items-center gap-3">
        <RouteSelect
          label={t("tracks.outputOf", { name })}
          route={click.output}
          channels={channels}
          onChange={(output) => set({ output })}
        />
        <VolumeFader
          label={t("tracks.volumeOf", { name })}
          gain={click.gain}
          maxDb={MAX_DB}
          onChange={(gain) => set({ gain })}
        />
        <Button
          active={click.muted}
          aria-pressed={click.muted}
          aria-label={t("tracks.muteOf", { name })}
          onClick={() => set({ muted: !click.muted })}
        >
          {t("tracks.mute")}
        </Button>
      </div>
      {!click.output && <p className="text-amber-300">{t("click.noOutput")}</p>}
      {click.output && !routeExists(click.output, channels) && (
        <p className="text-red-400">{t("click.unavailable")}</p>
      )}
    </>
  );
}
