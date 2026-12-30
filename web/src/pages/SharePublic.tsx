import { useEffect, useRef, useState } from "react";
import { Download, Eye, FileArchive, KeyRound, Link2, Upload } from "lucide-react";
import { FileIcon } from "../components/FileIcon";
import { CLIENT_HEADERS, tokens } from "../lib/api";
import { abs, copy, PERM_NAMES } from "../lib/shares";
import { errMsg, fmtSize, fmtTime } from "../lib/util";
import { Button, Card, Empty, Input, toast } from "../ui/ui";
import { Sk, SkFileRows, SkWrap } from "../ui/r6";

type Item = { name: string; path: string; is_dir: boolean; size: number; modified_unix: number | null };
type Opened = { id: number; name: string; owner: string; perm: string; expires_at: number | null; items: Item[]; token: string; visits_left: number | null; downloads_left: number | null; kind?: string; allow_download?: boolean; allow_upload?: boolean; uploads_left?: number | null; bytes_left?: number | null };

function headers(): Record<string, string> {
  const t = tokens.get();
  return { ...CLIENT_HEADERS, ...(t ? { authorization: `Bearer ${t.access_token}` } : {}) };
}

async function getJson(url: string, init: RequestInit = {}) {
  const r = await fetch(url, { ...init, headers: { ...headers(), ...(init.headers as Record<string, string>) } });
  const body = await r.json().catch(() => ({}));
  return { status: r.status, ok: r.ok, body };
}

function zipErrorText(status: number, body: Record<string, unknown>): string {
  const raw = typeof body?.error === "string" ? body.error : "";
  const lower = raw.toLowerCase();
  if (status === 410) {
    if (lower.includes("download limit")) return "剩余下载次数已用尽";
    if (lower.includes("revoked")) return "分享已被撤销，链接已失效";
    if (lower.includes("expired")) return "分享已过期";
    return "分享已过期或已失效";
  }
  if (status === 401) {
    if (lower.includes("login")) return "该分享需要登录后下载";
    return "访问令牌已失效，请刷新页面重新打开分享";
  }
  if (status === 403) {
    if (lower.includes("preview")) return "该分享仅支持预览，不允许下载";
    return "该分享不允许下载";
  }
  if (status === 429) return "请求过于频繁，请稍后再试";
  if (status === 400) {
    if (raw && /[\u4e00-\u9fff]/.test(raw)) return raw;
    return "无法打包下载";
  }
  if (status === 404) return "分享或文件不存在";
  return "部分文件读取失败，暂时无法打包下载，请稍后重试";
}

/** Pickup-code box (home page / login page): `<code>` or `<code>-<pin>`. */
export function PickupBox({ compact }: { compact?: boolean }) {
  const [v, setV] = useState("");
  const go = () => {
    const raw = v.trim().replace(/^.*\/s\//, "").replace(/\s+/, "-");
    if (raw) location.href = `/s/${encodeURIComponent(raw).replace(/%2D/gi, "-")}`;
  };
  return (
    <form className={compact ? "flex gap-1.5" : "mx-auto flex max-w-sm gap-2 pb-8"} onSubmit={(e) => (e.preventDefault(), go())}>
      <Input ctl={compact ? "sm" : "md"} className={compact ? "w-44" : ""} placeholder="输入取件码领取分享" value={v} onChange={(e) => setV(e.target.value)} aria-label="取件码" />
      <Button type="submit" size={compact ? "sm" : "md"}><KeyRound className="size-4" /> 领取</Button>
    </form>
  );
}

/** Visitor page for `/s/<code>[-<pin>][?pin=]`. */
export function SharePublicPage() {
  const raw = decodeURIComponent(location.pathname.replace(/^\/s\//, "").replace(/\/$/, ""));
  const qpin = new URLSearchParams(location.search).get("pin") ?? "";
  const code = raw.split("-")[0];
  const [state, setState] = useState<"loading" | "pin" | "error" | "open">("loading");
  const [err, setErr] = useState("");
  const [needCaptcha, setNeedCaptcha] = useState(false);
  const [captcha, setCaptcha] = useState<{ id: string; svg: string } | null>(null);
  const [pin, setPin] = useState("");
  const [answer, setAnswer] = useState("");
  const [share, setShare] = useState<Opened | null>(null);
  const [dir, setDir] = useState("/");
  const [list, setList] = useState<Item[] | null>(null);
  const [zipping, setZipping] = useState(false);
  const fileInput = useRef<HTMLInputElement>(null);

  const open = async (p?: string) => {
    const q = new URLSearchParams();
    if (p) q.set("pin", p);
    if (captcha) (q.set("captcha_id", captcha.id), q.set("captcha", answer));
    const r = await getJson(`/api/s/${encodeURIComponent(p ? code : raw)}?${q}`);
    if (r.ok) {
      setShare(r.body);
      setList(r.body.items);
      setState("open");
      // drop room: go straight into the room folder
      if (r.body.kind === "room" && r.body.items[0]?.is_dir) {
        const d = r.body.items[0].path;
        const l = await getJson(`/api/s/${code}/list?${new URLSearchParams({ path: d, t: r.body.token })}`);
        if (l.ok) (setDir(d), setList(l.body.items));
      }
      return;
    }
    if (r.body.need_pin) {
      setState("pin");
      if (r.body.error === "wrong pin") setErr("提取码错误");
      else if (r.body.error === "captcha required") setErr("请输入验证码");
      else setErr("");
      setNeedCaptcha(!!r.body.need_captcha);
      if (r.body.need_captcha) loadCaptcha();
      return;
    }
    setState("error");
    setErr(r.body.need_login ? "该分享需要登录后访问" : r.status === 410 ? "分享已过期或已失效" : r.status === 429 ? "尝试次数过多，请稍后再试" : r.body.error ?? `错误 ${r.status}`);
  };
  const loadCaptcha = async () => {
    const r = await getJson("/api/s/captcha");
    setCaptcha(r.body);
    setAnswer("");
  };
  useEffect(() => void open(qpin || undefined), []); // eslint-disable-line react-hooks/exhaustive-deps

  const browse = async (d: string) => {
    if (!share) return;
    setDir(d);
    if (d === "/") return setList(share.items);
    const r = await getJson(`/api/s/${code}/list?${new URLSearchParams({ path: d, t: share.token })}`);
    if (r.ok) setList(r.body.items);
    else toast.err(r.body.error ?? "加载失败");
  };
  const authParam = (): Record<string, string> => {
    const t = tokens.get();
    return t ? { access_token: t.access_token } : {};
  };
  const url = (i: Item, inline: boolean) =>
    `/api/s/${code}/download?${new URLSearchParams({ path: i.path, t: share!.token, ...authParam(), ...(inline ? { inline: "true" } : {}) })}`;
  const zipAllUrl = (check = false) =>
    `/api/s/${code}/zip?${new URLSearchParams({
      t: share!.token,
      name: share!.name,
      ...(check ? { check: "true" } : {}),
      ...authParam(),
    })}`;
  const downloadAll = async () => {
    if (!share || zipping) return;
    if (share.downloads_left === 0) {
      toast.err("剩余下载次数已用尽");
      return;
    }
    setZipping(true);
    try {
      const chk = await getJson(zipAllUrl(true));
      if (!chk.ok) {
        toast.err(zipErrorText(chk.status, chk.body));
        if (chk.status === 410 && String(chk.body?.error ?? "").toLowerCase().includes("download limit")) {
          setShare((prev) => (prev ? { ...prev, downloads_left: 0 } : prev));
        }
        return;
      }
      const missing = typeof chk.body?.missing === "number" ? chk.body.missing : 0;
      if (missing > 0) {
        toast.info(`有 ${missing} 项文件已不存在，已跳过并打包其余文件`);
      }
      const a = document.createElement("a");
      a.href = zipAllUrl(false);
      a.download = "";
      document.body.appendChild(a);
      a.click();
      a.remove();
      if (share.downloads_left !== null) {
        setShare((prev) =>
          prev && prev.downloads_left !== null
            ? { ...prev, downloads_left: Math.max(0, prev.downloads_left - 1) }
            : prev,
        );
      }
    } catch {
      toast.err("网络异常，暂时无法打包下载");
    } finally {
      setZipping(false);
    }
  };
  const direct = async (i: Item) => {
    const r = await getJson(`/api/s/${code}/direct?${new URLSearchParams({ path: i.path, t: share!.token })}`);
    if (r.ok) (copy(abs(r.body.url)), toast.ok("直链已复制"));
    else toast.err(r.body.error ?? "失败");
  };
  const upload = async (files: FileList) => {
    for (const f of Array.from(files)) {
      const target = dir === "/" ? f.name : `${dir}/${f.name}`;
      const r = await fetch(`/api/s/${code}/upload?${new URLSearchParams({ path: target, t: share!.token })}`, { method: "PUT", headers: headers(), body: f });
      if (r.ok) toast.ok(`已上传 ${f.name}`);
      else toast.err(`${f.name}: ${(await r.json().catch(() => ({}))).error ?? r.status}`);
    }
    browse(dir === "/" ? `/${share!.items[0]?.name}` : dir);
  };
  const room = share?.kind === "room";
  const canDl = share ? share.perm !== "preview" && share.allow_download !== false : false;
  const canZipAll = Boolean(
    share &&
      canDl &&
      (share.items.length > 1 || share.items.some((i) => i.is_dir)),
  );
  const roomDir = room && share ? share.items[0]?.path : null;

  return (
    <div className="mx-auto max-w-3xl space-y-4 p-4 sm:p-8">
      <h1 className="text-lg font-semibold"><a href="/">DriveHub</a> · {room ? "快传房间" : "分享"}</h1>
      {state === "loading" && <SkWrap label="正在打开分享" className="mx-auto max-w-3xl space-y-3 rounded-2xl border border-line bg-panel p-5"><Sk className="h-5 w-1/3 rounded" /><Sk className="h-3 w-1/2 rounded" /><SkFileRows rows={4} /></SkWrap>}
      {state === "error" && <Empty title={err}><a className="text-accent underline" href="/">返回首页</a></Empty>}
      {state === "pin" && (
        <Card title="请输入提取码">
          <form className="space-y-3" onSubmit={(e) => (e.preventDefault(), open(pin))}>
            <Input autoFocus placeholder="提取码" value={pin} onChange={(e) => setPin(e.target.value)} aria-label="提取码" />
            {needCaptcha && captcha && (
              <div className="flex items-center gap-2">
                <button type="button" title="换一张" onClick={loadCaptcha} dangerouslySetInnerHTML={{ __html: captcha.svg }} />
                <Input placeholder="验证码答案" value={answer} onChange={(e) => setAnswer(e.target.value)} aria-label="验证码" />
              </div>
            )}
            {err && <p className="text-[13px] text-danger">{err}</p>}
            <Button variant="primary" type="submit">提取文件</Button>
          </form>
        </Card>
      )}
      {state === "open" && share && (
        <Card
          title={<span>{share.name} <span className="text-xs font-normal text-muted">来自 {share.owner} · {room ? [share.allow_upload ? "可上传" : null, share.allow_download !== false ? "可下载" : "不可下载", share.uploads_left != null ? `剩余 ${share.uploads_left} 个文件` : null, share.bytes_left != null ? `剩余 ${fmtSize(share.bytes_left)}` : null].filter(Boolean).join(" · ") : PERM_NAMES[share.perm]}{share.expires_at ? ` · ${fmtTime(share.expires_at)} 到期` : ""}</span></span>}
          actions={
            (canZipAll || share.perm === "upload") && (
              <>
                {canZipAll && (
                  <Button
                    size="sm"
                    variant="primary"
                    data-share-download-all=""
                    disabled={zipping || share.downloads_left === 0}
                    onClick={() => void downloadAll()}
                  >
                    <FileArchive className="size-4" aria-hidden="true" /> {zipping ? "检查中…" : "全部下载"}
                  </Button>
                )}
                {share.perm === "upload" && (
                  <>
                    <Button size="sm" onClick={() => fileInput.current?.click()}><Upload className="size-4" /> 上传文件</Button>
                    <input ref={fileInput} type="file" multiple hidden onChange={(e) => e.target.files && upload(e.target.files).catch((x) => toast.err(errMsg(x)))} />
                  </>
                )}
              </>
            )
          }
        >
          {dir !== "/" && dir !== roomDir && (
            <button className="mb-2 text-[13px] text-accent underline" onClick={() => browse(dir.split("/").slice(0, -1).join("/") || "/")}>← 返回上级 ({dir})</button>
          )}
          {!list ? <SkFileRows rows={5} /> : list.length === 0 ? <Empty title="空文件夹" /> : (
            <ul className="divide-y divide-line text-[13px]">
              {list.map((i) => (
                <li key={i.path} className="group flex items-center gap-2.5 py-2">
                  <FileIcon name={i.name} isDir={i.is_dir} className="size-5" />
                  {i.is_dir ? <button className="flex-1 truncate text-left hover:underline" onClick={() => browse(i.path)}>{i.name}</button> : <span className="flex-1 truncate">{i.name}</span>}
                  <span className="text-xs text-muted tabular-nums">{i.is_dir ? "" : fmtSize(i.size)}</span>
                  {!i.is_dir && (
                    <>
                      {share.allow_download !== false && <a className="p-1" title="预览" href={url(i, true)} target="_blank" rel="noreferrer"><Eye className="size-4" /></a>}
                      {canDl && <a className="p-1" title="下载" href={url(i, false)}><Download className="size-4" /></a>}
                      {canDl && <button className="p-1" title="复制直链" onClick={() => direct(i)}><Link2 className="size-4" /></button>}
                    </>
                  )}
                </li>
              ))}
            </ul>
          )}
          {(share.downloads_left !== null || share.visits_left !== null) && (
            <p className="mt-3 text-xs text-muted">{share.visits_left !== null && `剩余访问 ${share.visits_left} 次 `}{share.downloads_left !== null && `剩余下载 ${share.downloads_left} 次`}</p>
          )}
        </Card>
      )}
    </div>
  );
}
