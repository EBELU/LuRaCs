<script lang="ts">
  import {
    CheckCircle2,
    Download,
    FileText,
    Loader2,
    LocateFixed,
    MapPin,
    Share2,
    X,
  } from '@lucide/svelte';
  import type { ExportModeDto, GpsFixDto } from '$lib/bridge';
  import { appStore, devicesStore, mapStore, measureStore, spectraStore } from '$lib/stores';

  interface Props {
    open: boolean;
    onClose: () => void;
  }

  let { open, onClose }: Props = $props();

  let selectedSpectrum = $state<string>('');
  let fileName = $state<string>('');
  let latitudeText = $state<string>('');
  let longitudeText = $state<string>('');
  let altitudeText = $state<string>('');
  let activeExportMode = $state<ExportModeDto | null>(null);
  let gpsFilledOnce = $state(false);

  const bestGpsFix = $derived.by<GpsFixDto | null>(() => {
    if (mapStore.latestFix && mapStore.latestFix.valid) {
      return mapStore.latestFix;
    }
    const detName = devicesStore.activeDetector?.name;
    if (detName) {
      const devFix = mapStore.deviceFixes[detName];
      if (devFix && devFix.valid) return devFix;
    }
    return mapStore.latestFix;
  });

  const fixQualityLabel = $derived.by(() => {
    const fix = bestGpsFix;
    if (!fix) return 'No GPS';
    if (!fix.valid) return 'Searching…';
    if (fix.fixType >= 3) return '3D Fix';
    if (fix.fixType === 2) return '2D Fix';
    return 'Fix';
  });

  const fixQualityGood = $derived(
    Boolean(bestGpsFix?.valid && bestGpsFix.latitude !== null && bestGpsFix.longitude !== null),
  );

  // Sync default spectrum selection when opening
  $effect(() => {
    if (open) {
      if (!selectedSpectrum) {
        selectedSpectrum =
          spectraStore.activeSpectrumName ??
          devicesStore.activeDetector?.name ??
          spectraStore.spectra[0]?.name ??
          '';
      }
      if (!gpsFilledOnce && fixQualityGood && !latitudeText && !longitudeText) {
        applyGpsFix(bestGpsFix, true);
        gpsFilledOnce = true;
      }
    }
  });

  function applyGpsFix(fix: GpsFixDto | null, silent = false): void {
    if (!fix || !fix.valid || fix.latitude === null || fix.longitude === null) {
      if (!silent) {
        appStore.pushToast(
          'No valid GPS fix available yet. Enable Phone GPS in Connections or Map.',
          'warning',
          'GPS Autofill',
        );
      }
      return;
    }
    latitudeText = fix.latitude.toFixed(6);
    longitudeText = fix.longitude.toFixed(6);
    altitudeText = fix.altitude !== null && Number.isFinite(fix.altitude) ? fix.altitude.toFixed(1) : '';
    if (!silent) {
      appStore.pushToast(
        `Coordinates filled (${fix.latitude.toFixed(5)}, ${fix.longitude.toFixed(5)})`,
        'success',
        'GPS Autofill',
      );
    }
  }

  async function handleAutofillGps(): Promise<void> {
    if (fixQualityGood && bestGpsFix) {
      applyGpsFix(bestGpsFix);
      return;
    }
    try {
      const started = await mapStore.startAndroidGps();
      if (started && mapStore.latestFix?.valid) {
        applyGpsFix(mapStore.latestFix);
      } else {
        appStore.pushToast(
          started
            ? 'Phone GPS started — waiting for satellite lock…'
            : 'Phone GPS is unavailable on this device.',
          'info',
          'GPS',
        );
      }
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to read GPS fix',
        'error',
        'GPS',
      );
    }
  }

  function parseOptionalNumber(raw: string): number | undefined {
    const trimmed = raw.trim().replace(',', '.');
    if (!trimmed) return undefined;
    const n = Number.parseFloat(trimmed);
    return Number.isFinite(n) ? n : undefined;
  }

  async function handleExport(mode: ExportModeDto): Promise<void> {
    if (measureStore.exporting) return;
    activeExportMode = mode;
    try {
      const lat = parseOptionalNumber(latitudeText) ?? 0;
      const lon = parseOptionalNumber(longitudeText) ?? 0;
      const trimmedFile = fileName.trim();

      const result = await measureStore.exportReport({
        spectrumName: selectedSpectrum || null,
        latitude: lat,
        longitude: lon,
        mode,
        fileName: trimmedFile || null,
      });

      const outName =
        result.saved?.display_name ?? result.fileNames[0] ?? 'report.n42';

      appStore.pushToast(
        mode === 'share'
          ? `Shared ANSI N42.42 report (${outName})`
          : `Saved ANSI N42.42 report to ${outName}`,
        'success',
        'N42 Report',
      );
      onClose();
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to export N42.42 report',
        'error',
        'N42 Report',
      );
    } finally {
      activeExportMode = null;
    }
  }

  function handleKeyDown(event: KeyboardEvent): void {
    if (open && event.key === 'Escape' && !appStore.confirmModal) {
      onClose();
    }
  }
</script>

<svelte:window onkeydown={handleKeyDown} />

{#if open}
  <div
    role="dialog"
    aria-modal="true"
    aria-labelledby="n42-report-sheet-title"
    class="fixed inset-0 z-40 flex items-end justify-center bg-black/65 backdrop-blur-xs md:items-center md:p-4"
  >
    <button
      type="button"
      aria-label="Close N42 Report dialog"
      onclick={onClose}
      class="fixed inset-0 cursor-default"
    ></button>

    <div
      class="relative z-10 flex max-h-[92vh] w-full max-w-xl flex-col overflow-hidden rounded-t-2xl border border-[var(--border)] bg-[var(--bg)] shadow-2xl md:rounded-2xl"
    >
      <!-- Header -->
      <div
        class="flex shrink-0 items-center justify-between gap-3 border-b border-[var(--border)] bg-[var(--surface)] px-4 py-3"
      >
        <div class="flex min-w-0 items-center gap-2.5">
          <div
            class="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-[var(--accent)]/15 text-[var(--accent)]"
          >
            <FileText class="h-5 w-5" />
          </div>
          <div class="min-w-0">
            <h2
              id="n42-report-sheet-title"
              class="truncate text-base font-semibold text-[var(--text)]"
            >
              ANSI N42.42 Survey Report
            </h2>
            <p class="truncate text-xs text-[var(--text-muted)]">
              Export spectrum, ground survey rates, and field metadata
            </p>
          </div>
        </div>

        <button
          type="button"
          onclick={onClose}
          aria-label="Close"
          class="flex min-h-[44px] min-w-[44px] shrink-0 items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)]"
        >
          <X class="h-5 w-5" />
        </button>
      </div>

      <!-- Scrollable Body -->
      <div class="scroll-smooth-touch min-h-0 flex-1 space-y-4 overflow-y-auto p-4">
        <!-- Included Measurement Summary -->
        <div class="grid grid-cols-2 gap-2 rounded-xl border border-[var(--border)] bg-[var(--surface)] p-3 text-xs">
          <div>
            <p class="text-[10px] font-semibold tracking-wide text-[var(--text-muted)] uppercase">
              Foreground Survey
            </p>
            {#if measureStore.foreground.measurementTime > 0}
              <p class="num-mono mt-0.5 font-semibold text-[var(--text)]">
                {measureStore.foreground.measurementTime.toFixed(1)}s · {measureStore.foreground.meanCountRate.toFixed(1)} cps
              </p>
            {:else}
              <p class="mt-0.5 text-[var(--text-muted)]">Not recorded</p>
            {/if}
          </div>
          <div>
            <p class="text-[10px] font-semibold tracking-wide text-[var(--text-muted)] uppercase">
              Background Survey
            </p>
            {#if measureStore.background.measurementTime > 0}
              <p class="num-mono mt-0.5 font-semibold text-[var(--text)]">
                {measureStore.background.measurementTime.toFixed(1)}s · {measureStore.background.meanCountRate.toFixed(1)} cps
              </p>
            {:else}
              <p class="mt-0.5 text-[var(--text-muted)]">Not recorded</p>
            {/if}
          </div>
        </div>

        <!-- Spectrum & File Name -->
        <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <label class="flex flex-col gap-1">
            <span class="text-xs font-medium text-[var(--text-muted)]">Attached Spectrum</span>
            <select
              bind:value={selectedSpectrum}
              class="min-h-[44px] rounded-xl border border-[var(--border)] bg-[var(--surface)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
            >
              <option value="">None (survey data only)</option>
              {#each spectraStore.spectra as spec (spec.name)}
                <option value={spec.name}>{spec.name}</option>
              {/each}
            </select>
          </label>

          <label class="flex flex-col gap-1">
            <span class="text-xs font-medium text-[var(--text-muted)]">File Name (optional)</span>
            <input
              type="text"
              bind:value={fileName}
              placeholder="survey-report.n42"
              class="min-h-[44px] rounded-xl border border-[var(--border)] bg-[var(--surface)] px-3 text-sm text-[var(--text)] placeholder:text-[var(--text-muted)]/60 outline-none focus:border-[var(--accent)]"
            />
          </label>
        </div>

        <!-- Operator & Location -->
        <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <label class="flex flex-col gap-1">
            <span class="text-xs font-medium text-[var(--text-muted)]">Operator / Author</span>
            <input
              type="text"
              bind:value={measureStore.authorName}
              placeholder="Field operator name"
              class="min-h-[44px] rounded-xl border border-[var(--border)] bg-[var(--surface)] px-3 text-sm text-[var(--text)] placeholder:text-[var(--text-muted)]/60 outline-none focus:border-[var(--accent)]"
            />
          </label>

          <label class="flex flex-col gap-1">
            <span class="text-xs font-medium text-[var(--text-muted)]">Location / Sample</span>
            <input
              type="text"
              bind:value={measureStore.location}
              placeholder="Site, zone, or sample ID"
              class="min-h-[44px] rounded-xl border border-[var(--border)] bg-[var(--surface)] px-3 text-sm text-[var(--text)] placeholder:text-[var(--text-muted)]/60 outline-none focus:border-[var(--accent)]"
            />
          </label>
        </div>

        <!-- GPS Coordinates & Autofill -->
        <section class="space-y-2.5 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
          <div class="flex flex-wrap items-center justify-between gap-2">
            <div class="flex items-center gap-2">
              <MapPin class="h-4 w-4 text-[var(--accent)]" />
              <span class="text-xs font-semibold tracking-wide text-[var(--text)] uppercase">
                GPS Coordinates
              </span>
              <span
                class="inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[10px] font-semibold {fixQualityGood
                  ? 'bg-[var(--success)]/15 text-[var(--success)]'
                  : 'bg-[var(--surface-raised)] text-[var(--text-muted)]'}"
              >
                {#if fixQualityGood}
                  <CheckCircle2 class="h-3 w-3" />
                {/if}
                {fixQualityLabel}
              </span>
            </div>

            <button
              type="button"
              onclick={handleAutofillGps}
              class="flex min-h-[38px] items-center gap-1.5 rounded-xl border border-[var(--accent)]/50 bg-[var(--accent)]/15 px-3 text-xs font-semibold text-[var(--accent)] transition-colors hover:bg-[var(--accent)]/25"
            >
              <LocateFixed class="h-3.5 w-3.5" />
              <span>Autofill from Phone GPS</span>
            </button>
          </div>

          <div class="grid grid-cols-1 gap-2.5 sm:grid-cols-3">
            <label class="flex flex-col gap-1">
              <span class="text-[11px] font-medium text-[var(--text-muted)]">Latitude (°)</span>
              <input
                type="text"
                inputmode="decimal"
                bind:value={latitudeText}
                placeholder="55.676100"
                class="num-mono min-h-[42px] rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
              />
            </label>

            <label class="flex flex-col gap-1">
              <span class="text-[11px] font-medium text-[var(--text-muted)]">Longitude (°)</span>
              <input
                type="text"
                inputmode="decimal"
                bind:value={longitudeText}
                placeholder="12.568300"
                class="num-mono min-h-[42px] rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
              />
            </label>

            <label class="flex flex-col gap-1">
              <span class="text-[11px] font-medium text-[var(--text-muted)]">Altitude (m)</span>
              <input
                type="text"
                inputmode="decimal"
                bind:value={altitudeText}
                placeholder="—"
                class="num-mono min-h-[42px] rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
              />
            </label>
          </div>

          {#if bestGpsFix?.source}
            <p class="text-[11px] text-[var(--text-muted)]">
              Source: {bestGpsFix.source}
              {#if bestGpsFix.updateRate > 0}
                · {bestGpsFix.updateRate.toFixed(1)} Hz
              {/if}
            </p>
          {/if}
        </section>

        <!-- Environmental Conditions -->
        <div class="grid grid-cols-2 gap-2.5 sm:grid-cols-4">
          <label class="flex flex-col gap-1">
            <span class="text-[11px] font-medium text-[var(--text-muted)]">Weather</span>
            <input
              type="text"
              bind:value={measureStore.weather}
              placeholder="Clear"
              class="min-h-[42px] rounded-xl border border-[var(--border)] bg-[var(--surface)] px-2.5 text-xs text-[var(--text)] outline-none focus:border-[var(--accent)]"
            />
          </label>

          <label class="flex flex-col gap-1">
            <span class="text-[11px] font-medium text-[var(--text-muted)]">Wind Dir</span>
            <input
              type="text"
              bind:value={measureStore.windDirection}
              placeholder="NW"
              class="min-h-[42px] rounded-xl border border-[var(--border)] bg-[var(--surface)] px-2.5 text-xs text-[var(--text)] outline-none focus:border-[var(--accent)]"
            />
          </label>

          <label class="flex flex-col gap-1">
            <span class="text-[11px] font-medium text-[var(--text-muted)]">Wind (m/s)</span>
            <input
              type="number"
              step="0.5"
              min="0"
              bind:value={measureStore.windSpeed}
              class="num-mono min-h-[42px] rounded-xl border border-[var(--border)] bg-[var(--surface)] px-2.5 text-xs text-[var(--text)] outline-none focus:border-[var(--accent)]"
            />
          </label>

          <label class="flex flex-col gap-1">
            <span class="text-[11px] font-medium text-[var(--text-muted)]">Temp (°C)</span>
            <input
              type="number"
              step="0.5"
              bind:value={measureStore.airTemperature}
              class="num-mono min-h-[42px] rounded-xl border border-[var(--border)] bg-[var(--surface)] px-2.5 text-xs text-[var(--text)] outline-none focus:border-[var(--accent)]"
            />
          </label>
        </div>

        <!-- Title / Remark -->
        <label class="flex flex-col gap-1">
          <span class="text-xs font-medium text-[var(--text-muted)]">Title / Remark</span>
          <textarea
            rows="3"
            bind:value={measureStore.remark}
            placeholder="Survey notes, source distance, shielding, anomalies…"
            class="rounded-xl border border-[var(--border)] bg-[var(--surface)] p-3 text-sm text-[var(--text)] placeholder:text-[var(--text-muted)]/60 outline-none focus:border-[var(--accent)]"
          ></textarea>
        </label>
      </div>

      <!-- Footer: Dual Export Actions (Share Sheet + SAF Save) -->
      <div
        class="safe-bottom grid shrink-0 grid-cols-2 gap-2.5 border-t border-[var(--border)] bg-[var(--surface)] p-4"
      >
        <button
          type="button"
          onclick={() => handleExport('share')}
          disabled={measureStore.exporting}
          class="flex min-h-[48px] items-center justify-center gap-2 rounded-xl border border-[var(--accent)]/60 bg-[var(--accent)]/15 px-4 text-sm font-semibold text-[var(--accent)] transition-colors hover:bg-[var(--accent)]/25 disabled:opacity-50"
        >
          {#if measureStore.exporting && activeExportMode === 'share'}
            <Loader2 class="h-4 w-4 animate-spin" />
            <span>Sharing…</span>
          {:else}
            <Share2 class="h-4 w-4" />
            <span>Share Report</span>
          {/if}
        </button>

        <button
          type="button"
          onclick={() => handleExport('saf')}
          disabled={measureStore.exporting}
          class="flex min-h-[48px] items-center justify-center gap-2 rounded-xl bg-[var(--accent)] px-4 text-sm font-bold text-slate-950 transition-opacity hover:opacity-90 disabled:opacity-50"
        >
          {#if measureStore.exporting && activeExportMode === 'saf'}
            <Loader2 class="h-4 w-4 animate-spin" />
            <span>Saving…</span>
          {:else}
            <Download class="h-4 w-4" />
            <span>Save to Device</span>
          {/if}
        </button>
      </div>
    </div>
  </div>
{/if}
