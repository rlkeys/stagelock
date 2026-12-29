import { useCallback, useEffect, useState } from "react";
import {
  type BufferSizeRange,
  type DeviceList,
  fetchAudioDevices,
  type OutputDevice,
} from "./engine.ts";
import { useI18n } from "./i18n/I18nProvider.tsx";

export function AudioDevices() {
  const { t, explain } = useI18n();
  const [list, setList] = useState<DeviceList | null>(null);
  const [error, setError] = useState<{ cause: unknown } | null>(null);
  const [loading, setLoading] = useState(false);

  const refresh = useCallback(async () => {
    setLoading(true);
    try {
      setList(await fetchAudioDevices());
      setError(null);
    } catch (cause) {
      setError({ cause });
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  return (
    <section className="flex flex-col gap-6" aria-busy={loading}>
      <header className="flex items-center gap-6">
        <h2 className="font-bold text-3xl">{t("devices.title")}</h2>
        <button
          type="button"
          onClick={refresh}
          disabled={loading}
          className="rounded border-2 border-white px-5 py-2 font-semibold text-xl disabled:opacity-50"
        >
          {t(loading ? "devices.searching" : "devices.refresh")}
        </button>
      </header>
      {error && (
        <p role="alert" className="text-red-400 text-xl">
          {t("devices.failed", { error: explain(error.cause) })}
        </p>
      )}
      {list?.devices.length === 0 && <p className="text-xl">{t("devices.none")}</p>}
      <ul className="flex flex-col gap-4">
        {list?.devices.map((device) => (
          <DeviceItem key={device.id} device={device} />
        ))}
      </ul>
      {list && list.issues.length > 0 && (
        <ul className="flex flex-col gap-2 text-amber-300 text-xl">
          {list.issues.map((issue) => (
            <li key={`${issue.host}:${issue.device}:${issue.message.text}`}>
              {issue.host}
              {issue.device && ` · ${issue.device}`}: {explain(issue.message)}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function DeviceItem({ device }: { device: OutputDevice }) {
  const { t, number } = useI18n();
  const rates = device.sampleRates.map((rate) => number(rate / 1000)).join(" / ");
  const details = [
    t("devices.outputs", { count: device.maxOutputChannels }),
    t("devices.rates", { rates: rates ? `${rates} kHz` : t("devices.unknown") }),
    t("devices.buffer", { size: describeBuffer(device.bufferSize, t) }),
  ];
  return (
    <li className="rounded border border-neutral-600 p-4 text-xl">
      <p className="font-semibold">
        {device.name} <span className="text-neutral-300">({device.host})</span>
      </p>
      <p>{details.join(" · ")}</p>
      <p className="select-text break-all text-base text-neutral-300">{device.id}</p>
    </li>
  );
}

function describeBuffer(size: BufferSizeRange | null, t: ReturnType<typeof useI18n>["t"]): string {
  if (!size) {
    return t("devices.unknown");
  }
  const { min, max, preferred } = size;
  const range = min === max ? `${min}` : t("devices.range", { min, max });
  return preferred === null
    ? t("devices.frames", { range })
    : t("devices.framesPreferred", { range, preferred });
}
