/**
 * Unified file format & icon resolver for DriveHub Web.
 *
 * Pure TypeScript (no DOM / React dependency) so it can be shared across all file-entry
 * views (list, grid, search, public shares, upload queue, command palette, dialogs, preview)
 * and verified directly with Node unit tests.
 *
 * Resolution priority:
 *   1. Directory (`isDir`) -> "folder"
 *   2. Compound filename extensions (e.g. `.tar.gz`, `.tar.xz`, `.d.ts`)
 *   3. Exact special filenames / dotfiles (e.g. `Dockerfile`, `Makefile`, `LICENSE`, `.env`)
 *   4. Single filename extension (case-insensitive, whitespace-trimmed)
 *   5. MIME type fallback (exact match, then `image/*`, `video/*`, `audio/*`, `font/*`, `text/*`)
 *   6. Default unknown file fallback ("other")
 */

export type FileIconType =
  | "folder"
  | "apk"
  | "archive"
  | "image"
  | "video"
  | "audio"
  | "pdf"
  | "word"
  | "sheet"
  | "slide"
  | "markdown"
  | "code"
  | "config"
  | "shell"
  | "text"
  | "app"
  | "disk"
  | "ebook"
  | "database"
  | "font"
  | "design"
  | "security"
  | "torrent"
  | "other";

export interface FileIconMeta {
  type: FileIconType;
  /** Human-readable Chinese format label (e.g. for Details dialog / tooltips). */
  label: string;
  /** Short uppercase badge (<= 4 chars) shown on medium/large icons. */
  badge: string;
  /** Theme-aware CSS color token name (defined in index.css / skins.css). */
  colorVar: string;
  /** Normalized matched extension (empty when matched via special filename or MIME). */
  ext: string;
}

export interface FileIconInput {
  name?: string | null;
  isDir?: boolean;
  mime?: string | null;
}

interface TypeSpec {
  label: string;
  defaultBadge: string;
  colorVar: string;
}

export const FILE_ICON_SPECS: Record<FileIconType, TypeSpec> = {
  folder: { label: "文件夹", defaultBadge: "", colorVar: "--folder-front" },
  apk: { label: "Android 安装包", defaultBadge: "APK", colorVar: "--fi-apk" },
  archive: { label: "压缩包", defaultBadge: "ZIP", colorVar: "--fi-archive" },
  image: { label: "图片", defaultBadge: "IMG", colorVar: "--fi-image" },
  video: { label: "视频", defaultBadge: "VID", colorVar: "--fi-video" },
  audio: { label: "音频", defaultBadge: "AUD", colorVar: "--fi-audio" },
  pdf: { label: "PDF 文档", defaultBadge: "PDF", colorVar: "--fi-pdf" },
  word: { label: "Word 文档", defaultBadge: "DOC", colorVar: "--fi-word" },
  sheet: { label: "电子表格", defaultBadge: "XLS", colorVar: "--fi-sheet-xls" },
  slide: { label: "演示文稿", defaultBadge: "PPT", colorVar: "--fi-slide" },
  markdown: { label: "Markdown", defaultBadge: "MD", colorVar: "--fi-markdown" },
  code: { label: "代码文件", defaultBadge: "CODE", colorVar: "--fi-code" },
  config: { label: "配置文件", defaultBadge: "CFG", colorVar: "--fi-config" },
  shell: { label: "脚本文件", defaultBadge: "SH", colorVar: "--fi-shell" },
  text: { label: "文本文档", defaultBadge: "TXT", colorVar: "--fi-text" },
  app: { label: "应用程序", defaultBadge: "APP", colorVar: "--fi-app" },
  disk: { label: "光盘镜像", defaultBadge: "ISO", colorVar: "--fi-disk" },
  ebook: { label: "电子书", defaultBadge: "BOOK", colorVar: "--fi-ebook" },
  database: { label: "数据库", defaultBadge: "DB", colorVar: "--fi-database" },
  font: { label: "字体文件", defaultBadge: "FONT", colorVar: "--fi-font" },
  design: { label: "设计稿 / 3D", defaultBadge: "DES", colorVar: "--fi-design" },
  security: { label: "密钥 / 证书", defaultBadge: "KEY", colorVar: "--fi-security" },
  torrent: { label: "种子文件", defaultBadge: "TOR", colorVar: "--fi-torrent" },
  other: { label: "文件", defaultBadge: "", colorVar: "--fi-other" },
};

const EXT_GROUPS: [FileIconType, string[]][] = [
  ["apk", ["apk", "xapk", "apkm", "apks", "aab"]],
  [
    "archive",
    [
      "zip", "rar", "7z", "tar", "gz", "tgz", "bz2", "tbz", "tbz2", "xz", "txz",
      "zst", "zstd", "lz", "lz4", "lzma", "cab", "ar", "cpio", "cbz", "cbr",
    ],
  ],
  [
    "image",
    [
      "jpg", "jpeg", "jfif", "png", "gif", "webp", "avif", "heic", "heif",
      "bmp", "ico", "icns", "svg", "tif", "tiff", "jxl", "raw", "dng",
      "cr2", "cr3", "nef", "arw", "orf", "rw2",
    ],
  ],
  [
    "video",
    [
      "mp4", "m4v", "mkv", "mov", "webm", "avi", "flv", "wmv", "mpg", "mpeg",
      "m2v", "m2ts", "3gp", "3g2", "ogv", "rmvb", "rm", "vob",
      "asf", "m3u8",
    ],
  ],
  [
    "audio",
    [
      "mp3", "flac", "wav", "m4a", "aac", "ogg", "oga", "opus", "wma",
      "aiff", "aif", "ape", "alac", "amr", "mid", "midi", "weba", "mka",
    ],
  ],
  ["pdf", ["pdf"]],
  ["word", ["doc", "docx", "docm", "rtf", "odt", "pages", "wps"]],
  ["sheet", ["xls", "xlsx", "xlsm", "xlsb", "ods", "numbers", "et", "csv", "tsv"]],
  ["slide", ["ppt", "pptx", "pptm", "odp", "key", "dps"]],
  ["markdown", ["md", "markdown", "mdx", "mkd"]],
  [
    "code",
    [
      "ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "py", "pyw", "pyi",
      "rs", "go", "java", "kt", "kts", "c", "h", "cpp", "cc", "cxx", "hpp",
      "hh", "cs", "rb", "php", "swift", "dart", "scala", "lua", "r", "vue",
      "svelte", "astro", "html", "htm", "css", "scss", "sass", "less", "sql",
      "graphql", "gql", "proto", "zig", "nim", "ex", "exs", "erl", "hs", "ml",
      "clj", "groovy", "gradle", "cmake", "wasm", "wat",
    ],
  ],
  [
    "config",
    [
      "json", "jsonc", "json5", "yaml", "yml", "toml", "xml", "plist", "ini",
      "conf", "cfg", "env", "properties", "lock", "editorconfig", "npmrc",
      "gitignore", "gitattributes", "dockerignore", "htaccess",
    ],
  ],
  ["shell", ["sh", "bash", "zsh", "fish", "ksh", "ps1", "psm1", "bat", "cmd"]],
  ["text", ["txt", "log", "srt", "vtt", "ass", "ssa", "lrc", "nfo", "sub", "diff", "patch"]],
  ["app", ["exe", "msi", "msix", "dmg", "pkg", "ipa", "deb", "rpm", "appimage", "flatpak", "snap"]],
  ["disk", ["iso", "img", "vhd", "vhdx", "vmdk", "qcow2", "bin", "cue", "nrg"]],
  ["ebook", ["epub", "mobi", "azw", "azw3", "fb2", "djvu", "lit"]],
  ["database", ["db", "sqlite", "sqlite3", "mdb", "accdb", "parquet", "duckdb", "dbf"]],
  ["font", ["ttf", "otf", "woff", "woff2", "eot", "fon"]],
  ["design", ["psd", "psb", "ai", "eps", "fig", "sketch", "xd", "cdr", "blend", "obj", "stl", "fbx", "glb", "gltf"]],
  ["security", ["pem", "crt", "cer", "der", "pub", "p12", "pfx", "jks", "gpg", "pgp", "asc", "sig", "ovpn"]],
  ["torrent", ["torrent"]],
];

const BY_EXT = new Map<string, FileIconType>();
for (const [type, exts] of EXT_GROUPS) {
  for (const e of exts) BY_EXT.set(e, type);
}

const COMPOUND_EXTS: [string, FileIconType, string][] = [
  ["tar.gz", "archive", "TGZ"],
  ["tar.bz2", "archive", "TBZ"],
  ["tar.xz", "archive", "TXZ"],
  ["tar.zst", "archive", "TZST"],
  ["tar.lz", "archive", "TLZ"],
  ["tar.lz4", "archive", "TLZ4"],
  ["d.ts", "code", "TS"],
  ["d.mts", "code", "TS"],
  ["d.cts", "code", "TS"],
];

const SPECIAL_NAMES: Record<string, { type: FileIconType; badge: string }> = {
  dockerfile: { type: "shell", badge: "DOCK" },
  makefile: { type: "shell", badge: "MAKE" },
  gnumakefile: { type: "shell", badge: "MAKE" },
  justfile: { type: "shell", badge: "JUST" },
  vagrantfile: { type: "shell", badge: "VAG" },
  procfile: { type: "shell", badge: "PROC" },
  jenkinsfile: { type: "shell", badge: "CI" },
  cmakelists: { type: "code", badge: "CMAK" },
  "cmakelists.txt": { type: "code", badge: "CMAK" },
  "cargo.lock": { type: "config", badge: "LOCK" },
  "package-lock.json": { type: "config", badge: "JSON" },
  readme: { type: "text", badge: "TXT" },
  license: { type: "text", badge: "LIC" },
  licence: { type: "text", badge: "LIC" },
  notice: { type: "text", badge: "TXT" },
  changelog: { type: "text", badge: "LOG" },
  authors: { type: "text", badge: "TXT" },
  version: { type: "text", badge: "VER" },
  ".env": { type: "config", badge: "ENV" },
  ".gitignore": { type: "config", badge: "GIT" },
  ".gitattributes": { type: "config", badge: "GIT" },
  ".dockerignore": { type: "config", badge: "CFG" },
  ".editorconfig": { type: "config", badge: "CFG" },
  ".npmrc": { type: "config", badge: "CFG" },
  ".prettierrc": { type: "config", badge: "CFG" },
  ".eslintrc": { type: "config", badge: "CFG" },
  ".bashrc": { type: "shell", badge: "SH" },
  ".zshrc": { type: "shell", badge: "SH" },
  ".profile": { type: "shell", badge: "SH" },
};

const BADGE_ALIAS: Record<string, string> = {
  jpeg: "JPG",
  jfif: "JPG",
  tiff: "TIF",
  markdown: "MD",
  torrent: "TOR",
  appimage: "APP",
  flatpak: "APP",
  sqlite3: "DB",
  sqlite: "DB",
  parquet: "DATA",
  duckdb: "DB",
  properties: "PROP",
  editorconfig: "CFG",
  gitignore: "GIT",
  gitattributes: "GIT",
  dockerignore: "CFG",
  htaccess: "CFG",
  numbers: "XLS",
  pages: "DOC",
  graphql: "GQL",
  python: "PY",
  javascript: "JS",
  typescript: "TS",
  sketch: "SKCH",
  blend: "3D",
  woff2: "WOF2",
  msix: "MSIX",
  apkm: "APK",
  apks: "APK",
  xapk: "XAPK",
  zstd: "ZST",
  m3u8: "HLS",
  rmvb: "RMVB",
  mpeg: "MPG",
  aiff: "AIFF",
  midi: "MID",
  alac: "ALAC",
  azw3: "AZW3",
  djvu: "DJVU",
  qcow2: "QCOW",
  vmdk: "VMDK",
  vhdx: "VHDX",
  gradle: "GRDL",
  cmake: "CMAK",
  proto: "PROT",
  svelte: "SVLT",
  astro: "ASTR",
  scala: "SCLA",
  swift: "SWFT",
  powershell: "PS1",
};

const MIME_EXACT: Record<string, { type: FileIconType; badge?: string }> = {
  "application/vnd.android.package-archive": { type: "apk", badge: "APK" },
  "application/zip": { type: "archive", badge: "ZIP" },
  "application/x-zip-compressed": { type: "archive", badge: "ZIP" },
  "application/x-rar-compressed": { type: "archive", badge: "RAR" },
  "application/vnd.rar": { type: "archive", badge: "RAR" },
  "application/x-7z-compressed": { type: "archive", badge: "7Z" },
  "application/gzip": { type: "archive", badge: "GZ" },
  "application/x-gzip": { type: "archive", badge: "GZ" },
  "application/x-tar": { type: "archive", badge: "TAR" },
  "application/x-bzip2": { type: "archive", badge: "BZ2" },
  "application/x-xz": { type: "archive", badge: "XZ" },
  "application/zstd": { type: "archive", badge: "ZST" },
  "application/x-compressed": { type: "archive", badge: "ZIP" },
  "application/pdf": { type: "pdf", badge: "PDF" },
  "application/msword": { type: "word", badge: "DOC" },
  "application/vnd.openxmlformats-officedocument.wordprocessingml.document": { type: "word", badge: "DOCX" },
  "application/vnd.oasis.opendocument.text": { type: "word", badge: "ODT" },
  "application/rtf": { type: "word", badge: "RTF" },
  "text/rtf": { type: "word", badge: "RTF" },
  "application/vnd.ms-excel": { type: "sheet", badge: "XLS" },
  "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet": { type: "sheet", badge: "XLSX" },
  "application/vnd.oasis.opendocument.spreadsheet": { type: "sheet", badge: "ODS" },
  "text/csv": { type: "sheet", badge: "CSV" },
  "text/tab-separated-values": { type: "sheet", badge: "TSV" },
  "application/vnd.ms-powerpoint": { type: "slide", badge: "PPT" },
  "application/vnd.openxmlformats-officedocument.presentationml.presentation": { type: "slide", badge: "PPTX" },
  "application/vnd.oasis.opendocument.presentation": { type: "slide", badge: "ODP" },
  "text/markdown": { type: "markdown", badge: "MD" },
  "text/x-markdown": { type: "markdown", badge: "MD" },
  "application/json": { type: "config", badge: "JSON" },
  "application/ld+json": { type: "config", badge: "JSON" },
  "application/xml": { type: "config", badge: "XML" },
  "text/xml": { type: "config", badge: "XML" },
  "application/yaml": { type: "config", badge: "YAML" },
  "application/x-yaml": { type: "config", badge: "YAML" },
  "text/yaml": { type: "config", badge: "YAML" },
  "application/toml": { type: "config", badge: "TOML" },
  "application/x-sh": { type: "shell", badge: "SH" },
  "application/x-shellscript": { type: "shell", badge: "SH" },
  "text/x-shellscript": { type: "shell", badge: "SH" },
  "application/x-bat": { type: "shell", badge: "BAT" },
  "application/javascript": { type: "code", badge: "JS" },
  "text/javascript": { type: "code", badge: "JS" },
  "application/typescript": { type: "code", badge: "TS" },
  "text/typescript": { type: "code", badge: "TS" },
  "text/html": { type: "code", badge: "HTML" },
  "text/css": { type: "code", badge: "CSS" },
  "application/sql": { type: "code", badge: "SQL" },
  "text/x-python": { type: "code", badge: "PY" },
  "text/x-rust": { type: "code", badge: "RS" },
  "text/x-go": { type: "code", badge: "GO" },
  "text/x-java-source": { type: "code", badge: "JAVA" },
  "text/x-c": { type: "code", badge: "C" },
  "text/x-c++": { type: "code", badge: "CPP" },
  "application/x-httpd-php": { type: "code", badge: "PHP" },
  "application/x-msdownload": { type: "app", badge: "EXE" },
  "application/vnd.microsoft.portable-executable": { type: "app", badge: "EXE" },
  "application/x-msi": { type: "app", badge: "MSI" },
  "application/x-apple-diskimage": { type: "app", badge: "DMG" },
  "application/vnd.debian.binary-package": { type: "app", badge: "DEB" },
  "application/x-rpm": { type: "app", badge: "RPM" },
  "application/x-executable": { type: "app", badge: "APP" },
  "application/x-iso9660-image": { type: "disk", badge: "ISO" },
  "application/x-raw-disk-image": { type: "disk", badge: "IMG" },
  "application/epub+zip": { type: "ebook", badge: "EPUB" },
  "application/x-mobipocket-ebook": { type: "ebook", badge: "MOBI" },
  "application/vnd.sqlite3": { type: "database", badge: "DB" },
  "application/x-sqlite3": { type: "database", badge: "DB" },
  "application/x-bittorrent": { type: "torrent", badge: "TOR" },
  "application/x-pem-file": { type: "security", badge: "PEM" },
  "application/x-x509-ca-cert": { type: "security", badge: "CRT" },
  "application/pkcs12": { type: "security", badge: "P12" },
  "application/pgp-encrypted": { type: "security", badge: "GPG" },
  "application/pgp-signature": { type: "security", badge: "SIG" },
  "image/vnd.adobe.photoshop": { type: "design", badge: "PSD" },
  "application/postscript": { type: "design", badge: "EPS" },
  "application/vnd.ms-fontobject": { type: "font", badge: "EOT" },
  "application/x-mpegurl": { type: "video", badge: "HLS" },
  "application/vnd.apple.mpegurl": { type: "video", badge: "HLS" },
  "video/mp2t": { type: "video", badge: "TS" },
};

const MIME_SUBTYPE_BADGE: Record<string, string> = {
  jpeg: "JPG",
  png: "PNG",
  gif: "GIF",
  webp: "WEBP",
  avif: "AVIF",
  heic: "HEIC",
  heif: "HEIF",
  bmp: "BMP",
  "svg+xml": "SVG",
  "x-icon": "ICO",
  "vnd.microsoft.icon": "ICO",
  tiff: "TIF",
  mp4: "MP4",
  webm: "WEBM",
  quicktime: "MOV",
  "x-matroska": "MKV",
  "x-msvideo": "AVI",
  mpeg: "MP3",
  mp3: "MP3",
  wav: "WAV",
  "x-wav": "WAV",
  flac: "FLAC",
  "x-flac": "FLAC",
  ogg: "OGG",
  opus: "OPUS",
  aac: "AAC",
  "mp4a-latm": "M4A",
  "x-m4a": "M4A",
  ttf: "TTF",
  otf: "OTF",
  woff: "WOFF",
  woff2: "WOF2",
  plain: "TXT",
};

function formatBadge(ext: string, fallback: string): string {
  if (!ext) return fallback;
  const alias = BADGE_ALIAS[ext];
  if (alias) return alias;
  const clean = ext.replace(/[^a-z0-9]/gi, "").toUpperCase();
  if (!clean) return fallback;
  return clean.length <= 4 ? clean : fallback || clean.slice(0, 4);
}

function buildMeta(type: FileIconType, ext: string, badgeOverride?: string): FileIconMeta {
  const spec = FILE_ICON_SPECS[type];
  const badge = badgeOverride !== undefined ? badgeOverride : formatBadge(ext, spec.defaultBadge);
  return {
    type,
    label: spec.label,
    badge,
    colorVar: spec.colorVar,
    ext,
  };
}

function normalizeBaseName(raw: string): string {
  const trimmed = raw.trim().replace(/[/\\]+$/, "");
  const slash = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
  return (slash >= 0 ? trimmed.slice(slash + 1) : trimmed).trim();
}

/** Extracts normalized lowercase single extension (returns "" for extensionless or trailing dot). */
export function extractExt(rawName: string): string {
  const base = normalizeBaseName(rawName);
  const dot = base.lastIndexOf(".");
  if (dot <= 0 || dot === base.length - 1) return "";
  return base.slice(dot + 1).toLowerCase();
}

function resolveFromMime(rawMime: string): FileIconMeta | null {
  const mime = rawMime.split(";")[0].trim().toLowerCase();
  if (!mime || mime === "application/octet-stream" || mime === "binary/octet-stream") return null;

  const exact = MIME_EXACT[mime];
  if (exact) return buildMeta(exact.type, "", exact.badge);

  const slash = mime.indexOf("/");
  if (slash <= 0) return null;
  const top = mime.slice(0, slash);
  const sub = mime.slice(slash + 1);

  if (top === "image") return buildMeta("image", "", MIME_SUBTYPE_BADGE[sub] ?? "IMG");
  if (top === "video") return buildMeta("video", "", MIME_SUBTYPE_BADGE[sub] ?? "VID");
  if (top === "audio") {
    const audioBadge = sub === "mpeg" ? "MP3" : sub === "mp4" ? "M4A" : (MIME_SUBTYPE_BADGE[sub] ?? "AUD");
    return buildMeta("audio", "", audioBadge);
  }
  if (top === "font" || mime.startsWith("application/font-")) {
    return buildMeta("font", "", MIME_SUBTYPE_BADGE[sub] ?? "FONT");
  }
  if (top === "text") {
    return buildMeta("text", "", MIME_SUBTYPE_BADGE[sub] ?? "TXT");
  }
  return null;
}

/**
 * Resolves the unified visual icon type, format label, badge, and CSS color token
 * for any file or directory entry.
 */
export function resolveFileIcon(input: FileIconInput): FileIconMeta {
  if (input.isDir) return buildMeta("folder", "", "");

  const base = normalizeBaseName(input.name ?? "");
  const lower = base.toLowerCase();

  // 1. Exact special filenames & dotfiles (e.g. Dockerfile, Makefile, .env, LICENSE)
  const special = SPECIAL_NAMES[lower];
  if (special) return buildMeta(special.type, "", special.badge);
  if (lower.startsWith(".env.")) return buildMeta("config", "env", "ENV");

  // 2. Compound extensions (e.g. archive.tar.gz, types.d.ts)
  for (const [suffix, type, badge] of COMPOUND_EXTS) {
    if (lower.length > suffix.length + 1 && lower.endsWith("." + suffix)) {
      return buildMeta(type, suffix, badge);
    }
  }

  // 3. Single extension (case-insensitive)
  const ext = extractExt(base);
  if (ext) {
    const matched = BY_EXT.get(ext);
    if (matched) return buildMeta(matched, ext);
  }

  // 4. MIME fallback (covers extensionless files or unrecognized extensions)
  if (input.mime) {
    const byMime = resolveFromMime(input.mime);
    if (byMime) {
      return ext && !byMime.ext ? { ...byMime, ext } : byMime;
    }
  }

  // 5. Default unknown file fallback (keeps short ASCII ext badge when present)
  const fallbackBadge = ext && /^[a-z0-9]{1,4}$/i.test(ext) ? ext.toUpperCase() : "";
  return buildMeta("other", ext, fallbackBadge);
}

/** Returns all supported extensions grouped by FileIconType (useful for docs & tests). */
export function supportedExtensionsByType(): Record<Exclude<FileIconType, "folder" | "other">, string[]> {
  return Object.fromEntries(EXT_GROUPS) as Record<Exclude<FileIconType, "folder" | "other">, string[]>;
}
