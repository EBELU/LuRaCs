<script lang="ts">
  import { Minus, Plus } from '@lucide/svelte';

  interface Props {
    value: number;
    min?: number;
    max?: number;
    step?: number;
    precision?: number;
    unit?: string;
    label?: string;
    disabled?: boolean;
    onchange?: (value: number) => void;
  }

  let {
    value = $bindable(0),
    min = -Infinity,
    max = Infinity,
    step = 1,
    precision,
    unit = '',
    label = '',
    disabled = false,
    onchange,
  }: Props = $props();

  let draft = $state('');
  let editing = $state(false);

  let holdDelayTimer: ReturnType<typeof setTimeout> | null = null;
  let holdRepeatTimer: ReturnType<typeof setInterval> | null = null;

  const inferredPrecision = $derived.by(() => {
    if (precision !== undefined) return precision;
    const stepStr = step.toString();
    const dotIdx = stepStr.indexOf('.');
    return dotIdx >= 0 ? stepStr.length - dotIdx - 1 : 0;
  });

  function roundToPrecision(n: number): number {
    const factor = 10 ** inferredPrecision;
    return Math.round(n * factor) / factor;
  }

  function clamp(n: number): number {
    const clamped = Math.min(max, Math.max(min, n));
    return roundToPrecision(clamped);
  }

  function commitValue(next: number): void {
    const clamped = clamp(next);
    if (clamped !== value) {
      value = clamped;
      onchange?.(clamped);
    }
  }

  function nudge(direction: -1 | 1): void {
    if (disabled) return;
    if ((direction < 0 && value <= min) || (direction > 0 && value >= max)) {
      stopHold();
      return;
    }
    commitValue(value + direction * step);
    if (editing) {
      draft = Number.isFinite(value) ? value.toFixed(inferredPrecision) : '0';
    }
    if ((direction < 0 && value <= min) || (direction > 0 && value >= max)) {
      stopHold();
    }
  }

  function stopHold(): void {
    if (holdDelayTimer !== null) {
      clearTimeout(holdDelayTimer);
      holdDelayTimer = null;
    }
    if (holdRepeatTimer !== null) {
      clearInterval(holdRepeatTimer);
      holdRepeatTimer = null;
    }
  }

  function startHold(direction: -1 | 1, event: PointerEvent): void {
    if (disabled) return;
    event.preventDefault();
    stopHold();
    nudge(direction);
    holdDelayTimer = setTimeout(() => {
      holdRepeatTimer = setInterval(() => {
        nudge(direction);
      }, 75);
    }, 360);
  }

  function handleFocus(): void {
    editing = true;
    draft = Number.isFinite(value) ? value.toFixed(inferredPrecision) : '0';
  }

  function handleBlur(): void {
    editing = false;
    const parsed = Number.parseFloat(draft.replace(',', '.'));
    if (Number.isFinite(parsed)) {
      commitValue(parsed);
    }
  }

  function handleKeyDown(event: KeyboardEvent): void {
    if (event.key === 'Enter') {
      (event.currentTarget as HTMLInputElement).blur();
    } else if (event.key === 'ArrowUp') {
      event.preventDefault();
      nudge(1);
    } else if (event.key === 'ArrowDown') {
      event.preventDefault();
      nudge(-1);
    }
  }

  $effect(() => {
    return () => {
      stopHold();
    };
  });

  const displayValue = $derived(
    editing ? draft : Number.isFinite(value) ? value.toFixed(inferredPrecision) : '0',
  );
  const atMin = $derived(value <= min);
  const atMax = $derived(value >= max);
</script>

<svelte:window onpointerup={stopHold} onpointercancel={stopHold} />

<div class="flex flex-col gap-1">
  {#if label}
    <span class="text-xs font-medium text-[var(--text-muted)]">{label}</span>
  {/if}
  <div
    class="flex items-stretch overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--bg)] {disabled
      ? 'opacity-50'
      : ''}"
  >
    <button
      type="button"
      disabled={disabled || atMin}
      onpointerdown={(e) => startHold(-1, e)}
      onpointerup={stopHold}
      onpointerleave={stopHold}
      onpointercancel={stopHold}
      onclick={(e) => {
        // Keyboard activation fallback (pointer clicks already handled on pointerdown)
        if (e.detail === 0) nudge(-1);
      }}
      aria-label={label ? `Decrease ${label}` : 'Decrease'}
      class="flex min-h-[44px] min-w-[44px] shrink-0 items-center justify-center border-r border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] transition-colors hover:bg-[var(--border)]/50 active:bg-[var(--accent)]/20 disabled:opacity-40"
    >
      <Minus class="h-4 w-4" />
    </button>

    <div class="flex min-w-0 flex-1 items-center justify-center gap-1 px-2">
      <input
        type="text"
        inputmode="decimal"
        {disabled}
        value={displayValue}
        onfocus={handleFocus}
        onblur={handleBlur}
        oninput={(e) => (draft = e.currentTarget.value)}
        onkeydown={handleKeyDown}
        aria-label={label || 'Numeric value'}
        class="num-mono min-h-[44px] w-full min-w-0 bg-transparent text-center text-sm font-semibold text-[var(--text)] outline-none"
      />
      {#if unit}
        <span class="shrink-0 text-xs font-medium text-[var(--text-muted)]">{unit}</span>
      {/if}
    </div>

    <button
      type="button"
      disabled={disabled || atMax}
      onpointerdown={(e) => startHold(1, e)}
      onpointerup={stopHold}
      onpointerleave={stopHold}
      onpointercancel={stopHold}
      onclick={(e) => {
        if (e.detail === 0) nudge(1);
      }}
      aria-label={label ? `Increase ${label}` : 'Increase'}
      class="flex min-h-[44px] min-w-[44px] shrink-0 items-center justify-center border-l border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] transition-colors hover:bg-[var(--border)]/50 active:bg-[var(--accent)]/20 disabled:opacity-40"
    >
      <Plus class="h-4 w-4" />
    </button>
  </div>
</div>
