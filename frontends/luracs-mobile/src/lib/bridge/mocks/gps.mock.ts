import type { GpsBridge } from '../domains/gps';

export const mockGpsBridge: GpsBridge = {
  startGps: async () => true,
  stopGps: async () => false,
  getLatestGpsFix: async () => ({
    latitude: 52.52,
    longitude: 13.405,
    altitude: 42.0,
    speed_mps: 0.2,
    bearing: 90.0,
    accuracy_m: 4.5,
    timestamp_ms: Date.now(),
    provider: 'mock',
  }),
};
