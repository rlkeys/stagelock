import type { ComponentProps } from "react";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { rounded } from "../units.ts";
import type { Edge, Song } from "./plan.ts";

const SIDES = {
  start: { place: "rounded-r-control", label: "left-0" },
  end: { place: "-ml-2.25 rounded-l-control", label: "right-0" },
} as const;

/** One of the ends of a song, inside what plays: dragged, it cuts the song or brings it back. */
export function EdgeHandle({
  edge,
  song: { from, until, length },
  dragging,
  disabled,
  className = "",
  ...props
}: {
  edge: Edge;
  song: Song;
  dragging: boolean;
  /** The song is playing. */
  disabled: boolean;
} & Omit<ComponentProps<"span">, "children">) {
  const { t, number } = useI18n();
  const cut = rounded(edge === "start" ? from : length - until, 2);
  const look = disabled
    ? "pointer-events-none opacity-30"
    : `cursor-ew-resize hover:opacity-100 ${dragging ? "opacity-100" : "opacity-70"}`;
  return (
    <span
      data-edge={edge}
      title={t(`editor.edge.${edge}`)}
      className={`absolute left-0 w-2.25 touch-none bg-text ${SIDES[edge].place} ${look} ${className}`}
      {...props}
    >
      <span className="pointer-events-none absolute top-1/2 left-1/2 -mt-3 -ml-px h-6 w-0.5 bg-ink" />
      {dragging && (
        <span
          className={`pointer-events-none absolute bottom-1.5 z-1 whitespace-nowrap rounded-control bg-text px-2 font-semibold text-ink text-xs leading-5 ${SIDES[edge].label}`}
        >
          {t(`editor.cut.${edge}`, { seconds: cut > 0 ? `−${number(cut)}` : "0" })}
        </span>
      )}
    </span>
  );
}
