import { describe, it } from "node:test";
import assert from "node:assert/strict";
import {
  countShortfall,
  filmDraftFingerprint,
  filmStageMeta,
  formatMonthLabel,
  formatProvenanceSummary,
  formatUsd,
  isFilmJobActive,
  makeIdempotencyKey,
  MIN_PHOTOS_REQUIRED,
  validateCaptionText,
} from "../src/lib/filmHelpers.ts";

describe("filmHelpers", () => {
  it("computes photo shortfall accurately around 20-photo threshold", () => {
    const low = countShortfall(12);
    assert.equal(low.sufficient, false);
    assert.equal(low.missing, 8);
    assert.match(low.message, /还差 8 张/);

    const ok = countShortfall(MIN_PHOTOS_REQUIRED);
    assert.equal(ok.sufficient, true);
    assert.equal(ok.missing, 0);
  });

  it("maps active and terminal stages with explicit 115 photo-reading hint and queue position", () => {
    const q = filmStageMeta("queued", "queued", 3);
    assert.equal(q.active, true);
    assert.match(q.label, /第 3 位/);

    const f = filmStageMeta("running", "fetching", null);
    assert.equal(f.active, true);
    assert.match(f.label, /正在读取照片/);
    assert.match(f.hint, /90 秒/);

    const done = filmStageMeta("done", "done");
    assert.equal(done.active, false);
    assert.equal(done.tone, "ok");

    assert.equal(isFilmJobActive("queued"), true);
    assert.equal(isFilmJobActive("running"), true);
    assert.equal(isFilmJobActive("done"), false);
    assert.equal(isFilmJobActive("failed"), false);
    assert.equal(isFilmJobActive("cancelled"), false);
  });

  it("formats provenance disclosure clearly for AI copy, AI music, and rule-only films", () => {
    const both = formatProvenanceSummary({
      used_ai: true,
      director: "ai",
      vision: "ai",
      copy: "ai",
      template: "builtin",
      music: {
        kind: "composed_ai",
        is_ai_generated: true,
        synthid_watermarked: true,
        c2pa_in_source: false,
        c2pa_preserved_in_mp4: false,
      },
      models_used: ["gemini-2.5-flash"],
      ai_components: ["文案与花字", "AI 配乐"],
      notices: [],
      total_estimated_cost_usd: 0.12,
    });
    assert.equal(both.hasAiCopy, true);
    assert.equal(both.hasAiMusic, true);
    assert.match(both.disclosure, /文案与配乐均由 AI 生成/);

    const ruleOnly = formatProvenanceSummary(null);
    assert.equal(ruleOnly.usedAnyAi, false);
    assert.deepEqual(ruleOnly.badges, ["规则模式"]);
  });

  it("validates caption length and control characters", () => {
    assert.equal(validateCaptionText("海风刚刚好", 8), null);
    assert.match(validateCaptionText("一二三四五六七八九", 8) ?? "", /超出上限/);
    assert.match(validateCaptionText("第一行\n第二行", 10) ?? "", /控制字符/);
  });

  it("builds ASCII idempotency keys and stable draft fingerprints", () => {
    const key = makeIdempotencyKey("compose", () => 0.42, () => 1700000000000);
    assert.ok(key.length >= 10 && key.length <= 128);
    assert.match(key, /^[a-zA-Z0-9_-]+$/);

    const fp1 = filmDraftFingerprint({
      mode: "month",
      sourceDir: "/local/trip",
      month: "2026-07",
      photoPaths: [],
      templateId: "fast_beat",
      musicId: "m1",
      useAi: true,
      title: "夏日旅行",
    });
    const fp2 = filmDraftFingerprint({
      mode: "month",
      sourceDir: "/local/trip",
      month: "2026-07",
      photoPaths: [],
      templateId: "fast_beat",
      musicId: "m1",
      useAi: true,
      title: " 夏日旅行 ",
    });
    assert.equal(fp1, fp2);
  });

  it("formats month labels and USD costs cleanly", () => {
    assert.equal(formatMonthLabel("2026-07"), "2026 年 7 月");
    assert.equal(formatUsd(0.1), "$0.10");
    assert.equal(formatUsd(0.0025), "$0.0025");
  });
});
