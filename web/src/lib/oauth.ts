// Google / GitHub login: return handling (`#/oauth?code=…|error=…`), linking and admin config.
import { client, ok, tokens, type Schemas } from "./api";
import { parse } from "./router";
import { errMsg } from "./util";
import { oauthError } from "./oauthErrors";

export const oauthLabel = (p: string) => (p === "github" ? "GitHub" : p === "google" ? "Google" : p);

export type OAuthOutcome =
  | { kind: "session" }
  | { kind: "totp"; ticket: string }
  | { kind: "linked"; text: string }
  | { kind: "error"; text: string };

async function redeem(q: URLSearchParams): Promise<OAuthOutcome> {
  const code = q.get("code");
  if (!code) return { kind: "error", text: oauthError(q.get("error") ?? "") };
  try {
    const r = await ok(client.POST("/api/auth/oauth/exchange", { body: { code } }));
    if (r.session) {
      tokens.set(r.session);
      return { kind: "session" };
    }
    if (r.totp_ticket) return { kind: "totp", ticket: r.totp_ticket };
    return { kind: "linked", text: `${oauthLabel(r.provider)} 已绑定，下次可直接用它登录` };
  } catch (e) {
    return { kind: "error", text: errMsg(e) };
  }
}

/**
 * Set when this page load is a return from the provider. Runs once at import, before React
 * mounts, so the code leaves the address bar and history immediately and is redeemed once.
 */
export const oauthReturn: Promise<OAuthOutcome> | null = (() => {
  const r = parse();
  if (r.name !== "oauth") return null;
  history.replaceState(null, "", "#/files");
  return redeem(r.q);
})();

/** Result of a link attempt, shown on 账户 → 安全 until the page is left. */
export const linkNotice: { current: { ok: boolean; text: string } | null } = { current: null };

/** Opens the provider to link it to the current user. */
export async function startLink(provider: string): Promise<void> {
  const r = await ok(client.POST("/api/auth/oauth/{provider}/link-ticket", { params: { path: { provider } } }));
  // The login session is per address, so linking can only finish on the public one.
  const target = new URL(r.start_url);
  if (target.host !== location.host) throw new Error(`请通过 ${target.origin} 访问后再绑定`);
  location.assign(r.start_url);
}

export const unlink = (provider: string) =>
  ok(client.DELETE("/api/auth/identities/{provider}", { params: { path: { provider } } }));

export type OAuthProviderConfig = Schemas["OAuthProviderConfig"];
const at = (provider: string) => ({ params: { path: { provider } } });
export const oauthAdmin = {
  list: () => ok(client.GET("/api/admin/oauth/providers")),
  save: (p: string, body: Schemas["OAuthProviderBody"]) => ok(client.PUT("/api/admin/oauth/providers/{provider}", { ...at(p), body })),
  clear: (p: string) => ok(client.DELETE("/api/admin/oauth/providers/{provider}", at(p))),
  check: (p: string) => ok(client.POST("/api/admin/oauth/providers/{provider}/check", at(p))),
};
