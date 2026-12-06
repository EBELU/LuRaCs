import type { CoreBridge, Unsubscribe } from '../domains/core';
import type { CoreEventBatchDto, SpectrogramFrame, SpectrumFrame } from '../types';
import { mockEngine } from './state.mock';

export const mockCoreBridge: CoreBridge = {
  getBootstrapSnapshot: async () => mockEngine.getBootstrapSnapshot(),
  subscribeCoreEvents: async (onBatch: (batch: CoreEventBatchDto) => void): Promise<Unsubscribe> =>
    mockEngine.subscribeCoreEvents(onBatch),
  subscribeSpectrumFrames: async (onFrame: (frame: SpectrumFrame) => void): Promise<Unsubscribe> =>
    mockEngine.subscribeSpectrumFrames(onFrame),
  subscribeSpectrogramFrames: async (
    onFrame: (frame: SpectrogramFrame) => void,
    dbName?: string | null,
  ): Promise<Unsubscribe> => mockEngine.subscribeSpectrogramFrames(onFrame, dbName),
};
