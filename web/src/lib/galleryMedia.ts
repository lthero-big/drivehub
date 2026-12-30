// Pure gallery mixed-media utilities: type classification, filtering, deterministic
// high-contrast audio color cards, mutual-exclusion playback coordinator, HTTP 429/error
// probing, form defaults, 115 mount detection, and 3D corridor canvas drawing helpers.

import type { GalleryMediaKind, PublicPhotoItem } from "./gallery";

export type GalleryMediaFilter = "all" | GalleryMediaKind;

export interface MediaTypeCounts {
  total: number;
  image: number;
  video: number;
  audio: number;
}

export interface MediaFilterOption {
  value: GalleryMediaFilter;
  label: string;
  count: number;
}

export function getMediaKind(item: { media_kind?: string | null } | null | undefined): GalleryMediaKind {
  const k = item?.media_kind;
  if (k === "video" || k === "audio") return k;
  return "image";
}

export function isImageItem(item: Pick<PublicPhotoItem, "media_kind"> | null | undefined): boolean {
  return getMediaKind(item) === "image";
}

export function isVideoItem(item: Pick<PublicPhotoItem, "media_kind"> | null | undefined): boolean {
  return getMediaKind(item) === "video";
}

export function isAudioItem(item: Pick<PublicPhotoItem, "media_kind"> | null | undefined): boolean {
  return getMediaKind(item) === "audio";
}

/** Formats duration in seconds to `m:ss` or `h:mm:ss`. Returns `""` when unknown or <= 0. */
export function formatDuration(secs: number | null | undefined): string {
  if (secs == null || !Number.isFinite(secs) || secs <= 0) return "";
  const total = Math.round(secs);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) {
    return `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
  }
  return `${m}:${String(s).padStart(2, "0")}`;
}

export function computeMediaTypeCounts(items: readonly Pick<PublicPhotoItem, "media_kind">[]): MediaTypeCounts {
  let image = 0;
  let video = 0;
  let audio = 0;
  for (const it of items) {
    const k = getMediaKind(it);
    if (k === "video") video++;
    else if (k === "audio") audio++;
    else image++;
  }
  return { total: items.length, image, video, audio };
}

/**
 * Returns filter bar options only when the gallery actually contains video or audio.
 * Image-only galleries return `[]` so the UI remains identical to before.
 */
export function getAvailableMediaFilterOptions(
  items: readonly Pick<PublicPhotoItem, "media_kind">[],
): MediaFilterOption[] {
  const counts = computeMediaTypeCounts(items);
  if (counts.video === 0 && counts.audio === 0) return [];
  const opts: MediaFilterOption[] = [{ value: "all", label: "全部", count: counts.total }];
  if (counts.image > 0) opts.push({ value: "image", label: "图片", count: counts.image });
  if (counts.video > 0) opts.push({ value: "video", label: "视频", count: counts.video });
  if (counts.audio > 0) opts.push({ value: "audio", label: "音频", count: counts.audio });
  return opts;
}

export function filterGalleryItems<T extends Pick<PublicPhotoItem, "media_kind">>(
  items: readonly T[],
  filter: GalleryMediaFilter,
): T[] {
  if (filter === "all") return items.slice();
  return items.filter((it) => getMediaKind(it) === filter);
}

// ============================================================================
// Deterministic High-Contrast Audio Color Cards (WCAG AA/AAA >= 6.5:1)
// ============================================================================

export interface AudioColorCardStyle {
  id: string;
  bg: string;
  bgEnd: string;
  ink: string;
  inkMuted: string;
  badgeBg: string;
  accent: string;
}

/**
 * Curated archival editorial palette for audio tracks without embedded covers.
 * Every background pair is calibrated so `#faf7f2` text exceeds 6.5:1 WCAG contrast.
 */
export const AUDIO_CARD_PALETTE: readonly AudioColorCardStyle[] = [
  { id: "indigo", bg: "#1f2a44", bgEnd: "#151d30", ink: "#faf7f2", inkMuted: "#d5dce8", badgeBg: "rgba(250,247,242,0.14)", accent: "#9fb7e8" },
  { id: "terracotta", bg: "#5e291e", bgEnd: "#411a12", ink: "#faf7f2", inkMuted: "#ecd7d1", badgeBg: "rgba(250,247,242,0.14)", accent: "#e8a894" },
  { id: "moss", bg: "#1f3a2e", bgEnd: "#14271e", ink: "#faf7f2", inkMuted: "#cfe2d8", badgeBg: "rgba(250,247,242,0.14)", accent: "#92cba8" },
  { id: "plum", bg: "#44223b", bgEnd: "#2e1528", ink: "#faf7f2", inkMuted: "#e4d1df", badgeBg: "rgba(250,247,242,0.14)", accent: "#d8a0cb" },
  { id: "petrol", bg: "#193845", bgEnd: "#102630", ink: "#faf7f2", inkMuted: "#cde0e8", badgeBg: "rgba(250,247,242,0.14)", accent: "#8bc5db" },
  { id: "ochre", bg: "#4e3617", bgEnd: "#36240e", ink: "#faf7f2", inkMuted: "#e8dcc8", badgeBg: "rgba(250,247,242,0.14)", accent: "#e2be7d" },
  { id: "crimson", bg: "#5a1e2b", bgEnd: "#3d131c", ink: "#faf7f2", inkMuted: "#ebd2d7", badgeBg: "rgba(250,247,242,0.14)", accent: "#e59aa9" },
  { id: "slate", bg: "#29323c", bgEnd: "#1b2229", ink: "#faf7f2", inkMuted: "#d5dce3", badgeBg: "rgba(250,247,242,0.14)", accent: "#a3b5c9" },
  { id: "olive", bg: "#353c1e", bgEnd: "#242913", ink: "#faf7f2", inkMuted: "#dde2ce", badgeBg: "rgba(250,247,242,0.14)", accent: "#bcc988" },
  { id: "cedar", bg: "#4b2c20", bgEnd: "#331c14", ink: "#faf7f2", inkMuted: "#e6d8d2", badgeBg: "rgba(250,247,242,0.14)", accent: "#d9aa94" },
  { id: "prussian", bg: "#182e46", bgEnd: "#0f1f31", ink: "#faf7f2", inkMuted: "#cddbe8", badgeBg: "rgba(250,247,242,0.14)", accent: "#8cb6e0" },
  { id: "espresso", bg: "#382924", bgEnd: "#251a17", ink: "#faf7f2", inkMuted: "#e0d6d2", badgeBg: "rgba(250,247,242,0.14)", accent: "#cfaea3" },
];

/** Stable 32-bit FNV-1a hash of a filename. */
export function hashFilename(name: string): number {
  let h = 2166136261;
  for (let i = 0; i < name.length; i++) {
    h ^= name.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return h >>> 0;
}

/** Deterministically maps a filename to a high-contrast archival color card palette entry. */
export function getAudioColorCardStyle(filename: string): AudioColorCardStyle {
  const key = filename.trim() || "audio";
  const idx = hashFilename(key) % AUDIO_CARD_PALETTE.length;
  return AUDIO_CARD_PALETTE[idx];
}

function parseHexRgb(hex: string): [number, number, number] {
  const clean = hex.trim().replace(/^#/, "");
  const n = parseInt(clean, 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}

/** WCAG 2.1 relative luminance for an sRGB `#rrggbb` color. */
export function relativeLuminance(hex: string): number {
  const [r, g, b] = parseHexRgb(hex).map((v) => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

/** WCAG 2.1 contrast ratio between two `#rrggbb` colors (range 1..21). */
export function contrastRatio(hexA: string, hexB: string): number {
  const la = relativeLuminance(hexA);
  const lb = relativeLuminance(hexB);
  const hi = Math.max(la, lb);
  const lo = Math.min(la, lb);
  return (hi + 0.05) / (lo + 0.05);
}

// ============================================================================
// Runtime Audio No-Cover Cache (avoids repeated 404 requests across views)
// ============================================================================

const audioNoCoverKeys = new Set<string>();

export function markAudioNoCover(key: string): void {
  if (key) audioNoCoverKeys.add(key);
}

export function isAudioNoCoverCached(key: string): boolean {
  return key ? audioNoCoverKeys.has(key) : false;
}

export function shouldAttemptAudioCover(
  item: Pick<PublicPhotoItem, "media_kind" | "has_cover" | "thumb_sm_url">,
): boolean {
  if (!isAudioItem(item)) return true;
  if (item.has_cover === false) return false;
  if (isAudioNoCoverCached(item.thumb_sm_url)) return false;
  return Boolean(item.thumb_sm_url);
}

// ============================================================================
// Mutual-Exclusion Playback Coordinator for Public Galleries
// ============================================================================

export interface GalleryPlaybackHandle {
  stop: () => void;
}

export interface GalleryPlaybackCoordinator {
  activate: (id: string, handle: GalleryPlaybackHandle) => void;
  stop: (id: string) => void;
  stopAll: () => void;
  getActiveId: () => string | null;
  getActiveCount: () => number;
}

export function createGalleryPlaybackCoordinator(): GalleryPlaybackCoordinator {
  const handles = new Map<string, GalleryPlaybackHandle>();
  let activeId: string | null = null;

  const safeStop = (h: GalleryPlaybackHandle | undefined) => {
    if (!h) return;
    try {
      h.stop();
    } catch {
      // ignore teardown errors
    }
  };

  return {
    activate(id, handle) {
      for (const [otherId, otherHandle] of [...handles.entries()]) {
        if (otherId !== id) {
          handles.delete(otherId);
          safeStop(otherHandle);
        }
      }
      handles.set(id, handle);
      activeId = id;
    },
    stop(id) {
      const h = handles.get(id);
      handles.delete(id);
      if (activeId === id) activeId = null;
      safeStop(h);
    },
    stopAll() {
      const entries = [...handles.entries()];
      handles.clear();
      activeId = null;
      for (const [, h] of entries) {
        safeStop(h);
      }
    },
    getActiveId: () => activeId,
    getActiveCount: () => handles.size,
  };
}

export const galleryPlayback = createGalleryPlaybackCoordinator();

// ============================================================================
// Play Error Probing (429 concurrency limit vs unsupported format vs auth/net)
// ============================================================================

export type GalleryPlayProbeResult =
  | { kind: "rate_limited"; message: string; retryAfterSecs?: number }
  | { kind: "auth_required"; message: string }
  | { kind: "unavailable"; message: string }
  | { kind: "unsupported"; message: string }
  | { kind: "network"; message: string };

/**
 * Performs ONE lightweight `Range: bytes=0-0` probe ONLY after a media element errors,
 * so we can accurately surface HTTP 429 concurrency messages from the server without
 * auto-retrying or downloading full media bytes.
 */
export async function probeGalleryPlayError(
  playUrl: string,
  signal?: AbortSignal,
): Promise<GalleryPlayProbeResult> {
  if (!playUrl) {
    return { kind: "unavailable", message: "当前无法获取播放地址" };
  }
  const ctrl = new AbortController();
  const onOuterAbort = () => ctrl.abort();
  signal?.addEventListener("abort", onOuterAbort, { once: true });
  try {
    const res = await fetch(playUrl, {
      method: "GET",
      headers: { Range: "bytes=0-0" },
      signal: ctrl.signal,
    });
    if (res.status === 429) {
      const retryHdr = res.headers.get("retry-after");
      const retryAfterSecs = retryHdr ? Number.parseInt(retryHdr, 10) : NaN;
      const body = (await res.json().catch(() => null)) as { error?: string } | null;
      const fallbackMsg =
        Number.isFinite(retryAfterSecs) && retryAfterSecs > 0
          ? `当前播放人数已满，请 ${retryAfterSecs} 秒后重试`
          : "当前播放人数已满，请稍后重试";
      return {
        kind: "rate_limited",
        message: body?.error?.trim() || fallbackMsg,
        retryAfterSecs: Number.isFinite(retryAfterSecs) && retryAfterSecs > 0 ? retryAfterSecs : undefined,
      };
    }
    if (res.status === 401) {
      const body = (await res.json().catch(() => null)) as { need_password?: boolean; error?: string } | null;
      if (body?.need_password) {
        return { kind: "auth_required", message: "展厅访问凭证已失效，请重新输入密码解锁" };
      }
      return { kind: "unavailable", message: body?.error?.trim() || "暂无播放权限" };
    }
    if (res.status === 403 || res.status === 404 || res.status === 400) {
      const body = (await res.json().catch(() => null)) as { error?: string } | null;
      return {
        kind: "unavailable",
        message: body?.error?.trim() || "该媒体暂不可播放或已关闭访问",
      };
    }
    if (res.ok || res.status === 206) {
      // Server delivered media bytes fine -> browser cannot decode this format/codec.
      try {
        await res.body?.cancel();
      } catch {
        // ignore cancel errors
      }
      return {
        kind: "unsupported",
        message: "当前浏览器不支持播放此视频或音频格式",
      };
    }
    return {
      kind: "network",
      message: `加载失败（HTTP ${res.status}），请点击重试`,
    };
  } catch {
    if (typeof navigator !== "undefined" && !navigator.onLine) {
      return { kind: "network", message: "网络已断开，请检查连接后重试" };
    }
    return { kind: "network", message: "网络连接中断，请点击重试" };
  } finally {
    signal?.removeEventListener("abort", onOuterAbort);
  }
}

// ============================================================================
// Form Defaults & 115 Mount Detection
// ============================================================================

export const DEFAULT_GALLERY_FORM_VALUES = {
  default_view: "wall",
  theme: "auto",
  visibility: "public",
  sort_order: "taken_desc",
  allow_download: false,
  include_videos: false,
  include_audio: false,
  strip_gps: true,
  show_exif: true,
  recursive: true,
  enabled: true,
} as const;

export interface MountPathHint {
  name: string;
  path?: string;
  mount_kind?: string | null;
}

/**
 * Returns true if `rootPath` (e.g. `/115/Videos` or `/my115/Album`) resolves to a mount
 * whose `mount_kind` is `p115` / `115`.
 */
export function isP115RootPath(rootPath: string, mounts: readonly MountPathHint[]): boolean {
  const seg = rootPath.trim().replace(/^\/+/, "").split("/")[0] ?? "";
  if (!seg) return false;
  for (const m of mounts) {
    const mName = m.name.replace(/^\/+|\/+$/g, "");
    const mSeg = m.path ? m.path.replace(/^\/+/, "").split("/")[0] ?? "" : mName;
    if (mName === seg || mSeg === seg) {
      const kind = (m.mount_kind ?? "").toLowerCase();
      return kind === "p115" || kind === "115";
    }
  }
  return false;
}

// ============================================================================
// Keyboard Conflict Guard (Playing Media vs Gallery Prev/Next Navigation)
// ============================================================================

/**
 * Returns true when an active public gallery media player should own arrow/space keys
 * instead of the gallery view or Lightbox switching items.
 */
export function shouldPlayerOwnArrowKeys(target: EventTarget | null): boolean {
  if (typeof document === "undefined") return false;
  if (document.querySelector('[data-gallery-media-player][data-gallery-media-playing="true"]')) {
    return true;
  }
  const el = target instanceof HTMLElement ? target : null;
  if (!el) return false;
  if (el.closest('[data-gallery-media-player] [role="slider"], [data-gallery-media-player] input[type="range"]')) {
    return true;
  }
  return false;
}

// ============================================================================
// Canvas Drawing Helpers for 3D Corridor (WebGL POT textures + 2D Fallback)
// ============================================================================

/** Draws a clean audio color card (with note glyph, song title & duration) onto a 2D canvas context. */
export function drawAudioCardToCanvas(
  ctx: CanvasRenderingContext2D,
  w: number,
  h: number,
  opts: { filename: string; title: string; durationSecs?: number | null },
): void {
  const style = getAudioColorCardStyle(opts.filename);
  const grad = ctx.createLinearGradient(0, 0, w, h);
  grad.addColorStop(0, style.bg);
  grad.addColorStop(1, style.bgEnd);
  ctx.fillStyle = grad;
  ctx.fillRect(0, 0, w, h);

  // Subtle decorative vinyl-ring arc in the upper-right
  ctx.save();
  ctx.strokeStyle = "rgba(250, 247, 242, 0.09)";
  ctx.lineWidth = Math.max(1.5, Math.min(w, h) * 0.008);
  const cx = w * 0.78;
  const cy = h * 0.24;
  const baseR = Math.min(w, h) * 0.16;
  for (let i = 1; i <= 3; i++) {
    ctx.beginPath();
    ctx.arc(cx, cy, baseR * i * 0.68, 0, Math.PI * 2);
    ctx.stroke();
  }
  ctx.restore();

  const pad = Math.round(Math.min(w, h) * 0.1);

  // Top-left audio pill
  const pillFont = Math.max(12, Math.round(Math.min(w, h) * 0.048));
  ctx.save();
  ctx.font = `600 ${pillFont}px "PingFang SC","Noto Sans SC",system-ui,sans-serif`;
  const dur = formatDuration(opts.durationSecs);
  const badgeText = dur ? `♪  ${dur}` : "♪  音频";
  const tw = ctx.measureText(badgeText).width;
  const px = pad;
  const py = pad;
  const pw = tw + pillFont * 1.3;
  const ph = pillFont * 1.8;
  ctx.fillStyle = style.badgeBg;
  ctx.beginPath();
  ctx.roundRect(px, py, pw, ph, ph / 2);
  ctx.fill();
  ctx.fillStyle = style.ink;
  ctx.textBaseline = "middle";
  ctx.fillText(badgeText, px + pillFont * 0.65, py + ph / 2 + 0.5);
  ctx.restore();

  // Centered/lower-left wrapped song title
  const titleFont = Math.max(16, Math.round(Math.min(w, h) * 0.082));
  ctx.save();
  ctx.fillStyle = style.ink;
  ctx.font = `600 ${titleFont}px "Songti SC","Noto Serif SC",Georgia,serif`;
  ctx.textBaseline = "alphabetic";
  const maxW = w - pad * 2;
  const chars = Array.from(opts.title || opts.filename);
  const lines: string[] = [];
  let cur = "";
  for (const ch of chars) {
    const test = cur + ch;
    if (ctx.measureText(test).width > maxW && cur) {
      lines.push(cur);
      cur = ch;
      if (lines.length === 2) break;
    } else {
      cur = test;
    }
  }
  if (cur && lines.length < 3) {
    let last = cur;
    if (lines.length === 2) {
      while (last.length > 1 && ctx.measureText(`${last}…`).width > maxW) {
        last = last.slice(0, -1);
      }
      if (last !== cur) last += "…";
    }
    lines.push(last);
  }
  const lineH = titleFont * 1.32;
  const startY = h - pad - (lines.length - 1) * lineH;
  lines.forEach((ln, idx) => {
    ctx.fillText(ln, pad, startY + idx * lineH);
  });
  ctx.restore();
}

/** Draws a dark fallback video card when a video thumbnail is unavailable. */
export function drawVideoFallbackToCanvas(
  ctx: CanvasRenderingContext2D,
  w: number,
  h: number,
  opts: { title: string; durationSecs?: number | null },
): void {
  const grad = ctx.createLinearGradient(0, 0, 0, h);
  grad.addColorStop(0, "#242220");
  grad.addColorStop(1, "#141311");
  ctx.fillStyle = grad;
  ctx.fillRect(0, 0, w, h);

  // Center play glyph circle
  const r = Math.max(18, Math.min(w, h) * 0.12);
  ctx.save();
  ctx.fillStyle = "rgba(255,255,255,0.16)";
  ctx.beginPath();
  ctx.arc(w / 2, h / 2, r, 0, Math.PI * 2);
  ctx.fill();
  ctx.fillStyle = "#faf7f2";
  ctx.beginPath();
  ctx.moveTo(w / 2 - r * 0.28, h / 2 - r * 0.4);
  ctx.lineTo(w / 2 + r * 0.46, h / 2);
  ctx.lineTo(w / 2 - r * 0.28, h / 2 + r * 0.4);
  ctx.closePath();
  ctx.fill();
  ctx.restore();

  drawMediaBadgeOnCanvas(ctx, w, h, "video", opts.durationSecs);
}

/** Draws a compact corner badge (play + duration for video; note + duration for audio cover) on a canvas. */
export function drawMediaBadgeOnCanvas(
  ctx: CanvasRenderingContext2D,
  w: number,
  h: number,
  kind: "video" | "audio",
  durationSecs?: number | null,
): void {
  const dur = formatDuration(durationSecs);
  const label = kind === "video" ? (dur ? `▶ ${dur}` : "▶") : dur ? `♪ ${dur}` : "♪";
  const fontPx = Math.max(12, Math.round(Math.min(w, h) * 0.048));
  const margin = Math.max(10, Math.round(Math.min(w, h) * 0.04));

  ctx.save();
  ctx.font = `600 ${fontPx}px ui-monospace,SFMono-Regular,Menlo,Consolas,monospace`;
  const textW = ctx.measureText(label).width;
  const padX = fontPx * 0.65;
  const boxW = textW + padX * 2;
  const boxH = fontPx * 1.75;
  const x = w - margin - boxW;
  const y = h - margin - boxH;

  ctx.fillStyle = "rgba(16, 15, 14, 0.76)";
  ctx.beginPath();
  ctx.roundRect(x, y, boxW, boxH, boxH / 2);
  ctx.fill();

  ctx.fillStyle = "#faf7f2";
  ctx.textBaseline = "middle";
  ctx.fillText(label, x + padX, y + boxH / 2 + 0.5);
  ctx.restore();
}

// ============================================================================
// View Navigation State Machine (Passive Position Restore vs One-Shot Open)
// ============================================================================

export type GalleryViewKind = "wall" | "deck" | "corridor";

export interface GalleryOpenRequest {
  rel: string;
  seq: number;
}

export interface GalleryViewNavState {
  view: GalleryViewKind;
  /** Last known active item rel for passive position restoration across views. */
  anchorRel: string | null;
  /** Per-view passive initial position (positions camera/scroll only; NEVER opens/expands or requests media). */
  wallInitialRel: string | null;
  deckInitialRel: string | null;
  corridorInitialRel: string | null;
  /** Explicit one-shot open request (ONLY created by Search / Find-Similar clicks). */
  openRequest: GalleryOpenRequest | null;
  nextOpenSeq: number;
}

export function createGalleryViewNavState(initialView: GalleryViewKind): GalleryViewNavState {
  return {
    view: initialView,
    anchorRel: null,
    wallInitialRel: null,
    deckInitialRel: null,
    corridorInitialRel: null,
    openRequest: null,
    nextOpenSeq: 1,
  };
}

/**
 * Switches between Wall, Deck, and 3D Corridor while preserving current position passively.
 * Never creates an open/expand request and always clears any stale openRequest so it cannot replay.
 */
export function transitionSwitchView(
  state: GalleryViewNavState,
  nextView: GalleryViewKind,
  focusRel?: string | null,
): GalleryViewNavState {
  const anchor = focusRel ?? state.anchorRel;
  return {
    ...state,
    view: nextView,
    anchorRel: anchor,
    wallInitialRel: nextView === "wall" ? anchor : null,
    deckInitialRel: nextView === "deck" ? anchor : null,
    corridorInitialRel: nextView === "corridor" ? anchor : null,
    openRequest: null,
  };
}

/**
 * Records passive active-item changes reported by the mounted view (e.g. Deck card flip,
 * Corridor strolling cursor, or Wall card expand). Ignores null so collapsing a card keeps the anchor.
 */
export function transitionActiveRelChange(
  state: GalleryViewNavState,
  rel: string | null | undefined,
): GalleryViewNavState {
  if (!rel || rel === state.anchorRel) return state;
  return { ...state, anchorRel: rel };
}

/**
 * Explicit user click on a Search or Find-Similar result hit: creates a one-shot open request.
 */
export function transitionOpenResultHit(
  state: GalleryViewNavState,
  rel: string,
): GalleryViewNavState {
  return {
    ...state,
    anchorRel: rel,
    openRequest: { rel, seq: state.nextOpenSeq },
    nextOpenSeq: state.nextOpenSeq + 1,
  };
}

/**
 * Marks a one-shot openRequest as consumed so remounting any view can never replay it.
 */
export function transitionConsumeOpenRequest(
  state: GalleryViewNavState,
  seq: number,
): GalleryViewNavState {
  if (!state.openRequest || state.openRequest.seq !== seq) return state;
  return { ...state, openRequest: null };
}

/**
 * Clears any pending openRequest when changing media type filter.
 */
export function transitionMediaFilterChange(state: GalleryViewNavState): GalleryViewNavState {
  if (!state.openRequest) return state;
  return { ...state, openRequest: null };
}

/**
 * Resolves the starting item index for a view given an optional passive `initialRel`.
 * Returns `0` when `initialRel` is absent or not found in `items` (and `0` for empty lists).
 */
export function resolveInitialItemIndex(
  items: readonly { rel: string }[],
  initialRel: string | null | undefined,
): number {
  if (!initialRel || items.length === 0) return 0;
  const idx = items.findIndex((it) => it.rel === initialRel);
  return idx >= 0 ? idx : 0;
}

// ============================================================================
// Search / Similar Result Composition with Media Type Filter
// ============================================================================

export const MEDIA_FILTER_LABELS: Record<GalleryMediaFilter, string> = {
  all: "全部",
  image: "图片",
  video: "视频",
  audio: "音频",
};

export interface FilteredResultSessionSummary<
  T extends { item: { media_kind?: string | null; rel: string } },
> {
  /** Entries matching the active mediaFilter (always a subset of rawEntries). */
  filteredEntries: T[];
  /** Total entries across ALL media types before mediaFilter was applied. */
  unfilteredCount: number;
  /** Entries present in OTHER media types (unfilteredCount - filteredEntries.length). */
  otherTypeCount: number;
  /** True when mediaFilter !== "all", filteredEntries is empty, and other types have matches. */
  emptyDueToMediaFilter: boolean;
  /** True when unfilteredCount === 0 (no matches in any media type). */
  emptyAcrossAllTypes: boolean;
}

/**
 * Applies `mediaFilter` uniformly to search or find-similar result entries so Wall, Deck,
 * and 3D Corridor always display identical result lists, counts, and clickable items regardless
 * of whether the user filtered first or searched first.
 */
export function applyMediaFilterToResultEntries<
  T extends { item: { media_kind?: string | null; rel: string } },
>(
  rawEntries: readonly T[],
  mediaFilter: GalleryMediaFilter,
): FilteredResultSessionSummary<T> {
  const unfilteredCount = rawEntries.length;
  const filteredEntries =
    mediaFilter === "all"
      ? rawEntries.slice()
      : rawEntries.filter((e) => getMediaKind(e.item) === mediaFilter);
  const otherTypeCount = Math.max(0, unfilteredCount - filteredEntries.length);
  const emptyDueToMediaFilter =
    mediaFilter !== "all" && filteredEntries.length === 0 && otherTypeCount > 0;
  const emptyAcrossAllTypes = unfilteredCount === 0;
  return {
    filteredEntries,
    unfilteredCount,
    otherTypeCount,
    emptyDueToMediaFilter,
    emptyAcrossAllTypes,
  };
}

/**
 * Formats the consistent Chinese empty-state message shown across Wall, Deck, and 3D Corridor
 * when the current media filter hides all search or find-similar matches that exist in other types.
 */
export function formatFilteredResultEmptyMessage(params: {
  kind: "search" | "similar";
  title: string;
  mediaFilter: GalleryMediaFilter;
  otherTypeCount: number;
}): { heading: string; detail: string; clearLabel: string } {
  const filterLabel = MEDIA_FILTER_LABELS[params.mediaFilter] ?? "当前类型";
  if (params.kind === "similar") {
    return {
      heading: `${filterLabel}中没有${params.title}的结果`,
      detail: `${filterLabel}中没有${params.title}的结果，其他类型有 ${params.otherTypeCount} 项`,
      clearLabel: "清除相似结果",
    };
  }
  return {
    heading: `${filterLabel}中没有匹配${params.title}的结果`,
    detail: `${filterLabel}中没有匹配${params.title}的结果，其他类型有 ${params.otherTypeCount} 项`,
    clearLabel: "清除搜索",
  };
}
