// Media loading, buffering, seeking, slow-timeout, and error classification state machine.
// Pure logic (no React/DOM dependency) so transitions can be unit-tested deterministically.

export const LOADING_SHOW_DELAY_MS = 300;
export const LOADING_SLOW_TIMEOUT_MS = 15_000;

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
