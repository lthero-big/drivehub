// Typed API client, authenticated media URLs, batch launch handoff, and global background
// job tracker for One-Click Film (RHEA-988).
import { useEffect, useSyncExternalStore } from "react";
import { call, tokens } from "./api";
import {
  isFilmJobActive,
  type DecoKind,
  type FilmAiMeta,
  type GradeKind,
  type LayoutKind,
  type OverlayKind,
  type RerenderMode,
  type TextColor,
  type TextStyle,
} from "./filmHelpers";
import { toast } from "../ui/ui";

export interface AiBudgetStatus {
  daily_limit_usd: number;
  monthly_limit_usd: number;
  today_cost_usd: number;
  month_cost_usd: number;
  daily_remaining_usd?: number | null;
  monthly_remaining_usd?: number | null;
  daily_exceeded: boolean;
  monthly_exceeded: boolean;
  blocked: boolean;
}

export interface FilmAiConfig {
  ai_configured: boolean;
  provider: string;
  model: string;
  music_compose_configured: boolean;
  music_provider: string;
  music_model: string;
  music_estimated_cost_usd: number;
  budget: AiBudgetStatus;
}

export interface TemplateShot {
  section: string;
  layout: LayoutKind;
  photos: number;
  beats: number;
  transition: string;
  motion: string;
  beat_pulse?: boolean;
  rewind?: boolean;
  pick?: string | null;
  caption?: boolean;
}

export interface CaptionSlotSpec {
  id: string;
  start_beat: number;
  end_beat: number;
  max_chars: number;
  default_text: string;
  style: TextStyle;
  color: TextColor;
  deco: DecoKind;
  anchor_x: number;
  anchor_y: number;
  font_size: number;
  tilt_deg: number;
  max_width: number;
  stagger_speed: number;
  is_side_note: boolean;
}

export interface FilmTemplate {
  schema_version: number;
  id: string;
  name: string;
  description: string;
  bpm: number;
  music_prompt?: string | null;
  grade: GradeKind;
  overlay: OverlayKind[];
  text_styles: TextStyle[];
  sections?: { name: string; beats: number }[];
  shots: TemplateShot[];
  caption_slots: CaptionSlotSpec[];
  why?: string | null;
  ai_designed?: boolean;
}

export interface TemplateListItem {
  id: string;
  name: string;
  description: string;
  builtin: boolean;
  bpm: number;
  total_beats: number;
  unique_photo_slots: number;
  estimated_duration_secs: number;
  grade: GradeKind;
  overlay: OverlayKind[];
  text_styles: TextStyle[];
  definition: FilmTemplate;
}

export interface TemplateValidationSummary {
  valid: boolean;
  total_beats: number;
  unique_photo_slots: number;
  estimated_duration_secs: number;
  errors: string[];
}

export interface DesignTemplateResponse {
  template: FilmTemplate;
  validation: TemplateValidationSummary;
  model: string;
  estimated_cost_usd: number;
  ai_generated: boolean;
}

export interface MusicTrack {
  id: string;
  title: string;
  description: string;
  bpm: number;
  duration_secs: number;
  is_test: boolean;
  suggested_template?: string | null;
  source?: string | null;
  is_ai_generated: boolean;
  has_c2pa: boolean;
  synthid_watermarked: boolean;
  beats: number[];
  sections: { name: string; start_secs: number; end_secs: number }[];
}

export interface MusicComposeEstimate {
  configured: boolean;
  provider: string;
  model: string;
  api_revision: string;
  estimated_cost_usd: number;
  currency: string;
  budget: AiBudgetStatus;
  would_exceed_budget: boolean;
  warning?: string | null;
}

export interface ComposeMusicResponse {
  track: MusicTrack;
  idempotency_key: string;
  reused_idempotency: boolean;
  fallback_used: boolean;
  alignment_ok: boolean;
  charged: boolean;
  charged_cost_usd: number;
  detected_bpm?: number | null;
  generated_track_id?: string | null;
  model?: string | null;
  provider?: string | null;
  notice?: string | null;
}

export interface FilmMonthBucket {
  month: string;
  count: number;
  indexed_count: number;
  sufficient: boolean;
  missing: number;
}

export interface FilmMonthsResponse {
  path: string;
  total_photos: number;
  indexed_photos: number;
  uses_mtime_fallback: boolean;
  gallery_id?: number | null;
  gallery_title?: string | null;
  months: FilmMonthBucket[];
}

export interface FilmJobSummary {
  id: number;
  owner_id: number;
  source_job_id?: number | null;
  title: string;
  template_id: string;
  music_id: string;
  status: string;
  stage: string;
  progress: number;
  queue_position?: number | null;
  output_size?: number | null;
  duration_secs?: number | null;
  width?: number | null;
  height?: number | null;
  fps?: number | null;
  loudness_lufs?: number | null;
  true_peak_dbtp?: number | null;
  error_code?: string | null;
  error_message?: string | null;
  video_url?: string | null;
  ai_meta?: FilmAiMeta | null;
  created_at: number;
  started_at?: number | null;
  finished_at?: number | null;
  updated_at: number;
}

export interface PlanPhoto {
  path: string;
  taken_at?: number | null;
  width: number;
  height: number;
  quality_score: number;
  force_frame?: boolean;
}

export interface PlanShot {
  index: number;
  section: string;
  layout: LayoutKind;
  photo_indices: number[];
  start_beat: number;
  end_beat: number;
  start_secs: number;
  end_secs: number;
  start_frame: number;
  end_frame: number;
  transition: string;
  motion: string;
  beat_pulse: boolean;
  rewind: boolean;
  framed: boolean;
}

export interface PlanCaption {
  id: string;
  text: string;
  style: TextStyle;
  color: TextColor;
  deco: DecoKind;
  start_beat: number;
  end_beat: number;
  start_secs: number;
  end_secs: number;
  anchor_x: number;
  anchor_y: number;
  font_size: number;
  tilt_deg: number;
  max_width: number;
  stagger_speed: number;
  is_side_note: boolean;
}

export interface FilmPlan {
  schema_version: number;
  seed: number;
  template_id: string;
  template: FilmTemplate;
  music_id: string;
  music_bpm: number;
  music_is_test: boolean;
  total_frames: number;
  duration_secs: number;
  date_label: string;
  photos: PlanPhoto[];
  candidate_paths: string[];
  shots: PlanShot[];
  captions: PlanCaption[];
  reused_photos?: { photo_path: string; shot_index: number; reason: string }[];
  skipped_corrupt_photos?: string[];
  ai_meta?: FilmAiMeta | null;
}

export interface FilmJobDetail extends FilmJobSummary {
  plan?: FilmPlan | null;
}

export interface CaptionOverride {
  text?: string;
  style?: TextStyle;
  color?: TextColor;
  deco?: DecoKind;
}

export interface SaveFilmResponse {
  path: string;
  name: string;
  size: number;
}

export const filmApi = {
  aiConfig: () => call<FilmAiConfig>("GET", "/api/films/ai/config"),
  months: (path: string) =>
    call<FilmMonthsResponse>("GET", `/api/films/months?path=${encodeURIComponent(path)}`),
  templates: () => call<{ templates: TemplateListItem[] }>("GET", "/api/films/templates"),
  saveTemplate: (template: FilmTemplate, name?: string) =>
    call<TemplateListItem>("POST", "/api/films/templates", { template, name }),
  updateTemplate: (id: string, body: { name?: string; description?: string }) =>
    call<TemplateListItem>("PATCH", `/api/films/templates/${encodeURIComponent(id)}`, body),
  deleteTemplate: (id: string) =>
    call<void>("DELETE", `/api/films/templates/${encodeURIComponent(id)}`),
  designTemplate: (body: { prompt: string; preferred_bpm?: number; music_id?: string }) =>
    call<DesignTemplateResponse>("POST", "/api/films/templates/design", body),
  validateTemplate: (template: FilmTemplate, music_id?: string) =>
    call<TemplateValidationSummary>("POST", "/api/films/templates/validate", { template, music_id }),
  music: () => call<{ tracks: MusicTrack[] }>("GET", "/api/films/music"),
  composeEstimate: () => call<MusicComposeEstimate>("GET", "/api/films/music/compose/estimate"),
  composeMusic: (body: {
    idempotency_key: string;
    template_id?: string;
    template?: FilmTemplate;
    prompt_hint?: string;
    film_job_id?: number;
  }) => call<ComposeMusicResponse>("POST", "/api/films/music/compose", body),
  list: (limit = 50) => call<{ items: FilmJobSummary[] }>("GET", `/api/films?limit=${limit}`),
  create: (body: {
    title?: string;
    template_id?: string;
    template?: FilmTemplate;
    music_id?: string;
    photo_paths?: string[];
    source_dir?: string;
    month?: string;
    use_ai?: boolean;
    template_is_ai?: boolean;
    idempotency_key?: string;
  }) => call<FilmJobSummary>("POST", "/api/films", body),
  get: (id: number) => call<FilmJobDetail>("GET", `/api/films/${id}`),
  cancel: (id: number) =>
    call<{ id: number; status: string; cancelled: boolean }>("POST", `/api/films/${id}/cancel`),
  rerender: (
    id: number,
    body: {
      title?: string;
      template_id?: string;
      music_id?: string;
      seed?: number;
      captions?: Record<string, CaptionOverride>;
      photo_swaps?: { index: number; new_path: string }[];
      mode?: RerenderMode;
      use_ai?: boolean;
      rotate_music?: boolean;
    },
  ) => call<FilmJobSummary>("POST", `/api/films/${id}/rerender`, body),
  retry: (id: number) => call<FilmJobSummary>("POST", `/api/films/${id}/retry`),
  save: (id: number, body: { dir: string; filename?: string; overwrite?: boolean }) =>
    call<SaveFilmResponse>("POST", `/api/films/${id}/save`, body),
  remove: (id: number) => call<void>("DELETE", `/api/films/${id}`),
};

/** Authenticated MP4 streaming/download URL for `<video>` / `VideoPlayer` / `<a download>`. */
export function filmVideoUrl(id: number, opts: { download?: boolean } = {}): string {
  const q = new URLSearchParams();
  const t = tokens.get();
  if (t) q.set("access_token", t.access_token);
  if (opts.download) q.set("dl", "1");
  const qs = q.toString();
  return `/api/films/${id}/video${qs ? `?${qs}` : ""}`;
}

/** Authenticated audio streaming URL for track preview `<audio>`. */
export function filmMusicAudioUrl(id: string): string {
  const q = new URLSearchParams();
  const t = tokens.get();
  if (t) q.set("access_token", t.access_token);
  const qs = q.toString();
  return `/api/films/music/${encodeURIComponent(id)}/audio${qs ? `?${qs}` : ""}`;
}

// ---- Batch launch handoff (FileBrowser / Gallery -> Films studio) ----------

export interface FilmLaunchPayload {
  mode: "month" | "manual";
  sourceDir?: string;
  photoPaths?: string[];
  month?: string;
  seq: number;
}

let launchPayload: FilmLaunchPayload | null = null;
let launchSeq = 0;
const launchListeners = new Set<() => void>();

export const filmLaunch = {
  send(p: Omit<FilmLaunchPayload, "seq">) {
    launchPayload = { ...p, seq: ++launchSeq };
    launchListeners.forEach((l) => l());
  },
  peek(): FilmLaunchPayload | null {
    return launchPayload;
  },
  consume(seq: number) {
    if (launchPayload?.seq === seq) {
      launchPayload = null;
    }
  },
  subscribe(l: () => void) {
    launchListeners.add(l);
    return () => void launchListeners.delete(l);
  },
};

// ---- First-time AI privacy notice persistence ------------------------------

const NOTICE_KEY = "dh_film_ai_notice_ack_v1";
const USE_AI_KEY = "dh_film_use_ai_v1";

export const filmNotice = {
  isAcked(): boolean {
    try {
      return localStorage.getItem(NOTICE_KEY) === "1";
    } catch {
      return false;
    }
  },
  ack() {
    try {
      localStorage.setItem(NOTICE_KEY, "1");
    } catch {
      // ignore storage errors
    }
  },
  getUseAiPref(): boolean {
    try {
      const v = localStorage.getItem(USE_AI_KEY);
      return v === null ? true : v === "1";
    } catch {
      return true;
    }
  },
  setUseAiPref(on: boolean) {
    try {
      localStorage.setItem(USE_AI_KEY, on ? "1" : "0");
    } catch {
      // ignore storage errors
    }
  },
};

// ---- Global background film job tracker (survives route switches & reloads) -

interface FilmTrackerState {
  jobs: FilmJobSummary[];
  loaded: boolean;
  loading: boolean;
  error: string | null;
}

const SEEN_DONE_KEY = "dh_film_seen_terminal_v1";

function loadSeenTerminal(): Set<number> {
  try {
    const raw = sessionStorage.getItem(SEEN_DONE_KEY);
    if (!raw) return new Set();
    const arr = JSON.parse(raw);
    return new Set(Array.isArray(arr) ? arr.filter((n) => typeof n === "number") : []);
  } catch {
    return new Set();
  }
}

function saveSeenTerminal(s: Set<number>) {
  try {
    sessionStorage.setItem(SEEN_DONE_KEY, JSON.stringify([...s].slice(-100)));
  } catch {
    // ignore
  }
}

let trackerState: FilmTrackerState = { jobs: [], loaded: false, loading: false, error: null };
const trackerListeners = new Set<() => void>();
let pollTimer: number | null = null;
let prevStatuses = new Map<number, string>();
let seenTerminal = loadSeenTerminal();
let trackerEnabled = false;
let inflightRefresh: Promise<FilmJobSummary[]> | null = null;

function emitTracker() {
  trackerListeners.forEach((l) => l());
}

function schedulePoll() {
  if (pollTimer !== null) {
    window.clearTimeout(pollTimer);
    pollTimer = null;
  }
  if (!trackerEnabled) return;
  const hasActive = trackerState.jobs.some((j) => isFilmJobActive(j.status));
  if (!hasActive) return;
  pollTimer = window.setTimeout(() => {
    pollTimer = null;
    void filmTracker.refresh();
  }, 1800);
}

export const filmTracker = {
  getState(): FilmTrackerState {
    return trackerState;
  },
  subscribe(l: () => void) {
    trackerListeners.add(l);
    return () => void trackerListeners.delete(l);
  },
  setEnabled(on: boolean) {
    if (trackerEnabled === on) return;
    trackerEnabled = on;
    if (!on) {
      if (pollTimer !== null) {
        window.clearTimeout(pollTimer);
        pollTimer = null;
      }
      prevStatuses = new Map();
      trackerState = { jobs: [], loaded: false, loading: false, error: null };
      emitTracker();
    } else {
      void filmTracker.refresh();
    }
  },
  noteCreated(job: FilmJobSummary) {
    prevStatuses.set(job.id, job.status);
    const rest = trackerState.jobs.filter((j) => j.id !== job.id);
    trackerState = { ...trackerState, jobs: [job, ...rest], loaded: true };
    emitTracker();
    schedulePoll();
  },
  noteRemoved(id: number) {
    prevStatuses.delete(id);
    trackerState = { ...trackerState, jobs: trackerState.jobs.filter((j) => j.id !== id) };
    emitTracker();
  },
  async refresh(): Promise<FilmJobSummary[]> {
    if (!trackerEnabled) return [];
    if (inflightRefresh) return inflightRefresh;
    trackerState = { ...trackerState, loading: !trackerState.loaded };
    emitTracker();
    inflightRefresh = filmApi
      .list(60)
      .then((res) => {
        const items = res.items ?? [];
        const firstLoad = !trackerState.loaded;
        for (const j of items) {
          const prev = prevStatuses.get(j.id);
          if (!firstLoad && prev && isFilmJobActive(prev) && !isFilmJobActive(j.status) && !seenTerminal.has(j.id)) {
            seenTerminal.add(j.id);
            saveSeenTerminal(seenTerminal);
            if (j.status === "done") {
              toast.ok(`短片「${j.title}」已生成完成`);
            } else if (j.status === "failed") {
              toast.err(`短片「${j.title}」生成失败：${j.error_message || "请重试"}`);
            }
          } else if (firstLoad && !isFilmJobActive(j.status)) {
            seenTerminal.add(j.id);
          }
          prevStatuses.set(j.id, j.status);
        }
        if (firstLoad) saveSeenTerminal(seenTerminal);
        trackerState = { jobs: items, loaded: true, loading: false, error: null };
        emitTracker();
        schedulePoll();
        return items;
      })
      .catch((e: unknown) => {
        const msg = e instanceof Error ? e.message : "加载成片任务失败";
        trackerState = { ...trackerState, loaded: true, loading: false, error: msg };
        emitTracker();
        return trackerState.jobs;
      })
      .finally(() => {
        inflightRefresh = null;
      });
    return inflightRefresh;
  },
};

export function useFilmTracker(enabled = true) {
  useEffect(() => {
    filmTracker.setEnabled(enabled);
  }, [enabled]);
  return useSyncExternalStore(filmTracker.subscribe, filmTracker.getState);
}
