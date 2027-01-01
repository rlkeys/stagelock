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
import { useOutputNames } from "./status.ts";
import { dbToGain, gainToDb, MIN_DB, parseRoute, routeKey, routeLabel, routesOf } from "./units.ts";

export function Button({
  look = "plain",
  className = "",
  ...props
}: ComponentProps<"button"> & { look?: "plain" | "main" }) {
  const colors =
    look === "main"
      ? "bg-text font-semibold text-ink disabled:bg-off disabled:text-ink"
      : "bg-key enabled:hover:bg-key-up disabled:text-soft/60";
  return (
    <button
      type="button"
      className={`h-7 shrink-0 whitespace-nowrap rounded-control px-3 ${colors} ${className}`}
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

const CONTROL = "h-7 min-w-0 rounded-control bg-key px-2 disabled:text-soft/60";

/** Lets go of the focus after a choice, so that the shortcuts of the show work again. */
export function Select({ className = "", onChange, ...props }: ComponentProps<"select">) {
  return (
    <select
      className={`${CONTROL} select truncate ${className}`}
      onChange={(event) => {
        event.currentTarget.blur();
        onChange?.(event);
      }}
      {...props}
    />
  );
}

/** Enter confirms, by leaving the field. */
export function NumberInput({ className = "", ...props }: ComponentProps<"input">) {
  return (
    <input
      type="number"
      step="any"
      className={`${CONTROL} w-18 text-right [&::-webkit-inner-spin-button]:hidden ${className}`}
      onKeyDown={(event) => {
        if (event.key === "Enter") {
          event.currentTarget.blur();
        }
      }}
      {...props}
    />
  );
}

/** A name and its control, in a grid of two columns. */
export function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <>
      <span className="text-soft">{label}</span>
      <div className="flex min-w-0 flex-wrap items-center gap-2">{children}</div>
    </>
  );
}

export function useRouteName(): (route: OutputRoute) => string {
  const { t } = useI18n();
  return (route) =>
    "pair" in route
      ? t("route.pair", { left: route.pair + 1, right: route.pair + 2 })
      : t("route.mono", { output: route.mono + 1 });
}

/** The same, with the name given by the driver, if there is one: `Outputs 1-2 · Main L/R`. */
export function useFullRouteName(): (route: OutputRoute) => string {
  const name = useRouteName();
  const names = useOutputNames();
  return (route) => [name(route), routeLabel(route, names)].filter(Boolean).join(" · ");
}

/** `1-2` or `3` */
export const shortRoute = (route: OutputRoute) =>
  "pair" in route ? `${route.pair + 1}-${route.pair + 2}` : String(route.mono + 1);

export function RouteSelect({
  label,
  route,
  channels,
  disabled,
  short = false,
  className = "",
  title,
  onChange,
}: {
  label: string;
  route: OutputRoute | null;
  channels: number;
  disabled?: boolean;
  /** Once chosen, only the numbers or, with room for it, also the name given by the driver. */
  short?: boolean | "named";
  className?: string;
  title?: string;
  onChange: (route: OutputRoute) => void;
}) {
  const { t } = useI18n();
  const routes = routesOf(channels);
  // One this interface does not have is still shown, since the track is silent because of it.
  if (route && !routes.some((other) => routeKey(other) === routeKey(route))) {
    routes.push(route);
  }
  const name = useFullRouteName();
  const names = useOutputNames();
  const select = (
    <Select
      aria-label={label}
      title={title ?? (route ? `${label}: ${name(route)}` : label)}
      className={short ? "short w-full text-transparent" : className}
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
        <option key={routeKey(route)} value={routeKey(route)} className="text-text">
          {name(route)}
        </option>
      ))}
    </Select>
  );
  if (!short) {
    return select;
  }
  // A <select> always shows the whole text of its option, so this one is drawn over it.
  return (
    <span className={`relative inline-flex ${className}`}>
      {select}
      <span
        aria-hidden="true"
        className="pointer-events-none absolute inset-y-0 right-4 left-1.5 flex items-center gap-1.5 whitespace-nowrap"
      >
        {route ? shortRoute(route) : "–"}
        {route && short === "named" && (
          <span className="truncate text-soft">{routeLabel(route, names)}</span>
        )}
      </span>
    </span>
  );
}

export function useVolumeText(): (gain: number) => string {
  const { t, number } = useI18n();
  return (gain) => {
    const db = gainToDb(gain);
    return db <= MIN_DB ? t("tracks.silent") : `${number(Math.round(db * 10) / 10)} dB`;
  };
}

/** Looks in `index.css`. `value` is painted up to the handle. */
export function Slider({
  min,
  max,
  value,
  className = "",
  ...props
}: Omit<ComponentProps<"input">, "min" | "max" | "value"> & {
  min: number;
  max: number;
  value: number;
}) {
  const part = `${(100 * (value - min)) / (max - min)}%`;
  return (
    <input
      type="range"
      className={`slider ${className}`}
      style={{ "--part": part } as ComponentProps<"input">["style"]}
      min={min}
      max={max}
      value={value}
      // Up would still move it, long after it was used.
      onPointerUp={({ currentTarget }) => currentTarget.blur()}
      {...props}
    />
  );
}

export function VolumeFader({
  label,
  gain,
  maxDb,
  className,
  onChange,
}: {
  label: string;
  gain: number;
  maxDb: number;
  className?: string;
  onChange: (gain: number) => void;
}) {
  return (
    <Slider
      className={className}
      aria-label={label}
      aria-valuetext={useVolumeText()(gain)}
      min={MIN_DB}
      max={maxDb}
      step={0.5}
      value={gainToDb(gain)}
      onChange={({ target }) => onChange(dbToGain(target.valueAsNumber))}
    />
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
          className="fixed inset-x-0 bottom-24 z-40 mx-auto flex w-fit max-w-[min(44rem,calc(100%-2rem))] items-center gap-4 rounded-panel bg-key-up py-2.5 pr-3 pl-5 text-alert text-name shadow-black/60 shadow-xl"
        >
          <p className="whitespace-pre-line">{explain(failure.cause)}</p>
          <Button className="text-text" onClick={() => setFailure(null)}>
            {t("dismiss")}
          </Button>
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
