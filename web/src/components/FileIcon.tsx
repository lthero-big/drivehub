import type { CSSProperties, ReactNode } from "react";
import { Cloud, HardDrive, Server } from "lucide-react";
import { resolveFileIcon, type FileIconType } from "../lib/fileIcons";
import { cx } from "../lib/util";

/** Layered folder: back plate, three papers, front lid (hover = lid tips back + papers rise / fan out). */
export function FolderIcon({ size = 20, open, className }: { size?: number; open?: boolean; className?: string }) {
  return (
    <span
      aria-hidden
      data-file-icon-type="folder"
      className={cx("fi", size < 28 && "fi-sm", size >= 44 && "fi-lg", open && "fi-open", className)}
      style={{ width: size, height: size * 0.82 }}
    >
      <i className="fi-back" />
      <i className="fi-paper p1" />
      <i className="fi-paper p3" />
      <i className="fi-paper p2" />
      <i className="fi-front" />
    </span>
  );
}

/**
 * Format-specific vector glyphs drawn on a unified 24×24 coordinate space inside [x: 6..18, y: 10..19.5].
 * Shared by both compact (16–28px) and detailed (>= 32px) paper-sheet icons so visual recognition stays
 * consistent across list, grid, search, shares, uploads, tabs, and dialogs.
 */
function FormatGlyph({ type }: { type: Exclude<FileIconType, "folder"> }): ReactNode {
  switch (type) {
    case "apk":
      return (
        <g stroke="var(--fi-c)" strokeWidth={1.5} strokeLinecap="round" strokeLinejoin="round" fill="none">
          <path d="M9.6 13.7 8.4 11.6" />
          <path d="M14.4 13.7 15.6 11.6" />
          <path d="M7.8 18.2a4.2 4.2 0 0 1 8.4 0Z" fill="var(--fi-c)" stroke="var(--fi-c)" strokeWidth={1.1} />
          <circle cx="10.4" cy="16.1" r="0.65" fill="var(--fi-sheet)" stroke="none" />
          <circle cx="13.6" cy="16.1" r="0.65" fill="var(--fi-sheet)" stroke="none" />
        </g>
      );
    case "archive":
      return (
        <g fill="var(--fi-c)" stroke="var(--fi-c)" strokeLinecap="round" strokeLinejoin="round">
          <rect x="10.4" y="10.4" width="1.6" height="1.3" rx="0.3" stroke="none" />
          <rect x="12" y="12" width="1.6" height="1.3" rx="0.3" stroke="none" />
          <rect x="10.4" y="13.6" width="1.6" height="1.3" rx="0.3" stroke="none" />
          <rect x="10.3" y="15.6" width="3.4" height="3.2" rx="0.9" fill="none" strokeWidth={1.5} />
          <circle cx="12" cy="17.2" r="0.6" stroke="none" />
        </g>
      );
    case "image":
      return (
        <g stroke="var(--fi-c)" strokeWidth={1.45} strokeLinecap="round" strokeLinejoin="round" fill="none">
          <circle cx="14.9" cy="12.2" r="1.25" fill="var(--fi-c)" stroke="none" />
          <path d="M7.2 18.4 10.3 14.2 12.6 16.6 14.5 14.6 16.9 18.4Z" fill="color-mix(in oklab, var(--fi-c) 24%, transparent)" />
        </g>
      );
    case "video":
      return (
        <path
          d="M10.1 11.6 16.1 15 10.1 18.4Z"
          fill="var(--fi-c)"
          stroke="var(--fi-c)"
          strokeWidth={1.4}
          strokeLinejoin="round"
        />
      );
    case "audio":
      return (
        <g stroke="var(--fi-c)" strokeWidth={1.85} strokeLinecap="round">
          <path d="M8.6 13.6v3.2" />
          <path d="M12 11.3v7.4" />
          <path d="M15.4 12.8v4.6" />
        </g>
      );
    case "pdf":
      return (
        <g fill="none" stroke="var(--fi-c)" strokeWidth={1.55} strokeLinecap="round" strokeLinejoin="round">
          <path d="M8.2 17.8c1.4-2.1 2.7-4.6 3.3-6.4.4-1.1 1.4-.9 1.1.4-.4 1.8.8 4.1 3.2 5" />
          <path d="M8.2 17.8c-.9-.6-.4-1.8 1.2-2.2 2.2-.5 4.8-.5 6.4.1 1.1.4.8 1.5-.3 1.4" />
        </g>
      );
    case "word":
      return (
        <g stroke="var(--fi-c)" strokeWidth={1.55} strokeLinecap="round">
          <path d="M7.8 11.7h5.2" strokeWidth={2.1} />
          <path d="M7.8 14.4h8.4" />
          <path d="M7.8 16.6h8.4" />
          <path d="M7.8 18.8h5.6" />
        </g>
      );
    case "sheet":
      return (
        <g stroke="var(--fi-c)" strokeWidth={1.45} strokeLinecap="round" strokeLinejoin="round" fill="none">
          <rect x="7.6" y="11.4" width="8.8" height="7.2" rx="1" />
          <path d="M7.6 14h8.8M7.6 16.4h8.8M11.1 11.4v7.2" />
        </g>
      );
    case "slide":
      return (
        <g stroke="var(--fi-c)" strokeWidth={1.45} strokeLinecap="round" strokeLinejoin="round" fill="none">
          <rect x="7.4" y="11.2" width="9.2" height="6" rx="1" fill="color-mix(in oklab, var(--fi-c) 14%, transparent)" />
          <path d="M9.6 15.2v-1.2M12 15.2v-2.2M14.4 15.2v-1.7" strokeWidth={1.6} />
          <path d="M12 17.2v1.8M9.9 19h4.2" />
        </g>
      );
    case "markdown":
      return (
        <g stroke="var(--fi-c)" strokeWidth={1.55} strokeLinecap="round" strokeLinejoin="round" fill="none">
          <path d="M7.4 17.9v-5.3l2.3 2.7 2.3-2.7v5.3" />
          <path d="M15.4 12.6v5.3M13.9 16.4l1.5 1.5 1.5-1.5" />
        </g>
      );
    case "code":
      return (
        <g stroke="var(--fi-c)" strokeWidth={1.55} strokeLinecap="round" strokeLinejoin="round" fill="none">
          <path d="M9.7 12.5 7.2 15l2.5 2.5" />
          <path d="M14.3 12.5 16.8 15l-2.5 2.5" />
          <path d="M12.7 11.8 11.3 18.2" />
        </g>
      );
    case "config":
      return (
        <g stroke="var(--fi-c)" strokeWidth={1.55} strokeLinecap="round" strokeLinejoin="round" fill="none">
          <path d="M10.2 11.6c-1.1 0-1.4.6-1.4 1.4v1c0 .6-.5 1-1.1 1 .6 0 1.1.4 1.1 1v1c0 .8.3 1.4 1.4 1.4" />
          <path d="M13.8 11.6c1.1 0 1.4.6 1.4 1.4v1c0 .6.5 1 1.1 1-.6 0-1.1.4-1.1 1v1c0 .8-.3 1.4-1.4 1.4" />
        </g>
      );
    case "shell":
      return (
        <g stroke="var(--fi-c)" strokeWidth={1.65} strokeLinecap="round" strokeLinejoin="round" fill="none">
          <path d="M8.1 12.6 10.9 15.1 8.1 17.6" />
          <path d="M12.2 17.6h3.8" />
        </g>
      );
    case "text":
      return (
        <g stroke="var(--fi-c)" strokeWidth={1.5} strokeLinecap="round">
          <path d="M7.8 12.5h8.4" />
          <path d="M7.8 15.2h8.4" />
          <path d="M7.8 17.9h5.2" />
        </g>
      );
    case "app":
      return (
        <g stroke="var(--fi-c)" strokeWidth={1.45} strokeLinecap="round" strokeLinejoin="round" fill="none">
          <path d="M12 10.8 16.4 13v4.4L12 19.6 7.6 17.4V13Z" fill="color-mix(in oklab, var(--fi-c) 14%, transparent)" />
          <path d="M7.6 13 12 15.2 16.4 13M12 15.2v4.4" />
        </g>
      );
    case "disk":
      return (
        <g stroke="var(--fi-c)" strokeWidth={1.5} fill="none">
          <circle cx="12" cy="15" r="3.9" fill="color-mix(in oklab, var(--fi-c) 14%, transparent)" />
          <circle cx="12" cy="15" r="1.25" fill="var(--fi-sheet)" />
        </g>
      );
    case "ebook":
      return (
        <g stroke="var(--fi-c)" strokeWidth={1.45} strokeLinecap="round" strokeLinejoin="round" fill="none">
          <path d="M12 12.6c-1.3-.8-3-.8-4.4 0v5.4c1.4-.8 3.1-.8 4.4 0m0-5.4c1.3-.8 3-.8 4.4 0v5.4c-1.4-.8-3.1-.8-4.4 0m0-5.4v5.4" />
        </g>
      );
    case "database":
      return (
        <g stroke="var(--fi-c)" strokeWidth={1.45} strokeLinecap="round" strokeLinejoin="round" fill="none">
          <ellipse cx="12" cy="12.3" rx="4" ry="1.4" fill="color-mix(in oklab, var(--fi-c) 16%, transparent)" />
          <path d="M8 12.3v5.4c0 .8 1.8 1.4 4 1.4s4-.6 4-1.4v-5.4" />
          <path d="M8 15c0 .8 1.8 1.4 4 1.4s4-.6 4-1.4" />
        </g>
      );
    case "font":
      return (
        <g stroke="var(--fi-c)" strokeWidth={1.6} strokeLinecap="round" strokeLinejoin="round" fill="none">
          <path d="M8.8 18.3 12 11.3l3.2 7" />
          <path d="M9.9 16.1h4.2" />
        </g>
      );
    case "design":
      return (
        <g stroke="var(--fi-c)" strokeWidth={1.45} strokeLinecap="round" strokeLinejoin="round" fill="none">
          <path d="M12 10.9 16.2 15.1 12 19.3 7.8 15.1Z" fill="color-mix(in oklab, var(--fi-c) 16%, transparent)" />
          <circle cx="12" cy="15.1" r="1.05" fill="var(--fi-c)" stroke="none" />
        </g>
      );
    case "security":
      return (
        <g stroke="var(--fi-c)" strokeWidth={1.55} strokeLinecap="round" strokeLinejoin="round" fill="none">
          <circle cx="9.8" cy="15.2" r="2" />
          <path d="M11.8 15.2h4.9M14.9 15.2v1.8M16.7 15.2v1.4" />
        </g>
      );
    case "torrent":
      return (
        <g stroke="var(--fi-c)" strokeWidth={1.55} strokeLinecap="round" strokeLinejoin="round" fill="none">
          <path d="M12 11.4v5.7M9.6 15 12 17.4 14.4 15" />
          <path d="M8.3 18.6a5.4 5.4 0 0 0 7.4 0" />
        </g>
      );
    case "other":
    default:
      return (
        <g stroke="var(--fi-c)" strokeWidth={1.4} strokeLinecap="round" opacity={0.55}>
          <path d="M8.4 14h7.2" />
          <path d="M8.4 16.8h4.8" />
        </g>
      );
  }
}

function parseSizePx(className?: string, explicit?: number): number {
  if (explicit != null) return explicit;
  if (!className) return 20;
  const arb = /size-\[(\d+(?:\.\d+)?)px\]/.exec(className);
  if (arb) return Number(arb[1]);
  const tw = /size-(\d+(?:\.\d+)?)/.exec(className);
  return tw ? Number(tw[1]) * 4 : 20;
}

export interface FileIconProps {
  name: string;
  isDir: boolean;
  mountKind?: string | null;
  mime?: string | null;
  className?: string;
  size?: number;
}

export function FileIcon({ name, isDir, mountKind, mime, className, size }: FileIconProps) {
  const px = parseSizePx(className, size);
  const c = cx("shrink-0", className ?? "size-5");

  if (isDir && !mountKind) {
    return <FolderIcon size={px} />;
  }
  if (mountKind) {
    const I = mountKind === "fs" ? HardDrive : mountKind === "s3" ? Cloud : Server;
    return <I className={cx(c, "text-accent")} aria-hidden data-file-icon-type="mount" />;
  }

  const meta = resolveFileIcon({ name, isDir: false, mime });
  const iconType = meta.type === "folder" ? "other" : meta.type;
  const style = { "--fi-c": `var(${meta.colorVar})` } as CSSProperties;

  // Compact mode (< 32px): crisp 24x24 folded-sheet vector with distinct format symbol
  if (px < 32) {
    return (
      <svg
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden
        data-file-icon-type={iconType}
        data-file-icon-badge={meta.badge}
        className={c}
        style={style}
      >
        <path
          d="M5.5 2.75h8.75L19.25 7.75v12a1.5 1.5 0 0 1-1.5 1.5H5.5a1.5 1.5 0 0 1-1.5-1.5v-15.5a1.5 1.5 0 0 1 1.5-1.5Z"
          fill="color-mix(in oklab, var(--fi-c) 11%, var(--fi-sheet))"
          stroke="var(--fi-c)"
          strokeWidth={1.45}
          strokeLinejoin="round"
        />
        <path
          d="M14 2.75V7a1 1 0 0 0 1 1h4.25"
          fill="color-mix(in oklab, var(--fi-c) 22%, var(--fi-sheet))"
          stroke="var(--fi-c)"
          strokeWidth={1.35}
          strokeLinejoin="round"
        />
        <FormatGlyph type={iconType} />
      </svg>
    );
  }

  // Detailed card mode (>= 32px): tactile paper sheet + format symbol + color-coded extension pill
  const hasBadge = meta.badge.length > 0;
  return (
    <svg
      viewBox="0 0 48 56"
      fill="none"
      aria-hidden
      data-file-icon-type={iconType}
      data-file-icon-badge={meta.badge}
      className={cx(c, "dh-fi-card")}
      style={style}
    >
      <path
        d="M10 3h20L42 15v34a4 4 0 0 1-4 4H10a4 4 0 0 1-4-4V7a4 4 0 0 1 4-4Z"
        fill="var(--fi-sheet)"
        stroke="color-mix(in oklab, var(--fi-c) 36%, var(--fi-sheet-edge))"
        strokeWidth={1.6}
        strokeLinejoin="round"
      />
      <path
        d="M30 3v9a3 3 0 0 0 3 3h9L30 3Z"
        fill="color-mix(in oklab, var(--fi-c) 18%, var(--fi-sheet))"
        stroke="color-mix(in oklab, var(--fi-c) 36%, var(--fi-sheet-edge))"
        strokeWidth={1.5}
        strokeLinejoin="round"
      />
      <g transform={hasBadge ? "translate(7, 0.5) scale(1.42)" : "translate(7, 7) scale(1.42)"}>
        <FormatGlyph type={iconType} />
      </g>
      {hasBadge && (
        <>
          <rect
            className="dh-fi-pill"
            x="9"
            y="36.5"
            width="30"
            height="12.5"
            rx="3.5"
            fill="var(--fi-c)"
          />
          <text
            className="dh-fi-badge-text"
            x="24"
            y="45.4"
            textAnchor="middle"
            fill="var(--fi-badge-fg)"
            fontSize={meta.badge.length >= 4 ? 7.4 : 8.4}
          >
            {meta.badge}
          </text>
        </>
      )}
    </svg>
  );
}
