import { invoke } from '@tauri-apps/api/core';
import type { ExportN42ReportRequestDto, ExportResultDto } from '../types';

export interface MeasureBridge {
  readonly exportN42Report: (request: ExportN42ReportRequestDto) => Promise<ExportResultDto>;
}

export const tauriMeasureBridge: MeasureBridge = {
  exportN42Report: (request: ExportN42ReportRequestDto) =>
    invoke<ExportResultDto>('export_n42_report', { request }),
};
