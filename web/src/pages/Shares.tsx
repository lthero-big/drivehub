import { useEffect, useId, useRef, useState } from "react";
import { LoadingButton } from "../ui/motion";
import { ArrowRight, BarChart3, Copy, Files, FolderOpen, Inbox, Link2, Pencil, QrCode, RefreshCw, Trash2 } from "lucide-react";
import { DirPicker } from "../components/DirPicker";
import { FileIcon } from "../components/FileIcon";
import { extractExt, resolveFileIcon } from "../lib/fileIcons";
import { call, client, ok, type FsItem } from "../lib/api";
import { buildCreateRoomBody, hasUserRoot, pickDefaultRoomParent, ROOM_DESCRIPTION } from "../lib/dropRoom";
import { go } from "../lib/router";
import { useApp } from "../lib/app";
import { shareTrash, undoableDelete } from "../lib/trash";
import { abs, copy, PERM_NAMES, qrDataUrl, STATUS_NAMES, type Share } from "../lib/shares";
import { baseName, cx, errMsg, fmtSize, fmtTime } from "../lib/util";
import { Badge, Button, confirmDlg, Empty, Field, IconButton, Input, Modal, PageHeader, Pager, Select, Switch, toast, usePaged } from "../ui/ui";
import { PickupBox } from "./SharePublic";
import { SkTable } from "../ui/r6";

const tone = (s: string) => (s === "active" ? "ok" : s === "revoked" ? "danger" : "warn") as "ok";

/** My shares: list, stats, QR, edit limits, revoke, delete. */
export function SharesPage() {
  const { isAdmin, me } = useApp();
  const canAll = isAdmin || !!me?.caps?.includes("share_manage");
  const [all, setAll] = useState(false);
  const [rows, setRows] = useState<Share[] | null>(null);
  const [qr, setQr] = useState<{ s: Share; img: string } | null>(null);
  const [stats, setStats] = useState<Share | null>(null);
  const [edit, setEdit] = useState<Share | null>(null);
  const [newRoom, setNewRoom] = useState(false);
  const [kind, setKind] = useState<"" | "share" | "room">("");
  const [gone, setGone] = useState<Set<string>>(new Set());
  const load = () => call<Share[]>("GET", `/api/shares${all ? "?all=true" : ""}`).then(setRows).catch((e) => toast.err(errMsg(e)));
  useEffect(() => void load(), [all]); // eslint-disable-line react-hooks/exhaustive-deps
  const link = (s: Share) => {
    const u = s.kind === "room" && s.room_url ? s.room_url : s.url;
    return abs(s.pin ? `${u}-${s.pin}` : u);
  };
  const shown = rows?.filter((s) => !gone.has(String(s.id)) && (!kind || (s.kind ?? "share") === kind)) ?? null;
  /** Same delete-with-undo flow as files (lib/trash): hide → undo toast → DELETE when it ends. */
  const removeShares = (its: Share[]) =>
    undoableDelete({
      items: its,
      key: (x) => String(x.id),
      name: (x) => x.name,
      noun: "分享",
      hide: (ks) => setGone((g) => new Set([...g, ...ks])),
      unhide: (ks) => setGone((g) => new Set([...g].filter((k) => !ks.includes(k)))),
      exec: shareTrash.exec,
      beacon: shareTrash.beacon,
      after: () => load(),
    });
  const ps = usePaged(shown ?? [], 20, `${kind}${all}`, "shares");
  const act = async (f: () => Promise<unknown>) => {
    try {
      await f();
      load();
    } catch (e) {
      toast.err(errMsg(e));
    }
  };
  return (
    <div className="mx-auto max-w-6xl space-y-4 py-4">
      <PageHeader title="我的分享" desc={rows ? `${rows.length} 个分享 · 删除后 5 秒内可撤销` : undefined} actions={<>
        <PickupBox compact />
        <Select size="sm" value={kind} onChange={(e) => setKind(e.target.value as "")} aria-label="分享类型"><option value="">全部类型</option><option value="share">普通分享</option><option value="room">快传房间</option></Select>
        {canAll && <label className="flex items-center gap-1"><Switch hideLabel checked={all} onChange={setAll} label="全部用户" /><span className="ctl-label">全部用户</span></label>}
        <Button size="sm" variant="ghost" onClick={() => go("#/stats")}><BarChart3 className="size-4" /> 访问统计</Button>
        <Button size="sm" variant="primary" onClick={() => setNewRoom(true)}><Inbox className="size-4" /> 新建快传房间</Button>
        <IconButton size="sm" label="刷新" onClick={load}><RefreshCw className="size-4" /></IconButton>
      </>} />
      {rows === null && <SkTable cols={[1, 3, 1, 1, 1, 1, 1, 1, 1, 2, 2, 3]} rows={6} label="正在加载分享" />}
      {shown && shown.length === 0 && <Empty title={rows?.length ? "没有匹配的分享" : "还没有分享"}>在文件列表中选中文件后点击「分享」</Empty>}
      {shown && shown.length > 0 && (
        <div className="overflow-x-auto rounded-xl border border-line bg-panel">
          <table className="w-full min-w-[860px] text-left text-[13px]">
            <thead className="border-b border-line bg-panel-2 text-xs text-muted">
              <tr>{["生效", "名称", "类型", "状态", "权限", "提取码", "访问", "下载", "上传", "到期", "创建", ""].map((h) => <th key={h} className="px-3 py-2 font-medium">{h}</th>)}</tr>
            </thead>
            <tbody className="divide-y divide-line">
              {ps.slice.map((s) => (
                <tr key={s.id} className="hover:bg-hover" data-share-row={s.id}>
                  <td className="px-2 py-0.5"><Switch hideLabel checked={!s.revoked} onChange={(on) => act(() => call("PATCH", `/api/shares/${s.id}`, { revoked: !on }).then(() => toast.ok(on ? "分享已生效" : "分享已失效")))} label={s.revoked ? `启用分享 ${s.name}` : `停用分享 ${s.name}`} /></td>
                  <td className="max-w-60 px-3 py-1.5" title={s.items.join("\n")}>
                    <span className="flex min-w-0 items-center gap-2">
                      {s.kind === "room" || s.perm === "upload" ? (
                        <FileIcon name={s.name} isDir className="size-4" />
                      ) : s.items.length > 1 ? (
                        <Files className="size-4 shrink-0 text-muted" aria-hidden />
                      ) : (() => {
                        const target = baseName(s.items[0] ?? s.name);
                        const hasExt = !!extractExt(target) || resolveFileIcon({ name: target }).type !== "other";
                        return <FileIcon name={target} isDir={!hasExt} className="size-4" />;
                      })()}
                      <span className="truncate">{s.name}{all && <span className="text-muted"> · {s.owner}</span>}</span>
                    </span>
                  </td>
                  <td className="px-3 py-1.5">{s.kind === "room" ? <Badge tone="accent">快传房间</Badge> : <span className="text-muted">分享</span>}</td>
                  <td className="px-3 py-1.5"><Badge tone={tone(s.status)}>{STATUS_NAMES[s.status]}</Badge></td>
                  <td className="px-3 py-1.5">{s.kind === "room" ? [s.allow_upload ? "上传" : null, s.allow_download !== false ? "下载" : null].filter(Boolean).join(" + ") || "—" : PERM_NAMES[s.perm]}</td>
                  <td className="px-3 py-1.5 font-mono">{s.pin ?? "—"}</td>
                  <td className="px-3 py-1.5 tabular-nums">{s.visits}{s.max_visits ? ` / ${s.max_visits}` : ""}</td>
                  <td className="px-3 py-1.5 tabular-nums">{s.downloads}{s.max_downloads ? ` / ${s.max_downloads}` : ""}</td>
                  <td className="px-3 py-1.5 tabular-nums whitespace-nowrap">{s.uploads}{s.max_uploads ? ` / ${s.max_uploads}` : ""}{s.kind === "room" && s.max_bytes ? <span className="text-muted"> · {fmtSize(s.up_bytes ?? 0)} / {fmtSize(s.max_bytes)}</span> : null}</td>
                  <td className="px-3 py-1.5 whitespace-nowrap">{s.expires_at ? fmtTime(s.expires_at) : "永久"}</td>
                  <td className="px-3 py-1.5 whitespace-nowrap text-muted">{fmtTime(s.created_at)}</td>
                  <td className="px-2 py-1 whitespace-nowrap">
                    <IconButton label="复制链接" onClick={() => copy(link(s)).then(() => toast.ok("链接已复制"), () => toast.err("复制失败"))}><Copy className="size-4" /></IconButton>
                    {s.direct_url && <IconButton label="复制直链" onClick={() => copy(abs(s.direct_url!)).then(() => toast.ok("直链已复制"), () => toast.err("复制失败"))}><Link2 className="size-4" /></IconButton>}
                    <IconButton label="二维码" onClick={async () => setQr({ s, img: await qrDataUrl(link(s)) })}><QrCode className="size-4" /></IconButton>
                    <IconButton label="访问统计" onClick={() => call<Share>("GET", `/api/shares/${s.id}`).then(setStats)}><BarChart3 className="size-4" /></IconButton>
                    <IconButton label="修改限制" onClick={() => setEdit(s)}><Pencil className="size-4" /></IconButton>
                    <IconButton label="删除" onClick={async () => (await confirmDlg(`删除分享「${s.name}」？`, { label: "链接会立即失效。5 秒内可以撤销。", confirm: "删除", danger: true })) && removeShares([s])}><Trash2 className="size-4" /></IconButton>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      <Pager {...ps} />
      <Modal open={!!qr} onClose={() => setQr(null)} title={qr?.s.name ?? ""}>
        {qr && (
          <div className="space-y-2 text-center text-[13px]">
            <img src={qr.img} alt="二维码" className="mx-auto size-48" />
            <p className="break-all">{link(qr.s)}</p>
            <p>取件码：<b className="font-mono">{qr.s.pickup_code}</b></p>
          </div>
        )}
      </Modal>
      <Modal open={!!stats} onClose={() => setStats(null)} title={`访问统计 · ${stats?.name ?? ""}`} wide>
        {stats?.stats && (
          <div className="space-y-3 text-[13px]">
            <div className="flex flex-wrap items-center justify-between gap-2"><p className="text-muted">最近 100 条访问 · 简版</p><Button size="sm" variant="primary" data-full-stats onClick={() => (setStats(null), go(`#/stats?share_id=${stats.id}`))}>查看完整访问统计 <ArrowRight className="size-4" /></Button></div>
            <p>访问 {stats.visits} 次 · 下载 {stats.downloads} 次 · 上传 {stats.uploads} 次 · 流量 {fmtSize(stats.bytes)} · 独立 IP {stats.stats.unique_ips}</p>
            <div className="flex flex-wrap gap-1.5">{stats.stats.by_action.map((a) => <Badge key={a.action}>{a.action} × {a.count}</Badge>)}</div>
            <table className="w-full text-left text-xs">
              <tbody className="divide-y divide-line">
                {stats.stats.recent.map((r) => (
                  <tr key={r.id}>
                    <td className="py-1 pr-2 whitespace-nowrap text-muted">{fmtTime(r.ts)}</td>
                    <td className="pr-2">{r.action}</td>
                    <td className="pr-2">{r.username}</td>
                    <td className="pr-2 font-mono">{r.ip}</td>
                    <td className="max-w-64 truncate pr-2 font-mono" title={r.path}>{r.path}</td>
                    <td>{r.allowed ? "✓" : "✗"}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </Modal>
      {newRoom && <NewRoom onClose={() => setNewRoom(false)} onCreated={(s) => (setNewRoom(false), load(), copy(link(s)), toast.ok("房间已创建，链接已复制"))} />}
      {edit && <EditShare s={edit} onClose={() => setEdit(null)} onSaved={() => (setEdit(null), load())} />}
    </div>
  );
}

function EditShare({ s, onClose, onSaved }: { s: Share; onClose: () => void; onSaved: () => void }) {
  const [days, setDays] = useState("");
  const [visits, setVisits] = useState(s.max_visits?.toString() ?? "");
  const [downloads, setDownloads] = useState(s.max_downloads?.toString() ?? "");
  const [pin, setPin] = useState(s.pin ?? "");
  const [perm, setPerm] = useState<string>(s.perm);
  const [login, setLogin] = useState(s.require_login);
  const [isDir, setIsDir] = useState(s.perm === "upload");
  useEffect(() => {
    if (s.items.length !== 1) return;
    call<FsItem>("GET", `/api/fs/stat?path=${encodeURIComponent(s.items[0].startsWith("/") ? s.items[0] : "/" + s.items[0])}`).then((i) => setIsDir(i.is_dir)).catch(() => {});
  }, [s]);
  const room = s.kind === "room";
  const [allowUp, setAllowUp] = useState(!!s.allow_upload);
  const [allowDl, setAllowDl] = useState(s.allow_download !== false);
  const [maxUp, setMaxUp] = useState(s.max_uploads?.toString() ?? "");
  const [maxMb, setMaxMb] = useState(s.max_bytes ? String(+(s.max_bytes / 2 ** 20).toFixed(1)) : "");
  const save = async () => {
    try {
      await call("PATCH", `/api/shares/${s.id}`, {
        ...(days !== "" ? { days: Number(days) } : {}),
        max_visits: visits ? Number(visits) : null,
        max_downloads: downloads ? Number(downloads) : null,
        pin: pin || null,
        ...(room ? { allow_upload: allowUp, allow_download: allowDl, max_uploads: maxUp ? Number(maxUp) : null, max_bytes: maxMb ? Math.round(Number(maxMb) * 2 ** 20) : null } : { perm }),
        require_login: login,
      });
      toast.ok("已保存");
      onSaved();
    } catch (e) {
      toast.err(errMsg(e));
    }
  };
  return (
    <Modal open onClose={onClose} title={`修改 · ${s.name}`} footer={<><Button variant="ghost" onClick={onClose}>取消</Button><LoadingButton variant="primary" onClick={save}>保存</LoadingButton></>}>
      <div className="space-y-3">
        <Field label="重新设置有效天数" hint={s.expires_at ? `当前到期：${fmtTime(s.expires_at)}；0 = 永久` : "当前永久；留空不修改"}><Input ctl="sm" type="number" min={0} value={days} onChange={(e) => setDays(e.target.value)} /></Field>
        <div className="grid grid-cols-2 gap-2">
          <Field label="最大访问"><Input ctl="sm" type="number" min={0} placeholder="不限" value={visits} onChange={(e) => setVisits(e.target.value)} /></Field>
          <Field label="最大下载"><Input ctl="sm" type="number" min={0} placeholder="不限" value={downloads} onChange={(e) => setDownloads(e.target.value)} /></Field>
        </div>
        <Field label="提取码（留空 = 无）"><Input ctl="sm" value={pin} onChange={(e) => setPin(e.target.value)} /></Field>
        {room ? (
          <>
            <div className="flex flex-wrap gap-x-4 gap-y-1"><Switch checked={allowUp} onChange={setAllowUp} label="允许上传" /><Switch checked={allowDl} onChange={setAllowDl} label="允许下载" /></div>
            <div className="grid grid-cols-2 gap-2">
              <Field label="最多上传文件数"><Input ctl="sm" type="number" min={0} placeholder="不限" value={maxUp} onChange={(e) => setMaxUp(e.target.value)} /></Field>
              <Field label="总大小上限（MB）"><Input ctl="sm" type="number" min={0} placeholder="不限" value={maxMb} onChange={(e) => setMaxMb(e.target.value)} /></Field>
            </div>
          </>
        ) : (
          <Field label="权限">
            <Select size="sm" value={perm} onChange={(e) => setPerm(e.target.value)}>{Object.entries(PERM_NAMES).filter(([k]) => k !== "upload" || isDir).map(([k, v]) => <option key={k} value={k}>{v}</option>)}</Select>
          </Field>
        )}
        <Switch checked={login} onChange={setLogin} label="需要登录" hint="开启后，对方必须登录本站账号才能打开分享" />
      </div>
    </Modal>
  );
}

/** Create a drop room (快传房间): a temporary folder share visitors can upload into / download from. */
export function NewRoom({ onClose, onCreated }: { onClose: () => void; onCreated: (s: Share) => void }) {
  const { me, isAdmin } = useApp();
  const initialAllowRoot = hasUserRoot(me, isAdmin);
  const [allowRoot, setAllowRoot] = useState(initialAllowRoot);
  const [name, setName] = useState("");
  const [parent, setParent] = useState(initialAllowRoot ? "/" : "");
  const [pickDir, setPickDir] = useState(false);
  const [locErr, setLocErr] = useState("");
  const [busy, setBusy] = useState(false);
  const [hours, setHours] = useState("24");
  const [usePin, setUsePin] = useState(false);
  const [pin, setPin] = useState("");
  const [allowUp, setAllowUp] = useState(true);
  const [allowDl, setAllowDl] = useState(true);
  const [visits, setVisits] = useState("");
  const [maxUp, setMaxUp] = useState("");
  const [maxMb, setMaxMb] = useState("");
  const touchedRef = useRef(false);
  const defaultTaskRef = useRef<Promise<{ path: string; allowRoot: boolean }> | null>(null);
  const locLabelId = useId();
  const locHintId = useId();

  useEffect(() => {
    if (initialAllowRoot) {
      setAllowRoot(true);
      if (!touchedRef.current) setParent("/");
      defaultTaskRef.current = null;
      return;
    }
    let cancelled = false;
    const task = ok(client.GET("/api/fs/list", { params: { query: { path: "/", per_page: 1000 } } }))
      .then((r) => {
        const nextAllowRoot = Boolean(r.mount_kind);
        const path = pickDefaultRoomParent(r.items, nextAllowRoot, r.mount_kind);
        if (!cancelled) {
          setAllowRoot(nextAllowRoot);
          if (!touchedRef.current) setParent(path);
        }
        return { path, allowRoot: nextAllowRoot };
      })
      .catch(() => ({ path: "", allowRoot: false }));
    defaultTaskRef.current = task;
    return () => {
      cancelled = true;
    };
  }, [initialAllowRoot]);

  const create = async () => {
    if (busy) return;
    let curParent = parent;
    let curAllowRoot = allowRoot;
    if (!touchedRef.current && defaultTaskRef.current) {
      const resolved = await defaultTaskRef.current;
      if (!touchedRef.current) {
        curParent = resolved.path;
        curAllowRoot = resolved.allowRoot;
      }
    }
    const payload = buildCreateRoomBody({
      parent: curParent,
      allowRoot: curAllowRoot,
      name,
      hours,
      usePin,
      pin,
      allowUp,
      allowDl,
      visits,
      maxUp,
      maxMb,
    });
    if (!payload.ok) {
      setLocErr(payload.error);
      toast.err(payload.error);
      return;
    }
    setLocErr("");
    setBusy(true);
    try {
      const s = await call<Share>("POST", "/api/shares", payload.body);
      onCreated(s);
    } catch (e) {
      const msg = errMsg(e);
      setLocErr(msg);
      toast.err(msg);
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <Modal
        open
        onClose={onClose}
        title="新建快传房间"
        footer={
          <>
            <Button type="button" variant="ghost" onClick={onClose}>取消</Button>
            <Button type="button" variant="primary" loading={busy} onClick={create} data-room-submit>创建</Button>
          </>
        }
      >
        <div className="space-y-3">
          <p className="text-xs text-muted">{ROOM_DESCRIPTION}</p>
          <Field label="名称（可选）"><Input ctl="sm" value={name} placeholder="快传房间" onChange={(e) => setName(e.target.value)} /></Field>
          <div className="space-y-1.5">
            <span id={locLabelId} className="block text-[13px] font-medium text-muted">存放位置</span>
            <button
              type="button"
              aria-labelledby={locLabelId}
              aria-describedby={locHintId}
              aria-invalid={locErr ? true : undefined}
              data-room-location
              onClick={() => setPickDir(true)}
              className={cx(
                "btn-key field-input flex h-8 w-full min-w-0 items-center justify-between gap-2 rounded-md border bg-panel px-2.5 text-left text-[13px] hover:border-faint/60 focus-visible:border-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent/30",
                locErr ? "border-danger" : "border-line",
              )}
            >
              <span className="flex min-w-0 flex-1 items-center gap-2">
                <FolderOpen className="size-4 shrink-0 text-muted" aria-hidden />
                <span className={cx("min-w-0 truncate", parent ? "font-mono text-fg" : "text-faint")} title={parent || "请选择"}>
                  {parent || "请选择"}
                </span>
              </span>
              <span className="shrink-0 text-xs font-medium text-accent">选择文件夹</span>
            </button>
            <span id={locHintId} className="block text-xs text-faint">需要该目录的上传、新建与分享权限</span>
            {locErr && (
              <p role="alert" data-room-location-error className="text-xs text-danger">
                {locErr}
              </p>
            )}
          </div>
          <div className="grid grid-cols-2 gap-2">
            <Field label="有效期（小时）" hint="留空 = 永久"><Input ctl="sm" type="number" min={0} value={hours} onChange={(e) => setHours(e.target.value)} /></Field>
            <Field label="最大访问次数"><Input ctl="sm" type="number" min={0} placeholder="不限" value={visits} onChange={(e) => setVisits(e.target.value)} /></Field>
            <Field label="最多上传文件数"><Input ctl="sm" type="number" min={0} placeholder="不限" value={maxUp} onChange={(e) => setMaxUp(e.target.value)} /></Field>
            <Field label="总大小上限（MB）"><Input ctl="sm" type="number" min={0} placeholder="不限" value={maxMb} onChange={(e) => setMaxMb(e.target.value)} /></Field>
          </div>
          <div className="flex flex-wrap gap-x-4 gap-y-1"><Switch checked={allowUp} onChange={setAllowUp} label="允许上传" /><Switch checked={allowDl} onChange={setAllowDl} label="允许下载" /><Switch checked={usePin} onChange={setUsePin} label="需要提取码" /></div>
          {usePin && <Field label="提取码" hint="留空则随机生成 4 位"><Input ctl="sm" value={pin} onChange={(e) => setPin(e.target.value)} /></Field>}
        </div>
      </Modal>
      <DirPicker
        open={pickDir}
        title="选择存放位置"
        start={parent || "/"}
        allowRoot={allowRoot}
        onClose={() => setPickDir(false)}
        onPick={(dir) => {
          touchedRef.current = true;
          setParent(dir);
          setLocErr("");
          setPickDir(false);
        }}
      />
    </>
  );
}
