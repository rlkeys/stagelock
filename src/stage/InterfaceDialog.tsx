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
  // It may be unplugged, or be an ASIO driver, which are not listed while one is open.
  const unlisted = device ? null : last;
  const rates = device?.sampleRates ?? (unlisted && sampleRate ? [sampleRate] : []);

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
            {t(isOpen ? "dismiss" : "output.notNow")}
          </Button>
          <Button
            look="main"
            disabled={busy || running || !(device || unlisted) || !sampleRate}
            onClick={open}
          >
            {t(busy ? "output.working" : "output.open")}
          </Button>
        </>
      }
    >
      <div className="grid grid-cols-[124px_minmax(0,1fr)] items-center gap-x-3.5 gap-y-3">
        <Row label={t("output.device")}>
          <Select
            className="w-full"
            aria-label={t("output.device")}
            value={device || unlisted ? deviceId : ""}
            onChange={({ target }) => {
              setChosen(target.value);
              setRate(null);
            }}
          >
            <option value="" disabled>
              {t(searching ? "devices.searching" : "output.choose")}
            </option>
            {unlisted && (
              <option value={deviceId}>
                {unlisted.name} ({unlisted.host})
              </option>
            )}
            {list?.devices.map(({ id, host, name, maxOutputChannels }) => (
              <option key={id} value={id}>
                {t("output.option", { host, name, count: maxOutputChannels })}
              </option>
            ))}
          </Select>
        </Row>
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
        {status && (
          <Row label={t("output.state")}>
            <span className={isOpen ? "text-mint" : ""}>
              {t(`output.state.${status.state}`)}
              {isOpen &&
                status.info &&
                `: ${t("output.info", {
                  name: status.info.name,
                  count: status.info.channels,
                  rate: number(status.info.sampleRate),
                  buffer: status.info.bufferFrames ?? t("unknown"),
                })}`}
            </span>
          </Row>
        )}
      </div>
      {status?.lastError && !isOpen && status.state !== "opening" && (
        <p className="text-alert">{explain(status.lastError)}</p>
      )}
      {running && <p className="text-soft">{t("output.whilePlaying")}</p>}
      {list?.devices.length === 0 && <p>{t("devices.none")}</p>}
      {list?.issues.map(({ host, device, message }) => (
        <p key={`${host}:${device}:${message.text}`} className="text-soft">
          {device ?? host}: {explain(message)}
        </p>
      ))}
      <p className="text-soft">{t("output.panelWarning")}</p>
    </Dialog>
  );
}
