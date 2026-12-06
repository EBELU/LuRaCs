import {
  rois as roisBridge,
  type AddRoiRequestDto,
  type AutoMatchRoisRequestDto,
  type FitGroupCurveDto,
  type PeakSearchDiagnosticsDto,
  type PeakSearchRequestDto,
  type RoiDto,
  type RoiMatchResultDto,
  type RoiSettingsPatchDto,
  type SpectraSnapshotDto,
} from '$lib/bridge';

class RoisStore {
  rois = $state<RoiDto[]>([]);
  selectedRoiTag = $state<string | null>(null);
  isCps = $state(false);
  isBkgSub = $state(false);
  fitCurvesBySpectrum = $state<Record<string, FitGroupCurveDto[]>>({});
  peakSearchDiagnostics = $state<PeakSearchDiagnosticsDto | null>(null);
  searchingPeaks = $state(false);

  readonly selectedRoi = $derived<RoiDto | null>(
    this.rois.find((r) => r.tag === this.selectedRoiTag) ?? null,
  );

  hydrate(snapshot: SpectraSnapshotDto): void {
    this.rois = snapshot.rois;
    this.selectedRoiTag = snapshot.selectedRoi;
    this.isCps = snapshot.isCps;
    this.isBkgSub = snapshot.isBkgSub;
    const map: Record<string, FitGroupCurveDto[]> = {};
    for (const spec of snapshot.spectra) {
      map[spec.name] = spec.fitCurves;
    }
    this.fitCurvesBySpectrum = map;
  }

  upsertRoiLocal(roi: RoiDto): void {
    const idx = this.rois.findIndex((r) => r.tag === roi.tag);
    if (idx >= 0) {
      const next = [...this.rois];
      next[idx] = roi;
      this.rois = next;
    } else {
      this.rois = [...this.rois, roi];
    }
    if (roi.selected) {
      this.selectedRoiTag = roi.tag;
    }
  }

  removeRoiLocal(tag: string): void {
    this.rois = this.rois.filter((r) => r.tag !== tag);
    if (this.selectedRoiTag === tag) {
      this.selectedRoiTag = this.rois[0]?.tag ?? null;
    }
  }

  setFitCurvesLocal(spectrum: string, curves: FitGroupCurveDto[]): void {
    this.fitCurvesBySpectrum = {
      ...this.fitCurvesBySpectrum,
      [spectrum]: curves,
    };
  }

  async addRoi(request: AddRoiRequestDto): Promise<void> {
    await roisBridge.addRoi(request);
  }

  async snapPeakRoi(
    clickX: number,
    spectrumName?: string | null,
    ownerSpectrum?: string | null,
  ): Promise<[number, number] | null> {
    return roisBridge.snapPeakRoi(clickX, spectrumName, ownerSpectrum);
  }

  async pasteRoiAt(
    centerX: number,
    width?: number | null,
    ownerSpectrum?: string | null,
  ): Promise<void> {
    await roisBridge.pasteRoiAt(centerX, width, ownerSpectrum);
  }

  async updateBounds(tag: string, xLow: number, xHigh: number, refit = true): Promise<void> {
    await roisBridge.updateRoiBounds(tag, xLow, xHigh, refit);
  }

  async updateSettings(tag: string, patch: RoiSettingsPatchDto): Promise<void> {
    await roisBridge.updateRoiSettings(tag, patch);
  }

  async select(tag: string | null): Promise<void> {
    this.selectedRoiTag = tag;
    this.rois = this.rois.map((r) => ({ ...r, selected: r.tag === tag }));
    await roisBridge.selectRoi(tag);
  }

  async remove(tag: string): Promise<void> {
    await roisBridge.removeRoi(tag);
  }

  async clearAll(): Promise<void> {
    await roisBridge.clearAllRois();
  }

  async setCps(enabled: boolean): Promise<void> {
    this.isCps = enabled;
    await roisBridge.setRoiCps(enabled);
  }

  async setBkgSub(enabled: boolean): Promise<void> {
    this.isBkgSub = enabled;
    await roisBridge.setRoiBkgSub(enabled);
  }

  async saveToLibrary(name: string, ownerSpectrum?: string | null): Promise<void> {
    await roisBridge.saveRoisToLibrary(name, ownerSpectrum);
  }

  async autoMatch(request: AutoMatchRoisRequestDto = {}): Promise<RoiMatchResultDto[]> {
    return roisBridge.autoMatchRois(request);
  }

  async runPeakSearch(request: PeakSearchRequestDto): Promise<PeakSearchDiagnosticsDto> {
    this.searchingPeaks = true;
    try {
      const diag = await roisBridge.runPeakSearch(request);
      this.peakSearchDiagnostics = diag;
      return diag;
    } finally {
      this.searchingPeaks = false;
    }
  }
}

export const roisStore = new RoisStore();
