<script lang="ts">
  import { onMount } from 'svelte';
  import uPlot from 'uplot';
  import { SPECTRUM_CHANNELS } from '../bridge';

  interface Props {
    spectrum: Float32Array;
    frameCount: number;
    logScale?: boolean;
  }

  let { spectrum, frameCount, logScale = false }: Props = $props();

  let containerEl: HTMLDivElement | undefined = $state();

  // Plain non-reactive typed arrays kept completely outside Svelte proxies
  const xAxis = new Float32Array(SPECTRUM_CHANNELS);
  for (let i = 0; i < SPECTRUM_CHANNELS; i++) {
    xAxis[i] = i;
  }
  const yScratch = new Float32Array(SPECTRUM_CHANNELS);

  let plot: uPlot | null = null;
  let rafId: number | null = null;
  let pendingSpectrum: Float32Array | null = null;
  let activeLogScale = false;

  function buildData(src: Float32Array, isLog: boolean): uPlot.AlignedData {
    const len = Math.min(src.length, SPECTRUM_CHANNELS);
    if (isLog) {
      for (let i = 0; i < len; i++) {
        yScratch[i] = src[i] > 0.5 ? src[i] : 0.5;
      }
      for (let i = len; i < SPECTRUM_CHANNELS; i++) {
        yScratch[i] = 0.5;
      }
    } else {
      yScratch.set(src.subarray(0, len), 0);
      if (len < SPECTRUM_CHANNELS) {
        yScratch.fill(0, len);
      }
    }
    return [xAxis, yScratch];
  }

  function createPlot(el: HTMLDivElement, isLog: boolean) {
    if (plot) {
      plot.destroy();
      plot = null;
    }

    const width = Math.max(240, Math.floor(el.clientWidth));
    const height = Math.max(200, Math.floor(el.clientHeight) || 240);

    const opts: uPlot.Options = {
      width,
      height,
      padding: [10, 12, 0, 0],
      legend: { show: false },
      cursor: {
        drag: { x: false, y: false },
        points: { show: false },
      },
      scales: {
        x: {
          time: false,
          range: [0, SPECTRUM_CHANNELS - 1],
        },
        y: isLog
          ? {
              distr: 3,
              log: 10,
              range: (_u, _min, max) => [0.5, Math.max(10, max * 1.4)],
            }
          : {
              distr: 1,
              range: (_u, _min, max) => [0, Math.max(25, max * 1.15)],
            },
      },
      axes: [
        {
          stroke: '#64748b',
          grid: { stroke: 'rgba(148, 163, 184, 0.10)', width: 1 },
          ticks: { stroke: 'rgba(148, 163, 184, 0.18)', width: 1, size: 4 },
          font: '11px ui-monospace, SFMono-Regular, Menlo, monospace',
          size: 28,
        },
        {
          stroke: '#64748b',
          grid: { stroke: 'rgba(148, 163, 184, 0.10)', width: 1 },
          ticks: { stroke: 'rgba(148, 163, 184, 0.18)', width: 1, size: 4 },
          font: '11px ui-monospace, SFMono-Regular, Menlo, monospace',
          size: 46,
        },
      ],
      series: [
        { label: 'Ch' },
        {
          label: 'Counts',
          stroke: '#22d3ee',
          width: 1.5,
          fill: 'rgba(34, 211, 238, 0.14)',
          points: { show: false },
        },
      ],
    };

    activeLogScale = isLog;
    plot = new uPlot(opts, buildData(spectrum, isLog), el);
  }

  onMount(() => {
    if (!containerEl) return;
    createPlot(containerEl, logScale);

    const observer = new ResizeObserver((entries) => {
      if (!plot) return;
      for (const entry of entries) {
        const w = Math.floor(entry.contentRect.width);
        const h = Math.floor(entry.contentRect.height);
        if (w > 0 && h > 0) {
          plot.setSize({ width: w, height: h });
        }
      }
    });
    observer.observe(containerEl);

    return () => {
      observer.disconnect();
      if (rafId !== null) {
        cancelAnimationFrame(rafId);
        rafId = null;
      }
      if (plot) {
        plot.destroy();
        plot = null;
      }
    };
  });

  $effect(() => {
    if (!containerEl || !plot) return;
    if (logScale !== activeLogScale) {
      createPlot(containerEl, logScale);
    }
  });

  $effect(() => {
    // Track frameCount and spectrum reference only (never deep-tracked)
    const _fc = frameCount;
    const current = spectrum;
    void _fc;

    if (!plot) return;
    pendingSpectrum = current;

    if (rafId === null) {
      rafId = requestAnimationFrame(() => {
        rafId = null;
        if (plot && pendingSpectrum) {
          plot.setData(buildData(pendingSpectrum, activeLogScale));
          pendingSpectrum = null;
        }
      });
    }
  });
</script>

<div class="relative w-full h-60 sm:h-72 rounded-xl bg-[#0d1320] border border-slate-800/80 overflow-hidden">
  <div bind:this={containerEl} class="w-full h-full"></div>
  <div class="pointer-events-none absolute top-2 right-2.5 text-[10px] font-mono uppercase tracking-wider text-slate-500">
    1024 ch · {logScale ? 'log10' : 'linear'}
  </div>
</div>
