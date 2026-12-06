<script lang="ts">
  import {
    BookOpen,
    Palette,
    ScrollText,
    Settings,
    SlidersHorizontal,
    Sparkles,
    X,
  } from '@lucide/svelte';
  import { appStore } from '$lib/stores';

  type PlaceholderRoute = 'calibration' | 'peakFeatures' | 'settings' | 'logs' | 'docs';

  const ROUTE_META: Record<
    PlaceholderRoute,
    { title: string; subtitle: string; phase: string }
  > = {
    calibration: {
      title: 'Energy Calibration',
      subtitle: 'Polynomial channel-to-keV calibration editor',
      phase: 'Scheduled for Phase 4',
    },
    peakFeatures: {
      title: 'Peak Features',
      subtitle: 'Compton edge, backscatter, single & double escape calculators',
      phase: 'Scheduled for Phase 3',
    },
    settings: {
      title: 'Settings & Themes',
      subtitle: 'Appearance, plotting, GPS, and workspace preferences',
      phase: 'Full settings editor scheduled for Phase 6',
    },
    logs: {
      title: 'System Log',
      subtitle: 'Real-time Rust core and bridge diagnostics',
      phase: 'Scheduled for Phase 6',
    },
    docs: {
      title: 'Documentation',
      subtitle: 'Offline LuRaCs spectroscopy handbook and reference',
      phase: 'Scheduled for Phase 6',
    },
  };

  const activeRoute = $derived<PlaceholderRoute | null>(
    appStore.activeSheet && appStore.activeSheet !== 'connections'
      ? appStore.activeSheet
      : null,
  );

  const meta = $derived(activeRoute ? ROUTE_META[activeRoute] : null);

  async function pickTheme(name: string): Promise<void> {
    try {
      await appStore.selectTheme(name);
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to switch theme',
        'error',
        'Theme',
      );
    }
  }

  function handleKeyDown(event: KeyboardEvent): void {
    if (activeRoute && event.key === 'Escape' && !appStore.confirmModal) {
      appStore.closeSheet();
    }
  }
</script>

<svelte:window onkeydown={handleKeyDown} />

{#if activeRoute && meta}
  <div
    role="dialog"
    aria-modal="true"
    aria-labelledby="route-placeholder-title"
    class="fixed inset-0 z-40 flex justify-end bg-black/60 backdrop-blur-xs"
  >
    <button
      type="button"
      aria-label="Close modal"
      onclick={() => appStore.closeSheet()}
      class="fixed inset-0 cursor-default"
    ></button>

    <div
      class="relative z-10 flex h-full w-full max-w-lg flex-col bg-[var(--bg)] shadow-2xl md:border-l md:border-[var(--border)]"
    >
      <div
        class="safe-top flex shrink-0 items-center justify-between gap-3 border-b border-[var(--border)] bg-[var(--surface)] px-4 py-2.5"
      >
        <div class="flex items-center gap-2.5">
          <div
            class="flex h-9 w-9 items-center justify-center rounded-xl bg-[var(--accent)]/15 text-[var(--accent)]"
          >
            {#if activeRoute === 'calibration'}
              <SlidersHorizontal class="h-5 w-5" />
            {:else if activeRoute === 'peakFeatures'}
              <Sparkles class="h-5 w-5" />
            {:else if activeRoute === 'settings'}
              <Settings class="h-5 w-5" />
            {:else if activeRoute === 'logs'}
              <ScrollText class="h-5 w-5" />
            {:else}
              <BookOpen class="h-5 w-5" />
            {/if}
          </div>
          <div>
            <h2 id="route-placeholder-title" class="text-base font-semibold text-[var(--text)]">
              {meta.title}
            </h2>
            <p class="text-xs text-[var(--text-muted)]">{meta.subtitle}</p>
          </div>
        </div>

        <button
          type="button"
          onclick={() => appStore.closeSheet()}
          aria-label="Close"
          class="flex min-h-[44px] min-w-[44px] items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)]"
        >
          <X class="h-5 w-5" />
        </button>
      </div>

      <div class="scroll-smooth-touch safe-bottom min-h-0 flex-1 space-y-4 overflow-y-auto p-4">
        {#if activeRoute === 'settings' && appStore.themes.length > 0}
          <section class="space-y-2.5 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-4">
            <div class="flex items-center gap-2">
              <Palette class="h-4 w-4 text-[var(--accent)]" />
              <h3 class="text-sm font-semibold text-[var(--text)]">Theme</h3>
            </div>
            <div class="grid grid-cols-1 gap-2 sm:grid-cols-2">
              {#each appStore.themes as theme (theme.name)}
                {@const isCurrent = appStore.theme?.name === theme.name || theme.active}
                <button
                  type="button"
                  onclick={() => pickTheme(theme.name)}
                  class="flex min-h-[44px] items-center justify-between rounded-xl border px-3 text-left text-xs font-semibold transition-colors {isCurrent
                    ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
                    : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text)] hover:border-[var(--accent)]/50'}"
                >
                  <span class="truncate">{theme.displayName}</span>
                  <span class="text-[10px] uppercase opacity-75">{theme.variant}</span>
                </button>
              {/each}
            </div>
          </section>
        {/if}

        <div
          class="rounded-2xl border border-dashed border-[var(--border)] bg-[var(--surface)]/60 p-6 text-center"
        >
          <p class="text-sm font-semibold text-[var(--text)]">{meta.title}</p>
          <p class="mt-1 text-xs text-[var(--text-muted)]">{meta.phase}</p>
          <p class="num-mono mt-3 text-[11px] text-[var(--text-muted)]">
            LuRaCs Mobile v{appStore.version} · {appStore.platform}
          </p>
        </div>
      </div>
    </div>
  </div>
{/if}
