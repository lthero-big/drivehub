import { useEffect, useRef, useState } from "react";
import { AlertCircle, CheckCircle2, ChevronDown, ChevronUp, FolderInput, RotateCw, X } from "lucide-react";
import { summarizeMoveFailures } from "../lib/dragLogic";
import { moveQueue, useMoveQueue } from "../lib/moveQueue";
import { baseName, cx } from "../lib/util";
import { Button, IconButton, Progress } from "../ui/ui";

const AUTO_DISMISS_MS = 4000;

/** Floating background move queue panel (bottom-docked on mobile with reserved list clearance; top-anchored on desktop). */
export function MoveQueue() {
  const { jobs, activeCount, doneCount, errorCount, totalCount } = useMoveQueue();
  const [expanded, setExpanded] = useState(false);
  const panelRef = useRef<HTMLElement>(null);
  const hasItems = totalCount > 0;

  // Measure live panel height into root CSS variables so mobile FileBrowser/Dock reserve exact bottom clearance
  useEffect(() => {
    const root = document.documentElement;
    if (!hasItems) {
      root.style.setProperty("--dh-move-queue-h", "0px");
      root.style.setProperty("--dh-move-queue-space", "0px");
      return;
    }
    const el = panelRef.current;
    if (!el) return;
    const sync = () => {
      const h = Math.ceil(el.getBoundingClientRect().height);
      root.style.setProperty("--dh-move-queue-h", `${h}px`);
      root.style.setProperty("--dh-move-queue-space", h > 0 ? `${h + 20}px` : "0px");
    };
    sync();
    if (typeof ResizeObserver !== "undefined") {
      const ro = new ResizeObserver(sync);
      ro.observe(el);
      return () => {
        ro.disconnect();
        root.style.setProperty("--dh-move-queue-h", "0px");
        root.style.setProperty("--dh-move-queue-space", "0px");
      };
    }
    return () => {
      root.style.setProperty("--dh-move-queue-h", "0px");
      root.style.setProperty("--dh-move-queue-space", "0px");
    };
  }, [hasItems]);

  // Auto-dismiss after completion when there are no active jobs and no failures
  useEffect(() => {
    if (totalCount === 0 || activeCount > 0 || errorCount > 0) return;
    const t = window.setTimeout(() => moveQueue.dismissCompleted(), AUTO_DISMISS_MS);
    return () => window.clearTimeout(t);
  }, [totalCount, activeCount, errorCount, doneCount]);

  // Automatically expand failure details when errors occur; reset collapsed when queue clears or succeeds cleanly
  useEffect(() => {
    if (totalCount === 0) setExpanded(false);
    else if (errorCount > 0 && activeCount === 0) setExpanded(true);
    else if (errorCount === 0 && activeCount === 0) setExpanded(false);
  }, [totalCount, errorCount, activeCount]);

  if (!totalCount) return null;

  const finishedCount = doneCount + errorCount;
  const failedJobs = jobs.filter((j) => j.status === "error");
  const failureGroups = summarizeMoveFailures(failedJobs);
  const progress = totalCount > 0 ? finishedCount / totalCount : 0;

  const title =
    activeCount > 0
      ? `正在移动 ${finishedCount}/${totalCount}`
      : errorCount > 0
        ? `${errorCount} 项移动失败`
        : `已移动 ${doneCount} 项`;

  const subtitle =
    activeCount > 0
      ? errorCount > 0
        ? `已完成 ${doneCount} 项 · ${errorCount} 项失败`
        : `后台排队处理中，可继续操作`
      : errorCount > 0
        ? doneCount > 0
          ? `其余 ${doneCount} 项已移动成功`
          : failureGroups.map((g) => `${g.reason}（${g.count} 项）`).join("；")
        : "全部移动完成";

  return (
    <section
      ref={panelRef}
      aria-label="移动队列"
      data-testid="move-queue"
      data-state={activeCount > 0 ? "active" : errorCount > 0 ? "error" : "done"}
      className="dh-glass-popover anim-in pointer-events-auto w-full overflow-hidden rounded-2xl border border-line bg-panel shadow-pop"
    >
      <header className="flex items-center gap-2.5 px-3 py-2.5">
        <span
          className={cx(
            "flex size-8 shrink-0 items-center justify-center rounded-xl",
            errorCount > 0
              ? "bg-danger-soft text-danger"
              : activeCount > 0
                ? "bg-accent-soft text-accent"
                : "bg-ok/12 text-ok",
          )}
        >
          {errorCount > 0 && activeCount === 0 ? (
            <AlertCircle className="size-4" />
          ) : activeCount === 0 ? (
            <CheckCircle2 className="size-4" />
          ) : (
            <FolderInput className="size-4" />
          )}
        </span>
        <div className="min-w-0 flex-1">
          <p className="truncate text-[13px] font-semibold text-fg tabular-nums" data-testid="move-queue-title">
            {title}
          </p>
          <p className="truncate text-[11px] text-fg-3">{subtitle}</p>
        </div>
        {(errorCount > 0 || totalCount > 1) && (
          <IconButton
            size="sm"
            label={expanded ? "收起明细" : "展开明细"}
            onClick={() => setExpanded((v) => !v)}
          >
            {expanded ? <ChevronDown className="size-4" /> : <ChevronUp className="size-4" />}
          </IconButton>
        )}
        {activeCount === 0 && (
          <IconButton size="sm" label="关闭" onClick={() => moveQueue.dismissAll()}>
            <X className="size-4" />
          </IconButton>
        )}
      </header>

      {activeCount > 0 && (
        <div className="px-3 pb-2.5">
          <Progress value={progress} tone={errorCount > 0 ? "danger" : "accent"} />
        </div>
      )}

      {errorCount > 0 && (
        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line/80 bg-danger-soft/45 px-3 py-2">
          <p className="min-w-0 flex-1 truncate text-xs text-danger" data-testid="move-failure-summary">
            {failureGroups.map((g) => `${g.reason}（${g.count}）`).join(" · ")}
          </p>
          <Button
            size="sm"
            variant="primary"
            data-testid="move-retry-all"
            onClick={() => moveQueue.retryFailed()}
          >
            <RotateCw className="size-3.5" /> 重试失败项
          </Button>
        </div>
      )}

      {expanded && (
        <ul className="scroll-thin max-h-36 divide-y divide-line/60 overflow-auto border-t border-line/80 sm:max-h-56">
          {jobs.map((j) => (
            <li
              key={j.id}
              data-move-job-src={j.src}
              data-move-job-status={j.status}
              className="flex items-center gap-2 px-3 py-2 text-xs"
            >
              <div className="min-w-0 flex-1">
                <p className="truncate font-medium text-fg" title={`${j.src} → ${j.dst}`}>
                  {j.name}
                  <span className="ml-1.5 font-normal text-fg-4">→ {baseName(j.dstDir)}</span>
                </p>
                <p
                  className={cx(
                    "truncate text-[11px]",
                    j.status === "error" ? "text-danger" : "text-fg-3",
                  )}
                >
                  {j.status === "queued"
                    ? "排队中…"
                    : j.status === "running"
                      ? "正在移动…"
                      : j.status === "task_pending"
                        ? `跨挂载后台任务 #${j.taskId} 进行中…`
                        : j.status === "done"
                          ? "已移动"
                          : j.error || "移动失败"}
                </p>
              </div>
              {j.status === "done" && <CheckCircle2 className="size-4 shrink-0 text-ok" aria-label="完成" />}
              {j.status === "error" && (
                <IconButton
                  size="sm"
                  label={`重试 ${j.name}`}
                  data-move-retry={j.src}
                  onClick={() => moveQueue.retry(j.id)}
                >
                  <RotateCw className="size-3.5" />
                </IconButton>
              )}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
