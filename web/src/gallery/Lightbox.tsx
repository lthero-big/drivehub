import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Check,
  ChevronLeft,
  ChevronRight,
  Download,
  Frame,
  ImageDown,
  Info,
  Loader2,
  X,
} from "lucide-react";
import {
  formatExifTokens,
  formatTakenDate,
  photoDisplayTitle,
  withGalleryImgAuth,
  type PublicPhotoItem,
} from "../lib/gallery";
import {
  formatDuration,
  galleryPlayback,
  getMediaKind,
  isImageItem,
  shouldPlayerOwnArrowKeys,
} from "../lib/galleryMedia";
import { GalleryPublicPlayer } from "./GalleryPublicPlayer";
import {
  getWatermarkFrameMetrics,
  PhotoWatermarkFrame,
  renderFramedPhotoBlob,
  triggerBlobDownload,
  useWatermarkStyle,
  WATERMARK_STYLE_LABELS,
  WATERMARK_STYLE_SHORT,
} from "./PhotoWatermarkFrame";
import { preloadGalleryImage } from "./ProgressivePhotoImg";

export function GalleryLightbox({
  items,
  index,
  onIndexChange,
  onClose,
  guestToken,
  needsAdminAuth,
  allowDownload,
  showExif,
  galleryTitle,
  onAuthRequired,
}: {
  items: PublicPhotoItem[];
  index: number;
  onIndexChange: (next: number) => void;
  onClose: () => void;
  guestToken: string | null;
  needsAdminAuth: boolean;
  allowDownload: boolean;
  showExif: boolean;
  galleryTitle?: string;
  onAuthRequired?: () => void;
}) {
  const [showInfo, setShowInfo] = useState(true);
  const [watermarkStyle, , cycleWatermarkStyle] = useWatermarkStyle();
  const [exportStatus, setExportStatus] = useState<"idle" | "busy" | "done" | "error">("idle");
  const [exportErr, setExportErr] = useState<string | null>(null);
  const [stageBox, setStageBox] = useState<{ w: number; h: number }>({ w: 0, h: 0 });
  const [measuredRatio, setMeasuredRatio] = useState<number | null>(null);
  const [mediaPlaying, setMediaPlaying] = useState(false);
  const stageRef = useRef<HTMLDivElement>(null);
  const exportTimerRef = useRef<number>(0);
  const touchSwipeRef = useRef<{ x: number; y: number; active: boolean } | null>(null);

  const item = items[index];
  const mediaKind = getMediaKind(item);
  const isImage = isImageItem(item);

  // Stop playback when lightbox unmounts
  useEffect(() => {
    return () => {
      galleryPlayback.stopAll();
    };
  }, []);

  // Reset per-item export feedback, measured aspect & playing state when navigating
  useEffect(() => {
    setMeasuredRatio(null);
    setExportStatus("idle");
    setExportErr(null);
    setMediaPlaying(false);
  }, [item?.rel]);

  useEffect(() => {
    return () => window.clearTimeout(exportTimerRef.current);
  }, []);

  // Track exact Lightbox stage box so PhotoWatermarkFrame fits any 9:16 / 3:2 / 1:1 photo with zero overflow
  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const measure = () => {
      const r = el.getBoundingClientRect();
      if (r.width > 40 && r.height > 40) {
        setStageBox({ w: Math.round(r.width), h: Math.round(r.height) });
      }
    };
    measure();
    const ro = typeof ResizeObserver === "function" ? new ResizeObserver(measure) : null;
    ro?.observe(el);
    window.addEventListener("resize", measure, { passive: true });
    return () => {
      ro?.disconnect();
      window.removeEventListener("resize", measure);
    };
  }, [showInfo, watermarkStyle]);

  useEffect(() => {
    if (!item) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        if (document.fullscreenElement) return;
        e.preventDefault();
        e.stopPropagation();
        galleryPlayback.stopAll();
        onClose();
      } else if (e.key === "ArrowLeft") {
        if (!isImage && (mediaPlaying || shouldPlayerOwnArrowKeys(e.target))) return;
        e.preventDefault();
        galleryPlayback.stopAll();
        onIndexChange((index - 1 + items.length) % items.length);
      } else if (e.key === "ArrowRight") {
        if (!isImage && (mediaPlaying || shouldPlayerOwnArrowKeys(e.target))) return;
        e.preventDefault();
        galleryPlayback.stopAll();
        onIndexChange((index + 1) % items.length);
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [item, isImage, mediaPlaying, index, items.length, onClose, onIndexChange]);

  const smSrc = item ? withGalleryImgAuth(item.thumb_sm_url, { guestToken, needsAdminAuth }) : "";
  const lgSrc = item ? withGalleryImgAuth(item.thumb_lg_url, { guestToken, needsAdminAuth }) : "";
  const origSrc = item?.original_url
    ? withGalleryImgAuth(item.original_url, { guestToken, needsAdminAuth })
    : null;

  // Quietly preload previous & next high-res image frames (only for images; never preload media streams!)
  useEffect(() => {
    if (items.length <= 1) return;
    const prev = items[(index - 1 + items.length) % items.length];
    const next = items[(index + 1) % items.length];
    if (prev && isImageItem(prev)) void preloadGalleryImage(withGalleryImgAuth(prev.thumb_lg_url, { guestToken, needsAdminAuth }));
    if (next && isImageItem(next)) void preloadGalleryImage(withGalleryImgAuth(next.thumb_lg_url, { guestToken, needsAdminAuth }));
  }, [items, index, guestToken, needsAdminAuth]);

  const handleExportFramed = useCallback(async () => {
    if (!item || exportStatus === "busy") return;
    setExportStatus("busy");
    setExportErr(null);
    window.clearTimeout(exportTimerRef.current);
    try {
      const result = await renderFramedPhotoBlob({
        item,
        primaryUrl: origSrc || lgSrc,
        fallbackUrl: lgSrc,
        styleMode: watermarkStyle,
        showExif,
        galleryTitle,
      });
      triggerBlobDownload(result.blob, result.filename);
      (window as unknown as Record<string, unknown>).__dhLastFramedExport = {
        filename: result.filename,
        width: result.width,
        height: result.height,
        size: result.blob.size,
        styleUsed: result.styleUsed,
      };
      setExportStatus("done");
      exportTimerRef.current = window.setTimeout(() => setExportStatus("idle"), 2400);
    } catch (err) {
      setExportStatus("error");
      setExportErr(err instanceof Error ? err.message : "相框图导出失败");
      exportTimerRef.current = window.setTimeout(() => {
        setExportStatus("idle");
        setExportErr(null);
      }, 3600);
    }
  }, [item, exportStatus, origSrc, lgSrc, watermarkStyle, showExif, galleryTitle]);

  const fit = useMemo(() => {
    if (!item || stageBox.w <= 0 || stageBox.h <= 0) return null;
    const rawAspect =
      measuredRatio && measuredRatio > 0
        ? measuredRatio
        : item.width && item.height && item.width > 0 && item.height > 0
          ? item.width / item.height
          : 1.33;
    const aspect = Math.max(0.38, Math.min(2.8, rawAspect));
    const isNarrowViewport = stageBox.w < 640;
    const hPad = isNarrowViewport ? 20 : items.length > 1 ? 116 : 48;
    const vPad = isNarrowViewport ? 14 : 20;
    const maxW = Math.max(180, stageBox.w - hPad);
    const maxH = Math.max(180, stageBox.h - vPad);

    const prelimCompact = isNarrowViewport || aspect < 0.78;
    let metrics = getWatermarkFrameMetrics(watermarkStyle, prelimCompact);

    let availW = Math.max(140, maxW - metrics.padSide * 2);
    let availH = Math.max(140, maxH - metrics.padTop - metrics.barH);
    let imgW = availW / availH > aspect ? availH * aspect : availW;
    let imgH = imgW / aspect;

    const compact = isNarrowViewport || prelimCompact || imgW < 400;
    if (compact !== prelimCompact) {
      metrics = getWatermarkFrameMetrics(watermarkStyle, compact);
      availW = Math.max(140, maxW - metrics.padSide * 2);
      availH = Math.max(140, maxH - metrics.padTop - metrics.barH);
      imgW = availW / availH > aspect ? availH * aspect : availW;
      imgH = imgW / aspect;
    }

    return {
      imgW: Math.round(imgW),
      imgH: Math.round(imgH),
      compact,
    };
  }, [item, stageBox.w, stageBox.h, measuredRatio, watermarkStyle, items.length]);

  if (!item) return null;

  const title = photoDisplayTitle(item);
  const dateStr = formatTakenDate(item.taken_at ?? item.modified_unix);
  const durationStr = !isImage ? formatDuration(item.duration_secs) : "";
  const exifTokens = isImage && showExif ? formatExifTokens(item.exif) : [];

  const videoStageStyle = (() => {
    if (mediaKind !== "video") return undefined;
    const ratio =
      item.width && item.height && item.width > 0 && item.height > 0
        ? Math.max(0.45, Math.min(2.4, item.width / item.height))
        : 16 / 9;
    if (stageBox.w > 0 && stageBox.h > 0) {
      const hPad = stageBox.w < 640 ? 20 : items.length > 1 ? 124 : 48;
      const vPad = stageBox.w < 640 ? 16 : 24;
      const maxW = Math.max(240, Math.min(1120, stageBox.w - hPad));
      const maxH = Math.max(200, stageBox.h - vPad);
      let w = maxW;
      let h = w / ratio;
      if (h > maxH) {
        h = maxH;
        w = h * ratio;
      }
      return { width: `${Math.round(w)}px`, height: `${Math.round(h)}px` };
    }
    return { width: "min(92vw, 960px)", aspectRatio: String(ratio) };
  })();

  const handleTouchStart = (e: React.TouchEvent<HTMLDivElement>) => {
    if (items.length <= 1 || e.touches.length !== 1) return;
    const t = e.target as HTMLElement | null;
    if (t?.closest('.mp-bar, .mp-seek, [data-testid="waveform"], input[type="range"], button, a')) return;
    touchSwipeRef.current = { x: e.touches[0].clientX, y: e.touches[0].clientY, active: true };
  };

  const handleTouchEnd = (e: React.TouchEvent<HTMLDivElement>) => {
    const sw = touchSwipeRef.current;
    touchSwipeRef.current = null;
    if (!sw || !sw.active || e.changedTouches.length === 0) return;
    const dx = e.changedTouches[0].clientX - sw.x;
    const dy = e.changedTouches[0].clientY - sw.y;
    if (Math.abs(dx) > 54 && Math.abs(dx) > Math.abs(dy) * 1.35) {
      galleryPlayback.stopAll();
      if (dx < 0) onIndexChange((index + 1) % items.length);
      else onIndexChange((index - 1 + items.length) % items.length);
    }
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label={`大图查看：${title}`}
      data-gallery-lightbox
      data-lightbox-media-kind={mediaKind}
      className="fixed inset-0 z-[90] flex flex-col bg-[#0d0c0b]/95 text-[#f2ede5] backdrop-blur-xl"
      onClick={() => {
        galleryPlayback.stopAll();
        onClose();
      }}
    >
      {/* Top bar */}
      <header
        className="flex shrink-0 items-center justify-between gap-2 px-3 py-3 sm:gap-3 sm:px-6"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="min-w-0">
          <span className="dh-gal-mono text-xs text-white/60">
            {String(index + 1).padStart(2, "0")} / {String(items.length).padStart(2, "0")}
          </span>
          <h2 className="dh-gal-serif truncate text-base font-medium text-white">{title}</h2>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          {/* Watermark frame style switcher (image-only) */}
          {isImage && (
            <button
              type="button"
              data-lightbox-frame-toggle
              data-frame-style={watermarkStyle}
              onClick={cycleWatermarkStyle}
              title={`切换相机相框风格（当前：${WATERMARK_STYLE_LABELS[watermarkStyle]}）`}
              aria-label={`相框风格：${WATERMARK_STYLE_LABELS[watermarkStyle]}`}
              className="inline-flex h-9 items-center gap-1.5 rounded-full border border-white/15 bg-white/10 px-3 text-xs font-medium text-white transition hover:bg-white/20"
            >
              <Frame className="size-3.5 shrink-0" />
              <span className="hidden sm:inline">{WATERMARK_STYLE_LABELS[watermarkStyle]}</span>
              <span className="sm:hidden">{WATERMARK_STYLE_SHORT[watermarkStyle]}</span>
            </button>
          )}

          {/* Client-side Canvas framed watermark export (image-only & download enabled) */}
          {isImage && allowDownload && (
            <button
              type="button"
              data-lightbox-export-frame
              data-export-status={exportStatus}
              disabled={exportStatus === "busy"}
              onClick={() => void handleExportFramed()}
              title="将高清图与相机相框、品牌徽标及 EXIF 参数合成为成品图导出"
              className="inline-flex h-9 items-center gap-1.5 rounded-full border border-white/20 bg-white/15 px-3 text-xs font-medium text-white transition hover:bg-white/25 disabled:opacity-60"
            >
              {exportStatus === "busy" ? (
                <Loader2 className="size-3.5 animate-spin" />
              ) : exportStatus === "done" ? (
                <Check className="size-3.5 text-emerald-300" />
              ) : (
                <ImageDown className="size-3.5" />
              )}
              <span className="hidden md:inline">
                {exportStatus === "busy"
                  ? "合成中…"
                  : exportStatus === "done"
                    ? "已导出"
                    : "导出相框图"}
              </span>
            </button>
          )}

          {allowDownload && origSrc && (
            <a
              href={origSrc}
              download={item.name}
              data-lightbox-download-original
              data-download-original
              className="inline-flex h-9 items-center gap-1.5 rounded-full border border-white/15 bg-white/10 px-3 text-xs font-medium text-white transition hover:bg-white/20"
            >
              <Download className="size-3.5" />
              <span className="hidden lg:inline">{isImage ? "下载原图" : "下载原文件"}</span>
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
            onClick={() => {
              galleryPlayback.stopAll();
              onClose();
            }}
            aria-label="关闭大图"
            data-lightbox-close
            className="inline-flex size-9 items-center justify-center rounded-full border border-white/15 bg-white/10 text-white transition hover:bg-white/20"
          >
            <X className="size-4" />
          </button>
        </div>
      </header>

      {exportErr && (
        <div
          role="alert"
          onClick={(e) => e.stopPropagation()}
          className="mx-auto mb-1 rounded-full border border-red-400/35 bg-red-500/20 px-3.5 py-1 text-xs text-red-200"
        >
          {exportErr}
        </div>
      )}

      {/* Main stage: image wrapped in PhotoWatermarkFrame OR shared VideoPlayer/AudioPlayer */}
      <div
        ref={stageRef}
        onTouchStart={handleTouchStart}
        onTouchEnd={handleTouchEnd}
        className="relative flex min-h-0 flex-1 items-center justify-center px-2.5 py-2 sm:px-14"
      >
        {items.length > 1 && (
          <button
            type="button"
            aria-label="上一项"
            data-lightbox-prev
            onClick={(e) => {
              e.stopPropagation();
              galleryPlayback.stopAll();
              onIndexChange((index - 1 + items.length) % items.length);
            }}
            className="absolute left-3 z-10 inline-flex size-10 items-center justify-center rounded-full border border-white/15 bg-black/45 text-white transition hover:bg-black/75 sm:left-5"
          >
            <ChevronLeft className="size-5" />
          </button>
        )}

        <div
          onClick={(e) => e.stopPropagation()}
          className="flex max-h-full max-w-full items-center justify-center"
          style={videoStageStyle}
        >
          {isImage ? (
            <PhotoWatermarkFrame
              item={item}
              src={lgSrc}
              placeholderSrc={smSrc}
              alt={title}
              styleMode={watermarkStyle}
              showExif={showExif}
              galleryTitle={galleryTitle}
              compact={fit?.compact ?? false}
              imgWidth={fit?.imgW}
              imgHeight={fit?.imgH}
              className="dh-lb-frame"
              onImageLoad={(e) => {
                const img = e.currentTarget;
                if (img.naturalWidth > 0 && img.naturalHeight > 0) {
                  setMeasuredRatio(img.naturalWidth / img.naturalHeight);
                }
              }}
            />
          ) : mediaKind === "video" ? (
            <div className="size-full overflow-hidden rounded-xl shadow-2xl">
              <GalleryPublicPlayer
                item={item}
                guestToken={guestToken}
                needsAdminAuth={needsAdminAuth}
                allowDownload={allowDownload}
                autoPlay
                onPlayingChange={setMediaPlaying}
                onAuthRequired={onAuthRequired}
              />
            </div>
          ) : (
            <div className="w-[min(90vw,440px)]">
              <GalleryPublicPlayer
                item={item}
                guestToken={guestToken}
                needsAdminAuth={needsAdminAuth}
                allowDownload={allowDownload}
                autoPlay
                onPlayingChange={setMediaPlaying}
                onAuthRequired={onAuthRequired}
              />
            </div>
          )}
        </div>

        {items.length > 1 && (
          <button
            type="button"
            aria-label="下一项"
            data-lightbox-next
            onClick={(e) => {
              e.stopPropagation();
              galleryPlayback.stopAll();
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
          className="shrink-0 border-t border-white/10 bg-black/35 px-5 py-3 text-sm sm:px-8"
        >
          <div className="mx-auto flex max-w-3xl flex-col gap-1.5">
            <div className="flex flex-wrap items-center gap-2 text-xs text-white/65">
              {dateStr && <span className="dh-gal-mono">{dateStr}</span>}
              {durationStr && <span className="dh-gal-mono">· {durationStr}</span>}
              {item.location_label && <span>· {item.location_label}</span>}
              {item.chapter && <span>· {item.chapter}</span>}
              {item.caption_source === "user" && (
                <span className="rounded-full border border-white/15 px-2 py-0.5 text-[10px] text-white/80">手写</span>
              )}
              {isImage && item.caption_source === "ai" && (
                <span className="rounded-full border border-white/15 px-2 py-0.5 text-[10px] text-white/80">AI</span>
              )}
            </div>
            {item.caption && (
              <p className="dh-wall-selectable text-[13.5px] leading-relaxed text-white/90">{item.caption}</p>
            )}
            {isImage && watermarkStyle === "none" && exifTokens.length > 0 && (
              <p className="dh-gal-mono text-[11px] text-white/55">{exifTokens.join(" · ")}</p>
            )}
          </div>
        </footer>
      )}
    </div>
  );
}
