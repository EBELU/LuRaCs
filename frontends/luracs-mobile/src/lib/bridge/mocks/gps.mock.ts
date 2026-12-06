import type { GpsBridge } from '../domains/gps';
import { mockEngine } from './state.mock';

export const mockGpsBridge: GpsBridge = {
  startGps: async () => mockEngine.startGps(),
  stopGps: async () => mockEngine.stopGps(),
  getLatestGpsFix: async () => mockEngine.getLatestAndroidGpsFix(),
  connectMockGps: async () => {
    mockEngine.startGps();
  },
  connectUsbSerialGps: async () => {
    mockEngine.startGps();
  },
};
