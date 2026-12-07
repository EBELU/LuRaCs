<script lang="ts">
  import {
    Calculator,
    Minus,
    Plus,
    Trash2,
    TrendingDown,
    TrendingUp,
  } from '@lucide/svelte';
  import type { SpectrogramRoiDto } from '$lib/bridge';
  import { appStore, spectrogramStore } from '$lib/stores';
  import { NumericStepper } from '$lib/ui';

  interface RoiMetrics {
    cps: number;
    totalCounts: number;
    series: number[];
    trendPct: number;
  }

  type CalcOp = 'ratio' | 'diff' | 'net';

  const ROI_FALLBACK_COLORS = [
    'var(--plot-series-0)',
    'var(--plot-series-1)',
    'var(--plot-series-2)',
    'var(--plot-series-3)',
    'var(--plot-series-4)',
    'var(--plot-series-5)',
  ];

  // Add ROI form state
  let showAddForm = $state(false);
  let newAlias = $state('');
  let newXLow = $state(580);
  let newXHigh = $state(740);
  let addingRoi = $state(false);

  // CalcRoi state
  let calcOp = $state<CalcOp>('ratio');
  let calcRoiATag = $state<string>('');
  let calcRoiBTag = $state<string>('');
  let calcNetScale = $state<number>(1.0);

  // Keep default CalcRoi selections synced when ROI list changes
  $effect(() => {
    const rois = spectrogramStore.rois;
    if (rois.length === 0) {
      calcRoiATag = '';
      calcRoiBTag = '';
      return;
    }
    if (!rois.some((r) => r.tag === calcRoiATag)) {
      calcRoiATag = rois[0].tag;
    }
    if (!rois.some((r) => r.tag === calcRoiBTag)) {
      calcRoiBTag = (rois[1] ?? rois[0]).tag;
    }
  });

  function formatNumber(n: number): string {
    if (!Number.isFinite(n)) return '—';
    const abs = Math.abs(n);
    if (abs >= 100000) return `${(n / 1000).toFixed(1)}k`;
    if (abs >= 1000) return n.toFixed(0);
    if (abs >= 100) return n.toFixed(1);
    if (abs >= 1) return n.toFixed(2);
    return n.toFixed(3);
  }

  function findLoggerCountsMap(): Record<string, Array<number | null>> | null {
    const summary = spectrogramStore.activeSummary;
    const byLogger = spectrogramStore.roiCountsByLogger;
    if (summary) {
      if (byLogger[summary.dbName]) return byLogger[summary.dbName];
      if (byLogger[summary.instrument]) return byLogger[summary.instrument];
    }
    const keys = Object.keys(byLogger);
    return keys.length > 0 ? byLogger[keys[0]] : null;
  }

  function computeRoiMetrics(roi: SpectrogramRoiDto): RoiMetrics {
    const frame = spectrogramStore.activeFrame;
    const summary = spectrogramStore.activeSummary;
    const interval = Math.max(0.05, frame?.saveInterval ?? summary?.saveInterval ?? 1.0);

    // 1. Prefer backend-pushed SpectrogramRoiCounts if present
    const loggerMap = findLoggerCountsMap();
    const rawSeries = loggerMap ? (loggerMap[roi.tag] ?? loggerMap[roi.alias] ?? null) : null;
    if (rawSeries && rawSeries.length > 0) {
      const series: number[] = [];
      let total = 0;
      for (const v of rawSeries) {
        const num = v !== null && Number.isFinite(v) ? v : 0;
        series.push(num);
        total += num;
      }
      const latest = series[series.length - 1] ?? 0;
      const cps = latest / interval;
      const trendPct = computeTrendPct(series);
      return { cps, totalCounts: total, series: series.slice(-32), trendPct };
    }

    // 2. Fallback: compute directly from active binary waterfall frame
    if (!frame || frame.nRows === 0 || frame.channels === 0) {
      return { cps: 0, totalCounts: 0, series: [], trendPct: 0 };
    }

    const loKev = Math.min(roi.xLow, roi.xHigh);
    const hiKev = Math.max(roi.xLow, roi.xHigh);
    const { xKev, waterfall, nRows, channels } = frame;

    let chStart = channels;
    let chEnd = -1;
    for (let c = 0; c < channels; c++) {
      if (xKev[c] >= loKev) {
        chStart = c;
        break;
      }
    }
    for (let c = channels - 1; c >= chStart; c--) {
      if (xKev[c] <= hiKev) {
        chEnd = c;
        break;
      }
    }
    if (chStart > chEnd) {
      return { cps: 0, totalCounts: 0, series: new Array(Math.min(32, nRows)).fill(0), trendPct: 0 };
    }

    const series: number[] = new Array(nRows);
    let total = 0;
    for (let r = 0; r < nRows; r++) {
      const base = r * channels;
      let rowSum = 0;
      for (let c = chStart; c <= chEnd; c++) {
        const val = waterfall[base + c];
        if (Number.isFinite(val)) rowSum += val;
      }
      series[r] = rowSum;
      total += rowSum;
    }

    const latest = series[series.length - 1] ?? 0;
    const cps = latest / interval;
    const trendPct = computeTrendPct(series);
    return { cps, totalCounts: total, series: series.slice(-32), trendPct };
  }

  function computeTrendPct(series: number[]): number {
    if (series.length < 4) return 0;
    const win = Math.min(5, Math.floor(series.length / 2));
    let prevSum = 0;
    let currSum = 0;
    for (let i = 0; i < win; i++) {
      currSum += series[series.length - 1 - i];
      prevSum += series[series.length - 1 - win - i];
    }
    const prevAvg = prevSum / win;
    const currAvg = currSum / win;
    if (prevAvg <= 1e-6) return currAvg > 0 ? 100 : 0;
    return ((currAvg - prevAvg) / prevAvg) * 100;
  }

  function buildSparklinePoints(series: number[]): string {
    if (series.length < 2) return '';
    let min = Infinity;
    let max = -Infinity;
    for (const v of series) {
      if (v < min) min = v;
      if (v > max) max = v;
    }
    const span = Math.max(1e-6, max - min);
    const w = 64;
    const h = 20;
    return series
      .map((v, idx) => {
        const x = (idx / (series.length - 1)) * w;
        const y = h - 2 - ((v - min) / span) * (h - 4);
        return `${x.toFixed(1)},${y.toFixed(1)}`;
      })
      .join(' ');
  }

  const metricsByTag = $derived.by(() => {
    // Depend on frameSeq & roiCountsByLogger for live updates
    void spectrogramStore.frameSeq;
    void spectrogramStore.roiCountsByLogger;
    const map = new Map<string, RoiMetrics>();
    for (const roi of spectrogramStore.rois) {
      map.set(roi.tag, computeRoiMetrics(roi));
    }
    return map;
  });

  const calcResult = $derived.by(() => {
    const mA = metricsByTag.get(calcRoiATag);
    const mB = metricsByTag.get(calcRoiBTag);
    if (!mA || !mB) {
      return { cpsVal: null as number | null, totalVal: null as number | null, formula: '' };
    }
    if (calcOp === 'ratio') {
      const cpsVal = mB.cps > 1e-6 ? mA.cps / mB.cps : null;
      const totalVal = mB.totalCounts > 1e-6 ? mA.totalCounts / mB.totalCounts : null;
      return { cpsVal, totalVal, formula: 'A / B' };
    }
    if (calcOp === 'diff') {
      return {
        cpsVal: mA.cps - mB.cps,
        totalVal: mA.totalCounts - mB.totalCounts,
        formula: 'A − B',
      };
    }
    return {
      cpsVal: mA.cps - calcNetScale * mB.cps,
      totalVal: mA.totalCounts - calcNetScale * mB.totalCounts,
      formula: `A − ${calcNetScale.toFixed(2)}·B`,
    };
  });

  async function handleAddRoi(): Promise<void> {
    const lo = Math.min(newXLow, newXHigh);
    const hi = Math.max(newXLow, newXHigh);
    if (hi - lo < 1) {
      appStore.pushToast('Upper bound must be greater than lower bound.', 'warning', 'Sg ROI');
      return;
    }
    addingRoi = true;
    try {
      const alias = newAlias.trim() || null;
      await spectrogramStore.addRoi(lo, hi, alias);
      appStore.pushToast(
        `Added Sg ROI ${alias ?? `${lo.toFixed(0)}–${hi.toFixed(0)} keV`}`,
        'success',
        'Sg ROI',
      );
      newAlias = '';
      showAddForm = false;
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to add spectrogram ROI',
        'error',
        'Sg ROI',
      );
    } finally {
      addingRoi = false;
    }
  }

  async function handleDeleteRoi(roi: SpectrogramRoiDto): Promise<void> {
    try {
      await spectrogramStore.removeRoi(roi.tag);
      appStore.pushToast(`Removed ROI "${roi.alias || roi.tag}"`, 'info', 'Sg ROI');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to remove spectrogram ROI',
        'error',
        'Sg ROI',
      );
    }
  }

  async function handleClearAllRois(): Promise<void> {
    const accepted = await appStore.confirm({
      title: 'Clear Spectrogram ROIs',
      message: `Remove all ${spectrogramStore.rois.length} spectrogram ROIs?`,
      confirmLabel: 'Clear All',
      destructive: true,
    });
    if (!accepted) return;
    try {
      await spectrogramStore.clearRois();
      appStore.pushToast('Cleared all spectrogram ROIs', 'info', 'Sg ROI');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to clear ROIs',
        'error',
        'Sg ROI',
      );
    }
  }
</script>

<div class="flex flex-col gap-3">
  <!-- Header actions -->
  <div class="flex items-center justify-between gap-2">
    <span class="text-xs font-semibold text-[var(--text-muted)]">
      Active ROIs ({spectrogramStore.rois.length})
    </span>
    <div class="flex items-center gap-1.5">
      {#if spectrogramStore.rois.length > 1}
        <button
          type="button"
          onclick={handleClearAllRois}
          class="min-h-[34px] rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 text-xs font-medium text-[var(--text-muted)] transition-colors hover:border-[var(--error)]/60 hover:text-[var(--error)]"
        >
          Clear
        </button>
      {/if}
      <button
        type="button"
        onclick={() => (showAddForm = !showAddForm)}
        class="flex min-h-[34px] items-center gap-1 rounded-lg border px-2.5 text-xs font-semibold transition-colors {showAddForm
          ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
          : 'border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] hover:border-[var(--accent)]/60'}"
      >
        <Plus class="h-3.5 w-3.5" />
        <span>Add ROI</span>
      </button>
    </div>
  </div>

  <!-- Add ROI collapsible form -->
  {#if showAddForm}
    <div class="flex flex-col gap-2.5 rounded-xl border border-[var(--accent)]/40 bg-[var(--bg)] p-3">
      <div class="flex flex-col gap-1">
        <label for="sg-roi-alias" class="text-xs font-medium text-[var(--text-muted)]">
          Label / Alias (optional)
        </label>
        <input
          id="sg-roi-alias"
          type="text"
          bind:value={newAlias}
          placeholder="e.g. Cs-137 or K-40"
          class="min-h-[40px] rounded-xl border border-[var(--border)] bg-[var(--surface)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
        />
      </div>

      <div class="grid grid-cols-1 gap-2 sm:grid-cols-2">
        <NumericStepper
          bind:value={newXLow}
          min={0}
          max={4000}
          step={10}
          precision={1}
          unit="keV"
          label="Low Energy"
        />
        <NumericStepper
          bind:value={newXHigh}
          min={1}
          max={4000}
          step={10}
          precision={1}
          unit="keV"
          label="High Energy"
        />
      </div>

      <div class="flex justify-end gap-2 pt-1">
        <button
          type="button"
          onclick={() => (showAddForm = false)}
          class="min-h-[38px] rounded-xl border border-[var(--border)] px-3 text-xs font-medium text-[var(--text-muted)] hover:text-[var(--text)]"
        >
          Cancel
        </button>
        <button
          type="button"
          disabled={addingRoi}
          onclick={handleAddRoi}
          class="min-h-[38px] rounded-xl bg-[var(--accent)] px-4 text-xs font-semibold text-[var(--bg)] transition-opacity hover:opacity-90 disabled:opacity-50"
        >
          {addingRoi ? 'Adding…' : 'Create ROI'}
        </button>
      </div>
    </div>
  {/if}

  <!-- ROI List -->
  {#if spectrogramStore.rois.length === 0}
    <div
      class="rounded-xl border border-dashed border-[var(--border)] bg-[var(--bg)]/60 px-3 py-5 text-center text-xs text-[var(--text-muted)]"
    >
      No spectrogram ROIs defined yet. Tap <strong>Add ROI</strong> to track an energy band.
    </div>
  {:else}
    <div class="flex flex-col gap-2">
      {#each spectrogramStore.rois as roi, idx (roi.tag)}
        {@const metrics = metricsByTag.get(roi.tag) ?? {
          cps: 0,
          totalCounts: 0,
          series: [],
          trendPct: 0,
        }}
        {@const colorVar = ROI_FALLBACK_COLORS[idx % ROI_FALLBACK_COLORS.length]}
        {@const sparkPts = buildSparklinePoints(metrics.series)}
        <div
          class="flex items-center justify-between gap-2 rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 py-2.5"
        >
          <div class="flex min-w-0 flex-1 flex-col gap-0.5">
            <div class="flex items-center gap-1.5">
              <span
                class="h-2.5 w-2.5 shrink-0 rounded-full"
                style="background-color: {colorVar};"
              ></span>
              <span class="truncate text-xs font-semibold text-[var(--text)]">
                {roi.alias || roi.tag}
              </span>
              <span class="num-mono shrink-0 text-[10px] text-[var(--text-muted)]">
                {roi.xLow.toFixed(0)}–{roi.xHigh.toFixed(0)} keV
              </span>
            </div>

            <div class="flex flex-wrap items-center gap-2 text-[11px]">
              <span class="num-mono font-semibold text-[var(--text)]">
                {formatNumber(metrics.cps)}
                <span class="font-normal text-[var(--text-muted)]">cps</span>
              </span>
              <span class="text-[var(--border)]">·</span>
              <span class="num-mono text-[var(--text-muted)]">
                Σ {formatNumber(metrics.totalCounts)}
              </span>
              <span
                class="num-mono inline-flex items-center gap-0.5 rounded px-1 py-0.5 text-[10px] font-medium {metrics.trendPct >
                5
                  ? 'bg-[var(--warning)]/15 text-[var(--warning)]'
                  : metrics.trendPct < -5
                    ? 'bg-[var(--success)]/15 text-[var(--success)]'
                    : 'bg-[var(--surface-raised)] text-[var(--text-muted)]'}"
              >
                {#if metrics.trendPct > 5}
                  <TrendingUp class="h-2.5 w-2.5" />
                {:else if metrics.trendPct < -5}
                  <TrendingDown class="h-2.5 w-2.5" />
                {:else}
                  <Minus class="h-2.5 w-2.5" />
                {/if}
                {metrics.trendPct >= 0 ? '+' : ''}{metrics.trendPct.toFixed(0)}%
              </span>
            </div>
          </div>

          <!-- Inline trend sparkline + Delete -->
          <div class="flex shrink-0 items-center gap-2">
            {#if sparkPts}
              <svg
                width="64"
                height="20"
                viewBox="0 0 64 20"
                aria-hidden="true"
                class="hidden sm:block"
              >
                <polyline
                  fill="none"
                  stroke={colorVar}
                  stroke-width="1.5"
                  stroke-linecap="round"
                  stroke-linejoin="round"
                  points={sparkPts}
                />
              </svg>
            {/if}

            <button
              type="button"
              onclick={() => handleDeleteRoi(roi)}
              aria-label="Delete ROI {roi.alias || roi.tag}"
              class="flex min-h-[36px] min-w-[36px] items-center justify-center rounded-lg border border-[var(--border)] bg-[var(--surface)] text-[var(--text-muted)] transition-colors hover:border-[var(--error)]/60 hover:text-[var(--error)]"
            >
              <Trash2 class="h-3.5 w-3.5" />
            </button>
          </div>
        </div>
      {/each}
    </div>
  {/if}

  <!-- CalcRoi Panel -->
  {#if spectrogramStore.rois.length >= 2}
    <div class="flex flex-col gap-2.5 rounded-xl border border-[var(--border)] bg-[var(--bg)] p-3">
      <div class="flex items-center justify-between gap-2">
        <div class="flex items-center gap-1.5">
          <Calculator class="h-3.5 w-3.5 text-[var(--accent)]" />
          <span class="text-xs font-semibold tracking-wide text-[var(--text)] uppercase">
            CalcRoi
          </span>
        </div>

        <div class="flex items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--surface)] p-0.5">
          {#each [
            { id: 'ratio', label: 'Ratio' },
            { id: 'diff', label: 'Diff' },
            { id: 'net', label: 'Net' },
          ] as const as item (item.id)}
            <button
              type="button"
              onclick={() => (calcOp = item.id)}
              class="min-h-[26px] rounded-md px-2 text-[11px] font-medium transition-colors {calcOp ===
              item.id
                ? 'bg-[var(--accent)]/20 text-[var(--accent)]'
                : 'text-[var(--text-muted)] hover:text-[var(--text)]'}"
            >
              {item.label}
            </button>
          {/each}
        </div>
      </div>

      <div class="grid grid-cols-2 gap-2">
        <label class="flex flex-col gap-1">
          <span class="text-[10px] font-medium text-[var(--text-muted)]">ROI A</span>
          <select
            bind:value={calcRoiATag}
            class="min-h-[36px] rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2 text-xs text-[var(--text)] outline-none focus:border-[var(--accent)]"
          >
            {#each spectrogramStore.rois as roi (roi.tag)}
              <option value={roi.tag}>{roi.alias || roi.tag}</option>
            {/each}
          </select>
        </label>

        <label class="flex flex-col gap-1">
          <span class="text-[10px] font-medium text-[var(--text-muted)]">ROI B</span>
          <select
            bind:value={calcRoiBTag}
            class="min-h-[36px] rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2 text-xs text-[var(--text)] outline-none focus:border-[var(--accent)]"
          >
            {#each spectrogramStore.rois as roi (roi.tag)}
              <option value={roi.tag}>{roi.alias || roi.tag}</option>
            {/each}
          </select>
        </label>
      </div>

      {#if calcOp === 'net'}
        <NumericStepper
          bind:value={calcNetScale}
          min={0.05}
          max={10}
          step={0.05}
          precision={2}
          label="Background scale k"
        />
      {/if}

      <div
        class="flex items-center justify-between gap-2 rounded-lg border border-[var(--border)]/80 bg-[var(--surface)] px-3 py-2"
      >
        <div class="flex flex-col">
          <span class="text-[10px] text-[var(--text-muted)]">
            {calcResult.formula} (Live CPS)
          </span>
          <span class="num-mono text-base font-bold text-[var(--accent)]">
            {calcResult.cpsVal !== null ? formatNumber(calcResult.cpsVal) : '—'}
            {#if calcOp !== 'ratio' && calcResult.cpsVal !== null}
              <span class="text-[11px] font-normal text-[var(--text-muted)]">cps</span>
            {/if}
          </span>
        </div>

        <div class="flex flex-col text-right">
          <span class="text-[10px] text-[var(--text-muted)]">Accumulated</span>
          <span class="num-mono text-sm font-semibold text-[var(--text)]">
            {calcResult.totalVal !== null ? formatNumber(calcResult.totalVal) : '—'}
          </span>
        </div>
      </div>
    </div>
  {/if}
</div>
