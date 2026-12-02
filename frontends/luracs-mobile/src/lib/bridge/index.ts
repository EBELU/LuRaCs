import { isTauriRuntime } from './runtime';
import { tauriDevicesBridge, type DevicesBridge } from './domains/devices';
import { tauriGpsBridge, type GpsBridge } from './domains/gps';
import {
  SPECTRUM_CHANNELS,
  tauriSpectrumBridge,
  type SpectrumBridge,
} from './domains/spectrum';
import { tauriStorageBridge, type StorageBridge } from './domains/storage';
import { tauriSystemBridge, type SystemBridge } from './domains/system';
import { mockDevicesBridge } from './mocks/devices.mock';
import { mockGpsBridge } from './mocks/gps.mock';
import { mockSpectrumBridge } from './mocks/spectrum.mock';
import { mockStorageBridge } from './mocks/storage.mock';
import { mockSystemBridge } from './mocks/system.mock';

export { isTauriRuntime } from './runtime';
export { decodeLittleEndianFloat32 } from './codec';

export type { AppInfo, SystemBridge } from './domains/system';
export type {
  BleDeviceSummary,
  DevicesBridge,
  UsbDeviceSummary,
} from './domains/devices';
export type { AndroidGpsFix, GpsBridge } from './domains/gps';
export type {
  LocalPmtilesFile,
  PmtilesRangeProbeResult,
  SavedFileResult,
  StorageBridge,
} from './domains/storage';
export { SPECTRUM_CHANNELS, type SpectrumBridge };

const inTauri = isTauriRuntime();

// Typed domain namespaces (preferred for new/refactored components and stores)
export const system: SystemBridge = inTauri ? tauriSystemBridge : mockSystemBridge;
export const devices: DevicesBridge = inTauri ? tauriDevicesBridge : mockDevicesBridge;
export const gps: GpsBridge = inTauri ? tauriGpsBridge : mockGpsBridge;
export const storage: StorageBridge = inTauri ? tauriStorageBridge : mockStorageBridge;
export const spectrum: SpectrumBridge = inTauri ? tauriSpectrumBridge : mockSpectrumBridge;

// Flat backward-compatible re-exports for existing component imports
export const getAppInfo = system.getAppInfo;
export const pingKotlinBridge = system.pingKotlinBridge;
export const startForegroundService = system.startForegroundService;
export const stopForegroundService = system.stopForegroundService;

export const listUsbDevices = devices.listUsbDevices;
export const testUsbFdHandoff = devices.testUsbFdHandoff;
export const scanBleDevices = devices.scanBleDevices;

export const startGps = gps.startGps;
export const stopGps = gps.stopGps;
export const getLatestGpsFix = gps.getLatestGpsFix;

export const listLocalPmtiles = storage.listLocalPmtiles;
export const importPmtilesViaSaf = storage.importPmtilesViaSaf;
export const exportSampleSpectrumViaSaf = storage.exportSampleSpectrumViaSaf;
export const probePmtilesRange = storage.probePmtilesRange;

export const startSpectrumStream = spectrum.startSpectrumStream;
export const stopSpectrumStream = spectrum.stopSpectrumStream;
