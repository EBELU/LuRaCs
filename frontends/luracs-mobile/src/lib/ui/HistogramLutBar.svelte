<script module lang="ts">
  export const COLORMAP_NAMES = [
    'Viridis',
    'Inferno',
    'Plasma',
    'Turbo',
    'Magma',
    'Grayscale',
  ] as const;

  export type ColormapName = (typeof COLORMAP_NAMES)[number];

  type RgbStop = readonly [number, number, number, number]; // [t 0..1, r, g, b]

  const COLORMAP_STOPS: Record<ColormapName, readonly RgbStop[]> = {
    Viridis: [
      [0.0, 68, 1, 84],
      [0.14, 72, 40, 120],
      [0.29, 62, 74, 137],
      [0.43, 49, 104, 142],
      [0.57, 38, 130, 142],
      [0.71, 53, 183, 121],
      [0.86, 144, 215, 67],
      [1.0, 253, 231, 37],
    ],
    Inferno: [
      [0.0, 0, 0, 4],
      [0.14, 27, 12, 65],
      [0.29, 74, 12, 107],
      [0.43, 120, 28, 109],
      [0.57, 165, 44, 96],
      [0.71, 207, 68, 70],
      [0.86, 237, 105, 37],
      [0.94, 251, 155, 6],
      [1.0, 252, 255, 164],
    ],
    Plasma: [
      [0.0, 13, 8, 135],
      [0.14, 70, 3, 159],
      [0.29, 114, 1, 168],
      [0.43, 156, 23, 158],
      [0.57, 189, 55, 134],
      [0.71, 216, 87, 107],
      [0.86, 237, 121, 83],
      [0.94, 251, 159, 58],
      [1.0, 240, 249, 33],
    ],
    Turbo: [
      [0.0, 48, 18, 59],
      [0.14, 67, 79, 188],
      [0.29, 40, 156, 236],
      [0.43, 26, 212, 182],
      [0.57, 122, 241, 90],
      [0.71, 217, 224, 52],
      [0.86, 251, 145, 42],
      [0.94, 221, 61, 20],
      [1.0, 122, 4, 3],
    ],
    Magma: [
      [0.0, 0, 0, 4],
      [0.14, 24, 15, 61],
      [0.29, 68, 15, 118],
      [0.43, 114, 31, 129],
      [0.57, 158, 47, 127],
      [0.71, 205, 64, 113],
      [0.86, 241, 96, 93],
      [0.94, 253, 149, 103],
      [1.0, 252, 253, 191],
    ],
    Grayscale: [
      [0.0, 8, 10, 14],
      [0.5, 128, 132, 138],
      [1.0, 250, 252, 255],
    ],
  };

  const lutCache = new Map<string, Uint8ClampedArray>();

  function resolveColormapName(name: string): ColormapName {
    const normalized = name.trim().toLowerCase();
    for (const candidate of COLORMAP_NAMES) {
      if (candidate.toLowerCase() === normalized) return candidate;
    }
    return 'Viridis';
  }

  /**
   * Builds (and caches) a 256×4 RGBA lookup table for the given colormap name.
   */
  export function buildColormapLut(name: string): Uint8ClampedArray {
    const key = resolveColormapName(name);
    const cached = lutCache.get(key);
    if (cached) return cached;

    const stops = COLORMAP_STOPS[key];
    const lut = new Uint8ClampedArray(256 * 4);

    for (let i = 0; i < 256; i++) {
      const t = i / 255;
      let seg = 0;
      while (seg < stops.length - 2 && t > stops[seg + 1][0]) {
        seg += 1;
      }
      const s0 = stops[seg];
      const s1 = stops[seg + 1];
      const span = Math.max(1e-6, s1[0] - s0[0]);
      const frac = Math.min(1, Math.max(0, (t - s0[0]) / span));

      const offset = i * 4;
      lut[offset] = Math.round(s0[1] + (s1[1] - s0[1]) * frac);
      lut[offset + 1] = Math.round(s0[2] + (s1[2] - s0[2]) * frac);
      lut[offset + 2] = Math.round(s0[3] + (s1[3] - s0[3]) * frac);
      lut[offset + 3] = 255;
    }

    lutCache.set(key, lut);
    return lut;
  }

  export function buildColormapCssGradient(name: string): string {
    const key = resolveColormapName(name);
    const stops = COLORMAP_STOPS[key];
    const parts = stops.map(
      ([t, r, g, b]) => `rgb(${r}, ${g}, ${b}) ${(t * 100).toFixed(1)}%`,
    );
    return `linear-gradient(to right, ${parts.join(', ')})`;
  }
</script>

<script lang="ts">
  import { Palette, RotateCcw } from '@lucide/svelte';

  interface Props {
    colormap?: ColormapName;
    logScale?: boolean;
    lutMin?: number;
    lutMax?: number;
    /** Normalized 0..1 bin heights for the intensity histogram overlay. */
    histogram?: number[];
    dataMin?: number;
    dataMax?: number;
    onAutoReset?: () => void;
  }

  let {
    colormap = $bindable<ColormapName>('Viridis'),
    logScale = $bindable(true),
    lutMin = $bindable(0),
    lutMax = $bindable(1),
    histogram = [],
    dataMin = 0,
    dataMax = 100,
    onAutoReset,
  }: Props = $props();

  const MIN_GAP = 0.02;

  const gradientCss = $derived(buildColormapCssGradient(colormap));

  function formatCount(n: number): string {
    if (!Number.isFinite(n)) return '0';
    if (n >= 10000) return `${(n / 1000).toFixed(1)}k`;
    if (n >= 100) return n.toFixed(0);
    if (n >= 10) return n.toFixed(1);
    return n.toFixed(2);
  }

  function mapNormalizedToRaw(norm: number): number {
    const lo = Math.max(0, dataMin);
    const hi = Math.max(lo + 1e-6, dataMax);
    if (logScale) {
      const logLo = Math.log10(lo + 1);
      const logHi = Math.log10(hi + 1);
      return Math.pow(10, logLo + norm * (logHi - logLo)) - 1;
    }
    return lo + norm * (hi - lo);
  }

  const displayMin = $derived(mapNormalizedToRaw(lutMin));
  const displayMax = $derived(mapNormalizedToRaw(lutMax));

  function handleMinInput(event: Event): void {
    const next = Number.parseFloat((event.currentTarget as HTMLInputElement).value);
    if (!Number.isFinite(next)) return;
    lutMin = Math.min(Math.max(0, next), Math.max(0, lutMax - MIN_GAP));
  }

  function handleMaxInput(event: Event): void {
    const next = Number.parseFloat((event.currentTarget as HTMLInputElement).value);
    if (!Number.isFinite(next)) return;
    lutMax = Math.max(Math.min(1, next), Math.min(1, lutMin + MIN_GAP));
  }

  function handleAuto(): void {
    lutMin = 0;
    lutMax = 1;
    onAutoReset?.();
  }
</script>

<div
  class="flex shrink-0 flex-col gap-2 border-t border-[var(--border)] bg-[var(--surface)] px-2.5 py-2"
>
  <!-- Top row: Colormap selector + preview + Log/Lin + Auto -->
  <div class="flex items-center justify-between gap-2">
    <div class="flex min-w-0 flex-1 items-center gap-2">
      <div class="relative flex min-w-0 items-center gap-1.5">
        <Palette class="h-3.5 w-3.5 shrink-0 text-[var(--text-muted)]" />
        <select
          aria-label="Waterfall colormap"
          bind:value={colormap}
          class="h-9 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2 py-1 pr-6 text-xs leading-normal font-medium text-[var(--text)] outline-none focus:border-[var(--accent)]"
        >
          {#each COLORMAP_NAMES as name (name)}
            <option value={name}>{name}</option>
          {/each}
        </select>
      </div>

      <!-- Live colormap gradient preview -->
      <div
        aria-hidden="true"
        class="hidden h-3 min-w-[48px] flex-1 rounded-full border border-[var(--border)]/80 sm:block"
        style="background: {gradientCss};"
      ></div>
    </div>

    <div class="flex shrink-0 items-center gap-1.5">
      <button
        type="button"
        onclick={() => (logScale = !logScale)}
        aria-pressed={logScale}
        class="min-h-[34px] rounded-lg border px-2.5 text-[11px] font-semibold transition-colors {logScale
          ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
          : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)] hover:text-[var(--text)]'}"
      >
        {logScale ? 'Log' : 'Lin'}
      </button>

      <button
        type="button"
        onclick={handleAuto}
        title="Auto-fit contrast range"
        class="flex min-h-[34px] items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 text-[11px] font-medium text-[var(--text-muted)] transition-colors hover:border-[var(--accent)]/60 hover:text-[var(--text)] active:bg-[var(--surface-raised)]"
      >
        <RotateCcw class="h-3 w-3" />
        <span>Auto</span>
      </button>
    </div>
  </div>

  <!-- Bottom row: Compact histogram + dual-handle LUT contrast range slider -->
  <div class="flex items-center gap-2">
    <span class="num-mono w-11 shrink-0 text-right text-[10px] text-[var(--text-muted)]">
      {formatCount(displayMin)}
    </span>

    <div class="relative flex h-8 flex-1 items-center select-none">
      <!-- Background histogram + active LUT window -->
      <div
        class="relative h-6 w-full overflow-hidden rounded-md border border-[var(--border)] bg-[var(--plot-bg)]"
      >
        <!-- Active LUT colormap gradient band -->
        <div
          class="absolute inset-y-0 opacity-55"
          style="left: {lutMin * 100}%; width: {Math.max(1, (lutMax - lutMin) * 100)}%; background: {gradientCss};"
        ></div>

        <!-- Dimmed clamped regions outside [lutMin, lutMax] -->
        <div
          class="absolute inset-y-0 left-0 bg-[var(--bg)]/70"
          style="width: {lutMin * 100}%;"
        ></div>
        <div
          class="absolute inset-y-0 right-0 bg-[var(--bg)]/70"
          style="width: {(1 - lutMax) * 100}%;"
        ></div>

        <!-- Histogram bars -->
        {#if histogram.length > 0}
          <div class="absolute inset-0 flex items-end gap-[1px] px-[1px]">
            {#each histogram as bin, idx (idx)}
              <div
                class="flex-1 rounded-t-[1px] bg-[var(--text)]/50"
                style="height: {Math.max(4, Math.min(100, Math.round(bin * 100)))}%;"
              ></div>
            {/each}
          </div>
        {/if}

        <!-- Active window edge ticks -->
        <div
          class="pointer-events-none absolute inset-y-0 w-[2px] bg-[var(--accent)]"
          style="left: calc({lutMin * 100}% - 1px);"
        ></div>
        <div
          class="pointer-events-none absolute inset-y-0 w-[2px] bg-[var(--accent)]"
          style="left: calc({lutMax * 100}% - 1px);"
        ></div>
      </div>

      <!-- Dual native range inputs layered cleanly for touch + keyboard accessibility -->
      <input
        type="range"
        min="0"
        max="1"
        step="0.005"
        value={lutMin}
        oninput={handleMinInput}
        aria-label="LUT minimum contrast"
        class="lut-range pointer-events-none absolute inset-0 h-full w-full appearance-none bg-transparent {lutMin > 0.5 ? 'z-20' : 'z-10'}"
      />
      <input
        type="range"
        min="0"
        max="1"
        step="0.005"
        value={lutMax}
        oninput={handleMaxInput}
        aria-label="LUT maximum contrast"
        class="lut-range pointer-events-none absolute inset-0 z-10 h-full w-full appearance-none bg-transparent"
      />
    </div>

    <span class="num-mono w-11 shrink-0 text-left text-[10px] text-[var(--text-muted)]">
      {formatCount(displayMax)}
    </span>
  </div>
</div>

<style>
  .lut-range::-webkit-slider-thumb {
    -webkit-appearance: none;
    appearance: none;
    pointer-events: auto;
    height: 22px;
    width: 14px;
    border-radius: 5px;
    background: var(--text);
    border: 2px solid var(--accent);
    box-shadow: 0 1px 4px rgba(0, 0, 0, 0.55);
    cursor: ew-resize;
  }

  .lut-range::-moz-range-thumb {
    pointer-events: auto;
    height: 22px;
    width: 14px;
    border-radius: 5px;
    background: var(--text);
    border: 2px solid var(--accent);
    box-shadow: 0 1px 4px rgba(0, 0, 0, 0.55);
    cursor: ew-resize;
  }

  .lut-range::-webkit-slider-runnable-track {
    background: transparent;
  }

  .lut-range::-moz-range-track {
    background: transparent;
  }
</style>
