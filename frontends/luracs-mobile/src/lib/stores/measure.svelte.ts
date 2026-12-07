import {
  measure as measureBridge,
  type DetectorRealTimeDto,
  type ExportModeDto,
  type ExportN42ReportRequestDto,
  type ExportResultDto,
  type GroundMeasurementDto,
} from '$lib/bridge';

export type MeasurementPhase = 'foreground' | 'background';
export type MeasurementRunState = 'idle' | 'running' | 'paused';

export interface MeasurementChannelState {
  detectorName: string;
  runState: MeasurementRunState;
  startTimestampMs: number | null;
  stopTimestampsMs: number[];
  measurementTime: number;
  accumulatedCounts: number;
  accumulatedDose: number;
  meanCountRate: number;
  meanDoseRate: number;
  countRateData: number[];
  doseRateData: number[];
  rateAxis: number[];
  lastSampleTs: number | null;
}

function createEmptyChannel(detectorName = ''): MeasurementChannelState {
  return {
    detectorName,
    runState: 'idle',
    startTimestampMs: null,
    stopTimestampsMs: [],
    measurementTime: 0,
    accumulatedCounts: 0,
    accumulatedDose: 0,
    meanCountRate: 0,
    meanDoseRate: 0,
    countRateData: [],
    doseRateData: [],
    rateAxis: [],
    lastSampleTs: null,
  };
}

function toGroundMeasurementDto(ch: MeasurementChannelState): GroundMeasurementDto {
  return {
    detectorName: ch.detectorName,
    startTimestampMs: ch.startTimestampMs,
    measurementTime: ch.measurementTime,
    accumulatedCounts: ch.accumulatedCounts,
    accumulatedDose: ch.accumulatedDose,
    meanCountRate: ch.meanCountRate,
    meanDoseRate: ch.meanDoseRate,
    stopTimestampsMs: [...ch.stopTimestampsMs],
    countRateData: [...ch.countRateData],
    doseRateData: [...ch.doseRateData],
    rateAxis: [...ch.rateAxis],
  };
}

class MeasureStore {
  activePhase = $state<MeasurementPhase>('foreground');
  foreground = $state<MeasurementChannelState>(createEmptyChannel());
  background = $state<MeasurementChannelState>(createEmptyChannel());

  authorName = $state('');
  location = $state('');
  weather = $state('');
  windDirection = $state('');
  windSpeed = $state(0);
  airTemperature = $state(20);
  remark = $state('');
  exporting = $state(false);

  // Persistent preset countdown timer (survives Measure <-> Map tab switches)
  timerHours = $state(0);
  timerMinutes = $state(5);
  timerSeconds = $state(0);
  timerElapsedSec = $state(0);
  timerRunning = $state(false);
  timerStartedAtMs = $state<number | null>(null);
  timerBaseElapsedSec = $state(0);
  private timerInterval: ReturnType<typeof setInterval> | null = null;
  private onTimerCompleteCb: (() => void) | null = null;

  readonly targetDurationSec = $derived(
    this.timerHours * 3600 + this.timerMinutes * 60 + this.timerSeconds,
  );

  applyTimerPreset(seconds: number): void {
    const clamped = Math.max(0, Math.floor(seconds));
    this.timerHours = Math.floor(clamped / 3600);
    this.timerMinutes = Math.floor((clamped % 3600) / 60);
    this.timerSeconds = clamped % 60;
    this.timerElapsedSec = 0;
    this.timerBaseElapsedSec = 0;
    if (this.timerRunning) {
      this.timerStartedAtMs = Date.now();
    }
  }

  startTimer(onComplete: () => void): void {
    if (this.targetDurationSec > 0 && this.timerElapsedSec >= this.targetDurationSec) {
      this.timerElapsedSec = 0;
      this.timerBaseElapsedSec = 0;
    }
    this.onTimerCompleteCb = onComplete;
    this.timerStartedAtMs = Date.now();
    this.timerRunning = true;
    this.clearTimerInterval();
    this.timerInterval = setInterval(() => {
      if (!this.timerRunning || this.timerStartedAtMs === null) {
        this.clearTimerInterval();
        return;
      }
      const next = this.timerBaseElapsedSec + (Date.now() - this.timerStartedAtMs) / 1000;
      this.timerElapsedSec = next;
      if (this.targetDurationSec > 0 && next >= this.targetDurationSec) {
        this.stopTimer(true);
        const cb = this.onTimerCompleteCb;
        this.onTimerCompleteCb = null;
        cb?.();
      }
    }, 250);
  }

  stopTimer(completed = false): void {
    this.clearTimerInterval();
    this.timerRunning = false;
    this.timerStartedAtMs = null;
    if (completed) {
      this.timerElapsedSec = this.targetDurationSec;
      this.timerBaseElapsedSec = this.targetDurationSec;
    } else {
      this.timerBaseElapsedSec = this.timerElapsedSec;
    }
  }

  resetTimer(): void {
    this.clearTimerInterval();
    this.timerRunning = false;
    this.timerStartedAtMs = null;
    this.timerElapsedSec = 0;
    this.timerBaseElapsedSec = 0;
  }

  private clearTimerInterval(): void {
    if (this.timerInterval !== null) {
      clearInterval(this.timerInterval);
      this.timerInterval = null;
    }
  }

  readonly netCountRate = $derived<number | null>(
    this.foreground.measurementTime > 0 && this.background.measurementTime > 0
      ? this.foreground.meanCountRate - this.background.meanCountRate
      : null,
  );

  readonly netDoseRate = $derived<number | null>(
    this.foreground.measurementTime > 0 && this.background.measurementTime > 0
      ? this.foreground.meanDoseRate - this.background.meanDoseRate
      : null,
  );

  private getChannel(phase: MeasurementPhase): MeasurementChannelState {
    return phase === 'foreground' ? this.foreground : this.background;
  }

  start(phase: MeasurementPhase, detectorName: string): void {
    const ch = this.getChannel(phase);
    if (!ch.detectorName || ch.runState === 'idle') {
      ch.detectorName = detectorName;
      ch.startTimestampMs = Date.now();
    }
    ch.lastSampleTs = null;
    ch.runState = 'running';
    this.activePhase = phase;
  }

  pause(phase: MeasurementPhase): void {
    const ch = this.getChannel(phase);
    if (ch.runState === 'running') {
      ch.runState = 'paused';
      ch.stopTimestampsMs = [...ch.stopTimestampsMs, Date.now()];
      ch.lastSampleTs = null;
    }
  }

  reset(phase: MeasurementPhase): void {
    const fresh = createEmptyChannel();
    if (phase === 'foreground') {
      this.foreground = fresh;
    } else {
      this.background = fresh;
    }
  }

  ingestRealTime(detectorName: string, data: DetectorRealTimeDto): void {
    for (const phase of ['foreground', 'background'] as const) {
      const ch = this.getChannel(phase);
      if (ch.runState !== 'running' || ch.detectorName !== detectorName) continue;
      const dt =
        ch.lastSampleTs !== null && data.timestamp > ch.lastSampleTs
          ? Math.min(10, data.timestamp - ch.lastSampleTs)
          : 0.2;
      ch.lastSampleTs = data.timestamp;
      ch.measurementTime = Number((ch.measurementTime + dt).toFixed(2));
      ch.accumulatedCounts += data.cps * dt;
      // data.dr is in uSv/h -> uSv accumulated over dt seconds
      ch.accumulatedDose += (data.dr * dt) / 3600;
      ch.meanCountRate =
        ch.measurementTime > 0 ? ch.accumulatedCounts / ch.measurementTime : data.cps;
      ch.meanDoseRate =
        ch.measurementTime > 0 ? (ch.accumulatedDose * 3600) / ch.measurementTime : data.dr;

      ch.countRateData = [...ch.countRateData.slice(-599), data.cps];
      ch.doseRateData = [...ch.doseRateData.slice(-599), data.dr];
      ch.rateAxis = [...ch.rateAxis.slice(-599), ch.measurementTime];
    }
  }

  async exportReport(options?: {
    spectrumName?: string | null;
    latitude?: number;
    longitude?: number;
    mode?: ExportModeDto;
    fileName?: string | null;
  }): Promise<ExportResultDto> {
    this.exporting = true;
    try {
      const request: ExportN42ReportRequestDto = {
        spectrumName: options?.spectrumName ?? null,
        authorName: this.authorName,
        location: this.location,
        latitude: options?.latitude ?? 0,
        longitude: options?.longitude ?? 0,
        weather: this.weather,
        windDirection: this.windDirection,
        windSpeed: this.windSpeed,
        airTemperature: this.airTemperature,
        remark: this.remark,
        fgMeasurement:
          this.foreground.measurementTime > 0 ? toGroundMeasurementDto(this.foreground) : null,
        bgMeasurement:
          this.background.measurementTime > 0 ? toGroundMeasurementDto(this.background) : null,
        mode: options?.mode ?? 'saf',
        fileName: options?.fileName ?? null,
      };
      return await measureBridge.exportN42Report(request);
    } finally {
      this.exporting = false;
    }
  }
}

export const measureStore = new MeasureStore();
