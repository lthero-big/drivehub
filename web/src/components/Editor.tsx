// VS Code–style file area: unified two-row header (Row 1 breadcrumb in topbar,
// Row 2 open tabs + context actions + expandable drawers sticky right below it).
import { lazy, Suspense, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { ChevronDown, Download, ExternalLink, Info, Minus, MoreHorizontal, Share2, X } from "lucide-react";
import { client, fileUrl, ok, type FsItem } from "../lib/api";
import { useFilesShell } from "../lib/filesShell";
import { appLink, copyText } from "../lib/links";
import { filesHref, go } from "../lib/router";
import { parentOf, tabs, useTabs, type Tab } from "../lib/tabs";
import { chooseFileActionsTier } from "../lib/toolbarLayout";
import { dock, useDock } from "../lib/dock";
import { dockRect, genie, GenieDock } from "../ui/motion";
import { cx, fmtSize, fmtTime, kindOf } from "../lib/util";
import { ContextMenu, IconButton, Menu, MenuItem, MenuSep, toast } from "../ui/ui";
import { FileBreadcrumb } from "./FileBreadcrumb";
import { FileBrowser } from "./FileBrowser";
import { DetailsDialog, ShareDialog } from "./FileDialogs";
import { FileIcon, FolderIcon } from "./FileIcon";
import { Sk, SkPreview, SkWrap } from "../ui/r6";

const FileBody = lazy(() => import("./Preview"));

function ensureActiveTabVisible(strip: HTMLElement | null) {
  if (!strip) return;
  const activeEl = strip.querySelector<HTMLElement>("[data-tab-active]");
  if (!activeEl) return;
  const stripRect = strip.getBoundingClientRect();
  const tabRect = activeEl.getBoundingClientRect();
  if (stripRect.width <= 0 || tabRect.width <= 0) return;
  const pad = 4;
  if (tabRect.right > stripRect.right - pad) {
    strip.scrollLeft += Math.ceil(tabRect.right - stripRect.right + pad);
  } else if (tabRect.left < stripRect.left + pad) {
    strip.scrollLeft -= Math.ceil(stripRect.left - tabRect.left + pad);
  }
}

function TabStrip({ path, list, active }: { path: string; list: Tab[]; active: string | null }) {
  const [menu, setMenu] = useState<{ x: number; y: number; tab: Tab } | null>(null);
  const stripRef = useRef<HTMLDivElement>(null);
  const lastDimsRef = useRef<{ clientW: number; scrollW: number }>({ clientW: 0, scrollW: 0 });
  const activate = (t: Tab) => {
    tabs.activate(t.path);
    if (parentOf(t.path) !== path) go(filesHref(parentOf(t.path)));
  };

  const syncScroll = useCallback(() => {
    ensureActiveTabVisible(stripRef.current);
  }, []);

  // Keep active tab fully visible on mount, tab change, reload, tools portal render, viewport resize, and sidebar toggle.
  useLayoutEffect(() => {
    syncScroll();
    const raf = requestAnimationFrame(syncScroll);
    return () => cancelAnimationFrame(raf);
  }, [active, list.length, syncScroll]);

  useLayoutEffect(() => {
    const el = stripRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    lastDimsRef.current = { clientW: el.clientWidth, scrollW: el.scrollWidth };
    const ro = new ResizeObserver(() => {
      const cw = el.clientWidth;
      const sw = el.scrollWidth;
      if (Math.abs(cw - lastDimsRef.current.clientW) >= 1 || Math.abs(sw - lastDimsRef.current.scrollW) >= 1) {
        lastDimsRef.current = { clientW: cw, scrollW: sw };
        ensureActiveTabVisible(el);
      }
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  return (
    <div
      ref={stripRef}
      role="tablist"
      aria-label="已打开的文件"
      data-tab-strip=""
      onWheel={(e) => {
        const el = stripRef.current;
        if (!el || el.scrollWidth <= el.clientWidth) return;
        if (Math.abs(e.deltaY) > Math.abs(e.deltaX)) {
          el.scrollLeft += e.deltaY;
        }
      }}
      className="scroll-none flex min-w-0 flex-1 items-center gap-1 overflow-x-auto overflow-y-hidden py-1"
    >
      <button
        type="button"
        role="tab"
        aria-selected={!active}
        data-tab-active={!active ? "" : undefined}
        data-folder-tab=""
        onClick={() => tabs.activate(null)}
        className={cx(
          "editor-tab group relative flex h-8 shrink-0 items-center gap-1.5 rounded-lg border px-2.5 text-[13px]",
          !active
            ? "border-line-2 bg-surface-1 font-medium text-fg shadow-elev-1"
            : "border-transparent text-muted hover:bg-hover hover:text-fg",
        )}
      >
        <FolderIcon size={15} />
        <span>文件夹</span>
        {!active && <i aria-hidden="true" className="absolute inset-x-2 bottom-0 h-0.5 rounded-full bg-accent" />}
      </button>
      {list.map((t) => {
        const on = t.path === active;
        return (
          <div
            key={t.path}
            role="tab"
            tabIndex={0}
            aria-selected={on}
            title={t.path}
            data-tab-active={on ? "" : undefined}
            onClick={() => activate(t)}
            onKeyDown={(e) => (e.key === "Enter" || e.key === " ") && (e.preventDefault(), activate(t))}
            onMouseDown={(e) => e.button === 1 && e.preventDefault()}
            onAuxClick={(e) => e.button === 1 && (e.preventDefault(), tabs.close(t.path))}
            onContextMenu={(e) => (e.preventDefault(), setMenu({ x: e.clientX, y: e.clientY, tab: t }))}
            className={cx(
              "editor-tab tab-in group relative flex h-8 max-w-44 shrink-0 cursor-default items-center gap-1.5 rounded-lg border pr-1 pl-2.5 text-[13px] outline-none focus-visible:ring-2 focus-visible:ring-accent/50 sm:max-w-52",
              on
                ? "border-line-2 bg-surface-1 font-medium text-fg shadow-elev-1"
                : "border-transparent text-muted hover:bg-hover hover:text-fg",
            )}
          >
            <FileIcon name={t.name} isDir={false} className="size-4 shrink-0" />
            <span className="truncate">{t.name}</span>
            <button
              type="button"
              aria-label={`关闭 ${t.name}`}
              onClick={(e) => (e.stopPropagation(), tabs.close(t.path))}
              className={cx(
                "ml-0.5 rounded-md p-0.5 text-faint hover:bg-active hover:text-fg",
                on ? "opacity-100" : "opacity-0 group-hover:opacity-100 focus-visible:opacity-100",
              )}
            >
              <X className="size-3.5" />
            </button>
            {on && <i aria-hidden="true" className="absolute inset-x-2 bottom-0 h-0.5 rounded-full bg-accent" />}
          </div>
        );
      })}
      <ContextMenu at={menu} onClose={() => setMenu(null)} label="标签操作">
        {(close) =>
          menu && (
            <div>
              <MenuItem icon={<X />} onClick={() => (close(), tabs.close(menu.tab.path))}>关闭</MenuItem>
              <MenuItem icon={<span />} onClick={() => (close(), tabs.closeOthers(menu.tab.path), go(filesHref(parentOf(menu.tab.path))))}>关闭其他</MenuItem>
              <MenuItem icon={<span />} onClick={() => (close(), tabs.closeAll())}>全部关闭</MenuItem>
              <MenuSep />
              <MenuItem icon={<span />} onClick={() => (close(), copyText(menu.tab.path).then(() => toast.ok("路径已复制")))}>复制路径</MenuItem>
            </div>
          )
        }
      </ContextMenu>
    </div>
  );
}

function useSiblings(dir: string) {
  const [s, set] = useState<FsItem[]>([]);
  useEffect(() => {
    let live = true;
    ok(client.GET("/api/fs/list", { params: { query: { path: dir, page: 1, per_page: 500, sort: "name", order: "asc" } } }))
      .then((r) => live && set(r.items))
      .catch(() => live && set([]));
    return () => {
      live = false;
    };
  }, [dir]);
  return s;
}

function FileView({
  tab,
  topbarSlotEl,
  actionsSlotEl,
  subbarWidth,
}: {
  tab: Tab;
  topbarSlotEl: HTMLDivElement | null;
  actionsSlotEl: HTMLDivElement | null;
  subbarWidth: number;
}) {
  const dir = parentOf(tab.path);
  const siblings = useSiblings(dir);
  const files = useMemo(() => siblings.filter((s) => !s.is_dir), [siblings]);
  const item: FsItem = useMemo(() => siblings.find((s) => s.path === tab.path) ?? { ...tab }, [siblings, tab]);
  const [share, setShare] = useState<FsItem | null>(null);
  const [details, setDetails] = useState<FsItem | null>(null);
  const panel = useRef<HTMLDivElement>(null);
  // switching tracks inside the music player keeps the same panel + player mounted (no remount /
  // fade-in flash, r6 #2); every other file still gets a fresh panel. Track changes replace the tab.
  const isAudio = kindOf(tab.name) === "audio";
  const panelKey = isAudio ? `audio:${dir}` : tab.path;
  const minimize = async () => {
    if (panel.current) await genie(panel.current, dockRect(tab.path), "min");
    dock.minimize(tab.path);
    tabs.activate(null);
  };
  // restored from the dock: genie back out of the icon
  useLayoutEffect(() => {
    const r = dock.consumeRestore(tab.path);
    if (r && panel.current) void genie(panel.current, r, "max");
  }, [tab.path]);

  const actionsTier = chooseFileActionsTier(subbarWidth);
  const metaText = `${fmtSize(item.size)} · ${fmtTime(item.modified_unix)}`;

  const fileSwitcher = (
    <Menu
      align="left"
      label="切换同目录文件"
      className="min-w-0 max-w-full overflow-hidden"
      trigger={(t, { open, menuId }) => (
        <button
          type="button"
          onClick={t}
          aria-label="切换同目录文件"
          aria-haspopup="menu"
          aria-expanded={open}
          aria-controls={open ? menuId : undefined}
          title={tab.name}
          data-file-switcher=""
          className="flex min-w-0 max-w-full items-center gap-1 rounded-md px-1.5 py-1 text-sm font-semibold text-fg transition-colors hover:bg-hover"
        >
          <FileIcon name={tab.name} isDir={false} className="size-4 shrink-0" />
          <span className="min-w-0 truncate">{tab.name}</span>
          <ChevronDown className="size-3.5 shrink-0 text-faint" />
        </button>
      )}
    >
      {(close) => (
        <div className="max-h-80">
          {files.length === 0 && (
            <SkWrap label="正在加载文件" className="space-y-2 px-3 py-2">
              {Array.from({ length: 5 }, (_, i) => (
                <Sk key={i} className="h-3 rounded" style={{ width: `${45 + ((i * 19) % 40)}%` }} />
              ))}
            </SkWrap>
          )}
          {files.map((f) => (
            <MenuItem
              key={f.path}
              icon={<FileIcon name={f.name} isDir={false} className="size-4" />}
              active={f.path === tab.path}
              onClick={() => (close(), tabs.open(f))}
            >
              <span className={cx("block max-w-64 truncate", f.path === tab.path && "font-semibold text-accent")} title={f.name}>
                {f.name}
              </span>
            </MenuItem>
          ))}
        </div>
      )}
    </Menu>
  );

  const fileActions =
    actionsTier === "narrow" ? (
      <div className="flex items-center gap-0.5" data-file-actions="">
        <a
          href={fileUrl(tab.path, { download: true })}
          download={tab.name}
          aria-label="下载"
          title="下载"
          className="btn-key btn-icon inline-flex size-8 items-center justify-center rounded-xl text-muted hover:bg-hover hover:text-fg"
        >
          <Download className="size-4" />
        </a>
        <Menu
          label="更多文件操作"
          trigger={(toggle, { open, menuId }) => (
            <IconButton
              size="sm"
              label="更多文件操作"
              aria-haspopup="menu"
              aria-expanded={open}
              aria-controls={open ? menuId : undefined}
              data-file-actions-more=""
              onClick={toggle}
            >
              <MoreHorizontal className="size-4" />
            </IconButton>
          )}
        >
          {(close) => (
            <div>
              <MenuItem icon={<ExternalLink />} onClick={() => (close(), window.open(appLink(item), "_blank", "noopener"))}>
                在新标签页打开
              </MenuItem>
              <MenuItem icon={<Share2 />} onClick={() => (close(), setShare(item))}>
                分享
              </MenuItem>
              <MenuItem icon={<Info />} onClick={() => (close(), setDetails(item))}>
                属性
              </MenuItem>
              <MenuItem icon={<Minus />} onClick={() => (close(), void minimize())}>
                最小化到 Dock
              </MenuItem>
            </div>
          )}
        </Menu>
        <IconButton size="sm" label="关闭标签" onClick={() => tabs.close(tab.path)}>
          <X className="size-4" />
        </IconButton>
      </div>
    ) : (
      <div className="flex items-center gap-0.5" data-file-actions="">
        <a
          href={fileUrl(tab.path, { download: true })}
          download={tab.name}
          aria-label="下载"
          title="下载"
          className="btn-key btn-icon inline-flex size-8 items-center justify-center rounded-xl text-muted hover:bg-hover hover:text-fg"
        >
          <Download className="size-4" />
        </a>
        <IconButton size="sm" label="在新标签页打开" onClick={() => window.open(appLink(item), "_blank", "noopener")}>
          <ExternalLink className="size-4" />
        </IconButton>
        <IconButton size="sm" label="分享" onClick={() => setShare(item)}>
          <Share2 className="size-4" />
        </IconButton>
        <IconButton size="sm" label="属性" onClick={() => setDetails(item)}>
          <Info className="size-4" />
        </IconButton>
        <IconButton size="sm" label="最小化到 Dock" onClick={minimize}>
          <Minus className="size-4" />
        </IconButton>
        <IconButton size="sm" label="关闭标签" onClick={() => tabs.close(tab.path)}>
          <X className="size-4" />
        </IconButton>
      </div>
    );

  return (
    <section aria-label={`文件 ${tab.name}`} className="flex min-h-0 flex-1 flex-col pt-2.5 pb-3">
      <h1 className="sr-only">{tab.name}</h1>
      {topbarSlotEl &&
        createPortal(
          <FileBreadcrumb
            dirPath={dir}
            fileMode
            fileName={tab.name}
            fileTrailing={fileSwitcher}
            meta={
              <span
                data-file-meta=""
                title={metaText}
                className="hidden shrink-0 whitespace-nowrap text-xs text-faint tabular-nums md:inline"
              >
                {metaText}
              </span>
            }
            onNavigateFolder={() => tabs.activate(null)}
          />,
          topbarSlotEl,
        )}
      {actionsSlotEl && createPortal(fileActions, actionsSlotEl)}
      <div key={panelKey} ref={panel} className="anim-in relative min-h-0 flex-1 overflow-hidden rounded-2xl border border-line bg-panel-2/60 p-2 sm:p-4">
        <Suspense fallback={<SkPreview kind="code" />}>
          <FileBody item={item} siblings={siblings} onPick={(i) => tabs.open(i, isAudio && kindOf(i.name) === "audio" ? true : undefined)} />
        </Suspense>
      </div>
      <ShareDialog item={share} onClose={() => setShare(null)} />
      <DetailsDialog item={details} onClose={() => setDetails(null)} />
    </section>
  );
}

export function FilesArea({ path, openParam }: { path: string; openParam: string | null }) {
  const { tabs: list, active } = useTabs();
  const { topbarSlotEl, setSubbarHeight, scrolled } = useFilesShell();
  const stickyRef = useRef<HTMLDivElement>(null);
  const [actionsSlotEl, setActionsSlotEl] = useState<HTMLDivElement | null>(null);
  const [drawerSlotEl, setDrawerSlotEl] = useState<HTMLDivElement | null>(null);
  const [subbarWidth, setSubbarWidth] = useState(0);

  // Measure sticky subbar + open drawer height (for overlay/MoveQueue top offset, auto-scroll, marquee)
  // and Row 2 width (for responsive tool folding).
  useLayoutEffect(() => {
    const el = stickyRef.current;
    if (!el) return;
    const sync = () => {
      const rect = el.getBoundingClientRect();
      setSubbarHeight(rect.height);
      const w = el.clientWidth;
      setSubbarWidth((prev) => (Math.abs(prev - w) >= 2 ? w : prev));
    };
    sync();
    if (typeof ResizeObserver === "undefined") return () => setSubbarHeight(0);
    const ro = new ResizeObserver(sync);
    ro.observe(el);
    return () => {
      ro.disconnect();
      setSubbarHeight(0);
    };
  }, [setSubbarHeight]);

  // deep link: #/files/<dir>?open=<file>
  useEffect(() => {
    if (!openParam) return;
    ok(client.GET("/api/fs/stat", { params: { query: { path: openParam } } }))
      .then((i) => (i.is_dir ? go(filesHref(i.path)) : tabs.open(i)))
      .catch(() => toast.err("无法打开链接里的文件"))
      .finally(() => history.replaceState(null, "", filesHref(parentOf(openParam))));
  }, [openParam]);
  // navigating to another folder shows the folder view (tabs stay open)
  useEffect(() => {
    const a = tabs.get().active;
    if (a && parentOf(a) !== path && !openParam) tabs.activate(null);
  }, [path]); // eslint-disable-line react-hooks/exhaustive-deps
  const tab = list.find((t) => t.path === active) ?? null;
  const { min } = useDock();
  useEffect(() => dock.prune(list.map((t) => t.path)), [list]);
  useEffect(() => void (active && dock.forget(active)), [active]);
  const entries = list.filter((t) => min.includes(t.path)).map((t) => ({ id: t.path, name: t.name, icon: <FileIcon name={t.name} isDir={false} className="size-7" /> }));

  return (
    <div className={cx("flex flex-col", tab ? "h-full" : "min-h-full")}>
      <div
        ref={stickyRef}
        data-files-sticky=""
        className="sticky top-0 z-20 -mx-4 shrink-0 sm:-mx-8"
      >
        <div
          data-files-subbar=""
          data-file-toolbar=""
          data-scrolled={scrolled ? "true" : undefined}
          className="dh-glass-bar flex h-11 items-center gap-2 px-4 sm:px-8"
        >
          {list.length > 0 && <TabStrip path={path} list={list} active={tab?.path ?? null} />}
          <div
            ref={setActionsSlotEl}
            data-subbar-tools=""
            className={cx("flex shrink-0 items-center gap-1", list.length === 0 && "min-w-0 flex-1 justify-end")}
          />
        </div>
        <div ref={setDrawerSlotEl} data-files-drawer-slot="" />
      </div>
      <FileBrowser
        path={path}
        hidden={!!tab}
        subbarRef={stickyRef}
        subbarWidth={subbarWidth}
        hasTabs={list.length > 0}
        scrolled={scrolled}
        topbarSlotEl={!tab ? topbarSlotEl : null}
        actionsSlotEl={!tab ? actionsSlotEl : null}
        drawerSlotEl={!tab ? drawerSlotEl : null}
      />
      {tab && (
        <FileView
          tab={tab}
          topbarSlotEl={topbarSlotEl}
          actionsSlotEl={actionsSlotEl}
          subbarWidth={subbarWidth}
        />
      )}
      <GenieDock items={entries} onRestore={(id, rect) => (dock.restore(id, rect), tabs.activate(id), parentOf(id) !== path && go(filesHref(parentOf(id))))} />
    </div>
  );
}
