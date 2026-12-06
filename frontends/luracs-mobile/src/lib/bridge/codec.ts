import {
  BINARY_FRAME_VERSION,
  SPECTROGRAM_FLAG_IS_PAUSED,
  SPECTRUM_FLAG_CALIBRATED,
  SPECTRUM_FLAG_HAS_BG,
  SPECTRUM_FLAG_HAS_X_AXIS,
  type SpectrogramFrame,
  type SpectrumFrame,
} from './types';

const utf8Decoder = new TextDecoder('utf-8');
const utf8Encoder = new TextEncoder();

export function toByteView(payload: unknown): Uint8Array | null {
  if (payload instanceof Uint8Array) {
    return payload;
  }
  if (payload instanceof ArrayBuffer) {
    return new Uint8Array(payload);
  }
  if (ArrayBuffer.isView(payload)) {
    return new Uint8Array(payload.buffer, payload.byteOffset, payload.byteLength);
  }
  if (Array.isArray(payload)) {
    return new Uint8Array(payload);
  }
  return null;
}

export function decodeLittleEndianFloat32(payload: unknown): Float32Array | null {
  const bytes = toByteView(payload);
  if (!bytes || bytes.byteLength < 4) return null;
  const len = Math.floor(bytes.byteLength / 4);
  if (len === 0) return null;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const out = new Float32Array(len);
  for (let i = 0; i < len; i++) {
    out[i] = view.getFloat32(i * 4, true);
  }
  return out;
}

function readFloat32ArrayLE(view: DataView, byteOffset: number, count: number): Float32Array {
  const out = new Float32Array(count);
  for (let i = 0; i < count; i++) {
    out[i] = view.getFloat32(byteOffset + i * 4, true);
  }
  return out;
}

function readFloat64ArrayLE(view: DataView, byteOffset: number, count: number): Float64Array {
  const out = new Float64Array(count);
  for (let i = 0; i < count; i++) {
    out[i] = view.getFloat64(byteOffset + i * 8, true);
  }
  return out;
}

function readUint64AsNumberLE(view: DataView, byteOffset: number): number {
  if (typeof view.getBigUint64 === 'function') {
    return Number(view.getBigUint64(byteOffset, true));
  }
  const lo = view.getUint32(byteOffset, true);
  const hi = view.getUint32(byteOffset + 4, true);
  return hi * 4294967296 + lo;
}

function writeUint64LE(view: DataView, byteOffset: number, value: number): void {
  const clamped = Math.max(0, Math.floor(Number.isFinite(value) ? value : 0));
  if (typeof view.setBigUint64 === 'function') {
    view.setBigUint64(byteOffset, BigInt(clamped), true);
    return;
  }
  const lo = clamped >>> 0;
  const hi = Math.floor(clamped / 4294967296) >>> 0;
  view.setUint32(byteOffset, lo, true);
  view.setUint32(byteOffset + 4, hi, true);
}

/**
 * Decodes a Tier-1 1D spectrum binary frame matching `src-tauri/src/frames.rs`:
 * `[u8 version=1, u8 flags (bit0=has_bg, bit1=has_x_axis, bit2=calibrated),
 *   u16 name_len, utf8 name, u32 channels, f64 live_time, f64 real_time,
 *   u64 total_counts, f64 bg_live_time, u64 bg_counts, u32 x_axis_hash,
 *   f32[channels] fg_y, optional f32[channels] bg_y, optional f32[channels] x_kev]`
 */
export function decodeSpectrumFrame(buf: ArrayBuffer | Uint8Array): SpectrumFrame {
  const bytes = buf instanceof Uint8Array ? buf : new Uint8Array(buf);
  if (bytes.byteLength < 4) {
    throw new Error(`SpectrumFrame buffer too short (${bytes.byteLength} bytes)`);
  }

  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let off = 0;

  const version = view.getUint8(off);
  off += 1;
  if (version !== BINARY_FRAME_VERSION) {
    throw new Error(`Unsupported SpectrumFrame version ${version}`);
  }

  const flags = view.getUint8(off);
  off += 1;
  const hasBg = (flags & SPECTRUM_FLAG_HAS_BG) !== 0;
  const hasXAxis = (flags & SPECTRUM_FLAG_HAS_X_AXIS) !== 0;
  const calibrated = (flags & SPECTRUM_FLAG_CALIBRATED) !== 0;

  const nameLen = view.getUint16(off, true);
  off += 2;
  if (off + nameLen + 48 > bytes.byteLength) {
    throw new Error(`SpectrumFrame header truncated (need ${off + nameLen + 48}, got ${bytes.byteLength})`);
  }

  const name = utf8Decoder.decode(bytes.subarray(off, off + nameLen));
  off += nameLen;

  const channels = view.getUint32(off, true);
  off += 4;
  const liveTime = view.getFloat64(off, true);
  off += 8;
  const realTime = view.getFloat64(off, true);
  off += 8;
  const totalCounts = readUint64AsNumberLE(view, off);
  off += 8;
  const bgLiveTime = view.getFloat64(off, true);
  off += 8;
  const bgCounts = readUint64AsNumberLE(view, off);
  off += 8;
  const xAxisHash = view.getUint32(off, true);
  off += 4;

  const arrayCount = 1 + (hasBg ? 1 : 0) + (hasXAxis ? 1 : 0);
  const expectedBytes = off + arrayCount * channels * 4;
  if (bytes.byteLength < expectedBytes) {
    throw new Error(
      `SpectrumFrame payload truncated for '${name}' (expected ${expectedBytes}, got ${bytes.byteLength})`,
    );
  }

  const fgY = readFloat32ArrayLE(view, off, channels);
  off += channels * 4;

  let bgY: Float32Array | null = null;
  if (hasBg) {
    bgY = readFloat32ArrayLE(view, off, channels);
    off += channels * 4;
  }

  let xKev: Float32Array | null = null;
  if (hasXAxis) {
    xKev = readFloat32ArrayLE(view, off, channels);
    off += channels * 4;
  }

  return {
    version,
    flags,
    hasBg,
    hasXAxis,
    calibrated,
    name,
    channels,
    liveTime,
    realTime,
    totalCounts,
    bgLiveTime,
    bgCounts,
    xAxisHash,
    fgY,
    bgY,
    xKev,
  };
}

/**
 * Encodes a 1D `SpectrumFrame` into the exact Tier-1 little-endian binary layout
 * produced by `src-tauri/src/frames.rs` (used by browser mocks and round-trip tests).
 */
export function encodeSpectrumFrame(frame: {
  name: string;
  channels: number;
  calibrated: boolean;
  liveTime: number;
  realTime: number;
  totalCounts: number;
  bgLiveTime: number;
  bgCounts: number;
  xAxisHash: number;
  fgY: Float32Array;
  bgY?: Float32Array | null;
  xKev?: Float32Array | null;
}): Uint8Array {
  const nameBytes = utf8Encoder.encode(frame.name);
  const nameLen = Math.min(nameBytes.byteLength, 0xffff);
  const hasBg = Boolean(frame.bgY && frame.bgY.length === frame.channels);
  const hasXAxis = Boolean(frame.xKev && frame.xKev.length === frame.channels);

  let flags = 0;
  if (hasBg) flags |= SPECTRUM_FLAG_HAS_BG;
  if (hasXAxis) flags |= SPECTRUM_FLAG_HAS_X_AXIS;
  if (frame.calibrated) flags |= SPECTRUM_FLAG_CALIBRATED;

  const arrayCount = 1 + (hasBg ? 1 : 0) + (hasXAxis ? 1 : 0);
  const totalBytes = 4 + nameLen + 48 + arrayCount * frame.channels * 4;
  const out = new Uint8Array(totalBytes);
  const view = new DataView(out.buffer);

  let off = 0;
  view.setUint8(off, BINARY_FRAME_VERSION);
  off += 1;
  view.setUint8(off, flags);
  off += 1;
  view.setUint16(off, nameLen, true);
  off += 2;
  out.set(nameBytes.subarray(0, nameLen), off);
  off += nameLen;

  view.setUint32(off, frame.channels >>> 0, true);
  off += 4;
  view.setFloat64(off, frame.liveTime, true);
  off += 8;
  view.setFloat64(off, frame.realTime, true);
  off += 8;
  writeUint64LE(view, off, frame.totalCounts);
  off += 8;
  view.setFloat64(off, frame.bgLiveTime, true);
  off += 8;
  writeUint64LE(view, off, frame.bgCounts);
  off += 8;
  view.setUint32(off, frame.xAxisHash >>> 0, true);
  off += 4;

  for (let i = 0; i < frame.channels; i++) {
    view.setFloat32(off + i * 4, frame.fgY[i] ?? 0, true);
  }
  off += frame.channels * 4;

  if (hasBg && frame.bgY) {
    for (let i = 0; i < frame.channels; i++) {
      view.setFloat32(off + i * 4, frame.bgY[i] ?? 0, true);
    }
    off += frame.channels * 4;
  }

  if (hasXAxis && frame.xKev) {
    for (let i = 0; i < frame.channels; i++) {
      view.setFloat32(off + i * 4, frame.xKev[i] ?? i, true);
    }
  }

  return out;
}

/**
 * Decodes a Tier-1 2D spectrogram waterfall binary frame matching `src-tauri/src/frames.rs`:
 * `[u8 version=1, u8 flags (bit0=is_paused), u16 name_len, utf8 name,
 *   u32 n_rows, u32 channels, f64 save_interval, f64 total_dose_sv,
 *   f64[n_rows] timestamps, f32[channels] x_kev, f32[n_rows * channels] waterfall]`
 */
export function decodeSpectrogramFrame(buf: ArrayBuffer | Uint8Array): SpectrogramFrame {
  const bytes = buf instanceof Uint8Array ? buf : new Uint8Array(buf);
  if (bytes.byteLength < 4) {
    throw new Error(`SpectrogramFrame buffer too short (${bytes.byteLength} bytes)`);
  }

  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let off = 0;

  const version = view.getUint8(off);
  off += 1;
  if (version !== BINARY_FRAME_VERSION) {
    throw new Error(`Unsupported SpectrogramFrame version ${version}`);
  }

  const flags = view.getUint8(off);
  off += 1;
  const isPaused = (flags & SPECTROGRAM_FLAG_IS_PAUSED) !== 0;

  const nameLen = view.getUint16(off, true);
  off += 2;
  if (off + nameLen + 24 > bytes.byteLength) {
    throw new Error(
      `SpectrogramFrame header truncated (need ${off + nameLen + 24}, got ${bytes.byteLength})`,
    );
  }

  const name = utf8Decoder.decode(bytes.subarray(off, off + nameLen));
  off += nameLen;

  const nRows = view.getUint32(off, true);
  off += 4;
  const channels = view.getUint32(off, true);
  off += 4;
  const saveInterval = view.getFloat64(off, true);
  off += 8;
  const totalDoseSv = view.getFloat64(off, true);
  off += 8;

  const expectedBytes = off + nRows * 8 + channels * 4 + nRows * channels * 4;
  if (bytes.byteLength < expectedBytes) {
    throw new Error(
      `SpectrogramFrame payload truncated for '${name}' (expected ${expectedBytes}, got ${bytes.byteLength})`,
    );
  }

  const timestamps = readFloat64ArrayLE(view, off, nRows);
  off += nRows * 8;

  const xKev = readFloat32ArrayLE(view, off, channels);
  off += channels * 4;

  const waterfall = readFloat32ArrayLE(view, off, nRows * channels);

  return {
    version,
    flags,
    isPaused,
    name,
    nRows,
    channels,
    saveInterval,
    totalDoseSv,
    timestamps,
    xKev,
    waterfall,
  };
}

/**
 * Encodes a 2D `SpectrogramFrame` into the exact Tier-1 little-endian binary layout
 * produced by `src-tauri/src/frames.rs`.
 */
export function encodeSpectrogramFrame(frame: {
  name: string;
  isPaused: boolean;
  nRows: number;
  channels: number;
  saveInterval: number;
  totalDoseSv: number;
  timestamps: Float64Array;
  xKev: Float32Array;
  waterfall: Float32Array;
}): Uint8Array {
  const nameBytes = utf8Encoder.encode(frame.name);
  const nameLen = Math.min(nameBytes.byteLength, 0xffff);
  const flags = frame.isPaused ? SPECTROGRAM_FLAG_IS_PAUSED : 0;

  const totalBytes =
    4 + nameLen + 24 + frame.nRows * 8 + frame.channels * 4 + frame.nRows * frame.channels * 4;
  const out = new Uint8Array(totalBytes);
  const view = new DataView(out.buffer);

  let off = 0;
  view.setUint8(off, BINARY_FRAME_VERSION);
  off += 1;
  view.setUint8(off, flags);
  off += 1;
  view.setUint16(off, nameLen, true);
  off += 2;
  out.set(nameBytes.subarray(0, nameLen), off);
  off += nameLen;

  view.setUint32(off, frame.nRows >>> 0, true);
  off += 4;
  view.setUint32(off, frame.channels >>> 0, true);
  off += 4;
  view.setFloat64(off, frame.saveInterval, true);
  off += 8;
  view.setFloat64(off, frame.totalDoseSv, true);
  off += 8;

  for (let r = 0; r < frame.nRows; r++) {
    view.setFloat64(off + r * 8, frame.timestamps[r] ?? 0, true);
  }
  off += frame.nRows * 8;

  for (let ch = 0; ch < frame.channels; ch++) {
    view.setFloat32(off + ch * 4, frame.xKev[ch] ?? ch, true);
  }
  off += frame.channels * 4;

  const cellCount = frame.nRows * frame.channels;
  for (let i = 0; i < cellCount; i++) {
    view.setFloat32(off + i * 4, frame.waterfall[i] ?? 0, true);
  }

  return out;
}
