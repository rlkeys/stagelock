import { expect, test } from "vitest";
import type { PedalPress } from "../engine.ts";
import {
  actionOf,
  type Bindings,
  bind,
  keyTrigger,
  parseBindings,
  portsOf,
  unbind,
} from "./pedal.ts";

const midi = (number: number, port = "Pedal"): PedalPress => ({
  port,
  kind: "control",
  channel: 0,
  number,
});

test("each press does one thing", () => {
  let bindings: Bindings = bind({}, "back", keyTrigger("PageUp"));
  bindings = bind(bindings, "hold", midi(64));
  expect(actionOf(bindings, { key: "PageUp" })).toBe("back");
  expect(actionOf(bindings, midi(64))).toBe("hold");
  expect(actionOf(bindings, midi(65))).toBeUndefined();
  expect(actionOf(bindings, midi(64, "Other"))).toBeUndefined();

  // The last choice wins.
  bindings = bind(bindings, "next", midi(64));
  expect(bindings).toEqual({ back: { key: "PageUp" }, next: midi(64) });
  expect(bind(bindings, "next", midi(64))).toEqual(bindings);
  expect(unbind(bindings, "next")).toEqual({ back: { key: "PageUp" } });
});

test("Caps Lock does not change a key", () => {
  expect(keyTrigger("B")).toEqual(keyTrigger("b"));
  expect(keyTrigger("PageUp")).toEqual({ key: "PageUp" });
});

test("only the ports in use are opened", () => {
  const bindings = { back: midi(1, "B"), hold: midi(2, "A"), ahead: midi(3, "B") };
  expect(portsOf({ ...bindings, play: { key: " " } })).toEqual(["A", "B"]);
  expect(portsOf({})).toEqual([]);
});

test("what was stored is read back, and the rest is left out", () => {
  const bindings = { back: midi(1), play: { key: " " } };
  expect(parseBindings(JSON.stringify(bindings))).toEqual(bindings);
  expect(parseBindings(JSON.stringify({ ...bindings, fly: midi(2), stop: { port: 1 } }))).toEqual(
    bindings,
  );
  for (const text of [null, "", "{", "null", "[]", '"x"']) {
    expect(parseBindings(text)).toEqual({});
  }
});
