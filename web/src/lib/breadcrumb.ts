// Pure breadcrumb segmentation, URL generation, and width-aware middle-segment
// folding shared by folder view and open-file view (RHEA-932).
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

export const DEFAULT_MAX_UNFOLDED_FOLDER = 5;
export const DEFAULT_MAX_UNFOLDED_FILE = 4;
export const DEFAULT_SEPARATOR_WIDTH = 18;
export const DEFAULT_ELLIPSIS_WIDTH = 34;
export const DEFAULT_MAX_SEGMENT_WIDTH = 220;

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
 * Heuristic text width (px) for CJK + Latin strings when canvas measurement is unavailable
 * (e.g. unit tests). Capped to `maxSegmentWidth` to match CSS truncation bounds.
 */
export function estimateSegmentWidth(
  label: string,
  maxSegmentWidth = DEFAULT_MAX_SEGMENT_WIDTH,
): number {
  let px = 18; // horizontal padding + breathing room
  for (const ch of label) {
    const cp = ch.codePointAt(0) ?? 0;
    const isWide =
      (cp >= 0x2e80 && cp <= 0x9fff) ||
      (cp >= 0xac00 && cp <= 0xd7af) ||
      (cp >= 0xf900 && cp <= 0xfaff) ||
      (cp >= 0xff00 && cp <= 0xff60);
    px += isWide ? 14 : 8.2;
  }
  return Math.min(maxSegmentWidth, Math.ceil(px));
}

export type ChooseMaxVisibleInput = {
  containerWidth: number;
  segmentWidths: readonly number[];
  reservedRightWidth?: number;
  fileMode?: boolean;
  maxUnfolded?: number;
  separatorWidth?: number;
  ellipsisWidth?: number;
};

/**
 * Picks the largest `maxVisible` (>= 3) that fits within `containerWidth - reservedRightWidth`.
 * Deep paths beyond `maxUnfolded` always start folded (putting middle levels into the "…" menu),
 * and shrink further down to 3 (`[全部, mount, …, current]`) whenever available width is tight.
 */
export function chooseBreadcrumbMaxVisible(input: ChooseMaxVisibleInput): number {
  const count = input.segmentWidths.length;
  if (count <= 3) return count;

  const sepW = input.separatorWidth ?? DEFAULT_SEPARATOR_WIDTH;
  const ellW = input.ellipsisWidth ?? DEFAULT_ELLIPSIS_WIDTH;
  const reserved = Math.max(0, input.reservedRightWidth ?? 0);
  const avail = Math.max(0, input.containerWidth - reserved);
  const maxUnfolded =
    input.maxUnfolded ??
    (input.fileMode ? DEFAULT_MAX_UNFOLDED_FILE : DEFAULT_MAX_UNFOLDED_FOLDER);

  // If shallow enough to stay unfolded, check whether all segments fit without "…".
  if (count <= maxUnfolded) {
    const fullW =
      input.segmentWidths.reduce((sum, w) => sum + w, 0) + sepW * Math.max(0, count - 1);
    if (avail <= 0 || fullW <= avail) return count;
  }

  // Otherwise try folded counts from high to low, keeping head(2) + "…" + tail(k - 2).
  const upper = Math.min(count - 1, Math.max(3, maxUnfolded));
  for (let vis = upper; vis >= 3; vis--) {
    const tailCount = Math.max(1, vis - 2);
    const tailStart = Math.max(2, count - tailCount);
    const headW = input.segmentWidths[0] + input.segmentWidths[1];
    let tailW = 0;
    for (let i = tailStart; i < count; i++) tailW += input.segmentWidths[i];
    // Visible tokens = head(2) + ellipsis(1) + tail(count - tailStart)
    const tokenCount = 3 + (count - tailStart);
    const totalW = headW + ellW + tailW + sepW * Math.max(0, tokenCount - 1);
    if (totalW <= avail) return vis;
  }

  return 3;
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
