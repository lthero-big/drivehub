/**
 * Pure mathematics engine for DriveHub's Folia 2D Infinite Splicing Wall (`拼接墙`).
 * Zero DOM dependency. Ported and typed from design-daily `assets/folia-math.js`:
 * - 4 Bravais 12x8 base templates x 4 mirror symmetries = 16 orientations (12 cards = 96 cells exact cover)
 * - 16 x 12 = 192 exact-cover 6x6 and 6x4 in-place expansion tables with locked 12x8 outer bounds,
 *   zero overlaps, zero holes, and minimal neighbor travel (Hungarian assignment)
 * - Critically damped spring solver (stiffness = 300, damping = 34, mass = 1)
 * - Three layout strategies:
 *   - continuous: 360° infinite spiral Bravais tiling (`spiralIndex` + `hashBlock`)
 *   - grouped: 2D chapter districts separated by architectural streets + header bands
 *   - finite: centered blocks with zero duplicates and soft rubber-band bounds
 * - Block-boundary middle seam pillar (132px) split geometry & -10° tilted plane mathematics
 */

export const BLOCK_W = 12;
export const BLOCK_H = 8;
export const CARDS_PER_BLOCK = 12;
export const EXPAND_W = 6;
export const EXPAND_H = 6;
export const EXPAND_SIZE_6X6: readonly [number, number] = [6, 6];
export const EXPAND_SIZE_6X4: readonly [number, number] = [6, 4];

export interface SpringOptions {
  stiffness?: number;
  damping?: number;
  mass?: number;
  eps?: number;
  velEps?: number;
}

export const SPRING_DEFAULT: Required<Pick<SpringOptions, "stiffness" | "damping" | "mass">> = {
  stiffness: 300,
  damping: 34,
  mass: 1,
};

export const BRAVAIS_TILT_DEG = {
  flat: 0,
  tilted: -10,
} as const;

export const BRAVAIS_SEAM = {
  width: 132,
  minWidth: 124,
  maxWidth: 144,
  edgeMargin: 14,
} as const;

export type GridRect = [number, number, number, number]; // [x, y, w, h] in 12x8 grid units
export type ExpandSizeInput =
  | readonly [number, number]
  | { w?: number; h: number }
  | "6x6"
  | "6x4"
  | null
  | undefined;

export interface SpringScalar {
  x: number;
  v: number;
}

export interface SpringRectState {
  x: SpringScalar;
  y: SpringScalar;
  w: SpringScalar;
  h: SpringScalar;
}

export interface RectBox {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface Point2D {
  x: number;
  y: number;
}

export interface WorldBounds {
  minX: number;
  minY: number;
  maxX: number;
  maxY: number;
}

export interface OverscanBox {
  left: number;
  right: number;
  top: number;
  bottom: number;
}

export interface TiltContext {
  deg: number;
  pivotX: number;
  pivotY: number;
}

export interface FoliaDistrictInfo {
  id: string;
  key: string;
  label: string;
  subLabel?: string;
  count: number;
  x: number;
  y: number;
  width: number;
  height: number;
  headerH: number;
  centerX: number;
  centerY: number;
}

export interface FoliaCardPlacement<T> {
  key: string;
  blockKey: string;
  slot: number;
  item: T;
  x: number;
  y: number;
  w: number;
  h: number;
  gx: number;
  gy: number;
  gw: number;
  gh: number;
  area: number;
  expanded: boolean;
}

export interface FoliaLayout<T> {
  mode: "continuous" | "grouped" | "finite";
  infinite: boolean;
  cellPx: number;
  gapPx: number;
  blockGapPx: number;
  blockPxW: number;
  blockPxH: number;
  seamAnchorX: number;
  seamCandidates?: number[];
  bounds: WorldBounds | null;
  districts: FoliaDistrictInfo[];
  items: T[];
  initialCamera: Point2D;
  queryViewport(
    cam: Point2D,
    vw: number,
    vh: number,
    overscanPx?: number | Partial<OverscanBox>,
    expandedKey?: string | null,
    expandedSize?: ExpandSizeInput,
  ): { cards: FoliaCardPlacement<T>[]; headers: FoliaDistrictInfo[] };
}

export interface CreateLayoutOptions<T> {
  mode?: "continuous" | "grouped" | "finite";
  minInfiniteItems?: number;
  cellPx?: number;
  gapPx?: number;
  blockGapPx?: number;
  heroFirst?: boolean;
  getGroup?: (item: T) => string;
  getGroupMeta?: (groupKey: string, groupItems: T[]) => { label: string; subLabel?: string };
}

// 4 base Bravais 12x8 templates (each: 12 rects [x, y, w, h], exact cover of 96 cells, w>=2 & h>=2).
export const BASE_TEMPLATES: readonly (readonly GridRect[])[] = [
  // T0: Hero-left editorial
  [
    [0, 0, 4, 4], [4, 0, 3, 2], [7, 0, 5, 3],
    [4, 2, 3, 3], [7, 3, 3, 3], [10, 3, 2, 3],
    [0, 4, 2, 4], [2, 4, 2, 2], [2, 6, 2, 2],
    [4, 5, 3, 3], [7, 6, 3, 2], [10, 6, 2, 2],
  ],
  // T1: Panoramic top + asymmetric mosaic
  [
    [0, 0, 5, 3], [5, 0, 3, 2], [8, 0, 4, 3],
    [0, 3, 3, 3], [3, 3, 2, 2], [5, 2, 3, 3],
    [8, 3, 4, 2], [0, 6, 3, 2], [3, 5, 3, 3],
    [6, 5, 2, 3], [8, 5, 2, 3], [10, 5, 2, 3],
  ],
  // T2: Right anchor + rhythmic columns
  [
    [0, 0, 3, 3], [3, 0, 3, 2], [6, 0, 2, 3],
    [8, 0, 4, 4], [0, 3, 3, 2], [3, 2, 3, 3],
    [6, 3, 2, 2], [0, 5, 4, 3], [4, 5, 2, 3],
    [6, 5, 2, 3], [8, 4, 4, 2], [8, 6, 4, 2],
  ],
  // T3: Balanced gallery spread
  [
    [0, 0, 4, 3], [4, 0, 4, 2], [8, 0, 4, 3],
    [0, 3, 2, 3], [2, 3, 2, 3], [4, 2, 4, 3],
    [8, 3, 2, 2], [10, 3, 2, 2], [0, 6, 4, 2],
    [4, 5, 3, 3], [7, 5, 3, 3], [10, 5, 2, 3],
  ],
];

// Hero-first 12x8 template (slot 0 = 6x4 hero + 11 cards = 96 cells).
export const HERO_TEMPLATE: readonly GridRect[] = [
  [0, 0, 6, 4], [6, 0, 3, 2], [9, 0, 3, 2],
  [6, 2, 3, 2], [9, 2, 3, 2],
  [0, 4, 3, 2], [3, 4, 3, 2], [6, 4, 2, 4],
  [8, 4, 4, 2], [0, 6, 3, 2], [3, 6, 3, 2],
  [8, 6, 4, 2],
];

export function normalizeExpandSize(size: ExpandSizeInput): readonly [number, number] {
  if (!size) return EXPAND_SIZE_6X6;
  if (typeof size === "string") return size === "6x4" ? EXPAND_SIZE_6X4 : EXPAND_SIZE_6X6;
  const h = Array.isArray(size) ? size[1] : (size as { h: number }).h;
  return h === 4 ? EXPAND_SIZE_6X4 : EXPAND_SIZE_6X6;
}

// Exact-cover 11-neighbor partitions around a 6x6 expanded card at (ex, ey) with ex in {0,2,3,4,6}, ey in {0,2}.
function buildAnchorPartitions(ex: number, ey: number): GridRect[] {
  const stripY = ey === 0 ? 6 : 0;
  const strip: GridRect[] = [
    [ex, stripY, 2, 2],
    [ex + 2, stripY, 2, 2],
    [ex + 4, stripY, 2, 2],
  ];
  let side: GridRect[] = [];
  if (ex === 0) {
    side = [
      [6, 0, 3, 2], [9, 0, 3, 2],
      [6, 2, 3, 2], [9, 2, 3, 2],
      [6, 4, 3, 2], [9, 4, 3, 2],
      [6, 6, 3, 2], [9, 6, 3, 2],
    ];
  } else if (ex === 6) {
    side = [
      [0, 0, 3, 2], [3, 0, 3, 2],
      [0, 2, 3, 2], [3, 2, 3, 2],
      [0, 4, 3, 2], [3, 4, 3, 2],
      [0, 6, 3, 2], [3, 6, 3, 2],
    ];
  } else if (ex === 3) {
    side = [
      [0, 0, 3, 2], [0, 2, 3, 2], [0, 4, 3, 2], [0, 6, 3, 2],
      [9, 0, 3, 2], [9, 2, 3, 2], [9, 4, 3, 2], [9, 6, 3, 2],
    ];
  } else if (ex === 2) {
    side = [
      [0, 0, 2, 3], [0, 3, 2, 3], [0, 6, 2, 2],
      [8, 0, 2, 3], [8, 3, 2, 3], [8, 6, 2, 2],
      [10, 0, 2, 4], [10, 4, 2, 4],
    ];
  } else {
    // ex === 4
    side = [
      [0, 0, 2, 4], [0, 4, 2, 4],
      [2, 0, 2, 3], [2, 3, 2, 3], [2, 6, 2, 2],
      [10, 0, 2, 3], [10, 3, 2, 3], [10, 6, 2, 2],
    ];
  }
  return strip.concat(side);
}

// Exact-cover 11-neighbor partitions around a 6x4 expanded card at (ex, ey) with ex in {0,2,3,4,6}, ey in {0,2,4}.
function buildAnchorPartitions6x4(ex: number, ey: number): GridRect[] {
  let strip: GridRect[];
  if (ey === 0) {
    strip = [
      [ex, 4, 3, 2], [ex + 3, 4, 3, 2],
      [ex, 6, 3, 2], [ex + 3, 6, 3, 2],
    ];
  } else if (ey === 4) {
    strip = [
      [ex, 0, 3, 2], [ex + 3, 0, 3, 2],
      [ex, 2, 3, 2], [ex + 3, 2, 3, 2],
    ];
  } else {
    strip = [
      [ex, 0, 3, 2], [ex + 3, 0, 3, 2],
      [ex, 6, 3, 2], [ex + 3, 6, 3, 2],
    ];
  }
  let side: GridRect[];
  if (ex === 0) {
    side = [
      [6, 0, 3, 2], [9, 0, 3, 2],
      [6, 2, 3, 3], [9, 2, 3, 3],
      [6, 5, 2, 3], [8, 5, 2, 3], [10, 5, 2, 3],
    ];
  } else if (ex === 6) {
    side = [
      [0, 0, 3, 2], [3, 0, 3, 2],
      [0, 2, 3, 3], [3, 2, 3, 3],
      [0, 5, 2, 3], [2, 5, 2, 3], [4, 5, 2, 3],
    ];
  } else if (ex === 3) {
    side = [
      [0, 0, 3, 3], [0, 3, 3, 3], [0, 6, 3, 2],
      [9, 0, 3, 2], [9, 2, 3, 2], [9, 4, 3, 2], [9, 6, 3, 2],
    ];
  } else if (ex === 2) {
    side = [
      [0, 0, 2, 3], [0, 3, 2, 3], [0, 6, 2, 2],
      [8, 0, 2, 4], [10, 0, 2, 4],
      [8, 4, 2, 4], [10, 4, 2, 4],
    ];
  } else {
    side = [
      [0, 0, 2, 4], [2, 0, 2, 4],
      [0, 4, 2, 4], [2, 4, 2, 4],
      [10, 0, 2, 3], [10, 3, 2, 3], [10, 6, 2, 2],
    ];
  }
  return strip.concat(side);
}

function pickExpandAnchor(rect: GridRect, eh: number): [number, number] {
  const cx = rect[0] + rect[2] * 0.5;
  const cy = rect[1] + rect[3] * 0.5;
  let ex: number;
  if (cx <= 4) ex = 0;
  else if (cx <= 5.5) ex = 2;
  else if (cx < 6.5) ex = 3;
  else if (cx < 8) ex = 4;
  else ex = 6;
  let ey: number;
  if (eh === 4) {
    if (cy <= 2.5) ey = 0;
    else if (cy < 5.5) ey = 2;
    else ey = 4;
  } else {
    ey = cy <= 4 ? 0 : 2;
  }
  return [ex, ey];
}

// Exact minimum-cost bipartite matching (Hungarian algorithm for n x n matrix, n = 11)
// so displaced neighbors glide smoothly to their closest available cells.
function solveAssignment(cost: number[][]): Int32Array {
  const n = cost.length;
  const u = new Float64Array(n + 1);
  const v = new Float64Array(n + 1);
  const p = new Int32Array(n + 1);
  const way = new Int32Array(n + 1);
  for (let i = 1; i <= n; i++) {
    p[0] = i;
    let j0 = 0;
    const minv = new Float64Array(n + 1).fill(Infinity);
    const used = new Uint8Array(n + 1);
    do {
      used[j0] = 1;
      const i0 = p[j0];
      let delta = Infinity;
      let j1 = 0;
      for (let j = 1; j <= n; j++) {
        if (used[j]) continue;
        const cur = cost[i0 - 1][j - 1] - u[i0] - v[j];
        if (cur < minv[j]) {
          minv[j] = cur;
          way[j] = j0;
        }
        if (minv[j] < delta) {
          delta = minv[j];
          j1 = j;
        }
      }
      for (let j = 0; j <= n; j++) {
        if (used[j]) {
          u[p[j]] += delta;
          v[j] -= delta;
        } else {
          minv[j] -= delta;
        }
      }
      j0 = j1;
    } while (p[j0] !== 0);
    do {
      const j1 = way[j0];
      p[j0] = p[j1];
      j0 = j1;
    } while (j0 !== 0);
  }
  const assign = new Int32Array(n);
  for (let j = 1; j <= n; j++) assign[p[j] - 1] = j - 1;
  return assign;
}

function buildExpandedTable(template: readonly GridRect[], slot: number, expandSize: ExpandSizeInput): GridRect[] {
  const [ew, eh] = normalizeExpandSize(expandSize);
  const [ex, ey] = pickExpandAnchor(template[slot], eh);
  const pool = eh === 4 ? buildAnchorPartitions6x4(ex, ey) : buildAnchorPartitions(ex, ey);
  const others: number[] = [];
  for (let i = 0; i < template.length; i++) if (i !== slot) others.push(i);
  const cost = others.map((idx) => {
    const r = template[idx];
    const cx = r[0] + r[2] * 0.5;
    const cy = r[1] + r[3] * 0.5;
    return pool.map((p) => {
      const px = p[0] + p[2] * 0.5;
      const py = p[1] + p[3] * 0.5;
      const dx = cx - px;
      const dy = cy - py;
      return dx * dx + dy * dy;
    });
  });
  const assign = solveAssignment(cost);
  const result = new Array<GridRect>(template.length);
  result[slot] = [ex, ey, ew, eh];
  for (let k = 0; k < others.length; k++) {
    result[others[k]] = [...pool[assign[k]]] as GridRect;
  }
  return result;
}

export function mirrorRect(r: GridRect, mirror: number): GridRect {
  const flipX = (mirror & 1) !== 0;
  const flipY = (mirror & 2) !== 0;
  return [
    flipX ? BLOCK_W - r[0] - r[2] : r[0],
    flipY ? BLOCK_H - r[1] - r[3] : r[1],
    r[2],
    r[3],
  ];
}

export function mirrorLayout(rects: readonly GridRect[], mirror: number): GridRect[] {
  if (!mirror) return rects.map((r) => [...r] as GridRect);
  return rects.map((r) => mirrorRect(r, mirror));
}

// Precompute all 16 orientations x 12 slots = 192 tables for both 6x6 and 6x4
const BASE_EXPAND_TABLES: GridRect[][][] = BASE_TEMPLATES.map((tpl) =>
  Array.from({ length: CARDS_PER_BLOCK }, (_, slot) => buildExpandedTable(tpl, slot, EXPAND_SIZE_6X6)),
);
const BASE_EXPAND_TABLES_6X4: GridRect[][][] = BASE_TEMPLATES.map((tpl) =>
  Array.from({ length: CARDS_PER_BLOCK }, (_, slot) => buildExpandedTable(tpl, slot, EXPAND_SIZE_6X4)),
);

export const HERO_EXPAND_TABLES: GridRect[][] = Array.from({ length: CARDS_PER_BLOCK }, (_, slot) =>
  buildExpandedTable(HERO_TEMPLATE, slot, EXPAND_SIZE_6X6),
);
export const HERO_EXPAND_TABLES_6X4: GridRect[][] = Array.from({ length: CARDS_PER_BLOCK }, (_, slot) =>
  buildExpandedTable(HERO_TEMPLATE, slot, EXPAND_SIZE_6X4),
);

export const ORIENTATIONS: GridRect[][] = [];
export const EXPAND_TABLES: GridRect[][][] = [];
export const EXPAND_TABLES_6X4: GridRect[][][] = [];
for (let t = 0; t < 4; t++) {
  for (let m = 0; m < 4; m++) {
    ORIENTATIONS.push(mirrorLayout(BASE_TEMPLATES[t], m));
    EXPAND_TABLES.push(BASE_EXPAND_TABLES[t].map((tbl) => mirrorLayout(tbl, m)));
    EXPAND_TABLES_6X4.push(BASE_EXPAND_TABLES_6X4[t].map((tbl) => mirrorLayout(tbl, m)));
  }
}

/** Deterministic 2D integer hash -> 0..15 */
export function hashBlock(bx: number, by: number): number {
  let h = (Math.imul(bx | 0, 374761393) + Math.imul(by | 0, 668265263)) | 0;
  h = Math.imul(h ^ (h >>> 13), 1274126177) | 0;
  h = h ^ (h >>> 16);
  return (h >>> 0) & 15;
}

/** Bijective spiral index Z^2 -> N_0 centered at (0,0), so recent items fill outward evenly in all directions. */
export function spiralIndex(bx: number, by: number): number {
  const x = bx | 0;
  const y = by | 0;
  if (x === 0 && y === 0) return 0;
  const k = Math.max(Math.abs(x), Math.abs(y));
  const prev = (2 * k - 1) * (2 * k - 1);
  if (x === k && y > -k) return prev + (y + k - 1);
  if (y === k && x < k) return prev + 2 * k + (k - x - 1);
  if (x === -k && y < k) return prev + 4 * k + (k - y - 1);
  return prev + 6 * k + (x + k - 1);
}

export function getTemplate(
  orientation: number,
  expandedSlot?: number | null,
  expandSize?: ExpandSizeInput,
): readonly GridRect[] {
  const ori = ((orientation % 16) + 16) % 16;
  if (expandedSlot != null && expandedSlot >= 0 && expandedSlot < CARDS_PER_BLOCK) {
    const [, eh] = normalizeExpandSize(expandSize);
    return (eh === 4 ? EXPAND_TABLES_6X4 : EXPAND_TABLES)[ori][expandedSlot];
  }
  return ORIENTATIONS[ori];
}

export function getHeroTemplate(
  expandedSlot?: number | null,
  expandSize?: ExpandSizeInput,
): readonly GridRect[] {
  if (expandedSlot != null && expandedSlot >= 0 && expandedSlot < CARDS_PER_BLOCK) {
    const [, eh] = normalizeExpandSize(expandSize);
    return (eh === 4 ? HERO_EXPAND_TABLES_6X4 : HERO_EXPAND_TABLES)[expandedSlot];
  }
  return HERO_TEMPLATE;
}

/** Exact-cover verifier (used in diagnostics & verification). */
export function verifyExactCover(
  rects: readonly GridRect[],
  expectedExpandedSlot?: number | null,
  expectedSize?: ExpandSizeInput,
): { ok: true } | { ok: false; reason: string } {
  if (!Array.isArray(rects) || rects.length !== CARDS_PER_BLOCK) {
    return { ok: false, reason: "card count !== 12" };
  }
  const [expW, expH] = normalizeExpandSize(expectedSize);
  const grid = new Uint8Array(BLOCK_W * BLOCK_H);
  for (let i = 0; i < rects.length; i++) {
    const [x, y, w, h] = rects[i];
    if (!Number.isInteger(x) || !Number.isInteger(y) || !Number.isInteger(w) || !Number.isInteger(h)) {
      return { ok: false, reason: `non-integer rect at ${i}` };
    }
    if (w < 1 || h < 1 || x < 0 || y < 0 || x + w > BLOCK_W || y + h > BLOCK_H) {
      return { ok: false, reason: `out of 12x8 bounds at ${i}: ${rects[i]}` };
    }
    if (expectedExpandedSlot === i && (w !== expW || h !== expH)) {
      return { ok: false, reason: `expanded slot ${i} is ${w}x${h}, expected ${expW}x${expH}` };
    }
    for (let yy = y; yy < y + h; yy++) {
      for (let xx = x; xx < x + w; xx++) {
        const idx = yy * BLOCK_W + xx;
        if (grid[idx] !== 0) return { ok: false, reason: `overlap at (${xx},${yy})` };
        grid[idx] = 1;
      }
    }
  }
  for (let idx = 0; idx < grid.length; idx++) {
    if (grid[idx] === 0) {
      return { ok: false, reason: `hole at (${idx % BLOCK_W},${Math.floor(idx / BLOCK_W)})` };
    }
  }
  return { ok: true };
}

/** Critically damped spring solver (stiffness = 300, damping = 34, mass = 1). */
export function stepSpring(
  state: SpringScalar,
  target: number,
  dt: number,
  opts?: SpringOptions,
): boolean {
  const k = opts?.stiffness ?? SPRING_DEFAULT.stiffness;
  const c = opts?.damping ?? SPRING_DEFAULT.damping;
  const m = opts?.mass ?? SPRING_DEFAULT.mass;
  const eps = opts?.eps ?? 0.01;
  const velEps = opts?.velEps ?? 0.05;
  let x = state.x;
  let v = state.v;
  let rem = Math.min(Math.max(dt || 0, 0), 0.064);
  const MAX_STEP = 1 / 120;
  while (rem > 1e-6) {
    const h = rem > MAX_STEP ? MAX_STEP : rem;
    const a = (-k * (x - target) - c * v) / m;
    v += a * h;
    x += v * h;
    rem -= h;
  }
  const settled = Math.abs(x - target) < eps && Math.abs(v) < velEps;
  if (settled) {
    x = target;
    v = 0;
  }
  state.x = x;
  state.v = v;
  return settled;
}

export function stepRectSpring(
  cur: SpringRectState,
  tgt: RectBox,
  dt: number,
  opts?: SpringOptions,
): boolean {
  const s0 = stepSpring(cur.x, tgt.x, dt, opts);
  const s1 = stepSpring(cur.y, tgt.y, dt, opts);
  const s2 = stepSpring(cur.w, tgt.w, dt, opts);
  const s3 = stepSpring(cur.h, tgt.h, dt, opts);
  return s0 && s1 && s2 && s3;
}

/** Compact sub-block packing for partial blocks (1..11 items) with zero duplicates. */
export function partialBlockRects(count: number, heroFirst = false): readonly GridRect[] {
  if (count <= 0) return [];
  if (count >= CARDS_PER_BLOCK) return heroFirst ? HERO_TEMPLATE : BASE_TEMPLATES[0];
  if (heroFirst) return HERO_TEMPLATE.slice(0, count);
  if (count === 1) return [[3, 1, 6, 6]];
  if (count === 2) return [[0, 1, 6, 6], [6, 1, 6, 6]];
  if (count === 3) return [[0, 1, 4, 6], [4, 1, 4, 6], [8, 1, 4, 6]];
  if (count === 4) return [[0, 0, 6, 4], [6, 0, 6, 4], [0, 4, 6, 4], [6, 4, 6, 4]];
  if (count <= 6) {
    const top = Math.ceil(count / 2);
    const bot = count - top;
    const out: GridRect[] = [];
    for (let i = 0; i < top; i++) {
      const x0 = Math.round((i * 12) / top);
      const x1 = Math.round(((i + 1) * 12) / top);
      out.push([x0, 0, x1 - x0, 4]);
    }
    for (let i = 0; i < bot; i++) {
      const x0 = Math.round((i * 12) / bot);
      const x1 = Math.round(((i + 1) * 12) / bot);
      out.push([x0, 4, x1 - x0, 4]);
    }
    return out;
  }
  return BASE_TEMPLATES[0].slice(0, count);
}

/** Expand a card inside a partial block (<12 items) without overlapping remaining cards. */
export function expandPartialBlock(
  baseRects: readonly GridRect[],
  slot: number,
  expandSize?: ExpandSizeInput,
): GridRect[] {
  const [ew, eh] = normalizeExpandSize(expandSize);
  const n = baseRects.length;
  if (n >= CARDS_PER_BLOCK) return buildExpandedTable(baseRects, slot, [ew, eh]);
  if (n <= 1) return [eh === 4 ? [3, 2, ew, eh] : [3, 1, ew, eh]];
  const [ex, ey] = pickExpandAnchor(baseRects[slot], eh);
  const pool = eh === 4 ? buildAnchorPartitions6x4(ex, ey) : buildAnchorPartitions(ex, ey);
  const others: number[] = [];
  for (let i = 0; i < n; i++) if (i !== slot) others.push(i);
  const used = new Uint8Array(pool.length);
  const result = new Array<GridRect>(n);
  result[slot] = [ex, ey, ew, eh];
  for (const idx of others) {
    const r = baseRects[idx];
    const cx = r[0] + r[2] * 0.5;
    const cy = r[1] + r[3] * 0.5;
    let best = -1;
    let bestD = Infinity;
    for (let j = 0; j < pool.length; j++) {
      if (used[j]) continue;
      const p = pool[j];
      const dx = cx - (p[0] + p[2] * 0.5);
      const dy = cy - (p[1] + p[3] * 0.5);
      const d = dx * dx + dy * dy;
      if (d < bestD) {
        bestD = d;
        best = j;
      }
    }
    used[best] = 1;
    result[idx] = [...pool[best]] as GridRect;
  }
  return result;
}

function resolveOverscan(overscanPx: number | Partial<OverscanBox> | undefined, fallback: number): OverscanBox {
  if (overscanPx && typeof overscanPx === "object") {
    return {
      left: overscanPx.left ?? fallback,
      right: overscanPx.right ?? fallback,
      top: overscanPx.top ?? fallback,
      bottom: overscanPx.bottom ?? fallback,
    };
  }
  const p = overscanPx ?? fallback;
  return { left: p, right: p, top: p, bottom: p };
}

/** Build layout descriptor for the three strategies: continuous, grouped (chapters), finite. */
export function createFoliaLayout<T>(items: readonly T[], opts: CreateLayoutOptions<T> = {}): FoliaLayout<T> {
  const list = Array.isArray(items) ? items.slice() : [];
  const cellPx = opts.cellPx ?? 104;
  const gapPx = opts.gapPx ?? 12;
  const blockGapPx = opts.blockGapPx ?? gapPx;
  const blockPxW = BLOCK_W * cellPx + blockGapPx;
  const blockPxH = BLOCK_H * cellPx + blockGapPx;
  const requested = opts.mode ?? "continuous";
  const minInfiniteItems = opts.minInfiniteItems ?? 6;
  const heroFirst = Boolean(opts.heroFirst);

  let mode: "continuous" | "grouped" | "finite";
  if (requested === "grouped" && list.length > 0) {
    mode = "grouped";
  } else if (requested === "continuous" && list.length >= minInfiniteItems) {
    mode = "continuous";
  } else {
    mode = "finite";
  }

  if (mode === "continuous") {
    const seamAnchorX = getSeamBoundaryX(0, blockPxW, blockGapPx);
    return {
      mode: "continuous",
      infinite: true,
      cellPx,
      gapPx,
      blockGapPx,
      blockPxW,
      blockPxH,
      seamAnchorX,
      bounds: null,
      districts: [],
      items: list,
      initialCamera: { x: seamAnchorX, y: BLOCK_H * cellPx * 0.5 },
      queryViewport(cam, vw, vh, overscanPx, expandedKey, expandedSize) {
        if (!list.length) return { cards: [], headers: [] };
        const pad = resolveOverscan(overscanPx, Math.max(220, cellPx * 2));
        const minX = cam.x - vw * 0.5 - pad.left;
        const maxX = cam.x + vw * 0.5 + pad.right;
        const minY = cam.y - vh * 0.5 - pad.top;
        const maxY = cam.y + vh * 0.5 + pad.bottom;
        const bx0 = Math.floor(minX / blockPxW);
        const bx1 = Math.floor(maxX / blockPxW);
        const by0 = Math.floor(minY / blockPxH);
        const by1 = Math.floor(maxY / blockPxH);
        const cards: FoliaCardPlacement<T>[] = [];
        const N = list.length;

        // Visit blocks ordered by proximity to camera so center-screen cards appear first in DOM order
        const blockCoords: { bx: number; by: number; dist: number }[] = [];
        for (let by = by0; by <= by1; by++) {
          for (let bx = bx0; bx <= bx1; bx++) {
            const cx = bx * blockPxW + blockPxW * 0.5;
            const cy = by * blockPxH + blockPxH * 0.5;
            blockCoords.push({ bx, by, dist: Math.hypot(cx - cam.x, cy - cam.y) });
          }
        }
        blockCoords.sort((a, b) => a.dist - b.dist);

        for (const { bx, by } of blockCoords) {
          const bKey = `c:${bx},${by}`;
          const ori = hashBlock(bx, by);
          const sp = spiralIndex(bx, by);
          let expSlot = -1;
          if (expandedKey && expandedKey.startsWith(bKey + ":")) {
            expSlot = parseInt(expandedKey.slice(bKey.length + 1), 10);
          }
          const expSize = expSlot >= 0 ? normalizeExpandSize(expandedSize) : undefined;
          const rects = getTemplate(ori, expSlot >= 0 ? expSlot : null, expSize);
          const ox = bx * blockPxW;
          const oy = by * blockPxH;
          for (let s = 0; s < CARDS_PER_BLOCK; s++) {
            const r = rects[s];
            const x = ox + r[0] * cellPx + gapPx * 0.5;
            const y = oy + r[1] * cellPx + gapPx * 0.5;
            const w = r[2] * cellPx - gapPx;
            const h = r[3] * cellPx - gapPx;
            if (x + w < minX || x > maxX || y + h < minY || y > maxY) continue;
            const itemIdx = (sp * CARDS_PER_BLOCK + s) % N;
            const item = list[itemIdx];
            cards.push({
              key: `${bKey}:${s}`,
              blockKey: bKey,
              slot: s,
              item,
              x,
              y,
              w,
              h,
              gx: r[0],
              gy: r[1],
              gw: r[2],
              gh: r[3],
              area: r[2] * r[3],
              expanded: expSlot === s,
            });
          }
        }
        return { cards, headers: [] };
      },
    };
  }

  if (mode === "grouped") {
    const getGroup = opts.getGroup ?? (() => "全部作品");
    const buckets = new Map<string, T[]>();
    for (const it of list) {
      const g = getGroup(it) || "未分类";
      const arr = buckets.get(g);
      if (arr) arr.push(it);
      else buckets.set(g, [it]);
    }
    const activeGroups = Array.from(buckets.keys());
    const streetX = Math.round(cellPx * 1.8);
    const streetY = Math.round(cellPx * 2.1);
    const headerH = 58;
    const distCols = activeGroups.length >= 4 ? 3 : Math.max(1, activeGroups.length);

    const distMeta = activeGroups.map((groupKey, dIdx) => {
      const groupItems = buckets.get(groupKey)!;
      const meta = opts.getGroupMeta?.(groupKey, groupItems);
      const numBlocks = Math.ceil(groupItems.length / CARDS_PER_BLOCK);
      const cols = Math.ceil(Math.sqrt(numBlocks));
      const rows = Math.ceil(numBlocks / cols);
      return {
        key: groupKey,
        id: `ch-${dIdx}-${groupKey}`,
        label: meta?.label ?? groupKey,
        subLabel: meta?.subLabel,
        count: groupItems.length,
        items: groupItems,
        dIdx,
        numBlocks,
        cols,
        rows,
        width: cols * blockPxW - blockGapPx,
        height: headerH + rows * blockPxH - blockGapPx,
      };
    });

    const rowCount = Math.ceil(distMeta.length / distCols);
    const colWidths = new Array<number>(distCols).fill(0);
    const rowHeights = new Array<number>(rowCount).fill(0);
    distMeta.forEach((d, i) => {
      const c = i % distCols;
      const r = Math.floor(i / distCols);
      colWidths[c] = Math.max(colWidths[c], d.width);
      rowHeights[r] = Math.max(rowHeights[r], d.height);
    });

    const colX = [0];
    for (let c = 1; c < distCols; c++) colX[c] = colX[c - 1] + colWidths[c - 1] + streetX;
    const rowY = [0];
    for (let r = 1; r < rowCount; r++) rowY[r] = rowY[r - 1] + rowHeights[r - 1] + streetY;

    interface GroupedBlock {
      bKey: string;
      groupKey: string;
      ori: number;
      ox: number;
      oy: number;
      items: T[];
      baseRects: readonly GridRect[];
      full: boolean;
    }

    const blocks: GroupedBlock[] = [];
    const districts: FoliaDistrictInfo[] = [];
    let maxWorldX = 0;
    let maxWorldY = 0;

    distMeta.forEach((d, i) => {
      const dc = i % distCols;
      const dr = Math.floor(i / distCols);
      const dx = colX[dc];
      const dy = rowY[dr];
      districts.push({
        id: d.id,
        key: d.key,
        label: d.label,
        subLabel: d.subLabel,
        count: d.count,
        x: dx,
        y: dy,
        width: d.width,
        height: d.height,
        headerH,
        centerX: dx + d.width * 0.5,
        centerY: dy + headerH + (d.height - headerH) * 0.5,
      });
      maxWorldX = Math.max(maxWorldX, dx + d.width);
      maxWorldY = Math.max(maxWorldY, dy + d.height);
      for (let b = 0; b < d.numBlocks; b++) {
        const bc = b % d.cols;
        const br = Math.floor(b / d.cols);
        const slice = d.items.slice(b * CARDS_PER_BLOCK, (b + 1) * CARDS_PER_BLOCK);
        const ox = dx + bc * blockPxW;
        const oy = dy + headerH + br * blockPxH;
        const ori = hashBlock(dc * 13 + bc, dr * 17 + br);
        const bKey = `g:${d.dIdx}:${b}`;
        const full = slice.length === CARDS_PER_BLOCK;
        const baseRects = full ? getTemplate(ori, null) : partialBlockRects(slice.length, false);
        blocks.push({ bKey, groupKey: d.key, ori, ox, oy, items: slice, baseRects, full });
      }
    });

    const first = districts[0];
    const seamAnchorX = -blockGapPx * 0.5;
    const candSet = new Set<number>([seamAnchorX]);
    for (const blk of blocks) {
      candSet.add(blk.ox - blockGapPx * 0.5);
      candSet.add(blk.ox + blockPxW - blockGapPx * 0.5);
    }
    const seamCandidates = [...candSet]
      .filter((cx) => blocks.every((blk) => !(blk.ox < cx && blk.ox + blockPxW - blockGapPx > cx)))
      .sort((a, b) => a - b);

    return {
      mode: "grouped",
      infinite: false,
      cellPx,
      gapPx,
      blockGapPx,
      blockPxW,
      blockPxH,
      seamAnchorX,
      seamCandidates,
      bounds: { minX: 0, minY: 0, maxX: maxWorldX, maxY: maxWorldY },
      districts,
      items: list,
      initialCamera: first
        ? {
            x: first.x + Math.min(first.width * 0.5, BLOCK_W * cellPx * 0.5),
            y: first.y + Math.min(first.height * 0.5, BLOCK_H * cellPx * 0.44),
          }
        : { x: 0, y: 0 },
      queryViewport(cam, vw, vh, overscanPx, expandedKey, expandedSize) {
        const pad = resolveOverscan(overscanPx, Math.max(220, cellPx * 2));
        const minX = cam.x - vw * 0.5 - pad.left;
        const maxX = cam.x + vw * 0.5 + pad.right;
        const minY = cam.y - vh * 0.5 - pad.top;
        const maxY = cam.y + vh * 0.5 + pad.bottom;
        const cards: FoliaCardPlacement<T>[] = [];
        const headers: FoliaDistrictInfo[] = [];
        for (const dist of districts) {
          if (dist.x + dist.width < minX || dist.x > maxX || dist.y + dist.headerH < minY || dist.y > maxY) continue;
          headers.push(dist);
        }
        for (const blk of blocks) {
          if (blk.ox + blockPxW < minX || blk.ox > maxX || blk.oy + blockPxH < minY || blk.oy > maxY) continue;
          let expSlot = -1;
          if (expandedKey && expandedKey.startsWith(blk.bKey + ":")) {
            expSlot = parseInt(expandedKey.slice(blk.bKey.length + 1), 10);
          }
          const expSize = expSlot >= 0 ? normalizeExpandSize(expandedSize) : undefined;
          const rects =
            expSlot >= 0
              ? blk.full
                ? getTemplate(blk.ori, expSlot, expSize)
                : expandPartialBlock(blk.baseRects, expSlot, expSize)
              : blk.baseRects;
          for (let s = 0; s < blk.items.length; s++) {
            const r = rects[s];
            const x = blk.ox + r[0] * cellPx + gapPx * 0.5;
            const y = blk.oy + r[1] * cellPx + gapPx * 0.5;
            const w = r[2] * cellPx - gapPx;
            const h = r[3] * cellPx - gapPx;
            if (x + w < minX || x > maxX || y + h < minY || y > maxY) continue;
            cards.push({
              key: `${blk.bKey}:${s}`,
              blockKey: blk.bKey,
              slot: s,
              item: blk.items[s],
              x,
              y,
              w,
              h,
              gx: r[0],
              gy: r[1],
              gw: r[2],
              gh: r[3],
              area: r[2] * r[3],
              expanded: expSlot === s,
            });
          }
        }
        return { cards, headers };
      },
    };
  }

  // Finite collage canvas: 1 or more centered blocks, ZERO duplicate cards, rubber-band bounds.
  interface FiniteBlock {
    bKey: string;
    ori: number;
    ox: number;
    oy: number;
    items: T[];
    baseRects: readonly GridRect[];
    full: boolean;
    isHero: boolean;
  }

  const numBlocks = Math.max(1, Math.ceil(list.length / CARDS_PER_BLOCK));
  const blocks: FiniteBlock[] = [];
  for (let b = 0; b < numBlocks; b++) {
    const slice = list.slice(b * CARDS_PER_BLOCK, (b + 1) * CARDS_PER_BLOCK);
    if (!slice.length) continue;
    const isHero = heroFirst && b === 0;
    const ox = b * blockPxW;
    const oy = 0;
    const full = slice.length === CARDS_PER_BLOCK;
    const baseRects = isHero
      ? full
        ? HERO_TEMPLATE
        : partialBlockRects(slice.length, true)
      : full
        ? getTemplate(b, null)
        : partialBlockRects(slice.length, false);
    blocks.push({ bKey: `f:${b}`, ori: b, ox, oy, items: slice, baseRects, full, isHero });
  }
  const totalW = Math.max(0, blocks.length * blockPxW - blockGapPx);
  const totalH = BLOCK_H * cellPx;

  const initCamX =
    heroFirst && blocks.length > 1
      ? Math.min(totalW * 0.5, BLOCK_W * cellPx * 0.5)
      : totalW * 0.5;
  const seamAnchorX =
    blocks.length >= 2 && !heroFirst ? blockPxW - blockGapPx * 0.5 : -blockGapPx * 0.5;
  const seamCandidates: number[] = [];
  for (let b = 0; b <= blocks.length; b++) {
    seamCandidates.push(b * blockPxW - blockGapPx * 0.5);
  }

  return {
    mode: "finite",
    infinite: false,
    cellPx,
    gapPx,
    blockGapPx,
    blockPxW,
    blockPxH,
    seamAnchorX,
    seamCandidates,
    bounds: { minX: 0, minY: 0, maxX: totalW, maxY: totalH },
    districts: [],
    items: list,
    initialCamera: { x: initCamX, y: totalH * 0.5 },
    queryViewport(cam, vw, vh, overscanPx, expandedKey, expandedSize) {
      if (!blocks.length) return { cards: [], headers: [] };
      const pad = resolveOverscan(overscanPx, Math.max(220, cellPx * 2));
      const minX = cam.x - vw * 0.5 - pad.left;
      const maxX = cam.x + vw * 0.5 + pad.right;
      const minY = cam.y - vh * 0.5 - pad.top;
      const maxY = cam.y + vh * 0.5 + pad.bottom;
      const cards: FoliaCardPlacement<T>[] = [];
      for (const blk of blocks) {
        let expSlot = -1;
        if (expandedKey && expandedKey.startsWith(blk.bKey + ":")) {
          expSlot = parseInt(expandedKey.slice(blk.bKey.length + 1), 10);
        }
        let rects: readonly GridRect[];
        if (expSlot >= 0) {
          const expSize = normalizeExpandSize(expandedSize);
          if (blk.isHero && blk.full) rects = getHeroTemplate(expSlot, expSize);
          else if (blk.full) rects = getTemplate(blk.ori, expSlot, expSize);
          else rects = expandPartialBlock(blk.baseRects, expSlot, expSize);
        } else {
          rects = blk.baseRects;
        }
        for (let s = 0; s < blk.items.length; s++) {
          const r = rects[s];
          const x = blk.ox + r[0] * cellPx + gapPx * 0.5;
          const y = blk.oy + r[1] * cellPx + gapPx * 0.5;
          const w = r[2] * cellPx - gapPx;
          const h = r[3] * cellPx - gapPx;
          if (x + w < minX || x > maxX || y + h < minY || y > maxY) continue;
          cards.push({
            key: `${blk.bKey}:${s}`,
            blockKey: blk.bKey,
            slot: s,
            item: blk.items[s],
            x,
            y,
            w,
            h,
            gx: r[0],
            gy: r[1],
            gw: r[2],
            gh: r[3],
            area: r[2] * r[3],
            expanded: expSlot === s,
          });
        }
      }
      return { cards, headers: [] };
    },
  };
}

// ---- Block-boundary Seam Pillar & -10° Tilt Geometry ----

export function getSeamBoundaryX(blockCol: number, blockPxW: number, blockGapPx = 12): number {
  return blockCol * blockPxW - blockGapPx * 0.5;
}

export function nearestSeamBoundaryX(x: number, blockPxW: number, blockGapPx = 12): number {
  const col = Math.round((x + blockGapPx * 0.5) / blockPxW);
  return getSeamBoundaryX(col, blockPxW, blockGapPx);
}

export interface InPlaceSeamRecallParams {
  camX: number;
  camY: number;
  vw?: number;
  blockPxW?: number;
  blockGapPx?: number;
  openWidth?: number;
  edge?: number;
  mode?: "continuous" | "grouped" | "finite";
  seamCandidates?: number[] | null;
}

/**
 * Compute in-place seam recall target:
 * - Keeps camera Y strictly unchanged (never snaps back to origin).
 * - Migrates seamAnchorX to the nearest valid block-boundary seam around camX.
 * - Only nudges camX minimally when needed so the opened seam pillar sits cleanly inside the viewport safe zone.
 */
export function computeInPlaceSeamRecall(params: InPlaceSeamRecallParams): {
  anchorX: number;
  camX: number;
  camY: number;
  screenX: number;
} {
  const camX = Number(params.camX) || 0;
  const camY = Number(params.camY) || 0;
  const vw = params.vw ?? 1280;
  const blockPxW = params.blockPxW ?? BLOCK_W * 100 + 12;
  const blockGapPx = params.blockGapPx ?? 12;
  const openWidth = params.openWidth ?? BRAVAIS_SEAM.width;
  const edge = params.edge ?? BRAVAIS_SEAM.edgeMargin;
  const mode = params.mode ?? "continuous";
  const candidates = Array.isArray(params.seamCandidates) ? params.seamCandidates : null;

  let anchorX: number;
  if (mode === "continuous" || !candidates || !candidates.length) {
    anchorX = nearestSeamBoundaryX(camX, blockPxW, blockGapPx);
  } else {
    anchorX = candidates[0];
    let bestDist = Math.abs(candidates[0] - camX);
    for (let i = 1; i < candidates.length; i++) {
      const d = Math.abs(candidates[i] - camX);
      if (d < bestDist) {
        bestDist = d;
        anchorX = candidates[i];
      }
    }
  }

  const safePad = Math.min(vw * 0.45, openWidth * 0.5 + edge + 8);
  const minScreenX = safePad;
  const maxScreenX = vw - safePad;
  const rawScreenX = vw * 0.5 + (anchorX - camX);

  let targetCamX = camX;
  if (rawScreenX < minScreenX) {
    targetCamX = anchorX + vw * 0.5 - minScreenX;
  } else if (rawScreenX > maxScreenX) {
    targetCamX = anchorX + vw * 0.5 - maxScreenX;
  }

  return {
    anchorX,
    camX: targetCamX,
    camY,
    screenX: vw * 0.5 + (anchorX - targetCamX),
  };
}

export interface SeamGeometry {
  screenX: number;
  width: number;
  visible: boolean;
  collapsed: boolean;
  side: "left" | "right";
}

export function getSeamGeometry(input: {
  anchorX: number;
  cameraX: number;
  openWidth: number;
  vw?: number;
  edge?: number;
}): SeamGeometry {
  const { anchorX, cameraX } = input;
  const openWidth = Math.max(0, input.openWidth || 0);
  const vw = input.vw ?? 1280;
  const edge = input.edge ?? BRAVAIS_SEAM.edgeMargin;
  const line = vw * 0.5;
  const screenX = line + (anchorX - cameraX);
  const room = Math.min(screenX, vw - screenX) - edge;
  const width = Math.max(0, Math.min(openWidth, room * 2));
  return {
    screenX,
    width,
    visible: width >= 1,
    collapsed: openWidth > 1 && width < 2,
    side: screenX < line ? "left" : "right",
  };
}

export function getSeamSplitOffsets(width: number, gapPx = 12): { left: number; right: number } {
  const w = Math.max(0, width || 0);
  if (w <= 0) return { left: 0, right: 0 };
  const pad = gapPx * 0.5 * Math.min(1, w / 16);
  return { left: -w * 0.5 - pad, right: w * 0.5 + pad };
}

export function rotateAround(x: number, y: number, pivot: { pivotX: number; pivotY: number } | null, deg: number): Point2D {
  if (!pivot || Math.abs(deg || 0) < 1e-6) return { x, y };
  const rad = (deg * Math.PI) / 180;
  const cos = Math.cos(rad);
  const sin = Math.sin(rad);
  const dx = x - pivot.pivotX;
  const dy = y - pivot.pivotY;
  return {
    x: pivot.pivotX + dx * cos - dy * sin,
    y: pivot.pivotY + dx * sin + dy * cos,
  };
}

/** Inverse-rotate screen-space pointer/wheel delta into tilted world space so dragging/scrolling at -10° follows screen axes 1:1. */
export function rotateScreenDelta(dx: number, dy: number, deg: number): Point2D {
  if (Math.abs(deg || 0) < 1e-6) return { x: dx, y: dy };
  const rad = (-deg * Math.PI) / 180;
  const cos = Math.cos(rad);
  const sin = Math.sin(rad);
  return {
    x: dx * cos - dy * sin,
    y: dx * sin + dy * cos,
  };
}

/** Compute extra culling margins around the viewport so -10° rotated corners never expose blank gaps. */
export function getTiltReach(vw: number, vh: number, tilt: TiltContext | null | undefined): OverscanBox {
  if (!tilt || Math.abs(tilt.deg || 0) < 0.001 || vw <= 0 || vh <= 0) {
    return { left: 0, right: 0, top: 0, bottom: 0 };
  }
  const corners = [
    rotateAround(0, 0, tilt, -tilt.deg),
    rotateAround(vw, 0, tilt, -tilt.deg),
    rotateAround(0, vh, tilt, -tilt.deg),
    rotateAround(vw, vh, tilt, -tilt.deg),
  ];
  let minX = Infinity;
  let maxX = -Infinity;
  let minY = Infinity;
  let maxY = -Infinity;
  for (const c of corners) {
    if (c.x < minX) minX = c.x;
    if (c.x > maxX) maxX = c.x;
    if (c.y < minY) minY = c.y;
    if (c.y > maxY) maxY = c.y;
  }
  return {
    left: Math.max(0, -minX),
    right: Math.max(0, maxX - vw),
    top: Math.max(0, -minY),
    bottom: Math.max(0, maxY - vh),
  };
}

export function withTilt(transform: string, tilt: TiltContext | null | undefined): string {
  if (!tilt || Math.abs(tilt.deg || 0) < 0.001) return transform;
  const px = Number(tilt.pivotX || 0).toFixed(2);
  const py = Number(tilt.pivotY || 0).toFixed(2);
  const nx = Number(-(tilt.pivotX || 0)).toFixed(2);
  const ny = Number(-(tilt.pivotY || 0)).toFixed(2);
  const dg = Number(tilt.deg).toFixed(4);
  return `translate(${px}px, ${py}px) rotate(${dg}deg) translate(${nx}px, ${ny}px) ${transform}`;
}

export function seamTransforms(
  frame: { seam: { x: number; width: number }; tilt?: TiltContext | null },
  opts?: { tiltSettled?: boolean; devicePixelRatio?: number },
): { track: string; seam: string } {
  const { seam, tilt } = frame;
  const left = seam.x - seam.width * 0.5;
  if (!tilt || Math.abs(tilt.deg || 0) < 0.001) {
    return { track: `translate3d(${left.toFixed(2)}px, 0, 0)`, seam: "" };
  }
  if (opts?.tiltSettled) {
    const ratio = opts.devicePixelRatio && opts.devicePixelRatio > 0 ? opts.devicePixelRatio : 1;
    const snapped = Math.round(left * ratio) / ratio;
    const pivotX = (tilt.pivotX - snapped).toFixed(2);
    const pivotY = Number(tilt.pivotY || 0).toFixed(2);
    const dg = Number(tilt.deg).toFixed(4);
    return {
      track: `translate3d(${snapped}px, 0, 0)`,
      seam: `translate(${pivotX}px, ${pivotY}px) rotate(${dg}deg) translate(${(-Number(pivotX)).toFixed(2)}px, ${(-Number(pivotY)).toFixed(2)}px)`,
    };
  }
  return { track: withTilt(`translate3d(${left.toFixed(2)}px, 0, 0)`, tilt), seam: "" };
}

export function seamTiltInsets(width: number, height: number, deg: number): { top: number; bottom: number } {
  if (Math.abs(deg || 0) < 0.001 || width <= 0 || height <= 0) return { top: 0, bottom: 0 };
  const rad = (deg * Math.PI) / 180;
  const cos = Math.cos(rad);
  const sin = Math.sin(rad);
  const half = height * 0.5;
  const lift = Math.min(0, -width * sin);
  const drop = Math.max(0, -width * sin);
  return {
    top: Math.max(0, half - (half + lift) / cos),
    bottom: Math.max(0, half - (half - drop) / cos),
  };
}

export function cubicBezier(x1: number, y1: number, x2: number, y2: number): (x: number) => number {
  const sampleX = (t: number) => ((1 - 3 * x2 + 3 * x1) * t + (3 * x2 - 6 * x1)) * t * t + 3 * x1 * t;
  const sampleY = (t: number) => ((1 - 3 * y2 + 3 * y1) * t + (3 * y2 - 6 * y1)) * t * t + 3 * y1 * t;
  const sampleDx = (t: number) => (3 * (1 - 3 * x2 + 3 * x1) * t + 2 * (3 * x2 - 6 * x1)) * t + 3 * x1;
  return (x: number) => {
    if (x <= 0) return 0;
    if (x >= 1) return 1;
    let t = x;
    for (let i = 0; i < 6; i++) {
      const dx = sampleDx(t);
      if (Math.abs(dx) < 1e-6) break;
      t -= (sampleX(t) - x) / dx;
    }
    t = Math.max(0, Math.min(1, t));
    return sampleY(t);
  };
}

export interface ClampCameraOptions {
  seamWidth?: number;
  expandedRect?: RectBox;
  targetCam?: Point2D;
  padX?: number;
  padY?: number;
}

/** Clamp camera with soft rubber-band resistance for finite / grouped layouts. */
export function clampCamera(
  cam: Point2D,
  bounds: WorldBounds | null,
  vw: number,
  vh: number,
  opts?: ClampCameraOptions,
): {
  x: number;
  y: number;
  clampedX: boolean;
  clampedY: boolean;
  minX?: number;
  maxX?: number;
  minY?: number;
  maxY?: number;
} {
  if (!bounds) return { x: cam.x, y: cam.y, clampedX: false, clampedY: false };
  const marginX = Math.min(vw * 0.32, 260);
  const marginY = Math.min(vh * 0.32, 220);
  const bw = bounds.maxX - bounds.minX;
  const bh = bounds.maxY - bounds.minY;
  const seamPad = opts?.seamWidth && opts.seamWidth > 0 ? opts.seamWidth * 0.6 : 0;
  let minX: number;
  let maxX: number;
  let minY: number;
  let maxY: number;
  if (bw <= vw - 80) {
    minX = bounds.minX + bw * 0.5 - seamPad;
    maxX = bounds.minX + bw * 0.5 + seamPad;
  } else {
    minX = bounds.minX + vw * 0.5 - marginX - seamPad;
    maxX = bounds.maxX - vw * 0.5 + marginX + seamPad;
  }
  if (bh <= vh - 80) {
    minY = maxY = bounds.minY + bh * 0.5;
  } else {
    minY = bounds.minY + vh * 0.5 - marginY;
    maxY = bounds.maxY - vh * 0.5 + marginY;
  }
  if (opts?.expandedRect) {
    const r = opts.expandedRect;
    const ecx = r.x + r.w * 0.5;
    const ecy = r.y + r.h * 0.5;
    const padX = opts.padX ?? 48;
    const padY = opts.padY ?? 48;
    minX = Math.min(minX, ecx - padX);
    maxX = Math.max(maxX, ecx + padX);
    minY = Math.min(minY, ecy - padY);
    maxY = Math.max(maxY, ecy + padY);
  }
  if (opts?.targetCam) {
    minX = Math.min(minX, opts.targetCam.x);
    maxX = Math.max(maxX, opts.targetCam.x);
    minY = Math.min(minY, opts.targetCam.y);
    maxY = Math.max(maxY, opts.targetCam.y);
  }
  const nx = Math.max(minX, Math.min(maxX, cam.x));
  const ny = Math.max(minY, Math.min(maxY, cam.y));
  return { x: nx, y: ny, clampedX: nx !== cam.x, clampedY: ny !== cam.y, minX, maxX, minY, maxY };
}

/**
 * Compute exact camera position so an expanded 6x6 card centers accurately in the usable viewport,
 * compensating for top bar (`safeTop`), bottom dock (`safeBottom`), seam pillar split, and -10° tilt pivot rotation.
 * Uses monotonic bisection on f(x) = x - splitX(x) - baseGx to guarantee < 1e-6px convergence.
 */
export function computeExpandedCamera(params: {
  cardRect: RectBox;
  vw?: number;
  vh?: number;
  safeTop?: number;
  safeBottom?: number;
  side?: "left" | "right" | "none";
  seam?: {
    enabled: boolean;
    anchorX: number | null;
    openWidth: number;
    gapPx?: number;
    edge?: number;
  } | null;
  tiltDeg?: number;
  bounds?: WorldBounds | null;
}): { x: number; y: number; targetScreenX: number; targetScreenY: number } {
  const card = params.cardRect;
  const vw = params.vw ?? 1280;
  const vh = params.vh ?? 720;
  const safeTop = Math.max(0, params.safeTop ?? 0);
  const safeBottom = Math.max(0, params.safeBottom ?? 0);
  const side = params.side ?? "none";
  const seam = params.seam ?? null;
  const tiltDeg = params.tiltDeg ?? 0;
  const cardCx = card.x + card.w * 0.5;
  const cardCy = card.y + card.h * 0.5;
  const targetScreenX = vw * 0.5;
  const targetScreenY = safeTop + (vh - safeTop - safeBottom) * 0.5;

  const pivot = { pivotX: vw * 0.5, pivotY: vh * 0.5 };
  let ux = targetScreenX;
  let uy = targetScreenY;
  if (Math.abs(tiltDeg) >= 0.001) {
    const unrot = rotateAround(targetScreenX, targetScreenY, pivot, -tiltDeg);
    ux = unrot.x;
    uy = unrot.y;
  }

  const baseGx = cardCx + (vw * 0.5 - ux);
  const gy0 = cardCy + (vh * 0.5 - uy);
  let gx = baseGx;
  let gy = gy0;

  if (seam && seam.enabled && seam.openWidth > 0 && seam.anchorX != null && (side === "left" || side === "right")) {
    const gapPx = seam.gapPx ?? 12;
    const maxSplit = seam.openWidth * 0.5 + gapPx;
    let lo = baseGx - maxSplit - 2;
    let hi = baseGx + maxSplit + 2;
    const evalF = (x: number) => {
      const sg = getSeamGeometry({
        anchorX: seam.anchorX!,
        cameraX: x,
        openWidth: seam.openWidth,
        vw,
        edge: seam.edge,
      });
      const off = getSeamSplitOffsets(sg.width, gapPx);
      const splitX = side === "left" ? off.left : off.right;
      return x - splitX - baseGx;
    };
    for (let iter = 0; iter < 32; iter++) {
      const mid = (lo + hi) * 0.5;
      if (evalF(mid) < 0) lo = mid;
      else hi = mid;
    }
    gx = (lo + hi) * 0.5;
  }

  if (params.bounds) {
    const cl = clampCamera({ x: gx, y: gy }, params.bounds, vw, vh, {
      expandedRect: card,
      targetCam: { x: gx, y: gy },
      seamWidth: seam && seam.enabled ? seam.openWidth : 0,
    });
    gx = cl.x;
    gy = cl.y;
  }
  return { x: gx, y: gy, targetScreenX, targetScreenY };
}
