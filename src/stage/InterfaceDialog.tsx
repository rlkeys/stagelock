import { useCallback, useEffect, useState } from "react";
import { type DeviceList, engine, type SavedOutput } from "../engine.ts";
import { useI18n } from "../i18n/I18nProvider.tsx";
import { usePolled } from "../polling.ts";
import { lifeTone, live, mixer, output, sequence } from "../status.ts";
import { Button, Row, Select, useActions } from "../ui.tsx";
import { bufferSizes, rateToOpen } from "../units.ts";
import { Dialog } from "./Dialog.tsx";

const USUAL_RATE = 48_000;

/**
 * Interface and sample rate. Never open while a song plays, and no song starts while it is open. On
 * Windows, the buffer is set in the panel of the driver, or by the system.
 */
export function InterfaceDialog({ onClose }: { onClose: () => void }) {
  const { t, explain, number } = useI18n();
  const { run } = useActions();
  const [list, setList] = useState<DeviceList | null>(null);
  const [saved, setSaved] = useState<SavedOutput | null>(null);
  const [searching, setSearching] = useState(false);
  const [busy, setBusy] = useState(false);
  const [chosen, setChosen] = useState<string | null>(null);
  const [rate, setRate] = useState<number | null>(null);
  /** `0` is the default of the system. */
  const [buffer, setBuffer] = useState<number | null>(null);
  const status = usePolled(output, (status) => status);
  const hasTone = usePolled(lifeTone, ({ settings }) => settings !== null) ?? false;
  const isOpen = status?.state === "open";
  const panelOpen = status?.panelOpen ?? false;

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
  const isOpening = status?.state === "opening";
  // A change in the panel of the driver reopens it by itself: it is still the one in use.
  const inUse = isOpen || isOpening ? (status?.info?.deviceId ?? null) : null;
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
  // Before the list is ready.
  const unlisted = device ? null : last;
  const isMissing = unlisted !== null && list !== null && !searching && !busy && inUse !== deviceId;
  const openRate = inUse === deviceId ? (status?.info?.sampleRate ?? null) : null;
  // While an ASIO driver is in use, only the names of the others are known, but that one has already
  // told its rates.
  const isNameOnly = device?.sampleRates.length === 0;
  const listed = device && !isNameOnly ? device.sampleRates : [];
  const known = inUse === deviceId ? (status?.info?.sampleRates ?? []) : [];
  const possible = listed.length > 0 ? listed : known;
  const sampleRate = rateToOpen(
    rate ?? openRate ?? last?.request.sampleRate ?? null,
    // If the driver refuses this one, it opens with one that it takes.
    device?.defaultSampleRate ?? (isNameOnly ? USUAL_RATE : null),
    possible,
  );
  const rates = possible.length === 0 && unlisted && sampleRate ? [sampleRate] : possible;
  const host = device?.host ?? issue?.host ?? unlisted?.host;
  const problem = issue
    ? explain(issue.message)
    : isMissing
      ? t("output.missing")
      : !isOpen && status?.state !== "opening" && status?.lastError
        ? explain(status.lastError)
        : null;
  const sizes = host === "CoreAudio" && device?.bufferSize ? bufferSizes(device.bufferSize) : [];
  const savedBuffer = last?.request.bufferFrames ?? 0;
  const bufferFrames = sizes.length > 0 ? (buffer ?? savedBuffer) : savedBuffer;
  const isCurrent =
    inUse !== null && inUse === deviceId && openRate === sampleRate && bufferFrames === savedBuffer;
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
  const close = async () => {
    if (await change(engine.closeOutput)) {
      // Now the ASIO drivers can be queried.
      await search();
    }
  };
  const request = sampleRate && { deviceId, sampleRate, bufferFrames: bufferFrames || null };
  const open = async () => {
    if (request && (await change(() => engine.openOutput(request)))) {
      onClose();
    }
  };
  const isAsio = host === "ASIO" && !issue && !isMissing;
  const openPanel = async () => {
    // Only the driver in use has a panel.
    if (request && (isCurrent || (await change(() => engine.openOutput(request))))) {
      await run(engine.openDriverPanel);
      // The driver may be about to reopen: it must show at once.
      await output.refresh();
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
          {inUse !== null && (
            <Button disabled={busy || isOpening} onClick={close}>
              {t("output.close")}
            </Button>
          )}
          <Button className="ml-auto" onClick={onClose}>
            {t("output.cancel")}
          </Button>
          <Button
            look="main"
            disabled={busy || isOpening || (!isCurrent && !usable)}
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
            disabled={busy}
            onChange={({ target }) => {
              setChosen(target.value);
              setRate(null);
              setBuffer(null);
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
              disabled={busy || rates.length < 2}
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
        {sizes.length > 0 && (
          <Row label={t("output.bufferSize")}>
            <Select
              aria-label={t("output.bufferSize")}
              value={bufferFrames}
              onChange={({ target }) => setBuffer(Number(target.value))}
            >
              <option value={0}>{t("output.bufferDefault")}</option>
              {sizes.map((size) => (
                <option key={size} value={size}>
                  {size}
                </option>
              ))}
            </Select>
          </Row>
        )}
        {host && (
          <Row label={t("output.driver")}>
            {device && !isNameOnly
              ? t("output.info", { host, count: device.maxOutputChannels })
              : inUse === deviceId && status?.info
                ? t("output.info", { host, count: status.info.channels })
                : host}
            {inUse === deviceId &&
              status?.info?.bufferFrames &&
              `, ${t("output.buffer", { buffer: status.info.bufferFrames })}`}
            {isAsio && (
              <Button
                className="ml-auto"
                disabled={busy || isOpening || hasTone || !usable}
                onClick={openPanel}
              >
                {t("output.panel")}
              </Button>
            )}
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
      {list?.devices.length === 0 && <p>{t("devices.none")}</p>}
      {list?.issues.map(
        ({ host, device, message }) =>
          device === null && (
            <p key={`${host}:${message.text}`} className="text-soft">
              {host}: {explain(message)}
            </p>
          ),
      )}
      {isAsio && (
        <p className={panelOpen ? "text-amber" : "text-soft"}>
          {t(panelOpen ? "output.panelOpen" : hasTone ? "output.panelBlocked" : "output.panelHint")}
        </p>
      )}
    </Dialog>
  );
}
