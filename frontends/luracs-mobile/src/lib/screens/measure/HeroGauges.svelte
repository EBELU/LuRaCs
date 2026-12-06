<script lang="ts">
  import {
    Activity,
    FileText,
    Play,
    Radiation,
    RotateCcw,
    Shield,
    ShieldCheck,
    Square,
  } from '@lucide/svelte';
  import { appStore, devicesStore, measureStore, spectraStore } from '$lib/stores';

  interface Props {
    onToggleAcquisition?: () => void | Promise<void>;
    onReset?: () => void | Promise<void>;
    onOpenReport?: () => void;
    doseElevatedThresholdUsvH?: number;
    doseAlarmThresholdUsvH?: number;
    busy?: boolean;
  }

  let {
    onToggleAcquisition,
    onReset,
    onOpenReport,
    doseElevatedThresholdUsvH = 0.5,
    doseAlarmThresholdUsvH = 5.0,
    busy = false,
  }: Props = $props();

  let actionBusy = $state(false);

  const detector = $derived(devicesStore.activeDetector);
  const realTime = $derived(detector?.realTime ?? null);
  const status = $derived(detector?.status ?? null);

  const activeChannel = $derived(
    measureStore.activePhase === 'foreground' ? measureStore.foreground : measureStore.background,
  );

  // Match spectrum belonging to active detector if available, else activeSpectrum
  const detectorSpectrum = $derived.by(() => {
    const det = detector;
    if (det) {
      const byName = spectraStore.spectra.find((s) => s.name === det.name);
      if (byName) return byName;
    }
    return spectraStore.activeSpectrum;
  });

  const detectorFrame = $derived.by(() => {
    const spec = detectorSpectrum;
    if (spec) {
      return spectraStore.frames.get(spec.name) ?? null;
    }
    return spectraStore.activeFrame;
  });

  const isRunning = $derived(
    activeChannel.runState === 'running' || Boolean(detector?.acquiring) || devicesStore.acquiring,
  );

  function formatDoseRate(usvPerHour: number | null): { value: string; unit: string } {
    if (usvPerHour === null || !Number.isFinite(usvPerHour)) {
      return { value: '—', unit: 'µSv/h' };
    }
    const abs = Math.abs(usvPerHour);
    if (abs < 1) {
      const nsv = usvPerHour * 1000;
      return { value: Math.abs(nsv) >= 100 ? nsv.toFixed(0) : nsv.toFixed(1), unit: 'nSv/h' };
    }
    if (abs < 1000) {
      const digits = abs >= 100 ? 1 : abs >= 10 ? 2 : 3;
      return { value: usvPerHour.toFixed(digits), unit: 'µSv/h' };
    }
    if (abs < 1_000_000) {
      const msv = usvPerHour / 1000;
      return { value: msv.toFixed(msv >= 100 ? 1 : 2), unit: 'mSv/h' };
    }
    return { value: (usvPerHour / 1_000_000).toFixed(3), unit: 'Sv/h' };
  }

  function formatDose(usv: number | null): string {
    if (usv === null || !Number.isFinite(usv)) return '—';
    const abs = Math.abs(usv);
    if (abs < 1) {
      return `${(usv * 1000).toFixed(1)} nSv`;
    }
    if (abs < 1000) {
      return `${usv.toFixed(abs >= 100 ? 1 : 3)} µSv`;
    }
    return `${(usv / 1000).toFixed(3)} mSv`;
  }

  function formatCps(cps: number | null): string {
    if (cps === null || !Number.isFinite(cps)) return '—';
    const abs = Math.abs(cps);
    if (abs >= 10_000) return Math.round(cps).toLocaleString();
    if (abs >= 100) return cps.toFixed(1);
    return cps.toFixed(2);
  }

  function formatDuration(seconds: number | null): string {
    if (seconds === null || !Number.isFinite(seconds) || seconds < 0) return '—';
    const total = Math.floor(seconds);
    const h = Math.floor(total / 3600);
    const m = Math.floor((total % 3600) / 60);
    const s = total % 60;
    const mm = String(m).padStart(2, '0');
    const ss = String(s).padStart(2, '0');
    return h > 0 ? `${h}:${mm}:${ss}` : `${mm}:${ss}`;
  }

  const liveDoseRate = $derived<number | null>(realTime?.dr ?? null);
  const formattedDoseRate = $derived(formatDoseRate(liveDoseRate));

  const doseSeverity = $derived<'normal' | 'elevated' | 'alarm'>(
    liveDoseRate !== null && liveDoseRate >= doseAlarmThresholdUsvH
      ? 'alarm'
      : liveDoseRate !== null && liveDoseRate >= doseElevatedThresholdUsvH
        ? 'elevated'
        : 'normal',
  );

  const integratedDoseUsv = $derived<number | null>(
    activeChannel.measurementTime > 0
      ? activeChannel.accumulatedDose
      : (status?.totalDose ?? null),
  );

  const liveCps = $derived<number | null>(realTime?.cps ?? null);

  const totalCounts = $derived<number | null>(
    activeChannel.measurementTime > 0
      ? activeChannel.accumulatedCounts
      : (detectorFrame?.totalCounts ?? detectorSpectrum?.totalCounts ?? null),
  );

  const liveTimeSec = $derived<number | null>(
    detectorFrame?.liveTime ?? detectorSpectrum?.liveTime ?? null,
  );

  const realTimeSec = $derived<number | null>(
    detectorFrame?.realTime ?? detectorSpectrum?.realTime ?? null,
  );

  const deadTimePct = $derived.by<number | null>(() => {
    if (realTime?.deadTime !== null && realTime?.deadTime !== undefined && Number.isFinite(realTime.deadTime)) {
      return Math.max(0, realTime.deadTime);
    }
    if (liveTimeSec !== null && realTimeSec !== null && realTimeSec > 0) {
      return Math.max(0, ((realTimeSec - liveTimeSec) / realTimeSec) * 100);
    }
    return null;
  });

  async function handleToggle(): Promise<void> {
    if (busy || actionBusy) return;
    actionBusy = true;
    try {
      if (onToggleAcquisition) {
        await onToggleAcquisition();
      } else if (isRunning) {
        measureStore.pause(measureStore.activePhase);
        await devicesStore.stopAll();
      } else {
        const detName = detector?.name;
        if (detName) {
          measureStore.start(measureStore.activePhase, detName);
        }
        await devicesStore.startAll();
      }
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to toggle acquisition',
        'error',
        'Measure',
      );
    } finally {
      actionBusy = false;
    }
  }

  async function handleReset(): Promise<void> {
    if (busy || actionBusy) return;
    const confirmed = await appStore.confirm({
      title: 'Reset Measurement?',
      message:
        'Clear accumulated counts, dose integration, and rolling survey buffers for the active measurement?',
      confirmLabel: 'Reset',
      cancelLabel: 'Cancel',
      destructive: true,
    });
    if (!confirmed) return;

    actionBusy = true;
    try {
      if (onReset) {
        await onReset();
      } else {
        measureStore.reset(measureStore.activePhase);
        await devicesStore.resetAll();
      }
      appStore.pushToast('Measurement counters reset.', 'info', 'Measure');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to reset measurement',
        'error',
        'Measure',
      );
    } finally {
      actionBusy = false;
    }
  }

  function handleToggleSiMode(): void {
    const next = !appStore.siMode;
    appStore.setSiMode(next);
    appStore.pushToast(
      next ? 'Si-Mode active: locked to field survey & map.' : 'Si-Mode disabled: full workspace restored.',
      'info',
      'Si-Mode',
    );
  }
</script>

<section aria-label="Survey gauges and controls" class="space-y-3">
  <!-- Hero Cards Grid: 1-col phone, 2-col tablet/landscape -->
  <div class="grid grid-cols-1 gap-3 md:grid-cols-2">
    <!-- Dose Rate Hero Card -->
    <div
      class="relative overflow-hidden rounded-2xl border p-4 transition-colors {doseSeverity === 'alarm'
        ? 'border-[var(--error)] bg-[var(--error)]/10 shadow-[0_0_24px_rgba(248,113,113,0.18)]'
        : doseSeverity === 'elevated'
          ? 'border-[var(--warning)] bg-[var(--warning)]/10'
          : 'border-[var(--border)] bg-[var(--surface)]'}"
    >
      <div class="flex items-center justify-between gap-2">
        <div class="flex items-center gap-2">
          <div
            class="flex h-8 w-8 items-center justify-center rounded-xl {doseSeverity === 'alarm'
              ? 'bg-[var(--error)]/20 text-[var(--error)]'
              : doseSeverity === 'elevated'
                ? 'bg-[var(--warning)]/20 text-[var(--warning)]'
                : 'bg-[var(--accent)]/15 text-[var(--accent)]'}"
          >
            <Radiation class="h-4 w-4" />
          </div>
          <span class="text-xs font-semibold tracking-wider text-[var(--text-muted)] uppercase">
            Dose Rate
          </span>
        </div>

        <span
          class="rounded-full px-2.5 py-0.5 text-[11px] font-bold tracking-wide uppercase {doseSeverity ===
          'alarm'
            ? 'bg-[var(--error)] text-slate-950'
            : doseSeverity === 'elevated'
              ? 'bg-[var(--warning)] text-slate-950'
              : 'bg-[var(--success)]/15 text-[var(--success)]'}"
        >
          {doseSeverity === 'alarm' ? 'High' : doseSeverity === 'elevated' ? 'Elevated' : 'Normal'}
        </span>
      </div>

      <div class="mt-3 flex flex-wrap items-baseline gap-x-2 gap-y-1">
        <span
          class="num-mono text-4xl font-extrabold tracking-tight sm:text-5xl {doseSeverity === 'alarm'
            ? 'text-[var(--error)]'
            : doseSeverity === 'elevated'
              ? 'text-[var(--warning)]'
              : 'text-[var(--text)]'}"
        >
          {formattedDoseRate.value}
        </span>
        <span class="num-mono text-lg font-semibold text-[var(--text-muted)]">
          {formattedDoseRate.unit}
        </span>
        {#if realTime?.drError !== null && realTime?.drError !== undefined && Number.isFinite(realTime.drError)}
          {@const errFmt = formatDoseRate(realTime.drError)}
          <span class="num-mono text-xs text-[var(--text-muted)]">
            ±{errFmt.value} {errFmt.unit}
          </span>
        {/if}
      </div>

      <div
        class="mt-3 grid grid-cols-2 gap-2 border-t border-[var(--border)]/60 pt-2.5 text-xs"
      >
        <div>
          <p class="text-[10px] font-medium tracking-wide text-[var(--text-muted)] uppercase">
            Integrated Dose
          </p>
          <p class="num-mono mt-0.5 font-semibold text-[var(--text)]">
            {formatDose(integratedDoseUsv)}
          </p>
        </div>
        <div>
          <p class="text-[10px] font-medium tracking-wide text-[var(--text-muted)] uppercase">
            {measureStore.netDoseRate !== null ? 'Net Mean' : 'Session Mean'}
          </p>
          <p class="num-mono mt-0.5 font-semibold text-[var(--text)]">
            {#if measureStore.netDoseRate !== null}
              {@const netDr = formatDoseRate(measureStore.netDoseRate)}
              {netDr.value} {netDr.unit}
            {:else if activeChannel.measurementTime > 0}
              {@const meanDr = formatDoseRate(activeChannel.meanDoseRate)}
              {meanDr.value} {meanDr.unit}
            {:else}
              —
            {/if}
          </p>
        </div>
      </div>
    </div>

    <!-- Count Rate (CPS) Hero Card -->
    <div
      class="relative overflow-hidden rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-4"
    >
      <div class="flex items-center justify-between gap-2">
        <div class="flex items-center gap-2">
          <div
            class="flex h-8 w-8 items-center justify-center rounded-xl bg-[var(--plot-series-0)]/15 text-[var(--plot-series-0)]"
          >
            <Activity class="h-4 w-4" />
          </div>
          <span class="text-xs font-semibold tracking-wider text-[var(--text-muted)] uppercase">
            Count Rate
          </span>
        </div>

        {#if deadTimePct !== null}
          <span
            class="num-mono rounded-full px-2.5 py-0.5 text-[11px] font-semibold {deadTimePct >= 30
              ? 'bg-[var(--error)]/20 text-[var(--error)]'
              : deadTimePct >= 15
                ? 'bg-[var(--warning)]/20 text-[var(--warning)]'
                : 'bg-[var(--surface-raised)] text-[var(--text-muted)]'}"
          >
            DT {deadTimePct.toFixed(1)}%
          </span>
        {/if}
      </div>

      <div class="mt-3 flex flex-wrap items-baseline gap-x-2 gap-y-1">
        <span class="num-mono text-4xl font-extrabold tracking-tight text-[var(--text)] sm:text-5xl">
          {formatCps(liveCps)}
        </span>
        <span class="num-mono text-lg font-semibold text-[var(--text-muted)]">cps</span>
        {#if realTime?.cpsError !== null && realTime?.cpsError !== undefined && Number.isFinite(realTime.cpsError)}
          <span class="num-mono text-xs text-[var(--text-muted)]">
            ±{realTime.cpsError.toFixed(1)}
          </span>
        {/if}
      </div>

      <div
        class="mt-3 grid grid-cols-3 gap-2 border-t border-[var(--border)]/60 pt-2.5 text-xs"
      >
        <div>
          <p class="text-[10px] font-medium tracking-wide text-[var(--text-muted)] uppercase">
            Total Counts
          </p>
          <p class="num-mono mt-0.5 truncate font-semibold text-[var(--text)]">
            {totalCounts !== null ? Math.round(totalCounts).toLocaleString() : '—'}
          </p>
        </div>
        <div>
          <p class="text-[10px] font-medium tracking-wide text-[var(--text-muted)] uppercase">
            Live Time
          </p>
          <p class="num-mono mt-0.5 font-semibold text-[var(--text)]">
            {formatDuration(liveTimeSec)}
          </p>
        </div>
        <div>
          <p class="text-[10px] font-medium tracking-wide text-[var(--text-muted)] uppercase">
            Real Time
          </p>
          <p class="num-mono mt-0.5 font-semibold text-[var(--text)]">
            {formatDuration(realTimeSec ?? (activeChannel.measurementTime > 0 ? activeChannel.measurementTime : null))}
          </p>
        </div>
      </div>
    </div>
  </div>

  <!-- Quick-Action Strip (>= 48px touch targets) -->
  <div class="grid grid-cols-2 gap-2 sm:grid-cols-4">
    <button
      type="button"
      onclick={handleToggle}
      disabled={busy || actionBusy || !detector}
      class="flex min-h-[52px] items-center justify-center gap-2 rounded-2xl px-4 text-sm font-bold shadow-xs transition-opacity hover:opacity-90 disabled:opacity-45 {isRunning
        ? 'bg-[var(--error)] text-slate-950'
        : 'bg-[var(--success)] text-slate-950'}"
    >
      {#if isRunning}
        <Square class="h-4 w-4 fill-current" />
        <span>Stop</span>
      {:else}
        <Play class="h-4 w-4 fill-current" />
        <span>Start</span>
      {/if}
    </button>

    <button
      type="button"
      onclick={handleReset}
      disabled={busy || actionBusy}
      class="flex min-h-[52px] items-center justify-center gap-2 rounded-2xl border border-[var(--border)] bg-[var(--surface-raised)] px-4 text-sm font-semibold text-[var(--text)] transition-colors hover:border-[var(--text-muted)] disabled:opacity-45"
    >
      <RotateCcw class="h-4 w-4" />
      <span>Reset</span>
    </button>

    <button
      type="button"
      onclick={() => onOpenReport?.()}
      disabled={busy || actionBusy}
      class="flex min-h-[52px] items-center justify-center gap-2 rounded-2xl border border-[var(--accent)]/50 bg-[var(--accent)]/15 px-4 text-sm font-semibold text-[var(--accent)] transition-colors hover:bg-[var(--accent)]/25 disabled:opacity-45"
    >
      <FileText class="h-4 w-4" />
      <span>N42 Report</span>
    </button>

    <button
      type="button"
      onclick={handleToggleSiMode}
      aria-pressed={appStore.siMode}
      class="flex min-h-[52px] items-center justify-center gap-2 rounded-2xl border px-4 text-sm font-semibold transition-colors {appStore.siMode
        ? 'border-[var(--warning)] bg-[var(--warning)]/20 text-[var(--warning)]'
        : 'border-[var(--border)] bg-[var(--surface)] text-[var(--text-muted)] hover:border-[var(--text-muted)] hover:text-[var(--text)]'}"
    >
      {#if appStore.siMode}
        <ShieldCheck class="h-4 w-4" />
        <span>Si-Mode On</span>
      {:else}
        <Shield class="h-4 w-4" />
        <span>Si-Mode</span>
      {/if}
    </button>
  </div>
</section>
