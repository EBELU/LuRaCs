import { isTauriRuntime } from './runtime';
import { tauriCalibrationBridge, type CalibrationBridge } from './domains/calibration';
import { tauriCoreBridge, type CoreBridge, type Unsubscribe } from './domains/core';
import { tauriDevicesBridge, type DevicesBridge } from './domains/devices';
import { tauriDocsBridge, type DocsBridge } from './domains/docs';
import { tauriGpsBridge, type GpsBridge } from './domains/gps';
import { tauriLibraryBridge, type LibraryBridge } from './domains/library';
import { tauriLogsBridge, type LogsBridge } from './domains/logs';
import { tauriMapBridge, type MapBridge } from './domains/map';
import { tauriMeasureBridge, type MeasureBridge } from './domains/measure';
import { tauriNuclidesBridge, type NuclidesBridge } from './domains/nuclides';
import { tauriRoisBridge, type RoisBridge } from './domains/rois';
import { tauriSettingsBridge, type SettingsBridge } from './domains/settings';
import { tauriSpectraBridge, type SpectraBridge } from './domains/spectra';
import { tauriSpectrogramBridge, type SpectrogramBridge } from './domains/spectrogram';
import {
  SPECTRUM_CHANNELS,
  tauriSpectrumBridge,
  type SpectrumBridge,
} from './domains/spectrum';
import { tauriStorageBridge, type StorageBridge } from './domains/storage';
import { tauriSystemBridge, type SystemBridge } from './domains/system';

import { mockCalibrationBridge } from './mocks/calibration.mock';
import { mockCoreBridge } from './mocks/core.mock';
import { mockDevicesBridge } from './mocks/devices.mock';
import { mockDocsBridge } from './mocks/docs.mock';
import { mockGpsBridge } from './mocks/gps.mock';
import { mockLibraryBridge } from './mocks/library.mock';
import { mockLogsBridge } from './mocks/logs.mock';
import { mockMapBridge } from './mocks/map.mock';
import { mockMeasureBridge } from './mocks/measure.mock';
import { mockNuclidesBridge } from './mocks/nuclides.mock';
import { mockRoisBridge } from './mocks/rois.mock';
import { mockSettingsBridge } from './mocks/settings.mock';
import { mockSpectraBridge } from './mocks/spectra.mock';
import { mockSpectrogramBridge } from './mocks/spectrogram.mock';
import { mockSpectrumBridge } from './mocks/spectrum.mock';
import { mockStorageBridge } from './mocks/storage.mock';
import { mockSystemBridge } from './mocks/system.mock';

export { isTauriRuntime } from './runtime';
export {
  decodeLittleEndianFloat32,
  decodeSpectrogramFrame,
  decodeSpectrumFrame,
  encodeSpectrogramFrame,
  encodeSpectrumFrame,
} from './codec';
export * from './types';

export type {
  CalibrationBridge,
  CoreBridge,
  DevicesBridge,
  DocsBridge,
  GpsBridge,
  LibraryBridge,
  LogsBridge,
  MapBridge,
  MeasureBridge,
  NuclidesBridge,
  RoisBridge,
  SettingsBridge,
  SpectraBridge,
  SpectrogramBridge,
  SpectrumBridge,
  StorageBridge,
  SystemBridge,
  Unsubscribe,
};
export { SPECTRUM_CHANNELS };

const inTauri = isTauriRuntime();

// Typed 3-tier domain namespaces
export const core: CoreBridge = inTauri ? tauriCoreBridge : mockCoreBridge;
export const system: SystemBridge = inTauri ? tauriSystemBridge : mockSystemBridge;
export const devices: DevicesBridge = inTauri ? tauriDevicesBridge : mockDevicesBridge;
export const gps: GpsBridge = inTauri ? tauriGpsBridge : mockGpsBridge;
export const spectra: SpectraBridge = inTauri ? tauriSpectraBridge : mockSpectraBridge;
export const rois: RoisBridge = inTauri ? tauriRoisBridge : mockRoisBridge;
export const nuclides: NuclidesBridge = inTauri ? tauriNuclidesBridge : mockNuclidesBridge;
export const spectrogram: SpectrogramBridge = inTauri
  ? tauriSpectrogramBridge
  : mockSpectrogramBridge;
export const measure: MeasureBridge = inTauri ? tauriMeasureBridge : mockMeasureBridge;
export const library: LibraryBridge = inTauri ? tauriLibraryBridge : mockLibraryBridge;
export const map: MapBridge = inTauri ? tauriMapBridge : mockMapBridge;
export const calibration: CalibrationBridge = inTauri
  ? tauriCalibrationBridge
  : mockCalibrationBridge;
export const settings: SettingsBridge = inTauri ? tauriSettingsBridge : mockSettingsBridge;
export const logs: LogsBridge = inTauri ? tauriLogsBridge : mockLogsBridge;
export const docs: DocsBridge = inTauri ? tauriDocsBridge : mockDocsBridge;

// Backward-compatible legacy namespaces
export const storage: StorageBridge = inTauri ? tauriStorageBridge : mockStorageBridge;
export const spectrum: SpectrumBridge = inTauri ? tauriSpectrumBridge : mockSpectrumBridge;

// Flat backward-compatible re-exports
export const getBootstrapSnapshot = core.getBootstrapSnapshot;
export const subscribeCoreEvents = core.subscribeCoreEvents;
export const subscribeSpectrumFrames = core.subscribeSpectrumFrames;
export const subscribeSpectrogramFrames = core.subscribeSpectrogramFrames;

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
