import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Activity,
  AlertCircle,
  AlertTriangle,
  CheckCircle2,
  Coins,
  ExternalLink,
  KeyRound,
  Loader2,
  RotateCcw,
  Save,
  Trash2,
} from "lucide-react";
import { AiProviderIcon } from "../../components/AiProviderIcon";
import { ModelPicker, type ModelPickerOption } from "../../components/ModelPicker";
import {
  AI_KEY_SOURCE_LABELS,
  AI_STYLE_OPTIONS,
  aiAdmin,
  type AiCaptionStyle,
  type AiModelPriceOverride,
  type AiModelsResp,
  type AiProviderConfigView,
  type AiProviderPatch,
  type AiSettingsPatch,
  type AiSettingsView,
  type AiTestResp,
} from "../../lib/gallery";
import { go } from "../../lib/router";
import { cx, errMsg } from "../../lib/util";
import { Sk } from "../../ui/r6";
import {
  DisclosureRow,
  InlineNote,
  SectionPanel,
  SettingField,
  SettingInput,
  SettingSelect,
  SettingTextarea,
  StatusPill,
} from "../../ui/settings-ui";
import { Button, Checkbox, toast } from "../../ui/ui";

function keySourceTone(source: string): "ok" | "accent" | "warn" {
  if (source === "env") return "ok";
  if (source === "db") return "accent";
  return "warn";
}

interface ProviderDraft {
  base_url: string;
  api_key: string;
  clear_api_key: boolean;
}

interface ModelListState {
  loading: boolean;
  source?: string;
  warning?: string | null;
  models: ModelPickerOption[];
}

/**
 * Multi-provider AI Model & Channel configuration panel.
 * Embedded in AI Center (`#/admin/ai/models`) and kept backward-compatible under `#/admin/settings/ai`.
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

  // Active channel selections
  const [visionProvider, setVisionProvider] = useState("gemini");
  const [visionModel, setVisionModel] = useState("gemini-2.5-flash");
  const [visionStyle, setVisionStyle] = useState<AiCaptionStyle>("editorial");
  const [visionCustomPrompt, setVisionCustomPrompt] = useState("");
  const [embedProvider, setEmbedProvider] = useState("gemini");
  const [embedModel, setEmbedModel] = useState("gemini-embedding-2");
  const [embedDim, setEmbedDim] = useState("768");

  // Per-provider credential pool drafts
  const [drafts, setDrafts] = useState<Record<string, ProviderDraft>>({});
  const [dirtyProviders, setDirtyProviders] = useState<Set<string>>(() => new Set());

  // Live model discovery cache per `${provider}:${capability}`
  const [modelStates, setModelStates] = useState<Record<string, ModelListState>>({});

  // Custom pricing override form
  const [priceModel, setPriceModel] = useState("");
  const [priceInput, setPriceInput] = useState("");
  const [priceOutput, setPriceOutput] = useState("");
  const [savingPrice, setSavingPrice] = useState(false);

  useEffect(() => {
    if (testResult) {
      requestAnimationFrame(() => {
        testResultRef.current?.scrollIntoView({ behavior: "smooth", block: "nearest" });
      });
    }
  }, [testResult]);

  const syncFromView = useCallback(
    (v: AiSettingsView) => {
      setView(v);
      onChangeView?.(v);
      setVisionProvider(v.vision_provider || "gemini");
      const activeVisModel =
        v.vision_provider === "openai_compatible" && v.openai_vision_model
          ? v.openai_vision_model
          : v.vision_model || "gemini-2.5-flash";
      setVisionModel(activeVisModel);
      setVisionStyle(
        v.vision_style === "diary" || v.vision_style === "concise" ? v.vision_style : "editorial",
      );
      setVisionCustomPrompt(v.vision_custom_prompt || "");
      setEmbedProvider(v.embed_provider || "gemini");
      setEmbedModel(v.embed_model || "gemini-embedding-2");
      setEmbedDim(String(v.embed_dim || 768));

      const nextDrafts: Record<string, ProviderDraft> = {};
      for (const p of v.providers) {
        nextDrafts[p.id] = {
          base_url: p.base_url || p.default_base_url || "",
          api_key: "",
          clear_api_key: false,
        };
      }
      setDrafts(nextDrafts);
      setDirtyProviders(new Set());
    },
    [onChangeView],
  );

  useEffect(() => {
    setLoading(true);
    aiAdmin
      .getSettings()
      .then(syncFromView)
      .catch((e) => toast.err(errMsg(e)))
      .finally(() => setLoading(false));
  }, [syncFromView]);

  const providersById = useMemo(() => {
    const map: Record<string, AiProviderConfigView> = {};
    for (const p of view?.providers ?? []) map[p.id] = p;
    return map;
  }, [view]);

  const visionProviders = useMemo(
    () => (view?.providers ?? []).filter((p) => p.supports_vision),
    [view],
  );
  const embedProviders = useMemo(
    () => (view?.providers ?? []).filter((p) => p.supports_embedding),
    [view],
  );

  const loadModels = useCallback(
    async (providerId: string, capability: "vision" | "embedding", forceRefresh = false) => {
      const key = `${providerId}:${capability}`;
      setModelStates((prev) => ({
        ...prev,
        [key]: {
          loading: true,
          source: prev[key]?.source,
          warning: prev[key]?.warning,
          models: prev[key]?.models ?? [],
        },
      }));
      const draft = drafts[providerId];
      try {
        const resp: AiModelsResp = await aiAdmin.fetchModels({
          provider: providerId,
          base_url: draft?.base_url?.trim() || undefined,
          api_key: draft?.api_key?.trim() || undefined,
          capability,
          force_refresh: forceRefresh,
        });
        setModelStates((prev) => ({
          ...prev,
          [key]: {
            loading: false,
            source: resp.source,
            warning: resp.warning ?? null,
            models: resp.models,
          },
        }));
      } catch (err) {
        setModelStates((prev) => ({
          ...prev,
          [key]: {
            loading: false,
            source: "fallback",
            warning: errMsg(err),
            models: prev[key]?.models ?? [],
          },
        }));
      }
    },
    [drafts],
  );

  // Auto-populate model options (cached or fallback) when active provider changes
  useEffect(() => {
    if (!view) return;
    const vk = `${visionProvider}:vision`;
    if (!modelStates[vk]) {
      void loadModels(visionProvider, "vision", false);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [view, visionProvider]);

  useEffect(() => {
    if (!view) return;
    const ek = `${embedProvider}:embedding`;
    if (!modelStates[ek]) {
      void loadModels(embedProvider, "embedding", false);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [view, embedProvider]);

  const updateDraft = (providerId: string, patch: Partial<ProviderDraft>) => {
    setDrafts((prev) => ({
      ...prev,
      [providerId]: {
        base_url: prev[providerId]?.base_url ?? providersById[providerId]?.base_url ?? "",
        api_key: prev[providerId]?.api_key ?? "",
        clear_api_key: prev[providerId]?.clear_api_key ?? false,
        ...patch,
      },
    }));
    setDirtyProviders((prev) => {
      const next = new Set(prev);
      next.add(providerId);
      return next;
    });
  };

  const handleSelectVisionProvider = (pid: string) => {
    setVisionProvider(pid);
    const meta = providersById[pid];
    if (meta && meta.default_vision_model) {
      // Only auto-switch model if switching to a different provider
      if (pid !== visionProvider) {
        setVisionModel(meta.default_vision_model);
      }
    }
  };

  const handleSelectEmbedProvider = (pid: string) => {
    setEmbedProvider(pid);
    const meta = providersById[pid];
    if (meta && meta.default_embed_model) {
      if (pid !== embedProvider) {
        setEmbedModel(meta.default_embed_model);
      }
    }
  };

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    if (saving || !view) return;
    const parsedDim = Number.parseInt(embedDim, 10);
    if (!Number.isFinite(parsedDim) || parsedDim < 256 || parsedDim > 3072) {
      toast.err("向量维度须在 256 – 3072 之间（推荐 768）");
      return;
    }

    const providersPatch: Record<string, AiProviderPatch> = {};
    const touched = new Set<string>([...dirtyProviders, visionProvider, embedProvider]);
    for (const pid of touched) {
      const d = drafts[pid];
      if (!d) continue;
      const item: AiProviderPatch = { base_url: d.base_url.trim() };
      if (d.clear_api_key) {
        item.clear_api_key = true;
      } else if (d.api_key.trim()) {
        item.api_key = d.api_key.trim();
      }
      providersPatch[pid] = item;
    }

    const patch: AiSettingsPatch = {
      vision_provider: visionProvider,
      vision_model: visionModel.trim(),
      vision_style: visionStyle,
      vision_custom_prompt: visionCustomPrompt,
      embed_provider: embedProvider,
      embed_model: embedModel.trim(),
      embed_dim: parsedDim,
      providers: providersPatch,
    };

    if (visionProvider === "openai_compatible") {
      patch.openai_vision_model = visionModel.trim();
    }

    setSaving(true);
    try {
      const next = await aiAdmin.putSettings(patch);
      syncFromView(next);
      toast.ok("AI 模型与通道配置已保存");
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
        toast.info("部分通道连通成功，请查看下方诊断结果");
      } else {
        toast.err("连通性探测未通过，请检查 Key 与接口地址");
      }
    } catch (err) {
      toast.err(errMsg(err));
    } finally {
      setTesting(false);
    }
  };

  const handleSavePriceOverride = async () => {
    const m = priceModel.trim();
    const inVal = Number.parseFloat(priceInput);
    const outVal = Number.parseFloat(priceOutput || "0");
    if (!m) {
      toast.err("请填写模型 ID");
      return;
    }
    if (!Number.isFinite(inVal) || inVal < 0 || !Number.isFinite(outVal) || outVal < 0) {
      toast.err("单价须为非负数字（美元 / 1M Tokens）");
      return;
    }
    setSavingPrice(true);
    try {
      const overrides: Record<string, AiModelPriceOverride> = {
        [m]: { input_per_1m_usd: inVal, output_per_1m_usd: outVal },
      };
      const next = await aiAdmin.putSettings({ model_price_overrides: overrides });
      syncFromView(next);
      setPriceModel("");
      setPriceInput("");
      setPriceOutput("");
      toast.ok(`已更新 ${m} 参考单价`);
    } catch (err) {
      toast.err(errMsg(err));
    } finally {
      setSavingPrice(false);
    }
  };

  const handleResetPrices = async () => {
    setSavingPrice(true);
    try {
      const next = await aiAdmin.putSettings({ reset_model_price_overrides: true });
      syncFromView(next);
      toast.ok("已恢复所有内置参考单价");
    } catch (err) {
      toast.err(errMsg(err));
    } finally {
      setSavingPrice(false);
    }
  };

  if (loading || !view) {
    return (
      <SectionPanel title="AI 模型与通道">
        <div className="space-y-3">
          <Sk className="h-10 w-full rounded-xl" />
          <Sk className="h-24 w-full rounded-xl" />
          <Sk className="h-10 w-2/3 rounded-xl" />
        </div>
      </SectionPanel>
    );
  }

  const activeVisionInfo = providersById[visionProvider];
  const activeEmbedInfo = providersById[embedProvider];
  const visionDraft = drafts[visionProvider] ?? {
    base_url: activeVisionInfo?.base_url ?? "",
    api_key: "",
    clear_api_key: false,
  };
  const embedDraft = drafts[embedProvider] ?? {
    base_url: activeEmbedInfo?.base_url ?? "",
    api_key: "",
    clear_api_key: false,
  };
  const visionModelState = modelStates[`${visionProvider}:vision`];
  const embedModelState = modelStates[`${embedProvider}:embedding`];
  const sameProvider = visionProvider === embedProvider;

  const renderCredFields = (
    info: AiProviderConfigView | undefined,
    draft: ProviderDraft,
    channel: "vision" | "embed",
  ) => {
    if (!info) return null;
    const isGemini = info.id === "gemini";
    const isOpenaiCompat = info.id === "openai_compatible";
    const keyPlaceholder = info.has_api_key
      ? `已配置（${info.key_hint ?? "••••"}），留空保存不覆盖`
      : info.requires_api_key
        ? `输入 ${info.display_name} API Key`
        : "本地服务通常无需 API Key（可选）";

    return (
      <div className="space-y-3.5 rounded-xl border border-line-1 bg-surface-0/70 p-3.5 sm:p-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <AiProviderIcon provider={info.id} size={18} />
            <span className="text-[13.5px] font-semibold text-fg">{info.display_name} 通道凭据</span>
          </div>
          <span
            data-ai-key-source={isGemini && channel === "vision" ? info.key_source : undefined}
            data-ai-provider-key-source={`${info.id}:${info.key_source}`}
          >
            <StatusPill tone={info.requires_api_key ? keySourceTone(info.key_source) : "ok"}>
              {!info.requires_api_key && !info.has_api_key
                ? "本地免密可用"
                : `${AI_KEY_SOURCE_LABELS[info.key_source] ?? info.key_source}${info.key_hint ? ` · ${info.key_hint}` : ""}`}
            </StatusPill>
          </span>
        </div>

        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <SettingField
            label="接口地址 (Base URL)"
            caption={info.default_base_url ? `默认 ${info.default_base_url}` : "必填，例如 https://api.example.com/v1"}
          >
            <SettingInput
              value={draft.base_url}
              onChange={(e) => updateDraft(info.id, { base_url: e.target.value })}
              placeholder={info.default_base_url || "https://api.openai.com/v1"}
              data-ai-gemini-base-url={isGemini ? "" : undefined}
              data-ai-openai-base-url={isOpenaiCompat ? "" : undefined}
              data-ai-base-url={info.id}
            />
          </SettingField>

          <SettingField
            label={
              <span className="inline-flex items-center gap-1">
                <KeyRound className="size-3.5" />
                API Key{!info.requires_api_key ? "（可选）" : ""}
              </span>
            }
            caption="留空保存绝不覆盖既有 Key；已启用 AES-256-GCM 加密落库"
          >
            <SettingInput
              type="password"
              autoComplete="new-password"
              disabled={draft.clear_api_key}
              value={draft.api_key}
              onChange={(e) => updateDraft(info.id, { api_key: e.target.value })}
              placeholder={keyPlaceholder}
              aria-label={`${info.display_name} API Key`}
              data-ai-gemini-key={isGemini ? "" : undefined}
              data-ai-openai-key={isOpenaiCompat ? "" : undefined}
              data-ai-provider-key={info.id}
            />
          </SettingField>
        </div>

        {info.key_source === "db" && (
          <div className="flex items-center justify-end">
            <Checkbox
              checked={draft.clear_api_key}
              onChange={(checked) => updateDraft(info.id, { clear_api_key: checked })}
              label={`清除数据库已保存的 ${info.display_name} API Key`}
              className="min-h-8 text-xs text-danger"
            >
              <span
                className="inline-flex items-center gap-1 text-xs text-danger"
                data-ai-clear-gemini-key={isGemini ? "" : undefined}
              >
                <Trash2 className="size-3" />
                清除已保存 Key
              </span>
            </Checkbox>
          </div>
        )}
      </div>
    );
  };

  return (
    <form onSubmit={handleSave} data-ai-settings-panel className="space-y-4">
      {/* Stale Embedding Index Alert */}
      {view.stale_embedding_count > 0 && (
        <div
          data-ai-stale-banner
          className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-warn/30 bg-warn-soft px-4 py-3 text-[13px] text-fg"
        >
          <div className="flex min-w-0 items-start gap-2.5">
            <AlertTriangle className="mt-0.5 size-4 shrink-0 text-warn" />
            <div className="min-w-0">
              <p className="font-medium text-fg">
                检测到 <span className="font-mono font-semibold tabular-nums">{view.stale_embedding_count}</span> 条旧向量索引与当前模型/维度（
                <code className="font-mono text-[12px]">
                  {view.embed_model} · {view.embed_dim}d
                </code>
                ）不一致
              </p>
              <p className="mt-0.5 text-[12px] text-fg-3">
                语义搜索会自动跳过不匹配的旧向量。请前往公开相册重新运行「建立文搜图索引」以完成重建。
              </p>
            </div>
          </div>
          <Button size="sm" variant="outline" type="button" onClick={() => go("#/galleries")}>
            <ExternalLink className="size-3.5" />
            前往相册重建索引
          </Button>
        </div>
      )}

      {/* Vision Channel Section */}
      <SectionPanel
        title="Vision 视觉解读通道"
        description="负责生成相册照片标题、策展画面说明与检索关键词标签，支持任意多模态服务商。"
        icon={<AiProviderIcon provider={visionProvider} size={18} />}
        badge={
          <StatusPill tone={view.vision_configured ? "ok" : "warn"}>
            {view.vision_configured ? "已就绪" : "待配置"}
          </StatusPill>
        }
      >
        <div className="space-y-4">
          {/* Provider preset picker grid */}
          <div className="space-y-2">
            <span className="block text-[12.5px] font-medium text-fg-2">选择视觉服务商</span>
            <div className="grid grid-cols-2 gap-2 sm:grid-cols-3 lg:grid-cols-5" data-vision-provider-grid>
              {visionProviders.map((p) => {
                const selected = p.id === visionProvider;
                return (
                  <button
                    key={p.id}
                    type="button"
                    data-vision-provider={p.id}
                    aria-pressed={selected}
                    onClick={() => handleSelectVisionProvider(p.id)}
                    className={cx(
                      "flex min-w-0 items-center gap-2 rounded-xl border px-3 py-2 text-left transition-colors",
                      selected
                        ? "border-accent bg-accent-soft text-fg shadow-[inset_0_0_0_1px_color-mix(in_oklab,var(--accent)_20%,transparent)]"
                        : "border-line-2 bg-surface-0 text-fg-2 hover:border-line-3 hover:bg-surface-2 hover:text-fg",
                    )}
                  >
                    <AiProviderIcon provider={p.id} size={18} />
                    <div className="min-w-0 flex-1">
                      <p className="truncate text-[12.5px] font-medium">{p.display_name}</p>
                      <p className="truncate text-[11px] text-fg-4">
                        {p.has_api_key || !p.requires_api_key ? "凭据就绪" : "未配 Key"}
                      </p>
                    </div>
                  </button>
                );
              })}
            </div>
          </div>

          {renderCredFields(activeVisionInfo, visionDraft, "vision")}

          <div className="grid grid-cols-1 gap-3.5 sm:grid-cols-2">
            <SettingField
              label="Vision 视觉模型"
              caption="点击「刷新模型」从上游实时拉取最新模型，或直接输入任意自定义 ID"
            >
              <ModelPicker
                provider={visionProvider}
                value={visionModel}
                onChange={setVisionModel}
                models={visionModelState?.models ?? []}
                source={visionModelState?.source}
                warning={visionModelState?.warning}
                loading={Boolean(visionModelState?.loading)}
                onRefresh={() => void loadModels(visionProvider, "vision", true)}
                placeholder={activeVisionInfo?.default_vision_model || "gemini-2.5-flash"}
                inputAttr={{
                  "data-ai-vision-model": true,
                  ...(visionProvider === "openai_compatible" ? { "data-ai-openai-model": true } : {}),
                }}
              />
            </SettingField>

            <SettingField label="默认说明风格" caption="可在单张照片原地解读时按需临时切换">
              <SettingSelect
                value={visionStyle}
                onChange={(e) => setVisionStyle(e.target.value as AiCaptionStyle)}
                aria-label="默认说明风格"
              >
                {AI_STYLE_OPTIONS.map((opt) => (
                  <option key={opt.value} value={opt.value}>
                    {opt.label}（{opt.value}）
                  </option>
                ))}
              </SettingSelect>
            </SettingField>
          </div>

          <SettingField label="自定义视觉提示词补充（可选）" caption="附加在默认画册提示词后，最多 2000 字">
            <SettingTextarea
              rows={2}
              maxLength={2000}
              value={visionCustomPrompt}
              onChange={(e) => setVisionCustomPrompt(e.target.value)}
              placeholder="例如：偏爱胶片摄影语调，注意描述光线方向与城市氛围…"
              data-ai-custom-prompt
            />
          </SettingField>
        </div>
      </SectionPanel>

      {/* Embedding Channel Section */}
      <SectionPanel
        title="Embedding 向量检索通道"
        description="支持独立于 Vision 选择向量服务商（Google Gemini 原生图文向量、OpenAI-compatible 或本地 Ollama）。"
        icon={<AiProviderIcon provider={embedProvider} size={18} />}
        badge={
          <StatusPill tone={view.embedding_configured ? "ok" : "warn"}>
            {view.embedding_configured ? "已就绪" : "待配置"}
          </StatusPill>
        }
      >
        <div className="space-y-4">
          <div className="space-y-2">
            <span className="block text-[12.5px] font-medium text-fg-2">选择向量服务商</span>
            <div className="grid grid-cols-2 gap-2 sm:grid-cols-4" data-embed-provider-grid>
              {embedProviders.map((p) => {
                const selected = p.id === embedProvider;
                return (
                  <button
                    key={p.id}
                    type="button"
                    data-embed-provider={p.id}
                    aria-pressed={selected}
                    onClick={() => handleSelectEmbedProvider(p.id)}
                    className={cx(
                      "flex min-w-0 items-center gap-2 rounded-xl border px-3 py-2 text-left transition-colors",
                      selected
                        ? "border-accent bg-accent-soft text-fg shadow-[inset_0_0_0_1px_color-mix(in_oklab,var(--accent)_20%,transparent)]"
                        : "border-line-2 bg-surface-0 text-fg-2 hover:border-line-3 hover:bg-surface-2 hover:text-fg",
                    )}
                  >
                    <AiProviderIcon provider={p.id} size={18} />
                    <div className="min-w-0 flex-1">
                      <p className="truncate text-[12.5px] font-medium">{p.display_name}</p>
                      <p className="truncate text-[11px] text-fg-4">
                        {p.id === "gemini" ? "多模态图文" : p.id === "ollama" ? "本地免费" : "文本向量"}
                      </p>
                    </div>
                  </button>
                );
              })}
            </div>
          </div>

          {sameProvider ? (
            <InlineNote tone="info">
              当前与 Vision 通道共用 <strong>{activeEmbedInfo?.display_name ?? embedProvider}</strong> 的接口地址与 API Key，无需重复填写。
            </InlineNote>
          ) : (
            renderCredFields(activeEmbedInfo, embedDraft, "embed")
          )}

          {embedProvider !== "gemini" && (
            <InlineNote tone="info">
              非 Gemini 向量模型将自动汇总照片标题、AI/手写说明、标签、地点与目录章节生成语义向量；不会在建索引时静默触发 Vision 扣费。
            </InlineNote>
          )}

          <div className="grid grid-cols-1 gap-3.5 sm:grid-cols-3">
            <SettingField label="Embedding 向量模型" className="sm:col-span-2">
              <ModelPicker
                provider={embedProvider}
                value={embedModel}
                onChange={setEmbedModel}
                models={embedModelState?.models ?? []}
                source={embedModelState?.source}
                warning={embedModelState?.warning}
                loading={Boolean(embedModelState?.loading)}
                onRefresh={() => void loadModels(embedProvider, "embedding", true)}
                placeholder={activeEmbedInfo?.default_embed_model || "gemini-embedding-2"}
                inputAttr={{ "data-ai-embed-model": true }}
              />
            </SettingField>

            <SettingField label="向量维度（256 – 3072）" caption="推荐 768（~3 KB/张），更改后需重建索引">
              <SettingInput
                type="number"
                min={256}
                max={3072}
                value={embedDim}
                onChange={(e) => setEmbedDim(e.target.value)}
                placeholder="768"
                className="font-mono tabular-nums"
                data-ai-embed-dim
              />
            </SettingField>
          </div>
        </div>
      </SectionPanel>

      {/* Model Reference Pricing Overrides */}
      <SectionPanel flush>
        <DisclosureRow
          title="模型参考单价与自定义覆盖"
          summary={`已内置 ${view.model_prices.length} 个主流模型每百万 Token 单价（USD），用于费用估算与预算熔断`}
          icon={<Coins className="size-4" />}
        >
          <div className="space-y-3">
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-[1fr_8rem_8rem_auto]">
              <SettingInput
                value={priceModel}
                onChange={(e) => setPriceModel(e.target.value)}
                placeholder="模型 ID，如 gpt-4o-mini"
                aria-label="单价覆盖模型 ID"
              />
              <SettingInput
                type="number"
                step="0.01"
                min="0"
                value={priceInput}
                onChange={(e) => setPriceInput(e.target.value)}
                placeholder="输入 $/1M"
                className="font-mono tabular-nums"
                aria-label="输入每百万 Token 美元单价"
              />
              <SettingInput
                type="number"
                step="0.01"
                min="0"
                value={priceOutput}
                onChange={(e) => setPriceOutput(e.target.value)}
                placeholder="输出 $/1M"
                className="font-mono tabular-nums"
                aria-label="输出每百万 Token 美元单价"
              />
              <Button type="button" size="md" variant="outline" disabled={savingPrice} onClick={() => void handleSavePriceOverride()}>
                覆盖单价
              </Button>
            </div>

            <div className="max-h-56 overflow-x-auto overflow-y-auto rounded-lg border border-line-1 bg-surface-1">
              <table className="w-full text-left text-[12.5px]">
                <thead className="border-b border-line-1 bg-surface-2/60 text-[11.5px] text-fg-3">
                  <tr>
                    <th className="px-3 py-2 font-medium">模型</th>
                    <th className="px-3 py-2 text-right font-medium">输入 ($/1M)</th>
                    <th className="px-3 py-2 text-right font-medium">输出 ($/1M)</th>
                    <th className="px-3 py-2 text-right font-medium">来源</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-line-1">
                  {view.model_prices.map((row) => (
                    <tr key={row.model} className="hover:bg-surface-2/40">
                      <td className="px-3 py-1.5">
                        <span className="inline-flex items-center gap-1.5 font-mono text-[12px]">
                          <AiProviderIcon provider={row.provider} size={16} />
                          {row.model}
                        </span>
                      </td>
                      <td className="px-3 py-1.5 text-right font-mono tabular-nums">${row.input_per_1m_usd.toFixed(3)}</td>
                      <td className="px-3 py-1.5 text-right font-mono tabular-nums">${row.output_per_1m_usd.toFixed(3)}</td>
                      <td className="px-3 py-1.5 text-right">
                        <StatusPill dot={false} tone={row.is_override ? "accent" : "neutral"}>
                          {row.is_override ? "自定义" : "内置"}
                        </StatusPill>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>

            {view.model_prices.some((p) => p.is_override) && (
              <div className="flex justify-end">
                <Button type="button" size="sm" variant="ghost" disabled={savingPrice} onClick={() => void handleResetPrices()}>
                  <RotateCcw className="size-3.5" />
                  恢复全部内置参考价
                </Button>
              </div>
            )}
          </div>
        </DisclosureRow>
      </SectionPanel>

      {/* Action Footer */}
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
          <div
            data-ai-test-vision={testResult.vision.ok ? "ok" : "fail"}
            className="rounded-2xl border border-line-2 bg-surface-1 p-4 shadow-elev-1"
          >
            <div className="flex items-center justify-between gap-2">
              <span className="inline-flex items-center gap-2 text-[13.5px] font-semibold">
                {testResult.vision.ok ? (
                  <CheckCircle2 className="size-4 text-ok" />
                ) : (
                  <AlertCircle className="size-4 text-danger" />
                )}
                Vision 图像解读
              </span>
              <StatusPill tone={testResult.vision.ok ? "ok" : "danger"}>
                {testResult.vision.ok ? "连通正常" : "连接失败"}
              </StatusPill>
            </div>
            <dl className="mt-2.5 grid grid-cols-[4.5rem_1fr] gap-y-1 text-xs">
              <dt className="text-fg-4">通道</dt>
              <dd className="inline-flex min-w-0 items-center gap-1.5 truncate font-mono text-fg-2">
                <AiProviderIcon provider={testResult.vision.provider} size={16} />
                <span className="truncate">
                  {testResult.vision.provider} / {testResult.vision.model}
                </span>
              </dd>
              <dt className="text-fg-4">耗时</dt>
              <dd className="font-mono tabular-nums text-fg-2">{testResult.vision.latency_ms} ms</dd>
            </dl>
            {testResult.vision.error && (
              <p className="mt-2 rounded-lg bg-danger-soft px-2.5 py-1.5 text-xs text-danger">
                {testResult.vision.error}
              </p>
            )}
          </div>

          <div
            data-ai-test-embed={testResult.embedding.ok ? "ok" : "fail"}
            className="rounded-2xl border border-line-2 bg-surface-1 p-4 shadow-elev-1"
          >
            <div className="flex items-center justify-between gap-2">
              <span className="inline-flex items-center gap-2 text-[13.5px] font-semibold">
                {testResult.embedding.ok ? (
                  <CheckCircle2 className="size-4 text-ok" />
                ) : (
                  <AlertCircle className="size-4 text-danger" />
                )}
                Embedding 向量检索
              </span>
              <StatusPill tone={testResult.embedding.ok ? "ok" : "danger"}>
                {testResult.embedding.ok ? "连通正常" : "连接失败"}
              </StatusPill>
            </div>
            <dl className="mt-2.5 grid grid-cols-[4.5rem_1fr] gap-y-1 text-xs">
              <dt className="text-fg-4">通道</dt>
              <dd className="inline-flex min-w-0 items-center gap-1.5 truncate font-mono text-fg-2">
                <AiProviderIcon provider={testResult.embedding.provider} size={16} />
                <span className="truncate">
                  {testResult.embedding.provider} / {testResult.embedding.model}
                </span>
              </dd>
              <dt className="text-fg-4">向量维度</dt>
              <dd className="font-mono tabular-nums text-fg-2">
                {testResult.embedding.dim != null ? `${testResult.embedding.dim} 维` : "—"}
              </dd>
              <dt className="text-fg-4">耗时</dt>
              <dd className="font-mono tabular-nums text-fg-2">{testResult.embedding.latency_ms} ms</dd>
            </dl>
            {testResult.embedding.error && (
              <p className="mt-2 rounded-lg bg-danger-soft px-2.5 py-1.5 text-xs text-danger">
                {testResult.embedding.error}
              </p>
            )}
          </div>
        </div>
      )}
    </form>
  );
}
