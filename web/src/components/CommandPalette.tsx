import { useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { useSpring } from "../ui/r5";
import { ArrowUpCircle, BadgeCheck, BarChart3, Command, Cpu, FolderOpen, HardDrive, Images, LayoutDashboard, ListChecks, Mail, Monitor, Moon, Palette, ScrollText, Search, Share2, Shield, ShieldCheck, SlidersHorizontal, Sun, User, Users } from "lucide-react";
import { client, ok, type FsItem, type SearchHit } from "../lib/api";
import { useApp } from "../lib/app";
import { mediaPool } from "../lib/mediaPool";
import { filesHref, go } from "../lib/router";
import { tabs } from "../lib/tabs";
import { SKINS, setSkinPref, type ThemePref } from "../lib/theme";
import { cx, fmtSize } from "../lib/util";
import { FileIcon } from "./FileIcon";

/** Fuzzy rank (interior command palette; nav items also match English / pinyin-initial keywords): all query chars must appear in order; first char,
 *  word-boundary and consecutive hits score higher, gaps cost a little. -1 = no match. */
export function fuzzyScore(label: string, query: string): number {
  const l = label.toLowerCase(), q = query.toLowerCase().replace(/\s+/g, "");
  if (!q) return 0;
  let score = 0, li = 0, prev = -2;
  for (const ch of q) {
    const at = l.indexOf(ch, li);
    if (at < 0) return -1;
    if (at === 0) score += 10;
    else if (/[\s\-_./()·（）]/.test(l[at - 1])) score += 6;
    if (at === prev + 1) score += 4;
    score += 1 - Math.min(3, at - li) * 0.25;
    prev = at;
    li = at + 1;
  }
  return score - l.length * 0.01;
}

type Item = { id: string; label: string; hint?: string; kw?: string; icon: ReactNode; run: () => void; group: string };

/** ⌘K / Ctrl+K command palette: navigation, actions, and live file search. */
export function CommandPalette({ open, onClose, setTheme }: { open: boolean; onClose: () => void; setTheme: (t: ThemePref) => void }) {
  const { isAdmin, me } = useApp();
  const caps = me?.caps ?? [];
  const can = (c: string) => isAdmin || caps.includes(c);
  const [q, setQ] = useState("");
  const [hits, setHits] = useState<SearchHit[]>([]);
  const [mounts, setMounts] = useState<FsItem[]>([]);
  const [active, setActive] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (!open) return;
    setQ("");
    setActive(0);
    setTimeout(() => input.current?.focus(), 0);
    ok(client.GET("/api/fs/list", { params: { query: { path: "/" } } })).then((r) => setMounts(r.items)).catch(() => {});
  }, [open]);
  useEffect(() => {
    if (!open || q.trim().length < 1) return setHits([]);
    const t = setTimeout(() => {
      ok(client.GET("/api/search", { params: { query: { q, limit: 8 } } }))
        .then((r) => setHits(r.hits))
        .catch(() => setHits([]));
    }, 160);
    return () => clearTimeout(t);
  }, [q, open]);

  const items = useMemo<Item[]>(() => {
    const nav: Item[] = [
      { id: "files", group: "跳转", label: "全部文件", kw: "files qbwj", icon: <FolderOpen />, run: () => (mediaPool.prepareSwitch(null), go("#/files")) },
      ...mounts.map((m) => ({ id: `m:${m.path}`, group: "跳转", label: m.name, hint: m.mount_kind ?? "", icon: <FileIcon name={m.name} isDir mountKind={m.mount_kind} className="size-4" />, run: () => (mediaPool.prepareSwitch(null), go(filesHref(m.path))) })),
      { id: "search", group: "跳转", label: "高级搜索", kw: "search gjss", icon: <Search />, run: () => (mediaPool.prepareSwitch(null), go(`#/search?q=${encodeURIComponent(q)}`)) },
      { id: "tasks", group: "跳转", label: "任务中心", kw: "tasks rwzx", icon: <ListChecks />, run: () => (mediaPool.prepareSwitch(null), go("#/tasks")) },
      ...(me
        ? [
            { id: "shares", group: "跳转", label: "我的分享", kw: "shares wdfx", icon: <Share2 />, run: () => (mediaPool.prepareSwitch(null), go("#/shares")) },
            { id: "galleries", group: "跳转", label: "公开展厅", kw: "galleries gallery gkzt gkxc 相册 公开相册 photo", icon: <Images />, run: () => (mediaPool.prepareSwitch(null), go("#/galleries")) },
            { id: "stats", group: "跳转", label: "访问统计", kw: "stats fwtj", icon: <BarChart3 />, run: () => (mediaPool.prepareSwitch(null), go("#/stats")) },
            { id: "account", group: "跳转", label: "账户与安全", kw: "account security zhyaq", icon: <User />, run: () => (mediaPool.prepareSwitch(null), go("#/account")) },
            { id: "prefs", group: "跳转", label: "界面偏好（原地打开文件等）", kw: "prefs settings jmph", icon: <SlidersHorizontal />, run: () => (mediaPool.prepareSwitch(null), go("#/account/prefs")) },
          ]
        : []),
      ...(isAdmin ? [{ id: "dash", group: "管理", label: "仪表盘", kw: "dashboard ybp", icon: <LayoutDashboard />, run: () => (mediaPool.prepareSwitch(null), go("#/admin/dashboard")) }] : []),
      ...(can("admin_mounts") ? [{ id: "mounts", group: "管理", label: "挂载点", kw: "mounts gzd", icon: <HardDrive />, run: () => (mediaPool.prepareSwitch(null), go("#/admin/mounts")) }] : []),
      ...(can("admin_users") ? [{ id: "users", group: "管理", label: "用户", kw: "users yh", icon: <User />, run: () => (mediaPool.prepareSwitch(null), go("#/admin/users")) }] : []),
      ...(can("admin_groups") ? [{ id: "groups", group: "管理", label: "用户组", kw: "groups yhz", icon: <Users />, run: () => (mediaPool.prepareSwitch(null), go("#/admin/groups")) }] : []),
      ...(can("admin_roles") ? [{ id: "roles", group: "管理", label: "角色与权限", kw: "roles permissions jsyqx", icon: <BadgeCheck />, run: () => (mediaPool.prepareSwitch(null), go("#/admin/roles")) }] : []),
      ...(can("admin_acl") ? [{ id: "acl", group: "管理", label: "目录权限 (ACL)", kw: "acl mlqx", icon: <Shield />, run: () => (mediaPool.prepareSwitch(null), go("#/admin/acl")) }] : []),
      ...(can("admin_audit") ? [{ id: "audit", group: "管理", label: "审计日志", kw: "audit sjrz", icon: <ScrollText />, run: () => (mediaPool.prepareSwitch(null), go("#/admin/audit")) }] : []),
      ...(isAdmin ? [{ id: "update", group: "管理", label: "系统更新", kw: "update upgrade xtgx", icon: <ArrowUpCircle />, run: () => (mediaPool.prepareSwitch(null), go("#/admin/update")) }] : []),
      ...(can("admin_settings") ? [{ id: "ai", group: "管理", label: "AI 中心", kw: "ai models center aizx", icon: <Cpu />, run: () => (mediaPool.prepareSwitch(null), go("#/admin/ai")) }] : []),
      ...(can("admin_settings") ? [{ id: "access", group: "管理", label: "注册与登录", kw: "access register login oauth zcydl", icon: <ShieldCheck />, run: () => (mediaPool.prepareSwitch(null), go("#/admin/access")) }] : []),
      ...(can("admin_settings") ? [{ id: "service", group: "管理", label: "服务状态", kw: "service status mail smtp fwzt", icon: <Mail />, run: () => (mediaPool.prepareSwitch(null), go("#/admin/service")) }] : []),
      { id: "t-light", group: "外观", label: "浅色模式", kw: "light theme qsms", icon: <Sun />, run: () => setTheme("light") },
      { id: "t-dark", group: "外观", label: "深色模式", kw: "dark theme ssms", icon: <Moon />, run: () => setTheme("dark") },
      { id: "t-sys", group: "外观", label: "跟随系统", kw: "system theme gsxt", icon: <Monitor />, run: () => setTheme("system") },
      ...SKINS.map((s) => ({
        id: `skin-${s.id}`,
        group: "外观",
        label: `皮肤：${s.label}`,
        hint: s.description,
        kw: `skin theme pf ${s.id} ${s.shortLabel}`,
        icon: <Palette />,
        run: () => setSkinPref(s.id),
      })),
    ];
    const s = q.trim();
    // empty query → original order; otherwise rank by fuzzy score (label, then hint)
    const filtered = s
      ? nav
          .map((i) => ({ i, sc: Math.max(fuzzyScore(i.label, s), fuzzyScore(i.hint ?? "", s) - 3, ...(i.kw ?? "").split(" ").map((w) => fuzzyScore(w, s) - 1)) }))
          .filter((x) => x.sc >= 0)
          .sort((a, b) => b.sc - a.sc)
          .map((x) => ({ ...x.i, group: "命令" }))
      : nav;
    const files: Item[] = hits.map((h) => ({
      id: `f:${h.path}`,
      group: "文件",
      label: h.name,
      hint: `${h.path}${h.is_dir ? "" : ` · ${fmtSize(h.size)}`}`,
      icon: <FileIcon name={h.name} isDir={h.is_dir} className="size-4" />,
      run: () =>
        h.is_dir
          ? (mediaPool.prepareSwitch(null), go(filesHref(h.path)))
          : (mediaPool.prepareSwitch(h.path, { nextName: h.name }),
            tabs.open({ path: h.path, name: h.name, size: h.size, modified_unix: h.modified_unix, is_dir: false }),
            go(filesHref(h.path.slice(0, h.path.lastIndexOf("/")) || "/"))),
    }));
    return [...files, ...filtered];
  }, [q, hits, mounts, isAdmin, me, setTheme]); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => setActive(0), [q, hits.length]);
  // spring highlight (stiffness 520 / damping 34 / mass 0.45) slides to the active row
  const listRef = useRef<HTMLUListElement>(null);
  const hl = useRef<HTMLDivElement>(null);
  const [hy, setHy] = useState(0);
  useLayoutEffect(() => {
    const row = listRef.current?.querySelector<HTMLElement>(`[data-idx="${active}"]`);
    if (!row) return;
    setHy(row.offsetTop);
    row.scrollIntoView({ block: "nearest" });
  }, [active, items, open]);
  useSpring(hy, { k: 520, d: 34, m: 0.45 }, (v) => hl.current && (hl.current.style.transform = `translate3d(0,${v}px,0)`));
  // panel in: spring 420 / 36 / 0.9 on scale + opacity
  const panel = useRef<HTMLDivElement>(null);
  useSpring(open ? 1 : 0, { k: 420, d: 36, m: 0.9 }, (v) => panel.current && ((panel.current.style.opacity = String(Math.min(1, Math.max(0, v)))), (panel.current.style.transform = `translateY(${(1 - v) * -8}px) scale(${0.96 + 0.04 * v})`)));
  if (!open) return null;
  const run = (i: Item | undefined) => {
    if (!i) return;
    onClose();
    i.run();
  };
  let lastGroup = "";
  return (
    <div className="fixed inset-0 z-[60] flex items-start justify-center bg-black/30 p-3 pt-[12vh] backdrop-blur-[4px]" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div ref={panel} role="dialog" aria-modal="true" aria-label="命令面板" data-palette className="cp-panel dh-glass-dialog w-full max-w-xl overflow-hidden" style={{ opacity: 0 }}>
        <div className="cp-search-row flex items-center gap-2.5 border-b border-line-1/80 px-4 transition-colors duration-150">
          <Search className="size-4 text-faint" />
          <input
            ref={input}
            value={q}
            onChange={(e) => setQ(e.target.value)}
            onKeyDown={(e) => {
              const n = items.length;
              if (e.key === "ArrowDown") (e.preventDefault(), n && setActive((a) => (a + 1) % n));
              else if (e.key === "ArrowUp") (e.preventDefault(), n && setActive((a) => (a - 1 + n) % n));
              else if (e.key === "Home" && !q) (e.preventDefault(), setActive(0));
              else if (e.key === "End" && !q) (e.preventDefault(), setActive(Math.max(0, n - 1)));
              else if (e.key === "Enter") (e.preventDefault(), q.trim() && !items.length ? (onClose(), go(`#/search?q=${encodeURIComponent(q)}`)) : run(items[active]));
              else if (e.key === "Escape") onClose();
            }}
            placeholder="搜索文件、跳转页面、执行命令… 支持 ext:pdf size:>10m"
            aria-label="命令或搜索"
            className="h-12 flex-1 bg-transparent text-sm outline-none focus-visible:outline-none placeholder:text-faint"
          />
          <kbd className="rounded border border-line-2 px-1.5 py-0.5 text-xs text-fg-4">Esc</kbd>
        </div>
        <ul ref={listRef} role="listbox" className="cp-list scroll-thin relative max-h-[calc(6*38px+40px)] overflow-auto sm:max-h-[55vh]">
          {items.length > 0 && <div ref={hl} className="cp-hl" aria-hidden data-cp-hl />}
          {items.length === 0 && <li className="px-3 py-6 text-center text-[13px] text-muted">回车进行高级搜索「{q}」</li>}
          {items.map((i, idx) => {
            const head = i.group !== lastGroup ? ((lastGroup = i.group), <li key={`g-${i.group}`} className="px-2.5 pt-2 pb-1 text-xs font-medium text-fg-4">{i.group}</li>) : null;
            return [
              head,
              <li key={i.id} role="option" aria-selected={idx === active} data-idx={idx} className="relative">
                <button onMouseMove={() => idx !== active && setActive(idx)} onClick={() => run(i)} className={cx("cp-row", idx === active ? "text-fg" : "text-muted")}>
                  <span className="text-muted [&>svg]:size-4">{i.icon}</span>
                  <span className="truncate">{i.label}</span>
                  {i.hint && <span className="ml-auto truncate pl-3 text-xs text-fg-4">{i.hint}</span>}
                </button>
              </li>,
            ];
          })}
        </ul>
        <footer className="flex items-center gap-3 border-t border-line-1/80 px-4 py-2 text-xs text-fg-4">
          <Command className="size-3.5" /> K 打开 · ↑↓ 选择 · ↵ 执行 · Esc 关闭
        </footer>
      </div>
    </div>
  );
}
