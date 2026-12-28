import { invoke } from "@tauri-apps/api/core";

/** Espelha `EngineInfo` em `src-tauri/src/audio/mod.rs`. */
export interface EngineInfo {
  version: string;
  audioHosts: string[];
}

export function fetchEngineInfo(): Promise<EngineInfo> {
  return invoke<EngineInfo>("engine_info");
}
