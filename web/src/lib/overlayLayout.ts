// Single source of truth for positioning floating notices (toasts, undo toasts,
// move progress, drag banner) aligned to the content area on desktop/tablet and
// to the window center on mobile. Pure math for unit testing.

export const MOBILE_OVERLAY_BREAKPOINT = 640;
export const DEFAULT_OVERLAY_TOP_GAP = 8;
export const DEFAULT_OVERLAY_SIDE_MARGIN = 12;
export const DEFAULT_OVERLAY_MAX_WIDTH = 448;
export const DEFAULT_FALLBACK_TOP = 12;

export type ContentRectLike = {
  left: number;
  top: number;
  width: number;
  right?: number;
};

export type ContentOverlayInput = {
  viewportWidth: number;
  viewportHeight: number;
  contentRect?: ContentRectLike | null;
  /** Height (px) of any sticky subbar at the top of `<main>` (e.g. files Row 2) so notices never cover its buttons. */
  stickySubbarHeight?: number;
  mobileBreakpoint?: number;
  topGap?: number;
  sideMargin?: number;
  maxWidth?: number;
  fallbackTop?: number;
};

export type ContentOverlayMetrics = {
  /** Horizontal center line (px from viewport left) shared by all floating notices. */
  centerX: number;
  /** Top offset (px from viewport top) keeping notices below the top bar and sticky subbar buttons. */
  topY: number;
  /** Maximum container width (px) so notices never overflow the content area or viewport. */
  maxWidth: number;
  /** True on narrow mobile viewports where notices center to the window. */
  isMobile: boolean;
};

export function computeContentOverlayMetrics(input: ContentOverlayInput): ContentOverlayMetrics {
  const viewportWidth = Math.max(0, input.viewportWidth);
  const mobileBreakpoint = input.mobileBreakpoint ?? MOBILE_OVERLAY_BREAKPOINT;
  const topGap = input.topGap ?? DEFAULT_OVERLAY_TOP_GAP;
  const sideMargin = input.sideMargin ?? DEFAULT_OVERLAY_SIDE_MARGIN;
  const maxWidthCap = input.maxWidth ?? DEFAULT_OVERLAY_MAX_WIDTH;
  const fallbackTop = input.fallbackTop ?? DEFAULT_FALLBACK_TOP;
  const stickySubbarHeight = Math.max(0, input.stickySubbarHeight ?? 0);
  const rect = input.contentRect;
  const hasContentRect = !!rect && rect.width > 0;
  const isMobile = viewportWidth < mobileBreakpoint;

  const topY = hasContentRect
    ? Math.max(0, Math.round(rect.top + stickySubbarHeight + topGap))
    : fallbackTop;

  if (isMobile || !hasContentRect) {
    const avail = Math.max(0, viewportWidth - sideMargin * 2);
    return {
      centerX: viewportWidth / 2,
      topY,
      maxWidth: Math.min(maxWidthCap, avail),
      isMobile,
    };
  }

  const centerX = rect.left + rect.width / 2;
  const avail = Math.max(0, rect.width - sideMargin * 2);
  return {
    centerX,
    topY,
    maxWidth: Math.min(maxWidthCap, avail),
    isMobile: false,
  };
}

export function applyContentOverlayVars(root: HTMLElement, metrics: ContentOverlayMetrics): void {
  root.style.setProperty("--dh-overlay-center-x", `${metrics.centerX.toFixed(2)}px`);
  root.style.setProperty("--dh-overlay-top", `${metrics.topY}px`);
  root.style.setProperty("--dh-overlay-max-w", `${Math.round(metrics.maxWidth)}px`);
}

export function clearContentOverlayVars(root: HTMLElement): void {
  root.style.removeProperty("--dh-overlay-center-x");
  root.style.removeProperty("--dh-overlay-top");
  root.style.removeProperty("--dh-overlay-max-w");
}
