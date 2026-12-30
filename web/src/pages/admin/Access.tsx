import { useEffect, useState } from "react";
import { ShieldCheck } from "lucide-react";
import { call } from "../../lib/api";
import { useApp } from "../../lib/app";
import { errMsg } from "../../lib/util";
import { Sk } from "../../ui/r6";
import { SectionPanel, SettingRow, SettingSwitch, StatusPill } from "../../ui/settings-ui";
import { PageHeader, toast } from "../../ui/ui";
import { OAuthSettings } from "./OAuthSettings";

type AccessSettings = {
  open_registration: boolean;
  require_email_verification: boolean;
};

export function AccessPage() {
  const { reload } = useApp();
  const [s, setS] = useState<AccessSettings | null>(null);

  useEffect(() => {
    call<AccessSettings>("GET", "/api/admin/settings")
      .then(setS)
      .catch((e) => toast.err(errMsg(e)));
  }, []);

  const put = async (patch: Partial<AccessSettings>) => {
    try {
      setS(await call("PUT", "/api/admin/settings", patch));
      reload();
      toast.ok("已保存");
    } catch (e) {
      toast.err(errMsg(e));
    }
  };

  return (
    <div className="mx-auto max-w-4xl space-y-5" data-access-page="">
      <PageHeader title="注册与登录" desc="管理自助注册策略、邮箱验证要求与第三方登录" />

      <SectionPanel
        title="注册策略"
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

      <OAuthSettings onChange={reload} />
    </div>
  );
}
