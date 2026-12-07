<script lang="ts">
  import type { Snippet } from 'svelte';

  export type SheetSnap = 'peek' | 'half' | 'full';

  interface Props {
    snap?: SheetSnap;
    title?: string;
    peekHeight?: number;
    halfRatio?: number;
    fullRatio?: number;
    desktopPosition?: 'right' | 'bottom';
    desktopWidth?: string;
    headerExtra?: Snippet;
    children: Snippet;
  }

  let {
    snap = $bindable<SheetSnap>('peek'),
    title = '',
    peekHeight = 64,
    halfRatio = 0.45,
    fullRatio = 0.85,
    desktopPosition = 'right',
    desktopWidth = '340px',
    headerExtra,
    children,
  }: Props = $props();

  let sheetEl = $state<HTMLElement | null>(null);
  let viewportHeight = $state(typeof window !== 'undefined' ? window.innerHeight : 800);
  let containerHeight = $state<number | null>(null);
  let dragging = $state(false);
  let dragHeightPx = $state<number | null>(null);
  let animateSnap = $state(false);
  let lastSnap: SheetSnap = snap;
  let snapAnimTimer: ReturnType<typeof setTimeout> | null = null;

  function triggerSnapAnimation(): void {
    animateSnap = true;
    if (snapAnimTimer !== null) {
      clearTimeout(snapAnimTimer);
    }
    snapAnimTimer = setTimeout(() => {
      animateSnap = false;
      snapAnimTimer = null;
    }, 220);
  }

  $effect(() => {
    const nextSnap = snap;
    if (nextSnap !== lastSnap) {
      lastSnap = nextSnap;
      triggerSnapAnimation();
    }
  });

  $effect(() => {
    const parent = sheetEl?.parentElement;
    if (!parent || typeof ResizeObserver === 'undefined') return;
    const update = () => {
      if (parent.clientHeight > 0 && parent.clientHeight !== containerHeight) {
        // Never animate height during container resizes (e.g. soft keyboard open/close),
        // otherwise the sheet momentarily retains its tall pre-keyboard height and shoots up.
        animateSnap = false;
        containerHeight = parent.clientHeight;
      }
    };
    update();
    const ro = new ResizeObserver(update);
    ro.observe(parent);
    return () => {
      ro.disconnect();
      if (snapAnimTimer !== null) {
        clearTimeout(snapAnimTimer);
        snapAnimTimer = null;
      }
    };
  });

  let dragStartY = 0;
  let dragStartHeight = 0;
  let lastY = 0;
  let lastTime = 0;
  let velocityPxPerMs = 0;

  const availableHeight = $derived(
    containerHeight ?? Math.max(240, viewportHeight - 130),
  );

  const snapHeights = $derived({
    peek: peekHeight,
    half: Math.min(availableHeight, Math.max(peekHeight + 100, Math.round(availableHeight * halfRatio))),
    full: Math.min(availableHeight, Math.max(peekHeight + 180, Math.round(availableHeight * fullRatio))),
  });

  const currentHeightPx = $derived(dragHeightPx ?? snapHeights[snap]);

  function handlePointerDown(event: PointerEvent): void {
    if ((event.target as HTMLElement | null)?.closest('button')) {
      return;
    }
    const el = event.currentTarget as HTMLElement;
    el.setPointerCapture(event.pointerId);
    dragging = true;
    dragStartY = event.clientY;
    dragStartHeight = snapHeights[snap];
    dragHeightPx = dragStartHeight;
    lastY = event.clientY;
    lastTime = performance.now();
    velocityPxPerMs = 0;
  }

  function handleHandleKeyDown(event: KeyboardEvent): void {
    const order: SheetSnap[] = ['peek', 'half', 'full'];
    const idx = order.indexOf(snap);
    if (event.key === 'ArrowUp' && idx < order.length - 1) {
      event.preventDefault();
      snap = order[idx + 1];
    } else if (event.key === 'ArrowDown' && idx > 0) {
      event.preventDefault();
      snap = order[idx - 1];
    }
  }

  function handlePointerMove(event: PointerEvent): void {
    if (!dragging) return;
    const now = performance.now();
    const dt = Math.max(1, now - lastTime);
    // Positive velocity = dragging upwards (expanding sheet)
    velocityPxPerMs = (lastY - event.clientY) / dt;
    lastY = event.clientY;
    lastTime = now;

    const deltaUp = dragStartY - event.clientY;
    const clamped = Math.min(
      snapHeights.full + 24,
      Math.max(snapHeights.peek - 12, dragStartHeight + deltaUp),
    );
    dragHeightPx = clamped;
  }

  function finishDrag(event: PointerEvent): void {
    if (!dragging) return;
    const el = event.currentTarget as HTMLElement;
    if (el.hasPointerCapture(event.pointerId)) {
      el.releasePointerCapture(event.pointerId);
    }
    const finalHeight = dragHeightPx ?? snapHeights[snap];
    dragging = false;
    dragHeightPx = null;
    triggerSnapAnimation();

    // Velocity-aware snap selection
    const order: SheetSnap[] = ['peek', 'half', 'full'];
    const currentIdx = order.indexOf(snap);
    if (velocityPxPerMs > 0.45 && currentIdx < order.length - 1) {
      snap = order[currentIdx + 1];
      return;
    }
    if (velocityPxPerMs < -0.45 && currentIdx > 0) {
      snap = order[currentIdx - 1];
      return;
    }

    // Nearest snap point
    let best: SheetSnap = 'peek';
    let bestDist = Infinity;
    for (const candidate of order) {
      const dist = Math.abs(finalHeight - snapHeights[candidate]);
      if (dist < bestDist) {
        bestDist = dist;
        best = candidate;
      }
    }
    snap = best;
  }
</script>

<svelte:window bind:innerHeight={viewportHeight} />

<!-- Phone (< 768px): pointer-captured 3-snap bottom sheet -->
<section
  bind:this={sheetEl}
  aria-label={title || 'Details sheet'}
  style="height: {currentHeightPx}px;"
  class="flex max-h-full shrink-0 flex-col overflow-hidden rounded-t-2xl border-t border-[var(--border)] bg-[var(--surface)] shadow-[0_-8px_24px_rgba(0,0,0,0.35)] md:hidden {animateSnap &&
  !dragging
    ? 'transition-[height] duration-200 ease-out'
    : ''}"
>
  <!-- Dedicated drag handle strip (touch-none only here so header tabs pan horizontally) -->
  <div
    role="slider"
    tabindex="0"
    aria-label="Resize sheet"
    aria-orientation="vertical"
    aria-valuemin={0}
    aria-valuemax={2}
    aria-valuenow={snap === 'peek' ? 0 : snap === 'half' ? 1 : 2}
    aria-valuetext={snap}
    onkeydown={handleHandleKeyDown}
    onpointerdown={handlePointerDown}
    onpointermove={handlePointerMove}
    onpointerup={finishDrag}
    onpointercancel={finishDrag}
    class="flex shrink-0 cursor-grab touch-none select-none flex-col items-center pt-2 pb-1.5 active:cursor-grabbing"
  >
    <div class="h-1.5 w-10 rounded-full bg-[var(--border)]"></div>
  </div>

  <!-- Header row with title, tabs, and snap controls -->
  <div class="flex shrink-0 items-center justify-between gap-1.5 border-b border-[var(--border)]/70 px-2.5 pb-2">
    <div class="flex min-w-0 flex-1 items-center gap-1.5 overflow-x-auto">
      {#if title && !headerExtra}
        <h2 class="truncate text-xs font-semibold tracking-wide text-[var(--text)] uppercase">
          {title}
        </h2>
      {:else if title}
        <h2 class="hidden shrink-0 text-xs font-semibold tracking-wide text-[var(--text)] uppercase sm:inline">
          {title}
        </h2>
      {/if}
      {#if headerExtra}
        {@render headerExtra()}
      {/if}
    </div>

    <!-- Quick snap buttons -->
    <div class="flex shrink-0 items-center gap-0.5">
      {#each ['peek', 'half', 'full'] as const as level (level)}
        <button
          type="button"
          onclick={() => (snap = level)}
          class="min-h-[28px] rounded-md px-1.5 text-[10px] font-medium capitalize transition-colors {snap ===
          level
            ? 'bg-[var(--accent)]/20 text-[var(--accent)]'
            : 'text-[var(--text-muted)] hover:bg-[var(--surface-raised)]'}"
        >
          {level}
        </button>
      {/each}
    </div>
  </div>

  <!-- Scrollable body -->
  <div class="scroll-smooth-touch min-h-0 flex-1 overflow-y-auto p-3">
    {@render children()}
  </div>
</section>

<!-- Tablet / Landscape (>= 768px): clean side or bottom split container -->
<aside
  aria-label={title || 'Details panel'}
  style={desktopPosition === 'right' ? `width: ${desktopWidth};` : undefined}
  class="hidden shrink-0 flex-col overflow-hidden bg-[var(--surface)] md:flex {desktopPosition ===
  'right'
    ? 'border-l border-[var(--border)]'
    : 'max-h-[42%] border-t border-[var(--border)]'}"
>
  {#if title || headerExtra}
    <div
      class="flex min-h-[44px] shrink-0 items-center justify-between gap-2 border-b border-[var(--border)] px-3.5 py-2"
    >
      {#if title}
        <h2 class="truncate text-xs font-semibold tracking-wide text-[var(--text)] uppercase">
          {title}
        </h2>
      {/if}
      {#if headerExtra}
        {@render headerExtra()}
      {/if}
    </div>
  {/if}
  <div class="scroll-smooth-touch min-h-0 flex-1 overflow-y-auto p-3.5">
    {@render children()}
  </div>
</aside>
