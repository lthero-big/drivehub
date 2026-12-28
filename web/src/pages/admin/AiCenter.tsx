import { useCallback, useEffect, useMemo, useState } from "react";
import {
  AlertTriangle,
  BarChart3,
  Loader2,
  RefreshCw,
  RotateCcw,
  ScrollText,
  ShieldAlert,
  SlidersHorizontal,
} from "lucide-react";
import { AiProviderIcon } from "../../components/AiProviderIcon";
import {
  aiAdmin,
  type AiBudgetPatch,
  type AiLogsResp,
  type AiSettingsView,
  type AiUsageLogItem,
  type AiUsageResp,
} from "../../lib/gallery";
import { go } from "../../lib/router";
import { cx, errMsg, fmtTime } from "../../lib/util";
import { Sk, SkChart, SkTable } from "../../ui/r6";
import {
  InlineNote,
  SectionPanel,
  SettingField,
  SettingInput,
  SettingSelect,
  SettingSwitch,
  StatusPill,
} from "../../ui/settings-ui";
import { Button, Empty, IconButton, Modal, PageHeader, Tabs, toast } from "../../ui/ui";
import { AiSettingsPanel } from "./AiSettingsPanel";

type AiCenterTab = "usage" | "models" | "logs";
type UsageRange = "today" | "7d" | "30d" | "all";
type TrendMetric = "cost" | "tokens" | "requests";

const TASK_TYPE_LABELS: Record<string, string> = {
  caption: "图像解读",
  embed_image: "图像向量",
  embed_text: "检索向量",
  test: "连通探测",
};

const RANGE_OPTIONS: { id: UsageRange; label: string }[] = [
  { id: "today", label: "今日" },
  { id: "7d", label: "近 7 天" },
  { id: "30d", label: "近 30 天" },
  { id: "all", label: "全部" },
];

const TASK_FILTER_OPTIONS = [
  { id: "all", label: "全部" },
  { id: "caption", label: "图像解读" },
  { id: "embed", label: "向量检索" },
];

function fmtUsd(v: number): string {
  if (!Number.isFinite(v) || v <= 0) return "$0.00";
  if (v < 0.0001) return "<$0.0001";
  if (v < 0.01) return `$${v.toFixed(4)}`;
  if (v < 1) return `$${v.toFixed(3)}`;
  return `$${v.toFixed(2)}`;
}

function fmtTokens(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 10_000) return `${(n / 1_000).toFixed(1)}K`;
  return n.toLocaleString("en-US");
}

function statusBadgeTone(st: string): "ok" | "danger" | "warn" {
  if (st === "ok") return "ok";
  if (st === "budget_blocked") return "warn";
  return "danger";
}

function statusLabel(st: string): string {
  if (st === "ok") return "成功";
  if (st === "budget_blocked") return "预算熔断";
  return "失败";
}

function BudgetProgressRow({
  label,
  spent,
  limit,
  usedPct,
  alertPct,
  hardStop,
}: {
  label: string;
  spent: number;
  limit: number | null | undefined;
  usedPct: number | null | undefined;
  alertPct: number;
  hardStop: boolean;
}) {
  const hasLimit = limit != null && limit > 0;
  const pct = hasLimit ? Math.min(100, Math.max(0, usedPct ?? 0)) : 0;
  const overHard = hasLimit && spent >= limit;
  const overAlert = hasLimit && (usedPct ?? 0) >= alertPct;

  return (
    <div className="space-y-1.5">
      <div className="flex flex-wrap items-baseline justify-between gap-2 text-[13px]">
        <span className="font-medium text-fg-2">{label}</span>
        <span className="font-mono text-[13px] text-fg tabular-nums">
          <strong>{fmtUsd(spent)}</strong>
          <span className="text-fg-4"> / {hasLimit ? fmtUsd(limit) : "未设上限"}</span>
          {hasLimit && (
            <span
              className={cx(
                "ml-2 text-[12px] font-medium",
                overHard ? "text-danger" : overAlert ? "text-warn" : "text-fg-3",
              )}
            >
              {(usedPct ?? 0).toFixed(1)}%
            </span>
          )}
        </span>
      </div>
      <div className="relative h-2.5 w-full overflow-hidden rounded-full bg-surface-2">
        <div
          style={{
            transform: `scaleX(${hasLimit ? pct / 100 : 0})`,
            transformOrigin: "left center",
          }}
          className={cx(
            "h-full w-full rounded-full transition-transform duration-300",
            overHard ? "bg-danger" : overAlert ? "bg-warn" : "bg-accent",
          )}
        />
        {hasLimit && alertPct > 0 && alertPct < 100 && (
          <span
            aria-hidden="true"
            title={`预警线 ${alertPct}%`}
            style={{ left: `${alertPct}%` }}
            className="absolute top-0 bottom-0 w-0.5 bg-fg/45"
          />
        )}
      </div>
      {hasLimit && (
        <div className="flex items-center justify-between text-[11px] text-fg-4 tabular-nums">
          <span>预警刻度 {alertPct}%</span>
          <span>100% {hardStop ? "自动熔断" : "仅告警"}</span>
        </div>
      )}
    </div>
  );
}

/**
 * Independent DriveHub AI Center (`#/admin/ai`).
 * Three segmented tabs: 用量与预算 | 模型与通道 | 调用日志.
 */
export function AiCenterPage({ tab }: { tab?: string }) {
  const activeTab: AiCenterTab =
    tab === "models" || tab === "logs" || tab === "usage" ? tab : "usage";

  const [settings, setSettings] = useState<AiSettingsView | null>(null);
  const [usage, setUsage] = useState<AiUsageResp | null>(null);
  const [usageLoading, setUsageLoading] = useState(true);
  const [range, setRange] = useState<UsageRange>("30d");
  const [taskFilter, setTaskFilter] = useState("all");
  const [modelFilter, setModelFilter] = useState("all");
  const [trendMetric, setTrendMetric] = useState<TrendMetric>("cost");

  // Logs tab state
  const [logs, setLogs] = useState<AiLogsResp | null>(null);
  const [logsLoading, setLogsLoading] = useState(false);
  const [logStatusFilter, setLogStatusFilter] = useState("all");
  const [logTaskFilter, setLogTaskFilter] = useState("all");
  const [failedPreview, setFailedPreview] = useState<AiUsageLogItem[]>([]);
  const [retryingIds, setRetryingIds] = useState<Set<number>>(() => new Set());
  const [batchRetrying, setBatchRetrying] = useState(false);

  // Quick budget edit modal
  const [budgetModalOpen, setBudgetModalOpen] = useState(false);
  const [dailyLimitInput, setDailyLimitInput] = useState("");
  const [monthlyLimitInput, setMonthlyLimitInput] = useState("");
  const [alertPctInput, setAlertPctInput] = useState("80");
  const [hardStopInput, setHardStopInput] = useState(true);
  const [savingBudget, setSavingBudget] = useState(false);

  const loadUsage = useCallback(async () => {
    setUsageLoading(true);
    try {
      const [u, failed] = await Promise.all([
        aiAdmin.getUsage({
          range,
          task_type: taskFilter,
          model: modelFilter,
        }),
        aiAdmin.getLogs({ limit: 8, status: "error" }),
      ]);
      setUsage(u);
      setFailedPreview(failed.items);
    } catch (err) {
      toast.err(errMsg(err));
    } finally {
      setUsageLoading(false);
    }
  }, [range, taskFilter, modelFilter]);

  const loadLogs = useCallback(async () => {
    setLogsLoading(true);
    try {
      const resp = await aiAdmin.getLogs({
        limit: 100,
        status: logStatusFilter,
        task_type: logTaskFilter,
      });
      setLogs(resp);
    } catch (err) {
      toast.err(errMsg(err));
    } finally {
      setLogsLoading(false);
    }
  }, [logStatusFilter, logTaskFilter]);

  useEffect(() => {
    aiAdmin
      .getSettings()
      .then(setSettings)
      .catch(() => {});
  }, []);

  useEffect(() => {
    if (activeTab === "usage") {
      void loadUsage();
    }
  }, [activeTab, loadUsage]);

  useEffect(() => {
    if (activeTab === "logs") {
      void loadLogs();
    }
  }, [activeTab, loadLogs]);

  const openBudgetModal = () => {
    const b = usage?.budget ?? settings?.budget;
    setDailyLimitInput(b?.daily_limit_usd != null ? String(b.daily_limit_usd) : "");
    setMonthlyLimitInput(b?.monthly_limit_usd != null ? String(b.monthly_limit_usd) : "");
    setAlertPctInput(String(b?.alert_threshold_pct ?? 80));
    setHardStopInput(b?.hard_stop ?? true);
    setBudgetModalOpen(true);
  };

  const handleSaveBudget = async (e: React.FormEvent) => {
    e.preventDefault();
    if (savingBudget) return;
    const alertPct = Number.parseInt(alertPctInput, 10);
    if (!Number.isFinite(alertPct) || alertPct < 1 || alertPct > 100) {
      toast.err("预警阈值须在 1% – 100% 之间");
      return;
    }
    const patch: AiBudgetPatch = {
      alert_threshold_pct: alertPct,
      hard_stop: hardStopInput,
    };
    const dStr = dailyLimitInput.trim();
    if (!dStr) {
      patch.clear_daily_limit = true;
    } else {
      const d = Number.parseFloat(dStr);
      if (!Number.isFinite(d) || d < 0) {
        toast.err("日预算上限须为有效数字");
        return;
      }
      patch.daily_limit_usd = d;
    }
    const mStr = monthlyLimitInput.trim();
    if (!mStr) {
      patch.clear_monthly_limit = true;
    } else {
      const m = Number.parseFloat(mStr);
      if (!Number.isFinite(m) || m < 0) {
        toast.err("月预算上限须为有效数字");
        return;
      }
      patch.monthly_limit_usd = m;
    }

    setSavingBudget(true);
    try {
      const updated = await aiAdmin.putSettings({ budget: patch });
      setSettings(updated);
      setBudgetModalOpen(false);
      toast.ok("预算与熔断策略已更新");
      await loadUsage();
    } catch (err) {
      toast.err(errMsg(err));
    } finally {
      setSavingBudget(false);
    }
  };

  const retryLogIds = async (ids: number[]) => {
    if (!ids.length) return;
    if (ids.length === 1) {
      setRetryingIds((prev) => new Set(prev).add(ids[0]));
    } else {
      setBatchRetrying(true);
    }
    try {
      const resp = await aiAdmin.retryLogs(ids);
      if (resp.succeeded > 0 && resp.failed === 0) {
        toast.ok(`重试成功（${resp.succeeded}/${resp.total}）`);
      } else if (resp.succeeded > 0) {
        toast.info(`部分重试成功（成功 ${resp.succeeded}，失败 ${resp.failed}）`);
      } else {
        const firstErr = resp.results.find((r) => r.error)?.error;
        toast.err(firstErr ? `重试失败：${firstErr}` : "重试未成功");
      }
      if (activeTab === "usage") await loadUsage();
      if (activeTab === "logs") await loadLogs();
    } catch (err) {
      toast.err(errMsg(err));
    } finally {
      if (ids.length === 1) {
        setRetryingIds((prev) => {
          const next = new Set(prev);
          next.delete(ids[0]);
          return next;
        });
      } else {
        setBatchRetrying(false);
      }
    }
  };

  const availableModels = useMemo(() => {
    const set = new Set<string>();
    for (const m of usage?.by_model ?? []) set.add(m.model);
    if (modelFilter !== "all") set.add(modelFilter);
    return Array.from(set);
  }, [usage, modelFilter]);

  const dailyMax = useMemo(() => {
    const pts = usage?.daily ?? [];
    if (!pts.length) return 1;
    const m = Math.max(
      ...pts.map((p) =>
        trendMetric === "cost"
          ? p.estimated_cost_usd
          : trendMetric === "tokens"
            ? p.total_tokens
            : p.requests,
      ),
    );
    return m > 0 ? m : 1;
  }, [usage, trendMetric]);

  const retryableLogIds = useMemo(
    () =>
      (logs?.items ?? [])
        .filter(
          (l) =>
            l.status !== "ok" &&
            l.gallery_id != null &&
            Boolean(l.photo_rel) &&
            (l.task_type === "caption" || l.task_type === "embed_image"),
        )
        .map((l) => l.id),
    [logs],
  );

  return (
    <div className="mx-auto max-w-6xl space-y-5" data-ai-center>
      <PageHeader
        title="AI 中心"
        desc="多商家模型调度、上游实时拉取、Token 与费用监控，以及日/月预算熔断保护"
        actions={
          <div className="flex items-center gap-2">
            {settings && (
              <StatusPill tone={settings.vision_configured && settings.embedding_configured ? "ok" : "warn"}>
                {settings.vision_configured && settings.embedding_configured
                  ? "双通道就绪"
                  : settings.vision_configured || settings.embedding_configured
                    ? "部分就绪"
                    : "待配置"}
              </StatusPill>
            )}
            <IconButton
              size="sm"
              label="刷新数据"
              onClick={() => {
                if (activeTab === "usage") void loadUsage();
                else if (activeTab === "logs") void loadLogs();
                else void aiAdmin.getSettings().then(setSettings);
              }}
            >
              <RefreshCw className="size-4" />
            </IconButton>
          </div>
        }
      />

      {/* Segmented Top Tabs */}
      <Tabs<AiCenterTab>
        value={activeTab}
        onChange={(next) => go(next === "usage" ? "#/admin/ai" : `#/admin/ai/${next}`)}
        tabs={[
          { id: "usage", label: "用量与预算", icon: <BarChart3 className="size-4" /> },
          { id: "models", label: "模型与通道", icon: <SlidersHorizontal className="size-4" /> },
          { id: "logs", label: "调用日志", icon: <ScrollText className="size-4" /> },
        ]}
      />

      {/* ==================== TAB 1: 用量与预算 ==================== */}
      {activeTab === "usage" && (
        <div className="space-y-4" data-ai-tab="usage">
          {/* Stale Index Banner on Usage Tab too */}
          {settings && settings.stale_embedding_count > 0 && (
            <InlineNote tone="warn">
              检测到 <strong className="font-mono tabular-nums">{settings.stale_embedding_count}</strong> 条旧向量索引与当前模型不一致，
              <button
                type="button"
                onClick={() => go("#/galleries")}
                className="ml-1 font-medium text-accent underline underline-offset-2"
              >
                前往公开相册重建索引
              </button>
              。
            </InlineNote>
          )}

          {/* Filter Toolbar (Google AI Studio + Cursor style) */}
          <div className="flex flex-wrap items-center justify-between gap-2.5 rounded-2xl border border-line-2 bg-surface-1 px-3.5 py-2.5">
            <div className="flex flex-wrap items-center gap-2">
              <div className="inline-flex rounded-lg border border-line-2 bg-surface-0 p-0.5" role="group" aria-label="时间范围">
                {RANGE_OPTIONS.map((r) => (
                  <button
                    key={r.id}
                    type="button"
                    data-ai-range={r.id}
                    onClick={() => setRange(r.id)}
                    className={cx(
                      "rounded-md px-2.5 py-1 text-[12.5px] font-medium transition-colors",
                      range === r.id ? "bg-surface-1 text-fg shadow-elev-1" : "text-fg-3 hover:text-fg",
                    )}
                  >
                    {r.label}
                  </button>
                ))}
              </div>

              <div className="inline-flex rounded-lg border border-line-2 bg-surface-0 p-0.5" role="group" aria-label="任务类型">
                {TASK_FILTER_OPTIONS.map((t) => (
                  <button
                    key={t.id}
                    type="button"
                    data-ai-task-filter={t.id}
                    onClick={() => setTaskFilter(t.id)}
                    className={cx(
                      "rounded-md px-2.5 py-1 text-[12.5px] font-medium transition-colors",
                      taskFilter === t.id ? "bg-surface-1 text-fg shadow-elev-1" : "text-fg-3 hover:text-fg",
                    )}
                  >
                    {t.label}
                  </button>
                ))}
              </div>
            </div>

            <div className="flex items-center gap-2">
              <div className="w-44">
                <SettingSelect
                  value={modelFilter}
                  onChange={(e) => setModelFilter(e.target.value)}
                  aria-label="按模型筛选"
                  className="min-h-8 py-1 text-[12.5px]"
                >
                  <option value="all">全部模型</option>
                  {availableModels.map((m) => (
                    <option key={m} value={m}>
                      {m}
                    </option>
                  ))}
                </SettingSelect>
              </div>
            </div>
          </div>

          {/* Top Dual Area: Budget Progress + 4 Core Stat Cards */}
          {usageLoading && !usage ? (
            <div className="grid grid-cols-1 gap-4 lg:grid-cols-12">
              <Sk className="h-44 rounded-2xl lg:col-span-5" />
              <div className="grid grid-cols-2 gap-3 lg:col-span-7">
                <Sk className="h-20 rounded-2xl" />
                <Sk className="h-20 rounded-2xl" />
                <Sk className="h-20 rounded-2xl" />
                <Sk className="h-20 rounded-2xl" />
              </div>
            </div>
          ) : usage ? (
            <>
              <div className="grid grid-cols-1 gap-4 lg:grid-cols-12">
                {/* Budget & Hard-stop Panel */}
                <SectionPanel
                  className="lg:col-span-5"
                  title="日 / 月预算与熔断"
                  badge={
                    usage.budget.blocked ? (
                      <StatusPill tone="danger">已熔断</StatusPill>
                    ) : usage.budget.warning ? (
                      <StatusPill tone="warn">接近上限</StatusPill>
                    ) : (
                      <StatusPill tone="ok">{usage.budget.hard_stop ? "保护开启" : "仅监控"}</StatusPill>
                    )
                  }
                  actions={
                    <Button size="sm" variant="outline" onClick={openBudgetModal} data-ai-edit-budget>
                      编辑预算
                    </Button>
                  }
                >
                  <div className="space-y-4">
                    <BudgetProgressRow
                      label="本月累计估算费用"
                      spent={usage.budget.monthly_spent_usd}
                      limit={usage.budget.monthly_limit_usd}
                      usedPct={usage.budget.monthly_used_pct}
                      alertPct={usage.budget.alert_threshold_pct}
                      hardStop={usage.budget.hard_stop}
                    />
                    <BudgetProgressRow
                      label="今日估算费用"
                      spent={usage.budget.daily_spent_usd}
                      limit={usage.budget.daily_limit_usd}
                      usedPct={usage.budget.daily_used_pct}
                      alertPct={usage.budget.alert_threshold_pct}
                      hardStop={usage.budget.hard_stop}
                    />
                  </div>
                </SectionPanel>

                {/* 4 Quiet Tabular KPI Cards */}
                <div className="grid grid-cols-2 gap-3 lg:col-span-7">
                  <div className="flex flex-col justify-between rounded-2xl border border-line-2 bg-surface-1 p-4">
                    <span className="text-[12px] font-medium text-fg-3">区间估算费用</span>
                    <p className="mt-2 font-mono text-[24px] font-semibold tracking-tight text-fg tabular-nums" data-ai-kpi-cost>
                      {fmtUsd(usage.summary.estimated_cost_usd)}
                    </p>
                    <span className="mt-1 text-[12px] text-fg-4 tabular-nums">
                      图片 {usage.summary.image_count.toLocaleString("en-US")} 张
                    </span>
                  </div>

                  <div className="flex flex-col justify-between rounded-2xl border border-line-2 bg-surface-1 p-4">
                    <span className="text-[12px] font-medium text-fg-3">总 Token 消耗</span>
                    <p className="mt-2 font-mono text-[24px] font-semibold tracking-tight text-fg tabular-nums" data-ai-kpi-tokens>
                      {fmtTokens(usage.summary.total_tokens)}
                    </p>
                    <span className="mt-1 font-mono text-[11.5px] text-fg-4 tabular-nums">
                      入 {fmtTokens(usage.summary.input_tokens)} · 出 {fmtTokens(usage.summary.output_tokens)}
                    </span>
                  </div>

                  <div className="flex flex-col justify-between rounded-2xl border border-line-2 bg-surface-1 p-4">
                    <span className="text-[12px] font-medium text-fg-3">总调用次数</span>
                    <p className="mt-2 font-mono text-[24px] font-semibold tracking-tight text-fg tabular-nums" data-ai-kpi-requests>
                      {usage.summary.total_requests.toLocaleString("en-US")}
                    </p>
                    <span className="mt-1 text-[12px] text-fg-4 tabular-nums">
                      失败 {usage.summary.error_requests} · 熔断 {usage.summary.blocked_requests}
                    </span>
                  </div>

                  <div className="flex flex-col justify-between rounded-2xl border border-line-2 bg-surface-1 p-4">
                    <span className="text-[12px] font-medium text-fg-3">调用成功率</span>
                    <p className="mt-2 font-mono text-[24px] font-semibold tracking-tight text-fg tabular-nums">
                      {usage.summary.success_rate.toFixed(1)}%
                    </p>
                    <span className="mt-1 font-mono text-[12px] text-fg-4 tabular-nums">
                      平均耗时 {usage.summary.avg_latency_ms} ms
                    </span>
                  </div>
                </div>
              </div>

              {/* Middle: Daily Trend Chart + Per-Model Breakdown */}
              <div className="grid grid-cols-1 gap-4 lg:grid-cols-12">
                <SectionPanel
                  className="lg:col-span-7"
                  title="按日消耗趋势"
                  actions={
                    <div className="inline-flex rounded-lg border border-line-2 bg-surface-0 p-0.5">
                      {(
                        [
                          ["cost", "费用"],
                          ["tokens", "Token"],
                          ["requests", "次数"],
                        ] as const
                      ).map(([id, label]) => (
                        <button
                          key={id}
                          type="button"
                          onClick={() => setTrendMetric(id)}
                          className={cx(
                            "rounded-md px-2 py-0.5 text-[12px] font-medium transition-colors",
                            trendMetric === id ? "bg-surface-1 text-fg shadow-elev-1" : "text-fg-3 hover:text-fg",
                          )}
                        >
                          {label}
                        </button>
                      ))}
                    </div>
                  }
                >
                  {usage.daily.length === 0 ? (
                    <div className="flex h-40 items-center justify-center text-[13px] text-fg-4">
                      当前时间范围内暂无 AI 调用记录
                    </div>
                  ) : (
                    <div className="space-y-2" data-ai-trend-chart>
                      <div className="flex h-40 items-end gap-1 pt-2">
                        {usage.daily.map((pt) => {
                          const val =
                            trendMetric === "cost"
                              ? pt.estimated_cost_usd
                              : trendMetric === "tokens"
                                ? pt.total_tokens
                                : pt.requests;
                          const hPct = val > 0 ? Math.max(6, Math.round((val / dailyMax) * 100)) : 2;
                          const tip = `${pt.day} · 费用 ${fmtUsd(pt.estimated_cost_usd)} · ${fmtTokens(pt.total_tokens)} tokens · ${pt.requests} 次`;
                          return (
                            <div
                              key={pt.day}
                              title={tip}
                              className="group flex h-full min-w-0 flex-1 flex-col items-center justify-end"
                            >
                              <div
                                style={{ height: `${hPct}%` }}
                                className={cx(
                                  "w-full max-w-7 rounded-t-md transition-opacity",
                                  val > 0 ? "bg-accent/80 group-hover:bg-accent" : "bg-surface-2",
                                )}
                              />
                            </div>
                          );
                        })}
                      </div>
                      <div className="flex items-center justify-between font-mono text-[11px] text-fg-4 tabular-nums">
                        <span>{usage.daily[0]?.day}</span>
                        <span>
                          峰值：
                          {trendMetric === "cost"
                            ? fmtUsd(dailyMax)
                            : trendMetric === "tokens"
                              ? `${fmtTokens(dailyMax)} tok`
                              : `${dailyMax} 次`}
                        </span>
                        <span>{usage.daily[usage.daily.length - 1]?.day}</span>
                      </div>
                    </div>
                  )}
                </SectionPanel>

                <SectionPanel className="lg:col-span-5" title="按模型消耗占比">
                  {usage.by_model.length === 0 ? (
                    <div className="flex h-40 items-center justify-center text-[13px] text-fg-4">
                      暂无模型消耗数据
                    </div>
                  ) : (
                    <div className="space-y-3" data-ai-by-model>
                      {usage.by_model.map((m) => {
                        const share =
                          usage.summary.total_tokens > 0
                            ? Math.round((m.total_tokens / usage.summary.total_tokens) * 100)
                            : usage.summary.total_requests > 0
                              ? Math.round((m.requests / usage.summary.total_requests) * 100)
                              : 0;
                        return (
                          <div key={`${m.provider}:${m.model}`} className="space-y-1">
                            <div className="flex items-center justify-between gap-2 text-[12.5px]">
                              <span className="inline-flex min-w-0 items-center gap-1.5">
                                <AiProviderIcon provider={m.provider} size={16} />
                                <span className="truncate font-mono font-medium text-fg">{m.model}</span>
                              </span>
                              <span className="shrink-0 font-mono text-fg-2 tabular-nums">
                                {fmtUsd(m.estimated_cost_usd)} · {fmtTokens(m.total_tokens)}
                              </span>
                            </div>
                            <div className="h-1.5 w-full overflow-hidden rounded-full bg-surface-2">
                              <div
                                style={{
                                  transform: `scaleX(${Math.max(0.02, share / 100)})`,
                                  transformOrigin: "left center",
                                }}
                                className="h-full w-full rounded-full bg-accent/80"
                              />
                            </div>
                            <div className="flex items-center justify-between text-[11px] text-fg-4 tabular-nums">
                              <span>
                                调用 {m.requests} 次（入 {fmtTokens(m.input_tokens)} / 出 {fmtTokens(m.output_tokens)}）
                              </span>
                              <span>{share}%</span>
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  )}
                </SectionPanel>
              </div>

              {/* Bottom: Per-Gallery Distribution + Recent Failed Items with Single Retry */}
              <div className="grid grid-cols-1 gap-4 lg:grid-cols-12">
                <SectionPanel className="lg:col-span-6" title="按展厅消耗分布">
                  {usage.by_gallery.length === 0 ? (
                    <p className="py-6 text-center text-[13px] text-fg-4">暂无关联展厅的 AI 调用记录</p>
                  ) : (
                    <div className="divide-y divide-line-1">
                      {usage.by_gallery.map((g) => (
                        <div key={g.gallery_id} className="flex items-center justify-between gap-3 py-2.5 text-[13px]">
                          <div className="min-w-0">
                            <p className="truncate font-medium text-fg">{g.gallery_title}</p>
                            <p className="text-[11.5px] text-fg-4 tabular-nums">
                              {g.requests} 次调用 · {g.image_count} 张照片
                              {g.failed_requests > 0 ? ` · 失败 ${g.failed_requests}` : ""}
                            </p>
                          </div>
                          <div className="shrink-0 text-right font-mono tabular-nums">
                            <p className="font-medium text-fg">{fmtUsd(g.estimated_cost_usd)}</p>
                            <p className="text-[11.5px] text-fg-4">{fmtTokens(g.total_tokens)} tok</p>
                          </div>
                        </div>
                      ))}
                    </div>
                  )}
                </SectionPanel>

                <SectionPanel
                  className="lg:col-span-6"
                  title="最近失败调用（快捷重试）"
                  actions={
                    <Button size="sm" variant="ghost" onClick={() => go("#/admin/ai/logs")}>
                      查看全部日志
                    </Button>
                  }
                >
                  {failedPreview.length === 0 ? (
                    <p className="py-6 text-center text-[13px] text-fg-4">近期没有失败的 AI 调用</p>
                  ) : (
                    <div className="divide-y divide-line-1">
                      {failedPreview.map((item) => {
                        const canRetry =
                          item.gallery_id != null &&
                          Boolean(item.photo_rel) &&
                          (item.task_type === "caption" || item.task_type === "embed_image");
                        const busy = retryingIds.has(item.id);
                        return (
                          <div key={item.id} className="flex items-start justify-between gap-3 py-2.5 text-[12.5px]">
                            <div className="min-w-0 flex-1 space-y-0.5">
                              <div className="flex flex-wrap items-center gap-1.5">
                                <AiProviderIcon provider={item.provider} size={16} />
                                <span className="font-medium text-fg">
                                  {TASK_TYPE_LABELS[item.task_type] ?? item.task_type}
                                </span>
                                {item.photo_rel && (
                                  <span className="truncate font-mono text-[11.5px] text-fg-3">
                                    {item.gallery_title ? `${item.gallery_title} / ` : ""}
                                    {item.photo_rel}
                                  </span>
                                )}
                              </div>
                              {item.error_msg && (
                                <p className="truncate text-[11.5px] text-danger" title={item.error_msg}>
                                  {item.error_msg}
                                </p>
                              )}
                            </div>
                            {canRetry && (
                              <Button
                                size="sm"
                                variant="outline"
                                disabled={busy}
                                onClick={() => void retryLogIds([item.id])}
                                data-ai-retry-log={item.id}
                              >
                                {busy ? <Loader2 className="size-3 animate-spin" /> : <RotateCcw className="size-3" />}
                                重试
                              </Button>
                            )}
                          </div>
                        );
                      })}
                    </div>
                  )}
                </SectionPanel>
              </div>
            </>
          ) : (
            <SkChart />
          )}
        </div>
      )}

      {/* ==================== TAB 2: 模型与通道 ==================== */}
      {activeTab === "models" && (
        <div data-ai-tab="models">
          <AiSettingsPanel onChangeView={setSettings} />
        </div>
      )}

      {/* ==================== TAB 3: 调用日志 ==================== */}
      {activeTab === "logs" && (
        <div className="space-y-4" data-ai-tab="logs">
          <div className="flex flex-wrap items-center justify-between gap-2.5 rounded-2xl border border-line-2 bg-surface-1 px-3.5 py-2.5">
            <div className="flex flex-wrap items-center gap-2">
              <div className="inline-flex rounded-lg border border-line-2 bg-surface-0 p-0.5">
                {[
                  ["all", "全部"],
                  ["ok", "成功"],
                  ["error", "失败"],
                  ["budget_blocked", "预算熔断"],
                ].map(([st, label]) => (
                  <button
                    key={st}
                    type="button"
                    data-ai-log-status={st}
                    onClick={() => setLogStatusFilter(st)}
                    className={cx(
                      "rounded-md px-2.5 py-1 text-[12.5px] font-medium transition-colors",
                      logStatusFilter === st ? "bg-surface-1 text-fg shadow-elev-1" : "text-fg-3 hover:text-fg",
                    )}
                  >
                    {label}
                  </button>
                ))}
              </div>

              <div className="w-36">
                <SettingSelect
                  value={logTaskFilter}
                  onChange={(e) => setLogTaskFilter(e.target.value)}
                  aria-label="筛选任务类型"
                  className="min-h-8 py-1 text-[12.5px]"
                >
                  <option value="all">全部任务</option>
                  <option value="caption">图像解读</option>
                  <option value="embed_image">图像向量</option>
                  <option value="embed_text">检索向量</option>
                  <option value="test">连通探测</option>
                </SettingSelect>
              </div>
            </div>

            {retryableLogIds.length > 0 && (
              <Button
                size="sm"
                variant="outline"
                disabled={batchRetrying}
                onClick={() => void retryLogIds(retryableLogIds.slice(0, 20))}
                data-ai-retry-batch
              >
                {batchRetrying ? <Loader2 className="size-3.5 animate-spin" /> : <RotateCcw className="size-3.5" />}
                重试失败项（{Math.min(retryableLogIds.length, 20)}）
              </Button>
            )}
          </div>

          {logsLoading && !logs ? (
            <SkTable cols={[2, 2, 3, 2, 1, 1]} rows={6} label="正在加载调用日志" />
          ) : !logs || logs.items.length === 0 ? (
            <Empty icon={<ScrollText className="size-9" />} title="暂无匹配的 AI 调用日志">
              执行连通性测试、单张/批量图像解读或建立向量索引后，所有 Token 消耗与状态明细将记录于此。
            </Empty>
          ) : (
            <SectionPanel
              title="最近调用明细"
              description={`共 ${logs.total.toLocaleString("en-US")} 条记录，当前展示最新 ${logs.items.length} 条`}
              flush
            >
              <div className="divide-y divide-line-1" data-ai-logs-list>
                {logs.items.map((item) => {
                  const canRetry =
                    item.status !== "ok" &&
                    item.gallery_id != null &&
                    Boolean(item.photo_rel) &&
                    (item.task_type === "caption" || item.task_type === "embed_image");
                  const busy = retryingIds.has(item.id);
                  return (
                    <div
                      key={item.id}
                      data-ai-log-row={item.id}
                      className="grid grid-cols-1 gap-2 px-4 py-3 text-[13px] sm:grid-cols-[minmax(0,1.4fr)_minmax(0,1fr)_auto] sm:items-center sm:px-5"
                    >
                      <div className="min-w-0 space-y-0.5">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <AiProviderIcon provider={item.provider} size={16} />
                          <span className="truncate font-mono text-[12.5px] font-medium text-fg">{item.model}</span>
                          <StatusPill dot={false} tone="neutral">
                            {TASK_TYPE_LABELS[item.task_type] ?? item.task_type}
                          </StatusPill>
                          <StatusPill tone={statusBadgeTone(item.status)}>{statusLabel(item.status)}</StatusPill>
                        </div>
                        <p className="truncate text-[12px] text-fg-3">
                          <span className="font-mono tabular-nums">{fmtTime(item.ts)}</span>
                          {item.photo_rel && (
                            <>
                              {" · "}
                              <span className="font-mono">
                                {item.gallery_title ? `${item.gallery_title} / ` : ""}
                                {item.photo_rel}
                              </span>
                            </>
                          )}
                        </p>
                        {item.error_msg && (
                          <p className="break-words text-[12px] text-danger">{item.error_msg}</p>
                        )}
                      </div>

                      <div className="flex flex-wrap items-center gap-x-4 gap-y-1 font-mono text-[12px] text-fg-2 tabular-nums">
                        <span>
                          入 {fmtTokens(item.input_tokens)} / 出 {fmtTokens(item.output_tokens)}
                        </span>
                        <span>{item.latency_ms} ms</span>
                        <span className="font-semibold text-fg">{fmtUsd(item.estimated_cost_usd)}</span>
                      </div>

                      <div className="flex items-center justify-end">
                        {canRetry ? (
                          <Button
                            size="sm"
                            variant="outline"
                            disabled={busy}
                            onClick={() => void retryLogIds([item.id])}
                            data-ai-retry-log={item.id}
                          >
                            {busy ? <Loader2 className="size-3 animate-spin" /> : <RotateCcw className="size-3" />}
                            重试
                          </Button>
                        ) : (
                          <span className="text-[11.5px] text-fg-4">—</span>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            </SectionPanel>
          )}
        </div>
      )}

      {/* Quick Budget Edit Modal */}
      <Modal
        open={budgetModalOpen}
        onClose={() => setBudgetModalOpen(false)}
        title={
          <span className="inline-flex items-center gap-2">
            <ShieldAlert className="size-4 text-accent" />
            编辑日 / 月预算与熔断策略
          </span>
        }
        footer={
          <>
            <Button type="button" variant="outline" onClick={() => setBudgetModalOpen(false)}>
              取消
            </Button>
            <Button type="submit" form="ai-budget-form" variant="primary" disabled={savingBudget} data-ai-budget-save>
              {savingBudget && <Loader2 className="size-4 animate-spin" />}
              保存预算
            </Button>
          </>
        }
      >
        <form id="ai-budget-form" onSubmit={handleSaveBudget} className="space-y-4">
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <SettingField label="日预算上限（USD）" caption="留空表示不限制每日额度">
              <SettingInput
                type="number"
                step="0.01"
                min="0"
                value={dailyLimitInput}
                onChange={(e) => setDailyLimitInput(e.target.value)}
                placeholder="例如 2.00"
                className="font-mono tabular-nums"
                data-ai-budget-daily
              />
            </SettingField>
            <SettingField label="月预算上限（USD）" caption="留空表示不限制每月额度">
              <SettingInput
                type="number"
                step="0.1"
                min="0"
                value={monthlyLimitInput}
                onChange={(e) => setMonthlyLimitInput(e.target.value)}
                placeholder="例如 20.00"
                className="font-mono tabular-nums"
                data-ai-budget-monthly
              />
            </SettingField>
          </div>

          <SettingField label="预警阈值（%）" caption="进度条上显示预警刻度线，默认 80%">
            <SettingInput
              type="number"
              min="1"
              max="100"
              value={alertPctInput}
              onChange={(e) => setAlertPctInput(e.target.value)}
              className="font-mono tabular-nums"
              data-ai-budget-alert
            />
          </SettingField>

          <SettingSwitch
            variant="card"
            checked={hardStopInput}
            onChange={setHardStopInput}
            label="达到预算上限时自动熔断停止"
            description="开启后，批量解读/向量化及单次付费调用达到日或月上限将立即停止并记入预算熔断日志。"
          />

          {!hardStopInput && (
            <InlineNote tone="warn">
              <span className="inline-flex items-center gap-1.5">
                <AlertTriangle className="size-3.5 shrink-0" />
                关闭熔断后仅做进度条告警，不会自动阻止超额调用。
              </span>
            </InlineNote>
          )}
        </form>
      </Modal>
    </div>
  );
}
