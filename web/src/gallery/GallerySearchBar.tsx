import { useEffect, useRef } from "react";
import { Layers, Loader2, Search, Sparkles, X } from "lucide-react";
import {
  SEARCH_MODE_LABELS,
  type GallerySearchMode,
  type GallerySearchResp,
  type GalleryViewMode,
  type SearchCapabilities,
} from "../lib/gallery";

/**
 * Floating museum search command popover below the public gallery topbar.
 * Supports natural-language semantic+keyword hybrid search or seamless keyword fallback.
 */
export function GallerySearchPopover({
  open,
  query,
  mode,
  loading,
  error,
  capabilities,
  suggestedTags,
  onQueryChange,
  onModeChange,
  onSubmit,
  onClose,
}: {
  open: boolean;
  query: string;
  mode: GallerySearchMode;
  loading: boolean;
  error: string | null;
  capabilities: SearchCapabilities;
  suggestedTags: string[];
  onQueryChange: (q: string) => void;
  onModeChange: (m: GallerySearchMode) => void;
  onSubmit: (q: string, modeOverride?: GallerySearchMode) => void;
  onClose: () => void;
}) {
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!open) return;
    const id = requestAnimationFrame(() => {
      inputRef.current?.focus();
      inputRef.current?.select();
    });
    return () => cancelAnimationFrame(id);
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [open, onClose]);

  if (!open) return null;

  const semanticReady = Boolean(capabilities.semantic);
  const placeholder = semanticReady
    ? "自然语言搜画面，如「海边日落」「雨夜暖灯」…"
    : "关键词搜索标题、说明、标签或地点…";

  return (
    <div
      className="pointer-events-none fixed inset-x-0 top-[62px] z-[55] flex justify-center px-3 sm:px-5"
      onPointerDown={(e) => e.stopPropagation()}
      onMouseDown={(e) => e.stopPropagation()}
    >
      <div
        role="search"
        aria-label="展厅照片检索"
        data-gallery-search-panel
        className="dh-gal-search-in pointer-events-auto w-full max-w-2xl overflow-hidden rounded-2xl border"
        style={{
          background: "var(--gal-glass-strong)",
          borderColor: "var(--gal-border-strong)",
          boxShadow: "var(--gal-paper-shadow)",
          backdropFilter: "blur(20px) saturate(145%)",
          WebkitBackdropFilter: "blur(20px) saturate(145%)",
        }}
      >
        <form
          onSubmit={(e) => {
            e.preventDefault();
            onSubmit(query);
          }}
          className="flex items-center gap-2 px-3.5 py-2.5 sm:px-4"
        >
          {loading ? (
            <Loader2 className="size-4 shrink-0 animate-spin" style={{ color: "var(--gal-accent)" }} />
          ) : semanticReady ? (
            <Sparkles className="size-4 shrink-0" style={{ color: "var(--gal-accent)" }} />
          ) : (
            <Search className="size-4 shrink-0" style={{ color: "var(--gal-ink-3)" }} />
          )}

          <input
            ref={inputRef}
            type="search"
            value={query}
            maxLength={256}
            onChange={(e) => onQueryChange(e.target.value)}
            placeholder={placeholder}
            aria-label="搜索展厅照片"
            data-gallery-search-input
            className="min-w-0 flex-1 bg-transparent text-[14px] outline-none placeholder:opacity-65"
            style={{ color: "var(--gal-ink)" }}
          />

          {query && (
            <button
              type="button"
              aria-label="清空输入"
              onClick={() => {
                onQueryChange("");
                inputRef.current?.focus();
              }}
              className="dh-gal-pill-btn inline-flex size-7 shrink-0 items-center justify-center rounded-full"
            >
              <X className="size-3.5" />
            </button>
          )}

          <button
            type="submit"
            disabled={loading || !query.trim()}
            data-gallery-search-submit
            className="inline-flex h-8 shrink-0 items-center gap-1 rounded-full px-3.5 text-xs font-medium transition disabled:opacity-40"
            style={{
              background: "var(--gal-btn-dark-bg)",
              color: "var(--gal-btn-dark-fg)",
            }}
          >
            搜索
          </button>

          <button
            type="button"
            aria-label="关闭搜索栏"
            data-gallery-search-close
            onClick={onClose}
            className="dh-gal-pill-btn inline-flex size-7 shrink-0 items-center justify-center rounded-full"
          >
            <X className="size-4" />
          </button>
        </form>

        {/* Sub-bar: Semantic readiness badge + mode switcher + quick tag pills */}
        <div
          className="flex flex-wrap items-center justify-between gap-2 border-t px-3.5 py-2 text-[11px] sm:px-4"
          style={{ borderColor: "var(--gal-border)", color: "var(--gal-ink-3)" }}
        >
          <div className="flex flex-wrap items-center gap-1.5">
            {semanticReady ? (
              <>
                <span
                  data-search-semantic-badge
                  className="inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[10.5px] font-medium"
                  style={{ background: "var(--gal-accent-soft)", color: "var(--gal-accent)" }}
                >
                  <Sparkles className="size-2.5" />
                  多模态文搜图已就绪（{capabilities.embedded_count} 张）
                </span>
                <div className="flex items-center gap-0.5 rounded-full border p-0.5" style={{ borderColor: "var(--gal-border)" }}>
                  {(["hybrid", "semantic", "keyword"] as GallerySearchMode[]).map((m) => (
                    <button
                      key={m}
                      type="button"
                      data-search-mode-btn={m}
                      data-active={mode === m ? "true" : "false"}
                      onClick={() => {
                        onModeChange(m);
                        if (query.trim()) onSubmit(query, m);
                      }}
                      className="dh-gal-pill-btn rounded-full px-2 py-0.5 text-[10.5px] font-medium"
                    >
                      {SEARCH_MODE_LABELS[m]}
                    </button>
                  ))}
                </div>
              </>
            ) : (
              <span
                data-search-keyword-badge
                className="inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[10.5px]"
                style={{ borderColor: "var(--gal-border-strong)", color: "var(--gal-ink-2)" }}
              >
                <Search className="size-2.5" />
                关键词检索（标题 / 说明 / 标签 / 地点）
              </span>
            )}
          </div>

          <span className="dh-gal-mono hidden text-[10.5px] sm:inline">Enter 搜索 · Esc 关闭</span>
        </div>

        {/* Quick AI tag suggestions when available */}
        {suggestedTags.length > 0 && (
          <div
            className="flex flex-wrap items-center gap-1.5 border-t px-3.5 py-2 sm:px-4"
            style={{ borderColor: "var(--gal-border)", background: "color-mix(in oklab, var(--gal-bg-alt) 50%, transparent)" }}
          >
            <span className="text-[10.5px]" style={{ color: "var(--gal-ink-3)" }}>
              画面标签：
            </span>
            {suggestedTags.slice(0, 8).map((tag) => (
              <button
                key={tag}
                type="button"
                data-search-suggest-tag={tag}
                onClick={() => {
                  onQueryChange(tag);
                  onSubmit(tag);
                }}
                className="rounded-full border px-2 py-0.5 text-[11px] transition hover:opacity-80"
                style={{
                  borderColor: "var(--gal-border-strong)",
                  background: "var(--gal-surface)",
                  color: "var(--gal-ink-2)",
                }}
              >
                #{tag}
              </button>
            ))}
          </div>
        )}

        {error && (
          <div
            role="alert"
            className="border-t px-4 py-2 text-xs text-red-600"
            style={{ borderColor: "var(--gal-border)", background: "rgba(200, 30, 30, 0.06)" }}
          >
            {error}
          </div>
        )}
      </div>
    </div>
  );
}

/**
 * Compact status strip shown beneath the topbar when a search filter or similar-memory deck is active.
 */
export function GalleryActiveFilterBar({
  searchResult,
  similarDeck,
  currentView,
  searchPanelOpen,
  onOpenSearch,
  onOpenSearchInDeck,
  onClearSearch,
  onClearSimilarDeck,
}: {
  searchResult: GallerySearchResp | null;
  similarDeck: { sourceTitle: string; method: string; count: number } | null;
  currentView: GalleryViewMode;
  searchPanelOpen: boolean;
  onOpenSearch: () => void;
  onOpenSearchInDeck: () => void;
  onClearSearch: () => void;
  onClearSimilarDeck: () => void;
}) {
  if (searchPanelOpen) return null;

  if (similarDeck) {
    return (
      <div
        className="pointer-events-none fixed inset-x-0 top-[60px] z-35 flex justify-center px-3 sm:px-5"
        onPointerDown={(e) => e.stopPropagation()}
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div
          data-similar-deck-bar
          className="dh-gal-topbar pointer-events-auto flex max-w-full flex-wrap items-center justify-between gap-2 rounded-2xl px-3 py-1.5 text-xs sm:rounded-full sm:px-3.5"
        >
          <div className="flex min-w-0 items-center gap-1.5">
            <Sparkles className="size-3.5 shrink-0" style={{ color: "var(--gal-accent)" }} />
            <span className="truncate font-medium">
              相似记忆叠卡 · 源自「{similarDeck.sourceTitle}」
            </span>
            <span
              className="dh-gal-mono shrink-0 rounded-full px-2 py-0.5 text-[10.5px]"
              style={{ background: "var(--gal-accent-soft)", color: "var(--gal-accent)" }}
            >
              {similarDeck.count} 张
            </span>
          </div>

          <button
            type="button"
            data-similar-deck-clear
            onClick={onClearSimilarDeck}
            className="dh-gal-pill-btn inline-flex h-7 shrink-0 items-center gap-1 rounded-full border px-2.5 text-[11.5px] font-medium"
            style={{ borderColor: "var(--gal-border-strong)" }}
          >
            <X className="size-3" />
            返回完整展厅
          </button>
        </div>
      </div>
    );
  }

  if (!searchResult) return null;

  const modeLabel = SEARCH_MODE_LABELS[searchResult.mode_used] ?? searchResult.mode_used;

  return (
    <div
      className="pointer-events-none fixed inset-x-0 top-[60px] z-35 flex justify-center px-3 sm:px-5"
      onPointerDown={(e) => e.stopPropagation()}
      onMouseDown={(e) => e.stopPropagation()}
    >
      <div
        data-gallery-search-bar
        data-search-mode-used={searchResult.mode_used}
        data-search-hit-count={searchResult.hits.length}
        className="dh-gal-topbar pointer-events-auto flex max-w-full flex-wrap items-center justify-between gap-2 rounded-2xl px-3 py-1.5 text-xs sm:rounded-full sm:px-3.5"
      >
        <button
          type="button"
          onClick={onOpenSearch}
          className="flex min-w-0 items-center gap-1.5 text-left transition hover:opacity-80"
        >
          {searchResult.mode_used === "keyword" ? (
            <Search className="size-3.5 shrink-0" style={{ color: "var(--gal-ink-3)" }} />
          ) : (
            <Sparkles className="size-3.5 shrink-0" style={{ color: "var(--gal-accent)" }} />
          )}
          <span className="max-w-[140px] truncate font-medium sm:max-w-[240px]">
            「{searchResult.query}」
          </span>
          <span className="dh-gal-mono shrink-0" style={{ color: "var(--gal-ink-2)" }}>
            命中 {searchResult.hits.length}/{searchResult.total_photos}
          </span>
          <span
            className="hidden shrink-0 rounded-full px-2 py-0.5 text-[10.5px] font-medium sm:inline-flex"
            style={{
              background: searchResult.mode_used === "keyword" ? "var(--gal-surface-2)" : "var(--gal-accent-soft)",
              color: searchResult.mode_used === "keyword" ? "var(--gal-ink-2)" : "var(--gal-accent)",
            }}
          >
            {modeLabel}
          </span>
        </button>

        <div className="flex shrink-0 items-center gap-1.5">
          {searchResult.hits.length > 0 && currentView !== "deck" && (
            <button
              type="button"
              data-search-open-deck
              onClick={onOpenSearchInDeck}
              className="inline-flex h-7 items-center gap-1 rounded-full px-2.5 text-[11.5px] font-medium transition hover:opacity-90"
              style={{
                background: "var(--gal-btn-dark-bg)",
                color: "var(--gal-btn-dark-fg)",
              }}
            >
              <Layers className="size-3" />
              <span className="hidden sm:inline">用相纸叠卡翻看结果</span>
              <span className="sm:hidden">叠卡看结果</span>
            </button>
          )}
          <button
            type="button"
            data-search-clear
            onClick={onClearSearch}
            className="dh-gal-pill-btn inline-flex h-7 items-center gap-1 rounded-full border px-2.5 text-[11.5px] font-medium"
            style={{ borderColor: "var(--gal-border-strong)" }}
          >
            <X className="size-3" />
            清除筛选
          </button>
        </div>
      </div>
    </div>
  );
}
