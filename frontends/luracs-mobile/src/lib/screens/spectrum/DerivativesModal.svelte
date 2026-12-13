<script lang="ts">
  import uPlot from 'uplot';
  import { stepMidPath } from '$lib/plots/stepMidPath';
  import { LineChart, RotateCcw, X } from '@lucide/svelte';
  import type { DetectedPeakDto } from '$lib/bridge';
  import { appStore, roisStore } from '$lib/stores';

  interface Props {
    onclose: () => void;
  }

  let { onclose }: Props = $props();

  let host1 = $state<HTMLDivElement | null>(null);
  let host2 = $state<HTMLDivElement | null>(null);
  let host3 = $state<HTMLDivElement | null>(null);
  let showLog = $state(false);

  const diag = $derived(roisStore.peakSearchDiagnostics);

  let plots: uPlot[] = [];

  function readCssVar(name: string, fallback: string): string {
    if (typeof document === 'undefined') return fallback;
    const val = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
    return val || fallback;
  }

  function drawPeakOverlays(u: uPlot, peaks: DetectedPeakDto[], drawZeroLine: boolean): void {
    const ctx = u.ctx;
    const dpr = uPlot.pxRatio;
    const { left, top, width, height } = u.bbox;
    if (width <= 0 || height <= 0) return;

    ctx.save();
    ctx.beginPath();
    ctx.rect(left, top, width, height);
    ctx.clip();

    if (drawZeroLine) {
      const y0 = u.valToPos(0, 'y', true);
      if (y0 >= top && y0 <= top + height) {
        ctx.strokeStyle = readCssVar('--plot-axis', '#94a3b8');
        ctx.globalAlpha = 0.45;
        ctx.lineWidth = 1 * dpr;
        ctx.setLineDash([4 * dpr, 4 * dpr]);
        ctx.beginPath();
        ctx.moveTo(left, y0);
        ctx.lineTo(left + width, y0);
        ctx.stroke();
        ctx.setLineDash([]);
        ctx.globalAlpha = 1;
      }
    }

    const warn = readCssVar('--warning', '#fbbf24');
    for (const pk of peaks) {
      const x0 = u.valToPos(pk.xLow, 'x', true);
      const x1 = u.valToPos(pk.xHigh, 'x', true);
      const xc = u.valToPos(pk.xCenter, 'x', true);

      if (Number.isFinite(x0) && Number.isFinite(x1)) {
        ctx.fillStyle = warn;
        ctx.globalAlpha = 0.12;
        ctx.fillRect(Math.min(x0, x1), top, Math.abs(x1 - x0), height);
      }
      if (Number.isFinite(xc) && xc >= left && xc <= left + width) {
        ctx.strokeStyle = warn;
        ctx.globalAlpha = 0.85;
        ctx.lineWidth = 1.25 * dpr;
        ctx.setLineDash([3 * dpr, 3 * dpr]);
        ctx.beginPath();
        ctx.moveTo(xc, top);
        ctx.lineTo(xc, top + height);
        ctx.stroke();
        ctx.setLineDash([]);
      }
    }

    ctx.restore();
  }

  function resetAllZoom(): void {
    if (!diag || diag.xAxis.length < 2) return;
    const min = diag.xAxis[0];
    const max = diag.xAxis[diag.xAxis.length - 1];
    for (const p of plots) {
      p.setScale('x', { min, max });
    }
  }

  $effect(() => {
    const d = diag;
    const h1 = host1;
    const h2 = host2;
    const h3 = host3;
    const _theme = appStore.theme?.name ?? 'dark';
    if (!d || !h1 || !h2 || !h3 || d.xAxis.length < 2) return;

    const sync = uPlot.sync('peak-derivatives-modal');
    const gridColor = readCssVar('--plot-grid', '#1e293b');
    const axisColor = readCssVar('--plot-axis', '#94a3b8');
    const c0 = readCssVar('--plot-series-0', '#38bdf8');
    const c1 = readCssVar('--plot-series-2', '#34d399');
    const c2 = readCssVar('--plot-series-3', '#c084fc');

    const xs = new Float64Array(d.xAxis);
    const specY = new Float64Array(d.spectrumY);
    const primY = new Float64Array(d.primaryTrace);
    const secY = new Float64Array(d.secondaryTrace);

    const makeOpts = (
      host: HTMLDivElement,
      label: string,
      stroke: string,
      stepped: boolean,
      drawZero: boolean,
      showXAxis: boolean,
    ): uPlot.Options => {
      const w = Math.max(220, host.clientWidth || 320);
      const h = Math.max(120, host.clientHeight || 150);
      return {
        width: w,
        height: h,
        padding: [8, 12, showXAxis ? 4 : 0, 4],
        legend: { show: false },
        cursor: {
          sync: { key: sync.key, setSeries: false },
          drag: { x: true, y: false, setScale: true },
        },
        scales: {
          x: { time: false },
          y: { auto: true },
        },
        axes: [
          {
            show: showXAxis,
            stroke: axisColor,
            grid: { stroke: gridColor, width: 1 },
            ticks: { stroke: gridColor, width: 1 },
            font: '10px ui-monospace, monospace',
            size: showXAxis ? 26 : 6,
          },
          {
            stroke: axisColor,
            grid: { stroke: gridColor, width: 1 },
            ticks: { stroke: gridColor, width: 1 },
            font: '10px ui-monospace, monospace',
            size: 48,
          },
        ],
        series: [
          {},
          {
            label,
            stroke,
            width: 1.6,
            paths: stepped ? stepMidPath : undefined,
            points: { show: false },
          },
        ],
        hooks: {
          draw: [(u) => drawPeakOverlays(u, d.peaks, drawZero)],
        },
      };
    };

    const u1 = new uPlot(makeOpts(h1, 'Spectrum', c0, true, false, false), [xs, specY], h1);
    const u2 = new uPlot(makeOpts(h2, d.primaryLabel, c1, false, true, false), [xs, primY], h2);
    const u3 = new uPlot(makeOpts(h3, d.secondaryLabel, c2, false, true, true), [xs, secY], h3);

    sync.sub(u1);
    sync.sub(u2);
    sync.sub(u3);
    plots = [u1, u2, u3];

    // Touch pan + 2-finger pinch zoom across all 3 synced plots (uPlot cursor.drag is mouse-only)
    const fullMin = xs.length > 0 ? xs[0] : 0;
    const fullMax = xs.length > 1 ? xs[xs.length - 1] : fullMin + 1;
    const setSyncedX = (min: number, max: number) => {
      const span = Math.max((fullMax - fullMin) * 0.01, max - min);
      const lo = Math.max(fullMin, Math.min(fullMax - span, min));
      const hi = Math.min(fullMax, lo + span);
      for (const p of plots) {
        p.setScale('x', { min: lo, max: hi });
      }
    };
    const cleanupTouch: Array<() => void> = [];
    for (const [host, u] of [
      [h1, u1],
      [h2, u2],
      [h3, u3],
    ] as const) {
      const ptrs = new Map<number, { x: number; y: number }>();
      let pan: { id: number; startX: number; min: number; max: number } | null = null;
      let pinch: { dist: number; min: number; max: number } | null = null;
      const onDown = (e: PointerEvent) => {
        if (e.pointerType === 'mouse') return;
        host.setPointerCapture(e.pointerId);
        ptrs.set(e.pointerId, { x: e.clientX, y: e.clientY });
        const curMin = u.scales.x.min ?? fullMin;
        const curMax = u.scales.x.max ?? fullMax;
        if (ptrs.size === 2) {
          pan = null;
          const [a, b] = Array.from(ptrs.values());
          pinch = { dist: Math.max(10, Math.hypot(b.x - a.x, b.y - a.y)), min: curMin, max: curMax };
        } else if (ptrs.size === 1) {
          pan = { id: e.pointerId, startX: e.clientX, min: curMin, max: curMax };
        }
      };
      const onMove = (e: PointerEvent) => {
        if (!ptrs.has(e.pointerId)) return;
        ptrs.set(e.pointerId, { x: e.clientX, y: e.clientY });
        if (ptrs.size === 2 && pinch) {
          const [a, b] = Array.from(ptrs.values());
          const d = Math.max(10, Math.hypot(b.x - a.x, b.y - a.y));
          const mid = (pinch.min + pinch.max) / 2;
          const half = ((pinch.max - pinch.min) * (pinch.dist / d)) / 2;
          setSyncedX(mid - half, mid + half);
        } else if (pan && pan.id === e.pointerId) {
          const w = Math.max(1, u.bbox.width / uPlot.pxRatio);
          const dx = e.clientX - pan.startX;
          const delta = -(dx / w) * (pan.max - pan.min);
          setSyncedX(pan.min + delta, pan.max + delta);
        }
      };
      const onUp = (e: PointerEvent) => {
        if (host.hasPointerCapture(e.pointerId)) host.releasePointerCapture(e.pointerId);
        ptrs.delete(e.pointerId);
        if (ptrs.size < 2) pinch = null;
        if (pan?.id === e.pointerId) pan = null;
      };
      host.addEventListener('pointerdown', onDown);
      host.addEventListener('pointermove', onMove);
      host.addEventListener('pointerup', onUp);
      host.addEventListener('pointercancel', onUp);
      cleanupTouch.push(() => {
        host.removeEventListener('pointerdown', onDown);
        host.removeEventListener('pointermove', onMove);
        host.removeEventListener('pointerup', onUp);
        host.removeEventListener('pointercancel', onUp);
      });
    }

    const ro = new ResizeObserver(() => {
      const pairs: Array<[uPlot, HTMLDivElement]> = [
        [u1, h1],
        [u2, h2],
        [u3, h3],
      ];
      for (const [u, el] of pairs) {
        const w = Math.floor(el.clientWidth);
        const h = Math.floor(el.clientHeight);
        if (w > 40 && h > 40) {
          u.setSize({ width: w, height: h });
        }
      }
    });
    ro.observe(h1);
    ro.observe(h2);
    ro.observe(h3);

    return () => {
      for (const fn of cleanupTouch) fn();
      ro.disconnect();
      sync.unsub(u1);
      sync.unsub(u2);
      sync.unsub(u3);
      u1.destroy();
      u2.destroy();
      u3.destroy();
      plots = [];
    };
  });

  function handleKeyDown(e: KeyboardEvent): void {
    if (e.key === 'Escape') {
      onclose();
    }
  }
</script>

<svelte:window onkeydown={handleKeyDown} />

<div
  role="dialog"
  aria-modal="true"
  aria-labelledby="derivatives-modal-title"
  class="fixed inset-0 z-50 flex flex-col bg-[var(--bg)]/98 backdrop-blur-sm"
>
  <!-- Top bar -->
  <header
    class="safe-top flex shrink-0 items-center justify-between gap-2 border-b border-[var(--border)] bg-[var(--surface)] px-4 py-2.5"
  >
    <div class="flex min-w-0 items-center gap-2.5">
      <div
        class="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-[var(--warning)]/15 text-[var(--warning)]"
      >
        <LineChart class="h-5 w-5" />
      </div>
      <div class="min-w-0">
        <h2 id="derivatives-modal-title" class="truncate text-sm font-semibold text-[var(--text)]">
          Peak Search Derivatives
        </h2>
        {#if diag}
          <p class="truncate text-[11px] text-[var(--text-muted)]">
            {diag.spectrumName} · {diag.peaks.length} peaks · {diag.isMultiscale
              ? 'Multi-Scale'
              : 'Single-Scale'}
          </p>
        {/if}
      </div>
    </div>

    <div class="flex shrink-0 items-center gap-1.5">
      <button
        type="button"
        onclick={resetAllZoom}
        class="flex min-h-[40px] items-center gap-1.5 rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] px-3 text-xs font-semibold text-[var(--text)]"
      >
        <RotateCcw class="h-3.5 w-3.5 text-[var(--accent)]" />
        <span class="hidden sm:inline">Reset Zoom</span>
      </button>

      {#if diag?.logInfo}
        <button
          type="button"
          onclick={() => (showLog = !showLog)}
          class="min-h-[40px] rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] px-3 text-xs font-semibold text-[var(--text)]"
        >
          {showLog ? 'Hide Log' : 'Log'}
        </button>
      {/if}

      <button
        type="button"
        onclick={onclose}
        aria-label="Close Derivatives Modal"
        class="flex min-h-[40px] min-w-[40px] items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)]"
      >
        <X class="h-5 w-5" />
      </button>
    </div>
  </header>

  <!-- Body: 3 stacked synchronized uPlot panes -->
  <div class="safe-bottom flex min-h-0 flex-1 flex-col gap-2 overflow-hidden p-3">
    {#if !diag}
      <div class="flex flex-1 items-center justify-center text-xs text-[var(--text-muted)]">
        Run Peak Search first to inspect derivative diagnostics.
      </div>
    {:else}
      {#if showLog && diag.logInfo}
        <pre
          class="num-mono max-h-28 shrink-0 overflow-auto rounded-xl border border-[var(--border)] bg-[var(--surface)] p-2.5 text-[11px] whitespace-pre-wrap text-[var(--text-muted)]"
        >{diag.logInfo}</pre>
      {/if}

      <!-- Plot 1: Spectrum + Detected Peaks -->
      <div class="flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--plot-bg)]">
        <div class="flex shrink-0 items-center justify-between border-b border-[var(--border)]/60 bg-[var(--surface)]/70 px-3 py-1 text-[11px]">
          <span class="font-semibold text-[var(--plot-series-0)]">1. Spectrum &amp; Detected Peaks</span>
          <span class="text-[10px] text-[var(--text-muted)]">Drag horizontally to zoom all 3 plots</span>
        </div>
        <div bind:this={host1} class="min-h-0 flex-1 touch-none"></div>
      </div>

      <!-- Plot 2: Primary Derivative / Filter Response -->
      <div class="flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--plot-bg)]">
        <div class="flex shrink-0 items-center justify-between border-b border-[var(--border)]/60 bg-[var(--surface)]/70 px-3 py-1 text-[11px]">
          <span class="font-semibold text-[var(--plot-series-2)]">
            2. {diag.primaryLabel || '1st Derivative / Filter Response'}
          </span>
        </div>
        <div bind:this={host2} class="min-h-0 flex-1 touch-none"></div>
      </div>

      <!-- Plot 3: Secondary Derivative / SNR Significance -->
      <div class="flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--plot-bg)]">
        <div class="flex shrink-0 items-center justify-between border-b border-[var(--border)]/60 bg-[var(--surface)]/70 px-3 py-1 text-[11px]">
          <span class="font-semibold text-[var(--plot-series-3)]">
            3. {diag.secondaryLabel || '2nd Derivative / Significance'}
          </span>
        </div>
        <div bind:this={host3} class="min-h-0 flex-1 touch-none"></div>
      </div>
    {/if}
  </div>
</div>
