import { useCallback, useEffect, useState } from "react";
import {
  formatTakenDate,
  photoDisplayTitle,
  type PublicPhotoItem,
} from "../lib/gallery";
import {
  CameraBrandMark,
  detectCameraBrand,
  drawBrandMarkOnCanvas,
  formatCameraDisplayModel,
  type DetectedCameraBrand,
} from "./cameraBrands";
import { ProgressivePhotoImg } from "./ProgressivePhotoImg";

export type WatermarkFrameStyle = "classic" | "gallery" | "none";

const FRAME_STYLE_STORAGE_KEY = "dh_gallery_frame_style";
const FRAME_STYLE_EVENT = "dh-gallery-frame-style-change";

export const WATERMARK_STYLE_ORDER: readonly WatermarkFrameStyle[] = [
  "classic",
  "gallery",
  "none",
];

export const WATERMARK_STYLE_LABELS: Record<WatermarkFrameStyle, string> = {
  classic: "经典水印框",
  gallery: "画廊装裱",
  none: "无框",
};

export const WATERMARK_STYLE_SHORT: Record<WatermarkFrameStyle, string> = {
  classic: "水印框",
  gallery: "装裱框",
  none: "无框",
};

export function readStoredWatermarkStyle(): WatermarkFrameStyle {
  if (typeof window === "undefined") return "classic";
  try {
    const v = sessionStorage.getItem(FRAME_STYLE_STORAGE_KEY);
    if (v === "classic" || v === "gallery" || v === "none") return v;
  } catch {
    // ignore private mode
  }
  return "classic";
}

export function writeStoredWatermarkStyle(next: WatermarkFrameStyle): void {
  if (typeof window === "undefined") return;
  try {
    sessionStorage.setItem(FRAME_STYLE_STORAGE_KEY, next);
  } catch {
    // ignore
  }
  window.dispatchEvent(new CustomEvent<WatermarkFrameStyle>(FRAME_STYLE_EVENT, { detail: next }));
}

export function nextWatermarkStyle(cur: WatermarkFrameStyle): WatermarkFrameStyle {
  const idx = WATERMARK_STYLE_ORDER.indexOf(cur);
  return WATERMARK_STYLE_ORDER[(idx + 1) % WATERMARK_STYLE_ORDER.length];
}

/** Shared sessionStorage-persisted watermark frame style across SpatialWall & Lightbox. */
export function useWatermarkStyle(): [
  WatermarkFrameStyle,
  (next: WatermarkFrameStyle) => void,
  () => void,
] {
  const [style, setStyleState] = useState<WatermarkFrameStyle>(() => readStoredWatermarkStyle());

  useEffect(() => {
    const onSync = (ev: Event) => {
      const detail = (ev as CustomEvent<WatermarkFrameStyle>).detail;
      if (detail === "classic" || detail === "gallery" || detail === "none") {
        setStyleState(detail);
      }
    };
    window.addEventListener(FRAME_STYLE_EVENT, onSync);
    return () => window.removeEventListener(FRAME_STYLE_EVENT, onSync);
  }, []);

  const setStyle = useCallback((next: WatermarkFrameStyle) => {
    setStyleState(next);
    writeStoredWatermarkStyle(next);
  }, []);

  const cycleStyle = useCallback(() => {
    const next = nextWatermarkStyle(readStoredWatermarkStyle());
    setStyleState(next);
    writeStoredWatermarkStyle(next);
  }, []);

  return [style, setStyle, cycleStyle];
}

export interface ExtractedWatermarkData {
  brand: DetectedCameraBrand;
  hasExif: boolean;
  primaryTitle: string;
  secondaryLine: string;
  shotParams: string[];
  shotParamText: string;
  dateStr: string;
  locationOrGallery: string;
}

/** Extract clean, null-safe camera & EXIF display fields with graceful no-EXIF fallback. */
export function extractWatermarkData(
  item: PublicPhotoItem,
  opts: { showExif: boolean; galleryTitle?: string },
): ExtractedWatermarkData {
  const dateStr = formatTakenDate(item.taken_at ?? item.modified_unix);
  const locationOrGallery = item.location_label?.trim() || opts.galleryTitle?.trim() || "";
  const title = photoDisplayTitle(item);
  const exif = opts.showExif ? item.exif : null;

  const modelStr = exif ? formatCameraDisplayModel(exif.camera_make, exif.camera_model) : "";
  const lensStr = exif?.lens_model?.trim() ?? "";

  const shotParams: string[] = [];
  if (exif?.focal_length?.trim()) shotParams.push(exif.focal_length.trim());
  if (exif?.aperture?.trim()) shotParams.push(exif.aperture.trim());
  if (exif?.shutter_speed?.trim()) shotParams.push(exif.shutter_speed.trim());
  if (exif?.iso != null && exif.iso > 0) shotParams.push(`ISO ${exif.iso}`);

  const brand = exif ? detectCameraBrand(exif.camera_make, exif.camera_model) : { id: "generic" as const, label: "" };
  const hasExif = Boolean(modelStr || lensStr || shotParams.length > 0);

  if (hasExif) {
    const secondaryParts = [lensStr, dateStr].filter(Boolean);
    return {
      brand,
      hasExif: true,
      primaryTitle: modelStr || title,
      secondaryLine: secondaryParts.join(" · ") || locationOrGallery,
      shotParams,
      shotParamText: shotParams.join("  "),
      dateStr,
      locationOrGallery,
    };
  }

  // Graceful no-EXIF gallery colophon fallback (never empty placeholders or undefined)
  return {
    brand: { id: "generic", label: "" },
    hasExif: false,
    primaryTitle: title,
    secondaryLine: [locationOrGallery, item.chapter?.trim()].filter(Boolean).join(" · "),
    shotParams: [],
    shotParamText: dateStr || locationOrGallery || "ARCHIVE PRINT",
    dateStr,
    locationOrGallery,
  };
}

/** Exact border + bottom watermark bar overhead used by adaptive sizing & layout math. */
export function getWatermarkFrameMetrics(
  frameStyle: WatermarkFrameStyle,
  compact: boolean,
): { padSide: number; padTop: number; barH: number } {
  if (frameStyle === "none") {
    return { padSide: 0, padTop: 0, barH: 0 };
  }
  if (frameStyle === "gallery") {
    return compact
      ? { padSide: 14, padTop: 14, barH: 54 }
      : { padSide: 22, padTop: 22, barH: 64 };
  }
  // classic
  return compact
    ? { padSide: 10, padTop: 10, barH: 52 }
    : { padSide: 14, padTop: 14, barH: 60 };
}

export function PhotoWatermarkFrame({
  item,
  src,
  placeholderSrc,
  alt,
  styleMode,
  showExif,
  galleryTitle,
  compact = false,
  imgWidth,
  imgHeight,
  onImageClick,
  onImageLoad,
  imgClassName = "",
  className = "",
  featuredBadge = false,
}: {
  item: PublicPhotoItem;
  src: string;
  placeholderSrc?: string | null;
  alt: string;
  styleMode: WatermarkFrameStyle;
  showExif: boolean;
  galleryTitle?: string;
  compact?: boolean;
  /** Exact image width in px when driven by adaptive card sizing (zero side whitespace). */
  imgWidth?: number;
  /** Exact image height in px when driven by adaptive card sizing. */
  imgHeight?: number;
  onImageClick?: (e: React.MouseEvent<HTMLImageElement>) => void;
  onImageLoad?: (e: React.SyntheticEvent<HTMLImageElement>) => void;
  imgClassName?: string;
  className?: string;
  featuredBadge?: boolean;
}) {
  const wm = extractWatermarkData(item, { showExif, galleryTitle });
  const isSized = typeof imgWidth === "number" && typeof imgHeight === "number" && imgWidth > 0 && imgHeight > 0;
  const metrics = getWatermarkFrameMetrics(styleMode, compact);

  if (styleMode === "none") {
    return (
      <div
        data-watermark-frame="none"
        data-watermark-compact={compact ? "true" : "false"}
        className={`dh-wm-frame dh-wm-none ${className}`}
        style={
          isSized
            ? { width: `${Math.round(imgWidth)}px`, height: `${Math.round(imgHeight)}px` }
            : undefined
        }
      >
        <div
          className="dh-wm-photo-wrap"
          style={{
            background: item.dominant_color ?? "var(--gal-bg-alt)",
            width: isSized ? `${Math.round(imgWidth)}px` : undefined,
            height: isSized ? `${Math.round(imgHeight)}px` : undefined,
          }}
        >
          <ProgressivePhotoImg
            src={src}
            placeholderSrc={placeholderSrc}
            alt={alt}
            onClick={onImageClick}
            onLoad={onImageLoad}
            draggable={false}
            className={`dh-wm-img ${imgClassName}`}
          />
          {featuredBadge && item.featured && (
            <span className="fw-badge-star dh-wm-featured" title="精选作品">
              ★
            </span>
          )}
        </div>
      </div>
    );
  }

  if (styleMode === "gallery") {
    const colophon = wm.hasExif
      ? [wm.primaryTitle, wm.shotParamText, wm.dateStr].filter(Boolean).join("  ·  ")
      : [wm.dateStr, wm.locationOrGallery].filter(Boolean).join("  ·  ");

    return (
      <figure
        data-watermark-frame="gallery"
        data-watermark-compact={compact ? "true" : "false"}
        className={`dh-wm-frame dh-wm-gallery${compact ? " dh-wm-compact" : ""} ${className}`}
        style={{
          padding: `${metrics.padTop}px ${metrics.padSide}px 0`,
          width: isSized ? `${Math.round(imgWidth + metrics.padSide * 2)}px` : undefined,
        }}
      >
        <div
          className="dh-wm-photo-wrap dh-wm-mat-recess"
          style={{
            background: item.dominant_color ?? "#e6e1d6",
            width: isSized ? `${Math.round(imgWidth)}px` : undefined,
            height: isSized ? `${Math.round(imgHeight)}px` : undefined,
          }}
        >
          <ProgressivePhotoImg
            src={src}
            placeholderSrc={placeholderSrc}
            alt={alt}
            onClick={onImageClick}
            onLoad={onImageLoad}
            draggable={false}
            className={`dh-wm-img ${imgClassName}`}
          />
          {featuredBadge && item.featured && (
            <span className="fw-badge-star dh-wm-featured" title="精选作品">
              ★
            </span>
          )}
        </div>

        <figcaption
          className="dh-wm-gallery-foot"
          style={{ height: `${metrics.barH}px` }}
        >
          <div className="dh-wm-gallery-title-row">
            {wm.brand.id !== "generic" && (
              <CameraBrandMark brand={wm.brand} height={compact ? 12 : 14} tone="light" />
            )}
            <span className="dh-wm-gallery-title" title={photoDisplayTitle(item)}>
              {photoDisplayTitle(item)}
            </span>
          </div>
          {colophon && (
            <div className="dh-wm-gallery-sub" title={colophon}>
              {colophon}
            </div>
          )}
        </figcaption>
      </figure>
    );
  }

  // Default: `classic` (picseal / semi-utils signature bottom camera parameter bar)
  const hasBrandMark = wm.brand.id !== "generic";
  return (
    <figure
      data-watermark-frame="classic"
      data-watermark-compact={compact ? "true" : "false"}
      className={`dh-wm-frame dh-wm-classic${compact ? " dh-wm-compact" : ""} ${className}`}
      style={{
        padding: `${metrics.padTop}px ${metrics.padSide}px 0`,
        width: isSized ? `${Math.round(imgWidth + metrics.padSide * 2)}px` : undefined,
      }}
    >
      <div
        className="dh-wm-photo-wrap"
        style={{
          background: item.dominant_color ?? "#e6e1d6",
          width: isSized ? `${Math.round(imgWidth)}px` : undefined,
          height: isSized ? `${Math.round(imgHeight)}px` : undefined,
        }}
      >
        <img
          src={src}
          alt={alt}
          onClick={onImageClick}
          onLoad={onImageLoad}
          draggable={false}
          className={`dh-wm-img ${imgClassName}`}
        />
        {featuredBadge && item.featured && (
          <span className="fw-badge-star dh-wm-featured" title="精选作品">
            ★
          </span>
        )}
      </div>

      <figcaption
        className="dh-wm-classic-foot"
        style={{ height: `${metrics.barH}px` }}
      >
        <div className="dh-wm-classic-left">
          <div className="dh-wm-classic-model" title={wm.primaryTitle}>
            {wm.primaryTitle}
          </div>
          {wm.secondaryLine && (
            <div className="dh-wm-classic-sub" title={wm.secondaryLine}>
              {wm.secondaryLine}
            </div>
          )}
        </div>

        <div className="dh-wm-classic-right">
          {hasBrandMark && (
            <CameraBrandMark
              brand={wm.brand}
              height={compact ? 14 : 18}
              tone="light"
            />
          )}
          {hasBrandMark && wm.shotParamText && (
            <span className="dh-wm-classic-sep" aria-hidden="true" />
          )}
          {wm.shotParamText && (
            <div className="dh-wm-classic-params-col">
              <div className="dh-wm-classic-params" title={wm.shotParamText}>
                {wm.shotParamText}
              </div>
              {wm.hasExif && wm.locationOrGallery && !compact && (
                <div className="dh-wm-classic-loc" title={wm.locationOrGallery}>
                  {wm.locationOrGallery}
                </div>
              )}
            </div>
          )}
        </div>
      </figcaption>
    </figure>
  );
}

// ============================================================================
// Pure Browser-Side Canvas Framed Photo Exporter (Zero server CPU, Zero CORS taint)
// ============================================================================

async function loadSameOriginImage(url: string): Promise<{ img: HTMLImageElement; revoke: () => void }> {
  const res = await fetch(url, { credentials: "same-origin" });
  if (!res.ok) throw new Error(`图片加载失败 (${res.status})`);
  const blob = await res.blob();
  const objUrl = URL.createObjectURL(blob);
  try {
    const img = await new Promise<HTMLImageElement>((resolve, reject) => {
      const el = new Image();
      el.onload = () => resolve(el);
      el.onerror = () => reject(new Error("图片解码失败"));
      el.src = objUrl;
    });
    return { img, revoke: () => URL.revokeObjectURL(objUrl) };
  } catch (err) {
    URL.revokeObjectURL(objUrl);
    throw err;
  }
}

function fitCanvasText(
  ctx: CanvasRenderingContext2D,
  text: string,
  maxWidth: number,
): string {
  if (maxWidth <= 0 || !text) return "";
  if (ctx.measureText(text).width <= maxWidth) return text;
  let lo = 0;
  let hi = text.length;
  while (lo < hi) {
    const mid = Math.ceil((lo + hi) / 2);
    if (ctx.measureText(`${text.slice(0, mid)}…`).width <= maxWidth) lo = mid;
    else hi = mid - 1;
  }
  return lo > 0 ? `${text.slice(0, lo)}…` : "";
}

export interface FramedExportResult {
  blob: Blob;
  filename: string;
  width: number;
  height: number;
  styleUsed: WatermarkFrameStyle;
}

/**
 * Synthesize a high-resolution camera-framed JPEG with brand vector mark & EXIF watermark
 * entirely in the browser via `<canvas>`.
 */
export async function renderFramedPhotoBlob(params: {
  item: PublicPhotoItem;
  primaryUrl: string;
  fallbackUrl?: string | null;
  styleMode: WatermarkFrameStyle;
  showExif: boolean;
  galleryTitle?: string;
}): Promise<FramedExportResult> {
  const styleUsed: WatermarkFrameStyle = params.styleMode === "none" ? "classic" : params.styleMode;
  let loaded: { img: HTMLImageElement; revoke: () => void };
  try {
    loaded = await loadSameOriginImage(params.primaryUrl);
  } catch (err) {
    if (params.fallbackUrl && params.fallbackUrl !== params.primaryUrl) {
      loaded = await loadSameOriginImage(params.fallbackUrl);
    } else {
      throw err;
    }
  }

  try {
    const { img } = loaded;
    const natW = img.naturalWidth || 1200;
    const natH = img.naturalHeight || 800;
    const maxEdge = 3600;
    const downScale = Math.min(1, maxEdge / Math.max(natW, natH));
    const drawW = Math.max(1, Math.round(natW * downScale));
    const drawH = Math.max(1, Math.round(natH * downScale));
    const shortSide = Math.min(drawW, drawH);
    const isNarrowPortrait = drawW / drawH < 0.78;

    const wm = extractWatermarkData(params.item, {
      showExif: params.showExif,
      galleryTitle: params.galleryTitle,
    });

    const padSide =
      styleUsed === "gallery"
        ? Math.round(Math.max(24, shortSide * 0.055))
        : Math.round(Math.max(16, shortSide * 0.028));
    const padTop = padSide;
    const barH =
      styleUsed === "gallery"
        ? Math.round(Math.max(92, shortSide * 0.145))
        : Math.round(Math.max(84, shortSide * (isNarrowPortrait ? 0.135 : 0.115)));

    const outW = drawW + padSide * 2;
    const outH = drawH + padTop + barH;

    const canvas = document.createElement("canvas");
    canvas.width = outW;
    canvas.height = outH;
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new Error("浏览器不支持 Canvas 2D 合成");

    // Archival museum paper backdrop
    ctx.fillStyle = styleUsed === "gallery" ? "#FAF8F3" : "#FFFFFF";
    ctx.fillRect(0, 0, outW, outH);

    // Draw full-res photograph
    ctx.drawImage(img, padSide, padTop, drawW, drawH);

    // Crisp hairline recess around photograph
    ctx.strokeStyle = "rgba(24, 22, 20, 0.10)";
    ctx.lineWidth = Math.max(1, Math.round(shortSide * 0.0014));
    ctx.strokeRect(padSide + 0.5, padTop + 0.5, drawW - 1, drawH - 1);

    const ink = "#181715";
    const muted = "#767066";
    const barCenterY = padTop + drawH + barH * 0.5;

    if (styleUsed === "gallery") {
      // Museum mat centered colophon
      const titleFontPx = Math.round(Math.max(16, barH * 0.27));
      const subFontPx = Math.round(Math.max(11, barH * 0.165));
      const titleText = photoDisplayTitle(params.item);
      const colophon = wm.hasExif
        ? [wm.primaryTitle, wm.shotParamText, wm.dateStr].filter(Boolean).join("  ·  ")
        : [wm.dateStr, wm.locationOrGallery].filter(Boolean).join("  ·  ");

      ctx.textBaseline = "middle";
      ctx.textAlign = "center";
      ctx.font = `600 ${titleFontPx}px "Songti SC", "Noto Serif SC", Georgia, serif`;
      ctx.fillStyle = ink;
      const fittedTitle = fitCanvasText(ctx, titleText, drawW * 0.88);
      ctx.fillText(fittedTitle, outW / 2, barCenterY - barH * 0.14);

      if (colophon) {
        ctx.font = `500 ${subFontPx}px ui-monospace, "SF Mono", Menlo, monospace`;
        ctx.fillStyle = muted;
        const fittedSub = fitCanvasText(ctx, colophon, drawW * 0.92);
        ctx.fillText(fittedSub, outW / 2, barCenterY + barH * 0.21);
      }
    } else {
      // Classic camera EXIF parameter footer (picseal / semi-utils)
      const innerLeft = padSide + Math.round(barH * 0.08);
      const innerRight = outW - padSide - Math.round(barH * 0.08);
      const innerW = innerRight - innerLeft;

      const modelPx = Math.round(Math.max(14, barH * (isNarrowPortrait ? 0.25 : 0.27)));
      const subPx = Math.round(Math.max(10, barH * (isNarrowPortrait ? 0.16 : 0.175)));
      const paramPx = Math.round(Math.max(12, barH * (isNarrowPortrait ? 0.195 : 0.22)));
      const markH = Math.round(Math.max(16, barH * (isNarrowPortrait ? 0.28 : 0.34)));

      // Measure right block first so left & right never collide
      ctx.font = `600 ${paramPx}px ui-monospace, "SF Mono", Menlo, monospace`;
      const paramText = wm.shotParamText;
      const paramW = paramText ? ctx.measureText(paramText).width : 0;

      // Estimate brand width by drawing onto a quick measure pass or placing right-aligned
      const hasBrand = wm.brand.id !== "generic";
      const sepGap = Math.round(barH * 0.17);
      // Approximate brand width cleanly with a scratch offscreen measure
      let brandW = 0;
      if (hasBrand) {
        ctx.save();
        ctx.globalAlpha = 0;
        brandW = drawBrandMarkOnCanvas(ctx, wm.brand, -9999, -9999, markH, ink);
        ctx.restore();
      }
      const rightBlockW =
        (brandW > 0 ? brandW : 0) +
        (brandW > 0 && paramW > 0 ? sepGap * 2 + 1 : 0) +
        paramW;

      const maxLeftW = Math.max(innerW * 0.36, innerW - rightBlockW - barH * 0.25);

      // Left block: Model + Lens/Date
      ctx.textBaseline = "middle";
      ctx.textAlign = "left";
      ctx.font = `700 ${modelPx}px -apple-system, "Helvetica Neue", Arial, sans-serif`;
      ctx.fillStyle = ink;
      const fittedModel = fitCanvasText(ctx, wm.primaryTitle, maxLeftW);
      const hasSub = Boolean(wm.secondaryLine);
      ctx.fillText(fittedModel, innerLeft, hasSub ? barCenterY - barH * 0.14 : barCenterY);

      if (hasSub) {
        ctx.font = `400 ${subPx}px -apple-system, "Helvetica Neue", Arial, sans-serif`;
        ctx.fillStyle = muted;
        const fittedSub = fitCanvasText(ctx, wm.secondaryLine, maxLeftW);
        ctx.fillText(fittedSub, innerLeft, barCenterY + barH * 0.19);
      }

      // Right block: Brand Mark | Shot Params
      let curX = innerRight - rightBlockW;
      if (hasBrand && brandW > 0) {
        drawBrandMarkOnCanvas(ctx, wm.brand, curX, barCenterY, markH, ink);
        curX += brandW;
      }
      if (hasBrand && brandW > 0 && paramW > 0) {
        curX += sepGap;
        const divH = Math.round(barH * 0.42);
        ctx.fillStyle = "rgba(24, 22, 20, 0.18)";
        ctx.fillRect(curX, barCenterY - divH / 2, Math.max(1, Math.round(shortSide * 0.0014)), divH);
        curX += sepGap + 1;
      }
      if (paramText) {
        ctx.textBaseline = "middle";
        ctx.textAlign = "left";
        ctx.font = `600 ${paramPx}px ui-monospace, "SF Mono", Menlo, monospace`;
        ctx.fillStyle = ink;
        const hasLoc = wm.hasExif && Boolean(wm.locationOrGallery) && !isNarrowPortrait;
        ctx.fillText(paramText, curX, hasLoc ? barCenterY - barH * 0.13 : barCenterY);
        if (hasLoc) {
          ctx.font = `400 ${subPx}px -apple-system, "Helvetica Neue", Arial, sans-serif`;
          ctx.fillStyle = muted;
          ctx.fillText(fitCanvasText(ctx, wm.locationOrGallery, paramW + 24), curX, barCenterY + barH * 0.19);
        }
      }
    }

    const blob = await new Promise<Blob>((resolve, reject) => {
      canvas.toBlob(
        (b) => (b ? resolve(b) : reject(new Error("相框图导出失败"))),
        "image/jpeg",
        0.94,
      );
    });

    const stem = params.item.name.replace(/\.[^.]+$/, "") || "photo";
    const filename = `${stem}_${styleUsed}_framed.jpg`;
    return { blob, filename, width: outW, height: outH, styleUsed };
  } finally {
    loaded.revoke();
  }
}

export function triggerBlobDownload(blob: Blob, filename: string): void {
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  a.style.display = "none";
  document.body.appendChild(a);
  a.click();
  document.body.removeChild(a);
  window.setTimeout(() => URL.revokeObjectURL(url), 4000);
}
