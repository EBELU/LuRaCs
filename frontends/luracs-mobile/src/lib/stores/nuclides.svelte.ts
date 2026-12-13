import {
  nuclides as nuclidesBridge,
  type DecayChainDto,
  type NuclideDetailDto,
  type NuclideSummaryDto,
  type TrackedNuclideDto,
} from '$lib/bridge';

export type NuclideEmissionFilter = 'all' | 'gamma' | 'xray' | 'alpha' | 'beta';

function isSubsequence(needle: string, haystack: string): boolean {
  let ni = 0;
  for (let hi = 0; hi < haystack.length && ni < needle.length; hi++) {
    if (haystack[hi] === needle[ni]) ni++;
  }
  return ni === needle.length;
}

function parseEnergyQueryKev(raw: string): number | null {
  const cleaned = raw.trim().toLowerCase().replace(/\s*kev$/, '').trim();
  if (!/^\d+(\.\d+)?$/.test(cleaned)) return null;
  const val = Number(cleaned);
  return Number.isFinite(val) && val > 0 ? val : null;
}

class NuclidesStore {
  nuclides = $state<NuclideSummaryDto[]>([]);
  chains = $state<DecayChainDto[]>([]);
  tracked = $state<TrackedNuclideDto[]>([]);
  selectedDetail = $state<NuclideDetailDto | null>(null);
  searchQuery = $state('');
  emissionFilter = $state<NuclideEmissionFilter>('all');
  ddepOnly = $state(false);
  loading = $state(false);

  readonly filteredNuclides = $derived.by<NuclideSummaryDto[]>(() => {
    const base = this.nuclides.filter((n) => {
      if (this.ddepOnly && (n.source ?? '').toLowerCase() !== 'ddep') return false;
      switch (this.emissionFilter) {
        case 'gamma':
          return n.hasGamma !== false;
        case 'xray':
          return Boolean(n.hasXray);
        case 'alpha':
          return Boolean(n.hasAlpha);
        case 'beta':
          return Boolean(n.hasBeta);
        default:
          return true;
      }
    });

    const q = this.searchQuery.trim().toLowerCase();
    if (q.length === 0) return base;

    const energyKev = parseEnergyQueryKev(q);
    if (energyKev !== null) {
      const tol = Math.max(5, energyKev * 0.02);
      const hits: Array<{ nuc: NuclideSummaryDto; delta: number; ddepRank: number }> = [];
      for (const n of base) {
        const energies = n.topPhotonEnergiesKev ?? [];
        let bestDelta = Infinity;
        for (const e of energies) {
          const d = Math.abs(e - energyKev);
          if (d < bestDelta) bestDelta = d;
        }
        if (bestDelta <= tol) {
          hits.push({
            nuc: n,
            delta: bestDelta,
            ddepRank: (n.source ?? '').toLowerCase() === 'ddep' ? 0 : 1,
          });
        }
      }
      hits.sort((a, b) => a.delta - b.delta || a.ddepRank - b.ddepRank || a.nuc.massNumber - b.nuc.massNumber);
      return hits.map((h) => h.nuc);
    }

    const compactQ = q.replace(/[-\s]/g, '');
    const scored: Array<{ nuc: NuclideSummaryDto; tier: number; ddepRank: number }> = [];
    for (const n of base) {
      const idLower = n.id.toLowerCase();
      const compactId = idLower.replace(/[-\s]/g, '');
      const elemLower = (n.elementName ?? '').toLowerCase();
      const symLower = n.symbol.toLowerCase();

      let tier = -1;
      if (idLower === q || compactId === compactQ) tier = 0;
      else if (idLower.startsWith(q) || compactId.startsWith(compactQ)) tier = 1;
      else if (symLower === compactQ || elemLower.startsWith(q)) tier = 2;
      else if (idLower.includes(q) || compactId.includes(compactQ) || elemLower.includes(q)) tier = 3;
      else if (compactQ.length >= 2 && (isSubsequence(compactQ, compactId) || isSubsequence(compactQ, elemLower))) {
        tier = 4;
      }

      if (tier >= 0) {
        scored.push({
          nuc: n,
          tier,
          ddepRank: (n.source ?? '').toLowerCase() === 'ddep' ? 0 : 1,
        });
      }
    }
    scored.sort(
      (a, b) =>
        a.tier - b.tier ||
        a.ddepRank - b.ddepRank ||
        a.nuc.massNumber - b.nuc.massNumber ||
        a.nuc.id.localeCompare(b.nuc.id),
    );
    return scored.map((s) => s.nuc);
  });

  hydrateTracked(tracked: TrackedNuclideDto[]): void {
    this.tracked = tracked;
  }

  updateTrackingLocal(nuclide: string, show: boolean, color: string): void {
    this.nuclides = this.nuclides.map((n) =>
      n.id === nuclide ? { ...n, tracked: show, color: show ? color : null } : n,
    );
    if (this.selectedDetail?.id === nuclide) {
      this.selectedDetail = {
        ...this.selectedDetail,
        tracked: show,
        color: show ? color : null,
      };
    }
    if (!show) {
      this.tracked = this.tracked.filter((t) => t.name !== nuclide);
    }
  }

  async loadCatalog(requirePhotonEmissions = true): Promise<void> {
    this.loading = true;
    try {
      const data = await nuclidesBridge.listNuclidesAndChains(requirePhotonEmissions);
      this.nuclides = data.nuclides;
      this.chains = data.chains;
    } finally {
      this.loading = false;
    }
  }

  async loadDetail(name: string): Promise<NuclideDetailDto> {
    const detail = await nuclidesBridge.getNuclideDetail(name);
    this.selectedDetail = detail;
    return detail;
  }

  async trackNuclide(name: string, show: boolean, color?: string | null): Promise<void> {
    await nuclidesBridge.trackNuclide(name, show, color);
  }
}

export const nuclidesStore = new NuclidesStore();
