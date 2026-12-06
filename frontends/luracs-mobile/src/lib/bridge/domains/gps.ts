import { invoke } from '@tauri-apps/api/core';
import type { AndroidGpsFix } from '../types';

export type { AndroidGpsFix };

export interface GpsBridge {
  readonly startGps: () => Promise<boolean>;
  readonly stopGps: () => Promise<boolean>;
  readonly getLatestGpsFix: () => Promise<AndroidGpsFix | null>;
  readonly connectMockGps: () => Promise<void>;
  readonly connectUsbSerialGps: (port: string, baudRate?: number) => Promise<void>;
}

export const tauriGpsBridge: GpsBridge = {
  startGps: () => invoke<boolean>('start_gps'),
  stopGps: () => invoke<boolean>('stop_gps'),
  getLatestGpsFix: () => invoke<AndroidGpsFix | null>('get_latest_gps_fix'),
  connectMockGps: () => invoke<void>('connect_mock_gps'),
  connectUsbSerialGps: (port: string, baudRate?: number) =>
    invoke<void>('connect_usb_serial_gps', { port, baudRate: baudRate ?? null }),
};
