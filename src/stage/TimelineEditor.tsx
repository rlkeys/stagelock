import {
  type MouseEvent,
  type PointerEvent,
  type ReactNode,
  useEffect,
  useEffectEvent,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { type EntryStatus, engine, type TempoChange } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { usePreference } from "../preferences.ts";
import { live, useRunning } from "../status.ts";
import { Button, pressProps, Select, useActions } from "../ui.tsx";
import { folderName } from "../units.ts";
import { Dialog } from "./Dialog.tsx";
import { Icon, type IconName } from "./icons.tsx";
import { useBeats } from "./NowPlaying.tsx";
import { Position, Properties } from "./PlanFields.tsx";
import { type MenuPlace, PlanMenu } from "./PlanMenu.tsx";
import {
  type Addable,
  addItem,
  changeSeconds,
  hasLooseRepeat,
  type Item,
  linesOf,
  moveItem,
  overlapOf,
  type Part,
  type Plan,
  rateOf,
  removeItem,
  SNAPS,
  type Song,
  same,
  snapTo,
} from "./plan.ts";
import {
  COMING,
  drawTape,
  envelope,
  markerTone,
  pixelsPerSecond,
  RULER,
  type Tape,
  tempoLane,
  zoomed,
} from "./tape.ts";
import { clock } from "./timing.ts";
import { canChange, heardAt, usePlan, usePlanKeys } from "./usePlan.ts";
import { useWaveform } from "./waveform.ts";

/** Closer than on the stage would not show more of the waveform, which has 50 peaks per second. */
const MAX_SCALE = 160;
/** At first, compared with the stage: here the shape of the song matters more. */
const FIRST_ZOOM = 0.4;
const ZOOM_STEP = 1.5;
/** Pixels the pointer has to move before a press becomes a drag. */
const DRAG_START = 4;
/** Room for the names at the end of the song. */
const AFTER = 80;

interface Drag {
  item: Item;
  part: Part;
  /** Where the pointer was pressed, along the song. */
  startX: number;
  /** Where what is being dragged was. */
  seconds: number;
  moved: boolean;
  plan: Plan;
}

/** Prepares what happens along a song: markers, stops, repeated sections and tempo. */
export function TimelineEditor({
  entry,
  isCurrent,
  onSettings,
  onClose,
}: {
  entry: EntryStatus | undefined;
  /** The one in the engine. */
  isCurrent: boolean;
  onSettings: () => void;
  onClose: () => void;
}) {
  const { t } = useI18n();
  if (!entry) {
    return null;
  }
  return (
    <Dialog
      large
      title={t("editor.titleOf", { name: folderName(entry.folder) })}
      hint={entry.folder}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onSettings}>{t("editor.settings")}</Button>
          <Button look="main" className="ml-auto" onClick={onClose}>
            {t("setup.done")}
          </Button>
        </>
      }
    >
      {entry.seconds === null ? (
        <p className="text-soft">{t("editor.loading")}</p>
      ) : (
        <Editor entry={entry} length={entry.seconds} isCurrent={isCurrent} />
      )}
    </Dialog>
  );
}

function Editor({
  entry,
  length,
  isCurrent,
}: {
  entry: EntryStatus;
  length: number;
  isCurrent: boolean;
}) {
  const { t } = useI18n();
  const { run } = useActions();
  const running = useRunning() && isCurrent;
  const grid = useBeats(entry);
  const song: Song = { sampleRate: rateOf(entry.settings), length, grid };
  const { plan: saved, apply, undo } = usePlan(entry);

  const [snap, setSnap] = usePreference("snap", SNAPS);
  const lines = useMemo(() => linesOf({ sampleRate: 1, length, grid }, snap), [length, grid, snap]);
  const [selected, setSelected] = useState<Item | null>(null);
  const [drag, setDrag] = useState<Drag | null>(null);
  const plan = drag?.plan ?? saved;
  /** Where something new goes. The song in the engine has its own position. */
  const [cursor, setCursor] = useState(0);

  const [zoom, setZoom] = useState<number | null>(null);
  const [width, setWidth] = useState(0);
  const fit = width > 0 ? Math.max((width - AFTER) / length, 0.1) : 1;
  const limit = (scale: number) => Math.min(Math.max(scale, fit), Math.max(MAX_SCALE, fit));
  const scale = limit(zoom ?? pixelsPerSecond(grid) * FIRST_ZOOM);
  const area = useRef<HTMLDivElement>(null);
  /** What stays in place when the zoom changes. */
  const anchor = useRef<{ seconds: number; x: number } | null>(null);

  const place = usePolled(live, ({ transport }) =>
    isCurrent && transport.sampleRate ? transport.positionFrames / transport.sampleRate : null,
  );
  const position = Math.min(place ?? cursor, length);

  const changeZoom = (by: number, x?: number) => {
    const { scrollLeft = 0 } = area.current ?? {};
    const present = position * scale - scrollLeft;
    const kept = x ?? (present >= 0 && present <= width ? present : width / 2);
    anchor.current = { seconds: (scrollLeft + kept) / scale, x: kept };
    setZoom(limit(scale * by));
  };
  const shown = useRef(false);
  useLayoutEffect(() => {
    const view = area.current;
    if (!view || width === 0) {
      return;
    }
    if (anchor.current) {
      view.scrollLeft = anchor.current.seconds * scale - anchor.current.x;
      anchor.current = null;
    } else if (!shown.current && (grid || !entry.settings.tempo)) {
      shown.current = true;
      view.scrollLeft = position * scale - width / 3;
    }
  }, [scale, width, grid, entry.settings.tempo, position]);

  // The screen follows the song, a page at a time: what is being edited stays still.
  useEffect(() => {
    const view = area.current;
    if (view && running && !drag) {
      const x = position * scale - view.scrollLeft;
      if (x < 0 || x > view.clientWidth - 20) {
        view.scrollLeft = position * scale - view.clientWidth * 0.1;
      }
    }
  }, [position, scale, running, drag]);

  const onWheel = useEffectEvent((event: WheelEvent) => {
    const view = area.current;
    if (!view || event.deltaY === 0) {
      return;
    }
    // Otherwise the WebView would zoom the whole screen.
    event.preventDefault();
    if (event.ctrlKey) {
      const by = event.deltaY < 0 ? ZOOM_STEP : 1 / ZOOM_STEP;
      changeZoom(by, event.clientX - view.getBoundingClientRect().left);
    } else {
      view.scrollLeft += event.deltaY;
    }
  });
  useEffect(() => {
    const view = area.current;
    if (!view) {
      return;
    }
    const listener = (event: WheelEvent) => onWheel(event);
    view.addEventListener("wheel", listener, { passive: false });
    const resized = new ResizeObserver(() => setWidth(view.clientWidth));
    resized.observe(view);
    return () => {
      view.removeEventListener("wheel", listener);
      resized.disconnect();
    };
  }, []);

  const goTo = (seconds: number) => {
    const target = Math.min(Math.max(snapTo(seconds, lines), 0), length);
    setSelected(null);
    if (!isCurrent) {
      setCursor(target);
    } else if (!running) {
      void run(async () => {
        const { transport } = await engine.liveStatus();
        if (transport.song !== null && transport.sampleRate) {
          await engine.seek(transport.song, Math.round(target * transport.sampleRate));
          await live.refresh();
        }
      });
    }
  };

  const markerName = `${t("editor.marker")} ${plan.markers.length + 1}`;
  const addAt = (kind: Addable, seconds: number) => {
    const added = addItem(plan, kind, snapTo(seconds, lines), song, markerName);
    if (added) {
      setSelected(added.item);
      apply(added.plan);
    }
  };
  const add = (kind: Addable) => addAt(kind, isCurrent ? heardAt() : position);
  const remove = () => {
    if (selected && canChange(selected.kind, running)) {
      setSelected(null);
      apply(removeItem(plan, selected));
    }
  };

  usePlanKeys(true, running, {
    add,
    undo: () => {
      setSelected(null);
      undo?.();
    },
    remove,
  });
  const [menu, setMenu] = useState<MenuPlace | null>(null);
  const openMenu = (event: MouseEvent, item: Item | null) => {
    event.preventDefault();
    event.stopPropagation();
    const left = area.current?.getBoundingClientRect().left ?? 0;
    const x = event.clientX - left + (area.current?.scrollLeft ?? 0);
    const seconds = Math.min(Math.max(snapTo(x / scale, lines), 0), length);
    setSelected(item);
    setMenu({ x: event.clientX, y: event.clientY, seconds, item });
  };

  const along = (event: PointerEvent) => event.clientX + (area.current?.scrollLeft ?? 0);
  /** To press, select and drag something of the timeline. */
  const handle = (item: Item, part: Part, seconds: number) => ({
    onPointerDown: (event: PointerEvent<HTMLElement>) => {
      if (event.button !== 0) {
        return;
      }
      event.stopPropagation();
      setSelected(item);
      if (canChange(item.kind, running)) {
        event.currentTarget.setPointerCapture(event.pointerId);
        setDrag({ item, part, startX: along(event), seconds, moved: false, plan: saved });
      }
    },
    onPointerMove: (event: PointerEvent) => {
      if (!drag) {
        return;
      }
      const distance = along(event) - drag.startX;
      if (drag.moved || Math.abs(distance) >= DRAG_START) {
        // The first beat is where the bars come from: it cannot stick to them.
        const free = item.kind === "tempo" && item.index === 0;
        const target = snapTo(drag.seconds + distance / scale, free ? null : lines);
        const plan = moveItem(saved, drag.item, drag.part, target, song);
        // Where it cannot be, it stays in the last place where it could.
        setDrag({ ...drag, moved: true, plan: plan === saved ? drag.plan : plan });
      }
    },
    onPointerUp: () => {
      if (drag?.moved && !same(drag.plan, saved)) {
        apply(drag.plan);
      }
      setDrag(null);
    },
    onPointerCancel: () => setDrag(null),
    onClick: () => setSelected(item),
    onContextMenu: (event: MouseEvent) => openMenu(event, item),
  });

  const isSelected = ({ kind, index }: Item) => selected?.kind === kind && selected.index === index;
  const needsTempo = grid ? undefined : t("editor.needsTempo");
  const overlap = overlapOf(plan.atEnd);
  const nextAt = Math.max(0, length - (overlap ?? 0) / song.sampleRate);
  /** What shares a line: the stops and where the next song starts. */
  const points = plan.actions.flatMap((action) =>
    "stop" in action ? [action.stop.at / song.sampleRate] : [],
  );
  if (overlap) {
    points.push(nextAt);
  }

  return (
    <>
      <div className="flex shrink-0 flex-wrap items-center gap-2">
        <span className="text-soft">{t("editor.add")}</span>
        <Button title={t("editor.markerHint")} {...pressProps(() => add("marker"))}>
          {t("editor.marker")}
        </Button>
        <Button title={t("editor.stopHint")} disabled={running} onClick={() => add("stop")}>
          {t("editor.stop")}
        </Button>
        <Button title={t("editor.repeatHint")} disabled={running} onClick={() => add("repeat")}>
          {t("editor.repeat")}
        </Button>
        <Button
          title={needsTempo ?? t("editor.tempoHint")}
          disabled={running || !grid}
          onClick={() => add("tempo")}
        >
          {t("editor.tempo")}
        </Button>
        <Button title={t("editor.nextHint")} onClick={() => add("next")}>
          {t("editor.next")}
        </Button>
        <span className="ml-auto text-soft">{t("editor.snap")}</span>
        <Select
          aria-label={t("editor.snap")}
          title={needsTempo}
          disabled={!grid}
          value={snap}
          onChange={({ target }) =>
            setSnap(SNAPS.find((snap) => snap === target.value) ?? SNAPS[0])
          }
        >
          {SNAPS.map((snap) => (
            <option key={snap} value={snap}>
              {t(`editor.snap.${snap}`)}
            </option>
          ))}
        </Select>
        <Tool icon="farther" text={t("editor.farther")} onPress={() => changeZoom(1 / ZOOM_STEP)} />
        <Tool icon="closer" text={t("editor.closer")} onPress={() => changeZoom(ZOOM_STEP)} />
        <Tool
          icon="undo"
          text={t("editor.undo")}
          onPress={
            undo &&
            (() => {
              setSelected(null);
              undo();
            })
          }
        />
      </div>

      {menu && (
        <PlanMenu
          place={menu}
          song={song}
          running={running}
          snap={snap}
          onSnap={setSnap}
          onAdd={(kind) => addAt(kind, menu.seconds)}
          // What is selected is edited right below.
          onEdit={null}
          onDelete={remove}
          onUndo={undo}
          onClose={() => setMenu(null)}
        />
      )}
      {/* biome-ignore lint/a11y/noStaticElementInteractions: the keys and the buttons above do the same */}
      <div
        ref={area}
        onContextMenu={(event) => openMenu(event, null)}
        className="relative min-h-52 flex-1 overflow-x-auto overflow-y-hidden rounded-panel bg-ink [scrollbar-color:var(--color-off)_transparent] [scrollbar-width:thin]"
      >
        <div className="relative h-full" style={{ width: length * scale + AFTER }}>
          <Strip
            entry={entry}
            plan={plan}
            song={song}
            scale={scale}
            area={area}
            width={width}
            onPress={(x) => goTo(x / scale)}
            onPull={(from, pixels, seconds, x) => {
              const next = limit(zoomed(from, pixels, length, width));
              anchor.current = { seconds, x };
              setZoom(next);
              if (next === scale && area.current) {
                area.current.scrollLeft = seconds * scale - x;
              }
            }}
          />

          {plan.markers.map(({ name, at }, index) => {
            const item: Item = { kind: "marker", index };
            const seconds = at / song.sampleRate;
            return (
              <Chip
                // biome-ignore lint/suspicious/noArrayIndexKey: a marker is its place in the list
                key={index}
                lane="top-0"
                left={seconds * scale}
                room={roomAfter(
                  seconds,
                  plan.markers.map(({ at }) => at / song.sampleRate),
                  scale,
                )}
                color={markerTone(name)}
                selected={isSelected(item)}
                {...handle(item, "whole", seconds)}
              >
                {name}
              </Chip>
            );
          })}

          {plan.actions.map((action, index) => {
            const item: Item = { kind: "action", index };
            if ("stop" in action) {
              const seconds = action.stop.at / song.sampleRate;
              return (
                <Chip
                  // biome-ignore lint/suspicious/noArrayIndexKey: an action is its place in the list
                  key={index}
                  lane="top-6.5"
                  left={seconds * scale}
                  room={roomAfter(seconds, points, scale)}
                  color="var(--color-alert)"
                  selected={isSelected(item)}
                  {...handle(item, "whole", seconds)}
                >
                  {t("stage.sign.stop")}
                </Chip>
              );
            }
            const { start, end, passes } = action.repeat;
            const [from, to] = [start / song.sampleRate, end / song.sampleRate];
            return (
              <Section
                // biome-ignore lint/suspicious/noArrayIndexKey: an action is its place in the list
                key={index}
                left={from * scale}
                width={(to - from) * scale}
                selected={isSelected(item)}
                start={handle(item, "start", from)}
                end={handle(item, "end", to)}
                whole={handle(item, "whole", from)}
              >
                {passes ? t("stage.sign.repeat", { passes }) : t("stage.sign.hold")}
              </Section>
            );
          })}

          {overlap && (
            <Chip
              lane="top-6.5"
              left={nextAt * scale}
              room={roomAfter(nextAt, points, scale)}
              color="var(--color-mint)"
              selected={isSelected({ kind: "next", index: 0 })}
              {...handle({ kind: "next", index: 0 }, "whole", nextAt)}
            >
              {t("stage.sign.next")}
            </Chip>
          )}

          {plan.tempo?.changes.map((change, index, changes) => {
            const item: Item = { kind: "tempo", index };
            const seconds = plan.tempo && changeSeconds(plan.tempo, index, song);
            if (seconds === null) {
              return null;
            }
            const following = plan.tempo && changeSeconds(plan.tempo, index + 1, song);
            const next = index + 1 < changes.length ? following : null;
            return (
              <Chip
                // biome-ignore lint/suspicious/noArrayIndexKey: a change is its place in the list
                key={index}
                lane="bottom-0"
                left={seconds * scale}
                room={next === null ? undefined : (next - seconds) * scale}
                color="var(--color-soft)"
                selected={isSelected(item)}
                {...handle(item, "whole", seconds)}
              >
                <TempoText change={change} previous={changes[index - 1]} />
              </Chip>
            );
          })}

          <span
            className="pointer-events-none absolute top-19.5 bottom-7 -ml-px w-0.5 bg-text"
            style={{ left: position * scale }}
          />
        </div>
      </div>

      {!drag && hasLooseRepeat(plan, song) && (
        <p className="shrink-0 text-alert">{t("editor.looseRepeat")}</p>
      )}
      <div className="flex min-h-9 shrink-0 flex-wrap items-center gap-2">
        {selected ? (
          <Properties
            key={`${selected.kind} ${selected.index}`}
            item={selected}
            plan={plan}
            song={song}
            disabled={!canChange(selected.kind, running)}
            focus={!running}
            onChange={apply}
            onDelete={remove}
          />
        ) : (
          <>
            <Position song={song} seconds={position} />
            <span className="text-soft">
              {t(
                running
                  ? "editor.hint.playing"
                  : isCurrent
                    ? "editor.hint.current"
                    : "editor.hint.other",
              )}
            </span>
          </>
        )}
      </div>
    </>
  );
}

/** Pixels up to the next of these places, so that names never cover each other. */
function roomAfter(seconds: number, others: number[], scale: number): number | undefined {
  const next = Math.min(...others.filter((other) => other > seconds));
  return Number.isFinite(next) ? (next - seconds) * scale : undefined;
}

/** The waveform, the bars and the tempo. It only draws what is on the screen. */
function Strip({
  entry,
  plan,
  song: { grid, length },
  scale,
  area,
  width,
  onPress,
  onPull,
}: {
  entry: EntryStatus;
  plan: Plan;
  song: Song;
  scale: number;
  area: { current: HTMLDivElement | null };
  width: number;
  /** In pixels of the song. */
  onPress: (x: number) => void;
  /** The ruler is dragged: `seconds` stays at `x`, and across it changes the zoom. */
  onPull: (scale: number, pixels: number, seconds: number, x: number) => void;
}) {
  const { t } = useI18n();
  const canvas = useRef<HTMLCanvasElement>(null);
  const pull = useRef<{ seconds: number; startY: number; scale: number } | null>(null);
  const waveform = useWaveform(entry);
  const tracks = JSON.stringify(entry.settings.tracks);
  const shape = useMemo(
    () =>
      waveform
        ? envelope(waveform, JSON.parse(tracks) as EntryStatus["settings"]["tracks"])
        : { perSecond: 1, peaks: [], body: [] },
    [waveform, tracks],
  );
  const tempo = JSON.stringify(plan.tempo);
  const tape = useMemo<Tape>(() => {
    const map = JSON.parse(tempo) as Plan["tempo"];
    const lane = map && grid ? tempoLane(map, grid) : null;
    return {
      length,
      scale,
      grid,
      envelope: shape,
      // They are drawn over it, to be pressed and dragged.
      markers: [],
      signs: [],
      lane: lane && { ...lane, changes: [] },
      text: { change: () => "", bar: String, time: clock },
    };
  }, [length, scale, grid, shape, tempo]);

  useLayoutEffect(() => {
    const [layer, view] = [canvas.current, area.current];
    const g = layer?.getContext("2d");
    if (!layer || !view || !g || width === 0) {
      return;
    }
    const font = getComputedStyle(view).fontFamily;
    let frame = 0;
    const paint = () => {
      frame = 0;
      const height = layer.parentElement?.clientHeight ?? 0;
      const [wide, tall] = [width, height].map((size) => Math.round(size * devicePixelRatio));
      if (layer.width !== wide || layer.height !== tall) {
        layer.width = wide ?? 0;
        layer.height = tall ?? 0;
        layer.style.width = `${width}px`;
        layer.style.height = `${height}px`;
      }
      drawTape(g, tape, {
        width,
        height,
        scroll: 0,
        pixelRatio: devicePixelRatio,
        font,
        start: view.scrollLeft,
        color: COMING,
        landing: null,
        section: null,
      });
    };
    const schedule = () => {
      frame ||= requestAnimationFrame(paint);
    };
    paint();
    view.addEventListener("scroll", schedule);
    const resized = new ResizeObserver(schedule);
    resized.observe(view);
    return () => {
      cancelAnimationFrame(frame);
      view.removeEventListener("scroll", schedule);
      resized.disconnect();
    };
  }, [tape, area, width]);

  return (
    <div
      role="img"
      aria-label={t("editor.strip")}
      title={t("editor.strip")}
      className="absolute inset-x-0 top-19.5 bottom-7"
      onPointerDown={(event) => {
        const { left, top } = event.currentTarget.getBoundingClientRect();
        if (event.button !== 0) {
          return;
        }
        if (event.clientY - top < RULER) {
          event.currentTarget.setPointerCapture(event.pointerId);
          const seconds = (event.clientX - left) / scale;
          pull.current = { seconds, startY: event.clientY, scale };
        } else {
          onPress(event.clientX - left);
        }
      }}
      onPointerMove={(event) => {
        if (pull.current) {
          const { seconds, startY, scale } = pull.current;
          const x = event.clientX - (area.current?.getBoundingClientRect().left ?? 0);
          onPull(scale, event.clientY - startY, seconds, x);
        }
      }}
      onPointerUp={() => {
        pull.current = null;
      }}
      onPointerCancel={() => {
        pull.current = null;
      }}
    >
      <canvas ref={canvas} className="sticky left-0 block" />
    </div>
  );
}

type Handle = Pick<
  React.ComponentProps<"button">,
  | "onPointerDown"
  | "onPointerMove"
  | "onPointerUp"
  | "onPointerCancel"
  | "onClick"
  | "onContextMenu"
>;

/** The name of a point, with a line along the whole timeline. */
function Chip({
  lane,
  left,
  room,
  color,
  selected,
  children,
  ...handle
}: Handle & {
  lane: string;
  left: number;
  /** Pixels until the next one. */
  room?: number | undefined;
  color: string;
  selected: boolean;
  children: ReactNode;
}) {
  return (
    <>
      <span
        className={`pointer-events-none absolute top-0 bottom-0 ${selected ? "w-0.5" : "w-px opacity-70"}`}
        style={{ left, backgroundColor: color }}
      />
      <button
        type="button"
        aria-pressed={selected}
        className={`absolute ${lane} h-6 min-w-3 cursor-ew-resize touch-none truncate rounded-r-control px-2 text-left font-semibold text-ink text-xs ${selected ? "z-1 outline-2 outline-text" : ""}`}
        style={{
          left,
          backgroundColor: color,
          maxWidth: room === undefined ? undefined : Math.max(room - 2, 12),
        }}
        {...handle}
      >
        {children}
      </button>
    </>
  );
}

/** A repeated section: its ends move apart, and the middle moves it whole. */
function Section({
  left,
  width,
  selected,
  start,
  end,
  whole,
  children,
}: {
  left: number;
  width: number;
  selected: boolean;
  start: Handle;
  end: Handle;
  whole: Handle;
  children: ReactNode;
}) {
  const edge = "absolute inset-y-0 w-2.5 cursor-ew-resize touch-none bg-ink/35";
  return (
    <>
      <span
        className="pointer-events-none absolute top-13 bottom-7 border-amber border-x bg-amber/10"
        style={{ left, width }}
      />
      <div
        className={`absolute top-13 h-6 overflow-hidden rounded-control bg-amber text-ink ${selected ? "z-1 outline-2 outline-text" : ""}`}
        style={{ left, width: Math.max(width, 12) }}
      >
        <button
          type="button"
          aria-pressed={selected}
          className="size-full cursor-grab touch-none truncate px-3.5 text-left font-semibold text-xs"
          {...whole}
        >
          {children}
        </button>
        <span className={`${edge} left-0`} {...(start as React.ComponentProps<"span">)} />
        <span className={`${edge} right-0`} {...(end as React.ComponentProps<"span">)} />
      </div>
    </>
  );
}

function TempoText({
  change: { bpm, beats, unit, gradual },
  previous,
}: {
  change: TempoChange;
  previous: TempoChange | undefined;
}) {
  const { number } = useI18n();
  const signature = previous?.beats !== beats || previous.unit !== unit;
  return (
    <>
      {number(bpm)}
      {signature && ` · ${beats}/${unit}`}
      {gradual && " →"}
    </>
  );
}

function Tool({
  icon,
  text,
  onPress,
}: {
  icon: IconName;
  text: string;
  /** `null`: there is nothing to do. */
  onPress: (() => void) | null;
}) {
  return (
    <button
      type="button"
      className="grid size-7 place-items-center rounded-control enabled:hover:bg-key-up disabled:text-off"
      title={text}
      aria-label={text}
      disabled={!onPress}
      onClick={onPress ?? undefined}
    >
      <Icon name={icon} />
    </button>
  );
}
