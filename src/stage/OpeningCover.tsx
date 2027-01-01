import { useI18n } from "../i18n/I18nProvider.tsx";

/**
 * Over everything while the interface opens, which takes a second or two. Never while the app tries
 * to recover one that was lost: that may take long, and the show needs its controls.
 */
export function OpeningCover() {
  const { t } = useI18n();
  return (
    <div
      role="status"
      // The buttons of the window stay at hand.
      className="fixed inset-x-0 top-8.5 bottom-0 z-50 grid cursor-wait place-items-center bg-ink/75"
    >
      <p className="flex items-center gap-3 rounded-panel bg-key-up px-5 py-3.5 text-name shadow-black/60 shadow-xl">
        <span className="size-5 animate-spin rounded-full border-2 border-off border-t-text" />
        {t("stage.output.opening")}
      </p>
    </div>
  );
}
