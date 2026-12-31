import {
  type ComponentProps,
  createContext,
  type ReactNode,
  use,
  useCallback,
  useMemo,
  useState,
} from "react";
import type { OutputRoute } from "./engine.ts";
import { useI18n } from "./i18n/I18nProvider.tsx";
import { dbToGain, gainToDb, MIN_DB, parseRoute, routeKey, routesOf } from "./units.ts";

export function Panel({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section
      aria-label={title}
      className="flex flex-col gap-3 rounded border border-neutral-600 p-4"
    >
      <h2 className="font-bold text-xl">{title}</h2>
      {children}
    </section>
  );
}

export function Button({
  active = false,
  className = "",
  ...props
}: ComponentProps<"button"> & { active?: boolean }) {
  const colors = active ? "border-amber-300 bg-amber-300 text-black" : "border-white";
  return (
    <button
      type="button"
      className={`rounded border-2 px-4 py-2 font-semibold disabled:opacity-40 ${colors} ${className}`}
      {...props}
    />
  );
}

/**
 * Acts when pressed, not when released: for what the operator does in time with the music. `click`
 * is left for assistive technology, which has no press.
 */
export function pressProps(
  onPress: () => void,
  disabled = false,
): Pick<ComponentProps<"button">, "disabled" | "onPointerDown" | "onKeyDown" | "onClick"> {
  return {
    disabled,
    onPointerDown: ({ button }) => {
      if (button === 0 && !disabled) {
        onPress();
      }
    },
    onKeyDown: (event) => {
      if (event.key === "Enter" || event.key === " ") {
        // Otherwise a click would follow.
        event.preventDefault();
        if (!event.repeat) {
          onPress();
        }
      }
    },
    onClick: ({ detail, nativeEvent }) => {
      const pointer = nativeEvent instanceof PointerEvent && nativeEvent.pointerType !== "";
      if (detail === 0 && !pointer) {
        onPress();
      }
    },
  };
}

export function PressButton({
  onPress,
  disabled,
  ...props
}: Omit<ComponentProps<typeof Button>, "onClick"> & { onPress: () => void }) {
  return <Button {...props} {...pressProps(onPress, disabled)} />;
}

export function Field({ label, children }: { label: string; children: ReactNode }) {
  return (
    // biome-ignore lint/a11y/noLabelWithoutControl: the control comes in `children`
    <label className="flex flex-col gap-1 text-neutral-300 text-sm">
      {label}
      {children}
    </label>
  );
}

const CONTROL =
  "rounded border-2 border-white bg-black px-2 py-1.5 text-base text-white disabled:opacity-40";

export function Select(props: ComponentProps<"select">) {
  return <select className={CONTROL} {...props} />;
}

export function NumberInput(props: ComponentProps<"input">) {
  return <input type="number" className={`${CONTROL} w-24`} {...props} />;
}

export function useRouteName(): (route: OutputRoute) => string {
  const { t } = useI18n();
  return (route) =>
    "pair" in route
      ? t("route.pair", { left: route.pair + 1, right: route.pair + 2 })
      : t("route.mono", { output: route.mono + 1 });
}

export function RouteSelect({
  label,
  route,
  channels,
  disabled,
  onChange,
}: {
  label: string;
  route: OutputRoute | null;
  channels: number;
  disabled?: boolean;
  onChange: (route: OutputRoute) => void;
}) {
  const { t } = useI18n();
  const routes = routesOf(channels);
  // One this interface does not have is still shown, since the track is silent because of it.
  if (route && !routes.some((other) => routeKey(other) === routeKey(route))) {
    routes.push(route);
  }
  const name = useRouteName();
  return (
    <Select
      aria-label={label}
      value={route ? routeKey(route) : ""}
      disabled={disabled}
      onChange={({ target }) => {
        const chosen = parseRoute(target.value);
        if (chosen) {
          onChange(chosen);
        }
      }}
    >
      {!route && <option value="">{t("route.choose")}</option>}
      {routes.map((route) => (
        <option key={routeKey(route)} value={routeKey(route)}>
          {name(route)}
        </option>
      ))}
    </Select>
  );
}

export function useVolumeText(): (gain: number) => string {
  const { t, number } = useI18n();
  return (gain) => {
    const db = gainToDb(gain);
    return db <= MIN_DB ? t("tracks.silent") : `${number(Math.round(db * 10) / 10)} dB`;
  };
}

export function VolumeFader({
  label,
  gain,
  maxDb,
  vertical = false,
  onChange,
}: {
  label: string;
  gain: number;
  maxDb: number;
  vertical?: boolean;
  onChange: (gain: number) => void;
}) {
  const db = gainToDb(gain);
  const volume = useVolumeText()(gain);
  return (
    <>
      <input
        type="range"
        className={vertical ? "h-40 [direction:rtl] [writing-mode:vertical-lr]" : "min-w-32 flex-1"}
        aria-label={label}
        aria-valuetext={volume}
        min={MIN_DB}
        max={maxDb}
        step={0.5}
        value={db}
        onChange={({ target }) => onChange(dbToGain(target.valueAsNumber))}
      />
      <span className={`w-20 tabular-nums ${vertical ? "text-center text-sm" : "text-right"}`}>
        {volume}
      </span>
    </>
  );
}

interface Actions {
  /** Runs a command and shows why it was refused. False if it was. */
  run: (action: () => Promise<unknown>) => Promise<boolean>;
}

const ActionsContext = createContext<Actions | null>(null);

export function ActionsProvider({ children }: { children: ReactNode }) {
  const { t, explain } = useI18n();
  const [failure, setFailure] = useState<{ cause: unknown } | null>(null);
  const run = useCallback(async (action: () => Promise<unknown>) => {
    try {
      await action();
      setFailure(null);
      return true;
    } catch (cause) {
      setFailure({ cause });
      return false;
    }
  }, []);
  const actions = useMemo(() => ({ run }), [run]);
  return (
    <ActionsContext value={actions}>
      {children}
      {failure && (
        <div
          role="alert"
          className="fixed inset-x-0 bottom-24 z-20 mx-auto flex w-fit max-w-[min(44rem,calc(100%-2rem))] items-center gap-4 rounded-xl bg-key-up py-2.5 pr-3 pl-5 text-alert shadow-black/60 shadow-xl"
        >
          <p className="whitespace-pre-line">{explain(failure.cause)}</p>
          <button
            type="button"
            className="shrink-0 rounded-full bg-key px-4 py-1.5 text-text"
            onClick={() => setFailure(null)}
          >
            {t("dismiss")}
          </button>
        </div>
      )}
    </ActionsContext>
  );
}

export function useActions(): Actions {
  const actions = use(ActionsContext);
  if (!actions) {
    throw new Error("useActions needs an ActionsProvider");
  }
  return actions;
}
