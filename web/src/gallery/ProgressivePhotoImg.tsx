import { useEffect, useRef, useState } from "react";

/**
 * Process-wide cache of high-res image URLs that have already been fetched and decoded.
 * Once decoded, subsequent mounts render at opacity 1 synchronously with zero flash.
 */
const decodedUrlCache = new Set<string>();
const inflightPreloads = new Map<string, Promise<void>>();

/**
 * Quietly preloads & decodes a high-res thumbnail URL into browser memory.
 * Safe to call repeatedly on hover / adjacent card changes.
 */
export function preloadGalleryImage(url: string | null | undefined): Promise<void> {
  if (!url || typeof window === "undefined") return Promise.resolve();
  if (decodedUrlCache.has(url)) return Promise.resolve();
  const existing = inflightPreloads.get(url);
  if (existing) return existing;

  const p = new Promise<void>((resolve) => {
    const img = new Image();
    img.decoding = "async";
    const finish = (ok: boolean) => {
      if (ok) decodedUrlCache.add(url);
      inflightPreloads.delete(url);
      resolve();
    };
    img.onload = () => {
      if (typeof img.decode === "function") {
        img
          .decode()
          .then(() => finish(true))
          .catch(() => finish(true));
      } else {
        finish(true);
      }
    };
    img.onerror = () => finish(false);
    img.src = url;
  });

  inflightPreloads.set(url, p);
  return p;
}

export function isGalleryImageDecoded(url: string | null | undefined): boolean {
  return Boolean(url && decodedUrlCache.has(url));
}

/**
 * Zero-flash progressive photo image:
 * Keeps the already-cached small thumbnail (`placeholderSrc`) painted underneath at frame 0,
 * then cross-fades the crisp `src` (`thumb_lg_url`) in only after `decode()` completes.
 */
export function ProgressivePhotoImg({
  src,
  placeholderSrc,
  alt,
  className = "",
  style,
  onClick,
  onLoad,
  draggable = false,
}: {
  src: string;
  placeholderSrc?: string | null;
  alt: string;
  className?: string;
  style?: React.CSSProperties;
  onClick?: (e: React.MouseEvent<HTMLImageElement>) => void;
  onLoad?: (e: React.SyntheticEvent<HTMLImageElement>) => void;
  draggable?: boolean;
}) {
  const sameUrl = !placeholderSrc || placeholderSrc === src;
  const [highResReady, setHighResReady] = useState(() => sameUrl || decodedUrlCache.has(src));
  const imgRef = useRef<HTMLImageElement>(null);
  const srcRef = useRef(src);
  srcRef.current = src;

  useEffect(() => {
    if (sameUrl || decodedUrlCache.has(src)) {
      setHighResReady(true);
      return;
    }
    const el = imgRef.current;
    if (el && el.complete && el.naturalWidth > 0) {
      decodedUrlCache.add(src);
      setHighResReady(true);
      return;
    }
    setHighResReady(false);
  }, [src, sameUrl]);

  const handleHighResLoad = (e: React.SyntheticEvent<HTMLImageElement>) => {
    const img = e.currentTarget;
    const loadedSrc = src;
    onLoad?.(e);
    if (decodedUrlCache.has(loadedSrc)) {
      setHighResReady(true);
      return;
    }
    if (typeof img.decode === "function") {
      img
        .decode()
        .catch(() => undefined)
        .finally(() => {
          decodedUrlCache.add(loadedSrc);
          if (srcRef.current === loadedSrc) {
            setHighResReady(true);
          }
        });
    } else {
      decodedUrlCache.add(loadedSrc);
      setHighResReady(true);
    }
  };

  if (sameUrl) {
    return (
      <img
        ref={imgRef}
        src={src}
        alt={alt}
        draggable={draggable}
        decoding="async"
        onClick={onClick}
        onLoad={handleHighResLoad}
        className={className}
        style={style}
      />
    );
  }

  return (
    <div className="dh-prog-img-wrap" style={style}>
      {/* Immediate frame-0 layer: already decoded in memory from resting card */}
      <img
        src={placeholderSrc}
        alt=""
        aria-hidden="true"
        draggable={false}
        decoding="sync"
        className={`dh-prog-img-base ${className}`}
      />
      {/* Crisp high-res layer: stays invisible until fully decoded, then seamlessly replaces */}
      <img
        ref={imgRef}
        src={src}
        alt={alt}
        draggable={draggable}
        decoding="async"
        onClick={onClick}
        onLoad={handleHighResLoad}
        className={`dh-prog-img-hi ${highResReady ? "dh-prog-img-ready" : ""} ${className}`}
      />
    </div>
  );
}
