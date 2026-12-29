// Pure logic for internal file drag-and-drop: edge auto-scroll velocity,
// target legality validation, breadcrumb segmentation, hover-paging, and
// fixed-offset ghost positioning. Zero DOM/React dependencies for unit testing.

/** Pointer movement distance (px) before a pointerdown becomes an internal drag. */
export const DRAG_THRESHOLD_PX = 6;

/** Active edge zone height (px) at the top and bottom of the scroll viewport. */
export const AUTO_SCROLL_EDGE_PX = 80;

/** Minimum / maximum auto-scroll speed (px/s) across the edge zone. */
export const AUTO_SCROLL_MIN_SPEED = 120;
export const AUTO_SCROLL_MAX_SPEED = 960;

/** Cap per-frame delta-time (ms) so tab suspension never causes a jump. */
export const AUTO_SCROLL_MAX_DT_MS = 50;

/** Hover dwell delays (ms) for entering a folder and turning a page. */
export const HOVER_ENTER_MS = 700;
export const HOVER_PAGE_MS = 600;

/** Constant offset (px) of the compact drag card relative to the pointer tip. */
export const GHOST_OFFSET_X = 14;
export const GHOST_OFFSET_Y = 14;

export function normalizePath(path: string): string {
  const trimmed = path.trim();
  if (!trimmed || trimmed === "/") return "/";
  const collapsed = ("/" + trimmed).replace(/\/+/g, "/").replace(/\/+$/, "");
  return collapsed || "/";
}

export function parentDirOf(path: string): string {
  const p = normalizePath(path);
  if (p === "/") return "/";
  const idx = p.lastIndexOf("/");
  return idx <= 0 ? "/" : p.slice(0, idx);
}

export function isSameOrDescendant(ancestor: string, candidate: string): boolean {
  const a = normalizePath(ancestor);
  const c = normalizePath(candidate);
  if (a === c) return true;
  if (a === "/") return true;
  return c.startsWith(a + "/");
}

export type DropInvalidReason =
  | "empty"
  | "virtual_root"
  | "self_or_descendant"
  | "same_dir"
  | "read_only";

export type DropValidation =
  | { valid: true; movablePaths: string[] }
  | { valid: false; reason: DropInvalidReason };

/**
 * Validates whether `dragPaths` can be dropped into `targetDir`.
 * Rules:
 * - Virtual root "/" ("全部") never accepts drops.
 * - Read-only targets do not accept drops.
 * - Cannot drop onto any dragged item itself or any descendant of a dragged item.
 * - Cannot drop into a directory where every dragged item already resides.
 */
export function validateDropTarget(
  dragPaths: readonly string[],
  targetDir: string,
  opts?: { readOnly?: boolean },
): DropValidation {
  if (!dragPaths.length) return { valid: false, reason: "empty" };
  const dst = normalizePath(targetDir);
  if (dst === "/") return { valid: false, reason: "virtual_root" };
  if (opts?.readOnly) return { valid: false, reason: "read_only" };

  const normalized = dragPaths.map(normalizePath);
  for (const src of normalized) {
    if (isSameOrDescendant(src, dst)) {
      return { valid: false, reason: "self_or_descendant" };
    }
  }

  const movablePaths = normalized.filter((src) => parentDirOf(src) !== dst);
  if (!movablePaths.length) return { valid: false, reason: "same_dir" };

  return { valid: true, movablePaths };
}

/**
 * Whether hovering over a folder should auto-enter it during an internal drag.
 * Disallows virtual root, read-only folders, and any dragged folder or its descendants.
 */
export function canHoverEnterFolder(
  dragPaths: readonly string[],
  folderPath: string,
  opts?: { readOnly?: boolean },
): boolean {
  if (!dragPaths.length) return false;
  const target = normalizePath(folderPath);
  if (target === "/" || opts?.readOnly) return false;
  for (const src of dragPaths) {
    if (isSameOrDescendant(src, target)) return false;
  }
  return true;
}

export type CrumbSegment = {
  label: string;
  path: string;
  isVirtualRoot: boolean;
  isCurrent: boolean;
};

export function getCrumbSegments(path: string): CrumbSegment[] {
  const norm = normalizePath(path);
  const parts = norm === "/" ? [] : norm.slice(1).split("/");
  const out: CrumbSegment[] = [
    { label: "全部", path: "/", isVirtualRoot: true, isCurrent: parts.length === 0 },
  ];
  parts.forEach((part, idx) => {
    out.push({
      label: part,
      path: "/" + parts.slice(0, idx + 1).join("/"),
      isVirtualRoot: false,
      isCurrent: idx === parts.length - 1,
    });
  });
  return out;
}

export type ScrollBounds = {
  top: number;
  bottom: number;
  left: number;
  right: number;
  scrollTop: number;
  scrollHeight: number;
  clientHeight: number;
  /** Bottom edge (viewport Y) of any sticky header/tabs/toolbar inside the scroll container. */
  stickyBottom?: number;
};

export function computeEffectiveTop(bounds: Pick<ScrollBounds, "top" | "stickyBottom">): number {
  return Math.max(bounds.top, bounds.stickyBottom ?? bounds.top);
}

/**
 * Computes auto-scroll velocity in px/s (negative = scroll up, positive = scroll down, 0 = stopped).
 * Smooth quadratic acceleration: gentle at the outer edge, fast near the boundary.
 */
export function computeAutoScrollVelocity(
  pointerX: number,
  pointerY: number,
  bounds: ScrollBounds,
  opts?: { edgePx?: number; minSpeed?: number; maxSpeed?: number },
): number {
  const maxScroll = bounds.scrollHeight - bounds.clientHeight;
  if (maxScroll <= 0.5) return 0;

  if (pointerX < bounds.left || pointerX > bounds.right) return 0;

  const effectiveTop = computeEffectiveTop(bounds);
  const visibleHeight = bounds.bottom - effectiveTop;
  if (visibleHeight <= 4) return 0;
  if (pointerY < effectiveTop || pointerY > bounds.bottom) return 0;

  const requestedEdge = opts?.edgePx ?? AUTO_SCROLL_EDGE_PX;
  const edgePx = Math.min(requestedEdge, visibleHeight / 2);
  if (edgePx <= 0) return 0;

  const minSpeed = opts?.minSpeed ?? AUTO_SCROLL_MIN_SPEED;
  const maxSpeed = opts?.maxSpeed ?? AUTO_SCROLL_MAX_SPEED;

  const distTop = pointerY - effectiveTop;
  if (distTop < edgePx) {
    if (bounds.scrollTop <= 0.5) return 0;
    const ratio = Math.max(0, Math.min(1, 1 - distTop / edgePx));
    return -(minSpeed + (maxSpeed - minSpeed) * ratio * ratio);
  }

  const distBottom = bounds.bottom - pointerY;
  if (distBottom < edgePx) {
    if (bounds.scrollTop >= maxScroll - 0.5) return 0;
    const ratio = Math.max(0, Math.min(1, 1 - distBottom / edgePx));
    return minSpeed + (maxSpeed - minSpeed) * ratio * ratio;
  }

  return 0;
}

/** Computes frame scroll displacement (px) from velocity (px/s) and frame delta (ms). */
export function computeScrollDelta(
  velocityPxPerSec: number,
  dtMs: number,
  maxDtMs = AUTO_SCROLL_MAX_DT_MS,
): number {
  if (velocityPxPerSec === 0 || dtMs <= 0) return 0;
  const clampedDt = Math.min(dtMs, maxDtMs);
  return (velocityPxPerSec * clampedDt) / 1000;
}

/**
 * Fixed-offset translation for the compact drag ghost (no rotation, no velocity jitter).
 * When viewport & card dimensions are provided, gently clamps inside the viewport margin so
 * hovering far-right controls (e.g. Pager "Next") never clips the card off-screen.
 */
export function computeGhostPosition(
  pointerX: number,
  pointerY: number,
  offsetX = GHOST_OFFSET_X,
  offsetY = GHOST_OFFSET_Y,
  viewport?: { width: number; height: number; cardWidth: number; cardHeight: number; margin?: number },
): { x: number; y: number } {
  let x = pointerX + offsetX;
  let y = pointerY + offsetY;
  if (viewport && viewport.width > 0 && viewport.height > 0) {
    const pad = viewport.margin ?? 8;
    const maxX = Math.max(pad, viewport.width - viewport.cardWidth - pad);
    const maxY = Math.max(pad, viewport.height - viewport.cardHeight - pad);
    x = Math.max(pad, Math.min(maxX, x));
    y = Math.max(pad, Math.min(maxY, y));
  }
  return { x, y };
}

/** Resolves a hover-page trigger ("prev", "next", or a 1-based page number) to the target page. */
export function resolveNextPage(
  action: string,
  currentPage: number,
  totalPages: number,
): number | null {
  if (totalPages <= 1) return null;
  if (action === "prev") return currentPage > 1 ? currentPage - 1 : null;
  if (action === "next") return currentPage < totalPages ? currentPage + 1 : null;
  if (/^\d+$/.test(action)) {
    const n = Number(action);
    if (n >= 1 && n <= totalPages && n !== currentPage) return n;
  }
  return null;
}

export function invalidDropMessage(reason: DropInvalidReason, targetLabel?: string): string {
  switch (reason) {
    case "virtual_root":
      return "「全部」为虚拟根目录，不可放置";
    case "read_only":
      return targetLabel ? `「${targetLabel}」为只读目录，没有写入权限` : "目标目录为只读，没有写入权限";
    case "self_or_descendant":
      return "不能移动到自身或子目录";
    case "same_dir":
      return "已在当前目录";
    default:
      return "不可放置";
  }
}
