import { createContext, type ReactNode, use, useEffect, useMemo, useState } from "react";
import {
  detectLocale,
  explain,
  isLocale,
  type Locale,
  type TextKey,
  translate,
} from "./translate.ts";

const STORAGE_KEY = "locale";

interface I18n {
  locale: Locale;
  setLocale: (locale: Locale) => void;
  t: (key: TextKey, params?: Record<string, string | number>) => string;
  explain: (error: unknown) => string;
  number: (value: number) => string;
}

const I18nContext = createContext<I18n | null>(null);

export function I18nProvider({ children }: { children: ReactNode }) {
  const [locale, setLocale] = useState(initialLocale);

  useEffect(() => {
    document.documentElement.lang = locale;
  }, [locale]);

  const value = useMemo<I18n>(
    () => ({
      locale,
      setLocale: (chosen) => {
        localStorage.setItem(STORAGE_KEY, chosen);
        setLocale(chosen);
      },
      t: (key, params) => translate(locale, key, params),
      explain: (error) => explain(locale, error),
      number: (number) => number.toLocaleString(locale),
    }),
    [locale],
  );

  return <I18nContext value={value}>{children}</I18nContext>;
}

export function useI18n(): I18n {
  const i18n = use(I18nContext);
  if (!i18n) {
    throw new Error("useI18n needs an I18nProvider");
  }
  return i18n;
}

/** The operator's choice or, before there is one, the system language. */
function initialLocale(): Locale {
  const chosen = localStorage.getItem(STORAGE_KEY);
  return isLocale(chosen) ? chosen : detectLocale(navigator.languages);
}
