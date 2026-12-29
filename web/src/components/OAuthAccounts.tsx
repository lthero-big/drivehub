import { useEffect, useRef, useState } from "react";
import type { Schemas } from "../lib/api";
import { linkNotice, oauthLabel, startLink, unlink } from "../lib/oauth";
import { errMsg } from "../lib/util";
import { Sk } from "../ui/r6";
import { InlineNote, SectionPanel, SettingRow, StatusPill } from "../ui/settings-ui";
import { Button, confirmDlg } from "../ui/ui";
import { OAuthIcon } from "./OAuthIcon";

type Ident = Schemas["LinkedIdentity"];

/** 账户 → 安全: linked Google / GitHub accounts. `ids` is null while loading. */
export function OAuthAccounts({ enabled, ids, onChange }: { enabled: string[]; ids: Ident[] | null; onChange: () => Promise<unknown> }) {
  const [notice, setNotice] = useState(linkNotice.current);
  const [busy, setBusy] = useState<string | null>(null);
  const noticeRef = useRef<HTMLDivElement>(null);
  useEffect(() => () => void (linkNotice.current = null), []);
  // The section sits below the fold; bring the result into view once the list has its height.
  const ready = ids !== null;
  useEffect(() => {
    if (ready && notice) noticeRef.current?.closest("section")?.scrollIntoView({ block: "nearest" });
  }, [ready, notice]);

  const run = async (p: string, f: () => Promise<{ ok: boolean; text: string } | null>) => {
    setBusy(p);
    setNotice(null);
    try {
      setNotice(await f());
    } catch (e) {
      setNotice({ ok: false, text: errMsg(e) });
    } finally {
      setBusy(null);
    }
  };
  const remove = async (p: string) => {
    if (!(await confirmDlg(`解绑 ${oauthLabel(p)}？`, { label: "解绑后将不能再用它登录此账号", confirm: "解绑", danger: true }))) return;
    await run(p, async () => {
      await unlink(p);
      await onChange();
      return { ok: true, text: `${oauthLabel(p)} 已解绑` };
    });
  };

  const shown = [...new Set([...enabled, ...(ids ?? []).map((i) => i.provider)])].sort();
  return (
    <SectionPanel title="第三方登录" description="绑定后可直接用第三方账号登录；邮箱相同也需要手动绑定" flush>
      {notice && (
        <div ref={noticeRef} role={notice.ok ? "status" : "alert"} className="px-4 py-3 sm:px-5" data-oauth-notice="">
          <InlineNote tone={notice.ok ? "ok" : "danger"}>{notice.text}</InlineNote>
        </div>
      )}
      {shown.map((p) => {
        const mine = ids?.filter((i) => i.provider === p) ?? [];
        const on = enabled.includes(p);
        return (
          <SettingRow
            key={p}
            icon={<OAuthIcon p={p} />}
            title={oauthLabel(p)}
            badge={
              ids && (
                <>
                  <StatusPill tone={mine.length ? "ok" : "neutral"}>{mine.length ? "已绑定" : "未绑定"}</StatusPill>
                  {!on && <StatusPill tone="warn">管理员已停用</StatusPill>}
                </>
              )
            }
            description={mine.length ? <span className="break-all">{mine.map((i) => i.email ?? `ID ${i.subject}`).join("、")}</span> : undefined}
          >
            {!ids ? (
              <Sk className="h-8 w-14 rounded-xl" />
            ) : mine.length ? (
              <Button size="sm" loading={busy === p || undefined} disabled={!!busy} onClick={() => remove(p)} aria-label={`解绑 ${oauthLabel(p)}`}>解绑</Button>
            ) : (
              <Button size="sm" loading={busy === p || undefined} disabled={!!busy} onClick={() => run(p, async () => (await startLink(p), null))} aria-label={`绑定 ${oauthLabel(p)}`}>绑定</Button>
            )}
          </SettingRow>
        );
      })}
      {!shown.length && <p className="px-4 py-3.5 text-[13px] text-fg-3 sm:px-5">管理员尚未启用第三方登录</p>}
    </SectionPanel>
  );
}
