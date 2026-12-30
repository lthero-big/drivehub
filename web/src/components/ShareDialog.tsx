// Unified Share dialog used across all entry points (list/grid/gallery context menu,
// bottom selection toolbar, file open tabs, and the drag-in Share Folder).
import { useEffect, useMemo, useRef, useState } from "react";
import { AlertTriangle, Check, ChevronDown, ChevronRight, Copy, Link2, Mail, RotateCcw, Trash2, X } from "lucide-react";
import { call, type FsItem } from "../lib/api";
import { findDuplicateNames, formatDuplicateNamesMessage } from "../lib/shareFolder";
import { abs, copy, PERM_NAMES, qrDataUrl, type Share } from "../lib/shares";
import { cx, errMsg, fmtSize, fmtTime } from "../lib/util";
import { Badge, Button, confirmDlg, Input, Modal, Switch, toast } from "../ui/ui";
import { FileIcon, FolderIcon } from "./FileIcon";

type PermVal = "preview" | "download" | "upload";
type ExpiryPreset = "1" | "7" | "30" | "forever";
type PinMode = "none" | "random" | "custom";

function SegRow<T extends string>({
  label,
  value,
  options,
  onChange,
}: {
  label: string;
  value: T | null;
  options: { value: T; label: string; title?: string }[];
  onChange: (v: T) => void;
}) {
  const refs = useRef<(HTMLButtonElement | null)[]>([]);
  const activeIdx = options.findIndex((o) => o.value === value);

  const onKeyDown = (e: React.KeyboardEvent) => {
    const n = options.length;
    if (n <= 1) return;
    let next = -1;
    const cur = activeIdx >= 0 ? activeIdx : 0;
    if (e.key === "ArrowRight" || e.key === "ArrowDown") next = (cur + 1) % n;
    else if (e.key === "ArrowLeft" || e.key === "ArrowUp") next = (cur + n - 1) % n;
    else if (e.key === "Home") next = 0;
    else if (e.key === "End") next = n - 1;
    if (next < 0) return;
    e.preventDefault();
    onChange(options[next].value);
    refs.current[next]?.focus();
  };

  return (
    <div
      role="radiogroup"
      aria-label={label}
      onKeyDown={onKeyDown}
      className="inline-flex max-w-full flex-wrap items-center gap-0.5 rounded-xl border border-line bg-panel-2 p-0.5"
    >
      {options.map((opt, idx) => {
        const active = opt.value === value;
        const focusable = active || (activeIdx < 0 && idx === 0);
        return (
          <button
            key={opt.value}
            ref={(el) => void (refs.current[idx] = el)}
            type="button"
            role="radio"
            aria-checked={active}
            tabIndex={focusable ? 0 : -1}
            title={opt.title}
            onClick={() => onChange(opt.value)}
            className={cx(
              "h-7 rounded-[9px] px-2.5 text-[13px] whitespace-nowrap transition-[background-color,color] duration-150 outline-none focus-visible:ring-2 focus-visible:ring-accent/50",
              active
                ? "bg-surface-1 font-medium text-fg shadow-elev-1"
                : "text-fg-3 hover:text-fg",
            )}
          >
            {opt.label}
          </button>
        );
      })}
    </div>
  );
}

/** Unified create-share dialog (single file, folder, or multi-select / share folder). */
export function ShareDialog({
  items,
  onClose,
  onRemoveItem,
}: {
  items: FsItem[];
  onClose: () => void;
  onRemoveItem?: (path: string) => void;
}) {
  const open = items.length > 0;
  const [localRemoved, setLocalRemoved] = useState<Set<string>>(new Set());
  const [itemsExpanded, setItemsExpanded] = useState(false);

  const [perm, setPerm] = useState<PermVal>("download");
  const [expiry, setExpiry] = useState<ExpiryPreset>("7");
  const [customDays, setCustomDays] = useState("");
  const [pinMode, setPinMode] = useState<PinMode>("random");
  const [pin, setPin] = useState("");
  const [moreOpen, setMoreOpen] = useState(false);
  const [visits, setVisits] = useState("");
  const [downloads, setDownloads] = useState("");
  const [login, setLogin] = useState(false);

  const [busy, setBusy] = useState(false);
  const [revoking, setRevoking] = useState(false);
  const [res, setRes] = useState<Share | null>(null);
  const [revoked, setRevoked] = useState(false);
  const [qr, setQr] = useState("");
  const [copiedPrimary, setCopiedPrimary] = useState(false);
  const [extraOpen, setExtraOpen] = useState(false);
  const copyPrimaryRef = useRef<HTMLButtonElement>(null);

  const activeItems = useMemo(
    () => (onRemoveItem ? items : items.filter((i) => !localRemoved.has(i.path))),
    [items, onRemoveItem, localRemoved],
  );

  const canUpload = activeItems.length === 1 && activeItems[0].is_dir;
  const duplicates = useMemo(() => findDuplicateNames(activeItems), [activeItems]);
  const duplicateMsg = useMemo(() => formatDuplicateNamesMessage(duplicates), [duplicates]);
  const duplicateNameSet = useMemo(() => new Set(duplicates.map((d) => d.name)), [duplicates]);

  const pinTrimmed = pin.trim();
  const customPinInvalid =
    pinMode === "custom" &&
    (pinTrimmed.length < 3 || pinTrimmed.length > 16 || !/^[a-zA-Z0-9]+$/.test(pinTrimmed));

  useEffect(() => {
    if (!canUpload && perm === "upload") setPerm("download");
  }, [canUpload, perm]);

  // Reset form/result cleanly each time the dialog opens/closes
  useEffect(() => {
    if (!open) {
      setRes(null);
      setRevoked(false);
      setQr("");
      setExtraOpen(false);
      setCopiedPrimary(false);
      setMoreOpen(false);
      setItemsExpanded(false);
      setLocalRemoved(new Set());
      setPerm("download");
      setExpiry("7");
      setCustomDays("");
      setPinMode("random");
      setPin("");
      setVisits("");
      setDownloads("");
      setLogin(false);
    }
  }, [open]);

  // Move keyboard focus to primary copy CTA right after share creation
  useEffect(() => {
    if (!res || revoked) return;
    const t = window.setTimeout(() => copyPrimaryRef.current?.focus(), 0);
    return () => window.clearTimeout(t);
  }, [res, revoked]);

  const handleRemoveItem = (path: string) => {
    if (onRemoveItem) {
      onRemoveItem(path);
      return;
    }
    const next = new Set(localRemoved);
    next.add(path);
    if (items.filter((i) => !next.has(i.path)).length === 0) {
      onClose();
    } else {
      setLocalRemoved(next);
    }
  };

  const resolvedDays = (): number | undefined => {
    const custom = Number(customDays.trim());
    if (customDays.trim() !== "" && Number.isFinite(custom) && custom > 0) {
      return Math.floor(custom);
    }
    if (expiry === "forever") return undefined;
    return Number(expiry);
  };

  const moreLimitCount = [
    customDays.trim() !== "",
    visits.trim() !== "" && Number(visits) > 0,
    downloads.trim() !== "" && Number(downloads) > 0,
    login,
  ].filter(Boolean).length;

  const create = async (e?: React.FormEvent) => {
    e?.preventDefault();
    if (busy || activeItems.length === 0 || duplicates.length > 0) return;
    if (pinMode === "custom" && customPinInvalid) {
      toast.err("自定义提取码需为 3–16 位字母或数字");
      return;
    }
    setBusy(true);
    try {
      const s = await call<Share>("POST", "/api/shares", {
        paths: activeItems.map((i) => i.path),
        perm,
        days: resolvedDays(),
        max_visits: Number(visits) > 0 ? Number(visits) : undefined,
        max_downloads: Number(downloads) > 0 ? Number(downloads) : undefined,
        random_pin: pinMode === "random",
        pin: pinMode === "custom" ? pinTrimmed : undefined,
        require_login: login,
      });
      const fullLink = abs(s.url_with_pin ?? s.url);
      setRes(s);
      setRevoked(false);
      setExtraOpen(false);
      setQr(await qrDataUrl(fullLink).catch(() => ""));
    } catch (err) {
      toast.err(errMsg(err));
    } finally {
      setBusy(false);
    }
  };

  const handleRevoke = async () => {
    if (!res || revoking || revoked) return;
    const yes = await confirmDlg("确定撤销此分享？", {
      label: "撤销后，原分享链接和直链将立即失效，访客无法继续打开。",
      confirm: "确认撤销",
      danger: true,
    });
    if (!yes) return;
    setRevoking(true);
    try {
      await call("POST", `/api/shares/${res.id}/revoke`);
      setRevoked(true);
      setExtraOpen(false);
      toast.ok("分享已撤销，链接已失效");
    } catch (err) {
      toast.err(errMsg(err));
    } finally {
      setRevoking(false);
    }
  };

  const link = res ? abs(res.url_with_pin ?? res.url) : "";
  const copyPrimary = async () => {
    if (!link) return;
    const ok = await copyText(link, res?.pin ? "链接（已含提取码）已复制" : "链接已复制");
    if (ok) {
      setCopiedPrimary(true);
      window.setTimeout(() => setCopiedPrimary(false), 1800);
    }
  };

  const permOptions: { value: PermVal; label: string; title?: string }[] = [
    { value: "preview", label: "仅预览" },
    { value: "download", label: "可下载" },
    ...(canUpload ? [{ value: "upload" as const, label: "可上传", title: "可上传（收集文件）" }] : []),
  ];

  const expiryOptions: { value: ExpiryPreset; label: string }[] = [
    { value: "1", label: "1 天" },
    { value: "7", label: "7 天" },
    { value: "30", label: "30 天" },
    { value: "forever", label: "永久" },
  ];

  const pinOptions: { value: PinMode; label: string }[] = [
    { value: "none", label: "不用" },
    { value: "random", label: "随机" },
    { value: "custom", label: "自定义" },
  ];

  const title = revoked
    ? "分享已撤销"
    : res
      ? "分享已创建"
      : activeItems.length === 1
        ? "创建分享"
        : `分享 ${activeItems.length} 项`;

  const limitSummary = res
    ? [
        res.max_visits ? `最多访问 ${res.max_visits} 次` : null,
        res.max_downloads ? `最多下载 ${res.max_downloads} 次` : null,
        res.require_login ? "需要登录" : null,
      ].filter(Boolean)
    : [];

  return (
    <Modal
      open={open}
      onClose={onClose}
      title={title}
      footer={
        revoked ? (
          <div className="flex w-full items-center justify-between gap-2">
            <Button
              type="button"
              variant="outline"
              onClick={() => {
                setRes(null);
                setRevoked(false);
                setQr("");
              }}
            >
              <RotateCcw className="size-4" aria-hidden="true" />
              重新创建
            </Button>
            <Button type="button" variant="primary" data-share-done="" onClick={onClose}>
              完成
            </Button>
          </div>
        ) : res ? (
          <div className="flex w-full items-center justify-between gap-2">
            <Button
              type="button"
              variant="ghost"
              data-share-revoke=""
              disabled={revoking}
              onClick={() => void handleRevoke()}
              className="text-danger hover:bg-danger/10"
            >
              <Trash2 className="size-4" aria-hidden="true" />
              {revoking ? "正在撤销…" : "撤销分享"}
            </Button>
            <Button type="button" variant="primary" data-share-done="" onClick={onClose}>
              完成
            </Button>
          </div>
        ) : (
          <>
            <Button type="button" variant="ghost" onClick={onClose}>
              取消
            </Button>
            <Button
              type="submit"
              form="dh-share-create-form"
              variant="primary"
              data-share-submit=""
              loading={busy}
              disabled={activeItems.length === 0 || duplicates.length > 0 || customPinInvalid}
            >
              创建分享
            </Button>
          </>
        )
      }
    >
      {!res ? (
        <form id="dh-share-create-form" onSubmit={(e) => void create(e)} className="space-y-3.5" data-share-form="">
          {/* Row 1: Shared files */}
          <div className="space-y-2 border-b border-line-1 pb-3">
            <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1.5">
              <span className="shrink-0 text-[13px] font-medium text-fg-3">所分享的文件</span>
              {activeItems.length === 1 ? (
                <div className="flex min-w-0 max-w-full items-center gap-2 sm:max-w-[68%]">
                  {activeItems[0].is_dir ? (
                    <FolderIcon size={18} className="shrink-0" />
                  ) : (
                    <FileIcon name={activeItems[0].name} isDir={false} className="size-4 shrink-0" />
                  )}
                  <span className="truncate text-[13px] font-medium text-fg" title={activeItems[0].path}>
                    {activeItems[0].name}
                  </span>
                  {!activeItems[0].is_dir && (
                    <span className="shrink-0 text-xs text-fg-4 tabular-nums">
                      {fmtSize(activeItems[0].size)}
                    </span>
                  )}
                </div>
              ) : (
                <button
                  type="button"
                  data-share-items-toggle=""
                  aria-expanded={itemsExpanded || duplicates.length > 0}
                  onClick={() => setItemsExpanded((v) => !v)}
                  className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-[13px] font-medium text-fg hover:bg-hover"
                >
                  <span className="tabular-nums">已选 {activeItems.length} 项</span>
                  {itemsExpanded || duplicates.length > 0 ? (
                    <ChevronDown className="size-3.5 text-fg-3" aria-hidden="true" />
                  ) : (
                    <ChevronRight className="size-3.5 text-fg-3" aria-hidden="true" />
                  )}
                </button>
              )}
            </div>

            {duplicates.length > 0 && (
              <div
                role="alert"
                data-share-dup-error=""
                className="flex items-start gap-2 rounded-xl border border-danger/30 bg-danger/10 px-3 py-2 text-xs leading-relaxed text-danger"
              >
                <AlertTriangle className="mt-0.5 size-4 shrink-0" aria-hidden="true" />
                <span>{duplicateMsg}</span>
              </div>
            )}

            {activeItems.length > 1 && (itemsExpanded || duplicates.length > 0) && (
              <ul
                data-share-items-list=""
                className="scroll-thin max-h-36 space-y-0.5 overflow-y-auto rounded-xl border border-line-1 bg-panel-2/60 p-1.5"
              >
                {activeItems.map((it) => {
                  const isDup = duplicateNameSet.has(it.name);
                  return (
                    <li
                      key={it.path}
                      className={cx(
                        "flex items-center gap-2 rounded-lg px-2 py-1 text-xs",
                        isDup && "bg-danger/8",
                      )}
                    >
                      {it.is_dir ? (
                        <FolderIcon size={16} className="shrink-0" />
                      ) : (
                        <FileIcon name={it.name} isDir={false} className="size-4 shrink-0" />
                      )}
                      <div className="min-w-0 flex-1">
                        <p className={cx("truncate", isDup ? "font-medium text-danger" : "text-fg")}>
                          {it.name}
                        </p>
                        <p className="truncate text-[11px] text-fg-4" title={it.path}>
                          {it.path}
                        </p>
                      </div>
                      <button
                        type="button"
                        aria-label={`移除 ${it.name}`}
                        onClick={() => handleRemoveItem(it.path)}
                        className="grid size-6 shrink-0 place-items-center rounded-md text-fg-4 hover:bg-panel hover:text-fg"
                      >
                        <X className="size-3.5" aria-hidden="true" />
                      </button>
                    </li>
                  );
                })}
              </ul>
            )}
          </div>

          {/* Row 2: Permission */}
          <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-2">
            <span className="shrink-0 text-[13px] font-medium text-fg-3">对方可以</span>
            <SegRow label="对方可以" value={perm} options={permOptions} onChange={setPerm} />
          </div>

          {/* Row 3: Expiry */}
          <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-2">
            <span className="shrink-0 text-[13px] font-medium text-fg-3">
              有效期
              {customDays.trim() !== "" && Number(customDays) > 0 && (
                <span className="ml-1.5 text-xs font-normal text-accent tabular-nums">
                  （自定义 {Math.floor(Number(customDays))} 天）
                </span>
              )}
            </span>
            <SegRow
              label="有效期"
              value={customDays.trim() !== "" && Number(customDays) > 0 ? null : expiry}
              options={expiryOptions}
              onChange={(v) => {
                setCustomDays("");
                setExpiry(v);
              }}
            />
          </div>

          {/* Row 4: PIN */}
          <div className="space-y-2">
            <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-2">
              <span className="shrink-0 text-[13px] font-medium text-fg-3">提取码</span>
              <SegRow label="提取码" value={pinMode} options={pinOptions} onChange={setPinMode} />
            </div>
            {pinMode === "custom" && (
              <div className="space-y-1">
                <Input
                  ctl="sm"
                  aria-label="自定义提取码"
                  placeholder="输入 3–16 位字母或数字"
                  maxLength={16}
                  value={pin}
                  onChange={(e) => setPin(e.target.value)}
                />
                {pin.length > 0 && customPinInvalid && (
                  <p className="text-xs text-danger">需为 3–16 位英文字母或数字</p>
                )}
              </div>
            )}
          </div>

          {/* Collapsible More Limits */}
          <div className="border-t border-line-1 pt-2.5">
            <button
              type="button"
              data-share-more-limits=""
              aria-expanded={moreOpen}
              onClick={() => setMoreOpen((v) => !v)}
              className="flex w-full items-center justify-between rounded-xl px-1.5 py-1.5 text-[13px] font-medium text-fg-3 hover:bg-hover hover:text-fg"
            >
              <span className="flex items-center gap-1.5">
                {moreOpen ? (
                  <ChevronDown className="size-4" aria-hidden="true" />
                ) : (
                  <ChevronRight className="size-4" aria-hidden="true" />
                )}
                更多限制
              </span>
              {moreLimitCount > 0 && (
                <Badge tone="accent">已设 {moreLimitCount} 项</Badge>
              )}
            </button>

            {moreOpen && (
              <div className="mt-2 space-y-3 rounded-xl border border-line-1 bg-panel-2/60 p-3">
                <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-3">
                  <label className="block space-y-1">
                    <span className="block text-xs text-fg-3">自定义天数</span>
                    <Input
                      ctl="sm"
                      type="number"
                      min={1}
                      placeholder="按上方预设"
                      aria-label="自定义有效天数"
                      value={customDays}
                      onChange={(e) => setCustomDays(e.target.value)}
                    />
                  </label>
                  <label className="block space-y-1">
                    <span className="block text-xs text-fg-3">访问次数上限</span>
                    <Input
                      ctl="sm"
                      type="number"
                      min={1}
                      placeholder="不限"
                      aria-label="访问次数上限"
                      value={visits}
                      onChange={(e) => setVisits(e.target.value)}
                    />
                  </label>
                  <label className="block space-y-1">
                    <span className="block text-xs text-fg-3">下载次数上限</span>
                    <Input
                      ctl="sm"
                      type="number"
                      min={1}
                      placeholder="不限"
                      aria-label="下载次数上限"
                      value={downloads}
                      onChange={(e) => setDownloads(e.target.value)}
                    />
                  </label>
                </div>
                <Switch
                  checked={login}
                  onChange={setLogin}
                  label="需要登录才能访问"
                  hint="开启后，对方必须登录本站账号才能打开分享"
                />
              </div>
            )}
          </div>
        </form>
      ) : revoked ? (
        <div data-share-revoked="" className="space-y-2 rounded-2xl border border-line bg-panel-2/70 p-4 text-center">
          <Badge tone="danger">已撤销</Badge>
          <p className="text-sm font-medium text-fg">{res.name}</p>
          <p className="text-xs leading-relaxed text-fg-3">
            该分享已撤销，原分享链接和直链均已立即失效。如需重新分享，可点击左下角「重新创建」。
          </p>
        </div>
      ) : (
        <div className="share-result min-w-0 space-y-4 text-[13px]" data-share-created="">
          {/* Top summary: QR on left, name / PIN / expiry on right */}
          <div className="flex flex-col items-center gap-4 rounded-2xl border border-line-1 bg-panel-2/60 p-3.5 sm:flex-row sm:items-start">
            {qr ? (
              <img
                data-share-qr=""
                src={qr}
                alt="分享二维码"
                className="size-32 shrink-0 rounded-xl border border-line bg-white p-1.5"
              />
            ) : (
              <div className="grid size-32 shrink-0 place-items-center rounded-xl border border-line bg-panel text-xs text-fg-4">
                二维码
              </div>
            )}
            <div className="min-w-0 w-full flex-1 space-y-2">
              <div className="flex flex-wrap items-center gap-1.5">
                <p className="min-w-0 break-words text-[15px] font-semibold leading-snug text-fg">
                  {res.name}
                </p>
                <Badge tone="accent">{PERM_NAMES[res.perm] ?? res.perm}</Badge>
              </div>
              <dl className="space-y-1.5 text-xs">
                <div className="flex items-baseline justify-between gap-3">
                  <dt className="shrink-0 text-fg-3">提取码</dt>
                  <dd className="min-w-0 truncate font-mono font-semibold text-fg" data-share-pin="">
                    {res.pin ?? "未设置"}
                  </dd>
                </div>
                <div className="flex items-baseline justify-between gap-3">
                  <dt className="shrink-0 text-fg-3">到期时间</dt>
                  <dd className="min-w-0 truncate text-fg tabular-nums">
                    {res.expires_at ? fmtTime(res.expires_at) : "永久有效"}
                  </dd>
                </div>
                {limitSummary.length > 0 && (
                  <div className="flex items-baseline justify-between gap-3">
                    <dt className="shrink-0 text-fg-3">访问限制</dt>
                    <dd className="min-w-0 text-right text-fg-2">{limitSummary.join(" · ")}</dd>
                  </div>
                )}
              </dl>
            </div>
          </div>

          {/* Primary link + single prominent copy CTA */}
          <div className="space-y-2">
            <Input
              readOnly
              value={link}
              aria-label="分享链接"
              className="font-mono text-xs"
              onFocus={(e) => e.currentTarget.select()}
            />
            <Button
              ref={copyPrimaryRef}
              type="button"
              variant="primary"
              data-share-copy-primary=""
              className="w-full"
              onClick={() => void copyPrimary()}
            >
              {copiedPrimary ? (
                <Check className="size-4" aria-hidden="true" />
              ) : (
                <Copy className="size-4" aria-hidden="true" />
              )}
              {res.pin
                ? copiedPrimary
                  ? "已复制链接（已含提取码）"
                  : "复制链接（已含提取码）"
                : copiedPrimary
                  ? "已复制链接"
                  : "复制链接"}
            </Button>
          </div>

          {/* Collapsible extras: direct link, pickup code, email */}
          <div className="border-t border-line-1 pt-2">
            <button
              type="button"
              data-share-more-ways=""
              aria-expanded={extraOpen}
              onClick={() => setExtraOpen((v) => !v)}
              className="flex w-full items-center justify-between rounded-xl px-1.5 py-1.5 text-xs font-medium text-fg-3 hover:bg-hover hover:text-fg"
            >
              <span className="flex items-center gap-1.5">
                {extraOpen ? (
                  <ChevronDown className="size-3.5" aria-hidden="true" />
                ) : (
                  <ChevronRight className="size-3.5" aria-hidden="true" />
                )}
                更多方式（{res.direct_url ? "直链、" : ""}取件码、邮件）
              </span>
            </button>
            {extraOpen && (
              <div className="mt-2 space-y-2.5 rounded-xl border border-line-1 bg-panel-2/60 p-3">
                {res.direct_url && <CopyRow label="直链" value={abs(res.direct_url)} />}
                <CopyRow label="取件码" value={res.pickup_code} />
                <div className="pt-0.5">
                  <a
                    href={`mailto:?subject=${encodeURIComponent(`文件分享：${res.name}`)}&body=${encodeURIComponent(
                      res.pin ? `${link}\n提取码：${res.pin}` : link,
                    )}`}
                    className="btn-key inline-flex h-8 items-center gap-1.5 rounded-lg border border-line bg-panel px-3 text-xs font-medium text-fg hover:bg-hover"
                  >
                    <Mail className="size-3.5" aria-hidden="true" />
                    通过邮件分享
                  </a>
                </div>
              </div>
            )}
          </div>
        </div>
      )}
    </Modal>
  );
}

async function copyText(v: string, msg = "已复制") {
  try {
    await copy(v);
    toast.ok(msg);
    return true;
  } catch {
    toast.err("复制失败，请手动选择复制");
    return false;
  }
}

/** Read-only link + one-click copy button (used for share, pickup code, and direct links). */
export function CopyRow({ label, value }: { label: string; value: string }) {
  const [done, setDone] = useState(false);
  return (
    <div className="min-w-0">
      <p className="mb-1 flex items-center gap-1 text-[12px] text-muted">
        <Link2 className="size-3" aria-hidden="true" />
        {label}
      </p>
      <div className="flex min-w-0 gap-2">
        <Input
          readOnly
          ctl="sm"
          value={value}
          aria-label={label}
          className="min-w-0 flex-1 font-mono text-[12px]"
          onFocus={(e) => e.currentTarget.select()}
        />
        <Button
          type="button"
          size="sm"
          aria-label={`复制${label}`}
          data-copy={label}
          onClick={async () => {
            if (await copyText(value, `${label}已复制`)) {
              setDone(true);
              window.setTimeout(() => setDone(false), 1600);
            }
          }}
        >
          {done ? <Check className="size-3.5 text-ok" /> : <Copy className="size-3.5" />}
          {done ? "已复制" : "复制"}
        </Button>
      </div>
    </div>
  );
}
