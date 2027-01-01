import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  ArrowUpCircle,
  BadgeCheck,
  BarChart3,
  ChevronRight,
  ChevronsUpDown,
  Cpu,
  Film,
  FolderLock,
  FolderOpen,
  HardDrive,
  Images,
  LayoutDashboard,
  ListChecks,
  LogIn,
  LogOut,
  Mail,
  Menu as MenuIcon,
  Monitor,
  Moon,
  PanelLeftClose,
  PanelLeftOpen,
  ScrollText,
  Search,
  Share2,
  Shield,
  ShieldCheck,
  Star,
  Sun,
  User,
  UserCog,
  Users,
  X,
} from "lucide-react";
import {
  getVisibleAdminNavItems,
  hasAdminUpdateIndicator,
  isAdminNavItemActive,
  isAnyAdminNavItemActive,
  type AdminNavId,
} from "../lib/adminNav";
import { call, client, ok, tokens, WEB_VERSION, type FsItem } from "../lib/api";
import { useApp } from "../lib/app";
import { useFavorites } from "../lib/favs";
import { prefs, usePrefs } from "../lib/prefs";
import { FilesShellContext } from "../lib/filesShell";
import { applyContentOverlayVars, clearContentOverlayVars, computeContentOverlayMetrics } from "../lib/overlayLayout";
import { filesHref, go, type Route } from "../lib/router";
import { mediaPool } from "../lib/mediaPool";
import { tabs } from "../lib/tabs";
import type { ThemePref } from "../lib/theme";
import { cx } from "../lib/util";
import { updateStore } from "../lib/update";
import { IconButton, Menu, MenuItem } from "../ui/ui";
import { FileIcon } from "./FileIcon";
import { MountBadge } from "./MountBrandVisual";
import { SkinMenu } from "./SkinSwitcher";
import { UpdatePopover } from "./UpdatePopover";

function SidebarMountBadge({ item, mini }: { item: FsItem; mini?: boolean }) {
  return (
    <MountBadge
      name={item.name}
      kind={item.mount_kind}
      brand={item.mount_brand}
      coverUrl={item.cover_url}
      size={mini ? "sm" : "xs"}
      navIcon
    />
  );
}

function NavLink({
  href,
  icon,
  children,
  label,
  active,
  mini,
  nested,
  onClick,
}: {
  href: string;
  icon: ReactNode;
  children: ReactNode;
  label?: string;
  active: boolean;
  mini?: boolean;
  nested?: boolean;
  onClick?: () => void;
}) {
  const tip = label ?? (typeof children === "string" ? children : undefined);
  return (
    <a
      href={href}
      onClick={() => {
        mediaPool.prepareSwitch(null);
        onClick?.();
      }}
      title={mini ? tip : undefined}
      aria-label={mini ? tip : undefined}
      aria-current={active ? "page" : undefined}
      className={cx(
        "nav-item flex items-center rounded-xl [&>svg]:size-4 [&>svg]:shrink-0 [&>svg]:stroke-[1.6]",
        nested && !mini
          ? "min-h-8 gap-2 px-2.5 py-1 text-[13px]"
          : "min-h-9 gap-2.5 py-1.5 text-sm",
        mini ? "justify-center px-0" : !nested && "px-3",
        active
          ? "bg-accent-soft font-medium text-accent shadow-[inset_0_0_0_1px_color-mix(in_oklab,var(--accent)_18%,transparent)]"
          : "text-fg-3 hover:bg-hover hover:text-fg",
      )}
    >
      {icon}
      {!mini && <span className="truncate">{children}</span>}
    </a>
  );
}

/** Light / dark / system segmented switch with a sliding thumb (lives in the top bar). */
function ThemeSwitch({
  theme,
  setTheme,
  compactMobile = false,
}: {
  theme: ThemePref;
  setTheme: (t: ThemePref) => void;
  /** On files page mobile (< 640px), collapse the 3-segment switch into a single button + menu to give the filename/folder name room. */
  compactMobile?: boolean;
}) {
  const opts = [
    ["light", Sun, "浅色"],
    ["dark", Moon, "深色"],
    ["system", Monitor, "跟随系统"],
  ] as const;
  const i = opts.findIndex((o) => o[0] === theme);
  const current = opts[i] ?? opts[0];
  const CurrentIcon = current[1];
  return (
    <>
      {compactMobile && (
        <Menu
          align="right"
          label="主题"
          className="relative shrink-0 sm:hidden"
          trigger={(toggle, { open, menuId }) => (
            <IconButton
              label={`主题：${current[2]}`}
              aria-haspopup="menu"
              aria-expanded={open}
              aria-controls={open ? menuId : undefined}
              data-theme-menu-trigger=""
              className="dh-glass-capsule-sm"
              onClick={toggle}
            >
              <CurrentIcon className="size-4" />
            </IconButton>
          )}
        >
          {(close) => (
            <div data-theme-menu="">
              {opts.map(([v, Icon, label]) => (
                <MenuItem
                  key={v}
                  icon={<Icon />}
                  active={theme === v}
                  onClick={() => {
                    close();
                    setTheme(v);
                  }}
                >
                  {label}
                </MenuItem>
              ))}
            </div>
          )}
        </Menu>
      )}
      <div
        role="radiogroup"
        aria-label="主题"
        className={cx(
          "dh-glass-capsule-sm relative h-9 shrink-0 items-center rounded-xl p-0.5",
          compactMobile ? "hidden sm:flex" : "flex",
        )}
      >
        <span
          aria-hidden
          className="theme-seg-ind absolute top-0.5 left-0.5 size-[30px] rounded-lg border border-line-1 bg-surface-1 shadow-elev-1"
          style={{ transform: `translateX(${i * 30}px)` }}
        />
        {opts.map(([v, I, l]) => (
          <button
            key={v}
            role="radio"
            aria-checked={theme === v}
            aria-label={l}
            title={l}
            onClick={() => setTheme(v)}
            className={cx(
              "relative z-[1] flex size-[30px] items-center justify-center rounded-lg transition-colors",
              theme === v ? "text-fg" : "text-fg-4 hover:text-fg",
            )}
          >
            <I className="size-4" />
          </button>
        ))}
      </div>
    </>
  );
}

/** Favorites shown before "查看全部" (the rest live in a scroll area once expanded). */
const FAV_LIMIT = 6;

function NavSection({
  id,
  title,
  icon,
  count,
  collapsed,
  onToggle,
  mini,
  href,
  hrefActive,
  onHrefClick,
  showToggle,
  showMiniLine,
  divider,
  children,
  footer,
}: {
  id: string;
  title: string;
  icon?: ReactNode;
  count?: number;
  collapsed: boolean;
  onToggle: () => void;
  mini: boolean;
  href?: string;
  hrefActive?: boolean;
  onHrefClick?: () => void;
  showToggle?: boolean;
  showMiniLine?: boolean;
  divider?: boolean;
  children: ReactNode;
  footer?: ReactNode;
}) {
  const bodyId = `nav-${id}`;
  const toggleLabel = collapsed ? `展开${title}` : `收起${title}`;
  const headCls =
    "sec-head flex w-full min-h-9 items-center gap-2.5 rounded-xl px-3 py-1.5 text-left text-sm font-medium [&>svg]:size-4 [&>svg]:shrink-0 [&>svg]:stroke-[1.6] [&>a>svg]:size-4 [&>a>svg]:shrink-0 [&>a>svg]:stroke-[1.6]";
  const chevron = (
    <ChevronRight
      data-sec-chevron
      className={cx("size-3.5 shrink-0 text-fg-4 transition-transform duration-200", !collapsed && "rotate-90")}
    />
  );
  const titleRow = (
    <>
      {icon}
      <span className="min-w-0 flex-1 truncate text-left">{title}</span>
      {count != null && <span className="text-xs font-normal text-fg-4 tabular-nums">{count}</span>}
    </>
  );
  return (
    <div data-sec={id} className={cx(!mini && divider && "border-t border-line-1/80 pt-3")}>
      {!mini ? (
        href ? (
          <div
            className={cx(
              headCls,
              hrefActive
                ? "bg-accent-soft text-accent shadow-[inset_0_0_0_1px_color-mix(in_oklab,var(--accent)_18%,transparent)]"
                : "text-fg-3 hover:bg-hover hover:text-fg",
            )}
          >
            <a href={href} onClick={onHrefClick} aria-current={hrefActive ? "page" : undefined} className="flex min-w-0 flex-1 items-center gap-2.5 text-left">
              {titleRow}
            </a>
            {showToggle !== false && (
              <button
                type="button"
                aria-expanded={!collapsed}
                aria-controls={bodyId}
                aria-label={toggleLabel}
                data-files-toggle={id === "files" ? "" : undefined}
                data-sec-toggle={id}
                onClick={onToggle}
                className="flex size-7 shrink-0 items-center justify-center rounded-lg hover:bg-active hover:text-fg"
              >
                {chevron}
              </button>
            )}
          </div>
        ) : (
          <button
            type="button"
            aria-expanded={!collapsed}
            aria-controls={bodyId}
            data-sec-toggle={id}
            onClick={onToggle}
            className={cx(headCls, "text-left text-fg-3 hover:bg-hover hover:text-fg")}
          >
            {titleRow}
            <span className="flex size-7 shrink-0 items-center justify-center" aria-hidden>
              {chevron}
            </span>
          </button>
        )
      ) : showMiniLine !== false ? (
        <div className="mx-3 mb-1.5 h-px bg-line-1" />
      ) : null}
      <div id={bodyId} className="sec-body" data-closed={collapsed && !mini ? "" : undefined}>
        <div className="min-h-0 overflow-hidden pt-0.5">
          {children}
          {footer}
        </div>
      </div>
    </div>
  );
}

const ADMIN_NAV_ICONS: Record<AdminNavId, ReactNode> = {
  dashboard: <LayoutDashboard />,
  mounts: <HardDrive />,
  users: <UserCog />,
  groups: <Users />,
  roles: <BadgeCheck />,
  acl: <FolderLock />,
  audit: <ScrollText />,
  update: <ArrowUpCircle />,
  ai: <Cpu />,
  access: <ShieldCheck />,
  service: <Mail />,
};

const useCollapsed = (): [boolean, (v: boolean) => void] => {
  const [v, set] = useState(() => localStorage.getItem("dh_sidebar_collapsed") === "1");
  return [v, (x) => (set(x), localStorage.setItem("dh_sidebar_collapsed", x ? "1" : "0"))];
};

export function Layout({
  route,
  theme,
  setTheme,
  children,
  serverVersion,
  updateAvailable,
}: {
  route: Route;
  theme: ThemePref;
  setTheme: (t: ThemePref) => void;
  children: ReactNode;
  serverVersion?: string;
  updateAvailable?: boolean;
}) {
  const { me, isAdmin, openPalette, fsVersion, reload } = useApp();
  const caps: string[] = useMemo(() => me?.caps ?? [], [me?.caps]);
  const adminItems = useMemo(() => getVisibleAdminNavItems(isAdmin, caps), [isAdmin, caps]);
  const adminActive = useMemo(() => isAnyAdminNavItemActive(adminItems, route), [adminItems, route]);
  const adminHasUpdate = useMemo(() => hasAdminUpdateIndicator(adminItems, updateAvailable), [adminItems, updateAvailable]);
  const [mounts, setMounts] = useState<FsItem[]>([]);
  const [drawer, setDrawer] = useState(false);
  const [collapsed, setCollapsed] = useCollapsed();
  const [adminMenuOpen, setAdminMenuOpen] = useState(false);
  const [scrolled, setScrolled] = useState(false);
  const [topbarSlotEl, setTopbarSlotEl] = useState<HTMLDivElement | null>(null);
  const [subbarHeight, setSubbarHeight] = useState(0);
  const [miniFade, setMiniFade] = useState({ top: false, bottom: false });
  const miniScrollRef = useRef<HTMLDivElement>(null);
  const miniScrollContentRef = useRef<HTMLDivElement>(null);
  const mainRef = useRef<HTMLElement>(null);
  const sidebarRef = useRef<HTMLElement>(null);
  const favs = useFavorites();
  const pf = usePrefs();
  useEffect(() => {
    ok(client.GET("/api/fs/list", { params: { query: { path: "/" } } }))
      .then((r) => setMounts(r.items))
      .catch(() => setMounts([]));
  }, [me?.id, fsVersion]);
  useEffect(() => {
    setDrawer(false);
    setAdminMenuOpen(false);
  }, [route.name, route.rest]);
  useEffect(() => {
    if (!collapsed) setAdminMenuOpen(false);
  }, [collapsed]);
  const updateMiniFade = useCallback(() => {
    const el = miniScrollRef.current;
    if (!el) {
      setMiniFade((prev) => (prev.top || prev.bottom ? { top: false, bottom: false } : prev));
      return;
    }
    const top = el.scrollTop > 2;
    const bottom = el.scrollTop + el.clientHeight < el.scrollHeight - 2;
    setMiniFade((prev) => (prev.top === top && prev.bottom === bottom ? prev : { top, bottom }));
  }, []);
  useLayoutEffect(() => {
    if (!collapsed) {
      setMiniFade((prev) => (prev.top || prev.bottom ? { top: false, bottom: false } : prev));
      return;
    }
    updateMiniFade();
    const el = miniScrollRef.current;
    const content = miniScrollContentRef.current;
    if (!el) return;
    const ro = new ResizeObserver(updateMiniFade);
    ro.observe(el);
    if (content) ro.observe(content);
    window.addEventListener("resize", updateMiniFade);
    return () => {
      ro.disconnect();
      window.removeEventListener("resize", updateMiniFade);
    };
  }, [collapsed, mounts.length, favs.length, adminItems.length, updateMiniFade]);
  useEffect(() => {
    if (route.name !== "files") setSubbarHeight(0);
  }, [route.name]);
  const filesShellValue = useMemo(
    () => ({ topbarSlotEl, setSubbarHeight, scrolled }),
    [topbarSlotEl, scrolled],
  );
  useLayoutEffect(() => {
    const root = document.documentElement;
    const syncOverlay = () => {
      const el = mainRef.current;
      const vw = root.clientWidth || window.innerWidth;
      const vh = window.innerHeight;
      const rect = el ? el.getBoundingClientRect() : null;
      const metrics = computeContentOverlayMetrics({
        viewportWidth: vw,
        viewportHeight: vh,
        contentRect: rect ? { left: rect.left, top: rect.top, width: rect.width, right: rect.right } : null,
        stickySubbarHeight: route.name === "files" ? subbarHeight : 0,
      });
      applyContentOverlayVars(root, metrics);
    };
    syncOverlay();
    const ro = typeof ResizeObserver !== "undefined" ? new ResizeObserver(syncOverlay) : null;
    if (ro && mainRef.current) ro.observe(mainRef.current);
    const aside = sidebarRef.current;
    const onAsideTransitionEnd = (e: TransitionEvent) => {
      if (e.propertyName === "width") syncOverlay();
    };
    aside?.addEventListener("transitionend", onAsideTransitionEnd);
    window.addEventListener("resize", syncOverlay);
    return () => {
      ro?.disconnect();
      aside?.removeEventListener("transitionend", onAsideTransitionEnd);
      window.removeEventListener("resize", syncOverlay);
      clearContentOverlayVars(root);
    };
  }, [collapsed, route.name, subbarHeight]);
  useEffect(() => {
    const k = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "b" && !(e.target as HTMLElement).closest("input,textarea")) {
        e.preventDefault();
        setCollapsed(localStorage.getItem("dh_sidebar_collapsed") !== "1");
      }
    };
    window.addEventListener("keydown", k);
    return () => window.removeEventListener("keydown", k);
  }, []); // eslint-disable-line react-hooks/exhaustive-deps
  const at = (name: string, rest?: string) => route.name === name && (rest === undefined || route.rest === rest);
  const filesPath = route.name === "files" ? "/" + route.rest : "";
  const logout = async () => {
    mediaPool.clearAll();
    await call("POST", "/api/auth/logout").catch(() => {});
    tokens.set(null);
    updateStore.reset();
    sessionStorage.removeItem("dh_guest");
    reload();
  };
  const toFolder = () => (mediaPool.prepareSwitch(null), tabs.activate(null));

  const nav = (mini: boolean) => {
    const primaryLinks = (
      <div className="space-y-0.5">
        <NavSection
          id="files"
          title="全部文件"
          icon={<FolderOpen />}
          count={mounts.length > 0 ? mounts.length : undefined}
          collapsed={pf.filesCollapsed}
          onToggle={() => prefs.set({ filesCollapsed: !pf.filesCollapsed })}
          mini={mini}
          href="#/files"
          hrefActive={at("files", "")}
          onHrefClick={toFolder}
          showToggle={!mini && mounts.length > 0}
          showMiniLine={false}
        >
          <div className={cx("min-h-0 space-y-0.5 overflow-hidden", !mini && "nav-tree")}>
            {mini && (
              <NavLink mini={mini} href="#/files" icon={<FolderOpen />} active={at("files", "")} onClick={toFolder}>
                全部文件
              </NavLink>
            )}
            {mounts.map((m) => {
              const on = filesPath === m.path || filesPath.startsWith(m.path + "/");
              return (
                <a
                  key={m.path}
                  href={filesHref(m.path)}
                  onClick={toFolder}
                  title={m.name}
                  tabIndex={pf.filesCollapsed && !mini ? -1 : undefined}
                  aria-label={mini ? m.name : undefined}
                  aria-current={on ? "page" : undefined}
                  className={cx(
                    "nav-item flex min-h-8 items-center gap-2 rounded-xl py-1 text-[13px]",
                    mini ? "justify-center px-0" : "px-2.5",
                    on
                      ? "bg-accent-soft font-medium text-accent shadow-[inset_0_0_0_1px_color-mix(in_oklab,var(--accent)_16%,transparent)]"
                      : "text-fg-3 hover:bg-hover hover:text-fg",
                  )}
                >
                  <SidebarMountBadge item={m} mini={mini} />
                  {!mini && <span className="truncate">{m.name}</span>}
                </a>
              );
            })}
          </div>
        </NavSection>
        <NavLink mini={mini} href="#/search" icon={<Search />} active={at("search")}>
          搜索
        </NavLink>
        <NavLink mini={mini} href="#/tasks" icon={<ListChecks />} active={at("tasks")}>
          任务中心
        </NavLink>
        {me && (
          <NavLink mini={mini} href="#/shares" icon={<Share2 />} active={at("shares")}>
            我的分享
          </NavLink>
        )}
        {me && (
          <NavLink mini={mini} href="#/galleries" icon={<Images />} active={at("galleries")}>
            公开展厅
          </NavLink>
        )}
        {me && (
          <NavLink mini={mini} href="#/films" icon={<Film />} active={at("films")}>
            一键成片
          </NavLink>
        )}
        {me && (
          <NavLink mini={mini} href="#/stats" icon={<BarChart3 />} active={at("stats")}>
            访问统计
          </NavLink>
        )}
        {me && (
          <NavLink mini={mini} href="#/account" icon={<User />} active={at("account")}>
            账户设置
          </NavLink>
        )}
      </div>
    );

    const favSection = favs.length > 0 && (
      <NavSection
        id="favs"
        title="收藏"
        icon={<Star />}
        count={favs.length}
        collapsed={pf.favsCollapsed}
        onToggle={() => prefs.set({ favsCollapsed: !pf.favsCollapsed })}
        mini={mini}
        divider
        footer={
          !mini && favs.length > FAV_LIMIT ? (
            <button
              type="button"
              data-favs-more
              tabIndex={pf.favsCollapsed ? -1 : undefined}
              onClick={() => prefs.set({ favsShowAll: !pf.favsShowAll })}
              className="ml-7 flex min-h-8 items-center gap-1 rounded-lg px-2 text-[12px] text-accent hover:bg-hover"
            >
              {pf.favsShowAll ? "只显示前 " + FAV_LIMIT + " 个" : "查看全部 " + favs.length + " 个"}
            </button>
          ) : undefined
        }
      >
        <div
          className={cx("space-y-0.5", !mini && "nav-tree", !mini && pf.favsShowAll && favs.length > FAV_LIMIT && "scroll-thin max-h-72 overflow-y-auto")}
          data-favs-list
          data-favs-shown={mini || pf.favsShowAll ? favs.length : Math.min(FAV_LIMIT, favs.length)}
        >
          {(mini || pf.favsShowAll ? favs : favs.slice(0, FAV_LIMIT)).map((f) => (
            <a
              key={f.path}
              href={f.is_dir ? filesHref(f.path) : filesHref(f.path.slice(0, f.path.lastIndexOf("/")) || "/")}
              onClick={() =>
                f.is_dir
                  ? toFolder()
                  : (mediaPool.prepareSwitch(f.path, { nextName: f.name }), tabs.open({ ...f, size: 0, is_dir: false }))
              }
              title={f.path}
              tabIndex={pf.favsCollapsed && !mini ? -1 : undefined}
              data-fav-item
              className={cx(
                "nav-item flex min-h-8 items-center gap-2 rounded-xl py-1 text-[13px] text-fg-3 hover:bg-hover hover:text-fg",
                mini ? "justify-center px-0" : "px-2.5",
              )}
            >
              <FileIcon name={f.name} isDir={f.is_dir} className="size-4" />
              {!mini && <span className="truncate">{f.name}</span>}
            </a>
          ))}
        </div>
      </NavSection>
    );

    const adminSection = adminItems.length > 0 && (
      mini ? (
        <div data-sec="admin">
          <div className="mx-3 mb-1.5 h-px bg-line-1" />
          <Menu
            side="right"
            gap={10}
            label="管理后台"
            open={adminMenuOpen}
            onOpenChange={setAdminMenuOpen}
            className="block"
            menuClassName="min-w-44"
            trigger={(toggle, { open, menuId }) => {
              const tip = adminHasUpdate ? "管理后台（有可用更新）" : "管理后台";
              return (
                <button
                  type="button"
                  onClick={toggle}
                  title={tip}
                  aria-label={tip}
                  aria-haspopup="menu"
                  aria-expanded={open}
                  aria-controls={open ? menuId : undefined}
                  data-admin-menu-trigger=""
                  data-active={adminActive ? "" : undefined}
                  className={cx(
                    "nav-item relative flex min-h-9 w-full items-center justify-center rounded-xl px-0 py-1.5 [&>svg]:size-4 [&>svg]:shrink-0 [&>svg]:stroke-[1.6]",
                    adminActive
                      ? "bg-accent-soft font-medium text-accent shadow-[inset_0_0_0_1px_color-mix(in_oklab,var(--accent)_18%,transparent)]"
                      : open
                        ? "bg-hover text-fg"
                        : "text-fg-3 hover:bg-hover hover:text-fg",
                  )}
                >
                  <Shield />
                  {adminHasUpdate && (
                    <span
                      data-admin-update-dot=""
                      aria-hidden="true"
                      className="absolute top-1.5 right-2.5 size-1.5 rounded-full bg-accent ring-2 ring-bg"
                    />
                  )}
                </button>
              );
            }}
          >
            {(close) => (
              <div data-admin-menu-list="">
                <div className="px-2.5 pt-1 pb-1.5 text-[11px] font-medium text-fg-4 select-none">管理后台</div>
                {adminItems.map((item) => {
                  const active = isAdminNavItemActive(item, route);
                  const showDot = Boolean(item.showUpdateDot && updateAvailable);
                  return (
                    <MenuItem
                      key={item.id}
                      icon={ADMIN_NAV_ICONS[item.id]}
                      active={active}
                      onClick={() => {
                        mediaPool.prepareSwitch(null);
                        close();
                        go(item.href);
                      }}
                    >
                      <span className="flex items-center gap-1.5">
                        <span>{item.label}</span>
                        {showDot && (
                          <span
                            data-admin-item-update-dot=""
                            className="size-1.5 shrink-0 rounded-full bg-accent"
                            aria-label="有可用更新"
                          />
                        )}
                      </span>
                    </MenuItem>
                  );
                })}
              </div>
            )}
          </Menu>
        </div>
      ) : (
        <NavSection
          id="admin"
          title="管理后台"
          icon={<Shield />}
          collapsed={pf.adminCollapsed}
          onToggle={() => prefs.set({ adminCollapsed: !pf.adminCollapsed })}
          mini={false}
          divider
        >
          <div className="nav-tree min-h-0 space-y-0.5 overflow-hidden">
            {adminItems.map((item) => {
              const active = isAdminNavItemActive(item, route);
              const showDot = Boolean(item.showUpdateDot && updateAvailable);
              return (
                <NavLink
                  key={item.id}
                  mini={false}
                  nested
                  label={item.label}
                  href={item.href}
                  icon={ADMIN_NAV_ICONS[item.id]}
                  active={active}
                >
                  {showDot ? (
                    <span className="flex items-center gap-1.5">
                      {item.label}
                      <span className="size-1.5 rounded-full bg-accent" aria-label="有可用更新" />
                    </span>
                  ) : (
                    item.label
                  )}
                </NavLink>
              );
            })}
          </div>
        </NavSection>
      )
    );

    const footerContent = (
      <>
        <Menu
          align="left"
          side="top"
          matchWidth={!mini}
          className="block"
          trigger={(t, { open, menuId }) => (
            <button
              type="button"
              onClick={t}
              aria-label="账户菜单"
              aria-haspopup="menu"
              aria-expanded={open}
              aria-controls={open ? menuId : undefined}
              className={cx(
                "btn-key flex min-h-11 w-full items-center gap-2.5 rounded-xl py-1.5 text-left hover:bg-hover",
                mini ? "justify-center px-0" : "px-2",
              )}
            >
              <span className="flex size-7 shrink-0 items-center justify-center rounded-full bg-surface-2 text-xs font-semibold text-fg-2 ring-1 ring-line-2">
                {(me?.username ?? "访")[0].toUpperCase()}
              </span>
              {!mini && (
                <>
                  <span className="min-w-0 flex-1">
                    <span className="block truncate text-[13px] font-medium text-fg">{me?.username ?? "访客"}</span>
                    <span className="block text-[11px] text-fg-4">{me ? me.role : "未登录"}</span>
                  </span>
                  <ChevronsUpDown className="size-4 text-fg-4" />
                </>
              )}
            </button>
          )}
        >
          {(close) => (
            <div>
              {me && <MenuItem icon={<User />} onClick={() => (close(), go("#/account"))}>账户设置</MenuItem>}
              {me ? (
                <MenuItem icon={<LogOut />} onClick={() => (close(), logout())}>
                  退出登录
                </MenuItem>
              ) : (
                <MenuItem icon={<LogIn />} onClick={() => (close(), sessionStorage.removeItem("dh_guest"), reload())}>
                  登录
                </MenuItem>
              )}
            </div>
          )}
        </Menu>
        <button
          type="button"
          onClick={() => setCollapsed(!collapsed)}
          aria-label={collapsed ? "展开侧栏" : "收起侧栏"}
          title={mini ? "展开侧栏" : undefined}
          data-sidebar-toggle
          className={cx(
            "flex min-h-8.5 w-full items-center gap-2 rounded-xl py-1 text-[13px] text-fg-4 hover:bg-hover hover:text-fg max-lg:hidden",
            mini ? "justify-center" : "px-3",
          )}
        >
          {collapsed ? <PanelLeftOpen className="size-4" /> : <PanelLeftClose className="size-4" />}
          {!mini && "收起侧栏"}
        </button>
        {!mini && <p className="px-2.5 text-xs text-fg-4 tabular-nums">Web {WEB_VERSION} · Server {serverVersion ?? "…"}</p>}
      </>
    );

    if (mini) {
      return (
        <nav className="flex h-full flex-col overflow-hidden py-3" aria-label="主导航">
          <div className="flex shrink-0 items-center justify-center px-2 pt-0.5 pb-2.5">
            <UpdatePopover mini serverVersion={serverVersion} updateAvailable={updateAvailable} onNavigate={() => setDrawer(false)} />
          </div>
          <div
            className="relative flex min-h-0 flex-1 flex-col"
            data-mini-scroll-wrap=""
            data-fade-top={miniFade.top ? "true" : undefined}
            data-fade-bottom={miniFade.bottom ? "true" : undefined}
          >
            <div
              aria-hidden="true"
              data-visible={miniFade.top ? "true" : undefined}
              className="mini-scroll-fade mini-scroll-fade-top"
            />
            <div
              ref={miniScrollRef}
              onScroll={updateMiniFade}
              data-mini-scroll=""
              className="scroll-none min-h-0 flex-1 overflow-x-hidden overflow-y-auto px-2 pb-2"
            >
              <div ref={miniScrollContentRef} className="flex flex-col gap-3">
                {primaryLinks}
                {favSection}
                {adminSection}
              </div>
            </div>
            <div
              aria-hidden="true"
              data-visible={miniFade.bottom ? "true" : undefined}
              className="mini-scroll-fade mini-scroll-fade-bottom"
            />
          </div>
          <div data-mini-footer="" className="shrink-0 space-y-1.5 border-t border-line-1/80 px-2 pt-3">
            {footerContent}
          </div>
        </nav>
      );
    }

    return (
      <nav className="flex min-h-full flex-col gap-3 px-3 py-3" aria-label="主导航">
        <div className="flex items-center gap-1.5 px-0.5 pt-0.5 pb-0.5">
          <UpdatePopover mini={false} serverVersion={serverVersion} updateAvailable={updateAvailable} onNavigate={() => setDrawer(false)} />
          <button className="rounded-md p-1 text-muted hover:bg-hover lg:hidden" aria-label="关闭菜单" onClick={() => setDrawer(false)}>
            <X className="size-4" />
          </button>
        </div>
        {primaryLinks}
        {favSection}
        {adminSection}
        <div className="mt-auto space-y-1.5 border-t border-line-1/80 pt-3">
          {footerContent}
        </div>
      </nav>
    );
  };

  const TITLES: Record<string, string> = {
    stats: "访问统计",
    shares: "我的分享",
    galleries: "公开展厅",
    films: "一键成片",
    files: "文件",
    search: "搜索",
    tasks: "任务中心",
    account: "账户设置",
    admin: "管理后台",
  };
  const crumb = route.name === "files" ? (filesPath === "/" ? "全部文件" : filesPath.split("/").filter(Boolean).slice(-1)[0]) : TITLES[route.name] ?? "DriveHub";
  return (
    <div className="flex h-full bg-bg">
      <aside
        ref={sidebarRef}
        aria-label="侧栏"
        data-collapsed={collapsed ? "" : undefined}
        className={cx(
          "sidebar hidden h-full shrink-0 overflow-x-hidden lg:block",
          collapsed ? "w-16 overflow-hidden" : "scroll-thin w-64 overflow-y-auto",
        )}
      >
        {nav(collapsed)}
      </aside>
      {drawer && (
        <div className="fixed inset-0 z-50 lg:hidden" role="dialog" aria-modal="true" aria-label="菜单">
          <div className="backdrop-in absolute inset-0 bg-black/35 backdrop-blur-sm" onClick={() => setDrawer(false)} />
          <aside className="drawer-in scroll-thin absolute inset-y-0 left-0 w-72 overflow-y-auto bg-bg shadow-pop">{nav(false)}</aside>
        </div>
      )}
      <div className="flex min-w-0 flex-1 flex-col p-2 sm:p-2.5 sm:pl-1">
        <div className="dh-app-shell flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
          <header
            data-scrolled={scrolled ? "true" : undefined}
            className={cx(
              "dh-topbar dh-glass-bar sticky top-0 z-30 flex h-14 shrink-0 items-center",
              route.name === "files"
                ? "gap-1 px-2 sm:gap-1.5 sm:px-3 xl:gap-2 xl:px-5"
                : "gap-2 px-3 lg:px-5",
            )}
          >
            <IconButton label="打开菜单" className="lg:hidden" onClick={() => setDrawer(true)}>
              <MenuIcon className="size-5" />
            </IconButton>
            <IconButton label={collapsed ? "展开侧栏（Ctrl/⌘ B）" : "收起侧栏（Ctrl/⌘ B）"} aria-expanded={!collapsed} className="max-lg:hidden" onClick={() => setCollapsed(!collapsed)}>
              {collapsed ? <PanelLeftOpen className="size-[18px]" /> : <PanelLeftClose className="size-[18px]" />}
            </IconButton>
            {route.name === "files" ? (
              <div
                ref={setTopbarSlotEl}
                data-files-topbar-slot=""
                className="flex min-w-0 flex-1 items-center gap-1.5 overflow-hidden"
              />
            ) : (
              <h2 className="min-w-0 flex-1 truncate text-base font-semibold tracking-tight">{crumb}</h2>
            )}
            <IconButton label="搜索（⌘K）" onClick={openPalette}>
              <Search className="size-[18px]" />
            </IconButton>
            <SkinMenu compactTablet={route.name === "files"} />
            <ThemeSwitch theme={theme} setTheme={setTheme} compactMobile={route.name === "files"} />
          </header>
          <main
            ref={mainRef}
            id="main"
            onScroll={(e) => {
              const next = e.currentTarget.scrollTop > 8;
              if (next !== scrolled) setScrolled(next);
            }}
            className={cx("scroll-thin min-h-0 flex-1 overflow-y-auto bg-surface-1 px-4 pb-8 sm:px-8", route.name !== "files" && "pt-5")}
          >
            <FilesShellContext.Provider value={filesShellValue}>
              {children}
            </FilesShellContext.Provider>
          </main>
        </div>
      </div>
    </div>
  );
}
