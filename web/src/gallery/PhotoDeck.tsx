import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowLeft,
  ArrowRight,
  Download,
  EyeOff,
  MapPin,
  Maximize2,
  Pencil,
  Play,
  Sparkles,
  Star,
  Volume2,
  X,
} from "lucide-react";
import {
  formatExifTokens,
  formatTakenDate,
  hexToRgbTuple,
  photoDisplayTitle,
  useReducedMotion,
  withGalleryImgAuth,
  type GalleryThemeMode,
  type PublicGalleryDetail,
  type PublicPhotoItem,
} from "../lib/gallery";
import {
  formatDuration,
  galleryPlayback,
  getMediaKind,
  isAudioItem,
  isImageItem,
  isVideoItem,
  resolveInitialItemIndex,
  shouldPlayerOwnArrowKeys,
} from "../lib/galleryMedia";
import { GalleryMediaVisual } from "./GalleryMediaTile";
import { GalleryPublicPlayer } from "./GalleryPublicPlayer";
import { PhotoEditPanel } from "./PhotoEditPanel";
import { CameraBrandMark, detectCameraBrand } from "./cameraBrands";
import { MonthTimelineBar, type TimelineBucket } from "./MonthTimelineBar";
import { GalleryResultFilmstrip, type ActiveResultSession } from "./GalleryResultFilmstrip";
import { preloadGalleryImage } from "./ProgressivePhotoImg";

// Exact ui-21st-photo-deck resting stack angles & spring constants
const CARD_TILTS = [-2.5, 3, -4, 2] as const;
const LAYER_SCALE_STEP = 0.045;
const LAYER_Y_STEP = 10; // px upward per layer
const SPRING_STIFFNESS = 420;
const SPRING_DAMPING = 32;
const FLING_DISTANCE = 120; // px
const FLING_VELOCITY = 600; // px/s
const FLING_MIN_DRAG = 40; // px
const FLY_OUT_X = 520; // px
const VISIBLE_DEPTH = 4;

/** Two-digit (or N-digit) rolling odometer counter (`900ms cubic-bezier(0.16, 1, 0.3, 1)`). */
function OdometerNumber({ value, minDigits = 2 }: { value: number; minDigits?: number }) {
  const str = String(Math.max(0, value)).padStart(minDigits, "0");
  return (
    <span className="dh-gal-mono inline-flex items-baseline" aria-label={str}>
      {str.split("").map((ch, idx) => {
        const digit = Number(ch);
        if (Number.isNaN(digit)) return <span key={idx}>{ch}</span>;
        return (
          <span key={idx} className="dh-odo-digit" aria-hidden="true">
            <span
              className="dh-odo-reel"
              style={{ transform: `translateY(${-digit * 1.15}em)` }}
            >
              {[0, 1, 2, 3, 4, 5, 6, 7, 8, 9].map((d) => (
                <span key={d} className="dh-odo-cell">
                  {d}
                </span>
              ))}
            </span>
          </span>
        );
      })}
    </span>
  );
}

/** Computes responsive paper print box dimensions preserving photo aspect ratio nicely inside stage. */
function printDimensions(item: PublicPhotoItem, stageW: number, stageH: number): { w: number; h: number } {
  const maxW = Math.max(230, Math.min(460, stageW - 44));
  const maxH = Math.max(260, Math.min(500, stageH - 52));
  const kind = getMediaKind(item);
  const rawRatio =
    item.width && item.height && item.height > 0
      ? item.width / item.height
      : kind === "video"
        ? 16 / 9
        : kind === "audio"
          ? 1
          : 4 / 3;
  // Clamp extreme panoramas/strips so every card still looks like a tactile printed photograph
  const ratio = Math.max(0.68, Math.min(1.52, rawRatio));
  let w = maxW;
  let h = w / ratio;
  if (h > maxH) {
    h = maxH;
    w = h * ratio;
  }
  return { w: Math.round(w), h: Math.round(h) };
}

export function PhotoDeck({
  gallery,
  themeMode,
  guestToken,
  editMode,
  initialRel,
  hasMediaFilterBar,
  lightboxOpen,
  focusRequest,
  onConsumeFocusRequest,
  activeResultSession,
  onActiveRelChange,
  onSelectResultPhoto,
  onLoadMoreResults,
  onOpenSearch,
  onClearResults,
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
  activeResultSession?: ActiveResultSession | null;
  onActiveRelChange?: (rel: string | null) => void;
  onSelectResultPhoto?: (rel: string) => void;
  onLoadMoreResults?: () => void;
  onOpenSearch?: () => void;
  onClearResults?: () => void;
  onOpenLightbox: (rel: string) => void;
  onPhotoUpdated: (updated: PublicPhotoItem, setAsCover?: boolean) => void;
  onFindSimilar?: (item: PublicPhotoItem) => void;
  onSearchTag?: (tag: string) => void;
  onAuthRequired?: () => void;
}) {
  const reducedMotion = useReducedMotion();
  const needsAdminAuth = gallery.can_edit && (gallery.visibility !== "public" || gallery.items.some((i) => i.hidden));

  // Chapter / Month buckets for large galleries (> 30 photos) when not viewing a search/similar slice
  const timelineBuckets = useMemo<TimelineBucket[]>(() => {
    const counts = new Map<string, number>();
    for (const it of gallery.items) {
      const ch = it.chapter || "未分类";
      counts.set(ch, (counts.get(ch) ?? 0) + 1);
    }
    return Array.from(counts.entries()).map(([name, count]) => ({
      key: name,
      shortLabel: name,
      count,
    }));
  }, [gallery.items]);

  const showChapterFilter = !activeResultSession && gallery.items.length > 30 && timelineBuckets.length > 1;
  const [selectedChapter, setSelectedChapter] = useState<string>("__all__");

  const deckItems = useMemo(() => {
    if (!showChapterFilter || selectedChapter === "__all__") return gallery.items;
    return gallery.items.filter((i) => (i.chapter || "未分类") === selectedChapter);
  }, [gallery.items, showChapterFilter, selectedChapter]);

  const [activeIndex, setActiveIndex] = useState(() =>
    resolveInitialItemIndex(gallery.items, initialRel),
  );
  const consumedInitialRelRef = useRef<string | null>(initialRel ?? null);

  // Consume initialRel once per explicit handoff so subsequent inline edits never snap back
  useEffect(() => {
    if (!initialRel) {
      consumedInitialRelRef.current = null;
      return;
    }
    if (consumedInitialRelRef.current === initialRel) return;
    const idx = gallery.items.findIndex((i) => i.rel === initialRel);
    if (idx >= 0) {
      consumedInitialRelRef.current = initialRel;
      setSelectedChapter("__all__");
      setActiveIndex(idx);
    }
  }, [initialRel, gallery.items]);

  // External one-shot openRequest (e.g. clicking a photo inside SimilarPanel or Search)
  const lastFocusSeqRef = useRef(0);
  useEffect(() => {
    if (!focusRequest || focusRequest.seq <= lastFocusSeqRef.current) return;
    lastFocusSeqRef.current = focusRequest.seq;
    onConsumeFocusRequest?.(focusRequest.seq);
    const idx = gallery.items.findIndex((i) => i.rel === focusRequest.rel);
    if (idx >= 0) {
      setSelectedChapter("__all__");
      setActiveIndex(idx);
    }
  }, [focusRequest, onConsumeFocusRequest, gallery.items]);

  // Keep activeIndex strictly in bounds when filtering or hiding items
  useEffect(() => {
    if (deckItems.length === 0) setActiveIndex(0);
    else if (activeIndex >= deckItems.length) setActiveIndex(deckItems.length - 1);
  }, [deckItems.length, activeIndex]);

  // In-place audio playback state on Deck (stops & disconnects when switching cards or unmounting)
  const [inlineAudioRel, setInlineAudioRel] = useState<string | null>(null);
  const activeRel = deckItems[activeIndex]?.rel ?? null;

  useEffect(() => {
    onActiveRelChange?.(activeRel);
  }, [activeRel, onActiveRelChange]);

  useEffect(() => {
    if ((inlineAudioRel && inlineAudioRel !== activeRel) || (inlineAudioRel && lightboxOpen)) {
      galleryPlayback.stopAll();
      setInlineAudioRel(null);
    }
  }, [activeRel, inlineAudioRel, lightboxOpen]);

  useEffect(() => {
    return () => {
      galleryPlayback.stopAll();
    };
  }, []);

  // Preload high-res images for top + upcoming 2 cards (only for images; never preload media streams!)
  useEffect(() => {
    if (deckItems.length === 0) return;
    const lookahead = Math.min(3, deckItems.length);
    for (let offset = 0; offset < lookahead; offset++) {
      const nextItem = deckItems[(activeIndex + offset) % deckItems.length];
      if (!nextItem || !isImageItem(nextItem)) continue;
      const lgUrl = withGalleryImgAuth(nextItem.thumb_lg_url, {
        guestToken,
        needsAdminAuth: needsAdminAuth || nextItem.hidden,
      });
      void preloadGalleryImage(lgUrl);
    }
  }, [deckItems, activeIndex, guestToken, needsAdminAuth]);

  const [inlineEditOpen, setInlineEditOpen] = useState(false);
  useEffect(() => {
    if (!editMode) setInlineEditOpen(false);
  }, [editMode]);

  const stageRef = useRef<HTMLDivElement>(null);
  const [stageSize, setStageSize] = useState({ w: 480, h: 520 });

  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const sync = () => setStageSize({ w: el.clientWidth || 480, h: el.clientHeight || 520 });
    sync();
    const ro = new ResizeObserver(sync);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  // ---- Independent rAF Spring Physics Core (Zero React state churn while dragging/flying) ----
  const cardElsRef = useRef<Map<number, HTMLDivElement>>(new Map());
  const activeIdxRef = useRef(activeIndex);
  activeIdxRef.current = activeIndex;
  const totalRef = useRef(deckItems.length);
  totalRef.current = deckItems.length;

  type PhysMode = "idle" | "drag" | "spring" | "fling" | "flyin";
  const phys = useRef<{
    mode: PhysMode;
    x: number;
    y: number;
    vx: number;
    vy: number;
    targetX: number;
    targetY: number;
    pointerId: number | null;
    startClientX: number;
    startClientY: number;
    samples: { x: number; t: number }[];
    lastFrame: number;
    rafId: number;
    onFlingDone?: () => void;
  }>({
    mode: "idle",
    x: 0,
    y: 0,
    vx: 0,
    vy: 0,
    targetX: 0,
    targetY: 0,
    pointerId: null,
    startClientX: 0,
    startClientY: 0,
    samples: [],
    lastFrame: 0,
    rafId: 0,
  });

  const applyCardTransforms = useCallback(() => {
    const total = totalRef.current;
    if (total === 0) return;
    const p = phys.current;
    const depthCount = Math.min(VISIBLE_DEPTH, total);
    const active = activeIdxRef.current;

    // Normalized lift progress for under-cards as top card moves away
    const liftProgress =
      p.mode === "flyin"
        ? Math.max(0, 1 - Math.min(1, Math.abs(p.x) / FLY_OUT_X))
        : Math.min(1, Math.abs(p.x) / 240);

    for (let d = 0; d < depthCount; d++) {
      const el = cardElsRef.current.get(d);
      if (!el) continue;
      const itemIndex = (active + d) % total;
      const baseTilt = CARD_TILTS[itemIndex % CARD_TILTS.length];

      if (d === 0) {
        // Horizontal drag maps ±300px -> ±14deg tilt
        const dragTilt = Math.max(-1, Math.min(1, p.x / 300)) * 14;
        const rot = baseTilt + dragTilt;
        const opacity =
          p.mode === "fling"
            ? Math.max(0, 1 - Math.max(0, (Math.abs(p.x) - 240) / (FLY_OUT_X - 240)))
            : p.mode === "flyin"
              ? Math.min(1, 0.25 + (1 - Math.min(1, Math.abs(p.x) / FLY_OUT_X)) * 0.75)
              : 1;
        el.style.transform = `translate3d(calc(-50% + ${p.x.toFixed(2)}px), calc(-50% + ${p.y.toFixed(2)}px), 0) rotate(${rot.toFixed(2)}deg) scale(1)`;
        el.style.opacity = opacity.toFixed(3);
      } else {
        // Under-cards subtly rise and scale toward the front as the top card peels off
        const effD = p.mode === "flyin" ? d - 1 + liftProgress : Math.max(0, d - liftProgress * 0.85);
        const scale = 1 - effD * LAYER_SCALE_STEP;
        const yOff = -effD * LAYER_Y_STEP;
        el.style.transform = `translate3d(-50%, calc(-50% + ${yOff.toFixed(2)}px), 0) rotate(${baseTilt}deg) scale(${scale.toFixed(4)})`;
        el.style.opacity = String(Math.max(0.55, 1 - d * 0.08));
      }
    }
  }, []);

  const stopRaf = useCallback(() => {
    if (phys.current.rafId) {
      cancelAnimationFrame(phys.current.rafId);
      phys.current.rafId = 0;
    }
  }, []);

  const startPhysicsLoop = useCallback(() => {
    stopRaf();
    phys.current.lastFrame = performance.now();

    const step = (now: number) => {
      const p = phys.current;
      const dt = Math.min(0.032, Math.max(0.001, (now - p.lastFrame) / 1000));
      p.lastFrame = now;

      if (p.mode === "spring" || p.mode === "flyin") {
        // Harmonic spring: F = -k*(x - target) - c*v (stiffness 420, damping 32)
        const ax = -SPRING_STIFFNESS * (p.x - p.targetX) - SPRING_DAMPING * p.vx;
        const ay = -SPRING_STIFFNESS * (p.y - p.targetY) - SPRING_DAMPING * p.vy;
        p.vx += ax * dt;
        p.vy += ay * dt;
        p.x += p.vx * dt;
        p.y += p.vy * dt;

        applyCardTransforms();

        if (
          Math.abs(p.x - p.targetX) < 0.4 &&
          Math.abs(p.y - p.targetY) < 0.4 &&
          Math.abs(p.vx) < 2 &&
          Math.abs(p.vy) < 2
        ) {
          p.x = p.targetX;
          p.y = p.targetY;
          p.vx = 0;
          p.vy = 0;
          p.mode = "idle";
          applyCardTransforms();
          p.rafId = 0;
          return;
        }
        p.rafId = requestAnimationFrame(step);
      } else if (p.mode === "fling") {
        // Accelerated fling toward ±520px
        const dir = p.targetX >= 0 ? 1 : -1;
        const minSpeed = 1650;
        if (Math.abs(p.vx) < minSpeed) p.vx = dir * minSpeed;
        p.vx += dir * 2400 * dt;
        p.x += p.vx * dt;
        p.y += p.vy * dt;
        p.vy *= 0.94;

        applyCardTransforms();

        if (Math.abs(p.x) >= FLY_OUT_X) {
          const cb = p.onFlingDone;
          p.onFlingDone = undefined;
          p.x = 0;
          p.y = 0;
          p.vx = 0;
          p.vy = 0;
          p.mode = "idle";
          p.rafId = 0;
          cb?.();
          return;
        }
        p.rafId = requestAnimationFrame(step);
      } else {
        p.rafId = 0;
      }
    };

    phys.current.rafId = requestAnimationFrame(step);
  }, [applyCardTransforms, stopRaf]);

  useEffect(() => {
    applyCardTransforms();
  }, [activeIndex, deckItems, stageSize, applyCardTransforms]);

  useEffect(() => stopRaf, [stopRaf]);

  const isReducedNow = useCallback(
    () =>
      reducedMotion ||
      (typeof window !== "undefined" && window.matchMedia("(prefers-reduced-motion: reduce)").matches),
    [reducedMotion],
  );

  const triggerNext = useCallback(
    (dir: 1 | -1 = 1, initialVx?: number) => {
      const total = totalRef.current;
      if (total <= 1) return;
      const p = phys.current;
      if (p.mode === "fling") return;

      if (isReducedNow()) {
        p.x = 0;
        p.y = 0;
        p.mode = "idle";
        setActiveIndex((cur) => (cur + 1) % total);
        return;
      }

      p.mode = "fling";
      p.targetX = dir * FLY_OUT_X;
      p.vx = initialVx !== undefined ? initialVx : dir * 1800;
      p.vy = (Math.random() - 0.5) * 140;
      p.onFlingDone = () => {
        setActiveIndex((cur) => (cur + 1) % total);
      };
      startPhysicsLoop();
    },
    [isReducedNow, startPhysicsLoop],
  );

  const triggerPrev = useCallback(() => {
    const total = totalRef.current;
    if (total <= 1) return;
    stopRaf();
    const nextIdx = (activeIdxRef.current - 1 + total) % total;

    if (isReducedNow()) {
      phys.current.x = 0;
      phys.current.y = 0;
      phys.current.mode = "idle";
      setActiveIndex(nextIdx);
      return;
    }

    // Fly previous print back onto the top of the stack from the left (-520px)
    const p = phys.current;
    p.mode = "flyin";
    p.x = -FLY_OUT_X;
    p.y = -14;
    p.vx = 480;
    p.vy = 0;
    p.targetX = 0;
    p.targetY = 0;
    activeIdxRef.current = nextIdx;
    setActiveIndex(nextIdx);
    requestAnimationFrame(() => {
      applyCardTransforms();
      startPhysicsLoop();
    });
  }, [isReducedNow, stopRaf, applyCardTransforms, startPhysicsLoop]);

  // Keyboard Left/Right navigation (yields to playing in-place audio player!)
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (document.querySelector("[data-gallery-lightbox], [data-similar-panel], [data-gallery-search-panel]")) return;
      const target = e.target as HTMLElement | null;
      if (target?.closest("input, textarea, select, [contenteditable='true']")) return;
      if (e.key === "Escape" && inlineAudioRel) {
        e.preventDefault();
        galleryPlayback.stopAll();
        setInlineAudioRel(null);
        return;
      }
      if (shouldPlayerOwnArrowKeys(e.target)) return;
      if (e.key === "ArrowRight") {
        e.preventDefault();
        triggerNext(1);
      } else if (e.key === "ArrowLeft") {
        e.preventDefault();
        triggerPrev();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [triggerNext, triggerPrev, inlineAudioRel]);

  // Pointer drag handlers on the top print card
  const onTopPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0 && e.pointerType === "mouse") return;
    stopRaf();
    const p = phys.current;
    p.mode = "drag";
    p.pointerId = e.pointerId;
    p.startClientX = e.clientX;
    p.startClientY = e.clientY;
    p.x = 0;
    p.y = 0;
    p.vx = 0;
    p.vy = 0;
    p.samples = [{ x: e.clientX, t: performance.now() }];
    e.currentTarget.setPointerCapture(e.pointerId);
  };

  const onTopPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const p = phys.current;
    if (p.mode !== "drag" || p.pointerId !== e.pointerId) return;
    p.x = e.clientX - p.startClientX;
    // Slight vertical give (0.28×) so it feels physically held in hand
    p.y = (e.clientY - p.startClientY) * 0.28;
    const now = performance.now();
    p.samples.push({ x: e.clientX, t: now });
    // Keep only recent 90ms samples for responsive velocity calculation
    while (p.samples.length > 2 && now - p.samples[0].t > 90) {
      p.samples.shift();
    }
    applyCardTransforms();
  };

  const finishDrag = (e: React.PointerEvent<HTMLDivElement>, cancelled = false) => {
    const p = phys.current;
    if (p.mode !== "drag" || p.pointerId !== e.pointerId) return;
    p.pointerId = null;
    try {
      e.currentTarget.releasePointerCapture(e.pointerId);
    } catch {
      // ignore if already released
    }

    const dx = p.x;
    const totalMove = Math.hypot(e.clientX - p.startClientX, e.clientY - p.startClientY);

    // Clean tap/click without drag -> audio plays in-place; image & video open Lightbox
    if (!cancelled && totalMove < 6) {
      p.mode = "idle";
      p.x = 0;
      p.y = 0;
      applyCardTransforms();
      const current = deckItems[activeIndex];
      if (current) {
        if (isAudioItem(current)) {
          setInlineAudioRel((cur) => {
            if (cur === current.rel) {
              galleryPlayback.stopAll();
              return null;
            }
            return current.rel;
          });
        } else {
          onOpenLightbox(current.rel);
        }
      }
      return;
    }

    // Compute horizontal fling velocity in px/s
    let vx = 0;
    if (p.samples.length >= 2) {
      const first = p.samples[0];
      const last = p.samples[p.samples.length - 1];
      const dtSec = Math.max(0.01, (last.t - first.t) / 1000);
      vx = (last.x - first.x) / dtSec;
    }

    const shouldFling =
      !cancelled &&
      deckItems.length > 1 &&
      (Math.abs(dx) > FLING_DISTANCE || (Math.abs(vx) > FLING_VELOCITY && Math.abs(dx) > FLING_MIN_DRAG));

    if (shouldFling) {
      const dir: 1 | -1 = dx !== 0 ? (dx > 0 ? 1 : -1) : vx >= 0 ? 1 : -1;
      triggerNext(dir, Math.abs(vx) > 900 ? vx : dir * 1650);
    } else {
      // Spring back cleanly (stiffness 420 / damping 32)
      p.mode = "spring";
      p.targetX = 0;
      p.targetY = 0;
      p.vx = vx * 0.35;
      p.vy = 0;
      if (isReducedNow()) {
        p.x = 0;
        p.y = 0;
        p.mode = "idle";
        applyCardTransforms();
      } else {
        startPhysicsLoop();
      }
    }
  };

  const current = deckItems[activeIndex];
  if (!current) {
    return (
      <div className="flex min-h-dvh items-center justify-center pt-20 text-sm" style={{ color: "var(--gal-ink-3)" }}>
        该章节暂无可展示的照片
      </div>
    );
  }

  // Dynamic ambient backdrop driven by current top photo's dominant_color
  const rgb = hexToRgbTuple(current.dominant_color);
  const ambientBg = rgb
    ? themeMode === "dark"
      ? `radial-gradient(ellipse 68% 64% at 68% 46%, rgba(${rgb[0]}, ${rgb[1]}, ${rgb[2]}, 0.22), transparent 72%), radial-gradient(ellipse 50% 50% at 22% 76%, rgba(${rgb[0]}, ${rgb[1]}, ${rgb[2]}, 0.10), transparent 70%)`
      : `radial-gradient(ellipse 68% 64% at 68% 46%, rgba(${rgb[0]}, ${rgb[1]}, ${rgb[2]}, 0.14), transparent 72%), radial-gradient(ellipse 50% 50% at 22% 76%, rgba(${rgb[0]}, ${rgb[1]}, ${rgb[2]}, 0.08), transparent 70%)`
    : "none";

  const isImage = isImageItem(current);
  const isVideo = isVideoItem(current);
  const isAudio = isAudioItem(current);
  const isAudioPlayingInline = isAudio && inlineAudioRel === current.rel;
  const title = photoDisplayTitle(current);
  const dateStr = formatTakenDate(current.taken_at ?? current.modified_unix);
  const durationStr = !isImage ? formatDuration(current.duration_secs) : "";
  const kickerParts = [dateStr, durationStr, current.location_label || current.chapter].filter(Boolean);
  const exifTokens = isImage && gallery.show_exif ? formatExifTokens(current.exif) : [];
  const origSrc =
    gallery.allow_download && current.original_url
      ? withGalleryImgAuth(current.original_url, {
          guestToken,
          needsAdminAuth: needsAdminAuth || current.hidden,
        })
      : null;

  const minDigits = Math.max(2, String(deckItems.length).length);
  const visibleDepth = Math.min(VISIBLE_DEPTH, deckItems.length);
  // Render deepest card first so d=0 (top card) naturally sits on top in DOM stacking order
  const stackLayers = Array.from({ length: visibleDepth }, (_, i) => visibleDepth - 1 - i);
  const showEditor = gallery.can_edit && gallery.id != null && (editMode || inlineEditOpen);

  return (
    <div data-photo-deck className="dh-deck-stage flex flex-col">
      {/* Low-saturation ambient dominant-color backdrop */}
      <div
        data-deck-ambient
        data-dominant-color={current.dominant_color ?? ""}
        className="dh-deck-ambient"
        style={{ background: ambientBg }}
      />

      {/* Refined Month/Chapter Timeline Bar (5A: hidden scrollbar + fade edges + year×month matrix) */}
      {showChapterFilter && (
        <div
          data-deck-chapter-bar
          className={`relative z-20 mx-auto w-full max-w-6xl px-5 pb-1 sm:px-10 ${hasMediaFilterBar ? "pt-32" : "pt-22"}`}
        >
          <MonthTimelineBar
            buckets={timelineBuckets}
            selectedKey={selectedChapter}
            totalCount={gallery.items.length}
            allKey="__all__"
            allLabel="全部"
            popoverPlacement="down"
            variant="deck"
            ariaLabel="按时间/章节筛选叠卡"
            onSelect={(key) => {
              setSelectedChapter(key);
              setActiveIndex(0);
            }}
          />
        </div>
      )}

      {/* Main Two-Column Editorial Album Stage */}
      <div
        className={`relative z-10 mx-auto grid w-full max-w-6xl flex-1 grid-cols-1 items-center gap-8 px-5 sm:px-10 lg:grid-cols-[minmax(0,1fr)_minmax(0,1.12fr)] lg:gap-14 ${showChapterFilter ? "pt-5" : hasMediaFilterBar ? "pt-32 sm:pt-36" : "pt-24 sm:pt-28"} ${activeResultSession ? "pb-42 sm:pb-48" : "pb-12"}`}
      >
        {/* Left Narrative Column */}
        <div className="order-2 flex min-w-0 flex-col justify-between gap-6 lg:order-1 lg:min-h-[460px] lg:py-4">
          <div className="space-y-4">
            {/* Kicker: date + location / chapter + caption source */}
            <div key={`k-${current.rel}`} className="dh-deck-kicker-enter flex flex-wrap items-center gap-2 text-xs">
              {kickerParts.length > 0 && (
                <span className="dh-gal-mono inline-flex items-center gap-1.5 tracking-[0.04em]" style={{ color: "var(--gal-accent)" }}>
                  {current.location_label && <MapPin className="size-3.5" />}
                  {kickerParts.join(" · ")}
                </span>
              )}
              {current.caption_source === "user" && (
                <span
                  data-caption-source="user"
                  className="rounded-full px-2 py-0.5 text-[10.5px] font-medium"
                  style={{ background: "var(--gal-accent-soft)", color: "var(--gal-accent)" }}
                >
                  手写
                </span>
              )}
              {current.caption_source === "ai" && (
                <span
                  data-caption-source="ai"
                  className="inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[10.5px]"
                  style={{ borderColor: "var(--gal-border-strong)", color: "var(--gal-ink-2)" }}
                >
                  <Sparkles className="size-2.5" style={{ color: "var(--gal-accent)" }} />
                  AI 解读
                </span>
              )}
              {current.featured && (
                <span className="inline-flex items-center gap-0.5 text-[10.5px]" style={{ color: "var(--gal-accent)" }}>
                  <Star className="size-3" fill="currentColor" /> 精选
                </span>
              )}
              {current.hidden && (
                <span className="inline-flex items-center gap-0.5 rounded-full bg-red-600/15 px-2 py-0.5 text-[10.5px] text-red-600">
                  <EyeOff className="size-3" /> 已隐藏
                </span>
              )}
            </div>

            {/* Masked Slide-Up Editorial Hero Title */}
            <div className="overflow-hidden">
              <h1
                key={`t-${current.rel}`}
                data-deck-title
                className="dh-deck-title-enter dh-gal-serif text-[30px] leading-[1.18] font-medium tracking-tight sm:text-[40px]"
              >
                {title}
              </h1>
            </div>

            {/* Caption Narrative Body */}
            <div key={`c-${current.rel}`} className="dh-deck-caption-enter space-y-3">
              {current.caption ? (
                <p
                  data-deck-caption
                  className="dh-wall-selectable max-w-prose text-[15px] leading-[1.78] whitespace-pre-wrap"
                  style={{ color: "var(--gal-ink-2)" }}
                >
                  {current.caption}
                </p>
              ) : (
                <p className="text-sm" style={{ color: "var(--gal-ink-3)" }}>
                  {gallery.can_edit
                    ? "尚未写下这件作品的说明。开启编辑即可原地记录标题、地点与说明。"
                    : isVideo
                      ? "点击右侧视频封面开始播放"
                      : isAudio
                        ? "点击右侧音频卡片原位播放"
                        : "静默画帧 · 轻点右侧相纸查看大图"}
                </p>
              )}

              {/* In-place Audio Player inside Deck when audio is clicked */}
              {isAudioPlayingInline && (
                <div className="pt-2" data-deck-inline-audio>
                  <div className="mb-1.5 flex items-center justify-between">
                    <span className="dh-gal-mono text-[11px]" style={{ color: "var(--gal-accent)" }}>
                      正在原位播放
                    </span>
                    <button
                      type="button"
                      onClick={() => {
                        galleryPlayback.stopAll();
                        setInlineAudioRel(null);
                      }}
                      className="inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[11px]"
                      style={{ borderColor: "var(--gal-border-strong)", color: "var(--gal-ink-2)" }}
                    >
                      <X className="size-3" />
                      停止
                    </button>
                  </div>
                  <GalleryPublicPlayer
                    item={current}
                    guestToken={guestToken}
                    needsAdminAuth={needsAdminAuth}
                    allowDownload={gallery.allow_download}
                    autoPlay
                    compact
                    onAuthRequired={onAuthRequired}
                  />
                </div>
              )}

              {/* Clickable AI Tags */}
              {current.ai_tags && current.ai_tags.length > 0 && (
                <div className="flex flex-wrap items-center gap-1.5 pt-0.5" data-ai-tags-row>
                  {current.ai_tags.map((tag) => (
                    <button
                      key={tag}
                      type="button"
                      data-ai-tag={tag}
                      onClick={() => onSearchTag?.(tag)}
                      className="dh-gal-ai-tag rounded-full px-2.5 py-0.5 text-[11.5px] font-medium"
                      title={`搜索「${tag}」`}
                    >
                      #{tag}
                    </button>
                  ))}
                </div>
              )}

              {/* Subtle EXIF Row with camera brand emblem */}
              {exifTokens.length > 0 && (() => {
                const brand = detectCameraBrand(current.exif?.camera_make, current.exif?.camera_model);
                return (
                  <div
                    data-deck-exif
                    className="flex flex-wrap items-center gap-2 pt-1"
                  >
                    {brand.id !== "generic" && (
                      <CameraBrandMark
                        brand={brand}
                        height={15}
                        tone={themeMode === "dark" ? "dark" : "light"}
                      />
                    )}
                    <p
                      className="dh-gal-mono text-[11.5px] leading-relaxed tracking-wide"
                      style={{ color: "var(--gal-ink-3)" }}
                    >
                      {exifTokens.join("  ·  ")}
                    </p>
                  </div>
                );
              })()}
            </div>

            {/* Admin In-Place WYSIWYG Editor inside Left Narrative Column */}
            {showEditor && gallery.id != null && (
              <div className="pt-1">
                <PhotoEditPanel
                  galleryId={gallery.id}
                  item={current}
                  isCover={gallery.cover_path === current.rel}
                  aiVisionConfigured={gallery.search_capabilities?.ai_vision_configured}
                  onUpdated={onPhotoUpdated}
                  onClose={editMode ? undefined : () => setInlineEditOpen(false)}
                />
              </div>
            )}
          </div>

          {/* Bottom-Left Controls: Two-Digit Odometer + White Left Arrow / Black Right Arrow */}
          <div className="flex flex-wrap items-center justify-between gap-4 border-t pt-5" style={{ borderColor: "var(--gal-border)" }}>
            <div className="flex items-center gap-4">
              {/* Two-digit odometer counter (01 / 12) */}
              <div
                data-deck-odometer
                className="flex items-baseline gap-1.5 text-[24px] leading-none font-medium tracking-tight"
              >
                <OdometerNumber value={activeIndex + 1} minDigits={minDigits} />
                <span className="dh-gal-mono text-sm font-normal" style={{ color: "var(--gal-ink-3)" }}>
                  / {String(deckItems.length).padStart(minDigits, "0")}
                </span>
              </div>

              {/* White-bg Prev / Black-bg Next Buttons */}
              <div className="flex items-center gap-2">
                <button
                  type="button"
                  data-deck-prev
                  aria-label="上一张"
                  disabled={deckItems.length <= 1}
                  onClick={triggerPrev}
                  className="dh-deck-arrow-prev inline-flex size-11 items-center justify-center rounded-full disabled:opacity-40"
                >
                  <ArrowLeft className="size-4" />
                </button>
                <button
                  type="button"
                  data-deck-next
                  aria-label="下一张"
                  disabled={deckItems.length <= 1}
                  onClick={() => triggerNext(1)}
                  className="dh-deck-arrow-next inline-flex size-11 items-center justify-center rounded-full disabled:opacity-40"
                >
                  <ArrowRight className="size-4" />
                </button>
              </div>
            </div>

            {/* Secondary subtle actions: Find Similar (image-only), Lightbox/Play, Original Download, Inline Edit */}
            <div className="flex flex-wrap items-center gap-1.5">
              {isImage && onFindSimilar && (
                <button
                  type="button"
                  data-deck-similar-btn
                  onClick={() => onFindSimilar(current)}
                  aria-label="找相似照片"
                  title="找相似照片"
                  className="inline-flex h-9 items-center gap-1.5 rounded-full border px-3 text-xs font-medium transition hover:opacity-85"
                  style={{
                    borderColor: "var(--gal-accent)",
                    background: "var(--gal-accent-soft)",
                    color: "var(--gal-accent)",
                  }}
                >
                  <Sparkles className="size-3.5" />
                  <span>找相似</span>
                </button>
              )}

              {isAudio ? (
                <button
                  type="button"
                  data-deck-audio-toggle
                  onClick={() =>
                    setInlineAudioRel((cur) => {
                      if (cur === current.rel) {
                        galleryPlayback.stopAll();
                        return null;
                      }
                      return current.rel;
                    })
                  }
                  aria-label={isAudioPlayingInline ? "停止播放" : "原位播放"}
                  className="inline-flex h-9 items-center gap-1.5 rounded-full border px-3 text-xs font-medium transition hover:opacity-80"
                  style={{
                    borderColor: isAudioPlayingInline ? "var(--gal-accent)" : "var(--gal-border-strong)",
                    color: isAudioPlayingInline ? "var(--gal-accent)" : "var(--gal-ink-2)",
                    background: isAudioPlayingInline ? "var(--gal-accent-soft)" : "transparent",
                  }}
                >
                  <Volume2 className="size-3.5" />
                  <span>{isAudioPlayingInline ? "收起播放" : "原位播放"}</span>
                </button>
              ) : (
                <button
                  type="button"
                  data-deck-lightbox-btn
                  onClick={() => onOpenLightbox(current.rel)}
                  aria-label={isVideo ? "播放视频" : "全屏查看大图"}
                  title={isVideo ? "在大图位置播放视频" : "全屏查看大图"}
                  className="inline-flex h-9 items-center gap-1.5 rounded-full border px-3 text-xs font-medium transition hover:opacity-80"
                  style={{ borderColor: "var(--gal-border-strong)", color: "var(--gal-ink-2)" }}
                >
                  {isVideo ? <Play className="size-3.5" /> : <Maximize2 className="size-3.5" />}
                  <span className="hidden sm:inline">{isVideo ? "播放视频" : "查看大图"}</span>
                </button>
              )}

              {origSrc && (
                <a
                  href={origSrc}
                  download={current.name}
                  data-download-original
                  className="inline-flex h-9 items-center gap-1.5 rounded-full border px-3 text-xs font-medium transition hover:opacity-80"
                  style={{ borderColor: "var(--gal-border-strong)", color: "var(--gal-ink-2)" }}
                >
                  <Download className="size-3.5" />
                  <span className="hidden sm:inline">{isImage ? "原图" : "下载"}</span>
                </a>
              )}

              {gallery.can_edit && !editMode && (
                <button
                  type="button"
                  data-deck-edit-btn
                  onClick={() => setInlineEditOpen((v) => !v)}
                  className="inline-flex h-9 items-center gap-1.5 rounded-full border px-3 text-xs font-medium transition"
                  style={{
                    borderColor: inlineEditOpen ? "var(--gal-accent)" : "var(--gal-border-strong)",
                    color: inlineEditOpen ? "var(--gal-accent)" : "var(--gal-ink-2)",
                    background: inlineEditOpen ? "var(--gal-accent-soft)" : "transparent",
                  }}
                >
                  <Pencil className="size-3.5" />
                  编辑
                </button>
              )}
            </div>
          </div>
        </div>

        {/* Right Physical Photo Paper Stack */}
        <div className="order-1 flex flex-col items-center lg:order-2">
          <div
            ref={stageRef}
            data-deck-stack
            className="relative h-[370px] w-full max-w-[520px] sm:h-[470px] lg:h-[540px]"
          >
            {stackLayers.map((d) => {
              const itemIndex = (activeIndex + d) % deckItems.length;
              const item = deckItems[itemIndex];
              const isTop = d === 0;
              const dims = printDimensions(item, stageSize.w, stageSize.h);
              const baseTilt = CARD_TILTS[itemIndex % CARD_TILTS.length];
              const initScale = 1 - d * LAYER_SCALE_STEP;
              const initY = -d * LAYER_Y_STEP;

              return (
                <div
                  key={item.rel}
                  ref={(el) => {
                    if (el) cardElsRef.current.set(d, el);
                    else cardElsRef.current.delete(d);
                  }}
                  data-deck-card={item.rel}
                  data-deck-depth={d}
                  data-media-kind={getMediaKind(item)}
                  onPointerDown={isTop ? onTopPointerDown : undefined}
                  onPointerMove={isTop ? onTopPointerMove : undefined}
                  onPointerUp={isTop ? (e) => finishDrag(e, false) : undefined}
                  onPointerCancel={isTop ? (e) => finishDrag(e, true) : undefined}
                  style={{
                    zIndex: 10 - d,
                    cursor: isTop ? "grab" : "default",
                    transform: `translate3d(-50%, calc(-50% + ${initY}px), 0) rotate(${baseTilt}deg) scale(${initScale})`,
                    opacity: Math.max(0.55, 1 - d * 0.08),
                  }}
                  className="dh-deck-card"
                >
                  <div
                    className="dh-deck-card-inner"
                    style={{
                      width: dims.w,
                      height: dims.h,
                      background: item.dominant_color ?? "#e7e2d9",
                    }}
                  >
                    <GalleryMediaVisual
                      item={item}
                      guestToken={guestToken}
                      needsAdminAuth={needsAdminAuth}
                      preferLarge={isTop}
                      draggable={false}
                      className="size-full object-cover"
                    />
                  </div>
                  {/* Subtle archival paper footer edge */}
                  <div className="mt-2 flex items-center justify-between px-0.5 text-[10px] text-[#7a7368]">
                    <span className="max-w-[70%] truncate font-medium">{photoDisplayTitle(item)}</span>
                    <span className="dh-gal-mono">{formatTakenDate(item.taken_at ?? item.modified_unix) || `#${String(itemIndex + 1).padStart(2, "0")}`}</span>
                  </div>
                </div>
              );
            })}
          </div>

          <p className="mt-1 text-center text-[11.5px]" style={{ color: "var(--gal-ink-3)" }}>
            拖拽甩出相纸翻页 · 轻点顶层相纸查看大图 · 键盘 ← / → 切换
          </p>
        </div>
      </div>

      {/* Persistent Bottom Result Filmstrip (replaces right drawer for Search & Find Similar) */}
      {activeResultSession && onClearResults && (
        <GalleryResultFilmstrip
          session={activeResultSession}
          activeRel={current.rel}
          guestToken={guestToken}
          needsAdminAuth={needsAdminAuth}
          onSelectPhoto={(rel) => {
            const idx = deckItems.findIndex((it) => it.rel === rel);
            if (idx >= 0) {
              setActiveIndex(idx);
            } else {
              onSelectResultPhoto?.(rel);
            }
          }}
          onLoadMore={onLoadMoreResults}
          onOpenSearch={onOpenSearch}
          onClear={onClearResults}
        />
      )}
    </div>
  );
}
