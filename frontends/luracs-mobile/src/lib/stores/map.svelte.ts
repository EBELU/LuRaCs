import {
  gps as gpsBridge,
  map as mapBridge,
  type ExportModeDto,
  type ExportResultDto,
  type GpsFixDto,
  type GpsStatusDto,
  type LocalPmtilesFile,
  type MapTrackDto,
  type MappingBufferDto,
  type PmtilesHeaderInfoDto,
  type SpatialKrigingGridDto,
  type TrackPointDto,
} from '$lib/bridge';
import { devicesStore } from './devices.svelte';

class MapStore {
  gpsConnected = $state(false);
  androidGpsActive = $state(false);
  latestFix = $state<GpsFixDto | null>(null);
  deviceFixes = $state<Record<string, GpsFixDto>>({});
  breadcrumbs = $state<TrackPointDto[]>([]);
  mappingBuffers = $state<Record<string, MappingBufferDto>>({});
  importedTracks = $state<MapTrackDto[]>([]);
  pmtilesFiles = $state<LocalPmtilesFile[]>([]);
  selectedPmtiles = $state<string | null>(null);
  pmtilesHeaders = $state<Record<string, PmtilesHeaderInfoDto>>({});

  hydrateGps(gps: GpsStatusDto): void {
    this.gpsConnected = gps.connected;
    this.androidGpsActive = gps.androidGpsActive;
    this.latestFix = gps.latestFix;
    if (gps.latestFix) {
      this.appendBreadcrumbFromFix(gps.latestFix);
    }
  }

  setGpsConnection(connected: boolean): void {
    this.gpsConnected = connected;
    if (!connected) {
      this.androidGpsActive = false;
    }
  }

  updateGpsFix(fix: GpsFixDto): void {
    this.latestFix = fix;
    this.gpsConnected = true;
    this.appendBreadcrumbFromFix(fix);
  }

  updateDeviceGpsFix(name: string, fix: GpsFixDto): void {
    this.deviceFixes = { ...this.deviceFixes, [name]: fix };
  }

  updateMappingBuffer(buffer: MappingBufferDto): void {
    this.mappingBuffers = {
      ...this.mappingBuffers,
      [buffer.loggerName]: buffer,
    };
  }

  private appendBreadcrumbFromFix(fix: GpsFixDto): void {
    if (!fix.valid || fix.latitude === null || fix.longitude === null) return;
    const last = this.breadcrumbs[this.breadcrumbs.length - 1];
    if (
      last &&
      Math.abs(last.latitude - fix.latitude) < 1e-7 &&
      Math.abs(last.longitude - fix.longitude) < 1e-7
    ) {
      return;
    }
    const rt = devicesStore.activeDetector?.realTime ?? null;
    // Rust GpsFixDto.timestamp is Unix seconds (~1.7e9); browser mock uses ms (> 1e11).
    const tsSec = fix.timestamp > 1e11 ? fix.timestamp / 1000 : fix.timestamp;
    const nextPoint: TrackPointDto = {
      timestamp: tsSec,
      latitude: fix.latitude,
      longitude: fix.longitude,
      countRate: rt && Number.isFinite(rt.cps) ? rt.cps : null,
      doseRate: rt && Number.isFinite(rt.dr) ? rt.dr : null,
    };
    this.breadcrumbs = [...this.breadcrumbs.slice(-999), nextPoint];
  }

  clearBreadcrumbs(): void {
    this.breadcrumbs = [];
  }

  clearMappingBuffers(): void {
    this.mappingBuffers = {};
  }

  async startAndroidGps(): Promise<boolean> {
    const active = await gpsBridge.startGps();
    this.androidGpsActive = active;
    this.gpsConnected = active;
    return active;
  }

  async stopGps(): Promise<boolean> {
    const stopped = await gpsBridge.stopGps();
    this.androidGpsActive = false;
    this.gpsConnected = false;
    return stopped;
  }

  async connectMockGps(): Promise<void> {
    await gpsBridge.connectMockGps();
    this.gpsConnected = true;
  }

  async connectUsbSerialGps(port: string, baudRate?: number): Promise<void> {
    await gpsBridge.connectUsbSerialGps(port, baudRate);
  }

  async refreshPmtiles(): Promise<LocalPmtilesFile[]> {
    const files = await mapBridge.listLocalPmtiles();
    this.pmtilesFiles = files;
    if (!this.selectedPmtiles || !files.some((f) => f.name === this.selectedPmtiles)) {
      this.selectedPmtiles = files[0]?.name ?? null;
    }
    return files;
  }

  async importPmtiles(): Promise<LocalPmtilesFile> {
    const imported = await mapBridge.importPmtilesViaSaf();
    await this.refreshPmtiles();
    this.selectedPmtiles = imported.name;
    return imported;
  }

  async deletePmtiles(name: string): Promise<boolean> {
    const ok = await mapBridge.deleteLocalPmtiles(name);
    await this.refreshPmtiles();
    return ok;
  }

  async probePmtiles(name: string): Promise<PmtilesHeaderInfoDto> {
    const info = await mapBridge.probePmtilesHeader(name);
    this.pmtilesHeaders = { ...this.pmtilesHeaders, [name]: info };
    return info;
  }

  async importTrack(): Promise<MapTrackDto | null> {
    const track = await mapBridge.importTrackViaSaf();
    if (track) {
      this.importedTracks = [...this.importedTracks, track];
    }
    return track;
  }

  async exportTrackGeojson(options?: {
    dbName?: string | null;
    points?: TrackPointDto[] | null;
    fileName?: string | null;
    mode?: ExportModeDto;
  }): Promise<ExportResultDto> {
    return mapBridge.exportTrackGeojson({
      dbName: options?.dbName ?? null,
      points: options?.points ?? (this.breadcrumbs.length > 0 ? this.breadcrumbs : null),
      fileName: options?.fileName ?? null,
      mode: options?.mode ?? 'saf',
    });
  }

  async computeKriging(
    points: TrackPointDto[],
    metric: 'doseRate' | 'cps',
    rows = 28,
    cols = 28,
  ): Promise<SpatialKrigingGridDto | null> {
    if (points.length < 3) return null;
    return mapBridge.computeTrackKriging({ points, metric, rows, cols });
  }
}

export const mapStore = new MapStore();
