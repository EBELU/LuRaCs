<script lang="ts">
  import { MapPin, Sparkles, Target, Trash2, X } from '@lucide/svelte';
  import type { PeakFeatureLineDto } from '$lib/bridge';
  import type { PlotExtraMarker } from '$lib/plots/SpectrumCanvasPlot.svelte';
  import { appStore, roisStore, spectraStore } from '$lib/stores';
  import { NumericStepper } from '$lib/ui';

  interface Props {
    open?: boolean;
    initialEnergyKev?: number;
    activeMarkers?: PlotExtraMarker[];
    onPlaceMarker?: (marker: PlotExtraMarker) => void;
    onClearMarkers?: () => void;
    onSnapRoi?: (energyKev: number) => void;
    onclose?: () => void;
  }

  let {
    open,
    initialEnergyKev = 661.7,
    activeMarkers = [],
    onPlaceMarker,
    onClearMarkers,
    onSnapRoi,
    onclose,
  }: Props = $props();

  const isVisible = $derived(open ?? appStore.activeSheet === 'peakFeatures');

  let energyKev = $state(661.7);
  let sumSecondKev = $state(511.0);
  let computing = $state(false);
  let initializedEnergy = $state(false);

  $effect(() => {
    if (isVisible && !initializedEnergy) {
      initializedEnergy = true;
      energyKev = Number.isFinite(initialEnergyKev) && initialEnergyKev > 0 ? initialEnergyKev : 661.7;
    }
    if (!isVisible) {
      initializedEnergy = false;
    }
  });

  // Compute Compton edge, backscatter, single & double escape peaks via Rust core
  $effect(() => {
    if (!isVisible) return;
    const e = energyKev;
    if (!Number.isFinite(e) || e <= 0) return;

    let cancelled = false;
    computing = true;
    spectraStore
      .computePeakFeatures(e)
      .catch((err) => {
        if (!cancelled) {
          appStore.pushToast(
            err instanceof Error ? err.message : 'Failed to compute peak features',
            'error',
            'Peak Features',
          );
        }
      })
      .finally(() => {
        if (!cancelled) computing = false;
      });

    return () => {
      cancelled = true;
    };
  });

  const features = $derived<PeakFeatureLineDto[]>(spectraStore.peakFeatures?.features ?? []);
  const selectedRoi = $derived(roisStore.selectedRoi);
  const sumPeakKev = $derived(energyKev + sumSecondKev);

  function close(): void {
    if (onclose) onclose();
    else appStore.closeSheet();
  }

  function isMarkerPlaced(label: string, kev: number): boolean {
    return activeMarkers.some(
      (m) => m.label === label && Math.abs(m.energyKev - kev) < 0.2,
    );
  }

  async function snapAt(kev: number): Promise<void> {
    if (onSnapRoi) {
      onSnapRoi(kev);
      return;
    }
    try {
      const specName = spectraStore.activeSpectrumName;
      const ownerSpec = spectraStore.tabbedView ? specName : null;
      await roisStore.snapPeakRoi(kev, specName, ownerSpec);
      appStore.pushToast(`Snapped ROI near ${kev.toFixed(1)} keV`, 'success', 'ROI');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to snap ROI',
        'error',
        'ROI',
      );
    }
  }
</script>

{#if isVisible}
  <!-- Non-blocking floating half-sheet / side drawer so the plot stays visible -->
  <div
    role="dialog"
    aria-label="Peak Features Calculator"
    class="fixed right-0 bottom-0 left-0 z-40 flex max-h-[54dvh] flex-col overflow-hidden rounded-t-2xl border-t border-[var(--border)] bg-[var(--surface)]/97 shadow-[0_-10px_32px_rgba(0,0,0,0.45)] backdrop-blur-md md:top-16 md:right-4 md:bottom-4 md:left-auto md:max-h-none md:w-[360px] md:rounded-2xl md:border"
  >
    <!-- Header -->
    <div
      class="flex shrink-0 items-center justify-between gap-2 border-b border-[var(--border)] px-3.5 py-2.5"
    >
      <div class="flex items-center gap-2">
        <Sparkles class="h-4 w-4 text-[var(--warning)]" />
        <h2 class="text-xs font-semibold tracking-wide text-[var(--text)] uppercase">
          Peak Features
        </h2>
      </div>

      <div class="flex items-center gap-1.5">
        {#if activeMarkers.length > 0 && onClearMarkers}
          <button
            type="button"
            onclick={onClearMarkers}
            class="flex min-h-[34px] items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--surface-raised)] px-2 text-[11px] font-medium text-[var(--text-muted)] hover:text-[var(--error)]"
          >
            <Trash2 class="h-3 w-3" />
            <span>Clear ({activeMarkers.length})</span>
          </button>
        {/if}
        <button
          type="button"
          onclick={close}
          aria-label="Close Peak Features"
          class="flex min-h-[36px] min-w-[36px] items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)]"
        >
          <X class="h-4 w-4" />
        </button>
      </div>
    </div>

    <!-- Scrollable content -->
    <div class="scroll-smooth-touch safe-bottom min-h-0 flex-1 space-y-3 overflow-y-auto p-3.5">
      <!-- Photopeak Energy Input -->
      <NumericStepper
        label="Photopeak Energy"
        unit="keV"
        bind:value={energyKev}
        min={1}
        max={20000}
        step={1}
        precision={1}
      />

      <!-- Quick presets -->
      <div class="flex flex-wrap items-center gap-1.5">
        {#if selectedRoi?.fit?.mu != null}
          <button
            type="button"
            onclick={() => (energyKev = Number(selectedRoi.fit!.mu!.toFixed(1)))}
            class="rounded-full border border-[var(--accent)]/50 bg-[var(--accent)]/15 px-2.5 py-1 text-[10px] font-semibold text-[var(--accent)]"
          >
            ROI μ ({selectedRoi.fit.mu.toFixed(1)})
          </button>
        {/if}
        {#each [
          { label: '511', kev: 511.0 },
          { label: 'Cs-137', kev: 661.7 },
          { label: 'Co-60', kev: 1332.5 },
          { label: 'K-40', kev: 1460.8 },
          { label: 'Tl-208', kev: 2614.5 },
        ] as preset (preset.label)}
          <button
            type="button"
            onclick={() => (energyKev = preset.kev)}
            class="rounded-full border border-[var(--border)] bg-[var(--bg)] px-2.5 py-1 text-[10px] font-medium text-[var(--text-muted)] hover:border-[var(--accent)]/60 hover:text-[var(--text)]"
          >
            {preset.label}
          </button>
        {/each}
      </div>

      <!-- Selected ROI Fit Summary -->
      {#if selectedRoi?.fit}
        <div
          class="num-mono grid grid-cols-2 gap-2 rounded-xl border border-[var(--border)] bg-[var(--bg)] p-2.5 text-[11px]"
        >
          <div>
            <span class="text-[var(--text-muted)]">Centroid: </span>
            <span class="font-semibold text-[var(--text)]">
              {selectedRoi.fit.mu != null ? `${selectedRoi.fit.mu.toFixed(2)} keV` : '—'}
            </span>
          </div>
          <div>
            <span class="text-[var(--text-muted)]">FWHM: </span>
            <span class="font-semibold text-[var(--text)]">
              {selectedRoi.fit.fwhm != null ? `${selectedRoi.fit.fwhm.toFixed(2)} keV` : '—'}
            </span>
          </div>
          <div>
            <span class="text-[var(--text-muted)]">Gross: </span>
            <span class="text-[var(--text)]">
              {selectedRoi.fit.grossCounts != null
                ? Math.round(selectedRoi.fit.grossCounts)
                : Math.round(selectedRoi.roiCounts)}
            </span>
          </div>
          <div>
            <span class="text-[var(--text-muted)]">Net: </span>
            <span class="font-semibold text-[var(--success)]">
              {selectedRoi.fit.netCounts != null ? Math.round(selectedRoi.fit.netCounts) : '—'}
            </span>
          </div>
        </div>
      {/if}

      <!-- Computed Peak Features (Compton edge, backscatter, single/double escape) -->
      <div class="space-y-1.5">
        <div class="flex items-center justify-between">
          <span class="text-[11px] font-semibold text-[var(--text-muted)] uppercase">
            Derived Features
          </span>
          {#if computing}
            <span class="text-[10px] text-[var(--text-muted)]">Computing…</span>
          {/if}
        </div>

        {#each features as feat (feat.label)}
          {#if feat.energyKev != null && Number.isFinite(feat.energyKev)}
            {@const placed = isMarkerPlaced(feat.label, feat.energyKev)}
            <div
              class="flex items-center justify-between gap-2 rounded-xl border border-[var(--border)] bg-[var(--bg)] px-2.5 py-2"
            >
              <div class="flex min-w-0 items-center gap-2">
                <span
                  class="h-2.5 w-2.5 shrink-0 rounded-full"
                  style="background-color: {feat.defaultColor};"
                ></span>
                <div class="min-w-0">
                  <p class="truncate text-xs font-semibold text-[var(--text)]">{feat.label}</p>
                  <p class="num-mono text-[11px] text-[var(--text-muted)]">
                    {feat.energyKev.toFixed(1)} keV
                  </p>
                </div>
              </div>

              <div class="flex shrink-0 items-center gap-1">
                {#if onPlaceMarker}
                  <button
                    type="button"
                    onclick={() =>
                      onPlaceMarker({
                        energyKev: feat.energyKev!,
                        label: feat.label,
                        color: feat.defaultColor,
                      })}
                    class="flex min-h-[34px] items-center gap-1 rounded-lg border px-2 text-[11px] font-semibold {placed
                      ? 'border-[var(--accent)] bg-[var(--accent)]/20 text-[var(--accent)]'
                      : 'border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)]'}"
                  >
                    <MapPin class="h-3 w-3" />
                    <span>{placed ? 'Pinned' : 'Mark'}</span>
                  </button>
                {/if}
                <button
                  type="button"
                  onclick={() => snapAt(feat.energyKev!)}
                  class="flex min-h-[34px] items-center gap-1 rounded-lg bg-[var(--accent)]/15 px-2 text-[11px] font-semibold text-[var(--accent)]"
                >
                  <Target class="h-3 w-3" />
                  <span>Snap</span>
                </button>
              </div>
            </div>
          {/if}
        {/each}
      </div>

      <!-- Sum Peak Helper -->
      <div class="space-y-2 rounded-xl border border-[var(--border)] bg-[var(--bg)] p-2.5">
        <div class="flex items-center justify-between">
          <span class="text-[11px] font-semibold text-[var(--text-muted)] uppercase">
            Sum Peak Helper
          </span>
          <span class="num-mono text-xs font-bold text-[var(--accent)]">
            {sumPeakKev.toFixed(1)} keV
          </span>
        </div>
        <NumericStepper
          label="Second Gamma (E₂)"
          unit="keV"
          bind:value={sumSecondKev}
          min={1}
          max={20000}
          step={1}
          precision={1}
        />
        <div class="flex items-center gap-2">
          {#if onPlaceMarker}
            <button
              type="button"
              onclick={() =>
                onPlaceMarker({
                  energyKev: sumPeakKev,
                  label: `Sum ${sumPeakKev.toFixed(0)}`,
                  color: '#c084fc',
                })}
              class="flex min-h-[36px] flex-1 items-center justify-center gap-1.5 rounded-lg border border-[var(--border)] bg-[var(--surface-raised)] text-xs font-semibold text-[var(--text)]"
            >
              <MapPin class="h-3.5 w-3.5 text-[#c084fc]" />
              <span>Mark Sum Peak</span>
            </button>
          {/if}
          <button
            type="button"
            onclick={() => snapAt(sumPeakKev)}
            class="flex min-h-[36px] flex-1 items-center justify-center gap-1.5 rounded-lg bg-[var(--accent)]/15 text-xs font-semibold text-[var(--accent)]"
          >
            <Target class="h-3.5 w-3.5" />
            <span>Snap ROI</span>
          </button>
        </div>
      </div>
    </div>
  </div>
{/if}
