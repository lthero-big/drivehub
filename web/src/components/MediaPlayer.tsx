// Video + audio players (DEPTAI-485 r3 #2 #3, RHEA-930):
// custom controls, loading/buffering/seeking/retry states, speed, PiP (auto on tab switch),
// fullscreen, volume, keyboard shortcuts (active tab only), seek preview (hover thumbnail),
// subtitles (sibling .srt/.vtt or local file), remembered position, persistent pool integration;
// audio: cover from ID3, waveform, playlist, loop/shuffle modes.
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type PointerEvent as RPointerEvent,
  type ReactNode,
} from "react";
import {
  AlertCircle,
  Captions,
  Download,
  Gauge,
  ListOrdered,
  Loader2,
  Maximize,
  Minimize,
  Music,
  Pause,
  PictureInPicture2,
  Play,
  RefreshCw,
  Repeat,
  Repeat1,
  Shuffle,
  SkipBack,
  SkipForward,
  Volume1,
  Volume2,
  VolumeX,
} from "lucide-react";
import { MorphPlay, reducedMotion } from "../ui/motion";
import { fileUrl, rawFetch, type FsItem } from "../lib/api";
import {
  formatDuration,
  galleryPlayback,
  getAudioColorCardStyle,
  isAudioNoCoverCached,
  markAudioNoCover,
  probeGalleryPlayError,
  type GalleryPlayProbeResult,
} from "../lib/galleryMedia";
import {
  buildRetryMediaUrl,
  createMediaLoadingController,
  createPlaybackPositionTracker,
  createSeekPriorityController,
  decidePositionRestore,
  decidePositionSave,
  hasFatalMediaError,
  isErrorPhase,
  isNonFatalMediaError,
  isWaitingPhase,
  shouldAutoHideControls,
  STALL_WATCHDOG_MS,
  type MediaLoadState,
} from "../lib/mediaLoading";
import { mediaPool, releaseMediaElement } from "../lib/mediaPool";
import { cx, ext, fmtSize, kindOf } from "../lib/util";
import { ExternalPlayers } from "./PlayerIcons";

export interface PublicGalleryVideoOpts {
  srcUrl: string;
  posterUrl?: string;
  displayTitle?: string;
  playable: boolean;
  allowDownload?: boolean;
  downloadUrl?: string | null;
  autoPlay?: boolean;
  onPlayingChange?: (playing: boolean) => void;
  onAuthRequired?: () => void;
}

export interface PublicGalleryAudioOpts {
  srcUrl: string;
  coverUrl?: string | null;
  hasCover?: boolean | null;
  displayTitle?: string;
  durationHint?: number | null;
  playable: boolean;
  allowDownload?: boolean;
  downloadUrl?: string | null;
  autoPlay?: boolean;
  compact?: boolean;
  onPlayingChange?: (playing: boolean) => void;
  onAuthRequired?: () => void;
}

export const clock = (s: number) => {
  if (!isFinite(s) || s < 0) s = 0;
  const h = Math.floor(s / 3600),
    m = Math.floor((s % 3600) / 60),
    x = Math.floor(s % 60);
  return (h ? `${h}:${String(m).padStart(2, "0")}` : String(m)) + `:${String(x).padStart(2, "0")}`;
};
const RATES = [0.5, 0.75, 1, 1.25, 1.5, 2, 3];
const posKey = (p: string) => `dh_pos:${p}`;

function bufferedEndOf(m: HTMLMediaElement): number | null {
  try {
    return m.buffered.length ? m.buffered.end(m.buffered.length - 1) : null;
  } catch {
    return null;
  }
}

function usePos(
  path: string,
  el: React.RefObject<HTMLMediaElement | null>,
  canAutoRestore: () => boolean,
  safePos: {
    getSafeTime: () => number;
    hasError: () => boolean;
    noteRestore: (t: number) => void;
    flushTime: () => void;
  },
  enabled = true,
) {
  const [resumed, setResumed] = useState<number | null>(null);
  const restoredPathRef = useRef<string | null>(null);
  const canAutoRestoreRef = useRef(canAutoRestore);
  canAutoRestoreRef.current = canAutoRestore;
  const safePosRef = useRef(safePos);
  safePosRef.current = safePos;
  useEffect(() => {
    if (!enabled) {
      setResumed(null);
      return;
    }
    const m = el.current;
    if (!m) return;
    let hideTimer: ReturnType<typeof setTimeout> | null = null;
    const save = (flush = false) => {
      if (flush) safePosRef.current.flushTime();
      const decision = decidePositionSave({
        safeTime: safePosRef.current.getSafeTime(),
        duration: m.duration,
        hasFatalError: hasFatalMediaError(m.error),
        inErrorPhase: safePosRef.current.hasError(),
      });
      if (decision.action === "save") {
        localStorage.setItem(posKey(path), decision.value);
      } else if (decision.action === "remove") {
        localStorage.removeItem(posKey(path));
      }
    };
    const meta = () => {
      if (!canAutoRestoreRef.current() || restoredPathRef.current === path) return;
      if (!isFinite(m.duration) || m.duration <= 0) return;
      restoredPathRef.current = path;
      const v = decidePositionRestore(localStorage.getItem(posKey(path)), m.duration);
      if (v != null) {
        safePosRef.current.noteRestore(v);
        m.currentTime = v;
        setResumed(v);
        if (hideTimer) clearTimeout(hideTimer);
        hideTimer = setTimeout(() => setResumed(null), 4000);
      }
    };
    const onPause = () => save(true);
    const onPageHide = () => save(true);
    const onVisibilityChange = () => {
      if (document.visibilityState === "hidden") save(true);
    };
    m.addEventListener("loadedmetadata", meta);
    m.addEventListener("durationchange", meta);
    m.addEventListener("pause", onPause);
    window.addEventListener("pagehide", onPageHide);
    window.addEventListener("beforeunload", onPageHide);
    document.addEventListener("visibilitychange", onVisibilityChange);
    const t = setInterval(() => save(false), 3000);
    if (m.readyState >= 1) meta();
    return () => {
      save(true);
      clearInterval(t);
      if (hideTimer) clearTimeout(hideTimer);
      m.removeEventListener("loadedmetadata", meta);
      m.removeEventListener("durationchange", meta);
      m.removeEventListener("pause", onPause);
      window.removeEventListener("pagehide", onPageHide);
      window.removeEventListener("beforeunload", onPageHide);
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };
  }, [path, el, enabled]);
  return resumed;
}

function useMediaLoading(
  path: string,
  elRef: React.RefObject<HTMLMediaElement | null>,
  opts: {
    rate: number;
    vol: number;
    muted: boolean;
    resolveSrc?: () => string;
    probeOnError?: boolean;
    disabled?: boolean;
    onAuthRequired?: () => void;
    onErrorPause?: () => void;
    onBeforeRetry?: () => void;
    onSeekApplied?: (t: number) => void;
  },
) {
  const ctrlRef = useRef<ReturnType<typeof createMediaLoadingController> | null>(null);
  if (!ctrlRef.current) ctrlRef.current = createMediaLoadingController();
  const ctrl = ctrlRef.current;

  const trackerRef = useRef<ReturnType<typeof createPlaybackPositionTracker> | null>(null);
  if (!trackerRef.current) trackerRef.current = createPlaybackPositionTracker();
  const tracker = trackerRef.current;

  const seekPriorityRef = useRef<ReturnType<typeof createSeekPriorityController> | null>(null);
  if (!seekPriorityRef.current) seekPriorityRef.current = createSeekPriorityController();
  const seekPriority = seekPriorityRef.current;

  const state = useSyncExternalStore(ctrl.subscribe, ctrl.getState);
  const [probeResult, setProbeResult] = useState<GalleryPlayProbeResult | null>(null);
  const probeAbortRef = useRef<AbortController | null>(null);
  const prevTimeRef = useRef(0);
  const retrySeqRef = useRef(0);
  const suppressErrorRef = useRef(false);
  const mountedPathRef = useRef(path);

  const optsRef = useRef(opts);
  optsRef.current = opts;

  useEffect(() => {
    if (opts.disabled) {
      ctrl.onPlaying();
    }
  }, [opts.disabled, ctrl]);

  useEffect(() => {
    if (mountedPathRef.current !== path) {
      mountedPathRef.current = path;
      probeAbortRef.current?.abort();
      probeAbortRef.current = null;
      setProbeResult(null);
      tracker.reset();
      seekPriority.reset();
      prevTimeRef.current = 0;
      suppressErrorRef.current = false;
      ctrl.reset();
      if (optsRef.current.disabled) {
        ctrl.onPlaying();
      }
    }
  }, [path, ctrl, tracker, seekPriority]);

  useEffect(() => {
    return () => {
      probeAbortRef.current?.abort();
      probeAbortRef.current = null;
    };
  }, []);

  useEffect(() => {
    const onOffline = () => ctrl.onOffline();
    window.addEventListener("offline", onOffline);
    return () => window.removeEventListener("offline", onOffline);
  }, [ctrl]);

  useEffect(() => {
    const m = elRef.current;
    if (m && m.readyState >= 3) ctrl.onCanPlay({ seeking: m.seeking });
  }, [path, elRef, ctrl]);

  // Playback progress watchdog: detects silent mid-stream stalls (e.g. Firefox keeping readyState=4
  // without firing `waiting` when the server stops sending data). Works for both visible and hidden players.
  useEffect(() => {
    let lastSeen: { time: number; at: number } | null = null;
    const id = window.setInterval(() => {
      const m = elRef.current;
      if (!m) return;
      const st = ctrl.getState();
      if (m.paused || m.ended) {
        lastSeen = null;
        return;
      }
      const fatalErr = hasFatalMediaError(m.error);
      const cur = m.currentTime;
      if (!isFinite(cur)) return;
      const now = Date.now();
      if (fatalErr || isErrorPhase(st.phase)) {
        lastSeen = null;
        if (st.phase === "network_error") {
          tracker.recordTimeUpdate({
            currentTime: cur,
            duration: m.duration,
            playbackRate: m.playbackRate,
            nowMs: now,
            hasError: fatalErr,
            phase: st.phase,
            playing: true,
            bufferedEnd: bufferedEndOf(m),
          });
        }
        return;
      }
      if (!lastSeen || Math.abs(cur - lastSeen.time) > 0.05) {
        lastSeen = { time: cur, at: now };
        const accepted = tracker.recordTimeUpdate({
          currentTime: cur,
          duration: m.duration,
          playbackRate: m.playbackRate,
          nowMs: now,
          hasError: false,
          phase: st.phase,
          playing: true,
          bufferedEnd: bufferedEndOf(m),
        });
        if (accepted && (st.phase === "loading" || st.phase === "buffering")) {
          prevTimeRef.current = cur;
          ctrl.onTimeAdvance();
        }
        return;
      }
      if (now - lastSeen.at >= STALL_WATCHDOG_MS) {
        ctrl.onPlaybackStall();
      }
    }, 250);
    return () => clearInterval(id);
  }, [path, elRef, ctrl, tracker]);

  useEffect(() => () => ctrl.dispose(), [ctrl]);

  const noteSeekTarget = useCallback(
    (t: number) => {
      if (isFinite(t) && t >= 0) {
        tracker.recordExplicitSeek(t, Date.now());
        prevTimeRef.current = t;
      }
    },
    [tracker],
  );

  const applyImmediateSeek = useCallback(
    (m: HTMLMediaElement, target: number) => {
      noteSeekTarget(target);
      m.currentTime = target;
      optsRef.current.onSeekApplied?.(target);
    },
    [noteSeekTarget],
  );

  const seekUserTime = useCallback(
    (t: number) => {
      const m = elRef.current;
      if (!m) return;
      const res = seekPriority.requestUserSeekTime(t, m.duration);
      if (res.action === "seek_now") {
        applyImmediateSeek(m, res.target);
      }
    },
    [elRef, seekPriority, applyImmediateSeek],
  );

  const seekUserRatio = useCallback(
    (ratio: number) => {
      const m = elRef.current;
      if (!m) return;
      const res = seekPriority.requestUserSeekRatio(ratio, m.duration);
      if (res.action === "seek_now") {
        applyImmediateSeek(m, res.target);
      }
    },
    [elRef, seekPriority, applyImmediateSeek],
  );

  const handleSeeking = useCallback(
    (m: HTMLMediaElement) => {
      const cur = m.currentTime;
      const st = ctrl.getState();
      const anomalousJumpToEnd =
        isWaitingPhase(st.phase) &&
        isFinite(m.duration) &&
        m.duration > 5 &&
        cur >= m.duration - 0.25 &&
        tracker.getSafeTime() < m.duration - 1.5;
      if (!hasFatalMediaError(m.error) && !anomalousJumpToEnd) {
        tracker.recordExplicitSeek(cur, Date.now());
        prevTimeRef.current = cur;
      }
      ctrl.onSeeking();
    },
    [ctrl, tracker],
  );

  const handleTimeUpdate = useCallback(
    (m: HTMLMediaElement) => {
      const cur = m.currentTime;
      if (!isFinite(cur) || cur < 0) return;
      const accepted = tracker.recordTimeUpdate({
        currentTime: cur,
        duration: m.duration,
        playbackRate: m.playbackRate,
        nowMs: Date.now(),
        hasError: hasFatalMediaError(m.error),
        phase: ctrl.getState().phase,
        playing: !m.paused && !m.ended,
        bufferedEnd: bufferedEndOf(m),
      });
      if (accepted && Math.abs(cur - prevTimeRef.current) > 0.05) {
        prevTimeRef.current = cur;
        ctrl.onTimeAdvance();
      }
    },
    [ctrl, tracker],
  );

  const handleLoadedMetadata = useCallback(
    (m: HTMLMediaElement) => {
      const resolved = seekPriority.resolveOnMetadata(m.duration);
      if (!resolved) return;

      if (resolved.applyPlaybackProps) {
        m.playbackRate = optsRef.current.rate;
        m.volume = optsRef.current.vol;
        m.muted = optsRef.current.muted;
      }

      if (resolved.target != null) {
        try {
          m.currentTime = resolved.target;
          tracker.recordExplicitSeek(resolved.target, Date.now());
          prevTimeRef.current = resolved.target;
          optsRef.current.onSeekApplied?.(resolved.target);
        } catch {
          /* ignore */
        }
      }
      if (resolved.shouldPlay) {
        void m.play().catch(() => {});
      }
    },
    [tracker, seekPriority],
  );

  const handleError = useCallback(
    (m: HTMLMediaElement) => {
      if (suppressErrorRef.current || !m.getAttribute("src")) return;
      // Firefox emits a non-fatal OnMediaSinkAudioError when no audio sink is available while playback keeps running.
      if (isNonFatalMediaError(m.error)) return;
      optsRef.current.onErrorPause?.();
      ctrl.onError({
        code: m.error?.code,
        message: m.error?.message,
        online: typeof navigator === "undefined" ? true : navigator.onLine,
      });
      if (optsRef.current.probeOnError) {
        probeAbortRef.current?.abort();
        const ac = new AbortController();
        probeAbortRef.current = ac;
        const targetUrl = optsRef.current.resolveSrc ? optsRef.current.resolveSrc() : m.currentSrc || m.getAttribute("src") || "";
        void probeGalleryPlayError(targetUrl, ac.signal).then((res) => {
          if (ac.signal.aborted) return;
          setProbeResult(res);
          if (res.kind === "auth_required") {
            optsRef.current.onAuthRequired?.();
          }
        });
      }
    },
    [ctrl],
  );

  /**
   * Detects premature EOF where the browser jumps currentTime straight to duration on a dropped
   * stream and fires `ended` instead of `error`. Treats it as a recoverable network error and
   * preserves the last verified normal playback position.
   */
  const handlePrematureEnd = useCallback(
    (m: HTMLMediaElement): boolean => {
      const bufferedEnd = m.buffered.length ? m.buffered.end(m.buffered.length - 1) : 0;
      if (!tracker.isPrematureEnd({ duration: m.duration, bufferedEnd, phase: ctrl.getState().phase })) return false;
      optsRef.current.onErrorPause?.();
      ctrl.onError({
        code: 2, // MEDIA_ERR_NETWORK
        message: "premature_eof",
        online: typeof navigator === "undefined" ? true : navigator.onLine,
      });
      return true;
    },
    [ctrl, tracker],
  );

  // Manual retry only (never auto-loops to stay safe with rate-limited cloud mounts like 115/PikPak/OneDrive).
  const retry = useCallback(() => {
    const m = elRef.current;
    if (!m) return;
    probeAbortRef.current?.abort();
    probeAbortRef.current = null;
    setProbeResult(null);
    optsRef.current.onBeforeRetry?.();
    // Always resume from the last verified normal playback time, never an anomalous jump-to-end value.
    const resumeAt = tracker.getSafeTime();
    seekPriority.beginRetry(resumeAt);
    ctrl.onRetry({ resuming: resumeAt > 0.25 || seekPriority.hasPendingUserSeek() });

    const freshUrl = optsRef.current.resolveSrc ? optsRef.current.resolveSrc() : fileUrl(path);
    const retryUrl = buildRetryMediaUrl(freshUrl, `${++retrySeqRef.current}-${Date.now().toString(36)}`);
    suppressErrorRef.current = true;
    try {
      m.pause();
      m.removeAttribute("src");
      m.load();
      m.src = retryUrl;
      m.load();
    } finally {
      suppressErrorRef.current = false;
    }
  }, [path, elRef, ctrl, tracker, seekPriority]);

  const clearProbeResult = useCallback(() => {
    setProbeResult((cur) => (cur ? null : cur));
  }, []);

  const safePos = useMemo(
    () => ({
      getSafeTime: () => tracker.getSafeTime(),
      hasError: () => isErrorPhase(ctrl.getState().phase),
      noteRestore: (t: number) => noteSeekTarget(t),
      flushTime: () => {
        const m = elRef.current;
        if (!m || m.ended || hasFatalMediaError(m.error)) return;
        const st = ctrl.getState();
        if (isErrorPhase(st.phase) || isWaitingPhase(st.phase)) return;
        const cur = m.currentTime;
        if (!isFinite(cur) || cur < 0) return;
        tracker.recordTimeUpdate({
          currentTime: cur,
          duration: m.duration,
          playbackRate: m.playbackRate,
          nowMs: Date.now(),
          hasError: false,
          phase: st.phase,
          playing: !m.paused && !m.ended,
          bufferedEnd: bufferedEndOf(m),
        });
      },
    }),
    [tracker, ctrl, noteSeekTarget, elRef],
  );

  const canAutoRestore = useCallback(() => seekPriority.canAutoRestore(), [seekPriority]);

  return {
    state,
    probeResult,
    clearProbeResult,
    ctrl,
    retry,
    noteSeekTarget,
    seekUserTime,
    seekUserRatio,
    handleSeeking,
    handleTimeUpdate,
    handleLoadedMetadata,
    handleError,
    handlePrematureEnd,
    safePos,
    canAutoRestore,
    suppressErrorRef,
  };
}

function srtToVtt(s: string) {
  return "WEBVTT\n\n" + s.replace(/\r/g, "").replace(/^\uFEFF/, "").replace(/(\d\d:\d\d:\d\d),(\d\d\d)/g, "$1.$2");
}
async function loadSub(path: string): Promise<string> {
  const r = await rawFetch(fileUrl(path));
  const buf = new Uint8Array(await r.arrayBuffer());
  let t: string;
  try {
    t = new TextDecoder("utf-8", { fatal: true }).decode(buf);
  } catch {
    t = new TextDecoder("gbk").decode(buf);
  }
  const vtt = ext(path) === "vtt" ? t : srtToVtt(t);
  return URL.createObjectURL(new Blob([vtt], { type: "text/vtt" }));
}

type Sub = { label: string; url: string };

function Pop({ children, right }: { children: ReactNode; right?: number }) {
  return (
    <div role="menu" className="mp-pop anim-in" style={{ right: right ?? 0 }} onClick={(e) => e.stopPropagation()}>
      {children}
    </div>
  );
}

function VideoStatusOverlay({
  load,
  onRetry,
  probeResult,
  isPublicGallery,
  allowDownload,
  downloadUrl,
  downloadName,
}: {
  load: MediaLoadState;
  onRetry: () => void;
  probeResult?: GalleryPlayProbeResult | null;
  isPublicGallery?: boolean;
  allowDownload?: boolean;
  downloadUrl?: string | null;
  downloadName?: string;
}) {
  if (!load.visible) return null;

  if (probeResult && (probeResult.kind === "rate_limited" || probeResult.kind === "unavailable" || probeResult.kind === "auth_required")) {
    return (
      <div
        role="alert"
        data-testid="media-error"
        data-error-kind={probeResult.kind}
        onClick={(e) => e.stopPropagation()}
        className={cx(
          "absolute inset-0 z-[2] grid place-items-center bg-black/82 text-center text-sm",
          isPublicGallery ? "px-14 py-6 sm:px-8" : "p-6",
        )}
      >
        <div className="flex max-w-sm flex-col items-center gap-3">
          <AlertCircle className="size-7 text-white/90" aria-hidden />
          <div className="space-y-1">
            <p className="font-medium text-white">
              {probeResult.kind === "rate_limited"
                ? "当前播放人数已满"
                : probeResult.kind === "auth_required"
                  ? "需要重新验证密码"
                  : "暂时无法播放"}
            </p>
            <p className="text-xs text-white/80">{probeResult.message}</p>
          </div>
          <button
            type="button"
            data-testid="media-retry"
            onClick={onRetry}
            className="btn-key inline-flex items-center gap-1.5 rounded-lg bg-accent px-4 py-1.5 text-xs font-medium text-accent-fg hover:brightness-110"
          >
            <RefreshCw className="size-3.5" />
            重试
          </button>
        </div>
      </div>
    );
  }

  if (load.phase === "unsupported" || probeResult?.kind === "unsupported") {
    return (
      <div
        role="alert"
        data-testid="media-error"
        data-error-kind="unsupported"
        onClick={(e) => e.stopPropagation()}
        className={cx(
          "absolute inset-0 z-[2] grid place-items-center bg-black/80 text-center text-sm",
          isPublicGallery ? "px-14 py-6 sm:px-8" : "p-6",
        )}
      >
        <div className="flex max-w-md flex-col items-center gap-3">
          <AlertCircle className="size-7 text-white/85" aria-hidden />
          {isPublicGallery ? (
            <p className="text-white/90">
              当前浏览器无法播放此视频（格式或编码不受支持）。
              {allowDownload && downloadUrl ? (
                <>
                  <br />
                  你可以下载原文件后使用本地播放器观看。
                </>
              ) : null}
            </p>
          ) : (
            <p>
              浏览器无法播放此视频（编码不受支持或网络错误）。
              <br />
              请使用下方的外部播放器，或下载后观看。
            </p>
          )}
          <div className="flex flex-wrap items-center justify-center gap-2">
            {isPublicGallery && allowDownload && downloadUrl && (
              <a
                href={downloadUrl}
                download={downloadName}
                data-download-original
                className="btn-key inline-flex items-center gap-1.5 rounded-lg bg-white px-3.5 py-1.5 text-xs font-medium text-black hover:opacity-90"
              >
                <Download className="size-3.5" />
                下载原文件
              </a>
            )}
            <button
              type="button"
              data-testid="media-retry"
              onClick={onRetry}
              className="btn-key inline-flex items-center gap-1.5 rounded-lg border border-white/25 bg-white/12 px-3.5 py-1.5 text-xs font-medium text-white hover:bg-white/20"
            >
              <RefreshCw className="size-3.5" />
              重试
            </button>
          </div>
        </div>
      </div>
    );
  }

  if (load.phase === "network_error") {
    return (
      <div
        role="alert"
        data-testid="media-error"
        data-error-kind="network"
        onClick={(e) => e.stopPropagation()}
        className={cx(
          "absolute inset-0 z-[2] grid place-items-center bg-black/80 text-center text-sm",
          isPublicGallery ? "px-14 py-6 sm:px-8" : "p-6",
        )}
      >
        <div className="flex max-w-sm flex-col items-center gap-3">
          <AlertCircle className="size-7 text-white/90" aria-hidden />
          <div className="space-y-1">
            <p className="font-medium text-white">{load.offline ? "网络已断开" : "网络连接中断，加载失败"}</p>
            <p className="text-xs text-white/75">
              {load.offline ? "请检查网络连接后点击重试，将从原位置继续播放。" : "未能获取视频数据，点击重试可从原位置恢复播放。"}
            </p>
          </div>
          <button
            type="button"
            data-testid="media-retry"
            onClick={onRetry}
            className="btn-key inline-flex items-center gap-1.5 rounded-lg bg-accent px-4 py-1.5 text-xs font-medium text-accent-fg hover:brightness-110"
          >
            <RefreshCw className="size-3.5" />
            重试
          </button>
        </div>
      </div>
    );
  }

  if (isWaitingPhase(load.phase)) {
    const subHint = load.slow
      ? "等待时间较长，可能因网络较慢或来源限速，可继续等待或点击重试"
      : load.phase === "seeking"
        ? "正在定位进度…"
        : load.phase === "buffering"
          ? "缓冲中…"
          : null;
    return (
      <div className="pointer-events-none absolute inset-0 z-[2] grid place-items-center p-4">
        <div
          role="status"
          aria-live="polite"
          data-testid="media-loading"
          data-load-phase={load.phase}
          data-load-slow={load.slow ? "true" : undefined}
          onClick={(e) => e.stopPropagation()}
          className="mp-status-pill pointer-events-auto flex max-w-xs flex-col items-center gap-2 rounded-2xl px-4 py-3 text-center text-white"
        >
          <div className="flex items-center gap-2 text-sm font-medium">
            <Loader2 className="mp-spin size-4 shrink-0" aria-hidden />
            <span>正在加载</span>
          </div>
          {subHint && <p className="text-xs text-white/75">{subHint}</p>}
          {load.slow && (
            <button
              type="button"
              data-testid="media-retry"
              onClick={onRetry}
              className="btn-key mt-0.5 inline-flex items-center gap-1.5 rounded-lg border border-white/25 bg-white/15 px-3 py-1 text-xs font-medium text-white hover:bg-white/25"
            >
              <RefreshCw className="size-3.5" />
              重试
            </button>
          )}
        </div>
      </div>
    );
  }

  return null;
}

export function VideoPlayer({
  item,
  siblings,
  active = true,
  slotId,
  publicGallery,
}: {
  item: FsItem;
  siblings: FsItem[];
  active?: boolean;
  slotId?: string;
  publicGallery?: PublicGalleryVideoOpts;
}) {
  const isPublicGallery = Boolean(publicGallery);
  const publicUnplayable = Boolean(publicGallery && !publicGallery.playable);
  const url = useMemo(() => publicGallery?.srcUrl ?? fileUrl(item.path), [publicGallery?.srcUrl, item.path]);
  const wrap = useRef<HTMLDivElement>(null);
  const barRef = useRef<HTMLDivElement>(null);
  const v = useRef<HTMLVideoElement>(null);
  const pv = useRef<HTMLVideoElement | null>(null);
  const pc = useRef<HTMLCanvasElement>(null);
  const [playing, setPlaying] = useState(false);
  const [cur, setCur] = useState(0);
  const [dur, setDur] = useState(0);
  const [buf, setBuf] = useState(0);
  const [vol, setVol] = useState(() => Number(localStorage.getItem("dh_vol") ?? 1));
  const [muted, setMuted] = useState(false);
  const [rate, setRate] = useState(1);
  const [fs, setFs] = useState(false);
  const [idle, setIdle] = useState(false);
  const [menu, setMenu] = useState<null | "rate" | "sub">(null);
  const [subs, setSubs] = useState<Sub[]>([]);
  const [subSel, setSubSel] = useState(-1);
  const [hover, setHover] = useState<{ x: number; t: number } | null>(null);
  const [flash, setFlash] = useState<{ k: number; icon: ReactNode } | null>(null);
  const [drag, setDrag] = useState(false);
  const dragRef = useRef(false);
  const barHoverRef = useRef(false);
  const lastPointerTypeRef = useRef<string>("mouse");
  const menuRef = useRef<null | "rate" | "sub">(menu);
  menuRef.current = menu;
  const idleT = useRef<number>(0);
  const activeRef = useRef(active);
  activeRef.current = active;
  const pathRef = useRef(item.path);
  pathRef.current = item.path;
  const urlRef = useRef(url);
  urlRef.current = url;
  const onPlayingChangeRef = useRef(publicGallery?.onPlayingChange);
  onPlayingChangeRef.current = publicGallery?.onPlayingChange;
  const onAuthRequiredRef = useRef(publicGallery?.onAuthRequired);
  onAuthRequiredRef.current = publicGallery?.onAuthRequired;
  const publicIdRef = useRef(`gal-vid-${Math.random().toString(36).slice(2, 10)}`);
  const exitingPipRef = useRef(false);
  const pausedByPoolRef = useRef(false);
  const pausedAtRef = useRef(0);
  const userClosedPipAtRef = useRef(0);
  const localSubUrlsRef = useRef<string[]>([]);
  const autoPlayDoneRef = useRef(false);
  const syncDur = useCallback((m: HTMLMediaElement | null) => {
    if (!m) return;
    const d = m.duration;
    if (isFinite(d) && d > 0) setDur((prev) => (prev === d ? prev : d));
  }, []);
  useEffect(() => {
    autoPlayDoneRef.current = false;
    syncDur(v.current);
  }, [item.path, url, syncDur]);

  const hls = ext(item.name) === "m3u8";

  const loading = useMediaLoading(url, v, {
    rate,
    vol,
    muted,
    resolveSrc: () => urlRef.current,
    probeOnError: isPublicGallery,
    disabled: publicUnplayable,
    onAuthRequired: () => onAuthRequiredRef.current?.(),
    onBeforeRetry: () => {
      releaseMediaElement(pv.current);
      pv.current = null;
    },
    onSeekApplied: (t) => setCur(t),
    onErrorPause: () => {
      setPlaying(false);
      onPlayingChangeRef.current?.(false);
      if (slotId) mediaPool.notifyPause(pathRef.current);
    },
  });
  const resumed = usePos(item.path, v, loading.canAutoRestore, loading.safePos, !isPublicGallery);

  // Public gallery mutual-exclusion & strict disconnect on close/switch/leave.
  useEffect(() => {
    if (!isPublicGallery || publicUnplayable) return;
    const pid = publicIdRef.current;
    galleryPlayback.activate(pid, {
      stop() {
        loading.suppressErrorRef.current = true;
        exitingPipRef.current = true;
        pausedByPoolRef.current = true;
        releaseMediaElement(v.current);
        setPlaying(false);
        onPlayingChangeRef.current?.(false);
      },
    });
    return () => {
      galleryPlayback.stop(pid);
    };
  }, [isPublicGallery, publicUnplayable, url, loading.suppressErrorRef]);

  // Register handle with persistent media pool for mutual exclusion, PiP, and clean release.
  useEffect(() => {
    if (!slotId) return;
    return mediaPool.registerHandle(slotId, {
      pause(opts) {
        const m = v.current;
        if (!m) return;
        pausedByPoolRef.current = true;
        if (opts?.exitPiP && document.pictureInPictureElement === m) {
          exitingPipRef.current = true;
          void document.exitPictureInPicture?.().catch(() => {
            exitingPipRef.current = false;
          });
        }
        m.pause();
      },
      release() {
        loading.suppressErrorRef.current = true;
        exitingPipRef.current = true;
        pausedByPoolRef.current = true;
        releaseMediaElement(v.current);
      },
      isPlaying() {
        const m = v.current;
        return Boolean(m && !m.paused && !m.ended);
      },
      keepAliveInGesture() {
        const m = v.current;
        if (m && !m.paused && !m.ended) {
          void m.play().catch(() => {});
        }
      },
      requestPiP() {
        const m = v.current as (HTMLVideoElement & {
          requestPictureInPicture?: () => Promise<unknown>;
          disablePictureInPicture?: boolean;
        }) | null;
        if (!m || m.paused || m.ended || m.readyState < 1) return;
        if (!("pictureInPictureEnabled" in document) || !document.pictureInPictureEnabled) return;
        if (m.disablePictureInPicture || typeof m.requestPictureInPicture !== "function") return;
        if (document.pictureInPictureElement === m) return;
        try {
          const p = m.requestPictureInPicture();
          if (p && typeof p.catch === "function") p.catch(() => {});
        } catch {
          /* unsupported or blocked */
        }
      },
      exitPiP() {
        const m = v.current;
        if (!m || document.pictureInPictureElement !== m) return;
        exitingPipRef.current = true;
        void document.exitPictureInPicture?.().catch(() => {
          exitingPipRef.current = false;
        });
      },
    });
  }, [slotId, loading.suppressErrorRef]);

  // Exit PiP automatically whenever this video tab becomes visible again (e.g., via tab click, Dock, or browser Back).
  useEffect(() => {
    if (!active) return;
    const m = v.current;
    if (m && document.pictureInPictureElement === m) {
      exitingPipRef.current = true;
      void document.exitPictureInPicture?.().catch(() => {
        exitingPipRef.current = false;
      });
    }
  }, [active]);

  // Handle native PiP window closed manually by the user while hidden:
  // mark dismissed so it does not pop up repeatedly, and keep playing audio in background.
  useEffect(() => {
    const m = v.current;
    if (!m) return;
    const onLeavePiP = () => {
      if (exitingPipRef.current) {
        exitingPipRef.current = false;
        return;
      }
      if (!activeRef.current) {
        if (slotId) mediaPool.markPiPDismissed(pathRef.current);
        userClosedPipAtRef.current = performance.now();
        // Chromium often auto-pauses right before or right after leavepictureinpicture when user clicks X.
        if (m.paused && !m.ended && !pausedByPoolRef.current && performance.now() - pausedAtRef.current < 250) {
          void m.play().catch(() => {});
        }
      }
    };
    m.addEventListener("leavepictureinpicture", onLeavePiP);
    return () => m.removeEventListener("leavepictureinpicture", onLeavePiP);
  }, [item.path, slotId]);

  // Release media connection & blob URLs on unmount.
  useEffect(() => {
    const m = v.current;
    const suppressRef = loading.suppressErrorRef;
    suppressRef.current = false;
    return () => {
      suppressRef.current = true;
      exitingPipRef.current = true;
      clearTimeout(idleT.current);
      releaseMediaElement(m);
      for (const u of localSubUrlsRef.current) URL.revokeObjectURL(u);
      localSubUrlsRef.current = [];
    };
  }, [item.path, loading.suppressErrorRef]);

  // Sibling subtitles with same stem (keyed by path list so unrelated re-renders do not refetch).
  const subCandList = useMemo(() => {
    if (isPublicGallery) return [];
    const stem = item.name.replace(/\.[^.]+$/, "").toLowerCase();
    return siblings.filter((s) => !s.is_dir && ["srt", "vtt"].includes(ext(s.name)) && s.name.toLowerCase().startsWith(stem));
  }, [isPublicGallery, item.name, siblings]);
  const subCandKey = useMemo(() => subCandList.map((s) => s.path).join("\n"), [subCandList]);

  useEffect(() => {
    let live = true;
    const created: string[] = [];
    const stem = item.name.replace(/\.[^.]+$/, "").toLowerCase();
    const cands = subCandList;
    setSubs([]);
    setSubSel(-1);
    if (!cands.length) return () => {
      live = false;
    };
    Promise.all(
      cands.map(async (c) => {
        const u = await loadSub(c.path);
        created.push(u);
        return {
          label: c.name.slice(stem.length).replace(/^[._-]/, "").replace(/\.(srt|vtt)$/i, "") || c.name,
          url: u,
        };
      }),
    ).then(
      (l) => {
        if (!live) {
          created.forEach((u) => URL.revokeObjectURL(u));
          return;
        }
        setSubs(l);
        if (l.length) setSubSel(0);
      },
      () => {
        created.forEach((u) => URL.revokeObjectURL(u));
      },
    );
    return () => {
      live = false;
      created.forEach((u) => URL.revokeObjectURL(u));
    };
  }, [item.path, item.name, subCandKey]); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    const tt = v.current?.textTracks;
    if (!tt) return;
    for (let i = 0; i < tt.length; i++) tt[i].mode = i === subSel ? "showing" : "disabled";
  }, [subSel, subs]);

  useEffect(() => {
    const m = v.current;
    if (!m) return;
    m.volume = vol;
    m.muted = muted;
    localStorage.setItem("dh_vol", String(vol));
  }, [vol, muted]);
  useEffect(() => {
    if (v.current) v.current.playbackRate = rate;
  }, [rate, item.path]);
  useEffect(() => {
    const f = () => setFs(document.fullscreenElement === wrap.current);
    document.addEventListener("fullscreenchange", f);
    return () => document.removeEventListener("fullscreenchange", f);
  }, []);

  const wake = useCallback(() => {
    // Synchronously drop .idle so a fast move-to-click never hits pointer-events: none before React commits.
    wrap.current?.classList.remove("idle");
    setIdle(false);
    clearTimeout(idleT.current);
    idleT.current = window.setTimeout(() => {
      const hovered =
        barHoverRef.current ||
        (lastPointerTypeRef.current !== "touch" && Boolean(barRef.current?.matches?.(":hover")));
      if (
        shouldAutoHideControls({
          paused: Boolean(v.current?.paused),
          barHovered: hovered,
          dragging: dragRef.current,
          menuOpen: menuRef.current !== null,
        })
      ) {
        setIdle(true);
      }
    }, 2600);
  }, []);
  useEffect(() => {
    if (menu === null) wake();
  }, [menu, wake]);
  const doFlash = (icon: ReactNode) => setFlash({ k: Date.now(), icon });
  const toggle = useCallback(() => {
    const m = v.current;
    if (!m) return;
    if (m.paused) {
      pausedByPoolRef.current = false;
      void m.play().catch(() => {});
    } else {
      m.pause();
    }
    doFlash(m.paused ? <Play className="size-8" /> : <Pause className="size-8" />);
  }, []);
  const seek = useCallback(
    (t: number) => {
      loading.seekUserTime(t);
    },
    [loading],
  );
  const toggleFs = useCallback(() => {
    if (document.fullscreenElement) void document.exitFullscreen();
    else void wrap.current?.requestFullscreen?.();
  }, []);
  const pip = useCallback(async () => {
    const m = v.current as (HTMLVideoElement & { requestPictureInPicture?: () => Promise<unknown> }) | null;
    try {
      if (document.pictureInPictureElement) {
        exitingPipRef.current = true;
        await document.exitPictureInPicture();
      } else {
        await m?.requestPictureInPicture?.();
      }
    } catch {
      exitingPipRef.current = false;
      /* unsupported */
    }
  }, []);
  const setRateTo = (r: number) => {
    setRate(r);
    doFlash(<span className="text-lg font-semibold">{r}×</span>);
  };

  // Keyboard shortcuts are ONLY bound while this player is the active visible tab.
  useEffect(() => {
    if (!active || publicUnplayable) return;
    const onKey = (e: KeyboardEvent) => {
      if (!wrap.current || wrap.current.offsetParent === null) return;
      const target = e.target as HTMLElement | null;
      if (e.metaKey || e.ctrlKey || e.altKey) return;
      if (isPublicGallery) {
        if (target?.closest('input:not([type="range"]),textarea,select,[contenteditable="true"]')) return;
        const lb = document.querySelector("[data-gallery-lightbox]");
        if (lb && !lb.contains(wrap.current)) return;
      } else {
        if (target?.closest("input,textarea,select,[role=dialog]")) return;
      }
      const m = v.current;
      if (!m) return;
      const k = e.key;
      const isPlayingNow = !m.paused && !m.ended;
      const focusInsidePlayer = Boolean(target && wrap.current.contains(target));
      if (isPublicGallery && (k === "ArrowLeft" || k === "ArrowRight" || k === "ArrowUp" || k === "ArrowDown")) {
        // When paused (and not adjusting a slider inside the player), yield arrow keys to gallery prev/next switching.
        if (!isPlayingNow && !focusInsidePlayer) return;
      }
      let used = true;
      if (k === " " || k === "k") toggle();
      else if (k === "ArrowRight") (seek(m.currentTime + 5), doFlash(<span className="text-base font-semibold">+5s</span>));
      else if (k === "ArrowLeft") (seek(m.currentTime - 5), doFlash(<span className="text-base font-semibold">−5s</span>));
      else if (k === "l") (seek(m.currentTime + 10), doFlash(<span className="text-base font-semibold">+10s</span>));
      else if (k === "j") (seek(m.currentTime - 10), doFlash(<span className="text-base font-semibold">−10s</span>));
      else if (k === "ArrowUp") setVol((x) => Math.min(1, +(x + 0.05).toFixed(2)));
      else if (k === "ArrowDown") setVol((x) => Math.max(0, +(x - 0.05).toFixed(2)));
      else if (k === "m") setMuted((x) => !x);
      else if (k === "f") toggleFs();
      else if (k === "p") void pip();
      else if (k === "c" && !isPublicGallery) setSubSel((s) => (subs.length ? (s + 2 > subs.length ? -1 : s + 1) : -1));
      else if (k === ">" || k === ".") setRateTo(RATES[Math.min(RATES.length - 1, RATES.indexOf(rate) + 1)] ?? 1);
      else if (k === "<" || k === ",") setRateTo(RATES[Math.max(0, RATES.indexOf(rate) - 1)] ?? 1);
      else if (/^[0-9]$/.test(k)) seek((m.duration * Number(k)) / 10);
      else if (k === "Home") seek(0);
      else used = false;
      if (used) {
        e.preventDefault();
        if (isPublicGallery) e.stopPropagation();
        wake();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [active, isPublicGallery, publicUnplayable, toggle, seek, toggleFs, pip, wake, rate, subs.length]);

  // seek bar
  const resolveDur = () => {
    if (dur > 0) return dur;
    const d = v.current?.duration ?? 0;
    if (isFinite(d) && d > 0) {
      setDur(d);
      return d;
    }
    return 0;
  };
  const pctOf = (e: { clientX: number }, el: HTMLElement) => {
    const r = el.getBoundingClientRect();
    return Math.max(0, Math.min(1, (e.clientX - r.left) / r.width));
  };
  const onSeekDown = (e: RPointerEvent<HTMLDivElement>) => {
    try {
      (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    } catch {
      /* ignore */
    }
    dragRef.current = true;
    setDrag(true);
    loading.seekUserRatio(pctOf(e, e.currentTarget));
  };
  const endDrag = () => {
    if (!dragRef.current) return;
    dragRef.current = false;
    setDrag(false);
    wake();
  };
  const onSeekMove = (e: RPointerEvent<HTMLDivElement>) => {
    const d = resolveDur();
    const p = pctOf(e, e.currentTarget);
    setHover({ x: p, t: p * d });
    if (dragRef.current) loading.seekUserRatio(p);
    // Skip secondary preview <video> in public gallery mode to preserve single-stream budget.
    if (hls || !d || isPublicGallery) return;
    if (!pv.current) {
      const pvv = document.createElement("video");
      pvv.muted = true;
      pvv.preload = "auto";
      pvv.src = url;
      pvv.addEventListener("seeked", () => {
        const c = pc.current;
        if (c && pvv.videoWidth) c.getContext("2d")?.drawImage(pvv, 0, 0, c.width, c.height);
      });
      pv.current = pvv;
    }
    if (pv.current.readyState >= 1) pv.current.currentTime = p * d;
  };
  useEffect(
    () => () => {
      releaseMediaElement(pv.current);
      pv.current = null;
    },
    [item.path],
  );

  const onTime = () => {
    const m = v.current;
    if (!m) return;
    syncDur(m);
    setCur(m.currentTime);
    if (m.buffered.length) setBuf(m.buffered.end(m.buffered.length - 1));
    loading.handleTimeUpdate(m);
  };
  const clickT = useRef<number>(0);
  const onSurface = () => {
    if (menu) return setMenu(null);
    clearTimeout(clickT.current);
    clickT.current = window.setTimeout(toggle, 220);
  };
  const VolIcon = muted || vol === 0 ? VolumeX : vol < 0.5 ? Volume1 : Volume2;
  const pct = dur ? (cur / dur) * 100 : 0;

  if (publicUnplayable && publicGallery) {
    const fileExt = ext(item.name).toUpperCase();
    return (
      <div
        className="relative flex h-full min-h-[240px] w-full flex-col overflow-hidden rounded-xl bg-[#121110] text-white"
        data-testid="video-player"
        data-gallery-media-player="video"
        data-gallery-media-playing="false"
        data-media-path={item.path}
      >
        {publicGallery.posterUrl && (
          <img
            src={publicGallery.posterUrl}
            alt={publicGallery.displayTitle || item.name}
            className="absolute inset-0 size-full object-cover opacity-35"
          />
        )}
        <div
          role="alert"
          data-testid="media-error"
          data-error-kind="unsupported"
          className="relative z-[1] flex flex-1 flex-col items-center justify-center gap-3 bg-black/55 px-14 py-6 text-center text-sm sm:px-8"
        >
          <AlertCircle className="size-8 text-white/90" aria-hidden />
          <div className="max-w-sm space-y-1">
            <p className="font-medium text-white">当前浏览器不支持在线播放此视频格式</p>
            <p className="text-xs text-white/75">
              {fileExt ? `${fileExt} 格式` : "该文件格式"}无法在网页中直接解码播放。
              {publicGallery.allowDownload && publicGallery.downloadUrl
                ? "你可以下载原文件后使用本地播放器观看。"
                : "当前展厅未开启下载权限。"}
            </p>
          </div>
          {publicGallery.allowDownload && publicGallery.downloadUrl && (
            <a
              href={publicGallery.downloadUrl}
              download={item.name}
              data-download-original
              className="btn-key inline-flex items-center gap-1.5 rounded-full bg-white px-4 py-1.5 text-xs font-medium text-black hover:opacity-90"
            >
              <Download className="size-3.5" />
              下载原文件
            </a>
          )}
        </div>
      </div>
    );
  }

  return (
    <div
      className="flex h-full min-h-0 w-full flex-col gap-3"
      data-testid="video-player"
      data-gallery-media-player={isPublicGallery ? "video" : undefined}
      data-gallery-media-playing={isPublicGallery ? (playing ? "true" : "false") : undefined}
      data-media-path={item.path}
    >
      <div
        ref={wrap}
        tabIndex={active ? 0 : -1}
        onPointerMove={(e) => {
          lastPointerTypeRef.current = e.pointerType;
          if (e.pointerType !== "touch") wake();
        }}
        onPointerDown={(e) => {
          lastPointerTypeRef.current = e.pointerType;
        }}
        onMouseMove={wake}
        onMouseLeave={() => {
          barHoverRef.current = false;
          if (
            shouldAutoHideControls({
              paused: !playing,
              barHovered: false,
              dragging: dragRef.current,
              menuOpen: menuRef.current !== null,
            })
          ) {
            setIdle(true);
          }
        }}
        className={cx("mp min-h-0 flex-1 outline-none", idle && playing && !loading.state.visible && "idle", fs && "!rounded-none")}
      >
        <video
          key={url}
          ref={v}
          src={url}
          poster={publicGallery?.posterUrl || undefined}
          autoPlay={publicGallery ? publicGallery.autoPlay ?? true : true}
          playsInline
          crossOrigin="anonymous"
          onClick={onSurface}
          onDoubleClick={() => (clearTimeout(clickT.current), toggleFs())}
          onLoadStart={() => loading.ctrl.onLoadStart()}
          onLoadedMetadata={(e) => {
            syncDur(e.currentTarget);
            loading.handleLoadedMetadata(e.currentTarget);
          }}
          onLoadedData={(e) => {
            syncDur(e.currentTarget);
            loading.clearProbeResult();
            loading.ctrl.onLoadedData({ seeking: e.currentTarget.seeking });
          }}
          onCanPlay={(e) => {
            const m = e.currentTarget;
            syncDur(m);
            loading.clearProbeResult();
            loading.ctrl.onCanPlay({ seeking: m.seeking });
            const wantAutoPlay = publicGallery ? publicGallery.autoPlay ?? true : true;
            if (wantAutoPlay && !autoPlayDoneRef.current && activeRef.current && m.paused && !pausedByPoolRef.current) {
              autoPlayDoneRef.current = true;
              void m.play().catch(() => {});
            }
          }}
          onCanPlayThrough={(e) => {
            syncDur(e.currentTarget);
            loading.ctrl.onCanPlay({ seeking: e.currentTarget.seeking });
          }}
          onPlaying={(e) => {
            syncDur(e.currentTarget);
            autoPlayDoneRef.current = true;
            loading.clearProbeResult();
            loading.ctrl.onPlaying();
            setPlaying(true);
            onPlayingChangeRef.current?.(true);
            pausedByPoolRef.current = false;
            if (isPublicGallery) {
              galleryPlayback.activate(publicIdRef.current, {
                stop() {
                  loading.suppressErrorRef.current = true;
                  exitingPipRef.current = true;
                  pausedByPoolRef.current = true;
                  releaseMediaElement(v.current);
                  setPlaying(false);
                  onPlayingChangeRef.current?.(false);
                },
              });
            }
            if (slotId) mediaPool.notifyPlay(pathRef.current);
            wake();
          }}
          onPlay={() => {
            setPlaying(true);
            onPlayingChangeRef.current?.(true);
            pausedByPoolRef.current = false;
            if (slotId) mediaPool.notifyPlay(pathRef.current);
            wake();
          }}
          onPause={(e) => {
            const m = e.currentTarget;
            pausedAtRef.current = performance.now();
            // If Chromium auto-paused right after user closed the PiP window while hidden, keep background audio playing.
            if (!isPublicGallery && !activeRef.current && !pausedByPoolRef.current && !m.ended && performance.now() - userClosedPipAtRef.current < 150) {
              void m.play().catch(() => {});
              return;
            }
            setPlaying(false);
            onPlayingChangeRef.current?.(false);
            setIdle(false);
            loading.ctrl.onPause({ seeking: m.seeking });
            if (slotId) mediaPool.notifyPause(pathRef.current);
          }}
          onEnded={(e) => {
            setPlaying(false);
            onPlayingChangeRef.current?.(false);
            setIdle(false);
            if (slotId) mediaPool.notifyPause(pathRef.current);
            loading.handlePrematureEnd(e.currentTarget);
          }}
          onWaiting={() => loading.ctrl.onWaiting()}
          onStalled={(e) => loading.ctrl.onStalled({ paused: e.currentTarget.paused, readyState: e.currentTarget.readyState })}
          onSeeking={(e) => loading.handleSeeking(e.currentTarget)}
          onSeeked={(e) => loading.ctrl.onSeeked({ paused: e.currentTarget.paused, readyState: e.currentTarget.readyState })}
          onTimeUpdate={onTime}
          onDurationChange={(e) => {
            syncDur(e.currentTarget);
            loading.handleLoadedMetadata(e.currentTarget);
          }}
          onProgress={() => {
            const m = v.current;
            if (m && m.buffered.length) setBuf(m.buffered.end(m.buffered.length - 1));
          }}
          onError={(e) => loading.handleError(e.currentTarget)}
        >
          {subs.map((s) => (
            <track key={s.url} kind="subtitles" label={s.label} src={s.url} />
          ))}
        </video>
        <VideoStatusOverlay
          load={loading.state}
          onRetry={loading.retry}
          probeResult={loading.probeResult}
          isPublicGallery={isPublicGallery}
          allowDownload={publicGallery?.allowDownload}
          downloadUrl={publicGallery?.downloadUrl}
          downloadName={item.name}
        />
        {flash && (
          <div className="mp-big" key={flash.k}>
            <div className="mp-flash">{flash.icon}</div>
          </div>
        )}
        {resumed != null && !isErrorPhase(loading.state.phase) && (
          <div className="absolute left-4 bottom-20 z-[3] rounded-lg bg-black/70 px-3 py-1.5 text-xs anim-in">
            已从 {clock(resumed)} 继续播放 ·{" "}
            <button className="underline" onClick={() => seek(0)}>
              从头开始
            </button>
          </div>
        )}
        {!isPublicGallery && (
          <div className="mp-top">
            <p className="truncate font-medium">{item.name}</p>
          </div>
        )}
        <div
          ref={barRef}
          className="mp-bar z-[3]"
          onClick={(e) => e.stopPropagation()}
          onPointerEnter={(e) => {
            lastPointerTypeRef.current = e.pointerType;
            if (e.pointerType !== "touch") {
              barHoverRef.current = true;
              wake();
            }
          }}
          onPointerMove={(e) => {
            lastPointerTypeRef.current = e.pointerType;
            if (e.pointerType !== "touch" && !barHoverRef.current) {
              barHoverRef.current = true;
              wake();
            }
          }}
          onPointerLeave={(e) => {
            if (e.pointerType !== "touch") {
              barHoverRef.current = false;
              wake();
            }
          }}
        >
          <div
            className={cx("mp-seek", drag && "drag")}
            data-testid="seekbar"
            role="slider"
            aria-label="播放进度"
            aria-valuemin={0}
            aria-valuemax={Math.floor(dur)}
            aria-valuenow={Math.floor(cur)}
            onPointerDown={onSeekDown}
            onPointerMove={onSeekMove}
            onPointerUp={endDrag}
            onPointerCancel={endDrag}
            onLostPointerCapture={endDrag}
            onPointerLeave={() => !dragRef.current && setHover(null)}
          >
            <div className="track">
              <div className="buf" style={{ width: `${dur ? (buf / dur) * 100 : 0}%` }} />
              <div className="played" style={{ width: `${pct}%` }} />
            </div>
            <div className="knob" style={{ left: `${pct}%` }} />
            {hover && (
              <div className="pointer-events-none absolute bottom-5 flex -translate-x-1/2 flex-col items-center gap-1" style={{ left: `${hover.x * 100}%` }}>
                {!hls && !isPublicGallery && <canvas ref={pc} width={160} height={90} className="rounded-md border border-white/20 bg-black" />}
                <span className="rounded bg-black/80 px-1.5 py-0.5 text-[11px] tabular-nums">{clock(hover.t)}</span>
              </div>
            )}
          </div>
          <div className="mt-1 flex items-center gap-0.5">
            <button className="mp-btn" aria-label={playing ? "暂停" : "播放"} onClick={toggle}>
              <MorphPlay playing={playing} className="size-5" />
            </button>
            <button className="mp-btn" aria-label="后退 10 秒" onClick={() => seek(cur - 10)}>
              <SkipBack className="size-[18px]" />
            </button>
            <button className="mp-btn" aria-label="前进 10 秒" onClick={() => seek(cur + 10)}>
              <SkipForward className="size-[18px]" />
            </button>
            <div className="group/vol flex items-center">
              <button className="mp-btn" aria-label={muted ? "取消静音" : "静音"} onClick={() => setMuted(!muted)}>
                <VolIcon className="size-5" />
              </button>
              <input
                type="range"
                className="mp-vol hidden sm:block"
                min={0}
                max={1}
                step={0.01}
                value={muted ? 0 : vol}
                aria-label="音量"
                onChange={(e) => (setMuted(false), setVol(Number(e.target.value)))}
              />
            </div>
            <span className="ml-2 whitespace-nowrap text-xs tabular-nums text-white/85">
              {clock(cur)} / {clock(dur)}
            </span>
            <span className="flex-1" />
            <div className="relative">
              <button
                className="mp-btn !w-auto grid-flow-col gap-1 px-2 text-[13px] font-medium"
                aria-label="倍速"
                aria-pressed={menu === "rate"}
                onClick={() => setMenu(menu === "rate" ? null : "rate")}
              >
                <Gauge className="size-[18px]" /> {rate}×
              </button>
              {menu === "rate" && (
                <Pop>
                  {RATES.map((r) => (
                    <button key={r} role="menuitemradio" aria-checked={r === rate} onClick={() => (setRateTo(r), setMenu(null))}>
                      {r === 1 ? "正常" : `${r}×`}
                      {r === rate && "✓"}
                    </button>
                  ))}
                </Pop>
              )}
            </div>
            {!isPublicGallery && (
              <div className="relative">
                <button className="mp-btn" aria-label="字幕" aria-pressed={subSel >= 0} onClick={() => setMenu(menu === "sub" ? null : "sub")}>
                  <Captions className="size-5" />
                </button>
                {menu === "sub" && (
                  <Pop>
                    <button role="menuitemradio" aria-checked={subSel < 0} onClick={() => (setSubSel(-1), setMenu(null))}>
                      关闭字幕{subSel < 0 && "✓"}
                    </button>
                    {subs.map((s, i) => (
                      <button key={s.url} role="menuitemradio" aria-checked={subSel === i} onClick={() => (setSubSel(i), setMenu(null))}>
                        {s.label}
                        {subSel === i && "✓"}
                      </button>
                    ))}
                    <label className="flex w-full cursor-pointer items-center rounded-lg px-2.5 py-1.5 text-white/80 hover:bg-white/10">
                      加载本地字幕…
                      <input
                        type="file"
                        accept=".srt,.vtt"
                        hidden
                        onChange={async (e) => {
                          const f = e.target.files?.[0];
                          if (!f) return;
                          const t = await f.text();
                          const u = URL.createObjectURL(new Blob([f.name.endsWith(".vtt") ? t : srtToVtt(t)], { type: "text/vtt" }));
                          localSubUrlsRef.current.push(u);
                          setSubs((l) => {
                            setSubSel(l.length);
                            return [...l, { label: f.name, url: u }];
                          });
                          setMenu(null);
                        }}
                      />
                    </label>
                  </Pop>
                )}
              </div>
            )}
            {"pictureInPictureEnabled" in document &&
              document.pictureInPictureEnabled &&
              typeof HTMLVideoElement !== "undefined" &&
              "requestPictureInPicture" in HTMLVideoElement.prototype && (
                <button className="mp-btn" aria-label="画中画" onClick={() => void pip()}>
                  <PictureInPicture2 className="size-5" />
                </button>
              )}
            <button className="mp-btn" aria-label={fs ? "退出全屏" : "全屏"} onClick={toggleFs}>
              {fs ? <Minimize className="size-5" /> : <Maximize className="size-5" />}
            </button>
          </div>
        </div>
      </div>
      {!isPublicGallery && (
        <div className="flex flex-wrap items-center justify-between gap-2">
          <ExternalPlayers url={url} />
          <p className="hidden text-xs text-faint lg:block">空格 播放 · ←/→ 5s · J/L 10s · ↑/↓ 音量 · F 全屏 · P 画中画 · C 字幕 · &lt;/&gt; 倍速 · 0-9 跳转</p>
        </div>
      )}
    </div>
  );
}

// ---------------------------------------------------------------- audio

type Meta = { title?: string; artist?: string; album?: string; cover?: string };
function syncsafe(b: Uint8Array, o: number) {
  return (b[o] << 21) | (b[o + 1] << 14) | (b[o + 2] << 7) | b[o + 3];
}
function decodeText(b: Uint8Array, enc: number) {
  const dec = enc === 0 ? "latin1" : enc === 1 ? "utf-16" : enc === 2 ? "utf-16be" : "utf-8";
  return new TextDecoder(dec).decode(b).replace(/\0+$/, "");
}
async function readId3(path: string, signal?: AbortSignal): Promise<Meta> {
  const r = await rawFetch(fileUrl(path), { headers: { range: "bytes=0-1048575" }, signal });
  const b = new Uint8Array(await r.arrayBuffer());
  const out: Meta = {};
  if (b.length < 10 || b[0] !== 0x49 || b[1] !== 0x44 || b[2] !== 0x33) return out;
  const ver = b[3];
  const end = Math.min(b.length, 10 + syncsafe(b, 6));
  let p = 10;
  while (p + 10 < end) {
    const id = String.fromCharCode(b[p], b[p + 1], b[p + 2], b[p + 3]);
    const size = ver === 4 ? syncsafe(b, p + 4) : (b[p + 4] << 24) | (b[p + 5] << 16) | (b[p + 6] << 8) | b[p + 7];
    if (!size || size < 0 || !/^[A-Z0-9]{4}$/.test(id)) break;
    const d = b.subarray(p + 10, Math.min(end, p + 10 + size));
    if (id === "TIT2") out.title = decodeText(d.subarray(1), d[0]);
    else if (id === "TPE1") out.artist = decodeText(d.subarray(1), d[0]);
    else if (id === "TALB") out.album = decodeText(d.subarray(1), d[0]);
    else if (id === "APIC" && !out.cover) {
      const enc = d[0];
      let q = 1;
      while (q < d.length && d[q] !== 0) q++;
      const mime = new TextDecoder("latin1").decode(d.subarray(1, q)) || "image/jpeg";
      q += 2; // NUL + picture type
      if (enc === 1 || enc === 2) {
        while (q + 1 < d.length && !(d[q] === 0 && d[q + 1] === 0)) q += 2;
        q += 2;
      } else {
        while (q < d.length && d[q] !== 0) q++;
        q += 1;
      }
      if (q < d.length) out.cover = URL.createObjectURL(new Blob([d.slice(q)], { type: mime.includes("/") ? mime : "image/jpeg" }));
    }
    p += 10 + size;
  }
  return out;
}

const hueOf = (s: string) => [...s].reduce((a, c) => (a * 31 + c.charCodeAt(0)) % 360, 7);

async function peaksOf(path: string, size: number, n: number, signal?: AbortSignal): Promise<number[] | null> {
  if (size > 40 << 20) return null;
  const r = await rawFetch(fileUrl(path), { signal });
  const ab = await r.arrayBuffer();
  const Ctx = window.AudioContext ?? (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext;
  const ac = new Ctx();
  try {
    const buf = await ac.decodeAudioData(ab);
    const ch = buf.getChannelData(0);
    const step = Math.floor(ch.length / n) || 1;
    const out: number[] = [];
    for (let i = 0; i < n; i++) {
      let m = 0;
      for (let j = i * step; j < Math.min(ch.length, (i + 1) * step); j += Math.ceil(step / 200)) m = Math.max(m, Math.abs(ch[j]));
      out.push(m);
    }
    const mx = Math.max(...out) || 1;
    return out.map((x) => x / mx);
  } finally {
    void ac.close();
  }
}

function Wave({
  peaks,
  seed,
  progress,
  onSeek,
  active,
}: {
  peaks: number[] | null;
  seed: string;
  progress: number;
  onSeek: (p: number) => void;
  active: boolean;
}) {
  const ref = useRef<HTMLCanvasElement>(null);
  const [sizeTick, setSizeTick] = useState(0);
  const bars = useMemo(
    () => peaks ?? Array.from({ length: 120 }, (_, i) => 0.25 + 0.55 * Math.abs(Math.sin(i * 0.37 + hueOf(seed)) * Math.cos(i * 0.11))),
    [peaks, seed],
  );

  useEffect(() => {
    const c = ref.current;
    if (!c || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => setSizeTick((t) => t + 1));
    ro.observe(c);
    return () => ro.disconnect();
  }, []);

  useEffect(() => {
    const c = ref.current;
    if (!c) return;
    const dpr = window.devicePixelRatio || 1;
    const w = c.clientWidth,
      h = c.clientHeight;
    if (w <= 0 || h <= 0) return;
    c.width = w * dpr;
    c.height = h * dpr;
    const g = c.getContext("2d")!;
    g.scale(dpr, dpr);
    g.clearRect(0, 0, w, h);
    const cs = getComputedStyle(c);
    const on = cs.getPropertyValue("--brand").trim() || "#d0021b";
    const off = cs.getPropertyValue("--line").trim() || "#ccc";
    const bw = w / bars.length;
    bars.forEach((p, i) => {
      const bh = Math.max(3, p * h * 0.92);
      g.fillStyle = i / bars.length < progress ? on : off;
      g.beginPath();
      g.roundRect(i * bw + 1, (h - bh) / 2, Math.max(1.5, bw - 2), bh, 2);
      g.fill();
    });
  }, [bars, progress, sizeTick, active]);

  return (
    <canvas
      ref={ref}
      data-testid="waveform"
      role="slider"
      aria-label="播放进度"
      className="h-16 w-full cursor-pointer"
      onClick={(e) => {
        const r = e.currentTarget.getBoundingClientRect();
        onSeek((e.clientX - r.left) / r.width);
      }}
    />
  );
}

function AudioStatusStrip({
  load,
  onRetry,
  probeResult,
  isPublicGallery,
  allowDownload,
  downloadUrl,
  downloadName,
}: {
  load: MediaLoadState;
  onRetry: () => void;
  probeResult?: GalleryPlayProbeResult | null;
  isPublicGallery?: boolean;
  allowDownload?: boolean;
  downloadUrl?: string | null;
  downloadName?: string;
}) {
  if (!load.visible) return null;

  if (probeResult && (probeResult.kind === "rate_limited" || probeResult.kind === "unavailable" || probeResult.kind === "auth_required")) {
    return (
      <div
        role="alert"
        data-testid="media-error"
        data-error-kind={probeResult.kind}
        className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-danger/30 bg-danger-soft px-3 py-2 text-xs text-fg"
      >
        <div className="flex min-w-0 items-center gap-2">
          <AlertCircle className="size-4 shrink-0 text-danger" aria-hidden />
          <span className="leading-snug">{probeResult.message}</span>
        </div>
        <button
          type="button"
          data-testid="media-retry"
          onClick={onRetry}
          className="btn-key inline-flex shrink-0 items-center gap-1 rounded-lg bg-accent px-2.5 py-1 text-xs font-medium text-accent-fg hover:brightness-110"
        >
          <RefreshCw className="size-3" />
          重试
        </button>
      </div>
    );
  }

  if (load.phase === "network_error" || load.phase === "unsupported" || probeResult?.kind === "unsupported") {
    const isNet = load.phase === "network_error" && probeResult?.kind !== "unsupported";
    return (
      <div
        role="alert"
        data-testid="media-error"
        data-error-kind={isNet ? "network" : "unsupported"}
        className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-danger/30 bg-danger-soft px-3 py-2 text-xs text-fg"
      >
        <div className="flex min-w-0 items-center gap-2">
          <AlertCircle className="size-4 shrink-0 text-danger" aria-hidden />
          <span className="leading-snug">
            {isNet
              ? load.offline
                ? "网络已断开，请检查连接后重试"
                : "网络连接中断，加载失败"
              : "当前浏览器无法播放此音频（格式或编码不受支持）"}
          </span>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          {!isNet && isPublicGallery && allowDownload && downloadUrl && (
            <a
              href={downloadUrl}
              download={downloadName}
              data-download-original
              className="btn-key inline-flex shrink-0 items-center gap-1 rounded-lg border border-line-2 bg-surface-1 px-2.5 py-1 text-xs font-medium text-fg hover:bg-hover"
            >
              <Download className="size-3" />
              下载原文件
            </a>
          )}
          <button
            type="button"
            data-testid="media-retry"
            onClick={onRetry}
            className="btn-key inline-flex shrink-0 items-center gap-1 rounded-lg bg-accent px-2.5 py-1 text-xs font-medium text-accent-fg hover:brightness-110"
          >
            <RefreshCw className="size-3" />
            重试
          </button>
        </div>
      </div>
    );
  }

  if (isWaitingPhase(load.phase)) {
    const hint = load.slow
      ? "等待较久，可继续等待或点击重试"
      : load.phase === "seeking"
        ? "正在定位进度…"
        : load.phase === "buffering"
          ? "缓冲中…"
          : null;
    return (
      <div
        role="status"
        aria-live="polite"
        data-testid="media-loading"
        data-load-phase={load.phase}
        data-load-slow={load.slow ? "true" : undefined}
        className="flex items-center justify-between gap-2 rounded-xl border border-line bg-surface-2/85 px-3 py-2 text-xs text-fg"
      >
        <div className="flex min-w-0 items-center gap-2">
          <Loader2 className="mp-spin size-3.5 shrink-0 text-accent" aria-hidden />
          <div className="min-w-0">
            <span className="font-medium">正在加载</span>
            {hint && <span className="ml-1.5 text-muted">{hint}</span>}
          </div>
        </div>
        {load.slow && (
          <button
            type="button"
            data-testid="media-retry"
            onClick={onRetry}
            className="btn-key inline-flex shrink-0 items-center gap-1 rounded-lg border border-line-2 bg-surface-1 px-2.5 py-1 text-xs font-medium text-fg hover:bg-hover"
          >
            <RefreshCw className="size-3" />
            重试
          </button>
        )}
      </div>
    );
  }

  return null;
}

type Mode = "list" | "one" | "shuffle" | "order";
const MODES: { id: Mode; label: string; icon: ReactNode }[] = [
  { id: "list", label: "列表循环", icon: <Repeat className="size-[18px]" /> },
  { id: "one", label: "单曲循环", icon: <Repeat1 className="size-[18px]" /> },
  { id: "shuffle", label: "随机播放", icon: <Shuffle className="size-[18px]" /> },
  { id: "order", label: "顺序播放", icon: <ListOrdered className="size-[18px]" /> },
];

export function AudioPlayer({
  item,
  siblings,
  onPick,
  active = true,
  slotId,
  autoPlayInBackground = false,
  publicGallery,
}: {
  item: FsItem;
  siblings: FsItem[];
  onPick: (i: FsItem) => void;
  active?: boolean;
  slotId?: string;
  autoPlayInBackground?: boolean;
  publicGallery?: PublicGalleryAudioOpts;
}) {
  const isPublicGallery = Boolean(publicGallery);
  const publicUnplayable = Boolean(publicGallery && !publicGallery.playable);
  const url = useMemo(() => publicGallery?.srcUrl ?? fileUrl(item.path), [publicGallery?.srcUrl, item.path]);
  const a = useRef<HTMLAudioElement>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const list = useMemo(
    () => (isPublicGallery ? [] : siblings.filter((s) => !s.is_dir && kindOf(s.name) === "audio")),
    [isPublicGallery, siblings],
  );
  const idx = Math.max(0, list.findIndex((s) => s.path === item.path));
  const [playing, setPlaying] = useState(false);
  const [cur, setCur] = useState(0);
  const [dur, setDur] = useState(0);
  const [vol, setVol] = useState(() => Number(localStorage.getItem("dh_vol") ?? 1));
  const [muted, setMuted] = useState(false);
  const [rate, setRate] = useState(1);
  const [rateMenu, setRateMenu] = useState(false);
  const [mode, setMode] = useState<Mode>(() => (localStorage.getItem("dh_amode") as Mode) || "list");
  const [meta, setMeta] = useState<Meta>({});
  const [peaks, setPeaks] = useState<number[] | null>(null);
  const [publicCoverFailed, setPublicCoverFailed] = useState(() =>
    Boolean(
      publicGallery &&
        (publicGallery.hasCover === false ||
          !publicGallery.coverUrl ||
          isAudioNoCoverCached(publicGallery.coverUrl)),
    ),
  );
  useEffect(() => {
    setPublicCoverFailed(
      Boolean(
        publicGallery &&
          (publicGallery.hasCover === false ||
            !publicGallery.coverUrl ||
            isAudioNoCoverCached(publicGallery.coverUrl)),
      ),
    );
  }, [publicGallery?.coverUrl, publicGallery?.hasCover, item.path]);

  const pathRef = useRef(item.path);
  pathRef.current = item.path;
  const urlRef = useRef(url);
  urlRef.current = url;
  const activeRef = useRef(active);
  activeRef.current = active;
  const onPlayingChangeRef = useRef(publicGallery?.onPlayingChange);
  onPlayingChangeRef.current = publicGallery?.onPlayingChange;
  const onAuthRequiredRef = useRef(publicGallery?.onAuthRequired);
  onAuthRequiredRef.current = publicGallery?.onAuthRequired;
  const publicIdRef = useRef(`gal-aud-${Math.random().toString(36).slice(2, 10)}`);
  const autoPlayDoneRef = useRef(false);
  const autoAdvancePendingRef = useRef(autoPlayInBackground);
  const pausedByPoolRef = useRef(false);
  const syncDur = useCallback((m: HTMLMediaElement | null) => {
    if (!m) return;
    const d = m.duration;
    if (isFinite(d) && d > 0) setDur((prev) => (prev === d ? prev : d));
  }, []);
  useEffect(() => {
    autoPlayDoneRef.current = false;
    syncDur(a.current);
  }, [item.path, url, syncDur]);
  useEffect(() => {
    if (!autoPlayInBackground) return;
    autoAdvancePendingRef.current = true;
    pausedByPoolRef.current = false;
    const m = a.current;
    if (m && m.paused && m.readyState >= 2) {
      void m.play().catch(() => {});
    }
  }, [autoPlayInBackground]);
  const coverUrlRef = useRef<string | null>(null);
  const id3AbortRef = useRef<AbortController | null>(null);
  const peaksAbortRef = useRef<AbortController | null>(null);

  const loading = useMediaLoading(url, a, {
    rate,
    vol,
    muted,
    resolveSrc: () => urlRef.current,
    probeOnError: isPublicGallery,
    disabled: publicUnplayable,
    onAuthRequired: () => onAuthRequiredRef.current?.(),
    onBeforeRetry: () => {
      id3AbortRef.current?.abort();
      id3AbortRef.current = null;
      peaksAbortRef.current?.abort();
      peaksAbortRef.current = null;
    },
    onSeekApplied: (t) => setCur(t),
    onErrorPause: () => {
      setPlaying(false);
      onPlayingChangeRef.current?.(false);
      if (slotId) mediaPool.notifyPause(pathRef.current);
    },
  });
  const resumed = usePos(item.path, a, loading.canAutoRestore, loading.safePos, !isPublicGallery);

  // Public gallery mutual-exclusion & strict disconnect on close/switch/leave.
  useEffect(() => {
    if (!isPublicGallery || publicUnplayable) return;
    const pid = publicIdRef.current;
    galleryPlayback.activate(pid, {
      stop() {
        loading.suppressErrorRef.current = true;
        pausedByPoolRef.current = true;
        autoAdvancePendingRef.current = false;
        releaseMediaElement(a.current);
        setPlaying(false);
        onPlayingChangeRef.current?.(false);
      },
    });
    return () => {
      galleryPlayback.stop(pid);
    };
  }, [isPublicGallery, publicUnplayable, url, loading.suppressErrorRef]);

  // Register handle with persistent media pool for mutual exclusion and clean release.
  useEffect(() => {
    if (!slotId) return;
    return mediaPool.registerHandle(slotId, {
      pause() {
        pausedByPoolRef.current = true;
        autoAdvancePendingRef.current = false;
        a.current?.pause();
      },
      play() {
        const m = a.current;
        if (!m) return;
        pausedByPoolRef.current = false;
        autoAdvancePendingRef.current = true;
        autoPlayDoneRef.current = false;
        if (m.ended) {
          loading.noteSeekTarget(0);
          m.currentTime = 0;
        }
        void m.play().catch(() => {});
      },
      release() {
        loading.suppressErrorRef.current = true;
        pausedByPoolRef.current = true;
        autoAdvancePendingRef.current = false;
        releaseMediaElement(a.current);
      },
      isPlaying() {
        const m = a.current;
        return Boolean(m && !m.paused && !m.ended);
      },
      keepAliveInGesture() {
        const m = a.current;
        if (m && !m.paused && !m.ended) {
          void m.play().catch(() => {});
        }
      },
    });
  }, [slotId, loading.suppressErrorRef, loading.noteSeekTarget]);

  // Release active audio element connection only on unmount (keep the same <audio> element across
  // playlist track changes so background auto-advance stays user-activated in Firefox).
  useEffect(() => {
    const suppressRef = loading.suppressErrorRef;
    suppressRef.current = false;
    return () => {
      suppressRef.current = true;
      releaseMediaElement(a.current);
    };
  }, [loading.suppressErrorRef]);

  // When switching tracks on the same <audio> element, load the new src before effects run
  // so usePos/useMediaLoading never read the previous track's readyState/duration, then play if active or auto-advancing.
  const lastAudioPathRef = useRef(item.path);
  useLayoutEffect(() => {
    if (lastAudioPathRef.current === item.path) return;
    lastAudioPathRef.current = item.path;
    const m = a.current;
    if (!m) return;
    pausedByPoolRef.current = false;
    setCur(0);
    setDur(0);
    m.load();
    if (activeRef.current || autoAdvancePendingRef.current) {
      void m.play().catch(() => {});
    }
  }, [item.path]);

  // Track change: keep showing the previous track's cover / title / waveform / colour until the new ones
  // are decoded, then swap once (no blank frame in between — r6 #2 "切歌闪一下").
  const [metaFor, setMetaFor] = useState(item.path);
  const hue = hueOf(metaFor.slice(metaFor.lastIndexOf("/") + 1));
  useEffect(() => {
    if (isPublicGallery) {
      setMeta({});
      setPeaks(null);
      setMetaFor(item.path);
      return;
    }
    let live = true;
    const done = (m: Meta) => {
      if (!live) {
        if (m.cover) URL.revokeObjectURL(m.cover);
        return;
      }
      live = false;
      if (coverUrlRef.current && coverUrlRef.current !== m.cover) {
        URL.revokeObjectURL(coverUrlRef.current);
      }
      coverUrlRef.current = m.cover ?? null;
      setMeta(m);
      setMetaFor(item.path);
    };
    let peaksLive = true;
    const id3Ac = new AbortController();
    const peaksAc = new AbortController();
    id3AbortRef.current?.abort();
    peaksAbortRef.current?.abort();
    id3AbortRef.current = id3Ac;
    peaksAbortRef.current = peaksAc;
    readId3(item.path, id3Ac.signal).then(done, () => done({}));
    const t = setTimeout(() => {
      id3Ac.abort();
      done({});
    }, 1500); // slow / huge file: fall back to the file name and abort the stalled fetch
    peaksOf(item.path, item.size, 140, peaksAc.signal).then(
      (p) => peaksLive && setPeaks(p),
      () => peaksLive && setPeaks(null),
    );
    return () => {
      live = false;
      peaksLive = false;
      clearTimeout(t);
      id3Ac.abort();
      peaksAc.abort();
      if (id3AbortRef.current === id3Ac) id3AbortRef.current = null;
      if (peaksAbortRef.current === peaksAc) peaksAbortRef.current = null;
    };
  }, [isPublicGallery, item.path, item.size]);

  useEffect(
    () => () => {
      if (coverUrlRef.current) {
        URL.revokeObjectURL(coverUrlRef.current);
        coverUrlRef.current = null;
      }
    },
    [],
  );

  useEffect(() => {
    if (a.current) (a.current.volume = vol, (a.current.muted = muted), localStorage.setItem("dh_vol", String(vol)));
  }, [vol, muted]);
  useEffect(() => {
    if (a.current) a.current.playbackRate = rate;
  }, [rate, item.path]);
  useEffect(() => localStorage.setItem("dh_amode", mode), [mode]);

  const step = useCallback(
    (d: 1 | -1, auto = false) => {
      if (!list.length) return;
      if (auto && mode === "one") {
        if (a.current) {
          loading.noteSeekTarget(0);
          a.current.currentTime = 0;
          void a.current.play().catch(() => {});
        }
        return;
      }
      if (mode === "shuffle" && list.length > 1) {
        let n = idx;
        while (n === idx) n = Math.floor(Math.random() * list.length);
        if (auto) autoAdvancePendingRef.current = true;
        return onPick(list[n]);
      }
      const n = idx + d;
      if (n >= list.length) {
        if (mode === "order" && auto) return undefined;
        if (auto) autoAdvancePendingRef.current = true;
        return onPick(list[0]);
      }
      if (n < 0) return onPick(list[list.length - 1]);
      if (auto) autoAdvancePendingRef.current = true;
      onPick(list[n]);
    },
    [list, idx, mode, onPick, loading],
  );
  const toggle = useCallback(() => {
    const m = a.current;
    if (!m) return;
    if (m.paused) {
      pausedByPoolRef.current = false;
      void m.play().catch(() => {});
    } else {
      m.pause();
    }
  }, []);
  const seek = useCallback(
    (t: number) => {
      loading.seekUserTime(t);
    },
    [loading],
  );

  // Keyboard shortcuts are ONLY bound while this player is the active visible tab.
  useEffect(() => {
    if (!active || publicUnplayable) return;
    const onKey = (e: KeyboardEvent) => {
      const el = a.current;
      if (!el || !el.isConnected || el.closest("[hidden],.hidden") || e.metaKey || e.ctrlKey || e.altKey) return;
      const target = e.target as HTMLElement | null;
      if (isPublicGallery) {
        if (target?.closest('input:not([type="range"]),textarea,select,[contenteditable="true"]')) return;
        const lb = document.querySelector("[data-gallery-lightbox]");
        if (lb && !lb.contains(el)) return;
      } else {
        if (target?.closest("input,textarea,select,[role=dialog]")) return;
      }
      const k = e.key;
      const isPlayingNow = !el.paused && !el.ended;
      const focusInsidePlayer = Boolean(target && rootRef.current?.contains(target));
      if (isPublicGallery && (k === "ArrowLeft" || k === "ArrowRight" || k === "ArrowUp" || k === "ArrowDown")) {
        if (!isPlayingNow && !focusInsidePlayer) return;
      }
      if (k === " ") toggle();
      else if (k === "ArrowRight") seek(el.currentTime + 5);
      else if (k === "ArrowLeft") seek(el.currentTime - 5);
      else if (k === "ArrowUp") setVol((x) => Math.min(1, +(x + 0.05).toFixed(2)));
      else if (k === "ArrowDown") setVol((x) => Math.max(0, +(x - 0.05).toFixed(2)));
      else if (k === "n" && !isPublicGallery) step(1);
      else if (k === "p" && !isPublicGallery) step(-1);
      else if (k === "m") setMuted((x) => !x);
      else return;
      e.preventDefault();
      if (isPublicGallery) e.stopPropagation();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [active, isPublicGallery, publicUnplayable, toggle, seek, step]);

  const VolIcon = muted || vol === 0 ? VolumeX : vol < 0.5 ? Volume1 : Volume2;
  const ready = metaFor === item.path;
  const title = meta.title || (ready ? item.name : list.find((x) => x.path === metaFor)?.name ?? item.name).replace(/\.[^.]+$/, "");
  const modeInfo = MODES.find((m) => m.id === mode)!;
  // track change: title / artist cross-fade 450 ms, content swaps at the midpoint
  const sub = [meta.artist, meta.album].filter(Boolean).join(" · ") || fmtSize((ready ? item : list.find((x) => x.path === metaFor) ?? item).size);
  const [shown, setShown] = useState({ title, sub });
  const [fade, setFade] = useState(false);
  useEffect(() => {
    if (shown.title === title && shown.sub === sub) return;
    if (reducedMotion()) return setShown({ title, sub });
    setFade(true);
    const t = setTimeout(() => (setShown({ title, sub }), setFade(false)), 225);
    return () => clearTimeout(t);
  }, [title, sub]); // eslint-disable-line react-hooks/exhaustive-deps

  if (isPublicGallery && publicGallery) {
    const colorCard = getAudioColorCardStyle(item.name);
    const publicTitle = publicGallery.displayTitle?.trim() || item.name.replace(/\.[^.]+$/, "");
    const effectiveDur = dur > 0 ? dur : publicGallery.durationHint ?? 0;
    const showPublicCover = Boolean(publicGallery.coverUrl && !publicCoverFailed);
    const fileExt = ext(item.name).toUpperCase();

    return (
      <div
        ref={rootRef}
        className={cx("mx-auto flex w-full max-w-md flex-col gap-3", publicGallery.compact ? "max-w-full" : "")}
        data-testid="audio-player"
        data-gallery-media-player="audio"
        data-gallery-media-playing={playing ? "true" : "false"}
        data-media-path={item.path}
        onClick={(e) => e.stopPropagation()}
        onPointerDown={(e) => e.stopPropagation()}
      >
        <section
          className={cx(
            "relative flex flex-col gap-3.5 rounded-2xl border p-4 shadow-card sm:p-5",
            publicGallery.compact && "gap-2.5 p-3.5",
          )}
          style={{
            background: "var(--gal-surface, var(--surface-1))",
            borderColor: "var(--gal-border-strong, var(--line))",
            color: "var(--gal-ink, var(--fg))",
          }}
          data-testid="music-player"
        >
          {/* Cover artwork or deterministic high-contrast color card + song title */}
          <div className="flex items-center gap-3.5">
            <div
              className="relative size-20 shrink-0 overflow-hidden rounded-xl border sm:size-24"
              style={{
                background: `linear-gradient(145deg, ${colorCard.bg}, ${colorCard.bgEnd})`,
                borderColor: "var(--gal-border, var(--line))",
                color: colorCard.ink,
              }}
              data-audio-card-palette={colorCard.id}
            >
              <div className="flex size-full flex-col items-center justify-center p-2 text-center">
                <Music className="size-6 opacity-90" aria-hidden />
                {effectiveDur > 0 && (
                  <span className="mt-1 font-mono text-[10px] opacity-85 tabular-nums">
                    {formatDuration(effectiveDur)}
                  </span>
                )}
              </div>
              {showPublicCover && publicGallery.coverUrl && (
                <img
                  src={publicGallery.coverUrl}
                  alt={publicTitle}
                  data-testid="audio-cover"
                  onError={() => {
                    markAudioNoCover(publicGallery.coverUrl!);
                    setPublicCoverFailed(true);
                  }}
                  className="absolute inset-0 size-full object-cover"
                />
              )}
            </div>
            <div className="min-w-0 flex-1">
              <p className="truncate text-base font-semibold leading-snug" data-testid="audio-title" title={publicTitle}>
                {publicTitle}
              </p>
              <p className="mt-1 truncate text-xs opacity-70">
                {[fileExt || "音频", effectiveDur > 0 ? formatDuration(effectiveDur) : null, fmtSize(item.size)]
                  .filter(Boolean)
                  .join(" · ")}
              </p>
            </div>
          </div>

          {publicUnplayable ? (
            <div
              role="alert"
              data-testid="media-error"
              data-error-kind="unsupported"
              className="flex flex-col gap-2.5 rounded-xl border border-danger/30 bg-danger-soft p-3 text-xs"
            >
              <div className="flex items-start gap-2">
                <AlertCircle className="mt-0.5 size-4 shrink-0 text-danger" aria-hidden />
                <div className="space-y-0.5">
                  <p className="font-medium">当前浏览器不支持在线播放此音频格式</p>
                  <p className="opacity-80">
                    {fileExt ? `${fileExt} 格式` : "该文件格式"}无法在网页中直接解码播放。
                    {publicGallery.allowDownload && publicGallery.downloadUrl
                      ? "你可以下载原文件后使用本地播放器收听。"
                      : "当前展厅未开启下载权限。"}
                  </p>
                </div>
              </div>
              {publicGallery.allowDownload && publicGallery.downloadUrl && (
                <div>
                  <a
                    href={publicGallery.downloadUrl}
                    download={item.name}
                    data-download-original
                    className="btn-key inline-flex items-center gap-1.5 rounded-full px-3.5 py-1.5 text-xs font-medium"
                    style={{
                      background: "var(--gal-btn-dark-bg, var(--brand))",
                      color: "var(--gal-btn-dark-fg, #fff)",
                    }}
                  >
                    <Download className="size-3.5" />
                    下载原文件
                  </a>
                </div>
              )}
            </div>
          ) : (
            <>
              <DotViz playing={playing && active} />
              <AudioStatusStrip
                load={loading.state}
                onRetry={loading.retry}
                probeResult={loading.probeResult}
                isPublicGallery
                allowDownload={publicGallery.allowDownload}
                downloadUrl={publicGallery.downloadUrl}
                downloadName={item.name}
              />
              <Wave
                peaks={null}
                seed={item.name}
                progress={effectiveDur ? cur / effectiveDur : 0}
                onSeek={(p) => loading.seekUserRatio(p)}
                active={active}
              />
              <div className="-mt-2 flex justify-between font-mono text-xs opacity-70 tabular-nums">
                <span>{clock(cur)}</span>
                <span>{clock(effectiveDur)}</span>
              </div>
              <div className="flex items-center justify-center gap-2">
                <button
                  type="button"
                  aria-label="后退 10 秒"
                  onClick={() => seek(cur - 10)}
                  className="grid size-9 place-items-center rounded-full hover:bg-black/10 dark:hover:bg-white/10"
                >
                  <SkipBack className="size-4" />
                </button>
                <button
                  type="button"
                  aria-label={playing ? "暂停" : "播放"}
                  onClick={toggle}
                  className="grid size-12 place-items-center rounded-full shadow-pop transition active:scale-95 hover:brightness-110"
                  style={{
                    background: "var(--gal-accent, var(--brand))",
                    color: "#ffffff",
                  }}
                >
                  <MorphPlay playing={playing} className="size-5" />
                </button>
                <button
                  type="button"
                  aria-label="前进 10 秒"
                  onClick={() => seek(cur + 10)}
                  className="grid size-9 place-items-center rounded-full hover:bg-black/10 dark:hover:bg-white/10"
                >
                  <SkipForward className="size-4" />
                </button>
                <div className="relative">
                  <button
                    type="button"
                    aria-label="倍速"
                    onClick={() => setRateMenu(!rateMenu)}
                    className="grid h-9 min-w-9 place-items-center rounded-full px-2 text-xs font-semibold opacity-75 hover:opacity-100"
                  >
                    {rate}×
                  </button>
                  {rateMenu && (
                    <div className="pop-surface absolute bottom-11 left-1/2 z-20 -translate-x-1/2 rounded-xl p-1 text-[13px]">
                      {RATES.map((r) => (
                        <button
                          type="button"
                          key={r}
                          onClick={() => (setRate(r), setRateMenu(false))}
                          className={cx("block w-full rounded-lg px-4 py-1.5 text-left hover:bg-hover", r === rate && "text-brand")}
                        >
                          {r}×
                        </button>
                      ))}
                    </div>
                  )}
                </div>
              </div>
              <div className="flex items-center gap-2">
                <button
                  type="button"
                  aria-label={muted ? "取消静音" : "静音"}
                  onClick={() => setMuted(!muted)}
                  className="grid size-8 place-items-center rounded-full opacity-75 hover:opacity-100"
                >
                  <VolIcon className="size-[18px]" />
                </button>
                <input
                  type="range"
                  min={0}
                  max={1}
                  step={0.01}
                  value={muted ? 0 : vol}
                  aria-label="音量"
                  onChange={(e) => (setMuted(false), setVol(Number(e.target.value)))}
                  className="h-1 flex-1 accent-[var(--gal-accent,var(--brand))]"
                />
              </div>
              <audio
                key={url}
                ref={a}
                src={url}
                autoPlay={publicGallery.autoPlay ?? true}
                crossOrigin="anonymous"
                onLoadStart={() => loading.ctrl.onLoadStart()}
                onLoadedMetadata={(e) => {
                  syncDur(e.currentTarget);
                  loading.handleLoadedMetadata(e.currentTarget);
                }}
                onLoadedData={(e) => {
                  syncDur(e.currentTarget);
                  loading.clearProbeResult();
                  loading.ctrl.onLoadedData({ seeking: e.currentTarget.seeking });
                }}
                onCanPlay={(e) => {
                  const m = e.currentTarget;
                  syncDur(m);
                  loading.clearProbeResult();
                  loading.ctrl.onCanPlay({ seeking: m.seeking });
                  const wantAutoPlay = publicGallery.autoPlay ?? true;
                  if (wantAutoPlay && !autoPlayDoneRef.current && activeRef.current && m.paused && !pausedByPoolRef.current) {
                    autoPlayDoneRef.current = true;
                    void m.play().catch(() => {});
                  }
                }}
                onCanPlayThrough={(e) => {
                  syncDur(e.currentTarget);
                  loading.ctrl.onCanPlay({ seeking: e.currentTarget.seeking });
                }}
                onPlaying={(e) => {
                  syncDur(e.currentTarget);
                  autoPlayDoneRef.current = true;
                  pausedByPoolRef.current = false;
                  loading.clearProbeResult();
                  loading.ctrl.onPlaying();
                  setPlaying(true);
                  onPlayingChangeRef.current?.(true);
                  galleryPlayback.activate(publicIdRef.current, {
                    stop() {
                      loading.suppressErrorRef.current = true;
                      pausedByPoolRef.current = true;
                      releaseMediaElement(a.current);
                      setPlaying(false);
                      onPlayingChangeRef.current?.(false);
                    },
                  });
                }}
                onPlay={() => {
                  pausedByPoolRef.current = false;
                  setPlaying(true);
                  onPlayingChangeRef.current?.(true);
                }}
                onPause={(e) => {
                  setPlaying(false);
                  onPlayingChangeRef.current?.(false);
                  loading.ctrl.onPause({ seeking: e.currentTarget.seeking });
                }}
                onWaiting={() => loading.ctrl.onWaiting()}
                onStalled={(e) => loading.ctrl.onStalled({ paused: e.currentTarget.paused, readyState: e.currentTarget.readyState })}
                onSeeking={(e) => loading.handleSeeking(e.currentTarget)}
                onSeeked={(e) => loading.ctrl.onSeeked({ paused: e.currentTarget.paused, readyState: e.currentTarget.readyState })}
                onTimeUpdate={(e) => {
                  syncDur(e.currentTarget);
                  setCur(e.currentTarget.currentTime);
                  loading.handleTimeUpdate(e.currentTarget);
                }}
                onDurationChange={(e) => {
                  syncDur(e.currentTarget);
                  loading.handleLoadedMetadata(e.currentTarget);
                }}
                onEnded={(e) => {
                  setPlaying(false);
                  onPlayingChangeRef.current?.(false);
                  loading.handlePrematureEnd(e.currentTarget);
                }}
                onError={(e) => loading.handleError(e.currentTarget)}
              />
            </>
          )}
        </section>
      </div>
    );
  }

  return (
    <div
      ref={rootRef}
      className="ap-root mx-auto flex h-full min-h-0 w-full max-w-4xl flex-col gap-4 lg:flex-row"
      data-testid="audio-player"
      data-media-path={item.path}
      data-track={metaFor}
      style={{ ["--ap-h" as string]: `hsl(${hue} 70% 55%)` }}
    >
      <section className="ap relative mt-[98px] flex shrink-0 flex-col gap-4 rounded-[28px] border border-line p-5 pt-[14px] shadow-card lg:w-[22rem]" data-testid="music-player">
        {/* music-player widget (21st smammar): half vinyl peeks out of the card, 7s/turn while playing */}
        <div className="mp-disc-wrap" style={{ top: -98, height: 98, overflow: "hidden" }} aria-hidden>
          <div
            data-testid="vinyl"
            data-playing={playing ? "" : undefined}
            className={cx("mp-disc spin", !playing && "paused")}
            style={{ ["--mp-a" as string]: `hsl(${hue} 70% 58%)`, ["--mp-b" as string]: `hsl(${(hue + 60) % 360} 70% 40%)` }}
          >
            {meta.cover && <img key={meta.cover} src={meta.cover} alt="" data-testid="audio-cover" className="mp-cover absolute inset-0 size-full rounded-full object-cover opacity-90" />}
            <span className="absolute inset-0 rounded-full" style={{ background: "repeating-radial-gradient(circle, rgb(255 255 255 / .06) 0 2px, rgb(0 0 0 / .08) 2px 4px)" }} />
          </div>
        </div>
        <div className={cx("mp-meta min-w-0", fade && "x")}>
          <p className="truncate text-base font-semibold" data-testid="audio-title">
            {shown.title}
          </p>
          <p className="truncate text-xs text-muted">{shown.sub}</p>
        </div>
        <DotViz playing={playing && active} />
        <AudioStatusStrip load={loading.state} onRetry={loading.retry} />
        <Wave
          peaks={peaks}
          seed={item.name}
          progress={dur ? cur / dur : 0}
          onSeek={(p) => loading.seekUserRatio(p)}
          active={active}
        />
        <div className="-mt-3 flex justify-between text-xs tabular-nums text-muted">
          <span>{clock(cur)}</span>
          <span>{clock(dur)}</span>
        </div>
        <div className="flex items-center justify-center gap-2">
          <button
            aria-label={modeInfo.label}
            title={modeInfo.label}
            onClick={() => setMode(MODES[(MODES.findIndex((m) => m.id === mode) + 1) % MODES.length].id)}
            className="grid size-10 place-items-center rounded-full text-muted hover:bg-hover hover:text-fg"
          >
            {modeInfo.icon}
          </button>
          <button aria-label="上一首" onClick={() => step(-1)} className="grid size-10 place-items-center rounded-full hover:bg-hover">
            <SkipBack className="size-5" />
          </button>
          <button
            aria-label={playing ? "暂停" : "播放"}
            onClick={toggle}
            className="grid size-14 place-items-center rounded-full bg-brand text-white shadow-pop transition active:scale-95 hover:brightness-110"
          >
            <MorphPlay playing={playing} className="size-6" />
          </button>
          <button aria-label="下一首" onClick={() => step(1)} className="grid size-10 place-items-center rounded-full hover:bg-hover">
            <SkipForward className="size-5" />
          </button>
          <div className="relative">
            <button
              aria-label="倍速"
              onClick={() => setRateMenu(!rateMenu)}
              className="grid h-10 min-w-10 place-items-center rounded-full px-2 text-xs font-semibold text-muted hover:bg-hover hover:text-fg"
            >
              {rate}×
            </button>
            {rateMenu && (
              <div className="pop-surface absolute bottom-12 left-1/2 z-10 -translate-x-1/2 rounded-xl p-1 text-[13px]">
                {RATES.map((r) => (
                  <button key={r} onClick={() => (setRate(r), setRateMenu(false))} className={cx("block w-full rounded-lg px-4 py-1.5 text-left hover:bg-hover", r === rate && "text-brand")}>
                    {r}×
                  </button>
                ))}
              </div>
            )}
          </div>
        </div>
        <div className="flex items-center gap-2">
          <button aria-label={muted ? "取消静音" : "静音"} onClick={() => setMuted(!muted)} className="grid size-8 place-items-center rounded-full text-muted hover:bg-hover">
            <VolIcon className="size-[18px]" />
          </button>
          <input
            type="range"
            min={0}
            max={1}
            step={0.01}
            value={muted ? 0 : vol}
            aria-label="音量"
            onChange={(e) => (setMuted(false), setVol(Number(e.target.value)))}
            className="h-1 flex-1 accent-[var(--brand)]"
          />
        </div>
        {resumed != null && !isErrorPhase(loading.state.phase) && <p className="text-center text-xs text-muted">已从 {clock(resumed)} 继续</p>}
        <audio
          ref={a}
          src={url}
          autoPlay
          crossOrigin="anonymous"
          onLoadStart={() => loading.ctrl.onLoadStart()}
          onLoadedMetadata={(e) => {
            syncDur(e.currentTarget);
            loading.handleLoadedMetadata(e.currentTarget);
          }}
          onLoadedData={(e) => {
            syncDur(e.currentTarget);
            loading.ctrl.onLoadedData({ seeking: e.currentTarget.seeking });
          }}
          onCanPlay={(e) => {
            const m = e.currentTarget;
            syncDur(m);
            loading.ctrl.onCanPlay({ seeking: m.seeking });
            if (!autoPlayDoneRef.current && (activeRef.current || autoAdvancePendingRef.current) && m.paused && !pausedByPoolRef.current) {
              autoPlayDoneRef.current = true;
              void m.play().catch(() => {});
            }
          }}
          onCanPlayThrough={(e) => {
            syncDur(e.currentTarget);
            loading.ctrl.onCanPlay({ seeking: e.currentTarget.seeking });
          }}
          onPlaying={(e) => {
            syncDur(e.currentTarget);
            autoPlayDoneRef.current = true;
            autoAdvancePendingRef.current = false;
            pausedByPoolRef.current = false;
            loading.ctrl.onPlaying();
            setPlaying(true);
            if (slotId) mediaPool.notifyPlay(pathRef.current);
          }}
          onPlay={() => {
            pausedByPoolRef.current = false;
            setPlaying(true);
            if (slotId) mediaPool.notifyPlay(pathRef.current);
          }}
          onPause={(e) => {
            setPlaying(false);
            loading.ctrl.onPause({ seeking: e.currentTarget.seeking });
            if (slotId) mediaPool.notifyPause(pathRef.current);
          }}
          onWaiting={() => loading.ctrl.onWaiting()}
          onStalled={(e) => loading.ctrl.onStalled({ paused: e.currentTarget.paused, readyState: e.currentTarget.readyState })}
          onSeeking={(e) => loading.handleSeeking(e.currentTarget)}
          onSeeked={(e) => loading.ctrl.onSeeked({ paused: e.currentTarget.paused, readyState: e.currentTarget.readyState })}
          onTimeUpdate={(e) => {
            syncDur(e.currentTarget);
            setCur(e.currentTarget.currentTime);
            loading.handleTimeUpdate(e.currentTarget);
          }}
          onDurationChange={(e) => {
            syncDur(e.currentTarget);
            loading.handleLoadedMetadata(e.currentTarget);
          }}
          onEnded={(e) => {
            setPlaying(false);
            if (slotId) mediaPool.notifyPause(pathRef.current);
            if (loading.handlePrematureEnd(e.currentTarget)) return;
            step(1, true);
          }}
          onError={(e) => loading.handleError(e.currentTarget)}
        />
      </section>
      <section className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-2xl border border-line bg-panel">
        <header className="flex items-center justify-between border-b border-line px-4 py-2 text-xs text-muted">
          <span>播放列表 · {list.length} 首</span>
          <span>N 下一首 · P 上一首 · 空格 播放</span>
        </header>
        <ol className="min-h-0 flex-1 overflow-auto scroll-thin text-[13px]" data-testid="playlist">
          {list.map((s, i) => {
            const on = s.path === item.path;
            return (
              <li key={s.path}>
                <button
                  onClick={() => onPick(s)}
                  aria-current={on}
                  className={cx("flex w-full items-center gap-3 px-4 py-2.5 text-left transition hover:bg-hover", on && "bg-brand-soft text-brand")}
                >
                  <span className="grid w-6 place-items-center text-right text-xs text-faint">
                    {on ? (
                      <span className={cx("eq text-brand", !playing && "paused")}>
                        <i />
                        <i />
                        <i />
                      </span>
                    ) : (
                      i + 1
                    )}
                  </span>
                  <span className="min-w-0 flex-1 truncate">{s.name.replace(/\.[^.]+$/, "")}</span>
                  <span className="text-xs text-faint">{fmtSize(s.size)}</span>
                </button>
              </li>
            );
          })}
        </ol>
      </section>
    </div>
  );
}

/** 21-column dot visualizer (three mixed sines, 60 ms tick, 6–30 px); static when paused / reduced motion. */
function DotViz({ playing }: { playing: boolean }) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const dots = [...(ref.current?.children ?? [])] as HTMLElement[];
    if (!playing || reducedMotion()) return void dots.forEach((d) => (d.style.height = "6px"));
    let t = 0;
    const id = setInterval(() => {
      t += 0.06;
      dots.forEach((d, i) => {
        const v = Math.sin(t * 5 + i * 0.7) * 0.5 + Math.sin(t * 8.3 + i * 1.9) * 0.3 + Math.sin(t * 2.1 + i * 0.35) * 0.4;
        d.style.height = `${6 + Math.max(0, v) * 24}px`;
      });
    }, 60);
    return () => clearInterval(id);
  }, [playing]);
  return (
    <div ref={ref} className="mp-viz" data-testid="dot-viz" aria-hidden>
      {Array.from({ length: 21 }, (_, i) => (
        <span key={i} />
      ))}
    </div>
  );
}
