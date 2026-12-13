<script lang="ts">
  import { untrack } from 'svelte';
  import uPlot from 'uplot';
  import { stepMidPath } from './stepMidPath';
  import {
    Crosshair,
    Pencil,
    RotateCcw,
    Search,
    Trash2,
  } from '@lucide/svelte';
  import type { FitGroupCurveDto, RoiDto } from '$lib/bridge';
  import {
    appStore,
    nuclidesStore,
    roisStore,
    spectraStore,
    type SpectrumBufferEntry,
  } from '$lib/stores';

  export interface PlotExtraMarker {
    energyKev: number;
    label: string;
    color: string;
  }

  interface Props {
    logScale?: boolean;
    xAxisMode?: 'energy' | 'channel';
    addRoiMode?: boolean;
    cursorMode?: boolean;
    cursorX?: number | null;
    extraMarkers?: PlotExtraMarker[];
    zoomRequest?: { xMin: number; xMax: number; seq: number } | null;
    resetZoomSeq?: number;
    onEditRoi?: (roi: RoiDto) => void;
    onLookupEnergy?: (energyKev: number) => void;
    onRoiCreated?: () => void;
  }

  let {
    logScale = false,
    xAxisMode = 'energy',
    addRoiMode = false,
    cursorMode = false,
    cursorX = $bindable<number | null>(null),
    extraMarkers = [],
    zoomRequest = null,
    resetZoomSeq = 0,
    onEditRoi,
    onLookupEnergy,
    onRoiCreated,
  }: Props = $props();

  let containerEl = $state<HTMLDivElement | null>(null);
  let plotHostEl = $state<HTMLDivElement | null>(null);

  let uplotInstance: uPlot | null = null;
  let plotScaleRev = $state(0);
  let plotBbox = $state({ left: 48, top: 12, width: 300, height: 220 });
  let xViewRange = $state<[number, number] | null>(null);
  let isZoomed = $state(false);

  // Drag-create ROI preview (in current display X units)
  let draftRoi = $state<{ xStart: number; xEnd: number } | null>(null);

  // Dragging ROI edge handle preview (in ROI's native X units)
  let draggingRoiEdge = $state<{
    tag: string;
    edge: 'left' | 'right';
    xLow: number;
    xHigh: number;
  } | null>(null);

  // Pointer tracking for 1-finger pan, 2-finger pinch-zoom, double-tap snap
  const activePointers = new Map<number, { x: number; y: number }>();
  let panStart: {
    pointerId: number;
    startClientX: number;
    startClientY: number;
    startMin: number;
    startMax: number;
    moved: boolean;
  } | null = null;
  let pinchStart: {
    dist: number;
    midPx: number;
    startMin: number;
    startMax: number;
  } | null = null;
  let lastTap: { time: number; x: number; y: number } | null = null;
  let draggingCursor = $state(false);

  // Helper: read CSS custom property from document root
  function readCssVar(name: string, fallback: string): string {
    if (typeof document === 'undefined') return fallback;
    const val = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
    return val || fallback;
  }

  const activeSpec = $derived(spectraStore.activeSpectrum);
  const activeFrame = $derived(spectraStore.activeFrame);

  const displayedSpectra = $derived.by(() => {
    if (spectraStore.tabbedView) {
      return activeSpec ? [activeSpec] : [];
    }
    return spectraStore.visibleSpectra;
  });

  const primarySpec = $derived(
    displayedSpectra.find((s) => s.name === activeSpec?.name) ?? displayedSpectra[0] ?? null,
  );
  const primaryFrame = $derived<SpectrumBufferEntry | null>(
    primarySpec ? (spectraStore.frames.get(primarySpec.name) ?? null) : null,
  );

  const useEnergyAxis = $derived(
    xAxisMode === 'energy' && Boolean(primaryFrame?.calibrated ?? primarySpec?.calibrated),
  );

  // Active spectrum ROIs
  const visibleRois = $derived.by(() => {
    if (!primarySpec) return roisStore.rois;
    const owned = roisStore.rois.filter(
      (r) => r.spectrum === primarySpec.name || r.ownerSpectrum === primarySpec.name || !r.ownerSpectrum,
    );
    return owned.length > 0 ? owned : roisStore.rois;
  });

  const selectedRoi = $derived(
    visibleRois.find((r) => r.tag === roisStore.selectedRoiTag) ?? roisStore.selectedRoi,
  );

  const activeFitCurves = $derived.by<FitGroupCurveDto[]>(() => {
    if (!primarySpec) return [];
    return roisStore.fitCurvesBySpectrum[primarySpec.name] ?? primarySpec.fitCurves ?? [];
  });

  // Coordinate conversions between native spectrum X (keV if calibrated, else channel) and display X
  function getXArray(frame: SpectrumBufferEntry, energyMode: boolean): Float32Array {
    if (energyMode && frame.calibrated && frame.xKev.length === frame.channels) {
      return frame.xKev;
    }
    const ch = new Float32Array(frame.channels);
    for (let i = 0; i < frame.channels; i++) {
      ch[i] = i;
    }
    return ch;
  }

  function nativeXToChannel(xNative: number, frame: SpectrumBufferEntry | null): number {
    if (!frame || frame.channels === 0) return xNative;
    if (!frame.calibrated) return Math.max(0, Math.min(frame.channels - 1, xNative));
    const xk = frame.xKev;
    // Binary search on ascending xKev
    let lo = 0;
    let hi = xk.length - 1;
    if (xNative <= xk[0]) return 0;
    if (xNative >= xk[hi]) return hi;
    while (lo + 1 < hi) {
      const mid = (lo + hi) >> 1;
      if (xk[mid] <= xNative) lo = mid;
      else hi = mid;
    }
    const denom = xk[hi] - xk[lo];
    const frac = denom > 0 ? (xNative - xk[lo]) / denom : 0;
    return lo + frac;
  }

  function channelToNativeX(ch: number, frame: SpectrumBufferEntry | null): number {
    if (!frame || frame.channels === 0) return ch;
    if (!frame.calibrated) return ch;
    const xk = frame.xKev;
    const clamped = Math.max(0, Math.min(xk.length - 1, ch));
    const i0 = Math.floor(clamped);
    const i1 = Math.min(xk.length - 1, i0 + 1);
    const frac = clamped - i0;
    return xk[i0] + (xk[i1] - xk[i0]) * frac;
  }

  function nativeXToDisplayX(xNative: number): number {
    if (useEnergyAxis || !primaryFrame?.calibrated) return xNative;
    return nativeXToChannel(xNative, primaryFrame);
  }

  function displayXToNativeX(xDisplay: number): number {
    if (useEnergyAxis || !primaryFrame?.calibrated) return xDisplay;
    return channelToNativeX(xDisplay, primaryFrame);
  }

  function computeScaledY(
    frame: SpectrumBufferEntry,
    isCps: boolean,
    isBkgSub: boolean,
    isLog: boolean,
  ): { fg: Float64Array; bg: Float64Array | null; yMin: number; yMax: number } {
    const n = frame.channels;
    const fg = new Float64Array(n);
    const fgSrc = frame.fgY;
    const bgSrc = frame.bgY;
    const live = frame.liveTime > 0 ? frame.liveTime : 1;
    const bgLive = frame.bgLiveTime > 0 ? frame.bgLiveTime : 1;
    const logFloor = isCps ? 1e-3 : 0.1;

    let bg: Float64Array | null = null;
    if (!isBkgSub && bgSrc && bgSrc.length === n) {
      bg = new Float64Array(n);
    }

    let yMin = Infinity;
    let yMax = -Infinity;

    for (let i = 0; i < n; i++) {
      let y = isCps ? fgSrc[i] / live : fgSrc[i];
      if (isBkgSub && bgSrc && bgSrc.length === n) {
        const bgVal = isCps ? bgSrc[i] / bgLive : bgSrc[i] * (live / bgLive);
        y -= bgVal;
      }
      if (isLog) {
        y = y > logFloor ? y : logFloor;
      }
      fg[i] = y;
      if (y < yMin) yMin = y;
      if (y > yMax) yMax = y;

      if (bg && bgSrc) {
        let by = isCps ? bgSrc[i] / bgLive : bgSrc[i] * (live / bgLive);
        if (isLog) {
          by = by > logFloor ? by : logFloor;
        }
        bg[i] = by;
        if (by > yMax) yMax = by;
      }
    }

    if (!Number.isFinite(yMin) || !Number.isFinite(yMax) || yMax <= yMin) {
      yMin = isLog ? logFloor : 0;
      yMax = isLog ? 10 : 10;
    }

    return { fg, bg, yMin, yMax };
  }

  function getFullXBounds(): [number, number] {
    if (primaryFrame && primaryFrame.channels > 0) {
      const xs = getXArray(primaryFrame, useEnergyAxis);
      const min = xs[0];
      const max = xs[xs.length - 1];
      if (Number.isFinite(min) && Number.isFinite(max) && max > min) {
        return [min, max];
      }
    }
    if (primarySpec && primarySpec.xMax > primarySpec.xMin) {
      return [primarySpec.xMin, primarySpec.xMax];
    }
    return [0, 3000];
  }

  function applyXScale(min: number, max: number): void {
    const [fullMin, fullMax] = getFullXBounds();
    const span = Math.max((fullMax - fullMin) * 0.005, max - min);
    let clampedMin = Math.max(fullMin, min);
    let clampedMax = clampedMin + span;
    if (clampedMax > fullMax) {
      clampedMax = fullMax;
      clampedMin = Math.max(fullMin, clampedMax - span);
    }
    xViewRange = [clampedMin, clampedMax];
    isZoomed = clampedMin > fullMin + (fullMax - fullMin) * 0.002 || clampedMax < fullMax - (fullMax - fullMin) * 0.002;
    if (uplotInstance) {
      uplotInstance.setScale('x', { min: clampedMin, max: clampedMax });
    }
  }

  export function resetZoom(): void {
    const [fullMin, fullMax] = getFullXBounds();
    xViewRange = null;
    isZoomed = false;
    if (uplotInstance) {
      uplotInstance.setScale('x', { min: fullMin, max: fullMax });
    }
  }

  // Convert canvas-relative CSS X coordinate to plot display X value
  function clientXToDisplayX(clientX: number): number | null {
    if (!uplotInstance || !plotHostEl) return null;
    const overEl = uplotInstance.over;
    if (!overEl) return null;
    const rect = overEl.getBoundingClientRect();
    const relX = Math.max(0, Math.min(rect.width, clientX - rect.left));
    return uplotInstance.posToVal(relX, 'x');
  }

  function displayXToOverPx(xVal: number): number | null {
    if (!uplotInstance) return null;
    const px = uplotInstance.valToPos(xVal, 'x');
    return Number.isFinite(px) ? px : null;
  }

  // Draw custom overlays (combined spectra, ROI bands, fit curves, 4 VLine layers) onto uPlot canvas
  function drawOverlays(u: uPlot): void {
    const ctx = u.ctx;
    const dpr = uPlot.pxRatio;
    const { left, top, width, height } = u.bbox;
    if (width <= 0 || height <= 0) return;

    ctx.save();
    ctx.beginPath();
    ctx.rect(left, top, width, height);
    ctx.clip();

    const isCps = spectraStore.isCps;
    const isBkgSub = spectraStore.isBkgSub;
    const logFloor = isCps ? 1e-3 : 0.1;

    // 1. Additional visible spectra in Combined mode
    if (!spectraStore.tabbedView && displayedSpectra.length > 1) {
      const palette = appStore.theme?.plotSeries ?? [
        '#38bdf8',
        '#f59e0b',
        '#34d399',
        '#c084fc',
        '#fb7185',
        '#2dd4bf',
      ];
      displayedSpectra.forEach((spec, idx) => {
        if (primarySpec && spec.name === primarySpec.name) return;
        const frame = spectraStore.frames.get(spec.name);
        if (!frame || frame.channels === 0) return;
        const xs = getXArray(frame, useEnergyAxis);
        const { fg } = computeScaledY(frame, isCps, isBkgSub, logScale);

        const baseColor = spec.colorForeground || palette[idx % palette.length];
        ctx.strokeStyle = baseColor;
        ctx.lineWidth = 1.5 * dpr;
        ctx.beginPath();
        let started = false;
        let firstX = left;
        let prevX = left;
        let prevY = top + height;
        for (let i = 0; i < frame.channels; i++) {
          const px = u.valToPos(xs[i], 'x', true);
          const py = u.valToPos(fg[i], 'y', true);
          if (!Number.isFinite(px) || !Number.isFinite(py)) continue;
          if (!started) {
            firstX = px;
            ctx.moveTo(px, py);
            started = true;
          } else {
            // StepMid: horizontal to midpoint, vertical to new y, horizontal to px
            const midX = (prevX + px) * 0.5;
            ctx.lineTo(midX, prevY);
            ctx.lineTo(midX, py);
            ctx.lineTo(px, py);
          }
          prevX = px;
          prevY = py;
        }
        if (started) {
          ctx.stroke();
          // Render matching translucent area brush under each combined spectrum
          ctx.save();
          ctx.lineTo(prevX, top + height);
          ctx.lineTo(firstX, top + height);
          ctx.closePath();
          if (/^#[0-9a-fA-F]{6}$/.test(baseColor)) {
            ctx.fillStyle = `${baseColor}24`;
          } else {
            ctx.fillStyle = baseColor;
            ctx.globalAlpha = 0.14;
          }
          ctx.fill();
          ctx.restore();
        }
      });
    }

    // 2. ROI shaded bands + fitted centroid VLines (Layer c)
    for (const roi of visibleRois) {
      const isDraggingThis = draggingRoiEdge?.tag === roi.tag;
      const xLowNative = isDraggingThis ? draggingRoiEdge!.xLow : roi.xLow;
      const xHighNative = isDraggingThis ? draggingRoiEdge!.xHigh : roi.xHigh;
      const x0 = u.valToPos(nativeXToDisplayX(xLowNative), 'x', true);
      const x1 = u.valToPos(nativeXToDisplayX(xHighNative), 'x', true);
      if (!Number.isFinite(x0) || !Number.isFinite(x1)) continue;
      const rx = Math.min(x0, x1);
      const rw = Math.max(2 * dpr, Math.abs(x1 - x0));
      const color = roi.color || '#38bdf8';
      const isSel = roi.tag === selectedRoi?.tag;

      ctx.fillStyle = color;
      ctx.globalAlpha = isSel ? 0.24 : 0.13;
      ctx.fillRect(rx, top, rw, height);
      ctx.globalAlpha = isSel ? 0.9 : 0.55;
      ctx.strokeStyle = color;
      ctx.lineWidth = (isSel ? 2 : 1) * dpr;
      ctx.beginPath();
      ctx.moveTo(rx, top);
      ctx.lineTo(rx, top + height);
      ctx.moveTo(rx + rw, top);
      ctx.lineTo(rx + rw, top + height);
      ctx.stroke();

      // Layer (c): Fitted ROI centroid VLine
      if (roi.fit?.mu != null && Number.isFinite(roi.fit.mu)) {
        const cx = u.valToPos(nativeXToDisplayX(roi.fit.mu), 'x', true);
        if (cx >= left && cx <= left + width) {
          ctx.save();
          ctx.globalAlpha = 0.9;
          ctx.strokeStyle = color;
          ctx.lineWidth = 1.25 * dpr;
          ctx.setLineDash([4 * dpr, 3 * dpr]);
          ctx.beginPath();
          ctx.moveTo(cx, top);
          ctx.lineTo(cx, top + height);
          ctx.stroke();
          ctx.setLineDash([]);

          // Centroid label
          ctx.font = `600 ${Math.round(10 * dpr)}px ui-monospace, monospace`;
          const label = roi.alias || `${roi.fit.mu.toFixed(1)}`;
          const tw = ctx.measureText(label).width;
          const bx = Math.max(left + 2, Math.min(left + width - tw - 8 * dpr, cx - tw / 2 - 4 * dpr));
          const by = top + height - 20 * dpr;
          ctx.fillStyle = readCssVar('--surface', '#111827');
          ctx.globalAlpha = 0.85;
          ctx.fillRect(bx, by, tw + 8 * dpr, 15 * dpr);
          ctx.globalAlpha = 1;
          ctx.fillStyle = color;
          ctx.fillText(label, bx + 4 * dpr, by + 11 * dpr);
          ctx.restore();
        }
      }
    }
    ctx.globalAlpha = 1;

    // 3. Draft ROI drag-create preview band
    if (draftRoi) {
      const x0 = u.valToPos(draftRoi.xStart, 'x', true);
      const x1 = u.valToPos(draftRoi.xEnd, 'x', true);
      const rx = Math.min(x0, x1);
      const rw = Math.abs(x1 - x0);
      const accent = readCssVar('--accent', '#38bdf8');
      ctx.fillStyle = accent;
      ctx.globalAlpha = 0.22;
      ctx.fillRect(rx, top, rw, height);
      ctx.globalAlpha = 0.95;
      ctx.strokeStyle = accent;
      ctx.lineWidth = 2 * dpr;
      ctx.setLineDash([5 * dpr, 3 * dpr]);
      ctx.strokeRect(rx, top, rw, height);
      ctx.setLineDash([]);
      ctx.globalAlpha = 1;
    }

    // 4. Rust-evaluated FitGroupCurveDto multi-Gaussian & background polylines
    for (const curve of activeFitCurves) {
      if (curve.x.length < 2) continue;

      // Background curve
      if (curve.backgroundY && curve.backgroundY.length === curve.x.length) {
        ctx.save();
        ctx.strokeStyle = readCssVar('--warning', '#fbbf24');
        ctx.lineWidth = 1.5 * dpr;
        ctx.setLineDash([5 * dpr, 4 * dpr]);
        ctx.beginPath();
        let started = false;
        for (let i = 0; i < curve.x.length; i++) {
          const yRaw = curve.backgroundY[i];
          const yVal = logScale ? Math.max(logFloor, yRaw) : yRaw;
          const px = u.valToPos(nativeXToDisplayX(curve.x[i]), 'x', true);
          const py = u.valToPos(yVal, 'y', true);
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

      // Multi-Gaussian fit curve
      if (curve.gaussianY.length === curve.x.length) {
        ctx.save();
        ctx.strokeStyle = readCssVar('--error', '#f87171');
        ctx.lineWidth = 2 * dpr;
        ctx.beginPath();
        let started = false;
        for (let i = 0; i < curve.x.length; i++) {
          const yRaw = curve.gaussianY[i];
          const yVal = logScale ? Math.max(logFloor, yRaw) : yRaw;
          const px = u.valToPos(nativeXToDisplayX(curve.x[i]), 'x', true);
          const py = u.valToPos(yVal, 'y', true);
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

    // 5. VLine Layer (a): Tracked nuclide photon emission lines (intensity >= 0.5%, X-culled)
    for (const nuclide of nuclidesStore.tracked) {
      const color = nuclide.color || '#c084fc';
      ctx.save();
      ctx.strokeStyle = color;
      ctx.fillStyle = color;
      ctx.lineWidth = 1.25 * dpr;
      ctx.font = `600 ${Math.round(9.5 * dpr)}px ui-monospace, monospace`;

      for (const em of nuclide.emissions) {
        if (em.energyKev == null || !Number.isFinite(em.energyKev)) continue;
        const emType = (em.emissionType ?? '').toLowerCase();
        const isPhoton =
          emType === '' ||
          emType.includes('gamma') ||
          emType.includes('xray') ||
          emType.includes('x-ray') ||
          emType.includes('annihilation');
        if (!isPhoton) continue;
        if (em.intensityPercent != null && em.intensityPercent < 0.5) continue;

        const px = u.valToPos(nativeXToDisplayX(em.energyKev), 'x', true);
        if (px < left || px > left + width) continue;

        const isXray = emType.includes('xray') || emType.includes('x-ray');
        ctx.setLineDash(isXray ? [4 * dpr, 4 * dpr] : []);

        const intensityFrac =
          em.intensityPercent != null ? Math.max(0.2, Math.min(1, em.intensityPercent / 100)) : 0.7;
        const lineTop = top + height * (1 - intensityFrac) * 0.65;

        ctx.globalAlpha = 0.78;
        ctx.beginPath();
        ctx.moveTo(px, lineTop);
        ctx.lineTo(px, top + height);
        ctx.stroke();

        // Top label for prominent lines (>= 5% or no intensity given)
        if (em.intensityPercent == null || em.intensityPercent >= 5) {
          ctx.globalAlpha = 0.92;
          ctx.fillText(`${nuclide.name}`, px + 3 * dpr, lineTop + 10 * dpr);
        }
      }
      ctx.restore();
    }

    // 6. VLine Layer (b): Peak-search candidate peaks
    const diagPeaks = roisStore.peakSearchDiagnostics?.peaks ?? [];
    if (diagPeaks.length > 0) {
      const warn = readCssVar('--warning', '#fbbf24');
      ctx.save();
      ctx.strokeStyle = warn;
      ctx.fillStyle = warn;
      ctx.lineWidth = 1.2 * dpr;
      ctx.setLineDash([2 * dpr, 3 * dpr]);
      for (const pk of diagPeaks) {
        const xVal = useEnergyAxis ? pk.xCenter : pk.centerChannel;
        const px = u.valToPos(xVal, 'x', true);
        if (px < left || px > left + width) continue;
        ctx.globalAlpha = 0.75;
        ctx.beginPath();
        ctx.moveTo(px, top + 8 * dpr);
        ctx.lineTo(px, top + height);
        ctx.stroke();

        // Top downward triangle marker
        ctx.setLineDash([]);
        ctx.globalAlpha = 0.95;
        ctx.beginPath();
        ctx.moveTo(px, top + 9 * dpr);
        ctx.lineTo(px - 4 * dpr, top + 2 * dpr);
        ctx.lineTo(px + 4 * dpr, top + 2 * dpr);
        ctx.closePath();
        ctx.fill();
        ctx.setLineDash([2 * dpr, 3 * dpr]);
      }
      ctx.restore();
    }

    // 7. Extra markers (e.g., PeakFeaturesSheet Compton / Escape markers)
    for (const marker of extraMarkers) {
      const px = u.valToPos(nativeXToDisplayX(marker.energyKev), 'x', true);
      if (px < left || px > left + width) continue;
      ctx.save();
      ctx.strokeStyle = marker.color;
      ctx.fillStyle = marker.color;
      ctx.lineWidth = 1.5 * dpr;
      ctx.setLineDash([6 * dpr, 3 * dpr, 2 * dpr, 3 * dpr]);
      ctx.beginPath();
      ctx.moveTo(px, top);
      ctx.lineTo(px, top + height);
      ctx.stroke();
      ctx.setLineDash([]);
      ctx.font = `600 ${Math.round(10 * dpr)}px ui-monospace, monospace`;
      ctx.fillText(marker.label, px + 4 * dpr, top + 14 * dpr);
      ctx.restore();
    }

    // 8. VLine Layer (d): Cursor Scrubber vertical line
    if (cursorMode && cursorX != null && Number.isFinite(cursorX)) {
      const cx = u.valToPos(cursorX, 'x', true);
      if (cx >= left && cx <= left + width) {
        const accent = readCssVar('--accent', '#38bdf8');
        ctx.save();
        ctx.strokeStyle = accent;
        ctx.lineWidth = 1.75 * dpr;
        ctx.beginPath();
        ctx.moveTo(cx, top);
        ctx.lineTo(cx, top + height);
        ctx.stroke();
        ctx.restore();
      }
    }

    ctx.restore();
  }

  // Build uPlot aligned data for the primary spectrum
  const plotData = $derived.by<{
    data: uPlot.AlignedData;
    hasBgOverlay: boolean;
    yMin: number;
    yMax: number;
  }>(() => {
    // React to frame updates
    void spectraStore.frameSeq;
    const frame = primaryFrame;
    if (!frame || frame.channels === 0) {
      const emptyX = new Float64Array([0, 3000]);
      const emptyY = new Float64Array([logScale ? 0.1 : 0, logScale ? 0.1 : 0]);
      return {
        data: [emptyX, emptyY],
        hasBgOverlay: false,
        yMin: logScale ? 0.1 : 0,
        yMax: 10,
      };
    }

    const xs = getXArray(frame, useEnergyAxis);
    const { fg, bg, yMin, yMax } = computeScaledY(
      frame,
      spectraStore.isCps,
      spectraStore.isBkgSub,
      logScale,
    );

    if (bg) {
      return {
        data: [xs, fg, bg],
        hasBgOverlay: true,
        yMin,
        yMax,
      };
    }
    return {
      data: [xs, fg],
      hasBgOverlay: false,
      yMin,
      yMax,
    };
  });

  const hasBgOverlay = $derived(
    !spectraStore.isBkgSub &&
      Boolean(primaryFrame?.bgY && primaryFrame.bgY.length === primaryFrame.channels),
  );

  // Initialize / rebuild uPlot ONLY when structural options change (logScale, theme, bg overlay presence, axis mode, colors)
  const structuralKey = $derived(
    `${logScale ? 'log' : 'lin'}|${useEnergyAxis ? 'kev' : 'ch'}|${hasBgOverlay ? 'bg' : 'nobg'}|${appStore.theme?.name ?? 'dark'}|${primarySpec?.colorForeground ?? ''}|${primarySpec?.colorBackground ?? ''}`,
  );

  // Reset zoom range whenever X-axis units (keV <-> Ch) or active spectrum changes
  let lastAxisContext = '';
  $effect(() => {
    const ctxKey = `${useEnergyAxis ? 'kev' : 'ch'}|${primarySpec?.name ?? ''}`;
    if (lastAxisContext && lastAxisContext !== ctxKey) {
      xViewRange = null;
      isZoomed = false;
    }
    lastAxisContext = ctxKey;
  });

  $effect(() => {
    const host = plotHostEl;
    const _key = structuralKey;
    if (!host) return;

    const init = untrack(() => ({
      isLog: logScale,
      energyAxis: useEnergyAxis,
      bgOverlay: hasBgOverlay,
      specName: primarySpec?.name ?? 'Spectrum',
      fgColor: primarySpec?.colorForeground || readCssVar('--plot-series-0', '#38bdf8'),
      bgColor: primarySpec?.colorBackground || '#94a3b8',
      initialData: plotData.data,
      initialXRange: xViewRange,
    }));

    const width = Math.max(200, host.clientWidth || 320);
    const height = Math.max(160, host.clientHeight || 240);

    const gridColor = readCssVar('--plot-grid', '#1e293b');
    const axisColor = readCssVar('--plot-axis', '#94a3b8');

    const steppedPath = stepMidPath;

    const series: uPlot.Series[] = [
      { label: init.energyAxis ? 'Energy (keV)' : 'Channel' },
      {
        label: init.specName,
        stroke: init.fgColor,
        fill: `${init.fgColor}24`,
        width: 1.75,
        paths: steppedPath,
        points: { show: false },
      },
    ];

    if (init.bgOverlay) {
      series.push({
        label: 'Background',
        stroke: init.bgColor,
        width: 1.25,
        dash: [4, 4],
        paths: steppedPath,
        points: { show: false },
      });
    }

    const opts: uPlot.Options = {
      width,
      height,
      padding: [12, 18, 6, 2],
      legend: { show: false },
      cursor: {
        show: false,
        drag: { x: false, y: false, setScale: false },
      },
      scales: {
        x: {
          time: false,
          auto: () => !xViewRange,
        },
        y: {
          distr: init.isLog ? 3 : 1,
          auto: true,
          range: (_u, dataMin, dataMax) => {
            let lo = Number.isFinite(dataMin) ? dataMin : init.isLog ? 0.1 : 0;
            let hi = Number.isFinite(dataMax) ? dataMax : 10;
            // Expand Y range to cover additional visible spectra in Combined mode
            if (!spectraStore.tabbedView && displayedSpectra.length > 1) {
              for (const spec of displayedSpectra) {
                if (primarySpec && spec.name === primarySpec.name) continue;
                const fr = spectraStore.frames.get(spec.name);
                if (!fr || fr.channels === 0) continue;
                const b = computeScaledY(fr, spectraStore.isCps, spectraStore.isBkgSub, init.isLog);
                if (Number.isFinite(b.yMin) && b.yMin < lo) lo = b.yMin;
                if (Number.isFinite(b.yMax) && b.yMax > hi) hi = b.yMax;
              }
            }
            if (init.isLog) {
              const safeLo = Math.max(spectraStore.isCps ? 1e-3 : 0.1, lo);
              const safeHi = Math.max(safeLo * 10, hi * 1.15);
              return [safeLo, safeHi];
            }
            if (hi <= lo) return [Math.min(0, lo), lo + 10];
            return [Math.min(0, lo), hi * 1.08];
          },
        },
      },
      axes: [
        {
          stroke: axisColor,
          grid: { stroke: gridColor, width: 1 },
          ticks: { stroke: gridColor, width: 1 },
          font: '11px ui-monospace, monospace',
          size: 28,
          values: (_u, vals) => vals.map((v) => `${Math.round(v)}`),
        },
        {
          stroke: axisColor,
          grid: { stroke: gridColor, width: 1 },
          ticks: { stroke: gridColor, width: 1 },
          font: '11px ui-monospace, monospace',
          size: 38,
          values: (_u, vals) =>
            vals.map((v) => {
              if (v == null || !Number.isFinite(v)) return '';
              if (Math.abs(v) >= 1e6) return `${(v / 1e6).toFixed(1)}M`;
              if (Math.abs(v) >= 1e3) return `${(v / 1e3).toFixed(1)}k`;
              if (v > 0 && v < 1) return v.toFixed(2);
              return `${Math.round(v)}`;
            }),
        },
      ],
      series,
      hooks: {
        setSize: [
          (u) => {
            const dpr = uPlot.pxRatio;
            plotBbox = {
              left: u.bbox.left / dpr,
              top: u.bbox.top / dpr,
              width: u.bbox.width / dpr,
              height: u.bbox.height / dpr,
            };
          },
        ],
        draw: [
          (u) => {
            const dpr = uPlot.pxRatio;
            const nl = u.bbox.left / dpr;
            const nt = u.bbox.top / dpr;
            const nw = u.bbox.width / dpr;
            const nh = u.bbox.height / dpr;
            if (
              Math.abs(nl - plotBbox.left) > 0.5 ||
              Math.abs(nt - plotBbox.top) > 0.5 ||
              Math.abs(nw - plotBbox.width) > 0.5 ||
              Math.abs(nh - plotBbox.height) > 0.5
            ) {
              plotBbox = { left: nl, top: nt, width: nw, height: nh };
            }
            drawOverlays(u);
          },
        ],
      },
    };

    const u = new uPlot(opts, init.initialData, host);
    uplotInstance = u;

    if (init.initialXRange) {
      u.setScale('x', { min: init.initialXRange[0], max: init.initialXRange[1] });
    }
    // Increment outside effect dependency tracking so this $effect does not re-trigger itself
    plotScaleRev = untrack(() => plotScaleRev) + 1;

    const ro = new ResizeObserver((entries) => {
      for (const entry of entries) {
        const w = Math.floor(entry.contentRect.width);
        const h = Math.floor(entry.contentRect.height);
        if (w > 40 && h > 40 && uplotInstance) {
          uplotInstance.setSize({ width: w, height: h });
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

  // Push live frame data updates without rebuilding uPlot
  $effect(() => {
    const nextData = plotData.data;
    if (!uplotInstance) return;
    uplotInstance.setData(nextData, !xViewRange);
    if (xViewRange) {
      uplotInstance.setScale('x', { min: xViewRange[0], max: xViewRange[1] });
    }
  });

  // Redraw canvas overlays whenever ROIs, fit curves, tracked nuclides, peaks, cursor, or previews change
  $effect(() => {
    void visibleRois;
    void selectedRoi;
    void activeFitCurves;
    void nuclidesStore.tracked;
    void roisStore.peakSearchDiagnostics;
    void extraMarkers;
    void cursorMode;
    void cursorX;
    void draftRoi;
    void draggingRoiEdge;
    void spectraStore.tabbedView;
    void displayedSpectra;
    if (uplotInstance) {
      uplotInstance.redraw(false);
    }
  });

  // Respond to external zoom requests (e.g. tap ROI or peak in sheet)
  let lastZoomSeq = 0;
  $effect(() => {
    if (zoomRequest && zoomRequest.seq !== lastZoomSeq) {
      lastZoomSeq = zoomRequest.seq;
      applyXScale(
        nativeXToDisplayX(zoomRequest.xMin),
        nativeXToDisplayX(zoomRequest.xMax),
      );
    }
  });

  let lastResetSeq = 0;
  $effect(() => {
    if (resetZoomSeq !== lastResetSeq) {
      lastResetSeq = resetZoomSeq;
      resetZoom();
    }
  });

  // Initialize cursor to midpoint when cursorMode is toggled on
  $effect(() => {
    if (cursorMode && cursorX === null) {
      const [min, max] = xViewRange ?? getFullXBounds();
      cursorX = (min + max) / 2;
    }
  });

  // Live cursor readout values
  const cursorReadout = $derived.by(() => {
    void plotScaleRev;
    void xViewRange;
    void plotBbox;
    if (!cursorMode || cursorX === null) return null;
    const frame = primaryFrame;
    const nativeX = displayXToNativeX(cursorX);
    const chFloat = nativeXToChannel(nativeX, frame);
    const chIdx = frame ? Math.max(0, Math.min(frame.channels - 1, Math.round(chFloat))) : 0;
    const energyKev = frame?.calibrated ? frame.xKev[chIdx] : nativeX;
    let counts = 0;
    if (frame && frame.channels > 0) {
      const live = frame.liveTime > 0 ? frame.liveTime : 1;
      const bgLive = frame.bgLiveTime > 0 ? frame.bgLiveTime : 1;
      let val = spectraStore.isCps ? frame.fgY[chIdx] / live : frame.fgY[chIdx];
      if (spectraStore.isBkgSub && frame.bgY && frame.bgY.length === frame.channels) {
        val -= spectraStore.isCps ? frame.bgY[chIdx] / bgLive : frame.bgY[chIdx] * (live / bgLive);
      }
      counts = val;
    }
    const px = displayXToOverPx(cursorX);
    return {
      energyKev,
      channel: chIdx,
      counts,
      px,
      isCalibrated: Boolean(frame?.calibrated),
    };
  });

  // Selected ROI screen positions for staggered 44x44px drag handles
  const selectedRoiOverlay = $derived.by(() => {
    // Depend on plotScaleRev, xViewRange & plotBbox so handles reposition on rebuild/zoom/pan/resize
    void plotScaleRev;
    void xViewRange;
    void plotBbox;
    const roi = selectedRoi;
    if (!roi || !uplotInstance) return null;
    const isDraggingThis = draggingRoiEdge?.tag === roi.tag;
    const xLow = isDraggingThis ? draggingRoiEdge!.xLow : roi.xLow;
    const xHigh = isDraggingThis ? draggingRoiEdge!.xHigh : roi.xHigh;
    const leftPx = displayXToOverPx(nativeXToDisplayX(xLow));
    const rightPx = displayXToOverPx(nativeXToDisplayX(xHigh));
    if (leftPx === null || rightPx === null) return null;
    if (rightPx < -22 || leftPx > plotBbox.width + 22) return null;
    return {
      roi,
      leftPx: Math.max(0, Math.min(plotBbox.width, leftPx)),
      rightPx: Math.max(0, Math.min(plotBbox.width, rightPx)),
      midPx: Math.max(56, Math.min(plotBbox.width - 56, (leftPx + rightPx) / 2)),
    };
  });

  // Pointer gesture handlers on the plot overlay
  function handleOverlayPointerDown(e: PointerEvent): void {
    if ((e.target as HTMLElement | null)?.closest('[data-plot-control]')) {
      return;
    }
    const el = e.currentTarget as HTMLElement;
    el.setPointerCapture(e.pointerId);
    activePointers.set(e.pointerId, { x: e.clientX, y: e.clientY });

    if (activePointers.size === 2) {
      // Transition to 2-finger pinch-zoom
      panStart = null;
      draftRoi = null;
      const pts = Array.from(activePointers.values());
      const dist = Math.max(10, Math.hypot(pts[1].x - pts[0].x, pts[1].y - pts[0].y));
      const overRect = uplotInstance?.over.getBoundingClientRect();
      const midPx = overRect ? (pts[0].x + pts[1].x) / 2 - overRect.left : plotBbox.width / 2;
      const curMin = uplotInstance?.scales.x.min ?? getFullXBounds()[0];
      const curMax = uplotInstance?.scales.x.max ?? getFullXBounds()[1];
      pinchStart = { dist, midPx, startMin: curMin, startMax: curMax };
      return;
    }

    if (activePointers.size === 1) {
      if (addRoiMode) {
        const xVal = clientXToDisplayX(e.clientX);
        if (xVal !== null) {
          draftRoi = { xStart: xVal, xEnd: xVal };
        }
        return;
      }

      const curMin = uplotInstance?.scales.x.min ?? getFullXBounds()[0];
      const curMax = uplotInstance?.scales.x.max ?? getFullXBounds()[1];
      panStart = {
        pointerId: e.pointerId,
        startClientX: e.clientX,
        startClientY: e.clientY,
        startMin: curMin,
        startMax: curMax,
        moved: false,
      };
    }
  }

  function handleOverlayPointerMove(e: PointerEvent): void {
    if (!activePointers.has(e.pointerId)) return;
    activePointers.set(e.pointerId, { x: e.clientX, y: e.clientY });

    // 2-finger pinch-zoom + pan
    if (activePointers.size === 2 && pinchStart && uplotInstance) {
      const pts = Array.from(activePointers.values());
      const newDist = Math.max(10, Math.hypot(pts[1].x - pts[0].x, pts[1].y - pts[0].y));
      const scaleFactor = pinchStart.dist / newDist;
      const startSpan = pinchStart.startMax - pinchStart.startMin;
      const newSpan = startSpan * scaleFactor;
      const overRect = uplotInstance.over.getBoundingClientRect();
      const frac = Math.max(0, Math.min(1, pinchStart.midPx / Math.max(1, overRect.width)));
      const anchorVal = pinchStart.startMin + frac * startSpan;
      const newMidPx = (pts[0].x + pts[1].x) / 2 - overRect.left;
      const newFrac = Math.max(0, Math.min(1, newMidPx / Math.max(1, overRect.width)));
      const newMin = anchorVal - newFrac * newSpan;
      const newMax = newMin + newSpan;
      applyXScale(newMin, newMax);
      return;
    }

    // + ROI drag-create
    if (addRoiMode && draftRoi) {
      const xVal = clientXToDisplayX(e.clientX);
      if (xVal !== null) {
        draftRoi = { ...draftRoi, xEnd: xVal };
      }
      return;
    }

    // 1-finger pan
    if (panStart && panStart.pointerId === e.pointerId && uplotInstance) {
      const dx = e.clientX - panStart.startClientX;
      const dy = e.clientY - panStart.startClientY;
      if (!panStart.moved && Math.hypot(dx, dy) > 6) {
        panStart.moved = true;
      }
      if (panStart.moved) {
        const span = panStart.startMax - panStart.startMin;
        const deltaVal = -(dx / Math.max(1, plotBbox.width)) * span;
        applyXScale(panStart.startMin + deltaVal, panStart.startMax + deltaVal);
      }
    }
  }

  async function handleOverlayPointerUp(e: PointerEvent): Promise<void> {
    const el = e.currentTarget as HTMLElement;
    if (el.hasPointerCapture(e.pointerId)) {
      el.releasePointerCapture(e.pointerId);
    }
    activePointers.delete(e.pointerId);

    if (activePointers.size < 2) {
      pinchStart = null;
    }

    // Finish drag-create ROI
    if (addRoiMode && draftRoi) {
      const x0 = displayXToNativeX(Math.min(draftRoi.xStart, draftRoi.xEnd));
      const x1 = displayXToNativeX(Math.max(draftRoi.xStart, draftRoi.xEnd));
      draftRoi = null;
      if (Math.abs(x1 - x0) > 1) {
        try {
          await roisStore.addRoi({
            xLow: x0,
            xHigh: x1,
            ownerSpectrum: spectraStore.tabbedView ? (primarySpec?.name ?? null) : null,
            select: true,
            fit: true,
          });
          onRoiCreated?.();
        } catch (err) {
          appStore.pushToast(
            err instanceof Error ? err.message : 'Failed to create ROI',
            'error',
            'ROI',
          );
        }
      }
      return;
    }

    // Tap / Double-tap detection
    if (panStart && panStart.pointerId === e.pointerId) {
      const wasMoved = panStart.moved;
      panStart = null;
      if (!wasMoved) {
        const now = performance.now();
        const xDisplay = clientXToDisplayX(e.clientX);
        if (xDisplay === null) return;

        if (
          lastTap &&
          now - lastTap.time < 320 &&
          Math.hypot(e.clientX - lastTap.x, e.clientY - lastTap.y) < 28
        ) {
          // Double-tap -> snapPeakRoi
          lastTap = null;
          const nativeX = displayXToNativeX(xDisplay);
          try {
            const snapped = await roisStore.snapPeakRoi(
              nativeX,
              primarySpec?.name ?? null,
              spectraStore.tabbedView ? (primarySpec?.name ?? null) : null,
            );
            if (!snapped) {
              appStore.pushToast('No peak detected near tap position', 'info', 'Snap ROI');
            }
          } catch (err) {
            appStore.pushToast(
              err instanceof Error ? err.message : 'Peak snap failed',
              'error',
              'Snap ROI',
            );
          }
          return;
        }

        lastTap = { time: now, x: e.clientX, y: e.clientY };

        // Single tap: check if tapping an ROI band
        const nativeX = displayXToNativeX(xDisplay);
        const hitRoi = visibleRois.find((r) => nativeX >= r.xLow && nativeX <= r.xHigh);
        if (hitRoi) {
          void roisStore.select(hitRoi.tag);
        } else if (cursorMode) {
          cursorX = xDisplay;
        } else if (roisStore.selectedRoiTag) {
          void roisStore.select(null);
        }
      }
    }
  }

  function handleWheel(e: WheelEvent): void {
    if (!uplotInstance) return;
    e.preventDefault();
    const curMin = uplotInstance.scales.x.min ?? getFullXBounds()[0];
    const curMax = uplotInstance.scales.x.max ?? getFullXBounds()[1];
    const span = curMax - curMin;
    const factor = e.deltaY > 0 ? 1.18 : 0.85;
    const newSpan = span * factor;
    const overRect = uplotInstance.over.getBoundingClientRect();
    const frac = Math.max(0, Math.min(1, (e.clientX - overRect.left) / Math.max(1, overRect.width)));
    const anchor = curMin + frac * span;
    applyXScale(anchor - frac * newSpan, anchor + (1 - frac) * newSpan);
  }

  // Selected ROI edge handle dragging (44x44px pill handles)
  function startRoiEdgeDrag(roi: RoiDto, edge: 'left' | 'right', e: PointerEvent): void {
    if (!roi.movable) return;
    e.stopPropagation();
    const el = e.currentTarget as HTMLElement;
    el.setPointerCapture(e.pointerId);
    draggingRoiEdge = {
      tag: roi.tag,
      edge,
      xLow: roi.xLow,
      xHigh: roi.xHigh,
    };
  }

  function moveRoiEdgeDrag(e: PointerEvent): void {
    if (!draggingRoiEdge) return;
    e.stopPropagation();
    const xDisp = clientXToDisplayX(e.clientX);
    if (xDisp === null) return;
    const xNat = displayXToNativeX(xDisp);
    const minWidth = primaryFrame?.calibrated ? 5 : 2;
    if (draggingRoiEdge.edge === 'left') {
      draggingRoiEdge = {
        ...draggingRoiEdge,
        xLow: Math.min(draggingRoiEdge.xHigh - minWidth, xNat),
      };
    } else {
      draggingRoiEdge = {
        ...draggingRoiEdge,
        xHigh: Math.max(draggingRoiEdge.xLow + minWidth, xNat),
      };
    }
  }

  async function endRoiEdgeDrag(e: PointerEvent): Promise<void> {
    if (!draggingRoiEdge) return;
    e.stopPropagation();
    const el = e.currentTarget as HTMLElement;
    if (el.hasPointerCapture(e.pointerId)) {
      el.releasePointerCapture(e.pointerId);
    }
    const { tag, xLow, xHigh } = draggingRoiEdge;
    draggingRoiEdge = null;
    try {
      await roisStore.updateBounds(tag, xLow, xHigh, true);
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to update ROI bounds',
        'error',
        'ROI',
      );
    }
  }

  // Cursor Scrubber handle drag
  function startCursorDrag(e: PointerEvent): void {
    e.stopPropagation();
    const el = e.currentTarget as HTMLElement;
    el.setPointerCapture(e.pointerId);
    draggingCursor = true;
  }

  function moveCursorDrag(e: PointerEvent): void {
    if (!draggingCursor) return;
    e.stopPropagation();
    const xDisp = clientXToDisplayX(e.clientX);
    if (xDisp !== null) {
      cursorX = xDisp;
    }
  }

  function endCursorDrag(e: PointerEvent): void {
    if (!draggingCursor) return;
    e.stopPropagation();
    const el = e.currentTarget as HTMLElement;
    if (el.hasPointerCapture(e.pointerId)) {
      el.releasePointerCapture(e.pointerId);
    }
    draggingCursor = false;
  }

  async function deleteSelectedRoi(roi: RoiDto): Promise<void> {
    try {
      await roisStore.remove(roi.tag);
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to delete ROI',
        'error',
        'ROI',
      );
    }
  }
  function handleOverlayPointerCancel(e: PointerEvent): void {
    const el = e.currentTarget as HTMLElement;
    if (el.hasPointerCapture(e.pointerId)) {
      el.releasePointerCapture(e.pointerId);
    }
    activePointers.delete(e.pointerId);
    panStart = null;
    pinchStart = null;
    draftRoi = null;
  }

  function cancelRoiEdgeDrag(e: PointerEvent): void {
    const el = e.currentTarget as HTMLElement;
    if (el.hasPointerCapture(e.pointerId)) {
      el.releasePointerCapture(e.pointerId);
    }
    draggingRoiEdge = null;
  }
</script>

<div
  bind:this={containerEl}
  class="relative flex min-h-0 w-full flex-1 flex-col overflow-hidden bg-[var(--plot-bg)] select-none"
>
  <!-- uPlot mount host -->
  <div bind:this={plotHostEl} class="h-full w-full"></div>

  <!-- Interactive touch/pointer overlay aligned strictly with uPlot bbox -->
  <div
    role="application"
    aria-label="Interactive spectrum plot"
    style="left: {plotBbox.left}px; top: {plotBbox.top}px; width: {plotBbox.width}px; height: {plotBbox.height}px;"
    onpointerdown={handleOverlayPointerDown}
    onpointermove={handleOverlayPointerMove}
    onpointerup={handleOverlayPointerUp}
    onpointercancel={handleOverlayPointerCancel}
    onwheel={handleWheel}
    class="absolute touch-none {addRoiMode ? 'cursor-crosshair' : 'cursor-grab active:cursor-grabbing'}"
  >
    <!-- + ROI Mode banner hint -->
    {#if addRoiMode}
      <div
        data-plot-control
        class="pointer-events-none absolute top-2 left-1/2 -translate-x-1/2 rounded-full border border-[var(--accent)]/60 bg-[var(--surface)]/90 px-3 py-1 text-[11px] font-semibold text-[var(--accent)] shadow-md backdrop-blur-xs"
      >
        Drag across a peak to create ROI
      </div>
    {/if}

    <!-- Selected ROI staggered 44x44px drag handles + quick Edit / Delete chip -->
    {#if selectedRoiOverlay}
      {@const ov = selectedRoiOverlay}
      {#if ov.roi.movable}
        <!-- Left edge pill handle (staggered upper-middle) -->
        <button
          type="button"
          data-plot-control
          aria-label="Adjust ROI left bound"
          style="left: {ov.leftPx}px; top: 30%;"
          onpointerdown={(e) => startRoiEdgeDrag(ov.roi, 'left', e)}
          onpointermove={moveRoiEdgeDrag}
          onpointerup={endRoiEdgeDrag}
          onpointercancel={cancelRoiEdgeDrag}
          class="absolute flex min-h-[44px] min-w-[44px] -translate-x-1/2 -translate-y-1/2 touch-none items-center justify-center rounded-full focus:outline-none"
        >
          <span
            class="flex h-8 w-5 items-center justify-center rounded-full border-2 border-[var(--bg)] bg-[var(--accent)] text-[10px] font-bold text-[var(--bg)] shadow-lg"
          >
            ‹
          </span>
        </button>

        <!-- Right edge pill handle (staggered lower-middle so handles never overlap on narrow peaks) -->
        <button
          type="button"
          data-plot-control
          aria-label="Adjust ROI right bound"
          style="left: {ov.rightPx}px; top: 62%;"
          onpointerdown={(e) => startRoiEdgeDrag(ov.roi, 'right', e)}
          onpointermove={moveRoiEdgeDrag}
          onpointerup={endRoiEdgeDrag}
          onpointercancel={cancelRoiEdgeDrag}
          class="absolute flex min-h-[44px] min-w-[44px] -translate-x-1/2 -translate-y-1/2 touch-none items-center justify-center rounded-full focus:outline-none"
        >
          <span
            class="flex h-8 w-5 items-center justify-center rounded-full border-2 border-[var(--bg)] bg-[var(--accent)] text-[10px] font-bold text-[var(--bg)] shadow-lg"
          >
            ›
          </span>
        </button>
      {/if}

      <!-- Quick Edit / Delete floating chip (offset below cursor HUD when cursorMode is active) -->
      <div
        data-plot-control
        style="left: {ov.midPx}px; top: {cursorMode ? 52 : 8}px;"
        class="absolute flex -translate-x-1/2 items-center gap-1 rounded-full border border-[var(--border)] bg-[var(--surface)]/95 p-1 shadow-lg backdrop-blur-xs"
      >
        <span class="num-mono max-w-[110px] truncate pl-2 text-[11px] font-semibold text-[var(--text)]">
          {ov.roi.alias ||
            (ov.roi.fit?.mu != null ? `${ov.roi.fit.mu.toFixed(1)} keV` : `${ov.roi.xLow.toFixed(0)}–${ov.roi.xHigh.toFixed(0)}`)}
        </span>
        <button
          type="button"
          onclick={() => onEditRoi?.(ov.roi)}
          aria-label="Edit ROI"
          class="flex h-7 w-7 items-center justify-center rounded-full bg-[var(--accent)]/15 text-[var(--accent)] hover:bg-[var(--accent)]/25"
        >
          <Pencil class="h-3.5 w-3.5" />
        </button>
        <button
          type="button"
          onclick={() => deleteSelectedRoi(ov.roi)}
          aria-label="Delete ROI"
          class="flex h-7 w-7 items-center justify-center rounded-full bg-[var(--error)]/15 text-[var(--error)] hover:bg-[var(--error)]/25"
        >
          <Trash2 class="h-3.5 w-3.5" />
        </button>
      </div>
    {/if}

    <!-- Cursor Scrubber handle + live readout badge -->
    {#if cursorMode && cursorReadout}
      <!-- Floating live readout badge -->
      <div
        data-plot-control
        class="absolute top-2 right-2 flex items-center gap-2 rounded-xl border border-[var(--accent)]/50 bg-[var(--surface)]/95 px-2.5 py-1.5 text-[11px] shadow-lg backdrop-blur-xs"
      >
        <Crosshair class="h-3.5 w-3.5 shrink-0 text-[var(--accent)]" />
        <div class="num-mono flex flex-col leading-tight">
          <span class="font-semibold text-[var(--text)]">
            {cursorReadout.isCalibrated
              ? `${cursorReadout.energyKev.toFixed(1)} keV`
              : `Ch ${cursorReadout.channel}`}
          </span>
          <span class="text-[10px] text-[var(--text-muted)]">
            Ch {cursorReadout.channel} · {spectraStore.isCps
              ? `${cursorReadout.counts.toFixed(2)} cps`
              : `${Math.round(cursorReadout.counts)} cnt`}
          </span>
        </div>
        {#if onLookupEnergy}
          <button
            type="button"
            onclick={() => onLookupEnergy(cursorReadout.energyKev)}
            title="Lookup nuclides near this energy"
            class="flex min-h-[30px] items-center gap-1 rounded-lg bg-[var(--accent)]/15 px-2 text-[11px] font-semibold text-[var(--accent)] hover:bg-[var(--accent)]/25"
          >
            <Search class="h-3 w-3" />
            <span>ID</span>
          </button>
        {/if}
      </div>

      <!-- Draggable 44x44px cursor scrubber pill at bottom of plot -->
      {#if cursorReadout.px !== null && cursorReadout.px >= 0 && cursorReadout.px <= plotBbox.width}
        <button
          type="button"
          data-plot-control
          aria-label="Drag cursor scrubber"
          style="left: {cursorReadout.px}px; bottom: 4px;"
          onpointerdown={startCursorDrag}
          onpointermove={moveCursorDrag}
          onpointerup={endCursorDrag}
          onpointercancel={endCursorDrag}
          class="absolute flex min-h-[44px] min-w-[44px] -translate-x-1/2 touch-none items-end justify-center pb-1 focus:outline-none"
        >
          <span
            class="flex h-6 items-center gap-1 rounded-full border border-[var(--bg)] bg-[var(--accent)] px-2 text-[10px] font-bold text-[var(--bg)] shadow-lg"
          >
            ↔
          </span>
        </button>
      {/if}
    {/if}

    <!-- Floating Reset Zoom button when zoomed -->
    {#if isZoomed}
      <button
        type="button"
        data-plot-control
        onclick={resetZoom}
        aria-label="Reset zoom"
        class="absolute right-2 bottom-2 flex min-h-[36px] items-center gap-1.5 rounded-full border border-[var(--border)] bg-[var(--surface)]/92 px-3 text-xs font-semibold text-[var(--text)] shadow-md backdrop-blur-xs hover:border-[var(--accent)]"
      >
        <RotateCcw class="h-3.5 w-3.5 text-[var(--accent)]" />
        <span>Reset</span>
      </button>
    {/if}
  </div>

  <!-- Empty state overlay -->
  {#if !primarySpec}
    <div
      class="pointer-events-none absolute inset-0 flex flex-col items-center justify-center pr-5 pl-10 text-center"
    >
      <p class="text-sm font-semibold text-[var(--text)]">No spectrum loaded</p>
      <p class="mt-1 max-w-xs text-xs text-[var(--text-muted)]">
        Connect a detector or load a spectrum from the Library to inspect counts and fit ROIs.
      </p>
    </div>
  {/if}
</div>
