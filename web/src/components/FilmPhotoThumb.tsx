// Safe, viewport-gated, cancellable thumbnail component for One-Click Film photo pickers & swap grids.
// - ALWAYS loads the server-generated 480px WebP thumbnail (`/api/films/thumb`) via `filmThumb.ts`
//   (using authenticated `rawFetch` with Bearer token + directory password header).
// - Cancels queued requests immediately when the tile leaves the viewport, directory changes, or modal closes.
// - Never falls back to full original photo bytes on error; keeps already-loaded thumbnails visible
//   during 115 rate-limit cooldown and resumes cleanly once cooldown expires.
import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { ImageOff } from "lucide-react";
import { rawFetch } from "../lib/api";
import {
  cachedFilmThumb,
  filmThumbCacheKey,
  filmThumbMountOf,
  getFilmThumbRateLimit,
  getFilmThumbStateVersion,
  requestFilmThumb,
  setFilmThumbFetcher,
  subscribeFilmThumbState,
} from "../lib/filmThumb";
import { cx } from "../lib/util";

setFilmThumbFetcher(rawFetch);

export function FilmPhotoThumb({
  path,
  alt,
  size,
  modifiedUnix,
  mountKind,
  className,
}: {
  path: string;
  alt: string;
  size?: number;
  modifiedUnix?: number | null;
  mountKind?: string;
  className?: string;
}) {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const key = filmThumbCacheKey(path, size, modifiedUnix);
  const mount = filmThumbMountOf(path);

  const stateVersion = useSyncExternalStore(subscribeFilmThumbState, getFilmThumbStateVersion);
  const rateLimited = getFilmThumbRateLimit(mount) !== null;

  const [inView, setInView] = useState(false);
  const [src, setSrc] = useState<string | null>(() => cachedFilmThumb(key) ?? null);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    const cached = cachedFilmThumb(key);
    setSrc(cached ?? null);
    setFailed(cached === null);
  }, [key]);

  // Viewport proximity gating: scrolling away cancels not-yet-started requests immediately.
  useEffect(() => {
    if (src) return;
    const el = hostRef.current;
    if (!el || typeof IntersectionObserver === "undefined") {
      setInView(true);
      return;
    }
    const io = new IntersectionObserver(
      (entries) => {
        const visible = entries.some((e) => e.isIntersecting);
        setInView(visible);
      },
      { rootMargin: "200px" },
    );
    io.observe(el);
    return () => io.disconnect();
  }, [src, key]);

  // Fetch thumbnail when visible (re-triggered automatically when rate-limit cooldown expires).
  useEffect(() => {
    if (!inView || src || rateLimited) return;
    const cached = cachedFilmThumb(key);
    if (cached !== undefined) {
      setSrc(cached);
      setFailed(cached === null);
      return;
    }
    let live = true;
    setFailed(false);
    const handle = requestFilmThumb({
      path,
      size,
      modifiedUnix,
      mountKind,
    });
    handle.promise.then((url) => {
      if (!live) return;
      if (url) {
        setSrc(url);
        setFailed(false);
      } else {
        setFailed(true);
      }
    });
    return () => {
      live = false;
      handle.cancel();
    };
  }, [inView, src, rateLimited, stateVersion, key, path, size, modifiedUnix, mountKind]);

  if (src) {
    return (
      <div ref={hostRef} className={cx("h-full w-full", className)}>
        <img
          src={src}
          alt={alt}
          decoding="async"
          onError={() => {
            setSrc(null);
            setFailed(true);
          }}
          className="h-full w-full object-cover"
        />
      </div>
    );
  }

  return (
    <div
      ref={hostRef}
      className={cx(
        "flex h-full w-full items-center justify-center bg-surface-2 text-faint",
        className,
      )}
      role="img"
      aria-label={alt}
    >
      {failed ? <ImageOff className="size-5" aria-hidden="true" /> : null}
    </div>
  );
}
