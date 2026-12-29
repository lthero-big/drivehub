import { useEffect, useId, useState } from "react";
import { Copy, ExternalLink } from "lucide-react";
import { OAuthIcon } from "../../components/OAuthIcon";
import { copyText } from "../../lib/links";
import { oauthAdmin, oauthLabel, type OAuthProviderConfig } from "../../lib/oauth";
import { errMsg, fmtTime } from "../../lib/util";
import { Sk } from "../../ui/r6";
import { InlineNote, SectionPanel, SettingField, SettingInput, SettingSwitch, StatusPill } from "../../ui/settings-ui";
import { Button, confirmDlg, IconButton, toast } from "../../ui/ui";

const SOURCE: Record<string, string> = { database: "来源：后台配置", env: "来源：环境变量", none: "未配置" };
const CHECK: Record<string, { ok?: boolean; text: string }> = {
  CREDENTIALS_OK: { ok: true, text: "凭据可用。回调地址是否正确，请以一次实际登录为准" },
  INVALID_CREDENTIALS: { text: "Client ID 或 Client Secret 不正确" },
  REDIRECT_MISMATCH: { text: "回调地址与开发者后台登记的不一致" },
  UNREACHABLE: { text: "服务器无法连接到登录服务，请检查网络或代理" },
  UNEXPECTED_RESPONSE: { text: "登录服务返回了无法识别的结果，请稍后重试" },
};

/** Google accepts plain HTTP only for loopback addresses. */
const insecure = (u: string) => {
  const { protocol, hostname } = new URL(u);
  return protocol !== "https:" && !["localhost", "127.0.0.1", "[::1]"].includes(hostname);
};

export function OAuthSettings({ onChange }: { onChange: () => void }) {
  const [list, setList] = useState<OAuthProviderConfig[] | null>(null);
  const [publicUrl, setPublicUrl] = useState(true);
  const [err, setErr] = useState<string | null>(null);
  const load = () => {
    setErr(null);
    oauthAdmin
      .list()
      .then((r) => (setList(r.providers), setPublicUrl(r.public_url_configured)))
      .catch((e) => setErr(errMsg(e)));
  };
  useEffect(load, []);
  const update = (p: OAuthProviderConfig) => {
    setList((l) => l?.map((x) => (x.provider === p.provider ? p : x)) ?? l);
    onChange();
  };

  if (err)
    return (
      <SectionPanel title="第三方登录">
        <div role="alert" className="flex flex-wrap items-center gap-3 text-[13px] text-danger">
          加载失败：{err} <Button size="sm" onClick={load}>重试</Button>
        </div>
      </SectionPanel>
    );
  if (!list)
    return (
      <SectionPanel title="第三方登录">
        <div className="space-y-3" aria-busy="true" aria-label="正在加载">
          <Sk className="h-9 w-full rounded-lg" />
          <Sk className="h-9 w-full rounded-lg" />
        </div>
      </SectionPanel>
    );
  return (
    <>
      {!publicUrl && (
        <InlineNote tone="warn">
          未设置 <code>DRIVEHUB_PUBLIC_URL</code>，回调地址会随访问域名变化。建议先设置为对外访问地址并重启，再到开发者后台登记回调地址。
        </InlineNote>
      )}
      {list.map((p) => (
        <ProviderPanel key={p.provider} cfg={p} onSaved={update} />
      ))}
    </>
  );
}

function ProviderPanel({ cfg, onSaved }: { cfg: OAuthProviderConfig; onSaved: (p: OAuthProviderConfig) => void }) {
  const id = useId();
  const name = oauthLabel(cfg.provider);
  const [enabled, setEnabled] = useState(cfg.enabled);
  const [clientId, setClientId] = useState(cfg.client_id);
  const [secret, setSecret] = useState("");
  const [busy, setBusy] = useState<"save" | "check" | "clear" | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const dirty = enabled !== cfg.enabled || clientId.trim() !== cfg.client_id || !!secret.trim();
  const complete = !!cfg.client_id && cfg.secret_set && !cfg.secret_unreadable;

  const run = async (kind: NonNullable<typeof busy>, f: () => Promise<OAuthProviderConfig>, done?: string) => {
    setBusy(kind);
    setErr(null);
    try {
      const p = await f();
      onSaved(p);
      if (kind !== "check") {
        setEnabled(p.enabled);
        setClientId(p.client_id);
        setSecret("");
      }
      if (done) toast.ok(done);
    } catch (e) {
      setErr(errMsg(e));
    } finally {
      setBusy(null);
    }
  };
  const clear = async () => {
    const label = cfg.env_configured ? "清除后改用环境变量中的配置" : "清除后用户将无法用它登录，已有绑定会保留";
    if (await confirmDlg(`清除 ${name} 配置？`, { label, confirm: "清除", danger: true })) await run("clear", () => oauthAdmin.clear(cfg.provider), "已清除");
  };

  const check = cfg.last_check && (CHECK[cfg.last_check.code] ?? CHECK.UNEXPECTED_RESPONSE);
  return (
    <SectionPanel
      data-oauth-provider={cfg.provider}
      title={`${name} 登录`}
      icon={<OAuthIcon p={cfg.provider} />}
      badge={
        <>
          <StatusPill tone={cfg.active ? "ok" : "neutral"}>{cfg.active ? "已启用" : "未启用"}</StatusPill>
          <StatusPill tone="neutral" dot={false}>{SOURCE[cfg.source]}</StatusPill>
        </>
      }
      actions={
        <a href={cfg.console_url} target="_blank" rel="noreferrer" className="inline-flex items-center gap-1 rounded-md text-[13px] text-accent hover:underline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent">
          开发者后台 <ExternalLink className="size-3.5" aria-hidden />
        </a>
      }
    >
      <form
        className="space-y-4"
        onSubmit={(e) => {
          e.preventDefault();
          run("save", () => oauthAdmin.save(cfg.provider, { enabled, client_id: clientId, client_secret: secret || null }), "已保存并生效");
        }}
      >
        <SettingSwitch variant="card" checked={enabled} onChange={setEnabled} label={`启用 ${name} 登录`} description="仅限已绑定的用户登录，不会自动注册" />
        <div className="grid gap-4 sm:grid-cols-2">
          <SettingField label="Client ID" htmlFor={`${id}-cid`}>
            <SettingInput id={`${id}-cid`} value={clientId} onChange={(e) => setClientId(e.target.value)} autoComplete="off" spellCheck={false} />
          </SettingField>
          <SettingField
            label="Client Secret"
            htmlFor={`${id}-sec`}
            error={cfg.secret_unreadable ? "已保存的 Secret 无法解密（主密钥可能已更换），请重新填写" : undefined}
          >
            <SettingInput id={`${id}-sec`} type="password" value={secret} onChange={(e) => setSecret(e.target.value)} autoComplete="new-password" placeholder={cfg.secret_set ? "已设置，留空表示不变" : "未设置"} />
          </SettingField>
        </div>
        <SettingField label="回调地址" caption={`在 ${name} 开发者后台登记，须完全一致`}>
          <div className="flex items-center gap-2 rounded-lg border border-line-2 bg-surface-2 py-1 pr-1 pl-3">
            <code className="min-w-0 flex-1 text-xs break-all text-fg-2">{cfg.callback_url}</code>
            <IconButton type="button" size="sm" label={`复制 ${name} 回调地址`} onClick={async () => ((await copyText(cfg.callback_url)) ? toast.ok("已复制") : toast.err("复制失败，请手动选择"))}>
              <Copy className="size-4" />
            </IconButton>
          </div>
        </SettingField>
        {cfg.provider === "google" && insecure(cfg.callback_url) && (
          <InlineNote tone="warn">Google 要求回调地址使用 HTTPS（localhost 除外），当前地址无法用于 Google 登录。</InlineNote>
        )}
        {cfg.last_check && check && (
          <div role="status" data-oauth-check={cfg.last_check.code}>
            <InlineNote tone={check.ok ? "ok" : "danger"}>
              {check.text}
              <span className="text-fg-3">（检测于 {fmtTime(cfg.last_check.at)}）</span>
            </InlineNote>
          </div>
        )}
        {err && <p role="alert" className="text-[13px] text-danger">{err}</p>}
        <div className="flex flex-wrap items-center gap-2">
          <Button type="submit" variant="primary" size="sm" loading={busy === "save" || undefined} disabled={!dirty || !!busy}>保存</Button>
          <Button type="button" size="sm" loading={busy === "check" || undefined} disabled={dirty || !complete || !!busy} onClick={() => run("check", () => oauthAdmin.check(cfg.provider))}>检测凭据</Button>
          {cfg.source === "database" && (
            <Button type="button" variant="ghost" size="sm" loading={busy === "clear" || undefined} disabled={!!busy} onClick={clear}>清除配置</Button>
          )}
          {dirty && <span className="text-xs text-fg-3">有未保存的修改</span>}
        </div>
      </form>
    </SectionPanel>
  );
}
