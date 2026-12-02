<script lang="ts">
  import { onMount } from 'svelte';
  import {
    exportSampleSpectrumViaSaf,
    importPmtilesViaSaf,
    listLocalPmtiles,
    probePmtilesRange,
    type LocalPmtilesFile,
    type PmtilesRangeProbeResult,
    type SavedFileResult,
  } from '../bridge';

  let archives = $state<LocalPmtilesFile[]>([]);
  let loading = $state(false);
  let importing = $state(false);
  let exporting = $state(false);
  let probingFor = $state<string | null>(null);

  let error = $state<string | null>(null);
  let exportResult = $state<SavedFileResult | null>(null);
  let probeResult = $state<PmtilesRangeProbeResult | null>(null);

  function formatBytes(n: number): string {
    if (n < 1024) return `${n} B`;
    if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
    return `${(n / (1024 * 1024)).toFixed(2)} MB`;
  }

  async function refreshArchives() {
    loading = true;
    error = null;
    try {
      archives = await listLocalPmtiles();
    } catch (err) {
      error = err instanceof Error ? err.message : String(err);
    } finally {
      loading = false;
    }
  }

  async function handleImportSaf() {
    importing = true;
    error = null;
    try {
      await importPmtilesViaSaf();
      await refreshArchives();
    } catch (err) {
      error = err instanceof Error ? err.message : String(err);
    } finally {
      importing = false;
    }
  }

  async function handleExportSaf() {
    exporting = true;
    error = null;
    exportResult = null;
    try {
      exportResult = await exportSampleSpectrumViaSaf();
    } catch (err) {
      error = err instanceof Error ? err.message : String(err);
    } finally {
      exporting = false;
    }
  }

  async function handleProbeRange(name: string) {
    probingFor = name;
    error = null;
    probeResult = null;
    try {
      probeResult = await probePmtilesRange(name, 0, 31);
    } catch (err) {
      error = err instanceof Error ? err.message : String(err);
    } finally {
      probingFor = null;
    }
  }

  onMount(() => {
    refreshArchives();
  });
</script>

<div class="flex flex-col gap-3.5 pb-4">
  <!-- SAF Import / Export Test Card -->
  <section class="rounded-2xl bg-[#111827] border border-slate-800/90 p-3.5 shadow-lg">
    <h2 class="text-sm font-semibold text-slate-100 mb-1">Android SAF File I/O</h2>
    <p class="text-xs text-slate-400 mb-3">
      Imports files via <code class="font-mono text-slate-300">ACTION_OPEN_DOCUMENT</code> into
      app-private <code class="font-mono text-cyan-300">pmtiles/</code> storage and exports a
      snapshot via <code class="font-mono text-slate-300">ACTION_CREATE_DOCUMENT</code>.
    </p>

    <div class="grid grid-cols-2 gap-2">
      <button
        type="button"
        onclick={handleImportSaf}
        disabled={importing}
        class="h-10 px-3 rounded-xl bg-cyan-500/20 hover:bg-cyan-500/30 border border-cyan-500/40 text-xs font-semibold text-cyan-200 active:scale-[0.98] disabled:opacity-60"
      >
        {importing ? 'Importing…' : 'Import File (SAF)'}
      </button>

      <button
        type="button"
        onclick={handleExportSaf}
        disabled={exporting}
        class="h-10 px-3 rounded-xl bg-slate-800 hover:bg-slate-700 border border-slate-700 text-xs font-semibold text-slate-100 active:scale-[0.98] disabled:opacity-60"
      >
        {exporting ? 'Saving…' : 'Export Snapshot (SAF)'}
      </button>
    </div>

    {#if exportResult}
      <div class="mt-2.5 rounded-xl bg-emerald-950/40 border border-emerald-700/50 p-2.5 text-xs font-mono text-emerald-200 break-all">
        Saved {exportResult.display_name} ({formatBytes(exportResult.bytes_written)})
      </div>
    {/if}

    {#if error}
      <div class="mt-2.5 rounded-xl bg-rose-950/50 border border-rose-800/60 p-2.5 text-xs text-rose-200 break-all">
        {error}
      </div>
    {/if}
  </section>

  <!-- Local PMTiles Archives & Range 206 Verification -->
  <section class="rounded-2xl bg-[#111827] border border-slate-800/90 p-3.5 shadow-lg">
    <div class="flex items-center justify-between gap-2 mb-3">
      <div>
        <h3 class="text-sm font-semibold text-slate-100">Local pmtiles-local:// Archives</h3>
        <p class="text-xs text-slate-400">Tests file-backed HTTP 206 Partial Content reads.</p>
      </div>
      <button
        type="button"
        onclick={refreshArchives}
        disabled={loading}
        class="h-9 px-3 rounded-xl bg-slate-800 hover:bg-slate-700 border border-slate-700 text-xs font-semibold text-slate-100 shrink-0 disabled:opacity-60"
      >
        {loading ? '…' : 'Refresh'}
      </button>
    </div>

    {#if archives.length === 0}
      <div class="rounded-xl bg-[#0b0f17] border border-dashed border-slate-800 p-4 text-center text-xs text-slate-500">
        No local archives yet. Tap <span class="text-slate-300 font-medium">Import File (SAF)</span> to copy one in.
      </div>
    {:else}
      <ul class="flex flex-col gap-2">
        {#each archives as file}
          <li class="rounded-xl bg-[#0b0f17] border border-slate-800/80 p-3 flex items-center justify-between gap-2">
            <div class="min-w-0">
              <div class="text-sm font-medium text-slate-100 truncate">{file.name}</div>
              <div class="text-[11px] font-mono text-slate-400">{formatBytes(file.size_bytes)}</div>
            </div>
            <button
              type="button"
              onclick={() => handleProbeRange(file.name)}
              disabled={probingFor !== null}
              class="h-9 px-3 rounded-lg bg-emerald-500/20 hover:bg-emerald-500/30 border border-emerald-500/40 text-xs font-semibold text-emerald-200 shrink-0 disabled:opacity-50"
            >
              {probingFor === file.name ? 'Probing…' : 'Test Range 206'}
            </button>
          </li>
        {/each}
      </ul>
    {/if}

    {#if probeResult}
      <div class="mt-3 rounded-xl bg-[#0b0f17] border border-emerald-700/50 p-2.5 text-xs font-mono text-emerald-200 break-all">
        <div class="flex items-center justify-between text-[10px] uppercase text-emerald-400/80 mb-1">
          <span>HTTP {probeResult.status} · {probeResult.byte_length} B</span>
          <span>{probeResult.content_range ?? 'no Content-Range'}</span>
        </div>
        <div class="text-[11px] text-slate-300">{probeResult.preview}</div>
      </div>
    {/if}
  </section>
</div>
