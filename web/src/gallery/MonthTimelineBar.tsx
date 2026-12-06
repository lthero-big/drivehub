import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Calendar, Check, ChevronDown, ChevronLeft, ChevronRight } from "lucide-react";

export interface TimelineBucket {
  /** Unique filter key (e.g. "2026-02", "undated", or chapter name). */
  key: string;
  /** Short pill label shown in the horizontal strip (e.g. "2026-02"). */
  shortLabel: string;
  /** Human-readable label shown inside the expanded matrix (e.g. "2 月"). */
  monthLabel?: string;
  /** Year group key for matrix grouping (e.g. "2026"); empty/omitted goes to "其他". */
  year?: string;
  /** Number of photos in this bucket. */
  count: number;
}

/** Parse year/month metadata from a bucket key like "2026-02" or "2025年08月". */
function deriveYearMonth(b: TimelineBucket): { year: string; cellLabel: string } {
  if (b.year && b.monthLabel) {
    return { year: b.year, cellLabel: b.monthLabel };
  }
  const m = /^(\d{4})[-/年](\d{1,2})/.exec(b.key);
  if (m) {
    return { year: m[1], cellLabel: `${parseInt(m[2], 10)} 月` };
  }
  if (b.key === "undated") {
    return { year: "其他", cellLabel: "未标注日期" };
  }
  return { year: b.year || "全部归档", cellLabel: b.monthLabel || b.shortLabel };
}

/**
 * Museum-grade horizontal month/time selector (Option 5A):
 * - Completely hides ugly native scrollbars
 * - Edge fade masks + subtle < / > overflow buttons + horizontal wheel scrolling
 * - Smooth spring-animated sliding pill indicator (21st.dev Animated Tabs pattern)
 * - Pinned right-hand "全部时间 (N) ▾" trigger opening a Year-Grouped Month Matrix popover
 */
export function MonthTimelineBar({
  buckets,
  selectedKey,
  totalCount,
  allKey = "",
  allLabel = "全部",
  popoverPlacement = "down",
  variant = "deck",
  ariaLabel = "按时间筛选",
  onSelect,
}: {
  buckets: TimelineBucket[];
  selectedKey: string;
  totalCount: number;
  allKey?: string;
  allLabel?: string;
  popoverPlacement?: "up" | "down";
  variant?: "deck" | "wall";
  ariaLabel?: string;
  onSelect: (key: string) => void;
}) {
  const trackRef = useRef<HTMLDivElement>(null);
  const thumbRef = useRef<HTMLSpanElement>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const [popoverOpen, setPopoverOpen] = useState(false);
  const [canLeft, setCanLeft] = useState(false);
  const [canRight, setCanRight] = useState(false);

  const isAll = selectedKey === allKey;

  // Sync overflow shadow & arrow visibility
  const syncOverflow = useCallback(() => {
    const el = trackRef.current;
    if (!el) return;
    const maxScroll = el.scrollWidth - el.clientWidth;
    setCanLeft(el.scrollLeft > 4);
    setCanRight(maxScroll - el.scrollLeft > 4);
  }, []);

  // Measure and slide the spring highlight thumb beneath the active pill
  const syncThumb = useCallback((instant = false) => {
    const track = trackRef.current;
    const thumb = thumbRef.current;
    if (!track || !thumb) return;
    const activeBtn = track.querySelector<HTMLElement>('[data-timeline-active="true"]');
    if (!activeBtn || !activeBtn.offsetWidth) {
      thumb.style.opacity = "0";
      return;
    }
    if (instant) thumb.classList.add("dh-tl-thumb-snap");
    thumb.style.opacity = "1";
    thumb.style.width = `${activeBtn.offsetWidth}px`;
    thumb.style.transform = `translate3d(${activeBtn.offsetLeft}px, 0, 0)`;
    if (instant) {
      requestAnimationFrame(() => thumb.classList.remove("dh-tl-thumb-snap"));
    }
  }, []);

  useLayoutEffect(() => {
    syncThumb(false);
    syncOverflow();
  }, [selectedKey, buckets, syncThumb, syncOverflow]);

  useEffect(() => {
    const el = trackRef.current;
    if (!el) return;
    syncThumb(true);
    syncOverflow();
    const ro = typeof ResizeObserver === "function" ? new ResizeObserver(() => {
      syncThumb(true);
      syncOverflow();
    }) : null;
    ro?.observe(el);
    return () => ro?.disconnect();
  }, [syncThumb, syncOverflow]);

  // Keep newly selected pill smoothly scrolled into center view
  useEffect(() => {
    const track = trackRef.current;
    if (!track) return;
    const activeBtn = track.querySelector<HTMLElement>('[data-timeline-active="true"]');
    if (!activeBtn) return;
    const targetLeft = activeBtn.offsetLeft - (track.clientWidth - activeBtn.offsetWidth) / 2;
    track.scrollTo({ left: Math.max(0, targetLeft), behavior: "smooth" });
  }, [selectedKey]);

  // Close year/month matrix popover on outside click or Escape
  useEffect(() => {
    if (!popoverOpen) return;
    const onPointerDown = (e: MouseEvent | PointerEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
        setPopoverOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setPopoverOpen(false);
      }
    };
    document.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("keydown", onKey, true);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("keydown", onKey, true);
    };
  }, [popoverOpen]);

  // Group buckets by year for the expanded archive matrix
  const groupedYears = useMemo(() => {
    const groups = new Map<string, Array<TimelineBucket & { cellLabel: string }>>();
    let maxBucketCount = 1;
    for (const b of buckets) {
      if (b.count > maxBucketCount) maxBucketCount = b.count;
      const { year, cellLabel } = deriveYearMonth(b);
      const list = groups.get(year);
      const entry = { ...b, cellLabel };
      if (list) list.push(entry);
      else groups.set(year, [entry]);
    }
    return {
      entries: Array.from(groups.entries()),
      maxBucketCount,
    };
  }, [buckets]);

  const scrollStep = (dir: -1 | 1) => {
    const el = trackRef.current;
    if (!el) return;
    const delta = Math.max(160, Math.round(el.clientWidth * 0.62)) * dir;
    el.scrollBy({ left: delta, behavior: "smooth" });
  };

  const handleWheel = (e: React.WheelEvent<HTMLDivElement>) => {
    const el = trackRef.current;
    if (!el || el.scrollWidth <= el.clientWidth + 2) return;
    const delta = Math.abs(e.deltaX) > Math.abs(e.deltaY) ? e.deltaX : e.deltaY;
    if (Math.abs(delta) > 0.5) {
      e.preventDefault();
      e.stopPropagation();
      el.scrollLeft += delta;
      syncOverflow();
    }
  };

  const handlePickFromMatrix = (key: string) => {
    onSelect(key);
    setPopoverOpen(false);
  };

  const fadeClass = canLeft && canRight
    ? "dh-tl-fade-both"
    : canLeft
      ? "dh-tl-fade-left"
      : canRight
        ? "dh-tl-fade-right"
        : "";

  const activeBucket = buckets.find((b) => b.key === selectedKey);

  return (
    <div
      ref={rootRef}
      data-month-timeline-bar={variant}
      className={`dh-tl-bar dh-tl-${variant}`}
      role="region"
      aria-label={ariaLabel}
      onPointerDown={(e) => e.stopPropagation()}
      onMouseDown={(e) => e.stopPropagation()}
    >
      {/* Scrollable pill rail with edge-fade masks and subtle scroll chevrons */}
      <div className="dh-tl-rail-wrap">
        {canLeft && (
          <button
            type="button"
            aria-label="向左查看更多月份"
            onClick={() => scrollStep(-1)}
            className="dh-tl-arrow dh-tl-arrow-left"
          >
            <ChevronLeft className="size-3.5" />
          </button>
        )}

        <div
          ref={trackRef}
          className={`dh-tl-track ${fadeClass}`}
          onScroll={syncOverflow}
          onWheel={handleWheel}
          role="group"
          aria-label={ariaLabel}
        >
          <span ref={thumbRef} className="dh-tl-thumb" aria-hidden="true" />

          <button
            type="button"
            data-month-pill={allKey}
            data-timeline-active={isAll ? "true" : "false"}
            aria-pressed={isAll}
            onClick={() => onSelect(allKey)}
            className="dh-tl-pill"
          >
            <span>{allLabel}</span>
            <span className="dh-tl-cnt">{totalCount}</span>
          </button>

          {buckets.map((b) => {
            const active = selectedKey === b.key;
            return (
              <button
                key={b.key}
                type="button"
                data-month-pill={b.key}
                data-timeline-active={active ? "true" : "false"}
                aria-pressed={active}
                onClick={() => onSelect(active ? allKey : b.key)}
                className="dh-tl-pill"
              >
                <span>{b.shortLabel}</span>
                <span className="dh-tl-cnt">{b.count}</span>
              </button>
            );
          })}
        </div>

        {canRight && (
          <button
            type="button"
            aria-label="向右查看更多月份"
            onClick={() => scrollStep(1)}
            className="dh-tl-arrow dh-tl-arrow-right"
          >
            <ChevronRight className="size-3.5" />
          </button>
        )}
      </div>

      {/* Pinned trigger to expand the full Year × Month matrix */}
      {buckets.length > 1 && (
        <div className="dh-tl-expand-wrap">
          <button
            type="button"
            data-timeline-expand-trigger
            aria-expanded={popoverOpen}
            aria-haspopup="dialog"
            data-active={popoverOpen || !isAll ? "true" : "false"}
            onClick={() => setPopoverOpen((v) => !v)}
            title="展开全部时间归档"
            className="dh-tl-expand-btn"
          >
            <Calendar className="size-3.5 shrink-0" />
            <span className="hidden sm:inline">
              {activeBucket ? activeBucket.shortLabel : `全部时间`}
            </span>
            <span className="dh-tl-expand-cnt">{buckets.length}</span>
            <ChevronDown
              className="size-3 shrink-0 transition-transform duration-200"
              style={{ transform: popoverOpen ? "rotate(180deg)" : "rotate(0deg)" }}
            />
          </button>

          {popoverOpen && (
            <div
              role="dialog"
              aria-label="全部时间归档选择"
              data-timeline-matrix
              className={`dh-tl-popover dh-tl-popover-${popoverPlacement}`}
              onWheel={(e) => e.stopPropagation()}
            >
              <div className="dh-tl-pop-head">
                <div className="flex items-center gap-2">
                  <Calendar className="size-3.5" style={{ color: "var(--gal-accent)" }} />
                  <span className="text-xs font-semibold">全部时间归档</span>
                  <span className="dh-gal-mono text-[11px] opacity-60">
                    {buckets.length} 个时段 · {totalCount} 帧
                  </span>
                </div>
                <button
                  type="button"
                  data-timeline-matrix-all
                  data-active={isAll ? "true" : "false"}
                  onClick={() => handlePickFromMatrix(allKey)}
                  className="dh-tl-pop-all-btn"
                >
                  {isAll && <Check className="size-3" />}
                  <span>全部 ({totalCount})</span>
                </button>
              </div>

              <div className="dh-tl-pop-body">
                {groupedYears.entries.map(([year, items]) => {
                  const yearSum = items.reduce((acc, it) => acc + it.count, 0);
                  return (
                    <section key={year} className="dh-tl-year-sec">
                      <header className="dh-tl-year-head">
                        <span className="dh-gal-mono text-xs font-semibold">{year}</span>
                        <span className="dh-gal-mono text-[10.5px] opacity-55">{yearSum} 帧</span>
                      </header>
                      <div className="dh-tl-month-grid">
                        {items.map((m) => {
                          const active = selectedKey === m.key;
                          const heatPct = Math.max(12, Math.round((m.count / groupedYears.maxBucketCount) * 100));
                          return (
                            <button
                              key={m.key}
                              type="button"
                              data-timeline-matrix-item={m.key}
                              data-active={active ? "true" : "false"}
                              onClick={() => handlePickFromMatrix(active ? allKey : m.key)}
                              className="dh-tl-month-cell"
                            >
                              <div className="flex items-baseline justify-between gap-1">
                                <span className="truncate text-xs font-medium">{m.cellLabel}</span>
                                <span className="dh-gal-mono text-[10.5px] opacity-65">{m.count}</span>
                              </div>
                              <div className="dh-tl-heat-track" aria-hidden="true">
                                <div className="dh-tl-heat-fill" style={{ width: `${heatPct}%` }} />
                              </div>
                            </button>
                          );
                        })}
                      </div>
                    </section>
                  );
                })}
              </div>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
