import { type PointerEvent, useEffect, useEffectEvent, useRef, useState } from "react";
import type { EntryStatus } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { live, sequence, useRunning, useTransport } from "../status.ts";
import { Button } from "../ui.tsx";
import { folderName, gapOf, severityOf } from "../units.ts";
import { Icon } from "./icons.tsx";
import { useReasons } from "./reasons.ts";
import { clock } from "./timing.ts";
import type { SetlistActions } from "./useSetlist.ts";

/** Pixels the pointer has to move before a press becomes a drag. */
const DRAG_START = 4;
/** Distance from the edges of the list where dragging also scrolls it, and how much per frame. */
const EDGE = 30;
const SCROLL_STEP = 8;

const TOOL =
  "grid size-6.5 place-items-center rounded-control enabled:hover:bg-key-up disabled:text-off";

interface Drag {
  id: number;
  /** Where the pointer was pressed, and the scroll of the list at that moment. */
  startY: number;
  startScroll: number;
  y: number;
  height: number;
}

export function Setlist({
  setlist,
  current,
  onSetup,
}: {
  setlist: SetlistActions;
  current: number | null;
  /** `null` while there is another dialog that must not be lost. */
  onSetup: ((id: number) => void) | null;
}) {
  const { t } = useI18n();
  const running = useRunning();
  const reasonsOf = useReasons();
  const ending = usePolled(sequence, ({ ending }) => ending);
  const { songs, selected, select, move } = setlist;
  const [drag, setDrag] = useState<Drag | null>(null);
  /** From here on, the release of the pointer is not a click. */
  const dragged = useRef(false);
  const pressed = useRef<Drag | null>(null);
  const list = useRef<HTMLOListElement>(null);
  const [scroll, setScroll] = useState(0);
  const order = songs.map(({ id }) => id);
  const [first, second] = selected;

  const from = drag ? order.indexOf(drag.id) : -1;
  const offset = drag ? drag.y - drag.startY + scroll - drag.startScroll : 0;
  const to = drag
    ? Math.min(Math.max(from + Math.round(offset / drag.height), 0), order.length - 1)
    : -1;

  const onKeyDown = useEffectEvent((event: KeyboardEvent) => {
    const step = { ArrowUp: -1, ArrowDown: 1 }[event.key];
    if (event.altKey && step && first !== undefined && second === undefined) {
      event.preventDefault();
      move(first, order.indexOf(first) + step);
    }
  });
  useEffect(() => {
    const listener = (event: KeyboardEvent) => onKeyDown(event);
    window.addEventListener("keydown", listener);
    return () => window.removeEventListener("keydown", listener);
  }, []);

  const dragging = drag !== null;
  const scrollAtEdges = useEffectEvent(() => {
    const area = list.current;
    if (!area || !drag) {
      return;
    }
    const { top, bottom } = area.getBoundingClientRect();
    if (drag.y < top + EDGE) {
      area.scrollTop -= SCROLL_STEP;
    } else if (drag.y > bottom - EDGE) {
      area.scrollTop += SCROLL_STEP;
    }
    setScroll(area.scrollTop);
  });
  useEffect(() => {
    if (!dragging) {
      return;
    }
    let frame = requestAnimationFrame(function step() {
      scrollAtEdges();
      frame = requestAnimationFrame(step);
    });
    return () => cancelAnimationFrame(frame);
  }, [dragging]);

  useEffect(() => {
    if (current !== null) {
      list.current?.querySelector("[aria-current]")?.scrollIntoView({ block: "nearest" });
    }
  }, [current]);

  const press = (event: PointerEvent<HTMLLIElement>, id: number) => {
    dragged.current = false;
    const button = event.target instanceof Element && event.target.closest("[data-tool]");
    if (event.button !== 0 || button || !list.current) {
      return;
    }
    const { clientY: y, currentTarget } = event;
    const startScroll = list.current.scrollTop;
    pressed.current = { id, startY: y, startScroll, y, height: currentTarget.offsetHeight };
  };
  const follow = ({ clientY: y, currentTarget, pointerId }: PointerEvent<HTMLLIElement>) => {
    const start = pressed.current;
    if (!start || (!dragged.current && Math.abs(y - start.startY) < DRAG_START)) {
      return;
    }
    if (!dragged.current) {
      dragged.current = true;
      currentTarget.setPointerCapture(pointerId);
      setScroll(start.startScroll);
    }
    setDrag({ ...start, y });
  };
  const release = (accept: boolean) => {
    pressed.current = null;
    if (drag && accept) {
      move(drag.id, to);
      select([drag.id]);
    }
    setDrag(null);
  };

  const choose = (id: number, another: boolean) => {
    if (dragged.current) {
      return;
    }
    if (!another) {
      select([id]);
    } else if (selected.includes(id)) {
      select(selected.filter((other) => other !== id));
    } else {
      select([...selected, id].slice(-2));
    }
  };

  const ready = songs.find(({ id, state }) => id === first && state === "ready");
  const currentIndex = current === null ? -1 : order.indexOf(current);
  const shift = (index: number) => {
    if (index === from) {
      return offset;
    }
    if (index > from && index <= to) {
      return -(drag?.height ?? 0);
    }
    return index < from && index >= to ? (drag?.height ?? 0) : 0;
  };

  return (
    <>
      <ol
        ref={list}
        className="relative min-h-0 flex-1 overflow-y-auto overflow-x-hidden px-2.5 [scrollbar-color:var(--color-off)_transparent] [scrollbar-width:thin]"
      >
        {songs.map((entry, index) => (
          <Song
            key={entry.id}
            entry={entry}
            number={index + 1}
            reasons={reasonsOf(songs, index)}
            isCurrent={entry.id === current}
            isPast={index < currentIndex && entry.id !== ending}
            isSelected={selected.includes(entry.id)}
            showsTools={selected.length === 1 && entry.id === first}
            joins={!dragging && index < songs.length - 1 && entry.settings.atEnd !== "stop"}
            isDragged={index === from}
            moving={dragging}
            offset={dragging ? shift(index) : 0}
            onPointerDown={(event) => press(event, entry.id)}
            onPointerMove={follow}
            onPointerUp={() => release(true)}
            onPointerCancel={() => release(false)}
            onSelect={(another) => choose(entry.id, another)}
            onPlay={() => setlist.goTo(entry.id, true)}
            onSetup={onSetup && (() => onSetup(entry.id))}
          />
        ))}
      </ol>
      <div className="flex flex-wrap gap-2 px-3.5 pt-2.5 pb-3.5 empty:hidden">
        {first !== undefined && second !== undefined && (
          <Button look="main" onClick={() => setlist.swap(first, second)}>
            {t("stage.swap")}
          </Button>
        )}
        {ready && !running && second === undefined && first !== current && (
          <Button onClick={() => setlist.goTo(ready.id, false)}>{t("songs.cue")}</Button>
        )}
        {setlist.undoText && second === undefined && (
          <Button className="max-w-full truncate" onClick={setlist.undo}>
            {setlist.undoText}
          </Button>
        )}
      </div>
    </>
  );
}

function Song({
  entry,
  number,
  reasons,
  isCurrent,
  isPast,
  isSelected,
  showsTools,
  joins,
  isDragged,
  moving,
  offset,
  onSelect,
  onPlay,
  onSetup,
  ...pointer
}: {
  entry: EntryStatus;
  number: number;
  reasons: string[];
  isCurrent: boolean;
  isPast: boolean;
  isSelected: boolean;
  showsTools: boolean;
  /** The next one starts by itself. */
  joins: boolean;
  isDragged: boolean;
  /** Some song is being dragged. */
  moving: boolean;
  offset: number;
  onSelect: (another: boolean) => void;
  onPlay: () => void;
  onSetup: (() => void) | null;
  onPointerDown: (event: PointerEvent<HTMLLIElement>) => void;
  onPointerMove: (event: PointerEvent<HTMLLIElement>) => void;
  onPointerUp: () => void;
  onPointerCancel: () => void;
}) {
  const { t, number: format } = useI18n();
  const { state, settings, seconds } = entry;
  const name = folderName(entry.folder);
  const gap = gapOf(settings);
  const loading = state !== "ready" && "loading" in state ? state.loading.fraction : null;
  const background = isDragged
    ? "z-10 bg-key-up shadow-black/60 shadow-lg"
    : isSelected
      ? "bg-key"
      : isCurrent
        ? "bg-panel"
        : moving
          ? ""
          : "hover:bg-panel";
  const faded = isPast ? "opacity-55" : "";
  /** The length gives way to the buttons. */
  const swap = moving
    ? { length: "", tools: "hidden" }
    : showsTools
      ? { length: "hidden", tools: "flex" }
      : {
          length: "group-focus-within:hidden group-hover:hidden",
          tools: "hidden group-focus-within:flex group-hover:flex",
        };
  return (
    <li
      aria-current={isCurrent || undefined}
      className={`group relative grid h-9.5 select-none grid-cols-[30px_minmax(0,1fr)_auto] items-center gap-1.5 rounded-control pr-2.5 pl-1 compact:h-8.5 ${background} ${moving && !isDragged ? "transition-transform duration-100" : ""}`}
      style={offset ? { transform: `translateY(${offset}px)` } : undefined}
      onDoubleClick={({ target }) => {
        if (!isCurrent && !(target instanceof Element && target.closest("[data-tool]"))) {
          onPlay();
        }
      }}
      {...pointer}
    >
      <span className={`text-center ${isCurrent ? "text-amber" : "text-soft"} ${faded}`}>
        {number}
      </span>
      <button
        type="button"
        aria-pressed={isSelected}
        className={`h-full min-w-0 truncate text-left text-name ${isCurrent ? "font-semibold text-amber" : ""} ${faded}`}
        title={entry.folder}
        onClick={({ ctrlKey, metaKey }) => onSelect(ctrlKey || metaKey)}
      >
        {name}
        {joins && gap !== 0 && (
          <span className="ml-1.5 font-normal text-xs text-soft">
            {t(gap < 0 ? "stage.overlap" : "stage.gap", { seconds: format(Math.abs(gap)) })}
          </span>
        )}
      </button>
      <span className="flex items-center gap-2">
        {reasons.length > 0 && (
          <span
            role="img"
            className="text-alert"
            aria-label={reasons.join("\n")}
            title={reasons.join("\n")}
          >
            <Icon name={severityOf(entry) === "problem" ? "error" : "missing"} />
          </span>
        )}
        <span className={`text-soft ${faded} ${swap.length}`}>
          {loading === null ? seconds !== null && clock(seconds) : `${Math.floor(loading * 100)}%`}
        </span>
        <span className={`-mr-1.5 ${swap.tools}`}>
          {!isCurrent && (
            <button
              type="button"
              data-tool
              className={TOOL}
              title={t("stage.playNow")}
              aria-label={t("stage.playNowOf", { name })}
              onClick={onPlay}
            >
              <Icon name="play" />
            </button>
          )}
          <button
            type="button"
            data-tool
            className={TOOL}
            title={t("stage.setup")}
            aria-label={t("stage.setupOf", { name })}
            disabled={!onSetup}
            onClick={onSetup ?? undefined}
          >
            <Icon name="setup" />
          </button>
        </span>
      </span>
      {joins && (
        <span
          role="img"
          aria-label={t("stage.joined")}
          className="absolute top-7.5 left-4.5 z-1 h-4 w-0.5 rounded-full bg-off compact:top-6.5"
        />
      )}
      {isCurrent && <Progress />}
    </li>
  );
}

function Progress() {
  const part = usePolled(live, ({ transport }) =>
    transport.songFrames ? transport.positionFrames / transport.songFrames : 0,
  );
  const song = useTransport("song");
  return (
    <span className="pointer-events-none absolute right-2.5 bottom-0.75 left-10 h-0.5 rounded-full bg-off">
      <span
        className="block h-full rounded-full bg-amber"
        style={{ width: `${song === null ? 0 : (part ?? 0) * 100}%` }}
      />
    </span>
  );
}
