import { useCallback, useEffect, useState } from "react";
import {
  type BufferSizeRange,
  type DeviceList,
  fetchAudioDevices,
  type OutputDevice,
} from "./engine.ts";

export function AudioDevices() {
  const [list, setList] = useState<DeviceList | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);

  const refresh = useCallback(async () => {
    setLoading(true);
    try {
      setList(await fetchAudioDevices());
      setError(null);
    } catch (cause) {
      setError(String(cause));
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
        <h2 className="font-bold text-3xl">Interfaces de áudio</h2>
        <button
          type="button"
          onClick={refresh}
          disabled={loading}
          className="rounded border-2 border-white px-5 py-2 font-semibold text-xl disabled:opacity-50"
        >
          {loading ? "Procurando…" : "Atualizar"}
        </button>
      </header>
      {error && (
        <p role="alert" className="text-red-400 text-xl">
          Não foi possível listar as interfaces: {error}
        </p>
      )}
      {list?.devices.length === 0 && <p className="text-xl">Nenhuma saída de áudio encontrada.</p>}
      <ul className="flex flex-col gap-4">
        {list?.devices.map((device) => (
          <DeviceItem key={device.id} device={device} />
        ))}
      </ul>
      {list && list.issues.length > 0 && (
        <ul className="flex flex-col gap-2 text-amber-300 text-xl">
          {list.issues.map((issue) => (
            <li key={`${issue.host}:${issue.device}:${issue.message}`}>
              {issue.host}
              {issue.device && ` · ${issue.device}`}: {issue.message}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function DeviceItem({ device }: { device: OutputDevice }) {
  const rates = device.sampleRates.map((rate) => rate / 1000).join(" / ");
  return (
    <li className="rounded border border-neutral-600 p-4 text-xl">
      <p className="font-semibold">
        {device.name} <span className="text-neutral-300">({device.host})</span>
      </p>
      <p>
        Saídas: {device.maxOutputChannels} · Taxas: {rates ? `${rates} kHz` : "não informadas"} ·
        Buffer: {describeBuffer(device.bufferSize)}
      </p>
      <p className="select-text break-all text-base text-neutral-300">{device.id}</p>
    </li>
  );
}

function describeBuffer(size: BufferSizeRange | null): string {
  if (!size) {
    return "não informado";
  }
  const range = size.min === size.max ? `${size.min}` : `${size.min} a ${size.max}`;
  return size.preferred === null
    ? `${range} frames`
    : `${range} frames (preferido ${size.preferred})`;
}
