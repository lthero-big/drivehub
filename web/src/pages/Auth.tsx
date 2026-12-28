import { OtpField, type OtpStatus } from "../ui/r5";
import { useEffect, useRef, useState, type FormEvent } from "react";
import { HardDrive } from "lucide-react";
import { ApiError, call, tokens, type AuthStatus } from "../lib/api";
import { errMsg } from "../lib/util";
import { Button, Field, Input } from "../ui/ui";
import { reducedMotion, type Phase } from "../ui/morph";

const MIN_RUN_MS = 900;
const DONE_HOLD_MS = 850;
const ERR_HOLD_MS = 1400;
const wait = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));
const afterRun = (t0: number) => wait(reducedMotion() ? 0 : Math.max(0, MIN_RUN_MS - (Date.now() - t0)));
const holdDone = () => wait(reducedMotion() ? 0 : DONE_HOLD_MS);

function Shell({ title, sub, children }: { title: string; sub?: string; children: React.ReactNode }) {
  return (
    <main className="auth-bg flex min-h-full items-center justify-center p-4">
      <div className="anim-in w-full max-w-sm">
        <div className="mb-6 flex items-center gap-2.5">
          <span className="flex size-9 items-center justify-center rounded-xl bg-accent text-accent-fg shadow-elev-1">
            <HardDrive className="size-[18px]" />
          </span>
          <span className="text-base font-semibold tracking-tight text-fg">DriveHub</span>
        </div>
        <div className="dh-auth-card dh-glass-dialog rounded-[20px] p-6 sm:p-7">
          <h1 className="text-[20px] leading-snug font-semibold tracking-tight text-fg">{title}</h1>
          {sub && <p className="mt-1 text-[13px] text-fg-3">{sub}</p>}
          <div className="mt-5">{children}</div>
        </div>
      </div>
    </main>
  );
}

const ProviderIcon = ({ p }: { p: string }) =>
  p === "github" ? (
    <svg viewBox="0 0 24 24" className="size-4" aria-hidden fill="currentColor"><path d="M12 .5a11.5 11.5 0 0 0-3.64 22.41c.58.1.79-.25.79-.56v-2c-3.2.7-3.88-1.37-3.88-1.37-.53-1.33-1.28-1.69-1.28-1.69-1.05-.71.08-.7.08-.7 1.16.08 1.77 1.19 1.77 1.19 1.03 1.77 2.71 1.26 3.37.96.1-.75.4-1.26.73-1.55-2.55-.29-5.24-1.28-5.24-5.69 0-1.26.45-2.29 1.19-3.09-.12-.29-.52-1.46.11-3.05 0 0 .97-.31 3.17 1.18a11 11 0 0 1 5.77 0c2.2-1.49 3.17-1.18 3.17-1.18.63 1.59.23 2.76.11 3.05.74.8 1.19 1.83 1.19 3.09 0 4.42-2.69 5.39-5.26 5.68.41.36.78 1.06.78 2.14v3.17c0 .31.21.67.8.56A11.5 11.5 0 0 0 12 .5Z" /></svg>
  ) : (
    <svg viewBox="0 0 24 24" className="size-4" aria-hidden><path fill="#4285F4" d="M23.5 12.3c0-.8-.1-1.6-.2-2.3H12v4.4h6.5a5.6 5.6 0 0 1-2.4 3.6v3h3.9c2.3-2.1 3.5-5.2 3.5-8.7Z" /><path fill="#34A853" d="M12 24c3.2 0 6-1.1 7.9-2.9l-3.9-3c-1.1.7-2.4 1.2-4 1.2-3.1 0-5.7-2.1-6.6-4.9h-4v3.1A12 12 0 0 0 12 24Z" /><path fill="#FBBC05" d="M5.4 14.4a7.2 7.2 0 0 1 0-4.7V6.6h-4a12 12 0 0 0 0 10.9l4-3.1Z" /><path fill="#EA4335" d="M12 4.8c1.7 0 3.3.6 4.5 1.8l3.4-3.4A12 12 0 0 0 1.4 6.6l4 3.1C6.3 6.9 8.9 4.8 12 4.8Z" /></svg>
  );

export function AuthPage({ status, onDone, totpTicket }: { status: AuthStatus; onDone: () => void; totpTicket?: string | null }) {
  const init = !status.initialized;
  const [tab, setTab] = useState<"login" | "register" | "forgot">("login");
  const [login, setLogin] = useState("");
  const [email, setEmail] = useState("");
  const [pw, setPw] = useState("");
  const [code, setCode] = useState("");
  const [recoveryCode, setRecoveryCode] = useState("");
  const [useRecovery, setUseRecovery] = useState(false);
  const [needTotp, setNeedTotp] = useState(!!totpTicket);
  const [msg, setMsg] = useState<{ text: string; ok?: boolean } | null>(null);
  const [phase, setPhase] = useState<Phase>("idle");
  const [otp, setOtp] = useState<OtpStatus>("idle");
  const form = useRef<HTMLFormElement>(null);
  const recoveryRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (totpTicket) {
      setNeedTotp(true);
      setUseRecovery(false);
      setCode("");
      setRecoveryCode("");
      setOtp("idle");
      setMsg(null);
    }
  }, [totpTicket]);

  const switchTab = (next: "login" | "register" | "forgot") => {
    setTab(next);
    setNeedTotp(false);
    setUseRecovery(false);
    setCode("");
    setRecoveryCode("");
    setOtp("idle");
    setMsg(null);
  };

  const toggleRecovery = () => {
    const next = !useRecovery;
    setUseRecovery(next);
    setCode("");
    setRecoveryCode("");
    setOtp("idle");
    setMsg(null);
    if (next) setTimeout(() => recoveryRef.current?.focus(), 0);
  };

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (phase !== "idle") return;
    const rec = recoveryCode.trim();
    if (needTotp && useRecovery && !rec) {
      setMsg({ text: "请输入恢复码" });
      recoveryRef.current?.focus();
      return;
    }
    if (totpTicket && !useRecovery && code.length < 6) {
      setMsg({ text: "请输入 6 位两步验证码" });
      return;
    }
    setMsg(null);
    setPhase("run");
    const t0 = Date.now();
    if (needTotp && !useRecovery && code.length === 6) setOtp("checking");
    try {
      type Session = Parameters<typeof tokens.set>[0];
      let session: Session | undefined;
      let stay: string | undefined;
      if (init) session = await call("POST", "/api/auth/init", { username: login, email: email || null, password: pw });
      else if (totpTicket) {
        session = await call(
          "POST",
          "/api/auth/login/totp",
          useRecovery ? { ticket: totpTicket, recovery_code: rec } : { ticket: totpTicket, code },
        );
      } else if (tab === "register") {
        const r = await call("POST", "/api/auth/register", { username: login || null, email, password: pw });
        if (r.verification_required) stay = "注册成功，请查收验证邮件后登录";
        else session = r.tokens;
      } else if (tab === "forgot") {
        await call("POST", "/api/auth/password/forgot", { email });
        stay = "如果该邮箱已注册，重置邮件已发送";
      } else {
        session = await call(
          "POST",
          "/api/auth/login",
          needTotp && useRecovery
            ? { login, password: pw, recovery_code: rec }
            : { login, password: pw, totp_code: code || null },
        );
      }
      await afterRun(t0);
      setPhase("done");
      if (stay) {
        setMsg({ text: stay, ok: true });
        await holdDone();
        setPhase("idle");
        return;
      }
      if (needTotp && !useRecovery) setOtp("ok");
      await holdDone();
      if (session) tokens.set(session);
      if (totpTicket) location.hash = "";
      onDone();
    } catch (err) {
      const a = err as ApiError;
      await afterRun(t0);
      if (a.body?.totp_required && !needTotp) {
        setNeedTotp(true);
        setUseRecovery(false);
        setMsg({ text: "请输入两步验证码，或切换使用恢复码" });
        setPhase("idle");
        return;
      }
      if (a.status === 429) {
        if (needTotp && !useRecovery && code) setOtp("wrong");
        setMsg({ text: "失败次数过多，请稍后再试" });
      } else if (totpTicket && (a.message === "ticket expired" || a.message === "invalid ticket")) {
        setMsg({ text: errMsg(err) });
      } else if (needTotp && useRecovery && rec) {
        setMsg({
          text: totpTicket
            ? "恢复码无效或已使用，请核对后重试"
            : "恢复码无效或已使用（或账号密码有误），请核对后重试",
        });
      } else if (needTotp && !useRecovery && code) {
        setOtp("wrong");
        setMsg({ text: "验证码不正确，请检查验证器 App 中最新的验证码" });
      } else {
        setMsg({ text: errMsg(err) });
      }
      setPhase("error");
      await wait(reducedMotion() ? 400 : ERR_HOLD_MS);
      setPhase("idle");
    }
  };

  const title = init ? "欢迎使用 DriveHub" : totpTicket ? "两步验证" : tab === "register" ? "创建账号" : tab === "forgot" ? "找回密码" : "登录";
  const sub = init
    ? "首次启动：创建唯一的管理员账号"
    : totpTicket
      ? useRecovery
        ? "输入一个未使用的 16 位恢复码完成登录"
        : "输入验证器 App 中的 6 位验证码"
      : undefined;
  return (
    <Shell title={title} sub={sub}>
      <form ref={form} onSubmit={submit} className="space-y-3.5">
        {!totpTicket && tab !== "forgot" && (
          <Field label={init ? "管理员用户名" : tab === "register" ? "用户名（可选）" : "用户名或邮箱"}>
            <Input autoComplete="username" value={login} onChange={(e) => setLogin(e.target.value)} required={tab === "login" || init} autoFocus />
          </Field>
        )}
        {!totpTicket && (init || tab !== "login") && (
          <Field label={init ? "邮箱（可选）" : "邮箱"}>
            <Input type="email" autoComplete="email" value={email} onChange={(e) => setEmail(e.target.value)} required={!init} />
          </Field>
        )}
        {!totpTicket && tab !== "forgot" && (
          <Field label="密码" hint={init || tab === "register" ? "至少 8 位" : undefined}>
            <Input type="password" autoComplete={tab === "login" && !init ? "current-password" : "new-password"} value={pw} onChange={(e) => setPw(e.target.value)} required minLength={init || tab === "register" ? 8 : undefined} />
          </Field>
        )}
        {needTotp && (
          <div className="space-y-2">
            {useRecovery ? (
              <Field label="恢复码" hint="输入 16 位一次性恢复码（如 XXXX-XXXX-XXXX-XXXX），不区分大小写，忽略空格与连字符">
                <Input
                  ref={recoveryRef}
                  autoComplete="one-time-code"
                  autoCapitalize="characters"
                  spellCheck={false}
                  placeholder="XXXX-XXXX-XXXX-XXXX"
                  value={recoveryCode}
                  onChange={(e) => setRecoveryCode(e.target.value)}
                  className="font-mono tracking-wider uppercase"
                  autoFocus
                  required
                />
              </Field>
            ) : (
              <Field label="两步验证码" hint="输满 6 位自动验证；支持粘贴与短信 / 密码管理器自动填充">
                <OtpField value={code} onChange={(v) => (setCode(v), otp === "wrong" && setOtp("idle"))} onComplete={() => setTimeout(() => form.current?.requestSubmit(), 0)} status={otp} label="两步验证码" autoFocus />
              </Field>
            )}
            <div className="flex justify-end">
              <button
                type="button"
                onClick={toggleRecovery}
                data-auth-recovery-toggle=""
                className="rounded-md px-1 py-0.5 text-xs font-medium text-accent hover:underline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
              >
                {useRecovery ? "改用验证器 6 位验证码" : "无法访问验证器？使用恢复码"}
              </button>
            </div>
          </div>
        )}
        {msg && <p className={msg.ok ? "text-[13px] text-ok" : "text-[13px] text-danger"} role="alert">{msg.text}</p>}
        <Button type="submit" variant="primary" className="lb-center w-full" phase={phase} data-auth-submit>
          {init ? "创建管理员" : totpTicket ? "验证" : tab === "register" ? "注册" : tab === "forgot" ? "发送重置邮件" : "登录"}
        </Button>
      </form>
      {!init && !totpTicket && (
        <>
          {tab === "login" && status.oauth_providers.length > 0 && (
            <>
              <div className="my-4 flex items-center gap-3 text-[11px] text-faint">
                <span className="h-px flex-1 bg-line" /> 或 <span className="h-px flex-1 bg-line" />
              </div>
              <div className="space-y-2">
                {status.oauth_providers.map((p) => (
                  <a key={p} href={`/api/auth/oauth/${p}/start`} className="btn-key btn-outline flex h-10 w-full items-center justify-center gap-2 rounded-xl border border-line bg-panel text-sm hover:bg-panel-2">
                    <ProviderIcon p={p} /> 使用 {p === "github" ? "GitHub" : p === "google" ? "Google" : p} 登录
                  </a>
                ))}
              </div>
            </>
          )}
          <div className="mt-5 flex justify-center gap-4 text-[13px] text-muted">
            {tab !== "login" && <Button variant="ghost" size="sm" onClick={() => switchTab("login")}>返回登录</Button>}
            {tab === "login" && status.open_registration && <Button variant="ghost" size="sm" onClick={() => switchTab("register")}>注册账号</Button>}
            {tab === "login" && <Button variant="ghost" size="sm" onClick={() => switchTab("forgot")}>忘记密码</Button>}
          </div>
        </>
      )}
    </Shell>
  );
}

export function TokenPage({ kind, token }: { kind: "verify" | "reset"; token: string }) {
  const [pw, setPw] = useState("");
  const [msg, setMsg] = useState<{ text: string; ok?: boolean } | null>(null);
  const go = async () => {
    try {
      if (kind === "verify") await call("POST", "/api/auth/email/verify", { token });
      else await call("POST", "/api/auth/password/reset", { token, new_password: pw });
      setMsg({ text: kind === "verify" ? "邮箱已验证，请登录" : "密码已重置，请登录", ok: true });
    } catch (e) {
      setMsg({ text: errMsg(e) });
    }
  };
  useEffect(() => {
    if (kind === "verify") go();
  }, []); // eslint-disable-line react-hooks/exhaustive-deps
  return (
    <Shell title={kind === "verify" ? "邮箱验证" : "重置密码"}>
      {kind === "reset" && !msg?.ok && (
        <form onSubmit={(e) => (e.preventDefault(), go())} className="space-y-3">
          <Field label="新密码" hint="至少 8 位">
            <Input type="password" autoComplete="new-password" value={pw} onChange={(e) => setPw(e.target.value)} minLength={8} required />
          </Field>
          <Button type="submit" variant="primary" className="w-full">确认</Button>
        </form>
      )}
      {msg && <p className={msg.ok ? "text-sm text-ok" : "text-sm text-danger"}>{msg.text}</p>}
      {msg?.ok && (
        <a href="#/" className="btn-key btn-primary mt-4 inline-flex h-10 items-center rounded-xl bg-accent px-4 text-sm font-medium text-accent-fg">去登录</a>
      )}
    </Shell>
  );
}
