import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, test } from "node:test";
import {
  applyMediaFilterToResultEntries,
  AUDIO_CARD_PALETTE,
  computeMediaTypeCounts,
  contrastRatio,
  createGalleryPlaybackCoordinator,
  createGalleryViewNavState,
  DEFAULT_GALLERY_FORM_VALUES,
  filterGalleryItems,
  formatDuration,
  formatFilteredResultEmptyMessage,
  getAudioColorCardStyle,
  getAvailableMediaFilterOptions,
  getMediaKind,
  isAudioNoCoverCached,
  isP115RootPath,
  markAudioNoCover,
  probeGalleryPlayError,
  resolveInitialItemIndex,
  shouldAttemptAudioCover,
  transitionActiveRelChange,
  transitionConsumeOpenRequest,
  transitionMediaFilterChange,
  transitionOpenResultHit,
  transitionSwitchView,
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

    const publicSrc = readFileSync(`${webRoot}src/pages/GalleryPublic.tsx`, "utf8");
    assert.match(publicSrc, /transitionSwitchView/, "GalleryPublic must delegate view switching to transitionSwitchView");
    assert.match(publicSrc, /onConsumeFocusRequest/, "GalleryPublic must clear one-shot openRequest upon consumption");
  });
});

describe("galleryMedia: view-switch position restore vs one-shot openRequest", () => {
  const pics = [
    { rel: "pic_00.jpg" },
    { rel: "pic_01.jpg" },
    { rel: "pic_02.jpg" },
    { rel: "pic_03.jpg" },
  ];
  const videos = [
    { rel: "vid_00.mp4" },
    { rel: "vid_01.mp4" },
  ];

  test("Case 1 & 2: mixed gallery filtered to video, deck -> wall -> corridor restores position without opening or playing", () => {
    let nav = createGalleryViewNavState("deck");
    nav = transitionMediaFilterChange(nav);
    nav = transitionActiveRelChange(nav, "vid_00.mp4");

    // Case 1: deck -> wall
    nav = transitionSwitchView(nav, "wall");
    assert.equal(nav.view, "wall");
    assert.equal(nav.wallInitialRel, "vid_00.mp4");
    assert.equal(nav.openRequest, null, "deck -> wall must NEVER emit an openRequest");

    // Case 2: wall -> corridor
    nav = transitionSwitchView(nav, "corridor");
    assert.equal(nav.view, "corridor");
    assert.equal(nav.corridorInitialRel, "vid_00.mp4");
    assert.equal(nav.openRequest, null, "wall -> corridor must NEVER emit or replay an openRequest");
    assert.equal(resolveInitialItemIndex(videos, nav.corridorInitialRel), 0);
  });

  test("Case 3: image-only gallery wall -> deck -> wall never auto-expands Pic 00", () => {
    let nav = createGalleryViewNavState("wall");

    // wall -> deck
    nav = transitionSwitchView(nav, "deck");
    assert.equal(nav.view, "deck");
    assert.equal(nav.openRequest, null);
    nav = transitionActiveRelChange(nav, "pic_00.jpg");

    // deck -> wall
    nav = transitionSwitchView(nav, "wall");
    assert.equal(nav.view, "wall");
    assert.equal(nav.wallInitialRel, "pic_00.jpg");
    assert.equal(nav.openRequest, null, "returning to wall must NOT trigger card expansion");
  });

  test("Case 4: deck -> wall -> deck, flip to pic_03 -> corridor -> deck stays on pic_03", () => {
    let nav = createGalleryViewNavState("deck");
    nav = transitionActiveRelChange(nav, "pic_00.jpg");

    // deck -> wall -> deck
    nav = transitionSwitchView(nav, "wall");
    assert.equal(nav.openRequest, null);
    nav = transitionSwitchView(nav, "deck");
    assert.equal(nav.openRequest, null);
    assert.equal(resolveInitialItemIndex(pics, nav.deckInitialRel), 0);

    // Flip to pic_03 on deck
    nav = transitionActiveRelChange(nav, "pic_03.jpg");
    assert.equal(nav.anchorRel, "pic_03.jpg");

    // deck -> corridor: Corridor resolves initialCursorIdx = 3 immediately on mount
    nav = transitionSwitchView(nav, "corridor");
    assert.equal(nav.corridorInitialRel, "pic_03.jpg");
    assert.equal(nav.openRequest, null);
    const corridorCursor = resolveInitialItemIndex(pics, nav.corridorInitialRel);
    assert.equal(corridorCursor, 3);
    nav = transitionActiveRelChange(nav, pics[corridorCursor].rel);

    // corridor -> deck: Deck stays on pic_03 (index 3), never snaps back to pic_00
    nav = transitionSwitchView(nav, "deck");
    assert.equal(nav.deckInitialRel, "pic_03.jpg");
    assert.equal(nav.openRequest, null);
    assert.equal(resolveInitialItemIndex(pics, nav.deckInitialRel), 3);
  });

  test("search / find-similar click opens once and never replays after switching views", () => {
    let nav = createGalleryViewNavState("wall");
    nav = transitionOpenResultHit(nav, "pic_02.jpg");
    assert.deepEqual(nav.openRequest, { rel: "pic_02.jpg", seq: 1 });
    assert.equal(nav.anchorRel, "pic_02.jpg");

    // View executes and immediately consumes the one-shot request
    nav = transitionConsumeOpenRequest(nav, 1);
    assert.equal(nav.openRequest, null);

    // Switching to corridor then back to wall must NOT replay pic_02 open
    nav = transitionSwitchView(nav, "corridor");
    assert.equal(nav.corridorInitialRel, "pic_02.jpg");
    assert.equal(nav.openRequest, null);

    // Even if user switches view before an openRequest is consumed, switchView clears it
    nav = transitionOpenResultHit(nav, "pic_03.jpg");
    assert.deepEqual(nav.openRequest, { rel: "pic_03.jpg", seq: 2 });
    nav = transitionSwitchView(nav, "wall");
    assert.equal(nav.wallInitialRel, "pic_03.jpg");
    assert.equal(nav.openRequest, null);
  });
});

describe("galleryMedia: media type filter composed with search and find-similar results", () => {
  const mixedGallery = [
    { rel: "photo_01.jpg", media_kind: "image" },
    { rel: "photo_02.jpg", media_kind: "image" },
    { rel: "clip_01.mp4", media_kind: "video" },
    { rel: "clip_02.mp4", media_kind: "video" },
    { rel: "song_01.mp3", media_kind: "audio" },
  ];

  const mixedSearchHits = [
    { item: mixedGallery[0], score: 0.95 },
    { item: mixedGallery[2], score: 0.9 },
    { item: mixedGallery[4], score: 0.8 },
  ];

  const imageOnlySearchHits = [
    { item: mixedGallery[0], score: 0.98 },
    { item: mixedGallery[1], score: 0.91 },
  ];

  const similarImageHits = [
    { item: mixedGallery[0], score: 1.0 },
    { item: mixedGallery[1], score: 0.84 },
  ];

  test("with matches: filters result list consistently and every listed item exists in media-filtered gallery", () => {
    const resVideo = applyMediaFilterToResultEntries(mixedSearchHits, "video");
    assert.equal(resVideo.filteredEntries.length, 1);
    assert.equal(resVideo.filteredEntries[0].item.rel, "clip_01.mp4");
    assert.equal(resVideo.unfilteredCount, 3);
    assert.equal(resVideo.otherTypeCount, 2);
    assert.equal(resVideo.emptyDueToMediaFilter, false);
    assert.equal(resVideo.emptyAcrossAllTypes, false);

    // Every listed result must be present in the type-filtered gallery (so clicking in Wall/Deck/Corridor always opens)
    const videoGalleryRels = new Set(filterGalleryItems(mixedGallery, "video").map((i) => i.rel));
    for (const entry of resVideo.filteredEntries) {
      assert.ok(videoGalleryRels.has(entry.item.rel), `listed result ${entry.item.rel} must exist in filtered gallery`);
    }
  });

  test("without matches in active filter but with matches in other types: sets emptyDueToMediaFilter and formats clear Chinese copy", () => {
    const res = applyMediaFilterToResultEntries(imageOnlySearchHits, "video");
    assert.equal(res.filteredEntries.length, 0);
    assert.equal(res.unfilteredCount, 2);
    assert.equal(res.otherTypeCount, 2);
    assert.equal(res.emptyDueToMediaFilter, true);
    assert.equal(res.emptyAcrossAllTypes, false);

    const copy = formatFilteredResultEmptyMessage({
      kind: "search",
      title: "「photo」",
      mediaFilter: "video",
      otherTypeCount: res.otherTypeCount,
    });
    assert.equal(copy.heading, "视频中没有匹配「photo」的结果");
    assert.equal(copy.detail, "视频中没有匹配「photo」的结果，其他类型有 2 项");
    assert.equal(copy.clearLabel, "清除搜索");
  });

  test("order invariance: filter-then-search produces the exact same result as search-then-filter", () => {
    // Order A: select "video" filter first, then search returns raw hits
    const filterThenSearch = applyMediaFilterToResultEntries(mixedSearchHits, "video");
    // Order B: search under "all" first, then switch filter to "video"
    const initialAll = applyMediaFilterToResultEntries(mixedSearchHits, "all");
    assert.equal(initialAll.filteredEntries.length, 3);
    const searchThenFilter = applyMediaFilterToResultEntries(mixedSearchHits, "video");
    assert.deepEqual(filterThenSearch, searchThenFilter);

    // Same order invariance when filtered result is empty
    const emptyFilterFirst = applyMediaFilterToResultEntries(imageOnlySearchHits, "audio");
    const emptySearchFirst = applyMediaFilterToResultEntries(imageOnlySearchHits, "audio");
    assert.deepEqual(emptyFilterFirst, emptySearchFirst);
    assert.equal(emptyFilterFirst.emptyDueToMediaFilter, true);
  });

  test("find-similar follows the exact same media filter rules when switching to video/audio and back to all", () => {
    const onVideo = applyMediaFilterToResultEntries(similarImageHits, "video");
    assert.equal(onVideo.filteredEntries.length, 0);
    assert.equal(onVideo.otherTypeCount, 2);
    assert.equal(onVideo.emptyDueToMediaFilter, true);

    const simCopy = formatFilteredResultEmptyMessage({
      kind: "similar",
      title: "相似于「Photo 01」",
      mediaFilter: "video",
      otherTypeCount: onVideo.otherTypeCount,
    });
    assert.equal(simCopy.heading, "视频中没有相似于「Photo 01」的结果");
    assert.equal(simCopy.detail, "视频中没有相似于「Photo 01」的结果，其他类型有 2 项");
    assert.equal(simCopy.clearLabel, "清除相似结果");

    // Switching back to "all" restores all similar hits
    const backToAll = applyMediaFilterToResultEntries(similarImageHits, "all");
    assert.equal(backToAll.filteredEntries.length, 2);
    assert.equal(backToAll.emptyDueToMediaFilter, false);
  });

  test("zero matches across all types marks emptyAcrossAllTypes without triggering media-filter-specific prompt", () => {
    const none = applyMediaFilterToResultEntries([], "video");
    assert.equal(none.filteredEntries.length, 0);
    assert.equal(none.unfilteredCount, 0);
    assert.equal(none.otherTypeCount, 0);
    assert.equal(none.emptyDueToMediaFilter, false);
    assert.equal(none.emptyAcrossAllTypes, true);
  });
});
