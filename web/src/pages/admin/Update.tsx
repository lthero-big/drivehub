import { useEffect, useState } from "react";
import { ArrowUpCircle, Copy, Download, RefreshCw, RotateCcw, Server, Settings2 } from "lucide-react";
import { WEB_VERSION } from "../../lib/api";
import { useApp } from "../../lib/app";
import {
  isUpdateBusy,
  UPDATE_BUSY_STATES,
  UPDATE_STATE_META,
  updateStore,
  useAdminUpdate,
  type UpdateSettings,
} from "../../lib/update";
import { cx, errMsg, fmtSize, fmtTime } from "../../lib/util";
import { useVersion, WEB_BUILD } from "../../lib/version";
import {
  FactsGrid,
  InlineNote,
  SectionPanel,
  SettingField,
  SettingInput,
  SettingRow,
  SettingSelect,
  SettingSwitch,
  StatusPill,
} from "../../ui/settings-ui";
import { Button, confirmDlg, PageHeader, Progress, Spinner, toast } from "../../ui/ui";

const MODES = [
  ["notify", "仅通知", "发现新版本时提示（及 Webhook/邮件通知），由管理员手动更新"],
  ["download", "自动下载", "后台下载并校验，管理员点「立即更新」即可安装"],
  ["install", "自动安装", "在维护时间窗内自动下载、备份、安装并健康检查，失败自动回滚"],
] as const;

function Notes({ md }: { md: string }) {
  const [html, setHtml] = useState("");
  useEffect(() => {
    let live = true;
    Promise.all([import("marked"), import("dompurify")]).then(([{ marked }, purify]) => {
      const h = purify.default.sanitize(marked.parse(md || "_（无更新说明）_", { async: false }) as string);
      if (live) setHtml(h);
    });
    return () => void (live = false);
  }, [md]);
  return <div className="prose-dh text-sm" dangerouslySetInnerHTML={{ __html: html }} />;
}

export function UpdatePage() {
  const { isAdmin } = useApp();
  const { overview: o, busy, offline, upgraded } = useAdminUpdate(isAdmin);
  const live = useVersion();
  const [s, setS] = useState<UpdateSettings | null>(null);

  useEffect(() => {
    if (o && !s) setS(o.settings);
  }, [o, s]);

  const st = o?.status;
  const running = isUpdateBusy(o);

  const check = async () => {
    try {
      await updateStore.check();
    } catch (e) {
      toast.err(errMsg(e));
    }
  };
  const apply = async (downloadOnly = false) => {
    const m = o?.last_check?.latest;
    if (
      !downloadOnly &&
      !(await confirmDlg(`更新到 ${m?.version ?? "最新版本"}？`, {
        label:
          "将下载并校验签名与 SHA-256、备份数据库、替换程序（保留 .bak）后重启；新版本健康检查失败会自动回滚。重启期间服务会中断几秒。",
        confirm: "立即更新",
      }))
    ) {
      return;
    }
    try {
      await updateStore.apply(downloadOnly);
    } catch (e) {
      if (!updateStore.getState().offline) toast.err(errMsg(e));
    }
  };
  const save = async () => {
    if (!s) return;
    try {
      const next = await updateStore.saveSettings(s);
      setS(next.settings);
      toast.ok("已保存更新设置");
    } catch (e) {
      toast.err(errMsg(e));
    }
  };

  if (!o || !s) {
    return (
      <div className="mx-auto max-w-4xl space-y-5" data-update-page="">
        <PageHeader title="系统更新" desc="检查发行版本、管理更新策略与查看升级进度" />
        <div className="flex justify-center py-20">
          {offline ? <p className="text-sm text-muted">服务正在重启…</p> : <Spinner />}
        </div>
      </div>
    );
  }
  const lc = o.last_check;
  const m = lc?.latest ?? null;
  const eff = o.effective;
  const showUpgraded = upgraded || live.stale;
  const [label, tone] = UPDATE_STATE_META[st!.state] ?? [st!.state, "neutral"];
  const pct = st!.total_bytes ? st!.progress_bytes / st!.total_bytes : 0;
  const server = m?.artifacts.find((a) => a.kind === "server" && a.platform === eff.platform);
  const docker = m?.artifacts.find((a) => a.kind === "docker");

  return (
    <div className="mx-auto max-w-4xl space-y-5" data-update-page="">
      <PageHeader title="系统更新" desc="检查发行版本、管理更新策略与查看升级进度" />
      <SectionPanel
        title="系统版本"
        description="检查发行版本并执行签名校验与安全更新"
        icon={<ArrowUpCircle />}
        badge={
          lc?.error ? (
            <StatusPill tone="danger">检查失败</StatusPill>
          ) : lc?.update_available ? (
            <StatusPill tone="accent">有可用更新</StatusPill>
          ) : m ? (
            <StatusPill tone="ok">已是最新</StatusPill>
          ) : undefined
        }
        actions={
          <>
            <Button size="sm" onClick={check} loading={busy === "check"} disabled={!eff.check_enabled || running}>
              <RefreshCw className="size-3.5" /> 检查更新
            </Button>
            {lc?.update_available && eff.deployment === "binary" && (
              <Button size="sm" onClick={() => apply(true)} loading={busy === "download"} disabled={running || st!.state === "ready"}>
                <Download className="size-3.5" /> 仅下载
              </Button>
            )}
            <Button size="sm" variant="primary" onClick={() => apply()} loading={busy === "apply"} disabled={!lc?.update_available || running || !eff.check_enabled}>
              <ArrowUpCircle className="size-3.5" /> 立即更新
            </Button>
          </>
        }
      >
        <div className="space-y-4">
          {!eff.check_enabled && (
            <InlineNote tone="warn">
              此服务器已关闭更新检查（<code>DRIVEHUB_UPDATE_CHECK=false</code>，内网/离线模式）。
            </InlineNote>
          )}
          {showUpgraded && (
            <InlineNote tone="ok" className="flex flex-wrap items-center justify-between gap-2">
              <span>服务端已更新到 {o.current_version}，刷新页面以加载新版本。</span>
              <Button size="sm" onClick={() => location.reload()}>
                <RotateCcw className="size-3.5" /> 刷新页面
              </Button>
            </InlineNote>
          )}
          {lc?.error && <InlineNote tone="danger">{lc.error}</InlineNote>}

          <FactsGrid
            cols={3}
            items={[
              {
                label: "当前版本",
                value: (
                  <span className="font-mono">
                    {o.current_version}{" "}
                    <span className="font-sans text-xs font-normal text-fg-4">
                      Web {WEB_VERSION} ({WEB_BUILD})
                    </span>
                  </span>
                ),
              },
              {
                label: "最新版本",
                value: m ? (
                  <span className="inline-flex items-center gap-1.5 font-mono">
                    {m.version}
                    {m.channel === "beta" && <StatusPill tone="warn" dot={false}>beta</StatusPill>}
                  </span>
                ) : (
                  <span className="text-fg-4">—</span>
                ),
              },
              {
                label: "上次检查",
                value: lc ? fmtTime(lc.checked_at) : "从未",
              },
              ...(m
                ? [
                    { label: "最低客户端", value: <span className="font-mono">{m.min_client_version} · API v{m.api_version}</span> },
                    ...(m.released_at ? [{ label: "发布日期", value: m.released_at.slice(0, 10) }] : []),
                  ]
                : []),
              ...(server
                ? [{ label: "安装包", value: <span className="font-mono text-xs">{eff.platform} · {fmtSize(server.size)}</span> }]
                : []),
              ...(docker?.image
                ? [{ label: "Docker 镜像", value: <span className="font-mono text-xs">{docker.image}</span> }]
                : []),
            ]}
          />
        </div>
      </SectionPanel>

      {m && (
        <SectionPanel title={`更新说明 · ${m.version}`}>
          <Notes md={m.notes} />
        </SectionPanel>
      )}

      {st!.state !== "idle" && (
        <SectionPanel
          title="更新进度"
          actions={<StatusPill tone={tone}>{label}</StatusPill>}
        >
          <div className="space-y-3 text-[13px]">
            <p>
              {st!.from_version && st!.target_version ? (
                <span className="font-mono font-medium">{st!.from_version} → {st!.target_version}</span>
              ) : null}
              <span className="ml-2 text-fg-3">{st!.message}</span>
              {offline && <span className="ml-2 text-warn">（服务重启中，自动重连…）</span>}
            </p>
            {(st!.state === "downloading" || st!.total_bytes > 0) && UPDATE_BUSY_STATES.has(st!.state) && (
              <div className="space-y-1">
                <Progress value={pct} />
                <p className="text-xs text-fg-4 tabular-nums">{fmtSize(st!.progress_bytes)} / {fmtSize(st!.total_bytes)}</p>
              </div>
            )}
            {st!.error && <InlineNote tone="danger">{st!.error}</InlineNote>}
            {st!.commands.length > 0 && (
              <div className="space-y-1.5">
                <div className="flex items-center justify-between">
                  <span className="text-fg-3">在宿主机执行：</span>
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() =>
                      navigator.clipboard
                        ?.writeText(st!.commands.filter((c) => !c.startsWith("#")).join("\n"))
                        .then(() => toast.ok("已复制"))
                    }
                  >
                    <Copy className="size-3.5" /> 复制
                  </Button>
                </div>
                <pre className="overflow-auto rounded-lg border border-line-1 bg-surface-0 p-3 font-mono text-xs leading-relaxed">
                  {st!.commands.join("\n")}
                </pre>
              </div>
            )}
            {st!.log.length > 0 && (
              <ol className="max-h-56 space-y-0.5 overflow-auto rounded-lg border border-line-1 bg-surface-0 p-3 font-mono text-xs text-fg-3">
                {st!.log.map((l, i) => {
                  const [ts, ...rest] = l.split(" ");
                  return (
                    <li key={i}>
                      <span className="text-fg-4 tabular-nums">{fmtTime(Number(ts))}</span> {rest.join(" ")}
                    </li>
                  );
                })}
              </ol>
            )}
          </div>
        </SectionPanel>
      )}

      <SectionPanel
        title="更新策略"
        icon={<Settings2 />}
        actions={
          <Button size="sm" variant="primary" onClick={save} loading={busy === "save"}>
            保存设置
          </Button>
        }
        flush
      >
        <SettingRow
          title="后台定时检查"
          description="关闭后仅在此页手动检查（内网/离线部署可在环境变量中彻底关闭）"
        >
          <SettingSwitch label="后台定时检查" checked={s.auto_check} onChange={(v) => setS({ ...s, auto_check: v })} />
        </SettingRow>

        <div className="dh-st-row space-y-4 px-4 py-4 sm:px-5">
          <fieldset className="space-y-2">
            <legend className="text-[13px] font-medium text-fg-2">更新模式</legend>
            <div className="grid gap-2.5 sm:grid-cols-3">
              {MODES.map(([k, t, d]) => (
                <label
                  key={k}
                  className={cx(
                    "cursor-pointer rounded-xl border p-3 transition-colors",
                    s.mode === k
                      ? "border-accent/55 bg-accent-soft/65"
                      : "border-line-1 bg-surface-0 hover:border-line-2 hover:bg-surface-2/60",
                  )}
                >
                  <span className="flex items-center gap-2 text-sm font-medium text-fg">
                    <input
                      type="radio"
                      name="mode"
                      value={k}
                      checked={s.mode === k}
                      onChange={() => setS({ ...s, mode: k })}
                      className="accent-[var(--accent)]"
                    />
                    {t}
                  </span>
                  <span className="mt-1 block text-xs leading-relaxed text-fg-3">{d}</span>
                </label>
              ))}
            </div>
          </fieldset>

          <div className="grid gap-3.5 sm:grid-cols-2">
            <SettingField label="维护时间窗（UTC）" caption="自动安装只在此时间段内进行；留空表示任意时间">
              <div className="flex items-center gap-2">
                <SettingInput type="time" aria-label="开始" value={s.window_start} onChange={(e) => setS({ ...s, window_start: e.target.value })} />
                <span className="text-fg-4">—</span>
                <SettingInput type="time" aria-label="结束" value={s.window_end} onChange={(e) => setS({ ...s, window_end: e.target.value })} />
              </div>
            </SettingField>
            <SettingField label="更新通道">
              <SettingSelect value={s.channel} onChange={(e) => setS({ ...s, channel: e.target.value })}>
                <option value="">默认（{eff.channel}）</option>
                <option value="stable">stable 稳定版</option>
                <option value="beta">beta 测试版</option>
              </SettingSelect>
            </SettingField>
            <SettingField label="检查间隔（小时）" caption={`默认 ${Math.round(eff.interval_secs / 360) / 10} 小时`}>
              <SettingInput
                type="number"
                min={0}
                step={0.5}
                value={s.interval_secs ? s.interval_secs / 3600 : ""}
                placeholder="默认"
                onChange={(e) => setS({ ...s, interval_secs: Math.round(Number(e.target.value) * 3600) })}
              />
            </SettingField>
            <SettingField label="更新源（清单 URL）" caption="默认 GitHub Releases；同目录需有 .sig 签名文件">
              <SettingInput value={s.source_url} placeholder={eff.source_url} onChange={(e) => setS({ ...s, source_url: e.target.value })} />
            </SettingField>
            <SettingField label="Webhook 通知" caption="发现新版本 / 成功 / 失败 / 回滚时 POST JSON">
              <SettingInput value={s.notify_webhook} placeholder="https://…" onChange={(e) => setS({ ...s, notify_webhook: e.target.value })} />
            </SettingField>
            <SettingField label="邮件通知">
              <SettingInput type="email" value={s.notify_email} placeholder="admin@example.com" onChange={(e) => setS({ ...s, notify_email: e.target.value })} />
            </SettingField>
          </div>
        </div>
      </SectionPanel>

      <SectionPanel title="部署信息" icon={<Server />}>
        <FactsGrid
          cols={2}
          items={[
            {
              label: "部署方式",
              value:
                eff.deployment === "docker" ? (
                  <span className="inline-flex items-center gap-1.5">
                    Docker
                    <StatusPill tone={eff.docker_socket ? "ok" : "warn"} dot={false}>
                      {eff.docker_socket ? "已授权 docker.sock" : "未授权 docker.sock"}
                    </StatusPill>
                  </span>
                ) : (
                  <span>二进制 · <span className="font-mono text-xs text-fg-3">{eff.platform}</span></span>
                ),
            },
            {
              label: "自动安装",
              value: (
                <StatusPill tone={eff.can_auto_install ? "ok" : "warn"}>
                  {eff.can_auto_install ? "可用" : "不可用"}
                </StatusPill>
              ),
            },
            ...(eff.deployment === "binary"
              ? [
                  { label: "程序路径", value: <span className="font-mono text-xs">{eff.exe_path ?? "—"}</span> },
                  {
                    label: "重启方式",
                    value: eff.restart === "exit" ? "exit 75 由守护进程拉起" : "exec 原地替换进程",
                  },
                ]
              : []),
            { label: "信任公钥", value: <span className="font-mono text-xs">{eff.trusted_key_ids.join("  ") || "—"}</span> },
            {
              label: "数据库备份",
              value: eff.db_backups.length ? (
                <span className="font-mono text-xs">{eff.db_backups.length} 份（最近：{eff.db_backups[0]}）</span>
              ) : (
                <span className="font-normal text-fg-3">暂无（更新前自动备份）</span>
              ),
            },
          ]}
        />
      </SectionPanel>
    </div>
  );
}
