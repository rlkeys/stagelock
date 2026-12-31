/** Filled: what makes or stops the sound, and what is wrong. */
const SOLID = {
  play: "M4 2.2 13.6 8 4 13.8z",
  pause: "M3.5 2.5h3v11h-3zM9.5 2.5h3v11h-3z",
  stop: "M3 3h10v10H3z",
  menu: "M1.8 8a1.3 1.3 0 1 1 2.6 0 1.3 1.3 0 0 1-2.6 0zM6.7 8a1.3 1.3 0 1 1 2.6 0 1.3 1.3 0 0 1-2.6 0zM11.6 8a1.3 1.3 0 1 1 2.6 0 1.3 1.3 0 0 1-2.6 0z",
  /** Something will not play. */
  error:
    "M8 1.2a1 1 0 0 1 .87.5l6.3 11.3a1 1 0 0 1-.87 1.5H1.7a1 1 0 0 1-.87-1.5L7.13 1.7A1 1 0 0 1 8 1.2zM7.1 5.5v4.5h1.8V5.5zM7.1 11.2V13h1.8v-1.8z",
};

/** All the others, with the same line. */
const LINES = {
  back: "M5.5 2.5 2.5 5.5l3 3M2.5 5.5H10a3.75 3.75 0 0 1 0 7.5H5",
  ahead: "M10.5 2.5l3 3-3 3M13.5 5.5H6A3.75 3.75 0 0 0 6 13h5",
  hold: "M11 1.5l2.5 2.5L11 6.5M2.5 7.5V6a2 2 0 0 1 2-2h9M5 14.5 2.5 12 5 9.5M13.5 8.5V10a2 2 0 0 1-2 2h-9",
  add: "M8 2.5v11M2.5 8h11",
  less: "M2.5 8h11",
  close: "M3.5 3.5l9 9M12.5 3.5l-9 9",
  /** Two sliders. */
  setup:
    "M1.5 5H7M11 5h3.5M7 5a2 2 0 1 0 4 0 2 2 0 0 0-4 0M1.5 11H5M9 11h5.5M5 11a2 2 0 1 0 4 0 2 2 0 0 0-4 0",
  link: "M6.5 4.5H5a3.5 3.5 0 0 0 0 7h1.5M9.5 4.5H11a3.5 3.5 0 0 1 0 7H9.5M5.5 8h5",
  /** Something may be missing. */
  missing: "M8 1.75a6.25 6.25 0 1 0 0 12.5 6.25 6.25 0 0 0 0-12.5M8 4.75v3.75M8 11v.1",
  new: "M9 1.75H3.5v12.5h9v-9zM9 1.75v3.5h3.5",
  open: "M1.75 13V3h4.5l1.5 2h6.5v8z",
  save: "M2.25 2.25h9l2.5 2.5v9H2.25zM5 13.5v-4h6v4M5.5 2.5v3h4v-3",
  /** A pencil: the file gets another name. */
  saveAs: "M10.75 2.5l2.75 2.75L5.5 13.25l-3.25.5.5-3.25zM8.75 4.5l2.75 2.75",
  check: "M2.5 8.5l3.5 3.5 7.5-8",
  /** A gear. */
  settings:
    "M6.7 3.2L6.8 1.3L9.2 1.3L9.3 3.2L10.5 3.7L12 2.5L13.5 4L12.3 5.5L12.8 6.7L14.7 6.8L14.7 9.2L12.8 9.3L12.3 10.5L13.5 12L12 13.5L10.5 12.3L9.3 12.8L9.2 14.7L6.8 14.7L6.7 12.8L5.5 12.3L4 13.5L2.5 12L3.7 10.5L3.2 9.3L1.3 9.2L1.3 6.8L3.2 6.7L3.7 5.5L2.5 4L4 2.5L5.5 3.7zM8 5.75a2.25 2.25 0 1 0 0 4.5 2.25 2.25 0 0 0 0-4.5",
  minimize: "M2 8h12",
  maximize: "M2.5 2.5h11v11h-11z",
  restore: "M2 5h9v9H2zM5 5V2h9v9h-3",
  closeWindow: "M2.5 2.5l11 11M13.5 2.5l-11 11",
};

export type IconName = keyof typeof SOLID | keyof typeof LINES;

export function Icon({ name, size = 14 }: { name: IconName; size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 16 16" fill="none" aria-hidden="true">
      {name in SOLID ? (
        <path fill="currentColor" fillRule="evenodd" d={SOLID[name as keyof typeof SOLID]} />
      ) : (
        <path
          stroke="currentColor"
          // The same on the screen, whatever the size.
          strokeWidth={1.5}
          vectorEffect="non-scaling-stroke"
          strokeLinecap="round"
          strokeLinejoin="round"
          d={LINES[name as keyof typeof LINES]}
        />
      )}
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
