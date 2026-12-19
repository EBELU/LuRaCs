import {
  spectra as spectraBridge,
  type ExportModeDto,
  type ExportResultDto,
  type FitGroupCurveDto,
  type PeakFeaturesDto,
  type SpectraSnapshotDto,
  type SpectrumExportFormatDto,
  type SpectrumFrame,
  type SpectrumMetadataDto,
} from '$lib/bridge';

export interface SpectrumBufferEntry {
  readonly name: string;
  readonly channels: number;
  readonly calibrated: boolean;
  readonly liveTime: number;
  readonly realTime: number;
  readonly totalCounts: number;
  readonly bgLiveTime: number;
  readonly bgCounts: number;
  readonly xAxisHash: number;
  readonly fgY: Float32Array;
  readonly bgY: Float32Array | null;
  readonly xKev: Float32Array;
  readonly updatedAtMs: number;
}

function buildFallbackXAxis(channels: number): Float32Array {
  const arr = new Float32Array(channels);
  for (let i = 0; i < channels; i++) {
    arr[i] = i;
  }
  return arr;
}

class SpectraStore {
  spectra = $state<SpectrumMetadataDto[]>([]);
  activeSpectrumName = $state<string | null>(null);
  tabbedView = $state(false);
  isCps = $state(false);
  isBkgSub = $state(false);
  peakFeatures = $state<PeakFeaturesDto | null>(null);

  /**
   * Raw (non-proxied) binary frame buffers keyed by spectrum name.
   * Reassigning the Map reference triggers fine-grained reactivity without
   * deep-proxying 1024–8192 channel Float32Arrays at 20 Hz.
   */
  frames = $state.raw<ReadonlyMap<string, SpectrumBufferEntry>>(new Map());
  frameSeq = $state(0);

  private xAxisCache = new Map<string, { hash: number; xKev: Float32Array }>();

  readonly activeSpectrum = $derived<SpectrumMetadataDto | null>(
    this.spectra.find((s) => s.name === this.activeSpectrumName) ?? this.spectra[0] ?? null,
  );

  readonly activeFrame = $derived<SpectrumBufferEntry | null>(
    this.activeSpectrum ? (this.frames.get(this.activeSpectrum.name) ?? null) : null,
  );

  readonly visibleSpectra = $derived<SpectrumMetadataDto[]>(
    this.spectra.filter((s) => s.showInPlot),
  );

  hydrate(snapshot: SpectraSnapshotDto): void {
    this.spectra = snapshot.spectra;
    this.isCps = snapshot.isCps;
    this.isBkgSub = snapshot.isBkgSub;
    this.tabbedView = snapshot.tabbedSpectrumView;
    if (!this.activeSpectrumName || !snapshot.spectra.some((s) => s.name === this.activeSpectrumName)) {
      this.activeSpectrumName = snapshot.spectra[0]?.name ?? null;
    }
  }

  ingestFrame(frame: SpectrumFrame): void {
    let xKev: Float32Array;
    if (frame.xKev) {
      xKev = frame.xKev;
      this.xAxisCache.set(frame.name, { hash: frame.xAxisHash, xKev });
    } else {
      const cached = this.xAxisCache.get(frame.name);
      if (cached && cached.hash === frame.xAxisHash && cached.xKev.length === frame.channels) {
        xKev = cached.xKev;
      } else {
        xKev = buildFallbackXAxis(frame.channels);
        this.xAxisCache.set(frame.name, { hash: frame.xAxisHash, xKev });
      }
    }

    const entry: SpectrumBufferEntry = {
      name: frame.name,
      channels: frame.channels,
      calibrated: frame.calibrated,
      liveTime: frame.liveTime,
      realTime: frame.realTime,
      totalCounts: frame.totalCounts,
      bgLiveTime: frame.bgLiveTime,
      bgCounts: frame.bgCounts,
      xAxisHash: frame.xAxisHash,
      fgY: frame.fgY,
      bgY: frame.bgY,
      xKev,
      updatedAtMs: Date.now(),
    };

    const next = new Map(this.frames);
    next.set(frame.name, entry);
    this.frames = next;
    this.frameSeq += 1;

    // Keep lightweight summary counters synchronized without re-fetching full snapshot
    const idx = this.spectra.findIndex((s) => s.name === frame.name);
    if (idx >= 0) {
      const cur = this.spectra[idx];
      if (
        cur.liveTime !== frame.liveTime ||
        cur.totalCounts !== frame.totalCounts ||
        cur.calibrated !== frame.calibrated ||
        cur.hasBackground !== frame.hasBg
      ) {
        const updated = [...this.spectra];
        updated[idx] = {
          ...cur,
          liveTime: frame.liveTime,
          realTime: frame.realTime,
          totalCounts: frame.totalCounts,
          bgLiveTime: frame.bgLiveTime,
          bgTotalCounts: frame.bgCounts,
          calibrated: frame.calibrated,
          hasBackground: frame.hasBg,
        };
        this.spectra = updated;
      }
    }
  }

  setActiveSpectrum(name: string | null): void {
    this.activeSpectrumName = name;
  }

  updateVisibilityLocal(name: string, visible: boolean): void {
    this.spectra = this.spectra.map((s) => (s.name === name ? { ...s, showInPlot: visible } : s));
  }

  updateFitCurvesLocal(spectrum: string, fitCurves: FitGroupCurveDto[]): void {
    this.spectra = this.spectra.map((s) => (s.name === spectrum ? { ...s, fitCurves } : s));
  }

  removeSpectrumLocal(name: string): void {
    this.spectra = this.spectra.filter((s) => s.name !== name);
    this.xAxisCache.delete(name);
    if (this.frames.has(name)) {
      const next = new Map(this.frames);
      next.delete(name);
      this.frames = next;
    }
    if (this.activeSpectrumName === name) {
      this.activeSpectrumName = this.spectra[0]?.name ?? null;
    }
  }

  async refreshSnapshot(): Promise<SpectraSnapshotDto> {
    const snap = await spectraBridge.getSpectraSnapshot();
    this.hydrate(snap);
    return snap;
  }

  async setVisibility(name: string, visible: boolean): Promise<void> {
    this.updateVisibilityLocal(name, visible);
    await spectraBridge.setSpectrumVisibility(name, visible);
  }

  async setColor(
    name: string,
    color: string,
    role: 'foreground' | 'background' = 'foreground',
  ): Promise<void> {
    await spectraBridge.setSpectrumColor(name, color, role);
  }

  async setBackgroundFromLibrary(targetSpectrum: string, libraryPath: string): Promise<void> {
    await spectraBridge.setSpectrumBackgroundFromLibrary(targetSpectrum, libraryPath);
  }

  async setBackgroundViaSaf(targetSpectrum: string): Promise<void> {
    await spectraBridge.setSpectrumBackgroundViaSaf(targetSpectrum);
  }

  async setContinuumBackground(targetSpectrum: string, method: 'snip' | 'arpls'): Promise<void> {
    await spectraBridge.setSpectrumContinuumBackground(targetSpectrum, method);
  }

  async clearBackground(name: string): Promise<void> {
    await spectraBridge.clearSpectrumBackground(name);
  }

  async removeSpectrum(name: string): Promise<void> {
    await spectraBridge.removeSpectrum(name);
  }

  async saveToLibrary(name: string): Promise<void> {
    await spectraBridge.saveSpectrumToLibrary(name);
  }

  async exportActive(
    format: SpectrumExportFormatDto,
    mode: ExportModeDto = 'saf',
    fileName?: string | null,
    spectrumName?: string | null,
  ): Promise<ExportResultDto> {
    return spectraBridge.exportActiveSpectrum({
      spectrumName: spectrumName ?? this.activeSpectrumName,
      format,
      mode,
      fileName,
    });
  }

  async setTabbedView(enabled: boolean, activeSpectrum?: string | null): Promise<void> {
    this.tabbedView = enabled;
    await spectraBridge.setTabbedSpectrumView(enabled, activeSpectrum ?? this.activeSpectrumName);
  }

  async computePeakFeatures(energyKev: number): Promise<PeakFeaturesDto> {
    const res = await spectraBridge.computePeakFeatures(energyKev);
    this.peakFeatures = res;
    return res;
  }
}

export const spectraStore = new SpectraStore();
