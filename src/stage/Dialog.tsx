import { createContext, type ReactNode, useContext } from "react";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { Icon } from "./icons.tsx";

/** Urgent alerts, repeated on the dialogs, which cover the ones of the screen. */
export const CoveredAlerts = createContext<ReactNode>(null);

/** Over the song, but never over the controls of the show: they must always be at hand. */
export function Dialog({
  title,
  hint,
  children,
  footer,
  large = false,
  onClose,
}: {
  title: string;
  /** Tooltip of the title. */
  hint?: string;
  children: ReactNode;
  /** What to do, always visible. */
  footer?: ReactNode;
  /** Takes all the room there is. */
  large?: boolean;
  onClose: () => void;
}) {
  const { t } = useI18n();
  const alerts = useContext(CoveredAlerts);
  return (
    <div className="absolute inset-0 z-10 grid grid-cols-[minmax(0,1fr)] grid-rows-[minmax(0,1fr)] place-items-center bg-ink/75 p-3">
      <section
        role="dialog"
        aria-label={title}
        className={`flex max-h-full max-w-full flex-col ${large ? "size-full" : "w-118"} rounded-panel bg-panel shadow-[0_0_0_1px_var(--color-off),0_20px_50px_#000b]`}
      >
        <header className="flex shrink-0 items-center gap-2 px-5.5 pt-4 pb-2">
          <h2 className="mr-auto truncate font-semibold text-xl" title={hint}>
            {title}
          </h2>
          <button
            type="button"
            className="grid size-6.5 shrink-0 place-items-center rounded-control hover:bg-key-up"
            title={t("dismiss")}
            aria-label={t("dismiss")}
            onClick={onClose}
          >
            <Icon name="close" />
          </button>
        </header>
        <div className="shrink-0 px-5.5 pb-2 has-[>ul:empty]:hidden">{alerts}</div>
        <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto px-5.5 pt-1 pb-4 [scrollbar-color:var(--color-off)_transparent] [scrollbar-width:thin]">
          {children}
        </div>
        {footer && (
          <footer className="flex shrink-0 flex-wrap items-center gap-2 px-5.5 pt-1 pb-4.5">
            {footer}
          </footer>
        )}
      </section>
    </div>
  );
}
