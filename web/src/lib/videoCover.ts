// Bounded-concurrency, cancellable client loader for server-side video covers (`/api/fs/cover`).
// - Never fetches original video bytes in the browser.
// - Enforces global concurrency cap and per-mount cap (1 for 115).
// - Cancels queued requests immediately when tiles scroll away or directory changes.
// - Pauses queued requests for a mount when the server reports 429 rate-limit cooldown.

const DEFAULT_MAX_CONCURRENT = 4;
const P115_MAX_CONCURRENT = 1;
const MAX_CACHE_ENTRIES = 240;
const NEG_CACHE_TTL_MS = 60_000;

export type VideoCoverRequest = {
  path: string;
  size?: number;
  modifiedUnix?: number | null;
  maxEdge?: number;
  mountKind?: string;
};

export type VideoCoverHandle = {
  promise: Promise<string | null>;
  cancel: () => void;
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
const negCache = new Map<string, number>(); // key -> expiresAtMs
const mountPausedUntil = new Map<string, number>(); // mount -> unixMs
const jobs = new Map<string, InFlightJob>();
const waitQueue: InFlightJob[] = [];

let activeGlobal = 0;
const activeByMount = new Map<string, number>();
let maxGlobalConcurrent = DEFAULT_MAX_CONCURRENT;
let customFetcher: FetcherFn | null = null;

/** Registers the authenticated fetcher (e.g. `rawFetch` from `api.ts`) used by cover requests. */
export function setVideoCoverFetcher(fetcher: FetcherFn) {
  customFetcher = fetcher;
}

function buildCoverUrl(path: string, size: number, version?: string): string {
  const q = new URLSearchParams({ path, size: String(size) });
  if (version) q.set("v", version);
  return `/api/fs/cover?${q}`;
}

export function mountOfPath(path: string): string {
  const clean = path.replace(/^\/+/, "");
  const slash = clean.indexOf("/");
  return slash >= 0 ? clean.slice(0, slash) : clean;
}

export function coverCacheKey(
  path: string,
  size?: number,
  modifiedUnix?: number | null,
  maxEdge = 480,
): string {
  return `${path}|${size ?? ""}|${modifiedUnix ?? ""}|${maxEdge}`;
}

export function cachedVideoCover(key: string): string | null | undefined {
  const hit = okCache.get(key);
  if (hit !== undefined) {
    // LRU touch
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

export function isMountCoverPaused(mount: string): boolean {
  const until = mountPausedUntil.get(mount);
  if (!until) return false;
  if (Date.now() >= until) {
    mountPausedUntil.delete(mount);
    return false;
  }
  return true;
}

export function pauseMountCovers(mount: string, retryAfterSecs: number) {
  if (!mount) return;
  const secs = Math.max(1, Math.min(3600, retryAfterSecs || 60));
  mountPausedUntil.set(mount, Date.now() + secs * 1000);
  // Immediately resolve any not-yet-started queued jobs on this mount as null (do not negative-cache).
  for (let i = waitQueue.length - 1; i >= 0; i -= 1) {
    const job = waitQueue[i];
    if (job.mount === mount && !job.started) {
      waitQueue.splice(i, 1);
      finishJob(job, null, false);
    }
  }
}

export function clearMountCoverPause(mount: string) {
  mountPausedUntil.delete(mount);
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
      if (isMountCoverPaused(j.mount)) return true;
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
    if (isMountCoverPaused(job.mount)) {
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
        try {
          const body = (await resp.json()) as { retry_after_secs?: number };
          if (typeof body?.retry_after_secs === "number" && body.retry_after_secs > 0) {
            retryAfter = body.retry_after_secs;
          }
        } catch {
          // ignore non-json 429 body
        }
        pauseMountCovers(job.mount, Number.isFinite(retryAfter) && retryAfter > 0 ? retryAfter : 60);
        finishJob(job, null, false);
        return;
      }
      if (!resp.ok) {
        // Cache permanent-ish cover unavailability (400/404/422), never cache 5xx transient failures.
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
      // Aborted or network error: do not negative-cache.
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
 * Enqueues a bounded, cancellable request for a video's server-generated cover image.
 * Calling `cancel()` before the request starts removes it from the queue with zero network traffic.
 */
export function requestVideoCover(req: VideoCoverRequest): VideoCoverHandle {
  const maxEdge = req.maxEdge ?? 480;
  const key = coverCacheKey(req.path, req.size, req.modifiedUnix, maxEdge);
  const hit = cachedVideoCover(key);
  if (hit !== undefined) {
    return { promise: Promise.resolve(hit), cancel: () => {} };
  }

  const mount = mountOfPath(req.path);
  if (isMountCoverPaused(mount)) {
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
    const version =
      req.size != null || req.modifiedUnix != null
        ? `${req.size ?? 0}-${req.modifiedUnix ?? 0}`
        : undefined;
    const isP115 = req.mountKind === "p115" || req.mountKind === "115";
    job = {
      key,
      url: buildCoverUrl(req.path, maxEdge, version),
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
      // Remove the aborted job immediately so an immediate re-request for the same key
      // creates a fresh job instead of attaching to the aborted controller.
      job.done = true;
      if (jobs.get(job.key) === job) {
        jobs.delete(job.key);
      }
      job.controller?.abort();
    }
  };

  return { promise, cancel };
}

/** Test hook: configure concurrency and mock fetcher for unit tests. */
export function _configureVideoCoverForTests(opts: {
  maxConcurrent?: number;
  fetcher?: FetcherFn | null;
}) {
  if (opts.maxConcurrent !== undefined) {
    maxGlobalConcurrent = Math.max(1, opts.maxConcurrent);
  }
  if (opts.fetcher !== undefined) {
    customFetcher = opts.fetcher;
  }
}

/** Test hook: reset caches, queues, and pause state. */
export function _resetVideoCoverForTests() {
  for (const job of jobs.values()) {
    job.controller?.abort();
    job.done = true;
  }
  jobs.clear();
  waitQueue.length = 0;
  for (const url of okCache.values()) {
    if (url.startsWith("blob:")) {
      try {
        URL.revokeObjectURL(url);
      } catch {
        // ignore in Node test env
      }
    }
  }
  okCache.clear();
  negCache.clear();
  mountPausedUntil.clear();
  activeGlobal = 0;
  activeByMount.clear();
  maxGlobalConcurrent = DEFAULT_MAX_CONCURRENT;
  customFetcher = null;
}
