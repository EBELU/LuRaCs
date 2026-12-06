<script lang="ts">
  import { initMobileApp, appStore } from '$lib/stores';
  import { AppHeader, BottomNav, ConfirmSheet } from '$lib/ui';
  import ConnectionsSheet from '$lib/routes/ConnectionsSheet.svelte';
  import CalibrationView from '$lib/routes/CalibrationView.svelte';
  import { SpectrumScreen, PeakFeaturesSheet } from '$lib/screens/spectrum';
  import { MeasureScreen } from '$lib/screens/measure';
  import { DataLibraryScreen } from '$lib/screens/library';
  import PlaceholderTabShell from '$lib/screens/PlaceholderTabShell.svelte';
  import RoutePlaceholderSheet from '$lib/screens/RoutePlaceholderSheet.svelte';

  let bootError = $state<string | null>(null);

  $effect(() => {
    let cancelled = false;
    let teardown: (() => void) | null = null;

    initMobileApp()
      .then((unsub) => {
        if (cancelled) {
          unsub();
        } else {
          teardown = unsub;
        }
      })
      .catch((err) => {
        if (!cancelled) {
          bootError = err instanceof Error ? err.message : 'Failed to initialize LuRaCs Mobile';
        }
      });

    return () => {
      cancelled = true;
      teardown?.();
    };
  });
</script>

<div class="flex h-dvh w-full flex-col overflow-hidden bg-[var(--bg)] text-[var(--text)]">
  <AppHeader />

  <div class="flex min-h-0 flex-1 overflow-hidden">
    <!-- Tablet / Landscape left rail (>= 768px) -->
    <BottomNav variant="rail" />

    <!-- Active screen content -->
    <main class="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
      {#if bootError}
        <div class="flex flex-1 items-center justify-center p-6">
          <div
            class="max-w-sm rounded-2xl border border-[var(--error)]/50 bg-[var(--surface)] p-5 text-center"
          >
            <p class="text-sm font-semibold text-[var(--error)]">Initialization Error</p>
            <p class="mt-1 text-xs text-[var(--text-muted)]">{bootError}</p>
          </div>
        </div>
      {:else if !appStore.initialized}
        <div class="flex flex-1 items-center justify-center p-6">
          <div class="flex flex-col items-center gap-2 text-center">
            <div
              class="h-7 w-7 animate-spin rounded-full border-2 border-[var(--border)] border-t-[var(--accent)]"
            ></div>
            <p class="text-xs font-medium text-[var(--text-muted)]">Loading LuRaCs Mobile…</p>
          </div>
        </div>
      {:else if appStore.activeTab === 'spectrum'}
        <SpectrumScreen />
      {:else if appStore.activeTab === 'measure'}
        <MeasureScreen />
      {:else if appStore.activeTab === 'library'}
        <DataLibraryScreen />
      {:else}
        <PlaceholderTabShell />
      {/if}
    </main>
  </div>

  <!-- Phone bottom tab bar (< 768px) -->
  <BottomNav variant="bottom" />

  <!-- Global drawers, modals, USB banner & toast stack -->
  <ConnectionsSheet />
  {#if appStore.activeSheet === 'calibration'}
    <div
      class="fixed inset-0 z-50 flex flex-col bg-[var(--bg)] text-[var(--text)]"
      role="dialog"
      aria-modal="true"
      aria-label="Energy Calibration"
    >
      <CalibrationView onClose={() => appStore.closeSheet()} />
    </div>
  {/if}
  {#if appStore.activeTab !== 'spectrum' && appStore.activeSheet === 'peakFeatures'}
    <PeakFeaturesSheet />
  {/if}
  <RoutePlaceholderSheet />
  <ConfirmSheet />
</div>
