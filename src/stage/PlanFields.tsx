import { useEffect, useEffectEvent, useState } from "react";
import type { Action, TempoChange } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { Button, NumberInput, Select } from "../ui.tsx";
import {
  barAt,
  canRemove,
  changeSeconds,
  type Item,
  moveItem,
  overlapOf,
  type Part,
  type Plan,
  type Song,
  secondsAt,
  tidyChanges,
} from "./plan.ts";
import { clock } from "./timing.ts";

const UNITS = [1, 2, 4, 8, 16];
const PASSES = [2, 3, 4, 5, 6, 7, 8, 12, 16];

const exactTime = (seconds: number) =>
  `${clock(seconds)}${(seconds % 1).toFixed(2).replace("1.00", "0.99").slice(1)}`;

export function Position({ song, seconds }: { song: Song; seconds: number }) {
  const { t } = useI18n();
  const place = barAt(song, seconds);
  return (
    <span className="min-w-36">
      {place &&
        `${t("stage.bar", { bar: place.bar + 1 })}, ${t("editor.beat")} ${place.beat + 1} · `}
      {exactTime(seconds)}
    </span>
  );
}

/** Sent when the field is left, by Enter too, and when it goes away. */
function Field({
  label,
  value,
  valid,
  text = false,
  focus = false,
  className = "",
  disabled,
  onCommit,
  onDone,
}: {
  label: string;
  value: string;
  valid: (typed: string) => boolean;
  /** Not a number. */
  text?: boolean;
  /** Ready to type over what is there. */
  focus?: boolean;
  className?: string;
  disabled: boolean;
  onCommit: (typed: string) => void;
  /** Enter closes what the field is in, which sends it. */
  onDone?: (() => void) | undefined;
}) {
  const [typed, setTyped] = useState<string | null>(null);
  const wrong = typed !== null && !valid(typed);
  const commit = () => {
    if (typed !== null && typed !== value && !wrong) {
      onCommit(typed);
    }
    setTyped(null);
  };
  const commitLast = useEffectEvent(commit);
  useEffect(() => () => commitLast(), []);
  return (
    <NumberInput
      type={text ? "text" : "number"}
      ref={(input) => {
        if (focus && input && !input.dataset.seen) {
          input.dataset.seen = "true";
          input.select();
        }
      }}
      aria-label={label}
      disabled={disabled}
      className={`${wrong ? "text-alert" : ""} ${className}`}
      value={typed ?? value}
      onChange={({ target }) => setTyped(target.value)}
      onBlur={commit}
      onKeyDown={(event) => {
        if (event.key === "Enter" && !(onDone && wrong)) {
          onDone ? onDone() : event.currentTarget.blur();
        }
      }}
    />
  );
}

const isNumber = (from: number, to: number) => (typed: string) =>
  typed.trim() !== "" && Number(typed) >= from && Number(typed) <= to;
const isWhole = (from: number, to: number) => (typed: string) =>
  isNumber(from, to)(typed) && Number.isInteger(Number(typed));

/** A place in the song, in bars or, without them, in seconds. */
function PlaceFields({
  label,
  song,
  seconds,
  disabled,
  onChange,
}: {
  /** The first beat is always in seconds: the bars start from it. */
  label: "at" | "from" | "until" | "firstBeat";
  song: Song;
  seconds: number;
  disabled: boolean;
  onChange: (seconds: number) => void;
}) {
  const { t } = useI18n();
  const place = label === "firstBeat" ? null : barAt(song, seconds);
  if (label === "firstBeat" || !place) {
    return (
      <div className="flex items-center gap-2">
        <span className="text-soft">{t(`editor.${label}`)}</span>
        <Field
          label={t(`editor.${label}`)}
          value={String(Number(seconds.toFixed(3)))}
          valid={isNumber(0, song.length)}
          disabled={disabled}
          onCommit={(typed) => onChange(Number(typed))}
        />
        <span className="text-soft">{t("setup.seconds")}</span>
      </div>
    );
  }
  const { bar, beat } = place;
  const target = (bar: number, beat: number) => secondsAt(song, bar, beat);
  const change = (seconds: number | null) => seconds !== null && onChange(seconds);
  return (
    <div className="flex items-center gap-2">
      <span className="text-soft">{t(`editor.${label}.bar`)}</span>
      <Field
        label={t(`editor.${label}.bar`)}
        className="w-13!"
        value={String(bar + 1)}
        valid={(typed) => target(Number(typed) - 1, 0) !== null}
        disabled={disabled}
        // Another bar may not have as many beats.
        onCommit={(typed) =>
          change(target(Number(typed) - 1, beat) ?? target(Number(typed) - 1, 0))
        }
      />
      <span className="text-soft">{t("editor.beat")}</span>
      <Field
        label={`${t(`editor.${label}.bar`)} ${bar + 1}, ${t("editor.beat")}`}
        className="w-11!"
        value={String(beat + 1)}
        valid={(typed) => target(bar, Number(typed) - 1) !== null}
        disabled={disabled}
        onCommit={(typed) => change(target(bar, Number(typed) - 1))}
      />
      <span className="text-soft">({exactTime(seconds)})</span>
    </div>
  );
}

/** What can be changed in what is selected. */
export function Properties({
  item,
  plan,
  song,
  disabled,
  focus,
  onChange,
  onDelete,
  onDone,
}: {
  item: Item;
  plan: Plan;
  song: Song;
  disabled: boolean;
  /** The keyboard is free: the song is not playing. */
  focus: boolean;
  onChange: (plan: Plan) => void;
  /** Without it, whoever shows this has its own button. */
  onDelete?: () => void;
  /** In a dialog of its own, closes it. */
  onDone?: () => void;
}) {
  const { t } = useI18n();
  const move = (part: Part) => (seconds: number) =>
    onChange(moveItem(plan, item, part, seconds, song));
  const [first] = useState(focus);

  const fields = () => {
    if (item.kind === "marker") {
      const marker = plan.markers[item.index];
      return (
        marker && (
          <>
            <span className="text-soft">{t("editor.name")}</span>
            <Field
              text
              focus={first}
              label={t("editor.name")}
              className="w-44! text-left!"
              value={marker.name}
              valid={(typed) => typed.trim() !== ""}
              disabled={disabled}
              onCommit={(typed) => {
                const markers = plan.markers.map((other) =>
                  other === marker ? { ...marker, name: typed.trim() } : other,
                );
                onChange({ ...plan, markers });
              }}
              onDone={onDone}
            />
            <PlaceFields
              label="at"
              song={song}
              seconds={marker.at / song.sampleRate}
              disabled={disabled}
              onChange={move("whole")}
            />
          </>
        )
      );
    }
    if (item.kind === "next") {
      const before = overlapOf(plan.atEnd);
      return (
        before && (
          <>
            {t("stage.sign.next")}
            <PlaceFields
              label="at"
              song={song}
              seconds={Math.max(0, song.length - before / song.sampleRate)}
              disabled={disabled}
              onChange={move("whole")}
            />
          </>
        )
      );
    }
    if (item.kind === "tempo") {
      return (
        <TempoFields
          index={item.index}
          plan={plan}
          song={song}
          disabled={disabled}
          onChange={onChange}
          onMove={move("whole")}
          focus={first && onDone !== undefined}
          onDone={onDone}
        />
      );
    }
    const action = plan.actions[item.index];
    if (!action) {
      return null;
    }
    if ("stop" in action) {
      return (
        <>
          {t("editor.stop")}
          <PlaceFields
            label="at"
            song={song}
            seconds={action.stop.at / song.sampleRate}
            disabled={disabled}
            onChange={move("whole")}
          />
        </>
      );
    }
    const { repeat } = action;
    const { passes } = repeat;
    const choices = passes && !PASSES.includes(passes) ? [...PASSES, passes] : PASSES;
    const setPasses = (passes: number | null) => {
      const changed: Action = { repeat: { ...repeat, passes } };
      const actions = plan.actions.map((other) => (other === action ? changed : other));
      onChange({ ...plan, actions });
    };
    return (
      <>
        <PlaceFields
          label="from"
          song={song}
          seconds={repeat.start / song.sampleRate}
          disabled={disabled}
          onChange={move("start")}
        />
        <PlaceFields
          label="until"
          song={song}
          seconds={repeat.end / song.sampleRate}
          disabled={disabled}
          onChange={move("end")}
        />
        <Select
          aria-label={t("editor.passes")}
          disabled={disabled}
          value={passes ?? "hold"}
          onChange={({ target }) => setPasses(Number(target.value) || null)}
        >
          {choices.map((passes) => (
            <option key={passes} value={passes}>
              {t("stage.sign.repeat", { passes })}
            </option>
          ))}
          <option value="hold">{t("stage.sign.hold")}</option>
        </Select>
      </>
    );
  };

  return (
    <>
      {fields()}
      {onDelete && canRemove(item) && (
        <Button className="ml-auto" disabled={disabled} onClick={onDelete}>
          {t("editor.delete")}
        </Button>
      )}
    </>
  );
}

function TempoFields({
  index,
  plan,
  song,
  disabled,
  onChange,
  onMove,
  focus,
  onDone,
}: {
  index: number;
  plan: Plan;
  song: Song;
  disabled: boolean;
  onChange: (plan: Plan) => void;
  onMove: (seconds: number) => void;
  /** On the BPM. */
  focus: boolean;
  onDone: (() => void) | undefined;
}) {
  const { t } = useI18n();
  const { tempo } = plan;
  const change = tempo?.changes[index];
  const seconds = tempo && changeSeconds(tempo, index, song);
  if (!tempo || !change || seconds === null) {
    return null;
  }
  const set = (part: Partial<TempoChange>) => {
    const changes = tempo.changes.map((other) =>
      other === change ? { ...other, ...part } : other,
    );
    onChange({ ...plan, tempo: { ...tempo, changes: tidyChanges(changes) } });
  };
  // Only a bar can start with another time signature.
  const inBar = disabled || change.beat > 0;
  return (
    <>
      <PlaceFields
        label={index === 0 ? "firstBeat" : "at"}
        song={song}
        seconds={seconds}
        disabled={disabled}
        onChange={onMove}
      />
      <div className="flex items-center gap-2">
        <Field
          label="BPM"
          value={String(change.bpm)}
          valid={isNumber(20, 400)}
          disabled={disabled}
          focus={focus}
          onCommit={(typed) => set({ bpm: Number(typed) })}
          onDone={onDone}
        />
        <span className="text-soft">BPM</span>
        <Field
          label={t("tempo.beats")}
          className="w-11!"
          value={String(change.beats)}
          valid={isWhole(1, 32)}
          disabled={inBar}
          onCommit={(typed) => set({ beats: Number(typed) })}
        />
        /
        <Select
          aria-label={t("tempo.unit")}
          disabled={inBar}
          value={change.unit}
          onChange={({ target }) => set({ unit: Number(target.value) })}
        >
          {UNITS.map((unit) => (
            <option key={unit}>{unit}</option>
          ))}
        </Select>
      </div>
      {index < tempo.changes.length - 1 && (
        <label className="flex items-center gap-2">
          <input
            type="checkbox"
            className="size-4 accent-amber"
            disabled={disabled}
            checked={change.gradual}
            onChange={({ target }) => set({ gradual: target.checked })}
          />
          {t("editor.gradual")}
        </label>
      )}
    </>
  );
}
