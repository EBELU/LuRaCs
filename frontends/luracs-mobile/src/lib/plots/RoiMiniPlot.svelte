<script lang="ts">
  import { untrack } from 'svelte';
  import uPlot from 'uplot';
  import type { FitGroupCurveDto, RoiDto } from '$lib/bridge';
  import { appStore, roisStore, spectraStore } from '$lib/stores';

  interface Props {
    roi: RoiDto;
    height?: number;
  }

  let { roi, height = 168 }: Props = $props();

  let plotHostEl = $state<HTMLDivElement | null>(null);
  let uplotInstance: uPlot | null = null;

  function readCssVar(name: string, fallback: string): string {
    if (typeof document === 'undefined') return fallback;
    const val = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
    return val || fallback;
  }

  const frame = $derived(
    spectraStore.frames.get(roi.spectrum) ??
      (roi.ownerSpectrum ? spectraStore.frames.get(roi.ownerSpectrum) : null) ??
      spectraStore.activeFrame,
  );

  const fitCurves = $derived.by<FitGroupCurveDto[]>(() => {
    const specKey = roi.spectrum || roi.ownerSpectrum || spectraStore.activeSpectrumName || '';
    const curves = roisStore.fitCurvesBySpectrum[specKey] ?? [];
    return curves.filter((c) => c.xMax >= roi.xLow && c.xMin <= roi.xHigh);
  });

  // Extract raw data strictly within [xLow, xHigh] +/- 15% padding
  const windowData = $derived.by(() => {
    void spectraStore.frameSeq;
    const span = Math.max(1, roi.xHigh - roi.xLow);
    const pad = span * 0.15;
    const winMin = roi.xLow - pad;
    const winMax = roi.xHigh + pad;

    if (!frame || frame.channels === 0) {
      return {
        x: new Float64Array([winMin, winMax]),
        y: new Float64Array([0, 0]),
        winMin,
        winMax,
      };
    }

    const live = frame.liveTime > 0 ? frame.liveTime : 1;
    const bgLive = frame.bgLiveTime > 0 ? frame.bgLiveTime : 1;
    const isCps = spectraStore.isCps;
    const isBkgSub = spectraStore.isBkgSub;

    const xs: number[] = [];
    const ys: number[] = [];

    for (let i = 0; i < frame.channels; i++) {
      const xv = frame.calibrated ? frame.xKev[i] : i;
      if (xv < winMin || xv > winMax) continue;
      let yv = isCps ? frame.fgY[i] / live : frame.fgY[i];
      if (isBkgSub && frame.bgY && frame.bgY.length === frame.channels) {
        yv -= isCps ? frame.bgY[i] / bgLive : frame.bgY[i] * (live / bgLive);
      }
      xs.push(xv);
      ys.push(yv);
    }

    if (xs.length < 2) {
      return {
        x: new Float64Array([winMin, winMax]),
        y: new Float64Array([0, 0]),
        winMin,
        winMax,
      };
    }

    return {
      x: new Float64Array(xs),
      y: new Float64Array(ys),
      winMin,
      winMax,
    };
  });

  function drawFitOverlay(u: uPlot): void {
    const ctx = u.ctx;
    const dpr = uPlot.pxRatio;
    const { left, top, width, height: h } = u.bbox;
    if (width <= 0 || h <= 0) return;

    ctx.save();
    ctx.beginPath();
    ctx.rect(left, top, width, h);
    ctx.clip();

    // ROI shaded window
    const rx0 = u.valToPos(roi.xLow, 'x', true);
    const rx1 = u.valToPos(roi.xHigh, 'x', true);
    const roiColor = roi.color || readCssVar('--accent', '#38bdf8');
    ctx.fillStyle = roiColor;
    ctx.globalAlpha = 0.14;
    ctx.fillRect(Math.min(rx0, rx1), top, Math.abs(rx1 - rx0), h);
    ctx.globalAlpha = 0.7;
    ctx.strokeStyle = roiColor;
    ctx.lineWidth = 1.25 * dpr;
    ctx.beginPath();
    ctx.moveTo(rx0, top);
    ctx.lineTo(rx0, top + h);
    ctx.moveTo(rx1, top);
    ctx.lineTo(rx1, top + h);
    ctx.stroke();
    ctx.globalAlpha = 1;

    // FitGroupCurveDto background + total multi-Gaussian
    for (const curve of fitCurves) {
      if (curve.x.length < 2) continue;

      if (curve.backgroundY && curve.backgroundY.length === curve.x.length) {
        ctx.save();
        ctx.strokeStyle = readCssVar('--warning', '#fbbf24');
        ctx.lineWidth = 1.5 * dpr;
        ctx.setLineDash([4 * dpr, 3 * dpr]);
        ctx.beginPath();
        let started = false;
        for (let i = 0; i < curve.x.length; i++) {
          const px = u.valToPos(curve.x[i], 'x', true);
          const py = u.valToPos(curve.backgroundY[i], 'y', true);
          if (!Number.isFinite(px) || !Number.isFinite(py)) continue;
          if (!started) {
            ctx.moveTo(px, py);
            started = true;
          } else {
            ctx.lineTo(px, py);
          }
        }
        ctx.stroke();
        ctx.restore();
      }

      if (curve.gaussianY.length === curve.x.length) {
        ctx.save();
        ctx.strokeStyle = readCssVar('--error', '#f87171');
        ctx.lineWidth = 2 * dpr;
        ctx.beginPath();
        let started = false;
        for (let i = 0; i < curve.x.length; i++) {
          const px = u.valToPos(curve.x[i], 'x', true);
          const py = u.valToPos(curve.gaussianY[i], 'y', true);
          if (!Number.isFinite(px) || !Number.isFinite(py)) continue;
          if (!started) {
            ctx.moveTo(px, py);
            started = true;
          } else {
            ctx.lineTo(px, py);
          }
        }
        ctx.stroke();
        ctx.restore();
      }
    }

    // Individual Gaussian component curve from roi.fit (if amplitude, mu, sigma are available)
    if (
      roi.fit?.amplitude != null &&
      roi.fit?.mu != null &&
      roi.fit?.sigma != null &&
      roi.fit.sigma > 0
    ) {
      const { amplitude, mu, sigma } = roi.fit;
      const steps = 64;
      const xStart = Math.max(windowData.winMin, mu - 4 * sigma);
      const xEnd = Math.min(windowData.winMax, mu + 4 * sigma);
      const live = frame && frame.liveTime > 0 ? frame.liveTime : 1;
      const ampScale = spectraStore.isCps ? amplitude / live : amplitude;

      ctx.save();
      ctx.strokeStyle = readCssVar('--success', '#34d399');
      ctx.lineWidth = 1.25 * dpr;
      ctx.setLineDash([2 * dpr, 2 * dpr]);
      ctx.beginPath();
      for (let i = 0; i <= steps; i++) {
        const xv = xStart + ((xEnd - xStart) * i) / steps;
        const z = (xv - mu) / sigma;
        const yv = ampScale * Math.exp(-0.5 * z * z);
        const px = u.valToPos(xv, 'x', true);
        const py = u.valToPos(yv, 'y', true);
        if (i === 0) ctx.moveTo(px, py);
        else ctx.lineTo(px, py);
      }
      ctx.stroke();
      ctx.restore();
    }

    // Centroid vertical marker
    if (roi.fit?.mu != null && Number.isFinite(roi.fit.mu)) {
      const cx = u.valToPos(roi.fit.mu, 'x', true);
      if (cx >= left && cx <= left + width) {
        ctx.save();
        ctx.strokeStyle = readCssVar('--accent', '#38bdf8');
        ctx.lineWidth = 1.5 * dpr;
        ctx.setLineDash([3 * dpr, 3 * dpr]);
        ctx.beginPath();
        ctx.moveTo(cx, top);
        ctx.lineTo(cx, top + h);
        ctx.stroke();
        ctx.restore();
      }
    }

    ctx.restore();
  }

  $effect(() => {
    const host = plotHostEl;
    const _theme = appStore.theme?.name ?? 'dark';
    const _h = height;
    if (!host) return;

    const initialWindow = untrack(() => windowData);
    const width = Math.max(200, host.clientWidth || 300);
    const gridColor = readCssVar('--plot-grid', '#1e293b');
    const axisColor = readCssVar('--plot-axis', '#94a3b8');
    const fgColor = readCssVar('--plot-series-0', '#38bdf8');
    const steppedPath = uPlot.paths.stepped ? uPlot.paths.stepped({ align: 1 }) : undefined;

    const opts: uPlot.Options = {
      width,
      height: _h,
      padding: [8, 10, 4, 4],
      legend: { show: false },
      cursor: { show: false, drag: { x: false, y: false, setScale: false } },
      scales: {
        x: { time: false, auto: false, min: initialWindow.winMin, max: initialWindow.winMax },
        y: { auto: true },
      },
      axes: [
        {
          stroke: axisColor,
          grid: { stroke: gridColor, width: 1 },
          ticks: { stroke: gridColor, width: 1 },
          font: '10px ui-monospace, monospace',
          size: 24,
          values: (_u, vals) => vals.map((v) => v.toFixed(0)),
        },
        {
          stroke: axisColor,
          grid: { stroke: gridColor, width: 1 },
          ticks: { stroke: gridColor, width: 1 },
          font: '10px ui-monospace, monospace',
          size: 40,
        },
      ],
      series: [
        {},
        {
          label: 'Counts',
          stroke: fgColor,
          fill: `${fgColor}20`,
          width: 1.5,
          paths: steppedPath,
          points: { show: false },
        },
      ],
      hooks: {
        draw: [(u) => drawFitOverlay(u)],
      },
    };

    const u = new uPlot(opts, [initialWindow.x, initialWindow.y], host);
    uplotInstance = u;

    const ro = new ResizeObserver((entries) => {
      for (const entry of entries) {
        const w = Math.floor(entry.contentRect.width);
        if (w > 40 && uplotInstance) {
          uplotInstance.setSize({ width: w, height: _h });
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

  $effect(() => {
    const wd = windowData;
    void fitCurves;
    void roi;
    if (!uplotInstance) return;
    uplotInstance.setData([wd.x, wd.y], true);
    uplotInstance.setScale('x', { min: wd.winMin, max: wd.winMax });
  });
</script>

<div class="overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--plot-bg)]">
  <div bind:this={plotHostEl} style="height: {height}px; touch-action: pan-y;" class="w-full"></div>
  <div
    class="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border)]/60 bg-[var(--surface)]/70 px-3 py-1.5 text-[10px] text-[var(--text-muted)]"
  >
    <div class="flex items-center gap-3">
      <span class="flex items-center gap-1">
        <span class="inline-block h-2 w-2 rounded-full bg-[var(--plot-series-0)]"></span>
        Raw
      </span>
      <span class="flex items-center gap-1">
        <span class="inline-block h-2 w-2 rounded-full bg-[var(--error)]"></span>
        Fit
      </span>
      <span class="flex items-center gap-1">
        <span class="inline-block h-2 w-2 rounded-full bg-[var(--warning)]"></span>
        Bkg
      </span>
    </div>
    {#if roi.fit?.mu != null}
      <span class="num-mono font-semibold text-[var(--text)]">
        μ = {roi.fit.mu.toFixed(2)}{roi.fit.fwhm != null ? ` · FWHM ${roi.fit.fwhm.toFixed(2)}` : ''}
      </span>
    {/if}
  </div>
</div>
