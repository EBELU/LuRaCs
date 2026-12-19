<script lang="ts">
  import { onMount } from 'svelte';
  import * as maplibregl from 'maplibre-gl';
  import maplibreWorkerUrl from 'maplibre-gl/dist/maplibre-gl-worker.mjs?url';
  import type { GeoJSONSource, MapLayerMouseEvent } from 'maplibre-gl';
  import 'maplibre-gl/dist/maplibre-gl.css';
  import { Protocol } from 'pmtiles';
  import {
    Activity,
    Compass,
    Database,
    Download,
    FileUp,
    Globe,
    Layers,
    LocateFixed,
    Navigation,
    Palette,
    Radiation,
    Route,
    Satellite,
    Share2,
    Trash2,
  } from '@lucide/svelte';
  import {
    isTauriRuntime,
    type ExportModeDto,
    type SpatialKrigingGridDto,
  } from '$lib/bridge';
  import { appStore, devicesStore, mapStore } from '$lib/stores';
  import { BottomSheet, type SheetSnap } from '$lib/ui';
  import OnlineMapSheet from './OnlineMapSheet.svelte';
  import TrackCallout from './TrackCallout.svelte';
  import {
    buildGpsGeoJson,
    buildKrigingGeoJson,
    buildMapStyle,
    buildTrackGeoJson,
    collectTracks,
    computeTrackStats,
    formatBytes,
    formatCps,
    formatDistance,
    formatDoseRate,
    formatSpeedKmh,
    getMetricValue,
    hasWebGLSupport,
    lutCssGradient,
    ONLINE_BASEMAP_PRESETS,
    sampleLut,
    type BasemapSource,
    type GeoJsonFeatureCollection,
    type GeoJsonPointGeometry,
    type LutName,
    type NamedTrack,
    type NormalizedTrackPoint,
    type SurfaceLayerMode,
    type TrackMetric,
  } from './mapUtils';

  const DEFAULT_CENTER: [number, number] = [12.5683, 55.6761];
  const DEFAULT_ZOOM = 13;

  const SOURCE_KRIGING_GRID = 'luracs-kriging-grid';
  const SOURCE_TRACK_LINES = 'luracs-track-lines';
  const SOURCE_TRACK_POINTS = 'luracs-track-points';
  const SOURCE_SELECTED_POINT = 'luracs-selected-point';
  const SOURCE_GPS_ACCURACY = 'luracs-gps-accuracy';
  const SOURCE_GPS_PUCK = 'luracs-gps-puck';

  const LAYER_KRIGING_FILL = 'luracs-kriging-fill-layer';
  const LAYER_TRACK_LINES = 'luracs-track-lines-layer';
  const LAYER_TRACK_POINTS = 'luracs-track-points-layer';
  const LAYER_SELECTED_POINT = 'luracs-selected-point-layer';
  const LAYER_GPS_ACCURACY_FILL = 'luracs-gps-accuracy-fill';
  const LAYER_GPS_ACCURACY_LINE = 'luracs-gps-accuracy-line';
  const LAYER_GPS_PUCK_HALO = 'luracs-gps-puck-halo';
  const LAYER_GPS_PUCK_CORE = 'luracs-gps-puck-core';

  const LUT_ORDER: readonly LutName[] = ['inferno', 'viridis', 'turbo'];

  let mapContainerEl = $state<HTMLDivElement | null>(null);
  let mapInstance = $state.raw<maplibregl.Map | null>(null);
  let styleReady = $state(false);
  let webglUnavailable = $state(false);
  let hasAutoCenteredOnGps = false;

  let sheetSnap = $state<SheetSnap>('peek');
  let layersSheetOpen = $state(false);
  let exportMenuOpen = $state(false);
  let followGps = $state(false);
  let metric = $state<TrackMetric>('doseRate');
  let lut = $state<LutName>('inferno');
  let surfaceMode = $state<SurfaceLayerMode>('points');
  let krigingGrid = $state<SpatialKrigingGridDto | null>(null);
  let selectedPoint = $state<NormalizedTrackPoint | null>(null);
  let busyExport = $state(false);
  let busyImport = $state(false);
  let busyGpsToggle = $state(false);

  let basemapSource = $state<BasemapSource>(
    isTauriRuntime() && mapStore.selectedPmtiles
      ? { kind: 'pmtiles', name: mapStore.selectedPmtiles }
      : {
          kind: 'online',
          id: ONLINE_BASEMAP_PRESETS[0].id,
          label: ONLINE_BASEMAP_PRESETS[0].label,
          url: ONLINE_BASEMAP_PRESETS[0].url,
          attribution: ONLINE_BASEMAP_PRESETS[0].attribution,
          maxZoom: ONLINE_BASEMAP_PRESETS[0].maxZoom,
        },
  );

  const isDarkTheme = $derived((appStore.theme?.variant ?? 'dark') !== 'light');

  const activePmtilesHeader = $derived(
    basemapSource.kind === 'pmtiles' ? (mapStore.pmtilesHeaders[basemapSource.name] ?? null) : null,
  );

  const basemapLabel = $derived.by(() => {
    if (basemapSource.kind === 'pmtiles') return basemapSource.name;
    if (basemapSource.kind === 'online') return basemapSource.label;
    return 'Tactical Canvas';
  });

  const latestFix = $derived(mapStore.latestFix);

  const gpsFixLabel = $derived.by(() => {
    const fix = latestFix;
    if (!fix) return 'No GPS';
    if (!fix.valid) return 'Searching';
    if (fix.fixType >= 3) return '3D Fix';
    if (fix.fixType === 2) return '2D Fix';
    return 'Fix';
  });

  const estimatedAccuracyM = $derived.by(() => {
    const fix = latestFix;
    if (!fix || !fix.valid) return null;
    if (fix.fixType >= 3) return 4.5;
    if (fix.fixType === 2) return 12.0;
    return 25.0;
  });

  const tracks = $derived<NamedTrack[]>(
    collectTracks(
      mapStore.breadcrumbs,
      mapStore.mappingBuffers,
      mapStore.importedTracks,
      latestFix?.altitude ?? null,
    ),
  );

  const trackStats = $derived(computeTrackStats(tracks, metric));

  const trackGeoJson = $derived(buildTrackGeoJson(tracks, metric, lut, trackStats));

  const krigingGeoJson = $derived(buildKrigingGeoJson(krigingGrid, surfaceMode, lut));

  const activeScaleBounds = $derived.by((): [number, number] => {
    if (krigingGrid && surfaceMode === 'krigingMean') return krigingGrid.meanRange;
    if (krigingGrid && surfaceMode === 'krigingStderr') return krigingGrid.stderrRange;
    return [trackStats.minMetric, trackStats.maxMetric];
  });

  const gpsGeoJson = $derived(buildGpsGeoJson(latestFix, estimatedAccuracyM ?? 10));

  const selectedPointColor = $derived.by(() => {
    if (!selectedPoint) return 'var(--accent)';
    const val = getMetricValue(selectedPoint, metric);
    if (val === null || !Number.isFinite(val)) return '#38bdf8';
    const span = Math.max(1e-9, trackStats.maxMetric - trackStats.minMetric);
    return sampleLut(lut, (val - trackStats.minMetric) / span);
  });

  const liveDetector = $derived(devicesStore.activeDetector);

  // 2D SVG Fallback projection for headless / WebGL-unsupported environments
  const fallbackProjection = $derived.by(() => {
    const allPoints = tracks.flatMap((t) => t.points);
    let minLat = Infinity;
    let maxLat = -Infinity;
    let minLon = Infinity;
    let maxLon = -Infinity;

    for (const pt of allPoints) {
      if (pt.latitude < minLat) minLat = pt.latitude;
      if (pt.latitude > maxLat) maxLat = pt.latitude;
      if (pt.longitude < minLon) minLon = pt.longitude;
      if (pt.longitude > maxLon) maxLon = pt.longitude;
    }

    if (latestFix && latestFix.latitude !== null && latestFix.longitude !== null) {
      if (latestFix.latitude < minLat) minLat = latestFix.latitude;
      if (latestFix.latitude > maxLat) maxLat = latestFix.latitude;
      if (latestFix.longitude < minLon) minLon = latestFix.longitude;
      if (latestFix.longitude > maxLon) maxLon = latestFix.longitude;
    }

    if (!Number.isFinite(minLat)) {
      minLat = DEFAULT_CENTER[1] - 0.005;
      maxLat = DEFAULT_CENTER[1] + 0.005;
      minLon = DEFAULT_CENTER[0] - 0.008;
      maxLon = DEFAULT_CENTER[0] + 0.008;
    }

    const padLat = Math.max(0.0008, (maxLat - minLat) * 0.18);
    const padLon = Math.max(0.0012, (maxLon - minLon) * 0.18);
    const lat0 = minLat - padLat;
    const lat1 = maxLat + padLat;
    const lon0 = minLon - padLon;
    const lon1 = maxLon + padLon;
    const width = 800;
    const height = 520;

    const project = (lat: number, lon: number): { x: number; y: number } => ({
      x: ((lon - lon0) / Math.max(1e-9, lon1 - lon0)) * width,
      y: height - ((lat - lat0) / Math.max(1e-9, lat1 - lat0)) * height,
    });

    const span = Math.max(1e-9, trackStats.maxMetric - trackStats.minMetric);

    const svgTracks = tracks.map((track) => ({
      id: track.id,
      polyline: track.points
        .map((pt) => {
          const p = project(pt.latitude, pt.longitude);
          return `${p.x.toFixed(1)},${p.y.toFixed(1)}`;
        })
        .join(' '),
      points: track.points.map((pt) => {
        const p = project(pt.latitude, pt.longitude);
        const val = getMetricValue(pt, metric);
        const color =
          val !== null && Number.isFinite(val)
            ? sampleLut(lut, (val - trackStats.minMetric) / span)
            : '#38bdf8';
        return { pt, x: p.x, y: p.y, color };
      }),
    }));

    const gpsPos =
      latestFix && latestFix.latitude !== null && latestFix.longitude !== null
        ? project(latestFix.latitude, latestFix.longitude)
        : null;

    const svgCells: { x: number; y: number; w: number; h: number; color: string }[] = [];
    if (krigingGrid && surfaceMode !== 'points' && krigingGrid.rows >= 2 && krigingGrid.cols >= 2) {
      const vals = surfaceMode === 'krigingStderr' ? krigingGrid.stderr : krigingGrid.mean;
      const [lo, hi] =
        surfaceMode === 'krigingStderr' ? krigingGrid.stderrRange : krigingGrid.meanRange;
      const gSpan = Math.max(1e-9, hi - lo);
      const halfDLat = (0.5 * (krigingGrid.latMax - krigingGrid.latMin)) / krigingGrid.rows;
      const halfDLon = (0.5 * (krigingGrid.lonMax - krigingGrid.lonMin)) / krigingGrid.cols;
      for (let r = 0; r < krigingGrid.rows; r++) {
        for (let c = 0; c < krigingGrid.cols; c++) {
          const v = vals[r * krigingGrid.cols + c];
          if (!Number.isFinite(v)) continue;
          const nw = project(krigingGrid.lats[r] + halfDLat, krigingGrid.lons[c] - halfDLon);
          const se = project(krigingGrid.lats[r] - halfDLat, krigingGrid.lons[c] + halfDLon);
          svgCells.push({
            x: Math.min(nw.x, se.x),
            y: Math.min(nw.y, se.y),
            w: Math.max(1, Math.abs(se.x - nw.x)),
            h: Math.max(1, Math.abs(se.y - nw.y)),
            color: sampleLut(lut, (v - lo) / gSpan),
          });
        }
      }
    }

    return { width, height, svgTracks, gpsPos, svgCells };
  });

  function ensureOverlayLayers(map: maplibregl.Map): void {
    if (!map.getSource(SOURCE_KRIGING_GRID)) {
      map.addSource(SOURCE_KRIGING_GRID, {
        type: 'geojson',
        data: krigingGeoJson,
      });
    }
    if (!map.getSource(SOURCE_TRACK_LINES)) {
      map.addSource(SOURCE_TRACK_LINES, {
        type: 'geojson',
        data: trackGeoJson.lines,
      });
    }
    if (!map.getSource(SOURCE_TRACK_POINTS)) {
      map.addSource(SOURCE_TRACK_POINTS, {
        type: 'geojson',
        data: trackGeoJson.points,
      });
    }
    if (!map.getSource(SOURCE_SELECTED_POINT)) {
      map.addSource(SOURCE_SELECTED_POINT, {
        type: 'geojson',
        data: buildSelectedPointGeoJson(selectedPoint),
      });
    }
    if (!map.getSource(SOURCE_GPS_ACCURACY)) {
      map.addSource(SOURCE_GPS_ACCURACY, {
        type: 'geojson',
        data: gpsGeoJson.accuracy,
      });
    }
    if (!map.getSource(SOURCE_GPS_PUCK)) {
      map.addSource(SOURCE_GPS_PUCK, {
        type: 'geojson',
        data: gpsGeoJson.point,
      });
    }

    if (!map.getLayer(LAYER_KRIGING_FILL)) {
      map.addLayer({
        id: LAYER_KRIGING_FILL,
        type: 'fill',
        source: SOURCE_KRIGING_GRID,
        paint: {
          'fill-color': ['get', 'color'],
          'fill-opacity': 0.44,
        },
      });
    }

    if (!map.getLayer(LAYER_TRACK_LINES)) {
      map.addLayer({
        id: LAYER_TRACK_LINES,
        type: 'line',
        source: SOURCE_TRACK_LINES,
        layout: {
          'line-join': 'round',
          'line-cap': 'round',
        },
        paint: {
          'line-color': isDarkTheme ? 'rgba(226, 232, 240, 0.42)' : 'rgba(15, 23, 42, 0.35)',
          'line-width': 2.5,
        },
      });
    }

    if (!map.getLayer(LAYER_TRACK_POINTS)) {
      map.addLayer({
        id: LAYER_TRACK_POINTS,
        type: 'circle',
        source: SOURCE_TRACK_POINTS,
        paint: {
          'circle-radius': ['interpolate', ['linear'], ['zoom'], 8, 3.5, 13, 6, 17, 9],
          'circle-color': ['get', 'color'],
          'circle-stroke-width': 1.5,
          'circle-stroke-color': isDarkTheme ? 'rgba(9, 13, 20, 0.85)' : 'rgba(255, 255, 255, 0.9)',
          'circle-opacity': 0.95,
        },
      });
    }

    if (!map.getLayer(LAYER_SELECTED_POINT)) {
      map.addLayer({
        id: LAYER_SELECTED_POINT,
        type: 'circle',
        source: SOURCE_SELECTED_POINT,
        paint: {
          'circle-radius': 12,
          'circle-color': 'rgba(56, 189, 248, 0.2)',
          'circle-stroke-width': 2.5,
          'circle-stroke-color': '#ffffff',
        },
      });
    }

    if (!map.getLayer(LAYER_GPS_ACCURACY_FILL)) {
      map.addLayer({
        id: LAYER_GPS_ACCURACY_FILL,
        type: 'fill',
        source: SOURCE_GPS_ACCURACY,
        paint: {
          'fill-color': '#34d399',
          'fill-opacity': 0.14,
        },
      });
    }

    if (!map.getLayer(LAYER_GPS_ACCURACY_LINE)) {
      map.addLayer({
        id: LAYER_GPS_ACCURACY_LINE,
        type: 'line',
        source: SOURCE_GPS_ACCURACY,
        paint: {
          'line-color': '#34d399',
          'line-width': 1.5,
          'line-opacity': 0.55,
        },
      });
    }

    if (!map.getLayer(LAYER_GPS_PUCK_HALO)) {
      map.addLayer({
        id: LAYER_GPS_PUCK_HALO,
        type: 'circle',
        source: SOURCE_GPS_PUCK,
        paint: {
          'circle-radius': 15,
          'circle-color': '#38bdf8',
          'circle-opacity': 0.25,
        },
      });
    }

    if (!map.getLayer(LAYER_GPS_PUCK_CORE)) {
      map.addLayer({
        id: LAYER_GPS_PUCK_CORE,
        type: 'circle',
        source: SOURCE_GPS_PUCK,
        paint: {
          'circle-radius': 7,
          'circle-color': '#34d399',
          'circle-stroke-width': 2.5,
          'circle-stroke-color': '#ffffff',
        },
      });
    }
  }

  function buildSelectedPointGeoJson(
    pt: NormalizedTrackPoint | null,
  ): GeoJsonFeatureCollection<GeoJsonPointGeometry> {
    if (!pt) {
      return { type: 'FeatureCollection', features: [] };
    }
    return {
      type: 'FeatureCollection',
      features: [
        {
          type: 'Feature',
          geometry: { type: 'Point', coordinates: [pt.longitude, pt.latitude] },
          properties: { id: pt.id },
        },
      ],
    };
  }

  function syncOverlaySources(): void {
    const map = mapInstance;
    if (!map || !styleReady) return;
    (map.getSource(SOURCE_KRIGING_GRID) as GeoJSONSource | undefined)?.setData(krigingGeoJson);
    (map.getSource(SOURCE_TRACK_LINES) as GeoJSONSource | undefined)?.setData(trackGeoJson.lines);
    (map.getSource(SOURCE_TRACK_POINTS) as GeoJSONSource | undefined)?.setData(trackGeoJson.points);
    (map.getSource(SOURCE_SELECTED_POINT) as GeoJSONSource | undefined)?.setData(
      buildSelectedPointGeoJson(selectedPoint),
    );
    (map.getSource(SOURCE_GPS_ACCURACY) as GeoJSONSource | undefined)?.setData(gpsGeoJson.accuracy);
    (map.getSource(SOURCE_GPS_PUCK) as GeoJSONSource | undefined)?.setData(gpsGeoJson.point);
  }

  function handlePointLayerClick(event: MapLayerMouseEvent): void {
    const feature = event.features?.[0];
    if (!feature || !feature.properties) return;
    const props = feature.properties as Record<string, unknown>;
    const lat = Number(props.latitude);
    const lon = Number(props.longitude);
    if (!Number.isFinite(lat) || !Number.isFinite(lon)) return;

    const toNullableNum = (v: unknown): number | null => {
      if (v === null || v === undefined || v === '' || v === 'null') return null;
      const n = Number(v);
      return Number.isFinite(n) ? n : null;
    };

    selectedPoint = {
      id: String(props.id ?? `pt-${Date.now()}`),
      trackName: String(props.trackName ?? 'Track Point'),
      timestamp: Number(props.timestamp ?? Date.now() / 1000),
      latitude: lat,
      longitude: lon,
      altitude: toNullableNum(props.altitude),
      countRate: toNullableNum(props.countRate),
      doseRate: toNullableNum(props.doseRate),
    };
  }

  function fitPoints(points: NormalizedTrackPoint[]): void {
    if (!mapInstance || points.length === 0) return;
    followGps = false;
    if (points.length === 1) {
      mapInstance.easeTo({
        center: [points[0].longitude, points[0].latitude],
        zoom: Math.max(mapInstance.getZoom(), 15),
        duration: 450,
      });
      return;
    }
    const bounds = new maplibregl.LngLatBounds();
    for (const pt of points) {
      bounds.extend([pt.longitude, pt.latitude]);
    }
    mapInstance.fitBounds(bounds, { padding: 56, maxZoom: 16, duration: 500 });
  }

  function handleCenterOnPoint(pt: NormalizedTrackPoint): void {
    followGps = false;
    mapInstance?.easeTo({
      center: [pt.longitude, pt.latitude],
      zoom: Math.max(mapInstance.getZoom(), 16),
      duration: 450,
    });
  }

  async function handleGpsCenterOrFollow(): Promise<void> {
    if (latestFix && latestFix.latitude !== null && latestFix.longitude !== null) {
      followGps = !followGps;
      mapInstance?.easeTo({
        center: [latestFix.longitude, latestFix.latitude],
        zoom: Math.max(mapInstance.getZoom(), 15),
        duration: 450,
      });
      return;
    }

    // No fix yet — try starting Phone GPS
    busyGpsToggle = true;
    try {
      const started = await mapStore.startAndroidGps();
      if (started) {
        followGps = true;
        appStore.pushToast('Phone GPS enabled — waiting for fix…', 'info', 'GPS');
      } else {
        appStore.pushToast('No GPS fix available yet.', 'warning', 'GPS');
      }
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to start GPS',
        'error',
        'GPS',
      );
    } finally {
      busyGpsToggle = false;
    }
  }

  async function handleTogglePhoneGps(): Promise<void> {
    if (busyGpsToggle) return;
    busyGpsToggle = true;
    try {
      if (mapStore.androidGpsActive || mapStore.gpsConnected) {
        await mapStore.stopGps();
        followGps = false;
        appStore.pushToast('GPS stopped', 'info', 'GPS');
      } else {
        const active = await mapStore.startAndroidGps();
        appStore.pushToast(
          active ? 'Phone GPS started' : 'Phone GPS unavailable on this device',
          active ? 'success' : 'warning',
          'GPS',
        );
      }
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'GPS toggle failed',
        'error',
        'GPS',
      );
    } finally {
      busyGpsToggle = false;
    }
  }

  async function handleImportTrack(): Promise<void> {
    if (busyImport) return;
    busyImport = true;
    try {
      const imported = await mapStore.importTrack();
      if (!imported) {
        appStore.pushToast('Track import cancelled', 'info', 'Map Track');
        return;
      }
      appStore.pushToast(
        `Loaded "${imported.name}" (${imported.points.length} pts)`,
        'success',
        'Map Track',
      );
      if (imported.points.length > 0) {
        const norm: NormalizedTrackPoint[] = imported.points.map((pt, i) => ({
          id: `fit-${i}`,
          trackName: imported.name,
          timestamp: pt.timestamp,
          latitude: pt.latitude,
          longitude: pt.longitude,
          altitude: null,
          countRate: pt.countRate,
          doseRate: pt.doseRate,
        }));
        fitPoints(norm);
      }
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to import track',
        'error',
        'Map Track',
      );
    } finally {
      busyImport = false;
    }
  }

  async function handleExportTrack(mode: ExportModeDto): Promise<void> {
    exportMenuOpen = false;
    if (busyExport) return;
    const allPts = tracks.flatMap((t) =>
      t.points.map((pt) => ({
        timestamp: pt.timestamp,
        latitude: pt.latitude,
        longitude: pt.longitude,
        countRate: pt.countRate,
        doseRate: pt.doseRate,
      })),
    );
    if (allPts.length === 0) {
      appStore.pushToast('No track points to export yet.', 'warning', 'Export Track');
      return;
    }
    busyExport = true;
    try {
      const stamp = new Date().toISOString().slice(0, 19).replace(/[:T]/g, '-');
      const result = await mapStore.exportTrackGeojson({
        points: allPts,
        fileName: `luracs-track-${stamp}.geojson`,
        mode,
      });
      if (result.shared) {
        appStore.pushToast(`Shared ${result.fileNames[0] ?? 'track'}`, 'success', 'Export Track');
      } else if (result.saved) {
        appStore.pushToast(
          `Saved ${result.saved.display_name} (${formatBytes(result.saved.bytes_written)})`,
          'success',
          'Export Track',
        );
      } else {
        appStore.pushToast('Track exported', 'success', 'Export Track');
      }
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to export track',
        'error',
        'Export Track',
      );
    } finally {
      busyExport = false;
    }
  }

  async function handleClearBuffer(): Promise<void> {
    const bufferCount = Object.keys(mapStore.mappingBuffers).length;
    if (mapStore.breadcrumbs.length === 0 && mapStore.importedTracks.length === 0 && bufferCount === 0) {
      appStore.pushToast('Track buffer is already empty.', 'info', 'Map');
      return;
    }
    const accepted = await appStore.confirm({
      title: 'Clear Map Buffer',
      message: `Clear ${mapStore.breadcrumbs.length} live breadcrumb points${
        mapStore.importedTracks.length > 0
          ? `, ${mapStore.importedTracks.length} imported track(s)`
          : ''
      }${bufferCount > 0 ? `, and ${bufferCount} live mapping track(s)` : ''} from the map view?`,
      confirmLabel: 'Clear',
      destructive: true,
    });
    if (!accepted) return;
    mapStore.clearBreadcrumbs();
    mapStore.clearMappingBuffers();
    mapStore.importedTracks = [];
    selectedPoint = null;
    appStore.pushToast('Map track buffer cleared', 'info', 'Map');
  }

  function handleSelectBasemap(source: BasemapSource): void {
    basemapSource = source;
    if (source.kind === 'pmtiles') {
      mapStore.selectedPmtiles = source.name;
      const existing = mapStore.pmtilesHeaders[source.name];
      if (!existing) {
        void mapStore
          .probePmtiles(source.name)
          .then((hdr) => {
            if (hdr.bounds && mapInstance && !followGps) {
              mapInstance.fitBounds(
                [
                  [hdr.bounds[0], hdr.bounds[1]],
                  [hdr.bounds[2], hdr.bounds[3]],
                ],
                { padding: 32, duration: 500 },
              );
            }
          })
          .catch(() => {});
      } else if (existing.bounds && mapInstance && !followGps) {
        mapInstance.fitBounds(
          [
            [existing.bounds[0], existing.bounds[1]],
            [existing.bounds[2], existing.bounds[3]],
          ],
          { padding: 32, duration: 500 },
        );
      }
    }
  }

  function cycleLut(): void {
    const idx = LUT_ORDER.indexOf(lut);
    lut = LUT_ORDER[(idx + 1) % LUT_ORDER.length];
  }

  onMount(() => {
    maplibregl.setWorkerUrl(maplibreWorkerUrl);
    const protocol = new Protocol();
    maplibregl.addProtocol('pmtiles', protocol.tile);

    // Warm PMTiles list & probe active header
    void mapStore
      .refreshPmtiles()
      .then((files) => {
        for (const f of files) {
          if (!mapStore.pmtilesHeaders[f.name]) {
            void mapStore.probePmtiles(f.name).catch(() => {});
          }
        }
      })
      .catch(() => {});

    let resizeObserver: ResizeObserver | null = null;

    if (!hasWebGLSupport() || !mapContainerEl) {
      webglUnavailable = true;
    } else {
      try {
        const initialCenter: [number, number] =
          latestFix && latestFix.latitude !== null && latestFix.longitude !== null
            ? [latestFix.longitude, latestFix.latitude]
            : DEFAULT_CENTER;

        const map = new maplibregl.Map({
          container: mapContainerEl,
          style: buildMapStyle(basemapSource, activePmtilesHeader, isDarkTheme),
          center: initialCenter,
          zoom: DEFAULT_ZOOM,
          attributionControl: false,
        });

        const headerKindInit = activePmtilesHeader?.kind ?? 'pending';
        lastStyleKey =
          basemapSource.kind === 'pmtiles'
            ? `pmtiles:${basemapSource.name}:${headerKindInit}:${isDarkTheme}`
            : basemapSource.kind === 'online'
              ? `online:${basemapSource.id}:${basemapSource.url}:${isDarkTheme}`
              : `none:${isDarkTheme}`;

        if (latestFix && latestFix.latitude !== null && latestFix.longitude !== null) {
          hasAutoCenteredOnGps = true;
        }

        map.addControl(new maplibregl.AttributionControl({ compact: true }), 'bottom-right');

        const activateOverlays = () => {
          styleReady = true;
          ensureOverlayLayers(map);
          syncOverlaySources();
        };

        map.on('style.load', activateOverlays);
        map.on('load', activateOverlays);
        if (map.isStyleLoaded()) {
          activateOverlays();
        }

        map.on('click', LAYER_TRACK_POINTS, handlePointLayerClick);
        map.on('mouseenter', LAYER_TRACK_POINTS, () => {
          map.getCanvas().style.cursor = 'pointer';
        });
        map.on('mouseleave', LAYER_TRACK_POINTS, () => {
          map.getCanvas().style.cursor = '';
        });

        map.on('dragstart', () => {
          followGps = false;
          hasAutoCenteredOnGps = true;
        });

        map.on('error', (ev) => {
          // If a broken offline PMTiles archive fails to load, fall back to Online OSM
          // so style.load fires and track points / live GPS overlays remain visible.
          if (basemapSource.kind === 'pmtiles' && !styleReady) {
            const msg = ev?.error instanceof Error ? ev.error.message : 'Failed to load PMTiles archive';
            appStore.pushToast(`${msg} — switched to OpenStreetMap`, 'warning', 'Map');
            basemapSource = {
              kind: 'online',
              id: ONLINE_BASEMAP_PRESETS[0].id,
              label: ONLINE_BASEMAP_PRESETS[0].label,
              url: ONLINE_BASEMAP_PRESETS[0].url,
              attribution: ONLINE_BASEMAP_PRESETS[0].attribution,
              maxZoom: ONLINE_BASEMAP_PRESETS[0].maxZoom,
            };
          }
        });

        resizeObserver = new ResizeObserver(() => {
          map.resize();
        });
        resizeObserver.observe(mapContainerEl);

        mapInstance = map;
      } catch {
        webglUnavailable = true;
      }
    }

    return () => {
      resizeObserver?.disconnect();
      resizeObserver = null;
      if (mapInstance) {
        mapInstance.remove();
        mapInstance = null;
      }
      styleReady = false;
      maplibregl.removeProtocol('pmtiles');
    };
  });

  // Reactively rebuild MapLibre style when basemap, probed PMTiles type, or theme changes
  let lastStyleKey = '';
  $effect(() => {
    const map = mapInstance;
    if (!map) return;
    const headerKind = activePmtilesHeader?.kind ?? 'pending';
    const key =
      basemapSource.kind === 'pmtiles'
        ? `pmtiles:${basemapSource.name}:${headerKind}:${isDarkTheme}`
        : basemapSource.kind === 'online'
          ? `online:${basemapSource.id}:${basemapSource.url}:${isDarkTheme}`
          : `none:${isDarkTheme}`;

    if (lastStyleKey === '') {
      lastStyleKey = key;
      return;
    }
    if (key !== lastStyleKey) {
      lastStyleKey = key;
      styleReady = false;
      map.setStyle(buildMapStyle(basemapSource, activePmtilesHeader, isDarkTheme));
    }
  });

  let krigingReqSeq = 0;
  $effect(() => {
    const mode = surfaceMode;
    const activeMetric = metric;
    const allPts = tracks.flatMap((t) =>
      t.points.map((pt) => ({
        timestamp: pt.timestamp,
        latitude: pt.latitude,
        longitude: pt.longitude,
        countRate: pt.countRate,
        doseRate: pt.doseRate,
      })),
    );
    if (mode === 'points' || allPts.length < 3) {
      krigingGrid = null;
      return;
    }
    const seq = ++krigingReqSeq;
    void mapStore
      .computeKriging(allPts, activeMetric)
      .then((res) => {
        if (seq === krigingReqSeq) {
          krigingGrid = res;
        }
      })
      .catch(() => {
        if (seq === krigingReqSeq) {
          krigingGrid = null;
        }
      });
  });

  // Reactively push track, selected point, and GPS GeoJSON updates into MapLibre
  $effect(() => {
    // Establish reactive dependencies explicitly
    void krigingGeoJson;
    void trackGeoJson;
    void gpsGeoJson;
    void selectedPoint;
    if (styleReady) {
      syncOverlaySources();
    }
  });

  // Follow GPS when enabled, and auto-center once on the first valid GPS fix
  $effect(() => {
    const map = mapInstance;
    if (!map || !latestFix || latestFix.latitude === null || latestFix.longitude === null) {
      return;
    }
    if (followGps || !hasAutoCenteredOnGps) {
      hasAutoCenteredOnGps = true;
      map.easeTo({
        center: [latestFix.longitude, latestFix.latitude],
        duration: 450,
      });
    }
  });
</script>

<div class="flex h-full min-h-0 flex-col md:flex-row">
  <!-- Full-bleed Map Viewport -->
  <div class="relative min-h-0 flex-1 overflow-hidden bg-[var(--plot-bg)]">
    {#if webglUnavailable}
      <!-- 2D SVG Tactical Track Preview Fallback (headless / WebGL-unsupported) -->
      <div class="relative flex h-full w-full flex-col items-center justify-center bg-[var(--plot-bg)]">
        <svg
          viewBox="0 0 {fallbackProjection.width} {fallbackProjection.height}"
          class="h-full w-full select-none"
          role="img"
          aria-label="2D tactical radiation track preview"
        >
          <defs>
            <pattern id="tactical-grid" width="40" height="40" patternUnits="userSpaceOnUse">
              <path
                d="M 40 0 L 0 0 0 40"
                fill="none"
                stroke="var(--plot-grid)"
                stroke-width="1"
              />
            </pattern>
          </defs>
          <rect
            width={fallbackProjection.width}
            height={fallbackProjection.height}
            fill="url(#tactical-grid)"
          />

          {#each fallbackProjection.svgCells as cell, idx (idx)}
            <rect
              x={cell.x}
              y={cell.y}
              width={cell.w}
              height={cell.h}
              fill={cell.color}
              fill-opacity="0.42"
            />
          {/each}

          {#each fallbackProjection.svgTracks as track (track.id)}
            {#if track.polyline}
              <polyline
                points={track.polyline}
                fill="none"
                stroke="var(--text-muted)"
                stroke-opacity="0.45"
                stroke-width="2.5"
                stroke-linecap="round"
                stroke-linejoin="round"
              />
            {/if}
            {#each track.points as item (item.pt.id)}
              <circle
                cx={item.x}
                cy={item.y}
                r={selectedPoint?.id === item.pt.id ? 9 : 6}
                fill={item.color}
                stroke={selectedPoint?.id === item.pt.id ? '#ffffff' : 'var(--bg)'}
                stroke-width={selectedPoint?.id === item.pt.id ? 2.5 : 1.5}
                class="cursor-pointer"
                role="button"
                tabindex="0"
                aria-label="Inspect track point"
                onclick={() => (selectedPoint = item.pt)}
                onkeydown={(e) => {
                  if (e.key === 'Enter' || e.key === ' ') {
                    e.preventDefault();
                    selectedPoint = item.pt;
                  }
                }}
              />
            {/each}
          {/each}

          {#if fallbackProjection.gpsPos}
            <circle
              cx={fallbackProjection.gpsPos.x}
              cy={fallbackProjection.gpsPos.y}
              r="22"
              fill="#34d399"
              fill-opacity="0.16"
              stroke="#34d399"
              stroke-opacity="0.55"
              stroke-width="1.5"
            />
            <circle
              cx={fallbackProjection.gpsPos.x}
              cy={fallbackProjection.gpsPos.y}
              r="7"
              fill="#34d399"
              stroke="#ffffff"
              stroke-width="2.5"
            />
          {/if}
        </svg>

        <div
          class="pointer-events-none absolute top-3 left-3 flex items-center gap-1.5 rounded-full border border-[var(--border)] bg-[var(--surface)]/90 px-2.5 py-1 text-[11px] font-medium text-[var(--text-muted)] backdrop-blur-sm"
        >
          <Compass class="h-3.5 w-3.5 text-[var(--accent)]" />
          <span>2D Tactical Preview · WebGL unavailable</span>
        </div>
      </div>
    {:else}
      <div bind:this={mapContainerEl} class="h-full w-full"></div>
    {/if}

    <!-- Top-Left Compact Status Pill (Basemap + Live Detector) -->
    {#if !webglUnavailable}
      <div
        class="pointer-events-none absolute top-3 left-3 z-10 flex max-w-[calc(100%-5rem)] flex-wrap items-center gap-1.5"
      >
        <button
          type="button"
          onclick={() => (layersSheetOpen = true)}
          class="pointer-events-auto flex min-h-[34px] max-w-[220px] items-center gap-1.5 rounded-full border border-[var(--border)] bg-[var(--surface)]/90 px-2.5 text-[11px] font-medium text-[var(--text)] shadow-md backdrop-blur-md transition-colors hover:bg-[var(--surface-raised)]"
        >
          {#if basemapSource.kind === 'pmtiles'}
            <Database class="h-3.5 w-3.5 shrink-0 text-[var(--success)]" />
          {:else}
            <Globe class="h-3.5 w-3.5 shrink-0 text-[var(--accent)]" />
          {/if}
          <span class="truncate">{basemapLabel}</span>
        </button>

        {#if liveDetector?.realTime}
          <div
            class="flex min-h-[34px] items-center gap-2 rounded-full border border-[var(--border)] bg-[var(--surface)]/90 px-2.5 text-[11px] shadow-md backdrop-blur-md"
          >
            <span class="num-mono font-semibold text-[var(--warning)]">
              {formatDoseRate(liveDetector.realTime.dr)}
            </span>
            <span class="text-[var(--border)]">|</span>
            <span class="num-mono font-semibold text-[var(--accent)]">
              {formatCps(liveDetector.realTime.cps)}
            </span>
          </div>
        {/if}
      </div>
    {/if}

    <!-- Floating Touch-Friendly Map Controls (>= 44px) -->
    <div class="absolute top-3 right-3 z-20 flex flex-col items-end gap-2">
      <!-- Center on GPS / Follow -->
      <button
        type="button"
        onclick={() => void handleGpsCenterOrFollow()}
        disabled={busyGpsToggle}
        title={followGps ? 'Following GPS (tap to unlock)' : 'Center on GPS / Follow'}
        aria-label={followGps ? 'Following GPS' : 'Center on GPS'}
        aria-pressed={followGps}
        class="flex h-11 w-11 items-center justify-center rounded-xl border shadow-lg backdrop-blur-md transition-colors {followGps
          ? 'border-[var(--accent)] bg-[var(--accent)] text-slate-950'
          : 'border-[var(--border)] bg-[var(--surface)]/92 text-[var(--text)] hover:bg-[var(--surface-raised)]'}"
      >
        <LocateFixed class="h-5 w-5" />
      </button>

      <!-- Layers & Online Maps -->
      <button
        type="button"
        onclick={() => (layersSheetOpen = true)}
        title="Layers & Online Maps"
        aria-label="Open map layers and basemaps"
        class="flex h-11 w-11 items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface)]/92 text-[var(--text)] shadow-lg backdrop-blur-md transition-colors hover:bg-[var(--surface-raised)]"
      >
        <Layers class="h-5 w-5" />
      </button>

      <!-- Import Track -->
      <button
        type="button"
        onclick={() => void handleImportTrack()}
        disabled={busyImport}
        title="Import Track (.geojson / .rctrk / .csv)"
        aria-label="Import radiation track"
        class="flex h-11 w-11 items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface)]/92 text-[var(--text)] shadow-lg backdrop-blur-md transition-colors hover:bg-[var(--surface-raised)] disabled:opacity-50"
      >
        <FileUp class="h-5 w-5" />
      </button>

      <!-- Export Track (Share / SAF popover) -->
      <div class="relative flex items-center">
        {#if exportMenuOpen}
          <div
            class="mr-2 flex items-center gap-1.5 rounded-xl border border-[var(--border)] bg-[var(--surface)]/95 p-1.5 shadow-xl backdrop-blur-md"
          >
            <button
              type="button"
              onclick={() => void handleExportTrack('saf')}
              class="flex min-h-[38px] items-center gap-1.5 rounded-lg bg-[var(--surface-raised)] px-2.5 text-xs font-medium text-[var(--text)] hover:bg-[var(--accent)] hover:text-slate-950"
            >
              <Download class="h-3.5 w-3.5" />
              <span>Save SAF</span>
            </button>
            <button
              type="button"
              onclick={() => void handleExportTrack('share')}
              class="flex min-h-[38px] items-center gap-1.5 rounded-lg bg-[var(--surface-raised)] px-2.5 text-xs font-medium text-[var(--text)] hover:bg-[var(--accent)] hover:text-slate-950"
            >
              <Share2 class="h-3.5 w-3.5" />
              <span>Share</span>
            </button>
          </div>
        {/if}
        <button
          type="button"
          onclick={() => (exportMenuOpen = !exportMenuOpen)}
          disabled={busyExport}
          title="Export Track (GeoJSON)"
          aria-label="Export track options"
          aria-expanded={exportMenuOpen}
          class="flex h-11 w-11 items-center justify-center rounded-xl border shadow-lg backdrop-blur-md transition-colors {exportMenuOpen
            ? 'border-[var(--accent)] bg-[var(--accent)]/20 text-[var(--accent)]'
            : 'border-[var(--border)] bg-[var(--surface)]/92 text-[var(--text)] hover:bg-[var(--surface-raised)]'}"
        >
          <Share2 class="h-5 w-5" />
        </button>
      </div>

      <!-- Clear Buffer -->
      <button
        type="button"
        onclick={() => void handleClearBuffer()}
        title="Clear Track Buffer"
        aria-label="Clear track buffer"
        class="flex h-11 w-11 items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface)]/92 text-[var(--text-muted)] shadow-lg backdrop-blur-md transition-colors hover:border-[var(--error)]/60 hover:text-[var(--error)]"
      >
        <Trash2 class="h-5 w-5" />
      </button>
    </div>

    <!-- Selected Track Point Callout -->
    {#if selectedPoint}
      <div class="absolute bottom-28 left-1/2 z-30 -translate-x-1/2 md:bottom-28 md:left-3 md:translate-x-0">
        <TrackCallout
          point={selectedPoint}
          accentColor={selectedPointColor}
          onClose={() => (selectedPoint = null)}
          onCenter={handleCenterOnPoint}
        />
      </div>
    {/if}

    <!-- On-Map Compact LUT Legend & Metric Switcher -->
    <div
      class="absolute bottom-9 left-3 z-10 w-[min(220px,calc(100%-1.5rem))] rounded-xl border border-[var(--border)] bg-[var(--surface)]/90 p-2.5 shadow-lg backdrop-blur-md"
    >
      <div class="flex items-center justify-between gap-1.5">
        <div
          class="inline-flex rounded-lg border border-[var(--border)] bg-[var(--bg)]/70 p-0.5"
          role="group"
          aria-label="Track color metric"
        >
          <button
            type="button"
            onclick={() => (metric = 'doseRate')}
            class="min-h-[28px] whitespace-nowrap rounded-md px-2 text-[11px] font-semibold transition-colors {metric ===
            'doseRate'
              ? 'bg-[var(--accent)] text-slate-950'
              : 'text-[var(--text-muted)] hover:text-[var(--text)]'}"
          >
            Dose µSv/h
          </button>
          <button
            type="button"
            onclick={() => (metric = 'cps')}
            class="min-h-[28px] rounded-md px-2 text-[11px] font-semibold transition-colors {metric ===
            'cps'
              ? 'bg-[var(--accent)] text-slate-950'
              : 'text-[var(--text-muted)] hover:text-[var(--text)]'}"
          >
            CPS
          </button>
        </div>

        <button
          type="button"
          onclick={cycleLut}
          title="Switch color ramp (Inferno / Viridis / Turbo)"
          class="flex min-h-[28px] items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--surface-raised)]/70 px-2 text-[10px] font-semibold capitalize text-[var(--text-muted)] hover:text-[var(--text)]"
        >
          <Palette class="h-3 w-3 text-[var(--accent)]" />
          <span>{lut}</span>
        </button>
      </div>

      <div
        class="mt-2 h-2 w-full rounded-full"
        style="background: {lutCssGradient(lut)};"
      ></div>
      <div class="num-mono mt-1 flex items-center justify-between text-[10px] text-[var(--text-muted)]">
        <span>
          {metric === 'doseRate'
            ? activeScaleBounds[0].toFixed(2)
            : activeScaleBounds[0].toFixed(0)}
        </span>
        <span class="text-[var(--text)]/80">
          {surfaceMode === 'krigingStderr'
            ? metric === 'doseRate'
              ? '1σ µSv/h'
              : '1σ cps'
            : metric === 'doseRate'
              ? 'µSv/h'
              : 'cps'}
        </span>
        <span>
          {metric === 'doseRate'
            ? activeScaleBounds[1].toFixed(2)
            : activeScaleBounds[1].toFixed(0)}
        </span>
      </div>
      <div
        class="mt-1.5 grid grid-cols-3 gap-1 rounded-lg border border-[var(--border)] bg-[var(--bg)]/70 p-0.5"
        role="group"
        aria-label="Geostatistical surface overlay"
      >
        {#each [
          { value: 'points', label: 'Points' },
          { value: 'krigingMean', label: 'Kriging' },
          { value: 'krigingStderr', label: '1σ Uncert' },
        ] as const as opt (opt.value)}
          <button
            type="button"
            onclick={() => (surfaceMode = opt.value)}
            class="min-h-[24px] rounded-md px-1 text-[10px] font-semibold transition-colors {surfaceMode ===
            opt.value
              ? 'bg-[var(--accent)] text-slate-950'
              : 'text-[var(--text-muted)] hover:text-[var(--text)]'}"
          >
            {opt.label}
          </button>
        {/each}
      </div>
    </div>
  </div>

  <!-- Compact Telemetry, Track Stats & Offline Maps Sheet -->
  <BottomSheet
    bind:snap={sheetSnap}
    title="Field Map"
    peekHeight={68}
    halfRatio={0.44}
    fullRatio={0.82}
    desktopPosition="right"
    desktopWidth="340px"
  >
    {#snippet headerExtra()}
      <span
        class="inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[10px] font-semibold {latestFix?.valid
          ? 'bg-[var(--success)]/20 text-[var(--success)]'
          : 'bg-[var(--surface-raised)] text-[var(--text-muted)]'}"
      >
        <Satellite class="h-3 w-3" />
        <span>{gpsFixLabel}</span>
      </span>
    {/snippet}

    <div class="space-y-4">
      <!-- Live GPS Telemetry -->
      <section class="rounded-xl border border-[var(--border)] bg-[var(--surface-raised)]/40 p-3">
        <div class="flex items-center justify-between gap-2">
          <div class="flex items-center gap-1.5">
            <Navigation class="h-3.5 w-3.5 text-[var(--success)]" />
            <h3 class="text-xs font-semibold tracking-wide text-[var(--text)] uppercase">
              GPS Telemetry
            </h3>
          </div>
          <button
            type="button"
            onclick={() => void handleTogglePhoneGps()}
            disabled={busyGpsToggle}
            class="min-h-[30px] rounded-lg border px-2.5 text-[11px] font-semibold transition-colors {mapStore.gpsConnected
              ? 'border-[var(--error)]/50 bg-[var(--error)]/10 text-[var(--error)] hover:bg-[var(--error)]/20'
              : 'border-[var(--accent)]/60 bg-[var(--accent)]/15 text-[var(--accent)] hover:bg-[var(--accent)]/25'}"
          >
            {mapStore.gpsConnected ? 'Stop GPS' : 'Start Phone GPS'}
          </button>
        </div>

        <div class="mt-2.5 grid grid-cols-2 gap-2 text-xs">
          <div class="rounded-lg bg-[var(--bg)]/60 px-2.5 py-1.5">
            <div class="text-[10px] text-[var(--text-muted)] uppercase">Latitude</div>
            <div class="num-mono font-semibold text-[var(--text)]">
              {latestFix?.latitude !== null && latestFix?.latitude !== undefined
                ? latestFix.latitude.toFixed(6)
                : '—'}
            </div>
          </div>
          <div class="rounded-lg bg-[var(--bg)]/60 px-2.5 py-1.5">
            <div class="text-[10px] text-[var(--text-muted)] uppercase">Longitude</div>
            <div class="num-mono font-semibold text-[var(--text)]">
              {latestFix?.longitude !== null && latestFix?.longitude !== undefined
                ? latestFix.longitude.toFixed(6)
                : '—'}
            </div>
          </div>
          <div class="rounded-lg bg-[var(--bg)]/60 px-2.5 py-1.5">
            <div class="text-[10px] text-[var(--text-muted)] uppercase">Altitude</div>
            <div class="num-mono font-semibold text-[var(--text)]">
              {latestFix?.altitude !== null && latestFix?.altitude !== undefined
                ? `${latestFix.altitude.toFixed(1)} m`
                : '—'}
            </div>
          </div>
          <div class="rounded-lg bg-[var(--bg)]/60 px-2.5 py-1.5">
            <div class="text-[10px] text-[var(--text-muted)] uppercase">Speed</div>
            <div class="num-mono font-semibold text-[var(--text)]">
              {formatSpeedKmh(latestFix?.speed ?? null)}
            </div>
          </div>
        </div>

        <div
          class="mt-2 flex items-center justify-between text-[11px] text-[var(--text-muted)]"
        >
          <span>Source: <strong class="text-[var(--text)]">{latestFix?.source ?? 'None'}</strong></span>
          <span class="num-mono">
            {estimatedAccuracyM !== null ? `±${estimatedAccuracyM.toFixed(1)} m` : 'No lock'}
          </span>
        </div>
      </section>

      <!-- Active Track Stats -->
      <section class="space-y-2">
        <div class="flex items-center gap-1.5">
          <Route class="h-3.5 w-3.5 text-[var(--accent)]" />
          <h3 class="text-xs font-semibold tracking-wide text-[var(--text)] uppercase">
            Track Summary
          </h3>
        </div>
        <div class="grid grid-cols-2 gap-2">
          <div class="rounded-xl border border-[var(--border)] bg-[var(--surface-raised)]/40 p-2.5">
            <div class="text-[10px] text-[var(--text-muted)] uppercase">Points</div>
            <div class="num-mono mt-0.5 text-sm font-semibold text-[var(--text)]">
              {trackStats.pointCount}
            </div>
          </div>
          <div class="rounded-xl border border-[var(--border)] bg-[var(--surface-raised)]/40 p-2.5">
            <div class="text-[10px] text-[var(--text-muted)] uppercase">Distance</div>
            <div class="num-mono mt-0.5 text-sm font-semibold text-[var(--text)]">
              {formatDistance(trackStats.distanceMeters)}
            </div>
          </div>
          <div class="rounded-xl border border-[var(--border)] bg-[var(--surface-raised)]/40 p-2.5">
            <div class="flex items-center gap-1 text-[10px] text-[var(--text-muted)] uppercase">
              <Activity class="h-3 w-3 text-[var(--accent)]" />
              <span>Peak CPS</span>
            </div>
            <div class="num-mono mt-0.5 text-sm font-semibold text-[var(--text)]">
              {formatCps(trackStats.peakCps)}
            </div>
          </div>
          <div class="rounded-xl border border-[var(--border)] bg-[var(--surface-raised)]/40 p-2.5">
            <div class="flex items-center gap-1 text-[10px] text-[var(--text-muted)] uppercase">
              <Radiation class="h-3 w-3 text-[var(--warning)]" />
              <span>Peak Dose</span>
            </div>
            <div class="num-mono mt-0.5 text-sm font-semibold text-[var(--text)]">
              {formatDoseRate(trackStats.peakDoseRate)}
            </div>
          </div>
        </div>
      </section>

      <!-- Loaded Tracks -->
      <section class="space-y-2">
        <div class="flex items-center justify-between">
          <h3 class="text-xs font-semibold tracking-wide text-[var(--text)] uppercase">
            Loaded Tracks ({tracks.length})
          </h3>
          <button
            type="button"
            onclick={() => void handleImportTrack()}
            class="text-[11px] font-semibold text-[var(--accent)] hover:underline"
          >
            + Import
          </button>
        </div>

        {#if tracks.length === 0}
          <p class="rounded-xl border border-dashed border-[var(--border)] p-3 text-center text-xs text-[var(--text-muted)]">
            No breadcrumbs recorded yet. Start GPS or import a
            <span class="num-mono text-[var(--text)]">.geojson</span> /
            <span class="num-mono text-[var(--text)]">.rctrk</span> /
            <span class="num-mono text-[var(--text)]">.csv</span> track.
          </p>
        {:else}
          <div class="space-y-1.5">
            {#each tracks as track (track.id)}
              <button
                type="button"
                onclick={() => fitPoints(track.points)}
                class="flex min-h-[44px] w-full items-center justify-between gap-2 rounded-xl border border-[var(--border)] bg-[var(--surface-raised)]/40 px-3 py-2 text-left transition-colors hover:bg-[var(--surface-raised)]/80"
              >
                <div class="min-w-0">
                  <div class="truncate text-xs font-semibold text-[var(--text)]">{track.name}</div>
                  <div class="num-mono text-[10px] text-[var(--text-muted)]">
                    {track.points.length} pts · {track.source}
                  </div>
                </div>
                <span class="shrink-0 text-[11px] font-medium text-[var(--accent)]">Fit</span>
              </button>
            {/each}
          </div>
        {/if}
      </section>

      <!-- Local Offline PMTiles Quick List -->
      <section class="space-y-2">
        <div class="flex items-center justify-between">
          <h3 class="text-xs font-semibold tracking-wide text-[var(--text)] uppercase">
            Local .pmtiles ({mapStore.pmtilesFiles.length})
          </h3>
          <button
            type="button"
            onclick={() => (layersSheetOpen = true)}
            class="text-[11px] font-semibold text-[var(--accent)] hover:underline"
          >
            Manage
          </button>
        </div>

        {#if mapStore.pmtilesFiles.length === 0}
          <button
            type="button"
            onclick={() => (layersSheetOpen = true)}
            class="flex min-h-[44px] w-full items-center justify-center gap-1.5 rounded-xl border border-dashed border-[var(--border)] text-xs font-medium text-[var(--text-muted)] hover:border-[var(--accent)] hover:text-[var(--text)]"
          >
            <Database class="h-3.5 w-3.5" />
            <span>Import Offline PMTiles or Pick Online Map</span>
          </button>
        {:else}
          <div class="space-y-1.5">
            {#each mapStore.pmtilesFiles as file (file.name)}
              {@const header = mapStore.pmtilesHeaders[file.name]}
              {@const active = basemapSource.kind === 'pmtiles' && basemapSource.name === file.name}
              <button
                type="button"
                onclick={() => handleSelectBasemap({ kind: 'pmtiles', name: file.name })}
                class="flex min-h-[44px] w-full items-center justify-between gap-2 rounded-xl border px-3 py-2 text-left transition-colors {active
                  ? 'border-[var(--accent)] bg-[var(--accent)]/12'
                  : 'border-[var(--border)] bg-[var(--surface-raised)]/40 hover:bg-[var(--surface-raised)]/80'}"
              >
                <div class="min-w-0">
                  <div class="truncate text-xs font-semibold text-[var(--text)]">{file.name}</div>
                  <div class="num-mono text-[10px] text-[var(--text-muted)]">
                    {formatBytes(file.size_bytes)}
                    {#if header}
                      · {header.isVector ? 'Vector' : header.isRaster ? 'Raster' : header.kind}
                    {/if}
                  </div>
                </div>
                {#if active}
                  <span class="shrink-0 rounded-full bg-[var(--accent)]/20 px-2 py-0.5 text-[10px] font-semibold text-[var(--accent)]">
                    Active
                  </span>
                {/if}
              </button>
            {/each}
          </div>
        {/if}
      </section>
    </div>
  </BottomSheet>
</div>

<OnlineMapSheet
  open={layersSheetOpen}
  activeSource={basemapSource}
  onSelect={handleSelectBasemap}
  onClose={() => (layersSheetOpen = false)}
/>
