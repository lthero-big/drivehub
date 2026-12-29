// Cloud-drive brand artwork & custom cover renderer shared across FileBrowser, Sidebar, and Mounts admin.
import { useEffect, useState, type ReactNode } from "react";
import { cx } from "../lib/util";

export type MountBrandId =
  | "onedrive"
  | "p115"
  | "pikpak"
  | "aliyun"
  | "baidu"
  | "quark"
  | "gdrive"
  | "dropbox"
  | "icloud"
  | "s3"
  | "r2"
  | "minio"
  | "openlist"
  | "rclone"
  | "webdav"
  | "fs";

export interface MountBrandSpec {
  id: MountBrandId;
  label: string;
  shortLabel: string;
  color: string;
  searchTerm: string;
}

export const MOUNT_BRAND_SPECS: Record<MountBrandId, MountBrandSpec> = {
  onedrive: { id: "onedrive", label: "OneDrive", shortLabel: "OneDrive", color: "#0078D4", searchTerm: "Microsoft OneDrive" },
  p115: { id: "p115", label: "115 网盘", shortLabel: "115", color: "#0086FF", searchTerm: "115网盘" },
  pikpak: { id: "pikpak", label: "PikPak", shortLabel: "PikPak", color: "#3B66F5", searchTerm: "PikPak" },
  aliyun: { id: "aliyun", label: "阿里云盘", shortLabel: "阿里云盘", color: "#637DFF", searchTerm: "阿里云盘" },
  baidu: { id: "baidu", label: "百度网盘", shortLabel: "百度网盘", color: "#06A7FF", searchTerm: "百度网盘" },
  quark: { id: "quark", label: "夸克网盘", shortLabel: "夸克", color: "#2F6BFF", searchTerm: "夸克" },
  gdrive: { id: "gdrive", label: "Google Drive", shortLabel: "GDrive", color: "#1A73E8", searchTerm: "Google Drive" },
  dropbox: { id: "dropbox", label: "Dropbox", shortLabel: "Dropbox", color: "#0061FF", searchTerm: "Dropbox" },
  icloud: { id: "icloud", label: "iCloud", shortLabel: "iCloud", color: "#3693F3", searchTerm: "iCloud" },
  s3: { id: "s3", label: "S3 对象存储", shortLabel: "S3", color: "#D97706", searchTerm: "Amazon S3" },
  r2: { id: "r2", label: "Cloudflare R2", shortLabel: "R2", color: "#F38020", searchTerm: "Cloudflare" },
  minio: { id: "minio", label: "MinIO", shortLabel: "MinIO", color: "#C72E49", searchTerm: "MinIO" },
  openlist: { id: "openlist", label: "OpenList", shortLabel: "OpenList", color: "#4F46E5", searchTerm: "OpenList" },
  rclone: { id: "rclone", label: "rclone", shortLabel: "rclone", color: "#0F766E", searchTerm: "rclone" },
  webdav: { id: "webdav", label: "WebDAV", shortLabel: "WebDAV", color: "#0284C7", searchTerm: "WebDAV" },
  fs: { id: "fs", label: "本地磁盘", shortLabel: "本地磁盘", color: "#5C6472", searchTerm: "Hard Drive" },
};

export const MOUNT_BRAND_PRESETS: MountBrandSpec[] = [
  MOUNT_BRAND_SPECS.onedrive,
  MOUNT_BRAND_SPECS.p115,
  MOUNT_BRAND_SPECS.pikpak,
  MOUNT_BRAND_SPECS.aliyun,
  MOUNT_BRAND_SPECS.baidu,
  MOUNT_BRAND_SPECS.quark,
  MOUNT_BRAND_SPECS.gdrive,
  MOUNT_BRAND_SPECS.dropbox,
  MOUNT_BRAND_SPECS.icloud,
  MOUNT_BRAND_SPECS.s3,
  MOUNT_BRAND_SPECS.r2,
  MOUNT_BRAND_SPECS.minio,
  MOUNT_BRAND_SPECS.openlist,
  MOUNT_BRAND_SPECS.rclone,
  MOUNT_BRAND_SPECS.webdav,
  MOUNT_BRAND_SPECS.fs,
];

function matchBrandByName(name?: string | null): MountBrandId | null {
  const n = (name ?? "").trim().toLowerCase();
  if (!n) return null;
  if (n.includes("onedrive") || n.includes("微软")) return "onedrive";
  if (n === "115" || n.includes("115网盘") || n.includes("p115")) return "p115";
  if (n.includes("pikpak")) return "pikpak";
  if (n.includes("阿里") || n.includes("alipan") || n.includes("aliyun")) return "aliyun";
  if (n.includes("百度") || n.includes("baidu")) return "baidu";
  if (n.includes("夸克") || n.includes("quark")) return "quark";
  if (n.includes("google") || n.includes("gdrive") || n.includes("谷歌")) return "gdrive";
  if (n.includes("dropbox")) return "dropbox";
  if (n.includes("icloud")) return "icloud";
  if (n.includes("cloudflare") || /\br2\b/.test(n)) return "r2";
  if (n.includes("minio")) return "minio";
  if (n.includes("openlist") || n.includes("alist")) return "openlist";
  if (n.includes("rclone")) return "rclone";
  return null;
}

export function resolveMountBrand(input: {
  brand?: string | null;
  kind?: string | null;
  name?: string | null;
  explicitBrand?: string | null;
}): MountBrandSpec {
  const norm = (v?: string | null): MountBrandId | null => {
    const s = (v ?? "").trim().toLowerCase();
    if (!s) return null;
    if (s === "115") return "p115";
    return s in MOUNT_BRAND_SPECS ? (s as MountBrandId) : null;
  };
  const explicit = norm(input.explicitBrand);
  if (explicit) return MOUNT_BRAND_SPECS[explicit];

  const base = norm(input.brand) ?? norm(input.kind);
  // When a generic/bridge mount (fs / webdav / rclone / openlist / s3) is named after a specific cloud drive,
  // elevate its artwork to that cloud drive's brand (e.g. a local rclone mount named "OneDrive" or "阿里云盘").
  if (!base || base === "fs" || base === "webdav" || base === "rclone" || base === "openlist" || base === "s3") {
    const byName = matchBrandByName(input.name);
    if (byName) return MOUNT_BRAND_SPECS[byName];
  }
  return MOUNT_BRAND_SPECS[base ?? "webdav"];
}

/** Crisp inline SVG brand emblems for cloud drives and storage types. */
export function MountBrandGlyph({ brand, className }: { brand: MountBrandId; className?: string }) {
  const cls = cx("shrink-0", className ?? "size-6");
  switch (brand) {
    case "onedrive":
      return (
        <svg viewBox="0 0 48 48" fill="none" aria-hidden="true" className={cls}>
          <path d="M19.5 16.5C23.4 13 29.5 13.4 32.9 17.5C33.5 18.2 34 19 34.4 19.8C38.7 20.4 42 24.1 42 28.6C42 33.5 38 37.5 33.1 37.5H15.2C10.1 37.5 6 33.4 6 28.3C6 23.7 9.4 19.8 13.9 19.2C15.1 17.8 17.1 16.8 19.5 16.5Z" fill="#0364B8" />
          <path d="M19.2 18.6C22.4 15.6 27.6 15.8 30.8 19.1L22.6 26.8L12.6 21.8C14.1 19.8 16.5 18.6 19.2 18.6Z" fill="#0078D4" />
          <path d="M30.8 19.1C32.2 19.3 33.4 19.6 34.4 19.8C38.7 20.4 42 24.1 42 28.6C42 31.3 40.8 33.7 38.8 35.3L22.6 26.8L30.8 19.1Z" fill="#1490DF" />
          <path d="M6 28.3C6 24.8 8 21.7 10.9 20.2L22.6 26.8L38.8 35.3C37.3 36.7 35.3 37.5 33.1 37.5H15.2C10.1 37.5 6 33.4 6 28.3Z" fill="#28A8EA" />
        </svg>
      );
    case "p115":
      return (
        <svg viewBox="0 0 48 48" fill="none" aria-hidden="true" className={cls}>
          <rect x="4" y="4" width="40" height="40" rx="11" fill="#0086FF" />
          <text
            x="24"
            y="29.5"
            textAnchor="middle"
            fill="#FFFFFF"
            fontSize="16"
            fontWeight="700"
            fontFamily="ui-sans-serif, system-ui, -apple-system, sans-serif"
            letterSpacing="-0.5"
          >
            115
          </text>
        </svg>
      );
    case "pikpak":
      return (
        <svg viewBox="0 0 48 48" fill="none" aria-hidden="true" className={cls}>
          <rect x="4" y="4" width="40" height="40" rx="11" fill="#3B66F5" />
          <path d="M27.2 11.5L15.5 26.2H23.6L20.8 36.5L32.5 21.8H24.4L27.2 11.5Z" fill="#FFFFFF" strokeLinejoin="round" />
        </svg>
      );
    case "aliyun":
      return (
        <svg viewBox="0 0 48 48" fill="none" aria-hidden="true" className={cls}>
          <path d="M16.5 35.5H33C37.7 35.5 41.5 31.7 41.5 27C41.5 22.8 38.4 19.3 34.4 18.6C33 13.7 28.5 10 23 10C16.5 10 11.2 15.2 11.2 21.7C11.2 22.2 11.2 22.6 11.3 23.1C8.5 24.3 6.5 27 6.5 30.2C6.5 33.1 8.9 35.5 11.8 35.5H16.5Z" fill="#637DFF" />
          <path d="M18 26.5L23.5 19.5L29 26.5H25.2V31.5H21.8V26.5H18Z" fill="#FFFFFF" />
        </svg>
      );
    case "baidu":
      return (
        <svg viewBox="0 0 48 48" fill="none" aria-hidden="true" className={cls}>
          <path d="M15 36H34C38.4 36 42 32.4 42 28C42 24 39 20.6 35.1 20.1C33.8 14.9 29.2 11 23.6 11C17.1 11 11.8 16.2 11.8 22.7C8.5 23.7 6 26.8 6 30.4C6 33.5 8.5 36 11.6 36H15Z" fill="#06A7FF" />
          <circle cx="19.5" cy="26.5" r="3.2" fill="#FFFFFF" />
          <circle cx="28.5" cy="26.5" r="3.2" fill="#FFFFFF" />
          <circle cx="24" cy="21" r="2.6" fill="#FF4D4F" />
        </svg>
      );
    case "quark":
      return (
        <svg viewBox="0 0 48 48" fill="none" aria-hidden="true" className={cls}>
          <rect x="4" y="4" width="40" height="40" rx="11" fill="#2F6BFF" />
          <circle cx="24" cy="24" r="9.5" stroke="#FFFFFF" strokeWidth="3.6" />
          <circle cx="31.5" cy="31.5" r="3.2" fill="#5EEAD4" />
        </svg>
      );
    case "gdrive":
      return (
        <svg viewBox="0 0 48 48" fill="none" aria-hidden="true" className={cls}>
          <path d="M17.5 10H30.5L42 30H29L17.5 10Z" fill="#FBBC04" />
          <path d="M6 30L17.5 10L24 21.3L12.5 41.2L6 30Z" fill="#0F9D58" />
          <path d="M12.5 41.2L19 30H42L35.5 41.2H12.5Z" fill="#4285F4" />
        </svg>
      );
    case "dropbox":
      return (
        <svg viewBox="0 0 48 48" fill="none" aria-hidden="true" className={cls}>
          <path d="M15.5 9L5.5 15.5L15.5 22L24 15.5L15.5 9Z" fill="#0061FF" />
          <path d="M32.5 9L24 15.5L32.5 22L42.5 15.5L32.5 9Z" fill="#0061FF" />
          <path d="M5.5 28.5L15.5 35L24 28.5L15.5 22L5.5 28.5Z" fill="#0061FF" />
          <path d="M32.5 22L24 28.5L32.5 35L42.5 28.5L32.5 22Z" fill="#0061FF" />
          <path d="M15.5 37.2L24 30.8L32.5 37.2L24 42.5L15.5 37.2Z" fill="#0061FF" />
        </svg>
      );
    case "icloud":
      return (
        <svg viewBox="0 0 48 48" fill="none" aria-hidden="true" className={cls}>
          <path d="M15.2 36H34.2C38.5 36 42 32.5 42 28.2C42 24.2 38.9 20.9 35 20.5C33.8 15.3 29.2 11.5 23.7 11.5C17.4 11.5 12.2 16.6 12.1 22.9C8.6 23.7 6 26.8 6 30.5C6 33.6 8.5 36 11.6 36H15.2Z" fill="#3693F3" />
        </svg>
      );
    case "r2":
      return (
        <svg viewBox="0 0 48 48" fill="none" aria-hidden="true" className={cls}>
          <path d="M14 35.5H35.5C39.1 35.5 42 32.6 42 29C42 25.7 39.5 23 36.3 22.6C35.2 17.7 30.8 14 25.5 14C19.6 14 14.8 18.6 14.5 24.4C10.8 24.8 8 27.9 8 31.6C8 33.8 9.8 35.5 12 35.5H14Z" fill="#F38020" />
          <text x="25" y="30" textAnchor="middle" fill="#FFFFFF" fontSize="11.5" fontWeight="700" fontFamily="ui-monospace, monospace">R2</text>
        </svg>
      );
    case "minio":
      return (
        <svg viewBox="0 0 48 48" fill="none" aria-hidden="true" className={cls}>
          <rect x="4" y="4" width="40" height="40" rx="11" fill="#C72E49" />
          <path d="M13 33V16L24 26L35 16V33" stroke="#FFFFFF" strokeWidth="3.6" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
      );
    case "s3":
      return (
        <svg viewBox="0 0 48 48" fill="none" aria-hidden="true" className={cls}>
          <path d="M10 15.5C10 12.7 16.3 10.5 24 10.5C31.7 10.5 38 12.7 38 15.5V32.5C38 35.3 31.7 37.5 24 37.5C16.3 37.5 10 35.3 10 32.5V15.5Z" fill="#D97706" />
          <ellipse cx="24" cy="15.5" rx="14" ry="5" fill="#F59E0B" />
          <path d="M10 24C10 26.8 16.3 29 24 29C31.7 29 38 26.8 38 24" stroke="#FFFBEB" strokeWidth="2.4" strokeOpacity="0.85" />
        </svg>
      );
    case "openlist":
      return (
        <svg viewBox="0 0 48 48" fill="none" aria-hidden="true" className={cls}>
          <rect x="4" y="4" width="40" height="40" rx="11" fill="#4F46E5" />
          <rect x="13" y="14" width="22" height="5" rx="2.5" fill="#FFFFFF" />
          <rect x="13" y="22" width="16" height="5" rx="2.5" fill="#C7D2FE" />
          <rect x="13" y="30" width="20" height="5" rx="2.5" fill="#FFFFFF" />
        </svg>
      );
    case "rclone":
      return (
        <svg viewBox="0 0 48 48" fill="none" aria-hidden="true" className={cls}>
          <rect x="4" y="4" width="40" height="40" rx="11" fill="#0F766E" />
          <path d="M16 20A9 9 0 0 1 32 18" stroke="#FFFFFF" strokeWidth="3.2" strokeLinecap="round" />
          <path d="M32 28A9 9 0 0 1 16 30" stroke="#99F6E4" strokeWidth="3.2" strokeLinecap="round" />
          <circle cx="24" cy="24" r="3" fill="#FFFFFF" />
        </svg>
      );
    case "webdav":
      return (
        <svg viewBox="0 0 48 48" fill="none" aria-hidden="true" className={cls}>
          <circle cx="24" cy="24" r="16" fill="#0284C7" />
          <ellipse cx="24" cy="24" rx="7.5" ry="15.2" stroke="#E0F2FE" strokeWidth="2.2" />
          <path d="M9 24H39M12 16.5H36M12 31.5H36" stroke="#E0F2FE" strokeWidth="2" />
        </svg>
      );
    case "fs":
    default:
      return (
        <svg viewBox="0 0 48 48" fill="none" aria-hidden="true" className={cls}>
          <rect x="7" y="13" width="34" height="22" rx="6" fill="#5C6472" />
          <rect x="11" y="25" width="26" height="6" rx="3" fill="#374151" />
          <circle cx="32.5" cy="28" r="1.8" fill="#34D399" />
          <rect x="14" y="27" width="10" height="2" rx="1" fill="#D1D5DB" />
        </svg>
      );
  }
}

const BADGE_SIZE = {
  xs: "size-5 rounded-md p-0.5",
  sm: "size-7 rounded-lg p-1",
  md: "size-8 rounded-lg p-1",
  lg: "size-11 rounded-xl p-1.5",
} as const;

export function MountBadge({
  name,
  kind,
  brand,
  explicitBrand,
  coverUrl,
  size = "md",
  className,
  navIcon,
}: {
  name?: string | null;
  kind?: string | null;
  brand?: string | null;
  explicitBrand?: string | null;
  coverUrl?: string | null;
  size?: keyof typeof BADGE_SIZE;
  className?: string;
  navIcon?: boolean;
}) {
  const spec = resolveMountBrand({ name, kind, brand, explicitBrand });
  const [imgErr, setImgErr] = useState(false);
  useEffect(() => setImgErr(false), [coverUrl]);

  const showImg = !!coverUrl && !imgErr;
  return (
    <span
      data-mount-brand={spec.id}
      data-provider-icon={kind || spec.id}
      data-nav-mount-icon={navIcon ? (kind || spec.id) : undefined}
      style={{
        backgroundColor: showImg
          ? "var(--surface-0)"
          : `color-mix(in oklab, ${spec.color} 12%, var(--surface-1))`,
        boxShadow: `inset 0 0 0 1px color-mix(in oklab, ${spec.color} 22%, transparent)`,
      }}
      className={cx(
        "inline-flex shrink-0 items-center justify-center overflow-hidden select-none",
        BADGE_SIZE[size],
        showImg && "!p-0",
        className,
      )}
    >
      {showImg ? (
        <img
          src={coverUrl!}
          alt=""
          loading="lazy"
          decoding="async"
          draggable={false}
          onError={() => setImgErr(true)}
          className="size-full object-cover"
        />
      ) : (
        <MountBrandGlyph brand={spec.id} className="size-full" />
      )}
    </span>
  );
}

export function MountCardCover({
  name,
  kind,
  brand,
  explicitBrand,
  coverUrl,
  coverFit,
  className,
  badge,
}: {
  name?: string | null;
  kind?: string | null;
  brand?: string | null;
  explicitBrand?: string | null;
  coverUrl?: string | null;
  coverFit?: string | null;
  className?: string;
  badge?: ReactNode;
}) {
  const spec = resolveMountBrand({ name, kind, brand, explicitBrand });
  const [imgErr, setImgErr] = useState(false);
  useEffect(() => setImgErr(false), [coverUrl]);

  const showImg = !!coverUrl && !imgErr;
  const fullBleed = showImg && coverFit === "cover";

  return (
    <div
      data-mount-cover={spec.id}
      style={{
        backgroundColor: fullBleed
          ? "var(--surface-0)"
          : `color-mix(in oklab, ${spec.color} 8%, var(--panel-2))`,
      }}
      className={cx("relative flex size-full items-center justify-center overflow-hidden select-none", className)}
    >
      {fullBleed ? (
        <img
          src={coverUrl!}
          alt={name ?? spec.label}
          loading="lazy"
          decoding="async"
          draggable={false}
          onError={() => setImgErr(true)}
          className="size-full object-cover"
        />
      ) : showImg ? (
        <div className="flex size-[72px] items-center justify-center overflow-hidden rounded-2xl border border-line bg-surface-1 shadow-card">
          <img
            src={coverUrl!}
            alt={name ?? spec.label}
            loading="lazy"
            decoding="async"
            draggable={false}
            onError={() => setImgErr(true)}
            className="size-full object-contain"
          />
        </div>
      ) : (
        <div
          className="flex size-[68px] items-center justify-center rounded-2xl border bg-surface-1/90 p-3 shadow-card"
          style={{ borderColor: `color-mix(in oklab, ${spec.color} 22%, var(--line))` }}
        >
          <MountBrandGlyph brand={spec.id} className="size-11" />
        </div>
      )}

      <span
        className="pointer-events-none absolute right-2 bottom-2 inline-flex items-center gap-1 rounded-md border px-1.5 py-0.5 font-mono text-[11px] font-medium"
        style={{
          color: fullBleed ? "#ffffff" : "var(--fg-2)",
          backgroundColor: fullBleed
            ? "rgba(18,17,16,0.68)"
            : "color-mix(in oklab, var(--surface-1) 88%, transparent)",
          borderColor: fullBleed
            ? "rgba(255,255,255,0.18)"
            : `color-mix(in oklab, ${spec.color} 26%, var(--line-2))`,
        }}
      >
        <span
          className="size-1.5 shrink-0 rounded-full"
          style={{ backgroundColor: spec.color }}
          aria-hidden="true"
        />
        {badge ?? spec.shortLabel}
      </span>
    </div>
  );
}
