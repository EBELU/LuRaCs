<script lang="ts">
  import { Check, Trash2, X } from '@lucide/svelte';
  import type { RoiDto, RoiSettingsPatchDto } from '$lib/bridge';
  import RoiMiniPlot from '$lib/plots/RoiMiniPlot.svelte';
  import { appStore, roisStore } from '$lib/stores';
  import { NumericStepper } from '$lib/ui';

  interface Props {
    roi: RoiDto;
    onclose: () => void;
  }

  let { roi, onclose }: Props = $props();

  let alias = $state('');
  let xLow = $state(0);
  let xHigh = $state(100);
  let fitType = $state<'Gaussian' | 'SkewedGaussian' | 'None'>('Gaussian');
  let bkgType = $state<'Linear' | 'Quadratic' | 'Stepped' | 'None'>('Linear');
  let bkgEstChannels = $state(3);
  let merge = $state(true);
  let movable = $state(true);
  let weighting = $state<'Unweighted' | 'PoissonSigma' | 'PoissonCash'>('Unweighted');
  let clearEmission = $state(false);
  let saving = $state(false);

  // Sync draft fields whenever the target ROI changes
  let syncedTag = $state<string | null>(null);
  $effect(() => {
    if (syncedTag !== roi.tag) {
      syncedTag = roi.tag;
      alias = roi.alias;
      xLow = roi.xLow;
      xHigh = roi.xHigh;
      const ft = roi.fitType.toLowerCase();
      fitType =
        ft === 'none'
          ? 'None'
          : ft === 'skewedgaussian' || ft === 'bortel'
            ? 'SkewedGaussian'
            : 'Gaussian';
      const b = roi.bkgType.toLowerCase();
      bkgType =
        b === 'quadratic' || b === 'quad'
          ? 'Quadratic'
          : b === 'stepped' || b === 'erfcstep'
            ? 'Stepped'
            : b === 'none'
              ? 'None'
              : 'Linear';
      bkgEstChannels = roi.bkgEstChannels;
      merge = roi.merge;
      movable = roi.movable;
      const w = (roi.weighting ?? '').toLowerCase();
      weighting =
        w === 'poissoncash' || w === 'cash'
          ? 'PoissonCash'
          : w === 'poissonsigma' || w === 'poisson'
            ? 'PoissonSigma'
            : 'Unweighted';
      clearEmission = false;
    }
  });

  // Live preview ROI passed to RoiMiniPlot
  const previewRoi = $derived<RoiDto>({
    ...roi,
    xLow: Math.min(xLow, xHigh - 1),
    xHigh: Math.max(xHigh, xLow + 1),
  });

  async function applyChanges(): Promise<void> {
    if (saving) return;
    saving = true;
    try {
      const boundsChanged = Math.abs(xLow - roi.xLow) > 1e-4 || Math.abs(xHigh - roi.xHigh) > 1e-4;
      const safeLow = Math.min(xLow, xHigh - 1);
      const safeHigh = Math.max(xHigh, safeLow + 1);

      const patch: RoiSettingsPatchDto = {
        alias: alias.trim(),
        fitType,
        bkgType,
        bkgEstChannels: Math.max(1, Math.round(bkgEstChannels)),
        merge,
        movable,
        weighting,
        clearEmission,
      };

      await roisStore.updateSettings(roi.tag, patch);
      if (boundsChanged) {
        await roisStore.updateBounds(roi.tag, safeLow, safeHigh, true);
      }
      appStore.pushToast('Updated ROI settings', 'success', 'ROI');
      onclose();
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to update ROI',
        'error',
        'ROI',
      );
    } finally {
      saving = false;
    }
  }

  async function deleteRoi(): Promise<void> {
    const ok = await appStore.confirm({
      title: 'Delete ROI',
      message: `Delete ROI "${roi.alias || roi.tag}"?`,
      confirmLabel: 'Delete',
      destructive: true,
    });
    if (!ok) return;
    try {
      await roisStore.remove(roi.tag);
      onclose();
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to delete ROI',
        'error',
        'ROI',
      );
    }
  }

  function handleKeyDown(e: KeyboardEvent): void {
    if (e.key === 'Escape' && !appStore.confirmModal) {
      onclose();
    }
  }
</script>

<svelte:window onkeydown={handleKeyDown} />

<div
  role="dialog"
  aria-modal="true"
  aria-labelledby="roi-edit-title"
  class="fixed inset-0 z-50 flex items-center justify-center bg-black/65 p-4 backdrop-blur-xs"
>
  <button
    type="button"
    aria-label="Close ROI editor"
    onclick={onclose}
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
        <span
          class="h-3 w-3 shrink-0 rounded-full"
          style="background-color: {roi.color || 'var(--accent)'};"
        ></span>
        <h2 id="roi-edit-title" class="truncate text-sm font-semibold text-[var(--text)]">
          Edit ROI · {roi.alias || roi.tag}
        </h2>
      </div>
      <button
        type="button"
        onclick={onclose}
        aria-label="Close"
        class="flex min-h-[40px] min-w-[40px] items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)]"
      >
        <X class="h-4 w-4" />
      </button>
    </div>

    <!-- Scrollable body -->
    <div class="scroll-smooth-touch min-h-0 flex-1 space-y-4 overflow-y-auto p-4">
      <!-- Compact zoomed ROI Mini Plot -->
      <RoiMiniPlot roi={previewRoi} height={164} />

      <!-- Alias / Label -->
      <div class="space-y-1">
        <label for="roi-alias-input" class="text-xs font-medium text-[var(--text-muted)]">
          Label / Alias
        </label>
        <input
          id="roi-alias-input"
          type="text"
          bind:value={alias}
          placeholder="e.g. Cs-137 662 keV"
          class="min-h-[44px] w-full rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
        />
      </div>

      <!-- Left & Right Bounds -->
      <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
        <NumericStepper
          label="Left Bound"
          bind:value={xLow}
          min={0}
          max={Math.max(0, xHigh - 1)}
          step={2}
          precision={1}
        />
        <NumericStepper
          label="Right Bound"
          bind:value={xHigh}
          min={xLow + 1}
          max={100000}
          step={2}
          precision={1}
        />
      </div>

      <!-- Peak Fit Model -->
      <div class="space-y-1.5">
        <span class="text-xs font-medium text-[var(--text-muted)]">Peak Fit Model</span>
        <div class="grid grid-cols-3 gap-2">
          {#each [
            { value: 'Gaussian', label: 'Gaussian' },
            { value: 'SkewedGaussian', label: 'Skewed' },
            { value: 'None', label: 'None' },
          ] as const as model (model.value)}
            <button
              type="button"
              onclick={() => (fitType = model.value)}
              class="min-h-[42px] rounded-xl border text-xs font-semibold transition-colors {fitType ===
              model.value
                ? 'border-[var(--accent)] bg-[var(--accent)]/20 text-[var(--accent)]'
                : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text)]'}"
            >
              {model.label}
            </button>
          {/each}
        </div>
      </div>

      <!-- Background Model -->
      <div class="space-y-1.5">
        <span class="text-xs font-medium text-[var(--text-muted)]">Background Model</span>
        <div class="grid grid-cols-2 gap-2">
          {#each ['Linear', 'Quadratic', 'Stepped', 'None'] as const as bkg (bkg)}
            <button
              type="button"
              onclick={() => (bkgType = bkg)}
              class="min-h-[42px] rounded-xl border text-xs font-semibold transition-colors {bkgType ===
              bkg
                ? 'border-[var(--accent)] bg-[var(--accent)]/20 text-[var(--accent)]'
                : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text)]'}"
            >
              {bkg}
            </button>
          {/each}
        </div>
      </div>

      <!-- Statistical Weighting -->
      <div class="space-y-1.5">
        <span class="text-xs font-medium text-[var(--text-muted)]">Weighting</span>
        <div class="grid grid-cols-3 gap-2">
          {#each [
            { value: 'Unweighted', label: 'Unweighted' },
            { value: 'PoissonSigma', label: 'Poisson (σ)' },
            { value: 'PoissonCash', label: 'Poisson (Cash)' },
          ] as const as w (w.value)}
            <button
              type="button"
              onclick={() => (weighting = w.value)}
              class="min-h-[42px] rounded-xl border text-xs font-semibold transition-colors {weighting ===
              w.value
                ? 'border-[var(--accent)] bg-[var(--accent)]/20 text-[var(--accent)]'
                : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text)]'}"
            >
              {w.label}
            </button>
          {/each}
        </div>
      </div>

      {#if bkgType !== 'None'}
        <NumericStepper
          label="Background Edge Channels"
          unit="ch"
          bind:value={bkgEstChannels}
          min={1}
          max={30}
          step={1}
          precision={0}
        />
      {/if}

      <!-- Fit Quality & Residual Diagnostics -->
      {#if roi.fit && (roi.fit.reducedChisq != null || roi.fit.pValue != null || roi.fit.durbinWatson != null || roi.fit.runsPValue != null)}
        {@const lowRuns = roi.fit.runsPValue != null && roi.fit.runsPValue < 0.05}
        {@const badDw = roi.fit.durbinWatson != null && (roi.fit.durbinWatson < 1.2 || roi.fit.durbinWatson > 2.8)}
        <div
          class="space-y-1.5 rounded-xl border border-[var(--border)] bg-[var(--bg)] p-3 text-xs"
        >
          <div class="flex items-center justify-between">
            <span class="font-semibold text-[var(--text-muted)]">Fit Diagnostics</span>
            {#if roi.fit.dof}
              <span class="num-mono text-[11px] text-[var(--text-muted)]">dof = {roi.fit.dof}</span>
            {/if}
          </div>
          <div class="grid grid-cols-2 gap-x-3 gap-y-1 text-[11px]">
            {#if roi.fit.reducedChisq != null}
              <div class="flex justify-between">
                <span class="text-[var(--text-muted)]">χ²/dof</span>
                <span class="num-mono text-[var(--text)]">{roi.fit.reducedChisq.toFixed(2)}</span>
              </div>
            {/if}
            {#if roi.fit.pValue != null}
              <div class="flex justify-between">
                <span class="text-[var(--text-muted)]">GoF p</span>
                <span class="num-mono text-[var(--text)]">{roi.fit.pValue.toFixed(3)}</span>
              </div>
            {/if}
            {#if roi.fit.durbinWatson != null}
              <div class="flex justify-between">
                <span class="text-[var(--text-muted)]">Durbin–Watson</span>
                <span class="num-mono {badDw ? 'text-[var(--warning)]' : 'text-[var(--text)]'}">
                  {roi.fit.durbinWatson.toFixed(2)}
                </span>
              </div>
            {/if}
            {#if roi.fit.runsPValue != null}
              <div class="flex justify-between">
                <span class="text-[var(--text-muted)]">Runs p</span>
                <span class="num-mono {lowRuns ? 'text-[var(--warning)]' : 'text-[var(--text)]'}">
                  {roi.fit.runsPValue.toFixed(3)}
                </span>
              </div>
            {/if}
          </div>
        </div>
      {/if}

      <!-- Fit Options -->
      <div class="space-y-2 rounded-xl border border-[var(--border)] bg-[var(--bg)] p-3 text-xs">
        <label class="flex min-h-[34px] items-center justify-between text-[var(--text)]">
          <span>Merge Overlapping ROIs (Multiplet Fit)</span>
          <input type="checkbox" bind:checked={merge} class="h-4 w-4 accent-[var(--accent)]" />
        </label>
        <label class="flex min-h-[34px] items-center justify-between text-[var(--text)]">
          <span>Allow Dragging Bounds on Plot</span>
          <input type="checkbox" bind:checked={movable} class="h-4 w-4 accent-[var(--accent)]" />
        </label>
      </div>

      <!-- Assigned Nuclide Emission -->
      {#if roi.emission?.parentNuclide && !clearEmission}
        <div
          class="flex items-center justify-between rounded-xl border border-[var(--success)]/40 bg-[var(--success)]/10 px-3 py-2 text-xs"
        >
          <div>
            <span class="font-semibold text-[var(--success)]">{roi.emission.parentNuclide}</span>
            {#if roi.emission.energyKev != null}
              <span class="num-mono ml-1.5 text-[var(--text-muted)]">
                {roi.emission.energyKev.toFixed(2)} keV
              </span>
            {/if}
          </div>
          <button
            type="button"
            onclick={() => (clearEmission = true)}
            class="rounded-lg bg-[var(--surface)] px-2.5 py-1 text-[11px] font-semibold text-[var(--text-muted)] hover:text-[var(--error)]"
          >
            Clear Match
          </button>
        </div>
      {/if}
    </div>

    <!-- Footer -->
    <div
      class="safe-bottom flex shrink-0 items-center justify-between gap-2 border-t border-[var(--border)] bg-[var(--surface)] px-4 py-3"
    >
      <button
        type="button"
        disabled={saving}
        onclick={deleteRoi}
        class="flex min-h-[44px] items-center gap-1.5 rounded-xl border border-[var(--error)]/40 bg-[var(--error)]/12 px-3.5 text-xs font-semibold text-[var(--error)]"
      >
        <Trash2 class="h-4 w-4" />
        <span>Delete</span>
      </button>

      <div class="flex items-center gap-2">
        <button
          type="button"
          onclick={onclose}
          class="min-h-[44px] rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] px-4 text-xs font-semibold text-[var(--text)]"
        >
          Cancel
        </button>
        <button
          type="button"
          disabled={saving}
          onclick={applyChanges}
          class="flex min-h-[44px] items-center gap-1.5 rounded-xl bg-[var(--accent)] px-4 text-xs font-bold text-[var(--bg)] disabled:opacity-40"
        >
          <Check class="h-4 w-4" />
          <span>{saving ? 'Applying…' : 'Apply'}</span>
        </button>
      </div>
    </div>
  </div>
</div>
