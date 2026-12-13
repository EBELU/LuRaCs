<script lang="ts">
  import { Check, Cpu, Loader2, X } from '@lucide/svelte';
  import type {
    InstrumentCurveDto,
    LibraryItemDto,
    SaveLibraryInstrumentRequestDto,
  } from '$lib/bridge';
  import { appStore, libraryStore } from '$lib/stores';
  import { NumericStepper } from '$lib/ui';

  interface Props {
    isUnique: boolean;
    item?: LibraryItemDto | null;
    onclose: () => void;
  }

  const DETECTOR_TYPES = ['Scintillator', 'Semiconductor', 'Gas-Filled', 'Other'] as const;
  const MATERIAL_PRESETS = ['CsI(Tl)', 'NaI(Tl)', 'LaBr3(Ce)', 'CeBr3', 'HPGe', 'CZT'] as const;
  const SHAPE_PRESETS = ['Cylinder', 'Cube', 'Rectangular', 'Well'] as const;

  let { isUnique, item = null, onclose }: Props = $props();

  let uniqueName = $state('');
  let model = $state('');
  let manufacturer = $state('');
  let detectorType = $state('Scintillator');
  let detectorMaterial = $state('');
  let detectorShape = $state('');
  let remark = $state('');
  let includeCalibration = $state(false);
  let calDegree = $state<1 | 2>(1);
  let calC0 = $state(0);
  let calC1 = $state(3.0);
  let calC2 = $state(0);
  let saving = $state(false);

  let syncedKey = $state<string | null>(null);
  $effect(() => {
    const key = item ? `${isUnique ? 'u' : 'g'}:${item.path}` : `new:${isUnique ? 'u' : 'g'}`;
    if (syncedKey !== key) {
      syncedKey = key;
      if (item) {
        uniqueName = isUnique ? item.name : '';
        model = item.instrumentModel || item.name;
        manufacturer = item.manufacturer ?? '';
        detectorType = item.detectorType || 'Scintillator';
        detectorMaterial = item.detectorMaterial ?? '';
        detectorShape = item.detectorShape ?? '';
        remark = item.remark ?? '';
        const existingCoeffs = item.calibrationCoefficients;
        if (isUnique && existingCoeffs && existingCoeffs.length >= 2) {
          includeCalibration = true;
          // Rust stores descending [a_n, ..., a_0]; unpack to ascending spinboxes [c0, c1, c2]
          if (existingCoeffs.length >= 3) {
            calDegree = 2;
            calC2 = existingCoeffs[0];
            calC1 = existingCoeffs[1];
            calC0 = existingCoeffs[2];
          } else {
            calDegree = 1;
            calC1 = existingCoeffs[0];
            calC0 = existingCoeffs[1];
            calC2 = 0;
          }
        } else {
          includeCalibration = false;
          calDegree = 1;
          calC0 = 0;
          calC1 = 3.0;
          calC2 = 0;
        }
      } else {
        uniqueName = '';
        model = '';
        manufacturer = '';
        detectorType = 'Scintillator';
        detectorMaterial = '';
        detectorShape = '';
        remark = '';
        includeCalibration = isUnique;
        calDegree = 1;
        calC0 = 0;
        calC1 = 3.0;
        calC2 = 0;
      }
    }
  });

  const isEditing = $derived(item !== null);
  const title = $derived(
    `${isEditing ? 'Edit' : 'New'} ${isUnique ? 'Unique' : 'Generic'} Instrument`,
  );
  const canSave = $derived(
    model.trim().length > 0 && (!isUnique || uniqueName.trim().length > 0) && !saving,
  );

  async function saveInstrument(): Promise<void> {
    if (!canSave) return;
    saving = true;
    try {
      const request: SaveLibraryInstrumentRequestDto = {
        oldKey: item ? item.path : null,
        isUnique,
        name: isUnique ? uniqueName.trim() : null,
        model: model.trim(),
        manufacturer: manufacturer.trim() || undefined,
        detectorType: detectorType.trim() || undefined,
        detectorMaterial: detectorMaterial.trim() || null,
        detectorShape: detectorShape.trim() || null,
        remark: remark.trim() || undefined,
        // Rust UniqueInstrument::calibration_coefficients uses descending order [a_n, ..., a_0]
        calibrationCoefficients:
          isUnique && includeCalibration
            ? calDegree === 2
              ? [calC2, calC1, calC0]
              : [calC1, calC0]
            : null,
      };
      await libraryStore.saveInstrument(request);
      appStore.pushToast(
        `${isEditing ? 'Updated' : 'Created'} instrument "${isUnique ? uniqueName.trim() : model.trim()}"`,
        'success',
        'Instruments',
      );
      onclose();
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to save instrument',
        'error',
        'Instruments',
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
  aria-labelledby="instrument-edit-title"
  class="fixed inset-0 z-50 flex items-center justify-center bg-black/65 p-4 backdrop-blur-xs"
>
  <button
    type="button"
    aria-label="Close instrument editor"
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
        <Cpu class="h-4 w-4 shrink-0 text-[var(--accent)]" />
        <h2 id="instrument-edit-title" class="truncate text-sm font-semibold text-[var(--text)]">
          {title}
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
      {#if isUnique}
        <div class="space-y-1">
          <label for="inst-unique-name" class="text-xs font-medium text-[var(--text-muted)]">
            Unique Name / Serial ID <span class="text-[var(--error)]">*</span>
          </label>
          <input
            id="inst-unique-name"
            type="text"
            bind:value={uniqueName}
            disabled={saving}
            placeholder="e.g. RC-103-00412"
            class="min-h-[44px] w-full rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
          />
        </div>
      {/if}

      <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
        <div class="space-y-1">
          <label for="inst-model" class="text-xs font-medium text-[var(--text-muted)]">
            Instrument Model <span class="text-[var(--error)]">*</span>
          </label>
          <input
            id="inst-model"
            type="text"
            bind:value={model}
            disabled={saving}
            placeholder="e.g. RadiaCode-103"
            class="min-h-[44px] w-full rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
          />
        </div>

        <div class="space-y-1">
          <label for="inst-manufacturer" class="text-xs font-medium text-[var(--text-muted)]">
            Manufacturer
          </label>
          <input
            id="inst-manufacturer"
            type="text"
            bind:value={manufacturer}
            disabled={saving}
            placeholder="e.g. RadiaCode / ORTEC"
            class="min-h-[44px] w-full rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
          />
        </div>
      </div>

      <!-- Detector Type -->
      <div class="space-y-1.5">
        <span class="text-xs font-medium text-[var(--text-muted)]">Detector Type</span>
        <div class="grid grid-cols-2 gap-2">
          {#each DETECTOR_TYPES as dtype (dtype)}
            <button
              type="button"
              disabled={saving}
              onclick={() => (detectorType = dtype)}
              class="min-h-[40px] rounded-xl border text-xs font-semibold transition-colors {detectorType ===
              dtype
                ? 'border-[var(--accent)] bg-[var(--accent)]/20 text-[var(--accent)]'
                : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text)]'}"
            >
              {dtype}
            </button>
          {/each}
        </div>
      </div>

      <!-- Detector Crystal / Material -->
      <div class="space-y-1.5">
        <label for="inst-material" class="text-xs font-medium text-[var(--text-muted)]">
          Detector Crystal / Material
        </label>
        <input
          id="inst-material"
          type="text"
          bind:value={detectorMaterial}
          disabled={saving}
          placeholder="e.g. CsI(Tl), NaI(Tl), HPGe"
          class="min-h-[44px] w-full rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
        />
        <div class="flex flex-wrap gap-1.5">
          {#each MATERIAL_PRESETS as mat (mat)}
            <button
              type="button"
              disabled={saving}
              onclick={() => (detectorMaterial = mat)}
              class="min-h-[30px] rounded-lg border px-2.5 text-[11px] font-medium transition-colors {detectorMaterial ===
              mat
                ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
                : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)] hover:text-[var(--text)]'}"
            >
              {mat}
            </button>
          {/each}
        </div>
      </div>

      <!-- Detector Shape -->
      <div class="space-y-1.5">
        <label for="inst-shape" class="text-xs font-medium text-[var(--text-muted)]">
          Detector Shape
        </label>
        <input
          id="inst-shape"
          type="text"
          bind:value={detectorShape}
          disabled={saving}
          placeholder="e.g. Cylinder, Cube"
          class="min-h-[44px] w-full rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
        />
        <div class="flex flex-wrap gap-1.5">
          {#each SHAPE_PRESETS as shape (shape)}
            <button
              type="button"
              disabled={saving}
              onclick={() => (detectorShape = shape)}
              class="min-h-[30px] rounded-lg border px-2.5 text-[11px] font-medium transition-colors {detectorShape ===
              shape
                ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
                : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)] hover:text-[var(--text)]'}"
            >
              {shape}
            </button>
          {/each}
        </div>
      </div>

      <!-- Energy Calibration (Unique Instruments) -->
      {#if isUnique}
        <div class="space-y-3 rounded-xl border border-[var(--border)] bg-[var(--bg)] p-3">
          <label class="flex min-h-[36px] items-center justify-between gap-2 text-xs text-[var(--text)]">
            <span class="font-medium">Energy Calibration Coefficients</span>
            <input
              type="checkbox"
              bind:checked={includeCalibration}
              disabled={saving}
              class="h-4 w-4 accent-[var(--accent)]"
            />
          </label>

          {#if includeCalibration}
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

      <!-- Saved Energy Resolution & Efficiency Curves -->
      {#if item?.resolutionCurve || item?.efficiencyCurve}
        {@const curves = [
          item?.resolutionCurve
            ? { title: 'Energy Resolution (FWHM vs keV)', curve: item.resolutionCurve }
            : null,
          item?.efficiencyCurve
            ? { title: 'Intrinsic Efficiency (vs keV)', curve: item.efficiencyCurve }
            : null,
        ].filter((c): c is { title: string; curve: InstrumentCurveDto } => c !== null)}
        <div class="space-y-2.5">
          {#each curves as entry (entry.title)}
            {@const allX = [...entry.curve.xKev, ...entry.curve.pointXKev]}
            {@const allY = [...entry.curve.y, ...entry.curve.pointY]}
            {@const minX = allX.length > 0 ? Math.min(...allX) : 0}
            {@const maxX = allX.length > 0 ? Math.max(...allX) : 1000}
            {@const minY = 0}
            {@const maxY = allY.length > 0 ? Math.max(...allY) * 1.1 : 1}
            {@const spanX = Math.max(1, maxX - minX)}
            {@const spanY = Math.max(1e-9, maxY - minY)}
            {@const pathD = entry.curve.xKev
              .map((x, i) => {
                const px = 28 + ((x - minX) / spanX) * 260;
                const py = 92 - ((entry.curve.y[i] - minY) / spanY) * 78;
                return `${i === 0 ? 'M' : 'L'}${px.toFixed(1)},${py.toFixed(1)}`;
              })
              .join(' ')}
            <div class="rounded-xl border border-[var(--border)] bg-[var(--bg)] p-3">
              <div class="mb-1.5 flex items-center justify-between text-[11px]">
                <span class="font-semibold text-[var(--text)]">{entry.title}</span>
                <span class="num-mono text-[var(--text-muted)]">{entry.curve.label}</span>
              </div>
              <svg viewBox="0 0 300 108" class="h-28 w-full">
                <line x1="28" y1="92" x2="288" y2="92" stroke="var(--border)" stroke-width="1" />
                <line x1="28" y1="14" x2="28" y2="92" stroke="var(--border)" stroke-width="1" />
                {#if pathD}
                  <path d={pathD} fill="none" stroke="var(--accent)" stroke-width="2" />
                {/if}
                {#each entry.curve.pointXKev as pxVal, idx (idx)}
                  {@const cx = 28 + ((pxVal - minX) / spanX) * 260}
                  {@const cy = 92 - ((entry.curve.pointY[idx] - minY) / spanY) * 78}
                  <circle cx={cx} cy={cy} r="3" fill="var(--success)" />
                {/each}
                <text x="28" y="104" fill="var(--text-muted)" font-size="8">{Math.round(minX)} keV</text>
                <text x="288" y="104" text-anchor="end" fill="var(--text-muted)" font-size="8">{Math.round(maxX)} keV</text>
                <text x="24" y="18" text-anchor="end" fill="var(--text-muted)" font-size="8">{maxY.toPrecision(2)}</text>
              </svg>
            </div>
          {/each}
        </div>
      {/if}

      <!-- Remark -->
      <div class="space-y-1">
        <label for="inst-remark" class="text-xs font-medium text-[var(--text-muted)]">
          Remark
        </label>
        <textarea
          id="inst-remark"
          rows={2}
          bind:value={remark}
          disabled={saving}
          placeholder="Calibration notes, owner, or detector details…"
          class="w-full rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 py-2 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
        ></textarea>
      </div>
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
        onclick={saveInstrument}
        class="flex min-h-[44px] items-center justify-center gap-2 rounded-xl bg-[var(--accent)] px-5 text-sm font-semibold text-slate-950 transition-colors hover:bg-[var(--accent-hover)] disabled:opacity-50"
      >
        {#if saving}
          <Loader2 class="h-4 w-4 animate-spin" />
          <span>Saving…</span>
        {:else}
          <Check class="h-4 w-4" />
          <span>{isEditing ? 'Save Changes' : 'Create Instrument'}</span>
        {/if}
      </button>
    </div>
  </div>
</div>
