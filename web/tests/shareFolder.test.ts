import { describe, it } from "node:test";
import assert from "node:assert/strict";
import {
  addShareFolderItems,
  computeShareFolderSpot,
  findDuplicateNames,
  formatDuplicateNamesMessage,
  removeShareFolderItem,
  SHARE_FOLDER_MIN_PAIR_DIST,
  SHARE_FOLDER_PAD_BOTTOM,
  SHARE_FOLDER_PAD_TOP,
  SHARE_FOLDER_PAD_X,
  syncShareFolderOnDelete,
  syncShareFolderOnMove,
  syncShareFolderOnRename,
  type ShareFolderItem,
} from "../src/lib/shareFolderLogic.ts";
import { computeTrashBinSpot } from "../src/lib/dragLogic.ts";

const item = (path: string, is_dir = false, size = 100): ShareFolderItem => ({
  path,
  name: path.split("/").filter(Boolean).pop() ?? "",
  is_dir,
  size: is_dir ? 0 : size,
});

describe("shareFolder deduplication", () => {
  it("adds unique items and skips duplicate paths (including unnormalized slashes)", () => {
    const r1 = addShareFolderItems([], [item("/local/a/one.txt"), item("/local/a/two.txt")]);
    assert.equal(r1.next.length, 2);
    assert.equal(r1.added.length, 2);
    assert.equal(r1.skipped.length, 0);

    const r2 = addShareFolderItems(r1.next, [
      item("/local/a/one.txt"),
      item("/local/a//two.txt/"),
      item("/local/b/three.txt"),
    ]);
    assert.deepEqual(
      r2.next.map((x) => x.path),
      ["/local/a/one.txt", "/local/a/two.txt", "/local/b/three.txt"],
    );
    assert.deepEqual(
      r2.added.map((x) => x.path),
      ["/local/b/three.txt"],
    );
    assert.deepEqual(
      r2.skipped.map((x) => x.path),
      ["/local/a/one.txt", "/local/a/two.txt"],
    );
  });

  it("deduplicates within the same incoming batch", () => {
    const r = addShareFolderItems([], [item("/local/a/x.txt"), item("/local/a/x.txt")]);
    assert.equal(r.next.length, 1);
    assert.equal(r.added.length, 1);
    assert.equal(r.skipped.length, 1);
  });

  it("removes an item cleanly by path", () => {
    const list = [item("/local/a/1.txt"), item("/local/b/2.txt")];
    const next = removeShareFolderItem(list, "/local/a/1.txt");
    assert.deepEqual(
      next.map((x) => x.path),
      ["/local/b/2.txt"],
    );
  });
});

describe("shareFolder duplicate basename check", () => {
  it("returns empty when all basenames are distinct", () => {
    const dups = findDuplicateNames([
      item("/local/a/report.pdf"),
      item("/local/b/slides.pdf"),
      item("/local/c/photos", true),
    ]);
    assert.equal(dups.length, 0);
    assert.equal(formatDuplicateNamesMessage(dups), "");
  });

  it("detects duplicate filenames across different folders and formats a Chinese message naming them", () => {
    const dups = findDuplicateNames([
      item("/local/a/report.pdf"),
      item("/local/b/notes.txt"),
      item("/local/c/report.pdf"),
      item("/local/d/notes.txt"),
      item("/local/e/report.pdf"),
    ]);
    assert.deepEqual(dups, [
      {
        name: "report.pdf",
        paths: ["/local/a/report.pdf", "/local/c/report.pdf", "/local/e/report.pdf"],
      },
      {
        name: "notes.txt",
        paths: ["/local/b/notes.txt", "/local/d/notes.txt"],
      },
    ]);
    const msg = formatDuplicateNamesMessage(dups);
    assert.ok(msg.includes("report.pdf"));
    assert.ok(msg.includes("notes.txt"));
    assert.ok(msg.includes("/local/a/report.pdf"));
    assert.ok(msg.includes("/local/c/report.pdf"));
  });
});

describe("shareFolder mutation synchronization", () => {
  it("removes directly deleted items and descendants of deleted folders", () => {
    const list = [
      item("/local/dir/a.txt"),
      item("/local/dir/sub/b.txt"),
      item("/local/dir2/c.txt"),
      item("/local/keep.txt"),
    ];
    const next = syncShareFolderOnDelete(list, ["/local/dir"]);
    assert.deepEqual(
      next.map((x) => x.path),
      ["/local/dir2/c.txt", "/local/keep.txt"],
    );
  });

  it("updates paths on direct move and ancestor folder move without touching sibling prefixes", () => {
    const list = [
      item("/local/src/a.txt"),
      item("/local/src/sub/b.txt"),
      item("/local/src2/c.txt"),
    ];
    const movedDir = syncShareFolderOnMove(list, "/local/src", "/local/dst/src");
    assert.deepEqual(
      movedDir.map((x) => [x.path, x.name]),
      [
        ["/local/dst/src/a.txt", "a.txt"],
        ["/local/dst/src/sub/b.txt", "b.txt"],
        ["/local/src2/c.txt", "c.txt"],
      ],
    );

    const movedFile = syncShareFolderOnMove(movedDir, "/local/src2/c.txt", "/local/archive/c.txt");
    assert.equal(movedFile[2].path, "/local/archive/c.txt");
    assert.equal(movedFile[2].name, "c.txt");
  });

  it("updates item and descendant paths on rename", () => {
    const list = [
      item("/local/docs/old.md"),
      item("/local/proj/readme.md"),
    ];
    const r1 = syncShareFolderOnRename(list, "/local/docs/old.md", "new.md");
    assert.equal(r1[0].path, "/local/docs/new.md");
    assert.equal(r1[0].name, "new.md");

    const r2 = syncShareFolderOnRename(r1, "/local/proj", "project-v2");
    assert.equal(r2[1].path, "/local/project-v2/readme.md");
    assert.equal(r2[1].name, "readme.md");
  });
});

describe("computeShareFolderSpot", () => {
  it("places share folder to the left of the grabbed card on wide desktop", () => {
    const home = { left: 420, right: 620, top: 240, bottom: 420, width: 200, height: 180 };
    const trash = computeTrashBinSpot(home, 1440, 900);
    const spot = computeShareFolderSpot(home, trash, 1440, 900);
    assert.equal(spot.side, "left");
    assert.ok(spot.x < home.left);
    assert.ok(spot.x >= SHARE_FOLDER_PAD_X);
    assert.ok(Math.hypot(spot.x - trash.x, spot.y - trash.y) >= SHARE_FOLDER_MIN_PAIR_DIST);
  });

  it("auto-adjusts above/below when grabbed item is near the left edge of the window", () => {
    const home = { left: 16, right: 260, top: 240, bottom: 320, width: 244, height: 80 };
    const trash = computeTrashBinSpot(home, 1024, 768);
    const spot = computeShareFolderSpot(home, trash, 1024, 768);
    assert.notEqual(spot.side, "left");
    assert.ok(spot.x >= SHARE_FOLDER_PAD_X && spot.x <= 1024 - SHARE_FOLDER_PAD_X);
    assert.ok(spot.y >= SHARE_FOLDER_PAD_TOP && spot.y <= 768 - SHARE_FOLDER_PAD_BOTTOM);
    assert.ok(Math.hypot(spot.x - trash.x, spot.y - trash.y) >= SHARE_FOLDER_MIN_PAIR_DIST);
  });

  it("never overlaps trash bin or bottom toolbar on narrow windows", () => {
    const home = { left: 12, right: 440, top: 520, bottom: 580, width: 428, height: 60 };
    const trash = computeTrashBinSpot(home, 500, 680);
    const spot = computeShareFolderSpot(home, trash, 500, 680);
    assert.ok(spot.x >= SHARE_FOLDER_PAD_X && spot.x <= 500 - SHARE_FOLDER_PAD_X);
    assert.ok(spot.y >= SHARE_FOLDER_PAD_TOP && spot.y <= 680 - SHARE_FOLDER_PAD_BOTTOM);
    assert.ok(Math.hypot(spot.x - trash.x, spot.y - trash.y) >= SHARE_FOLDER_MIN_PAIR_DIST);
  });
});
