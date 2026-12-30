import { useMemo } from "react";
import { AudioPlayer, VideoPlayer } from "../components/MediaPlayer";
import type { FsItem } from "../lib/api";
import { photoDisplayTitle, withGalleryImgAuth, type PublicPhotoItem } from "../lib/gallery";
import { getMediaKind, shouldAttemptAudioCover } from "../lib/galleryMedia";

/**
 * Public gallery player wrapper that directly reuses DriveHub's shared VideoPlayer & AudioPlayer
 * (loading/buffering/seeking/slow-timeout/retry/error states), with zero logged-in UI entries.
 */
export function GalleryPublicPlayer({
  item,
  guestToken,
  needsAdminAuth,
  allowDownload,
  autoPlay = true,
  compact = false,
  onPlayingChange,
  onAuthRequired,
}: {
  item: PublicPhotoItem;
  guestToken: string | null;
  needsAdminAuth: boolean;
  allowDownload: boolean;
  autoPlay?: boolean;
  compact?: boolean;
  onPlayingChange?: (playing: boolean) => void;
  onAuthRequired?: () => void;
}) {
  const kind = getMediaKind(item);
  const authOpts = useMemo(
    () => ({ guestToken, needsAdminAuth: needsAdminAuth || item.hidden }),
    [guestToken, needsAdminAuth, item.hidden],
  );

  const playUrl = withGalleryImgAuth(item.play_url, authOpts);
  const posterUrl = withGalleryImgAuth(item.thumb_lg_url || item.thumb_sm_url, authOpts);
  const coverUrl = shouldAttemptAudioCover(item)
    ? withGalleryImgAuth(item.thumb_lg_url || item.thumb_sm_url, authOpts)
    : null;
  const downloadUrl = allowDownload && item.original_url ? withGalleryImgAuth(item.original_url, authOpts) : null;
  const title = photoDisplayTitle(item);

  const fsItem = useMemo<FsItem>(
    () => ({
      name: item.name,
      path: item.rel,
      is_dir: false,
      size: item.size,
      modified_unix: item.modified_unix ?? null,
    }),
    [item.name, item.rel, item.size, item.modified_unix],
  );

  if (kind === "video") {
    return (
      <VideoPlayer
        key={item.rel}
        item={fsItem}
        siblings={[]}
        active
        publicGallery={{
          srcUrl: playUrl,
          posterUrl,
          displayTitle: title,
          playable: item.playable,
          allowDownload,
          downloadUrl,
          autoPlay,
          onPlayingChange,
          onAuthRequired,
        }}
      />
    );
  }

  if (kind === "audio") {
    return (
      <AudioPlayer
        key={item.rel}
        item={fsItem}
        siblings={[]}
        onPick={() => {}}
        active
        publicGallery={{
          srcUrl: playUrl,
          coverUrl,
          hasCover: item.has_cover,
          displayTitle: title,
          durationHint: item.duration_secs,
          playable: item.playable,
          allowDownload,
          downloadUrl,
          autoPlay,
          compact,
          onPlayingChange,
          onAuthRequired,
        }}
      />
    );
  }

  return null;
}
