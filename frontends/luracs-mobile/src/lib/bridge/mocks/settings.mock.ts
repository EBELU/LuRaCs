import type { SettingsBridge } from '../domains/settings';
import { mockEngine } from './state.mock';

export const mockSettingsBridge: SettingsBridge = {
  getSettings: async () => mockEngine.getSettings(),
  updateSettings: async (patches) => mockEngine.updateSettings(patches),
  listThemes: async () => mockEngine.listThemes(),
  setTheme: async (name) => mockEngine.setTheme(name),
};
