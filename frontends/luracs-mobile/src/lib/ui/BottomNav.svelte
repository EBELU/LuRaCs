<script lang="ts">
  import { Activity, FolderOpen, Gauge, Layers, MapPin } from '@lucide/svelte';
  import type { Component } from 'svelte';
  import { appStore, type MobileTab } from '$lib/stores';

  interface TabMeta {
    id: MobileTab;
    label: string;
    icon: Component<{ class?: string }>;
  }

  const TAB_META: Record<MobileTab, TabMeta> = {
    spectrum: { id: 'spectrum', label: 'Spectrum', icon: Activity },
    spectrogram: { id: 'spectrogram', label: 'Spectrogram', icon: Layers },
    measure: { id: 'measure', label: 'Measure', icon: Gauge },
    map: { id: 'map', label: 'Map', icon: MapPin },
    library: { id: 'library', label: 'Library', icon: FolderOpen },
  };

  interface Props {
    variant: 'bottom' | 'rail';
  }

  let { variant }: Props = $props();

  const items = $derived(appStore.visibleTabs.map((tab) => TAB_META[tab]));
</script>

{#if variant === 'rail'}
  <!-- Tablet / Landscape (>= 768px): compact vertical left navigation rail -->
  <nav
    aria-label="Primary navigation"
    class="safe-left hidden w-[72px] shrink-0 flex-col items-center gap-1 border-r border-[var(--border)] bg-[var(--surface)] py-2 md:flex"
  >
    {#each items as item (item.id)}
      {@const active = appStore.activeTab === item.id}
      {@const Icon = item.icon}
      <button
        type="button"
        onclick={() => appStore.setTab(item.id)}
        aria-current={active ? 'page' : undefined}
        class="group relative flex min-h-[56px] w-[60px] flex-col items-center justify-center gap-1 rounded-xl px-1 text-[11px] font-medium transition-colors {active
          ? 'bg-[var(--accent)]/15 text-[var(--accent)]'
          : 'text-[var(--text-muted)] hover:bg-[var(--surface-raised)] hover:text-[var(--text)]'}"
      >
        {#if active}
          <span
            class="absolute left-0 top-1/2 h-6 w-1 -translate-y-1/2 rounded-r-full bg-[var(--accent)]"
          ></span>
        {/if}
        <Icon class="h-5 w-5 shrink-0" />
        <span class="max-w-full truncate leading-none">{item.label}</span>
      </button>
    {/each}
  </nav>
{:else}
  <!-- Phone (< 768px): fixed bottom tab bar -->
  <nav
    aria-label="Primary navigation"
    class="safe-bottom z-30 shrink-0 border-t border-[var(--border)] bg-[var(--surface)]/95 backdrop-blur-md md:hidden"
  >
    <div
      class="grid min-h-[56px] items-stretch"
      style="grid-template-columns: repeat({items.length}, minmax(0, 1fr));"
    >
      {#each items as item (item.id)}
        {@const active = appStore.activeTab === item.id}
        {@const Icon = item.icon}
        <button
          type="button"
          onclick={() => appStore.setTab(item.id)}
          aria-current={active ? 'page' : undefined}
          class="relative flex min-h-[56px] flex-col items-center justify-center gap-1 px-1 text-[11px] font-medium transition-colors {active
            ? 'text-[var(--accent)]'
            : 'text-[var(--text-muted)] active:text-[var(--text)]'}"
        >
          {#if active}
            <span
              class="absolute top-0 left-1/2 h-0.5 w-8 -translate-x-1/2 rounded-b-full bg-[var(--accent)]"
            ></span>
          {/if}
          <Icon class="h-5 w-5 shrink-0" />
          <span class="max-w-full truncate leading-none">{item.label}</span>
        </button>
      {/each}
    </div>
  </nav>
{/if}
