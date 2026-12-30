// Shared single-source breadcrumb for both folder view and open-file view (RHEA-932).
// Lives in Row 1 (the top bar), supports full-path click navigation, drag-to-crumb drop
// targets, keyboard-accessible middle-segment "…" folding, and compact mobile back-to-parent.
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type MouseEvent as RMouseEvent, type ReactNode } from "react";
import { ChevronLeft, ChevronRight } from "lucide-react";
import {
  buildBreadcrumbSegments,
  chooseBreadcrumbMaxVisible,
  DEFAULT_MAX_SEGMENT_WIDTH,
  estimateSegmentWidth,
  foldBreadcrumbSegments,
  getMobileBreadcrumbInfo,
  type BreadcrumbSegment,
} from "../lib/breadcrumb";
import { go } from "../lib/router";
import { cx } from "../lib/util";
import { Menu, MenuItem } from "../ui/ui";
import { FolderIcon } from "./FileIcon";

let measureCanvasCtx: CanvasRenderingContext2D | null | undefined;

function measureSegmentWidth(label: string, bold = false): number {
  if (typeof document === "undefined") return estimateSegmentWidth(label);
  if (measureCanvasCtx === undefined) {
    try {
      measureCanvasCtx = document.createElement("canvas").getContext("2d");
    } catch {
      measureCanvasCtx = null;
    }
  }
  if (!measureCanvasCtx) return estimateSegmentWidth(label);
  measureCanvasCtx.font = `${bold ? 600 : 400} 14px system-ui, -apple-system, BlinkMacSystemFont, "PingFang SC", "Noto Sans SC", sans-serif`;
  const textW = measureCanvasCtx.measureText(label).width;
  return Math.min(DEFAULT_MAX_SEGMENT_WIDTH, Math.ceil(textW) + 18);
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
  reservedRightWidth = 0,
  onNavigateFolder,
}: {
  dirPath: string;
  dropCrumb?: string | null;
  fileMode?: boolean;
  fileName?: string | null;
  /** File switcher menu rendered at the end of the breadcrumb when viewing an open file. */
  fileTrailing?: ReactNode;
  /** Trailing metadata on desktop (e.g. item count "128 项" or file size & modified time). */
  meta?: ReactNode;
  /** Optional metadata on mobile root ("全部文件"). */
  mobileMeta?: ReactNode;
  /** Estimated width (px) of non-folder trailing content (file switcher + metadata) for folding budget. */
  reservedRightWidth?: number;
  /** Called on plain click / keyboard selection of any folder crumb (e.g. to deactivate active file tab). */
  onNavigateFolder?: (targetPath: string) => void;
}) {
  const wrapRef = useRef<HTMLDivElement>(null);
  const [containerWidth, setContainerWidth] = useState(0);
  const isMobile = useIsMobileViewport();

  useLayoutEffect(() => {
    const el = wrapRef.current;
    if (!el) return;
    const sync = () => {
      const w = el.clientWidth;
      setContainerWidth((prev) => (Math.abs(prev - w) >= 2 ? w : prev));
    };
    sync();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(sync);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const segments = useMemo(
    () => buildBreadcrumbSegments(dirPath, { fileMode }),
    [dirPath, fileMode],
  );

  const segmentWidths = useMemo(
    () => segments.map((seg) => measureSegmentWidth(seg.displayLabel, seg.isCurrent)),
    [segments],
  );

  const maxVisible = useMemo(
    () =>
      chooseBreadcrumbMaxVisible({
        containerWidth,
        segmentWidths,
        reservedRightWidth,
        fileMode,
      }),
    [containerWidth, segmentWidths, reservedRightWidth, fileMode],
  );

  const folded = useMemo(
    () => foldBreadcrumbSegments(segments, maxVisible),
    [segments, maxVisible],
  );

  const mobileInfo = useMemo(
    () => getMobileBreadcrumbInfo(dirPath, fileMode ? fileName : null),
    [dirPath, fileMode, fileName],
  );

  // Close-safe navigation handler for native <a> links (preserves browser history & Ctrl/Cmd+Click).
  const handleAnchorClick = (e: RMouseEvent, seg: BreadcrumbSegment) => {
    if (!isPlainLeftClick(e)) return;
    onNavigateFolder?.(seg.path);
  };

  // Close-safe navigation handler for collapsed "…" menu items.
  const handleCollapsedSelect = (seg: BreadcrumbSegment) => {
    onNavigateFolder?.(seg.path);
    go(seg.href);
  };

  // Keep mobile back link consistent with desktop clicks.
  const handleMobileBackClick = (e: RMouseEvent, targetPath: string) => {
    if (!isPlainLeftClick(e)) return;
    onNavigateFolder?.(targetPath);
  };

  // Trigger a re-measure after fonts settle so initial CJK/Latin widths are exact.
  useEffect(() => {
    const fonts = document.fonts;
    if (!fonts?.ready) return;
    let alive = true;
    fonts.ready.then(() => {
      if (!alive || !wrapRef.current) return;
      setContainerWidth(wrapRef.current.clientWidth);
    });
    return () => {
      alive = false;
    };
  }, []);

  const renderLink = (seg: BreadcrumbSegment) => {
    const activeDrop = dropCrumb === seg.path;
    return (
      <a
        href={seg.href}
        title={seg.displayLabel}
        aria-current={seg.isCurrent ? "page" : undefined}
        data-drop-crumb={seg.path}
        data-virtual-root={seg.isVirtualRoot ? "true" : undefined}
        data-drop-active={activeDrop ? "true" : undefined}
        onClick={(e) => handleAnchorClick(e, seg)}
        className={cx(
          "rounded-md px-1.5 py-1 leading-normal transition-colors hover:bg-hover",
          seg.isVirtualRoot
            ? "shrink-0"
            : seg.isCurrent
              ? "min-w-12 max-w-[14rem] shrink truncate lg:max-w-[18rem]"
              : seg.isMount
                ? "min-w-10 max-w-[10rem] shrink truncate lg:max-w-[14rem]"
                : "min-w-10 max-w-[11rem] shrink truncate lg:max-w-[14rem]",
          seg.isCurrent ? "font-semibold text-fg" : "text-muted hover:text-fg",
          activeDrop && "drop-crumb",
        )}
      >
        {seg.displayLabel}
      </a>
    );
  };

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
                <span className="min-w-0 flex-1 overflow-hidden">{fileTrailing}</span>
              ) : (
                <span
                  title={mobileInfo.currentLabel}
                  aria-current="page"
                  data-drop-crumb={dirPath}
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
        /* Desktop & tablet full / folded path */
        <div className="flex min-w-0 flex-1 items-center gap-1 overflow-hidden">
          <nav aria-label={fileMode ? "文件路径" : "路径"} data-files-breadcrumb="" className="flex min-w-0 items-center gap-0.5 overflow-hidden text-sm">
            {folded.head.map((seg, idx) => (
              <span key={seg.path} className={cx("flex items-center gap-0.5", seg.isVirtualRoot ? "shrink-0" : "min-w-0")}>
                {idx > 0 && <ChevronRight className="size-3.5 shrink-0 text-faint" aria-hidden="true" />}
                {renderLink(seg)}
              </span>
            ))}

            {folded.collapsed.length > 0 && (
              <span className="flex shrink-0 items-center gap-0.5">
                <ChevronRight className="size-3.5 shrink-0 text-faint" aria-hidden="true" />
                <Menu
                  align="left"
                  label="中间路径"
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
                        "inline-flex h-7 shrink-0 items-center justify-center rounded-md px-1.5 text-sm font-medium text-muted transition-colors hover:bg-hover hover:text-fg",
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
              </span>
            )}

            {folded.tail.map((seg) => (
              <span key={seg.path} className="flex min-w-0 items-center gap-0.5">
                <ChevronRight className="size-3.5 shrink-0 text-faint" aria-hidden="true" />
                {renderLink(seg)}
              </span>
            ))}

            {fileMode && fileTrailing && (
              <span className="flex min-w-0 items-center gap-0.5">
                <ChevronRight className="size-3.5 shrink-0 text-faint" aria-hidden="true" />
                {fileTrailing}
              </span>
            )}
          </nav>

          {meta}
        </div>
      )}
    </div>
  );
}
