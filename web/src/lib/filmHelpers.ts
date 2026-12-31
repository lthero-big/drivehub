// Pure helpers, labels, and validation logic for One-Click Film (RHEA-988).
// Kept DOM/React-free so `node --test` can unit-test every rule directly.

export const MIN_PHOTOS_REQUIRED = 20;
export const MAX_CANDIDATE_PHOTOS = 60;
export const MIN_FILM_DURATION_SECS = 28;
export const MAX_FILM_DURATION_SECS = 33;

export type TextStyle = "serif" | "cute" | "pop" | "brush" | "hand" | "bubble";
export type TextColor = "white" | "yellow" | "coral" | "mint" | "sky";
export type DecoKind = "none" | "sparkle" | "heart" | "wave" | "sun" | "moon";
export type LayoutKind = "single" | "stack3" | "frame" | "duo";
export type GradeKind = "neutral" | "vivid_pop" | "warm_film" | "cinematic_teal_orange" | "clean_daylight";
export type OverlayKind = "vignette" | "grain" | "light_leak" | "date_stamp" | "letterbox";
export type RerenderMode = "patch" | "copy_only" | "selection_only" | "all";
export type AiStageSource = "rule_only" | "ai" | "partial_fallback" | "rule_fallback" | "manual" | "builtin" | "custom";

export interface MusicProvenance {
  kind: string;
  source_label?: string | null;
  model?: string | null;
  is_ai_generated: boolean;
  synthid_watermarked: boolean;
  c2pa_in_source: boolean;
  c2pa_preserved_in_mp4: boolean;
}

export interface FilmAiMeta {
  used_ai: boolean;
  director: AiStageSource;
  vision: AiStageSource;
  copy: AiStageSource;
  template: AiStageSource;
  music: MusicProvenance;
  models_used: string[];
  ai_components: string[];
  notices: string[];
  total_estimated_cost_usd: number;
}

export interface StageMeta {
  label: string;
  hint: string;
  tone: "neutral" | "accent" | "ok" | "danger" | "warn";
  active: boolean;
}

export const TEXT_STYLE_OPTIONS: { value: TextStyle; label: string; sample: string }[] = [
  { value: "serif", label: "宋体映画", sample: "光影留痕" },
  { value: "cute", label: "Q 版圆润", sample: "开心出发" },
  { value: "pop", label: "综艺花字", sample: "超绝瞬间" },
  { value: "brush", label: "毛笔墨韵", sample: "山河远阔" },
  { value: "hand", label: "手写日记", sample: "慢放日常" },
  { value: "bubble", label: "气泡贴纸", sample: "今天真好" },
];

export const TEXT_COLOR_OPTIONS: { value: TextColor; label: string; swatch: string }[] = [
  { value: "white", label: "暖白", swatch: "#fffdf7" },
  { value: "yellow", label: "亮黄", swatch: "#ffd64a" },
  { value: "coral", label: "珊瑚", swatch: "#ff7a6a" },
  { value: "mint", label: "薄荷", swatch: "#8ce8c4" },
  { value: "sky", label: "晴空", swatch: "#84ceff" },
];

export const DECO_OPTIONS: { value: DecoKind; label: string }[] = [
  { value: "none", label: "无装饰" },
  { value: "sparkle", label: "星芒" },
  { value: "heart", label: "爱心" },
  { value: "wave", label: "波浪" },
  { value: "sun", label: "太阳" },
  { value: "moon", label: "弯月" },
];

export const GRADE_LABELS: Record<GradeKind, string> = {
  neutral: "自然原色",
  vivid_pop: "鲜明流行",
  warm_film: "暖调胶片",
  cinematic_teal_orange: "电影青橙",
  clean_daylight: "清透日光",
};

export const OVERLAY_LABELS: Record<OverlayKind, string> = {
  vignette: "暗角",
  grain: "颗粒",
  light_leak: "漏光",
  date_stamp: "日期印",
  letterbox: "电影黑边",
};

export const LAYOUT_LABELS: Record<LayoutKind, string> = {
  single: "单张",
  stack3: "三格拼图",
  frame: "拍立得相框",
  duo: "上下双格",
};

export function isFilmJobActive(status: string): boolean {
  return status === "queued" || status === "running";
}

export function filmStageMeta(status: string, stage: string, queuePosition?: number | null): StageMeta {
  if (status === "done") {
    return { label: "已完成", hint: "成片已就绪，可预览、修改、保存到网盘或分享", tone: "ok", active: false };
  }
  if (status === "failed") {
    return { label: "生成失败", hint: "可查看原因后一键重试", tone: "danger", active: false };
  }
  if (status === "cancelled") {
    return { label: "已取消", hint: "任务已取消，可随时重试", tone: "neutral", active: false };
  }
  if (status === "queued") {
    const posText = queuePosition && queuePosition > 0 ? `排队第 ${queuePosition} 位` : "排队中";
    return {
      label: posText,
      hint: "服务器每次渲染一条，轮到后自动开始，离开页面也会继续",
      tone: "warn",
      active: true,
    };
  }
  switch (stage) {
    case "preparing":
      return { label: "准备中", hint: "正在检查模板、音乐与照片访问权限", tone: "accent", active: true };
    case "fetching":
      return {
        label: "正在读取照片",
        hint: "正在读取与分析照片，115 等远端网盘照片较多时最多约需 90 秒",
        tone: "accent",
        active: true,
      };
    case "selecting":
      return { label: "筛选编排镜头", hint: "正在去重、排序并匹配音乐节拍", tone: "accent", active: true };
    case "vision":
      return { label: "识别主体与文字", hint: "正在识别人物、店招文字和画面留白区", tone: "accent", active: true };
    case "copywriting":
      return { label: "撰写花字文案", hint: "正在为关键镜头匹配花字文案与装饰", tone: "accent", active: true };
    case "rendering":
      return { label: "正在渲染成片", hint: "正在逐帧合成 1080×1920 竖屏短片并混音编码", tone: "accent", active: true };
    default:
      return { label: "生成中", hint: "任务正在后台执行，离开页面后会继续", tone: "accent", active: true };
  }
}

export function countShortfall(count: number): { sufficient: boolean; missing: number; message: string } {
  const safe = Math.max(0, Math.floor(count));
  if (safe >= MIN_PHOTOS_REQUIRED) {
    return { sufficient: true, missing: 0, message: `已选 ${safe} 张照片，满足成片要求` };
  }
  const missing = MIN_PHOTOS_REQUIRED - safe;
  return {
    sufficient: false,
    missing,
    message: `当前 ${safe} 张照片，一键成片至少需要 ${MIN_PHOTOS_REQUIRED} 张，还差 ${missing} 张`,
  };
}

export function formatMonthLabel(ym: string): string {
  const m = /^(\d{4})-(\d{2})$/.exec(ym.trim());
  if (!m) return ym;
  return `${m[1]} 年 ${Number(m[2])} 月`;
}

export function formatUsd(usd: number | null | undefined): string {
  if (usd == null || !Number.isFinite(usd) || usd <= 0) return "$0.00";
  if (usd < 0.01) return `$${usd.toFixed(4)}`;
  return `$${usd.toFixed(2)}`;
}

export function formatProvenanceSummary(meta?: FilmAiMeta | null): {
  hasAiCopy: boolean;
  hasAiMusic: boolean;
  usedAnyAi: boolean;
  disclosure: string;
  badges: string[];
} {
  if (!meta) {
    return {
      hasAiCopy: false,
      hasAiMusic: false,
      usedAnyAi: false,
      disclosure: "本片由本地规则自动选片并渲染",
      badges: ["规则模式"],
    };
  }
  const hasAiCopy = meta.copy === "ai" || meta.copy === "partial_fallback";
  const hasAiMusic = Boolean(meta.music?.is_ai_generated);
  const badges: string[] = [];
  if (meta.director === "ai") badges.push("AI 选片");
  if (meta.vision === "ai") badges.push("AI 看图");
  if (hasAiCopy) badges.push("AI 文案");
  if (meta.template === "ai") badges.push("AI 模板");
  if (hasAiMusic) badges.push("AI 配乐");
  const usedAnyAi = meta.used_ai || badges.length > 0;

  let disclosure: string;
  if (hasAiCopy && hasAiMusic) {
    disclosure = "说明：本片文案与配乐均由 AI 生成";
  } else if (hasAiCopy) {
    disclosure = "说明：本片花字文案由 AI 生成，配乐来自内置曲库";
  } else if (hasAiMusic) {
    disclosure = "说明：本片配乐由 AI 作曲生成";
  } else if (usedAnyAi) {
    disclosure = `说明：本片部分环节（${badges.join("、")}）由 AI 辅助生成`;
  } else {
    disclosure = "本片由本地规则模式生成（未使用 AI 文案或 AI 配乐）";
  }
  return { hasAiCopy, hasAiMusic, usedAnyAi, disclosure, badges: badges.length ? badges : ["规则模式"] };
}

export function validateCaptionText(text: string, maxChars: number): string | null {
  const chars = Array.from(text);
  if (chars.length > maxChars) {
    return `超出上限（${chars.length}/${maxChars} 字）`;
  }
  if (/[\x00-\x1f\x7f]/.test(text)) {
    return "不能包含换行或控制字符";
  }
  return null;
}

/** Generates a safe ASCII idempotency key (1–128 chars) for film create / music compose deduplication. */
export function makeIdempotencyKey(prefix: string, rand: () => number = Math.random, nowMs: () => number = Date.now): string {
  const cleanPrefix = prefix.replace(/[^a-zA-Z0-9_-]/g, "").slice(0, 24) || "film";
  const ts = nowMs().toString(36);
  const r1 = Math.floor(rand() * 0xffffffff).toString(36).padStart(6, "0");
  const r2 = Math.floor(rand() * 0xffffffff).toString(36).padStart(6, "0");
  return `${cleanPrefix}_${ts}_${r1}${r2}`.slice(0, 128);
}

/** Computes a deterministic draft fingerprint so repeated clicks on the exact same draft reuse the same idempotency key. */
export function filmDraftFingerprint(input: {
  mode: "month" | "manual";
  sourceDir: string;
  month: string;
  photoPaths: string[];
  templateId: string;
  musicId: string;
  useAi: boolean;
  title: string;
}): string {
  return JSON.stringify([
    input.mode,
    input.sourceDir,
    input.month,
    input.photoPaths.length,
    input.photoPaths.slice(0, 5),
    input.photoPaths.slice(-3),
    input.templateId,
    input.musicId,
    input.useAi,
    input.title.trim(),
  ]);
}

/** Sums total beats of a template's shots (mirroring server `validate_template`). */
export function templateTotalBeats(shots: { beats: number }[]): number {
  let sum = 0;
  for (const s of shots) {
    if (Number.isFinite(s.beats) && s.beats > 0) sum += s.beats;
  }
  return sum;
}

/** Piecewise linear beat-to-second mapping mirroring Rust `MusicTrack::time_at_beat`. */
export function trackTimeAtBeat(track: { bpm: number; beats?: number[] }, beat: number): number {
  const beats = track.beats ?? [];
  const safeBpm = Math.max(1, Number.isFinite(track.bpm) ? track.bpm : 100);
  if (beats.length === 0) {
    return Math.max(0, (beat * 60) / safeBpm);
  }
  if (beat <= 0) return beats[0];
  const maxIdx = beats.length - 1;
  const idx = Math.floor(beat);
  const frac = beat - idx;
  if (idx < maxIdx) {
    return beats[idx] + (beats[idx + 1] - beats[idx]) * frac;
  }
  const lastStep = beats.length >= 2 ? beats[maxIdx] - beats[maxIdx - 1] : 60 / safeBpm;
  return beats[maxIdx] + (beat - maxIdx) * lastStep;
}

/** Estimates rendered duration (seconds) using the exact same formula as backend `validate_template`. */
export function estimateFilmDurationSecs(
  template: { bpm: number; shots: { beats: number }[] },
  track?: { bpm: number; beats?: number[] } | null,
): number {
  const totalBeats = templateTotalBeats(template.shots);
  if (totalBeats <= 0) return 0;
  if (track) {
    return Math.max(0, trackTimeAtBeat(track, totalBeats) - trackTimeAtBeat(track, 0));
  }
  const safeBpm = Number.isFinite(template.bpm) && template.bpm > 0 ? template.bpm : 100;
  return (totalBeats * 60) / safeBpm;
}

/** Strictly checks whether `template` + `track` passes backend duration validation (28–33s). */
export function checkTemplateMusicCompatibility(
  template: { bpm: number; shots: { beats: number }[] },
  track: { bpm: number; beats?: number[]; duration_secs?: number },
): { ok: boolean; durationSecs: number; reason?: string } {
  const beats = track.beats ?? [];
  if (beats.length < 4) {
    return { ok: false, durationSecs: 0, reason: "该配乐缺少有效节拍信息，无法与模板对齐" };
  }
  if (track.duration_secs != null && track.duration_secs < 10) {
    return { ok: false, durationSecs: 0, reason: "该配乐时长过短，无法用于成片" };
  }
  const durationSecs = estimateFilmDurationSecs(template, track);
  if (durationSecs < MIN_FILM_DURATION_SECS || durationSecs > MAX_FILM_DURATION_SECS) {
    return {
      ok: false,
      durationSecs,
      reason: `当前配乐与模板预计总时长为 ${durationSecs.toFixed(1)} 秒，不在允许范围 ${MIN_FILM_DURATION_SECS}–${MAX_FILM_DURATION_SECS} 秒内`,
    };
  }
  return { ok: true, durationSecs };
}

/**
 * Picks a music track guaranteed to pass backend validation for `template`:
 * - Keeps `currentMusicId` ONLY if it passes strict duration validation.
 * - Else prefers `suggested_template === template.id` if compatible.
 * - Else picks the closest-BPM track from the compatible subset ONLY.
 * - Returns `null` if no track in the library fits (caller should prompt user to compose or switch).
 */
export function pickBestCompatibleTrack<
  T extends { id: string; bpm: number; beats?: number[]; duration_secs?: number; suggested_template?: string | null },
>(
  template: { id: string; bpm: number; shots: { beats: number }[] },
  tracks: T[],
  currentMusicId?: string | null,
): T | null {
  if (tracks.length === 0) return null;
  if (currentMusicId) {
    const cur = tracks.find((t) => t.id === currentMusicId);
    if (cur && checkTemplateMusicCompatibility(template, cur).ok) {
      return cur;
    }
  }
  const compatible = tracks.filter((t) => checkTemplateMusicCompatibility(template, t).ok);
  if (compatible.length === 0) return null;
  const exact = compatible.find((t) => t.suggested_template === template.id);
  if (exact) return exact;
  return [...compatible].sort(
    (a, b) => Math.abs(a.bpm - template.bpm) - Math.abs(b.bpm - template.bpm),
  )[0];
}

/**
 * Resolves the "换一版时使用 AI" switch value on the film detail page:
 * - Never overwrites an explicit manual toggle (`userTouched === true`), unless AI is unconfigured.
 * - Waits until `aiConfigLoaded === true` before enabling.
 * - Strictly follows the user's saved AI preference (`savedPref`) when set; falls back to the
 *   source film's `used_ai` when no preference has been saved yet.
 */
export function resolveDetailUseAi(opts: {
  aiConfigLoaded: boolean;
  aiConfigured: boolean;
  savedPref: boolean | null;
  jobUsedAi?: boolean | null;
  userTouched: boolean;
  currentValue: boolean;
}): boolean {
  if (!opts.aiConfigLoaded) return false;
  if (!opts.aiConfigured) return false;
  if (opts.userTouched) return opts.currentValue;
  if (opts.savedPref !== null) return opts.savedPref;
  if (typeof opts.jobUsedAi === "boolean") return opts.jobUsedAi;
  return true;
}

/** Converts internal template caption slot IDs (`title`, `v1`, `hero`, `q0`, ...) to readable Chinese labels. */
export function formatCaptionSlotRole(slotId: string, isSideNote?: boolean): string {
  const id = slotId.trim().toLowerCase();
  if (id === "title" || id === "open" || id === "opening") return "片头标题";
  if (id === "date" || id === "day_date") return "日期印";
  if (id === "hero" || id === "climax") return "高潮字幕";
  if (id === "end" || id === "ending" || id === "final" || id === "ps") return "结尾字幕";
  if (id === "tri" || id === "stack3") return "三格字幕";
  if (id === "re" || id === "rewind") return "回看字幕";
  if (/^q\d*$/.test(id)) return "卡点大字";
  if (isSideNote || id === "note" || /^n\d+$/.test(id)) return "画面旁注";
  if (/^[vlcsa]\d+$/.test(id)) return "镜头字幕";
  return "画面字幕";
}

/** Exponential polling backoff (capped at 15s) when job status polling fails temporarily. */
export function nextPollBackoffMs(consecutiveErrors: number, baseMs = 1800, maxMs = 15000): number {
  if (consecutiveErrors <= 0) return baseMs;
  return Math.min(maxMs, Math.round(baseMs * Math.pow(2, Math.min(consecutiveErrors, 5))));
}

/** Distinguishes definitive server rejections (clear pending idempotency key) from network drops/reloads (keep key). */
export function isDefinitiveComposeError(err: unknown): boolean {
  if (!err || typeof err !== "object") return false;
  const status = (err as { status?: unknown }).status;
  if (typeof status !== "number") return false;
  // 4xx client/budget/config errors and 502/504 upstream errors mean the server returned a definitive response.
  return status >= 400 && status < 600 && status !== 503;
}

// ---- Pure stateful controllers (React/DOM-free for direct `node --test` coverage) ----

export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

export interface PendingComposeSession<TTemplate = unknown> {
  key: string;
  sig: string;
  templateId?: string;
  template?: TTemplate;
  promptHint?: string;
  startedAt: number;
}

export interface ComposeControllerState<TResp = unknown, TTemplate = unknown> {
  composing: boolean;
  pending: PendingComposeSession<TTemplate> | null;
  lastResult: TResp | null;
  lastError: string | null;
}

export const PENDING_COMPOSE_KEY = "dh_film_pending_compose_v1";
const PENDING_COMPOSE_TTL_MS = 10 * 60 * 1000;

export function createComposeController<TResp, TTemplate = unknown>(deps: {
  storage?: StorageLike | null;
  compose: (body: {
    idempotency_key: string;
    template_id?: string;
    template?: TTemplate;
    prompt_hint?: string;
  }) => Promise<TResp>;
  nowMs?: () => number;
  makeKey?: () => string;
}) {
  const getStorage = (): StorageLike | null => {
    if (deps.storage !== undefined) return deps.storage;
    try {
      return typeof sessionStorage !== "undefined" ? sessionStorage : null;
    } catch {
      return null;
    }
  };
  const nowMs = deps.nowMs ?? Date.now;
  const makeKey = deps.makeKey ?? (() => makeIdempotencyKey("compose"));

  const readPending = (): PendingComposeSession<TTemplate> | null => {
    const st = getStorage();
    if (!st) return null;
    try {
      const raw = st.getItem(PENDING_COMPOSE_KEY);
      if (!raw) return null;
      const parsed = JSON.parse(raw) as PendingComposeSession<TTemplate>;
      if (!parsed?.key || typeof parsed.startedAt !== "number") return null;
      if (nowMs() - parsed.startedAt > PENDING_COMPOSE_TTL_MS) {
        st.removeItem(PENDING_COMPOSE_KEY);
        return null;
      }
      return parsed;
    } catch {
      return null;
    }
  };

  const writePending = (entry: PendingComposeSession<TTemplate>) => {
    const st = getStorage();
    if (!st) return;
    try {
      st.setItem(PENDING_COMPOSE_KEY, JSON.stringify(entry));
    } catch {
      // ignore storage quota errors
    }
  };

  const clearPending = (expectedKey?: string) => {
    const st = getStorage();
    if (!st) return;
    try {
      if (expectedKey) {
        const cur = readPending();
        if (cur && cur.key !== expectedKey) return;
      }
      st.removeItem(PENDING_COMPOSE_KEY);
    } catch {
      // ignore
    }
  };

  let state: ComposeControllerState<TResp, TTemplate> = {
    composing: false,
    pending: readPending(),
    lastResult: null,
    lastError: null,
  };
  let inFlightPromise: Promise<TResp> | null = null;
  const listeners = new Set<() => void>();
  const emit = () => listeners.forEach((l) => l());

  const runWithEntry = (entry: PendingComposeSession<TTemplate>): Promise<TResp> => {
    if (inFlightPromise) return inFlightPromise;
    // Persist BEFORE firing network request so a reload/navigation mid-flight never loses the key.
    writePending(entry);
    state = { ...state, composing: true, pending: entry, lastError: null };
    emit();

    inFlightPromise = deps
      .compose({
        idempotency_key: entry.key,
        template_id: entry.templateId,
        template: entry.template,
        prompt_hint: entry.promptHint,
      })
      .then((res) => {
        clearPending(entry.key);
        state = { composing: false, pending: null, lastResult: res, lastError: null };
        emit();
        return res;
      })
      .catch((err: unknown) => {
        const msg = err instanceof Error ? err.message : "作曲失败";
        if (isDefinitiveComposeError(err)) {
          clearPending(entry.key);
          state = { ...state, composing: false, pending: null, lastError: msg };
        } else {
          state = { ...state, composing: false, pending: entry, lastError: msg };
        }
        emit();
        throw err;
      })
      .finally(() => {
        inFlightPromise = null;
      });
    return inFlightPromise;
  };

  return {
    getState(): ComposeControllerState<TResp, TTemplate> {
      return state;
    },
    subscribe(l: () => void) {
      listeners.add(l);
      return () => void listeners.delete(l);
    },
    getPending(): PendingComposeSession<TTemplate> | null {
      return readPending();
    },
    discardPending() {
      if (inFlightPromise) return;
      clearPending();
      state = { ...state, pending: null, lastError: null };
      emit();
    },
    start(input: {
      sig: string;
      templateId?: string;
      template?: TTemplate;
      promptHint?: string;
      forceNew?: boolean;
    }): Promise<TResp> {
      if (inFlightPromise) return inFlightPromise;
      const existing = readPending();
      if (existing) {
        if (existing.sig === input.sig) {
          return runWithEntry(existing);
        }
        if (!input.forceNew) {
          const err = new Error("上一次作曲尚未确认完成，且模板或提示词已变更") as Error & {
            code?: string;
          };
          err.code = "PENDING_COMPOSE_CONFLICT";
          return Promise.reject(err);
        }
        clearPending();
      }
      const entry: PendingComposeSession<TTemplate> = {
        key: makeKey(),
        sig: input.sig,
        templateId: input.templateId,
        template: input.template,
        promptHint: input.promptHint,
        startedAt: nowMs(),
      };
      return runWithEntry(entry);
    },
    resumeIfPending(): Promise<TResp> | null {
      if (inFlightPromise) {
        if (!state.composing) {
          state = { ...state, composing: true };
          emit();
        }
        return inFlightPromise;
      }
      const existing = readPending();
      if (!existing) return null;
      return runWithEntry(existing);
    },
  };
}

export interface TrackedJobLike {
  id: number;
  title: string;
  status: string;
  error_message?: string | null;
}

export interface FilmTrackerState<TJob extends TrackedJobLike = TrackedJobLike> {
  jobs: TJob[];
  loaded: boolean;
  loading: boolean;
  error: string | null;
  consecutiveErrors: number;
}

const SEEN_DONE_KEY = "dh_film_seen_terminal_v1";

function loadSeenTerminal(storage: StorageLike | null): Set<number> {
  if (!storage) return new Set();
  try {
    const raw = storage.getItem(SEEN_DONE_KEY);
    if (!raw) return new Set();
    const arr = JSON.parse(raw);
    return new Set(Array.isArray(arr) ? arr.filter((n) => typeof n === "number") : []);
  } catch {
    return new Set();
  }
}

function saveSeenTerminal(storage: StorageLike | null, s: Set<number>) {
  if (!storage) return;
  try {
    storage.setItem(SEEN_DONE_KEY, JSON.stringify([...s].slice(-100)));
  } catch {
    // ignore
  }
}

export function createFilmTracker<TJob extends TrackedJobLike>(deps: {
  fetchList: () => Promise<TJob[]>;
  onDone?: (job: TJob) => void;
  onFailed?: (job: TJob) => void;
  setTimer?: (fn: () => void, ms: number) => ReturnType<typeof setTimeout>;
  clearTimer?: (id: ReturnType<typeof setTimeout>) => void;
  baseIntervalMs?: number;
  maxBackoffMs?: number;
  storage?: StorageLike | null;
}) {
  const setTimer = deps.setTimer ?? ((fn, ms) => setTimeout(fn, ms));
  const clearTimer = deps.clearTimer ?? ((id) => clearTimeout(id));
  const baseIntervalMs = deps.baseIntervalMs ?? 1800;
  const maxBackoffMs = deps.maxBackoffMs ?? 15000;
  const storage: StorageLike | null =
    deps.storage !== undefined
      ? deps.storage
      : typeof sessionStorage !== "undefined"
        ? sessionStorage
        : null;

  let trackerState: FilmTrackerState<TJob> = {
    jobs: [],
    loaded: false,
    loading: false,
    error: null,
    consecutiveErrors: 0,
  };
  const trackerListeners = new Set<() => void>();
  let pollTimer: ReturnType<typeof setTimeout> | null = null;
  let prevStatuses = new Map<number, string>();
  let seenTerminal = loadSeenTerminal(storage);
  let trackerEnabled = false;
  let inflightRefresh: Promise<TJob[]> | null = null;
  let onlineBound = false;

  const emitTracker = () => {
    trackerListeners.forEach((l) => l());
  };

  const clearPoll = () => {
    if (pollTimer !== null) {
      clearTimer(pollTimer);
      pollTimer = null;
    }
  };

  const schedulePoll = (delayMs?: number) => {
    clearPoll();
    if (!trackerEnabled) return;
    const hasActive = trackerState.jobs.some((j) => isFilmJobActive(j.status));
    const shouldRetryAfterErr =
      trackerState.consecutiveErrors > 0 &&
      (hasActive || !trackerState.loaded || trackerState.jobs.length > 0);
    if (!hasActive && !shouldRetryAfterErr) return;
    const wait =
      delayMs ?? nextPollBackoffMs(trackerState.consecutiveErrors, baseIntervalMs, maxBackoffMs);
    pollTimer = setTimer(() => {
      pollTimer = null;
      void api.refresh();
    }, wait);
  };

  const onOnline = () => {
    if (trackerEnabled && trackerState.consecutiveErrors > 0) {
      trackerState = { ...trackerState, consecutiveErrors: 0 };
      void api.refresh();
    }
  };

  const api = {
    getState(): FilmTrackerState<TJob> {
      return trackerState;
    },
    subscribe(l: () => void) {
      trackerListeners.add(l);
      return () => void trackerListeners.delete(l);
    },
    setEnabled(on: boolean) {
      if (trackerEnabled === on) return;
      trackerEnabled = on;
      if (typeof window !== "undefined") {
        if (on && !onlineBound) {
          window.addEventListener("online", onOnline);
          onlineBound = true;
        } else if (!on && onlineBound) {
          window.removeEventListener("online", onOnline);
          onlineBound = false;
        }
      }
      if (!on) {
        clearPoll();
        prevStatuses = new Map();
        trackerState = { jobs: [], loaded: false, loading: false, error: null, consecutiveErrors: 0 };
        emitTracker();
      } else {
        void api.refresh();
      }
    },
    noteCreated(job: TJob) {
      prevStatuses.set(job.id, job.status);
      const rest = trackerState.jobs.filter((j) => j.id !== job.id);
      trackerState = { ...trackerState, jobs: [job, ...rest], loaded: true, consecutiveErrors: 0 };
      emitTracker();
      schedulePoll(baseIntervalMs);
    },
    noteRemoved(id: number) {
      prevStatuses.delete(id);
      trackerState = { ...trackerState, jobs: trackerState.jobs.filter((j) => j.id !== id) };
      emitTracker();
    },
    async refresh(): Promise<TJob[]> {
      if (!trackerEnabled) return [];
      if (inflightRefresh) return inflightRefresh;
      trackerState = { ...trackerState, loading: !trackerState.loaded };
      emitTracker();
      inflightRefresh = deps
        .fetchList()
        .then((items) => {
          const firstLoad = !trackerState.loaded;
          for (const j of items) {
            const prev = prevStatuses.get(j.id);
            if (
              !firstLoad &&
              prev &&
              isFilmJobActive(prev) &&
              !isFilmJobActive(j.status) &&
              !seenTerminal.has(j.id)
            ) {
              seenTerminal.add(j.id);
              saveSeenTerminal(storage, seenTerminal);
              if (j.status === "done") {
                deps.onDone?.(j);
              } else if (j.status === "failed") {
                deps.onFailed?.(j);
              }
            } else if (firstLoad && !isFilmJobActive(j.status)) {
              seenTerminal.add(j.id);
            }
            prevStatuses.set(j.id, j.status);
          }
          if (firstLoad) saveSeenTerminal(storage, seenTerminal);
          trackerState = {
            jobs: items,
            loaded: true,
            loading: false,
            error: null,
            consecutiveErrors: 0,
          };
          emitTracker();
          schedulePoll(baseIntervalMs);
          return items;
        })
        .catch((e: unknown) => {
          const msg = e instanceof Error ? e.message : "加载成片任务失败";
          const nextErrs = trackerState.consecutiveErrors + 1;
          trackerState = {
            ...trackerState,
            loaded: trackerState.loaded,
            loading: false,
            error: msg,
            consecutiveErrors: nextErrs,
          };
          emitTracker();
          schedulePoll(nextPollBackoffMs(nextErrs, baseIntervalMs, maxBackoffMs));
          return trackerState.jobs;
        })
        .finally(() => {
          inflightRefresh = null;
        });
      return inflightRefresh;
    },
  };
  return api;
}
