import { invoke } from '@tauri-apps/api/core';
import type {
  StartSpectrogramRequestDto,
  UpdateSpectrogramRoiRequestDto,
} from '../types';

export interface SpectrogramBridge {
  readonly startSpectrogram: (request: StartSpectrogramRequestDto) => Promise<void>;
  readonly setSpectrogramPaused: (name: string, paused: boolean) => Promise<void>;
  readonly closeSpectrogram: (name: string) => Promise<void>;
  readonly resizeSpectrogramDeque: (length: number) => Promise<void>;
  readonly exportSpectrogramToSpectrum: (params: {
    dbName: string;
    spectrumName: string;
    remark?: string | null;
    rowStart?: number | null;
    rowEnd?: number | null;
  }) => Promise<void>;
  readonly addSpectrogramRoi: (
    xLow: number,
    xHigh: number,
    alias?: string | null,
  ) => Promise<void>;
  readonly updateSpectrogramRoi: (request: UpdateSpectrogramRoiRequestDto) => Promise<void>;
  readonly removeSpectrogramRoi: (tag: string) => Promise<void>;
  readonly clearSpectrogramRois: () => Promise<void>;
}

export const tauriSpectrogramBridge: SpectrogramBridge = {
  startSpectrogram: (request: StartSpectrogramRequestDto) =>
    invoke<void>('start_spectrogram', { request }),
  setSpectrogramPaused: (name: string, paused: boolean) =>
    invoke<void>('set_spectrogram_paused', { name, paused }),
  closeSpectrogram: (name: string) => invoke<void>('close_spectrogram', { name }),
  resizeSpectrogramDeque: (length: number) => invoke<void>('resize_spectrogram_deque', { length }),
  exportSpectrogramToSpectrum: ({ dbName, spectrumName, remark, rowStart, rowEnd }) =>
    invoke<void>('export_spectrogram_to_spectrum', {
      dbName,
      spectrumName,
      remark: remark ?? null,
      rowStart: rowStart ?? null,
      rowEnd: rowEnd ?? null,
    }),
  addSpectrogramRoi: (xLow: number, xHigh: number, alias?: string | null) =>
    invoke<void>('add_spectrogram_roi', { xLow, xHigh, alias: alias ?? null }),
  updateSpectrogramRoi: (request: UpdateSpectrogramRoiRequestDto) =>
    invoke<void>('update_spectrogram_roi', { request }),
  removeSpectrogramRoi: (tag: string) => invoke<void>('remove_spectrogram_roi', { tag }),
  clearSpectrogramRois: () => invoke<void>('clear_spectrogram_rois'),
};
