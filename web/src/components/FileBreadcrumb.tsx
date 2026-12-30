// Shared single-source breadcrumb for both folder view and open-file view (RHEA-932).
// Lives in Row 1 (the top bar), supports full-path click navigation, drag-to-crumb drop
// targets, width-only keyboard-accessible "…" folding, priority-based width allocation
// (file trims first, keeping opening mount & current folder visible with zero overlap),
// and compact mobile back-to-parent.
import { Fragment, useEffect, useLayoutEffect, useMemo, useRef, useState, type MouseEvent as RMouseEvent, type ReactNode } from "react";
import { ChevronLeft, ChevronRight } from "lucide-react";
import {
  allocateBreadcrumbWidths,
  buildBreadcrumbSegments,
  chooseBreadcrumbMaxVisible,
  DEFAULT_ELLIPSIS_WIDTH,
  DEFAULT_FILE_CHROME_WIDTH,
  DEFAULT_LINK_CHROME_WIDTH,
  DEFAULT_SEPARATOR_WIDTH,
  estimateTextWidth,
  foldBreadcrumbSegments,
  getMobileBreadcrumbInfo,
  type BreadcrumbSegment,
  type BreadcrumbSlotInput,
} from "../lib/breadcrumb";
import { go } from "../lib/router";
import { cx } from "../lib/util";
import { Menu, MenuItem } from "../ui/ui";
import { FolderIcon } from "./FileIcon";

let measureCanvasCtx: CanvasRenderingContext2D | null | undefined;

function measureLabelTextWidth(label: string, bold = false): number {
  if (typeof document === "undefined") return estimateTextWidth(label);
  if (measureCanvasCtx === undefined) {
    try {
      measureCanvasCtx = document.createElement("canvas").getContext("2d");
    } catch {
      measureCanvasCtx = null;
    }
  }
  if (!measureCanvasCtx) return estimateTextWidth(label);
  measureCanvasCtx.font = `${bold ? 600 : 400} 14px system-ui, -apple-system, BlinkMacSystemFont, "PingFang SC", "Noto Sans SC", sans-serif`;
  // +2px safety for cross-engine (Chromium vs Firefox) glyph metric rounding
  return Math.ceil(measureCanvasCtx.measureText(label).width) + 2;
}

function measureSegmentNaturalWidth(label: string, bold = false): number {
  return measureLabelTextWidth(label, bold) + DEFAULT_LINK_CHROME_WIDTH;
}

function isPlainLeftClick(e: RMouseEvent): boolean {
  return e.button === 0 && !e.metaKey && !e.ctrlKey && !e.shiftKey && !e.altKey;
}

function useIsMobileViewport(): boolean {
  const [mobile, setMobile] = useState(() =>
    typeof window !== "undefined" && typeof window.matchMedia === "function"
      ? window.matchMedia("(max-width: 639px)").matches
      : false,
  );
  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
    const mq = window.matchMedia("(max-width: 639px)");
    const onChange = () => setMobile(mq.matches);
    onChange();
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, []);
  return mobile;
}

export function FileBreadcrumb({
  dirPath,
  dropCrumb,
  fileMode = false,
  fileName,
  fileTrailing,
  meta,
  mobileMeta,
  onNavigateFolder,
}: {
  dirPath: string;
  dropCrumb?: string | null;
  fileMode?: boolean;
  fileName?: string | null;
  /** File switcher menu rendered at the end of the breadcrumb when viewing an open file. */
  fileTrailing?: ReactNode;
  /** Trailing metadata on desktop/tablet (e.g. item count "128 项" or file size & modified time). */
  meta?: ReactNode;
  /** Optional metadata on mobile root ("全部文件"). */
  mobileMeta?: ReactNode;
  /** Called on plain click / keyboard selection of any folder crumb (e.g. to deactivate active file tab). */
  onNavigateFolder?: (targetPath: string) => void;
}) {
  const wrapRef = useRef<HTMLDivElement>(null);
  const metaRef = useRef<HTMLDivElement>(null);
  const [containerWidth, setContainerWidth] = useState(0);
  const [metaWidth, setMetaWidth] = useState(0);
  const isMobile = useIsMobileViewport();

  useLayoutEffect(() => {
    const el = wrapRef.current;
    if (!el) return;
    const sync = () => {
      const w = el.clientWidth;
      setContainerWidth((prev) => (Math.abs(prev - w) >= 1 ? w : prev));
      const mw = metaRef.current ? Math.ceil(metaRef.current.getBoundingClientRect().width) : 0;
      setMetaWidth((prev) => (Math.abs(prev - mw) >= 1 ? mw : prev));
    };
    sync();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(sync);
    ro.observe(el);
    if (metaRef.current) ro.observe(metaRef.current);
    return () => ro.disconnect();
  }, [isMobile, !!meta]); // eslint-disable-line react-hooks/exhaustive-deps

  const segments = useMemo(
    () => buildBreadcrumbSegments(dirPath, { fileMode }),
    [dirPath, fileMode],
  );

  const segmentWidths = useMemo(
    () => segments.map((seg) => measureSegmentNaturalWidth(seg.displayLabel, seg.isCurrent)),
    [segments],
  );

  const fileNaturalWidth = useMemo(() => {
    if (!fileMode || !fileName) return 0;
    return measureLabelTextWidth(fileName, true) + DEFAULT_FILE_CHROME_WIDTH;
  }, [fileMode, fileName]);

  // Budget reserved for metadata + file switcher during the middle-folder folding decision.
  // Reserves enough room for a readable filename (up to natural width, min ~150px when long)
  // so intermediate folders fold into "…" before squeezing the active filename or current folder.
  const reservedRightWidth = useMemo(() => {
    let reserved = metaWidth > 0 ? metaWidth + 10 : 0;
    if (fileMode && fileName) {
      const fileFoldBudget = Math.min(fileNaturalWidth, DEFAULT_FILE_CHROME_WIDTH + 120);
      reserved += fileFoldBudget + DEFAULT_SEPARATOR_WIDTH;
    }
    return reserved;
  }, [metaWidth, fileMode, fileName, fileNaturalWidth]);

  const maxVisible = useMemo(
    () =>
      chooseBreadcrumbMaxVisible({
        containerWidth,
        segmentWidths,
        reservedRightWidth,
      }),
    [containerWidth, segmentWidths, reservedRightWidth],
  );

  const folded = useMemo(
    () => foldBreadcrumbSegments(segments, maxVisible),
    [segments, maxVisible],
  );

  // Exact priority width allocation for every visible flex item inside `<nav>`.
  // Guarantees: file trims first -> long folders next -> mount last; short names stay 100% intact.
  const allocationMap = useMemo(() => {
    const map = new Map<string, { allocatedWidth: number; truncated: boolean }>();
    if (containerWidth <= 0) return map;

    const availNavWidth = Math.max(0, containerWidth - (metaWidth > 0 ? metaWidth + 8 : 0) - 4);
    const lastSegPath = segments[segments.length - 1]?.path;
    const slotInputs: BreadcrumbSlotInput[] = [];

    const pushSeg = (seg: BreadcrumbSegment) => {
      const idx = segments.findIndex((s) => s.path === seg.path);
      const naturalWidth = idx >= 0 ? segmentWidths[idx] : measureSegmentNaturalWidth(seg.displayLabel, seg.isCurrent);
      const role = seg.isVirtualRoot
        ? "root"
        : seg.isMount
          ? "mount"
          : seg.path === lastSegPath
            ? "currentFolder"
            : "folder";
      slotInputs.push({
        id: seg.path,
        role,
        naturalWidth,
        chromeWidth: DEFAULT_LINK_CHROME_WIDTH,
      });
    };

    folded.head.forEach(pushSeg);
    if (folded.collapsed.length > 0) {
      slotInputs.push({
        id: "__ellipsis__",
        role: "ellipsis",
        naturalWidth: DEFAULT_ELLIPSIS_WIDTH,
        chromeWidth: DEFAULT_ELLIPSIS_WIDTH,
      });
    }
    folded.tail.forEach(pushSeg);
    if (fileMode && fileName) {
      slotInputs.push({
        id: "__file__",
        role: "file",
        naturalWidth: fileNaturalWidth,
        chromeWidth: DEFAULT_FILE_CHROME_WIDTH,
      });
    }

    const allocated = allocateBreadcrumbWidths({
      availWidth: availNavWidth,
      items: slotInputs,
    });
    for (const a of allocated) {
      map.set(a.id, { allocatedWidth: a.allocatedWidth, truncated: a.truncated });
    }
    return map;
  }, [containerWidth, metaWidth, segments, segmentWidths, folded, fileMode, fileName, fileNaturalWidth]);

  const mobileInfo = useMemo(
    () => getMobileBreadcrumbInfo(dirPath, fileMode ? fileName : null),
    [dirPath, fileMode, fileName],
  );

  const handleAnchorClick = (e: RMouseEvent, seg: BreadcrumbSegment) => {
    if (!isPlainLeftClick(e)) return;
    onNavigateFolder?.(seg.path);
  };

  const handleCollapsedSelect = (seg: BreadcrumbSegment) => {
    onNavigateFolder?.(seg.path);
    go(seg.href);
  };

  const handleMobileBackClick = (e: RMouseEvent, targetPath: string) => {
    if (!isPlainLeftClick(e)) return;
    onNavigateFolder?.(targetPath);
  };

  useEffect(() => {
    const fonts = document.fonts;
    if (!fonts?.ready) return;
    let alive = true;
    fonts.ready.then(() => {
      if (!alive || !wrapRef.current) return;
      setContainerWidth(wrapRef.current.clientWidth);
      if (metaRef.current) setMetaWidth(Math.ceil(metaRef.current.getBoundingClientRect().width));
    });
    return () => {
      alive = false;
    };
  }, []);

  const renderLink = (seg: BreadcrumbSegment) => {
    const activeDrop = dropCrumb === seg.path;
    const alloc = allocationMap.get(seg.path);
    const keepIntact = seg.isVirtualRoot || (alloc ? !alloc.truncated : false);
    const style =
      alloc && alloc.truncated && !seg.isVirtualRoot
        ? { maxWidth: `${alloc.allocatedWidth}px` }
        : undefined;
    return (
      <a
        href={seg.href}
        title={seg.displayLabel}
        aria-current={seg.isCurrent ? "page" : undefined}
        data-drop-crumb={seg.path}
        data-virtual-root={seg.isVirtualRoot ? "true" : undefined}
        data-drop-active={activeDrop ? "true" : undefined}
        onClick={(e) => handleAnchorClick(e, seg)}
        style={style}
        className={cx(
          "block rounded-md px-1 py-1 leading-normal transition-colors hover:bg-hover",
          keepIntact
            ? "shrink-0 whitespace-nowrap"
            : "min-w-0 shrink truncate",
          seg.isCurrent ? "font-semibold text-fg" : "text-muted hover:text-fg",
          activeDrop && "drop-crumb",
        )}
      >
        {seg.displayLabel}
      </a>
    );
  };

  const fileAlloc = allocationMap.get("__file__");
  const fileWrapperStyle =
    fileAlloc && fileAlloc.truncated
      ? { maxWidth: `${fileAlloc.allocatedWidth}px` }
      : undefined;

  return (
    <div ref={wrapRef} data-files-breadcrumb-wrap="" className="flex min-w-0 flex-1 items-center overflow-hidden">
      {isMobile ? (
        /* Mobile compact path: parent back link + current folder / file switcher */
        <nav aria-label={fileMode ? "文件路径" : "路径"} data-files-breadcrumb-mobile="" className="flex min-w-0 flex-1 items-center gap-0.5 overflow-hidden">
          {mobileInfo ? (
            <>
              <a
                href={mobileInfo.parentHref}
                data-mobile-parent=""
                data-drop-crumb={mobileInfo.parentPath}
                data-drop-active={dropCrumb === mobileInfo.parentPath ? "true" : undefined}
                aria-label={`返回上级：${mobileInfo.parentLabel}`}
                title={`返回上级：${mobileInfo.parentLabel}`}
                onClick={(e) => handleMobileBackClick(e, mobileInfo.parentPath)}
                className={cx(
                  "inline-flex size-7 shrink-0 items-center justify-center rounded-lg text-muted transition-colors hover:bg-hover hover:text-fg",
                  dropCrumb === mobileInfo.parentPath && "drop-crumb",
                )}
              >
                <ChevronLeft className="size-4" />
              </a>
              {fileMode && fileTrailing ? (
                <div className="min-w-0 flex-1 overflow-hidden">{fileTrailing}</div>
              ) : (
                <span
                  title={mobileInfo.currentLabel}
                  aria-current="page"
                  data-drop-crumb={dirPath}
                  data-mobile-current-name=""
                  className="min-w-0 flex-1 truncate text-[15px] font-semibold tracking-tight text-fg"
                >
                  {mobileInfo.currentLabel}
                </span>
              )}
            </>
          ) : (
            <div className="flex min-w-0 flex-1 items-center gap-1.5 overflow-hidden">
              <span
                data-drop-crumb="/"
                data-virtual-root="true"
                aria-current="page"
                className="min-w-0 truncate text-[15px] font-semibold tracking-tight text-fg"
              >
                全部文件
              </span>
              {mobileMeta}
            </div>
          )}
        </nav>
      ) : (
        /* Desktop & tablet full / width-folded path with priority width allocation */
        <div className="flex min-w-0 flex-1 items-center gap-1.5 overflow-hidden">
          <nav aria-label={fileMode ? "文件路径" : "路径"} data-files-breadcrumb="" className="flex min-w-0 shrink items-center gap-0 overflow-hidden text-sm">
            {folded.head.map((seg, idx) => (
              <Fragment key={seg.path}>
                {idx > 0 && <ChevronRight className="size-3 shrink-0 text-faint" aria-hidden="true" />}
                {renderLink(seg)}
              </Fragment>
            ))}

            {folded.collapsed.length > 0 && (
              <>
                <ChevronRight className="size-3 shrink-0 text-faint" aria-hidden="true" />
                <Menu
                  align="left"
                  label="中间路径"
                  className="relative shrink-0"
                  trigger={(toggle, { open, menuId }) => (
                    <button
                      type="button"
                      onClick={toggle}
                      aria-label={`展开 ${folded.collapsed.length} 级中间路径`}
                      aria-haspopup="menu"
                      aria-expanded={open}
                      aria-controls={open ? menuId : undefined}
                      title={folded.collapsed.map((c) => c.label).join(" / ")}
                      data-crumb-ellipsis=""
                      className={cx(
                        "inline-flex h-7 shrink-0 items-center justify-center rounded-md px-1 text-sm font-medium text-muted transition-colors hover:bg-hover hover:text-fg",
                        open && "bg-hover text-fg",
                      )}
                    >
                      …
                    </button>
                  )}
                >
                  {(close) => (
                    <div data-crumb-ellipsis-menu="">
                      {folded.collapsed.map((seg) => (
                        <MenuItem
                          key={seg.path}
                          icon={<FolderIcon size={15} />}
                          onClick={() => {
                            close();
                            handleCollapsedSelect(seg);
                          }}
                        >
                          <span className="block max-w-64 truncate" title={seg.label}>
                            {seg.label}
                          </span>
                        </MenuItem>
                      ))}
                    </div>
                  )}
                </Menu>
              </>
            )}

            {folded.tail.map((seg) => (
              <Fragment key={seg.path}>
                <ChevronRight className="size-3 shrink-0 text-faint" aria-hidden="true" />
                {renderLink(seg)}
              </Fragment>
            ))}

            {fileMode && fileTrailing && (
              <>
                <ChevronRight className="size-3 shrink-0 text-faint" aria-hidden="true" />
                <div
                  style={fileWrapperStyle}
                  className={cx(
                    "min-w-0 overflow-hidden",
                    fileAlloc && !fileAlloc.truncated ? "shrink-0" : "shrink",
                  )}
                >
                  {fileTrailing}
                </div>
              </>
            )}
          </nav>

          {meta && (
            <div ref={metaRef} className="shrink-0">
              {meta}
            </div>
          )}
        </div>
      )}
    </div>
  );
}
