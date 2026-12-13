import type { RoisBridge } from '../domains/rois';
import { mockEngine } from './state.mock';

export const mockRoisBridge: RoisBridge = {
  addRoi: async (request) => mockEngine.addRoi(request),
  snapPeakRoi: async (clickX, spectrumName) => mockEngine.snapPeakRoi(clickX, spectrumName),
  pasteRoiAt: async (centerX, width, ownerSpectrum) => {
    const half = (width ?? 90) / 2;
    mockEngine.addRoi({
      xLow: Math.max(0, centerX - half),
      xHigh: centerX + half,
      ownerSpectrum: ownerSpectrum ?? null,
    });
  },
  updateRoiBounds: async (tag, xLow, xHigh) => mockEngine.updateRoiBounds(tag, xLow, xHigh),
  updateRoiSettings: async (tag, patch) => mockEngine.updateRoiSettings(tag, patch),
  selectRoi: async (tag) => mockEngine.selectRoi(tag),
  removeRoi: async (tag) => mockEngine.removeRoi(tag),
  clearAllRois: async () => mockEngine.clearAllRois(),
  setRoiCps: async (enabled) => mockEngine.setRoiCps(enabled),
  setRoiBkgSub: async (enabled) => mockEngine.setRoiBkgSub(enabled),
  saveRoisToLibrary: async () => {},
  exportRoisCsv: async () => ({
    mode: 'share',
    fileNames: ['mock_rois.csv'],
    saved: null,
    shared: true,
    paths: ['/tmp/mock_rois.csv'],
  }),
  autoMatchRois: async (request) => mockEngine.autoMatchRois(request),
  runPeakSearch: async (request) => mockEngine.runPeakSearch(request),
};
