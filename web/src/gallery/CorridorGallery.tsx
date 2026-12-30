import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  Calendar,
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Compass,
  Download,
  EyeOff,
  Layers,
  LayoutGrid,
  MapPin,
  Maximize2,
  Pencil,
  RotateCcw,
  Sparkles,
  Star,
  X,
} from "lucide-react";
import {
  formatExifTokens,
  formatTakenDate,
  photoDisplayTitle,
  useReducedMotion,
  withGalleryImgAuth,
  type GalleryThemeMode,
  type GalleryViewMode,
  type PublicGalleryDetail,
  type PublicPhotoItem,
} from "../lib/gallery";
import {
  formatDuration,
  galleryPlayback,
  getMediaKind,
  isImageItem,
  isVideoItem,
  resolveInitialItemIndex,
  shouldPlayerOwnArrowKeys,
} from "../lib/galleryMedia";
import { GalleryMediaVisual } from "./GalleryMediaTile";
import { GalleryPublicPlayer } from "./GalleryPublicPlayer";
import {
  createCorridorEngine,
  getGlobalCorridorWebGLHealth,
  PY,
  R_IN,
  R_OUT,
  SINGLE_RING_MAX,
  WALK_D,
  WALK_POSE,
  type CorridorCamera,
  type CorridorEngine,
  type CorridorSlot,
  type ProjectedRect,
} from "./corridorEngine";
import { PhotoEditPanel } from "./PhotoEditPanel";
import { GalleryResultFilmstrip, type ActiveResultSession } from "./GalleryResultFilmstrip";
import { preloadGalleryImage, ProgressivePhotoImg } from "./ProgressivePhotoImg";
import { CameraBrandMark, detectCameraBrand } from "./cameraBrands";

// ---- Month Classification & Formatting (matches SpatialWall semantics) ----

export interface CorridorMonthGroup {
  key: string; // "YYYY-MM" | "undated"
  label: string; // "2025年08月" | "未标注日期"
  shortLabel: string; // "2025-08" | "未标注"
  count: number;
  firstIndex: number; // first occurrence index in gallery.items
}

function getPhotoMonthKey(item: PublicPhotoItem): string {
  const ts = item.taken_at ?? item.modified_unix;
  if (typeof ts !== "number" || !Number.isFinite(ts) || ts <= 0) return "undated";
  const d = new Date(ts * 1000);
  if (Number.isNaN(d.getTime())) return "undated";
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, "0");
  return `${y}-${m}`;
}

function formatMonthLabel(ym: string): string {
  if (ym === "undated") return "未标注日期";
  const match = /^(\d{4})-(\d{2})$/.exec(ym);
  if (!match) return ym;
  return `${match[1]}年${match[2]}月`;
}

function formatMonthShort(ym: string): string {
  if (ym === "undated") return "未标注";
  return ym;
}

function buildMonthGroups(items: PublicPhotoItem[]): CorridorMonthGroup[] {
  const map = new Map<string, CorridorMonthGroup>();
  for (let i = 0; i < items.length; i++) {
    const key = getPhotoMonthKey(items[i]);
    const existing = map.get(key);
    if (existing) {
      existing.count += 1;
    } else {
      map.set(key, {
        key,
        label: formatMonthLabel(key),
        shortLabel: formatMonthShort(key),
        count: 1,
        firstIndex: i,
      });
    }
  }
  const list = Array.from(map.values());
  // Keep exhibition order, placing "undated" at the end when mixed with dated months
  const dated = list.filter((g) => g.key !== "undated");
  const undated = list.filter((g) => g.key === "undated");
  return [...dated, ...undated];
}

function shortAngle(from: number, to: number): number {
  let d = (to - from) % (Math.PI * 2);
  if (d > Math.PI) d -= Math.PI * 2;
  if (d < -Math.PI) d += Math.PI * 2;
  return from + d;
}

interface GlideAnim {
  from: CorridorCamera;
  to: CorridorCamera;
  start: number;
  dur: number;
  mode: "intro" | "focus" | "walk";
}

declare global {
  interface Window {
    __dhCorridorHealth?: () => ReturnType<typeof getGlobalCorridorWebGLHealth>;
  }
}

/**
 * View 3: 3D Curved Print Gallery (`corridor`), modeled after `web-ms-print-gallery`.
 * Stage 7 (RHEA-349) Plan A:
 *   - Defaults to "All Dates" (全部日期) continuous gallery instead of splitting into 20+ chapter rooms.
 *   - <= 18 photos: stable single-ring layout; > 18 photos: seamless Virtual Sliding Ring with bounded
 *     WebGL texture LRU cache (max 48 photos + 48 plaques) and matching 2D Canvas fallback.
 *   - Compact bottom bar showing live strolling date/progress + optional month filter & quick jump.
 */
export function CorridorGallery({
  gallery,
  themeMode,
  guestToken,
  editMode,
  initialRel,
  hasMediaFilterBar,
  lightboxOpen,
  focusRequest,
  onConsumeFocusRequest,
  clearMonthSeq,
  activeResultSession,
  onActiveRelChange,
  onSelectResultPhoto,
  onLoadMoreResults,
  onOpenSearch,
  onClearResults,
  onSwitchView,
  onOpenLightbox,
  onPhotoUpdated,
  onFindSimilar,
  onSearchTag,
  onAuthRequired,
}: {
  gallery: PublicGalleryDetail;
  themeMode: GalleryThemeMode;
  guestToken: string | null;
  editMode: boolean;
  initialRel?: string | null;
  hasMediaFilterBar?: boolean;
  lightboxOpen?: boolean;
  focusRequest?: { rel: string; seq: number } | null;
  onConsumeFocusRequest?: (seq: number) => void;
  clearMonthSeq?: number;
  activeResultSession?: ActiveResultSession | null;
  onActiveRelChange?: (rel: string | null) => void;
  onSelectResultPhoto?: (rel: string) => void;
  onLoadMoreResults?: () => void;
  onOpenSearch?: () => void;
  onClearResults?: () => void;
  onSwitchView: (next: GalleryViewMode, focusRel?: string) => void;
  onOpenLightbox: (rel: string) => void;
  onPhotoUpdated: (updated: PublicPhotoItem, setAsCover?: boolean) => void;
  onFindSimilar?: (item: PublicPhotoItem) => void;
  onSearchTag?: (tag: string) => void;
  onAuthRequired?: () => void;
}) {
  const reducedMotion = useReducedMotion();
  const reducedRef = useRef(reducedMotion);
  reducedRef.current = reducedMotion;

  const needsAdminAuth = gallery.can_edit && (gallery.visibility !== "public" || gallery.items.some((i) => i.hidden));
  const resolveUrl = useCallback(
    (raw: string | null | undefined) => withGalleryImgAuth(raw, { guestToken, needsAdminAuth }),
    [guestToken, needsAdminAuth],
  );
  const resolveUrlRef = useRef(resolveUrl);
  resolveUrlRef.current = resolveUrl;

  // Month groups across the active gallery items (default: "" = All Dates)
  const monthGroups = useMemo(() => buildMonthGroups(gallery.items), [gallery.items]);
  const [selectedMonth, setSelectedMonth] = useState<string>("");
  const [monthMenuOpen, setMonthMenuOpen] = useState(false);

  // Auto-reset month filter if upstream search/filter removes all photos of the selected month
  const effectiveMonth = useMemo(() => {
    if (!selectedMonth) return "";
    return monthGroups.some((g) => g.key === selectedMonth) ? selectedMonth : "";
  }, [selectedMonth, monthGroups]);

  useEffect(() => {
    if (selectedMonth && !effectiveMonth) {
      setSelectedMonth("");
    }
  }, [selectedMonth, effectiveMonth]);

  // Clear stale month filter whenever a new search fires so results aren't unexpectedly truncated
  const lastClearMonthSeqRef = useRef(clearMonthSeq ?? 0);
  useEffect(() => {
    const seq = clearMonthSeq ?? 0;
    if (seq > lastClearMonthSeqRef.current) {
      lastClearMonthSeqRef.current = seq;
      setSelectedMonth("");
      setMonthMenuOpen(false);
    }
  }, [clearMonthSeq]);

  const activeItems = useMemo(() => {
    if (!effectiveMonth) return gallery.items;
    return gallery.items.filter((it) => getPhotoMonthKey(it) === effectiveMonth);
  }, [gallery.items, effectiveMonth]);

  // Structural key so metadata-only edits never recreate the WebGL context or reset camera!
  const activeStructureKey = useMemo(
    () => `${effectiveMonth}::${activeItems.map((p) => p.rel).join("\0")}`,
    [effectiveMonth, activeItems],
  );
  const activeItemsRef = useRef(activeItems);
  activeItemsRef.current = activeItems;

  const stageRef = useRef<HTMLDivElement>(null);
  const viewportRef = useRef<HTMLDivElement>(null);
  const pillRef = useRef<HTMLDivElement>(null);
  const detailImgBoxRef = useRef<HTMLDivElement>(null);
  const monthPickerRef = useRef<HTMLDivElement>(null);

  const engineRef = useRef<CorridorEngine | null>(null);
  const [engineKind, setEngineKind] = useState<"webgl" | "fallback2d">("webgl");
  const [fallbackReason, setFallbackReason] = useState<"unsupported" | "context_lost" | null>(null);
  const [fallbackDismissed, setFallbackDismissed] = useState(false);
  const [forceFallback2D, setForceFallback2D] = useState(false);

  const [entered, setEntered] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [hovering, setHovering] = useState(false);
  const [focusedPhotoIdx, setFocusedPhotoIdx] = useState<number | null>(null);
  const focusedSlotRef = useRef<CorridorSlot | null>(null);

  // Live strolling cursor index (0..activeItems.length-1), initialized from initialRel so mount never clobbers anchorRel
  const initialStructureKeyRef = useRef(activeStructureKey);
  const initialCursorIdx = resolveInitialItemIndex(activeItems, initialRel);
  const [cursorPhotoIdx, setCursorPhotoIdx] = useState(initialCursorIdx);
  const cursorIdxRef = useRef(initialCursorIdx);

  // Detail narrative overlay state
  const [detailPhotoIdx, setDetailPhotoIdx] = useState<number | null>(null);
  const [detailContentReady, setDetailContentReady] = useState(false);
  const [flyingActive, setFlyingActive] = useState(false);
  const [inlineEditOpen, setInlineEditOpen] = useState(false);
  const detailOpenRef = useRef(false);
  detailOpenRef.current = detailPhotoIdx !== null;

  useEffect(() => {
    if (!editMode) setInlineEditOpen(false);
  }, [editMode]);

  // Close month popover when clicking outside
  useEffect(() => {
    if (!monthMenuOpen) return;
    const onOutside = (e: PointerEvent) => {
      const target = e.target as Node | null;
      if (target && monthPickerRef.current?.contains(target)) return;
      setMonthMenuOpen(false);
    };
    window.addEventListener("pointerdown", onOutside, true);
    return () => window.removeEventListener("pointerdown", onOutside, true);
  }, [monthMenuOpen]);

  // Camera & motion state (kept in refs for 60fps zero-re-render rAF loop)
  const camRef = useRef<CorridorCamera>({
    th: WALK_D + 0.16,
    r: WALK_POSE.r - 0.35,
    yaw: WALK_POSE.yaw,
    y: WALK_POSE.y,
    pitch: WALK_POSE.pitch,
  });
  const targetThRef = useRef<number>(WALK_D);
  const glideRef = useRef<GlideAnim | null>(null);
  const themeRef = useRef<GalleryThemeMode>(themeMode);
  themeRef.current = themeMode;

  // Expose health hook for automated WebGL verification
  useEffect(() => {
    window.__dhCorridorHealth = getGlobalCorridorWebGLHealth;
    return () => {
      window.__dhCorridorHealth = getGlobalCorridorWebGLHealth;
    };
  }, []);

  const startGlide = useCallback((to: CorridorCamera, dur: number, mode: GlideAnim["mode"]) => {
    if (reducedRef.current || dur <= 0) {
      camRef.current = { ...to };
      targetThRef.current = to.th;
      glideRef.current = null;
      return;
    }
    glideRef.current = {
      from: { ...camRef.current },
      to: { ...to },
      start: performance.now(),
      dur,
      mode,
    };
  }, []);

  const hidePill = useCallback(() => {
    if (pillRef.current) pillRef.current.dataset.show = "false";
  }, []);

  const focusOnSlot = useCallback(
    (slot: CorridorSlot, opts?: { targetTh?: number; teleport?: boolean }) => {
      const eng = engineRef.current;
      focusedSlotRef.current = slot;
      setFocusedPhotoIdx(slot.photoIndex);
      setMonthMenuOpen(false);
      eng?.upgradePhotoToLarge(slot.photoIndex);

      const th =
        opts?.targetTh ??
        (eng?.virtualMode ? slot.virtualAngle : shortAngle(camRef.current.th, slot.angle));
      const isNarrow = (stageRef.current?.clientWidth ?? 1200) < 640;
      const dist = isNarrow ? Math.min(4.9, slot.focusDist * 1.08) : slot.focusDist;
      const targetR =
        slot.wall === "out"
          ? Math.max(R_IN + 1.35, R_OUT - dist)
          : Math.min(R_OUT - 1.35, R_IN + dist);

      if (opts?.teleport) {
        // Arrive smoothly without multi-lap dizzying spin
        camRef.current = {
          ...WALK_POSE,
          th: th + (reducedRef.current ? 0 : 0.22),
        };
        targetThRef.current = th;
        eng?.syncToCamera(th);
      }

      const to: CorridorCamera = {
        th,
        r: targetR,
        yaw: slot.wall === "out" ? Math.PI / 2 : -Math.PI / 2,
        y: PY - 0.34,
        pitch: 0.02,
      };
      startGlide(to, opts?.teleport ? 650 : 950, "focus");
    },
    [startGlide],
  );

  const stepBack = useCallback(() => {
    if (!focusedSlotRef.current) return;
    focusedSlotRef.current = null;
    setFocusedPhotoIdx(null);
    hidePill();
    targetThRef.current = camRef.current.th + WALK_D;
    startGlide({ th: targetThRef.current, ...WALK_POSE }, 950, "walk");
  }, [hidePill, startGlide]);

  const interruptIntroIfActive = useCallback(() => {
    if (glideRef.current?.mode === "intro") {
      camRef.current = { ...WALK_POSE, th: camRef.current.th };
      targetThRef.current = camRef.current.th;
      glideRef.current = null;
    }
  }, []);

  const stepSlot = useCallback(
    (dir: -1 | 1) => {
      if (detailOpenRef.current) return;
      const eng = engineRef.current;
      if (!eng) return;
      interruptIntroIfActive();
      setMonthMenuOpen(false);
      if (focusedSlotRef.current) {
        const n = activeItemsRef.current.length;
        if (n <= 1) return;
        const nextPhotoIdx = (focusedSlotRef.current.photoIndex + dir + n) % n;
        const prepared = eng.findOrPrepareSlotForPhoto(nextPhotoIdx, camRef.current.th);
        if (prepared) {
          focusOnSlot(prepared.slot, { targetTh: prepared.targetTh, teleport: prepared.teleport });
          return;
        }
      }
      const step = eng.photoStepAngle;
      targetThRef.current = (Math.round((targetThRef.current - WALK_D) / step) - dir) * step + WALK_D;
      if (reducedRef.current) {
        camRef.current.th = targetThRef.current;
        const nextCursor = eng.syncToCamera(camRef.current.th);
        if (nextCursor !== cursorIdxRef.current) {
          cursorIdxRef.current = nextCursor;
          setCursorPhotoIdx(nextCursor);
        }
      }
    },
    [focusOnSlot, interruptIntroIfActive],
  );

  const jumpToMonthInAllDates = useCallback(
    (monthKey: string) => {
      const group = monthGroups.find((g) => g.key === monthKey);
      const eng = engineRef.current;
      if (!group || !eng) return;
      setMonthMenuOpen(false);
      focusedSlotRef.current = null;
      setFocusedPhotoIdx(null);
      hidePill();
      interruptIntroIfActive();

      const { targetTh, teleport } = eng.computeWalkTargetForPhoto(group.firstIndex, camRef.current.th);
      if (teleport) {
        camRef.current = {
          ...WALK_POSE,
          th: targetTh + (reducedRef.current ? 0 : 0.26),
        };
        targetThRef.current = targetTh;
        eng.syncToCamera(targetTh);
        startGlide({ th: targetTh, ...WALK_POSE }, 720, "walk");
      } else {
        targetThRef.current = targetTh;
        startGlide({ th: targetTh, ...WALK_POSE }, 720, "walk");
      }
      cursorIdxRef.current = group.firstIndex;
      setCursorPhotoIdx(group.firstIndex);
    },
    [hidePill, interruptIntroIfActive, monthGroups, startGlide],
  );

  // Open detail narrative page with 300ms cubic-bezier(.25,.75,.25,1) fly-in
  const flyTimerRef = useRef<number>(0);
  const flyerElRef = useRef<HTMLDivElement | null>(null);

  const cleanupFlyer = useCallback(() => {
    window.clearTimeout(flyTimerRef.current);
    if (flyerElRef.current) {
      flyerElRef.current.remove();
      flyerElRef.current = null;
    }
    setFlyingActive(false);
  }, []);

  const openDetailForPhoto = useCallback(
    (photoIdx: number, fromRect?: ProjectedRect | null) => {
      const photo = activeItemsRef.current[photoIdx];
      if (!photo) return;
      cleanupFlyer();
      hidePill();
      setMonthMenuOpen(false);
      engineRef.current?.upgradePhotoToLarge(photoIdx);
      setDetailPhotoIdx(photoIdx);
      setInlineEditOpen(editMode && gallery.can_edit);

      if (reducedRef.current || !fromRect) {
        setDetailContentReady(true);
        return;
      }

      setDetailContentReady(false);
      setFlyingActive(true);
      const lgUrl = resolveUrlRef.current(photo.thumb_lg_url || photo.thumb_sm_url);
      const smUrl = resolveUrlRef.current(photo.thumb_sm_url);
      if (lgUrl) void preloadGalleryImage(lgUrl);

      requestAnimationFrame(() => {
        const stageEl = stageRef.current;
        const destEl = detailImgBoxRef.current;
        if (!stageEl || !destEl) {
          setFlyingActive(false);
          setDetailContentReady(true);
          return;
        }
        const stageRect = stageEl.getBoundingClientRect();
        const destRect = destEl.getBoundingClientRect();

        const flyer = document.createElement("div");
        flyer.className = "dh-cor-flyer";
        const bgLayers = [lgUrl, smUrl]
          .filter((u, i, arr): u is string => Boolean(u) && arr.indexOf(u) === i)
          .map((u) => `url("${u.replace(/"/g, '\\"')}")`);
        flyer.style.backgroundImage = bgLayers.length > 0 ? bgLayers.join(", ") : "none";
        flyer.style.left = `${fromRect.left}px`;
        flyer.style.top = `${fromRect.top}px`;
        flyer.style.width = `${Math.max(40, fromRect.width)}px`;
        flyer.style.height = `${Math.max(40, fromRect.height)}px`;
        stageEl.appendChild(flyer);
        flyerElRef.current = flyer;

        const dx = destRect.left - stageRect.left - fromRect.left;
        const dy = destRect.top - stageRect.top - fromRect.top;
        const sx = destRect.width / Math.max(1, fromRect.width);
        const sy = destRect.height / Math.max(1, fromRect.height);

        const anim = flyer.animate(
          [
            { transform: "translate(0px, 0px) scale(1, 1)" },
            { transform: `translate(${dx}px, ${dy}px) scale(${sx}, ${sy})` },
          ],
          { duration: 300, easing: "cubic-bezier(.25,.75,.25,1)", fill: "forwards" },
        );
        anim.onfinish = () => {
          flyer.remove();
          if (flyerElRef.current === flyer) flyerElRef.current = null;
          setFlyingActive(false);
        };
        flyTimerRef.current = window.setTimeout(() => {
          setDetailContentReady(true);
        }, 160);
      });
    },
    [cleanupFlyer, editMode, gallery.can_edit, hidePill],
  );

  const closeDetailToCorridor = useCallback(() => {
    galleryPlayback.stopAll();
    cleanupFlyer();
    const lastIdx = detailPhotoIdx;
    setDetailPhotoIdx(null);
    setDetailContentReady(false);
    setInlineEditOpen(false);
    const eng = engineRef.current;
    if (eng && lastIdx !== null) {
      const prepared = eng.findOrPrepareSlotForPhoto(lastIdx, camRef.current.th);
      if (prepared) {
        focusOnSlot(prepared.slot, { targetTh: prepared.targetTh, teleport: prepared.teleport });
      }
    }
  }, [cleanupFlyer, detailPhotoIdx, focusOnSlot]);

  // Mount & manage engine lifecycle per active item slice / fallback mode
  useEffect(() => {
    const vp = viewportRef.current;
    if (!vp) return;

    focusedSlotRef.current = null;
    setFocusedPhotoIdx(null);
    setDetailPhotoIdx(null);
    setDetailContentReady(false);
    setMonthMenuOpen(false);
    setEntered(false);
    hidePill();

    const shouldRestoreInitial = Boolean(
      initialRel && activeStructureKey === initialStructureKeyRef.current,
    );
    const initialIdx = shouldRestoreInitial
      ? activeItemsRef.current.findIndex((it) => it.rel === initialRel)
      : -1;
    const startIdx = initialIdx >= 0 ? initialIdx : 0;
    cursorIdxRef.current = startIdx;
    setCursorPhotoIdx(startIdx);

    const engine = createCorridorEngine({
      container: vp,
      photos: activeItemsRef.current,
      theme: themeRef.current,
      resolveUrl: (raw) => resolveUrlRef.current(raw),
      forceFallback2D,
      onContextLost: () => {
        setFallbackReason("context_lost");
        setFallbackDismissed(false);
        setForceFallback2D(true);
      },
    });

    engineRef.current = engine;
    setEngineKind(engine.kind);
    if (engine.kind === "fallback2d" && !forceFallback2D) {
      setFallbackReason("unsupported");
      setFallbackDismissed(false);
    }

    // Entry camera pose + 1400ms exponential ease-out push-in (1 - 2^(-10t)),
    // or jump directly to `initialRel` when preserving position across view switches.
    if (initialIdx > 0) {
      const walk = engine.computeWalkTargetForPhoto(initialIdx, WALK_D);
      camRef.current = { ...WALK_POSE, th: walk.targetTh };
      targetThRef.current = walk.targetTh;
      engine.syncToCamera(walk.targetTh);
      cursorIdxRef.current = initialIdx;
      setCursorPhotoIdx(initialIdx);
      glideRef.current = null;
    } else {
      camRef.current = {
        th: WALK_D + (reducedRef.current ? 0 : 0.16),
        r: WALK_POSE.r - (reducedRef.current ? 0 : 0.35),
        yaw: WALK_POSE.yaw,
        y: WALK_POSE.y,
        pitch: WALK_POSE.pitch,
      };
      targetThRef.current = WALK_D;
      startGlide({ th: WALK_D, ...WALK_POSE }, 1400, "intro");
    }

    const enterRaf = requestAnimationFrame(() => setEntered(true));

    const ro = new ResizeObserver(() => engine.resize());
    ro.observe(vp);

    // Main 60fps animation loop
    let rafId = 0;
    let lastTs = performance.now();
    const tick = (now: number) => {
      const dt = Math.min(0.05, Math.max(0.001, (now - lastTs) / 1000));
      lastTs = now;

      if (!detailOpenRef.current) {
        const cam = camRef.current;
        const glide = glideRef.current;
        if (glide) {
          const t = Math.min(1, (now - glide.start) / Math.max(1, glide.dur));
          if (glide.mode === "intro") {
            const e = t >= 1 ? 1 : 1 - Math.pow(2, -10 * t);
            cam.th = glide.from.th + (glide.to.th - glide.from.th) * e;
            cam.r = glide.from.r + (glide.to.r - glide.from.r) * e;
          } else {
            const eTh = 1 - Math.pow(1 - t, 4);
            const eYaw = 1 - Math.pow(1 - t, 2);
            const ePos = 1 - Math.pow(1 - t, 3);
            cam.th = glide.from.th + (glide.to.th - glide.from.th) * eTh;
            cam.yaw = glide.from.yaw + (glide.to.yaw - glide.from.yaw) * eYaw;
            cam.r = glide.from.r + (glide.to.r - glide.from.r) * ePos;
            cam.y = glide.from.y + (glide.to.y - glide.from.y) * ePos;
            cam.pitch = glide.from.pitch + (glide.to.pitch - glide.from.pitch) * ePos;
          }
          if (t >= 1) {
            camRef.current = { ...glide.to };
            targetThRef.current = glide.to.th;
            glideRef.current = null;
          }
        } else if (!focusedSlotRef.current) {
          if (reducedRef.current) {
            cam.th = targetThRef.current;
          } else {
            cam.th += (targetThRef.current - cam.th) * (1 - Math.exp(-dt / 0.36));
          }
        }

        const floatY =
          !reducedRef.current && !focusedSlotRef.current && !glideRef.current
            ? Math.sin(now * 0.001 * 0.85) * 0.018
            : 0;
        engine.render(camRef.current, now * 0.001, floatY);

        const stats = engine.getStats();
        const nextCursor = focusedSlotRef.current ? focusedSlotRef.current.photoIndex : stats.cursorIndex;
        if (nextCursor !== cursorIdxRef.current) {
          cursorIdxRef.current = nextCursor;
          setCursorPhotoIdx(nextCursor);
        }

        // Update lightweight DOM telemetry attributes for automated verification without React re-renders
        const stEl = stageRef.current;
        if (stEl) {
          stEl.dataset.corridorCamTh = camRef.current.th.toFixed(4);
          stEl.dataset.corridorCamR = camRef.current.r.toFixed(2);
          stEl.dataset.corridorCursorIndex = String(nextCursor);
          stEl.dataset.webglTexturesActive = String(stats.texturesActive);
          stEl.dataset.webglPhotoTexturesActive = String(stats.photoTexturesActive);
          stEl.dataset.webglPlaqueTexturesActive = String(stats.plaqueTexturesActive);
          stEl.dataset.webglTexturesEvicted = String(stats.texturesEvicted);
        }
      }

      rafId = requestAnimationFrame(tick);
    };
    rafId = requestAnimationFrame(tick);

    return () => {
      galleryPlayback.stopAll();
      cancelAnimationFrame(enterRaf);
      cancelAnimationFrame(rafId);
      ro.disconnect();
      cleanupFlyer();
      engine.dispose();
      if (engineRef.current === engine) engineRef.current = null;
    };
  }, [activeStructureKey, forceFallback2D, cleanupFlyer, hidePill, startGlide]); // eslint-disable-line react-hooks/exhaustive-deps

  // Live theme sync without losing WebGL context or camera state
  useEffect(() => {
    engineRef.current?.setTheme(themeMode);
  }, [themeMode]);

  // Sync in-place photo metadata edits (title/location/featured) onto wall plaques without rebuilding engine
  useEffect(() => {
    const eng = engineRef.current;
    if (!eng) return;
    activeItems.forEach((p, idx) => {
      eng.updatePhotoMeta(idx, p);
    });
  }, [activeItems]);

  // External focus jump (e.g. clicking a hit inside SimilarPanel or Search)
  const lastFocusSeqRef = useRef(0);
  const pendingFocusRelRef = useRef<string | null>(null);

  const jumpToActivePhoto = useCallback(
    (idxInActive: number) => {
      const eng = engineRef.current;
      if (eng) {
        const prepared = eng.findOrPrepareSlotForPhoto(idxInActive, camRef.current.th);
        if (prepared) {
          focusOnSlot(prepared.slot, { targetTh: prepared.targetTh, teleport: prepared.teleport });
        }
        eng.upgradePhotoToLarge(idxInActive);
      }
      cursorIdxRef.current = idxInActive;
      setCursorPhotoIdx(idxInActive);
      setDetailPhotoIdx(idxInActive);
      setDetailContentReady(true);
    },
    [focusOnSlot],
  );

  useEffect(() => {
    if (!focusRequest || focusRequest.seq <= lastFocusSeqRef.current) return;
    lastFocusSeqRef.current = focusRequest.seq;
    onConsumeFocusRequest?.(focusRequest.seq);
    const existsInGallery = gallery.items.some((it) => it.rel === focusRequest.rel);
    if (!existsInGallery) return;

    const idxInActive = activeItems.findIndex((it) => it.rel === focusRequest.rel);
    if (idxInActive >= 0) {
      jumpToActivePhoto(idxInActive);
    } else {
      // Auto-switch back to All Dates when current month filter excludes target photo
      pendingFocusRelRef.current = focusRequest.rel;
      setSelectedMonth("");
    }
  }, [focusRequest, onConsumeFocusRequest, gallery.items, activeItems, jumpToActivePhoto]);

  useEffect(() => {
    const pending = pendingFocusRelRef.current;
    if (!pending) return;
    const idxInActive = activeItems.findIndex((it) => it.rel === pending);
    if (idxInActive >= 0) {
      pendingFocusRelRef.current = null;
      const id = requestAnimationFrame(() => jumpToActivePhoto(idxInActive));
      return () => cancelAnimationFrame(id);
    }
  }, [activeStructureKey, activeItems, jumpToActivePhoto]);

  // Pointer & wheel interaction handlers on the 3D viewport
  useEffect(() => {
    const vp = viewportRef.current;
    if (!vp) return;

    const onWheel = (e: WheelEvent) => {
      if (detailOpenRef.current) return;
      e.preventDefault();
      setMonthMenuOpen(false);
      interruptIntroIfActive();
      if (focusedSlotRef.current) stepBack();
      const raw = Math.abs(e.deltaX) > Math.abs(e.deltaY) ? e.deltaX : e.deltaY;
      const d = e.deltaMode === 1 ? raw * 33 : raw;
      targetThRef.current -= d * 0.0016;
      if (reducedRef.current) camRef.current.th = targetThRef.current;
    };

    let drag: { x: number; y: number; th0: number; moved: boolean; pointerId: number } | null = null;

    const onPointerDown = (e: PointerEvent) => {
      if (detailOpenRef.current || e.button !== 0) return;
      drag = { x: e.clientX, y: e.clientY, th0: targetThRef.current, moved: false, pointerId: e.pointerId };
      try {
        vp.setPointerCapture(e.pointerId);
      } catch {
        // ignore synthetic pointer events without active pointerId
      }
    };

    const onPointerMove = (e: PointerEvent) => {
      if (detailOpenRef.current) return;
      const eng = engineRef.current;
      if (!eng) return;

      if (drag && drag.pointerId === e.pointerId) {
        const dx = e.clientX - drag.x;
        const dy = e.clientY - drag.y;
        if (!drag.moved && Math.hypot(dx, dy) > 6) {
          drag.moved = true;
          setDragging(true);
          setMonthMenuOpen(false);
          interruptIntroIfActive();
          if (focusedSlotRef.current) {
            stepBack();
            drag.th0 = targetThRef.current;
          } else {
            drag.th0 = targetThRef.current;
          }
        }
        if (drag.moved) {
          const delta = Math.abs(dx) >= Math.abs(dy) ? dx : dy;
          targetThRef.current = drag.th0 + delta * 0.0024;
          if (reducedRef.current) camRef.current.th = targetThRef.current;
          hidePill();
          return;
        }
      }

      if (e.pointerType === "mouse") {
        const hit = eng.pick(e.clientX, e.clientY);
        setHovering(Boolean(hit));
        const pillEl = pillRef.current;
        const stageEl = stageRef.current;
        if (pillEl && stageEl && hit && focusedSlotRef.current && hit.id === focusedSlotRef.current.id) {
          const r = stageEl.getBoundingClientRect();
          pillEl.style.left = `${e.clientX - r.left}px`;
          pillEl.style.top = `${e.clientY - r.top - 22}px`;
          pillEl.dataset.show = "true";
        } else {
          hidePill();
        }
      }
    };

    const onPointerUp = (e: PointerEvent) => {
      if (!drag || drag.pointerId !== e.pointerId) return;
      const wasMoved = drag.moved;
      drag = null;
      setDragging(false);
      try {
        if (vp.hasPointerCapture(e.pointerId)) vp.releasePointerCapture(e.pointerId);
      } catch {
        // ignore
      }
      if (wasMoved || detailOpenRef.current) return;
      const eng = engineRef.current;
      if (!eng) return;

      const hit = eng.pick(e.clientX, e.clientY);
      if (hit) {
        if (focusedSlotRef.current && hit.id === focusedSlotRef.current.id) {
          openDetailForPhoto(hit.photoIndex, eng.projectRect(hit));
        } else {
          focusOnSlot(hit);
        }
      } else if (focusedSlotRef.current) {
        stepBack();
      }
    };

    const onPointerCancel = () => {
      drag = null;
      setDragging(false);
    };

    vp.addEventListener("wheel", onWheel, { passive: false });
    vp.addEventListener("pointerdown", onPointerDown);
    vp.addEventListener("pointermove", onPointerMove);
    vp.addEventListener("pointerup", onPointerUp);
    vp.addEventListener("pointercancel", onPointerCancel);

    return () => {
      vp.removeEventListener("wheel", onWheel);
      vp.removeEventListener("pointerdown", onPointerDown);
      vp.removeEventListener("pointermove", onPointerMove);
      vp.removeEventListener("pointerup", onPointerUp);
      vp.removeEventListener("pointercancel", onPointerCancel);
    };
  }, [focusOnSlot, hidePill, interruptIntroIfActive, openDetailForPhoto, stepBack]);

  // Keyboard navigation for corridor, month menu, and detail overlay
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented) return;
      if (document.querySelector("[data-gallery-lightbox], [data-similar-panel], [data-gallery-search-panel]")) return;
      const target = e.target as HTMLElement | null;
      const typing =
        target && (target.tagName === "INPUT" || target.tagName === "TEXTAREA" || target.isContentEditable);
      if (typing) {
        if (e.key === "Escape") target.blur();
        return;
      }

      if (detailPhotoIdx !== null) {
        if (e.key === "Escape") {
          if (document.fullscreenElement) return;
          e.preventDefault();
          closeDetailToCorridor();
        } else if (e.key === "ArrowLeft") {
          if (shouldPlayerOwnArrowKeys(e.target)) return;
          e.preventDefault();
          const n = activeItemsRef.current.length;
          if (n > 1) {
            galleryPlayback.stopAll();
            const next = (detailPhotoIdx - 1 + n) % n;
            engineRef.current?.upgradePhotoToLarge(next);
            setDetailPhotoIdx(next);
          }
        } else if (e.key === "ArrowRight") {
          if (shouldPlayerOwnArrowKeys(e.target)) return;
          e.preventDefault();
          const n = activeItemsRef.current.length;
          if (n > 1) {
            galleryPlayback.stopAll();
            const next = (detailPhotoIdx + 1) % n;
            engineRef.current?.upgradePhotoToLarge(next);
            setDetailPhotoIdx(next);
          }
        }
        return;
      }

      if (e.key === "Escape") {
        if (monthMenuOpen) {
          e.preventDefault();
          setMonthMenuOpen(false);
          return;
        }
        if (focusedSlotRef.current) {
          e.preventDefault();
          stepBack();
        }
      } else if (e.key === "Enter") {
        if (focusedSlotRef.current && engineRef.current) {
          e.preventDefault();
          openDetailForPhoto(focusedSlotRef.current.photoIndex, engineRef.current.projectRect(focusedSlotRef.current));
        }
      } else if (e.key === "ArrowRight" || e.key === "ArrowDown") {
        e.preventDefault();
        stepSlot(1);
      } else if (e.key === "ArrowLeft" || e.key === "ArrowUp") {
        e.preventDefault();
        stepSlot(-1);
      }
    };

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [closeDetailToCorridor, detailPhotoIdx, monthMenuOpen, openDetailForPhoto, stepBack, stepSlot]);

  const focusedPhoto = focusedPhotoIdx !== null ? activeItems[focusedPhotoIdx] ?? null : null;
  const detailPhoto = detailPhotoIdx !== null ? activeItems[detailPhotoIdx] ?? null : null;
  const detailIsImage = isImageItem(detailPhoto);
  const detailIsVideo = isVideoItem(detailPhoto);
  const detailSmSrc = detailPhoto ? resolveUrl(detailPhoto.thumb_sm_url) : "";
  const detailLgSrc = detailPhoto ? resolveUrl(detailPhoto.thumb_lg_url || detailPhoto.thumb_sm_url) : "";
  const detailOrigSrc = gallery.allow_download && detailPhoto?.original_url ? resolveUrl(detailPhoto.original_url) : null;
  const detailExif = detailPhoto && detailIsImage && gallery.show_exif ? formatExifTokens(detailPhoto.exif) : [];
  const detailDate = detailPhoto ? formatTakenDate(detailPhoto.taken_at ?? detailPhoto.modified_unix) : "";
  const detailDuration = detailPhoto && !detailIsImage ? formatDuration(detailPhoto.duration_secs) : "";

  // Report current anchor rel upstream so switching views preserves current position
  const activeAnchorRel = detailPhoto?.rel ?? focusedPhoto?.rel ?? activeItems[Math.min(cursorPhotoIdx, Math.max(0, activeItems.length - 1))]?.rel ?? null;
  useEffect(() => {
    onActiveRelChange?.(activeAnchorRel);
  }, [activeAnchorRel, onActiveRelChange]);

  // Preload high-res thumbnail as soon as a 3D frame is focused so opening detail is zero-flash (images only)
  useEffect(() => {
    if (!focusedPhoto || !isImageItem(focusedPhoto)) return;
    const lg = resolveUrl(focusedPhoto.thumb_lg_url);
    if (lg) void preloadGalleryImage(lg);
  }, [focusedPhoto, resolveUrl]);

  // Preload adjacent high-res image frames when browsing detail overlay
  useEffect(() => {
    if (detailPhotoIdx === null || activeItems.length <= 1) return;
    const prev = activeItems[(detailPhotoIdx - 1 + activeItems.length) % activeItems.length];
    const next = activeItems[(detailPhotoIdx + 1) % activeItems.length];
    if (prev && isImageItem(prev)) void preloadGalleryImage(resolveUrl(prev.thumb_lg_url));
    if (next && isImageItem(next)) void preloadGalleryImage(resolveUrl(next.thumb_lg_url));
  }, [detailPhotoIdx, activeItems, resolveUrl]);

  const safeCursorIdx = Math.min(cursorPhotoIdx, Math.max(0, activeItems.length - 1));
  const cursorPhoto = activeItems[safeCursorIdx] ?? null;
  const cursorMonthKey = cursorPhoto ? getPhotoMonthKey(cursorPhoto) : "";
  const cursorMonthLabel = cursorMonthKey ? formatMonthLabel(cursorMonthKey) : "";
  const activeMonthGroup = effectiveMonth ? monthGroups.find((g) => g.key === effectiveMonth) ?? null : null;
  const progressPct = activeItems.length > 0 ? ((safeCursorIdx + 1) / activeItems.length) * 100 : 0;

  const statusLine = effectiveMonth
    ? `仅看 ${activeMonthGroup?.shortLabel ?? effectiveMonth} · 第 ${safeCursorIdx + 1} / ${activeItems.length} 帧`
    : cursorMonthLabel
      ? `全部日期 · ${cursorMonthLabel} · 第 ${safeCursorIdx + 1} / ${activeItems.length} 帧`
      : `全部日期 · 第 ${safeCursorIdx + 1} / ${activeItems.length} 帧`;

  return (
    <div
      ref={stageRef}
      data-corridor-stage
      data-corridor-engine={engineKind}
      data-corridor-virtual={activeItems.length > SINGLE_RING_MAX ? "true" : "false"}
      data-corridor-scope={effectiveMonth || "all"}
      data-corridor-month={effectiveMonth}
      data-corridor-month-count={monthGroups.length}
      data-corridor-total-photos={activeItems.length}
      data-corridor-cursor-index={safeCursorIdx}
      data-corridor-cursor-month={cursorMonthKey}
      data-corridor-focused-rel={focusedPhoto?.rel ?? ""}
      data-corridor-detail-open={detailPhoto ? "true" : "false"}
      data-has-filmstrip={activeResultSession ? "true" : "false"}
      className="dh-cor-stage"
    >
      {/* 3D WebGL (or 2D Fallback) Viewport */}
      <div
        ref={viewportRef}
        role="application"
        aria-label={`3D 弯曲版画廊：${gallery.title}，拖动或滚轮漫步，方向键切换作品，点击聚焦`}
        data-corridor-viewport
        data-dragging={dragging ? "true" : "false"}
        data-hovering={hovering ? "true" : "false"}
        className="dh-cor-viewport"
      >
        <div className="dh-cor-veil" data-gone={entered ? "true" : "false"} aria-hidden="true" />
      </div>

      {/* Graceful WebGL Fallback Notice Banner */}
      {fallbackReason && !fallbackDismissed && (
        <div
          role="status"
          data-corridor-fallback-banner
          className={`fixed inset-x-3 z-35 mx-auto flex max-w-xl flex-wrap items-center justify-between gap-2.5 rounded-2xl border px-4 py-2.5 text-xs shadow-lg ${hasMediaFilterBar ? "top-[110px]" : "top-[68px]"}`}
          style={{
            background: "var(--gal-glass-strong)",
            borderColor: "var(--gal-border-strong)",
            color: "var(--gal-ink)",
            backdropFilter: "blur(16px)",
          }}
        >
          <div className="flex items-center gap-2">
            <AlertTriangle className="size-4 shrink-0" style={{ color: "var(--gal-accent)" }} />
            <span>
              {fallbackReason === "context_lost"
                ? "检测到 WebGL 渲染上下文中断，已自动平滑切换至 2D 弯曲画廊。"
                : "当前设备不支持 WebGL，已自动降级为 2D 弯曲画廊体验。"}
            </span>
          </div>
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              onClick={() => onSwitchView("wall")}
              className="inline-flex h-7 items-center gap-1 rounded-full border px-2.5 text-[11px] font-medium transition hover:opacity-80"
              style={{ borderColor: "var(--gal-border-strong)" }}
            >
              <LayoutGrid className="size-3" /> 拼接墙
            </button>
            <button
              type="button"
              onClick={() => onSwitchView("deck")}
              className="inline-flex h-7 items-center gap-1 rounded-full border px-2.5 text-[11px] font-medium transition hover:opacity-80"
              style={{ borderColor: "var(--gal-border-strong)" }}
            >
              <Layers className="size-3" /> 相纸叠卡
            </button>
            <button
              type="button"
              aria-label="关闭提示"
              onClick={() => setFallbackDismissed(true)}
              className="inline-flex size-6 items-center justify-center rounded-full opacity-60 hover:opacity-100"
            >
              <X className="size-3.5" />
            </button>
          </div>
        </div>
      )}

      {/* Corridor HUD Overlay (hidden while detail page is open) */}
      <div className="dh-cor-gui" data-hidden={detailPhoto !== null ? "true" : "false"}>
        {/* Left Navigation Arrows */}
        <div className="dh-cor-arrows">
          <button
            type="button"
            data-corridor-prev
            aria-label="上一幅作品"
            title="上一幅作品 (←)"
            onClick={() => stepSlot(-1)}
            className="dh-cor-arrow-btn"
          >
            <ArrowLeft className="size-4" />
          </button>
          <button
            type="button"
            data-corridor-next
            aria-label="下一幅作品"
            title="下一幅作品 (→)"
            onClick={() => stepSlot(1)}
            className="dh-cor-arrow-btn"
          >
            <ArrowRight className="size-4" />
          </button>
        </div>

        {/* Bottom HUD: Focused Nameplate OR Strolling Progress + Optional Month Filter Dock */}
        {focusedPhoto ? (
          <>
            <div className="dh-cor-hint hidden lg:block" aria-live="polite">
              <div>再次点击作品或按 Enter 进入详情</div>
              <div className="opacity-70">Esc 或点击空白处退回环廊</div>
            </div>

            <div
              data-corridor-nameplate
              className="dh-cor-nameplate pointer-events-auto"
              onPointerDown={(e) => e.stopPropagation()}
            >
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-1.5 text-[11px]" style={{ color: "var(--cor-ink-60)" }}>
                  <span className="dh-gal-mono">
                    {effectiveMonth ? `仅看 ${activeMonthGroup?.shortLabel ?? effectiveMonth}` : "全部日期"} ·{" "}
                    {String((focusedPhotoIdx ?? 0) + 1).padStart(2, "0")} / {String(activeItems.length).padStart(2, "0")}
                  </span>
                  {focusedPhoto.location_label && (
                    <span className="inline-flex items-center gap-0.5 truncate">
                      · <MapPin className="size-3 shrink-0" />
                      {focusedPhoto.location_label}
                    </span>
                  )}
                  {focusedPhoto.featured && (
                    <span
                      className="inline-flex items-center gap-0.5 rounded-full px-1.5 py-0.5 text-[10px] font-medium"
                      style={{ background: "var(--gal-accent-soft)", color: "var(--gal-accent)" }}
                    >
                      <Star className="size-2.5" fill="currentColor" /> 精选
                    </span>
                  )}
                </div>
                <h2 className="dh-gal-serif mt-0.5 truncate text-[17px] font-semibold tracking-tight sm:text-[19px]">
                  {photoDisplayTitle(focusedPhoto)}
                </h2>
                {focusedPhoto.caption && (
                  <p
                    className="mt-0.5 line-clamp-2 text-[12.5px] leading-snug"
                    style={{ color: "var(--cor-ink-60)" }}
                  >
                    {focusedPhoto.caption}
                  </p>
                )}
              </div>

              <div className="flex shrink-0 items-center gap-1.5">
                <button
                  type="button"
                  data-corridor-step-back
                  onClick={stepBack}
                  className="inline-flex h-8 items-center rounded-full border px-3 text-xs font-medium transition hover:opacity-80"
                  style={{ borderColor: "var(--cor-ink-25)", color: "var(--cor-ink)" }}
                >
                  退回
                </button>
                <button
                  type="button"
                  data-corridor-enter-detail
                  onClick={() => {
                    const sl = focusedSlotRef.current;
                    if (sl && engineRef.current) {
                      openDetailForPhoto(sl.photoIndex, engineRef.current.projectRect(sl));
                    } else if (focusedPhotoIdx !== null) {
                      openDetailForPhoto(focusedPhotoIdx, null);
                    }
                  }}
                  className="inline-flex h-8 items-center gap-1 rounded-full px-3.5 text-xs font-medium transition hover:opacity-90"
                  style={{ background: "var(--cor-ink)", color: "var(--cor-wall)" }}
                >
                  <span>查看详情</span>
                  <ChevronRight className="size-3.5" />
                </button>
              </div>
            </div>
          </>
        ) : (
          <div className="dh-cor-bottom-bar">
            {/* Bottom-Left: Live Strolling Date/Frame Status + Exhibition Title */}
            <div className="dh-cor-caption" data-entered={entered ? "true" : "false"}>
              <span className="dh-cor-mask">
                <span
                  data-corridor-status
                  className="dh-gal-mono inline-flex items-center gap-1.5 text-[11px] tracking-[0.04em]"
                  style={{ color: "var(--cor-ink-80)" }}
                >
                  {statusLine}
                </span>
              </span>
              {activeItems.length > 1 && (
                <div className="dh-cor-progress-track" aria-hidden="true">
                  <div className="dh-cor-progress-fill" style={{ width: `${Math.max(2, Math.min(100, progressPct))}%` }} />
                </div>
              )}
              <span className="dh-cor-mask">
                <h1 className="dh-gal-serif mt-0.5 truncate text-[20px] leading-tight font-semibold tracking-tight sm:text-[30px]">
                  {gallery.title}
                </h1>
              </span>
            </div>

            {/* Bottom-Right: Optional Month Filter / Quick Jump Dock + Subtle Desktop Hint */}
            <div className="dh-cor-bottom-right">
              {monthGroups.length >= 2 && (
                <div
                  ref={monthPickerRef}
                  data-corridor-month-picker
                  className="pointer-events-auto relative flex items-center gap-1.5"
                  onPointerDown={(e) => e.stopPropagation()}
                >
                  {effectiveMonth && (
                    <button
                      type="button"
                      data-corridor-month-reset
                      onClick={() => {
                        setSelectedMonth("");
                        setMonthMenuOpen(false);
                      }}
                      title="切回全部日期连续环廊"
                      className="dh-cor-hud-glass inline-flex h-9 shrink-0 items-center gap-1 rounded-full px-3 text-xs font-medium transition hover:opacity-85"
                      style={{ color: "var(--cor-ink)" }}
                    >
                      <RotateCcw className="size-3" />
                      <span>全部日期</span>
                    </button>
                  )}

                  <button
                    type="button"
                    data-corridor-month-trigger
                    aria-expanded={monthMenuOpen}
                    aria-haspopup="menu"
                    data-filtered={effectiveMonth ? "true" : "false"}
                    onClick={() => setMonthMenuOpen((v) => !v)}
                    className="dh-cor-month-trigger dh-cor-hud-glass inline-flex h-9 max-w-[200px] items-center gap-1.5 rounded-full px-3 text-xs font-medium transition sm:max-w-[240px]"
                  >
                    <Calendar className="size-3.5 shrink-0" />
                    <span className="truncate">
                      {effectiveMonth ? `仅看 ${activeMonthGroup?.shortLabel ?? effectiveMonth}` : "全部日期"}
                    </span>
                    <span className="dh-gal-mono text-[10.5px] opacity-65">
                      {effectiveMonth ? activeItems.length : gallery.items.length}
                    </span>
                    <ChevronDown
                      className="size-3.5 shrink-0 opacity-70 transition-transform duration-200"
                      style={{ transform: monthMenuOpen ? "rotate(180deg)" : "rotate(0deg)" }}
                    />
                  </button>

                  {monthMenuOpen && (
                    <div
                      role="menu"
                      aria-label="按月筛选或定位环廊"
                      data-corridor-month-menu
                      className="dh-cor-month-menu dh-cor-hud-glass"
                    >
                      <div
                        className="flex items-center justify-between border-b px-3.5 py-2.5 text-[11px]"
                        style={{ borderColor: "var(--cor-ink-15)", color: "var(--cor-ink-60)" }}
                      >
                        <span className="font-medium">时间漫游与筛选</span>
                        <span className="dh-gal-mono">
                          {monthGroups.length} 月 · {gallery.items.length} 帧
                        </span>
                      </div>

                      <div className="max-h-[min(46dvh,320px)] overflow-y-auto p-1.5">
                        {/* All Dates Option */}
                        <button
                          type="button"
                          role="menuitemradio"
                          aria-checked={!effectiveMonth}
                          data-corridor-month-option=""
                          data-active={!effectiveMonth ? "true" : "false"}
                          onClick={() => {
                            setSelectedMonth("");
                            setMonthMenuOpen(false);
                          }}
                          className="dh-cor-month-row flex w-full items-center justify-between gap-2 rounded-xl px-2.5 py-2 text-left text-xs transition"
                        >
                          <span className="flex min-w-0 items-center gap-2">
                            <Check
                              className="size-3.5 shrink-0"
                              style={{ opacity: !effectiveMonth ? 1 : 0 }}
                            />
                            <span className="truncate font-medium">全部日期（连续环廊）</span>
                          </span>
                          <span className="dh-gal-mono shrink-0 text-[11px] opacity-65">
                            {gallery.items.length} 帧
                          </span>
                        </button>

                        <div className="my-1 border-t" style={{ borderColor: "var(--cor-ink-15)" }} />

                        {/* Per-Month Filter + Quick Jump */}
                        {monthGroups.map((m) => {
                          const isSelected = effectiveMonth === m.key;
                          const isCurrentInAll = !effectiveMonth && cursorMonthKey === m.key;
                          return (
                            <div
                              key={m.key}
                              className="flex items-center gap-1"
                            >
                              <button
                                type="button"
                                role="menuitemradio"
                                aria-checked={isSelected}
                                data-corridor-month-option={m.key}
                                data-active={isSelected ? "true" : "false"}
                                onClick={() => {
                                  setSelectedMonth(m.key);
                                  setMonthMenuOpen(false);
                                }}
                                className="dh-cor-month-row flex min-w-0 flex-1 items-center justify-between gap-2 rounded-xl px-2.5 py-2 text-left text-xs transition"
                              >
                                <span className="flex min-w-0 items-center gap-2">
                                  <Check
                                    className="size-3.5 shrink-0"
                                    style={{ opacity: isSelected ? 1 : 0 }}
                                  />
                                  <span className="truncate font-medium">{m.label}</span>
                                  {isCurrentInAll && (
                                    <span
                                      className="rounded-full px-1.5 py-0.2 text-[9.5px] font-medium"
                                      style={{
                                        background: "var(--gal-accent-soft)",
                                        color: "var(--gal-accent)",
                                      }}
                                    >
                                      当前
                                    </span>
                                  )}
                                </span>
                                <span className="dh-gal-mono shrink-0 text-[11px] opacity-65">
                                  {m.count} 帧
                                </span>
                              </button>

                              {!effectiveMonth && (
                                <button
                                  type="button"
                                  data-corridor-month-jump={m.key}
                                  title={`在全部日期环廊中定位至 ${m.label}`}
                                  onClick={() => jumpToMonthInAllDates(m.key)}
                                  className="dh-cor-month-jump inline-flex h-7 shrink-0 items-center gap-1 rounded-lg border px-2 text-[11px] font-medium transition"
                                >
                                  <Compass className="size-3" />
                                  <span>定位</span>
                                </button>
                              )}
                            </div>
                          );
                        })}
                      </div>
                    </div>
                  )}
                </div>
              )}

              <div className="dh-cor-hint-inline hidden lg:block" aria-live="polite">
                <div>滚轮、拖拽或方向键沿曲墙漫步</div>
                <div className="opacity-70">点击任意画作自动拉近聚焦</div>
              </div>
            </div>
          </div>
        )}
      </div>

      {/* Hover Pill when hovering the currently focused artwork */}
      <div ref={pillRef} className="dh-cor-pill" data-show="false" aria-hidden="true">
        再次点击进入详情
      </div>

      {/* Narrative Detail Overlay (300ms cubic-bezier(.25,.75,.25,1) fly-in) */}
      {detailPhoto && detailPhotoIdx !== null && (
        <section
          role="dialog"
          aria-modal="true"
          aria-label={`作品详情：${photoDisplayTitle(detailPhoto)}`}
          data-corridor-detail
          data-corridor-detail-kind={getMediaKind(detailPhoto)}
          data-details-on={detailContentReady ? "true" : "false"}
          className="dh-cor-detail"
        >
          <div className={`mx-auto grid max-w-5xl grid-cols-1 gap-6 px-4 pb-12 sm:px-8 md:grid-cols-[minmax(280px,50%)_1fr] md:gap-10 ${hasMediaFilterBar ? "pt-28 md:pt-32" : "pt-20 md:pt-24"}`}>
            {/* Left: Framed Archival Print (image) OR Shared Video/Audio Player */}
            <div className="flex flex-col items-center md:sticky md:top-28 md:self-start">
              {detailIsImage ? (
                <div className="dh-cor-detail-frame w-full max-w-[440px]">
                  <div
                    ref={detailImgBoxRef}
                    className="dh-cor-detail-img-wrap"
                    style={{
                      aspectRatio:
                        detailPhoto.width && detailPhoto.height
                          ? `${Math.max(0.62, Math.min(1.68, detailPhoto.width / detailPhoto.height))}`
                          : "4 / 3",
                    }}
                  >
                    <ProgressivePhotoImg
                      src={detailLgSrc}
                      placeholderSrc={detailSmSrc}
                      alt={photoDisplayTitle(detailPhoto)}
                      className="size-full object-cover transition-opacity duration-150"
                      style={{ opacity: flyingActive ? 0 : 1 }}
                    />
                  </div>
                </div>
              ) : detailIsVideo ? (
                <div
                  ref={detailImgBoxRef}
                  className="w-full max-w-[560px] overflow-hidden rounded-2xl shadow-xl"
                  style={{
                    aspectRatio:
                      detailPhoto.width && detailPhoto.height && detailPhoto.width > 0 && detailPhoto.height > 0
                        ? `${Math.max(0.56, Math.min(2.2, detailPhoto.width / detailPhoto.height))}`
                        : "16 / 9",
                  }}
                >
                  {!lightboxOpen ? (
                    <GalleryPublicPlayer
                      item={detailPhoto}
                      guestToken={guestToken}
                      needsAdminAuth={needsAdminAuth}
                      allowDownload={gallery.allow_download}
                      autoPlay
                      onAuthRequired={onAuthRequired}
                    />
                  ) : (
                    <GalleryMediaVisual
                      item={detailPhoto}
                      guestToken={guestToken}
                      needsAdminAuth={needsAdminAuth}
                      preferLarge
                    />
                  )}
                </div>
              ) : (
                <div ref={detailImgBoxRef} className="w-full max-w-[440px]">
                  {!lightboxOpen ? (
                    <GalleryPublicPlayer
                      item={detailPhoto}
                      guestToken={guestToken}
                      needsAdminAuth={needsAdminAuth}
                      allowDownload={gallery.allow_download}
                      autoPlay
                      onAuthRequired={onAuthRequired}
                    />
                  ) : (
                    <GalleryMediaVisual
                      item={detailPhoto}
                      guestToken={guestToken}
                      needsAdminAuth={needsAdminAuth}
                      preferLarge
                    />
                  )}
                </div>
              )}

              {/* Below-frame navigation & return row */}
              <div className="dh-cor-detail-fade mt-4 flex w-full max-w-[440px] items-center justify-between gap-2 text-xs">
                <button
                  type="button"
                  data-corridor-detail-close
                  onClick={closeDetailToCorridor}
                  className="inline-flex h-8 items-center gap-1.5 rounded-full border px-3.5 font-medium transition hover:opacity-80"
                  style={{ borderColor: "var(--cor-ink-25)", color: "var(--cor-ink)" }}
                >
                  <ArrowLeft className="size-3.5" />
                  返回 3D 环廊
                </button>

                <div className="flex items-center gap-1.5">
                  <button
                    type="button"
                    data-corridor-detail-prev
                    aria-label="上一幅"
                    disabled={activeItems.length <= 1}
                    onClick={() => {
                      galleryPlayback.stopAll();
                      const next = (detailPhotoIdx - 1 + activeItems.length) % activeItems.length;
                      engineRef.current?.upgradePhotoToLarge(next);
                      setDetailPhotoIdx(next);
                    }}
                    className="inline-flex size-8 items-center justify-center rounded-full border transition hover:opacity-80 disabled:opacity-35"
                    style={{ borderColor: "var(--cor-ink-25)", color: "var(--cor-ink)" }}
                  >
                    <ChevronLeft className="size-4" />
                  </button>
                  <span
                    data-corridor-detail-counter
                    className="dh-gal-mono px-1.5 text-[11.5px]"
                    style={{ color: "var(--cor-ink-60)" }}
                  >
                    {String(detailPhotoIdx + 1).padStart(2, "0")} / {String(activeItems.length).padStart(2, "0")}
                  </span>
                  <button
                    type="button"
                    data-corridor-detail-next
                    aria-label="下一幅"
                    disabled={activeItems.length <= 1}
                    onClick={() => {
                      galleryPlayback.stopAll();
                      const next = (detailPhotoIdx + 1) % activeItems.length;
                      engineRef.current?.upgradePhotoToLarge(next);
                      setDetailPhotoIdx(next);
                    }}
                    className="inline-flex size-8 items-center justify-center rounded-full border transition hover:opacity-80 disabled:opacity-35"
                    style={{ borderColor: "var(--cor-ink-25)", color: "var(--cor-ink)" }}
                  >
                    <ChevronRight className="size-4" />
                  </button>
                </div>
              </div>
            </div>

            {/* Right: Narrative Story, EXIF, Download & Admin In-place Edit */}
            <div className="dh-cor-detail-fade flex min-w-0 flex-col gap-4">
              {/* Kicker metadata */}
              <div className="flex flex-wrap items-center gap-2 text-xs" style={{ color: "var(--cor-ink-60)" }}>
                {detailDate && <span className="dh-gal-mono">{detailDate}</span>}
                {detailDuration && <span className="dh-gal-mono">· {detailDuration}</span>}
                {detailPhoto.location_label && (
                  <span className="inline-flex items-center gap-1">
                    {detailDate && "·"}
                    <MapPin className="size-3.5" />
                    {detailPhoto.location_label}
                  </span>
                )}
                {detailPhoto.chapter && <span>· {detailPhoto.chapter}</span>}
                {detailPhoto.featured && (
                  <span
                    className="inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[11px] font-medium"
                    style={{ background: "var(--gal-accent-soft)", color: "var(--gal-accent)" }}
                  >
                    <Star className="size-3" fill="currentColor" /> 精选
                  </span>
                )}
                {detailPhoto.hidden && (
                  <span className="inline-flex items-center gap-1 rounded-full bg-red-600/15 px-2 py-0.5 text-[11px] font-medium text-red-600">
                    <EyeOff className="size-3" /> 已隐藏
                  </span>
                )}
                {detailPhoto.caption_source === "user" && (
                  <span
                    data-caption-source="user"
                    className="rounded-full border px-2 py-0.5 text-[10.5px]"
                    style={{ borderColor: "var(--cor-ink-25)" }}
                  >
                    手写说明
                  </span>
                )}
                {detailPhoto.caption_source === "ai" && (
                  <span
                    data-caption-source="ai"
                    className="inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[10.5px]"
                    style={{ borderColor: "var(--cor-ink-25)" }}
                  >
                    <Sparkles className="size-3" style={{ color: "var(--gal-accent)" }} /> AI 解读
                  </span>
                )}
              </div>

              {/* Title */}
              <h2 className="dh-gal-serif text-[26px] leading-tight font-semibold tracking-tight sm:text-[32px]">
                {photoDisplayTitle(detailPhoto)}
              </h2>

              {/* Full Caption */}
              <div className="dh-wall-selectable text-[15px] leading-[1.85]" style={{ color: "var(--cor-ink-80)" }}>
                {detailPhoto.caption ? (
                  <p className="whitespace-pre-line">{detailPhoto.caption}</p>
                ) : (
                  <p className="opacity-65">这幅作品尚未撰写图像说明。</p>
                )}
              </div>

              {/* Clickable AI Tags */}
              {detailPhoto.ai_tags && detailPhoto.ai_tags.length > 0 && (
                <div className="flex flex-wrap items-center gap-1.5" data-ai-tags-row>
                  {detailPhoto.ai_tags.map((tag) => (
                    <button
                      key={tag}
                      type="button"
                      data-ai-tag={tag}
                      onClick={() => {
                        closeDetailToCorridor();
                        onSearchTag?.(tag);
                      }}
                      className="dh-gal-ai-tag rounded-full px-2.5 py-0.5 text-[11.5px] font-medium"
                      title={`搜索「${tag}」`}
                    >
                      #{tag}
                    </button>
                  ))}
                </div>
              )}

              {/* EXIF Strip with brand emblem */}
              {detailExif.length > 0 && (() => {
                const brand = detectCameraBrand(detailPhoto.exif?.camera_make, detailPhoto.exif?.camera_model);
                return (
                  <div
                    className="rounded-xl border px-3.5 py-2.5"
                    style={{ borderColor: "var(--cor-ink-15)", background: "var(--cor-band)" }}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <div className="dh-gal-mono text-xs tracking-[0.04em]" style={{ color: "var(--cor-ink-60)" }}>
                        EXIF · 拍摄参数
                      </div>
                      {brand.id !== "generic" && (
                        <CameraBrandMark
                          brand={brand}
                          height={15}
                          tone={themeMode === "dark" ? "dark" : "light"}
                        />
                      )}
                    </div>
                    <div className="dh-gal-mono mt-1.5 flex flex-wrap gap-x-3 gap-y-1 text-xs" style={{ color: "var(--cor-ink)" }}>
                      {detailExif.map((tok, i) => (
                        <span key={i}>{tok}</span>
                      ))}
                    </div>
                  </div>
                );
              })()}

              {/* Action Buttons */}
              <div className="flex flex-wrap items-center gap-2 pt-1">
                {detailIsImage && onFindSimilar && (
                  <button
                    type="button"
                    data-corridor-similar-btn
                    onClick={() => onFindSimilar(detailPhoto)}
                    className="inline-flex h-9 items-center gap-1.5 rounded-full border px-4 text-xs font-medium transition hover:opacity-85"
                    style={{
                      borderColor: "var(--gal-accent)",
                      background: "var(--gal-accent-soft)",
                      color: "var(--gal-accent)",
                    }}
                  >
                    <Sparkles className="size-3.5" /> 找相似
                  </button>
                )}

                {(detailIsImage || detailIsVideo) && (
                  <button
                    type="button"
                    onClick={() => onOpenLightbox(detailPhoto.rel)}
                    className="inline-flex h-9 items-center gap-1.5 rounded-full border px-4 text-xs font-medium transition hover:opacity-80"
                    style={{ borderColor: "var(--cor-ink-25)", color: "var(--cor-ink)" }}
                  >
                    <Maximize2 className="size-3.5" /> {detailIsVideo ? "大图播放" : "全屏大图"}
                  </button>
                )}

                {gallery.allow_download && detailOrigSrc && (
                  <a
                    href={detailOrigSrc}
                    download={detailPhoto.name}
                    data-corridor-download
                    data-download-original
                    className="inline-flex h-9 items-center gap-1.5 rounded-full px-4 text-xs font-medium transition hover:opacity-90"
                    style={{ background: "var(--cor-ink)", color: "var(--cor-wall)" }}
                  >
                    <Download className="size-3.5" /> {detailIsImage ? "下载原图" : "下载原文件"}
                  </a>
                )}

                {gallery.can_edit && gallery.id != null && (
                  <button
                    type="button"
                    data-corridor-edit-btn
                    onClick={() => setInlineEditOpen((v) => !v)}
                    className="inline-flex h-9 items-center gap-1.5 rounded-full border px-4 text-xs font-medium transition hover:opacity-80"
                    style={{
                      borderColor: inlineEditOpen ? "var(--gal-accent)" : "var(--cor-ink-25)",
                      color: inlineEditOpen ? "var(--gal-accent)" : "var(--cor-ink)",
                    }}
                  >
                    <Pencil className="size-3.5" />
                    {inlineEditOpen ? "收起编辑" : "编辑图像说明"}
                  </button>
                )}
              </div>

              {/* Admin In-place WYSIWYG Editor */}
              {gallery.can_edit && gallery.id != null && inlineEditOpen && (
                <div className="pt-2">
                  <PhotoEditPanel
                    galleryId={gallery.id}
                    item={detailPhoto}
                    isCover={gallery.cover_path === detailPhoto.rel}
                    aiVisionConfigured={gallery.search_capabilities?.ai_vision_configured}
                    onUpdated={onPhotoUpdated}
                    onClose={() => setInlineEditOpen(false)}
                  />
                </div>
              )}
            </div>
          </div>
        </section>
      )}

      {/* Persistent Non-Drawer Bottom Result Filmstrip for Search & Find Similar */}
      {activeResultSession && onClearResults && (
        <GalleryResultFilmstrip
          session={activeResultSession}
          activeRel={detailPhoto?.rel ?? focusedPhoto?.rel ?? null}
          guestToken={guestToken}
          needsAdminAuth={needsAdminAuth}
          onSelectPhoto={(rel) => {
            if (detailPhotoIdx !== null) {
              const idx = activeItems.findIndex((p) => p.rel === rel);
              if (idx >= 0) {
                engineRef.current?.upgradePhotoToLarge(idx);
                setDetailPhotoIdx(idx);
                return;
              }
            }
            onSelectResultPhoto?.(rel);
          }}
          onLoadMore={onLoadMoreResults}
          onOpenSearch={onOpenSearch}
          onClear={onClearResults}
        />
      )}
    </div>
  );
}
