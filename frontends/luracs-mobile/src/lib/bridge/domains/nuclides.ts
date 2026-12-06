import { invoke } from '@tauri-apps/api/core';
import type { NuclideDetailDto, NuclidesAndChainsDto } from '../types';

export interface NuclidesBridge {
  readonly listNuclidesAndChains: (
    requirePhotonEmissions?: boolean,
  ) => Promise<NuclidesAndChainsDto>;
  readonly getNuclideDetail: (name: string) => Promise<NuclideDetailDto>;
  readonly trackNuclide: (name: string, show: boolean, color?: string | null) => Promise<void>;
}

export const tauriNuclidesBridge: NuclidesBridge = {
  listNuclidesAndChains: (requirePhotonEmissions?: boolean) =>
    invoke<NuclidesAndChainsDto>('list_nuclides_and_chains', {
      requirePhotonEmissions: requirePhotonEmissions ?? null,
    }),
  getNuclideDetail: (name: string) => invoke<NuclideDetailDto>('get_nuclide_detail', { name }),
  trackNuclide: (name: string, show: boolean, color?: string | null) =>
    invoke<void>('track_nuclide', { name, show, color: color ?? null }),
};
