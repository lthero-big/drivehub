import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowLeft,
  Box,
  Compass,
  Eye,
  EyeOff,
  FolderKanban,
  KeyRound,
  Layers,
  LayoutGrid,
  Loader2,
  Lock,
  Moon,
  Pencil,
  Search,
  ShieldCheck,
  Sparkles,
  Sun,
} from "lucide-react";
import "../gallery/gallery.css";
import {
  checkLoggedInAdminHint,
  fetchPublicGalleries,
  fetchPublicGallery,
  fetchSimilarPhotos,
  GalleryPublicApiError,
  searchPublicGallery,
  unlockPublicGallery,
  VIEW_LABELS,
  type GallerySearchMode,
  type GallerySearchResp,
  type GallerySimilarResp,
  type GalleryThemeMode,
  type GalleryViewMode,
  type PublicGalleryDetail,
  type PublicGallerySummary,
  type PublicPhotoItem,
  type UnlockNeeded,
} from "../lib/gallery";
import {
  applyMediaFilterToResultEntries,
  createGalleryViewNavState,
  filterGalleryItems,
  formatFilteredResultEmptyMessage,
  galleryPlayback,
  getAvailableMediaFilterOptions,
  isImageItem,
  transitionActiveRelChange,
  transitionConsumeOpenRequest,
  transitionMediaFilterChange,
  transitionOpenResultHit,
  transitionSwitchView,
  type GalleryMediaFilter,
} from "../lib/galleryMedia";
import { CorridorGallery } from "../gallery/CorridorGallery";
import { GallerySearchPopover } from "../gallery/GallerySearchBar";
import { GalleryLightbox } from "../gallery/Lightbox";
import { PhotoDeck } from "../gallery/PhotoDeck";
import { SpatialWall } from "../gallery/SpatialWall";
import type { ActiveResultSession } from "../gallery/GalleryResultFilmstrip";

const SIMILAR_INITIAL_LIMIT = 24;
const SIMILAR_MAX_LIMIT = 60;

const GALLERY_THEME_KEY = "dh_gallery_theme";

function resolveThemePref(galleryDefault?: string): GalleryThemeMode {
  try {
    const saved = sessionStorage.getItem(GALLERY_THEME_KEY);
    if (saved === "light" || saved === "dark") return saved;
  } catch {
    // ignore
  }
  if (galleryDefault === "light" || galleryDefault === "dark") return galleryDefault;
  if (typeof window !== "undefined" && window.matchMedia("(prefers-color-scheme: dark)").matches) {
    return "dark";
  }
  return "light";
}

function parseGalleryPath(pathname: string): { mode: "overview" } | { mode: "detail"; slug: string } {
  const trimmed = pathname.replace(/^\/g\/?/, "").replace(/\/+$/, "");
  if (!trimmed) return { mode: "overview" };
  const slug = decodeURIComponent(trimmed.split("/")[0]);
  return { mode: "detail", slug };
}

function parseViewParam(search: string): GalleryViewMode | null {
  const v = new URLSearchParams(search).get("view");
  if (v === "wall" || v === "deck" || v === "corridor") return v;
  return null;
}

/** Standalone zero-login public gallery experience for `/g/` and `/g/{slug}`. */
export function GalleryPublicPage() {
  const [locPath, setLocPath] = useState(() => window.location.pathname);
  const [locSearch, setLocSearch] = useState(() => window.location.search);
  const [themeMode, setThemeMode] = useState<GalleryThemeMode>(() => resolveThemePref());
  const [userPickedTheme, setUserPickedTheme] = useState(() => {
    try {
      const s = sessionStorage.getItem(GALLERY_THEME_KEY);
      return s === "light" || s === "dark";
    } catch {
      return false;
    }
  });

  useEffect(() => {
    const onPop = () => {
      setLocPath(window.location.pathname);
      setLocSearch(window.location.search);
    };
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
  }, []);

  const navigate = useCallback((nextPath: string) => {
    window.history.pushState(null, "", nextPath);
    const u = new URL(nextPath, window.location.origin);
    setLocPath(u.pathname);
    setLocSearch(u.search);
  }, []);

  const toggleTheme = useCallback(() => {
    setThemeMode((cur) => {
      const next: GalleryThemeMode = cur === "dark" ? "light" : "dark";
      setUserPickedTheme(true);
      try {
        sessionStorage.setItem(GALLERY_THEME_KEY, next);
      } catch {
        // ignore
      }
      return next;
    });
  }, []);

  const applyGalleryDefaultTheme = useCallback(
    (gTheme?: string) => {
      if (userPickedTheme) return;
      if (gTheme === "light" || gTheme === "dark") {
        setThemeMode(gTheme);
      }
    },
    [userPickedTheme],
  );

  useEffect(() => {
    const html = document.documentElement;
    const prevHtmlBg = html.style.backgroundColor;
    const prevBodyBg = document.body.style.backgroundColor;
    const prevScheme = html.style.colorScheme;
    const prevGutter = html.style.scrollbarGutter;
    const bg = themeMode === "dark" ? "#11100f" : "#f5f2ea";
    html.style.backgroundColor = bg;
    document.body.style.backgroundColor = bg;
    html.style.colorScheme = themeMode;
    html.style.scrollbarGutter = "auto";
    return () => {
      html.style.backgroundColor = prevHtmlBg;
      document.body.style.backgroundColor = prevBodyBg;
      html.style.colorScheme = prevScheme;
      html.style.scrollbarGutter = prevGutter;
    };
  }, [themeMode]);

  const parsed = useMemo(() => parseGalleryPath(locPath), [locPath]);

  return (
    <div className="dh-gal-root" data-gallery-theme={themeMode}>
      {parsed.mode === "overview" ? (
        <GalleryOverview
          themeMode={themeMode}
          onToggleTheme={toggleTheme}
          onOpenSlug={(slug) => navigate(`/g/${encodeURIComponent(slug)}`)}
        />
      ) : (
        <GalleryExhibit
          key={parsed.slug}
          slug={parsed.slug}
          initialSearch={locSearch}
          themeMode={themeMode}
          onToggleTheme={toggleTheme}
          onApplyDefaultTheme={applyGalleryDefaultTheme}
          onBackOverview={() => navigate("/g/")}
        />
      )}
    </div>
  );
}

// ============================================================================
// Overview Page (`/g/`)
// ============================================================================

function GalleryOverview({
  themeMode,
  onToggleTheme,
  onOpenSlug,
}: {
  themeMode: GalleryThemeMode;
  onToggleTheme: () => void;
  onOpenSlug: (slug: string) => void;
}) {
  const [galleries, setGalleries] = useState<PublicGallerySummary[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [isAdminHint, setIsAdminHint] = useState(false);

  useEffect(() => {
    document.title = "公开展厅 · Gallery";
    fetchPublicGalleries()
      .then((list) => {
        setGalleries(list);
        setError(null);
      })
      .catch((e) => setError(e instanceof Error ? e.message : "加载展厅失败"));

    // Only checks auth status when browser already has a DriveHub token; zero requests for anonymous visitors
    checkLoggedInAdminHint().then(setIsAdminHint);
  }, []);

  return (
    <div data-gallery-overview className="min-h-dvh">
      {/* Quiet museum masthead */}
      <header className="mx-auto flex max-w-6xl items-center justify-between gap-4 px-5 pt-7 pb-4 sm:px-10 sm:pt-10">
        <div className="min-w-0">
          <p className="dh-gal-mono text-xs tracking-[0.04em]" style={{ color: "var(--gal-accent)" }}>
            Curated Public Exhibits
          </p>
          <h1 className="dh-gal-serif mt-1.5 text-[28px] leading-tight font-medium tracking-tight sm:text-[38px]">
            公开展厅
          </h1>
        </div>

        <div className="flex shrink-0 items-center gap-2">
          {isAdminHint && (
            <a
              href="/#/galleries"
              data-gallery-admin-link
              className="inline-flex h-9 items-center gap-1.5 rounded-full border px-3.5 text-xs font-medium transition hover:opacity-80"
              style={{
                borderColor: "var(--gal-border-strong)",
                background: "var(--gal-surface)",
                color: "var(--gal-ink-2)",
              }}
            >
              <FolderKanban className="size-3.5" />
              <span className="hidden sm:inline">返回网盘 · 管理展厅</span>
              <span className="sm:hidden">管理</span>
            </a>
          )}
          <button
            type="button"
            onClick={onToggleTheme}
            data-gallery-theme-toggle
            aria-label={themeMode === "dark" ? "切换到暖纸白" : "切换到暗房黑"}
            title={themeMode === "dark" ? "暖纸白（Paper Gallery）" : "暗房黑（Darkroom）"}
            className="inline-flex size-9 items-center justify-center rounded-full border transition hover:opacity-80"
            style={{
              borderColor: "var(--gal-border-strong)",
              background: "var(--gal-surface)",
              color: "var(--gal-ink-2)",
            }}
          >
            {themeMode === "dark" ? <Sun className="size-4" /> : <Moon className="size-4" />}
          </button>
        </div>
      </header>

      <main className="mx-auto max-w-6xl px-5 pt-4 pb-20 sm:px-10">
        <p className="mb-8 max-w-2xl text-[14.5px] leading-relaxed" style={{ color: "var(--gal-ink-2)" }}>
          择一帧光影步入展厅。每座画册均支持在无限漫游拼接墙中按时间/月份/章节自由穿梭、在相纸叠卡中逐张翻阅影像故事，或步入 3D 弯曲版画廊沉浸漫步。
        </p>

        {error && (
          <div
            className="rounded-2xl border p-8 text-center text-sm"
            style={{ borderColor: "var(--gal-border)", background: "var(--gal-surface)", color: "var(--gal-ink-2)" }}
          >
            {error}
          </div>
        )}

        {galleries === null && !error && (
          <div className="grid grid-cols-1 gap-6 sm:grid-cols-2 lg:grid-cols-3">
            {[0, 1, 2].map((i) => (
              <div
                key={i}
                className="overflow-hidden rounded-2xl border"
                style={{ borderColor: "var(--gal-border)", background: "var(--gal-surface)" }}
              >
                <div className="aspect-[4/3]" style={{ background: "var(--gal-bg-alt)" }} />
                <div className="space-y-2.5 p-5">
                  <div className="h-5 w-2/3 rounded" style={{ background: "var(--gal-bg-alt)" }} />
                  <div className="h-3.5 w-1/2 rounded" style={{ background: "var(--gal-bg-alt)" }} />
                </div>
              </div>
            ))}
          </div>
        )}

        {galleries && galleries.length === 0 && (
          <div
            className="rounded-3xl border px-6 py-20 text-center"
            style={{ borderColor: "var(--gal-border)", background: "var(--gal-surface)" }}
          >
            <Compass className="mx-auto mb-3 size-9 opacity-35" />
            <h2 className="dh-gal-serif text-xl font-medium">暂无公开中的展厅</h2>
            <p className="mt-2 text-sm" style={{ color: "var(--gal-ink-3)" }}>
              展厅策展完成后将自动呈现在这里。
            </p>
          </div>
        )}

        {galleries && galleries.length > 0 && (
          <div className="grid grid-cols-1 gap-6 sm:grid-cols-2 lg:grid-cols-3">
            {galleries.map((g) => {
              const isLocked = g.visibility === "password";
              const viewLabel =
                VIEW_LABELS[(g.default_view as GalleryViewMode) ?? "wall"] ?? VIEW_LABELS.wall;
              return (
                <a
                  key={g.slug}
                  href={`/g/${encodeURIComponent(g.slug)}`}
                  data-gallery-card={g.slug}
                  onClick={(e) => {
                    if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey || e.button !== 0) return;
                    e.preventDefault();
                    onOpenSlug(g.slug);
                  }}
                  className="dh-gal-overview-card group flex flex-col overflow-hidden rounded-2xl text-left"
                >
                  {/* Cover */}
                  <div
                    className="relative aspect-[4/3] w-full overflow-hidden"
                    style={{ background: "var(--gal-bg-alt)" }}
                  >
                    {g.cover_url ? (
                      <img
                        src={g.cover_url}
                        alt={g.title}
                        loading="lazy"
                        className="size-full object-cover"
                      />
                    ) : (
                      <div className="flex size-full flex-col items-center justify-center gap-2.5 p-6 text-center">
                        <div
                          className="flex size-12 items-center justify-center rounded-full border"
                          style={{ borderColor: "var(--gal-border-strong)", color: "var(--gal-ink-3)" }}
                        >
                          {isLocked ? <Lock className="size-5" /> : <LayoutGrid className="size-5" />}
                        </div>
                        <span className="dh-gal-mono text-xs tracking-[0.04em]" style={{ color: "var(--gal-ink-3)" }}>
                          {isLocked ? "Protected Exhibit" : "Exhibition"}
                        </span>
                      </div>
                    )}

                    {/* Top badges */}
                    <div className="absolute top-3 right-3 flex items-center gap-1.5">
                      {isLocked && (
                        <span
                          data-gallery-lock-badge
                          className="inline-flex items-center gap-1 rounded-full bg-black/65 px-2.5 py-1 text-[11px] font-medium text-white backdrop-blur-md"
                        >
                          <Lock className="size-3" />
                          密码展厅
                        </span>
                      )}
                      <span className="rounded-full bg-black/55 px-2.5 py-1 text-[11px] text-white backdrop-blur-md">
                        {viewLabel}
                      </span>
                    </div>
                  </div>

                  {/* Card typography */}
                  <div className="flex flex-1 flex-col p-5">
                    <div className="flex items-baseline justify-between gap-3">
                      <h2 className="dh-gal-serif truncate text-[21px] font-medium tracking-tight">
                        {g.title}
                      </h2>
                      <span
                        className="dh-gal-mono shrink-0 text-xs"
                        style={{ color: "var(--gal-ink-3)" }}
                      >
                        {g.photo_count} 帧
                      </span>
                    </div>
                    {g.subtitle && (
                      <p
                        className="mt-1.5 line-clamp-2 text-[13.5px] leading-relaxed"
                        style={{ color: "var(--gal-ink-2)" }}
                      >
                        {g.subtitle}
                      </p>
                    )}
                    {!g.subtitle && g.description && (
                      <p
                        className="mt-1.5 line-clamp-2 text-[13.5px] leading-relaxed"
                        style={{ color: "var(--gal-ink-2)" }}
                      >
                        {g.description}
                      </p>
                    )}
                  </div>
                </a>
              );
            })}
          </div>
        )}
      </main>
    </div>
  );
}

// ============================================================================
// Single Exhibit Page (`/g/{slug}`)
// ============================================================================

function GalleryExhibit({
  slug,
  initialSearch,
  themeMode,
  onToggleTheme,
  onApplyDefaultTheme,
  onBackOverview,
}: {
  slug: string;
  initialSearch: string;
  themeMode: GalleryThemeMode;
  onToggleTheme: () => void;
  onApplyDefaultTheme: (gTheme?: string) => void;
  onBackOverview: () => void;
}) {
  const [status, setStatus] = useState<"loading" | "ready" | "locked" | "not_found" | "error">("loading");
  const [detail, setDetail] = useState<PublicGalleryDetail | null>(null);
  const [guestToken, setGuestToken] = useState<string | null>(null);
  const [unlockInfo, setUnlockInfo] = useState<UnlockNeeded | null>(null);
  const [errMsgText, setErrMsgText] = useState("");

  const [navState, setNavState] = useState(() =>
    createGalleryViewNavState(parseViewParam(initialSearch) ?? "wall"),
  );
  const view = navState.view;
  const viewInitializedRef = useRef(Boolean(parseViewParam(initialSearch)));
  const applyDefaultThemeRef = useRef(onApplyDefaultTheme);
  applyDefaultThemeRef.current = onApplyDefaultTheme;
  const [mediaFilter, setMediaFilter] = useState<GalleryMediaFilter>("all");

  const [editMode, setEditMode] = useState(false);
  const [includeHidden, setIncludeHidden] = useState(false);
  const [lightboxRel, setLightboxRel] = useState<string | null>(null);

  // ---- AI Natural-Language Search & Hybrid Retrieval State ----
  const [searchOpen, setSearchOpen] = useState(false);
  const [searchQuery, setSearchQuery] = useState("");
  const [searchMode, setSearchMode] = useState<GallerySearchMode>("hybrid");
  const [searchLoading, setSearchLoading] = useState(false);
  const [searchError, setSearchError] = useState<string | null>(null);
  const [searchResult, setSearchResult] = useState<GallerySearchResp | null>(null);
  const searchAbortRef = useRef<AbortController | null>(null);

  // ---- Persistent Non-Drawer Similar Photos Session State (Seam on Wall, Filmstrip on Deck/3D) ----
  const [similarSource, setSimilarSource] = useState<PublicPhotoItem | null>(null);
  const [similarLoading, setSimilarLoading] = useState(false);
  const [similarLoadingMore, setSimilarLoadingMore] = useState(false);
  const [similarError, setSimilarError] = useState<string | null>(null);
  const [similarResp, setSimilarResp] = useState<GallerySimilarResp | null>(null);
  const [similarLimit, setSimilarLimit] = useState(SIMILAR_INITIAL_LIMIT);
  const similarAbortRef = useRef<AbortController | null>(null);

  // Wall-only toggle: keep full spatial wall intact by default while showing results in the persistent middle seam
  const [wallFilterOnlyHits, setWallFilterOnlyHits] = useState(false);
  const [resultSessionSeq, setResultSessionSeq] = useState(0);
  const [clearMonthSeq, setClearMonthSeq] = useState(0);

  useEffect(() => {
    const stopOnLeave = () => galleryPlayback.stopAll();
    window.addEventListener("pagehide", stopOnLeave);
    return () => {
      window.removeEventListener("pagehide", stopOnLeave);
      galleryPlayback.stopAll();
      searchAbortRef.current?.abort();
      similarAbortRef.current?.abort();
    };
  }, []);

  const load = useCallback(
    async (opts?: { tok?: string | null; hidden?: boolean }) => {
      const res = await fetchPublicGallery(slug, {
        guestToken: opts?.tok,
        includeHidden: opts?.hidden ?? includeHidden,
      });
      if (res.kind === "ok") {
        setDetail(res.data);
        setGuestToken(res.guestToken);
        setStatus("ready");
        document.title = `${res.data.title} · 公开展厅`;
        applyDefaultThemeRef.current(res.data.theme);
        if (!viewInitializedRef.current) {
          const dv: GalleryViewMode =
            res.data.default_view === "deck" || res.data.default_view === "corridor"
              ? res.data.default_view
              : "wall";
          setNavState((prev) => ({ ...prev, view: dv }));
          viewInitializedRef.current = true;
        }
      } else if (res.kind === "locked") {
        setUnlockInfo(res.unlock);
        setStatus("locked");
        document.title = `${res.unlock.title} · 密码展厅`;
        applyDefaultThemeRef.current(res.unlock.theme);
      } else if (res.kind === "not_found") {
        setErrMsgText(res.message);
        setStatus("not_found");
        document.title = "未找到展厅";
      } else {
        setErrMsgText(res.message);
        setStatus("error");
      }
    },
    [slug, includeHidden],
  );

  useEffect(() => {
    void load();
  }, [load]);

  const handleActiveRelChange = useCallback((rel: string | null) => {
    if (rel) {
      setNavState((prev) => transitionActiveRelChange(prev, rel));
    }
  }, []);

  const switchView = useCallback((next: GalleryViewMode, focusRel?: string) => {
    galleryPlayback.stopAll();
    setNavState((prev) => transitionSwitchView(prev, next, focusRel));
    const u = new URL(window.location.href);
    u.searchParams.set("view", next);
    window.history.replaceState(null, "", u.pathname + u.search);
  }, []);

  const handleSelectMediaFilter = useCallback((next: GalleryMediaFilter) => {
    galleryPlayback.stopAll();
    setNavState((prev) => transitionMediaFilterChange(prev));
    setMediaFilter(next);
  }, []);

  const toggleEditMode = useCallback(() => {
    const next = !editMode;
    setEditMode(next);
    if (next && !includeHidden) {
      setIncludeHidden(true);
    }
  }, [editMode, includeHidden]);

  const handlePhotoUpdated = useCallback((updated: PublicPhotoItem, setAsCover?: boolean) => {
    setDetail((prev) => {
      if (!prev) return prev;
      const items = prev.items.map((it) => (it.rel === updated.rel ? updated : it));
      return {
        ...prev,
        items,
        cover_path: setAsCover ? updated.rel : prev.cover_path,
      };
    });
    setSimilarSource((cur) => (cur && cur.rel === updated.rel ? updated : cur));
  }, []);

  // Global keyboard shortcuts: `/` or `Cmd/Ctrl + K` opens search popover
  useEffect(() => {
    if (status !== "ready") return;
    const onKey = (e: KeyboardEvent) => {
      if (document.querySelector("[data-gallery-lightbox]")) return;
      const isCmdK = (e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k";
      if (isCmdK) {
        e.preventDefault();
        setSearchOpen((v) => !v);
        return;
      }
      if (e.key === "/" && !e.metaKey && !e.ctrlKey && !e.altKey) {
        const target = e.target as HTMLElement | null;
        if (target?.closest("input, textarea, select, [contenteditable='true']")) return;
        e.preventDefault();
        setSearchOpen(true);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [status]);

  const clearSimilar = useCallback(() => {
    similarAbortRef.current?.abort();
    setSimilarSource(null);
    setSimilarResp(null);
    setSimilarError(null);
    setSimilarLoading(false);
    setSimilarLoadingMore(false);
    setSimilarLimit(SIMILAR_INITIAL_LIMIT);
    setWallFilterOnlyHits(false);
  }, []);

  const runSearch = useCallback(
    async (rawQuery: string, modeOverride?: GallerySearchMode) => {
      const q = rawQuery.trim().slice(0, 256);
      if (!q) {
        setSearchResult(null);
        setSearchError(null);
        return;
      }
      searchAbortRef.current?.abort();
      const ctrl = new AbortController();
      searchAbortRef.current = ctrl;
      const effectiveMode = modeOverride ?? searchMode;
      setSearchLoading(true);
      setSearchError(null);
      try {
        const resp = await searchPublicGallery(slug, {
          q,
          mode: effectiveMode,
          limit: 60,
          guestToken,
          signal: ctrl.signal,
        });
        if (ctrl.signal.aborted) return;
        clearSimilar();
        setSearchResult(resp);
        setSearchOpen(false);
        setClearMonthSeq((s) => s + 1);
        setResultSessionSeq((s) => s + 1);
      } catch (e) {
        if (ctrl.signal.aborted) return;
        if (e instanceof GalleryPublicApiError && e.needPassword) {
          setSearchOpen(false);
          void load({ tok: null });
          return;
        }
        setSearchError(e instanceof Error ? e.message : "检索失败");
      } finally {
        if (!ctrl.signal.aborted) setSearchLoading(false);
      }
    },
    [slug, searchMode, guestToken, load, clearSimilar],
  );

  const clearSearch = useCallback(() => {
    searchAbortRef.current?.abort();
    setSearchQuery("");
    setSearchResult(null);
    setSearchError(null);
    setSearchOpen(false);
    setWallFilterOnlyHits(false);
  }, []);

  const clearAllResults = useCallback(() => {
    clearSearch();
    clearSimilar();
  }, [clearSearch, clearSimilar]);

  const handleSearchTag = useCallback(
    (tag: string) => {
      const cleaned = tag.trim();
      if (!cleaned) return;
      clearSimilar();
      setSearchQuery(cleaned);
      void runSearch(cleaned);
    },
    [runSearch, clearSimilar],
  );

  const fetchSimilarWithLimit = useCallback(
    async (item: PublicPhotoItem, limit: number, isLoadMore: boolean) => {
      similarAbortRef.current?.abort();
      const ctrl = new AbortController();
      similarAbortRef.current = ctrl;
      if (!isLoadMore) {
        searchAbortRef.current?.abort();
        setSearchResult(null);
        setSearchError(null);
        setSearchOpen(false);
        setSimilarSource(item);
        setSimilarResp(null);
        setSimilarLoading(true);
        setResultSessionSeq((s) => s + 1);
      } else {
        setSimilarLoadingMore(true);
      }
      setSimilarError(null);
      setSimilarLimit(limit);
      try {
        const resp = await fetchSimilarPhotos(slug, {
          rel: item.rel,
          limit,
          guestToken,
          signal: ctrl.signal,
        });
        if (ctrl.signal.aborted) return;
        setSimilarResp(resp);
      } catch (e) {
        if (ctrl.signal.aborted) return;
        if (e instanceof GalleryPublicApiError && e.needPassword) {
          clearSimilar();
          void load({ tok: null });
          return;
        }
        setSimilarError(e instanceof Error ? e.message : "查找相似照片失败");
      } finally {
        if (!ctrl.signal.aborted) {
          setSimilarLoading(false);
          setSimilarLoadingMore(false);
        }
      }
    },
    [slug, guestToken, load, clearSimilar],
  );

  const openSimilar = useCallback(
    (item: PublicPhotoItem) => {
      if (!isImageItem(item)) return;
      void fetchSimilarWithLimit(item, SIMILAR_INITIAL_LIMIT, false);
    },
    [fetchSimilarWithLimit],
  );

  const handleLoadMoreSimilar = useCallback(() => {
    if (!similarSource || similarLoading || similarLoadingMore || similarLimit >= SIMILAR_MAX_LIMIT) return;
    void fetchSimilarWithLimit(similarSource, SIMILAR_MAX_LIMIT, true);
  }, [similarSource, similarLoading, similarLoadingMore, similarLimit, fetchSimilarWithLimit]);

  const handleFocusResultHit = useCallback((rel: string) => {
    setNavState((prev) => transitionOpenResultHit(prev, rel));
  }, []);

  const handleConsumeOpenRequest = useCallback((seq: number) => {
    setNavState((prev) => transitionConsumeOpenRequest(prev, seq));
  }, []);

  // Popular AI tags across the gallery for quick suggestions inside the search popover
  const suggestedTags = useMemo(() => {
    if (!detail) return [];
    const counts = new Map<string, number>();
    for (const it of detail.items) {
      for (const tag of it.ai_tags ?? []) {
        const t = tag.trim();
        if (t) counts.set(t, (counts.get(t) ?? 0) + 1);
      }
    }
    return Array.from(counts.entries())
      .sort((a, b) => b[1] - a[1])
      .slice(0, 8)
      .map(([t]) => t);
  }, [detail]);

  // Unified persistent search / similar results session (filtered uniformly by active mediaFilter
  // so SpatialWall seam, PhotoDeck, and 3D Corridor always share identical lists, counts, and clickable items)
  const activeResultSession = useMemo<ActiveResultSession | null>(() => {
    const byRel = new Map((detail?.items ?? []).map((it) => [it.rel, it]));
    if (similarSource) {
      const seen = new Set<string>();
      const rawEntries: ActiveResultSession["items"] = [];
      const freshSource = byRel.get(similarSource.rel) ?? similarSource;
      seen.add(freshSource.rel);
      rawEntries.push({ item: freshSource, score: 1 });
      for (const h of similarResp?.hits ?? []) {
        if (seen.has(h.item.rel)) continue;
        seen.add(h.item.rel);
        rawEntries.push({ item: byRel.get(h.item.rel) ?? h.item, score: h.score });
      }
      const filtered = applyMediaFilterToResultEntries(rawEntries, mediaFilter);
      const totalOtherPhotos = Math.max(0, (detail?.items.length ?? 0) - 1);
      const hitCount = similarResp?.hits.length ?? 0;
      const canLoadMore =
        !similarLoading &&
        (mediaFilter === "all" || mediaFilter === "image") &&
        similarLimit < SIMILAR_MAX_LIMIT &&
        hitCount >= similarLimit &&
        totalOtherPhotos > hitCount;

      return {
        kind: "similar",
        title: `相似于「${freshSource.title?.trim() || freshSource.name}」`,
        sourceItem: freshSource,
        method: similarResp?.method,
        loading: similarLoading,
        error: similarError,
        items: filtered.filteredEntries,
        unfilteredCount: filtered.unfilteredCount,
        otherTypeCount: filtered.otherTypeCount,
        emptyDueToMediaFilter: filtered.emptyDueToMediaFilter,
        canLoadMore,
        loadingMore: similarLoadingMore,
      };
    }

    if (searchResult) {
      const rawEntries: ActiveResultSession["items"] = searchResult.hits.map((h) => ({
        item: byRel.get(h.item.rel) ?? h.item,
        score: h.score,
        matchKind: h.match_kind,
      }));
      const filtered = applyMediaFilterToResultEntries(rawEntries, mediaFilter);
      return {
        kind: "search",
        title: `「${searchResult.query}」`,
        modeUsed: searchResult.mode_used,
        totalPhotos: searchResult.total_photos,
        loading: searchLoading,
        error: searchError,
        items: filtered.filteredEntries,
        unfilteredCount: filtered.unfilteredCount,
        otherTypeCount: filtered.otherTypeCount,
        emptyDueToMediaFilter: filtered.emptyDueToMediaFilter,
      };
    }

    return null;
  }, [
    detail,
    mediaFilter,
    similarSource,
    similarResp,
    similarLoading,
    similarLoadingMore,
    similarError,
    similarLimit,
    searchResult,
    searchLoading,
    searchError,
  ]);

  // Available media type filters (empty for image-only galleries so UI stays identical)
  const mediaFilterOptions = useMemo(
    () => (detail ? getAvailableMediaFilterOptions(detail.items) : []),
    [detail],
  );

  useEffect(() => {
    if (mediaFilter !== "all" && !mediaFilterOptions.some((o) => o.value === mediaFilter)) {
      setMediaFilter("all");
    }
  }, [mediaFilter, mediaFilterOptions]);

  const mediaFilteredDetail = useMemo<PublicGalleryDetail | null>(() => {
    if (!detail) return null;
    if (mediaFilter === "all") return detail;
    return {
      ...detail,
      items: filterGalleryItems(detail.items, mediaFilter),
    };
  }, [detail, mediaFilter]);

  // Effective gallery passed to each view:
  // - SpatialWall keeps the FULL (type-filtered) wall intact by default while showing type-filtered results in the seam
  //   (unless the user explicitly toggles "仅看命中").
  // - PhotoDeck & 3D Corridor slice to the exact same type-filtered result items as `activeResultSession.items`.
  const displayGallery = useMemo<PublicGalleryDetail | null>(() => {
    if (!mediaFilteredDetail) return null;
    if (!activeResultSession) return mediaFilteredDetail;
    if (view === "wall" && !wallFilterOnlyHits) return mediaFilteredDetail;
    if (activeResultSession.loading && activeResultSession.items.length <= 1) return mediaFilteredDetail;
    return {
      ...mediaFilteredDetail,
      items: activeResultSession.items.map((e) => e.item),
    };
  }, [mediaFilteredDetail, activeResultSession, view, wallFilterOnlyHits]);

  // ---- Password Gate Screen ----
  if (status === "locked" && unlockInfo) {
    return (
      <PasswordGate
        unlock={unlockInfo}
        themeMode={themeMode}
        onToggleTheme={onToggleTheme}
        onBackOverview={onBackOverview}
        onUnlocked={(token) => {
          setStatus("loading");
          void load({ tok: token });
        }}
      />
    );
  }

  // ---- Loading / Not Found / Error ----
  if (status === "loading") {
    return (
      <div className="flex min-h-dvh flex-col items-center justify-center gap-3">
        <Loader2 className="size-6 animate-spin opacity-50" />
        <span className="dh-gal-mono text-xs tracking-[0.04em]" style={{ color: "var(--gal-ink-3)" }}>
          Loading Exhibit
        </span>
      </div>
    );
  }

  if (status === "not_found" || status === "error" || !detail) {
    return (
      <div className="flex min-h-dvh flex-col items-center justify-center px-5 text-center">
        <div
          className="w-full max-w-md rounded-3xl border p-8"
          style={{ background: "var(--gal-surface)", borderColor: "var(--gal-border)", boxShadow: "var(--gal-card-shadow)" }}
        >
          <h1 className="dh-gal-serif text-2xl font-medium">
            {status === "not_found" ? "展厅不存在或暂未公开" : "无法打开展厅"}
          </h1>
          <p className="mt-2 text-sm" style={{ color: "var(--gal-ink-2)" }}>
            {errMsgText || "请检查链接是否正确，或返回展厅总览浏览其他作品集。"}
          </p>
          <button
            type="button"
            onClick={onBackOverview}
            className="mt-6 inline-flex h-10 items-center gap-1.5 rounded-full px-5 text-sm font-medium"
            style={{ background: "var(--gal-btn-dark-bg)", color: "var(--gal-btn-dark-fg)" }}
          >
            <ArrowLeft className="size-4" />
            返回公开展厅总览
          </button>
        </div>
      </div>
    );
  }

  const activeGallery = displayGallery ?? mediaFilteredDetail ?? detail;
  const lightboxIdx = lightboxRel ? activeGallery.items.findIndex((i) => i.rel === lightboxRel) : -1;
  const needsAdminAuth = detail.can_edit && (detail.visibility !== "public" || detail.items.some((i) => i.hidden));
  const semanticReady = Boolean(detail.search_capabilities?.semantic);
  const isResultFilteredEmpty = Boolean(
    activeResultSession &&
      !activeResultSession.loading &&
      !activeResultSession.error &&
      activeResultSession.emptyDueToMediaFilter,
  );
  const filteredEmptyCopy =
    isResultFilteredEmpty && activeResultSession
      ? formatFilteredResultEmptyMessage({
          kind: activeResultSession.kind,
          title: activeResultSession.title,
          mediaFilter,
          otherTypeCount: activeResultSession.otherTypeCount ?? 0,
        })
      : null;
  const isSearchEmpty = Boolean(
    !isResultFilteredEmpty &&
      searchResult &&
      !searchLoading &&
      !searchError &&
      searchResult.hits.length === 0 &&
      !similarSource &&
      (view !== "wall" || wallFilterOnlyHits),
  );
  const hasMediaFilterBar = mediaFilterOptions.length > 0;

  return (
    <div
      data-gallery-exhibit={detail.slug}
      data-active-view={view}
      data-media-filter={mediaFilter}
      className="relative min-h-dvh"
    >
      {/* Floating Minimal Gallery Top Bar */}
      <header className="pointer-events-none fixed inset-x-0 top-3.5 z-40 flex justify-center px-2.5 sm:px-5">
        <div className="dh-gal-topbar pointer-events-auto flex w-full max-w-5xl items-center justify-between gap-1.5 rounded-full px-2 py-1.5 sm:gap-2 sm:px-3">
          {/* Left: Back to /g/ + Title & count */}
          <div className="flex min-w-0 items-center gap-2">
            <a
              href="/g/"
              data-gallery-back
              onClick={(e) => {
                if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey || e.button !== 0) return;
                e.preventDefault();
                onBackOverview();
              }}
              aria-label="返回全部展厅"
              title="返回全部展厅"
              className="dh-gal-pill-btn inline-flex size-8 shrink-0 items-center justify-center rounded-full"
            >
              <ArrowLeft className="size-4" />
            </a>
            <div className="hidden min-w-0 pr-1 min-[440px]:block">
              <div className="flex items-baseline gap-2">
                <span className="dh-gal-serif truncate text-[15px] font-medium tracking-tight">
                  {detail.title}
                </span>
                <span className="dh-gal-mono hidden shrink-0 text-[11px] sm:inline" style={{ color: "var(--gal-ink-3)" }}>
                  {detail.photo_count} 帧
                </span>
              </div>
            </div>
          </div>

          {/* Center: View Switcher Capsule (Wall / Deck / 3D Corridor) */}
          <nav
            aria-label="展示视图切换"
            data-view-switcher
            className="flex shrink-0 items-center gap-0.5 rounded-full border p-0.5"
            style={{ borderColor: "var(--gal-border)", background: "color-mix(in oklab, var(--gal-bg) 55%, transparent)" }}
          >
            <button
              type="button"
              data-view-tab="wall"
              data-active={view === "wall" ? "true" : "false"}
              onClick={() => switchView("wall")}
              className="dh-gal-pill-btn inline-flex h-7 items-center gap-1 rounded-full px-1.5 text-[11px] font-medium sm:gap-1.5 sm:px-3 sm:text-xs"
            >
              <LayoutGrid className="size-3.5 shrink-0" />
              <span>拼接墙</span>
            </button>
            <button
              type="button"
              data-view-tab="deck"
              data-active={view === "deck" ? "true" : "false"}
              onClick={() => switchView("deck")}
              className="dh-gal-pill-btn inline-flex h-7 items-center gap-1 rounded-full px-1.5 text-[11px] font-medium sm:gap-1.5 sm:px-3 sm:text-xs"
            >
              <Layers className="size-3.5 shrink-0" />
              <span className="hidden sm:inline">相纸叠卡</span>
              <span className="sm:hidden">叠卡</span>
            </button>
            <button
              type="button"
              data-view-tab="corridor"
              data-active={view === "corridor" ? "true" : "false"}
              onClick={() => switchView("corridor")}
              className="dh-gal-pill-btn inline-flex h-7 items-center gap-1 rounded-full px-1.5 text-[11px] font-medium sm:gap-1.5 sm:px-3 sm:text-xs"
            >
              <Box className="size-3.5 shrink-0" />
              <span>3D 环廊</span>
            </button>
          </nav>

          {/* Right: Search Trigger + Admin-only Edit Mode + Theme Toggle */}
          <div className="flex shrink-0 items-center gap-1">
            <button
              type="button"
              data-gallery-search-trigger
              data-active={searchOpen || Boolean(searchResult) ? "true" : "false"}
              aria-label="搜索照片（快捷键 / 或 Cmd+K）"
              title={semanticReady ? "自然语言搜画面 (/ 或 ⌘K)" : "关键词搜索照片 (/ 或 ⌘K)"}
              onClick={() => setSearchOpen((v) => !v)}
              className="dh-gal-pill-btn relative inline-flex h-8 items-center justify-center gap-1.5 rounded-full border px-2 text-xs font-medium sm:px-2.5"
              style={{
                borderColor: searchOpen || searchResult ? "transparent" : "var(--gal-border-strong)",
              }}
            >
              <Search className="size-3.5 shrink-0" />
              <span className="hidden md:inline">{semanticReady ? "搜画面" : "搜索"}</span>
              <kbd
                className="dh-gal-mono hidden rounded border px-1 text-[10px] opacity-65 lg:inline"
                style={{ borderColor: "currentColor" }}
              >
                /
              </kbd>
              {semanticReady && !searchOpen && !searchResult && (
                <span
                  aria-hidden="true"
                  className="absolute -top-0.5 -right-0.5 size-2 rounded-full"
                  style={{ background: "var(--gal-accent)" }}
                />
              )}
            </button>

            {detail.can_edit && editMode && (
              <button
                type="button"
                data-gallery-toggle-hidden
                onClick={() => setIncludeHidden((v) => !v)}
                aria-pressed={includeHidden}
                title={includeHidden ? "当前显示隐藏照片" : "隐藏照片已过滤"}
                className="dh-gal-pill-btn hidden h-8 items-center gap-1 rounded-full px-2.5 text-xs sm:inline-flex"
                data-active={includeHidden ? "true" : "false"}
              >
                {includeHidden ? <Eye className="size-3.5" /> : <EyeOff className="size-3.5" />}
                <span className="hidden lg:inline">{includeHidden ? "含隐藏图" : "仅公开图"}</span>
              </button>
            )}

            {detail.can_edit && (
              <>
                <span
                  data-gallery-admin-badge
                  title="当前已登录管理员账号 · 仅管理员可见编辑功能，普通访客不可见"
                  className="hidden h-7 items-center gap-1 rounded-full border px-2 text-[11px] font-medium md:inline-flex"
                  style={{
                    borderColor: "color-mix(in oklab, var(--gal-accent) 42%, transparent)",
                    background: "var(--gal-accent-soft)",
                    color: "var(--gal-accent)",
                  }}
                >
                  <ShieldCheck className="size-3 shrink-0" />
                  <span>管理员</span>
                </span>
                <button
                  type="button"
                  data-gallery-edit-toggle
                  data-active={editMode ? "true" : "false"}
                  aria-pressed={editMode}
                  onClick={toggleEditMode}
                  title="仅已登录管理员可编辑照片标题与说明（普通访客不可见）"
                  className="dh-gal-pill-btn inline-flex h-8 items-center gap-1.5 rounded-full border px-2 text-xs font-medium sm:px-3"
                  style={{
                    borderColor: editMode ? "transparent" : "var(--gal-border-strong)",
                  }}
                >
                  <Pencil className="size-3.5" />
                  <span className="hidden sm:inline">{editMode ? "退出编辑" : "编辑模式"}</span>
                </button>
              </>
            )}

            <button
              type="button"
              onClick={onToggleTheme}
              data-gallery-theme-toggle
              aria-label={themeMode === "dark" ? "切换到暖纸白" : "切换到暗房黑"}
              title={themeMode === "dark" ? "暖纸白" : "暗房黑"}
              className="dh-gal-pill-btn inline-flex size-8 items-center justify-center rounded-full"
            >
              {themeMode === "dark" ? <Sun className="size-4" /> : <Moon className="size-4" />}
            </button>
          </div>
        </div>
      </header>

      {/* Media Type Filter Bar (ONLY shown when gallery actually contains video or audio) */}
      {hasMediaFilterBar && (
        <div className="pointer-events-none fixed inset-x-0 top-[62px] z-35 flex justify-center px-2.5 sm:px-5">
          <div
            role="tablist"
            aria-label="按媒体类型筛选"
            data-gallery-media-filter-bar
            className="dh-gal-topbar pointer-events-auto flex max-w-full items-center gap-0.5 overflow-x-auto rounded-full px-1.5 py-1"
          >
            {mediaFilterOptions.map((opt) => {
              const active = mediaFilter === opt.value;
              return (
                <button
                  key={opt.value}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  data-media-filter-btn={opt.value}
                  data-active={active ? "true" : "false"}
                  onClick={() => handleSelectMediaFilter(opt.value)}
                  className="dh-gal-pill-btn inline-flex h-7 shrink-0 items-center gap-1.5 rounded-full px-2.5 text-xs font-medium sm:px-3"
                >
                  <span>{opt.label}</span>
                  <span className="dh-gal-mono text-[10.5px] opacity-70">{opt.count}</span>
                </button>
              );
            })}
          </div>
        </div>
      )}

      {/* Centered Spotlight Command Search Modal (with blurred backdrop) */}
      <GallerySearchPopover
        open={searchOpen}
        query={searchQuery}
        mode={searchMode}
        loading={searchLoading}
        error={searchError}
        capabilities={detail.search_capabilities}
        suggestedTags={suggestedTags}
        onQueryChange={setSearchQuery}
        onModeChange={setSearchMode}
        onSubmit={(q, m) => void runSearch(q, m)}
        onClose={() => setSearchOpen(false)}
      />

      {/* Main Exhibition Stage */}
      {detail.items.length === 0 ? (
        <div className="flex min-h-dvh flex-col items-center justify-center px-6 text-center">
          <h2 className="dh-gal-serif text-2xl font-medium">展厅暂无可见内容</h2>
          <p className="mt-2 max-w-md text-sm" style={{ color: "var(--gal-ink-2)" }}>
            该目录中尚未发现受支持的媒体，或所有内容已被设为隐藏。
          </p>
        </div>
      ) : isResultFilteredEmpty && filteredEmptyCopy ? (
        <div
          data-gallery-search-empty="media-filter"
          className="flex min-h-dvh flex-col items-center justify-center px-5 pt-32 pb-16 text-center"
        >
          <div
            className="w-full max-w-md rounded-3xl border p-8"
            style={{
              background: "var(--gal-surface)",
              borderColor: "var(--gal-border)",
              boxShadow: "var(--gal-card-shadow)",
            }}
          >
            <div
              className="mx-auto mb-4 flex size-12 items-center justify-center rounded-full border"
              style={{ borderColor: "var(--gal-border-strong)", background: "var(--gal-bg-alt)", color: "var(--gal-ink-3)" }}
            >
              {activeResultSession?.kind === "similar" ? <Sparkles className="size-5" /> : <Search className="size-5" />}
            </div>
            <h2 className="dh-gal-serif text-xl font-medium">{filteredEmptyCopy.heading}</h2>
            <p className="mt-2 text-sm leading-relaxed" style={{ color: "var(--gal-ink-2)" }}>
              {filteredEmptyCopy.detail}
            </p>
            <div className="mt-6 flex flex-wrap items-center justify-center gap-2">
              <button
                type="button"
                data-result-show-all-types
                onClick={() => handleSelectMediaFilter("all")}
                className="inline-flex h-9 items-center gap-1.5 rounded-full px-4 text-xs font-medium transition hover:opacity-90"
                style={{ background: "var(--gal-btn-dark-bg)", color: "var(--gal-btn-dark-fg)" }}
              >
                查看全部类型
              </button>
              <button
                type="button"
                data-result-clear-search
                onClick={clearAllResults}
                className="inline-flex h-9 items-center gap-1.5 rounded-full border px-4 text-xs font-medium transition hover:opacity-80"
                style={{ borderColor: "var(--gal-border-strong)", color: "var(--gal-ink)" }}
              >
                {filteredEmptyCopy.clearLabel}
              </button>
            </div>
          </div>
        </div>
      ) : isSearchEmpty && searchResult ? (
        <div
          data-gallery-search-empty
          className="flex min-h-dvh flex-col items-center justify-center px-5 pt-28 pb-16 text-center"
        >
          <div
            className="w-full max-w-md rounded-3xl border p-8"
            style={{
              background: "var(--gal-surface)",
              borderColor: "var(--gal-border)",
              boxShadow: "var(--gal-card-shadow)",
            }}
          >
            <div
              className="mx-auto mb-4 flex size-12 items-center justify-center rounded-full border"
              style={{ borderColor: "var(--gal-border-strong)", background: "var(--gal-bg-alt)", color: "var(--gal-ink-3)" }}
            >
              {semanticReady ? <Sparkles className="size-5" /> : <Search className="size-5" />}
            </div>
            <h2 className="dh-gal-serif text-xl font-medium">未找到与「{searchResult.query}」匹配的画面</h2>
            <p className="mt-2 text-sm leading-relaxed" style={{ color: "var(--gal-ink-2)" }}>
              {semanticReady
                ? "试试换一个更自然的画面描述、光线氛围或拍摄地点关键词。"
                : "当前为关键词检索，试试搜索照片标题、说明文字、AI 标签或地点。"}
            </p>
            <div className="mt-6 flex flex-wrap items-center justify-center gap-2">
              <button
                type="button"
                onClick={() => setSearchOpen(true)}
                className="inline-flex h-9 items-center gap-1.5 rounded-full border px-4 text-xs font-medium transition hover:opacity-80"
                style={{ borderColor: "var(--gal-border-strong)", color: "var(--gal-ink)" }}
              >
                <Search className="size-3.5" />
                重新搜索
              </button>
              <button
                type="button"
                onClick={clearSearch}
                className="inline-flex h-9 items-center gap-1.5 rounded-full px-4 text-xs font-medium transition hover:opacity-90"
                style={{ background: "var(--gal-btn-dark-bg)", color: "var(--gal-btn-dark-fg)" }}
              >
                清除筛选，返回全部展品
              </button>
            </div>
          </div>
        </div>
      ) : view === "corridor" ? (
        <CorridorGallery
          gallery={activeGallery}
          themeMode={themeMode}
          guestToken={guestToken}
          editMode={editMode}
          initialRel={navState.corridorInitialRel}
          hasMediaFilterBar={hasMediaFilterBar}
          lightboxOpen={lightboxIdx >= 0}
          focusRequest={navState.openRequest}
          onConsumeFocusRequest={handleConsumeOpenRequest}
          clearMonthSeq={clearMonthSeq}
          activeResultSession={activeResultSession}
          onActiveRelChange={handleActiveRelChange}
          onSelectResultPhoto={handleFocusResultHit}
          onLoadMoreResults={activeResultSession?.kind === "similar" ? handleLoadMoreSimilar : undefined}
          onOpenSearch={() => setSearchOpen(true)}
          onClearResults={clearAllResults}
          onSwitchView={switchView}
          onOpenLightbox={(rel) => {
            galleryPlayback.stopAll();
            setLightboxRel(rel);
          }}
          onPhotoUpdated={handlePhotoUpdated}
          onFindSimilar={(it) => openSimilar(it)}
          onSearchTag={handleSearchTag}
          onAuthRequired={() => void load({ tok: null })}
        />
      ) : view === "deck" ? (
        <PhotoDeck
          gallery={activeGallery}
          themeMode={themeMode}
          guestToken={guestToken}
          editMode={editMode}
          initialRel={navState.deckInitialRel}
          hasMediaFilterBar={hasMediaFilterBar}
          lightboxOpen={lightboxIdx >= 0}
          focusRequest={navState.openRequest}
          onConsumeFocusRequest={handleConsumeOpenRequest}
          activeResultSession={activeResultSession}
          onActiveRelChange={handleActiveRelChange}
          onSelectResultPhoto={handleFocusResultHit}
          onLoadMoreResults={activeResultSession?.kind === "similar" ? handleLoadMoreSimilar : undefined}
          onOpenSearch={() => setSearchOpen(true)}
          onClearResults={clearAllResults}
          onOpenLightbox={(rel) => {
            galleryPlayback.stopAll();
            setLightboxRel(rel);
          }}
          onPhotoUpdated={handlePhotoUpdated}
          onFindSimilar={(it) => openSimilar(it)}
          onSearchTag={handleSearchTag}
          onAuthRequired={() => void load({ tok: null })}
        />
      ) : (
        <SpatialWall
          gallery={activeGallery}
          guestToken={guestToken}
          editMode={editMode}
          initialRel={navState.wallInitialRel}
          hasMediaFilterBar={hasMediaFilterBar}
          lightboxOpen={lightboxIdx >= 0}
          isSearchFiltered={Boolean(activeResultSession && wallFilterOnlyHits) || mediaFilter !== "all"}
          focusRequest={navState.openRequest}
          onConsumeFocusRequest={handleConsumeOpenRequest}
          clearMonthSeq={clearMonthSeq}
          activeResultSession={activeResultSession}
          resultSessionSeq={resultSessionSeq}
          wallFilterOnlyHits={wallFilterOnlyHits}
          onActiveRelChange={handleActiveRelChange}
          onToggleWallFilterOnlyHits={() => setWallFilterOnlyHits((v) => !v)}
          onLoadMoreResults={activeResultSession?.kind === "similar" ? handleLoadMoreSimilar : undefined}
          onOpenSearch={() => setSearchOpen(true)}
          onClearResults={clearAllResults}
          onOpenInDeck={(rel) => switchView("deck", rel)}
          onOpenLightbox={(rel) => {
            galleryPlayback.stopAll();
            setLightboxRel(rel);
          }}
          onPhotoUpdated={handlePhotoUpdated}
          onFindSimilar={(it) => openSimilar(it)}
          onSearchTag={handleSearchTag}
          onAuthRequired={() => void load({ tok: null })}
        />
      )}

      {/* Distraction-free Fullscreen Lightbox */}
      {lightboxIdx >= 0 && (
        <GalleryLightbox
          items={activeGallery.items}
          index={lightboxIdx}
          onIndexChange={(next) => {
            const it = activeGallery.items[next];
            if (it) {
              setLightboxRel(it.rel);
              setNavState((prev) => transitionActiveRelChange(prev, it.rel));
            }
          }}
          onClose={() => {
            galleryPlayback.stopAll();
            setLightboxRel(null);
          }}
          guestToken={guestToken}
          needsAdminAuth={needsAdminAuth}
          allowDownload={detail.allow_download}
          showExif={detail.show_exif}
          galleryTitle={detail.title}
          onAuthRequired={() => void load({ tok: null })}
        />
      )}
    </div>
  );
}

// ============================================================================
// Minimalist Museum Password Gate
// ============================================================================

function PasswordGate({
  unlock,
  themeMode,
  onToggleTheme,
  onBackOverview,
  onUnlocked,
}: {
  unlock: UnlockNeeded;
  themeMode: GalleryThemeMode;
  onToggleTheme: () => void;
  onBackOverview: () => void;
  onUnlocked: (token: string) => void;
}) {
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!password.trim() || busy) return;
    setBusy(true);
    setErr("");
    try {
      const resp = await unlockPublicGallery(unlock.slug, password);
      onUnlocked(resp.token);
    } catch (ex) {
      setErr(ex instanceof Error ? ex.message : "密码错误");
    } finally {
      setBusy(false);
    }
  };

  return (
    <div data-gallery-password-gate={unlock.slug} className="relative flex min-h-dvh flex-col items-center justify-center px-5 py-12">
      <div className="fixed top-5 right-5 flex items-center gap-2">
        <button
          type="button"
          onClick={onToggleTheme}
          aria-label={themeMode === "dark" ? "切换到暖纸白" : "切换到暗房黑"}
          className="inline-flex size-9 items-center justify-center rounded-full border"
          style={{ borderColor: "var(--gal-border-strong)", background: "var(--gal-surface)", color: "var(--gal-ink-2)" }}
        >
          {themeMode === "dark" ? <Sun className="size-4" /> : <Moon className="size-4" />}
        </button>
      </div>

      <div
        className="w-full max-w-sm rounded-3xl border p-8 text-center"
        style={{
          background: "var(--gal-surface)",
          borderColor: "var(--gal-border)",
          boxShadow: "var(--gal-paper-shadow)",
        }}
      >
        <div
          className="mx-auto mb-5 flex size-12 items-center justify-center rounded-full border"
          style={{ borderColor: "var(--gal-border-strong)", background: "var(--gal-bg-alt)", color: "var(--gal-accent)" }}
        >
          <Lock className="size-5" />
        </div>

        <p className="dh-gal-mono text-xs tracking-[0.04em]" style={{ color: "var(--gal-ink-3)" }}>
          Private Exhibition
        </p>
        <h1 className="dh-gal-serif mt-2 text-2xl font-medium tracking-tight">{unlock.title}</h1>
        {unlock.subtitle && (
          <p className="mt-1.5 text-[13.5px]" style={{ color: "var(--gal-ink-2)" }}>
            {unlock.subtitle}
          </p>
        )}

        <form onSubmit={submit} className="mt-6 space-y-3 text-left">
          <div className="relative">
            <KeyRound
              className="pointer-events-none absolute top-1/2 left-3.5 size-4 -translate-y-1/2"
              style={{ color: "var(--gal-ink-3)" }}
            />
            <input
              type="password"
              autoFocus
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              placeholder="请输入展厅访问密码"
              aria-label="展厅访问密码"
              data-gallery-password-input
              className="h-11 w-full rounded-xl border pr-3.5 pl-10 text-sm outline-none focus:ring-2"
              style={{
                background: "var(--gal-bg)",
                borderColor: "var(--gal-border-strong)",
                color: "var(--gal-ink)",
              }}
            />
          </div>

          {err && (
            <p role="alert" data-gallery-password-error className="text-center text-xs text-red-600">
              {err}
            </p>
          )}

          <button
            type="submit"
            disabled={busy || !password.trim()}
            data-gallery-password-submit
            className="inline-flex h-11 w-full items-center justify-center gap-2 rounded-xl text-sm font-medium transition disabled:opacity-50"
            style={{
              background: "var(--gal-btn-dark-bg)",
              color: "var(--gal-btn-dark-fg)",
            }}
          >
            {busy && <Loader2 className="size-4 animate-spin" />}
            解锁进入展厅
          </button>
        </form>

        <button
          type="button"
          onClick={onBackOverview}
          className="mt-5 inline-flex items-center gap-1 text-xs underline-offset-4 hover:underline"
          style={{ color: "var(--gal-ink-3)" }}
        >
          <ArrowLeft className="size-3.5" />
          返回公开展厅总览
        </button>
      </div>
    </div>
  );
}
