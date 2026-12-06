<script lang="ts">
  import { Activity, Clock, Crosshair, MapPin, Radiation, X } from '@lucide/svelte';
  import {
    formatCps,
    formatDateTime,
    formatDoseRate,
    type NormalizedTrackPoint,
  } from './mapUtils';

  interface Props {
    point: NormalizedTrackPoint;
    accentColor?: string;
    onClose: () => void;
    onCenter: (point: NormalizedTrackPoint) => void;
  }

  let { point, accentColor = 'var(--accent)', onClose, onCenter }: Props = $props();
</script>

<div
  role="dialog"
  aria-label="Selected breadcrumb point details"
  class="w-[min(320px,calc(100vw-1.5rem))] rounded-xl border border-[var(--border)] bg-[var(--surface)]/95 p-3 shadow-xl backdrop-blur-md"
>
  <div class="flex items-start justify-between gap-2">
    <div class="flex min-w-0 items-center gap-2">
      <span
        class="h-3 w-3 shrink-0 rounded-full ring-2 ring-white/40"
        style="background-color: {accentColor};"
      ></span>
      <div class="min-w-0">
        <p class="truncate text-xs font-semibold text-[var(--text)]">{point.trackName}</p>
        <p class="flex items-center gap-1 text-[11px] text-[var(--text-muted)]">
          <Clock class="h-3 w-3 shrink-0" />
          <span class="num-mono truncate">{formatDateTime(point.timestamp)}</span>
        </p>
      </div>
    </div>

    <button
      type="button"
      onclick={onClose}
      aria-label="Close callout"
      class="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg text-[var(--text-muted)] transition-colors hover:bg-[var(--surface-raised)] hover:text-[var(--text)]"
    >
      <X class="h-4 w-4" />
    </button>
  </div>

  <!-- Radiation readouts -->
  <div class="mt-2.5 grid grid-cols-2 gap-2">
    <div class="rounded-lg border border-[var(--border)]/70 bg-[var(--surface-raised)]/60 px-2.5 py-2">
      <div class="flex items-center gap-1 text-[10px] font-medium tracking-wide text-[var(--text-muted)] uppercase">
        <Radiation class="h-3 w-3 text-[var(--warning)]" />
        <span>Dose Rate</span>
      </div>
      <div class="num-mono mt-0.5 text-sm font-semibold text-[var(--text)]">
        {formatDoseRate(point.doseRate)}
      </div>
    </div>

    <div class="rounded-lg border border-[var(--border)]/70 bg-[var(--surface-raised)]/60 px-2.5 py-2">
      <div class="flex items-center gap-1 text-[10px] font-medium tracking-wide text-[var(--text-muted)] uppercase">
        <Activity class="h-3 w-3 text-[var(--accent)]" />
        <span>Count Rate</span>
      </div>
      <div class="num-mono mt-0.5 text-sm font-semibold text-[var(--text)]">
        {formatCps(point.countRate)}
      </div>
    </div>
  </div>

  <!-- Coordinates -->
  <div
    class="mt-2 flex items-center gap-1.5 rounded-lg border border-[var(--border)]/60 bg-[var(--bg)]/60 px-2.5 py-1.5 text-[11px] text-[var(--text-muted)]"
  >
    <MapPin class="h-3.5 w-3.5 shrink-0 text-[var(--accent)]" />
    <span class="num-mono truncate">
      {point.latitude.toFixed(6)}, {point.longitude.toFixed(6)}
      {#if point.altitude !== null && Number.isFinite(point.altitude)}
        · {point.altitude.toFixed(1)} m
      {/if}
    </span>
  </div>

  <!-- Actions -->
  <div class="mt-2.5 flex items-center justify-end gap-2">
    <button
      type="button"
      onclick={onClose}
      class="min-h-[38px] rounded-lg border border-[var(--border)] px-3 text-xs font-medium text-[var(--text-muted)] transition-colors hover:bg-[var(--surface-raised)] hover:text-[var(--text)]"
    >
      Close
    </button>
    <button
      type="button"
      onclick={() => onCenter(point)}
      class="flex min-h-[38px] items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3 text-xs font-semibold text-slate-950 transition-colors hover:bg-[var(--accent-hover)]"
    >
      <Crosshair class="h-3.5 w-3.5" />
      <span>Center Here</span>
    </button>
  </div>
</div>
