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

/** Constant offset (px) of the legacy compact drag card relative to the pointer tip. */
export const GHOST_OFFSET_X = 14;
export const GHOST_OFFSET_Y = 14;

/** Maximum width (px) for a wide list row while following the pointer. */
export const LIST_FOLLOWER_MAX_WIDTH = 560;

/** Minimum viewport edge padding (px) for the drag-to-trash bin so its label never clips. */
export const TRASH_BIN_GAP_PX = 56;
export const TRASH_BIN_PAD_X = 76;
export const TRASH_BIN_PAD_TOP = 52;
export const TRASH_BIN_PAD_BOTTOM = 88;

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

export type DragFollowerLayoutInput = {
  elemRect: { left: number; top: number; width: number; height: number };
  downX: number;
  downY: number;
  /** Optional width cap (e.g. for wide list rows). Omitted for grid/gallery cards. */
  maxWidth?: number;
  /** Minimum inner distance from the right edge when width is capped so pointer stays inside. */
  edgePad?: number;
};

export type DragFollowerLayout = {
  width: number;
  height: number;
  grabOffsetX: number;
  grabOffsetY: number;
};

/**
 * Computes the dimensions and constant grab offset for a full-element drag follower.
 * Preserves the pointer's exact relative position inside the grabbed row/card; when a wide
 * list row is capped to `maxWidth`, clamps `grabOffsetX` inside the capped box so the pointer
 * always remains on the element.
 */
export function computeDragFollowerLayout(input: DragFollowerLayoutInput): DragFollowerLayout {
  const origW = Math.max(0, input.elemRect.width);
  const origH = Math.max(0, input.elemRect.height);
  const width =
    input.maxWidth != null && input.maxWidth > 0 ? Math.min(origW, input.maxWidth) : origW;
  const height = origH;

  const rawGrabX = Math.max(0, Math.min(origW, input.downX - input.elemRect.left));
  const rawGrabY = Math.max(0, Math.min(origH, input.downY - input.elemRect.top));

  let grabOffsetX = rawGrabX;
  if (width < origW) {
    const edgePad = Math.min(input.edgePad ?? 24, width / 2);
    grabOffsetX = Math.max(0, Math.min(Math.max(0, width - edgePad), rawGrabX));
  } else {
    grabOffsetX = Math.max(0, Math.min(width, rawGrabX));
  }

  return {
    width,
    height,
    grabOffsetX,
    grabOffsetY: rawGrabY,
  };
}

/**
 * Pure translation for the full-element drag follower: constant offset from the pointer,
 * zero rotation, zero inertia, zero edge-drift during pointer motion.
 */
export function computeDragFollowerPosition(
  pointerX: number,
  pointerY: number,
  grabOffsetX: number,
  grabOffsetY: number,
): { x: number; y: number } {
  return {
    x: pointerX - grabOffsetX,
    y: pointerY - grabOffsetY,
  };
}

/**
 * Computes the fixed viewport spot for the drag-to-trash bin next to the grabbed item,
 * reserving horizontal & vertical margins so both the enlarged hot disc and the full
 * "拖到这里删除" / "松手删除 N 项" label remain completely visible at all viewport widths.
 */
export function computeTrashBinSpot(
  home: { right: number; top: number; height: number },
  viewportWidth: number,
  viewportHeight: number,
  opts?: { gap?: number; padX?: number; padTop?: number; padBottom?: number },
): { x: number; y: number } {
  const gap = opts?.gap ?? TRASH_BIN_GAP_PX;
  const padX = Math.min(opts?.padX ?? TRASH_BIN_PAD_X, viewportWidth / 2);
  const padTop = Math.min(opts?.padTop ?? TRASH_BIN_PAD_TOP, viewportHeight / 2);
  const padBottom = Math.min(opts?.padBottom ?? TRASH_BIN_PAD_BOTTOM, viewportHeight / 2);

  const minX = padX;
  const maxX = Math.max(minX, viewportWidth - padX);
  const minY = padTop;
  const maxY = Math.max(minY, viewportHeight - padBottom);

  return {
    x: Math.min(Math.max(home.right + gap, minX), maxX),
    y: Math.min(Math.max(home.top + home.height / 2, minY), maxY),
  };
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

export type ListQueryKey = {
  path: string;
  page: number;
  perPage: number;
  sortBy: string;
  sortDesc: boolean;
  view?: string;
};

/** Checks whether two file-list queries target the exact same directory, page, size, sort, and view. */
export function isSameListQuery(a: ListQueryKey, b: ListQueryKey): boolean {
  return (
    a.path === b.path &&
    a.page === b.page &&
    a.perPage === b.perPage &&
    a.sortBy === b.sortBy &&
    a.sortDesc === b.sortDesc &&
    (a.view ?? "") === (b.view ?? "")
  );
}

/** Extracts the mount name (first path segment) from a normalized VFS path. */
export function mountOf(path: string): string {
  const norm = normalizePath(path);
  if (norm === "/") return "";
  const idx = norm.indexOf("/", 1);
  return idx < 0 ? norm.slice(1) : norm.slice(1, idx);
}

export type FailureGroup = {
  reason: string;
  count: number;
  names: string[];
};

/** Groups failed move jobs by error reason while preserving first-seen order. */
export function summarizeMoveFailures(
  failed: readonly { name: string; error?: string }[],
): FailureGroup[] {
  const map = new Map<string, FailureGroup>();
  for (const item of failed) {
    const reason = (item.error ?? "").trim() || "移动失败";
    const g = map.get(reason);
    if (g) {
      g.count += 1;
      g.names.push(item.name);
    } else {
      map.set(reason, { reason, count: 1, names: [item.name] });
    }
  }
  return [...map.values()];
}

export type RowClickInput = {
  sel: ReadonlySet<string>;
  anchor: number;
  listPaths: readonly string[];
  clickedPath: string;
  clickedIdx: number;
  shiftKey: boolean;
  metaOrCtrlKey: boolean;
  isCoarsePointer: boolean;
};

export type RowClickOutcome =
  | { action: "open" }
  | { action: "select"; sel: Set<string>; anchor: number };

/**
 * Pure selection-mode decision for desktop & touch clicks on file rows/cards:
 * - Shift: range selection from anchor.
 * - Ctrl/Cmd: toggle item.
 * - Touch (coarse pointer): tap opens when empty, toggles when selecting (unchanged).
 * - Desktop: when empty, selects single item; when any item is already selected,
 *   clicking anywhere on a row/card toggles that item in/out of the selection.
 */
export function computeRowClickSelection(input: RowClickInput): RowClickOutcome {
  const { sel, anchor, listPaths, clickedPath, clickedIdx, shiftKey, metaOrCtrlKey, isCoarsePointer } = input;

  if (shiftKey && anchor >= 0 && listPaths.length > 0) {
    const lo = Math.max(0, Math.min(anchor, clickedIdx));
    const hi = Math.min(listPaths.length - 1, Math.max(anchor, clickedIdx));
    return { action: "select", sel: new Set(listPaths.slice(lo, hi + 1)), anchor };
  }

  if (metaOrCtrlKey) {
    const next = new Set(sel);
    if (next.has(clickedPath)) next.delete(clickedPath);
    else next.add(clickedPath);
    return { action: "select", sel: next, anchor: clickedIdx };
  }

  if (isCoarsePointer) {
    if (sel.size === 0) return { action: "open" };
    const next = new Set(sel);
    if (next.has(clickedPath)) next.delete(clickedPath);
    else next.add(clickedPath);
    return { action: "select", sel: next, anchor: clickedIdx };
  }

  if (sel.size > 0) {
    const next = new Set(sel);
    if (next.has(clickedPath)) next.delete(clickedPath);
    else next.add(clickedPath);
    return { action: "select", sel: next, anchor: clickedIdx };
  }

  return { action: "select", sel: new Set([clickedPath]), anchor: clickedIdx };
}

export type GalleryTileClickInput = {
  sel: ReadonlySet<string>;
  anchor: number;
  listPaths: readonly string[];
  clickedPath: string;
  clickedIdx: number;
  shiftKey: boolean;
  metaOrCtrlKey: boolean;
};

export type GalleryTileClickOutcome =
  | { action: "expand" }
  | { action: "select"; sel: Set<string>; anchor: number };

/**
 * Click decision for Bento gallery tiles:
 * - Plain click ALWAYS expands the tile in place, even if items are already selected
 *   (e.g. after a cancelled drag or right-click menu).
 * - Only modifier clicks (Ctrl/Cmd toggle, Shift range) modify tile selection.
 */
export function computeGalleryTileClickSelection(
  input: GalleryTileClickInput,
): GalleryTileClickOutcome {
  const { sel, anchor, listPaths, clickedPath, clickedIdx, shiftKey, metaOrCtrlKey } = input;
  if (!shiftKey && !metaOrCtrlKey) {
    return { action: "expand" };
  }
  const effectiveAnchor =
    anchor >= 0
      ? anchor
      : sel.size === 1
        ? listPaths.indexOf([...sel][0])
        : -1;
  const res = computeRowClickSelection({
    sel,
    anchor: effectiveAnchor,
    listPaths,
    clickedPath,
    clickedIdx,
    shiftKey,
    metaOrCtrlKey,
    isCoarsePointer: false,
  });
  return res.action === "select" ? res : { action: "expand" };
}

// ---- Optimistic background move queue (pure scheduler, zero DOM/React deps) ----

export type MoveStatus = "queued" | "running" | "task_pending" | "done" | "error";

export type MoveJob = {
  id: number;
  src: string;
  dstDir: string;
  dst: string;
  name: string;
  status: MoveStatus;
  error?: string;
  taskId?: number;
  doneAt?: number;
};

export type MoveQueueSnapshot = {
  jobs: MoveJob[];
  /** Paths currently optimistically hidden from directory listings. */
  hiddenPaths: ReadonlySet<string>;
  activeCount: number;
  doneCount: number;
  errorCount: number;
  totalCount: number;
};

export type MoveSettledEvent = {
  succeeded: string[];
  failed: MoveJob[];
};

export type MoveQueueDeps = {
  execMove: (src: string, dst: string) => Promise<{ task_id?: number | null }>;
  getTask: (taskId: number) => Promise<{ status: string; error?: string | null }>;
  pollIntervalMs?: number;
  onItemDone?: (src: string, dst: string) => void;
  formatError?: (err: unknown, dstDir: string) => string;
};

export type MoveQueueController = {
  subscribe: (fn: () => void) => () => void;
  getSnapshot: () => MoveQueueSnapshot;
  onSettled: (fn: (ev: MoveSettledEvent) => void) => () => void;
  enqueue: (paths: readonly string[], dstDir: string) => MoveJob[];
  retry: (id: number) => void;
  retryFailed: () => void;
  dismiss: (id: number) => void;
  dismissCompleted: () => void;
  dismissAll: () => void;
  acknowledgeDone: (paths?: readonly string[]) => void;
  hasPending: () => boolean;
};

const isActiveMoveStatus = (s: MoveStatus) => s === "queued" || s === "running" || s === "task_pending";

function pathBaseName(p: string): string {
  const n = normalizePath(p);
  if (n === "/") return "/";
  return n.slice(n.lastIndexOf("/") + 1);
}

function pathJoin(dir: string, name: string): string {
  const d = normalizePath(dir);
  return d === "/" ? `/${name}` : `${d}/${name}`;
}

function defaultMoveError(e: unknown, dstDir: string): string {
  const status = typeof e === "object" && e !== null && "status" in e ? (e as { status?: unknown }).status : undefined;
  if (status === 403) return `没有写入权限，无法移动到「${pathBaseName(dstDir)}」`;
  return e instanceof Error ? e.message : String(e);
}

/** Pure factory so tests can inject deterministic mock delays, failures, and task pollers. */
export function createMoveQueue(deps: MoveQueueDeps): MoveQueueController {
  const pollMs = deps.pollIntervalMs ?? 1500;
  const formatError = deps.formatError ?? defaultMoveError;

  let seq = 0;
  let jobs: MoveJob[] = [];
  const awaitingRefreshHidden = new Set<string>();
  let waveActive = false;
  let waveSucceeded: string[] = [];
  let waveFailed: MoveJob[] = [];
  let pollTimer: ReturnType<typeof setTimeout> | null = null;

  const subs = new Set<() => void>();
  const settledSubs = new Set<(ev: MoveSettledEvent) => void>();

  const buildSnapshot = (): MoveQueueSnapshot => {
    const hidden = new Set<string>(awaitingRefreshHidden);
    let activeCount = 0;
    let doneCount = 0;
    let errorCount = 0;
    const cloned = jobs.map((j) => {
      if (isActiveMoveStatus(j.status)) {
        activeCount++;
        hidden.add(j.src);
      } else if (j.status === "done") {
        doneCount++;
      } else if (j.status === "error") {
        errorCount++;
      }
      return { ...j };
    });
    return {
      jobs: cloned,
      hiddenPaths: hidden,
      activeCount,
      doneCount,
      errorCount,
      totalCount: cloned.length,
    };
  };

  let snapshot = buildSnapshot();

  const emit = () => {
    snapshot = buildSnapshot();
    subs.forEach((fn) => fn());
  };

  const hasPending = () => jobs.some((j) => isActiveMoveStatus(j.status));

  const checkSettled = () => {
    if (!waveActive || hasPending()) return;
    waveActive = false;
    const succeeded = waveSucceeded;
    const failed = waveFailed;
    waveSucceeded = [];
    waveFailed = [];
    if (settledSubs.size === 0) {
      for (const p of succeeded) awaitingRefreshHidden.delete(p);
    }
    emit();
    const ev: MoveSettledEvent = { succeeded, failed };
    settledSubs.forEach((fn) => fn(ev));
  };

  const finishJob = (j: MoveJob, okFlag: boolean, error?: string) => {
    if (okFlag) {
      j.status = "done";
      j.error = undefined;
      j.doneAt = Date.now();
      awaitingRefreshHidden.add(j.src);
      waveSucceeded.push(j.src);
      deps.onItemDone?.(j.src, j.dst);
    } else {
      j.status = "error";
      j.error = error || "移动失败";
      j.doneAt = Date.now();
      awaitingRefreshHidden.delete(j.src);
      waveFailed.push({ ...j });
    }
    emit();
    pump();
    checkSettled();
  };

  const schedulePoll = () => {
    if (pollTimer !== null) return;
    const pendingTasks = jobs.filter((j) => j.status === "task_pending" && j.taskId != null);
    if (!pendingTasks.length) return;
    pollTimer = setTimeout(async () => {
      pollTimer = null;
      const current = jobs.filter((j) => j.status === "task_pending" && j.taskId != null);
      if (!current.length) return;
      await Promise.all(
        current.map(async (j) => {
          try {
            const t = await deps.getTask(j.taskId!);
            if (j.status !== "task_pending") return;
            if (t.status === "done") finishJob(j, true);
            else if (t.status === "failed") finishJob(j, false, t.error || "后台移动任务失败");
          } catch {
            // Keep polling on transient network errors
          }
        }),
      );
      if (jobs.some((j) => j.status === "task_pending")) schedulePoll();
    }, pollMs);
  };

  const pump = () => {
    const busyMounts = new Set<string>();
    for (const j of jobs) {
      if (j.status === "running") {
        const ms = mountOf(j.src);
        const md = mountOf(j.dst);
        if (ms) busyMounts.add(ms);
        if (md) busyMounts.add(md);
      }
    }

    let started = false;
    for (const j of jobs) {
      if (j.status !== "queued") continue;
      const ms = mountOf(j.src);
      const md = mountOf(j.dst);
      if ((ms && busyMounts.has(ms)) || (md && busyMounts.has(md))) continue;

      j.status = "running";
      if (ms) busyMounts.add(ms);
      if (md) busyMounts.add(md);
      started = true;

      deps
        .execMove(j.src, j.dst)
        .then((res) => {
          if (res && res.task_id != null) {
            j.status = "task_pending";
            j.taskId = res.task_id;
            emit();
            pump();
            schedulePoll();
          } else {
            finishJob(j, true);
          }
        })
        .catch((e) => {
          finishJob(j, false, formatError(e, j.dstDir));
        });
    }
    if (started) emit();
  };

  const enqueue = (paths: readonly string[], dstDir: string): MoveJob[] => {
    const check = validateDropTarget(paths, dstDir);
    if (!check.valid) return [];
    const normDstDir = normalizePath(dstDir);

    if (!hasPending() && !jobs.some((j) => j.status === "error")) {
      jobs = [];
    }

    const activeSrcs = new Set(jobs.filter((j) => isActiveMoveStatus(j.status)).map((j) => j.src));
    const added: MoveJob[] = [];
    for (const rawSrc of check.movablePaths) {
      const src = normalizePath(rawSrc);
      if (activeSrcs.has(src)) continue;
      activeSrcs.add(src);
      jobs = jobs.filter((j) => !(j.src === src && j.status === "error"));
      const name = pathBaseName(src);
      const job: MoveJob = {
        id: ++seq,
        src,
        dstDir: normDstDir,
        dst: pathJoin(normDstDir, name),
        name,
        status: "queued",
      };
      jobs.push(job);
      added.push(job);
    }

    if (!added.length) return [];
    waveActive = true;
    emit();
    pump();
    return added.map((j) => ({ ...j }));
  };

  const retry = (id: number) => {
    const j = jobs.find((x) => x.id === id);
    if (!j || j.status !== "error") return;
    j.status = "queued";
    j.error = undefined;
    j.taskId = undefined;
    j.doneAt = undefined;
    waveActive = true;
    emit();
    pump();
  };

  const retryFailed = () => {
    let any = false;
    for (const j of jobs) {
      if (j.status !== "error") continue;
      j.status = "queued";
      j.error = undefined;
      j.taskId = undefined;
      j.doneAt = undefined;
      any = true;
    }
    if (!any) return;
    waveActive = true;
    emit();
    pump();
  };

  const dismiss = (id: number) => {
    const j = jobs.find((x) => x.id === id);
    if (!j || isActiveMoveStatus(j.status)) return;
    jobs = jobs.filter((x) => x.id !== id);
    emit();
  };

  const dismissCompleted = () => {
    jobs = jobs.filter((j) => j.status !== "done");
    emit();
  };

  const dismissAll = () => {
    jobs = jobs.filter((j) => isActiveMoveStatus(j.status));
    emit();
  };

  const acknowledgeDone = (paths?: readonly string[]) => {
    let changed = false;
    if (paths) {
      for (const p of paths) {
        if (awaitingRefreshHidden.delete(p)) changed = true;
      }
    } else if (awaitingRefreshHidden.size > 0) {
      awaitingRefreshHidden.clear();
      changed = true;
    }
    if (changed) emit();
  };

  return {
    subscribe(fn) {
      subs.add(fn);
      return () => void subs.delete(fn);
    },
    getSnapshot: () => snapshot,
    onSettled(fn) {
      settledSubs.add(fn);
      return () => void settledSubs.delete(fn);
    },
    enqueue,
    retry,
    retryFailed,
    dismiss,
    dismissCompleted,
    dismissAll,
    acknowledgeDone,
    hasPending,
  };
}

