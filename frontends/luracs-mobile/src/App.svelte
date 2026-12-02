<script lang="ts">
  import { onMount } from 'svelte';
  import { getAppInfo, stopSpectrumStream, type AppInfo } from './lib/bridge';
  import MeasureTab from './lib/components/MeasureTab.svelte';
  import WaterfallTab from './lib/components/WaterfallTab.svelte';
  import MapTab from './lib/components/MapTab.svelte';
  import DevicesTab from './lib/components/DevicesTab.svelte';

  type TabId = 'measure' | 'waterfall' | 'map' | 'devices';

  let activeTab = $state<TabId>('measure');
  let appInfo = $state<AppInfo | null>(null);
  let streaming = $state(false);
  let frameCount = $state(0);

  function handleStreamChange(isStreaming: boolean, frames: number) {
    streaming = isStreaming;
    frameCount = frames;
  }

  onMount(() => {
    getAppInfo()
      .then((info) => {
        appInfo = info;
      })
      .catch(() => {
        appInfo = { version: 'unknown', platform: 'unknown', plugin_loaded: false };
      });

    return () => {
      if (streaming) {
        void stopSpectrumStream();
      }
    };
  });

  const tabs: { id: TabId; label: string }[] = [
    { id: 'measure', label: 'Measure' },
    { id: 'waterfall', label: 'Waterfall' },
    { id: 'map', label: 'Map' },
    { id: 'devices', label: 'Devices' },
  ];
</script>

<div class="h-dvh w-full flex flex-col overflow-hidden bg-[#0b0f17] text-slate-100">
  <!-- Top Status Bar -->
  <header class="safe-top shrink-0 bg-[#0f1623]/95 backdrop-blur border-b border-slate-800/90">
    <div class="h-13 flex items-center justify-between gap-2">
      <div class="flex items-center gap-2.5 min-w-0">
        <div class="w-7 h-7 rounded-lg bg-cyan-500/15 border border-cyan-400/30 flex items-center justify-center text-cyan-300 font-mono text-xs font-bold shrink-0">
          Lu
        </div>
        <div class="min-w-0">
          <div class="text-sm font-semibold tracking-tight leading-none">LuRaCs</div>
          <div class="text-[10px] font-mono text-slate-400 truncate mt-0.5">
            {appInfo ? `${appInfo.platform} · v${appInfo.version}` : 'Initializing…'}
          </div>
        </div>
      </div>

      <div class="flex items-center gap-2 shrink-0">
        <span
          class="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-[11px] font-mono border {streaming
            ? 'bg-emerald-500/15 text-emerald-300 border-emerald-500/30'
            : 'bg-slate-800/80 text-slate-400 border-slate-700/80'}"
        >
          <span
            class="w-1.5 h-1.5 rounded-full {streaming ? 'bg-emerald-400 animate-pulse' : 'bg-slate-500'}"
          ></span>
          {streaming ? `LIVE #${frameCount}` : 'IDLE'}
        </span>
      </div>
    </div>
  </header>

  <!-- Main Content -->
  <main class="flex-1 overflow-y-auto overscroll-contain safe-x pt-3.5">
    <div class="mx-auto w-full max-w-2xl">
      <div class:hidden={activeTab !== 'measure'}>
        <MeasureTab {streaming} {frameCount} onStreamChange={handleStreamChange} />
      </div>
      {#if activeTab === 'waterfall'}
        <WaterfallTab />
      {:else if activeTab === 'map'}
        <MapTab />
      {:else if activeTab === 'devices'}
        <DevicesTab {appInfo} />
      {/if}
    </div>
  </main>

  <!-- 4-Tab Bottom Navigation -->
  <nav
    aria-label="Primary navigation"
    class="safe-bottom shrink-0 bg-[#0f1623]/95 backdrop-blur border-t border-slate-800/90"
  >
    <div class="grid grid-cols-4 h-15 max-w-2xl mx-auto">
      {#each tabs as tab}
        {@const active = activeTab === tab.id}
        <button
          type="button"
          onclick={() => (activeTab = tab.id)}
          class="flex flex-col items-center justify-center gap-1 text-[11px] font-medium transition-colors {active
            ? 'text-cyan-300'
            : 'text-slate-400 hover:text-slate-200'}"
          aria-current={active ? 'page' : undefined}
        >
          {#if tab.id === 'measure'}
            <svg class="w-5 h-5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9">
              <path stroke-linecap="round" stroke-linejoin="round" d="M3 18h18M4 15l4-5 4 3 4-8 4 6" />
            </svg>
          {:else if tab.id === 'waterfall'}
            <svg class="w-5 h-5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9">
              <path stroke-linecap="round" stroke-linejoin="round" d="M4 6h16M4 10h16M4 14h16M4 18h16" />
            </svg>
          {:else if tab.id === 'map'}
            <svg class="w-5 h-5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9">
              <path stroke-linecap="round" stroke-linejoin="round" d="M9 20l-5.447-2.724A1 1 0 013 16.382V5.618a1 1 0 011.447-.894L9 7m0 13l6-3m-6 3V7m6 10l5.447 2.724A1 1 0 0021 18.382V7.618a1 1 0 00-.553-.894L15 4m0 13V4m0 0L9 7" />
            </svg>
          {:else}
            <svg class="w-5 h-5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9">
              <path stroke-linecap="round" stroke-linejoin="round" d="M8 7V3m8 4V3M6 7h12v6a6 6 0 01-12 0V7zm6 12v2" />
            </svg>
          {/if}
          <span>{tab.label}</span>
        </button>
      {/each}
    </div>
  </nav>
</div>
