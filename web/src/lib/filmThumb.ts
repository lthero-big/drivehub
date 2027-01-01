// Bounded-concurrency, cancellable client loader for One-Click Film thumbnails (`/api/films/thumb`).
// - Uses authenticated `rawFetch` (carries Bearer token + directory `X-DriveHub-Path-Password`).
// - Enforces global concurrency cap and per-mount cap (1 for 115 mounts).
// - Cancels queued requests immediately when the picker modal closes, directory changes, or tiles scroll away.
// - On HTTP 429 rate-limit, immediately stops remaining queued requests for that mount with NO auto-retry,
//   notifies UI listeners to show a clear notice while keeping already-loaded thumbnails usable,
//   and automatically clears the pause once the cooldown window expires.

const DEFAULT_MAX_CONCURRENT = 4;
const P115_MAX_CONCURRENT = 1;
const MAX_CACHE_ENTRIES = 400;
const NEG_CACHE_TTL_MS = 60_000;

export type FilmThumbRequest = {
  path: string;
  size?: number;
  modifiedUnix?: number | null;
  mountKind?: string;
};

export type FilmThumbHandle = {
  promise: Promise<string | null>;
  cancel: () => void;
};

export type MountRateLimitInfo = {
  mount: string;
  untilMs: number;
  retryAfterSecs: number;
  message: string;
};

type FetcherFn = (url: string, init: RequestInit) => Promise<Response>;

interface InFlightJob {
  key: string;
  url: string;
  mount: string;
  isP115: boolean;
  subscribers: Set<(url: string | null) => void>;
  started: boolean;
  done: boolean;
  controller: AbortController | null;
}

const okCache = new Map<string, string>();
const negCache = new Map<string, number>();
const mountPaused = new Map<string, MountRateLimitInfo>();
const pauseTimers = new Map<string, ReturnType<typeof setTimeout>>();
const jobs = new Map<string, InFlightJob>();
const waitQueue: InFlightJob[] = [];

const stateListeners = new Set<() => void>();
let stateVersion = 0;

let activeGlobal = 0;
const activeByMount = new Map<string, number>();
let maxGlobalConcurrent = DEFAULT_MAX_CONCURRENT;
let customFetcher: FetcherFn | null = null;

function notifyState() {
  stateVersion += 1;
  for (const l of stateListeners) l();
}

export function setFilmThumbFetcher(fetcher: FetcherFn) {
  customFetcher = fetcher;
}

export function subscribeFilmThumbState(listener: () => void): () => void {
  stateListeners.add(listener);
  return () => {
    stateListeners.delete(listener);
  };
}

export function getFilmThumbStateVersion(): number {
  return stateVersion;
}

export function filmThumbMountOf(path: string): string {
  const clean = path.replace(/^\/+/, "");
  const slash = clean.indexOf("/");
  return slash >= 0 ? clean.slice(0, slash) : clean;
}

export function filmThumbCacheKey(
  path: string,
  size?: number,
  modifiedUnix?: number | null,
): string {
  return `${path}|${size ?? ""}|${modifiedUnix ?? ""}`;
}

function buildThumbApiUrl(path: string): string {
  const q = new URLSearchParams({ path });
  return `/api/films/thumb?${q.toString()}`;
}

export function cachedFilmThumb(key: string): string | null | undefined {
  const hit = okCache.get(key);
  if (hit !== undefined) {
    okCache.delete(key);
    okCache.set(key, hit);
    return hit;
  }
  const negExp = negCache.get(key);
  if (negExp !== undefined) {
    if (Date.now() < negExp) return null;
    negCache.delete(key);
  }
  return undefined;
}

export function getFilmThumbRateLimit(mount: string): MountRateLimitInfo | null {
  if (!mount) return null;
  const info = mountPaused.get(mount);
  if (!info) return null;
  if (Date.now() >= info.untilMs) {
    mountPaused.delete(mount);
    const t = pauseTimers.get(mount);
    if (t !== undefined) {
      clearTimeout(t);
      pauseTimers.delete(mount);
    }
    return null;
  }
  return info;
}

export function isFilmThumbMountPaused(mount: string): boolean {
  return getFilmThumbRateLimit(mount) !== null;
}

export function pauseFilmThumbMount(mount: string, retryAfterSecs: number, message?: string) {
  if (!mount) return;
  const secs = Math.max(1, Math.min(3600, Math.round(retryAfterSecs || 60)));
  const untilMs = Date.now() + secs * 1000;
  mountPaused.set(mount, {
    mount,
    untilMs,
    retryAfterSecs: secs,
    message: message?.trim() || "网盘访问过于频繁，已暂停加载新缩略图，请稍后再试",
  });

  const prevTimer = pauseTimers.get(mount);
  if (prevTimer !== undefined) clearTimeout(prevTimer);
  const timer = setTimeout(() => {
    pauseTimers.delete(mount);
    const cur = mountPaused.get(mount);
    if (cur && Date.now() >= cur.untilMs) {
      mountPaused.delete(mount);
      notifyState();
    }
  }, secs * 1000 + 50);
  if (typeof timer === "object" && timer !== null && "unref" in timer && typeof (timer as { unref?: () => void }).unref === "function") {
    (timer as { unref: () => void }).unref();
  }
  pauseTimers.set(mount, timer);

  // Immediately cancel all queued (not-yet-started) requests for this mount without negative-caching.
  for (let i = waitQueue.length - 1; i >= 0; i -= 1) {
    const job = waitQueue[i];
    if (job.mount === mount && !job.started) {
      waitQueue.splice(i, 1);
      finishJob(job, null, false);
    }
  }
  notifyState();
}

export function clearFilmThumbPause(mount: string) {
  const prevTimer = pauseTimers.get(mount);
  if (prevTimer !== undefined) {
    clearTimeout(prevTimer);
    pauseTimers.delete(mount);
  }
  if (mountPaused.delete(mount)) {
    notifyState();
  }
}

function storeOkCache(key: string, objectUrl: string) {
  if (okCache.has(key)) {
    const old = okCache.get(key);
    if (old && old !== objectUrl && old.startsWith("blob:")) {
      URL.revokeObjectURL(old);
    }
    okCache.delete(key);
  } else if (okCache.size >= MAX_CACHE_ENTRIES) {
    const oldestKey = okCache.keys().next().value;
    if (oldestKey !== undefined) {
      const oldestUrl = okCache.get(oldestKey);
      okCache.delete(oldestKey);
      if (oldestUrl && oldestUrl.startsWith("blob:")) {
        URL.revokeObjectURL(oldestUrl);
      }
    }
  }
  okCache.set(key, objectUrl);
  negCache.delete(key);
}

function storeNegCache(key: string) {
  if (negCache.size >= MAX_CACHE_ENTRIES * 2) {
    const now = Date.now();
    for (const [k, exp] of negCache) {
      if (exp <= now) negCache.delete(k);
    }
  }
  negCache.set(key, Date.now() + NEG_CACHE_TTL_MS);
}

function finishJob(job: InFlightJob, result: string | null, cacheNeg: boolean) {
  if (job.done) return;
  job.done = true;
  if (jobs.get(job.key) === job) {
    jobs.delete(job.key);
  }
  if (result) {
    storeOkCache(job.key, result);
  } else if (cacheNeg) {
    storeNegCache(job.key);
  }
  const subs = [...job.subscribers];
  job.subscribers.clear();
  for (const fn of subs) {
    fn(result);
  }
}

function canStartJob(job: InFlightJob): boolean {
  if (activeGlobal >= maxGlobalConcurrent) return false;
  const mountLimit = job.isP115 ? P115_MAX_CONCURRENT : maxGlobalConcurrent;
  const activeMount = activeByMount.get(job.mount) ?? 0;
  return activeMount < mountLimit;
}

function pumpQueue() {
  while (activeGlobal < maxGlobalConcurrent && waitQueue.length > 0) {
    const idx = waitQueue.findIndex((j) => {
      if (j.done || j.subscribers.size === 0) return true;
      if (isFilmThumbMountPaused(j.mount)) return true;
      return canStartJob(j);
    });
    if (idx < 0) break;
    const [job] = waitQueue.splice(idx, 1);
    if (job.done || job.subscribers.size === 0) {
      if (jobs.get(job.key) === job) {
        jobs.delete(job.key);
      }
      continue;
    }
    if (isFilmThumbMountPaused(job.mount)) {
      finishJob(job, null, false);
      continue;
    }
    startJob(job);
  }
}

function startJob(job: InFlightJob) {
  job.started = true;
  const controller = new AbortController();
  job.controller = controller;
  activeGlobal += 1;
  activeByMount.set(job.mount, (activeByMount.get(job.mount) ?? 0) + 1);

  const fetcher: FetcherFn = customFetcher ?? ((u, init) => fetch(u, init));

  (async () => {
    try {
      const resp = await fetcher(job.url, {
        signal: controller.signal,
        headers: { accept: "image/webp,image/*;q=0.8" },
      });
      if (resp.status === 429) {
        let retryAfter = Number.parseInt(resp.headers.get("retry-after") ?? "", 10);
        let msg: string | undefined;
        try {
          const body = (await resp.json()) as { error?: string; retry_after_secs?: number };
          if (typeof body?.retry_after_secs === "number" && body.retry_after_secs > 0) {
            retryAfter = body.retry_after_secs;
          }
          if (typeof body?.error === "string" && body.error.trim()) {
            msg = body.error.trim();
          }
        } catch {
          // ignore non-json 429 body
        }
        pauseFilmThumbMount(
          job.mount,
          Number.isFinite(retryAfter) && retryAfter > 0 ? retryAfter : 60,
          msg,
        );
        finishJob(job, null, false);
        return;
      }
      if (!resp.ok) {
        const cacheNeg = resp.status === 400 || resp.status === 404 || resp.status === 422;
        finishJob(job, null, cacheNeg);
        return;
      }
      const blob = await resp.blob();
      if (controller.signal.aborted || job.subscribers.size === 0 || blob.size === 0) {
        finishJob(job, null, false);
        return;
      }
      const objectUrl = URL.createObjectURL(blob);
      finishJob(job, objectUrl, false);
    } catch {
      finishJob(job, null, false);
    } finally {
      activeGlobal = Math.max(0, activeGlobal - 1);
      const cur = (activeByMount.get(job.mount) ?? 1) - 1;
      if (cur <= 0) activeByMount.delete(job.mount);
      else activeByMount.set(job.mount, cur);
      pumpQueue();
    }
  })();
}

/**
 * Enqueues a bounded, cancellable request for a photo's 480px WebP thumbnail (`/api/films/thumb`).
 * Calling `cancel()` before the request starts removes it from the queue with zero network traffic.
 */
export function requestFilmThumb(req: FilmThumbRequest): FilmThumbHandle {
  const key = filmThumbCacheKey(req.path, req.size, req.modifiedUnix);
  const hit = cachedFilmThumb(key);
  if (hit !== undefined) {
    return { promise: Promise.resolve(hit), cancel: () => {} };
  }

  const mount = filmThumbMountOf(req.path);
  if (isFilmThumbMountPaused(mount)) {
    return { promise: Promise.resolve(null), cancel: () => {} };
  }

  let settled = false;
  let resolvePromise!: (v: string | null) => void;
  const promise = new Promise<string | null>((res) => {
    resolvePromise = res;
  });

  const sub = (val: string | null) => {
    if (settled) return;
    settled = true;
    resolvePromise(val);
  };

  let job = jobs.get(key);
  if (!job) {
    const isP115 = req.mountKind === "p115" || req.mountKind === "115";
    job = {
      key,
      url: buildThumbApiUrl(req.path),
      mount,
      isP115,
      subscribers: new Set(),
      started: false,
      done: false,
      controller: null,
    };
    jobs.set(key, job);
    waitQueue.push(job);
  }
  job.subscribers.add(sub);
  pumpQueue();

  const cancel = () => {
    if (settled) return;
    settled = true;
    resolvePromise(null);
    if (!job || job.done) return;
    job.subscribers.delete(sub);
    if (job.subscribers.size > 0) return;
    if (!job.started) {
      const idx = waitQueue.indexOf(job);
      if (idx >= 0) waitQueue.splice(idx, 1);
      job.done = true;
      if (jobs.get(job.key) === job) {
        jobs.delete(job.key);
      }
    } else {
      if (jobs.get(job.key) === job) {
        jobs.delete(job.key);
      }
      job.controller?.abort();
    }
  };

  return { promise, cancel };
}

/** Test-only helpers. */
export function __resetFilmThumbLoaderForTests() {
  for (const j of waitQueue.splice(0, waitQueue.length)) {
    j.done = true;
    j.subscribers.clear();
  }
  for (const j of jobs.values()) {
    j.done = true;
    j.controller?.abort();
    j.subscribers.clear();
  }
  jobs.clear();
  okCache.clear();
  negCache.clear();
  for (const t of pauseTimers.values()) clearTimeout(t);
  pauseTimers.clear();
  mountPaused.clear();
  activeByMount.clear();
  activeGlobal = 0;
  maxGlobalConcurrent = DEFAULT_MAX_CONCURRENT;
  customFetcher = null;
  notifyState();
}

export function __setFilmThumbMaxConcurrentForTests(n: number) {
  maxGlobalConcurrent = Math.max(1, n);
}
