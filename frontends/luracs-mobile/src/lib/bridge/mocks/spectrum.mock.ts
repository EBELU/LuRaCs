import { SPECTRUM_CHANNELS, type SpectrumBridge } from '../domains/spectrum';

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

export const mockSpectrumBridge: SpectrumBridge = {
  startSpectrumStream: async (onFrame: (spectrum: Float32Array) => void): Promise<void> => {
    if (mockTimer !== null) {
      clearInterval(mockTimer);
    }
    mockTick = 0;
    onFrame(generateMockSpectrum(mockTick++));
    mockTimer = setInterval(() => {
      onFrame(generateMockSpectrum(mockTick++));
    }, 200);
  },
  stopSpectrumStream: async (): Promise<void> => {
    if (mockTimer !== null) {
      clearInterval(mockTimer);
      mockTimer = null;
    }
  },
};
