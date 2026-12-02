import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  ChevronLeft,
  ChevronRight,
  Download,
  EyeOff,
  Layers,
  LayoutGrid,
  MapPin,
  Maximize2,
  Pencil,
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
  createCorridorEngine,
  getGlobalCorridorWebGLHealth,
  PY,
  R_IN,
  R_OUT,
  WALK_D,
  WALK_POSE,
  type CorridorCamera,
  type CorridorEngine,
  type CorridorSlot,
  type ProjectedRect,
} from "./corridorEngine";
import { PhotoEditPanel } from "./PhotoEditPanel";

// ---- Large-Album Ring Partitioning (9-18 works per comfortable ring) ----

const SINGLE_RING_MAX = 18;
const RING_TARGET = 16;

export interface CorridorRoom {
  id: string;
  label: string;
  shortLabel: string;
  items: PublicPhotoItem[];
}

function buildCorridorRooms(items: PublicPhotoItem[]): CorridorRoom[] {
  if (items.length <= SINGLE_RING_MAX) {
    return [
      {
        id: "ring-0",
        label: "主展环",
        shortLabel: "01 厅",
        items,
      },
    ];
  }

  // Group by chapter first when meaningful multi-chapter structure exists
  const byChapter = new Map<string, PublicPhotoItem[]>();
  for (const it of items) {
    const ch = (it.chapter ?? "").trim();
    const list = byChapter.get(ch) ?? [];
    list.push(it);
    byChapter.set(ch, list);
  }
  const namedChapters = Array.from(byChapter.keys()).filter((k) => k.length > 0);
  const rooms: CorridorRoom[] = [];

  if (namedChapters.length >= 2) {
    for (const [ch, list] of byChapter.entries()) {
      const baseName = ch || "主展区";
      if (list.length <= SINGLE_RING_MAX) {
        rooms.push({
          id: `ch-${rooms.length}-${baseName}`,
          label: baseName,
          shortLabel: baseName,
          items: list,
        });
      } else {
        const chunks = Math.ceil(list.length / RING_TARGET);
        const per = Math.ceil(list.length / chunks);
        for (let c = 0; c < chunks; c++) {
          const slice = list.slice(c * per, (c + 1) * per);
          if (!slice.length) continue;
          const partNum = String(c + 1).padStart(2, "0");
          rooms.push({
            id: `ch-${rooms.length}-${baseName}-${partNum}`,
            label: `${baseName} · ${partNum}`,
            shortLabel: `${baseName} ${partNum}`,
            items: slice,
          });
        }
      }
    }
    return rooms;
  }

  // Otherwise partition evenly into numbered exhibition halls (01 厅 / 02 厅 ...)
  const numRooms = Math.ceil(items.length / RING_TARGET);
  const perRoom = Math.ceil(items.length / numRooms);
  for (let i = 0; i < numRooms; i++) {
    const slice = items.slice(i * perRoom, (i + 1) * perRoom);
    if (!slice.length) continue;
    const hallNo = String(i + 1).padStart(2, "0");
    rooms.push({
      id: `hall-${hallNo}`,
      label: `${hallNo} 厅`,
      shortLabel: `${hallNo} 厅`,
      items: slice,
    });
  }
  return rooms;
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
 * First-person strolling along an 18m/12.2m curved architectural ring, smooth click-to-focus,
 * 300ms fly-in narrative detail overlay, multi-ring partitioning for >18 photos, dual themes,
 * and automatic 2D Canvas fallback on WebGL loss/unavailability.
 */
export function CorridorGallery({
  gallery,
  themeMode,
  guestToken,
  editMode,
  focusRequest,
  onSwitchView,
  onOpenLightbox,
  onPhotoUpdated,
  onFindSimilar,
  onSearchTag,
}: {
  gallery: PublicGalleryDetail;
  themeMode: GalleryThemeMode;
  guestToken: string | null;
  editMode: boolean;
  focusRequest?: { rel: string; seq: number } | null;
  onSwitchView: (next: GalleryViewMode, focusRel?: string) => void;
  onOpenLightbox: (rel: string) => void;
  onPhotoUpdated: (updated: PublicPhotoItem, setAsCover?: boolean) => void;
  onFindSimilar?: (item: PublicPhotoItem) => void;
  onSearchTag?: (tag: string) => void;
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

  // Multi-ring rooms for large albums (> 18 photos)
  const rooms = useMemo(() => buildCorridorRooms(gallery.items), [gallery.items]);
  const [roomIndex, setRoomIndex] = useState(0);
  const safeRoomIndex = Math.min(roomIndex, Math.max(0, rooms.length - 1));
  const activeRoom = rooms[safeRoomIndex] ?? rooms[0];
  const roomItems = activeRoom?.items ?? [];

  // Structural key so metadata-only edits never recreate the WebGL context or reset camera!
  const roomStructureKey = useMemo(() => `${activeRoom?.id ?? ""}::${roomItems.map((p) => p.rel).join("\0")}`, [
    activeRoom?.id,
    roomItems,
  ]);
  const roomItemsRef = useRef(roomItems);
  roomItemsRef.current = roomItems;

  const stageRef = useRef<HTMLDivElement>(null);
  const viewportRef = useRef<HTMLDivElement>(null);
  const pillRef = useRef<HTMLDivElement>(null);
  const detailImgBoxRef = useRef<HTMLDivElement>(null);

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
      // Keep helper available even right after unmount so tests can inspect 0 active contexts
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
    (slot: CorridorSlot) => {
      focusedSlotRef.current = slot;
      setFocusedPhotoIdx(slot.photoIndex);
      engineRef.current?.upgradePhotoToLarge(slot.photoIndex);

      const th = shortAngle(camRef.current.th, slot.angle);
      const isNarrow = (stageRef.current?.clientWidth ?? 1200) < 640;
      const dist = isNarrow ? Math.min(4.9, slot.focusDist * 1.08) : slot.focusDist;
      const targetR =
        slot.wall === "out"
          ? Math.max(R_IN + 1.35, R_OUT - dist)
          : Math.min(R_OUT - 1.35, R_IN + dist);

      const to: CorridorCamera = {
        th,
        r: targetR,
        yaw: slot.wall === "out" ? Math.PI / 2 : -Math.PI / 2,
        y: PY - 0.34,
        pitch: 0.02,
      };
      startGlide(to, 950, "focus");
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
      if (focusedSlotRef.current) {
        // When already focused, step directly to the next/prev outer-wall artwork smoothly
        const n = roomItemsRef.current.length;
        if (n <= 1) return;
        const nextPhotoIdx = (focusedSlotRef.current.photoIndex + dir + n) % n;
        const candidates = eng.slots.filter((s) => s.photoIndex === nextPhotoIdx);
        if (candidates.length > 0) {
          candidates.sort(
            (a, b) =>
              Math.abs(shortAngle(camRef.current.th, a.angle) - camRef.current.th) -
              Math.abs(shortAngle(camRef.current.th, b.angle) - camRef.current.th),
          );
          focusOnSlot(candidates[0]);
          return;
        }
      }
      const step = eng.stepAngle;
      targetThRef.current = (Math.round((targetThRef.current - WALK_D) / step) - dir) * step + WALK_D;
      if (reducedRef.current) camRef.current.th = targetThRef.current;
    },
    [focusOnSlot, interruptIntroIfActive],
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
      const photo = roomItemsRef.current[photoIdx];
      if (!photo) return;
      cleanupFlyer();
      hidePill();
      engineRef.current?.upgradePhotoToLarge(photoIdx);
      setDetailPhotoIdx(photoIdx);
      setInlineEditOpen(editMode && gallery.can_edit);

      if (reducedRef.current || !fromRect) {
        setDetailContentReady(true);
        return;
      }

      setDetailContentReady(false);
      setFlyingActive(true);
      const imgUrl = resolveUrlRef.current(photo.thumb_lg_url || photo.thumb_sm_url);

      // Next frame: measure destination frame rect and launch WAAPI flyer (exact 300ms cubic-bezier(.25,.75,.25,1))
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
        flyer.style.backgroundImage = imgUrl ? `url("${imgUrl.replace(/"/g, '\\"')}")` : "none";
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
    cleanupFlyer();
    const lastIdx = detailPhotoIdx;
    setDetailPhotoIdx(null);
    setDetailContentReady(false);
    setInlineEditOpen(false);
    // Keep camera focused smoothly on the last viewed photo in this ring
    const eng = engineRef.current;
    if (eng && lastIdx !== null) {
      const candidates = eng.slots.filter((s) => s.photoIndex === lastIdx);
      if (candidates.length > 0) {
        candidates.sort(
          (a, b) =>
            Math.abs(shortAngle(camRef.current.th, a.angle) - camRef.current.th) -
            Math.abs(shortAngle(camRef.current.th, b.angle) - camRef.current.th),
        );
        focusOnSlot(candidates[0]);
      }
    }
  }, [cleanupFlyer, detailPhotoIdx, focusOnSlot]);

  // Mount & manage engine lifecycle per active ring / fallback mode
  useEffect(() => {
    const vp = viewportRef.current;
    if (!vp) return;

    // Reset interaction states for the newly mounted ring
    focusedSlotRef.current = null;
    setFocusedPhotoIdx(null);
    setDetailPhotoIdx(null);
    setDetailContentReady(false);
    setEntered(false);
    hidePill();

    const engine = createCorridorEngine({
      container: vp,
      photos: roomItemsRef.current,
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

    // Entry camera pose + 1400ms exponential ease-out push-in (1 - 2^(-10t))
    camRef.current = {
      th: WALK_D + (reducedRef.current ? 0 : 0.16),
      r: WALK_POSE.r - (reducedRef.current ? 0 : 0.35),
      yaw: WALK_POSE.yaw,
      y: WALK_POSE.y,
      pitch: WALK_POSE.pitch,
    };
    targetThRef.current = WALK_D;
    startGlide({ th: WALK_D, ...WALK_POSE }, 1400, "intro");

    const enterRaf = requestAnimationFrame(() => setEntered(true));

    // ResizeObserver for crisp viewport sizing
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
            // Exact 1400ms exponential ease-out: 1 - 2^(-10t)
            const e = t >= 1 ? 1 : 1 - Math.pow(2, -10 * t);
            cam.th = glide.from.th + (glide.to.th - glide.from.th) * e;
            cam.r = glide.from.r + (glide.to.r - glide.from.r) * e;
          } else {
            // Exact 950ms focus/walk curves: quartic angle, quadratic yaw, cubic radial/height/pitch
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
          // Exact strolling inertia: exponential smoothing tau = 0.36s (~0.8s coast)
          if (reducedRef.current) {
            cam.th = targetThRef.current;
          } else {
            cam.th += (targetThRef.current - cam.th) * (1 - Math.exp(-dt / 0.36));
          }
        }

        const floatY = !reducedRef.current && !focusedSlotRef.current && !glideRef.current
          ? Math.sin(now * 0.001 * 0.85) * 0.018
          : 0;
        engine.render(camRef.current, now * 0.001, floatY);

        // Update lightweight DOM telemetry attributes for automated verification without React re-renders
        const stEl = stageRef.current;
        if (stEl) {
          stEl.dataset.corridorCamTh = camRef.current.th.toFixed(4);
          stEl.dataset.corridorCamR = camRef.current.r.toFixed(2);
          const stats = engine.getStats();
          stEl.dataset.webglTexturesActive = String(stats.texturesActive);
        }
      }

      rafId = requestAnimationFrame(tick);
    };
    rafId = requestAnimationFrame(tick);

    return () => {
      cancelAnimationFrame(enterRaf);
      cancelAnimationFrame(rafId);
      ro.disconnect();
      cleanupFlyer();
      engine.dispose();
      if (engineRef.current === engine) engineRef.current = null;
    };
  }, [roomStructureKey, forceFallback2D, cleanupFlyer, hidePill, startGlide]);

  // Live theme sync without losing WebGL context or camera state
  useEffect(() => {
    engineRef.current?.setTheme(themeMode);
  }, [themeMode]);

  // Sync in-place photo metadata edits (title/location/featured) onto wall plaques without rebuilding engine
  useEffect(() => {
    const eng = engineRef.current;
    if (!eng) return;
    roomItems.forEach((p, idx) => {
      eng.updatePhotoMeta(idx, p);
    });
  }, [roomItems]);

  // External focus jump (e.g. clicking a hit inside SimilarPanel)
  const lastFocusSeqRef = useRef(0);
  const pendingFocusRelRef = useRef<string | null>(null);

  const jumpToRoomPhoto = useCallback(
    (idxInRoom: number) => {
      const eng = engineRef.current;
      if (eng) {
        const candidates = eng.slots.filter((s) => s.photoIndex === idxInRoom);
        if (candidates.length > 0) {
          candidates.sort(
            (a, b) =>
              Math.abs(shortAngle(camRef.current.th, a.angle) - camRef.current.th) -
              Math.abs(shortAngle(camRef.current.th, b.angle) - camRef.current.th),
          );
          focusOnSlot(candidates[0]);
        }
        eng.upgradePhotoToLarge(idxInRoom);
      }
      setDetailPhotoIdx(idxInRoom);
      setDetailContentReady(true);
    },
    [focusOnSlot],
  );

  useEffect(() => {
    if (!focusRequest || focusRequest.seq <= lastFocusSeqRef.current) return;
    const targetRoomIdx = rooms.findIndex((rm) => rm.items.some((it) => it.rel === focusRequest.rel));
    if (targetRoomIdx < 0) return;
    lastFocusSeqRef.current = focusRequest.seq;
    if (targetRoomIdx !== safeRoomIndex) {
      pendingFocusRelRef.current = focusRequest.rel;
      setRoomIndex(targetRoomIdx);
    } else {
      const idxInRoom = roomItems.findIndex((it) => it.rel === focusRequest.rel);
      if (idxInRoom >= 0) jumpToRoomPhoto(idxInRoom);
    }
  }, [focusRequest, rooms, safeRoomIndex, roomItems, jumpToRoomPhoto]);

  useEffect(() => {
    const pending = pendingFocusRelRef.current;
    if (!pending) return;
    const idxInRoom = roomItems.findIndex((it) => it.rel === pending);
    if (idxInRoom >= 0) {
      pendingFocusRelRef.current = null;
      const id = requestAnimationFrame(() => jumpToRoomPhoto(idxInRoom));
      return () => cancelAnimationFrame(id);
    }
  }, [roomStructureKey, roomItems, jumpToRoomPhoto]);

  // Pointer & wheel interaction handlers on the 3D viewport
  useEffect(() => {
    const vp = viewportRef.current;
    if (!vp) return;

    const onWheel = (e: WheelEvent) => {
      if (detailOpenRef.current) return;
      e.preventDefault();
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

  // Keyboard navigation for both corridor and detail overlay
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
          e.preventDefault();
          closeDetailToCorridor();
        } else if (e.key === "ArrowLeft") {
          e.preventDefault();
          const n = roomItemsRef.current.length;
          if (n > 1) {
            const next = (detailPhotoIdx - 1 + n) % n;
            engineRef.current?.upgradePhotoToLarge(next);
            setDetailPhotoIdx(next);
          }
        } else if (e.key === "ArrowRight") {
          e.preventDefault();
          const n = roomItemsRef.current.length;
          if (n > 1) {
            const next = (detailPhotoIdx + 1) % n;
            engineRef.current?.upgradePhotoToLarge(next);
            setDetailPhotoIdx(next);
          }
        }
        return;
      }

      if (e.key === "Escape") {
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
  }, [closeDetailToCorridor, detailPhotoIdx, openDetailForPhoto, stepBack, stepSlot]);

  const focusedPhoto = focusedPhotoIdx !== null ? roomItems[focusedPhotoIdx] ?? null : null;
  const detailPhoto = detailPhotoIdx !== null ? roomItems[detailPhotoIdx] ?? null : null;
  const detailLgSrc = detailPhoto ? resolveUrl(detailPhoto.thumb_lg_url || detailPhoto.thumb_sm_url) : "";
  const detailOrigSrc = detailPhoto?.original_url ? resolveUrl(detailPhoto.original_url) : null;
  const detailExif = detailPhoto && gallery.show_exif ? formatExifTokens(detailPhoto.exif) : [];
  const detailDate = detailPhoto ? formatTakenDate(detailPhoto.taken_at ?? detailPhoto.modified_unix) : "";

  return (
    <div
      ref={stageRef}
      data-corridor-stage
      data-corridor-engine={engineKind}
      data-corridor-room-index={safeRoomIndex}
      data-corridor-room-count={rooms.length}
      data-corridor-focused-rel={focusedPhoto?.rel ?? ""}
      data-corridor-detail-open={detailPhoto ? "true" : "false"}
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

      {/* Multi-ring Exhibition Hall Switcher (>18 photos) */}
      {rooms.length > 1 && detailPhoto === null && (
        <div className="pointer-events-none fixed inset-x-0 top-[68px] z-30 flex justify-center px-3">
          <div
            role="tablist"
            aria-label="展厅分区切换"
            data-corridor-room-switcher
            className="dh-cor-hud-glass pointer-events-auto flex max-w-full items-center gap-1 overflow-x-auto rounded-full px-1.5 py-1"
          >
            {rooms.map((rm, idx) => {
              const active = idx === safeRoomIndex;
              return (
                <button
                  key={rm.id}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  data-corridor-room-tab={idx}
                  data-active={active ? "true" : "false"}
                  onClick={() => setRoomIndex(idx)}
                  className="dh-cor-room-pill shrink-0 rounded-full px-3 py-1 text-xs font-medium whitespace-nowrap transition"
                >
                  <span>{rm.shortLabel}</span>
                  <span className="dh-gal-mono ml-1.5 text-[10.5px] opacity-65">{rm.items.length}</span>
                </button>
              );
            })}
          </div>
        </div>
      )}

      {/* Graceful WebGL Fallback Notice Banner */}
      {fallbackReason && !fallbackDismissed && (
        <div
          role="status"
          data-corridor-fallback-banner
          className="fixed inset-x-3 bottom-24 z-35 mx-auto flex max-w-xl flex-wrap items-center justify-between gap-2.5 rounded-2xl border px-4 py-2.5 text-xs shadow-lg sm:bottom-6"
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
              <LayoutGrid className="size-3" /> 漫游墙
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

        {/* Bottom-Right Subtle Guide Hint */}
        <div className="dh-cor-hint hidden sm:block" aria-live="polite">
          {focusedPhoto ? (
            <>
              <div>再次点击作品或按 Enter 进入详情</div>
              <div className="opacity-70">Esc 或点击空白处退回环廊</div>
            </>
          ) : (
            <>
              <div>滚轮、拖拽或方向键沿曲墙漫步</div>
              <div className="opacity-70">点击任意画作自动拉近聚焦</div>
            </>
          )}
        </div>

        {/* Bottom-Left Exhibition Title (when strolling) OR Centered Focused Nameplate (when focused) */}
        {focusedPhoto ? (
          <div
            data-corridor-nameplate
            className="dh-cor-nameplate pointer-events-auto"
            onPointerDown={(e) => e.stopPropagation()}
          >
            <div className="min-w-0 flex-1">
              <div className="flex flex-wrap items-center gap-1.5 text-[11px]" style={{ color: "var(--cor-ink-60)" }}>
                <span className="dh-gal-mono">
                  {String((focusedPhotoIdx ?? 0) + 1).padStart(2, "0")} / {String(roomItems.length).padStart(2, "0")}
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
        ) : (
          <div className="dh-cor-caption" data-entered={entered ? "true" : "false"}>
            <span className="dh-cor-mask">
              <span className="dh-gal-mono text-[10.5px] tracking-[0.14em] uppercase" style={{ color: "var(--cor-ink-60)" }}>
                3D CURVED GALLERY · {activeRoom?.label} · {roomItems.length} 帧
              </span>
            </span>
            <span className="dh-cor-mask">
              <h1 className="dh-gal-serif mt-0.5 text-[24px] leading-tight font-semibold tracking-tight sm:text-[34px]">
                {gallery.title}
              </h1>
            </span>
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
          data-details-on={detailContentReady ? "true" : "false"}
          className="dh-cor-detail"
        >
          <div className="mx-auto grid max-w-5xl grid-cols-1 gap-6 px-4 pt-20 pb-12 sm:px-8 md:grid-cols-[minmax(280px,46%)_1fr] md:gap-10 md:pt-24">
            {/* Left: Framed Archival Print */}
            <div className="flex flex-col items-center md:sticky md:top-24 md:self-start">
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
                  <img
                    src={detailLgSrc}
                    alt={photoDisplayTitle(detailPhoto)}
                    className="size-full object-cover transition-opacity duration-150"
                    style={{ opacity: flyingActive ? 0 : 1 }}
                  />
                </div>
              </div>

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
                    disabled={roomItems.length <= 1}
                    onClick={() => {
                      const next = (detailPhotoIdx - 1 + roomItems.length) % roomItems.length;
                      engineRef.current?.upgradePhotoToLarge(next);
                      setDetailPhotoIdx(next);
                    }}
                    className="inline-flex size-8 items-center justify-center rounded-full border transition hover:opacity-80 disabled:opacity-35"
                    style={{ borderColor: "var(--cor-ink-25)", color: "var(--cor-ink)" }}
                  >
                    <ChevronLeft className="size-4" />
                  </button>
                  <span className="dh-gal-mono px-1.5 text-[11.5px]" style={{ color: "var(--cor-ink-60)" }}>
                    {String(detailPhotoIdx + 1).padStart(2, "0")} / {String(roomItems.length).padStart(2, "0")}
                  </span>
                  <button
                    type="button"
                    data-corridor-detail-next
                    aria-label="下一幅"
                    disabled={roomItems.length <= 1}
                    onClick={() => {
                      const next = (detailPhotoIdx + 1) % roomItems.length;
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
                  <p className="italic opacity-65">这幅作品尚未撰写图像说明。</p>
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

              {/* EXIF Strip */}
              {detailExif.length > 0 && (
                <div
                  className="rounded-xl border px-3.5 py-2.5"
                  style={{ borderColor: "var(--cor-ink-15)", background: "var(--cor-band)" }}
                >
                  <div className="dh-gal-mono text-[10px] tracking-[0.16em] uppercase" style={{ color: "var(--cor-ink-60)" }}>
                    EXIF · 拍摄参数
                  </div>
                  <div className="dh-gal-mono mt-1 flex flex-wrap gap-x-3 gap-y-1 text-xs" style={{ color: "var(--cor-ink)" }}>
                    {detailExif.map((tok, i) => (
                      <span key={i}>{tok}</span>
                    ))}
                  </div>
                </div>
              )}

              {/* Action Buttons */}
              <div className="flex flex-wrap items-center gap-2 pt-1">
                {onFindSimilar && (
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

                <button
                  type="button"
                  onClick={() => onOpenLightbox(detailPhoto.rel)}
                  className="inline-flex h-9 items-center gap-1.5 rounded-full border px-4 text-xs font-medium transition hover:opacity-80"
                  style={{ borderColor: "var(--cor-ink-25)", color: "var(--cor-ink)" }}
                >
                  <Maximize2 className="size-3.5" /> 全屏大图
                </button>

                {(gallery.allow_download || gallery.can_edit) && detailOrigSrc && (
                  <a
                    href={detailOrigSrc}
                    download={detailPhoto.name}
                    data-corridor-download
                    className="inline-flex h-9 items-center gap-1.5 rounded-full px-4 text-xs font-medium transition hover:opacity-90"
                    style={{ background: "var(--cor-ink)", color: "var(--cor-wall)" }}
                  >
                    <Download className="size-3.5" /> 下载原图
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
    </div>
  );
}
