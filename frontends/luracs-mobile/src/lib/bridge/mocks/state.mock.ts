import {
  decodeSpectrogramFrame,
  decodeSpectrumFrame,
  encodeSpectrogramFrame,
  encodeSpectrumFrame,
} from '../codec';
import type {
  AddRoiRequestDto,
  AndroidGpsFix,
  ApplyEnergyCalibrationRequestDto,
  AutoMatchRoisRequestDto,
  BleDeviceSummary,
  BootstrapSnapshotDto,
  CalcEnergyCalibrationRequestDto,
  ConnectBleRequestDto,
  ConnectNetworkRequestDto,
  ConnectUsbRequestDto,
  CoreEventBatchDto,
  CoreEventDto,
  DeleteLibraryItemRequestDto,
  DetectedPeakDto,
  DetectorSummaryDto,
  DeviceCommandRequestDto,
  DocTopicDto,
  EnergyCalibrationResultDto,
  ExportLibraryItemsRequestDto,
  ExportModeDto,
  ExportN42ReportRequestDto,
  ExportResultDto,
  FitGroupCurveDto,
  GpsFixDto,
  GpsStatusDto,
  ImportedSafFile,
  LibraryInventoryDto,
  LocalPmtilesFile,
  MapTrackDto,
  NuclideDetailDto,
  NuclidesAndChainsDto,
  PeakFeaturesDto,
  PeakSearchDiagnosticsDto,
  PeakSearchRequestDto,
  PmtilesHeaderInfoDto,
  RoiDto,
  RoiMatchResultDto,
  RoiSettingsPatchDto,
  SaveLibraryInstrumentRequestDto,
  SettingsDto,
  SettingsPatchEntryDto,
  SpectraSnapshotDto,
  SpectrogramFrame,
  SpectrogramRoiDto,
  SpectrogramSummaryDto,
  SpectrumExportFormatDto,
  SpectrumFrame,
  SpectrumMetadataDto,
  StartSpectrogramRequestDto,
  ThemeSummaryDto,
  ThemeTokensDto,
  TrackPointDto,
  UpdateLibraryRoisRequestDto,
  UpdateLibrarySpectrumRequestDto,
  UpdateSpectrogramRoiRequestDto,
  UsbDeviceSummary,
} from '../types';
import {
  MOCK_BIBLIOGRAPHY_MARKDOWN,
  MOCK_BLE_DEVICES,
  MOCK_DECAY_CHAINS,
  MOCK_DOCS_MARKDOWN,
  MOCK_DOC_TOPICS,
  MOCK_NUCLIDES,
  MOCK_PMTILES_FILES,
  MOCK_THEMES,
  MOCK_USB_DEVICES,
  createDefaultMockSettings,
  createMockLibraryInventory,
  createMockTrackPoints,
} from './fixtures.mock';

const CHANNELS = 1024;
const DEFAULT_CAL_COEFFS: [number, number] = [2.95, 4.0]; // E = 2.95 * ch + 4.0 (keV)
const STREAM_INTERVAL_MS = 200; // 5 Hz live browser mock

interface MockSpectrumInternal {
  meta: SpectrumMetadataDto;
  fgY: Float32Array;
  bgY: Float32Array | null;
  xKev: Float32Array;
  xAxisHash: number;
}

interface MockSpectrogramInternal {
  summary: SpectrogramSummaryDto;
  timestamps: number[];
  xKev: Float32Array;
  rows: Float32Array[];
  maxRows: number;
  accumSec: number;
}

function hashXAxis(xKev: Float32Array, calibrated: boolean): number {
  let h = 0x811c9dc5;
  const mix = (n: number) => {
    h ^= n & 0xff;
    h = Math.imul(h, 0x01000193) >>> 0;
  };
  mix(calibrated ? 1 : 0);
  mix(xKev.length & 0xff);
  mix((xKev.length >>> 8) & 0xff);
  const sampleStep = Math.max(1, Math.floor(xKev.length / 32));
  for (let i = 0; i < xKev.length; i += sampleStep) {
    const v = Math.round(xKev[i] * 100);
    mix(v);
    mix(v >>> 8);
  }
  return h >>> 0;
}

function polyEval(coeffsDesc: number[], x: number): number {
  let acc = 0;
  for (const c of coeffsDesc) {
    acc = acc * x + c;
  }
  return acc;
}

function buildXAxis(channels: number, coeffsDesc: number[] | null): Float32Array {
  const x = new Float32Array(channels);
  for (let i = 0; i < channels; i++) {
    x[i] = coeffsDesc && coeffsDesc.length > 0 ? polyEval(coeffsDesc, i) : i;
  }
  return x;
}

function buildSyntheticSpectrum(
  xKev: Float32Array,
  scale: number,
  seed: number,
): Float32Array {
  const n = xKev.length;
  const y = new Float32Array(n);
  let s = seed >>> 0;
  const rand = () => {
    s = (Math.imul(s, 1664525) + 1013904223) >>> 0;
    return s / 4294967296;
  };

  for (let i = 0; i < n; i++) {
    const e = xKev[i];
    // Compton continuum + low-energy roll-off
    const continuum = 95 * Math.exp(-e / 520) + 14 * Math.exp(-e / 1600) + 2.2;
    // Cs-137 (661.7 keV)
    const cs137 = 520 * Math.exp(-0.5 * Math.pow((e - 661.7) / 16.5, 2));
    // Co-60 (1173.2 & 1332.5 keV)
    const co60a = 290 * Math.exp(-0.5 * Math.pow((e - 1173.2) / 21.0, 2));
    const co60b = 265 * Math.exp(-0.5 * Math.pow((e - 1332.5) / 22.5, 2));
    // K-40 (1460.8 keV)
    const k40 = 140 * Math.exp(-0.5 * Math.pow((e - 1460.8) / 24.0, 2));
    // Backscatter (~185 keV)
    const backscatter = 70 * Math.exp(-0.5 * Math.pow((e - 185) / 25, 2));

    const mean = Math.max(0.1, (continuum + cs137 + co60a + co60b + k40 + backscatter) * scale);
    const noise = (rand() - 0.5) * 2 * Math.sqrt(mean);
    y[i] = Math.max(0, Math.round(mean + noise));
  }
  return y;
}

function buildBackgroundSpectrum(xKev: Float32Array): Float32Array {
  const y = new Float32Array(xKev.length);
  for (let i = 0; i < xKev.length; i++) {
    const e = xKev[i];
    const continuum = 38 * Math.exp(-e / 540) + 6 * Math.exp(-e / 1700) + 1.0;
    const k40 = 42 * Math.exp(-0.5 * Math.pow((e - 1460.8) / 24.0, 2));
    y[i] = Math.max(0, Math.round(continuum + k40));
  }
  return y;
}

function sumArray(arr: Float32Array): number {
  let total = 0;
  for (let i = 0; i < arr.length; i++) {
    total += arr[i];
  }
  return Math.round(total);
}

function cloneDto<T>(value: T): T {
  return structuredClone(value);
}

class MobileMockEngine {
  private tickSeq = 1;
  private acquiring = true;
  private themeName = 'luracs_dark';
  private settings: SettingsDto = createDefaultMockSettings();
  private detectors: DetectorSummaryDto[] = [];
  private spectra = new Map<string, MockSpectrumInternal>();
  private rois: RoiDto[] = [];
  private selectedRoi: string | null = 'roi-cs137';
  private isCps = false;
  private isBkgSub = false;
  private tabbedSpectrumView = false;
  private nuclides: NuclideDetailDto[] = cloneDto(MOCK_NUCLIDES);
  private spectrograms = new Map<string, MockSpectrogramInternal>();
  private spectrogramRois: SpectrogramRoiDto[] = [];
  private library: LibraryInventoryDto = createMockLibraryInventory();
  private pmtiles: LocalPmtilesFile[] = cloneDto(MOCK_PMTILES_FILES);
  private gpsConnected = true;
  private androidGpsActive = true;
  private gpsFix: GpsFixDto;
  private trackPoints: TrackPointDto[] = createMockTrackPoints();
  private logs: string[] = [];
  private nextRoiId = 10;
  private nextSpecRoiId = 10;

  private coreSubscribers = new Set<(batch: CoreEventBatchDto) => void>();
  private spectrumFrameSubscribers = new Map<
    (frame: SpectrumFrame) => void,
    Map<string, number>
  >();
  private spectrogramFrameSubscribers = new Map<
    (frame: SpectrogramFrame) => void,
    string | null
  >();
  private timer: ReturnType<typeof setInterval> | null = null;

  constructor() {
    const nowSec = Date.now() / 1000;
    this.gpsFix = {
      latitude: 55.6761,
      longitude: 12.5683,
      altitude: 14.2,
      speed: 1.15,
      course: 42.0,
      fixType: 3,
      valid: true,
      updateRate: 1.0,
      source: 'Android LocationManager (Mock)',
      timestamp: Date.now(),
    };

    // 1. Two realistic detectors: RadiaCode-103 (BLE) + digiBASE-RH (USB with HvAndAmp)
    this.detectors = [
      {
        name: 'RadiaCode-103',
        model: 'RadiaCode-103',
        channels: CHANNELS,
        connectionType: 'Bluetooth',
        state: 'Acquiring',
        acquiring: true,
        capabilities: {
          supportsCalibration: true,
          supportsHvAndAmp: false,
        },
        status: {
          battery: 82,
          temperature: 26.4,
          charging: false,
          totalDose: 0.412,
          totalUptime: 14_280,
          voltage: null,
          desiredVoltage: null,
          lowerLevelDiscriminator: null,
          upperLevelDiscriminator: null,
          fineGain: null,
          timestamp: nowSec,
        },
        realTime: {
          cps: 24.5,
          dr: 0.118,
          deadTime: 0.4,
          cpsError: 1.1,
          drError: 0.008,
          timestamp: nowSec,
        },
        cpsHistory: Array.from({ length: 30 }, (_, i) => Number((23.2 + Math.sin(i * 0.4) * 2.1).toFixed(2))),
        drHistory: Array.from({ length: 30 }, (_, i) => Number((0.114 + Math.cos(i * 0.35) * 0.011).toFixed(4))),
      },
      {
        name: 'digiBASE-RH',
        model: 'ORTEC digiBASE-RH',
        channels: CHANNELS,
        connectionType: 'USB',
        state: 'Acquiring',
        acquiring: true,
        capabilities: {
          supportsCalibration: true,
          supportsHvAndAmp: true,
        },
        status: {
          battery: null,
          temperature: 29.1,
          charging: false,
          totalDose: 0.892,
          totalUptime: 3_620,
          voltage: 850.0,
          desiredVoltage: 850.0,
          lowerLevelDiscriminator: 15,
          upperLevelDiscriminator: 1020,
          fineGain: 1.05,
          timestamp: nowSec,
        },
        realTime: {
          cps: 68.2,
          dr: 0.245,
          deadTime: 1.2,
          cpsError: 2.3,
          drError: 0.014,
          timestamp: nowSec,
        },
        cpsHistory: Array.from({ length: 30 }, (_, i) => Number((66.5 + Math.cos(i * 0.3) * 4.4).toFixed(2))),
        drHistory: Array.from({ length: 30 }, (_, i) => Number((0.241 + Math.sin(i * 0.3) * 0.019).toFixed(4))),
      },
    ];

    // 2. Synthetic 1024-ch spectra for both detectors
    this.initSpectrum('RadiaCode-103', 'Bluetooth', 'RadiaCode-103', 'RC103-4821', 1.0, '#38bdf8', '#64748b', true, 1337);
    this.initSpectrum('digiBASE-RH', 'USB', 'ORTEC digiBASE-RH', 'DBRH-0192', 1.65, '#f59e0b', '#94a3b8', false, 4242);

    // 3. Pre-fitted ROIs (Cs-137 + Co-60 doublet) with FitGroupCurveDto
    this.rois = [
      this.buildFittedRoi('roi-cs137', 'Cs-137 (662)', 'RadiaCode-103', 615, 710, '#f59e0b', {
        parentNuclide: 'Cs-137',
        energyKev: 661.66,
        intensityPercent: 85.1,
        emissionType: 'gamma',
        origin: 'Ba-137m',
      }),
      this.buildFittedRoi('roi-co60-1', 'Co-60 (1173)', 'RadiaCode-103', 1115, 1230, '#34d399', {
        parentNuclide: 'Co-60',
        energyKev: 1173.23,
        intensityPercent: 99.85,
        emissionType: 'gamma',
        origin: 'Ni-60',
      }),
      this.buildFittedRoi('roi-co60-2', 'Co-60 (1332)', 'RadiaCode-103', 1275, 1390, '#c084fc', {
        parentNuclide: 'Co-60',
        energyKev: 1332.49,
        intensityPercent: 99.98,
        emissionType: 'gamma',
        origin: 'Ni-60',
      }),
    ];
    this.syncRoisAndFitCurvesToSpectra();

    // 4. Simulated spectrogram + ROIs
    this.initSpectrogram('field_survey_01', 'RadiaCode-103', 1.0, 4, 32);
    this.spectrogramRois = [
      {
        tag: 'sroi-cs137',
        alias: 'Cs-137',
        xLow: 615,
        xHigh: 710,
        movable: true,
        emission: {
          parentNuclide: 'Cs-137',
          energyKev: 661.66,
          intensityPercent: 85.1,
          emissionType: 'gamma',
          origin: 'Ba-137m',
        },
      },
      {
        tag: 'sroi-k40',
        alias: 'K-40',
        xLow: 1395,
        xHigh: 1525,
        movable: true,
        emission: {
          parentNuclide: 'K-40',
          energyKev: 1460.82,
          intensityPercent: 10.66,
          emissionType: 'gamma',
          origin: 'Ar-40',
        },
      },
    ];

    this.logs = [
      `[INFO] LuRaCs Mobile browser mock runtime initialized (v0.1.0)`,
      `[INFO] Attached mock detector RadiaCode-103 (BLE, 1024 ch)`,
      `[INFO] Attached mock detector digiBASE-RH (USB, HV=850V, FineGain=1.05, LLD=15, ULD=1020)`,
      `[INFO] Loaded 8 nuclides and 3 decay chains`,
      `[INFO] Active spectrogram 'field_survey_01' streaming (32 rows x 256 ch)`,
    ];
  }

  private initSpectrum(
    name: string,
    connection: string,
    model: string,
    id: string,
    scale: number,
    fgColor: string,
    bgColor: string,
    withBg: boolean,
    seed: number,
  ): void {
    const coeffs = [...DEFAULT_CAL_COEFFS];
    const xKev = buildXAxis(CHANNELS, coeffs);
    const fgY = buildSyntheticSpectrum(xKev, scale, seed);
    const bgY = withBg ? buildBackgroundSpectrum(xKev) : null;
    const xAxisHash = hashXAxis(xKev, true);

    const meta: SpectrumMetadataDto = {
      name,
      channels: CHANNELS,
      remark: `${model} live acquisition`,
      connection,
      instrumentName: name,
      instrumentModel: model,
      instrumentId: id,
      hasForeground: true,
      hasBackground: withBg,
      liveTime: 120.0,
      realTime: 121.4,
      totalCounts: sumArray(fgY),
      bgLiveTime: withBg ? 300.0 : 0,
      bgTotalCounts: bgY ? sumArray(bgY) : 0,
      calibrated: true,
      calibrationCoefficients: coeffs,
      showInPlot: true,
      colorForeground: fgColor,
      colorBackground: bgColor,
      xMin: xKev[0],
      xMax: xKev[CHANNELS - 1],
      rois: [],
      fitCurves: [],
    };

    this.spectra.set(name, { meta, fgY, bgY, xKev, xAxisHash });
  }

  private buildFittedRoi(
    tag: string,
    alias: string,
    spectrumName: string,
    xLow: number,
    xHigh: number,
    color: string,
    emission: RoiDto['emission'] = null,
  ): RoiDto {
    const spec = this.spectra.get(spectrumName) ?? Array.from(this.spectra.values())[0];
    let gross = 0;
    let peakVal = 0;
    let peakX = (xLow + xHigh) / 2;
    let leftVal = 0;
    let rightVal = 0;
    let binCount = 0;

    if (spec) {
      for (let i = 0; i < spec.xKev.length; i++) {
        const x = spec.xKev[i];
        if (x >= xLow && x <= xHigh) {
          const y = spec.fgY[i];
          if (binCount === 0) leftVal = y;
          rightVal = y;
          gross += y;
          if (y > peakVal) {
            peakVal = y;
            peakX = x;
          }
          binCount++;
        }
      }
    }

    const avgEdge = (leftVal + rightVal) / 2;
    const bkgCounts = Math.max(0, avgEdge * Math.max(1, binCount));
    const netCounts = Math.max(0, gross - bkgCounts);
    const amp = Math.max(1, peakVal - avgEdge);
    const sigma = Math.max(4, (xHigh - xLow) / 5.5);
    const fwhm = sigma * 2.35482;

    return {
      tag,
      alias,
      spectrum: spec?.meta.name ?? spectrumName,
      ownerSpectrum: null,
      xLow,
      xHigh,
      regionLow: xLow - 12,
      regionHigh: xHigh + 12,
      fitType: 'Gaussian',
      bkgType: 'Linear',
      bkgEstChannels: 5,
      roiCounts: Math.round(gross),
      liveTime: spec?.meta.liveTime ?? 120,
      merge: true,
      movable: true,
      weighting: 'PoissonSigma',
      selected: this.selectedRoi === tag,
      groupSize: 1,
      color,
      emission,
      fit: {
        lower: xLow,
        upper: xHigh,
        regionLower: xLow - 12,
        regionUpper: xHigh + 12,
        amplitude: Number(amp.toFixed(2)),
        amplitudeErr: Number(Math.sqrt(amp).toFixed(2)),
        mu: Number(peakX.toFixed(2)),
        muErr: 0.35,
        sigma: Number(sigma.toFixed(2)),
        sigmaErr: 0.28,
        fwhm: Number(fwhm.toFixed(2)),
        fwhmErr: 0.66,
        grossCounts: Math.round(gross),
        grossCountsErr: Number(Math.sqrt(Math.max(1, gross)).toFixed(1)),
        bkgCounts: Math.round(bkgCounts),
        bkgCountsErr: Number(Math.sqrt(Math.max(1, bkgCounts)).toFixed(1)),
        netCounts: Math.round(netCounts),
        netCountsErr: Number(Math.sqrt(Math.max(1, gross + bkgCounts)).toFixed(1)),
        peakArea: Number((amp * sigma * Math.sqrt(2 * Math.PI)).toFixed(1)),
        peakAreaErr: Number(Math.sqrt(Math.max(1, netCounts)).toFixed(1)),
      },
    };
  }

  private evaluateCurvesForSpectrum(spec: MockSpectrumInternal): FitGroupCurveDto[] {
    const scale = this.isCps ? 1 / Math.max(1e-6, spec.meta.liveTime) : 1;
    const curves: FitGroupCurveDto[] = [];
    for (const roi of this.rois) {
      if (roi.ownerSpectrum && roi.ownerSpectrum !== spec.meta.name) continue;
      if (!roi.fit || roi.fit.mu === null || roi.fit.sigma === null || roi.fit.amplitude === null) {
        continue;
      }
      const x: number[] = [];
      const gaussianY: number[] = [];
      const backgroundY: number[] = [];
      const lo = roi.xLow;
      const hi = roi.xHigh;
      const mu = roi.fit.mu;
      const sigma = Math.max(1, roi.fit.sigma);
      const amp = roi.fit.amplitude;
      const bkgLevel = (roi.fit.bkgCounts ?? 0) / Math.max(1, (hi - lo) / 2.95);

      for (let i = 0; i < spec.xKev.length; i++) {
        const xv = spec.xKev[i];
        if (xv >= lo && xv <= hi) {
          const lin = Math.max(0, bkgLevel * (1 - 0.1 * ((xv - lo) / Math.max(1, hi - lo))));
          const g = amp * Math.exp(-0.5 * Math.pow((xv - mu) / sigma, 2));
          x.push(Number(xv.toFixed(2)));
          backgroundY.push(Number((lin * scale).toFixed(3)));
          gaussianY.push(Number(((g + lin) * scale).toFixed(3)));
        }
      }
      if (x.length > 0) {
        curves.push({
          spectrum: spec.meta.name,
          xMin: lo,
          xMax: hi,
          x,
          gaussianY,
          backgroundY: roi.bkgType === 'None' ? null : backgroundY,
        });
      }
    }
    return curves;
  }

  private syncRoisAndFitCurvesToSpectra(): void {
    for (const spec of this.spectra.values()) {
      spec.meta.rois = this.rois
        .filter((r) => !r.ownerSpectrum || r.ownerSpectrum === spec.meta.name)
        .map((r) => ({ ...r, spectrum: spec.meta.name, selected: r.tag === this.selectedRoi }));
      spec.meta.fitCurves = this.evaluateCurvesForSpectrum(spec);
    }
  }

  private initSpectrogram(
    dbName: string,
    instrument: string,
    saveInterval: number,
    concat: number,
    initialRows: number,
  ): void {
    const ch = Math.floor(CHANNELS / concat);
    const xKev = new Float32Array(ch);
    for (let i = 0; i < ch; i++) {
      xKev[i] = polyEval(DEFAULT_CAL_COEFFS, i * concat);
    }
    const nowSec = Date.now() / 1000;
    const timestamps: number[] = [];
    const rows: Float32Array[] = [];
    for (let r = 0; r < initialRows; r++) {
      const ts = nowSec - (initialRows - r) * saveInterval;
      timestamps.push(ts);
      rows.push(this.generateSpectrogramRow(xKev, r));
    }

    this.spectrograms.set(dbName, {
      summary: {
        dbName,
        instrument,
        status: 'Running',
        paused: false,
        nRows: initialRows,
        channels: ch,
        concat,
        saveInterval,
        startDate: timestamps[0] ?? nowSec,
        duration: initialRows * saveInterval,
        totalDoseSv: 4.2e-7,
        calibrationCoefficients: [...DEFAULT_CAL_COEFFS],
      },
      timestamps,
      xKev,
      rows,
      maxRows: 180,
      accumSec: 0,
    });
  }

  private generateSpectrogramRow(xKev: Float32Array, rowIdx: number): Float32Array {
    const row = new Float32Array(xKev.length);
    const wave = 1 + 0.65 * Math.sin(rowIdx * 0.22);
    for (let i = 0; i < xKev.length; i++) {
      const e = xKev[i];
      const bkg = 1.8 * Math.exp(-e / 600) + 0.15;
      const cs = 14 * wave * Math.exp(-0.5 * Math.pow((e - 661.7) / 22, 2));
      const k40 = 4.5 * Math.exp(-0.5 * Math.pow((e - 1460.8) / 28, 2));
      row[i] = Math.max(0, bkg + cs + k40 + (Math.random() - 0.5) * 0.6);
    }
    return row;
  }

  private ensureTimer(): void {
    if (this.timer) return;
    this.timer = setInterval(() => this.onTick(), STREAM_INTERVAL_MS);
  }

  private maybeStopTimer(): void {
    if (
      this.timer &&
      this.coreSubscribers.size === 0 &&
      this.spectrumFrameSubscribers.size === 0 &&
      this.spectrogramFrameSubscribers.size === 0
    ) {
      clearInterval(this.timer);
      this.timer = null;
    }
  }

  private emitEvents(events: CoreEventDto[]): void {
    if (events.length === 0 || this.coreSubscribers.size === 0) return;
    const batch: CoreEventBatchDto = {
      tickSeq: this.tickSeq++,
      timestampMs: Date.now(),
      events,
    };
    for (const cb of this.coreSubscribers) {
      cb(batch);
    }
  }

  private pushSpectrumFrame(spec: MockSpectrumInternal): void {
    if (this.spectrumFrameSubscribers.size === 0) return;
    for (const [cb, seenHashes] of this.spectrumFrameSubscribers.entries()) {
      const includeX = seenHashes.get(spec.meta.name) !== spec.xAxisHash;
      const encoded = encodeSpectrumFrame({
        name: spec.meta.name,
        channels: spec.meta.channels,
        calibrated: spec.meta.calibrated,
        liveTime: spec.meta.liveTime,
        realTime: spec.meta.realTime,
        totalCounts: spec.meta.totalCounts,
        bgLiveTime: spec.meta.bgLiveTime,
        bgCounts: spec.meta.bgTotalCounts,
        xAxisHash: spec.xAxisHash,
        fgY: spec.fgY,
        bgY: spec.bgY,
        xKev: includeX ? spec.xKev : null,
      });
      seenHashes.set(spec.meta.name, spec.xAxisHash);
      cb(decodeSpectrumFrame(encoded));
    }
  }

  private pushSpectrogramFrame(sg: MockSpectrogramInternal): void {
    if (this.spectrogramFrameSubscribers.size === 0) return;
    const nRows = sg.rows.length;
    const channels = sg.xKev.length;
    const timestamps = new Float64Array(sg.timestamps);
    const waterfall = new Float32Array(nRows * channels);
    for (let r = 0; r < nRows; r++) {
      waterfall.set(sg.rows[r], r * channels);
    }
    const encoded = encodeSpectrogramFrame({
      name: sg.summary.dbName,
      isPaused: sg.summary.paused,
      nRows,
      channels,
      saveInterval: sg.summary.saveInterval,
      totalDoseSv: sg.summary.totalDoseSv,
      timestamps,
      xKev: sg.xKev,
      waterfall,
    });
    const decoded = decodeSpectrogramFrame(encoded);
    for (const [cb, filterDb] of this.spectrogramFrameSubscribers.entries()) {
      if (!filterDb || filterDb === sg.summary.dbName) {
        cb(decoded);
      }
    }
  }

  private onTick(): void {
    const dt = STREAM_INTERVAL_MS / 1000;
    const nowSec = Date.now() / 1000;
    const events: CoreEventDto[] = [];

    if (this.acquiring) {
      for (const det of this.detectors) {
        if (!det.acquiring) continue;
        const spec = this.spectra.get(det.name);
        if (spec) {
          // Increment synthetic counts at 5 Hz
          const rateFactor = det.name.includes('digiBASE') ? 0.035 : 0.018;
          let added = 0;
          for (let i = 0; i < spec.fgY.length; i++) {
            const e = spec.xKev[i];
            const lambda =
              (2.0 * Math.exp(-e / 550) +
                28 * Math.exp(-0.5 * Math.pow((e - 661.7) / 16.5, 2)) +
                16 * Math.exp(-0.5 * Math.pow((e - 1173.2) / 21, 2)) +
                15 * Math.exp(-0.5 * Math.pow((e - 1332.5) / 22.5, 2)) +
                8 * Math.exp(-0.5 * Math.pow((e - 1460.8) / 24, 2))) *
              rateFactor;
            if (Math.random() < lambda) {
              const inc = 1 + Math.floor(lambda);
              spec.fgY[i] += inc;
              added += inc;
            }
          }
          spec.meta.liveTime = Number((spec.meta.liveTime + dt).toFixed(2));
          spec.meta.realTime = Number((spec.meta.realTime + dt * 1.01).toFixed(2));
          spec.meta.totalCounts += added;
          this.pushSpectrumFrame(spec);
        }

        const baseCps = det.name.includes('digiBASE') ? 68 : 24.5;
        const cps = Number((baseCps + (Math.random() - 0.5) * 4.2).toFixed(2));
        const dr = Number(((cps / baseCps) * (det.name.includes('digiBASE') ? 0.245 : 0.118)).toFixed(4));
        det.realTime = {
          cps,
          dr,
          deadTime: det.realTime?.deadTime ?? 0.5,
          cpsError: Number(Math.sqrt(cps).toFixed(2)),
          drError: Number((dr * 0.06).toFixed(4)),
          timestamp: nowSec,
        };
        det.cpsHistory = [...det.cpsHistory.slice(-59), cps];
        det.drHistory = [...det.drHistory.slice(-59), dr];
        events.push({ type: 'realTimeUpdated', name: det.name, data: det.realTime });
      }

      // Advance active spectrograms
      for (const sg of this.spectrograms.values()) {
        if (sg.summary.paused) continue;
        sg.accumSec += dt;
        if (sg.accumSec >= sg.summary.saveInterval) {
          sg.accumSec = 0;
          sg.timestamps.push(nowSec);
          sg.rows.push(this.generateSpectrogramRow(sg.xKev, sg.timestamps.length));
          if (sg.rows.length > sg.maxRows) {
            sg.rows.shift();
            sg.timestamps.shift();
          }
          sg.summary.nRows = sg.rows.length;
          sg.summary.duration = Number((sg.summary.duration + sg.summary.saveInterval).toFixed(1));
          sg.summary.totalDoseSv += 3.5e-11;
          events.push({ type: 'spectrogramUpdated', summary: cloneDto(sg.summary) });
          this.pushSpectrogramFrame(sg);
        }
      }
    }

    // Gentle GPS drift when connected
    if (this.gpsConnected && this.tickSeq % 5 === 0) {
      const lat = (this.gpsFix.latitude ?? 55.6761) + (Math.random() - 0.48) * 0.00004;
      const lon = (this.gpsFix.longitude ?? 12.5683) + (Math.random() - 0.48) * 0.00005;
      this.gpsFix = {
        ...this.gpsFix,
        latitude: Number(lat.toFixed(6)),
        longitude: Number(lon.toFixed(6)),
        timestamp: Date.now(),
      };
      events.push({ type: 'gpsUpdated', fix: cloneDto(this.gpsFix) });
    }

    this.emitEvents(events);
  }

  // =========================================================================
  // Tier 1 & 2: Bootstrap & Subscriptions
  // =========================================================================

  getBootstrapSnapshot(): BootstrapSnapshotDto {
    const theme = MOCK_THEMES.find((t) => t.name === this.themeName) ?? MOCK_THEMES[0];
    return cloneDto({
      version: '0.1.0-mock',
      platform: 'browser',
      detectors: this.detectors,
      acquiring: this.acquiring,
      gps: this.getGpsStatus(),
      spectraSnapshot: this.getSpectraSnapshot(),
      spectrograms: Array.from(this.spectrograms.values()).map((s) => s.summary),
      spectrogramRois: this.spectrogramRois,
      theme,
      settings: this.settings,
    });
  }

  subscribeCoreEvents(onBatch: (batch: CoreEventBatchDto) => void): () => void {
    this.coreSubscribers.add(onBatch);
    this.ensureTimer();
    return () => {
      this.coreSubscribers.delete(onBatch);
      this.maybeStopTimer();
    };
  }

  subscribeSpectrumFrames(onFrame: (frame: SpectrumFrame) => void): () => void {
    this.spectrumFrameSubscribers.set(onFrame, new Map());
    this.ensureTimer();
    // Deliver immediate initial frames for every active spectrum
    for (const spec of this.spectra.values()) {
      this.pushSpectrumFrame(spec);
    }
    return () => {
      this.spectrumFrameSubscribers.delete(onFrame);
      this.maybeStopTimer();
    };
  }

  subscribeSpectrogramFrames(
    onFrame: (frame: SpectrogramFrame) => void,
    dbName?: string | null,
  ): () => void {
    this.spectrogramFrameSubscribers.set(onFrame, dbName ?? null);
    this.ensureTimer();
    for (const sg of this.spectrograms.values()) {
      if (!dbName || sg.summary.dbName === dbName) {
        this.pushSpectrogramFrame(sg);
      }
    }
    return () => {
      this.spectrogramFrameSubscribers.delete(onFrame);
      this.maybeStopTimer();
    };
  }

  // =========================================================================
  // Devices & GPS
  // =========================================================================

  listUsbDevices(): UsbDeviceSummary[] {
    return cloneDto(MOCK_USB_DEVICES);
  }

  scanBleDevices(): BleDeviceSummary[] {
    return cloneDto(MOCK_BLE_DEVICES);
  }

  connectBleDevice(request: ConnectBleRequestDto): void {
    const name = request.name?.trim() || request.address;
    if (!this.detectors.some((d) => d.name === name)) {
      this.detectors.push({
        name,
        model: name.includes('RaySID') ? 'RaySID' : 'RadiaCode-103',
        channels: CHANNELS,
        connectionType: 'Bluetooth',
        state: 'Connected',
        acquiring: this.acquiring,
        capabilities: { supportsCalibration: true, supportsHvAndAmp: false },
        status: {
          battery: 91,
          temperature: 25.0,
          charging: false,
          totalDose: 0.05,
          totalUptime: 600,
          voltage: null,
          desiredVoltage: null,
          lowerLevelDiscriminator: null,
          upperLevelDiscriminator: null,
          fineGain: null,
          timestamp: Date.now() / 1000,
        },
        realTime: { cps: 19.4, dr: 0.095, deadTime: 0.2, cpsError: 1.0, drError: 0.007, timestamp: Date.now() / 1000 },
        cpsHistory: [19.4],
        drHistory: [0.095],
      });
      this.initSpectrum(name, 'Bluetooth', 'RadiaCode-103', request.address, 0.9, '#34d399', '#64748b', false, Date.now());
      this.emitEvents([
        { type: 'deviceConnected', name },
        { type: 'spectrumCreated', name },
      ]);
      const spec = this.spectra.get(name);
      if (spec) this.pushSpectrumFrame(spec);
    }
  }

  connectUsbDevice(request: ConnectUsbRequestDto): void {
    const name = request.productName?.trim() || `USB-${request.vendorId.toString(16)}`;
    if (!this.detectors.some((d) => d.name === name)) {
      const isDigiBase = name.toLowerCase().includes('digibase') || request.vendorId === 0x0a2d;
      this.detectors.push({
        name,
        model: name,
        channels: CHANNELS,
        connectionType: 'USB',
        state: 'Connected',
        acquiring: this.acquiring,
        capabilities: { supportsCalibration: true, supportsHvAndAmp: isDigiBase },
        status: {
          battery: null,
          temperature: 28.0,
          charging: false,
          totalDose: 0.12,
          totalUptime: 120,
          voltage: isDigiBase ? 850 : null,
          desiredVoltage: isDigiBase ? 850 : null,
          lowerLevelDiscriminator: isDigiBase ? 15 : null,
          upperLevelDiscriminator: isDigiBase ? 1020 : null,
          fineGain: isDigiBase ? 1.05 : null,
          timestamp: Date.now() / 1000,
        },
        realTime: { cps: 55.0, dr: 0.21, deadTime: 0.9, cpsError: 2.0, drError: 0.012, timestamp: Date.now() / 1000 },
        cpsHistory: [55.0],
        drHistory: [0.21],
      });
      this.initSpectrum(name, 'USB', name, request.serial ?? 'USB-01', 1.4, '#c084fc', '#64748b', false, Date.now());
      this.emitEvents([
        { type: 'deviceConnected', name },
        { type: 'spectrumCreated', name },
      ]);
    }
  }

  connectNetworkDevice(request: ConnectNetworkRequestDto): void {
    const name = `${request.kind ?? 'DetectiveX'} (${request.address})`;
    if (!this.detectors.some((d) => d.name === name)) {
      this.detectors.push({
        name,
        model: request.kind ?? 'Detective-X',
        channels: CHANNELS,
        connectionType: 'Network',
        state: 'Connected',
        acquiring: this.acquiring,
        capabilities: { supportsCalibration: true, supportsHvAndAmp: false },
        status: null,
        realTime: { cps: 42.1, dr: 0.16, deadTime: 0.7, cpsError: 1.5, drError: 0.01, timestamp: Date.now() / 1000 },
        cpsHistory: [42.1],
        drHistory: [0.16],
      });
      this.initSpectrum(name, 'Network', request.kind ?? 'Detective-X', request.address, 1.2, '#fb7185', '#64748b', false, Date.now());
      this.emitEvents([
        { type: 'deviceConnected', name },
        { type: 'spectrumCreated', name },
      ]);
    }
  }

  connectMockDevice(): void {
    const idx = this.detectors.length + 1;
    const name = `MockDetector-${idx}`;
    this.detectors.push({
      name,
      model: 'Simulated NaI(Tl)',
      channels: CHANNELS,
      connectionType: 'Mock',
      state: 'Connected',
      acquiring: this.acquiring,
      capabilities: { supportsCalibration: true, supportsHvAndAmp: true },
      status: {
        battery: 100,
        temperature: 23.0,
        charging: true,
        totalDose: 0,
        totalUptime: 0,
        voltage: 800,
        desiredVoltage: 800,
        lowerLevelDiscriminator: 10,
        upperLevelDiscriminator: 1020,
        fineGain: 1.0,
        timestamp: Date.now() / 1000,
      },
      realTime: { cps: 31.0, dr: 0.14, deadTime: 0.3, cpsError: 1.2, drError: 0.008, timestamp: Date.now() / 1000 },
      cpsHistory: [31.0],
      drHistory: [0.14],
    });
    this.initSpectrum(name, 'Mock', 'Simulated NaI(Tl)', `MOCK-${idx}`, 1.1, '#2dd4bf', '#64748b', false, Date.now());
    this.emitEvents([
      { type: 'deviceConnected', name },
      { type: 'spectrumCreated', name },
    ]);
  }

  disconnectDevice(name: string, removeSpectrum = false): void {
    this.detectors = this.detectors.filter((d) => d.name !== name);
    const events: CoreEventDto[] = [{ type: 'deviceRemoved', name }];
    if (removeSpectrum && this.spectra.delete(name)) {
      events.push({ type: 'spectrumRemoved', name });
    }
    this.emitEvents(events);
  }

  disconnectAllDevices(): void {
    const names = this.detectors.map((d) => d.name);
    this.detectors = [];
    this.acquiring = false;
    this.emitEvents([
      ...names.map((name): CoreEventDto => ({ type: 'deviceRemoved', name })),
      { type: 'acquisitionStateChanged', acquiring: false },
    ]);
  }

  startAcquisitionAll(): void {
    this.acquiring = true;
    const events: CoreEventDto[] = [{ type: 'acquisitionStateChanged', acquiring: true }];
    for (const d of this.detectors) {
      d.acquiring = true;
      d.state = 'Acquiring';
      events.push({ type: 'deviceStateUpdated', name: d.name, state: 'Acquiring' });
    }
    this.emitEvents(events);
  }

  stopAcquisitionAll(): void {
    this.acquiring = false;
    const events: CoreEventDto[] = [{ type: 'acquisitionStateChanged', acquiring: false }];
    for (const d of this.detectors) {
      d.acquiring = false;
      d.state = 'Connected';
      events.push({ type: 'deviceStateUpdated', name: d.name, state: 'Connected' });
    }
    this.emitEvents(events);
  }

  resetAllSpectra(): void {
    const events: CoreEventDto[] = [];
    for (const spec of this.spectra.values()) {
      spec.fgY.fill(0);
      spec.meta.liveTime = 0;
      spec.meta.realTime = 0;
      spec.meta.totalCounts = 0;
      this.pushSpectrumFrame(spec);
      events.push({ type: 'spectrumUpdated', name: spec.meta.name });
    }
    this.emitEvents(events);
  }

  sendDeviceCommand(name: string, command: DeviceCommandRequestDto): void {
    const det = this.detectors.find((d) => d.name === name);
    if (!det) return;
    const events: CoreEventDto[] = [];
    switch (command.action) {
      case 'startAcquisition':
        det.acquiring = true;
        det.state = 'Acquiring';
        this.acquiring = true;
        events.push({ type: 'deviceStateUpdated', name, state: 'Acquiring' });
        events.push({ type: 'acquisitionStateChanged', acquiring: true });
        break;
      case 'stopAcquisition':
        det.acquiring = false;
        det.state = 'Connected';
        this.acquiring = this.detectors.some((d) => d.acquiring);
        events.push({ type: 'deviceStateUpdated', name, state: 'Connected' });
        events.push({ type: 'acquisitionStateChanged', acquiring: this.acquiring });
        break;
      case 'resetSpectrum': {
        const spec = this.spectra.get(name);
        if (spec) {
          spec.fgY.fill(0);
          spec.meta.liveTime = 0;
          spec.meta.realTime = 0;
          spec.meta.totalCounts = 0;
          this.pushSpectrumFrame(spec);
          events.push({ type: 'spectrumUpdated', name });
        }
        break;
      }
      case 'setCalibration': {
        const spec = this.spectra.get(name);
        if (spec && command.coefficients.length > 0) {
          spec.meta.calibrationCoefficients = [...command.coefficients];
          spec.meta.calibrated = true;
          spec.xKev = buildXAxis(spec.meta.channels, command.coefficients);
          spec.xAxisHash = hashXAxis(spec.xKev, true);
          spec.meta.xMin = spec.xKev[0];
          spec.meta.xMax = spec.xKev[spec.xKev.length - 1];
          this.pushSpectrumFrame(spec);
          events.push({ type: 'spectrumUpdated', name });
        }
        break;
      }
      case 'setHvEnabled':
        if (det.status) {
          det.status.voltage = command.enabled ? (det.status.desiredVoltage ?? 850) : 0;
          det.status.timestamp = Date.now() / 1000;
          events.push({ type: 'statusUpdated', name, data: cloneDto(det.status) });
        }
        break;
      case 'setHv':
        if (det.status) {
          det.status.desiredVoltage = command.volts;
          det.status.voltage = command.volts;
          det.status.timestamp = Date.now() / 1000;
          events.push({ type: 'statusUpdated', name, data: cloneDto(det.status) });
        }
        break;
      case 'setLld':
        if (det.status) {
          det.status.lowerLevelDiscriminator = command.value;
          det.status.timestamp = Date.now() / 1000;
          events.push({ type: 'statusUpdated', name, data: cloneDto(det.status) });
        }
        break;
      case 'setUld':
        if (det.status) {
          det.status.upperLevelDiscriminator = command.value;
          det.status.timestamp = Date.now() / 1000;
          events.push({ type: 'statusUpdated', name, data: cloneDto(det.status) });
        }
        break;
      case 'setFineGain':
        if (det.status) {
          det.status.fineGain = command.value;
          det.status.timestamp = Date.now() / 1000;
          events.push({ type: 'statusUpdated', name, data: cloneDto(det.status) });
        }
        break;
    }
    this.emitEvents(events);
  }

  getGpsStatus(): GpsStatusDto {
    return {
      connected: this.gpsConnected,
      androidGpsActive: this.androidGpsActive,
      latestFix: this.gpsConnected ? cloneDto(this.gpsFix) : null,
    };
  }

  startGps(): boolean {
    this.gpsConnected = true;
    this.androidGpsActive = true;
    this.emitEvents([
      { type: 'gpsConnection', connected: true },
      { type: 'gpsUpdated', fix: cloneDto(this.gpsFix) },
    ]);
    return true;
  }

  stopGps(): boolean {
    this.gpsConnected = false;
    this.androidGpsActive = false;
    this.emitEvents([{ type: 'gpsConnection', connected: false }]);
    return true;
  }

  getLatestAndroidGpsFix(): AndroidGpsFix | null {
    if (!this.gpsConnected) return null;
    return {
      latitude: this.gpsFix.latitude ?? 55.6761,
      longitude: this.gpsFix.longitude ?? 12.5683,
      altitude: this.gpsFix.altitude,
      speed_mps: this.gpsFix.speed,
      bearing: this.gpsFix.course,
      accuracy_m: 3.8,
      timestamp_ms: this.gpsFix.timestamp,
      provider: 'fused-mock',
    };
  }

  // =========================================================================
  // Spectra, 1D ROIs & Nuclides
  // =========================================================================

  getSpectraSnapshot(): SpectraSnapshotDto {
    this.syncRoisAndFitCurvesToSpectra();
    return cloneDto({
      spectra: Array.from(this.spectra.values()).map((s) => s.meta),
      rois: this.rois.map((r) => ({ ...r, selected: r.tag === this.selectedRoi })),
      selectedRoi: this.selectedRoi,
      isCps: this.isCps,
      isBkgSub: this.isBkgSub,
      tabbedSpectrumView: this.tabbedSpectrumView,
      trackedNuclides: this.nuclides
        .filter((n) => n.tracked)
        .map((n) => ({
          name: n.id,
          color: n.color ?? '#f59e0b',
          emissions: n.emissions,
        })),
    });
  }

  setSpectrumVisibility(name: string, visible: boolean): void {
    const spec = this.spectra.get(name);
    if (!spec) return;
    spec.meta.showInPlot = visible;
    this.emitEvents([{ type: 'visibilityChanged', name, visible }]);
  }

  setSpectrumColor(name: string, color: string, role: 'foreground' | 'background' = 'foreground'): void {
    const spec = this.spectra.get(name);
    if (!spec) return;
    if (role === 'background') {
      spec.meta.colorBackground = color;
    } else {
      spec.meta.colorForeground = color;
    }
    this.emitEvents([{ type: 'colorUpdated', name }]);
  }

  setSpectrumBackground(targetSpectrum: string): void {
    const spec = this.spectra.get(targetSpectrum);
    if (!spec) return;
    spec.bgY = buildBackgroundSpectrum(spec.xKev);
    spec.meta.hasBackground = true;
    spec.meta.bgLiveTime = 300;
    spec.meta.bgTotalCounts = sumArray(spec.bgY);
    this.pushSpectrumFrame(spec);
    this.emitEvents([{ type: 'spectrumUpdated', name: targetSpectrum }]);
  }

  clearSpectrumBackground(name: string): void {
    const spec = this.spectra.get(name);
    if (!spec) return;
    spec.bgY = null;
    spec.meta.hasBackground = false;
    spec.meta.bgLiveTime = 0;
    spec.meta.bgTotalCounts = 0;
    this.pushSpectrumFrame(spec);
    this.emitEvents([{ type: 'backgroundRemoved', name }]);
  }

  removeSpectrum(name: string): void {
    if (this.spectra.delete(name)) {
      this.emitEvents([{ type: 'spectrumRemoved', name }]);
    }
  }

  saveSpectrumToLibrary(name: string): void {
    const nowS = Math.floor(Date.now() / 1000);
    const fileName = `${name.replace(/[^a-zA-Z0-9_-]/g, '_')}_${nowS}.n42`;
    this.library.spectra.unshift({
      kind: 'spectrum',
      path: `/library/spectra/${fileName}`,
      fileName,
      name,
      remark: 'Saved from mobile mock session',
      instrumentModel: this.spectra.get(name)?.meta.instrumentModel ?? null,
      instrumentId: this.spectra.get(name)?.meta.instrumentId ?? null,
      sizeBytes: 38_400,
      modifiedUnixS: nowS,
    });
    this.emitEvents([
      { type: 'libraryIndexUpdated', kind: 'spectrum' },
      { type: 'ioStatus', message: `Saved '${name}' to library` },
    ]);
  }

  exportActiveSpectrum(
    spectrumName: string | null | undefined,
    format: SpectrumExportFormatDto,
    mode: ExportModeDto = 'saf',
    fileName?: string | null,
  ): ExportResultDto {
    const name = fileName || `${spectrumName || 'spectrum'}.${format}`;
    return {
      mode,
      fileNames: [name],
      saved:
        mode === 'saf'
          ? { uri: `content://mock.documents/${name}`, display_name: name, bytes_written: 32_768 }
          : null,
      shared: mode === 'share',
    };
  }

  setTabbedSpectrumView(enabled: boolean): void {
    this.tabbedSpectrumView = enabled;
    this.settings.workspace.tabbedSpectrumView = enabled;
    this.emitEvents([{ type: 'settingsChanged', category: 'workspace', field: 'tabbedSpectrumView' }]);
  }

  computePeakFeatures(energyKev: number): PeakFeaturesDto {
    const me = 511.0;
    const comptonEdge = energyKev * (1 - 1 / (1 + (2 * energyKev) / me));
    const backscatter = energyKev / (1 + (2 * energyKev) / me);
    return {
      inputEnergyKev: energyKev,
      features: [
        { label: 'Photopeak (E)', energyKev: Number(energyKev.toFixed(2)), defaultColor: '#38bdf8' },
        { label: 'Compton Edge', energyKev: Number(comptonEdge.toFixed(2)), defaultColor: '#fbbf24' },
        { label: 'Backscatter Peak', energyKev: Number(backscatter.toFixed(2)), defaultColor: '#34d399' },
        {
          label: 'Single Escape (E - 511)',
          energyKev: energyKev > 1022 ? Number((energyKev - me).toFixed(2)) : null,
          defaultColor: '#c084fc',
        },
        {
          label: 'Double Escape (E - 1022)',
          energyKev: energyKev > 1022 ? Number((energyKev - 2 * me).toFixed(2)) : null,
          defaultColor: '#fb7185',
        },
        { label: 'Sum Peak (2E)', energyKev: Number((energyKev * 2).toFixed(2)), defaultColor: '#2dd4bf' },
      ],
    };
  }

  addRoi(request: AddRoiRequestDto): void {
    const tag = `roi-${this.nextRoiId++}`;
    const spectrumName = request.ownerSpectrum ?? Array.from(this.spectra.keys())[0] ?? 'RadiaCode-103';
    const roi = this.buildFittedRoi(
      tag,
      request.alias ?? `ROI ${Math.round((request.xLow + request.xHigh) / 2)} keV`,
      spectrumName,
      request.xLow,
      request.xHigh,
      '#38bdf8',
      null,
    );
    roi.ownerSpectrum = request.ownerSpectrum ?? null;
    if (request.fitType) roi.fitType = request.fitType;
    if (request.bkgType) roi.bkgType = request.bkgType;
    if (request.weighting) roi.weighting = request.weighting;
    if (request.select !== false) this.selectedRoi = tag;
    this.rois.push(roi);
    this.syncRoisAndFitCurvesToSpectra();
    const spec = this.spectra.get(spectrumName);
    this.emitEvents([
      { type: 'roiCreated', tag },
      { type: 'roiUpdated', tag, spectrum: spectrumName, roi: cloneDto(roi) },
      ...(spec
        ? [{ type: 'spectrumFitCurvesUpdated' as const, spectrum: spectrumName, fitCurves: cloneDto(spec.meta.fitCurves) }]
        : []),
    ]);
  }

  snapPeakRoi(clickX: number, spectrumName?: string | null): [number, number] | null {
    const spec = (spectrumName ? this.spectra.get(spectrumName) : null) ?? Array.from(this.spectra.values())[0];
    if (!spec) return null;
    const halfWin = 45;
    const xLow = Math.max(spec.meta.xMin, clickX - halfWin);
    const xHigh = Math.min(spec.meta.xMax, clickX + halfWin);
    this.addRoi({ xLow, xHigh, ownerSpectrum: spectrumName ?? null });
    return [xLow, xHigh];
  }

  updateRoiBounds(tag: string, xLow: number, xHigh: number): void {
    const idx = this.rois.findIndex((r) => r.tag === tag);
    if (idx < 0) return;
    const prev = this.rois[idx];
    const updated = this.buildFittedRoi(tag, prev.alias, prev.spectrum, xLow, xHigh, prev.color, prev.emission);
    updated.ownerSpectrum = prev.ownerSpectrum;
    this.rois[idx] = updated;
    this.syncRoisAndFitCurvesToSpectra();
    const spec = this.spectra.get(updated.spectrum);
    this.emitEvents([
      { type: 'roiUpdated', tag, spectrum: updated.spectrum, roi: cloneDto(updated) },
      ...(spec
        ? [{ type: 'spectrumFitCurvesUpdated' as const, spectrum: updated.spectrum, fitCurves: cloneDto(spec.meta.fitCurves) }]
        : []),
    ]);
  }

  updateRoiSettings(tag: string, patch: RoiSettingsPatchDto): void {
    const roi = this.rois.find((r) => r.tag === tag);
    if (!roi) return;
    if (patch.alias !== undefined && patch.alias !== null) roi.alias = patch.alias;
    if (patch.fitType) roi.fitType = patch.fitType;
    if (patch.bkgType) roi.bkgType = patch.bkgType;
    if (patch.bkgEstChannels !== undefined && patch.bkgEstChannels !== null) {
      roi.bkgEstChannels = patch.bkgEstChannels;
    }
    if (patch.merge !== undefined && patch.merge !== null) roi.merge = patch.merge;
    if (patch.movable !== undefined && patch.movable !== null) roi.movable = patch.movable;
    if (patch.weighting !== undefined && patch.weighting !== null) {
      roi.weighting = patch.weighting;
    }
    if (patch.clearEmission) {
      roi.emission = null;
    } else if (patch.emissionNuclide) {
      roi.emission = {
        parentNuclide: patch.emissionNuclide,
        energyKev: patch.emissionEnergyKev ?? roi.fit?.mu ?? null,
        intensityPercent: null,
        emissionType: 'gamma',
        origin: null,
      };
    }
    this.syncRoisAndFitCurvesToSpectra();
    this.emitEvents([{ type: 'roiUpdated', tag, spectrum: roi.spectrum, roi: cloneDto(roi) }]);
  }

  selectRoi(tag: string | null): void {
    this.selectedRoi = tag;
    for (const r of this.rois) {
      r.selected = r.tag === tag;
    }
  }

  removeRoi(tag: string): void {
    const prev = this.rois.find((r) => r.tag === tag);
    this.rois = this.rois.filter((r) => r.tag !== tag);
    if (this.selectedRoi === tag) this.selectedRoi = this.rois[0]?.tag ?? null;
    this.syncRoisAndFitCurvesToSpectra();
    const spec = prev ? this.spectra.get(prev.spectrum) : null;
    this.emitEvents([
      { type: 'roiDeleted', tag },
      ...(spec
        ? [{ type: 'spectrumFitCurvesUpdated' as const, spectrum: spec.meta.name, fitCurves: cloneDto(spec.meta.fitCurves) }]
        : []),
    ]);
  }

  clearAllRois(): void {
    const tags = this.rois.map((r) => r.tag);
    this.rois = [];
    this.selectedRoi = null;
    this.syncRoisAndFitCurvesToSpectra();
    this.emitEvents(tags.map((tag): CoreEventDto => ({ type: 'roiDeleted', tag })));
  }

  setRoiCps(enabled: boolean): void {
    this.isCps = enabled;
    this.syncRoisAndFitCurvesToSpectra();
    this.emitEvents([{ type: 'roiCpsChanged', isCps: enabled }]);
  }

  setRoiBkgSub(enabled: boolean): void {
    this.isBkgSub = enabled;
    this.syncRoisAndFitCurvesToSpectra();
    this.emitEvents([{ type: 'roiBkgSubChanged', isBkgSub: enabled }]);
  }

  autoMatchRois(request: AutoMatchRoisRequestDto): RoiMatchResultDto[] {
    const windowKev = request.windowKev ?? 25;
    const results: RoiMatchResultDto[] = [];
    for (const roi of this.rois) {
      const mu = roi.fit?.mu ?? (roi.xLow + roi.xHigh) / 2;
      let best: { dist: number; emission: NonNullable<RoiDto['emission']> } | null = null;
      for (const nuc of this.nuclides) {
        if (request.matchOnlyShown && !nuc.tracked) continue;
        for (const em of nuc.emissions) {
          if (em.energyKev === null) continue;
          const dist = Math.abs(em.energyKev - mu);
          if (dist <= windowKev && (!best || dist < best.dist)) {
            best = { dist, emission: em };
          }
        }
      }
      if (best) {
        roi.emission = cloneDto(best.emission);
        results.push({ tag: roi.tag, emission: cloneDto(best.emission) });
      }
    }
    this.syncRoisAndFitCurvesToSpectra();
    return results;
  }

  runPeakSearch(request: PeakSearchRequestDto): PeakSearchDiagnosticsDto {
    const spec =
      (request.spectrumName ? this.spectra.get(request.spectrumName) : null) ??
      Array.from(this.spectra.values())[0];
    const name = spec?.meta.name ?? 'RadiaCode-103';
    const xAxis = spec ? Array.from(spec.xKev) : Array.from({ length: CHANNELS }, (_, i) => i * 2.95 + 4);
    const spectrumY = spec ? Array.from(spec.fgY) : new Array<number>(CHANNELS).fill(0);

    const detectedCenters = [661.7, 1173.2, 1332.5, 1460.8];
    const peaks: DetectedPeakDto[] = detectedCenters.map((e) => {
      const centerCh = Math.max(10, Math.min(CHANNELS - 11, Math.round((e - 4) / 2.95)));
      const leftCh = Math.max(0, centerCh - 15);
      const rightCh = Math.min(CHANNELS - 1, centerCh + 15);
      return {
        leftChannel: leftCh,
        centerChannel: centerCh,
        rightChannel: rightCh,
        xLow: Number(xAxis[leftCh].toFixed(2)),
        xCenter: Number(xAxis[centerCh].toFixed(2)),
        xHigh: Number(xAxis[rightCh].toFixed(2)),
      };
    });

    const primaryTrace = xAxis.map((e) =>
      Number(
        (
          12 * Math.exp(-0.5 * Math.pow((e - 661.7) / 16, 2)) +
          8.5 * Math.exp(-0.5 * Math.pow((e - 1173.2) / 20, 2)) +
          7.8 * Math.exp(-0.5 * Math.pow((e - 1332.5) / 21, 2)) +
          5.2 * Math.exp(-0.5 * Math.pow((e - 1460.8) / 23, 2))
        ).toFixed(3),
      ),
    );
    const sigma = request.sensitivitySigma ?? 3.5;
    const secondaryTrace = xAxis.map(() => sigma);

    if (request.clearExistingRois) {
      this.clearAllRois();
    }
    if (request.addRois !== false) {
      for (const pk of peaks) {
        if (!this.rois.some((r) => Math.abs((r.xLow + r.xHigh) / 2 - pk.xCenter) < 35)) {
          this.addRoi({ xLow: pk.xLow, xHigh: pk.xHigh, ownerSpectrum: null });
        }
      }
    }

    return {
      spectrumName: name,
      isMultiscale: request.manualWindowLength == null,
      primaryLabel: 'Significance (σ)',
      secondaryLabel: `Threshold (${sigma.toFixed(1)}σ)`,
      xAxis,
      spectrumY,
      primaryTrace,
      secondaryTrace,
      peaks,
      logInfo: `Detected ${peaks.length} peaks in '${name}' (threshold=${sigma.toFixed(1)}σ)`,
    };
  }

  listNuclidesAndChains(): NuclidesAndChainsDto {
    return {
      nuclides: this.nuclides.map((n) => ({
        id: n.id,
        displayName: n.displayName,
        symbol: n.symbol,
        atomicNumber: n.atomicNumber,
        massNumber: n.massNumber,
        halfLifeS: n.halfLifeS,
        halfLifeDisplay: n.halfLifeDisplay,
        emissionCount: n.emissions.length,
        tracked: n.tracked,
        color: n.color,
      })),
      chains: cloneDto(MOCK_DECAY_CHAINS),
    };
  }

  getNuclideDetail(name: string): NuclideDetailDto {
    const found = this.nuclides.find((n) => n.id.toLowerCase() === name.toLowerCase());
    if (!found) {
      throw new Error(`Unknown nuclide: ${name}`);
    }
    return cloneDto(found);
  }

  trackNuclide(name: string, show: boolean, color?: string | null): void {
    const found = this.nuclides.find((n) => n.id.toLowerCase() === name.toLowerCase());
    if (!found) return;
    found.tracked = show;
    const resolvedColor = color ?? found.color ?? '#38bdf8';
    found.color = show ? resolvedColor : null;
    this.emitEvents([{ type: 'nuclideTrackingChanged', nuclide: found.id, show, color: resolvedColor }]);
  }

  // =========================================================================
  // Spectrogram & Measure
  // =========================================================================

  startSpectrogram(request: StartSpectrogramRequestDto): void {
    this.initSpectrogram(
      request.dbName,
      request.device,
      request.interval ?? 1.0,
      request.channelTruncation ?? 4,
      8,
    );
    const sg = this.spectrograms.get(request.dbName);
    this.emitEvents([
      { type: 'spectrogramStarted', name: request.dbName },
      ...(sg ? [{ type: 'spectrogramUpdated' as const, summary: cloneDto(sg.summary) }] : []),
    ]);
    if (sg) this.pushSpectrogramFrame(sg);
  }

  setSpectrogramPaused(name: string, paused: boolean): void {
    const sg = this.spectrograms.get(name);
    if (!sg) return;
    sg.summary.paused = paused;
    sg.summary.status = paused ? 'Paused' : 'Running';
    this.emitEvents([{ type: 'spectrogramUpdated', summary: cloneDto(sg.summary) }]);
    this.pushSpectrogramFrame(sg);
  }

  closeSpectrogram(name: string): void {
    if (this.spectrograms.delete(name)) {
      this.emitEvents([{ type: 'spectrogramClosed', name }]);
    }
  }

  resizeSpectrogramDeque(length: number): void {
    const clamped = Math.max(8, Math.min(16384, length));
    for (const sg of this.spectrograms.values()) {
      sg.maxRows = clamped;
      while (sg.rows.length > clamped) {
        sg.rows.shift();
        sg.timestamps.shift();
      }
      sg.summary.nRows = sg.rows.length;
    }
    this.emitEvents([{ type: 'spectrogramDequeResized' }]);
  }

  exportSpectrogramToSpectrum(dbName: string, spectrumName: string): void {
    this.initSpectrum(spectrumName, 'Spectrogram', dbName, dbName, 1.3, '#2dd4bf', '#64748b', false, Date.now());
    this.emitEvents([{ type: 'spectrumCreated', name: spectrumName }]);
    const spec = this.spectra.get(spectrumName);
    if (spec) this.pushSpectrumFrame(spec);
  }

  addSpectrogramRoi(xLow: number, xHigh: number, alias?: string | null): void {
    const roi: SpectrogramRoiDto = {
      tag: `sroi-${this.nextSpecRoiId++}`,
      alias: alias ?? `ROI ${Math.round((xLow + xHigh) / 2)} keV`,
      xLow,
      xHigh,
      movable: true,
      emission: null,
    };
    this.spectrogramRois.push(roi);
    this.emitEvents([{ type: 'spectrogramRoiAdded', roi: cloneDto(roi) }]);
  }

  updateSpectrogramRoi(request: UpdateSpectrogramRoiRequestDto): void {
    const roi = this.spectrogramRois.find((r) => r.tag === request.tag);
    if (!roi) return;
    if (request.xLow != null) roi.xLow = request.xLow;
    if (request.xHigh != null) roi.xHigh = request.xHigh;
    if (request.alias != null) roi.alias = request.alias;
    this.emitEvents([{ type: 'spectrogramRoiUpdated', roi: cloneDto(roi) }]);
  }

  removeSpectrogramRoi(tag: string): void {
    const idx = this.spectrogramRois.findIndex((r) => r.tag === tag);
    if (idx < 0) return;
    const [removed] = this.spectrogramRois.splice(idx, 1);
    this.emitEvents([{ type: 'spectrogramRoiRemoved', roi: cloneDto(removed) }]);
  }

  clearSpectrogramRois(): void {
    const removed = this.spectrogramRois.splice(0);
    this.emitEvents(removed.map((roi): CoreEventDto => ({ type: 'spectrogramRoiRemoved', roi })));
  }

  exportN42Report(request: ExportN42ReportRequestDto): ExportResultDto {
    const mode = request.mode ?? 'saf';
    const fileName = request.fileName || `MeasurementReport_${Date.now()}.xml`;
    return {
      mode,
      fileNames: [fileName],
      saved:
        mode === 'saf'
          ? { uri: `content://mock.documents/${fileName}`, display_name: fileName, bytes_written: 18_420 }
          : null,
      shared: mode === 'share',
    };
  }

  // =========================================================================
  // Library & Map
  // =========================================================================

  listLibraryItems(): LibraryInventoryDto {
    return cloneDto(this.library);
  }

  loadLibraryItem(kind: string, path: string): void {
    if (kind === 'spectrum') {
      const item = this.library.spectra.find((s) => s.path === path);
      const name = item?.name ?? 'Loaded Spectrum';
      if (!this.spectra.has(name)) {
        this.initSpectrum(name, 'Library', item?.instrumentModel ?? 'Library', item?.instrumentId ?? 'LIB', 1.15, '#c084fc', '#64748b', false, Date.now());
        this.emitEvents([{ type: 'spectrumCreated', name }]);
        const spec = this.spectra.get(name);
        if (spec) this.pushSpectrumFrame(spec);
      }
    }
    this.emitEvents([{ type: 'ioStatus', message: `Loaded ${kind}: ${path}` }]);
  }

  updateLibrarySpectrum(request: UpdateLibrarySpectrumRequestDto): void {
    const item = this.library.spectra.find((s) => s.path === request.path);
    if (!item) return;
    if (request.name) item.name = request.name;
    if (request.remark !== undefined) item.remark = request.remark;
    this.emitEvents([{ type: 'libraryIndexUpdated', kind: 'spectrum' }]);
  }

  renameLibrarySpectrogram(oldPath: string, newName: string): void {
    const item = this.library.spectrograms.find((s) => s.path === oldPath);
    if (!item) return;
    item.name = newName;
    this.emitEvents([{ type: 'libraryIndexUpdated', kind: 'spectrogram' }]);
  }

  updateLibraryRois(request: UpdateLibraryRoisRequestDto): void {
    const item = this.library.rois.find((r) => r.path === request.path);
    if (item) item.name = request.name;
    this.emitEvents([{ type: 'libraryIndexUpdated', kind: 'roi' }]);
  }

  saveLibraryInstrument(request: SaveLibraryInstrumentRequestDto): void {
    const list = request.isUnique ? this.library.uniqueInstruments : this.library.genericInstruments;
    const name = request.name || request.model;
    const existing = list.find((i) => i.name === (request.oldKey ?? name));
    if (existing) {
      existing.name = name;
      existing.instrumentModel = request.model;
      existing.remark = request.remark ?? existing.remark;
    } else {
      list.unshift({
        kind: request.isUnique ? 'unique_instrument' : 'generic_instrument',
        path: `/library/instruments/${name.replace(/\s+/g, '_')}.json`,
        fileName: `${name.replace(/\s+/g, '_')}.json`,
        name,
        remark: request.remark ?? null,
        instrumentModel: request.model,
        instrumentId: request.isUnique ? name : null,
        sizeBytes: 1_650,
        modifiedUnixS: Math.floor(Date.now() / 1000),
      });
    }
    this.emitEvents([{ type: 'libraryIndexUpdated', kind: 'instrument' }]);
  }

  deleteLibraryItems(items: DeleteLibraryItemRequestDto[]): void {
    const paths = new Set(items.map((i) => i.path));
    this.library.spectra = this.library.spectra.filter((i) => !paths.has(i.path));
    this.library.spectrograms = this.library.spectrograms.filter((i) => !paths.has(i.path));
    this.library.rois = this.library.rois.filter((i) => !paths.has(i.path));
    this.library.uniqueInstruments = this.library.uniqueInstruments.filter((i) => !paths.has(i.path));
    this.library.genericInstruments = this.library.genericInstruments.filter((i) => !paths.has(i.path));
    this.emitEvents([{ type: 'libraryIndexUpdated', kind: 'all' }]);
  }

  importFilesViaSaf(): ImportedSafFile[] {
    const file: ImportedSafFile = {
      uri: 'content://mock.documents/imported_sample.n42',
      displayName: 'imported_sample.n42',
      localPath: '/library/spectra/imported_sample.n42',
      sizeBytes: 24_120,
      mimeType: 'application/xml',
    };
    this.emitEvents([{ type: 'externalFilesOpened', files: [file] }]);
    return [file];
  }

  exportLibraryItems(request: ExportLibraryItemsRequestDto): ExportResultDto {
    const mode = request.mode ?? 'saf';
    const fileName = `luracs_${request.kind}_export.${request.format ?? 'xml'}`;
    return {
      mode,
      fileNames: [fileName],
      saved:
        mode === 'saf'
          ? { uri: `content://mock.documents/${fileName}`, display_name: fileName, bytes_written: 48_000 }
          : null,
      shared: mode === 'share',
    };
  }

  listLocalPmtiles(): LocalPmtilesFile[] {
    return cloneDto(this.pmtiles);
  }

  importPmtilesViaSaf(): LocalPmtilesFile {
    const file: LocalPmtilesFile = {
      name: `offline_region_${this.pmtiles.length + 1}.pmtiles`,
      size_bytes: 5_242_880,
    };
    this.pmtiles.push(file);
    return cloneDto(file);
  }

  deleteLocalPmtiles(name: string): boolean {
    const before = this.pmtiles.length;
    this.pmtiles = this.pmtiles.filter((p) => p.name !== name);
    return this.pmtiles.length < before;
  }

  probePmtilesHeader(name: string): PmtilesHeaderInfoDto {
    const found = this.pmtiles.find((p) => p.name === name);
    return {
      name,
      sizeBytes: found?.size_bytes ?? 2_458_624,
      specVersion: 3,
      tileTypeCode: 1,
      tileFormat: 'mvt',
      kind: 'vector',
      isVector: true,
      isRaster: false,
      minZoom: 0,
      maxZoom: 14,
      bounds: [12.45, 55.61, 12.68, 55.74],
      center: [12.5683, 55.6761, 12],
    };
  }

  importTrackViaSaf(): MapTrackDto {
    const points = cloneDto(this.trackPoints);
    return {
      name: 'Copenhagen Field Track (Mock)',
      points,
      geojson: {
        type: 'FeatureCollection',
        features: points.map((pt) => ({
          type: 'Feature',
          geometry: { type: 'Point', coordinates: [pt.longitude, pt.latitude] },
          properties: {
            timestamp: pt.timestamp,
            countRate: pt.countRate,
            doseRate: pt.doseRate,
          },
        })),
      },
    };
  }

  exportTrackGeojson(fileName?: string | null, mode: ExportModeDto = 'saf'): ExportResultDto {
    const name = fileName || 'luracs_track.geojson';
    return {
      mode,
      fileNames: [name],
      saved:
        mode === 'saf'
          ? { uri: `content://mock.documents/${name}`, display_name: name, bytes_written: 12_800 }
          : null,
      shared: mode === 'share',
    };
  }

  // =========================================================================
  // Calibration, Settings, Logs & Docs
  // =========================================================================

  calcEnergyCalibration(request: CalcEnergyCalibrationRequestDto): EnergyCalibrationResultDto {
    const pts = request.points;
    if (pts.length === 0) {
      throw new Error('Select at least one calibration point');
    }
    const channels = request.channels ?? CHANNELS;
    // Simple linear regression fallback for mock preview
    let sx = 0;
    let sy = 0;
    let sxx = 0;
    let sxy = 0;
    for (const p of pts) {
      sx += p.measured;
      sy += p.referenceKev;
      sxx += p.measured * p.measured;
      sxy += p.measured * p.referenceKev;
    }
    const n = pts.length;
    const denom = n * sxx - sx * sx;
    const slope = Math.abs(denom) > 1e-9 ? (n * sxy - sx * sy) / denom : 2.95;
    const intercept = (sy - slope * sx) / n;

    const coeffsDesc = request.degree === 2 ? [0, slope, intercept] : [slope, intercept];
    const coeffsAsc = [...coeffsDesc].reverse();
    let maxAbs = 0;
    const residuals = pts.map((p) => {
      const fitted = polyEval(coeffsDesc, p.measured);
      const resid = fitted - p.referenceKev;
      maxAbs = Math.max(maxAbs, Math.abs(resid));
      return {
        channel: p.measured,
        referenceKev: p.referenceKev,
        fittedKev: Number(fitted.toFixed(3)),
        residualKev: Number(resid.toFixed(3)),
      };
    });

    const previewXKev = Array.from({ length: channels }, (_, i) => Number(polyEval(coeffsDesc, i).toFixed(2)));
    return {
      degree: request.degree,
      coefficients: coeffsDesc,
      coefficientsAscending: coeffsAsc,
      referenceChannels: pts.map((p) => p.measured),
      referenceEnergies: pts.map((p) => p.referenceKev),
      residuals,
      maxAbsResidualKev: Number(maxAbs.toFixed(4)),
      previewXKev,
    };
  }

  applyEnergyCalibration(request: ApplyEnergyCalibrationRequestDto): void {
    const spec = this.spectra.get(request.spectrumName);
    if (spec) {
      spec.meta.calibrationCoefficients = [...request.coefficients];
      spec.meta.calibrated = true;
      spec.xKev = buildXAxis(spec.meta.channels, request.coefficients);
      spec.xAxisHash = hashXAxis(spec.xKev, true);
      spec.meta.xMin = spec.xKev[0];
      spec.meta.xMax = spec.xKev[spec.xKev.length - 1];
      this.pushSpectrumFrame(spec);
      this.emitEvents([{ type: 'spectrumUpdated', name: request.spectrumName }]);
    }
  }

  getSettings(): SettingsDto {
    return cloneDto(this.settings);
  }

  updateSettings(patches: SettingsPatchEntryDto[]): SettingsDto {
    const events: CoreEventDto[] = [];
    for (const p of patches) {
      const cat = p.category as keyof SettingsDto;
      if (cat in this.settings) {
        this.settings[cat][p.field] = p.value;
        events.push({ type: 'settingsChanged', category: p.category, field: p.field });
        if (p.category === 'theme' && p.field === 'name' && typeof p.value === 'string') {
          this.setTheme(p.value);
        }
      }
    }
    this.emitEvents(events);
    return cloneDto(this.settings);
  }

  listThemes(): ThemeSummaryDto[] {
    return MOCK_THEMES.map((t) => ({
      name: t.name,
      displayName: t.displayName,
      variant: t.variant,
      active: t.name === this.themeName,
    }));
  }

  setTheme(name: string): ThemeTokensDto {
    const found = MOCK_THEMES.find((t) => t.name === name);
    if (!found) {
      throw new Error(`Unknown theme: ${name}`);
    }
    this.themeName = found.name;
    this.settings.theme.name = found.name;
    this.settings.theme.variant = found.variant;
    this.emitEvents([{ type: 'themeChanged', theme: cloneDto(found) }]);
    return cloneDto(found);
  }

  getSystemLogs(limit?: number | null): string[] {
    if (limit && limit < this.logs.length) {
      return this.logs.slice(this.logs.length - limit);
    }
    return [...this.logs];
  }

  clearSystemLogs(): void {
    this.logs = [];
  }

  shareSystemLogs(mode: ExportModeDto = 'share'): ExportResultDto {
    const name = `luracs-mobile-logs-${Date.now()}.txt`;
    return {
      mode,
      fileNames: [name],
      saved:
        mode === 'saf'
          ? { uri: `content://mock.documents/${name}`, display_name: name, bytes_written: 1024 }
          : null,
      shared: mode === 'share',
    };
  }

  listDocTopics(): DocTopicDto[] {
    return cloneDto(MOCK_DOC_TOPICS);
  }

  getDocMarkdown(topic: string): string {
    return MOCK_DOCS_MARKDOWN[topic] ?? `# ${topic}\n\nMock documentation page for \`${topic}\`.`;
  }

  getBibliographyMarkdown(): string {
    return MOCK_BIBLIOGRAPHY_MARKDOWN;
  }
}

export const mockEngine = new MobileMockEngine();
