import { Channel, invoke } from '@tauri-apps/api/core';

export interface AppInfo {
  version: string;
  platform: string;
  plugin_loaded: boolean;
}

export interface UsbDeviceSummary {
  device_name: string;
  vendor_id: number;
  product_id: number;
  product_name: string | null;
}

export interface BleDeviceSummary {
  name: string | null;
  address: string;
  rssi: number | null;
}

export interface AndroidGpsFix {
  latitude: number;
  longitude: number;
  altitude: number | null;
  speed_mps: number | null;
  bearing: number | null;
  accuracy_m: number | null;
  timestamp_ms: number;
  provider: string;
}

export interface LocalPmtilesFile {
  name: string;
  size_bytes: number;
}

export interface SavedFileResult {
  uri: string;
  display_name: string;
  bytes_written: number;
}

export interface PmtilesRangeProbeResult {
  url: string;
  status: number;
  content_range: string | null;
  byte_length: number;
  preview: string;
}

export const SPECTRUM_CHANNELS = 1024;

declare global {
  interface Window {
    __TAURI_INTERNALS__?: unknown;
  }
}

export function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && typeof window.__TAURI_INTERNALS__ !== 'undefined';
}

function decodeLittleEndianFloat32(payload: unknown): Float32Array | null {
  if (payload instanceof ArrayBuffer) {
    const len = Math.floor(payload.byteLength / 4);
    if (len === 0) return null;
    const view = new DataView(payload);
    const out = new Float32Array(len);
    for (let i = 0; i < len; i++) {
      out[i] = view.getFloat32(i * 4, true);
    }
    return out;
  }

  if (ArrayBuffer.isView(payload)) {
    const view = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
    const len = Math.floor(payload.byteLength / 4);
    if (len === 0) return null;
    const out = new Float32Array(len);
    for (let i = 0; i < len; i++) {
      out[i] = view.getFloat32(i * 4, true);
    }
    return out;
  }

  if (Array.isArray(payload) && payload.length >= 4) {
    const bytes = new Uint8Array(payload);
    const view = new DataView(bytes.buffer);
    const len = Math.floor(bytes.byteLength / 4);
    const out = new Float32Array(len);
    for (let i = 0; i < len; i++) {
      out[i] = view.getFloat32(i * 4, true);
    }
    return out;
  }

  return null;
}

// --- Browser preview mock state ---
let mockTimer: ReturnType<typeof setInterval> | null = null;
let mockTick = 0;

function generateMockSpectrum(tick: number): Float32Array {
  const counts = new Float32Array(SPECTRUM_CHANNELS);
  // 1024 channels spanning ~0..3000 keV -> Cs-137 662 keV is near channel ~226
  const peakCenter = 226;
  const peakSigma = 11;
  const peakAmp = 420 + Math.sin(tick * 0.25) * 18;
  const comptonEdge = 162;

  for (let ch = 0; ch < SPECTRUM_CHANNELS; ch++) {
    const bg = 28 * Math.exp(-ch / 240) + 2.5;
    const compton = ch < comptonEdge ? 32 * (1 - ch / (comptonEdge * 1.15)) : 0;
    const dx = (ch - peakCenter) / peakSigma;
    const gaussian = peakAmp * Math.exp(-0.5 * dx * dx);
    // Secondary K-40-like small bump around channel 500 (~1460 keV)
    const dx2 = (ch - 500) / 16;
    const k40 = 45 * Math.exp(-0.5 * dx2 * dx2);

    const mean = bg + compton + gaussian + k40;
    // Fast Poisson-like jitter
    const jitter = (Math.random() - 0.5) * 2 * Math.sqrt(Math.max(mean, 1));
    counts[ch] = Math.max(0, mean + jitter);
  }
  return counts;
}

export async function getAppInfo(): Promise<AppInfo> {
  if (!isTauriRuntime()) {
    return {
      version: '0.1.0-mock',
      platform: 'web-browser',
      plugin_loaded: false,
    };
  }
  return invoke<AppInfo>('get_app_info');
}

export async function pingKotlinBridge(value: string): Promise<string> {
  if (!isTauriRuntime()) {
    return `[mock] kotlin-bridge pong: ${value}`;
  }
  return invoke<string>('ping_kotlin_bridge', { value });
}

export async function listUsbDevices(): Promise<UsbDeviceSummary[]> {
  if (!isTauriRuntime()) {
    return [
      {
        device_name: '/dev/bus/usb/001/002 (mock)',
        vendor_id: 0x0a2d,
        product_id: 0x001f,
        product_name: 'ORTEC digiBASE-E (Simulated)',
      },
    ];
  }
  return invoke<UsbDeviceSummary[]>('list_usb_devices');
}

export async function testUsbFdHandoff(deviceName: string): Promise<string> {
  if (!isTauriRuntime()) {
    return `[mock] opened USB FD for ${deviceName}`;
  }
  return invoke<string>('test_usb_fd_handoff', { deviceName });
}

export async function scanBleDevices(durationMs = 3000): Promise<BleDeviceSummary[]> {
  if (!isTauriRuntime()) {
    return [
      {
        name: 'RadiaCode-103 (Simulated)',
        address: 'AA:BB:CC:DD:EE:01',
        rssi: -58,
      },
    ];
  }
  return invoke<BleDeviceSummary[]>('scan_ble_devices', { durationMs });
}

export async function startForegroundService(
  title?: string,
  text?: string,
): Promise<boolean> {
  if (!isTauriRuntime()) {
    return true;
  }
  return invoke<boolean>('start_foreground_service', { title, text });
}

export async function stopForegroundService(): Promise<boolean> {
  if (!isTauriRuntime()) {
    return false;
  }
  return invoke<boolean>('stop_foreground_service');
}

export async function startGps(): Promise<boolean> {
  if (!isTauriRuntime()) {
    return true;
  }
  return invoke<boolean>('start_gps');
}

export async function stopGps(): Promise<boolean> {
  if (!isTauriRuntime()) {
    return false;
  }
  return invoke<boolean>('stop_gps');
}

export async function getLatestGpsFix(): Promise<AndroidGpsFix | null> {
  if (!isTauriRuntime()) {
    return {
      latitude: 52.52,
      longitude: 13.405,
      altitude: 42.0,
      speed_mps: 0.2,
      bearing: 90.0,
      accuracy_m: 4.5,
      timestamp_ms: Date.now(),
      provider: 'mock',
    };
  }
  return invoke<AndroidGpsFix | null>('get_latest_gps_fix');
}

export async function listLocalPmtiles(): Promise<LocalPmtilesFile[]> {
  if (!isTauriRuntime()) {
    return [{ name: 'sample.pmtiles', size_bytes: 4096 }];
  }
  return invoke<LocalPmtilesFile[]>('list_local_pmtiles');
}

export async function importPmtilesViaSaf(): Promise<LocalPmtilesFile> {
  if (!isTauriRuntime()) {
    return { name: 'mock-import.pmtiles', size_bytes: 16384 };
  }
  return invoke<LocalPmtilesFile>('import_pmtiles_via_saf');
}

export async function exportSampleSpectrumViaSaf(): Promise<SavedFileResult> {
  if (!isTauriRuntime()) {
    return {
      uri: 'content://mock/downloads/luracs-snapshot.json',
      display_name: 'luracs-snapshot.json',
      bytes_written: 182,
    };
  }
  return invoke<SavedFileResult>('export_sample_spectrum_via_saf');
}

export async function probePmtilesRange(
  name: string,
  start = 0,
  end = 31,
): Promise<PmtilesRangeProbeResult> {
  if (!isTauriRuntime()) {
    return {
      url: `http://pmtiles-local.localhost/${encodeURIComponent(name)}`,
      status: 206,
      content_range: `bytes ${start}-${end}/4096`,
      byte_length: end - start + 1,
      preview: 'PMTiles\\x03luracs-file-backed-range',
    };
  }

  const encoded = encodeURIComponent(name);
  const candidates = [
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
        .map((b) => (b >= 32 && b <= 126 ? String.fromCharCode(b) : `\\x${b.toString(16).padStart(2, '0')}`))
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
}

export async function startSpectrumStream(
  onFrame: (spectrum: Float32Array) => void,
): Promise<void> {
  if (!isTauriRuntime()) {
    if (mockTimer !== null) {
      clearInterval(mockTimer);
    }
    mockTick = 0;
    onFrame(generateMockSpectrum(mockTick++));
    mockTimer = setInterval(() => {
      onFrame(generateMockSpectrum(mockTick++));
    }, 200);
    return;
  }

  const channel = new Channel<ArrayBuffer>();
  channel.onmessage = (payload) => {
    const decoded = decodeLittleEndianFloat32(payload);
    if (decoded) {
      onFrame(decoded);
    }
  };

  await invoke<void>('start_spectrum_stream', { onFrame: channel });
}

export async function stopSpectrumStream(): Promise<void> {
  if (!isTauriRuntime()) {
    if (mockTimer !== null) {
      clearInterval(mockTimer);
      mockTimer = null;
    }
    return;
  }
  await invoke<void>('stop_spectrum_stream');
}
