<script lang="ts">
  import { Check, FileEdit, Loader2, X } from '@lucide/svelte';
  import type { LibraryItemDto } from '$lib/bridge';
  import { appStore, libraryStore, spectraStore } from '$lib/stores';
  import { NumericStepper } from '$lib/ui';

  export type EditableMetadataCategory = 'spectra' | 'spectrograms' | 'rois';

  interface Props {
    item: LibraryItemDto;
    category: EditableMetadataCategory;
    onclose: () => void;
  }

  let { item, category, onclose }: Props = $props();

  let name = $state('');
  let remark = $state('');
  let sourceSpectrum = $state('');
  let overrideCalibration = $state(false);
  let calDegree = $state<1 | 2>(1);
  let calC0 = $state(0);
  let calC1 = $state(3.0);
  let calC2 = $state(0);
  let saving = $state(false);

  let syncedPath = $state<string | null>(null);
  $effect(() => {
    if (syncedPath !== item.path) {
      syncedPath = item.path;
      name = item.name;
      remark = item.remark ?? '';
      sourceSpectrum = '';
      overrideCalibration = false;
      calDegree = 1;
      calC0 = 0;
      calC1 = 3.0;
      calC2 = 0;
    }
  });

  function formatBytes(bytes: number): string {
    if (bytes < 1024) return `${bytes} B`;
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
    return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  }

  function formatDate(unixS: number | null): string {
    if (!unixS) return '—';
    return new Date(unixS * 1000).toLocaleString();
  }

  const sheetTitle = $derived.by(() => {
    switch (category) {
      case 'spectra':
        return 'Edit Spectrum Metadata';
      case 'spectrograms':
        return 'Rename Spectrogram';
      case 'rois':
        return 'Edit ROI Set';
    }
  });

  const canSave = $derived(name.trim().length > 0 && !saving);

  async function saveChanges(): Promise<void> {
    if (!canSave) return;
    saving = true;
    try {
      const trimmedName = name.trim();
      if (category === 'spectra') {
        // Rust Spectrum::apply_calibration expects descending power order [a_n, ..., a_1, a_0]
        const coeffs = overrideCalibration
          ? calDegree === 2
            ? [calC2, calC1, calC0]
            : [calC1, calC0]
          : null;
        await libraryStore.updateSpectrum({
          path: item.path,
          name: trimmedName,
          remark: remark.trim(),
          calibrationCoefficients: coeffs,
        });
        appStore.pushToast(`Updated "${trimmedName}"`, 'success', 'Library');
      } else if (category === 'spectrograms') {
        await libraryStore.renameSpectrogram(item.path, trimmedName);
        appStore.pushToast(`Renamed to "${trimmedName}"`, 'success', 'Library');
      } else {
        await libraryStore.updateRois({
          path: item.path,
          name: trimmedName,
          sourceSpectrum: sourceSpectrum || null,
        });
        appStore.pushToast(`Updated ROI set "${trimmedName}"`, 'success', 'Library');
      }
      onclose();
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to update metadata',
        'error',
        'Library',
      );
    } finally {
      saving = false;
    }
  }

  function handleKeyDown(e: KeyboardEvent): void {
    if (e.key === 'Escape' && !saving) {
      onclose();
    }
  }
</script>

<svelte:window onkeydown={handleKeyDown} />

<div
  role="dialog"
  aria-modal="true"
  aria-labelledby="metadata-edit-title"
  class="fixed inset-0 z-50 flex items-center justify-center bg-black/65 p-4 backdrop-blur-xs"
>
  <button
    type="button"
    aria-label="Close metadata editor"
    onclick={() => {
      if (!saving) onclose();
    }}
    class="fixed inset-0 cursor-default"
  ></button>

  <div
    class="relative z-10 flex max-h-[88dvh] w-full max-w-lg flex-col overflow-hidden rounded-2xl border border-[var(--border)] bg-[var(--surface)] shadow-2xl"
  >
    <!-- Header -->
    <div
      class="flex shrink-0 items-center justify-between gap-2 border-b border-[var(--border)] px-4 py-3"
    >
      <div class="flex min-w-0 items-center gap-2">
        <FileEdit class="h-4 w-4 shrink-0 text-[var(--accent)]" />
        <h2 id="metadata-edit-title" class="truncate text-sm font-semibold text-[var(--text)]">
          {sheetTitle}
        </h2>
      </div>
      <button
        type="button"
        disabled={saving}
        onclick={onclose}
        aria-label="Close"
        class="flex min-h-[40px] min-w-[40px] items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] disabled:opacity-50"
      >
        <X class="h-4 w-4" />
      </button>
    </div>

    <!-- Body -->
    <div class="scroll-smooth-touch min-h-0 flex-1 space-y-4 overflow-y-auto p-4">
      <!-- File summary -->
      <div
        class="grid grid-cols-2 gap-2 rounded-xl border border-[var(--border)] bg-[var(--bg)] p-3 text-xs"
      >
        <div class="col-span-2 min-w-0">
          <div class="text-[11px] text-[var(--text-muted)]">File</div>
          <div class="num-mono truncate font-medium text-[var(--text)]">{item.fileName}</div>
        </div>
        <div>
          <div class="text-[11px] text-[var(--text-muted)]">Instrument</div>
          <div class="truncate font-medium text-[var(--text)]">
            {item.instrumentModel || item.instrumentId || '—'}
          </div>
        </div>
        <div>
          <div class="text-[11px] text-[var(--text-muted)]">Size</div>
          <div class="num-mono font-medium text-[var(--text)]">{formatBytes(item.sizeBytes)}</div>
        </div>
        <div class="col-span-2">
          <div class="text-[11px] text-[var(--text-muted)]">Last Modified</div>
          <div class="num-mono font-medium text-[var(--text)]">
            {formatDate(item.modifiedUnixS)}
          </div>
        </div>
      </div>

      <!-- Name -->
      <div class="space-y-1">
        <label for="meta-name-input" class="text-xs font-medium text-[var(--text-muted)]">
          Name
        </label>
        <input
          id="meta-name-input"
          type="text"
          bind:value={name}
          disabled={saving}
          placeholder="Entry name"
          class="min-h-[44px] w-full rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
        />
      </div>

      {#if category === 'spectra'}
        <!-- Remark -->
        <div class="space-y-1">
          <label for="meta-remark-input" class="text-xs font-medium text-[var(--text-muted)]">
            Remark / Notes
          </label>
          <textarea
            id="meta-remark-input"
            rows={3}
            bind:value={remark}
            disabled={saving}
            placeholder="Location, operator, sample description, or measurement notes…"
            class="w-full rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 py-2.5 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
          ></textarea>
        </div>

        <!-- Optional Energy Calibration Override -->
        <div class="space-y-3 rounded-xl border border-[var(--border)] bg-[var(--bg)] p-3">
          <label class="flex min-h-[36px] items-center justify-between gap-2 text-xs text-[var(--text)]">
            <span class="font-medium">Update Energy Calibration Polynomial</span>
            <input
              type="checkbox"
              bind:checked={overrideCalibration}
              disabled={saving}
              class="h-4 w-4 accent-[var(--accent)]"
            />
          </label>

          {#if overrideCalibration}
            <div class="grid grid-cols-2 gap-2">
              <button
                type="button"
                onclick={() => (calDegree = 1)}
                class="min-h-[38px] rounded-lg border text-xs font-semibold {calDegree === 1
                  ? 'border-[var(--accent)] bg-[var(--accent)]/20 text-[var(--accent)]'
                  : 'border-[var(--border)] bg-[var(--surface)] text-[var(--text)]'}"
              >
                Linear (c₀ + c₁·ch)
              </button>
              <button
                type="button"
                onclick={() => (calDegree = 2)}
                class="min-h-[38px] rounded-lg border text-xs font-semibold {calDegree === 2
                  ? 'border-[var(--accent)] bg-[var(--accent)]/20 text-[var(--accent)]'
                  : 'border-[var(--border)] bg-[var(--surface)] text-[var(--text)]'}"
              >
                Quadratic (+ c₂·ch²)
              </button>
            </div>

            <div class="space-y-2.5">
              <NumericStepper
                label="Offset (c₀)"
                unit="keV"
                bind:value={calC0}
                step={0.5}
                precision={3}
                disabled={saving}
              />
              <NumericStepper
                label="Gain (c₁)"
                unit="keV/ch"
                bind:value={calC1}
                min={0.0001}
                step={0.05}
                precision={5}
                disabled={saving}
              />
              {#if calDegree === 2}
                <NumericStepper
                  label="Quadratic (c₂)"
                  unit="keV/ch²"
                  bind:value={calC2}
                  step={0.00001}
                  precision={7}
                  disabled={saving}
                />
              {/if}
            </div>
          {/if}
        </div>
      {/if}

      {#if category === 'rois'}
        <div class="space-y-1">
          <label for="roi-source-select" class="text-xs font-medium text-[var(--text-muted)]">
            ROI Source (Optional)
          </label>
          <select
            id="roi-source-select"
            bind:value={sourceSpectrum}
            disabled={saving}
            class="min-h-[44px] w-full rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
          >
            <option value="">Keep existing ROIs from file (rename only)</option>
            {#each spectraStore.spectra as spec (spec.name)}
              <option value={spec.name}>
                Overwrite with ROIs from "{spec.name}" ({spec.rois.length} ROIs)
              </option>
            {/each}
          </select>
        </div>
      {/if}
    </div>

    <!-- Footer -->
    <div
      class="safe-bottom flex shrink-0 items-center justify-end gap-2 border-t border-[var(--border)] bg-[var(--surface)] p-4"
    >
      <button
        type="button"
        disabled={saving}
        onclick={onclose}
        class="min-h-[44px] rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] px-4 text-sm font-medium text-[var(--text)] disabled:opacity-50"
      >
        Cancel
      </button>
      <button
        type="button"
        disabled={!canSave}
        onclick={saveChanges}
        class="flex min-h-[44px] items-center justify-center gap-2 rounded-xl bg-[var(--accent)] px-5 text-sm font-semibold text-slate-950 transition-colors hover:bg-[var(--accent-hover)] disabled:opacity-50"
      >
        {#if saving}
          <Loader2 class="h-4 w-4 animate-spin" />
          <span>Saving…</span>
        {:else}
          <Check class="h-4 w-4" />
          <span>Save</span>
        {/if}
      </button>
    </div>
  </div>
</div>
