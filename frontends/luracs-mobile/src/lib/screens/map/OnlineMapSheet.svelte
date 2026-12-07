<script lang="ts">
  import {
    AlertTriangle,
    Check,
    Database,
    FolderPlus,
    Globe,
    Layers,
    Loader2,
    RefreshCw,
    Trash2,
    X,
  } from '@lucide/svelte';
  import { appStore, mapStore } from '$lib/stores';
  import {
    formatBytes,
    ONLINE_BASEMAP_PRESETS,
    type BasemapSource,
    type OnlineBasemapPreset,
  } from './mapUtils';

  interface Props {
    open: boolean;
    activeSource: BasemapSource;
    onSelect: (source: BasemapSource) => void;
    onClose: () => void;
  }

  let { open, activeSource, onSelect, onClose }: Props = $props();

  let importingPmtiles = $state(false);
  let refreshing = $state(false);
  let customUrl = $state('');
  let customUrlError = $state<string | null>(null);

  $effect(() => {
    if (open) {
      void refreshCatalog();
    }
  });

  async function refreshCatalog(): Promise<void> {
    refreshing = true;
    try {
      const files = await mapStore.refreshPmtiles();
      for (const file of files) {
        if (!mapStore.pmtilesHeaders[file.name]) {
          void mapStore.probePmtiles(file.name).catch(() => {
            // Non-fatal: header badge simply falls back to generic PMTiles
          });
        }
      }
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to list local PMTiles archives',
        'error',
        'Offline Maps',
      );
    } finally {
      refreshing = false;
    }
  }

  async function handleImportPmtiles(): Promise<void> {
    if (importingPmtiles) return;
    importingPmtiles = true;
    try {
      const imported = await mapStore.importPmtiles();
      void mapStore.probePmtiles(imported.name).catch(() => {});
      onSelect({ kind: 'pmtiles', name: imported.name });
      appStore.pushToast(
        `Imported ${imported.name} (${formatBytes(imported.size_bytes)})`,
        'success',
        'Offline Maps',
      );
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'PMTiles import cancelled or failed',
        'warning',
        'Offline Maps',
      );
    } finally {
      importingPmtiles = false;
    }
  }

  async function handleDeletePmtiles(name: string): Promise<void> {
    const accepted = await appStore.confirm({
      title: 'Delete Offline Map',
      message: `Remove "${name}" from local device storage?`,
      confirmLabel: 'Delete',
      destructive: true,
    });
    if (!accepted) return;
    try {
      await mapStore.deletePmtiles(name);
      if (activeSource.kind === 'pmtiles' && activeSource.name === name) {
        const nextFile = mapStore.pmtilesFiles[0];
        onSelect(nextFile ? { kind: 'pmtiles', name: nextFile.name } : { kind: 'none' });
      }
      appStore.pushToast(`Deleted ${name}`, 'info', 'Offline Maps');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : `Failed to delete ${name}`,
        'error',
        'Offline Maps',
      );
    }
  }

  function handleSelectPmtiles(name: string): void {
    mapStore.selectedPmtiles = name;
    if (!mapStore.pmtilesHeaders[name]) {
      void mapStore.probePmtiles(name).catch(() => {});
    }
    onSelect({ kind: 'pmtiles', name });
    onClose();
  }

  function handleSelectPreset(preset: OnlineBasemapPreset): void {
    onSelect({
      kind: 'online',
      id: preset.id,
      label: preset.label,
      url: preset.url,
      attribution: preset.attribution,
      maxZoom: preset.maxZoom,
    });
    onClose();
  }

  function handleApplyCustomUrl(): void {
    const trimmed = customUrl.trim();
    if (!trimmed) {
      customUrlError = 'Enter an XYZ tile URL template.';
      return;
    }
    if (!/^https?:\/\//i.test(trimmed)) {
      customUrlError = 'URL must start with https:// or http://';
      return;
    }
    if (!trimmed.includes('{z}') || !trimmed.includes('{x}') || !trimmed.includes('{y}')) {
      customUrlError = 'URL must include {z}, {x}, and {y} placeholders.';
      return;
    }
    customUrlError = null;
    onSelect({
      kind: 'online',
      id: 'custom-xyz',
      label: 'Custom XYZ Tiles',
      url: trimmed,
      attribution: 'Custom XYZ Tile Server',
      maxZoom: 19,
    });
    appStore.pushToast('Custom XYZ tile layer applied', 'success', 'Map Layers');
    onClose();
  }

  function handleKeydown(event: KeyboardEvent): void {
    if (event.defaultPrevented || appStore.confirmModal) return;
    if (open && event.key === 'Escape') {
      event.preventDefault();
      onClose();
    }
  }
</script>

<svelte:window onkeydown={handleKeydown} />

{#if open}
  <div
    class="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4 backdrop-blur-xs"
    role="presentation"
  >
    <button
      type="button"
      aria-label="Close map layers sheet"
      onclick={onClose}
      class="absolute inset-0 cursor-default"
    ></button>

    <div
      role="dialog"
      aria-modal="true"
      aria-label="Map Layers & Basemaps"
      class="relative z-10 flex max-h-[86dvh] w-full max-w-lg flex-col overflow-hidden rounded-2xl border border-[var(--border)] bg-[var(--surface)] shadow-2xl"
    >
      <!-- Header -->
      <header
        class="flex min-h-[54px] shrink-0 items-center justify-between gap-2 border-b border-[var(--border)] px-4 py-3"
      >
        <div class="flex items-center gap-2.5">
          <Layers class="h-4.5 w-4.5 text-[var(--accent)]" />
          <div>
            <h2 class="text-sm font-semibold text-[var(--text)]">Basemaps &amp; Tile Sources</h2>
            <p class="text-[11px] text-[var(--text-muted)]">
              Switch between offline PMTiles archives and online raster maps
            </p>
          </div>
        </div>
        <button
          type="button"
          onclick={onClose}
          aria-label="Close"
          class="flex h-10 w-10 items-center justify-center rounded-xl text-[var(--text-muted)] transition-colors hover:bg-[var(--surface-raised)] hover:text-[var(--text)]"
        >
          <X class="h-5 w-5" />
        </button>
      </header>

      <!-- Scrollable content -->
      <div class="scroll-smooth-touch min-h-0 flex-1 space-y-5 overflow-y-auto p-4">
        <!-- Local Offline PMTiles -->
        <section class="space-y-2.5">
          <div class="flex items-center justify-between gap-2">
            <div class="flex items-center gap-1.5">
              <Database class="h-4 w-4 text-[var(--success)]" />
              <h3 class="text-xs font-semibold tracking-wide text-[var(--text)] uppercase">
                Offline Local PMTiles
              </h3>
            </div>
            <div class="flex items-center gap-1.5">
              <button
                type="button"
                onclick={() => void refreshCatalog()}
                disabled={refreshing}
                aria-label="Refresh PMTiles list"
                class="flex min-h-[36px] min-w-[36px] items-center justify-center rounded-lg border border-[var(--border)] bg-[var(--surface-raised)]/60 text-[var(--text-muted)] transition-colors hover:text-[var(--text)] disabled:opacity-50"
              >
                <RefreshCw class="h-3.5 w-3.5 {refreshing ? 'animate-spin' : ''}" />
              </button>
              <button
                type="button"
                onclick={() => void handleImportPmtiles()}
                disabled={importingPmtiles}
                class="flex min-h-[36px] items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3 text-xs font-semibold text-slate-950 transition-colors hover:bg-[var(--accent-hover)] disabled:opacity-60"
              >
                {#if importingPmtiles}
                  <Loader2 class="h-3.5 w-3.5 animate-spin" />
                {:else}
                  <FolderPlus class="h-3.5 w-3.5" />
                {/if}
                <span>Import .pmtiles</span>
              </button>
            </div>
          </div>

          {#if mapStore.pmtilesFiles.length === 0}
            <div
              class="rounded-xl border border-dashed border-[var(--border)] bg-[var(--bg)]/50 px-3.5 py-4 text-center text-xs text-[var(--text-muted)]"
            >
              No local <span class="num-mono text-[var(--text)]">.pmtiles</span> archives found on
              this device. Tap <strong class="text-[var(--text)]">Import .pmtiles</strong> to copy an
              offline map via Storage Access Framework.
            </div>
          {:else}
            <div class="space-y-2">
              {#each mapStore.pmtilesFiles as file (file.name)}
                {@const header = mapStore.pmtilesHeaders[file.name]}
                {@const isActive =
                  activeSource.kind === 'pmtiles' && activeSource.name === file.name}
                <div
                  class="flex items-center gap-2 rounded-xl border p-2.5 transition-colors {isActive
                    ? 'border-[var(--accent)] bg-[var(--accent)]/10'
                    : 'border-[var(--border)] bg-[var(--surface-raised)]/40 hover:bg-[var(--surface-raised)]/70'}"
                >
                  <button
                    type="button"
                    onclick={() => handleSelectPmtiles(file.name)}
                    class="flex min-h-[44px] min-w-0 flex-1 items-center justify-between gap-2 text-left"
                  >
                    <div class="min-w-0">
                      <div class="flex items-center gap-2">
                        <span class="truncate text-sm font-medium text-[var(--text)]">
                          {file.name}
                        </span>
                        {#if header}
                          <span
                            class="shrink-0 rounded-full px-1.5 py-0.5 text-[10px] font-semibold uppercase {header.isVector
                              ? 'bg-sky-500/20 text-sky-300'
                              : header.isRaster
                                ? 'bg-emerald-500/20 text-emerald-300'
                                : 'bg-[var(--surface-raised)] text-[var(--text-muted)]'}"
                          >
                            {header.isVector
                              ? `Vector · ${header.tileFormat}`
                              : header.isRaster
                                ? `Raster · ${header.tileFormat}`
                                : header.kind}
                          </span>
                        {:else}
                          <span
                            class="shrink-0 rounded-full bg-[var(--surface-raised)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--text-muted)]"
                          >
                            PMTiles
                          </span>
                        {/if}
                      </div>
                      <p class="num-mono mt-0.5 text-[11px] text-[var(--text-muted)]">
                        {formatBytes(file.size_bytes)}
                        {#if header}
                          · z{header.minZoom}–{header.maxZoom}
                        {/if}
                      </p>
                    </div>
                    {#if isActive}
                      <span
                        class="flex h-6 w-6 shrink-0 items-center justify-center rounded-full bg-[var(--accent)] text-slate-950"
                      >
                        <Check class="h-3.5 w-3.5" />
                      </span>
                    {/if}
                  </button>

                  <button
                    type="button"
                    onclick={() => void handleDeletePmtiles(file.name)}
                    aria-label={`Delete ${file.name}`}
                    class="flex h-10 w-10 shrink-0 items-center justify-center rounded-lg text-[var(--text-muted)] transition-colors hover:bg-[var(--error)]/15 hover:text-[var(--error)]"
                  >
                    <Trash2 class="h-4 w-4" />
                  </button>
                </div>
              {/each}
            </div>
          {/if}
        </section>

        <!-- Offline Warning Banner -->
        <div
          class="flex items-start gap-2.5 rounded-xl border border-[var(--warning)]/40 bg-[var(--warning)]/10 p-3 text-xs text-[var(--text)]"
        >
          <AlertTriangle class="mt-0.5 h-4 w-4 shrink-0 text-[var(--warning)]" />
          <p class="leading-relaxed text-[var(--text-muted)]">
            <strong class="font-semibold text-[var(--text)]">Offline notice:</strong> Online raster
            basemaps require active internet access and may fail in remote field zones. Use local
            <span class="num-mono text-[var(--text)]">.pmtiles</span> archives for guaranteed offline
            operation.
          </p>
        </div>

        <!-- Online Raster Presets -->
        <section class="space-y-2.5">
          <div class="flex items-center gap-1.5">
            <Globe class="h-4 w-4 text-[var(--accent)]" />
            <h3 class="text-xs font-semibold tracking-wide text-[var(--text)] uppercase">
              Online Raster Basemaps
            </h3>
          </div>

          <div class="grid grid-cols-1 gap-2 sm:grid-cols-2">
            {#each ONLINE_BASEMAP_PRESETS as preset (preset.id)}
              {@const isActive =
                activeSource.kind === 'online' && activeSource.id === preset.id}
              <button
                type="button"
                onclick={() => handleSelectPreset(preset)}
                class="flex min-h-[58px] items-start justify-between gap-2 rounded-xl border p-3 text-left transition-colors {isActive
                  ? 'border-[var(--accent)] bg-[var(--accent)]/10'
                  : 'border-[var(--border)] bg-[var(--surface-raised)]/40 hover:bg-[var(--surface-raised)]/70'}"
              >
                <div class="min-w-0">
                  <div class="text-xs font-semibold text-[var(--text)]">{preset.label}</div>
                  <p class="mt-0.5 line-clamp-2 text-[11px] text-[var(--text-muted)]">
                    {preset.description}
                  </p>
                </div>
                {#if isActive}
                  <span
                    class="mt-0.5 flex h-5 w-5 shrink-0 items-center justify-center rounded-full bg-[var(--accent)] text-slate-950"
                  >
                    <Check class="h-3 w-3" />
                  </span>
                {/if}
              </button>
            {/each}
          </div>
        </section>

        <!-- Custom XYZ URL -->
        <section class="space-y-2">
          <label
            for="custom-xyz-url"
            class="block text-xs font-semibold tracking-wide text-[var(--text)] uppercase"
          >
            Custom XYZ Tile URL
          </label>
          <div class="flex gap-2">
            <input
              id="custom-xyz-url"
              type="url"
              bind:value={customUrl}
              placeholder="https://tiles.example.org/{'{z}'}/{'{x}'}/{'{y}'}.png"
              class="num-mono min-h-[44px] min-w-0 flex-1 rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-xs text-[var(--text)] placeholder:text-[var(--text-muted)]/60 focus:border-[var(--accent)] focus:outline-none"
            />
            <button
              type="button"
              onclick={handleApplyCustomUrl}
              class="min-h-[44px] shrink-0 rounded-xl border border-[var(--accent)]/60 bg-[var(--accent)]/15 px-3.5 text-xs font-semibold text-[var(--accent)] transition-colors hover:bg-[var(--accent)]/25"
            >
              Apply
            </button>
          </div>
          {#if customUrlError}
            <p class="text-[11px] text-[var(--error)]">{customUrlError}</p>
          {/if}
        </section>

        <!-- No Basemap Option -->
        <div class="pt-1">
          <button
            type="button"
            onclick={() => {
              onSelect({ kind: 'none' });
              onClose();
            }}
            class="flex min-h-[44px] w-full items-center justify-between rounded-xl border px-3.5 text-xs font-medium transition-colors {activeSource.kind ===
            'none'
              ? 'border-[var(--accent)] bg-[var(--accent)]/10 text-[var(--text)]'
              : 'border-[var(--border)] bg-[var(--bg)]/40 text-[var(--text-muted)] hover:bg-[var(--surface-raised)]/50 hover:text-[var(--text)]'}"
          >
            <span>Blank Tactical Canvas (No Basemap Tiles)</span>
            {#if activeSource.kind === 'none'}
              <Check class="h-4 w-4 text-[var(--accent)]" />
            {/if}
          </button>
        </div>
      </div>
    </div>
  </div>
{/if}
