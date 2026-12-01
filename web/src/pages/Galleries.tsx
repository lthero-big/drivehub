import { useCallback, useEffect, useRef, useState } from "react";
import {
  Copy,
  ExternalLink,
  Flame,
  Globe,
  Images,
  Loader2,
  Lock,
  LockKeyhole,
  Pencil,
  Plus,
  RefreshCw,
  Trash2,
} from "lucide-react";
import {
  galleryAdmin,
  galleryPublicUrl,
  VIEW_LABELS,
  VISIBILITY_LABELS,
  withGalleryImgAuth,
  type AdminGallery,
  type GalleryViewMode,
  type WarmupStatus,
} from "../lib/gallery";
import { copy } from "../lib/shares";
import { errMsg, fmtTime } from "../lib/util";
import { GalleryFormModal } from "../components/GalleryFormModal";
import { SkTable } from "../ui/r6";
import { Badge, Button, confirmDlg, Empty, IconButton, PageHeader, Switch, toast } from "../ui/ui";

function visTone(v: string): "ok" | "warn" | "neutral" {
  return v === "public" ? "ok" : v === "password" ? "warn" : "neutral";
}

/** DriveHub sidebar route `#/galleries`: manage public photo galleries & thumbnail warmup. */
export function GalleriesPage() {
  const [rows, setRows] = useState<AdminGallery[] | null>(null);
  const [creating, setCreating] = useState(false);
  const [editing, setEditing] = useState<AdminGallery | null>(null);
  const [warmups, setWarmups] = useState<Record<number, WarmupStatus>>({});
  const pollTimers = useRef<Record<number, number>>({});

  const stopPoll = useCallback((id: number) => {
    const t = pollTimers.current[id];
    if (t) {
      window.clearInterval(t);
      delete pollTimers.current[id];
    }
  }, []);

  useEffect(() => {
    return () => {
      Object.values(pollTimers.current).forEach((t) => window.clearInterval(t));
      pollTimers.current = {};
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

  const load = useCallback(async () => {
    try {
      const list = await galleryAdmin.list();
      setRows(list);
      // Fetch existing warmup states so reloads reflect running jobs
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
      });
    } catch (e) {
      toast.err(errMsg(e));
    }
  }, [pollWarmup]);

  useEffect(() => {
    void load();
  }, [load]);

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
    const ok = await confirmDlg(`删除公开相册「${g.title}」？`, {
      label: "仅删除展厅配置，源目录照片及手写图像说明会被安全保留。",
      confirm: "删除展厅",
      danger: true,
    });
    if (!ok) return;
    try {
      await galleryAdmin.remove(g.id);
      stopPoll(g.id);
      setRows((prev) => prev?.filter((x) => x.id !== g.id) ?? null);
      toast.ok("展厅已删除");
    } catch (e) {
      toast.err(errMsg(e));
    }
  };

  return (
    <div className="mx-auto max-w-6xl space-y-4 py-4" data-galleries-page>
      <PageHeader
        title="公开相册"
        desc={rows ? `${rows.length} 个展厅 · 免登录匿名画廊入口 /g/` : undefined}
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
              <Plus className="size-4" /> 新建公开相册
            </Button>
            <IconButton size="sm" label="刷新" onClick={() => void load()}>
              <RefreshCw className="size-4" />
            </IconButton>
          </>
        }
      />

      {rows === null && <SkTable cols={[1, 3, 2, 1, 1, 2, 2]} rows={5} label="正在加载公开相册" />}

      {rows && rows.length === 0 && (
        <Empty icon={<Images className="size-10" />} title="还没有发布公开相册">
          点击右上角「新建公开相册」，或在文件浏览器中右键任意照片文件夹选择「发布为公开相册」。
        </Empty>
      )}

      {rows && rows.length > 0 && (
        <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
          {rows.map((g) => {
            const url = galleryPublicUrl(g.slug);
            const coverSrc = withGalleryImgAuth(g.cover_url, { needsAdminAuth: true });
            const wu = warmups[g.id];
            const wuPct = wu && wu.total > 0 ? Math.min(100, Math.round((wu.done / wu.total) * 100)) : 0;
            const viewLabel = VIEW_LABELS[(g.default_view as GalleryViewMode) ?? "wall"] ?? g.default_view;

            return (
              <article
                key={g.id}
                data-gallery-admin-card={g.slug}
                className="flex flex-col overflow-hidden rounded-2xl border border-line bg-panel shadow-elev-1 transition hover:border-line-3"
              >
                <div className="flex gap-4 p-4">
                  {/* Cover Thumb */}
                  <a
                    href={`/g/${encodeURIComponent(g.slug)}`}
                    target="_blank"
                    rel="noreferrer"
                    className="relative size-24 shrink-0 overflow-hidden rounded-xl border border-line bg-panel-2 sm:size-28"
                  >
                    {coverSrc ? (
                      <img src={coverSrc} alt={g.title} className="size-full object-cover" />
                    ) : (
                      <div className="flex size-full items-center justify-center text-faint">
                        <Images className="size-7" />
                      </div>
                    )}
                    <span className="absolute right-1.5 bottom-1.5 rounded-md bg-black/65 px-1.5 py-0.5 font-mono text-[10px] text-white">
                      {g.photo_count} 帧
                    </span>
                  </a>

                  {/* Details */}
                  <div className="min-w-0 flex-1 space-y-1.5">
                    <div className="flex items-start justify-between gap-2">
                      <div className="min-w-0">
                        <h3 className="truncate text-[16px] font-semibold tracking-tight">{g.title}</h3>
                        {g.subtitle && <p className="truncate text-[12.5px] text-muted">{g.subtitle}</p>}
                      </div>
                      <Switch
                        checked={g.enabled}
                        onChange={(on) => void toggleEnabled(g, on)}
                        label={g.enabled ? `停用展厅 ${g.title}` : `启用展厅 ${g.title}`}
                      />
                    </div>

                    <div className="flex flex-wrap items-center gap-1.5">
                      <Badge tone={visTone(g.visibility)}>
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
                      </Badge>
                      <Badge tone="neutral">{viewLabel}</Badge>
                      {!g.enabled && <Badge tone="danger">已停用</Badge>}
                    </div>

                    <p className="truncate font-mono text-[11.5px] text-faint" title={g.root_path}>
                      目录：{g.root_path}
                    </p>
                    <p className="truncate font-mono text-[11.5px] text-accent">
                      /g/{g.slug} <span className="text-faint">· 更新于 {fmtTime(g.updated_at)}</span>
                    </p>
                  </div>
                </div>

                {/* Live Warmup Progress Bar */}
                {wu && (wu.running || wu.total > 0) && (
                  <div className="border-t border-line bg-panel-2/60 px-4 py-2 text-xs" data-warmup-progress={g.slug}>
                    <div className="mb-1 flex items-center justify-between text-[11.5px]">
                      <span className="inline-flex items-center gap-1.5 font-medium text-fg-2">
                        {wu.running && <Loader2 className="size-3.5 animate-spin text-accent" />}
                        {wu.running ? "正在预热 WebP 缩略图与 EXIF…" : "缩略图预热完成"}
                      </span>
                      <span className="font-mono text-muted tabular-nums">
                        {wu.done} / {wu.total}
                        {wu.failed > 0 ? `（失败 ${wu.failed}）` : ""} · {wuPct}%
                      </span>
                    </div>
                    <div className="h-1.5 w-full overflow-hidden rounded-full bg-line">
                      <div
                        className="h-full rounded-full bg-accent transition-all duration-300"
                        style={{ width: `${wuPct}%` }}
                      />
                    </div>
                  </div>
                )}

                {/* Action Footer */}
                <div className="mt-auto flex flex-wrap items-center gap-1.5 border-t border-line bg-panel-2/40 px-3 py-2">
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
                    disabled={Boolean(wu?.running)}
                    onClick={() => void startWarmup(g)}
                    data-warmup-gallery={g.slug}
                  >
                    {wu?.running ? <Loader2 className="size-3.5 animate-spin" /> : <Flame className="size-3.5" />}
                    预热缩略图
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
    </div>
  );
}
