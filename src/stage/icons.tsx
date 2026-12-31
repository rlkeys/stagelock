const PATHS = {
  play: "M4 2.2 13.6 8 4 13.8z",
  pause: "M3.5 2.5h3v11h-3zM9.5 2.5h3v11h-3z",
  stop: "M4 3h8a1 1 0 0 1 1 1v8a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1z",
  back: "M6 2 1.5 6 6 10V7.2h4.2a2.4 2.4 0 0 1 0 4.8H5v2h5.2a4.4 4.4 0 0 0 0-8.8H6z",
  ahead: "M10 2l4.5 4L10 10V7.2H5.8a2.4 2.4 0 0 0 0 4.8H11v2H5.8a4.4 4.4 0 0 1 0-8.8H10z",
  hold: "M4.5 3.5H11V1l4 3.5L11 8V5.5H4.5a1 1 0 0 0-1 1V8h-2V6.5a3 3 0 0 1 3-3zM11.5 12.5H5V15l-4-3.5L5 8v2.5h6.5a1 1 0 0 0 1-1V8h2v1.5a3 3 0 0 1-3 3z",
  add: "M7 2h2v5h5v2H9v5H7V9H2V7h5z",
  close:
    "M3.6 2.5 8 6.9l4.4-4.4 1.1 1.1L9.1 8l4.4 4.4-1.1 1.1L8 9.1l-4.4 4.4-1.1-1.1L6.9 8 2.5 3.6z",
  menu: "M1.5 8a1.5 1.5 0 1 1 3 0 1.5 1.5 0 0 1-3 0zM6.5 8a1.5 1.5 0 1 1 3 0 1.5 1.5 0 0 1-3 0zM11.5 8a1.5 1.5 0 1 1 3 0 1.5 1.5 0 0 1-3 0z",
  /** Two sliders. */
  setup:
    "M1 4h6.1a2 2 0 0 1 3.8 0H15v1.6h-4.1a2 2 0 0 1-3.8 0H1zM1 10.4h2.1a2 2 0 0 1 3.8 0H15V12H6.9a2 2 0 0 1-3.8 0H1z",
  link: "M6.5 4H4.5a4 4 0 0 0 0 8h2v-1.6h-2a2.4 2.4 0 0 1 0-4.8h2zM9.5 4h2a4 4 0 0 1 0 8h-2v-1.6h2a2.4 2.4 0 0 0 0-4.8h-2zM5 7.2h6v1.6H5z",
  /** Filled: something will not play. */
  error:
    "M8 1.2a1 1 0 0 1 .87.5l6.3 11.3a1 1 0 0 1-.87 1.5H1.7a1 1 0 0 1-.87-1.5L7.13 1.7A1 1 0 0 1 8 1.2zM7.1 5.5v4.5h1.8V5.5zM7.1 11.2V13h1.8v-1.8z",
  /** Hollow: something may be missing. */
  missing:
    "M8 1a7 7 0 1 0 0 14A7 7 0 0 0 8 1zm0 1.6a5.4 5.4 0 1 1 0 10.8A5.4 5.4 0 0 1 8 2.6zM7.2 4.5V9h1.6V4.5zM7.2 10.1v1.6h1.6v-1.6z",
  new: "M3 1h6.5l4 4V15H3zM4.6 2.6v10.8h7.3V6.2H8.3V2.6z",
  open: "M1 2.5h5l1.5 1.8H15v9.2H1zM2.6 4.1v7.8h10.8V5.9H6.8L5.3 4.1z",
  save: "M1.5 1.5h10l3 3v10h-13zM3.1 3.1v9.8h1.4V8.5h7v4.4h1.4V5.2l-2.1-2.1h-.5v3H4.5v-3zM6.1 3.1v1.5h2.7V3.1zM6.1 10.1v2.8h3.8v-2.8z",
  /** A pencil: the file gets another name. */
  saveAs:
    "M11.3 1.3l3.4 3.4L5.4 14H2v-3.4zM11.3 3.6l-1.2 1.2 1.1 1.1 1.2-1.2zM9 5.9l-5.4 5.4v1.1h1.1l5.4-5.4z",
  check: "M13.3 3l1.2 1.2-8.3 8.3-4.7-4.7 1.2-1.2 3.5 3.5z",
  /** A gear. */
  settings:
    "M6.6 2.8L6.7 0.7L9.3 0.7L9.4 2.8L10.7 3.3L12.3 2.0L14.0 3.7L12.7 5.3L13.2 6.6L15.3 6.7L15.3 9.3L13.2 9.4L12.7 10.7L14.0 12.3L12.3 14.0L10.7 12.7L9.4 13.2L9.3 15.3L6.7 15.3L6.6 13.2L5.3 12.7L3.7 14.0L2.0 12.3L3.3 10.7L2.8 9.4L0.7 9.3L0.7 6.7L2.8 6.6L3.3 5.3L2.0 3.7L3.7 2.0L5.3 3.3zM8 4.1a3.9 3.9 0 1 0 0 7.8a3.9 3.9 0 0 0 0-7.8zM8 5.9a2.1 2.1 0 1 1 0 4.2a2.1 2.1 0 0 1 0-4.2z",
  minimize: "M1 7.3h14v1.4H1z",
  maximize: "M1.5 1.5h13v13h-13zM2.9 2.9v10.2h10.2V2.9z",
  restore: "M4.5 1h10.5v10.5H12V15H1V4.5h3.5zM5.9 4.5H12v5.6h1.6V2.4H5.9zM2.4 5.9v7.7h8.2V5.9z",
  closeWindow: "M2 1l6 6 6-6 1 1-6 6 6 6-1 1-6-6-6 6-1-1 6-6-6-6z",
};

export type IconName = keyof typeof PATHS;

export function Icon({ name, size = 14 }: { name: IconName; size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
      <path fillRule="evenodd" d={PATHS[name]} />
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
