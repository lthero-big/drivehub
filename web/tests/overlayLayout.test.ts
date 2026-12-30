import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, test } from "node:test";
import {
  computeContentOverlayMetrics,
  DEFAULT_FALLBACK_TOP,
  DEFAULT_OVERLAY_MAX_WIDTH,
  DEFAULT_OVERLAY_TOP_GAP,
} from "../src/lib/overlayLayout.ts";

describe("content-area overlay center and stacking layout (RHEA-929)", () => {
  test("centers notices on the content area at 1440px and 1024px for expanded and collapsed sidebar", () => {
    // 1440px viewport (1425px clientWidth with stable scrollbar gutter), expanded sidebar (256px)
    const exp1440 = computeContentOverlayMetrics({
      viewportWidth: 1425,
      viewportHeight: 900,
      contentRect: { left: 261, top: 67, width: 1153, right: 1414 },
    });
    assert.equal(exp1440.isMobile, false);
    assert.equal(exp1440.centerX, 837.5);
    assert.equal(exp1440.topY, 67 + DEFAULT_OVERLAY_TOP_GAP);
    assert.equal(exp1440.maxWidth, DEFAULT_OVERLAY_MAX_WIDTH);

    // 1440px viewport, collapsed sidebar (64px)
    const col1440 = computeContentOverlayMetrics({
      viewportWidth: 1425,
      viewportHeight: 900,
      contentRect: { left: 69, top: 67, width: 1345, right: 1414 },
    });
    assert.equal(col1440.isMobile, false);
    assert.equal(col1440.centerX, 741.5);
    assert.equal(col1440.topY, 67 + DEFAULT_OVERLAY_TOP_GAP);

    // 1024px viewport, expanded sidebar (256px)
    const exp1024 = computeContentOverlayMetrics({
      viewportWidth: 1024,
      viewportHeight: 800,
      contentRect: { left: 261, top: 67, width: 752, right: 1013 },
    });
    assert.equal(exp1024.isMobile, false);
    assert.equal(exp1024.centerX, 637);
    assert.equal(exp1024.topY, 67 + DEFAULT_OVERLAY_TOP_GAP);

    // 1024px viewport, collapsed sidebar (64px)
    const col1024 = computeContentOverlayMetrics({
      viewportWidth: 1024,
      viewportHeight: 800,
      contentRect: { left: 69, top: 67, width: 944, right: 1013 },
    });
    assert.equal(col1024.isMobile, false);
    assert.equal(col1024.centerX, 541);
    assert.equal(col1024.topY, 67 + DEFAULT_OVERLAY_TOP_GAP);
  });

  test("centers notices on the window at 390px mobile width and clamps maxWidth to viewport", () => {
    const mobile = computeContentOverlayMetrics({
      viewportWidth: 390,
      viewportHeight: 844,
      contentRect: { left: 9, top: 65, width: 372, right: 381 },
    });
    assert.equal(mobile.isMobile, true);
    assert.equal(mobile.centerX, 195);
    assert.equal(mobile.topY, 65 + DEFAULT_OVERLAY_TOP_GAP);
    assert.equal(mobile.maxWidth, 366);
  });

  test("falls back to window center and fallbackTop when no Layout contentRect exists", () => {
    const standalone = computeContentOverlayMetrics({
      viewportWidth: 1280,
      viewportHeight: 800,
      contentRect: null,
    });
    assert.equal(standalone.isMobile, false);
    assert.equal(standalone.centerX, 640);
    assert.equal(standalone.topY, DEFAULT_FALLBACK_TOP);
    assert.equal(standalone.maxWidth, DEFAULT_OVERLAY_MAX_WIDTH);
  });

  test("topY stays below banners and topbar regardless of header height", () => {
    const withBanner = computeContentOverlayMetrics({
      viewportWidth: 1440,
      viewportHeight: 900,
      contentRect: { left: 261, top: 109, width: 1168, right: 1429 },
    });
    assert.equal(withBanner.topY, 117);
  });

  test("topY clears files Row 2 sticky subbar so notices never cover toolbar buttons at 1024px or 1440px (RHEA-932)", () => {
    const files1024 = computeContentOverlayMetrics({
      viewportWidth: 1024,
      viewportHeight: 800,
      contentRect: { left: 261, top: 67, width: 752, right: 1013 },
      stickySubbarHeight: 44,
    });
    assert.equal(files1024.centerX, 637);
    assert.equal(files1024.topY, 67 + 44 + DEFAULT_OVERLAY_TOP_GAP);

    const filesMobile = computeContentOverlayMetrics({
      viewportWidth: 390,
      viewportHeight: 844,
      contentRect: { left: 9, top: 65, width: 372, right: 381 },
      stickySubbarHeight: 44,
    });
    assert.equal(filesMobile.isMobile, true);
    assert.equal(filesMobile.centerX, 195);
    assert.equal(filesMobile.topY, 65 + 44 + DEFAULT_OVERLAY_TOP_GAP);
  });

  test("modified files do not introduce forbidden motion classes or overshoot easing", () => {
    for (const rel of [
      "../src/lib/overlayLayout.ts",
      "../src/lib/dragLogic.ts",
      "../src/lib/dragGhost.ts",
      "../src/components/Layout.tsx",
      "../src/components/MoveQueue.tsx",
      "../src/components/DragUpload.tsx",
      "../src/components/FileBrowser.tsx",
      "../src/components/BentoGallery.tsx",
      "../src/ui/ui.tsx",
      "../src/ui/r5.tsx",
      "../src/App.tsx",
      "../src/index.css",
      "../src/ui/bento.css",
    ]) {
      const src = readFileSync(new URL(rel, import.meta.url), "utf8");
      assert.ok(!src.includes("transition-all"), `${rel} must not contain transition-all`);
      assert.ok(!src.includes("animate-pulse"), `${rel} must not contain animate-pulse`);
      assert.ok(!src.includes("cubic-bezier(0.34, 1.56"), `${rel} must not contain overshoot easing`);
    }
  });
});
