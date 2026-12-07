<script lang="ts">
  import { X } from '@lucide/svelte';
  import type { SpectrogramFrame, SpectrogramRoiDto } from '$lib/bridge';
  import { appStore } from '$lib/stores';
  import { buildColormapLut, type ColormapName } from '$lib/ui/HistogramLutBar.svelte';

  interface Props {
    frame: SpectrogramFrame | null;
    rois?: SpectrogramRoiDto[];
    colormap?: ColormapName;
    logScale?: boolean;
    lutMin?: number;
    lutMax?: number;
    dataMin?: number;
    dataMax?: number;
    selectRowsMode?: boolean;
    selectedRowRange?: [number, number] | null;
  }

  let {
    frame,
    rois = [],
    colormap = 'Viridis',
    logScale = true,
    lutMin = 0,
    lutMax = 1,
    dataMin,
    dataMax,
    selectRowsMode = false,
    selectedRowRange = $bindable<[number, number] | null>(null),
  }: Props = $props();

  const PAD_LEFT = 38;
  const PAD_RIGHT = 12;
  const PAD_TOP = 8;
  const PAD_BOTTOM = 22;
  const HANDLE_HIT_PX = 18;

  const ROI_FALLBACK_COLORS = [
    '#38bdf8',
    '#f59e0b',
    '#34d399',
    '#c084fc',
    '#fb7185',
    '#2dd4bf',
  ];

  let containerEl = $state<HTMLDivElement | null>(null);
  let canvasEl = $state<HTMLCanvasElement | null>(null);
  let cssWidth = $state(320);
  let cssHeight = $state(240);

  // Offscreen pixel buffer (reused across frames when dimensions match)
  let offscreenCanvas: HTMLCanvasElement | null = null;
  let offscreenCtx: CanvasRenderingContext2D | null = null;
  let offscreenImageData: ImageData | null = null;
  let offscreenW = 0;
  let offscreenH = 0;

  interface InspectPoint {
    row: number;
    channel: number;
    energyKev: number;
    counts: number;
    timestamp: number | null;
  }

  let inspectPoint = $state<InspectPoint | null>(null);

  type DragKind = 'none' | 'new-range' | 'handle-top' | 'handle-bottom' | 'inspect';
  let dragKind: DragKind = 'none';
  let dragAnchorRow = 0;
  let activePointerId: number | null = null;

  function readCssVar(name: string, fallback: string): string {
    if (typeof document === 'undefined') return fallback;
    const val = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
    return val || fallback;
  }

  function formatTimestamp(ts: number | null): string {
    if (ts === null || !Number.isFinite(ts)) return '—';
    if (ts > 1_000_000_000) {
      const d = new Date(ts * 1000);
      return d.toTimeString().slice(0, 8);
    }
    return `${ts.toFixed(0)}s`;
  }

  function formatCounts(v: number): string {
    if (!Number.isFinite(v)) return '0';
    if (v >= 1000) return v.toFixed(0);
    if (v >= 10) return v.toFixed(1);
    return v.toFixed(2);
  }

  function getPlotRect(): { left: number; top: number; width: number; height: number } {
    const width = Math.max(1, cssWidth - PAD_LEFT - PAD_RIGHT);
    const height = Math.max(1, cssHeight - PAD_TOP - PAD_BOTTOM);
    return { left: PAD_LEFT, top: PAD_TOP, width, height };
  }

  function energyToChannelFrac(xKev: Float32Array, energy: number): number {
    const n = xKev.length;
    if (n <= 1) return 0;
    const x0 = xKev[0];
    const xLast = xKev[n - 1];
    if (energy <= x0) return 0;
    if (energy >= xLast) return n - 1;

    // Binary search for monotonic xKev
    let lo = 0;
    let hi = n - 1;
    while (lo + 1 < hi) {
      const mid = (lo + hi) >> 1;
      if (xKev[mid] <= energy) lo = mid;
      else hi = mid;
    }
    const denom = xKev[hi] - xKev[lo];
    if (denom <= 0) return lo;
    return lo + (energy - xKev[lo]) / denom;
  }

  function yToRow(clientY: number): number {
    if (!containerEl || !frame || frame.nRows <= 0) return 0;
    const rect = containerEl.getBoundingClientRect();
    const localY = clientY - rect.top;
    const plot = getPlotRect();
    const frac = Math.min(1, Math.max(0, (localY - plot.top) / plot.height));
    return Math.min(frame.nRows - 1, Math.max(0, Math.floor(frac * frame.nRows)));
  }

  function rowToY(row: number, nRows: number, plot: { top: number; height: number }): number {
    if (nRows <= 0) return plot.top;
    return plot.top + (row / nRows) * plot.height;
  }

  function inspectAtClientPos(clientX: number, clientY: number): void {
    if (!containerEl || !frame || frame.nRows <= 0 || frame.channels <= 0) return;
    const rect = containerEl.getBoundingClientRect();
    const localX = clientX - rect.left;
    const localY = clientY - rect.top;
    const plot = getPlotRect();

    if (
      localX < plot.left ||
      localX > plot.left + plot.width ||
      localY < plot.top ||
      localY > plot.top + plot.height
    ) {
      return;
    }

    const colFrac = Math.min(1, Math.max(0, (localX - plot.left) / plot.width));
    const rowFrac = Math.min(1, Math.max(0, (localY - plot.top) / plot.height));
    const channel = Math.min(frame.channels - 1, Math.max(0, Math.floor(colFrac * frame.channels)));
    const row = Math.min(frame.nRows - 1, Math.max(0, Math.floor(rowFrac * frame.nRows)));
    const counts = frame.waterfall[row * frame.channels + channel] ?? 0;
    const energyKev = frame.xKev[channel] ?? channel;
    const timestamp = row < frame.timestamps.length ? frame.timestamps[row] : null;

    inspectPoint = { row, channel, energyKev, counts, timestamp };
  }

  function handlePointerDown(event: PointerEvent): void {
    if (!containerEl || !frame || frame.nRows <= 0) return;
    if ((event.target as HTMLElement | null)?.closest('button')) return;

    const rect = containerEl.getBoundingClientRect();
    const localY = event.clientY - rect.top;
    const plot = getPlotRect();

    // Check if grabbing existing selection top/bottom handle
    if (selectedRowRange) {
      const [sRow, eRow] = selectedRowRange;
      const topHandleY = rowToY(sRow, frame.nRows, plot);
      const botHandleY = rowToY(eRow + 1, frame.nRows, plot);

      if (Math.abs(localY - topHandleY) <= HANDLE_HIT_PX) {
        dragKind = 'handle-top';
        activePointerId = event.pointerId;
        (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
        return;
      }
      if (Math.abs(localY - botHandleY) <= HANDLE_HIT_PX) {
        dragKind = 'handle-bottom';
        activePointerId = event.pointerId;
        (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
        return;
      }
    }

    if (selectRowsMode) {
      const row = yToRow(event.clientY);
      dragKind = 'new-range';
      dragAnchorRow = row;
      selectedRowRange = [row, row];
      activePointerId = event.pointerId;
      (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
      return;
    }

    // Default mode: tap / drag to inspect pixel
    dragKind = 'inspect';
    activePointerId = event.pointerId;
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
    inspectAtClientPos(event.clientX, event.clientY);
  }

  function handlePointerMove(event: PointerEvent): void {
    if (dragKind === 'none' || activePointerId !== event.pointerId || !frame || frame.nRows <= 0) {
      return;
    }

    if (dragKind === 'inspect') {
      inspectAtClientPos(event.clientX, event.clientY);
      return;
    }

    const row = yToRow(event.clientY);
    if (dragKind === 'new-range') {
      const lo = Math.min(dragAnchorRow, row);
      const hi = Math.max(dragAnchorRow, row);
      selectedRowRange = [lo, hi];
    } else if (dragKind === 'handle-top' && selectedRowRange) {
      const hi = selectedRowRange[1];
      selectedRowRange = [Math.min(row, hi), hi];
    } else if (dragKind === 'handle-bottom' && selectedRowRange) {
      const lo = selectedRowRange[0];
      selectedRowRange = [lo, Math.max(row, lo)];
    }
  }

  function handlePointerUp(event: PointerEvent): void {
    if (activePointerId !== event.pointerId) return;
    const el = event.currentTarget as HTMLElement;
    if (el.hasPointerCapture(event.pointerId)) {
      el.releasePointerCapture(event.pointerId);
    }
    dragKind = 'none';
    activePointerId = null;
  }

  function ensureOffscreen(w: number, h: number): boolean {
    if (typeof document === 'undefined' || w <= 0 || h <= 0) return false;
    if (!offscreenCanvas) {
      offscreenCanvas = document.createElement('canvas');
      offscreenCtx = offscreenCanvas.getContext('2d');
    }
    if (!offscreenCtx) return false;
    if (offscreenW !== w || offscreenH !== h || !offscreenImageData) {
      offscreenCanvas.width = w;
      offscreenCanvas.height = h;
      offscreenImageData = offscreenCtx.createImageData(w, h);
      offscreenW = w;
      offscreenH = h;
    }
    return true;
  }

  function renderCanvas(): void {
    const canvas = canvasEl;
    if (!canvas || cssWidth <= 0 || cssHeight <= 0) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    const dpr = typeof window !== 'undefined' ? Math.min(window.devicePixelRatio || 1, 3) : 1;
    const targetW = Math.max(1, Math.round(cssWidth * dpr));
    const targetH = Math.max(1, Math.round(cssHeight * dpr));
    if (canvas.width !== targetW || canvas.height !== targetH) {
      canvas.width = targetW;
      canvas.height = targetH;
    }

    ctx.save();
    ctx.scale(dpr, dpr);

    const plotBg = readCssVar('--plot-bg', '#090d14');
    const plotGrid = readCssVar('--plot-grid', '#1e293b');
    const plotAxis = readCssVar('--plot-axis', '#94a3b8');
    const accent = readCssVar('--accent', '#38bdf8');
    const textCol = readCssVar('--text', '#f1f5f9');

    // Background fill
    ctx.fillStyle = plotBg;
    ctx.fillRect(0, 0, cssWidth, cssHeight);

    const plot = getPlotRect();

    // Subtle plot border
    ctx.strokeStyle = plotGrid;
    ctx.lineWidth = 1;
    ctx.strokeRect(plot.left - 0.5, plot.top - 0.5, plot.width + 1, plot.height + 1);

    if (!frame || frame.nRows <= 0 || frame.channels <= 0) {
      ctx.restore();
      return;
    }

    const { nRows, channels, waterfall, xKev, timestamps } = frame;

    // 1. Resolve data min/max (either provided or scanned)
    let lo = dataMin ?? Infinity;
    let hi = dataMax ?? -Infinity;
    if (!Number.isFinite(lo) || !Number.isFinite(hi)) {
      lo = Infinity;
      hi = -Infinity;
      const total = nRows * channels;
      for (let i = 0; i < total; i++) {
        const v = waterfall[i];
        if (!Number.isFinite(v)) continue;
        if (v < lo) lo = v;
        if (v > hi) hi = v;
      }
      if (!Number.isFinite(lo)) lo = 0;
      if (!Number.isFinite(hi) || hi <= lo) hi = lo + 1;
    }

    // 2. Render waterfall rows into offscreen ImageData using 256-entry RGBA LUT
    if (ensureOffscreen(channels, nRows) && offscreenCanvas && offscreenCtx && offscreenImageData) {
      const lut = buildColormapLut(colormap);
      const pixels = offscreenImageData.data;

      const safeLo = Math.max(0, lo);
      const safeHi = Math.max(safeLo + 1e-6, hi);
      const logLo = Math.log10(safeLo + 1);
      const logHi = Math.log10(safeHi + 1);
      const logSpan = Math.max(1e-6, logHi - logLo);
      const linSpan = Math.max(1e-6, safeHi - safeLo);

      const cMin = Math.min(Math.max(0, lutMin), 0.98);
      const cMax = Math.max(cMin + 0.01, Math.min(1, lutMax));
      const cSpan = cMax - cMin;

      const total = nRows * channels;
      for (let i = 0; i < total; i++) {
        const raw = waterfall[i];
        const v = Number.isFinite(raw) && raw > 0 ? raw : 0;
        const norm = logScale
          ? (Math.log10(v + 1) - logLo) / logSpan
          : (v - safeLo) / linSpan;
        const clamped = (norm - cMin) / cSpan;
        const lutIdx = clamped <= 0 ? 0 : clamped >= 1 ? 255 : (clamped * 255) | 0;
        const lutOff = lutIdx << 2;
        const pOff = i << 2;
        pixels[pOff] = lut[lutOff];
        pixels[pOff + 1] = lut[lutOff + 1];
        pixels[pOff + 2] = lut[lutOff + 2];
        pixels[pOff + 3] = 255;
      }

      offscreenCtx.putImageData(offscreenImageData, 0, 0);
      ctx.imageSmoothingEnabled = false;
      ctx.drawImage(offscreenCanvas, plot.left, plot.top, plot.width, plot.height);
    }

    // 3. Draw Spectrogram ROI vertical energy bands
    if (rois.length > 0 && xKev.length > 1) {
      ctx.save();
      ctx.beginPath();
      ctx.rect(plot.left, plot.top, plot.width, plot.height);
      ctx.clip();

      ctx.font = '600 10px ui-monospace, SFMono-Regular, Menlo, monospace';
      ctx.textBaseline = 'top';

      for (let i = 0; i < rois.length; i++) {
        const roi = rois[i];
        const colColor = readCssVar(
          `--plot-series-${i % 6}`,
          ROI_FALLBACK_COLORS[i % ROI_FALLBACK_COLORS.length],
        );
        const cLow = energyToChannelFrac(xKev, Math.min(roi.xLow, roi.xHigh));
        const cHigh = energyToChannelFrac(xKev, Math.max(roi.xLow, roi.xHigh));
        const x1 = plot.left + (cLow / Math.max(1, channels - 1)) * plot.width;
        const x2 = plot.left + (cHigh / Math.max(1, channels - 1)) * plot.width;
        const bandW = Math.max(2, x2 - x1);

        ctx.fillStyle = colColor;
        ctx.globalAlpha = 0.16;
        ctx.fillRect(x1, plot.top, bandW, plot.height);

        ctx.globalAlpha = 0.85;
        ctx.strokeStyle = colColor;
        ctx.lineWidth = 1.25;
        ctx.setLineDash([4, 3]);
        ctx.beginPath();
        ctx.moveTo(x1, plot.top);
        ctx.lineTo(x1, plot.top + plot.height);
        ctx.moveTo(x1 + bandW, plot.top);
        ctx.lineTo(x1 + bandW, plot.top + plot.height);
        ctx.stroke();
        ctx.setLineDash([]);

        // Pill label at top of ROI column
        const labelText = roi.alias || roi.tag;
        const textW = ctx.measureText(labelText).width;
        const pillW = textW + 8;
        const pillH = 15;
        const pillX = Math.min(
          plot.left + plot.width - pillW - 2,
          Math.max(plot.left + 2, x1 + bandW / 2 - pillW / 2),
        );
        const pillY = plot.top + 4 + (i % 2) * 17;

        ctx.globalAlpha = 0.88;
        ctx.fillStyle = plotBg;
        ctx.fillRect(pillX, pillY, pillW, pillH);
        ctx.strokeStyle = colColor;
        ctx.lineWidth = 1;
        ctx.strokeRect(pillX, pillY, pillW, pillH);

        ctx.globalAlpha = 1;
        ctx.fillStyle = colColor;
        ctx.textAlign = 'left';
        ctx.fillText(labelText, pillX + 4, pillY + 2);
      }

      ctx.restore();
    }

    // 4. Draw Row-Range Selection overlay + draggable top/bottom handles
    if (selectedRowRange) {
      const sRow = Math.min(nRows - 1, Math.max(0, selectedRowRange[0]));
      const eRow = Math.min(nRows - 1, Math.max(sRow, selectedRowRange[1]));
      const yTop = rowToY(sRow, nRows, plot);
      const yBot = rowToY(eRow + 1, nRows, plot);

      ctx.save();
      ctx.beginPath();
      ctx.rect(plot.left, plot.top, plot.width, plot.height);
      ctx.clip();

      // Dim unselected rows slightly
      ctx.fillStyle = 'rgba(0, 0, 0, 0.36)';
      if (yTop > plot.top) {
        ctx.fillRect(plot.left, plot.top, plot.width, yTop - plot.top);
      }
      if (yBot < plot.top + plot.height) {
        ctx.fillRect(plot.left, yBot, plot.width, plot.top + plot.height - yBot);
      }

      // Highlight selected band
      ctx.fillStyle = accent;
      ctx.globalAlpha = 0.14;
      ctx.fillRect(plot.left, yTop, plot.width, Math.max(2, yBot - yTop));
      ctx.globalAlpha = 1;

      // Top & bottom border lines + grip handles
      ctx.strokeStyle = accent;
      ctx.lineWidth = 2;
      ctx.beginPath();
      ctx.moveTo(plot.left, yTop);
      ctx.lineTo(plot.left + plot.width, yTop);
      ctx.moveTo(plot.left, yBot);
      ctx.lineTo(plot.left + plot.width, yBot);
      ctx.stroke();

      const handleW = 36;
      const handleH = 6;
      const handleX = plot.left + plot.width / 2 - handleW / 2;
      ctx.fillStyle = accent;
      ctx.fillRect(handleX, yTop - handleH / 2, handleW, handleH);
      ctx.fillRect(handleX, yBot - handleH / 2, handleW, handleH);

      // Selection range pill
      const count = eRow - sRow + 1;
      const rangeLabel = `Rows ${sRow}–${eRow} (${count})`;
      ctx.font = '600 10px ui-monospace, SFMono-Regular, Menlo, monospace';
      const tw = ctx.measureText(rangeLabel).width;
      const bx = plot.left + plot.width - tw - 14;
      const by = Math.min(plot.top + plot.height - 20, Math.max(plot.top + 4, yTop + 6));
      ctx.fillStyle = plotBg;
      ctx.globalAlpha = 0.9;
      ctx.fillRect(bx, by, tw + 10, 16);
      ctx.globalAlpha = 1;
      ctx.strokeStyle = accent;
      ctx.lineWidth = 1;
      ctx.strokeRect(bx, by, tw + 10, 16);
      ctx.fillStyle = textCol;
      ctx.textAlign = 'left';
      ctx.textBaseline = 'top';
      ctx.fillText(rangeLabel, bx + 5, by + 3);

      ctx.restore();
    }

    // 5. Draw Tap-to-Inspect Crosshair
    if (inspectPoint && inspectPoint.row < nRows && inspectPoint.channel < channels) {
      const cx = plot.left + ((inspectPoint.channel + 0.5) / channels) * plot.width;
      const cy = plot.top + ((inspectPoint.row + 0.5) / nRows) * plot.height;

      ctx.save();
      ctx.beginPath();
      ctx.rect(plot.left, plot.top, plot.width, plot.height);
      ctx.clip();

      ctx.strokeStyle = textCol;
      ctx.globalAlpha = 0.85;
      ctx.lineWidth = 1;
      ctx.setLineDash([3, 3]);
      ctx.beginPath();
      ctx.moveTo(cx, plot.top);
      ctx.lineTo(cx, plot.top + plot.height);
      ctx.moveTo(plot.left, cy);
      ctx.lineTo(plot.left + plot.width, cy);
      ctx.stroke();
      ctx.setLineDash([]);

      ctx.beginPath();
      ctx.arc(cx, cy, 4, 0, Math.PI * 2);
      ctx.strokeStyle = accent;
      ctx.lineWidth = 1.5;
      ctx.stroke();

      ctx.restore();
    }

    // 6. Draw Bottom X-Axis (Energy keV)
    ctx.fillStyle = plotAxis;
    ctx.strokeStyle = plotGrid;
    ctx.font = '10px ui-monospace, SFMono-Regular, Menlo, monospace';
    ctx.textAlign = 'center';
    ctx.textBaseline = 'top';

    const xTicks = Math.max(3, Math.min(7, Math.floor(plot.width / 72)));
    for (let i = 0; i <= xTicks; i++) {
      const frac = i / xTicks;
      const px = plot.left + frac * plot.width;
      const chIdx = Math.min(channels - 1, Math.round(frac * (channels - 1)));
      const kev = xKev[chIdx] ?? chIdx;

      ctx.beginPath();
      ctx.moveTo(px, plot.top + plot.height);
      ctx.lineTo(px, plot.top + plot.height + 4);
      ctx.stroke();

      const label = i === xTicks ? `${Math.round(kev)} keV` : `${Math.round(kev)}`;
      ctx.textAlign = i === 0 ? 'left' : i === xTicks ? 'right' : 'center';
      ctx.fillText(label, px, plot.top + plot.height + 6);
    }

    // 7. Draw Left Y-Axis (Time / Row)
    ctx.textAlign = 'right';
    ctx.textBaseline = 'middle';
    const yTicks = Math.max(2, Math.min(6, Math.floor(plot.height / 42)));
    for (let i = 0; i <= yTicks; i++) {
      const frac = i / yTicks;
      const py = plot.top + frac * plot.height;
      const rowIdx = Math.min(nRows - 1, Math.round(frac * (nRows - 1)));
      const ts = rowIdx < timestamps.length ? timestamps[rowIdx] : null;
      const label = ts !== null && ts > 1_000_000_000 ? formatTimestamp(ts).slice(3) : `#${rowIdx}`;

      ctx.beginPath();
      ctx.moveTo(plot.left - 4, py);
      ctx.lineTo(plot.left, py);
      ctx.stroke();

      ctx.fillText(label, plot.left - 6, py);
    }

    ctx.restore();
  }

  // Responsive ResizeObserver
  $effect(() => {
    const el = containerEl;
    if (!el) return;

    const updateSize = (): void => {
      const rect = el.getBoundingClientRect();
      const w = Math.floor(rect.width);
      const h = Math.floor(rect.height);
      if (w > 0 && h > 0) {
        cssWidth = w;
        cssHeight = h;
      }
    };

    updateSize();
    const ro = new ResizeObserver(() => updateSize());
    ro.observe(el);

    return () => {
      ro.disconnect();
    };
  });

  // Re-render whenever frame, LUT params, ROIs, selection, crosshair, size, or theme change
  $effect(() => {
    const _theme = appStore.theme?.name;
    const _frame = frame;
    const _rois = rois;
    const _cmap = colormap;
    const _log = logScale;
    const _min = lutMin;
    const _max = lutMax;
    const _dMin = dataMin;
    const _dMax = dataMax;
    const _sel = selectedRowRange;
    const _insp = inspectPoint;
    const _w = cssWidth;
    const _h = cssHeight;
    void _theme;
    void _frame;
    void _rois;
    void _cmap;
    void _log;
    void _min;
    void _max;
    void _dMin;
    void _dMax;
    void _sel;
    void _insp;
    void _w;
    void _h;

    renderCanvas();
  });

  // Keep inspectPoint clamped when row count shrinks
  $effect(() => {
    if (inspectPoint && frame && (inspectPoint.row >= frame.nRows || inspectPoint.channel >= frame.channels)) {
      inspectPoint = null;
    }
  });
</script>

<div
  bind:this={containerEl}
  role="application"
  aria-label="2D Spectrogram waterfall"
  onpointerdown={handlePointerDown}
  onpointermove={handlePointerMove}
  onpointerup={handlePointerUp}
  onpointercancel={handlePointerUp}
  class="relative min-h-[160px] flex-1 touch-none overflow-hidden bg-[var(--plot-bg)] select-none {selectRowsMode
    ? 'cursor-ns-resize'
    : 'cursor-crosshair'}"
>
  <canvas bind:this={canvasEl} class="absolute inset-0 block h-full w-full"></canvas>

  <!-- Empty state -->
  {#if !frame || frame.nRows === 0}
    <div
      class="pointer-events-none absolute inset-0 flex flex-col items-center justify-center gap-1 pr-3 pl-10 text-center"
    >
      <p class="text-xs font-medium text-[var(--text-muted)]">No waterfall frames yet</p>
      <p class="text-[11px] text-[var(--text-muted)]/75">
        Start a spectrogram or wait for rows to accumulate.
      </p>
    </div>
  {/if}

  <!-- Tap-to-inspect readout badge -->
  {#if inspectPoint}
    <div
      class="absolute top-2 left-12 z-10 flex items-center gap-2 rounded-lg border border-[var(--border)] bg-[var(--surface)]/92 px-2.5 py-1 text-[11px] shadow-md backdrop-blur-sm"
    >
      <span class="num-mono font-semibold text-[var(--accent)]">
        Row #{inspectPoint.row}
        {#if inspectPoint.timestamp !== null}
          <span class="font-normal text-[var(--text-muted)]">
            ({formatTimestamp(inspectPoint.timestamp)})
          </span>
        {/if}
      </span>
      <span class="text-[var(--border)]">·</span>
      <span class="num-mono text-[var(--text)]">
        {inspectPoint.energyKev.toFixed(1)} keV
        <span class="text-[var(--text-muted)]">(Ch {inspectPoint.channel})</span>
      </span>
      <span class="text-[var(--border)]">·</span>
      <span class="num-mono font-semibold text-[var(--text)]">
        {formatCounts(inspectPoint.counts)} cts
      </span>
      <button
        type="button"
        onclick={() => (inspectPoint = null)}
        aria-label="Dismiss crosshair readout"
        class="ml-0.5 rounded p-0.5 text-[var(--text-muted)] hover:bg-[var(--surface-raised)] hover:text-[var(--text)]"
      >
        <X class="h-3.5 w-3.5" />
      </button>
    </div>
  {/if}

  <!-- Row selection mode hint -->
  {#if selectRowsMode && !selectedRowRange}
    <div
      class="pointer-events-none absolute right-3 bottom-7 rounded-md border border-[var(--accent)]/50 bg-[var(--surface)]/90 px-2 py-1 text-[10px] font-medium text-[var(--accent)] shadow"
    >
      Drag vertically to select row range
    </div>
  {/if}
</div>
