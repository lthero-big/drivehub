import { useEffect, useState } from "react";
import { ArrowUpRight } from "lucide-react";
import { call, client, ok, type AuditRow, type TaskInfo, type VersionInfo } from "../../lib/api";
import { cx, fmtTime } from "../../lib/util";
import { PageSkeleton } from "../../ui/r6";
import { FactsGrid, SectionPanel, StatusPill } from "../../ui/settings-ui";
import { PageHeader } from "../../ui/ui";
import { AuditDash } from "./AuditDash";

function StatTile({
  label,
  value,
  meta,
  href,
  alert,
}: {
  label: string;
  value: number | string;
  meta: string;
  href: string;
  alert?: boolean;
}) {
  return (
    <a
      href={href}
      className="dh-st-panel card-lift group flex flex-col justify-between p-4 sm:p-5 active:scale-[0.99]"
    >
      <div className="flex items-center justify-between gap-2">
        <span className="text-[13px] font-medium text-fg-3">{label}</span>
        <ArrowUpRight className="size-4 text-fg-4 transition-colors group-hover:text-fg" aria-hidden="true" />
      </div>
      <div className="mt-3 flex items-baseline gap-2">
        <span
          className={cx(
            "text-[28px] leading-none font-semibold tracking-tight tabular-nums sm:text-[32px]",
            alert ? "text-danger" : "text-fg",
          )}
        >
          {value}
        </span>
      </div>
      <span className="mt-2 block text-xs text-fg-4 tabular-nums">{meta}</span>
    </a>
  );
}

export function DashboardPage() {
  const [d, setD] = useState<{
    mounts: number;
    enabledMounts: number;
    users: number;
    tasks: TaskInfo[];
    audit: AuditRow[];
    denied: AuditRow[];
    ver?: VersionInfo;
  } | null>(null);

  useEffect(() => {
    Promise.all([
      ok(client.GET("/api/mounts")),
      call<unknown[]>("GET", "/api/admin/users"),
      ok(client.GET("/api/tasks", { params: { query: { limit: 50 } } })),
      call<AuditRow[]>("GET", "/api/admin/audit?limit=200"),
      call<AuditRow[]>("GET", "/api/admin/audit?limit=200&denied=true"),
      ok(client.GET("/api/version")),
    ])
      .then(([m, u, t, a, dn, v]) =>
        setD({
          mounts: m.length,
          enabledMounts: m.filter((x) => x.enabled !== false).length,
          users: u.length,
          tasks: t,
          audit: a,
          denied: dn,
          ver: v,
        }),
      )
      .catch(() => {});
  }, []);

  if (!d) return <PageSkeleton kind="dashboard" />;

  const since = Date.now() / 1000 - 86400;
  const active = d.tasks.filter((t) => t.status === "running" || t.status === "pending").length;
  const denied24h = d.denied.filter((r) => r.ts >= since).length;
  const buckets = Array.from(
    { length: 24 },
    (_, i) => d.audit.filter((r) => r.ts >= since + i * 3600 && r.ts < since + (i + 1) * 3600).length,
  );
  const total24h = buckets.reduce((sum, n) => sum + n, 0);
  const max = Math.max(1, ...buckets);

  return (
    <div className="space-y-5" data-dashboard-page="">
      <PageHeader title="仪表盘" desc="存储、用户与近 24 小时运行概览" />

      {/* 4 restrained numeric stat cards (label + tabular figure + comparison/context) */}
      <div className="grid grid-cols-2 gap-3.5 lg:grid-cols-4">
        <StatTile
          label="挂载点"
          value={d.mounts}
          meta={`已启用 ${d.enabledMounts} / ${d.mounts}`}
          href="#/admin/mounts"
        />
        <StatTile
          label="用户"
          value={d.users}
          meta="已注册账号总数"
          href="#/admin/users"
        />
        <StatTile
          label="进行中的任务"
          value={active}
          meta={active > 0 ? "队列处理中" : "当前空闲"}
          href="#/tasks"
        />
        <StatTile
          label="24h 拒绝访问"
          value={denied24h}
          meta={denied24h > 0 ? "建议复核审计日志" : "近 24 小时无异常"}
          href="#/admin/audit"
          alert={denied24h > 0}
        />
      </div>

      {/* Asymmetric visual hierarchy: dominant 24h chart vs compact version facts */}
      <div className="grid gap-4 lg:grid-cols-[2.2fr_1fr]">
        <SectionPanel
          title="近 24 小时操作"
          description={`共记录 ${total24h} 次操作，按小时聚合`}
          actions={
            <span className="font-mono text-xs text-fg-4 tabular-nums">
              峰值 {max === 1 && total24h === 0 ? 0 : max} 次/h
            </span>
          }
        >
          <div
            className="relative flex h-44 items-end gap-1.5 border-b border-line-1 pt-4 pb-1"
            role="img"
            aria-label="每小时操作次数柱状图"
          >
            {/* Quiet horizontal reference rules */}
            <span aria-hidden className="pointer-events-none absolute inset-x-0 top-1/3 border-t border-dashed border-line-1" />
            <span aria-hidden className="pointer-events-none absolute inset-x-0 top-2/3 border-t border-dashed border-line-1" />
            {buckets.map((b, i) => {
              const isPeak = b > 0 && b === max;
              return (
                <div
                  key={i}
                  title={`前 ${24 - i} 小时：${b} 次`}
                  className={cx(
                    "relative z-[1] flex-1 rounded-t-sm transition-colors duration-150",
                    isPeak ? "bg-accent" : b > 0 ? "bg-fg/22 hover:bg-accent/75" : "bg-surface-2",
                  )}
                  style={{ height: `${b ? Math.max(6, (b / max) * 100) : 2}%` }}
                />
              );
            })}
          </div>
          <div className="mt-2 flex justify-between font-mono text-xs text-fg-4 tabular-nums">
            <span>-24h</span>
            <span>-12h</span>
            <span>现在</span>
          </div>
        </SectionPanel>

        <SectionPanel title="服务版本" description="运行时与客户端兼容基线">
          <FactsGrid
            cols={2}
            items={[
              { label: "服务端", value: <span className="font-mono">{d.ver?.server_version ?? "—"}</span> },
              { label: "API 协议", value: <span className="font-mono">{d.ver ? `v${d.ver.api_version}` : "—"}</span> },
              { label: "最低 Web", value: <span className="font-mono">{d.ver?.min_web_version ?? "—"}</span> },
              { label: "最低 App", value: <span className="font-mono">{d.ver?.min_app_version ?? "—"}</span> },
            ]}
          />
        </SectionPanel>
      </div>

      <AuditDash />

      <SectionPanel
        title="最近活动"
        actions={
          <a
            href="#/admin/audit"
            className="btn-key inline-flex h-8 items-center rounded-lg border border-line-2 bg-surface-0 px-3 text-xs font-medium text-fg-2 hover:border-line-3 hover:text-fg"
          >
            查看全部
          </a>
        }
        flush
      >
        {d.audit.length === 0 ? (
          <p className="px-5 py-6 text-sm text-fg-3">暂无活动记录</p>
        ) : (
          <ul className="divide-y divide-line-1 text-[13px]">
            {d.audit.slice(0, 12).map((r) => (
              <li key={r.id} className="flex items-center gap-3 px-4 py-2.5 sm:px-5">
                {r.allowed ? (
                  <span className="w-11 shrink-0 text-xs text-fg-4">允许</span>
                ) : (
                  <StatusPill tone="danger" dot={false}>拒绝</StatusPill>
                )}
                <span className="shrink-0 font-medium text-fg">{r.username}</span>
                <span className="shrink-0 text-fg-3">{r.action}</span>
                <span className="min-w-0 flex-1 truncate font-mono text-xs text-fg-2">{r.path}</span>
                <span className="shrink-0 text-xs text-fg-4 tabular-nums">{fmtTime(r.ts)}</span>
              </li>
            ))}
          </ul>
        )}
      </SectionPanel>
    </div>
  );
}
