import type { EntryStatus } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { rounded } from "../units.ts";
import { type Item, overlapOf, rateOf } from "./plan.ts";
import type { Sign } from "./tape.ts";

/** Where the next song starts, with how long it overlaps this one: seen while it is dragged. */
export function useNextText(): (overlap: number) => string {
  const { t, number } = useI18n();
  return (overlap) =>
    `${t("stage.sign.next")} ${t("stage.overlap", { seconds: number(rounded(overlap, 2)) })}`;
}

/** What will happen by itself in a song, to be drawn on its timeline. */
export function useSigns(): (entry: Pick<EntryStatus, "settings" | "seconds">) => Sign[] {
  const { t } = useI18n();
  const nextText = useNextText();
  return ({ settings, seconds }) => {
    const rate = rateOf(settings);
    const signs = settings.actions.map((action, index): Sign => {
      const item: Item = { kind: "action", index };
      if ("stop" in action) {
        const seconds = action.stop.at / rate;
        return { item, kind: "stop", seconds, end: null, text: t("stage.sign.stop") };
      }
      const { start, end, passes } = action.repeat;
      const text = passes ? t("stage.sign.repeat", { passes }) : t("stage.sign.hold");
      return { item, kind: "repeat", seconds: start / rate, end: end / rate, text };
    });
    const overlap = overlapOf(settings.atEnd);
    if (overlap && seconds !== null) {
      const at = Math.max(0, seconds - overlap / rate);
      const item: Item = { kind: "next", index: 0 };
      signs.push({ item, kind: "next", seconds: at, end: null, text: nextText(overlap / rate) });
    }
    return signs;
  };
}
