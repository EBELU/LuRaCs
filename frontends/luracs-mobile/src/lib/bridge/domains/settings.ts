import { invoke } from '@tauri-apps/api/core';
import type {
  SettingsDto,
  SettingsPatchEntryDto,
  ThemeSummaryDto,
  ThemeTokensDto,
} from '../types';

export interface SettingsBridge {
  readonly getSettings: () => Promise<SettingsDto>;
  readonly updateSettings: (patches: SettingsPatchEntryDto[]) => Promise<SettingsDto>;
  readonly listThemes: () => Promise<ThemeSummaryDto[]>;
  readonly setTheme: (name: string) => Promise<ThemeTokensDto>;
}

export const tauriSettingsBridge: SettingsBridge = {
  getSettings: () => invoke<SettingsDto>('get_settings'),
  updateSettings: (patches: SettingsPatchEntryDto[]) =>
    invoke<SettingsDto>('update_settings', { patches }),
  listThemes: () => invoke<ThemeSummaryDto[]>('list_themes'),
  setTheme: (name: string) => invoke<ThemeTokensDto>('set_theme', { name }),
};
