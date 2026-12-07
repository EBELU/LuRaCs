<script lang="ts">
  import {
    Activity,
    Archive,
    Cpu,
    Download,
    FileUp,
    FolderOpen,
    Layers,
    Loader2,
    Pencil,
    Plus,
    Radio,
    RefreshCw,
    Search,
    SlidersHorizontal,
    Tag,
    Trash2,
    Upload,
    X,
  } from '@lucide/svelte';
  import type { LibraryItemDto } from '$lib/bridge';
  import {
    appStore,
    libraryStore,
    spectraStore,
    spectrogramStore,
    type LibraryCategory,
  } from '$lib/stores';
  import InstrumentEditSheet from './InstrumentEditSheet.svelte';
  import LibraryExportSheet, { type ExportableCategory } from './LibraryExportSheet.svelte';
  import MetadataEditSheet, { type EditableMetadataCategory } from './MetadataEditSheet.svelte';

  interface TabDef {
    id: LibraryCategory;
    label: string;
    shortLabel: string;
    kind: string;
  }

  const TABS: readonly TabDef[] = [
    { id: 'spectra', label: 'Spectra', shortLabel: 'Spectra', kind: 'spectrum' },
    { id: 'spectrograms', label: 'Spectrograms', shortLabel: 'Spectrograms', kind: 'spectrogram' },
    { id: 'rois', label: 'ROIs', shortLabel: 'ROIs', kind: 'roi' },
    {
      id: 'uniqueInstruments',
      label: 'Unique Instruments',
      shortLabel: 'Unique Inst.',
      kind: 'uniqueInstrument',
    },
    {
      id: 'genericInstruments',
      label: 'Generic Instruments',
      shortLabel: 'Generic Inst.',
      kind: 'genericInstrument',
    },
  ];

  let importing = $state(false);
  let importingZip = $state(false);
  let busyPath = $state<string | null>(null);

  let exportTarget = $state<{ item: LibraryItemDto | null; category: ExportableCategory } | null>(
    null,
  );
  let metadataTarget = $state<{
    item: LibraryItemDto;
    category: EditableMetadataCategory;
  } | null>(null);
  let instrumentTarget = $state<{ isUnique: boolean; item: LibraryItemDto | null } | null>(null);

  let initialized = $state(false);
  $effect(() => {
    if (!initialized) {
      initialized = true;
      void libraryStore.refresh().catch((err) => {
        appStore.pushToast(
          err instanceof Error ? err.message : 'Failed to load library index',
          'error',
          'Library',
        );
      });
    }
  });

  function categoryItems(cat: LibraryCategory): LibraryItemDto[] {
    return libraryStore.inventory[cat] ?? [];
  }

  function matchesSearch(item: LibraryItemDto, query: string): boolean {
    if (!query) return true;
    const q = query.toLowerCase();
    return (
      item.name.toLowerCase().includes(q) ||
      item.fileName.toLowerCase().includes(q) ||
      (item.remark?.toLowerCase().includes(q) ?? false) ||
      (item.instrumentModel?.toLowerCase().includes(q) ?? false) ||
      (item.instrumentId?.toLowerCase().includes(q) ?? false)
    );
  }

  const normalizedQuery = $derived(libraryStore.searchQuery.trim());
  const activeItems = $derived(categoryItems(libraryStore.activeCategory));
  const filteredItems = $derived(
    activeItems.filter((item) => matchesSearch(item, normalizedQuery)),
  );

  // Quick lookup for live/loaded spectra & spectrograms to enrich library cards
  const loadedSpectraByName = $derived(
    new Map(spectraStore.spectra.map((s) => [s.name.toLowerCase(), s])),
  );
  const loadedSpectrogramsByName = $derived(
    new Map(spectrogramStore.spectrograms.map((s) => [s.dbName.toLowerCase(), s])),
  );

  function formatBytes(bytes: number): string {
    if (bytes < 1024) return `${bytes} B`;
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
    return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  }

  function formatDate(unixS: number | null): string {
    if (!unixS) return '—';
    const d = new Date(unixS * 1000);
    return d.toLocaleDateString(undefined, {
      year: 'numeric',
      month: 'short',
      day: 'numeric',
    });
  }

  function formatDuration(seconds: number): string {
    if (!Number.isFinite(seconds) || seconds < 0) return '0s';
    if (seconds < 60) return `${seconds.toFixed(1)}s`;
    const mins = Math.floor(seconds / 60);
    const rem = Math.round(seconds % 60);
    if (mins < 60) return `${mins}m ${rem}s`;
    const hrs = Math.floor(mins / 60);
    return `${hrs}h ${mins % 60}m`;
  }

  function formatCounts(n: number): string {
    if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
    if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
    return `${Math.round(n)}`;
  }

  async function handleRefresh(): Promise<void> {
    if (libraryStore.loading) return;
    try {
      await libraryStore.refresh();
      appStore.pushToast('Library re-indexed', 'info', 'Library');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to refresh library',
        'error',
        'Library',
      );
    }
  }

  async function handleImportFiles(): Promise<void> {
    if (importing) return;
    importing = true;
    try {
      const files = await libraryStore.importFiles();
      if (files.length > 0) {
        const label =
          files.length === 1 ? files[0].displayName : `${files.length} files imported`;
        appStore.pushToast(label, 'success', 'Import');
      }
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Import failed',
        'error',
        'Import',
      );
    } finally {
      importing = false;
    }
  }

  async function handleImportZip(): Promise<void> {
    if (importingZip) return;
    importingZip = true;
    try {
      const file = await libraryStore.importLibraryZip();
      if (file) {
        appStore.pushToast(`Imported archive ${file.displayName}`, 'success', 'Library');
      }
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'ZIP import failed',
        'error',
        'Library',
      );
    } finally {
      importingZip = false;
    }
  }

  async function handleLoadSpectrum(item: LibraryItemDto): Promise<void> {
    if (busyPath) return;
    busyPath = item.path;
    try {
      await libraryStore.loadItem('spectrum', item.path);
      await spectraStore.refreshSnapshot();
      spectraStore.setActiveSpectrum(item.name);
      appStore.setTab('spectrum');
      appStore.pushToast(`Loaded "${item.name}"`, 'success', 'Spectrum');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to load spectrum',
        'error',
        'Library',
      );
    } finally {
      busyPath = null;
    }
  }

  async function handleSetAsBackground(item: LibraryItemDto): Promise<void> {
    const target = spectraStore.activeSpectrum?.name;
    if (!target) {
      appStore.pushToast(
        'Load or acquire an active spectrum before setting a background',
        'warning',
        'Background',
      );
      return;
    }
    if (busyPath) return;
    busyPath = item.path;
    try {
      await spectraStore.setBackgroundFromLibrary(target, item.path);
      await spectraStore.refreshSnapshot();
      appStore.pushToast(`Set "${item.name}" as background for ${target}`, 'success', 'Background');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to set background',
        'error',
        'Background',
      );
    } finally {
      busyPath = null;
    }
  }

  async function handleLoadSpectrogram(item: LibraryItemDto): Promise<void> {
    if (busyPath) return;
    busyPath = item.path;
    try {
      await libraryStore.loadItem('spectrogram', item.path);
      spectrogramStore.setActiveDb(item.name);
      appStore.setTab('spectrogram');
      appStore.pushToast(`Opened spectrogram "${item.name}"`, 'success', 'Spectrogram');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to load spectrogram',
        'error',
        'Library',
      );
    } finally {
      busyPath = null;
    }
  }

  async function handleLoadRois(item: LibraryItemDto): Promise<void> {
    if (busyPath) return;
    busyPath = item.path;
    try {
      const target = spectraStore.tabbedView
        ? (spectraStore.activeSpectrum?.name ?? 'spectrum')
        : 'spectrum';
      await libraryStore.loadItem('roi', item.path, target);
      await spectraStore.refreshSnapshot();
      appStore.setTab('spectrum');
      appStore.pushToast(`Loaded ROI set "${item.name}"`, 'success', 'ROIs');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to load ROI set',
        'error',
        'Library',
      );
    } finally {
      busyPath = null;
    }
  }

  async function handleDelete(item: LibraryItemDto, category: LibraryCategory): Promise<void> {
    const tab = TABS.find((t) => t.id === category);
    const kind = tab?.kind ?? item.kind;
    const isInstrument = category === 'uniqueInstruments' || category === 'genericInstruments';

    const ok = await appStore.confirm({
      title: `Delete ${tab?.shortLabel ?? 'Item'}`,
      message: `Permanently delete "${item.name}" from the local data library? This cannot be undone.`,
      confirmLabel: 'Delete',
      destructive: true,
    });
    if (!ok) return;

    busyPath = item.path;
    try {
      await libraryStore.deleteItems([
        {
          kind,
          path: item.path,
          instrumentKey: isInstrument ? item.path : null,
        },
      ]);
      appStore.pushToast(`Deleted "${item.name}"`, 'info', 'Library');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Delete failed',
        'error',
        'Library',
      );
    } finally {
      busyPath = null;
    }
  }
</script>

<div class="flex h-full min-h-0 flex-col bg-[var(--bg)]">
  <!-- Top Bar: Search + Import Files + Refresh -->
  <div class="shrink-0 space-y-2.5 border-b border-[var(--border)] bg-[var(--surface)] px-3 py-3">
    <div class="flex items-center gap-2">
      <!-- Search input -->
      <div
        class="flex min-h-[44px] min-w-0 flex-1 items-center gap-2 rounded-xl border border-[var(--border)] bg-[var(--bg)] px-2.5 focus-within:border-[var(--accent)]"
      >
        <Search class="h-4 w-4 shrink-0 text-[var(--text-muted)]" />
        <input
          type="search"
          bind:value={libraryStore.searchQuery}
          placeholder="Search library…"
          aria-label="Search library"
          class="min-w-0 flex-1 bg-transparent text-sm text-[var(--text)] outline-none placeholder:text-[var(--text-muted)]"
        />
        {#if libraryStore.searchQuery}
          <button
            type="button"
            onclick={() => (libraryStore.searchQuery = '')}
            aria-label="Clear search"
            class="flex h-7 w-7 items-center justify-center rounded-lg text-[var(--text-muted)] hover:bg-[var(--surface-raised)] hover:text-[var(--text)]"
          >
            <X class="h-3.5 w-3.5" />
          </button>
        {/if}
      </div>

      <!-- Import Files (SAF / Multi-file) -->
      <button
        type="button"
        disabled={importing}
        onclick={handleImportFiles}
        class="flex min-h-[44px] shrink-0 items-center justify-center gap-1.5 rounded-xl bg-[var(--accent)] px-3 text-xs font-semibold text-slate-950 transition-colors hover:bg-[var(--accent-hover)] disabled:opacity-50"
      >
        {#if importing}
          <Loader2 class="h-4 w-4 animate-spin" />
        {:else}
          <FileUp class="h-4 w-4" />
        {/if}
        <span class="sm:hidden">Import</span>
        <span class="hidden sm:inline">Import Files</span>
      </button>

      <!-- Refresh / Re-index -->
      <button
        type="button"
        disabled={libraryStore.loading}
        onclick={handleRefresh}
        aria-label="Refresh and re-index library"
        title="Refresh / Re-index"
        class="flex min-h-[44px] min-w-[44px] shrink-0 items-center justify-center gap-1.5 rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] px-3 text-xs font-medium text-[var(--text)] transition-colors hover:border-[var(--accent)]/60 disabled:opacity-50"
      >
        <RefreshCw class="h-4 w-4 {libraryStore.loading ? 'animate-spin text-[var(--accent)]' : ''}" />
        <span class="hidden sm:inline">Re-index</span>
      </button>
    </div>

    <!-- 5 Scrollable Pill Tabs -->
    <div
      role="tablist"
      aria-label="Data library categories"
      class="flex items-center gap-1.5 overflow-x-auto pb-0.5"
    >
      {#each TABS as tab (tab.id)}
        {@const count = categoryItems(tab.id).length}
        {@const active = libraryStore.activeCategory === tab.id}
        <button
          type="button"
          role="tab"
          aria-selected={active}
          onclick={() => (libraryStore.activeCategory = tab.id)}
          class="flex min-h-[44px] shrink-0 items-center gap-2 rounded-full border px-3.5 text-xs font-semibold transition-colors {active
            ? 'border-[var(--accent)] bg-[var(--accent)]/20 text-[var(--accent)]'
            : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)] hover:text-[var(--text)]'}"
        >
          <span>{tab.label}</span>
          <span
            class="num-mono rounded-full px-1.5 py-0.5 text-[11px] font-bold {active
              ? 'bg-[var(--accent)] text-slate-950'
              : 'bg-[var(--surface-raised)] text-[var(--text-muted)]'}"
          >
            {count}
          </span>
        </button>
      {/each}
    </div>

    <!-- Secondary Utility Strip: New Instrument (when on instrument tabs) + ZIP Archive Backup/Import -->
    <div class="flex flex-wrap items-center justify-between gap-2 pt-0.5">
      <div class="flex items-center gap-2">
        {#if libraryStore.activeCategory === 'uniqueInstruments'}
          <button
            type="button"
            onclick={() => (instrumentTarget = { isUnique: true, item: null })}
            class="flex min-h-[40px] items-center gap-1.5 rounded-xl border border-[var(--accent)]/60 bg-[var(--accent)]/15 px-3 text-xs font-semibold text-[var(--accent)] transition-colors hover:bg-[var(--accent)]/25"
          >
            <Plus class="h-4 w-4" />
            <span>New Unique Instrument</span>
          </button>
        {:else if libraryStore.activeCategory === 'genericInstruments'}
          <button
            type="button"
            onclick={() => (instrumentTarget = { isUnique: false, item: null })}
            class="flex min-h-[40px] items-center gap-1.5 rounded-xl border border-[var(--accent)]/60 bg-[var(--accent)]/15 px-3 text-xs font-semibold text-[var(--accent)] transition-colors hover:bg-[var(--accent)]/25"
          >
            <Plus class="h-4 w-4" />
            <span>New Generic Instrument</span>
          </button>
        {:else}
          <span class="text-xs text-[var(--text-muted)]">
            Showing <span class="num-mono font-semibold text-[var(--text)]">{filteredItems.length}</span>
            of <span class="num-mono">{activeItems.length}</span>
          </span>
        {/if}
      </div>

      <div class="flex items-center gap-1.5">
        <button
          type="button"
          disabled={importingZip}
          onclick={handleImportZip}
          class="flex min-h-[36px] items-center gap-1.5 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 text-[11px] font-medium text-[var(--text-muted)] transition-colors hover:text-[var(--text)] disabled:opacity-50"
        >
          {#if importingZip}
            <Loader2 class="h-3.5 w-3.5 animate-spin" />
          {:else}
            <Upload class="h-3.5 w-3.5" />
          {/if}
          <span>Import ZIP</span>
        </button>

        <button
          type="button"
          onclick={() => (exportTarget = { item: null, category: 'backup' })}
          class="flex min-h-[36px] items-center gap-1.5 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 text-[11px] font-medium text-[var(--text-muted)] transition-colors hover:text-[var(--text)]"
        >
          <Archive class="h-3.5 w-3.5" />
          <span>Backup ZIP</span>
        </button>
      </div>
    </div>
  </div>

  <!-- Main Scrollable List -->
  <div class="scroll-smooth-touch min-h-0 flex-1 overflow-y-auto p-3">
    {#if libraryStore.loading && activeItems.length === 0}
      <div class="flex h-56 flex-col items-center justify-center gap-3 text-[var(--text-muted)]">
        <Loader2 class="h-7 w-7 animate-spin text-[var(--accent)]" />
        <p class="text-sm">Indexing local data library…</p>
      </div>
    {:else if filteredItems.length === 0}
      <!-- Empty State -->
      <div
        class="mx-auto mt-8 flex max-w-sm flex-col items-center justify-center rounded-2xl border border-dashed border-[var(--border)] bg-[var(--surface)]/60 p-6 text-center"
      >
        <div
          class="mb-3 flex h-12 w-12 items-center justify-center rounded-2xl border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--accent)]"
        >
          {#if normalizedQuery}
            <Search class="h-6 w-6" />
          {:else if libraryStore.activeCategory === 'spectra'}
            <Activity class="h-6 w-6" />
          {:else if libraryStore.activeCategory === 'spectrograms'}
            <Layers class="h-6 w-6" />
          {:else if libraryStore.activeCategory === 'rois'}
            <Tag class="h-6 w-6" />
          {:else}
            <Cpu class="h-6 w-6" />
          {/if}
        </div>

        {#if normalizedQuery}
          <h3 class="text-sm font-semibold text-[var(--text)]">No matching items</h3>
          <p class="mt-1 text-xs text-[var(--text-muted)]">
            Nothing in this tab matches "{normalizedQuery}".
          </p>
          <button
            type="button"
            onclick={() => (libraryStore.searchQuery = '')}
            class="mt-4 min-h-[44px] rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] px-4 text-xs font-semibold text-[var(--text)]"
          >
            Clear Search
          </button>
        {:else if libraryStore.activeCategory === 'uniqueInstruments'}
          <h3 class="text-sm font-semibold text-[var(--text)]">No Unique Instruments</h3>
          <p class="mt-1 text-xs text-[var(--text-muted)]">
            Create a serialized instrument profile to store detector-specific energy calibrations.
          </p>
          <button
            type="button"
            onclick={() => (instrumentTarget = { isUnique: true, item: null })}
            class="mt-4 flex min-h-[44px] items-center gap-2 rounded-xl bg-[var(--accent)] px-4 text-xs font-semibold text-slate-950"
          >
            <Plus class="h-4 w-4" />
            <span>New Unique Instrument</span>
          </button>
        {:else if libraryStore.activeCategory === 'genericInstruments'}
          <h3 class="text-sm font-semibold text-[var(--text)]">No Generic Instruments</h3>
          <p class="mt-1 text-xs text-[var(--text-muted)]">
            Define reusable detector model templates (crystal, shape, manufacturer).
          </p>
          <button
            type="button"
            onclick={() => (instrumentTarget = { isUnique: false, item: null })}
            class="mt-4 flex min-h-[44px] items-center gap-2 rounded-xl bg-[var(--accent)] px-4 text-xs font-semibold text-slate-950"
          >
            <Plus class="h-4 w-4" />
            <span>New Generic Instrument</span>
          </button>
        {:else}
          <h3 class="text-sm font-semibold text-[var(--text)]">
            No {TABS.find((t) => t.id === libraryStore.activeCategory)?.label ?? 'Items'} Yet
          </h3>
          <p class="mt-1 text-xs text-[var(--text-muted)]">
            Import N42, SPE, XML, or SQLite spectrogram files from your device via Android SAF.
          </p>
          <button
            type="button"
            disabled={importing}
            onclick={handleImportFiles}
            class="mt-4 flex min-h-[44px] items-center gap-2 rounded-xl bg-[var(--accent)] px-4 text-xs font-semibold text-slate-950 disabled:opacity-50"
          >
            <FileUp class="h-4 w-4" />
            <span>Import Files</span>
          </button>
        {/if}
      </div>
    {:else}
      <!-- Item Cards -->
      <div class="mx-auto grid max-w-4xl grid-cols-1 gap-3 md:grid-cols-2">
        {#each filteredItems as item (item.path)}
          {@const isBusy = busyPath === item.path}

          {#if libraryStore.activeCategory === 'spectra'}
            {@const loaded = loadedSpectraByName.get(item.name.toLowerCase())}
            <article
              class="flex flex-col justify-between gap-3 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5"
            >
              <div class="space-y-1.5">
                <div class="flex items-start justify-between gap-2">
                  <div class="min-w-0">
                    <h3 class="truncate text-sm font-semibold text-[var(--text)]">{item.name}</h3>
                    <p class="num-mono truncate text-[11px] text-[var(--text-muted)]">
                      {item.fileName}
                    </p>
                  </div>
                  <span
                    class="num-mono shrink-0 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2 py-0.5 text-[11px] text-[var(--text-muted)]"
                  >
                    {formatBytes(item.sizeBytes)}
                  </span>
                </div>

                <!-- Metadata badges -->
                <div class="flex flex-wrap items-center gap-1.5 text-[11px] text-[var(--text-muted)]">
                  {#if item.instrumentModel || item.instrumentId}
                    <span
                      class="inline-flex items-center gap-1 rounded-md bg-[var(--bg)] px-2 py-0.5 text-[var(--text)]"
                    >
                      <Radio class="h-3 w-3 text-[var(--accent)]" />
                      {item.instrumentModel || item.instrumentId}
                    </span>
                  {/if}
                  {#if loaded}
                    <span class="num-mono rounded-md bg-[var(--accent)]/15 px-2 py-0.5 text-[var(--accent)]">
                      LT {formatDuration(loaded.liveTime)}
                    </span>
                    <span class="num-mono rounded-md bg-[var(--bg)] px-2 py-0.5">
                      RT {formatDuration(loaded.realTime)}
                    </span>
                    <span class="num-mono rounded-md bg-[var(--bg)] px-2 py-0.5">
                      {formatCounts(loaded.totalCounts)} cts
                    </span>
                  {/if}
                  <span class="rounded-md bg-[var(--bg)] px-2 py-0.5">
                    {formatDate(item.modifiedUnixS)}
                  </span>
                </div>

                {#if item.remark}
                  <p class="line-clamp-2 text-xs text-[var(--text-muted)]">{item.remark}</p>
                {/if}
              </div>

              <!-- Actions -->
              <div class="flex flex-wrap items-center gap-1.5 border-t border-[var(--border)]/70 pt-2.5">
                <button
                  type="button"
                  disabled={isBusy}
                  onclick={() => handleLoadSpectrum(item)}
                  class="flex min-h-[40px] flex-1 items-center justify-center gap-1.5 rounded-xl bg-[var(--accent)] px-3 text-xs font-semibold text-slate-950 transition-colors hover:bg-[var(--accent-hover)] disabled:opacity-50"
                >
                  {#if isBusy}
                    <Loader2 class="h-3.5 w-3.5 animate-spin" />
                  {:else}
                    <FolderOpen class="h-3.5 w-3.5" />
                  {/if}
                  <span>Load</span>
                </button>

                <button
                  type="button"
                  disabled={isBusy}
                  onclick={() => handleSetAsBackground(item)}
                  title="Set as background on active spectrum"
                  class="flex min-h-[40px] items-center justify-center gap-1 rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] px-2.5 text-xs font-medium text-[var(--text)] hover:border-[var(--accent)]/60 disabled:opacity-50"
                >
                  <SlidersHorizontal class="h-3.5 w-3.5" />
                  <span>Set as Bkg</span>
                </button>

                <button
                  type="button"
                  disabled={isBusy}
                  onclick={() => (metadataTarget = { item, category: 'spectra' })}
                  aria-label="Edit {item.name}"
                  title="Edit metadata"
                  class="flex min-h-[40px] min-w-[40px] items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] hover:border-[var(--accent)]/60 disabled:opacity-50"
                >
                  <Pencil class="h-3.5 w-3.5" />
                </button>

                <button
                  type="button"
                  disabled={isBusy}
                  onclick={() => (exportTarget = { item, category: 'spectra' })}
                  aria-label="Export {item.name}"
                  title="Export"
                  class="flex min-h-[40px] min-w-[40px] items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] hover:border-[var(--accent)]/60 disabled:opacity-50"
                >
                  <Download class="h-3.5 w-3.5" />
                </button>

                <button
                  type="button"
                  disabled={isBusy}
                  onclick={() => handleDelete(item, 'spectra')}
                  aria-label="Delete {item.name}"
                  title="Delete"
                  class="flex min-h-[40px] min-w-[40px] items-center justify-center rounded-xl border border-[var(--error)]/40 bg-[var(--error)]/10 text-[var(--error)] hover:bg-[var(--error)]/20 disabled:opacity-50"
                >
                  <Trash2 class="h-3.5 w-3.5" />
                </button>
              </div>
            </article>
          {:else if libraryStore.activeCategory === 'spectrograms'}
            {@const loaded = loadedSpectrogramsByName.get(item.name.toLowerCase())}
            <article
              class="flex flex-col justify-between gap-3 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5"
            >
              <div class="space-y-1.5">
                <div class="flex items-start justify-between gap-2">
                  <div class="min-w-0">
                    <h3 class="truncate text-sm font-semibold text-[var(--text)]">{item.name}</h3>
                    <p class="num-mono truncate text-[11px] text-[var(--text-muted)]">
                      {item.fileName}
                    </p>
                  </div>
                  <span
                    class="num-mono shrink-0 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2 py-0.5 text-[11px] text-[var(--text-muted)]"
                  >
                    {formatBytes(item.sizeBytes)}
                  </span>
                </div>

                <div class="flex flex-wrap items-center gap-1.5 text-[11px] text-[var(--text-muted)]">
                  {#if item.instrumentModel || loaded?.instrument}
                    <span
                      class="inline-flex items-center gap-1 rounded-md bg-[var(--bg)] px-2 py-0.5 text-[var(--text)]"
                    >
                      <Radio class="h-3 w-3 text-[var(--accent)]" />
                      {item.instrumentModel || loaded?.instrument}
                    </span>
                  {/if}
                  {#if loaded}
                    <span class="num-mono rounded-md bg-[var(--accent)]/15 px-2 py-0.5 text-[var(--accent)]">
                      {loaded.nRows} rows
                    </span>
                    <span class="num-mono rounded-md bg-[var(--bg)] px-2 py-0.5">
                      {formatDuration(loaded.duration)}
                    </span>
                  {/if}
                  <span class="rounded-md bg-[var(--bg)] px-2 py-0.5">
                    {formatDate(item.modifiedUnixS)}
                  </span>
                </div>
              </div>

              <div class="flex flex-wrap items-center gap-1.5 border-t border-[var(--border)]/70 pt-2.5">
                <button
                  type="button"
                  disabled={isBusy}
                  onclick={() => handleLoadSpectrogram(item)}
                  class="flex min-h-[40px] flex-1 items-center justify-center gap-1.5 rounded-xl bg-[var(--accent)] px-3 text-xs font-semibold text-slate-950 transition-colors hover:bg-[var(--accent-hover)] disabled:opacity-50"
                >
                  {#if isBusy}
                    <Loader2 class="h-3.5 w-3.5 animate-spin" />
                  {:else}
                    <FolderOpen class="h-3.5 w-3.5" />
                  {/if}
                  <span>Load</span>
                </button>

                <button
                  type="button"
                  disabled={isBusy}
                  onclick={() => (metadataTarget = { item, category: 'spectrograms' })}
                  aria-label="Rename {item.name}"
                  title="Rename"
                  class="flex min-h-[40px] min-w-[40px] items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] hover:border-[var(--accent)]/60 disabled:opacity-50"
                >
                  <Pencil class="h-3.5 w-3.5" />
                </button>

                <button
                  type="button"
                  disabled={isBusy}
                  onclick={() => (exportTarget = { item, category: 'spectrograms' })}
                  aria-label="Export {item.name}"
                  title="Export"
                  class="flex min-h-[40px] min-w-[40px] items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] hover:border-[var(--accent)]/60 disabled:opacity-50"
                >
                  <Download class="h-3.5 w-3.5" />
                </button>

                <button
                  type="button"
                  disabled={isBusy}
                  onclick={() => handleDelete(item, 'spectrograms')}
                  aria-label="Delete {item.name}"
                  title="Delete"
                  class="flex min-h-[40px] min-w-[40px] items-center justify-center rounded-xl border border-[var(--error)]/40 bg-[var(--error)]/10 text-[var(--error)] hover:bg-[var(--error)]/20 disabled:opacity-50"
                >
                  <Trash2 class="h-3.5 w-3.5" />
                </button>
              </div>
            </article>
          {:else if libraryStore.activeCategory === 'rois'}
            <article
              class="flex flex-col justify-between gap-3 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5"
            >
              <div class="space-y-1.5">
                <div class="flex items-start justify-between gap-2">
                  <div class="min-w-0">
                    <h3 class="truncate text-sm font-semibold text-[var(--text)]">{item.name}</h3>
                    <p class="num-mono truncate text-[11px] text-[var(--text-muted)]">
                      {item.fileName}
                    </p>
                  </div>
                  <span
                    class="num-mono shrink-0 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2 py-0.5 text-[11px] text-[var(--text-muted)]"
                  >
                    {formatBytes(item.sizeBytes)}
                  </span>
                </div>

                <div class="flex flex-wrap items-center gap-1.5 text-[11px] text-[var(--text-muted)]">
                  <span class="inline-flex items-center gap-1 rounded-md bg-[var(--bg)] px-2 py-0.5">
                    <Tag class="h-3 w-3 text-[var(--accent)]" />
                    ROI Set
                  </span>
                  <span class="rounded-md bg-[var(--bg)] px-2 py-0.5">
                    {formatDate(item.modifiedUnixS)}
                  </span>
                </div>

                {#if item.remark}
                  <p class="line-clamp-2 text-xs text-[var(--text-muted)]">{item.remark}</p>
                {/if}
              </div>

              <div class="flex flex-wrap items-center gap-1.5 border-t border-[var(--border)]/70 pt-2.5">
                <button
                  type="button"
                  disabled={isBusy}
                  onclick={() => handleLoadRois(item)}
                  class="flex min-h-[40px] flex-1 items-center justify-center gap-1.5 rounded-xl bg-[var(--accent)] px-3 text-xs font-semibold text-slate-950 transition-colors hover:bg-[var(--accent-hover)] disabled:opacity-50"
                >
                  {#if isBusy}
                    <Loader2 class="h-3.5 w-3.5 animate-spin" />
                  {:else}
                    <FolderOpen class="h-3.5 w-3.5" />
                  {/if}
                  <span>Load</span>
                </button>

                <button
                  type="button"
                  disabled={isBusy}
                  onclick={() => (metadataTarget = { item, category: 'rois' })}
                  aria-label="Edit {item.name}"
                  title="Edit ROI set"
                  class="flex min-h-[40px] min-w-[40px] items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] hover:border-[var(--accent)]/60 disabled:opacity-50"
                >
                  <Pencil class="h-3.5 w-3.5" />
                </button>

                <button
                  type="button"
                  disabled={isBusy}
                  onclick={() => (exportTarget = { item, category: 'rois' })}
                  aria-label="Export {item.name}"
                  title="Export"
                  class="flex min-h-[40px] min-w-[40px] items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] hover:border-[var(--accent)]/60 disabled:opacity-50"
                >
                  <Download class="h-3.5 w-3.5" />
                </button>

                <button
                  type="button"
                  disabled={isBusy}
                  onclick={() => handleDelete(item, 'rois')}
                  aria-label="Delete {item.name}"
                  title="Delete"
                  class="flex min-h-[40px] min-w-[40px] items-center justify-center rounded-xl border border-[var(--error)]/40 bg-[var(--error)]/10 text-[var(--error)] hover:bg-[var(--error)]/20 disabled:opacity-50"
                >
                  <Trash2 class="h-3.5 w-3.5" />
                </button>
              </div>
            </article>
          {:else}
            <!-- Unique & Generic Instruments -->
            {@const isUnique = libraryStore.activeCategory === 'uniqueInstruments'}
            <article
              class="flex flex-col justify-between gap-3 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5"
            >
              <div class="space-y-1.5">
                <div class="flex items-start justify-between gap-2">
                  <div class="min-w-0">
                    <h3 class="truncate text-sm font-semibold text-[var(--text)]">{item.name}</h3>
                    <p class="num-mono truncate text-[11px] text-[var(--text-muted)]">
                      {item.fileName}
                    </p>
                  </div>
                  <span
                    class="shrink-0 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2 py-0.5 text-[10px] font-semibold uppercase tracking-wide text-[var(--accent)]"
                  >
                    {isUnique ? 'Unique' : 'Generic'}
                  </span>
                </div>

                <div class="flex flex-wrap items-center gap-1.5 text-[11px] text-[var(--text-muted)]">
                  {#if item.instrumentModel}
                    <span
                      class="inline-flex items-center gap-1 rounded-md bg-[var(--bg)] px-2 py-0.5 text-[var(--text)]"
                    >
                      <Cpu class="h-3 w-3 text-[var(--accent)]" />
                      {item.instrumentModel}
                    </span>
                  {/if}
                  {#if isUnique && item.instrumentId}
                    <span class="num-mono rounded-md bg-[var(--bg)] px-2 py-0.5">
                      ID: {item.instrumentId}
                    </span>
                  {/if}
                  <span class="rounded-md bg-[var(--bg)] px-2 py-0.5">
                    {formatDate(item.modifiedUnixS)}
                  </span>
                </div>

                {#if item.remark}
                  <p class="line-clamp-2 text-xs text-[var(--text-muted)]">{item.remark}</p>
                {/if}
              </div>

              <div class="flex items-center gap-1.5 border-t border-[var(--border)]/70 pt-2.5">
                <button
                  type="button"
                  disabled={isBusy}
                  onclick={() => (instrumentTarget = { isUnique, item })}
                  class="flex min-h-[40px] flex-1 items-center justify-center gap-1.5 rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] px-3 text-xs font-semibold text-[var(--text)] transition-colors hover:border-[var(--accent)]/60 disabled:opacity-50"
                >
                  <Pencil class="h-3.5 w-3.5" />
                  <span>Edit Instrument</span>
                </button>

                <button
                  type="button"
                  disabled={isBusy}
                  onclick={() => handleDelete(item, libraryStore.activeCategory)}
                  aria-label="Delete {item.name}"
                  title="Delete"
                  class="flex min-h-[40px] min-w-[40px] items-center justify-center rounded-xl border border-[var(--error)]/40 bg-[var(--error)]/10 text-[var(--error)] hover:bg-[var(--error)]/20 disabled:opacity-50"
                >
                  <Trash2 class="h-3.5 w-3.5" />
                </button>
              </div>
            </article>
          {/if}
        {/each}
      </div>
    {/if}
  </div>
</div>

<!-- Export Sheet -->
{#if exportTarget}
  <LibraryExportSheet
    item={exportTarget.item}
    category={exportTarget.category}
    onclose={() => (exportTarget = null)}
  />
{/if}

<!-- Metadata Edit Sheet -->
{#if metadataTarget}
  <MetadataEditSheet
    item={metadataTarget.item}
    category={metadataTarget.category}
    onclose={() => (metadataTarget = null)}
  />
{/if}

<!-- Instrument Edit Sheet -->
{#if instrumentTarget}
  <InstrumentEditSheet
    isUnique={instrumentTarget.isUnique}
    item={instrumentTarget.item}
    onclose={() => (instrumentTarget = null)}
  />
{/if}
