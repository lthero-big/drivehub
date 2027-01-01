import { useCallback, useEffect, useMemo, useRef, useState, type CSSProperties, type DragEvent, type MouseEvent as RMouseEvent, type PointerEvent as RPointerEvent, type ReactNode, type RefObject } from "react";
import { createPortal } from "react-dom";
import {
  ArrowDownAZ, Check, CheckSquare, ClipboardCopy, Clock, Copy, Download, ExternalLink, Eye, FileArchive, Film, Filter, FolderInput, FolderPlus, FolderUp, Grid2x2, Images, Info, KeyRound, Link2, List,
  MoreHorizontal, Pencil, RefreshCw, Share2, Shield, Star, StarOff, Trash2, Upload, X, Lock, Tag as TagIcon,
} from "lucide-react";
import { ApiError, client, fileUrl, ok, pathPassword, rawFetch, zipUrl, type FsItem } from "../lib/api";
import { favorites, useFavorites } from "../lib/favs";
import { appLink, copyText } from "../lib/links";
import { tabs } from "../lib/tabs";
import { fsTrash as trash, undoableDelete } from "../lib/trash";
import { SkFileGrid, SkFileRows, TagRow } from "../ui/r6";
import { ghostAbort, ghostEnd, ghostHint, ghostMove, ghostStart, type GhostTone } from "../lib/dragGhost";
import {
  canHoverEnterFolder,
  computeAutoScrollVelocity,
  computeGalleryTileClickSelection,
  computeRowClickSelection,
  computeScrollDelta,
  DRAG_THRESHOLD_PX,
  HOVER_ENTER_MS,
  HOVER_PAGE_MS,
  invalidDropMessage,
  isSameListQuery,
  resolveNextPage,
  validateDropTarget,
  type DropInvalidReason,
  type ListQueryKey,
} from "../lib/dragLogic";
import { chooseFolderToolbarTier } from "../lib/toolbarLayout";
import { FileBreadcrumb } from "./FileBreadcrumb";
import { moveQueue, useMoveQueue } from "../lib/moveQueue";
import { useApp } from "../lib/app";
import { filesHref, go } from "../lib/router";
import { filmLaunch } from "../lib/films";
import { fromDataTransfer, fromFileList, uploads, useUploads } from "../lib/uploads";
import { binSpot, hasExternalFiles, isInternalDrag, isOverBin, PhCard, PhRow, placeholdersFor, setUploadOrigin, TrashZone } from "./DragUpload";
import { baseName, cx, errMsg, fmtSize, fmtTime, joinPath, kindOf } from "../lib/util";
import { ask, Button, Checkbox, ConfirmButton, confirmDlg, ContextMenu, Empty, IconButton, Input, Menu, MenuItem, MenuSep, Pager, toast } from "../ui/ui";
import { SegmentedDrag } from "../ui/motion";
import { DirPicker } from "./DirPicker";
import { DetailsDialog } from "./FileDialogs";
import { GalleryFormModal } from "./GalleryFormModal";
import { ShareDialog } from "./ShareDialog";
import { isOverShareFolder, ShareFolderDragTarget, shareFolderSpot } from "./ShareFolder";
import { shareFolder, useShareFolder, type ShareFolderSpot } from "../lib/shareFolder";
import { TagDialog } from "./TagDialog";
import { WavePlayerBar, WaveRowExtra } from "./WaveList";
import { tagStore, useTags, type Tag } from "../lib/tags";
import { usePrefs } from "../lib/prefs";
import { ChipGroup, useHoverReveal } from "../ui/r5";
import { FileIcon, FolderIcon } from "./FileIcon";
import { MediaCover } from "./MediaCover";
import { cachedVideoCover, clearMountCoverPause, coverCacheKey, mountOfPath, pauseMountCovers } from "../lib/videoCover";
import { MountBadge, MountCardCover, resolveMountBrand } from "./MountBrandVisual";
import { BentoGallery } from "./BentoGallery";
import { isBlurred } from "../lib/tags";

/** nearest vertically scrollable ancestor (rubber-band auto-scroll). */
function scroller(el: HTMLElement | null): HTMLElement {
  for (let n = el?.parentElement; n; n = n.parentElement) {
    const o = getComputedStyle(n).overflowY;
    if ((o === "auto" || o === "scroll") && n.scrollHeight > n.clientHeight) return n;
  }
  return (document.scrollingElement as HTMLElement) ?? document.documentElement;
}

/** Nearest overflow-y scroll container (works even before content overflows, e.g. across folder navigation). */
function findScrollContainer(el: HTMLElement | null): HTMLElement {
  for (let n = el?.parentElement; n; n = n.parentElement) {
    const o = getComputedStyle(n).overflowY;
    if (o === "auto" || o === "scroll") return n;
  }
  return (document.scrollingElement as HTMLElement) ?? document.documentElement;
}

type DragTarget =
  | { kind: "none" }
  | { kind: "trash" }
  | { kind: "share-folder" }
  | { kind: "crumb"; path: string; label: string }
  | { kind: "folder"; path: string; label: string }
  | { kind: "current-dir"; path: string; label: string }
  | { kind: "pager"; action: string; nextPage: number }
  | { kind: "invalid"; reason: DropInvalidReason; label?: string };

type DragSession = {
  pointerId: number;
  x0: number;
  y0: number;
  x: number;
  y: number;
  active: boolean;
  inViewport: boolean;
  isAutoScrolling: boolean;
  originPath: string;
  originPage: number;
  item: FsItem;
  srcEl: HTMLElement;
  items: FsItem[];
  paths: string[];
  trashSpot: { x: number; y: number } | null;
  shareSpot: ShareFolderSpot | null;
  target: DragTarget;
  scrollEl: HTMLElement | null;
  rafId: number;
  lastFrameTs: number;
  scrollCarry: number;
  hoverEnterTimer: number;
  hoverEnterPath: string | null;
  hoverPageTimer: number;
  hoverPageKey: string | null;
  awaitingDirLoad: boolean;
  awaitingPageLoad: boolean;
};

type View = "list" | "grid" | "gallery";
type Sort = { by: "name" | "size" | "modified"; desc: boolean };
const PAGE_SIZES = [30, 60, 100, 200];
const pageSize0 = () => Number(localStorage.getItem("dh_pagesize_files")) || 60;

function useStored<T>(key: string, init: T): [T, (v: T) => void] {
  const [v, set] = useState<T>(() => {
    try {
      const s = localStorage.getItem(key);
      return s ? (JSON.parse(s) as T) : init;
    } catch {
      return init;
    }
  });
  return [v, (x: T) => (set(x), localStorage.setItem(key, JSON.stringify(x)))];
}

function Readme({ item }: { item: FsItem }) {
  const [html, setHtml] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    (async () => {
      const r = await rawFetch(fileUrl(item.path), { headers: { range: "bytes=0-262143" } });
      if (!r.ok) return;
      const [{ marked }, purify] = await Promise.all([import("marked"), import("dompurify")]);
      const out = purify.default.sanitize(await marked.parse(await r.text(), { gfm: true }));
      if (live) setHtml(out);
    })().catch(() => {});
    return () => {
      live = false;
    };
  }, [item.path]);
  if (!html) return null;
  return (
    <section className="mt-4 rounded-xl border border-line bg-panel">
      <header className="border-b border-line px-4 py-2 text-xs font-medium text-muted">{item.name}</header>
      <article className="prose-dh px-5 py-3" dangerouslySetInnerHTML={{ __html: html }} />
    </section>
  );
}

/** Floating liquid-glass control island for the current selection: bottom-centre, crisp surface step hover & micro-press. */
function Dock({ children, label }: { children: ReactNode; label: string }) {
  return createPortal(
    <div
      role="toolbar"
      aria-label={label}
      data-selection-dock=""
      className="dock dh-glass-capsule fixed bottom-4 z-40 flex max-w-[calc(100vw-1rem)] items-center gap-0.5 overflow-x-auto rounded-[20px] p-1.5 sm:overflow-visible"
    >
      {children}
    </div>,
    document.body,
  );
}

function DockBtn({ icon, label, onClick, danger, className }: { icon: ReactNode; label: string; onClick: () => void; danger?: boolean; className?: string }) {
  return (
    <button
      type="button"
      onClick={onClick}
      aria-label={label}
      className={cx(
        className,
        "dock-btn relative flex size-10 shrink-0 flex-col items-center justify-center rounded-xl [&>svg]:size-[18px] [&>svg]:stroke-[1.6]",
        danger ? "text-danger hover:bg-danger-soft" : "text-fg-2 hover:bg-surface-2/85 hover:text-fg",
      )}
    >
      {icon}
      <span className="dock-tip pointer-events-none absolute -top-8 left-1/2 hidden rounded-lg bg-fg px-2 py-1 text-xs whitespace-nowrap text-bg shadow-elev-2 sm:block">{label}</span>
    </button>
  );
}

export function FileBrowser({
  path,
  hidden,
  subbarRef,
  subbarWidth = 0,
  hasTabs = false,
  scrolled = false,
  topbarSlotEl = null,
  actionsSlotEl = null,
  drawerSlotEl = null,
}: {
  path: string;
  hidden?: boolean;
  subbarRef?: RefObject<HTMLDivElement | null>;
  subbarWidth?: number;
  hasTabs?: boolean;
  scrolled?: boolean;
  topbarSlotEl?: HTMLDivElement | null;
  actionsSlotEl?: HTMLDivElement | null;
  drawerSlotEl?: HTMLDivElement | null;
}) {
  const { fsVersion, bumpFs, isAdmin, me } = useApp();
  const pf = usePrefs();
  const myTags = useTags();
  const [tagMap, setTagMap] = useState<Record<string, Tag[]>>({});
  const [tagBar, setTagBar] = useState(false);
  const [filterBar, setFilterBar] = useState(false);
  const filterInputRef = useRef<HTMLInputElement>(null);
  const [tagFilter, setTagFilter] = useState<string[]>([]);
  const [tagMode, setTagMode] = useState<"any" | "all">("any");
  const [tagging, setTagging] = useState<FsItem[] | null>(null);
  const [tagElsewhere, setTagElsewhere] = useState<{ path: string; name: string; tags: Tag[] }[]>([]);
  const hover = useHoverReveal();
  useFavorites();
  const [items, setItems] = useState<FsItem[] | null>(null);
  const [total, setTotal] = useState(0);
  const [page, setPage] = useState(1);
  const [PAGE, setPAGE] = useState(pageSize0);
  const [err, setErr] = useState<{ msg: string; status: number; code?: string; retryAfter?: number } | null>(null);
  const [listMeta, setListMeta] = useState<{
    stale: boolean;
    warning: string | null;
    warningCode: string | null;
    retryAfterSecs: number | null;
    mountKind: string | null;
    canShare: boolean;
  }>({ stale: false, warning: null, warningCode: null, retryAfterSecs: null, mountKind: null, canShare: false });
  const [view, setView] = useStored<View>("dh_view", "list");
  const [sort, setSort] = useStored<Sort>("dh_sort", { by: "name", desc: false });
  const [cols, setCols] = useStored<number>("dh_gallery_cols", 4);
  const [sel, setSel] = useState<Set<string>>(new Set());
  const anchor = useRef<number>(-1);
  const lastClickRef = useRef<{ path: string; time: number; prevSel: Set<string>; prevAnchor: number } | null>(null);
  const moveState = useMoveQueue();
  const [ctxMenu, setCtxMenu] = useState<{ x: number; y: number; item: FsItem | null } | null>(null);
  const closeCtx = useCallback(() => setCtxMenu(null), []);
  const [sharing, setSharing] = useState<FsItem[]>([]);
  const [publishGalleryPath, setPublishGalleryPath] = useState<string | null>(null);
  const [details, setDetails] = useState<FsItem | null>(null);
  const [gone, setGone] = useState<Set<string>>(new Set());
  const [opening, setOpening] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const [picker, setPicker] = useState<null | "move" | "copy">(null);
  const [pw, setPw] = useState("");
  const [dragPaths, setDragPaths] = useState<string[] | null>(null);
  const [trashSpot, setTrashSpot] = useState<{ x: number; y: number } | null>(null);
  const [trashHot, setTrashHot] = useState(false);
  const [trashGulp, setTrashGulp] = useState<{ x: number; y: number; n: number } | null>(null);
  const [shareSpot, setShareSpot] = useState<ShareFolderSpot | null>(null);
  const [shareHot, setShareHot] = useState(false);
  const [shareGulp, setShareGulp] = useState<{ x: number; y: number; added: number; skipped: number } | null>(null);
  const shareFolderItems = useShareFolder();
  const shareFolderItemsRef = useRef(shareFolderItems);
  shareFolderItemsRef.current = shareFolderItems;
  const canShareHere = !!me && (isAdmin || listMeta.canShare);
  const canShareRef = useRef(canShareHere);
  canShareRef.current = canShareHere;
  const [dropFolder, setDropFolder] = useState<string | null>(null);
  const [hoverEnterFolder, setHoverEnterFolder] = useState<string | null>(null);
  const [hoverEnterSeq, setHoverEnterSeq] = useState(0);
  const [dropCrumb, setDropCrumb] = useState<string | null>(null);
  const [dropCurrentDir, setDropCurrentDir] = useState(false);
  const [hoverPageKey, setHoverPageKey] = useState<string | null>(null);
  const [hoverPageSeq, setHoverPageSeq] = useState(0);
  const [dragBanner, setDragBanner] = useState<{ text: string; tone: GhostTone } | null>(null);
  const [band, setBand] = useState<{ l: number; t: number; w: number; h: number } | null>(null);
  const bandRef = useRef<{ x0: number; y0: number; lx: number; ly: number; base: Set<string>; mode: "new" | "add" | "toggle"; moved: boolean; sc: HTMLElement } | null>(null);
  const areaRef = useRef<HTMLDivElement>(null);
  const pendingPageRef = useRef<number | null>(null);
  const loadSeqRef = useRef<number>(0);
  const pathRef = useRef(path);
  pathRef.current = path;
  const pageRef = useRef(page);
  const queryRef = useRef<ListQueryKey>({ path, page, perPage: PAGE, sortBy: sort.by, sortDesc: sort.desc });
  const viewRef = useRef<View>(view);
  viewRef.current = view;
  const galleryDirtyRef = useRef(false);
  const gallerySeqRef = useRef(0);
  const dragSessionRef = useRef<DragSession | null>(null);
  const dragCleanupRef = useRef<(() => void) | null>(null);
  const trashGulpTimerRef = useRef<number>(0);
  const shareGulpTimerRef = useRef<number>(0);
  const ups = useUploads();
  const [tick, setTick] = useState(0);
  const fileInput = useRef<HTMLInputElement>(null);
  const dirInput = useRef<HTMLInputElement>(null);
  const isRoot = path === "/";

  const load = useCallback(
    async (refresh = false, pg = 1) => {
      const seq = ++loadSeqRef.current;
      const req: ListQueryKey = { path, page: pg, perPage: PAGE, sortBy: sort.by, sortDesc: sort.desc };
      queryRef.current = req;
      pageRef.current = pg;
      setErr(null);
      try {
        type ListRespExt = {
          total: number;
          items: FsItem[];
          stale?: boolean;
          warning?: string | null;
          warning_code?: string | null;
          retry_after_secs?: number | null;
          mount_kind?: string | null;
          can_share?: boolean;
        };
        const r = (await ok(client.GET("/api/fs/list", { params: { query: { path, page: pg, per_page: PAGE, sort: sort.by, order: sort.desc ? "desc" : "asc", refresh } } }))) as ListRespExt;
        if (loadSeqRef.current !== seq || !isSameListQuery(req, queryRef.current)) return;
        const maxPg = Math.max(1, Math.ceil(r.total / PAGE));
        let finalRes = r;
        if (pg > maxPg) {
          const req2: ListQueryKey = { ...req, page: maxPg };
          queryRef.current = req2;
          pageRef.current = maxPg;
          const r2 = (await ok(client.GET("/api/fs/list", { params: { query: { path, page: maxPg, per_page: PAGE, sort: sort.by, order: sort.desc ? "desc" : "asc", refresh } } }))) as ListRespExt;
          if (loadSeqRef.current !== seq || !isSameListQuery(req2, queryRef.current)) return;
          finalRes = r2;
          setTotal(r2.total);
          setPage(maxPg);
          setItems(r2.items);
        } else {
          setTotal(r.total);
          setPage(pg);
          setItems(r.items);
        }
        setListMeta({
          stale: !!finalRes.stale,
          warning: finalRes.warning ?? null,
          warningCode: finalRes.warning_code ?? null,
          retryAfterSecs: finalRes.retry_after_secs ?? null,
          mountKind: finalRes.mount_kind ?? null,
          canShare: finalRes.can_share ?? !!me,
        });
        const mnt = mountOfPath(path);
        if (mnt) {
          if (finalRes.warning_code === "p115_rate_limited" && finalRes.retry_after_secs) {
            pauseMountCovers(mnt, finalRes.retry_after_secs);
          } else if (!finalRes.stale) {
            clearMountCoverPause(mnt);
          }
        }
        if (me) tagStore.ofDir(path).then(setTagMap, () => setTagMap({}));
        if (!moveQueue.hasPending()) moveQueue.acknowledgeDone();
      } catch (e) {
        if (loadSeqRef.current !== seq) return;
        const apiErr = e instanceof ApiError ? e : null;
        const mnt = mountOfPath(path);
        if (mnt && (apiErr?.errorCode === "p115_rate_limited" || apiErr?.status === 429)) {
          pauseMountCovers(mnt, apiErr.retryAfterSecs ?? 60);
        }
        setListMeta((prev) => ({ ...prev, stale: false, warning: null, warningCode: null, retryAfterSecs: null }));
        setErr({
          msg: errMsg(e),
          status: apiErr?.status ?? 0,
          code: apiErr?.errorCode,
          retryAfter: apiErr?.retryAfterSecs,
        });
        setItems([]);
      }
    },
    [path, sort.by, sort.desc, me, PAGE],
  );

  useEffect(() => {
    setItems(null);
    setSel(new Set());
    anchor.current = -1;
    const pg = pendingPageRef.current ?? 1;
    pendingPageRef.current = null;
    load(false, pg);
  }, [load]);
  useEffect(() => {
    if (fsVersion) load(true);
  }, [fsVersion]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(
    () =>
      uploads.onDone((p) => {
        if (p.startsWith(path === "/" ? "/" : path + "/")) debounceReload();
      }),
    [path], // eslint-disable-line react-hooks/exhaustive-deps
  );
  const reloadTimer = useRef<number>(0);
  const debounceReload = () => {
    clearTimeout(reloadTimer.current);
    reloadTimer.current = window.setTimeout(() => load(true), 400);
  };

  const fetchGalleryItems = useCallback(
    async (targetPath: string, sortBy: Sort["by"], sortDesc: boolean, refresh: boolean): Promise<FsItem[]> => {
      const acc: FsItem[] = [];
      let pg = 1;
      let expected = Infinity;
      while (acc.length < expected) {
        const r = await ok(
          client.GET("/api/fs/list", {
            params: {
              query: {
                path: targetPath,
                page: pg,
                per_page: 1000,
                sort: sortBy,
                order: sortDesc ? "desc" : "asc",
                refresh,
              },
            },
          }),
        );
        expected = r.total;
        acc.push(...r.items);
        if (!r.items.length || acc.length >= expected) break;
        pg += 1;
      }
      return acc;
    },
    [],
  );

  /**
   * Silently refreshes the active view after background moves settle:
   * - Preserves the user's current scroll position (never rewrites stale pre-request scrollTop).
   * - Checks path, page, perPage, sort, view, and loadSeq; if any changed mid-flight (including
   *   switching list/grid <-> gallery in either direction), discards stale data and retries for
   *   the latest query and view.
   * - Syncs `galleryAll` when in gallery view (or invalidates it when in list/grid view).
   * - Returns `true` only when fresh server data was applied, so failed refreshes never unhide moved files.
   */
  const silentRefresh = useCallback(async (attempt = 0): Promise<boolean> => {
    const startView = viewRef.current;
    const req: ListQueryKey = { ...queryRef.current, view: startView };
    const startSeq = loadSeqRef.current;
    const isGallery = startView === "gallery";
    const gallerySeq = isGallery ? ++gallerySeqRef.current : 0;
    const isStillCurrent = () =>
      loadSeqRef.current === startSeq &&
      isSameListQuery(req, { ...queryRef.current, view: viewRef.current });

    try {
      const listPromise = ok(
        client.GET("/api/fs/list", {
          params: {
            query: {
              path: req.path,
              page: req.page,
              per_page: req.perPage,
              sort: req.sortBy as Sort["by"],
              order: req.sortDesc ? "desc" : "asc",
              refresh: true,
            },
          },
        }),
      );
      const galleryPromise = isGallery
        ? fetchGalleryItems(req.path, req.sortBy as Sort["by"], req.sortDesc, true)
        : Promise.resolve<FsItem[] | null>(null);

      const [r, freshGallery] = await Promise.all([listPromise, galleryPromise]);

      if (!isStillCurrent()) {
        return attempt < 6 ? silentRefresh(attempt + 1) : false;
      }

      const maxPg = Math.max(1, Math.ceil(r.total / req.perPage));
      if (req.page > maxPg) {
        const req2: ListQueryKey = { path: req.path, page: maxPg, perPage: req.perPage, sortBy: req.sortBy, sortDesc: req.sortDesc };
        const r2 = await ok(
          client.GET("/api/fs/list", {
            params: {
              query: {
                path: req2.path,
                page: req2.page,
                per_page: req2.perPage,
                sort: req2.sortBy as Sort["by"],
                order: req2.sortDesc ? "desc" : "asc",
                refresh: true,
              },
            },
          }),
        );
        if (!isStillCurrent()) {
          return attempt < 6 ? silentRefresh(attempt + 1) : false;
        }
        queryRef.current = req2;
        pageRef.current = maxPg;
        setTotal(r2.total);
        setPage(maxPg);
        setItems(r2.items);
      } else {
        setTotal(r.total);
        setItems(r.items);
      }

      if (isGallery && freshGallery !== null) {
        if (gallerySeqRef.current === gallerySeq) {
          galleryDirtyRef.current = false;
          setGalleryAll(freshGallery);
        }
      } else {
        galleryDirtyRef.current = true;
        setGalleryAll(null);
      }

      if (me) tagStore.ofDir(req.path).then(setTagMap, () => setTagMap({}));
      return true;
    } catch {
      return false;
    }
  }, [fetchGalleryItems, me]);

  useEffect(
    () =>
      moveQueue.onSettled((ev) => {
        silentRefresh().then((applied) => {
          if (applied) moveQueue.acknowledgeDone(ev.succeeded);
        });
      }),
    [silentRefresh],
  );

  const [q, setQ] = useState("");
  useEffect(() => setQ(""), [path]);
  const all = useMemo(
    () => (items ?? []).filter((i) => !gone.has(i.path) && !moveState.hiddenPaths.has(i.path)),
    [items, gone, moveState.hiddenPaths],
  );
  const list = useMemo(() => {
    let l = q.trim() ? all.filter((i) => i.name.toLowerCase().includes(q.trim().toLowerCase())) : all;
    if (tagFilter.length) {
      const want = tagFilter.map(Number);
      l = l.filter((i) => {
        const has = (tagMap[i.path] ?? []).map((t) => t.id);
        return tagMode === "all" ? want.every((w) => has.includes(w)) : want.some((w) => has.includes(w));
      });
    }
    return l;
  }, [all, q, tagFilter, tagMode, tagMap]);
  useEffect(() => setTagFilter([]), [path]);
  useEffect(() => {
    if (!tagFilter.length) return setTagElsewhere([]);
    tagStore.files(tagFilter.map(Number), tagMode).then((r) => setTagElsewhere(r.filter((x) => (x.path.slice(0, x.path.lastIndexOf("/")) || "/") !== path)), () => setTagElsewhere([]));
  }, [tagFilter, tagMode, path, tagMap]);
  /** Tags stay on one line (+N overflow chip), so a heavily tagged file never makes its row taller. */
  const tagPills = (i: FsItem, grid = false) => {
    const ts = tagMap[i.path];
    return ts?.length ? <TagRow tags={ts} className={grid ? "mt-1 w-full" : "max-w-[45%] min-w-12"} /> : null;
  };
  const audios = useMemo(() => list.filter((i) => !i.is_dir && kindOf(i.name) === "audio"), [list]);
  const isMedia = (i: FsItem) => !i.is_dir && (kindOf(i.name) === "image" || kindOf(i.name) === "video");
  const isPdf = (i: FsItem) => !i.is_dir && kindOf(i.name) === "pdf";
  const hasCover = (i: FsItem) => isMedia(i) || isPdf(i);
  const [galleryAll, setGalleryAll] = useState<FsItem[] | null>(null);
  useEffect(() => {
    if (view !== "gallery") return;
    let live = true;
    const seq = ++gallerySeqRef.current;
    fetchGalleryItems(path, sort.by, sort.desc, galleryDirtyRef.current)
      .then((acc) => { if (live && gallerySeqRef.current === seq) (galleryDirtyRef.current = false, setGalleryAll(acc)); })
      .catch(() => { if (live && gallerySeqRef.current === seq) setGalleryAll([]); });
    return () => { live = false; };
  }, [view, path, sort.by, sort.desc, fsVersion, fetchGalleryItems]);
  const galleryItems = useMemo(() => {
    const src = (galleryAll ?? all).filter((i) => !gone.has(i.path) && !moveState.hiddenPaths.has(i.path) && isMedia(i));
    let l = q.trim() ? src.filter((i) => i.name.toLowerCase().includes(q.trim().toLowerCase())) : src;
    if (tagFilter.length) {
      const want = tagFilter.map(Number);
      l = l.filter((i) => {
        const has = (tagMap[i.path] ?? []).map((t) => t.id);
        return tagMode === "all" ? want.every((w) => has.includes(w)) : want.some((w) => has.includes(w));
      });
    }
    return l;
  }, [galleryAll, all, gone, moveState.hiddenPaths, q, tagFilter, tagMode, tagMap]);
  const selected = useMemo(
    () => (view === "gallery" ? galleryItems : list).filter((i) => sel.has(i.path)),
    [view, galleryItems, list, sel],
  );
  const galleryImages = galleryItems.filter((i) => kindOf(i.name) === "image");
  const galleryVideos = galleryItems.filter((i) => kindOf(i.name) === "video");
  const colsUsed = cols < 3 ? 3 : cols > 5 ? 5 : cols;
  const phs = useMemo(() => placeholdersFor(ups, path, new Set((items ?? []).map((i) => i.name)), Date.now()), [ups, path, items, tick]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    const last = Math.max(0, ...ups.filter((u) => u.status === "done").map((u) => u.doneAt ?? 0));
    if (!last || Date.now() - last > 6000) return;
    const t = setTimeout(() => setTick((x) => x + 1), 6100 - (Date.now() - last));
    return () => clearTimeout(t);
  }, [ups]);
  const readme = useMemo(() => list.find((i) => !i.is_dir && /^readme\.(md|markdown)$/i.test(i.name)), [list]);

  const open = (i: FsItem) => {
    if (!i.is_dir) return tabs.open(i);
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return go(filesHref(i.path));
    setOpening(i.path); // let the folder icon "open" before navigating
    setTimeout(() => (setOpening(null), go(filesHref(i.path))), 170);
  };
  const openInNewTab = (i: FsItem) => window.open(appLink(i), "_blank", "noopener");
  const copy = async (text: string, what: string) => ((await copyText(text)) ? toast.ok(`${what}已复制`) : toast.err("复制失败"));

  const click = (e: RMouseEvent, i: FsItem, idx: number) => {
    const target = e.target as HTMLElement;
    if (target.closest("button,[role=menu],[role=checkbox],input,[data-no-row-select]")) return;
    // Second click of a double-click: let onDoubleClick restore pre-dblclick selection and open without flicker
    if (e.detail >= 2 && lastClickRef.current?.path === i.path && Date.now() - lastClickRef.current.time < 700) {
      return;
    }
    lastClickRef.current = { path: i.path, time: Date.now(), prevSel: new Set(sel), prevAnchor: anchor.current };
    const res = computeRowClickSelection({
      sel,
      anchor: anchor.current,
      listPaths: list.map((x) => x.path),
      clickedPath: i.path,
      clickedIdx: idx,
      shiftKey: e.shiftKey,
      metaOrCtrlKey: e.metaKey || e.ctrlKey,
      isCoarsePointer: window.matchMedia("(pointer: coarse)").matches,
    });
    if (res.action === "open") return open(i);
    setSel(res.sel);
    anchor.current = res.anchor;
  };
  const onItemDoubleClick = (e: RMouseEvent, i: FsItem) => {
    const target = e.target as HTMLElement;
    if (target.closest("button,[role=menu],[role=checkbox],input,label,[data-no-row-select]")) return;
    if (lastClickRef.current && lastClickRef.current.path === i.path && Date.now() - lastClickRef.current.time < 700) {
      setSel(lastClickRef.current.prevSel);
      anchor.current = lastClickRef.current.prevAnchor;
      lastClickRef.current = null;
    }
    open(i);
  };
  const toggle = (i: FsItem) => {
    const n = new Set(sel);
    if (n.has(i.path)) n.delete(i.path);
    else n.add(i.path);
    setSel(n);
  };

  // ---- actions --------------------------------------------------------------
  const mkdir = async () => {
    const name = await ask("新建文件夹", { label: "名称", value: "新建文件夹", confirm: "创建" });
    if (!name?.trim()) return;
    try {
      await ok(client.POST("/api/fs/mkdir", { body: { path: joinPath(path, name.trim()) } }));
      toast.ok("已创建");
      load(true);
    } catch (e) {
      toast.err(errMsg(e));
    }
  };
  const rename = async (i: FsItem) => {
    const name = await ask("重命名", { label: "新名称", value: i.name, confirm: "重命名" });
    if (!name?.trim() || name === i.name) return;
    try {
      await ok(client.POST("/api/fs/rename", { body: { path: i.path, new_name: name.trim() } }));
      tabs.forget([i.path]);
      favorites.forget([i.path]);
      shareFolder.onRename(i.path, name.trim());
      load(true);
    } catch (e) {
      toast.err(errMsg(e));
    }
  };
  /** Delete with undo: hide now, commit after the toast's undo window (dialog → toast morph). */
  const scheduleDelete = (its: FsItem[]) => {
    setSel(new Set());
    undoableDelete({
      items: its,
      key: (i) => i.path,
      name: (i) => i.name,
      hide: (ps) => setGone((g) => new Set([...g, ...ps])),
      unhide: (ps) => setGone((g) => new Set([...g].filter((p) => !ps.includes(p)))),
      exec: trash.exec,
      beacon: trash.beacon,
      after: (ok) => {
        tabs.forget(ok);
        favorites.forget(ok);
        shareFolder.onDelete(ok);
        bumpFs();
        return load(true);
      },
    });
  };
  const remove = async (its: FsItem[]) => {
    if (!its.length) return;
    const yes = await confirmDlg(its.length === 1 ? `删除「${its[0].name}」？` : `删除 ${its.length} 项？`, { label: "文件夹会连同内容一起删除。5 秒内可以撤销。", confirm: "删除", danger: true });
    if (yes) scheduleDelete(its);
  };
  const enqueueMove = useCallback((paths: string[], dst: string) => {
    const check = validateDropTarget(paths, dst);
    if (!check.valid) {
      if (check.reason === "read_only") toast.err(invalidDropMessage(check.reason, baseName(dst)));
      return;
    }
    const added = moveQueue.enqueue(check.movablePaths, dst);
    if (!added.length) return;
    const movedSet = new Set(added.map((j) => j.src));
    setSel((prev) => {
      let changed = false;
      const next = new Set(prev);
      for (const p of movedSet) if (next.delete(p)) changed = true;
      return changed ? next : prev;
    });
  }, []);

  const transfer = async (kind: "move" | "copy", dst: string) => {
    setPicker(null);
    if (kind === "move") {
      const pathsToMove = view === "gallery" ? [...sel] : selected.map((i) => i.path);
      enqueueMove(pathsToMove, dst);
      return;
    }
    let tasks = 0;
    for (const i of selected) {
      try {
        const r = await ok(client.POST("/api/fs/copy", { body: { src: i.path, dst: joinPath(dst, i.name) } }));
        if (r.task_id) tasks++;
      } catch (e) {
        toast.err(`${i.name}：${errMsg(e)}`);
      }
    }
    toast.ok(tasks ? `已创建 ${tasks} 个后台任务（任务中心可看进度）` : "已复制");
    setSel(new Set());
    load(true, pageRef.current);
    bumpFs();
  };
  const download = (its: FsItem[]) => {
    if (its.length === 1 && !its[0].is_dir) {
      const a = document.createElement("a");
      a.href = fileUrl(its[0].path, { download: true });
      a.download = its[0].name;
      a.click();
      return;
    }
    const name = its.length === 1 ? its[0].name : `${baseName(path) || "drivehub"}-${its.length}项`;
    location.href = zipUrl(its.map((i) => i.path), name);
  };
  const addFiles = (files: { file: File; path: string }[], from?: { x: number; y: number }) => {
    if (from) setUploadOrigin(from.x, from.y);
    if (isRoot) return toast.err("请先进入一个存储再上传");
    if (files.length) uploads.add(files);
  };

  // ---- keyboard / paste / drop ----------------------------------------------
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement;
      if (hidden || t.closest("input,textarea,select,[role=dialog],[role=menu]")) return;
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "a") {
        e.preventDefault();
        setSel(new Set((view === "gallery" ? galleryItems : list).map((i) => i.path)));
      } else if (e.key === "Escape") {
        if (!document.querySelector("[role=dialog],[role=menu]")) setSel(new Set());
      }
      else if ((e.key === "Delete" || (e.key === "Backspace" && e.metaKey)) && selected.length) remove(selected);
      else if (e.key === "F2" && selected.length === 1) rename(selected[0]);
      else if (e.key === "Enter" && selected.length === 1) open(selected[0]);
      else if (e.key === "Backspace" && !isRoot && !selected.length) go(filesHref(path.slice(0, path.lastIndexOf("/")) || "/"));
    };
    const onPaste = (e: ClipboardEvent) => {
      const t = e.target as HTMLElement;
      if (hidden || t.closest("input,textarea")) return;
      const fs = e.clipboardData?.files;
      if (fs?.length) {
        e.preventDefault();
        addFiles(fromFileList(fs, path), { x: window.innerWidth / 2, y: 120 });
      }
    };
    window.addEventListener("keydown", onKey);
    window.addEventListener("paste", onPaste);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("paste", onPaste);
    };
  });
  const onDrop = async (e: DragEvent) => {
    setDragging(false);
    // dragging one of our own rows/cards (even an image) must never be treated as an upload
    if (isInternalDrag(e.dataTransfer)) return;
    if (!hasExternalFiles(e.dataTransfer)) return;
    e.preventDefault();
    const from = { x: e.clientX, y: e.clientY };
    addFiles(await fromDataTransfer(e.dataTransfer, path), from);
  };

  // ---- internal drag (Pointer Events: zero-jitter ghost, edge auto-scroll, crumbs, hover-enter, hover-page, trash) ----
  const totalPagesRef = useRef(1);
  totalPagesRef.current = Math.max(1, Math.ceil(total / PAGE));
  const itemsRef = useRef(items);
  itemsRef.current = items;
  const allRef = useRef(all);
  allRef.current = all;
  const listRef = useRef(list);
  listRef.current = list;
  const galleryItemsRef = useRef(galleryItems);
  galleryItemsRef.current = galleryItems;
  const selRef = useRef(sel);
  selRef.current = sel;
  const selectedRef = useRef(selected);
  selectedRef.current = selected;
  const loadRef = useRef(load);
  loadRef.current = load;
  const scheduleDeleteRef = useRef(scheduleDelete);
  scheduleDeleteRef.current = scheduleDelete;

  const moveIntoRef = useRef(enqueueMove);
  moveIntoRef.current = enqueueMove;

  const clearDragTimers = (s: DragSession) => {
    if (s.hoverEnterTimer) {
      window.clearTimeout(s.hoverEnterTimer);
      s.hoverEnterTimer = 0;
    }
    if (s.hoverEnterPath) {
      s.hoverEnterPath = null;
      setHoverEnterFolder(null);
    }
    if (s.hoverPageTimer) {
      window.clearTimeout(s.hoverPageTimer);
      s.hoverPageTimer = 0;
    }
    if (s.hoverPageKey) {
      s.hoverPageKey = null;
      setHoverPageKey(null);
    }
  };

  const evaluateDragHit = useCallback((s: DragSession) => {
    if (!s.active) return;
    const { x, y } = s;

    const setBannerAndHint = (text: string, tone: GhostTone) => {
      ghostHint(text, tone);
      setDragBanner((prev) => (prev?.text === text && prev?.tone === tone ? prev : { text, tone }));
    };

    const clearHoverEnter = () => {
      if (s.hoverEnterTimer) {
        window.clearTimeout(s.hoverEnterTimer);
        s.hoverEnterTimer = 0;
      }
      if (s.hoverEnterPath !== null) {
        s.hoverEnterPath = null;
        setHoverEnterFolder(null);
      }
    };
    const clearHoverPage = () => {
      if (s.hoverPageTimer) {
        window.clearTimeout(s.hoverPageTimer);
        s.hoverPageTimer = 0;
      }
      if (s.hoverPageKey !== null) {
        s.hoverPageKey = null;
        setHoverPageKey(null);
      }
    };

    const sameMountReadOnly = (targetPath: string) => {
      const srcItem = s.items[0];
      if (!srcItem?.read_only) return false;
      const srcMount = srcItem.path.split("/").filter(Boolean)[0];
      const dstMount = targetPath.split("/").filter(Boolean)[0];
      return !!srcMount && srcMount === dstMount;
    };

    // 1. Trash bin and share folder have highest priority (z-index 66)
    if (isOverBin(x, y, s.trashSpot)) {
      s.target = { kind: "trash" };
      clearHoverEnter();
      clearHoverPage();
      setTrashHot(true);
      setShareHot(false);
      setDropCrumb(null);
      setDropFolder(null);
      setDropCurrentDir(false);
      setBannerAndHint(s.paths.length > 1 ? `松手删除 ${s.paths.length} 项` : "松手删除", "danger");
      return;
    }
    setTrashHot(false);

    if (isOverShareFolder(x, y, s.shareSpot)) {
      s.target = { kind: "share-folder" };
      clearHoverEnter();
      clearHoverPage();
      setShareHot(true);
      setDropCrumb(null);
      setDropFolder(null);
      setDropCurrentDir(false);
      const existing = new Set(shareFolderItemsRef.current.map((it) => it.path));
      const allIn = s.paths.length > 0 && s.paths.every((p) => existing.has(p));
      setBannerAndHint(
        allIn
          ? "已在分享夹中"
          : s.paths.length > 1
            ? `松手放入分享夹（${s.paths.length} 项）`
            : "松手放入分享夹",
        allIn ? "muted" : "accent",
      );
      return;
    }
    setShareHot(false);

    const el = document.elementFromPoint(x, y) as HTMLElement | null;

    // 2. Breadcrumb segment
    const crumbEl = el?.closest<HTMLElement>("[data-drop-crumb]");
    if (crumbEl) {
      clearHoverEnter();
      clearHoverPage();
      setDropFolder(null);
      setDropCurrentDir(false);
      const crumbPath = crumbEl.dataset.dropCrumb!;
      const label = crumbPath === "/" ? "全部" : baseName(crumbPath);
      const check = validateDropTarget(s.paths, crumbPath, { readOnly: sameMountReadOnly(crumbPath) });
      if (check.valid) {
        s.target = { kind: "crumb", path: crumbPath, label };
        setDropCrumb(crumbPath);
        setBannerAndHint(`松手移动到「${label}」`, "accent");
      } else {
        s.target = { kind: "invalid", reason: check.reason, label };
        setDropCrumb(null);
        setBannerAndHint(invalidDropMessage(check.reason, label), "muted");
      }
      return;
    }
    setDropCrumb(null);

    // 3. Pager button (hover to turn page continuously)
    const pagerEl = el?.closest<HTMLElement>("[data-drag-page]");
    if (pagerEl) {
      clearHoverEnter();
      setDropFolder(null);
      setDropCurrentDir(false);
      const action = pagerEl.dataset.dragPage!;
      const nextPage = resolveNextPage(action, pageRef.current, totalPagesRef.current);
      if (nextPage !== null) {
        s.target = { kind: "pager", action, nextPage };
        const hint = action === "prev" ? "停留翻到上一页…" : action === "next" ? "停留翻到下一页…" : `停留翻到第 ${nextPage} 页…`;
        setBannerAndHint(hint, "neutral");
        if (!s.awaitingPageLoad && s.hoverPageKey !== action) {
          clearHoverPage();
          s.hoverPageKey = action;
          setHoverPageKey(action);
          setHoverPageSeq((n) => n + 1);
          s.hoverPageTimer = window.setTimeout(() => {
            s.hoverPageTimer = 0;
            if (!s.active) return;
            const targetPg = resolveNextPage(action, pageRef.current, totalPagesRef.current);
            if (targetPg === null) {
              s.hoverPageKey = null;
              setHoverPageKey(null);
              return;
            }
            s.awaitingPageLoad = true;
            s.hoverPageKey = null;
            setHoverPageKey(null);
            loadRef.current(false, targetPg).finally(() => {
              if (dragSessionRef.current === s) s.awaitingPageLoad = false;
            });
          }, HOVER_PAGE_MS);
        }
      } else {
        s.target = { kind: "none" };
        clearHoverPage();
        setBannerAndHint("拖到文件夹、路径栏或分页按钮", "neutral");
      }
      return;
    }
    clearHoverPage();

    // 4. Folder row or grid card
    const folderEl = el?.closest<HTMLElement>("[data-drop-folder-path]");
    if (folderEl) {
      setDropCurrentDir(false);
      const folderPath = folderEl.dataset.dropFolderPath!;
      const folderName = folderEl.dataset.dropFolderName || baseName(folderPath);
      const folderRo = folderEl.dataset.dropFolderReadonly === "1";
      const check = validateDropTarget(s.paths, folderPath, { readOnly: folderRo });
      if (check.valid) {
        s.target = { kind: "folder", path: folderPath, label: folderName };
        setDropFolder(folderPath);
        const canEnter =
          !s.isAutoScrolling &&
          !s.awaitingDirLoad &&
          itemsRef.current !== null &&
          canHoverEnterFolder(s.paths, folderPath, { readOnly: folderRo });
        if (canEnter) {
          setBannerAndHint(`移动到「${folderName}」· 停留进入`, "accent");
          if (s.hoverEnterPath !== folderPath) {
            clearHoverEnter();
            s.hoverEnterPath = folderPath;
            setHoverEnterFolder(folderPath);
            setHoverEnterSeq((n) => n + 1);
            s.hoverEnterTimer = window.setTimeout(() => {
              s.hoverEnterTimer = 0;
              if (!s.active || s.hoverEnterPath !== folderPath) return;
              s.hoverEnterPath = null;
              s.awaitingDirLoad = true;
              setHoverEnterFolder(null);
              setDropFolder(null);
              go(filesHref(folderPath));
            }, HOVER_ENTER_MS);
          }
        } else {
          if (s.isAutoScrolling) clearHoverEnter();
          setBannerAndHint(`松手移动到「${folderName}」`, "accent");
        }
      } else {
        s.target = { kind: "invalid", reason: check.reason, label: folderName };
        setDropFolder(null);
        clearHoverEnter();
        setBannerAndHint(invalidDropMessage(check.reason, folderName), "muted");
      }
      return;
    }
    setDropFolder(null);
    clearHoverEnter();

    // 5. Blank or non-folder area inside a navigated valid directory
    const areaEl = el?.closest<HTMLElement>("[data-testid='file-area']");
    if (areaEl) {
      const curPath = pathRef.current;
      const curReadOnly = sameMountReadOnly(curPath) || allRef.current.some((x) => x.read_only);
      const check = validateDropTarget(s.paths, curPath, { readOnly: curReadOnly });
      if (check.valid) {
        const label = baseName(curPath);
        s.target = { kind: "current-dir", path: curPath, label };
        setDropCurrentDir(true);
        setBannerAndHint(`松手移动到当前目录「${label}」`, "accent");
        return;
      }
    }

    setDropCurrentDir(false);
    s.target = { kind: "none" };
    setBannerAndHint("拖到文件夹、路径栏或分页按钮", "neutral");
  }, []);

  // Re-evaluate hit target after directory or page finishes loading during an active drag
  // (enables continuous hover-paging and multi-level hover-enter).
  useEffect(() => {
    const s = dragSessionRef.current;
    if (!s?.active || items === null) return;
    s.awaitingDirLoad = false;
    s.awaitingPageLoad = false;
    const raf = requestAnimationFrame(() => {
      if (dragSessionRef.current === s && s.active) evaluateDragHit(s);
    });
    return () => cancelAnimationFrame(raf);
  }, [items, path, page, evaluateDragHit]);

  // Clean up any active drag on unmount or when FileBrowser is hidden (e.g. tab opened)
  useEffect(() => {
    if (hidden) dragCleanupRef.current?.();
  }, [hidden]);
  useEffect(() => () => {
    dragCleanupRef.current?.();
    if (trashGulpTimerRef.current) window.clearTimeout(trashGulpTimerRef.current);
    if (shareGulpTimerRef.current) window.clearTimeout(shareGulpTimerRef.current);
  }, []);

  const onItemPointerDown = (e: RPointerEvent<HTMLElement>, i: FsItem) => {
    if (isRoot || e.button !== 0 || e.pointerType === "touch") return;
    const t = e.target as HTMLElement;
    if (t.closest("button,input,textarea,select,label,[role=checkbox],[role=menu]")) return;

    // Clean up any stray prior session
    dragCleanupRef.current?.();

    const srcEl = e.currentTarget;
    const session: DragSession = {
      pointerId: e.pointerId,
      x0: e.clientX,
      y0: e.clientY,
      x: e.clientX,
      y: e.clientY,
      active: false,
      inViewport: true,
      isAutoScrolling: false,
      originPath: pathRef.current,
      originPage: pageRef.current,
      item: i,
      srcEl,
      items: [],
      paths: [],
      trashSpot: null,
      shareSpot: null,
      target: { kind: "none" },
      scrollEl: null,
      rafId: 0,
      lastFrameTs: 0,
      scrollCarry: 0,
      hoverEnterTimer: 0,
      hoverEnterPath: null,
      hoverPageTimer: 0,
      hoverPageKey: null,
      awaitingDirLoad: false,
      awaitingPageLoad: false,
    };
    dragSessionRef.current = session;

    const clearDragChrome = () => {
      document.body.classList.remove("dh-dragging");
      setTrashSpot(null);
      setTrashHot(false);
      setShareSpot(null);
      setShareHot(false);
      setDropFolder(null);
      setHoverEnterFolder(null);
      setDropCrumb(null);
      setDropCurrentDir(false);
      setHoverPageKey(null);
      setDragBanner(null);
    };

    const clearDragSlots = () => {
      if (!dragSessionRef.current?.active) setDragPaths(null);
    };

    const detachListeners = () => {
      window.removeEventListener("pointermove", onMove, true);
      window.removeEventListener("pointerup", onUp, true);
      window.removeEventListener("pointercancel", onCancel, true);
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("blur", onWindowBlur);
      document.documentElement.removeEventListener("pointerleave", onLeaveViewport);
      if (session.rafId) {
        cancelAnimationFrame(session.rafId);
        session.rafId = 0;
      }
      clearDragTimers(session);
      if (dragSessionRef.current === session) dragSessionRef.current = null;
      if (dragCleanupRef.current === abortAll) dragCleanupRef.current = null;
    };

    const suppressNextClick = () => {
      const stopClick = (ev: MouseEvent) => {
        ev.preventDefault();
        ev.stopPropagation();
        window.removeEventListener("click", stopClick, true);
      };
      window.addEventListener("click", stopClick, true);
      window.setTimeout(() => window.removeEventListener("click", stopClick, true), 120);
    };

    const abortAll = () => {
      const wasActive = session.active;
      session.active = false;
      detachListeners();
      if (wasActive) {
        ghostAbort();
        clearDragChrome();
        clearDragSlots();
      }
    };
    dragCleanupRef.current = abortAll;

    const tickAutoScroll = (now: number) => {
      if (!session.active) return;
      const dt = session.lastFrameTs ? now - session.lastFrameTs : 16.7;
      session.lastFrameTs = now;

      const sc = session.scrollEl;
      const pausedByTarget =
        session.target.kind === "trash" ||
        session.target.kind === "share-folder" ||
        session.target.kind === "crumb" ||
        session.target.kind === "pager";

      let vel = 0;
      if (sc && session.inViewport && !pausedByTarget) {
        const rc =
          sc === document.scrollingElement || sc === document.documentElement
            ? { top: 0, bottom: window.innerHeight, left: 0, right: window.innerWidth }
            : sc.getBoundingClientRect();
        const stickyBottom = subbarRef?.current?.getBoundingClientRect().bottom;
        vel = computeAutoScrollVelocity(session.x, session.y, {
          top: Math.max(0, rc.top),
          bottom: Math.min(window.innerHeight, rc.bottom),
          left: Math.max(0, rc.left),
          right: Math.min(window.innerWidth, rc.right),
          scrollTop: sc.scrollTop,
          scrollHeight: sc.scrollHeight,
          clientHeight: sc.clientHeight,
          stickyBottom,
        });
      }

      const wasScrolling = session.isAutoScrolling;
      if (vel !== 0 && sc) {
        session.isAutoScrolling = true;
        session.scrollCarry += computeScrollDelta(vel, dt);
        const step = Math.trunc(session.scrollCarry);
        if (step !== 0) {
          const prev = sc.scrollTop;
          sc.scrollTop = prev + step;
          session.scrollCarry -= step;
          if (sc.scrollTop !== prev) {
            evaluateDragHit(session);
          } else {
            session.isAutoScrolling = false;
            session.scrollCarry = 0;
            if (wasScrolling) evaluateDragHit(session);
          }
        }
      } else {
        session.scrollCarry = 0;
        session.isAutoScrolling = false;
        if (wasScrolling) evaluateDragHit(session);
      }

      session.rafId = requestAnimationFrame(tickAutoScroll);
    };

    const activateDrag = (ev: PointerEvent) => {
      session.active = true;
      const pool = viewRef.current === "gallery" ? galleryItemsRef.current : listRef.current;
      const dragItems = selRef.current.has(i.path) ? pool.filter((x) => selRef.current.has(x.path)) : [i];
      const safeItems = dragItems.length ? dragItems : [i];
      if (!selRef.current.has(i.path)) setSel(new Set([i.path]));
      session.items = safeItems;
      session.paths = safeItems.map((x) => x.path);
      const home = srcEl.getBoundingClientRect();
      session.trashSpot = binSpot(home);
      session.shareSpot = canShareRef.current ? shareFolderSpot(home, session.trashSpot) : null;
      session.scrollEl = findScrollContainer(areaRef.current);

      document.body.classList.add("dh-dragging");
      hover.hide();
      (document.activeElement as HTMLElement | null)?.blur?.();

      ghostStart({
        x: ev.clientX,
        y: ev.clientY,
        downX: session.x0,
        downY: session.y0,
        sourceEl: srcEl,
        view: viewRef.current,
        count: safeItems.length,
      });

      if (trashGulpTimerRef.current) window.clearTimeout(trashGulpTimerRef.current);
      if (shareGulpTimerRef.current) window.clearTimeout(shareGulpTimerRef.current);
      setTrashGulp(null);
      setShareGulp(null);
      setDragPaths(session.paths);
      setTrashSpot(session.trashSpot);
      setShareSpot(session.shareSpot);

      evaluateDragHit(session);
      session.lastFrameTs = performance.now();
      session.rafId = requestAnimationFrame(tickAutoScroll);
    };

    const onMove = (ev: PointerEvent) => {
      if (ev.pointerId !== session.pointerId) return;
      session.x = ev.clientX;
      session.y = ev.clientY;
      session.inViewport =
        ev.clientX >= 0 &&
        ev.clientY >= 0 &&
        ev.clientX <= window.innerWidth &&
        ev.clientY <= window.innerHeight;

      if (!session.active) {
        if (Math.hypot(ev.clientX - session.x0, ev.clientY - session.y0) < DRAG_THRESHOLD_PX) return;
        activateDrag(ev);
        return;
      }

      ghostMove(ev.clientX, ev.clientY);
      evaluateDragHit(session);
    };

    const onLeaveViewport = () => {
      session.inViewport = false;
    };

    const onUp = (ev: PointerEvent) => {
      if (ev.pointerId !== session.pointerId) return;
      if (!session.active) {
        detachListeners();
        return;
      }
      session.x = ev.clientX;
      session.y = ev.clientY;
      evaluateDragHit(session);

      const finalTarget = session.target;
      const finalItems = session.items;
      const finalPaths = session.paths;
      const spot = session.trashSpot;
      const sfSpot = session.shareSpot;

      session.active = false;
      detachListeners();
      clearDragChrome();
      suppressNextClick();

      if (finalTarget.kind === "trash") {
        clearDragSlots();
        ghostEnd("delete");
        if (spot) {
          setTrashGulp({ x: spot.x, y: spot.y, n: finalItems.length });
          if (trashGulpTimerRef.current) window.clearTimeout(trashGulpTimerRef.current);
          trashGulpTimerRef.current = window.setTimeout(() => setTrashGulp(null), 800);
        }
        if (finalItems.length) scheduleDeleteRef.current(finalItems);
      } else if (finalTarget.kind === "share-folder") {
        clearDragSlots();
        ghostEnd("drop");
        const addedRes = shareFolder.add(finalItems);
        if (sfSpot) {
          setShareGulp({
            x: sfSpot.x,
            y: sfSpot.y,
            added: addedRes.added.length,
            skipped: addedRes.skipped.length,
          });
          if (shareGulpTimerRef.current) window.clearTimeout(shareGulpTimerRef.current);
          shareGulpTimerRef.current = window.setTimeout(() => setShareGulp(null), 750);
        }
        if (addedRes.added.length > 0 && addedRes.skipped.length === 0) {
          toast.ok(
            addedRes.added.length === 1
              ? `已放入分享夹：${addedRes.added[0].name}`
              : `已放入分享夹（${addedRes.added.length} 项）`,
          );
        } else if (addedRes.added.length > 0) {
          toast.ok(`已放入 ${addedRes.added.length} 项（${addedRes.skipped.length} 项已在分享夹中）`);
        } else {
          toast.info(
            finalItems.length === 1
              ? `「${finalItems[0].name}」已在分享夹中`
              : "所选文件已在分享夹中",
          );
        }
      } else if (
        finalTarget.kind === "folder" ||
        finalTarget.kind === "crumb" ||
        finalTarget.kind === "current-dir"
      ) {
        clearDragSlots();
        ghostEnd("drop");
        moveIntoRef.current(finalPaths, finalTarget.path);
      } else if (finalTarget.kind === "invalid" && finalTarget.reason === "read_only") {
        ghostEnd("cancel", { onDone: clearDragSlots });
        toast.err(invalidDropMessage("read_only", finalTarget.label));
      } else {
        ghostEnd("cancel", { onDone: clearDragSlots });
      }
    };

    const onCancel = () => {
      const wasActive = session.active;
      const originPath = session.originPath;
      const originPage = session.originPage;
      session.active = false;
      detachListeners();
      if (!wasActive) return;
      clearDragChrome();
      if (pathRef.current !== originPath) {
        clearDragSlots();
        ghostAbort();
        pendingPageRef.current = originPage;
        go(filesHref(originPath));
      } else if (pageRef.current !== originPage) {
        clearDragSlots();
        ghostAbort();
        loadRef.current(false, originPage);
      } else {
        ghostEnd("cancel", { onDone: clearDragSlots });
      }
    };

    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key !== "Escape" || !session.active) return;
      ev.preventDefault();
      ev.stopPropagation();
      onCancel();
    };

    const onWindowBlur = (ev: FocusEvent) => {
      if (ev.target !== window) return;
      onCancel();
    };

    window.addEventListener("pointermove", onMove, true);
    window.addEventListener("pointerup", onUp, true);
    window.addEventListener("pointercancel", onCancel, true);
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("blur", onWindowBlur);
    document.documentElement.addEventListener("pointerleave", onLeaveViewport);
  };

  const dragProps = (i: FsItem) => ({
    "data-sel-path": i.path,
    "data-drag-slot": dragPaths?.includes(i.path) ? "true" : undefined,
    draggable: false as const,
    onDragStart: (e: DragEvent) => e.preventDefault(),
    onPointerDown: (e: RPointerEvent<HTMLElement>) => onItemPointerDown(e, i),
    ...(i.is_dir && !isRoot
      ? {
          "data-drop-folder-path": i.path,
          "data-drop-folder-name": i.name,
          "data-drop-folder-readonly": i.read_only ? "1" : undefined,
          "data-drop-hover": dropFolder === i.path ? "true" : undefined,
          "data-drop-entering": hoverEnterFolder === i.path ? "true" : undefined,
        }
      : {}),
  });
  const dragCls = (i: FsItem) =>
    cx(
      dragPaths?.includes(i.path) && "drag-slot",
      dropFolder === i.path && "drop-folder",
    );

  // ---- rubber-band selection (desktop-style marquee) ------------------------------
  const updateBand = () => {
    const b = bandRef.current;
    if (!b) return;
    const sy = b.sc.scrollTop;
    const y0 = b.y0 - sy;
    const l = Math.min(b.x0, b.lx), r = Math.max(b.x0, b.lx), t = Math.min(y0, b.ly), bt = Math.max(y0, b.ly);
    setBand({ l, t, w: r - l, h: bt - t });
    const hit = new Set<string>();
    areaRef.current?.querySelectorAll<HTMLElement>("[data-sel-path]").forEach((el) => {
      const rc = el.getBoundingClientRect();
      if (rc.right >= l && rc.left <= r && rc.bottom >= t && rc.top <= bt) hit.add(el.dataset.selPath!);
    });
    let out: Set<string>;
    if (b.mode === "new") out = hit;
    else if (b.mode === "add") out = new Set([...b.base, ...hit]);
    else {
      out = new Set(b.base);
      hit.forEach((p) => (out.has(p) ? out.delete(p) : out.add(p)));
    }
    setSel(out);
  };
  const onAreaDown = (e: RMouseEvent) => {
    if (e.button !== 0 || window.matchMedia("(pointer: coarse)").matches) return;
    if ((e.target as HTMLElement).closest("[data-sel-path],[data-up-placeholder],button,a,input,label,[role=toolbar],[role=columnheader],[role=dialog]")) return;
    e.preventDefault();
    (document.activeElement as HTMLElement | null)?.blur?.();
    const sc = scroller(areaRef.current);
    const mode = e.shiftKey ? "add" : e.metaKey || e.ctrlKey ? "toggle" : "new";
    bandRef.current = { x0: e.clientX, y0: e.clientY + sc.scrollTop, lx: e.clientX, ly: e.clientY, base: new Set(sel), mode, moved: false, sc };
    let raf = 0;
    const loop = () => {
      const b = bandRef.current;
      if (!b) return;
      if (b.moved) {
        const rc = b.sc === document.scrollingElement ? { top: 0, bottom: window.innerHeight } : b.sc.getBoundingClientRect();
        const stickyBottom = subbarRef?.current?.getBoundingClientRect().bottom ?? rc.top;
        const effectiveTop = Math.max(rc.top, stickyBottom);
        const dy = b.ly < effectiveTop + 36 ? -14 : b.ly > rc.bottom - 36 ? 14 : 0;
        if (dy) (b.sc.scrollTop += dy, updateBand());
      }
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    const move = (ev: MouseEvent) => {
      const b = bandRef.current;
      if (!b) return;
      b.lx = ev.clientX;
      b.ly = ev.clientY;
      if (!b.moved && Math.hypot(ev.clientX - b.x0, ev.clientY - (b.y0 - b.sc.scrollTop)) < 4) return;
      b.moved = true;
      updateBand();
    };
    const up = () => {
      const b = bandRef.current;
      bandRef.current = null;
      cancelAnimationFrame(raf);
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
      setBand(null);
      if (b && !b.moved && b.mode === "new") setSel(new Set());
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  };

  // ---- render ---------------------------------------------------------------
  const sortLabel = { name: "名称", size: "大小", modified: "修改时间" }[sort.by];
  /** Shared action list for the ⋯ menu and the right-click menu. */
  const itemActions = (i: FsItem, close: () => void) => {
    const many = selected.length > 1 && sel.has(i.path) ? selected : [i];
    const fav = favorites.has(i.path);
    const run = (f: () => void) => () => (close(), f());
    return (
      <div>
        {many.length > 1 && <p className="px-2.5 pt-1 pb-1.5 text-[11px] font-medium text-faint">已选 {many.length} 项</p>}
        {many.length === 1 && <MenuItem icon={<Eye />} kbd="↵" onClick={run(() => open(i))}>打开</MenuItem>}
        {many.length === 1 && !i.mount_kind && <MenuItem icon={<ExternalLink />} onClick={run(() => openInNewTab(i))}>在新标签页打开</MenuItem>}
        <MenuItem icon={many.length > 1 || i.is_dir ? <FileArchive /> : <Download />} onClick={run(() => download(many))}>{many.length > 1 || i.is_dir ? "打包下载" : "下载"}</MenuItem>
        {canShareHere && <MenuItem icon={<Share2 />} onClick={run(() => setSharing(many))}>分享{many.length > 1 ? ` ${many.length} 项` : ""}…</MenuItem>}
        {me && many.some((x) => !x.is_dir && kindOf(x.name) === "image") && (
          <MenuItem
            icon={<Film />}
            onClick={run(() => {
              const imgs = many.filter((x) => !x.is_dir && kindOf(x.name) === "image").map((x) => x.path);
              filmLaunch.send({ mode: "manual", photoPaths: imgs, sourceDir: path });
              go("#/films");
            })}
          >
            一键成片（已选 {many.filter((x) => !x.is_dir && kindOf(x.name) === "image").length} 张照片）
          </MenuItem>
        )}
        {me && many.length === 1 && i.is_dir && (
          <MenuItem
            icon={<Film />}
            onClick={run(() => {
              filmLaunch.send({ mode: "month", sourceDir: i.path });
              go("#/films");
            })}
          >
            用此文件夹一键成片…
          </MenuItem>
        )}
        {me && many.length === 1 && i.is_dir && <MenuItem icon={<Images />} onClick={run(() => setPublishGalleryPath(i.path))}>发布为公开展厅…</MenuItem>}
        <MenuSep />
        {!isRoot && many.length === 1 && <MenuItem icon={<Pencil />} kbd="F2" onClick={run(() => rename(i))}>重命名</MenuItem>}
        {!isRoot && <MenuItem icon={<FolderInput />} onClick={run(() => (setSel(new Set(many.map((x) => x.path))), setPicker("move")))}>移动到…</MenuItem>}
        {!isRoot && <MenuItem icon={<Copy />} onClick={run(() => (setSel(new Set(many.map((x) => x.path))), setPicker("copy")))}>复制到…</MenuItem>}
        {many.length === 1 && <MenuItem icon={<Link2 />} onClick={run(() => copy(appLink(i), "链接"))}>复制链接</MenuItem>}
        {many.length === 1 && <MenuItem icon={<ClipboardCopy />} onClick={run(() => copy(i.path, "路径"))}>复制路径</MenuItem>}
        <MenuSep />
        {many.length === 1 && <MenuItem icon={fav ? <StarOff /> : <Star />} onClick={run(() => (favorites.toggle(i), toast.ok(fav ? "已取消收藏" : "已收藏，可在侧栏找到")))}>{fav ? "取消收藏" : "收藏"}</MenuItem>}
        {me && !isRoot && <MenuItem icon={<TagIcon />} onClick={run(() => setTagging(many))}>标签…</MenuItem>}
        {many.length === 1 && <MenuItem icon={<Info />} onClick={run(() => setDetails(i))}>属性</MenuItem>}
        {isAdmin && many.length === 1 && <MenuItem icon={<Shield />} onClick={run(() => go(`#/admin/acl?path=${encodeURIComponent(i.path)}`))}>权限设置</MenuItem>}
        {!isRoot && (
          <>
            <MenuSep />
            <MenuItem icon={<Trash2 />} danger kbd="Del" onClick={run(() => remove(many))}>删除{many.length > 1 ? ` ${many.length} 项` : ""}</MenuItem>
          </>
        )}
      </div>
    );
  };
  const ItemMenu = ({ i }: { i: FsItem }) => (
    <Menu
      trigger={(t) => (
        <IconButton label="更多操作" onClick={(e) => (e.stopPropagation(), t())}>
          <MoreHorizontal className="size-4" />
        </IconButton>
      )}
    >
      {(close) => itemActions(i, close)}
    </Menu>
  );
  const onItemContext = (e: RMouseEvent, i: FsItem) => {
    e.preventDefault();
    e.stopPropagation();
    hover.hide();
    if (!sel.has(i.path)) setSel(new Set([i.path]));
    setCtxMenu({ x: e.clientX, y: e.clientY, item: i });
  };
  const onBlankContext = (e: RMouseEvent) => {
    if ((e.target as HTMLElement).closest("input,textarea,a[href]:not([data-row-link])")) return;
    e.preventDefault();
    setCtxMenu({ x: e.clientX, y: e.clientY, item: null });
  };

  const toolbarTier = chooseFolderToolbarTier({ barWidth: subbarWidth, hasTabs, isRoot });
  const hasActiveFilter = q.trim().length > 0 || tagFilter.length > 0;
  const countText =
    items && !err
      ? hasActiveFilter
        ? `${list.length}/${total} 项`
        : `${total} 项`
      : null;
  const openCompactFilter = () => {
    setFilterBar(true);
    window.setTimeout(() => filterInputRef.current?.focus(), 0);
  };
  const toggleSort = (b: Sort["by"]) => setSort({ by: b, desc: sort.by === b ? !sort.desc : b !== "name" });

  const uploadBtn = !isRoot && (
    toolbarTier === "narrow" ? (
      <Button
        size="sm"
        variant="primary"
        aria-label="上传"
        title="上传"
        className="!w-8 !px-0"
        onClick={(e) => {
          const r = e.currentTarget.getBoundingClientRect();
          setUploadOrigin(r.left + r.width / 2, r.top + r.height / 2);
          fileInput.current?.click();
        }}
      >
        <Upload className="size-4" />
      </Button>
    ) : (
      <Button
        size="sm"
        variant="primary"
        onClick={(e) => {
          const r = e.currentTarget.getBoundingClientRect();
          setUploadOrigin(r.left + r.width / 2, r.top + r.height / 2);
          fileInput.current?.click();
        }}
      >
        <Upload className="size-4" /> <span>上传</span>
      </Button>
    )
  );

  const sortMenu = (
    <Menu
      label="排序"
      trigger={(t, { open, menuId }) => (
        <IconButton
          size="sm"
          label={`排序：${sortLabel}`}
          aria-haspopup="menu"
          aria-expanded={open}
          aria-controls={open ? menuId : undefined}
          onClick={t}
        >
          <ArrowDownAZ className="size-4" />
        </IconButton>
      )}
    >
      {(close) =>
        (["name", "size", "modified"] as const).map((b) => (
          <MenuItem key={b} icon={sort.by === b ? <Check /> : <span className="inline-block size-4" />} onClick={() => (close(), toggleSort(b))}>
            {{ name: "名称", size: "大小", modified: "修改时间" }[b]} {sort.by === b && (sort.desc ? "↓" : "↑")}
          </MenuItem>
        ))
      }
    </Menu>
  );

  const viewControl = (
    <SegmentedDrag<View>
      label="视图"
      size="sm"
      iconOnly
      value={view}
      onChange={setView}
      options={[
        { value: "list", icon: <List className="size-4" />, title: "列表" },
        { value: "grid", icon: <Grid2x2 className="size-4" />, title: "网格" },
        { value: "gallery", icon: <Images className="size-4" />, title: "相册" },
      ]}
    />
  );

  const moreToolsMenu = (includeInlineReduced: boolean) => (
    <Menu
      label="更多工具"
      trigger={(t, { open, menuId }) => (
        <IconButton
          size="sm"
          label="更多工具"
          aria-haspopup="menu"
          aria-expanded={open}
          aria-controls={open ? menuId : undefined}
          data-tools-more=""
          className={cx((tagFilter.length > 0 || (includeInlineReduced && q.trim().length > 0)) && "text-accent")}
          onClick={t}
        >
          <MoreHorizontal className="size-4" />
        </IconButton>
      )}
    >
      {(close) => (
        <div data-tools-more-menu="">
          {includeInlineReduced && (
            <MenuItem icon={<Filter />} active={filterBar || q.trim().length > 0} onClick={() => (close(), openCompactFilter())}>
              {q.trim() ? `筛选本页（${q.trim()}）` : "筛选本页"}
            </MenuItem>
          )}
          {!isRoot && (
            <>
              <MenuItem icon={<FolderPlus />} onClick={() => (close(), mkdir())}>
                新建文件夹
              </MenuItem>
              <MenuItem icon={<FolderUp />} onClick={() => (close(), dirInput.current?.click())}>
                上传文件夹
              </MenuItem>
              {me && (
                <MenuItem icon={<Images />} onClick={() => (close(), setPublishGalleryPath(path))}>
                  发布此文件夹为公开展厅
                </MenuItem>
              )}
            </>
          )}
          {me && (
            <MenuItem icon={<TagIcon />} active={tagBar || tagFilter.length > 0} onClick={() => (close(), setTagBar((v) => !v))}>
              {tagFilter.length ? `按标签筛选（已选 ${tagFilter.length}）` : "按标签筛选"}
            </MenuItem>
          )}
          {includeInlineReduced && (
            <>
              <MenuSep />
              {(["name", "size", "modified"] as const).map((b) => (
                <MenuItem key={b} icon={sort.by === b ? <Check /> : <ArrowDownAZ />} active={sort.by === b} onClick={() => (close(), toggleSort(b))}>
                  排序：{{ name: "名称", size: "大小", modified: "修改时间" }[b]} {sort.by === b && (sort.desc ? "↓" : "↑")}
                </MenuItem>
              ))}
              <MenuSep />
              {([
                ["list", "列表视图", <List key="l" />],
                ["grid", "网格视图", <Grid2x2 key="g" />],
                ["gallery", "相册视图", <Images key="a" />],
              ] as const).map(([v, label, icon]) => (
                <MenuItem key={v} icon={icon} active={view === v} onClick={() => (close(), setView(v))}>
                  {label}
                </MenuItem>
              ))}
            </>
          )}
          <MenuSep />
          <MenuItem icon={<RefreshCw />} onClick={() => (close(), load(true))}>
            刷新
          </MenuItem>
        </div>
      )}
    </Menu>
  );

  const folderTools =
    toolbarTier === "full" ? (
      <>
        <Input ctl="sm" className="!w-40 shrink-0" placeholder="筛选本页…" aria-label="筛选文件" value={q} onChange={(e) => setQ(e.target.value)} />
        {uploadBtn}
        {!isRoot && (
          <>
            <IconButton size="sm" label="上传文件夹" onClick={() => dirInput.current?.click()}>
              <FolderUp className="size-4" />
            </IconButton>
            <IconButton size="sm" label="新建文件夹" onClick={mkdir}>
              <FolderPlus className="size-4" />
            </IconButton>
            {me && (
              <IconButton size="sm" label="发布此文件夹为公开展厅" onClick={() => setPublishGalleryPath(path)} data-publish-current-gallery>
                <Images className="size-4" />
              </IconButton>
            )}
          </>
        )}
        {sortMenu}
        {me && (
          <IconButton size="sm" label={tagFilter.length ? `按标签筛选（已选 ${tagFilter.length}）` : "按标签筛选"} aria-pressed={tagBar} onClick={() => setTagBar(!tagBar)} className={cx(tagFilter.length > 0 && "text-accent")}>
            <TagIcon className="size-4" />
          </IconButton>
        )}
        {viewControl}
        <IconButton size="sm" label="刷新" onClick={() => load(true)}>
          <RefreshCw className="size-4" />
        </IconButton>
      </>
    ) : toolbarTier === "compact" || !hasTabs ? (
      <>
        <IconButton
          size="sm"
          label="筛选文件"
          aria-pressed={filterBar || q.trim().length > 0}
          className={cx((filterBar || q.trim().length > 0) && "text-accent")}
          onClick={() => (filterBar ? setFilterBar(false) : openCompactFilter())}
        >
          <Filter className="size-4" />
        </IconButton>
        {uploadBtn}
        {sortMenu}
        {viewControl}
        {moreToolsMenu(false)}
      </>
    ) : (
      <>
        {uploadBtn}
        {moreToolsMenu(true)}
      </>
    );

  const showCompactFilterRow = toolbarTier !== "full" && (filterBar || q.trim().length > 0);
  const showSubDrawer = showCompactFilterRow || (tagBar && !!me);

  const subDrawerContent = showSubDrawer && (
    <div
      data-scrolled={scrolled ? "true" : undefined}
      className="dh-glass-bar space-y-2 px-4 py-2 sm:px-8"
      data-subbar-drawer=""
    >
      {showCompactFilterRow && (
        <div className="anim-in flex items-center gap-2" data-compact-filter="">
          <Input
            ref={filterInputRef}
            ctl="sm"
            className="flex-1"
            placeholder="筛选本页…"
            aria-label="筛选文件"
            value={q}
            onChange={(e) => setQ(e.target.value)}
          />
          {q && (
            <IconButton size="sm" label="清空筛选" onClick={() => setQ("")}>
              <X className="size-4" />
            </IconButton>
          )}
          {!q && (
            <IconButton size="sm" label="收起筛选" onClick={() => setFilterBar(false)}>
              <X className="size-4" />
            </IconButton>
          )}
        </div>
      )}
      {tagBar && me && (
        <div className="anim-in space-y-2" data-tag-filter>
          {myTags.length === 0 ? <p className="text-[13px] text-faint">还没有标签：右键文件 →「标签…」创建第一个标签</p> : (
            <>
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-xs font-medium text-muted">按标签筛选</span>
                <span className="ml-auto inline-flex rounded-lg border border-line p-0.5 text-xs" role="radiogroup" aria-label="匹配方式">
                  {(["any", "all"] as const).map((m) => <button key={m} type="button" role="radio" aria-checked={tagMode === m} onClick={() => setTagMode(m)} className={cx("rounded-md px-2 py-0.5", tagMode === m ? "bg-hover text-fg" : "text-muted")}>{m === "any" ? "任一" : "全部"}</button>)}
                </span>
              </div>
              <ChipGroup label="标签" options={myTags.map((t) => ({ value: String(t.id), label: `${t.name}${t.count ? ` ${t.count}` : ""}`, color: t.color }))} value={tagFilter} onChange={setTagFilter} maxVisible={6} />
              {tagElsewhere.length > 0 && (
                <p className="text-[12px] text-muted" data-tag-elsewhere>其他目录还有 {tagElsewhere.length} 项：{tagElsewhere.slice(0, 6).map((x) => <a key={x.path} className="mr-2 text-accent hover:underline" href={filesHref(x.path.slice(0, x.path.lastIndexOf("/")) || "/")} title={x.path}>{x.name}</a>)}{tagElsewhere.length > 6 && "…"}</p>
              )}
            </>
          )}
        </div>
      )}
    </div>
  );

  return (
    <div data-has-dock={selected.length > 0 || !!dragPaths ? "true" : undefined} className={cx("dh-file-browser relative flex flex-1 flex-col", hidden && "hidden", (selected.length > 0 || !!dragPaths) && "pb-20")} onContextMenu={onBlankContext} onDragOver={(e) => hasExternalFiles(e.dataTransfer) && (e.preventDefault(), !isRoot && setDragging(true))} onDragLeave={(e) => e.currentTarget === e.target && setDragging(false)} onDrop={onDrop}>
      {!hidden && topbarSlotEl && createPortal(
        <FileBreadcrumb
          dirPath={path}
          dropCrumb={dropCrumb}
          meta={
            countText && (
              <span data-folder-count="" className="shrink-0 whitespace-nowrap text-xs text-fg-4 tabular-nums">
                {countText}
              </span>
            )
          }
          mobileMeta={
            countText && (
              <span data-folder-count="" className="shrink-0 whitespace-nowrap text-xs text-fg-4 tabular-nums">
                {countText}
              </span>
            )
          }
          onNavigateFolder={() => tabs.activate(null)}
        />,
        topbarSlotEl,
      )}
      {!hidden && actionsSlotEl && createPortal(folderTools, actionsSlotEl)}
      {!hidden && drawerSlotEl && subDrawerContent && createPortal(subDrawerContent, drawerSlotEl)}
      <input ref={fileInput} type="file" multiple hidden onChange={(e) => (e.target.files && addFiles(fromFileList(e.target.files, path)), (e.target.value = ""))} />
      <input ref={dirInput} type="file" hidden {...({ webkitdirectory: "" } as object)} onChange={(e) => (e.target.files && addFiles(fromFileList(e.target.files, path)), (e.target.value = ""))} />

      <div ref={areaRef} onMouseDown={onAreaDown} data-testid="file-area" data-drop-current-dir={dropCurrentDir ? "true" : undefined} className={cx("min-h-[55vh] flex-1 pt-2.5 pb-3", band && "sel-none", dropCurrentDir && "drop-area-active")}>
        {!hidden && <h1 className="sr-only">{isRoot ? "全部文件" : baseName(path)}</h1>}
        {!isRoot && countText && (
          <p data-mobile-folder-count="" className="mb-1.5 text-xs text-fg-4 tabular-nums sm:hidden">
            {countText}
          </p>
        )}
        {listMeta.stale && listMeta.warning && !err && (
          <div
            role="status"
            data-stale-banner=""
            className="mb-4 flex flex-wrap items-center justify-between gap-3 rounded-xl border border-warn/30 bg-warn-soft px-4 py-2.5 text-[13px] text-fg"
          >
            <span className="flex min-w-0 items-center gap-2">
              <Clock className="size-4 shrink-0 text-warn" aria-hidden="true" />
              <span className="min-w-0">
                {listMeta.warning}
                {listMeta.retryAfterSecs ? `（预计 ${listMeta.retryAfterSecs} 秒后可刷新）` : ""}
              </span>
            </span>
            <Button size="sm" onClick={() => load(true)} data-stale-retry="">
              <RefreshCw className="size-3.5" /> 重试
            </Button>
          </div>
        )}
        {items === null && (view === "grid" ? <SkFileGrid /> : <SkFileRows />)}
        {err && (
          err.status === 429 || err.code === "p115_rate_limited" ? (
            <Empty icon={<Clock className="size-10 text-warn" />} title="115 访问过于频繁，请稍后再试">
              <div className="space-y-3" data-rate-limited="">
                <p>
                  已自动暂停该网盘的后台与封面请求，避免持续触发风控
                  {err.retryAfter ? `（预计 ${err.retryAfter} 秒后可重试）` : ""}。
                </p>
                <div className="flex justify-center">
                  <Button size="sm" variant="primary" onClick={() => load(true)} data-rate-limited-retry="">
                    <RefreshCw className="size-3.5" /> 重试
                  </Button>
                </div>
              </div>
            </Empty>
          ) : (
            <Empty icon={err.status === 401 || err.status === 403 ? <Lock className="size-10" /> : undefined} title={err.status === 401 ? "需要登录或目录密码" : err.status === 403 ? "没有访问权限" : "加载失败"}>
              <p>{err.msg}</p>
              {(err.status === 401 || err.status === 403) && (
                <form className="mx-auto mt-3 flex max-w-xs gap-2" onSubmit={(e) => (e.preventDefault(), pathPassword.set(pw), load(true))}>
                  <Input type="password" placeholder="目录密码" value={pw} onChange={(e) => setPw(e.target.value)} aria-label="目录密码" />
                  <Button type="submit" variant="primary">
                    <KeyRound className="size-4" />
                  </Button>
                </form>
              )}
            </Empty>
          )
        )}
        {items && !err && list.length === 0 && phs.length === 0 && (
          <Empty icon={<Upload className="size-10" />} title={isRoot ? "还没有存储" : "这个文件夹是空的"}>
            {isRoot ? (isAdmin ? <a className="text-accent underline" href="#/admin/mounts">去添加挂载点</a> : "请联系管理员添加存储") : "拖拽文件或文件夹到这里，或按 Ctrl+V 粘贴上传"}
          </Empty>
        )}

        {(list.length > 0 || phs.length > 0) && view === "list" && (
          <div role="grid" aria-label="文件列表" aria-multiselectable className="overflow-hidden rounded-2xl bg-panel-2/70">
            <div role="row" className="hidden grid-cols-[2.75rem_1fr_7rem_10rem_2.5rem] items-center gap-2 px-3 py-2.5 text-xs font-medium text-muted sm:grid">
              <span role="columnheader">
                <Checkbox label="全选" checked={sel.size > 0 && sel.size === list.length} indeterminate={sel.size > 0 && sel.size < list.length} onChange={(v) => setSel(v ? new Set(list.map((i) => i.path)) : new Set())} />
              </span>
              <span role="columnheader"><button className="text-left hover:text-fg" onClick={() => setSort({ by: "name", desc: sort.by === "name" && !sort.desc })}>名称</button></span>
              <span role="columnheader" className="text-right"><button className="hover:text-fg" onClick={() => setSort({ by: "size", desc: !(sort.by === "size" && sort.desc) })}>大小</button></span>
              <span role="columnheader"><button className="text-left hover:text-fg" onClick={() => setSort({ by: "modified", desc: !(sort.by === "modified" && sort.desc) })}>修改时间</button></span>
              <span />
            </div>
            {phs.map((p) => <PhRow key={"ph:" + p.key} p={p} />)}
            {list.map((i, idx) => {
              const rowKind = i.is_dir ? "folder" : kindOf(i.name);
              const isP115Mount = listMeta.mountKind === "p115" || listMeta.mountKind === "115";
              const cachedCover =
                rowKind === "video"
                  ? (cachedVideoCover(coverCacheKey(i.path, i.size, i.modified_unix, 480)) ?? null)
                  : null;
              const hoverBinding = dragPaths || !pf.hoverPreview
                ? {}
                : rowKind === "image"
                  ? hover.bind(fileUrl(i.path), { kind: "image", blur: isBlurred(tagMap[i.path]) })
                  : rowKind === "video"
                    ? isP115Mount
                      ? cachedCover
                        ? hover.bind(cachedCover, { kind: "image", blur: isBlurred(tagMap[i.path]) })
                        : {}
                      : hover.bind(fileUrl(i.path), {
                          kind: "video",
                          poster: cachedCover,
                          delayMs: 350,
                          blur: isBlurred(tagMap[i.path]),
                        })
                    : {};
              return (
              <div
                role="row"
                {...dragProps(i)}
                aria-selected={sel.has(i.path)}
                key={i.path}
                data-path={i.path}
                onClick={(e) => click(e, i, idx)}
                onDoubleClick={(e) => onItemDoubleClick(e, i)}
                onContextMenu={(e) => onItemContext(e, i)}
                {...hoverBinding}
                className={cx("group relative grid grid-cols-[2.75rem_1fr_2.5rem] items-center gap-2 border-b border-line/70 px-3 py-2.5 last:border-b-0 sm:grid-cols-[2.75rem_1fr_7rem_10rem_2.5rem]", sel.size > 0 ? "cursor-pointer" : "cursor-default", sel.has(i.path) ? "bg-accent-soft" : "hover:bg-hover", dragCls(i))}
              >
                <span role="gridcell" onClick={(e) => e.stopPropagation()}>
                  <Checkbox label={`选择 ${i.name}`} checked={sel.has(i.path)} onChange={() => toggle(i)} stopClick className={cx(!sel.has(i.path) && (sel.size > 0 ? "opacity-75 group-hover:opacity-100" : "sm:opacity-0 sm:group-hover:opacity-100 sm:focus-within:opacity-100"))} />
                </span>
                <span role="gridcell" className="flex min-w-0 items-center gap-2.5">
                  <span data-drag-icon className="inline-flex shrink-0 items-center justify-center">
                    {i.mount_kind ? (
                      <MountBadge name={i.name} kind={i.mount_kind} brand={i.mount_brand} coverUrl={i.cover_url} size="md" />
                    ) : i.is_dir ? (
                      <FolderIcon size={22} open={opening === i.path || hoverEnterFolder === i.path} />
                    ) : hasCover(i) ? (
                      <MediaCover
                        path={i.path}
                        name={i.name}
                        size={i.size}
                        modifiedUnix={i.modified_unix}
                        mountKind={listMeta.mountKind ?? undefined}
                        tags={tagMap[i.path]}
                        className="size-8 shrink-0 rounded-md"
                        iconClass="size-6"
                      />
                    ) : (
                      <FileIcon name={i.name} isDir={i.is_dir} mountKind={i.mount_kind} className="size-6" />
                    )}
                  </span>
                  <span className="min-w-0">
                    <a data-row-link draggable={false} href={i.is_dir ? filesHref(i.path) : undefined} onClick={(e) => { if (!i.is_dir) return; if (sel.size > 0 || e.metaKey || e.ctrlKey || e.shiftKey) e.preventDefault(); }} className="block truncate text-sm">
                      {i.name}
                    </a>
                    <span className="block text-xs text-faint sm:hidden">{i.is_dir ? (i.mount_kind ? i.mount_kind.toUpperCase() : "文件夹") : `${fmtSize(i.size)} · ${fmtTime(i.modified_unix)}`}</span>
                  </span>
                  {tagPills(i)}
                  {!i.is_dir && kindOf(i.name) === "audio" && <WaveRowExtra item={i} queue={audios} />}
                  {i.read_only && <span className="rounded bg-hover px-1 text-[10px] text-muted">只读</span>}
                </span>
                <span role="gridcell" className="hidden text-right text-xs text-muted tabular-nums sm:block">{i.is_dir ? "—" : fmtSize(i.size)}</span>
                <span role="gridcell" className="hidden text-xs text-muted tabular-nums sm:block">{fmtTime(i.modified_unix)}</span>
                <span role="gridcell" className="flex justify-end opacity-100 sm:opacity-0 sm:group-hover:opacity-100 sm:group-aria-selected:opacity-100">
                  <ItemMenu i={i} />
                </span>
                {hoverEnterFolder === i.path && (
                  <span
                    key={`${i.path}-${hoverEnterSeq}`}
                    aria-hidden
                    className="drop-dwell-bar"
                    style={{ "--dwell-ms": `${HOVER_ENTER_MS}ms` } as CSSProperties}
                  />
                )}
              </div>
              );
            })}
          </div>
        )}

        {(list.length > 0 || phs.length > 0) && view === "grid" && (
          <ul aria-label="文件网格" className="grid grid-cols-[repeat(auto-fill,minmax(11.5rem,1fr))] gap-4">
            {phs.map((p) => <PhCard key={"ph:" + p.key} p={p} />)}
            {list.map((i, idx) => {
              const cover = isMedia(i);
              const pdfCover = isPdf(i);
              return (
                <li key={i.path} {...dragProps(i)} aria-selected={sel.has(i.path)} onClick={(e) => click(e, i, idx)} onDoubleClick={(e) => onItemDoubleClick(e, i)} onContextMenu={(e) => onItemContext(e, i)} className={cx("dh-file-tile group relative flex flex-col overflow-hidden rounded-[20px] bg-panel", sel.size > 0 ? "cursor-pointer" : "cursor-default", cover && "dh-file-tile-media", sel.has(i.path) ? "ring-2 ring-accent/35" : "ring-1 ring-line/80", dragCls(i))}>
                  <div className={cx("flex items-center justify-center overflow-hidden bg-panel-2", cover ? "aspect-[4/5]" : "aspect-[4/3]")}>
                    {cover || pdfCover ? (
                      <MediaCover
                        path={i.path}
                        name={i.name}
                        size={i.size}
                        modifiedUnix={i.modified_unix}
                        mountKind={listMeta.mountKind ?? undefined}
                        tags={tagMap[i.path]}
                        alt={i.name}
                        className="size-full"
                        iconClass="size-14"
                      />
                    ) : i.mount_kind ? (
                      <MountCardCover name={i.name} kind={i.mount_kind} brand={i.mount_brand} coverUrl={i.cover_url} coverFit={i.cover_fit} />
                    ) : i.is_dir ? (
                      <FolderIcon size={64} open={opening === i.path || hoverEnterFolder === i.path} className="mt-3" />
                    ) : (
                      <FileIcon name={i.name} isDir={i.is_dir} mountKind={i.mount_kind} className="size-14" />
                    )}
                  </div>
                  {cover ? (
                    <div className="pointer-events-none absolute inset-x-0 bottom-0 bg-gradient-to-t from-black/75 via-black/30 to-transparent px-2.5 pb-2.5 pt-12">
                      <span className="block truncate text-sm font-medium tracking-tight text-white">{i.name}</span>
                      <span className="block text-xs text-white/75 tabular-nums">{fmtSize(i.size)}</span>
                      {tagPills(i, true)}
                    </div>
                  ) : (
                    <div className="flex items-center gap-1 px-2.5 py-2">
                      <span className="min-w-0 flex-1">
                        <span className="block truncate text-sm font-medium tracking-tight">{i.name}</span>
                        <span className="block text-xs text-faint tabular-nums">
                          {i.mount_kind ? resolveMountBrand({ name: i.name, kind: i.mount_kind, brand: i.mount_brand }).label : i.is_dir ? "文件夹" : fmtSize(i.size)}
                        </span>
                        {tagPills(i, true)}
                      </span>
                      <ItemMenu i={i} />
                    </div>
                  )}
                  {cover && (
                    <span className="absolute top-1 right-1 opacity-0 group-hover:opacity-100 group-focus-within:opacity-100">
                      <ItemMenu i={i} />
                    </span>
                  )}
                  <Checkbox label={"选择 " + i.name} checked={sel.has(i.path)} onChange={() => toggle(i)} stopClick className={cx("absolute top-1 left-1 bg-panel !min-h-10 !min-w-10 shadow-card", !sel.has(i.path) && (sel.size > 0 ? "opacity-80 group-hover:opacity-100" : "opacity-0 group-hover:opacity-100"))} />
                  {hoverEnterFolder === i.path && (
                    <span
                      key={`${i.path}-${hoverEnterSeq}`}
                      aria-hidden
                      className="drop-dwell-bar"
                      style={{ "--dwell-ms": `${HOVER_ENTER_MS}ms` } as CSSProperties}
                    />
                  )}
                </li>
              );
            })}
          </ul>
        )}

        {view === "gallery" && (galleryAll !== null || list.length > 0) && (
          <>
            <div className="mb-3 flex flex-wrap items-center gap-3 text-xs text-muted">
              <span data-gallery-count>{galleryImages.length} 张图片{galleryVideos.length ? " · " + galleryVideos.length + " 个视频" : ""}（整个文件夹）</span>
              <span className="hidden sm:inline text-faint">点击格子在原位展开，Esc 收起</span>
              <div className="ml-auto flex items-center gap-2">
                <span className="text-faint">列数</span>
                <SegmentedDrag<string> label="相册列数" size="sm" value={String(colsUsed)} onChange={(v) => setCols(Number(v))} options={[{ value: "3", label: "3" }, { value: "4", label: "4" }, { value: "5", label: "5" }]} />
              </div>
            </div>
            {galleryItems.length === 0 ? (
              <Empty icon={<Images className="size-10" />} title={galleryAll === null ? "正在加载相册…" : "此文件夹没有图片或视频"} />
            ) : (
              <BentoGallery
                items={galleryItems}
                tagMap={tagMap}
                cols={colsUsed}
                mountKind={listMeta.mountKind ?? undefined}
                onOpen={(i) => tabs.open(i)}
                onContext={onItemContext}
                itemProps={(i) => dragProps(i)}
                itemClassName={(i) => cx(sel.has(i.path) && "dh-bento-selected", dragCls(i))}
                onSelectClick={(e, i, idx) => {
                  const res = computeGalleryTileClickSelection({
                    sel,
                    anchor: anchor.current,
                    listPaths: galleryItems.map((x) => x.path),
                    clickedPath: i.path,
                    clickedIdx: idx,
                    shiftKey: e.shiftKey,
                    metaOrCtrlKey: e.metaKey || e.ctrlKey,
                  });
                  if (res.action === "select") {
                    setSel(res.sel);
                    anchor.current = res.anchor;
                    return true;
                  }
                  return false;
                }}
              />
            )}
          </>
        )}

        {items && !err && view !== "gallery" && (
          <Pager
            page={page}
            pages={Math.max(1, Math.ceil(total / PAGE))}
            total={total - (items ? items.length - all.length : 0)}
            size={PAGE}
            sizes={PAGE_SIZES}
            unit="项"
            setSize={(n) => (localStorage.setItem("dh_pagesize_files", String(n)), setPAGE(n))}
            setPage={(n) => (setSel(new Set()), load(false, n))}
            dragHoverKey={hoverPageKey}
            dragHoverSeq={hoverPageSeq}
            dragHoverDurationMs={HOVER_PAGE_MS}
          />
        )}
        {readme && <Readme item={readme} />}
      </div>

      {dragging && (
        <div className="pointer-events-none absolute inset-0 z-20 flex items-center justify-center rounded-xl border-2 border-dashed border-accent bg-accent-soft/70">
          <p className="text-sm font-medium text-accent">松开即可上传到 {path}</p>
        </div>
      )}
      {band && band.w + band.h > 0 && <div className="band" data-testid="band" style={{ left: band.l, top: band.t, width: band.w, height: band.h }} />}
      <TrashZone active={!!dragPaths} spot={trashSpot} count={dragPaths?.length ?? 0} hot={trashHot} gulp={trashGulp} />
      <ShareFolderDragTarget active={!!dragPaths && !!shareSpot} spot={shareSpot} items={shareFolderItems} dragPaths={dragPaths ?? []} hot={shareHot} gulp={shareGulp} />
      {dragPaths && dragBanner && createPortal(
        <div
          role="status"
          aria-live="polite"
          data-testid="drag-banner"
          data-tone={dragBanner.tone}
          className="dh-glass-capsule pointer-events-none fixed bottom-4 left-[var(--dh-overlay-center-x,50%)] z-50 flex max-w-[var(--dh-overlay-max-w,calc(100vw-2rem))] -translate-x-1/2 items-center gap-2.5 rounded-full px-4 py-2 text-[13px]"
        >
          <span
            className={cx(
              "truncate font-medium",
              dragBanner.tone === "accent"
                ? "text-accent"
                : dragBanner.tone === "danger"
                  ? "text-danger"
                  : dragBanner.tone === "muted"
                    ? "text-fg-4"
                    : "text-fg-2",
            )}
          >
            {dragBanner.text}
          </span>
          <span className="shrink-0 text-xs text-fg-4">Esc 取消</span>
        </div>,
        document.body,
      )}
      <DirPicker open={!!picker} title={picker === "move" ? `移动 ${selected.length} 项到…` : `复制 ${selected.length} 项到…`} start={path} onClose={() => setPicker(null)} onPick={(d) => transfer(picker!, d)} />
      {!hidden && !dragPaths && selected.length > 0 && (
        <Dock label="批量操作">
          <span className="mr-1 flex h-10 shrink-0 items-center gap-1 rounded-xl bg-accent-soft pr-1 pl-3 text-[13px] font-medium text-accent tabular-nums">
            <span className="max-sm:hidden">已选&nbsp;</span>{selected.length} 项{selected.some((x) => !x.is_dir) && <span className="hidden font-normal sm:inline"> · {fmtSize(selected.reduce((a, b) => a + (b.is_dir ? 0 : b.size), 0))}</span>}
            <button aria-label="取消选择" onClick={() => setSel(new Set())} className="ml-1 rounded-lg p-1.5 hover:bg-accent/15"><X className="size-3.5" /></button>
          </span>
          {selected.length === 1 && <DockBtn icon={<Eye />} label="打开" onClick={() => open(selected[0])} />}
          <DockBtn icon={selected.length === 1 && !selected[0].is_dir ? <Download /> : <FileArchive />} label={selected.length === 1 && !selected[0].is_dir ? "下载" : "打包下载"} onClick={() => download(selected)} />
          {canShareHere && <DockBtn icon={<Share2 />} label="分享" onClick={() => setSharing(selected)} />}
          {me && selected.some((x) => !x.is_dir && kindOf(x.name) === "image") && (
            <DockBtn
              icon={<Film />}
              label="一键成片"
              onClick={() => {
                const imgs = selected
                  .filter((x) => !x.is_dir && kindOf(x.name) === "image")
                  .map((x) => x.path);
                filmLaunch.send({ mode: "manual", photoPaths: imgs, sourceDir: path });
                setSel(new Set());
                go("#/films");
              }}
            />
          )}
          {me && selected.length === 1 && selected[0].is_dir && (
            <DockBtn
              className="max-sm:hidden"
              icon={<Film />}
              label="一键成片"
              onClick={() => {
                filmLaunch.send({ mode: "month", sourceDir: selected[0].path });
                setSel(new Set());
                go("#/films");
              }}
            />
          )}
          {me && selected.length === 1 && selected[0].is_dir && <DockBtn className="max-sm:hidden" icon={<Images />} label="发布展厅" onClick={() => setPublishGalleryPath(selected[0].path)} />}
          {!isRoot && selected.length === 1 && <DockBtn icon={<Pencil />} label="重命名" onClick={() => rename(selected[0])} />}
          {!isRoot && <DockBtn icon={<FolderInput />} label="移动到…" onClick={() => setPicker("move")} />}
          {!isRoot && <DockBtn className="max-sm:hidden" icon={<Copy />} label="复制到…" onClick={() => setPicker("copy")} />}
          {selected.length === 1 && <DockBtn className="max-sm:hidden" icon={<Info />} label="属性" onClick={() => setDetails(selected[0])} />}
          <DockBtn className="max-sm:hidden" icon={<CheckSquare />} label="全选" onClick={() => setSel(new Set(list.map((i) => i.path)))} />
          {!isRoot && (
            <span className="ml-1 flex h-10 items-center border-l border-line-1 pl-1.5">
              <ConfirmButton icon={<Trash2 />} label="删除" confirmLabel={`删除 ${selected.length} 项`} onConfirm={() => scheduleDelete(selected)} />
            </span>
          )}
        </Dock>
      )}
      <ContextMenu at={ctxMenu} onClose={closeCtx} label="文件操作">
        {(close) =>
          ctxMenu?.item ? (
            itemActions(ctxMenu.item, close)
          ) : (
            <div>
              {!isRoot && <MenuItem icon={<FolderPlus />} onClick={() => (close(), mkdir())}>新建文件夹</MenuItem>}
              {!isRoot && <MenuItem icon={<Upload />} onClick={() => (close(), fileInput.current?.click())}>上传文件</MenuItem>}
              {!isRoot && <MenuItem icon={<FolderUp />} onClick={() => (close(), dirInput.current?.click())}>上传文件夹</MenuItem>}
              {!isRoot && <MenuSep />}
              <MenuItem icon={<CheckSquare />} kbd="Ctrl A" onClick={() => (close(), setSel(new Set(list.map((i) => i.path))))}>全选</MenuItem>
              <MenuItem icon={<RefreshCw />} onClick={() => (close(), load(true))}>刷新</MenuItem>
              <MenuItem icon={<Link2 />} onClick={() => (close(), copy(appLink({ path, is_dir: true }), "链接"))}>复制此文件夹链接</MenuItem>
            </div>
          )
        }
      </ContextMenu>
      <ShareDialog items={sharing} onClose={() => setSharing([])} />
      <GalleryFormModal
        open={publishGalleryPath !== null}
        initialRootPath={publishGalleryPath ?? undefined}
        onClose={() => setPublishGalleryPath(null)}
        onSaved={() => {}}
      />
      <WavePlayerBar />
      <DetailsDialog item={details} onClose={() => setDetails(null)} />
      {tagging && <TagDialog items={tagging} current={tagMap} onClose={() => setTagging(null)} onChanged={(m) => setTagMap((t) => ({ ...t, ...m }))} />}
      {!dragPaths && hover.node && createPortal(hover.node, document.body)}
    </div>
  );
}

