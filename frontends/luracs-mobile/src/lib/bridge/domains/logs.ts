import { invoke } from '@tauri-apps/api/core';
import type { ExportModeDto, ExportResultDto } from '../types';

export interface LogsBridge {
  readonly getSystemLogs: (limit?: number | null) => Promise<string[]>;
  readonly clearSystemLogs: () => Promise<void>;
  readonly shareSystemLogs: (mode?: ExportModeDto | null) => Promise<ExportResultDto>;
}

export const tauriLogsBridge: LogsBridge = {
  getSystemLogs: (limit?: number | null) =>
    invoke<string[]>('get_system_logs', { limit: limit ?? null }),
  clearSystemLogs: () => invoke<void>('clear_system_logs'),
  shareSystemLogs: (mode?: ExportModeDto | null) =>
    invoke<ExportResultDto>('share_system_logs', { mode: mode ?? null }),
};
