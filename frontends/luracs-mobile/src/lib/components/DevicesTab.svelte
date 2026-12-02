<script lang="ts">
  import { onDestroy } from 'svelte';
  import {
    getLatestGpsFix,
    isTauriRuntime,
    listUsbDevices,
    pingKotlinBridge,
    scanBleDevices,
    startForegroundService,
    startGps,
    stopForegroundService,
    stopGps,
    testUsbFdHandoff,
    type AndroidGpsFix,
    type AppInfo,
    type BleDeviceSummary,
    type UsbDeviceSummary,
  } from '../bridge';

  interface Props {
    appInfo: AppInfo | null;
  }

  let { appInfo }: Props = $props();

  let pingInput = $state('hello-luracs');
  let pingResult = $state<string | null>(null);
  let pingLatencyMs = $state<number | null>(null);
  let pingError = $state<string | null>(null);
  let pinging = $state(false);

  let usbDevices = $state<UsbDeviceSummary[]>([]);
  let usbScanned = $state(false);
  let usbError = $state<string | null>(null);
  let usbFdResult = $state<string | null>(null);
  let scanningUsb = $state(false);
  let openingFdFor = $state<string | null>(null);

  let bleDevices = $state<BleDeviceSummary[]>([]);
  let bleScanned = $state(false);
  let bleError = $state<string | null>(null);
  let scanningBle = $state(false);

  let fgRunning = $state(false);
  let fgBusy = $state(false);
  let fgError = $state<string | null>(null);

  let gpsActive = $state(false);
  let gpsBusy = $state(false);
  let gpsError = $state<string | null>(null);
  let gpsFix = $state<AndroidGpsFix | null>(null);
  let gpsPollTimer: ReturnType<typeof setInterval> | null = null;

  const inTauri = isTauriRuntime();

  function clearGpsPoll() {
    if (gpsPollTimer !== null) {
      clearInterval(gpsPollTimer);
      gpsPollTimer = null;
    }
  }

  onDestroy(() => {
    clearGpsPoll();
  });

  function formatHex16(value: number): string {
    return `0x${value.toString(16).padStart(4, '0').toUpperCase()}`;
  }

  async function handlePing() {
    pinging = true;
    pingError = null;
    const t0 = performance.now();
    try {
      const res = await pingKotlinBridge(pingInput.trim() || 'ping');
      pingResult = res;
      pingLatencyMs = Math.round(performance.now() - t0);
    } catch (err) {
      pingError = err instanceof Error ? err.message : String(err);
      pingResult = null;
      pingLatencyMs = null;
    } finally {
      pinging = false;
    }
  }

  async function handleScanUsb() {
    scanningUsb = true;
    usbError = null;
    usbFdResult = null;
    try {
      usbDevices = await listUsbDevices();
      usbScanned = true;
    } catch (err) {
      usbError = err instanceof Error ? err.message : String(err);
      usbDevices = [];
      usbScanned = true;
    } finally {
      scanningUsb = false;
    }
  }

  async function handleTestFd(deviceName: string) {
    openingFdFor = deviceName;
    usbError = null;
    usbFdResult = null;
    try {
      usbFdResult = await testUsbFdHandoff(deviceName);
    } catch (err) {
      usbError = err instanceof Error ? err.message : String(err);
    } finally {
      openingFdFor = null;
    }
  }

  async function handleScanBle() {
    scanningBle = true;
    bleError = null;
    try {
      bleDevices = await scanBleDevices(3000);
      bleScanned = true;
    } catch (err) {
      bleError = err instanceof Error ? err.message : String(err);
      bleDevices = [];
      bleScanned = true;
    } finally {
      scanningBle = false;
    }
  }

  async function handleToggleForeground() {
    fgBusy = true;
    fgError = null;
    try {
      if (fgRunning) {
        fgRunning = await stopForegroundService();
      } else {
        fgRunning = await startForegroundService(
          'LuRaCs Acquisition',
          'Keeping acquisition alive in background',
        );
      }
    } catch (err) {
      fgError = err instanceof Error ? err.message : String(err);
    } finally {
      fgBusy = false;
    }
  }

  async function pollGpsOnce() {
    try {
      gpsFix = await getLatestGpsFix();
    } catch (err) {
      gpsError = err instanceof Error ? err.message : String(err);
    }
  }

  async function handleToggleGps() {
    gpsBusy = true;
    gpsError = null;
    try {
      if (gpsActive) {
        clearGpsPoll();
        gpsActive = await stopGps();
      } else {
        gpsActive = await startGps();
        if (gpsActive) {
          await pollGpsOnce();
          clearGpsPoll();
          gpsPollTimer = setInterval(pollGpsOnce, 1000);
        }
      }
    } catch (err) {
      gpsError = err instanceof Error ? err.message : String(err);
    } finally {
      gpsBusy = false;
    }
  }
</script>

<div class="flex flex-col gap-3.5 pb-4">
  <!-- Runtime Summary -->
  <section class="rounded-2xl bg-[#111827] border border-slate-800/90 p-3.5 shadow-lg">
    <div class="flex items-center justify-between mb-2">
      <h2 class="text-sm font-semibold text-slate-100">Runtime &amp; Bridge Status</h2>
      <span
        class="px-2 py-0.5 rounded-full text-[10px] font-mono uppercase tracking-wider {inTauri
          ? 'bg-emerald-500/15 text-emerald-300 border border-emerald-500/30'
          : 'bg-amber-500/15 text-amber-300 border border-amber-500/30'}"
      >
        {inTauri ? 'Tauri IPC' : 'Web Mock'}
      </span>
    </div>
    <dl class="grid grid-cols-3 gap-2 text-xs">
      <div class="rounded-xl bg-[#0b0f17] border border-slate-800/80 p-2">
        <dt class="text-[10px] uppercase text-slate-500">Version</dt>
        <dd class="font-mono text-slate-200 truncate">{appInfo?.version ?? '…'}</dd>
      </div>
      <div class="rounded-xl bg-[#0b0f17] border border-slate-800/80 p-2">
        <dt class="text-[10px] uppercase text-slate-500">Platform</dt>
        <dd class="font-mono text-slate-200 truncate">{appInfo?.platform ?? '…'}</dd>
      </div>
      <div class="rounded-xl bg-[#0b0f17] border border-slate-800/80 p-2">
        <dt class="text-[10px] uppercase text-slate-500">Plugin</dt>
        <dd class="font-mono {appInfo?.plugin_loaded ? 'text-emerald-300' : 'text-slate-400'}">
          {appInfo ? (appInfo.plugin_loaded ? 'Loaded' : 'Fallback') : '…'}
        </dd>
      </div>
    </dl>
  </section>

  <!-- Kotlin Bridge Ping -->
  <section class="rounded-2xl bg-[#111827] border border-slate-800/90 p-3.5 shadow-lg">
    <h3 class="text-sm font-semibold text-slate-100 mb-1">Kotlin Plugin Bridge</h3>
    <p class="text-xs text-slate-400 mb-3">
      Calls <code class="font-mono text-cyan-300">ping_kotlin_bridge</code> through
      <code class="font-mono text-slate-300">tauri-plugin-luracs-android</code>.
    </p>

    <div class="flex gap-2">
      <input
        type="text"
        bind:value={pingInput}
        placeholder="Ping payload"
        class="h-11 flex-1 min-w-0 rounded-xl bg-[#0b0f17] border border-slate-700/80 px-3 text-sm font-mono text-slate-100 placeholder:text-slate-500 focus:border-cyan-400 focus:outline-none"
      />
      <button
        type="button"
        onclick={handlePing}
        disabled={pinging}
        class="h-11 px-4 rounded-xl bg-cyan-500 text-slate-950 font-semibold text-xs tracking-wide hover:bg-cyan-400 active:scale-[0.98] disabled:opacity-60 shrink-0"
      >
        {pinging ? 'Pinging…' : 'Ping Kotlin Bridge'}
      </button>
    </div>

    {#if pingResult !== null}
      <div class="mt-3 rounded-xl bg-emerald-950/40 border border-emerald-700/50 p-2.5 text-xs font-mono text-emerald-200 break-all">
        <div class="flex items-center justify-between text-[10px] uppercase text-emerald-400/80 mb-1">
          <span>Response</span>
          {#if pingLatencyMs !== null}
            <span>{pingLatencyMs} ms</span>
          {/if}
        </div>
        {pingResult}
      </div>
    {/if}

    {#if pingError}
      <div class="mt-3 rounded-xl bg-rose-950/50 border border-rose-800/60 p-2.5 text-xs text-rose-200 break-all">
        {pingError}
      </div>
    {/if}
  </section>

  <!-- USB-OTG Scanner -->
  <section class="rounded-2xl bg-[#111827] border border-slate-800/90 p-3.5 shadow-lg">
    <div class="flex items-center justify-between gap-2 mb-3">
      <div>
        <h3 class="text-sm font-semibold text-slate-100">USB-OTG Detectors</h3>
        <p class="text-xs text-slate-400">Enumerates attached USB devices via Android UsbManager.</p>
      </div>
      <button
        type="button"
        onclick={handleScanUsb}
        disabled={scanningUsb}
        class="h-10 px-3.5 rounded-xl bg-slate-800 hover:bg-slate-700 border border-slate-700 text-xs font-semibold text-slate-100 active:scale-[0.98] disabled:opacity-60 shrink-0"
      >
        {scanningUsb ? 'Scanning…' : 'Scan USB-OTG'}
      </button>
    </div>

    {#if usbFdResult}
      <div class="mb-2.5 rounded-xl bg-emerald-950/40 border border-emerald-700/50 p-2.5 text-xs font-mono text-emerald-200 break-all">
        {usbFdResult}
      </div>
    {/if}

    {#if usbError}
      <div class="rounded-xl bg-rose-950/50 border border-rose-800/60 p-2.5 text-xs text-rose-200 break-all">
        {usbError}
      </div>
    {:else if usbScanned && usbDevices.length === 0}
      <div class="rounded-xl bg-[#0b0f17] border border-slate-800/80 p-4 text-center text-xs text-slate-400">
        No USB-OTG devices detected. Connect a detector with an OTG adapter and scan again.
      </div>
    {:else if usbDevices.length > 0}
      <ul class="flex flex-col gap-2">
        {#each usbDevices as dev}
          <li class="rounded-xl bg-[#0b0f17] border border-slate-800/80 p-3 flex items-center justify-between gap-2">
            <div class="min-w-0">
              <div class="text-sm font-medium text-slate-100 truncate">
                {dev.product_name ?? 'Unknown USB Device'}
              </div>
              <div class="text-[11px] font-mono text-slate-400 truncate">
                {dev.device_name} · {formatHex16(dev.vendor_id)}:{formatHex16(dev.product_id)}
              </div>
            </div>
            <button
              type="button"
              onclick={() => handleTestFd(dev.device_name)}
              disabled={openingFdFor !== null}
              class="h-9 px-3 rounded-lg bg-cyan-500/20 hover:bg-cyan-500/30 border border-cyan-500/40 text-xs font-semibold text-cyan-200 shrink-0 disabled:opacity-50"
            >
              {openingFdFor === dev.device_name ? 'Opening…' : 'Open FD'}
            </button>
          </li>
        {/each}
      </ul>
    {:else}
      <div class="rounded-xl bg-[#0b0f17] border border-dashed border-slate-800 p-4 text-center text-xs text-slate-500">
        Tap <span class="text-slate-300 font-medium">Scan USB-OTG</span> to query attached instruments.
      </div>
    {/if}
  </section>

  <!-- BLE Scanner -->
  <section class="rounded-2xl bg-[#111827] border border-slate-800/90 p-3.5 shadow-lg">
    <div class="flex items-center justify-between gap-2 mb-3">
      <div>
        <h3 class="text-sm font-semibold text-slate-100">BLE Detectors</h3>
        <p class="text-xs text-slate-400">Scans nearby BLE peripherals via Android BluetoothLeScanner.</p>
      </div>
      <button
        type="button"
        onclick={handleScanBle}
        disabled={scanningBle}
        class="h-10 px-3.5 rounded-xl bg-slate-800 hover:bg-slate-700 border border-slate-700 text-xs font-semibold text-slate-100 active:scale-[0.98] disabled:opacity-60 shrink-0"
      >
        {scanningBle ? 'Scanning (3s)…' : 'Scan BLE'}
      </button>
    </div>

    {#if bleError}
      <div class="rounded-xl bg-rose-950/50 border border-rose-800/60 p-2.5 text-xs text-rose-200 break-all">
        {bleError}
      </div>
    {:else if bleScanned && bleDevices.length === 0}
      <div class="rounded-xl bg-[#0b0f17] border border-slate-800/80 p-4 text-center text-xs text-slate-400">
        No BLE peripherals found. Ensure Bluetooth is on and the detector is advertising.
      </div>
    {:else if bleDevices.length > 0}
      <ul class="flex flex-col gap-2">
        {#each bleDevices as dev}
          <li class="rounded-xl bg-[#0b0f17] border border-slate-800/80 p-3 flex items-center justify-between gap-2">
            <div class="min-w-0">
              <div class="text-sm font-medium text-slate-100 truncate">
                {dev.name ?? 'Unnamed BLE Device'}
              </div>
              <div class="text-[11px] font-mono text-slate-400 truncate">
                {dev.address}
              </div>
            </div>
            {#if dev.rssi !== null}
              <span class="px-2 py-1 rounded-lg bg-slate-900 border border-slate-700/80 text-[11px] font-mono text-emerald-300 shrink-0">
                {dev.rssi} dBm
              </span>
            {/if}
          </li>
        {/each}
      </ul>
    {:else}
      <div class="rounded-xl bg-[#0b0f17] border border-dashed border-slate-800 p-4 text-center text-xs text-slate-500">
        Tap <span class="text-slate-300 font-medium">Scan BLE</span> to request Bluetooth permission and scan.
      </div>
    {/if}
  </section>

  <!-- Background ForegroundService & Android GPS -->
  <section class="rounded-2xl bg-[#111827] border border-slate-800/90 p-3.5 shadow-lg">
    <h3 class="text-sm font-semibold text-slate-100 mb-1">Background Service &amp; Phone GPS</h3>
    <p class="text-xs text-slate-400 mb-3">
      Tests Android <code class="font-mono text-slate-300">ForegroundService</code> wake-lock and
      <code class="font-mono text-slate-300">LocationManager</code> →
      <code class="font-mono text-cyan-300">RunManager</code> GPS feed.
    </p>

    <div class="grid grid-cols-2 gap-2">
      <button
        type="button"
        onclick={handleToggleForeground}
        disabled={fgBusy}
        class="h-10 px-3 rounded-xl border text-xs font-semibold active:scale-[0.98] disabled:opacity-60 {fgRunning
          ? 'bg-emerald-500/20 border-emerald-500/50 text-emerald-200'
          : 'bg-slate-800 hover:bg-slate-700 border-slate-700 text-slate-100'}"
      >
        {fgBusy ? 'Working…' : fgRunning ? 'Stop FG Service' : 'Start FG Service'}
      </button>

      <button
        type="button"
        onclick={handleToggleGps}
        disabled={gpsBusy}
        class="h-10 px-3 rounded-xl border text-xs font-semibold active:scale-[0.98] disabled:opacity-60 {gpsActive
          ? 'bg-cyan-500/20 border-cyan-500/50 text-cyan-200'
          : 'bg-slate-800 hover:bg-slate-700 border-slate-700 text-slate-100'}"
      >
        {gpsBusy ? 'Working…' : gpsActive ? 'Stop Phone GPS' : 'Start Phone GPS'}
      </button>
    </div>

    {#if fgError}
      <div class="mt-2.5 rounded-xl bg-rose-950/50 border border-rose-800/60 p-2.5 text-xs text-rose-200 break-all">
        {fgError}
      </div>
    {/if}

    {#if gpsError}
      <div class="mt-2.5 rounded-xl bg-rose-950/50 border border-rose-800/60 p-2.5 text-xs text-rose-200 break-all">
        {gpsError}
      </div>
    {/if}

    {#if gpsFix}
      <div class="mt-2.5 rounded-xl bg-[#0b0f17] border border-slate-800/80 p-2.5 text-xs font-mono text-slate-200">
        <div class="flex items-center justify-between text-[10px] uppercase text-cyan-400/80 mb-1">
          <span>GPS Fix ({gpsFix.provider})</span>
          {#if gpsFix.accuracy_m !== null}
            <span>±{gpsFix.accuracy_m.toFixed(1)} m</span>
          {/if}
        </div>
        <div>
          {gpsFix.latitude.toFixed(6)}, {gpsFix.longitude.toFixed(6)}
          {#if gpsFix.altitude !== null}
            · {gpsFix.altitude.toFixed(1)} m
          {/if}
        </div>
      </div>
    {:else if gpsActive}
      <div class="mt-2.5 rounded-xl bg-[#0b0f17] border border-dashed border-slate-800 p-3 text-center text-xs text-slate-400">
        Waiting for first GPS fix…
      </div>
    {/if}
  </section>
</div>
