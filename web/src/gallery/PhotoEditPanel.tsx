import { useEffect, useState } from "react";
import { Check, Eye, EyeOff, Image as ImageIcon, Loader2, Sparkles, Star } from "lucide-react";
import { galleryAdmin, type PublicPhotoItem } from "../lib/gallery";
import { errMsg } from "../lib/util";
import { toast } from "../ui/ui";

/**
 * In-place WYSIWYG editor for admins inside /g/{slug} (used in both Spatial Wall and Photo Deck).
 * Never mounted or rendered for anonymous visitors (`can_edit` is strictly false).
 */
export function PhotoEditPanel({
  galleryId,
  item,
  isCover,
  onUpdated,
  onClose,
  compact,
}: {
  galleryId: number;
  item: PublicPhotoItem;
  isCover: boolean;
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
          原地编辑照片说明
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
          {hidden ? "取消隐藏" : "隐藏该图"}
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
