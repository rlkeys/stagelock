import { type MouseEvent, useEffect, useMemo, useRef } from "react";
import type { EntryStatus, LiveStatus, SongWaveform } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { live, output } from "../status.ts";
import { useBeats } from "./NowPlaying.tsx";
import type { Rescue } from "./rescue.ts";
import {
  AMBER,
  advance,
  COMING,
  drawTape,
  EDGE,
  envelope,
  type Flag,
  hiddenPixels,
  landingBar,
  type Motion,
  pixelsPerSecond,
  type Tape,
  tapeHeight,
  tempoLane,
} from "./tape.ts";
import { clock } from "./timing.ts";

/**
 * Pixels drawn beyond each side of the screen. Drawing everything on every frame used three times
 * the CPU: a long stretch is drawn now and then, and in between it only slides, at the pace of the
 * monitor and by fractions of a pixel.
 */
const BEHIND = 60;
const AHEAD = 800;

/** The song passing under the line of the present. Pressing the name of a marker goes to it. */
export function Timeline({
  entry,
  waveform,
  rescue,
}: {
  entry: EntryStatus;
  waveform: SongWaveform | null;
  rescue: Rescue;
}) {
  const { t, number } = useI18n();
  const box = useRef<HTMLDivElement>(null);
  const room = useRef<HTMLDivElement>(null);
  const screen = useRef<HTMLDivElement>(null);
  const coming = useRef<HTMLCanvasElement>(null);
  /** Shows `played` only up to the line of the present. */
  const past = useRef<HTMLDivElement>(null);
  const played = useRef<HTMLCanvasElement>(null);
  const present = useRef<HTMLDivElement>(null);
  /** The bar where a jump lands, when it is out of the screen. */
  const away = useRef<HTMLSpanElement>(null);
  /** Pixels of the drawn stretch that are out of the screen, on the left. */
  const slid = useRef(0);
  const motion = useRef<Motion | null>(null);
  const flags = useRef<Flag[]>([]);
  const grid = useBeats(entry);

  // Each status is a new object, but most of the time nothing here has changed.
  const { tracks, tempo, markers, sampleRate } = entry.settings;
  const settings = JSON.stringify({ tracks, tempo, markers, sampleRate });
  const tape = useMemo<Tape>(() => {
    const { tracks, tempo, markers, sampleRate } = JSON.parse(settings) as EntryStatus["settings"];
    const scale = pixelsPerSecond(grid);
    return {
      length: entry.seconds ?? 0,
      scale,
      grid,
      envelope: waveform ? envelope(waveform, tracks) : { perSecond: 1, peaks: [], body: [] },
      markers: markers.map(({ name, at }) => ({ name, seconds: at / sampleRate })),
      lane: tempo && grid ? tempoLane(tempo, grid) : null,
      text: {
        change: ({ kind, bpm }) =>
          t(`stage.tempo.${kind}`, { bpm: number(Math.round(bpm * 10) / 10) }),
        bar: (bar) => t("stage.bar", { bar }),
        time: clock,
      },
    };
  }, [settings, grid, waveform, entry.seconds, t, number]);

  useEffect(() => {
    const [area, inner, view] = [box.current, room.current, screen.current];
    const layers = [coming.current, played.current];
    const [ahead, behind] = layers.map((layer) => layer?.getContext("2d"));
    const [mask, line, edge] = [past.current, present.current, away.current];
    if (!area || !inner || !view || !ahead || !behind || !mask || !line || !edge) {
      return;
    }
    const font = getComputedStyle(area).fontFamily;
    const slide = (element: HTMLElement, x: number) => {
      element.style.transform = `translate3d(${x}px, 0, 0)`;
    };
    let frame = 0;
    let seen: LiveStatus | null = null;
    let drawn = "";
    /** Pixels of the song before the drawn stretch. */
    let start = 0;

    const paint = (at: number) => {
      frame = 0;
      const status = live.get();
      const transport = status?.transport;
      const rate = transport?.sampleRate;
      const playing = transport?.state === "playing";
      if (!transport || !rate) {
        motion.current = null;
      } else {
        const position = transport.positionFrames / rate;
        if (playing) {
          // What is heard now left the engine a little earlier.
          const latency = (output.get()?.health?.latencyMs ?? 0) / 1000;
          const measured = status === seen ? null : Math.max(0, position - latency);
          motion.current = advance(motion.current, at, measured);
          schedule();
        } else {
          motion.current = { at, seconds: position };
        }
      }
      seen = status;

      const [width, height] = [area.clientWidth - 2 * EDGE, area.clientHeight];
      if (width <= 0) {
        return;
      }
      const { scale, length } = tape;
      const pixelRatio = devicePixelRatio;
      const snap = (value: number) => Math.round(value * pixelRatio) / pixelRatio;
      // Sharp when still, smooth when moving.
      const place = playing ? (value: number) => value : snap;
      const seconds = Math.min(motion.current?.seconds ?? 0, length);
      const hidden = place(hiddenPixels(seconds, scale, length, width));
      const now = place(seconds * scale) - hidden;

      const toSeconds = (frame: number) => frame / (rate ?? 1);
      const landing = typeof transport?.jumpTo === "number" ? toSeconds(transport.jumpTo) : null;
      const section = transport?.section
        ? ([toSeconds(transport.section[0]), toSeconds(transport.section[1])] as const)
        : null;
      const look = { width, height, scroll: area.scrollTop, pixelRatio, font, landing, section };
      const key = JSON.stringify(look);
      if (key !== drawn || hidden < start || hidden > start + BEHIND + AHEAD) {
        drawn = key;
        start = Math.max(0, snap(hidden - BEHIND));
        const wide = Math.ceil(width + BEHIND + AHEAD);
        const pixels = (size: number) => Math.round(size * pixelRatio);
        for (const layer of layers) {
          if (layer && (layer.width !== pixels(wide) || layer.height !== pixels(height))) {
            layer.width = pixels(wide);
            layer.height = pixels(height);
            layer.style.width = `${pixels(wide) / pixelRatio}px`;
            layer.style.height = `${pixels(height) / pixelRatio}px`;
          }
        }
        view.style.height = `${height}px`;
        inner.style.height = `${tapeHeight(tape, height)}px`;
        flags.current = drawTape(ahead, tape, { ...look, width: wide, start, color: COMING });
        drawTape(behind, tape, { ...look, width: wide, start, color: AMBER });
      }

      slid.current = hidden - start;
      slide(ahead.canvas, -slid.current);
      // It ends at the present and what is inside stays in place.
      slide(mask, now - width);
      slide(behind.canvas, width - now - slid.current);
      slide(line, now);

      const target = landing === null ? null : landingBar(tape.grid, landing, length);
      const before = target !== null && target.end * scale - hidden < 20;
      const after = target !== null && target.start * scale - hidden > width - 20;
      edge.hidden = !before && !after;
      if (target && !edge.hidden) {
        edge.textContent = tape.text.bar(target.bar + 1);
        edge.style.left = before ? `${EDGE}px` : "auto";
        edge.style.right = before ? "auto" : `${EDGE}px`;
      }
    };
    const schedule = () => {
      frame ||= requestAnimationFrame(paint);
    };

    schedule();
    const unsubscribe = live.subscribe(schedule);
    const resized = new ResizeObserver(schedule);
    resized.observe(area);
    area.addEventListener("scroll", schedule);
    return () => {
      cancelAnimationFrame(frame);
      unsubscribe();
      resized.disconnect();
      area.removeEventListener("scroll", schedule);
    };
  }, [tape]);

  const flagAt = ({ clientX, clientY }: MouseEvent) => {
    const { left = 0, top = 0 } = screen.current?.getBoundingClientRect() ?? {};
    const [x, y] = [clientX - left - EDGE + slid.current, clientY - top];
    // The last one drawn is on top.
    return flags.current.findLast(
      (flag) => x >= flag.left && x <= flag.right && y >= flag.top && y <= flag.bottom,
    );
  };

  return (
    <div
      ref={box}
      className="relative -mx-3 mt-3 mb-4 min-h-30 flex-1 overflow-y-auto overflow-x-hidden [scrollbar-width:none] compact:mt-2 compact:mb-2"
    >
      <div ref={room}>
        {/* Every marker is also a button above the line of the whole song. */}
        {/* biome-ignore lint/a11y/useKeyWithClickEvents: the buttons above do the same */}
        <div
          ref={screen}
          role="img"
          aria-label={t("stage.timeline")}
          className="sticky top-0 overflow-hidden"
          onClick={(event) => {
            const flag = flagAt(event);
            if (flag) {
              rescue.goToMarker(flag.marker, tape.markers[flag.marker]?.name ?? "");
            }
          }}
          onMouseMove={(event) => {
            event.currentTarget.style.cursor =
              rescue.canGoToMarker && flagAt(event) ? "pointer" : "default";
          }}
        >
          <div className="absolute inset-x-3 inset-y-0 overflow-hidden rounded-b-panel">
            <canvas
              ref={coming}
              className="absolute top-0 left-0 max-w-none will-change-transform"
            />
            {/* Below the numbers of the bars, which would be drawn twice. */}
            <div
              ref={past}
              className="absolute inset-0 overflow-hidden will-change-transform [clip-path:inset(26px_0_0)]"
            >
              <canvas
                ref={played}
                className="absolute top-0 left-0 max-w-none will-change-transform"
              />
            </div>
          </div>
          <div ref={present} className="absolute inset-y-0 left-3 will-change-transform">
            <span className="absolute inset-y-0 top-2 -left-[1.5px] w-[3px] bg-text" />
            <svg
              className="absolute top-0.5 -left-[9px] fill-text"
              width={18}
              height={12}
              aria-hidden="true"
            >
              <path d="M0 0h18v3l-7.5 9h-3L0 3z" />
            </svg>
          </div>
          <span
            ref={away}
            hidden
            className="absolute top-0.5 rounded-control bg-text px-1.5 text-ink text-xs leading-5"
          />
        </div>
      </div>
    </div>
  );
}
