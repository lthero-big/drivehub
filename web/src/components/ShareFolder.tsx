// Tactile Share Folder drag target + bottom-right dock (inspired by lthero-big/dropit,
// implemented with DriveHub tokens/components and zero extra animation dependencies).
import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { AlertTriangle, Share2, Trash2, X } from "lucide-react";
import type { FsItem } from "../lib/api";
import {
  computeShareFolderSpot,
  findDuplicateNames,
  SHARE_FOLDER_HIT_RADIUS,
  shareFolder,
  useShareFolder,
  type ShareFolderItem,
  type ShareFolderSpot,
} from "../lib/shareFolder";
import { cx, fmtSize } from "../lib/util";
import { Button } from "../ui/ui";
import { FileIcon, FolderIcon } from "./FileIcon";
import { ShareDialog } from "./ShareDialog";

const LID_PATH =
  "M104.615 0.350494L33.1297 0.838776C32.7542 0.841362 32.3825 0.881463 32.032 0.918854C31.6754 0.956907 31.3392 0.992086 31.0057 0.992096H31.0047C30.6871 0.99235 30.3673 0.962051 30.0272 0.929596C29.6927 0.897686 29.3384 0.863802 28.9803 0.866119L13.2693 0.967682H13.2527L13.2352 0.969635C13.1239 0.981406 13.0121 0.986674 12.9002 0.986237H9.91388C8.33299 0.958599 6.76052 1.22345 5.27423 1.76651H5.27325C4.33579 2.11246 3.48761 2.66213 2.7879 3.37393L2.49689 3.68839L2.492 3.69424C1.62667 4.73882 1.00023 5.96217 0.656067 7.27725C0.653324 7.28773 0.654065 7.29886 0.652161 7.30948C0.3098 8.62705 0.257231 10.0048 0.499817 11.3446L12.2147 114.399L12.2156 114.411L12.2176 114.423C12.6046 116.568 13.7287 118.508 15.3934 119.902C17.058 121.297 19.1572 122.056 21.3231 122.049V122.05H215.379C217.762 122.02 220.064 121.192 221.926 119.698V119.697C223.657 118.384 224.857 116.485 225.305 114.35L225.307 114.339L235.914 53.3798L235.968 53.1093L235.97 53.0985L235.971 53.0888C236.134 51.8978 236.044 50.685 235.705 49.5321C235.307 48.1669 234.63 46.9005 233.717 45.8144L233.383 45.4296C232.58 44.5553 231.614 43.8449 230.539 43.3398C229.311 42.7628 227.971 42.4685 226.616 42.4774H146.746C144.063 42.4705 141.423 41.8004 139.056 40.5263C136.691 39.2522 134.671 37.4127 133.175 35.1689L113.548 5.05948L113.544 5.05362L113.539 5.04776C112.545 3.65165 111.238 2.51062 109.722 1.72061C108.266 0.886502 106.627 0.422235 104.952 0.365143V0.364166L104.633 0.350494H104.615Z";

export const shareFolderSpot = (home: DOMRect, trashSpot: { x: number; y: number } | null): ShareFolderSpot =>
  computeShareFolderSpot(
    home,
    trashSpot,
    document.documentElement.clientWidth || window.innerWidth,
    window.innerHeight,
  );

export const isOverShareFolder = (x: number, y: number, spot: { x: number; y: number } | null) =>
  !!spot && Math.hypot(x - spot.x, y - spot.y) <= SHARE_FOLDER_HIT_RADIUS;

function parentHint(path: string): string {
  const idx = path.lastIndexOf("/");
  return idx <= 0 ? "/" : path.slice(0, idx);
}

function FolderVisual({
  items,
  lidAngle,
  fanned,
  armed = false,
  gulp = false,
  compact = false,
}: {
  items: readonly ShareFolderItem[];
  lidAngle: number;
  fanned: boolean;
  armed?: boolean;
  gulp?: boolean;
  compact?: boolean;
}) {
  const uid = useId().replace(/:/g, "");
  const clipId = `sf-clip-${uid}`;
  const pathId = `sf-path-${uid}`;
  const gradFillId = `sf-g0-${uid}`;
  const gradStrokeId = `sf-g1-${uid}`;

  const preview = items.slice(-3);
  const w = compact ? 78 : 88;
  const h = compact ? 54 : 62;
  const sx = compact ? 0.85 : 1;

  const slots = [
    { init: { r: -3, x: -10, y: 2 }, open: { r: -9, x: -20, y: -18 }, z: 1 },
    { init: { r: 0, x: 0, y: 0 }, open: { r: 1, x: 1, y: -23 }, z: 3 },
    { init: { r: 3.5, x: 10, y: 1 }, open: { r: 9, x: 21, y: -19 }, z: 2 },
  ];

  const placed =
    preview.length === 1
      ? [{ item: preview[0], slot: slots[1] }]
      : preview.length === 2
        ? [
            { item: preview[0], slot: slots[0] },
            { item: preview[1], slot: slots[1] },
          ]
        : preview.length === 3
          ? [
              { item: preview[0], slot: slots[0] },
              { item: preview[2], slot: slots[2] },
              { item: preview[1], slot: slots[1] },
            ]
          : [];

  return (
    <div className="dh-sf-visual relative select-none" style={{ width: w, height: h, perspective: 900 }}>
      <svg width="0" height="0" className="pointer-events-none absolute" aria-hidden="true">
        <defs>
          <path id={pathId} d={LID_PATH} />
          <clipPath id={clipId} clipPathUnits="objectBoundingBox">
            <use href={`#${pathId}`} transform="scale(0.0042553 0.0082645)" />
          </clipPath>
        </defs>
      </svg>

      {/* Folder backplate */}
      <div
        className="dh-sf-back relative mx-auto flex h-full w-[88%] justify-center rounded-[9px] border"
        style={{
          background: "color-mix(in oklab, var(--fg) 84%, var(--bg))",
          borderColor: armed || gulp ? "var(--accent)" : "color-mix(in oklab, var(--fg) 20%, var(--line-2))",
          boxShadow: "var(--elev-2)",
        }}
      >
        {placed.length === 0 ? (
          <span
            aria-hidden="true"
            className="mt-2 h-[58%] w-[70%] rounded-[5px] border border-dashed"
            style={{ borderColor: "color-mix(in oklab, var(--bg) 32%, transparent)" }}
          />
        ) : (
          placed.map(({ item, slot }) => {
            const t = fanned ? slot.open : slot.init;
            return (
              <div
                key={item.path}
                className="dh-sf-sheet pointer-events-none absolute top-1.5 left-1/2 -ml-[19px] flex h-[38px] w-[38px] flex-col items-center justify-center gap-0.5 overflow-hidden rounded-[6px] border border-line-2 bg-surface-1 px-1 shadow-elev-1"
                style={{
                  zIndex: slot.z,
                  transform: `translate(${(t.x * sx).toFixed(1)}px, ${(t.y * sx).toFixed(1)}px) rotate(${t.r}deg)`,
                }}
              >
                {item.is_dir ? (
                  <FolderIcon size={16} />
                ) : (
                  <FileIcon name={item.name} isDir={false} className="size-4" />
                )}
                <span className="h-[2.5px] w-4/5 rounded-full bg-line-2" />
              </div>
            );
          })
        )}
      </div>

      {/* Frosted glass front lid */}
      <div
        aria-hidden="true"
        className="dh-sf-lid pointer-events-none absolute inset-x-[-1px] bottom-[-1px] z-20"
        style={{
          height: Math.round(h * 0.84),
          transformOrigin: "50% 100%",
          transform: `rotateX(${lidAngle}deg)`,
        }}
      >
        <div
          className="absolute inset-0"
          style={{
            backdropFilter: "blur(6px)",
            WebkitBackdropFilter: "blur(6px)",
            clipPath: `url(#${clipId})`,
            background:
              armed || gulp
                ? "color-mix(in oklab, var(--accent) 26%, transparent)"
                : "color-mix(in oklab, var(--surface-1) 56%, transparent)",
          }}
        />
        <svg viewBox="0 0 235 121" fill="none" preserveAspectRatio="none" className="relative block size-full overflow-visible">
          <defs>
            <linearGradient id={gradFillId} x1="114.7" y1="0.7" x2="114.7" y2="121.7" gradientUnits="userSpaceOnUse">
              <stop stopColor="var(--surface-1)" stopOpacity={armed || gulp ? "0.48" : "0.34"} />
              <stop offset="1" stopColor="var(--fg)" stopOpacity="0.24" />
            </linearGradient>
            <linearGradient id={gradStrokeId} x1="114.7" y1="0.7" x2="114.7" y2="121.7" gradientUnits="userSpaceOnUse">
              <stop stopColor={armed || gulp ? "var(--accent)" : "var(--line-3)"} stopOpacity="0.85" />
              <stop offset="1" stopColor={armed || gulp ? "var(--accent)" : "var(--fg)"} stopOpacity="0.45" />
            </linearGradient>
          </defs>
          <path d={LID_PATH} fill={`url(#${gradFillId})`} stroke={`url(#${gradStrokeId})`} strokeWidth="2.4" />
        </svg>
      </div>

      {/* Item count badge */}
      {items.length > 0 && (
        <span
          data-share-folder-count=""
          className="absolute -top-2 -right-1.5 z-30 grid min-w-5 place-items-center rounded-full bg-accent px-1.5 py-0.5 text-[10.5px] leading-none font-semibold text-accent-fg tabular-nums shadow-elev-2"
        >
          {items.length}
        </span>
      )}
    </div>
  );
}

/** Drag-time share folder target (appears to the left of the grabbed item, mirroring TrashZone). */
export function ShareFolderDragTarget({
  active,
  spot,
  items,
  dragPaths,
  hot,
  gulp,
}: {
  active: boolean;
  spot: ShareFolderSpot | null;
  items: readonly ShareFolderItem[];
  dragPaths: readonly string[];
  hot: boolean;
  gulp: { x: number; y: number; added: number; skipped: number } | null;
}) {
  const [shown, setShown] = useState(false);
  useLayoutEffect(() => {
    if (!active || !spot) return void setShown(false);
    setShown(false);
    const r = requestAnimationFrame(() => setShown(true));
    return () => cancelAnimationFrame(r);
  }, [active, spot]);

  const at = active && spot ? spot : gulp;
  if (!at) return null;
  const activeGulp = !active ? gulp : null;

  const existingSet = new Set(items.map((i) => i.path));
  const allAlreadyIn = dragPaths.length > 0 && dragPaths.every((p) => existingSet.has(p));
  const canAccept = hot && !activeGulp && !allAlreadyIn;

  const caption = activeGulp
    ? activeGulp.added > 0
      ? activeGulp.skipped > 0
        ? `已放入 ${activeGulp.added} 项`
        : "已放入分享夹"
      : "已在分享夹中"
    : hot && allAlreadyIn
      ? "已在分享夹中"
      : hot
        ? dragPaths.length > 1
          ? `松手放入分享夹（${dragPaths.length} 项）`
          : "松手放入分享夹"
        : items.length > 0
          ? `分享夹 (${items.length})`
          : "拖入分享夹";

  return createPortal(
    <div
      data-testid="share-folder-zone"
      data-hot={canAccept || !!activeGulp || undefined}
      data-x={Math.round(at.x)}
      data-y={Math.round(at.y)}
      className={cx("dh-sf-drag", (shown || activeGulp) && "show", (canAccept || activeGulp) && "hot")}
      style={{ transform: `translate(${at.x}px, ${at.y}px)` }}
      aria-hidden="true"
    >
      <div className="dh-sf-drag-inner">
        <FolderVisual
          items={items}
          lidAngle={canAccept ? -38 : 0}
          fanned={canAccept}
          armed={canAccept}
          gulp={!!activeGulp}
          compact
        />
        <span className="dh-sf-label">{caption}</span>
      </div>
    </div>,
    document.body,
  );
}

/**
 * Bottom-right docked Share Folder (visible only when non-empty).
 * Mounted in the bottom-right queue stack so it persists across folder navigation
 * and naturally stacks above UploadQueue without overlapping.
 */
export function ShareFolderDock({ enabled }: { enabled: boolean }) {
  const items = useShareFolder();
  const [popoverOpen, setPopoverOpen] = useState(false);
  const [hoverDock, setHoverDock] = useState(false);
  const [shareOpen, setShareOpen] = useState(false);
  const dockRef = useRef<HTMLDivElement>(null);

  const dups = useMemo(() => findDuplicateNames(items), [items]);
  const totalBytes = useMemo(
    () => items.reduce((sum, i) => sum + (i.is_dir ? 0 : i.size), 0),
    [items],
  );
  const fsItems: FsItem[] = useMemo(
    () =>
      items.map((i) => ({
        path: i.path,
        name: i.name,
        is_dir: i.is_dir,
        size: i.size,
        modified_unix: i.modified_unix ?? null,
        mount_kind: i.mount_kind ?? null,
      })),
    [items],
  );

  const effectiveOpen = enabled && popoverOpen && items.length > 0;

  useEffect(() => {
    if (items.length === 0) {
      setPopoverOpen(false);
      setShareOpen(false);
    }
  }, [items.length]);

  useEffect(() => {
    if (!effectiveOpen) return;
    const onDown = (e: PointerEvent) => {
      const t = e.target as Node | null;
      if (!t || dockRef.current?.contains(t)) return;
      setPopoverOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        setPopoverOpen(false);
      }
    };
    document.addEventListener("pointerdown", onDown, true);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onDown, true);
      document.removeEventListener("keydown", onKey);
    };
  }, [effectiveOpen]);

  if (!enabled || items.length === 0) return null;

  return (
    <>
      <div
        ref={dockRef}
        data-testid="share-folder-dock"
        className="dh-share-dock pointer-events-auto flex flex-col items-end"
      >
        {effectiveOpen && (
          <div
            role="dialog"
            aria-label="分享夹"
            data-testid="share-folder-popover"
            className="pop-in dh-glass-popover mb-2.5 w-80 max-w-[calc(100vw-1.5rem)] rounded-2xl p-3 text-fg"
          >
            <div className="flex items-center justify-between gap-2 pb-2">
              <div className="min-w-0">
                <p className="text-[13px] font-semibold tabular-nums">
                  分享夹 · 已选 {items.length} 项
                </p>
                {totalBytes > 0 && (
                  <p className="text-[11px] text-fg-3 tabular-nums">
                    文件共 {fmtSize(totalBytes)}
                  </p>
                )}
              </div>
              <button
                type="button"
                data-testid="share-folder-clear"
                onClick={() => {
                  setPopoverOpen(false);
                  shareFolder.clear();
                }}
                className="inline-flex h-7 items-center gap-1 rounded-lg px-2 text-xs text-fg-3 hover:bg-hover hover:text-fg"
              >
                <Trash2 className="size-3.5" aria-hidden="true" />
                清空
              </button>
            </div>

            {dups.length > 0 && (
              <div
                role="alert"
                data-testid="share-folder-dup-warn"
                className="mb-2 flex items-start gap-1.5 rounded-xl border border-danger/30 bg-danger/10 px-2.5 py-2 text-xs leading-relaxed text-danger"
              >
                <AlertTriangle className="mt-0.5 size-3.5 shrink-0" aria-hidden="true" />
                <span>
                  存在同名项：{dups.map((d) => `「${d.name}」`).join("、")}，生成链接前请先移除重复项。
                </span>
              </div>
            )}

            <ul
              data-testid="share-folder-list"
              className="scroll-thin max-h-56 space-y-0.5 overflow-y-auto border-y border-line-1 py-1.5"
            >
              {items.map((item) => {
                const isDup = dups.some((d) => d.name === item.name);
                return (
                  <li
                    key={item.path}
                    data-share-folder-item={item.path}
                    className={cx(
                      "flex items-center gap-2 rounded-lg px-1.5 py-1.5 text-xs hover:bg-hover",
                      isDup && "bg-danger/6",
                    )}
                  >
                    {item.is_dir ? (
                      <FolderIcon size={18} className="shrink-0" />
                    ) : (
                      <FileIcon name={item.name} isDir={false} className="size-4 shrink-0" />
                    )}
                    <div className="min-w-0 flex-1">
                      <p className={cx("truncate text-[13px]", isDup ? "font-medium text-danger" : "text-fg")}>
                        {item.name}
                      </p>
                      <p className="truncate text-[11px] text-fg-4" title={item.path}>
                        {parentHint(item.path)}
                      </p>
                    </div>
                    {!item.is_dir && (
                      <span className="shrink-0 text-[11px] text-fg-4 tabular-nums">
                        {fmtSize(item.size)}
                      </span>
                    )}
                    <button
                      type="button"
                      aria-label={`移除 ${item.name}`}
                      onClick={() => shareFolder.remove(item.path)}
                      className="grid size-6 shrink-0 place-items-center rounded-md text-fg-4 hover:bg-panel hover:text-fg"
                    >
                      <X className="size-3.5" aria-hidden="true" />
                    </button>
                  </li>
                );
              })}
            </ul>

            <div className="mt-2.5">
              <Button
                type="button"
                variant="primary"
                size="sm"
                data-testid="share-folder-create"
                className="w-full"
                onClick={() => {
                  setPopoverOpen(false);
                  setShareOpen(true);
                }}
              >
                <Share2 className="size-3.5" aria-hidden="true" />
                生成分享链接（{items.length}）
              </Button>
            </div>
          </div>
        )}

        <button
          type="button"
          data-testid="share-folder-dock-trigger"
          aria-label={`打开分享夹（已选 ${items.length} 项）`}
          aria-expanded={effectiveOpen}
          aria-haspopup="dialog"
          onMouseEnter={() => setHoverDock(true)}
          onMouseLeave={() => setHoverDock(false)}
          onFocus={() => setHoverDock(true)}
          onBlur={() => setHoverDock(false)}
          onClick={() => setPopoverOpen((v) => !v)}
          className="group flex flex-col items-center gap-1.5 rounded-2xl p-1 outline-none focus-visible:ring-2 focus-visible:ring-accent/60"
        >
          <FolderVisual
            items={items}
            lidAngle={effectiveOpen ? -38 : hoverDock ? -24 : 0}
            fanned={effectiveOpen || hoverDock}
          />
          <span className="dh-glass-capsule rounded-full px-2.5 py-0.5 text-[11px] font-medium text-fg-2 tabular-nums group-hover:text-fg">
            分享夹 · {items.length}
          </span>
        </button>
      </div>

      <ShareDialog
        items={shareOpen ? fsItems : []}
        onRemoveItem={(p) => shareFolder.remove(p)}
        onClose={() => setShareOpen(false)}
      />
    </>
  );
}
