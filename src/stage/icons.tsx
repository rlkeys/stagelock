import {
  Check,
  ChevronDown,
  CircleAlert,
  Columns3,
  Copy,
  Ellipsis,
  FilePenLine,
  FilePlus,
  FolderOpen,
  Link2,
  type LucideIcon,
  Maximize2,
  Minimize2,
  Minus,
  Pause,
  Pencil,
  Play,
  Plus,
  Rows3,
  Save,
  Settings,
  SlidersHorizontal,
  Square,
  TriangleAlert,
  Undo2,
  X,
  ZoomIn,
  ZoomOut,
} from "lucide-react";

const ICONS = {
  play: Play,
  pause: Pause,
  stop: Square,
  add: Plus,
  less: Minus,
  close: X,
  menu: Ellipsis,
  setup: SlidersHorizontal,
  edit: Pencil,
  undo: Undo2,
  closer: ZoomIn,
  farther: ZoomOut,
  link: Link2,
  columns: Columns3,
  rows: Rows3,
  widen: Maximize2,
  narrow: Minimize2,
  more: ChevronDown,
  /** Something will not play. */
  error: TriangleAlert,
  /** Something may be missing. */
  missing: CircleAlert,
  new: FilePlus,
  open: FolderOpen,
  save: Save,
  saveAs: FilePenLine,
  check: Check,
  settings: Settings,
  minimize: Minus,
  maximize: Square,
  restore: Copy,
  closeWindow: X,
} satisfies Record<string, LucideIcon>;

export type IconName = keyof typeof ICONS;

/** What makes or stops the sound stands out. */
const FILLED: IconName[] = ["play", "pause", "stop"];

export function Icon({ name, size = 16 }: { name: IconName; size?: number }) {
  const Shape = ICONS[name];
  return (
    <Shape
      size={size}
      strokeWidth={1.75}
      fill={FILLED.includes(name) ? "currentColor" : "none"}
      aria-hidden
    />
  );
}

/**
 * Live Rescue, in one language: the vertical line is where a bar starts, with a flag if it has a
 * marker, and the arrow is where the song goes. `mirror` turns going back into going ahead.
 */
const BACK = { width: 24, path: "M4 4v16M20 12H8.5m4.5-4.5L8.5 12l4.5 4.5" };
const MARKER = {
  width: 30,
  path: "M11 4v16M27 12H15.5m4.5-4.5L15.5 12l4.5 4.5",
  flag: "M11 4H3l2.2 3.2L3 10.4h8z",
};
const RESCUE: Record<
  "previous" | "back" | "hold" | "release" | "ahead" | "next",
  { width: number; path: string; flag?: string; mirror?: true }
> = {
  previous: MARKER,
  back: BACK,
  hold: { width: 30, path: "M3 4v16M27 4v16M20.3 12a5.3 5.3 0 1 1-1.7-3.9M19 4.6v3.8h-3.8" },
  /** What the press does, as in Play and Pause. */
  release: { width: 33, path: "M3 4v16M20 4v4.2M20 15.8V20M8.5 12H30m-4.5-4.5L30 12l-4.5 4.5" },
  ahead: { ...BACK, mirror: true },
  next: { ...MARKER, mirror: true },
};

export function RescueIcon({ name }: { name: keyof typeof RESCUE }) {
  const { width, path, flag, mirror } = RESCUE[name];
  return (
    <svg
      width={width}
      height={24}
      viewBox={`0 0 ${width} 24`}
      className={mirror && "-scale-x-100"}
      fill="none"
      stroke="currentColor"
      strokeWidth={1.9}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d={path} />
      {flag && <path d={flag} fill="currentColor" />}
    </svg>
  );
}

/** The app icon, as in `src-tauri/icons/icon-small.svg`, without its background. */
export function Logo() {
  return (
    <svg width={18} height={18} viewBox="96 96 832 832" aria-hidden="true">
      {[224, 448, 672].map((y) => (
        <g key={y}>
          <rect x={128} y={y} width={768} height={128} rx={64} fill="#454b5a" />
          <path d={`M512 ${y}H192a64 64 0 0 0 0 128H512z`} fill="#ffa726" />
        </g>
      ))}
      <rect x={448} y={128} width={128} height={768} rx={40} fill="#f4f5f7" />
    </svg>
  );
}
