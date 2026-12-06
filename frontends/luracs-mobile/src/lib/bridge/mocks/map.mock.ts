import type { MapBridge } from '../domains/map';
import { mockEngine } from './state.mock';

export const mockMapBridge: MapBridge = {
  listLocalPmtiles: async () => mockEngine.listLocalPmtiles(),
  importPmtilesViaSaf: async () => mockEngine.importPmtilesViaSaf(),
  deleteLocalPmtiles: async (name) => mockEngine.deleteLocalPmtiles(name),
  probePmtilesHeader: async (name) => mockEngine.probePmtilesHeader(name),
  probePmtilesRange: async (name, start = 0, end = 31) => ({
    url: `pmtiles-local://localhost/${encodeURIComponent(name)}`,
    status: 206,
    content_range: `bytes ${start}-${end}/2458624`,
    byte_length: end - start + 1,
    preview: 'PMTiles\\x03mock-header-bytes',
  }),
  importTrackViaSaf: async () => mockEngine.importTrackViaSaf(),
  exportTrackGeojson: async (params = {}) =>
    mockEngine.exportTrackGeojson(params.fileName, params.mode ?? 'saf'),
};
