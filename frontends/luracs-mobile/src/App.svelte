<script lang="ts">
  import { isTauriRuntime } from '$lib/bridge';
  import { initMobileApp, appStore } from '$lib/stores';
  import { AppHeader, BottomNav, ConfirmSheet } from '$lib/ui';
  import ConnectionsSheet from '$lib/routes/ConnectionsSheet.svelte';
  import CalibrationView from '$lib/routes/CalibrationView.svelte';
  import SettingsView from '$lib/routes/SettingsView.svelte';
  import SystemLogView from '$lib/routes/SystemLogView.svelte';
  import DocsView from '$lib/routes/DocsView.svelte';
  import { SpectrumScreen, PeakFeaturesSheet } from '$lib/screens/spectrum';
  import { SpectrogramScreen } from '$lib/screens/spectrogram';
  import { MeasureScreen } from '$lib/screens/measure';
  import { MapScreen } from '$lib/screens/map';
  import { DataLibraryScreen } from '$lib/screens/library';

  let bootError = $state<string | null>(null);
  let bootAttempt = $state(0);

  $effect(() => {
    void bootAttempt;
    let cancelled = false;
    let teardown: (() => void) | null = null;
    bootError = null;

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
          const msg =
            typeof err === 'string' && err.trim().length > 0
              ? err
              : err instanceof Error && err.message
                ? err.message
                : 'Failed to initialize LuRaCs Mobile';
          bootError = msg;
        }
      });

    let backUnlisten: (() => void) | null = null;
    if (isTauriRuntime()) {
      import('@tauri-apps/api/app')
        .then(async (mod) => {
          if (typeof mod.onBackButtonPress === 'function') {
            const listener = await mod.onBackButtonPress(() => {
              appStore.handleBackNavigation();
            });
            if (cancelled) {
              await listener.unregister();
            } else {
              backUnlisten = () => {
                void listener.unregister();
              };
            }
          }
        })
        .catch(() => {});
    }

    const handleFocusIn = (e: FocusEvent) => {
      const target = e.target as HTMLElement | null;
      if (target && /^(INPUT|TEXTAREA|SELECT)$/.test(target.tagName)) {
        setTimeout(() => {
          target.scrollIntoView({ block: 'nearest', behavior: 'auto' });
        }, 160);
      }
    };
    window.addEventListener('focusin', handleFocusIn);

    return () => {
      cancelled = true;
      window.removeEventListener('focusin', handleFocusIn);
      backUnlisten?.();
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
            <button
              type="button"
              class="mt-3 rounded-lg bg-[var(--accent)] px-3 py-1.5 text-xs font-medium text-[var(--bg)]"
              onclick={() => {
                bootAttempt += 1;
              }}
            >
              Retry
            </button>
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
      {:else if appStore.activeTab === 'spectrogram'}
        <SpectrogramScreen />
      {:else if appStore.activeTab === 'measure'}
        <MeasureScreen />
      {:else if appStore.activeTab === 'map'}
        <MapScreen />
      {:else}
        <DataLibraryScreen />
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
  {:else if appStore.activeSheet === 'settings'}
    <div
      class="fixed inset-0 z-50 flex flex-col bg-[var(--bg)] text-[var(--text)]"
      role="dialog"
      aria-modal="true"
      aria-label="Settings"
    >
      <SettingsView onClose={() => appStore.closeSheet()} />
    </div>
  {:else if appStore.activeSheet === 'logs'}
    <div
      class="fixed inset-0 z-50 flex flex-col bg-[var(--bg)] text-[var(--text)]"
      role="dialog"
      aria-modal="true"
      aria-label="System Log"
    >
      <SystemLogView onClose={() => appStore.closeSheet()} />
    </div>
  {:else if appStore.activeSheet === 'docs'}
    <div
      class="fixed inset-0 z-50 flex flex-col bg-[var(--bg)] text-[var(--text)]"
      role="dialog"
      aria-modal="true"
      aria-label="Documentation"
    >
      <DocsView onClose={() => appStore.closeSheet()} />
    </div>
  {/if}
  {#if appStore.activeTab !== 'spectrum' && appStore.activeSheet === 'peakFeatures'}
    <PeakFeaturesSheet />
  {/if}
  <ConfirmSheet />
</div>
