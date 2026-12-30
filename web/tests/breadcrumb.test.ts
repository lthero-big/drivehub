import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, test } from "node:test";
import {
  allocateBreadcrumbWidths,
  buildBreadcrumbSegments,
  chooseBreadcrumbMaxVisible,
  DEFAULT_ELLIPSIS_WIDTH,
  DEFAULT_FILE_CHROME_WIDTH,
  DEFAULT_LINK_CHROME_WIDTH,
  DEFAULT_SEPARATOR_WIDTH,
  encodeFilesHref,
  estimateSegmentWidth,
  estimateTextWidth,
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

describe("breadcrumb width-only middle-segment folding rules (RHEA-932)", () => {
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

  test("never folds deep paths (6–7 levels) or file-mode paths when available width is sufficient (Item 6)", () => {
    // 7-level short path on 1440px (~860px available): fits unfolded with room to spare!
    const sevenLevel = buildBreadcrumbSegments("/115/Videos/MMD/Croove/S1/EP01/Cut");
    const sevenWidths = sevenLevel.map((s) => estimateSegmentWidth(s.displayLabel));
    const wideMax = chooseBreadcrumbMaxVisible({
      containerWidth: 860,
      segmentWidths: sevenWidths,
      reservedRightWidth: 64,
    });
    assert.equal(wideMax, sevenLevel.length);
    assert.equal(foldBreadcrumbSegments(sevenLevel, wideMax).collapsed.length, 0);

    // Mockup path in file mode at 1440px: 全部 › 115 › Videos › MMD › Croove + file switcher + meta fits unfolded!
    const mockupFileSegs = buildBreadcrumbSegments("/115/Videos/MMD/Croove", { fileMode: true });
    const mockupWidths = mockupFileSegs.map((s) => estimateSegmentWidth(s.displayLabel));
    const fileWideMax = chooseBreadcrumbMaxVisible({
      containerWidth: 860,
      segmentWidths: mockupWidths,
      reservedRightWidth: 320,
    });
    assert.equal(fileWideMax, mockupFileSegs.length);
    assert.equal(foldBreadcrumbSegments(mockupFileSegs, fileWideMax).collapsed.length, 0);
  });

  test("folds only when total width exceeds available space, keeping as many trailing segments as fit", () => {
    const segs = buildBreadcrumbSegments("/115/Videos/MMD/Croove/Season1/EP01");
    const widths = segs.map((s) => estimateSegmentWidth(s.displayLabel));
    const fullW =
      widths.reduce((a, b) => a + b, 0) + DEFAULT_SEPARATOR_WIDTH * (widths.length - 1);

    // Exact fit: stays unfolded
    assert.equal(
      chooseBreadcrumbMaxVisible({ containerWidth: fullW, segmentWidths: widths }),
      segs.length,
    );

    // 1px too narrow: folds the minimum number of intermediate segments needed
    const justNarrow = chooseBreadcrumbMaxVisible({
      containerWidth: fullW - 1,
      segmentWidths: widths,
    });
    assert.ok(justNarrow < segs.length && justNarrow >= 3);
    const folded = foldBreadcrumbSegments(segs, justNarrow);
    assert.ok(folded.collapsed.length >= 1);
    assert.equal(folded.head[0].path, "/");
    assert.equal(folded.head[1].path, "/115");
    assert.equal(folded.tail.at(-1)?.path, "/115/Videos/MMD/Croove/Season1/EP01");

    // Verify chosen folded configuration actually fits inside the available budget whenever vis > 3
    if (justNarrow > 3) {
      const visWidths = [
        widths[0],
        widths[1],
        DEFAULT_ELLIPSIS_WIDTH,
        ...widths.slice(segs.length - (justNarrow - 2)),
      ];
      const usedW =
        visWidths.reduce((a, b) => a + b, 0) + DEFAULT_SEPARATOR_WIDTH * (visWidths.length - 1);
      assert.ok(usedW <= fullW - 1, `Folded width ${usedW} must fit within ${fullW - 1}`);
    }
  });

  test("folds super-long CJK and Latin mixed names down to minimum 3 visible segments under tight width", () => {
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

  test("folds file-mode breadcrumb when container + file switcher + meta exceed budget (768px / 1024px)", () => {
    const segs = buildBreadcrumbSegments("/115/Videos/MMD/Croove", { fileMode: true });
    const widths = segs.map((s) => estimateSegmentWidth(s.displayLabel));
    const maxVis = chooseBreadcrumbMaxVisible({
      containerWidth: 520,
      segmentWidths: widths,
      reservedRightWidth: 320,
    });
    assert.equal(maxVis, 3);
    const folded = foldBreadcrumbSegments(segs, maxVis);
    assert.equal(folded.head[1].label, "115");
    assert.deepEqual(
      folded.collapsed.map((s) => s.label),
      ["Videos", "MMD"],
    );
    assert.equal(folded.tail[0].label, "Croove");
  });
});

describe("mobile breadcrumb, zero-overlap layout guards, and toolbar tiers (RHEA-932)", () => {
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

  test("FileBreadcrumb uses min-w-0 flat flex links so crumbs can never overflow onto adjacent chevrons (Item 4)", () => {
    const src = readFileSync(new URL("../src/components/FileBreadcrumb.tsx", import.meta.url), "utf8");
    assert.ok(!src.includes("min-w-10"), "FileBreadcrumb links must not set min-w-10 that overflows narrow flex parents");
    assert.ok(!src.includes("min-w-12"), "FileBreadcrumb links must not set min-w-12 that overflows narrow flex parents");
    assert.ok(src.includes("min-w-0"), "FileBreadcrumb must use min-w-0 for safe truncation");
  });

  test("priority width allocation keeps short mount + short folder 100% intact with long filename (RHEA-932 R2)", () => {
    for (const [folderName, fileName] of [
      ["花絮", "[MMD][4K60FPS] Croove - 极乐净土 完整版.mkv"],
      ["Croove", "脱口秀大会.第五季.第03期.1080p.mkv"],
    ]) {
      const mountW = estimateTextWidth("115") + DEFAULT_LINK_CHROME_WIDTH;
      const folderW = estimateTextWidth(folderName) + DEFAULT_LINK_CHROME_WIDTH;
      const fileW = Math.min(240, estimateTextWidth(fileName) + DEFAULT_FILE_CHROME_WIDTH);
      const rootW = estimateTextWidth("全部") + DEFAULT_LINK_CHROME_WIDTH;

      // Tight 1024px expanded / 768px nav budget (~320px after meta)
      const items = [
        { id: "/", role: "root" as const, naturalWidth: rootW, chromeWidth: DEFAULT_LINK_CHROME_WIDTH },
        { id: "/115", role: "mount" as const, naturalWidth: mountW, chromeWidth: DEFAULT_LINK_CHROME_WIDTH },
        { id: "__ellipsis__", role: "ellipsis" as const, naturalWidth: DEFAULT_ELLIPSIS_WIDTH, chromeWidth: DEFAULT_ELLIPSIS_WIDTH },
        { id: `/115/Videos/MMD/${folderName}`, role: "currentFolder" as const, naturalWidth: folderW, chromeWidth: DEFAULT_LINK_CHROME_WIDTH },
        { id: "__file__", role: "file" as const, naturalWidth: fileW, chromeWidth: DEFAULT_FILE_CHROME_WIDTH },
      ];
      const alloc = allocateBreadcrumbWidths({ availWidth: 320, items });
      const byId = new Map(alloc.map((a) => [a.id, a]));

      assert.equal(byId.get("/115")?.truncated, false, `Mount 115 must stay 100% intact for ${folderName}`);
      assert.equal(byId.get(`/115/Videos/MMD/${folderName}`)?.truncated, false, `Short folder ${folderName} must stay 100% intact`);
      const fileTextVisible = (byId.get("__file__")?.allocatedWidth ?? 0) - DEFAULT_FILE_CHROME_WIDTH;
      assert.ok(fileTextVisible >= 36, `Long filename must retain >= 36px visible text, got ${fileTextVisible}px`);
      const totalUsed = alloc.reduce((s, a) => s + a.allocatedWidth, 0) + DEFAULT_SEPARATOR_WIDTH * (alloc.length - 1);
      assert.ok(totalUsed <= 320, `Total allocated width ${totalUsed} must fit inside 320px`);
    }
  });

  test("priority width allocation preserves >= 36px visible text for both long folder and long filename (RHEA-932 R2)", () => {
    const longFolder = "当前超长目标文件夹_Croove_FinalEdition_2026";
    const longFile = "2026_超长中英文混排文件名_ProjectAlpha_FinalEdition_v2.mkv";
    const mountW = estimateTextWidth("115") + DEFAULT_LINK_CHROME_WIDTH;
    const folderW = estimateSegmentWidth(longFolder);
    const fileW = Math.min(240, estimateTextWidth(longFile) + DEFAULT_FILE_CHROME_WIDTH);
    const rootW = estimateTextWidth("全部") + DEFAULT_LINK_CHROME_WIDTH;

    const items = [
      { id: "/", role: "root" as const, naturalWidth: rootW, chromeWidth: DEFAULT_LINK_CHROME_WIDTH },
      { id: "/115", role: "mount" as const, naturalWidth: mountW, chromeWidth: DEFAULT_LINK_CHROME_WIDTH },
      { id: "__ellipsis__", role: "ellipsis" as const, naturalWidth: DEFAULT_ELLIPSIS_WIDTH, chromeWidth: DEFAULT_ELLIPSIS_WIDTH },
      { id: `/115/a/b/${longFolder}`, role: "currentFolder" as const, naturalWidth: folderW, chromeWidth: DEFAULT_LINK_CHROME_WIDTH },
      { id: "__file__", role: "file" as const, naturalWidth: fileW, chromeWidth: DEFAULT_FILE_CHROME_WIDTH },
    ];
    const alloc = allocateBreadcrumbWidths({ availWidth: 320, items });
    const byId = new Map(alloc.map((a) => [a.id, a]));

    assert.equal(byId.get("/115")?.truncated, false, "Short mount 115 must stay 100% intact");
    const folderTextVisible = (byId.get(`/115/a/b/${longFolder}`)?.allocatedWidth ?? 0) - DEFAULT_LINK_CHROME_WIDTH;
    const fileTextVisible = (byId.get("__file__")?.allocatedWidth ?? 0) - DEFAULT_FILE_CHROME_WIDTH;
    assert.ok(folderTextVisible >= 36, `Long folder must retain >= 36px visible text, got ${folderTextVisible}px`);
    assert.ok(fileTextVisible >= 36, `Long filename must retain >= 36px visible text, got ${fileTextVisible}px`);
    const totalUsed = alloc.reduce((s, a) => s + a.allocatedWidth, 0) + DEFAULT_SEPARATOR_WIDTH * (alloc.length - 1);
    assert.ok(totalUsed <= 320, `Total allocated width ${totalUsed} must fit inside 320px`);
  });

  test("keeps a single breadcrumb implementation (getCrumbSegments removed from dragLogic.ts) and clean motion rules", () => {
    const dragSrc = readFileSync(new URL("../src/lib/dragLogic.ts", import.meta.url), "utf8");
    assert.ok(!dragSrc.includes("getCrumbSegments"), "dragLogic.ts must not keep duplicate getCrumbSegments");
    assert.ok(!dragSrc.includes("CrumbSegment"), "dragLogic.ts must not keep duplicate CrumbSegment");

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
