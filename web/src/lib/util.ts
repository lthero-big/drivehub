export function fmtSize(n: number | null | undefined): string {
  if (n == null) return "—";
  if (n < 1024) return `${n} B`;
  const u = ["KB", "MB", "GB", "TB", "PB"];
  let v = n / 1024;
  let i = 0;
  while (v >= 1024 && i < u.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v < 10 ? v.toFixed(1) : Math.round(v)} ${u[i]}`;
}

export function fmtTime(unix: number | null | undefined): string {
  if (!unix) return "—";
  const d = new Date(unix * 1000);
  const now = Date.now();
  const diff = (now - d.getTime()) / 1000;
  if (diff >= 0 && diff < 60) return "刚刚";
  if (diff >= 0 && diff < 3600) return `${Math.floor(diff / 60)} 分钟前`;
  if (diff >= 0 && diff < 86400) return `${Math.floor(diff / 3600)} 小时前`;
  const pad = (x: number) => String(x).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export const ext = (name: string) => {
  const trimmed = name.trim();
  const i = trimmed.lastIndexOf(".");
  return i > 0 && i < trimmed.length - 1 ? trimmed.slice(i + 1).toLowerCase() : "";
};

export type Kind = "folder" | "image" | "video" | "audio" | "pdf" | "markdown" | "code" | "text" | "archive" | "office" | "app" | "other";

const KINDS: [Kind, string[]][] = [
  ["image", ["jpg", "jpeg", "png", "gif", "webp", "avif", "bmp", "ico", "svg"]],
  ["video", ["mp4", "m4v", "webm", "mov", "mkv", "m3u8"]],
  ["audio", ["mp3", "m4a", "aac", "wav", "ogg", "oga", "opus", "flac"]],
  ["pdf", ["pdf"]],
  ["markdown", ["md", "markdown", "mdx"]],
  ["code", ["rs", "go", "py", "js", "ts", "tsx", "jsx", "mjs", "cjs", "java", "kt", "c", "h", "cpp", "hpp", "cs", "sh", "bash", "zsh", "ps1", "bat", "sql", "css", "scss", "vue", "svelte", "rb", "php", "swift", "lua", "json", "toml", "yaml", "yml", "xml", "html", "htm", "ini", "conf"]],
  ["text", ["txt", "log", "csv", "tsv", "srt", "vtt", "ass"]],
  ["archive", ["zip", "rar", "7z", "tar", "gz", "tgz", "xz", "bz2", "zst"]],
  ["office", ["doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp"]],
  ["app", ["apk", "xapk", "aab", "ipa", "exe", "msi", "dmg", "pkg", "deb", "rpm", "appimage"]],
];
const BY_EXT = new Map<string, Kind>();
for (const [k, list] of KINDS) for (const e of list) BY_EXT.set(e, k);

export function kindOf(name: string, isDir = false): Kind {
  if (isDir) return "folder";
  return BY_EXT.get(ext(name)) ?? "other";
}

export const KIND_LABEL: Record<Kind, string> = {
  folder: "文件夹",
  image: "图片",
  video: "视频",
  audio: "音频",
  pdf: "PDF",
  markdown: "Markdown",
  code: "代码",
  text: "文本",
  archive: "压缩包",
  office: "Office",
  app: "安装包",
  other: "文件",
};

export const extsOf = (k: Kind) => KINDS.find(([x]) => x === k)?.[1] ?? [];

export function joinPath(dir: string, name: string) {
  return `${dir.replace(/\/+$/, "")}/${name}`.replace(/^\/+/, "/");
}

export function parentOf(path: string) {
  const p = path.replace(/\/+$/, "");
  const i = p.lastIndexOf("/");
  return i <= 0 ? "/" : p.slice(0, i);
}

export function baseName(path: string) {
  const p = path.replace(/\/+$/, "");
  return p.slice(p.lastIndexOf("/") + 1) || "/";
}

export function cx(...a: (string | false | null | undefined)[]) {
  return a.filter(Boolean).join(" ");
}

const PERM_ZH: Record<string, string> = {
  read: "浏览",
  download: "下载",
  upload: "上传",
  create: "新建",
  edit: "编辑",
  rename: "重命名",
  move: "移动",
  copy: "复制",
  delete: "删除",
  share: "创建分享",
  share_upload: "收集分享",
  share_manage: "管理全部分享",
  tag: "打标签",
};

export function errMsg(e: unknown): string {
  if (e && typeof e === "object") {
    const errObj = e as { errorCode?: string; status?: number; retryAfterSecs?: number; message?: string };
    if (errObj.errorCode === "room_parent_root") {
      return "请选择一个具体的网盘或文件夹";
    }
    if (
      errObj.errorCode === "p115_rate_limited" ||
      (errObj.status === 429 && (errObj.message ?? "").includes("115"))
    ) {
      const secs = errObj.retryAfterSecs;
      return secs ? `115 访问过于频繁，请稍后再试（预计 ${secs} 秒后可重试）` : "115 访问过于频繁，请稍后再试";
    }
  }
  const m = e instanceof Error ? e.message : String(e);
  if (m.includes("error decoding response body") && m.includes("115")) {
    return "115 访问过于频繁，请稍后再试";
  }
  const map: Record<string, string> = {
    "login required": "需要登录",
    "admin only": "仅管理员可用",
    "file exists": "文件已存在",
    "is a directory": "这是一个文件夹",
    "room location must be a mount or folder": "请选择一个具体的网盘或文件夹",
    "bad credentials": "用户名或密码错误",
    "invalid credentials": "用户名、密码或验证码不正确",
    "bad totp": "两步验证码不正确",
    "invalid code": "验证码或恢复码不正确",
    "totp not enabled": "尚未开启两步验证",
    "totp already enabled": "两步验证已开启",
    "ticket expired": "验证会话已过期，请重新登录",
    "invalid ticket": "验证会话无效，请重新登录",
    "too many failed logins": "失败次数过多，请稍后再试",
    "too many attempts": "尝试次数过多，请稍后再试",
  };
  for (const [k, v] of Object.entries(map)) if (m.startsWith(k)) return v;
  if (m.startsWith("permission denied")) {
    const raw = m.replace(/^permission denied:?\s*/i, "").trim();
    if (!raw) return "没有权限";
    const labels = raw
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean)
      .map((k) => PERM_ZH[k] ?? k);
    return `没有权限（缺少：${labels.join("、")}）`;
  }
  if (/^mount ['"].+['"] is read-only$/i.test(m) || m.includes("read-only")) return "没有写入权限（目标存储为只读）";
  if (/^mount ['"].+['"] is disabled$/i.test(m)) return "目标存储已停用，请选择其他位置";
  return m;
}
