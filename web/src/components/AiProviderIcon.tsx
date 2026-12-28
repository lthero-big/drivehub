import { cx } from "../lib/util";

export type AiProviderId =
  | "gemini"
  | "openai"
  | "anthropic"
  | "deepseek"
  | "qwen"
  | "siliconflow"
  | "openrouter"
  | "ollama"
  | "openai_compatible";

export interface AiProviderVisualMeta {
  id: AiProviderId;
  label: string;
  shortLabel: string;
  brandColor: string;
}

export const AI_PROVIDER_VISUALS: Record<AiProviderId, AiProviderVisualMeta> = {
  gemini: { id: "gemini", label: "Google Gemini", shortLabel: "Gemini", brandColor: "#4285F4" },
  openai: { id: "openai", label: "OpenAI", shortLabel: "OpenAI", brandColor: "#10A37F" },
  anthropic: { id: "anthropic", label: "Anthropic (Claude)", shortLabel: "Claude", brandColor: "#D97757" },
  deepseek: { id: "deepseek", label: "DeepSeek", shortLabel: "DeepSeek", brandColor: "#4D6BFE" },
  qwen: { id: "qwen", label: "通义千问 (Qwen)", shortLabel: "Qwen", brandColor: "#615CED" },
  siliconflow: { id: "siliconflow", label: "SiliconFlow (硅基流动)", shortLabel: "SiliconFlow", brandColor: "#7C3AED" },
  openrouter: { id: "openrouter", label: "OpenRouter", shortLabel: "OpenRouter", brandColor: "#6366F1" },
  ollama: { id: "ollama", label: "Ollama (本地)", shortLabel: "Ollama", brandColor: "#262626" },
  openai_compatible: {
    id: "openai_compatible",
    label: "通用 OpenAI-compatible",
    shortLabel: "OpenAI 兼容",
    brandColor: "#0EA5E9",
  },
};

export function normalizeAiProviderId(raw?: string | null): AiProviderId {
  const k = (raw ?? "gemini").trim().toLowerCase();
  if (k in AI_PROVIDER_VISUALS) return k as AiProviderId;
  return "openai_compatible";
}

function ProviderGlyph({ id, monochrome }: { id: AiProviderId; monochrome?: boolean }) {
  const color = monochrome ? "currentColor" : AI_PROVIDER_VISUALS[id].brandColor;

  switch (id) {
    case "gemini":
      return (
        <svg viewBox="0 0 24 24" fill="none" aria-hidden="true" className="size-full">
          <path
            d="M12 2.25C12.35 7.45 16.55 11.65 21.75 12C16.55 12.35 12.35 16.55 12 21.75C11.65 16.55 7.45 12.35 2.25 12C7.45 11.65 11.65 7.45 12 2.25Z"
            fill={color}
          />
        </svg>
      );

    case "openai":
      return (
        <svg viewBox="0 0 24 24" fill="none" aria-hidden="true" className="size-full">
          <path
            d="M11.15 3.1a4.2 4.2 0 0 1 6.08 1.54l.22.38 1.98 1.14a4.2 4.2 0 0 1 1.54 5.74l-.22.38.01 2.28a4.2 4.2 0 0 1-4.2 4.2h-.44l-1.97 1.14a4.2 4.2 0 0 1-5.74-1.54l-.22-.38-1.98-1.14a4.2 4.2 0 0 1-1.54-5.74l.22-.38-.01-2.28a4.2 4.2 0 0 1 4.2-4.2h.44l1.63-.94Z"
            stroke={color}
            strokeWidth="1.65"
            strokeLinejoin="round"
          />
          <path
            d="M12 7.2 16.15 9.6v4.8L12 16.8l-4.15-2.4V9.6L12 7.2Z"
            stroke={color}
            strokeWidth="1.5"
            strokeLinejoin="round"
          />
          <path
            d="M12 3.2v4M19.5 7.7l-3.35 1.9M19.5 16.3l-3.35-1.9M12 20.8v-4M4.5 16.3l3.35-1.9M4.5 7.7l3.35 1.9"
            stroke={color}
            strokeWidth="1.5"
            strokeLinecap="round"
          />
        </svg>
      );

    case "anthropic":
      return (
        <svg viewBox="0 0 24 24" fill="none" aria-hidden="true" className="size-full">
          <path
            d="M14.1 4.5h2.7L21.5 19.5h-2.8l-4.6-15ZM7.2 4.5h2.7l4.7 15h-2.75l-1.02-3.5H6.27L5.25 19.5H2.5l4.7-15Zm-.25 9.15h3.2L8.55 8.1l-1.6 5.55Z"
            fill={color}
          />
        </svg>
      );

    case "deepseek":
      return (
        <svg viewBox="0 0 24 24" fill="none" aria-hidden="true" className="size-full">
          <path
            d="M4.2 14.5c0-4.4 3.5-7.8 8.3-7.8 2.8 0 5.1 1.1 6.7 3 .6.7 1.3.7 2.1.3-.3 1.7-1.1 3.1-2.3 4.1-.9 3.1-3.6 5.2-7.3 5.2-4.3 0-7.5-2.1-7.5-4.8Z"
            stroke={color}
            strokeWidth="1.75"
            strokeLinejoin="round"
          />
          <path
            d="M9.6 12.2c.8-.9 2.2-1.1 3.4-.5 1.1.5 1.9 1.6 2.8 1.6"
            stroke={color}
            strokeWidth="1.65"
            strokeLinecap="round"
          />
          <circle cx="9.2" cy="11.2" r="1.1" fill={color} />
        </svg>
      );

    case "qwen":
      return (
        <svg viewBox="0 0 24 24" fill="none" aria-hidden="true" className="size-full">
          <path
            d="M12 2.8 14.9 7.8 20.6 8.3 17 12.7 18.4 18.3 12.9 16.5 8.4 20.2 8.2 14.5 3.4 11.4 8.6 9.1 12 2.8Z"
            stroke={color}
            strokeWidth="1.7"
            strokeLinejoin="round"
          />
          <circle cx="12" cy="12" r="2.6" fill={color} />
        </svg>
      );

    case "siliconflow":
      return (
        <svg viewBox="0 0 24 24" fill="none" aria-hidden="true" className="size-full">
          <path
            d="M12 3 20.5 7.75 12 12.5 3.5 7.75 12 3Z"
            fill={color}
            fillOpacity={monochrome ? 0.85 : 0.9}
          />
          <path
            d="M3.5 12.25 12 17l8.5-4.75"
            stroke={color}
            strokeWidth="1.8"
            strokeLinecap="round"
            strokeLinejoin="round"
          />
          <path
            d="M3.5 16.25 12 21l8.5-4.75"
            stroke={color}
            strokeWidth="1.8"
            strokeLinecap="round"
            strokeLinejoin="round"
            strokeOpacity="0.65"
          />
        </svg>
      );

    case "openrouter":
      return (
        <svg viewBox="0 0 24 24" fill="none" aria-hidden="true" className="size-full">
          <circle cx="5.5" cy="12" r="2.2" fill={color} />
          <circle cx="18.5" cy="6.5" r="2.2" fill={color} />
          <circle cx="18.5" cy="17.5" r="2.2" fill={color} />
          <path
            d="M7.7 12h3.1c1.7 0 2.6-5.5 5.5-5.5M10.8 12c1.7 0 2.6 5.5 5.5 5.5"
            stroke={color}
            strokeWidth="1.8"
            strokeLinecap="round"
          />
        </svg>
      );

    case "ollama":
      return (
        <svg viewBox="0 0 24 24" fill="none" aria-hidden="true" className="size-full">
          <path
            d="M8.5 9.2V5.2c0-.9.7-1.6 1.5-1.4.8.2 1.3.9 1.4 1.8l.2 2.4h.8l.2-2.4c.1-.9.6-1.6 1.4-1.8.8-.2 1.5.5 1.5 1.4v4c1.6.9 2.6 2.6 2.6 4.6 0 3.3-2.6 5.9-6.1 5.9s-6.1-2.6-6.1-5.9c0-2 1-3.7 2.6-4.6Z"
            stroke={monochrome ? "currentColor" : "var(--fg)"}
            strokeWidth="1.7"
            strokeLinejoin="round"
          />
          <circle cx="10" cy="13.2" r="1" fill={monochrome ? "currentColor" : "var(--fg)"} />
          <circle cx="14" cy="13.2" r="1" fill={monochrome ? "currentColor" : "var(--fg)"} />
          <path
            d="M10.8 15.8c.7.6 1.7.6 2.4 0"
            stroke={monochrome ? "currentColor" : "var(--fg)"}
            strokeWidth="1.5"
            strokeLinecap="round"
          />
        </svg>
      );

    case "openai_compatible":
    default:
      return (
        <svg viewBox="0 0 24 24" fill="none" aria-hidden="true" className="size-full">
          <rect x="3.5" y="5.5" width="7" height="13" rx="2.2" stroke={color} strokeWidth="1.7" />
          <rect x="13.5" y="5.5" width="7" height="13" rx="2.2" stroke={color} strokeWidth="1.7" />
          <path d="M10.5 9.5h3M10.5 14.5h3" stroke={color} strokeWidth="1.7" strokeLinecap="round" />
        </svg>
      );
  }
}

export interface AiProviderIconProps {
  provider: string;
  /** Optical glyph size in pixels (16 or 20 recommended) or framed badge preset. */
  size?: 16 | 18 | 20 | 24;
  /** Render inside a soft tinted rounded badge container. */
  framed?: boolean;
  /** Use currentColor instead of provider brand color. */
  monochrome?: boolean;
  className?: string;
}

/** Crisp vector SVG brand icon for DriveHub's 9 supported AI providers. */
export function AiProviderIcon({
  provider,
  size = 18,
  framed = false,
  monochrome = false,
  className,
}: AiProviderIconProps) {
  const id = normalizeAiProviderId(provider);
  const meta = AI_PROVIDER_VISUALS[id];

  if (!framed) {
    return (
      <span
        data-ai-provider-icon={id}
        title={meta.label}
        style={{ width: size, height: size }}
        className={cx("inline-flex shrink-0 items-center justify-center align-middle", className)}
      >
        <ProviderGlyph id={id} monochrome={monochrome} />
      </span>
    );
  }

  const boxSize = size <= 16 ? "size-7 rounded-lg p-1.5" : size <= 20 ? "size-8 rounded-lg p-1.5" : "size-10 rounded-xl p-2";
  const tintColor = id === "ollama" ? "var(--fg-2)" : meta.brandColor;

  return (
    <span
      data-ai-provider-icon={id}
      title={meta.label}
      style={{
        backgroundColor: monochrome
          ? "var(--surface-2)"
          : `color-mix(in oklab, ${tintColor} 12%, var(--surface-1))`,
        boxShadow: monochrome
          ? "inset 0 0 0 1px var(--line-2)"
          : `inset 0 0 0 1px color-mix(in oklab, ${tintColor} 22%, transparent)`,
      }}
      className={cx("inline-flex shrink-0 items-center justify-center select-none", boxSize, className)}
    >
      <ProviderGlyph id={id} monochrome={monochrome} />
    </span>
  );
}
