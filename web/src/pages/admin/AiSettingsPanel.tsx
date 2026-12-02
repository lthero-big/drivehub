import { useEffect, useRef, useState } from "react";
import {
  Activity,
  AlertCircle,
  CheckCircle2,
  ChevronDown,
  KeyRound,
  Loader2,
  Save,
  Sparkles,
  Trash2,
} from "lucide-react";
import {
  AI_KEY_SOURCE_LABELS,
  AI_STYLE_OPTIONS,
  aiAdmin,
  type AiCaptionStyle,
  type AiSettingsPatch,
  type AiSettingsView,
  type AiTestResp,
} from "../../lib/gallery";
import { errMsg } from "../../lib/util";
import { Sk } from "../../ui/r6";
import { Badge, Button, Card, Checkbox, Field, Input, Select, toast } from "../../ui/ui";

function keySourceTone(source: string): "ok" | "accent" | "warn" {
  if (source === "env") return "ok";
  if (source === "db") return "accent";
  return "warn";
}

/**
 * Admin AI Model Configuration Panel (`#/admin/settings/ai`).
 * Manages Gemini Vision + Multimodal Embedding (`gemini-embedding-2`), optional OpenAI-compatible fallback,
 * masked API key lifecycle (leave blank to preserve, explicit clear switch), and live connectivity tests.
 */
export function AiSettingsPanel({
  onChangeView,
}: {
  onChangeView?: (v: AiSettingsView) => void;
}) {
  const [view, setView] = useState<AiSettingsView | null>(null);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [testing, setTesting] = useState(false);
  const [testResult, setTestResult] = useState<AiTestResp | null>(null);
  const testResultRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (testResult) {
      requestAnimationFrame(() => {
        testResultRef.current?.scrollIntoView({ behavior: "smooth", block: "nearest" });
      });
    }
  }, [testResult]);

  // Form fields
  const [visionProvider, setVisionProvider] = useState("gemini");
  const [geminiApiKey, setGeminiApiKey] = useState("");
  const [clearGeminiKey, setClearGeminiKey] = useState(false);
  const [geminiBaseUrl, setGeminiBaseUrl] = useState("https://generativelanguage.googleapis.com");
  const [visionModel, setVisionModel] = useState("gemini-2.5-flash");
  const [visionStyle, setVisionStyle] = useState<AiCaptionStyle>("editorial");
  const [visionCustomPrompt, setVisionCustomPrompt] = useState("");
  const [embedModel, setEmbedModel] = useState("gemini-embedding-2");
  const [embedDim, setEmbedDim] = useState("768");

  // Collapsible OpenAI-compatible fallback channel
  const [openaiExpanded, setOpenaiExpanded] = useState(false);
  const [openaiBaseUrl, setOpenaiBaseUrl] = useState("");
  const [openaiApiKey, setOpenaiApiKey] = useState("");
  const [clearOpenaiKey, setClearOpenaiKey] = useState(false);
  const [openaiVisionModel, setOpenaiVisionModel] = useState("");

  const syncFromView = (v: AiSettingsView) => {
    setView(v);
    onChangeView?.(v);
    setVisionProvider(v.vision_provider || "gemini");
    setGeminiApiKey("");
    setClearGeminiKey(false);
    setGeminiBaseUrl(v.gemini_base_url || "https://generativelanguage.googleapis.com");
    setVisionModel(v.vision_model || "gemini-2.5-flash");
    setVisionStyle(
      v.vision_style === "diary" || v.vision_style === "concise" ? v.vision_style : "editorial",
    );
    setVisionCustomPrompt(v.vision_custom_prompt || "");
    setEmbedModel(v.embed_model || "gemini-embedding-2");
    setEmbedDim(String(v.embed_dim || 768));
    setOpenaiBaseUrl(v.openai_base_url || "");
    setOpenaiApiKey("");
    setClearOpenaiKey(false);
    setOpenaiVisionModel(v.openai_vision_model || "");
    if (v.vision_provider === "openai_compatible" || v.has_openai_api_key || v.openai_base_url) {
      setOpenaiExpanded(true);
    }
  };

  useEffect(() => {
    setLoading(true);
    aiAdmin
      .getSettings()
      .then(syncFromView)
      .catch((e) => toast.err(errMsg(e)))
      .finally(() => setLoading(false));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    if (saving) return;
    const parsedDim = Number.parseInt(embedDim, 10);
    if (!Number.isFinite(parsedDim) || parsedDim < 256 || parsedDim > 3072) {
      toast.err("向量维度须在 256 – 3072 之间（推荐 768）");
      return;
    }

    const patch: AiSettingsPatch = {
      vision_provider: visionProvider,
      gemini_base_url: geminiBaseUrl.trim(),
      vision_model: visionModel.trim(),
      vision_style: visionStyle,
      vision_custom_prompt: visionCustomPrompt,
      embed_provider: "gemini",
      embed_model: embedModel.trim(),
      embed_dim: parsedDim,
      openai_base_url: openaiBaseUrl.trim(),
      openai_vision_model: openaiVisionModel.trim(),
    };

    if (clearGeminiKey) {
      patch.clear_gemini_api_key = true;
    } else if (geminiApiKey.trim()) {
      patch.gemini_api_key = geminiApiKey.trim();
    }

    if (clearOpenaiKey) {
      patch.clear_openai_api_key = true;
    } else if (openaiApiKey.trim()) {
      patch.openai_api_key = openaiApiKey.trim();
    }

    setSaving(true);
    try {
      const next = await aiAdmin.putSettings(patch);
      syncFromView(next);
      toast.ok("AI 模型配置已保存");
    } catch (err) {
      toast.err(errMsg(err));
    } finally {
      setSaving(false);
    }
  };

  const handleTest = async () => {
    if (testing) return;
    setTesting(true);
    setTestResult(null);
    try {
      const resp = await aiAdmin.test();
      setTestResult(resp);
      if (resp.vision.ok && resp.embedding.ok) {
        toast.ok("Vision 与 Embedding 均连通正常");
      } else if (resp.vision.ok || resp.embedding.ok) {
        toast.info("部分通道连通成功，请查看下方详情");
      } else {
        toast.err("连通性探测未通过，请检查 Key 与接口地址");
      }
    } catch (err) {
      toast.err(errMsg(err));
    } finally {
      setTesting(false);
    }
  };

  if (loading || !view) {
    return (
      <Card title="AI 模型配置">
        <div className="space-y-3">
          <Sk className="h-10 w-full rounded-xl" />
          <Sk className="h-10 w-full rounded-xl" />
          <Sk className="h-10 w-2/3 rounded-xl" />
        </div>
      </Card>
    );
  }

  const geminiPlaceholder = view.has_gemini_api_key
    ? `已配置（${view.gemini_key_hint ?? "••••"}），留空保存不覆盖`
    : "输入 Gemini API Key（AIza...）";

  const openaiPlaceholder = view.has_openai_api_key
    ? `已配置（${view.openai_key_hint ?? "••••"}），留空保存不覆盖`
    : "输入 OpenAI-compatible API Key（sk-...）";

  return (
    <form onSubmit={handleSave} data-ai-settings-panel className="space-y-4">
      {/* Main Gemini Configuration Card */}
      <Card
        title={
          <span className="inline-flex items-center gap-2">
            <Sparkles className="size-4 text-accent" />
            Gemini 视觉与多模态向量
          </span>
        }
        actions={
          <div className="flex items-center gap-1.5">
            <Badge tone={view.vision_configured ? "ok" : "warn"}>
              Vision {view.vision_configured ? "已就绪" : "未配置"}
            </Badge>
            <Badge tone={view.embedding_configured ? "ok" : "warn"}>
              Embedding {view.embedding_configured ? "已就绪" : "未配置"}
            </Badge>
          </div>
        }
      >
        <div className="space-y-4">
          {/* Gemini API Key + Source Badge + Explicit Clear */}
          <div className="space-y-2">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="inline-flex items-center gap-1.5 text-[13px] font-medium text-muted">
                <KeyRound className="size-3.5" />
                Gemini API Key
              </span>
              <span data-ai-key-source={view.gemini_key_source}>
                <Badge tone={keySourceTone(view.gemini_key_source)}>
                  {AI_KEY_SOURCE_LABELS[view.gemini_key_source] ?? view.gemini_key_source}
                  {view.gemini_key_hint ? ` · ${view.gemini_key_hint}` : ""}
                </Badge>
              </span>
            </div>

            <Input
              type="password"
              autoComplete="new-password"
              disabled={clearGeminiKey}
              value={geminiApiKey}
              onChange={(e) => setGeminiApiKey(e.target.value)}
              placeholder={geminiPlaceholder}
              aria-label="Gemini API Key"
              data-ai-gemini-key
            />

            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-xs text-faint">
                留空保存不会覆盖已有 Key；支持通过环境变量 GEMINI_API_KEY / DRIVEHUB_GEMINI_API_KEY 注入。
              </span>
              {view.gemini_key_source === "db" && (
                <Checkbox
                  checked={clearGeminiKey}
                  onChange={setClearGeminiKey}
                  label="清除数据库已保存的 Gemini API Key"
                  className="min-h-8 text-xs text-danger"
                >
                  <span className="inline-flex items-center gap-1 text-xs text-danger" data-ai-clear-gemini-key>
                    <Trash2 className="size-3" />
                    清除已保存 Key
                  </span>
                </Checkbox>
              )}
            </div>
          </div>

          <div className="grid grid-cols-1 gap-3.5 sm:grid-cols-2">
            <Field label="Vision 视觉说明模型" hint="默认 gemini-2.5-flash，负责画面标题、故事与标签解读">
              <Input
                value={visionModel}
                onChange={(e) => setVisionModel(e.target.value)}
                placeholder="gemini-2.5-flash"
                data-ai-vision-model
              />
            </Field>

            <Field label="默认说明风格" hint="可在单张原地解读时按需切换">
              <Select
                value={visionStyle}
                onChange={(e) => setVisionStyle(e.target.value as AiCaptionStyle)}
                aria-label="默认说明风格"
                className="w-full"
              >
                {AI_STYLE_OPTIONS.map((opt) => (
                  <option key={opt.value} value={opt.value}>
                    {opt.label}（{opt.value}）
                  </option>
                ))}
              </Select>
            </Field>

            <Field label="Embedding 多模态向量模型" hint="默认 gemini-embedding-2，支持中文自然语言文搜图与以图找相似">
              <Input
                value={embedModel}
                onChange={(e) => setEmbedModel(e.target.value)}
                placeholder="gemini-embedding-2"
                data-ai-embed-model
              />
            </Field>

            <Field label="向量维度（256 – 3072）" hint="推荐 768（~3 KB/张，兼顾检索精度与 SQLite 体积）">
              <Input
                type="number"
                min={256}
                max={3072}
                value={embedDim}
                onChange={(e) => setEmbedDim(e.target.value)}
                placeholder="768"
                data-ai-embed-dim
              />
            </Field>
          </div>

          <Field label="Gemini 接口地址（可选中转）" hint="留空自动使用官方 https://generativelanguage.googleapis.com">
            <Input
              value={geminiBaseUrl}
              onChange={(e) => setGeminiBaseUrl(e.target.value)}
              placeholder="https://generativelanguage.googleapis.com"
              data-ai-gemini-base-url
            />
          </Field>

          <Field label="自定义视觉提示词补充（可选）" hint="附加在默认画册提示词后，最多 2000 字">
            <textarea
              rows={2}
              maxLength={2000}
              value={visionCustomPrompt}
              onChange={(e) => setVisionCustomPrompt(e.target.value)}
              placeholder="例如：偏爱胶片摄影语调，注意描述光线方向与城市氛围…"
              data-ai-custom-prompt
              className="field-input w-full resize-y rounded-xl border border-line bg-panel px-3 py-2 text-sm outline-none placeholder:text-faint hover:border-faint/60 focus:border-accent"
            />
          </Field>
        </div>
      </Card>

      {/* Collapsible OpenAI-compatible Vision Fallback Channel */}
      <section className="rounded-2xl border border-line bg-panel shadow-card" data-ai-openai-section>
        <button
          type="button"
          data-ai-openai-toggle
          aria-expanded={openaiExpanded}
          onClick={() => setOpenaiExpanded((v) => !v)}
          className="flex w-full items-center justify-between gap-3 px-5 py-3.5 text-left transition hover:bg-panel-2/50"
        >
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <h3 className="text-[14.5px] font-semibold tracking-tight">OpenAI-compatible 视觉备用通道（可选）</h3>
              <Badge tone={visionProvider === "openai_compatible" ? "accent" : "neutral"}>
                {visionProvider === "openai_compatible" ? "当前启用为 Vision 主通道" : "备用未启用"}
              </Badge>
            </div>
            <p className="mt-0.5 text-xs text-muted">
              支持接入兼容 OpenAI Chat Completions 视觉格式的第三方模型（多模态向量检索仍使用 Gemini Embedding）。
            </p>
          </div>
          <ChevronDown
            className={`size-4 shrink-0 text-muted transition-transform duration-200 ${openaiExpanded ? "rotate-180" : ""}`}
          />
        </button>

        {openaiExpanded && (
          <div className="space-y-3.5 border-t border-line px-5 py-4">
            <Field label="Vision 图像说明提供方">
              <Select
                value={visionProvider}
                onChange={(e) => setVisionProvider(e.target.value)}
                aria-label="Vision 提供方"
                className="w-full"
              >
                <option value="gemini">Gemini（默认推荐）</option>
                <option value="openai_compatible">OpenAI-compatible 视觉通道</option>
              </Select>
            </Field>

            <div className="grid grid-cols-1 gap-3.5 sm:grid-cols-2">
              <Field label="Base URL" hint="例如 https://api.openai.com/v1">
                <Input
                  value={openaiBaseUrl}
                  onChange={(e) => setOpenaiBaseUrl(e.target.value)}
                  placeholder="https://api.openai.com/v1"
                  data-ai-openai-base-url
                />
              </Field>
              <Field label="视觉模型名" hint="例如 gpt-4o-mini / qwen2.5-vl-72b">
                <Input
                  value={openaiVisionModel}
                  onChange={(e) => setOpenaiVisionModel(e.target.value)}
                  placeholder="gpt-4o-mini"
                  data-ai-openai-model
                />
              </Field>
            </div>

            <div className="space-y-1.5">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="text-[13px] font-medium text-muted">OpenAI-compatible API Key</span>
                <Badge tone={keySourceTone(view.openai_key_source)}>
                  {AI_KEY_SOURCE_LABELS[view.openai_key_source] ?? view.openai_key_source}
                  {view.openai_key_hint ? ` · ${view.openai_key_hint}` : ""}
                </Badge>
              </div>
              <Input
                type="password"
                autoComplete="new-password"
                disabled={clearOpenaiKey}
                value={openaiApiKey}
                onChange={(e) => setOpenaiApiKey(e.target.value)}
                placeholder={openaiPlaceholder}
                aria-label="OpenAI-compatible API Key"
                data-ai-openai-key
              />
              {view.openai_key_source === "db" && (
                <Checkbox
                  checked={clearOpenaiKey}
                  onChange={setClearOpenaiKey}
                  label="清除已保存的 OpenAI API Key"
                  className="min-h-8 text-xs text-danger"
                >
                  <span className="inline-flex items-center gap-1 text-xs text-danger">
                    <Trash2 className="size-3" />
                    清除已保存 Key
                  </span>
                </Checkbox>
              )}
            </div>
          </div>
        )}
      </section>

      {/* Action Buttons */}
      <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
        <Button
          type="button"
          variant="outline"
          disabled={testing || saving}
          onClick={() => void handleTest()}
          data-ai-test-btn
        >
          {testing ? <Loader2 className="size-4 animate-spin" /> : <Activity className="size-4" />}
          {testing ? "正在探测连通性…" : "测试连通性"}
        </Button>

        <Button type="submit" variant="primary" disabled={saving} data-ai-save-btn>
          {saving ? <Loader2 className="size-4 animate-spin" /> : <Save className="size-4" />}
          保存配置
        </Button>
      </div>

      {/* Live Connectivity Test Results */}
      {testResult && (
        <div
          ref={testResultRef}
          data-ai-test-result
          className="grid grid-cols-1 gap-3 sm:grid-cols-2"
          aria-live="polite"
        >
          {/* Vision Probe */}
          <div
            data-ai-test-vision={testResult.vision.ok ? "ok" : "fail"}
            className="rounded-2xl border border-line bg-panel p-4 shadow-elev-1"
          >
            <div className="flex items-center justify-between gap-2">
              <span className="inline-flex items-center gap-1.5 text-[13.5px] font-semibold">
                {testResult.vision.ok ? (
                  <CheckCircle2 className="size-4 text-ok" />
                ) : (
                  <AlertCircle className="size-4 text-danger" />
                )}
                Vision 图像解读
              </span>
              <Badge tone={testResult.vision.ok ? "ok" : "danger"}>
                {testResult.vision.ok ? "连通正常" : "连接失败"}
              </Badge>
            </div>
            <dl className="mt-2.5 grid grid-cols-[4.5rem_1fr] gap-y-1 text-xs">
              <dt className="text-faint">模型</dt>
              <dd className="truncate font-mono text-fg-2">
                {testResult.vision.provider} / {testResult.vision.model}
              </dd>
              <dt className="text-faint">耗时</dt>
              <dd className="font-mono tabular-nums text-fg-2">{testResult.vision.latency_ms} ms</dd>
            </dl>
            {testResult.vision.error && (
              <p className="mt-2 rounded-lg bg-danger/10 px-2.5 py-1.5 text-xs text-danger">
                {testResult.vision.error}
              </p>
            )}
          </div>

          {/* Embedding Probe */}
          <div
            data-ai-test-embed={testResult.embedding.ok ? "ok" : "fail"}
            className="rounded-2xl border border-line bg-panel p-4 shadow-elev-1"
          >
            <div className="flex items-center justify-between gap-2">
              <span className="inline-flex items-center gap-1.5 text-[13.5px] font-semibold">
                {testResult.embedding.ok ? (
                  <CheckCircle2 className="size-4 text-ok" />
                ) : (
                  <AlertCircle className="size-4 text-danger" />
                )}
                Embedding 文搜图向量
              </span>
              <Badge tone={testResult.embedding.ok ? "ok" : "danger"}>
                {testResult.embedding.ok ? "连通正常" : "连接失败"}
              </Badge>
            </div>
            <dl className="mt-2.5 grid grid-cols-[4.5rem_1fr] gap-y-1 text-xs">
              <dt className="text-faint">模型</dt>
              <dd className="truncate font-mono text-fg-2">
                {testResult.embedding.provider} / {testResult.embedding.model}
              </dd>
              <dt className="text-faint">向量维度</dt>
              <dd className="font-mono tabular-nums text-fg-2">
                {testResult.embedding.dim != null ? `${testResult.embedding.dim} 维` : "—"}
              </dd>
              <dt className="text-faint">耗时</dt>
              <dd className="font-mono tabular-nums text-fg-2">{testResult.embedding.latency_ms} ms</dd>
            </dl>
            {testResult.embedding.error && (
              <p className="mt-2 rounded-lg bg-danger/10 px-2.5 py-1.5 text-xs text-danger">
                {testResult.embedding.error}
              </p>
            )}
          </div>
        </div>
      )}
    </form>
  );
}
