<script lang="ts">
  import SpectrumPlot from './SpectrumPlot.svelte';
  import {
    SPECTRUM_CHANNELS,
    startSpectrumStream,
    stopSpectrumStream,
  } from '../bridge';

  interface Props {
    streaming: boolean;
    frameCount: number;
    onStreamChange: (streaming: boolean, frameCount: number) => void;
  }

  let { streaming, frameCount, onStreamChange }: Props = $props();

  // $state.raw avoids Svelte deep-proxying the 1024-element Float32Array
  let spectrum = $state.raw<Float32Array>(new Float32Array(SPECTRUM_CHANNELS));
  let logScale = $state(false);
  let totalCounts = $state(0);
  let peakChannel = $state(0);
  let peakCounts = $state(0);
  let streamError = $state<string | null>(null);
  let busy = $state(false);

  // Inputs to test mobile touch / soft-keyboard focus & typing
  let runName = $state('Cs137_Check_01');
  let peakKev = $state('661.7');

  async function toggleStream() {
    if (busy) return;
    busy = true;
    streamError = null;

    try {
      if (streaming) {
        await stopSpectrumStream();
        onStreamChange(false, frameCount);
      } else {
        let localFrames = 0;
        onStreamChange(true, 0);
        await startSpectrumStream((samples) => {
          localFrames += 1;
          spectrum = samples;

          let sum = 0;
          let maxVal = -1;
          let maxIdx = 0;
          for (let i = 0; i < samples.length; i++) {
            const v = samples[i];
            sum += v;
            if (v > maxVal) {
              maxVal = v;
              maxIdx = i;
            }
          }
          totalCounts = Math.round(sum);
          peakChannel = maxIdx;
          peakCounts = Math.round(maxVal);
          onStreamChange(true, localFrames);
        });
      }
    } catch (err) {
      streamError = err instanceof Error ? err.message : String(err);
      onStreamChange(false, frameCount);
    } finally {
      busy = false;
    }
  }
</script>

<div class="flex flex-col gap-3.5 pb-4">
  <!-- Live Spectrum Card -->
  <section class="rounded-2xl bg-[#111827] border border-slate-800/90 p-3.5 shadow-lg">
    <div class="flex items-center justify-between gap-2 mb-2.5">
      <div>
        <h2 class="text-sm font-semibold text-slate-100 tracking-tight">Live 1D Spectrum</h2>
        <p class="text-[11px] text-slate-400">Imperative uPlot · Binary Channel stream</p>
      </div>
      <div class="inline-flex rounded-lg bg-[#0b0f17] p-0.5 border border-slate-800">
        <button
          type="button"
          onclick={() => (logScale = false)}
          class="px-2.5 py-1 text-[11px] font-medium rounded-md transition-colors {!logScale
            ? 'bg-cyan-500/20 text-cyan-300'
            : 'text-slate-400 hover:text-slate-200'}"
        >
          Lin
        </button>
        <button
          type="button"
          onclick={() => (logScale = true)}
          class="px-2.5 py-1 text-[11px] font-medium rounded-md transition-colors {logScale
            ? 'bg-cyan-500/20 text-cyan-300'
            : 'text-slate-400 hover:text-slate-200'}"
        >
          Log
        </button>
      </div>
    </div>

    <SpectrumPlot {spectrum} {frameCount} {logScale} />

    <!-- HUD Metrics -->
    <div class="grid grid-cols-3 gap-2 mt-3">
      <div class="rounded-xl bg-[#0b0f17] border border-slate-800/80 px-2.5 py-2">
        <div class="text-[10px] uppercase tracking-wider text-slate-500">Total Cts</div>
        <div class="text-sm font-mono font-semibold text-slate-100 tabular-nums">
          {totalCounts.toLocaleString()}
        </div>
      </div>
      <div class="rounded-xl bg-[#0b0f17] border border-slate-800/80 px-2.5 py-2">
        <div class="text-[10px] uppercase tracking-wider text-slate-500">Peak Ch</div>
        <div class="text-sm font-mono font-semibold text-cyan-300 tabular-nums">
          {peakChannel} <span class="text-[10px] text-slate-500">({peakCounts})</span>
        </div>
      </div>
      <div class="rounded-xl bg-[#0b0f17] border border-slate-800/80 px-2.5 py-2">
        <div class="text-[10px] uppercase tracking-wider text-slate-500">Frames</div>
        <div class="text-sm font-mono font-semibold text-emerald-300 tabular-nums">
          {frameCount}
        </div>
      </div>
    </div>

    {#if streamError}
      <div class="mt-2.5 rounded-xl bg-rose-950/50 border border-rose-800/60 px-3 py-2 text-xs text-rose-200">
        {streamError}
      </div>
    {/if}

    <button
      type="button"
      onclick={toggleStream}
      disabled={busy}
      class="mt-3 w-full h-12 rounded-xl font-semibold text-sm tracking-wide transition-all active:scale-[0.99] disabled:opacity-60 {streaming
        ? 'bg-rose-500/20 text-rose-200 border border-rose-500/50 hover:bg-rose-500/30'
        : 'bg-cyan-500 text-slate-950 hover:bg-cyan-400 shadow-md shadow-cyan-500/20'}"
    >
      {#if busy}
        Working…
      {:else if streaming}
        Stop Spectrum Stream
      {:else}
        Start Spectrum Stream (~5 Hz)
      {/if}
    </button>
  </section>

  <!-- Touch & Mobile Keyboard Test Card -->
  <section class="rounded-2xl bg-[#111827] border border-slate-800/90 p-3.5 shadow-lg">
    <div class="flex items-center justify-between mb-2.5">
      <h3 class="text-sm font-semibold text-slate-100">Acquisition Parameters</h3>
      <span class="text-[10px] font-mono text-slate-500">Touch / IME Test</span>
    </div>

    <div class="grid grid-cols-1 sm:grid-cols-2 gap-3">
      <label class="flex flex-col gap-1.5">
        <span class="text-xs font-medium text-slate-300">Run Name</span>
        <input
          type="text"
          bind:value={runName}
          placeholder="Enter run name"
          autocomplete="off"
          class="h-11 w-full rounded-xl bg-[#0b0f17] border border-slate-700/80 px-3 text-sm text-slate-100 placeholder:text-slate-500 focus:border-cyan-400 focus:outline-none focus:ring-2 focus:ring-cyan-500/20"
        />
      </label>

      <label class="flex flex-col gap-1.5">
        <span class="text-xs font-medium text-slate-300">Peak keV</span>
        <input
          type="number"
          inputmode="decimal"
          step="0.1"
          bind:value={peakKev}
          placeholder="661.7"
          class="h-11 w-full rounded-xl bg-[#0b0f17] border border-slate-700/80 px-3 text-sm font-mono text-slate-100 placeholder:text-slate-500 focus:border-cyan-400 focus:outline-none focus:ring-2 focus:ring-cyan-500/20"
        />
      </label>
    </div>

    <p class="mt-2.5 text-[11px] text-slate-400 font-mono truncate">
      Active: {runName || '—'} · Target {peakKev || '—'} keV
    </p>
  </section>
</div>
