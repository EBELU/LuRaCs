<script lang="ts">
  import { Atom, Layers, Target } from '@lucide/svelte';
  import type { RoiDto } from '$lib/bridge';
  import SpectrumCanvasPlot, {
    type PlotExtraMarker,
  } from '$lib/plots/SpectrumCanvasPlot.svelte';
  import { appStore, roisStore, spectraStore } from '$lib/stores';
  import { BottomSheet, type SheetSnap } from '$lib/ui';
  import DerivativesModal from './DerivativesModal.svelte';
  import PeakFeaturesSheet from './PeakFeaturesSheet.svelte';
  import RoiEditSheet from './RoiEditSheet.svelte';
  import SpectrumToolbar from './SpectrumToolbar.svelte';
  import IsotopicsSheetTab from './sheets/IsotopicsSheetTab.svelte';
  import RoisSheetTab from './sheets/RoisSheetTab.svelte';
  import SpectraSheetTab from './sheets/SpectraSheetTab.svelte';

  type SheetTab = 'spectra' | 'rois' | 'isotopics';

  let logScale = $state(false);
  let xAxisMode = $state<'energy' | 'channel'>('energy');
  let addRoiMode = $state(false);
  let cursorMode = $state(false);
  let cursorX = $state<number | null>(null);

  let sheetSnap = $state<SheetSnap>('peek');
  let activeSheetTab = $state<SheetTab>('rois');
  let editingRoiTag = $state<string | null>(null);
  let derivativesOpen = $state(false);
  let peakFeaturesOpen = $state(false);
  let lookupEnergyKev = $state<number | null>(null);
  let extraMarkers = $state<PlotExtraMarker[]>([]);

  let zoomSeq = 0;
  let zoomRequest = $state<{ xMin: number; xMax: number; seq: number } | null>(null);
  let resetZoomSeq = $state(0);

  const editingRoi = $derived<RoiDto | null>(
    editingRoiTag ? (roisStore.rois.find((r) => r.tag === editingRoiTag) ?? null) : null,
  );

  function requestZoom(xMin: number, xMax: number): void {
    const span = Math.max(20, xMax - xMin);
    const pad = span * 0.35;
    zoomSeq += 1;
    zoomRequest = { xMin: Math.max(0, xMin - pad), xMax: xMax + pad, seq: zoomSeq };
  }

  function handleSelectAndZoomRoi(roi: RoiDto): void {
    void roisStore.select(roi.tag);
    requestZoom(roi.xLow, roi.xHigh);
  }

  function handleEditRoi(roi: RoiDto): void {
    void roisStore.select(roi.tag);
    editingRoiTag = roi.tag;
  }

  function handleLookupEnergy(energyKev: number): void {
    lookupEnergyKev = energyKev;
    activeSheetTab = 'isotopics';
    if (sheetSnap === 'peek') {
      sheetSnap = 'half';
    }
  }

  function handlePlaceFeatureMarker(marker: PlotExtraMarker): void {
    const exists = extraMarkers.some(
      (m) => m.label === marker.label && Math.abs(m.energyKev - marker.energyKev) < 0.2,
    );
    if (exists) {
      extraMarkers = extraMarkers.filter(
        (m) => !(m.label === marker.label && Math.abs(m.energyKev - marker.energyKev) < 0.2),
      );
    } else {
      extraMarkers = [...extraMarkers, marker];
    }
  }

  function handleClearFeatureMarkers(): void {
    extraMarkers = [];
  }

  async function handleSnapRoiAtEnergy(energyKev: number): Promise<void> {
    try {
      const specName = spectraStore.activeSpectrumName;
      const ownerSpec = spectraStore.tabbedView ? specName : null;
      const snapped = await roisStore.snapPeakRoi(energyKev, specName, ownerSpec);
      if (snapped) {
        requestZoom(snapped[0], snapped[1]);
        appStore.pushToast(`Snapped ROI near ${energyKev.toFixed(1)} keV`, 'success', 'ROI');
      } else {
        appStore.pushToast(`No peak found near ${energyKev.toFixed(1)} keV`, 'info', 'ROI');
      }
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to snap ROI',
        'error',
        'ROI',
      );
    }
  }

  const showPeakFeatures = $derived(peakFeaturesOpen || appStore.activeSheet === 'peakFeatures');

  const cursorEnergyKev = $derived.by<number | null>(() => {
    if (cursorX === null || !Number.isFinite(cursorX)) return null;
    if (xAxisMode === 'energy') return cursorX;
    const frame = spectraStore.activeFrame;
    if (frame?.calibrated && frame.xKev.length > 0) {
      const idx = Math.max(0, Math.min(frame.xKev.length - 1, Math.round(cursorX)));
      return frame.xKev[idx];
    }
    return cursorX;
  });

  const sheetTitle = $derived(
    activeSheetTab === 'spectra'
      ? `Spectra (${spectraStore.spectra.length})`
      : activeSheetTab === 'rois'
        ? `ROIs (${roisStore.rois.length})`
        : 'Isotopics & Peaks',
  );
</script>

<div class="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden md:flex-row">
  <!-- Primary plot column -->
  <div class="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
    <SpectrumToolbar
      {logScale}
      {xAxisMode}
      {addRoiMode}
      {cursorMode}
      onToggleLog={() => (logScale = !logScale)}
      onToggleXAxis={() => (xAxisMode = xAxisMode === 'energy' ? 'channel' : 'energy')}
      onToggleAddRoi={() => (addRoiMode = !addRoiMode)}
      onToggleCursor={() => (cursorMode = !cursorMode)}
      onResetZoom={() => (resetZoomSeq += 1)}
      onOpenPeakFeatures={() => (peakFeaturesOpen = true)}
    />

    <!-- Compact horizontal spectrum pill switcher in Tabbed mode -->
    {#if spectraStore.tabbedView && spectraStore.spectra.length > 1}
      <div
        role="tablist"
        aria-label="Loaded spectra"
        class="flex shrink-0 items-center gap-1.5 overflow-x-auto border-b border-[var(--border)]/70 bg-[var(--bg)] px-2.5 py-1.5"
      >
        {#each spectraStore.spectra as spec (spec.name)}
          {@const isActive = spectraStore.activeSpectrum?.name === spec.name}
          <button
            type="button"
            role="tab"
            aria-selected={isActive}
            onclick={() => spectraStore.setActiveSpectrum(spec.name)}
            class="flex min-h-[34px] shrink-0 items-center gap-1.5 rounded-full border px-3 text-xs font-medium transition-colors {isActive
              ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
              : 'border-[var(--border)] bg-[var(--surface)] text-[var(--text-muted)] hover:text-[var(--text)]'}"
          >
            <span
              class="h-2 w-2 shrink-0 rounded-full"
              style="background-color: {spec.colorForeground || 'var(--plot-series-0)'};"
            ></span>
            <span class="max-w-[140px] truncate">{spec.name}</span>
          </button>
        {/each}
      </div>
    {/if}

    <!-- Interactive uPlot Spectrum Canvas -->
    <SpectrumCanvasPlot
      {logScale}
      {xAxisMode}
      {addRoiMode}
      {cursorMode}
      bind:cursorX
      {extraMarkers}
      {zoomRequest}
      {resetZoomSeq}
      onEditRoi={handleEditRoi}
      onLookupEnergy={handleLookupEnergy}
      onRoiCreated={() => (addRoiMode = false)}
    />
  </div>

  <!-- 3-tab BottomSheet (Phone) / Right Side Panel (Tablet & Desktop) -->
  <BottomSheet
    bind:snap={sheetSnap}
    title={sheetTitle}
    desktopPosition="right"
    desktopWidth="360px"
  >
    {#snippet headerExtra()}
      <div
        role="tablist"
        aria-label="Spectrum details tabs"
        class="flex items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--bg)] p-0.5"
      >
        <button
          type="button"
          role="tab"
          aria-selected={activeSheetTab === 'spectra'}
          onclick={() => {
            activeSheetTab = 'spectra';
            if (sheetSnap === 'peek') sheetSnap = 'half';
          }}
          class="flex min-h-[28px] items-center gap-1 rounded-md px-2 text-[11px] font-semibold transition-colors {activeSheetTab ===
          'spectra'
            ? 'bg-[var(--accent)]/20 text-[var(--accent)]'
            : 'text-[var(--text-muted)] hover:text-[var(--text)]'}"
        >
          <Layers class="h-3 w-3" />
          <span>Spectra</span>
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={activeSheetTab === 'rois'}
          onclick={() => {
            activeSheetTab = 'rois';
            if (sheetSnap === 'peek') sheetSnap = 'half';
          }}
          class="flex min-h-[28px] items-center gap-1 rounded-md px-2 text-[11px] font-semibold transition-colors {activeSheetTab ===
          'rois'
            ? 'bg-[var(--accent)]/20 text-[var(--accent)]'
            : 'text-[var(--text-muted)] hover:text-[var(--text)]'}"
        >
          <Target class="h-3 w-3" />
          <span>ROIs</span>
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={activeSheetTab === 'isotopics'}
          onclick={() => {
            activeSheetTab = 'isotopics';
            if (sheetSnap === 'peek') sheetSnap = 'half';
          }}
          class="flex min-h-[28px] items-center gap-1 rounded-md px-2 text-[11px] font-semibold transition-colors {activeSheetTab ===
          'isotopics'
            ? 'bg-[var(--accent)]/20 text-[var(--accent)]'
            : 'text-[var(--text-muted)] hover:text-[var(--text)]'}"
        >
          <Atom class="h-3 w-3" />
          <span>Isotopics</span>
        </button>
      </div>
    {/snippet}

    {#if activeSheetTab === 'spectra'}
      <SpectraSheetTab />
    {:else if activeSheetTab === 'rois'}
      <RoisSheetTab
        onSelectRoi={handleSelectAndZoomRoi}
        onEditRoi={handleEditRoi}
        {cursorX}
      />
    {:else}
      <IsotopicsSheetTab
        {lookupEnergyKev}
        onClearLookup={() => (lookupEnergyKev = null)}
        onZoomToRange={requestZoom}
        onSnapPeakRoi={handleSnapRoiAtEnergy}
        onOpenDerivatives={() => (derivativesOpen = true)}
      />
    {/if}
  </BottomSheet>
</div>

<!-- Modals & secondary sheets -->
{#if editingRoi}
  <RoiEditSheet roi={editingRoi} onclose={() => (editingRoiTag = null)} />
{/if}

{#if derivativesOpen}
  <DerivativesModal onclose={() => (derivativesOpen = false)} />
{/if}

{#if showPeakFeatures}
  <PeakFeaturesSheet
    open={showPeakFeatures}
    initialEnergyKev={cursorEnergyKev ?? roisStore.selectedRoi?.fit?.mu ?? 661.7}
    activeMarkers={extraMarkers}
    onPlaceMarker={handlePlaceFeatureMarker}
    onClearMarkers={handleClearFeatureMarkers}
    onSnapRoi={handleSnapRoiAtEnergy}
    onclose={() => {
      peakFeaturesOpen = false;
      if (appStore.activeSheet === 'peakFeatures') {
        appStore.closeSheet();
      }
    }}
  />
{/if}
