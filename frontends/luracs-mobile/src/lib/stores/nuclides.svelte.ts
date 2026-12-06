import {
  nuclides as nuclidesBridge,
  type DecayChainDto,
  type NuclideDetailDto,
  type NuclideSummaryDto,
  type TrackedNuclideDto,
} from '$lib/bridge';

class NuclidesStore {
  nuclides = $state<NuclideSummaryDto[]>([]);
  chains = $state<DecayChainDto[]>([]);
  tracked = $state<TrackedNuclideDto[]>([]);
  selectedDetail = $state<NuclideDetailDto | null>(null);
  searchQuery = $state('');
  loading = $state(false);

  readonly filteredNuclides = $derived<NuclideSummaryDto[]>(
    this.searchQuery.trim().length === 0
      ? this.nuclides
      : this.nuclides.filter((n) => {
          const q = this.searchQuery.trim().toLowerCase();
          return (
            n.id.toLowerCase().includes(q) ||
            n.displayName.toLowerCase().includes(q) ||
            n.symbol.toLowerCase().includes(q)
          );
        }),
  );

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
