import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { after, before, describe, test } from "node:test";
import { createServer, type ViteDevServer } from "vite";
import {
  classifyMediaError,
  createMediaLoadingController,
  LOADING_SHOW_DELAY_MS,
  LOADING_SLOW_TIMEOUT_MS,
  type TimerScheduler,
} from "../src/lib/mediaLoading.ts";
import type { MediaPlayerHandle, MediaTabLike } from "../src/lib/mediaPool.ts";

const webRoot = new URL("..", import.meta.url).pathname;
let vite: ViteDevServer;
let mediaPoolMod: typeof import("../src/lib/mediaPool.ts");

before(async () => {
  vite = await createServer({
    root: webRoot,
    logLevel: "silent",
    server: { middlewareMode: true },
    appType: "custom",
  });
  mediaPoolMod = (await vite.ssrLoadModule("/src/lib/mediaPool.ts")) as typeof import("../src/lib/mediaPool.ts");
});

after(async () => {
  await vite?.close();
});

const tab = (path: string, size = 1024): MediaTabLike => ({
  path,
  name: path.slice(path.lastIndexOf("/") + 1),
  size,
  modified_unix: 1700000000,
});

function makeHandle(initialPlaying = false) {
  let playing = initialPlaying;
  const calls: string[] = [];
  const handle: MediaPlayerHandle = {
    pause(opts) {
      playing = false;
      calls.push(opts?.exitPiP ? "pause:exitPiP" : "pause");
    },
    release() {
      playing = false;
      calls.push("release");
    },
    isPlaying: () => playing,
    requestPiP() {
      calls.push("requestPiP");
    },
    exitPiP() {
      calls.push("exitPiP");
    },
  };
  return {
    handle,
    calls,
    setPlaying(v: boolean) {
      playing = v;
    },
  };
}

function createFakeTimers() {
  let now = 0;
  let nextId = 1;
  const tasks = new Map<number, { at: number; fn: () => void }>();

  const timers: TimerScheduler = {
    setTimeout(fn, ms) {
      const id = nextId++;
      tasks.set(id, { at: now + ms, fn });
      return id as unknown as ReturnType<typeof setTimeout>;
    },
    clearTimeout(id) {
      tasks.delete(id as unknown as number);
    },
  };

  const advance = (ms: number) => {
    const target = now + ms;
    while (true) {
      let nextKey: number | null = null;
      let nextAt = Infinity;
      for (const [k, v] of tasks) {
        if (v.at <= target && v.at < nextAt) {
          nextAt = v.at;
          nextKey = k;
        }
      }
      if (nextKey === null) break;
      const task = tasks.get(nextKey)!;
      tasks.delete(nextKey);
      now = task.at;
      task.fn();
    }
    now = target;
  };

  return { timers, advance, pendingCount: () => tasks.size };
}

describe("mediaPool retention, eviction, and lifecycle", () => {
  test("retains up to 3 media players across tab switches and evicts LRU paused players when opening 5", () => {
    const pool = mediaPoolMod.createMediaPool({ maxRetained: mediaPoolMod.MAX_RETAINED_MEDIA, canPlayHls: () => false });
    const handles = new Map<string, ReturnType<typeof makeHandle>>();

    const openTabs: MediaTabLike[] = [
      tab("/v/1.mp4"),
      tab("/v/2.mp4"),
      tab("/v/3.mp3"),
      tab("/v/4.mp4"),
      tab("/v/5.mp3"),
    ];

    const ensureRegistered = () => {
      for (const e of pool.get().entries) {
        if (!handles.has(e.path)) {
          const h = makeHandle(false);
          handles.set(e.path, h);
          pool.registerHandle(e.slotId, h.handle);
        }
      }
    };

    // Open 1, 2, 3 -> all 3 retained
    pool.syncTabs(openTabs.slice(0, 1), "/v/1.mp4");
    ensureRegistered();
    pool.syncTabs(openTabs.slice(0, 2), "/v/2.mp4");
    ensureRegistered();
    pool.syncTabs(openTabs.slice(0, 3), "/v/3.mp3");
    ensureRegistered();
    assert.deepEqual(
      pool.get().entries.map((e) => e.path),
      ["/v/1.mp4", "/v/2.mp4", "/v/3.mp3"],
    );

    // Open 4 -> evicts LRU (/v/1.mp4) and releases its handle
    pool.syncTabs(openTabs.slice(0, 4), "/v/4.mp4");
    ensureRegistered();
    assert.equal(pool.get().entries.length, 3);
    assert.deepEqual(
      pool.get().entries.map((e) => e.path),
      ["/v/2.mp4", "/v/3.mp3", "/v/4.mp4"],
    );
    assert.deepEqual(handles.get("/v/1.mp4")!.calls, ["release"]);

    // Open 5 -> evicts LRU (/v/2.mp4) and releases its handle
    pool.syncTabs(openTabs, "/v/5.mp3");
    ensureRegistered();
    assert.equal(pool.get().entries.length, 3);
    assert.deepEqual(
      pool.get().entries.map((e) => e.path),
      ["/v/3.mp3", "/v/4.mp4", "/v/5.mp3"],
    );
    assert.deepEqual(handles.get("/v/2.mp4")!.calls, ["release"]);
  });

  test("never evicts a currently playing player even when it is the oldest LRU entry", () => {
    const pool = mediaPoolMod.createMediaPool({ maxRetained: 3, canPlayHls: () => false });
    const hMap = new Map<string, ReturnType<typeof makeHandle>>();

    const openTabs = [tab("/m/a.mp4"), tab("/m/b.mp4"), tab("/m/c.mp4"), tab("/m/d.mp4"), tab("/m/e.mp4")];
    const registerAll = () => {
      for (const e of pool.get().entries) {
        if (!hMap.has(e.path)) {
          const h = makeHandle(false);
          hMap.set(e.path, h);
          pool.registerHandle(e.slotId, h.handle);
        }
      }
    };

    // Open a, start playing a
    pool.syncTabs(openTabs.slice(0, 1), "/m/a.mp4");
    registerAll();
    hMap.get("/m/a.mp4")!.setPlaying(true);
    pool.notifyPlay("/m/a.mp4");

    // Open b and c (paused)
    pool.syncTabs(openTabs.slice(0, 2), "/m/b.mp4");
    registerAll();
    pool.syncTabs(openTabs.slice(0, 3), "/m/c.mp4");
    registerAll();

    // Open d (paused) -> a is oldest, but a is playing, so b must be evicted instead!
    pool.syncTabs(openTabs.slice(0, 4), "/m/d.mp4");
    registerAll();
    assert.deepEqual(
      pool.get().entries.map((e) => e.path),
      ["/m/a.mp4", "/m/c.mp4", "/m/d.mp4"],
    );
    assert.equal(pool.get().playingPath, "/m/a.mp4");
    assert.deepEqual(hMap.get("/m/a.mp4")!.calls, []);
    assert.deepEqual(hMap.get("/m/b.mp4")!.calls, ["release"]);

    // Open e (paused) -> c must be evicted, a stays alive and playing!
    pool.syncTabs(openTabs, "/m/e.mp4");
    registerAll();
    assert.deepEqual(
      pool.get().entries.map((e) => e.path),
      ["/m/a.mp4", "/m/d.mp4", "/m/e.mp4"],
    );
    assert.equal(pool.get().playingPath, "/m/a.mp4");
    assert.deepEqual(hMap.get("/m/c.mp4")!.calls, ["release"]);
  });

  test("ignores non-media files and non-playable HLS; keeps players alive when switching to folder or image", () => {
    const pool = mediaPoolMod.createMediaPool({ maxRetained: 3, canPlayHls: () => false });
    const list = [tab("/v/movie.mp4"), tab("/v/photo.png"), tab("/v/stream.m3u8"), tab("/v/doc.pdf")];

    pool.syncTabs(list, "/v/movie.mp4");
    const slotBefore = pool.get().entries[0].slotId;

    // Switch to image, m3u8 (unsupported), pdf, and folder view (null)
    pool.syncTabs(list, "/v/photo.png");
    pool.syncTabs(list, "/v/stream.m3u8");
    pool.syncTabs(list, "/v/doc.pdf");
    pool.syncTabs(list, null);

    assert.equal(pool.get().entries.length, 1);
    assert.equal(pool.get().entries[0].path, "/v/movie.mp4");
    assert.equal(pool.get().entries[0].slotId, slotBefore);
  });

  test("releases player immediately on tab close, file delete/rename, open-in-place replace, and logout clearAll", () => {
    const pool = mediaPoolMod.createMediaPool({ maxRetained: 3, canPlayHls: () => false });
    const list = [tab("/v/a.mp4"), tab("/v/b.mp3")];

    pool.syncTabs(list, "/v/a.mp4");
    pool.syncTabs(list, "/v/b.mp3");
    const hA = makeHandle(true);
    const hB = makeHandle(false);
    pool.registerHandle(pool.get().entries[0].slotId, hA.handle);
    pool.registerHandle(pool.get().entries[1].slotId, hB.handle);
    pool.notifyPlay("/v/a.mp4");

    // Close / delete / rename a.mp4 -> removed from openTabs
    pool.syncTabs([tab("/v/b.mp3")], "/v/b.mp3");
    assert.deepEqual(hA.calls, ["release"]);
    assert.equal(pool.get().entries.length, 1);
    assert.equal(pool.get().playingPath, null);

    // Logout -> clearAll releases remaining players
    hB.setPlaying(true);
    pool.notifyPlay("/v/b.mp3");
    pool.clearAll();
    assert.deepEqual(hB.calls, ["release"]);
    assert.equal(pool.get().entries.length, 0);
    assert.equal(pool.get().playingPath, null);
  });

  test("preserves slotId on in-place audio playlist switch while keeping separate audio tabs distinct", () => {
    const pool = mediaPoolMod.createMediaPool({ maxRetained: 3, canPlayHls: () => false });
    pool.syncTabs([tab("/music/1.mp3")], "/music/1.mp3");
    const originalSlotId = pool.get().entries[0].slotId;

    // Playlist next track replaces /music/1.mp3 with /music/2.mp3 in-place
    pool.syncTabs([tab("/music/2.mp3")], "/music/2.mp3");
    assert.equal(pool.get().entries.length, 1);
    assert.equal(pool.get().entries[0].path, "/music/2.mp3");
    assert.equal(pool.get().entries[0].slotId, originalSlotId, "in-place audio track switch should reuse slotId");

    // Opening a second audio tab in the same directory gets its own slotId
    pool.syncTabs([tab("/music/2.mp3"), tab("/music/3.mp3")], "/music/3.mp3");
    assert.equal(pool.get().entries.length, 2);
    assert.notEqual(pool.get().entries[0].slotId, pool.get().entries[1].slotId);
  });
});

describe("mediaPool mutual exclusion and PiP coordination", () => {
  test("starting playback on B pauses A with exitPiP and updates playingPath", () => {
    const pool = mediaPoolMod.createMediaPool({ maxRetained: 3, canPlayHls: () => false });
    const list = [tab("/v/a.mp4"), tab("/v/b.mp3")];
    pool.syncTabs(list, "/v/a.mp4");
    pool.syncTabs(list, "/v/b.mp3");

    const hA = makeHandle(true);
    const hB = makeHandle(false);
    pool.registerHandle(pool.get().entries[0].slotId, hA.handle);
    pool.registerHandle(pool.get().entries[1].slotId, hB.handle);

    pool.notifyPlay("/v/a.mp4");
    assert.equal(pool.get().playingPath, "/v/a.mp4");

    hB.setPlaying(true);
    pool.notifyPlay("/v/b.mp3");
    assert.equal(pool.get().playingPath, "/v/b.mp3");
    assert.deepEqual(hA.calls, ["pause:exitPiP"]);
    assert.equal(pool.get().entries.find((e) => e.path === "/v/a.mp4")!.playing, false);
    assert.equal(pool.get().entries.find((e) => e.path === "/v/b.mp3")!.playing, true);

    hB.setPlaying(false);
    pool.notifyPause("/v/b.mp3");
    assert.equal(pool.get().playingPath, null);
  });

  test("triggers PiP when leaving playing video, skips paused video, exits on return, and honors manual dismissal", () => {
    const pool = mediaPoolMod.createMediaPool({ maxRetained: 3, canPlayHls: () => false });
    const list = [tab("/v/a.mp4"), tab("/v/doc.txt"), tab("/v/b.mp4")];
    pool.syncTabs(list, "/v/a.mp4");
    pool.setVisiblePath("/v/a.mp4");

    const hA = makeHandle(false);
    pool.registerHandle(pool.get().entries[0].slotId, hA.handle);

    // Paused video -> leaving tab must NOT trigger PiP
    pool.prepareSwitch("/v/doc.txt", { nextName: "doc.txt" });
    assert.deepEqual(hA.calls, []);

    // Start playing -> leaving to non-media tab or folder triggers requestPiP
    hA.setPlaying(true);
    pool.notifyPlay("/v/a.mp4");
    pool.prepareSwitch("/v/doc.txt", { nextName: "doc.txt" });
    assert.deepEqual(hA.calls, ["requestPiP"]);

    // Returning to video tab triggers exitPiP
    pool.setVisiblePath("/v/doc.txt");
    pool.prepareSwitch("/v/a.mp4", { nextName: "a.mp4" });
    assert.deepEqual(hA.calls, ["requestPiP", "exitPiP"]);

    // User manually dismisses PiP while away -> must not pop up again until returning
    pool.setVisiblePath("/v/a.mp4");
    pool.prepareSwitch(null); // leaving to folder -> enters PiP
    assert.deepEqual(hA.calls, ["requestPiP", "exitPiP", "requestPiP"]);
    pool.markPiPDismissed("/v/a.mp4");
    // Even if prepareSwitch runs again from a.mp4 while dismissed, must NOT requestPiP again
    pool.prepareSwitch("/v/doc.txt", { nextName: "doc.txt" });
    assert.deepEqual(hA.calls, ["requestPiP", "exitPiP", "requestPiP"]);

    // Returning resets pipDismissed so a subsequent leave can enter PiP again
    pool.prepareSwitch("/v/a.mp4", { nextName: "a.mp4" });
    pool.setVisiblePath("/v/a.mp4");
    pool.prepareSwitch(null);
    assert.deepEqual(hA.calls, ["requestPiP", "exitPiP", "requestPiP", "exitPiP", "requestPiP"]);
  });

  test("skips transient PiP when directly opening a brand-new media file and swallows PiP errors", () => {
    const pool = mediaPoolMod.createMediaPool({ maxRetained: 3, canPlayHls: () => false });
    pool.syncTabs([tab("/v/a.mp4")], "/v/a.mp4");
    pool.setVisiblePath("/v/a.mp4");

    let pipAttempts = 0;
    pool.registerHandle(pool.get().entries[0].slotId, {
      pause() {},
      release() {},
      isPlaying: () => true,
      requestPiP() {
        pipAttempts++;
        throw new Error("NotSupportedError");
      },
      exitPiP() {},
    });
    pool.notifyPlay("/v/a.mp4");

    // Brand-new video not in pool -> skip transient PiP
    pool.prepareSwitch("/v/new.mp4", { nextName: "new.mp4" });
    assert.equal(pipAttempts, 0);

    // Leaving to Shares (null) -> attempts PiP, error is caught silently
    assert.doesNotThrow(() => pool.prepareSwitch(null));
    assert.equal(pipAttempts, 1);
  });
});

describe("mediaLoading state machine (300ms delay, 15s slow retry, seeking, network vs unsupported)", () => {
  test("fast load under 300ms never flickers loading indicator", () => {
    const { timers, advance } = createFakeTimers();
    const ctrl = createMediaLoadingController({ timers });
    assert.equal(ctrl.getState().phase, "loading");
    assert.equal(ctrl.getState().visible, false);

    advance(150);
    assert.equal(ctrl.getState().visible, false);

    ctrl.onCanPlay();
    advance(500);
    assert.equal(ctrl.getState().phase, "idle");
    assert.equal(ctrl.getState().visible, false);
    assert.equal(ctrl.getState().hasLoadedOnce, true);
    ctrl.dispose();
  });

  test("slow initial load shows spinner at 300ms and slow+retry prompt at 15s", () => {
    const { timers, advance } = createFakeTimers();
    const ctrl = createMediaLoadingController({ timers });

    advance(LOADING_SHOW_DELAY_MS - 1);
    assert.equal(ctrl.getState().visible, false);

    advance(1);
    assert.equal(ctrl.getState().phase, "loading");
    assert.equal(ctrl.getState().visible, true);
    assert.equal(ctrl.getState().slow, false);

    advance(LOADING_SLOW_TIMEOUT_MS - LOADING_SHOW_DELAY_MS);
    assert.equal(ctrl.getState().slow, true);

    ctrl.onPlaying();
    assert.equal(ctrl.getState().phase, "idle");
    assert.equal(ctrl.getState().visible, false);
    assert.equal(ctrl.getState().slow, false);
    ctrl.dispose();
  });

  test("mid-playback buffering and seeking respect delay and clear on recovery", () => {
    const { timers, advance } = createFakeTimers();
    const ctrl = createMediaLoadingController({ timers });
    ctrl.onPlaying();

    // Stalled while readyState >= 3 must NOT falsely show buffering
    ctrl.onStalled({ paused: false, readyState: 3 });
    advance(500);
    assert.equal(ctrl.getState().phase, "idle");
    assert.equal(ctrl.getState().visible, false);

    // Waiting mid-playback -> buffering after 300ms
    ctrl.onWaiting();
    assert.equal(ctrl.getState().phase, "buffering");
    assert.equal(ctrl.getState().visible, false);
    advance(300);
    assert.equal(ctrl.getState().visible, true);
    ctrl.onTimeAdvance();
    assert.equal(ctrl.getState().phase, "idle");
    assert.equal(ctrl.getState().visible, false);

    // Seeking -> fast seek (<300ms) does not flicker; slow seek (>300ms) shows seeking
    ctrl.onSeeking();
    advance(100);
    ctrl.onSeeked({ paused: false, readyState: 3 });
    assert.equal(ctrl.getState().phase, "idle");
    assert.equal(ctrl.getState().visible, false);

    ctrl.onSeeking();
    advance(350);
    assert.equal(ctrl.getState().phase, "seeking");
    assert.equal(ctrl.getState().visible, true);
    ctrl.onSeeked({ paused: false, readyState: 2 });
    assert.equal(ctrl.getState().phase, "buffering");
    ctrl.onPlaying();
    assert.equal(ctrl.getState().phase, "idle");
    ctrl.dispose();
  });

  test("distinguishes network error, offline, unsupported codec, and manual retry", () => {
    assert.equal(classifyMediaError({ code: 1, online: true, hasLoadedOnce: false }), "ignore");
    assert.equal(classifyMediaError({ code: 2, online: true, hasLoadedOnce: false }), "network_error");
    assert.equal(classifyMediaError({ code: 4, online: false, hasLoadedOnce: false }), "network_error");
    assert.equal(classifyMediaError({ code: 4, online: true, hasLoadedOnce: true }), "network_error");
    assert.equal(classifyMediaError({ code: 4, message: "503 Service Unavailable", online: true, hasLoadedOnce: false }), "network_error");
    assert.equal(classifyMediaError({ code: 4, message: "Format error", online: true, hasLoadedOnce: false }), "unsupported");

    const { timers, advance } = createFakeTimers();
    const ctrl = createMediaLoadingController({ timers });
    ctrl.onPlaying();
    ctrl.onWaiting();
    ctrl.onOffline();
    assert.equal(ctrl.getState().phase, "network_error");
    assert.equal(ctrl.getState().offline, true);
    assert.equal(ctrl.getState().visible, true);

    // Manual retry shows loading immediately without auto-looping
    ctrl.onRetry({ resuming: true });
    assert.equal(ctrl.getState().phase, "buffering");
    assert.equal(ctrl.getState().visible, true);
    assert.equal(ctrl.getState().slow, false);
    advance(LOADING_SLOW_TIMEOUT_MS);
    assert.equal(ctrl.getState().slow, true);
    ctrl.dispose();
  });
});

describe("design & motion compliance for RHEA-930 modified files", () => {
  test("no transition-all, animate-pulse, or overshoot easing introduced", () => {
    for (const rel of [
      "../src/lib/mediaLoading.ts",
      "../src/lib/mediaPool.ts",
      "../src/components/MediaPlayer.tsx",
      "../src/components/Editor.tsx",
      "../src/components/Layout.tsx",
      "../src/App.tsx",
      "../src/index.css",
    ]) {
      const src = readFileSync(new URL(rel, import.meta.url), "utf8");
      assert.ok(!src.includes("transition-all"), `${rel} must not contain transition-all`);
      assert.ok(!src.includes("animate-pulse"), `${rel} must not contain animate-pulse`);
      assert.ok(!src.includes("cubic-bezier(0.34, 1.56"), `${rel} must not contain overshoot easing`);
    }
  });
});
