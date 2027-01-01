import {
  type MouseEvent,
  type PointerEvent,
  useEffect,
  useEffectEvent,
  useMemo,
  useRef,
  useState,
} from "react";
import type { EntryStatus, LiveStatus, SongWaveform } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { live, output } from "../status.ts";
import type { InPlace } from "./InPlace.tsx";
import { dragged, type Grip, isFine, moveItem, type Plan, same } from "./plan.ts";
import type { Rescue } from "./rescue.ts";
import { useSigns } from "./signs.ts";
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
  RULER,
  type Tape,
  tapeHeight,
  tempoLane,
  zoomed,
} from "./tape.ts";
import { clock } from "./timing.ts";

/**
 * Pixels drawn beyond each side of the screen. Drawing everything on every frame used three times
 * the CPU: a long stretch is drawn now and then, and in between it only slides, at the pace of the
 * monitor and by fractions of a pixel.
 */
const BEHIND = 60;
const AHEAD = 800;

/** How long the screen stays where the operator looked before it follows the song again. */
const LOOK_MS = 4000;

/** Pixels the pointer has to move before a press becomes a drag. */
const DRAG_START = 4;

interface Drag {
  flag: Flag;
  startX: number;
  /** Where what is being dragged was. */
  seconds: number;
  grip: Grip;
  /** `null` until it moves. */
  plan: Plan | null;
}

/** Dragging the ruler: along it moves the view, and across it changes the zoom. */
interface Pull {
  /** What stays under the pointer. */
  seconds: number;
  startY: number;
  scale: number;
}

/**
 * The song passing under the line of the present. Pressing the name of a marker goes to it, and
 * the right button edits. Things are only dragged when the song does not move under them.
 */
export function Timeline({
  entry,
  waveform,
  rescue,
  inPlace,
}: {
  entry: EntryStatus;
  waveform: SongWaveform | null;
  rescue: Rescue;
  inPlace: InPlace;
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
  /** Pixels of the song before the left edge of the screen. */
  const before = useRef(0);
  const { song, running, stick, openItem, openMenu } = inPlace;
  const { grid } = song;
  const [drag, setDrag] = useState<Drag | null>(null);
  const plan = drag?.plan ?? inPlace.plan;
  /** Chosen by the operator, in pixels per second. */
  const [zoom, setZoom] = useState<number | null>(null);
  /** Left edge the operator chose to look at, and until when. Otherwise, the song is followed. */
  const look = useRef<{ seconds: number; until: number } | null>(null);
  const pull = useRef<Pull | null>(null);
  /** Where a press has just sent the song: the view must not run away from the pointer. */
  const sent = useRef<number | null>(null);
  /** The position in the last drawing, when the song does not play. */
  const rested = useRef<number | null>(null);
  const repaint = useRef(() => {});
  /** Where a press would act. */
  const guide = useRef<HTMLSpanElement>(null);

  // Each status is a new object, but most of the time nothing here has changed.
  const tracks = JSON.stringify(entry.settings.tracks);
  const shape = useMemo(
    () =>
      waveform
        ? envelope(waveform, JSON.parse(tracks) as EntryStatus["settings"]["tracks"])
        : { perSecond: 1, peaks: [], body: [] },
    [waveform, tracks],
  );
  const { tempo, markers } = plan;
  const { sampleRate } = song;
  const settings = JSON.stringify({ tempo, markers, sampleRate });
  const signs = JSON.stringify(
    useSigns()({ settings: { ...entry.settings, ...plan }, seconds: entry.seconds }),
  );
  const tape = useMemo<Tape>(() => {
    const { tempo, markers, sampleRate } = JSON.parse(settings) as Pick<
      Plan,
      "tempo" | "markers"
    > & {
      sampleRate: number;
    };
    const scale = zoom ?? pixelsPerSecond(grid);
    return {
      length: entry.seconds ?? 0,
      scale,
      grid,
      envelope: shape,
      markers: markers.map(({ name, at }) => ({ name, seconds: at / sampleRate })),
      signs: JSON.parse(signs) as Tape["signs"],
      lane: tempo && grid ? tempoLane(tempo, grid) : null,
      text: {
        change: ({ kind, bpm, signature }) => {
          const value = number(Math.round(bpm * 10) / 10);
          const tempo = kind ? t(`stage.tempo.${kind}`, { bpm: value }) : `${value} BPM`;
          return kind && signature ? `${tempo} · ${signature}` : (signature ?? tempo);
        },
        bar: (bar) => t("stage.bar", { bar }),
        time: clock,
      },
    };
  }, [settings, signs, grid, zoom, shape, entry.seconds, t, number]);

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
      const moved = Math.abs((rested.current ?? seconds) - seconds) > 0.02;
      const expected = sent.current !== null && Math.abs(sent.current - seconds) < 0.02;
      if (
        playing ? rested.current !== null || at > (look.current?.until ?? 0) : moved && !expected
      ) {
        look.current = null;
      }
      rested.current = playing ? null : seconds;
      const farthest = Math.max(0, length * scale - width);
      const hidden = place(
        look.current
          ? Math.min(Math.max(0, look.current.seconds * scale), farthest)
          : hiddenPixels(seconds, scale, length, width),
      );
      const now = place(seconds * scale) - hidden;
      /** Out of the screen, all of it was played or none. */
      const edgeOfPast = Math.min(Math.max(now, 0), width);

      const toSeconds = (frame: number) => frame / (rate ?? 1);
      const landing = typeof transport?.jumpTo === "number" ? toSeconds(transport.jumpTo) : null;
      const section = transport?.section
        ? ([toSeconds(transport.section[0]), toSeconds(transport.section[1])] as const)
        : null;
      const scene = { width, height, scroll: area.scrollTop, pixelRatio, font, landing, section };
      const key = JSON.stringify(scene);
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
        flags.current = drawTape(ahead, tape, { ...scene, width: wide, start, color: COMING });
        drawTape(behind, tape, { ...scene, width: wide, start, color: AMBER });
      }

      slid.current = hidden - start;
      before.current = hidden;
      slide(ahead.canvas, -slid.current);
      // It ends at the present and what is inside stays in place.
      slide(mask, edgeOfPast - width);
      slide(behind.canvas, width - edgeOfPast - slid.current);
      slide(line, now);

      const target = landing === null ? null : landingBar(tape.grid, landing, length);
      const behindIt = target !== null && target.end * scale - hidden < 20;
      const after = target !== null && target.start * scale - hidden > width - 20;
      edge.hidden = !behindIt && !after;
      if (target && !edge.hidden) {
        edge.textContent = tape.text.bar(target.bar + 1);
        edge.style.left = behindIt ? `${EDGE}px` : "auto";
        edge.style.right = behindIt ? "auto" : `${EDGE}px`;
      }
    };
    const schedule = () => {
      frame ||= requestAnimationFrame(paint);
    };

    schedule();
    repaint.current = schedule;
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

  const secondsAt = ({ clientX }: MouseEvent) => {
    const { left = 0 } = screen.current?.getBoundingClientRect() ?? {};
    return (clientX - left - EDGE + before.current) / tape.scale;
  };
  /** Where a flag is, from what is drawn. */
  const placeOf = ({ item: { kind, index }, part }: Flag) => {
    if (kind === "marker") {
      return tape.markers[index]?.seconds;
    }
    if (kind === "tempo") {
      return tape.lane?.changes.find((change) => change.index === index)?.seconds;
    }
    const sign = tape.signs.find(({ item }) => item.kind === kind && item.index === index);
    return part === "end" ? (sign?.end ?? undefined) : sign?.seconds;
  };
  const lookAt = (seconds: number) => {
    look.current = { seconds: Math.max(0, seconds), until: performance.now() + LOOK_MS };
    repaint.current();
  };
  /** From the left edge of the song on the screen. */
  const along = ({ clientX }: { clientX: number }) =>
    clientX - (screen.current?.getBoundingClientRect().left ?? 0) - EDGE;
  const inRuler = ({ clientY }: { clientY: number }) =>
    clientY - (screen.current?.getBoundingClientRect().top ?? 0) < RULER;
  const zoomTo = (from: number, pixels: number, seconds: number, x: number) => {
    const width = (screen.current?.clientWidth ?? 0) - 2 * EDGE;
    const scale = zoomed(from, pixels, tape.length, width);
    setZoom(scale);
    lookAt(seconds - x / scale);
  };
  const onWheel = useEffectEvent((event: WheelEvent) => {
    if (event.ctrlKey) {
      const x = along(event);
      zoomTo(tape.scale, -event.deltaY / 3, (x + before.current) / tape.scale, x);
    } else if (event.shiftKey && box.current) {
      // The waveform and the tempo, when the window is short.
      box.current.scrollTop += event.deltaY || event.deltaX;
    } else {
      lookAt((before.current + event.deltaX + event.deltaY) / tape.scale);
    }
  });
  useEffect(() => {
    const view = screen.current;
    const listener = (event: WheelEvent) => {
      // Otherwise Ctrl would zoom the whole screen.
      event.preventDefault();
      onWheel(event);
    };
    view?.addEventListener("wheel", listener, { passive: false });
    return () => view?.removeEventListener("wheel", listener);
  }, []);
  const showGuide = (event: MouseEvent | null) => {
    const element = guide.current;
    if (element) {
      element.hidden = !event || running || inRuler(event);
      if (event && !element.hidden) {
        const x = stick(secondsAt(event), isFine(event)) * tape.scale - before.current;
        element.style.transform = `translate3d(${x}px, 0, 0)`;
      }
    }
  };
  const onPointerDown = (event: PointerEvent<HTMLElement>) => {
    if (event.button !== 0) {
      return;
    }
    if (inRuler(event)) {
      event.currentTarget.setPointerCapture(event.pointerId);
      pull.current = { seconds: secondsAt(event), startY: event.clientY, scale: tape.scale };
      return;
    }
    const flag = flagAt(event);
    if (flag) {
      event.currentTarget.setPointerCapture(event.pointerId);
      const [x, seconds] = [event.clientX, placeOf(flag) ?? 0];
      const grip = { x, seconds, shown: seconds, fine: false };
      setDrag({ flag, startX: x, seconds, grip, plan: null });
    } else if (!running) {
      // While it plays, this would be a jump: those only come from what is meant for them.
      const target = stick(secondsAt(event), isFine(event));
      sent.current = target;
      lookAt(before.current / tape.scale);
      void rescue.goTo(Math.round(target * (live.get()?.transport.sampleRate ?? 0)));
    }
  };
  const onPointerMove = (event: PointerEvent<HTMLElement>) => {
    if (pull.current) {
      const { seconds, startY, scale } = pull.current;
      zoomTo(scale, event.clientY - startY, seconds, along(event));
      return;
    }
    showGuide(drag ? null : event);
    if (!drag) {
      if (inRuler(event)) {
        event.currentTarget.style.cursor = "zoom-in";
        return;
      }
      const flag = flagAt(event);
      const goes = flag?.item.kind === "marker" && rescue.canGoToMarker;
      event.currentTarget.style.cursor =
        flag && !running && flag.part !== "whole" ? "ew-resize" : goes ? "pointer" : "default";
      return;
    }
    const distance = event.clientX - drag.startX;
    if (!running && (drag.plan || Math.abs(distance) >= DRAG_START)) {
      const { item, part } = drag.flag;
      const grip = dragged(drag.grip, event.clientX, tape.scale, isFine(event), stick);
      const moved = moveItem(inPlace.plan, item, part, grip.shown, song);
      // Where it cannot be, it stays in the last place where it could.
      const next = moved === inPlace.plan ? (drag.plan ?? moved) : moved;
      const isSame = drag.plan !== null && same(next, drag.plan);
      setDrag({ ...drag, grip, plan: isSame ? drag.plan : next });
    }
  };
  const onPointerUp = () => {
    pull.current = null;
    if (drag?.plan) {
      inPlace.apply(drag.plan);
    } else if (drag?.flag.item.kind === "marker") {
      const { index } = drag.flag.item;
      if (!running) {
        // The second press of a double click must find it in the same place.
        sent.current = drag.seconds;
        lookAt(before.current / tape.scale);
      }
      rescue.goToMarker(index, tape.markers[index]?.name ?? "");
    }
    setDrag(null);
  };

  return (
    <div
      ref={box}
      className="relative -mx-3 mt-3 mb-4 min-h-30 flex-1 overflow-y-auto overflow-x-hidden [scrollbar-width:none] compact:mt-2 compact:mb-2"
    >
      <div ref={room}>
        <div
          ref={screen}
          role="img"
          aria-label={t("stage.timeline")}
          className="sticky top-0 touch-none overflow-hidden"
          onPointerDown={onPointerDown}
          onPointerMove={onPointerMove}
          onPointerUp={onPointerUp}
          onPointerCancel={() => {
            pull.current = null;
            setDrag(null);
          }}
          onPointerLeave={() => showGuide(null)}
          onDoubleClick={(event) => {
            if (inRuler(event)) {
              look.current = null;
              setZoom(null);
              repaint.current();
              return;
            }
            const flag = flagAt(event);
            if (flag && !running) {
              openItem(flag.item);
            }
          }}
          onContextMenu={(event) => {
            event.preventDefault();
            const item = flagAt(event)?.item ?? null;
            const { clientX: x, clientY: y } = event;
            openMenu({ x, y, seconds: secondsAt(event), item });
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
          <span
            ref={guide}
            hidden
            className="pointer-events-none absolute top-6.5 bottom-0 left-3 w-px bg-text/40"
          />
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
