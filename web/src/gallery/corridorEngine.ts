/**
 * Native WebGL1 (with 2D Canvas fallback) 3D Curved Print Gallery Engine.
 * Faithful to the spatial geometry & lighting of `web-ms-print-gallery`:
 *   - Outer curved wall radius: 18.0 m
 *   - Inner column radius: 12.2 m
 *   - Corridor width: 5.8 m, wall height: 6.2 m
 *   - Zero external 3D framework dependencies; explicit GPU resource tracking & disposal.
 *
 * Stage 7 (RHEA-349) Virtual Sliding Ring & Bounded LRU Texture Cache:
 *   - Albums <= 18 photos: stable single-ring layout (zero regression).
 *   - Albums > 18 photos (298 / 1000+): seamless Virtual Sliding Ring (18 outer + 18 inner slots)
 *     that dynamically rebinds backside slots (occluded behind the 12.2m inner column & fog)
 *     as `cam.th` advances continuously across 0..N-1 with wrap-around.
 *   - Bounded LRU caches for photo textures (max 48) and plaque textures (max 48) with strict
 *     `gl.deleteTexture()` eviction and zero memory/context leaks.
 */

import {
  formatTakenDate,
  hexToRgbTuple,
  photoDisplayTitle,
  type GalleryThemeMode,
  type PublicPhotoItem,
} from "../lib/gallery";
import {
  drawAudioCardToCanvas,
  drawMediaBadgeOnCanvas,
  drawVideoFallbackToCanvas,
  formatDuration,
  getMediaKind,
  isAudioItem,
  isVideoItem,
  markAudioNoCover,
  shouldAttemptAudioCover,
} from "../lib/galleryMedia";

// ---- Architectural Constants (exact web-ms-print-gallery proportions) ----
export const R_OUT = 18.0;
export const R_IN = 12.2;
export const H_WALL = 6.2;
export const PY = 1.95;
export const WALK_D = 0.14;
export const WALK_POSE = { r: 15.6, yaw: -0.3, y: 1.92, pitch: -0.12 } as const;

export const SINGLE_RING_MAX = 18;
export const VIRTUAL_OUTER_SLOTS = 18;
export const VIRTUAL_INNER_SLOTS = 18;
export const MAX_PHOTO_TEX_LRU = 48;
export const MAX_PLAQUE_TEX_LRU = 48;
const PREFETCH_AHEAD = 6;
const PREFETCH_BEHIND = 4;

export interface CorridorCamera {
  th: number;
  r: number;
  yaw: number;
  y: number;
  pitch: number;
}

export interface CorridorSlot {
  id: string;
  wall: "out" | "in";
  ringIndex: number;
  angle: number;
  virtualIndex: number;
  virtualAngle: number;
  photoIndex: number; // index inside active photoList (0..N-1)
  photo: PublicPhotoItem;
  photoW: number;
  photoH: number;
  frameW: number;
  frameH: number;
  center: [number, number, number];
  right: [number, number, number];
  up: [number, number, number];
  fwd: [number, number, number];
  focusDist: number;
}

export interface ProjectedRect {
  left: number;
  top: number;
  width: number;
  height: number;
}

export interface CorridorEngineStats {
  kind: "webgl" | "fallback2d";
  virtualMode: boolean;
  totalPhotos: number;
  cursorIndex: number;
  texturesCreated: number;
  texturesActive: number;
  photoTexturesActive: number;
  plaqueTexturesActive: number;
  texturesEvicted: number;
  buffersActive: number;
  disposed: boolean;
}

export interface SlotTargetResult {
  slot: CorridorSlot;
  targetTh: number;
  teleport: boolean;
}

export interface CorridorEngine {
  readonly kind: "webgl" | "fallback2d";
  readonly virtualMode: boolean;
  readonly slots: CorridorSlot[];
  readonly stepAngle: number;
  readonly photoStepAngle: number;
  resize(): void;
  setTheme(theme: GalleryThemeMode): void;
  updatePhotoMeta(photoIndex: number, photo: PublicPhotoItem): void;
  upgradePhotoToLarge(photoIndex: number): void;
  syncToCamera(camTh: number): number;
  findOrPrepareSlotForPhoto(photoIndex: number, currentCamTh: number): SlotTargetResult | null;
  computeWalkTargetForPhoto(photoIndex: number, currentCamTh: number): { targetTh: number; teleport: boolean };
  render(cam: CorridorCamera, tSec: number, floatY: number): void;
  pick(clientX: number, clientY: number): CorridorSlot | null;
  projectRect(slot: CorridorSlot): ProjectedRect;
  getStats(): CorridorEngineStats;
  dispose(): void;
}

// Global telemetry counter for leak-free verification in automated tests
let _activeWebGLContexts = 0;
let _totalWebGLCreated = 0;
let _totalWebGLDisposed = 0;

export function getGlobalCorridorWebGLHealth() {
  return {
    activeContexts: _activeWebGLContexts,
    totalCreated: _totalWebGLCreated,
    totalDisposed: _totalWebGLDisposed,
  };
}

function posMod(n: number, m: number): number {
  if (m <= 0) return 0;
  return ((n % m) + m) % m;
}

function shortAngle(from: number, to: number): number {
  let d = (to - from) % (Math.PI * 2);
  if (d > Math.PI) d -= Math.PI * 2;
  if (d < -Math.PI) d += Math.PI * 2;
  return from + d;
}

// ---- Theme Palettes ----

interface ThemePalette {
  bgRgb: [number, number, number];
  fogNear: number;
  fogFar: number;
  outerStops: Array<[number, string]>;
  innerStops: Array<[number, string]>;
  floorStops: Array<[number, string]>;
  ceilingHex: [number, number, number];
  frameFront: [number, number, number];
  frameSide: [number, number, number];
  matColor: [number, number, number];
  haloInner: string;
  haloOuter: string;
  shadowInner: string;
  shadowOuter: string;
  plaqueTitle: string;
  plaqueSub: string;
  fallbackSky: [string, string, string];
  fallbackFrame: string;
  fallbackMat: string;
  fallbackShadow: string;
}

const LIGHT_PALETTE: ThemePalette = {
  bgRgb: [255 / 255, 249 / 255, 236 / 255], // #FFF9EC
  fogNear: 10,
  fogFar: 46,
  outerStops: [
    [0, "#F3E6D0"],
    [0.04, "#F5EBD8"],
    [0.2, "#FBF3E3"],
    [0.6, "#FBF3E3"],
    [0.86, "#F8EDD9"],
    [0.955, "#EFDFC4"],
    [0.97, "#E7D2B1"],
    [1, "#E2CAA5"],
  ],
  innerStops: [
    [0, "#F4E8D4"],
    [0.04, "#F7EEDD"],
    [0.3, "#FFFAF0"],
    [0.8, "#FDF5E6"],
    [0.955, "#F1E1C6"],
    [0.97, "#E8D4B4"],
    [1, "#E3CCA8"],
  ],
  floorStops: [
    [0, "#EAD2AB"],
    [0.12, "#EDD6B0"],
    [0.55, "#F8E7D2"], // warm apricot #F8E7D2
    [0.9, "#F1DEC0"],
    [1, "#E8CFA8"],
  ],
  ceilingHex: [250 / 255, 241 / 255, 224 / 255], // #FAF1E0
  frameFront: [211 / 255, 170 / 255, 114 / 255], // #D3AA72 warm oak
  frameSide: [179 / 255, 138 / 255, 86 / 255],
  matColor: [246 / 255, 234 / 255, 216 / 255], // #F6EAD8 archival cream mat
  haloInner: "rgba(255,255,255,0.92)",
  haloOuter: "rgba(255,249,236,0)",
  shadowInner: "rgba(120,90,50,0.28)",
  shadowOuter: "rgba(120,90,50,0)",
  plaqueTitle: "#3A3550",
  plaqueSub: "rgba(58,53,80,0.68)",
  fallbackSky: ["#FAF1E0", "#FFF9EC", "#F1DCBA"],
  fallbackFrame: "#D3AA72",
  fallbackMat: "#F6EAD8",
  fallbackShadow: "rgba(110,82,46,0.22)",
};

const DARK_PALETTE: ThemePalette = {
  bgRgb: [18 / 255, 16 / 255, 14 / 255], // #12100E warm darkroom charcoal
  fogNear: 9,
  fogFar: 42,
  outerStops: [
    [0, "#141210"],
    [0.05, "#191614"],
    [0.24, "#231F1B"],
    [0.62, "#24201C"],
    [0.88, "#1C1916"],
    [0.96, "#141210"],
    [1, "#0E0D0B"],
  ],
  innerStops: [
    [0, "#161311"],
    [0.05, "#1C1815"],
    [0.3, "#28231E"],
    [0.8, "#221E1A"],
    [0.96, "#161311"],
    [1, "#100E0C"],
  ],
  floorStops: [
    [0, "#161310"],
    [0.5, "#1E1A16"],
    [1, "#13110F"],
  ],
  ceilingHex: [18 / 255, 16 / 255, 14 / 255],
  frameFront: [108 / 255, 88 / 255, 66 / 255], // dark walnut-bronze
  frameSide: [74 / 255, 60 / 255, 45 / 255],
  matColor: [236 / 255, 228 / 255, 214 / 255], // warm museum white mat under spotlight
  haloInner: "rgba(255,228,186,0.18)", // focused low-glare museum spotlight glow
  haloOuter: "rgba(255,228,186,0)",
  shadowInner: "rgba(0,0,0,0.58)",
  shadowOuter: "rgba(0,0,0,0)",
  plaqueTitle: "#F2EDE5",
  plaqueSub: "rgba(242,237,229,0.62)",
  fallbackSky: ["#12100E", "#1C1815", "#14110F"],
  fallbackFrame: "#6C5842",
  fallbackMat: "#ECE4D6",
  fallbackShadow: "rgba(0,0,0,0.52)",
};

function getPalette(theme: GalleryThemeMode): ThemePalette {
  return theme === "dark" ? DARK_PALETTE : LIGHT_PALETTE;
}

// ---- Photo Frame Sizing & Ring Slot Layout ----

function computeFrameMetrics(photo: PublicPhotoItem): {
  photoW: number;
  photoH: number;
  frameW: number;
  frameH: number;
  focusDist: number;
} {
  const kind = getMediaKind(photo);
  const rawAspect =
    photo.width && photo.height && photo.height > 0
      ? photo.width / photo.height
      : kind === "video"
        ? 16 / 9
        : kind === "audio"
          ? 1
          : 4 / 3;
  const aspect = Math.max(0.62, Math.min(1.68, rawAspect));

  let photoW: number;
  let photoH: number;
  if (aspect < 1) {
    photoH = 1.78;
    photoW = Math.max(1.12, Math.min(1.78, photoH * aspect));
  } else {
    photoW = Math.max(1.52, Math.min(2.22, 1.54 * Math.sqrt(aspect)));
    photoH = photoW / aspect;
    if (photoH > 1.82) {
      photoH = 1.82;
      photoW = photoH * aspect;
    }
  }

  const matPad = 0.09;
  const frameBorder = 0.045;
  const frameW = photoW + (matPad + frameBorder) * 2;
  const frameH = photoH + (matPad + frameBorder) * 2;

  // Comfortable viewing distance keeping the full framed print nicely centered (web-ms-print-gallery baseline 4.26m)
  const focusDist = Math.max(3.95, Math.min(4.85, Math.max(4.15, frameW * 1.85, frameH * 1.98)));
  return { photoW, photoH, frameW, frameH, focusDist };
}

function createSlotAt(
  wall: "out" | "in",
  ringIndex: number,
  angle: number,
  virtualIndex: number,
  virtualAngle: number,
  photoIndex: number,
  photo: PublicPhotoItem,
): CorridorSlot {
  const m = computeFrameMetrics(photo);
  // Inward clearance on outer concave wall so even widest landscape frames & shadows never clip cylinder
  const rad = wall === "out" ? R_OUT - 0.075 : R_IN + 0.035;
  const cx = Math.cos(angle) * rad;
  const cz = Math.sin(angle) * rad;
  const fwd: [number, number, number] =
    wall === "out" ? [-Math.cos(angle), 0, -Math.sin(angle)] : [Math.cos(angle), 0, Math.sin(angle)];
  const up: [number, number, number] = [0, 1, 0];
  // right = up x fwd (verified viewer-right on both outer & inner curved walls)
  const right: [number, number, number] = [
    up[1] * fwd[2] - up[2] * fwd[1],
    up[2] * fwd[0] - up[0] * fwd[2],
    up[0] * fwd[1] - up[1] * fwd[0],
  ];

  return {
    id: `${wall}-${ringIndex}-${virtualIndex}-${photo.rel}`,
    wall,
    ringIndex,
    angle,
    virtualIndex,
    virtualAngle,
    photoIndex,
    photo,
    ...m,
    center: [cx, PY, cz],
    right,
    up,
    fwd,
  };
}

function rebindSlotInPlace(
  slot: CorridorSlot,
  virtualIndex: number,
  virtualAngle: number,
  photoIndex: number,
  photo: PublicPhotoItem,
): void {
  const m = computeFrameMetrics(photo);
  slot.id = `${slot.wall}-${slot.ringIndex}-${virtualIndex}-${photo.rel}`;
  slot.virtualIndex = virtualIndex;
  slot.virtualAngle = virtualAngle;
  slot.photoIndex = photoIndex;
  slot.photo = photo;
  slot.photoW = m.photoW;
  slot.photoH = m.photoH;
  slot.frameW = m.frameW;
  slot.frameH = m.frameH;
  slot.focusDist = m.focusDist;
}

export function buildRingSlots(photos: PublicPhotoItem[]): {
  slots: CorridorSlot[];
  stepAngle: number;
  photoStepAngle: number;
  virtualMode: boolean;
} {
  const n = photos.length;
  if (n === 0) {
    const stepAngle = (Math.PI * 2) / 24;
    return { slots: [], stepAngle, photoStepAngle: stepAngle, virtualMode: false };
  }

  // Virtual Sliding Ring for >18 photos: 18 outer + 18 inner slots interleaved sequentially
  if (n > SINGLE_RING_MAX) {
    const stepAngle = (Math.PI * 2) / VIRTUAL_OUTER_SLOTS;
    const photoStepAngle = stepAngle / 2;
    const slots: CorridorSlot[] = [];

    // Initial window centered near cam.th = WALK_D (vBase = 0, targetV = 2)
    const targetV = 2;
    for (let s = 0; s < VIRTUAL_OUTER_SLOTS; s++) {
      const lap = Math.round((targetV / 2 - s) / VIRTUAL_OUTER_SLOTS);
      const v = 2 * (s + VIRTUAL_OUTER_SLOTS * lap);
      const angle = -s * stepAngle;
      const virtualAngle = -v * photoStepAngle;
      const pIdx = posMod(v, n);
      slots.push(createSlotAt("out", s, angle, v, virtualAngle, pIdx, photos[pIdx]));
    }
    for (let k = 0; k < VIRTUAL_INNER_SLOTS; k++) {
      const lap = Math.round(((targetV - 1) / 2 - k) / VIRTUAL_INNER_SLOTS);
      const v = 2 * (k + VIRTUAL_INNER_SLOTS * lap) + 1;
      const angle = -(k + 0.5) * stepAngle;
      const virtualAngle = -v * photoStepAngle;
      const pIdx = posMod(v, n);
      slots.push(createSlotAt("in", k, angle, v, virtualAngle, pIdx, photos[pIdx]));
    }
    return { slots, stepAngle, photoStepAngle, virtualMode: true };
  }

  // Static Single Ring (<= 18 photos): generous spacing around 113m outer wall & 76.6m inner wall
  let outerCount: number;
  if (n >= 13) {
    outerCount = n;
  } else if (n >= 10) {
    outerCount = n * 2;
  } else {
    const cycles = Math.max(2, Math.round(22 / n));
    outerCount = Math.min(27, cycles * n);
  }

  let innerCount: number;
  if (n >= 11) {
    innerCount = Math.min(18, n);
  } else {
    const cycles = Math.max(1, Math.round(15 / n));
    innerCount = Math.min(18, Math.max(12, cycles * n));
  }

  const stepAngle = (Math.PI * 2) / outerCount;
  const slots: CorridorSlot[] = [];

  for (let s = 0; s < outerCount; s++) {
    const angle = -s * stepAngle;
    const pIdx = s % n;
    slots.push(createSlotAt("out", s, angle, s, angle, pIdx, photos[pIdx]));
  }

  const innerOffset = Math.floor(n / 2);
  const innerStep = (Math.PI * 2) / innerCount;
  for (let k = 0; k < innerCount; k++) {
    const angle = -(k + 0.5) * innerStep;
    const pIdx = (k + innerOffset) % n;
    slots.push(createSlotAt("in", k, angle, k, angle, pIdx, photos[pIdx]));
  }

  return { slots, stepAngle, photoStepAngle: stepAngle, virtualMode: false };
}

// ---- Shared Virtual Sliding Window Controller (used by both WebGL & 2D Fallback) ----

interface WindowSyncController {
  readonly virtualMode: boolean;
  readonly slots: CorridorSlot[];
  readonly stepAngle: number;
  readonly photoStepAngle: number;
  getCursorIndex(): number;
  getActivePhotoSet(): Set<number>;
  getDesiredPhotoOrder(camTh: number): number[];
  sync(camTh: number, onSlotRebound?: (slotIdx: number, slot: CorridorSlot) => void): number;
  findOrPrepareSlotForPhoto(
    photoIndex: number,
    currentCamTh: number,
    onSlotRebound?: (slotIdx: number, slot: CorridorSlot) => void,
  ): SlotTargetResult | null;
  computeWalkTargetForPhoto(photoIndex: number, currentCamTh: number): { targetTh: number; teleport: boolean };
}

function createWindowSyncController(photoList: PublicPhotoItem[]): WindowSyncController {
  const built = buildRingSlots(photoList);
  const { slots, stepAngle, photoStepAngle, virtualMode } = built;
  let lastVBase: number | null = null;
  let cursorIndex = 0;

  function computeCursor(camTh: number): number {
    const n = photoList.length;
    if (n === 0) return 0;
    const v = Math.round((WALK_D - camTh) / photoStepAngle);
    return posMod(v, n);
  }

  function getActivePhotoSet(): Set<number> {
    const set = new Set<number>();
    for (let i = 0; i < slots.length; i++) {
      set.add(slots[i].photoIndex);
    }
    return set;
  }

  function getDesiredPhotoOrder(camTh: number): number[] {
    const n = photoList.length;
    if (n === 0) return [];
    if (!virtualMode) {
      // Static ring <= 18: order by angular distance from camera so front slots load first
      const ordered = slots
        .map((s) => ({
          idx: s.photoIndex,
          dist: Math.abs(shortAngle(camTh, s.angle) - camTh),
        }))
        .sort((a, b) => a.dist - b.dist);
      const seen = new Set<number>();
      const out: number[] = [];
      for (const item of ordered) {
        if (!seen.has(item.idx)) {
          seen.add(item.idx);
          out.push(item.idx);
        }
      }
      for (let i = 0; i < n; i++) {
        if (!seen.has(i)) out.push(i);
      }
      return out;
    }

    // Virtual sliding ring: active slots sorted by closeness to camera, then prefetch ahead & behind
    const vBase = Math.round(-camTh / photoStepAngle);
    const targetV = vBase + 2;
    const seen = new Set<number>();
    const out: number[] = [];

    const activeSorted = slots
      .map((s) => ({ idx: s.photoIndex, dist: Math.abs(s.virtualIndex - targetV) }))
      .sort((a, b) => a.dist - b.dist);
    for (const item of activeSorted) {
      if (!seen.has(item.idx)) {
        seen.add(item.idx);
        out.push(item.idx);
      }
    }

    // Prefetch ahead (upcoming slots beyond the current forward half-ring)
    for (let step = 1; step <= PREFETCH_AHEAD; step++) {
      const pIdx = posMod(targetV + VIRTUAL_OUTER_SLOTS + step, n);
      if (!seen.has(pIdx)) {
        seen.add(pIdx);
        out.push(pIdx);
      }
    }
    // Prefetch behind (for reverse strolling)
    for (let step = 1; step <= PREFETCH_BEHIND; step++) {
      const pIdx = posMod(targetV - VIRTUAL_OUTER_SLOTS - step, n);
      if (!seen.has(pIdx)) {
        seen.add(pIdx);
        out.push(pIdx);
      }
    }
    return out;
  }

  function sync(camTh: number, onSlotRebound?: (slotIdx: number, slot: CorridorSlot) => void): number {
    const n = photoList.length;
    cursorIndex = computeCursor(camTh);
    if (!virtualMode || n === 0) return cursorIndex;

    const vBase = Math.round(-camTh / photoStepAngle);
    if (vBase === lastVBase) return cursorIndex;
    lastVBase = vBase;

    // Bias +2 half-steps forward into camera gaze so the rebind seam stays strictly behind the camera (~160°-180°)
    const targetV = vBase + 2;

    for (let s = 0; s < VIRTUAL_OUTER_SLOTS; s++) {
      const lap = Math.round((targetV / 2 - s) / VIRTUAL_OUTER_SLOTS);
      const newV = 2 * (s + VIRTUAL_OUTER_SLOTS * lap);
      const slot = slots[s];
      if (slot.virtualIndex !== newV) {
        const pIdx = posMod(newV, n);
        rebindSlotInPlace(slot, newV, -newV * photoStepAngle, pIdx, photoList[pIdx]);
        onSlotRebound?.(s, slot);
      }
    }

    for (let k = 0; k < VIRTUAL_INNER_SLOTS; k++) {
      const lap = Math.round(((targetV - 1) / 2 - k) / VIRTUAL_INNER_SLOTS);
      const newV = 2 * (k + VIRTUAL_INNER_SLOTS * lap) + 1;
      const slotIdx = VIRTUAL_OUTER_SLOTS + k;
      const slot = slots[slotIdx];
      if (slot.virtualIndex !== newV) {
        const pIdx = posMod(newV, n);
        rebindSlotInPlace(slot, newV, -newV * photoStepAngle, pIdx, photoList[pIdx]);
        onSlotRebound?.(slotIdx, slot);
      }
    }

    return cursorIndex;
  }

  function nearestVirtualIndexForPhoto(photoIndex: number, currentCamTh: number): number {
    const n = photoList.length;
    const vBase = Math.round((WALK_D - currentCamTh) / photoStepAngle);
    return Math.round((vBase - photoIndex) / n) * n + photoIndex;
  }

  function findOrPrepareSlotForPhoto(
    photoIndex: number,
    currentCamTh: number,
    onSlotRebound?: (slotIdx: number, slot: CorridorSlot) => void,
  ): SlotTargetResult | null {
    const n = photoList.length;
    if (n === 0 || photoIndex < 0 || photoIndex >= n) return null;

    if (!virtualMode) {
      const candidates = slots.filter((s) => s.photoIndex === photoIndex);
      if (candidates.length === 0) return null;
      candidates.sort(
        (a, b) =>
          Math.abs(shortAngle(currentCamTh, a.angle) - currentCamTh) -
          Math.abs(shortAngle(currentCamTh, b.angle) - currentCamTh),
      );
      const chosen = candidates[0];
      return {
        slot: chosen,
        targetTh: shortAngle(currentCamTh, chosen.angle),
        teleport: false,
      };
    }

    // Check if target photo is already mounted near the camera
    const nearby = slots.filter(
      (s) => s.photoIndex === photoIndex && Math.abs(s.virtualAngle - currentCamTh) <= Math.PI * 0.92,
    );
    if (nearby.length > 0) {
      nearby.sort((a, b) => Math.abs(a.virtualAngle - currentCamTh) - Math.abs(b.virtualAngle - currentCamTh));
      const chosen = nearby[0];
      return {
        slot: chosen,
        targetTh: chosen.virtualAngle,
        teleport: false,
      };
    }

    // Target photo is outside the current visible ring: position sliding window at vTarget
    const vTarget = nearestVirtualIndexForPhoto(photoIndex, currentCamTh);
    const targetTh = -vTarget * photoStepAngle;
    lastVBase = null;
    sync(targetTh, onSlotRebound);
    const chosen = slots.find((s) => s.virtualIndex === vTarget) ?? slots.find((s) => s.photoIndex === photoIndex);
    if (!chosen) return null;
    return {
      slot: chosen,
      targetTh: chosen.virtualAngle,
      teleport: Math.abs(chosen.virtualAngle - currentCamTh) > Math.PI * 1.15,
    };
  }

  function computeWalkTargetForPhoto(photoIndex: number, currentCamTh: number): { targetTh: number; teleport: boolean } {
    const n = photoList.length;
    if (n === 0) return { targetTh: WALK_D, teleport: false };
    const safeIdx = posMod(photoIndex, n);
    if (!virtualMode) {
      const candidates = slots.filter((s) => s.wall === "out" && s.photoIndex === safeIdx);
      const baseAngle = candidates.length > 0 ? candidates[0].angle : -safeIdx * stepAngle;
      return { targetTh: shortAngle(currentCamTh, baseAngle + WALK_D), teleport: false };
    }
    const vTarget = nearestVirtualIndexForPhoto(safeIdx, currentCamTh);
    const targetTh = -vTarget * photoStepAngle + WALK_D;
    const teleport = Math.abs(targetTh - currentCamTh) > Math.PI * 1.25;
    return { targetTh, teleport };
  }

  return {
    virtualMode,
    slots,
    stepAngle,
    photoStepAngle,
    getCursorIndex: () => cursorIndex,
    getActivePhotoSet,
    getDesiredPhotoOrder,
    sync,
    findOrPrepareSlotForPhoto,
    computeWalkTargetForPhoto,
  };
}

// ---- Minimal 4x4 Column-Major Matrix Math (Zero Dependencies) ----

function mat4Identity(): Float32Array {
  const m = new Float32Array(16);
  m[0] = 1;
  m[5] = 1;
  m[10] = 1;
  m[15] = 1;
  return m;
}

function mat4Perspective(fovRad: number, aspect: number, near: number, far: number): Float32Array {
  const f = 1.0 / Math.tan(fovRad * 0.5);
  const nf = 1 / (near - far);
  const m = new Float32Array(16);
  m[0] = f / Math.max(0.01, aspect);
  m[5] = f;
  m[10] = (far + near) * nf;
  m[11] = -1;
  m[14] = 2 * far * near * nf;
  return m;
}

function mat4LookAt(
  eye: [number, number, number],
  target: [number, number, number],
  up: [number, number, number],
): Float32Array {
  let zx = eye[0] - target[0];
  let zy = eye[1] - target[1];
  let zz = eye[2] - target[2];
  let len = Math.hypot(zx, zy, zz) || 1;
  zx /= len;
  zy /= len;
  zz /= len;

  let xx = up[1] * zz - up[2] * zy;
  let xy = up[2] * zx - up[0] * zz;
  let xz = up[0] * zy - up[1] * zx;
  len = Math.hypot(xx, xy, xz) || 1;
  xx /= len;
  xy /= len;
  xz /= len;

  const yx = zy * xz - zz * xy;
  const yy = zz * xx - zx * xz;
  const yz = zx * xy - zy * xx;

  const m = new Float32Array(16);
  m[0] = xx;
  m[1] = yx;
  m[2] = zx;
  m[3] = 0;
  m[4] = xy;
  m[5] = yy;
  m[6] = zy;
  m[7] = 0;
  m[8] = xz;
  m[9] = yz;
  m[10] = zz;
  m[11] = 0;
  m[12] = -(xx * eye[0] + xy * eye[1] + xz * eye[2]);
  m[13] = -(yx * eye[0] + yy * eye[1] + yz * eye[2]);
  m[14] = -(zx * eye[0] + zy * eye[1] + zz * eye[2]);
  m[15] = 1;
  return m;
}

function mat4Multiply(a: Float32Array, b: Float32Array): Float32Array {
  const out = new Float32Array(16);
  for (let c = 0; c < 4; c++) {
    const b0 = b[c * 4];
    const b1 = b[c * 4 + 1];
    const b2 = b[c * 4 + 2];
    const b3 = b[c * 4 + 3];
    out[c * 4] = a[0] * b0 + a[4] * b1 + a[8] * b2 + a[12] * b3;
    out[c * 4 + 1] = a[1] * b0 + a[5] * b1 + a[9] * b2 + a[13] * b3;
    out[c * 4 + 2] = a[2] * b0 + a[6] * b1 + a[10] * b2 + a[14] * b3;
    out[c * 4 + 3] = a[3] * b0 + a[7] * b1 + a[11] * b2 + a[15] * b3;
  }
  return out;
}

function mat4Invert(m: Float32Array): Float32Array | null {
  const inv = new Float32Array(16);
  const a00 = m[0], a01 = m[1], a02 = m[2], a03 = m[3];
  const a10 = m[4], a11 = m[5], a12 = m[6], a13 = m[7];
  const a20 = m[8], a21 = m[9], a22 = m[10], a23 = m[11];
  const a30 = m[12], a31 = m[13], a32 = m[14], a33 = m[15];

  const b00 = a00 * a11 - a01 * a10;
  const b01 = a00 * a12 - a02 * a10;
  const b02 = a00 * a13 - a03 * a10;
  const b03 = a01 * a12 - a02 * a11;
  const b04 = a01 * a13 - a03 * a11;
  const b05 = a02 * a13 - a03 * a12;
  const b06 = a20 * a31 - a21 * a30;
  const b07 = a20 * a32 - a22 * a30;
  const b08 = a20 * a33 - a23 * a30;
  const b09 = a21 * a32 - a22 * a31;
  const b10 = a21 * a33 - a23 * a31;
  const b11 = a22 * a33 - a23 * a32;

  let det = b00 * b11 - b01 * b10 + b02 * b09 + b03 * b08 - b04 * b07 + b05 * b06;
  if (Math.abs(det) < 1e-8) return null;
  det = 1 / det;

  inv[0] = (a11 * b11 - a12 * b10 + a13 * b09) * det;
  inv[1] = (a02 * b10 - a01 * b11 - a03 * b09) * det;
  inv[2] = (a31 * b05 - a32 * b04 + a33 * b03) * det;
  inv[3] = (a22 * b04 - a21 * b05 - a23 * b03) * det;
  inv[4] = (a12 * b08 - a10 * b11 - a13 * b07) * det;
  inv[5] = (a00 * b11 - a02 * b08 + a03 * b07) * det;
  inv[6] = (a32 * b02 - a30 * b05 - a33 * b01) * det;
  inv[7] = (a20 * b05 - a22 * b02 + a23 * b01) * det;
  inv[8] = (a10 * b10 - a11 * b08 + a13 * b06) * det;
  inv[9] = (a01 * b08 - a00 * b10 - a03 * b06) * det;
  inv[10] = (a30 * b04 - a31 * b02 + a33 * b00) * det;
  inv[11] = (a21 * b02 - a20 * b04 - a23 * b00) * det;
  inv[12] = (a11 * b07 - a10 * b09 - a12 * b06) * det;
  inv[13] = (a00 * b09 - a01 * b07 + a02 * b06) * det;
  inv[14] = (a31 * b01 - a30 * b03 - a32 * b00) * det;
  inv[15] = (a20 * b03 - a21 * b01 + a22 * b00) * det;
  return inv;
}

function transformPoint4(m: Float32Array, x: number, y: number, z: number): [number, number, number, number] {
  return [
    m[0] * x + m[4] * y + m[8] * z + m[12],
    m[1] * x + m[5] * y + m[9] * z + m[13],
    m[2] * x + m[6] * y + m[10] * z + m[14],
    m[3] * x + m[7] * y + m[11] * z + m[15],
  ];
}

function makeBasisMatrix(
  origin: [number, number, number],
  right: [number, number, number],
  up: [number, number, number],
  fwd: [number, number, number],
  sx = 1,
  sy = 1,
  sz = 1,
): Float32Array {
  const m = new Float32Array(16);
  m[0] = right[0] * sx;
  m[1] = right[1] * sx;
  m[2] = right[2] * sx;
  m[4] = up[0] * sy;
  m[5] = up[1] * sy;
  m[6] = up[2] * sy;
  m[8] = fwd[0] * sz;
  m[9] = fwd[1] * sz;
  m[10] = fwd[2] * sz;
  m[12] = origin[0];
  m[13] = origin[1];
  m[14] = origin[2];
  m[15] = 1;
  return m;
}

// ---- Procedural Canvas Texture Builders ----

function makeVerticalGradientCanvas(stops: Array<[number, string]>): HTMLCanvasElement {
  const c = document.createElement("canvas");
  c.width = 4;
  c.height = 512;
  const g = c.getContext("2d")!;
  const gr = g.createLinearGradient(0, 0, 0, 512);
  for (const [o, col] of stops) gr.addColorStop(o, col);
  g.fillStyle = gr;
  g.fillRect(0, 0, 4, 512);
  return c;
}

function makeFloorRadialCanvas(stops: Array<[number, string]>): HTMLCanvasElement {
  const c = document.createElement("canvas");
  c.width = 512;
  c.height = 512;
  const g = c.getContext("2d")!;
  const gr = g.createRadialGradient(256, 256, 256 * (R_IN / R_OUT), 256, 256, 256);
  for (const [o, col] of stops) gr.addColorStop(o, col);
  g.fillStyle = gr;
  g.fillRect(0, 0, 512, 512);
  return c;
}

function makeRadialSoftCanvas(innerCol: string, outerCol: string, midStop: number): HTMLCanvasElement {
  const c = document.createElement("canvas");
  c.width = 128;
  c.height = 128;
  const g = c.getContext("2d")!;
  const gr = g.createRadialGradient(64, 64, 64 * midStop, 64, 64, 64);
  gr.addColorStop(0, innerCol);
  gr.addColorStop(1, outerCol);
  g.fillStyle = gr;
  g.fillRect(0, 0, 128, 128);
  return c;
}

function makePlaqueCanvas(photo: PublicPhotoItem, palette: ThemePalette): HTMLCanvasElement {
  // Power-of-two 512x256 so WebGL1 mipmaps + anisotropic filtering keep oblique plaque text razor sharp
  const c = document.createElement("canvas");
  c.width = 512;
  c.height = 256;
  const g = c.getContext("2d")!;
  g.clearRect(0, 0, 512, 256);

  const title = photoDisplayTitle(photo);
  const subParts: string[] = [];
  const kind = getMediaKind(photo);
  if (kind === "video") {
    const dur = formatDuration(photo.duration_secs);
    subParts.push(dur ? `视频 · ${dur}` : "视频");
  } else if (kind === "audio") {
    const dur = formatDuration(photo.duration_secs);
    subParts.push(dur ? `音频 · ${dur}` : "音频");
  }
  if (photo.location_label) subParts.push(photo.location_label);
  const dateStr = formatTakenDate(photo.taken_at ?? photo.modified_unix);
  if (dateStr) subParts.push(dateStr);
  const subLine = subParts.join(" · ") || photo.chapter || "Exhibition Print";

  g.fillStyle = palette.plaqueTitle;
  g.font = '600 44px "Songti SC","Noto Serif SC",Georgia,serif';
  g.textBaseline = "alphabetic";
  let drawTitle = title;
  while (drawTitle.length > 2 && g.measureText(drawTitle).width > 474) {
    drawTitle = drawTitle.slice(0, -2) + "…";
  }
  g.fillText(drawTitle, 14, 68);

  g.fillStyle = palette.plaqueSub;
  g.font = '28px ui-monospace,SFMono-Regular,Menlo,Consolas,monospace';
  let drawSub = subLine;
  while (drawSub.length > 2 && g.measureText(drawSub).width > 474) {
    drawSub = drawSub.slice(0, -2) + "…";
  }
  g.fillText(drawSub, 14, 126);

  if (photo.featured) {
    g.fillStyle = palette.plaqueSub;
    g.font = '24px "PingFang SC","Noto Sans SC",system-ui,sans-serif';
    g.fillText("★ 精选作品", 14, 178);
  }
  return c;
}

function softPlaceholderRgb(photo: PublicPhotoItem, theme: GalleryThemeMode): [number, number, number] {
  const rgb = hexToRgbTuple(photo.dominant_color);
  const base: [number, number, number] = theme === "dark" ? [42, 38, 34] : [235, 224, 206];
  if (!rgb) return [base[0] / 255, base[1] / 255, base[2] / 255];
  const mix = theme === "dark" ? 0.34 : 0.28;
  return [
    (base[0] * (1 - mix) + rgb[0] * mix) / 255,
    (base[1] * (1 - mix) + rgb[1] * mix) / 255,
    (base[2] * (1 - mix) + rgb[2] * mix) / 255,
  ];
}

// ---- Geometry Builders (interleaved [x, y, z, u, v]) ----

function buildCylinderMesh(radius: number, height: number, segs: number, inward: boolean): {
  verts: Float32Array;
  indices: Uint16Array;
} {
  const verts = new Float32Array((segs + 1) * 2 * 5);
  const indices = new Uint16Array(segs * 6);
  let vi = 0;
  for (let i = 0; i <= segs; i++) {
    const u = i / segs;
    const a = u * Math.PI * 2;
    const x = Math.cos(a) * radius;
    const z = Math.sin(a) * radius;
    verts[vi++] = x;
    verts[vi++] = height;
    verts[vi++] = z;
    verts[vi++] = u;
    verts[vi++] = 0;
    verts[vi++] = x;
    verts[vi++] = 0;
    verts[vi++] = z;
    verts[vi++] = u;
    verts[vi++] = 1;
  }
  let ii = 0;
  for (let i = 0; i < segs; i++) {
    const a = i * 2;
    const b = a + 1;
    const c = a + 2;
    const d = a + 3;
    if (inward) {
      indices[ii++] = a;
      indices[ii++] = c;
      indices[ii++] = b;
      indices[ii++] = b;
      indices[ii++] = c;
      indices[ii++] = d;
    } else {
      indices[ii++] = a;
      indices[ii++] = b;
      indices[ii++] = c;
      indices[ii++] = b;
      indices[ii++] = d;
      indices[ii++] = c;
    }
  }
  return { verts, indices };
}

function buildAnnulusMesh(rIn: number, rOut: number, y: number, segs: number, faceUp: boolean): {
  verts: Float32Array;
  indices: Uint16Array;
} {
  const verts = new Float32Array((segs + 1) * 2 * 5);
  const indices = new Uint16Array(segs * 6);
  let vi = 0;
  for (let i = 0; i <= segs; i++) {
    const a = (i / segs) * Math.PI * 2;
    const ca = Math.cos(a);
    const sa = Math.sin(a);
    const ix = ca * rIn;
    const iz = sa * rIn;
    verts[vi++] = ix;
    verts[vi++] = y;
    verts[vi++] = iz;
    verts[vi++] = (ix / rOut) * 0.5 + 0.5;
    verts[vi++] = (iz / rOut) * 0.5 + 0.5;
    const ox = ca * rOut;
    const oz = sa * rOut;
    verts[vi++] = ox;
    verts[vi++] = y;
    verts[vi++] = oz;
    verts[vi++] = (ox / rOut) * 0.5 + 0.5;
    verts[vi++] = (oz / rOut) * 0.5 + 0.5;
  }
  let ii = 0;
  for (let i = 0; i < segs; i++) {
    const a = i * 2;
    const b = a + 1;
    const c = a + 2;
    const d = a + 3;
    if (faceUp) {
      indices[ii++] = a;
      indices[ii++] = c;
      indices[ii++] = b;
      indices[ii++] = b;
      indices[ii++] = c;
      indices[ii++] = d;
    } else {
      indices[ii++] = a;
      indices[ii++] = b;
      indices[ii++] = c;
      indices[ii++] = b;
      indices[ii++] = d;
      indices[ii++] = c;
    }
  }
  return { verts, indices };
}

const HALO_SEGS = 6;
const HALO_VERTS_PER_SLOT = (HALO_SEGS + 1) * 2;
const HALO_FLOATS_PER_SLOT = HALO_VERTS_PER_SLOT * 5;

function writeCurvedHaloSlotVerts(s: CorridorSlot, out: Float32Array, offset: number): void {
  const rad = s.wall === "out" ? R_OUT - 0.015 : R_IN + 0.015;
  const arcW = Math.min(s.frameW * 2.15, s.wall === "in" ? 3.9 : 5.4);
  const halfAng = (arcW * 0.5) / rad;
  const halfH = s.frameH * 0.92;
  const yTop = PY + 0.06 + halfH;
  const yBot = PY + 0.06 - halfH;

  let vi = offset;
  for (let i = 0; i <= HALO_SEGS; i++) {
    const u = i / HALO_SEGS;
    const a = s.angle + (u - 0.5) * 2 * halfAng;
    const x = Math.cos(a) * rad;
    const z = Math.sin(a) * rad;
    out[vi++] = x;
    out[vi++] = yTop;
    out[vi++] = z;
    out[vi++] = u;
    out[vi++] = 0;

    out[vi++] = x;
    out[vi++] = yBot;
    out[vi++] = z;
    out[vi++] = u;
    out[vi++] = 1;
  }
}

function buildCurvedHalosMesh(slots: CorridorSlot[]): { verts: Float32Array; indices: Uint16Array } {
  const idxPerSlot = HALO_SEGS * 6;
  const verts = new Float32Array(slots.length * HALO_FLOATS_PER_SLOT);
  const indices = new Uint16Array(slots.length * idxPerSlot);
  let ii = 0;

  for (let sIdx = 0; sIdx < slots.length; sIdx++) {
    writeCurvedHaloSlotVerts(slots[sIdx], verts, sIdx * HALO_FLOATS_PER_SLOT);
    const baseVertex = sIdx * HALO_VERTS_PER_SLOT;
    for (let i = 0; i < HALO_SEGS; i++) {
      const a = baseVertex + i * 2;
      const b = a + 1;
      const c = a + 2;
      const d = a + 3;
      indices[ii++] = a;
      indices[ii++] = c;
      indices[ii++] = b;
      indices[ii++] = b;
      indices[ii++] = c;
      indices[ii++] = d;
    }
  }
  return { verts, indices };
}

function buildUnitQuadMesh(): { verts: Float32Array; indices: Uint16Array } {
  const verts = new Float32Array([
    -0.5, 0.5, 0, 0, 0,
    0.5, 0.5, 0, 1, 0,
    0.5, -0.5, 0, 1, 1,
    -0.5, -0.5, 0, 0, 1,
  ]);
  const indices = new Uint16Array([0, 3, 1, 1, 3, 2]);
  return { verts, indices };
}

function buildFrameSidesMesh(): { verts: Float32Array; indices: Uint16Array } {
  const verts = new Float32Array([
    // Right (+X)
    0.5, 0.5, 1, 0, 0, 0.5, 0.5, 0, 1, 0, 0.5, -0.5, 0, 1, 1, 0.5, -0.5, 1, 0, 1,
    // Left (-X)
    -0.5, 0.5, 0, 0, 0, -0.5, 0.5, 1, 1, 0, -0.5, -0.5, 1, 1, 1, -0.5, -0.5, 0, 0, 1,
    // Top (+Y)
    -0.5, 0.5, 0, 0, 0, 0.5, 0.5, 0, 1, 0, 0.5, 0.5, 1, 1, 1, -0.5, 0.5, 1, 0, 1,
    // Bottom (-Y)
    -0.5, -0.5, 1, 0, 0, 0.5, -0.5, 1, 1, 0, 0.5, -0.5, 0, 1, 1, -0.5, -0.5, 0, 0, 1,
  ]);
  const indices = new Uint16Array([
    0, 3, 1, 1, 3, 2,
    4, 7, 5, 5, 7, 6,
    8, 11, 9, 9, 11, 10,
    12, 15, 13, 13, 15, 14,
  ]);
  return { verts, indices };
}

// ---- WebGL1 Shader Source ----

const VERT_SRC = `
attribute vec3 aPos;
attribute vec2 aUv;
uniform mat4 uMvp;
uniform mat4 uModel;
uniform vec3 uCamPos;
varying vec2 vUv;
varying float vDist;
void main() {
  vec4 wp = uModel * vec4(aPos, 1.0);
  vUv = aUv;
  vDist = distance(wp.xyz, uCamPos);
  gl_Position = uMvp * vec4(aPos, 1.0);
}
`;

const FRAG_SRC = `
precision mediump float;
uniform sampler2D uTex;
uniform float uUseTex;
uniform vec4 uColor;
uniform vec3 uPlaceholder;
uniform float uFade;
uniform vec3 uFogColor;
uniform float uFogNear;
uniform float uFogFar;
varying vec2 vUv;
varying float vDist;
void main() {
  vec4 base;
  if (uUseTex > 0.5) {
    vec4 tex = texture2D(uTex, vUv);
    if (uFade < 0.999) {
      base = vec4(mix(uPlaceholder, tex.rgb, uFade) * uColor.rgb, uColor.a);
    } else {
      base = tex * uColor;
    }
  } else {
    base = uColor;
  }
  if (base.a < 0.004) discard;
  float fog = clamp((vDist - uFogNear) / max(0.001, uFogFar - uFogNear), 0.0, 1.0);
  vec3 rgb = mix(base.rgb, uFogColor, fog);
  float alpha = base.a * (1.0 - fog * (1.0 - step(0.99, base.a)));
  gl_FragColor = vec4(rgb, alpha);
}
`;

function compileShader(gl: WebGLRenderingContext, type: number, src: string): WebGLShader {
  const s = gl.createShader(type);
  if (!s) throw new Error("Failed to create WebGL shader");
  gl.shaderSource(s, src);
  gl.compileShader(s);
  if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) {
    const info = gl.getShaderInfoLog(s) || "shader compile error";
    gl.deleteShader(s);
    throw new Error(info);
  }
  return s;
}

// ---- Ray vs Inner Cylinder Occlusion Check ----

function rayHitsInnerCylinderCloserThan(
  ro: [number, number, number],
  rd: [number, number, number],
  maxT: number,
): boolean {
  const a = rd[0] * rd[0] + rd[2] * rd[2];
  if (a < 1e-8) return false;
  const b = 2 * (ro[0] * rd[0] + ro[2] * rd[2]);
  const c = ro[0] * ro[0] + ro[2] * ro[2] - (R_IN - 0.02) * (R_IN - 0.02);
  const disc = b * b - 4 * a * c;
  if (disc < 0) return false;
  const sq = Math.sqrt(disc);
  const t1 = (-b - sq) / (2 * a);
  const t2 = (-b + sq) / (2 * a);
  const hitT = t1 > 0.05 ? t1 : t2 > 0.05 ? t2 : -1;
  if (hitT < 0 || hitT >= maxT - 0.08) return false;
  const hy = ro[1] + rd[1] * hitT;
  return hy >= -0.05 && hy <= H_WALL + 0.05;
}

// ---- Slot Transform Matrix Computation ----

interface SlotMatrices {
  shadow: Float32Array;
  frameSides: Float32Array;
  frameFront: Float32Array;
  mat: Float32Array;
  photo: Float32Array;
  plaque: Float32Array;
}

function buildSlotMatrices(s: CorridorSlot): SlotMatrices {
  const offset = (dr: number, du: number, df: number): [number, number, number] => [
    s.center[0] + s.right[0] * dr + s.up[0] * du + s.fwd[0] * df,
    s.center[1] + s.right[1] * dr + s.up[1] * du + s.fwd[1] * df,
    s.center[2] + s.right[2] * dr + s.up[2] * du + s.fwd[2] * df,
  ];
  const plaqueW = 0.98;
  const plaqueH = plaqueW * (256 / 512);
  return {
    shadow: makeBasisMatrix(offset(0.055, -0.065, 0.014), s.right, s.up, s.fwd, s.frameW * 1.18, s.frameH * 1.14, 1),
    frameSides: makeBasisMatrix(offset(0, 0, 0.02), s.right, s.up, s.fwd, s.frameW, s.frameH, 0.058),
    frameFront: makeBasisMatrix(offset(0, 0, 0.078), s.right, s.up, s.fwd, s.frameW, s.frameH, 1),
    mat: makeBasisMatrix(offset(0, 0, 0.081), s.right, s.up, s.fwd, s.frameW - 0.09, s.frameH - 0.09, 1),
    photo: makeBasisMatrix(offset(0, 0, 0.084), s.right, s.up, s.fwd, s.photoW, s.photoH, 1),
    plaque: makeBasisMatrix(
      offset(-s.frameW * 0.5 + plaqueW * 0.48, -s.frameH * 0.5 - 0.3, 0.022),
      s.right,
      s.up,
      s.fwd,
      plaqueW,
      plaqueH,
      1,
    ),
  };
}

// ---- Native WebGL1 Engine Implementation ----

export interface CorridorEngineOptions {
  container: HTMLElement;
  photos: PublicPhotoItem[];
  theme: GalleryThemeMode;
  resolveUrl: (raw: string | null | undefined) => string;
  onContextLost?: () => void;
  forceFallback2D?: boolean;
}

interface GPUMesh {
  vbo: WebGLBuffer;
  ibo: WebGLBuffer;
  count: number;
}

interface PhotoTexLruEntry {
  tex: WebGLTexture;
  loadedAt: number;
  tier: "sm" | "lg";
  placeholder: [number, number, number];
}

export function createCorridorEngine(opts: CorridorEngineOptions): CorridorEngine {
  if (!opts.forceFallback2D) {
    try {
      return createWebGLEngine(opts);
    } catch {
      // Gracefully fall back to 2D Canvas curved corridor
    }
  }
  return createFallback2DEngine(opts);
}

function createWebGLEngine(opts: CorridorEngineOptions): CorridorEngine {
  const { container, photos, resolveUrl } = opts;
  const canvas = document.createElement("canvas");
  canvas.className = "dh-cor-canvas";
  canvas.setAttribute("data-corridor-canvas", "webgl");

  const gl =
    (canvas.getContext("webgl", {
      antialias: true,
      alpha: false,
      powerPreference: "high-performance",
      preserveDrawingBuffer: false,
    }) as WebGLRenderingContext | null) ||
    (canvas.getContext("experimental-webgl", {
      antialias: true,
      alpha: false,
    }) as WebGLRenderingContext | null);

  if (!gl) {
    throw new Error("WebGL unavailable");
  }

  _activeWebGLContexts += 1;
  _totalWebGLCreated += 1;
  container.prepend(canvas);

  let disposed = false;
  let theme: GalleryThemeMode = opts.theme;
  let palette = getPalette(theme);
  const photoList = photos.slice();
  const win = createWindowSyncController(photoList);
  const { slots, stepAngle, photoStepAngle, virtualMode } = win;

  const trackedTextures = new Set<WebGLTexture>();
  const trackedBuffers = new Set<WebGLBuffer>();
  let texturesCreated = 0;
  let texturesEvicted = 0;

  const anisoExt =
    gl.getExtension("EXT_texture_filter_anisotropic") ||
    gl.getExtension("MOZ_EXT_texture_filter_anisotropic") ||
    gl.getExtension("WEBKIT_EXT_texture_filter_anisotropic");
  const maxAniso = anisoExt ? Math.min(8, gl.getParameter(anisoExt.MAX_TEXTURE_MAX_ANISOTROPY_EXT) || 4) : 1;

  // Compile unified program
  const vs = compileShader(gl, gl.VERTEX_SHADER, VERT_SRC);
  const fs = compileShader(gl, gl.FRAGMENT_SHADER, FRAG_SRC);
  const prog = gl.createProgram();
  if (!prog) {
    gl.deleteShader(vs);
    gl.deleteShader(fs);
    throw new Error("Failed to create WebGL program");
  }
  gl.attachShader(prog, vs);
  gl.attachShader(prog, fs);
  gl.linkProgram(prog);
  gl.deleteShader(vs);
  gl.deleteShader(fs);
  if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) {
    const info = gl.getProgramInfoLog(prog) || "program link error";
    gl.deleteProgram(prog);
    throw new Error(info);
  }

  const aPos = gl.getAttribLocation(prog, "aPos");
  const aUv = gl.getAttribLocation(prog, "aUv");
  const uMvp = gl.getUniformLocation(prog, "uMvp");
  const uModel = gl.getUniformLocation(prog, "uModel");
  const uCamPos = gl.getUniformLocation(prog, "uCamPos");
  const uTex = gl.getUniformLocation(prog, "uTex");
  const uUseTex = gl.getUniformLocation(prog, "uUseTex");
  const uColor = gl.getUniformLocation(prog, "uColor");
  const uPlaceholder = gl.getUniformLocation(prog, "uPlaceholder");
  const uFade = gl.getUniformLocation(prog, "uFade");
  const uFogColor = gl.getUniformLocation(prog, "uFogColor");
  const uFogNear = gl.getUniformLocation(prog, "uFogNear");
  const uFogFar = gl.getUniformLocation(prog, "uFogFar");

  function uploadMesh(data: { verts: Float32Array; indices: Uint16Array }, dynamic = false): GPUMesh {
    const vbo = gl!.createBuffer()!;
    const ibo = gl!.createBuffer()!;
    trackedBuffers.add(vbo);
    trackedBuffers.add(ibo);
    gl!.bindBuffer(gl!.ARRAY_BUFFER, vbo);
    gl!.bufferData(gl!.ARRAY_BUFFER, data.verts, dynamic ? gl!.DYNAMIC_DRAW : gl!.STATIC_DRAW);
    gl!.bindBuffer(gl!.ELEMENT_ARRAY_BUFFER, ibo);
    gl!.bufferData(gl!.ELEMENT_ARRAY_BUFFER, data.indices, gl!.STATIC_DRAW);
    return { vbo, ibo, count: data.indices.length };
  }

  function createTexFromSource(
    source: HTMLCanvasElement | Uint8Array,
    optsTex: { mipmap?: boolean; clamp?: boolean; width?: number; height?: number } = {},
  ): WebGLTexture {
    const tex = gl!.createTexture()!;
    trackedTextures.add(tex);
    texturesCreated += 1;
    gl!.bindTexture(gl!.TEXTURE_2D, tex);
    gl!.pixelStorei(gl!.UNPACK_FLIP_Y_WEBGL, 0);
    if (source instanceof Uint8Array) {
      gl!.texImage2D(
        gl!.TEXTURE_2D,
        0,
        gl!.RGBA,
        optsTex.width ?? 1,
        optsTex.height ?? 1,
        0,
        gl!.RGBA,
        gl!.UNSIGNED_BYTE,
        source,
      );
    } else {
      gl!.texImage2D(gl!.TEXTURE_2D, 0, gl!.RGBA, gl!.RGBA, gl!.UNSIGNED_BYTE, source);
    }
    const wrap = optsTex.clamp === false ? gl!.REPEAT : gl!.CLAMP_TO_EDGE;
    gl!.texParameteri(gl!.TEXTURE_2D, gl!.TEXTURE_WRAP_S, wrap);
    gl!.texParameteri(gl!.TEXTURE_2D, gl!.TEXTURE_WRAP_T, wrap);
    if (optsTex.mipmap) {
      gl!.generateMipmap(gl!.TEXTURE_2D);
      gl!.texParameteri(gl!.TEXTURE_2D, gl!.TEXTURE_MIN_FILTER, gl!.LINEAR_MIPMAP_LINEAR);
      gl!.texParameteri(gl!.TEXTURE_2D, gl!.TEXTURE_MAG_FILTER, gl!.LINEAR);
      if (anisoExt) {
        gl!.texParameterf(gl!.TEXTURE_2D, anisoExt.TEXTURE_MAX_ANISOTROPY_EXT, maxAniso);
      }
    } else {
      gl!.texParameteri(gl!.TEXTURE_2D, gl!.TEXTURE_MIN_FILTER, gl!.LINEAR);
      gl!.texParameteri(gl!.TEXTURE_2D, gl!.TEXTURE_MAG_FILTER, gl!.LINEAR);
    }
    return tex;
  }

  function deleteTrackedTexture(tex: WebGLTexture) {
    if (!disposed && !gl!.isContextLost()) {
      gl!.deleteTexture(tex);
    }
    trackedTextures.delete(tex);
  }

  function replaceTexCanvas(tex: WebGLTexture, source: HTMLCanvasElement, mipmap = false) {
    if (disposed || gl!.isContextLost()) return;
    gl!.bindTexture(gl!.TEXTURE_2D, tex);
    gl!.texImage2D(gl!.TEXTURE_2D, 0, gl!.RGBA, gl!.RGBA, gl!.UNSIGNED_BYTE, source);
    if (mipmap) {
      gl!.generateMipmap(gl!.TEXTURE_2D);
      gl!.texParameteri(gl!.TEXTURE_2D, gl!.TEXTURE_MIN_FILTER, gl!.LINEAR_MIPMAP_LINEAR);
      if (anisoExt) {
        gl!.texParameterf(gl!.TEXTURE_2D, anisoExt.TEXTURE_MAX_ANISOTROPY_EXT, maxAniso);
      }
    }
  }

  // Static architectural geometry (curved halos use DYNAMIC_DRAW so rebound slots update in-place via bufferSubData)
  const outerWallMesh = uploadMesh(buildCylinderMesh(R_OUT, H_WALL, 128, true));
  const innerWallMesh = uploadMesh(buildCylinderMesh(R_IN, H_WALL, 96, false));
  const floorMesh = uploadMesh(buildAnnulusMesh(R_IN - 0.1, R_OUT + 0.1, 0, 128, true));
  const ceilingMesh = uploadMesh(buildAnnulusMesh(R_IN - 0.1, R_OUT + 0.1, H_WALL, 128, false));
  const curvedHalosMesh = uploadMesh(buildCurvedHalosMesh(slots), virtualMode);
  const quadMesh = uploadMesh(buildUnitQuadMesh());
  const frameSidesMesh = uploadMesh(buildFrameSidesMesh());
  const haloSlotScratch = new Float32Array(HALO_FLOATS_PER_SLOT);

  // Theme-reactive architectural & effect textures (5 static textures)
  const outerWallTex = createTexFromSource(makeVerticalGradientCanvas(palette.outerStops));
  const innerWallTex = createTexFromSource(makeVerticalGradientCanvas(palette.innerStops));
  const floorTex = createTexFromSource(makeFloorRadialCanvas(palette.floorStops));
  const haloTex = createTexFromSource(makeRadialSoftCanvas(palette.haloInner, palette.haloOuter, 0.34));
  const shadowTex = createTexFromSource(makeRadialSoftCanvas(palette.shadowInner, palette.shadowOuter, 0.24));

  // Bounded LRU texture caches (max 48 photos + max 48 plaques)
  const photoTexLru = new Map<number, PhotoTexLruEntry>();
  const plaqueTexLru = new Map<number, WebGLTexture>();
  const inFlightLoads = new Map<number, { tier: "sm" | "lg"; img: HTMLImageElement }>();
  const failedSmLoads = new Set<number>();
  let desiredPhotoSet = new Set<number>();

  // Reusable power-of-two offscreen canvas for mipmapped crisp oblique textures
  const uploadCanvas = document.createElement("canvas");
  const uploadCtx = uploadCanvas.getContext("2d")!;

  function touchPhotoLru(idx: number, entry: PhotoTexLruEntry) {
    photoTexLru.delete(idx);
    photoTexLru.set(idx, entry);
  }

  function touchPlaqueLru(idx: number, tex: WebGLTexture) {
    plaqueTexLru.delete(idx);
    plaqueTexLru.set(idx, tex);
  }

  function evictPhotoLruIfNeeded() {
    if (photoTexLru.size <= MAX_PHOTO_TEX_LRU) return;
    const active = win.getActivePhotoSet();
    for (const [k, entry] of photoTexLru) {
      if (photoTexLru.size <= MAX_PHOTO_TEX_LRU) break;
      if (active.has(k)) continue;
      deleteTrackedTexture(entry.tex);
      photoTexLru.delete(k);
      texturesEvicted += 1;
    }
    // Fallback safety if active set ever exceeded cap (impossible with 36 slots < 48 cap, but defensive)
    for (const [k, entry] of photoTexLru) {
      if (photoTexLru.size <= MAX_PHOTO_TEX_LRU) break;
      deleteTrackedTexture(entry.tex);
      photoTexLru.delete(k);
      texturesEvicted += 1;
    }
  }

  function evictPlaqueLruIfNeeded() {
    if (plaqueTexLru.size <= MAX_PLAQUE_TEX_LRU) return;
    const active = win.getActivePhotoSet();
    for (const [k, tex] of plaqueTexLru) {
      if (plaqueTexLru.size <= MAX_PLAQUE_TEX_LRU) break;
      if (active.has(k)) continue;
      deleteTrackedTexture(tex);
      plaqueTexLru.delete(k);
      texturesEvicted += 1;
    }
    for (const [k, tex] of plaqueTexLru) {
      if (plaqueTexLru.size <= MAX_PLAQUE_TEX_LRU) break;
      deleteTrackedTexture(tex);
      plaqueTexLru.delete(k);
      texturesEvicted += 1;
    }
  }

  function getOrCreatePlaqueTex(photoIndex: number): WebGLTexture | null {
    const photo = photoList[photoIndex];
    if (!photo || disposed || gl!.isContextLost()) return null;
    const existing = plaqueTexLru.get(photoIndex);
    if (existing) {
      touchPlaqueLru(photoIndex, existing);
      return existing;
    }
    const tex = createTexFromSource(makePlaqueCanvas(photo, palette), { mipmap: true });
    plaqueTexLru.set(photoIndex, tex);
    evictPlaqueLruIfNeeded();
    return tex;
  }

  function uploadSynthTexture(idx: number, photo: PublicPhotoItem, tier: "sm" | "lg") {
    const dim = tier === "lg" ? 1024 : 512;
    uploadCanvas.width = dim;
    uploadCanvas.height = dim;
    uploadCtx.clearRect(0, 0, dim, dim);
    if (isAudioItem(photo)) {
      drawAudioCardToCanvas(uploadCtx, dim, dim, {
        filename: photo.name,
        title: photoDisplayTitle(photo),
        durationSecs: photo.duration_secs,
      });
    } else {
      drawVideoFallbackToCanvas(uploadCtx, dim, dim, {
        title: photoDisplayTitle(photo),
        durationSecs: photo.duration_secs,
      });
    }
    const existing = photoTexLru.get(idx);
    if (existing) {
      replaceTexCanvas(existing.tex, uploadCanvas, true);
      existing.tier = tier;
      touchPhotoLru(idx, existing);
    } else {
      const tex = createTexFromSource(uploadCanvas, { mipmap: true });
      photoTexLru.set(idx, {
        tex,
        loadedAt: performance.now(),
        tier,
        placeholder: softPlaceholderRgb(photo, theme),
      });
      evictPhotoLruIfNeeded();
    }
  }

  function loadPhotoTexture(idx: number, tier: "sm" | "lg") {
    const photo = photoList[idx];
    if (!photo || disposed || gl!.isContextLost()) return;

    const cached = photoTexLru.get(idx);
    if (tier === "sm") {
      if (cached || failedSmLoads.has(idx)) return;
      if (inFlightLoads.has(idx)) return;
    } else {
      if (cached?.tier === "lg") {
        touchPhotoLru(idx, cached);
        return;
      }
      const existingReq = inFlightLoads.get(idx);
      if (existingReq?.tier === "lg") return;
      if (existingReq) {
        existingReq.img.onload = null;
        existingReq.img.onerror = null;
        existingReq.img.src = "";
        inFlightLoads.delete(idx);
      }
    }

    // Audio without embedded cover: synthesize deterministic high-contrast color card directly (zero 404 fetch).
    if (isAudioItem(photo) && !shouldAttemptAudioCover(photo)) {
      uploadSynthTexture(idx, photo, tier);
      return;
    }

    const rawUrl = tier === "lg" ? photo.thumb_lg_url || photo.thumb_sm_url : photo.thumb_sm_url;
    const url = resolveUrl(rawUrl);
    if (!url) {
      if (isAudioItem(photo) || isVideoItem(photo)) {
        uploadSynthTexture(idx, photo, tier);
      }
      return;
    }

    const img = new Image();
    img.crossOrigin = "anonymous";
    img.decoding = "async";
    inFlightLoads.set(idx, { tier, img });

    img.onload = () => {
      const curReq = inFlightLoads.get(idx);
      if (curReq?.img === img) inFlightLoads.delete(idx);
      if (disposed || gl!.isContextLost()) return;

      // Drop stale `sm` loads if camera moved far away before download completed
      if (tier === "sm" && virtualMode && !desiredPhotoSet.has(idx)) {
        return;
      }

      // Render into POT canvas (512 for sm, 1024 for lg) so WebGL1 mipmaps + anisotropy work cleanly
      const dim = tier === "lg" ? 1024 : 512;
      uploadCanvas.width = dim;
      uploadCanvas.height = dim;
      uploadCtx.clearRect(0, 0, dim, dim);
      uploadCtx.drawImage(img, 0, 0, dim, dim);
      if (isVideoItem(photo)) {
        drawMediaBadgeOnCanvas(uploadCtx, dim, dim, "video", photo.duration_secs);
      } else if (isAudioItem(photo)) {
        drawMediaBadgeOnCanvas(uploadCtx, dim, dim, "audio", photo.duration_secs);
      }

      const existing = photoTexLru.get(idx);
      if (existing) {
        if (tier === "sm" && existing.tier === "lg") {
          touchPhotoLru(idx, existing);
          return;
        }
        replaceTexCanvas(existing.tex, uploadCanvas, true);
        existing.tier = tier;
        touchPhotoLru(idx, existing);
      } else {
        const tex = createTexFromSource(uploadCanvas, { mipmap: true });
        photoTexLru.set(idx, {
          tex,
          loadedAt: performance.now(),
          tier,
          placeholder: softPlaceholderRgb(photo, theme),
        });
        evictPhotoLruIfNeeded();
      }
      failedSmLoads.delete(idx);
    };

    img.onerror = () => {
      const curReq = inFlightLoads.get(idx);
      if (curReq?.img === img) inFlightLoads.delete(idx);
      if (disposed) return;
      if (isAudioItem(photo)) {
        markAudioNoCover(photo.thumb_sm_url);
        uploadSynthTexture(idx, photo, tier);
        return;
      }
      if (isVideoItem(photo)) {
        uploadSynthTexture(idx, photo, tier);
        return;
      }
      if (tier === "sm") failedSmLoads.add(idx);
    };

    img.src = url;
  }

  function scheduleWindowLoads(camTh: number) {
    const order = win.getDesiredPhotoOrder(camTh);
    desiredPhotoSet = new Set(order);
    for (let i = 0; i < order.length; i++) {
      loadPhotoTexture(order[i], "sm");
    }
  }

  // Precompute slot matrices (updated per-slot only on rebind)
  const slotMatrices: SlotMatrices[] = slots.map((s) => buildSlotMatrices(s));

  function handleSlotRebound(slotIdx: number, slot: CorridorSlot) {
    slotMatrices[slotIdx] = buildSlotMatrices(slot);
    if (!disposed && !gl!.isContextLost() && curvedHalosMesh.count > 0) {
      writeCurvedHaloSlotVerts(slot, haloSlotScratch, 0);
      gl!.bindBuffer(gl!.ARRAY_BUFFER, curvedHalosMesh.vbo);
      gl!.bufferSubData(gl!.ARRAY_BUFFER, slotIdx * HALO_FLOATS_PER_SLOT * 4, haloSlotScratch);
    }
  }

  // Initial sync & prioritized `sm` loads around initial WALK_D pose
  win.sync(WALK_D, handleSlotRebound);
  scheduleWindowLoads(WALK_D);

  const identity = mat4Identity();
  let viewProj = mat4Identity();
  let invViewProj: Float32Array | null = mat4Identity();
  let proj = mat4Identity();
  let lastCamPos: [number, number, number] = [0, WALK_POSE.y, 0];

  function resize() {
    if (disposed) return;
    const w = Math.max(1, container.clientWidth || 640);
    const h = Math.max(1, container.clientHeight || 400);
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    canvas.width = Math.round(w * dpr);
    canvas.height = Math.round(h * dpr);
    gl!.viewport(0, 0, canvas.width, canvas.height);
    const fovDeg = w >= h ? 56 : 70;
    proj = mat4Perspective((fovDeg * Math.PI) / 180, w / h, 0.05, 100);
  }
  resize();

  function setTheme(next: GalleryThemeMode) {
    if (disposed || next === theme) return;
    theme = next;
    palette = getPalette(theme);
    replaceTexCanvas(outerWallTex, makeVerticalGradientCanvas(palette.outerStops));
    replaceTexCanvas(innerWallTex, makeVerticalGradientCanvas(palette.innerStops));
    replaceTexCanvas(floorTex, makeFloorRadialCanvas(palette.floorStops));
    replaceTexCanvas(haloTex, makeRadialSoftCanvas(palette.haloInner, palette.haloOuter, 0.34));
    replaceTexCanvas(shadowTex, makeRadialSoftCanvas(palette.shadowInner, palette.shadowOuter, 0.24));
    for (const [idx, entry] of photoTexLru) {
      if (photoList[idx]) entry.placeholder = softPlaceholderRgb(photoList[idx], theme);
    }
    for (const [idx, tex] of plaqueTexLru) {
      if (photoList[idx]) replaceTexCanvas(tex, makePlaqueCanvas(photoList[idx], palette), true);
    }
  }

  function updatePhotoMeta(photoIndex: number, photo: PublicPhotoItem) {
    if (disposed || photoIndex < 0 || photoIndex >= photoList.length) return;
    photoList[photoIndex] = photo;
    for (const s of slots) {
      if (s.photoIndex === photoIndex) s.photo = photo;
    }
    const existingPlaque = plaqueTexLru.get(photoIndex);
    if (existingPlaque) {
      replaceTexCanvas(existingPlaque, makePlaqueCanvas(photo, palette), true);
    }
  }

  function syncToCamera(camTh: number): number {
    let anyRebound = false;
    const cursor = win.sync(camTh, (slotIdx, slot) => {
      anyRebound = true;
      handleSlotRebound(slotIdx, slot);
    });
    if (anyRebound) {
      scheduleWindowLoads(camTh);
      evictPhotoLruIfNeeded();
      evictPlaqueLruIfNeeded();
    }
    return cursor;
  }

  function findOrPrepareSlotForPhoto(photoIndex: number, currentCamTh: number): SlotTargetResult | null {
    let anyRebound = false;
    const res = win.findOrPrepareSlotForPhoto(photoIndex, currentCamTh, (slotIdx, slot) => {
      anyRebound = true;
      handleSlotRebound(slotIdx, slot);
    });
    if (res && anyRebound) {
      scheduleWindowLoads(res.targetTh);
      evictPhotoLruIfNeeded();
      evictPlaqueLruIfNeeded();
    }
    return res;
  }

  function bindMesh(m: GPUMesh) {
    gl!.bindBuffer(gl!.ARRAY_BUFFER, m.vbo);
    gl!.enableVertexAttribArray(aPos);
    gl!.vertexAttribPointer(aPos, 3, gl!.FLOAT, false, 20, 0);
    gl!.enableVertexAttribArray(aUv);
    gl!.vertexAttribPointer(aUv, 2, gl!.FLOAT, false, 20, 12);
    gl!.bindBuffer(gl!.ELEMENT_ARRAY_BUFFER, m.ibo);
  }

  function drawMesh(
    mesh: GPUMesh,
    model: Float32Array,
    tex: WebGLTexture | null,
    color: [number, number, number, number],
    placeholder: [number, number, number] = [0.9, 0.86, 0.8],
    fade = 1,
  ) {
    const mvp = model === identity ? viewProj : mat4Multiply(viewProj, model);
    gl!.uniformMatrix4fv(uMvp, false, mvp);
    gl!.uniformMatrix4fv(uModel, false, model);
    gl!.uniform4f(uColor, color[0], color[1], color[2], color[3]);
    gl!.uniform3f(uPlaceholder, placeholder[0], placeholder[1], placeholder[2]);
    gl!.uniform1f(uFade, fade);
    if (tex) {
      gl!.uniform1f(uUseTex, 1.0);
      gl!.activeTexture(gl!.TEXTURE0);
      gl!.bindTexture(gl!.TEXTURE_2D, tex);
      gl!.uniform1i(uTex, 0);
    } else {
      gl!.uniform1f(uUseTex, 0.0);
    }
    gl!.drawElements(gl!.TRIANGLES, mesh.count, gl!.UNSIGNED_SHORT, 0);
  }

  const handleContextLost = (e: Event) => {
    e.preventDefault();
    if (disposed) return;
    opts.onContextLost?.();
  };
  canvas.addEventListener("webglcontextlost", handleContextLost, false);

  function render(cam: CorridorCamera, _tSec: number, floatY: number) {
    if (disposed || gl!.isContextLost()) return;
    syncToCamera(cam.th);
    const now = performance.now();

    const cx = cam.r * Math.cos(cam.th);
    const cy = cam.y + floatY;
    const cz = cam.r * Math.sin(cam.th);
    const tx = Math.sin(cam.th);
    const tz = -Math.cos(cam.th);
    const nx = Math.cos(cam.th);
    const nz = Math.sin(cam.th);
    const dx = Math.cos(cam.yaw) * tx + Math.sin(cam.yaw) * nx;
    const dz = Math.cos(cam.yaw) * tz + Math.sin(cam.yaw) * nz;

    lastCamPos = [cx, cy, cz];
    const view = mat4LookAt(lastCamPos, [cx + dx, cy + cam.pitch, cz + dz], [0, 1, 0]);
    viewProj = mat4Multiply(proj, view);
    invViewProj = mat4Invert(viewProj);

    const bg = palette.bgRgb;
    gl!.clearColor(bg[0], bg[1], bg[2], 1);
    gl!.clear(gl!.COLOR_BUFFER_BIT | gl!.DEPTH_BUFFER_BIT);
    gl!.enable(gl!.DEPTH_TEST);
    gl!.depthFunc(gl!.LEQUAL);
    gl!.depthMask(true);
    gl!.disable(gl!.BLEND);
    gl!.disable(gl!.CULL_FACE);

    gl!.useProgram(prog);
    gl!.uniform3f(uCamPos, cx, cy, cz);
    gl!.uniform3f(uFogColor, bg[0], bg[1], bg[2]);
    gl!.uniform1f(uFogNear, palette.fogNear);
    gl!.uniform1f(uFogFar, palette.fogFar);

    const white: [number, number, number, number] = [1, 1, 1, 1];

    // 1. Opaque architectural shell
    bindMesh(outerWallMesh);
    drawMesh(outerWallMesh, identity, outerWallTex, white);

    bindMesh(innerWallMesh);
    drawMesh(innerWallMesh, identity, innerWallTex, white);

    bindMesh(floorMesh);
    drawMesh(floorMesh, identity, floorTex, white);

    bindMesh(ceilingMesh);
    drawMesh(ceilingMesh, identity, null, [palette.ceilingHex[0], palette.ceilingHex[1], palette.ceilingHex[2], 1]);

    // 2. Opaque artwork frames, mats, and photographs
    const ff = palette.frameFront;
    const fsCol = palette.frameSide;
    const mc = palette.matColor;

    bindMesh(frameSidesMesh);
    for (let i = 0; i < slots.length; i++) {
      drawMesh(frameSidesMesh, slotMatrices[i].frameSides, null, [fsCol[0], fsCol[1], fsCol[2], 1]);
    }

    bindMesh(quadMesh);
    for (let i = 0; i < slots.length; i++) {
      const sl = slots[i];
      const m = slotMatrices[i];
      drawMesh(quadMesh, m.frameFront, null, [ff[0], ff[1], ff[2], 1]);
      drawMesh(quadMesh, m.mat, null, [mc[0], mc[1], mc[2], 1]);
      const entry = photoTexLru.get(sl.photoIndex);
      if (entry) {
        touchPhotoLru(sl.photoIndex, entry);
        const fade = Math.min(1, (now - entry.loadedAt) / 280);
        drawMesh(quadMesh, m.photo, entry.tex, white, entry.placeholder, fade);
      } else {
        const ph = softPlaceholderRgb(sl.photo, theme);
        drawMesh(quadMesh, m.photo, null, [ph[0], ph[1], ph[2], 1]);
      }
    }

    // 3. Transparent wall halos (curved flush against cylinder), contact shadows, and wall plaques
    gl!.enable(gl!.BLEND);
    gl!.blendFunc(gl!.SRC_ALPHA, gl!.ONE_MINUS_SRC_ALPHA);
    gl!.depthMask(false);

    if (curvedHalosMesh.count > 0) {
      bindMesh(curvedHalosMesh);
      drawMesh(curvedHalosMesh, identity, haloTex, white);
    }

    bindMesh(quadMesh);
    for (let i = 0; i < slots.length; i++) {
      const sl = slots[i];
      const m = slotMatrices[i];
      drawMesh(quadMesh, m.shadow, shadowTex, white);
      const pTex = getOrCreatePlaqueTex(sl.photoIndex);
      if (pTex) {
        drawMesh(quadMesh, m.plaque, pTex, white);
      }
    }

    gl!.depthMask(true);
    gl!.disable(gl!.BLEND);
  }

  function pick(clientX: number, clientY: number): CorridorSlot | null {
    if (disposed || !invViewProj) return null;
    const rect = container.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return null;
    const nx = ((clientX - rect.left) / rect.width) * 2 - 1;
    const ny = -((clientY - rect.top) / rect.height) * 2 + 1;

    const pNear = transformPoint4(invViewProj, nx, ny, -1);
    const pFar = transformPoint4(invViewProj, nx, ny, 1);
    if (Math.abs(pNear[3]) < 1e-6 || Math.abs(pFar[3]) < 1e-6) return null;

    const ro: [number, number, number] = [pNear[0] / pNear[3], pNear[1] / pNear[3], pNear[2] / pNear[3]];
    const farPt: [number, number, number] = [pFar[0] / pFar[3], pFar[1] / pFar[3], pFar[2] / pFar[3]];
    let rdx = farPt[0] - ro[0];
    let rdy = farPt[1] - ro[1];
    let rdz = farPt[2] - ro[2];
    const rlen = Math.hypot(rdx, rdy, rdz) || 1;
    rdx /= rlen;
    rdy /= rlen;
    rdz /= rlen;
    const rd: [number, number, number] = [rdx, rdy, rdz];

    let bestSlot: CorridorSlot | null = null;
    let bestT = 38;

    for (const s of slots) {
      const denom = rd[0] * s.fwd[0] + rd[1] * s.fwd[1] + rd[2] * s.fwd[2];
      if (denom >= -0.06) continue;
      const ox = s.center[0] + s.fwd[0] * 0.084 - ro[0];
      const oy = s.center[1] + s.fwd[1] * 0.084 - ro[1];
      const oz = s.center[2] + s.fwd[2] * 0.084 - ro[2];
      const t = (ox * s.fwd[0] + oy * s.fwd[1] + oz * s.fwd[2]) / denom;
      if (t <= 0.25 || t >= bestT) continue;

      const hx = ro[0] + rd[0] * t - (s.center[0] + s.fwd[0] * 0.084);
      const hy = ro[1] + rd[1] * t - (s.center[1] + s.fwd[1] * 0.084);
      const hz = ro[2] + rd[2] * t - (s.center[2] + s.fwd[2] * 0.084);

      const u = hx * s.right[0] + hy * s.right[1] + hz * s.right[2];
      const v = hx * s.up[0] + hy * s.up[1] + hz * s.up[2];
      if (Math.abs(u) <= s.frameW * 0.56 && Math.abs(v) <= s.frameH * 0.56) {
        if (s.wall === "out" && rayHitsInnerCylinderCloserThan(ro, rd, t)) {
          continue;
        }
        bestT = t;
        bestSlot = s;
      }
    }

    return bestSlot;
  }

  function projectRect(slot: CorridorSlot): ProjectedRect {
    const rect = container.getBoundingClientRect();
    const hw = slot.photoW * 0.5;
    const hh = slot.photoH * 0.5;
    const cx = slot.center[0] + slot.fwd[0] * 0.084;
    const cy = slot.center[1] + slot.fwd[1] * 0.084;
    const cz = slot.center[2] + slot.fwd[2] * 0.084;

    const corners: Array<[number, number]> = [
      [-hw, -hh],
      [hw, -hh],
      [-hw, hh],
      [hw, hh],
    ];
    let minX = 1e9;
    let maxX = -1e9;
    let minY = 1e9;
    let maxY = -1e9;

    for (const [du, dv] of corners) {
      const wx = cx + slot.right[0] * du + slot.up[0] * dv;
      const wy = cy + slot.right[1] * du + slot.up[1] * dv;
      const wz = cz + slot.right[2] * du + slot.up[2] * dv;
      const clip = transformPoint4(viewProj, wx, wy, wz);
      const w = Math.max(0.001, clip[3]);
      const sx = ((clip[0] / w) * 0.5 + 0.5) * rect.width;
      const sy = (-(clip[1] / w) * 0.5 + 0.5) * rect.height;
      minX = Math.min(minX, sx);
      maxX = Math.max(maxX, sx);
      minY = Math.min(minY, sy);
      maxY = Math.max(maxY, sy);
    }

    return {
      left: minX,
      top: minY,
      width: Math.max(48, maxX - minX),
      height: Math.max(48, maxY - minY),
    };
  }

  function dispose() {
    if (disposed) return;
    disposed = true;
    canvas.removeEventListener("webglcontextlost", handleContextLost);

    for (const { img } of inFlightLoads.values()) {
      img.onload = null;
      img.onerror = null;
      img.src = "";
    }
    inFlightLoads.clear();
    photoTexLru.clear();
    plaqueTexLru.clear();

    if (!gl!.isContextLost()) {
      for (const tex of trackedTextures) gl!.deleteTexture(tex);
      for (const buf of trackedBuffers) gl!.deleteBuffer(buf);
      gl!.deleteProgram(prog);
      gl!.getExtension("WEBGL_lose_context")?.loseContext();
    }
    trackedTextures.clear();
    trackedBuffers.clear();
    canvas.remove();
    _activeWebGLContexts = Math.max(0, _activeWebGLContexts - 1);
    _totalWebGLDisposed += 1;
  }

  return {
    kind: "webgl",
    virtualMode,
    slots,
    stepAngle,
    photoStepAngle,
    resize,
    setTheme,
    updatePhotoMeta,
    upgradePhotoToLarge(photoIndex: number) {
      loadPhotoTexture(photoIndex, "lg");
    },
    syncToCamera,
    findOrPrepareSlotForPhoto,
    computeWalkTargetForPhoto: win.computeWalkTargetForPhoto,
    render,
    pick,
    projectRect,
    getStats(): CorridorEngineStats {
      return {
        kind: "webgl",
        virtualMode,
        totalPhotos: photoList.length,
        cursorIndex: win.getCursorIndex(),
        texturesCreated,
        texturesActive: trackedTextures.size,
        photoTexturesActive: photoTexLru.size,
        plaqueTexturesActive: plaqueTexLru.size,
        texturesEvicted,
        buffersActive: trackedBuffers.size,
        disposed,
      };
    },
    dispose,
  };
}

// ---- 2D Canvas Curved Corridor Graceful Fallback Engine (supports full virtual sliding ring) ----

function createFallback2DEngine(opts: CorridorEngineOptions): CorridorEngine {
  const { container, photos, resolveUrl } = opts;
  const canvas = document.createElement("canvas");
  canvas.className = "dh-cor-canvas";
  canvas.setAttribute("data-corridor-canvas", "fallback2d");
  container.prepend(canvas);
  const g = canvas.getContext("2d")!;

  let disposed = false;
  let theme: GalleryThemeMode = opts.theme;
  let palette = getPalette(theme);
  const photoList = photos.slice();
  const win = createWindowSyncController(photoList);
  const { slots, stepAngle, photoStepAngle, virtualMode } = win;

  const imgLru = new Map<number, { img: HTMLImageElement; tier: "sm" | "lg" }>();
  const inFlight = new Map<number, { tier: "sm" | "lg"; img: HTMLImageElement }>();
  let desiredSet = new Set<number>();

  function evictImgLruIfNeeded() {
    if (imgLru.size <= MAX_PHOTO_TEX_LRU) return;
    const active = win.getActivePhotoSet();
    for (const [k] of imgLru) {
      if (imgLru.size <= MAX_PHOTO_TEX_LRU) break;
      if (active.has(k)) continue;
      imgLru.delete(k);
    }
  }

  function loadImg(idx: number, tier: "sm" | "lg") {
    const p = photoList[idx];
    if (!p || disposed) return;
    if (isAudioItem(p) && !shouldAttemptAudioCover(p)) return;
    const cached = imgLru.get(idx);
    if (tier === "sm" && (cached || inFlight.has(idx))) return;
    if (tier === "lg" && (cached?.tier === "lg" || inFlight.get(idx)?.tier === "lg")) return;

    const url = resolveUrl(tier === "lg" ? p.thumb_lg_url || p.thumb_sm_url : p.thumb_sm_url);
    if (!url) return;
    const img = new Image();
    img.crossOrigin = "anonymous";
    inFlight.set(idx, { tier, img });
    img.onload = () => {
      if (inFlight.get(idx)?.img === img) inFlight.delete(idx);
      if (disposed) return;
      if (tier === "sm" && virtualMode && !desiredSet.has(idx)) return;
      imgLru.delete(idx);
      imgLru.set(idx, { img, tier });
      evictImgLruIfNeeded();
    };
    img.onerror = () => {
      if (inFlight.get(idx)?.img === img) inFlight.delete(idx);
      if (isAudioItem(p)) markAudioNoCover(p.thumb_sm_url);
    };
    img.src = url;
  }

  function scheduleLoads(camTh: number) {
    const order = win.getDesiredPhotoOrder(camTh);
    desiredSet = new Set(order);
    for (let i = 0; i < order.length; i++) {
      loadImg(order[i], "sm");
    }
  }

  win.sync(WALK_D);
  scheduleLoads(WALK_D);

  let drawn: Array<{ slot: CorridorSlot; left: number; top: number; width: number; height: number }> = [];

  function resize() {
    if (disposed) return;
    const w = Math.max(1, container.clientWidth || 640);
    const h = Math.max(1, container.clientHeight || 400);
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    canvas.width = Math.round(w * dpr);
    canvas.height = Math.round(h * dpr);
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
  }
  resize();

  function syncToCamera(camTh: number): number {
    let rebound = false;
    const cursor = win.sync(camTh, () => {
      rebound = true;
    });
    if (rebound) {
      scheduleLoads(camTh);
      evictImgLruIfNeeded();
    }
    return cursor;
  }

  function findOrPrepareSlotForPhoto(photoIndex: number, currentCamTh: number): SlotTargetResult | null {
    let rebound = false;
    const res = win.findOrPrepareSlotForPhoto(photoIndex, currentCamTh, () => {
      rebound = true;
    });
    if (res && rebound) {
      scheduleLoads(res.targetTh);
      evictImgLruIfNeeded();
    }
    return res;
  }

  function render(cam: CorridorCamera, _tSec: number, floatY: number) {
    if (disposed) return;
    syncToCamera(cam.th);
    const W = container.clientWidth || 640;
    const H = container.clientHeight || 400;

    const bg = g.createLinearGradient(0, 0, 0, H);
    bg.addColorStop(0, palette.fallbackSky[0]);
    bg.addColorStop(0.55, palette.fallbackSky[1]);
    bg.addColorStop(1, palette.fallbackSky[2]);
    g.fillStyle = bg;
    g.fillRect(0, 0, W, H);

    const cx = cam.r * Math.cos(cam.th);
    const cz = cam.r * Math.sin(cam.th);
    const tx = Math.sin(cam.th);
    const tz = -Math.cos(cam.th);
    const nx = Math.cos(cam.th);
    const nz = Math.sin(cam.th);
    const fx = Math.cos(cam.yaw) * tx + Math.sin(cam.yaw) * nx;
    const fz = Math.cos(cam.yaw) * tz + Math.sin(cam.yaw) * nz;
    const rx = -fz;
    const rz = fx;
    const focal = H * 0.92;

    drawn = [];
    const items: Array<{ sl: CorridorSlot; x: number; z: number }> = [];
    for (const sl of slots) {
      const wx = sl.center[0] - cx;
      const wz = sl.center[2] - cz;
      const z = wx * fx + wz * fz;
      const x = wx * rx + wz * rz;
      if (z > 1.1 && z < 34) items.push({ sl, x, z });
    }
    items.sort((a, b) => b.z - a.z);

    for (const it of items) {
      const scale = focal / it.z;
      const sx = W * 0.5 + it.x * scale;
      const sy = H * 0.52 - (PY - (cam.y + floatY)) * scale;
      const pw = it.sl.photoW * scale * 0.86;
      const ph = it.sl.photoH * scale * 0.86;
      const pad = Math.max(3, 0.08 * scale);
      if (sx + pw < -60 || sx - pw > W + 60) continue;
      const alpha = Math.max(0, Math.min(1, 1 - (it.z - 10) / 26));

      g.save();
      g.globalAlpha = alpha;
      g.fillStyle = palette.fallbackShadow;
      g.fillRect(sx - pw / 2 - pad + 5, sy - ph / 2 - pad + 6, pw + pad * 2, ph + pad * 2);
      g.fillStyle = palette.fallbackFrame;
      g.fillRect(sx - pw / 2 - pad - 3, sy - ph / 2 - pad - 3, pw + (pad + 3) * 2, ph + (pad + 3) * 2);
      g.fillStyle = palette.fallbackMat;
      g.fillRect(sx - pw / 2 - pad, sy - ph / 2 - pad, pw + pad * 2, ph + pad * 2);

      const entry = imgLru.get(it.sl.photoIndex);
      if (entry?.img) {
        g.drawImage(entry.img, sx - pw / 2, sy - ph / 2, pw, ph);
        if (isVideoItem(it.sl.photo) || isAudioItem(it.sl.photo)) {
          g.save();
          g.translate(sx - pw / 2, sy - ph / 2);
          drawMediaBadgeOnCanvas(
            g,
            pw,
            ph,
            isVideoItem(it.sl.photo) ? "video" : "audio",
            it.sl.photo.duration_secs,
          );
          g.restore();
        }
      } else if (isAudioItem(it.sl.photo)) {
        g.save();
        g.translate(sx - pw / 2, sy - ph / 2);
        drawAudioCardToCanvas(g, pw, ph, {
          filename: it.sl.photo.name,
          title: photoDisplayTitle(it.sl.photo),
          durationSecs: it.sl.photo.duration_secs,
        });
        g.restore();
      } else if (isVideoItem(it.sl.photo)) {
        g.save();
        g.translate(sx - pw / 2, sy - ph / 2);
        drawVideoFallbackToCanvas(g, pw, ph, {
          title: photoDisplayTitle(it.sl.photo),
          durationSecs: it.sl.photo.duration_secs,
        });
        g.restore();
      } else {
        const phRgb = softPlaceholderRgb(it.sl.photo, theme);
        g.fillStyle = `rgb(${Math.round(phRgb[0] * 255)},${Math.round(phRgb[1] * 255)},${Math.round(phRgb[2] * 255)})`;
        g.fillRect(sx - pw / 2, sy - ph / 2, pw, ph);
      }
      g.restore();

      drawn.push({
        slot: it.sl,
        left: sx - pw / 2 - pad,
        top: sy - ph / 2 - pad,
        width: pw + pad * 2,
        height: ph + pad * 2,
      });
    }
  }

  return {
    kind: "fallback2d",
    virtualMode,
    slots,
    stepAngle,
    photoStepAngle,
    resize,
    setTheme(next: GalleryThemeMode) {
      theme = next;
      palette = getPalette(theme);
    },
    updatePhotoMeta(photoIndex: number, photo: PublicPhotoItem) {
      if (photoIndex < 0 || photoIndex >= photoList.length) return;
      photoList[photoIndex] = photo;
      for (const s of slots) {
        if (s.photoIndex === photoIndex) s.photo = photo;
      }
    },
    upgradePhotoToLarge(photoIndex: number) {
      loadImg(photoIndex, "lg");
    },
    syncToCamera,
    findOrPrepareSlotForPhoto,
    computeWalkTargetForPhoto: win.computeWalkTargetForPhoto,
    render,
    pick(clientX: number, clientY: number) {
      const rect = container.getBoundingClientRect();
      const x = clientX - rect.left;
      const y = clientY - rect.top;
      for (let i = drawn.length - 1; i >= 0; i--) {
        const d = drawn[i];
        if (x >= d.left && x <= d.left + d.width && y >= d.top && y <= d.top + d.height) {
          return d.slot;
        }
      }
      return null;
    },
    projectRect(slot: CorridorSlot) {
      const hit = drawn.find((d) => d.slot === slot);
      if (hit) return hit;
      const W = container.clientWidth || 640;
      const H = container.clientHeight || 400;
      return { left: W * 0.35, top: H * 0.2, width: W * 0.3, height: H * 0.5 };
    },
    getStats(): CorridorEngineStats {
      return {
        kind: "fallback2d",
        virtualMode,
        totalPhotos: photoList.length,
        cursorIndex: win.getCursorIndex(),
        texturesCreated: 0,
        texturesActive: 0,
        photoTexturesActive: imgLru.size,
        plaqueTexturesActive: 0,
        texturesEvicted: 0,
        buffersActive: 0,
        disposed,
      };
    },
    dispose() {
      if (disposed) return;
      disposed = true;
      for (const { img } of inFlight.values()) {
        img.onload = null;
        img.onerror = null;
        img.src = "";
      }
      inFlight.clear();
      imgLru.clear();
      canvas.remove();
    },
  };
}
