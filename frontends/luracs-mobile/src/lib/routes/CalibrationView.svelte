<script lang="ts">
  import uPlot from 'uplot';
  import {
    AlertTriangle,
    ArrowLeft,
    ArrowRight,
    Check,
    CheckCircle2,
    Cpu,
    Eye,
    EyeOff,
    Import,
    Plus,
    Radio,
    SlidersHorizontal,
    Sparkles,
    Trash2,
    X,
  } from '@lucide/svelte';
  import {
    calibration as calibrationBridge,
    type ApplyEnergyCalibrationRequestDto,
    type CalibrationResidualDto,
    type EnergyCalibrationResultDto,
  } from '$lib/bridge';
  import { appStore, libraryStore, roisStore, spectraStore } from '$lib/stores';
  import { NumericStepper } from '$lib/ui';

  interface Props {
    onClose?: () => void;
  }

  let { onClose }: Props = $props();

  type StepId = 1 | 2 | 3;

  interface CalibrationPointRow {
    id: number;
    measured: number;
    measuredErr: number | null;
    referenceKev: number;
    enabled: boolean;
    label: string | null;
  }

  interface NuclideChip {
    nuclide: string;
    energyKev: number;
  }

  const NUCLIDE_CHIPS: readonly NuclideChip[] = [
    { nuclide: 'Am-241', energyKev: 59.5 },
    { nuclide: 'Co-57', energyKev: 122.1 },
    { nuclide: 'Ba-133', energyKev: 356.0 },
    { nuclide: 'Na-22', energyKev: 511.0 },
    { nuclide: 'Cs-137', energyKev: 661.7 },
    { nuclide: 'Co-60', energyKev: 1173.2 },
    { nuclide: 'Co-60', energyKev: 1332.5 },
    { nuclide: 'K-40', energyKev: 1460.8 },
    { nuclide: 'Tl-208', energyKev: 2614.5 },
  ];

  const DEGREE_OPTIONS: ReadonlyArray<{ degree: 1 | 2 | 3; label: string; shortLabel: string }> = [
    { degree: 1, label: 'Linear (1)', shortLabel: 'Linear' },
    { degree: 2, label: 'Quadratic (2)', shortLabel: 'Quadratic' },
    { degree: 3, label: 'Cubic (3)', shortLabel: 'Cubic' },
  ];

  let nextPointId = 1;

  function makePoint(
    measured: number,
    referenceKev: number,
    label: string | null = null,
    enabled = true,
    measuredErr: number | null = null,
  ): CalibrationPointRow {
    return {
      id: nextPointId++,
      measured: Number.isFinite(measured) ? Number(measured.toFixed(2)) : 0,
      measuredErr: measuredErr !== null && Number.isFinite(measuredErr) && measuredErr > 0 ? measuredErr : null,
      referenceKev: Number.isFinite(referenceKev) ? Number(referenceKev.toFixed(1)) : 0,
      enabled,
      label,
    };
  }

  function closeView(): void {
    if (onClose) {
      onClose();
    } else {
      appStore.closeSheet();
    }
  }

  // Step & workflow state
  const initialSpectrum = spectraStore.activeSpectrumName ?? spectraStore.spectra[0]?.name ?? '';
  const initialPoints: CalibrationPointRow[] = [
    makePoint(0, 661.7, 'Cs-137'),
    makePoint(0, 1332.5, 'Co-60'),
  ];

  let step = $state<StepId>(1);
  let selectedSpectrum = $state<string>(initialSpectrum);
  let degree = $state<1 | 2 | 3>(1);
  let points = $state<CalibrationPointRow[]>(initialPoints);
  let focusedPointId = $state<number | null>(initialPoints[0]?.id ?? null);
  let didInitialRoiImport = $state(false);

  // Calculation state
  let calculating = $state(false);
  let calcError = $state<string | null>(null);
  let fitResult = $state<EnergyCalibrationResultDto | null>(null);

  // Apply state
  let applyToSpectrum = $state(true);
  let applyToInstrument = $state(false);
  let applySpectrumName = $state<string>(initialSpectrum);
  let applyInstrumentName = $state<string>('');
  let applying = $state(false);
  let applyError = $state<string | null>(null);
  let applied = $state(false);

  // Residuals uPlot container ref
  let plotContainer = $state<HTMLDivElement | null>(null);

  // Derived spectrum & ROI data
  const selectedSpectrumMeta = $derived(
    spectraStore.spectra.find((s) => s.name === selectedSpectrum) ?? spectraStore.activeSpectrum,
  );

  const matchingRois = $derived.by(() => {
    const target = selectedSpectrum;
    if (!target) return roisStore.rois;
    const direct = roisStore.rois.filter(
      (r) => r.spectrum === target || r.ownerSpectrum === target,
    );
    return direct.length > 0 ? direct : roisStore.rois;
  });

  const enabledPoints = $derived(
    points.filter(
      (p) => p.enabled && Number.isFinite(p.measured) && Number.isFinite(p.referenceKev),
    ),
  );

  const minPointsRequired = $derived(degree + 1);
  const canCalculate = $derived(
    !calculating && enabledPoints.length >= minPointsRequired,
  );

  // Library instruments for Step 3 (only Unique instruments can store energy calibrations)
  const libraryInstruments = $derived.by(() => {
    const seen = new Set<string>();
    const unique: Array<{ name: string; detail: string; kind: 'Unique' }> = [];
    for (const item of libraryStore.inventory.uniqueInstruments) {
      if (!item.name || seen.has(item.name)) continue;
      seen.add(item.name);
      unique.push({
        name: item.name,
        detail: item.instrumentModel || item.instrumentId || 'Unique instrument',
        kind: 'Unique',
      });
    }
    return unique;
  });

  // Fit goodness-of-fit metrics & diagnostics
  const fitStats = $derived.by(() => {
    if (!fitResult || fitResult.residuals.length === 0) {
      return { rSquared: null as number | null, rmseKev: 0, maxAbsKev: 0 };
    }
    const res = fitResult.residuals;
    const n = res.length;
    let sumSqRes = 0;
    let meanRef = 0;
    for (const r of res) {
      sumSqRes += r.residualKev * r.residualKev;
      meanRef += r.referenceKev;
    }
    meanRef /= n;

    let sumSqTot = 0;
    for (const r of res) {
      const d = r.referenceKev - meanRef;
      sumSqTot += d * d;
    }

    const rmseKev = Math.sqrt(sumSqRes / n);
    const rSquared = sumSqTot > 1e-12 ? Math.max(0, 1 - sumSqRes / sumSqTot) : 1;
    return {
      rSquared,
      rmseKev,
      maxAbsKev: fitResult.maxAbsResidualKev,
    };
  });

  const fitWarnings = $derived.by(() => {
    if (!fitResult) return [] as string[];
    const warnings: string[] = [];

    // Surface any backend-provided warnings if present on the payload
    const maybeBackendWarnings = (fitResult as EnergyCalibrationResultDto & { warnings?: unknown })
      .warnings;
    if (Array.isArray(maybeBackendWarnings)) {
      for (const w of maybeBackendWarnings) {
        if (typeof w === 'string' && w.trim().length > 0) {
          warnings.push(w.trim());
        }
      }
    }

    if (fitResult.residuals.length === fitResult.degree + 1) {
      warnings.push(
        `Exact fit (${fitResult.residuals.length} points for degree ${fitResult.degree}): add more peaks to measure residuals reliably.`,
      );
    }
    if (fitResult.maxAbsResidualKev > 5) {
      warnings.push(
        `Maximum residual is ${fitResult.maxAbsResidualKev.toFixed(2)} keV (> 5 keV). Verify peak centroids and reference energies.`,
      );
    }
    if (fitResult.previewXKev.length >= 2) {
      for (let i = 1; i < fitResult.previewXKev.length; i++) {
        if (fitResult.previewXKev[i] < fitResult.previewXKev[i - 1]) {
          warnings.push(
            'Fitted energy curve is non-monotonic across channels. Consider lowering polynomial degree.',
          );
          break;
        }
      }
    }
    return warnings;
  });

  const sortedResiduals = $derived.by<CalibrationResidualDto[]>(() => {
    if (!fitResult) return [];
    return [...fitResult.residuals].sort((a, b) => a.referenceKev - b.referenceKev);
  });

  const applyTarget = $derived<ApplyEnergyCalibrationRequestDto['target'] | null>(
    applyToSpectrum && applyToInstrument
      ? 'both'
      : applyToSpectrum
        ? 'spectrum'
        : applyToInstrument
          ? 'instrument'
          : null,
  );

  const canApply = $derived.by(() => {
    if (!fitResult || applying || !applyTarget) return false;
    if (applyToSpectrum && !applySpectrumName.trim()) return false;
    if (
      applyToInstrument &&
      !applyInstrumentName.trim() &&
      !selectedSpectrumMeta?.instrumentName
    ) {
      return false;
    }
    return true;
  });

  // Sync defaults when spectra or library load
  $effect(() => {
    if (!selectedSpectrum && spectraStore.spectra.length > 0) {
      selectedSpectrum = spectraStore.activeSpectrumName ?? spectraStore.spectra[0].name;
    }
  });

  let lastSelectedSpectrum = '';
  $effect(() => {
    if (selectedSpectrum && selectedSpectrum !== lastSelectedSpectrum) {
      lastSelectedSpectrum = selectedSpectrum;
      applySpectrumName = selectedSpectrum;
      applyInstrumentName = selectedSpectrumMeta?.instrumentName ?? '';
      fitResult = null;
      applied = false;
    }
  });

  // Invalidate stale fit result whenever Step 1 points or polynomial degree change
  const fitInputsSignature = $derived(
    `${selectedSpectrum}|${degree}|${points.map((p) => `${p.id}:${p.enabled}:${p.measured}:${p.referenceKev}`).join(',')}`,
  );
  let lastFitSignature = '';
  $effect(() => {
    const sig = fitInputsSignature;
    if (lastFitSignature && sig !== lastFitSignature) {
      fitResult = null;
      applied = false;
    }
    lastFitSignature = sig;
  });

  function handleWindowKeyDown(event: KeyboardEvent): void {
    if (event.defaultPrevented || appStore.confirmModal) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      if (onClose) onClose();
      else appStore.closeSheet();
    }
  }

  // Warm library inventory for Step 3 instrument picker
  $effect(() => {
    if (
      libraryStore.inventory.uniqueInstruments.length === 0 &&
      libraryStore.inventory.genericInstruments.length === 0 &&
      !libraryStore.loading
    ) {
      void libraryStore.refresh().catch(() => {
        // Non-blocking: manual instrument name entry remains available
      });
    }
  });

  // Auto-populate once on initial open if active ROIs exist
  $effect(() => {
    if (!didInitialRoiImport && matchingRois.length > 0) {
      didInitialRoiImport = true;
      importFromActiveRois(true);
    }
  });

  // Formatting helpers
  function formatCoeff(val: number): string {
    if (!Number.isFinite(val)) return '0.0000';
    const abs = Math.abs(val);
    if (abs === 0) return '0.0000';
    if (abs < 1e-3 || abs >= 1e5) {
      return val.toExponential(4);
    }
    return val.toFixed(4);
  }

  function formatSigned(val: number, decimals = 2): string {
    if (!Number.isFinite(val)) return '0.00';
    const sign = val > 0 ? '+' : '';
    return `${sign}${val.toFixed(decimals)}`;
  }

  function formatPolynomialEquation(coeffsAsc: number[]): string {
    if (coeffsAsc.length === 0) return 'E(ch) = 0';
    const terms: string[] = [];
    for (let i = 0; i < coeffsAsc.length; i++) {
      const c = coeffsAsc[i];
      if (!Number.isFinite(c)) continue;
      const formatted = formatCoeff(Math.abs(c));
      const sign = i === 0 ? (c < 0 ? '-' : '') : c < 0 ? ' - ' : ' + ';
      if (i === 0) {
        terms.push(`${sign}${formatted}`);
      } else if (i === 1) {
        terms.push(`${sign}${formatted}·ch`);
      } else if (i === 2) {
        terms.push(`${sign}${formatted}·ch²`);
      } else {
        terms.push(`${sign}${formatted}·ch^${i}`);
      }
    }
    return `E(ch) = ${terms.join('')}`;
  }

  // Step 1 actions
  function importFromActiveRois(silent = false): void {
    const sourceRois = matchingRois;
    if (sourceRois.length === 0) {
      if (!silent) {
        appStore.pushToast('No active ROIs available to import.', 'info', 'Calibration');
      }
      return;
    }

    const imported: CalibrationPointRow[] = sourceRois.map((roi) => {
      const centroid =
        roi.fit?.mu !== null && roi.fit?.mu !== undefined && Number.isFinite(roi.fit.mu)
          ? roi.fit.mu
          : (roi.xLow + roi.xHigh) / 2;
      const refKev =
        roi.emission?.energyKev !== null &&
        roi.emission?.energyKev !== undefined &&
        Number.isFinite(roi.emission.energyKev) &&
        roi.emission.energyKev > 0
          ? roi.emission.energyKev
          : 0;
      const centroidErr =
        roi.fit?.muErr !== null &&
        roi.fit?.muErr !== undefined &&
        Number.isFinite(roi.fit.muErr) &&
        roi.fit.muErr > 0
          ? roi.fit.muErr
          : null;
      const label = roi.emission?.parentNuclide || roi.alias || null;
      return makePoint(centroid, refKev, label, true, centroidErr);
    });

    imported.sort((a, b) => a.measured - b.measured);
    points = imported;
    focusedPointId = imported[0]?.id ?? null;
    calcError = null;

    if (!silent) {
      appStore.pushToast(
        `Imported ${imported.length} peak${imported.length === 1 ? '' : 's'} from active ROIs.`,
        'success',
        'Calibration',
      );
    }
  }

  function addPoint(): void {
    const lastMeasured = points.length > 0 ? points[points.length - 1].measured : 0;
    const next = makePoint(lastMeasured, 0, null, true);
    points = [...points, next];
    focusedPointId = next.id;
    calcError = null;
  }

  function removePoint(id: number): void {
    const next = points.filter((p) => p.id !== id);
    points = next;
    if (focusedPointId === id) {
      focusedPointId = next[0]?.id ?? null;
    }
    calcError = null;
  }

  function togglePointEnabled(id: number): void {
    points = points.map((p) => (p.id === id ? { ...p, enabled: !p.enabled } : p));
    calcError = null;
  }

  function updatePointMeasured(id: number, value: number): void {
    points = points.map((p) => (p.id === id ? { ...p, measured: value, measuredErr: null } : p));
    focusedPointId = id;
    calcError = null;
  }

  function updatePointReference(id: number, value: number): void {
    points = points.map((p) => (p.id === id ? { ...p, referenceKev: value } : p));
    focusedPointId = id;
    calcError = null;
  }

  function applyNuclideChip(chip: NuclideChip): void {
    const targetId = focusedPointId ?? points[0]?.id ?? null;
    if (targetId !== null && points.some((p) => p.id === targetId)) {
      points = points.map((p) =>
        p.id === targetId
          ? { ...p, referenceKev: chip.energyKev, label: chip.nuclide, enabled: true }
          : p,
      );
    } else {
      const created = makePoint(0, chip.energyKev, chip.nuclide, true);
      points = [...points, created];
      focusedPointId = created.id;
    }
    calcError = null;
  }

  async function calculateFit(): Promise<void> {
    if (!canCalculate) return;
    calculating = true;
    calcError = null;
    try {
      const result = await calibrationBridge.calcEnergyCalibration({
        spectrumName: selectedSpectrum || null,
        channels: selectedSpectrumMeta?.channels ?? 1024,
        degree,
        points: enabledPoints.map((p) => ({
          measured: p.measured,
          referenceKev: p.referenceKev,
          measuredErr: p.measuredErr,
        })),
      });
      fitResult = result;
      applied = false;
      applyError = null;
      applySpectrumName = selectedSpectrum || spectraStore.spectra[0]?.name || '';
      if (!applyInstrumentName && selectedSpectrumMeta?.instrumentName) {
        applyInstrumentName = selectedSpectrumMeta.instrumentName;
      }
      step = 2;
    } catch (err) {
      calcError = err instanceof Error ? err.message : 'Failed to calculate energy calibration';
    } finally {
      calculating = false;
    }
  }

  async function applyCalibration(): Promise<void> {
    if (!fitResult || !canApply || !applyTarget) return;
    applying = true;
    applyError = null;
    try {
      await calibrationBridge.applyEnergyCalibration({
        target: applyTarget,
        spectrumName: applySpectrumName.trim() || selectedSpectrum,
        instrumentName: applyToInstrument ? applyInstrumentName.trim() || null : null,
        degree: fitResult.degree,
        coefficients: fitResult.coefficients,
        referenceChannels: fitResult.referenceChannels,
        referenceEnergies: fitResult.referenceEnergies,
      });

      applied = true;
      const targetDesc =
        applyTarget === 'both'
          ? `${applySpectrumName} & ${applyInstrumentName || 'instrument'}`
          : applyTarget === 'spectrum'
            ? applySpectrumName
            : applyInstrumentName || 'instrument';

      appStore.pushToast(
        `Applied degree-${fitResult.degree} calibration to ${targetDesc}.`,
        'success',
        'Calibration Applied',
      );

      // Refresh relevant stores in background so spectrum axis & library reflect update
      void spectraStore.refreshSnapshot().catch(() => {});
      if (applyToInstrument) {
        void libraryStore.refresh().catch(() => {});
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : 'Failed to apply energy calibration';
      applyError = msg;
      appStore.pushToast(msg, 'error', 'Calibration Error');
    } finally {
      applying = false;
    }
  }

  // Responsive uPlot Residuals Plot (Step 2)
  function readCssVar(name: string, fallback: string): string {
    if (typeof document === 'undefined') return fallback;
    const v = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
    return v || fallback;
  }

  $effect(() => {
    // Track reactive dependencies so chart rebuilds on step/result/theme change
    const activeStep = step;
    const resList = sortedResiduals;
    const container = plotContainer;
    void appStore.theme;

    if (activeStep !== 2 || !container || resList.length === 0) {
      return;
    }

    const xs = resList.map((r) => r.referenceKev);
    const ys = resList.map((r) => r.residualKev);

    const minX = Math.min(...xs);
    const maxX = Math.max(...xs);
    const xSpan = Math.max(50, maxX - minX);
    const xPad = xSpan * 0.08;

    const maxAbsY = Math.max(0.5, ...ys.map((y) => Math.abs(y)));
    const yBound = maxAbsY * 1.35;

    const plotBg = readCssVar('--plot-bg', '#090d14');
    const plotGrid = readCssVar('--plot-grid', '#1e293b');
    const plotAxis = readCssVar('--plot-axis', '#94a3b8');
    const accent = readCssVar('--accent', '#38bdf8');
    const success = readCssVar('--success', '#34d399');
    const warning = readCssVar('--warning', '#fbbf24');
    const errorColor = readCssVar('--error', '#f87171');

    const initialWidth = Math.max(260, Math.floor(container.clientWidth || 320));
    const plotHeight = 220;

    const opts: uPlot.Options = {
      width: initialWidth,
      height: plotHeight,
      padding: [14, 16, 6, 4],
      legend: { show: false },
      cursor: {
        drag: { x: false, y: false },
        points: {
          size: 8,
          fill: accent,
          stroke: plotBg,
          width: 2,
        },
      },
      scales: {
        x: {
          time: false,
          range: () => [Math.max(0, minX - xPad), maxX + xPad],
        },
        y: {
          auto: false,
          range: () => [-yBound, yBound],
        },
      },
      axes: [
        {
          stroke: plotAxis,
          font: '11px ui-monospace, SFMono-Regular, Menlo, monospace',
          grid: { show: true, stroke: plotGrid, width: 1 },
          ticks: { show: true, stroke: plotGrid, width: 1, size: 4 },
          values: (_u, vals) => vals.map((v) => `${Math.round(v)}`),
        },
        {
          stroke: plotAxis,
          font: '11px ui-monospace, SFMono-Regular, Menlo, monospace',
          size: 52,
          grid: { show: true, stroke: plotGrid, width: 1 },
          ticks: { show: true, stroke: plotGrid, width: 1, size: 4 },
          values: (_u, vals) => vals.map((v) => (v === 0 ? '0' : `${v > 0 ? '+' : ''}${v.toFixed(1)}`)),
        },
      ],
      series: [
        { label: 'Energy (keV)' },
        {
          label: 'Residual (ΔkeV)',
          stroke: accent,
          width: 0,
          paths: () => null,
          points: { show: false },
        },
      ],
      hooks: {
        draw: [
          (u) => {
            const { ctx, bbox } = u;
            const dpr = typeof window !== 'undefined' ? window.devicePixelRatio || 1 : 1;
            ctx.save();
            ctx.beginPath();
            ctx.rect(bbox.left, bbox.top, bbox.width, bbox.height);
            ctx.clip();

            // Confidence band (±1σ around zero residual)
            const band = fitResult?.confidenceBand;
            if (band && band.x.length >= 2 && band.x.length === band.lower.length && band.x.length === band.upper.length) {
              ctx.save();
              ctx.beginPath();
              for (let i = 0; i < band.x.length; i++) {
                const bx = u.valToPos(band.x[i], 'x', true);
                const bu = u.valToPos(band.upper[i], 'y', true);
                if (i === 0) ctx.moveTo(bx, bu);
                else ctx.lineTo(bx, bu);
              }
              for (let i = band.x.length - 1; i >= 0; i--) {
                const bx = u.valToPos(band.x[i], 'x', true);
                const bl = u.valToPos(band.lower[i], 'y', true);
                ctx.lineTo(bx, bl);
              }
              ctx.closePath();
              ctx.fillStyle = accent;
              ctx.globalAlpha = 0.16;
              ctx.fill();
              ctx.restore();
            }

            // Zero reference line
            const zeroY = u.valToPos(0, 'y', true);
            ctx.strokeStyle = plotAxis;
            ctx.globalAlpha = 0.65;
            ctx.lineWidth = Math.max(1, dpr);
            ctx.setLineDash([5 * dpr, 4 * dpr]);
            ctx.beginPath();
            ctx.moveTo(bbox.left, zeroY);
            ctx.lineTo(bbox.left + bbox.width, zeroY);
            ctx.stroke();
            ctx.setLineDash([]);
            ctx.globalAlpha = 1;

            // Stems & point markers
            const xData = u.data[0];
            const yData = u.data[1];
            const radius = 4.5 * dpr;
            for (let i = 0; i < xData.length; i++) {
              const xv = xData[i];
              const yv = yData[i];
              if (xv == null || yv == null) continue;
              const px = u.valToPos(xv, 'x', true);
              const py = u.valToPos(yv, 'y', true);
              const absR = Math.abs(yv);
              const ptColor = absR > 5 ? errorColor : absR > 2 ? warning : success;

              // Vertical stem from zero line
              ctx.strokeStyle = ptColor;
              ctx.globalAlpha = 0.7;
              ctx.lineWidth = 2 * dpr;
              ctx.beginPath();
              ctx.moveTo(px, zeroY);
              ctx.lineTo(px, py);
              ctx.stroke();
              ctx.globalAlpha = 1;

              // Marker circle
              ctx.fillStyle = ptColor;
              ctx.strokeStyle = plotBg;
              ctx.lineWidth = 1.75 * dpr;
              ctx.beginPath();
              ctx.arc(px, py, radius, 0, Math.PI * 2);
              ctx.fill();
              ctx.stroke();
            }

            ctx.restore();
          },
        ],
      },
    };

    const chart = new uPlot(opts, [xs, ys], container);

    const ro = new ResizeObserver((entries) => {
      const entry = entries[0];
      if (!entry) return;
      const nextWidth = Math.max(240, Math.floor(entry.contentRect.width));
      if (Math.abs(nextWidth - chart.width) > 1) {
        chart.setSize({ width: nextWidth, height: plotHeight });
      }
    });
    ro.observe(container);

    return () => {
      ro.disconnect();
      chart.destroy();
    };
  });
</script>

<svelte:window onkeydown={handleWindowKeyDown} />

<div class="flex h-full min-h-0 flex-col bg-[var(--bg)] text-[var(--text)]">
  <!-- Header -->
  <header
    class="safe-top flex shrink-0 items-center justify-between gap-3 border-b border-[var(--border)] bg-[var(--surface)] px-4 py-2.5"
  >
    <div class="flex min-w-0 items-center gap-2.5">
      <div
        class="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-[var(--accent)]/15 text-[var(--accent)]"
      >
        <SlidersHorizontal class="h-5 w-5" />
      </div>
      <div class="min-w-0">
        <h2 class="truncate text-base font-semibold text-[var(--text)]">Energy Calibration</h2>
        <p class="truncate text-xs text-[var(--text-muted)]">
          Channel-to-keV polynomial fit &amp; residuals
        </p>
      </div>
    </div>

    <button
      type="button"
      onclick={closeView}
      aria-label="Close energy calibration"
      class="flex min-h-[44px] min-w-[44px] shrink-0 items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] transition-colors hover:border-[var(--accent)]/60"
    >
      <X class="h-5 w-5" />
    </button>
  </header>

  <!-- 3-Step Horizontal Stepper -->
  <nav
    aria-label="Calibration steps"
    class="shrink-0 border-b border-[var(--border)] bg-[var(--surface)]/80 px-3 py-2"
  >
    <ol class="grid grid-cols-3 gap-1.5">
      <li>
        <button
          type="button"
          onclick={() => (step = 1)}
          aria-current={step === 1 ? 'step' : undefined}
          class="flex min-h-[44px] w-full items-center justify-center gap-1.5 rounded-xl border px-2 text-xs font-semibold transition-colors {step === 1
            ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
            : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)] hover:text-[var(--text)]'}"
        >
          <span
            class="num-mono flex h-5 w-5 shrink-0 items-center justify-center rounded-full text-[11px] {step > 1
              ? 'bg-[var(--success)]/20 text-[var(--success)]'
              : step === 1
                ? 'bg-[var(--accent)] text-[var(--bg)]'
                : 'bg-[var(--surface-raised)] text-[var(--text-muted)]'}"
          >
            {#if step > 1}
              <Check class="h-3 w-3" />
            {:else}
              1
            {/if}
          </span>
          <span class="truncate">Peaks</span>
        </button>
      </li>

      <li>
        <button
          type="button"
          disabled={!fitResult}
          onclick={() => {
            if (fitResult) step = 2;
          }}
          aria-current={step === 2 ? 'step' : undefined}
          class="flex min-h-[44px] w-full items-center justify-center gap-1.5 rounded-xl border px-2 text-xs font-semibold transition-colors disabled:opacity-40 {step === 2
            ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
            : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)] hover:text-[var(--text)]'}"
        >
          <span
            class="num-mono flex h-5 w-5 shrink-0 items-center justify-center rounded-full text-[11px] {step > 2
              ? 'bg-[var(--success)]/20 text-[var(--success)]'
              : step === 2
                ? 'bg-[var(--accent)] text-[var(--bg)]'
                : 'bg-[var(--surface-raised)] text-[var(--text-muted)]'}"
          >
            {#if step > 2}
              <Check class="h-3 w-3" />
            {:else}
              2
            {/if}
          </span>
          <span class="truncate">Fit</span>
        </button>
      </li>

      <li>
        <button
          type="button"
          disabled={!fitResult}
          onclick={() => {
            if (fitResult) step = 3;
          }}
          aria-current={step === 3 ? 'step' : undefined}
          class="flex min-h-[44px] w-full items-center justify-center gap-1.5 rounded-xl border px-2 text-xs font-semibold transition-colors disabled:opacity-40 {step === 3
            ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
            : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)] hover:text-[var(--text)]'}"
        >
          <span
            class="num-mono flex h-5 w-5 shrink-0 items-center justify-center rounded-full text-[11px] {applied
              ? 'bg-[var(--success)]/20 text-[var(--success)]'
              : step === 3
                ? 'bg-[var(--accent)] text-[var(--bg)]'
                : 'bg-[var(--surface-raised)] text-[var(--text-muted)]'}"
          >
            {#if applied}
              <Check class="h-3 w-3" />
            {:else}
              3
            {/if}
          </span>
          <span class="truncate">Apply</span>
        </button>
      </li>
    </ol>
  </nav>

  <!-- Scrollable Step Content -->
  <div class="scroll-smooth-touch min-h-0 flex-1 space-y-4 overflow-y-auto p-4">
    {#if step === 1}
      <!-- Target Spectrum Picker -->
      <section class="space-y-2 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
        <div class="flex items-center justify-between gap-2">
          <label for="cal-spectrum-select" class="text-xs font-semibold text-[var(--text)]">
            Target Spectrum
          </label>
          {#if selectedSpectrumMeta}
            <span
              class="num-mono rounded-full border border-[var(--border)] bg-[var(--bg)] px-2 py-0.5 text-[11px] text-[var(--text-muted)]"
            >
              {selectedSpectrumMeta.channels} ch · {selectedSpectrumMeta.calibrated
                ? 'Calibrated'
                : 'Uncalibrated'}
            </span>
          {/if}
        </div>

        {#if spectraStore.spectra.length > 0}
          <select
            id="cal-spectrum-select"
            bind:value={selectedSpectrum}
            class="min-h-[44px] w-full rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm font-medium text-[var(--text)] outline-none focus:border-[var(--accent)]"
          >
            {#each spectraStore.spectra as spec (spec.name)}
              <option value={spec.name}>
                {spec.name} ({spec.channels} ch{spec.calibrated ? ', calibrated' : ''})
              </option>
            {/each}
          </select>
        {:else}
          <p class="text-xs text-[var(--text-muted)]">
            No active spectrum loaded. Calibration will preview using 1024 channels.
          </p>
        {/if}

        {#if selectedSpectrumMeta?.calibrated}
          <p class="text-[11px] text-[var(--text-muted)]">
            Spectrum is already calibrated; measured centroids are mapped from its current x-axis.
          </p>
        {/if}
      </section>

      <!-- Quick Import + Add Point -->
      <div class="grid grid-cols-1 gap-2 sm:grid-cols-2">
        <button
          type="button"
          onclick={() => importFromActiveRois(false)}
          class="flex min-h-[44px] items-center justify-center gap-2 rounded-xl border border-[var(--accent)]/50 bg-[var(--accent)]/10 px-3 text-xs font-semibold text-[var(--accent)] transition-colors hover:bg-[var(--accent)]/20"
        >
          <Import class="h-4 w-4 shrink-0" />
          <span>Import from Active ROIs ({matchingRois.length})</span>
        </button>

        <button
          type="button"
          onclick={addPoint}
          class="flex min-h-[44px] items-center justify-center gap-2 rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] px-3 text-xs font-semibold text-[var(--text)] transition-colors hover:border-[var(--accent)]/60"
        >
          <Plus class="h-4 w-4 shrink-0" />
          <span>Add Point</span>
        </button>
      </div>

      <!-- Quick Nuclide Reference Energy Chips -->
      <section class="space-y-2 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
        <div class="flex items-center justify-between gap-2">
          <div class="flex items-center gap-1.5">
            <Sparkles class="h-3.5 w-3.5 text-[var(--accent)]" />
            <h3 class="text-xs font-semibold text-[var(--text)]">Quick Reference Energies</h3>
          </div>
          <span class="text-[11px] text-[var(--text-muted)]">
            Tap to fill {focusedPointId !== null ? 'focused' : 'new'} point
          </span>
        </div>

        <div class="flex flex-wrap gap-1.5">
          {#each NUCLIDE_CHIPS as chip (`${chip.nuclide}-${chip.energyKev}`)}
            <button
              type="button"
              onclick={() => applyNuclideChip(chip)}
              class="flex min-h-[44px] items-center gap-1.5 rounded-xl border border-[var(--border)] bg-[var(--bg)] px-2.5 text-xs font-medium text-[var(--text)] transition-colors hover:border-[var(--accent)] hover:text-[var(--accent)] active:bg-[var(--accent)]/15"
            >
              <span class="font-semibold">{chip.nuclide}</span>
              <span class="num-mono text-[11px] text-[var(--text-muted)]">
                {chip.energyKev.toFixed(1)}
              </span>
            </button>
          {/each}
        </div>
      </section>

      <!-- Calibration Points List -->
      <section class="space-y-2.5">
        <div class="flex items-center justify-between px-0.5">
          <h3 class="text-xs font-semibold uppercase tracking-wide text-[var(--text-muted)]">
            Calibration Points
          </h3>
          <span class="num-mono text-xs text-[var(--text-muted)]">
            {enabledPoints.length} / {points.length} active
          </span>
        </div>

        {#if points.length === 0}
          <div
            class="rounded-2xl border border-dashed border-[var(--border)] bg-[var(--surface)]/50 p-6 text-center"
          >
            <p class="text-sm font-medium text-[var(--text)]">No calibration points yet</p>
            <p class="mt-1 text-xs text-[var(--text-muted)]">
              Import from active ROIs or tap Add Point to begin.
            </p>
          </div>
        {:else}
          <div class="space-y-2.5">
            {#each points as pt, idx (pt.id)}
              {@const isFocused = focusedPointId === pt.id}
              <div
                class="rounded-2xl border p-3 transition-colors {isFocused
                  ? 'border-[var(--accent)] bg-[var(--surface)]'
                  : 'border-[var(--border)] bg-[var(--surface)]/75'} {!pt.enabled
                  ? 'opacity-55'
                  : ''}"
              >
                <div class="mb-2.5 flex items-center justify-between gap-2">
                  <button
                    type="button"
                    onclick={() => (focusedPointId = pt.id)}
                    class="flex min-h-[44px] min-w-0 flex-1 items-center gap-2 rounded-xl px-1 text-left"
                  >
                    <span
                      class="num-mono flex h-6 w-6 shrink-0 items-center justify-center rounded-lg text-xs font-bold {isFocused
                        ? 'bg-[var(--accent)] text-[var(--bg)]'
                        : 'bg-[var(--surface-raised)] text-[var(--text-muted)]'}"
                    >
                      {idx + 1}
                    </span>
                    <span class="truncate text-xs font-semibold text-[var(--text)]">
                      {pt.label ? pt.label : `Point ${idx + 1}`}
                    </span>
                    {#if isFocused}
                      <span
                        class="rounded-full bg-[var(--accent)]/15 px-2 py-0.5 text-[10px] font-semibold text-[var(--accent)]"
                      >
                        Focused
                      </span>
                    {/if}
                  </button>

                  <div class="flex shrink-0 items-center gap-1.5">
                    <button
                      type="button"
                      onclick={() => togglePointEnabled(pt.id)}
                      aria-pressed={pt.enabled}
                      aria-label={pt.enabled ? `Disable point ${idx + 1}` : `Enable point ${idx + 1}`}
                      class="flex min-h-[44px] min-w-[44px] items-center justify-center rounded-xl border transition-colors {pt.enabled
                        ? 'border-[var(--success)]/40 bg-[var(--success)]/15 text-[var(--success)]'
                        : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)]'}"
                    >
                      {#if pt.enabled}
                        <Eye class="h-4 w-4" />
                      {:else}
                        <EyeOff class="h-4 w-4" />
                      {/if}
                    </button>

                    <button
                      type="button"
                      onclick={() => removePoint(pt.id)}
                      aria-label={`Delete point ${idx + 1}`}
                      class="flex min-h-[44px] min-w-[44px] items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)] transition-colors hover:border-[var(--error)]/60 hover:text-[var(--error)]"
                    >
                      <Trash2 class="h-4 w-4" />
                    </button>
                  </div>
                </div>

                <div class="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                  <NumericStepper
                    label={selectedSpectrumMeta?.calibrated ? 'Measured (ch / keV)' : 'Channel'}
                    value={pt.measured}
                    min={0}
                    step={0.5}
                    precision={2}
                    disabled={!pt.enabled}
                    onchange={(v) => updatePointMeasured(pt.id, v)}
                  />
                  <NumericStepper
                    label="Reference keV"
                    value={pt.referenceKev}
                    min={0}
                    step={0.1}
                    precision={1}
                    unit="keV"
                    disabled={!pt.enabled}
                    onchange={(v) => updatePointReference(pt.id, v)}
                  />
                </div>
              </div>
            {/each}
          </div>
        {/if}
      </section>

      <!-- Polynomial Degree Selector -->
      <section class="space-y-2 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
        <div class="flex items-center justify-between gap-2">
          <h3 class="text-xs font-semibold text-[var(--text)]">Polynomial Degree</h3>
          <span class="num-mono text-[11px] text-[var(--text-muted)]">
            Min {minPointsRequired} active points
          </span>
        </div>

        <div class="grid grid-cols-3 gap-2">
          {#each DEGREE_OPTIONS as opt (opt.degree)}
            {@const enoughPts = enabledPoints.length >= opt.degree + 1}
            <button
              type="button"
              disabled={!enoughPts && degree !== opt.degree}
              onclick={() => (degree = opt.degree)}
              class="flex min-h-[44px] flex-col items-center justify-center rounded-xl border px-2 py-1.5 text-center transition-colors disabled:opacity-40 {degree === opt.degree
                ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
                : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text)] hover:border-[var(--accent)]/50'}"
            >
              <span class="text-xs font-semibold">{opt.label}</span>
              {#if !enoughPts}
                <span class="text-[10px] text-[var(--text-muted)]">
                  Needs {opt.degree + 1} pts
                </span>
              {/if}
            </button>
          {/each}
        </div>
      </section>

      {#if calcError}
        <div
          role="alert"
          class="flex items-start gap-2.5 rounded-2xl border border-[var(--error)]/50 bg-[var(--error)]/10 p-3 text-xs text-[var(--error)]"
        >
          <AlertTriangle class="mt-0.5 h-4 w-4 shrink-0" />
          <span>{calcError}</span>
        </div>
      {/if}
    {:else if step === 2 && fitResult}
      <!-- Equation & Coefficients -->
      <section class="space-y-3 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-4">
        <div class="flex items-center justify-between gap-2">
          <h3 class="text-xs font-semibold uppercase tracking-wide text-[var(--text-muted)]">
            Polynomial Fit (Degree {fitResult.degree})
          </h3>
          <span class="num-mono text-[11px] text-[var(--text-muted)]">
            {fitResult.residuals.length} points
          </span>
        </div>

        <div
          class="num-mono overflow-x-auto rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 py-2.5 text-xs font-semibold text-[var(--accent)]"
        >
          {formatPolynomialEquation(fitResult.coefficientsAscending)}
        </div>

        <div class="grid grid-cols-2 gap-2 sm:grid-cols-4">
          {#each fitResult.coefficientsAscending as coeff, idx (idx)}
            <div class="rounded-xl border border-[var(--border)] bg-[var(--bg)] px-2.5 py-2">
              <div class="text-[10px] font-medium text-[var(--text-muted)]">
                c{idx} {idx === 0 ? '(offset)' : idx === 1 ? '(gain)' : `(x^${idx})`}
              </div>
              <div class="num-mono mt-0.5 truncate text-xs font-semibold text-[var(--text)]">
                {formatCoeff(coeff)}
              </div>
            </div>
          {/each}
        </div>

        <!-- Goodness-of-fit Metrics -->
        <div class="grid grid-cols-3 gap-2 pt-1">
          <div class="rounded-xl border border-[var(--border)] bg-[var(--surface-raised)]/60 p-2.5">
            <div class="text-[10px] font-medium text-[var(--text-muted)]">R²</div>
            <div class="num-mono mt-0.5 text-sm font-bold text-[var(--text)]">
              {fitStats.rSquared !== null ? fitStats.rSquared.toFixed(6) : '—'}
            </div>
          </div>

          <div class="rounded-xl border border-[var(--border)] bg-[var(--surface-raised)]/60 p-2.5">
            <div class="text-[10px] font-medium text-[var(--text-muted)]">RMSE</div>
            <div class="num-mono mt-0.5 text-sm font-bold text-[var(--text)]">
              {fitStats.rmseKev.toFixed(2)} <span class="text-[10px] font-normal text-[var(--text-muted)]">keV</span>
            </div>
          </div>

          <div class="rounded-xl border border-[var(--border)] bg-[var(--surface-raised)]/60 p-2.5">
            <div class="text-[10px] font-medium text-[var(--text-muted)]">Max |Res|</div>
            <div
              class="num-mono mt-0.5 text-sm font-bold {fitStats.maxAbsKev > 5
                ? 'text-[var(--error)]'
                : fitStats.maxAbsKev > 2
                  ? 'text-[var(--warning)]'
                  : 'text-[var(--success)]'}"
            >
              {fitStats.maxAbsKev.toFixed(2)} <span class="text-[10px] font-normal opacity-80">keV</span>
            </div>
          </div>
        </div>
      </section>

      <!-- Warnings Banner -->
      {#if fitWarnings.length > 0}
        <section
          role="status"
          class="space-y-1.5 rounded-2xl border border-[var(--warning)]/50 bg-[var(--warning)]/10 p-3.5 text-xs text-[var(--warning)]"
        >
          {#each fitWarnings as warning, i (i)}
            <div class="flex items-start gap-2">
              <AlertTriangle class="mt-0.5 h-4 w-4 shrink-0" />
              <span>{warning}</span>
            </div>
          {/each}
        </section>
      {/if}

      <!-- uPlot Residuals Plot -->
      <section class="space-y-2 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
        <div class="flex items-center justify-between gap-2">
          <h3 class="text-xs font-semibold text-[var(--text)]">Residuals Plot</h3>
          <span class="num-mono text-[11px] text-[var(--text-muted)]">
            X: Energy (keV) · Y: ΔkeV
          </span>
        </div>

        <div
          bind:this={plotContainer}
          class="w-full overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--plot-bg)]"
          style="min-height: 220px;"
        ></div>
      </section>

      <!-- Per-Point Comparison Table -->
      <section class="overflow-hidden rounded-2xl border border-[var(--border)] bg-[var(--surface)]">
        <div class="border-b border-[var(--border)] px-3.5 py-2.5">
          <h3 class="text-xs font-semibold text-[var(--text)]">Per-Point Residuals</h3>
        </div>
        <div class="overflow-x-auto">
          <table class="w-full border-collapse text-left text-xs">
            <thead>
              <tr class="border-b border-[var(--border)] bg-[var(--bg)]/60 text-[11px] text-[var(--text-muted)]">
                <th class="px-3 py-2 font-semibold">Channel</th>
                <th class="px-3 py-2 text-right font-semibold">Ref keV</th>
                <th class="px-3 py-2 text-right font-semibold">Fit keV</th>
                <th class="px-3 py-2 text-right font-semibold">Residual ΔkeV</th>
              </tr>
            </thead>
            <tbody class="divide-y divide-[var(--border)]/60">
              {#each sortedResiduals as row, idx (`${row.channel}-${row.referenceKev}-${idx}`)}
                {@const absR = Math.abs(row.residualKev)}
                <tr class="hover:bg-[var(--surface-raised)]/40">
                  <td class="num-mono px-3 py-2.5 text-[var(--text)]">{row.channel.toFixed(2)}</td>
                  <td class="num-mono px-3 py-2.5 text-right text-[var(--text)]">
                    {row.referenceKev.toFixed(1)}
                  </td>
                  <td class="num-mono px-3 py-2.5 text-right text-[var(--text)]">
                    {row.fittedKev.toFixed(2)}
                  </td>
                  <td
                    class="num-mono px-3 py-2.5 text-right font-semibold {absR > 5
                      ? 'text-[var(--error)]'
                      : absR > 2
                        ? 'text-[var(--warning)]'
                        : 'text-[var(--success)]'}"
                  >
                    {formatSigned(row.residualKev, 3)}
                  </td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      </section>
    {:else if step === 3 && fitResult}
      <!-- Recap Banner -->
      <section class="space-y-2 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-4">
        <div class="flex items-center justify-between gap-2">
          <h3 class="text-xs font-semibold uppercase tracking-wide text-[var(--text-muted)]">
            Calibration Summary
          </h3>
          <span class="num-mono text-xs font-semibold text-[var(--success)]">
            Max |Res| {fitResult.maxAbsResidualKev.toFixed(2)} keV
          </span>
        </div>
        <div
          class="num-mono overflow-x-auto rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 py-2 text-xs text-[var(--accent)]"
        >
          {formatPolynomialEquation(fitResult.coefficientsAscending)}
        </div>
      </section>

      <!-- Target 1: Active Spectrum -->
      <section class="space-y-3 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-4">
        <button
          type="button"
          role="switch"
          aria-checked={applyToSpectrum}
          onclick={() => (applyToSpectrum = !applyToSpectrum)}
          class="flex min-h-[44px] w-full items-center justify-between gap-3 rounded-xl border px-3 text-left transition-colors {applyToSpectrum
            ? 'border-[var(--accent)] bg-[var(--accent)]/10'
            : 'border-[var(--border)] bg-[var(--bg)]'}"
        >
          <div class="flex items-center gap-2.5">
            <Radio class="h-4 w-4 text-[var(--accent)]" />
            <div>
              <div class="text-sm font-semibold text-[var(--text)]">Active Spectrum</div>
              <div class="text-xs text-[var(--text-muted)]">
                Apply energy axis to a loaded spectrum immediately
              </div>
            </div>
          </div>
          <span
            class="flex h-6 w-6 shrink-0 items-center justify-center rounded-lg border {applyToSpectrum
              ? 'border-[var(--accent)] bg-[var(--accent)] text-[var(--bg)]'
              : 'border-[var(--border)] bg-[var(--surface)]'}"
          >
            {#if applyToSpectrum}
              <Check class="h-4 w-4" />
            {/if}
          </span>
        </button>

        {#if applyToSpectrum}
          <div class="space-y-1.5">
            <label for="apply-spectrum-select" class="text-xs font-medium text-[var(--text-muted)]">
              Spectrum
            </label>
            {#if spectraStore.spectra.length > 0}
              <select
                id="apply-spectrum-select"
                bind:value={applySpectrumName}
                class="min-h-[44px] w-full rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
              >
                {#each spectraStore.spectra as spec (spec.name)}
                  <option value={spec.name}>{spec.name}</option>
                {/each}
              </select>
            {:else}
              <input
                id="apply-spectrum-select"
                type="text"
                bind:value={applySpectrumName}
                placeholder="Spectrum name"
                class="min-h-[44px] w-full rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
              />
            {/if}
          </div>
        {/if}
      </section>

      <!-- Target 2: Library Instrument -->
      <section class="space-y-3 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-4">
        <button
          type="button"
          role="switch"
          aria-checked={applyToInstrument}
          onclick={() => (applyToInstrument = !applyToInstrument)}
          class="flex min-h-[44px] w-full items-center justify-between gap-3 rounded-xl border px-3 text-left transition-colors {applyToInstrument
            ? 'border-[var(--accent)] bg-[var(--accent)]/10'
            : 'border-[var(--border)] bg-[var(--bg)]'}"
        >
          <div class="flex items-center gap-2.5">
            <Cpu class="h-4 w-4 text-[var(--accent)]" />
            <div>
              <div class="text-sm font-semibold text-[var(--text)]">Library Instrument</div>
              <div class="text-xs text-[var(--text-muted)]">
                Save calibration coefficients to an instrument profile
              </div>
            </div>
          </div>
          <span
            class="flex h-6 w-6 shrink-0 items-center justify-center rounded-lg border {applyToInstrument
              ? 'border-[var(--accent)] bg-[var(--accent)] text-[var(--bg)]'
              : 'border-[var(--border)] bg-[var(--surface)]'}"
          >
            {#if applyToInstrument}
              <Check class="h-4 w-4" />
            {/if}
          </span>
        </button>

        {#if applyToInstrument}
          <div class="space-y-2.5">
            {#if libraryInstruments.length > 0}
              <div class="space-y-1.5">
                <label
                  for="apply-instrument-select"
                  class="text-xs font-medium text-[var(--text-muted)]"
                >
                  Select Library Instrument
                </label>
                <select
                  id="apply-instrument-select"
                  value={applyInstrumentName}
                  onchange={(e) => (applyInstrumentName = e.currentTarget.value)}
                  class="min-h-[44px] w-full rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
                >
                  <option value="">Choose instrument or enter below…</option>
                  {#each libraryInstruments as instr (instr.name)}
                    <option value={instr.name}>
                      {instr.name} ({instr.kind} · {instr.detail})
                    </option>
                  {/each}
                </select>
              </div>
            {/if}

            <div class="space-y-1.5">
              <label
                for="apply-instrument-input"
                class="text-xs font-medium text-[var(--text-muted)]"
              >
                Instrument Name
              </label>
              <input
                id="apply-instrument-input"
                type="text"
                bind:value={applyInstrumentName}
                placeholder={selectedSpectrumMeta?.instrumentName ?? 'e.g. Radiacode 103'}
                class="min-h-[44px] w-full rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
              />
            </div>
          </div>
        {/if}
      </section>

      {#if applyError}
        <div
          role="alert"
          class="flex items-start gap-2.5 rounded-2xl border border-[var(--error)]/50 bg-[var(--error)]/10 p-3 text-xs text-[var(--error)]"
        >
          <AlertTriangle class="mt-0.5 h-4 w-4 shrink-0" />
          <span>{applyError}</span>
        </div>
      {/if}

      {#if applied}
        <div
          role="status"
          class="flex items-center gap-2.5 rounded-2xl border border-[var(--success)]/50 bg-[var(--success)]/10 p-3.5 text-xs font-medium text-[var(--success)]"
        >
          <CheckCircle2 class="h-5 w-5 shrink-0" />
          <span>Calibration applied successfully.</span>
        </div>
      {/if}
    {/if}
  </div>

  <!-- Sticky Bottom Action Bar -->
  <footer
    class="safe-bottom shrink-0 border-t border-[var(--border)] bg-[var(--surface)] px-4 py-3"
  >
    {#if step === 1}
      <div class="flex items-center gap-2.5">
        <button
          type="button"
          disabled={!canCalculate}
          onclick={calculateFit}
          class="flex min-h-[46px] flex-1 items-center justify-center gap-2 rounded-xl bg-[var(--accent)] px-4 text-sm font-semibold text-[var(--bg)] transition-opacity hover:opacity-95 disabled:opacity-40"
        >
          {#if calculating}
            <span
              class="h-4 w-4 animate-spin rounded-full border-2 border-[var(--bg)]/30 border-t-[var(--bg)]"
            ></span>
            <span>Calculating Fit…</span>
          {:else}
            <span>Calculate Fit</span>
            <ArrowRight class="h-4 w-4" />
          {/if}
        </button>
      </div>
      {#if enabledPoints.length < minPointsRequired}
        <p class="mt-1.5 text-center text-[11px] text-[var(--text-muted)]">
          Add or enable at least {minPointsRequired} calibration points for a degree-{degree} fit.
        </p>
      {/if}
    {:else if step === 2}
      <div class="flex items-center gap-2.5">
        <button
          type="button"
          onclick={() => (step = 1)}
          class="flex min-h-[46px] items-center justify-center gap-1.5 rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] px-4 text-sm font-semibold text-[var(--text)]"
        >
          <ArrowLeft class="h-4 w-4" />
          <span>Back to Peaks</span>
        </button>
        <button
          type="button"
          onclick={() => (step = 3)}
          class="flex min-h-[46px] flex-1 items-center justify-center gap-2 rounded-xl bg-[var(--accent)] px-4 text-sm font-semibold text-[var(--bg)]"
        >
          <span>Continue to Apply</span>
          <ArrowRight class="h-4 w-4" />
        </button>
      </div>
    {:else}
      <div class="flex items-center gap-2.5">
        <button
          type="button"
          onclick={() => (step = 2)}
          class="flex min-h-[46px] items-center justify-center gap-1.5 rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] px-4 text-sm font-semibold text-[var(--text)]"
        >
          <ArrowLeft class="h-4 w-4" />
          <span>Back</span>
        </button>

        {#if applied}
          <button
            type="button"
            onclick={closeView}
            class="flex min-h-[46px] flex-1 items-center justify-center gap-2 rounded-xl bg-[var(--success)] px-4 text-sm font-semibold text-[var(--bg)]"
          >
            <CheckCircle2 class="h-4 w-4" />
            <span>Done (Back to Spectrum)</span>
          </button>
        {:else}
          <button
            type="button"
            disabled={!canApply}
            onclick={applyCalibration}
            class="flex min-h-[46px] flex-1 items-center justify-center gap-2 rounded-xl bg-[var(--accent)] px-4 text-sm font-semibold text-[var(--bg)] disabled:opacity-40"
          >
            {#if applying}
              <span
                class="h-4 w-4 animate-spin rounded-full border-2 border-[var(--bg)]/30 border-t-[var(--bg)]"
              ></span>
              <span>Applying…</span>
            {:else}
              <Check class="h-4 w-4" />
              <span>Apply Calibration</span>
            {/if}
          </button>
        {/if}
      </div>
    {/if}
  </footer>
</div>
