import { useEffect, useRef } from "react";
import { ChevronRight, Layers, Loader2, Palette, Sparkles, X } from "lucide-react";
import {
  formatTakenDate,
  photoDisplayTitle,
  withGalleryImgAuth,
  type GallerySimilarResp,
  type PublicPhotoItem,
} from "../lib/gallery";

function formatSimilarityPct(score: number): string {
  const clamped = Math.max(0, Math.min(1, Number.isFinite(score) ? score : 0));
  return `${Math.round(clamped * 100)}%`;
}

/**
 * Museum-grade "Similar Memories" drawer triggered from Spatial Wall, Photo Deck, or 3D Corridor.
 * Strictly reads anonymous `/api/g/{slug}/similar` data with optional guest token.
 */
export function SimilarPanel({
  open,
  sourceItem,
  loading,
  error,
  response,
  guestToken,
  needsAdminAuth,
  onClose,
  onFocusPhoto,
  onOpenInDeck,
}: {
  open: boolean;
  sourceItem: PublicPhotoItem | null;
  loading: boolean;
  error: string | null;
  response: GallerySimilarResp | null;
  guestToken: string | null;
  needsAdminAuth: boolean;
  onClose: () => void;
  onFocusPhoto: (rel: string) => void;
  onOpenInDeck: (items: PublicPhotoItem[]) => void;
}) {
  const closeBtnRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (!open) return;
    closeBtnRef.current?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        onClose();
      }
    };
    // Capture phase so Esc closes the similar drawer before underlying Wall/Corridor listeners
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [open, onClose]);

  if (!open || !sourceItem) return null;

  const hits = response?.hits ?? [];
  const isEmbedding = response?.method === "embedding";
  const srcThumb = withGalleryImgAuth(sourceItem.thumb_sm_url, {
    guestToken,
    needsAdminAuth: needsAdminAuth || sourceItem.hidden,
  });

  const handleOpenDeck = () => {
    const seen = new Set<string>();
    const combined: PublicPhotoItem[] = [];
    for (const it of [sourceItem, ...hits.map((h) => h.item)]) {
      if (!seen.has(it.rel)) {
        seen.add(it.rel);
        combined.push(it);
      }
    }
    onOpenInDeck(combined);
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label={`相似记忆：${photoDisplayTitle(sourceItem)}`}
      data-similar-panel
      data-similar-source={sourceItem.rel}
      data-similar-method={response?.method ?? ""}
      className="fixed inset-0 z-[65] flex items-end justify-end bg-black/35 backdrop-blur-[2px] sm:items-stretch sm:p-3.5"
      onClick={onClose}
      onPointerDown={(e) => e.stopPropagation()}
      onMouseDown={(e) => e.stopPropagation()}
    >
      <aside
        className="dh-gal-drawer-in flex max-h-[84dvh] w-full flex-col overflow-hidden rounded-t-3xl border-t sm:h-full sm:max-h-none sm:w-[min(410px,92vw)] sm:rounded-2xl sm:border"
        style={{
          background: "var(--gal-glass-strong)",
          borderColor: "var(--gal-border-strong)",
          boxShadow: "var(--gal-paper-shadow)",
          backdropFilter: "blur(22px) saturate(145%)",
          WebkitBackdropFilter: "blur(22px) saturate(145%)",
        }}
        onClick={(e) => e.stopPropagation()}
      >
        {/* Mobile grab handle */}
        <div className="flex justify-center pt-2.5 sm:hidden">
          <span className="h-1 w-10 rounded-full" style={{ background: "var(--gal-border-strong)" }} />
        </div>

        {/* Header */}
        <header className="flex items-start justify-between gap-3 border-b px-4 pt-3.5 pb-3.5 sm:px-5 sm:pt-4" style={{ borderColor: "var(--gal-border)" }}>
          <div className="flex min-w-0 items-center gap-3">
            <div
              className="size-12 shrink-0 overflow-hidden rounded-xl border"
              style={{
                borderColor: "var(--gal-border-strong)",
                background: sourceItem.dominant_color ?? "var(--gal-bg-alt)",
              }}
            >
              {srcThumb && (
                <img
                  src={srcThumb}
                  alt={photoDisplayTitle(sourceItem)}
                  className="size-full object-cover"
                />
              )}
            </div>
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-1.5">
                <span className="dh-gal-mono text-[10.5px] tracking-[0.16em] uppercase" style={{ color: "var(--gal-accent)" }}>
                  Similar Memories
                </span>
                {response && (
                  <span
                    className="inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[10px] font-medium"
                    style={{
                      borderColor: isEmbedding ? "var(--gal-accent)" : "var(--gal-border-strong)",
                      background: isEmbedding ? "var(--gal-accent-soft)" : "var(--gal-surface-2)",
                      color: isEmbedding ? "var(--gal-accent)" : "var(--gal-ink-2)",
                    }}
                  >
                    {isEmbedding ? <Sparkles className="size-2.5" /> : <Palette className="size-2.5" />}
                    {isEmbedding ? "视觉语义相似" : "色彩氛围兜底"}
                  </span>
                )}
              </div>
              <h2 className="dh-gal-serif mt-0.5 truncate text-[18px] leading-snug font-medium tracking-tight">
                与「{photoDisplayTitle(sourceItem)}」相似
              </h2>
            </div>
          </div>

          <button
            ref={closeBtnRef}
            type="button"
            data-similar-close
            aria-label="关闭相似记忆面板"
            onClick={onClose}
            className="dh-gal-pill-btn inline-flex size-8 shrink-0 items-center justify-center rounded-full"
          >
            <X className="size-4" />
          </button>
        </header>

        {/* Subtle fallback explanation when color_fallback is active */}
        {response && response.method === "color_fallback" && (
          <div
            className="border-b px-4 py-2 text-[11.5px] sm:px-5"
            style={{
              borderColor: "var(--gal-border)",
              background: "var(--gal-bg-alt)",
              color: "var(--gal-ink-2)",
            }}
          >
            尚未为该照片建立多模态向量索引，当前按画面主色调与氛围就近推荐。
          </div>
        )}

        {/* Body: Hits List */}
        <div className="min-h-0 flex-1 overflow-y-auto px-3.5 py-3 sm:px-4">
          {loading && (
            <div className="space-y-2.5 py-2" data-similar-loading>
              <div className="flex items-center justify-center gap-2 py-3 text-xs" style={{ color: "var(--gal-ink-3)" }}>
                <Loader2 className="size-4 animate-spin" />
                正在检索相似画面…
              </div>
              {[0, 1, 2, 3].map((i) => (
                <div
                  key={i}
                  className="flex items-center gap-3 rounded-xl border p-2.5"
                  style={{ borderColor: "var(--gal-border)", background: "var(--gal-surface)" }}
                >
                  <div className="h-14 w-[72px] shrink-0 animate-pulse rounded-lg" style={{ background: "var(--gal-bg-alt)" }} />
                  <div className="flex-1 space-y-2">
                    <div className="h-3.5 w-2/3 animate-pulse rounded" style={{ background: "var(--gal-bg-alt)" }} />
                    <div className="h-3 w-4/5 animate-pulse rounded" style={{ background: "var(--gal-bg-alt)" }} />
                  </div>
                </div>
              ))}
            </div>
          )}

          {!loading && error && (
            <div
              className="rounded-2xl border p-5 text-center text-xs leading-relaxed"
              style={{ borderColor: "var(--gal-border)", background: "var(--gal-surface)", color: "var(--gal-ink-2)" }}
            >
              {error}
            </div>
          )}

          {!loading && !error && response && hits.length === 0 && (
            <div
              className="rounded-2xl border px-5 py-10 text-center"
              style={{ borderColor: "var(--gal-border)", background: "var(--gal-surface)" }}
            >
              <Sparkles className="mx-auto mb-2.5 size-6 opacity-35" />
              <p className="dh-gal-serif text-base font-medium">暂无更多相似画面</p>
              <p className="mt-1 text-xs" style={{ color: "var(--gal-ink-3)" }}>
                这张照片在当前展厅中具有独一无二的氛围。
              </p>
            </div>
          )}

          {!loading && !error && hits.length > 0 && (
            <div className="space-y-2" data-similar-list>
              {hits.map((hit, idx) => {
                const thumb = withGalleryImgAuth(hit.item.thumb_sm_url, {
                  guestToken,
                  needsAdminAuth: needsAdminAuth || hit.item.hidden,
                });
                const title = photoDisplayTitle(hit.item);
                const metaLine = [
                  hit.item.location_label || hit.item.chapter,
                  formatTakenDate(hit.item.taken_at ?? hit.item.modified_unix),
                ]
                  .filter(Boolean)
                  .join(" · ");
                return (
                  <button
                    key={hit.item.rel}
                    type="button"
                    data-similar-hit={hit.item.rel}
                    onClick={() => onFocusPhoto(hit.item.rel)}
                    className="group flex w-full items-center gap-3 rounded-xl border p-2 text-left transition hover:translate-x-0.5"
                    style={{
                      background: "var(--gal-surface)",
                      borderColor: "var(--gal-border)",
                    }}
                  >
                    <div
                      className="relative h-14 w-[72px] shrink-0 overflow-hidden rounded-lg"
                      style={{ background: hit.item.dominant_color ?? "var(--gal-bg-alt)" }}
                    >
                      <img
                        src={thumb}
                        alt={title}
                        loading="lazy"
                        className="size-full object-cover transition duration-300 group-hover:scale-105"
                      />
                      <span className="dh-gal-mono absolute top-1 left-1 rounded bg-black/60 px-1 py-0.5 text-[9.5px] leading-none text-white">
                        {String(idx + 1).padStart(2, "0")}
                      </span>
                    </div>

                    <div className="min-w-0 flex-1">
                      <div className="flex items-center justify-between gap-2">
                        <span className="dh-gal-serif truncate text-[14.5px] font-medium tracking-tight">
                          {title}
                        </span>
                        <span
                          data-similar-score
                          className="dh-gal-mono shrink-0 rounded-full px-2 py-0.5 text-[10.5px] font-medium"
                          style={{
                            background: isEmbedding && hit.score >= 0.45 ? "var(--gal-accent-soft)" : "var(--gal-surface-2)",
                            color: isEmbedding && hit.score >= 0.45 ? "var(--gal-accent)" : "var(--gal-ink-2)",
                          }}
                        >
                          {isEmbedding ? `匹配 ${formatSimilarityPct(hit.score)}` : `色调 ${formatSimilarityPct(hit.score)}`}
                        </span>
                      </div>

                      {hit.item.caption ? (
                        <p className="mt-0.5 line-clamp-1 text-[12px]" style={{ color: "var(--gal-ink-2)" }}>
                          {hit.item.caption}
                        </p>
                      ) : metaLine ? (
                        <p className="dh-gal-mono mt-0.5 truncate text-[11px]" style={{ color: "var(--gal-ink-3)" }}>
                          {metaLine}
                        </p>
                      ) : null}

                      {hit.item.ai_tags && hit.item.ai_tags.length > 0 && (
                        <div className="mt-1 flex flex-wrap gap-1">
                          {hit.item.ai_tags.slice(0, 3).map((tag) => (
                            <span
                              key={tag}
                              className="rounded-full px-1.5 py-0.5 text-[10px]"
                              style={{ background: "var(--gal-bg-alt)", color: "var(--gal-ink-3)" }}
                            >
                              #{tag}
                            </span>
                          ))}
                        </div>
                      )}
                    </div>

                    <ChevronRight
                      className="size-4 shrink-0 opacity-35 transition group-hover:translate-x-0.5 group-hover:opacity-85"
                      style={{ color: "var(--gal-ink-2)" }}
                    />
                  </button>
                );
              })}
            </div>
          )}
        </div>

        {/* Footer CTA: Turn similar memories into a tactile Photo Deck */}
        {!loading && !error && hits.length > 0 && (
          <footer
            className="border-t px-4 py-3 sm:px-5"
            style={{ borderColor: "var(--gal-border)", background: "var(--gal-surface)" }}
          >
            <button
              type="button"
              data-similar-open-deck
              onClick={handleOpenDeck}
              className="inline-flex h-10 w-full items-center justify-center gap-2 rounded-full px-4 text-xs font-medium transition hover:opacity-90"
              style={{
                background: "var(--gal-btn-dark-bg)",
                color: "var(--gal-btn-dark-fg)",
              }}
            >
              <Layers className="size-3.5" />
              将这组相似照片切入相纸叠卡（{hits.length + 1} 张）
            </button>
          </footer>
        )}
      </aside>
    </div>
  );
}
