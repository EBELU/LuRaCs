<script lang="ts">
  import { untrack } from 'svelte';
  import uPlot from 'uplot';
  import {
    Activity,
    FileOutput,
    Info,
    Pause,
    Play,
    Rows3,
    Save,
    SlidersHorizontal,
    Target,
    X,
  } from '@lucide/svelte';
  import type { SpectrogramFrame } from '$lib/bridge';
  import WaterfallCanvas from '$lib/plots/WaterfallCanvas.svelte';
  import { appStore, spectrogramStore } from '$lib/stores';
  import { BottomSheet, type SheetSnap } from '$lib/ui';
  import HistogramLutBar, { type ColormapName } from '$lib/ui/HistogramLutBar.svelte';
  import SgDialogs, { type SgDialogMode } from './SgDialogs.svelte';
  import SgRoisSheet from './SgRoisSheet.svelte';

  type SheetTab = 'rois' | 'info';

  // Plot & LUT state
  let colormap = $state<ColormapName>('Viridis');
  let logScale = $state(true);
  let lutMin = $state(0);
  let lutMax = $state(1);

  // Row selection & dialog state
  let selectRowsMode = $state(false);
  let selectedRowRange = $state<[number, number] | null>(null);
  let dialogMode = $state<SgDialogMode>(null);
  let exportForceAccumulated = $state(false);

  // BottomSheet state
  let sheetSnap = $state<SheetSnap>('peek');
  let activeSheetTab = $state<SheetTab>('rois');

  // uPlot top projection state
  let projHostEl = $state<HTMLDivElement | null>(null);
  let uplotInstance: uPlot | null = null;
  let currentLogScale = true;
  const PROJ_HEIGHT = 86;

  // Subscribe to Tier-1 binary spectrogram frames while mounted
  $effect(() => {
    const dbName = spectrogramStore.activeDbName;
    let cancelled = false;
    let cleanup: (() => void) | null = null;

    void untrack(() => spectrogramStore.subscribeFrames(dbName)).then((unsub) => {
      if (cancelled) {
        unsub();
      } else {
        cleanup = unsub;
      }
    });

    return () => {
      cancelled = true;
      cleanup?.();
    };
  });

  // Reset row selection if active spectrogram changes or row count shrinks below selection
  $effect(() => {
    const frame = spectrogramStore.activeFrame;
    if (!frame || frame.nRows === 0) {
      if (selectedRowRange !== null) selectedRowRange = null;
      return;
    }
    if (selectedRowRange) {
      const [s, e] = selectedRowRange;
      if (s >= frame.nRows || e >= frame.nRows) {
        selectedRowRange = [
          Math.min(s, frame.nRows - 1),
          Math.min(e, frame.nRows - 1),
        ];
      }
    }
  });

  function readCssVar(name: string, fallback: string): string {
    if (typeof document === 'undefined') return fallback;
    const val = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
    return val || fallback;
  }

  function hexWithAlpha(col: string, alphaHex: string): string {
    if (/^#[0-9a-fA-F]{6}$/.test(col)) {
      return `${col}${alphaHex}`;
    }
    return col;
  }

  function formatDose(doseSv: number): string {
    if (!Number.isFinite(doseSv)) return '—';
    const uSv = doseSv * 1e6;
    if (uSv >= 1000) return `${(uSv / 1000).toFixed(2)} mSv`;
    if (uSv >= 1) return `${uSv.toFixed(2)} µSv`;
    return `${(doseSv * 1e9).toFixed(1)} nSv`;
  }

  function formatDuration(sec: number): string {
    if (!Number.isFinite(sec) || sec < 0) return '0s';
    const s = Math.round(sec);
    const h = Math.floor(s / 3600);
    const m = Math.floor((s % 3600) / 60);
    const rem = s % 60;
    if (h > 0) return `${h}h ${m}m ${rem}s`;
    if (m > 0) return `${m}m ${rem}s`;
    return `${rem}s`;
  }

  function formatProjY(val: number): string {
    if (!Number.isFinite(val)) return '';
    const raw = currentLogScale ? Math.max(0, Math.pow(10, val) - 1) : val;
    if (raw >= 10000) return `${(raw / 1000).toFixed(0)}k`;
    if (raw >= 1000) return `${(raw / 1000).toFixed(1)}k`;
    if (raw >= 10) return raw.toFixed(0);
    return raw.toFixed(1);
  }

  // Compute waterfall stats + 40-bin histogram for HistogramLutBar & WaterfallCanvas
  const waterfallStats = $derived.by(() => {
    void spectrogramStore.frameSeq;
    const frame = spectrogramStore.activeFrame;
    const bins = 40;
    if (!frame || frame.nRows <= 0 || frame.channels <= 0) {
      return { dataMin: 0, dataMax: 100, histogram: [] as number[] };
    }

    const { waterfall, nRows, channels } = frame;
    const total = nRows * channels;
    let lo = Infinity;
    let hi = -Infinity;
    for (let i = 0; i < total; i++) {
      const v = waterfall[i];
      if (!Number.isFinite(v)) continue;
      if (v < lo) lo = v;
      if (v > hi) hi = v;
    }
    if (!Number.isFinite(lo)) lo = 0;
    if (!Number.isFinite(hi) || hi <= lo) hi = lo + 1;

    const safeLo = Math.max(0, lo);
    const safeHi = Math.max(safeLo + 1e-6, hi);
    const logLo = Math.log10(safeLo + 1);
    const logHi = Math.log10(safeHi + 1);
    const logSpan = Math.max(1e-6, logHi - logLo);
    const linSpan = Math.max(1e-6, safeHi - safeLo);

    const counts = new Float64Array(bins);
    // Stride if huge so histogram stays sub-millisecond at 20 Hz
    const stride = Math.max(1, Math.floor(total / 16384));
    for (let i = 0; i < total; i += stride) {
      const raw = waterfall[i];
      const v = Number.isFinite(raw) && raw > 0 ? raw : 0;
      const norm = logScale
        ? (Math.log10(v + 1) - logLo) / logSpan
        : (v - safeLo) / linSpan;
      const b = Math.min(bins - 1, Math.max(0, Math.floor(norm * bins)));
      counts[b] += 1;
    }

    let maxBin = 0;
    for (let b = 0; b < bins; b++) {
      if (counts[b] > maxBin) maxBin = counts[b];
    }
    const histogram: number[] = new Array(bins);
    const inv = maxBin > 0 ? 1 / maxBin : 0;
    for (let b = 0; b < bins; b++) {
      histogram[b] = counts[b] * inv;
    }

    return { dataMin: safeLo, dataMax: safeHi, histogram };
  });

  function buildProjectionData(
    frame: SpectrogramFrame | null,
    range: [number, number] | null,
    useLog: boolean,
  ): [number[], number[]] {
    if (!frame || frame.nRows <= 0 || frame.channels <= 0) {
      return [
        [0, 1],
        [0, 0],
      ];
    }
    const { nRows, channels, xKev, waterfall } = frame;
    const rStart = range ? Math.min(nRows - 1, Math.max(0, range[0])) : 0;
    const rEnd = range ? Math.min(nRows - 1, Math.max(rStart, range[1])) : nRows - 1;

    const xs: number[] = new Array(channels);
    const ys: number[] = new Array(channels);

    for (let c = 0; c < channels; c++) {
      xs[c] = Number.isFinite(xKev[c]) ? xKev[c] : c;
      let sum = 0;
      for (let r = rStart; r <= rEnd; r++) {
        const v = waterfall[r * channels + c];
        if (Number.isFinite(v) && v > 0) sum += v;
      }
      ys[c] = useLog ? Math.log10(sum + 1) : sum;
    }
    return [xs, ys];
  }

  // Creation $effect for top synchronized uPlot projection.
  // CRITICAL: initial data reads are wrapped in untrack() so 20 Hz frame updates
  // flow strictly via setData() without rebuilding the uPlot instance.
  $effect(() => {
    const host = projHostEl;
    const _theme = appStore.theme?.name ?? 'dark';
    void _theme;
    if (!host) return;

    const initial = untrack(() => ({
      data: buildProjectionData(spectrogramStore.activeFrame, selectedRowRange, logScale),
      log: logScale,
    }));
    currentLogScale = initial.log;

    const gridColor = readCssVar('--plot-grid', '#1e293b');
    const axisColor = readCssVar('--plot-axis', '#94a3b8');
    const seriesColor = readCssVar('--plot-series-0', '#38bdf8');
    const width = Math.max(180, host.clientWidth || 320);

    const opts: uPlot.Options = {
      width,
      height: PROJ_HEIGHT,
      padding: [6, 12, 2, 0],
      legend: { show: false },
      cursor: { show: false, drag: { x: false, y: false, setScale: false } },
      scales: {
        x: { time: false, auto: true },
        y: {
          auto: true,
          range: (_u, dataMin, dataMax) => {
            if (!Number.isFinite(dataMin) || !Number.isFinite(dataMax)) return [0, 1];
            if (dataMax <= 0) return [0, 1];
            return [0, dataMax * 1.08];
          },
        },
      },
      axes: [
        { show: false },
        {
          stroke: axisColor,
          grid: { stroke: gridColor, width: 1 },
          ticks: { stroke: gridColor, width: 1 },
          font: '9px ui-monospace, SFMono-Regular, Menlo, monospace',
          size: 38,
          values: (_u, vals) => vals.map((v) => formatProjY(v)),
        },
      ],
      series: [
        {},
        {
          label: 'Projection',
          stroke: seriesColor,
          fill: hexWithAlpha(seriesColor, '2a'),
          width: 1.5,
          points: { show: false },
        },
      ],
    };

    const u = new uPlot(opts, initial.data, host);
    uplotInstance = u;

    const ro = new ResizeObserver((entries) => {
      for (const entry of entries) {
        const w = Math.floor(entry.contentRect.width);
        if (w > 40 && uplotInstance) {
          uplotInstance.setSize({ width: w, height: PROJ_HEIGHT });
        }
      }
    });
    ro.observe(host);

    return () => {
      ro.disconnect();
      u.destroy();
      if (uplotInstance === u) {
        uplotInstance = null;
      }
    };
  });

  // Live 20 Hz update $effect: updates uPlot in-place via setData()
  $effect(() => {
    void spectrogramStore.frameSeq;
    const frame = spectrogramStore.activeFrame;
    const range = selectedRowRange;
    const useLog = logScale;
    currentLogScale = useLog;
    if (!uplotInstance) return;
    const nextData = buildProjectionData(frame, range, useLog);
    uplotInstance.setData(nextData, true);
  });

  // Toolbar actions
  async function handleTogglePause(): Promise<void> {
    const summary = spectrogramStore.activeSummary;
    if (!summary) {
      dialogMode = 'new';
      return;
    }
    try {
      const nextPaused = !summary.paused;
      await spectrogramStore.setPaused(summary.dbName, nextPaused);
      appStore.pushToast(
        nextPaused ? `Paused "${summary.dbName}"` : `Resumed "${summary.dbName}"`,
        'info',
        'Spectrogram',
      );
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to toggle spectrogram pause',
        'error',
        'Spectrogram',
      );
    }
  }

  async function handleCloseSpectrogram(): Promise<void> {
    const summary = spectrogramStore.activeSummary;
    if (!summary) return;
    const accepted = await appStore.confirm({
      title: 'Close Spectrogram',
      message: `Close active spectrogram "${summary.dbName}"? Unsaved in-memory rows will be cleared.`,
      confirmLabel: 'Close',
      destructive: true,
    });
    if (!accepted) return;
    try {
      await spectrogramStore.close(summary.dbName);
      selectedRowRange = null;
      selectRowsMode = false;
      appStore.pushToast(`Closed "${summary.dbName}"`, 'info', 'Spectrogram');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to close spectrogram',
        'error',
        'Spectrogram',
      );
    }
  }

  function openExportDialog(forceAccumulated = false): void {
    exportForceAccumulated = forceAccumulated;
    dialogMode = 'export';
  }

  const activeSummary = $derived(spectrogramStore.activeSummary);
  const activeFrame = $derived(spectrogramStore.activeFrame);
  const isPaused = $derived(Boolean(activeSummary?.paused ?? activeFrame?.isPaused));
  const sheetTitle = $derived(
    activeSheetTab === 'rois'
      ? `Sg ROIs (${spectrogramStore.rois.length})`
      : 'Info & Export',
  );
</script>

<div class="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden md:flex-row">
  <!-- Primary Spectrogram Column -->
  <div class="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
    <!-- Compact touch toolbar (min-h-[40px] pills) -->
    <div
      role="toolbar"
      aria-label="Spectrogram controls"
      class="flex shrink-0 items-center gap-1.5 overflow-x-auto border-b border-[var(--border)] bg-[var(--surface)] px-2.5 py-1.5"
    >
      <!-- Start / Pause / Resume -->
      <button
        type="button"
        onclick={handleTogglePause}
        class="flex min-h-[40px] shrink-0 items-center gap-1.5 rounded-full border px-3 text-xs font-semibold transition-colors {!activeSummary
          ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
          : isPaused
            ? 'border-[var(--success)]/70 bg-[var(--success)]/15 text-[var(--success)]'
            : 'border-[var(--warning)]/70 bg-[var(--warning)]/15 text-[var(--warning)]'}"
      >
        {#if !activeSummary}
          <Play class="h-3.5 w-3.5" />
          <span>Start</span>
        {:else if isPaused}
          <Play class="h-3.5 w-3.5" />
          <span>Resume</span>
        {:else}
          <Pause class="h-3.5 w-3.5" />
          <span>Pause</span>
        {/if}
      </button>

      <!-- New / Resize -->
      <button
        type="button"
        onclick={() => (dialogMode = activeSummary ? 'resize' : 'new')}
        class="flex min-h-[40px] shrink-0 items-center gap-1.5 rounded-full border border-[var(--border)] bg-[var(--bg)] px-3 text-xs font-medium text-[var(--text)] transition-colors hover:border-[var(--accent)]/60"
      >
        <SlidersHorizontal class="h-3.5 w-3.5 text-[var(--text-muted)]" />
        <span>New / Resize</span>
      </button>

      <!-- Log / Lin -->
      <button
        type="button"
        onclick={() => (logScale = !logScale)}
        aria-pressed={logScale}
        class="min-h-[40px] shrink-0 rounded-full border px-3 text-xs font-semibold transition-colors {logScale
          ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
          : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)] hover:text-[var(--text)]'}"
      >
        {logScale ? 'Log' : 'Lin'}
      </button>

      <!-- Select Rows toggle -->
      <button
        type="button"
        disabled={!activeFrame || activeFrame.nRows === 0}
        onclick={() => (selectRowsMode = !selectRowsMode)}
        aria-pressed={selectRowsMode}
        class="flex min-h-[40px] shrink-0 items-center gap-1.5 rounded-full border px-3 text-xs font-medium transition-colors disabled:opacity-40 {selectRowsMode
          ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
          : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)] hover:text-[var(--text)]'}"
      >
        <Rows3 class="h-3.5 w-3.5" />
        <span>Select Rows</span>
      </button>

      {#if selectedRowRange}
        <button
          type="button"
          onclick={() => (selectedRowRange = null)}
          title="Clear row selection"
          class="flex min-h-[40px] shrink-0 items-center gap-1 rounded-full border border-[var(--accent)]/50 bg-[var(--accent)]/10 px-2.5 text-[11px] font-medium text-[var(--accent)]"
        >
          <span class="num-mono">R{selectedRowRange[0]}–{selectedRowRange[1]}</span>
          <X class="h-3 w-3" />
        </button>
      {/if}

      <!-- Export -> Spectrum -->
      <button
        type="button"
        disabled={!activeSummary}
        onclick={() => openExportDialog(false)}
        class="flex min-h-[40px] shrink-0 items-center gap-1.5 rounded-full border border-[var(--border)] bg-[var(--bg)] px-3 text-xs font-medium text-[var(--text)] transition-colors hover:border-[var(--accent)]/60 disabled:opacity-40"
      >
        <FileOutput class="h-3.5 w-3.5 text-[var(--accent)]" />
        <span>Export → Spec</span>
      </button>

      <!-- Close active spectrogram -->
      {#if activeSummary}
        <button
          type="button"
          onclick={handleCloseSpectrogram}
          class="flex min-h-[40px] shrink-0 items-center gap-1 rounded-full border border-[var(--error)]/40 bg-[var(--error)]/10 px-3 text-xs font-medium text-[var(--error)] transition-colors hover:bg-[var(--error)]/20"
        >
          <X class="h-3.5 w-3.5" />
          <span>Close</span>
        </button>
      {/if}
    </div>

    <!-- Active spectrogram switcher (when multiple exist) -->
    {#if spectrogramStore.spectrograms.length > 1}
      <div
        role="tablist"
        aria-label="Active spectrograms"
        class="flex shrink-0 items-center gap-1.5 overflow-x-auto border-b border-[var(--border)]/70 bg-[var(--bg)] px-2.5 py-1.5"
      >
        {#each spectrogramStore.spectrograms as sg (sg.dbName)}
          {@const isSelected = activeSummary?.dbName === sg.dbName}
          <button
            type="button"
            role="tab"
            aria-selected={isSelected}
            onclick={() => spectrogramStore.setActiveDb(sg.dbName)}
            class="flex min-h-[32px] shrink-0 items-center gap-1.5 rounded-full border px-3 text-xs font-medium transition-colors {isSelected
              ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
              : 'border-[var(--border)] bg-[var(--surface)] text-[var(--text-muted)] hover:text-[var(--text)]'}"
          >
            <Activity class="h-3 w-3" />
            <span class="max-w-[140px] truncate">{sg.dbName}</span>
          </button>
        {/each}
      </div>
    {/if}

    <!-- Synchronized top compact uPlot spectrum projection -->
    <div class="relative shrink-0 border-b border-[var(--border)] bg-[var(--plot-bg)]">
      <div
        class="pointer-events-none absolute top-1 right-3.5 z-10 flex items-center gap-1.5 rounded bg-[var(--surface)]/80 px-1.5 py-0.5 text-[10px] font-medium text-[var(--text-muted)] backdrop-blur-xs"
      >
        {#if selectedRowRange}
          <span class="text-[var(--accent)]">
            Slice R{selectedRowRange[0]}–{selectedRowRange[1]}
          </span>
        {:else}
          <span>Accumulated Projection</span>
        {/if}
        <span class="text-[var(--border)]">·</span>
        <span>{logScale ? 'Log' : 'Lin'}</span>
      </div>
      <div bind:this={projHostEl} style="height: {PROJ_HEIGHT}px;" class="w-full"></div>
    </div>

    <!-- Primary 2D Waterfall Canvas -->
    <WaterfallCanvas
      frame={activeFrame}
      rois={spectrogramStore.rois}
      {colormap}
      {logScale}
      {lutMin}
      {lutMax}
      dataMin={waterfallStats.dataMin}
      dataMax={waterfallStats.dataMax}
      {selectRowsMode}
      bind:selectedRowRange
    />

    <!-- Interactive Histogram & LUT Control Bar -->
    <HistogramLutBar
      bind:colormap
      bind:logScale
      bind:lutMin
      bind:lutMax
      histogram={waterfallStats.histogram}
      dataMin={waterfallStats.dataMin}
      dataMax={waterfallStats.dataMax}
    />
  </div>

  <!-- 2-Tab BottomSheet (phone) / Side Panel (tablet/desktop) -->
  <BottomSheet bind:snap={sheetSnap} title={sheetTitle} desktopPosition="right" desktopWidth="340px">
    {#snippet headerExtra()}
      <div
        role="tablist"
        aria-label="Spectrogram details tabs"
        class="flex items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--bg)] p-0.5"
      >
        <button
          type="button"
          role="tab"
          aria-selected={activeSheetTab === 'rois'}
          onclick={() => (activeSheetTab = 'rois')}
          class="flex min-h-[28px] items-center gap-1 rounded-md px-2 text-[11px] font-medium transition-colors {activeSheetTab ===
          'rois'
            ? 'bg-[var(--accent)]/20 text-[var(--accent)]'
            : 'text-[var(--text-muted)] hover:text-[var(--text)]'}"
        >
          <Target class="h-3 w-3" />
          <span>Sg ROIs</span>
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={activeSheetTab === 'info'}
          onclick={() => (activeSheetTab = 'info')}
          class="flex min-h-[28px] items-center gap-1 rounded-md px-2 text-[11px] font-medium transition-colors {activeSheetTab ===
          'info'
            ? 'bg-[var(--accent)]/20 text-[var(--accent)]'
            : 'text-[var(--text-muted)] hover:text-[var(--text)]'}"
        >
          <Info class="h-3 w-3" />
          <span>Info & Export</span>
        </button>
      </div>
    {/snippet}

    {#if activeSheetTab === 'rois'}
      <SgRoisSheet />
    {:else}
      <div class="flex flex-col gap-3">
        {#if activeSummary}
          <!-- Active Spectrogram Metadata Card -->
          <div class="flex flex-col gap-2 rounded-xl border border-[var(--border)] bg-[var(--bg)] p-3">
            <div class="flex items-center justify-between gap-2">
              <div class="min-w-0">
                <p class="truncate text-sm font-semibold text-[var(--text)]">
                  {activeSummary.dbName}
                </p>
                <p class="truncate text-xs text-[var(--text-muted)]">
                  {activeSummary.instrument}
                </p>
              </div>
              <span
                class="shrink-0 rounded-full px-2.5 py-0.5 text-[11px] font-semibold {isPaused
                  ? 'bg-[var(--warning)]/15 text-[var(--warning)]'
                  : 'bg-[var(--success)]/15 text-[var(--success)]'}"
              >
                {isPaused ? 'Paused' : activeSummary.status || 'Running'}
              </span>
            </div>

            <div class="grid grid-cols-2 gap-2 pt-1 text-xs">
              <div class="rounded-lg border border-[var(--border)]/70 bg-[var(--surface)] px-2.5 py-1.5">
                <span class="block text-[10px] text-[var(--text-muted)]">Rows</span>
                <span class="num-mono font-semibold text-[var(--text)]">
                  {activeFrame?.nRows ?? activeSummary.nRows}
                </span>
              </div>
              <div class="rounded-lg border border-[var(--border)]/70 bg-[var(--surface)] px-2.5 py-1.5">
                <span class="block text-[10px] text-[var(--text-muted)]">Channels</span>
                <span class="num-mono font-semibold text-[var(--text)]">
                  {activeFrame?.channels ?? activeSummary.channels}
                </span>
              </div>
              <div class="rounded-lg border border-[var(--border)]/70 bg-[var(--surface)] px-2.5 py-1.5">
                <span class="block text-[10px] text-[var(--text-muted)]">Save Interval</span>
                <span class="num-mono font-semibold text-[var(--text)]">
                  {(activeFrame?.saveInterval ?? activeSummary.saveInterval).toFixed(1)} s
                </span>
              </div>
              <div class="rounded-lg border border-[var(--border)]/70 bg-[var(--surface)] px-2.5 py-1.5">
                <span class="block text-[10px] text-[var(--text-muted)]">Total Dose</span>
                <span class="num-mono font-semibold text-[var(--text)]">
                  {formatDose(activeFrame?.totalDoseSv ?? activeSummary.totalDoseSv)}
                </span>
              </div>
              <div class="col-span-2 rounded-lg border border-[var(--border)]/70 bg-[var(--surface)] px-2.5 py-1.5">
                <span class="block text-[10px] text-[var(--text-muted)]">Elapsed Duration</span>
                <span class="num-mono font-semibold text-[var(--text)]">
                  {formatDuration(activeSummary.duration)}
                </span>
              </div>
            </div>
          </div>

          <!-- Quick Export Actions -->
          <div class="flex flex-col gap-2">
            <span class="text-xs font-semibold text-[var(--text-muted)]">Export & Actions</span>

            <button
              type="button"
              onclick={() => openExportDialog(true)}
              class="flex min-h-[42px] items-center justify-center gap-2 rounded-xl border border-[var(--accent)]/60 bg-[var(--accent)]/15 px-3 text-xs font-semibold text-[var(--accent)] transition-colors hover:bg-[var(--accent)]/25"
            >
              <FileOutput class="h-4 w-4" />
              <span>Export Accumulated → Spectrum</span>
            </button>

            {#if selectedRowRange}
              <button
                type="button"
                onclick={() => openExportDialog(false)}
                class="flex min-h-[42px] items-center justify-center gap-2 rounded-xl bg-[var(--accent)] px-3 text-xs font-semibold text-[var(--bg)] transition-opacity hover:opacity-90"
              >
                <Rows3 class="h-4 w-4" />
                <span>
                  Export Selection (R{selectedRowRange[0]}–{selectedRowRange[1]}) → Spectrum
                </span>
              </button>
            {/if}

            <button
              type="button"
              onclick={() => openExportDialog(false)}
              class="flex min-h-[42px] items-center justify-center gap-2 rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-xs font-medium text-[var(--text)] transition-colors hover:border-[var(--accent)]/60"
            >
              <Save class="h-4 w-4 text-[var(--text-muted)]" />
              <span>Save / Export</span>
            </button>
          </div>
        {:else}
          <div
            class="flex flex-col items-center gap-3 rounded-xl border border-dashed border-[var(--border)] bg-[var(--bg)]/60 px-4 py-6 text-center"
          >
            <p class="text-xs text-[var(--text-muted)]">No active spectrogram session.</p>
            <button
              type="button"
              onclick={() => (dialogMode = 'new')}
              class="flex min-h-[40px] items-center gap-1.5 rounded-xl bg-[var(--accent)] px-4 text-xs font-semibold text-[var(--bg)]"
            >
              <Play class="h-3.5 w-3.5" />
              <span>Start New Spectrogram</span>
            </button>
          </div>
        {/if}
      </div>
    {/if}
  </BottomSheet>
</div>

<!-- Modals for New/Resize Spectrogram & Export to 1D Spectrum -->
<SgDialogs
  mode={dialogMode}
  selectedRowRange={exportForceAccumulated ? null : selectedRowRange}
  onClose={() => {
    dialogMode = null;
    exportForceAccumulated = false;
  }}
/>
