import { invoke } from "@tauri-apps/api/core";
import { expect, test, vi } from "vitest";
import { type DeviceList, fetchAudioDevices, fetchEngineInfo } from "./engine.ts";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

test("consulta o comando engine_info do backend", async () => {
  const info = { version: "0.1.0", audioHosts: ["ASIO", "WASAPI"] };
  vi.mocked(invoke).mockResolvedValue(info);

  await expect(fetchEngineInfo()).resolves.toEqual(info);
  expect(invoke).toHaveBeenCalledWith("engine_info");
});

test("consulta o comando list_audio_devices do backend", async () => {
  const list: DeviceList = {
    devices: [],
    issues: [{ host: "ASIO", device: "Interface X", message: "falhou" }],
  };
  vi.mocked(invoke).mockResolvedValue(list);

  await expect(fetchAudioDevices()).resolves.toEqual(list);
  expect(invoke).toHaveBeenCalledWith("list_audio_devices");
});
