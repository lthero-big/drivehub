import { useEffect, useState } from "react";
import { ArrowDownToLine, Check, Eye, EyeOff, Image as ImageIcon, Loader2, Sparkles, Star, Wand2 } from "lucide-react";
import {
  AI_STYLE_OPTIONS,
  galleryAdmin,
  type AiCaptionStyle,
  type PublicPhotoItem,
} from "../lib/gallery";
import { isImageItem } from "../lib/galleryMedia";
import { errMsg } from "../lib/util";
import { toast } from "../ui/ui";

/**
 * In-place WYSIWYG editor for admins inside /g/{slug} (used in Spatial Wall, Photo Deck, and 3D Corridor).
 * Includes single-photo AI caption generation (multi-style) and one-click adopt-to-handwritten.
 * Never mounted or rendered for anonymous visitors (`can_edit` is strictly false).
 */
export function PhotoEditPanel({
  galleryId,
  item,
  isCover,
  aiVisionConfigured,
  onUpdated,
  onClose,
  compact,
}: {
  galleryId: number;
  item: PublicPhotoItem;
  isCover: boolean;
  aiVisionConfigured?: boolean;
  onUpdated: (updated: PublicPhotoItem, setAsCover?: boolean) => void;
  onClose?: () => void;
  compact?: boolean;
}) {
  const [title, setTitle] = useState(item.user_title ?? "");
  const [location, setLocation] = useState(item.location_label ?? "");
  const [caption, setCaption] = useState(item.user_caption ?? "");
  const [featured, setFeatured] = useState(item.featured);
  const [hidden, setHidden] = useState(item.hidden);
  const [saving, setSaving] = useState(false);
  const [savedAt, setSavedAt] = useState(0);

  const [aiStyle, setAiStyle] = useState<AiCaptionStyle>("editorial");
  const [aiBusy, setAiBusy] = useState(false);

  useEffect(() => {
    setTitle(item.user_title ?? "");
    setLocation(item.location_label ?? "");
    setCaption(item.user_caption ?? "");
    setFeatured(item.featured);
    setHidden(item.hidden);
    setSavedAt(0);
  }, [item.rel, item.user_title, item.location_label, item.user_caption, item.featured, item.hidden]);

  const save = async (extra?: { set_as_cover?: boolean; featured?: boolean; hidden?: boolean }) => {
    setSaving(true);
    try {
      const nextFeatured = extra?.featured ?? featured;
      const nextHidden = extra?.hidden ?? hidden;
      const updated = await galleryAdmin.patchPhotoMeta(galleryId, {
        rel: item.rel,
        user_title: title,
        user_caption: caption,
        location_label: location,
        featured: nextFeatured,
        hidden: nextHidden,
        set_as_cover: extra?.set_as_cover,
      });
      setFeatured(updated.featured);
      setHidden(updated.hidden);
      setSavedAt(Date.now());
      onUpdated(updated, extra?.set_as_cover);
      toast.ok(extra?.set_as_cover ? "已设为展厅封面" : "照片说明已保存");
    } catch (e) {
      toast.err(errMsg(e));
    } finally {
      setSaving(false);
    }
  };

  const runAiCaption = async () => {
    if (aiBusy) return;
    setAiBusy(true);
    try {
      const updated = await galleryAdmin.aiCaption(galleryId, {
        rel: item.rel,
        style: aiStyle,
        force: true,
      });
      onUpdated(updated);
      toast.ok("AI 图像解读已生成");
    } catch (e) {
      const msg = errMsg(e);
      if (/not configured/i.test(msg)) {
        toast.err("尚未配置 AI 视觉模型，请前往「AI 中心 → 模型与通道」配置");
      } else {
        toast.err(msg);
      }
    } finally {
      setAiBusy(false);
    }
  };

  const adoptAiToHandwritten = () => {
    if (item.ai_title) setTitle(item.ai_title);
    if (item.ai_caption) setCaption(item.ai_caption);
    toast.ok("已采用 AI 文案到编辑框，可润色后点击「保存说明」");
  };

  const hasAiDraft = Boolean(item.ai_title?.trim() || item.ai_caption?.trim());
  const isImage = isImageItem(item);

  return (
    <div
      data-photo-edit-panel
      className="dh-wall-selectable space-y-2.5 rounded-xl border p-3 text-[13px]"
      style={{
        background: "var(--gal-surface-2)",
        borderColor: "var(--gal-border-strong)",
      }}
      onPointerDown={(e) => e.stopPropagation()}
      onMouseDown={(e) => e.stopPropagation()}
      onClick={(e) => e.stopPropagation()}
    >
      <div className="flex items-center justify-between gap-2">
        <span className="inline-flex items-center gap-1.5 text-[11.5px] font-medium" style={{ color: "var(--gal-accent)" }}>
          <Sparkles className="size-3.5" />
          {isImage ? "原地编辑照片说明" : "原地编辑作品说明"}
        </span>
        {onClose && (
          <button
            type="button"
            onClick={onClose}
            className="text-[11.5px] underline-offset-2 hover:underline"
            style={{ color: "var(--gal-ink-3)" }}
          >
            收起编辑
          </button>
        )}
      </div>

      {/* Admin AI Captioning Bar (images only; video & audio never call AI) */}
      {isImage && (
        <div
          data-photo-ai-bar
          className="space-y-2 rounded-lg border p-2.5"
          style={{
            background: "var(--gal-surface)",
            borderColor: "var(--gal-border)",
          }}
        >
        <div className="flex flex-wrap items-center justify-between gap-1.5">
          <div className="flex flex-wrap items-center gap-1" role="group" aria-label="AI 解读风格">
            {AI_STYLE_OPTIONS.map((opt) => {
              const active = aiStyle === opt.value;
              return (
                <button
                  key={opt.value}
                  type="button"
                  data-ai-style={opt.value}
                  data-active={active ? "true" : "false"}
                  title={opt.desc}
                  disabled={aiBusy}
                  onClick={() => setAiStyle(opt.value)}
                  className="rounded-full border px-2 py-0.5 text-[11px] font-medium transition"
                  style={{
                    borderColor: active ? "var(--gal-accent)" : "var(--gal-border-strong)",
                    background: active ? "var(--gal-accent-soft)" : "transparent",
                    color: active ? "var(--gal-accent)" : "var(--gal-ink-2)",
                  }}
                >
                  {opt.label}
                </button>
              );
            })}
          </div>

          <button
            type="button"
            disabled={aiBusy}
            onClick={() => void runAiCaption()}
            data-ai-caption-btn
            className="inline-flex h-7 items-center gap-1 rounded-full border px-2.5 text-[11.5px] font-medium transition hover:opacity-85 disabled:opacity-50"
            style={{
              borderColor: "var(--gal-accent)",
              background: "var(--gal-accent-soft)",
              color: "var(--gal-accent)",
            }}
          >
            {aiBusy ? <Loader2 className="size-3 animate-spin" /> : <Wand2 className="size-3" />}
            {aiBusy ? "解读中…" : hasAiDraft ? "重新 AI 解读" : "AI 解读"}
          </button>
        </div>

        {aiVisionConfigured === false && (
          <p className="text-[11px]" style={{ color: "var(--gal-ink-3)" }}>
            未检测到 AI 视觉配置，可在{" "}
            <a
              href="/#/admin/ai/models"
              target="_blank"
              rel="noreferrer"
              className="underline underline-offset-2"
              style={{ color: "var(--gal-accent)" }}
            >
              AI 中心 → 模型与通道
            </a>{" "}
            填写 API Key。
          </p>
        )}

        {hasAiDraft && (
          <div
            data-ai-draft-box
            className="space-y-1.5 rounded-lg border px-2.5 py-2 text-[12px]"
            style={{
              borderColor: "var(--gal-border)",
              background: "var(--gal-bg-alt)",
            }}
          >
            <div className="flex flex-wrap items-center justify-between gap-1.5">
              <span className="inline-flex items-center gap-1 text-[10.5px] font-medium" style={{ color: "var(--gal-ink-3)" }}>
                <Sparkles className="size-3" />
                AI 解读底稿
              </span>
              <button
                type="button"
                data-ai-adopt-btn
                onClick={adoptAiToHandwritten}
                className="inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[11px] font-medium transition hover:opacity-85"
                style={{
                  borderColor: "var(--gal-border-strong)",
                  background: "var(--gal-surface)",
                  color: "var(--gal-ink)",
                }}
              >
                <ArrowDownToLine className="size-3" />
                采用 AI 文案到我的手写说明
              </button>
            </div>
            {item.ai_title && (
              <p className="font-medium leading-snug" style={{ color: "var(--gal-ink)" }}>
                {item.ai_title}
              </p>
            )}
            {item.ai_caption && (
              <p className="line-clamp-3 leading-relaxed" style={{ color: "var(--gal-ink-2)" }}>
                {item.ai_caption}
              </p>
            )}
            {item.ai_tags && item.ai_tags.length > 0 && (
              <div className="flex flex-wrap gap-1 pt-0.5">
                {item.ai_tags.map((t) => (
                  <span
                    key={t}
                    className="rounded-full px-1.5 py-0.5 text-[10.5px]"
                    style={{ background: "var(--gal-surface)", color: "var(--gal-ink-3)" }}
                  >
                    #{t}
                  </span>
                ))}
              </div>
            )}
          </div>
        )}
        </div>
      )}

      <div className={compact ? "space-y-2" : "grid grid-cols-1 gap-2 sm:grid-cols-2"}>
        <label className="block space-y-1">
          <span className="block text-[11px]" style={{ color: "var(--gal-ink-3)" }}>
            手写标题
          </span>
          <input
            type="text"
            value={title}
            onChange={(e) => setTitle(e.target.value)}
            placeholder="留空则使用 AI 标题或文件名"
            data-edit-title
            className="w-full rounded-lg border px-2.5 py-1.5 text-[13px] outline-none focus:ring-2"
            style={{
              background: "var(--gal-surface)",
              borderColor: "var(--gal-border-strong)",
              color: "var(--gal-ink)",
            }}
          />
        </label>
        <label className="block space-y-1">
          <span className="block text-[11px]" style={{ color: "var(--gal-ink-3)" }}>
            地点标签
          </span>
          <input
            type="text"
            value={location}
            onChange={(e) => setLocation(e.target.value)}
            placeholder="如：京都 · 清水寺"
            data-edit-location
            className="w-full rounded-lg border px-2.5 py-1.5 text-[13px] outline-none focus:ring-2"
            style={{
              background: "var(--gal-surface)",
              borderColor: "var(--gal-border-strong)",
              color: "var(--gal-ink)",
            }}
          />
        </label>
      </div>

      <label className="block space-y-1">
        <span className="block text-[11px]" style={{ color: "var(--gal-ink-3)" }}>
          手写图像说明（AI 永不覆盖）
        </span>
        <textarea
          rows={compact ? 2 : 3}
          value={caption}
          onChange={(e) => setCaption(e.target.value)}
          placeholder="写下这张照片背后的瞬间、光线或故事…"
          data-edit-caption
          className="w-full resize-y rounded-lg border px-2.5 py-1.5 text-[13px] leading-relaxed outline-none focus:ring-2"
          style={{
            background: "var(--gal-surface)",
            borderColor: "var(--gal-border-strong)",
            color: "var(--gal-ink)",
          }}
        />
      </label>

      <div className="flex flex-wrap items-center gap-1.5 pt-0.5">
        <button
          type="button"
          disabled={saving}
          onClick={() => void save({ featured: !featured })}
          data-edit-featured
          aria-pressed={featured}
          className="inline-flex h-7 items-center gap-1 rounded-lg border px-2.5 text-[11.5px] font-medium transition"
          style={{
            background: featured ? "var(--gal-accent-soft)" : "var(--gal-surface)",
            borderColor: featured ? "var(--gal-accent)" : "var(--gal-border-strong)",
            color: featured ? "var(--gal-accent)" : "var(--gal-ink-2)",
          }}
        >
          <Star className="size-3.5" fill={featured ? "currentColor" : "none"} />
          {featured ? "已精选" : "设为精选"}
        </button>

        <button
          type="button"
          disabled={saving}
          onClick={() => void save({ set_as_cover: true })}
          data-edit-cover
          className="inline-flex h-7 items-center gap-1 rounded-lg border px-2.5 text-[11.5px] font-medium transition"
          style={{
            background: isCover ? "var(--gal-accent-soft)" : "var(--gal-surface)",
            borderColor: isCover ? "var(--gal-accent)" : "var(--gal-border-strong)",
            color: isCover ? "var(--gal-accent)" : "var(--gal-ink-2)",
          }}
        >
          <ImageIcon className="size-3.5" />
          {isCover ? "当前封面" : "设为封面"}
        </button>

        <button
          type="button"
          disabled={saving}
          onClick={() => void save({ hidden: !hidden })}
          data-edit-hidden
          aria-pressed={hidden}
          className="inline-flex h-7 items-center gap-1 rounded-lg border px-2.5 text-[11.5px] font-medium transition"
          style={{
            background: hidden ? "rgba(200, 30, 30, 0.12)" : "var(--gal-surface)",
            borderColor: hidden ? "rgba(200, 30, 30, 0.4)" : "var(--gal-border-strong)",
            color: hidden ? "#c81e1e" : "var(--gal-ink-2)",
          }}
        >
          {hidden ? <Eye className="size-3.5" /> : <EyeOff className="size-3.5" />}
          {hidden ? "取消隐藏" : isImage ? "隐藏该图" : "隐藏该项"}
        </button>

        <button
          type="button"
          disabled={saving}
          onClick={() => void save()}
          data-edit-save
          className="ml-auto inline-flex h-7 items-center gap-1.5 rounded-lg px-3 text-[12px] font-medium transition disabled:opacity-50"
          style={{
            background: "var(--gal-btn-dark-bg)",
            color: "var(--gal-btn-dark-fg)",
          }}
        >
          {saving ? <Loader2 className="size-3.5 animate-spin" /> : savedAt > 0 ? <Check className="size-3.5" /> : null}
          保存说明
        </button>
      </div>
    </div>
  );
}
