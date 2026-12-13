<script lang="ts">
  import {
    Activity,
    Atom,
    ChevronDown,
    ChevronUp,
    Crosshair,
    Eye,
    EyeOff,
    LineChart,
    Search,
    Sparkles,
    X,
  } from '@lucide/svelte';
  import { appStore, nuclidesStore, roisStore, spectraStore } from '$lib/stores';
  import { NumericStepper } from '$lib/ui';

  interface Props {
    lookupEnergyKev?: number | null;
    onClearLookup?: () => void;
    onZoomToRange: (xMin: number, xMax: number) => void;
    onSnapPeakRoi: (energyKev: number) => void;
    onOpenDerivatives: () => void;
  }

  let {
    lookupEnergyKev = null,
    onClearLookup,
    onZoomToRange,
    onSnapPeakRoi,
    onOpenDerivatives,
  }: Props = $props();

  let subSection = $state<'nuclides' | 'peaks'>('nuclides');
  let selectedChainName = $state<string | null>(null);
  let detailLoading = $state(false);
  let lookupToleranceKev = $state(15);

  // Peak search configuration
  let sensitivitySigma = $state(3.5);
  let useManualWindow = $state(false);
  let manualWindowLength = $state(11);
  let splitBlends = $state(true);
  let addRois = $state(false);
  let clearExistingRois = $state(false);

  // Load nuclide catalog lazily on first mount
  $effect(() => {
    if (nuclidesStore.nuclides.length === 0 && !nuclidesStore.loading) {
      void nuclidesStore.loadCatalog(true).catch((err) => {
        appStore.pushToast(
          err instanceof Error ? err.message : 'Failed to load nuclide catalog',
          'error',
          'Isotopics',
        );
      });
    }
  });

  // Switch to nuclides view whenever a cursor energy lookup arrives
  $effect(() => {
    if (lookupEnergyKev !== null) {
      subSection = 'nuclides';
    }
  });

  const activeChainMembers = $derived.by<Set<string> | null>(() => {
    if (!selectedChainName) return null;
    const chain = nuclidesStore.chains.find((c) => c.name === selectedChainName);
    return chain ? new Set(chain.members) : null;
  });

  const displayedNuclides = $derived.by(() => {
    let list = nuclidesStore.filteredNuclides;
    if (activeChainMembers) {
      list = list.filter((n) => activeChainMembers.has(n.id) || activeChainMembers.has(n.displayName));
    }
    return list.slice(0, 60);
  });

  // Emissions from tracked nuclides + currently inspected detail that fall near lookupEnergyKev
  const nearbyEmissions = $derived.by(() => {
    if (lookupEnergyKev === null) return [];
    const results: Array<{
      nuclide: string;
      energyKev: number;
      intensityPercent: number | null;
      delta: number;
    }> = [];

    const seen = new Set<string>();
    const addFrom = (name: string, emissions: typeof nuclidesStore.tracked[number]['emissions']) => {
      for (const em of emissions) {
        if (em.energyKev == null) continue;
        const delta = Math.abs(em.energyKev - lookupEnergyKev);
        if (delta <= lookupToleranceKev) {
          const key = `${name}:${em.energyKev.toFixed(1)}`;
          if (!seen.has(key)) {
            seen.add(key);
            results.push({
              nuclide: name,
              energyKev: em.energyKev,
              intensityPercent: em.intensityPercent,
              delta,
            });
          }
        }
      }
    };

    for (const tr of nuclidesStore.tracked) {
      addFrom(tr.name, tr.emissions);
    }
    if (nuclidesStore.selectedDetail) {
      addFrom(nuclidesStore.selectedDetail.displayName, nuclidesStore.selectedDetail.emissions);
    }

    return results.sort((a, b) => a.delta - b.delta);
  });

  async function toggleTrack(id: string, currentlyTracked: boolean): Promise<void> {
    try {
      await nuclidesStore.trackNuclide(id, !currentlyTracked);
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to toggle nuclide lines',
        'error',
        'Isotopics',
      );
    }
  }

  async function inspectNuclide(id: string): Promise<void> {
    if (nuclidesStore.selectedDetail?.id === id) {
      nuclidesStore.selectedDetail = null;
      return;
    }
    detailLoading = true;
    try {
      await nuclidesStore.loadDetail(id);
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to load nuclide details',
        'error',
        'Isotopics',
      );
    } finally {
      detailLoading = false;
    }
  }

  async function runPeakSearch(): Promise<void> {
    const specName = spectraStore.activeSpectrumName;
    try {
      const diag = await roisStore.runPeakSearch({
        spectrumName: specName,
        sensitivitySigma,
        manualWindowLength: useManualWindow ? Math.round(manualWindowLength) : null,
        splitBlends,
        addRois,
        clearExistingRois,
      });
      appStore.pushToast(
        `Detected ${diag.peaks.length} peak${diag.peaks.length === 1 ? '' : 's'}`,
        'success',
        'Peak Search',
      );
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Peak search failed',
        'error',
        'Peak Search',
      );
    }
  }
</script>

<div class="space-y-3">
  <!-- Sub-section switcher: Nuclides vs Peak Search -->
  <div class="grid grid-cols-2 gap-1.5 rounded-xl border border-[var(--border)] bg-[var(--bg)] p-1">
    <button
      type="button"
      onclick={() => (subSection = 'nuclides')}
      class="flex min-h-[36px] items-center justify-center gap-1.5 rounded-lg text-xs font-semibold transition-colors {subSection ===
      'nuclides'
        ? 'bg-[var(--accent)]/20 text-[var(--accent)]'
        : 'text-[var(--text-muted)]'}"
    >
      <Atom class="h-3.5 w-3.5" />
      <span>Nuclides ({nuclidesStore.tracked.length})</span>
    </button>
    <button
      type="button"
      onclick={() => (subSection = 'peaks')}
      class="flex min-h-[36px] items-center justify-center gap-1.5 rounded-lg text-xs font-semibold transition-colors {subSection ===
      'peaks'
        ? 'bg-[var(--accent)]/20 text-[var(--accent)]'
        : 'text-[var(--text-muted)]'}"
    >
      <Sparkles class="h-3.5 w-3.5" />
      <span>Peak Search</span>
    </button>
  </div>

  {#if subSection === 'nuclides'}
    <!-- Cursor Energy Lookup Card -->
    {#if lookupEnergyKev !== null}
      <div class="space-y-2 rounded-xl border border-[var(--accent)]/60 bg-[var(--accent)]/10 p-2.5">
        <div class="flex items-center justify-between gap-2">
          <div class="flex items-center gap-1.5 text-xs font-semibold text-[var(--accent)]">
            <Crosshair class="h-3.5 w-3.5" />
            <span class="num-mono">Lookup near {lookupEnergyKev.toFixed(1)} keV (±{lookupToleranceKev})</span>
          </div>
          {#if onClearLookup}
            <button
              type="button"
              onclick={onClearLookup}
              aria-label="Clear energy lookup"
              class="rounded-md p-1 text-[var(--text-muted)] hover:text-[var(--text)]"
            >
              <X class="h-3.5 w-3.5" />
            </button>
          {/if}
        </div>
        {#if nearbyEmissions.length > 0}
          <div class="space-y-1">
            {#each nearbyEmissions as item (`${item.nuclide}:${item.energyKev}`)}
              <div
                class="flex items-center justify-between rounded-lg bg-[var(--surface)] px-2.5 py-1.5 text-xs"
              >
                <div>
                  <span class="font-semibold text-[var(--text)]">{item.nuclide}</span>
                  <span class="num-mono ml-1.5 text-[var(--text-muted)]">
                    {item.energyKev.toFixed(1)} keV
                    {#if item.intensityPercent != null}
                      ({item.intensityPercent.toFixed(1)}%)
                    {/if}
                  </span>
                </div>
                <button
                  type="button"
                  onclick={() => onSnapPeakRoi(item.energyKev)}
                  class="rounded-md bg-[var(--accent)]/15 px-2 py-1 text-[10px] font-semibold text-[var(--accent)]"
                >
                  Snap ROI
                </button>
              </div>
            {/each}
          </div>
        {:else}
          <p class="text-[11px] text-[var(--text-muted)]">
            No tracked or inspected emissions within ±{lookupToleranceKev} keV. Track or inspect nuclides below to compare.
          </p>
        {/if}
      </div>
    {/if}

    <!-- Search input -->
    <div class="relative">
      <Search
        class="pointer-events-none absolute top-1/2 left-3 h-4 w-4 -translate-y-1/2 text-[var(--text-muted)]"
      />
      <input
        type="search"
        bind:value={nuclidesStore.searchQuery}
        placeholder="Search nuclide, element, or keV (e.g. Cs-137, cesium, 661.7)…"
        class="min-h-[40px] w-full rounded-xl border border-[var(--border)] bg-[var(--bg)] pr-3 pl-9 text-xs text-[var(--text)] outline-none focus:border-[var(--accent)]"
      />
    </div>

    <!-- Live emission-kind & source filter pills -->
    <div class="flex flex-wrap items-center gap-1.5">
      {#each [
        { id: 'all', label: 'All' },
        { id: 'gamma', label: 'γ' },
        { id: 'xray', label: 'X-ray' },
        { id: 'alpha', label: 'α' },
        { id: 'beta', label: 'β' },
      ] as const as chip (chip.id)}
        <button
          type="button"
          onclick={() => (nuclidesStore.emissionFilter = chip.id)}
          class="min-h-[28px] rounded-full border px-2.5 text-[11px] font-semibold {nuclidesStore.emissionFilter === chip.id
            ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
            : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)]'}"
        >
          {chip.label}
        </button>
      {/each}
      <button
        type="button"
        onclick={() => (nuclidesStore.ddepOnly = !nuclidesStore.ddepOnly)}
        class="min-h-[28px] rounded-full border px-2.5 text-[11px] font-semibold {nuclidesStore.ddepOnly
          ? 'border-[var(--success)] bg-[var(--success)]/15 text-[var(--success)]'
          : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)]'}"
      >
        DDEP
      </button>
    </div>

    <!-- Decay Chains quick filter pills -->
    {#if nuclidesStore.chains.length > 0}
      <div class="flex items-center gap-1.5 overflow-x-auto pb-1">
        <button
          type="button"
          onclick={() => (selectedChainName = null)}
          class="min-h-[30px] shrink-0 rounded-full border px-2.5 text-[11px] font-semibold {selectedChainName ===
          null
            ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
            : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)]'}"
        >
          All
        </button>
        {#each nuclidesStore.chains as chain (chain.name)}
          <button
            type="button"
            onclick={() =>
              (selectedChainName = selectedChainName === chain.name ? null : chain.name)}
            class="min-h-[30px] shrink-0 rounded-full border px-2.5 text-[11px] font-semibold {selectedChainName ===
            chain.name
              ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
              : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)]'}"
          >
            {chain.name}
          </button>
        {/each}
      </div>
    {/if}

    <!-- Active Tracked Nuclides badges -->
    {#if nuclidesStore.tracked.length > 0}
      <div class="flex flex-wrap gap-1.5">
        {#each nuclidesStore.tracked as tr (tr.name)}
          <button
            type="button"
            onclick={() => toggleTrack(tr.name, true)}
            class="flex items-center gap-1.5 rounded-full border border-[var(--border)] bg-[var(--surface-raised)] px-2.5 py-1 text-[11px] font-semibold text-[var(--text)]"
          >
            <span
              class="h-2 w-2 rounded-full"
              style="background-color: {tr.color || '#c084fc'};"
            ></span>
            <span>{tr.name}</span>
            <X class="h-3 w-3 text-[var(--text-muted)]" />
          </button>
        {/each}
      </div>
    {/if}

    <!-- Nuclide Catalog List -->
    {#if nuclidesStore.loading}
      <p class="py-4 text-center text-xs text-[var(--text-muted)]">Loading nuclide catalog…</p>
    {:else if displayedNuclides.length === 0}
      <p class="py-4 text-center text-xs text-[var(--text-muted)]">No matching nuclides.</p>
    {:else}
      <div class="space-y-1.5">
        {#each displayedNuclides as nuc (nuc.id)}
          {@const isExpanded = nuclidesStore.selectedDetail?.id === nuc.id}
          <div class="rounded-xl border border-[var(--border)] bg-[var(--bg)]">
            <div class="flex items-center justify-between gap-2 p-2">
              <button
                type="button"
                onclick={() => inspectNuclide(nuc.id)}
                class="flex min-w-0 flex-1 items-center gap-2 text-left"
              >
                <span
                  class="h-2.5 w-2.5 shrink-0 rounded-full"
                  style="background-color: {nuc.color || 'var(--border)'};"
                ></span>
                <div class="min-w-0 flex-1">
                  <div class="flex items-center gap-1.5">
                    <span class="truncate text-xs font-semibold text-[var(--text)]">
                      {nuc.displayName}
                    </span>
                    <span class="text-[10px] text-[var(--text-muted)]">
                      t½ {nuc.halfLifeDisplay}
                    </span>
                  </div>
                  <p class="text-[10px] text-[var(--text-muted)]">
                    {nuc.emissionCount} γ line{nuc.emissionCount === 1 ? '' : 's'}
                  </p>
                </div>
                {#if isExpanded}
                  <ChevronUp class="h-4 w-4 shrink-0 text-[var(--text-muted)]" />
                {:else}
                  <ChevronDown class="h-4 w-4 shrink-0 text-[var(--text-muted)]" />
                {/if}
              </button>

              <button
                type="button"
                onclick={() => toggleTrack(nuc.id, nuc.tracked)}
                aria-label={nuc.tracked ? `Hide ${nuc.displayName} lines` : `Show ${nuc.displayName} lines`}
                class="flex min-h-[36px] min-w-[36px] shrink-0 items-center justify-center rounded-lg border transition-colors {nuc.tracked
                  ? 'border-[var(--accent)] bg-[var(--accent)]/20 text-[var(--accent)]'
                  : 'border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text-muted)]'}"
              >
                {#if nuc.tracked}
                  <Eye class="h-4 w-4" />
                {:else}
                  <EyeOff class="h-4 w-4" />
                {/if}
              </button>
            </div>

            {#if isExpanded && nuclidesStore.selectedDetail}
              {@const det = nuclidesStore.selectedDetail}
              <div class="space-y-2 border-t border-[var(--border)]/70 p-2.5 text-[11px]">
                {#if detailLoading}
                  <p class="text-[var(--text-muted)]">Loading emissions…</p>
                {:else}
                  {#if det.daughters.length > 0}
                    <div class="flex flex-wrap items-center gap-1 text-[10px] text-[var(--text-muted)]">
                      <span class="font-semibold text-[var(--text)]">Daughters:</span>
                      {#each det.daughters as d (`${d.nuclide}:${d.decayMode}`)}
                        <span class="rounded bg-[var(--surface-raised)] px-1.5 py-0.5">
                          {d.nuclide} ({d.decayMode})
                        </span>
                      {/each}
                    </div>
                  {/if}

                  <div class="max-h-40 space-y-1 overflow-y-auto">
                    {#each det.emissions.slice(0, 20) as em, idx (`${det.id}:${idx}`)}
                      {#if em.energyKev != null}
                        <div
                          class="flex items-center justify-between rounded-lg bg-[var(--surface)] px-2 py-1"
                        >
                          <div class="num-mono">
                            <span class="font-semibold text-[var(--text)]">
                              {em.energyKev.toFixed(1)} keV
                            </span>
                            {#if em.intensityPercent != null}
                              <span class="ml-1.5 text-[var(--text-muted)]">
                                {em.intensityPercent.toFixed(2)}%
                              </span>
                            {/if}
                          </div>
                          <div class="flex items-center gap-1">
                            <button
                              type="button"
                              onclick={() =>
                                onZoomToRange(
                                  Math.max(0, em.energyKev! - 60),
                                  em.energyKev! + 60,
                                )}
                              class="rounded px-1.5 py-0.5 text-[10px] font-semibold text-[var(--text-muted)] hover:bg-[var(--surface-raised)] hover:text-[var(--text)]"
                            >
                              Zoom
                            </button>
                            <button
                              type="button"
                              onclick={() => onSnapPeakRoi(em.energyKev!)}
                              class="rounded bg-[var(--accent)]/15 px-1.5 py-0.5 text-[10px] font-semibold text-[var(--accent)]"
                            >
                              Snap
                            </button>
                          </div>
                        </div>
                      {/if}
                    {/each}
                  </div>
                {/if}
              </div>
            {/if}
          </div>
        {/each}
      </div>
    {/if}
  {:else}
    <!-- Multi-scale Peak Search Controls -->
    <div class="space-y-3 rounded-xl border border-[var(--border)] bg-[var(--bg)] p-3">
      <NumericStepper
        label="Sensitivity Threshold"
        unit="σ"
        bind:value={sensitivitySigma}
        min={1.0}
        max={15.0}
        step={0.5}
        precision={1}
      />

      <div class="space-y-2">
        <label class="flex min-h-[36px] items-center justify-between gap-2 text-xs text-[var(--text)]">
          <span>Manual Filter Window (disable for Multi-Scale)</span>
          <input
            type="checkbox"
            bind:checked={useManualWindow}
            class="h-4 w-4 accent-[var(--accent)]"
          />
        </label>

        {#if useManualWindow}
          <NumericStepper
            label="Window Length"
            unit="ch"
            bind:value={manualWindowLength}
            min={3}
            max={101}
            step={2}
            precision={0}
          />
        {/if}
      </div>

      <div class="grid grid-cols-1 gap-1.5 text-xs">
        <label class="flex min-h-[34px] items-center justify-between text-[var(--text)]">
          <span>Split Overlapping Blends</span>
          <input type="checkbox" bind:checked={splitBlends} class="h-4 w-4 accent-[var(--accent)]" />
        </label>
        <label class="flex min-h-[34px] items-center justify-between text-[var(--text)]">
          <span>Auto-Create ROIs for Detected Peaks</span>
          <input type="checkbox" bind:checked={addRois} class="h-4 w-4 accent-[var(--accent)]" />
        </label>
        {#if addRois}
          <label class="flex min-h-[34px] items-center justify-between text-[var(--text-muted)]">
            <span>Clear Existing ROIs First</span>
            <input
              type="checkbox"
              bind:checked={clearExistingRois}
              class="h-4 w-4 accent-[var(--accent)]"
            />
          </label>
        {/if}
      </div>

      <div class="grid grid-cols-1 gap-2 sm:grid-cols-2">
        <button
          type="button"
          disabled={roisStore.searchingPeaks || !spectraStore.activeSpectrum}
          onclick={runPeakSearch}
          class="flex min-h-[44px] items-center justify-center gap-2 rounded-xl bg-[var(--accent)] px-3 text-xs font-bold text-[var(--bg)] disabled:opacity-40"
        >
          <Activity class="h-4 w-4" />
          <span>{roisStore.searchingPeaks ? 'Searching…' : 'Run Peak Search'}</span>
        </button>

        <button
          type="button"
          disabled={!roisStore.peakSearchDiagnostics}
          onclick={onOpenDerivatives}
          class="flex min-h-[44px] items-center justify-center gap-2 rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] px-3 text-xs font-semibold text-[var(--text)] disabled:opacity-40"
        >
          <LineChart class="h-4 w-4 text-[var(--warning)]" />
          <span>Inspect Derivatives</span>
        </button>
      </div>
    </div>

    <!-- Peak Search Results -->
    {#if roisStore.peakSearchDiagnostics}
      {@const diag = roisStore.peakSearchDiagnostics}
      <div class="space-y-2">
        <div class="flex items-center justify-between text-xs">
          <span class="font-semibold text-[var(--text)]">
            Detected Peaks ({diag.peaks.length})
          </span>
          <span class="text-[10px] text-[var(--text-muted)]">
            {diag.isMultiscale ? 'Multi-Scale' : 'Single-Scale'}
          </span>
        </div>

        {#if diag.peaks.length === 0}
          <p class="rounded-xl border border-dashed border-[var(--border)] p-4 text-center text-xs text-[var(--text-muted)]">
            No peaks found above {sensitivitySigma.toFixed(1)}σ. Try lowering sensitivity.
          </p>
        {:else}
          <div class="space-y-1.5">
            {#each diag.peaks as pk, idx (`${pk.centerChannel}:${idx}`)}
              <div
                class="flex items-center justify-between gap-2 rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 py-2"
              >
                <button
                  type="button"
                  onclick={() => onZoomToRange(pk.xLow, pk.xHigh)}
                  class="min-w-0 flex-1 text-left"
                >
                  <div class="num-mono text-xs font-semibold text-[var(--text)]">
                    {pk.xCenter.toFixed(1)} keV
                    <span class="ml-1.5 text-[10px] font-normal text-[var(--text-muted)]">
                      (ch {pk.centerChannel})
                    </span>
                  </div>
                  <div class="num-mono text-[10px] text-[var(--text-muted)]">
                    [{pk.xLow.toFixed(1)} – {pk.xHigh.toFixed(1)}]
                  </div>
                </button>
                <button
                  type="button"
                  onclick={() => onSnapPeakRoi(pk.xCenter)}
                  class="min-h-[34px] shrink-0 rounded-lg bg-[var(--accent)]/15 px-2.5 text-[11px] font-semibold text-[var(--accent)]"
                >
                  Snap ROI
                </button>
              </div>
            {/each}
          </div>
        {/if}
      </div>
    {/if}
  {/if}
</div>
