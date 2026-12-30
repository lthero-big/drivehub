import { useCallback, useEffect, useRef, useState } from "react";
import { ChevronLeft, ChevronRight, Loader2, Palette, Plus, Search, Sparkles, X } from "lucide-react";
import {
  photoDisplayTitle,
  SEARCH_MODE_LABELS,
  withGalleryImgAuth,
  type PublicPhotoItem,
} from "../lib/gallery";
import { isImageItem } from "../lib/galleryMedia";
import { GalleryMediaVisual } from "./GalleryMediaTile";
import { preloadGalleryImage } from "./ProgressivePhotoImg";

export interface GalleryResultEntry {
  item: PublicPhotoItem;
  score: number;
  matchKind?: string;
}

export interface ActiveResultSession {
  kind: "search" | "similar";
  title: string;
  subtitle?: string;
  sourceItem?: PublicPhotoItem | null;
  method?: string;
  modeUsed?: string;
  totalPhotos?: number;
  loading: boolean;
  error: string | null;
  items: GalleryResultEntry[];
  unfilteredCount?: number;
  otherTypeCount?: number;
  emptyDueToMediaFilter?: boolean;
  canLoadMore?: boolean;
  loadingMore?: boolean;
}

export function formatMatchScore(score: number): string {
  const clamped = Math.max(0, Math.min(1, Number.isFinite(score) ? score : 0));
  return `${Math.round(clamped * 100)}%`;
}

/**
 * Persistent non-drawer bottom filmstrip for PhotoDeck, 3D Corridor, and SpatialWall mobile.
 * - Generous 108×78px thumbnails (desktop) with brand-godly-woven-stamps elastic hover magnification
 *   (440ms cubic-bezier(.22, 1.24, .36, 1)) & smooth neighbor push-aside wave.
 * - Compact status & controls bar sits underneath the rail so hovered cards rise freely upward
 *   into open air with zero clipping.
 */
export function GalleryResultFilmstrip({
  session,
  activeRel,
  guestToken,
  needsAdminAuth,
  onSelectPhoto,
  onLoadMore,
  onOpenSearch,
  onClear,
}: {
  session: ActiveResultSession;
  activeRel: string | null;
  guestToken: string | null;
  needsAdminAuth: boolean;
  onSelectPhoto: (rel: string) => void;
  onLoadMore?: () => void;
  onOpenSearch?: () => void;
  onClear: () => void;
}) {
  const stripRef = useRef<HTMLDivElement>(null);
  const [canLeft, setCanLeft] = useState(false);
  const [canRight, setCanRight] = useState(false);
  const [hoveredIdx, setHoveredIdx] = useState<number | null>(null);
  const [thumpRel, setThumpRel] = useState<string | null>(null);
  const thumpTimerRef = useRef<number>(0);

  useEffect(() => {
    return () => window.clearTimeout(thumpTimerRef.current);
  }, []);

  const syncScrollState = useCallback(() => {
    const el = stripRef.current;
    if (!el) return;
    setCanLeft(el.scrollLeft > 4);
    setCanRight(el.scrollWidth - el.clientWidth - el.scrollLeft > 4);
  }, []);

  useEffect(() => {
    syncScrollState();
    const el = stripRef.current;
    if (!el || typeof ResizeObserver !== "function") return;
    const ro = new ResizeObserver(syncScrollState);
    ro.observe(el);
    return () => ro.disconnect();
  }, [session.items.length, syncScrollState]);

  // Reset hover index if result list changes
  useEffect(() => {
    setHoveredIdx(null);
  }, [session.kind, session.title, session.items.length]);

  // Smoothly keep the currently focused thumbnail centered inside the filmstrip
  useEffect(() => {
    const el = stripRef.current;
    if (!el || !activeRel) return;
    const activeBtn = el.querySelector<HTMLElement>(`[data-filmstrip-rel="${CSS.escape(activeRel)}"]`);
    if (!activeBtn) return;
    const left = activeBtn.offsetLeft - (el.clientWidth - activeBtn.offsetWidth) / 2;
    el.scrollTo({ left: Math.max(0, left), behavior: "smooth" });
  }, [activeRel]);

  const scrollByStep = (dir: -1 | 1) => {
    const el = stripRef.current;
    if (!el) return;
    el.scrollBy({ left: Math.max(260, Math.round(el.clientWidth * 0.65)) * dir, behavior: "smooth" });
  };

  const handleWheel = (e: React.WheelEvent<HTMLDivElement>) => {
    const el = stripRef.current;
    if (!el || el.scrollWidth <= el.clientWidth + 2) return;
    const delta = Math.abs(e.deltaX) > Math.abs(e.deltaY) ? e.deltaX : e.deltaY;
    if (Math.abs(delta) > 0.5) {
      e.preventDefault();
      e.stopPropagation();
      el.scrollLeft += delta;
      syncScrollState();
    }
  };

  const handleCardHover = (idx: number, item: PublicPhotoItem, pointerType: string) => {
    if (pointerType === "touch") return;
    setHoveredIdx(idx);
    if (!isImageItem(item)) return;
    const lgUrl = withGalleryImgAuth(item.thumb_lg_url, {
      guestToken,
      needsAdminAuth: needsAdminAuth || item.hidden,
    });
    if (lgUrl) void preloadGalleryImage(lgUrl);
  };

  const handleCardSelect = (rel: string) => {
    setThumpRel(rel);
    window.clearTimeout(thumpTimerRef.current);
    thumpTimerRef.current = window.setTimeout(() => setThumpRel(null), 360);
    onSelectPhoto(rel);
  };

  const isSimilar = session.kind === "similar";
  const isColorFallback = isSimilar && session.method === "color_fallback";
  const modeLabel = !isSimilar && session.modeUsed
    ? (SEARCH_MODE_LABELS[session.modeUsed as keyof typeof SEARCH_MODE_LABELS] ?? session.modeUsed)
    : null;

  return (
    <div
      data-result-filmstrip={session.kind}
      data-filmstrip-hover-index={hoveredIdx ?? ""}
      className="dh-filmstrip-wrap"
      onPointerDown={(e) => e.stopPropagation()}
      onMouseDown={(e) => e.stopPropagation()}
      onClick={(e) => e.stopPropagation()}
    >
      <div className="dh-filmstrip-shell">
        {/* Frosted glass backdrop aligned strictly behind resting rail + bottom meta bar */}
        <div className="dh-filmstrip-backdrop" aria-hidden="true" />

        {/* Elevated Thumbnail Rail (top transparent buffer lets hovered cards scale freely upward) */}
        {session.loading ? (
          <div className="dh-filmstrip-state">
            <Loader2 className="size-4 animate-spin" style={{ color: "var(--gal-accent)" }} />
            <span>正在检索相关画面…</span>
          </div>
        ) : session.error ? (
          <div className="dh-filmstrip-state text-red-500">{session.error}</div>
        ) : session.items.length === 0 ? (
          <div className="dh-filmstrip-state">暂无更多匹配结果</div>
        ) : (
          <div
            className="dh-filmstrip-rail-wrap"
            onPointerLeave={() => setHoveredIdx(null)}
          >
            {canLeft && (
              <button
                type="button"
                aria-label="向左滚动结果"
                onClick={() => scrollByStep(-1)}
                className="dh-filmstrip-arrow dh-filmstrip-arrow-left"
              >
                <ChevronLeft className="size-4" />
              </button>
            )}

            <div
              ref={stripRef}
              className="dh-filmstrip-rail"
              onScroll={syncScrollState}
              onWheel={handleWheel}
            >
              {session.items.map((entry, idx) => {
                const isActive = activeRel === entry.item.rel;
                const isHovered = hoveredIdx === idx;
                const isSource = isSimilar && session.sourceItem?.rel === entry.item.rel;
                const thumb = withGalleryImgAuth(entry.item.thumb_sm_url, {
                  guestToken,
                  needsAdminAuth: needsAdminAuth || entry.item.hidden,
                });
                const title = photoDisplayTitle(entry.item);

                // Woven-stamps elastic magnification + neighbor push-aside geometry
                let tx = 0;
                let ty = 0;
                let sc = 1;
                let rot = 0;
                let z = isActive ? 8 : 2;
                let op = 1;

                if (hoveredIdx !== null) {
                  const d = idx - hoveredIdx;
                  const ad = Math.abs(d);
                  const dir = d < 0 ? -1 : 1;
                  if (ad === 0) {
                    tx = 0;
                    ty = -24;
                    sc = 1.56;
                    rot = 0;
                    z = 30;
                    op = 1;
                  } else if (ad === 1) {
                    tx = dir * 24;
                    ty = -7;
                    sc = 1.09;
                    rot = dir * 1.8;
                    z = 20;
                    op = 0.96;
                  } else if (ad === 2) {
                    tx = dir * 16;
                    ty = -2;
                    sc = 1.0;
                    rot = dir * 0.9;
                    z = 12;
                    op = 0.9;
                  } else {
                    tx = dir * 10;
                    ty = 0;
                    sc = 0.96;
                    rot = 0;
                    z = 2;
                    op = 0.86;
                  }
                }

                const styleVars = {
                  background: entry.item.dominant_color ?? "var(--gal-bg-alt)",
                  "--fs-tx": `${tx}px`,
                  "--fs-ty": `${ty}px`,
                  "--fs-sc": String(sc),
                  "--fs-rot": `${rot}deg`,
                  "--fs-z": String(z),
                  opacity: op,
                } as React.CSSProperties;

                return (
                  <button
                    key={entry.item.rel}
                    type="button"
                    data-filmstrip-rel={entry.item.rel}
                    data-active={isActive ? "true" : "false"}
                    data-hovered={isHovered ? "true" : "false"}
                    onPointerEnter={(e) => handleCardHover(idx, entry.item, e.pointerType)}
                    onFocus={() => setHoveredIdx(idx)}
                    onBlur={() => setHoveredIdx((cur) => (cur === idx ? null : cur))}
                    onClick={() => handleCardSelect(entry.item.rel)}
                    title={isSource ? `原图 · ${title}` : `${title} (${formatMatchScore(entry.score)})`}
                    className={`dh-filmstrip-thumb${thumpRel === entry.item.rel ? " dh-filmstrip-thump" : ""}`}
                    style={styleVars}
                  >
                    {isImageItem(entry.item) ? (
                      <img src={thumb} alt={title} loading="lazy" decoding="async" />
                    ) : (
                      <GalleryMediaVisual
                        item={entry.item}
                        guestToken={guestToken}
                        needsAdminAuth={needsAdminAuth}
                        compact
                      />
                    )}
                    <span className="dh-filmstrip-badge">
                      {isSource ? "原图" : entry.score > 0 ? formatMatchScore(entry.score) : `#${idx + 1}`}
                    </span>
                    <span className="dh-filmstrip-caption">{title}</span>
                  </button>
                );
              })}

              {session.canLoadMore && onLoadMore && (
                <button
                  type="button"
                  disabled={session.loadingMore}
                  onClick={onLoadMore}
                  className="dh-filmstrip-more-card"
                >
                  {session.loadingMore ? (
                    <Loader2 className="size-4 animate-spin" />
                  ) : (
                    <>
                      <Plus className="size-4" />
                      <span>更多</span>
                    </>
                  )}
                </button>
              )}
            </div>

            {canRight && (
              <button
                type="button"
                aria-label="向右滚动结果"
                onClick={() => scrollByStep(1)}
                className="dh-filmstrip-arrow dh-filmstrip-arrow-right"
              >
                <ChevronRight className="size-4" />
              </button>
            )}
          </div>
        )}

        {/* Compact Status & Controls Footer Bar (sits cleanly beneath the thumbnails) */}
        <div className="dh-filmstrip-head">
          <div className="flex min-w-0 items-center gap-2">
            {isSimilar ? (
              isColorFallback ? (
                <Palette className="size-3.5 shrink-0" style={{ color: "var(--gal-accent)" }} />
              ) : (
                <Sparkles className="size-3.5 shrink-0" style={{ color: "var(--gal-accent)" }} />
              )
            ) : session.modeUsed === "keyword" ? (
              <Search className="size-3.5 shrink-0" style={{ color: "var(--gal-ink-3)" }} />
            ) : (
              <Sparkles className="size-3.5 shrink-0" style={{ color: "var(--gal-accent)" }} />
            )}

            {!isSimilar && onOpenSearch ? (
              <button
                type="button"
                onClick={onOpenSearch}
                className="min-w-0 truncate text-left text-xs font-semibold transition hover:opacity-75"
                title="修改搜索词"
              >
                {session.title}
              </button>
            ) : (
              <span className="min-w-0 truncate text-xs font-semibold">{session.title}</span>
            )}

            <span
              data-filmstrip-count
              className="dh-gal-mono shrink-0 rounded-full px-2 py-0.5 text-[10.5px] font-medium"
              style={{ background: "var(--gal-accent-soft)", color: "var(--gal-accent)" }}
            >
              {session.loading
                ? "检索中…"
                : `${session.items.length} ${session.items.some((e) => !isImageItem(e.item)) ? "项" : "张"}`}
            </span>

            {modeLabel && (
              <span
                className="hidden shrink-0 rounded-full border px-2 py-0.5 text-[10px] sm:inline-flex"
                style={{ borderColor: "var(--gal-border-strong)", color: "var(--gal-ink-3)" }}
              >
                {modeLabel}
              </span>
            )}
            {isSimilar && !session.loading && (
              <span
                className="hidden shrink-0 rounded-full border px-2 py-0.5 text-[10px] sm:inline-flex"
                style={{ borderColor: "var(--gal-border-strong)", color: "var(--gal-ink-3)" }}
              >
                {isColorFallback ? "色调相近" : "视觉语义相似"}
              </span>
            )}
          </div>

          <div className="flex shrink-0 items-center gap-1.5">
            {session.canLoadMore && onLoadMore && (
              <button
                type="button"
                data-filmstrip-load-more
                disabled={session.loadingMore}
                onClick={onLoadMore}
                className="dh-gal-pill-btn inline-flex h-6 items-center gap-1 rounded-full border px-2.5 text-[11px] font-medium disabled:opacity-50"
                style={{ borderColor: "var(--gal-border-strong)" }}
              >
                {session.loadingMore ? (
                  <Loader2 className="size-3 animate-spin" />
                ) : (
                  <Plus className="size-3" />
                )}
                <span>更多</span>
              </button>
            )}
            <button
              type="button"
              data-filmstrip-clear
              onClick={onClear}
              className="dh-gal-pill-btn inline-flex h-6 items-center gap-1 rounded-full border px-2.5 text-[11px] font-medium"
              style={{ borderColor: "var(--gal-border-strong)" }}
            >
              <X className="size-3" />
              <span>返回完整展厅</span>
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
