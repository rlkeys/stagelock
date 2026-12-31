import { useCallback, useEffect, useState } from "react";
import { type DeviceList, engine, type SavedOutput } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { lifeTone, live, mixer, output, sequence, useRunning } from "../status.ts";
import { Button, Row, Select, useActions } from "../ui.tsx";
import { Dialog } from "./Dialog.tsx";

/** Interface and sample rate. The buffer is set in the panel of the driver. */
export function InterfaceDialog({ onClose }: { onClose: () => void }) {
  const { t, explain, number } = useI18n();
  const { run } = useActions();
  const [list, setList] = useState<DeviceList | null>(null);
  const [saved, setSaved] = useState<SavedOutput | null>(null);
  const [searching, setSearching] = useState(false);
  const [busy, setBusy] = useState(false);
  const [chosen, setChosen] = useState<string | null>(null);
  const [rate, setRate] = useState<number | null>(null);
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

  // Starts from what is in use or, without it, from the interface of the last session.
  const inUse = isOpen ? (status?.info?.deviceId ?? null) : null;
  const unavailable = (list?.issues ?? []).flatMap(({ host, device, message }) =>
    device === null ? [] : [{ id: `unavailable:${host}:${device}`, host, name: device, message }],
  );
  const savedIssue = unavailable.find(
    ({ host, name }) => host === saved?.host && name === saved.name,
  );
  const deviceId = chosen ?? inUse ?? savedIssue?.id ?? saved?.request.deviceId ?? "";
  const device = list?.devices.find(({ id }) => id === deviceId);
  const issue = unavailable.find(({ id }) => id === deviceId);
  const last = saved?.request.deviceId === deviceId ? saved : null;
  // Before the list is ready, or ASIO drivers, which are not listed while one is in use.
  const unlisted = device ? null : last;
  const isMissing = unlisted !== null && list !== null && !searching && inUse !== deviceId;
  const openRate = inUse === deviceId ? (status?.info?.sampleRate ?? null) : null;
  const sampleRate =
    rate ??
    openRate ??
    last?.request.sampleRate ??
    device?.defaultSampleRate ??
    device?.sampleRates[0] ??
    null;
  const rates = device?.sampleRates ?? (unlisted && sampleRate ? [sampleRate] : []);
  const host = device?.host ?? issue?.host ?? unlisted?.host;
  const problem = issue
    ? explain(issue.message)
    : isMissing
      ? t("output.missing")
      : !isOpen && status?.state !== "opening" && status?.lastError
        ? explain(status.lastError)
        : null;
  const isCurrent = inUse !== null && inUse === deviceId && openRate === sampleRate;
  const usable = Boolean(device || (unlisted && !isMissing)) && sampleRate !== null;

  // One group for each kind of driver. What cannot be used now comes last.
  const options = [
    ...(unlisted
      ? [{ id: deviceId, host: unlisted.host, name: unlisted.name, off: isMissing }]
      : []),
    ...(list?.devices ?? []).map(({ id, host, name }) => ({ id, host, name, off: false })),
    ...unavailable.map(({ id, host, name }) => ({ id, host, name, off: true })),
  ];
  const hosts = [...new Set(options.map(({ host }) => host))];

  async function change(action: () => Promise<unknown>) {
    setBusy(true);
    const done = await run(action);
    await Promise.all([output, live, sequence, mixer, lifeTone].map((polled) => polled.refresh()));
    setBusy(false);
    return done;
  }
  const open = async () => {
    const request = sampleRate && { deviceId, sampleRate, bufferFrames: null };
    if (request && (await change(() => engine.openOutput(request)))) {
      onClose();
    }
  };

  return (
    <Dialog
      title={t("output.title")}
      onClose={onClose}
      footer={
        <>
          <Button disabled={searching} onClick={search}>
            {t(searching ? "devices.searching" : "devices.refresh")}
          </Button>
          {isOpen && (
            <Button disabled={busy || running} onClick={() => change(engine.closeOutput)}>
              {t("output.close")}
            </Button>
          )}
          <Button className="ml-auto" onClick={onClose}>
            {t("output.cancel")}
          </Button>
          <Button
            look="main"
            disabled={busy || (!isCurrent && (running || !usable))}
            onClick={isCurrent ? onClose : open}
          >
            {t(busy ? "output.working" : "output.ok")}
          </Button>
        </>
      }
    >
      <div className="grid grid-cols-[124px_minmax(0,1fr)] items-center gap-x-3.5 gap-y-3">
        <Row label={t("output.device")}>
          <Select
            className={`w-full ${issue || isMissing ? "text-alert" : ""}`}
            aria-label={t("output.device")}
            value={options.some(({ id }) => id === deviceId) ? deviceId : ""}
            onChange={({ target }) => {
              setChosen(target.value);
              setRate(null);
            }}
          >
            <option value="" disabled>
              {t(searching ? "devices.searching" : "output.choose")}
            </option>
            {hosts.map((host) => (
              <optgroup key={host} label={host}>
                {options
                  .filter((option) => option.host === host)
                  .map(({ id, name, off }) => (
                    <option key={id} value={id} className={off ? "text-alert" : "text-text"}>
                      {off ? t("output.unavailable", { name }) : name}
                    </option>
                  ))}
              </optgroup>
            ))}
          </Select>
        </Row>
        {rates.length > 0 && (
          <Row label={t("output.rate")}>
            <Select
              aria-label={t("output.rate")}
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
          </Row>
        )}
        {host && (
          <Row label={t("output.driver")}>
            {device
              ? t("output.info", { host, count: device.maxOutputChannels })
              : inUse === deviceId && status?.info
                ? t("output.info", { host, count: status.info.channels })
                : host}
            {inUse === deviceId &&
              status?.info?.bufferFrames &&
              `, ${t("output.buffer", { buffer: status.info.bufferFrames })}`}
          </Row>
        )}
      </div>
      {problem && (
        <p role="alert" className="text-alert">
          {t("output.problem", { reason: problem })}
        </p>
      )}
      {(issue || isMissing) && <p className="text-soft">{t("output.connect")}</p>}
      {(status?.state === "opening" ||
        status?.state === "reconnecting" ||
        status?.state === "notResponding") && <p>{t(`output.state.${status.state}`)}</p>}
      {running && <p className="text-soft">{t("output.whilePlaying")}</p>}
      {list?.devices.length === 0 && <p>{t("devices.none")}</p>}
      {list?.issues.map(
        ({ host, device, message }) =>
          device === null && (
            <p key={`${host}:${message.text}`} className="text-soft">
              {host}: {explain(message)}
            </p>
          ),
      )}
      {host === "ASIO" && !issue && !isMissing && (
        <p className="text-soft">{t("output.panelWarning")}</p>
      )}
    </Dialog>
  );
}
