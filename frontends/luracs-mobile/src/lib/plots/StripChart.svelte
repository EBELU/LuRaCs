<script lang="ts">
  import { untrack } from 'svelte';
  import uPlot from 'uplot';
  import { appStore } from '$lib/stores';

  interface Props {
    timestamps: number[];
    values: number[];
    label: string;
    unit?: string;
    color?: string;
    threshold?: number | null;
    height?: number;
    precision?: number;
    subtitle?: string;
  }

  let {
    timestamps,
    values,
    label,
    unit = '',
    color = 'var(--plot-series-0)',
    threshold = null,
    height = 136,
    precision,
    subtitle = '',
  }: Props = $props();

  let plotHostEl = $state<HTMLDivElement | null>(null);
  let uplotInstance: uPlot | null = null;
  let currentThreshold: number | null = null;
  let currentPrecision: number | undefined = undefined;
  let resolvedStrokeColor = '#38bdf8';

  function readCssVar(name: string, fallback: string): string {
    if (typeof document === 'undefined') return fallback;
    const val = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
    return val || fallback;
  }

  function resolveColor(input: string, fallback: string): string {
    const trimmed = input.trim();
    if (!trimmed) return fallback;
    if (trimmed.startsWith('var(') && trimmed.endsWith(')')) {
      const inner = trimmed.slice(4, -1).split(',')[0]?.trim() ?? '';
      if (inner.startsWith('--')) {
        return readCssVar(inner, fallback);
      }
    }
    return trimmed;
  }

  function hexWithAlpha(col: string, alphaHex: string): string {
    if (/^#[0-9a-fA-F]{6}$/.test(col)) {
      return `${col}${alphaHex}`;
    }
    return col;
  }

  function formatNumber(n: number | null, forcedPrecision?: number): string {
    if (n === null || !Number.isFinite(n)) return '—';
    if (forcedPrecision !== undefined) return n.toFixed(forcedPrecision);
    const abs = Math.abs(n);
    if (abs >= 1000) return n.toFixed(0);
    if (abs >= 100) return n.toFixed(1);
    if (abs >= 1) return n.toFixed(2);
    return n.toFixed(3);
  }

  function formatAxisTime(val: number): string {
    if (!Number.isFinite(val)) return '';
    // Epoch seconds (> 1e9) -> HH:MM:SS
    if (val > 1_000_000_000) {
      const d = new Date(val * 1000);
      return d.toTimeString().slice(0, 8);
    }
    const sign = val < 0 ? '-' : '';
    const absRaw = Math.abs(val);
    if (absRaw < 5 && Math.abs(absRaw - Math.round(absRaw)) > 0.05) {
      return `${sign}${absRaw.toFixed(1)}s`;
    }
    const abs = Math.round(absRaw);
    if (abs >= 3600) {
      const h = Math.floor(abs / 3600);
      const m = Math.floor((abs % 3600) / 60);
      return `${sign}${h}h${m}m`;
    }
    if (abs >= 60) {
      const m = Math.floor(abs / 60);
      const s = abs % 60;
      return `${sign}${m}m${s > 0 ? `${s}s` : ''}`;
    }
    return `${sign}${abs}s`;
  }

  function buildAlignedData(
    ts: number[],
    vals: number[],
  ): { x: number[]; y: Array<number | null>; hasData: boolean } {
    const len = Math.min(ts.length, vals.length);
    if (len === 0) {
      return { x: [0, 1], y: [null, null], hasData: false };
    }
    const x: number[] = new Array(len);
    const y: Array<number | null> = new Array(len);
    for (let i = 0; i < len; i++) {
      const xv = ts[i];
      const yv = vals[i];
      x[i] = Number.isFinite(xv) ? xv : i;
      y[i] = Number.isFinite(yv) ? yv : null;
    }
    if (len === 1) {
      x.push(x[0] + 1);
      y.push(y[0]);
    }
    return { x, y, hasData: true };
  }

  const stats = $derived.by(() => {
    const len = Math.min(timestamps.length, values.length);
    let latest: number | null = null;
    let peak: number | null = null;
    for (let i = 0; i < len; i++) {
      const v = values[i];
      if (!Number.isFinite(v)) continue;
      latest = v;
      if (peak === null || v > peak) peak = v;
    }
    const isAlarm =
      threshold !== null &&
      Number.isFinite(threshold) &&
      latest !== null &&
      latest >= threshold;
    return { latest, peak, isAlarm, count: len };
  });

  function drawThresholdOverlay(u: uPlot): void {
    const thresh = currentThreshold;
    if (thresh === null || !Number.isFinite(thresh)) return;
    const { left, top, width, height: h } = u.bbox;
    if (width <= 0 || h <= 0) return;

    const ty = u.valToPos(thresh, 'y', true);
    if (!Number.isFinite(ty) || ty < top || ty > top + h) return;

    const ctx = u.ctx;
    const dpr = uPlot.pxRatio;
    const warnColor = readCssVar('--error', '#f87171');

    ctx.save();
    ctx.beginPath();
    ctx.rect(left, top, width, h);
    ctx.clip();

    ctx.strokeStyle = warnColor;
    ctx.lineWidth = 1.5 * dpr;
    ctx.setLineDash([5 * dpr, 4 * dpr]);
    ctx.beginPath();
    ctx.moveTo(left, ty);
    ctx.lineTo(left + width, ty);
    ctx.stroke();

    ctx.setLineDash([]);
    ctx.font = `${10 * dpr}px ui-monospace, SFMono-Regular, Menlo, monospace`;
    ctx.fillStyle = warnColor;
    ctx.textAlign = 'right';
    ctx.textBaseline = ty - top > 14 * dpr ? 'bottom' : 'top';
    const textY = ty - top > 14 * dpr ? ty - 3 * dpr : ty + 3 * dpr;
    ctx.fillText(`ALM ${formatNumber(thresh, currentPrecision)}`, left + width - 4 * dpr, textY);

    ctx.restore();
  }

  // Creation $effect: ONLY depends on host element, theme name, color, and height.
  // Initial reads of timestamps / values / threshold / precision are wrapped in untrack()
  // so 1–20 Hz live data updates flow strictly via setData() without recreating uPlot.
  $effect(() => {
    const host = plotHostEl;
    const _theme = appStore.theme?.name ?? 'dark';
    const _color = color;
    const _height = height;
    if (!host) return;

    const initial = untrack(() => ({
      aligned: buildAlignedData(timestamps, values),
      threshold,
      precision,
      label,
    }));
    currentThreshold = initial.threshold;
    currentPrecision = initial.precision;

    const gridColor = readCssVar('--plot-grid', '#1e293b');
    const axisColor = readCssVar('--plot-axis', '#94a3b8');
    resolvedStrokeColor = resolveColor(_color, readCssVar('--plot-series-0', '#38bdf8'));

    const width = Math.max(180, host.clientWidth || 300);

    const opts: uPlot.Options = {
      width,
      height: _height,
      padding: [8, 10, 4, 2],
      legend: { show: false },
      cursor: { show: false, drag: { x: false, y: false, setScale: false } },
      scales: {
        x: { time: false, auto: true },
        y: {
          auto: true,
          range: (_u, dataMin, dataMax) => {
            if (!Number.isFinite(dataMin) || !Number.isFinite(dataMax)) {
              return [0, 1];
            }
            if (dataMin === dataMax) {
              const pad = Math.max(Math.abs(dataMax) * 0.2, 0.5);
              return [Math.max(0, dataMin - pad), dataMax + pad];
            }
            const span = dataMax - dataMin;
            const lo = dataMin >= 0 ? Math.max(0, dataMin - span * 0.1) : dataMin - span * 0.1;
            const hi = dataMax + span * 0.12;
            return [lo, hi];
          },
        },
      },
      axes: [
        {
          stroke: axisColor,
          grid: { stroke: gridColor, width: 1 },
          ticks: { stroke: gridColor, width: 1 },
          font: '10px ui-monospace, SFMono-Regular, Menlo, monospace',
          size: 22,
          values: (_u, vals) => vals.map((v) => formatAxisTime(v)),
        },
        {
          stroke: axisColor,
          grid: { stroke: gridColor, width: 1 },
          ticks: { stroke: gridColor, width: 1 },
          font: '10px ui-monospace, SFMono-Regular, Menlo, monospace',
          size: 46,
          values: (_u, vals) => vals.map((v) => formatNumber(v)),
        },
      ],
      series: [
        {},
        {
          label: initial.label,
          stroke: resolvedStrokeColor,
          fill: hexWithAlpha(resolvedStrokeColor, '24'),
          width: 2,
          points: { show: false },
          spanGaps: true,
        },
      ],
      hooks: {
        draw: [(u) => drawThresholdOverlay(u)],
      },
    };

    const u = new uPlot(opts, [initial.aligned.x, initial.aligned.y], host);
    uplotInstance = u;

    const ro = new ResizeObserver((entries) => {
      for (const entry of entries) {
        const w = Math.floor(entry.contentRect.width);
        if (w > 40 && uplotInstance) {
          uplotInstance.setSize({ width: w, height: _height });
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

  // Live data update $effect: updates uPlot in-place at 1–20 Hz via setData()
  $effect(() => {
    const aligned = buildAlignedData(timestamps, values);
    currentThreshold = threshold;
    currentPrecision = precision;
    if (!uplotInstance) return;
    uplotInstance.setData([aligned.x, aligned.y], true);
  });
</script>

<div
  class="overflow-hidden rounded-2xl border bg-[var(--surface)] transition-colors {stats.isAlarm
    ? 'border-[var(--error)]/70'
    : 'border-[var(--border)]'}"
>
  <div
    class="flex items-center justify-between gap-2 border-b border-[var(--border)]/60 px-3 py-2"
  >
    <div class="flex min-w-0 items-center gap-2">
      <span
        class="h-2.5 w-2.5 shrink-0 rounded-full"
        style="background-color: {color};"
      ></span>
      <div class="min-w-0">
        <p class="truncate text-xs font-semibold tracking-wide text-[var(--text)] uppercase">
          {label}
        </p>
        {#if subtitle}
          <p class="truncate text-[10px] text-[var(--text-muted)]">{subtitle}</p>
        {/if}
      </div>
    </div>

    <div class="flex shrink-0 items-baseline gap-2">
      {#if stats.peak !== null}
        <span class="num-mono hidden text-[11px] text-[var(--text-muted)] sm:inline">
          pk {formatNumber(stats.peak, precision)}
        </span>
      {/if}
      {#if threshold !== null && Number.isFinite(threshold)}
        <span
          class="num-mono rounded-md px-1.5 py-0.5 text-[10px] font-semibold {stats.isAlarm
            ? 'bg-[var(--error)]/20 text-[var(--error)]'
            : 'bg-[var(--surface-raised)] text-[var(--text-muted)]'}"
        >
          ALM {formatNumber(threshold, precision)}
        </span>
      {/if}
      <span
        class="num-mono text-sm font-bold {stats.isAlarm
          ? 'text-[var(--error)]'
          : 'text-[var(--text)]'}"
      >
        {formatNumber(stats.latest, precision)}{#if unit}<span
            class="ml-0.5 text-[11px] font-medium text-[var(--text-muted)]">{unit}</span
          >{/if}
      </span>
    </div>
  </div>

  <div class="relative bg-[var(--plot-bg)]">
    <div bind:this={plotHostEl} style="height: {height}px; touch-action: pan-y;" class="w-full"></div>
    {#if stats.count === 0}
      <div
        class="pointer-events-none absolute inset-0 flex items-center justify-center text-xs text-[var(--text-muted)]"
      >
        Waiting for live samples…
      </div>
    {/if}
  </div>
</div>
