<div class="flex flex-col gap-3.5 pb-4">
  <section class="rounded-2xl bg-[#111827] border border-slate-800/90 p-5 shadow-lg">
    <div class="flex items-center gap-2.5 mb-3">
      <div class="w-9 h-9 rounded-xl bg-emerald-500/15 border border-emerald-500/30 flex items-center justify-center text-emerald-300">
        <svg class="w-5 h-5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8">
          <path stroke-linecap="round" stroke-linejoin="round" d="M9 20l-5.447-2.724A1 1 0 013 16.382V5.618a1 1 0 011.447-.894L9 7m0 13l6-3m-6 3V7m6 10l5.447 2.724A1 1 0 0021 18.382V7.618a1 1 0 00-.553-.894L15 4m0 13V4m0 0L9 7" />
        </svg>
      </div>
      <div>
        <h2 class="text-sm font-semibold text-slate-100">Offline Survey Map</h2>
        <p class="text-[11px] text-slate-400">Starter placeholder · MapLibre GL JS</p>
      </div>
    </div>

    <div class="h-48 rounded-xl bg-[#0b0f17] border border-dashed border-slate-700/80 flex flex-col items-center justify-center text-center px-5">
      <span class="text-xs font-mono uppercase tracking-wider text-emerald-300 mb-1.5">
        MapLibre GL JS + pmtiles-local://
      </span>
      <p class="text-xs text-slate-400 max-w-xs leading-relaxed">
        Planned offline vector basemap using MapLibre GL JS backed by the Rust
        <code class="font-mono text-slate-300">pmtiles-local://</code> HTTP Range protocol for
        local <code class="font-mono text-slate-300">.pmtiles</code> archives and live GPS dose-rate
        track overlays.
      </p>
    </div>
  </section>
</div>
