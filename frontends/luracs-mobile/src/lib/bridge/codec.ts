export function decodeLittleEndianFloat32(payload: unknown): Float32Array | null {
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
