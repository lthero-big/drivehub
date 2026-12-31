// Safe thumbnail image component for One-Click Film photo pickers & swap grids.
// ALWAYS loads the server-generated 480px WebP thumbnail (`/api/films/thumb`) and NEVER
// falls back to full original photo bytes on error (renders a lightweight placeholder instead).
import { useEffect, useState } from "react";
import { ImageOff } from "lucide-react";
import { filmThumbUrl } from "../lib/films";
import { cx } from "../lib/util";

export function FilmPhotoThumb({
  path,
  alt,
  className,
}: {
  path: string;
  alt: string;
  className?: string;
}) {
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    setFailed(false);
  }, [path]);

  if (failed) {
    return (
      <div
        className={cx(
          "flex h-full w-full items-center justify-center bg-surface-2 text-faint",
          className,
        )}
        role="img"
        aria-label={alt}
      >
        <ImageOff className="size-5" aria-hidden="true" />
      </div>
    );
  }

  return (
    <img
      src={filmThumbUrl(path)}
      alt={alt}
      loading="lazy"
      decoding="async"
      onError={() => setFailed(true)}
      className={cx("h-full w-full object-cover", className)}
    />
  );
}
