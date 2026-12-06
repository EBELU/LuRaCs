import type { LogsBridge } from '../domains/logs';
import { mockEngine } from './state.mock';

export const mockLogsBridge: LogsBridge = {
  getSystemLogs: async (limit) => mockEngine.getSystemLogs(limit),
  clearSystemLogs: async () => mockEngine.clearSystemLogs(),
  shareSystemLogs: async (mode) => mockEngine.shareSystemLogs(mode ?? 'share'),
};
