import { useEffect, useRef } from "react";
import { CornerDownLeft, Loader2, Search, Sparkles, X } from "lucide-react";
import {
  SEARCH_MODE_LABELS,
  type GallerySearchMode,
  type SearchCapabilities,
} from "../lib/gallery";

/**
 * Centered Spotlight / Command-Palette search modal with blurred backdrop.
 * - Uses `type="text"` (no duplicate native browser cancel X, no ugly default focus ring)
 * - Shows at most ONE clear icon (only while text is present) and a clean clickable `Esc` keycap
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
    ? "描述你想找的画面，如「街头摄影」「海边日落」「雨夜暖灯」…"
    : "输入标题、说明文字、标签或拍摄地点…";

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="展厅照片检索"
      data-gallery-search-backdrop
      className="dh-gal-spotlight-backdrop"
      onClick={onClose}
      onPointerDown={(e) => e.stopPropagation()}
      onMouseDown={(e) => e.stopPropagation()}
    >
      <div
        role="search"
        aria-label="展厅照片检索"
        data-gallery-search-panel
        className="dh-gal-spotlight-card"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Main borderless command input row */}
        <form
          onSubmit={(e) => {
            e.preventDefault();
            onSubmit(query);
          }}
          className="dh-gal-spotlight-form"
        >
          <span className="dh-gal-spotlight-icon" aria-hidden="true">
            {loading ? (
              <Loader2 className="size-4.5 animate-spin" style={{ color: "var(--gal-accent)" }} />
            ) : semanticReady ? (
              <Sparkles className="size-4.5" style={{ color: "var(--gal-accent)" }} />
            ) : (
              <Search className="size-4.5" style={{ color: "var(--gal-ink-3)" }} />
            )}
          </span>

          <input
            ref={inputRef}
            type="text"
            inputMode="search"
            enterKeyHint="search"
            autoComplete="off"
            spellCheck={false}
            value={query}
            maxLength={256}
            onChange={(e) => onQueryChange(e.target.value)}
            placeholder={placeholder}
            aria-label="搜索展厅照片"
            data-gallery-search-input
            className="dh-gal-spotlight-input"
          />

          {/* Single clear button — only visible when input has text */}
          {query.length > 0 && (
            <button
              type="button"
              aria-label="清空输入"
              data-gallery-search-clear-input
              onClick={() => {
                onQueryChange("");
                inputRef.current?.focus();
              }}
              className="dh-gal-spotlight-clear"
            >
              <X className="size-3.5" />
            </button>
          )}

          <button
            type="submit"
            disabled={loading || !query.trim()}
            data-gallery-search-submit
            className="dh-gal-spotlight-submit"
          >
            <span>搜索</span>
            <CornerDownLeft className="size-3 opacity-80" />
          </button>

          {/* Clean Esc keycap instead of a redundant 3rd X */}
          <button
            type="button"
            aria-label="关闭搜索（Esc）"
            data-gallery-search-close
            onClick={onClose}
            className="dh-gal-spotlight-esc"
          >
            Esc
          </button>
        </form>

        {/* Mode selector & semantic index status */}
        <div className="dh-gal-spotlight-meta">
          <div className="flex flex-wrap items-center gap-2">
            {semanticReady ? (
              <>
                <span
                  data-search-semantic-badge
                  className="inline-flex items-center gap-1 rounded-full px-2.5 py-0.5 text-[11px] font-medium"
                  style={{ background: "var(--gal-accent-soft)", color: "var(--gal-accent)" }}
                >
                  <Sparkles className="size-2.5" />
                  多模态文搜图已就绪（{capabilities.embedded_count} 张）
                </span>
                <div
                  className="flex items-center gap-0.5 rounded-full border p-0.5"
                  style={{ borderColor: "var(--gal-border)" }}
                >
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
                      className="dh-gal-pill-btn rounded-full px-2.5 py-0.5 text-[11px] font-medium"
                    >
                      {SEARCH_MODE_LABELS[m]}
                    </button>
                  ))}
                </div>
              </>
            ) : (
              <span
                data-search-keyword-badge
                className="inline-flex items-center gap-1 rounded-full border px-2.5 py-0.5 text-[11px]"
                style={{ borderColor: "var(--gal-border-strong)", color: "var(--gal-ink-2)" }}
              >
                <Search className="size-2.5" />
                关键词检索（标题 / 说明 / 标签 / 地点）
              </span>
            )}
          </div>
        </div>

        {/* Suggested AI scene tags */}
        {suggestedTags.length > 0 && (
          <div className="dh-gal-spotlight-tags">
            <span className="text-[11px] font-medium" style={{ color: "var(--gal-ink-3)" }}>
              推荐画面
            </span>
            <div className="flex flex-wrap items-center gap-1.5">
              {suggestedTags.slice(0, 10).map((tag) => (
                <button
                  key={tag}
                  type="button"
                  data-search-suggest-tag={tag}
                  onClick={() => {
                    onQueryChange(tag);
                    onSubmit(tag);
                  }}
                  className="dh-gal-spotlight-tag-chip"
                >
                  #{tag}
                </button>
              ))}
            </div>
          </div>
        )}

        {error && (
          <div
            role="alert"
            className="border-t px-4 py-2.5 text-xs text-red-600"
            style={{ borderColor: "var(--gal-border)", background: "rgba(200, 30, 30, 0.06)" }}
          >
            {error}
          </div>
        )}

        <div className="dh-gal-spotlight-foot">
          <span>支持自然语言描述光影、构图、场景或情绪</span>
          <span className="dh-gal-mono hidden sm:inline">↵ 检索 · 空白处或 Esc 关闭</span>
        </div>
      </div>
    </div>
  );
}
