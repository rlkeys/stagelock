import { invoke } from "@tauri-apps/api/core";
import { expect, test, vi } from "vitest";
import { type DeviceList, fetchAudioDevices, fetchEngineInfo } from "./engine.ts";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

test("calls the engine_info backend command", async () => {
  const info = { version: "0.1.0", audioHosts: ["ASIO", "WASAPI"] };
  vi.mocked(invoke).mockResolvedValue(info);

  await expect(fetchEngineInfo()).resolves.toEqual(info);
  expect(invoke).toHaveBeenCalledWith("engine_info");
});

test("calls the list_audio_devices backend command", async () => {
  const list: DeviceList = {
    devices: [],
    issues: [
      { host: "ASIO", device: "Interface X", message: { code: "x", params: {}, text: "failed" } },
    ],
  };
  vi.mocked(invoke).mockResolvedValue(list);

  await expect(fetchAudioDevices()).resolves.toEqual(list);
  expect(invoke).toHaveBeenCalledWith("list_audio_devices");
});
