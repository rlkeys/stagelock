import { type MouseEvent, useEffect, useMemo, useRef, useState } from "react";
import { type EntryStatus, engine, type LiveStatus, type SongWaveform } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { live, output } from "../status.ts";
import { useBeats } from "./NowPlaying.tsx";
import type { Rescue } from "./rescue.ts";
import {
  advance,
  drawTape,
  type Flag,
  type Motion,
  pixelsPerSecond,
  strokes,
  type Tape,
  tapeHeight,
  tempoLane,
} from "./tape.ts";
import { clock } from "./timing.ts";

/** About 30 drawings per second. At 60, they used more than three times the CPU. */
const FRAME_MS = 25;

/** Waveform of a song. `null` while it is not known. */
function useWaveform(entry: EntryStatus): SongWaveform | null {
  const [found, setFound] = useState<{ key: string; waveform: SongWaveform } | null>(null);
  const { id, drawable, seconds } = entry;
  const key = drawable ? `${id} ${seconds}` : null;
  useEffect(() => {
    if (key === null) {
      setFound(null);
      return;
    }
    let wanted = true;
    engine.songWaveform(id).then(
      (waveform) => wanted && setFound({ key, waveform }),
      // The song is gone.
      () => {},
    );
    return () => {
      wanted = false;
    };
  }, [key, id]);
  return found && found.key === key ? found.waveform : null;
}

/** The song passing under a fixed line. Pressing the name of a marker goes to it. */
export function Timeline({ entry, rescue }: { entry: EntryStatus; rescue: Rescue }) {
  const { t, number } = useI18n();
  const box = useRef<HTMLDivElement>(null);
  const room = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const motion = useRef<Motion | null>(null);
  const flags = useRef<Flag[]>([]);
  const grid = useBeats(entry);
  const waveform = useWaveform(entry);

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
      strokes: waveform ? strokes(waveform, tracks, scale) : [],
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
    const [area, inner, surface] = [box.current, room.current, canvas.current];
    const context = surface?.getContext("2d");
    if (!area || !inner || !surface || !context) {
      return;
    }
    const font = getComputedStyle(area).fontFamily;
    let frame = 0;
    let seen: LiveStatus | null = null;
    let drawn = "";
    let last = 0;

    const paint = (at: number) => {
      frame = 0;
      if (at - last < FRAME_MS) {
        schedule();
        return;
      }
      last = at;
      const status = live.get();
      const transport = status?.transport;
      const rate = transport?.sampleRate;
      if (!transport || !rate) {
        motion.current = null;
      } else {
        const position = transport.positionFrames / rate;
        if (transport.state === "playing") {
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

      const seconds = (frame: number) => frame / (rate ?? 1);
      const [width, height] = [area.clientWidth, area.clientHeight];
      const view = {
        width,
        height,
        scroll: area.scrollTop,
        pixelRatio: devicePixelRatio,
        font,
        seconds: Math.min(motion.current?.seconds ?? 0, tape.length),
        landing: typeof transport?.jumpTo === "number" ? seconds(transport.jumpTo) : null,
        section: transport?.section
          ? ([seconds(transport.section[0]), seconds(transport.section[1])] as const)
          : null,
      };
      const key = JSON.stringify(view);
      if (key === drawn || width === 0) {
        return;
      }
      drawn = key;
      const pixels = (size: number) => Math.round(size * devicePixelRatio);
      if (surface.width !== pixels(width) || surface.height !== pixels(height)) {
        surface.width = pixels(width);
        surface.height = pixels(height);
        surface.style.height = `${height}px`;
      }
      inner.style.height = `${tapeHeight(tape, height)}px`;
      flags.current = drawTape(context, tape, view);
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
    const { left = 0, top = 0 } = canvas.current?.getBoundingClientRect() ?? {};
    const [x, y] = [clientX - left, clientY - top];
    // The last one drawn is on top.
    return flags.current.findLast(
      (flag) => x >= flag.left && x <= flag.right && y >= flag.top && y <= flag.bottom,
    );
  };

  return (
    <div
      ref={box}
      className="relative mt-3 mb-4 min-h-30 flex-1 overflow-y-auto overflow-x-hidden [scrollbar-width:none] compact:mt-2 compact:mb-2"
    >
      <div ref={room}>
        {/* Every marker is also a button above the line of the whole song. */}
        <canvas
          ref={canvas}
          role="img"
          aria-label={t("stage.timeline")}
          className="sticky top-0 block w-full"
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
        />
      </div>
    </div>
  );
}
