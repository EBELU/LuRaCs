<script lang="ts">
  import {
    ArrowDownToLine,
    Check,
    Copy,
    Loader2,
    RefreshCw,
    ScrollText,
    Search,
    Share2,
    Trash2,
    X,
  } from '@lucide/svelte';
  import { logs as logsBridge } from '$lib/bridge';
  import { appStore } from '$lib/stores';

  interface Props {
    onClose?: () => void;
  }

  let { onClose }: Props = $props();

  type LogLevel = 'ERROR' | 'WARN' | 'INFO' | 'DEBUG' | 'TRACE';
  type FilterLevel = 'ALL' | LogLevel;

  interface ParsedLogLine {
    index: number;
    raw: string;
    timestamp: string | null;
    level: LogLevel;
    target: string | null;
    message: string;
    fields: string | null;
  }

  const LEVELS: readonly FilterLevel[] = ['ALL', 'ERROR', 'WARN', 'INFO', 'DEBUG', 'TRACE'];
  const POLL_INTERVAL_MS = 2000;
  const LOG_FETCH_LIMIT = 1500;

  function normalizeLevel(raw: string): LogLevel {
    const up = raw.trim().toUpperCase();
    if (up === 'ERROR' || up === 'ERR') return 'ERROR';
    if (up === 'WARN' || up === 'WARNING') return 'WARN';
    if (up === 'DEBUG' || up === 'DBG') return 'DEBUG';
    if (up === 'TRACE' || up === 'TRC') return 'TRACE';
    return 'INFO';
  }

  function parseLogLine(raw: string, index: number): ParsedLogLine {
    let rest = raw.trim();
    let timestamp: string | null = null;
    let level: LogLevel = 'INFO';
    let target: string | null = null;
    let fields: string | null = null;

    // Optional leading ISO or HH:MM:SS timestamp
    const tsMatch = rest.match(
      /^(\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}(?:\.\d+)?Z?|\d{2}:\d{2}:\d{2}(?:\.\d+)?)\s+(.*)$/,
    );
    if (tsMatch) {
      timestamp = tsMatch[1];
      rest = tsMatch[2].trim();
    }

    // Level token: "[INFO ] ..." or "[INFO] ..." or "INFO ..."
    const bracketLevel = rest.match(/^\[(ERROR|WARN|WARNING|INFO|DEBUG|TRACE)\s*\]\s*(.*)$/i);
    if (bracketLevel) {
      level = normalizeLevel(bracketLevel[1]);
      rest = bracketLevel[2];
    } else {
      const bareLevel = rest.match(/^(ERROR|WARN|INFO|DEBUG|TRACE)\s+(.*)$/i);
      if (bareLevel) {
        level = normalizeLevel(bareLevel[1]);
        rest = bareLevel[2];
      }
    }

    // Optional structured fields separator " | k=v ..."
    const pipeIdx = rest.lastIndexOf(' | ');
    if (pipeIdx > 0) {
      fields = rest.slice(pipeIdx + 3).trim() || null;
      rest = rest.slice(0, pipeIdx);
    }

    // Optional Rust tracing target "luracs_core::module: message"
    const targetMatch = rest.match(/^([a-zA-Z0-9_.:/-]+::[a-zA-Z0-9_.:/-]+|[a-z0-9_]+):\s+(.*)$/);
    if (targetMatch) {
      target = targetMatch[1];
      rest = targetMatch[2];
    }

    return {
      index,
      raw,
      timestamp,
      level,
      target,
      message: rest || raw,
      fields,
    };
  }

  function levelBadgeClass(level: LogLevel): string {
    switch (level) {
      case 'ERROR':
        return 'border-[var(--error)]/50 bg-[var(--error)]/15 text-[var(--error)]';
      case 'WARN':
        return 'border-[var(--warning)]/50 bg-[var(--warning)]/15 text-[var(--warning)]';
      case 'INFO':
        return 'border-[var(--accent)]/45 bg-[var(--accent)]/15 text-[var(--accent)]';
      case 'DEBUG':
        return 'border-[var(--success)]/45 bg-[var(--success)]/15 text-[var(--success)]';
      case 'TRACE':
        return 'border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text-muted)]';
    }
  }

  function rowAccentClass(level: LogLevel): string {
    switch (level) {
      case 'ERROR':
        return 'border-l-[var(--error)] bg-[var(--error)]/5';
      case 'WARN':
        return 'border-l-[var(--warning)] bg-[var(--warning)]/5';
      case 'DEBUG':
        return 'border-l-[var(--success)]/60';
      case 'TRACE':
        return 'border-l-[var(--border)] opacity-80';
      default:
        return 'border-l-[var(--accent)]/50';
    }
  }

  function closeView(): void {
    if (onClose) {
      onClose();
    } else {
      appStore.closeSheet();
    }
  }

  let rawLines = $state<string[]>([]);
  let loading = $state(true);
  let refreshing = $state(false);
  let sharing = $state(false);
  let copied = $state(false);
  let error = $state<string | null>(null);
  let levelFilter = $state<FilterLevel>('ALL');
  let searchQuery = $state('');
  let autoScroll = $state(true);
  let logContainer = $state<HTMLDivElement | null>(null);

  let copyResetTimer: ReturnType<typeof setTimeout> | null = null;

  const parsedLines = $derived<ParsedLogLine[]>(
    rawLines.map((line, idx) => parseLogLine(line, idx + 1)),
  );

  const levelCounts = $derived.by(() => {
    const counts: Record<FilterLevel, number> = {
      ALL: parsedLines.length,
      ERROR: 0,
      WARN: 0,
      INFO: 0,
      DEBUG: 0,
      TRACE: 0,
    };
    for (const item of parsedLines) {
      counts[item.level] += 1;
    }
    return counts;
  });

  const filteredLines = $derived.by(() => {
    const q = searchQuery.trim().toLowerCase();
    return parsedLines.filter((entry) => {
      if (levelFilter !== 'ALL' && entry.level !== levelFilter) {
        return false;
      }
      if (!q) return true;
      return (
        entry.raw.toLowerCase().includes(q) ||
        entry.message.toLowerCase().includes(q) ||
        (entry.target !== null && entry.target.toLowerCase().includes(q)) ||
        (entry.fields !== null && entry.fields.toLowerCase().includes(q))
      );
    });
  });

  async function fetchLogs(showSpinner = false): Promise<void> {
    if (showSpinner) refreshing = true;
    try {
      const next = await logsBridge.getSystemLogs(LOG_FETCH_LIMIT);
      rawLines = next;
      error = null;
    } catch (err) {
      error = err instanceof Error ? err.message : 'Failed to load system logs';
    } finally {
      loading = false;
      refreshing = false;
    }
  }

  $effect(() => {
    void fetchLogs(false);
    const interval = setInterval(() => {
      void fetchLogs(false);
    }, POLL_INTERVAL_MS);

    return () => {
      clearInterval(interval);
      if (copyResetTimer !== null) {
        clearTimeout(copyResetTimer);
      }
    };
  });

  $effect(() => {
    // Track length and autoScroll to pin viewport to newest entries
    const count = filteredLines.length;
    if (autoScroll && count > 0 && logContainer) {
      queueMicrotask(() => {
        if (logContainer) {
          logContainer.scrollTop = logContainer.scrollHeight;
        }
      });
    }
  });

  function handleScroll(): void {
    if (!logContainer || !autoScroll) return;
    const distanceFromBottom =
      logContainer.scrollHeight - logContainer.scrollTop - logContainer.clientHeight;
    if (distanceFromBottom > 48) {
      autoScroll = false;
    }
  }

  function toggleAutoScroll(): void {
    autoScroll = !autoScroll;
    if (autoScroll && logContainer) {
      logContainer.scrollTop = logContainer.scrollHeight;
    }
  }

  async function handleClearLogs(): Promise<void> {
    const confirmed = await appStore.confirm({
      title: 'Clear System Logs',
      message: 'Remove all buffered diagnostic log entries from memory?',
      confirmLabel: 'Clear Logs',
      cancelLabel: 'Cancel',
      destructive: true,
    });
    if (!confirmed) return;

    try {
      await logsBridge.clearSystemLogs();
      rawLines = [];
      appStore.pushToast('System log buffer cleared', 'info', 'Logs');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to clear logs',
        'error',
        'Logs',
      );
    }
  }

  async function handleCopyLogs(): Promise<void> {
    const text =
      filteredLines.length > 0
        ? filteredLines.map((l) => l.raw).join('\n')
        : '(No matching log entries)';
    try {
      if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text);
        copied = true;
        if (copyResetTimer !== null) clearTimeout(copyResetTimer);
        copyResetTimer = setTimeout(() => {
          copied = false;
        }, 2000);
        appStore.pushToast(
          `Copied ${filteredLines.length} log line${filteredLines.length === 1 ? '' : 's'}`,
          'success',
          'Logs',
        );
      } else {
        throw new Error('Clipboard API unavailable');
      }
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to copy logs to clipboard',
        'error',
        'Logs',
      );
    }
  }

  async function handleShareLogs(): Promise<void> {
    if (sharing) return;
    sharing = true;
    try {
      const result = await logsBridge.shareSystemLogs('share');
      const fileLabel = result.fileNames[0] ?? 'system logs';
      appStore.pushToast(`Shared ${fileLabel}`, 'success', 'Logs');
    } catch (err) {
      appStore.pushToast(
        err instanceof Error ? err.message : 'Failed to share logs',
        'error',
        'Logs',
      );
    } finally {
      sharing = false;
    }
  }

  function handleKeyDown(event: KeyboardEvent): void {
    if (event.key === 'Escape' && !appStore.confirmModal) {
      closeView();
    }
  }
</script>

<svelte:window onkeydown={handleKeyDown} />

<div class="flex h-full min-h-0 flex-col bg-[var(--bg)] text-[var(--text)]">
  <!-- Header -->
  <header
    class="safe-top flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-[var(--border)] bg-[var(--surface)] px-3 py-2.5 sm:px-4"
  >
    <div class="flex min-w-0 items-center gap-2.5">
      <div
        class="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-[var(--accent)]/15 text-[var(--accent)]"
      >
        <ScrollText class="h-5 w-5" />
      </div>
      <div class="min-w-0">
        <div class="flex items-center gap-2">
          <h1 class="truncate text-base font-semibold text-[var(--text)]">System Log</h1>
          <span
            class="num-mono rounded-full border border-[var(--border)] bg-[var(--bg)] px-2 py-0.5 text-[10px] font-semibold text-[var(--text-muted)]"
          >
            {filteredLines.length}/{rawLines.length}
          </span>
        </div>
        <p class="truncate text-xs text-[var(--text-muted)]">
          Live core &amp; bridge LogBuffer diagnostics
        </p>
      </div>
    </div>

    <div class="flex shrink-0 items-center gap-1.5">
      <button
        type="button"
        onclick={() => fetchLogs(true)}
        disabled={refreshing}
        aria-label="Refresh logs"
        title="Refresh"
        class="flex min-h-[44px] min-w-[44px] items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] transition-colors hover:border-[var(--accent)]/60 disabled:opacity-50"
      >
        <RefreshCw class="h-4 w-4 {refreshing ? 'animate-spin text-[var(--accent)]' : ''}" />
      </button>

      <button
        type="button"
        onclick={handleCopyLogs}
        aria-label="Copy logs"
        title="Copy visible logs"
        class="flex min-h-[44px] items-center gap-1.5 rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] px-3 text-xs font-medium text-[var(--text)] transition-colors hover:border-[var(--accent)]/60"
      >
        {#if copied}
          <Check class="h-4 w-4 text-[var(--success)]" />
          <span class="hidden sm:inline text-[var(--success)]">Copied</span>
        {:else}
          <Copy class="h-4 w-4" />
          <span class="hidden sm:inline">Copy</span>
        {/if}
      </button>

      <button
        type="button"
        onclick={handleShareLogs}
        disabled={sharing}
        aria-label="Share logs"
        title="Share log file"
        class="flex min-h-[44px] items-center gap-1.5 rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] px-3 text-xs font-medium text-[var(--text)] transition-colors hover:border-[var(--accent)]/60 disabled:opacity-50"
      >
        {#if sharing}
          <Loader2 class="h-4 w-4 animate-spin text-[var(--accent)]" />
        {:else}
          <Share2 class="h-4 w-4" />
        {/if}
        <span class="hidden sm:inline">Share</span>
      </button>

      <button
        type="button"
        onclick={handleClearLogs}
        disabled={rawLines.length === 0}
        aria-label="Clear logs"
        title="Clear log buffer"
        class="flex min-h-[44px] min-w-[44px] items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] transition-colors hover:border-[var(--error)]/60 hover:text-[var(--error)] disabled:opacity-40"
      >
        <Trash2 class="h-4 w-4" />
      </button>

      <button
        type="button"
        onclick={closeView}
        aria-label="Close System Log"
        class="flex min-h-[44px] min-w-[44px] items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] transition-colors hover:border-[var(--accent)]/60"
      >
        <X class="h-5 w-5" />
      </button>
    </div>
  </header>

  <!-- Filter Toolbar -->
  <div
    class="flex shrink-0 flex-col gap-2 border-b border-[var(--border)] bg-[var(--surface)]/70 px-3 py-2.5 sm:px-4"
  >
    <!-- Search + Auto-scroll row -->
    <div class="flex items-center gap-2">
      <div class="relative min-w-0 flex-1">
        <Search
          class="pointer-events-none absolute top-1/2 left-3 h-4 w-4 -translate-y-1/2 text-[var(--text-muted)]"
        />
        <input
          type="search"
          bind:value={searchQuery}
          placeholder="Filter by module, message, or field…"
          aria-label="Search logs"
          class="min-h-[44px] w-full rounded-xl border border-[var(--border)] bg-[var(--bg)] pr-10 pl-9 text-xs text-[var(--text)] placeholder:text-[var(--text-muted)] outline-none focus:border-[var(--accent)]"
        />
        {#if searchQuery}
          <button
            type="button"
            onclick={() => (searchQuery = '')}
            aria-label="Clear search"
            class="absolute top-1/2 right-1.5 flex h-8 w-8 -translate-y-1/2 items-center justify-center rounded-lg text-[var(--text-muted)] hover:text-[var(--text)]"
          >
            <X class="h-3.5 w-3.5" />
          </button>
        {/if}
      </div>

      <button
        type="button"
        role="switch"
        aria-checked={autoScroll}
        onclick={toggleAutoScroll}
        class="flex min-h-[44px] shrink-0 items-center gap-1.5 rounded-xl border px-3 text-xs font-medium transition-colors {autoScroll
          ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
          : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)] hover:text-[var(--text)]'}"
      >
        <ArrowDownToLine class="h-4 w-4" />
        <span>Auto-scroll</span>
      </button>
    </div>

    <!-- Level filter chips with counts -->
    <div class="flex gap-1.5 overflow-x-auto pb-0.5" role="tablist" aria-label="Log level filter">
      {#each LEVELS as lvl (lvl)}
        {@const selected = levelFilter === lvl}
        {@const count = levelCounts[lvl]}
        <button
          type="button"
          role="tab"
          aria-selected={selected}
          onclick={() => (levelFilter = lvl)}
          class="flex min-h-[36px] shrink-0 items-center gap-1.5 rounded-full border px-3 text-xs font-semibold transition-colors {selected
            ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
            : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)] hover:border-[var(--accent)]/40 hover:text-[var(--text)]'}"
        >
          <span>{lvl}</span>
          <span
            class="num-mono rounded-full px-1.5 py-0.25 text-[10px] {selected
              ? 'bg-[var(--accent)]/20 text-[var(--accent)]'
              : 'bg-[var(--surface-raised)] text-[var(--text-muted)]'}"
          >
            {count}
          </span>
        </button>
      {/each}
    </div>
  </div>

  <!-- Log Stream Viewport -->
  <div
    bind:this={logContainer}
    onscroll={handleScroll}
    class="scroll-smooth-touch safe-bottom min-h-0 flex-1 overflow-y-auto bg-[var(--plot-bg)] px-2 py-2 sm:px-3"
  >
    {#if error}
      <div
        class="m-2 rounded-xl border border-[var(--error)]/50 bg-[var(--error)]/10 p-3 text-xs text-[var(--error)]"
      >
        {error}
      </div>
    {/if}

    {#if loading}
      <div class="flex items-center justify-center py-12">
        <div class="flex items-center gap-2 text-xs text-[var(--text-muted)]">
          <Loader2 class="h-4 w-4 animate-spin text-[var(--accent)]" />
          <span>Loading system logs…</span>
        </div>
      </div>
    {:else if filteredLines.length === 0}
      <div class="flex flex-col items-center justify-center gap-2 py-16 text-center">
        <ScrollText class="h-8 w-8 text-[var(--text-muted)]/50" />
        <p class="text-sm font-medium text-[var(--text-muted)]">
          {rawLines.length === 0
            ? 'No log entries buffered yet'
            : 'No log entries match the current filter'}
        </p>
        {#if searchQuery || levelFilter !== 'ALL'}
          <button
            type="button"
            onclick={() => {
              searchQuery = '';
              levelFilter = 'ALL';
            }}
            class="mt-1 min-h-[40px] rounded-xl border border-[var(--border)] bg-[var(--surface)] px-3 text-xs font-medium text-[var(--accent)]"
          >
            Reset Filters
          </button>
        {/if}
      </div>
    {:else}
      <div class="flex flex-col gap-1">
        {#each filteredLines as row (row.index)}
          <div
            class="num-mono flex flex-col gap-1 rounded-lg border border-[var(--border)]/40 border-l-2 px-2.5 py-1.5 text-[11px] leading-relaxed sm:flex-row sm:items-baseline sm:gap-2 {rowAccentClass(
              row.level,
            )}"
          >
            <div class="flex shrink-0 items-center gap-1.5">
              <span class="select-none text-[10px] text-[var(--text-muted)]/70">
                {row.timestamp ?? `#${String(row.index).padStart(4, '0')}`}
              </span>
              <span
                class="inline-flex min-w-[46px] items-center justify-center rounded border px-1.5 py-0.25 text-[10px] font-bold tracking-wide {levelBadgeClass(
                  row.level,
                )}"
              >
                {row.level}
              </span>
              {#if row.target}
                <span class="max-w-[180px] truncate text-[10px] font-medium text-[var(--accent)]/90">
                  {row.target}
                </span>
              {/if}
            </div>

            <div class="min-w-0 flex-1 break-words text-[var(--text)]">
              <span>{row.message}</span>
              {#if row.fields}
                <span class="ml-1.5 text-[10px] text-[var(--text-muted)]">| {row.fields}</span>
              {/if}
            </div>
          </div>
        {/each}
      </div>
    {/if}
  </div>
</div>
