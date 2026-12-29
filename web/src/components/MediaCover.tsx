// Image / video / PDF cover with viewport-gated lazy loading, cancellation, and tag-driven blur.
import { useEffect, useRef, useState, type ReactNode } from "react";
import { fileUrl, rawFetch } from "../lib/api";
import { cachedPdfPoster, pdfPosterOf } from "../lib/pdf";
import { isBlurred, type Tag } from "../lib/tags";
import { cx, kindOf } from "../lib/util";
import { cachedVideoCover, coverCacheKey, requestVideoCover, setVideoCoverFetcher } from "../lib/videoCover";
import { FileIcon } from "./FileIcon";

setVideoCoverFetcher(rawFetch);

export function MediaCover({
  path,
  name,
  size,
  modifiedUnix,
  mountKind,
  tags,
  alt,
  className,
  imgClass,
  iconClass = "size-12",
}: {
  path: string;
  name: string;
  size?: number;
  modifiedUnix?: number | null;
  mountKind?: string;
  tags?: Tag[];
  alt?: string;
  className?: string;
  imgClass?: string;
  iconClass?: string;
}) {
  const kind = kindOf(name);
  const blur = isBlurred(tags);
  const hostRef = useRef<HTMLDivElement | null>(null);
  const videoKey = kind === "video" ? coverCacheKey(path, size, modifiedUnix, 480) : "";

  const initialPoster = () => {
    if (kind === "pdf") return cachedPdfPoster(path) ?? null;
    if (kind === "video") return cachedVideoCover(videoKey) ?? null;
    return null;
  };

  const [inView, setInView] = useState(() => kind !== "pdf" && kind !== "video");
  const [poster, setPoster] = useState<string | null>(initialPoster);
  const [loading, setLoading] = useState<boolean>(false);
  const [imgErr, setImgErr] = useState(false);

  useEffect(() => {
    setImgErr(false);
    const cached =
      kind === "pdf"
        ? (cachedPdfPoster(path) ?? null)
        : kind === "video"
          ? (cachedVideoCover(videoKey) ?? null)
          : null;
    setPoster(cached);
    setLoading(false);
    setInView(kind !== "pdf" && kind !== "video");
  }, [kind, path, videoKey]);

  // Observe viewport proximity for both video covers and PDF page-1 thumbnails.
  // For videos, leaving the viewport before a queued request finishes flips `inView` back
  // to false so the pending request is cancelled immediately during fast scrolling.
  useEffect(() => {
    if (kind !== "pdf" && kind !== "video") return;
    if (kind === "pdf" && inView) return;
    if (kind === "video" && poster) return;
    const el = hostRef.current;
    if (!el || typeof IntersectionObserver === "undefined") {
      setInView(true);
      return;
    }
    const io = new IntersectionObserver(
      (entries) => {
        const visible = entries.some((e) => e.isIntersecting);
        if (kind === "pdf") {
          if (visible) {
            setInView(true);
            io.disconnect();
          }
        } else {
          setInView(visible);
        }
      },
      { rootMargin: "200px" },
    );
    io.observe(el);
    return () => io.disconnect();
  }, [kind, inView, poster]);

  useEffect(() => {
    if (kind === "video") {
      if (!inView || poster) {
        setLoading(false);
        return;
      }
      const cached = cachedVideoCover(videoKey);
      if (cached !== undefined) {
        setPoster(cached);
        setLoading(false);
        return;
      }
      let live = true;
      setLoading(true);
      const handle = requestVideoCover({
        path,
        size,
        modifiedUnix,
        maxEdge: 480,
        mountKind,
      });
      handle.promise.then((u) => {
        if (!live) return;
        setPoster(u);
        setLoading(false);
      });
      return () => {
        live = false;
        handle.cancel();
      };
    }
    if (kind === "pdf" && inView) {
      if (cachedPdfPoster(path) !== undefined) return;
      let live = true;
      pdfPosterOf(path).then((u) => {
        if (live) setPoster(u);
      });
      return () => {
        live = false;
      };
    }
  }, [kind, path, size, modifiedUnix, mountKind, videoKey, poster, inView]);

  const fallback = <FileIcon name={name} isDir={false} className={iconClass} />;
  const img = (src: string, extraCls?: string) => (
    <img
      src={src}
      alt={alt ?? ""}
      loading="lazy"
      decoding="async"
      draggable={false}
      onError={() => setImgErr(true)}
      className={cx("size-full object-cover transition-opacity duration-200", extraCls, imgClass)}
    />
  );
  const coverState =
    kind === "video"
      ? poster && !imgErr
        ? "loaded"
        : loading
          ? "loading"
          : "fallback"
      : undefined;

  const frame = (child: ReactNode) => (
    <div
      ref={hostRef}
      className={cx("dh-cover flex items-center justify-center", blur && "dh-cover-blur", className)}
      data-cover={kind}
      data-cover-state={coverState}
      data-blur={blur ? "" : undefined}
    >
      {child}
      {blur && <span className="dh-cover-hint">已模糊</span>}
    </div>
  );
  if (kind === "image") return frame(imgErr ? fallback : img(fileUrl(path)));
  if (kind === "video") return frame(poster && !imgErr ? img(poster) : fallback);
  if (kind === "pdf") return frame(poster && !imgErr ? img(poster, "object-top bg-white") : fallback);
  return fallback;
}
