import { invoke } from '@tauri-apps/api/core';
import type {
  DeleteLibraryItemRequestDto,
  ExportLibraryItemsRequestDto,
  ExportModeDto,
  ExportResultDto,
  ImportedSafFile,
  LibraryInventoryDto,
  SaveLibraryInstrumentRequestDto,
  UpdateLibraryRoisRequestDto,
  UpdateLibrarySpectrumRequestDto,
} from '../types';

export interface LibraryBridge {
  readonly listLibraryItems: () => Promise<LibraryInventoryDto>;
  readonly loadLibraryItem: (kind: string, path: string, target?: string | null) => Promise<void>;
  readonly updateLibrarySpectrum: (request: UpdateLibrarySpectrumRequestDto) => Promise<void>;
  readonly renameLibrarySpectrogram: (oldPath: string, newName: string) => Promise<void>;
  readonly updateLibraryRois: (request: UpdateLibraryRoisRequestDto) => Promise<void>;
  readonly saveLibraryInstrument: (request: SaveLibraryInstrumentRequestDto) => Promise<void>;
  readonly deleteLibraryItems: (items: DeleteLibraryItemRequestDto[]) => Promise<void>;
  readonly importFilesViaSaf: (mimeTypes?: string[] | null) => Promise<ImportedSafFile[]>;
  readonly importLibraryZipViaSaf: () => Promise<ImportedSafFile | null>;
  readonly exportLibraryItems: (request: ExportLibraryItemsRequestDto) => Promise<ExportResultDto>;
  readonly exportFullLibraryZip: (mode?: ExportModeDto | null) => Promise<ExportResultDto>;
}

export const tauriLibraryBridge: LibraryBridge = {
  listLibraryItems: () => invoke<LibraryInventoryDto>('list_library_items'),
  loadLibraryItem: (kind: string, path: string, target?: string | null) =>
    invoke<void>('load_library_item', { kind, path, target: target ?? null }),
  updateLibrarySpectrum: (request: UpdateLibrarySpectrumRequestDto) =>
    invoke<void>('update_library_spectrum', { request }),
  renameLibrarySpectrogram: (oldPath: string, newName: string) =>
    invoke<void>('rename_library_spectrogram', { oldPath, newName }),
  updateLibraryRois: (request: UpdateLibraryRoisRequestDto) =>
    invoke<void>('update_library_rois', { request }),
  saveLibraryInstrument: (request: SaveLibraryInstrumentRequestDto) =>
    invoke<void>('save_library_instrument', { request }),
  deleteLibraryItems: (items: DeleteLibraryItemRequestDto[]) =>
    invoke<void>('delete_library_items', { items }),
  importFilesViaSaf: (mimeTypes?: string[] | null) =>
    invoke<ImportedSafFile[]>('import_files_via_saf', { mimeTypes: mimeTypes ?? null }),
  importLibraryZipViaSaf: () => invoke<ImportedSafFile | null>('import_library_zip_via_saf'),
  exportLibraryItems: (request: ExportLibraryItemsRequestDto) =>
    invoke<ExportResultDto>('export_library_items', { request }),
  exportFullLibraryZip: (mode?: ExportModeDto | null) =>
    invoke<ExportResultDto>('export_full_library_zip', { mode: mode ?? null }),
};
