// Strict TypeScript DTOs & binary frame types matching:
// - frontends/luracs-mobile/src-tauri/src/dto.rs
// - frontends/luracs-mobile/src-tauri/src/frames.rs
// - frontends/luracs-mobile/src-tauri/src/pmtiles.rs
// - frontends/luracs-mobile/src-tauri/src/resources.rs
// - frontends/luracs-mobile/plugins/tauri-plugin-luracs-android/src/models/*.rs

// ===========================================================================
// Tier 1: Binary Frame Constants & Decoded Structures
// ===========================================================================

export const BINARY_FRAME_VERSION = 1;

export const SPECTRUM_FLAG_HAS_BG = 0x01;
export const SPECTRUM_FLAG_HAS_X_AXIS = 0x02;
export const SPECTRUM_FLAG_CALIBRATED = 0x04;

export const SPECTROGRAM_FLAG_IS_PAUSED = 0x01;

export interface SpectrumFrame {
  version: number;
  flags: number;
  hasBg: boolean;
  hasXAxis: boolean;
  calibrated: boolean;
  name: string;
  channels: number;
  liveTime: number;
  realTime: number;
  totalCounts: number;
  bgLiveTime: number;
  bgCounts: number;
  xAxisHash: number;
  fgY: Float32Array;
  bgY: Float32Array | null;
  xKev: Float32Array | null;
}

export interface SpectrogramFrame {
  version: number;
  flags: number;
  isPaused: boolean;
  name: string;
  nRows: number;
  channels: number;
  saveInterval: number;
  totalDoseSv: number;
  timestamps: Float64Array;
  xKev: Float32Array;
  waterfall: Float32Array;
}

// ===========================================================================
// Plugin & Phase-0 Structs (exact serde field names)
// ===========================================================================

export interface AppInfo {
  version: string;
  platform: string;
  plugin_loaded: boolean;
}

export interface UsbDeviceSummary {
  device_name: string;
  vendor_id: number;
  product_id: number;
  product_name: string | null;
}

export interface BleDeviceSummary {
  name: string | null;
  address: string;
  rssi: number | null;
  /** Optional UI hint populated by browser mocks or priority sorting. */
  isPriority?: boolean;
}

export interface AndroidGpsFix {
  latitude: number;
  longitude: number;
  altitude: number | null;
  speed_mps: number | null;
  bearing: number | null;
  accuracy_m: number | null;
  timestamp_ms: number;
  provider: string;
}

export interface LocalPmtilesFile {
  name: string;
  size_bytes: number;
}

export interface SavedFileResult {
  uri: string;
  display_name: string;
  bytes_written: number;
}

export interface PmtilesRangeProbeResult {
  url: string;
  status: number;
  content_range: string | null;
  byte_length: number;
  preview: string;
}

export interface ImportedSafFile {
  uri: string;
  displayName: string;
  localPath: string;
  sizeBytes: number;
  mimeType: string | null;
}

export interface UsbAttachmentEventDto {
  attached: boolean;
  vendorId: number;
  productId: number;
  deviceName: string;
  productName: string | null;
  isSupportedDetector: boolean;
}

export type UsbAttachmentEvent = UsbAttachmentEventDto;

export interface PmtilesHeaderInfoDto {
  name: string;
  sizeBytes: number;
  specVersion: number;
  tileTypeCode: number;
  tileFormat: string;
  kind: string;
  isVector: boolean;
  isRaster: boolean;
  minZoom: number;
  maxZoom: number;
  bounds: [number, number, number, number] | null;
  center: [number, number, number] | null;
}

export interface DocTopicDto {
  id: string;
  title: string;
  category: string | null;
}

// ===========================================================================
// Tier 2: Bootstrap & Coalesced JSON Events (camelCase)
// ===========================================================================

export interface DetectorCapabilitiesDto {
  supportsCalibration: boolean;
  supportsHvAndAmp: boolean;
}

export interface DetectorRealTimeDto {
  cps: number;
  dr: number;
  deadTime: number | null;
  cpsError: number | null;
  drError: number | null;
  timestamp: number;
}

export interface DetectorStatusDto {
  battery: number | null;
  temperature: number | null;
  charging: boolean;
  totalDose: number | null;
  totalUptime: number | null;
  voltage: number | null;
  desiredVoltage: number | null;
  lowerLevelDiscriminator: number | null;
  upperLevelDiscriminator: number | null;
  fineGain: number | null;
  timestamp: number;
}

export interface DetectorSummaryDto {
  name: string;
  model: string;
  channels: number;
  connectionType: string;
  state: string;
  acquiring: boolean;
  capabilities: DetectorCapabilitiesDto;
  status: DetectorStatusDto | null;
  realTime: DetectorRealTimeDto | null;
  cpsHistory: Array<number | null>;
  drHistory: Array<number | null>;
}

export type DetectorRowDto = DetectorSummaryDto;

export interface GpsFixDto {
  latitude: number | null;
  longitude: number | null;
  altitude: number | null;
  speed: number | null;
  course: number | null;
  fixType: number;
  valid: boolean;
  updateRate: number;
  source: string;
  timestamp: number;
}

export interface GpsStatusDto {
  connected: boolean;
  androidGpsActive: boolean;
  latestFix: GpsFixDto | null;
}

export interface EmissionDto {
  parentNuclide: string | null;
  energyKev: number | null;
  intensityPercent: number | null;
  emissionType: string | null;
  origin: string | null;
}

export interface RoiFitDto {
  lower: number;
  upper: number;
  regionLower: number | null;
  regionUpper: number | null;
  amplitude: number | null;
  amplitudeErr: number | null;
  mu: number | null;
  muErr: number | null;
  sigma: number | null;
  sigmaErr: number | null;
  fwhm: number | null;
  fwhmErr: number | null;
  grossCounts: number | null;
  grossCountsErr: number | null;
  bkgCounts: number | null;
  bkgCountsErr: number | null;
  netCounts: number | null;
  netCountsErr: number | null;
  peakArea: number | null;
  peakAreaErr: number | null;
  reducedChisq?: number | null;
  pValue?: number | null;
  dof?: number;
  durbinWatson?: number | null;
  runsPValue?: number | null;
}

export interface RoiDto {
  tag: string;
  alias: string;
  spectrum: string;
  ownerSpectrum: string | null;
  xLow: number;
  xHigh: number;
  regionLow: number;
  regionHigh: number;
  fitType: string;
  bkgType: string;
  bkgEstChannels: number;
  roiCounts: number;
  liveTime: number;
  merge: boolean;
  movable: boolean;
  weighting: string;
  selected: boolean;
  groupSize: number;
  color: string;
  emission: EmissionDto | null;
  fit: RoiFitDto | null;
}

export interface FitGroupCurveDto {
  spectrum: string;
  xMin: number;
  xMax: number;
  x: number[];
  gaussianY: number[];
  backgroundY: number[] | null;
}

export interface SpectrumMetadataDto {
  name: string;
  channels: number;
  remark: string;
  connection: string | null;
  instrumentName: string | null;
  instrumentModel: string | null;
  instrumentId: string | null;
  hasForeground: boolean;
  hasBackground: boolean;
  liveTime: number;
  realTime: number;
  totalCounts: number;
  bgLiveTime: number;
  bgTotalCounts: number;
  calibrated: boolean;
  calibrationCoefficients: number[] | null;
  showInPlot: boolean;
  colorForeground: string;
  colorBackground: string;
  xMin: number;
  xMax: number;
  rois: RoiDto[];
  fitCurves: FitGroupCurveDto[];
}

export type SpectrumMetaDto = SpectrumMetadataDto;

export interface TrackedNuclideDto {
  name: string;
  color: string;
  emissions: EmissionDto[];
}

export interface SpectraSnapshotDto {
  spectra: SpectrumMetadataDto[];
  rois: RoiDto[];
  selectedRoi: string | null;
  isCps: boolean;
  isBkgSub: boolean;
  tabbedSpectrumView: boolean;
  trackedNuclides: TrackedNuclideDto[];
}

export interface SpectrogramRoiDto {
  tag: string;
  alias: string;
  xLow: number;
  xHigh: number;
  movable: boolean;
  emission: EmissionDto | null;
}

export interface SpectrogramSummaryDto {
  dbName: string;
  instrument: string;
  status: string;
  paused: boolean;
  nRows: number;
  channels: number;
  concat: number;
  saveInterval: number;
  startDate: number;
  duration: number;
  totalDoseSv: number;
  calibrationCoefficients: number[];
}

export type SpectrogramMetaDto = SpectrogramSummaryDto;

export interface ThemeTokensDto {
  name: string;
  displayName: string;
  variant: 'dark' | 'light' | string;
  version: number;
  colorScheme: 'dark' | 'light' | string;
  background: string;
  surface: string;
  surfaceRaised: string;
  text: string;
  textMuted: string;
  accent: string;
  accentHover: string;
  border: string;
  error: string;
  warning: string;
  success: string;
  plotBackground: string;
  plotGrid: string;
  plotAxis: string;
  plotSeries: string[];
}

export type JsonObject = Record<string, unknown>;

export interface SettingsDto {
  theme: JsonObject;
  plotting: JsonObject;
  importing: JsonObject;
  scanning: JsonObject;
  gps: JsonObject;
  optimizer: JsonObject;
  realTime: JsonObject;
  spectrogram: JsonObject;
  logging: JsonObject;
  connections: JsonObject;
  workspace: JsonObject;
  session: JsonObject;
}

export interface BootstrapSnapshotDto {
  version: string;
  platform: string;
  detectors: DetectorSummaryDto[];
  acquiring: boolean;
  gps: GpsStatusDto;
  spectraSnapshot: SpectraSnapshotDto;
  spectrograms: SpectrogramSummaryDto[];
  spectrogramRois: SpectrogramRoiDto[];
  theme: ThemeTokensDto;
  settings: SettingsDto;
}

export interface MappingPointDto {
  timestamp: number;
  latitude: number | null;
  longitude: number | null;
  countRate: number | null;
  doseRate: number | null;
  roiCounts: Record<string, number | null>;
}

export interface MappingBufferDto {
  loggerName: string;
  points: MappingPointDto[];
}

export interface BleDiscoveredDeviceDto {
  name: string | null;
  address: string;
  rssi: number | null;
  isPriority?: boolean;
}

export type CoreEventDto =
  | { type: 'deviceWrapped'; name: string }
  | { type: 'deviceStateUpdated'; name: string; state: string }
  | { type: 'deviceConnected'; name: string }
  | { type: 'deviceRemoved'; name: string }
  | { type: 'deviceError'; name: string; error: string }
  | { type: 'realTimeUpdated'; name: string; data: DetectorRealTimeDto }
  | { type: 'statusUpdated'; name: string; data: DetectorStatusDto }
  | {
      type: 'realTimeBuffersUpdated';
      name: string;
      cps: Array<number | null>;
      dr: Array<number | null>;
    }
  | { type: 'gpsConnection'; connected: boolean }
  | { type: 'gpsUpdated'; fix: GpsFixDto }
  | { type: 'deviceGpsUpdated'; name: string; fix: GpsFixDto }
  | { type: 'gpsError'; title: string; message: string }
  | { type: 'bluetoothFound'; devices: BleDiscoveredDeviceDto[] }
  | { type: 'bluetoothError'; message: string }
  | { type: 'spectrumCreated'; name: string }
  | { type: 'spectrumUpdated'; name: string }
  | { type: 'spectrumRemoved'; name: string }
  | { type: 'spectrumRenamed'; oldName: string; newName: string }
  | { type: 'backgroundRemoved'; name: string }
  | { type: 'visibilityChanged'; name: string; visible: boolean }
  | { type: 'colorUpdated'; name: string }
  | { type: 'roiCreated'; tag: string }
  | { type: 'roiUpdated'; tag: string; spectrum: string; roi: RoiDto }
  | { type: 'roiDeleted'; tag: string }
  | { type: 'roiCpsChanged'; isCps: boolean }
  | { type: 'roiBkgSubChanged'; isBkgSub: boolean }
  | { type: 'spectrumFitCurvesUpdated'; spectrum: string; fitCurves: FitGroupCurveDto[] }
  | { type: 'spectrogramStarted'; name: string }
  | { type: 'spectrogramClosed'; name: string }
  | { type: 'spectrogramDequeResized' }
  | { type: 'spectrogramUpdated'; summary: SpectrogramSummaryDto }
  | { type: 'spectrogramRoiAdded'; roi: SpectrogramRoiDto }
  | { type: 'spectrogramRoiUpdated'; roi: SpectrogramRoiDto }
  | { type: 'spectrogramRoiRemoved'; roi: SpectrogramRoiDto }
  | {
      type: 'spectrogramRoiCountsUpdated';
      loggerName: string;
      counts: Record<string, Array<number | null>>;
    }
  | { type: 'mapBufferUpdated'; buffer: MappingBufferDto }
  | { type: 'libraryIndexUpdated'; kind: string }
  | { type: 'ioStatus'; message: string }
  | { type: 'ioError'; title: string; message: string }
  | { type: 'themeChanged'; theme: ThemeTokensDto }
  | { type: 'nuclideTrackingChanged'; nuclide: string; show: boolean; color: string }
  | { type: 'settingsChanged'; category: string; field: string }
  | { type: 'usbAttachmentChanged'; event: UsbAttachmentEventDto }
  | { type: 'externalFilesOpened'; files: ImportedSafFile[] }
  | { type: 'acquisitionStateChanged'; acquiring: boolean };

export interface CoreEventBatchDto {
  tickSeq: number;
  timestampMs: number;
  events: CoreEventDto[];
}

// ===========================================================================
// Tier 3: Domain Command Requests & Responses
// ===========================================================================

export interface ConnectBleRequestDto {
  name?: string | null;
  address: string;
  kind?: string | null;
}

export interface ConnectUsbRequestDto {
  vendorId: number;
  productId: number;
  serial?: string | null;
  deviceName?: string | null;
  productName?: string | null;
  kind?: string | null;
}

export interface ConnectNetworkRequestDto {
  address: string;
  kind?: string | null;
  useGps?: boolean;
}

export type DeviceCommandRequestDto =
  | { action: 'startAcquisition' }
  | { action: 'stopAcquisition' }
  | { action: 'resetSpectrum' }
  | { action: 'setCalibration'; coefficients: number[] }
  | { action: 'setHvEnabled'; enabled: boolean }
  | { action: 'setHv'; volts: number }
  | { action: 'setLld'; value: number }
  | { action: 'setUld'; value: number }
  | { action: 'setFineGain'; value: number };

export type DeviceSettingKindDto =
  | { kind: 'bool' }
  | { kind: 'float'; min: number; max: number; step: number; unit: string }
  | { kind: 'int'; min: number; max: number; unit: string }
  | { kind: 'choice'; options: string[] }
  | { kind: 'calibrationPoly'; degree: number }
  | { kind: 'action' };

export type DeviceSettingValueDto =
  | { type: 'bool'; value: boolean }
  | { type: 'float'; value: number }
  | { type: 'int'; value: number }
  | { type: 'choice'; value: string }
  | { type: 'calibrationPoly'; value: number[] }
  | { type: 'action' };

export interface DeviceSettingDescriptorDto {
  id: string;
  group: string;
  label: string;
  kind: DeviceSettingKindDto;
  defaultValue: DeviceSettingValueDto;
  liveApply: boolean;
}

export interface DeviceSettingFeedbackDto {
  version: number;
  id: string;
  ok: boolean;
  error: string | null;
}

export interface DeviceSettingsSnapshotDto {
  device: string;
  model: string;
  version: number;
  schema: DeviceSettingDescriptorDto[];
  values: Record<string, DeviceSettingValueDto>;
  lastFeedback: DeviceSettingFeedbackDto | null;
}

export type ExportModeDto = 'saf' | 'share';

export type SpectrumExportFormatDto = 'n42' | 'spe' | 'csv' | 'xlsx';

export interface ExportResultDto {
  mode: ExportModeDto;
  fileNames: string[];
  saved: SavedFileResult | null;
  shared: boolean;
}

export interface PeakFeatureLineDto {
  label: string;
  energyKev: number | null;
  defaultColor: string;
}

export interface PeakFeaturesDto {
  inputEnergyKev: number;
  features: PeakFeatureLineDto[];
}

export interface AddRoiRequestDto {
  xLow: number;
  xHigh: number;
  alias?: string | null;
  ownerSpectrum?: string | null;
  fitType?: string | null;
  bkgType?: string | null;
  bkgEstChannels?: number | null;
  merge?: boolean | null;
  movable?: boolean | null;
  weighting?: string | null;
  select?: boolean;
  fit?: boolean;
}

export interface RoiSettingsPatchDto {
  alias?: string | null;
  fitType?: string | null;
  bkgType?: string | null;
  bkgEstChannels?: number | null;
  merge?: boolean | null;
  movable?: boolean | null;
  weighting?: string | null;
  emissionNuclide?: string | null;
  emissionEnergyKev?: number | null;
  clearEmission?: boolean;
}

export interface NuclideSummaryDto {
  id: string;
  displayName: string;
  symbol: string;
  atomicNumber: number;
  massNumber: number;
  halfLifeS: number | null;
  halfLifeDisplay: string;
  emissionCount: number;
  tracked: boolean;
  color: string | null;
  elementName?: string;
  source?: string;
  hasGamma?: boolean;
  hasXray?: boolean;
  hasAlpha?: boolean;
  hasBeta?: boolean;
  hasPhotons?: boolean;
  topPhotonEnergiesKev?: number[];
}

export interface DecayChainDto {
  name: string;
  members: string[];
}

export interface NuclidesAndChainsDto {
  nuclides: NuclideSummaryDto[];
  chains: DecayChainDto[];
}

export interface DaughterProductDto {
  nuclide: string;
  decayMode: string;
  branchingPercent: number | null;
}

export interface NuclideDetailDto {
  id: string;
  displayName: string;
  symbol: string;
  atomicNumber: number;
  massNumber: number;
  halfLifeS: number | null;
  halfLifeDisplay: string;
  citationRef: string;
  formattedSummary: string;
  emissions: EmissionDto[];
  daughters: DaughterProductDto[];
  tracked: boolean;
  color: string | null;
}

export interface AutoMatchRoisRequestDto {
  spectrumName?: string | null;
  windowKev?: number | null;
  matchOnlyShown?: boolean | null;
  weightByIntensity?: boolean | null;
  minIntensityPercent?: number | null;
}

export interface RoiMatchResultDto {
  tag: string;
  emission: EmissionDto;
}

export interface PeakSearchRequestDto {
  spectrumName?: string | null;
  sensitivitySigma?: number | null;
  manualWindowLength?: number | null;
  splitBlends?: boolean | null;
  addRois?: boolean;
  clearExistingRois?: boolean;
}

export interface PeakSearchConfigDto {
  spectrumName?: string | null;
  sensitivitySigma: number;
  manualWindowLength: number | null;
  splitBlends: boolean;
  addRois: boolean;
  clearExistingRois: boolean;
}

export interface DetectedPeakDto {
  leftChannel: number;
  centerChannel: number;
  rightChannel: number;
  xLow: number;
  xCenter: number;
  xHigh: number;
}

export interface PeakSearchDiagnosticsDto {
  spectrumName: string;
  isMultiscale: boolean;
  primaryLabel: string;
  secondaryLabel: string;
  xAxis: number[];
  spectrumY: number[];
  primaryTrace: number[];
  secondaryTrace: number[];
  peaks: DetectedPeakDto[];
  logInfo: string;
}

export interface StartSpectrogramRequestDto {
  dbName: string;
  device: string;
  interval?: number | null;
  channelTruncation?: number | null;
}

export interface UpdateSpectrogramRoiRequestDto {
  tag: string;
  xLow?: number | null;
  xHigh?: number | null;
  alias?: string | null;
  recompute?: boolean;
}

export interface GroundMeasurementDto {
  detectorName: string;
  startTimestampMs: number | null;
  measurementTime: number;
  accumulatedCounts: number;
  accumulatedDose: number;
  meanCountRate: number;
  meanDoseRate: number;
  stopTimestampsMs?: number[];
  countRateData?: number[];
  doseRateData?: number[];
  rateAxis?: number[];
}

export interface ExportN42ReportRequestDto {
  spectrumName?: string | null;
  authorName?: string;
  location?: string;
  longitude?: number;
  latitude?: number;
  weather?: string;
  windDirection?: string;
  windSpeed?: number;
  airTemperature?: number;
  remark?: string;
  fgMeasurement?: GroundMeasurementDto | null;
  bgMeasurement?: GroundMeasurementDto | null;
  mode?: ExportModeDto | null;
  fileName?: string | null;
}

export interface InstrumentCurveDto {
  label: string;
  xKev: number[];
  y: number[];
  pointXKev: number[];
  pointY: number[];
}

export interface LibraryItemDto {
  kind: string;
  path: string;
  fileName: string;
  name: string;
  remark: string | null;
  instrumentModel: string | null;
  instrumentId: string | null;
  sizeBytes: number;
  modifiedUnixS: number | null;
  manufacturer?: string | null;
  detectorType?: string | null;
  detectorMaterial?: string | null;
  detectorShape?: string | null;
  calibrationCoefficients?: number[] | null;
  resolutionCurve?: InstrumentCurveDto | null;
  efficiencyCurve?: InstrumentCurveDto | null;
}

export interface LibraryInventoryDto {
  spectra: LibraryItemDto[];
  spectrograms: LibraryItemDto[];
  rois: LibraryItemDto[];
  uniqueInstruments: LibraryItemDto[];
  genericInstruments: LibraryItemDto[];
}

export type LibraryListDto = LibraryInventoryDto;

export interface UpdateLibrarySpectrumRequestDto {
  path: string;
  name?: string | null;
  remark?: string | null;
  calibrationCoefficients?: number[] | null;
}

export interface UpdateLibraryRoisRequestDto {
  path: string;
  name: string;
  sourceSpectrum?: string | null;
}

export interface SaveLibraryInstrumentRequestDto {
  oldKey?: string | null;
  isUnique: boolean;
  name?: string | null;
  model: string;
  manufacturer?: string;
  detectorType?: string;
  detectorMaterial?: string | null;
  detectorShape?: string | null;
  remark?: string;
  calibrationCoefficients?: number[] | null;
}

export interface DeleteLibraryItemRequestDto {
  kind: string;
  path: string;
  instrumentKey?: string | null;
}

export interface ExportLibraryItemsRequestDto {
  kind: string;
  paths: string[];
  format?: string | null;
  exportSpectrumData?: boolean;
  mode?: ExportModeDto | null;
}

export interface TrackPointDto {
  timestamp: number;
  longitude: number;
  latitude: number;
  countRate: number | null;
  doseRate: number | null;
  roiCounts?: Record<string, number | null>;
}

export interface MapTrackDto {
  name: string;
  points: TrackPointDto[];
  geojson: JsonObject;
}

export interface SpatialKrigingGridDto {
  rows: number;
  cols: number;
  latMin: number;
  latMax: number;
  lonMin: number;
  lonMax: number;
  lats: number[];
  lons: number[];
  mean: number[];
  stderr: number[];
  meanRange: [number, number];
  stderrRange: [number, number];
  lengthScaleM: number;
  uniquePoints: number;
}

export interface CalibrationPointInputDto {
  measured: number;
  referenceKev: number;
  measuredErr?: number | null;
}

export interface ConfidenceBandDto {
  x: number[];
  lower: number[];
  upper: number[];
}

export interface CalcEnergyCalibrationRequestDto {
  spectrumName?: string | null;
  channels?: number | null;
  degree: number;
  points: CalibrationPointInputDto[];
}

export interface CalibrationResidualDto {
  channel: number;
  referenceKev: number;
  fittedKev: number;
  residualKev: number;
}

export interface EnergyCalibrationResultDto {
  degree: number;
  /** Descending order `[a_n, ..., a_0]` matching `Spectrum::apply_calibration`. */
  coefficients: number[];
  /** Ascending order `[a_0, a_1, ...]` for display spinboxes. */
  coefficientsAscending: number[];
  referenceChannels: number[];
  referenceEnergies: number[];
  residuals: CalibrationResidualDto[];
  maxAbsResidualKev: number;
  previewXKev: number[];
  usedOdr?: boolean;
  confidenceBand?: ConfidenceBandDto | null;
}

export type EnergyCalResultDto = EnergyCalibrationResultDto;

export interface ApplyEnergyCalibrationRequestDto {
  /** `'spectrum' | 'instrument' | 'both'` */
  target: 'spectrum' | 'instrument' | 'both' | string;
  spectrumName: string;
  instrumentName?: string | null;
  degree?: number | null;
  coefficients: number[];
  referenceChannels?: number[];
  referenceEnergies?: number[];
}

export interface SettingsPatchEntryDto {
  category: string;
  field: string;
  value: unknown;
}

export interface ThemeSummaryDto {
  name: string;
  displayName: string;
  variant: 'dark' | 'light' | string;
  active: boolean;
}
