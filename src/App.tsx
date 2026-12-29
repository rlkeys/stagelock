import { useEffect, useState } from "react";
import { AudioDevices } from "./AudioDevices.tsx";
import { type EngineInfo, fetchEngineInfo } from "./engine.ts";
import { useI18n } from "./i18n/I18nProvider.tsx";
import { isLocale, LOCALES } from "./i18n/translate.ts";

type Status =
  { kind: "loading" } | { kind: "ready"; info: EngineInfo } | { kind: "error"; error: unknown };

export function App() {
  const [status, setStatus] = useState<Status>({ kind: "loading" });

  useEffect(() => {
    fetchEngineInfo().then(
      (info) => setStatus({ kind: "ready", info }),
      (error: unknown) => setStatus({ kind: "error", error }),
    );
  }, []);

  return (
    <main className="flex min-h-screen flex-col gap-10 bg-black p-10 text-white">
      <header className="flex items-center justify-between gap-6">
        <h1 className="font-bold text-4xl">StageLock</h1>
        <LanguagePicker />
      </header>
      <EngineStatus status={status} />
      <AudioDevices />
    </main>
  );
}

function LanguagePicker() {
  const { locale, setLocale, t } = useI18n();
  return (
    <label className="flex items-center gap-3 text-xl">
      {t("language")}
      <select
        value={locale}
        onChange={({ target }) => isLocale(target.value) && setLocale(target.value)}
        className="rounded border-2 border-white bg-black px-3 py-2"
      >
        {Object.entries(LOCALES).map(([code, name]) => (
          <option key={code} value={code} lang={code}>
            {name}
          </option>
        ))}
      </select>
    </label>
  );
}

function EngineStatus({ status }: { status: Status }) {
  const { t, explain } = useI18n();
  switch (status.kind) {
    case "loading":
      return <p className="text-2xl text-neutral-300">{t("engine.connecting")}</p>;
    case "error":
      return (
        <p role="alert" className="text-2xl text-red-400">
          {t("engine.failed", { error: explain(status.error) })}
        </p>
      );
    case "ready":
      return (
        <section className="flex flex-col gap-4 text-2xl">
          <p className="font-semibold text-green-400">{t("engine.ready")}</p>
          <p>{t("engine.backends", { names: status.info.audioHosts.join(", ") })}</p>
          <p className="text-neutral-300">
            {t("engine.version", { version: status.info.version })}
          </p>
        </section>
      );
  }
}
