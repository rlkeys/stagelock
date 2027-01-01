import {
  Check,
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
  Redo2,
  Repeat,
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
  back: Undo2,
  ahead: Redo2,
  hold: Repeat,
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
