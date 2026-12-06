<script lang="ts">
  import {
    BookOpen,
    LogOut,
    MoreVertical,
    Play,
    Radio,
    ScrollText,
    Settings,
    ShieldAlert,
    SlidersHorizontal,
    Sparkles,
    Square,
  } from '@lucide/svelte';
  import { appStore, devicesStore, mapStore, type MobileTab } from '$lib/stores';

  const TAB_TITLES: Record<MobileTab, string> = {
    spectrum: 'Spectrum',
    spectrogram: 'Spectrogram',
    measure: 'Measure',
    map: 'Map',
    library: 'Library',
  };

  let menuOpen = $state(false);
  let busyAcq = $state(false);
  let menuContainer = $state<HTMLDivElement | null>(null);

  const activeTitle = $derived(TAB_TITLES[appStore.activeTab] ?? 'LuRaCs');

  const liveCps = $derived.by(() => {
    const det = devicesStore.activeDetector;
    if (!det?.realTime) return null;
    return det.realTime.cps;
  });

  const formattedCps = $derived.by(() => {
    if (liveCps === null) return null;
    if (liveCps >= 10000) return `${(liveCps / 1000).toFixed(1)}k`;
    if (liveCps >= 100) return Math.round(liveCps).toString();
    return liveCps.toFixed(1);
  });

  const hasValidGps = $derived(
    Boolean(mapStore.gpsConnected && mapStore.latestFix?.valid),
  );

  async function toggleAcquisition(): Promise<void> {
    if (busyAcq) return;
    if (devicesStore.connectedCount === 0) {
      appStore.openSheet('connections');
      return;
    }
    busyAcq = true;
    try {
      if (devicesStore.acquiring) {
        await devicesStore.stopAll();
      } else {
        await devicesStore.startAll();
      }
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to toggle acquisition',
        'error',
        'Acquisition',
      );
    } finally {
      busyAcq = false;
    }
  }

  function openMenuSheet(
    sheet: 'calibration' | 'peakFeatures' | 'logs' | 'settings' | 'docs',
  ): void {
    menuOpen = false;
    appStore.openSheet(sheet);
  }

  function toggleSiMode(): void {
    menuOpen = false;
    const next = !appStore.siMode;
    appStore.setSiMode(next);
    appStore.pushToast(
      next
        ? 'Survey (Si-Mode) enabled: focused on Measure & Map'
        : 'Exited Survey Mode: all spectroscopy tools restored',
      'info',
      'Mode',
    );
  }

  function handleWindowPointerDown(event: PointerEvent): void {
    if (!menuOpen || !menuContainer) return;
    if (!menuContainer.contains(event.target as Node)) {
      menuOpen = false;
    }
  }

  function handleWindowKeyDown(event: KeyboardEvent): void {
    if (menuOpen && event.key === 'Escape') {
      menuOpen = false;
    }
  }
</script>

<svelte:window onpointerdown={handleWindowPointerDown} onkeydown={handleWindowKeyDown} />

<header
  class="safe-top sticky top-0 z-30 shrink-0 border-b border-[var(--border)] bg-[var(--surface)]/95 backdrop-blur-md"
>
  <div class="safe-x flex min-h-[52px] items-center justify-between gap-2 py-1">
    <!-- Left: Active tab title or Survey Mode badge -->
    <div class="flex min-w-0 items-center gap-2">
      {#if appStore.siMode}
        <span
          class="inline-flex shrink items-center gap-1 rounded-full border border-[var(--warning)]/40 bg-[var(--warning)]/15 px-2 py-1 text-[11px] font-semibold tracking-wide text-[var(--warning)] sm:gap-1.5 sm:px-2.5 sm:text-xs"
        >
          <ShieldAlert class="h-3.5 w-3.5 shrink-0" />
          <span class="hidden sm:inline">Survey Mode</span>
          <span class="sm:hidden">Survey</span>
        </span>
        <span class="hidden truncate text-sm font-semibold text-[var(--text)] sm:inline">
          {activeTitle}
        </span>
      {:else}
        <h1 class="truncate text-base font-semibold tracking-tight text-[var(--text)]">
          {activeTitle}
        </h1>
      {/if}
    </div>

    <!-- Right: Detector · GPS status pill, Start/Stop button, Overflow menu -->
    <div class="flex shrink-0 items-center gap-1.5">
      <!-- Persistent Detector · GPS status pill -->
      <button
        type="button"
        onclick={() => appStore.openSheet('connections')}
        class="inline-flex min-h-[40px] items-center gap-2 rounded-full border border-[var(--border)] bg-[var(--surface-raised)] px-3 text-xs font-medium text-[var(--text)] transition-colors hover:border-[var(--accent)]/60 active:scale-[0.98]"
        aria-label="Open connections and detectors"
        title="Detector & GPS connections"
      >
        <Radio
          class="h-3.5 w-3.5 shrink-0 {devicesStore.connectedCount > 0
            ? 'text-[var(--success)]'
            : 'text-[var(--text-muted)]'}"
        />
        {#if devicesStore.connectedCount > 0}
          <span class="num-mono font-semibold text-[var(--text)]">
            {devicesStore.connectedCount}
          </span>
          <span class="text-[var(--border)]">·</span>
          <span class="num-mono text-[var(--accent)]">
            {formattedCps !== null ? `${formattedCps} cps` : 'Ready'}
          </span>
        {:else}
          <span class="text-[var(--text-muted)]">Connect</span>
        {/if}
        <span class="text-[var(--border)]">·</span>
        <span
          class="inline-flex items-center gap-1 text-[11px] {hasValidGps
            ? 'text-[var(--success)]'
            : mapStore.gpsConnected
              ? 'text-[var(--warning)]'
              : 'text-[var(--text-muted)]'}"
        >
          <span
            class="h-2 w-2 rounded-full {hasValidGps
              ? 'bg-[var(--success)]'
              : mapStore.gpsConnected
                ? 'bg-[var(--warning)] animate-pulse'
                : 'bg-[var(--text-muted)]/50'}"
          ></span>
          <span class="hidden sm:inline">GPS</span>
        </span>
      </button>

      <!-- Quick Start/Stop Acquisition button -->
      <button
        type="button"
        onclick={toggleAcquisition}
        disabled={busyAcq}
        class="relative inline-flex min-h-[40px] min-w-[40px] items-center justify-center gap-1.5 rounded-full border px-3 text-xs font-semibold transition-all active:scale-[0.97] disabled:opacity-60 {devicesStore.acquiring
          ? 'border-emerald-400/50 bg-emerald-500/20 text-emerald-300 shadow-[0_0_12px_rgba(52,211,153,0.28)]'
          : 'border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] hover:border-[var(--accent)]/60'}"
        aria-label={devicesStore.acquiring ? 'Stop acquisition' : 'Start acquisition'}
        title={devicesStore.acquiring ? 'Stop acquisition' : 'Start acquisition'}
      >
        {#if devicesStore.acquiring}
          <span class="relative flex h-2 w-2">
            <span
              class="absolute inline-flex h-full w-full animate-ping rounded-full bg-emerald-400 opacity-75"
            ></span>
            <span class="relative inline-flex h-2 w-2 rounded-full bg-emerald-400"></span>
          </span>
          <Square class="h-3.5 w-3.5 fill-current" />
          <span class="hidden sm:inline">Stop</span>
        {:else}
          <Play class="h-3.5 w-3.5 fill-current" />
          <span class="hidden sm:inline">Start</span>
        {/if}
      </button>

      <!-- Overflow menu -->
      <div class="relative" bind:this={menuContainer}>
        <button
          type="button"
          onclick={() => (menuOpen = !menuOpen)}
          class="inline-flex min-h-[40px] min-w-[40px] items-center justify-center rounded-full border border-transparent text-[var(--text-muted)] transition-colors hover:border-[var(--border)] hover:bg-[var(--surface-raised)] hover:text-[var(--text)]"
          aria-haspopup="menu"
          aria-expanded={menuOpen}
          aria-label="More options"
        >
          <MoreVertical class="h-5 w-5" />
        </button>

        {#if menuOpen}
          <div
            role="menu"
            class="absolute right-0 mt-1.5 w-56 origin-top-right rounded-xl border border-[var(--border)] bg-[var(--surface)] p-1.5 shadow-2xl"
          >
            {#if appStore.siMode}
              <button
                type="button"
                role="menuitem"
                onclick={toggleSiMode}
                class="mb-1 flex min-h-[44px] w-full items-center gap-3 rounded-lg bg-[var(--warning)]/15 px-3 text-left text-sm font-semibold text-[var(--warning)] transition-colors hover:bg-[var(--warning)]/25"
              >
                <LogOut class="h-4 w-4 shrink-0" />
                <span>Exit Si-Mode</span>
              </button>
              <div class="my-1 border-t border-[var(--border)]"></div>
            {:else}
              <button
                type="button"
                role="menuitem"
                onclick={() => openMenuSheet('calibration')}
                class="flex min-h-[44px] w-full items-center gap-3 rounded-lg px-3 text-left text-sm text-[var(--text)] transition-colors hover:bg-[var(--surface-raised)]"
              >
                <SlidersHorizontal class="h-4 w-4 shrink-0 text-[var(--accent)]" />
                <span>Energy Calibration</span>
              </button>
              <button
                type="button"
                role="menuitem"
                onclick={() => openMenuSheet('peakFeatures')}
                class="flex min-h-[44px] w-full items-center gap-3 rounded-lg px-3 text-left text-sm text-[var(--text)] transition-colors hover:bg-[var(--surface-raised)]"
              >
                <Sparkles class="h-4 w-4 shrink-0 text-[var(--accent)]" />
                <span>Peak Features</span>
              </button>
              <button
                type="button"
                role="menuitem"
                onclick={toggleSiMode}
                class="flex min-h-[44px] w-full items-center gap-3 rounded-lg px-3 text-left text-sm text-[var(--text)] transition-colors hover:bg-[var(--surface-raised)]"
              >
                <ShieldAlert class="h-4 w-4 shrink-0 text-[var(--warning)]" />
                <span>Enter Si-Mode</span>
              </button>
              <div class="my-1 border-t border-[var(--border)]"></div>
            {/if}

            <button
              type="button"
              role="menuitem"
              onclick={() => openMenuSheet('logs')}
              class="flex min-h-[44px] w-full items-center gap-3 rounded-lg px-3 text-left text-sm text-[var(--text)] transition-colors hover:bg-[var(--surface-raised)]"
            >
              <ScrollText class="h-4 w-4 shrink-0 text-[var(--text-muted)]" />
              <span>System Log</span>
            </button>
            <button
              type="button"
              role="menuitem"
              onclick={() => openMenuSheet('settings')}
              class="flex min-h-[44px] w-full items-center gap-3 rounded-lg px-3 text-left text-sm text-[var(--text)] transition-colors hover:bg-[var(--surface-raised)]"
            >
              <Settings class="h-4 w-4 shrink-0 text-[var(--text-muted)]" />
              <span>Settings</span>
            </button>
            <button
              type="button"
              role="menuitem"
              onclick={() => openMenuSheet('docs')}
              class="flex min-h-[44px] w-full items-center gap-3 rounded-lg px-3 text-left text-sm text-[var(--text)] transition-colors hover:bg-[var(--surface-raised)]"
            >
              <BookOpen class="h-4 w-4 shrink-0 text-[var(--text-muted)]" />
              <span>Documentation</span>
            </button>
          </div>
        {/if}
      </div>
    </div>
  </div>
</header>
