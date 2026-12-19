import { convertFileSrc, invoke } from '@tauri-apps/api/core';
import type {
  ExportModeDto,
  ExportResultDto,
  LocalPmtilesFile,
  MapTrackDto,
  PmtilesHeaderInfoDto,
  PmtilesRangeProbeResult,
  SpatialKrigingGridDto,
  TrackPointDto,
} from '../types';

export interface MapBridge {
  readonly listLocalPmtiles: () => Promise<LocalPmtilesFile[]>;
  readonly importPmtilesViaSaf: () => Promise<LocalPmtilesFile>;
  readonly deleteLocalPmtiles: (name: string) => Promise<boolean>;
  readonly probePmtilesHeader: (name: string) => Promise<PmtilesHeaderInfoDto>;
  readonly probePmtilesRange: (
    name: string,
    start?: number,
    end?: number,
  ) => Promise<PmtilesRangeProbeResult>;
  readonly importTrackViaSaf: () => Promise<MapTrackDto | null>;
  readonly exportTrackGeojson: (params?: {
    dbName?: string | null;
    points?: TrackPointDto[] | null;
    fileName?: string | null;
    mode?: ExportModeDto | null;
  }) => Promise<ExportResultDto>;
  readonly computeTrackKriging: (params: {
    points: TrackPointDto[];
    metric?: 'doseRate' | 'cps';
    rows?: number;
    cols?: number;
  }) => Promise<SpatialKrigingGridDto | null>;
}

export const tauriMapBridge: MapBridge = {
  listLocalPmtiles: () => invoke<LocalPmtilesFile[]>('list_local_pmtiles'),
  importPmtilesViaSaf: () => invoke<LocalPmtilesFile>('import_pmtiles_via_saf'),
  deleteLocalPmtiles: (name: string) => invoke<boolean>('delete_local_pmtiles', { name }),
  probePmtilesHeader: (name: string) => invoke<PmtilesHeaderInfoDto>('probe_pmtiles_header', { name }),
  probePmtilesRange: async (
    name: string,
    start = 0,
    end = 31,
  ): Promise<PmtilesRangeProbeResult> => {
    const encoded = encodeURIComponent(name);
    const candidates = [
      convertFileSrc(name, 'pmtiles-local'),
      `http://pmtiles-local.localhost/${encoded}`,
      `pmtiles-local://localhost/${encoded}`,
    ];

    let lastError: unknown = null;
    for (const url of candidates) {
      try {
        const resp = await fetch(url, {
          method: 'GET',
          headers: { Range: `bytes=${start}-${end}` },
        });
        const buf = new Uint8Array(await resp.arrayBuffer());
        const preview = Array.from(buf.slice(0, 32))
          .map((b) =>
            b >= 32 && b <= 126
              ? String.fromCharCode(b)
              : `\\x${b.toString(16).padStart(2, '0')}`,
          )
          .join('');
        return {
          url,
          status: resp.status,
          content_range: resp.headers.get('content-range'),
          byte_length: buf.byteLength,
          preview,
        };
      } catch (err) {
        lastError = err;
      }
    }

    throw lastError instanceof Error ? lastError : new Error(String(lastError));
  },
  importTrackViaSaf: () => invoke<MapTrackDto | null>('import_track_via_saf'),
  exportTrackGeojson: (params = {}) =>
    invoke<ExportResultDto>('export_track_geojson', {
      dbName: params.dbName ?? null,
      points: params.points ?? null,
      fileName: params.fileName ?? null,
      mode: params.mode ?? null,
    }),
  computeTrackKriging: ({ points, metric, rows, cols }) =>
    invoke<SpatialKrigingGridDto | null>('compute_track_kriging', {
      points,
      metric: metric ?? null,
      rows: rows ?? null,
      cols: cols ?? null,
    }),
};
