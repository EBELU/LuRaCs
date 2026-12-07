<script lang="ts">
  import { Marked, type Tokens } from 'marked';
  import {
    BookMarked,
    BookOpen,
    ChevronRight,
    FileText,
    ListTree,
    Loader2,
    X,
  } from '@lucide/svelte';
  import { docs as docsBridge, type DocTopicDto } from '$lib/bridge';
  import { appStore } from '$lib/stores';

  interface Props {
    onClose?: () => void;
  }

  let { onClose }: Props = $props();

  const BIBLIOGRAPHY_ID = '__bibliography__';

  interface TocHeading {
    id: string;
    text: string;
    depth: 1 | 2 | 3;
  }

  interface RenderedMarkdown {
    html: string;
    headings: TocHeading[];
  }

  function escapeHtml(raw: string): string {
    return raw
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;')
      .replace(/'/g, '&#39;');
  }

  function decodeHtmlEntities(raw: string): string {
    return raw
      .replace(/&amp;/g, '&')
      .replace(/&lt;/g, '<')
      .replace(/&gt;/g, '>')
      .replace(/&quot;/g, '"')
      .replace(/&#39;/g, "'")
      .replace(/&#x27;/gi, "'");
  }

  function stripHtmlTags(html: string): string {
    return decodeHtmlEntities(html.replace(/<[^>]+>/g, '')).trim();
  }

  function slugify(text: string): string {
    const base = text
      .toLowerCase()
      .replace(/&[a-z0-9#]+;/gi, '')
      .replace(/[^a-z0-9\s-]/g, '')
      .trim()
      .replace(/\s+/g, '-')
      .replace(/-+/g, '-');
    return base || 'section';
  }

  function sanitizeHtml(html: string): string {
    return html
      .replace(/<script\b[^<]*(?:(?!<\/script>)<[^<]*)*<\/script>/gi, '')
      .replace(/<style\b[^<]*(?:(?!<\/style>)<[^<]*)*<\/style>/gi, '')
      .replace(/<(iframe|object|embed|form|input|button|meta|link|base)\b[^>]*>.*?<\/\1>/gis, '')
      .replace(/<(iframe|object|embed|form|input|button|meta|link|base)\b[^>]*\/?>/gi, '')
      .replace(/\son[a-z]+\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)/gi, '')
      .replace(/(href|src)\s*=\s*(['"])\s*javascript:[^'"]*\2/gi, '$1=$2#$2');
  }

  function renderMarkdownSafe(source: string): RenderedMarkdown {
    const headings: TocHeading[] = [];
    const usedIds = new Map<string, number>();

    const instance = new Marked({
      gfm: true,
      breaks: false,
    });

    instance.use({
      renderer: {
        heading({ tokens, depth }: Tokens.Heading): string {
          const inlineHtml = this.parser.parseInline(tokens);
          const plainText = stripHtmlTags(inlineHtml);
          const baseSlug = slugify(plainText);
          const count = usedIds.get(baseSlug) ?? 0;
          usedIds.set(baseSlug, count + 1);
          const id = count === 0 ? `doc-${baseSlug}` : `doc-${baseSlug}-${count + 1}`;

          if (depth === 1 || depth === 2 || depth === 3) {
            headings.push({ id, text: plainText, depth });
          }

          return `<h${depth} id="${escapeHtml(id)}">${inlineHtml}</h${depth}>\n`;
        },
        html({ raw }: Tokens.HTML | Tokens.Tag): string {
          // Strip raw <script> blocks entirely; escape any other raw HTML safely
          if (/<\s*\/?\s*script\b/i.test(raw)) {
            return '';
          }
          return escapeHtml(raw);
        },
        link({ href, title, tokens }: Tokens.Link): string {
          const text = this.parser.parseInline(tokens);
          const trimmed = (href ?? '').trim();
          let safeHref = '#';
          if (/^(https?:|mailto:)/i.test(trimmed)) {
            safeHref = trimmed;
          } else if (trimmed.startsWith('#')) {
            const frag = trimmed.slice(1);
            safeHref = frag.startsWith('doc-') ? `#${frag}` : `#doc-${slugify(frag)}`;
          }
          const titleAttr = title ? ` title="${escapeHtml(title)}"` : '';
          const externalAttrs = /^https?:/i.test(safeHref)
            ? ' target="_blank" rel="noopener noreferrer"'
            : '';
          return `<a href="${escapeHtml(safeHref)}"${titleAttr}${externalAttrs}>${text}</a>`;
        },
        image({ href, title, text }: Tokens.Image): string {
          const trimmed = (href ?? '').trim();
          // Desktop egui_commonmark virtual resource URIs do not exist in mobile WebView
          if (!trimmed || trimmed.startsWith('luracs/resources/') || !/^(https?:|data:image\/|\/)/i.test(trimmed)) {
            return '';
          }
          const titleAttr = title ? ` title="${escapeHtml(title)}"` : '';
          return `<img src="${escapeHtml(trimmed)}" alt="${escapeHtml(text ?? '')}"${titleAttr} loading="lazy" />`;
        },
      },
    });

    const rawHtml = instance.parse(source, { async: false });
    return {
      html: sanitizeHtml(typeof rawHtml === 'string' ? rawHtml : ''),
      headings,
    };
  }

  function closeView(): void {
    if (onClose) {
      onClose();
    } else {
      appStore.closeSheet();
    }
  }

  let topics = $state<DocTopicDto[]>([]);
  let activeDocId = $state<string>('');
  let markdownSource = $state<string>('');
  let loadingTopics = $state(true);
  let loadingDoc = $state(false);
  let error = $state<string | null>(null);
  let tocOpen = $state(false);
  let activeHeadingId = $state<string | null>(null);
  let contentScroller = $state<HTMLDivElement | null>(null);

  const rendered = $derived<RenderedMarkdown>(
    markdownSource ? renderMarkdownSafe(markdownSource) : { html: '', headings: [] },
  );

  const activeDocTitle = $derived.by(() => {
    if (activeDocId === BIBLIOGRAPHY_ID) return 'Bibliography & References';
    return topics.find((t) => t.id === activeDocId)?.title ?? 'Documentation';
  });

  async function loadDocument(docId: string): Promise<void> {
    activeDocId = docId;
    loadingDoc = true;
    error = null;
    activeHeadingId = null;
    try {
      const md =
        docId === BIBLIOGRAPHY_ID
          ? await docsBridge.getBibliographyMarkdown()
          : await docsBridge.getDocMarkdown(docId);
      if (activeDocId === docId) {
        markdownSource = md;
        if (contentScroller) {
          contentScroller.scrollTop = 0;
        }
      }
    } catch (err) {
      if (activeDocId === docId) {
        error = err instanceof Error ? err.message : 'Failed to load documentation page';
        markdownSource = '';
      }
    } finally {
      if (activeDocId === docId) {
        loadingDoc = false;
      }
    }
  }

  $effect(() => {
    let cancelled = false;
    async function bootstrap(): Promise<void> {
      loadingTopics = true;
      error = null;
      try {
        const list = await docsBridge.listDocTopics();
        if (cancelled) return;
        topics = list;
        const initialId = list[0]?.id ?? BIBLIOGRAPHY_ID;
        await loadDocument(initialId);
      } catch (err) {
        if (!cancelled) {
          error = err instanceof Error ? err.message : 'Failed to load documentation index';
        }
      } finally {
        if (!cancelled) {
          loadingTopics = false;
        }
      }
    }
    void bootstrap();
    return () => {
      cancelled = true;
    };
  });

  function jumpToHeading(id: string): void {
    activeHeadingId = id;
    if (!contentScroller) return;
    const escaped = typeof CSS !== 'undefined' && CSS.escape ? CSS.escape(id) : id;
    const el = contentScroller.querySelector<HTMLElement>(`#${escaped}`);
    if (el) {
      el.scrollIntoView({ behavior: 'smooth', block: 'start' });
    }
    if (typeof window !== 'undefined' && window.innerWidth < 768) {
      tocOpen = false;
    }
  }

  function handleKeyDown(event: KeyboardEvent): void {
    if (event.key === 'Escape' && !appStore.confirmModal) {
      if (tocOpen) {
        tocOpen = false;
      } else {
        closeView();
      }
    }
  }
</script>

<svelte:window onkeydown={handleKeyDown} />

<div class="flex h-full min-h-0 flex-col bg-[var(--bg)] text-[var(--text)]">
  <!-- Header -->
  <header
    class="safe-top flex shrink-0 items-center justify-between gap-2 border-b border-[var(--border)] bg-[var(--surface)] px-3 py-2.5 sm:px-4"
  >
    <div class="flex min-w-0 items-center gap-2.5">
      <div
        class="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-[var(--accent)]/15 text-[var(--accent)]"
      >
        <BookOpen class="h-5 w-5" />
      </div>
      <div class="min-w-0">
        <h1 class="truncate text-base font-semibold text-[var(--text)]">Documentation</h1>
        <p class="truncate text-xs text-[var(--text-muted)]">{activeDocTitle}</p>
      </div>
    </div>

    <div class="flex shrink-0 items-center gap-1.5">
      <button
        type="button"
        onclick={() => (tocOpen = !tocOpen)}
        disabled={rendered.headings.length === 0}
        aria-expanded={tocOpen}
        aria-label="Toggle Table of Contents"
        class="flex min-h-[44px] items-center gap-1.5 rounded-xl border px-3 text-xs font-medium transition-colors disabled:opacity-40 {tocOpen
          ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
          : 'border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] hover:border-[var(--accent)]/60'}"
      >
        <ListTree class="h-4 w-4" />
        <span>Contents</span>
        {#if rendered.headings.length > 0}
          <span
            class="num-mono rounded-full bg-[var(--bg)] px-1.5 py-0.25 text-[10px] text-[var(--text-muted)]"
          >
            {rendered.headings.length}
          </span>
        {/if}
      </button>

      <button
        type="button"
        onclick={closeView}
        aria-label="Close Documentation"
        class="flex min-h-[44px] min-w-[44px] items-center justify-center rounded-xl border border-[var(--border)] bg-[var(--surface-raised)] text-[var(--text)] transition-colors hover:border-[var(--accent)]/60"
      >
        <X class="h-5 w-5" />
      </button>
    </div>
  </header>

  <!-- Document Switcher Pills -->
  <div
    role="tablist"
    aria-label="Documentation topics"
    class="flex shrink-0 gap-1.5 overflow-x-auto border-b border-[var(--border)] bg-[var(--surface)]/70 px-3 py-2 sm:px-4"
  >
    {#each topics as topic (topic.id)}
      {@const selected = activeDocId === topic.id}
      <button
        type="button"
        role="tab"
        aria-selected={selected}
        onclick={() => loadDocument(topic.id)}
        class="flex min-h-[40px] shrink-0 items-center gap-1.5 rounded-full border px-3 text-xs font-medium transition-colors {selected
          ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
          : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)] hover:border-[var(--accent)]/40 hover:text-[var(--text)]'}"
      >
        <FileText class="h-3.5 w-3.5 shrink-0" />
        <span>{topic.title}</span>
        {#if topic.category}
          <span
            class="rounded-full bg-[var(--surface-raised)] px-1.5 py-0.25 text-[10px] text-[var(--text-muted)]"
          >
            {topic.category}
          </span>
        {/if}
      </button>
    {/each}

    <button
      type="button"
      role="tab"
      aria-selected={activeDocId === BIBLIOGRAPHY_ID}
      onclick={() => loadDocument(BIBLIOGRAPHY_ID)}
      class="flex min-h-[40px] shrink-0 items-center gap-1.5 rounded-full border px-3 text-xs font-medium transition-colors {activeDocId ===
      BIBLIOGRAPHY_ID
        ? 'border-[var(--accent)] bg-[var(--accent)]/15 text-[var(--accent)]'
        : 'border-[var(--border)] bg-[var(--bg)] text-[var(--text-muted)] hover:border-[var(--accent)]/40 hover:text-[var(--text)]'}"
    >
      <BookMarked class="h-3.5 w-3.5 shrink-0" />
      <span>Bibliography</span>
    </button>
  </div>

  <!-- Collapsible TOC Drawer + Markdown Reader -->
  <div class="relative flex min-h-0 flex-1 flex-col md:flex-row">
    {#if tocOpen && rendered.headings.length > 0}
      <aside
        aria-label="Table of Contents"
        class="scroll-smooth-touch max-h-60 shrink-0 overflow-y-auto border-b border-[var(--border)] bg-[var(--surface)] p-3 md:max-h-none md:w-64 md:border-r md:border-b-0"
      >
        <div class="mb-2 flex items-center justify-between px-1">
          <span class="text-[11px] font-semibold tracking-wider uppercase text-[var(--text-muted)]">
            Table of Contents
          </span>
          <button
            type="button"
            onclick={() => (tocOpen = false)}
            aria-label="Collapse Table of Contents"
            class="flex h-7 w-7 items-center justify-center rounded-lg text-[var(--text-muted)] hover:bg-[var(--surface-raised)] hover:text-[var(--text)]"
          >
            <X class="h-3.5 w-3.5" />
          </button>
        </div>

        <ul class="flex flex-col gap-0.5">
          {#each rendered.headings as heading (heading.id)}
            {@const isCurrent = activeHeadingId === heading.id}
            <li>
              <button
                type="button"
                onclick={() => jumpToHeading(heading.id)}
                class="flex min-h-[38px] w-full items-center gap-1.5 rounded-lg px-2 py-1.5 text-left text-xs transition-colors {heading.depth ===
                1
                  ? 'font-semibold'
                  : heading.depth === 2
                    ? 'pl-4 font-medium'
                    : 'pl-7 font-normal'} {isCurrent
                  ? 'bg-[var(--accent)]/15 text-[var(--accent)]'
                  : 'text-[var(--text-muted)] hover:bg-[var(--surface-raised)] hover:text-[var(--text)]'}"
              >
                <ChevronRight class="h-3 w-3 shrink-0 opacity-60" />
                <span class="truncate">{heading.text}</span>
              </button>
            </li>
          {/each}
        </ul>
      </aside>
    {/if}

    <!-- Scrollable Markdown Body -->
    <div
      bind:this={contentScroller}
      class="scroll-smooth-touch safe-bottom min-h-0 flex-1 overflow-y-auto px-4 py-5 sm:px-6"
    >
      <div class="mx-auto w-full max-w-3xl">
        {#if error}
          <div
            class="rounded-2xl border border-[var(--error)]/50 bg-[var(--error)]/10 p-4 text-xs text-[var(--error)]"
          >
            <p class="font-semibold">Unable to load documentation</p>
            <p class="mt-1 opacity-90">{error}</p>
          </div>
        {:else if loadingTopics || loadingDoc}
          <div class="flex items-center justify-center py-16">
            <div class="flex items-center gap-2 text-xs text-[var(--text-muted)]">
              <Loader2 class="h-4 w-4 animate-spin text-[var(--accent)]" />
              <span>Loading documentation…</span>
            </div>
          </div>
        {:else if !rendered.html}
          <div
            class="rounded-2xl border border-dashed border-[var(--border)] bg-[var(--surface)]/50 p-8 text-center text-xs text-[var(--text-muted)]"
          >
            No documentation content available for this topic.
          </div>
        {:else}
          <article class="doc-markdown">
            {@html rendered.html}
          </article>
        {/if}
      </div>
    </div>
  </div>
</div>

<style>
  :global(.doc-markdown) {
    color: var(--text);
    font-size: 0.925rem;
    line-height: 1.7;
    word-break: break-word;
  }

  :global(.doc-markdown h1) {
    margin: 0 0 1rem;
    padding-bottom: 0.5rem;
    border-bottom: 1px solid var(--border);
    font-size: 1.5rem;
    font-weight: 700;
    line-height: 1.3;
    color: var(--text);
    scroll-margin-top: 1rem;
  }

  :global(.doc-markdown h2) {
    margin: 1.75rem 0 0.75rem;
    padding-bottom: 0.35rem;
    border-bottom: 1px solid color-mix(in srgb, var(--border) 60%, transparent);
    font-size: 1.2rem;
    font-weight: 650;
    line-height: 1.35;
    color: var(--text);
    scroll-margin-top: 1rem;
  }

  :global(.doc-markdown h3) {
    margin: 1.35rem 0 0.5rem;
    font-size: 1.025rem;
    font-weight: 600;
    line-height: 1.4;
    color: var(--accent);
    scroll-margin-top: 1rem;
  }

  :global(.doc-markdown h4) {
    margin: 1rem 0 0.4rem;
    font-size: 0.95rem;
    font-weight: 600;
    color: var(--text);
  }

  :global(.doc-markdown p) {
    margin: 0.75rem 0;
    color: var(--text);
  }

  :global(.doc-markdown ul),
  :global(.doc-markdown ol) {
    margin: 0.75rem 0;
    padding-left: 1.4rem;
  }

  :global(.doc-markdown ul) {
    list-style-type: disc;
  }

  :global(.doc-markdown ol) {
    list-style-type: decimal;
  }

  :global(.doc-markdown li) {
    margin: 0.35rem 0;
  }

  :global(.doc-markdown li > p) {
    margin: 0.25rem 0;
  }

  :global(.doc-markdown strong) {
    font-weight: 650;
    color: var(--text);
  }

  :global(.doc-markdown em) {
    color: var(--text);
  }

  :global(.doc-markdown a) {
    color: var(--accent);
    text-decoration: underline;
    text-underline-offset: 2px;
  }

  :global(.doc-markdown a:hover) {
    color: var(--accent-hover);
  }

  :global(.doc-markdown code) {
    font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
    font-size: 0.84em;
    padding: 0.15rem 0.4rem;
    border-radius: 0.4rem;
    border: 1px solid color-mix(in srgb, var(--border) 75%, transparent);
    background-color: var(--surface);
    color: var(--accent);
  }

  :global(.doc-markdown pre) {
    margin: 1rem 0;
    padding: 0.9rem 1rem;
    overflow-x: auto;
    border-radius: 0.75rem;
    border: 1px solid var(--border);
    background-color: var(--surface);
  }

  :global(.doc-markdown pre code) {
    padding: 0;
    border: none;
    background: transparent;
    color: var(--text);
    font-size: 0.82rem;
    line-height: 1.55;
  }

  :global(.doc-markdown blockquote) {
    margin: 1rem 0;
    padding: 0.6rem 1rem;
    border-left: 3px solid var(--accent);
    border-radius: 0 0.75rem 0.75rem 0;
    background-color: var(--surface);
    color: var(--text-muted);
  }

  :global(.doc-markdown blockquote p) {
    margin: 0.25rem 0;
    color: var(--text-muted);
  }

  :global(.doc-markdown hr) {
    margin: 1.5rem 0;
    border: 0;
    border-top: 1px solid var(--border);
  }

  :global(.doc-markdown table) {
    width: 100%;
    margin: 1rem 0;
    border-collapse: collapse;
    font-size: 0.85rem;
    overflow-x: auto;
    display: block;
  }

  :global(.doc-markdown th),
  :global(.doc-markdown td) {
    border: 1px solid var(--border);
    padding: 0.5rem 0.75rem;
    text-align: left;
  }

  :global(.doc-markdown th) {
    background-color: var(--surface);
    font-weight: 600;
    color: var(--text);
  }

  :global(.doc-markdown tr:nth-child(even) td) {
    background-color: color-mix(in srgb, var(--surface) 45%, transparent);
  }
</style>
