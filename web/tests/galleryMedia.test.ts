import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, test } from "node:test";
import {
  AUDIO_CARD_PALETTE,
  computeMediaTypeCounts,
  contrastRatio,
  createGalleryPlaybackCoordinator,
  DEFAULT_GALLERY_FORM_VALUES,
  filterGalleryItems,
  formatDuration,
  getAudioColorCardStyle,
  getAvailableMediaFilterOptions,
  getMediaKind,
  isAudioNoCoverCached,
  isP115RootPath,
  markAudioNoCover,
  probeGalleryPlayError,
  shouldAttemptAudioCover,
} from "../src/lib/galleryMedia.ts";

const webRoot = new URL("..", import.meta.url).pathname;

describe("galleryMedia: type filtering", () => {
  const imageOnly = [
    { rel: "a.jpg", media_kind: "image" },
    { rel: "b.png", media_kind: "image" },
  ];
  const mixedAll = [
    { rel: "a.jpg", media_kind: "image" },
    { rel: "b.jpg", media_kind: "image" },
    { rel: "c.mp4", media_kind: "video" },
    { rel: "d.mp3", media_kind: "audio" },
    { rel: "e.flac", media_kind: "audio" },
  ];
  const imageAndVideo = [
    { rel: "a.jpg", media_kind: "image" },
    { rel: "c.mp4", media_kind: "video" },
  ];
  const videoOnly = [{ rel: "c.mp4", media_kind: "video" }];

  test("image-only gallery returns empty filter options so UI stays unchanged", () => {
    assert.deepEqual(getAvailableMediaFilterOptions(imageOnly), []);
    assert.deepEqual(getAvailableMediaFilterOptions([]), []);
  });

  test("mixed gallery returns only present media types with accurate counts", () => {
    assert.deepEqual(computeMediaTypeCounts(mixedAll), {
      total: 5,
      image: 2,
      video: 1,
      audio: 2,
    });
    assert.deepEqual(getAvailableMediaFilterOptions(mixedAll), [
      { value: "all", label: "全部", count: 5 },
      { value: "image", label: "图片", count: 2 },
      { value: "video", label: "视频", count: 1 },
      { value: "audio", label: "音频", count: 2 },
    ]);
    assert.deepEqual(getAvailableMediaFilterOptions(imageAndVideo), [
      { value: "all", label: "全部", count: 2 },
      { value: "image", label: "图片", count: 1 },
      { value: "video", label: "视频", count: 1 },
    ]);
    assert.deepEqual(getAvailableMediaFilterOptions(videoOnly), [
      { value: "all", label: "全部", count: 1 },
      { value: "video", label: "视频", count: 1 },
    ]);
  });

  test("filterGalleryItems slices by media kind and normalizes unknown kind to image", () => {
    assert.equal(getMediaKind({ media_kind: "unknown" }), "image");
    assert.equal(filterGalleryItems(mixedAll, "all").length, 5);
    assert.deepEqual(
      filterGalleryItems(mixedAll, "image").map((i) => i.rel),
      ["a.jpg", "b.jpg"],
    );
    assert.deepEqual(
      filterGalleryItems(mixedAll, "video").map((i) => i.rel),
      ["c.mp4"],
    );
    assert.deepEqual(
      filterGalleryItems(mixedAll, "audio").map((i) => i.rel),
      ["d.mp3", "e.flac"],
    );
  });
});

describe("galleryMedia: mutual-exclusion playback coordinator", () => {
  test("activating a new player stops and disconnects any previously active player", () => {
    const coord = createGalleryPlaybackCoordinator();
    const events: string[] = [];

    coord.activate("v1", { stop: () => events.push("stop:v1") });
    assert.equal(coord.getActiveId(), "v1");
    assert.equal(coord.getActiveCount(), 1);
    assert.deepEqual(events, []);

    coord.activate("a1", { stop: () => events.push("stop:a1") });
    assert.equal(coord.getActiveId(), "a1");
    assert.equal(coord.getActiveCount(), 1);
    assert.deepEqual(events, ["stop:v1"]);

    coord.activate("v2", { stop: () => events.push("stop:v2") });
    assert.equal(coord.getActiveId(), "v2");
    assert.equal(coord.getActiveCount(), 1);
    assert.deepEqual(events, ["stop:v1", "stop:a1"]);

    coord.stop("v2");
    assert.equal(coord.getActiveId(), null);
    assert.equal(coord.getActiveCount(), 0);
    assert.deepEqual(events, ["stop:v1", "stop:a1", "stop:v2"]);
  });

  test("stopAll disconnects active player on close, view switch, or page leave", () => {
    const coord = createGalleryPlaybackCoordinator();
    let stopped = 0;
    coord.activate("player-1", { stop: () => void stopped++ });
    coord.stopAll();
    assert.equal(stopped, 1);
    assert.equal(coord.getActiveId(), null);
    assert.equal(coord.getActiveCount(), 0);
    // Repeated stopAll is a no-op
    coord.stopAll();
    assert.equal(stopped, 1);
  });
});

describe("galleryMedia: deterministic audio color cards & contrast", () => {
  test("same filename always resolves to identical color card style", () => {
    const names = ["夜曲.mp3", "Midnight Jazz.flac", "01_intro.ogg", "track-99.m4a"];
    for (const n of names) {
      const a = getAudioColorCardStyle(n);
      const b = getAudioColorCardStyle(n);
      assert.deepEqual(a, b);
    }
    // Distinct filenames spread across multiple palette entries
    const ids = new Set(
      Array.from({ length: 40 }, (_, i) => getAudioColorCardStyle(`song-${i}.mp3`).id),
    );
    assert.ok(ids.size >= 8, `expected broad palette spread, got ${ids.size}`);
  });

  test("every audio color card palette entry exceeds WCAG AA/AAA text contrast (>= 6.0:1)", () => {
    for (const p of AUDIO_CARD_PALETTE) {
      const c1 = contrastRatio(p.bg, p.ink);
      const c2 = contrastRatio(p.bgEnd, p.ink);
      const cm = contrastRatio(p.bg, p.inkMuted);
      assert.ok(c1 >= 6.0, `palette ${p.id} bg contrast too low: ${c1.toFixed(2)}`);
      assert.ok(c2 >= 6.0, `palette ${p.id} bgEnd contrast too low: ${c2.toFixed(2)}`);
      assert.ok(cm >= 4.5, `palette ${p.id} muted text contrast too low: ${cm.toFixed(2)}`);
    }
  });

  test("audio no-cover cache prevents redundant thumbnail attempts", () => {
    const url = "/api/g/demo/thumb/no-cover-track.mp3?size=sm";
    assert.equal(isAudioNoCoverCached(url), false);
    assert.equal(shouldAttemptAudioCover({ media_kind: "audio", has_cover: false, thumb_sm_url: url }), false);
    assert.equal(shouldAttemptAudioCover({ media_kind: "audio", has_cover: null, thumb_sm_url: url }), true);
    markAudioNoCover(url);
    assert.equal(isAudioNoCoverCached(url), true);
    assert.equal(shouldAttemptAudioCover({ media_kind: "audio", has_cover: null, thumb_sm_url: url }), false);
  });
});

describe("galleryMedia: form defaults, 115 detection, duration & error probe", () => {
  test("include_videos, include_audio, and allow_download all default to false", () => {
    assert.equal(DEFAULT_GALLERY_FORM_VALUES.include_videos, false);
    assert.equal(DEFAULT_GALLERY_FORM_VALUES.include_audio, false);
    assert.equal(DEFAULT_GALLERY_FORM_VALUES.allow_download, false);
  });

  test("isP115RootPath accurately detects 115 mounts", () => {
    const mounts = [
      { name: "local", path: "/local", mount_kind: "fs" },
      { name: "my115", path: "/my115", mount_kind: "p115" },
      { name: "cloud", path: "/cloud", mount_kind: "115" },
    ];
    assert.equal(isP115RootPath("/my115/Photos/Trip", mounts), true);
    assert.equal(isP115RootPath("/cloud/Music", mounts), true);
    assert.equal(isP115RootPath("/local/Photos", mounts), false);
    assert.equal(isP115RootPath("", mounts), false);
  });

  test("formatDuration formats m:ss and h:mm:ss cleanly", () => {
    assert.equal(formatDuration(null), "");
    assert.equal(formatDuration(0), "");
    assert.equal(formatDuration(-5), "");
    assert.equal(formatDuration(9), "0:09");
    assert.equal(formatDuration(125.4), "2:05");
    assert.equal(formatDuration(3665), "1:01:05");
  });

  test("probeGalleryPlayError classifies 429 rate limits, 401 unlock, and 206 unsupported format", async () => {
    const origFetch = globalThis.fetch;
    try {
      globalThis.fetch = (async () =>
        new Response(JSON.stringify({ error: "当前展厅同时播放人数已达上限，请 5 秒后重试" }), {
          status: 429,
          headers: { "content-type": "application/json", "retry-after": "5" },
        })) as typeof fetch;
      const r429 = await probeGalleryPlayError("/api/g/demo/play/clip.mp4");
      assert.equal(r429.kind, "rate_limited");
      assert.equal(r429.retryAfterSecs, 5);
      assert.match(r429.message, /上限/);

      globalThis.fetch = (async () =>
        new Response(JSON.stringify({ need_password: true }), {
          status: 401,
          headers: { "content-type": "application/json" },
        })) as typeof fetch;
      const r401 = await probeGalleryPlayError("/api/g/demo/play/clip.mp4");
      assert.equal(r401.kind, "auth_required");

      globalThis.fetch = (async () =>
        new Response(new Uint8Array([0]), {
          status: 206,
          headers: { "content-type": "video/mp4" },
        })) as typeof fetch;
      const r206 = await probeGalleryPlayError("/api/g/demo/play/clip.mp4");
      assert.equal(r206.kind, "unsupported");
    } finally {
      globalThis.fetch = origFetch;
    }
  });

  test("rename & design hygiene invariants hold in source files", () => {
    const paletteSrc = readFileSync(`${webRoot}src/components/CommandPalette.tsx`, "utf8");
    assert.match(paletteSrc, /label:\s*"公开展厅"/);
    assert.match(paletteSrc, /相册/);

    const layoutSrc = readFileSync(`${webRoot}src/components/Layout.tsx`, "utf8");
    assert.ok(!layoutSrc.includes("公开相册"), "Layout.tsx must not contain 公开相册");

    const galleriesSrc = readFileSync(`${webRoot}src/pages/Galleries.tsx`, "utf8");
    assert.ok(!galleriesSrc.includes("公开相册"), "Galleries.tsx must not contain 公开相册");

    const modalSrc = readFileSync(`${webRoot}src/components/GalleryFormModal.tsx`, "utf8");
    assert.ok(!modalSrc.includes("公开相册"), "GalleryFormModal.tsx must not contain 公开相册");
    assert.match(modalSrc, /DEFAULT_GALLERY_FORM_VALUES\.include_videos/);
    assert.match(modalSrc, /DEFAULT_GALLERY_FORM_VALUES\.include_audio/);

    const fbSrc = readFileSync(`${webRoot}src/components/FileBrowser.tsx`, "utf8");
    assert.ok(!fbSrc.includes("公开相册"), "FileBrowser.tsx must not contain 公开相册");
    assert.match(fbSrc, /title:\s*"相册"/, "FileBrowser gallery view must keep 相册 label");
  });
});
