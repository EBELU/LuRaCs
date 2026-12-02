import type { SystemBridge } from '../domains/system';

export const mockSystemBridge: SystemBridge = {
  getAppInfo: async () => ({
    version: '0.1.0-mock',
    platform: 'web-browser',
    plugin_loaded: false,
  }),
  pingKotlinBridge: async (value: string) => `[mock] kotlin-bridge pong: ${value}`,
  startForegroundService: async () => true,
  stopForegroundService: async () => false,
};
