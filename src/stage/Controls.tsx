import { useEffect, useEffectEvent } from "react";
import { type EntryStatus, engine, type PedalPress } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { live, mixer, useRunning, useTransport } from "../status.ts";
import { Button, pressProps, useActions } from "../ui.tsx";
import { Icon, RescueIcon } from "./icons.tsx";
import {
  actionOf,
  isModifier,
  keyTrigger,
  type Pedal,
  type PedalAction,
  portsOf,
  type Trigger,
} from "./pedal.ts";
import { markersInOrder } from "./plan.ts";
import type { Rescue } from "./rescue.ts";

const LOOKS = {
  waiting: "bg-text text-ink",
  held: "bg-amber text-ink",
  leaving: "bg-key text-amber outline-2 outline-amber -outline-offset-2",
  none: "bg-key enabled:hover:bg-key-up disabled:text-off",
  marker: "bg-key text-marker enabled:hover:bg-key-up disabled:text-off",
};

/** In the order they are on the screen. */
const RESCUES = ["previous", "back", "hold", "ahead", "next"] as const;
/** The markers have the numbers. */
const KEYS = {
  back: { key: "ArrowLeft", name: "stage.key.back" },
  hold: { key: "ArrowDown", name: "stage.key.hold" },
  ahead: { key: "ArrowRight", name: "stage.key.ahead" },
} as const;

/** Always in the same place, at the bottom of the screen. */
export function Controls({
  entry,
  rescue,
  pedal,
  locked,
  covered,
  mixing,
  onMixer,
  onEscape,
}: {
  /** The one in the engine. */
  entry: EntryStatus | undefined;
  rescue: Rescue;
  pedal: Pedal;
  /** The interface is being changed: only Esc works. */
  locked: boolean;
  /** Nothing on the screen can be used, and no key works. */
  covered: boolean;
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
  const { available, order } = rescue;
  const hasTempo = usePolled(mixer, ({ click }) => click !== null);
  const keyOf = (action: keyof typeof KEYS) => {
    const { key, name } = KEYS[action];
    // The pedal may have taken the key for something else.
    const taken = actionOf(pedal.bindings, { key }) ?? action;
    return taken === action ? ` (${t(name)})` : "";
  };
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

  const actions: Record<PedalAction, () => void> = {
    play: toggle,
    stop: () => {
      if (song !== null) {
        change(engine.stop);
      }
    },
    previous: rescue.goToPrevious,
    back: rescue.back,
    hold: rescue.hold,
    ahead: rescue.ahead,
    next: rescue.goToNext,
  };

  const needsTempo = song !== null && hasTempo === false;
  const hasMarkers = entry !== undefined && entry.settings.markers.length > 0;
  /** What a button does now, or what it needs. */
  const hintOf = (action: (typeof RESCUES)[number]) => {
    if (action === "previous" || action === "next") {
      const name = rescue[action];
      if (name !== null) {
        return `${t(`rescue.${action}`)}: ${name}`;
      }
      if (entry && !hasMarkers) {
        return t("rescue.noMarkers");
      }
      if (rescue.canGoToMarker) {
        return t(action === "previous" ? "rescue.noPrevious" : "rescue.noNext");
      }
      return t(running && needsTempo ? "rescue.needsMap" : `rescue.${action}`);
    }
    if (needsTempo) {
      return t("rescue.needsMap");
    }
    return `${t(action === "hold" && held ? "rescue.release" : `rescue.${action}`)}${keyOf(action)}`;
  };
  const lookOf = (action: (typeof RESCUES)[number]): keyof typeof LOOKS => {
    if (action === "hold") {
      return held ? "held" : rescue.leaving ? "leaving" : "none";
    }
    if (action === "previous" || action === "next") {
      return order?.by === action ? "waiting" : "marker";
    }
    return order?.kind === action ? "waiting" : "none";
  };
  const isOff = (action: (typeof RESCUES)[number]) => {
    if (locked) {
      return true;
    }
    if (action === "previous" || action === "next") {
      return rescue[action] === null;
    }
    return !available && !(action === "hold" && held);
  };

  const press = useEffectEvent((trigger: Trigger) => {
    const action = pedal.press(trigger);
    if (action && !locked) {
      actions[action]();
    }
  });
  const playKey =
    (actionOf(pedal.bindings, { key: " " }) ?? "play") === "play"
      ? ` (${t("stage.key.play")})`
      : "";
  const learning = pedal.learning !== null;
  const ports = JSON.stringify(portsOf(pedal.bindings));
  useEffect(() => {
    const onPress = (trigger: PedalPress) => press(trigger);
    // Which one is the pedal is only known once it is pressed.
    engine.listenToPedals(learning ? null : JSON.parse(ports), onPress).catch(() => {
      // The warnings already tell that the engine does not answer.
    });
  }, [learning, ports]);

  const onKeyDown = useEffectEvent((event: KeyboardEvent) => {
    const { target, key, repeat } = event;
    const handled = () => {
      // Even with the focus on a button, these keys always do the same.
      event.preventDefault();
      event.stopPropagation();
    };
    if (covered) {
      if (!event.altKey) {
        handled();
      }
      return;
    }
    if (learning) {
      handled();
      if (key === "Escape") {
        pedal.learn(null);
      } else if (!repeat && !isModifier(key)) {
        press(keyTrigger(key));
      }
      return;
    }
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
    if (key !== "Escape" && actionOf(pedal.bindings, keyTrigger(key))) {
      handled();
      if (!repeat) {
        press(keyTrigger(key));
      }
      return;
    }
    // The number each one has on the screen.
    const marker = /^[1-9]$/.test(key) && entry && markersInOrder(entry)[Number(key) - 1];
    const shortcuts: Record<string, () => void> = {
      " ": toggle,
      ArrowLeft: rescue.back,
      ArrowRight: rescue.ahead,
      ArrowDown: rescue.hold,
      Escape: rescue.waiting ? rescue.cancel : onEscape,
    };
    const action = marker ? () => rescue.goToMarker(marker.index, marker.name) : shortcuts[key];
    if (action) {
      handled();
      if (!repeat && (!locked || key === "Escape")) {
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
          title={
            locked ? undefined : `${t(running ? "transport.pause" : "transport.play")}${playKey}`
          }
          aria-label={t(running ? "transport.pause" : "transport.play")}
          {...pressProps(toggle, song === null || locked)}
        >
          <Icon name={running ? "pause" : "play"} size={26} />
        </button>
        <button
          type="button"
          className="grid h-12 w-12 shrink-0 place-items-center rounded-control bg-key text-alert enabled:hover:bg-key-up disabled:text-off compact:h-11 compact:w-11"
          title={locked ? undefined : t("transport.stop")}
          aria-label={t("transport.stop")}
          {...pressProps(actions.stop, song === null || locked)}
        >
          <Icon name="stop" />
        </button>
      </div>
      <fieldset
        className="flex shrink-0 items-center gap-2 compact:gap-1.5"
        aria-label={t("rescue.title")}
      >
        {RESCUES.map((action) => {
          const releases = action === "hold" && held;
          return (
            <button
              key={action}
              type="button"
              title={locked ? undefined : hintOf(action)}
              aria-label={t(releases ? "rescue.release" : `rescue.${action}`)}
              className={`grid h-12 w-14.5 place-items-center rounded-control compact:h-11 compact:w-12 ${LOOKS[lookOf(action)]}`}
              {...pressProps(actions[action], isOff(action))}
            >
              <RescueIcon name={releases ? "release" : action} />
            </button>
          );
        })}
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
