import assert from "node:assert/strict";
import { afterEach, beforeEach, describe, it } from "node:test";

let blobSeq = 0;
const revoked: string[] = [];
const origCreateObjectURL = URL.createObjectURL;
const origRevokeObjectURL = URL.revokeObjectURL;

const {
  __resetFilmThumbLoaderForTests,
  __setFilmThumbMaxConcurrentForTests,
  cachedFilmThumb,
  clearFilmThumbPause,
  filmThumbCacheKey,
  getFilmThumbRateLimit,
  isFilmThumbMountPaused,
  requestFilmThumb,
  setFilmThumbFetcher,
} = await import("../src/lib/filmThumb.ts");

function fakeWebpResponse() {
  return new Response(new Uint8Array([0x52, 0x49, 0x46, 0x46, 1, 2, 3, 4]), {
    status: 200,
    headers: { "content-type": "image/webp" },
  });
}

describe("filmThumb loader (RHEA-1051)", () => {
  beforeEach(() => {
    blobSeq = 0;
    revoked.length = 0;
    URL.createObjectURL = () => `blob:film-thumb-${++blobSeq}`;
    URL.revokeObjectURL = (u: string) => {
      revoked.push(u);
    };
    __resetFilmThumbLoaderForTests();
  });

  afterEach(() => {
    __resetFilmThumbLoaderForTests();
    URL.createObjectURL = origCreateObjectURL;
    URL.revokeObjectURL = origRevokeObjectURL;
  });

  it("cancels queued thumb reads immediately when leaving picker or changing directory", async () => {
    let active = 0;
    let peak = 0;
    const requestedUrls: string[] = [];
    const gates: (() => void)[] = [];

    __setFilmThumbMaxConcurrentForTests(2);
    setFilmThumbFetcher(async (url, init) => {
      requestedUrls.push(url);
      active += 1;
      peak = Math.max(peak, active);
      try {
        await new Promise<void>((resolve, reject) => {
          if (init.signal?.aborted) return reject(new Error("aborted"));
          init.signal?.addEventListener("abort", () => reject(new Error("aborted")), { once: true });
          gates.push(resolve);
        });
        return fakeWebpResponse();
      } finally {
        active -= 1;
      }
    });

    const h1 = requestFilmThumb({ path: "/p115/dir/p1.jpg", size: 1000, modifiedUnix: 10 });
    const h2 = requestFilmThumb({ path: "/p115/dir/p2.jpg", size: 1000, modifiedUnix: 10 });
    const h3 = requestFilmThumb({ path: "/p115/dir/p3.jpg", size: 1000, modifiedUnix: 10 });
    const h4 = requestFilmThumb({ path: "/p115/dir/p4.jpg", size: 1000, modifiedUnix: 10 });

    assert.equal(requestedUrls.length, 2);
    assert.equal(peak, 2);

    // User closes picker / switches directory -> cancel queued h3 & h4!
    h3.cancel();
    h4.cancel();
    assert.equal(await h3.promise, null);
    assert.equal(await h4.promise, null);

    while (gates.length > 0) {
      gates.shift()?.();
      await new Promise((r) => setTimeout(r, 5));
    }
    const [r1, r2] = await Promise.all([h1.promise, h2.promise]);
    assert.ok(r1?.startsWith("blob:"));
    assert.ok(r2?.startsWith("blob:"));
    // Queued h3 & h4 NEVER touched the network!
    assert.equal(requestedUrls.length, 2);
    assert.ok(!requestedUrls.some((u) => u.includes("p3.jpg") || u.includes("p4.jpg")));
  });

  it("enforces 1-at-a-time concurrency on 115 mounts and stops queued reads on 429 while keeping cached thumbs", async () => {
    let active = 0;
    let peak = 0;
    let calls = 0;

    __setFilmThumbMaxConcurrentForTests(4);
    setFilmThumbFetcher(async (url) => {
      calls += 1;
      active += 1;
      peak = Math.max(peak, active);
      await new Promise((r) => setTimeout(r, 10));
      active -= 1;
      if (url.includes("p0.jpg")) {
        return fakeWebpResponse();
      }
      return new Response(
        JSON.stringify({ error: "115 访问过于频繁，请稍后再试", retry_after_secs: 1 }),
        {
          status: 429,
          headers: { "content-type": "application/json", "retry-after": "1" },
        },
      );
    });

    // Load p0 first so it is cached.
    const h0 = requestFilmThumb({
      path: "/p115/a/p0.jpg",
      size: 500,
      modifiedUnix: 1,
      mountKind: "p115",
    });
    const r0 = await h0.promise;
    assert.ok(r0?.startsWith("blob:"));

    // Enqueue 5 more on p115: p1 hits 429 -> p2..p5 MUST stop immediately with ZERO network calls!
    const batch = [1, 2, 3, 4, 5].map((i) =>
      requestFilmThumb({
        path: `/p115/a/p${i}.jpg`,
        size: 500,
        modifiedUnix: 1,
        mountKind: "p115",
      }),
    );
    const results = await Promise.all(batch.map((h) => h.promise));
    assert.deepEqual(results, [null, null, null, null, null]);
    assert.equal(peak, 1, "115 mount concurrency must be strictly 1");
    assert.equal(calls, 2, "must stop immediately on 429 without sending p2..p5");
    assert.equal(isFilmThumbMountPaused("p115"), true);
    assert.ok(getFilmThumbRateLimit("p115")?.message.includes("115"));

    // Cached p0 remains immediately usable during cooldown!
    const k0 = filmThumbCacheKey("/p115/a/p0.jpg", 500, 1);
    assert.equal(cachedFilmThumb(k0), r0);

    // Clear pause (simulating cooldown expiry) -> p2 can load again!
    clearFilmThumbPause("p115");
    setFilmThumbFetcher(async () => fakeWebpResponse());
    const h2After = requestFilmThumb({
      path: "/p115/a/p2.jpg",
      size: 500,
      modifiedUnix: 1,
      mountKind: "p115",
    });
    const r2After = await h2After.promise;
    assert.ok(r2After?.startsWith("blob:"));
  });
});
