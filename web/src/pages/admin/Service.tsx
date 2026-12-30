import { Mail } from "lucide-react";
import { useApp } from "../../lib/app";
import { oauthLabel } from "../../lib/oauth";
import { FactsGrid, InlineNote, SectionPanel, StatusPill } from "../../ui/settings-ui";
import { PageHeader } from "../../ui/ui";

export function ServicePage() {
  const { status } = useApp();

  return (
    <div className="mx-auto max-w-4xl space-y-5" data-service-page="">
      <PageHeader title="服务状态" desc="查看当前服务端邮件发送通道与第三方登录启用状态" />

      <SectionPanel
        title="邮件与登录通道"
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
    </div>
  );
}
