import { describe, it } from "node:test";
import assert from "node:assert/strict";
import {
  checkTemplateMusicCompatibility,
  countShortfall,
  createComposeController,
  createFilmTracker,
  filmDraftFingerprint,
  filmStageMeta,
  formatCaptionSlotRole,
  formatMonthLabel,
  formatProvenanceSummary,
  formatUsd,
  isFilmJobActive,
  makeIdempotencyKey,
  MIN_PHOTOS_REQUIRED,
  nextPollBackoffMs,
  PENDING_COMPOSE_KEY,
  pickBestCompatibleTrack,
  resolveDetailUseAi,
  validateCaptionText,
  type StorageLike,
} from "../src/lib/filmHelpers.ts";

function makeMemStorage(): StorageLike {
  const map = new Map<string, string>();
  return {
    getItem: (k) => map.get(k) ?? null,
    setItem: (k, v) => void map.set(k, v),
    removeItem: (k) => void map.delete(k),
  };
}

function makeBeats(bpm: number, count = 80): number[] {
  const step = 60 / bpm;
  return Array.from({ length: count }, (_, i) => i * step);
}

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

  // Item 4: strict server-aligned duration check & compatible track selection
  it("rejects 120 BPM fast-0 for 100 BPM 50-beat AI template and auto-picks a 28-33s compatible track", () => {
    const ai100Tpl = {
      id: "ai_coast_breeze",
      bpm: 100,
      shots: Array.from({ length: 10 }, () => ({ beats: 5.0 })), // 50 beats -> 30s @ 100 BPM
    };
    const tracks = [
      { id: "fast-0", bpm: 120, duration_secs: 35, beats: makeBeats(120), suggested_template: "fast_beat" },
      { id: "daily-0", bpm: 75, duration_secs: 45, beats: makeBeats(75), suggested_template: "daily_film" },
      { id: "travel-0", bpm: 96, duration_secs: 38, beats: makeBeats(96), suggested_template: "travel_epic" },
    ];

    // 50 beats @ 120 BPM = 25.0s -> outside [28, 33]s!
    const fastCompat = checkTemplateMusicCompatibility(ai100Tpl, tracks[0]);
    assert.equal(fastCompat.ok, false);
    assert.equal(Math.round(fastCompat.durationSecs), 25);
    assert.match(fastCompat.reason ?? "", /28–33/);

    // Auto-select MUST switch off fast-0 and pick travel-0 (50 / 96 * 60 = 31.25s ∈ [28, 33]s)
    const picked = pickBestCompatibleTrack(ai100Tpl, tracks, "fast-0");
    assert.equal(picked?.id, "travel-0");

    // If no library track fits (e.g. only 75 BPM -> 40s > 33s), returns null so UI warns before submit
    const noneFit = pickBestCompatibleTrack(ai100Tpl, [tracks[1]], "daily-0");
    assert.equal(noneFit, null);
  });

  // Item 3 + Desc Must 2: detail page "换一版时使用 AI" default toggle resolution
  it("resolves detail page AI switch strictly from user preference after aiConfig loads and preserves manual toggles", () => {
    // 1. Before aiConfig loads -> false
    assert.equal(
      resolveDetailUseAi({
        aiConfigLoaded: false,
        aiConfigured: false,
        savedPref: true,
        jobUsedAi: true,
        userTouched: false,
        currentValue: false,
      }),
      false,
    );

    // 2. User chose "不用 AI" (savedPref=false) -> stays false even after aiConfig loads true!
    assert.equal(
      resolveDetailUseAi({
        aiConfigLoaded: true,
        aiConfigured: true,
        savedPref: false,
        jobUsedAi: false,
        userTouched: false,
        currentValue: false,
      }),
      false,
    );

    // 3. Direct open / reload with savedPref=true -> becomes true once aiConfig loads!
    assert.equal(
      resolveDetailUseAi({
        aiConfigLoaded: true,
        aiConfigured: true,
        savedPref: true,
        jobUsedAi: true,
        userTouched: false,
        currentValue: false,
      }),
      true,
    );

    // 4. Fresh session without savedPref -> falls back to source job's used_ai
    assert.equal(
      resolveDetailUseAi({
        aiConfigLoaded: true,
        aiConfigured: true,
        savedPref: null,
        jobUsedAi: false,
        userTouched: false,
        currentValue: true,
      }),
      false,
    );

    // 5. Manual toggle is NEVER overwritten by later refreshes
    assert.equal(
      resolveDetailUseAi({
        aiConfigLoaded: true,
        aiConfigured: true,
        savedPref: true,
        jobUsedAi: true,
        userTouched: true,
        currentValue: false,
      }),
      false,
    );
  });

  // Desc Small 3: Chinese caption slot roles (no internal IDs)
  it("maps internal caption slot IDs to readable Chinese roles", () => {
    assert.equal(formatCaptionSlotRole("title"), "片头标题");
    assert.equal(formatCaptionSlotRole("date"), "日期印");
    assert.equal(formatCaptionSlotRole("hero"), "高潮字幕");
    assert.equal(formatCaptionSlotRole("q0"), "卡点大字");
    assert.equal(formatCaptionSlotRole("tri"), "三格字幕");
    assert.equal(formatCaptionSlotRole("v1"), "镜头字幕");
    assert.equal(formatCaptionSlotRole("note", true), "画面旁注");
    assert.equal(formatCaptionSlotRole("end"), "结尾字幕");
  });

  // Item 1: persistent compose idempotency across page refresh & route switch
  it("persists compose idempotency_key before request and reuses the exact same key after page reload", async () => {
    const storage = makeMemStorage();
    const seenKeys: string[] = [];
    let keySeq = 0;

    // Tab #1 starts composing, then gets aborted by a hard page refresh (non-HTTP network error)
    const ctrl1 = createComposeController<{ track: { id: string } }>({
      storage,
      makeKey: () => `compose_key_${++keySeq}`,
      compose: async (body) => {
        seenKeys.push(body.idempotency_key);
        throw new TypeError("Failed to fetch"); // simulated reload abort
      },
    });

    await assert.rejects(() =>
      ctrl1.start({ sig: "tpl|hint", templateId: "fast_beat", promptHint: "seaside" }),
    );
    // Key MUST remain persisted in sessionStorage after network/reload abort!
    assert.ok(storage.getItem(PENDING_COMPOSE_KEY));

    // After reload, Tab #2 mounts and resumes pending compose with the EXACT SAME idempotency_key!
    const ctrl2 = createComposeController<{ track: { id: string } }>({
      storage,
      makeKey: () => `compose_key_${++keySeq}`,
      compose: async (body) => {
        seenKeys.push(body.idempotency_key);
        return { track: { id: "composed_1" } };
      },
    });
    const resumed = ctrl2.resumeIfPending();
    assert.ok(resumed, "reloaded page must detect and resume pending compose");
    const res = await resumed;
    assert.equal(res.track.id, "composed_1");
    assert.deepEqual(seenKeys, ["compose_key_1", "compose_key_1"]);
    // Definitive completion clears sessionStorage!
    assert.equal(storage.getItem(PENDING_COMPOSE_KEY), null);
  });

  // QA Round 2 Rec 1: changed prompt/template after network failure must NOT silently send old prompt
  it("guards against silently reusing an old pending compose when prompt or template changes", async () => {
    const storage = makeMemStorage();
    const sent: { key: string; hint?: string }[] = [];
    let seq = 0;

    const ctrl = createComposeController<{ track: { id: string } }>({
      storage,
      makeKey: () => `cmp_${++seq}`,
      compose: async (body) => {
        sent.push({ key: body.idempotency_key, hint: body.prompt_hint });
        if (sent.length === 1) throw new TypeError("Network offline");
        return { track: { id: `track_${sent.length}` } };
      },
    });

    await assert.rejects(() =>
      ctrl.start({ sig: JSON.stringify(["fast_beat", "海边"]), templateId: "fast_beat", promptHint: "海边" }),
    );
    assert.equal(ctrl.getPending()?.promptHint, "海边");

    // Changing prompt to "爵士" without forceNew MUST reject with PENDING_COMPOSE_CONFLICT (no silent old-prompt charge!)
    await assert.rejects(
      () =>
        ctrl.start({
          sig: JSON.stringify(["fast_beat", "爵士"]),
          templateId: "fast_beat",
          promptHint: "爵士",
        }),
      (err: unknown) => (err as { code?: string })?.code === "PENDING_COMPOSE_CONFLICT",
    );
    assert.equal(sent.length, 1, "conflict guard must not fire a second compose call automatically");

    // Explicitly confirming forceNew sends the new prompt with a fresh idempotency_key
    const res = await ctrl.start({
      sig: JSON.stringify(["fast_beat", "爵士"]),
      templateId: "fast_beat",
      promptHint: "爵士",
      forceNew: true,
    });
    assert.equal(res.track.id, "track_2");
    assert.deepEqual(sent, [
      { key: "cmp_1", hint: "海边" },
      { key: "cmp_2", hint: "爵士" },
    ]);
    assert.equal(ctrl.getPending(), null);
  });

  // Item 5: filmTracker retries with exponential backoff after transient network errors
  it("keeps polling with exponential backoff after network failure and notifies on completion", async () => {
    let callCount = 0;
    const scheduledDelays: number[] = [];
    let pendingTimer: (() => void) | null = null;
    const doneNotified: number[] = [];

    const tracker = createFilmTracker<{ id: number; title: string; status: string }>({
      storage: makeMemStorage(),
      baseIntervalMs: 1800,
      maxBackoffMs: 15000,
      setTimer: (fn, ms) => {
        scheduledDelays.push(ms);
        pendingTimer = fn;
        return 1 as unknown as ReturnType<typeof setTimeout>;
      },
      clearTimer: () => {
        pendingTimer = null;
      },
      onDone: (j) => doneNotified.push(j.id),
      fetchList: async () => {
        callCount += 1;
        if (callCount <= 2) {
          return [{ id: 7, title: "海边测试", status: "running" }];
        }
        if (callCount === 3 || callCount === 4) {
          throw new Error("Network offline");
        }
        return [{ id: 7, title: "海边测试", status: "done" }];
      },
    });

    tracker.setEnabled(true);
    await new Promise((r) => setImmediate(r)); // Poll #1 (running)
    assert.equal(callCount, 1);
    assert.equal(scheduledDelays[0], 1800);

    pendingTimer?.();
    await new Promise((r) => setImmediate(r)); // Poll #2 (running)
    assert.equal(callCount, 2);

    pendingTimer?.();
    await new Promise((r) => setImmediate(r)); // Poll #3 (network error #1 -> backoff 3600ms)
    assert.equal(callCount, 3);
    assert.equal(tracker.getState().consecutiveErrors, 1);
    assert.equal(scheduledDelays.at(-1), nextPollBackoffMs(1, 1800, 15000));
    assert.ok(pendingTimer, "polling MUST continue after network error");

    pendingTimer?.();
    await new Promise((r) => setImmediate(r)); // Poll #4 (network error #2 -> backoff 7200ms)
    assert.equal(tracker.getState().consecutiveErrors, 2);
    assert.equal(scheduledDelays.at(-1), nextPollBackoffMs(2, 1800, 15000));

    pendingTimer?.();
    await new Promise((r) => setImmediate(r)); // Poll #5 (recovers -> done + toast callback!)
    assert.equal(tracker.getState().consecutiveErrors, 0);
    assert.deepEqual(doneNotified, [7]);
    tracker.setEnabled(false);
  });
});
