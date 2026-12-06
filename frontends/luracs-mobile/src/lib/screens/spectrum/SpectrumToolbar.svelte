<script lang="ts">
  import {
    Activity,
    BookmarkPlus,
    Crosshair,
    Download,
    Layers,
    Plus,
    RotateCcw,
    Sparkles,
  } from '@lucide/svelte';
  import { appStore, roisStore, spectraStore } from '$lib/stores';

  interface Props {
    logScale: boolean;
    xAxisMode: 'energy' | 'channel';
    addRoiMode: boolean;
    cursorMode: boolean;
    onToggleLog: () => void;
    onToggleXAxis: () => void;
    onToggleAddRoi: () => void;
    onToggleCursor: () => void;
    onResetZoom: () => void;
    onOpenPeakFeatures?: () => void;
  }

  let {
    logScale,
    xAxisMode,
    addRoiMode,
    cursorMode,
    onToggleLog,
    onToggleXAxis,
    onToggleAddRoi,
    onToggleCursor,
    onResetZoom,
    onOpenPeakFeatures,
  }: Props = $props();

  let busyAction = $state<string | null>(null);

  const activeSpec = $derived(spectraStore.activeSpectrum);
  const canBkgSub = $derived(
    Boolean(activeSpec?.hasBackground || spectraStore.spectra.some((s) => s.hasBackground)),
  );
  const canEnergyAxis = $derived(
    Boolean(spectraStore.activeFrame?.calibrated ?? activeSpec?.calibrated),
  );

  async function toggleCps(): Promise<void> {
    if (busyAction) return;
    busyAction = 'cps';
    try {
      await roisStore.setCps(!spectraStore.isCps);
    } catch (err) {
      appStore.pushToast(err instanceof Error ? err.message : 'Failed to toggle CPS', 'error');
    } finally {
      busyAction = null;
    }
  }

  async function toggleBkgSub(): Promise<void> {
    if (busyAction) return;
    busyAction = 'bkg';
    try {
      await roisStore.setBkgSub(!spectraStore.isBkgSub);
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to toggle background subtraction',
        'error',
      );
    } finally {
      busyAction = null;
    }
  }

  async function toggleTabbedView(): Promise<void> {
    if (busyAction) return;
    busyAction = 'tabbed';
    try {
      await spectraStore.setTabbedView(!spectraStore.tabbedView);
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to toggle view mode',
        'error',
      );
    } finally {
      busyAction = null;
    }
  }

  async function quickSaveToLibrary(): Promise<void> {
    if (!activeSpec || busyAction) return;
    busyAction = 'save';
    try {
      await spectraStore.saveToLibrary(activeSpec.name);
      appStore.pushToast(`Saved "${activeSpec.name}" to library`, 'success', 'Library');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to save spectrum',
        'error',
        'Library',
      );
    } finally {
      busyAction = null;
    }
  }

  async function quickExport(): Promise<void> {
    if (!activeSpec || busyAction) return;
    busyAction = 'export';
    try {
      const res = await spectraStore.exportActive('n42', 'share', null, activeSpec.name);
      appStore.pushToast(
        res.shared
          ? `Shared ${res.fileNames.join(', ')}`
          : `Exported ${res.saved?.display_name ?? activeSpec.name}`,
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
      busyAction = null;
    }
  }

  function handlePeakFeatures(): void {
    if (onOpenPeakFeatures) {
      onOpenPeakFeatures();
    } else {
      appStore.openSheet('peakFeatures');
    }
  }

  const pillBase =
    'flex min-h-[40px] shrink-0 items-center gap-1.5 rounded-full border px-3 text-xs font-semibold transition-colors whitespace-nowrap disabled:opacity-40';
  const pillInactive =
    'border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] hover:border-[var(--accent)]/60';
  const pillActive =
    'border-[var(--accent)] bg-[var(--accent)]/20 text-[var(--accent)]';
</script>

<div
  role="toolbar"
  aria-label="Spectrum display controls"
  class="flex shrink-0 items-center gap-1.5 overflow-x-auto border-b border-[var(--border)] bg-[var(--surface)] px-2.5 py-1.5"
>
  <button
    type="button"
    onclick={onToggleLog}
    aria-pressed={logScale}
    class="{pillBase} {logScale ? pillActive : pillInactive}"
  >
    <span>{logScale ? 'Log' : 'Lin'}</span>
  </button>

  <button
    type="button"
    onclick={onToggleXAxis}
    disabled={!canEnergyAxis}
    aria-pressed={xAxisMode === 'energy' && canEnergyAxis}
    title={canEnergyAxis ? 'Toggle Energy / Channel X-axis' : 'Spectrum is uncalibrated'}
    class="{pillBase} {xAxisMode === 'energy' && canEnergyAxis ? pillActive : pillInactive}"
  >
    <span>{xAxisMode === 'energy' && canEnergyAxis ? 'keV' : 'Ch'}</span>
  </button>

  <button
    type="button"
    onclick={toggleCps}
    disabled={busyAction === 'cps'}
    aria-pressed={spectraStore.isCps}
    class="{pillBase} {spectraStore.isCps ? pillActive : pillInactive}"
  >
    <Activity class="h-3.5 w-3.5" />
    <span>{spectraStore.isCps ? 'CPS' : 'Cnt'}</span>
  </button>

  <button
    type="button"
    onclick={toggleBkgSub}
    disabled={!canBkgSub || busyAction === 'bkg'}
    aria-pressed={spectraStore.isBkgSub}
    class="{pillBase} {spectraStore.isBkgSub ? pillActive : pillInactive}"
  >
    <span>Bkg Sub</span>
  </button>

  <button
    type="button"
    onclick={toggleTabbedView}
    disabled={busyAction === 'tabbed'}
    aria-pressed={spectraStore.tabbedView}
    class="{pillBase} {spectraStore.tabbedView ? pillActive : pillInactive}"
  >
    <Layers class="h-3.5 w-3.5" />
    <span>{spectraStore.tabbedView ? 'Tabbed' : 'Combined'}</span>
  </button>

  <button
    type="button"
    onclick={onToggleAddRoi}
    aria-pressed={addRoiMode}
    class="{pillBase} {addRoiMode
      ? 'border-[var(--success)] bg-[var(--success)]/20 text-[var(--success)]'
      : pillInactive}"
  >
    <Plus class="h-3.5 w-3.5" />
    <span>ROI</span>
  </button>

  <button
    type="button"
    onclick={onToggleCursor}
    aria-pressed={cursorMode}
    class="{pillBase} {cursorMode ? pillActive : pillInactive}"
  >
    <Crosshair class="h-3.5 w-3.5" />
    <span>Cursor</span>
  </button>

  <button type="button" onclick={onResetZoom} class="{pillBase} {pillInactive}">
    <RotateCcw class="h-3.5 w-3.5" />
    <span>Reset</span>
  </button>

  <button type="button" onclick={handlePeakFeatures} class="{pillBase} {pillInactive}">
    <Sparkles class="h-3.5 w-3.5 text-[var(--warning)]" />
    <span>Features</span>
  </button>

  <button
    type="button"
    onclick={quickSaveToLibrary}
    disabled={!activeSpec || busyAction === 'save'}
    title="Save active spectrum to library"
    class="{pillBase} {pillInactive}"
  >
    <BookmarkPlus class="h-3.5 w-3.5" />
    <span>Save</span>
  </button>

  <button
    type="button"
    onclick={quickExport}
    disabled={!activeSpec || busyAction === 'export'}
    title="Export / Share active spectrum"
    class="{pillBase} {pillInactive}"
  >
    <Download class="h-3.5 w-3.5" />
    <span>Export</span>
  </button>
</div>
