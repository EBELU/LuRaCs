import { Channel, invoke } from '@tauri-apps/api/core';
import { decodeSpectrogramFrame, decodeSpectrumFrame, toByteView } from '../codec';
import type {
  BootstrapSnapshotDto,
  CoreEventBatchDto,
  SpectrogramFrame,
  SpectrumFrame,
} from '../types';

export type Unsubscribe = () => void;

export interface CoreBridge {
  readonly getBootstrapSnapshot: () => Promise<BootstrapSnapshotDto>;
  readonly subscribeCoreEvents: (
    onBatch: (batch: CoreEventBatchDto) => void,
  ) => Promise<Unsubscribe>;
  readonly subscribeSpectrumFrames: (
    onFrame: (frame: SpectrumFrame) => void,
  ) => Promise<Unsubscribe>;
  readonly subscribeSpectrogramFrames: (
    onFrame: (frame: SpectrogramFrame) => void,
    dbName?: string | null,
  ) => Promise<Unsubscribe>;
}

export const tauriCoreBridge: CoreBridge = {
  getBootstrapSnapshot: () => invoke<BootstrapSnapshotDto>('get_bootstrap_snapshot'),

  subscribeCoreEvents: async (onBatch: (batch: CoreEventBatchDto) => void): Promise<Unsubscribe> => {
    let active = true;
    const channel = new Channel<CoreEventBatchDto>();
    channel.onmessage = (batch) => {
      if (active) {
        onBatch(batch);
      }
    };
    await invoke<void>('subscribe_core_events', { channel });
    return () => {
      active = false;
      channel.onmessage = () => {};
      void invoke<void>('unsubscribe_channel', { channelId: channel.id }).catch(() => {});
    };
  },

  subscribeSpectrumFrames: async (
    onFrame: (frame: SpectrumFrame) => void,
  ): Promise<Unsubscribe> => {
    let active = true;
    const channel = new Channel<ArrayBuffer>();
    channel.onmessage = (payload) => {
      if (!active) return;
      const bytes = toByteView(payload);
      if (!bytes) return;
      try {
        onFrame(decodeSpectrumFrame(bytes));
      } catch (err) {
        console.error('[bridge/core] failed to decode SpectrumFrame:', err);
      }
    };
    await invoke<void>('subscribe_spectrum_frames', { channel });
    return () => {
      active = false;
      channel.onmessage = () => {};
      void invoke<void>('unsubscribe_channel', { channelId: channel.id }).catch(() => {});
    };
  },

  subscribeSpectrogramFrames: async (
    onFrame: (frame: SpectrogramFrame) => void,
    dbName?: string | null,
  ): Promise<Unsubscribe> => {
    let active = true;
    const channel = new Channel<ArrayBuffer>();
    channel.onmessage = (payload) => {
      if (!active) return;
      const bytes = toByteView(payload);
      if (!bytes) return;
      try {
        onFrame(decodeSpectrogramFrame(bytes));
      } catch (err) {
        console.error('[bridge/core] failed to decode SpectrogramFrame:', err);
      }
    };
    await invoke<void>('subscribe_spectrogram_frames', {
      dbName: dbName ?? null,
      channel,
    });
    return () => {
      active = false;
      channel.onmessage = () => {};
      void invoke<void>('unsubscribe_channel', { channelId: channel.id }).catch(() => {});
    };
  },
};
