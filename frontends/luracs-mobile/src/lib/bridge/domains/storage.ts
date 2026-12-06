import { invoke } from '@tauri-apps/api/core';
import type {
  LocalPmtilesFile,
  PmtilesRangeProbeResult,
  SavedFileResult,
} from '../types';
import { tauriMapBridge } from './map';

export type { LocalPmtilesFile, PmtilesRangeProbeResult, SavedFileResult };

export interface StorageBridge {
  readonly listLocalPmtiles: () => Promise<LocalPmtilesFile[]>;
  readonly importPmtilesViaSaf: () => Promise<LocalPmtilesFile>;
  readonly exportSampleSpectrumViaSaf: () => Promise<SavedFileResult>;
  readonly probePmtilesRange: (
    name: string,
    start?: number,
    end?: number,
  ) => Promise<PmtilesRangeProbeResult>;
}

export const tauriStorageBridge: StorageBridge = {
  listLocalPmtiles: tauriMapBridge.listLocalPmtiles,
  importPmtilesViaSaf: tauriMapBridge.importPmtilesViaSaf,
  exportSampleSpectrumViaSaf: () => invoke<SavedFileResult>('export_sample_spectrum_via_saf'),
  probePmtilesRange: tauriMapBridge.probePmtilesRange,
};
