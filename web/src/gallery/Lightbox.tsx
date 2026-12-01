import { useEffect, useState } from "react";
import { ChevronLeft, ChevronRight, Download, Info, X } from "lucide-react";
import {
  formatExifTokens,
  formatTakenDate,
  photoDisplayTitle,
  withGalleryImgAuth,
  type PublicPhotoItem,
} from "../lib/gallery";

export function GalleryLightbox({
  items,
  index,
  onIndexChange,
  onClose,
  guestToken,
  needsAdminAuth,
  allowDownload,
  showExif,
}: {
  items: PublicPhotoItem[];
  index: number;
  onIndexChange: (next: number) => void;
  onClose: () => void;
  guestToken: string | null;
  needsAdminAuth: boolean;
  allowDownload: boolean;
  showExif: boolean;
}) {
  const [showInfo, setShowInfo] = useState(true);
  const item = items[index];

  useEffect(() => {
    if (!item) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        onClose();
      } else if (e.key === "ArrowLeft") {
        e.preventDefault();
        onIndexChange((index - 1 + items.length) % items.length);
      } else if (e.key === "ArrowRight") {
        e.preventDefault();
        onIndexChange((index + 1) % items.length);
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [item, index, items.length, onClose, onIndexChange]);

  if (!item) return null;

  const lgSrc = withGalleryImgAuth(item.thumb_lg_url, { guestToken, needsAdminAuth });
  const origSrc = item.original_url
    ? withGalleryImgAuth(item.original_url, { guestToken, needsAdminAuth })
    : null;
  const title = photoDisplayTitle(item);
  const dateStr = formatTakenDate(item.taken_at ?? item.modified_unix);
  const exifTokens = showExif ? formatExifTokens(item.exif) : [];

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label={`大图查看：${title}`}
      data-gallery-lightbox
      className="fixed inset-0 z-[90] flex flex-col bg-[#0d0c0b]/95 text-[#f2ede5] backdrop-blur-xl"
      onClick={onClose}
    >
      {/* Top bar */}
      <header
        className="flex shrink-0 items-center justify-between gap-3 px-4 py-3 sm:px-6"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="min-w-0">
          <span className="dh-gal-mono text-xs text-white/60">
            {String(index + 1).padStart(2, "0")} / {String(items.length).padStart(2, "0")}
          </span>
          <h2 className="dh-gal-serif truncate text-base font-medium text-white">{title}</h2>
        </div>
        <div className="flex items-center gap-1.5">
          {allowDownload && origSrc && (
            <a
              href={origSrc}
              download={item.name}
              className="inline-flex h-9 items-center gap-1.5 rounded-full border border-white/15 bg-white/10 px-3.5 text-xs font-medium text-white transition hover:bg-white/20"
            >
              <Download className="size-3.5" />
              <span className="hidden sm:inline">下载原图</span>
            </a>
          )}
          <button
            type="button"
            onClick={() => setShowInfo((v) => !v)}
            aria-pressed={showInfo}
            aria-label="切换说明信息"
            className="inline-flex size-9 items-center justify-center rounded-full border border-white/15 bg-white/10 text-white transition hover:bg-white/20"
          >
            <Info className="size-4" />
          </button>
          <button
            type="button"
            onClick={onClose}
            aria-label="关闭大图"
            data-lightbox-close
            className="inline-flex size-9 items-center justify-center rounded-full border border-white/15 bg-white/10 text-white transition hover:bg-white/20"
          >
            <X className="size-4" />
          </button>
        </div>
      </header>

      {/* Main image */}
      <div className="relative flex min-h-0 flex-1 items-center justify-center px-4 py-2 sm:px-14">
        {items.length > 1 && (
          <button
            type="button"
            aria-label="上一张"
            onClick={(e) => {
              e.stopPropagation();
              onIndexChange((index - 1 + items.length) % items.length);
            }}
            className="absolute left-3 z-10 inline-flex size-10 items-center justify-center rounded-full border border-white/15 bg-black/45 text-white transition hover:bg-black/75 sm:left-5"
          >
            <ChevronLeft className="size-5" />
          </button>
        )}

        <img
          src={lgSrc}
          alt={title}
          onClick={(e) => e.stopPropagation()}
          className="max-h-full max-w-full rounded-md object-contain shadow-2xl select-none"
        />

        {items.length > 1 && (
          <button
            type="button"
            aria-label="下一张"
            onClick={(e) => {
              e.stopPropagation();
              onIndexChange((index + 1) % items.length);
            }}
            className="absolute right-3 z-10 inline-flex size-10 items-center justify-center rounded-full border border-white/15 bg-black/45 text-white transition hover:bg-black/75 sm:right-5"
          >
            <ChevronRight className="size-5" />
          </button>
        )}
      </div>

      {/* Bottom narrative strip */}
      {showInfo && (
        <footer
          onClick={(e) => e.stopPropagation()}
          className="shrink-0 border-t border-white/10 bg-black/35 px-5 py-3.5 text-sm sm:px-8"
        >
          <div className="mx-auto flex max-w-3xl flex-col gap-1.5">
            <div className="flex flex-wrap items-center gap-2 text-xs text-white/65">
              {dateStr && <span className="dh-gal-mono">{dateStr}</span>}
              {item.location_label && <span>· {item.location_label}</span>}
              {item.chapter && <span>· {item.chapter}</span>}
              {item.caption_source === "user" && (
                <span className="rounded-full border border-white/15 px-2 py-0.5 text-[10px] text-white/80">手写</span>
              )}
              {item.caption_source === "ai" && (
                <span className="rounded-full border border-white/15 px-2 py-0.5 text-[10px] text-white/80">AI</span>
              )}
            </div>
            {item.caption && (
              <p className="dh-wall-selectable text-[13.5px] leading-relaxed text-white/90">{item.caption}</p>
            )}
            {exifTokens.length > 0 && (
              <p className="dh-gal-mono text-[11px] text-white/55">{exifTokens.join(" · ")}</p>
            )}
          </div>
        </footer>
      )}
    </div>
  );
}
