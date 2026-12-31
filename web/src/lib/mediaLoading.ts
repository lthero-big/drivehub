// Media loading, buffering, seeking, slow-timeout, and error classification state machine.
// Pure logic (no React/DOM dependency) so transitions can be unit-tested deterministically.

export const LOADING_SHOW_DELAY_MS = 300;
export const LOADING_SLOW_TIMEOUT_MS = 15_000;
export const STALL_WATCHDOG_MS = 1_000;
export const MIN_REMEMBER_DURATION_SEC = 20;
export const MIN_REMEMBER_POS_SEC = 5;

/**
 * Firefox sets `m.error` to `MEDIA_ERR_DECODE` with message `OnMediaSinkAudioError`
 * when no audio output device is available (or the active audio device disconnects),
 * while falling back to a silent clock and keeping `m.error` populated until `load()`.
 */
export function isNonFatalMediaError(error?: { code?: number | null; message?: string | null } | null): boolean {
  if (!error) return false;
  return (error.message ?? "").toLowerCase().includes("onmediasinkaudioerror");
}

export function hasFatalMediaError(error?: { code?: number | null; message?: string | null } | null): boolean {
  return Boolean(error) && !isNonFatalMediaError(error);
}

/**
 * Appends or replaces a unique `_retry` cache-busting query parameter on HTTP(S)/relative media URLs
 * so browsers like Firefox do not reuse an HTTP/MediaCache entry blocked behind a stalled connection.
 * Preserves existing query parameters (auth/share/gallery tokens, path, preview, inline) and hash;
 * leaves `blob:` / `data:` URLs untouched.
 */
export function buildRetryMediaUrl(rawUrl: string, nonce: string): string {
  const trimmed = rawUrl.trim();
  if (!trimmed || /^(?:blob|data):/i.test(trimmed)) return rawUrl;
  const cleanNonce = nonce.trim();
  if (!cleanNonce) return rawUrl;

  const hashIdx = trimmed.indexOf("#");
  const withoutHash = hashIdx >= 0 ? trimmed.slice(0, hashIdx) : trimmed;
  const hash = hashIdx >= 0 ? trimmed.slice(hashIdx) : "";
  const qIdx = withoutHash.indexOf("?");
  const base = qIdx >= 0 ? withoutHash.slice(0, qIdx) : withoutHash;
  const params = new URLSearchParams(qIdx >= 0 ? withoutHash.slice(qIdx + 1) : "");
  params.set("_retry", cleanNonce);
  return `${base}?${params.toString()}${hash}`;
}

export type PendingUserSeek =
  | { kind: "ratio"; ratio: number }
  | { kind: "time"; time: number };

export type SeekActionResult =
  | { action: "seek_now"; target: number }
  | { action: "defer" }
  | { action: "noop" };

export type MetadataSeekResolution = {
  target: number | null;
  shouldPlay: boolean;
  applyPlaybackProps: boolean;
  source: "user" | "retry";
};

export type SeekPriorityController = {
  /** Explicit user seek by progress bar ratio [0, 1]. Always supersedes auto-restore and retry target. */
  requestUserSeekRatio: (ratio: number, duration: number) => SeekActionResult;
  /** Explicit user seek by absolute time in seconds. Always supersedes auto-restore and retry target. */
  requestUserSeekTime: (time: number, duration: number) => SeekActionResult;
  /** Manual Retry click: records resume position and play intent while preserving any unexecuted user seek. */
  beginRetry: (resumeAt: number) => void;
  /** Called on loadedmetadata / durationchange once duration is finite & > 0. */
  resolveOnMetadata: (duration: number) => MetadataSeekResolution | null;
  /** True only if neither an explicit user seek nor an active retry resume should block dh_pos restore. */
  canAutoRestore: () => boolean;
  /** True if an explicit user seek is still waiting for metadata/duration before it can be applied. */
  hasPendingUserSeek: () => boolean;
  /** True if the user has explicitly seeked on the current media source. */
  hasUserSeeked: () => boolean;
  reset: () => void;
};

/**
 * Pure decision for whether the video control bar may auto-hide after the idle delay.
 * Keeps controls visible & interactive while paused, hovered by a pointer, dragging, or showing a menu.
 */
export function shouldAutoHideControls(input: {
  paused: boolean;
  barHovered: boolean;
  dragging: boolean;
  menuOpen: boolean;
}): boolean {
  return !input.paused && !input.barHovered && !input.dragging && !input.menuOpen;
}

/**
 * Pure priority arbitrator for competing early-load `currentTime` assignments:
 *   1. Explicit user seek (click / drag / keyboard) — highest priority
 *   2. Manual Retry resume position
 *   3. Remembered position (`dh_pos`) auto-restore — lowest priority
 *
 * Also queues an explicit user seek made before `loadedmetadata` (`!isFinite(duration)`)
 * so clicking the seekbar immediately on open is applied once duration is known instead of dropped,
 * even if the user clicks Retry before metadata arrives.
 */
export function createSeekPriorityController(): SeekPriorityController {
  let userSeeked = false;
  let pendingUserSeek: PendingUserSeek | null = null;
  let pendingRetry: { time: number | null; shouldPlay: boolean; applyPlaybackProps: boolean } | null = null;

  const isValidDur = (d: number) => isFinite(d) && d > 0;
  const clamp = (v: number, lo: number, hi: number) => Math.max(lo, Math.min(hi, v));

  const supersedeRetryTarget = () => {
    if (pendingRetry) {
      pendingRetry = {
        time: null,
        shouldPlay: pendingRetry.shouldPlay,
        applyPlaybackProps: pendingRetry.applyPlaybackProps,
      };
    }
  };

  return {
    requestUserSeekRatio(ratio, duration) {
      if (!isFinite(ratio)) return { action: "noop" };
      const r = clamp(ratio, 0, 1);
      userSeeked = true;
      supersedeRetryTarget();
      if (isValidDur(duration)) {
        pendingUserSeek = null;
        return { action: "seek_now", target: clamp(r * duration, 0, duration) };
      }
      pendingUserSeek = { kind: "ratio", ratio: r };
      return { action: "defer" };
    },
    requestUserSeekTime(time, duration) {
      if (!isFinite(time)) return { action: "noop" };
      const t = Math.max(0, time);
      userSeeked = true;
      supersedeRetryTarget();
      if (isValidDur(duration)) {
        pendingUserSeek = null;
        return { action: "seek_now", target: clamp(t, 0, duration) };
      }
      pendingUserSeek = { kind: "time", time: t };
      return { action: "defer" };
    },
    beginRetry(resumeAt) {
      // Preserve any unexecuted pendingUserSeek (e.g. user clicked seekbar while initial load
      // or an earlier retry was stalled before metadata arrived). Once a user click has already
      // executed, pendingUserSeek is null so Retry resumes from the stalled breakpoint `resumeAt`.
      const safeResume = !pendingUserSeek && isFinite(resumeAt) && resumeAt > 0.25 ? resumeAt : null;
      pendingRetry = { time: safeResume, shouldPlay: true, applyPlaybackProps: true };
    },
    resolveOnMetadata(duration) {
      if (!isValidDur(duration)) return null;
      if (pendingUserSeek) {
        const user = pendingUserSeek;
        pendingUserSeek = null;
        const retry = pendingRetry;
        pendingRetry = null;
        const target =
          user.kind === "ratio"
            ? clamp(user.ratio * duration, 0, duration)
            : clamp(user.time, 0, duration);
        return {
          target,
          shouldPlay: Boolean(retry?.shouldPlay),
          applyPlaybackProps: Boolean(retry?.applyPlaybackProps),
          source: "user",
        };
      }
      if (pendingRetry) {
        const retry = pendingRetry;
        pendingRetry = null;
        const target =
          retry.time != null && retry.time > 0.25
            ? Math.min(retry.time, Math.max(0, duration - 0.1))
            : null;
        return {
          target,
          shouldPlay: retry.shouldPlay,
          applyPlaybackProps: retry.applyPlaybackProps,
          source: "retry",
        };
      }
      return null;
    },
    canAutoRestore() {
      if (userSeeked || pendingUserSeek !== null) return false;
      if (pendingRetry && pendingRetry.time != null && pendingRetry.time > 0.25) return false;
      return true;
    },
    hasPendingUserSeek: () => pendingUserSeek !== null,
    hasUserSeeked: () => userSeeked,
    reset() {
      userSeeked = false;
      pendingUserSeek = null;
      pendingRetry = null;
    },
  };
}

export type PositionSaveDecision =
  | { action: "save"; value: string }
  | { action: "remove" }
  | { action: "skip" };

/**
 * Pure persistence rule for remembered playback position (`dh_pos:<path>`):
 * - Never writes or deletes when a fatal media error or error phase is active.
 * - Positions <= 5s are never saved (and do not erase an existing record before restore).
 * - Positions in (5, duration - 5) for media longer than 20s are saved with 0.1s precision
 *   (clamped >= 5.1 so positions in (5, 6) are never floored to 5 and dropped on restore).
 * - Positions within the final 5s remove the saved record.
 */
export function decidePositionSave(input: {
  safeTime: number;
  duration: number;
  hasFatalError: boolean;
  inErrorPhase: boolean;
}): PositionSaveDecision {
  if (input.hasFatalError || input.inErrorPhase) return { action: "skip" };
  const dur = input.duration;
  const t = input.safeTime;
  if (!isFinite(dur) || dur <= 0 || !isFinite(t) || t < 0) return { action: "skip" };
  if (dur > MIN_REMEMBER_DURATION_SEC && t > MIN_REMEMBER_POS_SEC && t < dur - MIN_REMEMBER_POS_SEC) {
    const rounded = Math.max(MIN_REMEMBER_POS_SEC + 0.1, Math.round(t * 10) / 10);
    return { action: "save", value: String(rounded) };
  }
  if (t >= dur - MIN_REMEMBER_POS_SEC) {
    return { action: "remove" };
  }
  return { action: "skip" };
}

/**
 * Pure restore rule for `dh_pos:<path>`.
 * Returns the seek target in seconds, or null if the stored value should not be restored.
 */
export function decidePositionRestore(storedRaw: string | null, duration: number): number | null {
  if (!storedRaw || !isFinite(duration) || duration <= MIN_REMEMBER_DURATION_SEC) return null;
  const v = Number(storedRaw);
  if (!isFinite(v) || v <= MIN_REMEMBER_POS_SEC) return null;
  if (duration <= v + MIN_REMEMBER_POS_SEC) return null;
  return v;
}

export type MediaLoadPhase =
  | "idle"
  | "loading"
  | "buffering"
  | "seeking"
  | "network_error"
  | "unsupported";

export type MediaLoadState = {
  phase: MediaLoadPhase;
  /** Visible after delayMs (300ms) for active loading/buffering/seeking, or immediately for error phases. */
  visible: boolean;
  /** True after slowMs (15s) of staying in loading/buffering/seeking without completion. */
  slow: boolean;
  /** True once the current media source has reached playable state (loadeddata/canplay/playing). */
  hasLoadedOnce: boolean;
  /** True when the error happened while navigator.onLine was false. */
  offline: boolean;
};

export type MediaErrorInput = {
  code?: number | null;
  message?: string | null;
  online: boolean;
  hasLoadedOnce: boolean;
};

export function classifyMediaError(input: MediaErrorInput): "network_error" | "unsupported" | "ignore" {
  const code = input.code ?? 0;
  // MEDIA_ERR_ABORTED (1) happens on intentional source switch / release
  if (code === 1) return "ignore";
  if (isNonFatalMediaError(input)) return "ignore";
  if (!input.online) return "network_error";
  // MEDIA_ERR_NETWORK (2)
  if (code === 2) return "network_error";

  const msg = (input.message ?? "").toLowerCase();
  if (
    msg.includes("network") ||
    msg.includes("pipeline_error_read") ||
    msg.includes("http") ||
    msg.includes("connection") ||
    msg.includes("timeout") ||
    msg.includes("timed out") ||
    msg.includes("err_") ||
    /\b(408|429|500|502|503|504)\b/.test(msg)
  ) {
    return "network_error";
  }

  // If the stream already loaded and played at least once, a later decode/source failure
  // indicates a dropped connection or truncated stream rather than an unsupported codec.
  if (input.hasLoadedOnce) return "network_error";

  return "unsupported";
}

export function isWaitingPhase(phase: MediaLoadPhase): boolean {
  return phase === "loading" || phase === "buffering" || phase === "seeking";
}

export function isErrorPhase(phase: MediaLoadPhase): boolean {
  return phase === "network_error" || phase === "unsupported";
}

export type TimerScheduler = {
  setTimeout: (fn: () => void, ms: number) => ReturnType<typeof setTimeout>;
  clearTimeout: (id: ReturnType<typeof setTimeout>) => void;
};

const defaultTimers: TimerScheduler = {
  setTimeout: (fn, ms) => globalThis.setTimeout(fn, ms),
  clearTimeout: (id) => globalThis.clearTimeout(id),
};

export type MediaLoadingController = {
  getState: () => MediaLoadState;
  subscribe: (listener: () => void) => () => void;
  onLoadStart: () => void;
  onLoadedData: (opts?: { seeking?: boolean }) => void;
  onCanPlay: (opts?: { seeking?: boolean }) => void;
  onPlaying: () => void;
  onTimeAdvance: () => void;
  onWaiting: () => void;
  onStalled: (opts?: { paused?: boolean; readyState?: number }) => void;
  /** Called by the playback progress watchdog when unpaused, unended media makes no progress for ~1s (e.g. Firefox silent stall). */
  onPlaybackStall: () => void;
  onSeeking: () => void;
  onSeeked: (opts?: { paused?: boolean; readyState?: number }) => void;
  onPause: (opts?: { seeking?: boolean }) => void;
  onError: (input: Omit<MediaErrorInput, "hasLoadedOnce">) => void;
  onOffline: () => void;
  onRetry: (opts?: { resuming?: boolean }) => void;
  reset: () => void;
  dispose: () => void;
};

export function createMediaLoadingController(opts?: {
  delayMs?: number;
  slowMs?: number;
  timers?: TimerScheduler;
}): MediaLoadingController {
  const delayMs = opts?.delayMs ?? LOADING_SHOW_DELAY_MS;
  const slowMs = opts?.slowMs ?? LOADING_SLOW_TIMEOUT_MS;
  const timers = opts?.timers ?? defaultTimers;

  let state: MediaLoadState = {
    phase: "loading",
    visible: false,
    slow: false,
    hasLoadedOnce: false,
    offline: false,
  };
  let showTimer: ReturnType<typeof setTimeout> | null = null;
  let slowTimer: ReturnType<typeof setTimeout> | null = null;
  let disposed = false;
  const listeners = new Set<() => void>();

  const emit = () => {
    listeners.forEach((fn) => fn());
  };

  const setState = (next: MediaLoadState) => {
    if (
      state.phase === next.phase &&
      state.visible === next.visible &&
      state.slow === next.slow &&
      state.hasLoadedOnce === next.hasLoadedOnce &&
      state.offline === next.offline
    ) {
      return;
    }
    state = next;
    emit();
  };

  const clearTimers = () => {
    if (showTimer !== null) {
      timers.clearTimeout(showTimer);
      showTimer = null;
    }
    if (slowTimer !== null) {
      timers.clearTimeout(slowTimer);
      slowTimer = null;
    }
  };

  const armTimers = (immediateVisible = false) => {
    if (disposed) return;
    if (!immediateVisible && !state.visible && showTimer === null) {
      showTimer = timers.setTimeout(() => {
        showTimer = null;
        if (disposed || !isWaitingPhase(state.phase)) return;
        setState({ ...state, visible: true });
      }, delayMs);
    }
    if (slowTimer === null) {
      slowTimer = timers.setTimeout(() => {
        slowTimer = null;
        if (disposed || !isWaitingPhase(state.phase)) return;
        setState({ ...state, visible: true, slow: true });
      }, slowMs);
    }
  };

  const enterWaiting = (
    phase: "loading" | "buffering" | "seeking",
    opts2?: { immediateVisible?: boolean; restartSlow?: boolean },
  ) => {
    if (disposed) return;
    if (opts2?.restartSlow && slowTimer !== null) {
      timers.clearTimeout(slowTimer);
      slowTimer = null;
    }
    const visible = Boolean(opts2?.immediateVisible || state.visible);
    const slow = opts2?.restartSlow ? false : state.slow;
    setState({
      ...state,
      phase,
      visible,
      slow,
      offline: false,
    });
    armTimers(visible);
  };

  const clearToIdle = (markLoaded: boolean) => {
    clearTimers();
    setState({
      phase: "idle",
      visible: false,
      slow: false,
      hasLoadedOnce: markLoaded ? true : state.hasLoadedOnce,
      offline: false,
    });
  };

  // Start initial loading timers immediately so even a hung request before loadstart is covered.
  armTimers(false);

  return {
    getState: () => state,
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    onLoadStart() {
      if (isWaitingPhase(state.phase)) {
        armTimers(state.visible);
        return;
      }
      enterWaiting(state.hasLoadedOnce ? "buffering" : "loading", { restartSlow: true });
    },
    onLoadedData(o) {
      if (o?.seeking || state.phase === "seeking") {
        setState({ ...state, hasLoadedOnce: true });
        return;
      }
      clearToIdle(true);
    },
    onCanPlay(o) {
      if (o?.seeking || state.phase === "seeking") {
        setState({ ...state, hasLoadedOnce: true });
        return;
      }
      clearToIdle(true);
    },
    onPlaying() {
      clearToIdle(true);
    },
    onTimeAdvance() {
      if (state.phase === "loading" || state.phase === "buffering") {
        clearToIdle(true);
      } else if (!state.hasLoadedOnce) {
        setState({ ...state, hasLoadedOnce: true });
      }
    },
    onWaiting() {
      if (isErrorPhase(state.phase)) return;
      if (state.phase === "seeking" || state.phase === "loading") {
        armTimers(state.visible);
        return;
      }
      enterWaiting(state.hasLoadedOnce ? "buffering" : "loading");
    },
    onStalled(o) {
      if (isErrorPhase(state.phase) || isWaitingPhase(state.phase)) return;
      const readyState = o?.readyState ?? 0;
      const paused = o?.paused ?? false;
      // Do not show buffering if we already have future data buffered or playback is paused after loading.
      if (state.hasLoadedOnce && (paused || readyState >= 3)) return;
      enterWaiting(state.hasLoadedOnce ? "buffering" : "loading");
    },
    onPlaybackStall() {
      if (isErrorPhase(state.phase) || isWaitingPhase(state.phase)) return;
      // Watchdog already waited ~1s (> 300ms delay) with zero progress, so show buffering immediately and start 15s slow timer.
      enterWaiting(state.hasLoadedOnce ? "buffering" : "loading", { immediateVisible: true, restartSlow: true });
    },
    onSeeking() {
      if (isErrorPhase(state.phase)) return;
      enterWaiting("seeking", { restartSlow: true });
    },
    onSeeked(o) {
      if (state.phase !== "seeking") return;
      const readyState = o?.readyState ?? 3;
      const paused = o?.paused ?? false;
      if (paused || readyState >= 3) {
        clearToIdle(true);
      } else {
        enterWaiting("buffering");
      }
    },
    onPause(o) {
      // If the user explicitly pauses while buffering mid-playback (and not seeking), hide the spinner.
      if (state.phase === "buffering" && !o?.seeking) {
        clearToIdle(false);
      }
    },
    onError(input) {
      const classified = classifyMediaError({
        ...input,
        hasLoadedOnce: state.hasLoadedOnce,
      });
      if (classified === "ignore") return;
      clearTimers();
      setState({
        ...state,
        phase: classified,
        visible: true,
        slow: false,
        offline: !input.online,
      });
    },
    onOffline() {
      if (!isWaitingPhase(state.phase)) return;
      clearTimers();
      setState({
        ...state,
        phase: "network_error",
        visible: true,
        slow: false,
        offline: true,
      });
    },
    onRetry(o) {
      clearTimers();
      const nextPhase = o?.resuming ? "buffering" : "loading";
      setState({
        ...state,
        phase: nextPhase,
        visible: true,
        slow: false,
        offline: false,
      });
      armTimers(true);
    },
    reset() {
      clearTimers();
      state = {
        phase: "loading",
        visible: false,
        slow: false,
        hasLoadedOnce: false,
        offline: false,
      };
      emit();
      armTimers(false);
    },
    dispose() {
      disposed = true;
      clearTimers();
      listeners.clear();
    },
  };
}

export type PlaybackPositionTracker = {
  /** Record a timeupdate sample; rejects anomalous jumps (such as Firefox jumping to duration on disconnect/error). */
  recordTimeUpdate: (input: {
    currentTime: number;
    duration: number;
    playbackRate: number;
    nowMs: number;
    hasError: boolean;
    phase: MediaLoadPhase;
    /** True when the underlying media element is actively playing (!paused && !ended). */
    playing?: boolean;
    /** End of the buffered range in seconds, when available. */
    bufferedEnd?: number | null;
  }) => boolean;
  /** Record an explicit user seek or remembered-position restore. */
  recordExplicitSeek: (targetTime: number, nowMs: number) => void;
  /** True when an `ended` event fired far before the end of the media (premature EOF / disconnect jump). */
  isPrematureEnd: (input: { duration: number; bufferedEnd?: number | null; phase?: MediaLoadPhase }) => boolean;
  /** Last verified normal playback position (safe for Retry resume and dh_pos saving). */
  getSafeTime: () => number;
  reset: () => void;
};

export function createPlaybackPositionTracker(): PlaybackPositionTracker {
  let safeTime = 0;
  let lastUpdateAt = 0;
  let hasRecorded = false;

  return {
    recordTimeUpdate({ currentTime, duration, playbackRate, nowMs, hasError, phase, playing, bufferedEnd }) {
      if (!isFinite(currentTime) || currentTime < 0) return false;
      const finiteDur = isFinite(duration) && duration > 0 ? duration : 0;
      const nearEnd = finiteDur > 0 && currentTime >= finiteDur - 0.5;

      if (hasError || isErrorPhase(phase)) {
        // Firefox may emit MEDIA_ERR_NETWORK immediately on stream drop while continuing to play
        // already-buffered audio smoothly until the buffer runs out (then jumping to duration/ended).
        // Keep advancing safeTime only for verified normal forward progress within the buffered range
        // while playback is still running so manual Retry resumes where playback actually stopped.
        if (
          phase === "network_error" &&
          playing &&
          hasRecorded &&
          !(finiteDur > 5 && nearEnd && safeTime < finiteDur - 1.0)
        ) {
          const elapsedSec = Math.max(0, (nowMs - lastUpdateAt) / 1000);
          const rate = isFinite(playbackRate) && playbackRate > 0 ? playbackRate : 1;
          const maxNormalAdvance = Math.max(2.5, elapsedSec * Math.max(1, rate) + 1.5);
          const delta = currentTime - safeTime;
          const withinBuffer = bufferedEnd == null || !isFinite(bufferedEnd) || currentTime <= bufferedEnd + 0.5;
          if (delta > 0 && delta <= maxNormalAdvance && withinBuffer) {
            safeTime = currentTime;
            lastUpdateAt = nowMs;
            return true;
          }
        }
        return false;
      }

      if (!hasRecorded) {
        // Reject an unprompted initial jump straight to the end of a media file before any playback.
        if (finiteDur > 5 && nearEnd) return false;
        safeTime = currentTime;
        lastUpdateAt = nowMs;
        hasRecorded = true;
        return true;
      }

      // While stalled/buffering, a sudden jump to near-EOF is a truncated-stream artifact, not real progress.
      if (phase === "buffering" && nearEnd && safeTime < finiteDur - 1.0) {
        return false;
      }

      const elapsedSec = Math.max(0, (nowMs - lastUpdateAt) / 1000);
      const rate = isFinite(playbackRate) && playbackRate > 0 ? playbackRate : 1;
      const maxNormalAdvance = Math.max(2.5, elapsedSec * Math.max(1, rate) + 1.5);
      const delta = currentTime - safeTime;

      // Reject sudden unrequested forward jump (e.g. Firefox jumping 6.3s -> 90s on disconnect) or error reset to 0.
      if (delta > maxNormalAdvance || delta < -1.0) {
        return false;
      }

      safeTime = currentTime;
      lastUpdateAt = nowMs;
      return true;
    },
    recordExplicitSeek(targetTime, nowMs) {
      if (!isFinite(targetTime) || targetTime < 0) return;
      safeTime = targetTime;
      lastUpdateAt = nowMs;
      hasRecorded = true;
    },
    isPrematureEnd({ duration, bufferedEnd, phase }) {
      if (!isFinite(duration) || duration <= 5) return false;
      if (safeTime >= duration - 2.0) return false;
      // If the media is actually buffered all the way to the end and wasn't stalled/buffering,
      // allow normal completion (e.g. direct jump near end of a fully buffered track).
      if (
        bufferedEnd != null &&
        isFinite(bufferedEnd) &&
        bufferedEnd >= duration - 1.5 &&
        phase !== "buffering" &&
        phase !== "loading"
      ) {
        return false;
      }
      return true;
    },
    getSafeTime: () => safeTime,
    reset() {
      safeTime = 0;
      lastUpdateAt = 0;
      hasRecorded = false;
    },
  };
}
