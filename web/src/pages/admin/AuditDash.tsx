import { useEffect, useState } from "react";
import { call } from "../../lib/api";
import { fmtSize } from "../../lib/util";
import { SkChart, SkStats, SkTable } from "../../ui/r6";
import { SectionPanel } from "../../ui/settings-ui";
import { Select } from "../../ui/ui";

type Dash = {
  totals: { events: number; denied: number; failed_logins: number; active_users: number; download_bytes: number; upload_bytes: number };
  traffic: { day: string; download_bytes: number; upload_bytes: number; events: number }[];
  hot_files: { path: string; count: number; bytes: number }[];
  top_shares: { id: number; code: string; name: string; owner: string; visits: number; downloads: number; bytes: number }[];
  alerts: { id: number; time: string; rule: string; user: string; ip: string; message: string }[];
};

/** Audit dashboard: traffic, hot files, share ranking, anomalies. */
export function AuditDash() {
  const [d, setD] = useState<Dash | null>(null);
  const [days, setDays] = useState(7);
  useEffect(() => void call<Dash>("GET", `/api/admin/audit/dashboard?days=${days}`).then(setD).catch(() => {}), [days]);
  if (!d) {
    return (
      <div className="space-y-4">
        <SkStats n={4} />
        <div className="grid gap-4 lg:grid-cols-2">
          <div className="dh-st-panel p-5"><SkChart h={128} /></div>
          <SkTable cols={[3, 2, 2]} rows={5} />
        </div>
      </div>
    );
  }
  const max = Math.max(1, ...d.traffic.map((t) => t.download_bytes + t.upload_bytes));
  return (
    <div className="space-y-4">
      <div className="ctl-sm flex flex-wrap items-center justify-between gap-2">
        <div>
          <h2 className="text-base font-semibold tracking-tight text-fg">审计概览</h2>
          <p className="mt-0.5 text-[13px] text-fg-3 tabular-nums">
            事件 {d.totals.events} · 活跃用户 {d.totals.active_users} · 下载 {fmtSize(d.totals.download_bytes)} · 上传 {fmtSize(d.totals.upload_bytes)} · 拒绝 {d.totals.denied} · 登录失败 {d.totals.failed_logins}
          </p>
        </div>
        <Select size="sm" value={String(days)} onChange={(e) => setDays(Number(e.target.value))} aria-label="时间范围">
          {[1, 7, 30, 90].map((n) => <option key={n} value={String(n)}>近 {n} 天</option>)}
        </Select>
      </div>

      <div className="grid gap-4 lg:grid-cols-[1.5fr_1fr]">
        <SectionPanel
          title="每日流量"
          actions={
            <span className="flex items-center gap-3 text-xs text-fg-4">
              <span className="inline-flex items-center gap-1"><i className="size-2 rounded-xs bg-accent" />下载</span>
              <span className="inline-flex items-center gap-1"><i className="size-2 rounded-xs bg-fg/30" />上传</span>
            </span>
          }
        >
          <div className="flex h-36 items-end gap-1.5 border-b border-line-1 pb-1" role="img" aria-label="每日流量">
            {d.traffic.map((t) => (
              <div
                key={t.day}
                className="flex h-full flex-1 max-w-12 flex-col justify-end gap-0.5"
                title={`${t.day} 下载 ${fmtSize(t.download_bytes)} 上传 ${fmtSize(t.upload_bytes)}`}
              >
                <div className="rounded-t-xs bg-accent/80" style={{ height: `${(t.download_bytes / max) * 100}%` }} />
                <div className="rounded-b-xs bg-fg/25" style={{ height: `${(t.upload_bytes / max) * 100}%` }} />
              </div>
            ))}
          </div>
        </SectionPanel>

        <SectionPanel title="热门文件">
          {d.hot_files.length === 0 ? (
            <p className="text-[13px] text-fg-3">暂无记录</p>
          ) : (
            <ol className="space-y-2 text-[13px]">
              {d.hot_files.map((h) => (
                <li key={h.path} className="flex items-center gap-3">
                  <span className="min-w-0 flex-1 truncate font-mono text-xs text-fg-2">{h.path}</span>
                  <span className="shrink-0 text-xs text-fg-3 tabular-nums">{h.count} 次</span>
                </li>
              ))}
            </ol>
          )}
        </SectionPanel>
      </div>

      <div className="grid gap-4 lg:grid-cols-2">
        <SectionPanel title="分享排行">
          {d.top_shares.length === 0 ? (
            <p className="text-[13px] text-fg-3">暂无记录</p>
          ) : (
            <ol className="space-y-2 text-[13px]">
              {d.top_shares.map((s) => (
                <li key={s.id} className="flex items-center gap-3">
                  <span className="min-w-0 flex-1 truncate text-fg">
                    {s.name} <span className="text-fg-4">({s.owner})</span>
                  </span>
                  <span className="shrink-0 text-xs text-fg-3 tabular-nums">
                    访问 {s.visits} · 下载 {s.downloads}
                  </span>
                </li>
              ))}
            </ol>
          )}
        </SectionPanel>

        <SectionPanel title="异常事件与告警">
          {d.alerts.length === 0 ? (
            <p className="text-[13px] text-fg-3">暂无告警</p>
          ) : (
            <ul className="space-y-1.5 text-[13px]">
              {d.alerts.map((a) => (
                <li key={a.id} className="flex flex-wrap gap-x-2">
                  <span className="font-mono text-xs text-fg-4 tabular-nums">{a.time.replace("T", " ").slice(0, 16)}</span>
                  <span className="font-medium text-fg">{a.rule}</span>
                  <span className="text-fg-3">{a.message}</span>
                </li>
              ))}
            </ul>
          )}
        </SectionPanel>
      </div>
    </div>
  );
}
