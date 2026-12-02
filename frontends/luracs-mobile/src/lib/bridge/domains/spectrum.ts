import { Channel, invoke } from '@tauri-apps/api/core';
import { decodeLittleEndianFloat32 } from '../codec';

export const SPECTRUM_CHANNELS = 1024;

export interface SpectrumBridge {
  readonly startSpectrumStream: (onFrame: (spectrum: Float32Array) => void) => Promise<void>;
  readonly stopSpectrumStream: () => Promise<void>;
}

export const tauriSpectrumBridge: SpectrumBridge = {
  startSpectrumStream: async (onFrame: (spectrum: Float32Array) => void): Promise<void> => {
    const channel = new Channel<ArrayBuffer>();
    channel.onmessage = (payload) => {
      const decoded = decodeLittleEndianFloat32(payload);
      if (decoded) {
        onFrame(decoded);
      }
    };

    await invoke<void>('start_spectrum_stream', { onFrame: channel });
  },
  stopSpectrumStream: async (): Promise<void> => {
    await invoke<void>('stop_spectrum_stream');
  },
};
