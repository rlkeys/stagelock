import { getCurrentWindow } from "@tauri-apps/api/window";
import { useEffect, useState } from "react";
import { useI18n } from "../i18n/I18nProvider.tsx";
import type { TextKey } from "../i18n/translate.ts";
import { usePolled } from "../polling.ts";
import { lifeTone, output, useRunning } from "../status.ts";
import { useActions } from "../ui.tsx";
import { Icon, Logo } from "./icons.tsx";
import { POPOVER_BUTTON } from "./Popover.tsx";

export type BarPanel = "tone" | "settings";

/** There, the system draws its own buttons over the bar. */
const IS_MAC = navigator.userAgent.includes("Mac");

/**
 * In place of the title bar of the system: what belongs to the app, and not to the show. The
 * interface and the life tone are always in sight.
 */
export function TitleBar({
  panel,
  disabled,
  onInterface,
  onPanel,
}: {
  panel: BarPanel | null;
  disabled: boolean;
  onInterface: () => void;
  onPanel: (panel: BarPanel) => void;
}) {
  const { t } = useI18n();
  return (
    <header
      data-tauri-drag-region
      className={`flex h-8.5 shrink-0 items-center gap-1 bg-bar ${IS_MAC ? "pr-2 pl-20" : "pl-3.5"}`}
    >
      <span className="pointer-events-none mr-auto flex items-center gap-2 text-soft">
        <Logo />
        StageLock
      </span>
      <Interface disabled={disabled} onPress={onInterface} />
      <Tone isOpen={panel === "tone"} disabled={disabled} onPress={() => onPanel("tone")} />
      <button
        type="button"
        {...POPOVER_BUTTON}
        className={`${ITEM} ${panel === "settings" ? "bg-key-up" : ""}`}
        title={t("menu.title")}
        aria-label={t("menu.title")}
        aria-expanded={panel === "settings"}
        disabled={disabled}
        onClick={() => onPanel("settings")}
      >
        <Icon name="settings" size={18} />
      </button>
      {!IS_MAC && <WindowButtons />}
    </header>
  );
}

/** Long enough to read, and gone by itself: nobody should have to close it during the show. */
const REASON_MS = 4000;

const ITEM =
  "flex h-6.5 min-w-0 items-center gap-1.75 rounded-control px-2.5 enabled:hover:bg-key-up disabled:text-off";

type Light = "good" | "bad" | "off";

function Dot({ light }: { light: Light }) {
  const look = {
    good: "bg-mint",
    bad: "bg-alert",
    off: "shadow-[inset_0_0_0_1.5px_var(--color-soft)]",
  }[light];
  return <span className={`size-1.75 shrink-0 rounded-full ${look}`} />;
}

const TEXT = { good: "", bad: "text-alert", off: "text-soft" };

function Interface({ disabled, onPress }: { disabled: boolean; onPress: () => void }) {
  const { t } = useI18n();
  const state = usePolled(output, ({ state }) => state);
  const name = usePolled(output, ({ info }) => info?.name ?? null);
  const failed = usePolled(output, ({ lastError }) => lastError !== null);
  const running = useRunning();
  /** Counts the presses while a song plays, so that each one shows the reason for the whole time. */
  const [refused, setRefused] = useState(0);
  useEffect(() => {
    if (refused > 0) {
      const timer = setTimeout(() => setRefused(0), REASON_MS);
      return () => clearTimeout(timer);
    }
  }, [refused]);
  if (!state) {
    return null;
  }
  const calm = state === "opening" || (state === "closed" && !failed);
  const light = state === "open" ? "good" : calm ? "off" : "bad";
  const text =
    state === "open" && name
      ? name
      : t(state === "opening" ? "output.state.opening" : "output.none");
  return (
    <span className="relative flex min-w-0">
      <button
        type="button"
        className={`${ITEM} ${TEXT[light]}`}
        title={`${t("output.title")}: ${text}`}
        disabled={disabled}
        onClick={running ? () => setRefused(refused + 1) : onPress}
      >
        <Dot light={light} />
        <span className="max-w-60 truncate">{text}</span>
      </button>
      {running && refused > 0 && (
        <span
          role="status"
          className="absolute top-full right-0 z-30 mt-1.5 whitespace-nowrap rounded-control bg-key-up px-3 py-2 shadow-black/60 shadow-xl"
        >
          {t("output.whilePlaying")}
        </span>
      )}
    </span>
  );
}

function Tone({
  isOpen,
  disabled,
  onPress,
}: {
  isOpen: boolean;
  disabled: boolean;
  onPress: () => void;
}) {
  const { t } = useI18n();
  const sounding = usePolled(lifeTone, ({ sounding }) => sounding);
  const fault = usePolled(lifeTone, ({ fault }) => fault);
  const light = fault ? "bad" : sounding ? "good" : "off";
  const state: TextKey = fault ? `tone.fault.${fault}` : sounding ? "tone.sounding" : "tone.silent";
  return (
    <button
      type="button"
      {...POPOVER_BUTTON}
      className={`${ITEM} ${TEXT[light]} ${isOpen ? "bg-key-up" : ""}`}
      title={`${t("tone.title")}: ${t(state)}`}
      aria-expanded={isOpen}
      disabled={disabled}
      onClick={onPress}
    >
      <Dot light={light} />
      <span className="shrink-0">{t("tone.short")}</span>
    </button>
  );
}

function WindowButtons() {
  const { t } = useI18n();
  const { run } = useActions();
  const [isMaximized, setMaximized] = useState(false);
  useEffect(() => {
    const app = getCurrentWindow();
    const read = () => app.isMaximized().then(setMaximized, () => {});
    void read();
    const listening = app.onResized(read);
    return () => {
      listening.then(
        (stop) => stop(),
        () => {},
      );
    };
  }, []);
  const buttons = [
    { name: "window.minimize", icon: "minimize", act: () => getCurrentWindow().minimize() },
    {
      name: isMaximized ? "window.restore" : "window.maximize",
      icon: isMaximized ? "restore" : "maximize",
      act: () => getCurrentWindow().toggleMaximize(),
    },
    { name: "window.close", icon: "closeWindow", act: () => getCurrentWindow().close() },
  ] as const;
  return (
    <span className="ml-1.5 flex h-full shrink-0">
      {buttons.map(({ name, icon, act }) => (
        <button
          key={icon}
          type="button"
          className={`grid h-full w-11 place-items-center text-soft hover:text-text ${icon === "closeWindow" ? "hover:bg-[#b3313e]" : "hover:bg-key-up"}`}
          title={t(name)}
          aria-label={t(name)}
          onClick={() => run(act)}
        >
          <Icon name={icon} size={14} />
        </button>
      ))}
    </span>
  );
}
