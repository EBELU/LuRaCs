<script lang="ts">
  import {
    Battery,
    Clock,
    Columns2,
    Cpu,
    Infinity as InfinityIcon,
    Radio,
    Rows3,
    Thermometer,
  } from '@lucide/svelte';
  import StripChart from '$lib/plots/StripChart.svelte';
  import { appStore, devicesStore, measureStore } from '$lib/stores';
  import { NumericStepper } from '$lib/ui';
  import HeroGauges from './HeroGauges.svelte';
  import N42ReportSheet from './N42ReportSheet.svelte';

  interface PresetChip {
    id: string;
    label: string;
    seconds: number; // 0 = infinite
  }

  const TIMER_PRESETS: readonly PresetChip[] = [
    { id: '1m', label: '1m', seconds: 60 },
    { id: '5m', label: '5m', seconds: 300 },
    { id: '15m', label: '15m', seconds: 900 },
    { id: '1h', label: '1h', seconds: 3600 },
    { id: 'inf', label: '∞', seconds: 0 },
  ];

  const DOSE_ELEVATED_THRESHOLD_USV_H = 0.5;
  const DOSE_ALARM_THRESHOLD_USV_H = 5.0;

  let reportOpen = $state(false);
  let chartLayout = $state<'two-up' | 'stacked'>('two-up');

  // Preset / H:M:S timer state (0:0:0 = infinite)
  let timerHours = $state(0);
  let timerMinutes = $state(5);
  let timerSeconds = $state(0);
  let timerElapsedSec = $state(0);
  let timerRunning = $state(false);
  let timerStartedAtMs = $state<number | null>(null);
  let timerBaseElapsedSec = $state(0);

  const detector = $derived(devicesStore.activeDetector);
  const activeChannel = $derived(
    measureStore.activePhase === 'foreground' ? measureStore.foreground : measureStore.background,
  );
  const isAcquiring = $derived(
    activeChannel.runState === 'running' || Boolean(detector?.acquiring) || devicesStore.acquiring,
  );

  const targetDurationSec = $derived(timerHours * 3600 + timerMinutes * 60 + timerSeconds);
  const isInfinitePreset = $derived(targetDurationSec <= 0);
  const remainingSec = $derived(
    isInfinitePreset ? null : Math.max(0, targetDurationSec - timerElapsedSec),
  );
  const progressPct = $derived(
    isInfinitePreset || targetDurationSec <= 0
      ? 0
      : Math.min(100, (timerElapsedSec / targetDurationSec) * 100),
  );

  function applyPreset(seconds: number): void {
    const clamped = Math.max(0, Math.floor(seconds));
    timerHours = Math.floor(clamped / 3600);
    timerMinutes = Math.floor((clamped % 3600) / 60);
    timerSeconds = clamped % 60;
    timerElapsedSec = 0;
    timerBaseElapsedSec = 0;
    if (timerRunning) {
      timerStartedAtMs = Date.now();
    }
  }

  function formatHms(totalSeconds: number): string {
    const whole = Math.max(0, Math.floor(totalSeconds));
    const h = Math.floor(whole / 3600);
    const m = Math.floor((whole % 3600) / 60);
    const s = whole % 60;
    return `${String(h).padStart(2, '0')}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
  }

  async function stopTimedAcquisition(completed = false): Promise<void> {
    timerRunning = false;
    timerStartedAtMs = null;
    if (completed) {
      timerElapsedSec = targetDurationSec;
      timerBaseElapsedSec = targetDurationSec;
    } else {
      timerBaseElapsedSec = timerElapsedSec;
    }
    measureStore.pause(measureStore.activePhase);
    try {
      await devicesStore.stopAll();
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to stop detector acquisition',
        'error',
        'Measure',
      );
    }
    if (completed) {
      appStore.pushToast(
        `Preset timer complete (${formatHms(targetDurationSec)}).`,
        'success',
        'Measure Timer',
      );
    }
  }

  async function handleToggleAcquisition(): Promise<void> {
    if (isAcquiring) {
      await stopTimedAcquisition(false);
      return;
    }
    const detName = detector?.name;
    if (!detName) {
      appStore.pushToast('Connect a detector first.', 'warning', 'Measure');
      return;
    }
    // If previous timed run finished, restart timer from 0
    if (!isInfinitePreset && timerElapsedSec >= targetDurationSec) {
      timerElapsedSec = 0;
      timerBaseElapsedSec = 0;
    }
    measureStore.start(measureStore.activePhase, detName);
    await devicesStore.startAll();
    timerStartedAtMs = Date.now();
    timerRunning = true;
  }

  async function handleReset(): Promise<void> {
    timerRunning = false;
    timerStartedAtMs = null;
    timerElapsedSec = 0;
    timerBaseElapsedSec = 0;
    measureStore.reset(measureStore.activePhase);
    await devicesStore.resetAll();
  }

  function selectPhase(phase: 'foreground' | 'background'): void {
    if (measureStore.activePhase === phase) return;
    if (activeChannel.runState === 'running') {
      measureStore.pause(measureStore.activePhase);
    }
    measureStore.activePhase = phase;
  }

  // Countdown tick effect (clean interval teardown on unmount)
  $effect(() => {
    if (!timerRunning || timerStartedAtMs === null) return;
    const startMs = timerStartedAtMs;
    const baseSec = timerBaseElapsedSec;

    const id = setInterval(() => {
      const next = baseSec + (Date.now() - startMs) / 1000;
      timerElapsedSec = next;
      if (targetDurationSec > 0 && next >= targetDurationSec) {
        clearInterval(id);
        void stopTimedAcquisition(true);
      }
    }, 250);

    return () => {
      clearInterval(id);
    };
  });

  // Build rolling time-series for StripCharts:
  // Prefer active measurement channel buffers when recording; otherwise fall back to
  // live detector history buffers so charts stay populated immediately on connect.
  const cpsSeries = $derived.by(() => {
    if (activeChannel.countRateData.length > 0 && activeChannel.rateAxis.length > 0) {
      return {
        timestamps: activeChannel.rateAxis,
        values: activeChannel.countRateData,
        sourceLabel: measureStore.activePhase === 'foreground' ? 'FG session' : 'BG session',
      };
    }
    const hist = detector?.cpsHistory ?? [];
    const vals: number[] = [];
    const ts: number[] = [];
    const stepSec = 1;
    const count = hist.length;
    for (let i = 0; i < count; i++) {
      const v = hist[i];
      if (v === null || !Number.isFinite(v)) continue;
      ts.push(-((count - 1 - i) * stepSec));
      vals.push(v);
    }
    return {
      timestamps: ts,
      values: vals,
      sourceLabel: 'Live rolling',
    };
  });

  const doseSeries = $derived.by(() => {
    if (activeChannel.doseRateData.length > 0 && activeChannel.rateAxis.length > 0) {
      return {
        timestamps: activeChannel.rateAxis,
        values: activeChannel.doseRateData,
      };
    }
    const hist = detector?.drHistory ?? [];
    const vals: number[] = [];
    const ts: number[] = [];
    const stepSec = 1;
    const count = hist.length;
    for (let i = 0; i < count; i++) {
      const v = hist[i];
      if (v === null || !Number.isFinite(v)) continue;
      ts.push(-((count - 1 - i) * stepSec));
      vals.push(v);
    }
    return {
      timestamps: ts,
      values: vals,
    };
  });

  // 5-point running average (or background-subtracted net CPS when BG is recorded)
  const trendSeries = $derived.by(() => {
    const src = cpsSeries;
    const bgMean =
      measureStore.activePhase === 'foreground' && measureStore.background.measurementTime > 0
        ? measureStore.background.meanCountRate
        : null;
    const windowSize = 5;
    const outVals: number[] = [];
    let rollingSum = 0;

    for (let i = 0; i < src.values.length; i++) {
      rollingSum += src.values[i];
      if (i >= windowSize) {
        rollingSum -= src.values[i - windowSize];
      }
      const denom = Math.min(i + 1, windowSize);
      const avg = rollingSum / denom;
      outVals.push(bgMean !== null ? avg - bgMean : avg);
    }

    return {
      timestamps: src.timestamps,
      values: outVals,
      label: bgMean !== null ? 'Net CPS (FG − BG Avg)' : 'CPS Running Avg (5-pt)',
      subtitle: bgMean !== null ? `BG mean ${bgMean.toFixed(1)} cps` : 'Smoothed count-rate trend',
    };
  });
</script>

<div class="scroll-smooth-touch h-full w-full overflow-y-auto">
  <div class="mx-auto flex w-full max-w-6xl flex-col gap-3.5 p-3 pb-6 md:p-4">
    <!-- Top Status Row: Active Detector Pill + FG/BG Phase Switch -->
    <div class="flex flex-wrap items-center justify-between gap-2">
      <button
        type="button"
        onclick={() => appStore.openSheet('connections')}
        class="flex min-h-[44px] max-w-full items-center gap-2.5 rounded-full border border-[var(--border)] bg-[var(--surface)] px-3.5 py-1.5 text-left transition-colors hover:border-[var(--accent)]/60"
      >
        <span
          class="h-2.5 w-2.5 shrink-0 rounded-full {detector
            ? isAcquiring
              ? 'bg-[var(--success)] shadow-[0_0_8px_var(--success)]'
              : 'bg-[var(--warning)]'
            : 'bg-[var(--text-muted)]'}"
        ></span>
        <div class="flex min-w-0 items-center gap-2">
          <Cpu class="h-3.5 w-3.5 shrink-0 text-[var(--accent)]" />
          <span class="truncate text-xs font-semibold text-[var(--text)]">
            {detector ? detector.name : 'No Detector Connected'}
          </span>
          {#if detector}
            <span class="hidden text-[11px] text-[var(--text-muted)] sm:inline">
              · {detector.connectionType}
            </span>
          {/if}
        </div>
        {#if detector?.status?.battery !== null && detector?.status?.battery !== undefined}
          <span class="num-mono hidden items-center gap-1 text-[11px] text-[var(--text-muted)] sm:inline-flex">
            <Battery class="h-3.5 w-3.5 text-[var(--success)]" />
            {Math.round(detector.status.battery)}%
          </span>
        {/if}
        {#if detector?.status?.temperature !== null && detector?.status?.temperature !== undefined}
          <span class="num-mono hidden items-center gap-1 text-[11px] text-[var(--text-muted)] md:inline-flex">
            <Thermometer class="h-3.5 w-3.5 text-[var(--warning)]" />
            {detector.status.temperature.toFixed(1)}°C
          </span>
        {/if}
      </button>

      <!-- Foreground / Background Survey Channel Switch -->
      <div
        role="group"
        aria-label="Measurement phase"
        class="inline-flex rounded-xl border border-[var(--border)] bg-[var(--surface)] p-1"
      >
        <button
          type="button"
          onclick={() => selectPhase('foreground')}
          class="min-h-[36px] rounded-lg px-3 text-xs font-semibold transition-colors {measureStore.activePhase ===
          'foreground'
            ? 'bg-[var(--accent)]/20 text-[var(--accent)]'
            : 'text-[var(--text-muted)] hover:text-[var(--text)]'}"
        >
          Foreground
        </button>
        <button
          type="button"
          onclick={() => selectPhase('background')}
          class="min-h-[36px] rounded-lg px-3 text-xs font-semibold transition-colors {measureStore.activePhase ===
          'background'
            ? 'bg-[var(--accent)]/20 text-[var(--accent)]'
            : 'text-[var(--text-muted)] hover:text-[var(--text)]'}"
        >
          Background
        </button>
      </div>
    </div>

    <!-- Hero Survey Gauges + Quick Action Strip -->
    <HeroGauges
      onToggleAcquisition={handleToggleAcquisition}
      onReset={handleReset}
      onOpenReport={() => (reportOpen = true)}
      doseElevatedThresholdUsvH={DOSE_ELEVATED_THRESHOLD_USV_H}
      doseAlarmThresholdUsvH={DOSE_ALARM_THRESHOLD_USV_H}
    />

    <!-- Preset / H:M:S Acquisition Timer Card -->
    <section
      aria-label="Acquisition timer"
      class="space-y-3 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-4"
    >
      <div class="flex flex-wrap items-center justify-between gap-2">
        <div class="flex items-center gap-2">
          <Clock class="h-4 w-4 text-[var(--accent)]" />
          <h2 class="text-xs font-semibold tracking-wider text-[var(--text)] uppercase">
            Acquisition Timer
          </h2>
          {#if timerRunning}
            <span
              class="inline-flex items-center gap-1 rounded-full bg-[var(--success)]/15 px-2 py-0.5 text-[10px] font-bold text-[var(--success)] uppercase"
            >
              <Radio class="h-3 w-3 animate-pulse" />
              Active
            </span>
          {/if}
        </div>

        <div class="num-mono flex items-center gap-2 text-xs">
          {#if isInfinitePreset}
            <span class="inline-flex items-center gap-1 font-semibold text-[var(--text)]">
              <InfinityIcon class="h-3.5 w-3.5 text-[var(--accent)]" />
              {formatHms(timerElapsedSec)} elapsed
            </span>
          {:else}
            <span class="font-semibold text-[var(--text)]">
              {formatHms(remainingSec ?? 0)} left
            </span>
            <span class="text-[var(--text-muted)]">
              / {formatHms(targetDurationSec)}
            </span>
          {/if}
        </div>
      </div>

      <!-- Quick Preset Chips -->
      <div class="flex flex-wrap gap-1.5">
        {#each TIMER_PRESETS as preset (preset.id)}
          {@const selected = targetDurationSec === preset.seconds}
          <button
            type="button"
            onclick={() => applyPreset(preset.seconds)}
            class="min-h-[38px] min-w-[48px] rounded-xl border px-3 text-xs font-bold transition-colors {selected
              ? 'border-[var(--accent)] bg-[var(--accent)]/20 text-[var(--accent)]'
              : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)] hover:border-[var(--text-muted)] hover:text-[var(--text)]'}"
          >
            {preset.label}
          </button>
        {/each}
      </div>

      <!-- H / M / S NumericStepper Inputs -->
      <div class="grid grid-cols-3 gap-2">
        <NumericStepper
          label="Hours"
          unit="h"
          min={0}
          max={23}
          step={1}
          precision={0}
          bind:value={timerHours}
          disabled={timerRunning}
        />
        <NumericStepper
          label="Minutes"
          unit="m"
          min={0}
          max={59}
          step={1}
          precision={0}
          bind:value={timerMinutes}
          disabled={timerRunning}
        />
        <NumericStepper
          label="Seconds"
          unit="s"
          min={0}
          max={59}
          step={5}
          precision={0}
          bind:value={timerSeconds}
          disabled={timerRunning}
        />
      </div>

      <!-- Countdown Progress Bar -->
      {#if !isInfinitePreset}
        <div class="space-y-1">
          <div class="h-2 w-full overflow-hidden rounded-full bg-[var(--bg)]">
            <div
              class="h-full rounded-full transition-[width] duration-200 {timerRunning
                ? 'bg-[var(--accent)]'
                : progressPct >= 100
                  ? 'bg-[var(--success)]'
                  : 'bg-[var(--text-muted)]'}"
              style="width: {progressPct.toFixed(1)}%;"
            ></div>
          </div>
          <div class="num-mono flex justify-between text-[10px] text-[var(--text-muted)]">
            <span>Elapsed {formatHms(timerElapsedSec)}</span>
            <span>{progressPct.toFixed(0)}%</span>
          </div>
        </div>
      {/if}
    </section>

    <!-- Live Strip Charts Section -->
    <section aria-label="Live survey strip charts" class="space-y-2.5">
      <div class="flex items-center justify-between gap-2">
        <div class="flex items-center gap-2">
          <h2 class="text-xs font-semibold tracking-wider text-[var(--text-muted)] uppercase">
            Live Rolling Trends
          </h2>
          <span class="rounded-md bg-[var(--surface)] px-2 py-0.5 text-[10px] text-[var(--text-muted)]">
            {cpsSeries.sourceLabel}
          </span>
        </div>

        <!-- 2-up / Stacked Layout Switch (visible on tablet/landscape >= md) -->
        <div
          role="group"
          aria-label="Chart layout"
          class="hidden items-center gap-1 rounded-xl border border-[var(--border)] bg-[var(--surface)] p-0.5 md:inline-flex"
        >
          <button
            type="button"
            onclick={() => (chartLayout = 'two-up')}
            aria-label="Two-column chart grid"
            class="flex min-h-[32px] items-center gap-1 rounded-lg px-2.5 text-[11px] font-semibold transition-colors {chartLayout ===
            'two-up'
              ? 'bg-[var(--accent)]/20 text-[var(--accent)]'
              : 'text-[var(--text-muted)] hover:text-[var(--text)]'}"
          >
            <Columns2 class="h-3.5 w-3.5" />
            <span>2-Up</span>
          </button>
          <button
            type="button"
            onclick={() => (chartLayout = 'stacked')}
            aria-label="Stacked full-width charts"
            class="flex min-h-[32px] items-center gap-1 rounded-lg px-2.5 text-[11px] font-semibold transition-colors {chartLayout ===
            'stacked'
              ? 'bg-[var(--accent)]/20 text-[var(--accent)]'
              : 'text-[var(--text-muted)] hover:text-[var(--text)]'}"
          >
            <Rows3 class="h-3.5 w-3.5" />
            <span>Stacked</span>
          </button>
        </div>
      </div>

      <div
        class="grid grid-cols-1 gap-3 {chartLayout === 'two-up' ? 'md:grid-cols-2' : ''}"
      >
        <StripChart
          timestamps={cpsSeries.timestamps}
          values={cpsSeries.values}
          label="Count Rate"
          subtitle="Instantaneous gross rate"
          unit="cps"
          color="var(--plot-series-0)"
          precision={1}
          height={136}
        />

        <StripChart
          timestamps={doseSeries.timestamps}
          values={doseSeries.values}
          label="Dose Rate"
          subtitle="Ambient dose equivalent"
          unit="µSv/h"
          color="var(--plot-series-1)"
          threshold={DOSE_ALARM_THRESHOLD_USV_H}
          precision={3}
          height={136}
        />

        <div class={chartLayout === 'two-up' ? 'md:col-span-2' : ''}>
          <StripChart
            timestamps={trendSeries.timestamps}
            values={trendSeries.values}
            label={trendSeries.label}
            subtitle={trendSeries.subtitle}
            unit="cps"
            color="var(--plot-series-2)"
            precision={1}
            height={128}
          />
        </div>
      </div>
    </section>
  </div>
</div>

<N42ReportSheet open={reportOpen} onClose={() => (reportOpen = false)} />
