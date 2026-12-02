import { invoke } from '@tauri-apps/api/core';

export interface AndroidGpsFix {
  latitude: number;
  longitude: number;
  altitude: number | null;
  speed_mps: number | null;
  bearing: number | null;
  accuracy_m: number | null;
  timestamp_ms: number;
  provider: string;
}

export interface GpsBridge {
  readonly startGps: () => Promise<boolean>;
  readonly stopGps: () => Promise<boolean>;
  readonly getLatestGpsFix: () => Promise<AndroidGpsFix | null>;
}

export const tauriGpsBridge: GpsBridge = {
  startGps: () => invoke<boolean>('start_gps'),
  stopGps: () => invoke<boolean>('stop_gps'),
  getLatestGpsFix: () => invoke<AndroidGpsFix | null>('get_latest_gps_fix'),
};
