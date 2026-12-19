import { convertFileSrc } from '@tauri-apps/api/core';
import type { StyleSpecification } from 'maplibre-gl';
import {
  isTauriRuntime,
  type GpsFixDto,
  type MappingBufferDto,
  type MapTrackDto,
  type PmtilesHeaderInfoDto,
  type SpatialKrigingGridDto,
  type TrackPointDto,
} from '$lib/bridge';

export type LutName = 'inferno' | 'viridis' | 'turbo';
export type TrackMetric = 'doseRate' | 'cps';
export type SurfaceLayerMode = 'points' | 'krigingMean' | 'krigingStderr';

export interface OnlineBasemapPreset {
  id: string;
  label: string;
  description: string;
  url: string;
  attribution: string;
  maxZoom: number;
}

export type BasemapSource =
  | { kind: 'pmtiles'; name: string }
  | {
      kind: 'online';
      id: string;
      label: string;
      url: string;
      attribution: string;
      maxZoom: number;
    }
  | { kind: 'none' };

export interface NormalizedTrackPoint {
  id: string;
  trackName: string;
  timestamp: number;
  latitude: number;
  longitude: number;
  altitude: number | null;
  countRate: number | null;
  doseRate: number | null;
}

export interface NamedTrack {
  id: string;
  name: string;
  source: 'live' | 'buffer' | 'imported';
  points: NormalizedTrackPoint[];
}

export interface TrackStats {
  pointCount: number;
  peakCps: number | null;
  peakDoseRate: number | null;
  distanceMeters: number;
  minMetric: number;
  maxMetric: number;
}

export const ONLINE_BASEMAP_PRESETS: readonly OnlineBasemapPreset[] = [
  {
    id: 'osm',
    label: 'OpenStreetMap',
    description: 'Standard community street map',
    url: 'https://tile.openstreetmap.org/{z}/{x}/{y}.png',
    attribution:
      '© <a href="https://www.openstreetmap.org/copyright" target="_blank" rel="noopener noreferrer">OpenStreetMap contributors</a>',
    maxZoom: 19,
  },
  {
    id: 'opentopo',
    label: 'OpenTopoMap',
    description: 'Topographic contours & elevation shading for field surveys',
    url: 'https://tile.opentopomap.org/{z}/{x}/{y}.png',
    attribution:
      '© <a href="https://www.openstreetmap.org/copyright" target="_blank" rel="noopener noreferrer">OpenStreetMap contributors</a>, SRTM | © <a href="https://opentopomap.org" target="_blank" rel="noopener noreferrer">OpenTopoMap</a> (CC-BY-SA)',
    maxZoom: 17,
  },
  {
    id: 'esri-satellite',
    label: 'ESRI World Imagery',
    description: 'High-resolution satellite & aerial imagery',
    url: 'https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/{z}/{y}/{x}',
    attribution:
      'Tiles © <a href="https://www.esri.com" target="_blank" rel="noopener noreferrer">Esri</a> — Source: Esri, Maxar, Earthstar Geographics',
    maxZoom: 18,
  },
  {
    id: 'carto-dark',
    label: 'Carto Dark Matter',
    description: 'High-contrast dark raster tiles for LUT tracks',
    url: 'https://basemaps.cartocdn.com/dark_all/{z}/{x}/{y}.png',
    attribution:
      '© <a href="https://www.openstreetmap.org/copyright" target="_blank" rel="noopener noreferrer">OpenStreetMap contributors</a> © <a href="https://carto.com/attributions" target="_blank" rel="noopener noreferrer">CARTO</a>',
    maxZoom: 19,
  },
];

// 6-stop perceptual color ramps (RGB 0..255)
const LUT_STOPS: Record<LutName, readonly [number, number, number][]> = {
  inferno: [
    [10, 7, 36],
    [87, 16, 110],
    [188, 55, 84],
    [249, 142, 9],
    [252, 221, 108],
    [252, 255, 164],
  ],
  viridis: [
    [68, 1, 84],
    [59, 82, 139],
    [33, 145, 140],
    [94, 201, 98],
    [200, 224, 32],
    [253, 231, 37],
  ],
  turbo: [
    [48, 18, 59],
    [62, 155, 254],
    [24, 219, 198],
    [162, 252, 60],
    [251, 128, 34],
    [122, 4, 3],
  ],
};

export function sampleLut(lut: LutName, t: number): string {
  const stops = LUT_STOPS[lut];
  const clamped = Number.isFinite(t) ? Math.max(0, Math.min(1, t)) : 0;
  const scaled = clamped * (stops.length - 1);
  const idx = Math.min(stops.length - 2, Math.floor(scaled));
  const frac = scaled - idx;
  const a = stops[idx];
  const b = stops[idx + 1];
  const r = Math.round(a[0] + (b[0] - a[0]) * frac);
  const g = Math.round(a[1] + (b[1] - a[1]) * frac);
  const bl = Math.round(a[2] + (b[2] - a[2]) * frac);
  return `#${r.toString(16).padStart(2, '0')}${g.toString(16).padStart(2, '0')}${bl.toString(16).padStart(2, '0')}`;
}

export function lutCssGradient(lut: LutName): string {
  const stops = LUT_STOPS[lut].map(
    ([r, g, b], i, arr) => `rgb(${r}, ${g}, ${b}) ${Math.round((i / (arr.length - 1)) * 100)}%`,
  );
  return `linear-gradient(90deg, ${stops.join(', ')})`;
}

export function normalizeTimestampMs(ts: number): number {
  if (!Number.isFinite(ts) || ts <= 0) return Date.now();
  // Timestamps < 1e11 are Unix seconds; otherwise milliseconds
  return ts < 1e11 ? ts * 1000 : ts;
}

export function formatTimestamp(ts: number): string {
  const d = new Date(normalizeTimestampMs(ts));
  if (Number.isNaN(d.getTime())) return '—';
  return d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' });
}

export function formatDateTime(ts: number): string {
  const d = new Date(normalizeTimestampMs(ts));
  if (Number.isNaN(d.getTime())) return '—';
  return d.toLocaleString([], {
    month: 'short',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
  });
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return '—';
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function formatDistance(meters: number): string {
  if (!Number.isFinite(meters) || meters <= 0) return '0 m';
  if (meters < 1000) return `${Math.round(meters)} m`;
  return `${(meters / 1000).toFixed(2)} km`;
}

export function formatDoseRate(dr: number | null): string {
  if (dr === null || !Number.isFinite(dr)) return '—';
  if (dr >= 100) return `${dr.toFixed(1)} µSv/h`;
  if (dr >= 10) return `${dr.toFixed(2)} µSv/h`;
  return `${dr.toFixed(3)} µSv/h`;
}

export function formatCps(cps: number | null): string {
  if (cps === null || !Number.isFinite(cps)) return '—';
  if (cps >= 1000) return `${cps.toFixed(0)} cps`;
  return `${cps.toFixed(1)} cps`;
}

export function formatSpeedKmh(speedMps: number | null): string {
  if (speedMps === null || !Number.isFinite(speedMps)) return '—';
  return `${(speedMps * 3.6).toFixed(1)} km/h`;
}

export function haversineMeters(lat1: number, lon1: number, lat2: number, lon2: number): number {
  const R = 6_371_000;
  const toRad = (deg: number) => (deg * Math.PI) / 180;
  const dLat = toRad(lat2 - lat1);
  const dLon = toRad(lon2 - lon1);
  const a =
    Math.sin(dLat / 2) * Math.sin(dLat / 2) +
    Math.cos(toRad(lat1)) * Math.cos(toRad(lat2)) * Math.sin(dLon / 2) * Math.sin(dLon / 2);
  return 2 * R * Math.atan2(Math.sqrt(a), Math.sqrt(1 - a));
}

export function collectTracks(
  breadcrumbs: TrackPointDto[],
  mappingBuffers: Record<string, MappingBufferDto>,
  importedTracks: MapTrackDto[],
  liveAltitude: number | null,
): NamedTrack[] {
  const tracks: NamedTrack[] = [];

  if (breadcrumbs.length > 0) {
    tracks.push({
      id: 'live-gps',
      name: 'Live Breadcrumbs',
      source: 'live',
      points: breadcrumbs.map((pt, i) => ({
        id: `live-${i}-${pt.timestamp}`,
        trackName: 'Live Breadcrumbs',
        timestamp: pt.timestamp,
        latitude: pt.latitude,
        longitude: pt.longitude,
        altitude: i === breadcrumbs.length - 1 ? liveAltitude : null,
        countRate: pt.countRate,
        doseRate: pt.doseRate,
      })),
    });
  }

  for (const [loggerName, buffer] of Object.entries(mappingBuffers)) {
    const validPts: NormalizedTrackPoint[] = [];
    buffer.points.forEach((pt, i) => {
      if (pt.latitude !== null && pt.longitude !== null) {
        validPts.push({
          id: `buf-${loggerName}-${i}-${pt.timestamp}`,
          trackName: loggerName,
          timestamp: pt.timestamp,
          latitude: pt.latitude,
          longitude: pt.longitude,
          altitude: null,
          countRate: pt.countRate,
          doseRate: pt.doseRate,
        });
      }
    });
    if (validPts.length > 0) {
      tracks.push({
        id: `buffer-${loggerName}`,
        name: loggerName,
        source: 'buffer',
        points: validPts,
      });
    }
  }

  importedTracks.forEach((track, idx) => {
    if (track.points.length === 0) return;
    tracks.push({
      id: `imported-${idx}-${track.name}`,
      name: track.name,
      source: 'imported',
      points: track.points.map((pt, i) => ({
        id: `imp-${idx}-${i}-${pt.timestamp}`,
        trackName: track.name,
        timestamp: pt.timestamp,
        latitude: pt.latitude,
        longitude: pt.longitude,
        altitude: null,
        countRate: pt.countRate,
        doseRate: pt.doseRate,
      })),
    });
  });

  return tracks;
}

export function getMetricValue(pt: NormalizedTrackPoint, metric: TrackMetric): number | null {
  return metric === 'doseRate' ? pt.doseRate : pt.countRate;
}

export function computeTrackStats(tracks: NamedTrack[], metric: TrackMetric): TrackStats {
  let pointCount = 0;
  let peakCps: number | null = null;
  let peakDoseRate: number | null = null;
  let distanceMeters = 0;
  let minMetric = Infinity;
  let maxMetric = -Infinity;

  for (const track of tracks) {
    const pts = track.points;
    pointCount += pts.length;
    for (let i = 0; i < pts.length; i++) {
      const pt = pts[i];
      if (pt.countRate !== null && Number.isFinite(pt.countRate)) {
        peakCps = peakCps === null ? pt.countRate : Math.max(peakCps, pt.countRate);
      }
      if (pt.doseRate !== null && Number.isFinite(pt.doseRate)) {
        peakDoseRate = peakDoseRate === null ? pt.doseRate : Math.max(peakDoseRate, pt.doseRate);
      }
      const val = getMetricValue(pt, metric);
      if (val !== null && Number.isFinite(val)) {
        if (val < minMetric) minMetric = val;
        if (val > maxMetric) maxMetric = val;
      }
      if (i > 0) {
        const prev = pts[i - 1];
        distanceMeters += haversineMeters(prev.latitude, prev.longitude, pt.latitude, pt.longitude);
      }
    }
  }

  if (!Number.isFinite(minMetric) || !Number.isFinite(maxMetric)) {
    minMetric = 0;
    maxMetric = metric === 'doseRate' ? 0.5 : 100;
  } else if (maxMetric - minMetric < 1e-6) {
    maxMetric = minMetric + (metric === 'doseRate' ? 0.1 : 10);
  }

  return {
    pointCount,
    peakCps,
    peakDoseRate,
    distanceMeters,
    minMetric,
    maxMetric,
  };
}

export type GeoJsonPosition = [number, number];

export interface GeoJsonPointGeometry {
  type: 'Point';
  coordinates: GeoJsonPosition;
}

export interface GeoJsonLineStringGeometry {
  type: 'LineString';
  coordinates: GeoJsonPosition[];
}

export interface GeoJsonPolygonGeometry {
  type: 'Polygon';
  coordinates: GeoJsonPosition[][];
}

export type GeoJsonGeometry =
  | GeoJsonPointGeometry
  | GeoJsonLineStringGeometry
  | GeoJsonPolygonGeometry;

export interface GeoJsonFeature<G extends GeoJsonGeometry = GeoJsonGeometry> {
  type: 'Feature';
  geometry: G;
  properties: Record<string, unknown>;
}

export interface GeoJsonFeatureCollection<G extends GeoJsonGeometry = GeoJsonGeometry> {
  type: 'FeatureCollection';
  features: GeoJsonFeature<G>[];
}

export function buildTrackGeoJson(
  tracks: NamedTrack[],
  metric: TrackMetric,
  lut: LutName,
  stats: TrackStats,
): {
  lines: GeoJsonFeatureCollection<GeoJsonLineStringGeometry>;
  points: GeoJsonFeatureCollection<GeoJsonPointGeometry>;
} {
  const span = Math.max(1e-9, stats.maxMetric - stats.minMetric);

  const lineFeatures: GeoJsonFeature<GeoJsonLineStringGeometry>[] = [];
  const pointFeatures: GeoJsonFeature<GeoJsonPointGeometry>[] = [];

  for (const track of tracks) {
    if (track.points.length >= 2) {
      lineFeatures.push({
        type: 'Feature',
        geometry: {
          type: 'LineString',
          coordinates: track.points.map((pt) => [pt.longitude, pt.latitude]),
        },
        properties: {
          trackId: track.id,
          trackName: track.name,
          source: track.source,
        },
      });
    }

    for (const pt of track.points) {
      const val = getMetricValue(pt, metric);
      const t = val !== null && Number.isFinite(val) ? (val - stats.minMetric) / span : 0.18;
      const color = val !== null && Number.isFinite(val) ? sampleLut(lut, t) : '#38bdf8';
      pointFeatures.push({
        type: 'Feature',
        geometry: {
          type: 'Point',
          coordinates: [pt.longitude, pt.latitude],
        },
        properties: {
          id: pt.id,
          trackName: pt.trackName,
          timestamp: pt.timestamp,
          latitude: pt.latitude,
          longitude: pt.longitude,
          altitude: pt.altitude,
          countRate: pt.countRate,
          doseRate: pt.doseRate,
          color,
        },
      });
    }
  }

  return {
    lines: { type: 'FeatureCollection', features: lineFeatures },
    points: { type: 'FeatureCollection', features: pointFeatures },
  };
}

export function buildKrigingGeoJson(
  grid: SpatialKrigingGridDto | null,
  mode: SurfaceLayerMode,
  lut: LutName,
): GeoJsonFeatureCollection<GeoJsonPolygonGeometry> {
  if (!grid || mode === 'points' || grid.rows < 2 || grid.cols < 2) {
    return { type: 'FeatureCollection', features: [] };
  }
  const vals = mode === 'krigingStderr' ? grid.stderr : grid.mean;
  const [lo, hi] = mode === 'krigingStderr' ? grid.stderrRange : grid.meanRange;
  const span = Math.max(1e-9, hi - lo);
  const halfDLat = (0.5 * (grid.latMax - grid.latMin)) / grid.rows;
  const halfDLon = (0.5 * (grid.lonMax - grid.lonMin)) / grid.cols;

  const features: GeoJsonFeature<GeoJsonPolygonGeometry>[] = [];
  for (let r = 0; r < grid.rows; r++) {
    const latC = grid.lats[r];
    for (let c = 0; c < grid.cols; c++) {
      const val = vals[r * grid.cols + c];
      if (!Number.isFinite(val)) continue;
      const lonC = grid.lons[c];
      const color = sampleLut(lut, (val - lo) / span);
      const lat0 = latC - halfDLat;
      const lat1 = latC + halfDLat;
      const lon0 = lonC - halfDLon;
      const lon1 = lonC + halfDLon;
      features.push({
        type: 'Feature',
        geometry: {
          type: 'Polygon',
          coordinates: [
            [
              [lon0, lat0],
              [lon1, lat0],
              [lon1, lat1],
              [lon0, lat1],
              [lon0, lat0],
            ],
          ],
        },
        properties: { value: val, color },
      });
    }
  }
  return { type: 'FeatureCollection', features };
}

/** Creates a geodesic circle polygon approximating a GPS accuracy ring in meters. */
function buildCirclePolygon(lon: number, lat: number, radiusMeters: number, steps = 40): GeoJsonPosition[] {
  const coords: GeoJsonPosition[] = [];
  const earthRadius = 6_371_000;
  const latRad = (lat * Math.PI) / 180;
  const dLat = (radiusMeters / earthRadius) * (180 / Math.PI);
  const dLon = dLat / Math.max(0.01, Math.cos(latRad));

  for (let i = 0; i <= steps; i++) {
    const theta = (i / steps) * Math.PI * 2;
    coords.push([lon + dLon * Math.cos(theta), lat + dLat * Math.sin(theta)]);
  }
  return coords;
}

export function buildGpsGeoJson(
  fix: GpsFixDto | null,
  accuracyMeters = 12,
): {
  point: GeoJsonFeatureCollection<GeoJsonPointGeometry>;
  accuracy: GeoJsonFeatureCollection<GeoJsonPolygonGeometry>;
} {
  if (!fix || fix.latitude === null || fix.longitude === null) {
    return {
      point: { type: 'FeatureCollection', features: [] },
      accuracy: { type: 'FeatureCollection', features: [] },
    };
  }

  const radius = Math.max(4, Math.min(250, accuracyMeters));
  return {
    point: {
      type: 'FeatureCollection',
      features: [
        {
          type: 'Feature',
          geometry: { type: 'Point', coordinates: [fix.longitude, fix.latitude] },
          properties: {
            valid: fix.valid,
            source: fix.source,
            course: fix.course ?? 0,
          },
        },
      ],
    },
    accuracy: {
      type: 'FeatureCollection',
      features: [
        {
          type: 'Feature',
          geometry: {
            type: 'Polygon',
            coordinates: [buildCirclePolygon(fix.longitude, fix.latitude, radius)],
          },
          properties: { radius },
        },
      ],
    },
  };
}

export function hasWebGLSupport(): boolean {
  if (typeof document === 'undefined') return false;
  try {
    const canvas = document.createElement('canvas');
    const gl =
      canvas.getContext('webgl2', { failIfMajorPerformanceCaveat: false }) ??
      canvas.getContext('webgl', { failIfMajorPerformanceCaveat: false });
    if (!gl) return false;
    const ext = gl.getExtension('WEBGL_lose_context');
    ext?.loseContext();
    return true;
  } catch {
    return false;
  }
}

export function buildLocalPmtilesUrl(name: string): string {
  const trimmed = name.trim();
  if (isTauriRuntime()) {
    return `pmtiles://${convertFileSrc(trimmed, 'pmtiles-local')}`;
  }
  const encoded = encodeURIComponent(trimmed);
  return `pmtiles://http://pmtiles-local.localhost/${encoded}`;
}

export function buildMapStyle(
  source: BasemapSource,
  header: PmtilesHeaderInfoDto | null,
  isDark: boolean,
): StyleSpecification {
  const bgColor = isDark ? '#090d14' : '#e2e8f0';

  if (source.kind === 'online') {
    return {
      version: 8,
      sources: {
        'basemap-raster': {
          type: 'raster',
          tiles: [source.url],
          tileSize: 256,
          maxzoom: source.maxZoom,
          attribution: source.attribution,
        },
      },
      layers: [
        {
          id: 'basemap-bg',
          type: 'background',
          paint: { 'background-color': bgColor },
        },
        {
          id: 'basemap-raster-layer',
          type: 'raster',
          source: 'basemap-raster',
          paint: {
            'raster-opacity': 0.96,
          },
        },
      ],
    };
  }

  if (source.kind === 'pmtiles') {
    const url = buildLocalPmtilesUrl(source.name);
    const isRaster = header ? header.isRaster : false;

    if (isRaster) {
      return {
        version: 8,
        sources: {
          'pmtiles-local': {
            type: 'raster',
            url,
            tileSize: 256,
          },
        },
        layers: [
          {
            id: 'basemap-bg',
            type: 'background',
            paint: { 'background-color': bgColor },
          },
          {
            id: 'pmtiles-raster-layer',
            type: 'raster',
            source: 'pmtiles-local',
          },
        ],
      };
    }

    // Vector PMTiles (MVT) — clean theme-aware layers for Protomaps / OpenMapTiles schemas
    const waterColor = isDark ? '#0f172a' : '#bae6fd';
    const earthColor = isDark ? '#111827' : '#f1f5f9';
    const parkColor = isDark ? '#0f241d' : '#dcfce7';
    const buildingColor = isDark ? '#1e293b' : '#cbd5e1';
    const roadColor = isDark ? '#334155' : '#94a3b8';
    const boundaryColor = isDark ? '#475569' : '#64748b';

    return {
      version: 8,
      sources: {
        'pmtiles-local': {
          type: 'vector',
          url,
        },
      },
      layers: [
        {
          id: 'basemap-bg',
          type: 'background',
          paint: { 'background-color': earthColor },
        },
        {
          id: 'pmtiles-earth',
          type: 'fill',
          source: 'pmtiles-local',
          'source-layer': 'earth',
          paint: { 'fill-color': earthColor },
        },
        {
          id: 'pmtiles-landuse',
          type: 'fill',
          source: 'pmtiles-local',
          'source-layer': 'landuse',
          paint: { 'fill-color': parkColor, 'fill-opacity': 0.65 },
        },
        {
          id: 'pmtiles-water',
          type: 'fill',
          source: 'pmtiles-local',
          'source-layer': 'water',
          paint: { 'fill-color': waterColor },
        },
        {
          id: 'pmtiles-buildings',
          type: 'fill',
          source: 'pmtiles-local',
          'source-layer': 'buildings',
          paint: { 'fill-color': buildingColor, 'fill-opacity': 0.7 },
        },
        {
          id: 'pmtiles-roads',
          type: 'line',
          source: 'pmtiles-local',
          'source-layer': 'roads',
          paint: {
            'line-color': roadColor,
            'line-width': ['interpolate', ['linear'], ['zoom'], 6, 0.5, 14, 2.2],
          },
        },
        {
          id: 'pmtiles-transportation',
          type: 'line',
          source: 'pmtiles-local',
          'source-layer': 'transportation',
          paint: {
            'line-color': roadColor,
            'line-width': ['interpolate', ['linear'], ['zoom'], 6, 0.5, 14, 2.2],
          },
        },
        {
          id: 'pmtiles-boundaries',
          type: 'line',
          source: 'pmtiles-local',
          'source-layer': 'boundaries',
          paint: {
            'line-color': boundaryColor,
            'line-width': 1,
            'line-dasharray': [2, 2],
          },
        },
      ],
    };
  }

  return {
    version: 8,
    sources: {},
    layers: [
      {
        id: 'basemap-bg',
        type: 'background',
        paint: { 'background-color': bgColor },
      },
    ],
  };
}
