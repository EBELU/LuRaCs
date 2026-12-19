import type {
  BleDeviceSummary,
  DecayChainDto,
  DocTopicDto,
  LibraryInventoryDto,
  LocalPmtilesFile,
  NuclideDetailDto,
  SettingsDto,
  ThemeTokensDto,
  TrackPointDto,
  UsbDeviceSummary,
} from '../types';

export const MOCK_THEMES: ThemeTokensDto[] = [
  {
    name: 'luracs_dark',
    displayName: 'LuRaCs Dark',
    variant: 'dark',
    version: 1,
    colorScheme: 'dark',
    background: '#0b0f17',
    surface: '#111827',
    surfaceRaised: '#1e293b',
    text: '#f1f5f9',
    textMuted: '#94a3b8',
    accent: '#38bdf8',
    accentHover: '#7dd3fc',
    border: '#334155',
    error: '#f87171',
    warning: '#fbbf24',
    success: '#34d399',
    plotBackground: '#090d14',
    plotGrid: '#1e293b',
    plotAxis: '#94a3b8',
    plotSeries: ['#38bdf8', '#f59e0b', '#34d399', '#c084fc', '#fb7185', '#2dd4bf'],
  },
  {
    name: 'luracs_light',
    displayName: 'LuRaCs Light',
    variant: 'light',
    version: 1,
    colorScheme: 'light',
    background: '#f8fafc',
    surface: '#ffffff',
    surfaceRaised: '#f1f5f9',
    text: '#0f172a',
    textMuted: '#475569',
    accent: '#0284c7',
    accentHover: '#0369a1',
    border: '#cbd5e1',
    error: '#dc2626',
    warning: '#d97706',
    success: '#059669',
    plotBackground: '#ffffff',
    plotGrid: '#e2e8f0',
    plotAxis: '#475569',
    plotSeries: ['#0284c7', '#d97706', '#059669', '#7c3aed', '#e11d48', '#0d9488'],
  },
  {
    name: 'nord_dark',
    displayName: 'Nord Dark',
    variant: 'dark',
    version: 1,
    colorScheme: 'dark',
    background: '#2e3440',
    surface: '#3b4252',
    surfaceRaised: '#434c5e',
    text: '#eceff4',
    textMuted: '#d8dee9',
    accent: '#88c0d0',
    accentHover: '#8fbcbb',
    border: '#4c566a',
    error: '#bf616a',
    warning: '#ebcb8b',
    success: '#a3be8c',
    plotBackground: '#272c36',
    plotGrid: '#434c5e',
    plotAxis: '#d8dee9',
    plotSeries: ['#88c0d0', '#ebcb8b', '#a3be8c', '#b48ead', '#d08770', '#81a1c1'],
  },
  {
    name: 'catppuccin_mocha',
    displayName: 'Catppuccin Mocha',
    variant: 'dark',
    version: 1,
    colorScheme: 'dark',
    background: '#1e1e2e',
    surface: '#181825',
    surfaceRaised: '#313244',
    text: '#cdd6f4',
    textMuted: '#a6adc8',
    accent: '#89b4fa',
    accentHover: '#b4befe',
    border: '#45475a',
    error: '#f38ba8',
    warning: '#f9e2af',
    success: '#a6e3a1',
    plotBackground: '#11111b',
    plotGrid: '#313244',
    plotAxis: '#a6adc8',
    plotSeries: ['#89b4fa', '#fab387', '#a6e3a1', '#cba6f7', '#f38ba8', '#94e2d5'],
  },
  {
    name: 'high_contrast_dark',
    displayName: 'High Contrast Dark',
    variant: 'dark',
    version: 1,
    colorScheme: 'dark',
    background: '#000000',
    surface: '#0a0a0a',
    surfaceRaised: '#171717',
    text: '#ffffff',
    textMuted: '#d4d4d4',
    accent: '#00e5ff',
    accentHover: '#67e8f9',
    border: '#525252',
    error: '#ff4d4f',
    warning: '#ffd60a',
    success: '#00e676',
    plotBackground: '#000000',
    plotGrid: '#262626',
    plotAxis: '#e5e5e5',
    plotSeries: ['#00e5ff', '#ffd60a', '#00e676', '#ff6bff', '#ff4d4f', '#38bdf8'],
  },
  {
    name: 'solarized_light',
    displayName: 'Solarized Light',
    variant: 'light',
    version: 1,
    colorScheme: 'light',
    background: '#fdf6e3',
    surface: '#eee8d5',
    surfaceRaised: '#e4dec9',
    text: '#073642',
    textMuted: '#586e75',
    accent: '#268bd2',
    accentHover: '#2aa198',
    border: '#93a1a1',
    error: '#dc322f',
    warning: '#b58900',
    success: '#859900',
    plotBackground: '#fdf6e3',
    plotGrid: '#e4dec9',
    plotAxis: '#586e75',
    plotSeries: ['#268bd2', '#cb4b16', '#859900', '#6c71c4', '#d33682', '#2aa198'],
  },
];

export function createDefaultMockSettings(): SettingsDto {
  return {
    theme: { name: 'luracs_dark', variant: 'dark' },
    plotting: {
      logScale: false,
      lineWidth: 1.5,
      showGrid: true,
      showFitCurves: true,
      showNuclideLines: true,
    },
    importing: { autoCalibrate: true, defaultFormat: 'n42' },
    scanning: { bleDurationMs: 3000, autoConnectPriority: true },
    gps: { useAndroidGps: true, updateIntervalMs: 1000 },
    optimizer: {
      defaultFitType: 'Gaussian',
      defaultBkgType: 'Linear',
      poissonWeights: true,
      integrate_bins: false,
    },
    realTime: { bufferSize: 120, doseUnit: 'uSv/h' },
    spectrogram: { defaultIntervalS: 1.0, defaultDequeLength: 180, colorMap: 'viridis' },
    logging: { level: 'info', maxLines: 1000 },
    connections: { autoReconnect: true, keepScreenAwake: true },
    workspace: { siMode: false, tabbedSpectrumView: false },
    session: { lastTab: 'spectrum' },
  };
}

export const MOCK_USB_DEVICES: UsbDeviceSummary[] = [
  {
    device_name: '/dev/bus/usb/001/004',
    vendor_id: 0x0a2d,
    product_id: 0x001f,
    product_name: 'ORTEC digiBASE-RH',
  },
  {
    device_name: '/dev/bus/usb/001/005',
    vendor_id: 0x0483,
    product_id: 0xf123,
    product_name: 'RadiaCode-103',
  },
];

export const MOCK_BLE_DEVICES: BleDeviceSummary[] = [
  {
    name: 'RadiaCode-103 #4821',
    address: '52:43:31:30:33:A1',
    rssi: -54,
    isPriority: true,
  },
  {
    name: 'RaySID-0042',
    address: 'D4:2B:90:11:44:7F',
    rssi: -67,
    isPriority: true,
  },
  {
    name: 'Nordic_UART_Sensor',
    address: 'C8:19:4A:02:88:10',
    rssi: -81,
    isPriority: false,
  },
];

export const MOCK_NUCLIDES: NuclideDetailDto[] = [
  {
    id: 'Cs-137',
    displayName: 'Cesium-137',
    symbol: 'Cs',
    atomicNumber: 55,
    massNumber: 137,
    halfLifeS: 9.49e8,
    halfLifeDisplay: '30.08 y',
    citationRef: 'ENSDF / LNHB',
    formattedSummary: 'Cs-137 (t½ = 30.08 y) — primary gamma line at 661.66 keV (85.1%) via Ba-137m.',
    emissions: [
      { parentNuclide: 'Cs-137', energyKev: 661.66, intensityPercent: 85.1, emissionType: 'gamma', origin: 'Ba-137m' },
      { parentNuclide: 'Cs-137', energyKev: 32.19, intensityPercent: 5.6, emissionType: 'x-ray', origin: 'Ba Kα' },
    ],
    daughters: [{ nuclide: 'Ba-137m', decayMode: 'β-', branchingPercent: 94.4 }],
    tracked: true,
    color: '#f59e0b',
  },
  {
    id: 'Co-60',
    displayName: 'Cobalt-60',
    symbol: 'Co',
    atomicNumber: 27,
    massNumber: 60,
    halfLifeS: 1.663e8,
    halfLifeDisplay: '5.27 y',
    citationRef: 'ENSDF / LNHB',
    formattedSummary: 'Co-60 (t½ = 5.27 y) — calibration doublet at 1173.23 keV (99.85%) and 1332.49 keV (99.98%).',
    emissions: [
      { parentNuclide: 'Co-60', energyKev: 1173.23, intensityPercent: 99.85, emissionType: 'gamma', origin: 'Ni-60' },
      { parentNuclide: 'Co-60', energyKev: 1332.49, intensityPercent: 99.98, emissionType: 'gamma', origin: 'Ni-60' },
    ],
    daughters: [{ nuclide: 'Ni-60', decayMode: 'β-', branchingPercent: 100.0 }],
    tracked: true,
    color: '#34d399',
  },
  {
    id: 'K-40',
    displayName: 'Potassium-40',
    symbol: 'K',
    atomicNumber: 19,
    massNumber: 40,
    halfLifeS: 3.94e16,
    halfLifeDisplay: '1.248 Gy',
    citationRef: 'ENSDF / LNHB',
    formattedSummary: 'K-40 (t½ = 1.248 Gy) — primordial natural background line at 1460.82 keV (10.66%).',
    emissions: [
      { parentNuclide: 'K-40', energyKev: 1460.82, intensityPercent: 10.66, emissionType: 'gamma', origin: 'Ar-40' },
    ],
    daughters: [
      { nuclide: 'Ca-40', decayMode: 'β-', branchingPercent: 89.28 },
      { nuclide: 'Ar-40', decayMode: 'EC', branchingPercent: 10.72 },
    ],
    tracked: false,
    color: null,
  },
  {
    id: 'Am-241',
    displayName: 'Americium-241',
    symbol: 'Am',
    atomicNumber: 95,
    massNumber: 241,
    halfLifeS: 1.364e10,
    halfLifeDisplay: '432.6 y',
    citationRef: 'ENSDF / LNHB',
    formattedSummary: 'Am-241 (t½ = 432.6 y) — low-energy gamma at 59.54 keV (35.9%).',
    emissions: [
      { parentNuclide: 'Am-241', energyKev: 59.54, intensityPercent: 35.9, emissionType: 'gamma', origin: 'Np-237' },
      { parentNuclide: 'Am-241', energyKev: 26.34, intensityPercent: 2.27, emissionType: 'gamma', origin: 'Np-237' },
    ],
    daughters: [{ nuclide: 'Np-237', decayMode: 'α', branchingPercent: 100.0 }],
    tracked: false,
    color: null,
  },
  {
    id: 'Ba-133',
    displayName: 'Barium-133',
    symbol: 'Ba',
    atomicNumber: 56,
    massNumber: 133,
    halfLifeS: 3.32e8,
    halfLifeDisplay: '10.55 y',
    citationRef: 'ENSDF / LNHB',
    formattedSummary: 'Ba-133 (t½ = 10.55 y) — multi-line calibration source (81.0, 276.4, 302.9, 356.0, 383.8 keV).',
    emissions: [
      { parentNuclide: 'Ba-133', energyKev: 356.01, intensityPercent: 62.05, emissionType: 'gamma', origin: 'Cs-133' },
      { parentNuclide: 'Ba-133', energyKev: 81.0, intensityPercent: 32.9, emissionType: 'gamma', origin: 'Cs-133' },
      { parentNuclide: 'Ba-133', energyKev: 302.85, intensityPercent: 18.34, emissionType: 'gamma', origin: 'Cs-133' },
      { parentNuclide: 'Ba-133', energyKev: 383.85, intensityPercent: 8.94, emissionType: 'gamma', origin: 'Cs-133' },
    ],
    daughters: [{ nuclide: 'Cs-133', decayMode: 'EC', branchingPercent: 100.0 }],
    tracked: false,
    color: null,
  },
  {
    id: 'Bi-214',
    displayName: 'Bismuth-214',
    symbol: 'Bi',
    atomicNumber: 83,
    massNumber: 214,
    halfLifeS: 1194,
    halfLifeDisplay: '19.9 m',
    citationRef: 'ENSDF / LNHB',
    formattedSummary: 'Bi-214 (t½ = 19.9 m) — U-238 / Ra-226 decay chain progeny (609.3, 1120.3, 1764.5 keV).',
    emissions: [
      { parentNuclide: 'Bi-214', energyKev: 609.31, intensityPercent: 45.49, emissionType: 'gamma', origin: 'Po-214' },
      { parentNuclide: 'Bi-214', energyKev: 1120.29, intensityPercent: 14.92, emissionType: 'gamma', origin: 'Po-214' },
      { parentNuclide: 'Bi-214', energyKev: 1764.49, intensityPercent: 15.3, emissionType: 'gamma', origin: 'Po-214' },
    ],
    daughters: [{ nuclide: 'Po-214', decayMode: 'β-', branchingPercent: 99.98 }],
    tracked: false,
    color: null,
  },
  {
    id: 'Tl-208',
    displayName: 'Thallium-208',
    symbol: 'Tl',
    atomicNumber: 81,
    massNumber: 208,
    halfLifeS: 183.2,
    halfLifeDisplay: '3.05 m',
    citationRef: 'ENSDF / LNHB',
    formattedSummary: 'Tl-208 (t½ = 3.05 m) — Th-232 chain high-energy marker at 2614.51 keV (99.75%) and 583.19 keV.',
    emissions: [
      { parentNuclide: 'Tl-208', energyKev: 2614.51, intensityPercent: 99.75, emissionType: 'gamma', origin: 'Pb-208' },
      { parentNuclide: 'Tl-208', energyKev: 583.19, intensityPercent: 85.0, emissionType: 'gamma', origin: 'Pb-208' },
    ],
    daughters: [{ nuclide: 'Pb-208', decayMode: 'β-', branchingPercent: 100.0 }],
    tracked: false,
    color: null,
  },
  {
    id: 'Na-22',
    displayName: 'Sodium-22',
    symbol: 'Na',
    atomicNumber: 11,
    massNumber: 22,
    halfLifeS: 8.21e7,
    halfLifeDisplay: '2.60 y',
    citationRef: 'ENSDF / LNHB',
    formattedSummary: 'Na-22 (t½ = 2.60 y) — positron emitter with 511.0 keV annihilation and 1274.54 keV (99.94%).',
    emissions: [
      { parentNuclide: 'Na-22', energyKev: 511.0, intensityPercent: 180.7, emissionType: 'annihilation', origin: 'e+e-' },
      { parentNuclide: 'Na-22', energyKev: 1274.54, intensityPercent: 99.94, emissionType: 'gamma', origin: 'Ne-22' },
    ],
    daughters: [{ nuclide: 'Ne-22', decayMode: 'β+/EC', branchingPercent: 100.0 }],
    tracked: false,
    color: null,
  },
];

export const MOCK_DECAY_CHAINS: DecayChainDto[] = [
  { name: 'U-238 (Radium Series)', members: ['U-238', 'Ra-226', 'Pb-214', 'Bi-214'] },
  { name: 'Th-232 (Thorium Series)', members: ['Th-232', 'Ac-228', 'Pb-212', 'Tl-208'] },
  { name: 'Calibration Standards', members: ['Am-241', 'Ba-133', 'Cs-137', 'Co-60', 'Na-22'] },
];

export function createMockLibraryInventory(): LibraryInventoryDto {
  const nowS = Math.floor(Date.now() / 1000);
  return {
    spectra: [
      {
        kind: 'spectrum',
        path: '/library/spectra/cs137_co60_check.n42',
        fileName: 'cs137_co60_check.n42',
        name: 'Cs-137 + Co-60 Check Source',
        remark: 'Lab calibration check, 300s live time',
        instrumentModel: 'RadiaCode-103',
        instrumentId: 'RC103-4821',
        sizeBytes: 42_680,
        modifiedUnixS: nowS - 3600,
      },
      {
        kind: 'spectrum',
        path: '/library/spectra/background_cph_lab.n42',
        fileName: 'background_cph_lab.n42',
        name: 'Background Copenhagen Lab',
        remark: 'Overnight room background (12 h)',
        instrumentModel: 'digiBASE-RH',
        instrumentId: 'DBRH-0192',
        sizeBytes: 51_240,
        modifiedUnixS: nowS - 86_400,
      },
    ],
    spectrograms: [
      {
        kind: 'spectrogram',
        path: '/library/spectrograms/harbor_walk_01.db',
        fileName: 'harbor_walk_01.db',
        name: 'Harbor Walk Survey 01',
        remark: '1 Hz GPS-tagged mobile survey',
        instrumentModel: 'RadiaCode-103',
        instrumentId: 'RC103-4821',
        sizeBytes: 1_248_500,
        modifiedUnixS: nowS - 7200,
      },
    ],
    rois: [
      {
        kind: 'roi',
        path: '/library/rois/standard_check_rois.json',
        fileName: 'standard_check_rois.json',
        name: 'Standard Check ROIs (Cs-137, Co-60, K-40)',
        remark: 'Default 3-ROI calibration template',
        instrumentModel: null,
        instrumentId: null,
        sizeBytes: 3_420,
        modifiedUnixS: nowS - 14_400,
      },
    ],
    uniqueInstruments: [
      {
        kind: 'unique_instrument',
        path: '/library/instruments/unique/RC103-4821.json',
        fileName: 'RC103-4821.json',
        name: 'RadiaCode-103 #4821',
        remark: 'CsI(Tl) 10x10x10 mm field unit',
        instrumentModel: 'RadiaCode-103',
        instrumentId: 'RC103-4821',
        sizeBytes: 1_840,
        modifiedUnixS: nowS - 86_400 * 3,
      },
      {
        kind: 'unique_instrument',
        path: '/library/instruments/unique/DBRH-0192.json',
        fileName: 'DBRH-0192.json',
        name: 'digiBASE-RH #0192',
        remark: '2x2" NaI(Tl) HV=850V',
        instrumentModel: 'digiBASE-RH',
        instrumentId: 'DBRH-0192',
        sizeBytes: 2_110,
        modifiedUnixS: nowS - 86_400 * 7,
      },
    ],
    genericInstruments: [
      {
        kind: 'generic_instrument',
        path: '/library/instruments/generic/NaI_2x2.json',
        fileName: 'NaI_2x2.json',
        name: 'Generic 2x2 NaI(Tl)',
        remark: 'Standard 7% FWHM @ 662 keV reference',
        instrumentModel: 'NaI(Tl) 2x2',
        instrumentId: null,
        sizeBytes: 1_120,
        modifiedUnixS: nowS - 86_400 * 30,
      },
    ],
  };
}

export const MOCK_PMTILES_FILES: LocalPmtilesFile[] = [
  { name: 'copenhagen-sample.pmtiles', size_bytes: 2_458_624 },
];

export function createMockTrackPoints(): TrackPointDto[] {
  const baseTs = Date.now() / 1000 - 120;
  const pts: TrackPointDto[] = [];
  for (let i = 0; i < 24; i++) {
    const t = i / 23;
    const lat = 55.6752 + t * 0.0022 + Math.sin(t * Math.PI * 2) * 0.0003;
    const lon = 12.5668 + t * 0.0031;
    const hotspot = Math.exp(-Math.pow((i - 14) / 2.5, 2));
    pts.push({
      timestamp: baseTs + i * 5,
      latitude: lat,
      longitude: lon,
      countRate: Number((22 + hotspot * 95 + (i % 3) * 1.4).toFixed(2)),
      doseRate: Number((0.105 + hotspot * 0.42).toFixed(4)),
      roiCounts: {
        'Cs-137': Number((3 + hotspot * 42).toFixed(1)),
        'K-40': Number((4.5 + (i % 2) * 0.8).toFixed(1)),
      },
    });
  }
  return pts;
}

export const MOCK_DOC_TOPICS: DocTopicDto[] = [
  { id: 'getting-started', title: 'Getting Started (Mobile)', category: 'Guide' },
  { id: 'roi-fitting', title: 'ROI Fitting & Peak Search', category: 'Analysis' },
  { id: 'energy-calibration', title: 'Polynomial Energy Calibration', category: 'Calibration' },
  { id: 'offline-maps', title: 'Offline PMTiles & Field Mapping', category: 'Mapping' },
];

export const MOCK_DOCS_MARKDOWN: Record<string, string> = {
  'getting-started': `# Getting Started with LuRaCs Mobile

LuRaCs Mobile brings real-time gamma spectrometry, waterfall spectrograms, ground measurements, and offline radiation mapping to Android and desktop browsers.

## Quick Workflow
1. Open **Connections** to attach a BLE (RadiaCode / RaySID) or USB-OTG (digiBASE-RH / RadiaCode) detector.
2. Tap **Start** in the top bar to begin live acquisition.
3. Inspect peaks in **Spectrum**, monitor time evolution in **Spectrogram**, or switch to **SI Mode** for simplified **Measure + Map** field operation.
`,
  'roi-fitting': `# ROI Fitting & Peak Search

- **Add ROI**: Drag or tap on a peak to create a Region of Interest.
- **Gaussian + Linear Background**: ROIs compute net counts, FWHM, centroid \`μ\`, and peak area with uncertainty estimates.
- **Peak Search**: Runs multiscale significance detection and optionally populates ROIs automatically.
- **Auto-Match**: Matches fitted centroids against the bundled nuclide library.
`,
  'energy-calibration': `# Polynomial Energy Calibration

Select 2 or more known reference photopeaks (e.g., **Cs-137** at \`661.66 keV\`, **Co-60** at \`1173.23\` and \`1332.49 keV\`, **K-40** at \`1460.82 keV\`), choose polynomial degree \`1..3\`, preview residuals, and apply to the active spectrum or attached instrument.
`,
  'offline-maps': `# Offline PMTiles & Field Mapping

Import \`.pmtiles\` basemaps via Android Storage Access Framework (SAF). Maps are served locally over the \`pmtiles-local://\` protocol with HTTP byte-range streaming for zero-network field surveys.
`,
};

export const MOCK_BIBLIOGRAPHY_MARKDOWN = `# References & Nuclear Data Sources

- **ENSDF** — Evaluated Nuclear Structure Data File, National Nuclear Data Center (NNDC), Brookhaven National Laboratory.
- **LNHB / DDEP** — Laboratoire National Henri Becquerel Decay Data Evaluation Project.
- **ANSI/IEEE N42.42** — Standard Data Format for Radiation Detectors Used for Homeland Security.
`;
