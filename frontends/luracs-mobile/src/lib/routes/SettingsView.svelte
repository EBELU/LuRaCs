<script lang="ts">
  import {
    Activity,
    Check,
    Cpu,
    Database,
    FileInput,
    History,
    Layers,
    LineChart,
    Link2,
    Loader2,
    MapPin,
    Palette,
    Radio,
    RotateCcw,
    Save,
    ScrollText,
    Settings,
    Sliders,
    X,
  } from '@lucide/svelte';
  import type { JsonObject, SettingsDto, SettingsPatchEntryDto } from '$lib/bridge';
  import { appStore, devicesStore } from '$lib/stores';
  import { NumericStepper } from '$lib/ui';
  import DeviceSettingsPanel from './DeviceSettingsPanel.svelte';

  interface Props {
    onClose?: () => void;
  }

  let { onClose }: Props = $props();
  let selectedDeviceName = $state<string | null>(null);

  type SettingsCategoryKey = keyof SettingsDto;

  interface CategoryMeta {
    key: SettingsCategoryKey;
    label: string;
    description: string;
  }

  const CATEGORIES: readonly CategoryMeta[] = [
    {
      key: 'theme',
      label: 'Theme & Palette',
      description: 'App appearance, live themes, plot color palettes, and typography.',
    },
    {
      key: 'plotting',
      label: 'Plotting',
      description: 'Spectrum line rendering, axes, grids, fit curves, and view layout.',
    },
    {
      key: 'importing',
      label: 'Importing',
      description: 'Automatic ROI, instrument, and calibration handling on file import.',
    },
    {
      key: 'scanning',
      label: 'Acquisition',
      description: 'Acquisition update loop timing and Bluetooth / device scan durations.',
    },
    {
      key: 'gps',
      label: 'GPS & Map',
      description: 'Location provider, sampling rate, map point opacity, and track logging.',
    },
    {
      key: 'optimizer',
      label: 'Peak Fitting',
      description: 'Peak-fit optimizer iterations, tolerance, weighting, and default models.',
    },
    {
      key: 'realTime',
      label: 'Real-Time',
      description: 'Rolling buffer length and display units for live CPS / dose-rate readouts.',
    },
    {
      key: 'spectrogram',
      label: 'Spectrogram',
      description: 'Waterfall history depth, save interval, ROI overlay duration, and colormap.',
    },
    {
      key: 'logging',
      label: 'Logging',
      description: 'Log verbosity, in-memory ring buffer depth, and file / console outputs.',
    },
    {
      key: 'connections',
      label: 'Connections',
      description: 'Auto-reconnect behavior, screen wake lock, and recent device history.',
    },
    {
      key: 'workspace',
      label: 'Workspace',
      description: 'SI simplified field mode, tabbed spectrum layout, and saved session state.',
    },
    {
      key: 'session',
      label: 'Session',
      description: 'Last-used network endpoint, map URL, and recent file history.',
    },
  ];

  interface ColorSchemeOption {
    value: string;
    label: string;
    description: string;
    swatches: readonly string[];
  }

  const COLOR_SCHEMES: readonly ColorSchemeOption[] = [
    {
      value: 'Catppuccin',
      label: 'Catppuccin',
      description: 'Vibrant pastel series palette',
      swatches: ['#1e66f5', '#fe640b', '#40a02b', '#e64553', '#8839ef', '#179299'],
    },
    {
      value: 'Mpl',
      label: 'Matplotlib (Tab10)',
      description: 'Classic scientific plot colors',
      swatches: ['#1f77b4', '#ff7f0e', '#2ca02c', '#d62728', '#9467bd', '#8c564b'],
    },
    {
      value: 'LibreOffice',
      label: 'LibreOffice',
      description: 'High-contrast chart preset',
      swatches: ['#004586', '#ff420e', '#ffd320', '#579d1c', '#7e0021', '#83caff'],
    },
  ];

  interface ThemeSwatchPreview {
    bg: string;
    surface: string;
    accent: string;
    text: string;
    series: readonly string[];
  }

  const KNOWN_THEME_SWATCHES: Record<string, ThemeSwatchPreview> = {
    luracs_dark: {
      bg: '#0b0f17',
      surface: '#111827',
      accent: '#38bdf8',
      text: '#f1f5f9',
      series: ['#38bdf8', '#f59e0b', '#34d399', '#c084fc'],
    },
    luracs_light: {
      bg: '#f8fafc',
      surface: '#ffffff',
      accent: '#0284c7',
      text: '#0f172a',
      series: ['#0284c7', '#d97706', '#059669', '#7c3aed'],
    },
    nord_dark: {
      bg: '#2e3440',
      surface: '#3b4252',
      accent: '#88c0d0',
      text: '#eceff4',
      series: ['#88c0d0', '#ebcb8b', '#a3be8c', '#b48ead'],
    },
    catppuccin_mocha: {
      bg: '#1e1e2e',
      surface: '#181825',
      accent: '#89b4fa',
      text: '#cdd6f4',
      series: ['#89b4fa', '#fab387', '#a6e3a1', '#cba6f7'],
    },
    catppuccin_latte: {
      bg: '#eff1f5',
      surface: '#e6e9ef',
      accent: '#1e66f5',
      text: '#4c4f69',
      series: ['#1e66f5', '#fe640b', '#40a02b', '#8839ef'],
    },
    catppuccin_frappe: {
      bg: '#303446',
      surface: '#292c3c',
      accent: '#8caaee',
      text: '#c6d0f5',
      series: ['#8caaee', '#ef9f76', '#a6d189', '#ca9ee6'],
    },
    catppuccin_macchiato: {
      bg: '#24273a',
      surface: '#1e2030',
      accent: '#8aadf4',
      text: '#cad3f5',
      series: ['#8aadf4', '#f5a97f', '#a6da95', '#c6a0f6'],
    },
    high_contrast_dark: {
      bg: '#000000',
      surface: '#0a0a0a',
      accent: '#00e5ff',
      text: '#ffffff',
      series: ['#00e5ff', '#ffd60a', '#00e676', '#ff6bff'],
    },
    solarized_light: {
      bg: '#fdf6e3',
      surface: '#eee8d5',
      accent: '#268bd2',
      text: '#073642',
      series: ['#268bd2', '#cb4b16', '#859900', '#6c71c4'],
    },
    solarized_dark: {
      bg: '#002b36',
      surface: '#073642',
      accent: '#268bd2',
      text: '#eee8d5',
      series: ['#268bd2', '#cb4b16', '#859900', '#6c71c4'],
    },
  };

  interface FieldMeta {
    label: string;
    description?: string;
    unit?: string;
    min?: number;
    max?: number;
    step?: number;
    precision?: number;
    options?: ReadonlyArray<{ value: string; label: string }>;
    defaultValue?: unknown;
    hidden?: boolean;
  }

  const FIELD_METADATA: Record<string, FieldMeta> = {
    // Theme (Rust + Mock)
    'theme.name': {
      label: 'Active Theme',
      defaultValue: 'luracs_dark',
      hidden: true,
    },
    'theme.variant': {
      label: 'Theme Variant',
      defaultValue: 'dark',
      hidden: true,
    },
    'theme.color_rotator_scheme': {
      label: 'Plot Color Palette',
      description: 'Color palette used when rotating spectrum and ROI series.',
      defaultValue: 'Catppuccin',
      hidden: true,
    },
    'theme.font_size': {
      label: 'Base Font Size',
      description: 'Preferred UI and plot label font size.',
      unit: 'pt',
      min: 8,
      max: 24,
      step: 1,
      precision: 0,
      defaultValue: 10,
    },

    // Plotting (Rust)
    'plotting.pen': {
      label: 'Draw Spectrum Outline',
      description: 'Render spectrum trace stroke line.',
      defaultValue: true,
    },
    'plotting.brush': {
      label: 'Fill Under Curve',
      description: 'Shade the area beneath plotted spectra.',
      defaultValue: false,
    },
    'plotting.energy_max': {
      label: 'Default Max Energy',
      description: 'Upper bound on the spectrum energy axis.',
      unit: 'keV',
      min: 100,
      max: 20000,
      step: 100,
      precision: 0,
      defaultValue: 3000,
    },
    'plotting.tabbed_spectrum_view': {
      label: 'Tabbed Spectrum View',
      description: 'Show individual spectra in tabs instead of stacked.',
      defaultValue: false,
    },
    // Plotting (Mock)
    'plotting.logScale': {
      label: 'Logarithmic Y-Axis',
      description: 'Use logarithmic count scale on spectrum plots by default.',
      defaultValue: false,
    },
    'plotting.lineWidth': {
      label: 'Trace Line Width',
      description: 'Stroke thickness for plotted spectrum curves.',
      unit: 'px',
      min: 0.5,
      max: 5,
      step: 0.25,
      precision: 2,
      defaultValue: 1.5,
    },
    'plotting.showGrid': {
      label: 'Show Plot Grid',
      description: 'Display background gridlines on charts.',
      defaultValue: true,
    },
    'plotting.showFitCurves': {
      label: 'Show ROI Fit Curves',
      description: 'Overlay fitted Gaussian and background curves on spectra.',
      defaultValue: true,
    },
    'plotting.showNuclideLines': {
      label: 'Show Nuclide Lines',
      description: 'Display tracked nuclide reference energy markers.',
      defaultValue: true,
    },

    // Importing (Rust + Mock)
    'importing.load_rois': {
      label: 'Import ROIs',
      description: 'Automatically load Regions of Interest bundled with imported spectra.',
      defaultValue: true,
    },
    'importing.load_instrument': {
      label: 'Import Instrument Metadata',
      description: 'Attach instrument details from imported spectrum files.',
      defaultValue: true,
    },
    'importing.load_calibration': {
      label: 'Import Energy Calibration',
      description: 'Apply embedded polynomial calibration when loading files.',
      defaultValue: true,
    },
    'importing.autoCalibrate': {
      label: 'Auto-Apply Calibration',
      description: 'Automatically apply embedded energy calibration on import.',
      defaultValue: true,
    },
    'importing.defaultFormat': {
      label: 'Default Export Format',
      description: 'Preferred spectrum serialization format.',
      options: [
        { value: 'n42', label: 'ANSI N42.42 (.n42)' },
        { value: 'spe', label: 'IAEA SPE (.spe)' },
        { value: 'csv', label: 'CSV (.csv)' },
        { value: 'xlsx', label: 'Excel (.xlsx)' },
      ],
      defaultValue: 'n42',
    },

    // Scanning / Acquisition (Rust + Mock)
    'scanning.update_loop_delay_s': {
      label: 'Acquisition Loop Delay',
      description: 'Interval between live detector polling cycles.',
      unit: 's',
      min: 0.1,
      max: 10,
      step: 0.1,
      precision: 1,
      defaultValue: 1.0,
    },
    'scanning.spectrum_update_delay_s': {
      label: 'Spectrum Refresh Delay',
      description: 'Interval between live spectrum histogram fetches.',
      unit: 's',
      min: 0.1,
      max: 10,
      step: 0.1,
      precision: 1,
      defaultValue: 1.0,
    },
    'scanning.ui_scan_length': {
      label: 'UI Scan Duration',
      description: 'Bluetooth discovery duration when scanning interactively.',
      unit: 's',
      min: 1,
      max: 30,
      step: 1,
      precision: 0,
      defaultValue: 5,
    },
    'scanning.headless_scan_length': {
      label: 'Background Scan Duration',
      description: 'Bluetooth discovery duration during automated reconnects.',
      unit: 's',
      min: 1,
      max: 20,
      step: 1,
      precision: 0,
      defaultValue: 2,
    },
    'scanning.bleDurationMs': {
      label: 'BLE Scan Duration',
      description: 'Duration of Bluetooth LE device discovery scans.',
      unit: 'ms',
      min: 1000,
      max: 15000,
      step: 500,
      precision: 0,
      defaultValue: 3000,
    },
    'scanning.autoConnectPriority': {
      label: 'Auto-Connect Priority Detectors',
      description: 'Automatically connect recognized RadiaCode / RaySID detectors when discovered.',
      defaultValue: true,
    },

    // GPS & Map (Rust + Mock)
    'gps.sample_frequency': {
      label: 'GPS Sample Frequency',
      description: 'Target polling frequency for GPS fix ingestion.',
      unit: 'Hz',
      min: 0.2,
      max: 20,
      step: 0.5,
      precision: 1,
      defaultValue: 5.0,
    },
    'gps.point_alpha': {
      label: 'Map Point Opacity',
      description: 'Alpha channel (0–255) for plotted radiation track markers.',
      min: 10,
      max: 255,
      step: 5,
      precision: 0,
      defaultValue: 255,
    },
    'gps.move_to_current_max_rate_s': {
      label: 'Auto-Follow Recenter Interval',
      description: 'Minimum interval between map camera recenter updates.',
      unit: 's',
      min: 0.2,
      max: 30,
      step: 0.2,
      precision: 1,
      defaultValue: 1.0,
    },
    'gps.save_extra_gps_data': {
      label: 'Record Extended GPS Data',
      description: 'Include altitude, speed, and course columns in survey logs.',
      defaultValue: false,
    },
    'gps.save_extra_measurement_time_data': {
      label: 'Record Extra Timing Data',
      description: 'Store live-time and real-time timestamps per track point.',
      defaultValue: false,
    },
    'gps.useAndroidGps': {
      label: 'Use Android Location Provider',
      description: 'Stream live fixes from the device GPS sensor.',
      defaultValue: true,
    },
    'gps.updateIntervalMs': {
      label: 'GPS Update Interval',
      description: 'Minimum interval between Android location updates.',
      unit: 'ms',
      min: 250,
      max: 10000,
      step: 250,
      precision: 0,
      defaultValue: 1000,
    },

    // Optimizer / Peak Fitting (Rust + Mock)
    'optimizer.max_iter': {
      label: 'Max Optimizer Iterations',
      description: 'Upper iteration cap for nonlinear Levenberg-Marquardt peak fitting.',
      min: 10,
      max: 2000,
      step: 25,
      precision: 0,
      defaultValue: 250,
    },
    'optimizer.tolerance': {
      label: 'Convergence Tolerance',
      description: 'Relative cost tolerance for stopping peak-fit optimization.',
      min: 0.0000001,
      max: 0.01,
      step: 0.000001,
      precision: 6,
      defaultValue: 0.000001,
    },
    'optimizer.use_chi2_weight': {
      label: 'Chi-Squared Poisson Weighting',
      description: 'Weight peak-fit residuals by 1/√N counting statistics.',
      defaultValue: true,
    },
    'optimizer.integrate_bins': {
      label: 'Finite-Bin Quadrature',
      description:
        'Integrate peak models across bin widths via 5-point Gauss–Legendre quadrature.',
      defaultValue: false,
    },
    'optimizer.defaultFitType': {
      label: 'Default Peak Fit Model',
      description: 'Default peak shape assigned to newly created ROIs.',
      options: [
        { value: 'Gaussian', label: 'Gaussian' },
        { value: 'SkewedGaussian', label: 'Skewed Gaussian' },
        { value: 'Voigt', label: 'Voigt' },
        { value: 'CrystalBall', label: 'Crystal Ball' },
        { value: 'Hypermet', label: 'Hypermet (HPGe)' },
        { value: 'None', label: 'None (Raw Counts)' },
      ],
      defaultValue: 'Gaussian',
    },
    'optimizer.defaultBkgType': {
      label: 'Default Background Model',
      description: 'Baseline estimator subtracted under fitted peaks.',
      options: [
        { value: 'Linear', label: 'Linear' },
        { value: 'Step', label: 'Step' },
        { value: 'Constant', label: 'Constant' },
        { value: 'None', label: 'None' },
      ],
      defaultValue: 'Linear',
    },
    'optimizer.poissonWeights': {
      label: 'Poisson Variance Weighting',
      description: 'Use Poisson counting variance during ROI peak fitting.',
      defaultValue: true,
    },

    // Real-Time (Rust + Mock)
    'realTime.values_buffer_length': {
      label: 'Rolling History Length',
      description: 'Number of samples retained for live CPS and dose-rate sparklines.',
      unit: 'pts',
      min: 10,
      max: 600,
      step: 10,
      precision: 0,
      defaultValue: 60,
    },
    'realTime.bufferSize': {
      label: 'Live Buffer Size',
      description: 'Number of samples retained in real-time rate history.',
      unit: 'pts',
      min: 10,
      max: 600,
      step: 10,
      precision: 0,
      defaultValue: 120,
    },
    'realTime.doseUnit': {
      label: 'Dose Rate Unit',
      description: 'Display unit for ambient dose equivalent rate.',
      options: [
        { value: 'uSv/h', label: 'µSv/h' },
        { value: 'nSv/h', label: 'nSv/h' },
        { value: 'mSv/h', label: 'mSv/h' },
        { value: 'uR/h', label: 'µR/h' },
      ],
      defaultValue: 'uSv/h',
    },

    // Spectrogram (Rust + Mock)
    'spectrogram.history_length': {
      label: 'Waterfall History Depth',
      description: 'Maximum acquisition rows kept in the spectrogram ring buffer.',
      unit: 'rows',
      min: 32,
      max: 2048,
      step: 32,
      precision: 0,
      defaultValue: 256,
    },
    'spectrogram.roi_display_duration_s': {
      label: 'ROI Overlay Duration',
      description: 'Time window for spectrogram ROI count-rate trend traces.',
      unit: 's',
      min: 10,
      max: 3600,
      step: 10,
      precision: 0,
      defaultValue: 60,
    },
    'spectrogram.defaultIntervalS': {
      label: 'Default Row Interval',
      description: 'Integration period per waterfall row when starting a spectrogram.',
      unit: 's',
      min: 0.5,
      max: 60,
      step: 0.5,
      precision: 1,
      defaultValue: 1.0,
    },
    'spectrogram.defaultDequeLength': {
      label: 'Default Deque Length',
      description: 'Number of rows visible in the live waterfall window.',
      unit: 'rows',
      min: 30,
      max: 1000,
      step: 30,
      precision: 0,
      defaultValue: 180,
    },
    'spectrogram.colorMap': {
      label: 'Waterfall Color Map',
      description: 'Perceptual color ramp used to render spectrogram intensity.',
      options: [
        { value: 'viridis', label: 'Viridis' },
        { value: 'inferno', label: 'Inferno' },
        { value: 'magma', label: 'Magma' },
        { value: 'plasma', label: 'Plasma' },
        { value: 'turbo', label: 'Turbo' },
      ],
      defaultValue: 'viridis',
    },

    // Logging (Rust + Mock)
    'logging.verbose_calculations': {
      label: 'Verbose Fit Calculations',
      description: 'Emit detailed per-step diagnostics during peak-fit and calibration runs.',
      defaultValue: true,
    },
    'logging.buffer_length': {
      label: 'Log Buffer Capacity',
      description: 'Maximum number of formatted log lines kept in memory.',
      unit: 'lines',
      min: 100,
      max: 10000,
      step: 128,
      precision: 0,
      defaultValue: 1024,
    },
    'logging.catch_exceptions': {
      label: 'Catch Unhandled Panics',
      description: 'Capture unexpected runtime faults into the system log buffer.',
      defaultValue: true,
    },
    'logging.write_to_file': {
      label: 'Write Logs to File',
      description: 'Persist system log stream to the app storage directory.',
      defaultValue: false,
    },
    'logging.write_to_console': {
      label: 'Write Logs to Console',
      description: 'Mirror log entries to stdout / Android logcat.',
      defaultValue: false,
    },
    'logging.level': {
      label: 'Minimum Log Level',
      description: 'Filter verbosity for captured diagnostic messages.',
      options: [
        { value: 'error', label: 'ERROR' },
        { value: 'warn', label: 'WARN' },
        { value: 'info', label: 'INFO' },
        { value: 'debug', label: 'DEBUG' },
        { value: 'trace', label: 'TRACE' },
      ],
      defaultValue: 'info',
    },
    'logging.maxLines': {
      label: 'Max Buffered Lines',
      description: 'Maximum number of lines stored in the live log viewer.',
      unit: 'lines',
      min: 100,
      max: 10000,
      step: 100,
      precision: 0,
      defaultValue: 1000,
    },

    // Connections (Rust + Mock)
    'connections.autoReconnect': {
      label: 'Auto-Reconnect Detectors',
      description: 'Attempt to re-establish dropped BLE or network detector links.',
      defaultValue: true,
    },
    'connections.keepScreenAwake': {
      label: 'Keep Screen Awake',
      description: 'Prevent display sleep while active acquisition is running.',
      defaultValue: true,
    },
    'connections.recent': {
      label: 'Recent Connections',
      description: 'Recently paired BLE or network detector addresses.',
      defaultValue: [],
    },

    // Workspace (Rust + Mock)
    'workspace.siMode': {
      label: 'SI Field Mode',
      description: 'Simplified high-contrast Measure + Map interface for field surveys.',
      defaultValue: false,
    },
    'workspace.tabbedSpectrumView': {
      label: 'Tabbed Spectrum View',
      description: 'Display loaded spectra as selectable tabs instead of stacked.',
      defaultValue: false,
    },

    // Session (Rust + Mock)
    'session.last_map_url': {
      label: 'Last Map Style / Tile URL',
      description: 'Most recently used map tile or style endpoint.',
      defaultValue: '',
    },
    'session.last_deconv_response_file': {
      label: 'Last Deconvolution Response File',
      description: 'Path to the last detector response matrix used.',
      defaultValue: '',
    },
    'session.last_network_ip': {
      label: 'Last Network Detector IP',
      description: 'Most recently connected TCP / network detector address.',
      defaultValue: '',
    },
    'session.recent_files': {
      label: 'Recent Files',
      description: 'Recently opened spectrum and spectrogram paths.',
      defaultValue: [],
    },
    'session.lastTab': {
      label: 'Startup Tab',
      description: 'Default workspace tab opened when launching LuRaCs Mobile.',
      options: [
        { value: 'spectrum', label: 'Spectrum' },
        { value: 'spectrogram', label: 'Spectrogram' },
        { value: 'measure', label: 'Measure' },
        { value: 'map', label: 'Map' },
        { value: 'library', label: 'Data Library' },
      ],
      defaultValue: 'spectrum',
    },
  };

  function cloneSettings(src: SettingsDto): SettingsDto {
    return JSON.parse(JSON.stringify(src)) as SettingsDto;
  }

  function deepEqual(a: unknown, b: unknown): boolean {
    return JSON.stringify(a) === JSON.stringify(b);
  }

  function humanizeField(field: string): string {
    return field
      .replace(/_/g, ' ')
      .replace(/([a-z0-9])([A-Z])/g, '$1 $2')
      .replace(/\b\w/g, (ch) => ch.toUpperCase());
  }

  function getFieldMeta(category: SettingsCategoryKey, field: string): FieldMeta {
    return (
      FIELD_METADATA[`${category}.${field}`] ?? {
        label: humanizeField(field),
      }
    );
  }

  function getThemeSwatches(themeName: string, variant: string): ThemeSwatchPreview {
    if (appStore.theme?.name === themeName) {
      return {
        bg: appStore.theme.background,
        surface: appStore.theme.surface,
        accent: appStore.theme.accent,
        text: appStore.theme.text,
        series: appStore.theme.plotSeries.slice(0, 4),
      };
    }
    const key = themeName.toLowerCase();
    if (KNOWN_THEME_SWATCHES[key]) {
      return KNOWN_THEME_SWATCHES[key];
    }
    return variant === 'light'
      ? {
          bg: '#f8fafc',
          surface: '#ffffff',
          accent: '#0284c7',
          text: '#0f172a',
          series: ['#0284c7', '#d97706', '#059669', '#7c3aed'],
        }
      : {
          bg: '#0f172a',
          surface: '#1e293b',
          accent: '#38bdf8',
          text: '#f1f5f9',
          series: ['#38bdf8', '#f59e0b', '#34d399', '#c084fc'],
        };
  }

  function closeView(): void {
    if (onClose) {
      onClose();
    } else {
      appStore.closeSheet();
    }
  }

  let activeCategory = $state<SettingsCategoryKey>('theme');
  let baseline = $state<SettingsDto | null>(appStore.settings ? cloneSettings(appStore.settings) : null);
  let draft = $state<SettingsDto | null>(appStore.settings ? cloneSettings(appStore.settings) : null);
  let loading = $state(!appStore.settings);
  let loadError = $state<string | null>(null);
  let saving = $state(false);
  let switchingTheme = $state<string | null>(null);

  // Local fallback for ColorScheme when running in mock mode without color_rotator_scheme field
  let fallbackColorScheme = $state('Catppuccin');

  $effect(() => {
    let cancelled = false;
    async function bootstrap(): Promise<void> {
      try {
        const tasks: Promise<unknown>[] = [];
        if (appStore.themes.length === 0) {
          tasks.push(appStore.loadThemes());
        }
        if (!appStore.settings) {
          loading = true;
          tasks.push(appStore.refreshSettings());
        }
        await Promise.all(tasks);
        if (!cancelled && appStore.settings && !draft) {
          baseline = cloneSettings(appStore.settings);
          draft = cloneSettings(appStore.settings);
        }
      } catch (err) {
        if (!cancelled) {
          loadError = err instanceof Error ? err.message : 'Failed to load settings';
        }
      } finally {
        if (!cancelled) {
          loading = false;
        }
      }
    }
    void bootstrap();
    return () => {
      cancelled = true;
    };
  });

  const dirtyPatches = $derived.by((): SettingsPatchEntryDto[] => {
    if (!draft || !baseline) return [];
    const patches: SettingsPatchEntryDto[] = [];
    for (const cat of CATEGORIES) {
      const dObj = draft[cat.key] as JsonObject | undefined;
      const bObj = baseline[cat.key] as JsonObject | undefined;
      if (!dObj || !bObj) continue;
      const keys = new Set([...Object.keys(bObj), ...Object.keys(dObj)]);
      for (const field of keys) {
        if (!deepEqual(dObj[field], bObj[field])) {
          patches.push({
            category: cat.key,
            field,
            value: dObj[field],
          });
        }
      }
    }
    return patches;
  });

  const dirtyCategories = $derived.by(() => {
    const set = new Set<SettingsCategoryKey>();
    for (const p of dirtyPatches) {
      set.add(p.category as SettingsCategoryKey);
    }
    return set;
  });

  const isDirty = $derived(dirtyPatches.length > 0);

  const activeCategoryMeta = $derived(
    CATEGORIES.find((c) => c.key === activeCategory) ?? CATEGORIES[0],
  );

  const activeFields = $derived.by((): Array<{ field: string; value: unknown; meta: FieldMeta }> => {
    if (!draft) return [];
    const obj = draft[activeCategory] as JsonObject | undefined;
    if (!obj) return [];
    return Object.entries(obj)
      .map(([field, value]) => ({
        field,
        value,
        meta: getFieldMeta(activeCategory, field),
      }))
      .filter((entry) => !entry.meta.hidden);
  });

  const activeColorScheme = $derived.by((): string => {
    const raw = draft?.theme?.color_rotator_scheme;
    if (typeof raw === 'string' && raw.length > 0) {
      const low = raw.toLowerCase();
      if (low === 'mpl' || low === 'matplotlib') return 'Mpl';
      if (low === 'lo' || low === 'libreoffice') return 'LibreOffice';
      if (low.startsWith('catppuccin')) return 'Catppuccin';
      return raw;
    }
    return fallbackColorScheme;
  });

  function updateDraftField(category: SettingsCategoryKey, field: string, value: unknown): void {
    if (!draft) return;
    draft = {
      ...draft,
      [category]: {
        ...draft[category],
        [field]: value,
      },
    };
  }

  async function selectThemeLive(name: string): Promise<void> {
    if (switchingTheme) return;
    switchingTheme = name;
    try {
      const tokens = await appStore.selectTheme(name);
      if (draft && baseline) {
        draft = {
          ...draft,
          theme: {
            ...draft.theme,
            name: tokens.name,
            ...('variant' in draft.theme ? { variant: tokens.variant } : {}),
          },
        };
        baseline = {
          ...baseline,
          theme: {
            ...baseline.theme,
            name: tokens.name,
            ...('variant' in baseline.theme ? { variant: tokens.variant } : {}),
          },
        };
      }
      appStore.pushToast(`Switched theme to ${tokens.displayName}`, 'success', 'Theme');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to switch theme',
        'error',
        'Theme',
      );
    } finally {
      switchingTheme = null;
    }
  }

  function selectColorScheme(scheme: string): void {
    fallbackColorScheme = scheme;
    if (draft) {
      updateDraftField('theme', 'color_rotator_scheme', scheme);
    }
  }

  async function saveSettings(): Promise<void> {
    if (!isDirty || saving) return;
    saving = true;
    try {
      const patchesToApply = dirtyPatches;
      const updated = await appStore.patchSettings(patchesToApply);
      baseline = cloneSettings(updated);
      draft = cloneSettings(updated);

      const siPatch = patchesToApply.find(
        (p) => p.category === 'workspace' && p.field === 'siMode' && typeof p.value === 'boolean',
      );
      if (siPatch && typeof siPatch.value === 'boolean') {
        appStore.setSiMode(siPatch.value);
      }

      appStore.pushToast(
        `Saved ${patchesToApply.length} setting${patchesToApply.length === 1 ? '' : 's'}`,
        'success',
        'Settings',
      );
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to save settings',
        'error',
        'Settings',
      );
    } finally {
      saving = false;
    }
  }

  async function handleResetDefaults(): Promise<void> {
    if (!draft || !baseline) return;
    const accepted = await appStore.confirm({
      title: 'Reset to Defaults',
      message:
        'Restore all LuRaCs settings to their factory default values? Unsaved edits will be discarded.',
      confirmLabel: 'Reset Defaults',
      cancelLabel: 'Cancel',
      destructive: true,
    });
    if (!accepted) return;

    const resetPatches: SettingsPatchEntryDto[] = [];
    const nextDraft = cloneSettings(draft);

    for (const cat of CATEGORIES) {
      const obj = nextDraft[cat.key];
      if (!obj) continue;
      for (const field of Object.keys(obj)) {
        const meta = getFieldMeta(cat.key, field);
        if (meta.defaultValue !== undefined) {
          const defVal = JSON.parse(JSON.stringify(meta.defaultValue));
          obj[field] = defVal;
          if (!deepEqual(baseline[cat.key]?.[field], defVal)) {
            resetPatches.push({ category: cat.key, field, value: defVal });
          }
        }
      }
    }

    if (resetPatches.length === 0) {
      draft = cloneSettings(baseline);
      appStore.pushToast('Settings are already at default values', 'info', 'Settings');
      return;
    }

    saving = true;
    try {
      const updated = await appStore.patchSettings(resetPatches);
      baseline = cloneSettings(updated);
      draft = cloneSettings(updated);
      if (typeof updated.workspace?.siMode === 'boolean') {
        appStore.setSiMode(updated.workspace.siMode);
      }
      if (typeof updated.theme?.name === 'string') {
        try {
          await appStore.selectTheme(updated.theme.name);
        } catch {
          // Theme may already be active or handled by update_settings
        }
      }
      appStore.pushToast('Restored default settings', 'success', 'Settings');
    } catch (err) {
      draft = nextDraft;
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to reset defaults',
        'error',
        'Settings',
      );
    } finally {
      saving = false;
    }
  }

  async function handleClose(): Promise<void> {
    if (isDirty) {
      const discard = await appStore.confirm({
        title: 'Discard Unsaved Changes?',
        message: `You have ${dirtyPatches.length} unsaved setting change${dirtyPatches.length === 1 ? '' : 's'}. Close without saving?`,
        confirmLabel: 'Discard',
        cancelLabel: 'Keep Editing',
        destructive: true,
      });
      if (!discard) return;
    }
    closeView();
  }

  function handleKeyDown(event: KeyboardEvent): void {
    if (event.key === 'Escape' && !appStore.confirmModal) {
      void handleClose();
    }
  }
</script>

<svelte:window onkeydown={handleKeyDown} />

<div class="flex h-full min-h-0 flex-col bg-[var(--bg)] text-[var(--text)]">
  <!-- Header -->
  <header
    class="safe-top flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-[var(--border)] bg-[var(--surface)] px-3 py-2.5 sm:px-4"
  >
    <div class="flex min-w-0 items-center gap-2.5">
      <div
        class="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-[var(--accent)]/15 text-[var(--accent)]"
      >
        <Settings class="h-5 w-5" />
      </div>
      <div class="min-w-0">
        <div class="flex items-center gap-2">
          <h1 class="truncate text-base font-semibold text-[var(--text)]">Settings</h1>
          {#if isDirty}
            <span
              class="rounded-full bg-[var(--warning)]/20 px-2 py-0.5 text-[10px] font-semibold text-[var(--warning)]"
            >
              {dirtyPatches.length} unsaved
            </span>
          {/if}
        </div>
        <p class="truncate text-xs text-[var(--text-muted)]">
          LuRaCs Mobile v{appStore.version} · {appStore.platform}
        </p>
      </div>
    </div>

    <div class="flex shrink-0 items-center gap-1.5">
      <button
        type="button"
        onclick={handleResetDefaults}
        disabled={saving || loading || !draft}
        title="Reset Defaults"
        aria-label="Reset Defaults"
        class="flex min-h-[44px] items-center gap-1.5 rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] px-3 text-xs font-medium text-[var(--text)] transition-colors hover:border-[var(--warning)]/60 hover:text-[var(--warning)] disabled:opacity-40"
      >
        <RotateCcw class="h-4 w-4 shrink-0" />
        <span class="hidden sm:inline">Reset</span>
      </button>

      <button
        type="button"
        onclick={saveSettings}
        disabled={!isDirty || saving}
        class="flex min-h-[44px] items-center gap-1.5 rounded-xl border px-3.5 text-xs font-semibold transition-colors {isDirty &&
        !saving
          ? 'border-[var(--accent)] bg-[var(--accent)] text-[var(--bg)] hover:bg-[var(--accent-hover)]'
          : 'border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text-muted)] opacity-50'}"
      >
        {#if saving}
          <Loader2 class="h-4 w-4 animate-spin" />
          <span>Saving…</span>
        {:else}
          <Save class="h-4 w-4" />
          <span>Save</span>
        {/if}
      </button>

      <button
        type="button"
        onclick={handleClose}
        aria-label="Close Settings"
        class="flex min-h-[44px] min-w-[44px] items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] transition-colors hover:border-[var(--accent)]/60"
      >
        <X class="h-5 w-5" />
      </button>
    </div>
  </header>

  <!-- Scrollable Category Pill Switcher -->
  <div
    role="tablist"
    aria-label="Settings categories"
    class="flex shrink-0 gap-1.5 overflow-x-auto border-b border-[var(--border)] bg-[var(--surface)]/70 px-3 py-2 sm:px-4"
  >
    {#each CATEGORIES as cat (cat.key)}
      {@const isSelected = selectedDeviceName === null && activeCategory === cat.key}
      {@const hasChanges = dirtyCategories.has(cat.key)}
      <button
        type="button"
        role="tab"
        aria-selected={isSelected}
        onclick={() => {
          selectedDeviceName = null;
          activeCategory = cat.key;
        }}
        class="relative flex min-h-[40px] shrink-0 items-center gap-1.5 rounded-full border px-3 text-xs font-medium transition-colors {isSelected
          ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
          : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)] hover:border-[var(--accent)]/40 hover:text-[var(--text)]'}"
      >
        {#if cat.key === 'theme'}
          <Palette class="h-3.5 w-3.5" />
        {:else if cat.key === 'plotting'}
          <LineChart class="h-3.5 w-3.5" />
        {:else if cat.key === 'importing'}
          <FileInput class="h-3.5 w-3.5" />
        {:else if cat.key === 'scanning'}
          <Radio class="h-3.5 w-3.5" />
        {:else if cat.key === 'gps'}
          <MapPin class="h-3.5 w-3.5" />
        {:else if cat.key === 'optimizer'}
          <Sliders class="h-3.5 w-3.5" />
        {:else if cat.key === 'realTime'}
          <Activity class="h-3.5 w-3.5" />
        {:else if cat.key === 'spectrogram'}
          <Layers class="h-3.5 w-3.5" />
        {:else if cat.key === 'logging'}
          <ScrollText class="h-3.5 w-3.5" />
        {:else if cat.key === 'connections'}
          <Link2 class="h-3.5 w-3.5" />
        {:else if cat.key === 'workspace'}
          <Database class="h-3.5 w-3.5" />
        {:else}
          <History class="h-3.5 w-3.5" />
        {/if}
        <span>{cat.label}</span>
        {#if hasChanges}
          <span class="h-2 w-2 rounded-full bg-[var(--warning)]" aria-label="Has unsaved changes"
          ></span>
        {/if}
      </button>
    {/each}
    {#each devicesStore.detectors as det (det.name)}
      {@const isDevSelected = selectedDeviceName === det.name}
      <button
        type="button"
        role="tab"
        aria-selected={isDevSelected}
        onclick={() => (selectedDeviceName = det.name)}
        class="relative flex min-h-[40px] shrink-0 items-center gap-1.5 rounded-full border px-3 text-xs font-medium transition-colors {isDevSelected
          ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
          : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)] hover:border-[var(--accent)]/40 hover:text-[var(--text)]'}"
      >
        <Cpu class="h-3.5 w-3.5" />
        <span>{det.name}</span>
      </button>
    {/each}
  </div>

  <!-- Content Body -->
  <div class="scroll-smooth-touch safe-bottom min-h-0 flex-1 overflow-y-auto px-3 py-4 sm:px-4">
    <div class="mx-auto flex w-full max-w-2xl flex-col gap-4">
      {#if selectedDeviceName !== null}
        <DeviceSettingsPanel deviceName={selectedDeviceName} />
      {:else if loadError}
        <div
          class="rounded-2xl border border-[var(--error)]/50 bg-[var(--error)]/10 p-4 text-xs text-[var(--error)]"
        >
          <p class="font-semibold">Unable to load settings</p>
          <p class="mt-1 opacity-90">{loadError}</p>
        </div>
      {:else if loading || !draft}
        <div class="flex items-center justify-center py-12">
          <div class="flex items-center gap-2 text-xs text-[var(--text-muted)]">
            <Loader2 class="h-4 w-4 animate-spin text-[var(--accent)]" />
            <span>Loading settings…</span>
          </div>
        </div>
      {:else}
        <!-- Category intro -->
        <div class="px-1">
          <h2 class="text-sm font-semibold text-[var(--text)]">{activeCategoryMeta.label}</h2>
          <p class="mt-0.5 text-xs text-[var(--text-muted)]">{activeCategoryMeta.description}</p>
        </div>

        <!-- Prominent Theme & Palette Section -->
        {#if activeCategory === 'theme'}
          <section
            class="space-y-3 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-4"
          >
            <div class="flex items-center justify-between gap-2">
              <div class="flex items-center gap-2">
                <Palette class="h-4 w-4 text-[var(--accent)]" />
                <h3 class="text-sm font-semibold text-[var(--text)]">App Theme</h3>
              </div>
              <span class="text-[11px] text-[var(--text-muted)]">
                Live preview · {appStore.themes.length} available
              </span>
            </div>

            {#if appStore.themes.length === 0}
              <p class="text-xs text-[var(--text-muted)]">No themes discovered from ThemeManager.</p>
            {:else}
              <div class="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                {#each appStore.themes as theme (theme.name)}
                  {@const isCurrent = appStore.theme?.name === theme.name || theme.active}
                  {@const swatch = getThemeSwatches(theme.name, theme.variant)}
                  <button
                    type="button"
                    disabled={switchingTheme !== null}
                    onclick={() => selectThemeLive(theme.name)}
                    class="flex min-h-[68px] flex-col justify-between gap-2 rounded-xl border p-3 text-left transition-all {isCurrent
                      ? 'border-[var(--accent)] bg-[var(--accent)]/12 ring-1 ring-[var(--accent)]/40'
                      : 'border-[var(--border)] bg-[var(--bg)] hover:border-[var(--accent)]/50'}"
                  >
                    <div class="flex w-full items-center justify-between gap-2">
                      <span class="truncate text-xs font-semibold text-[var(--text)]">
                        {theme.displayName}
                      </span>
                      <div class="flex shrink-0 items-center gap-1.5">
                        <span
                          class="rounded-md border border-[var(--border)] px-1.5 py-0.5 text-[10px] font-medium uppercase text-[var(--text-muted)]"
                        >
                          {theme.variant}
                        </span>
                        {#if switchingTheme === theme.name}
                          <Loader2 class="h-3.5 w-3.5 animate-spin text-[var(--accent)]" />
                        {:else if isCurrent}
                          <span
                            class="flex h-5 w-5 items-center justify-center rounded-full bg-[var(--accent)] text-[var(--bg)]"
                          >
                            <Check class="h-3 w-3" />
                          </span>
                        {/if}
                      </div>
                    </div>

                    <!-- Theme color swatch bar -->
                    <div class="flex items-center gap-1.5">
                      <span
                        class="h-4 w-6 rounded border border-white/15"
                        style="background-color: {swatch.bg};"
                        title="Background"
                      ></span>
                      <span
                        class="h-4 w-6 rounded border border-white/15"
                        style="background-color: {swatch.surface};"
                        title="Surface"
                      ></span>
                      <span
                        class="h-4 w-6 rounded border border-white/15"
                        style="background-color: {swatch.accent};"
                        title="Accent"
                      ></span>
                      <span class="mx-0.5 h-3 w-px bg-[var(--border)]"></span>
                      {#each swatch.series as color, idx (idx)}
                        <span
                          class="h-3.5 w-3.5 rounded-full border border-white/10"
                          style="background-color: {color};"
                        ></span>
                      {/each}
                    </div>
                  </button>
                {/each}
              </div>
            {/if}
          </section>

          <!-- ColorScheme Plot Palette Selector -->
          <section
            class="space-y-3 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-4"
          >
            <div>
              <h3 class="text-sm font-semibold text-[var(--text)]">Plot Color Palette</h3>
              <p class="mt-0.5 text-xs text-[var(--text-muted)]">
                ColorScheme rotator used when assigning colors to spectra and ROIs.
              </p>
            </div>

            <div class="grid grid-cols-1 gap-2 sm:grid-cols-3">
              {#each COLOR_SCHEMES as scheme (scheme.value)}
                {@const selected = activeColorScheme === scheme.value}
                <button
                  type="button"
                  onclick={() => selectColorScheme(scheme.value)}
                  class="flex min-h-[64px] flex-col justify-between gap-2 rounded-xl border p-3 text-left transition-colors {selected
                    ? 'border-[var(--accent)] bg-[var(--accent)]/12'
                    : 'border-[var(--border)] bg-[var(--bg)] hover:border-[var(--accent)]/50'}"
                >
                  <div class="flex items-center justify-between gap-1">
                    <span class="text-xs font-semibold text-[var(--text)]">{scheme.label}</span>
                    {#if selected}
                      <Check class="h-3.5 w-3.5 shrink-0 text-[var(--accent)]" />
                    {/if}
                  </div>
                  <div class="flex items-center gap-1">
                    {#each scheme.swatches as hex (hex)}
                      <span
                        class="h-3.5 flex-1 rounded-sm"
                        style="background-color: {hex};"
                      ></span>
                    {/each}
                  </div>
                </button>
              {/each}
            </div>
          </section>
        {/if}

        <!-- Dynamic Settings Fields for Active Category -->
        {#if activeFields.length > 0}
          <section
            class="divide-y divide-[var(--border)]/70 rounded-2xl border border-[var(--border)] bg-[var(--surface)]"
          >
            {#each activeFields as entry (entry.field)}
              {@const fieldDirty = !deepEqual(
                draft[activeCategory]?.[entry.field],
                baseline?.[activeCategory]?.[entry.field],
              )}
              <div class="flex flex-col gap-2.5 p-4">
                {#if typeof entry.value === 'boolean'}
                  <!-- Boolean Switch -->
                  <div class="flex items-center justify-between gap-4">
                    <div class="min-w-0 flex-1">
                      <div class="flex items-center gap-2">
                        <span class="text-sm font-medium text-[var(--text)]">
                          {entry.meta.label}
                        </span>
                        {#if fieldDirty}
                          <span class="h-1.5 w-1.5 rounded-full bg-[var(--warning)]"></span>
                        {/if}
                      </div>
                      {#if entry.meta.description}
                        <p class="mt-0.5 text-xs text-[var(--text-muted)]">
                          {entry.meta.description}
                        </p>
                      {/if}
                    </div>

                    <button
                      type="button"
                      role="switch"
                      aria-checked={entry.value}
                      aria-label={entry.meta.label}
                      onclick={() => updateDraftField(activeCategory, entry.field, !entry.value)}
                      class="flex min-h-[44px] min-w-[56px] shrink-0 items-center justify-end"
                    >
                      <span
                        class="relative inline-flex h-7 w-12 items-center rounded-full border transition-colors {entry.value
                          ? 'border-[var(--accent)] bg-[var(--accent)]'
                          : 'border-[var(--border)] bg-[var(--surface-raised)]'}"
                      >
                        <span
                          class="inline-block h-5 w-5 transform rounded-full bg-white shadow transition-transform {entry.value
                            ? 'translate-x-6'
                            : 'translate-x-1'}"
                        ></span>
                      </span>
                    </button>
                  </div>
                {:else if typeof entry.value === 'number'}
                  <!-- Numeric Stepper -->
                  <div class="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
                    <div class="min-w-0 flex-1">
                      <div class="flex items-center gap-2">
                        <span class="text-sm font-medium text-[var(--text)]">
                          {entry.meta.label}
                        </span>
                        {#if fieldDirty}
                          <span class="h-1.5 w-1.5 rounded-full bg-[var(--warning)]"></span>
                        {/if}
                      </div>
                      {#if entry.meta.description}
                        <p class="mt-0.5 text-xs text-[var(--text-muted)]">
                          {entry.meta.description}
                        </p>
                      {/if}
                    </div>

                    <div class="w-full sm:w-48">
                      <NumericStepper
                        value={entry.value}
                        min={entry.meta.min ?? -Infinity}
                        max={entry.meta.max ?? Infinity}
                        step={entry.meta.step ?? (Number.isInteger(entry.value) ? 1 : 0.1)}
                        precision={entry.meta.precision}
                        unit={entry.meta.unit ?? ''}
                        onchange={(next) => updateDraftField(activeCategory, entry.field, next)}
                      />
                    </div>
                  </div>
                {:else if typeof entry.value === 'string' && entry.meta.options}
                  <!-- Enum / Select -->
                  <div class="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
                    <div class="min-w-0 flex-1">
                      <div class="flex items-center gap-2">
                        <label
                          for="setting-{activeCategory}-{entry.field}"
                          class="text-sm font-medium text-[var(--text)]"
                        >
                          {entry.meta.label}
                        </label>
                        {#if fieldDirty}
                          <span class="h-1.5 w-1.5 rounded-full bg-[var(--warning)]"></span>
                        {/if}
                      </div>
                      {#if entry.meta.description}
                        <p class="mt-0.5 text-xs text-[var(--text-muted)]">
                          {entry.meta.description}
                        </p>
                      {/if}
                    </div>

                    <select
                      id="setting-{activeCategory}-{entry.field}"
                      value={entry.value}
                      onchange={(e) =>
                        updateDraftField(activeCategory, entry.field, e.currentTarget.value)}
                      class="min-h-[44px] w-full rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)] sm:w-52"
                    >
                      {#each entry.meta.options as opt (opt.value)}
                        <option value={opt.value}>{opt.label}</option>
                      {/each}
                    </select>
                  </div>
                {:else if typeof entry.value === 'string'}
                  <!-- String Input -->
                  <div class="flex flex-col gap-2">
                    <div class="flex items-center gap-2">
                      <label
                        for="setting-{activeCategory}-{entry.field}"
                        class="text-sm font-medium text-[var(--text)]"
                      >
                        {entry.meta.label}
                      </label>
                      {#if fieldDirty}
                        <span class="h-1.5 w-1.5 rounded-full bg-[var(--warning)]"></span>
                      {/if}
                    </div>
                    {#if entry.meta.description}
                      <p class="text-xs text-[var(--text-muted)]">{entry.meta.description}</p>
                    {/if}
                    <input
                      id="setting-{activeCategory}-{entry.field}"
                      type="text"
                      value={entry.value}
                      oninput={(e) =>
                        updateDraftField(activeCategory, entry.field, e.currentTarget.value)}
                      placeholder="Not set"
                      class="num-mono min-h-[44px] w-full rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-xs text-[var(--text)] outline-none focus:border-[var(--accent)]"
                    />
                  </div>
                {:else if Array.isArray(entry.value)}
                  <!-- Read-only list / clearable history -->
                  <div class="flex flex-col gap-2">
                    <div class="flex items-center justify-between gap-2">
                      <div>
                        <span class="text-sm font-medium text-[var(--text)]">
                          {entry.meta.label}
                        </span>
                        {#if entry.meta.description}
                          <p class="mt-0.5 text-xs text-[var(--text-muted)]">
                            {entry.meta.description}
                          </p>
                        {/if}
                      </div>
                      {#if entry.value.length > 0}
                        <button
                          type="button"
                          onclick={() => updateDraftField(activeCategory, entry.field, [])}
                          class="min-h-[36px] shrink-0 rounded-lg border border-[var(--border)] bg-[var(--surface-raised)] px-2.5 text-xs font-medium text-[var(--text-muted)] hover:border-[var(--error)]/50 hover:text-[var(--error)]"
                        >
                          Clear ({entry.value.length})
                        </button>
                      {/if}
                    </div>
                    {#if entry.value.length === 0}
                      <p class="text-xs italic text-[var(--text-muted)]">Empty</p>
                    {:else}
                      <div class="flex flex-wrap gap-1.5">
                        {#each entry.value as item, idx (idx)}
                          <span
                            class="num-mono max-w-full truncate rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2 py-1 text-[11px] text-[var(--text-muted)]"
                          >
                            {typeof item === 'string' ? item : JSON.stringify(item)}
                          </span>
                        {/each}
                      </div>
                    {/if}
                  </div>
                {:else}
                  <!-- Nullable / structured workspace state -->
                  <div class="flex items-center justify-between gap-3">
                    <div>
                      <span class="text-sm font-medium text-[var(--text)]">{entry.meta.label}</span>
                      {#if entry.meta.description}
                        <p class="mt-0.5 text-xs text-[var(--text-muted)]">
                          {entry.meta.description}
                        </p>
                      {/if}
                    </div>
                    <span
                      class="num-mono rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 py-1 text-xs text-[var(--text-muted)]"
                    >
                      {entry.value === null || entry.value === undefined ? 'None' : 'Configured'}
                    </span>
                  </div>
                {/if}
              </div>
            {/each}
          </section>
        {:else if activeCategory !== 'theme'}
          <div
            class="rounded-2xl border border-dashed border-[var(--border)] bg-[var(--surface)]/50 p-6 text-center text-xs text-[var(--text-muted)]"
          >
            No configurable fields in {activeCategoryMeta.label}.
          </div>
        {/if}
      {/if}
    </div>
  </div>
</div>
