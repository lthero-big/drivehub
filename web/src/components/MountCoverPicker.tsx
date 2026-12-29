// Same-layer mount cover & icon picker inspired by thub's CoverPickerPanel:
// built-in cloud-drive brand presets, SSRF-safe online icon search, remote URL caching, and local upload.
import { useEffect, useRef, useState } from "react";
import { Image as ImageIcon, Link2, Loader2, RotateCcw, Search, Upload } from "lucide-react";
import { authHeaders, call, refreshTokens, tokens } from "../lib/api";
import { cx, errMsg } from "../lib/util";
import { Button, toast } from "../ui/ui";
import { DisclosureRow, SectionPanel, SettingInput, StatusPill } from "../ui/settings-ui";
import {
  MOUNT_BRAND_PRESETS,
  MountBadge,
  MountBrandGlyph,
  MountCardCover,
  resolveMountBrand,
  type MountBrandId,
} from "./MountBrandVisual";

interface CoverSearchItem {
  kind: string;
  source: string;
  title: string;
  image_url: string;
  thumb_url: string;
  format: string;
  width?: number;
  height?: number;
  brand_color?: string;
}

interface StoredCoverResp {
  cover_url: string;
  filename: string;
  format: string;
  bytes: number;
}

const SOURCE_LABEL: Record<string, string> = {
  itunes: "App Store",
  svgl: "SVGL",
  website: "官网",
  favicon: "Favicon",
};

export function MountCoverPicker({
  name,
  kind,
  brand,
  coverUrl,
  coverBrand,
  coverFit,
  onChange,
}: {
  name: string;
  kind: string;
  brand: string;
  coverUrl?: string;
  coverBrand?: string;
  coverFit?: string;
  onChange: (patch: { cover_url?: string; cover_brand?: string; cover_fit?: string }) => void;
}) {
  const [open, setOpen] = useState(false);
  const [tab, setTab] = useState<"search" | "upload">("search");
  const resolved = resolveMountBrand({ name, kind, brand, explicitBrand: coverBrand });
  const [query, setQuery] = useState(() => name.trim() || resolved.searchTerm);
  const [searching, setSearching] = useState(false);
  const [results, setResults] = useState<CoverSearchItem[] | null>(null);
  const [searchErr, setSearchErr] = useState<string | null>(null);
  const [cachingUrl, setCachingUrl] = useState<string | null>(null);
  const [pasteUrl, setPasteUrl] = useState("");
  const [uploading, setUploading] = useState(false);
  const fileRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    if (!query.trim()) {
      setQuery(name.trim() || resolved.searchTerm);
    }
  }, [name, resolved.searchTerm]); // eslint-disable-line react-hooks/exhaustive-deps

  const runSearch = async (termOverride?: string) => {
    const q = (termOverride ?? query).trim();
    if (!q) return;
    setSearching(true);
    setSearchErr(null);
    try {
      const resp = await call<{ items: CoverSearchItem[] }>(
        "GET",
        `/api/mounts/covers/search?q=${encodeURIComponent(q)}`,
      );
      setResults(resp.items ?? []);
    } catch (e) {
      setSearchErr(errMsg(e));
      setResults([]);
    } finally {
      setSearching(false);
    }
  };

  const cacheRemote = async (url: string) => {
    const trimmed = url.trim();
    if (!trimmed) return;
    setCachingUrl(trimmed);
    try {
      const stored = await call<StoredCoverResp>("POST", "/api/mounts/covers/cache", { url: trimmed });
      onChange({ cover_url: stored.cover_url, cover_fit: coverFit || "contain" });
      toast.ok("已缓存并应用网盘封面");
    } catch (e) {
      toast.err(errMsg(e));
    } finally {
      setCachingUrl(null);
    }
  };

  const uploadLocal = async (file: File) => {
    if (file.size > 5 * 1024 * 1024) {
      toast.err("图片不能超过 5 MiB");
      return;
    }
    setUploading(true);
    try {
      const go = () =>
        fetch("/api/mounts/covers/upload", {
          method: "POST",
          headers: {
            ...authHeaders(),
            "content-type": file.type || "application/octet-stream",
          },
          body: file,
        });
      let res = await go();
      if (res.status === 401 && tokens.get() && (await refreshTokens())) {
        res = await go();
      }
      const data = await res.json().catch(() => ({}));
      if (!res.ok) throw new Error(data?.error || `HTTP ${res.status}`);
      const stored = data as StoredCoverResp;
      onChange({ cover_url: stored.cover_url, cover_fit: coverFit || "contain" });
      toast.ok("已上传并应用网盘封面");
    } catch (e) {
      toast.err(errMsg(e));
    } finally {
      setUploading(false);
      if (fileRef.current) fileRef.current.value = "";
    }
  };

  const hasCustom = Boolean(coverUrl?.trim() || coverBrand?.trim());
  const fit = coverFit === "cover" ? "cover" : "contain";

  return (
    <SectionPanel flush>
      <DisclosureRow
        title="封面与品牌图标"
        summary="自定义全部文件网格卡片封面与侧栏图标，支持内置品牌、在线搜图与本地上传"
        icon={<ImageIcon />}
        open={open}
        onOpenChange={setOpen}
        badge={
          <div className="flex items-center gap-2">
            <MountBadge
              name={name}
              kind={kind}
              brand={brand}
              explicitBrand={coverBrand}
              coverUrl={coverUrl}
              size="xs"
            />
            {hasCustom ? (
              <StatusPill tone="accent" dot={false}>
                已自定义
              </StatusPill>
            ) : (
              <StatusPill tone="neutral" dot={false}>
                {resolved.shortLabel}
              </StatusPill>
            )}
          </div>
        }
      >
        <div className="space-y-4" data-mount-cover-picker="">
          {/* Live card + badge preview & fit toggle */}
          <div className="flex flex-col gap-4 rounded-xl border border-line-1 bg-surface-0/75 p-3 sm:flex-row sm:items-center">
            <div className="w-36 shrink-0 overflow-hidden rounded-xl border border-line bg-panel">
              <div className="aspect-[4/3]">
                <MountCardCover
                  name={name || resolved.label}
                  kind={kind}
                  brand={brand}
                  explicitBrand={coverBrand}
                  coverUrl={coverUrl}
                  coverFit={fit}
                />
              </div>
              <div className="flex items-center gap-1.5 border-t border-line/70 px-2 py-1.5">
                <MountBadge
                  name={name}
                  kind={kind}
                  brand={brand}
                  explicitBrand={coverBrand}
                  coverUrl={coverUrl}
                  size="xs"
                />
                <span className="truncate text-xs font-medium text-fg">
                  {name.trim() || resolved.label}
                </span>
              </div>
            </div>

            <div className="min-w-0 flex-1 space-y-2.5">
              <div className="flex flex-wrap items-center gap-2">
                <div className="inline-flex items-center gap-0.5 rounded-xl border border-line-1 bg-surface-2/60 p-0.5">
                  <button
                    type="button"
                    onClick={() => setTab("search")}
                    className={cx(
                      "inline-flex h-7 items-center gap-1.5 rounded-[9px] px-2.5 text-xs font-medium transition-colors",
                      tab === "search"
                        ? "bg-surface-1 text-fg shadow-xs"
                        : "text-fg-3 hover:text-fg",
                    )}
                  >
                    <Search className="size-3.5" /> 品牌与在线搜图
                  </button>
                  <button
                    type="button"
                    onClick={() => setTab("upload")}
                    className={cx(
                      "inline-flex h-7 items-center gap-1.5 rounded-[9px] px-2.5 text-xs font-medium transition-colors",
                      tab === "upload"
                        ? "bg-surface-1 text-fg shadow-xs"
                        : "text-fg-3 hover:text-fg",
                    )}
                  >
                    <Upload className="size-3.5" /> 本地上传 / 链接
                  </button>
                </div>
                {hasCustom && (
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() => onChange({ cover_url: "", cover_brand: "", cover_fit: "" })}
                  >
                    <RotateCcw className="size-3.5" /> 恢复默认
                  </Button>
                )}
              </div>

              {coverUrl && (
                <div className="flex flex-wrap items-center gap-2 text-xs">
                  <span className="text-fg-3">展示方式：</span>
                  {(
                    [
                      ["contain", "图标舞台（居中）"],
                      ["cover", "整图铺满"],
                    ] as const
                  ).map(([val, lbl]) => (
                    <button
                      key={val}
                      type="button"
                      onClick={() => onChange({ cover_fit: val })}
                      className={cx(
                        "rounded-lg border px-2 py-1 text-xs transition-colors",
                        fit === val
                          ? "border-accent/45 bg-accent-soft font-medium text-accent"
                          : "border-line-1 bg-surface-1 text-fg-3 hover:text-fg",
                      )}
                    >
                      {lbl}
                    </button>
                  ))}
                </div>
              )}

              <p className="text-xs text-fg-4">
                选中在线图片后会自动经服务端安全下载并缓存到本地数据目录，不依赖外链可用性。
              </p>
            </div>
          </div>

          {tab === "search" ? (
            <div className="space-y-3">
              {/* Built-in cloud-drive brand chips */}
              <div className="space-y-1.5">
                <p className="text-[12px] font-medium text-fg-2">内置网盘品牌（点击直接应用，双击可搜官方高清图）</p>
                <div className="flex flex-wrap gap-1.5">
                  {MOUNT_BRAND_PRESETS.map((b) => {
                    const active = !coverUrl && resolved.id === b.id;
                    return (
                      <button
                        key={b.id}
                        type="button"
                        onClick={() => {
                          onChange({ cover_brand: b.id as MountBrandId, cover_url: "" });
                          setQuery(b.searchTerm);
                        }}
                        onDoubleClick={() => {
                          setQuery(b.searchTerm);
                          void runSearch(b.searchTerm);
                        }}
                        className={cx(
                          "inline-flex h-8 items-center gap-1.5 rounded-lg border px-2 text-[12px] transition-colors",
                          active
                            ? "border-accent/50 bg-accent-soft font-medium text-accent"
                            : "border-line-1 bg-surface-1 text-fg-2 hover:border-line-2 hover:bg-surface-2/60",
                        )}
                      >
                        <MountBrandGlyph brand={b.id} className="size-4" />
                        <span>{b.shortLabel}</span>
                      </button>
                    );
                  })}
                </div>
              </div>

              {/* Online image search bar */}
              <div className="space-y-2">
                <p className="text-[12px] font-medium text-fg-2">在线搜图（聚合 App Store 图标 / SVGL / 官网图标）</p>
                <div className="flex flex-col gap-2 sm:flex-row">
                  <SettingInput
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        e.preventDefault();
                        void runSearch();
                      }
                    }}
                    placeholder="输入网盘名或域名，例如：OneDrive、115网盘、阿里云盘、dropbox.com"
                    className="flex-1"
                    data-testid="mount-cover-search-input"
                  />
                  <Button
                    size="sm"
                    variant="primary"
                    loading={searching}
                    onClick={() => void runSearch()}
                    data-testid="mount-cover-search-btn"
                  >
                    <Search className="size-3.5" /> 搜图
                  </Button>
                </div>

                {searchErr && <p className="text-[12px] text-danger">{searchErr}</p>}

                {results && results.length === 0 && !searching && !searchErr && (
                  <p className="rounded-lg border border-line-1 bg-surface-0/70 px-3 py-4 text-center text-[12px] text-fg-3">
                    未找到匹配图片，可尝试英文名（如 OneDrive、PikPak）或直接输入官网域名。
                  </p>
                )}

                {results && results.length > 0 && (
                  <div className="grid grid-cols-3 gap-2 sm:grid-cols-6" data-testid="mount-cover-results">
                    {results.map((item) => {
                      const busy = cachingUrl === item.image_url;
                      return (
                        <button
                          key={item.image_url}
                          type="button"
                          disabled={!!cachingUrl}
                          onClick={() => void cacheRemote(item.image_url)}
                          title={`${item.title} (${SOURCE_LABEL[item.source] ?? item.source})`}
                          className="group relative flex flex-col items-center gap-1 rounded-xl border border-line-1 bg-surface-1 p-2 text-center transition-colors hover:border-accent/50 hover:bg-surface-2/60 disabled:opacity-60"
                        >
                          <div className="relative flex size-12 items-center justify-center overflow-hidden rounded-xl bg-surface-0">
                            <img
                              src={item.thumb_url}
                              alt={item.title}
                              loading="lazy"
                              className="size-full object-contain"
                            />
                            {busy && (
                              <span className="absolute inset-0 flex items-center justify-center bg-black/45 text-white">
                                <Loader2 className="size-4 animate-spin" />
                              </span>
                            )}
                          </div>
                          <span className="w-full truncate text-[11px] text-fg-2">{item.title}</span>
                          <span className="font-mono text-[10px] text-fg-4">
                            {SOURCE_LABEL[item.source] ?? item.source}
                          </span>
                        </button>
                      );
                    })}
                  </div>
                )}
              </div>
            </div>
          ) : (
            <div className="space-y-3">
              <div className="flex flex-wrap items-center gap-2">
                <input
                  ref={fileRef}
                  type="file"
                  accept="image/png,image/jpeg,image/webp,image/gif,image/svg+xml,.ico"
                  className="hidden"
                  onChange={(e) => {
                    const f = e.target.files?.[0];
                    if (f) void uploadLocal(f);
                  }}
                />
                <Button
                  size="sm"
                  variant="outline"
                  loading={uploading}
                  onClick={() => fileRef.current?.click()}
                >
                  <Upload className="size-3.5" /> 选择本地图片（PNG / JPG / WebP / SVG，≤ 5 MiB）
                </Button>
              </div>
              <div className="flex flex-col gap-2 sm:flex-row">
                <SettingInput
                  value={pasteUrl}
                  onChange={(e) => setPasteUrl(e.target.value)}
                  placeholder="或粘贴 https:// 图片链接，由服务端拉取并缓存"
                  className="flex-1"
                />
                <Button
                  size="sm"
                  variant="primary"
                  loading={!!cachingUrl && cachingUrl === pasteUrl.trim()}
                  disabled={!pasteUrl.trim()}
                  onClick={() => void cacheRemote(pasteUrl)}
                >
                  <Link2 className="size-3.5" /> 拉取并缓存
                </Button>
              </div>
            </div>
          )}
        </div>
      </DisclosureRow>
    </SectionPanel>
  );
}
