<script lang="ts">
  import { Download, FileArchive, Loader2, Share2, X } from '@lucide/svelte';
  import type { ExportModeDto, LibraryItemDto } from '$lib/bridge';
  import { appStore, libraryStore } from '$lib/stores';

  export type ExportableCategory = 'spectra' | 'spectrograms' | 'rois' | 'backup';

  interface Props {
    item?: LibraryItemDto | null;
    category: ExportableCategory;
    onclose: () => void;
  }

  interface FormatOption {
    id: string;
    label: string;
    ext: string;
    description: string;
  }

  const FORMAT_MAP: Record<ExportableCategory, readonly FormatOption[]> = {
    spectra: [
      {
        id: 'n42',
        label: 'ANSI N42.42',
        ext: '.n42',
        description: 'Standard radiological XML exchange format',
      },
      {
        id: 'xml',
        label: 'LuRaCs XML',
        ext: '.xml',
        description: 'Native library XML with full metadata & ROIs',
      },
      {
        id: 'csv',
        label: 'CSV Table',
        ext: '.csv',
        description: 'Channel, energy, and counts columns',
      },
      {
        id: 'xlsx',
        label: 'Excel Workbook',
        ext: '.xlsx',
        description: 'Formatted spreadsheet export',
      },
    ],
    spectrograms: [
      {
        id: 'db',
        label: 'SQLite Database',
        ext: '.db',
        description: 'Native LuRaCs spectrogram archive',
      },
      {
        id: 'xlsx',
        label: 'Excel Workbook',
        ext: '.xlsx',
        description: 'Summary, GPS, and optional per-row spectra',
      },
    ],
    rois: [
      {
        id: 'xml',
        label: 'LuRaCs XML',
        ext: '.xml',
        description: 'Native ROI definitions for re-import',
      },
      {
        id: 'xlsx',
        label: 'Excel Workbook',
        ext: '.xlsx',
        description: 'ROI bounds, nuclides, and fit parameters',
      },
    ],
    backup: [
      {
        id: 'zip',
        label: 'Full Library ZIP',
        ext: '.zip',
        description: 'Complete archive of spectra, spectrograms, ROIs & instruments',
      },
    ],
  };

  let { item = null, category, onclose }: Props = $props();

  const formats = $derived(FORMAT_MAP[category]);
  let selectedFormat = $state('');
  let exportSpectrumData = $state(false);
  let busyMode = $state<ExportModeDto | null>(null);

  $effect(() => {
    const list = FORMAT_MAP[category];
    if (!list.some((f) => f.id === selectedFormat)) {
      selectedFormat = list[0]?.id ?? 'xml';
    }
  });

  const exportKind = $derived.by(() => {
    switch (category) {
      case 'spectra':
        return 'spectrum';
      case 'spectrograms':
        return 'spectrogram';
      case 'rois':
        return 'roi';
      case 'backup':
        return 'backup';
    }
  });

  const title = $derived(
    category === 'backup'
      ? 'Export Full Library Backup'
      : `Export ${item?.name || 'Library Item'}`,
  );

  async function runExport(mode: ExportModeDto): Promise<void> {
    if (busyMode !== null) return;
    busyMode = mode;
    try {
      const result =
        category === 'backup'
          ? await libraryStore.exportFullZip(mode)
          : await libraryStore.exportItems({
              kind: exportKind,
              paths: item ? [item.path] : [],
              format: selectedFormat,
              exportSpectrumData:
                category === 'spectrograms' && selectedFormat === 'xlsx'
                  ? exportSpectrumData
                  : undefined,
              mode,
            });

      const primaryName =
        result.saved?.display_name ?? result.fileNames[0] ?? `export.${selectedFormat}`;
      if (mode === 'share') {
        appStore.pushToast(`Shared ${primaryName}`, 'success', 'Export');
      } else {
        appStore.pushToast(`Saved ${primaryName}`, 'success', 'Export');
      }
      onclose();
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Export failed',
        'error',
        'Export',
      );
    } finally {
      busyMode = null;
    }
  }

  function handleKeyDown(e: KeyboardEvent): void {
    if (e.key === 'Escape' && !busyMode) {
      onclose();
    }
  }
</script>

<svelte:window onkeydown={handleKeyDown} />

<div
  role="dialog"
  aria-modal="true"
  aria-labelledby="library-export-title"
  class="fixed inset-0 z-40 flex items-end justify-center bg-black/65 backdrop-blur-xs md:items-center md:p-4"
>
  <button
    type="button"
    aria-label="Close export sheet"
    onclick={() => {
      if (!busyMode) onclose();
    }}
    class="fixed inset-0 cursor-default"
  ></button>

  <div
    class="relative z-10 flex max-h-[90dvh] w-full max-w-md flex-col overflow-hidden rounded-t-2xl border border-[var(--border)] bg-[var(--surface)] shadow-2xl md:rounded-2xl"
  >
    <!-- Header -->
    <div
      class="flex shrink-0 items-center justify-between gap-2 border-b border-[var(--border)] px-4 py-3"
    >
      <div class="flex min-w-0 items-center gap-2">
        <FileArchive class="h-4 w-4 shrink-0 text-[var(--accent)]" />
        <h2 id="library-export-title" class="truncate text-sm font-semibold text-[var(--text)]">
          {title}
        </h2>
      </div>
      <button
        type="button"
        disabled={busyMode !== null}
        onclick={onclose}
        aria-label="Close"
        class="flex min-h-[40px] min-w-[40px] items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] disabled:opacity-50"
      >
        <X class="h-4 w-4" />
      </button>
    </div>

    <!-- Body -->
    <div class="scroll-smooth-touch min-h-0 flex-1 space-y-4 overflow-y-auto p-4">
      {#if item}
        <div
          class="rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 py-2.5 text-xs text-[var(--text-muted)]"
        >
          <div class="truncate font-semibold text-[var(--text)]">{item.name}</div>
          <div class="mt-0.5 truncate">{item.fileName}</div>
        </div>
      {/if}

      <div class="space-y-2">
        <span class="text-xs font-medium text-[var(--text-muted)]">Export Format</span>
        <div class="grid grid-cols-1 gap-2">
          {#each formats as fmt (fmt.id)}
            <button
              type="button"
              disabled={busyMode !== null}
              onclick={() => (selectedFormat = fmt.id)}
              class="flex min-h-[48px] items-center justify-between gap-3 rounded-xl border px-3.5 py-2.5 text-left transition-colors {selectedFormat ===
              fmt.id
                ? 'border-[var(--accent)] bg-[var(--accent)]/15'
                : 'border-[var(--border)] bg-[var(--bg)] hover:bg-[var(--surface-raised)]'}"
            >
              <div class="min-w-0">
                <div class="flex items-center gap-2">
                  <span
                    class="text-sm font-semibold {selectedFormat === fmt.id
                      ? 'text-[var(--accent)]'
                      : 'text-[var(--text)]'}"
                  >
                    {fmt.label}
                  </span>
                  <span
                    class="num-mono rounded-md border border-[var(--border)] bg-[var(--surface)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--text-muted)]"
                  >
                    {fmt.ext}
                  </span>
                </div>
                <p class="mt-0.5 text-xs text-[var(--text-muted)]">{fmt.description}</p>
              </div>
              <span
                class="h-4 w-4 shrink-0 rounded-full border-2 {selectedFormat === fmt.id
                  ? 'border-[var(--accent)] bg-[var(--accent)]'
                  : 'border-[var(--border)]'}"
              ></span>
            </button>
          {/each}
        </div>
      </div>

      {#if category === 'spectrograms' && selectedFormat === 'xlsx'}
        <label
          class="flex min-h-[44px] items-center justify-between gap-3 rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3.5 py-2 text-xs text-[var(--text)]"
        >
          <div>
            <div class="font-medium">Include per-row spectrum channels</div>
            <div class="text-[11px] text-[var(--text-muted)]">
              Increases workbook size for long recordings
            </div>
          </div>
          <input
            type="checkbox"
            bind:checked={exportSpectrumData}
            disabled={busyMode !== null}
            class="h-4 w-4 accent-[var(--accent)]"
          />
        </label>
      {/if}
    </div>

    <!-- Dual Android-native export CTAs -->
    <div
      class="safe-bottom flex shrink-0 flex-col gap-2 border-t border-[var(--border)] bg-[var(--surface)] p-4"
    >
      <button
        type="button"
        disabled={busyMode !== null || (category !== 'backup' && !item)}
        onclick={() => runExport('share')}
        class="flex min-h-[48px] w-full items-center justify-center gap-2 rounded-xl bg-[var(--accent)] px-4 text-sm font-semibold text-slate-950 transition-colors hover:bg-[var(--accent-hover)] disabled:opacity-50"
      >
        {#if busyMode === 'share'}
          <Loader2 class="h-4 w-4 animate-spin" />
          <span>Preparing Share Sheet…</span>
        {:else}
          <Share2 class="h-4 w-4" />
          <span>Share via Android Share Sheet</span>
        {/if}
      </button>

      <button
        type="button"
        disabled={busyMode !== null || (category !== 'backup' && !item)}
        onclick={() => runExport('saf')}
        class="flex min-h-[48px] w-full items-center justify-center gap-2 rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] px-4 text-sm font-semibold text-[var(--text)] transition-colors hover:border-[var(--accent)]/60 disabled:opacity-50"
      >
        {#if busyMode === 'saf'}
          <Loader2 class="h-4 w-4 animate-spin" />
          <span>Saving to Device…</span>
        {:else}
          <Download class="h-4 w-4" />
          <span>Save to Device (SAF)</span>
        {/if}
      </button>
    </div>
  </div>
</div>
