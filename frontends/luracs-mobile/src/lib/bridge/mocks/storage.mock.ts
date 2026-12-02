import type { StorageBridge } from '../domains/storage';

export const mockStorageBridge: StorageBridge = {
  listLocalPmtiles: async () => [{ name: 'sample.pmtiles', size_bytes: 4096 }],
  importPmtilesViaSaf: async () => ({ name: 'mock-import.pmtiles', size_bytes: 16384 }),
  exportSampleSpectrumViaSaf: async () => ({
    uri: 'content://mock/downloads/luracs-snapshot.json',
    display_name: 'luracs-snapshot.json',
    bytes_written: 182,
  }),
  probePmtilesRange: async (name: string, start = 0, end = 31) => ({
    url: `http://pmtiles-local.localhost/${encodeURIComponent(name)}`,
    status: 206,
    content_range: `bytes ${start}-${end}/4096`,
    byte_length: end - start + 1,
    preview: 'PMTiles\\x03luracs-file-backed-range',
  }),
};
