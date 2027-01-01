import { useEffect, useEffectEvent } from "react";
import { useI18n } from "../i18n/I18nProvider.tsx";
import type { TextKey } from "../i18n/translate.ts";
import { Button } from "../ui.tsx";
import { Dialog } from "./Dialog.tsx";
import { PEDAL_ACTIONS, type Pedal, type PedalAction, type Trigger } from "./pedal.ts";

const NAMES: Record<PedalAction, TextKey> = {
  play: "pedal.play",
  stop: "transport.stop",
  previous: "rescue.previous",
  back: "rescue.back",
  hold: "pedal.hold",
  ahead: "rescue.ahead",
  next: "rescue.next",
};

/** Keys with a name on this screen. The others are shown as the system calls them. */
const KEYS: Record<string, TextKey> = {
  " ": "stage.key.play",
  ArrowLeft: "stage.key.back",
  ArrowDown: "stage.key.hold",
  ArrowRight: "stage.key.ahead",
  ArrowUp: "pedal.key.up",
};

/** What each press of the pedal does. */
export function PedalDialog({ pedal, onClose }: { pedal: Pedal; onClose: () => void }) {
  const { t } = useI18n();
  const { bindings, learning, learn, forget } = pedal;
  const stopLearning = useEffectEvent(() => learn(null));
  useEffect(() => () => stopLearning(), []);

  const nameOf = (trigger: Trigger) => {
    if (!("key" in trigger)) {
      const { kind, number, channel, port } = trigger;
      return `${t(`pedal.midi.${kind}`, { number, channel: channel + 1 })} · ${port}`;
    }
    const known = KEYS[trigger.key];
    return t("pedal.key", { key: known ? t(known) : trigger.key });
  };

  return (
    <Dialog
      title={t("pedal.title")}
      onClose={onClose}
      footer={
        <Button look="main" className="ml-auto" onClick={onClose}>
          {t("setup.done")}
        </Button>
      }
    >
      <p className="text-soft">{t("pedal.hint")}</p>
      <ul className="grid grid-cols-[auto_minmax(0,1fr)_auto_auto] items-center gap-x-3 gap-y-2">
        {PEDAL_ACTIONS.map((action) => {
          const bound = bindings[action];
          const waiting = learning === action;
          const text = bound ? nameOf(bound) : t("pedal.none");
          return (
            <li key={action} className="contents">
              <span>{t(NAMES[action])}</span>
              <span
                className={`truncate ${waiting ? "text-amber" : bound ? "" : "text-soft"}`}
                title={text}
              >
                {waiting ? t("pedal.press") : text}
              </span>
              <Button
                aria-label={`${t("pedal.choose")}: ${t(NAMES[action])}`}
                onClick={() => learn(waiting ? null : action)}
              >
                {t(waiting ? "pedal.cancel" : "pedal.choose")}
              </Button>
              <Button
                aria-label={`${t("pedal.clear")}: ${t(NAMES[action])}`}
                disabled={!bound}
                onClick={() => forget(action)}
              >
                {t("pedal.clear")}
              </Button>
            </li>
          );
        })}
      </ul>
      <p className="text-soft text-xs">{t("pedal.modes")}</p>
    </Dialog>
  );
}
