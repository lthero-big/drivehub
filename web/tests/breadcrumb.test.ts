import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, test } from "node:test";
import {
  buildBreadcrumbSegments,
  chooseBreadcrumbMaxVisible,
  encodeFilesHref,
  estimateSegmentWidth,
  foldBreadcrumbSegments,
  getMobileBreadcrumbInfo,
} from "../src/lib/breadcrumb.ts";
import { chooseFileActionsTier, chooseFolderToolbarTier } from "../src/lib/toolbarLayout.ts";

describe("breadcrumb segmentation and links (RHEA-932)", () => {
  test("builds clickable root and mount segments with proper URL encoding", () => {
    const rootSegs = buildBreadcrumbSegments("/");
    assert.equal(rootSegs.length, 1);
    assert.deepEqual(rootSegs[0], {
      label: "全部",
      displayLabel: "全部文件",
      path: "/",
      href: "#/files",
      isVirtualRoot: true,
      isMount: false,
      isCurrent: true,
    });

    const deepSegs = buildBreadcrumbSegments("/115/Videos/2026 项目/MMD #1/Croove");
    assert.equal(deepSegs.length, 6);
    assert.equal(deepSegs[0].displayLabel, "全部");
    assert.equal(deepSegs[0].href, "#/files");
    assert.equal(deepSegs[0].isCurrent, false);

    assert.equal(deepSegs[1].label, "115");
    assert.equal(deepSegs[1].isMount, true);
    assert.equal(deepSegs[1].href, "#/files/115");

    assert.equal(deepSegs[3].label, "2026 项目");
    assert.equal(deepSegs[3].href, "#/files/115/Videos/2026%20%E9%A1%B9%E7%9B%AE");

    assert.equal(deepSegs[4].label, "MMD #1");
    assert.equal(deepSegs[4].href, "#/files/115/Videos/2026%20%E9%A1%B9%E7%9B%AE/MMD%20%231");

    assert.equal(deepSegs[5].label, "Croove");
    assert.equal(deepSegs[5].isCurrent, true);
    assert.equal(deepSegs[5].href, encodeFilesHref("/115/Videos/2026 项目/MMD #1/Croove"));
  });

  test("marks every folder segment non-current in file mode so the parent folder stays clickable", () => {
    const segs = buildBreadcrumbSegments("/115/Videos/MMD/Croove", { fileMode: true });
    assert.equal(segs.length, 5);
    assert.equal(segs[0].displayLabel, "全部");
    assert.ok(segs.every((s) => s.isCurrent === false));
    assert.equal(segs[4].path, "/115/Videos/MMD/Croove");
    assert.equal(segs[4].href, "#/files/115/Videos/MMD/Croove");
  });
});

describe("breadcrumb middle-segment folding rules (RHEA-932)", () => {
  test("never folds paths with 3 or fewer segments", () => {
    for (const p of ["/", "/115", "/115/Videos"]) {
      const segs = buildBreadcrumbSegments(p);
      const folded = foldBreadcrumbSegments(segs, 3);
      assert.equal(folded.collapsed.length, 0);
      assert.equal(folded.tail.length, 0);
      assert.deepEqual(
        folded.head.map((s) => s.path),
        segs.map((s) => s.path),
      );
    }
  });

  test("preserves root, opening mount, and trailing folder(s) while moving intermediate levels to collapsed", () => {
    const segs = buildBreadcrumbSegments("/115/Videos/MMD/Croove/Season1/EP01");
    assert.equal(segs.length, 7);

    const f4 = foldBreadcrumbSegments(segs, 4);
    assert.deepEqual(
      f4.head.map((s) => s.label),
      ["全部", "115"],
    );
    assert.deepEqual(
      f4.collapsed.map((s) => s.label),
      ["Videos", "MMD", "Croove"],
    );
    assert.deepEqual(
      f4.collapsed.map((s) => s.href),
      ["#/files/115/Videos", "#/files/115/Videos/MMD", "#/files/115/Videos/MMD/Croove"],
    );
    assert.deepEqual(
      f4.tail.map((s) => s.label),
      ["Season1", "EP01"],
    );

    const f3 = foldBreadcrumbSegments(segs, 3);
    assert.deepEqual(
      f3.head.map((s) => s.label),
      ["全部", "115"],
    );
    assert.deepEqual(
      f3.collapsed.map((s) => s.label),
      ["Videos", "MMD", "Croove", "Season1"],
    );
    assert.deepEqual(
      f3.tail.map((s) => s.label),
      ["EP01"],
    );
  });

  test("keeps 4-level path unfolded on wide desktop and folds deep or narrow paths dynamically", () => {
    const fourLevel = buildBreadcrumbSegments("/115/Videos/MMD/Croove");
    const fourWidths = fourLevel.map((s) => estimateSegmentWidth(s.displayLabel));

    // Wide 1440px topbar (~860px available): 4-level path stays unfolded (5 segments visible)
    const wideMax = chooseBreadcrumbMaxVisible({
      containerWidth: 860,
      segmentWidths: fourWidths,
      reservedRightWidth: 64,
    });
    assert.equal(wideMax, 5);
    assert.equal(foldBreadcrumbSegments(fourLevel, wideMax).collapsed.length, 0);

    // Narrow 768px or tight width (~320px available): folds middle levels into "…"
    const tightMax = chooseBreadcrumbMaxVisible({
      containerWidth: 320,
      segmentWidths: fourWidths,
      reservedRightWidth: 64,
    });
    assert.ok(tightMax <= 4);
    const tightFolded = foldBreadcrumbSegments(fourLevel, tightMax);
    assert.ok(tightFolded.collapsed.length >= 1);
    assert.equal(tightFolded.head[1].label, "115");
    assert.equal(tightFolded.tail.at(-1)?.label, "Croove");

    // 5-level path (6 segments, > 4 levels): always folds middle into "…" even on wide desktop
    const fiveLevel = buildBreadcrumbSegments("/115/Videos/MMD/Croove/Season1");
    const fiveWidths = fiveLevel.map((s) => estimateSegmentWidth(s.displayLabel));
    const deepMax = chooseBreadcrumbMaxVisible({
      containerWidth: 900,
      segmentWidths: fiveWidths,
      reservedRightWidth: 64,
    });
    assert.ok(deepMax <= 5);
    const deepFolded = foldBreadcrumbSegments(fiveLevel, deepMax);
    assert.ok(deepFolded.collapsed.length >= 1);
    assert.equal(deepFolded.head[0].path, "/");
    assert.equal(deepFolded.head[1].path, "/115");
    assert.equal(deepFolded.tail.at(-1)?.path, "/115/Videos/MMD/Croove/Season1");
  });

  test("folds super-long CJK and Latin mixed names down to minimum 3 visible segments", () => {
    const segs = buildBreadcrumbSegments(
      "/115/2026_超长中英文混排归档目录_ProjectAlpha/第二级超长子目录名称_Archive_Beta/当前超长目标文件夹_Gamma",
    );
    const widths = segs.map((s) => estimateSegmentWidth(s.displayLabel));
    const maxVis = chooseBreadcrumbMaxVisible({
      containerWidth: 420,
      segmentWidths: widths,
      reservedRightWidth: 70,
    });
    assert.equal(maxVis, 3);
    const folded = foldBreadcrumbSegments(segs, maxVis);
    assert.equal(folded.head[1].label, "115");
    assert.equal(folded.collapsed.length, 2);
    assert.equal(folded.tail[0].label, "当前超长目标文件夹_Gamma");
  });

  test("accounts for file switcher width in file mode", () => {
    const segs = buildBreadcrumbSegments("/115/Videos/MMD/Croove", { fileMode: true });
    const widths = segs.map((s) => estimateSegmentWidth(s.displayLabel));
    const maxVis = chooseBreadcrumbMaxVisible({
      containerWidth: 600,
      segmentWidths: widths,
      reservedRightWidth: 280,
      fileMode: true,
    });
    assert.ok(maxVis <= 4);
    const folded = foldBreadcrumbSegments(segs, maxVis);
    assert.ok(folded.collapsed.length >= 1);
    assert.equal(folded.head[1].label, "115");
    assert.equal(folded.tail.at(-1)?.label, "Croove");
  });
});

describe("mobile breadcrumb and responsive Row 2 toolbar tiers (RHEA-932)", () => {
  test("computes mobile parent link for root, subfolder, and open-file modes", () => {
    assert.equal(getMobileBreadcrumbInfo("/"), null);

    assert.deepEqual(getMobileBreadcrumbInfo("/115"), {
      parentPath: "/",
      parentHref: "#/files",
      parentLabel: "全部文件",
      currentLabel: "115",
    });

    assert.deepEqual(getMobileBreadcrumbInfo("/115/Videos/MMD"), {
      parentPath: "/115/Videos",
      parentHref: "#/files/115/Videos",
      parentLabel: "Videos",
      currentLabel: "MMD",
    });

    assert.deepEqual(getMobileBreadcrumbInfo("/115/Videos/MMD", "demo.mkv"), {
      parentPath: "/115/Videos/MMD",
      parentHref: "#/files/115/Videos/MMD",
      parentLabel: "MMD",
      currentLabel: "demo.mkv",
    });
  });

  test("selects non-overflowing toolbar tiers across 1440 / 1024 / 768 / 390 widths", () => {
    assert.equal(chooseFolderToolbarTier({ barWidth: 1100, hasTabs: true }), "full");
    assert.equal(chooseFolderToolbarTier({ barWidth: 684, hasTabs: true }), "compact");
    assert.equal(chooseFolderToolbarTier({ barWidth: 684, hasTabs: false }), "full");
    assert.equal(chooseFolderToolbarTier({ barWidth: 342, hasTabs: true }), "narrow");
    assert.equal(chooseFolderToolbarTier({ barWidth: 342, hasTabs: false }), "narrow");

    assert.equal(chooseFileActionsTier(1100), "full");
    assert.equal(chooseFileActionsTier(684), "full");
    assert.equal(chooseFileActionsTier(342), "narrow");
  });

  test("removes dead folder hero mosaic and keeps motion rules clean", () => {
    for (const rel of [
      "../src/lib/breadcrumb.ts",
      "../src/lib/toolbarLayout.ts",
      "../src/lib/filesShell.tsx",
      "../src/components/FileBreadcrumb.tsx",
      "../src/components/Layout.tsx",
      "../src/components/Editor.tsx",
      "../src/components/FileBrowser.tsx",
      "../src/ui/bento.css",
      "../src/skins.css",
    ]) {
      const src = readFileSync(new URL(rel, import.meta.url), "utf8");
      assert.ok(!src.includes("transition-all"), `${rel} must not contain transition-all`);
      assert.ok(!src.includes("animate-pulse"), `${rel} must not contain animate-pulse`);
      assert.ok(!src.includes("cubic-bezier(0.34, 1.56"), `${rel} must not contain overshoot easing`);
      assert.ok(!src.includes("dh-hero-mosaic"), `${rel} must not contain removed dh-hero-mosaic`);
      assert.ok(!src.includes("data-folder-hero"), `${rel} must not contain removed data-folder-hero`);
    }
  });
});
