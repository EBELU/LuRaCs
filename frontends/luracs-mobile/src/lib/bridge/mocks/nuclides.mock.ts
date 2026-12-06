import type { NuclidesBridge } from '../domains/nuclides';
import { mockEngine } from './state.mock';

export const mockNuclidesBridge: NuclidesBridge = {
  listNuclidesAndChains: async () => mockEngine.listNuclidesAndChains(),
  getNuclideDetail: async (name) => mockEngine.getNuclideDetail(name),
  trackNuclide: async (name, show, color) => mockEngine.trackNuclide(name, show, color),
};
