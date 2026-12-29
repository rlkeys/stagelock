import { expect, test } from "vitest";
import { en } from "./en.ts";
import { pt, ptMessages } from "./pt.ts";
import { detectLocale, explain, translate } from "./translate.ts";

const sources = import.meta.glob<string>("../../src-tauri/src/**/*.rs", {
  query: "?raw",
  import: "default",
  eager: true,
});

/** Parameters given to each code in the backend. */
const backend = new Map<string, Set<string>>();
for (const source of Object.values(sources)) {
  for (const call of source.split("Message::new(").slice(1)) {
    const code = call.match(/^\s*"([\w.]+)"/)?.[1];
    if (code && !code.startsWith("test.")) {
      const params = [...call.matchAll(/\.with\(\s*"(\w+)"/g)].map((match) => match[1] ?? "");
      backend.set(code, new Set(params));
    }
  }
}

function placeholders(text: string): string[] {
  return [...text.matchAll(/\{(\w+)\}/g)].map((match) => match[1] ?? "").sort();
}

test("every backend message is translated, and no translation is left over", () => {
  expect(backend.size).toBeGreaterThan(50);
  expect(Object.keys(ptMessages).sort()).toEqual([...backend.keys()].sort());
});

test("translations only use values the backend sends", () => {
  for (const [code, text] of Object.entries(ptMessages)) {
    for (const name of placeholders(text)) {
      expect(backend.get(code), `${code}: {${name}}`).toContain(name);
    }
  }
});

test("both languages use the same values on screen", () => {
  for (const key of Object.keys(en) as (keyof typeof en)[]) {
    expect(placeholders(pt[key]), key).toEqual(placeholders(en[key]));
  }
});

test("follows the system language, with English for the unsupported ones", () => {
  expect(detectLocale(["pt-BR", "en-US"])).toBe("pt");
  expect(detectLocale(["fr-FR", "pt-PT"])).toBe("pt");
  expect(detectLocale(["en-GB", "pt-BR"])).toBe("en");
  expect(detectLocale(["ja"])).toBe("en");
  expect(detectLocale([])).toBe("en");
});

test("fills in the values, including zero", () => {
  expect(translate("pt", "devices.range", { min: 0, max: 512 })).toBe("0 a 512");
  expect(translate("en", "devices.range", { min: 0, max: 512 })).toBe("0 to 512");
});

test("translates messages inside messages", () => {
  const noOutputs = { code: "driver.noOutputs", params: {}, text: "the driver has no outputs" };
  const error = {
    code: "output.driver",
    params: { reason: noOutputs },
    text: "the audio interface is not ready: the driver has no outputs",
  };

  expect(explain("pt", error)).toBe(
    "a interface de áudio não está pronta: o driver não tem saídas de áudio",
  );
  expect(explain("en", error)).toBe(error.text);
});

test("lists each rejected file with its reason", () => {
  const files = [
    { name: "a.wav", reason: { code: "stem.empty", params: {}, text: "contains no audio" } },
    { name: "{x}.mp3", reason: { code: "stem.channels", params: { count: 6 }, text: "" } },
  ];

  expect(explain("pt", { code: "load.allRejected", params: { files }, text: "" })).toBe(
    "nenhum arquivo pôde ser carregado:\na.wav: não contém áudio\n{x}.mp3: tem 6 canais; use arquivos mono ou estéreo",
  );
});

test("falls back to English for unknown codes and to the raw error otherwise", () => {
  expect(explain("pt", { code: "new.code", params: {}, text: "something new" })).toBe(
    "something new",
  );
  expect(explain("pt", "command not found")).toBe("command not found");
});
