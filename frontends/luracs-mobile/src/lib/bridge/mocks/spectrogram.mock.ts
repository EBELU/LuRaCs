import type { SpectrogramBridge } from '../domains/spectrogram';
import { mockEngine } from './state.mock';

export const mockSpectrogramBridge: SpectrogramBridge = {
  startSpectrogram: async (request) => mockEngine.startSpectrogram(request),
  setSpectrogramPaused: async (name, paused) => mockEngine.setSpectrogramPaused(name, paused),
  closeSpectrogram: async (name) => mockEngine.closeSpectrogram(name),
  resizeSpectrogramDeque: async (length) => mockEngine.resizeSpectrogramDeque(length),
  exportSpectrogramToSpectrum: async ({ dbName, spectrumName }) =>
    mockEngine.exportSpectrogramToSpectrum(dbName, spectrumName),
  addSpectrogramRoi: async (xLow, xHigh, alias) => mockEngine.addSpectrogramRoi(xLow, xHigh, alias),
  updateSpectrogramRoi: async (request) => mockEngine.updateSpectrogramRoi(request),
  removeSpectrogramRoi: async (tag) => mockEngine.removeSpectrogramRoi(tag),
  clearSpectrogramRois: async () => mockEngine.clearSpectrogramRois(),
};
