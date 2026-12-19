import { invoke } from '@tauri-apps/api/core';
import type {
  ExportModeDto,
  ExportResultDto,
  PeakFeaturesDto,
  SpectraSnapshotDto,
  SpectrumExportFormatDto,
} from '../types';

export interface SpectraBridge {
  readonly getSpectraSnapshot: () => Promise<SpectraSnapshotDto>;
  readonly setSpectrumVisibility: (name: string, visible: boolean) => Promise<void>;
  readonly setSpectrumColor: (
    name: string,
    color: string,
    role?: 'foreground' | 'background',
  ) => Promise<void>;
  readonly setSpectrumBackgroundFromLibrary: (
    targetSpectrum: string,
    libraryPath: string,
  ) => Promise<void>;
  readonly setSpectrumBackgroundViaSaf: (targetSpectrum: string) => Promise<void>;
  readonly setSpectrumContinuumBackground: (
    targetSpectrum: string,
    method: 'snip' | 'arpls',
    maxHalfWindow?: number | null,
  ) => Promise<void>;
  readonly clearSpectrumBackground: (name: string) => Promise<void>;
  readonly removeSpectrum: (name: string) => Promise<void>;
  readonly saveSpectrumToLibrary: (name: string) => Promise<void>;
  readonly exportActiveSpectrum: (params: {
    spectrumName?: string | null;
    format: SpectrumExportFormatDto;
    mode?: ExportModeDto | null;
    fileName?: string | null;
  }) => Promise<ExportResultDto>;
  readonly setTabbedSpectrumView: (
    enabled: boolean,
    activeSpectrum?: string | null,
  ) => Promise<void>;
  readonly computePeakFeatures: (energyKev: number) => Promise<PeakFeaturesDto>;
}

export const tauriSpectraBridge: SpectraBridge = {
  getSpectraSnapshot: () => invoke<SpectraSnapshotDto>('get_spectra_snapshot'),
  setSpectrumVisibility: (name: string, visible: boolean) =>
    invoke<void>('set_spectrum_visibility', { name, visible }),
  setSpectrumColor: (name: string, color: string, role?: 'foreground' | 'background') =>
    invoke<void>('set_spectrum_color', { name, role: role ?? null, color }),
  setSpectrumBackgroundFromLibrary: (targetSpectrum: string, libraryPath: string) =>
    invoke<void>('set_spectrum_background_from_library', { targetSpectrum, libraryPath }),
  setSpectrumBackgroundViaSaf: (targetSpectrum: string) =>
    invoke<void>('set_spectrum_background_via_saf', { targetSpectrum }),
  setSpectrumContinuumBackground: (
    targetSpectrum: string,
    method: 'snip' | 'arpls',
    maxHalfWindow?: number | null,
  ) =>
    invoke<void>('set_spectrum_continuum_background', {
      targetSpectrum,
      method,
      maxHalfWindow: maxHalfWindow ?? null,
    }),
  clearSpectrumBackground: (name: string) => invoke<void>('clear_spectrum_background', { name }),
  removeSpectrum: (name: string) => invoke<void>('remove_spectrum', { name }),
  saveSpectrumToLibrary: (name: string) => invoke<void>('save_spectrum_to_library', { name }),
  exportActiveSpectrum: ({ spectrumName, format, mode, fileName }) =>
    invoke<ExportResultDto>('export_active_spectrum', {
      spectrumName: spectrumName ?? null,
      format,
      mode: mode ?? null,
      fileName: fileName ?? null,
    }),
  setTabbedSpectrumView: (enabled: boolean, activeSpectrum?: string | null) =>
    invoke<void>('set_tabbed_spectrum_view', {
      enabled,
      activeSpectrum: activeSpectrum ?? null,
    }),
  computePeakFeatures: (energyKev: number) =>
    invoke<PeakFeaturesDto>('compute_peak_features', { energyKev }),
};
