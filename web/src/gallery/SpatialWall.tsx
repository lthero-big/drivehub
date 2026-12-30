import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  Download,
  EyeOff,
  Filter,
  Frame,
  Layers,
  Loader2,
  MapPin,
  Maximize2,
  Palette,
  Pencil,
  Plus,
  Search,
  Sparkles,
  Star,
  X,
  ZoomIn,
} from "lucide-react";
import "./foliaWall.css";
import {
  BLOCK_H,
  BLOCK_W,
  BRAVAIS_SEAM,
  BRAVAIS_TILT_DEG,
  CARDS_PER_BLOCK,
  SPRING_DEFAULT,
  clampCamera,
  computeExpandedCamera,
  computeInPlaceSeamRecall,
  createFoliaLayout,
  cubicBezier,
  getSeamGeometry,
  getSeamSplitOffsets,
  getTiltReach,
  rotateAround,
  rotateScreenDelta,
  seamTiltInsets,
  seamTransforms,
  spiralIndex,
  stepRectSpring,
  withTilt,
  type FoliaDistrictInfo,
  type FoliaLayout,
  type Point2D,
  type SpringScalar,
} from "./foliaMath";
import {
  formatExifTokens,
  formatTakenDate,
  photoDisplayTitle,
  useReducedMotion,
  withGalleryImgAuth,
  type PublicGalleryDetail,
  type PublicPhotoItem,
} from "../lib/gallery";
import {
  formatDuration,
  galleryPlayback,
  getAudioColorCardStyle,
  getMediaKind,
  isAudioItem,
  isImageItem,
  isVideoItem,
  markAudioNoCover,
  shouldAttemptAudioCover,
  shouldPlayerOwnArrowKeys,
} from "../lib/galleryMedia";
import { GalleryMediaVisual } from "./GalleryMediaTile";
import { GalleryPublicPlayer } from "./GalleryPublicPlayer";
import { PhotoEditPanel } from "./PhotoEditPanel";
import {
  getWatermarkFrameMetrics,
  PhotoWatermarkFrame,
  useWatermarkStyle,
  WATERMARK_STYLE_LABELS,
  WATERMARK_STYLE_SHORT,
  type WatermarkFrameStyle,
} from "./PhotoWatermarkFrame";
import { MonthTimelineBar, type TimelineBucket } from "./MonthTimelineBar";
import {
  formatMatchScore,
  GalleryResultFilmstrip,
  type ActiveResultSession,
} from "./GalleryResultFilmstrip";
import { preloadGalleryImage } from "./ProgressivePhotoImg";

// ---- Constants & Helpers ----

const MOBILE_BP = "(max-width: 760px)";
const DRAG_THRESHOLD = 5;
const TILT_STORAGE_KEY = "dh_wall_tilt";
const TILT_DUR_MS = 480;
const SEAM_ANIM_MS = 320;
const SEAM_OPEN_W = BRAVAIS_SEAM.width;
const SEAM_RESULTS_W = 248;
const TILT_EASE = cubicBezier(0.45, 0, 0.2, 1);
const MAX_CARD_POOL_SIZE = 24;
const EXPANDED_BAR_H = 42;

interface AdaptiveExpandedSpec {
  layout: "split" | "stacked" | "pure";
  cardW: number;
  cardH: number;
  frameW: number;
  frameH: number;
  imgW: number;
  imgH: number;
  sideW: number;
  narrativeH: number;
  compactFrame: boolean;
  compactBar: boolean;
  aspect: number;
}

interface PooledPhotoCard {
  rel: string;
  el: HTMLElement;
  portalHost: HTMLDivElement;
  stage: HTMLDivElement;
  img: HTMLImageElement;
  cap: HTMLDivElement;
}

/**
 * Compute exact aspect-ratio adaptive expanded card dimensions inside the viewport safe zone.
 * Eliminates wasted side whitespace on 9:16 / 2:3 vertical portraits while giving landscapes
 * and squares generous museum-scale presence strictly within [safeTop, safeBottom].
 */
function computeAdaptiveExpandedSpec(params: {
  photo: PublicPhotoItem;
  aspectOverride?: number | null;
  vw: number;
  vh: number;
  safeTop: number;
  safeBottom: number;
  tiltDeg: number;
  editOpen: boolean;
  frameStyle: WatermarkFrameStyle;
}): AdaptiveExpandedSpec {
  const { photo, aspectOverride, vw, vh, safeTop, safeBottom, tiltDeg, editOpen, frameStyle } = params;
  const mediaKind = getMediaKind(photo);
  const isImage = mediaKind === "image";
  const effectiveFrameStyle: WatermarkFrameStyle = isImage ? frameStyle : "none";
  const rawAspect =
    mediaKind === "audio"
      ? 1.15
      : mediaKind === "video"
        ? photo.width && photo.height && photo.width > 0 && photo.height > 0
          ? photo.width / photo.height
          : 16 / 9
        : aspectOverride && aspectOverride > 0
          ? aspectOverride
          : photo.width && photo.height && photo.width > 0 && photo.height > 0
            ? photo.width / photo.height
            : 1.33;
  const aspect = clamp(rawAspect, 0.42, 2.6);

  const isPortrait = aspect < 0.85;
  const isLandscape = aspect > 1.2;
  const hasContent = Boolean(photo.caption?.trim()) || Boolean(isImage && photo.ai_tags && photo.ai_tags.length > 0);

  let layout: "split" | "stacked" | "pure";
  if (editOpen) {
    layout = "split";
  } else if (hasContent) {
    layout = isLandscape ? "stacked" : "split";
  } else {
    layout = "pure";
  }

  const availH = Math.max(380, vh - safeTop - safeBottom - 10);
  const availW = Math.max(360, vw - 48);

  const sideW =
    layout === "split"
      ? editOpen
        ? Math.min(332, Math.max(276, Math.round(availW * 0.3)))
        : Math.min(292, Math.max(256, Math.round(availW * 0.24)))
      : 0;
  const narrativeH = layout === "stacked" ? 86 : 0;

  if (mediaKind === "audio") {
    const audioW = Math.min(440, Math.max(320, availW - sideW - 12));
    const audioH = Math.min(420, Math.max(320, availH - EXPANDED_BAR_H - narrativeH - 12));
    const cardW = (layout === "split" ? audioW + sideW : audioW) + 2;
    const cardH = EXPANDED_BAR_H + audioH + narrativeH + 2;
    return {
      layout,
      cardW,
      cardH,
      frameW: audioW,
      frameH: audioH,
      imgW: audioW,
      imgH: audioH,
      sideW,
      narrativeH,
      compactFrame: false,
      compactBar: cardW < 510,
      aspect: audioW / audioH,
    };
  }

  // Determine compact frame styling for narrow portraits so EXIF footer never widens the 9:16 stage
  const prelimCompact = isPortrait && aspect < 0.78;
  let metrics = getWatermarkFrameMetrics(effectiveFrameStyle, prelimCompact);

  let targetMaxH: number;
  let maxPhotoColW: number;
  if (isPortrait) {
    targetMaxH = Math.min(availH - 4, Math.max(Math.round(availH * 0.89), Math.min(availH - 4, 680)), 736);
    maxPhotoColW =
      layout === "split"
        ? Math.min(availW - sideW, Math.round(availW * 0.58))
        : Math.min(Math.round(availW * 0.72), 660);
  } else if (isLandscape) {
    targetMaxH =
      layout === "stacked"
        ? Math.min(availH - 4, 738)
        : Math.min(availH - 6, Math.round(availH * 0.9), 720);
    const totalMaxW =
      layout === "split"
        ? Math.min(Math.round(availW * 0.88), 1180)
        : Math.min(Math.round(availW * 0.76), 1060);
    maxPhotoColW = Math.max(320, totalMaxW - sideW);
  } else {
    // Square (0.85 <= aspect <= 1.2)
    targetMaxH = Math.min(availH - 6, Math.round(availH * 0.88), 720);
    maxPhotoColW =
      layout === "split"
        ? Math.min(availW - sideW, Math.round(availW * 0.64))
        : Math.min(Math.round(availW * 0.72), 740);
  }

  let availImgH = Math.max(200, targetMaxH - EXPANDED_BAR_H - narrativeH - metrics.padTop - metrics.barH);
  let availImgW = Math.max(200, maxPhotoColW - metrics.padSide * 2);

  let imgW: number;
  let imgH: number;
  if (availImgW / availImgH > aspect) {
    imgH = availImgH;
    imgW = imgH * aspect;
  } else {
    imgW = availImgW;
    imgH = imgW / aspect;
  }

  // Refine compact watermark mode based on actual rendered image width
  const compactFrame = prelimCompact || imgW < 410;
  if (compactFrame !== prelimCompact) {
    metrics = getWatermarkFrameMetrics(effectiveFrameStyle, compactFrame);
    availImgH = Math.max(200, targetMaxH - EXPANDED_BAR_H - narrativeH - metrics.padTop - metrics.barH);
    availImgW = Math.max(200, maxPhotoColW - metrics.padSide * 2);
    if (availImgW / availImgH > aspect) {
      imgH = availImgH;
      imgW = imgH * aspect;
    } else {
      imgW = availImgW;
      imgH = imgW / aspect;
    }
  }

  // Ensure even a rotated -10deg expanded card stays cleanly inside [safeTop, safeBottom]
  const absTilt = Math.abs(tiltDeg);
  if (absTilt >= 0.5) {
    const rad = (absTilt * Math.PI) / 180;
    const sinA = Math.sin(rad);
    const cosA = Math.cos(rad);
    const testW = imgW + metrics.padSide * 2 + sideW;
    const testH = EXPANDED_BAR_H + imgH + metrics.padTop + metrics.barH + narrativeH;
    const rotH = testW * sinA + testH * cosA;
    const rotW = testW * cosA + testH * sinA;
    if (rotH > availH || rotW > availW) {
      const shrink = Math.min((availH - 4) / rotH, (availW - 8) / rotW);
      if (shrink > 0.45 && shrink < 1) {
        imgW *= shrink;
        imgH *= shrink;
      }
    }
  }

  const finalImgW = Math.max(180, Math.round(imgW));
  const finalImgH = Math.max(160, Math.round(imgH));
  const frameW = finalImgW + metrics.padSide * 2;
  const frameH = finalImgH + metrics.padTop + metrics.barH;
  // +2px accounts for `.fw-card` 1px border on each side so inner frame borders stay pixel-symmetric
  const cardW = (layout === "split" ? frameW + sideW : Math.max(frameW, isPortrait ? 310 : 420)) + 2;
  const cardH = EXPANDED_BAR_H + frameH + narrativeH + 2;

  return {
    layout,
    cardW,
    cardH,
    frameW,
    frameH,
    imgW: finalImgW,
    imgH: finalImgH,
    sideW,
    narrativeH,
    compactFrame,
    compactBar: cardW < 510,
    aspect,
  };
}

type WallGrouping = "continuous" | "months" | "grouped";
type WallSortOrder = "desc" | "asc";

interface MonthAlbum {
  ym: string; // "YYYY-MM" or "undated"
  label: string; // "2026 年 11 月" or "未标注日期"
  shortLabel: string; // "2026-11" or "未标注"
  year: string;
  monthNum: string;
  count: number;
  dateSpan: string;
  subtitle: string;
  coverItem: PublicPhotoItem;
  items: PublicPhotoItem[];
}

type WallEntry =
  | { kind: "photo"; id: string; photo: PublicPhotoItem }
  | { kind: "month"; id: string; album: MonthAlbum };

interface CardRecord {
  key: string;
  blockKey: string;
  slot: number;
  side: "left" | "right";
  entry: WallEntry;
  el: HTMLElement;
  portalHost: HTMLDivElement | null;
  sx: SpringScalar;
  sy: SpringScalar;
  sw: SpringScalar;
  sh: SpringScalar;
  tx: number;
  ty: number;
  tw: number;
  th: number;
  expanded: boolean;
  area: number;
}

interface SeamStateSnapshot {
  visible: boolean;
  collapsed: boolean;
  userCollapsed: boolean;
  screenX: number;
  width: number;
  side: "left" | "right";
  anchorX: number | null;
  tabVisible: boolean;
}

interface FocusBadgeState {
  key: string;
  kind: "photo" | "month";
  title: string;
  dotColor: string;
  ym?: string;
}

interface ExpandedPortalState {
  key: string;
  rel: string;
  hostEl: HTMLDivElement;
}

const clamp = (v: number, a: number, b: number) => Math.max(a, Math.min(b, v));

function escHtml(s: string | number | null | undefined): string {
  return String(s ?? "").replace(
    /[&<>"']/g,
    (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c] ?? c,
  );
}

function photoTimestamp(item: PublicPhotoItem): number {
  const ts = item.taken_at ?? item.modified_unix ?? 0;
  return typeof ts === "number" && Number.isFinite(ts) && ts > 0 ? ts : 0;
}

export function getPhotoMonthKey(item: PublicPhotoItem): string {
  const ts = photoTimestamp(item);
  if (!ts) return "undated";
  const d = new Date(ts * 1000);
  if (Number.isNaN(d.getTime())) return "undated";
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, "0");
  return `${y}-${m}`;
}

function formatMonthMeta(ym: string): { label: string; shortLabel: string; year: string; monthNum: string } {
  if (ym === "undated") {
    return { label: "未标注日期", shortLabel: "未标注", year: "", monthNum: "—" };
  }
  const m = /^(\d{4})-(\d{2})$/.exec(ym);
  if (!m) return { label: ym, shortLabel: ym, year: "", monthNum: "" };
  const monthInt = parseInt(m[2], 10);
  return {
    label: `${m[1]} 年 ${monthInt} 月`,
    shortLabel: ym,
    year: m[1],
    monthNum: m[2],
  };
}

function computeDateSpan(items: readonly PublicPhotoItem[]): string {
  const dates = items
    .map((p) => photoTimestamp(p))
    .filter((t) => t > 0)
    .sort((a, b) => a - b);
  if (!dates.length) return "";
  const first = formatTakenDate(dates[0]);
  const last = formatTakenDate(dates[dates.length - 1]);
  return first && last && first !== last ? `${first} – ${last}` : first;
}

function buildMonthAlbums(items: readonly PublicPhotoItem[]): MonthAlbum[] {
  const map = new Map<string, PublicPhotoItem[]>();
  for (const it of items) {
    const ym = getPhotoMonthKey(it);
    const arr = map.get(ym);
    if (arr) arr.push(it);
    else map.set(ym, [it]);
  }
  const keys = Array.from(map.keys()).sort((a, b) => {
    if (a === "undated") return 1;
    if (b === "undated") return -1;
    return b.localeCompare(a);
  });
  return keys.map((ym) => {
    const list = map.get(ym)!;
    const meta = formatMonthMeta(ym);
    const coverItem = list.find((p) => p.featured) ?? list[0];
    const chapters = Array.from(new Set(list.map((p) => p.chapter).filter(Boolean)));
    const subtitle =
      chapters.length > 0
        ? chapters.slice(0, 3).join(" · ")
        : list
            .slice(0, 2)
            .map((p) => photoDisplayTitle(p))
            .join(" · ");
    return {
      ym,
      ...meta,
      count: list.length,
      dateSpan: computeDateSpan(list),
      subtitle,
      coverItem,
      items: list,
    };
  });
}

function parseInitialMonthParam(): string {
  if (typeof window === "undefined") return "";
  const raw = new URLSearchParams(window.location.search).get("month")?.trim() ?? "";
  if (raw === "undated" || /^\d{4}-\d{2}$/.test(raw)) return raw;
  return "";
}

function syncMonthUrlParam(month: string) {
  if (typeof window === "undefined") return;
  try {
    const u = new URL(window.location.href);
    if (month) u.searchParams.set("month", month);
    else u.searchParams.delete("month");
    const next = u.pathname + (u.search ? u.search : "") + u.hash;
    if (next !== window.location.pathname + window.location.search + window.location.hash) {
      window.history.replaceState(null, "", next);
    }
  } catch {
    // ignore
  }
}

function resolveInitialTilt(isMobile: boolean): number {
  if (isMobile || typeof window === "undefined") return BRAVAIS_TILT_DEG.flat;
  const m = /[?&]tilt=(-?10|0)\b/.exec(window.location.search || "");
  if (m) return Number(m[1]) === -10 ? BRAVAIS_TILT_DEG.tilted : BRAVAIS_TILT_DEG.flat;
  try {
    const saved = sessionStorage.getItem(TILT_STORAGE_KEY);
    if (saved === "-10") return BRAVAIS_TILT_DEG.tilted;
    if (saved === "0") return BRAVAIS_TILT_DEG.flat;
  } catch {
    // ignore
  }
  return BRAVAIS_TILT_DEG.flat;
}

function clearWindowSelection() {
  if (typeof window === "undefined" || typeof window.getSelection !== "function") return;
  try {
    const sel = window.getSelection();
    if (sel && sel.rangeCount > 0) sel.removeAllRanges();
  } catch {
    // ignore
  }
}

function isEditableTarget(el: EventTarget | null): boolean {
  const node = el && (el as Node).nodeType === 3 ? (el as Node).parentElement : (el as HTMLElement | null);
  if (!node || !node.closest) return false;
  return Boolean(node.closest('input, textarea, select, [contenteditable=""], [contenteditable="true"]'));
}

function isSelectableTarget(el: EventTarget | null): boolean {
  const node = el && (el as Node).nodeType === 3 ? (el as Node).parentElement : (el as HTMLElement | null);
  if (!node || !node.closest) return false;
  if (isEditableTarget(node)) return true;
  return Boolean(node.closest(".dh-wall-selectable"));
}

function syncSegThumb(segEl: Element | null, activeSel: string, instant: boolean, reduced: boolean) {
  if (!segEl) return;
  let thumb = segEl.querySelector<HTMLSpanElement>(":scope > .dd-seg-thumb");
  if (!thumb) {
    thumb = document.createElement("span");
    thumb.className = "dd-seg-thumb";
    thumb.setAttribute("aria-hidden", "true");
    segEl.insertBefore(thumb, segEl.firstChild);
  }
  const activeBtn = segEl.querySelector<HTMLElement>(activeSel);
  if (!activeBtn || !activeBtn.offsetWidth) {
    thumb.style.opacity = "0";
    return;
  }
  const left = activeBtn.offsetLeft;
  const width = activeBtn.offsetWidth;
  const snap = instant || !segEl.classList.contains("dd-seg-ready") || reduced;
  if (snap) thumb.classList.add("dd-thumb-snap");
  thumb.style.opacity = "1";
  thumb.style.width = `${width}px`;
  thumb.style.transform = `translate3d(${left}px, 0, 0)`;
  if (!segEl.classList.contains("dd-seg-ready")) segEl.classList.add("dd-seg-ready");
  if (snap) {
    requestAnimationFrame(() => {
      if (thumb && thumb.isConnected) thumb.classList.remove("dd-thumb-snap");
    });
  }
}

function useIsMobile(query = MOBILE_BP): boolean {
  const [mobile, setMobile] = useState(() =>
    typeof window !== "undefined" ? window.matchMedia(query).matches : false,
  );
  useEffect(() => {
    const mq = window.matchMedia(query);
    const sync = () => setMobile(mq.matches);
    sync();
    mq.addEventListener("change", sync);
    return () => mq.removeEventListener("change", sync);
  }, [query]);
  return mobile;
}

function computeCellPx(w: number, h: number): number {
  return clamp(Math.round(Math.min(w / 13.2, h / 8.3)), 76, 110);
}

// ---- Main SpatialWall (`拼接墙`) Component ----

export function SpatialWall({
  gallery,
  guestToken,
  editMode,
  initialRel,
  hasMediaFilterBar,
  lightboxOpen,
  isSearchFiltered,
  focusRequest,
  onConsumeFocusRequest,
  clearMonthSeq,
  activeResultSession,
  resultSessionSeq,
  wallFilterOnlyHits,
  onActiveRelChange,
  onToggleWallFilterOnlyHits,
  onLoadMoreResults,
  onOpenSearch,
  onClearResults,
  onOpenInDeck,
  onOpenLightbox,
  onPhotoUpdated,
  onFindSimilar,
  onSearchTag,
  onAuthRequired,
}: {
  gallery: PublicGalleryDetail;
  guestToken: string | null;
  editMode: boolean;
  initialRel?: string | null;
  hasMediaFilterBar?: boolean;
  lightboxOpen?: boolean;
  isSearchFiltered?: boolean;
  focusRequest?: { rel: string; seq: number } | null;
  onConsumeFocusRequest?: (seq: number) => void;
  clearMonthSeq?: number;
  activeResultSession?: ActiveResultSession | null;
  resultSessionSeq?: number;
  wallFilterOnlyHits?: boolean;
  onActiveRelChange?: (rel: string | null) => void;
  onToggleWallFilterOnlyHits?: () => void;
  onLoadMoreResults?: () => void;
  onOpenSearch?: () => void;
  onClearResults?: () => void;
  onOpenInDeck: (rel: string) => void;
  onOpenLightbox: (rel: string) => void;
  onPhotoUpdated: (updated: PublicPhotoItem, setAsCover?: boolean) => void;
  onFindSimilar?: (item: PublicPhotoItem) => void;
  onSearchTag?: (tag: string) => void;
  onAuthRequired?: () => void;
}) {
  const isMobile = useIsMobile(MOBILE_BP);
  const reducedMotion = useReducedMotion();
  const reducedRef = useRef(reducedMotion);
  reducedRef.current = reducedMotion;

  const needsAdminAuth = gallery.can_edit && (gallery.visibility !== "public" || gallery.items.some((i) => i.hidden));

  // ---- High-level view controls ----
  const [grouping, setGrouping] = useState<WallGrouping>("continuous");
  const [selectedMonth, setSelectedMonth] = useState<string>(() => parseInitialMonthParam());
  const [sortOrder, setSortOrder] = useState<WallSortOrder>(() =>
    gallery.sort_order === "taken_asc" ? "asc" : "desc",
  );
  const [userSorted, setUserSorted] = useState(false);
  const [tiltTarget, setTiltTarget] = useState<number>(() => resolveInitialTilt(isMobile));
  const [announcement, setAnnouncement] = useState("");

  // Expanded card state (desktop portal + mobile drawer)
  const [expandedPortal, setExpandedPortal] = useState<ExpandedPortalState | null>(null);
  const [expandedSpec, setExpandedSpec] = useState<AdaptiveExpandedSpec | null>(null);
  const [mobileExpandedRel, setMobileExpandedRel] = useState<string | null>(null);
  const [inlineEditRel, setInlineEditRel] = useState<string | null>(null);
  const [focusBadge, setFocusBadge] = useState<FocusBadgeState | null>(null);
  const [watermarkStyle, , cycleWatermarkStyle] = useWatermarkStyle();
  const [seamTab, setSeamTab] = useState<"controls" | "results">(() =>
    activeResultSession ? "results" : "controls",
  );
  const measuredAspectRef = useRef<Map<string, number>>(new Map());
  const seamShowsResults = Boolean(activeResultSession) && seamTab === "results";

  // Sync month filter with URL `?month=YYYY-MM`
  const handleSelectMonth = useCallback((nextMonth: string) => {
    setSelectedMonth(nextMonth);
    syncMonthUrlParam(nextMonth);
  }, []);

  // Clear stale month filter when a new search fires so results aren't unexpectedly truncated
  const lastClearMonthSeqRef = useRef(clearMonthSeq ?? 0);
  useEffect(() => {
    const seq = clearMonthSeq ?? 0;
    if (seq > lastClearMonthSeqRef.current) {
      lastClearMonthSeqRef.current = seq;
      handleSelectMonth("");
    }
  }, [clearMonthSeq, handleSelectMonth]);

  const handleToggleMonthPill = useCallback(
    (ym: string) => {
      const next = ym === selectedMonth ? "" : ym;
      handleSelectMonth(next);
      if (next && grouping === "months") {
        setGrouping("continuous");
      }
    },
    [selectedMonth, grouping, handleSelectMonth],
  );

  const handleEnterMonthCover = useCallback(
    (ym: string) => {
      handleSelectMonth(ym);
      setGrouping("continuous");
    },
    [handleSelectMonth],
  );

  const handleSetGrouping = useCallback((next: WallGrouping) => {
    setGrouping(next);
  }, []);

  const handleSetSort = useCallback((next: WallSortOrder) => {
    setSortOrder(next);
    setUserSorted(true);
  }, []);

  // Reset inline edit toggle when admin exits edit mode
  useEffect(() => {
    if (!editMode) setInlineEditRel(null);
  }, [editMode]);

  // Body global selection lock while wall is mounted
  useEffect(() => {
    document.body.classList.add("dh-folia-wall-active");
    const onDocSelectStart = (e: Event) => {
      if (!isSelectableTarget(e.target)) e.preventDefault();
    };
    document.addEventListener("selectstart", onDocSelectStart);
    return () => {
      document.body.classList.remove("dh-folia-wall-active");
      document.removeEventListener("selectstart", onDocSelectStart);
    };
  }, []);

  // ---- Derived Photo Lists & Month Albums ----
  const monthAlbums = useMemo(() => buildMonthAlbums(gallery.items), [gallery.items]);
  const monthTimelineBuckets = useMemo<TimelineBucket[]>(
    () =>
      monthAlbums.map((m) => ({
        key: m.ym,
        shortLabel: m.shortLabel,
        monthLabel: m.ym === "undated" ? "未标注日期" : `${parseInt(m.monthNum, 10)} 月`,
        year: m.year || "其他",
        count: m.count,
      })),
    [monthAlbums],
  );

  const sortedItems = useMemo(() => {
    if (!userSorted) return gallery.items;
    return gallery.items.slice().sort((a, b) => {
      const ta = photoTimestamp(a);
      const tb = photoTimestamp(b);
      if (ta !== tb) return sortOrder === "asc" ? ta - tb : tb - ta;
      return a.rel.localeCompare(b.rel);
    });
  }, [gallery.items, userSorted, sortOrder]);

  const filteredPhotos = useMemo(() => {
    if (!selectedMonth) return sortedItems;
    return sortedItems.filter((p) => getPhotoMonthKey(p) === selectedMonth);
  }, [sortedItems, selectedMonth]);

  const activeEntries = useMemo<WallEntry[]>(() => {
    if (grouping === "months") {
      return monthAlbums.map((album) => ({ kind: "month", id: `month-${album.ym}`, album }));
    }
    return filteredPhotos.map((photo) => ({ kind: "photo", id: photo.rel, photo }));
  }, [grouping, monthAlbums, filteredPhotos]);

  const photoByRel = useMemo(() => {
    const m = new Map<string, PublicPhotoItem>();
    for (const it of gallery.items) m.set(it.rel, it);
    return m;
  }, [gallery.items]);

  const isNarrowFiltered = Boolean(selectedMonth) || Boolean(isSearchFiltered);

  // Structural signature: only changes when layout/membership/order actually changes (NOT on in-place metadata edits!)
  const structuralSig = useMemo(() => {
    const narrowFlag = isNarrowFiltered ? "1" : "0";
    return `${gallery.slug}|${grouping}|${selectedMonth}|${narrowFlag}|${activeEntries.map((e) => e.id).join("\u001f")}`;
  }, [gallery.slug, grouping, selectedMonth, isNarrowFiltered, activeEntries]);

  // Clear mobile expanded item if it vanished & report active rel upstream for view-switch preservation
  useEffect(() => {
    if (mobileExpandedRel && !photoByRel.has(mobileExpandedRel)) {
      galleryPlayback.stopAll();
      setMobileExpandedRel(null);
    }
  }, [photoByRel, mobileExpandedRel]);

  useEffect(() => {
    const rel = expandedPortal?.rel ?? mobileExpandedRel ?? null;
    if (rel) onActiveRelChange?.(rel);
  }, [expandedPortal?.rel, mobileExpandedRel, onActiveRelChange]);

  useEffect(() => {
    return () => {
      galleryPlayback.stopAll();
    };
  }, []);

  // ---- DOM Refs for Imperative 60fps Folia Engine ----
  const rootRef = useRef<HTMLDivElement>(null);
  const vpRef = useRef<HTMLDivElement>(null);
  const ghostLayerRef = useRef<HTMLDivElement>(null);
  const stageWrapRef = useRef<HTMLDivElement>(null);
  const worldLeftRef = useRef<HTMLDivElement>(null);
  const worldRightRef = useRef<HTMLDivElement>(null);
  const headersLeftRef = useRef<HTMLDivElement>(null);
  const headersRightRef = useRef<HTMLDivElement>(null);
  const cardsLeftRef = useRef<HTMLDivElement>(null);
  const cardsRightRef = useRef<HTMLDivElement>(null);
  const seamTrackRef = useRef<HTMLDivElement>(null);
  const seamRef = useRef<HTMLElement>(null);
  const seamInnerRef = useRef<HTMLDivElement>(null);
  const seamTabRef = useRef<HTMLButtonElement>(null);
  const dockRef = useRef<HTMLDivElement>(null);
  const emptyRef = useRef<HTMLDivElement>(null);

  // Latest React callbacks/props stored in refs so rAF & DOM handlers never go stale
  const latestRef = useRef({
    gallery,
    guestToken,
    needsAdminAuth,
    editMode,
    initialRel,
    inlineEditRel,
    watermarkStyle,
    grouping,
    selectedMonth,
    sortOrder,
    isNarrowFiltered,
    activeEntries,
    activeResultSession,
    seamShowsResults,
    onOpenLightbox,
    onEnterMonthCover: handleEnterMonthCover,
    onSelectMonth: handleSelectMonth,
    onSetGrouping: handleSetGrouping,
  });
  latestRef.current = {
    gallery,
    guestToken,
    needsAdminAuth,
    editMode,
    initialRel,
    inlineEditRel,
    watermarkStyle,
    grouping,
    selectedMonth,
    sortOrder,
    isNarrowFiltered,
    activeEntries,
    activeResultSession,
    seamShowsResults,
    onOpenLightbox,
    onEnterMonthCover: handleEnterMonthCover,
    onSelectMonth: handleSelectMonth,
    onSetGrouping: handleSetGrouping,
  };

  // ---- Imperative Folia Engine State (Zero React re-renders during drag/scroll/spring) ----
  const engineRef = useRef<{
    mounted: boolean;
    layout: FoliaLayout<WallEntry> | null;
    cam: { x: number; y: number; vx: number; vy: number };
    camGoal: Point2D | null;
    expandedCamGoal: Point2D | null;
    vw: number;
    vh: number;
    cellPx: number;
    cachedSafeInsets: { top: number; bottom: number };
    expandedKey: string | null;
    expandedRel: string | null;
    expandedSpec: AdaptiveExpandedSpec | null;
    kbKey: string | null;
    rafId: number;
    lastTs: number;
    tiltDeg: number;
    tiltTargetDeg: number;
    tiltAnim: { from: number; to: number; start: number; dur: number } | null;
    seamAnchorX: number | null;
    seamUserCollapsed: boolean;
    seamOpenW: number;
    seamOpenAnim: { from: number; to: number; start: number; dur: number } | null;
    lastSeamState: SeamStateSnapshot;
    lastFocusSig: string;
    drag: {
      id: number;
      button: number;
      startX: number;
      startY: number;
      lastX: number;
      lastY: number;
      lastT: number;
      moved: boolean;
      captured: boolean;
    } | null;
    suppressClickUntil: number;
    mountedCards: Map<string, CardRecord>;
    mountedHeaders: Map<string, HTMLDivElement>;
    photoPoolByRel: Map<string, PooledPhotoCard>;
    hasTopologySynced: boolean;
    lastTopoSig: string;
    lastTopoCamX: number;
    lastTopoCamY: number;
    lastTopoTiltDeg: number;
    lastTopoSeamW: number;
    perfStats: {
      panFastPathHits: number;
      topologySyncs: number;
      poolRecycled: number;
      poolExactHits: number;
      domCreated: number;
    };
    transitionGhostTimer: number;
    transitionEnterTimer: number;
    transitionDepthTimer: number;
    lastBuiltWasMonth: boolean;
    lastBuiltCount: number;
    lastStructuralSig: string;
  }>({
    mounted: false,
    layout: null,
    cam: { x: 0, y: 0, vx: 0, vy: 0 },
    camGoal: null,
    expandedCamGoal: null,
    vw: 1280,
    vh: 720,
    cellPx: 100,
    cachedSafeInsets: { top: 68, bottom: 72 },
    expandedKey: null,
    expandedRel: null,
    expandedSpec: null,
    kbKey: null,
    rafId: 0,
    lastTs: 0,
    tiltDeg: resolveInitialTilt(isMobile),
    tiltTargetDeg: resolveInitialTilt(isMobile),
    tiltAnim: null,
    seamAnchorX: null,
    seamUserCollapsed: false,
    seamOpenW: SEAM_OPEN_W,
    seamOpenAnim: null,
    lastSeamState: {
      visible: false,
      collapsed: false,
      userCollapsed: false,
      screenX: 0,
      width: 0,
      side: "left",
      anchorX: null,
      tabVisible: false,
    },
    lastFocusSig: "",
    drag: null,
    suppressClickUntil: 0,
    mountedCards: new Map(),
    mountedHeaders: new Map(),
    photoPoolByRel: new Map(),
    hasTopologySynced: false,
    lastTopoSig: "",
    lastTopoCamX: 0,
    lastTopoCamY: 0,
    lastTopoTiltDeg: 0,
    lastTopoSeamW: 0,
    perfStats: {
      panFastPathHits: 0,
      topologySyncs: 0,
      poolRecycled: 0,
      poolExactHits: 0,
      domCreated: 0,
    },
    transitionGhostTimer: 0,
    transitionEnterTimer: 0,
    transitionDepthTimer: 0,
    lastBuiltWasMonth: false,
    lastBuiltCount: -1,
    lastStructuralSig: "",
  });

  // ---- Imperative Engine Methods ----
  const engineApiRef = useRef<{
    setTilt: (deg: number, persist?: boolean) => void;
    setSeamCollapsed: (collapsed: boolean) => void;
    syncSeamWidth: (ensureVisible?: boolean) => void;
    recallSeam: () => void;
    goHome: () => void;
    expandCard: (key: string) => void;
    collapseExpanded: () => void;
    panToPhotoByRel: (rel: string) => boolean;
    focusPhotoByRel: (rel: string, opts?: { keepSeamVisible?: boolean }) => boolean;
    handleSeamFocusClick: () => void;
    rebuildLayout: (resetCam: boolean, opts?: { animate?: boolean }) => void;
    updateItemsInPlace: (items: PublicPhotoItem[]) => void;
    refreshExpandedGeometry: () => void;
  } | null>(null);

  // Sync sliding segmented thumbs across Dock, Seam Pillar, Tilt Pill, and Mobile Bar
  const syncAllThumbs = useCallback((instant = false) => {
    const root = rootRef.current;
    if (!root) return;
    const rm = reducedRef.current;
    root.querySelectorAll(".fw-seg").forEach((seg) => syncSegThumb(seg, 'button[aria-checked="true"]', instant, rm));
    root.querySelectorAll(".fw-tilt-seg").forEach((seg) => syncSegThumb(seg, 'button[aria-pressed="true"]', instant, rm));
    root.querySelectorAll(".fw-seam-tilt").forEach((seg) => syncSegThumb(seg, 'button[aria-pressed="true"]', instant, rm));
  }, []);

  useLayoutEffect(() => {
    syncAllThumbs(false);
  }, [grouping, tiltTarget, isMobile, syncAllThumbs]);

  useEffect(() => {
    if (document.fonts && document.fonts.ready) {
      document.fonts.ready.then(() => syncAllThumbs(true));
    }
  }, [syncAllThumbs]);

  // ---- Mount Desktop Folia Engine ----
  useEffect(() => {
    if (isMobile) {
      const eng = engineRef.current;
      eng.mounted = false;
      eng.expandedKey = null;
      eng.expandedRel = null;
      if (eng.rafId) {
        cancelAnimationFrame(eng.rafId);
        eng.rafId = 0;
      }
      setExpandedPortal(null);
      return;
    }

    const eng = engineRef.current;
    const vpEl = vpRef.current;
    const ghostLayerEl = ghostLayerRef.current;
    const stageWrapEl = stageWrapRef.current;
    const worldLeftEl = worldLeftRef.current;
    const worldRightEl = worldRightRef.current;
    const headersLeftEl = headersLeftRef.current;
    const headersRightEl = headersRightRef.current;
    const cardsLeftEl = cardsLeftRef.current;
    const cardsRightEl = cardsRightRef.current;
    if (
      !vpEl ||
      !ghostLayerEl ||
      !stageWrapEl ||
      !worldLeftEl ||
      !worldRightEl ||
      !headersLeftEl ||
      !headersRightEl ||
      !cardsLeftEl ||
      !cardsRightEl
    ) {
      return;
    }

    eng.mounted = true;
    eng.tiltTargetDeg = resolveInitialTilt(false);
    eng.tiltDeg = eng.tiltTargetDeg;
    eng.tiltAnim = null;
    setTiltTarget(eng.tiltTargetDeg);

    const announce = (msg: string) => setAnnouncement(msg);

    const getSafeInsets = () => {
      let top = 66;
      let bottom = 72;
      const vr = vpEl.getBoundingClientRect();
      if (vr.height <= 0) return { top, bottom };

      const topBar = document.querySelector<HTMLElement>(".dh-gal-topbar");
      if (topBar) {
        const tr = topBar.getBoundingClientRect();
        if (tr.height > 0) top = Math.max(top, Math.round(tr.bottom - vr.top + 14));
      }
      const filterBar = document.querySelector<HTMLElement>(
        "[data-gallery-media-filter-bar], [data-gallery-search-bar], [data-similar-deck-bar]",
      );
      if (filterBar) {
        const fr = filterBar.getBoundingClientRect();
        if (fr.height > 0) top = Math.max(top, Math.round(fr.bottom - vr.top + 12));
      }
      const dock = dockRef.current;
      if (dock && !dock.hidden) {
        const dr = dock.getBoundingClientRect();
        if (dr.width > 0 && dr.height > 0 && dr.top < vr.bottom) {
          bottom = Math.max(bottom, Math.round(vr.bottom - dr.top + 14));
        }
      }
      return { top, bottom };
    };

    const refreshSafeInsets = () => {
      eng.cachedSafeInsets = getSafeInsets();
      if (seamRef.current) {
        seamRef.current.style.setProperty("--fw-seam-top-pad", `${eng.cachedSafeInsets.top}px`);
        seamRef.current.style.setProperty("--fw-seam-dock-pad", `${eng.cachedSafeInsets.bottom}px`);
      }
      return eng.cachedSafeInsets;
    };

    const getDesiredSeamW = () =>
      latestRef.current.seamShowsResults ? SEAM_RESULTS_W : SEAM_OPEN_W;

    const getClampOpts = () => {
      const targetSeamW = getDesiredSeamW();
      const opts: { seamWidth: number; expandedRect?: { x: number; y: number; w: number; h: number }; targetCam?: Point2D } = {
        seamWidth: !eng.seamUserCollapsed ? targetSeamW : 0,
      };
      if (eng.expandedKey) {
        const rec = eng.mountedCards.get(eng.expandedKey);
        if (rec) opts.expandedRect = { x: rec.tx, y: rec.ty, w: rec.tw, h: rec.th };
        if (eng.expandedCamGoal) opts.targetCam = eng.expandedCamGoal;
      }
      return opts;
    };

    const computeRestCamera = (): Point2D => {
      if (!eng.layout) return { x: 0, y: 0 };
      let rx = eng.layout.initialCamera.x;
      const ry = eng.layout.initialCamera.y;
      const targetSeamW = getDesiredSeamW();
      if (!eng.seamUserCollapsed && eng.seamAnchorX != null && eng.layout.mode !== "continuous") {
        const minScreenX = targetSeamW * 0.5 + BRAVAIS_SEAM.edgeMargin + 6;
        const curScreenX = eng.vw * 0.5 + (eng.seamAnchorX - rx);
        if (curScreenX < minScreenX && eng.seamAnchorX <= 0) {
          rx = eng.seamAnchorX + eng.vw * 0.5 - minScreenX;
        }
      }
      return { x: rx, y: ry };
    };

    const applyCardRect = (rec: CardRecord) => {
      rec.el.style.transform = `translate3d(${rec.sx.x.toFixed(2)}px, ${rec.sy.x.toFixed(2)}px, 0)`;
      rec.el.style.width = `${Math.max(24, rec.sw.x).toFixed(2)}px`;
      rec.el.style.height = `${Math.max(24, rec.sh.x).toFixed(2)}px`;
    };

    const wirePosterLoad = (img: HTMLImageElement) => {
      if (img.complete && img.naturalWidth > 0) {
        img.classList.add("fw-poster-loaded");
        return;
      }
      img.classList.remove("fw-poster-loaded");
      const mark = () => {
        img.classList.add("fw-poster-loaded");
      };
      img.onload = mark;
      img.onerror = mark;
    };

    const applyPosterPriority = (img: HTMLImageElement | null, inViewport: boolean) => {
      if (!img) return;
      const desiredPriority = inViewport ? "high" : "low";
      if (img.getAttribute("fetchpriority") !== desiredPriority) {
        img.setAttribute("fetchpriority", desiredPriority);
      }
      const desiredLoading = inViewport ? "eager" : "lazy";
      if (img.getAttribute("loading") !== desiredLoading) {
        img.setAttribute("loading", desiredLoading);
      }
    };

    const renderCardRestingContent = (el: HTMLElement, entry: WallEntry, inViewport = true) => {
      const { guestToken: gt, needsAdminAuth: na } = latestRef.current;
      if (entry.kind === "month") {
        const album = entry.album;
        const canCover = shouldAttemptAudioCover(album.coverItem);
        const coverSrc = canCover
          ? withGalleryImgAuth(album.coverItem.thumb_sm_url, {
              guestToken: gt,
              needsAdminAuth: na || album.coverItem.hidden,
            })
          : "";
        const displayTitle = album.year ? `${album.year} · ${album.monthNum}` : album.label;
        const stage = el.querySelector<HTMLElement>(".fw-stage");
        if (stage) {
          stage.style.background = album.coverItem.dominant_color ?? "var(--fw-bg-alt)";
          stage.innerHTML =
            (coverSrc
              ? `<img class="fw-poster" src="${escHtml(coverSrc)}" alt="${escHtml(album.label)}" draggable="false" decoding="async" fetchpriority="${inViewport ? "high" : "low"}" loading="${inViewport ? "eager" : "lazy"}">`
              : `<div class="fw-date-cover"><span class="fw-date-cover-ym">${escHtml(album.year || "ARCHIVE")}</span><strong class="fw-date-cover-day">${escHtml(album.monthNum)}</strong></div>`) +
            `<div class="fw-date-badges">` +
            `<span class="fw-date-issue">${escHtml(album.label)}</span>` +
            `<span class="fw-date-count">${album.count} 帧</span>` +
            `</div>` +
            `<div class="fw-date-info">` +
            `<div class="fw-date-row">` +
            `<span class="fw-date-ymd">${escHtml(album.dateSpan || album.shortLabel)}</span>` +
            `<span class="fw-date-cta" aria-hidden="true">查看当月拼接墙 →</span>` +
            `</div>` +
            `<strong class="fw-date-title">${escHtml(displayTitle)}</strong>` +
            (album.subtitle ? `<p class="fw-date-sub">${escHtml(album.subtitle)}</p>` : "") +
            `</div>`;
          const posterImg = stage.querySelector<HTMLImageElement>("img.fw-poster");
          if (posterImg) wirePosterLoad(posterImg);
        }
        el.setAttribute("aria-label", `${album.label}，共 ${album.count} 帧，点击查看当月拼接墙`);
        return;
      }

      const photo = entry.photo;
      const kind = getMediaKind(photo);
      const title = photoDisplayTitle(photo);
      const dateStr = formatTakenDate(photo.taken_at ?? photo.modified_unix);
      const durStr = kind !== "image" ? formatDuration(photo.duration_secs) : "";
      const smSrc = withGalleryImgAuth(photo.thumb_sm_url, {
        guestToken: gt,
        needsAdminAuth: na || photo.hidden,
      });
      const domColor = photo.dominant_color ?? "var(--fw-card)";
      el.dataset.mediaKind = kind;
      el.style.background = domColor;
      el.setAttribute("aria-label", title);

      const stage = el.querySelector<HTMLElement>(".fw-stage");
      if (stage) {
        stage.style.background = photo.dominant_color ?? "var(--fw-bg-alt)";
        // Remove stale overlays from recycled DOM nodes
        stage.querySelector(".fw-audio-card")?.remove();
        stage.querySelector(".fw-video-fallback")?.remove();
        stage.querySelector(".fw-media-badge")?.remove();

        if (kind === "audio") {
          const style = getAudioColorCardStyle(photo.name);
          stage.style.background = `linear-gradient(145deg, ${style.bg}, ${style.bgEnd})`;
          const audioCard = document.createElement("div");
          audioCard.className = "fw-audio-card";
          audioCard.dataset.audioCardPalette = style.id;
          audioCard.style.color = style.ink;
          audioCard.innerHTML =
            `<span class="fw-audio-pill" style="background:${escHtml(style.badgeBg)};color:${escHtml(style.ink)}">` +
            `♪${durStr ? ` ${escHtml(durStr)}` : " 音频"}</span>` +
            `<strong class="fw-audio-title">${escHtml(title)}</strong>`;
          stage.insertBefore(audioCard, stage.firstChild);

          const tryCover = shouldAttemptAudioCover(photo);
          let posterImg = stage.querySelector<HTMLImageElement>("img.fw-poster");
          if (tryCover && smSrc) {
            if (!posterImg) {
              posterImg = document.createElement("img");
              posterImg.className = "fw-poster";
              posterImg.draggable = false;
              posterImg.decoding = "async";
              stage.appendChild(posterImg);
            }
            posterImg.style.display = "";
            applyPosterPriority(posterImg, inViewport);
            posterImg.alt = title;
            const badge = document.createElement("div");
            badge.className = "fw-media-badge";
            badge.dataset.audioBadge = "";
            badge.innerHTML = `<span>♪</span>${durStr ? `<span>${escHtml(durStr)}</span>` : ""}`;
            stage.appendChild(badge);

            const onAudioCoverErr = () => {
              markAudioNoCover(photo.thumb_sm_url);
              if (posterImg) posterImg.style.display = "none";
              badge.remove();
            };
            if (posterImg.getAttribute("src") !== smSrc) {
              posterImg.classList.remove("fw-poster-loaded");
              posterImg.setAttribute("src", smSrc);
            }
            posterImg.onload = () => posterImg?.classList.add("fw-poster-loaded");
            posterImg.onerror = onAudioCoverErr;
            if (posterImg.complete && posterImg.naturalWidth > 0) {
              posterImg.classList.add("fw-poster-loaded");
            }
          } else if (posterImg) {
            posterImg.remove();
          }
        } else {
          let posterImg = stage.querySelector<HTMLImageElement>("img.fw-poster");
          if (!posterImg) {
            posterImg = document.createElement("img");
            posterImg.className = "fw-poster";
            posterImg.draggable = false;
            posterImg.decoding = "async";
            stage.insertBefore(posterImg, stage.firstChild);
          }
          posterImg.style.display = "";
          applyPosterPriority(posterImg, inViewport);
          posterImg.alt = title;

          if (kind === "video") {
            stage.style.background = "#181715";
            const fallback = document.createElement("div");
            fallback.className = "fw-video-fallback";
            fallback.innerHTML = `<span class="fw-video-fallback-icon" aria-hidden="true">▶</span><span class="fw-video-fallback-title">${escHtml(title)}</span>`;
            stage.insertBefore(fallback, posterImg);

            const onVideoCoverErr = () => {
              if (posterImg) posterImg.style.display = "none";
            };
            if (posterImg.getAttribute("src") !== smSrc) {
              posterImg.classList.remove("fw-poster-loaded");
              posterImg.setAttribute("src", smSrc);
            }
            posterImg.onload = () => posterImg?.classList.add("fw-poster-loaded");
            posterImg.onerror = onVideoCoverErr;
            if (posterImg.complete && posterImg.naturalWidth > 0) {
              posterImg.classList.add("fw-poster-loaded");
            }

            const badge = document.createElement("div");
            badge.className = "fw-media-badge";
            badge.dataset.videoBadge = "";
            badge.innerHTML =
              `<svg viewBox="0 0 24 24" class="fw-media-badge-ico" fill="currentColor" aria-hidden="true"><polygon points="6,4 20,12 6,20"/></svg>` +
              (durStr ? `<span>${escHtml(durStr)}</span>` : "");
            stage.appendChild(badge);
          } else {
            if (posterImg.getAttribute("src") !== smSrc) {
              posterImg.classList.remove("fw-poster-loaded");
              posterImg.setAttribute("src", smSrc);
              wirePosterLoad(posterImg);
            } else {
              wirePosterLoad(posterImg);
            }
          }
        }

        let badges = stage.querySelector<HTMLElement>(".fw-card-badges");
        if (photo.featured || photo.hidden) {
          if (!badges) {
            badges = document.createElement("div");
            badges.className = "fw-card-badges";
            stage.appendChild(badges);
          }
          badges.innerHTML =
            (photo.featured ? `<span class="fw-badge-star" title="精选作品">★</span>` : "") +
            (photo.hidden ? `<span class="fw-badge-hidden">已隐藏</span>` : "");
        } else if (badges) {
          badges.remove();
        }
      }

      const cap = el.querySelector<HTMLElement>(".fw-cap");
      if (cap) {
        const dotColor = photo.dominant_color || "var(--fw-accent)";
        cap.innerHTML =
          `<i class="fw-cap-dot" style="--fw-dot:${escHtml(dotColor)}" aria-hidden="true"></i>` +
          `<span class="fw-cap-title">${escHtml(title)}</span>` +
          (durStr
            ? `<span class="fw-cap-date">${escHtml(durStr)}</span>`
            : dateStr
              ? `<span class="fw-cap-date">${escHtml(dateStr.slice(5))}</span>`
              : "");
      }
    };

    const makeCardEl = (
      key: string,
      entry: WallEntry,
      inViewport = true,
    ): { el: HTMLElement; portalHost: HTMLDivElement | null } => {
      if (entry.kind === "photo") {
        // 1. Check bounded DOM node pool (exact rel match avoids src change & re-decode completely)
        const exact = eng.photoPoolByRel.get(entry.photo.rel);
        if (exact) {
          eng.photoPoolByRel.delete(entry.photo.rel);
          eng.perfStats.poolRecycled++;
          eng.perfStats.poolExactHits++;
          exact.el.dataset.key = key;
          exact.el.dataset.wallCard = entry.photo.rel;
          exact.el.dataset.expanded = "false";
          exact.el.setAttribute("aria-expanded", "false");
          exact.el.className = "fw-card";
          renderCardRestingContent(exact.el, entry, inViewport);
          return { el: exact.el, portalHost: exact.portalHost };
        }
        // 2. Reuse oldest pooled photo card DOM shell to avoid createElement + GC churn
        const oldestKey = eng.photoPoolByRel.keys().next().value;
        if (oldestKey !== undefined) {
          const recycled = eng.photoPoolByRel.get(oldestKey)!;
          eng.photoPoolByRel.delete(oldestKey);
          eng.perfStats.poolRecycled++;
          recycled.rel = entry.photo.rel;
          recycled.el.dataset.key = key;
          recycled.el.dataset.wallCard = entry.photo.rel;
          recycled.el.dataset.expanded = "false";
          recycled.el.setAttribute("aria-expanded", "false");
          recycled.el.className = "fw-card";
          renderCardRestingContent(recycled.el, entry, inViewport);
          return { el: recycled.el, portalHost: recycled.portalHost };
        }
      }

      eng.perfStats.domCreated++;
      const el = document.createElement("article");
      el.dataset.key = key;
      el.setAttribute("tabindex", "-1");

      if (entry.kind === "month") {
        el.className = "fw-card fw-date-card";
        el.dataset.monthCard = entry.album.ym;
        el.setAttribute("role", "button");
        el.innerHTML = `<div class="fw-stage fw-date-stage"></div>`;
        renderCardRestingContent(el, entry, inViewport);
        return { el, portalHost: null };
      }

      el.className = "fw-card";
      el.dataset.wallCard = entry.photo.rel;
      el.dataset.expanded = "false";
      el.setAttribute("aria-expanded", "false");

      // Place portal host FIRST so when expanded, `el.querySelector('img')` resolves the upgraded lg image
      const portalHost = document.createElement("div");
      portalHost.className = "fw-exp-portal";
      el.appendChild(portalHost);

      const stage = document.createElement("div");
      stage.className = "fw-stage";
      el.appendChild(stage);

      const cap = document.createElement("div");
      cap.className = "fw-cap";
      el.appendChild(cap);

      renderCardRestingContent(el, entry, inViewport);
      return { el, portalHost };
    };

    const releaseCardEl = (rec: CardRecord) => {
      rec.el.remove();
      if (rec.entry.kind !== "photo" || !rec.portalHost) return;
      rec.el.classList.remove("fw-expanded", "fw-flipping", "fw-springing", "fw-entering", "fw-kb-focus");
      rec.el.style.removeProperty("--fw-enter-delay");
      rec.el.dataset.expanded = "false";
      rec.el.setAttribute("aria-expanded", "false");
      const stage = rec.el.querySelector<HTMLDivElement>(".fw-stage");
      const img = stage?.querySelector<HTMLImageElement>("img.fw-poster");
      const cap = rec.el.querySelector<HTMLDivElement>(".fw-cap");
      if (!stage || !img || !cap) return;

      const rel = rec.entry.photo.rel;
      if (eng.photoPoolByRel.has(rel)) {
        eng.photoPoolByRel.delete(rel);
      }
      if (eng.photoPoolByRel.size >= MAX_CARD_POOL_SIZE) {
        const oldest = eng.photoPoolByRel.keys().next().value;
        if (oldest !== undefined) eng.photoPoolByRel.delete(oldest);
      }
      eng.photoPoolByRel.set(rel, {
        rel,
        el: rec.el,
        portalHost: rec.portalHost,
        stage,
        img,
        cap,
      });
    };

    const cleanupTransitions = () => {
      window.clearTimeout(eng.transitionGhostTimer);
      eng.transitionGhostTimer = 0;
      window.clearTimeout(eng.transitionEnterTimer);
      eng.transitionEnterTimer = 0;
      window.clearTimeout(eng.transitionDepthTimer);
      eng.transitionDepthTimer = 0;
      ghostLayerEl.classList.remove("fw-depth-out");
      ghostLayerEl.innerHTML = "";
      stageWrapEl.classList.remove("fw-depth-in");
      emptyRef.current?.classList.remove("fw-depth-in");
      for (const rec of eng.mountedCards.values()) {
        rec.el.classList.remove("fw-entering", "fw-flipping");
        rec.el.style.removeProperty("--fw-enter-delay");
      }
    };

    const clearMountedNodes = () => {
      cleanupTransitions();
      for (const rec of eng.mountedCards.values()) rec.el.remove();
      eng.mountedCards.clear();
      for (const hel of eng.mountedHeaders.values()) hel.remove();
      eng.mountedHeaders.clear();
      eng.photoPoolByRel.clear();
      eng.hasTopologySynced = false;
    };

    const reassignSeamAnchor = (nextAnchorX: number | null) => {
      if (nextAnchorX === eng.seamAnchorX) return;
      eng.seamAnchorX = nextAnchorX;
      if (!eng.mounted) return;
      for (const rec of eng.mountedCards.values()) {
        const nextSide: "left" | "right" =
          eng.seamAnchorX != null && rec.tx + rec.tw * 0.5 < eng.seamAnchorX ? "left" : "right";
        if (rec.side !== nextSide) {
          rec.side = nextSide;
          (nextSide === "left" ? cardsLeftEl : cardsRightEl).appendChild(rec.el);
        }
      }
      if (eng.layout && eng.layout.districts.length) {
        for (const h of eng.layout.districts) {
          const hel = eng.mountedHeaders.get(h.key);
          if (!hel) continue;
          const nextSide: "left" | "right" =
            eng.seamAnchorX != null && h.x + h.width * 0.5 < eng.seamAnchorX ? "left" : "right";
          const targetParent = nextSide === "left" ? headersLeftEl : headersRightEl;
          if (hel.parentNode !== targetParent) targetParent.appendChild(hel);
        }
      }
    };

    const computeSeamTiltShiftY = (seamGeo: { visible: boolean; screenX: number }, tilt: { deg: number; pivotX: number }) => {
      if (Math.abs(tilt.deg) < 0.01 || !seamGeo.visible) return 0;
      const rad = (tilt.deg * Math.PI) / 180;
      const raw = -(seamGeo.screenX - tilt.pivotX) * Math.tan(rad);
      const maxShift = Math.max(0, eng.vh * 0.36);
      return Math.round(clamp(raw, -maxShift, maxShift));
    };

    interface FlipContext {
      prevById: Map<string, { itemId: string; ux: number; uy: number; uw: number; uh: number; el: HTMLElement; used: boolean }[]>;
      prevVisibleCards: { itemId: string; ux: number; uy: number; uw: number; uh: number; el: HTMLElement; used: boolean }[];
      flippedCount: number;
      enteredCount: number;
    }

    const applyWorldAndSeamTransforms = (
      seamGeo: { screenX: number; width: number; visible: boolean; collapsed: boolean; side: "left" | "right" },
      offsets: { left: number; right: number },
      tilt: { deg: number; pivotX: number; pivotY: number },
    ) => {
      const baseX = eng.vw * 0.5 - eng.cam.x;
      const baseY = eng.vh * 0.5 - eng.cam.y;
      const leftT = `translate3d(${(baseX + offsets.left).toFixed(2)}px, ${baseY.toFixed(2)}px, 0)`;
      const rightT = `translate3d(${(baseX + offsets.right).toFixed(2)}px, ${baseY.toFixed(2)}px, 0)`;
      worldLeftEl.style.transform = withTilt(leftT, tilt);
      worldRightEl.style.transform = withTilt(rightT, tilt);

      const hasItems = latestRef.current.activeEntries.length > 0;
      const showSeam = hasItems && seamGeo.visible;
      const showTab =
        hasItems && eng.seamAnchorX != null && (eng.seamUserCollapsed || seamGeo.collapsed || seamGeo.width < 18);

      const seamTrackEl = seamTrackRef.current;
      const seamEl = seamRef.current;
      const seamInnerEl = seamInnerRef.current;
      if (seamTrackEl && seamEl) {
        const st = seamTransforms(
          { seam: { x: seamGeo.screenX, width: seamGeo.width }, tilt },
          { tiltSettled: !eng.tiltAnim, devicePixelRatio: window.devicePixelRatio || 1 },
        );
        seamTrackEl.style.transform = st.track;
        seamEl.style.transform = st.seam;
        seamEl.style.width = `${seamGeo.width.toFixed(2)}px`;
        seamEl.style.visibility = showSeam ? "visible" : "hidden";
        seamEl.classList.toggle("fw-seam-tilted", Math.abs(eng.tiltDeg) >= 0.01);
        if (seamInnerEl) {
          const desiredW = getDesiredSeamW();
          const contentOp = eng.seamOpenW > 1 ? clamp((seamGeo.width / desiredW - 0.35) / 0.65, 0, 1) : 0;
          seamInnerEl.style.opacity = contentOp.toFixed(3);
          const insets = seamTiltInsets(desiredW, eng.vh, eng.tiltDeg);
          seamEl.style.setProperty("--fw-seam-inset-top", `${Math.round(insets.top)}px`);
          seamEl.style.setProperty("--fw-seam-inset-bottom", `${Math.round(insets.bottom)}px`);
          const shiftY = computeSeamTiltShiftY(seamGeo, tilt);
          seamEl.style.setProperty("--fw-seam-tilt-shift-y", `${shiftY}px`);
        }
      }

      const seamTabEl = seamTabRef.current;
      if (seamTabEl) {
        seamTabEl.hidden = !showTab;
        seamTabEl.dataset.side = seamGeo.side;
        const resSess = latestRef.current.activeResultSession;
        seamTabEl.textContent = resSess
          ? `结果 (${resSess.items.length})`
          : eng.seamUserCollapsed
            ? "展开中柱"
            : "召回中柱";
      }

      eng.lastSeamState = {
        visible: showSeam,
        collapsed: seamGeo.collapsed,
        userCollapsed: eng.seamUserCollapsed,
        screenX: Math.round(seamGeo.screenX),
        width: Math.round(seamGeo.width),
        side: seamGeo.side,
        anchorX: eng.seamAnchorX,
        tabVisible: showTab,
      };
    };

    const syncViewport = (snapSprings: boolean, flipContext?: FlipContext | null, forceTopology = false) => {
      const layout = eng.layout;
      if (!layout || !eng.mounted) return;

      const activeSeamW = eng.seamAnchorX != null ? eng.seamOpenW : 0;
      const rawSeamGeo =
        eng.seamAnchorX != null
          ? getSeamGeometry({
              anchorX: eng.seamAnchorX,
              cameraX: eng.cam.x,
              openWidth: activeSeamW,
              vw: eng.vw,
              edge: BRAVAIS_SEAM.edgeMargin,
            })
          : { screenX: eng.vw * 0.5, width: 0, visible: false, collapsed: false, side: "left" as const };
      // While the middle seam is displaying persistent Search/Similar results (and not user-collapsed),
      // keep it cleanly docked inside the viewport at full width & 100% opacity so jumping across far blocks
      // never clips or fades the results list at the screen edge — and while a card is expanded, snap it
      // cleanly to the near viewport edge so it never overlaps the expanded card's action bar or EXIF footer.
      const seamGeo =
        latestRef.current.seamShowsResults && !eng.seamUserCollapsed && activeSeamW > 1
          ? {
              ...rawSeamGeo,
              screenX: eng.expandedKey
                ? rawSeamGeo.screenX < eng.vw * 0.5
                  ? activeSeamW * 0.5 + 12
                  : Math.max(activeSeamW * 0.5 + 12, eng.vw - activeSeamW * 0.5 - 12)
                : clamp(
                    rawSeamGeo.screenX,
                    activeSeamW * 0.5 + 12,
                    Math.max(activeSeamW * 0.5 + 12, eng.vw - activeSeamW * 0.5 - 12),
                  ),
              width: activeSeamW,
              visible: true,
              collapsed: false,
            }
          : rawSeamGeo;
      const offsets = getSeamSplitOffsets(rawSeamGeo.width, layout.gapPx);
      const tilt = { deg: eng.tiltDeg, pivotX: eng.vw * 0.5, pivotY: eng.vh * 0.5 };

      // Pure-pan fast path: when camera displacement stays well inside overscan cushion and topology inputs are unchanged,
      // skip layout.queryViewport(), sorting, and all card iteration — only update twin worlds & seam pillar (< 0.5ms).
      const { gallery: curGal, editMode: curEditMode, inlineEditRel: curInlineEdit, watermarkStyle: curWmStyle } =
        latestRef.current;
      const expandedEditFlag =
        eng.expandedRel && curGal.can_edit && (curEditMode || curInlineEdit === eng.expandedRel) ? "1" : "0";
      const topoSig = `${layout.mode}|${layout.items.length}|${eng.expandedKey ?? ""}|${expandedEditFlag}|${curWmStyle}|${eng.kbKey ?? ""}|${Math.round(eng.vw)}x${Math.round(eng.vh)}|${eng.seamAnchorX ?? "n"}`;
      const topoThreshold = Math.max(72, eng.cellPx * 0.72);

      const canFastPath =
        !forceTopology &&
        !snapSprings &&
        !flipContext &&
        eng.hasTopologySynced &&
        eng.lastTopoSig === topoSig &&
        Math.abs(eng.tiltDeg - eng.lastTopoTiltDeg) < 0.01 &&
        Math.abs(eng.seamOpenW - eng.lastTopoSeamW) < 0.5 &&
        Math.hypot(eng.cam.x - eng.lastTopoCamX, eng.cam.y - eng.lastTopoCamY) < topoThreshold;

      if (canFastPath) {
        eng.perfStats.panFastPathHits++;
        applyWorldAndSeamTransforms(seamGeo, offsets, tilt);
        return;
      }

      eng.perfStats.topologySyncs++;
      eng.hasTopologySynced = true;
      eng.lastTopoSig = topoSig;
      eng.lastTopoCamX = eng.cam.x;
      eng.lastTopoCamY = eng.cam.y;
      eng.lastTopoTiltDeg = eng.tiltDeg;
      eng.lastTopoSeamW = eng.seamOpenW;

      const reach = getTiltReach(eng.vw, eng.vh, tilt);
      const basePad = Math.max(220, eng.cellPx * 2.1);
      const splitPad = Math.abs(offsets.right) + 48;
      const overscan = {
        left: basePad + reach.left + splitPad,
        right: basePad + reach.right + splitPad,
        top: basePad + reach.top,
        bottom: basePad + reach.bottom,
      };

      const { cards, headers } = layout.queryViewport(eng.cam, eng.vw, eng.vh, overscan, eng.expandedKey, [6, 6]);
      const keepKeys = new Set<string>();

      // Sync chapter district headers (grouped mode)
      const keepHeaders = new Set<string>();
      for (const h of headers) {
        keepHeaders.add(h.key);
        let hel = eng.mountedHeaders.get(h.key);
        if (!hel) {
          hel = document.createElement("div");
          hel.className = "fw-dist-head";
          hel.dataset.wallDistrict = h.key;
          const idxNum = String(layout.districts.findIndex((d) => d.key === h.key) + 1).padStart(2, "0");
          hel.innerHTML =
            `<div class="fw-dist-head-left">` +
            `<span class="fw-dist-idx">${idxNum}</span>` +
            `<h2 class="fw-dist-title">${escHtml(h.label)}</h2>` +
            (h.subLabel ? `<span class="fw-dist-sub">${escHtml(h.subLabel)}</span>` : "") +
            `</div>` +
            `<span class="fw-dist-n">${h.count} 帧</span>`;
          const hSide: "left" | "right" = eng.seamAnchorX != null && h.x + h.width * 0.5 < eng.seamAnchorX ? "left" : "right";
          (hSide === "left" ? headersLeftEl : headersRightEl).appendChild(hel);
          eng.mountedHeaders.set(h.key, hel);
        }
        hel.style.transform = `translate3d(${Math.round(h.x)}px, ${Math.round(h.y)}px, 0)`;
        hel.style.width = `${Math.round(h.width)}px`;
      }
      for (const [k, hel] of [...eng.mountedHeaders.entries()]) {
        if (!keepHeaders.has(k)) {
          hel.remove();
          eng.mountedHeaders.delete(k);
        }
      }

      // Sync virtualized cards into worldLeft / worldRight (no full-list sort; only sort newly entering cards)
      const baseX = eng.vw * 0.5 - eng.cam.x;
      const baseY = eng.vh * 0.5 - eng.cam.y;
      const rad = (eng.tiltDeg * Math.PI) / 180;
      const absCos = Math.abs(Math.cos(rad));
      const absSin = Math.abs(Math.sin(rad));
      const screenCenterX = eng.vw * 0.5;
      const screenCenterY = eng.vh * 0.5;
      const maxCenterDist = Math.hypot(eng.vw * 0.5, eng.vh * 0.5) || 1;
      const safeTop = eng.cachedSafeInsets.top;
      const safeBottom = eng.cachedSafeInsets.bottom;

      let nearestRec: CardRecord | null = null;
      let nearestDist = Infinity;
      let nextActiveSpec: AdaptiveExpandedSpec | null = null;

      interface PendingNewCard {
        c: (typeof cards)[number];
        side: "left" | "right";
        splitX: number;
        targetUx: number;
        targetUy: number;
        inViewport: boolean;
        inSafeCenter: boolean;
        dist: number;
        tx: number;
        ty: number;
        tw: number;
        th: number;
      }
      const pendingNew: PendingNewCard[] = [];

      for (const c of cards) {
        keepKeys.add(c.key);

        let targetX = c.x;
        let targetY = c.y;
        let targetW = c.w;
        let targetH = c.h;

        // Aspect-ratio adaptive large expansion centered on the card's 6x6 Bravais anchor
        if (c.expanded && c.item.kind === "photo") {
          const isEditOpen = Boolean(curGal.can_edit && (curEditMode || curInlineEdit === c.item.photo.rel));
          const spec = computeAdaptiveExpandedSpec({
            photo: c.item.photo,
            aspectOverride: measuredAspectRef.current.get(c.item.photo.rel),
            vw: eng.vw,
            vh: eng.vh,
            safeTop,
            safeBottom,
            tiltDeg: eng.tiltTargetDeg,
            editOpen: isEditOpen,
            frameStyle: curWmStyle,
          });
          nextActiveSpec = spec;
          targetX = c.x + (c.w - spec.cardW) * 0.5;
          targetY = c.y + (c.h - spec.cardH) * 0.5;
          targetW = spec.cardW;
          targetH = spec.cardH;
        }

        let rec = eng.mountedCards.get(c.key);
        if (rec && rec.entry.id !== c.item.id) {
          releaseCardEl(rec);
          eng.mountedCards.delete(c.key);
          rec = undefined;
        }

        const side: "left" | "right" = rec
          ? rec.side
          : eng.seamAnchorX != null && targetX + targetW * 0.5 < eng.seamAnchorX
            ? "left"
            : "right";
        const splitX = side === "left" ? offsets.left : offsets.right;
        const targetUx = baseX + splitX + targetX;
        const targetUy = baseY + targetY;
        const ucx = targetUx + targetW * 0.5;
        const ucy = targetUy + targetH * 0.5;
        const sp = Math.abs(eng.tiltDeg) >= 0.001 ? rotateAround(ucx, ucy, tilt, eng.tiltDeg) : { x: ucx, y: ucy };
        const halfW = (targetW * absCos + targetH * absSin) * 0.5;
        const halfH = (targetW * absSin + targetH * absCos) * 0.5;
        const inViewport = sp.x + halfW > 0 && sp.x - halfW < eng.vw && sp.y + halfH > 0 && sp.y - halfH < eng.vh;
        const dist = Math.hypot(sp.x - screenCenterX, sp.y - screenCenterY);

        if (!rec) {
          const inSafeCenter =
            sp.x > 60 && sp.x < eng.vw - 60 && sp.y > safeTop + 20 && sp.y < eng.vh - safeBottom - 20;
          pendingNew.push({
            c,
            side,
            splitX,
            targetUx,
            targetUy,
            inViewport,
            inSafeCenter,
            dist,
            tx: targetX,
            ty: targetY,
            tw: targetW,
            th: targetH,
          });
          continue;
        }

        rec.tx = targetX;
        rec.ty = targetY;
        rec.tw = targetW;
        rec.th = targetH;
        rec.area = c.area;
        if (snapSprings || reducedRef.current) {
          rec.sx.x = targetX;
          rec.sx.v = 0;
          rec.sy.x = targetY;
          rec.sy.v = 0;
          rec.sw.x = targetW;
          rec.sw.v = 0;
          rec.sh.x = targetH;
          rec.sh.v = 0;
          rec.el.classList.remove("fw-springing");
          applyCardRect(rec);
        }

        if (rec.expanded !== c.expanded) {
          rec.expanded = c.expanded;
          rec.el.classList.toggle("fw-expanded", c.expanded);
          rec.el.dataset.expanded = c.expanded ? "true" : "false";
          rec.el.setAttribute("aria-expanded", c.expanded ? "true" : "false");
        }
        rec.el.classList.toggle("fw-kb-focus", c.key === eng.kbKey);

        // Upgrade resting image fetch priority as cards enter the visible viewport
        if (inViewport) {
          const poster = rec.el.querySelector<HTMLImageElement>(".fw-stage > img.fw-poster");
          applyPosterPriority(poster, true);
          if (dist < nearestDist) {
            nearestDist = dist;
            nearestRec = rec;
          }
        }
      }

      // Sort ONLY newly mounted nodes by viewport proximity (center-first DOM order & network priority)
      if (pendingNew.length > 1) {
        pendingNew.sort((a, b) => {
          if (a.inSafeCenter !== b.inSafeCenter) return a.inSafeCenter ? -1 : 1;
          if (a.inViewport !== b.inViewport) return a.inViewport ? -1 : 1;
          return a.dist - b.dist;
        });
      }

      for (const item of pendingNew) {
        const { c, side, splitX, targetUx, targetUy, inViewport, dist, tx, ty, tw, th } = item;
        const { el, portalHost } = makeCardEl(c.key, c.item, inViewport);
        (side === "left" ? cardsLeftEl : cardsRightEl).appendChild(el);
        let startX = tx;
        let startY = ty;
        let startW = tw;
        let startH = th;

        if (flipContext && inViewport) {
          const listPrev = flipContext.prevById.get(c.item.id);
          let bestPrev: FlipContext["prevVisibleCards"][number] | null = null;
          let bestD = Infinity;
          if (listPrev) {
            for (const p of listPrev) {
              if (p.used) continue;
              const d = Math.hypot(p.ux - targetUx, p.uy - targetUy);
              if (d < bestD) {
                bestD = d;
                bestPrev = p;
              }
            }
          }
          if (bestPrev) {
            bestPrev.used = true;
            startX = bestPrev.ux - (baseX + splitX);
            startY = bestPrev.uy - baseY;
            startW = bestPrev.uw;
            startH = bestPrev.uh;
            const moved =
              Math.hypot(startX - tx, startY - ty) > 1 ||
              Math.abs(startW - tw) > 1 ||
              Math.abs(startH - th) > 1;
            if (moved) {
              el.classList.add("fw-flipping");
              flipContext.flippedCount++;
            }
          } else {
            const delayMs = Math.round(clamp(dist / maxCenterDist, 0, 1) * 140);
            el.style.setProperty("--fw-enter-delay", `${delayMs}ms`);
            el.classList.add("fw-entering");
            flipContext.enteredCount++;
          }
        }

        const rec: CardRecord = {
          key: c.key,
          blockKey: c.blockKey,
          slot: c.slot,
          side,
          entry: c.item,
          el,
          portalHost,
          sx: { x: startX, v: 0 },
          sy: { x: startY, v: 0 },
          sw: { x: startW, v: 0 },
          sh: { x: startH, v: 0 },
          tx,
          ty,
          tw,
          th,
          expanded: c.expanded,
          area: c.area,
        };
        if (c.expanded) {
          el.classList.add("fw-expanded");
          el.dataset.expanded = "true";
          el.setAttribute("aria-expanded", "true");
        }
        el.classList.toggle("fw-kb-focus", c.key === eng.kbKey);
        eng.mountedCards.set(c.key, rec);
        applyCardRect(rec);

        if (inViewport && dist < nearestDist) {
          nearestDist = dist;
          nearestRec = rec;
        }
      }

      // Sync React expandedSpec only when values actually changed
      if (nextActiveSpec) {
        const prev = eng.expandedSpec;
        const changed =
          !prev ||
          prev.layout !== nextActiveSpec.layout ||
          prev.cardW !== nextActiveSpec.cardW ||
          prev.cardH !== nextActiveSpec.cardH ||
          prev.imgW !== nextActiveSpec.imgW ||
          prev.imgH !== nextActiveSpec.imgH ||
          prev.compactFrame !== nextActiveSpec.compactFrame ||
          prev.compactBar !== nextActiveSpec.compactBar;
        if (changed) {
          eng.expandedSpec = nextActiveSpec;
          setExpandedSpec(nextActiveSpec);
        }
      } else if (!eng.expandedKey && eng.expandedSpec) {
        eng.expandedSpec = null;
        setExpandedSpec(null);
      }

      // Recycle cards that left overscan into the bounded DOM pool (keep expanded card mounted if active)
      for (const [k, rec] of [...eng.mountedCards.entries()]) {
        if (!keepKeys.has(k) && k !== eng.expandedKey) {
          releaseCardEl(rec);
          eng.mountedCards.delete(k);
        }
      }

      applyWorldAndSeamTransforms(seamGeo, offsets, tilt);

      // Update center focus shortcut badge in seam pillar only when target actually changes
      const focusTarget = (eng.expandedKey && eng.mountedCards.get(eng.expandedKey)) || nearestRec;
      if (!focusTarget) {
        if (eng.lastFocusSig !== "") {
          eng.lastFocusSig = "";
          setFocusBadge(null);
        }
      } else {
        const sig = `${focusTarget.key}|${focusTarget.entry.id}`;
        if (sig !== eng.lastFocusSig) {
          eng.lastFocusSig = sig;
          if (focusTarget.entry.kind === "month") {
            setFocusBadge({
              key: focusTarget.key,
              kind: "month",
              title: focusTarget.entry.album.label,
              dotColor: focusTarget.entry.album.coverItem.dominant_color || "var(--fw-accent)",
              ym: focusTarget.entry.album.ym,
            });
          } else {
            setFocusBadge({
              key: focusTarget.key,
              kind: "photo",
              title: photoDisplayTitle(focusTarget.entry.photo),
              dotColor: focusTarget.entry.photo.dominant_color || "var(--fw-accent)",
            });
          }
        }
      }
    };

    const kick = () => {
      if (eng.rafId || !eng.mounted) return;
      eng.lastTs = 0;
      eng.rafId = requestAnimationFrame(frame);
    };

    const frame = (ts: number) => {
      eng.rafId = 0;
      if (!eng.mounted) return;
      const dt = eng.lastTs ? Math.min((ts - eng.lastTs) / 1000, 0.05) : 1 / 60;
      eng.lastTs = ts;
      let dirty = false;
      let camMoved = false;

      // 0. Smooth -10deg / 0deg tilt & seam open/collapse animations
      if (eng.tiltAnim) {
        const p = clamp((ts - eng.tiltAnim.start) / eng.tiltAnim.dur, 0, 1);
        if (p >= 1 || reducedRef.current) {
          eng.tiltDeg = eng.tiltAnim.to;
          eng.tiltAnim = null;
        } else {
          eng.tiltDeg = eng.tiltAnim.from + (eng.tiltAnim.to - eng.tiltAnim.from) * TILT_EASE(p);
          dirty = true;
        }
        camMoved = true;
      }
      if (eng.seamOpenAnim) {
        const p = clamp((ts - eng.seamOpenAnim.start) / eng.seamOpenAnim.dur, 0, 1);
        if (p >= 1 || reducedRef.current) {
          eng.seamOpenW = eng.seamOpenAnim.to;
          eng.seamOpenAnim = null;
        } else {
          eng.seamOpenW = eng.seamOpenAnim.from + (eng.seamOpenAnim.to - eng.seamOpenAnim.from) * TILT_EASE(p);
          dirty = true;
        }
        camMoved = true;
      }

      // 1. Camera goal easing or inertial coasting
      if (eng.camGoal) {
        const dx = eng.camGoal.x - eng.cam.x;
        const dy = eng.camGoal.y - eng.cam.y;
        if (Math.hypot(dx, dy) < 0.6 || reducedRef.current) {
          eng.cam.x = eng.camGoal.x;
          eng.cam.y = eng.camGoal.y;
          eng.camGoal = null;
        } else {
          const t = 1 - Math.exp(-10 * dt);
          eng.cam.x += dx * t;
          eng.cam.y += dy * t;
          dirty = true;
        }
        camMoved = true;
      } else if (!eng.drag && (Math.abs(eng.cam.vx) > 0.02 || Math.abs(eng.cam.vy) > 0.02)) {
        if (reducedRef.current) {
          eng.cam.vx = 0;
          eng.cam.vy = 0;
        } else {
          eng.cam.x += eng.cam.vx * (dt * 1000);
          eng.cam.y += eng.cam.vy * (dt * 1000);
          const decay = Math.pow(0.91, dt * 60);
          eng.cam.vx *= decay;
          eng.cam.vy *= decay;
          if (Math.hypot(eng.cam.vx, eng.cam.vy) < 0.04) {
            eng.cam.vx = 0;
            eng.cam.vy = 0;
          } else {
            dirty = true;
          }
          camMoved = true;
        }
      }

      // 2. Soft rubber-band bounce for finite / grouped layouts
      if (eng.layout && eng.layout.bounds && !eng.drag) {
        const cl = clampCamera(eng.cam, eng.layout.bounds, eng.vw, eng.vh, getClampOpts());
        if (cl.clampedX || cl.clampedY) {
          if (reducedRef.current) {
            eng.cam.x = cl.x;
            eng.cam.y = cl.y;
            eng.cam.vx = 0;
            eng.cam.vy = 0;
          } else {
            const pull = 1 - Math.exp(-14 * dt);
            eng.cam.x += (cl.x - eng.cam.x) * pull;
            eng.cam.y += (cl.y - eng.cam.y) * pull;
            eng.cam.vx *= 0.72;
            eng.cam.vy *= 0.72;
            if (Math.hypot(cl.x - eng.cam.x, cl.y - eng.cam.y) > 0.5) dirty = true;
            else {
              eng.cam.x = cl.x;
              eng.cam.y = cl.y;
            }
          }
          camMoved = true;
        }
      }

      if (camMoved) syncViewport(false);

      // 3. Per-card critically damped spring animation (stiffness=300, damping=34, mass=1)
      let anySpringActive = false;
      for (const rec of eng.mountedCards.values()) {
        const need =
          Math.abs(rec.sx.x - rec.tx) > 0.01 ||
          Math.abs(rec.sy.x - rec.ty) > 0.01 ||
          Math.abs(rec.sw.x - rec.tw) > 0.01 ||
          Math.abs(rec.sh.x - rec.th) > 0.01 ||
          Math.abs(rec.sx.v) > 0.05 ||
          Math.abs(rec.sy.v) > 0.05 ||
          Math.abs(rec.sw.v) > 0.05 ||
          Math.abs(rec.sh.v) > 0.05;
        if (!need) {
          if (rec.el.classList.contains("fw-flipping")) rec.el.classList.remove("fw-flipping");
          if (rec.el.classList.contains("fw-springing")) rec.el.classList.remove("fw-springing");
          continue;
        }
        if (reducedRef.current) {
          rec.sx.x = rec.tx;
          rec.sx.v = 0;
          rec.sy.x = rec.ty;
          rec.sy.v = 0;
          rec.sw.x = rec.tw;
          rec.sw.v = 0;
          rec.sh.x = rec.th;
          rec.sh.v = 0;
          rec.el.classList.remove("fw-flipping", "fw-springing");
        } else {
          if (!rec.el.classList.contains("fw-springing")) rec.el.classList.add("fw-springing");
          const settled = stepRectSpring(
            { x: rec.sx, y: rec.sy, w: rec.sw, h: rec.sh },
            { x: rec.tx, y: rec.ty, w: rec.tw, h: rec.th },
            dt,
            SPRING_DEFAULT,
          );
          const nearFlipDone =
            !settled &&
            rec.el.classList.contains("fw-flipping") &&
            Math.hypot(rec.sx.x - rec.tx, rec.sy.x - rec.ty) < 0.6 &&
            Math.abs(rec.sw.x - rec.tw) < 0.6 &&
            Math.abs(rec.sh.x - rec.th) < 0.6 &&
            Math.hypot(rec.sx.v, rec.sy.v) < 10;
          if (nearFlipDone) {
            rec.sx.x = rec.tx;
            rec.sx.v = 0;
            rec.sy.x = rec.ty;
            rec.sy.v = 0;
            rec.sw.x = rec.tw;
            rec.sw.v = 0;
            rec.sh.x = rec.th;
            rec.sh.v = 0;
            rec.el.classList.remove("fw-flipping", "fw-springing");
          } else if (!settled) {
            anySpringActive = true;
          } else {
            rec.el.classList.remove("fw-flipping", "fw-springing");
          }
        }
        applyCardRect(rec);
      }

      if (dirty || anySpringActive) {
        eng.rafId = requestAnimationFrame(frame);
      }
    };

    const bringCardIntoSafeArea = (rec: CardRecord, overrideTiltDeg?: number) => {
      const insets = refreshSafeInsets();
      const goal = computeExpandedCamera({
        cardRect: { x: rec.tx, y: rec.ty, w: rec.tw, h: rec.th },
        side: rec.side,
        vw: eng.vw,
        vh: eng.vh,
        safeTop: insets.top,
        safeBottom: insets.bottom,
        seam: {
          enabled: !eng.seamUserCollapsed && eng.seamAnchorX != null,
          anchorX: eng.seamAnchorX,
          openWidth: eng.seamUserCollapsed ? 0 : getDesiredSeamW(),
          gapPx: eng.layout ? eng.layout.gapPx : 12,
          edge: BRAVAIS_SEAM.edgeMargin,
        },
        tiltDeg: overrideTiltDeg ?? eng.tiltTargetDeg,
        bounds: eng.layout ? eng.layout.bounds : null,
      });
      eng.expandedCamGoal = { x: goal.x, y: goal.y };
      if (Math.hypot(goal.x - eng.cam.x, goal.y - eng.cam.y) > 0.5) {
        if (reducedRef.current) {
          eng.cam.x = goal.x;
          eng.cam.y = goal.y;
          eng.cam.vx = 0;
          eng.cam.vy = 0;
          eng.camGoal = null;
          syncViewport(true);
        } else {
          eng.camGoal = { x: goal.x, y: goal.y };
        }
      }
    };

    const expandCard = (key: string) => {
      if (!eng.mounted || eng.expandedKey === key) return;
      const rec = eng.mountedCards.get(key);
      if (!rec || rec.entry.kind !== "photo" || !rec.portalHost) return;
      galleryPlayback.stopAll();
      clearWindowSelection();
      eng.expandedKey = key;
      eng.expandedRel = rec.entry.photo.rel;
      eng.kbKey = key;
      rootRef.current?.classList.add("fw-has-expanded");
      setExpandedPortal({ key, rel: rec.entry.photo.rel, hostEl: rec.portalHost });
      syncViewport(false, null, true);
      const updated = eng.mountedCards.get(key);
      if (updated) bringCardIntoSafeArea(updated);
      announce(`已展开 ${photoDisplayTitle(rec.entry.photo)}`);
      kick();
    };

    const collapseExpanded = () => {
      if (!eng.expandedKey) return;
      galleryPlayback.stopAll();
      eng.expandedKey = null;
      eng.expandedRel = null;
      eng.expandedSpec = null;
      eng.expandedCamGoal = null;
      rootRef.current?.classList.remove("fw-has-expanded");
      setExpandedPortal(null);
      setExpandedSpec(null);
      setInlineEditRel(null);
      syncViewport(false, null, true);
      announce("已收起照片卡片");
      kick();
    };

    const refreshExpandedGeometry = () => {
      if (!eng.mounted || !eng.expandedKey) return;
      syncViewport(false, null, true);
      const updated = eng.mountedCards.get(eng.expandedKey);
      if (updated) bringCardIntoSafeArea(updated);
      kick();
    };

    const setTilt = (deg: number, persist = true) => {
      const next = Number(deg) < -5 ? BRAVAIS_TILT_DEG.tilted : BRAVAIS_TILT_DEG.flat;
      if (persist) {
        try {
          sessionStorage.setItem(TILT_STORAGE_KEY, String(next));
        } catch {
          // ignore
        }
      }
      eng.tiltTargetDeg = next;
      setTiltTarget(next);
      if (reducedRef.current || Math.abs(eng.tiltDeg - next) < 0.01) {
        eng.tiltDeg = next;
        eng.tiltAnim = null;
      } else {
        eng.tiltAnim = { from: eng.tiltDeg, to: next, start: performance.now(), dur: TILT_DUR_MS };
      }
      if (eng.expandedKey) {
        const rec = eng.mountedCards.get(eng.expandedKey);
        if (rec) bringCardIntoSafeArea(rec, next);
      }
      syncViewport(false);
      kick();
      announce(next === 0 ? "已切换至 0° 水平视角" : "已切换至 -10° 倾斜视角");
    };

    const setSeamCollapsed = (collapsed: boolean) => {
      const next = Boolean(collapsed);
      if (eng.seamUserCollapsed === next) return;
      eng.seamUserCollapsed = next;
      const targetW = next ? 0 : getDesiredSeamW();
      if (reducedRef.current || Math.abs(eng.seamOpenW - targetW) < 0.5) {
        eng.seamOpenW = targetW;
        eng.seamOpenAnim = null;
      } else {
        eng.seamOpenAnim = { from: eng.seamOpenW, to: targetW, start: performance.now(), dur: SEAM_ANIM_MS };
      }
      if (eng.expandedKey) {
        const rec = eng.mountedCards.get(eng.expandedKey);
        if (rec) bringCardIntoSafeArea(rec);
      }
      syncViewport(false);
      kick();
      announce(next ? "已收起中间导览柱" : "已展开中间导览柱");
    };

    const recallSeam = () => {
      if (!eng.layout) return;
      const desiredW = getDesiredSeamW();
      const prevVisibleW = Math.max(0, eng.lastSeamState.width || 0);
      const recalled = computeInPlaceSeamRecall({
        camX: eng.cam.x,
        camY: eng.cam.y,
        vw: eng.vw,
        blockPxW: eng.layout.blockPxW,
        blockGapPx: eng.layout.blockGapPx,
        openWidth: desiredW,
        edge: BRAVAIS_SEAM.edgeMargin,
        mode: eng.layout.mode,
        seamCandidates: eng.layout.seamCandidates,
      });
      eng.seamUserCollapsed = false;
      reassignSeamAnchor(recalled.anchorX);

      const goal = { x: recalled.camX, y: recalled.camY };
      if (eng.expandedKey) eng.expandedCamGoal = { ...goal };
      eng.cam.vx = 0;
      eng.cam.vy = 0;

      if (reducedRef.current) {
        eng.seamOpenW = desiredW;
        eng.seamOpenAnim = null;
        eng.cam.x = goal.x;
        eng.cam.y = goal.y;
        eng.camGoal = null;
        syncViewport(true);
      } else {
        if (Math.abs(prevVisibleW - desiredW) > 1) {
          eng.seamOpenW = prevVisibleW;
          eng.seamOpenAnim = { from: prevVisibleW, to: desiredW, start: performance.now(), dur: SEAM_ANIM_MS };
        } else {
          eng.seamOpenW = desiredW;
          eng.seamOpenAnim = null;
        }
        eng.camGoal = Math.hypot(goal.x - eng.cam.x, goal.y - eng.cam.y) > 0.5 ? goal : null;
        syncViewport(false);
        kick();
      }
      announce("已在当前位置呼出中间导览柱");
    };

    const syncSeamWidth = (ensureVisible = false) => {
      if (!eng.mounted || !eng.layout) return;
      const desiredW = getDesiredSeamW();
      if (ensureVisible) {
        const seamOffscreen =
          eng.seamUserCollapsed ||
          !eng.lastSeamState.visible ||
          eng.lastSeamState.collapsed ||
          eng.lastSeamState.width < 24;
        if (seamOffscreen) {
          recallSeam();
          return;
        }
      }
      if (eng.seamUserCollapsed) return;
      if (reducedRef.current || Math.abs(eng.seamOpenW - desiredW) < 0.5) {
        eng.seamOpenW = desiredW;
        eng.seamOpenAnim = null;
      } else {
        eng.seamOpenAnim = { from: eng.seamOpenW, to: desiredW, start: performance.now(), dur: SEAM_ANIM_MS };
      }
      if (eng.expandedKey) {
        const rec = eng.mountedCards.get(eng.expandedKey);
        if (rec) bringCardIntoSafeArea(rec);
      }
      syncViewport(false, null, true);
      kick();
    };

    const goHome = () => {
      if (!eng.layout) return;
      const desiredW = getDesiredSeamW();
      const prevVisibleW = Math.max(0, eng.lastSeamState.width || 0);
      const initialAnchor = eng.layout.seamAnchorX ?? null;
      eng.seamUserCollapsed = false;
      if (eng.expandedKey) collapseExpanded();
      reassignSeamAnchor(initialAnchor);
      const rest = computeRestCamera();
      eng.cam.vx = 0;
      eng.cam.vy = 0;
      if (reducedRef.current) {
        eng.seamOpenW = desiredW;
        eng.seamOpenAnim = null;
        eng.cam.x = rest.x;
        eng.cam.y = rest.y;
        eng.camGoal = null;
        syncViewport(true);
      } else {
        if (Math.abs(prevVisibleW - desiredW) > 1) {
          eng.seamOpenW = prevVisibleW;
          eng.seamOpenAnim = { from: prevVisibleW, to: desiredW, start: performance.now(), dur: SEAM_ANIM_MS };
        } else {
          eng.seamOpenW = desiredW;
          eng.seamOpenAnim = null;
        }
        eng.camGoal = { x: rest.x, y: rest.y };
        syncViewport(false);
        kick();
      }
      announce("已归位");
    };

    const rebuildLayout = (resetCam: boolean, opts?: { animate?: boolean }) => {
      if (!eng.mounted) return;
      const wantAnimate = opts?.animate !== false && Boolean(eng.layout) && !reducedRef.current;
      const prevWasMonth = eng.lastBuiltWasMonth;
      const prevCount = eng.lastBuiltCount;
      const prevTilt = { deg: eng.tiltDeg, pivotX: eng.vw * 0.5, pivotY: eng.vh * 0.5 };
      const prevVisibleCards: FlipContext["prevVisibleCards"] = [];

      cleanupTransitions();

      if (wantAnimate && eng.layout) {
        const prevSeamW = eng.seamAnchorX != null ? eng.seamOpenW : 0;
        const prevSeamGeo =
          eng.seamAnchorX != null
            ? getSeamGeometry({
                anchorX: eng.seamAnchorX,
                cameraX: eng.cam.x,
                openWidth: prevSeamW,
                vw: eng.vw,
                edge: BRAVAIS_SEAM.edgeMargin,
              })
            : { screenX: eng.vw * 0.5, width: 0, visible: false, collapsed: false, side: "left" as const };
        const prevOffsets = getSeamSplitOffsets(prevSeamGeo.width, eng.layout.gapPx);
        const prevBaseX = eng.vw * 0.5 - eng.cam.x;
        const prevBaseY = eng.vh * 0.5 - eng.cam.y;
        const rad = (eng.tiltDeg * Math.PI) / 180;
        const absCos = Math.abs(Math.cos(rad));
        const absSin = Math.abs(Math.sin(rad));

        for (const rec of eng.mountedCards.values()) {
          const splitX = rec.side === "left" ? prevOffsets.left : prevOffsets.right;
          const ux = prevBaseX + splitX + rec.sx.x;
          const uy = prevBaseY + rec.sy.x;
          const uw = rec.sw.x;
          const uh = rec.sh.x;
          const ucx = ux + uw * 0.5;
          const ucy = uy + uh * 0.5;
          const sp = Math.abs(eng.tiltDeg) >= 0.001 ? rotateAround(ucx, ucy, prevTilt, eng.tiltDeg) : { x: ucx, y: ucy };
          const halfW = (uw * absCos + uh * absSin) * 0.5;
          const halfH = (uw * absSin + uh * absCos) * 0.5;
          const pad = 80;
          if (sp.x + halfW > -pad && sp.x - halfW < eng.vw + pad && sp.y + halfH > -pad && sp.y - halfH < eng.vh + pad) {
            prevVisibleCards.push({ itemId: rec.entry.id, ux, uy, uw, uh, el: rec.el, used: false });
          }
        }
      }

      const r = vpEl.getBoundingClientRect();
      if (r.width > 80 && r.height > 80) {
        eng.vw = r.width;
        eng.vh = r.height;
      }
      refreshSafeInsets();
      eng.cellPx = computeCellPx(eng.vw, eng.vh);

      const { grouping: curGrouping, activeEntries: list, isNarrowFiltered: narrow } = latestRef.current;
      const monthMode = curGrouping === "months";
      const nextCount = list.length;
      const isCrossMorph = wantAnimate && (prevWasMonth !== monthMode || prevCount === 0 || nextCount === 0);

      eng.layout = createFoliaLayout<WallEntry>(list, {
        mode: monthMode ? "continuous" : curGrouping,
        minInfiniteItems: monthMode || narrow ? 24 : 6,
        cellPx: eng.cellPx,
        gapPx: 12,
        getGroup: (entry) => (entry.kind === "photo" ? entry.photo.chapter || "未分类" : entry.album.label),
        getGroupMeta: (groupKey, groupItems) => {
          const photos = groupItems.filter((e): e is Extract<WallEntry, { kind: "photo" }> => e.kind === "photo").map((e) => e.photo);
          return { label: groupKey, subLabel: computeDateSpan(photos) };
        },
      });
      eng.lastBuiltWasMonth = monthMode;
      eng.lastBuiltCount = nextCount;
      eng.seamAnchorX = eng.layout.seamAnchorX ?? null;

      if (resetCam || !eng.layout.infinite) {
        const rest = computeRestCamera();
        eng.cam.x = rest.x;
        eng.cam.y = rest.y;
        eng.cam.vx = 0;
        eng.cam.vy = 0;
        eng.camGoal = null;
        eng.expandedCamGoal = null;
      }
      if (resetCam || wantAnimate) {
        eng.expandedKey = null;
        eng.expandedRel = null;
        eng.expandedCamGoal = null;
        eng.kbKey = null;
        rootRef.current?.classList.remove("fw-has-expanded");
        setExpandedPortal(null);
      }

      let flipContext: FlipContext | null = null;
      if (wantAnimate && !isCrossMorph && prevVisibleCards.length > 0) {
        const prevById = new Map<string, FlipContext["prevVisibleCards"]>();
        for (const p of prevVisibleCards) {
          const arr = prevById.get(p.itemId);
          if (arr) arr.push(p);
          else prevById.set(p.itemId, [p]);
        }
        flipContext = { prevById, prevVisibleCards, flippedCount: 0, enteredCount: 0 };
      }

      const ghostTiltTransform =
        Math.abs(prevTilt.deg) >= 0.001 ? `rotate(${Number(prevTilt.deg).toFixed(4)}deg)` : "none";

      if (wantAnimate && isCrossMorph && prevVisibleCards.length > 0) {
        ghostLayerEl.style.transform = ghostTiltTransform;
        const cap = Math.min(prevVisibleCards.length, 28);
        for (let i = 0; i < cap; i++) {
          const p = prevVisibleCards[i];
          p.el.classList.remove("fw-expanded", "fw-kb-focus", "fw-entering", "fw-flipping", "fw-springing");
          p.el.classList.add("fw-ghost");
          delete p.el.dataset.wallCard;
          delete p.el.dataset.monthCard;
          delete p.el.dataset.key;
          p.el.style.transform = `translate3d(${p.ux.toFixed(2)}px, ${p.uy.toFixed(2)}px, 0)`;
          p.el.style.width = `${Math.max(24, p.uw).toFixed(2)}px`;
          p.el.style.height = `${Math.max(24, p.uh).toFixed(2)}px`;
          ghostLayerEl.appendChild(p.el);
        }
        for (const rec of eng.mountedCards.values()) {
          if (rec.el.parentNode !== ghostLayerEl) rec.el.remove();
        }
        eng.mountedCards.clear();
        for (const hel of eng.mountedHeaders.values()) hel.remove();
        eng.mountedHeaders.clear();
        eng.photoPoolByRel.clear();
        eng.hasTopologySynced = false;
      } else if (wantAnimate && flipContext) {
        for (const rec of eng.mountedCards.values()) rec.el.remove();
        eng.mountedCards.clear();
        for (const hel of eng.mountedHeaders.values()) hel.remove();
        eng.mountedHeaders.clear();
        eng.photoPoolByRel.clear();
        eng.hasTopologySynced = false;
      } else if (resetCam) {
        clearMountedNodes();
      } else {
        eng.hasTopologySynced = false;
      }

      syncViewport(!wantAnimate, flipContext, true);

      if (wantAnimate) {
        if (isCrossMorph) {
          if (ghostLayerEl.children.length > 0) {
            ghostLayerEl.classList.add("fw-depth-out");
            eng.transitionGhostTimer = window.setTimeout(() => {
              eng.transitionGhostTimer = 0;
              ghostLayerEl.classList.remove("fw-depth-out");
              ghostLayerEl.innerHTML = "";
            }, 155);
          }
          const targetIn = nextCount === 0 ? emptyRef.current : stageWrapEl;
          if (targetIn) {
            targetIn.classList.add("fw-depth-in");
            eng.transitionDepthTimer = window.setTimeout(() => {
              eng.transitionDepthTimer = 0;
              stageWrapEl.classList.remove("fw-depth-in");
              emptyRef.current?.classList.remove("fw-depth-in");
            }, 300);
          }
        } else if (flipContext) {
          let exitCount = 0;
          ghostLayerEl.style.transform = ghostTiltTransform;
          for (const p of flipContext.prevVisibleCards) {
            if (p.used || exitCount >= 24) continue;
            p.el.classList.remove("fw-expanded", "fw-kb-focus", "fw-entering", "fw-flipping", "fw-springing");
            p.el.classList.add("fw-ghost", "fw-exiting");
            delete p.el.dataset.wallCard;
            delete p.el.dataset.monthCard;
            delete p.el.dataset.key;
            p.el.style.transform = `translate3d(${p.ux.toFixed(2)}px, ${p.uy.toFixed(2)}px, 0)`;
            p.el.style.width = `${Math.max(24, p.uw).toFixed(2)}px`;
            p.el.style.height = `${Math.max(24, p.uh).toFixed(2)}px`;
            ghostLayerEl.appendChild(p.el);
            exitCount++;
          }
          if (exitCount > 0) {
            eng.transitionGhostTimer = window.setTimeout(() => {
              eng.transitionGhostTimer = 0;
              ghostLayerEl.innerHTML = "";
            }, 195);
          }
          if (flipContext.enteredCount > 0) {
            eng.transitionEnterTimer = window.setTimeout(() => {
              eng.transitionEnterTimer = 0;
              for (const rec of eng.mountedCards.values()) {
                rec.el.classList.remove("fw-entering");
                rec.el.style.removeProperty("--fw-enter-delay");
              }
            }, 390);
          }
        }
      }

      kick();
    };

    const updateItemsInPlace = (items: PublicPhotoItem[]) => {
      const byRel = new Map(items.map((p) => [p.rel, p]));
      for (const rec of eng.mountedCards.values()) {
        if (rec.entry.kind === "photo") {
          const fresh = byRel.get(rec.entry.photo.rel);
          if (fresh && fresh !== rec.entry.photo) {
            rec.entry = { kind: "photo", id: fresh.rel, photo: fresh };
            renderCardRestingContent(rec.el, rec.entry);
          }
        }
      }
      // Keep layout's internal items array updated as well
      if (eng.layout) {
        eng.layout.items = eng.layout.items.map((e) => {
          if (e.kind === "photo") {
            const fresh = byRel.get(e.photo.rel);
            return fresh ? { kind: "photo", id: fresh.rel, photo: fresh } : e;
          }
          return e;
        });
      }
    };

    /**
     * Passively moves the camera to bring `rel` into view without expanding any card,
     * opening any drawer, or requesting any media stream. Used when restoring position on view switch.
     */
    const panToPhotoByRel = (rel: string): boolean => {
      if (!eng.mounted || !eng.layout) return false;
      const idx = eng.layout.items.findIndex((e) => e.kind === "photo" && e.photo.rel === rel);
      if (idx < 0) return false;

      // Keep the resting camera intact for item 0 so wall -> deck -> wall lands identically to initial load.
      if (idx === 0) {
        const firstDomEl = vpEl.querySelector<HTMLElement>(`[data-wall-card="${CSS.escape(rel)}"]`);
        if (firstDomEl && firstDomEl.dataset.key && eng.mountedCards.has(firstDomEl.dataset.key)) {
          return true;
        }
      }

      const centerOnMountedKey = (key: string): boolean => {
        const rec = eng.mountedCards.get(key);
        if (!rec || !eng.layout) return false;
        let nextX = rec.tx + rec.tw * 0.5;
        let nextY = rec.ty + rec.th * 0.5;
        if (eng.layout.bounds) {
          const cl = clampCamera({ x: nextX, y: nextY }, eng.layout.bounds, eng.vw, eng.vh, getClampOpts());
          nextX = cl.x;
          nextY = cl.y;
        }
        eng.cam.x = nextX;
        eng.cam.y = nextY;
        eng.cam.vx = 0;
        eng.cam.vy = 0;
        eng.camGoal = null;
        syncViewport(true);
        return true;
      };

      const existingEl = vpEl.querySelector<HTMLElement>(`[data-wall-card="${CSS.escape(rel)}"]`);
      if (existingEl && existingEl.dataset.key && eng.mountedCards.has(existingEl.dataset.key)) {
        return centerOnMountedKey(existingEl.dataset.key);
      }

      if (eng.layout.mode === "continuous") {
        const targetBlockIdx = Math.floor(idx / CARDS_PER_BLOCK);
        let foundBx = 0;
        let foundBy = 0;
        const maxRing = Math.ceil(Math.sqrt(targetBlockIdx + 1)) + 1;
        outer: for (let by = -maxRing; by <= maxRing; by++) {
          for (let bx = -maxRing; bx <= maxRing; bx++) {
            if (spiralIndex(bx, by) === targetBlockIdx) {
              foundBx = bx;
              foundBy = by;
              break outer;
            }
          }
        }
        eng.cam.x = foundBx * eng.layout.blockPxW + BLOCK_W * eng.layout.cellPx * 0.5;
        eng.cam.y = foundBy * eng.layout.blockPxH + BLOCK_H * eng.layout.cellPx * 0.5;
        eng.cam.vx = 0;
        eng.cam.vy = 0;
        eng.camGoal = null;
        syncViewport(true);
        const key = `c:${foundBx},${foundBy}:${idx % CARDS_PER_BLOCK}`;
        if (eng.mountedCards.has(key)) {
          return centerOnMountedKey(key);
        }
      } else if (eng.layout.mode === "grouped") {
        const targetItem = eng.layout.items[idx];
        const chKey = targetItem.kind === "photo" ? targetItem.photo.chapter || "未分类" : "";
        const dist = eng.layout.districts.find((d) => d.key === chKey);
        if (dist) {
          eng.cam.x = dist.centerX;
          eng.cam.y = dist.centerY;
          eng.cam.vx = 0;
          eng.cam.vy = 0;
          eng.camGoal = null;
          syncViewport(true);
        }
      } else {
        const blkIdx = Math.floor(idx / CARDS_PER_BLOCK);
        eng.cam.x = blkIdx * eng.layout.blockPxW + BLOCK_W * eng.layout.cellPx * 0.5;
        eng.cam.y = BLOCK_H * eng.layout.cellPx * 0.5;
        eng.cam.vx = 0;
        eng.cam.vy = 0;
        eng.camGoal = null;
        syncViewport(true);
      }

      const afterEl = vpEl.querySelector<HTMLElement>(`[data-wall-card="${CSS.escape(rel)}"]`);
      if (afterEl && afterEl.dataset.key && eng.mountedCards.has(afterEl.dataset.key)) {
        return centerOnMountedKey(afterEl.dataset.key);
      }
      return false;
    };

    const focusPhotoByRel = (rel: string, opts?: { keepSeamVisible?: boolean }): boolean => {
      if (!eng.mounted || !eng.layout) return false;
      const keepSeamVisible = Boolean(opts?.keepSeamVisible);
      const ensureSeamOnScreenNearExpanded = (key: string) => {
        if (!keepSeamVisible || !eng.layout || eng.seamUserCollapsed) return;
        const desiredW = getDesiredSeamW();
        const camX = eng.camGoal?.x ?? eng.cam.x;
        const geo =
          eng.seamAnchorX != null
            ? getSeamGeometry({
                anchorX: eng.seamAnchorX,
                cameraX: camX,
                openWidth: desiredW,
                vw: eng.vw,
                edge: BRAVAIS_SEAM.edgeMargin,
              })
            : null;
        if (!geo || !geo.visible || geo.collapsed || geo.width < desiredW * 0.7) {
          const recalled = computeInPlaceSeamRecall({
            camX,
            camY: eng.camGoal?.y ?? eng.cam.y,
            vw: eng.vw,
            blockPxW: eng.layout.blockPxW,
            blockGapPx: eng.layout.blockGapPx,
            openWidth: desiredW,
            edge: BRAVAIS_SEAM.edgeMargin,
            mode: eng.layout.mode,
            seamCandidates: eng.layout.seamCandidates,
          });
          reassignSeamAnchor(recalled.anchorX);
          eng.seamOpenW = desiredW;
          eng.seamOpenAnim = null;
          const rec = eng.mountedCards.get(key);
          if (rec) bringCardIntoSafeArea(rec);
          syncViewport(false, null, true);
          kick();
        }
      };

      // 1. Prefer the first mounted card in DOM order (matches `document.querySelector('[data-wall-card="..."]')`)
      const firstDomEl = vpEl.querySelector<HTMLElement>(`[data-wall-card="${CSS.escape(rel)}"]`);
      if (firstDomEl && firstDomEl.dataset.key && eng.mountedCards.has(firstDomEl.dataset.key)) {
        expandCard(firstDomEl.dataset.key);
        ensureSeamOnScreenNearExpanded(firstDomEl.dataset.key);
        return true;
      }

      // 2. Otherwise locate its block in layout, move camera there, mount it, then expand
      const idx = eng.layout.items.findIndex((e) => e.kind === "photo" && e.photo.rel === rel);
      if (idx < 0) return false;

      if (eng.layout.mode === "continuous") {
        const targetBlockIdx = Math.floor(idx / CARDS_PER_BLOCK);
        // Find (bx, by) with spiralIndex(bx, by) === targetBlockIdx
        let foundBx = 0;
        let foundBy = 0;
        const maxRing = Math.ceil(Math.sqrt(targetBlockIdx + 1)) + 1;
        outer: for (let by = -maxRing; by <= maxRing; by++) {
          for (let bx = -maxRing; bx <= maxRing; bx++) {
            if (spiralIndex(bx, by) === targetBlockIdx) {
              foundBx = bx;
              foundBy = by;
              break outer;
            }
          }
        }
        eng.cam.x = foundBx * eng.layout.blockPxW + BLOCK_W * eng.layout.cellPx * 0.5;
        eng.cam.y = foundBy * eng.layout.blockPxH + BLOCK_H * eng.layout.cellPx * 0.5;
        eng.cam.vx = 0;
        eng.cam.vy = 0;
        eng.camGoal = null;
        if (keepSeamVisible && !eng.seamUserCollapsed) {
          const recalled = computeInPlaceSeamRecall({
            camX: eng.cam.x,
            camY: eng.cam.y,
            vw: eng.vw,
            blockPxW: eng.layout.blockPxW,
            blockGapPx: eng.layout.blockGapPx,
            openWidth: getDesiredSeamW(),
            edge: BRAVAIS_SEAM.edgeMargin,
            mode: eng.layout.mode,
            seamCandidates: eng.layout.seamCandidates,
          });
          reassignSeamAnchor(recalled.anchorX);
        }
        syncViewport(true);
        const key = `c:${foundBx},${foundBy}:${idx % CARDS_PER_BLOCK}`;
        if (eng.mountedCards.has(key)) {
          expandCard(key);
          ensureSeamOnScreenNearExpanded(key);
          return true;
        }
      } else if (eng.layout.mode === "grouped") {
        const targetItem = eng.layout.items[idx];
        const chKey = targetItem.kind === "photo" ? targetItem.photo.chapter || "未分类" : "";
        const dist = eng.layout.districts.find((d) => d.key === chKey);
        if (dist) {
          eng.cam.x = dist.centerX;
          eng.cam.y = dist.centerY;
          eng.cam.vx = 0;
          eng.cam.vy = 0;
          eng.camGoal = null;
          syncViewport(true);
        }
      } else {
        const blkIdx = Math.floor(idx / CARDS_PER_BLOCK);
        eng.cam.x = blkIdx * eng.layout.blockPxW + BLOCK_W * eng.layout.cellPx * 0.5;
        eng.cam.y = BLOCK_H * eng.layout.cellPx * 0.5;
        eng.cam.vx = 0;
        eng.cam.vy = 0;
        eng.camGoal = null;
        syncViewport(true);
      }

      const afterEl = vpEl.querySelector<HTMLElement>(`[data-wall-card="${CSS.escape(rel)}"]`);
      if (afterEl && afterEl.dataset.key && eng.mountedCards.has(afterEl.dataset.key)) {
        expandCard(afterEl.dataset.key);
        ensureSeamOnScreenNearExpanded(afterEl.dataset.key);
        return true;
      }
      return false;
    };

    const handleSeamFocusClick = () => {
      const targetKey = eng.lastFocusSig.split("|")[0];
      const rec = targetKey ? eng.mountedCards.get(targetKey) : undefined;
      if (!rec) return;
      if (rec.entry.kind === "month") {
        latestRef.current.onEnterMonthCover(rec.entry.album.ym);
      } else if (eng.expandedKey === rec.key) {
        latestRef.current.onOpenLightbox(rec.entry.photo.rel);
      } else {
        expandCard(rec.key);
      }
    };

    engineApiRef.current = {
      setTilt,
      setSeamCollapsed,
      syncSeamWidth,
      recallSeam,
      goHome,
      expandCard,
      collapseExpanded,
      panToPhotoByRel,
      focusPhotoByRel,
      handleSeamFocusClick,
      rebuildLayout,
      updateItemsInPlace,
      refreshExpandedGeometry,
    };

    // ---- Pointer, Wheel & Keyboard Handlers ----
    const onSelectStart = (e: Event) => {
      if (!isSelectableTarget(e.target)) e.preventDefault();
    };

    const onPointerDown = (e: PointerEvent) => {
      if (!eng.mounted) return;
      if (e.button !== 0 && e.button !== 1) return;
      const t = e.target as HTMLElement | null;
      if (t?.closest(".fw-dock, .fw-empty, .fw-bar, .fw-seam, .fw-seam-tab, .fw-tilt-pill, [data-gallery-media-player]")) return;
      if (e.button === 0 && t?.closest(".dh-wall-selectable, button, a, input, textarea, select")) return;
      if (!isEditableTarget(t)) clearWindowSelection();
      if (e.button === 1) e.preventDefault();
      eng.camGoal = null;
      eng.cam.vx = 0;
      eng.cam.vy = 0;
      eng.drag = {
        id: e.pointerId,
        button: e.button,
        startX: e.clientX,
        startY: e.clientY,
        lastX: e.clientX,
        lastY: e.clientY,
        lastT: performance.now(),
        moved: false,
        captured: false,
      };
    };

    const onMouseDown = (e: MouseEvent) => {
      if (eng.mounted && e.button === 1 && !(e.target as HTMLElement | null)?.closest(".fw-dock")) {
        e.preventDefault();
      }
    };

    const onAuxClick = (e: MouseEvent) => {
      if (eng.mounted && e.button === 1) e.preventDefault();
    };

    const onPointerMove = (e: PointerEvent) => {
      const drag = eng.drag;
      if (!drag || e.pointerId !== drag.id) return;
      const dxTotal = e.clientX - drag.startX;
      const dyTotal = e.clientY - drag.startY;
      if (!drag.moved) {
        if (Math.hypot(dxTotal, dyTotal) < DRAG_THRESHOLD) return;
        drag.moved = true;
        clearWindowSelection();
        vpEl.classList.add("fw-dragging");
        if (!drag.captured) {
          try {
            vpEl.setPointerCapture(e.pointerId);
            drag.captured = true;
          } catch {
            // ignore
          }
        }
      }
      const rawDx = e.clientX - drag.lastX;
      const rawDy = e.clientY - drag.lastY;
      const wDelta = rotateScreenDelta(rawDx, rawDy, eng.tiltDeg);
      const now = performance.now();
      const dt = Math.max(4, now - drag.lastT);
      let scale = 1;
      if (eng.layout && eng.layout.bounds) {
        const cl = clampCamera(eng.cam, eng.layout.bounds, eng.vw, eng.vh, getClampOpts());
        if (cl.clampedX || cl.clampedY) scale = 0.35;
      }
      eng.cam.x -= wDelta.x * scale;
      eng.cam.y -= wDelta.y * scale;
      const ivx = (-wDelta.x * scale) / dt;
      const ivy = (-wDelta.y * scale) / dt;
      eng.cam.vx = eng.cam.vx * 0.65 + ivx * 0.35;
      eng.cam.vy = eng.cam.vy * 0.65 + ivy * 0.35;
      drag.lastX = e.clientX;
      drag.lastY = e.clientY;
      drag.lastT = now;
      syncViewport(false);
    };

    const endDrag = (e: PointerEvent) => {
      const drag = eng.drag;
      if (!drag || e.pointerId !== drag.id) return;
      const wasMoved = drag.moved;
      if (drag.captured) {
        try {
          vpEl.releasePointerCapture(drag.id);
        } catch {
          // ignore
        }
      }
      eng.drag = null;
      vpEl.classList.remove("fw-dragging");
      if (wasMoved) {
        clearWindowSelection();
        eng.suppressClickUntil = performance.now() + 180;
        if (reducedRef.current) {
          eng.cam.vx = 0;
          eng.cam.vy = 0;
        } else {
          kick();
        }
      }
    };

    const onWheel = (e: WheelEvent) => {
      if (!eng.mounted) return;
      const t = e.target as HTMLElement | null;
      if (t?.closest(".fw-dock, .fw-tilt-pill, .fw-seam")) return;
      if (document.querySelector("[data-gallery-lightbox], [data-similar-panel], [data-gallery-search-panel]")) return;
      // Allow native scrolling inside expanded narrative / edit pane when it overflows
      const scrollable = t?.closest<HTMLElement>("[data-wall-scroll]");
      if (scrollable && scrollable.scrollHeight > scrollable.clientHeight + 2) return;

      e.preventDefault();
      eng.camGoal = null;
      const mult = e.deltaMode === 1 ? 28 : e.deltaMode === 2 ? eng.vh * 0.8 : 1;
      const rawDx = (e.deltaX || 0) * mult;
      const rawDy = (e.deltaY || 0) * mult;
      const wDelta = rotateScreenDelta(rawDx, rawDy, eng.tiltDeg);
      let scale = 1;
      if (eng.layout && eng.layout.bounds) {
        const cl = clampCamera(eng.cam, eng.layout.bounds, eng.vw, eng.vh, getClampOpts());
        if (cl.clampedX || cl.clampedY) scale = 0.4;
      }
      eng.cam.x += wDelta.x * scale;
      eng.cam.y += wDelta.y * scale;
      if (!reducedRef.current) {
        eng.cam.vx = clamp(eng.cam.vx * 0.5 + wDelta.x * scale * 0.012, -2.5, 2.5);
        eng.cam.vy = clamp(eng.cam.vy * 0.5 + wDelta.y * scale * 0.012, -2.5, 2.5);
      }
      syncViewport(false);
      kick();
    };

    const onStageClick = (e: MouseEvent) => {
      if (!eng.mounted) return;
      if (performance.now() < eng.suppressClickUntil) return;
      const t = e.target as HTMLElement | null;
      if (t?.closest(".fw-dock, .fw-seam, .fw-seam-tab, .fw-tilt-pill, .fw-empty, [data-gallery-media-player]")) return;
      if (t?.closest(".fw-bar, .fw-exp-narrative, a, button, input, textarea, select")) return;

      const cardEl = t?.closest<HTMLElement>(".fw-card");
      if (!cardEl) {
        collapseExpanded();
        return;
      }
      const key = cardEl.dataset.key;
      if (!key) return;
      const rec = eng.mountedCards.get(key);
      if (!rec) return;
      if (rec.entry.kind === "month") {
        latestRef.current.onEnterMonthCover(rec.entry.album.ym);
        return;
      }
      if (eng.expandedKey === key) return;
      expandCard(key);
    };

    const findDirectionalNeighbor = (dir: "left" | "right" | "up" | "down"): CardRecord | null => {
      const list = [...eng.mountedCards.values()];
      if (!list.length) return null;
      const cur = eng.kbKey ? eng.mountedCards.get(eng.kbKey) : null;
      if (!cur) {
        let best: CardRecord | null = null;
        let bestD = Infinity;
        for (const r of list) {
          const d = Math.hypot(r.tx + r.tw * 0.5 - eng.cam.x, r.ty + r.th * 0.5 - eng.cam.y);
          if (d < bestD) {
            bestD = d;
            best = r;
          }
        }
        return best;
      }
      const cx = cur.tx + cur.tw * 0.5;
      const cy = cur.ty + cur.th * 0.5;
      const sVx = dir === "left" ? -1 : dir === "right" ? 1 : 0;
      const sVy = dir === "up" ? -1 : dir === "down" ? 1 : 0;
      const wv = rotateScreenDelta(sVx, sVy, eng.tiltDeg);
      let best: CardRecord | null = null;
      let bestScore = Infinity;
      for (const r of list) {
        if (r.key === cur.key) continue;
        const dx = r.tx + r.tw * 0.5 - cx;
        const dy = r.ty + r.th * 0.5 - cy;
        const along = dx * wv.x + dy * wv.y;
        if (along <= 16) continue;
        const perp = Math.abs(dx * wv.y - dy * wv.x);
        const score = along + perp * 2.2;
        if (score < bestScore) {
          bestScore = score;
          best = r;
        }
      }
      return best || cur;
    };

    const onKeyDown = (e: KeyboardEvent) => {
      if (!eng.mounted) return;
      if (document.querySelector("[data-gallery-lightbox], [data-similar-panel], [data-gallery-search-panel]")) return;
      if (e.altKey || e.metaKey || e.ctrlKey) return;
      const t = e.target as HTMLElement | null;
      if (t?.closest('input, textarea, select, [contenteditable=""], [contenteditable="true"]')) return;

      if (e.key === "Escape") {
        if (document.fullscreenElement) return;
        if (eng.expandedKey) {
          e.preventDefault();
          collapseExpanded();
        }
        return;
      }
      if (e.key === "0") {
        if (shouldPlayerOwnArrowKeys(e.target) || t?.closest("[data-gallery-media-player]")) return;
        e.preventDefault();
        goHome();
        return;
      }
      if (e.key === "ArrowLeft" || e.key === "ArrowRight" || e.key === "ArrowUp" || e.key === "ArrowDown") {
        if (shouldPlayerOwnArrowKeys(e.target)) return;
        e.preventDefault();
        const dir =
          e.key === "ArrowLeft" ? "left" : e.key === "ArrowRight" ? "right" : e.key === "ArrowUp" ? "up" : "down";
        const next = findDirectionalNeighbor(dir);
        if (!next) return;
        eng.kbKey = next.key;
        syncViewport(false);
        if (eng.expandedKey && eng.expandedKey !== next.key && next.entry.kind === "photo") {
          expandCard(next.key);
        } else {
          const targetX = next.tx + next.tw * 0.5;
          const targetY = next.ty + next.th * 0.5;
          if (reducedRef.current) {
            eng.cam.x = targetX;
            eng.cam.y = targetY;
            syncViewport(true);
          } else {
            eng.camGoal = { x: targetX, y: targetY };
            kick();
          }
        }
        return;
      }
      if (e.key === "Enter") {
        if (t && t !== document.body && t !== vpEl && !t.closest(".fw-card")) return;
        e.preventDefault();
        if (eng.expandedKey) {
          const rec = eng.mountedCards.get(eng.expandedKey);
          if (rec && rec.entry.kind === "photo") {
            latestRef.current.onOpenLightbox(rec.entry.photo.rel);
          }
          return;
        }
        const target = (eng.kbKey && eng.mountedCards.get(eng.kbKey)) || findDirectionalNeighbor("right");
        if (!target) return;
        if (target.entry.kind === "month") {
          latestRef.current.onEnterMonthCover(target.entry.album.ym);
        } else {
          expandCard(target.key);
        }
      }
    };

    const onResize = () => {
      if (!eng.mounted) return;
      syncAllThumbs(true);
      const r = vpEl.getBoundingClientRect();
      if (r.width < 80 || r.height < 80) return;
      const nextCell = computeCellPx(r.width, r.height);
      eng.vw = r.width;
      eng.vh = r.height;
      refreshSafeInsets();
      if (Math.abs(nextCell - eng.cellPx) >= 4) {
        rebuildLayout(false, { animate: false });
      } else {
        syncViewport(true);
      }
      if (eng.expandedKey) {
        const rec = eng.mountedCards.get(eng.expandedKey);
        if (rec) bringCardIntoSafeArea(rec);
      }
    };

    // Quietly preload high-res thumbnail after 110ms hover so clicking a card expands with zero flash
    let hoverPreloadTimer = 0;
    let lastHoverRel = "";
    const onPointerOver = (e: PointerEvent) => {
      if (!eng.mounted || eng.drag) return;
      const cardEl = (e.target as HTMLElement | null)?.closest<HTMLElement>(".fw-card");
      const rel = cardEl?.dataset.wallCard;
      if (!rel || rel === lastHoverRel) return;
      lastHoverRel = rel;
      window.clearTimeout(hoverPreloadTimer);
      hoverPreloadTimer = window.setTimeout(() => {
        if (!eng.mounted || eng.drag) return;
        const { gallery: curGal, guestToken: gt, needsAdminAuth: na } = latestRef.current;
        const photo = curGal.items.find((it) => it.rel === rel);
        if (!photo || !isImageItem(photo)) return;
        const lgUrl = withGalleryImgAuth(photo.thumb_lg_url, {
          guestToken: gt,
          needsAdminAuth: na || photo.hidden,
        });
        if (lgUrl) void preloadGalleryImage(lgUrl);
      }, 110);
    };

    vpEl.addEventListener("selectstart", onSelectStart);
    vpEl.addEventListener("pointerdown", onPointerDown);
    vpEl.addEventListener("mousedown", onMouseDown);
    vpEl.addEventListener("auxclick", onAuxClick);
    vpEl.addEventListener("pointermove", onPointerMove);
    vpEl.addEventListener("pointerover", onPointerOver, { passive: true });
    vpEl.addEventListener("pointerup", endDrag);
    vpEl.addEventListener("pointercancel", endDrag);
    vpEl.addEventListener("wheel", onWheel, { passive: false });
    vpEl.addEventListener("click", onStageClick);
    document.addEventListener("keydown", onKeyDown);
    window.addEventListener("resize", onResize, { passive: true });
    const resizeObs = typeof ResizeObserver === "function" ? new ResizeObserver(onResize) : null;
    resizeObs?.observe(vpEl);

    // Expose read-only diagnostic hook for E2E verification
    (window as unknown as Record<string, unknown>).__dhFoliaWallDebug = () => {
      const { grouping: g, selectedMonth: m, sortOrder: s, activeEntries: entries, watermarkStyle: wm } =
        latestRef.current;
      return {
        mounted: eng.mounted,
        grouping: g,
        selectedMonth: m,
        sortOrder: s,
        watermarkStyle: wm,
        layoutMode: eng.layout?.mode ?? null,
        infinite: Boolean(eng.layout?.infinite),
        itemCount: entries.length,
        mountedCards: eng.mountedCards.size,
        poolSize: eng.photoPoolByRel.size,
        perf: { ...eng.perfStats },
        expandedKey: eng.expandedKey,
        expandedRel: eng.expandedRel,
        expandedSpec: eng.expandedSpec ? { ...eng.expandedSpec } : null,
        cellPx: eng.cellPx,
        blockPxW: eng.layout?.blockPxW ?? 0,
        blockPxH: eng.layout?.blockPxH ?? 0,
        tiltDeg: Math.round(eng.tiltDeg * 100) / 100,
        tiltTargetDeg: eng.tiltTargetDeg,
        seam: { ...eng.lastSeamState },
        camera: { x: Math.round(eng.cam.x), y: Math.round(eng.cam.y) },
        safeInsets: { ...eng.cachedSafeInsets },
      };
    };

    // Initial build
    eng.lastStructuralSig = "";
    eng.seamOpenW = eng.seamUserCollapsed ? 0 : getDesiredSeamW();
    rebuildLayout(true, { animate: false });
    const mountInitialRel = latestRef.current.initialRel;
    if (mountInitialRel) {
      panToPhotoByRel(mountInitialRel);
    }
    requestAnimationFrame(() => {
      if (eng.mounted) {
        onResize();
        if (mountInitialRel && !eng.expandedKey) {
          panToPhotoByRel(mountInitialRel);
        }
        syncAllThumbs(true);
      }
    });

    return () => {
      eng.mounted = false;
      engineApiRef.current = null;
      if (eng.rafId) {
        cancelAnimationFrame(eng.rafId);
        eng.rafId = 0;
      }
      vpEl.removeEventListener("selectstart", onSelectStart);
      vpEl.removeEventListener("pointerdown", onPointerDown);
      vpEl.removeEventListener("mousedown", onMouseDown);
      vpEl.removeEventListener("auxclick", onAuxClick);
      vpEl.removeEventListener("pointermove", onPointerMove);
      vpEl.removeEventListener("pointerover", onPointerOver);
      window.clearTimeout(hoverPreloadTimer);
      vpEl.removeEventListener("pointerup", endDrag);
      vpEl.removeEventListener("pointercancel", endDrag);
      vpEl.removeEventListener("wheel", onWheel);
      vpEl.removeEventListener("click", onStageClick);
      document.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("resize", onResize);
      resizeObs?.disconnect();
      clearMountedNodes();
      delete (window as unknown as Record<string, unknown>).__dhFoliaWallDebug;
    };
  }, [isMobile, syncAllThumbs]);

  // Trigger animated FLIP/depth rebuild ONLY when structural signature changes (layout/filter/sort/gallery changed)
  useEffect(() => {
    if (isMobile) return;
    const eng = engineRef.current;
    if (!eng.mounted || !engineApiRef.current) return;
    if (eng.lastStructuralSig === "") {
      eng.lastStructuralSig = structuralSig;
      return;
    }
    if (eng.lastStructuralSig !== structuralSig) {
      eng.lastStructuralSig = structuralSig;
      engineApiRef.current.rebuildLayout(true, { animate: true });
    }
  }, [isMobile, structuralSig]);

  // Live metadata updates (in-place admin edit / AI caption) WITHOUT resetting camera or collapsing expanded card!
  useEffect(() => {
    if (isMobile) return;
    engineApiRef.current?.updateItemsInPlace(gallery.items);
    engineApiRef.current?.refreshExpandedGeometry();
  }, [isMobile, gallery.items]);

  // Smoothly resize expanded card whenever watermark frame style or edit pane opens/closes
  useEffect(() => {
    if (isMobile || !expandedPortal) return;
    engineApiRef.current?.refreshExpandedGeometry();
  }, [isMobile, expandedPortal, watermarkStyle, editMode, inlineEditRel]);

  // Auto-open the middle seam in "results" mode whenever a new search or find-similar session fires
  const lastResultSeqRef = useRef(resultSessionSeq ?? 0);
  useEffect(() => {
    const seq = resultSessionSeq ?? 0;
    if (seq > lastResultSeqRef.current && activeResultSession) {
      lastResultSeqRef.current = seq;
      setSeamTab("results");
      if (!isMobile) {
        requestAnimationFrame(() => {
          engineApiRef.current?.syncSeamWidth(true);
        });
      }
    }
  }, [resultSessionSeq, activeResultSession, isMobile]);

  // Collapse seam back to 132px control mode when results session is cleared
  useEffect(() => {
    if (!activeResultSession && seamTab === "results") {
      setSeamTab("controls");
    }
  }, [activeResultSession, seamTab]);

  // Smoothly animate seam width whenever user toggles between 导览 (132px) and 结果 (248px)
  useEffect(() => {
    if (isMobile) return;
    engineApiRef.current?.syncSeamWidth(false);
  }, [isMobile, seamShowsResults]);

  // Jump directly to a photo clicked inside the persistent middle seam without closing results
  const handleSelectSeamResult = useCallback(
    (rel: string) => {
      const targetPhoto = photoByRel.get(rel);
      if (!targetPhoto) return;
      const needsClearMonth = Boolean(selectedMonth && getPhotoMonthKey(targetPhoto) !== selectedMonth);
      const needsExitMonthMode = grouping === "months";
      if (needsClearMonth) handleSelectMonth("");
      if (needsExitMonthMode) setGrouping("continuous");

      if (isMobile) {
        setMobileExpandedRel(rel);
        return;
      }
      if (needsClearMonth || needsExitMonthMode) {
        pendingFocusRelRef.current = rel;
      } else {
        engineApiRef.current?.focusPhotoByRel(rel, { keepSeamVisible: true });
      }
    },
    [photoByRel, selectedMonth, grouping, isMobile, handleSelectMonth],
  );

  // Mobile passive position restore on view switch: scroll to initialRel without opening drawer or media
  const lastMobileInitialRelRef = useRef<string | null>(null);
  useEffect(() => {
    if (!isMobile || !initialRel) return;
    if (lastMobileInitialRelRef.current === initialRel) return;
    const idx = filteredPhotos.findIndex((p) => p.rel === initialRel);
    if (idx < 0) return;
    lastMobileInitialRelRef.current = initialRel;
    const raf = requestAnimationFrame(() => {
      if (idx === 0) {
        window.scrollTo({ top: 0, behavior: "instant" as ScrollBehavior });
        return;
      }
      const el = rootRef.current?.querySelector<HTMLElement>(
        `[data-wall-card="${CSS.escape(initialRel)}"]`,
      );
      el?.scrollIntoView({ block: "center", behavior: "instant" as ScrollBehavior });
    });
    return () => cancelAnimationFrame(raf);
  }, [isMobile, initialRel, filteredPhotos]);

  // External one-shot openRequest (ONLY from Search / Find-Similar clicks; never from view switching)
  const lastFocusSeqRef = useRef(0);
  const pendingFocusRelRef = useRef<string | null>(null);
  useEffect(() => {
    if (!focusRequest || focusRequest.seq <= lastFocusSeqRef.current) return;
    if (!photoByRel.has(focusRequest.rel)) {
      lastFocusSeqRef.current = focusRequest.seq;
      onConsumeFocusRequest?.(focusRequest.seq);
      return;
    }
    lastFocusSeqRef.current = focusRequest.seq;
    onConsumeFocusRequest?.(focusRequest.seq);

    // If current month filter or monthly cover mode hides target photo, clear/switch first
    const targetPhoto = photoByRel.get(focusRequest.rel)!;
    const needsClearMonth = Boolean(selectedMonth && getPhotoMonthKey(targetPhoto) !== selectedMonth);
    const needsExitMonthMode = grouping === "months";

    if (needsClearMonth) {
      handleSelectMonth("");
    }
    if (needsExitMonthMode) {
      setGrouping("continuous");
    }

    if (isMobile) {
      setMobileExpandedRel(focusRequest.rel);
      return;
    }

    if (needsClearMonth || needsExitMonthMode) {
      pendingFocusRelRef.current = focusRequest.rel;
    } else {
      engineApiRef.current?.focusPhotoByRel(focusRequest.rel, { keepSeamVisible: seamShowsResults });
    }
  }, [focusRequest, onConsumeFocusRequest, photoByRel, selectedMonth, grouping, isMobile, handleSelectMonth, seamShowsResults]);

  // Fulfill deferred focusRequest after month filter/mode state settles and layout rebuilds
  useEffect(() => {
    const rel = pendingFocusRelRef.current;
    if (!rel || isMobile) return;
    if (grouping === "months") return;
    const targetPhoto = photoByRel.get(rel);
    if (!targetPhoto) {
      pendingFocusRelRef.current = null;
      return;
    }
    if (selectedMonth && getPhotoMonthKey(targetPhoto) !== selectedMonth) return;
    pendingFocusRelRef.current = null;
    requestAnimationFrame(() => {
      engineApiRef.current?.focusPhotoByRel(rel, { keepSeamVisible: seamShowsResults });
    });
  }, [grouping, selectedMonth, structuralSig, isMobile, photoByRel, seamShowsResults]);

  // ---- Mobile (<= 760px): 2-Column Staggered Vertical Stream + Bottom Drawer ----
  if (isMobile) {
    const activeMobileItem = mobileExpandedRel ? photoByRel.get(mobileExpandedRel) ?? null : null;
    const groupedChapters =
      grouping === "grouped"
        ? Array.from(
            filteredPhotos.reduce((acc, p) => {
              const ch = p.chapter || "未分类";
              const arr = acc.get(ch);
              if (arr) arr.push(p);
              else acc.set(ch, [p]);
              return acc;
            }, new Map<string, PublicPhotoItem[]>()),
          )
        : [];

    return (
      <div ref={rootRef} data-spatial-wall="mobile" className={`fw-root fw-mobile${hasMediaFilterBar ? " fw-has-media-filter" : ""}`}>
        <div className="fw-mobile-wrap">
          {/* Compact Layout Switcher + Scrollable Month Filter Capsules */}
          <div className="fw-mobile-bar" role="region" aria-label="拼接墙排布与月份筛选">
            <div className="fw-mobile-bar-row">
              <div className="fw-seg" role="radiogroup" aria-label="排布方式">
                <button
                  type="button"
                  role="radio"
                  data-fw-mode="continuous"
                  aria-checked={grouping === "continuous"}
                  onClick={() => handleSetGrouping("continuous")}
                >
                  按时间
                </button>
                <button
                  type="button"
                  role="radio"
                  data-fw-mode="months"
                  aria-checked={grouping === "months"}
                  onClick={() => handleSetGrouping("months")}
                >
                  按月份
                </button>
                <button
                  type="button"
                  role="radio"
                  data-fw-mode="grouped"
                  aria-checked={grouping === "grouped"}
                  onClick={() => handleSetGrouping("grouped")}
                >
                  按章节
                </button>
              </div>
              {selectedMonth && (
                <button
                  type="button"
                  data-wall-clear-month
                  onClick={() => handleSelectMonth("")}
                  className="fw-reset-btn"
                  style={{ padding: "6px 10px", fontSize: "11px" }}
                >
                  全部 ×
                </button>
              )}
            </div>

            {monthAlbums.length > 0 && (
              <div className="fw-months" role="group" aria-label="按月筛选">
                <button
                  type="button"
                  data-month-pill=""
                  aria-pressed={selectedMonth === ""}
                  onClick={() => handleSelectMonth("")}
                >
                  全部
                  <span className="fw-mcnt">{gallery.items.length}</span>
                </button>
                {monthAlbums.map((m) => (
                  <button
                    key={m.ym}
                    type="button"
                    data-month-pill={m.ym}
                    aria-pressed={selectedMonth === m.ym}
                    onClick={() => handleToggleMonthPill(m.ym)}
                  >
                    {m.shortLabel}
                    <span className="fw-mcnt">{m.count}</span>
                  </button>
                ))}
              </div>
            )}
          </div>

          {/* 2-Column Staggered Collage Stream */}
          <div className="fw-mgrid">
            {activeEntries.length === 0 ? (
              <div className="fw-mempty">
                <span>
                  {selectedMonth
                    ? `「${formatMonthMeta(selectedMonth).label}」下暂无匹配照片。`
                    : "暂无可展示的照片。"}
                </span>
                {selectedMonth && (
                  <button
                    type="button"
                    data-wall-clear-month
                    className="fw-reset-btn"
                    onClick={() => handleSelectMonth("")}
                  >
                    清空月份筛选
                  </button>
                )}
              </div>
            ) : grouping === "months" ? (
              monthAlbums.map((album, idx) => {
                const smSrc = withGalleryImgAuth(album.coverItem.thumb_sm_url, {
                  guestToken,
                  needsAdminAuth: needsAdminAuth || album.coverItem.hidden,
                });
                const wide = idx === 0;
                return (
                  <button
                    key={album.ym}
                    type="button"
                    data-month-card={album.ym}
                    onClick={() => handleEnterMonthCover(album.ym)}
                    className={`fw-mcard fw-date-mcard${wide ? " fw-mcard-wide" : ""}`}
                  >
                    <div className="fw-mmedia">
                      <img src={smSrc} alt={album.label} loading="lazy" decoding="async" className="fw-mposter" />
                      <div className="fw-date-badges">
                        <span className="fw-date-issue">{album.label}</span>
                        <span className="fw-date-count">{album.count} 帧</span>
                      </div>
                    </div>
                    <div className="fw-mmeta">
                      <span className="fw-mdate">{album.dateSpan || album.shortLabel}</span>
                      <strong className="fw-mtitle">{album.subtitle || album.label}</strong>
                      <span className="fw-date-mcta">查看当月拼接墙 →</span>
                    </div>
                  </button>
                );
              })
            ) : grouping === "grouped" ? (
              groupedChapters.map(([chTitle, chPhotos], chIdx) => (
                <MobileChapterSection
                  key={chTitle}
                  index={chIdx}
                  title={chTitle}
                  photos={chPhotos}
                  guestToken={guestToken}
                  needsAdminAuth={needsAdminAuth}
                  onSelect={(rel) => setMobileExpandedRel(rel)}
                />
              ))
            ) : (
              filteredPhotos.map((item, idx) => {
                const wide = item.featured || (idx > 0 && idx % 7 === 0);
                return (
                  <button
                    key={item.rel}
                    type="button"
                    data-wall-card={item.rel}
                    data-media-kind={getMediaKind(item)}
                    onClick={() => setMobileExpandedRel(item.rel)}
                    className={`fw-mcard${wide ? " fw-mcard-wide" : ""}`}
                  >
                    <div className="fw-mmedia" style={{ background: item.dominant_color ?? "var(--fw-bg-alt)" }}>
                      <GalleryMediaVisual
                        item={item}
                        guestToken={guestToken}
                        needsAdminAuth={needsAdminAuth}
                        className="fw-mposter"
                      />
                      {(item.featured || item.hidden) && (
                        <div className="fw-card-badges">
                          {item.featured && (
                            <span className="fw-badge-star" title="精选作品">
                              ★
                            </span>
                          )}
                          {item.hidden && <span className="fw-badge-hidden">已隐藏</span>}
                        </div>
                      )}
                    </div>
                    <div className="fw-mmeta">
                      <strong className="fw-mtitle">{photoDisplayTitle(item)}</strong>
                      <span className="fw-mdate">
                        {[formatTakenDate(item.taken_at ?? item.modified_unix), item.location_label]
                          .filter(Boolean)
                          .join(" · ") || item.chapter}
                      </span>
                    </div>
                  </button>
                );
              })
            )}
          </div>
        </div>

        {/* Mobile Bottom Narrative Drawer */}
        {activeMobileItem && (
          <div
            role="dialog"
            aria-modal="true"
            aria-label={photoDisplayTitle(activeMobileItem)}
            data-wall-mobile-drawer
            className="fixed inset-0 z-[70] flex flex-col justify-end bg-black/55 backdrop-blur-xs"
            onClick={() => {
              galleryPlayback.stopAll();
              setMobileExpandedRel(null);
              setInlineEditRel(null);
            }}
          >
            <div
              className="max-h-[86dvh] overflow-y-auto rounded-t-3xl border-t p-4 pb-8"
              style={{
                background: "var(--gal-surface)",
                borderColor: "var(--gal-border-strong)",
              }}
              onClick={(e) => e.stopPropagation()}
            >
              <div
                className="mx-auto mb-3 h-1 w-10 rounded-full"
                style={{ background: "var(--gal-border-strong)" }}
              />
              {isImageItem(activeMobileItem) ? (
                <div className="relative mb-3.5 flex justify-center overflow-hidden rounded-2xl bg-black/5 p-1">
                  <PhotoWatermarkFrame
                    item={activeMobileItem}
                    src={withGalleryImgAuth(activeMobileItem.thumb_lg_url, {
                      guestToken,
                      needsAdminAuth: needsAdminAuth || activeMobileItem.hidden,
                    })}
                    placeholderSrc={withGalleryImgAuth(activeMobileItem.thumb_sm_url, {
                      guestToken,
                      needsAdminAuth: needsAdminAuth || activeMobileItem.hidden,
                    })}
                    alt={photoDisplayTitle(activeMobileItem)}
                    styleMode={watermarkStyle}
                    showExif={gallery.show_exif}
                    galleryTitle={gallery.title}
                    compact
                    imgClassName="max-h-[40dvh] w-full object-contain"
                    className="w-full overflow-hidden rounded-xl"
                  />
                  <button
                    type="button"
                    data-wall-frame-toggle
                    data-frame-style={watermarkStyle}
                    aria-label={`切换相框风格（当前：${WATERMARK_STYLE_LABELS[watermarkStyle]}）`}
                    onClick={cycleWatermarkStyle}
                    className="absolute top-3 left-3 inline-flex h-7 items-center gap-1 rounded-full bg-black/60 px-2.5 text-[11px] font-medium text-white"
                  >
                    <Frame className="size-3" />
                    <span>{WATERMARK_STYLE_SHORT[watermarkStyle]}</span>
                  </button>
                  <button
                    type="button"
                    aria-label="关闭抽屉"
                    onClick={() => {
                      galleryPlayback.stopAll();
                      setMobileExpandedRel(null);
                      setInlineEditRel(null);
                    }}
                    className="absolute top-3 right-3 inline-flex size-7 items-center justify-center rounded-full bg-black/60 text-white"
                  >
                    <X className="size-4" />
                  </button>
                </div>
              ) : (
                <div className="relative mb-3.5">
                  <div className="mb-2 flex justify-end">
                    <button
                      type="button"
                      aria-label="关闭抽屉"
                      onClick={() => {
                        galleryPlayback.stopAll();
                        setMobileExpandedRel(null);
                        setInlineEditRel(null);
                      }}
                      className="inline-flex size-7 items-center justify-center rounded-full bg-black/60 text-white"
                    >
                      <X className="size-4" />
                    </button>
                  </div>
                  <div
                    className={isVideoItem(activeMobileItem) ? "w-full overflow-hidden rounded-xl" : "w-full"}
                    style={
                      isVideoItem(activeMobileItem)
                        ? {
                            aspectRatio:
                              activeMobileItem.width && activeMobileItem.height
                                ? `${Math.max(0.56, Math.min(2.2, activeMobileItem.width / activeMobileItem.height))}`
                                : "16 / 9",
                          }
                        : undefined
                    }
                  >
                    {!lightboxOpen ? (
                      <GalleryPublicPlayer
                        item={activeMobileItem}
                        guestToken={guestToken}
                        needsAdminAuth={needsAdminAuth}
                        allowDownload={gallery.allow_download}
                        autoPlay
                        compact
                        onAuthRequired={onAuthRequired}
                      />
                    ) : (
                      <GalleryMediaVisual
                        item={activeMobileItem}
                        guestToken={guestToken}
                        needsAdminAuth={needsAdminAuth}
                        preferLarge
                      />
                    )}
                  </div>
                </div>
              )}

              <MobileNarrativeBody
                gallery={gallery}
                item={activeMobileItem}
                watermarkStyle={watermarkStyle}
                guestToken={guestToken}
                needsAdminAuth={needsAdminAuth || activeMobileItem.hidden}
                editOpen={gallery.can_edit && (editMode || inlineEditRel === activeMobileItem.rel)}
                onToggleEdit={() =>
                  setInlineEditRel((cur) => (cur === activeMobileItem.rel ? null : activeMobileItem.rel))
                }
                onOpenInDeck={() => onOpenInDeck(activeMobileItem.rel)}
                onOpenLightbox={() => onOpenLightbox(activeMobileItem.rel)}
                onFindSimilar={
                  isImageItem(activeMobileItem) && onFindSimilar ? () => onFindSimilar(activeMobileItem) : undefined
                }
                onSearchTag={onSearchTag}
                onPhotoUpdated={onPhotoUpdated}
              />
            </div>
          </div>
        )}

        {/* Mobile Persistent Non-Drawer Result Filmstrip */}
        {activeResultSession && onClearResults && (
          <GalleryResultFilmstrip
            session={activeResultSession}
            activeRel={mobileExpandedRel}
            guestToken={guestToken}
            needsAdminAuth={needsAdminAuth}
            onSelectPhoto={handleSelectSeamResult}
            onLoadMore={onLoadMoreResults}
            onOpenSearch={onOpenSearch}
            onClear={onClearResults}
          />
        )}
      </div>
    );
  }

  // ---- Desktop Folia 2D Infinite Splicing Wall ----
  const expandedItem = expandedPortal ? photoByRel.get(expandedPortal.rel) ?? null : null;
  const activeSeamWidthPx = seamShowsResults ? SEAM_RESULTS_W : SEAM_OPEN_W;

  return (
    <div
      ref={rootRef}
      data-spatial-wall="desktop"
      data-grouping={grouping}
      data-tilt={String(tiltTarget)}
      data-month-filter={selectedMonth}
      data-seam-results={seamShowsResults ? "true" : "false"}
      className={`fw-root${Math.abs(tiltTarget) >= 0.01 ? " fw-tilted" : ""}`}
    >
      {/* Interactive 2D Viewport */}
      <div
        ref={vpRef}
        className="fw-vp"
        tabIndex={0}
        role="region"
        aria-label="摄影作品无限漫游拼接墙，支持左键或中键拖拽、滚轮平移、方向键导航"
      >
        {/* Ghost layer for FLIP exit & cross-morphology depth transitions */}
        <div ref={ghostLayerRef} className="fw-ghost-layer" aria-hidden="true" />

        {/* Twin world halves separated by the 132px middle seam pillar */}
        <div ref={stageWrapRef} className="fw-stage-wrap">
          {/* Right world first in DOM order so block (0,0) center-screen cards appear first */}
          <div ref={worldRightRef} className="fw-world fw-world-right">
            <div ref={headersRightRef} className="fw-headers" />
            <div ref={cardsRightRef} className="fw-cards" />
          </div>
          <div ref={worldLeftRef} className="fw-world fw-world-left">
            <div ref={headersLeftRef} className="fw-headers" />
            <div ref={cardsLeftRef} className="fw-cards" />
          </div>
        </div>

        {/* Middle Seam Pillar (132px Controls ↔ 248px Persistent Search/Similar Results Rail) */}
        <div ref={seamTrackRef} className="fw-seam-track">
          <aside
            ref={seamRef}
            className={`fw-seam${seamShowsResults ? " fw-seam-results-mode" : ""}`}
            data-fw-seam
            data-fw-seam-mode-active={seamShowsResults ? "results" : "controls"}
            aria-label={seamShowsResults ? "拼接墙检索结果柱" : "拼接墙导览柱"}
            style={{ visibility: "hidden" }}
          >
            <div ref={seamInnerRef} className="fw-seam-inner" style={{ width: `${activeSeamWidthPx}px` }}>
              {/* Mode switcher inside seam when a Search or Find-Similar session is active */}
              {activeResultSession ? (
                <div className="fw-seam-tabs" role="tablist" aria-label="中柱视图切换">
                  <button
                    type="button"
                    role="tab"
                    data-seam-tab="controls"
                    aria-selected={!seamShowsResults}
                    onClick={(e) => {
                      e.stopPropagation();
                      setSeamTab("controls");
                    }}
                  >
                    导览
                  </button>
                  <button
                    type="button"
                    role="tab"
                    data-seam-tab="results"
                    aria-selected={seamShowsResults}
                    onClick={(e) => {
                      e.stopPropagation();
                      setSeamTab("results");
                    }}
                  >
                    <span>{activeResultSession.kind === "similar" ? "相似" : "搜索"}</span>
                    <span className="fw-seam-tab-cnt">
                      {activeResultSession.loading ? "…" : activeResultSession.items.length}
                    </span>
                  </button>
                </div>
              ) : (
                <div className="fw-seam-brand">
                  <i className="fw-seam-dot" aria-hidden="true" />
                  <span className="fw-seam-folio">GALLERY</span>
                  <span className="fw-seam-page">拼接墙</span>
                </div>
              )}

              {seamShowsResults && activeResultSession ? (
                <div
                  className="fw-seam-results"
                  data-seam-results-panel={activeResultSession.kind}
                  onPointerDown={(e) => e.stopPropagation()}
                  onMouseDown={(e) => e.stopPropagation()}
                  onClick={(e) => e.stopPropagation()}
                >
                  {/* Persistent Session Summary Header */}
                  <div className="fw-seam-res-head">
                    <div className="flex min-w-0 items-center gap-1.5">
                      {activeResultSession.kind === "similar" ? (
                        activeResultSession.method === "color_fallback" ? (
                          <Palette className="size-3.5 shrink-0" style={{ color: "var(--fw-accent)" }} />
                        ) : (
                          <Sparkles className="size-3.5 shrink-0" style={{ color: "var(--fw-accent)" }} />
                        )
                      ) : (
                        <Search className="size-3.5 shrink-0" style={{ color: "var(--fw-accent)" }} />
                      )}
                      {activeResultSession.kind === "search" && onOpenSearch ? (
                        <button
                          type="button"
                          onClick={onOpenSearch}
                          className="fw-seam-res-title hover:underline"
                          title="点击修改搜索词"
                        >
                          {activeResultSession.title}
                        </button>
                      ) : (
                        <span className="fw-seam-res-title" title={activeResultSession.title}>
                          {activeResultSession.title}
                        </span>
                      )}
                    </div>

                    <div className="fw-seam-res-actions">
                      {onToggleWallFilterOnlyHits && (
                        <button
                          type="button"
                          data-seam-filter-toggle
                          data-active={wallFilterOnlyHits ? "true" : "false"}
                          onClick={onToggleWallFilterOnlyHits}
                          title={wallFilterOnlyHits ? "当前画布仅显示命中照片，点击恢复完整拼接墙" : "切换为仅在画布中显示命中照片"}
                          className="fw-seam-res-chip"
                        >
                          <Filter className="size-2.5" />
                          <span>{wallFilterOnlyHits ? "仅看命中" : "完整墙"}</span>
                        </button>
                      )}
                      {onClearResults && (
                        <button
                          type="button"
                          data-seam-results-clear
                          onClick={onClearResults}
                          title="清空本次结果"
                          className="fw-seam-res-clear"
                        >
                          <X className="size-3" />
                          <span>清空</span>
                        </button>
                      )}
                    </div>
                  </div>

                  {/* Independently scrollable persistent results list */}
                  <div className="fw-seam-res-list" data-wall-scroll>
                    {activeResultSession.loading && (
                      <div className="fw-seam-res-empty">
                        <Loader2 className="size-4 animate-spin" style={{ color: "var(--fw-accent)" }} />
                        <span>正在检索相关画面…</span>
                      </div>
                    )}

                    {!activeResultSession.loading && activeResultSession.error && (
                      <div className="fw-seam-res-empty text-red-500">{activeResultSession.error}</div>
                    )}

                    {!activeResultSession.loading &&
                      !activeResultSession.error &&
                      activeResultSession.items.length === 0 && (
                        <div className="fw-seam-res-empty">
                          <span>暂无匹配画面</span>
                        </div>
                      )}

                    {!activeResultSession.loading &&
                      !activeResultSession.error &&
                      activeResultSession.items.map((entry, idx) => {
                        const isActive = expandedPortal?.rel === entry.item.rel;
                        const isSource =
                          activeResultSession.kind === "similar" &&
                          activeResultSession.sourceItem?.rel === entry.item.rel;
                        const thumb = withGalleryImgAuth(entry.item.thumb_sm_url, {
                          guestToken,
                          needsAdminAuth: needsAdminAuth || entry.item.hidden,
                        });
                        const itemTitle = photoDisplayTitle(entry.item);
                        return (
                          <button
                            key={entry.item.rel}
                            type="button"
                            data-seam-result-item={entry.item.rel}
                            data-active={isActive ? "true" : "false"}
                            onClick={() => handleSelectSeamResult(entry.item.rel)}
                            className="fw-seam-res-item"
                          >
                            <div
                              className="fw-seam-res-thumb"
                              style={{ background: entry.item.dominant_color ?? "var(--fw-bg-alt)" }}
                            >
                              {isImageItem(entry.item) ? (
                                <img src={thumb} alt={itemTitle} loading="lazy" decoding="async" />
                              ) : (
                                <GalleryMediaVisual
                                  item={entry.item}
                                  guestToken={guestToken}
                                  needsAdminAuth={needsAdminAuth}
                                  compact
                                />
                              )}
                              <span className="fw-seam-res-rank">{String(idx + 1).padStart(2, "0")}</span>
                            </div>
                            <div className="fw-seam-res-meta">
                              <span className="fw-seam-res-name" title={itemTitle}>
                                {itemTitle}
                              </span>
                              <div className="fw-seam-res-sub">
                                <span
                                  className={`fw-seam-res-score${isSource ? " is-source" : ""}`}
                                >
                                  {isSource
                                    ? "当前参照"
                                    : entry.score > 0
                                      ? formatMatchScore(entry.score)
                                      : `#${idx + 1}`}
                                </span>
                                {entry.item.chapter && (
                                  <span className="truncate opacity-65">{entry.item.chapter}</span>
                                )}
                              </div>
                            </div>
                          </button>
                        );
                      })}

                    {!activeResultSession.loading &&
                      activeResultSession.canLoadMore &&
                      onLoadMoreResults && (
                        <button
                          type="button"
                          data-seam-load-more
                          disabled={activeResultSession.loadingMore}
                          onClick={onLoadMoreResults}
                          className="fw-seam-res-more"
                        >
                          {activeResultSession.loadingMore ? (
                            <Loader2 className="size-3.5 animate-spin" />
                          ) : (
                            <Plus className="size-3.5" />
                          )}
                          <span>{activeResultSession.loadingMore ? "加载中…" : "加载更多相似 (最多 60 张)"}</span>
                        </button>
                      )}
                  </div>

                  <button
                    type="button"
                    className="fw-seam-btn fw-seam-collapse"
                    data-fw-collapse
                    title="收起结果柱释放画布（可从边缘随时召回）"
                    onClick={(e) => {
                      e.stopPropagation();
                      engineApiRef.current?.setSeamCollapsed(true);
                    }}
                  >
                    收起
                  </button>
                </div>
              ) : (
                <>
                  <div className="fw-seam-sec">
                    <span className="fw-seam-label">视角</span>
                    <div className="fw-seam-tilt" role="group" aria-label="倾斜视角">
                      <button
                        type="button"
                        data-fw-tilt="0"
                        aria-pressed={tiltTarget === 0}
                        title="水平视角（0°）"
                        onClick={(e) => {
                          e.stopPropagation();
                          engineApiRef.current?.setTilt(0, true);
                        }}
                      >
                        0°
                      </button>
                      <button
                        type="button"
                        data-fw-tilt="-10"
                        aria-pressed={tiltTarget === -10}
                        title="斜切视角（-10°）"
                        onClick={(e) => {
                          e.stopPropagation();
                          engineApiRef.current?.setTilt(-10, true);
                        }}
                      >
                        -10°
                      </button>
                    </div>
                  </div>

                  <div className="fw-seam-sec">
                    <span className="fw-seam-label">排布</span>
                    <div className="fw-seam-gbtns" role="radiogroup" aria-label="排布方式">
                      <button
                        type="button"
                        role="radio"
                        data-fw-seam-mode="continuous"
                        aria-checked={grouping === "continuous"}
                        onClick={(e) => {
                          e.stopPropagation();
                          handleSetGrouping("continuous");
                        }}
                      >
                        按时间
                      </button>
                      <button
                        type="button"
                        role="radio"
                        data-fw-seam-mode="months"
                        aria-checked={grouping === "months"}
                        onClick={(e) => {
                          e.stopPropagation();
                          handleSetGrouping("months");
                        }}
                      >
                        按月份
                      </button>
                      <button
                        type="button"
                        role="radio"
                        data-fw-seam-mode="grouped"
                        aria-checked={grouping === "grouped"}
                        onClick={(e) => {
                          e.stopPropagation();
                          handleSetGrouping("grouped");
                        }}
                      >
                        按章节
                      </button>
                    </div>
                  </div>

                  <div className="fw-seam-sec">
                    <span className="fw-seam-label">顺序</span>
                    <div className="fw-seam-sort" role="group" aria-label="时间排序">
                      <button
                        type="button"
                        data-fw-sort="desc"
                        aria-pressed={sortOrder === "desc"}
                        onClick={(e) => {
                          e.stopPropagation();
                          handleSetSort("desc");
                        }}
                      >
                        最新
                      </button>
                      <button
                        type="button"
                        data-fw-sort="asc"
                        aria-pressed={sortOrder === "asc"}
                        onClick={(e) => {
                          e.stopPropagation();
                          handleSetSort("asc");
                        }}
                      >
                        最早
                      </button>
                    </div>
                  </div>

                  <button
                    type="button"
                    className="fw-seam-btn"
                    data-fw-home
                    title="回到默认居中位置（快捷键 0）"
                    onClick={(e) => {
                      e.stopPropagation();
                      engineApiRef.current?.goHome();
                    }}
                  >
                    归位
                  </button>

                  <div className="fw-seam-spacer" />

                  <button
                    type="button"
                    className="fw-seam-focus"
                    data-fw-seam-focus
                    hidden={!focusBadge}
                    title={focusBadge?.kind === "month" ? "查看当月拼接墙" : "展开/查看当前焦点照片"}
                    onClick={(e) => {
                      e.stopPropagation();
                      engineApiRef.current?.handleSeamFocusClick();
                    }}
                  >
                    <i
                      className="fw-seam-fdot"
                      style={{ background: focusBadge?.dotColor ?? "var(--fw-accent)" }}
                      aria-hidden="true"
                    />
                    <span className="fw-seam-ftitle">{focusBadge?.title ?? ""}</span>
                    <span className="fw-seam-fexp" aria-hidden="true">
                      {focusBadge?.kind === "month" ? "→" : "⤢"}
                    </span>
                  </button>

                  <button
                    type="button"
                    className="fw-seam-btn fw-seam-collapse"
                    data-fw-collapse
                    title="收起导览柱释放画布"
                    onClick={(e) => {
                      e.stopPropagation();
                      engineApiRef.current?.setSeamCollapsed(true);
                    }}
                  >
                    收起
                  </button>
                </>
              )}
            </div>
          </aside>
        </div>

        {/* Edge vertical ear tab for in-place seam recall */}
        <button
          ref={seamTabRef}
          type="button"
          className="fw-seam-tab"
          data-fw-seam-tab
          data-side="left"
          hidden
          aria-label="召回中间导览柱"
          onClick={(e) => {
            e.stopPropagation();
            engineApiRef.current?.recallSeam();
          }}
        >
          召回中柱
        </button>

        {/* Empty filter state (e.g. search + month filter intersection empty) */}
        <div ref={emptyRef} className="fw-empty" hidden={activeEntries.length > 0}>
          <div className="fw-empty-card">
            <p className="m-0 text-sm">
              {selectedMonth
                ? `「${formatMonthMeta(selectedMonth).label}」中暂无匹配的照片。`
                : "暂无可展示的照片。"}
            </p>
            {selectedMonth && (
              <button
                type="button"
                data-wall-clear-month
                className="fw-reset-btn"
                onClick={() => handleSelectMonth("")}
              >
                清空月份筛选
              </button>
            )}
          </div>
        </div>
      </div>

      {/* Bottom-Center Floating Dock: Layout Segmented Control + Scrollable Month Filter Capsules */}
      <div
        ref={dockRef}
        className="fw-dock"
        data-fw-dock
        role="region"
        aria-label="拼接墙排布与月份筛选"
        onMouseDown={(e) => e.stopPropagation()}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="fw-seg" role="radiogroup" aria-label="排布方式">
          <button
            type="button"
            role="radio"
            data-fw-mode="continuous"
            aria-checked={grouping === "continuous"}
            onClick={() => handleSetGrouping("continuous")}
          >
            按时间
          </button>
          <button
            type="button"
            role="radio"
            data-fw-mode="months"
            aria-checked={grouping === "months"}
            onClick={() => handleSetGrouping("months")}
          >
            按月份
          </button>
          <button
            type="button"
            role="radio"
            data-fw-mode="grouped"
            aria-checked={grouping === "grouped"}
            onClick={() => handleSetGrouping("grouped")}
          >
            按章节
          </button>
        </div>

        {monthTimelineBuckets.length > 0 && (
          <>
            <span className="fw-dock-sep" aria-hidden="true" />
            <div className="fw-dock-timeline">
              <MonthTimelineBar
                buckets={monthTimelineBuckets}
                selectedKey={selectedMonth}
                totalCount={gallery.items.length}
                allKey=""
                allLabel="全部"
                popoverPlacement="up"
                variant="wall"
                ariaLabel="按月筛选拼接墙照片"
                onSelect={(key) => {
                  if (!key) handleSelectMonth("");
                  else handleToggleMonthPill(key);
                }}
              />
            </div>
          </>
        )}
      </div>

      {/* Bottom-Right Quick Tilt & Home Capsule */}
      <div
        className="fw-tilt-pill"
        data-fw-tilt-pill
        role="region"
        aria-label="视角快捷控制"
        onMouseDown={(e) => e.stopPropagation()}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="fw-tilt-seg" role="group" aria-label="倾斜视角">
          <button
            type="button"
            data-fw-tilt="0"
            aria-pressed={tiltTarget === 0}
            title="水平视角（0°）"
            onClick={() => engineApiRef.current?.setTilt(0, true)}
          >
            0°
          </button>
          <button
            type="button"
            data-fw-tilt="-10"
            aria-pressed={tiltTarget === -10}
            title="斜切视角（-10°）"
            onClick={() => engineApiRef.current?.setTilt(-10, true)}
          >
            -10°
          </button>
        </div>
        <button
          type="button"
          className="fw-tilt-home"
          data-fw-home
          title="回到默认居中位置"
          onClick={() => engineApiRef.current?.goHome()}
        >
          归位
        </button>
      </div>

      {/* Live region announcer for accessibility */}
      <div className="fw-sr-only" aria-live="polite">
        {announcement}
      </div>

      {/* Portal: Aspect-Adaptive Large In-Place Expanded Photo Reading & Admin Editing Card */}
      {expandedPortal &&
        expandedItem &&
        createPortal(
          <ExpandedFoliaCard
            gallery={gallery}
            item={expandedItem}
            spec={expandedSpec}
            watermarkStyle={watermarkStyle}
            onCycleWatermarkStyle={cycleWatermarkStyle}
            guestToken={guestToken}
            needsAdminAuth={needsAdminAuth || expandedItem.hidden}
            editOpen={gallery.can_edit && (editMode || inlineEditRel === expandedItem.rel)}
            onToggleEdit={() =>
              setInlineEditRel((cur) => (cur === expandedItem.rel ? null : expandedItem.rel))
            }
            onMeasuredAspect={(rel, ratio) => {
              if (!isImageItem(expandedItem)) return;
              const prev = measuredAspectRef.current.get(rel);
              if (!prev || Math.abs(prev - ratio) > 0.03) {
                measuredAspectRef.current.set(rel, ratio);
                if (!expandedItem.width || !expandedItem.height) {
                  engineApiRef.current?.refreshExpandedGeometry();
                }
              }
            }}
            onOpenInDeck={() => onOpenInDeck(expandedItem.rel)}
            onOpenLightbox={() => onOpenLightbox(expandedItem.rel)}
            onFindSimilar={
              isImageItem(expandedItem) && onFindSimilar ? () => onFindSimilar(expandedItem) : undefined
            }
            onSearchTag={onSearchTag}
            onPhotoUpdated={onPhotoUpdated}
            onCollapse={() => engineApiRef.current?.collapseExpanded()}
            lightboxOpen={lightboxOpen}
            onAuthRequired={onAuthRequired}
          />,
          expandedPortal.hostEl,
        )}
    </div>
  );
}

// ---- Adaptive Large In-Place Reading & Editing Card (rendered via Portal into `.fw-exp-portal`) ----

function ExpandedFoliaCard({
  gallery,
  item,
  spec,
  watermarkStyle,
  onCycleWatermarkStyle,
  guestToken,
  needsAdminAuth,
  editOpen,
  onToggleEdit,
  onMeasuredAspect,
  onOpenInDeck,
  onOpenLightbox,
  onFindSimilar,
  onSearchTag,
  onPhotoUpdated,
  onCollapse,
  lightboxOpen,
  onAuthRequired,
}: {
  gallery: PublicGalleryDetail;
  item: PublicPhotoItem;
  spec: AdaptiveExpandedSpec | null;
  watermarkStyle: WatermarkFrameStyle;
  onCycleWatermarkStyle: () => void;
  guestToken: string | null;
  needsAdminAuth: boolean;
  editOpen: boolean;
  onToggleEdit: () => void;
  onMeasuredAspect: (rel: string, ratio: number) => void;
  onOpenInDeck: () => void;
  onOpenLightbox: () => void;
  onFindSimilar?: () => void;
  onSearchTag?: (tag: string) => void;
  onPhotoUpdated: (updated: PublicPhotoItem, setAsCover?: boolean) => void;
  onCollapse: () => void;
  lightboxOpen?: boolean;
  onAuthRequired?: () => void;
}) {
  const isImage = isImageItem(item);
  const isVideo = isVideoItem(item);
  const title = photoDisplayTitle(item);
  const dateStr = formatTakenDate(item.taken_at ?? item.modified_unix);
  const durStr = !isImage ? formatDuration(item.duration_secs) : "";
  const exifTokens = isImage && gallery.show_exif ? formatExifTokens(item.exif) : [];
  const smSrc = withGalleryImgAuth(item.thumb_sm_url, { guestToken, needsAdminAuth });
  const lgSrc = withGalleryImgAuth(item.thumb_lg_url, { guestToken, needsAdminAuth });
  const origSrc =
    gallery.allow_download && item.original_url
      ? withGalleryImgAuth(item.original_url, { guestToken, needsAdminAuth })
      : null;

  const layout =
    spec?.layout ??
    (editOpen ? "split" : item.caption || (isImage && item.ai_tags?.length) ? "stacked" : "pure");
  const showNarrative = layout !== "pure";
  const compactBar = Boolean(spec?.compactBar);
  const compactFrame = Boolean(spec?.compactFrame);

  return (
    <>
      {/* Top Compact Action Bar (`.fw-bar`) */}
      <header
        className={`fw-bar${compactBar ? " fw-bar-compact" : ""}`}
        onPointerDown={(e) => e.stopPropagation()}
        onMouseDown={(e) => e.stopPropagation()}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="fw-bar-meta">
          <strong className="fw-btitle" title={title}>
            {title}
          </strong>
          {durStr && <span className="fw-bdate">{durStr}</span>}
          {dateStr && <span className="fw-bdate">{dateStr}</span>}
          {item.location_label && (
            <span className="fw-bloc" title={item.location_label}>
              {item.location_label}
            </span>
          )}
        </div>

        <div className="fw-bar-acts">
          {isImage && (
            <button
              type="button"
              data-wall-frame-toggle
              data-frame-style={watermarkStyle}
              data-active={watermarkStyle !== "none" ? "true" : "false"}
              title={`切换相机相框风格（当前：${WATERMARK_STYLE_LABELS[watermarkStyle]}）`}
              aria-label={`相框风格：${WATERMARK_STYLE_LABELS[watermarkStyle]}`}
              onClick={onCycleWatermarkStyle}
              className="fw-act"
            >
              <Frame className="size-3.5" />
              <span className="fw-act-label">{WATERMARK_STYLE_SHORT[watermarkStyle]}</span>
            </button>
          )}

          {isImage && onFindSimilar && (
            <button
              type="button"
              data-wall-similar-btn
              title="查找视觉/语义相似照片"
              aria-label="找相似"
              onClick={onFindSimilar}
              className="fw-act fw-act-accent"
            >
              <Sparkles className="size-3.5" />
              <span className="fw-act-label">找相似</span>
            </button>
          )}

          <button
            type="button"
            data-open-in-deck
            title="切入相纸叠卡翻阅"
            aria-label="切入相纸叠卡"
            onClick={onOpenInDeck}
            className="fw-act"
          >
            <Layers className="size-3.5" />
            <span className="fw-act-label">叠卡</span>
          </button>

          {(isImage || isVideo) && (
            <button
              type="button"
              data-wall-lightbox-btn
              title={isVideo ? "在大图位置播放视频" : "全屏灯箱查看大图"}
              aria-label={isVideo ? "大图播放" : "全屏灯箱"}
              onClick={onOpenLightbox}
              className="fw-act fw-act-icon"
            >
              <Maximize2 className="size-3.5" />
            </button>
          )}

          {origSrc && (
            <a
              href={origSrc}
              download={item.name}
              data-download-original
              title={isImage ? "下载原图" : "下载原文件"}
              aria-label={isImage ? "下载原图" : "下载原文件"}
              className="fw-act fw-act-icon"
            >
              <Download className="size-3.5" />
            </a>
          )}

          {gallery.can_edit && gallery.id != null && (
            <button
              type="button"
              data-wall-edit-btn
              data-active={editOpen ? "true" : "false"}
              title={editOpen ? "收起编辑" : "原地编辑说明"}
              aria-label="编辑说明"
              onClick={onToggleEdit}
              className="fw-act fw-act-icon"
            >
              <Pencil className="size-3.5" />
            </button>
          )}

          <button
            type="button"
            data-wall-collapse
            title="收起（Esc）"
            aria-label="收起卡片"
            onClick={onCollapse}
            className="fw-act fw-act-icon"
          >
            <X className="size-3.5" />
          </button>
        </div>
      </header>

      {/* Aspect-Adaptive Showcase + Narrative / Edit Column */}
      <div
        data-wall-exp-layout={layout}
        className={`fw-exp-body fw-exp-${layout}${editOpen ? " fw-exp-editing" : ""}`}
      >
        <div
          className="fw-exp-media"
          style={
            layout === "split" && spec
              ? { width: `${spec.frameW}px`, height: `${spec.frameH}px` }
              : spec
                ? { height: `${spec.frameH}px` }
                : undefined
          }
        >
          {isImage ? (
            <PhotoWatermarkFrame
              item={item}
              src={lgSrc}
              placeholderSrc={smSrc}
              alt={title}
              styleMode={watermarkStyle}
              showExif={gallery.show_exif}
              galleryTitle={gallery.title}
              compact={compactFrame}
              imgWidth={spec?.imgW}
              imgHeight={spec?.imgH}
              featuredBadge
              imgClassName="fw-exp-frame-click"
              onImageClick={(e) => {
                e.stopPropagation();
                onOpenLightbox();
              }}
              onImageLoad={(e) => {
                const img = e.currentTarget;
                if (img.naturalWidth > 0 && img.naturalHeight > 0) {
                  onMeasuredAspect(item.rel, img.naturalWidth / img.naturalHeight);
                }
              }}
            />
          ) : isVideo ? (
            <div className="size-full overflow-hidden rounded-xl">
              {!lightboxOpen ? (
                <GalleryPublicPlayer
                  item={item}
                  guestToken={guestToken}
                  needsAdminAuth={needsAdminAuth}
                  allowDownload={gallery.allow_download}
                  autoPlay
                  onAuthRequired={onAuthRequired}
                />
              ) : (
                <GalleryMediaVisual
                  item={item}
                  guestToken={guestToken}
                  needsAdminAuth={needsAdminAuth}
                  preferLarge
                />
              )}
            </div>
          ) : (
            <div className="flex size-full items-center justify-center overflow-y-auto p-3">
              {!lightboxOpen ? (
                <GalleryPublicPlayer
                  item={item}
                  guestToken={guestToken}
                  needsAdminAuth={needsAdminAuth}
                  allowDownload={gallery.allow_download}
                  autoPlay
                  compact
                  onAuthRequired={onAuthRequired}
                />
              ) : (
                <GalleryMediaVisual
                  item={item}
                  guestToken={guestToken}
                  needsAdminAuth={needsAdminAuth}
                  preferLarge
                />
              )}
            </div>
          )}
        </div>

        {showNarrative && (
          <div
            data-wall-scroll
            className="fw-exp-narrative dh-wall-selectable"
            style={layout === "stacked" && spec ? { height: `${spec.narrativeH}px` } : undefined}
            onPointerDown={(e) => e.stopPropagation()}
            onMouseDown={(e) => e.stopPropagation()}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="fw-exp-meta-row">
              {item.chapter && (
                <span className="dh-gal-mono text-[10.5px] tracking-wider" style={{ color: "var(--gal-accent)" }}>
                  {item.chapter}
                </span>
              )}
              {item.location_label && (
                <span className="inline-flex items-center gap-0.5">
                  <MapPin className="size-3" />
                  {item.location_label}
                </span>
              )}
              {item.caption_source === "user" && (
                <span
                  data-caption-source="user"
                  className="rounded-full px-2 py-0.5 text-[10px] font-medium"
                  style={{ background: "var(--gal-accent-soft)", color: "var(--gal-accent)" }}
                >
                  手写说明
                </span>
              )}
              {item.caption_source === "ai" && (
                <span
                  data-caption-source="ai"
                  className="inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[10px]"
                  style={{ borderColor: "var(--gal-border-strong)", color: "var(--gal-ink-2)" }}
                >
                  <Sparkles className="size-2.5" style={{ color: "var(--gal-accent)" }} />
                  AI 解读
                </span>
              )}
              {item.hidden && (
                <span className="inline-flex items-center gap-1 rounded-full bg-black/65 px-2 py-0.5 text-[10px] text-white">
                  <EyeOff className="size-2.5" /> 已隐藏
                </span>
              )}
            </div>

            {item.caption ? (
              <p className="fw-exp-caption">{item.caption}</p>
            ) : (
              editOpen && (
                <p className="m-0 text-[12px] italic" style={{ color: "var(--gal-ink-3)" }}>
                  记录这一刻的光影与故事，或点击下方「AI 写说明」。
                </p>
              )
            )}

            {item.ai_tags && item.ai_tags.length > 0 && (
              <div className="flex flex-wrap items-center gap-1.5" data-ai-tags-row>
                {item.ai_tags.map((tag) => (
                  <button
                    key={tag}
                    type="button"
                    data-ai-tag={tag}
                    onClick={() => onSearchTag?.(tag)}
                    className="dh-gal-ai-tag rounded-full px-2 py-0.5 text-[11px] font-medium"
                    title={`搜索「${tag}」`}
                  >
                    #{tag}
                  </button>
                ))}
              </div>
            )}

            {watermarkStyle === "none" && exifTokens.length > 0 && (
              <div className="fw-exp-exif">
                {exifTokens.map((tok, i) => (
                  <span key={i}>{tok}</span>
                ))}
              </div>
            )}

            {editOpen && gallery.can_edit && gallery.id != null && (
              <PhotoEditPanel
                galleryId={gallery.id}
                item={item}
                isCover={gallery.cover_path === item.rel}
                aiVisionConfigured={gallery.search_capabilities?.ai_vision_configured}
                onUpdated={onPhotoUpdated}
                compact
              />
            )}
          </div>
        )}
      </div>
    </>
  );
}

// ---- Mobile Helpers ----

function MobileChapterSection({
  index,
  title,
  photos,
  guestToken,
  needsAdminAuth,
  onSelect,
}: {
  index: number;
  title: string;
  photos: PublicPhotoItem[];
  guestToken: string | null;
  needsAdminAuth: boolean;
  onSelect: (rel: string) => void;
}) {
  return (
    <>
      <div className="fw-mhead" data-wall-district={title}>
        <span className="fw-mhead-title">
          <span className="dh-gal-mono mr-1.5 text-[11px]" style={{ color: "var(--gal-accent)" }}>
            {String(index + 1).padStart(2, "0")}
          </span>
          {title}
        </span>
        <span className="fw-mhead-cnt">{photos.length} 帧</span>
      </div>
      {photos.map((item, i) => {
        const wide = item.featured || (i === 0 && photos.length >= 3);
        return (
          <button
            key={item.rel}
            type="button"
            data-wall-card={item.rel}
            data-media-kind={getMediaKind(item)}
            onClick={() => onSelect(item.rel)}
            className={`fw-mcard${wide ? " fw-mcard-wide" : ""}`}
          >
            <div className="fw-mmedia" style={{ background: item.dominant_color ?? "var(--fw-bg-alt)" }}>
              <GalleryMediaVisual
                item={item}
                guestToken={guestToken}
                needsAdminAuth={needsAdminAuth}
                className="fw-mposter"
              />
            </div>
            <div className="fw-mmeta">
              <strong className="fw-mtitle">{photoDisplayTitle(item)}</strong>
              <span className="fw-mdate">
                {[formatTakenDate(item.taken_at ?? item.modified_unix), item.location_label]
                  .filter(Boolean)
                  .join(" · ")}
              </span>
            </div>
          </button>
        );
      })}
    </>
  );
}

function MobileNarrativeBody({
  gallery,
  item,
  watermarkStyle,
  guestToken,
  needsAdminAuth,
  editOpen,
  onToggleEdit,
  onOpenInDeck,
  onOpenLightbox,
  onFindSimilar,
  onSearchTag,
  onPhotoUpdated,
}: {
  gallery: PublicGalleryDetail;
  item: PublicPhotoItem;
  watermarkStyle: WatermarkFrameStyle;
  guestToken: string | null;
  needsAdminAuth: boolean;
  editOpen: boolean;
  onToggleEdit: () => void;
  onOpenInDeck: () => void;
  onOpenLightbox: () => void;
  onFindSimilar?: () => void;
  onSearchTag?: (tag: string) => void;
  onPhotoUpdated: (updated: PublicPhotoItem, setAsCover?: boolean) => void;
}) {
  const isImage = isImageItem(item);
  const isVideo = isVideoItem(item);
  const title = photoDisplayTitle(item);
  const dateStr = formatTakenDate(item.taken_at ?? item.modified_unix);
  const durStr = !isImage ? formatDuration(item.duration_secs) : "";
  const exifTokens = isImage && gallery.show_exif ? formatExifTokens(item.exif) : [];
  const origSrc =
    gallery.allow_download && item.original_url
      ? withGalleryImgAuth(item.original_url, { guestToken, needsAdminAuth })
      : null;

  return (
    <div className="dh-wall-selectable flex flex-col gap-3">
      <div>
        <div className="flex flex-wrap items-center gap-1.5 text-[11.5px]" style={{ color: "var(--gal-ink-3)" }}>
          {dateStr && <span className="dh-gal-mono">{dateStr}</span>}
          {durStr && <span className="dh-gal-mono">· {durStr}</span>}
          {item.location_label && (
            <span className="inline-flex items-center gap-0.5">
              <MapPin className="size-3" />
              {item.location_label}
            </span>
          )}
          {item.featured && (
            <span className="inline-flex items-center gap-0.5 text-[#c88a12]">
              <Star className="size-3" fill="currentColor" />
              精选
            </span>
          )}
          {item.caption_source === "user" && (
            <span
              data-caption-source="user"
              className="rounded-full px-2 py-0.5 text-[10px] font-medium"
              style={{ background: "var(--gal-accent-soft)", color: "var(--gal-accent)" }}
            >
              手写说明
            </span>
          )}
          {item.caption_source === "ai" && (
            <span
              data-caption-source="ai"
              className="inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[10px]"
              style={{ borderColor: "var(--gal-border-strong)", color: "var(--gal-ink-2)" }}
            >
              <Sparkles className="size-2.5" style={{ color: "var(--gal-accent)" }} />
              AI 解读
            </span>
          )}
        </div>
        <h3 className="dh-gal-serif mt-1 text-[20px] leading-snug font-medium tracking-tight">{title}</h3>
      </div>

      {item.caption ? (
        <p className="text-[13.5px] leading-relaxed whitespace-pre-wrap" style={{ color: "var(--gal-ink-2)" }}>
          {item.caption}
        </p>
      ) : (
        <p className="text-[12.5px] italic" style={{ color: "var(--gal-ink-3)" }}>
          {gallery.can_edit ? "暂无图像说明，点击下方「编辑说明」记录这一刻的故事。" : "静默帧 · 无附加文字说明"}
        </p>
      )}

      {item.ai_tags && item.ai_tags.length > 0 && (
        <div className="flex flex-wrap items-center gap-1.5" data-ai-tags-row>
          {item.ai_tags.map((tag) => (
            <button
              key={tag}
              type="button"
              data-ai-tag={tag}
              onClick={() => onSearchTag?.(tag)}
              className="dh-gal-ai-tag rounded-full px-2 py-0.5 text-[11px] font-medium"
            >
              #{tag}
            </button>
          ))}
        </div>
      )}

      {watermarkStyle === "none" && exifTokens.length > 0 && (
        <div className="fw-exp-exif">
          {exifTokens.map((tok, i) => (
            <span key={i}>{tok}</span>
          ))}
        </div>
      )}

      <div className="flex flex-wrap items-center gap-1.5 pt-1">
        <button
          type="button"
          data-open-in-deck
          onClick={onOpenInDeck}
          className="inline-flex h-8 items-center gap-1.5 rounded-full px-3 text-xs font-medium transition"
          style={{ background: "var(--gal-btn-dark-bg)", color: "var(--gal-btn-dark-fg)" }}
        >
          <Layers className="size-3.5" />
          切入相纸叠卡
        </button>

        {onFindSimilar && (
          <button
            type="button"
            data-wall-similar-btn
            onClick={onFindSimilar}
            className="inline-flex h-8 items-center gap-1 rounded-full border px-2.5 text-xs font-medium transition"
            style={{
              borderColor: "var(--gal-accent)",
              background: "var(--gal-accent-soft)",
              color: "var(--gal-accent)",
            }}
          >
            <Sparkles className="size-3.5" />
            找相似
          </button>
        )}

        {(isImage || isVideo) && (
          <button
            type="button"
            onClick={onOpenLightbox}
            className="inline-flex h-8 items-center gap-1 rounded-full border px-2.5 text-xs font-medium transition"
            style={{ borderColor: "var(--gal-border-strong)", color: "var(--gal-ink-2)" }}
          >
            <ZoomIn className="size-3.5" />
            {isVideo ? "大图播放" : "大图"}
          </button>
        )}

        {origSrc && (
          <a
            href={origSrc}
            download={item.name}
            data-download-original
            className="inline-flex h-8 items-center gap-1 rounded-full border px-2.5 text-xs font-medium transition"
            style={{ borderColor: "var(--gal-border-strong)", color: "var(--gal-ink-2)" }}
          >
            <Download className="size-3.5" />
            {isImage ? "原图" : "下载"}
          </a>
        )}

        {gallery.can_edit && gallery.id != null && (
          <button
            type="button"
            data-wall-edit-btn
            onClick={onToggleEdit}
            className="inline-flex h-8 items-center gap-1 rounded-full border px-2.5 text-xs font-medium transition"
            style={{
              borderColor: editOpen ? "var(--gal-accent)" : "var(--gal-border-strong)",
              color: editOpen ? "var(--gal-accent)" : "var(--gal-ink-2)",
              background: editOpen ? "var(--gal-accent-soft)" : "transparent",
            }}
          >
            <Pencil className="size-3.5" />
            {editOpen ? "收起编辑" : "编辑说明"}
          </button>
        )}
      </div>

      {editOpen && gallery.can_edit && gallery.id != null && (
        <PhotoEditPanel
          galleryId={gallery.id}
          item={item}
          isCover={gallery.cover_path === item.rel}
          aiVisionConfigured={gallery.search_capabilities?.ai_vision_configured}
          onUpdated={onPhotoUpdated}
          compact
        />
      )}
    </div>
  );
}
