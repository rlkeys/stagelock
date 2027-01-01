import { type ReactNode, useEffect, useEffectEvent } from "react";
import { type EntryStatus, engine } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import type { TextKey } from "../i18n/translate.ts";
import { usePolled } from "../polling.ts";
import { live, mixer, useRunning, useTransport } from "../status.ts";
import { Button, pressProps, useActions } from "../ui.tsx";
import { Icon } from "./icons.tsx";
import { markersInOrder } from "./plan.ts";
import type { Rescue } from "./rescue.ts";

const MAX_BARS = 32;

/** What is used together, darker than the bar. */
const GROUP = "flex shrink-0 items-center gap-1 rounded-panel bg-ink p-1";
const STEP =
  "grid size-7 place-items-center rounded-control enabled:hover:bg-key-up disabled:text-off compact:size-6";

/** Always in the same place, at the bottom of the screen. */
export function Controls({
  entry,
  rescue,
  mixing,
  onMixer,
  onEscape,
}: {
  /** The one in the engine. */
  entry: EntryStatus | undefined;
  rescue: Rescue;
  /** The mixer is open. */
  mixing: boolean;
  onMixer: () => void;
  /** Without a jump to cancel. */
  onEscape: () => void;
}) {
  const { t } = useI18n();
  const { run } = useActions();
  const song = useTransport("song");
  const running = useRunning();
  const { available, bars, setBars, order } = rescue;
  const hasTempo = usePolled(mixer, ({ click }) => click !== null);
  const hintOf = (name: TextKey, key: TextKey) =>
    song !== null && !hasTempo ? t("rescue.needsMap") : `${t(name)} (${t(key)})`;
  const held = rescue.held || order?.kind === "hold";
  const change = (action: () => Promise<unknown>) => {
    void run(async () => {
      await action();
      await live.refresh();
    });
  };
  const toggle = () => {
    if (song !== null) {
      change(running ? engine.pause : engine.play);
    }
  };

  const onKeyDown = useEffectEvent((event: KeyboardEvent) => {
    const { target, key, repeat } = event;
    // A menu closes first, by itself.
    if (key === "Escape" && !rescue.waiting && document.querySelector("[role=menu]")) {
      return;
    }
    const typing =
      target instanceof HTMLElement &&
      target.matches("select, textarea, input:not([type=range], [type=checkbox])");
    if ((typing && key !== "Escape") || event.altKey || event.ctrlKey || event.metaKey) {
      return;
    }
    // The number each one has on the screen.
    const marker = /^[1-9]$/.test(key) && entry && markersInOrder(entry)[Number(key) - 1];
    const actions: Record<string, () => void> = {
      " ": toggle,
      ArrowLeft: rescue.back,
      ArrowRight: rescue.ahead,
      ArrowDown: rescue.hold,
      Escape: rescue.waiting ? rescue.cancel : onEscape,
    };
    const action = marker ? () => rescue.goToMarker(marker.index, marker.name) : actions[key];
    if (action) {
      // Even with the focus on a button, these keys always do the same.
      event.preventDefault();
      event.stopPropagation();
      if (!repeat) {
        action();
      }
    }
  });
  useEffect(() => {
    const listener = (event: KeyboardEvent) => onKeyDown(event);
    // Before any button sees it.
    window.addEventListener("keydown", listener, { capture: true });
    return () => window.removeEventListener("keydown", listener, { capture: true });
  }, []);

  return (
    <div className="flex h-16 shrink-0 items-center gap-4 border-ink border-t bg-bar px-6 compact:h-13 compact:gap-2.5 compact:px-4">
      {/* On the bar itself: what is used the most is not one more group of buttons. */}
      <div className="flex shrink-0 items-center gap-2 compact:gap-1.5">
        <button
          type="button"
          className={`grid h-12 w-24 shrink-0 place-items-center rounded-control disabled:bg-key disabled:text-off compact:h-11 compact:w-18 ${running ? "bg-mint/25 text-mint hover:bg-mint/35" : "bg-mint text-ink enabled:hover:brightness-110"}`}
          title={`${t(running ? "transport.pause" : "transport.play")} (${t("stage.key.play")})`}
          aria-label={t(running ? "transport.pause" : "transport.play")}
          {...pressProps(toggle, song === null)}
        >
          <Icon name={running ? "pause" : "play"} size={26} />
        </button>
        <button
          type="button"
          className="grid h-12 w-12 shrink-0 place-items-center rounded-control bg-key text-alert hover:bg-key-up disabled:text-off compact:h-11 compact:w-11"
          title={t("transport.stop")}
          aria-label={t("transport.stop")}
          {...pressProps(() => change(engine.stop), song === null)}
        >
          <Icon name="stop" />
        </button>
      </div>
      <fieldset className={GROUP} aria-label={t("rescue.title")}>
        <RescueButton
          hint={hintOf("rescue.back", "stage.key.back")}
          look={order?.kind === "back" ? "waiting" : null}
          disabled={!available}
          onPress={rescue.back}
        >
          <Icon name="back" />
          {t("rescue.back")}
        </RescueButton>
        <RescueButton
          hint={hintOf(held ? "rescue.release" : "rescue.hold", "stage.key.hold")}
          look={held ? "held" : null}
          disabled={!available && !held}
          onPress={rescue.hold}
        >
          <Icon name="hold" />
          {t(held ? "rescue.release" : "rescue.hold")}
        </RescueButton>
        <RescueButton
          hint={hintOf("rescue.ahead", "stage.key.ahead")}
          look={order?.kind === "ahead" ? "waiting" : null}
          disabled={!available}
          onPress={rescue.ahead}
        >
          {t("rescue.ahead")}
          <Icon name="ahead" />
        </RescueButton>
        <span className="flex items-center px-2 compact:px-1" title={t("rescue.barsHint")}>
          <button
            type="button"
            className={STEP}
            aria-label={t("rescue.fewer")}
            disabled={bars <= 1}
            onClick={() => setBars(bars - 1)}
          >
            <Icon name="less" size={14} />
          </button>
          <output className="w-6 text-center font-semibold text-name">{bars}</output>
          <button
            type="button"
            className={STEP}
            aria-label={t("rescue.more")}
            disabled={bars >= MAX_BARS}
            onClick={() => setBars(bars + 1)}
          >
            <Icon name="add" size={14} />
          </button>
          {/* Both words take the same room, so nothing moves. */}
          <span className="ml-1.5 grid text-soft">
            <span className="invisible col-start-1 row-start-1">{t("rescue.bars")}</span>
            <span className="col-start-1 row-start-1">
              {t(bars === 1 ? "rescue.bar" : "rescue.bars")}
            </span>
          </span>
        </span>
      </fieldset>
      <Button
        className={`ml-auto h-10 px-4 compact:h-9 ${mixing ? "bg-key-up" : ""}`}
        aria-pressed={mixing}
        onClick={onMixer}
      >
        {t("mixer.title")}
      </Button>
    </div>
  );
}

function RescueButton({
  hint,
  look,
  disabled,
  onPress,
  children,
}: {
  hint: string;
  look: "waiting" | "held" | null;
  disabled: boolean;
  onPress: () => void;
  children: ReactNode;
}) {
  const colors = {
    waiting: "bg-text text-ink",
    held: "bg-amber text-ink",
    none: "bg-key hover:bg-key-up disabled:bg-key/50 disabled:text-[#6d7386]",
  }[look ?? "none"];
  return (
    <button
      type="button"
      title={hint}
      className={`flex h-10 w-28 items-center justify-center gap-2 rounded-control font-semibold compact:h-9 compact:w-22 ${colors}`}
      {...pressProps(onPress, disabled)}
    >
      {children}
    </button>
  );
}
