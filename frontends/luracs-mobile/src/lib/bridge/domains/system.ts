import { invoke } from '@tauri-apps/api/core';

export interface AppInfo {
  version: string;
  platform: string;
  plugin_loaded: boolean;
}

export interface SystemBridge {
  readonly getAppInfo: () => Promise<AppInfo>;
  readonly pingKotlinBridge: (value: string) => Promise<string>;
  readonly startForegroundService: (title?: string, text?: string) => Promise<boolean>;
  readonly stopForegroundService: () => Promise<boolean>;
}

export const tauriSystemBridge: SystemBridge = {
  getAppInfo: () => invoke<AppInfo>('get_app_info'),
  pingKotlinBridge: (value: string) => invoke<string>('ping_kotlin_bridge', { value }),
  startForegroundService: (title?: string, text?: string) =>
    invoke<boolean>('start_foreground_service', { title, text }),
  stopForegroundService: () => invoke<boolean>('stop_foreground_service'),
};
