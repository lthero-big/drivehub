import { OtpField, type OtpStatus } from "../ui/r5";
import { prefs, usePrefs } from "../lib/prefs";
import { useCallback, useEffect, useState, type ReactNode } from "react";
import { AlertTriangle, Copy, HardDrive, KeyRound, LogOut, Monitor, Plus, RefreshCw, ShieldCheck, SlidersHorizontal, Trash2, User as UserIcon, Users as UsersIcon } from "lucide-react";
import { ApiError, call, tokens, totpApi, type Schemas } from "../lib/api";
import { useApp } from "../lib/app";
import { go } from "../lib/router";
import { cx, errMsg, fmtSize, fmtTime } from "../lib/util";
import { BentoFocusGrid, type BentoFocusTile } from "../components/BentoFocusGrid";
import { OAuthAccounts } from "../components/OAuthAccounts";
import { AppearancePanel } from "../components/SkinSwitcher";
import {
  buildTotpVerifyBody,
  isVerifyFactorReady,
  RecoveryCodesModal,
  TotpSecondFactorField,
  type VerifyFactorMode,
} from "../components/TotpRecovery";
import { SKINS, useSkin } from "../lib/theme";
import { normalizePrefsSwitchStyle, PREFS_SWITCH_STYLE_STORAGE_KEY } from "../ui/kit-switch";
import { DisclosureRow, SectionPanel, SettingRow, SettingSwitch, StatusPill, type SettingSwitchStyle } from "../ui/settings-ui";
import { ConfirmButton, Badge, Button, Card, Field, IconButton, Input, PageHeader, Pager, Progress, Select, StatCard, toast, usePaged } from "../ui/ui";

type Tok = { id: number; name: string; prefix: string; created_at: number; last_used: number | null; expires_at: number | null };
type App = { id: number; name: string; created_at: number; last_used: number | null };
type Sess = { id: string; user_agent: string; ip: string; method: string; created_at: number; last_used: number; current: boolean };
type Ident = Schemas["LinkedIdentity"];

const copy = (s: string) => navigator.clipboard?.writeText(s).then(() => toast.ok("已复制"));

function Secret({ value }: { value: string }) {
  return (
    <div className="mt-2 flex items-center gap-2 rounded-lg border border-ok/30 bg-ok/8 p-2">
      <code className="min-w-0 flex-1 break-all text-xs">{value}</code>
      <IconButton label="复制" onClick={() => copy(value)}>
        <Copy className="size-4" />
      </IconButton>
    </div>
  );
}

type Tab = "profile" | "prefs" | "security" | "tokens" | "devices";

export function AccountPage({ tab }: { tab: string }) {
  const { me, status, reload } = useApp();
  const [toks, setToks] = useState<Tok[]>([]);
  const [apps, setApps] = useState<App[]>([]);
  const [sess, setSess] = useState<Sess[]>([]);
  const [ids, setIds] = useState<Ident[] | null>(null);
  const [secret, setSecret] = useState<{ kind: string; v: string } | null>(null);
  const [totp, setTotp] = useState<{ secret: string; otpauth_url: string; qr?: string } | null>(null);
  const [totpLoading, setTotpLoading] = useState(false);
  const [code, setCode] = useState("");
  const [otp, setOtp] = useState<OtpStatus>("idle");
  const [enableErr, setEnableErr] = useState<string | null>(null);
  const [recoveryModal, setRecoveryModal] = useState<{ codes: string[]; reason: "enable" | "regenerate" } | null>(null);

  const [regenOpen, setRegenOpen] = useState(false);
  const [regenMode, setRegenMode] = useState<VerifyFactorMode>("totp");
  const [regenCode, setRegenCode] = useState("");
  const [regenRecovery, setRegenRecovery] = useState("");
  const [regenOtp, setRegenOtp] = useState<OtpStatus>("idle");
  const [regenBusy, setRegenBusy] = useState(false);
  const [regenErr, setRegenErr] = useState<string | null>(null);

  const [disableMode, setDisableMode] = useState<VerifyFactorMode>("totp");
  const [disableCode, setDisableCode] = useState("");
  const [disableRecovery, setDisableRecovery] = useState("");
  const [disableOtp, setDisableOtp] = useState<OtpStatus>("idle");
  const [disableBusy, setDisableBusy] = useState(false);
  const [disableErr, setDisableErr] = useState<string | null>(null);

  const pf = usePrefs();
  const [skin] = useSkin();
  const skinLabel = SKINS.find((s) => s.id === skin)?.shortLabel ?? "暖纸";
  const [switchStyle, setSwitchStyle] = useState<SettingSwitchStyle>(() => {
    try {
      return normalizePrefsSwitchStyle(localStorage.getItem(PREFS_SWITCH_STYLE_STORAGE_KEY));
    } catch {
      return "default";
    }
  });
  const updateSwitchStyle = useCallback((next: SettingSwitchStyle) => {
    const normalized = normalizePrefsSwitchStyle(next);
    setSwitchStyle(normalized);
    try {
      localStorage.setItem(PREFS_SWITCH_STYLE_STORAGE_KEY, normalized);
    } catch {
      // ignore private browsing quota errors
    }
  }, []);
  useEffect(() => {
    const onStorage = (e: StorageEvent) => {
      if (e.key === PREFS_SWITCH_STYLE_STORAGE_KEY) {
        setSwitchStyle(normalizePrefsSwitchStyle(e.newValue));
      }
    };
    window.addEventListener("storage", onStorage);
    return () => window.removeEventListener("storage", onStorage);
  }, []);

  const formatTotpErr = (e: unknown, mode: VerifyFactorMode) => {
    const a = e as ApiError;
    if (a?.status === 429) return "尝试次数过多，请稍后再试";
    if (a?.message === "invalid code") {
      return mode === "recovery" ? "恢复码无效或已使用，请核对后重试" : "验证码不正确，请检查验证器 App";
    }
    return errMsg(e);
  };

  const enableTotp = async (overrideCode?: string) => {
    const submitCode = overrideCode ?? code;
    if (submitCode.length < 6 || otp === "checking") return;
    setEnableErr(null);
    setOtp("checking");
    try {
      const res = await totpApi.enable(submitCode);
      setOtp("ok");
      await new Promise((r) => setTimeout(r, 350));
      toast.ok("两步验证已开启，请妥善保存恢复码");
      setTotp(null);
      setCode("");
      setOtp("idle");
      setRecoveryModal({ codes: res.recovery_codes, reason: "enable" });
      await load();
      reload();
    } catch (e) {
      setOtp("wrong");
      const m = formatTotpErr(e, "totp");
      setEnableErr(m);
      toast.err(m);
    }
  };

  const regenerateCodes = async (overrideCode?: string) => {
    const submitCode = overrideCode ?? regenCode;
    if (regenBusy || !isVerifyFactorReady(regenMode, submitCode, regenRecovery)) return;
    setRegenErr(null);
    setRegenBusy(true);
    if (regenMode === "totp") setRegenOtp("checking");
    try {
      const res = await totpApi.regenerateRecoveryCodes(buildTotpVerifyBody(regenMode, submitCode, regenRecovery));
      if (regenMode === "totp") {
        setRegenOtp("ok");
        await new Promise((r) => setTimeout(r, 350));
      }
      toast.ok("已生成新的恢复码，旧恢复码已作废");
      setRegenOpen(false);
      setRegenCode("");
      setRegenRecovery("");
      setRegenOtp("idle");
      setRecoveryModal({ codes: res.recovery_codes, reason: "regenerate" });
      await load();
      reload();
    } catch (e) {
      if (regenMode === "totp") setRegenOtp("wrong");
      const m = formatTotpErr(e, regenMode);
      setRegenErr(m);
      toast.err(m);
    } finally {
      setRegenBusy(false);
    }
  };

  const disableTotp = async (overrideCode?: string) => {
    const submitCode = overrideCode ?? disableCode;
    if (disableBusy || !isVerifyFactorReady(disableMode, submitCode, disableRecovery)) return;
    setDisableErr(null);
    setDisableBusy(true);
    if (disableMode === "totp") setDisableOtp("checking");
    try {
      await totpApi.disable(buildTotpVerifyBody(disableMode, submitCode, disableRecovery));
      if (disableMode === "totp") {
        setDisableOtp("ok");
        await new Promise((r) => setTimeout(r, 350));
      }
      toast.ok("两步验证已关闭");
      setRegenOpen(false);
      setDisableCode("");
      setDisableRecovery("");
      setDisableOtp("idle");
      setDisableMode("totp");
      await load();
      reload();
    } catch (e) {
      if (disableMode === "totp") setDisableOtp("wrong");
      const m = formatTotpErr(e, disableMode);
      setDisableErr(m);
      toast.err(m);
    } finally {
      setDisableBusy(false);
    }
  };
  const [pw, setPw] = useState({ old: "", next: "" });
  const [tokName, setTokName] = useState("");
  const [tokDays, setTokDays] = useState("90");
  const load = useCallback(async () => {
    const [a, b, c, d] = await Promise.all([call("GET", "/api/auth/tokens"), call("GET", "/api/auth/app-passwords"), call("GET", "/api/auth/sessions"), call("GET", "/api/auth/identities").catch(() => [])]);
    setToks(a);
    setApps(b);
    setSess(c);
    setIds(d);
  }, []);
  const pt = usePaged(toks, 6);
  const pa = usePaged(apps, 6);
  const ps = usePaged(sess, 6);
  useEffect(() => {
    load().catch((e) => toast.err(errMsg(e)));
  }, [load]);
  if (!me) return null;
  const act = async (f: () => Promise<unknown>, okMsg?: string) => {
    try {
      await f();
      if (okMsg) toast.ok(okMsg);
      await load();
      reload();
    } catch (e) {
      toast.err(errMsg(e));
    }
  };
  const startTotp = async () => {
    setTotpLoading(true);
    try {
      const t = await totpApi.setup();
      const QR = await import("qrcode");
      const qr = await QR.toDataURL(t.otpauth_url, { margin: 1, width: 180 });
      setEnableErr(null);
      setCode("");
      setOtp("idle");
      setTotp({ ...t, qr });
    } finally {
      setTotpLoading(false);
    }
  };
  const recTotal = me.totp_recovery_codes_total ?? 0;
  const recRem = me.totp_recovery_codes_remaining ?? 0;
  const recLegacy = me.totp_enabled && recTotal === 0;
  const recExhausted = me.totp_enabled && recTotal > 0 && recRem === 0;
  const recLow = me.totp_enabled && recTotal > 0 && recRem > 0 && recRem <= 3;
  const recShortHint = !me.totp_enabled
    ? null
    : recLegacy
      ? "未生成恢复码"
      : recExhausted
        ? "恢复码已用尽"
        : recLow
          ? `恢复码仅剩 ${recRem}/${recTotal}`
          : `恢复码剩余 ${recRem}/${recTotal}`;
  const quota = me.quota_bytes;
  const tabs: { id: Tab; label: string; icon: ReactNode }[] = [
    { id: "profile", label: "概览", icon: <UserIcon /> },
    { id: "prefs", label: "偏好", icon: <SlidersHorizontal /> },
    { id: "security", label: "安全", icon: <ShieldCheck /> },
    { id: "tokens", label: "令牌与 WebDAV", icon: <KeyRound /> },
    { id: "devices", label: "登录设备", icon: <Monitor /> },
  ];
  const focus: Tab | null = tabs.some((t) => t.id === tab) ? (tab as Tab) : null;

  const tiles: BentoFocusTile[] = [
    {
      id: "profile",
      label: "概览",
      icon: <UserIcon className="size-4" />,
      hint: `${me.role} · ${fmtSize(me.used_bytes)}${quota ? ` / ${fmtSize(quota)}` : ""}`,
      home: (
        <>
          <p className="dh-set-stat">{me.username}</p>
          <p className="dh-set-hint">{me.role} · 已用 {fmtSize(me.used_bytes)}{quota ? ` / ${fmtSize(quota)}` : "（不限额）"}</p>
        </>
      ),
      full: (
        <>
<div className="grid gap-4 sm:grid-cols-3">
          <StatCard icon={<HardDrive />} label="已用空间" value={fmtSize(me.used_bytes)} hint={quota ? `配额 ${fmtSize(quota)}` : "不限额"} />
          <StatCard icon={<UsersIcon />} label="用户组" value={me.groups.length} tone="ok" hint={me.groups.map((g) => g.name).join("、") || "未加入用户组"} />
          <StatCard icon={<ShieldCheck />} label="两步验证" value={me.totp_enabled ? "已开启" : "未开启"} tone={me.totp_enabled ? "ok" : "warn"} hint={`${sess.length} 个登录设备`} />
        </div>
      <Card title="基本信息">
        <dl className="grid grid-cols-[6rem_1fr] gap-y-2 text-[13px]">
          <dt className="text-muted">用户名</dt>
          <dd>{me.username} <Badge tone="accent">{me.role}</Badge></dd>
          <dt className="text-muted">邮箱</dt>
          <dd>{me.email ?? "—"} {me.email && (me.email_verified ? <Badge tone="ok">已验证</Badge> : <Button size="sm" variant="ghost" onClick={() => act(() => call("POST", "/api/auth/email/resend"), "验证邮件已发送")}>发送验证邮件</Button>)}</dd>
          <dt className="text-muted">根目录</dt>
          <dd>{me.root_path}</dd>
          <dt className="text-muted">用户组</dt>
          <dd>{me.groups.length ? me.groups.map((g) => g.name).join("、") : "—"}</dd>
          <dt className="text-muted">已用空间</dt>
          <dd className="space-y-1">
            <span>{fmtSize(me.used_bytes)}{quota ? ` / ${fmtSize(quota)}` : "（不限额）"}</span>
            {quota ? <Progress value={me.used_bytes / quota} /> : null}
          </dd>
        </dl>
      </Card>
        </>
      ),
    },
    {
      id: "prefs",
      label: "外观与偏好",
      icon: <SlidersHorizontal className="size-4" />,
      hint: [skinLabel, pf.openInPlace && "原地打开", pf.hoverPreview && "悬停预览"].filter(Boolean).join(" · "),
      home: (
        <>
          <p className="dh-set-stat">{skinLabel}</p>
          <p className="dh-set-hint">{[pf.openInPlace && "原地打开文件", pf.hoverPreview && "图片悬停预览", pf.favsCollapsed && "收藏已收起"].filter(Boolean).join(" · ") || "皮肤与交互偏好"}</p>
        </>
      ),
      full: (
        <div className="space-y-4">
          <AppearancePanel />
          <SectionPanel data-prefs="" title="浏览与交互" description="本地浏览器偏好设置" flush>
            <SettingRow
              title="开关风格"
              badge={<StatusPill tone="accent">试用</StatusPill>}
              description="仅作用于本页 4 个开关，默认保持原有样式"
            >
              <div
                role="radiogroup"
                aria-label="开关风格"
                data-prefs-switch-style-group=""
                className="inline-flex rounded-xl border border-line-2 bg-surface-2 p-0.5"
              >
                {(
                  [
                    { value: "default", label: "默认" },
                    { value: "glass", label: "玻璃" },
                    { value: "mono", label: "黑白" },
                  ] as const
                ).map(({ value, label }) => {
                  const active = switchStyle === value;
                  return (
                    <button
                      key={value}
                      type="button"
                      role="radio"
                      aria-checked={active}
                      data-prefs-switch-style={value}
                      onClick={() => updateSwitchStyle(value)}
                      className={cx(
                        "inline-flex h-8 items-center rounded-lg px-2.5 text-[13px] font-medium transition-colors",
                        active ? "bg-surface-1 text-fg shadow-elev-1" : "text-fg-3 hover:text-fg",
                      )}
                    >
                      {label}
                    </button>
                  );
                })}
              </div>
            </SettingRow>
            <SettingRow
              title="原地打开文件"
              description="打开文件时替换当前标签页，而不是新开标签"
              hint="开启后点击文件会复用当前阅读标签，减少标签堆积。"
            >
              <SettingSwitch kitStyle={switchStyle} label="原地打开文件" checked={pf.openInPlace} onChange={(v) => prefs.set({ openInPlace: v })} />
            </SettingRow>
            <SettingRow
              title="图片悬停预览"
              description="在列表视图中鼠标停留在图片项上时浮现预览"
            >
              <SettingSwitch kitStyle={switchStyle} label="图片悬停预览" checked={pf.hoverPreview} onChange={(v) => prefs.set({ hoverPreview: v })} />
            </SettingRow>
            <DisclosureRow
              title="侧栏分组默认折叠状态"
              summary={[pf.favsCollapsed && "收藏已收起", pf.adminCollapsed && "管理后台已收起"].filter(Boolean).join(" · ") || "全部展开"}
              flushBody
            >
              <div className="dh-st-rows">
                <SettingRow title="收起侧栏「收藏」分组" description="也可直接点击侧栏分组标题切换" indent="sub">
                  <SettingSwitch kitStyle={switchStyle} label="收起侧栏「收藏」分组" checked={pf.favsCollapsed} onChange={(v) => prefs.set({ favsCollapsed: v })} />
                </SettingRow>
                <SettingRow title="收起侧栏「管理后台」分组" description="仅管理员 / 有管理权限的用户可见" indent="sub">
                  <SettingSwitch kitStyle={switchStyle} label="收起侧栏「管理后台」分组" checked={pf.adminCollapsed} onChange={(v) => prefs.set({ adminCollapsed: v })} />
                </SettingRow>
              </div>
            </DisclosureRow>
          </SectionPanel>
        </div>
      ),
    },
    {
      id: "security",
      label: "安全",
      icon: <ShieldCheck className="size-4" />,
      hint: me.totp_enabled ? `两步验证已开启${recShortHint ? ` · ${recShortHint}` : ""}` : "两步验证未开启",
      home: (
        <>
          <p className="dh-set-stat">{me.totp_enabled ? "已开启" : "未开启"}</p>
          <p className="dh-set-hint">两步验证{recShortHint ? ` · ${recShortHint}` : me.has_password ? " · 已设置密码" : ""}</p>
        </>
      ),
      full: (
        <>
<Card title="修改密码">
        <form className="grid gap-3 sm:grid-cols-[1fr_1fr_auto] sm:items-end" onSubmit={(e) => (e.preventDefault(), act(async () => { tokens.set(await call("POST", "/api/auth/password/change", { old_password: pw.old || null, new_password: pw.next })); setPw({ old: "", next: "" }); }, "密码已修改，其他设备已下线"))}>
          {me.has_password && (
            <Field label="当前密码">
              <Input type="password" autoComplete="current-password" value={pw.old} onChange={(e) => setPw({ ...pw, old: e.target.value })} required />
            </Field>
          )}
          <Field label="新密码">
            <Input type="password" autoComplete="new-password" minLength={8} value={pw.next} onChange={(e) => setPw({ ...pw, next: e.target.value })} required />
          </Field>
          <Button type="submit" variant="primary">保存</Button>
        </form>
      </Card>

      <Card title={<span className="flex flex-wrap items-center gap-2"><ShieldCheck className="size-4" /> 两步验证 (TOTP) {me.totp_enabled ? <Badge tone="ok">已开启</Badge> : <Badge>未开启</Badge>}</span>}>
        {!me.totp_enabled && !totp && (
          <div className="space-y-3">
            <p className="text-[13px] text-muted">开启两步验证后，登录需提供验证器 App 的 6 位验证码，系统同时会生成 10 个一次性恢复码用于应急登录。</p>
            <Button loading={totpLoading} onClick={() => startTotp().catch((e) => toast.err(errMsg(e)))}>开启两步验证</Button>
          </div>
        )}
        {totp && (
          <div className="space-y-4" data-totp-setup="">
            <div className="flex flex-col items-start gap-4 sm:flex-row sm:items-center">
              {totp.qr && (
                <div className="flex size-40 shrink-0 items-center justify-center self-start rounded-xl border border-line bg-white p-2 shadow-card">
                  <img
                    src={totp.qr}
                    alt="TOTP 二维码"
                    width={144}
                    height={144}
                    className="size-full object-contain"
                  />
                </div>
              )}
              <div className="min-w-0 flex-1 space-y-2 text-[13px]">
                <p className="text-muted">用 Google Authenticator / 1Password 等验证器 App 扫描二维码，或手动输入下方密钥：</p>
                <Secret value={totp.secret} />
              </div>
            </div>
            <form className="space-y-2.5 border-t border-line pt-4" onSubmit={(e) => (e.preventDefault(), enableTotp())}>
              <p className="text-[13px] font-medium text-muted">输入验证器生成的 6 位验证码以完成绑定</p>
              <div className="flex flex-wrap items-center gap-3">
                <OtpField
                  value={code}
                  onChange={(v) => (setCode(v), enableErr && setEnableErr(null), otp === "wrong" && setOtp("idle"))}
                  onComplete={(v) => enableTotp(v)}
                  status={otp}
                  label="开启两步验证 6 位验证码"
                />
                <div className="flex items-center gap-2">
                  <Button type="submit" variant="primary" loading={otp === "checking"} disabled={code.length < 6}>确认开启</Button>
                  <Button type="button" variant="ghost" onClick={() => (setTotp(null), setCode(""), setEnableErr(null), setOtp("idle"))}>取消</Button>
                </div>
              </div>
              {enableErr && <p className="text-xs text-danger" role="alert">{enableErr}</p>}
            </form>
          </div>
        )}
        {me.totp_enabled && (
          <div className="space-y-5">
            <div className="space-y-3" data-recovery-section="">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex flex-wrap items-center gap-2">
                  <KeyRound className="size-4 text-muted" aria-hidden />
                  <span className="text-sm font-medium">一次性恢复码</span>
                  {recLegacy && <Badge tone="warn">未生成</Badge>}
                  {recExhausted && <Badge tone="danger">已用尽（0 / {recTotal}）</Badge>}
                  {recLow && <Badge tone="warn">仅剩 {recRem} / {recTotal}</Badge>}
                  {!recLegacy && !recExhausted && !recLow && <Badge tone="ok">剩余 {recRem} / {recTotal}</Badge>}
                </div>
                <Button
                  type="button"
                  size="sm"
                  variant={recLegacy || recExhausted ? "primary" : "outline"}
                  data-recovery-regen-toggle=""
                  onClick={() => {
                    const next = !regenOpen;
                    setRegenOpen(next);
                    setRegenMode("totp");
                    setRegenCode("");
                    setRegenRecovery("");
                    setRegenOtp("idle");
                    setRegenErr(null);
                  }}
                >
                  <RefreshCw className="size-3.5" />
                  {regenOpen ? "收起" : recLegacy ? "生成恢复码" : "重新生成恢复码"}
                </Button>
              </div>

              {recLegacy && (
                <div role="status" className="flex items-start gap-2.5 rounded-xl border border-warn/35 bg-warn/10 px-3 py-2.5 text-[13px]">
                  <AlertTriangle className="mt-0.5 size-4 shrink-0 text-warn" aria-hidden />
                  <p className="min-w-0">
                    当前账号尚未生成恢复码。若验证器设备丢失，您将无法自行登录，建议立即点击「生成恢复码」并妥善保存。
                  </p>
                </div>
              )}

              {recExhausted && (
                <div role="alert" className="flex items-start gap-2.5 rounded-xl border border-danger/35 bg-danger/10 px-3 py-2.5 text-[13px] text-danger">
                  <AlertTriangle className="mt-0.5 size-4 shrink-0" aria-hidden />
                  <p className="min-w-0">
                    所有恢复码已用尽（剩余 0 / {recTotal}）。请尽快使用验证器验证码重新生成一组新的恢复码，以免设备丢失后无法找回访问。
                  </p>
                </div>
              )}

              {recLow && (
                <div role="status" className="flex items-start gap-2.5 rounded-xl border border-warn/35 bg-warn/10 px-3 py-2.5 text-[13px]">
                  <AlertTriangle className="mt-0.5 size-4 shrink-0 text-warn" aria-hidden />
                  <p className="min-w-0">
                    恢复码剩余仅 {recRem} 个（不足 4 个），建议尽快重新生成。重新生成后，当前未使用的旧恢复码将立即作废。
                  </p>
                </div>
              )}

              {!recLegacy && !recExhausted && !recLow && (
                <p className="text-[13px] text-muted">
                  每个恢复码只能使用一次，可在验证器设备丢失时用于登录或关闭两步验证。重新生成将立即作废全部旧恢复码。
                </p>
              )}

              {regenOpen && (
                <form
                  data-recovery-regen-form=""
                  className="space-y-3 rounded-xl border border-line bg-hover/30 p-3 sm:p-4"
                  onSubmit={(e) => (e.preventDefault(), regenerateCodes())}
                >
                  <p className="text-[13px] text-muted">
                    {recLegacy
                      ? "请输入当前 6 位验证码（或有效恢复码）确认生成 10 个一次性恢复码："
                      : "重新生成后，之前的全部恢复码将立即失效。请输入当前 6 位验证码或一个未使用的恢复码确认："}
                  </p>
                  <TotpSecondFactorField
                    mode={regenMode}
                    onModeChange={(m) => (setRegenMode(m), setRegenErr(null), setRegenOtp("idle"))}
                    code={regenCode}
                    onCodeChange={(v) => (setRegenCode(v), regenErr && setRegenErr(null), regenOtp === "wrong" && setRegenOtp("idle"))}
                    recoveryCode={regenRecovery}
                    onRecoveryCodeChange={(v) => (setRegenRecovery(v), regenErr && setRegenErr(null))}
                    otpStatus={regenOtp}
                    onCompleteTotp={(v) => regenerateCodes(v)}
                    label="重新生成恢复码"
                    disabled={regenBusy}
                    autoFocus
                    recoveryHint={recRem === 0 ? "当前没有可用的旧恢复码，请切换使用 6 位验证码确认。" : undefined}
                  />
                  {regenErr && <p className="text-xs text-danger" role="alert">{regenErr}</p>}
                  <div className="flex flex-wrap items-center gap-2">
                    <Button
                      type="submit"
                      variant="primary"
                      size="sm"
                      loading={regenBusy}
                      disabled={!isVerifyFactorReady(regenMode, regenCode, regenRecovery)}
                    >
                      {recLegacy ? "确认生成" : "确认重新生成"}
                    </Button>
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      disabled={regenBusy}
                      onClick={() => (setRegenOpen(false), setRegenErr(null))}
                    >
                      取消
                    </Button>
                  </div>
                </form>
              )}
            </div>

            <div className="space-y-3 border-t border-line pt-4" data-totp-disable-section="">
              <div>
                <h3 className="text-sm font-medium">关闭两步验证</h3>
                <p className="mt-0.5 text-[13px] text-muted">关闭后将同时清除全部恢复码。可使用验证器 6 位验证码或一个有效恢复码确认。</p>
              </div>
              <form className="space-y-3" onSubmit={(e) => (e.preventDefault(), disableTotp())}>
                <TotpSecondFactorField
                  mode={disableMode}
                  onModeChange={(m) => (setDisableMode(m), setDisableErr(null), setDisableOtp("idle"))}
                  code={disableCode}
                  onCodeChange={(v) => (setDisableCode(v), disableErr && setDisableErr(null), disableOtp === "wrong" && setDisableOtp("idle"))}
                  recoveryCode={disableRecovery}
                  onRecoveryCodeChange={(v) => (setDisableRecovery(v), disableErr && setDisableErr(null))}
                  otpStatus={disableOtp}
                  label="关闭两步验证"
                  disabled={disableBusy}
                  recoveryHint={recRem === 0 ? "当前没有可用的恢复码，请使用验证器 6 位验证码关闭。" : undefined}
                />
                {disableErr && <p className="text-xs text-danger" role="alert">{disableErr}</p>}
                <Button
                  type="submit"
                  variant="danger"
                  size="sm"
                  loading={disableBusy}
                  disabled={!isVerifyFactorReady(disableMode, disableCode, disableRecovery)}
                >
                  关闭两步验证
                </Button>
              </form>
            </div>
          </div>
        )}
      </Card>

      <OAuthAccounts
        enabled={status.oauth_providers}
        ids={ids}
        onChange={async () => {
          await load();
          reload();
        }}
      />
        </>
      ),
    },
    {
      id: "tokens",
      label: "令牌与 WebDAV",
      icon: <KeyRound className="size-4" />,
      hint: `${toks.length} 个令牌 · ${apps.length} 个应用密码`,
      home: (
        <>
          <p className="dh-set-stat">{toks.length}</p>
          <p className="dh-set-hint">访问令牌 · {apps.length} 个 WebDAV 应用密码</p>
        </>
      ),
      full: (
        <>
<Card title={<span className="flex items-center gap-2"><KeyRound className="size-4" /> API Token</span>}>
        <form className="flex flex-wrap gap-2" onSubmit={(e) => (e.preventDefault(), act(async () => { const r = await call("POST", "/api/auth/tokens", { name: tokName || "token", expires_in_days: tokDays ? Number(tokDays) : null }); setSecret({ kind: "token", v: r.token }); setTokName(""); }))}>
          <Input className="max-w-48" placeholder="名称，如 rclone" value={tokName} onChange={(e) => setTokName(e.target.value)} aria-label="Token 名称" />
          <Select value={tokDays} onChange={(e) => setTokDays(e.target.value)} aria-label="有效期">
            <option value="30">30 天</option>
            <option value="90">90 天</option>
            <option value="365">1 年</option>
            <option value="">永不过期</option>
          </Select>
          <Button type="submit"><Plus className="size-4" /> 新建</Button>
        </form>
        {secret?.kind === "token" && (<><p className="mt-3 text-xs text-warn">只显示一次，请立即保存：</p><Secret value={secret.v} /></>)}
        <ul className="mt-3 divide-y divide-line text-[13px]">
          {pt.slice.map((t) => (
            <li key={t.id} className="flex items-center gap-2 py-2">
              <span className="font-medium">{t.name}</span>
              <code className="text-xs text-faint">{t.prefix}…</code>
              <span className="ml-auto text-xs text-muted">{t.expires_at ? `到期 ${fmtTime(t.expires_at)}` : "永不过期"} · 最近使用 {fmtTime(t.last_used)}</span>
              <ConfirmButton iconOnly icon={<Trash2 />} label={`删除 Token ${t.name}`} confirmLabel="删除" onConfirm={() => act(() => call("DELETE", `/api/auth/tokens/${t.id}`))} />
            </li>
          ))}
        </ul>
        <Pager {...pt} />
      </Card>

      <Card title="WebDAV">
        <p className="text-[13px] text-muted">地址</p>
        <Secret value={`${location.origin}/dav/`} />
        <p className="mt-3 text-[13px] text-muted">用户名填 <b>{me.username}</b>，密码使用下面生成的应用专用密码（开启两步验证后不能用账户密码）。</p>
        <Button className="mt-3" onClick={() => act(async () => setSecret({ kind: "app", v: (await call("POST", "/api/auth/app-passwords", { name: `webdav-${new Date().toISOString().slice(0, 10)}` })).password }))}>
          <Plus className="size-4" /> 生成应用密码
        </Button>
        {secret?.kind === "app" && (<><p className="mt-3 text-xs text-warn">只显示一次，请立即保存：</p><Secret value={secret.v} /></>)}
        <ul className="mt-3 divide-y divide-line text-[13px]">
          {pa.slice.map((a) => (
            <li key={a.id} className="flex items-center gap-2 py-2">
              <span>{a.name}</span>
              <span className="ml-auto text-xs text-muted">最近使用 {fmtTime(a.last_used)}</span>
              <IconButton label="删除" onClick={() => act(() => call("DELETE", `/api/auth/app-passwords/${a.id}`))}>
                <Trash2 className="size-4" />
              </IconButton>
            </li>
          ))}
        </ul>
        <Pager {...pa} />
      </Card>
        </>
      ),
    },
    {
      id: "devices",
      label: "登录设备",
      icon: <Monitor className="size-4" />,
      hint: `${sess.length} 台设备`,
      home: (
        <>
          <p className="dh-set-stat">{sess.length}</p>
          <p className="dh-set-hint">台登录设备</p>
        </>
      ),
      full: (
        <>
<Card title="登录设备">
        <ul className="divide-y divide-line text-[13px]">
          {ps.slice.map((s) => (
            <li key={s.id} className="flex items-center gap-3 py-2">
              <Monitor className="size-4 text-muted" />
              <div className="min-w-0 flex-1">
                <p className="truncate">{s.user_agent || "未知设备"}</p>
                <p className="text-xs text-faint">{s.method} · {s.ip} · 最近活动 {fmtTime(s.last_used)}</p>
              </div>
              {s.current ? <Badge tone="accent">当前</Badge> : (
                <Button size="sm" onClick={() => act(() => call("DELETE", `/api/auth/sessions/${s.id}`), "已下线")}>
                  <LogOut className="size-4" /> 下线
                </Button>
              )}
            </li>
          ))}
        </ul>
        <Pager {...ps} />
      </Card>
        </>
      ),
    },
  ];

  return (
    <div className="mx-auto max-w-5xl space-y-5 py-6">
      <PageHeader title="账户设置" desc={`${me.username} · 管理资料、安全、访问令牌与登录设备`} />
      <BentoFocusGrid
        tiles={tiles}
        focus={focus}
        onFocus={(id) => go(id ? `#/account/${id}` : "#/account")}
        cols={3}
        label="账户设置"
      />
      <RecoveryCodesModal
        codes={recoveryModal?.codes ?? null}
        reason={recoveryModal?.reason ?? "enable"}
        onClose={() => setRecoveryModal(null)}
      />
    </div>
  );
}
