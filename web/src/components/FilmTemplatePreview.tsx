// Crisp 9:16 storyboard & cadence visual preview for film templates.
// Uses explicit transition properties and respects prefers-reduced-motion.
import { useEffect, useState } from "react";
import {
  GRADE_LABELS,
  LAYOUT_LABELS,
  OVERLAY_LABELS,
  TEXT_STYLE_OPTIONS,
  type GradeKind,
  type LayoutKind,
} from "../lib/filmHelpers";
import type { FilmTemplate } from "../lib/films";
import { cx } from "../lib/util";

const GRADE_BACKDROPS: Record<GradeKind, { bg: string; accent: string; chip: string }> = {
  vivid_pop: {
    bg: "linear-gradient(155deg, #2d2638 0%, #5c3244 48%, #c85c37 100%)",
    accent: "#ffd64a",
    chip: "rgba(255, 214, 74, 0.22)",
  },
  warm_film: {
    bg: "linear-gradient(155deg, #2b241d 0%, #5a4635 52%, #a67c52 100%)",
    accent: "#fffdf7",
    chip: "rgba(255, 246, 224, 0.2)",
  },
  cinematic_teal_orange: {
    bg: "linear-gradient(155deg, #10252b 0%, #1d4a54 50%, #b86737 100%)",
    accent: "#84ceff",
    chip: "rgba(132, 206, 255, 0.2)",
  },
  clean_daylight: {
    bg: "linear-gradient(155deg, #34485c 0%, #5d7b96 52%, #b7cadb 100%)",
    accent: "#fffdf7",
    chip: "rgba(255, 255, 255, 0.22)",
  },
  neutral: {
    bg: "linear-gradient(155deg, #242220 0%, #44403b 55%, #756e66 100%)",
    accent: "#fffdf7",
    chip: "rgba(255, 255, 255, 0.18)",
  },
};

function LayoutGlyph({ layout }: { layout: LayoutKind }) {
  if (layout === "stack3") {
    return (
      <div className="flex h-full w-full flex-col gap-1 p-1.5">
        <div className="flex-1 rounded-[4px] bg-white/24" />
        <div className="flex-1 rounded-[4px] bg-white/32" />
        <div className="flex-1 rounded-[4px] bg-white/20" />
      </div>
    );
  }
  if (layout === "duo") {
    return (
      <div className="flex h-full w-full flex-col gap-1.5 p-1.5">
        <div className="flex-1 rounded-[4px] bg-white/28" />
        <div className="flex-1 rounded-[4px] bg-white/22" />
      </div>
    );
  }
  if (layout === "frame") {
    return (
      <div className="flex h-full w-full items-center justify-center p-2.5">
        <div className="h-[72%] w-[82%] -rotate-2 rounded-[3px] border-[3px] border-[#faf7f0] bg-white/22 shadow-sm" />
      </div>
    );
  }
  return (
    <div className="flex h-full w-full items-end p-2">
      <div className="h-[58%] w-full rounded-[4px] bg-white/16" />
    </div>
  );
}

export function FilmTemplatePreview({
  template,
  animate = false,
  compact = false,
  className,
}: {
  template: FilmTemplate;
  animate?: boolean;
  compact?: boolean;
  className?: string;
}) {
  const palette = GRADE_BACKDROPS[template.grade] ?? GRADE_BACKDROPS.neutral;
  const uniqueLayouts = Array.from(new Set(template.shots.map((s) => s.layout)));
  const previewShots = template.shots.slice(0, 6);
  const [step, setStep] = useState(0);

  useEffect(() => {
    if (!animate || previewShots.length <= 1) {
      setStep(0);
      return;
    }
    const reduced =
      typeof window !== "undefined" &&
      window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    if (reduced) {
      setStep(0);
      return;
    }
    const intervalMs = Math.max(650, Math.min(1400, Math.round((60000 / Math.max(60, template.bpm)) * 2)));
    const id = window.setInterval(() => {
      setStep((s) => (s + 1) % previewShots.length);
    }, intervalMs);
    return () => window.clearInterval(id);
  }, [animate, previewShots.length, template.bpm]);

  const activeShot = previewShots[step] ?? template.shots[0];
  const sampleCaption =
    template.caption_slots.find((c) => c.default_text && c.default_text !== "{DATE}")?.default_text ??
    template.name;
  const primaryStyle =
    TEXT_STYLE_OPTIONS.find((s) => s.value === template.text_styles[0])?.label ?? "花字";
  const hasLetterbox = template.overlay.includes("letterbox");
  const hasDateStamp = template.overlay.includes("date_stamp");

  return (
    <div
      className={cx(
        "relative overflow-hidden rounded-xl border border-line-2 text-white select-none",
        compact ? "aspect-[9/14] w-20 shrink-0" : "aspect-[9/16] w-full max-w-[168px]",
        className,
      )}
      style={{ background: palette.bg }}
      aria-hidden="true"
    >
      {hasLetterbox && (
        <>
          <div className="absolute inset-x-0 top-0 z-10 h-2.5 bg-black/75" />
          <div className="absolute inset-x-0 bottom-0 z-10 h-2.5 bg-black/75" />
        </>
      )}

      {/* Shot layout wireframe */}
      <div className="absolute inset-0">
        <LayoutGlyph layout={activeShot?.layout ?? "single"} />
      </div>

      {/* Top BPM & layout pill */}
      <div className="absolute inset-x-1.5 top-2 z-10 flex items-center justify-between gap-1 text-[9px] font-medium">
        <span className="rounded px-1 py-0.5 tabular-nums" style={{ background: palette.chip }}>
          {Math.round(template.bpm)} BPM
        </span>
        {!compact && activeShot && (
          <span className="truncate rounded bg-black/35 px-1.5 py-0.5 text-[9px]">
            {LAYOUT_LABELS[activeShot.layout]}
          </span>
        )}
      </div>

      {/* Sample fancy title */}
      <div className="absolute inset-x-2 top-1/2 z-10 -translate-y-1/2 text-center">
        <p
          className={cx(
            "truncate font-bold tracking-tight drop-shadow-[0_2px_4px_rgba(0,0,0,0.65)]",
            compact ? "text-[11px]" : "text-sm",
          )}
          style={{ color: palette.accent }}
        >
          {sampleCaption}
        </p>
        {!compact && (
          <p className="mt-0.5 truncate text-[10px] text-white/80">
            {GRADE_LABELS[template.grade]} · {primaryStyle}
          </p>
        )}
      </div>

      {/* Retro date stamp preview */}
      {hasDateStamp && !compact && (
        <span className="absolute right-2 bottom-6 z-10 font-mono text-[9px] text-[#ff9d7a]">
          &apos;26 07 15
        </span>
      )}

      {/* Beat cadence bar at bottom */}
      <div className="absolute inset-x-1.5 bottom-2 z-10 flex items-center gap-0.5">
        {previewShots.map((s, idx) => (
          <span
            key={idx}
            className={cx(
              "h-1 rounded-full transition-opacity duration-200",
              idx === step ? "bg-white opacity-95" : "bg-white/40 opacity-65",
            )}
            style={{ flex: Math.max(1, Math.round(s.beats)) }}
          />
        ))}
      </div>

      {/* Subtle screen-reader summary hidden visually */}
      <span className="sr-only">
        {template.name}，{uniqueLayouts.map((l) => LAYOUT_LABELS[l]).join("、")}，
        {template.overlay.map((o) => OVERLAY_LABELS[o]).join("、")}
      </span>
    </div>
  );
}
