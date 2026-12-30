// Pure breadcrumb segmentation, URL generation, width-only middle-segment folding,
// and priority width allocation shared by folder view and open-file view (RHEA-932).
// Zero DOM/React/relative-module dependencies so Node native test runner & Vite both work directly.

function normalizePath(path: string): string {
  const trimmed = path.trim();
  if (!trimmed || trimmed === "/") return "/";
  const collapsed = ("/" + trimmed).replace(/\/+/g, "/").replace(/\/+$/, "");
  return collapsed || "/";
}

function parentDirOf(path: string): string {
  const p = normalizePath(path);
  if (p === "/") return "/";
  const idx = p.lastIndexOf("/");
  return idx <= 0 ? "/" : p.slice(0, idx);
}

export const DEFAULT_SEPARATOR_WIDTH = 12;
export const DEFAULT_ELLIPSIS_WIDTH = 22;
export const DEFAULT_LINK_CHROME_WIDTH = 10; // px-1 (8px) + subpixel safety
export const DEFAULT_FILE_CHROME_WIDTH = 46; // px-1 (8px) + icon (16px) + chevron (12px) + gaps (8px) + safety
export const DEFAULT_MAX_SEGMENT_WIDTH = 224;
export const MIN_VISIBLE_TEXT_PX = 48; // safely >= 36px requirement across Chromium/Firefox font metrics

export type BreadcrumbSegment = {
  label: string;
  /** Display label when rendered as a standalone root ("全部文件") vs prefix ("全部"). */
  displayLabel: string;
  path: string;
  href: string;
  isVirtualRoot: boolean;
  isMount: boolean;
  isCurrent: boolean;
};

export type FoldedBreadcrumb = {
  head: BreadcrumbSegment[];
  collapsed: BreadcrumbSegment[];
  tail: BreadcrumbSegment[];
};

export function encodeFilesHref(path: string): string {
  const norm = normalizePath(path);
  return "#/files" + (norm === "/" ? "" : norm.split("/").map(encodeURIComponent).join("/"));
}

/**
 * Builds clickable breadcrumb segments for any VFS directory path.
 * - Index 0 is always virtual root "/" ("全部", or "全部文件" when at root).
 * - Index 1 (when present) is the mount / drive segment.
 * - When `fileMode` is true, every folder segment (including the file's parent folder)
 *   has `isCurrent = false` because the active target is the file itself.
 */
export function buildBreadcrumbSegments(
  dirPath: string,
  opts?: { fileMode?: boolean },
): BreadcrumbSegment[] {
  const norm = normalizePath(dirPath);
  const parts = norm === "/" ? [] : norm.slice(1).split("/");
  const fileMode = !!opts?.fileMode;

  const out: BreadcrumbSegment[] = [
    {
      label: "全部",
      displayLabel: parts.length === 0 && !fileMode ? "全部文件" : "全部",
      path: "/",
      href: "#/files",
      isVirtualRoot: true,
      isMount: false,
      isCurrent: !fileMode && parts.length === 0,
    },
  ];

  parts.forEach((part, idx) => {
    const segPath = "/" + parts.slice(0, idx + 1).join("/");
    out.push({
      label: part,
      displayLabel: part,
      path: segPath,
      href: encodeFilesHref(segPath),
      isVirtualRoot: false,
      isMount: idx === 0,
      isCurrent: !fileMode && idx === parts.length - 1,
    });
  });

  return out;
}

/**
 * Folds middle breadcrumb segments into a collapsed list when `segments.length > maxVisible`.
 * Invariants:
 * - Virtual root ("全部") and the opening mount segment (index 1) ALWAYS stay in `head`.
 * - The last folder segment ALWAYS stays in `tail` (or `head` when unfolded).
 * - Only strictly intermediate segments (indices `2 .. tailStart - 1`) move into `collapsed`.
 */
export function foldBreadcrumbSegments(
  segments: readonly BreadcrumbSegment[],
  maxVisible: number,
): FoldedBreadcrumb {
  if (segments.length <= 3 || segments.length <= maxVisible) {
    return { head: [...segments], collapsed: [], tail: [] };
  }

  const effectiveMax = Math.max(3, Math.floor(maxVisible));
  const head = segments.slice(0, 2);
  const tailCount = Math.max(1, effectiveMax - head.length);
  const tailStart = Math.max(head.length, segments.length - tailCount);
  const collapsed = segments.slice(head.length, tailStart);
  const tail = segments.slice(tailStart);

  if (collapsed.length === 0) {
    return { head: [...segments], collapsed: [], tail: [] };
  }

  return { head, collapsed, tail };
}

/**
 * Heuristic pure text width (px) for CJK + Latin strings when canvas measurement is unavailable.
 */
export function estimateTextWidth(label: string): number {
  let px = 0;
  for (const ch of label) {
    const cp = ch.codePointAt(0) ?? 0;
    const isWide =
      (cp >= 0x2e80 && cp <= 0x9fff) ||
      (cp >= 0xac00 && cp <= 0xd7af) ||
      (cp >= 0xf900 && cp <= 0xfaff) ||
      (cp >= 0xff00 && cp <= 0xff60);
    px += isWide ? 14.5 : 8.5;
  }
  return Math.ceil(px);
}

/**
 * Heuristic segment box width (px) including horizontal padding, capped to `maxSegmentWidth`.
 */
export function estimateSegmentWidth(
  label: string,
  maxSegmentWidth = DEFAULT_MAX_SEGMENT_WIDTH,
): number {
  return Math.min(maxSegmentWidth, estimateTextWidth(label) + DEFAULT_LINK_CHROME_WIDTH);
}

export type ChooseMaxVisibleInput = {
  containerWidth: number;
  segmentWidths: readonly number[];
  reservedRightWidth?: number;
  separatorWidth?: number;
  ellipsisWidth?: number;
};

/**
 * Picks the largest `maxVisible` (>= 3) purely from available horizontal width.
 * - Whenever all segments fit within `containerWidth - reservedRightWidth`, shows every level unfolded.
 * - Only folds intermediate levels into "…" when the full path cannot fit, keeping as many
 *   trailing levels visible as available width permits (down to minimum 3: `[全部, mount, …, current]`).
 */
export function chooseBreadcrumbMaxVisible(input: ChooseMaxVisibleInput): number {
  const count = input.segmentWidths.length;
  if (count <= 3 || input.containerWidth <= 0) return count;

  const sepW = input.separatorWidth ?? DEFAULT_SEPARATOR_WIDTH;
  const ellW = input.ellipsisWidth ?? DEFAULT_ELLIPSIS_WIDTH;
  const reserved = Math.max(0, input.reservedRightWidth ?? 0);
  const avail = Math.max(0, input.containerWidth - reserved);

  const fullW =
    input.segmentWidths.reduce((sum, w) => sum + w, 0) + sepW * Math.max(0, count - 1);
  if (fullW <= avail) return count;

  for (let vis = count - 1; vis >= 3; vis--) {
    const tailCount = Math.max(1, vis - 2);
    const tailStart = Math.max(2, count - tailCount);
    const headW = input.segmentWidths[0] + input.segmentWidths[1];
    let tailW = 0;
    for (let i = tailStart; i < count; i++) tailW += input.segmentWidths[i];
    const tokenCount = 3 + (count - tailStart);
    const totalW = headW + ellW + tailW + sepW * Math.max(0, tokenCount - 1);
    if (totalW <= avail) return vis;
  }

  return 3;
}

export type BreadcrumbSlotRole = "root" | "mount" | "ellipsis" | "folder" | "currentFolder" | "file";

export type BreadcrumbSlotInput = {
  id: string;
  role: BreadcrumbSlotRole;
  /** Natural full width (px) including padding/icon chrome. */
  naturalWidth: number;
  /** Non-text fixed chrome inside this slot (px), e.g. link padding or file icon + chevron. */
  chromeWidth: number;
};

export type BreadcrumbSlotAllocation = {
  id: string;
  allocatedWidth: number;
  truncated: boolean;
};

/**
 * Allocates non-overlapping pixel widths to visible breadcrumb flex items when horizontal room is tight.
 * Trimming priority (ensures short mount/folder names stay 100% visible, and long names each keep >= 36px text):
 * 1. Trim `file` FIRST down to `chromeWidth + minFileTextPx` (52px text).
 * 2. Trim intermediate `folder` then `currentFolder` down to `chromeWidth + minFolderTextPx` (48px text).
 * 3. Trim `mount` down to `chromeWidth + minMountTextPx` (48px text).
 * 4. Extreme fallback: trim `file`, `folder`, `currentFolder`, `mount` down toward `chromeWidth + 16px`
 *    so items never overflow `<nav>` or overlap adjacent chevrons.
 */
export function allocateBreadcrumbWidths(input: {
  availWidth: number;
  items: readonly BreadcrumbSlotInput[];
  separatorWidth?: number;
  minFileTextPx?: number;
  minFolderTextPx?: number;
  minMountTextPx?: number;
}): BreadcrumbSlotAllocation[] {
  const sepW = input.separatorWidth ?? DEFAULT_SEPARATOR_WIDTH;
  const minFileText = input.minFileTextPx ?? 52;
  const minFolderText = input.minFolderTextPx ?? MIN_VISIBLE_TEXT_PX;
  const minMountText = input.minMountTextPx ?? MIN_VISIBLE_TEXT_PX;

  const widths = input.items.map((it) => Math.max(0, it.naturalWidth));
  if (input.availWidth <= 0 || input.items.length === 0) {
    return input.items.map((it, i) => ({
      id: it.id,
      allocatedWidth: widths[i],
      truncated: false,
    }));
  }

  const sepTotal = sepW * Math.max(0, input.items.length - 1);
  let excess = widths.reduce((sum, w) => sum + w, 0) + sepTotal - input.availWidth;

  const trimIndices = (indices: number[], floorFor: (it: BreadcrumbSlotInput) => number) => {
    if (excess <= 0 || indices.length === 0) return;
    // Trim widest slack items first so shorter siblings keep their full label intact.
    const candidates = indices
      .map((idx) => {
        const it = input.items[idx];
        const floor = Math.min(widths[idx], floorFor(it));
        return { idx, floor, slack: Math.max(0, widths[idx] - floor) };
      })
      .filter((c) => c.slack > 0);
    if (candidates.length === 0) return;

    const totalSlack = candidates.reduce((s, c) => s + c.slack, 0);
    if (totalSlack <= excess) {
      for (const c of candidates) {
        widths[c.idx] = c.floor;
      }
      excess -= totalSlack;
      return;
    }

    // Water-filling: shave from the largest widths down so siblings end up balanced and readable.
    let remaining = excess;
    const active = candidates.map((c) => ({ ...c, cur: widths[c.idx] }));
    for (let guard = 0; guard < 16 && remaining > 0.01; guard++) {
      const movable = active.filter((c) => c.cur - c.floor > 0.01);
      if (movable.length === 0) break;
      const share = remaining / movable.length;
      let taken = 0;
      for (const c of movable) {
        const cut = Math.min(share, c.cur - c.floor);
        c.cur -= cut;
        taken += cut;
      }
      remaining -= taken;
      if (taken < 0.01) break;
    }
    for (const c of active) {
      widths[c.idx] = c.cur;
    }
    excess = Math.max(0, remaining);
  };

  const byRole = (role: BreadcrumbSlotRole) =>
    input.items.map((it, idx) => (it.role === role ? idx : -1)).filter((i) => i >= 0);

  // Priority 1: trim file first
  trimIndices(byRole("file"), (it) => it.chromeWidth + minFileText);
  // Priority 2: trim intermediate folders, then current folder (protecting short names <= minFolderText)
  trimIndices(byRole("folder"), (it) => it.chromeWidth + minFolderText);
  trimIndices(byRole("currentFolder"), (it) => it.chromeWidth + minFolderText);
  // Priority 3: trim mount only if still needed (short mount like "115" has 0 slack and stays untouched!)
  trimIndices(byRole("mount"), (it) => it.chromeWidth + minMountText);
  // Priority 4: extreme fallback if viewport is extraordinarily tight
  trimIndices(
    [...byRole("file"), ...byRole("folder"), ...byRole("currentFolder"), ...byRole("mount")],
    (it) => it.chromeWidth + 16,
  );

  return input.items.map((it, i) => ({
    id: it.id,
    allocatedWidth: Math.floor(widths[i]),
    truncated: widths[i] < it.naturalWidth - 0.5,
  }));
}

export type MobileParentInfo = {
  parentPath: string;
  parentHref: string;
  parentLabel: string;
  currentLabel: string;
};

/** Computes mobile Row 1 back-to-parent link + current title for folder or file view. */
export function getMobileBreadcrumbInfo(
  dirPath: string,
  activeFileName?: string | null,
): MobileParentInfo | null {
  const norm = normalizePath(dirPath);
  if (activeFileName) {
    const dirLabel = norm === "/" ? "全部文件" : norm.slice(norm.lastIndexOf("/") + 1);
    return {
      parentPath: norm,
      parentHref: encodeFilesHref(norm),
      parentLabel: dirLabel,
      currentLabel: activeFileName,
    };
  }
  if (norm === "/") return null;
  const parentPath = parentDirOf(norm);
  const parentLabel = parentPath === "/" ? "全部文件" : parentPath.slice(parentPath.lastIndexOf("/") + 1);
  const currentLabel = norm.slice(norm.lastIndexOf("/") + 1);
  return {
    parentPath,
    parentHref: encodeFilesHref(parentPath),
    parentLabel,
    currentLabel,
  };
}
