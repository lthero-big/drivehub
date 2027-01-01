// Film detail workspace: live progress/cancel, failed/cancelled retry, portrait VideoPlayer,
// AI provenance disclosure, save to DriveHub (DirPicker), share (existing ShareDialog),
// line-by-line caption/style editing, photo swapping, and "换一版" rerender modes.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertCircle,
  ArrowLeft,
  CheckCircle2,
  Download,
  FolderOutput,
  Image as ImageIcon,
  Loader2,
  RefreshCw,
  Share2,
  Shuffle,
  Sparkles,
  Trash2,
  Type,
  X,
} from "lucide-react";
import type { FsItem } from "../lib/api";
import { useApp } from "../lib/app";
import {
  checkTemplateMusicCompatibility,
  DECO_OPTIONS,
  filmStageMeta,
  formatCaptionSlotRole,
  formatProvenanceSummary,
  formatUsd,
  isFilmJobActive,
  resolveDetailUseAi,
  TEXT_COLOR_OPTIONS,
  TEXT_STYLE_OPTIONS,
  validateCaptionText,
  type DecoKind,
  type RerenderMode,
  type TextColor,
  type TextStyle,
} from "../lib/filmHelpers";
import {
  filmApi,
  filmNotice,
  filmTracker,
  filmVideoUrl,
  type CaptionOverride,
  type FilmJobDetail,
  type FilmJobSummary,
  type MusicTrack,
} from "../lib/films";
import { baseName, cx, errMsg, fmtSize, fmtTime, parentOf } from "../lib/util";
import { Badge, Button, ConfirmButton, Input, Select, Spinner, Switch, Tabs, toast } from "../ui/ui";
import { DirPicker } from "./DirPicker";
import { FilmPhotoPickerModal } from "./FilmPhotoPickerModal";
import { FilmPhotoThumb } from "./FilmPhotoThumb";
import { VideoPlayer } from "./MediaPlayer";
import { ShareDialog } from "./ShareDialog";

type EditTab = "captions" | "photos" | "variant";

interface CaptionDraft {
  text: string;
  style: TextStyle;
  color: TextColor;
  deco: DecoKind;
}

export function FilmDetailView({
  jobId,
  liveSummary,
  tracks,
  aiConfigLoaded,
  aiConfigured,
  onBack,
  onOpenJob,
  onDeleted,
}: {
  jobId: number;
  liveSummary?: FilmJobSummary | null;
  tracks: MusicTrack[];
  aiConfigLoaded: boolean;
  aiConfigured: boolean;
  onBack: () => void;
  onOpenJob: (id: number) => void;
  onDeleted: (id: number) => void;
}) {
  const { bumpFs } = useApp();
  const [detail, setDetail] = useState<FilmJobDetail | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadErr, setLoadErr] = useState<string | null>(null);
  const [editTab, setEditTab] = useState<EditTab>("captions");

  // Caption draft edits keyed by slot id
  const [captionDrafts, setCaptionDrafts] = useState<Record<string, CaptionDraft>>({});
  // Photo swaps keyed by index in plan.photos
  const [photoSwaps, setPhotoSwaps] = useState<Record<number, string>>({});
  const [swapPickerIdx, setSwapPickerIdx] = useState<number | null>(null);

  // Rerender ("换一版") options — default follows user's saved AI preference once aiConfig loads,
  // and never overwrites an explicit manual toggle.
  const [variantMusicId, setVariantMusicId] = useState<string>("");
  const variantAiTouchedRef = useRef(false);
  const [variantUseAi, setVariantUseAi] = useState<boolean>(() =>
    resolveDetailUseAi({
      aiConfigLoaded,
      aiConfigured,
      savedPref: filmNotice.getSavedUseAiPref(),
      jobUsedAi: liveSummary?.ai_meta?.used_ai,
      userTouched: false,
      currentValue: false,
    }),
  );

  useEffect(() => {
    variantAiTouchedRef.current = false;
  }, [jobId]);

  useEffect(() => {
    const jobUsedAi = detail?.ai_meta?.used_ai ?? detail?.plan?.ai_meta?.used_ai ?? liveSummary?.ai_meta?.used_ai;
    setVariantUseAi((cur) =>
      resolveDetailUseAi({
        aiConfigLoaded,
        aiConfigured,
        savedPref: filmNotice.getSavedUseAiPref(),
        jobUsedAi,
        userTouched: variantAiTouchedRef.current,
        currentValue: cur,
      }),
    );
  }, [aiConfigLoaded, aiConfigured, detail?.ai_meta?.used_ai, detail?.plan?.ai_meta?.used_ai, liveSummary?.ai_meta?.used_ai, jobId]);

  // Save & Share state
  const [saveDirOpen, setSaveDirOpen] = useState(false);
  const [shareAfterSave, setShareAfterSave] = useState(false);
  const [saving, setSaving] = useState(false);
  const [savedItem, setSavedItem] = useState<FsItem | null>(null);
  const [sharingItems, setSharingItems] = useState<FsItem[]>([]);

  // Action busy locks (prevents rapid double-clicks)
  const [rerendering, setRerendering] = useState(false);
  const rerenderLockRef = useRef(false);
  const [cancelling, setCancelling] = useState(false);
  const [retrying, setRetrying] = useState(false);
  const retryLockRef = useRef(false);

  const loadDetail = useCallback(async (id: number) => {
    setLoadErr(null);
    try {
      const d = await filmApi.get(id);
      setDetail(d);
      if (d.plan) {
        const initCaps: Record<string, CaptionDraft> = {};
        for (const c of d.plan.captions) {
          initCaps[c.id] = { text: c.text, style: c.style, color: c.color, deco: c.deco };
        }
        setCaptionDrafts(initCaps);
        setPhotoSwaps({});
        setVariantMusicId(d.plan.music_id);
      }
    } catch (e) {
      setLoadErr(errMsg(e));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    setLoading(true);
    setSavedItem(null);
    setSharingItems([]);
    void loadDetail(jobId);
  }, [jobId, loadDetail]);

  // Reload full detail (including plan) when live status transitions to done/failed/cancelled
  const prevLiveStatusRef = useRef<string | undefined>(liveSummary?.status);
  useEffect(() => {
    const cur = liveSummary?.status;
    if (cur && prevLiveStatusRef.current && cur !== prevLiveStatusRef.current) {
      void loadDetail(jobId);
    }
    prevLiveStatusRef.current = cur;
  }, [liveSummary?.status, jobId, loadDetail]);

  const job: FilmJobSummary | null = liveSummary ?? detail;
  const plan = detail?.plan ?? null;
  const stageMeta = job ? filmStageMeta(job.status, job.stage, job.queue_position) : null;
  const provenance = useMemo(() => formatProvenanceSummary(job?.ai_meta ?? plan?.ai_meta), [job?.ai_meta, plan?.ai_meta]);

  // Build slot max_chars lookup from plan.template
  const slotMaxChars = useMemo(() => {
    const map = new Map<string, number>();
    for (const s of plan?.template.caption_slots ?? []) {
      map.set(s.id, s.max_chars);
    }
    return map;
  }, [plan]);

  // Detect changed captions & validation errors
  const { changedCaptions, captionErrors } = useMemo(() => {
    const changed: Record<string, CaptionOverride> = {};
    const errs: Record<string, string> = {};
    if (!plan) return { changedCaptions: changed, captionErrors: errs };
    for (const orig of plan.captions) {
      const draft = captionDrafts[orig.id];
      if (!draft) continue;
      const maxC = slotMaxChars.get(orig.id) ?? 40;
      const vErr = validateCaptionText(draft.text, maxC);
      if (vErr) errs[orig.id] = vErr;
      if (
        draft.text !== orig.text ||
        draft.style !== orig.style ||
        draft.color !== orig.color ||
        draft.deco !== orig.deco
      ) {
        changed[orig.id] = {
          text: draft.text,
          style: draft.style,
          color: draft.color,
          deco: draft.deco,
        };
      }
    }
    return { changedCaptions: changed, captionErrors: errs };
  }, [plan, captionDrafts, slotMaxChars]);

  const changedCaptionCount = Object.keys(changedCaptions).length;
  const hasCaptionErrors = Object.keys(captionErrors).length > 0;
  const swapCount = Object.keys(photoSwaps).length;

  const videoFsItem = useMemo<FsItem | null>(() => {
    if (!job) return null;
    return {
      name: `${job.title}.mp4`,
      path: `/__film__/${job.id}.mp4`,
      is_dir: false,
      size: job.output_size ?? 0,
      modified_unix: job.updated_at,
    };
  }, [job]);

  const handleCancel = async () => {
    if (!job || cancelling) return;
    setCancelling(true);
    try {
      await filmApi.cancel(job.id);
      toast.info("已取消生成任务");
      await filmTracker.refresh();
      await loadDetail(job.id);
    } catch (e) {
      toast.err(errMsg(e));
    } finally {
      setCancelling(false);
    }
  };

  const handleRetry = async () => {
    if (!job || retryLockRef.current) return;
    retryLockRef.current = true;
    setRetrying(true);
    try {
      const created = await filmApi.retry(job.id);
      filmTracker.noteCreated(created);
      toast.ok(`已重新排队生成「${created.title}」`);
      onOpenJob(created.id);
    } catch (e) {
      toast.err(errMsg(e));
    } finally {
      retryLockRef.current = false;
      setRetrying(false);
    }
  };

  const handleDelete = async () => {
    if (!job) return;
    try {
      await filmApi.remove(job.id);
      filmTracker.noteRemoved(job.id);
      toast.ok("已删除成片");
      onDeleted(job.id);
    } catch (e) {
      toast.err(errMsg(e));
    }
  };

  const submitRerender = async (mode: RerenderMode, opts?: { rotateMusic?: boolean }) => {
    if (!job || rerenderLockRef.current) return;
    if (mode === "patch" && hasCaptionErrors) {
      toast.err("请先修正超出字数上限或含非法字符的文案");
      return;
    }
    rerenderLockRef.current = true;
    setRerendering(true);
    try {
      const body: Parameters<typeof filmApi.rerender>[1] = { mode };
      if (mode === "patch") {
        if (changedCaptionCount > 0) body.captions = changedCaptions;
        if (swapCount > 0) {
          body.photo_swaps = Object.entries(photoSwaps).map(([idx, new_path]) => ({
            index: Number(idx),
            new_path,
          }));
        }
        if (variantMusicId && plan && variantMusicId !== plan.music_id) {
          body.music_id = variantMusicId;
        }
      } else {
        body.use_ai = aiConfigured ? variantUseAi : false;
        if (variantMusicId && plan && variantMusicId !== plan.music_id) {
          body.music_id = variantMusicId;
        } else if (opts?.rotateMusic) {
          body.rotate_music = true;
        }
      }
      const next = await filmApi.rerender(job.id, body);
      filmTracker.noteCreated(next);
      toast.ok("已创建新版本并加入渲染队列（旧版已保留）");
      onOpenJob(next.id);
    } catch (e) {
      toast.err(errMsg(e));
    } finally {
      rerenderLockRef.current = false;
      setRerendering(false);
    }
  };

  const handleSaveToDir = async (dir: string) => {
    if (!job || saving) return;
    setSaveDirOpen(false);
    setSaving(true);
    try {
      const res = await filmApi.save(job.id, { dir });
      bumpFs();
      const item: FsItem = {
        name: res.name,
        path: res.path,
        is_dir: false,
        size: res.size,
      };
      setSavedItem(item);
      toast.ok(`已保存到网盘：${res.path}`);
      if (shareAfterSave) {
        setShareAfterSave(false);
        setSharingItems([item]);
      }
    } catch (e) {
      setShareAfterSave(false);
      toast.err(errMsg(e));
    } finally {
      setSaving(false);
    }
  };

  const handleShareClick = () => {
    if (savedItem) {
      setSharingItems([savedItem]);
      return;
    }
    setShareAfterSave(true);
    setSaveDirOpen(true);
  };

  if (loading && !job) {
    return (
      <div className="flex items-center justify-center py-20">
        <Spinner />
      </div>
    );
  }

  if (loadErr && !job) {
    return (
      <div className="space-y-4">
        <Button variant="ghost" size="sm" onClick={onBack}>
          <ArrowLeft className="size-4" /> 返回列表
        </Button>
        <div className="rounded-2xl border border-danger/30 bg-danger/10 p-5 text-sm text-danger">
          {loadErr}
        </div>
      </div>
    );
  }

  if (!job || !stageMeta) return null;

  const pct = Math.round(Math.max(0, Math.min(1, job.progress)) * 100);
  const active = isFilmJobActive(job.status);

  return (
    <div className="space-y-5" data-film-detail={String(job.id)}>
      {/* Top breadcrumb & actions */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex min-w-0 items-center gap-2.5">
          <Button variant="ghost" size="sm" onClick={onBack} data-film-back="">
            <ArrowLeft className="size-4" /> 返回
          </Button>
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <h2 className="truncate text-lg font-semibold tracking-tight text-fg">{job.title}</h2>
              <Badge tone={stageMeta.tone}>{stageMeta.label}</Badge>
              {job.source_job_id && <Badge>源自 #{job.source_job_id}</Badge>}
            </div>
            <p className="text-xs text-faint">
              #{job.id} · 创建于 {fmtTime(job.created_at)}
              {job.duration_secs ? ` · ${job.duration_secs.toFixed(1)} 秒` : ""}
              {job.output_size ? ` · ${fmtSize(job.output_size)}` : ""}
            </p>
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {active && (
            <Button
              size="sm"
              variant="outline"
              loading={cancelling}
              data-film-cancel=""
              onClick={handleCancel}
            >
              <X className="size-4" /> 取消生成
            </Button>
          )}
          {(job.status === "failed" || job.status === "cancelled") && (
            <Button
              size="sm"
              variant="primary"
              loading={retrying}
              data-film-retry=""
              onClick={handleRetry}
            >
              <RefreshCw className="size-4" /> 重试生成
            </Button>
          )}
          <ConfirmButton
            size="sm"
            icon={<Trash2 />}
            label="删除"
            confirmLabel="确认删除"
            onConfirm={handleDelete}
          />
        </div>
      </div>

      {/* Active progress state */}
      {active && (
        <section
          className="rounded-2xl border border-line bg-panel p-5 shadow-card"
          data-film-active-progress=""
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <Loader2 className="size-4 animate-spin text-accent" />
              <span className="text-sm font-semibold text-fg">{stageMeta.label}</span>
              {job.queue_position && job.status === "queued" && (
                <Badge tone="warn">当前排队第 {job.queue_position} 位</Badge>
              )}
            </div>
            <span className="text-sm font-semibold text-accent tabular-nums">
              {job.status === "queued" ? "等待中" : `${pct}%`}
            </span>
          </div>
          <p className="mt-1.5 text-xs text-muted">{stageMeta.hint}</p>
          <div className="mt-3 h-2 w-full overflow-hidden rounded-full bg-surface-2">
            <div
              className="h-full rounded-full bg-accent transition-[width] duration-300"
              style={{ width: `${job.status === "queued" ? 6 : Math.max(6, pct)}%` }}
            />
          </div>
          <p className="mt-3 text-xs text-faint">
            离开或刷新页面后任务仍会在后台继续运行，生成完成时会弹出提醒。
          </p>
        </section>
      )}

      {/* Failed / cancelled state */}
      {(job.status === "failed" || job.status === "cancelled") && (
        <section
          className="rounded-2xl border border-danger/25 bg-panel p-5 shadow-card"
          data-film-error-card=""
        >
          <div className="flex items-start gap-3">
            <AlertCircle className="mt-0.5 size-5 shrink-0 text-danger" />
            <div className="min-w-0 flex-1 space-y-2">
              <h3 className="text-sm font-semibold text-fg">
                {job.status === "cancelled" ? "该成片任务已取消" : "成片生成未完成"}
              </h3>
              <p className="text-sm text-muted">
                {job.error_message || "任务未能完成，请重试或重新挑选照片后再试。"}
              </p>
              <div className="pt-1">
                <Button
                  variant="primary"
                  size="sm"
                  loading={retrying}
                  data-film-retry-card=""
                  onClick={handleRetry}
                >
                  <RefreshCw className="size-4" /> 重新生成此任务
                </Button>
              </div>
            </div>
          </div>
        </section>
      )}

      {/* Done state: 2-column portrait player + edit/rerender workspace */}
      {job.status === "done" && (
        <div className="grid grid-cols-1 gap-6 lg:grid-cols-[minmax(320px,400px)_minmax(0,1fr)]">
          {/* Left column: portrait VideoPlayer + Save/Download/Share + AI disclosure */}
          <div className="space-y-4">
            <div
              className="overflow-hidden rounded-2xl border border-line bg-black shadow-card"
              data-film-player-stage=""
            >
              {videoFsItem && (
                <div className="mx-auto aspect-[9/16] max-h-[640px] w-full">
                  <VideoPlayer
                    item={videoFsItem}
                    siblings={[videoFsItem]}
                    active
                    publicGallery={{
                      srcUrl: filmVideoUrl(job.id),
                      displayTitle: job.title,
                      playable: true,
                      allowDownload: true,
                      downloadUrl: filmVideoUrl(job.id, { download: true }),
                    }}
                  />
                </div>
              )}
            </div>

            {/* Save / Download / Share bar */}
            <div className="rounded-2xl border border-line bg-panel p-4 shadow-card">
              <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
                <Button
                  variant="primary"
                  size="sm"
                  loading={saving}
                  data-film-save-btn=""
                  onClick={() => {
                    setShareAfterSave(false);
                    setSaveDirOpen(true);
                  }}
                >
                  <FolderOutput className="size-4" /> 存到网盘
                </Button>
                <a
                  href={filmVideoUrl(job.id, { download: true })}
                  download={`${job.title}.mp4`}
                  data-film-download-btn=""
                  className="btn-key btn-outline inline-flex h-8 items-center justify-center gap-1.5 rounded-xl border border-line bg-panel px-3 text-[13px] font-medium whitespace-nowrap text-fg hover:bg-panel-2"
                >
                  <Download className="size-4" /> 下载 MP4
                </a>
                <Button
                  variant="outline"
                  size="sm"
                  disabled={saving}
                  data-film-share-btn=""
                  onClick={handleShareClick}
                >
                  <Share2 className="size-4" /> 分享
                </Button>
              </div>
              {savedItem && (
                <p
                  className="mt-2.5 flex items-center gap-1.5 text-xs text-ok"
                  data-film-saved-path=""
                >
                  <CheckCircle2 className="size-3.5 shrink-0" />
                  <span className="truncate">已存至网盘：{savedItem.path}</span>
                </p>
              )}
            </div>

            {/* AI Provenance & notices card */}
            <div
              className="space-y-2 rounded-2xl border border-line bg-surface-0 p-4 text-xs"
              data-film-provenance=""
            >
              <div className="flex flex-wrap items-center gap-1.5">
                <Sparkles className="size-3.5 text-accent" />
                <span className="font-medium text-fg">{provenance.disclosure}</span>
              </div>
              <div className="flex flex-wrap gap-1.5">
                {provenance.badges.map((b) => (
                  <Badge key={b} tone={provenance.usedAnyAi ? "accent" : "neutral"}>
                    {b}
                  </Badge>
                ))}
                {job.ai_meta && job.ai_meta.total_estimated_cost_usd > 0 && (
                  <Badge>AI 花费约 {formatUsd(job.ai_meta.total_estimated_cost_usd)}</Badge>
                )}
              </div>
              {job.ai_meta?.music?.source_label && (
                <p className="text-muted">配乐来源：{job.ai_meta.music.source_label}</p>
              )}
              {(() => {
                const notices = job.ai_meta?.notices?.length
                  ? job.ai_meta.notices
                  : (plan?.ai_meta?.notices ?? []);
                if (notices.length === 0) return null;
                return (
                  <ul
                    className="space-y-1 rounded-xl border border-warn/25 bg-warn/10 p-2.5 text-warn"
                    data-film-notices=""
                  >
                    {notices.map((n, i) => (
                      <li key={i} className="leading-relaxed">
                        • {n}
                      </li>
                    ))}
                  </ul>
                );
              })()}
            </div>
          </div>

          {/* Right column: Edit captions / Swap photos / Rerender variants */}
          <div className="min-w-0 space-y-4">
            <div className="rounded-2xl border border-line bg-panel p-4 shadow-card sm:p-5">
              <div className="flex flex-wrap items-center justify-between gap-2 pb-3">
                <Tabs<EditTab>
                  value={editTab}
                  onChange={setEditTab}
                  tabs={[
                    {
                      id: "captions",
                      label: `改文案与花字${changedCaptionCount ? ` (${changedCaptionCount})` : ""}`,
                      icon: <Type className="size-3.5" />,
                    },
                    {
                      id: "photos",
                      label: `换照片${swapCount ? ` (${swapCount})` : ""}`,
                      icon: <ImageIcon className="size-3.5" />,
                    },
                    {
                      id: "variant",
                      label: "换一版",
                      icon: <Shuffle className="size-3.5" />,
                    },
                  ]}
                />
              </div>

              {!plan ? (
                <p className="py-8 text-center text-sm text-muted">
                  正在加载成片方案细节…
                </p>
              ) : editTab === "captions" ? (
                <div className="space-y-3" data-film-caption-editor="">
                  <p className="text-xs text-muted">
                    逐句修改文案内容、花字风格、颜色或小装饰。重新生成会产出新版本，当前旧版会一直保留直到你手动删除。
                  </p>
                  <div className="max-h-[460px] space-y-2.5 overflow-y-auto pr-1 scroll-thin">
                    {plan.captions.map((cap, idx) => {
                      const draft = captionDrafts[cap.id] ?? {
                        text: cap.text,
                        style: cap.style,
                        color: cap.color,
                        deco: cap.deco,
                      };
                      const maxC = slotMaxChars.get(cap.id) ?? 40;
                      const cLen = Array.from(draft.text).length;
                      const cErr = captionErrors[cap.id];
                      const update = (patch: Partial<CaptionDraft>) =>
                        setCaptionDrafts((prev) => ({
                          ...prev,
                          [cap.id]: { ...draft, ...patch },
                        }));

                      return (
                        <div
                          key={cap.id}
                          data-caption-row={cap.id}
                          className="space-y-2 rounded-xl border border-line bg-surface-0 p-3"
                        >
                          <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                            <span className="font-medium text-fg-2">
                              第 {idx + 1} 句 · {formatCaptionSlotRole(cap.id, cap.is_side_note)}
                              <span className="ml-2 text-faint tabular-nums">
                                {cap.start_secs.toFixed(1)}s–{cap.end_secs.toFixed(1)}s
                              </span>
                            </span>
                            <span
                              className={cx(
                                "tabular-nums",
                                cErr ? "font-medium text-danger" : "text-faint",
                              )}
                            >
                              {cLen}/{maxC} 字
                            </span>
                          </div>
                          <Input
                            ctl="sm"
                            aria-label={`第 ${idx + 1} 句文案`}
                            data-caption-input={cap.id}
                            value={draft.text}
                            onChange={(e) => update({ text: e.target.value })}
                          />
                          {cErr && <p className="text-xs text-danger">{cErr}</p>}
                          <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
                            <Select
                              size="sm"
                              aria-label={`第 ${idx + 1} 句花字风格`}
                              value={draft.style}
                              onChange={(e) => update({ style: e.target.value as TextStyle })}
                            >
                              {TEXT_STYLE_OPTIONS.map((o) => (
                                <option key={o.value} value={o.value}>
                                  风格：{o.label}
                                </option>
                              ))}
                            </Select>
                            <Select
                              size="sm"
                              aria-label={`第 ${idx + 1} 句文字颜色`}
                              value={draft.color}
                              onChange={(e) => update({ color: e.target.value as TextColor })}
                            >
                              {TEXT_COLOR_OPTIONS.map((o) => (
                                <option key={o.value} value={o.value}>
                                  颜色：{o.label}
                                </option>
                              ))}
                            </Select>
                            <Select
                              size="sm"
                              aria-label={`第 ${idx + 1} 句小装饰`}
                              value={draft.deco}
                              onChange={(e) => update({ deco: e.target.value as DecoKind })}
                            >
                              {DECO_OPTIONS.map((o) => (
                                <option key={o.value} value={o.value}>
                                  装饰：{o.label}
                                </option>
                              ))}
                            </Select>
                          </div>
                        </div>
                      );
                    })}
                  </div>
                  <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line pt-3">
                    <span className="text-xs text-muted">
                      {changedCaptionCount > 0 || swapCount > 0
                        ? `待应用改动：${changedCaptionCount} 处文案、${swapCount} 张换图`
                        : "修改任意文案或风格后点击重新生成"}
                    </span>
                    <Button
                      variant="primary"
                      size="sm"
                      loading={rerendering}
                      disabled={hasCaptionErrors || (changedCaptionCount === 0 && swapCount === 0)}
                      data-film-apply-patch=""
                      onClick={() => submitRerender("patch")}
                    >
                      应用修改并重新生成
                    </Button>
                  </div>
                </div>
              ) : editTab === "photos" ? (
                <div className="space-y-3" data-film-photo-swapper="">
                  <p className="text-xs text-muted">
                    点击任意一张已选照片的「替换」按钮，从网盘挑一张新照片替换该位置，再点击重新生成。
                  </p>
                  <div className="grid max-h-[460px] grid-cols-2 gap-2.5 overflow-y-auto pr-1 scroll-thin sm:grid-cols-3 md:grid-cols-4">
                    {plan.photos.map((p, idx) => {
                      const swapped = photoSwaps[idx];
                      const activePath = swapped ?? p.path;
                      return (
                        <div
                          key={`${idx}-${p.path}`}
                          data-plan-photo-idx={String(idx)}
                          className={cx(
                            "overflow-hidden rounded-xl border bg-surface-0",
                            swapped ? "border-accent ring-1 ring-accent/40" : "border-line",
                          )}
                        >
                          <div className="relative aspect-[3/4] bg-surface-2">
                            <FilmPhotoThumb path={activePath} alt={baseName(activePath)} />
                            <span className="absolute top-1.5 left-1.5 rounded bg-black/60 px-1.5 py-0.5 text-[10px] font-medium text-white tabular-nums">
                              #{idx + 1}
                            </span>
                            {swapped && (
                              <span className="absolute top-1.5 right-1.5 rounded bg-accent px-1.5 py-0.5 text-[10px] font-medium text-accent-fg">
                                已替换
                              </span>
                            )}
                          </div>
                          <div className="flex items-center justify-between gap-1 p-2">
                            <span className="truncate text-[11px] text-muted" title={activePath}>
                              {baseName(activePath)}
                            </span>
                            <Button
                              size="sm"
                              variant="ghost"
                              className="h-7 shrink-0 px-2 text-xs"
                              data-swap-photo-btn={String(idx)}
                              onClick={() => setSwapPickerIdx(idx)}
                            >
                              替换
                            </Button>
                          </div>
                        </div>
                      );
                    })}
                  </div>
                  <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line pt-3">
                    <span className="text-xs text-muted">
                      {swapCount > 0 ? `已标记替换 ${swapCount} 张照片` : "尚未替换照片"}
                    </span>
                    <div className="flex items-center gap-2">
                      {swapCount > 0 && (
                        <Button size="sm" variant="ghost" onClick={() => setPhotoSwaps({})}>
                          撤销替换
                        </Button>
                      )}
                      <Button
                        variant="primary"
                        size="sm"
                        loading={rerendering}
                        disabled={swapCount === 0 && changedCaptionCount === 0}
                        data-film-apply-swaps=""
                        onClick={() => submitRerender("patch")}
                      >
                        应用换图并重新生成
                      </Button>
                    </div>
                  </div>
                </div>
              ) : (
                <div className="space-y-4" data-film-variant-panel="">
                  <p className="text-xs text-muted">
                    基于同一批候选照片快速换一版成片，每次换版都会保留当前旧版直到你手动删除。
                  </p>

                  {tracks.length > 0 && (() => {
                    const selTrack = tracks.find((t) => t.id === variantMusicId);
                    const vCompat = selTrack ? checkTemplateMusicCompatibility(plan.template, selTrack) : null;
                    return (
                      <div className="space-y-1.5">
                        <span className="block text-xs font-medium text-muted">配乐（可选切换）</span>
                        <Select
                          size="sm"
                          className="w-full"
                          aria-label="换一版配乐"
                          value={variantMusicId}
                          onChange={(e) => setVariantMusicId(e.target.value)}
                        >
                          {tracks.map((t) => {
                            const compat = checkTemplateMusicCompatibility(plan.template, t);
                            return (
                              <option key={t.id} value={t.id}>
                                {t.title}（{Math.round(t.bpm)} BPM{t.is_ai_generated ? " · AI" : ""}{!compat.ok ? " · 时长不匹配" : ""}）
                              </option>
                            );
                          })}
                        </Select>
                        {vCompat && !vCompat.ok && (
                          <p className="text-xs text-warn">{vCompat.reason}</p>
                        )}
                      </div>
                    );
                  })()}

                  {aiConfigured && (
                    <Switch
                      checked={variantUseAi}
                      onChange={(v) => {
                        variantAiTouchedRef.current = true;
                        setVariantUseAi(v);
                      }}
                      label="换一版时使用 AI（关闭则纯规则重排/默认文案）"
                    />
                  )}

                  <div className="space-y-2.5">
                    <div className="flex flex-col gap-3 rounded-xl border border-line bg-surface-0 p-3.5 sm:flex-row sm:items-center sm:justify-between">
                      <div className="min-w-0">
                        <p className="text-sm font-semibold text-fg">只换文案</p>
                        <p className="mt-0.5 text-xs text-muted">
                          保留当前选片顺序和节奏，重写全片花字文案与样式。
                        </p>
                      </div>
                      <Button
                        size="sm"
                        variant="outline"
                        className="shrink-0 self-start sm:self-center"
                        loading={rerendering}
                        data-rerender-mode="copy_only"
                        onClick={() => submitRerender("copy_only")}
                      >
                        只换文案
                      </Button>
                    </div>
                    <div className="flex flex-col gap-3 rounded-xl border border-line bg-surface-0 p-3.5 sm:flex-row sm:items-center sm:justify-between">
                      <div className="min-w-0">
                        <p className="text-sm font-semibold text-fg">只换选片</p>
                        <p className="mt-0.5 text-xs text-muted">
                          保留当前模板和文案，换一批候选照片并重新编排镜头。
                        </p>
                      </div>
                      <Button
                        size="sm"
                        variant="outline"
                        className="shrink-0 self-start sm:self-center"
                        loading={rerendering}
                        data-rerender-mode="selection_only"
                        onClick={() => submitRerender("selection_only")}
                      >
                        只换选片
                      </Button>
                    </div>
                    <div className="flex flex-col gap-3 rounded-xl border border-line bg-surface-0 p-3.5 sm:flex-row sm:items-center sm:justify-between">
                      <div className="min-w-0">
                        <p className="text-sm font-semibold text-fg">全部换一版</p>
                        <p className="mt-0.5 text-xs text-muted">
                          重新选片、重新写文案，并自动轮换一首适配曲库配乐。
                        </p>
                      </div>
                      <Button
                        size="sm"
                        variant="primary"
                        className="shrink-0 self-start sm:self-center"
                        loading={rerendering}
                        data-rerender-mode="all"
                        onClick={() => submitRerender("all", { rotateMusic: true })}
                      >
                        全部换一版
                      </Button>
                    </div>
                  </div>
                </div>
              )}
            </div>
          </div>
        </div>
      )}

      {/* Existing DirPicker for Save to Drive / Share */}
      <DirPicker
        open={saveDirOpen}
        title={shareAfterSave ? "选择成片保存目录后再创建分享" : "选择成片保存到网盘的目录"}
        start={savedItem ? parentOf(savedItem.path) : "/"}
        onClose={() => {
          setSaveDirOpen(false);
          setShareAfterSave(false);
        }}
        onPick={handleSaveToDir}
      />

      {/* Existing ShareDialog */}
      <ShareDialog items={sharingItems} onClose={() => setSharingItems([])} />

      {/* Photo picker for single photo swap */}
      <FilmPhotoPickerModal
        open={swapPickerIdx !== null}
        mode="single"
        title={swapPickerIdx !== null ? `替换第 #${swapPickerIdx + 1} 张照片` : "选择替换照片"}
        startDir={
          swapPickerIdx !== null && plan?.photos[swapPickerIdx]
            ? parentOf(plan.photos[swapPickerIdx].path)
            : "/"
        }
        onClose={() => setSwapPickerIdx(null)}
        onConfirm={(picked) => {
          if (swapPickerIdx !== null && picked[0]) {
            setPhotoSwaps((prev) => ({ ...prev, [swapPickerIdx]: picked[0] }));
          }
          setSwapPickerIdx(null);
        }}
      />
    </div>
  );
}
