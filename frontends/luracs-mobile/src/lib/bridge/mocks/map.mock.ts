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
  computeTrackKriging: async ({ points, metric = 'doseRate', rows = 24, cols = 24 }) => {
    const valid = points
      .map((p) => ({
        lat: p.latitude,
        lon: p.longitude,
        val: metric === 'cps' ? (p.countRate ?? p.doseRate) : (p.doseRate ?? p.countRate),
      }))
      .filter(
        (s): s is { lat: number; lon: number; val: number } =>
          Number.isFinite(s.lat) && Number.isFinite(s.lon) && s.val !== null && Number.isFinite(s.val),
      );
    if (valid.length < 3) return null;
    const minLat = Math.min(...valid.map((s) => s.lat)) - 0.0004;
    const maxLat = Math.max(...valid.map((s) => s.lat)) + 0.0004;
    const minLon = Math.min(...valid.map((s) => s.lon)) - 0.0006;
    const maxLon = Math.max(...valid.map((s) => s.lon)) + 0.0006;
    const dLat = (maxLat - minLat) / rows;
    const dLon = (maxLon - minLon) / cols;
    const lats = Array.from({ length: rows }, (_, r) => minLat + (r + 0.5) * dLat);
    const lons = Array.from({ length: cols }, (_, c) => minLon + (c + 0.5) * dLon);
    const mean: number[] = [];
    const stderr: number[] = [];
    const lsDeg = Math.max(1e-4, 0.25 * Math.hypot(maxLat - minLat, maxLon - minLon));
    const priorStd = Math.max(0.02, Math.max(...valid.map((s) => s.val)) * 0.35);
    for (const lat of lats) {
      for (const lon of lons) {
        let wSum = 0;
        let wySum = 0;
        let kMax = 0;
        for (const s of valid) {
          const r2 = ((lat - s.lat) ** 2 + (lon - s.lon) ** 2) / (lsDeg * lsDeg);
          const k = Math.exp(-0.5 * r2);
          wSum += k;
          wySum += k * s.val;
          if (k > kMax) kMax = k;
        }
        mean.push(wSum > 1e-9 ? wySum / wSum : valid[0].val);
        stderr.push(priorStd * Math.sqrt(Math.max(0.01, 1 - kMax * kMax)));
      }
    }
    return {
      rows,
      cols,
      latMin: minLat,
      latMax: maxLat,
      lonMin: minLon,
      lonMax: maxLon,
      lats,
      lons,
      mean,
      stderr,
      meanRange: [Math.min(...mean), Math.max(...mean)],
      stderrRange: [Math.min(...stderr), Math.max(...stderr)],
      lengthScaleM: 45,
      uniquePoints: valid.length,
    };
  },
};
