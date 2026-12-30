import { useEffect, useState } from "react";
import { Film, Music, Play } from "lucide-react";
import { photoDisplayTitle, withGalleryImgAuth, type PublicPhotoItem } from "../lib/gallery";
import {
  formatDuration,
  getAudioColorCardStyle,
  getMediaKind,
  markAudioNoCover,
  shouldAttemptAudioCover,
} from "../lib/galleryMedia";
import { ProgressivePhotoImg } from "./ProgressivePhotoImg";

/**
 * Shared resting-state visual for mixed gallery items (image / video / audio).
 * - Image: delegates directly to ProgressivePhotoImg (identical to before).
 * - Video: loads cover thumbnail only (never requests media stream) with corner play + duration badge.
 * - Audio: shows embedded cover when available; otherwise renders deterministic high-contrast color card with song title.
 */
export function GalleryMediaVisual({
  item,
  guestToken,
  needsAdminAuth,
  preferLarge = false,
  compact = false,
  className = "size-full object-cover",
  draggable = false,
}: {
  item: PublicPhotoItem;
  guestToken: string | null;
  needsAdminAuth: boolean;
  preferLarge?: boolean;
  compact?: boolean;
  className?: string;
  draggable?: boolean;
}) {
  const kind = getMediaKind(item);
  const title = photoDisplayTitle(item);
  const smSrc = withGalleryImgAuth(item.thumb_sm_url, {
    guestToken,
    needsAdminAuth: needsAdminAuth || item.hidden,
  });
  const lgSrc = withGalleryImgAuth(item.thumb_lg_url, {
    guestToken,
    needsAdminAuth: needsAdminAuth || item.hidden,
  });
  const targetSrc = preferLarge ? lgSrc || smSrc : smSrc;
  const durStr = formatDuration(item.duration_secs);

  const [videoCoverErr, setVideoCoverErr] = useState(false);
  const [audioCoverErr, setAudioCoverErr] = useState(() => !shouldAttemptAudioCover(item));

  useEffect(() => {
    setVideoCoverErr(false);
    setAudioCoverErr(!shouldAttemptAudioCover(item));
  }, [item.rel, item.has_cover, item.thumb_sm_url]);

  if (kind === "image") {
    return (
      <ProgressivePhotoImg
        src={preferLarge ? lgSrc : smSrc}
        placeholderSrc={smSrc}
        alt={title}
        draggable={draggable}
        className={className}
      />
    );
  }

  if (kind === "video") {
    return (
      <div
        className="relative size-full overflow-hidden bg-[#181715]"
        data-media-kind="video"
      >
        {!videoCoverErr && targetSrc ? (
          <img
            src={targetSrc}
            alt={title}
            draggable={draggable}
            loading="lazy"
            decoding="async"
            onError={() => setVideoCoverErr(true)}
            className={className}
          />
        ) : (
          <div className="flex size-full flex-col items-center justify-center gap-2 p-3 text-white/75">
            <Film className={compact ? "size-5" : "size-8"} aria-hidden />
            {!compact && <span className="line-clamp-2 text-center text-xs">{title}</span>}
          </div>
        )}

        {/* Corner play indicator + duration */}
        <span
          data-video-badge
          className={`pointer-events-none absolute right-2 bottom-2 inline-flex items-center gap-1 rounded-full bg-black/72 font-mono font-medium text-white tabular-nums ${
            compact ? "px-1.5 py-0.5 text-[9.5px]" : "px-2 py-0.5 text-[11px]"
          }`}
        >
          <Play className={compact ? "size-2.5 fill-current" : "size-3 fill-current"} aria-hidden />
          {durStr && <span>{durStr}</span>}
        </span>
      </div>
    );
  }

  // Audio: deterministic high-contrast color card underneath; embedded cover overlaid when available.
  const style = getAudioColorCardStyle(item.name);
  const showCoverImg = !audioCoverErr && Boolean(targetSrc);

  return (
    <div
      className="relative size-full overflow-hidden"
      data-media-kind="audio"
      data-audio-card-palette={style.id}
      style={{
        background: `linear-gradient(145deg, ${style.bg}, ${style.bgEnd})`,
        color: style.ink,
      }}
    >
      {/* Deterministic color card with song title (always rendered underneath for instant display & zero flash) */}
      <div
        className={`flex size-full flex-col justify-between ${compact ? "p-2" : "p-3.5 sm:p-4"}`}
        data-audio-color-card
      >
        <div className="flex items-center justify-between gap-1">
          <span
            className={`inline-flex items-center gap-1 rounded-full font-mono font-medium tabular-nums ${
              compact ? "px-1.5 py-0.5 text-[9px]" : "px-2 py-0.5 text-[11px]"
            }`}
            style={{ background: style.badgeBg, color: style.ink }}
          >
            <Music className={compact ? "size-2.5" : "size-3"} aria-hidden />
            <span>{durStr || "音频"}</span>
          </span>
        </div>

        <div className="min-w-0">
          <p
            className={`dh-gal-serif font-semibold leading-snug ${
              compact ? "line-clamp-2 text-[11px]" : "line-clamp-3 text-[15px] sm:text-[17px]"
            }`}
            style={{ color: style.ink }}
          >
            {title}
          </p>
        </div>
      </div>

      {/* Embedded cover overlaid when available; hides cleanly on 404 audio_no_cover */}
      {showCoverImg && (
        <>
          <img
            src={targetSrc}
            alt={title}
            draggable={draggable}
            loading="lazy"
            decoding="async"
            onError={() => {
              markAudioNoCover(item.thumb_sm_url);
              setAudioCoverErr(true);
            }}
            className={`absolute inset-0 ${className}`}
          />
          <span
            data-audio-badge
            className={`pointer-events-none absolute right-2 bottom-2 inline-flex items-center gap-1 rounded-full bg-black/72 font-mono font-medium text-white tabular-nums ${
              compact ? "px-1.5 py-0.5 text-[9.5px]" : "px-2 py-0.5 text-[11px]"
            }`}
          >
            <Music className={compact ? "size-2.5" : "size-3"} aria-hidden />
            {durStr && <span>{durStr}</span>}
          </span>
        </>
      )}
    </div>
  );
}
