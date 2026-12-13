<script lang="ts">
  import {
    BookmarkPlus,
    ClipboardCopy,
    ClipboardPaste,
    Download,
    Pencil,
    Sparkles,
    Trash2,
  } from '@lucide/svelte';
  import { rois as roisBridge, type RoiDto } from '$lib/bridge';
  import { appStore, roisStore, spectraStore } from '$lib/stores';

  interface Props {
    cursorX?: number | null;
    onSelectRoi: (roi: RoiDto) => void;
    onEditRoi: (roi: RoiDto) => void;
  }

  let { cursorX = null, onSelectRoi, onEditRoi }: Props = $props();

  let copiedWidth = $state<number | null>(null);
  let saveNameOpen = $state(false);
  let saveName = $state('');
  let sortBy = $state<'energy' | 'roi' | 'area'>('energy');
  let busy = $state(false);

  const naturalCollator = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });

  const activeSpec = $derived(spectraStore.activeSpectrum);

  const activeRois = $derived.by(() => {
    const base = !activeSpec
      ? roisStore.rois
      : (() => {
          const filtered = roisStore.rois.filter(
            (r) =>
              r.spectrum === activeSpec.name ||
              r.ownerSpectrum === activeSpec.name ||
              !r.ownerSpectrum,
          );
          return filtered.length > 0 ? filtered : roisStore.rois;
        })();
    return [...base].sort((a, b) => {
      if (sortBy === 'roi') {
        return naturalCollator.compare(a.alias || a.tag, b.alias || b.tag);
      }
      if (sortBy === 'area') {
        const areaA = a.fit?.netCounts ?? a.fit?.peakArea ?? a.roiCounts;
        const areaB = b.fit?.netCounts ?? b.fit?.peakArea ?? b.roiCounts;
        return areaB - areaA;
      }
      return a.xLow - b.xLow || naturalCollator.compare(a.alias || a.tag, b.alias || b.tag);
    });
  });

  async function exportCsv(): Promise<void> {
    if (busy || activeRois.length === 0) return;
    busy = true;
    try {
      const res = await roisBridge.exportRoisCsv(activeSpec?.name ?? null, 'share');
      if (res.saved || res.shared) {
        appStore.pushToast(
          `Exported ${res.fileNames[0] ?? 'ROIs CSV'}`,
          'success',
          'ROIs',
        );
      }
    } catch (err) {
      appStore.pushToast(
        typeof err === 'string' ? err : err instanceof Error ? err.message : 'Failed to export ROIs CSV',
        'error',
        'ROIs',
      );
    } finally {
      busy = false;
    }
  }

  function copySelectedRoi(): void {
    const sel = roisStore.selectedRoi ?? activeRois[0];
    if (!sel) {
      appStore.pushToast('Select an ROI to copy first', 'info', 'ROIs');
      return;
    }
    copiedWidth = Math.max(1, sel.xHigh - sel.xLow);
    appStore.pushToast(
      `Copied ROI width (${copiedWidth.toFixed(1)})`,
      'info',
      'ROIs',
    );
  }

  async function pasteRoi(): Promise<void> {
    if (busy) return;
    busy = true;
    try {
      const center =
        cursorX ??
        (activeSpec ? (activeSpec.xMin + activeSpec.xMax) / 2 : 661.7);
      const ownerSpec = spectraStore.tabbedView ? (activeSpec?.name ?? null) : null;
      await roisStore.pasteRoiAt(center, copiedWidth, ownerSpec);
      appStore.pushToast(`Pasted ROI at ${center.toFixed(1)}`, 'success', 'ROIs');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to paste ROI',
        'error',
        'ROIs',
      );
    } finally {
      busy = false;
    }
  }

  async function autoMatch(): Promise<void> {
    if (busy) return;
    busy = true;
    try {
      const matches = await roisStore.autoMatch({
        spectrumName: activeSpec?.name ?? null,
      });
      appStore.pushToast(
        matches.length > 0
          ? `Matched ${matches.length} ROI${matches.length === 1 ? '' : 's'} to nuclides`
          : 'No nuclide matches found for current ROIs',
        matches.length > 0 ? 'success' : 'info',
        'Auto-Match',
      );
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Auto-match failed',
        'error',
        'Auto-Match',
      );
    } finally {
      busy = false;
    }
  }

  async function saveRoisToLibrary(): Promise<void> {
    const trimmed = saveName.trim();
    if (!trimmed || busy) return;
    busy = true;
    try {
      const ownerSpec = spectraStore.tabbedView ? (activeSpec?.name ?? null) : null;
      await roisStore.saveToLibrary(trimmed, ownerSpec);
      saveName = '';
      saveNameOpen = false;
      appStore.pushToast(`Saved ROI set "${trimmed}"`, 'success', 'Library');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to save ROIs',
        'error',
        'Library',
      );
    } finally {
      busy = false;
    }
  }

  async function confirmClearAll(): Promise<void> {
    const ok = await appStore.confirm({
      title: 'Clear All ROIs',
      message: `Delete all ${roisStore.rois.length} ROIs from the workspace?`,
      confirmLabel: 'Clear All',
      destructive: true,
    });
    if (!ok) return;
    try {
      await roisStore.clearAll();
      appStore.pushToast('Cleared all ROIs', 'info', 'ROIs');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to clear ROIs',
        'error',
        'ROIs',
      );
    }
  }

  async function deleteRoi(roi: RoiDto): Promise<void> {
    try {
      await roisStore.remove(roi.tag);
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to delete ROI',
        'error',
        'ROIs',
      );
    }
  }

  function formatArea(roi: RoiDto): string {
    const net = roi.fit?.netCounts ?? roi.fit?.peakArea;
    const err = roi.fit?.netCountsErr ?? roi.fit?.peakAreaErr;
    if (net == null) return `${Math.round(roi.roiCounts)} cnt`;
    if (err != null) return `${Math.round(net)} ± ${Math.round(err)}`;
    return `${Math.round(net)}`;
  }

  function formatCps(roi: RoiDto): string {
    if (roi.liveTime <= 0) return '—';
    const counts = roi.fit?.netCounts ?? roi.roiCounts;
    return `${(counts / roi.liveTime).toFixed(2)} cps`;
  }
</script>

<div class="space-y-3">
  <!-- Action toolbar -->
  <div class="flex flex-wrap items-center gap-1.5">
    <button
      type="button"
      disabled={busy || activeRois.length === 0}
      onclick={autoMatch}
      class="flex min-h-[36px] items-center gap-1.5 rounded-lg border border-[var(--accent)]/50 bg-[var(--accent)]/15 px-2.5 text-xs font-semibold text-[var(--accent)] disabled:opacity-40"
    >
      <Sparkles class="h-3.5 w-3.5" />
      <span>Auto-Match</span>
    </button>

    <button
      type="button"
      disabled={activeRois.length === 0}
      onclick={copySelectedRoi}
      class="flex min-h-[36px] items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--surface-raised)] px-2.5 text-xs font-medium text-[var(--text)] disabled:opacity-40"
    >
      <ClipboardCopy class="h-3.5 w-3.5" />
      <span>Copy</span>
    </button>

    <button
      type="button"
      disabled={busy || copiedWidth === null}
      onclick={pasteRoi}
      class="flex min-h-[36px] items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--surface-raised)] px-2.5 text-xs font-medium text-[var(--text)] disabled:opacity-40"
    >
      <ClipboardPaste class="h-3.5 w-3.5" />
      <span>Paste</span>
    </button>

    <button
      type="button"
      disabled={activeRois.length === 0}
      onclick={() => {
        saveNameOpen = !saveNameOpen;
        if (!saveName && activeSpec) saveName = `${activeSpec.name}_rois`;
      }}
      class="flex min-h-[36px] items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--surface-raised)] px-2.5 text-xs font-medium text-[var(--text)] disabled:opacity-40"
    >
      <BookmarkPlus class="h-3.5 w-3.5" />
      <span>Save Set</span>
    </button>

    <button
      type="button"
      disabled={busy || activeRois.length === 0}
      onclick={exportCsv}
      class="flex min-h-[36px] items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--surface-raised)] px-2.5 text-xs font-medium text-[var(--text)] disabled:opacity-40"
    >
      <Download class="h-3.5 w-3.5" />
      <span>CSV</span>
    </button>

    {#if roisStore.rois.length > 0}
      <button
        type="button"
        disabled={busy}
        onclick={confirmClearAll}
        class="ml-auto flex min-h-[36px] items-center gap-1 rounded-lg border border-[var(--error)]/40 bg-[var(--error)]/10 px-2.5 text-xs font-medium text-[var(--error)]"
      >
        <Trash2 class="h-3.5 w-3.5" />
        <span>Clear</span>
      </button>
    {/if}
  </div>

  {#if activeRois.length > 1}
    <div class="flex items-center gap-1.5 text-[11px]">
      <span class="text-[var(--text-muted)]">Sort:</span>
      {#each [
        { id: 'energy', label: 'Energy' },
        { id: 'roi', label: 'ROI #' },
        { id: 'area', label: 'Area' },
      ] as const as opt (opt.id)}
        <button
          type="button"
          onclick={() => (sortBy = opt.id)}
          class="rounded-full border px-2.5 py-0.5 font-semibold {sortBy === opt.id
            ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
            : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)]'}"
        >
          {opt.label}
        </button>
      {/each}
    </div>
  {/if}

  <!-- Save ROI Set inline form -->
  {#if saveNameOpen}
    <div class="flex items-center gap-2 rounded-xl border border-[var(--border)] bg-[var(--bg)] p-2">
      <input
        type="text"
        bind:value={saveName}
        placeholder="ROI set name…"
        class="min-h-[38px] min-w-0 flex-1 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2.5 text-xs text-[var(--text)] outline-none focus:border-[var(--accent)]"
      />
      <button
        type="button"
        disabled={busy || !saveName.trim()}
        onclick={saveRoisToLibrary}
        class="min-h-[38px] rounded-lg bg-[var(--accent)] px-3 text-xs font-semibold text-[var(--bg)] disabled:opacity-40"
      >
        Save
      </button>
    </div>
  {/if}

  <!-- ROI List -->
  {#if activeRois.length === 0}
    <div
      class="rounded-xl border border-dashed border-[var(--border)] bg-[var(--bg)]/50 p-5 text-center"
    >
      <p class="text-xs font-semibold text-[var(--text)]">No ROIs defined</p>
      <p class="mt-1 text-[11px] text-[var(--text-muted)]">
        Double-tap any peak on the plot to snap an ROI, or toggle <strong>+ ROI</strong> in the toolbar to drag-create one.
      </p>
    </div>
  {:else}
    <div class="space-y-2">
      {#each activeRois as roi (roi.tag)}
        {@const isSel = roisStore.selectedRoiTag === roi.tag}
        <article
          class="rounded-xl border p-2.5 transition-colors {isSel
            ? 'border-[var(--accent)] bg-[var(--accent)]/10'
            : 'border-[var(--border)] bg-[var(--bg)]'}"
        >
          <div class="flex items-start justify-between gap-2">
            <button
              type="button"
              onclick={() => onSelectRoi(roi)}
              class="min-w-0 flex-1 text-left"
            >
              <div class="flex flex-wrap items-center gap-1.5">
                <span
                  class="h-2.5 w-2.5 shrink-0 rounded-full"
                  style="background-color: {roi.color || 'var(--accent)'};"
                ></span>
                <span class="truncate text-xs font-semibold text-[var(--text)]">
                  {roi.alias || roi.tag}
                </span>
                {#if roi.emission?.parentNuclide}
                  <span
                    class="rounded-full bg-[var(--success)]/15 px-2 py-0.5 text-[10px] font-semibold text-[var(--success)]"
                  >
                    {roi.emission.parentNuclide}
                    {#if roi.emission.energyKev != null}
                      ({roi.emission.energyKev.toFixed(1)})
                    {/if}
                  </span>
                {/if}
              </div>

              <div class="num-mono mt-1.5 grid grid-cols-2 gap-x-3 gap-y-1 text-[11px]">
                <div>
                  <span class="text-[var(--text-muted)]">Bounds: </span>
                  <span class="text-[var(--text)]">{roi.xLow.toFixed(1)}–{roi.xHigh.toFixed(1)}</span>
                </div>
                <div>
                  <span class="text-[var(--text-muted)]">Centroid: </span>
                  <span class="font-semibold text-[var(--text)]">
                    {roi.fit?.mu != null ? `${roi.fit.mu.toFixed(2)} keV` : '—'}
                  </span>
                </div>
                <div>
                  <span class="text-[var(--text-muted)]">FWHM: </span>
                  <span class="text-[var(--text)]">
                    {roi.fit?.fwhm != null ? `${roi.fit.fwhm.toFixed(2)}` : '—'}
                  </span>
                </div>
                <div>
                  <span class="text-[var(--text-muted)]">Net: </span>
                  <span class="text-[var(--text)]">{formatArea(roi)}</span>
                </div>
                <div class="col-span-2 flex items-center justify-between text-[10px] text-[var(--text-muted)]">
                  <span>{formatCps(roi)}</span>
                  <span>{roi.fitType} · Bkg {roi.bkgType}</span>
                </div>
              </div>
            </button>

            <div class="flex shrink-0 flex-col gap-1">
              <button
                type="button"
                onclick={() => onEditRoi(roi)}
                aria-label={`Edit ${roi.alias || roi.tag}`}
                class="flex min-h-[36px] min-w-[36px] items-center justify-center rounded-lg border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--accent)]"
              >
                <Pencil class="h-3.5 w-3.5" />
              </button>
              <button
                type="button"
                onclick={() => deleteRoi(roi)}
                aria-label={`Delete ${roi.alias || roi.tag}`}
                class="flex min-h-[36px] min-w-[36px] items-center justify-center rounded-lg border border-[var(--error)]/40 bg-[var(--error)]/10 text-[var(--error)]"
              >
                <Trash2 class="h-3.5 w-3.5" />
              </button>
            </div>
          </div>
        </article>
      {/each}
    </div>
  {/if}
</div>
