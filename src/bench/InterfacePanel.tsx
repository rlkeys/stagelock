import { useCallback, useEffect, useState } from "react";
import { type DeviceList, engine, type SavedOutput } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { lifeTone, live, mixer, output, sequence, useRunning } from "../status.ts";
import { Button, Field, Panel, Select, useActions } from "../ui.tsx";
import { bufferSizes } from "../units.ts";

export function InterfacePanel() {
  const { t, explain, number } = useI18n();
  const { run } = useActions();
  const [list, setList] = useState<DeviceList | null>(null);
  const [saved, setSaved] = useState<SavedOutput | null>(null);
  const [searching, setSearching] = useState(false);
  const [busy, setBusy] = useState(false);
  const [chosen, setChosen] = useState<string | null>(null);
  const [rate, setRate] = useState<number | null>(null);
  /** `undefined` until the operator chooses. */
  const [buffer, setBuffer] = useState<number | null>();
  const running = useRunning();
  const status = usePolled(output, (status) => status);
  const isOpen = status?.state === "open";

  const search = useCallback(async () => {
    setSearching(true);
    await run(async () => setList(await engine.listDevices()));
    setSearching(false);
  }, [run]);

  useEffect(() => {
    // First, since the list may take seconds.
    void run(async () => setSaved(await engine.savedOutput()));
    void search();
  }, [run, search]);

  // Starts from what is open or, without it, from the interface of the last session.
  const deviceId = chosen ?? status?.info?.deviceId ?? saved?.request.deviceId ?? "";
  const device = list?.devices.find(({ id }) => id === deviceId);
  const openRate = status?.info?.deviceId === deviceId ? status.info.sampleRate : null;
  const last = saved?.request.deviceId === deviceId ? saved : null;
  const sampleRate =
    rate ??
    openRate ??
    last?.request.sampleRate ??
    device?.defaultSampleRate ??
    device?.sampleRates[0] ??
    null;
  const bufferFrames = buffer === undefined ? (last?.request.bufferFrames ?? null) : buffer;
  // It may be unplugged, or be an ASIO driver, which are not listed while one is open.
  const unlisted = device ? null : last;
  const rates = device?.sampleRates ?? (unlisted && sampleRate ? [sampleRate] : []);

  async function change(action: () => Promise<unknown>) {
    setBusy(true);
    await run(action);
    await Promise.all([output, live, sequence, mixer, lifeTone].map((polled) => polled.refresh()));
    setBusy(false);
  }

  return (
    <Panel title={t("output.title")}>
      <div className="flex flex-wrap items-end gap-3">
        <Field label={t("output.device")}>
          <Select
            value={device || unlisted ? deviceId : ""}
            onChange={({ target }) => {
              setChosen(target.value);
              setRate(null);
              setBuffer(undefined);
            }}
          >
            <option value="" disabled>
              {t(searching ? "devices.searching" : "output.choose")}
            </option>
            {unlisted && (
              <option value={deviceId}>
                {unlisted.host} · {unlisted.name}
              </option>
            )}
            {list?.devices.map(({ id, host, name, maxOutputChannels }) => (
              <option key={id} value={id}>
                {t("output.option", { host, name, count: maxOutputChannels })}
              </option>
            ))}
          </Select>
        </Field>
        <Field label={t("output.rate")}>
          <Select
            value={sampleRate ?? ""}
            disabled={!device}
            onChange={({ target }) => setRate(Number(target.value))}
          >
            {rates.map((rate) => (
              <option key={rate} value={rate}>
                {number(rate)} Hz
              </option>
            ))}
          </Select>
        </Field>
        <Field label={t("output.buffer")}>
          <Select
            value={bufferFrames ?? ""}
            disabled={!device?.bufferSize}
            onChange={({ target }) => setBuffer(target.value ? Number(target.value) : null)}
          >
            <option value="">{t("output.bufferDefault")}</option>
            {device?.bufferSize &&
              bufferSizes(device.bufferSize).map((size) => (
                <option key={size} value={size}>
                  {size}
                </option>
              ))}
          </Select>
        </Field>
        <Button
          disabled={busy || running || !(device || unlisted) || !sampleRate}
          onClick={() => {
            if (sampleRate) {
              void change(() => engine.openOutput({ deviceId, sampleRate, bufferFrames }));
            }
          }}
        >
          {t(busy ? "output.working" : "output.open")}
        </Button>
        <Button
          disabled={busy || running || !status || status.state === "closed"}
          onClick={() => change(engine.closeOutput)}
        >
          {t("output.close")}
        </Button>
        <Button disabled={searching} onClick={search}>
          {t(searching ? "devices.searching" : "devices.refresh")}
        </Button>
      </div>
      {status && (
        <p className={isOpen ? "text-green-400" : "text-amber-300"}>
          {t(`output.state.${status.state}`)}
          {isOpen &&
            status.info &&
            ` · ${t("output.info", {
              name: status.info.name,
              count: status.info.channels,
              rate: number(status.info.sampleRate),
              buffer: status.info.bufferFrames ?? t("unknown"),
              format: status.info.sampleFormat,
            })}`}
        </p>
      )}
      {status?.lastError && !isOpen && status.state !== "opening" && (
        <p className="text-red-400">{explain(status.lastError)}</p>
      )}
      {list?.devices.length === 0 && <p>{t("devices.none")}</p>}
      {list && list.issues.length > 0 && (
        <ul className="text-amber-300 text-sm">
          {list.issues.map(({ host, device, message }) => (
            <li key={`${host}:${device}:${message.text}`}>
              {host}
              {device && ` · ${device}`}: {explain(message)}
            </li>
          ))}
        </ul>
      )}
      <p className="rounded border-2 border-amber-300 p-3 text-amber-300">
        {t("output.panelWarning")}
      </p>
    </Panel>
  );
}
