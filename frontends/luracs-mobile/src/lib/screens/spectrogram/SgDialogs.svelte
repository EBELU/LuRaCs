<script lang="ts">
  import { untrack } from 'svelte';
  import { ArrowRight, CheckCircle2, FileOutput, Play, SlidersHorizontal, X } from '@lucide/svelte';
  import { appStore, devicesStore, spectrogramStore } from '$lib/stores';
  import { NumericStepper } from '$lib/ui';

  export type SgDialogMode = 'new' | 'resize' | 'export' | null;

  interface Props {
    mode: SgDialogMode;
    selectedRowRange?: [number, number] | null;
    onClose: () => void;
  }

  let { mode, selectedRowRange = null, onClose }: Props = $props();

  // New Spectrogram form state
  let dbName = $state('');
  let deviceName = $state('');
  let saveInterval = $state(1.0);
  let channelTruncation = $state<1 | 2 | 4 | 8>(1);

  // Resize Deque state
  let dequeLength = $state(180);

  // Export to 1D Spectrum state
  let exportScope = $state<'accumulated' | 'selection'>('accumulated');
  let exportRowStart = $state(0);
  let exportRowEnd = $state(0);
  let spectrumName = $state('');
  let remark = $state('');
  let exportDoneName = $state<string | null>(null);

  let busy = $state(false);
  let activeSubTab = $state<'new' | 'resize'>('new');

  function makeDefaultDbName(): string {
    const d = new Date();
    const pad = (n: number) => String(n).padStart(2, '0');
    return `sg_${d.getFullYear()}${pad(d.getMonth() + 1)}${pad(d.getDate())}_${pad(d.getHours())}${pad(d.getMinutes())}`;
  }

  // Initialize fields strictly on dialog open / mode transitions (never on 20 Hz frame ticks)
  let lastInitMode: SgDialogMode = null;
  $effect(() => {
    const currentMode = mode;
    if (!currentMode) {
      lastInitMode = null;
      return;
    }
    if (currentMode === lastInitMode) return;
    lastInitMode = currentMode;

    untrack(() => {
      exportDoneName = null;
      busy = false;

      if (currentMode === 'new' || currentMode === 'resize') {
        activeSubTab = currentMode;
        if (!dbName) dbName = makeDefaultDbName();
        if (!deviceName) {
          deviceName =
            devicesStore.activeDetector?.name ??
            devicesStore.detectors[0]?.name ??
            spectrogramStore.activeSummary?.instrument ??
            '';
        }
        if (spectrogramStore.activeSummary) {
          saveInterval = spectrogramStore.activeSummary.saveInterval || 1.0;
          dequeLength = Math.max(32, spectrogramStore.activeSummary.nRows || 180);
        }
      } else if (currentMode === 'export') {
        const summary = spectrogramStore.activeSummary;
        const frame = spectrogramStore.activeFrame;
        const maxRow = Math.max(0, (frame?.nRows ?? summary?.nRows ?? 1) - 1);
        const baseName = summary?.dbName ?? 'spectrogram';

        if (selectedRowRange) {
          exportScope = 'selection';
          exportRowStart = Math.min(maxRow, Math.max(0, selectedRowRange[0]));
          exportRowEnd = Math.min(maxRow, Math.max(exportRowStart, selectedRowRange[1]));
          spectrumName = `${baseName}_r${exportRowStart}_${exportRowEnd}`;
        } else {
          exportScope = 'accumulated';
          exportRowStart = 0;
          exportRowEnd = maxRow;
          spectrumName = `${baseName}_sum`;
        }
        remark = '';
      }
    });
  });

  function handleKeyDown(event: KeyboardEvent): void {
    if (event.key === 'Escape' && mode) {
      onClose();
    }
  }

  async function handleStartNew(): Promise<void> {
    const trimmedName = dbName.trim();
    const trimmedDev = deviceName.trim();
    if (!trimmedName) {
      appStore.pushToast('Please enter a spectrogram name.', 'warning', 'Spectrogram');
      return;
    }
    if (!trimmedDev) {
      appStore.pushToast('Select or enter a detector device.', 'warning', 'Spectrogram');
      return;
    }

    busy = true;
    try {
      await spectrogramStore.start({
        dbName: trimmedName,
        device: trimmedDev,
        interval: saveInterval,
        channelTruncation,
      });
      appStore.pushToast(`Started spectrogram "${trimmedName}"`, 'success', 'Spectrogram');
      dbName = makeDefaultDbName();
      onClose();
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to start spectrogram',
        'error',
        'Spectrogram',
      );
    } finally {
      busy = false;
    }
  }

  async function handleResize(): Promise<void> {
    const len = Math.max(10, Math.round(dequeLength));
    busy = true;
    try {
      await spectrogramStore.resizeDeque(len);
      appStore.pushToast(`Resized waterfall buffer to ${len} rows`, 'success', 'Spectrogram');
      onClose();
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to resize spectrogram buffer',
        'error',
        'Spectrogram',
      );
    } finally {
      busy = false;
    }
  }

  async function handleExport(): Promise<void> {
    const summary = spectrogramStore.activeSummary;
    if (!summary) {
      appStore.pushToast('No active spectrogram to export.', 'warning', 'Export');
      return;
    }
    const trimmedSpec = spectrumName.trim();
    if (!trimmedSpec) {
      appStore.pushToast('Please enter a target spectrum name.', 'warning', 'Export');
      return;
    }

    busy = true;
    try {
      const isSel = exportScope === 'selection';
      const lo = Math.min(exportRowStart, exportRowEnd);
      const hi = Math.max(exportRowStart, exportRowEnd);

      await spectrogramStore.exportToSpectrum({
        dbName: summary.dbName,
        spectrumName: trimmedSpec,
        remark: remark.trim() || null,
        rowStart: isSel ? lo : null,
        rowEnd: isSel ? hi : null,
      });
      exportDoneName = trimmedSpec;
      appStore.pushToast(`Exported "${trimmedSpec}" to 1D Spectrum`, 'success', 'Spectrogram');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to export spectrogram',
        'error',
        'Export',
      );
    } finally {
      busy = false;
    }
  }

  function handleJumpToSpectrum(): void {
    onClose();
    appStore.setTab('spectrum');
  }

  const maxAvailableRow = $derived(
    Math.max(0, (spectrogramStore.activeFrame?.nRows ?? spectrogramStore.activeSummary?.nRows ?? 1) - 1),
  );
</script>

<svelte:window onkeydown={handleKeyDown} />

{#if mode}
  <div
    role="dialog"
    aria-modal="true"
    aria-label={mode === 'export' ? 'Export to 1D Spectrum' : 'Spectrogram Setup & Resize'}
    class="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4 backdrop-blur-xs"
  >
    <button
      type="button"
      aria-label="Close modal"
      onclick={onClose}
      class="absolute inset-0 cursor-default"
    ></button>

    <div
      class="relative z-10 flex max-h-[88dvh] w-full max-w-md flex-col overflow-hidden rounded-2xl border border-[var(--border)] bg-[var(--surface)] shadow-2xl"
    >
      <!-- Modal Header -->
      <div
        class="flex items-center justify-between gap-2 border-b border-[var(--border)] px-4 py-3"
      >
        <div class="flex items-center gap-2">
          {#if mode === 'export'}
            <FileOutput class="h-4 w-4 text-[var(--accent)]" />
            <h2 class="text-sm font-semibold text-[var(--text)]">Export to 1D Spectrum</h2>
          {:else}
            <SlidersHorizontal class="h-4 w-4 text-[var(--accent)]" />
            <h2 class="text-sm font-semibold text-[var(--text)]">Spectrogram Setup</h2>
          {/if}
        </div>
        <button
          type="button"
          onclick={onClose}
          aria-label="Close"
          class="flex h-8 w-8 items-center justify-center rounded-lg text-[var(--text-muted)] hover:bg-[var(--surface-raised)] hover:text-[var(--text)]"
        >
          <X class="h-4 w-4" />
        </button>
      </div>

      <!-- Modal Body -->
      <div class="scroll-smooth-touch flex flex-1 flex-col gap-3.5 overflow-y-auto p-4">
        {#if mode === 'new' || mode === 'resize'}
          <!-- Sub-tab switcher: New vs Resize -->
          <div class="grid grid-cols-2 gap-1 rounded-xl border border-[var(--border)] bg-[var(--bg)] p-1">
            <button
              type="button"
              onclick={() => (activeSubTab = 'new')}
              class="min-h-[36px] rounded-lg text-xs font-semibold transition-colors {activeSubTab ===
              'new'
                ? 'bg-[var(--accent)]/20 text-[var(--accent)]'
                : 'text-[var(--text-muted)] hover:text-[var(--text)]'}"
            >
              New Spectrogram
            </button>
            <button
              type="button"
              onclick={() => (activeSubTab = 'resize')}
              class="min-h-[36px] rounded-lg text-xs font-semibold transition-colors {activeSubTab ===
              'resize'
                ? 'bg-[var(--accent)]/20 text-[var(--accent)]'
                : 'text-[var(--text-muted)] hover:text-[var(--text)]'}"
            >
              Resize Buffer
            </button>
          </div>

          {#if activeSubTab === 'new'}
            <div class="flex flex-col gap-1">
              <label for="sg-new-dbname" class="text-xs font-medium text-[var(--text-muted)]">
                Spectrogram / DB Name
              </label>
              <input
                id="sg-new-dbname"
                type="text"
                bind:value={dbName}
                placeholder="field_survey_02"
                class="min-h-[42px] rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
              />
            </div>

            <div class="flex flex-col gap-1">
              <label for="sg-new-device" class="text-xs font-medium text-[var(--text-muted)]">
                Detector Device
              </label>
              {#if devicesStore.detectors.length > 0}
                <select
                  id="sg-new-device"
                  bind:value={deviceName}
                  class="min-h-[42px] rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
                >
                  {#each devicesStore.detectors as det (det.name)}
                    <option value={det.name}>{det.name} ({det.model})</option>
                  {/each}
                </select>
              {:else}
                <input
                  id="sg-new-device"
                  type="text"
                  bind:value={deviceName}
                  placeholder="RadiaCode-103"
                  class="min-h-[42px] rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
                />
              {/if}
            </div>

            <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <NumericStepper
                bind:value={saveInterval}
                min={0.2}
                max={60}
                step={0.5}
                precision={1}
                unit="s"
                label="Row Interval"
              />
              <div class="flex flex-col gap-1">
                <span class="text-xs font-medium text-[var(--text-muted)]">
                  Channel Binning
                </span>
                <div
                  role="group"
                  aria-label="Channel binning factor"
                  class="grid grid-cols-4 gap-1 rounded-xl border border-[var(--border)] bg-[var(--bg)] p-1"
                >
                  {#each [1, 2, 4, 8] as const as factor (factor)}
                    <button
                      type="button"
                      onclick={() => (channelTruncation = factor)}
                      class="min-h-[38px] rounded-lg text-xs font-semibold transition-colors {channelTruncation ===
                      factor
                        ? 'bg-[var(--accent)]/20 text-[var(--accent)]'
                        : 'text-[var(--text-muted)] hover:text-[var(--text)]'}"
                    >
                      {factor === 1 ? '1×' : `1/${factor}`}
                    </button>
                  {/each}
                </div>
              </div>
            </div>

            <div class="flex justify-end gap-2 pt-2">
              <button
                type="button"
                onclick={onClose}
                class="min-h-[42px] rounded-xl border border-[var(--border)] px-4 text-xs font-medium text-[var(--text-muted)] hover:text-[var(--text)]"
              >
                Cancel
              </button>
              <button
                type="button"
                disabled={busy}
                onclick={handleStartNew}
                class="flex min-h-[42px] items-center gap-1.5 rounded-xl bg-[var(--accent)] px-4 text-xs font-semibold text-[var(--bg)] transition-opacity hover:opacity-90 disabled:opacity-50"
              >
                <Play class="h-3.5 w-3.5" />
                <span>{busy ? 'Starting…' : 'Start Spectrogram'}</span>
              </button>
            </div>
          {:else}
            <p class="text-xs text-[var(--text-muted)]">
              Adjust the rolling waterfall history length (rows kept in live memory).
            </p>

            <NumericStepper
              bind:value={dequeLength}
              min={16}
              max={2000}
              step={16}
              precision={0}
              unit="rows"
              label="Waterfall Buffer Length"
            />

            <div class="flex justify-end gap-2 pt-2">
              <button
                type="button"
                onclick={onClose}
                class="min-h-[42px] rounded-xl border border-[var(--border)] px-4 text-xs font-medium text-[var(--text-muted)] hover:text-[var(--text)]"
              >
                Cancel
              </button>
              <button
                type="button"
                disabled={busy}
                onclick={handleResize}
                class="min-h-[42px] rounded-xl bg-[var(--accent)] px-4 text-xs font-semibold text-[var(--bg)] transition-opacity hover:opacity-90 disabled:opacity-50"
              >
                {busy ? 'Resizing…' : 'Apply Resize'}
              </button>
            </div>
          {/if}
        {:else if mode === 'export'}
          {#if exportDoneName}
            <div
              class="flex flex-col items-center gap-3 rounded-xl border border-[var(--success)]/40 bg-[var(--success)]/10 p-4 text-center"
            >
              <CheckCircle2 class="h-8 w-8 text-[var(--success)]" />
              <div class="flex flex-col gap-1">
                <p class="text-sm font-semibold text-[var(--text)]">Exported to 1D Spectrum</p>
                <p class="num-mono text-xs text-[var(--text-muted)]">{exportDoneName}</p>
              </div>
              <div class="flex w-full gap-2 pt-1">
                <button
                  type="button"
                  onclick={onClose}
                  class="min-h-[42px] flex-1 rounded-xl border border-[var(--border)] bg-[var(--surface)] text-xs font-medium text-[var(--text)]"
                >
                  Stay Here
                </button>
                <button
                  type="button"
                  onclick={handleJumpToSpectrum}
                  class="flex min-h-[42px] flex-1 items-center justify-center gap-1.5 rounded-xl bg-[var(--accent)] text-xs font-semibold text-[var(--bg)]"
                >
                  <span>Open Spectrum</span>
                  <ArrowRight class="h-3.5 w-3.5" />
                </button>
              </div>
            </div>
          {:else}
            <!-- Export scope toggle -->
            <div class="grid grid-cols-2 gap-1 rounded-xl border border-[var(--border)] bg-[var(--bg)] p-1">
              <button
                type="button"
                onclick={() => (exportScope = 'accumulated')}
                class="min-h-[36px] rounded-lg text-xs font-semibold transition-colors {exportScope ===
                'accumulated'
                  ? 'bg-[var(--accent)]/20 text-[var(--accent)]'
                  : 'text-[var(--text-muted)] hover:text-[var(--text)]'}"
              >
                Accumulated (All)
              </button>
              <button
                type="button"
                onclick={() => (exportScope = 'selection')}
                class="min-h-[36px] rounded-lg text-xs font-semibold transition-colors {exportScope ===
                'selection'
                  ? 'bg-[var(--accent)]/20 text-[var(--accent)]'
                  : 'text-[var(--text-muted)] hover:text-[var(--text)]'}"
              >
                Row Selection
              </button>
            </div>

            {#if exportScope === 'selection'}
              <div class="grid grid-cols-2 gap-2.5">
                <NumericStepper
                  bind:value={exportRowStart}
                  min={0}
                  max={maxAvailableRow}
                  step={1}
                  precision={0}
                  label="Start Row"
                />
                <NumericStepper
                  bind:value={exportRowEnd}
                  min={0}
                  max={maxAvailableRow}
                  step={1}
                  precision={0}
                  label="End Row"
                />
              </div>
            {/if}

            <div class="flex flex-col gap-1">
              <label for="sg-export-name" class="text-xs font-medium text-[var(--text-muted)]">
                Spectrum Name
              </label>
              <input
                id="sg-export-name"
                type="text"
                bind:value={spectrumName}
                placeholder="survey_slice_01"
                class="min-h-[42px] rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
              />
            </div>

            <div class="flex flex-col gap-1">
              <label for="sg-export-remark" class="text-xs font-medium text-[var(--text-muted)]">
                Remark (optional)
              </label>
              <input
                id="sg-export-remark"
                type="text"
                bind:value={remark}
                placeholder="Notes for exported spectrum"
                class="min-h-[42px] rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
              />
            </div>

            <div class="flex justify-end gap-2 pt-2">
              <button
                type="button"
                onclick={onClose}
                class="min-h-[42px] rounded-xl border border-[var(--border)] px-4 text-xs font-medium text-[var(--text-muted)] hover:text-[var(--text)]"
              >
                Cancel
              </button>
              <button
                type="button"
                disabled={busy || !spectrogramStore.activeSummary}
                onclick={handleExport}
                class="flex min-h-[42px] items-center gap-1.5 rounded-xl bg-[var(--accent)] px-4 text-xs font-semibold text-[var(--bg)] transition-opacity hover:opacity-90 disabled:opacity-50"
              >
                <FileOutput class="h-3.5 w-3.5" />
                <span>{busy ? 'Exporting…' : 'Export Spectrum'}</span>
              </button>
            </div>
          {/if}
        {/if}
      </div>
    </div>
  </div>
{/if}
