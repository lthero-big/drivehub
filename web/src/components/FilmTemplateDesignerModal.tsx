// "让 AI 设计模板" modal using DriveHub's existing Modal, Input, Button, Badge.
import { useState } from "react";
import { BookmarkPlus, Sparkles } from "lucide-react";
import { formatUsd, GRADE_LABELS, OVERLAY_LABELS } from "../lib/filmHelpers";
import { filmApi, type DesignTemplateResponse, type FilmTemplate } from "../lib/films";
import { errMsg } from "../lib/util";
import { Badge, Button, Field, Input, Modal, toast } from "../ui/ui";
import { FilmTemplatePreview } from "./FilmTemplatePreview";

const EXAMPLE_PROMPTS = [
  "温暖日系胶片感，慢节奏展示海边日落和街角咖啡，带复古日期印",
  "高能都市夜景卡点，节奏明快，适合朋友聚会和街头霓虹",
  "清爽轻旅行记录，柔和淡入淡出，适合风景与人像穿插",
];

export function FilmTemplateDesignerModal({
  open,
  aiConfigured,
  onClose,
  onUseInline,
  onSaved,
}: {
  open: boolean;
  aiConfigured: boolean;
  onClose: () => void;
  onUseInline: (tpl: FilmTemplate) => void;
  onSaved: (tpl: FilmTemplate) => void;
}) {
  const [prompt, setPrompt] = useState("");
  const [bpm, setBpm] = useState("");
  const [designing, setDesigning] = useState(false);
  const [saving, setSaving] = useState(false);
  const [saveName, setSaveName] = useState("");
  const [result, setResult] = useState<DesignTemplateResponse | null>(null);
  const [error, setError] = useState<string | null>(null);

  const handleDesign = async (e?: React.FormEvent) => {
    e?.preventDefault();
    if (designing) return;
    if (!prompt.trim()) {
      toast.err("请先用一句话描述你想要的短片风格");
      return;
    }
    setDesigning(true);
    setError(null);
    try {
      const parsedBpm = bpm.trim() ? Number(bpm) : undefined;
      const res = await filmApi.designTemplate({
        prompt: prompt.trim(),
        preferred_bpm: parsedBpm && Number.isFinite(parsedBpm) ? parsedBpm : undefined,
      });
      setResult(res);
      setSaveName(res.template.name);
      toast.ok(`AI 已生成模板「${res.template.name}」`);
    } catch (err) {
      const msg = errMsg(err);
      setError(msg);
      toast.err(msg);
    } finally {
      setDesigning(false);
    }
  };

  const handleSave = async () => {
    if (!result || saving) return;
    setSaving(true);
    try {
      const saved = await filmApi.saveTemplate(result.template, saveName.trim() || result.template.name);
      toast.ok(`已保存到我的模板「${saved.definition.name}」`);
      onSaved(saved.definition);
      onClose();
    } catch (err) {
      toast.err(errMsg(err));
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal
      open={open}
      onClose={onClose}
      wide
      title="让 AI 设计模板"
      footer={
        <>
          <Button type="button" onClick={onClose}>
            关闭
          </Button>
          {result && (
            <>
              <Button
                type="button"
                variant="outline"
                data-ai-design-try=""
                onClick={() => {
                  onUseInline(result.template);
                  onClose();
                }}
              >
                直接试用此模板
              </Button>
              <Button
                type="button"
                variant="primary"
                loading={saving}
                data-ai-design-save=""
                onClick={handleSave}
              >
                <BookmarkPlus className="size-4" /> 保存到我的模板
              </Button>
            </>
          )}
        </>
      }
    >
      <div className="space-y-4" data-film-ai-designer="">
        {!aiConfigured && (
          <div className="rounded-xl border border-warn/30 bg-warn/10 px-3.5 py-2.5 text-xs text-warn">
            当前尚未在 AI 中心配置模型，请先由管理员在「管理后台 → AI 中心」完成配置后再使用 AI 设计模板。
          </div>
        )}

        <form className="space-y-3" onSubmit={handleDesign}>
          <Field
            label="用一句话描述你想要的短片风格"
            hint="AI 会用程序已有的转场、运镜、拼图、调色和花字组合生成严格校验的模板数据。"
          >
            <Input
              data-ai-design-prompt=""
              placeholder="例如：暖色调日系胶片，节奏舒缓，海边和城市街景交替，带复古日期印"
              value={prompt}
              onChange={(e) => setPrompt(e.target.value)}
            />
          </Field>

          <div className="flex flex-wrap gap-1.5">
            {EXAMPLE_PROMPTS.map((ex) => (
              <button
                key={ex}
                type="button"
                onClick={() => setPrompt(ex)}
                className="rounded-lg border border-line bg-surface-0 px-2.5 py-1 text-xs text-muted hover:bg-hover hover:text-fg"
              >
                {ex}
              </button>
            ))}
          </div>

          <div className="flex flex-wrap items-end gap-3">
            <div className="w-36">
              <Field label="期望节拍（可选）">
                <Input
                  ctl="sm"
                  inputMode="numeric"
                  placeholder="75–140 BPM"
                  value={bpm}
                  onChange={(e) => setBpm(e.target.value.replace(/[^\d.]/g, ""))}
                />
              </Field>
            </div>
            <Button
              type="submit"
              variant="primary"
              loading={designing}
              disabled={!aiConfigured || !prompt.trim()}
              data-ai-design-submit=""
            >
              <Sparkles className="size-4" /> 生成模板方案
            </Button>
          </div>
        </form>

        {error && (
          <div className="rounded-xl border border-danger/30 bg-danger/10 px-3.5 py-2.5 text-xs text-danger">
            {error}
          </div>
        )}

        {result && (
          <div
            className="rounded-2xl border border-line bg-surface-0 p-4"
            data-ai-design-result=""
          >
            <div className="flex flex-col gap-4 sm:flex-row">
              <div className="mx-auto w-36 shrink-0 sm:mx-0">
                <FilmTemplatePreview template={result.template} animate />
              </div>
              <div className="min-w-0 flex-1 space-y-3">
                <div className="flex flex-wrap items-center gap-2">
                  <h3 className="text-base font-semibold text-fg">{result.template.name}</h3>
                  <Badge tone="accent">AI 设计</Badge>
                  <Badge tone="ok">校验通过</Badge>
                </div>
                {result.template.description && (
                  <p className="text-sm text-muted">{result.template.description}</p>
                )}
                {result.template.why && (
                  <p className="rounded-xl border border-line bg-panel px-3 py-2 text-xs text-fg-2">
                    设计思路：{result.template.why}
                  </p>
                )}
                <div className="flex flex-wrap gap-1.5 text-xs text-muted">
                  <Badge>{Math.round(result.template.bpm)} BPM</Badge>
                  <Badge>约 {result.validation.estimated_duration_secs.toFixed(1)} 秒</Badge>
                  <Badge>{result.validation.unique_photo_slots} 个照片位</Badge>
                  <Badge>{GRADE_LABELS[result.template.grade]}</Badge>
                  {result.template.overlay.map((ov) => (
                    <Badge key={ov}>{OVERLAY_LABELS[ov]}</Badge>
                  ))}
                </div>
                <p className="text-xs text-faint">
                  模型：{result.model} · 预估花费：{formatUsd(result.estimated_cost_usd)}
                </p>
                <Field label="保存时的模板名称">
                  <Input
                    ctl="sm"
                    data-ai-design-save-name=""
                    value={saveName}
                    onChange={(e) => setSaveName(e.target.value)}
                    maxLength={64}
                  />
                </Field>
              </div>
            </div>
          </div>
        )}
      </div>
    </Modal>
  );
}
