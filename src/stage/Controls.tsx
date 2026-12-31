import { type ReactNode, useEffect, useEffectEvent } from "react";
import { engine } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import type { TextKey } from "../i18n/translate.ts";
import { usePolled } from "../polling.ts";
import { live, mixer, useRunning, useTransport } from "../status.ts";
import { Button, pressProps, useActions } from "../ui.tsx";
import { Icon } from "./icons.tsx";
import type { Rescue } from "./rescue.ts";

const BARS = [1, 2, 4];

/** Always in the same place, at the bottom of the screen. */
export function Controls({
  rescue,
  mixing,
  onMixer,
  onEscape,
}: {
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
  const hintOf = (key: TextKey) => t(song !== null && !hasTempo ? "rescue.needsMap" : key);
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
    const typing =
      target instanceof HTMLElement &&
      target.matches("select, textarea, input:not([type=range], [type=checkbox])");
    if ((typing && key !== "Escape") || event.altKey || event.ctrlKey || event.metaKey) {
      return;
    }
    const action = {
      " ": toggle,
      ArrowLeft: rescue.back,
      ArrowRight: rescue.ahead,
      ArrowDown: rescue.hold,
      Escape: rescue.waiting ? rescue.cancel : onEscape,
    }[key];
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
    <div className="flex items-center gap-2 compact:gap-1.5">
      <button
        type="button"
        className={`grid size-13 shrink-0 place-items-center rounded-full disabled:bg-panel disabled:text-off compact:size-11 ${running ? "bg-key-up" : "bg-mint text-ink"}`}
        title={t("stage.key.play")}
        aria-label={t(running ? "transport.pause" : "transport.play")}
        {...pressProps(toggle, song === null)}
      >
        <Icon name={running ? "pause" : "play"} size={18} />
      </button>
      <button
        type="button"
        className="grid size-10 shrink-0 place-items-center rounded-full bg-key hover:bg-key-up disabled:bg-panel disabled:text-off"
        title={t("transport.stop")}
        aria-label={t("transport.stop")}
        {...pressProps(() => change(engine.stop), song === null)}
      >
        <Icon name="stop" size={15} />
      </button>
      <span className="w-2.5 compact:w-0.5" />
      <RescueButton
        hint={hintOf("stage.key.back")}
        look={order?.kind === "back" ? "waiting" : null}
        disabled={!available}
        onPress={rescue.back}
      >
        <Icon name="back" />
        {t("rescue.back")}
      </RescueButton>
      <RescueButton
        hint={hintOf("stage.key.hold")}
        look={held ? "held" : null}
        disabled={!available && !held}
        onPress={rescue.hold}
      >
        <Icon name="hold" />
        {t(held ? "rescue.release" : "rescue.hold")}
      </RescueButton>
      <RescueButton
        hint={hintOf("stage.key.ahead")}
        look={order?.kind === "ahead" ? "waiting" : null}
        disabled={!available}
        onPress={rescue.ahead}
      >
        {t("rescue.ahead")}
        <Icon name="ahead" />
      </RescueButton>
      <fieldset className="flex gap-0.5" aria-label={t("rescue.bars")} title={t("rescue.bars")}>
        {BARS.map((count) => (
          <button
            key={count}
            type="button"
            aria-pressed={bars === count}
            className={`h-7 min-w-7 rounded-full px-2.5 compact:px-1.5 ${bars === count ? "bg-key" : "text-soft hover:text-text"}`}
            onClick={() => setBars(count)}
          >
            {count}
          </button>
        ))}
      </fieldset>
      <Button
        className={`ml-auto ${mixing ? "bg-key-up" : ""}`}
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
    none: "bg-key hover:bg-key-up disabled:bg-panel disabled:text-[#6d7386]",
  }[look ?? "none"];
  return (
    <button
      type="button"
      title={hint}
      className={`flex h-10 w-29 items-center justify-center gap-2 rounded-full font-semibold text-sm compact:h-9 compact:w-22 compact:text-[13px] ${colors}`}
      {...pressProps(onPress, disabled)}
    >
      {children}
    </button>
  );
}
