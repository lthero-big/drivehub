import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Compass,
  Download,
  EyeOff,
  Layers,
  MapPin,
  Maximize2,
  Minimize2,
  Pencil,
  Sparkles,
  Star,
  X,
  ZoomIn,
} from "lucide-react";
import {
  formatExifTokens,
  formatTakenDate,
  photoDisplayTitle,
  useReducedMotion,
  withGalleryImgAuth,
  type PublicGalleryDetail,
  type PublicPhotoItem,
} from "../lib/gallery";
import { PhotoEditPanel } from "./PhotoEditPanel";

// ---- Deterministic District & Tile Layout Engine (folia-major + RHEA-281 inspired) ----

const CELL = 154;
const TILE_GAP = 12;
const DIST_PAD = 20;
const DIST_HEADER_H = 66;
const STREET_GAP = 104; // Visibly wider than TILE_GAP to form architectural "streets"
const WORLD_MARGIN = 120;

export interface TileRect {
  item: PublicPhotoItem;
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface DistrictLayout {
  id: string;
  index: number;
  title: string;
  dateSpan: string;
  items: PublicPhotoItem[];
  x: number;
  y: number;
  w: number;
  h: number;
  innerW: number;
  innerH: number;
  tiles: TileRect[];
}

interface WorldLayout {
  districts: DistrictLayout[];
  width: number;
  height: number;
}

function tileSpanFor(item: PublicPhotoItem, idx: number, total: number, cols: number): [number, number] {
  const ratio = item.width && item.height && item.height > 0 ? item.width / item.height : 1.25;
  // Curated tight spreads for small chapters (1–5 photos) so districts look rich and balanced
  if (total === 1) return [cols, 3];
  if (total === 2) return [Math.ceil(cols / 2), 3];
  if (total === 3) {
    // 5-col × 3-row editorial spread: 3×2 hero + 2×3 portrait + 3×1 wide = 100% filled
    if (idx === 0) return [3, 2];
    if (idx === 1) return [2, 3];
    return [3, 1];
  }
  if (total === 4) {
    // 5-col × 3-row editorial spread: 3×2 + 2×2 + 2×1 + 3×1 = 100% filled
    if (idx === 0) return [3, 2];
    if (idx === 1) return [2, 2];
    if (idx === 2) return [2, 1];
    return [3, 1];
  }
  if (total === 5) {
    // 5-col × 3-row spread: 3×2 + 2×1 + 2×2 + 1×1 + 2×1 = rich 100% coverage
    if (idx === 0) return [3, 2];
    if (idx === 1) return [2, 1];
    if (idx === 2) return [2, 2];
    if (idx === 3) return [2, 1];
    return [1, 1];
  }
  if (item.featured) {
    if (ratio >= 1.25 && cols >= 3) return [3, 2];
    return [2, 2];
  }
  if (idx === 0 && cols >= 4) {
    return ratio >= 1.3 ? [3, 2] : [2, 2];
  }
  if (ratio >= 1.45) return [2, 1];
  if (ratio <= 0.78) return [1, 2];
  // Periodic larger editorial anchor to break uniform grid monotony
  if (idx % 5 === 3 && cols >= 4) return [2, 2];
  return [1, 1];
}

function packDistrictTiles(
  items: PublicPhotoItem[],
  districtIndex: number,
): { tiles: TileRect[]; innerW: number; innerH: number } {
  const n = items.length;
  const cols = n <= 2 ? 4 : n <= 5 ? 5 : 6;
  const grid: boolean[][] = [];
  const ensureRows = (r: number) => {
    while (grid.length <= r) grid.push(Array(cols).fill(false));
  };
  const fits = (c: number, r: number, cw: number, ch: number) => {
    if (c + cw > cols) return false;
    ensureRows(r + ch - 1);
    for (let dy = 0; dy < ch; dy++) {
      for (let dx = 0; dx < cw; dx++) {
        if (grid[r + dy][c + dx]) return false;
      }
    }
    return true;
  };
  const mark = (c: number, r: number, cw: number, ch: number) => {
    ensureRows(r + ch - 1);
    for (let dy = 0; dy < ch; dy++) {
      for (let dx = 0; dx < cw; dx++) {
        grid[r + dy][c + dx] = true;
      }
    }
  };

  // Mirror X / scan direction by districtIndex so adjacent districts have varied visual rhythm
  const mirrorX = districtIndex % 2 === 1;
  const placed: { item: PublicPhotoItem; c: number; r: number; cw: number; ch: number }[] = [];
  let maxRow = 0;

  items.forEach((item, idx) => {
    let [cw, ch] = tileSpanFor(item, idx, n, cols);
    cw = Math.min(cw, cols);
    let found: [number, number] | null = null;
    for (let r = 0; r < 60 && !found; r++) {
      for (let c = 0; c <= cols - cw; c++) {
        if (fits(c, r, cw, ch)) {
          found = [c, r];
          break;
        }
      }
    }
    if (!found) {
      cw = 1;
      ch = 1;
      for (let r = 0; r < 120 && !found; r++) {
        for (let c = 0; c < cols; c++) {
          if (fits(c, r, 1, 1)) {
            found = [c, r];
            break;
          }
        }
      }
    }
    const [c, r] = found ?? [0, maxRow];
    mark(c, r, cw, ch);
    maxRow = Math.max(maxRow, r + ch);
    placed.push({ item, c, r, cw, ch });
  });

  // Ensure every district inner canvas is tall enough for comfortable in-place expansion without pushing neighbors
  const rows = Math.max(maxRow, 3);
  const innerW = cols * CELL + (cols - 1) * TILE_GAP;
  const innerH = Math.max(rows * CELL + (rows - 1) * TILE_GAP, 456);

  const tiles: TileRect[] = placed.map(({ item, c, r, cw, ch }) => {
    const colStart = mirrorX ? cols - c - cw : c;
    return {
      item,
      x: colStart * (CELL + TILE_GAP),
      y: r * (CELL + TILE_GAP),
      w: cw * CELL + (cw - 1) * TILE_GAP,
      h: ch * CELL + (ch - 1) * TILE_GAP,
    };
  });

  return { tiles, innerW, innerH };
}

function buildWorldLayout(items: PublicPhotoItem[]): WorldLayout {
  const groupMap = new Map<string, PublicPhotoItem[]>();
  for (const it of items) {
    const ch = it.chapter || "未分类";
    const arr = groupMap.get(ch);
    if (arr) arr.push(it);
    else groupMap.set(ch, [it]);
  }
  const chapters = Array.from(groupMap.entries());
  const rawDistricts = chapters.map(([title, chItems], index) => {
    const { tiles, innerW, innerH } = packDistrictTiles(chItems, index);
    const dates = chItems
      .map((p) => p.taken_at ?? p.modified_unix)
      .filter((t): t is number => typeof t === "number" && t > 0)
      .sort((a, b) => a - b);
    const firstDate = dates.length ? formatTakenDate(dates[0]) : "";
    const lastDate = dates.length ? formatTakenDate(dates[dates.length - 1]) : "";
    const dateSpan =
      firstDate && lastDate && firstDate !== lastDate
        ? `${firstDate} – ${lastDate}`
        : firstDate;
    return {
      id: `ch-${index}-${title}`,
      index,
      title,
      dateSpan,
      items: chItems,
      w: innerW + DIST_PAD * 2,
      h: innerH + DIST_HEADER_H + DIST_PAD * 2,
      innerW,
      innerH,
      tiles,
    };
  });

  // Arrange districts in a balanced 2D city grid separated by generous streets
  const distCols =
    rawDistricts.length <= 1 ? 1 : rawDistricts.length <= 4 ? 2 : Math.ceil(Math.sqrt(rawDistricts.length * 1.25));
  const colWidths = Array(distCols).fill(0);
  const rowHeights = Array(Math.ceil(rawDistricts.length / distCols)).fill(0);

  rawDistricts.forEach((d, i) => {
    const col = i % distCols;
    const row = Math.floor(i / distCols);
    colWidths[col] = Math.max(colWidths[col], d.w);
    rowHeights[row] = Math.max(rowHeights[row], d.h);
  });

  const colOffsets: number[] = [];
  let cx = WORLD_MARGIN;
  for (let c = 0; c < distCols; c++) {
    colOffsets.push(cx);
    cx += colWidths[c] + STREET_GAP;
  }

  const rowOffsets: number[] = [];
  let cy = WORLD_MARGIN + 52; // extra room for top floating bar
  for (let r = 0; r < rowHeights.length; r++) {
    rowOffsets.push(cy);
    cy += rowHeights[r] + STREET_GAP;
  }

  const districts: DistrictLayout[] = rawDistricts.map((d, i) => {
    const col = i % distCols;
    const row = Math.floor(i / distCols);
    return {
      ...d,
      x: colOffsets[col],
      y: rowOffsets[row],
    };
  });

  const width = Math.max(cx - STREET_GAP + WORLD_MARGIN, 1100);
  const height = Math.max(cy - STREET_GAP + WORLD_MARGIN, 760);
  return { districts, width, height };
}

/**
 * Computes in-place yielding layout inside ONE district while keeping its outer (innerW x innerH)
 * 100% locked — sibling cards smoothly glide into surrounding free zones with zero overlap.
 */
function computeYieldedTiles(
  district: DistrictLayout,
  expandedRel: string,
): Map<string, { x: number; y: number; w: number; h: number; expanded: boolean }> {
  const map = new Map<string, { x: number; y: number; w: number; h: number; expanded: boolean }>();
  const target = district.tiles.find((t) => t.item.rel === expandedRel);
  if (!target) {
    district.tiles.forEach((t) => map.set(t.item.rel, { x: t.x, y: t.y, w: t.w, h: t.h, expanded: false }));
    return map;
  }

  const { innerW, innerH } = district;
  const siblings = district.tiles.filter((t) => t.item.rel !== expandedRel);
  const gap = 10;

  // Target expanded reading card size — generous while reserving side/vertical yielding lanes for siblings
  const reserveSide = siblings.length > 0 ? Math.min(180, Math.round(innerW * 0.24)) : 0;
  const expW = Math.min(Math.max(540, innerW - reserveSide - gap), innerW);
  const expH = Math.min(Math.max(410, Math.round(innerH * 0.86)), innerH);

  // Anchor near original card center so it feels genuinely in-place
  const origCx = target.x + target.w / 2;
  const origCy = target.y + target.h / 2;
  const expX = Math.max(0, Math.min(innerW - expW, Math.round(origCx - expW / 2)));
  const expY = Math.max(0, Math.min(innerH - expH, Math.round(origCy - expH / 2)));

  map.set(expandedRel, { x: expX, y: expY, w: expW, h: expH, expanded: true });

  if (siblings.length === 0) return map;

  // Build non-overlapping yielding bands around the expanded card inside the locked inner box
  type Band = { id: string; x: number; y: number; w: number; h: number; cx: number; cy: number; area: number };
  const bands: Band[] = [];
  const leftW = expX - gap;
  const rightW = innerW - (expX + expW) - gap;
  const topH = expY - gap;
  const bottomH = innerH - (expY + expH) - gap;

  if (leftW >= 84) {
    bands.push({ id: "left", x: 0, y: 0, w: leftW, h: innerH, cx: leftW / 2, cy: innerH / 2, area: leftW * innerH });
  }
  if (rightW >= 84) {
    const rx = expX + expW + gap;
    bands.push({ id: "right", x: rx, y: 0, w: rightW, h: innerH, cx: rx + rightW / 2, cy: innerH / 2, area: rightW * innerH });
  }
  // Top & bottom span strictly between left/right bands so bands never overlap each other
  const midX = leftW >= 84 ? expX : 0;
  const midW = innerW - (leftW >= 84 ? expX : 0) - (rightW >= 84 ? rightW + gap : 0);
  if (topH >= 74 && midW >= 120) {
    bands.push({ id: "top", x: midX, y: 0, w: midW, h: topH, cx: midX + midW / 2, cy: topH / 2, area: midW * topH });
  }
  if (bottomH >= 74 && midW >= 120) {
    const by = expY + expH + gap;
    bands.push({ id: "bottom", x: midX, y: by, w: midW, h: bottomH, cx: midX + midW / 2, cy: by + bottomH / 2, area: midW * bottomH });
  }

  // Fallback: if expanded card filled nearly everything, carve a right rail
  if (bands.length === 0) {
    const railW = Math.min(148, Math.floor(innerW * 0.24));
    const adjustedExpW = innerW - railW - gap;
    map.set(expandedRel, { x: 0, y: expY, w: adjustedExpW, h: expH, expanded: true });
    bands.push({
      id: "right",
      x: adjustedExpW + gap,
      y: 0,
      w: railW,
      h: innerH,
      cx: adjustedExpW + gap + railW / 2,
      cy: innerH / 2,
      area: railW * innerH,
    });
  }

  // Assign each sibling to the nearest band weighted slightly by band area capacity
  const buckets = new Map<string, TileRect[]>();
  bands.forEach((b) => buckets.set(b.id, []));
  const totalArea = bands.reduce((s, b) => s + b.area, 0) || 1;

  for (const sib of siblings) {
    const scx = sib.x + sib.w / 2;
    const scy = sib.y + sib.h / 2;
    let best = bands[0];
    let bestScore = Infinity;
    for (const b of bands) {
      const dist = Math.hypot(scx - b.cx, scy - b.cy);
      const load = buckets.get(b.id)!.length;
      const share = Math.max(1, Math.round((b.area / totalArea) * siblings.length));
      const penalty = load >= share ? (load - share + 1) * 260 : 0;
      const score = dist + penalty;
      if (score < bestScore) {
        bestScore = score;
        best = b;
      }
    }
    buckets.get(best.id)!.push(sib);
  }

  // Pack siblings neatly inside each band (maintaining original spatial order)
  for (const b of bands) {
    const list = buckets.get(b.id)!;
    if (list.length === 0) continue;
    const isHorizontal = b.w > b.h * 1.15;
    list.sort((a, c) => (isHorizontal ? a.x - c.x : a.y - c.y));

    const g = 8;
    // Choose grid columns/rows inside band so cards stay balanced
    let cols = 1;
    let rows = list.length;
    if (isHorizontal) {
      rows = b.h >= 190 && list.length >= 4 ? 2 : 1;
      cols = Math.ceil(list.length / rows);
    } else {
      cols = b.w >= 230 && list.length >= 4 ? 2 : 1;
      rows = Math.ceil(list.length / cols);
    }
    const cellW = Math.max(48, (b.w - g * (cols - 1)) / cols);
    const cellH = Math.max(48, (b.h - g * (rows - 1)) / rows);

    list.forEach((sib, idx) => {
      const c = idx % cols;
      const r = Math.floor(idx / cols);
      map.set(sib.item.rel, {
        x: Math.round(b.x + c * (cellW + g)),
        y: Math.round(b.y + r * (cellH + g)),
        w: Math.round(cellW),
        h: Math.round(cellH),
        expanded: false,
      });
    });
  }

  return map;
}

// ---- Responsive Mobile Hook ----

function useIsMobile(bp = 640): boolean {
  const [mobile, setMobile] = useState(() =>
    typeof window !== "undefined" ? window.matchMedia(`(max-width: ${bp}px)`).matches : false,
  );
  useEffect(() => {
    const mq = window.matchMedia(`(max-width: ${bp}px)`);
    const sync = () => setMobile(mq.matches);
    sync();
    mq.addEventListener("change", sync);
    return () => mq.removeEventListener("change", sync);
  }, [bp]);
  return mobile;
}

// ---- Component ----

export function SpatialWall({
  gallery,
  guestToken,
  editMode,
  focusRequest,
  onOpenInDeck,
  onOpenLightbox,
  onPhotoUpdated,
  onFindSimilar,
  onSearchTag,
}: {
  gallery: PublicGalleryDetail;
  guestToken: string | null;
  editMode: boolean;
  focusRequest?: { rel: string; seq: number } | null;
  onOpenInDeck: (rel: string) => void;
  onOpenLightbox: (rel: string) => void;
  onPhotoUpdated: (updated: PublicPhotoItem, setAsCover?: boolean) => void;
  onFindSimilar?: (item: PublicPhotoItem) => void;
  onSearchTag?: (tag: string) => void;
}) {
  const isMobile = useIsMobile(640);
  const reducedMotion = useReducedMotion();
  const needsAdminAuth = gallery.can_edit && (gallery.visibility !== "public" || gallery.items.some((i) => i.hidden));

  const world = useMemo(() => buildWorldLayout(gallery.items), [gallery.items]);
  const [expandedRel, setExpandedRel] = useState<string | null>(null);
  const [inlineEditRel, setInlineEditRel] = useState<string | null>(null);
  const [overview, setOverview] = useState(false);
  const [activeChapterIdx, setActiveChapterIdx] = useState(0);
  const [isDragging, setIsDragging] = useState(false);

  // Clear expanded item if it vanished (e.g. hidden while include_hidden off)
  useEffect(() => {
    if (expandedRel && !gallery.items.some((it) => it.rel === expandedRel)) {
      setExpandedRel(null);
    }
  }, [gallery.items, expandedRel]);

  // Sync inline editor automatically when admin toggles edit mode on an already-expanded card
  useEffect(() => {
    if (!editMode) setInlineEditRel(null);
  }, [editMode]);

  // ---- Desktop 2D Roaming Camera (rAF + bounded rubber-band + 2D viewport culling) ----
  const viewportRef = useRef<HTMLDivElement>(null);
  const worldElRef = useRef<HTMLDivElement>(null);

  const cam = useRef({
    x: 0,
    y: 0,
    scale: 1,
    tx: 0,
    ty: 0,
    tScale: 1,
    vx: 0,
    vy: 0,
    dragging: false,
    moved: false,
    startX: 0,
    startY: 0,
    lastX: 0,
    lastY: 0,
    lastT: 0,
    inited: false,
  });

  // Visible viewport bounds in world coordinates for 2D culling
  const [cullRect, setCullRect] = useState({ minX: -400, minY: -400, maxX: 2400, maxY: 1600 });
  const lastCull = useRef({ x: 0, y: 0, scale: 1 });

  const getBounds = useCallback(
    (scale: number) => {
      const el = viewportRef.current;
      const vw = el?.clientWidth || window.innerWidth;
      const vh = el?.clientHeight || window.innerHeight;
      const sw = world.width * scale;
      const sh = world.height * scale;
      let minX: number, maxX: number, minY: number, maxY: number;
      if (sw <= vw) {
        minX = maxX = (vw - sw) / 2;
      } else {
        minX = vw - sw;
        maxX = 0;
      }
      if (sh <= vh) {
        minY = maxY = Math.max(40, (vh - sh) / 2);
      } else {
        minY = vh - sh;
        maxY = 0;
      }
      return { minX, maxX, minY, maxY, vw, vh };
    },
    [world.width, world.height],
  );

  const clampTarget = useCallback(
    (x: number, y: number, scale: number) => {
      const b = getBounds(scale);
      return {
        x: Math.max(b.minX, Math.min(b.maxX, x)),
        y: Math.max(b.minY, Math.min(b.maxY, y)),
      };
    },
    [getBounds],
  );

  // Reset camera initialization only when switching gallery or viewport mode
  useEffect(() => {
    cam.current.inited = false;
  }, [gallery.slug, isMobile]);

  // Center on first district on initial load; preserve camera position across in-place edits
  useEffect(() => {
    if (isMobile) return;
    const el = viewportRef.current;
    if (!el || world.districts.length === 0) return;
    const vw = el.clientWidth || window.innerWidth;
    const vh = el.clientHeight || window.innerHeight;
    if (!cam.current.inited) {
      const first = world.districts[0];
      const desiredX = vw / 2 - (first.x + first.w / 2);
      const desiredY = Math.max(76, vh / 2 - (first.y + first.h / 2) + 20);
      const clamped = clampTarget(desiredX, desiredY, 1);
      cam.current.x = cam.current.tx = clamped.x;
      cam.current.y = cam.current.ty = clamped.y;
      cam.current.scale = cam.current.tScale = 1;
      cam.current.inited = true;
      if (worldElRef.current) {
        worldElRef.current.style.transform = `translate3d(${clamped.x}px, ${clamped.y}px, 0) scale(1)`;
      }
      setCullRect({
        minX: -clamped.x - 360,
        minY: -clamped.y - 360,
        maxX: -clamped.x + vw + 360,
        maxY: -clamped.y + vh + 360,
      });
    } else {
      const clamped = clampTarget(cam.current.tx, cam.current.ty, cam.current.tScale);
      cam.current.tx = clamped.x;
      cam.current.ty = clamped.y;
    }
  }, [isMobile, world, clampTarget]);

  // Main rAF physics loop (zero React re-renders during smooth pan/zoom)
  useEffect(() => {
    if (isMobile) return;
    let raf = 0;
    const tick = () => {
      const c = cam.current;
      const el = worldElRef.current;
      const vp = viewportRef.current;
      if (el && vp) {
        if (!c.dragging) {
          // Gentle inertia when not reduced-motion
          if (!reducedMotion && (Math.abs(c.vx) > 0.15 || Math.abs(c.vy) > 0.15)) {
            c.tx += c.vx * 16;
            c.ty += c.vy * 16;
            c.vx *= 0.90;
            c.vy *= 0.90;
          } else {
            c.vx = 0;
            c.vy = 0;
          }
          // Soft spring back into world bounds
          const cl = clampTarget(c.tx, c.ty, c.tScale);
          c.tx += (cl.x - c.tx) * (reducedMotion ? 1 : 0.22);
          c.ty += (cl.y - c.ty) * (reducedMotion ? 1 : 0.22);
        }

        const ease = reducedMotion ? 1 : c.dragging ? 0.55 : 0.18;
        c.x += (c.tx - c.x) * ease;
        c.y += (c.ty - c.y) * ease;
        c.scale += (c.tScale - c.scale) * ease;

        el.style.transform = `translate3d(${c.x.toFixed(2)}px, ${c.y.toFixed(2)}px, 0) scale(${c.scale.toFixed(4)})`;

        // Update 2D viewport culling only when camera moved meaningfully
        if (
          Math.abs(c.x - lastCull.current.x) > 120 ||
          Math.abs(c.y - lastCull.current.y) > 120 ||
          Math.abs(c.scale - lastCull.current.scale) > 0.08
        ) {
          lastCull.current = { x: c.x, y: c.y, scale: c.scale };
          const vw = vp.clientWidth;
          const vh = vp.clientHeight;
          const pad = 420 / Math.max(0.25, c.scale);
          setCullRect({
            minX: -c.x / c.scale - pad,
            minY: -c.y / c.scale - pad,
            maxX: (vw - c.x) / c.scale + pad,
            maxY: (vh - c.y) / c.scale + pad,
          });
          // Track nearest chapter to viewport center
          const vcx = (vw / 2 - c.x) / c.scale;
          const vcy = (vh / 2 - c.y) / c.scale;
          let nearest = 0;
          let bestD = Infinity;
          world.districts.forEach((d, idx) => {
            const dist = Math.hypot(d.x + d.w / 2 - vcx, d.y + d.h / 2 - vcy);
            if (dist < bestD) {
              bestD = dist;
              nearest = idx;
            }
          });
          setActiveChapterIdx(nearest);
        }
      }
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, [isMobile, reducedMotion, clampTarget, world.districts]);

  const flyToWorldPoint = useCallback(
    (wx: number, wy: number, nextScale = 1) => {
      const vp = viewportRef.current;
      if (!vp) return;
      const vw = vp.clientWidth;
      const vh = vp.clientHeight;
      const desiredX = vw / 2 - wx * nextScale;
      const desiredY = vh / 2 - wy * nextScale + 18;
      const cl = clampTarget(desiredX, desiredY, nextScale);
      cam.current.vx = 0;
      cam.current.vy = 0;
      cam.current.tScale = nextScale;
      cam.current.tx = cl.x;
      cam.current.ty = cl.y;
      setOverview(nextScale <= 0.45);
    },
    [clampTarget],
  );

  const flyToDistrict = useCallback(
    (idx: number) => {
      const d = world.districts[idx];
      if (!d) return;
      setActiveChapterIdx(idx);
      flyToWorldPoint(d.x + d.w / 2, d.y + d.h / 2, 1);
    },
    [world.districts, flyToWorldPoint],
  );

  const toggleOverview = useCallback(() => {
    if (overview) {
      flyToDistrict(activeChapterIdx);
    } else {
      setExpandedRel(null);
      const vp = viewportRef.current;
      const vw = vp?.clientWidth || window.innerWidth;
      const vh = vp?.clientHeight || window.innerHeight;
      const fitScale = Math.min((vw - 80) / world.width, (vh - 140) / world.height);
      const targetScale = Math.max(0.25, Math.min(0.45, Math.min(fitScale, 0.25 * 1.45)));
      // Keep exact 25% feel (0.25 for large walls, or fit scale capped at 0.36 for small test walls so it's clearly zoomed-out)
      const scale = world.width > 2400 || world.height > 1600 ? 0.25 : Math.min(0.35, Math.max(0.25, targetScale));
      flyToWorldPoint(world.width / 2, world.height / 2, scale);
    }
  }, [overview, activeChapterIdx, flyToDistrict, flyToWorldPoint, world.width, world.height]);

  // Expand a tile in-place and smoothly center camera on it
  const expandPhoto = useCallback(
    (rel: string) => {
      setExpandedRel(rel);
      if (isMobile) return;
      const d = world.districts.find((dist) => dist.items.some((i) => i.rel === rel));
      if (!d) return;
      const yielded = computeYieldedTiles(d, rel);
      const rect = yielded.get(rel);
      if (rect) {
        const wx = d.x + DIST_PAD + rect.x + rect.w / 2;
        const wy = d.y + DIST_HEADER_H + DIST_PAD + rect.y + rect.h / 2;
        flyToWorldPoint(wx, wy, 1);
      }
    },
    [isMobile, world.districts, flyToWorldPoint],
  );

  // External focus jump (e.g. clicking a photo inside SimilarPanel)
  const lastFocusSeqRef = useRef(0);
  useEffect(() => {
    if (!focusRequest || focusRequest.seq <= lastFocusSeqRef.current) return;
    if (!gallery.items.some((it) => it.rel === focusRequest.rel)) return;
    lastFocusSeqRef.current = focusRequest.seq;
    expandPhoto(focusRequest.rel);
  }, [focusRequest, gallery.items, expandPhoto]);

  // Keyboard navigation: Esc collapses, Arrows step between photos
  useEffect(() => {
    if (!expandedRel) return;
    const onKey = (e: KeyboardEvent) => {
      if (document.querySelector("[data-gallery-lightbox], [data-similar-panel], [data-gallery-search-panel]")) return;
      const t = e.target as HTMLElement | null;
      const inField = Boolean(t?.closest("input, textarea, select, [contenteditable='true']"));
      if (e.key === "Escape") {
        e.preventDefault();
        setExpandedRel(null);
        setInlineEditRel(null);
        return;
      }
      if (inField) return;
      const idx = gallery.items.findIndex((i) => i.rel === expandedRel);
      if (idx < 0) return;
      if (e.key === "ArrowRight" || e.key === "ArrowDown") {
        e.preventDefault();
        const next = gallery.items[(idx + 1) % gallery.items.length];
        if (next) expandPhoto(next.rel);
      } else if (e.key === "ArrowLeft" || e.key === "ArrowUp") {
        e.preventDefault();
        const prev = gallery.items[(idx - 1 + gallery.items.length) % gallery.items.length];
        if (prev) expandPhoto(prev.rel);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [expandedRel, gallery.items, expandPhoto]);

  // Desktop mouse drag (left + middle button) & wheel pan/zoom
  useEffect(() => {
    if (isMobile) return;
    const vp = viewportRef.current;
    if (!vp) return;

    const onMouseDown = (e: MouseEvent) => {
      // Allow left (0) and middle (1) mouse drag; suppress browser middle-click auto-scroll icon!
      if (e.button !== 0 && e.button !== 1) return;
      const target = e.target as HTMLElement | null;
      if (e.button === 0 && target?.closest(".dh-wall-selectable, input, textarea, select, button, a, [data-wall-hud]")) {
        return;
      }
      if (e.button === 1) e.preventDefault();

      const c = cam.current;
      c.dragging = true;
      c.moved = false;
      c.startX = c.lastX = e.clientX;
      c.startY = c.lastY = e.clientY;
      c.lastT = performance.now();
      c.vx = 0;
      c.vy = 0;
      setIsDragging(true);
    };

    const onMouseMove = (e: MouseEvent) => {
      const c = cam.current;
      if (!c.dragging) return;
      const dx = e.clientX - c.lastX;
      const dy = e.clientY - c.lastY;
      if (!c.moved && Math.hypot(e.clientX - c.startX, e.clientY - c.startY) > 6) {
        c.moved = true;
      }
      const now = performance.now();
      const dt = Math.max(1, now - c.lastT);
      c.lastX = e.clientX;
      c.lastY = e.clientY;
      c.lastT = now;

      // Rubber-band edge resistance when dragging past world bounds
      const b = getBounds(c.tScale);
      const rx = c.tx + dx < b.minX || c.tx + dx > b.maxX ? dx * 0.32 : dx;
      const ry = c.ty + dy < b.minY || c.ty + dy > b.maxY ? dy * 0.32 : dy;
      c.tx += rx;
      c.ty += ry;
      c.vx = rx / dt;
      c.vy = ry / dt;
    };

    const onMouseUp = () => {
      if (!cam.current.dragging) return;
      cam.current.dragging = false;
      setIsDragging(false);
    };

    const onAuxClick = (e: MouseEvent) => {
      if (e.button === 1) e.preventDefault();
    };

    const onWheel = (e: WheelEvent) => {
      const target = e.target as HTMLElement | null;
      // Allow scrolling inside expanded narrative/edit box if it actually overflows
      const scrollable = target?.closest("[data-wall-scroll]") as HTMLElement | null;
      if (scrollable && scrollable.scrollHeight > scrollable.clientHeight + 2) {
        return;
      }
      e.preventDefault();
      const c = cam.current;
      c.vx = 0;
      c.vy = 0;

      if (e.ctrlKey || e.metaKey) {
        const rect = vp.getBoundingClientRect();
        const px = e.clientX - rect.left;
        const py = e.clientY - rect.top;
        const factor = Math.exp(-e.deltaY * 0.004);
        const nextScale = Math.max(0.25, Math.min(1.15, c.tScale * factor));
        const ratio = nextScale / c.tScale;
        c.tx = px - (px - c.tx) * ratio;
        c.ty = py - (py - c.ty) * ratio;
        c.tScale = nextScale;
        setOverview(nextScale <= 0.45);
      } else {
        const cl = clampTarget(c.tx - e.deltaX, c.ty - e.deltaY, c.tScale);
        c.tx = cl.x;
        c.ty = cl.y;
      }
    };

    vp.addEventListener("mousedown", onMouseDown);
    vp.addEventListener("auxclick", onAuxClick);
    vp.addEventListener("wheel", onWheel, { passive: false });
    window.addEventListener("mousemove", onMouseMove);
    window.addEventListener("mouseup", onMouseUp);
    return () => {
      vp.removeEventListener("mousedown", onMouseDown);
      vp.removeEventListener("auxclick", onAuxClick);
      vp.removeEventListener("wheel", onWheel);
      window.removeEventListener("mousemove", onMouseMove);
      window.removeEventListener("mouseup", onMouseUp);
    };
  }, [isMobile, getBounds, clampTarget]);

  // ---- Mobile (<=640px): Vertical Chaptered Editorial Collage + Bottom Drawer ----
  if (isMobile) {
    const activeItem = expandedRel ? gallery.items.find((i) => i.rel === expandedRel) ?? null : null;
    return (
      <div data-spatial-wall="mobile" className="min-h-dvh px-3.5 pt-24 pb-16">
        {world.districts.length > 1 && (
          <div className="mb-5 flex gap-1.5 overflow-x-auto pb-1">
            {world.districts.map((d, i) => (
              <a
                key={d.id}
                href={`#wall-m-${i}`}
                onClick={(e) => {
                  e.preventDefault();
                  document.getElementById(`wall-m-${i}`)?.scrollIntoView({ behavior: reducedMotion ? "auto" : "smooth" });
                }}
                className="shrink-0 rounded-full border px-3 py-1 text-xs font-medium"
                style={{
                  background: "var(--gal-surface)",
                  borderColor: "var(--gal-border)",
                  color: "var(--gal-ink-2)",
                }}
              >
                {String(i + 1).padStart(2, "0")} · {d.title}
              </a>
            ))}
          </div>
        )}

        <div className="space-y-10">
          {world.districts.map((d, idx) => (
            <section key={d.id} id={`wall-m-${idx}`} data-wall-district={d.title} className="space-y-3">
              <header className="flex items-baseline justify-between gap-2 border-b pb-2" style={{ borderColor: "var(--gal-border)" }}>
                <div className="min-w-0">
                  <span className="dh-gal-mono text-[11px] tracking-wider" style={{ color: "var(--gal-accent)" }}>
                    CHAPTER {String(idx + 1).padStart(2, "0")}
                  </span>
                  <h2 className="dh-gal-serif truncate text-xl font-medium">{d.title}</h2>
                </div>
                <span className="dh-gal-mono shrink-0 text-[11px]" style={{ color: "var(--gal-ink-3)" }}>
                  {d.items.length} 张{d.dateSpan ? ` · ${d.dateSpan}` : ""}
                </span>
              </header>

              <div className="grid grid-cols-2 gap-2.5">
                {d.items.map((item, i) => {
                  const wide = item.featured || i % 5 === 0;
                  const smSrc = withGalleryImgAuth(item.thumb_sm_url, {
                    guestToken,
                    needsAdminAuth: needsAdminAuth || item.hidden,
                  });
                  return (
                    <button
                      key={item.rel}
                      type="button"
                      data-wall-card={item.rel}
                      onClick={() => setExpandedRel(item.rel)}
                      className={`group relative overflow-hidden rounded-xl border text-left ${wide ? "col-span-2 aspect-[16/10]" : "aspect-[4/5]"}`}
                      style={{
                        background: item.dominant_color ?? "var(--gal-surface-2)",
                        borderColor: "var(--gal-border)",
                      }}
                    >
                      <img
                        src={smSrc}
                        alt={photoDisplayTitle(item)}
                        loading="lazy"
                        className="size-full object-cover"
                      />
                      <div className="pointer-events-none absolute inset-x-0 bottom-0 bg-gradient-to-t from-black/70 via-black/25 to-transparent px-3 pt-8 pb-2.5 text-white">
                        <p className="truncate text-[13px] font-medium">{photoDisplayTitle(item)}</p>
                        {item.location_label && (
                          <p className="truncate text-[11px] text-white/75">{item.location_label}</p>
                        )}
                      </div>
                      {item.hidden && (
                        <span className="absolute top-2 left-2 rounded-full bg-black/70 px-2 py-0.5 text-[10px] text-white">
                          已隐藏
                        </span>
                      )}
                    </button>
                  );
                })}
              </div>
            </section>
          ))}
        </div>

        {/* Mobile Bottom Narrative Drawer */}
        {activeItem && (
          <div
            role="dialog"
            aria-modal="true"
            aria-label={photoDisplayTitle(activeItem)}
            data-wall-mobile-drawer
            className="fixed inset-0 z-[70] flex flex-col justify-end bg-black/55 backdrop-blur-xs"
            onClick={() => (setExpandedRel(null), setInlineEditRel(null))}
          >
            <div
              className="max-h-[86dvh] overflow-y-auto rounded-t-3xl border-t p-4 pb-8"
              style={{
                background: "var(--gal-surface)",
                borderColor: "var(--gal-border-strong)",
              }}
              onClick={(e) => e.stopPropagation()}
            >
              <div className="mx-auto mb-3 h-1 w-10 rounded-full" style={{ background: "var(--gal-border-strong)" }} />
              <div className="relative mb-3.5 overflow-hidden rounded-2xl bg-black/10">
                <img
                  src={withGalleryImgAuth(activeItem.thumb_lg_url, {
                    guestToken,
                    needsAdminAuth: needsAdminAuth || activeItem.hidden,
                  })}
                  alt={photoDisplayTitle(activeItem)}
                  className="max-h-[42dvh] w-full object-contain"
                />
                <button
                  type="button"
                  aria-label="关闭抽屉"
                  onClick={() => (setExpandedRel(null), setInlineEditRel(null))}
                  className="absolute top-2.5 right-2.5 inline-flex size-8 items-center justify-center rounded-full bg-black/55 text-white"
                >
                  <X className="size-4" />
                </button>
              </div>

              <ExpandedNarrativeBody
                gallery={gallery}
                item={activeItem}
                guestToken={guestToken}
                needsAdminAuth={needsAdminAuth || activeItem.hidden}
                editOpen={gallery.can_edit && (editMode || inlineEditRel === activeItem.rel)}
                onToggleEdit={() => setInlineEditRel((cur) => (cur === activeItem.rel ? null : activeItem.rel))}
                onOpenInDeck={() => onOpenInDeck(activeItem.rel)}
                onOpenLightbox={() => onOpenLightbox(activeItem.rel)}
                onFindSimilar={onFindSimilar ? () => onFindSimilar(activeItem) : undefined}
                onSearchTag={onSearchTag}
                onPhotoUpdated={onPhotoUpdated}
                compact
              />
            </div>
          </div>
        )}
      </div>
    );
  }

  // ---- Desktop 2D Spatial Roaming Wall ----
  return (
    <div
      ref={viewportRef}
      data-spatial-wall="desktop"
      data-dragging={isDragging ? "true" : "false"}
      data-overview={overview ? "true" : "false"}
      className="dh-wall-viewport"
      onClick={() => {
        if (!cam.current.moved && expandedRel) {
          setExpandedRel(null);
          setInlineEditRel(null);
        }
      }}
    >
      {/* 2D Roaming World */}
      <div ref={worldElRef} className="dh-wall-world" style={{ width: world.width, height: world.height }}>
        {world.districts.map((dist) => {
          // 2D Viewport Culling at district level
          const distVisible =
            dist.x + dist.w >= cullRect.minX &&
            dist.x <= cullRect.maxX &&
            dist.y + dist.h >= cullRect.minY &&
            dist.y <= cullRect.maxY;

          const hasExpanded = expandedRel !== null && dist.items.some((i) => i.rel === expandedRel);
          const layoutMap = hasExpanded && expandedRel ? computeYieldedTiles(dist, expandedRel) : null;

          return (
            <section
              key={dist.id}
              data-wall-district={dist.title}
              data-district-locked-w={dist.w}
              data-district-locked-h={dist.h}
              className="dh-wall-district"
              style={{
                left: dist.x,
                top: dist.y,
                width: dist.w,
                height: dist.h,
                padding: DIST_PAD,
              }}
              onClick={(e) => {
                if (overview && !cam.current.moved) {
                  e.stopPropagation();
                  flyToDistrict(dist.index);
                }
              }}
            >
              {/* Chapter Street Placard */}
              <header
                className="flex items-end justify-between gap-4 pb-3"
                style={{ height: DIST_HEADER_H }}
              >
                <div className="min-w-0">
                  <div className="flex items-center gap-2">
                    <span className="dh-gal-mono text-[11px] font-medium tracking-[0.14em]" style={{ color: "var(--gal-accent)" }}>
                      {String(dist.index + 1).padStart(2, "0")}
                    </span>
                    <span className="h-px w-6" style={{ background: "var(--gal-border-strong)" }} />
                    {dist.dateSpan && (
                      <span className="dh-gal-mono text-[11px]" style={{ color: "var(--gal-ink-3)" }}>
                        {dist.dateSpan}
                      </span>
                    )}
                  </div>
                  <h2 className="dh-gal-serif mt-0.5 truncate text-[22px] leading-tight font-medium tracking-tight">
                    {dist.title}
                  </h2>
                </div>
                <span className="dh-gal-mono shrink-0 rounded-full border px-2.5 py-0.5 text-[11px]" style={{ borderColor: "var(--gal-border)", color: "var(--gal-ink-3)" }}>
                  {dist.items.length} 帧
                </span>
              </header>

              {/* Inner Locked Collage Canvas */}
              <div className="relative" style={{ width: dist.innerW, height: dist.innerH }}>
                {distVisible &&
                  dist.tiles.map((tile) => {
                    const pos = layoutMap?.get(tile.item.rel) ?? {
                      x: tile.x,
                      y: tile.y,
                      w: tile.w,
                      h: tile.h,
                      expanded: false,
                    };
                    const isExp = pos.expanded;

                    // Fine-grained 2D culling for individual tiles
                    const tileAbsX = dist.x + DIST_PAD + pos.x;
                    const tileAbsY = dist.y + DIST_HEADER_H + DIST_PAD + pos.y;
                    const tileVisible =
                      isExp ||
                      (tileAbsX + pos.w >= cullRect.minX &&
                        tileAbsX <= cullRect.maxX &&
                        tileAbsY + pos.h >= cullRect.minY &&
                        tileAbsY <= cullRect.maxY);

                    if (!tileVisible) return null;

                    const imgAuthOpts = {
                      guestToken,
                      needsAdminAuth: needsAdminAuth || tile.item.hidden,
                    };
                    const imgSrc = withGalleryImgAuth(
                      isExp ? tile.item.thumb_lg_url : tile.item.thumb_sm_url,
                      imgAuthOpts,
                    );
                    const title = photoDisplayTitle(tile.item);

                    return (
                      <article
                        key={tile.item.rel}
                        data-wall-card={tile.item.rel}
                        data-expanded={isExp ? "true" : "false"}
                        className="dh-wall-tile"
                        style={{
                          transform: `translate3d(${pos.x}px, ${pos.y}px, 0)`,
                          width: pos.w,
                          height: pos.h,
                          background: isExp
                            ? "var(--gal-surface)"
                            : tile.item.dominant_color ?? "var(--gal-surface-2)",
                          opacity: hasExpanded && !isExp ? 0.88 : 1,
                        }}
                        onClick={(e) => {
                          e.stopPropagation();
                          if (cam.current.moved) return;
                          if (overview) {
                            flyToDistrict(dist.index);
                            return;
                          }
                          if (!isExp) {
                            expandPhoto(tile.item.rel);
                          }
                        }}
                      >
                        {!isExp ? (
                          <div className="group relative size-full cursor-pointer">
                            <img
                              src={imgSrc}
                              alt={title}
                              decoding="async"
                              className="dh-wall-tile-img"
                            />
                            {/* Subtle corner indicators */}
                            <div className="pointer-events-none absolute top-2 left-2 flex items-center gap-1">
                              {tile.item.featured && (
                                <span
                                  className="inline-flex size-5 items-center justify-center rounded-full bg-black/55 text-[#f6c85f] backdrop-blur-xs"
                                  title="精选作品"
                                >
                                  <Star className="size-3" fill="currentColor" />
                                </span>
                              )}
                              {tile.item.hidden && (
                                <span className="inline-flex items-center gap-1 rounded-full bg-black/70 px-2 py-0.5 text-[10px] text-white">
                                  <EyeOff className="size-2.5" /> 隐藏
                                </span>
                              )}
                            </div>
                            {/* Hover caption veil */}
                            {pos.w >= 110 && pos.h >= 100 && (
                              <div className="pointer-events-none absolute inset-x-0 bottom-0 bg-gradient-to-t from-black/72 via-black/25 to-transparent px-3 pt-8 pb-2.5 text-white opacity-0 transition-opacity duration-200 group-hover:opacity-100">
                                <p className="truncate text-[13px] font-medium leading-snug">{title}</p>
                                {(tile.item.location_label || tile.item.taken_at) && (
                                  <p className="dh-gal-mono truncate text-[10.5px] text-white/75">
                                    {[formatTakenDate(tile.item.taken_at), tile.item.location_label]
                                      .filter(Boolean)
                                      .join(" · ")}
                                  </p>
                                )}
                              </div>
                            )}
                          </div>
                        ) : (
                          /* In-place Expanded Editorial Reading Card */
                          <div className="flex size-full flex-row overflow-hidden">
                            {/* Left: High-res Photo */}
                            <div
                              className="relative flex w-[54%] shrink-0 items-center justify-center overflow-hidden"
                              style={{ background: "var(--gal-bg-alt)" }}
                            >
                              <img
                                src={imgSrc}
                                alt={title}
                                className="size-full object-contain"
                              />
                              <button
                                type="button"
                                aria-label="全屏查看大图"
                                title="全屏查看大图"
                                onClick={(e) => {
                                  e.stopPropagation();
                                  onOpenLightbox(tile.item.rel);
                                }}
                                className="absolute right-2.5 bottom-2.5 inline-flex size-8 items-center justify-center rounded-full bg-black/55 text-white backdrop-blur-xs transition hover:bg-black/80"
                              >
                                <ZoomIn className="size-4" />
                              </button>
                            </div>

                            {/* Right: Selectable Narrative + EXIF + Actions + Inline Edit */}
                            <div
                              data-wall-scroll
                              className="dh-wall-selectable flex min-w-0 flex-1 flex-col overflow-y-auto p-4"
                              onMouseDown={(e) => e.stopPropagation()}
                            >
                              <div className="mb-2 flex items-start justify-between gap-2">
                                <span className="dh-gal-mono text-[10.5px] tracking-wider" style={{ color: "var(--gal-accent)" }}>
                                  {dist.title}
                                </span>
                                <button
                                  type="button"
                                  aria-label="收起卡片"
                                  data-wall-collapse
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    setExpandedRel(null);
                                    setInlineEditRel(null);
                                  }}
                                  className="inline-flex size-7 shrink-0 items-center justify-center rounded-full transition hover:bg-black/10"
                                  style={{ color: "var(--gal-ink-2)" }}
                                >
                                  <X className="size-4" />
                                </button>
                              </div>

                              <ExpandedNarrativeBody
                                gallery={gallery}
                                item={tile.item}
                                guestToken={guestToken}
                                needsAdminAuth={needsAdminAuth || tile.item.hidden}
                                editOpen={gallery.can_edit && (editMode || inlineEditRel === tile.item.rel)}
                                onToggleEdit={() =>
                                  setInlineEditRel((cur) => (cur === tile.item.rel ? null : tile.item.rel))
                                }
                                onOpenInDeck={() => onOpenInDeck(tile.item.rel)}
                                onOpenLightbox={() => onOpenLightbox(tile.item.rel)}
                                onFindSimilar={onFindSimilar ? () => onFindSimilar(tile.item) : undefined}
                                onSearchTag={onSearchTag}
                                onPhotoUpdated={onPhotoUpdated}
                                compact
                              />
                            </div>
                          </div>
                        )}
                      </article>
                    );
                  })}
              </div>
            </section>
          );
        })}
      </div>

      {/* Bottom Floating HUD: Chapter Quick-Fly Capsules + 25% Overview Toggle */}
      <div
        data-wall-hud
        className="pointer-events-none fixed inset-x-0 bottom-5 z-30 flex items-center justify-center px-4"
        onMouseDown={(e) => e.stopPropagation()}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="dh-gal-topbar pointer-events-auto flex max-w-full items-center gap-1.5 rounded-full px-2 py-1.5">
          <div className="flex max-w-[60vw] items-center gap-1 overflow-x-auto px-1">
            {world.districts.map((d, idx) => (
              <button
                key={d.id}
                type="button"
                data-chapter-jump={d.title}
                data-active={!overview && activeChapterIdx === idx ? "true" : "false"}
                onClick={() => flyToDistrict(idx)}
                className="dh-gal-pill-btn shrink-0 rounded-full px-3 py-1 text-xs font-medium"
              >
                <span className="dh-gal-mono mr-1 opacity-60">{String(idx + 1).padStart(2, "0")}</span>
                {d.title}
              </button>
            ))}
          </div>

          <span className="h-4 w-px shrink-0" style={{ background: "var(--gal-border-strong)" }} />

          <button
            type="button"
            data-wall-overview-btn
            aria-pressed={overview}
            onClick={toggleOverview}
            className="dh-gal-pill-btn inline-flex shrink-0 items-center gap-1.5 rounded-full px-3 py-1 text-xs font-medium"
            data-active={overview ? "true" : "false"}
          >
            {overview ? <Maximize2 className="size-3.5" /> : <Minimize2 className="size-3.5" />}
            {overview ? "回到漫游" : "总览 25%"}
          </button>

          <span
            className="hidden items-center gap-1 pr-2 text-[11px] xl:inline-flex"
            style={{ color: "var(--gal-ink-3)" }}
          >
            <Compass className="size-3" />
            左/中键拖拽或滚轮漫游
          </span>
        </div>
      </div>
    </div>
  );
}

// ---- Shared Expanded Card Narrative Body (used by Desktop in-place card & Mobile bottom drawer) ----

function ExpandedNarrativeBody({
  gallery,
  item,
  guestToken,
  needsAdminAuth,
  editOpen,
  onToggleEdit,
  onOpenInDeck,
  onOpenLightbox,
  onFindSimilar,
  onSearchTag,
  onPhotoUpdated,
  compact,
}: {
  gallery: PublicGalleryDetail;
  item: PublicPhotoItem;
  guestToken: string | null;
  needsAdminAuth: boolean;
  editOpen: boolean;
  onToggleEdit: () => void;
  onOpenInDeck: () => void;
  onOpenLightbox: () => void;
  onFindSimilar?: () => void;
  onSearchTag?: (tag: string) => void;
  onPhotoUpdated: (updated: PublicPhotoItem, setAsCover?: boolean) => void;
  compact?: boolean;
}) {
  const title = photoDisplayTitle(item);
  const dateStr = formatTakenDate(item.taken_at ?? item.modified_unix);
  const exifTokens = gallery.show_exif ? formatExifTokens(item.exif) : [];
  const origSrc =
    (gallery.allow_download || gallery.can_edit) && item.original_url
      ? withGalleryImgAuth(item.original_url, { guestToken, needsAdminAuth })
      : null;

  return (
    <div className="flex flex-1 flex-col gap-3">
      <div>
        <div className="flex flex-wrap items-center gap-1.5 text-[11.5px]" style={{ color: "var(--gal-ink-3)" }}>
          {dateStr && <span className="dh-gal-mono">{dateStr}</span>}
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
              onClick={(e) => {
                e.stopPropagation();
                onSearchTag?.(tag);
              }}
              className="dh-gal-ai-tag rounded-full px-2 py-0.5 text-[11px] font-medium"
              title={`搜索「${tag}」`}
            >
              #{tag}
            </button>
          ))}
        </div>
      )}

      {exifTokens.length > 0 && (
        <div
          className="dh-gal-mono flex flex-wrap gap-x-2 gap-y-1 rounded-lg border px-2.5 py-1.5 text-[11px]"
          style={{
            background: "var(--gal-bg-alt)",
            borderColor: "var(--gal-border)",
            color: "var(--gal-ink-2)",
          }}
        >
          {exifTokens.map((tok, i) => (
            <span key={i}>{tok}</span>
          ))}
        </div>
      )}

      {/* Action Buttons */}
      <div className="mt-auto flex flex-wrap items-center gap-1.5 pt-2">
        <button
          type="button"
          data-open-in-deck
          onClick={onOpenInDeck}
          className="inline-flex h-8 items-center gap-1.5 rounded-full px-3 text-xs font-medium transition"
          style={{
            background: "var(--gal-btn-dark-bg)",
            color: "var(--gal-btn-dark-fg)",
          }}
        >
          <Layers className="size-3.5" />
          切入相纸叠卡
        </button>

        {onFindSimilar && (
          <button
            type="button"
            data-wall-similar-btn
            onClick={(e) => {
              e.stopPropagation();
              onFindSimilar();
            }}
            className="inline-flex h-8 items-center gap-1 rounded-full border px-2.5 text-xs font-medium transition hover:opacity-85"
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

        <button
          type="button"
          onClick={onOpenLightbox}
          className="inline-flex h-8 items-center gap-1 rounded-full border px-2.5 text-xs font-medium transition"
          style={{
            borderColor: "var(--gal-border-strong)",
            color: "var(--gal-ink-2)",
          }}
        >
          <ZoomIn className="size-3.5" />
          大图
        </button>

        {origSrc && (
          <a
            href={origSrc}
            download={item.name}
            data-download-original
            className="inline-flex h-8 items-center gap-1 rounded-full border px-2.5 text-xs font-medium transition"
            style={{
              borderColor: "var(--gal-border-strong)",
              color: "var(--gal-ink-2)",
            }}
          >
            <Download className="size-3.5" />
            原图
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
          compact={compact}
        />
      )}
    </div>
  );
}
