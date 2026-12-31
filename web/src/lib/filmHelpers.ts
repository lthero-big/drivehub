// Pure helpers, labels, and validation logic for One-Click Film (RHEA-988).
// Kept DOM/React-free so `node --test` can unit-test every rule directly.

export const MIN_PHOTOS_REQUIRED = 20;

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
