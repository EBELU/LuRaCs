<script lang="ts">
  import {
    Battery,
    Bluetooth,
    ChevronDown,
    ChevronUp,
    Cpu,
    Loader2,
    Navigation,
    Play,
    Power,
    Radio,
    RefreshCw,
    RotateCcw,
    SlidersHorizontal,
    Square,
    Thermometer,
    Usb,
    Wifi,
    X,
    Zap,
  } from '@lucide/svelte';
  import type { BleDeviceSummary, DetectorRowDto, UsbDeviceSummary } from '$lib/bridge';
  import { appStore, devicesStore, mapStore } from '$lib/stores';
  import { NumericStepper } from '$lib/ui';

  type AddTab = 'ble' | 'usb' | 'network' | 'gps';

  const BLE_KINDS = ['Auto', 'RadiaCode', 'RaySID'] as const;
  const USB_KINDS = ['Auto', 'RadiaCode', 'digiBASE', 'digiBASE-RH', 'digiDART'] as const;
  const NETWORK_KINDS = ['Detective-X', 'IdentiFINDER'] as const;

  let activeAddTab = $state<AddTab>('ble');
  let bleKind = $state<(typeof BLE_KINDS)[number]>('Auto');
  let usbKind = $state<(typeof USB_KINDS)[number]>('Auto');
  let networkKind = $state<(typeof NETWORK_KINDS)[number]>('Detective-X');
  let networkAddress = $state('192.168.1.100:5000');
  let networkUseGps = $state(false);

  let usbGpsPort = $state('/dev/ttyUSB0');
  let usbGpsBaud = $state(9600);

  let busyKey = $state<string | null>(null);
  let expandedHv = $state<Record<string, boolean>>({});
  let hvEnabledByDevice = $state<Record<string, boolean>>({});

  const isOpen = $derived(appStore.activeSheet === 'connections');

  function formatConnectionBadge(connectionType: string): 'BLE' | 'USB' | 'TCP' | 'Mock' {
    const lower = connectionType.toLowerCase();
    if (lower.includes('ble') || lower.includes('blue')) return 'BLE';
    if (lower.includes('usb')) return 'USB';
    if (lower.includes('tcp') || lower.includes('net') || lower.includes('ip')) return 'TCP';
    return 'Mock';
  }

  function formatHexId(id: number): string {
    return id.toString(16).toUpperCase().padStart(4, '0');
  }

  function isHvOn(det: DetectorRowDto): boolean {
    if (det.name in hvEnabledByDevice) {
      return hvEnabledByDevice[det.name];
    }
    return (det.status?.voltage ?? 0) > 50 || (det.status?.desiredVoltage ?? 0) > 50;
  }

  function toggleHvPanel(name: string): void {
    expandedHv = { ...expandedHv, [name]: !expandedHv[name] };
  }

  async function runBusy(key: string, fn: () => Promise<void>, errorTitle: string): Promise<void> {
    if (busyKey !== null) return;
    busyKey = key;
    try {
      await fn();
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Operation failed',
        'error',
        errorTitle,
      );
    } finally {
      busyKey = null;
    }
  }

  async function toggleDeviceAcq(det: DetectorRowDto): Promise<void> {
    await runBusy(
      `acq:${det.name}`,
      async () => {
        await devicesStore.sendCommand(det.name, {
          action: det.acquiring ? 'stopAcquisition' : 'startAcquisition',
        });
      },
      det.name,
    );
  }

  async function resetDeviceSpectrum(det: DetectorRowDto): Promise<void> {
    await runBusy(
      `reset:${det.name}`,
      async () => {
        await devicesStore.sendCommand(det.name, { action: 'resetSpectrum' });
        appStore.pushToast(`Reset spectrum for ${det.name}`, 'info', 'Detector');
      },
      det.name,
    );
  }

  async function disconnectDetector(det: DetectorRowDto): Promise<void> {
    const confirmed = await appStore.confirm({
      title: `Disconnect ${det.name}?`,
      message: `This will close the active ${formatConnectionBadge(det.connectionType)} session for ${det.model}.`,
      confirmLabel: 'Disconnect',
      cancelLabel: 'Cancel',
      destructive: true,
    });
    if (!confirmed) return;
    await runBusy(
      `disconnect:${det.name}`,
      async () => {
        await devicesStore.disconnect(det.name, false);
        appStore.pushToast(`Disconnected ${det.name}`, 'info', 'Detector');
      },
      det.name,
    );
  }

  async function toggleHvEnabled(det: DetectorRowDto): Promise<void> {
    const next = !isHvOn(det);
    hvEnabledByDevice = { ...hvEnabledByDevice, [det.name]: next };
    try {
      await devicesStore.sendCommand(det.name, { action: 'setHvEnabled', enabled: next });
    } catch (err) {
      hvEnabledByDevice = { ...hvEnabledByDevice, [det.name]: !next };
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to toggle HV',
        'error',
        det.name,
      );
    }
  }

  async function sendHvParam(
    det: DetectorRowDto,
    command:
      | { action: 'setHv'; volts: number }
      | { action: 'setFineGain'; value: number }
      | { action: 'setLld'; value: number }
      | { action: 'setUld'; value: number },
  ): Promise<void> {
    try {
      await devicesStore.sendCommand(det.name, command);
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to update detector parameter',
        'error',
        det.name,
      );
    }
  }

  async function handleScanBle(): Promise<void> {
    try {
      const list = await devicesStore.scanBle(3500);
      if (list.length === 0) {
        appStore.pushToast('No BLE detectors found nearby', 'info', 'Bluetooth');
      }
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'BLE scan failed',
        'error',
        'Bluetooth',
      );
    }
  }

  async function handleConnectBle(dev: BleDeviceSummary): Promise<void> {
    await runBusy(
      `ble:${dev.address}`,
      async () => {
        await devicesStore.connectBle({
          name: dev.name,
          address: dev.address,
          kind: bleKind === 'Auto' ? null : bleKind,
        });
        appStore.pushToast(`Connected ${dev.name ?? dev.address}`, 'success', 'Bluetooth');
      },
      'Bluetooth',
    );
  }

  async function handleRefreshUsb(): Promise<void> {
    try {
      const list = await devicesStore.refreshUsb();
      if (list.length === 0) {
        appStore.pushToast('No USB OTG devices detected', 'info', 'USB OTG');
      }
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'USB scan failed',
        'error',
        'USB OTG',
      );
    }
  }

  async function handleConnectUsb(dev: UsbDeviceSummary): Promise<void> {
    await runBusy(
      `usb:${dev.device_name}`,
      async () => {
        await devicesStore.connectUsb({
          vendorId: dev.vendor_id,
          productId: dev.product_id,
          deviceName: dev.device_name,
          productName: dev.product_name,
          kind: usbKind === 'Auto' ? null : usbKind,
        });
        appStore.pushToast(
          `Connected ${dev.product_name ?? dev.device_name}`,
          'success',
          'USB OTG',
        );
      },
      'USB OTG',
    );
  }

  async function handleConnectNetwork(): Promise<void> {
    const addr = networkAddress.trim();
    if (!addr) {
      appStore.pushToast('Enter a host:port address first', 'warning', 'Network');
      return;
    }
    await runBusy(
      'net:connect',
      async () => {
        await devicesStore.connectNetwork({
          address: addr,
          kind: networkKind,
          useGps: networkUseGps,
        });
        appStore.pushToast(`Connected ${networkKind} at ${addr}`, 'success', 'Network');
      },
      'Network',
    );
  }

  async function handleTogglePhoneGps(): Promise<void> {
    await runBusy(
      'gps:phone',
      async () => {
        if (mapStore.androidGpsActive || mapStore.gpsConnected) {
          await mapStore.stopGps();
          appStore.pushToast('GPS stopped', 'info', 'GPS');
        } else {
          await mapStore.startAndroidGps();
          appStore.pushToast('Phone GPS started', 'success', 'GPS');
        }
      },
      'GPS',
    );
  }

  async function handleMockGps(): Promise<void> {
    await runBusy(
      'gps:mock',
      async () => {
        await mapStore.connectMockGps();
        appStore.pushToast('Mock GPS stream active', 'success', 'GPS');
      },
      'GPS',
    );
  }

  async function handleUsbSerialGps(): Promise<void> {
    const port = usbGpsPort.trim();
    if (!port) {
      appStore.pushToast('Enter a serial port path', 'warning', 'GPS');
      return;
    }
    await runBusy(
      'gps:serial',
      async () => {
        await mapStore.connectUsbSerialGps(port, usbGpsBaud);
        appStore.pushToast(`Connected USB-Serial GPS on ${port}`, 'success', 'GPS');
      },
      'GPS',
    );
  }

  async function handleAddMockDetector(): Promise<void> {
    await runBusy(
      'mock:detector',
      async () => {
        await devicesStore.connectMock();
        appStore.pushToast('Added mock detector', 'success', 'Detector');
      },
      'Mock Detector',
    );
  }

  function handleWindowKeyDown(event: KeyboardEvent): void {
    if (isOpen && event.key === 'Escape' && !appStore.confirmModal) {
      appStore.closeSheet();
    }
  }
</script>

<svelte:window onkeydown={handleWindowKeyDown} />

{#if isOpen}
  <div
    role="dialog"
    aria-modal="true"
    aria-labelledby="connections-sheet-title"
    class="fixed inset-0 z-40 flex justify-end bg-black/60 backdrop-blur-xs"
  >
    <!-- Backdrop dismiss -->
    <button
      type="button"
      aria-label="Close connections drawer"
      onclick={() => appStore.closeSheet()}
      class="fixed inset-0 cursor-default"
    ></button>

    <!-- Full-height drawer on mobile & right sheet on tablet -->
    <div
      class="relative z-10 flex h-full w-full max-w-xl flex-col bg-[var(--bg)] shadow-2xl md:border-l md:border-[var(--border)]"
    >
      <!-- Header -->
      <div
        class="safe-top flex shrink-0 items-center justify-between gap-3 border-b border-[var(--border)] bg-[var(--surface)] px-4 py-2.5"
      >
        <div class="flex items-center gap-2.5">
          <div
            class="flex h-9 w-9 items-center justify-center rounded-xl bg-[var(--accent)]/15 text-[var(--accent)]"
          >
            <Radio class="h-5 w-5" />
          </div>
          <div>
            <h2 id="connections-sheet-title" class="text-base font-semibold text-[var(--text)]">
              Connections & Detectors
            </h2>
            <p class="text-xs text-[var(--text-muted)]">
              {devicesStore.connectedCount} connected · GPS {mapStore.gpsConnected
                ? 'Active'
                : 'Off'}
            </p>
          </div>
        </div>

        <button
          type="button"
          onclick={() => appStore.closeSheet()}
          aria-label="Close"
          class="flex min-h-[44px] min-w-[44px] items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] hover:border-[var(--accent)]/60"
        >
          <X class="h-5 w-5" />
        </button>
      </div>

      <!-- Scrollable body -->
      <div class="scroll-smooth-touch safe-bottom min-h-0 flex-1 space-y-5 overflow-y-auto p-4">
        <!-- Section 1: Connected Detectors -->
        <section aria-labelledby="connected-detectors-heading" class="space-y-3">
          <div class="flex items-center justify-between">
            <h3
              id="connected-detectors-heading"
              class="text-xs font-semibold tracking-wider text-[var(--text-muted)] uppercase"
            >
              Connected Detectors ({devicesStore.detectors.length})
            </h3>
            {#if devicesStore.detectors.length > 0}
              <button
                type="button"
                onclick={handleAddMockDetector}
                disabled={busyKey !== null}
                class="min-h-[36px] rounded-lg px-2.5 text-xs font-medium text-[var(--accent)] hover:bg-[var(--surface-raised)] disabled:opacity-50"
              >
                + Mock
              </button>
            {/if}
          </div>

          {#if devicesStore.detectors.length === 0}
            <div
              class="rounded-2xl border border-dashed border-[var(--border)] bg-[var(--surface)]/60 p-5 text-center"
            >
              <p class="text-sm font-medium text-[var(--text)]">No detectors connected</p>
              <p class="mt-1 text-xs text-[var(--text-muted)]">
                Scan BLE, plug in a USB-OTG detector, connect over TCP, or add a mock detector
                below.
              </p>
              <button
                type="button"
                onclick={handleAddMockDetector}
                disabled={busyKey !== null}
                class="mt-3 inline-flex min-h-[44px] items-center gap-2 rounded-xl bg-[var(--accent)] px-4 text-sm font-semibold text-slate-950 transition-opacity hover:opacity-90 disabled:opacity-50"
              >
                <Cpu class="h-4 w-4" />
                <span>Add Mock Detector</span>
              </button>
            </div>
          {:else}
            <div class="space-y-3">
              {#each devicesStore.detectors as det (det.name)}
                {@const connBadge = formatConnectionBadge(det.connectionType)}
                {@const hvOpen = Boolean(expandedHv[det.name])}
                {@const hvOn = isHvOn(det)}
                <article
                  class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5 shadow-sm"
                >
                  <!-- Top row: identity & state -->
                  <div class="flex items-start justify-between gap-2">
                    <div class="min-w-0">
                      <div class="flex flex-wrap items-center gap-2">
                        <h4 class="truncate text-sm font-semibold text-[var(--text)]">
                          {det.name}
                        </h4>
                        <span
                          class="rounded-md border border-[var(--border)] bg-[var(--surface-raised)] px-1.5 py-0.5 text-[10px] font-bold tracking-wide text-[var(--accent)] uppercase"
                        >
                          {connBadge}
                        </span>
                      </div>
                      <p class="mt-0.5 truncate text-xs text-[var(--text-muted)]">
                        {det.model} · {det.channels} ch
                      </p>
                    </div>

                    <span
                      class="inline-flex shrink-0 items-center gap-1.5 rounded-full px-2.5 py-1 text-[11px] font-semibold {det.acquiring
                        ? 'bg-emerald-500/15 text-emerald-300'
                        : det.state.toLowerCase().includes('err')
                          ? 'bg-[var(--error)]/15 text-[var(--error)]'
                          : 'bg-[var(--surface-raised)] text-[var(--text-muted)]'}"
                    >
                      <span
                        class="h-1.5 w-1.5 rounded-full {det.acquiring
                          ? 'bg-emerald-400 animate-pulse'
                          : det.state.toLowerCase().includes('err')
                            ? 'bg-[var(--error)]'
                            : 'bg-[var(--text-muted)]'}"
                      ></span>
                      <span>{det.state}</span>
                    </span>
                  </div>

                  <!-- Telemetry strip -->
                  <div
                    class="mt-3 grid grid-cols-2 gap-2 rounded-xl bg-[var(--bg)]/80 p-2.5 text-xs sm:grid-cols-4"
                  >
                    <div>
                      <span class="block text-[10px] text-[var(--text-muted)]">Count Rate</span>
                      <span class="num-mono font-semibold text-[var(--text)]">
                        {det.realTime ? `${det.realTime.cps.toFixed(1)} cps` : '—'}
                      </span>
                    </div>
                    <div>
                      <span class="block text-[10px] text-[var(--text-muted)]">Battery</span>
                      <span class="num-mono inline-flex items-center gap-1 font-semibold text-[var(--text)]">
                        <Battery class="h-3.5 w-3.5 text-[var(--text-muted)]" />
                        {det.status?.battery !== null && det.status?.battery !== undefined
                          ? `${Math.round(det.status.battery)}%`
                          : '—'}
                        {#if det.status?.charging}
                          <Zap class="h-3.5 w-3.5 text-[var(--warning)]" />
                        {/if}
                      </span>
                    </div>
                    <div>
                      <span class="block text-[10px] text-[var(--text-muted)]">Temp</span>
                      <span class="num-mono inline-flex items-center gap-1 font-semibold text-[var(--text)]">
                        <Thermometer class="h-3.5 w-3.5 text-[var(--text-muted)]" />
                        {det.status?.temperature !== null && det.status?.temperature !== undefined
                          ? `${det.status.temperature.toFixed(1)} °C`
                          : '—'}
                      </span>
                    </div>
                    <div>
                      <span class="block text-[10px] text-[var(--text-muted)]">HV</span>
                      <span class="num-mono font-semibold text-[var(--text)]">
                        {det.status?.voltage !== null && det.status?.voltage !== undefined
                          ? `${Math.round(det.status.voltage)} V`
                          : '—'}
                      </span>
                    </div>
                  </div>

                  <!-- Quick actions -->
                  <div class="mt-3 flex flex-wrap items-center gap-2">
                    <button
                      type="button"
                      onclick={() => toggleDeviceAcq(det)}
                      disabled={busyKey === `acq:${det.name}`}
                      class="inline-flex min-h-[44px] flex-1 items-center justify-center gap-1.5 rounded-xl border px-3 text-xs font-semibold transition-colors disabled:opacity-50 {det.acquiring
                        ? 'border-emerald-400/50 bg-emerald-500/15 text-emerald-300'
                        : 'border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] hover:border-[var(--accent)]/60'}"
                    >
                      {#if det.acquiring}
                        <Square class="h-3.5 w-3.5 fill-current" />
                        <span>Stop</span>
                      {:else}
                        <Play class="h-3.5 w-3.5 fill-current" />
                        <span>Start</span>
                      {/if}
                    </button>

                    <button
                      type="button"
                      onclick={() => resetDeviceSpectrum(det)}
                      disabled={busyKey === `reset:${det.name}`}
                      class="inline-flex min-h-[44px] items-center justify-center gap-1.5 rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] px-3.5 text-xs font-semibold text-[var(--text)] hover:border-[var(--accent)]/60 disabled:opacity-50"
                    >
                      <RotateCcw class="h-3.5 w-3.5" />
                      <span>Reset</span>
                    </button>

                    <button
                      type="button"
                      onclick={() => disconnectDetector(det)}
                      disabled={busyKey === `disconnect:${det.name}`}
                      class="inline-flex min-h-[44px] items-center justify-center gap-1.5 rounded-xl border border-[var(--error)]/40 bg-[var(--error)]/10 px-3.5 text-xs font-semibold text-[var(--error)] hover:bg-[var(--error)]/20 disabled:opacity-50"
                    >
                      <Power class="h-3.5 w-3.5" />
                      <span>Disconnect</span>
                    </button>
                  </div>

                  <!-- Expandable HV & Amp Controls accordion -->
                  {#if det.capabilities.supportsHvAndAmp}
                    <div class="mt-3 border-t border-[var(--border)]/70 pt-2.5">
                      <button
                        type="button"
                        onclick={() => toggleHvPanel(det.name)}
                        aria-expanded={hvOpen}
                        class="flex min-h-[44px] w-full items-center justify-between rounded-xl px-2.5 text-xs font-semibold text-[var(--text)] transition-colors hover:bg-[var(--surface-raised)]"
                      >
                        <span class="inline-flex items-center gap-2">
                          <SlidersHorizontal class="h-4 w-4 text-[var(--accent)]" />
                          <span>HV &amp; Amp Controls</span>
                        </span>
                        {#if hvOpen}
                          <ChevronUp class="h-4 w-4 text-[var(--text-muted)]" />
                        {:else}
                          <ChevronDown class="h-4 w-4 text-[var(--text-muted)]" />
                        {/if}
                      </button>

                      {#if hvOpen}
                        <div class="mt-2.5 space-y-3 rounded-xl bg-[var(--bg)]/70 p-3">
                          <!-- HV Enabled toggle -->
                          <div class="flex items-center justify-between gap-3">
                            <div>
                              <p class="text-xs font-semibold text-[var(--text)]">HV Enabled</p>
                              <p class="text-[11px] text-[var(--text-muted)]">
                                High-voltage bias supply
                              </p>
                            </div>
                            <button
                              type="button"
                              role="switch"
                              aria-checked={hvOn}
                              onclick={() => toggleHvEnabled(det)}
                              class="relative inline-flex min-h-[44px] min-w-[76px] items-center justify-center rounded-xl border px-3 text-xs font-bold transition-colors {hvOn
                                ? 'border-[var(--warning)]/60 bg-[var(--warning)]/20 text-[var(--warning)]'
                                : 'border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text-muted)]'}"
                            >
                              {hvOn ? 'HV ON' : 'HV OFF'}
                            </button>
                          </div>

                          <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
                            <NumericStepper
                              label="HV Target"
                              unit="V"
                              value={det.status?.desiredVoltage ?? det.status?.voltage ?? 750}
                              min={0}
                              max={1500}
                              step={10}
                              precision={0}
                              onchange={(volts) => sendHvParam(det, { action: 'setHv', volts })}
                            />
                            <NumericStepper
                              label="Fine Gain"
                              value={det.status?.fineGain ?? 1.0}
                              min={0.5}
                              max={2.0}
                              step={0.01}
                              precision={3}
                              onchange={(value) =>
                                sendHvParam(det, { action: 'setFineGain', value })}
                            />
                            <NumericStepper
                              label="LLD"
                              unit="ch"
                              value={det.status?.lowerLevelDiscriminator ?? 20}
                              min={0}
                              max={Math.max(1024, det.channels)}
                              step={1}
                              precision={0}
                              onchange={(value) => sendHvParam(det, { action: 'setLld', value })}
                            />
                            <NumericStepper
                              label="ULD"
                              unit="ch"
                              value={det.status?.upperLevelDiscriminator ?? det.channels}
                              min={0}
                              max={Math.max(4096, det.channels)}
                              step={10}
                              precision={0}
                              onchange={(value) => sendHvParam(det, { action: 'setUld', value })}
                            />
                          </div>
                        </div>
                      {/if}
                    </div>
                  {/if}
                </article>
              {/each}
            </div>
          {/if}
        </section>

        <!-- Section 2: Add Device / GPS 4-tab switcher -->
        <section aria-labelledby="add-device-heading" class="space-y-3">
          <h3
            id="add-device-heading"
            class="text-xs font-semibold tracking-wider text-[var(--text-muted)] uppercase"
          >
            Add Device &amp; GPS
          </h3>

          <div
            role="tablist"
            aria-label="Connection transport"
            class="grid grid-cols-4 gap-1 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-1"
          >
            <button
              type="button"
              role="tab"
              aria-selected={activeAddTab === 'ble'}
              onclick={() => (activeAddTab = 'ble')}
              class="flex min-h-[44px] flex-col items-center justify-center gap-0.5 rounded-xl px-1 text-[11px] font-semibold transition-colors {activeAddTab ===
              'ble'
                ? 'bg-[var(--accent)]/15 text-[var(--accent)]'
                : 'text-[var(--text-muted)] hover:text-[var(--text)]'}"
            >
              <Bluetooth class="h-4 w-4" />
              <span>BLE</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={activeAddTab === 'usb'}
              onclick={() => (activeAddTab = 'usb')}
              class="flex min-h-[44px] flex-col items-center justify-center gap-0.5 rounded-xl px-1 text-[11px] font-semibold transition-colors {activeAddTab ===
              'usb'
                ? 'bg-[var(--accent)]/15 text-[var(--accent)]'
                : 'text-[var(--text-muted)] hover:text-[var(--text)]'}"
            >
              <Usb class="h-4 w-4" />
              <span>USB OTG</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={activeAddTab === 'network'}
              onclick={() => (activeAddTab = 'network')}
              class="flex min-h-[44px] flex-col items-center justify-center gap-0.5 rounded-xl px-1 text-[11px] font-semibold transition-colors {activeAddTab ===
              'network'
                ? 'bg-[var(--accent)]/15 text-[var(--accent)]'
                : 'text-[var(--text-muted)] hover:text-[var(--text)]'}"
            >
              <Wifi class="h-4 w-4" />
              <span>Network</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={activeAddTab === 'gps'}
              onclick={() => (activeAddTab = 'gps')}
              class="flex min-h-[44px] flex-col items-center justify-center gap-0.5 rounded-xl px-1 text-[11px] font-semibold transition-colors {activeAddTab ===
              'gps'
                ? 'bg-[var(--accent)]/15 text-[var(--accent)]'
                : 'text-[var(--text-muted)] hover:text-[var(--text)]'}"
            >
              <Navigation class="h-4 w-4" />
              <span>GPS</span>
            </button>
          </div>

          <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3.5">
            {#if activeAddTab === 'ble'}
              <div class="space-y-3">
                <div class="flex flex-wrap items-center gap-2">
                  <button
                    type="button"
                    onclick={handleScanBle}
                    disabled={devicesStore.scanningBle}
                    class="inline-flex min-h-[44px] flex-1 items-center justify-center gap-2 rounded-xl bg-[var(--accent)] px-4 text-sm font-semibold text-slate-950 transition-opacity hover:opacity-90 disabled:opacity-60"
                  >
                    {#if devicesStore.scanningBle}
                      <Loader2 class="h-4 w-4 animate-spin" />
                      <span>Scanning BLE…</span>
                    {:else}
                      <Bluetooth class="h-4 w-4" />
                      <span>Scan BLE</span>
                    {/if}
                  </button>

                  <select
                    bind:value={bleKind}
                    aria-label="BLE detector kind"
                    class="min-h-[44px] rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm font-medium text-[var(--text)]"
                  >
                    {#each BLE_KINDS as kind (kind)}
                      <option value={kind}>{kind}</option>
                    {/each}
                  </select>
                </div>

                {#if devicesStore.bleDevices.length === 0}
                  <p class="py-4 text-center text-xs text-[var(--text-muted)]">
                    Tap <strong>Scan BLE</strong> to discover nearby RadiaCode or RaySID detectors.
                  </p>
                {:else}
                  <ul class="space-y-2">
                    {#each devicesStore.bleDevices as dev (dev.address)}
                      <li
                        class="flex items-center justify-between gap-2 rounded-xl border border-[var(--border)] bg-[var(--bg)]/80 p-2.5"
                      >
                        <div class="min-w-0">
                          <div class="flex items-center gap-1.5">
                            {#if dev.isPriority}
                              <span
                                class="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-md bg-[var(--warning)]/20 text-xs text-[var(--warning)]"
                                title="Supported gamma detector"
                              >
                                ☢
                              </span>
                            {/if}
                            <p class="truncate text-sm font-semibold text-[var(--text)]">
                              {dev.name ?? 'Unknown BLE Device'}
                            </p>
                          </div>
                          <p class="num-mono mt-0.5 truncate text-xs text-[var(--text-muted)]">
                            {dev.address}
                            {#if dev.rssi !== null}
                              · {dev.rssi} dBm
                            {/if}
                          </p>
                        </div>
                        <button
                          type="button"
                          onclick={() => handleConnectBle(dev)}
                          disabled={busyKey === `ble:${dev.address}`}
                          class="min-h-[44px] shrink-0 rounded-xl border border-[var(--accent)]/50 bg-[var(--accent)]/15 px-3.5 text-xs font-semibold text-[var(--accent)] hover:bg-[var(--accent)]/25 disabled:opacity-50"
                        >
                          {busyKey === `ble:${dev.address}` ? 'Connecting…' : 'Connect'}
                        </button>
                      </li>
                    {/each}
                  </ul>
                {/if}
              </div>
            {:else if activeAddTab === 'usb'}
              <div class="space-y-3">
                <div class="flex flex-wrap items-center gap-2">
                  <button
                    type="button"
                    onclick={handleRefreshUsb}
                    disabled={devicesStore.scanningUsb}
                    class="inline-flex min-h-[44px] flex-1 items-center justify-center gap-2 rounded-xl bg-[var(--accent)] px-4 text-sm font-semibold text-slate-950 transition-opacity hover:opacity-90 disabled:opacity-60"
                  >
                    <RefreshCw
                      class="h-4 w-4 {devicesStore.scanningUsb ? 'animate-spin' : ''}"
                    />
                    <span>{devicesStore.scanningUsb ? 'Refreshing…' : 'Refresh USB'}</span>
                  </button>

                  <select
                    bind:value={usbKind}
                    aria-label="USB detector kind"
                    class="min-h-[44px] rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm font-medium text-[var(--text)]"
                  >
                    {#each USB_KINDS as kind (kind)}
                      <option value={kind}>{kind}</option>
                    {/each}
                  </select>
                </div>

                {#if devicesStore.usbDevices.length === 0}
                  <p class="py-4 text-center text-xs text-[var(--text-muted)]">
                    Connect a detector via USB-OTG and tap <strong>Refresh USB</strong>.
                  </p>
                {:else}
                  <ul class="space-y-2">
                    {#each devicesStore.usbDevices as dev (dev.device_name)}
                      <li
                        class="flex items-center justify-between gap-2 rounded-xl border border-[var(--border)] bg-[var(--bg)]/80 p-2.5"
                      >
                        <div class="min-w-0">
                          <p class="truncate text-sm font-semibold text-[var(--text)]">
                            {dev.product_name ?? dev.device_name}
                          </p>
                          <p class="num-mono mt-0.5 truncate text-xs text-[var(--text-muted)]">
                            VID:PID {formatHexId(dev.vendor_id)}:{formatHexId(dev.product_id)} ·
                            {dev.device_name}
                          </p>
                        </div>
                        <button
                          type="button"
                          onclick={() => handleConnectUsb(dev)}
                          disabled={busyKey === `usb:${dev.device_name}`}
                          class="min-h-[44px] shrink-0 rounded-xl border border-[var(--accent)]/50 bg-[var(--accent)]/15 px-3.5 text-xs font-semibold text-[var(--accent)] hover:bg-[var(--accent)]/25 disabled:opacity-50"
                        >
                          {busyKey === `usb:${dev.device_name}` ? 'Connecting…' : 'Connect'}
                        </button>
                      </li>
                    {/each}
                  </ul>
                {/if}
              </div>
            {:else if activeAddTab === 'network'}
              <div class="space-y-3">
                <label class="block space-y-1">
                  <span class="text-xs font-medium text-[var(--text-muted)]">
                    Address (host:port)
                  </span>
                  <input
                    type="text"
                    bind:value={networkAddress}
                    placeholder="192.168.1.100:5000"
                    class="num-mono min-h-[44px] w-full rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm text-[var(--text)] outline-none focus:border-[var(--accent)]"
                  />
                </label>

                <label class="block space-y-1">
                  <span class="text-xs font-medium text-[var(--text-muted)]">Detector Kind</span>
                  <select
                    bind:value={networkKind}
                    class="min-h-[44px] w-full rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-sm font-medium text-[var(--text)]"
                  >
                    {#each NETWORK_KINDS as kind (kind)}
                      <option value={kind}>{kind}</option>
                    {/each}
                  </select>
                </label>

                <label
                  class="flex min-h-[44px] cursor-pointer items-center gap-2.5 rounded-xl border border-[var(--border)] bg-[var(--bg)]/60 px-3"
                >
                  <input
                    type="checkbox"
                    bind:checked={networkUseGps}
                    class="h-4 w-4 accent-[var(--accent)]"
                  />
                  <span class="text-xs font-medium text-[var(--text)]">
                    Use instrument GPS stream when available
                  </span>
                </label>

                <button
                  type="button"
                  onclick={handleConnectNetwork}
                  disabled={busyKey === 'net:connect'}
                  class="inline-flex min-h-[44px] w-full items-center justify-center gap-2 rounded-xl bg-[var(--accent)] px-4 text-sm font-semibold text-slate-950 transition-opacity hover:opacity-90 disabled:opacity-50"
                >
                  <Wifi class="h-4 w-4" />
                  <span>{busyKey === 'net:connect' ? 'Connecting…' : 'Connect'}</span>
                </button>
              </div>
            {:else}
              <!-- GPS & Demo Tab -->
              <div class="space-y-3.5">
                <!-- Live fix card -->
                <div class="rounded-xl border border-[var(--border)] bg-[var(--bg)]/80 p-3">
                  <div class="mb-2 flex items-center justify-between">
                    <span class="text-xs font-semibold text-[var(--text)]">Live GPS Fix</span>
                    <span
                      class="rounded-full px-2 py-0.5 text-[11px] font-semibold {mapStore.latestFix
                        ?.valid
                        ? 'bg-[var(--success)]/15 text-[var(--success)]'
                        : mapStore.gpsConnected
                          ? 'bg-[var(--warning)]/15 text-[var(--warning)]'
                          : 'bg-[var(--surface-raised)] text-[var(--text-muted)]'}"
                    >
                      {mapStore.latestFix?.valid
                        ? mapStore.latestFix.source
                        : mapStore.gpsConnected
                          ? 'Acquiring fix…'
                          : 'Disconnected'}
                    </span>
                  </div>
                  <div class="grid grid-cols-2 gap-2 text-xs">
                    <div>
                      <span class="block text-[10px] text-[var(--text-muted)]">Latitude</span>
                      <span class="num-mono font-semibold text-[var(--text)]">
                        {mapStore.latestFix?.latitude !== null &&
                        mapStore.latestFix?.latitude !== undefined
                          ? `${mapStore.latestFix.latitude.toFixed(6)}°`
                          : '—'}
                      </span>
                    </div>
                    <div>
                      <span class="block text-[10px] text-[var(--text-muted)]">Longitude</span>
                      <span class="num-mono font-semibold text-[var(--text)]">
                        {mapStore.latestFix?.longitude !== null &&
                        mapStore.latestFix?.longitude !== undefined
                          ? `${mapStore.latestFix.longitude.toFixed(6)}°`
                          : '—'}
                      </span>
                    </div>
                    <div>
                      <span class="block text-[10px] text-[var(--text-muted)]">Altitude</span>
                      <span class="num-mono font-semibold text-[var(--text)]">
                        {mapStore.latestFix?.altitude !== null &&
                        mapStore.latestFix?.altitude !== undefined
                          ? `${mapStore.latestFix.altitude.toFixed(1)} m`
                          : '—'}
                      </span>
                    </div>
                    <div>
                      <span class="block text-[10px] text-[var(--text-muted)]">Speed</span>
                      <span class="num-mono font-semibold text-[var(--text)]">
                        {mapStore.latestFix?.speed !== null &&
                        mapStore.latestFix?.speed !== undefined
                          ? `${mapStore.latestFix.speed.toFixed(2)} m/s`
                          : '—'}
                      </span>
                    </div>
                  </div>
                </div>

                <!-- Phone GPS & Mock GPS buttons -->
                <div class="grid grid-cols-2 gap-2">
                  <button
                    type="button"
                    onclick={handleTogglePhoneGps}
                    disabled={busyKey === 'gps:phone'}
                    class="inline-flex min-h-[44px] items-center justify-center gap-1.5 rounded-xl border px-3 text-xs font-semibold transition-colors disabled:opacity-50 {mapStore.androidGpsActive ||
                    mapStore.gpsConnected
                      ? 'border-[var(--error)]/40 bg-[var(--error)]/10 text-[var(--error)]'
                      : 'border-[var(--accent)]/50 bg-[var(--accent)]/15 text-[var(--accent)]'}"
                  >
                    <Navigation class="h-4 w-4" />
                    <span>
                      {mapStore.androidGpsActive || mapStore.gpsConnected
                        ? 'Stop Phone GPS'
                        : 'Start Phone GPS'}
                    </span>
                  </button>

                  <button
                    type="button"
                    onclick={handleMockGps}
                    disabled={busyKey === 'gps:mock'}
                    class="inline-flex min-h-[44px] items-center justify-center gap-1.5 rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] px-3 text-xs font-semibold text-[var(--text)] hover:border-[var(--accent)]/60 disabled:opacity-50"
                  >
                    <span>Mock GPS</span>
                  </button>
                </div>

                <!-- USB-Serial GPS (desktop only; Android sandbox blocks /dev/ttyUSB* paths) -->
                {#if appStore.platform !== 'android'}
                  <div class="space-y-2 border-t border-[var(--border)]/70 pt-3">
                    <p class="text-xs font-semibold text-[var(--text)]">USB-Serial GPS</p>
                    <div class="grid grid-cols-3 gap-2">
                      <input
                        type="text"
                        bind:value={usbGpsPort}
                        aria-label="USB-Serial GPS port"
                        placeholder="/dev/ttyUSB0"
                        class="num-mono col-span-2 min-h-[44px] rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 text-xs text-[var(--text)] outline-none focus:border-[var(--accent)]"
                      />
                      <input
                        type="number"
                        bind:value={usbGpsBaud}
                        aria-label="USB-Serial GPS baud rate"
                        min={1200}
                        max={115200}
                        step={1200}
                        class="num-mono min-h-[44px] rounded-xl border border-[var(--border)] bg-[var(--bg)] px-2.5 text-xs text-[var(--text)] outline-none focus:border-[var(--accent)]"
                      />
                    </div>
                    <button
                      type="button"
                      onclick={handleUsbSerialGps}
                      disabled={busyKey === 'gps:serial'}
                      class="inline-flex min-h-[44px] w-full items-center justify-center gap-2 rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] px-4 text-xs font-semibold text-[var(--text)] hover:border-[var(--accent)]/60 disabled:opacity-50"
                    >
                      <Usb class="h-4 w-4" />
                      <span>Connect USB-Serial GPS</span>
                    </button>
                  </div>
                {/if}

                <!-- Quick Add Mock Detector for testing/demo -->
                <div class="border-t border-[var(--border)]/70 pt-3">
                  <button
                    type="button"
                    onclick={handleAddMockDetector}
                    disabled={busyKey === 'mock:detector'}
                    class="inline-flex min-h-[44px] w-full items-center justify-center gap-2 rounded-xl border border-[var(--accent)]/50 bg-[var(--accent)]/15 px-4 text-xs font-semibold text-[var(--accent)] hover:bg-[var(--accent)]/25 disabled:opacity-50"
                  >
                    <Cpu class="h-4 w-4" />
                    <span>Add Mock Detector (Demo)</span>
                  </button>
                </div>
              </div>
            {/if}
          </div>
        </section>
      </div>
    </div>
  </div>
{/if}
