import test from "node:test";
import assert from "node:assert/strict";
import {
  AUTO_SCROLL_EDGE_PX,
  AUTO_SCROLL_MAX_DT_MS,
  AUTO_SCROLL_MAX_SPEED,
  AUTO_SCROLL_MIN_SPEED,
  canHoverEnterFolder,
  computeAutoScrollVelocity,
  computeDragFollowerLayout,
  computeDragFollowerPosition,
  computeEffectiveTop,
  computeGalleryTileClickSelection,
  computeGhostPosition,
  computeRowClickSelection,
  computeScrollDelta,
  computeTrashBinSpot,
  getCrumbSegments,
  GHOST_OFFSET_X,
  GHOST_OFFSET_Y,
  invalidDropMessage,
  isSameListQuery,
  isSameOrDescendant,
  LIST_FOLLOWER_MAX_WIDTH,
  mountOf,
  normalizePath,
  parentDirOf,
  resolveNextPage,
  summarizeMoveFailures,
  TRASH_BIN_PAD_BOTTOM,
  TRASH_BIN_PAD_TOP,
  TRASH_BIN_PAD_X,
  validateDropTarget,
  type ScrollBounds,
} from "../src/lib/dragLogic.ts";

test("normalizePath, parentDirOf, and isSameOrDescendant handle root, slashes, and sibling prefixes", () => {
  assert.equal(normalizePath(""), "/");
  assert.equal(normalizePath("/"), "/");
  assert.equal(normalizePath("/local/docs/"), "/local/docs");
  assert.equal(normalizePath("local//docs///sub/"), "/local/docs/sub");

  assert.equal(parentDirOf("/"), "/");
  assert.equal(parentDirOf("/local"), "/");
  assert.equal(parentDirOf("/local/docs"), "/local");
  assert.equal(parentDirOf("/local/docs/file.txt"), "/local/docs");

  assert.equal(isSameOrDescendant("/local/a", "/local/a"), true);
  assert.equal(isSameOrDescendant("/local/a", "/local/a/b/c"), true);
  // sibling with shared prefix must NOT match as descendant
  assert.equal(isSameOrDescendant("/local/a", "/local/ab"), false);
  assert.equal(isSameOrDescendant("/local/a", "/local"), false);
});

test("validateDropTarget rejects virtual root, self, descendant, same directory, and read-only", () => {
  assert.deepEqual(validateDropTarget([], "/local/a"), { valid: false, reason: "empty" });
  assert.deepEqual(validateDropTarget(["/local/a/file.txt"], "/"), {
    valid: false,
    reason: "virtual_root",
  });
  assert.deepEqual(validateDropTarget(["/local/dir"], "/local/dir"), {
    valid: false,
    reason: "self_or_descendant",
  });
  assert.deepEqual(validateDropTarget(["/local/dir"], "/local/dir/child/deep"), {
    valid: false,
    reason: "self_or_descendant",
  });
  assert.deepEqual(validateDropTarget(["/local/dir", "/local/file.txt"], "/local/dir/sub"), {
    valid: false,
    reason: "self_or_descendant",
  });
  assert.deepEqual(validateDropTarget(["/local/a/f1.txt", "/local/a/f2.txt"], "/local/a"), {
    valid: false,
    reason: "same_dir",
  });
  assert.deepEqual(
    validateDropTarget(["/local/a/f1.txt"], "/local/ro", { readOnly: true }),
    { valid: false, reason: "read_only" },
  );
});

test("validateDropTarget accepts valid ancestor, sibling, and deeper folders", () => {
  // Move up to parent mount via breadcrumb
  assert.deepEqual(validateDropTarget(["/local/a/b/doc.md"], "/local"), {
    valid: true,
    movablePaths: ["/local/a/b/doc.md"],
  });
  // Move up one level via breadcrumb
  assert.deepEqual(validateDropTarget(["/local/a/b/doc.md"], "/local/a"), {
    valid: true,
    movablePaths: ["/local/a/b/doc.md"],
  });
  // Sibling with similar prefix is valid
  assert.deepEqual(validateDropTarget(["/local/dir"], "/local/dir2"), {
    valid: true,
    movablePaths: ["/local/dir"],
  });
  // Multi-select move into deeper folder after hover-enter
  assert.deepEqual(
    validateDropTarget(["/local/f1.txt", "/local/f2.txt"], "/local/sub1/sub2"),
    {
      valid: true,
      movablePaths: ["/local/f1.txt", "/local/f2.txt"],
    },
  );
});

test("canHoverEnterFolder prevents entering dragged folder, descendants, root, or read-only", () => {
  assert.equal(canHoverEnterFolder(["/local/a"], "/local/a"), false);
  assert.equal(canHoverEnterFolder(["/local/a"], "/local/a/sub"), false);
  assert.equal(canHoverEnterFolder(["/local/a"], "/"), false);
  assert.equal(canHoverEnterFolder(["/local/a"], "/local/ro", { readOnly: true }), false);
  assert.equal(canHoverEnterFolder(["/local/a"], "/local/b"), true);
  assert.equal(canHoverEnterFolder(["/local/a/file.txt"], "/local/a/sub"), true);
});

test("getCrumbSegments marks virtual root and builds cumulative paths", () => {
  assert.deepEqual(getCrumbSegments("/"), [
    { label: "全部", path: "/", isVirtualRoot: true, isCurrent: true },
  ]);
  assert.deepEqual(getCrumbSegments("/local/work/2026"), [
    { label: "全部", path: "/", isVirtualRoot: true, isCurrent: false },
    { label: "local", path: "/local", isVirtualRoot: false, isCurrent: false },
    { label: "work", path: "/local/work", isVirtualRoot: false, isCurrent: false },
    { label: "2026", path: "/local/work/2026", isVirtualRoot: false, isCurrent: true },
  ]);
});

test("computeEffectiveTop deducts sticky tab strip and toolbar height", () => {
  assert.equal(computeEffectiveTop({ top: 56 }), 56);
  assert.equal(computeEffectiveTop({ top: 56, stickyBottom: 148 }), 148);
  assert.equal(computeEffectiveTop({ top: 56, stickyBottom: 40 }), 56);
});

test("computeAutoScrollVelocity accelerates closer to edges and stops outside or at boundaries", () => {
  const bounds: ScrollBounds = {
    top: 56,
    stickyBottom: 150,
    bottom: 900,
    left: 256,
    right: 1440,
    scrollTop: 400,
    scrollHeight: 2400,
    clientHeight: 844,
  };

  // Middle of viewport: zero velocity
  assert.equal(computeAutoScrollVelocity(600, 500, bounds), 0);

  // Above sticky toolbar (e.g. hovering breadcrumbs): zero velocity
  assert.equal(computeAutoScrollVelocity(600, 120, bounds), 0);

  // Below container / outside window: zero velocity
  assert.equal(computeAutoScrollVelocity(600, 905, bounds), 0);

  // Outside horizontal bounds (over sidebar): zero velocity
  assert.equal(computeAutoScrollVelocity(120, 880, bounds), 0);

  // Top edge zone: just below stickyBottom (150) vs further inside (150 + 60)
  const vTopNear = computeAutoScrollVelocity(600, 152, bounds);
  const vTopMid = computeAutoScrollVelocity(600, 150 + AUTO_SCROLL_EDGE_PX / 2, bounds);
  const vTopOuter = computeAutoScrollVelocity(600, 150 + AUTO_SCROLL_EDGE_PX - 1, bounds);
  assert.ok(vTopNear < vTopMid && vTopMid < vTopOuter && vTopOuter < 0);
  assert.ok(Math.abs(vTopNear) <= AUTO_SCROLL_MAX_SPEED);
  assert.ok(Math.abs(vTopOuter) >= AUTO_SCROLL_MIN_SPEED);

  // Bottom edge zone: closer to bottom is faster positive velocity
  const vBotOuter = computeAutoScrollVelocity(600, 900 - AUTO_SCROLL_EDGE_PX + 1, bounds);
  const vBotMid = computeAutoScrollVelocity(600, 900 - AUTO_SCROLL_EDGE_PX / 2, bounds);
  const vBotNear = computeAutoScrollVelocity(600, 898, bounds);
  assert.ok(vBotOuter > 0 && vBotMid > vBotOuter && vBotNear > vBotMid);
  assert.ok(vBotNear <= AUTO_SCROLL_MAX_SPEED);

  // At top boundary: no upward scroll, downward still works
  const atTop: ScrollBounds = { ...bounds, scrollTop: 0 };
  assert.equal(computeAutoScrollVelocity(600, 155, atTop), 0);
  assert.ok(computeAutoScrollVelocity(600, 890, atTop) > 0);

  // At bottom boundary: no downward scroll, upward still works
  const atBottom: ScrollBounds = { ...bounds, scrollTop: 2400 - 844 };
  assert.equal(computeAutoScrollVelocity(600, 895, atBottom), 0);
  assert.ok(computeAutoScrollVelocity(600, 155, atBottom) < 0);

  // Non-scrollable content: always 0
  const shortContent: ScrollBounds = { ...bounds, scrollTop: 0, scrollHeight: 500 };
  assert.equal(computeAutoScrollVelocity(600, 895, shortContent), 0);
});

test("computeAutoScrollVelocity gracefully handles short viewports without overlapping zones", () => {
  const shortViewport: ScrollBounds = {
    top: 0,
    stickyBottom: 100,
    bottom: 200, // visible height = 100 (< 2 * 80)
    left: 0,
    right: 800,
    scrollTop: 200,
    scrollHeight: 1000,
    clientHeight: 200,
  };
  assert.ok(computeAutoScrollVelocity(400, 110, shortViewport) < 0);
  assert.ok(computeAutoScrollVelocity(400, 190, shortViewport) > 0);
});

test("computeScrollDelta scales linearly with dt and caps huge frame spikes", () => {
  assert.equal(computeScrollDelta(0, 16), 0);
  assert.equal(computeScrollDelta(500, 0), 0);
  assert.equal(computeScrollDelta(500, 20), 10);
  assert.equal(computeScrollDelta(-600, 10), -6);
  // Clamped at AUTO_SCROLL_MAX_DT_MS
  assert.equal(computeScrollDelta(1000, 500), (1000 * AUTO_SCROLL_MAX_DT_MS) / 1000);
});

test("computeGhostPosition keeps constant pointer offset and clamps near viewport edges", () => {
  const points = [
    [100, 200],
    [101, 200],
    [99, 200],
    [450, 120],
    [450, 120],
    [12, 700],
  ] as const;
  const vp = { width: 1440, height: 900, cardWidth: 220, cardHeight: 48 };
  for (const [px, py] of points) {
    const pos = computeGhostPosition(px, py, GHOST_OFFSET_X, GHOST_OFFSET_Y, vp);
    assert.equal(pos.x - px, GHOST_OFFSET_X);
    assert.equal(pos.y - py, GHOST_OFFSET_Y);
  }
  // Near far-right edge (e.g. Pager Next button): stays inside viewport cleanly
  const clampedRight = computeGhostPosition(1390, 860, GHOST_OFFSET_X, GHOST_OFFSET_Y, vp);
  assert.equal(clampedRight.x, 1440 - 220 - 8);
  assert.equal(clampedRight.y, 900 - 48 - 8);
});

test("computeDragFollowerLayout preserves exact grab offset for cards/rows and keeps pointer inside wide capped rows", () => {
  // Grid card: exact dimensions and exact grab point
  const gridLayout = computeDragFollowerLayout({
    elemRect: { left: 320, top: 240, width: 210, height: 248 },
    downX: 410,
    downY: 315,
  });
  assert.deepEqual(gridLayout, {
    width: 210,
    height: 248,
    grabOffsetX: 90,
    grabOffsetY: 75,
  });

  // Wide list row grabbed on filename (within maxWidth): width capped, grab offset exact
  const listLeft = computeDragFollowerLayout({
    elemRect: { left: 290, top: 300, width: 1080, height: 52 },
    downX: 440,
    downY: 324,
    maxWidth: LIST_FOLLOWER_MAX_WIDTH,
  });
  assert.equal(listLeft.width, LIST_FOLLOWER_MAX_WIDTH);
  assert.equal(listLeft.height, 52);
  assert.equal(listLeft.grabOffsetX, 150);
  assert.equal(listLeft.grabOffsetY, 24);

  // Wide list row grabbed near far right: width capped and pointer still lands inside follower
  const listRight = computeDragFollowerLayout({
    elemRect: { left: 290, top: 300, width: 1080, height: 52 },
    downX: 1220,
    downY: 324,
    maxWidth: LIST_FOLLOWER_MAX_WIDTH,
  });
  assert.equal(listRight.width, LIST_FOLLOWER_MAX_WIDTH);
  assert.ok(listRight.grabOffsetX >= 0 && listRight.grabOffsetX <= listRight.width);
  assert.equal(listRight.grabOffsetX, LIST_FOLLOWER_MAX_WIDTH - 24);
  assert.equal(listRight.grabOffsetY, 24);
});

test("computeDragFollowerPosition maintains exact zero-drift pointer offset across continuous motion", () => {
  const layout = computeDragFollowerLayout({
    elemRect: { left: 300, top: 200, width: 220, height: 260 },
    downX: 385,
    downY: 264,
  });
  const path = [
    [392, 264],
    [450, 290],
    [612, 410],
    [1380, 820],
    [15, 25],
    [720, 500],
  ] as const;
  for (const [px, py] of path) {
    const pos = computeDragFollowerPosition(px, py, layout.grabOffsetX, layout.grabOffsetY);
    assert.equal(px - pos.x, layout.grabOffsetX);
    assert.equal(py - pos.y, layout.grabOffsetY);
  }
});

test("computeTrashBinSpot keeps bin and right-side delete label inside viewport across window widths", () => {
  for (const [vw, vh] of [
    [1440, 900],
    [1024, 768],
    [768, 700],
    [390, 844],
  ] as const) {
    // Full-width list row extending near right edge
    const spot = computeTrashBinSpot({ right: vw - 24, top: vh - 40, height: 52 }, vw, vh);
    assert.ok(spot.x <= vw - TRASH_BIN_PAD_X, `x=${spot.x} must leave right pad ${TRASH_BIN_PAD_X} at vw=${vw}`);
    assert.ok(spot.x >= TRASH_BIN_PAD_X, `x=${spot.x} must leave left pad ${TRASH_BIN_PAD_X} at vw=${vw}`);
    assert.ok(spot.y >= TRASH_BIN_PAD_TOP, `y=${spot.y} must leave top pad at vh=${vh}`);
    assert.ok(spot.y <= vh - TRASH_BIN_PAD_BOTTOM, `y=${spot.y} must leave bottom pad at vh=${vh}`);
  }
});

test("resolveNextPage handles prev, next, numbered pages, and bounds", () => {
  assert.equal(resolveNextPage("prev", 1, 3), null);
  assert.equal(resolveNextPage("prev", 2, 3), 1);
  assert.equal(resolveNextPage("next", 1, 3), 2);
  assert.equal(resolveNextPage("next", 2, 3), 3);
  assert.equal(resolveNextPage("next", 3, 3), null);
  assert.equal(resolveNextPage("3", 1, 3), 3);
  assert.equal(resolveNextPage("2", 2, 3), null);
  assert.equal(resolveNextPage("5", 1, 3), null);
  assert.equal(resolveNextPage("next", 1, 1), null);
});

test("invalidDropMessage returns clear localized guidance", () => {
  assert.match(invalidDropMessage("virtual_root"), /全部/);
  assert.match(invalidDropMessage("read_only", "只读盘"), /只读/);
  assert.match(invalidDropMessage("self_or_descendant"), /自身/);
  assert.match(invalidDropMessage("same_dir"), /当前目录/);
});

test("mountOf extracts first path segment and summarizeMoveFailures groups by reason", () => {
  assert.equal(mountOf("/"), "");
  assert.equal(mountOf("/local"), "local");
  assert.equal(mountOf("/p115/docs/a.pdf"), "p115");

  const groups = summarizeMoveFailures([
    { name: "a.txt", error: "没有写入权限" },
    { name: "b.txt", error: "文件已存在" },
    { name: "c.txt", error: "没有写入权限" },
  ]);
  assert.deepEqual(groups, [
    { reason: "没有写入权限", count: 2, names: ["a.txt", "c.txt"] },
    { reason: "文件已存在", count: 1, names: ["b.txt"] },
  ]);
});

test("computeRowClickSelection supports desktop whole-card toggle when selecting, Shift range, Ctrl/Cmd, and touch", () => {
  const paths = ["/local/a", "/local/b", "/local/c", "/local/d"];

  // Desktop: empty selection -> single click selects clicked item
  const r1 = computeRowClickSelection({
    sel: new Set(),
    anchor: -1,
    listPaths: paths,
    clickedPath: "/local/a",
    clickedIdx: 0,
    shiftKey: false,
    metaOrCtrlKey: false,
    isCoarsePointer: false,
  });
  assert.equal(r1.action, "select");
  assert.deepEqual([...r1.sel], ["/local/a"]);
  assert.equal(r1.anchor, 0);

  // Desktop: already selecting -> plain click on another item adds it!
  const r2 = computeRowClickSelection({
    sel: new Set(["/local/a"]),
    anchor: 0,
    listPaths: paths,
    clickedPath: "/local/c",
    clickedIdx: 2,
    shiftKey: false,
    metaOrCtrlKey: false,
    isCoarsePointer: false,
  });
  assert.equal(r2.action, "select");
  assert.deepEqual([...r2.sel], ["/local/a", "/local/c"]);
  assert.equal(r2.anchor, 2);

  // Desktop: clicking an already selected item in selection mode deselects it!
  const r3 = computeRowClickSelection({
    sel: new Set(["/local/a", "/local/c"]),
    anchor: 2,
    listPaths: paths,
    clickedPath: "/local/a",
    clickedIdx: 0,
    shiftKey: false,
    metaOrCtrlKey: false,
    isCoarsePointer: false,
  });
  assert.equal(r3.action, "select");
  assert.deepEqual([...r3.sel], ["/local/c"]);

  // Shift range selection unchanged
  const rShift = computeRowClickSelection({
    sel: new Set(["/local/a"]),
    anchor: 0,
    listPaths: paths,
    clickedPath: "/local/c",
    clickedIdx: 2,
    shiftKey: true,
    metaOrCtrlKey: false,
    isCoarsePointer: false,
  });
  assert.equal(rShift.action, "select");
  assert.deepEqual([...rShift.sel], ["/local/a", "/local/b", "/local/c"]);

  // Coarse pointer (touch): empty selection -> tap opens
  const rTouch = computeRowClickSelection({
    sel: new Set(),
    anchor: -1,
    listPaths: paths,
    clickedPath: "/local/a",
    clickedIdx: 0,
    shiftKey: false,
    metaOrCtrlKey: false,
    isCoarsePointer: true,
  });
  assert.deepEqual(rTouch, { action: "open" });
});

test("computeGalleryTileClickSelection keeps plain click expanding even when items are selected, and only selects with modifier keys", () => {
  const paths = ["/local/p1.png", "/local/p2.png", "/local/p3.png", "/local/p4.png"];

  // Already selected (e.g. after cancelled drag or right-click menu): plain click still expands!
  const plainWithSelection = computeGalleryTileClickSelection({
    sel: new Set(["/local/p1.png"]),
    anchor: -1,
    listPaths: paths,
    clickedPath: "/local/p2.png",
    clickedIdx: 1,
    shiftKey: false,
    metaOrCtrlKey: false,
  });
  assert.deepEqual(plainWithSelection, { action: "expand" });

  // Plain click with multiple items selected: still expands!
  const plainWithMulti = computeGalleryTileClickSelection({
    sel: new Set(["/local/p1.png", "/local/p3.png"]),
    anchor: 2,
    listPaths: paths,
    clickedPath: "/local/p2.png",
    clickedIdx: 1,
    shiftKey: false,
    metaOrCtrlKey: false,
  });
  assert.deepEqual(plainWithMulti, { action: "expand" });

  // Ctrl/Cmd click toggles item in/out of selection
  const ctrlAdd = computeGalleryTileClickSelection({
    sel: new Set(["/local/p1.png"]),
    anchor: 0,
    listPaths: paths,
    clickedPath: "/local/p3.png",
    clickedIdx: 2,
    shiftKey: false,
    metaOrCtrlKey: true,
  });
  assert.equal(ctrlAdd.action, "select");
  assert.deepEqual([...ctrlAdd.sel], ["/local/p1.png", "/local/p3.png"]);
  assert.equal(ctrlAdd.anchor, 2);

  // Shift click selects range even when anchor was unset (single item selected via drag/context menu)
  const shiftFromSingle = computeGalleryTileClickSelection({
    sel: new Set(["/local/p1.png"]),
    anchor: -1,
    listPaths: paths,
    clickedPath: "/local/p3.png",
    clickedIdx: 2,
    shiftKey: true,
    metaOrCtrlKey: false,
  });
  assert.equal(shiftFromSingle.action, "select");
  assert.deepEqual([...shiftFromSingle.sel], ["/local/p1.png", "/local/p2.png", "/local/p3.png"]);
  assert.equal(shiftFromSingle.anchor, 0);
});

test("isSameListQuery detects changes in path, page, perPage, sortBy, sortDesc, and view", () => {
  const base = { path: "/local/BigDir", page: 1, perPage: 60, sortBy: "name", sortDesc: false, view: "list" };
  assert.equal(isSameListQuery(base, { ...base }), true);
  assert.equal(isSameListQuery(base, { ...base, page: 2 }), false);
  assert.equal(isSameListQuery(base, { ...base, path: "/local/Other" }), false);
  assert.equal(isSameListQuery(base, { ...base, perPage: 30 }), false);
  assert.equal(isSameListQuery(base, { ...base, sortBy: "size" }), false);
  assert.equal(isSameListQuery(base, { ...base, sortDesc: true }), false);
  assert.equal(isSameListQuery(base, { ...base, view: "gallery" }), false);
  assert.equal(isSameListQuery({ ...base, view: "gallery" }, { ...base, view: "list" }), false);
  assert.equal(isSameListQuery(base, { ...base, view: "grid" }), false);
  assert.equal(isSameListQuery({ ...base, view: "gallery" }, { ...base, view: "gallery" }), true);
});
