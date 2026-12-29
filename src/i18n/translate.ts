import { en } from "./en.ts";
import { pt, ptMessages } from "./pt.ts";

export const LOCALES = { en: "English", pt: "Português" };
export type Locale = keyof typeof LOCALES;
export type TextKey = keyof typeof en;

/** Mirrors `Message` in `src-tauri/src/message.rs`. */
export interface Message {
  code: string;
  params: Record<string, unknown>;
  text: string;
}

const TEXTS = { en, pt };

export function isLocale(value: unknown): value is Locale {
  return typeof value === "string" && Object.hasOwn(LOCALES, value);
}

/** First supported language, in the order the system prefers them. English if there is none. */
export function detectLocale(languages: readonly string[]): Locale {
  return languages.map((tag) => tag.toLowerCase().split("-")[0]).find(isLocale) ?? "en";
}

export function translate(
  locale: Locale,
  key: TextKey,
  params: Record<string, string | number> = {},
): string {
  return fill(TEXTS[locale][key], (name) => params[name]);
}

/** Describes whatever a command rejected with: a `Message` or an error from Tauri itself. */
export function explain(locale: Locale, error: unknown): string {
  if (!isMessage(error)) {
    return String(error);
  }
  const template = locale === "pt" ? ptMessages[error.code] : undefined;
  if (template === undefined) {
    return error.text;
  }
  return fill(template, (name) => describe(locale, error.params[name]));
}

function describe(locale: Locale, value: unknown): string {
  if (Array.isArray(value)) {
    return value.map((item) => describe(locale, item)).join("\n");
  }
  if (isRejectedFile(value)) {
    return `${value.name}: ${explain(locale, value.reason)}`;
  }
  return explain(locale, value);
}

/** Replaces each `{name}`, in a single pass so that values are never treated as templates. */
function fill(template: string, value: (name: string) => string | number | undefined): string {
  return template.replace(/\{(\w+)\}/g, (_, name: string) => String(value(name)));
}

function isMessage(value: unknown): value is Message {
  return typeof value === "object" && value !== null && "code" in value && "text" in value;
}

function isRejectedFile(value: unknown): value is { name: string; reason: Message } {
  return typeof value === "object" && value !== null && "name" in value && "reason" in value;
}
