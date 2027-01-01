import { useCallback, useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  Copy,
  DatabaseZap,
  ExternalLink,
  Film,
  Flame,
  Globe,
  Images,
  Loader2,
  Lock,
  LockKeyhole,
  Pencil,
  Plus,
  RefreshCw,
  Settings2,
  Sparkles,
  Trash2,
} from "lucide-react";
import { AiProviderIcon } from "../components/AiProviderIcon";
import {
  galleryAdmin,
  galleryPublicUrl,
  VIEW_LABELS,
  VISIBILITY_LABELS,
  withGalleryImgAuth,
  type AdminGallery,
  type AiEstimateResp,
  type AiJobStatus,
  type GalleryAiJobsResp,
  type GalleryViewMode,
  type WarmupStatus,
} from "../lib/gallery";
import { go } from "../lib/router";
import { filmLaunch } from "../lib/films";
import { copy } from "../lib/shares";
import { errMsg, fmtTime } from "../lib/util";
import { GalleryFormModal } from "../components/GalleryFormModal";
import { SkTable } from "../ui/r6";
import { InlineNote, SettingSwitch, StatusPill } from "../ui/settings-ui";
import { Button, Checkbox, confirmDlg, Empty, IconButton, Modal, PageHeader, toast } from "../ui/ui";

function visTone(v: string): "ok" | "warn" | "neutral" {
  return v === "public" ? "ok" : v === "password" ? "warn" : "neutral";
}

/** DriveHub sidebar route `#/galleries`: manage public photo galleries & thumbnail warmup. */
export function GalleriesPage() {
  const [rows, setRows] = useState<AdminGallery[] | null>(null);
  const [creating, setCreating] = useState(false);
  const [editing, setEditing] = useState<AdminGallery | null>(null);
  const [warmups, setWarmups] = useState<Record<number, WarmupStatus>>({});
  const [aiJobs, setAiJobs] = useState<Record<number, GalleryAiJobsResp>>({});
  const [aiSetupPromptSlug, setAiSetupPromptSlug] = useState<string | null>(null);
  const [estimateDlg, setEstimateDlg] = useState<{
    gallery: AdminGallery;
    task: "caption" | "embed";
    overwriteOrForce: boolean;
    loading: boolean;
    starting: boolean;
    estimate: AiEstimateResp | null;
    error: string | null;
  } | null>(null);
  const pollTimers = useRef<Record<number, number>>({});
  const aiPollTimers = useRef<Record<number, number>>({});
  const aiRunningRef = useRef<Record<number, { caption: boolean; embed: boolean }>>({});

  const stopPoll = useCallback((id: number) => {
    const t = pollTimers.current[id];
    if (t) {
      window.clearInterval(t);
      delete pollTimers.current[id];
    }
  }, []);

  const stopAiPoll = useCallback((id: number) => {
    const t = aiPollTimers.current[id];
    if (t) {
      window.clearInterval(t);
      delete aiPollTimers.current[id];
    }
  }, []);

  useEffect(() => {
    return () => {
      Object.values(pollTimers.current).forEach((t) => window.clearInterval(t));
      pollTimers.current = {};
      Object.values(aiPollTimers.current).forEach((t) => window.clearInterval(t));
      aiPollTimers.current = {};
    };
  }, []);

  const pollWarmup = useCallback(
    (id: number) => {
      stopPoll(id);
      const tick = async () => {
        try {
          const st = await galleryAdmin.warmupStatus(id);
          setWarmups((prev) => ({ ...prev, [id]: st }));
          if (!st.running) {
            stopPoll(id);
            toast.ok(`缩略图预热完成（成功 ${st.done}/${st.total}${st.failed ? `，失败 ${st.failed}` : ""}）`);
          }
        } catch {
          stopPoll(id);
        }
      };
      pollTimers.current[id] = window.setInterval(() => void tick(), 800);
    },
    [stopPoll],
  );

  const pollAiJobs = useCallback(
    (id: number) => {
      stopAiPoll(id);
      const tick = async () => {
        try {
          const st = await galleryAdmin.aiJobs(id);
          setAiJobs((prev) => ({ ...prev, [id]: st }));
          const was = aiRunningRef.current[id] ?? { caption: false, embed: false };
          if (was.caption && !st.caption_job.running) {
            const j = st.caption_job;
            toast.ok(
              `批量 AI 解读完成（生成 ${j.done}，跳过 ${j.skipped}${j.failed ? `，失败 ${j.failed}` : ""}）`,
            );
          }
          if (was.embed && !st.embed_job.running) {
            const j = st.embed_job;
            toast.ok(
              `文搜图索引建立完成（新增 ${j.done}，跳过 ${j.skipped}${j.failed ? `，失败 ${j.failed}` : ""}）`,
            );
          }
          aiRunningRef.current[id] = {
            caption: st.caption_job.running,
            embed: st.embed_job.running,
          };
          if (!st.caption_job.running && !st.embed_job.running) {
            stopAiPoll(id);
          }
        } catch {
          stopAiPoll(id);
        }
      };
      aiPollTimers.current[id] = window.setInterval(() => void tick(), 900);
    },
    [stopAiPoll],
  );

  const load = useCallback(async () => {
    try {
      const list = await galleryAdmin.list();
      setRows(list);
      // Fetch existing warmup & AI job states so reloads reflect running jobs and coverage
      list.forEach((g) => {
        galleryAdmin
          .warmupStatus(g.id)
          .then((st) => {
            if (st.running || st.total > 0) {
              setWarmups((prev) => ({ ...prev, [g.id]: st }));
              if (st.running) pollWarmup(g.id);
            }
          })
          .catch(() => {});

        galleryAdmin
          .aiJobs(g.id)
          .then((st) => {
            setAiJobs((prev) => ({ ...prev, [g.id]: st }));
            aiRunningRef.current[g.id] = {
              caption: st.caption_job.running,
              embed: st.embed_job.running,
            };
            if (st.caption_job.running || st.embed_job.running) {
              pollAiJobs(g.id);
            }
          })
          .catch(() => {});
      });
    } catch (e) {
      toast.err(errMsg(e));
    }
  }, [pollWarmup, pollAiJobs]);

  useEffect(() => {
    void load();
  }, [load]);

  const openAiEstimateModal = async (
    g: AdminGallery,
    task: "caption" | "embed",
    overwriteOrForce = false,
  ) => {
    const st = aiJobs[g.id];
    if (task === "caption" && st && !st.ai_configured.vision) {
      setAiSetupPromptSlug(g.slug);
      toast.info("尚未配置 AI 视觉模型，请前往「AI 中心 → 模型与通道」配置");
      return;
    }
    if (task === "embed" && st && !st.ai_configured.embedding) {
      setAiSetupPromptSlug(g.slug);
      toast.info("尚未配置向量模型，请前往「AI 中心 → 模型与通道」配置");
      return;
    }

    setEstimateDlg({
      gallery: g,
      task,
      overwriteOrForce,
      loading: true,
      starting: false,
      estimate: null,
      error: null,
    });
    try {
      const est = await galleryAdmin.aiEstimate(g.id, {
        task,
        overwrite: task === "caption" ? overwriteOrForce : undefined,
        force: task === "embed" ? overwriteOrForce : undefined,
      });
      setEstimateDlg((prev) =>
        prev && prev.gallery.id === g.id && prev.task === task
          ? { ...prev, loading: false, estimate: est }
          : prev,
      );
    } catch (e) {
      setEstimateDlg((prev) =>
        prev && prev.gallery.id === g.id && prev.task === task
          ? { ...prev, loading: false, error: errMsg(e) }
          : prev,
      );
    }
  };

  const confirmStartAiBatch = async () => {
    if (!estimateDlg || estimateDlg.starting) return;
    const { gallery: g, task, overwriteOrForce } = estimateDlg;
    setEstimateDlg((prev) => (prev ? { ...prev, starting: true } : prev));
    try {
      if (task === "caption") {
        await startAiCaptionBatch(g, overwriteOrForce);
      } else {
        await startAiEmbedBatch(g, overwriteOrForce);
      }
      setEstimateDlg(null);
    } finally {
      setEstimateDlg((prev) => (prev ? { ...prev, starting: false } : prev));
    }
  };

  const startAiCaptionBatch = async (g: AdminGallery, overwriteExisting = false) => {
    const st = aiJobs[g.id];
    if (st && !st.ai_configured.vision) {
      setAiSetupPromptSlug(g.slug);
      toast.info("尚未配置 AI 视觉模型，请前往「AI 中心 → 模型与通道」配置");
      return;
    }
    try {
      const job = await galleryAdmin.aiCaptionBatch(g.id, { overwrite_existing: overwriteExisting });
      setAiJobs((prev) => {
        const cur = prev[g.id];
        return cur
          ? { ...prev, [g.id]: { ...cur, caption_job: job } }
          : prev;
      });
      aiRunningRef.current[g.id] = {
        caption: job.running,
        embed: aiRunningRef.current[g.id]?.embed ?? false,
      };
      setAiSetupPromptSlug(null);
      if (job.running) {
        toast.ok(`已启动「${g.title}」批量 AI 解读`);
        pollAiJobs(g.id);
      } else {
        const latest = await galleryAdmin.aiJobs(g.id).catch(() => null);
        if (latest) setAiJobs((prev) => ({ ...prev, [g.id]: latest }));
        toast.ok(`批量 AI 解读完成（生成 ${job.done}，跳过 ${job.skipped}）`);
      }
    } catch (e) {
      const msg = errMsg(e);
      if (/not configured/i.test(msg)) {
        setAiSetupPromptSlug(g.slug);
        toast.err("尚未配置 AI 视觉模型，请先前往 AI 中心配置");
      } else {
        toast.err(msg);
      }
    }
  };

  const startAiEmbedBatch = async (g: AdminGallery, force = false) => {
    const st = aiJobs[g.id];
    if (st && !st.ai_configured.embedding) {
      setAiSetupPromptSlug(g.slug);
      toast.info("尚未配置向量模型，请前往「AI 中心 → 模型与通道」配置");
      return;
    }
    try {
      const job = await galleryAdmin.aiEmbedBatch(g.id, { force });
      setAiJobs((prev) => {
        const cur = prev[g.id];
        return cur
          ? { ...prev, [g.id]: { ...cur, embed_job: job } }
          : prev;
      });
      aiRunningRef.current[g.id] = {
        caption: aiRunningRef.current[g.id]?.caption ?? false,
        embed: job.running,
      };
      setAiSetupPromptSlug(null);
      if (job.running) {
        toast.ok(`已启动「${g.title}」文搜图索引建立`);
        pollAiJobs(g.id);
      } else {
        const latest = await galleryAdmin.aiJobs(g.id).catch(() => null);
        if (latest) setAiJobs((prev) => ({ ...prev, [g.id]: latest }));
        toast.ok(`文搜图索引完成（新增 ${job.done}，跳过 ${job.skipped}）`);
      }
    } catch (e) {
      const msg = errMsg(e);
      if (/not configured/i.test(msg)) {
        setAiSetupPromptSlug(g.slug);
        toast.err("尚未配置向量模型，请先前往 AI 中心配置");
      } else {
        toast.err(msg);
      }
    }
  };

  const startWarmup = async (g: AdminGallery) => {
    try {
      const st = await galleryAdmin.warmupStart(g.id);
      setWarmups((prev) => ({ ...prev, [g.id]: st }));
      if (st.running) {
        toast.ok(`已启动「${g.title}」缩略图预热`);
        pollWarmup(g.id);
      } else {
        toast.ok(`预热完成（${st.done}/${st.total}）`);
      }
    } catch (e) {
      toast.err(errMsg(e));
    }
  };

  const toggleEnabled = async (g: AdminGallery, enabled: boolean) => {
    try {
      const updated = await galleryAdmin.patch(g.id, { enabled });
      setRows((prev) => prev?.map((x) => (x.id === g.id ? updated : x)) ?? null);
      toast.ok(enabled ? `展厅「${g.title}」已启用` : `展厅「${g.title}」已停用`);
    } catch (e) {
      toast.err(errMsg(e));
    }
  };

  const removeGallery = async (g: AdminGallery) => {
    const ok = await confirmDlg(`删除公开展厅「${g.title}」？`, {
      label: "仅删除展厅配置，源目录文件及手写说明会被安全保留。",
      confirm: "删除展厅",
      danger: true,
    });
    if (!ok) return;
    try {
      await galleryAdmin.remove(g.id);
      stopPoll(g.id);
      stopAiPoll(g.id);
      setRows((prev) => prev?.filter((x) => x.id !== g.id) ?? null);
      toast.ok("展厅已删除");
    } catch (e) {
      toast.err(errMsg(e));
    }
  };

  return (
    <div className="mx-auto max-w-6xl space-y-4 py-4" data-galleries-page>
      <PageHeader
        title="公开展厅"
        desc={rows ? `${rows.length} 个展厅 · 免登录匿名展厅入口 /g/` : undefined}
        actions={
          <>
            <Button
              size="sm"
              variant="outline"
              onClick={() => window.open("/g/", "_blank", "noopener")}
              data-open-public-overview
            >
              <ExternalLink className="size-4" /> 打开展厅总览 /g/
            </Button>
            <Button size="sm" variant="primary" onClick={() => setCreating(true)} data-new-gallery-btn>
              <Plus className="size-4" /> 新建公开展厅
            </Button>
            <IconButton size="sm" label="刷新" onClick={() => void load()}>
              <RefreshCw className="size-4" />
            </IconButton>
          </>
        }
      />

      {rows === null && <SkTable cols={[1, 3, 2, 1, 1, 2, 2]} rows={5} label="正在加载公开展厅" />}

      {rows && rows.length === 0 && (
        <Empty icon={<Images className="size-10" />} title="还没有发布公开展厅">
          点击右上角「新建公开展厅」，或在文件浏览器中右键任意目录选择「发布为公开展厅」。
        </Empty>
      )}

      {rows && rows.length > 0 && (
        <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
          {rows.map((g) => {
            const url = galleryPublicUrl(g.slug);
            const coverSrc = withGalleryImgAuth(g.cover_url, { needsAdminAuth: true });
            const wu = warmups[g.id];
            const wuPct = wu && wu.total > 0 ? Math.min(100, Math.round((wu.done / wu.total) * 100)) : 0;
            const ai = aiJobs[g.id];
            const viewLabel = VIEW_LABELS[(g.default_view as GalleryViewMode) ?? "wall"] ?? g.default_view;
            const renderAiJobBar = (job: AiJobStatus, labelRunning: string, labelDone: string, attrName: string) => {
              if (!job.running && job.total === 0) return null;
              const processed = job.done + job.skipped + job.failed;
              const pct = job.total > 0 ? Math.min(100, Math.round((processed / job.total) * 100)) : 0;
              return (
                <div
                  className="border-t border-line-1 bg-surface-0/70 px-4 py-2.5 text-xs"
                  {...{ [attrName]: g.slug }}
                >
                  <div className="mb-1.5 flex flex-wrap items-center justify-between gap-1 text-xs">
                    <span className="inline-flex items-center gap-1.5 font-medium text-fg-2">
                      {job.running && <Loader2 className="size-3.5 animate-spin text-accent" />}
                      {job.running ? labelRunning : labelDone}
                    </span>
                    <span className="font-mono text-fg-3 tabular-nums">
                      完成 {job.done} · 跳过 {job.skipped}
                      {job.failed > 0 ? ` · 失败 ${job.failed}` : ""} / {job.total} · {pct}%
                    </span>
                  </div>
                  <div className="h-1.5 w-full overflow-hidden rounded-full bg-surface-2">
                    <div
                      className="h-full w-full origin-left rounded-full bg-accent transition-transform duration-300 ease-[var(--ease-enter)]"
                      style={{ transform: `scaleX(${pct / 100})` }}
                    />
                  </div>
                  {job.last_error && (
                    <p className="mt-1 truncate text-xs text-danger" title={job.last_error}>
                      最近错误：{job.last_error}
                    </p>
                  )}
                </div>
              );
            };

            return (
              <article
                key={g.id}
                data-gallery-admin-card={g.slug}
                className="dh-st-panel card-lift flex flex-col overflow-hidden"
              >
                <div className="flex gap-4 p-4 sm:p-5">
                  {/* Cover Thumb */}
                  <a
                    href={`/g/${encodeURIComponent(g.slug)}`}
                    target="_blank"
                    rel="noreferrer"
                    className="relative size-24 shrink-0 overflow-hidden rounded-xl border border-line-1 bg-surface-0 sm:size-28"
                  >
                    {coverSrc ? (
                      <img src={coverSrc} alt={g.title} className="size-full object-cover" />
                    ) : (
                      <div className="flex size-full items-center justify-center text-fg-4">
                        <Images className="size-7" />
                      </div>
                    )}
                    <span className="absolute right-1.5 bottom-1.5 rounded-md bg-black/65 px-1.5 py-0.5 font-mono text-[11px] text-white tabular-nums">
                      {g.photo_count} 帧
                    </span>
                  </a>

                  {/* Details */}
                  <div className="min-w-0 flex-1 space-y-1.5">
                    <div className="flex items-start justify-between gap-2">
                      <div className="min-w-0">
                        <h3 className="truncate text-base font-semibold tracking-tight text-fg">{g.title}</h3>
                        {g.subtitle && <p className="truncate text-[13px] text-fg-3">{g.subtitle}</p>}
                      </div>
                      <SettingSwitch
                        checked={g.enabled}
                        onChange={(on) => void toggleEnabled(g, on)}
                        label={g.enabled ? `停用展厅 ${g.title}` : `启用展厅 ${g.title}`}
                      />
                    </div>

                    <div className="flex flex-wrap items-center gap-1.5">
                      <StatusPill tone={visTone(g.visibility)} dot={false}>
                        <span className="inline-flex items-center gap-1">
                          {g.visibility === "public" ? (
                            <Globe className="size-3" />
                          ) : g.visibility === "password" ? (
                            <Lock className="size-3" />
                          ) : (
                            <LockKeyhole className="size-3" />
                          )}
                          {VISIBILITY_LABELS[g.visibility] ?? g.visibility}
                        </span>
                      </StatusPill>
                      <StatusPill tone="neutral" dot={false}>{viewLabel}</StatusPill>
                      {g.include_videos && <StatusPill tone="accent" dot={false}>含视频</StatusPill>}
                      {g.include_audio && <StatusPill tone="accent" dot={false}>含音频</StatusPill>}
                      {!g.enabled && <StatusPill tone="danger">已停用</StatusPill>}
                    </div>

                    <p className="truncate font-mono text-xs text-fg-4" title={g.root_path}>
                      目录：{g.root_path}
                    </p>
                    <p className="truncate font-mono text-xs text-accent tabular-nums">
                      /g/{g.slug} <span className="text-fg-4">· 更新于 {fmtTime(g.updated_at)}</span>
                    </p>

                    {/* AI Coverage Summary */}
                    {ai && (
                      <div
                        className="flex flex-wrap items-center gap-1.5 pt-0.5"
                        data-gallery-ai-coverage={g.slug}
                      >
                        <StatusPill tone={ai.captioned_count > 0 ? "accent" : "neutral"} dot={false}>
                          <span className="inline-flex items-center gap-1 tabular-nums">
                            <Sparkles className="size-3" />
                            AI 说明 {ai.captioned_count}/{ai.total_photos}
                          </span>
                        </StatusPill>
                        <StatusPill tone={ai.embedded_count > 0 ? "ok" : "neutral"} dot={false}>
                          <span className="inline-flex items-center gap-1 tabular-nums">
                            <DatabaseZap className="size-3" />
                            向量索引 {ai.embedded_count}/{ai.total_photos}
                          </span>
                        </StatusPill>
                        {ai.stale_embedding_count > 0 && (
                          <StatusPill tone="warn" dot={false}>
                            <span className="inline-flex items-center gap-1 tabular-nums">
                              <AlertTriangle className="size-3" />
                              需重建 {ai.stale_embedding_count}
                            </span>
                          </StatusPill>
                        )}
                      </div>
                    )}
                  </div>
                </div>

                {/* Unconfigured AI guidance banner */}
                {aiSetupPromptSlug === g.slug && (
                  <div data-ai-setup-banner={g.slug} className="border-t border-line-1 px-4 py-2.5">
                    <InlineNote tone="warn" className="flex flex-wrap items-center justify-between gap-2">
                      <span>尚未配置 AI 视觉或向量模型，配置后即可批量解读与建立文搜图索引</span>
                      <button
                        type="button"
                        data-ai-setup-link
                        onClick={() => go("#/admin/ai/models")}
                        className="inline-flex items-center gap-1 font-medium text-accent underline underline-offset-2"
                      >
                        <Settings2 className="size-3.5" />
                        前往 AI 中心设置
                      </button>
                    </InlineNote>
                  </div>
                )}

                {/* Live Warmup Progress Bar */}
                {wu && (wu.running || wu.total > 0) && (
                  <div className="border-t border-line-1 bg-surface-0/70 px-4 py-2.5 text-xs" data-warmup-progress={g.slug}>
                    <div className="mb-1.5 flex items-center justify-between text-xs">
                      <span className="inline-flex items-center gap-1.5 font-medium text-fg-2">
                        {wu.running && <Loader2 className="size-3.5 animate-spin text-accent" />}
                        {wu.running ? "正在预热 WebP 缩略图与 EXIF…" : "缩略图预热完成"}
                      </span>
                      <span className="font-mono text-fg-3 tabular-nums">
                        {wu.done} / {wu.total}
                        {wu.failed > 0 ? `（失败 ${wu.failed}）` : ""} · {wuPct}%
                      </span>
                    </div>
                    <div className="h-1.5 w-full overflow-hidden rounded-full bg-surface-2">
                      <div
                        className="h-full w-full origin-left rounded-full bg-accent transition-transform duration-300 ease-[var(--ease-enter)]"
                        style={{ transform: `scaleX(${wuPct / 100})` }}
                      />
                    </div>
                  </div>
                )}

                {/* Live AI Caption & Embedding Batch Progress Bars */}
                {ai && renderAiJobBar(ai.caption_job, "正在批量生成 AI 图像说明…", "批量 AI 解读已完成", "data-ai-caption-progress")}
                {ai && renderAiJobBar(ai.embed_job, "正在建立多模态文搜图向量索引…", "文搜图向量索引已完成", "data-ai-embed-progress")}

                {/* Action Footer */}
                <div className="mt-auto flex flex-wrap items-center gap-1 border-t border-line-1 bg-surface-0/70 px-3 py-2">
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() =>
                      copy(url).then(
                        () => toast.ok("公开访问链接已复制"),
                        () => toast.err("复制失败"),
                      )
                    }
                    data-copy-gallery-link={g.slug}
                  >
                    <Copy className="size-3.5" /> 复制链接
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() => window.open(`/g/${encodeURIComponent(g.slug)}`, "_blank", "noopener")}
                    data-visit-gallery={g.slug}
                  >
                    <ExternalLink className="size-3.5" /> 访问展厅
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() => {
                      filmLaunch.send({ mode: "month", sourceDir: g.root_path });
                      go("#/films");
                    }}
                    data-film-from-gallery={g.slug}
                  >
                    <Film className="size-3.5" /> 一键成片
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    disabled={Boolean(wu?.running)}
                    onClick={() => void startWarmup(g)}
                    data-warmup-gallery={g.slug}
                  >
                    {wu?.running ? <Loader2 className="size-3.5 animate-spin" /> : <Flame className="size-3.5" />}
                    预热缩略图
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    disabled={Boolean(ai?.caption_job.running)}
                    onClick={() => void openAiEstimateModal(g, "caption", false)}
                    data-ai-caption-batch={g.slug}
                  >
                    {ai?.caption_job.running ? (
                      <Loader2 className="size-3.5 animate-spin" />
                    ) : (
                      <Sparkles className="size-3.5" />
                    )}
                    批量 AI 解读
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    disabled={Boolean(ai?.embed_job.running)}
                    onClick={() => void openAiEstimateModal(g, "embed", false)}
                    data-ai-embed-batch={g.slug}
                  >
                    {ai?.embed_job.running ? (
                      <Loader2 className="size-3.5 animate-spin" />
                    ) : (
                      <DatabaseZap className="size-3.5" />
                    )}
                    建立文搜图索引
                  </Button>
                  <div className="ml-auto flex items-center gap-0.5">
                    <IconButton size="sm" label="编辑展厅" onClick={() => setEditing(g)} data-edit-gallery={g.slug}>
                      <Pencil className="size-4" />
                    </IconButton>
                    <IconButton size="sm" label="删除展厅" onClick={() => void removeGallery(g)} data-delete-gallery={g.slug}>
                      <Trash2 className="size-4" />
                    </IconButton>
                  </div>
                </div>
              </article>
            );
          })}
        </div>
      )}

      <GalleryFormModal
        open={creating || Boolean(editing)}
        editing={editing}
        onClose={() => {
          setCreating(false);
          setEditing(null);
        }}
        onSaved={() => void load()}
      />

      {/* Pre-run AI Batch Cost Estimate Confirmation Modal */}
      <Modal
        open={Boolean(estimateDlg)}
        onClose={() => setEstimateDlg(null)}
        title={
          estimateDlg
            ? `${estimateDlg.task === "caption" ? "批量 AI 解读" : "建立文搜图索引"} · 花费预估`
            : ""
        }
        footer={
          <>
            <Button type="button" variant="outline" onClick={() => setEstimateDlg(null)}>
              取消
            </Button>
            <Button
              type="button"
              variant="primary"
              disabled={
                !estimateDlg ||
                estimateDlg.loading ||
                estimateDlg.starting ||
                Boolean(estimateDlg.error) ||
                Boolean(estimateDlg.estimate?.budget.blocked)
              }
              onClick={() => void confirmStartAiBatch()}
              data-ai-estimate-confirm
            >
              {estimateDlg?.starting && <Loader2 className="size-4 animate-spin" />}
              {estimateDlg?.estimate && estimateDlg.estimate.pending_photos === 0
                ? "无需处理（跳过全部）"
                : "确认启动任务"}
            </Button>
          </>
        }
      >
        {estimateDlg && (
          <div className="space-y-3.5 text-[13px]" data-ai-estimate-modal>
            <p className="text-fg-2">
              目标展厅：<strong>{estimateDlg.gallery.title}</strong>
            </p>

            {estimateDlg.loading && (
              <div className="flex items-center gap-2 py-4 text-fg-3">
                <Loader2 className="size-4 animate-spin text-accent" />
                正在统计待处理照片并估算费用…
              </div>
            )}

            {estimateDlg.error && <InlineNote tone="danger">{estimateDlg.error}</InlineNote>}

            {estimateDlg.estimate && (
              <>
                <div className="grid grid-cols-2 gap-2.5 rounded-xl border border-line-2 bg-surface-0 p-3.5">
                  <div>
                    <p className="text-xs text-fg-4">使用模型</p>
                    <p className="mt-0.5 inline-flex items-center gap-1.5 font-mono text-[13px] font-medium text-fg">
                      <AiProviderIcon provider={estimateDlg.estimate.provider} size={16} />
                      <span className="truncate">{estimateDlg.estimate.model}</span>
                    </p>
                  </div>
                  <div>
                    <p className="text-xs text-fg-4">待处理照片</p>
                    <p className="mt-0.5 font-mono text-[14px] font-semibold text-fg tabular-nums" data-ai-estimate-pending>
                      {estimateDlg.estimate.pending_photos} / {estimateDlg.estimate.total_photos} 张
                    </p>
                  </div>
                  <div>
                    <p className="text-xs text-fg-4">预估消耗</p>
                    <p className="mt-0.5 font-mono text-[14px] font-semibold text-fg tabular-nums" data-ai-estimate-cost>
                      {estimateDlg.estimate.estimated_cost_usd > 0
                        ? `$${estimateDlg.estimate.estimated_cost_usd.toFixed(4)}`
                        : "$0.00"}
                      <span className="ml-1.5 text-xs font-normal text-fg-4">
                        ≈ {estimateDlg.estimate.estimated_total_tokens.toLocaleString("en-US")} tok
                      </span>
                    </p>
                  </div>
                  <div>
                    <p className="text-xs text-fg-4">当前剩余预算</p>
                    <p className="mt-0.5 font-mono text-[13px] font-medium text-fg tabular-nums">
                      {estimateDlg.estimate.budget.daily_remaining_usd != null &&
                      estimateDlg.estimate.budget.monthly_remaining_usd != null
                        ? `今日 $${estimateDlg.estimate.budget.daily_remaining_usd.toFixed(2)} · 本月 $${estimateDlg.estimate.budget.monthly_remaining_usd.toFixed(2)}`
                        : estimateDlg.estimate.budget.monthly_remaining_usd != null
                          ? `本月 $${estimateDlg.estimate.budget.monthly_remaining_usd.toFixed(2)}`
                          : estimateDlg.estimate.budget.daily_remaining_usd != null
                            ? `今日 $${estimateDlg.estimate.budget.daily_remaining_usd.toFixed(2)}`
                            : "未设上限"}
                    </p>
                  </div>
                </div>

                {estimateDlg.estimate.budget.blocked && (
                  <InlineNote tone="danger">
                    当前已触达日/月预算上限并处于熔断状态，无法启动新的付费任务。请先在「AI 中心」调整预算。
                  </InlineNote>
                )}

                {!estimateDlg.estimate.budget.blocked && estimateDlg.estimate.would_exceed_budget && (
                  <InlineNote tone="warn">
                    本次预估费用可能超出当前剩余预算；达到上限后系统将自动熔断并停止后续扣费。
                  </InlineNote>
                )}

                {estimateDlg.estimate.note && (
                  <InlineNote tone="info">{estimateDlg.estimate.note}</InlineNote>
                )}

                <Checkbox
                  checked={estimateDlg.overwriteOrForce}
                  onChange={(checked) =>
                    void openAiEstimateModal(estimateDlg.gallery, estimateDlg.task, checked)
                  }
                  label={
                    estimateDlg.task === "caption"
                      ? "覆盖重新生成已有 AI 说明（绝不覆盖手写标题与说明）"
                      : "强制全部重新建立向量索引"
                  }
                  className="text-xs text-fg-2"
                >
                  <span className="text-xs text-fg-2">
                    {estimateDlg.task === "caption"
                      ? "覆盖重新生成已有 AI 说明（手写说明始终保留）"
                      : "强制重新索引全部照片"}
                  </span>
                </Checkbox>
              </>
            )}
          </div>
        )}
      </Modal>
    </div>
  );
}
