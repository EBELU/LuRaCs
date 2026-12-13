import { invoke } from '@tauri-apps/api/core';
import type {
  AddRoiRequestDto,
  AutoMatchRoisRequestDto,
  ExportModeDto,
  ExportResultDto,
  PeakSearchDiagnosticsDto,
  PeakSearchRequestDto,
  RoiMatchResultDto,
  RoiSettingsPatchDto,
} from '../types';

export interface RoisBridge {
  readonly addRoi: (request: AddRoiRequestDto) => Promise<void>;
  readonly snapPeakRoi: (
    clickX: number,
    spectrumName?: string | null,
    ownerSpectrum?: string | null,
  ) => Promise<[number, number] | null>;
  readonly pasteRoiAt: (
    centerX: number,
    width?: number | null,
    ownerSpectrum?: string | null,
  ) => Promise<void>;
  readonly updateRoiBounds: (
    tag: string,
    xLow: number,
    xHigh: number,
    refit?: boolean,
  ) => Promise<void>;
  readonly updateRoiSettings: (tag: string, patch: RoiSettingsPatchDto) => Promise<void>;
  readonly selectRoi: (tag: string | null) => Promise<void>;
  readonly removeRoi: (tag: string) => Promise<void>;
  readonly clearAllRois: () => Promise<void>;
  readonly setRoiCps: (enabled: boolean) => Promise<void>;
  readonly setRoiBkgSub: (enabled: boolean) => Promise<void>;
  readonly saveRoisToLibrary: (name: string, ownerSpectrum?: string | null) => Promise<void>;
  readonly exportRoisCsv: (
    spectrumName?: string | null,
    mode?: ExportModeDto,
  ) => Promise<ExportResultDto>;
  readonly autoMatchRois: (request: AutoMatchRoisRequestDto) => Promise<RoiMatchResultDto[]>;
  readonly runPeakSearch: (request: PeakSearchRequestDto) => Promise<PeakSearchDiagnosticsDto>;
}

export const tauriRoisBridge: RoisBridge = {
  addRoi: (request: AddRoiRequestDto) => invoke<void>('add_roi', { request }),
  snapPeakRoi: (
    clickX: number,
    spectrumName?: string | null,
    ownerSpectrum?: string | null,
  ) =>
    invoke<[number, number] | null>('snap_peak_roi', {
      clickX,
      spectrumName: spectrumName ?? null,
      ownerSpectrum: ownerSpectrum ?? null,
    }),
  pasteRoiAt: (
    centerX: number,
    width?: number | null,
    ownerSpectrum?: string | null,
  ) =>
    invoke<void>('paste_roi_at', {
      centerX,
      width: width ?? null,
      ownerSpectrum: ownerSpectrum ?? null,
    }),
  updateRoiBounds: (tag: string, xLow: number, xHigh: number, refit = true) =>
    invoke<void>('update_roi_bounds', { tag, xLow, xHigh, refit }),
  updateRoiSettings: (tag: string, patch: RoiSettingsPatchDto) =>
    invoke<void>('update_roi_settings', { tag, patch }),
  selectRoi: (tag: string | null) => invoke<void>('select_roi', { tag }),
  removeRoi: (tag: string) => invoke<void>('remove_roi', { tag }),
  clearAllRois: () => invoke<void>('clear_all_rois'),
  setRoiCps: (enabled: boolean) => invoke<void>('set_roi_cps', { enabled }),
  setRoiBkgSub: (enabled: boolean) => invoke<void>('set_roi_bkg_sub', { enabled }),
  saveRoisToLibrary: (name: string, ownerSpectrum?: string | null) =>
    invoke<void>('save_rois_to_library', { name, ownerSpectrum: ownerSpectrum ?? null }),
  exportRoisCsv: (spectrumName?: string | null, mode: ExportModeDto = 'share') =>
    invoke<ExportResultDto>('export_rois_csv', { spectrumName: spectrumName ?? null, mode }),
  autoMatchRois: (request: AutoMatchRoisRequestDto) =>
    invoke<RoiMatchResultDto[]>('auto_match_rois', { request }),
  runPeakSearch: (request: PeakSearchRequestDto) =>
    invoke<PeakSearchDiagnosticsDto>('run_peak_search', { request }),
};
