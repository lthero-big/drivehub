import assert from "node:assert/strict";
import { afterEach, beforeEach, describe, it } from "node:test";

// Provide minimal browser globals for Node test execution.
if (typeof globalThis.localStorage === "undefined") {
  const store = new Map<string, string>();
  Object.defineProperty(globalThis, "localStorage", {
    value: {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
      removeItem: (k: string) => void store.delete(k),
    },
  });
}
if (typeof globalThis.sessionStorage === "undefined") {
  const store = new Map<string, string>();
  Object.defineProperty(globalThis, "sessionStorage", {
    value: {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
      removeItem: (k: string) => void store.delete(k),
    },
  });
}
if (typeof (globalThis as Record<string, unknown>).__WEB_VERSION__ === "undefined") {
  (globalThis as Record<string, unknown>).__WEB_VERSION__ = "0.2.0";
}

let blobSeq = 0;
const revoked: string[] = [];
const origCreateObjectURL = URL.createObjectURL;
const origRevokeObjectURL = URL.revokeObjectURL;

const {
  _configureVideoCoverForTests,
  _resetVideoCoverForTests,
  cachedVideoCover,
  clearMountCoverPause,
  coverCacheKey,
  isMountCoverPaused,
  requestVideoCover,
} = await import("../src/lib/videoCover.ts");

function fakeImageResponse() {
  return new Response(new Uint8Array([0x52, 0x49, 0x46, 0x46, 1, 2, 3, 4]), {
    status: 200,
    headers: { "content-type": "image/webp" },
  });
}

describe("videoCover loader", () => {
  beforeEach(() => {
    blobSeq = 0;
    revoked.length = 0;
    URL.createObjectURL = () => `blob:test-${++blobSeq}`;
    URL.revokeObjectURL = (u: string) => {
      revoked.push(u);
    };
    _resetVideoCoverForTests();
  });

  afterEach(() => {
    _resetVideoCoverForTests();
    URL.createObjectURL = origCreateObjectURL;
    URL.revokeObjectURL = origRevokeObjectURL;
  });

  it("enforces global concurrency cap and cancels queued requests before network start", async () => {
    let active = 0;
    let peak = 0;
    const requestedUrls: string[] = [];
    const gates: (() => void)[] = [];

    _configureVideoCoverForTests({
      maxConcurrent: 2,
      fetcher: async (url, init) => {
        requestedUrls.push(url);
        active += 1;
        peak = Math.max(peak, active);
        try {
          await new Promise<void>((resolve, reject) => {
            if (init.signal?.aborted) return reject(new Error("aborted"));
            init.signal?.addEventListener("abort", () => reject(new Error("aborted")), { once: true });
            gates.push(resolve);
          });
          return fakeImageResponse();
        } finally {
          active -= 1;
        }
      },
    });

    const h1 = requestVideoCover({ path: "/local/v1.mp4", size: 100, modifiedUnix: 1 });
    const h2 = requestVideoCover({ path: "/local/v2.mp4", size: 100, modifiedUnix: 1 });
    const h3 = requestVideoCover({ path: "/local/v3.mp4", size: 100, modifiedUnix: 1 });
    const h4 = requestVideoCover({ path: "/local/v4.mp4", size: 100, modifiedUnix: 1 });

    // Only 2 should have started; h3 and h4 are queued.
    assert.equal(requestedUrls.length, 2);
    assert.equal(peak, 2);

    // Cancel h3 before it starts (simulating fast scroll past viewport).
    h3.cancel();
    assert.equal(await h3.promise, null);

    // Release h1 & h2, then h4.
    while (gates.length > 0 || requestedUrls.length < 3) {
      const next = gates.shift();
      if (next) next();
      await new Promise((r) => setTimeout(r, 5));
    }
    const [r1, r2, r4] = await Promise.all([h1.promise, h2.promise, h4.promise]);
    assert.ok(r1?.startsWith("blob:"));
    assert.ok(r2?.startsWith("blob:"));
    assert.ok(r4?.startsWith("blob:"));
    // h3 never touched the network!
    assert.equal(requestedUrls.length, 3);
    assert.ok(!requestedUrls.some((u) => u.includes("v3.mp4")));
    assert.equal(peak, 2);
  });

  it("caps 115 mount cover concurrency to 1 even when global cap is higher", async () => {
    let activeP115 = 0;
    let peakP115 = 0;
    const gates: (() => void)[] = [];

    _configureVideoCoverForTests({
      maxConcurrent: 4,
      fetcher: async () => {
        activeP115 += 1;
        peakP115 = Math.max(peakP115, activeP115);
        try {
          await new Promise<void>((resolve) => gates.push(resolve));
          return fakeImageResponse();
        } finally {
          activeP115 -= 1;
        }
      },
    });

    const a = requestVideoCover({ path: "/p115/a.mp4", size: 10, modifiedUnix: 1, mountKind: "p115" });
    const b = requestVideoCover({ path: "/p115/b.mp4", size: 10, modifiedUnix: 1, mountKind: "p115" });
    const c = requestVideoCover({ path: "/p115/c.mp4", size: 10, modifiedUnix: 1, mountKind: "p115" });

    assert.equal(peakP115, 1);
    while (gates.length > 0) {
      gates.shift()!();
      await new Promise((r) => setTimeout(r, 5));
    }
    const res = await Promise.all([a.promise, b.promise, c.promise]);
    assert.equal(peakP115, 1);
    assert.ok(res.every((u) => u?.startsWith("blob:")));
  });

  it("pauses 115 mount queue on 429 rate-limit without negative-caching the video", async () => {
    let calls = 0;
    _configureVideoCoverForTests({
      maxConcurrent: 4,
      fetcher: async () => {
        calls += 1;
        return new Response(
          JSON.stringify({
            error: "115 访问过于频繁，请稍后再试",
            error_code: "p115_rate_limited",
            retry_after_secs: 30,
          }),
          { status: 429, headers: { "content-type": "application/json", "retry-after": "30" } },
        );
      },
    });

    const h1 = requestVideoCover({ path: "/my115/v1.mp4", size: 10, modifiedUnix: 1, mountKind: "p115" });
    const h2 = requestVideoCover({ path: "/my115/v2.mp4", size: 10, modifiedUnix: 1, mountKind: "p115" });
    const [r1, r2] = await Promise.all([h1.promise, h2.promise]);

    assert.equal(r1, null);
    assert.equal(r2, null);
    assert.equal(calls, 1, "v2 must be cancelled from queue once mount pauses");
    assert.equal(isMountCoverPaused("my115"), true);
    assert.equal(
      cachedVideoCover(coverCacheKey("/my115/v1.mp4", 10, 1, 480)),
      undefined,
      "rate-limited video must NOT be negative-cached",
    );

    // Once cooldown clears, the same video can be fetched again.
    clearMountCoverPause("my115");
    _configureVideoCoverForTests({
      fetcher: async () => {
        calls += 1;
        return fakeImageResponse();
      },
    });
    const retry = await requestVideoCover({
      path: "/my115/v1.mp4",
      size: 10,
      modifiedUnix: 1,
      mountKind: "p115",
    }).promise;
    assert.ok(retry?.startsWith("blob:"));
    assert.equal(calls, 2);
  });

  it("deduplicates concurrent subscribers for the same video and invalidates when mtime changes", async () => {
    let calls = 0;
    let release!: () => void;
    _configureVideoCoverForTests({
      maxConcurrent: 4,
      fetcher: async () => {
        calls += 1;
        await new Promise<void>((r) => {
          release = r;
        });
        return fakeImageResponse();
      },
    });

    const s1 = requestVideoCover({ path: "/local/same.mp4", size: 50, modifiedUnix: 100 });
    const s2 = requestVideoCover({ path: "/local/same.mp4", size: 50, modifiedUnix: 100 });
    assert.equal(calls, 1);

    // Cancelling one subscriber must NOT abort the shared request for the other subscriber.
    s1.cancel();
    release();
    assert.equal(await s1.promise, null);
    const u2 = await s2.promise;
    assert.ok(u2?.startsWith("blob:"));
    assert.equal(calls, 1);

    // Updated mtime misses cache and fetches a fresh cover.
    _configureVideoCoverForTests({
      fetcher: async () => {
        calls += 1;
        return fakeImageResponse();
      },
    });
    const uUpdated = await requestVideoCover({
      path: "/local/same.mp4",
      size: 50,
      modifiedUnix: 200,
    }).promise;
    assert.ok(uUpdated?.startsWith("blob:"));
    assert.notEqual(uUpdated, u2);
    assert.equal(calls, 2);
  });

  it("immediately re-requesting a cover right after cancelling an in-flight request succeeds", async () => {
    let calls = 0;
    let activeP115 = 0;
    let peakP115 = 0;
    _configureVideoCoverForTests({
      maxConcurrent: 4,
      fetcher: async (url, init) => {
        const is115 = url.includes("pan115");
        calls += 1;
        if (is115) {
          activeP115 += 1;
          peakP115 = Math.max(peakP115, activeP115);
        }
        try {
          if (calls === 1 || calls === 3) {
            // First attempt hangs until aborted by cancel().
            await new Promise<void>((_, reject) => {
              if (init.signal?.aborted) return reject(new Error("aborted"));
              init.signal?.addEventListener("abort", () => reject(new Error("aborted")), {
                once: true,
              });
            });
          }
          return fakeImageResponse();
        } finally {
          if (is115) activeP115 -= 1;
        }
      },
    });

    // Normal mount: cancel in-flight job and synchronously re-request the same key.
    const h1 = requestVideoCover({ path: "/local/retry.mp4", size: 88, modifiedUnix: 10 });
    assert.equal(calls, 1);
    h1.cancel();
    const h2 = requestVideoCover({ path: "/local/retry.mp4", size: 88, modifiedUnix: 10 });
    assert.equal(await h1.promise, null);
    const u2 = await h2.promise;
    assert.ok(u2?.startsWith("blob:"), `expected fresh blob url after cancel, got ${u2}`);
    assert.equal(calls, 2);

    // 115 mount (concurrency 1): cancel in-flight job and synchronously re-request.
    const p1 = requestVideoCover({
      path: "/pan115/retry.mp4",
      size: 88,
      modifiedUnix: 10,
      mountKind: "p115",
    });
    assert.equal(calls, 3);
    p1.cancel();
    const p2 = requestVideoCover({
      path: "/pan115/retry.mp4",
      size: 88,
      modifiedUnix: 10,
      mountKind: "p115",
    });
    assert.equal(await p1.promise, null);
    const pu2 = await p2.promise;
    assert.ok(pu2?.startsWith("blob:"), `expected fresh 115 blob url after cancel, got ${pu2}`);
    assert.equal(calls, 4);
    assert.equal(peakP115, 1);
  });
});
