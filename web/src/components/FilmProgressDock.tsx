// Compact floating progress card shown while a film renders after leaving `#/films`.
import { Film, Loader2, X } from "lucide-react";
import { useState } from "react";
import { filmStageMeta, isFilmJobActive } from "../lib/filmHelpers";
import { filmApi, filmTracker, useFilmTracker } from "../lib/films";
import { go } from "../lib/router";
import { errMsg } from "../lib/util";
import { Button, toast } from "../ui/ui";

export function FilmProgressDock({ enabled, activeRoute }: { enabled: boolean; activeRoute: string }) {
  const { jobs } = useFilmTracker(enabled);
  const [cancellingId, setCancellingId] = useState<number | null>(null);

  if (!enabled || activeRoute === "films") return null;
  const activeJobs = jobs.filter((j) => isFilmJobActive(j.status));
  if (activeJobs.length === 0) return null;

  const head = activeJobs[0];
  const meta = filmStageMeta(head.status, head.stage, head.queue_position);
  const pct = Math.round(Math.max(0, Math.min(1, head.progress)) * 100);

  const onCancel = async () => {
    if (cancellingId === head.id) return;
    setCancellingId(head.id);
    try {
      await filmApi.cancel(head.id);
      toast.info("已取消成片生成");
      await filmTracker.refresh();
    } catch (e) {
      toast.err(errMsg(e));
    } finally {
      setCancellingId(null);
    }
  };

  return (
    <div
      role="status"
      aria-live="polite"
      data-film-progress-dock=""
      className="dh-glass-popover pop-surface pointer-events-auto w-full rounded-2xl border border-line p-3.5 shadow-elev-2"
    >
      <div className="flex items-start gap-2.5">
        <span className="mt-0.5 flex size-8 shrink-0 items-center justify-center rounded-xl bg-accent-soft text-accent">
          <Film className="size-4" />
        </span>
        <div className="min-w-0 flex-1">
          <div className="flex items-center justify-between gap-2">
            <p className="truncate text-[13px] font-semibold text-fg">{head.title}</p>
            <span className="shrink-0 text-xs font-medium text-accent tabular-nums">
              {head.status === "queued" ? meta.label : `${pct}%`}
            </span>
          </div>
          <p className="mt-0.5 flex items-center gap-1.5 text-xs text-muted">
            <Loader2 className="size-3 shrink-0 animate-spin" />
            <span className="truncate">{meta.label}</span>
            {activeJobs.length > 1 && <span className="shrink-0 text-faint">· 另有 {activeJobs.length - 1} 条排队</span>}
          </p>
          <div className="mt-2 h-1.5 w-full overflow-hidden rounded-full bg-surface-2">
            <div
              className="h-full rounded-full bg-accent transition-[width] duration-300"
              style={{ width: `${head.status === "queued" ? 8 : Math.max(6, pct)}%` }}
            />
          </div>
          <div className="mt-2.5 flex items-center justify-between gap-2">
            <Button size="sm" variant="ghost" className="h-7 px-2 text-xs" onClick={() => go(`#/films/${head.id}`)}>
              查看进度
            </Button>
            <Button
              size="sm"
              variant="ghost"
              className="h-7 px-2 text-xs text-muted hover:text-danger"
              disabled={cancellingId === head.id}
              onClick={onCancel}
            >
              <X className="size-3.5" /> 取消
            </Button>
          </div>
        </div>
      </div>
    </div>
  );
}
