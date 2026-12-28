import { invoke } from "@tauri-apps/api/core";

/** Espelha `EngineInfo` em `src-tauri/src/audio/mod.rs`. */
export interface EngineInfo {
  version: string;
  audioHosts: string[];
}

/** Os tipos abaixo espelham `src-tauri/src/audio/device.rs`. */
export interface BufferSizeRange {
  min: number;
  max: number;
  preferred: number | null;
  step: number | null;
}

export interface OutputDevice {
  id: string;
  name: string;
  host: string;
  maxOutputChannels: number;
  sampleRates: number[];
  defaultSampleRate: number | null;
  bufferSize: BufferSizeRange | null;
}

export interface DeviceIssue {
  host: string;
  device: string | null;
  message: string;
}

export interface DeviceList {
  devices: OutputDevice[];
  issues: DeviceIssue[];
}

export function fetchEngineInfo(): Promise<EngineInfo> {
  return invoke<EngineInfo>("engine_info");
}

export function fetchAudioDevices(): Promise<DeviceList> {
  return invoke<DeviceList>("list_audio_devices");
}
