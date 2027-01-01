import { invoke } from "@tauri-apps/api/core";
import { expect, test, vi } from "vitest";
import { engine } from "./engine.ts";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn().mockResolvedValue(null),
  Channel: class {},
}));

const backend = import.meta.glob<string>("../src-tauri/src/lib.rs", {
  query: "?raw",
  import: "default",
  eager: true,
});
const source = Object.values(backend).join();

/** Arguments of each command, without what Tauri itself injects. */
const commands = new Map<string, string[]>();
for (const match of source.matchAll(
  /#\[tauri::command(?:\(async\))?\]\s+(?:async )?fn (\w+)\(([^)]*)\)/g,
)) {
  const [, name = "", args = ""] = match;
  const names = [...args.matchAll(/(\w+): (?!State|WebviewWindow)/g)].map((arg) => arg[1] ?? "");
  // Tauri expects them in camel case.
  const camel = names.map((name) => name.replace(/_(\w)/g, (_, next) => next.toUpperCase()));
  commands.set(name, camel.sort());
}

test("every call matches a backend command and its arguments", async () => {
  expect(commands.size).toBeGreaterThan(30);
  for (const call of Object.values(engine)) {
    vi.mocked(invoke).mockClear();
    await (call as (...args: unknown[]) => Promise<unknown>)(1, 2, 3);
    const [name = "", args = {}] = vi.mocked(invoke).mock.calls[0] ?? [];
    expect(commands.get(name), name).toEqual(Object.keys(args).sort());
  }
});
