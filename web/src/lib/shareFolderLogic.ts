// Pure logic for the session-scoped Share Folder: deduplication, duplicate filename
// detection, file mutation sync (delete / move / rename), and viewport-safe drag target
// positioning. Zero DOM/React/relative imports so Node's native test runner executes it directly.

export type ShareFolderItem = {
  path: string;
  name: string;
  is_dir: boolean;
  size: number;
  modified_unix?: number | null;
  mount_kind?: string | null;
};

export type DuplicateNameGroup = {
  name: string;
  paths: string[];
};

export type ShareFolderAddResult = {
  next: ShareFolderItem[];
  added: ShareFolderItem[];
  skipped: ShareFolderItem[];
};

export type ShareFolderSpot = {
  x: number;
  y: number;
  side: "left" | "below" | "above";
};

export const SHARE_FOLDER_GAP_PX = 64;
export const SHARE_FOLDER_PAD_X = 76;
export const SHARE_FOLDER_PAD_TOP = 64;
export const SHARE_FOLDER_PAD_BOTTOM = 112;
export const SHARE_FOLDER_MIN_PAIR_DIST = 148;
export const SHARE_FOLDER_HIT_RADIUS = 50;

function normPath(path: string): string {
  const trimmed = path.trim();
  if (!trimmed || trimmed === "/") return "/";
  const collapsed = ("/" + trimmed).replace(/\/+/g, "/").replace(/\/+$/, "");
  return collapsed || "/";
}

function baseNameOf(path: string): string {
  const p = normPath(path);
  if (p === "/") return "/";
  const idx = p.lastIndexOf("/");
  return idx >= 0 ? p.slice(idx + 1) : p;
}

function parentDirOf(path: string): string {
  const p = normPath(path);
  if (p === "/") return "/";
  const idx = p.lastIndexOf("/");
  return idx <= 0 ? "/" : p.slice(0, idx);
}

function joinPathOf(dir: string, name: string): string {
  const d = normPath(dir);
  const n = name.replace(/^\/+/, "");
  return d === "/" ? `/${n}` : `${d}/${n}`;
}

function isSameOrDesc(ancestor: string, candidate: string): boolean {
  const a = normPath(ancestor);
  const c = normPath(candidate);
  if (a === c || a === "/") return true;
  return c.startsWith(a + "/");
}

function canonicalItem(item: ShareFolderItem): ShareFolderItem {
  const norm = normPath(item.path);
  return {
    ...item,
    path: norm,
    name: item.name || baseNameOf(norm),
  };
}

/**
 * Appends items into the share folder while preventing duplicate paths.
 * Preserves existing order and returns which items were added vs skipped.
 */
export function addShareFolderItems(
  current: readonly ShareFolderItem[],
  incoming: readonly ShareFolderItem[],
): ShareFolderAddResult {
  const seen = new Set(current.map((i) => normPath(i.path)));
  const added: ShareFolderItem[] = [];
  const skipped: ShareFolderItem[] = [];
  const next = current.map(canonicalItem);

  for (const raw of incoming) {
    const item = canonicalItem(raw);
    if (seen.has(item.path)) {
      skipped.push(item);
      continue;
    }
    seen.add(item.path);
    added.push(item);
    next.push(item);
  }
  return { next, added, skipped };
}

/** Removes one item by path from the share folder. */
export function removeShareFolderItem(
  current: readonly ShareFolderItem[],
  path: string,
): ShareFolderItem[] {
  const target = normPath(path);
  return current.filter((i) => normPath(i.path) !== target);
}

/**
 * Finds groups of items sharing the same basename (which `POST /api/shares` rejects
 * with `duplicate item name`). Preserves first-seen order.
 */
export function findDuplicateNames(
  items: readonly Pick<ShareFolderItem, "path" | "name">[],
): DuplicateNameGroup[] {
  const map = new Map<string, string[]>();
  for (const item of items) {
    const norm = normPath(item.path);
    const name = item.name || baseNameOf(norm);
    const list = map.get(name);
    if (list) list.push(norm);
    else map.set(name, [norm]);
  }
  const out: DuplicateNameGroup[] = [];
  for (const [name, paths] of map) {
    if (paths.length > 1) out.push({ name, paths });
  }
  return out;
}

/** Formats a concise Chinese warning naming every conflicting file/folder. */
export function formatDuplicateNamesMessage(groups: readonly DuplicateNameGroup[]): string {
  if (!groups.length) return "";
  const parts = groups.map((g) => `「${g.name}」（${g.paths.join("、")}）`);
  return `存在同名文件或文件夹，无法生成同一个分享链接：${parts.join("；")}。请先移除重复项或重命名。`;
}

/** Removes deleted paths (and any collected descendants of deleted folders). */
export function syncShareFolderOnDelete(
  current: readonly ShareFolderItem[],
  deletedPaths: readonly string[],
): ShareFolderItem[] {
  if (!current.length || !deletedPaths.length) return [...current];
  const dels = deletedPaths.map(normPath);
  return current.filter((item) => {
    const p = normPath(item.path);
    return !dels.some((d) => isSameOrDesc(d, p));
  });
}

/** Rewrites paths of moved items (and collected descendants of moved folders). */
export function syncShareFolderOnMove(
  current: readonly ShareFolderItem[],
  srcPath: string,
  dstPath: string,
): ShareFolderItem[] {
  if (!current.length) return [];
  const src = normPath(srcPath);
  const dst = normPath(dstPath);
  if (src === dst) return [...current];

  const seen = new Set<string>();
  const next: ShareFolderItem[] = [];
  for (const item of current) {
    const p = normPath(item.path);
    let updated: ShareFolderItem = item;
    if (p === src) {
      updated = { ...item, path: dst, name: baseNameOf(dst) };
    } else if (p.startsWith(src + "/")) {
      const nextPath = dst + p.slice(src.length);
      updated = { ...item, path: nextPath, name: baseNameOf(nextPath) };
    }
    if (!seen.has(updated.path)) {
      seen.add(updated.path);
      next.push(updated);
    }
  }
  return next;
}

/** Rewrites paths when an item or an ancestor folder is renamed. */
export function syncShareFolderOnRename(
  current: readonly ShareFolderItem[],
  oldPath: string,
  newName: string,
): ShareFolderItem[] {
  const oldNorm = normPath(oldPath);
  const nextPath = joinPathOf(parentDirOf(oldNorm), newName.trim());
  return syncShareFolderOnMove(current, oldNorm, nextPath);
}

/**
 * Computes a viewport-safe fixed spot for the drag-time Share Folder target (normally to
 * the left of the grabbed item, mirroring TrashBin on the right). Automatically repositions
 * above/below when near the left viewport edge or on narrow windows so it never clips or
 * overlaps the trash bin, grabbed element, upload queue, or bottom toolbar.
 */
export function computeShareFolderSpot(
  home: { left: number; right: number; top: number; bottom: number; width: number; height: number },
  trashSpot: { x: number; y: number } | null,
  viewportWidth: number,
  viewportHeight: number,
  opts?: {
    gap?: number;
    padX?: number;
    padTop?: number;
    padBottom?: number;
    minPairDist?: number;
  },
): ShareFolderSpot {
  const gap = opts?.gap ?? SHARE_FOLDER_GAP_PX;
  const padX = Math.min(opts?.padX ?? SHARE_FOLDER_PAD_X, viewportWidth / 2);
  const padTop = Math.min(opts?.padTop ?? SHARE_FOLDER_PAD_TOP, viewportHeight / 2);
  const padBottom = Math.min(opts?.padBottom ?? SHARE_FOLDER_PAD_BOTTOM, viewportHeight / 2);
  const minPairDist = opts?.minPairDist ?? SHARE_FOLDER_MIN_PAIR_DIST;

  const minX = padX;
  const maxX = Math.max(minX, viewportWidth - padX);
  const minY = padTop;
  const maxY = Math.max(minY, viewportHeight - padBottom);
  const clampX = (x: number) => Math.min(Math.max(x, minX), maxX);
  const clampY = (y: number) => Math.min(Math.max(y, minY), maxY);
  const farFromTrash = (x: number, y: number) =>
    !trashSpot || Math.hypot(x - trashSpot.x, y - trashSpot.y) >= minPairDist;

  const midY = clampY(home.top + home.height / 2);

  // 1. Preferred: to the left of the grabbed item, aligned vertically.
  const idealLeftX = home.left - gap;
  if (idealLeftX >= minX && farFromTrash(idealLeftX, midY)) {
    return { x: idealLeftX, y: midY, side: "left" };
  }

  // If there is still room to the left edge without overlapping the grabbed item's body.
  if (home.left >= minX + 36 && farFromTrash(minX, midY)) {
    return { x: minX, y: midY, side: "left" };
  }

  // 2. Auto-adjust below or above the grabbed item (shifted left away from trashSpot).
  const altBaseX = clampX(
    trashSpot ? Math.min(home.left + 44, trashSpot.x - minPairDist) : home.left + 44,
  );
  const belowY = home.bottom + 72;
  const aboveY = home.top - 72;

  const candidates: ShareFolderSpot[] = [];
  if (belowY <= maxY) candidates.push({ x: altBaseX, y: belowY, side: "below" });
  if (aboveY >= minY) candidates.push({ x: altBaseX, y: aboveY, side: "above" });
  candidates.push({ x: minX, y: clampY(belowY), side: "below" });
  candidates.push({ x: minX, y: clampY(aboveY), side: "above" });

  for (const c of candidates) {
    if (farFromTrash(c.x, c.y)) return c;
  }

  // 3. Last resort on ultra-narrow viewports: separate vertically from trashSpot.
  const safeX = minX;
  const trashY = trashSpot?.y ?? midY;
  const pickBelow = maxY - trashY >= trashY - minY;
  const safeY = pickBelow
    ? clampY(trashY + minPairDist)
    : clampY(trashY - minPairDist);
  return { x: safeX, y: safeY, side: pickBelow ? "below" : "above" };
}
