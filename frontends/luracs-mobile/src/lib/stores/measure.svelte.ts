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
