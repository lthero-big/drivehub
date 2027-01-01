// Photo picker modal using DriveHub's existing Modal, Input, Button, Checkbox, and `/api/fs/list`.
// Supports both multi-select (manual photo picking) and single-select (swapping one photo in a film plan).
import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { AlertTriangle, Check, CornerLeftUp, Folder, Images, Search } from "lucide-react";
import { client, ok, type FsItem } from "../lib/api";
import { MAX_CANDIDATE_PHOTOS, MIN_PHOTOS_REQUIRED } from "../lib/filmHelpers";
import {
  filmThumbMountOf,
  getFilmThumbRateLimit,
  getFilmThumbStateVersion,
  pauseFilmThumbMount,
  subscribeFilmThumbState,
} from "../lib/filmThumb";
import { cx, errMsg, kindOf, parentOf } from "../lib/util";
import { Badge, Button, Empty, Input, Modal, Spinner } from "../ui/ui";
import { FilmPhotoThumb } from "./FilmPhotoThumb";

const EMPTY_PATHS: string[] = [];
const PAGE_SIZE = 200;

export function FilmPhotoPickerModal({
  open,
  mode,
  startDir = "/",
  initialSelected = EMPTY_PATHS,
  title,
  onClose,
  onConfirm,
}: {
  open: boolean;
  mode: "multi" | "single";
  startDir?: string;
  initialSelected?: string[];
  title?: string;
  onClose: () => void;
  onConfirm: (paths: string[]) => void;
}) {
  const [dir, setDir] = useState(startDir || "/");
  const [mountKind, setMountKind] = useState<string | null>(null);
  const [items, setItems] = useState<FsItem[] | null>(null);
  const [totalItems, setTotalItems] = useState(0);
  const [page, setPage] = useState(1);
  const [loadingMore, setLoadingMore] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [q, setQ] = useState("");
  const [selected, setSelected] = useState<string[]>(initialSelected);
  const wasOpenRef = useRef(false);

  const currentMount = useMemo(() => filmThumbMountOf(dir), [dir]);
  useSyncExternalStore(subscribeFilmThumbState, getFilmThumbStateVersion);
  const rateLimitInfo = getFilmThumbRateLimit(currentMount);

  useEffect(() => {
    const opening = open && !wasOpenRef.current;
    wasOpenRef.current = open;
    if (!opening) return;
    setDir(startDir || "/");
    setSelected(mode === "multi" ? [...initialSelected] : []);
    setQ("");
  }, [open, startDir, mode, initialSelected]);

  const loadDir = useCallback(async (target: string, nextPage = 1, append = false) => {
    if (append) {
      setLoadingMore(true);
    } else {
      setItems(null);
      setTotalItems(0);
      setPage(1);
    }
    setErr(null);
    try {
      const r = await ok(
        client.GET("/api/fs/list", {
          params: { query: { path: target, page: nextPage, per_page: PAGE_SIZE } },
        }),
      );
      setMountKind(r.mount_kind ?? null);
      if (r.warning_code && r.warning_code.includes("rate_limit")) {
        pauseFilmThumbMount(filmThumbMountOf(target), r.retry_after_secs ?? 60, r.warning ?? undefined);
      }
      setTotalItems(r.total);
      setPage(nextPage);
      setItems((prev) => {
        if (!append || !prev) return r.items;
        const seen = new Set(prev.map((i) => i.path));
        return [...prev, ...r.items.filter((i) => !seen.has(i.path))];
      });
    } catch (e) {
      setErr(errMsg(e));
      if (!append) setItems([]);
    } finally {
      if (append) setLoadingMore(false);
    }
  }, []);

  useEffect(() => {
    if (!open) return;
    void loadDir(dir, 1, false);
  }, [open, dir, loadDir]);

  const dirs = useMemo(() => (items ?? []).filter((i) => i.is_dir), [items]);
  const images = useMemo(() => {
    const kw = q.trim().toLowerCase();
    return (items ?? []).filter(
      (i) => !i.is_dir && kindOf(i.name) === "image" && (!kw || i.name.toLowerCase().includes(kw)),
    );
  }, [items, q]);

  const selectedSet = useMemo(() => new Set(selected), [selected]);

  const togglePath = (path: string) => {
    if (mode === "single") {
      setSelected([path]);
      return;
    }
    setSelected((prev) => (prev.includes(path) ? prev.filter((p) => p !== path) : [...prev, path]));
  };

  const selectAllInDir = () => {
    if (mode !== "multi") return;
    setSelected((prev) => {
      const next = new Set(prev);
      for (const img of images) next.add(img.path);
      return [...next];
    });
  };

  const clearDirSelection = () => {
    if (mode !== "multi") return;
    const dirSet = new Set(images.map((i) => i.path));
    setSelected((prev) => prev.filter((p) => !dirSet.has(p)));
  };

  const allInDirSelected = images.length > 0 && images.every((i) => selectedSet.has(i.path));
  const missing = Math.max(0, MIN_PHOTOS_REQUIRED - selected.length);
  const hasMoreItems = items !== null && items.length < totalItems;
  const overCap = mode === "multi" && selected.length > MAX_CANDIDATE_PHOTOS;

  return (
    <Modal
      open={open}
      onClose={onClose}
      wide
      title={title ?? (mode === "single" ? "选择替换照片" : "从网盘挑选照片")}
      footer={
        <>
          <div className="mr-auto flex min-w-0 flex-wrap items-center gap-2 text-xs text-muted">
            {mode === "multi" ? (
              <>
                <span className="font-medium text-fg tabular-nums">已选 {selected.length} 张</span>
                {missing > 0 ? (
                  <Badge tone="warn">还差 {missing} 张满 {MIN_PHOTOS_REQUIRED} 张</Badge>
                ) : overCap ? (
                  <Badge tone="warn">超出 {MAX_CANDIDATE_PHOTOS} 张上限，提交时将均匀抽样 {MAX_CANDIDATE_PHOTOS} 张</Badge>
                ) : (
                  <Badge tone="ok">已满足 {MIN_PHOTOS_REQUIRED} 张要求（单次候选上限 {MAX_CANDIDATE_PHOTOS} 张）</Badge>
                )}
              </>
            ) : (
              <span className="truncate">
                {selected[0] ? `已选：${selected[0]}` : "点击下方任意一张照片以替换"}
              </span>
            )}
          </div>
          <Button type="button" onClick={onClose}>
            取消
          </Button>
          <Button
            type="button"
            variant="primary"
            disabled={selected.length === 0}
            data-photo-picker-confirm=""
            onClick={() => onConfirm(selected)}
          >
            {mode === "single" ? "确认替换" : `使用已选照片（${selected.length}）`}
          </Button>
        </>
      }
    >
      <div className="space-y-3" data-film-photo-picker="">
        {/* Navigation & filter bar */}
        <div className="flex flex-wrap items-center gap-2">
          {dir !== "/" && (
            <Button size="sm" onClick={() => setDir(parentOf(dir))}>
              <CornerLeftUp className="size-3.5" /> 上一级
            </Button>
          )}
          <span
            className="min-w-0 flex-1 truncate rounded-lg border border-line bg-surface-0 px-2.5 py-1.5 font-mono text-xs text-muted"
            title={dir}
          >
            {dir}
          </span>
          <div className="relative w-full sm:w-48">
            <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-faint" />
            <Input
              ctl="sm"
              className="pl-8"
              placeholder="筛选文件名…"
              value={q}
              onChange={(e) => setQ(e.target.value)}
            />
          </div>
          {mode === "multi" && images.length > 0 && (
            <Button
              size="sm"
              variant="outline"
              data-photo-picker-select-all=""
              onClick={allInDirSelected ? clearDirSelection : selectAllInDir}
            >
              {allInDirSelected ? "取消全选本目录" : `全选本目录（${images.length}）`}
            </Button>
          )}
        </div>

        {err && <p className="rounded-xl border border-danger/30 bg-danger/10 px-3 py-2 text-xs text-danger">{err}</p>}

        {rateLimitInfo && (
          <div
            className="flex items-start gap-2 rounded-xl border border-warn/30 bg-warn/10 px-3 py-2.5 text-xs text-fg-2"
            data-film-thumb-rate-limit=""
          >
            <AlertTriangle className="mt-0.5 size-4 shrink-0 text-warn" />
            <div className="min-w-0 leading-relaxed">
              <span className="font-medium text-fg">网盘已触发访问限流，已停止读取新缩略图：</span>
              {rateLimitInfo.message}（约{" "}
              {Math.max(1, Math.ceil((rateLimitInfo.untilMs - Date.now()) / 1000))}{" "}
              秒冷却结束后将自动恢复；已生成的缩略图仍可继续勾选）。
            </div>
          </div>
        )}

        {items === null ? (
          <div className="flex items-center justify-center py-12">
            <Spinner />
          </div>
        ) : (
          <div className="space-y-3">
            {/* Subfolders */}
            {dirs.length > 0 && (
              <div className="flex flex-wrap gap-1.5">
                {dirs.map((d) => (
                  <button
                    key={d.path}
                    type="button"
                    data-photo-picker-dir={d.path}
                    onClick={() => setDir(d.path)}
                    className="inline-flex max-w-full items-center gap-1.5 rounded-lg border border-line bg-surface-0 px-2.5 py-1.5 text-xs font-medium text-fg-2 hover:bg-hover hover:text-fg"
                  >
                    <Folder className="size-3.5 shrink-0 text-amber-500" />
                    <span className="truncate">{d.name}</span>
                  </button>
                ))}
              </div>
            )}

            {/* Photo thumbnails */}
            {images.length === 0 ? (
              <Empty
                icon={<Images className="size-8" />}
                title={dirs.length > 0 ? "当前目录暂无照片，可点击上方文件夹进入" : "当前目录没有可选照片"}
              />
            ) : (
              <div className="grid grid-cols-3 gap-2 sm:grid-cols-4 md:grid-cols-5">
                {images.map((img) => {
                  const checked = selectedSet.has(img.path);
                  return (
                    <button
                      key={img.path}
                      type="button"
                      data-photo-picker-item={img.path}
                      aria-pressed={checked}
                      onClick={() => togglePath(img.path)}
                      className={cx(
                        "group relative aspect-square overflow-hidden rounded-xl border bg-surface-2 text-left focus-visible:ring-2 focus-visible:ring-accent/60 focus-visible:outline-none",
                        checked ? "border-accent ring-2 ring-accent/40" : "border-line hover:border-line-3",
                      )}
                    >
                      <FilmPhotoThumb
                        path={img.path}
                        alt={img.name}
                        size={img.size}
                        modifiedUnix={img.modified_unix}
                        mountKind={mountKind ?? undefined}
                      />
                      <span
                        className={cx(
                          "absolute top-1.5 right-1.5 flex size-5 items-center justify-center rounded-full border text-[11px]",
                          checked
                            ? "border-accent bg-accent text-accent-fg"
                            : "border-white/80 bg-black/35 text-transparent",
                        )}
                      >
                        <Check className="size-3 stroke-[3]" />
                      </span>
                      <span className="absolute inset-x-0 bottom-0 truncate bg-black/55 px-1.5 py-0.5 text-[10px] text-white">
                        {img.name}
                      </span>
                    </button>
                  );
                })}
              </div>
            )}

            {hasMoreItems && (
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-line bg-surface-0 px-3 py-2 text-xs text-muted">
                <span className="tabular-nums">
                  已加载 {items.length} / {totalItems} 项
                </span>
                <Button
                  size="sm"
                  variant="outline"
                  loading={loadingMore}
                  data-photo-picker-load-more=""
                  onClick={() => void loadDir(dir, page + 1, true)}
                >
                  加载更多
                </Button>
              </div>
            )}
          </div>
        )}
      </div>
    </Modal>
  );
}
