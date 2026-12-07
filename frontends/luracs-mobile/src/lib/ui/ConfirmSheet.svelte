<script lang="ts">
  import { AlertTriangle, CheckCircle2, Info, Usb, X } from '@lucide/svelte';
  import { appStore, devicesStore } from '$lib/stores';

  let connectingUsb = $state(false);

  async function connectBannerDevice(): Promise<void> {
    const banner = appStore.usbBanner;
    if (!banner || connectingUsb) return;
    connectingUsb = true;
    try {
      await devicesStore.connectUsb({
        vendorId: banner.vendorId,
        productId: banner.productId,
        deviceName: banner.deviceName,
        productName: banner.productName,
        kind: null,
      });
      appStore.dismissUsbBanner();
      appStore.pushToast(
        `Connecting to ${banner.productName ?? banner.deviceName}…`,
        'success',
        'USB OTG',
      );
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'USB connection failed',
        'error',
        'USB OTG',
      );
    } finally {
      connectingUsb = false;
    }
  }

  function handleWindowKeyDown(event: KeyboardEvent): void {
    if (event.key === 'Escape' && appStore.confirmModal) {
      event.preventDefault();
      event.stopImmediatePropagation();
      appStore.resolveConfirm(false);
    }
  }

  function formatHexId(id: number): string {
    return id.toString(16).toUpperCase().padStart(4, '0');
  }
</script>

<svelte:window onkeydown={handleWindowKeyDown} />

<!-- USB-OTG plug-in one-tap connect banner -->
{#if appStore.usbBanner}
  {@const banner = appStore.usbBanner}
  <div
    role="status"
    class="safe-x fixed top-[calc(58px+var(--sat))] right-0 left-0 z-40 mx-auto max-w-xl px-3"
  >
    <div
      class="flex items-center justify-between gap-3 rounded-2xl border border-[var(--accent)]/50 bg-[var(--surface)]/95 p-3 shadow-2xl backdrop-blur-md"
    >
      <div class="flex min-w-0 items-center gap-3">
        <div
          class="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-[var(--accent)]/15 text-[var(--accent)]"
        >
          <Usb class="h-5 w-5" />
        </div>
        <div class="min-w-0">
          <p class="truncate text-sm font-semibold text-[var(--text)]">
            {banner.productName ?? banner.deviceName}
          </p>
          <p class="num-mono truncate text-xs text-[var(--text-muted)]">
            USB {formatHexId(banner.vendorId)}:{formatHexId(banner.productId)}
            {banner.isSupportedDetector ? ' · Supported detector' : ''}
          </p>
        </div>
      </div>

      <div class="flex shrink-0 items-center gap-1.5">
        <button
          type="button"
          onclick={connectBannerDevice}
          disabled={connectingUsb}
          class="min-h-[44px] rounded-xl bg-[var(--accent)] px-3.5 text-xs font-semibold text-slate-950 transition-opacity hover:opacity-90 disabled:opacity-50"
        >
          {connectingUsb ? 'Connecting…' : 'Connect'}
        </button>
        <button
          type="button"
          onclick={() => appStore.dismissUsbBanner()}
          aria-label="Dismiss USB notification"
          class="flex min-h-[44px] min-w-[44px] items-center justify-center rounded-xl text-[var(--text-muted)] hover:bg-[var(--surface-raised)] hover:text-[var(--text)]"
        >
          <X class="h-4 w-4" />
        </button>
      </div>
    </div>
  </div>
{/if}

<!-- Non-interactive 3-toast stack -->
{#if appStore.toasts.length > 0}
  <div
    aria-live="polite"
    class="pointer-events-none fixed right-3 bottom-[calc(68px+var(--sab))] left-3 z-50 mx-auto flex max-w-md flex-col gap-2 md:right-4 md:bottom-4 md:left-auto"
  >
    {#each appStore.toasts as toast (toast.id)}
      <div
        class="flex items-start gap-2.5 rounded-xl border px-3.5 py-2.5 text-sm shadow-xl backdrop-blur-md {toast.kind ===
        'error'
          ? 'border-[var(--error)]/50 bg-[var(--surface)]/95 text-[var(--text)]'
          : toast.kind === 'warning'
            ? 'border-[var(--warning)]/50 bg-[var(--surface)]/95 text-[var(--text)]'
            : toast.kind === 'success'
              ? 'border-[var(--success)]/50 bg-[var(--surface)]/95 text-[var(--text)]'
              : 'border-[var(--border)] bg-[var(--surface)]/95 text-[var(--text)]'}"
      >
        {#if toast.kind === 'error'}
          <AlertTriangle class="mt-0.5 h-4 w-4 shrink-0 text-[var(--error)]" />
        {:else if toast.kind === 'warning'}
          <AlertTriangle class="mt-0.5 h-4 w-4 shrink-0 text-[var(--warning)]" />
        {:else if toast.kind === 'success'}
          <CheckCircle2 class="mt-0.5 h-4 w-4 shrink-0 text-[var(--success)]" />
        {:else}
          <Info class="mt-0.5 h-4 w-4 shrink-0 text-[var(--accent)]" />
        {/if}

        <div class="min-w-0 flex-1">
          {#if toast.title}
            <p class="text-xs font-semibold text-[var(--text)]">{toast.title}</p>
          {/if}
          <p class="text-xs leading-snug text-[var(--text-muted)]">{toast.message}</p>
        </div>
      </div>
    {/each}
  </div>
{/if}

<!-- Confirm modal sheet -->
{#if appStore.confirmModal}
  {@const modal = appStore.confirmModal}
  <div
    role="dialog"
    aria-modal="true"
    aria-labelledby="confirm-sheet-title"
    class="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4 backdrop-blur-xs"
  >
    <button
      type="button"
      aria-label="Cancel confirmation"
      onclick={() => appStore.resolveConfirm(false)}
      class="fixed inset-0 cursor-default"
    ></button>

    <div
      class="relative z-10 w-full max-w-sm rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-5 shadow-2xl"
    >
      <div class="mb-4 flex items-start gap-3">
        {#if modal.destructive}
          <div
            class="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-[var(--error)]/15 text-[var(--error)]"
          >
            <AlertTriangle class="h-5 w-5" />
          </div>
        {/if}
        <div class="min-w-0 flex-1">
          <h2 id="confirm-sheet-title" class="text-base font-semibold text-[var(--text)]">
            {modal.title}
          </h2>
          <p class="mt-1 text-sm leading-relaxed text-[var(--text-muted)]">{modal.message}</p>
        </div>
      </div>

      <div class="grid grid-cols-2 gap-2.5">
        <button
          type="button"
          onclick={() => appStore.resolveConfirm(false)}
          class="min-h-[44px] rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] px-4 text-sm font-semibold text-[var(--text)] transition-colors hover:border-[var(--text-muted)]"
        >
          {modal.cancelLabel}
        </button>
        <button
          type="button"
          onclick={() => appStore.resolveConfirm(true)}
          class="min-h-[44px] rounded-xl px-4 text-sm font-semibold transition-opacity hover:opacity-90 {modal.destructive
            ? 'bg-[var(--error)] text-slate-950'
            : 'bg-[var(--accent)] text-slate-950'}"
        >
          {modal.confirmLabel}
        </button>
      </div>
    </div>
  </div>
{/if}
