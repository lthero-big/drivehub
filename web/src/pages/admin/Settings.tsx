import { useEffect, useState, type ReactNode } from "react";
import { ArrowUpCircle, Cpu, Mail, ShieldCheck } from "lucide-react";
import { AiProviderIcon } from "../../components/AiProviderIcon";
import { call } from "../../lib/api";
import { useApp } from "../../lib/app";
import { aiAdmin, type AiSettingsView } from "../../lib/gallery";
import { oauthLabel } from "../../lib/oauth";
import { go } from "../../lib/router";
import { useAdminUpdate } from "../../lib/update";
import { cx, errMsg } from "../../lib/util";
import { Sk } from "../../ui/r6";
import { FactsGrid, InlineNote, SectionPanel, SettingRow, SettingSwitch, StatusPill } from "../../ui/settings-ui";
import { PageHeader, toast } from "../../ui/ui";
import { AiSettingsPanel } from "./AiSettingsPanel";
import { OAuthSettings } from "./OAuthSettings";
import { UpdatePage } from "./Update";

type S = { open_registration: boolean; require_email_verification: boolean };
type Tab = "access" | "service" | "ai" | "update";

interface NavItem {
  id: Tab;
  label: string;
  desc: string;
  icon: ReactNode;
  badge?: ReactNode;
}

export function SettingsPage({ tab }: { tab?: string }) {
  const { status, reload, isAdmin } = useApp();
  const [s, setS] = useState<S | null>(null);
  const [aiView, setAiView] = useState<AiSettingsView | null>(null);
  const { overview: updateOverview } = useAdminUpdate(isAdmin, { autoLoad: isAdmin });

  useEffect(() => {
    call<S>("GET", "/api/admin/settings").then(setS).catch((e) => toast.err(errMsg(e)));
    aiAdmin.getSettings().then(setAiView).catch(() => {});
  }, []);

  const put = async (patch: Partial<S>) => {
    try {
      setS(await call("PUT", "/api/admin/settings", patch));
      reload();
      toast.ok("已保存");
    } catch (e) {
      toast.err(errMsg(e));
    }
  };

  const navItems: NavItem[] = [
    {
      id: "access",
      label: "注册与登录",
      desc: "注册策略与第三方登录",
      icon: <ShieldCheck className="size-4 stroke-[1.6]" />,
    },
    {
      id: "service",
      label: "服务状态",
      desc: "邮件通道与第三方登录状态",
      icon: <Mail className="size-4 stroke-[1.6]" />,
    },
    {
      id: "ai",
      label: "AI 中心",
      desc: "视觉解读、多模态向量与预算监控",
      icon: aiView ? <AiProviderIcon provider={aiView.vision_provider} size={16} /> : <Cpu className="size-4 stroke-[1.6]" />,
      badge: aiView
        ? aiView.vision_configured && aiView.embedding_configured
          ? <StatusPill tone="ok" dot={false}>已就绪</StatusPill>
          : aiView.vision_configured || aiView.embedding_configured
            ? <StatusPill tone="warn" dot={false}>部分就绪</StatusPill>
            : undefined
        : undefined,
    },
  ];

  if (isAdmin) {
    navItems.push({
      id: "update",
      label: "系统更新",
      desc: "版本检查、升级策略与日志",
      icon: <ArrowUpCircle className="size-4 stroke-[1.6]" />,
      badge: updateOverview?.last_check?.update_available ? (
        <StatusPill tone="accent" dot={false}>有更新</StatusPill>
      ) : undefined,
    });
  }

  const known = navItems.map((n) => n.id);
  const active: Tab = known.includes(tab as Tab) ? (tab as Tab) : "access";
  const selectTab = (id: Tab) => go(`#/admin/settings/${id}`);

  return (
    <div className="mx-auto max-w-5xl space-y-5" data-settings-page="">
      <PageHeader title="后台设置" desc="注册策略、服务状态、AI 中心与系统更新" />

      <div className="flex flex-col gap-5 lg:flex-row lg:items-start">
        {/* Grouped settings navigation: horizontal rail on mobile/tablet, sticky side rail on desktop */}
        <nav
          aria-label="设置分组"
          data-settings-nav=""
          className="flex shrink-0 gap-1 overflow-x-auto pb-1 [scrollbar-width:none] [&::-webkit-scrollbar]:hidden lg:sticky lg:top-16 lg:w-56 lg:flex-col lg:overflow-visible lg:pb-0"
        >
          {navItems.map((item) => {
            const on = item.id === active;
            return (
              <button
                key={item.id}
                type="button"
                role="tab"
                aria-selected={on}
                data-settings-tab={item.id}
                onClick={() => selectTab(item.id)}
                className={cx(
                  "flex shrink-0 items-center gap-2.5 rounded-xl px-3 py-2 text-left text-sm transition-colors duration-150 lg:w-full",
                  on
                    ? "bg-accent-soft font-medium text-accent shadow-[inset_0_0_0_1px_color-mix(in_oklab,var(--accent)_18%,transparent)]"
                    : "text-fg-3 hover:bg-hover hover:text-fg",
                )}
              >
                <span className="shrink-0">{item.icon}</span>
                <span className="min-w-0 flex-1 truncate">{item.label}</span>
                {item.badge && <span className="hidden lg:inline-flex">{item.badge}</span>}
              </button>
            );
          })}
        </nav>

        {/* Direct active group content (zero extra tile-expand click) */}
        <div className="min-w-0 flex-1 space-y-4">
          {active === "access" && (
            <SectionPanel
              title="注册与登录"
              description="控制新用户的自助注册入口与邮箱验证要求"
              icon={<ShieldCheck />}
              badge={
                s ? (
                  <StatusPill tone={s.open_registration ? "ok" : "neutral"}>
                    {s.open_registration ? "开放注册" : "仅管理员创建"}
                  </StatusPill>
                ) : undefined
              }
              flush
            >
              <SettingRow
                title="开放注册"
                description="关闭后登录页不再允许自助注册，仅管理员可在用户页创建账号"
              >
                {s ? (
                  <SettingSwitch
                    checked={s.open_registration}
                    onChange={(v) => put({ open_registration: v })}
                    label="开放注册"
                  />
                ) : (
                  <Sk className="h-6 w-11 rounded-full" />
                )}
              </SettingRow>
              <SettingRow
                title="注册需验证邮箱"
                description="启用后新用户必须先点击验证邮件链接，才能完成首次登录"
              >
                {s ? (
                  <SettingSwitch
                    checked={s.require_email_verification}
                    onChange={(v) => put({ require_email_verification: v })}
                    label="注册需验证邮箱"
                  />
                ) : (
                  <Sk className="h-6 w-11 rounded-full" />
                )}
              </SettingRow>
            </SectionPanel>
          )}
          {active === "access" && <OAuthSettings onChange={reload} />}

          {active === "service" && (
            <SectionPanel
              title="服务状态"
              description="当前服务端邮件发送通道与已启用的第三方登录"
              icon={<Mail />}
              badge={
                <StatusPill tone={status.mail_transport === "smtp" ? "ok" : "warn"}>
                  {status.mail_transport === "smtp" ? "SMTP 正常" : "日志通道"}
                </StatusPill>
              }
            >
              <div className="space-y-4">
                <FactsGrid
                  cols={2}
                  items={[
                    {
                      label: "邮件通道",
                      value:
                        status.mail_transport === "smtp" ? (
                          <StatusPill tone="ok">SMTP 已配置</StatusPill>
                        ) : (
                          <StatusPill tone="warn">log（仅写入服务端日志）</StatusPill>
                        ),
                    },
                    {
                      label: "第三方登录",
                      value: status.oauth_providers.length ? (
                        status.oauth_providers.map(oauthLabel).join("、")
                      ) : (
                        <span className="font-normal text-fg-3">未启用</span>
                      ),
                    },
                  ]}
                />
                {status.mail_transport !== "smtp" && (
                  <InlineNote tone="info">
                    当前未配置 SMTP 服务器，注册验证与找回密码邮件将输出到服务端标准日志。可通过环境变量配置 SMTP。
                  </InlineNote>
                )}
              </div>
            </SectionPanel>
          )}

          {active === "ai" && <AiSettingsPanel onChangeView={setAiView} />}

          {active === "update" && isAdmin && <UpdatePage embedded />}
        </div>
      </div>
    </div>
  );
}
