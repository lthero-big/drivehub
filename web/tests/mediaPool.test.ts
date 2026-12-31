import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { after, before, describe, test } from "node:test";
import { createServer, type ViteDevServer } from "vite";
import {
  buildRetryMediaUrl,
  classifyMediaError,
  createMediaLoadingController,
  createPlaybackPositionTracker,
  createSeekPriorityController,
  decidePositionRestore,
  decidePositionSave,
  hasFatalMediaError,
  isNonFatalMediaError,
  LOADING_SHOW_DELAY_MS,
  LOADING_SLOW_TIMEOUT_MS,
  shouldAutoHideControls,
  type TimerScheduler,
} from "../src/lib/mediaLoading.ts";
import type { MediaPlayerHandle, MediaTabLike } from "../src/lib/mediaPool.ts";

const webRoot = new URL("..", import.meta.url).pathname;
let vite: ViteDevServer;
let mediaPoolMod: typeof import("../src/lib/mediaPool.ts");
let tabsMod: typeof import("../src/lib/tabs.ts");
let dockMod: typeof import("../src/lib/dock.ts");

function installStorageMock() {
  const map = new Map<string, string>();
  const storage = {
    getItem: (k: string) => (map.has(k) ? map.get(k)! : null),
    setItem: (k: string, v: string) => void map.set(k, String(v)),
    removeItem: (k: string) => void map.delete(k),
    clear: () => map.clear(),
    key: (i: number) => [...map.keys()][i] ?? null,
    get length() {
      return map.size;
    },
  };
  Object.defineProperty(globalThis, "localStorage", { value: storage, configurable: true, writable: true });
}

before(async () => {
  installStorageMock();
  vite = await createServer({
    root: webRoot,
    logLevel: "silent",
    server: { middlewareMode: true },
    appType: "custom",
  });
  mediaPoolMod = (await vite.ssrLoadModule("/src/lib/mediaPool.ts")) as typeof import("../src/lib/mediaPool.ts");
  tabsMod = (await vite.ssrLoadModule("/src/lib/tabs.ts")) as typeof import("../src/lib/tabs.ts");
  dockMod = (await vite.ssrLoadModule("/src/lib/dock.ts")) as typeof import("../src/lib/dock.ts");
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
    play() {
      playing = true;
      calls.push("play");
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

describe("RHEA-930 review regression coverage (auth reload, background track switch, inline audio mutex, stall watchdog, safe resume)", () => {
  test("auth hydration from null -> user does NOT clear mediaPool; logout and user switch DO clear", () => {
    const fn = mediaPoolMod.shouldClearMediaPoolOnUserChange;
    assert.equal(fn(null, null), false);
    assert.equal(fn(null, 42), false, "initial reload hydration (null -> user) must keep synced pool");
    assert.equal(fn(42, 42), false, "same user must not clear pool");
    assert.equal(fn(42, null), true, "logout (user -> null) must clear pool");
    assert.equal(fn(42, 99), true, "switching account (userA -> userB) must clear pool");
  });

  test("background audio auto-next replaces only its own tab & Dock entry without changing active tab or other tabs", () => {
    tabsMod.tabs.closeAll();
    const notes = { path: "/docs/notes.txt", name: "notes.txt", size: 100, is_dir: false as const };
    const t1 = { path: "/music/t1.mp3", name: "t1.mp3", size: 1000, is_dir: false as const };
    const t2 = { path: "/music/t2.mp3", name: "t2.mp3", size: 1200, is_dir: false as const };

    // Scenario A: viewing notes.txt while t1.mp3 plays in background and advances to t2.mp3
    tabsMod.tabs.open(notes, false);
    tabsMod.tabs.open(t1, false);
    tabsMod.tabs.activate(notes.path);

    const pool = mediaPoolMod.createMediaPool({ maxRetained: 3, canPlayHls: () => false });
    pool.syncTabs(tabsMod.tabs.get().tabs, t1.path);
    const slotId = pool.get().entries[0].slotId;

    pool.replaceEntry(slotId, t2);
    tabsMod.tabs.replaceTab(t1.path, t2);
    pool.syncTabs(tabsMod.tabs.get().tabs, tabsMod.tabs.get().active);

    assert.equal(tabsMod.tabs.get().active, notes.path, "active tab must remain notes.txt");
    assert.deepEqual(
      tabsMod.tabs.get().tabs.map((x) => x.path),
      [notes.path, t2.path],
      "only t1.mp3 tab should be replaced with t2.mp3",
    );
    assert.equal(pool.get().entries.length, 1);
    assert.equal(pool.get().entries[0].slotId, slotId);
    assert.equal(pool.get().entries[0].path, t2.path);

    // Scenario B: minimized to Dock on folder view (active = null), t2.mp3 advances to t3.mp3
    const t3 = { path: "/music/t3.mp3", name: "t3.mp3", size: 1300, is_dir: false as const };
    dockMod.dock.minimize(t2.path);
    tabsMod.tabs.activate(null);

    dockMod.dock.rename(t2.path, t3.path);
    pool.replaceEntry(slotId, t3);
    tabsMod.tabs.replaceTab(t2.path, t3);

    assert.equal(tabsMod.tabs.get().active, null, "must stay on folder view while minimized to Dock");
    assert.deepEqual(dockMod.dock.get().min, [t3.path], "Dock entry should update in place from t2 to t3");
    assert.deepEqual(
      tabsMod.tabs.get().tabs.map((x) => x.path),
      [notes.path, t3.path],
    );

    // Scenario C: foreground player advances -> active tab follows to new track
    tabsMod.tabs.activate(t3.path);
    tabsMod.tabs.replaceTab(t3.path, t1);
    assert.equal(tabsMod.tabs.get().active, t1.path, "foreground track switch should keep player active");
    tabsMod.tabs.closeAll();
  });

  test("bidirectional mutual exclusion and logout cleanup between inlineAudio (external audio) and mediaPool", () => {
    const pool = mediaPoolMod.createMediaPool({ maxRetained: 3, canPlayHls: () => false });
    pool.syncTabs([tab("/v/a.webm")], "/v/a.webm");
    const hVideo = makeHandle(true);
    pool.registerHandle(pool.get().entries[0].slotId, hVideo.handle);
    pool.notifyPlay("/v/a.webm");

    const extCalls: string[] = [];
    const unregister = pool.registerExternalAudio({
      pause: () => extCalls.push("pause"),
      stop: () => extCalls.push("stop"),
    });

    // Inline audio starts playing -> pauses all mediaPool players (with exitPiP) and clears playingPath
    pool.pauseAll({ exitPiP: true });
    assert.deepEqual(hVideo.calls, ["pause:exitPiP"]);
    assert.equal(pool.get().playingPath, null);

    // Tab video resumes playing -> pauses inline audio
    hVideo.setPlaying(true);
    pool.notifyPlay("/v/a.webm");
    assert.deepEqual(extCalls, ["pause"]);
    assert.equal(pool.get().playingPath, "/v/a.webm");

    // Logout -> clearAll stops inline audio too
    pool.clearAll();
    assert.deepEqual(extCalls, ["pause", "stop"]);
    unregister();
  });

  test("progress stall watchdog enters buffering immediately and reaches 15s slow retry", () => {
    const { timers, advance } = createFakeTimers();
    const ctrl = createMediaLoadingController({ timers });
    ctrl.onPlaying();
    assert.equal(ctrl.getState().phase, "idle");

    // Silent stall (e.g. Firefox readyState=4 without waiting event) detected after ~1s
    ctrl.onPlaybackStall();
    assert.equal(ctrl.getState().phase, "buffering");
    assert.equal(ctrl.getState().visible, true);
    assert.equal(ctrl.getState().slow, false);

    advance(LOADING_SLOW_TIMEOUT_MS);
    assert.equal(ctrl.getState().slow, true);

    // Recovery when currentTime advances again
    ctrl.onTimeAdvance();
    assert.equal(ctrl.getState().phase, "idle");
    assert.equal(ctrl.getState().visible, false);
    assert.equal(ctrl.getState().slow, false);
    ctrl.dispose();
  });

  test("PlaybackPositionTracker ignores jump-to-end on disconnect/error and detects premature EOF", () => {
    const tracker = createPlaybackPositionTracker();

    // Normal playback up to 6.33s of a 90s video
    assert.equal(
      tracker.recordTimeUpdate({ currentTime: 1.0, duration: 90, playbackRate: 1, nowMs: 1000, hasError: false, phase: "idle" }),
      true,
    );
    assert.equal(
      tracker.recordTimeUpdate({ currentTime: 6.33, duration: 90, playbackRate: 1, nowMs: 6330, hasError: false, phase: "idle" }),
      true,
    );
    assert.equal(tracker.getSafeTime(), 6.33);

    // Firefox stalls then disconnects and jumps currentTime straight to 90s (end)
    assert.equal(
      tracker.recordTimeUpdate({ currentTime: 90.0, duration: 90, playbackRate: 1, nowMs: 7500, hasError: false, phase: "buffering" }),
      false,
      "anomalous jump to 90s while buffering must be rejected",
    );
    assert.equal(
      tracker.recordTimeUpdate({ currentTime: 90.0, duration: 90, playbackRate: 1, nowMs: 7600, hasError: true, phase: "network_error" }),
      false,
      "timeupdate during error must be rejected",
    );
    assert.equal(tracker.getSafeTime(), 6.33, "retry resume position must stay at ~6.33s, never 90s");
    assert.equal(
      tracker.isPrematureEnd({ duration: 90, bufferedEnd: 6.5, phase: "buffering" }),
      true,
      "ended at 6.33s of 90s with only 6.5s buffered must be detected as premature EOF",
    );
    assert.equal(
      tracker.isPrematureEnd({ duration: 90, bufferedEnd: 90, phase: "idle" }),
      false,
      "fully buffered media ending while idle should not be flagged as premature EOF",
    );

    // Explicit user seek to 88.5s followed by normal end is NOT premature EOF
    tracker.recordExplicitSeek(88.5, 9000);
    assert.equal(tracker.getSafeTime(), 88.5);
    assert.equal(tracker.isPrematureEnd({ duration: 90, bufferedEnd: 90, phase: "idle" }), false);
  });
});

describe("RHEA-961 rules (non-fatal sink error, buffered disconnect tracking, keep-both-tabs switch, position save/restore)", () => {
  test("Item 2: OnMediaSinkAudioError is uniformly treated as non-fatal while real errors remain fatal", () => {
    const sinkErr = { code: 3, message: "NS_ERROR_DOM_MEDIA_MEDIASINK_ERR (0x806e000b) - OnMediaSinkAudioError" };
    const decodeErr = { code: 3, message: "NS_ERROR_DOM_MEDIA_FATAL_ERR" };
    const netErr = { code: 2, message: "" };

    assert.equal(isNonFatalMediaError(null), false);
    assert.equal(isNonFatalMediaError(sinkErr), true);
    assert.equal(isNonFatalMediaError(decodeErr), false);
    assert.equal(isNonFatalMediaError(netErr), false);

    assert.equal(hasFatalMediaError(null), false);
    assert.equal(hasFatalMediaError(sinkErr), false);
    assert.equal(hasFatalMediaError(decodeErr), true);
    assert.equal(hasFatalMediaError(netErr), true);

    assert.equal(classifyMediaError({ ...sinkErr, online: true, hasLoadedOnce: false }), "ignore");
    assert.equal(classifyMediaError({ ...sinkErr, online: false, hasLoadedOnce: true }), "ignore");
    assert.equal(classifyMediaError({ ...decodeErr, online: true, hasLoadedOnce: false }), "unsupported");
    assert.equal(classifyMediaError({ ...netErr, online: true, hasLoadedOnce: true }), "network_error");
  });

  test("Item 3: tracker keeps advancing safeTime for verified buffered playback after network_error, rejecting EOF jump", () => {
    const tracker = createPlaybackPositionTracker();
    assert.equal(
      tracker.recordTimeUpdate({ currentTime: 0.3, duration: 35, playbackRate: 1, nowMs: 1000, hasError: false, phase: "idle", playing: true, bufferedEnd: 11.65 }),
      true,
    );

    // Firefox fires MEDIA_ERR_NETWORK at t=0.3s while continuing to play buffered audio up to 11.6s
    for (let s = 1; s <= 11; s++) {
      assert.equal(
        tracker.recordTimeUpdate({
          currentTime: s + 0.5,
          duration: 35,
          playbackRate: 1,
          nowMs: 1000 + s * 1000,
          hasError: true,
          phase: "network_error",
          playing: true,
          bufferedEnd: 11.65,
        }),
        true,
        `buffered sample at ${s + 0.5}s must advance safeTime`,
      );
    }
    assert.equal(tracker.getSafeTime(), 11.5);

    // Buffer runs out -> Firefox jumps to duration (35s) and stops playing
    assert.equal(
      tracker.recordTimeUpdate({
        currentTime: 35,
        duration: 35,
        playbackRate: 1,
        nowMs: 12500,
        hasError: true,
        phase: "network_error",
        playing: false,
        bufferedEnd: 11.65,
      }),
      false,
    );
    // Even if playing were still true, jumping beyond bufferedEnd or to near-EOF is rejected
    assert.equal(
      tracker.recordTimeUpdate({
        currentTime: 35,
        duration: 35,
        playbackRate: 1,
        nowMs: 12600,
        hasError: true,
        phase: "network_error",
        playing: true,
        bufferedEnd: 11.65,
      }),
      false,
    );
    // Backwards reset to 0 during network_error is rejected
    assert.equal(
      tracker.recordTimeUpdate({
        currentTime: 0,
        duration: 35,
        playbackRate: 1,
        nowMs: 12700,
        hasError: true,
        phase: "network_error",
        playing: true,
        bufferedEnd: 11.65,
      }),
      false,
    );
    assert.equal(tracker.getSafeTime(), 11.5, "Retry must resume near 11.5s, not 0.3s or 35s");
  });

  test("Item 4: switching to a track that already has its own tab keeps BOTH tabs in foreground and background", () => {
    tabsMod.tabs.closeAll();
    const notes = { path: "/music/notes.txt", name: "notes.txt", size: 64, is_dir: false as const };
    const t3 = { path: "/music/t3.mp3", name: "t3.mp3", size: 1000, is_dir: false as const };
    const t4 = { path: "/music/t4.mp3", name: "t4.mp3", size: 1200, is_dir: false as const };
    const t5 = { path: "/music/t5.mp3", name: "t5.mp3", size: 1400, is_dir: false as const };

    // Foreground: t3 and t4 both open, active is t3 -> Next to t4 keeps BOTH tabs and switches to t4
    tabsMod.tabs.open(t3, false);
    tabsMod.tabs.open(t4, false);
    tabsMod.tabs.activate(t3.path);

    const pool = mediaPoolMod.createMediaPool({ maxRetained: 3, canPlayHls: () => false });
    pool.syncTabs(tabsMod.tabs.get().tabs, t3.path);
    pool.syncTabs(tabsMod.tabs.get().tabs, t4.path);
    pool.syncTabs(tabsMod.tabs.get().tabs, t3.path);

    const slot3 = pool.get().entries.find((e) => e.path === t3.path)!.slotId;
    const slot4 = pool.get().entries.find((e) => e.path === t4.path)!.slotId;
    const h3 = makeHandle(true);
    const h4 = makeHandle(false);
    pool.registerHandle(slot3, h3.handle);
    pool.registerHandle(slot4, h4.handle);
    pool.notifyPlay(t3.path);

    tabsMod.tabs.replaceTab(t3.path, t4);
    pool.switchToExistingTrack(slot3, t4);

    assert.deepEqual(
      tabsMod.tabs.get().tabs.map((x) => x.path),
      [t3.path, t4.path],
      "both t3 and t4 tabs must be preserved",
    );
    assert.equal(tabsMod.tabs.get().active, t4.path, "foreground switch should activate t4");
    assert.deepEqual(h3.calls, ["pause:exitPiP"]);
    assert.deepEqual(h4.calls, ["play"]);

    // Background: viewing notes.txt, t3 and t4 both open -> t3 auto-advances to t4 keeps BOTH tabs and stays on notes.txt
    tabsMod.tabs.open(notes, false);
    tabsMod.tabs.activate(notes.path);
    tabsMod.tabs.replaceTab(t3.path, t4);
    pool.switchToExistingTrack(slot3, t4);

    assert.deepEqual(
      tabsMod.tabs.get().tabs.map((x) => x.path),
      [t3.path, t4.path, notes.path],
      "background auto-next to an already-open tab must keep both track tabs and notes.txt",
    );
    assert.equal(tabsMod.tabs.get().active, notes.path, "background auto-next must not steal active tab");

    // When target track does NOT have a tab yet (t4 -> t5), t4 tab is replaced in-place as before
    tabsMod.tabs.activate(t4.path);
    pool.replaceEntry(slot4, t5);
    tabsMod.tabs.replaceTab(t4.path, t5);
    assert.deepEqual(
      tabsMod.tabs.get().tabs.map((x) => x.path),
      [t3.path, t5.path, notes.path],
      "switching to an unopened track replaces only the current track's tab",
    );
    assert.equal(tabsMod.tabs.get().active, t5.path);

    // Evicted already-open tab (not currently in mediaPool) gets mounted with autoPlay=true
    const poolSmall = mediaPoolMod.createMediaPool({ maxRetained: 2, canPlayHls: () => false });
    poolSmall.syncTabs([t3, t4, t5], t4.path);
    poolSmall.syncTabs([t3, t4, t5], t5.path);
    poolSmall.syncTabs([t3, t4, t5], t3.path); // evicts t4
    assert.equal(poolSmall.get().entries.some((e) => e.path === t4.path), false);
    const s3 = poolSmall.get().entries.find((e) => e.path === t3.path)!.slotId;
    poolSmall.switchToExistingTrack(s3, t4);
    const mounted4 = poolSmall.get().entries.find((e) => e.path === t4.path);
    assert.ok(mounted4, "evicted target track should be re-added to mediaPool");
    assert.equal(mounted4.autoPlay, true, "re-added target track should auto-play");

    tabsMod.tabs.closeAll();
  });

  test("Item 5: position persistence saves >5s with 0.1s precision (never dropping 5.x), skips <=5s and errors, removes near end", () => {
    // <= 5s must NOT be recorded
    assert.deepEqual(decidePositionSave({ safeTime: 0, duration: 35, hasFatalError: false, inErrorPhase: false }), { action: "skip" });
    assert.deepEqual(decidePositionSave({ safeTime: 4.9, duration: 35, hasFatalError: false, inErrorPhase: false }), { action: "skip" });
    assert.deepEqual(decidePositionSave({ safeTime: 5.0, duration: 35, hasFatalError: false, inErrorPhase: false }), { action: "skip" });

    // 5.x must NOT be floored to "5" and lost on restore
    const d502 = decidePositionSave({ safeTime: 5.02, duration: 35, hasFatalError: false, inErrorPhase: false });
    assert.deepEqual(d502, { action: "save", value: "5.1" });
    assert.equal(decidePositionRestore(d502.value, 35), 5.1);

    const d58 = decidePositionSave({ safeTime: 5.82, duration: 35, hasFatalError: false, inErrorPhase: false });
    assert.deepEqual(d58, { action: "save", value: "5.8" });
    assert.equal(decidePositionRestore(d58.value, 35), 5.8);

    // 6s, 8s, 12s save and restore within 0.1s
    for (const sample of [6.01, 8.04, 12.37]) {
      const dec = decidePositionSave({ safeTime: sample, duration: 35, hasFatalError: false, inErrorPhase: false });
      assert.equal(dec.action, "save");
      if (dec.action === "save") {
        const restored = decidePositionRestore(dec.value, 35);
        assert.ok(restored != null && Math.abs(restored - sample) <= 0.1, `sample ${sample} restored as ${restored}`);
      }
    }

    // Near end removes saved record
    assert.deepEqual(decidePositionSave({ safeTime: 30.2, duration: 35, hasFatalError: false, inErrorPhase: false }), { action: "remove" });

    // Media <= 20s does not save
    assert.deepEqual(decidePositionSave({ safeTime: 8, duration: 20, hasFatalError: false, inErrorPhase: false }), { action: "skip" });
    assert.equal(decidePositionRestore("8", 20), null);

    // Fatal error or error phase skips (never writes bad position or deletes valid record)
    assert.deepEqual(decidePositionSave({ safeTime: 8.5, duration: 35, hasFatalError: true, inErrorPhase: false }), { action: "skip" });
    assert.deepEqual(decidePositionSave({ safeTime: 35, duration: 35, hasFatalError: true, inErrorPhase: false }), { action: "skip" });
    assert.deepEqual(decidePositionSave({ safeTime: 8.5, duration: 35, hasFatalError: false, inErrorPhase: true }), { action: "skip" });

    // Legacy <= 5 stored value is still not restored
    assert.equal(decidePositionRestore("5", 35), null);
    assert.equal(decidePositionRestore("4.9", 35), null);
  });
});

describe("RHEA-967 Firefox retry cache-busting & early seek priority rules", () => {
  test("buildRetryMediaUrl adds unique _retry param while preserving auth, share, gallery tokens and hash", () => {
    // Logged-in download URL with access_token, path_password, preview
    const authUrl = "/api/fs/download?path=%2Flocal%2Fv.mp4&access_token=jwt123&path_password=pw1&preview=true";
    const r1 = buildRetryMediaUrl(authUrl, "1-abc");
    const u1 = new URL(r1, "http://localhost");
    assert.equal(u1.pathname, "/api/fs/download");
    assert.equal(u1.searchParams.get("path"), "/local/v.mp4");
    assert.equal(u1.searchParams.get("access_token"), "jwt123");
    assert.equal(u1.searchParams.get("path_password"), "pw1");
    assert.equal(u1.searchParams.get("preview"), "true");
    assert.equal(u1.searchParams.get("_retry"), "1-abc");

    // Repeated retry replaces _retry instead of duplicating it
    const r2 = buildRetryMediaUrl(r1, "2-def");
    const u2 = new URL(r2, "http://localhost");
    assert.deepEqual(u2.searchParams.getAll("_retry"), ["2-def"]);
    assert.equal(u2.searchParams.get("access_token"), "jwt123");

    // Public gallery URL with no existing query string
    const galNoQuery = buildRetryMediaUrl("/api/g/demo/play/clip.mp4", "1-g1");
    assert.equal(galNoQuery, "/api/g/demo/play/clip.mp4?_retry=1-g1");

    // Password-protected gallery / share URL with token & hash
    const galTok = buildRetryMediaUrl("/api/g/secret/play/song.mp3?t=tok_xyz#t=1", "3-g2");
    assert.equal(galTok, "/api/g/secret/play/song.mp3?t=tok_xyz&_retry=3-g2#t=1");

    const shareUrl = buildRetryMediaUrl("/api/s/code1/download?path=%2Fa.mp4&t=sv1&inline=true", "1-s1");
    const us = new URL(shareUrl, "http://localhost");
    assert.equal(us.searchParams.get("t"), "sv1");
    assert.equal(us.searchParams.get("inline"), "true");
    assert.equal(us.searchParams.get("_retry"), "1-s1");

    // Absolute URL preserved
    const abs = buildRetryMediaUrl("https://cdn.example.com/v.mp4?sig=abc", "1-abs");
    assert.equal(abs, "https://cdn.example.com/v.mp4?sig=abc&_retry=1-abs");

    // blob: / data: / empty URLs untouched
    assert.equal(buildRetryMediaUrl("blob:https://example.com/123", "1-b"), "blob:https://example.com/123");
    assert.equal(buildRetryMediaUrl("data:audio/mpeg;base64,AAA", "1-d"), "data:audio/mpeg;base64,AAA");
    assert.equal(buildRetryMediaUrl("", "1-e"), "");
  });

  test("createSeekPriorityController prioritizes explicit user seek over remembered position and pending retry", () => {
    const sp = createSeekPriorityController();
    assert.equal(sp.canAutoRestore(), true);
    assert.equal(sp.hasUserSeeked(), false);

    // 1. Clicking seekbar BEFORE metadata arrives defers seek and blocks dh_pos auto-restore
    assert.deepEqual(sp.requestUserSeekRatio(0.5, Number.NaN), { action: "defer" });
    assert.equal(sp.canAutoRestore(), false, "user click before metadata must block dh_pos restore");
    assert.equal(sp.hasUserSeeked(), true);

    // Rapid consecutive clicks before metadata: latest click wins
    assert.deepEqual(sp.requestUserSeekRatio(0.75, 0), { action: "defer" });
    const resolvedEarly = sp.resolveOnMetadata(30);
    assert.deepEqual(resolvedEarly, {
      target: 22.5,
      shouldPlay: false,
      applyPlaybackProps: false,
      source: "user",
    });
    // Subsequent metadata/durationchange events do not re-apply consumed seek
    assert.equal(sp.resolveOnMetadata(30), null);
    assert.equal(sp.canAutoRestore(), false);

    // 2. Manual retry resumes from safeTime and blocks dh_pos restore
    sp.reset();
    assert.equal(sp.canAutoRestore(), true);
    sp.beginRetry(12.4);
    assert.equal(sp.canAutoRestore(), false);
    assert.deepEqual(sp.resolveOnMetadata(30), {
      target: 12.4,
      shouldPlay: true,
      applyPlaybackProps: true,
      source: "retry",
    });

    // 3. User clicks seekbar WHILE a retry is still loading (before loadedmetadata):
    //    user target wins, while retry's shouldPlay & playback props restoration are preserved!
    sp.reset();
    sp.beginRetry(8.0);
    assert.deepEqual(sp.requestUserSeekRatio(0.6, Number.NaN), { action: "defer" });
    assert.deepEqual(sp.resolveOnMetadata(30), {
      target: 18.0,
      shouldPlay: true,
      applyPlaybackProps: true,
      source: "user",
    });

    // 4. User clicks seekbar while retry is active AND duration is already known:
    //    seeks immediately and clears retry's old target so loadedmetadata won't overwrite it.
    sp.reset();
    sp.beginRetry(8.0);
    assert.deepEqual(sp.requestUserSeekTime(21.5, 30), { action: "seek_now", target: 21.5 });
    assert.deepEqual(sp.resolveOnMetadata(30), {
      target: null,
      shouldPlay: true,
      applyPlaybackProps: true,
      source: "retry",
    });

    // 5. Clicking Retry after an ALREADY-EXECUTED user seek honors retry breakpoint and keeps auto-restore disabled
    sp.reset();
    assert.deepEqual(sp.requestUserSeekRatio(0.5, 30), { action: "seek_now", target: 15 });
    assert.equal(sp.hasPendingUserSeek(), false);
    sp.beginRetry(16.2);
    assert.equal(sp.canAutoRestore(), false);
    assert.deepEqual(sp.resolveOnMetadata(30), {
      target: 16.2,
      shouldPlay: true,
      applyPlaybackProps: true,
      source: "retry",
    });

    // 6. Reset on path switch restores initial state
    sp.reset();
    assert.equal(sp.canAutoRestore(), true);
    assert.equal(sp.hasUserSeeked(), false);
    assert.equal(sp.hasPendingUserSeek(), false);
  });

  test("createSeekPriorityController preserves unexecuted pre-metadata user seek across manual Retry", () => {
    const sp = createSeekPriorityController();

    // Scenario A: Remembered position exists (e.g. 40s), initial load stalls before metadata,
    // user clicks 75% (90s), then clicks Retry -> must NOT drop 90s or start from 0s/40s!
    assert.deepEqual(sp.requestUserSeekRatio(0.75, Number.NaN), { action: "defer" });
    assert.equal(sp.hasPendingUserSeek(), true);
    assert.equal(sp.canAutoRestore(), false);
    sp.beginRetry(0);
    assert.equal(sp.hasPendingUserSeek(), true, "beginRetry must preserve unexecuted user seek");
    assert.equal(sp.canAutoRestore(), false, "dh_pos must stay suppressed when user seek is pending");
    assert.deepEqual(sp.resolveOnMetadata(120), {
      target: 90,
      shouldPlay: true,
      applyPlaybackProps: true,
      source: "user",
    });
    assert.equal(sp.hasPendingUserSeek(), false);

    // Scenario B: No remembered position, stalls before metadata, clicks 75% (90s), then clicks Retry -> jumps to 90s
    sp.reset();
    assert.deepEqual(sp.requestUserSeekRatio(0.75, 0), { action: "defer" });
    sp.beginRetry(0);
    assert.deepEqual(sp.resolveOnMetadata(120), {
      target: 90,
      shouldPlay: true,
      applyPlaybackProps: true,
      source: "user",
    });

    // Scenario C: First retry also stalls before metadata, user clicks 75% (90s) during first retry,
    // then clicks Retry a second time -> still jumps to 90s once metadata arrives!
    sp.reset();
    sp.beginRetry(12);
    assert.deepEqual(sp.requestUserSeekRatio(0.75, Number.NaN), { action: "defer" });
    sp.beginRetry(12);
    assert.equal(sp.hasPendingUserSeek(), true);
    assert.deepEqual(sp.resolveOnMetadata(120), {
      target: 90,
      shouldPlay: true,
      applyPlaybackProps: true,
      source: "user",
    });

    // Scenario D: No user seek, stalls before metadata with remembered position -> Retry allows dh_pos auto-restore
    sp.reset();
    sp.beginRetry(0);
    assert.equal(sp.canAutoRestore(), true);
    assert.deepEqual(sp.resolveOnMetadata(120), {
      target: null,
      shouldPlay: true,
      applyPlaybackProps: true,
      source: "retry",
    });
  });

  test("shouldAutoHideControls keeps control bar visible while hovering bar, dragging, paused, or menu open", () => {
    assert.equal(shouldAutoHideControls({ paused: false, barHovered: false, dragging: false, menuOpen: false }), true);
    assert.equal(shouldAutoHideControls({ paused: false, barHovered: true, dragging: false, menuOpen: false }), false);
    assert.equal(shouldAutoHideControls({ paused: false, barHovered: false, dragging: true, menuOpen: false }), false);
    assert.equal(shouldAutoHideControls({ paused: false, barHovered: false, dragging: false, menuOpen: true }), false);
    assert.equal(shouldAutoHideControls({ paused: true, barHovered: false, dragging: false, menuOpen: false }), false);
  });
});

describe("design & motion compliance for RHEA-930 modified files", () => {
  test("no transition-all, animate-pulse, or overshoot easing introduced", () => {
    for (const rel of [
      "../src/lib/mediaLoading.ts",
      "../src/lib/mediaPool.ts",
      "../src/lib/tabs.ts",
      "../src/lib/dock.ts",
      "../src/components/MediaPlayer.tsx",
      "../src/components/Editor.tsx",
      "../src/components/Layout.tsx",
      "../src/components/WaveList.tsx",
      "../src/components/CommandPalette.tsx",
      "../src/pages/Search.tsx",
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
