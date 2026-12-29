/** User-facing text for every stable `OAUTH_*` code of the server (see tests/oauthErrors.test.ts). */
export const OAUTH_ERRORS: Record<string, string> = {
  OAUTH_NOT_LINKED: "该账号尚未绑定，请先用密码登录，再到账户 → 安全中绑定",
  OAUTH_CANCELLED: "已取消授权",
  OAUTH_STATE_INVALID: "授权流程已过期或不是在此浏览器发起的，请重试",
  OAUTH_CODE_INVALID: "登录凭证已过期或已使用，请重试",
  OAUTH_TICKET_INVALID: "绑定请求已过期，请重新点击绑定",
  OAUTH_PROVIDER_DISABLED: "该登录方式未启用",
  OAUTH_UNKNOWN_PROVIDER: "不支持该登录方式",
  OAUTH_PROVIDER_ERROR: "登录服务返回错误，请稍后重试",
  OAUTH_REDIRECT_MISMATCH: "回调地址与登录服务中登记的不一致，请联系管理员",
  OAUTH_EXCHANGE_FAILED: "无法向登录服务确认账号，请稍后重试；若持续失败，请联系管理员",
  OAUTH_ACCOUNT_DISABLED: "账号已停用，请联系管理员",
  OAUTH_IDENTITY_IN_USE: "该第三方账号已绑定其他用户",
  OAUTH_PROVIDER_ALREADY_LINKED: "你已绑定过该登录方式，如需更换请先解绑",
  OAUTH_IDENTITY_NOT_FOUND: "尚未绑定该登录方式",
  OAUTH_LAST_LOGIN_METHOD: "这是最后一种可用的登录方式，请先设置密码再解绑",
  OAUTH_LOGIN_REQUIRED: "登录已失效，请重新登录后再绑定",
  OAUTH_SESSION_REQUIRED: "需要使用账号登录后操作，不支持 API Token",
  OAUTH_TOO_MANY_REQUESTS: "请求过于频繁，请稍后再试",
  OAUTH_CONFIG_INCOMPLETE: "启用和检测前请先填写 Client ID 与 Client Secret",
  OAUTH_CONFIG_CHANGED: "检测期间配置已被修改，请重新检测",
  OAUTH_INVALID_REQUEST: "请求参数无效",
  OAUTH_INTERNAL: "服务器内部错误，请稍后重试",
};

export const oauthError = (code: string) => OAUTH_ERRORS[code] ?? "第三方登录失败，请重试";
