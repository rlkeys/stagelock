const PATHS = {
  play: "M4 2.2 13.6 8 4 13.8z",
  pause: "M3.5 2.5h3v11h-3zM9.5 2.5h3v11h-3z",
  stop: "M4 3h8a1 1 0 0 1 1 1v8a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1z",
  back: "M6 2 1.5 6 6 10V7.2h4.2a2.4 2.4 0 0 1 0 4.8H5v2h5.2a4.4 4.4 0 0 0 0-8.8H6z",
  ahead: "M10 2l4.5 4L10 10V7.2H5.8a2.4 2.4 0 0 0 0 4.8H11v2H5.8a4.4 4.4 0 0 1 0-8.8H10z",
  hold: "M4.5 3.5H11V1l4 3.5L11 8V5.5H4.5a1 1 0 0 0-1 1V8h-2V6.5a3 3 0 0 1 3-3zM11.5 12.5H5V15l-4-3.5L5 8v2.5h6.5a1 1 0 0 0 1-1V8h2v1.5a3 3 0 0 1-3 3z",
  /** Filled: something will not play. */
  error:
    "M8 1.2a1 1 0 0 1 .87.5l6.3 11.3a1 1 0 0 1-.87 1.5H1.7a1 1 0 0 1-.87-1.5L7.13 1.7A1 1 0 0 1 8 1.2zM7.1 5.5v4.5h1.8V5.5zM7.1 11.2V13h1.8v-1.8z",
  /** Hollow: something may be missing. */
  missing:
    "M8 1a7 7 0 1 0 0 14A7 7 0 0 0 8 1zm0 1.6a5.4 5.4 0 1 1 0 10.8A5.4 5.4 0 0 1 8 2.6zM7.2 4.5V9h1.6V4.5zM7.2 10.1v1.6h1.6v-1.6z",
};

export function Icon({ name, size = 14 }: { name: keyof typeof PATHS; size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
      <path fillRule="evenodd" d={PATHS[name]} />
    </svg>
  );
}
