// DriveHub `#/films` — One-Click Film Creator Studio, My Films list, and Film Preview/Edit detail.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  Calendar,
  Check,
  DatabaseZap,
  Film,
  FolderOpen,
  Image as ImageIcon,
  Loader2,
  Music,
  Pause,
  Pencil,
  Play,
  RefreshCw,
  ShieldAlert,
  Sparkles,
  Trash2,
  Wand2,
  X,
} from "lucide-react";
import { client, ok } from "../lib/api";
import {
  checkTemplateMusicCompatibility,
  countShortfall,
  filmDraftFingerprint,
  filmStageMeta,
  formatMonthLabel,
  formatProvenanceSummary,
  formatUsd,
  isFilmJobActive,
  makeIdempotencyKey,
  MAX_CANDIDATE_PHOTOS,
  MIN_PHOTOS_REQUIRED,
  pickBestCompatibleTrack,
} from "../lib/filmHelpers";
import {
  filmApi,
  filmComposeController,
  filmCoverUrl,
  filmLaunch,
  filmMusicAudioUrl,
  filmNotice,
  filmTracker,
  useFilmCompose,
  useFilmTracker,
  type ComposeMusicResponse,
  type FilmAiConfig,
  type FilmJobSummary,
  type FilmMonthsResponse,
  type FilmTemplate,
  type MusicComposeEstimate,
  type MusicTrack,
  type TemplateListItem,
} from "../lib/films";
import { galleryAdmin } from "../lib/gallery";
import { go } from "../lib/router";
import { baseName, cx, errMsg, fmtSize, fmtTime } from "../lib/util";
import { DirPicker } from "../components/DirPicker";
import { FilmDetailView } from "../components/FilmDetailView";
import { FilmPhotoPickerModal } from "../components/FilmPhotoPickerModal";
import { FilmPhotoThumb } from "../components/FilmPhotoThumb";
import { FilmTemplateDesignerModal } from "../components/FilmTemplateDesignerModal";
import { FilmTemplatePreview } from "../components/FilmTemplatePreview";
import {
  ask,
  Badge,
  Button,
  ConfirmButton,
  confirmDlg,
  Empty,
  Field,
  IconButton,
  Input,
  PageHeader,
  Spinner,
  Switch,
  Tabs,
  toast,
} from "../ui/ui";

type MainTab = "create" | "mine";
type PickMode = "month" | "manual";
type MineFilter = "all" | "done" | "active" | "failed";

export function FilmsPage({ subRoute = "" }: { subRoute?: string }) {
  const cleanSub = subRoute.replace(/^\/+|\/+$/g, "");
  const routeJobId = /^\d+$/.test(cleanSub) ? Number(cleanSub) : null;
  const routeTab: MainTab = cleanSub === "mine" ? "mine" : "create";

  const { jobs, loaded: jobsLoaded } = useFilmTracker(true);

  const [tab, setTab] = useState<MainTab>(routeTab);
  useEffect(() => {
    if (routeJobId === null) {
      setTab(cleanSub === "mine" ? "mine" : "create");
      if (cleanSub === "mine") {
        void filmTracker.refresh();
      }
    }
  }, [cleanSub, routeJobId]);

  // Core server metadata
  const [aiConfig, setAiConfig] = useState<FilmAiConfig | null>(null);
  const [aiConfigLoaded, setAiConfigLoaded] = useState(false);
  const [templates, setTemplates] = useState<TemplateListItem[]>([]);
  const [tracks, setTracks] = useState<MusicTrack[]>([]);
  const [composeEstimate, setComposeEstimate] = useState<MusicComposeEstimate | null>(null);
  const [metaLoading, setMetaLoading] = useState(true);

  // First-time AI privacy notice + persisted AI toggle
  const [noticeAcked, setNoticeAcked] = useState<boolean>(() => filmNotice.isAcked());
  const [useAi, setUseAiState] = useState<boolean>(() => filmNotice.getUseAiPref());
  const setUseAi = useCallback((on: boolean) => {
    setUseAiState(on);
    filmNotice.setUseAiPref(on);
  }, []);

  // Photo selection state
  const [pickMode, setPickMode] = useState<PickMode>("month");
  const [sourceDir, setSourceDir] = useState<string>("");
  const [dirPickerOpen, setDirPickerOpen] = useState(false);
  const [monthsData, setMonthsData] = useState<FilmMonthsResponse | null>(null);
  const [monthsLoading, setMonthsLoading] = useState(false);
  const [monthsErr, setMonthsErr] = useState<string | null>(null);
  const [selectedMonth, setSelectedMonth] = useState<string>("");
  const [manualPaths, setManualPaths] = useState<string[]>([]);
  const [photoPickerOpen, setPhotoPickerOpen] = useState(false);
  const [indexingDir, setIndexingDir] = useState(false);

  // Style (template) state
  const [selectedTemplateId, setSelectedTemplateId] = useState<string>("fast_beat");
  const [inlineAiTemplate, setInlineAiTemplate] = useState<FilmTemplate | null>(null);
  const [hoveredTemplateId, setHoveredTemplateId] = useState<string | null>(null);
  const [designerOpen, setDesignerOpen] = useState(false);

  // Music state & single audio preview element
  const [selectedMusicId, setSelectedMusicId] = useState<string>("");
  const [playingTrackId, setPlayingTrackId] = useState<string | null>(null);
  const [audioProgress, setAudioProgress] = useState<number>(0);
  const audioRef = useRef<HTMLAudioElement | null>(null);

  // On-demand music compose state (persisted in sessionStorage + module single-flight across reloads/route switches)
  const composeState = useFilmCompose();
  const composing = composeState.composing;
  const [composeHint, setComposeHint] = useState("");
  const [composeNotice, setComposeNotice] = useState<string | null>(null);

  // Film title & create submission lock/idempotency
  const [title, setTitle] = useState("");
  const [creating, setCreating] = useState(false);
  const createLockRef = useRef(false);
  const createIdemRef = useRef<{ sig: string; key: string } | null>(null);

  // My Films filter + per-job action locks
  const [mineFilter, setMineFilter] = useState<MineFilter>("all");
  const [busyJobId, setBusyJobId] = useState<number | null>(null);

  // Load initial metadata (AI config, templates, music, compose estimate, default folder)
  const loadMeta = useCallback(async () => {
    setMetaLoading(true);
    try {
      const [cfg, tplRes, musRes, estRes] = await Promise.all([
        filmApi.aiConfig().catch(() => null),
        filmApi.templates(),
        filmApi.music(),
        filmApi.composeEstimate().catch(() => null),
      ]);
      if (cfg) {
        setAiConfig(cfg);
        if (!cfg.ai_configured) setUseAiState(false);
      }
      setAiConfigLoaded(true);
      setTemplates(tplRes.templates);
      setTracks(musRes.tracks);
      if (estRes) setComposeEstimate(estRes);

      setSelectedTemplateId((prev) => {
        if (tplRes.templates.some((t) => t.id === prev)) return prev;
        return tplRes.templates[0]?.id ?? "fast_beat";
      });
    } catch (e) {
      toast.err(errMsg(e));
    } finally {
      setMetaLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadMeta();
    void filmTracker.refresh();
  }, [loadMeta]);

  // Default directory for "按月份选" when user opens `#/films` directly (first gallery or first mount)
  useEffect(() => {
    if (sourceDir || filmLaunch.peek()) return;
    let live = true;
    (async () => {
      try {
        const gals = await galleryAdmin.list().catch(() => []);
        if (live && gals.length > 0 && gals[0].root_path) {
          setSourceDir(gals[0].root_path);
          return;
        }
        const root = await ok(client.GET("/api/fs/list", { params: { query: { path: "/" } } }));
        const firstMount = root.items.find((i) => i.is_dir);
        if (live && firstMount) setSourceDir(firstMount.path);
      } catch {
        // user can pick folder manually
      }
    })();
    return () => {
      live = false;
    };
  }, [sourceDir]);

  // Consume batch launch handoff from FileBrowser / Album / Galleries
  const applyLaunch = useCallback(() => {
    const p = filmLaunch.peek();
    if (!p) return;
    filmLaunch.consume(p.seq);
    setTab("create");
    if (p.mode === "manual" && p.photoPaths && p.photoPaths.length > 0) {
      setPickMode("manual");
      setManualPaths(p.photoPaths);
      if (p.sourceDir) setSourceDir(p.sourceDir);
    } else if (p.sourceDir) {
      setPickMode("month");
      setSourceDir(p.sourceDir);
      if (p.month) setSelectedMonth(p.month);
    }
  }, []);

  useEffect(() => {
    applyLaunch();
    return filmLaunch.subscribe(applyLaunch);
  }, [applyLaunch]);

  // Fetch monthly counts whenever in month mode with a folder
  const loadMonths = useCallback(async (dir: string) => {
    if (!dir || dir === "/") {
      setMonthsData(null);
      setMonthsErr(null);
      return;
    }
    setMonthsLoading(true);
    setMonthsErr(null);
    try {
      const res = await filmApi.months(dir);
      setMonthsData(res);
      setSelectedMonth((prev) => {
        if (prev && res.months.some((m) => m.month === prev)) return prev;
        const firstOk = res.months.find((m) => m.sufficient);
        return firstOk?.month ?? res.months[0]?.month ?? "";
      });
    } catch (e) {
      setMonthsErr(errMsg(e));
      setMonthsData(null);
    } finally {
      setMonthsLoading(false);
    }
  }, []);

  useEffect(() => {
    if (pickMode === "month" && sourceDir) {
      void loadMonths(sourceDir);
    }
  }, [pickMode, sourceDir, loadMonths]);

  // Auto-poll private indexing progress and refresh months automatically when indexing completes
  const wasIndexingRef = useRef(false);
  const isIndexRunning = Boolean(monthsData?.index_status?.running);
  const isIndexRateLimited = Boolean(monthsData?.index_status?.rate_limited);
  useEffect(() => {
    if (isIndexRunning) {
      wasIndexingRef.current = true;
      if (pickMode !== "month" || !sourceDir) return;
      const t = window.setTimeout(async () => {
        try {
          const next = await filmApi.months(sourceDir);
          setMonthsData(next);
          setSelectedMonth((prev) => {
            if (prev && next.months.some((m) => m.month === prev)) return prev;
            const firstOk = next.months.find((m) => m.sufficient);
            return firstOk?.month ?? next.months[0]?.month ?? "";
          });
        } catch {
          // retry on next cycle
        }
      }, 1500);
      return () => window.clearTimeout(t);
    } else if (wasIndexingRef.current) {
      wasIndexingRef.current = false;
      if (isIndexRateLimited) {
        toast.info(
          monthsData?.index_status?.error_message ||
            "网盘触发访问限流，私有索引已暂停，请待冷却结束后重试",
        );
      } else {
        toast.ok("私有索引已完成，已按拍摄时间更新月份列表");
      }
    }
  }, [
    isIndexRunning,
    isIndexRateLimited,
    monthsData?.index_status?.done,
    monthsData?.index_status?.failed,
    monthsData?.index_status?.error_message,
    pickMode,
    sourceDir,
  ]);

  // Resolve currently selected template object (built-in, custom, or unsaved AI-designed inline)
  const activeTemplate: FilmTemplate | null = useMemo(() => {
    if (inlineAiTemplate && selectedTemplateId === "__inline_ai__") {
      return inlineAiTemplate;
    }
    return templates.find((t) => t.id === selectedTemplateId)?.definition ?? templates[0]?.definition ?? null;
  }, [inlineAiTemplate, selectedTemplateId, templates]);

  // Auto-select a server-validated compatible track whenever template or tracks change
  useEffect(() => {
    if (!activeTemplate || tracks.length === 0) return;
    setSelectedMusicId((prev) => {
      const best = pickBestCompatibleTrack(activeTemplate, tracks, prev);
      return best ? best.id : "";
    });
  }, [activeTemplate, tracks]);

  // Cleanup audio element on unmount or route switch
  useEffect(() => {
    return () => {
      if (audioRef.current) {
        audioRef.current.pause();
        audioRef.current.src = "";
        audioRef.current = null;
      }
    };
  }, []);

  const stopAudio = useCallback(() => {
    if (audioRef.current) {
      audioRef.current.pause();
    }
    setPlayingTrackId(null);
    setAudioProgress(0);
  }, []);

  const togglePlayTrack = (track: MusicTrack) => {
    if (playingTrackId === track.id) {
      stopAudio();
      return;
    }
    if (!audioRef.current) {
      audioRef.current = new Audio();
      audioRef.current.addEventListener("ended", () => {
        setPlayingTrackId(null);
        setAudioProgress(0);
      });
      audioRef.current.addEventListener("timeupdate", () => {
        const a = audioRef.current;
        if (a && a.duration > 0 && isFinite(a.duration)) {
          setAudioProgress(a.currentTime / a.duration);
        }
      });
      audioRef.current.addEventListener("error", () => {
        setPlayingTrackId(null);
        toast.err("试听音频加载失败");
      });
    }
    const a = audioRef.current;
    a.pause();
    a.src = filmMusicAudioUrl(track.id);
    setPlayingTrackId(track.id);
    setAudioProgress(0);
    void a.play().catch(() => {
      setPlayingTrackId(null);
    });
  };

  // Trigger private EXIF & thumbnail indexing (NEVER creates or exposes a public gallery!)
  const handleStartIndex = async () => {
    if (!sourceDir || indexingDir || isIndexRunning) return;
    setIndexingDir(true);
    try {
      const st = await filmApi.startDirIndex(sourceDir);
      setMonthsData((prev) => (prev ? { ...prev, index_status: st } : prev));
      toast.ok("已启动私有相册索引（不会公开你的照片），完成后将自动刷新月份");
      if (!st.running) {
        await loadMonths(sourceDir);
      }
    } catch (e) {
      toast.err(errMsg(e));
    } finally {
      setIndexingDir(false);
    }
  };

  // Rename / Delete custom template
  const handleRenameTemplate = async (item: TemplateListItem) => {
    const next = await ask("重命名模板", {
      label: "新的模板名称",
      value: item.name,
      confirm: "保存",
    });
    if (!next || !next.trim() || next.trim() === item.name) return;
    try {
      const updated = await filmApi.updateTemplate(item.id, { name: next.trim() });
      setTemplates((prev) => prev.map((t) => (t.id === item.id ? updated : t)));
      toast.ok("模板已重命名");
    } catch (e) {
      toast.err(errMsg(e));
    }
  };

  const handleDeleteTemplate = async (item: TemplateListItem) => {
    const yes = await confirmDlg(`删除模板「${item.name}」？`, {
      label: "删除后不会影响已生成的成片，仅从「我的模板」移除。",
      confirm: "删除",
      danger: true,
    });
    if (!yes) return;
    try {
      await filmApi.deleteTemplate(item.id);
      setTemplates((prev) => prev.filter((t) => t.id !== item.id));
      if (selectedTemplateId === item.id) {
        setSelectedTemplateId("fast_beat");
      }
      toast.ok("已删除自定义模板");
    } catch (e) {
      toast.err(errMsg(e));
    }
  };

  // Apply a completed AI music composition result (both fresh clicks and reload/route-switch resumes)
  const applyComposeResult = useCallback(async (res: ComposeMusicResponse) => {
    const [musRes, estRes] = await Promise.all([
      filmApi.music(),
      filmApi.composeEstimate().catch(() => null),
    ]);
    setTracks(musRes.tracks);
    if (estRes) setComposeEstimate(estRes);
    setSelectedMusicId(res.track.id);
    if (res.notice) {
      setComposeNotice(res.notice);
      toast.info(res.notice);
    } else if (res.reused_idempotency) {
      toast.ok(`已恢复作曲结果「${res.track.title}」（未重复计费）`);
    } else {
      toast.ok(`专属配乐「${res.track.title}」已生成（约 ${formatUsd(res.charged_cost_usd)}）`);
    }
  }, []);

  // On mount (after reload or route switch), resume any in-flight compose session with the same idempotency_key
  useEffect(() => {
    const p = filmComposeController.resumeIfPending();
    if (!p) return;
    let alive = true;
    void p
      .then((res) => {
        if (alive) void applyComposeResult(res);
      })
      .catch((e) => {
        if (alive) toast.err(errMsg(e));
      });
    return () => {
      alive = false;
    };
  }, [applyComposeResult]);

  // On-demand AI music composition (ONLY on explicit click; key persisted in sessionStorage before request)
  const handleComposeMusic = async () => {
    if (composing || !activeTemplate) return;
    const sig = JSON.stringify([activeTemplate.id, composeHint.trim()]);
    setComposeNotice(null);

    const pending = filmComposeController.getPending();
    let forceNew = false;
    if (pending && pending.sig !== sig) {
      const discardAndNew = await confirmDlg("上一次作曲尚未确认完成", {
        label: `上次作曲（${pending.promptHint ? `提示「${pending.promptHint}」` : `模板 ${pending.templateId ?? ""}`}）因网络中断尚未取回结果。现在按新要求重新作曲可能会产生新的费用；你也可以点击「取消」后直接恢复上一次作曲（不重复计费）。`,
        confirm: "按新要求重新作曲",
        danger: true,
      });
      if (!discardAndNew) return;
      forceNew = true;
    }

    try {
      const res = await filmComposeController.start({
        sig,
        templateId: selectedTemplateId === "__inline_ai__" ? undefined : activeTemplate.id,
        template: selectedTemplateId === "__inline_ai__" ? activeTemplate : undefined,
        promptHint: composeHint.trim() || undefined,
        forceNew,
      });
      await applyComposeResult(res);
    } catch (e) {
      toast.err(errMsg(e));
    }
  };

  const handleResumePendingCompose = async () => {
    if (composing) return;
    const p = filmComposeController.resumeIfPending();
    if (!p) return;
    try {
      const res = await p;
      await applyComposeResult(res);
    } catch (e) {
      toast.err(errMsg(e));
    }
  };

  // Photo count, track compatibility & validation
  const selectedMonthBucket = useMemo(
    () => monthsData?.months.find((m) => m.month === selectedMonth) ?? null,
    [monthsData, selectedMonth],
  );
  const currentPhotoCount = pickMode === "month" ? selectedMonthBucket?.count ?? 0 : manualPaths.length;
  const shortfall = countShortfall(currentPhotoCount);
  const selectedTrack = tracks.find((t) => t.id === selectedMusicId) ?? null;
  const musicCompat = useMemo(() => {
    if (!activeTemplate) return null;
    if (!selectedTrack) {
      return {
        ok: false,
        durationSecs: 0,
        reason: "曲库中暂无与当前模板节拍时长匹配（28–33 秒）的配乐，请点击「为这条片作曲」或更换模板",
      };
    }
    return checkTemplateMusicCompatibility(activeTemplate, selectedTrack);
  }, [activeTemplate, selectedTrack]);
  const canSubmit =
    Boolean(activeTemplate) &&
    shortfall.sufficient &&
    Boolean(musicCompat?.ok) &&
    (pickMode === "manual" || (Boolean(sourceDir) && Boolean(selectedMonth))) &&
    !creating;

  // Submit new film job (ref-locked + draft idempotency key so duplicate clicks never create duplicate tasks)
  const handleCreateFilm = async () => {
    if (createLockRef.current || !canSubmit || !activeTemplate) return;

    // If first time & AI is on and configured, acknowledge automatically on explicit start
    if (!noticeAcked) {
      filmNotice.ack();
      setNoticeAcked(true);
    }

    const effectiveUseAi = Boolean(aiConfig?.ai_configured && useAi);
    const sig = filmDraftFingerprint({
      mode: pickMode,
      sourceDir,
      month: selectedMonth,
      photoPaths: manualPaths,
      templateId: selectedTemplateId,
      musicId: selectedMusicId,
      useAi: effectiveUseAi,
      title,
    });
    if (!createIdemRef.current || createIdemRef.current.sig !== sig) {
      createIdemRef.current = { sig, key: makeIdempotencyKey("film") };
    }

    createLockRef.current = true;
    setCreating(true);
    stopAudio();
    try {
      const created = await filmApi.create({
        title: title.trim() || undefined,
        template_id: selectedTemplateId === "__inline_ai__" ? undefined : activeTemplate.id,
        template: selectedTemplateId === "__inline_ai__" ? activeTemplate : undefined,
        template_is_ai: selectedTemplateId === "__inline_ai__" || Boolean(activeTemplate.ai_designed),
        music_id: selectedMusicId || undefined,
        photo_paths: pickMode === "manual" ? manualPaths : undefined,
        source_dir: pickMode === "month" ? sourceDir : undefined,
        month: pickMode === "month" ? selectedMonth : undefined,
        use_ai: effectiveUseAi,
        idempotency_key: createIdemRef.current.key,
      });
      createIdemRef.current = null;
      filmTracker.noteCreated(created);
      toast.ok(`已提交「${created.title}」，开始生成`);
      go(`#/films/${created.id}`);
    } catch (e) {
      toast.err(errMsg(e));
    } finally {
      createLockRef.current = false;
      setCreating(false);
    }
  };

  // My Films helpers
  const activeCount = useMemo(() => jobs.filter((j) => isFilmJobActive(j.status)).length, [jobs]);
  const filteredJobs = useMemo(() => {
    if (mineFilter === "all") return jobs;
    if (mineFilter === "done") return jobs.filter((j) => j.status === "done");
    if (mineFilter === "active") return jobs.filter((j) => isFilmJobActive(j.status));
    return jobs.filter((j) => j.status === "failed" || j.status === "cancelled");
  }, [jobs, mineFilter]);

  const handleQuickCancel = async (j: FilmJobSummary) => {
    if (busyJobId === j.id) return;
    setBusyJobId(j.id);
    try {
      await filmApi.cancel(j.id);
      toast.info("已取消生成任务");
      await filmTracker.refresh();
    } catch (e) {
      toast.err(errMsg(e));
    } finally {
      setBusyJobId(null);
    }
  };

  const handleQuickRetry = async (j: FilmJobSummary) => {
    if (busyJobId === j.id) return;
    setBusyJobId(j.id);
    try {
      const created = await filmApi.retry(j.id);
      filmTracker.noteCreated(created);
      toast.ok(`已重新排队「${created.title}」`);
      go(`#/films/${created.id}`);
    } catch (e) {
      toast.err(errMsg(e));
    } finally {
      setBusyJobId(null);
    }
  };

  const handleQuickDelete = async (j: FilmJobSummary) => {
    try {
      await filmApi.remove(j.id);
      filmTracker.noteRemoved(j.id);
      toast.ok("已删除成片");
    } catch (e) {
      toast.err(errMsg(e));
    }
  };

  // Route `#/films/<id>`: render full detail / preview / edit view
  if (routeJobId !== null) {
    const live = jobs.find((j) => j.id === routeJobId) ?? null;
    return (
      <div className="mx-auto max-w-6xl py-4">
        <FilmDetailView
          jobId={routeJobId}
          liveSummary={live}
          tracks={tracks}
          aiConfigLoaded={aiConfigLoaded}
          aiConfigured={Boolean(aiConfig?.ai_configured)}
          onBack={() => go("#/films/mine")}
          onOpenJob={(id) => go(`#/films/${id}`)}
          onDeleted={() => go("#/films/mine")}
        />
      </div>
    );
  }

  const builtinTemplates = templates.filter((t) => t.builtin);
  const customTemplates = templates.filter((t) => !t.builtin);

  return (
    <div className="mx-auto max-w-6xl space-y-5 py-4" data-films-page="">
      <PageHeader
        title="一键成片"
        desc="按月份或自选照片，挑选风格与配乐，自动生成约 30 秒带花字的 1080×1920 竖屏短片。"
        actions={
          <Tabs<MainTab>
            value={tab}
            onChange={(v) => {
              setTab(v);
              go(v === "mine" ? "#/films/mine" : "#/films");
            }}
            tabs={[
              { id: "create", label: "制作新短片", icon: <Film className="size-3.5" /> },
              {
                id: "mine",
                label: (
                  <span className="inline-flex items-center gap-1.5">
                    我的成片
                    {jobs.length > 0 && (
                      <span className="rounded-md bg-surface-2 px-1.5 py-0.5 text-[11px] tabular-nums text-fg-2">
                        {jobs.length}
                      </span>
                    )}
                    {activeCount > 0 && <Badge tone="accent">{activeCount} 进行中</Badge>}
                  </span>
                ),
              },
            ]}
          />
        }
      />

      {/* Running / queued jobs quick banner on studio tab */}
      {tab === "create" && activeCount > 0 && (
        <div
          className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-accent/25 bg-accent-soft/60 px-4 py-3"
          data-films-active-banner=""
        >
          <div className="flex min-w-0 items-center gap-2.5">
            <Loader2 className="size-4 shrink-0 animate-spin text-accent" />
            <div className="min-w-0 text-xs sm:text-[13px]">
              <span className="font-medium text-fg">
                当前有 {activeCount} 条短片正在后台生成
              </span>
              <span className="ml-2 text-muted">
                {filmStageMeta(
                  jobs.find((j) => isFilmJobActive(j.status))!.status,
                  jobs.find((j) => isFilmJobActive(j.status))!.stage,
                  jobs.find((j) => isFilmJobActive(j.status))!.queue_position,
                ).label}
              </span>
            </div>
          </div>
          <Button
            size="sm"
            variant="outline"
            onClick={() => {
              const firstActive = jobs.find((j) => isFilmJobActive(j.status));
              if (firstActive) go(`#/films/${firstActive.id}`);
            }}
          >
            查看进度
          </Button>
        </div>
      )}

      {/* First-time AI privacy notice */}
      {tab === "create" && !noticeAcked && (
        <section
          role="region"
          aria-label="AI 隐私与使用说明"
          data-film-first-notice=""
          className="rounded-2xl border border-line-2 bg-surface-0 p-4 shadow-card sm:p-5"
        >
          <div className="flex flex-col gap-3 sm:flex-row sm:items-start">
            <span className="flex size-9 shrink-0 items-center justify-center rounded-xl bg-accent-soft text-accent">
              <ShieldAlert className="size-5" />
            </span>
            <div className="min-w-0 flex-1 space-y-2">
              <h2 className="text-sm font-semibold text-fg">首次使用提示：照片隐私与 AI 选项</h2>
              <p className="text-[13px] leading-relaxed text-muted">
                {aiConfig?.ai_configured ? (
                  <>
                    开启 AI 辅助时，系统仅会将<strong>缩小后的照片（长边不超过 512px，已去除 EXIF、定位信息与文件名）</strong>
                    发送给已配置的 AI 服务商（{aiConfig.provider} · {aiConfig.model}），用于智能选片、识别主体与店招文字、以及撰写花字文案。不发送原图；你也可以随时选择「不用 AI」按本地规则生成。
                  </>
                ) : (
                  <>
                    开启 AI 辅助时，系统会将缩小后的照片（不超过 512px，不含原图、EXIF 和文件名）发送给已配置的 AI 服务商。当前服务器尚未配置 AI 服务商，将自动以「不用 AI」的本地规则模式继续生成。
                  </>
                )}
              </p>
              <div className="flex flex-wrap items-center gap-2 pt-1">
                {aiConfig?.ai_configured && (
                  <Button
                    size="sm"
                    variant="primary"
                    data-notice-accept-ai=""
                    onClick={() => {
                      filmNotice.ack();
                      setNoticeAcked(true);
                      setUseAi(true);
                    }}
                  >
                    了解，使用 AI 生成
                  </Button>
                )}
                <Button
                  size="sm"
                  variant={aiConfig?.ai_configured ? "outline" : "primary"}
                  data-notice-no-ai=""
                  onClick={() => {
                    filmNotice.ack();
                    setNoticeAcked(true);
                    setUseAi(false);
                    toast.info("已切换为「不用 AI」纯规则模式");
                  }}
                >
                  不用 AI 继续（本地规则）
                </Button>
              </div>
            </div>
          </div>
        </section>
      )}

      {tab === "create" ? (
        metaLoading && templates.length === 0 ? (
          <div className="flex items-center justify-center py-20">
            <Spinner />
          </div>
        ) : (
          <div className="grid grid-cols-1 gap-6 lg:grid-cols-[minmax(0,1fr)_320px]">
            {/* Left main studio column */}
            <div className="min-w-0 space-y-5">
              {/* STEP 1: 选照片 */}
              <section
                className="space-y-4 rounded-2xl border border-line bg-panel p-4 shadow-card sm:p-5"
                data-film-step="photos"
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div>
                    <h2 className="text-[15px] font-semibold text-fg">1. 选择照片</h2>
                    <p className="mt-0.5 text-xs text-muted">
                      至少需要 {MIN_PHOTOS_REQUIRED} 张照片，系统会自动去重、评分与排序。
                    </p>
                  </div>
                  <Tabs<PickMode>
                    value={pickMode}
                    onChange={setPickMode}
                    tabs={[
                      { id: "month", label: "按月份选", icon: <Calendar className="size-3.5" /> },
                      { id: "manual", label: "自己挑选", icon: <ImageIcon className="size-3.5" /> },
                    ]}
                  />
                </div>

                {pickMode === "month" ? (
                  <div className="space-y-3" data-film-month-picker="">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="flex min-w-0 flex-1 items-center gap-2 rounded-xl border border-line bg-surface-0 px-3 py-2 text-xs text-fg-2">
                        <FolderOpen className="size-4 shrink-0 text-faint" />
                        <span className="truncate font-mono" data-film-source-dir="">
                          {sourceDir || "尚未选择照片文件夹"}
                        </span>
                      </span>
                      <Button
                        size="sm"
                        variant="outline"
                        data-film-pick-dir=""
                        onClick={() => setDirPickerOpen(true)}
                      >
                        选择文件夹
                      </Button>
                    </div>

                    {monthsErr && (
                      <p className="rounded-xl border border-danger/30 bg-danger/10 px-3 py-2 text-xs text-danger">
                        {monthsErr}
                      </p>
                    )}

                    {/* Private indexing live progress or fallback notice */}
                    {isIndexRunning && monthsData?.index_status ? (
                      <div
                        className="space-y-2 rounded-xl border border-accent/30 bg-accent-soft/40 p-3 text-xs text-fg-2"
                        data-film-index-progress=""
                      >
                        <div className="flex items-center justify-between gap-2">
                          <span className="inline-flex items-center gap-2 font-medium text-fg">
                            <Loader2 className="size-3.5 animate-spin text-accent" />
                            正在建立私有索引（仅本地读取拍摄时间，不会公开照片）…
                          </span>
                          <span className="tabular-nums text-muted">
                            {monthsData.index_status.done + monthsData.index_status.failed} / {monthsData.index_status.total}
                          </span>
                        </div>
                        <div className="h-1.5 w-full overflow-hidden rounded-full bg-surface-2">
                          <div
                            className="h-full rounded-full bg-accent transition-[width] duration-300"
                            style={{
                              width: `${
                                monthsData.index_status.total > 0
                                  ? Math.min(
                                      100,
                                      Math.round(
                                        ((monthsData.index_status.done + monthsData.index_status.failed) /
                                          monthsData.index_status.total) *
                                          100,
                                      ),
                                    )
                                  : 10
                              }%`,
                            }}
                          />
                        </div>
                      </div>
                    ) : isIndexRateLimited && monthsData?.index_status ? (
                      <div
                        className="flex flex-col gap-2.5 rounded-xl border border-warn/30 bg-warn/10 p-3 text-xs text-fg-2"
                        data-film-index-rate-limit=""
                      >
                        <div className="flex items-start gap-2">
                          <AlertTriangle className="mt-0.5 size-4 shrink-0 text-warn" />
                          <span className="leading-relaxed">
                            <strong className="text-fg">网盘触发访问限流，私有索引已自动停止：</strong>
                            {monthsData.index_status.error_message || "115 访问过于频繁，请稍后再试"}
                            {monthsData.index_status.retry_after_secs
                              ? `（预计冷却约 ${monthsData.index_status.retry_after_secs} 秒）`
                              : ""}
                            。已完成 {monthsData.index_status.done} / {monthsData.index_status.total} 张，已生成的缩略图可继续正常使用，冷却结束后可点击重试继续索引。
                          </span>
                        </div>
                        <div className="flex flex-wrap items-center gap-1.5">
                          <Button
                            size="sm"
                            variant="outline"
                            loading={indexingDir}
                            data-film-build-index=""
                            onClick={handleStartIndex}
                          >
                            <DatabaseZap className="size-3.5" /> 冷却后继续索引
                          </Button>
                          <Button
                            size="sm"
                            variant="ghost"
                            data-film-switch-manual=""
                            onClick={() => {
                              setPickMode("manual");
                              setPhotoPickerOpen(true);
                            }}
                          >
                            改为自己挑选
                          </Button>
                        </div>
                      </div>
                    ) : monthsData && monthsData.unindexed_photos > 0 ? (
                      <div
                        className="flex flex-col gap-2.5 rounded-xl border border-warn/30 bg-warn/10 p-3 text-xs text-fg-2 sm:flex-row sm:items-center sm:justify-between"
                        data-film-index-notice=""
                      >
                        <div className="flex items-start gap-2">
                          <AlertTriangle className="mt-0.5 size-4 shrink-0 text-warn" />
                          <span>
                            该目录中 <strong>{monthsData.unindexed_photos} 张</strong>照片尚未建立相册索引，当前按<strong>文件修改时间</strong>归月。点击「建立私有索引」仅提取拍摄时间与缩略图，<strong>不会公开照片</strong>；也可改为自己挑选。
                          </span>
                        </div>
                        <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                          <Button
                            size="sm"
                            variant="outline"
                            loading={indexingDir}
                            data-film-build-index=""
                            onClick={handleStartIndex}
                          >
                            <DatabaseZap className="size-3.5" /> 建立私有索引
                          </Button>
                          <Button
                            size="sm"
                            variant="ghost"
                            data-film-switch-manual=""
                            onClick={() => {
                              setPickMode("manual");
                              setPhotoPickerOpen(true);
                            }}
                          >
                            改为自己挑选
                          </Button>
                        </div>
                      </div>
                    ) : monthsData && monthsData.indexed_without_taken_at > 0 ? (
                      <div
                        className="flex flex-col gap-2 rounded-xl border border-line bg-surface-0 p-3 text-xs text-muted sm:flex-row sm:items-center sm:justify-between"
                        data-film-no-exif-notice=""
                      >
                        <span>
                          已完成私有相册索引；其中 <strong className="text-fg">{monthsData.indexed_without_taken_at} 张</strong>照片不含拍摄时间（EXIF），已按文件修改时间归月。
                        </span>
                        <Button
                          size="sm"
                          variant="ghost"
                          className="shrink-0 self-start sm:self-center"
                          data-film-switch-manual=""
                          onClick={() => {
                            setPickMode("manual");
                            setPhotoPickerOpen(true);
                          }}
                        >
                          改为自己挑选
                        </Button>
                      </div>
                    ) : null}

                    {monthsLoading ? (
                      <div className="flex items-center justify-center py-8">
                        <Spinner />
                      </div>
                    ) : !sourceDir ? (
                      <Empty
                        icon={<FolderOpen className="size-8" />}
                        title="请选择存放照片的网盘文件夹"
                      >
                        <Button size="sm" variant="primary" onClick={() => setDirPickerOpen(true)}>
                          选择文件夹
                        </Button>
                      </Empty>
                    ) : monthsData && monthsData.months.length === 0 ? (
                      <Empty
                        icon={<Calendar className="size-8" />}
                        title="该文件夹下没有找到支持的照片"
                      >
                        {monthsData.subfolders.length > 0 ? (
                          <div className="mt-2 space-y-2">
                            <p className="text-xs text-muted">点击下方子文件夹直接进入，或切换到「自己挑选」：</p>
                            <div className="flex flex-wrap justify-center gap-1.5" data-film-empty-subfolders="">
                              {monthsData.subfolders.map((sf) => (
                                <Button
                                  key={sf.path}
                                  size="sm"
                                  variant="outline"
                                  data-film-subfolder={sf.path}
                                  onClick={() => setSourceDir(sf.path)}
                                >
                                  <FolderOpen className="size-3.5 text-amber-500" /> {sf.name}
                                </Button>
                              ))}
                            </div>
                          </div>
                        ) : (
                          "可换一个文件夹，或切换到「自己挑选」从多个目录选取。"
                        )}
                      </Empty>
                    ) : (
                      <div className="grid grid-cols-2 gap-2.5 sm:grid-cols-3 md:grid-cols-4">
                        {(monthsData?.months ?? []).map((m) => {
                          const active = selectedMonth === m.month;
                          return (
                            <button
                              key={m.month}
                              type="button"
                              data-month-card={m.month}
                              aria-pressed={active}
                              onClick={() => setSelectedMonth(m.month)}
                              className={cx(
                                "flex flex-col items-start gap-1.5 rounded-xl border p-3 text-left transition-[background-color,border-color] duration-150 focus-visible:ring-2 focus-visible:ring-accent/50 focus-visible:outline-none",
                                active
                                  ? "border-accent bg-accent-soft/50"
                                  : "border-line bg-surface-0 hover:bg-hover",
                              )}
                            >
                              <div className="flex w-full items-center justify-between gap-1">
                                <span className="text-[13px] font-semibold text-fg">
                                  {formatMonthLabel(m.month)}
                                </span>
                                {active && <Check className="size-3.5 shrink-0 text-accent" />}
                              </div>
                              <div className="flex w-full flex-wrap items-center justify-between gap-1 text-xs">
                                <span className="text-muted tabular-nums">{m.count} 张</span>
                                {m.sufficient ? (
                                  <Badge tone="ok">可成片</Badge>
                                ) : (
                                  <Badge tone="warn">还差 {m.missing} 张</Badge>
                                )}
                              </div>
                            </button>
                          );
                        })}
                      </div>
                    )}
                  </div>
                ) : (
                  <div className="space-y-3" data-film-manual-picker="">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex flex-wrap items-center gap-2 text-xs">
                        <span className="font-medium text-fg tabular-nums">
                          已选 {manualPaths.length} 张照片
                        </span>
                        {!shortfall.sufficient ? (
                          <Badge tone="warn">还差 {shortfall.missing} 张</Badge>
                        ) : manualPaths.length > MAX_CANDIDATE_PHOTOS ? (
                          <Badge tone="warn" data-film-overcap-badge="">
                            超出 {MAX_CANDIDATE_PHOTOS} 张上限，提交时将均匀抽样 {MAX_CANDIDATE_PHOTOS} 张
                          </Badge>
                        ) : (
                          <Badge tone="ok">已满足 {MIN_PHOTOS_REQUIRED} 张要求</Badge>
                        )}
                      </div>
                      <div className="flex flex-wrap items-center gap-2">
                        {manualPaths.length > 0 && (
                          <Button size="sm" variant="ghost" onClick={() => setManualPaths([])}>
                            清空
                          </Button>
                        )}
                        <Button
                          size="sm"
                          variant="primary"
                          data-film-open-photo-picker=""
                          onClick={() => setPhotoPickerOpen(true)}
                        >
                          <ImageIcon className="size-3.5" /> 从网盘挑选照片
                        </Button>
                      </div>
                    </div>

                    {manualPaths.length === 0 ? (
                      <div className="rounded-xl border border-dashed border-line-2 bg-surface-0 px-4 py-8 text-center text-xs text-muted">
                        还没有挑选照片。点击「从网盘挑选照片」，或在文件列表、相册视图里勾选照片后点击「一键成片」。
                      </div>
                    ) : (
                      <div className="grid max-h-56 grid-cols-4 gap-2 overflow-y-auto pr-1 scroll-thin sm:grid-cols-6 md:grid-cols-8">
                        {manualPaths.map((p) => (
                          <div
                            key={p}
                            className="group relative aspect-square overflow-hidden rounded-lg border border-line bg-surface-2"
                          >
                            <FilmPhotoThumb path={p} alt={baseName(p)} />
                            <button
                              type="button"
                              aria-label={`移除 ${baseName(p)}`}
                              onClick={() => setManualPaths((prev) => prev.filter((x) => x !== p))}
                              className="absolute top-1 right-1 flex size-5 items-center justify-center rounded-full bg-black/65 text-white hover:bg-danger"
                            >
                              <X className="size-3" />
                            </button>
                          </div>
                        ))}
                      </div>
                    )}
                  </div>
                )}

                {!shortfall.sufficient && currentPhotoCount > 0 && (
                  <p
                    className="rounded-xl border border-warn/30 bg-warn/10 px-3 py-2 text-xs text-warn"
                    data-film-shortfall-msg=""
                  >
                    {shortfall.message}
                  </p>
                )}
              </section>

              {/* STEP 2: 选风格（模板） */}
              <section
                className="space-y-4 rounded-2xl border border-line bg-panel p-4 shadow-card sm:p-5"
                data-film-step="templates"
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div>
                    <h2 className="text-[15px] font-semibold text-fg">2. 选择风格模板</h2>
                    <p className="mt-0.5 text-xs text-muted">
                      内置三套风格、你保存的自定义模板，或让 AI 按一句话重新组合节奏与转场。
                    </p>
                  </div>
                  <Button
                    size="sm"
                    variant="outline"
                    data-film-open-ai-designer=""
                    onClick={() => setDesignerOpen(true)}
                  >
                    <Sparkles className="size-3.5 text-accent" /> 让 AI 设计模板
                  </Button>
                </div>

                {/* Built-in templates */}
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-3">
                  {builtinTemplates.map((item) => {
                    const tpl = item.definition;
                    const active = selectedTemplateId === item.id;
                    return (
                      <button
                        key={item.id}
                        type="button"
                        data-template-card={item.id}
                        aria-pressed={active}
                        onMouseEnter={() => setHoveredTemplateId(item.id)}
                        onMouseLeave={() => setHoveredTemplateId(null)}
                        onClick={() => setSelectedTemplateId(item.id)}
                        className={cx(
                          "flex gap-3 rounded-xl border p-3 text-left transition-[background-color,border-color] duration-150 focus-visible:ring-2 focus-visible:ring-accent/50 focus-visible:outline-none",
                          active
                            ? "border-accent bg-accent-soft/50"
                            : "border-line bg-surface-0 hover:bg-hover",
                        )}
                      >
                        <FilmTemplatePreview
                          template={tpl}
                          compact
                          animate={active || hoveredTemplateId === item.id}
                        />
                        <div className="flex min-w-0 flex-1 flex-col justify-between gap-1">
                          <div>
                            <div className="flex items-center justify-between gap-1">
                              <span className="truncate text-sm font-semibold text-fg">{item.name}</span>
                              {active && <Check className="size-4 shrink-0 text-accent" />}
                            </div>
                            <p className="mt-1 line-clamp-2 text-xs text-muted">
                              {item.description}
                            </p>
                          </div>
                          <div className="flex flex-wrap gap-1 pt-1">
                            <Badge>{Math.round(item.bpm)} BPM</Badge>
                            <Badge>{item.unique_photo_slots} 图</Badge>
                          </div>
                        </div>
                      </button>
                    );
                  })}
                </div>

                {/* Inline AI-designed template (unsaved tryout) */}
                {inlineAiTemplate && (
                  <div
                    className={cx(
                      "flex flex-wrap items-center gap-3 rounded-xl border p-3",
                      selectedTemplateId === "__inline_ai__"
                        ? "border-accent bg-accent-soft/50"
                        : "border-line bg-surface-0",
                    )}
                    data-template-card="__inline_ai__"
                  >
                    <FilmTemplatePreview template={inlineAiTemplate} compact animate />
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-sm font-semibold text-fg">{inlineAiTemplate.name}</span>
                        <Badge tone="accent">AI 临时试用</Badge>
                      </div>
                      <p className="mt-1 text-xs text-muted">{inlineAiTemplate.description}</p>
                    </div>
                    <Button
                      size="sm"
                      variant={selectedTemplateId === "__inline_ai__" ? "primary" : "outline"}
                      onClick={() => setSelectedTemplateId("__inline_ai__")}
                    >
                      {selectedTemplateId === "__inline_ai__" ? "已选中" : "选用"}
                    </Button>
                  </div>
                )}

                {/* Custom saved templates ("我的模板") */}
                {customTemplates.length > 0 && (
                  <div className="space-y-2 pt-1">
                    <h3 className="text-xs font-medium text-muted">我的模板（{customTemplates.length}）</h3>
                    <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                      {customTemplates.map((item) => {
                        const tpl = item.definition;
                        const active = selectedTemplateId === item.id;
                        return (
                          <div
                            key={item.id}
                            data-template-card={item.id}
                            className={cx(
                              "flex items-center gap-3 rounded-xl border p-2.5",
                              active
                                ? "border-accent bg-accent-soft/50"
                                : "border-line bg-surface-0 hover:bg-hover",
                            )}
                          >
                            <button
                              type="button"
                              aria-pressed={active}
                              onClick={() => setSelectedTemplateId(item.id)}
                              className="flex min-w-0 flex-1 items-center gap-3 text-left focus-visible:outline-none"
                            >
                              <FilmTemplatePreview template={tpl} compact animate={active} />
                              <div className="min-w-0 flex-1">
                                <div className="flex items-center gap-1.5">
                                  <span className="truncate text-sm font-semibold text-fg">
                                    {item.name}
                                  </span>
                                  {tpl.ai_designed && <Badge tone="accent">AI</Badge>}
                                </div>
                                <p className="mt-0.5 truncate text-xs text-muted">
                                  {Math.round(item.bpm)} BPM · 约 {item.estimated_duration_secs.toFixed(0)} 秒
                                </p>
                              </div>
                            </button>
                            <div className="flex shrink-0 items-center gap-1">
                              <IconButton
                                size="sm"
                                label="重命名模板"
                                onClick={() => handleRenameTemplate(item)}
                              >
                                <Pencil className="size-3.5" />
                              </IconButton>
                              <IconButton
                                size="sm"
                                label="删除模板"
                                className="hover:text-danger"
                                onClick={() => handleDeleteTemplate(item)}
                              >
                                <Trash2 className="size-3.5" />
                              </IconButton>
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  </div>
                )}
              </section>

              {/* STEP 3: 选配乐 & 按需作曲 */}
              <section
                className="space-y-4 rounded-2xl border border-line bg-panel p-4 shadow-card sm:p-5"
                data-film-step="music"
              >
                <div>
                  <h2 className="text-[15px] font-semibold text-fg">3. 配乐与作曲</h2>
                  <p className="mt-0.5 text-xs text-muted">
                    从内置曲库试听并选择配乐，或手动点击下方按钮为当前模板生成专属 AI 配乐。
                  </p>
                </div>

                {/* Music library list */}
                <div className="space-y-2" data-film-music-list="">
                  {tracks.map((tr) => {
                    const selected = selectedMusicId === tr.id;
                    const playing = playingTrackId === tr.id;
                    const compat = activeTemplate
                      ? checkTemplateMusicCompatibility(activeTemplate, tr)
                      : { ok: true, durationSecs: 30 };
                    return (
                      <div
                        key={tr.id}
                        data-music-track={tr.id}
                        data-music-compatible={compat.ok ? "1" : "0"}
                        className={cx(
                          "flex items-center gap-3 rounded-xl border px-3 py-2.5 transition-[background-color,border-color] duration-150",
                          selected
                            ? compat.ok
                              ? "border-accent bg-accent-soft/50"
                              : "border-warn bg-warn/10"
                            : "border-line bg-surface-0 hover:bg-hover",
                        )}
                      >
                        <IconButton
                          size="sm"
                          label={playing ? `暂停试听 ${tr.title}` : `试听 ${tr.title}`}
                          data-music-play={tr.id}
                          className={cx(
                            "rounded-full border border-line bg-panel",
                            playing && "border-accent text-accent",
                          )}
                          onClick={() => togglePlayTrack(tr)}
                        >
                          {playing ? <Pause className="size-3.5" /> : <Play className="size-3.5" />}
                        </IconButton>

                        <button
                          type="button"
                          aria-pressed={selected}
                          onClick={() => setSelectedMusicId(tr.id)}
                          className="min-w-0 flex-1 text-left focus-visible:outline-none"
                        >
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span className="truncate text-[13px] font-medium text-fg">
                              {tr.title}
                            </span>
                            <Badge>{Math.round(tr.bpm)} BPM</Badge>
                            {tr.is_ai_generated && <Badge tone="accent">AI 作曲</Badge>}
                            {tr.is_test && <Badge>测试音</Badge>}
                            {!compat.ok && (
                              <Badge tone="warn">
                                约 {compat.durationSecs.toFixed(1)}s · 时长不匹配
                              </Badge>
                            )}
                          </div>
                          {tr.description && (
                            <p className="mt-0.5 truncate text-xs text-muted">{tr.description}</p>
                          )}
                          {playing && (
                            <div className="mt-1.5 h-1 w-full overflow-hidden rounded-full bg-surface-2">
                              <div
                                className="h-full bg-accent transition-[width] duration-150"
                                style={{ width: `${Math.round(audioProgress * 100)}%` }}
                              />
                            </div>
                          )}
                        </button>

                        <span className="shrink-0 text-xs text-faint tabular-nums">
                          {Math.round(tr.duration_secs)}s
                        </span>
                        {selected && <Check className="size-4 shrink-0 text-accent" />}
                      </div>
                    );
                  })}
                </div>

                {/* Standalone "为这条片作曲" block */}
                <div
                  className="space-y-2.5 rounded-xl border border-line-2 bg-surface-0 p-3.5"
                  data-film-compose-box=""
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <Wand2 className="size-4 text-accent" />
                      <span className="text-[13px] font-semibold text-fg">为这条片作曲（按需付费调用）</span>
                    </div>
                    <Badge
                      tone={
                        composeEstimate?.configured && !composeEstimate?.would_exceed_budget
                          ? "accent"
                          : "neutral"
                      }
                    >
                      预计费用：约{" "}
                      {formatUsd(
                        composeEstimate?.estimated_cost_usd ?? aiConfig?.music_estimated_cost_usd ?? 0.1,
                      )}{" "}
                      / 次
                    </Badge>
                  </div>
                  <p className="text-xs text-muted">
                    不会自动触发；只有点击下方按钮时才会调用作曲模型，并自动校验节拍与高潮对齐。
                    {composeEstimate?.warning && (
                      <span className="ml-1 text-warn">（{composeEstimate.warning}）</span>
                    )}
                  </p>
                  <div className="flex flex-col gap-2 sm:flex-row sm:items-center">
                    <Input
                      ctl="sm"
                      className="w-full min-w-0 sm:flex-1"
                      placeholder="可选补充曲风提示，如：轻快海边木吉他与钢琴"
                      value={composeHint}
                      onChange={(e) => setComposeHint(e.target.value)}
                      data-compose-hint=""
                    />
                    <Button
                      size="sm"
                      variant="outline"
                      className="shrink-0"
                      loading={composing}
                      disabled={
                        !composeEstimate?.configured ||
                        Boolean(composeEstimate?.would_exceed_budget) ||
                        !activeTemplate
                      }
                      data-compose-music-btn=""
                      onClick={handleComposeMusic}
                    >
                      <Music className="size-3.5" /> 为这条片作曲（约{" "}
                      {formatUsd(
                        composeEstimate?.estimated_cost_usd ?? aiConfig?.music_estimated_cost_usd ?? 0.1,
                      )}
                      ）
                    </Button>
                  </div>
                  {composeState.pending && !composing && (
                    <div
                      className="flex flex-col gap-2.5 rounded-xl border border-warn/30 bg-warn/10 p-3 text-xs text-fg-2"
                      data-compose-pending-banner=""
                    >
                      <p className="leading-relaxed">
                        上一次作曲尚未确认完成
                        {composeState.pending.promptHint
                          ? `（提示：「${composeState.pending.promptHint}」）`
                          : ""}
                        ，可免费恢复结果或清除后按新要求作曲。
                      </p>
                      <div className="flex flex-wrap items-center gap-2">
                        <Button
                          size="sm"
                          variant="outline"
                          data-compose-resume-btn=""
                          onClick={handleResumePendingCompose}
                        >
                          恢复上一次（不重复计费）
                        </Button>
                        <Button
                          size="sm"
                          variant="ghost"
                          data-compose-discard-btn=""
                          onClick={() => filmComposeController.discardPending()}
                        >
                          放弃旧记录
                        </Button>
                      </div>
                    </div>
                  )}
                  {composeNotice && (
                    <p className="text-xs text-warn" data-compose-notice="">
                      {composeNotice}
                    </p>
                  )}
                </div>
              </section>
            </div>

            {/* Right sticky summary & generate CTA column */}
            <aside className="space-y-4 lg:sticky lg:top-4 lg:self-start">
              <div className="space-y-4 rounded-2xl border border-line bg-panel p-4 shadow-card sm:p-5">
                <h2 className="text-[15px] font-semibold text-fg">生成确认</h2>

                {activeTemplate && (
                  <div className="flex justify-center">
                    <FilmTemplatePreview template={activeTemplate} animate />
                  </div>
                )}

                <Field
                  label="短片名称（可选）"
                  hint="用于列表和文件名，片头文字可在成片后修改。"
                >
                  <Input
                    ctl="sm"
                    placeholder={activeTemplate ? activeTemplate.name : "默认使用模板名称"}
                    value={title}
                    onChange={(e) => setTitle(e.target.value)}
                    maxLength={64}
                    data-film-title-input=""
                  />
                </Field>

                <dl className="space-y-2 rounded-xl border border-line bg-surface-0 p-3 text-xs">
                  <div className="flex items-center justify-between gap-2">
                    <dt className="text-muted">照片来源</dt>
                    <dd className="truncate font-medium text-fg">
                      {pickMode === "month"
                        ? selectedMonth
                          ? `${formatMonthLabel(selectedMonth)}（${currentPhotoCount} 张）`
                          : "未选月份"
                        : `自选 ${currentPhotoCount} 张`}
                    </dd>
                  </div>
                  <div className="flex items-center justify-between gap-2">
                    <dt className="text-muted">风格模板</dt>
                    <dd className="truncate font-medium text-fg">
                      {activeTemplate?.name ?? "—"}
                    </dd>
                  </div>
                  <div className="flex items-center justify-between gap-2">
                    <dt className="text-muted">背景配乐</dt>
                    <dd className="truncate font-medium text-fg">
                      {selectedTrack?.title ?? "自动匹配"}
                    </dd>
                  </div>
                  <div className="flex items-center justify-between gap-2">
                    <dt className="text-muted">输出规格</dt>
                    <dd className="font-medium text-fg tabular-nums">1080×1920 · 30fps · ~30s</dd>
                  </div>
                </dl>

                {aiConfig?.ai_configured ? (
                  <Switch
                    checked={useAi}
                    onChange={(v) => {
                      setUseAi(v);
                      if (!noticeAcked) {
                        filmNotice.ack();
                        setNoticeAcked(true);
                      }
                    }}
                    label="使用 AI 选片、认主体与文案"
                    hint="关闭即进入「不用 AI」纯规则模式，仅使用本地规则出片。"
                  />
                ) : (
                  <p className="rounded-xl border border-line bg-surface-0 px-3 py-2 text-xs text-muted">
                    当前未配置 AI 服务商，将自动使用本地规则模式生成短片。
                  </p>
                )}

                {musicCompat && !musicCompat.ok && (
                  <p
                    className="rounded-xl border border-warn/30 bg-warn/10 px-3 py-2 text-xs text-warn"
                    data-film-music-compat-warn=""
                  >
                    {musicCompat.reason}
                  </p>
                )}

                <Button
                  variant="primary"
                  className="w-full"
                  loading={creating}
                  disabled={!canSubmit}
                  data-film-create-btn=""
                  onClick={handleCreateFilm}
                >
                  <Film className="size-4" /> 开始一键成片
                </Button>

                {!shortfall.sufficient && (
                  <p className="text-center text-xs text-warn">
                    至少需要 {MIN_PHOTOS_REQUIRED} 张照片（还差 {shortfall.missing} 张）
                  </p>
                )}
              </div>
            </aside>
          </div>
        )
      ) : (
        /* TAB 2: 我的成片 */
        <section className="space-y-4" data-films-mine="">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label="状态筛选">
              {(
                [
                  ["all", "全部"],
                  ["done", "已完成"],
                  ["active", "生成中"],
                  ["failed", "失败 / 已取消"],
                ] as const
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => setMineFilter(id)}
                  className={cx(
                    "h-8 rounded-xl border px-3 text-xs font-medium transition-colors duration-150",
                    mineFilter === id
                      ? "border-accent bg-accent-soft text-accent"
                      : "border-line bg-panel text-muted hover:bg-hover hover:text-fg",
                  )}
                >
                  {label}
                </button>
              ))}
            </div>
            <Button size="sm" variant="outline" onClick={() => void filmTracker.refresh()}>
              <RefreshCw className="size-3.5" /> 刷新列表
            </Button>
          </div>

          {!jobsLoaded ? (
            <div className="flex items-center justify-center py-16">
              <Spinner />
            </div>
          ) : filteredJobs.length === 0 ? (
            <Empty
              icon={<Film className="size-10" />}
              title={jobs.length === 0 ? "还没有生成过成片" : "该筛选下暂无成片"}
            >
              {jobs.length === 0 && (
                <Button
                  size="sm"
                  variant="primary"
                  className="mt-2"
                  onClick={() => {
                    setTab("create");
                    go("#/films");
                  }}
                >
                  制作第一条短片
                </Button>
              )}
            </Empty>
          ) : (
            <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
              {filteredJobs.map((j) => {
                const st = filmStageMeta(j.status, j.stage, j.queue_position);
                const pct = Math.round(Math.max(0, Math.min(1, j.progress)) * 100);
                const prov = formatProvenanceSummary(j.ai_meta);
                const active = isFilmJobActive(j.status);

                return (
                  <article
                    key={j.id}
                    data-film-card={String(j.id)}
                    data-film-status={j.status}
                    className="flex flex-col justify-between gap-3 rounded-2xl border border-line bg-panel p-4 shadow-card"
                  >
                    <div className="flex gap-3">
                      {j.status === "done" && (
                        <button
                          type="button"
                          onClick={() => go(`#/films/${j.id}`)}
                          aria-label={`预览成片 ${j.title}`}
                          className="relative aspect-[9/16] w-14 shrink-0 overflow-hidden rounded-lg border border-line bg-surface-2 focus-visible:ring-2 focus-visible:ring-accent/50 focus-visible:outline-none"
                        >
                          <img
                            src={filmCoverUrl(j.id)}
                            alt={`${j.title} 封面`}
                            loading="lazy"
                            decoding="async"
                            data-film-cover={String(j.id)}
                            onError={(e) => {
                              e.currentTarget.style.display = "none";
                            }}
                            className="h-full w-full object-cover"
                          />
                        </button>
                      )}
                      <div className="min-w-0 flex-1 space-y-2">
                        <div className="flex items-start justify-between gap-2">
                          <div className="min-w-0">
                            <div className="flex flex-wrap items-center gap-1.5">
                              <h3 className="truncate text-sm font-semibold text-fg">{j.title}</h3>
                              <Badge tone={st.tone}>{st.label}</Badge>
                              {j.source_job_id && <Badge>源自 #{j.source_job_id}</Badge>}
                            </div>
                            <p className="mt-1 text-xs text-faint">
                              #{j.id} · {fmtTime(j.created_at)}
                              {j.duration_secs ? ` · ${j.duration_secs.toFixed(1)}s` : ""}
                              {j.output_size ? ` · ${fmtSize(j.output_size)}` : ""}
                            </p>
                          </div>
                          {prov.usedAnyAi && <Badge tone="accent">AI</Badge>}
                        </div>

                        {active && (
                          <div className="space-y-1">
                            <p className="text-xs text-muted">{st.hint}</p>
                            <div className="h-1.5 w-full overflow-hidden rounded-full bg-surface-2">
                              <div
                                className="h-full rounded-full bg-accent transition-[width] duration-300"
                                style={{ width: `${j.status === "queued" ? 8 : Math.max(6, pct)}%` }}
                              />
                            </div>
                          </div>
                        )}

                        {(j.status === "failed" || j.status === "cancelled") && j.error_message && (
                          <p className="rounded-lg border border-danger/20 bg-danger/8 px-2.5 py-1.5 text-xs text-danger">
                            {j.error_message}
                          </p>
                        )}
                      </div>
                    </div>

                    <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line pt-3">
                      <div className="flex flex-wrap items-center gap-1.5">
                        {j.status === "done" && (
                          <Button
                            size="sm"
                            variant="primary"
                            data-film-open={String(j.id)}
                            onClick={() => go(`#/films/${j.id}`)}
                          >
                            预览与修改
                          </Button>
                        )}
                        {active && (
                          <>
                            <Button
                              size="sm"
                              variant="outline"
                              onClick={() => go(`#/films/${j.id}`)}
                            >
                              查看进度
                            </Button>
                            <Button
                              size="sm"
                              variant="ghost"
                              loading={busyJobId === j.id}
                              data-film-quick-cancel={String(j.id)}
                              onClick={() => handleQuickCancel(j)}
                            >
                              取消
                            </Button>
                          </>
                        )}
                        {(j.status === "failed" || j.status === "cancelled") && (
                          <Button
                            size="sm"
                            variant="outline"
                            loading={busyJobId === j.id}
                            data-film-quick-retry={String(j.id)}
                            onClick={() => handleQuickRetry(j)}
                          >
                            <RefreshCw className="size-3.5" /> 重试
                          </Button>
                        )}
                      </div>
                      <ConfirmButton
                        size="sm"
                        icon={<Trash2 />}
                        label="删除"
                        confirmLabel="确认删除"
                        onConfirm={() => handleQuickDelete(j)}
                      />
                    </div>
                  </article>
                );
              })}
            </div>
          )}
        </section>
      )}

      {/* Existing DirPicker for selecting folder in month mode */}
      <DirPicker
        open={dirPickerOpen}
        title="选择照片所在文件夹"
        start={sourceDir || "/"}
        onClose={() => setDirPickerOpen(false)}
        onPick={(d) => {
          setDirPickerOpen(false);
          setSourceDir(d);
        }}
      />

      {/* Multi-photo picker modal */}
      <FilmPhotoPickerModal
        open={photoPickerOpen}
        mode="multi"
        startDir={sourceDir || "/"}
        initialSelected={manualPaths}
        onClose={() => setPhotoPickerOpen(false)}
        onConfirm={(picked) => {
          setManualPaths(picked);
          setPhotoPickerOpen(false);
        }}
      />

      {/* AI template designer modal */}
      <FilmTemplateDesignerModal
        open={designerOpen}
        aiConfigured={Boolean(aiConfig?.ai_configured)}
        onClose={() => setDesignerOpen(false)}
        onUseInline={(tpl) => {
          setInlineAiTemplate(tpl);
          setSelectedTemplateId("__inline_ai__");
        }}
        onSaved={(tpl) => {
          setInlineAiTemplate(null);
          void loadMeta().then(() => setSelectedTemplateId(tpl.id));
        }}
      />
    </div>
  );
}
