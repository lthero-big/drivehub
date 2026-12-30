import { useEffect, useState } from "react";
import { AlertTriangle, Check, Copy, ExternalLink, FolderOpen } from "lucide-react";
import { client, ok } from "../lib/api";
import {
  galleryAdmin,
  galleryPublicUrl,
  isValidSlug,
  SORT_ORDER_LABELS,
  suggestSlug,
  THEME_LABELS,
  VISIBILITY_LABELS,
  type AdminGallery,
} from "../lib/gallery";
import {
  DEFAULT_GALLERY_FORM_VALUES,
  isP115RootPath,
  type MountPathHint,
} from "../lib/galleryMedia";
import { copy } from "../lib/shares";
import { errMsg } from "../lib/util";
import { LoadingButton } from "../ui/motion";
import { InlineNote } from "../ui/settings-ui";
import { Button, Field, Input, Modal, Select, Switch, toast } from "../ui/ui";
import { DirPicker } from "./DirPicker";

export function GalleryFormModal({
  open,
  editing,
  initialRootPath,
  onClose,
  onSaved,
}: {
  open: boolean;
  editing?: AdminGallery | null;
  initialRootPath?: string;
  onClose: () => void;
  onSaved: (gallery: AdminGallery) => void;
}) {
  const isEdit = Boolean(editing);

  const [title, setTitle] = useState("");
  const [slug, setSlug] = useState("");
  const [slugTouched, setSlugTouched] = useState(false);
  const [subtitle, setSubtitle] = useState("");
  const [description, setDescription] = useState("");
  const [rootPath, setRootPath] = useState("");
  const [defaultView, setDefaultView] = useState<string>(DEFAULT_GALLERY_FORM_VALUES.default_view);
  const [theme, setTheme] = useState<string>(DEFAULT_GALLERY_FORM_VALUES.theme);
  const [visibility, setVisibility] = useState<string>(DEFAULT_GALLERY_FORM_VALUES.visibility);
  const [password, setPassword] = useState("");
  const [sortOrder, setSortOrder] = useState<string>(DEFAULT_GALLERY_FORM_VALUES.sort_order);
  const [allowDownload, setAllowDownload] = useState<boolean>(DEFAULT_GALLERY_FORM_VALUES.allow_download);
  const [includeVideos, setIncludeVideos] = useState<boolean>(DEFAULT_GALLERY_FORM_VALUES.include_videos);
  const [includeAudio, setIncludeAudio] = useState<boolean>(DEFAULT_GALLERY_FORM_VALUES.include_audio);
  const [stripGps, setStripGps] = useState<boolean>(DEFAULT_GALLERY_FORM_VALUES.strip_gps);
  const [showExif, setShowExif] = useState<boolean>(DEFAULT_GALLERY_FORM_VALUES.show_exif);
  const [recursive, setRecursive] = useState<boolean>(DEFAULT_GALLERY_FORM_VALUES.recursive);
  const [enabled, setEnabled] = useState<boolean>(DEFAULT_GALLERY_FORM_VALUES.enabled);
  const [mounts, setMounts] = useState<MountPathHint[]>([]);

  const [pickDir, setPickDir] = useState(false);
  const [created, setCreated] = useState<AdminGallery | null>(null);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (!open) return;
    let live = true;
    ok(client.GET("/api/fs/list", { params: { query: { path: "/" } } }))
      .then((r) => {
        if (!live) return;
        setMounts(
          r.items.map((m) => ({
            name: m.name,
            path: m.path,
            mount_kind: m.mount_kind,
          })),
        );
      })
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    setCreated(null);
    setCopied(false);
    if (editing) {
      setTitle(editing.title);
      setSlug(editing.slug);
      setSlugTouched(true);
      setSubtitle(editing.subtitle);
      setDescription(editing.description);
      setRootPath(editing.root_path);
      setDefaultView(editing.default_view);
      setTheme(editing.theme);
      setVisibility(editing.visibility);
      setPassword("");
      setSortOrder(editing.sort_order);
      setAllowDownload(editing.allow_download);
      setIncludeVideos(Boolean(editing.include_videos));
      setIncludeAudio(Boolean(editing.include_audio));
      setStripGps(editing.strip_gps);
      setShowExif(editing.show_exif);
      setRecursive(editing.recursive);
      setEnabled(editing.enabled);
    } else {
      const rp = initialRootPath ?? "";
      const folderName = rp.split("/").filter(Boolean).slice(-1)[0] ?? "";
      setTitle(folderName);
      setSlug(rp ? suggestSlug(rp) : "");
      setSlugTouched(false);
      setSubtitle("");
      setDescription("");
      setRootPath(rp);
      setDefaultView(DEFAULT_GALLERY_FORM_VALUES.default_view);
      setTheme(DEFAULT_GALLERY_FORM_VALUES.theme);
      setVisibility(DEFAULT_GALLERY_FORM_VALUES.visibility);
      setPassword("");
      setSortOrder(DEFAULT_GALLERY_FORM_VALUES.sort_order);
      setAllowDownload(DEFAULT_GALLERY_FORM_VALUES.allow_download);
      setIncludeVideos(DEFAULT_GALLERY_FORM_VALUES.include_videos);
      setIncludeAudio(DEFAULT_GALLERY_FORM_VALUES.include_audio);
      setStripGps(DEFAULT_GALLERY_FORM_VALUES.strip_gps);
      setShowExif(DEFAULT_GALLERY_FORM_VALUES.show_exif);
      setRecursive(DEFAULT_GALLERY_FORM_VALUES.recursive);
      setEnabled(DEFAULT_GALLERY_FORM_VALUES.enabled);
    }
  }, [open, editing, initialRootPath]);

  const cleanSlug = slug.trim().toLowerCase();
  const slugOk = isValidSlug(cleanSlug);
  const needPassword = visibility === "password" && (!isEdit || !editing?.has_password) && !password.trim();
  const canSubmit = title.trim().length > 0 && rootPath.trim().length > 0 && slugOk && !needPassword;
  const mediaEnabled = includeVideos || includeAudio;
  const isP115Source = isP115RootPath(rootPath, mounts);

  const submit = async () => {
    if (!canSubmit) {
      if (!slugOk) toast.err("Slug 需为 3–64 位小写字母、数字或连字符，且不可使用保留字");
      else if (needPassword) toast.err("密码访问模式需要设置访问密码");
      return;
    }
    try {
      if (isEdit && editing) {
        const updated = await galleryAdmin.patch(editing.id, {
          slug: cleanSlug,
          title: title.trim(),
          subtitle: subtitle.trim(),
          description: description.trim(),
          root_path: rootPath.trim(),
          default_view: defaultView,
          theme,
          visibility,
          ...(password.trim() ? { password: password.trim() } : {}),
          sort_order: sortOrder,
          allow_download: allowDownload,
          include_videos: includeVideos,
          include_audio: includeAudio,
          strip_gps: stripGps,
          show_exif: showExif,
          recursive,
          enabled,
        });
        toast.ok("展厅配置已保存");
        onSaved(updated);
        onClose();
      } else {
        const res = await galleryAdmin.create({
          slug: cleanSlug,
          title: title.trim(),
          subtitle: subtitle.trim(),
          description: description.trim(),
          root_path: rootPath.trim(),
          default_view: defaultView,
          theme,
          visibility,
          ...(password.trim() ? { password: password.trim() } : {}),
          sort_order: sortOrder,
          allow_download: allowDownload,
          include_videos: includeVideos,
          include_audio: includeAudio,
          strip_gps: stripGps,
          show_exif: showExif,
          recursive,
          enabled,
        });
        toast.ok("公开展厅已发布");
        onSaved(res);
        setCreated(res);
      }
    } catch (e) {
      toast.err(errMsg(e));
      throw e;
    }
  };

  const publicHref = created ? galleryPublicUrl(created.slug) : "";

  return (
    <>
      <Modal
        open={open}
        onClose={onClose}
        wide
        title={created ? "公开展厅已发布" : isEdit ? `编辑展厅 · ${editing?.title}` : "发布为公开展厅"}
        footer={
          created ? (
            <>
              <Button variant="ghost" onClick={onClose}>
                关闭
              </Button>
              <Button
                variant="primary"
                onClick={() => window.open(`/g/${encodeURIComponent(created.slug)}`, "_blank", "noopener")}
              >
                <ExternalLink className="size-4" /> 打开展厅
              </Button>
            </>
          ) : (
            <>
              <Button variant="ghost" onClick={onClose}>
                取消
              </Button>
              <LoadingButton variant="primary" disabled={!canSubmit} onClick={submit} data-gallery-form-submit>
                {isEdit ? "保存修改" : "发布展厅"}
              </LoadingButton>
            </>
          )
        }
      >
        {created ? (
          <div className="space-y-4 text-sm" data-gallery-created>
            <p className="text-muted">
              匿名访客无需登录即可通过下方链接访问纯净的公开展厅（包含无限漫游拼接墙、相纸叠卡与 3D 弯曲版画廊三视图）：
            </p>
            <div className="flex gap-2">
              <Input readOnly value={publicHref} className="min-w-0 flex-1 font-mono text-xs" onFocus={(e) => e.currentTarget.select()} />
              <Button
                type="button"
                onClick={() =>
                  copy(publicHref).then(
                    () => {
                      setCopied(true);
                      toast.ok("展厅链接已复制");
                      setTimeout(() => setCopied(false), 1800);
                    },
                    () => toast.err("复制失败"),
                  )
                }
              >
                {copied ? <Check className="size-4 text-ok" /> : <Copy className="size-4" />}
                {copied ? "已复制" : "复制链接"}
              </Button>
            </div>
            <div className="flex flex-wrap gap-2 text-xs text-muted">
              <span>目录：{created.root_path}</span>
              <span>·</span>
              <span>共 {created.photo_count} 项</span>
              <span>·</span>
              <span>{VISIBILITY_LABELS[created.visibility] ?? created.visibility}</span>
            </div>
          </div>
        ) : (
          <div className="space-y-3.5" data-gallery-form>
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <Field label="展厅标题">
                <Input
                  value={title}
                  onChange={(e) => setTitle(e.target.value)}
                  placeholder="例如：京都秋日胶片集"
                  data-gallery-title-input
                />
              </Field>
              <Field
                label="访问路径 Slug"
                hint={
                  cleanSlug
                    ? slugOk
                      ? `公开访问地址：/g/${cleanSlug}`
                      : "需 3–64 位小写字母/数字/连字符，避开保留字"
                    : "例如：kyoto-autumn-2026"
                }
              >
                <Input
                  value={slug}
                  onChange={(e) => {
                    setSlugTouched(true);
                    setSlug(e.target.value.toLowerCase());
                  }}
                  placeholder="kyoto-autumn-2026"
                  className="font-mono text-[13px]"
                  data-gallery-slug-input
                />
              </Field>
            </div>

            <Field label="源目录" hint="仅开放此目录内已启用类型的媒体文件，严密隔离网盘其余路径">
              <div className="flex gap-2">
                <Input
                  value={rootPath}
                  onChange={(e) => {
                    const next = e.target.value;
                    setRootPath(next);
                    if (!slugTouched && next) setSlug(suggestSlug(next));
                  }}
                  placeholder="/local/Photos/Kyoto"
                  className="min-w-0 flex-1 font-mono text-[13px]"
                  data-gallery-rootpath-input
                />
                <Button type="button" onClick={() => setPickDir(true)}>
                  <FolderOpen className="size-4" /> 选择目录
                </Button>
              </div>
            </Field>

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <Field label="副标题（可选）">
                <Input
                  value={subtitle}
                  onChange={(e) => setSubtitle(e.target.value)}
                  placeholder="一两句展厅导语"
                  data-gallery-subtitle-input
                />
              </Field>
              <Field label="排序方式">
                <Select value={sortOrder} onChange={(e) => setSortOrder(e.target.value)}>
                  {Object.entries(SORT_ORDER_LABELS).map(([k, v]) => (
                    <option key={k} value={k}>
                      {v}
                    </option>
                  ))}
                </Select>
              </Field>
            </div>

            <Field label="展厅简介（可选）">
              <textarea
                rows={2}
                value={description}
                onChange={(e) => setDescription(e.target.value)}
                placeholder="展厅策展背景或拍摄说明…"
                className="field-input w-full resize-y rounded-xl border border-line bg-panel px-3 py-2 text-sm outline-none placeholder:text-faint hover:border-faint/60 focus:border-accent"
              />
            </Field>

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
              <Field label="默认视图">
                <Select value={defaultView} onChange={(e) => setDefaultView(e.target.value)}>
                  <option value="wall">拼接墙（wall）</option>
                  <option value="deck">相纸叠卡（deck）</option>
                  <option value="corridor">3D 弯曲版画廊（corridor）</option>
                </Select>
              </Field>
              <Field label="画廊主题">
                <Select value={theme} onChange={(e) => setTheme(e.target.value)}>
                  {Object.entries(THEME_LABELS).map(([k, v]) => (
                    <option key={k} value={k}>
                      {v}
                    </option>
                  ))}
                </Select>
              </Field>
              <Field label="可见性">
                <Select value={visibility} onChange={(e) => setVisibility(e.target.value)} data-gallery-visibility>
                  {Object.entries(VISIBILITY_LABELS).map(([k, v]) => (
                    <option key={k} value={k}>
                      {v}
                    </option>
                  ))}
                </Select>
              </Field>
            </div>

            {visibility === "password" && (
              <Field
                label="访问密码"
                hint={isEdit && editing?.has_password ? "留空保持原密码不变；修改后旧访客令牌将失效" : "访客需输入此密码后解锁浏览"}
              >
                <Input
                  type="password"
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                  placeholder={isEdit && editing?.has_password ? "留空保持原密码" : "设置展厅访问密码"}
                  data-gallery-password-field
                />
              </Field>
            )}

            <div className="grid grid-cols-1 gap-2 rounded-xl border border-line bg-panel-2/60 p-3 sm:grid-cols-2">
              <Switch checked={enabled} onChange={setEnabled} label="启用该展厅" />
              <Switch checked={recursive} onChange={setRecursive} label="递归子目录（子目录作为章节地块）" />
              <div data-gallery-include-videos>
                <Switch checked={includeVideos} onChange={setIncludeVideos} label="包含视频" />
              </div>
              <div data-gallery-include-audio>
                <Switch checked={includeAudio} onChange={setIncludeAudio} label="包含音频" />
              </div>
              {mediaEnabled && (
                <div className="space-y-2 sm:col-span-2" data-gallery-media-warning>
                  <InlineNote tone="warn">
                    开启后，目录内的视频和音频会公开给所有能打开该展厅的人，在线播放将占用服务器和网盘流量（默认仅在线播放，不提供下载）。
                  </InlineNote>
                  {isP115Source && (
                    <div data-gallery-p115-warning>
                      <InlineNote tone="danger">
                        <span className="inline-flex items-start gap-1.5">
                          <AlertTriangle className="mt-0.5 size-3.5 shrink-0" />
                          <span>
                            当前源目录位于 115 网盘，大范围公开音视频播放容易触发 115 限流或风控，不建议大范围公开。
                          </span>
                        </span>
                      </InlineNote>
                    </div>
                  )}
                </div>
              )}
              <Switch checked={stripGps} onChange={setStripGps} label="剥离 GPS 经纬度（保护拍摄隐私）" />
              <Switch checked={showExif} onChange={setShowExif} label="展示相机 EXIF 拍摄参数" />
              <div data-gallery-allow-download>
                <Switch checked={allowDownload} onChange={setAllowDownload} label="允许下载" />
              </div>
            </div>
          </div>
        )}
      </Modal>

      <DirPicker
        open={pickDir}
        title="选择展厅目录"
        start={rootPath || "/"}
        onClose={() => setPickDir(false)}
        onPick={(dir) => {
          setRootPath(dir);
          const name = dir.split("/").filter(Boolean).slice(-1)[0] ?? "";
          if (!title.trim() && name) setTitle(name);
          if (!slugTouched) setSlug(suggestSlug(dir));
          setPickDir(false);
        }}
      />
    </>
  );
}
