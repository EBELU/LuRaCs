import type { SpectraBridge } from '../domains/spectra';
import { mockEngine } from './state.mock';

export const mockSpectraBridge: SpectraBridge = {
  getSpectraSnapshot: async () => mockEngine.getSpectraSnapshot(),
  setSpectrumVisibility: async (name, visible) => mockEngine.setSpectrumVisibility(name, visible),
  setSpectrumColor: async (name, color, role) => mockEngine.setSpectrumColor(name, color, role),
  setSpectrumBackgroundFromLibrary: async (targetSpectrum) =>
    mockEngine.setSpectrumBackground(targetSpectrum),
  setSpectrumBackgroundViaSaf: async (targetSpectrum) =>
    mockEngine.setSpectrumBackground(targetSpectrum),
  setSpectrumContinuumBackground: async (targetSpectrum) =>
    mockEngine.setSpectrumBackground(targetSpectrum),
  clearSpectrumBackground: async (name) => mockEngine.clearSpectrumBackground(name),
  removeSpectrum: async (name) => mockEngine.removeSpectrum(name),
  saveSpectrumToLibrary: async (name) => mockEngine.saveSpectrumToLibrary(name),
  exportActiveSpectrum: async ({ spectrumName, format, mode, fileName }) =>
    mockEngine.exportActiveSpectrum(spectrumName, format, mode ?? 'saf', fileName),
  setTabbedSpectrumView: async (enabled) => mockEngine.setTabbedSpectrumView(enabled),
  computePeakFeatures: async (energyKev) => mockEngine.computePeakFeatures(energyKev),
};
