import type { LibraryBridge } from '../domains/library';
import { mockEngine } from './state.mock';

export const mockLibraryBridge: LibraryBridge = {
  listLibraryItems: async () => mockEngine.listLibraryItems(),
  loadLibraryItem: async (kind, path) => mockEngine.loadLibraryItem(kind, path),
  updateLibrarySpectrum: async (request) => mockEngine.updateLibrarySpectrum(request),
  renameLibrarySpectrogram: async (oldPath, newName) =>
    mockEngine.renameLibrarySpectrogram(oldPath, newName),
  updateLibraryRois: async (request) => mockEngine.updateLibraryRois(request),
  saveLibraryInstrument: async (request) => mockEngine.saveLibraryInstrument(request),
  deleteLibraryItems: async (items) => mockEngine.deleteLibraryItems(items),
  importFilesViaSaf: async () => mockEngine.importFilesViaSaf(),
  importLibraryZipViaSaf: async () => ({
    uri: 'content://mock.documents/luracs_library.zip',
    displayName: 'luracs_library.zip',
    localPath: '/library/luracs_library.zip',
    sizeBytes: 128_000,
    mimeType: 'application/zip',
  }),
  exportLibraryItems: async (request) => mockEngine.exportLibraryItems(request),
  exportFullLibraryZip: async (mode) => ({
    mode: mode ?? 'saf',
    fileNames: ['luracs-library-backup.zip'],
    saved:
      (mode ?? 'saf') === 'saf'
        ? {
            uri: 'content://mock.documents/luracs-library-backup.zip',
            display_name: 'luracs-library-backup.zip',
            bytes_written: 1_536_000,
          }
        : null,
    shared: mode === 'share',
  }),
};
