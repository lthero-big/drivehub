// Public & Admin Gallery API helpers, types, guest-token storage, and formatting utilities.
import { useEffect, useState } from "react";
import { call, refreshTokens, tokens, type Schemas } from "./api";

export type PublicGallerySummary = Schemas["PublicGallerySummary"];
export type PublicGalleryDetail = Schemas["PublicGalleryDetail"];
export type PublicPhotoItem = Schemas["PublicPhotoItem"];
export type PublicExif = Schemas["PublicExif"];
export type UnlockNeeded = Schemas["UnlockNeeded"];
export type UnlockResp = Schemas["UnlockResp"];
export type AdminGallery = Schemas["AdminGallery"];
export type CreateGalleryBody = Schemas["CreateGalleryBody"];
export type PatchGalleryBody = Schemas["PatchGalleryBody"];
export type PatchPhotoMetaBody = Schemas["PatchPhotoMetaBody"];
export type WarmupStatus = Schemas["WarmupStatus"];
export type SearchCapabilities = Schemas["SearchCapabilities"];
export type GallerySearchHit = Schemas["GallerySearchHit"];
export type GallerySearchResp = Schemas["GallerySearchResp"];
export type GallerySimilarHit = Schemas["GallerySimilarHit"];
export type GallerySimilarResp = Schemas["GallerySimilarResp"];
export type AiProviderConfigView = Schemas["AiProviderConfigView"];
export type AiProviderPatch = Schemas["AiProviderPatch"];
export type AiBudgetConfig = Schemas["AiBudgetConfig"];
export type AiBudgetPatch = Schemas["AiBudgetPatch"];
export type AiModelPriceOverride = Schemas["AiModelPriceOverride"];
export type AiModelPriceEntry = Schemas["AiModelPriceEntry"];
export type AiSettingsView = Schemas["AiSettingsView"];
export type AiSettingsPatch = Schemas["AiSettingsPatch"];
export type AiModelsReq = Schemas["AiModelsReq"];
export type AiModelItem = Schemas["AiModelItem"];
export type AiModelsResp = Schemas["AiModelsResp"];
export type AiBudgetStatus = Schemas["AiBudgetStatus"];
export type AiUsageSummary = Schemas["AiUsageSummary"];
export type AiUsageDailyPoint = Schemas["AiUsageDailyPoint"];
export type AiUsageByModel = Schemas["AiUsageByModel"];
export type AiUsageByGallery = Schemas["AiUsageByGallery"];
export type AiUsageResp = Schemas["AiUsageResp"];
export type AiUsageLogItem = Schemas["AiUsageLogItem"];
export type AiLogsResp = Schemas["AiLogsResp"];
export type AiRetryLogsReq = Schemas["AiRetryLogsReq"];
export type AiRetryLogItemResult = Schemas["AiRetryLogItemResult"];
export type AiRetryLogsResp = Schemas["AiRetryLogsResp"];
export type AiEstimateResp = Schemas["AiEstimateResp"];
export type AiTestResp = Schemas["AiTestResp"];
export type AiVisionTestResult = Schemas["AiVisionTestResult"];
export type AiEmbedTestResult = Schemas["AiEmbedTestResult"];
export type AiCaptionBody = Schemas["AiCaptionBody"];
export type AiCaptionBatchBody = Schemas["AiCaptionBatchBody"];
export type AiEmbedBatchBody = Schemas["AiEmbedBatchBody"];
export type AiJobStatus = Schemas["AiJobStatus"];
export type AiConfiguredFlags = Schemas["AiConfiguredFlags"];
export type GalleryAiJobsResp = Schemas["GalleryAiJobsResp"];

export type GalleryViewMode = "wall" | "deck" | "corridor";
export type GalleryThemeMode = "light" | "dark";
export type GallerySearchMode = "hybrid" | "semantic" | "keyword";
export type GalleryMediaKind = "image" | "video" | "audio";
export type AiCaptionStyle = "editorial" | "diary" | "concise";

export const AI_STYLE_LABELS: Record<AiCaptionStyle, string> = {
  editorial: "画册风",
  diary: "温柔随笔",
  concise: "极简纪实",
};

export const AI_STYLE_OPTIONS: { value: AiCaptionStyle; label: string; desc: string }[] = [
  { value: "editorial", label: "画册风", desc: "策展质感 · 克制而富画面感" },
  { value: "diary", label: "温柔随笔", desc: "柔和细腻 · 像一封写给记忆的短笺" },
  { value: "concise", label: "极简纪实", desc: "干净凝练 · 聚焦光影与构图" },
];

export const AI_KEY_SOURCE_LABELS: Record<string, string> = {
  db: "数据库已保存",
  env: "环境变量已就绪",
  none: "未配置",
};

export const SEARCH_MODE_LABELS: Record<string, string> = {
  hybrid: "语义+关键词",
  semantic: "语义检索",
  keyword: "关键词",
};

export const RESERVED_SLUGS = new Set(["api", "admin", "s", "r", "d", "dav", "g", "new", "login"]);
export const SLUG_RE = /^[a-z0-9][a-z0-9-]{1,62}[a-z0-9]$/;

export const VIEW_LABELS: Record<GalleryViewMode, string> = {
  wall: "拼接墙",
  deck: "相纸叠卡",
  corridor: "3D 环廊",
};

export const VISIBILITY_LABELS: Record<string, string> = {
  public: "公开访问",
  password: "密码访问",
  private: "仅管理员",
};

export const SORT_ORDER_LABELS: Record<string, string> = {
  taken_desc: "拍摄时间 · 新到旧",
  taken_asc: "拍摄时间 · 旧到新",
  name_asc: "文件名 · A→Z",
  modified_desc: "修改时间 · 新到旧",
};

export const THEME_LABELS: Record<string, string> = {
  auto: "跟随系统",
  light: "暖纸白",
  dark: "暗房黑",
};

/** Guest unlock tokens stored per-tab in sessionStorage. */
const TOK_PREFIX = "dh_gallery_tok_";

export const guestTokens = {
  get(slug: string): string | null {
    try {
      const raw = sessionStorage.getItem(TOK_PREFIX + slug);
      if (!raw) return null;
      const parsed = JSON.parse(raw) as { token?: string; expiresAt?: number };
      if (!parsed.token) return null;
      if (parsed.expiresAt && Date.now() > parsed.expiresAt) {
        sessionStorage.removeItem(TOK_PREFIX + slug);
        return null;
      }
      return parsed.token;
    } catch {
      return null;
    }
  },
  set(slug: string, token: string, expiresInSec = 86400) {
    try {
      sessionStorage.setItem(
        TOK_PREFIX + slug,
        JSON.stringify({ token, expiresAt: Date.now() + expiresInSec * 1000 }),
      );
    } catch {
      // ignore private browsing quota errors
    }
  },
  clear(slug: string) {
    try {
      sessionStorage.removeItem(TOK_PREFIX + slug);
    } catch {
      // ignore
    }
  },
};

function publicHeaders(guestToken?: string | null): Record<string, string> {
  const h: Record<string, string> = {};
  const t = tokens.get();
  if (t?.access_token) h.authorization = `Bearer ${t.access_token}`;
  if (guestToken) h["x-drivehub-gallery-token"] = guestToken;
  return h;
}

/**
 * Fetch wrapper for `/api/g/*` anonymous endpoints.
 * Sends optional Bearer only if logged in, never triggers DriveHub login redirect.
 */
async function publicFetch(url: string, init: RequestInit = {}, guestToken?: string | null): Promise<Response> {
  const go = () =>
    fetch(url, {
      ...init,
      headers: {
        ...publicHeaders(guestToken),
        ...(init.headers as Record<string, string> | undefined),
      },
    });
  let res = await go();
  if (res.status === 401 && tokens.get()) {
    const clone = res.clone();
    const body = await clone.json().catch(() => null);
    // Only refresh JWT when it's not a password-gate prompt (or try once in case admin JWT expired)
    if (!body?.need_password || tokens.get()) {
      const refreshed = await refreshTokens();
      if (refreshed) res = await go();
    }
  }
  return res;
}

export async function fetchPublicGalleries(): Promise<PublicGallerySummary[]> {
  const r = await publicFetch("/api/g");
  if (!r.ok) {
    const b = await r.json().catch(() => ({}));
    throw new Error(b?.error ?? `加载展厅列表失败 (${r.status})`);
  }
  return r.json();
}

export type PublicGalleryFetchResult =
  | { kind: "ok"; data: PublicGalleryDetail; guestToken: string | null }
  | { kind: "locked"; unlock: UnlockNeeded }
  | { kind: "not_found"; message: string }
  | { kind: "error"; message: string };

export async function fetchPublicGallery(
  slug: string,
  opts: { guestToken?: string | null; includeHidden?: boolean } = {},
): Promise<PublicGalleryFetchResult> {
  const tok = opts.guestToken ?? guestTokens.get(slug);
  const q = new URLSearchParams();
  if (tok) q.set("t", tok);
  if (opts.includeHidden) q.set("include_hidden", "true");
  const qs = q.toString();
  const r = await publicFetch(`/api/g/${encodeURIComponent(slug)}${qs ? `?${qs}` : ""}`, {}, tok);
  if (r.ok) {
    const data = (await r.json()) as PublicGalleryDetail;
    return { kind: "ok", data, guestToken: tok };
  }
  const body = await r.json().catch(() => ({}));
  if (r.status === 401 && body?.need_password) {
    if (tok) guestTokens.clear(slug);
    return { kind: "locked", unlock: body as UnlockNeeded };
  }
  if (r.status === 404) {
    return { kind: "not_found", message: body?.error ?? "展厅不存在或未公开" };
  }
  return { kind: "error", message: body?.error ?? `加载失败 (${r.status})` };
}

export async function unlockPublicGallery(slug: string, password: string): Promise<UnlockResp> {
  const r = await publicFetch(`/api/g/${encodeURIComponent(slug)}/unlock`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ password }),
  });
  const body = await r.json().catch(() => ({}));
  if (!r.ok) {
    const msg =
      r.status === 429
        ? "尝试次数过多，请稍后再试"
        : r.status === 401
          ? "访问密码不正确"
          : body?.error ?? `解锁失败 (${r.status})`;
    throw new Error(msg);
  }
  const resp = body as UnlockResp;
  guestTokens.set(slug, resp.token, resp.expires_in);
  return resp;
}

export class GalleryPublicApiError extends Error {
  status: number;
  needPassword?: boolean;
  constructor(message: string, status: number, needPassword?: boolean) {
    super(message);
    this.status = status;
    this.needPassword = needPassword;
  }
}

export async function searchPublicGallery(
  slug: string,
  opts: {
    q: string;
    mode?: GallerySearchMode;
    limit?: number;
    guestToken?: string | null;
    signal?: AbortSignal;
  },
): Promise<GallerySearchResp> {
  const tok = opts.guestToken ?? guestTokens.get(slug);
  const query = opts.q.trim().slice(0, 256);
  const params = new URLSearchParams();
  params.set("q", query);
  params.set("mode", opts.mode ?? "hybrid");
  if (opts.limit != null) params.set("limit", String(opts.limit));
  if (tok) params.set("t", tok);
  const r = await publicFetch(
    `/api/g/${encodeURIComponent(slug)}/search?${params.toString()}`,
    { signal: opts.signal },
    tok,
  );
  const body = await r.json().catch(() => ({}));
  if (!r.ok) {
    if (r.status === 401 && body?.need_password) {
      if (tok) guestTokens.clear(slug);
      throw new GalleryPublicApiError("展厅访问凭证已失效，请重新输入密码解锁", 401, true);
    }
    if (r.status === 429) {
      throw new GalleryPublicApiError("检索过于频繁，请稍后再试", 429);
    }
    throw new GalleryPublicApiError(body?.error ?? `检索失败 (${r.status})`, r.status);
  }
  return body as GallerySearchResp;
}

export async function fetchSimilarPhotos(
  slug: string,
  opts: {
    rel: string;
    limit?: number;
    guestToken?: string | null;
    signal?: AbortSignal;
  },
): Promise<GallerySimilarResp> {
  const tok = opts.guestToken ?? guestTokens.get(slug);
  const params = new URLSearchParams();
  params.set("rel", opts.rel);
  if (opts.limit != null) params.set("limit", String(opts.limit));
  if (tok) params.set("t", tok);
  const r = await publicFetch(
    `/api/g/${encodeURIComponent(slug)}/similar?${params.toString()}`,
    { signal: opts.signal },
    tok,
  );
  const body = await r.json().catch(() => ({}));
  if (!r.ok) {
    if (r.status === 401 && body?.need_password) {
      if (tok) guestTokens.clear(slug);
      throw new GalleryPublicApiError("展厅访问凭证已失效，请重新输入密码解锁", 401, true);
    }
    throw new GalleryPublicApiError(body?.error ?? `查找相似照片失败 (${r.status})`, r.status);
  }
  return body as GallerySimilarResp;
}

/**
 * Appends `t` (guest token) or `access_token` (admin JWT for private/password/hidden assets)
 * to `<img>` / `<a>` URLs since HTML media tags do not send Authorization headers.
 */
export function withGalleryImgAuth(
  url: string | null | undefined,
  opts: { guestToken?: string | null; needsAdminAuth?: boolean } = {},
): string {
  if (!url) return "";
  try {
    const u = new URL(url, window.location.origin);
    if (opts.guestToken && !u.searchParams.has("t")) {
      u.searchParams.set("t", opts.guestToken);
    }
    if (opts.needsAdminAuth && !u.searchParams.has("access_token")) {
      const t = tokens.get();
      if (t?.access_token) u.searchParams.set("access_token", t.access_token);
    }
    return u.pathname + u.search;
  } catch {
    return url;
  }
}

/** Silently checks whether the current browser session is an authenticated DriveHub user.
 *  Anonymous visitors (no localStorage token) perform ZERO network requests. */
export async function checkLoggedInAdminHint(): Promise<boolean> {
  if (!tokens.get()?.access_token) return false;
  try {
    const s = await call<{ me: { id: number } | null }>("GET", "/api/auth/status");
    return Boolean(s?.me);
  } catch {
    return false;
  }
}

// ---- Admin APIs (`/api/galleries/*`) ----

export const galleryAdmin = {
  list: () => call<AdminGallery[]>("GET", "/api/galleries"),
  get: (id: number) => call<AdminGallery>("GET", `/api/galleries/${id}`),
  create: (body: CreateGalleryBody) => call<AdminGallery>("POST", "/api/galleries", body),
  patch: (id: number, body: PatchGalleryBody) => call<AdminGallery>("PATCH", `/api/galleries/${id}`, body),
  remove: (id: number) => call<{ ok: boolean }>("DELETE", `/api/galleries/${id}`),
  warmupStart: (id: number) => call<WarmupStatus>("POST", `/api/galleries/${id}/warmup`),
  warmupStatus: (id: number) => call<WarmupStatus>("GET", `/api/galleries/${id}/warmup`),
  patchPhotoMeta: (id: number, body: PatchPhotoMetaBody) =>
    call<PublicPhotoItem>("PATCH", `/api/galleries/${id}/photo-meta`, body),
  aiCaption: (id: number, body: AiCaptionBody) =>
    call<PublicPhotoItem>("POST", `/api/galleries/${id}/ai/caption`, body),
  aiCaptionBatch: (id: number, body: AiCaptionBatchBody = {}) =>
    call<AiJobStatus>("POST", `/api/galleries/${id}/ai/caption-batch`, body),
  aiEmbedBatch: (id: number, body: AiEmbedBatchBody = {}) =>
    call<AiJobStatus>("POST", `/api/galleries/${id}/ai/embed-batch`, body),
  aiEstimate: (
    id: number,
    params: { task: "caption" | "embed"; overwrite?: boolean; force?: boolean },
  ) => {
    const q = new URLSearchParams({ task: params.task });
    if (params.overwrite) q.set("overwrite", "true");
    if (params.force) q.set("force", "true");
    return call<AiEstimateResp>("GET", `/api/galleries/${id}/ai/estimate?${q.toString()}`);
  },
  aiJobs: (id: number) => call<GalleryAiJobsResp>("GET", `/api/galleries/${id}/ai/jobs`),
};

export const aiAdmin = {
  getSettings: () => call<AiSettingsView>("GET", "/api/admin/ai/settings"),
  putSettings: (patch: AiSettingsPatch) => call<AiSettingsView>("PUT", "/api/admin/ai/settings", patch),
  fetchModels: (body: AiModelsReq) => call<AiModelsResp>("POST", "/api/admin/ai/models", body),
  test: () => call<AiTestResp>("POST", "/api/admin/ai/test"),
  getUsage: (params: {
    range?: "today" | "7d" | "30d" | "all";
    task_type?: string;
    model?: string;
    gallery_id?: number;
  } = {}) => {
    const q = new URLSearchParams();
    if (params.range) q.set("range", params.range);
    if (params.task_type && params.task_type !== "all") q.set("task_type", params.task_type);
    if (params.model && params.model !== "all") q.set("model", params.model);
    if (params.gallery_id != null) q.set("gallery_id", String(params.gallery_id));
    const qs = q.toString();
    return call<AiUsageResp>("GET", `/api/admin/ai/usage${qs ? `?${qs}` : ""}`);
  },
  getLogs: (params: {
    limit?: number;
    status?: string;
    gallery_id?: number;
    task_type?: string;
  } = {}) => {
    const q = new URLSearchParams();
    if (params.limit != null) q.set("limit", String(params.limit));
    if (params.status && params.status !== "all") q.set("status", params.status);
    if (params.gallery_id != null) q.set("gallery_id", String(params.gallery_id));
    if (params.task_type && params.task_type !== "all") q.set("task_type", params.task_type);
    const qs = q.toString();
    return call<AiLogsResp>("GET", `/api/admin/ai/logs${qs ? `?${qs}` : ""}`);
  },
  retryLogs: (logIds: number[]) =>
    call<AiRetryLogsResp>("POST", "/api/admin/ai/logs/retry", { log_ids: logIds }),
};

// ---- Display & Formatting Helpers ----

export function beautifyFilename(name: string): string {
  const base = name.replace(/\.[^.]+$/, "");
  const cleaned = base.replace(/[_-]+/g, " ").replace(/\s+/g, " ").trim();
  if (!cleaned) return name;
  // Title-case purely ASCII lowercase words while preserving CJK / mixed casing
  if (/^[a-z0-9 ]+$/.test(cleaned)) {
    return cleaned.replace(/\b[a-z]/g, (ch) => ch.toUpperCase());
  }
  return cleaned;
}

export function photoDisplayTitle(item: PublicPhotoItem): string {
  return item.title?.trim() || beautifyFilename(item.name);
}

export function formatTakenDate(unixSec: number | null | undefined): string {
  if (!unixSec) return "";
  const d = new Date(unixSec * 1000);
  if (Number.isNaN(d.getTime())) return "";
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, "0");
  const day = String(d.getDate()).padStart(2, "0");
  return `${y}.${m}.${day}`;
}

export function formatExifTokens(exif: PublicExif | null | undefined): string[] {
  if (!exif) return [];
  const out: string[] = [];
  const make = exif.camera_make?.trim() ?? "";
  const model = exif.camera_model?.trim() ?? "";
  if (model) {
    if (make && !model.toLowerCase().startsWith(make.toLowerCase())) {
      out.push(`${make} ${model}`);
    } else {
      out.push(model);
    }
  } else if (make) {
    out.push(make);
  }
  if (exif.lens_model?.trim()) out.push(exif.lens_model.trim());
  if (exif.focal_length?.trim()) out.push(exif.focal_length.trim());
  if (exif.aperture?.trim()) out.push(exif.aperture.trim());
  if (exif.shutter_speed?.trim()) out.push(exif.shutter_speed.trim());
  if (exif.iso != null && exif.iso > 0) out.push(`ISO ${exif.iso}`);
  return out;
}

export function hexToRgbTuple(hex: string | null | undefined): [number, number, number] | null {
  if (!hex) return null;
  const m = /^#?([0-9a-f]{6})$/i.exec(hex.trim());
  if (!m) return null;
  const n = parseInt(m[1], 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}

export function isValidSlug(slug: string): boolean {
  return SLUG_RE.test(slug) && !RESERVED_SLUGS.has(slug);
}

export function suggestSlug(pathOrName: string): string {
  const seg = pathOrName.split("/").filter(Boolean).slice(-1)[0] ?? "gallery";
  const ascii = seg
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 56);
  if (ascii.length >= 3 && isValidSlug(ascii)) return ascii;
  // Deterministic short hash fallback for non-ASCII / short / reserved folder names
  let h = 2166136261;
  for (let i = 0; i < pathOrName.length; i++) {
    h ^= pathOrName.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  const suffix = (h >>> 0).toString(36).slice(0, 5);
  const prefix = ascii && /^[a-z0-9]/.test(ascii) ? `${ascii}-` : "album-";
  const candidate = `${prefix}${suffix}`.replace(/^-+|-+$/g, "").slice(0, 60);
  return isValidSlug(candidate) ? candidate : `album-${suffix}`;
}

export function galleryPublicUrl(slug: string): string {
  return `${window.location.origin}/g/${encodeURIComponent(slug)}`;
}

export function useReducedMotion(): boolean {
  const [reduced, setReduced] = useState(() =>
    typeof window !== "undefined" ? window.matchMedia("(prefers-reduced-motion: reduce)").matches : false,
  );
  useEffect(() => {
    const mq = window.matchMedia("(prefers-reduced-motion: reduce)");
    const sync = () => setReduced(mq.matches);
    sync();
    mq.addEventListener("change", sync);
    return () => mq.removeEventListener("change", sync);
  }, []);
  return reduced;
}
