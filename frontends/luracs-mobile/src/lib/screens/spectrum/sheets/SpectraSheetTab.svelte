<script lang="ts">
  import {
    BookmarkPlus,
    Check,
    Download,
    Eye,
    EyeOff,
    FolderOpen,
    Share2,
    Trash2,
    X,
  } from '@lucide/svelte';
  import type { SpectrumExportFormatDto, SpectrumMetadataDto } from '$lib/bridge';
  import { appStore, libraryStore, spectraStore } from '$lib/stores';

  let bgPickerFor = $state<string | null>(null);
  let exportPickerFor = $state<string | null>(null);
  let exportFormat = $state<SpectrumExportFormatDto>('n42');
  let busyKey = $state<string | null>(null);

  function formatTime(sec: number): string {
    if (!Number.isFinite(sec) || sec <= 0) return '0s';
    if (sec < 60) return `${sec.toFixed(1)}s`;
    const m = Math.floor(sec / 60);
    const s = Math.round(sec % 60);
    return `${m}m ${s}s`;
  }

  function formatCounts(n: number): string {
    if (!Number.isFinite(n)) return '0';
    if (n >= 1e6) return `${(n / 1e6).toFixed(2)}M`;
    if (n >= 1e3) return `${(n / 1e3).toFixed(1)}k`;
    return `${Math.round(n)}`;
  }

  async function toggleVisibility(spec: SpectrumMetadataDto): Promise<void> {
    try {
      await spectraStore.setVisibility(spec.name, !spec.showInPlot);
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to toggle visibility',
        'error',
      );
    }
  }

  async function openBgPicker(specName: string): Promise<void> {
    if (bgPickerFor === specName) {
      bgPickerFor = null;
      return;
    }
    bgPickerFor = specName;
    if (libraryStore.inventory.spectra.length === 0) {
      try {
        await libraryStore.refresh();
      } catch {
        // Ignore refresh error; user can still pick via SAF
      }
    }
  }

  async function setBackgroundFromLibrary(target: string, path: string): Promise<void> {
    busyKey = `bg:${target}`;
    try {
      await spectraStore.setBackgroundFromLibrary(target, path);
      bgPickerFor = null;
      appStore.pushToast(`Background attached to "${target}"`, 'success', 'Background');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to set background',
        'error',
        'Background',
      );
    } finally {
      busyKey = null;
    }
  }

  async function setBackgroundViaFile(target: string): Promise<void> {
    busyKey = `bg:${target}`;
    try {
      await spectraStore.setBackgroundViaSaf(target);
      bgPickerFor = null;
      appStore.pushToast(`Background loaded for "${target}"`, 'success', 'Background');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to load background file',
        'error',
        'Background',
      );
    } finally {
      busyKey = null;
    }
  }

  async function setContinuumBackground(target: string, method: 'snip' | 'arpls'): Promise<void> {
    busyKey = `bg:${target}`;
    try {
      await spectraStore.setContinuumBackground(target, method);
      bgPickerFor = null;
      const label = method === 'arpls' ? 'arPLS' : 'SNIP';
      appStore.pushToast(`Estimated ${label} continuum for "${target}"`, 'success', 'Background');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to estimate continuum background',
        'error',
        'Background',
      );
    } finally {
      busyKey = null;
    }
  }

  async function clearBackground(name: string): Promise<void> {
    busyKey = `bg:${name}`;
    try {
      await spectraStore.clearBackground(name);
      appStore.pushToast(`Background cleared for "${name}"`, 'info', 'Background');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to clear background',
        'error',
        'Background',
      );
    } finally {
      busyKey = null;
    }
  }

  async function saveToLibrary(name: string): Promise<void> {
    busyKey = `save:${name}`;
    try {
      await spectraStore.saveToLibrary(name);
      appStore.pushToast(`Saved "${name}" to library`, 'success', 'Library');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to save spectrum',
        'error',
        'Library',
      );
    } finally {
      busyKey = null;
    }
  }

  async function exportSpec(name: string, mode: 'share' | 'saf'): Promise<void> {
    busyKey = `export:${name}`;
    try {
      const res = await spectraStore.exportActive(exportFormat, mode, null, name);
      exportPickerFor = null;
      appStore.pushToast(
        res.shared
          ? `Shared ${res.fileNames.join(', ')}`
          : `Saved ${res.saved?.display_name ?? name}`,
        'success',
        'Export',
      );
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to export spectrum',
        'error',
        'Export',
      );
    } finally {
      busyKey = null;
    }
  }

  async function confirmRemove(spec: SpectrumMetadataDto): Promise<void> {
    const ok = await appStore.confirm({
      title: 'Remove Spectrum',
      message: `Remove "${spec.name}" from the current session? Unsaved changes will be lost.`,
      confirmLabel: 'Remove',
      destructive: true,
    });
    if (!ok) return;
    try {
      await spectraStore.removeSpectrum(spec.name);
      appStore.pushToast(`Removed "${spec.name}"`, 'info', 'Spectra');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to remove spectrum',
        'error',
        'Spectra',
      );
    }
  }
</script>

<div class="space-y-2.5">
  {#if spectraStore.spectra.length === 0}
    <div
      class="rounded-xl border border-dashed border-[var(--border)] bg-[var(--bg)]/50 p-5 text-center"
    >
      <p class="text-xs font-semibold text-[var(--text)]">No loaded spectra</p>
      <p class="mt-1 text-[11px] text-[var(--text-muted)]">
        Connect a detector or open a spectrum from the Library tab.
      </p>
    </div>
  {:else}
    {#each spectraStore.spectra as spec (spec.name)}
      {@const isActive = spectraStore.activeSpectrum?.name === spec.name}
      {@const isBusy = busyKey?.endsWith(`:${spec.name}`)}
      <article
        class="rounded-xl border p-3 transition-colors {isActive
          ? 'border-[var(--accent)]/70 bg-[var(--accent)]/8'
          : 'border-[var(--border)] bg-[var(--bg)]'}"
      >
        <!-- Header row -->
        <div class="flex items-start justify-between gap-2">
          <button
            type="button"
            onclick={() => spectraStore.setActiveSpectrum(spec.name)}
            class="flex min-w-0 flex-1 items-center gap-2 text-left"
          >
            <span
              class="h-3 w-3 shrink-0 rounded-full ring-2 ring-[var(--bg)]"
              style="background-color: {spec.colorForeground || 'var(--plot-series-0)'};"
            ></span>
            <div class="min-w-0 flex-1">
              <div class="flex items-center gap-1.5">
                <span class="truncate text-xs font-semibold text-[var(--text)]">{spec.name}</span>
                {#if isActive}
                  <span
                    class="rounded-full bg-[var(--accent)]/20 px-1.5 py-0.5 text-[9px] font-bold text-[var(--accent)] uppercase"
                  >
                    Active
                  </span>
                {/if}
              </div>
              <div class="num-mono mt-0.5 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[10px] text-[var(--text-muted)]">
                <span>LT {formatTime(spec.liveTime)}</span>
                <span>RT {formatTime(spec.realTime)}</span>
                <span>{formatCounts(spec.totalCounts)} cnt</span>
                <span
                  class="rounded px-1 py-0.25 text-[9px] font-semibold {spec.calibrated
                    ? 'bg-[var(--success)]/15 text-[var(--success)]'
                    : 'bg-[var(--warning)]/15 text-[var(--warning)]'}"
                >
                  {spec.calibrated ? 'Calibrated' : 'Uncal'}
                </span>
                {#if spec.hasBackground}
                  <span class="rounded bg-[var(--surface-raised)] px-1 text-[9px] text-[var(--text)]">
                    BKG
                  </span>
                {/if}
              </div>
            </div>
          </button>

          <!-- Visibility toggle -->
          <button
            type="button"
            onclick={() => toggleVisibility(spec)}
            aria-label={spec.showInPlot ? 'Hide from plot' : 'Show in plot'}
            class="flex min-h-[38px] min-w-[38px] shrink-0 items-center justify-center rounded-lg border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] hover:border-[var(--accent)]/60"
          >
            {#if spec.showInPlot}
              <Eye class="h-4 w-4 text-[var(--accent)]" />
            {:else}
              <EyeOff class="h-4 w-4 text-[var(--text-muted)]" />
            {/if}
          </button>
        </div>

        <!-- Action buttons -->
        <div class="mt-2.5 flex flex-wrap items-center gap-1.5">
          {#if !isActive}
            <button
              type="button"
              onclick={() => spectraStore.setActiveSpectrum(spec.name)}
              class="flex min-h-[34px] items-center gap-1 rounded-lg border border-[var(--accent)]/50 bg-[var(--accent)]/15 px-2.5 text-[11px] font-semibold text-[var(--accent)]"
            >
              <Check class="h-3 w-3" />
              <span>Set Active</span>
            </button>
          {/if}

          <button
            type="button"
            disabled={isBusy}
            onclick={() => openBgPicker(spec.name)}
            class="flex min-h-[34px] items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--surface-raised)] px-2.5 text-[11px] font-medium text-[var(--text)]"
          >
            <FolderOpen class="h-3 w-3" />
            <span>{spec.hasBackground ? 'Change Bkg' : 'Set Bkg'}</span>
          </button>

          {#if spec.hasBackground}
            <button
              type="button"
              disabled={isBusy}
              onclick={() => clearBackground(spec.name)}
              class="flex min-h-[34px] items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--surface-raised)] px-2.5 text-[11px] font-medium text-[var(--warning)]"
            >
              <X class="h-3 w-3" />
              <span>Clear Bkg</span>
            </button>
          {/if}

          <button
            type="button"
            disabled={isBusy}
            onclick={() => saveToLibrary(spec.name)}
            class="flex min-h-[34px] items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--surface-raised)] px-2.5 text-[11px] font-medium text-[var(--text)]"
          >
            <BookmarkPlus class="h-3 w-3" />
            <span>Save</span>
          </button>

          <button
            type="button"
            disabled={isBusy}
            onclick={() => (exportPickerFor = exportPickerFor === spec.name ? null : spec.name)}
            class="flex min-h-[34px] items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--surface-raised)] px-2.5 text-[11px] font-medium text-[var(--text)]"
          >
            <Download class="h-3 w-3" />
            <span>Export</span>
          </button>

          <button
            type="button"
            disabled={isBusy}
            onclick={() => confirmRemove(spec)}
            aria-label={`Remove ${spec.name}`}
            class="ml-auto flex min-h-[34px] min-w-[34px] items-center justify-center rounded-lg border border-[var(--error)]/40 bg-[var(--error)]/10 text-[var(--error)]"
          >
            <Trash2 class="h-3.5 w-3.5" />
          </button>
        </div>

        <!-- Inline Background Picker -->
        {#if bgPickerFor === spec.name}
          <div class="mt-2.5 space-y-2 rounded-lg border border-[var(--border)] bg-[var(--surface)] p-2.5">
            <div class="flex items-center justify-between">
              <span class="text-[11px] font-semibold text-[var(--text)]">Select Background</span>
              <button
                type="button"
                onclick={() => (bgPickerFor = null)}
                class="text-[11px] text-[var(--text-muted)]"
              >
                Close
              </button>
            </div>
            <button
              type="button"
              onclick={() => setBackgroundViaFile(spec.name)}
              class="flex min-h-[38px] w-full items-center justify-center gap-1.5 rounded-lg border border-[var(--accent)]/50 bg-[var(--accent)]/12 text-xs font-semibold text-[var(--accent)]"
            >
              <FolderOpen class="h-3.5 w-3.5" />
              <span>Pick Background File from Device…</span>
            </button>
            <div class="grid grid-cols-2 gap-2">
              <button
                type="button"
                onclick={() => setContinuumBackground(spec.name, 'snip')}
                class="flex min-h-[36px] items-center justify-center rounded-lg border border-[var(--border)] bg-[var(--surface-raised)] px-2 text-xs font-semibold text-[var(--text)]"
              >
                SNIP Continuum
              </button>
              <button
                type="button"
                onclick={() => setContinuumBackground(spec.name, 'arpls')}
                class="flex min-h-[36px] items-center justify-center rounded-lg border border-[var(--border)] bg-[var(--surface-raised)] px-2 text-xs font-semibold text-[var(--text)]"
              >
                arPLS Continuum
              </button>
            </div>
            {#if libraryStore.inventory.spectra.length > 0}
              <div class="max-h-36 space-y-1 overflow-y-auto">
                {#each libraryStore.inventory.spectra as item (item.path)}
                  <button
                    type="button"
                    onclick={() => setBackgroundFromLibrary(spec.name, item.path)}
                    class="flex min-h-[36px] w-full items-center justify-between rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 text-left text-xs text-[var(--text)] hover:border-[var(--accent)]/60"
                  >
                    <span class="truncate">{item.name}</span>
                    <span class="shrink-0 text-[10px] text-[var(--text-muted)]">Library</span>
                  </button>
                {/each}
              </div>
            {:else}
              <p class="text-[11px] text-[var(--text-muted)]">No saved library spectra yet.</p>
            {/if}
          </div>
        {/if}

        <!-- Inline Export Picker -->
        {#if exportPickerFor === spec.name}
          <div class="mt-2.5 space-y-2 rounded-lg border border-[var(--border)] bg-[var(--surface)] p-2.5">
            <div class="flex items-center justify-between">
              <span class="text-[11px] font-semibold text-[var(--text)]">Export Format</span>
              <div class="flex gap-1">
                {#each ['n42', 'spe', 'csv', 'xlsx'] as const as fmt (fmt)}
                  <button
                    type="button"
                    onclick={() => (exportFormat = fmt)}
                    class="rounded-md px-2 py-1 text-[10px] font-semibold uppercase {exportFormat ===
                    fmt
                      ? 'bg-[var(--accent)] text-[var(--bg)]'
                      : 'bg-[var(--surface-raised)] text-[var(--text-muted)]'}"
                  >
                    {fmt}
                  </button>
                {/each}
              </div>
            </div>
            <div class="grid grid-cols-2 gap-2">
              <button
                type="button"
                onclick={() => exportSpec(spec.name, 'share')}
                class="flex min-h-[38px] items-center justify-center gap-1.5 rounded-lg border border-[var(--accent)]/50 bg-[var(--accent)]/15 text-xs font-semibold text-[var(--accent)]"
              >
                <Share2 class="h-3.5 w-3.5" />
                <span>Share</span>
              </button>
              <button
                type="button"
                onclick={() => exportSpec(spec.name, 'saf')}
                class="flex min-h-[38px] items-center justify-center gap-1.5 rounded-lg border border-[var(--border)] bg-[var(--surface-raised)] text-xs font-semibold text-[var(--text)]"
              >
                <Download class="h-3.5 w-3.5" />
                <span>Save to Device</span>
              </button>
            </div>
          </div>
        {/if}
      </article>
    {/each}
  {/if}
</div>
