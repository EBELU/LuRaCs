<script lang="ts">
  import {
    Activity,
    FolderOpen,
    Gauge,
    Layers,
    MapPin,
    Radio,
    RefreshCw,
  } from '@lucide/svelte';
  import {
    appStore,
    devicesStore,
    libraryStore,
    mapStore,
    measureStore,
    nuclidesStore,
    roisStore,
    spectraStore,
    spectrogramStore,
  } from '$lib/stores';
  import { BottomSheet, type SheetSnap } from '$lib/ui';

  let spectrumSheetSnap = $state<SheetSnap>('peek');

  const activeSpec = $derived(spectraStore.activeSpectrum);
  const activeSpecFrame = $derived(spectraStore.activeFrame);
  const activeSg = $derived(spectrogramStore.activeSummary);
  const activeDet = $derived(devicesStore.activeDetector);

  const libraryTotal = $derived(
    libraryStore.inventory.spectra.length +
      libraryStore.inventory.spectrograms.length +
      libraryStore.inventory.rois.length +
      libraryStore.inventory.uniqueInstruments.length +
      libraryStore.inventory.genericInstruments.length,
  );

  function formatDuration(seconds: number): string {
    if (!Number.isFinite(seconds) || seconds <= 0) return '0s';
    const hrs = Math.floor(seconds / 3600);
    const mins = Math.floor((seconds % 3600) / 60);
    const secs = Math.floor(seconds % 60);
    if (hrs > 0) return `${hrs}h ${mins}m ${secs}s`;
    if (mins > 0) return `${mins}m ${secs}s`;
    return `${secs}s`;
  }

  $effect(() => {
    if (appStore.activeTab === 'library' && libraryTotal === 0 && !libraryStore.loading) {
      void libraryStore.refresh().catch(() => {});
    }
  });
</script>

{#if appStore.activeTab === 'spectrum'}
  <div class="flex min-h-0 flex-1 flex-col overflow-hidden md:flex-row">
    <!-- Primary plot placeholder area -->
    <div class="scroll-smooth-touch min-h-0 flex-1 overflow-y-auto p-4">
      <div class="mx-auto max-w-4xl space-y-4">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div class="flex items-center gap-2">
            <Activity class="h-5 w-5 text-[var(--accent)]" />
            <h2 class="text-sm font-semibold text-[var(--text)]">
              {activeSpec ? activeSpec.name : 'No Active Spectrum'}
            </h2>
          </div>
          {#if activeSpec}
            <span
              class="rounded-full border border-[var(--border)] bg-[var(--surface)] px-2.5 py-0.5 text-[11px] font-medium {activeSpec.calibrated
                ? 'text-[var(--success)]'
                : 'text-[var(--warning)]'}"
            >
              {activeSpec.calibrated ? 'Calibrated (keV)' : 'Uncalibrated (ch)'}
            </span>
          {/if}
        </div>

        <!-- Live KPI cards -->
        <div class="grid grid-cols-2 gap-3 sm:grid-cols-4">
          <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
            <p class="text-[11px] font-medium text-[var(--text-muted)]">Total Counts</p>
            <p class="num-mono mt-1 text-xl font-bold text-[var(--text)]">
              {activeSpec ? Math.round(activeSpec.totalCounts).toLocaleString() : '—'}
            </p>
          </div>
          <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
            <p class="text-[11px] font-medium text-[var(--text-muted)]">Channels</p>
            <p class="num-mono mt-1 text-xl font-bold text-[var(--text)]">
              {activeSpec ? activeSpec.channels : '—'}
            </p>
          </div>
          <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
            <p class="text-[11px] font-medium text-[var(--text-muted)]">Live Time</p>
            <p class="num-mono mt-1 text-xl font-bold text-[var(--text)]">
              {activeSpec ? formatDuration(activeSpec.liveTime) : '—'}
            </p>
          </div>
          <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
            <p class="text-[11px] font-medium text-[var(--text-muted)]">Active ROIs</p>
            <p class="num-mono mt-1 text-xl font-bold text-[var(--accent)]">
              {roisStore.rois.length}
            </p>
          </div>
        </div>

        <!-- Spectrum canvas placeholder -->
        <div
          class="flex min-h-[200px] flex-col items-center justify-center rounded-2xl border border-[var(--border)] bg-[var(--plot-bg)] p-6 text-center"
        >
          <p class="text-sm font-semibold text-[var(--text)]">Interactive Spectrum Plot (Phase 3)</p>
          <p class="mt-1 max-w-md text-xs text-[var(--text-muted)]">
            Binary frames received:
            <span class="num-mono font-semibold text-[var(--accent)]">{spectraStore.frameSeq}</span>
            {#if activeSpecFrame}
              · Latest frame: <span class="num-mono">{activeSpecFrame.channels} ch</span>
            {/if}
            · Tracked nuclides:
            <span class="num-mono">{nuclidesStore.tracked.length}</span>
          </p>
        </div>
      </div>
    </div>

    <!-- Reusable 3-snap BottomSheet (phone) / right split panel (tablet) -->
    <BottomSheet
      bind:snap={spectrumSheetSnap}
      title="Spectra & ROIs"
      desktopPosition="right"
      desktopWidth="320px"
    >
      {#snippet headerExtra()}
        <span class="num-mono rounded-md bg-[var(--surface-raised)] px-1.5 py-0.5 text-[11px] text-[var(--text-muted)]">
          {spectraStore.spectra.length} spec · {roisStore.rois.length} ROI
        </span>
      {/snippet}

      <div class="space-y-4">
        <div class="space-y-1.5">
          <p class="text-[11px] font-semibold tracking-wider text-[var(--text-muted)] uppercase">
            Loaded Spectra
          </p>
          {#if spectraStore.spectra.length === 0}
            <p class="text-xs text-[var(--text-muted)]">No spectra loaded yet.</p>
          {:else}
            {#each spectraStore.spectra as spec (spec.name)}
              <button
                type="button"
                onclick={() => spectraStore.setActiveSpectrum(spec.name)}
                class="flex min-h-[44px] w-full items-center justify-between gap-2 rounded-xl border px-3 text-left text-xs transition-colors {activeSpec?.name ===
                spec.name
                  ? 'border-[var(--accent)]/60 bg-[var(--accent)]/10 text-[var(--text)]'
                  : 'border-[var(--border)] bg-[var(--bg)]/60 text-[var(--text-muted)]'}"
              >
                <span class="truncate font-semibold">{spec.name}</span>
                <span class="num-mono shrink-0">
                  {Math.round(spec.totalCounts).toLocaleString()} cts
                </span>
              </button>
            {/each}
          {/if}
        </div>

        <div class="space-y-1.5">
          <p class="text-[11px] font-semibold tracking-wider text-[var(--text-muted)] uppercase">
            ROIs ({roisStore.rois.length})
          </p>
          {#if roisStore.rois.length === 0}
            <p class="text-xs text-[var(--text-muted)]">No ROIs defined.</p>
          {:else}
            {#each roisStore.rois as roi (roi.tag)}
              <div
                class="flex items-center justify-between gap-2 rounded-xl border border-[var(--border)] bg-[var(--bg)]/60 px-3 py-2 text-xs"
              >
                <span class="truncate font-medium text-[var(--text)]">
                  {roi.alias || roi.tag}
                </span>
                <span class="num-mono shrink-0 text-[var(--text-muted)]">
                  {roi.xLow.toFixed(0)}–{roi.xHigh.toFixed(0)} keV
                </span>
              </div>
            {/each}
          {/if}
        </div>
      </div>
    </BottomSheet>
  </div>
{:else if appStore.activeTab === 'spectrogram'}
  <div class="scroll-smooth-touch min-h-0 flex-1 overflow-y-auto p-4">
    <div class="mx-auto max-w-4xl space-y-4">
      <div class="flex items-center justify-between gap-2">
        <div class="flex items-center gap-2">
          <Layers class="h-5 w-5 text-[var(--accent)]" />
          <h2 class="text-sm font-semibold text-[var(--text)]">
            {activeSg ? activeSg.dbName : 'Spectrogram Waterfall'}
          </h2>
        </div>
        <span
          class="rounded-full border border-[var(--border)] bg-[var(--surface)] px-2.5 py-0.5 text-[11px] font-medium text-[var(--text-muted)]"
        >
          {activeSg ? activeSg.status : 'Idle'}
        </span>
      </div>

      <div class="grid grid-cols-2 gap-3 sm:grid-cols-4">
        <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
          <p class="text-[11px] font-medium text-[var(--text-muted)]">Active Loggers</p>
          <p class="num-mono mt-1 text-xl font-bold text-[var(--text)]">
            {spectrogramStore.spectrograms.length}
          </p>
        </div>
        <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
          <p class="text-[11px] font-medium text-[var(--text-muted)]">Rows</p>
          <p class="num-mono mt-1 text-xl font-bold text-[var(--text)]">
            {activeSg ? activeSg.nRows : '—'}
          </p>
        </div>
        <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
          <p class="text-[11px] font-medium text-[var(--text-muted)]">Duration</p>
          <p class="num-mono mt-1 text-xl font-bold text-[var(--text)]">
            {activeSg ? formatDuration(activeSg.duration) : '—'}
          </p>
        </div>
        <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
          <p class="text-[11px] font-medium text-[var(--text-muted)]">Waterfall ROIs</p>
          <p class="num-mono mt-1 text-xl font-bold text-[var(--accent)]">
            {spectrogramStore.rois.length}
          </p>
        </div>
      </div>

      <div
        class="flex min-h-[200px] flex-col items-center justify-center rounded-2xl border border-[var(--border)] bg-[var(--plot-bg)] p-6 text-center"
      >
        <p class="text-sm font-semibold text-[var(--text)]">
          Spectrogram Waterfall &amp; ROI Trends (Phase 4)
        </p>
        <p class="mt-1 max-w-md text-xs text-[var(--text-muted)]">
          {#if activeSg}
            Instrument: {activeSg.instrument} · {activeSg.channels} ch · Save interval
            {activeSg.saveInterval}s
          {:else}
            Connect a detector and start a spectrogram logger to stream waterfall rows.
          {/if}
        </p>
      </div>
    </div>
  </div>
{:else if appStore.activeTab === 'measure'}
  <div class="scroll-smooth-touch min-h-0 flex-1 overflow-y-auto p-4">
    <div class="mx-auto max-w-4xl space-y-4">
      <div class="flex items-center justify-between gap-2">
        <div class="flex items-center gap-2">
          <Gauge class="h-5 w-5 text-[var(--accent)]" />
          <h2 class="text-sm font-semibold text-[var(--text)]">
            {activeDet ? activeDet.name : 'Live Survey Readout'}
          </h2>
        </div>
        {#if !activeDet}
          <button
            type="button"
            onclick={() => appStore.openSheet('connections')}
            class="inline-flex min-h-[40px] items-center gap-1.5 rounded-xl bg-[var(--accent)] px-3 text-xs font-semibold text-slate-950"
          >
            <Radio class="h-3.5 w-3.5" />
            <span>Connect Detector</span>
          </button>
        {/if}
      </div>

      <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
        <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-5">
          <p class="text-xs font-medium tracking-wide text-[var(--text-muted)] uppercase">
            Count Rate
          </p>
          <p class="num-mono mt-2 text-4xl font-bold text-[var(--accent)]">
            {activeDet?.realTime ? activeDet.realTime.cps.toFixed(1) : '0.0'}
            <span class="text-base font-medium text-[var(--text-muted)]">cps</span>
          </p>
        </div>

        <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-5">
          <p class="text-xs font-medium tracking-wide text-[var(--text-muted)] uppercase">
            Dose Rate
          </p>
          <p class="num-mono mt-2 text-4xl font-bold text-[var(--success)]">
            {activeDet?.realTime ? activeDet.realTime.dr.toFixed(3) : '0.000'}
            <span class="text-base font-medium text-[var(--text-muted)]">µSv/h</span>
          </p>
        </div>
      </div>

      <div class="grid grid-cols-2 gap-3 sm:grid-cols-3">
        <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
          <p class="text-[11px] font-medium text-[var(--text-muted)]">Dead Time</p>
          <p class="num-mono mt-1 text-lg font-bold text-[var(--text)]">
            {activeDet?.realTime?.deadTime !== null && activeDet?.realTime?.deadTime !== undefined
              ? `${activeDet.realTime.deadTime.toFixed(1)}%`
              : '—'}
          </p>
        </div>
        <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
          <p class="text-[11px] font-medium text-[var(--text-muted)]">Foreground</p>
          <p class="num-mono mt-1 text-lg font-bold text-[var(--text)] capitalize">
            {measureStore.foreground.runState} ({formatDuration(
              measureStore.foreground.measurementTime,
            )})
          </p>
        </div>
        <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
          <p class="text-[11px] font-medium text-[var(--text-muted)]">Background</p>
          <p class="num-mono mt-1 text-lg font-bold text-[var(--text)] capitalize">
            {measureStore.background.runState} ({formatDuration(
              measureStore.background.measurementTime,
            )})
          </p>
        </div>
      </div>
    </div>
  </div>
{:else if appStore.activeTab === 'map'}
  <div class="scroll-smooth-touch min-h-0 flex-1 overflow-y-auto p-4">
    <div class="mx-auto max-w-4xl space-y-4">
      <div class="flex items-center justify-between gap-2">
        <div class="flex items-center gap-2">
          <MapPin class="h-5 w-5 text-[var(--accent)]" />
          <h2 class="text-sm font-semibold text-[var(--text)]">Survey Map &amp; GPS</h2>
        </div>
        <button
          type="button"
          onclick={() => appStore.openSheet('connections')}
          class="min-h-[40px] rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] px-3 text-xs font-semibold text-[var(--text)]"
        >
          GPS Settings
        </button>
      </div>

      <div class="grid grid-cols-2 gap-3 sm:grid-cols-4">
        <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
          <p class="text-[11px] font-medium text-[var(--text-muted)]">GPS Status</p>
          <p class="mt-1 text-base font-bold text-[var(--text)]">
            {mapStore.latestFix?.valid
              ? 'Valid Fix'
              : mapStore.gpsConnected
                ? 'Searching'
                : 'Off'}
          </p>
        </div>
        <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
          <p class="text-[11px] font-medium text-[var(--text-muted)]">Coordinates</p>
          <p class="num-mono mt-1 text-xs font-semibold text-[var(--text)]">
            {mapStore.latestFix?.latitude !== null &&
            mapStore.latestFix?.latitude !== undefined &&
            mapStore.latestFix?.longitude !== null &&
            mapStore.latestFix?.longitude !== undefined
              ? `${mapStore.latestFix.latitude.toFixed(5)}, ${mapStore.latestFix.longitude.toFixed(5)}`
              : '—'}
          </p>
        </div>
        <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
          <p class="text-[11px] font-medium text-[var(--text-muted)]">Breadcrumbs</p>
          <p class="num-mono mt-1 text-xl font-bold text-[var(--accent)]">
            {mapStore.breadcrumbs.length}
          </p>
        </div>
        <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
          <p class="text-[11px] font-medium text-[var(--text-muted)]">Offline PMTiles</p>
          <p class="num-mono mt-1 text-xl font-bold text-[var(--text)]">
            {mapStore.pmtilesFiles.length}
          </p>
        </div>
      </div>

      <div
        class="flex min-h-[200px] flex-col items-center justify-center rounded-2xl border border-[var(--border)] bg-[var(--plot-bg)] p-6 text-center"
      >
        <p class="text-sm font-semibold text-[var(--text)]">
          MapLibre + PMTiles Offline Survey Map (Phase 5)
        </p>
        <p class="mt-1 max-w-md text-xs text-[var(--text-muted)]">
          Live GPS breadcrumbs, heatmap overlays, and local PMTiles archives will render here.
        </p>
      </div>
    </div>
  </div>
{:else}
  <!-- Library tab -->
  <div class="scroll-smooth-touch min-h-0 flex-1 overflow-y-auto p-4">
    <div class="mx-auto max-w-4xl space-y-4">
      <div class="flex items-center justify-between gap-2">
        <div class="flex items-center gap-2">
          <FolderOpen class="h-5 w-5 text-[var(--accent)]" />
          <h2 class="text-sm font-semibold text-[var(--text)]">Data Library</h2>
        </div>
        <button
          type="button"
          onclick={() => void libraryStore.refresh()}
          disabled={libraryStore.loading}
          class="inline-flex min-h-[40px] items-center gap-1.5 rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] px-3 text-xs font-semibold text-[var(--text)] disabled:opacity-50"
        >
          <RefreshCw class="h-3.5 w-3.5 {libraryStore.loading ? 'animate-spin' : ''}" />
          <span>Refresh</span>
        </button>
      </div>

      <div class="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-5">
        <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
          <p class="text-[11px] font-medium text-[var(--text-muted)]">Spectra</p>
          <p class="num-mono mt-1 text-2xl font-bold text-[var(--accent)]">
            {libraryStore.inventory.spectra.length}
          </p>
        </div>
        <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
          <p class="text-[11px] font-medium text-[var(--text-muted)]">Spectrograms</p>
          <p class="num-mono mt-1 text-2xl font-bold text-[var(--text)]">
            {libraryStore.inventory.spectrograms.length}
          </p>
        </div>
        <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
          <p class="text-[11px] font-medium text-[var(--text-muted)]">ROI Sets</p>
          <p class="num-mono mt-1 text-2xl font-bold text-[var(--text)]">
            {libraryStore.inventory.rois.length}
          </p>
        </div>
        <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
          <p class="text-[11px] font-medium text-[var(--text-muted)]">Unique Instruments</p>
          <p class="num-mono mt-1 text-2xl font-bold text-[var(--text)]">
            {libraryStore.inventory.uniqueInstruments.length}
          </p>
        </div>
        <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
          <p class="text-[11px] font-medium text-[var(--text-muted)]">Generic Instruments</p>
          <p class="num-mono mt-1 text-2xl font-bold text-[var(--text)]">
            {libraryStore.inventory.genericInstruments.length}
          </p>
        </div>
      </div>
    </div>
  </div>
{/if}
