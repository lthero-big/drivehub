import { useEffect, useMemo, useRef, useState } from "react";
import { Check, ChevronDown, Loader2, RefreshCw, Search, Star } from "lucide-react";
import { cx } from "../lib/util";
import { AiProviderIcon } from "./AiProviderIcon";

export interface ModelPickerOption {
  id: string;
  display_name: string;
  capability_hints: string[];
  recommended: boolean;
  context_window?: number | null;
}

export interface ModelPickerProps {
  provider: string;
  value: string;
  onChange: (modelId: string) => void;
  models: ModelPickerOption[];
  source?: "upstream" | "cache" | "fallback" | string;
  warning?: string | null;
  loading?: boolean;
  onRefresh: () => void;
  placeholder?: string;
  disabled?: boolean;
  inputAttr?: Record<string, string | boolean>;
  className?: string;
}

function fmtContext(n?: number | null): string | null {
  if (!n || n <= 0) return null;
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(n % 1_000_000 === 0 ? 0 : 1)}M`;
  if (n >= 1_000) return `${Math.round(n / 1_000)}K`;
  return String(n);
}

/**
 * Smart AI Model Picker:
 * - Provider vector icon + searchable combobox dropdown
 * - Distinguishes live upstream models vs recommended presets
 * - Restrained tool-call style refresh status feedback
 * - Accepts any arbitrary custom model ID directly
 */
export function ModelPicker({
  provider,
  value,
  onChange,
  models,
  source,
  warning,
  loading = false,
  onRefresh,
  placeholder = "选择或输入模型 ID…",
  disabled = false,
  inputAttr,
  className,
}: ModelPickerProps) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const rootRef = useRef<HTMLDivElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (!rootRef.current?.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return models;
    return models.filter(
      (m) => m.id.toLowerCase().includes(q) || m.display_name.toLowerCase().includes(q),
    );
  }, [models, query]);

  const recommendedList = useMemo(() => filtered.filter((m) => m.recommended), [filtered]);
  const otherList = useMemo(() => filtered.filter((m) => !m.recommended), [filtered]);
  const isUpstream = source === "upstream" || source === "cache";

  const statusText = loading
    ? "正在向服务商拉取最新模型…"
    : source === "upstream"
      ? `上游实时拉取 · ${models.length} 个模型`
      : source === "cache"
        ? `上游缓存命中 · ${models.length} 个模型`
        : source === "fallback"
          ? `内置推荐预设 · ${models.length} 个模型`
          : models.length > 0
            ? `可选 ${models.length} 个模型`
            : "可直接输入模型 ID 或拉取列表";

  const selectModel = (id: string) => {
    onChange(id);
    setOpen(false);
    setQuery("");
  };

  return (
    <div ref={rootRef} className={cx("relative space-y-1.5", className)} data-model-picker={provider}>
      <div className="flex items-stretch gap-1.5">
        {/* Editable combobox input + dropdown trigger */}
        <div className="relative flex min-w-0 flex-1 items-center">
          <span className="pointer-events-none absolute left-2.5 flex items-center">
            <AiProviderIcon provider={provider} size={16} />
          </span>
          <input
            type="text"
            value={value}
            disabled={disabled}
            onChange={(e) => onChange(e.target.value)}
            onFocus={() => setOpen(true)}
            placeholder={placeholder}
            aria-label="模型名称"
            className="block min-h-10 w-full rounded-lg border border-line-2 bg-surface-0 pr-8 pl-8.5 font-mono text-[13px] font-medium text-fg shadow-[inset_0_1px_1px_rgb(0_0_0/0.03)] transition-[border-color,box-shadow,background-color] duration-150 placeholder:font-sans placeholder:font-normal placeholder:text-fg-4 hover:border-line-3 focus-visible:border-accent focus-visible:bg-surface-1 focus-visible:ring-3 focus-visible:ring-ring/35 focus-visible:outline-none disabled:cursor-not-allowed disabled:bg-surface-2 disabled:text-fg-3"
            {...inputAttr}
          />
          <button
            type="button"
            disabled={disabled}
            aria-label="展开模型列表"
            aria-expanded={open}
            data-model-picker-toggle
            onClick={() => {
              setOpen((v) => !v);
              setTimeout(() => searchRef.current?.focus(), 0);
            }}
            className="absolute right-1.5 flex size-7 items-center justify-center rounded-md text-fg-3 transition-colors hover:bg-surface-2 hover:text-fg"
          >
            <ChevronDown className={cx("size-4 transition-transform duration-150", open && "rotate-180")} />
          </button>
        </div>

        {/* Refresh live upstream models button */}
        <button
          type="button"
          disabled={disabled || loading}
          onClick={onRefresh}
          data-model-picker-refresh
          title="从上游服务商刷新最新可用模型"
          className="inline-flex min-h-10 shrink-0 items-center gap-1.5 rounded-lg border border-line-2 bg-surface-1 px-3 text-[13px] font-medium text-fg-2 transition-colors hover:border-line-3 hover:bg-surface-2 hover:text-fg disabled:cursor-not-allowed disabled:opacity-60"
        >
          {loading ? <Loader2 className="size-3.5 animate-spin text-accent" /> : <RefreshCw className="size-3.5" />}
          <span className="hidden sm:inline">{loading ? "拉取中" : "刷新模型"}</span>
        </button>
      </div>

      {/* Restrained Folio-style tool-call status indicator */}
      <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[12px] text-fg-3" data-model-picker-status>
        <span className="inline-flex items-center gap-1.5">
          <span
            aria-hidden="true"
            className={cx(
              "size-1.5 rounded-full",
              loading
                ? "bg-accent"
                : source === "upstream" || source === "cache"
                  ? "bg-ok"
                  : warning
                    ? "bg-warn"
                    : "bg-fg-4",
            )}
          />
          <span className="tabular-nums">{statusText}</span>
        </span>
        {warning && (
          <span className="truncate text-warn" title={warning}>
            · {warning}
          </span>
        )}
      </div>

      {/* Searchable dropdown popover */}
      {open && (
        <div
          data-model-picker-menu
          className="pop-surface absolute right-0 left-0 z-40 mt-1 overflow-hidden rounded-xl border border-line-2 bg-surface-1 shadow-elev-2"
        >
          <div className="flex items-center gap-2 border-b border-line-1 px-2.5 py-2">
            <Search className="size-3.5 shrink-0 text-fg-4" />
            <input
              ref={searchRef}
              type="text"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && query.trim()) {
                  e.preventDefault();
                  selectModel(query.trim());
                }
              }}
              placeholder="搜索模型 ID，或输入任意自定义 ID 回车…"
              data-model-picker-search
              className="w-full bg-transparent text-[13px] text-fg outline-none placeholder:text-fg-4"
            />
          </div>

          <div className="scroll-thin max-h-64 overflow-y-auto p-1.5">
            {recommendedList.length > 0 && (
              <div className="mb-1.5">
                <div className="flex items-center gap-1 px-2 py-1 text-[11px] font-medium text-fg-4">
                  <Star className="size-3 text-accent" />
                  <span>{isUpstream ? "上游最新 · 推荐预设" : "推荐预设"}</span>
                </div>
                {recommendedList.map((m) => (
                  <ModelOptionRow key={m.id} item={m} active={m.id === value} onPick={selectModel} />
                ))}
              </div>
            )}

            {otherList.length > 0 && (
              <div>
                <div className="px-2 py-1 text-[11px] font-medium text-fg-4">
                  {isUpstream ? "上游最新拉取" : "更多内置模型"}
                </div>
                {otherList.map((m) => (
                  <ModelOptionRow key={m.id} item={m} active={m.id === value} onPick={selectModel} />
                ))}
              </div>
            )}

            {filtered.length === 0 && (
              <div className="px-2.5 py-3 text-center text-[12px] text-fg-3">
                {query.trim() ? (
                  <button
                    type="button"
                    onClick={() => selectModel(query.trim())}
                    className="inline-flex items-center gap-1.5 rounded-lg bg-accent-soft px-3 py-1.5 font-mono text-[12px] font-medium text-accent hover:bg-accent/15"
                  >
                    使用自定义模型：{query.trim()}
                  </button>
                ) : (
                  "暂无模型，可点击「刷新模型」或直接输入自定义模型 ID"
                )}
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}

function ModelOptionRow({
  item,
  active,
  onPick,
}: {
  item: ModelPickerOption;
  active: boolean;
  onPick: (id: string) => void;
}) {
  const ctx = fmtContext(item.context_window);
  return (
    <button
      type="button"
      data-model-option={item.id}
      onClick={() => onPick(item.id)}
      className={cx(
        "flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-left transition-colors",
        active ? "bg-accent-soft text-accent" : "text-fg hover:bg-surface-2",
      )}
    >
      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-1.5">
          <span className="truncate font-mono text-[12.5px] font-medium">{item.id}</span>
          {ctx && (
            <span className="shrink-0 rounded bg-surface-2 px-1.5 py-0.25 font-mono text-[10.5px] text-fg-3 tabular-nums">
              {ctx}
            </span>
          )}
        </div>
        {item.display_name && item.display_name !== item.id && (
          <p className="truncate text-[11.5px] text-fg-3">{item.display_name}</p>
        )}
      </div>
      {active && <Check className="size-3.5 shrink-0 text-accent" />}
    </button>
  );
}
