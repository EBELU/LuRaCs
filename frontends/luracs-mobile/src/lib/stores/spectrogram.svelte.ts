import {
  core as coreBridge,
  spectrogram as spectrogramBridge,
  type SpectrogramFrame,
  type SpectrogramRoiDto,
  type SpectrogramSummaryDto,
  type StartSpectrogramRequestDto,
  type Unsubscribe,
  type UpdateSpectrogramRoiRequestDto,
} from '$lib/bridge';

class SpectrogramStore {
  spectrograms = $state<SpectrogramSummaryDto[]>([]);
  activeDbName = $state<string | null>(null);
  rois = $state<SpectrogramRoiDto[]>([]);
  roiCountsByLogger = $state<Record<string, Record<string, Array<number | null>>>>({});

  /**
   * Non-proxied binary waterfall frames keyed by spectrogram `dbName`.
   */
  frames = $state.raw<ReadonlyMap<string, SpectrogramFrame>>(new Map());
  frameSeq = $state(0);

  private unsubscribeFrames: Unsubscribe | null = null;

  readonly activeSummary = $derived<SpectrogramSummaryDto | null>(
    this.spectrograms.find((s) => s.dbName === this.activeDbName) ?? this.spectrograms[0] ?? null,
  );

  readonly activeFrame = $derived<SpectrogramFrame | null>(
    this.activeSummary ? (this.frames.get(this.activeSummary.dbName) ?? null) : null,
  );

  hydrate(spectrograms: SpectrogramSummaryDto[], rois: SpectrogramRoiDto[]): void {
    this.spectrograms = spectrograms;
    this.rois = rois;
    if (!this.activeDbName || !spectrograms.some((s) => s.dbName === this.activeDbName)) {
      this.activeDbName = spectrograms[0]?.dbName ?? null;
    }
  }

  ingestFrame(frame: SpectrogramFrame): void {
    const next = new Map(this.frames);
    next.set(frame.name, frame);
    this.frames = next;
    this.frameSeq += 1;
  }

  upsertSummaryLocal(summary: SpectrogramSummaryDto): void {
    const idx = this.spectrograms.findIndex((s) => s.dbName === summary.dbName);
    if (idx >= 0) {
      const next = [...this.spectrograms];
      next[idx] = summary;
      this.spectrograms = next;
    } else {
      this.spectrograms = [...this.spectrograms, summary];
      if (!this.activeDbName) {
        this.activeDbName = summary.dbName;
      }
    }
  }

  removeSummaryLocal(dbName: string): void {
    this.spectrograms = this.spectrograms.filter((s) => s.dbName !== dbName);
    if (this.frames.has(dbName)) {
      const next = new Map(this.frames);
      next.delete(dbName);
      this.frames = next;
    }
    if (this.activeDbName === dbName) {
      this.activeDbName = this.spectrograms[0]?.dbName ?? null;
    }
  }

  upsertRoiLocal(roi: SpectrogramRoiDto): void {
    const idx = this.rois.findIndex((r) => r.tag === roi.tag);
    if (idx >= 0) {
      const next = [...this.rois];
      next[idx] = roi;
      this.rois = next;
    } else {
      this.rois = [...this.rois, roi];
    }
  }

  removeRoiLocal(tag: string): void {
    this.rois = this.rois.filter((r) => r.tag !== tag);
  }

  updateRoiCountsLocal(
    loggerName: string,
    counts: Record<string, Array<number | null>>,
  ): void {
    this.roiCountsByLogger = {
      ...this.roiCountsByLogger,
      [loggerName]: counts,
    };
  }

  setActiveDb(dbName: string | null): void {
    this.activeDbName = dbName;
  }

  async subscribeFrames(dbName?: string | null): Promise<Unsubscribe> {
    this.unsubscribeFrames?.();
    const unsub = await coreBridge.subscribeSpectrogramFrames(
      (frame) => this.ingestFrame(frame),
      dbName ?? null,
    );
    this.unsubscribeFrames = unsub;
    return () => {
      unsub();
      if (this.unsubscribeFrames === unsub) {
        this.unsubscribeFrames = null;
      }
    };
  }

  stopFrameSubscription(): void {
    this.unsubscribeFrames?.();
    this.unsubscribeFrames = null;
  }

  async start(request: StartSpectrogramRequestDto): Promise<void> {
    await spectrogramBridge.startSpectrogram(request);
    this.activeDbName = request.dbName;
  }

  async setPaused(name: string, paused: boolean): Promise<void> {
    await spectrogramBridge.setSpectrogramPaused(name, paused);
  }

  async close(name: string): Promise<void> {
    await spectrogramBridge.closeSpectrogram(name);
  }

  async resizeDeque(length: number): Promise<void> {
    await spectrogramBridge.resizeSpectrogramDeque(length);
  }

  async exportToSpectrum(params: {
    dbName: string;
    spectrumName: string;
    remark?: string | null;
    rowStart?: number | null;
    rowEnd?: number | null;
  }): Promise<void> {
    await spectrogramBridge.exportSpectrogramToSpectrum(params);
  }

  async addRoi(xLow: number, xHigh: number, alias?: string | null): Promise<void> {
    await spectrogramBridge.addSpectrogramRoi(xLow, xHigh, alias);
  }

  async updateRoi(request: UpdateSpectrogramRoiRequestDto): Promise<void> {
    await spectrogramBridge.updateSpectrogramRoi(request);
  }

  async removeRoi(tag: string): Promise<void> {
    await spectrogramBridge.removeSpectrogramRoi(tag);
  }

  async clearRois(): Promise<void> {
    await spectrogramBridge.clearSpectrogramRois();
  }
}

export const spectrogramStore = new SpectrogramStore();
