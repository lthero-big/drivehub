// Full-element, zero-jitter drag follower for internal file drags (RHEA-929).
// Clones the grabbed file element (whole list row, whole grid card, or whole gallery tile)
// and translates it at the exact initial pointer offset, updated at most once per animation
// frame from Pointer Events. Zero rotation, zero tilt, zero inertia.
import {
  computeDragFollowerLayout,
  computeDragFollowerPosition,
  LIST_FOLLOWER_MAX_WIDTH,
  type DragFollowerLayout,
} from "./dragLogic";

export type GhostTone = "neutral" | "accent" | "danger" | "muted";
export type DragViewKind = "list" | "grid" | "gallery";

export type GhostStartOpts = {
  /** Current pointer coordinates when drag activates. */
  x: number;
  y: number;
  /** Initial pointerdown coordinates used to lock the pointer's relative offset on the element. */
  downX: number;
  downY: number;
  /** Source file row / grid card / gallery tile element to clone before hiding its slot. */
  sourceEl: HTMLElement;
  view: DragViewKind;
  count: number;
};

type GhostState = {
  el: HTMLElement;
  hintEl: HTMLElement;
  sourceEl: HTMLElement;
  layout: DragFollowerLayout;
  x: number;
  y: number;
  raf: number;
};

let state: GhostState | null = null;
let pendingCleanup: (() => void) | null = null;

const reducedMotion = () =>
  typeof matchMedia !== "undefined" && matchMedia("(prefers-reduced-motion: reduce)").matches;

function finishPending(): void {
  if (!pendingCleanup) return;
  const fn = pendingCleanup;
  pendingCleanup = null;
  fn();
}

function updateHintPlacement(s: GhostState, pos: { x: number; y: number }): void {
  const spaceBelow = window.innerHeight - (pos.y + s.layout.height);
  const place = spaceBelow < 46 && pos.y > 46 ? "above" : "below";
  if (s.hintEl.dataset.place !== place) s.hintEl.dataset.place = place;
}

function paint(): void {
  if (!state) return;
  state.raf = 0;
  const pos = computeDragFollowerPosition(
    state.x,
    state.y,
    state.layout.grabOffsetX,
    state.layout.grabOffsetY,
  );
  state.el.style.transform = `translate3d(${pos.x.toFixed(1)}px, ${pos.y.toFixed(1)}px, 0)`;
  updateHintPlacement(state, pos);
}

function cloneSourceElement(sourceEl: HTMLElement, view: DragViewKind): HTMLElement {
  const clone = sourceEl.cloneNode(true) as HTMLElement;
  clone.removeAttribute("id");
  clone.querySelectorAll?.("[id]").forEach((n) => n.removeAttribute("id"));

  // Strip live drag/selection/drop data attributes so hit-testing and queries only see real items.
  for (const attr of [
    "data-sel-path",
    "data-drag-slot",
    "data-drop-folder-path",
    "data-drop-folder-name",
    "data-drop-folder-readonly",
    "data-drop-hover",
    "data-drop-entering",
  ]) {
    clone.removeAttribute(attr);
  }
  clone.classList.remove("drag-slot", "drag-ghost-src", "drop-folder", "dh-bento-selected");
  clone.querySelectorAll(".drop-dwell-bar").forEach((n) => n.remove());
  clone.querySelectorAll<HTMLVideoElement>("video").forEach((v) => {
    v.pause();
    v.muted = true;
    v.removeAttribute("autoplay");
  });

  Object.assign(clone.style, {
    width: "100%",
    height: "100%",
    margin: "0",
    listStyle: "none",
    pointerEvents: "none",
    transition: "none",
    animation: "none",
    transform: "none",
  });

  if (view === "list") {
    clone.style.borderBottom = "none";
  } else if (view === "gallery") {
    clone.style.borderRight = "none";
    clone.style.borderBottom = "none";
  }
  return clone;
}

/** Mounts the full-element drag follower locked to the pointer's initial grab point. */
export function ghostStart(opts: GhostStartOpts): void {
  ghostAbort();

  const rect = opts.sourceEl.getBoundingClientRect();
  const viewportW = document.documentElement.clientWidth || window.innerWidth;
  const maxWidth =
    opts.view === "list" ? Math.min(LIST_FOLLOWER_MAX_WIDTH, Math.max(280, viewportW - 32)) : undefined;

  const layout = computeDragFollowerLayout({
    elemRect: { left: rect.left, top: rect.top, width: rect.width, height: rect.height },
    downX: opts.downX,
    downY: opts.downY,
    maxWidth,
  });

  const el = document.createElement("div");
  el.setAttribute("aria-hidden", "true");
  el.setAttribute("data-drag-lift", "");
  el.dataset.view = opts.view;
  el.className = "drag-lift";
  if (opts.count > 1) el.dataset.many = "";

  const body = document.createElement("div");
  body.className = "drag-lift-body";
  const srcRadius = getComputedStyle(opts.sourceEl).borderRadius;
  if (opts.view === "grid" && srcRadius && srcRadius !== "0px") {
    body.style.borderRadius = srcRadius;
  }

  const clone = cloneSourceElement(opts.sourceEl, opts.view);
  body.appendChild(clone);
  el.appendChild(body);

  if (opts.count > 1) {
    const badge = document.createElement("span");
    badge.className = "drag-count";
    badge.setAttribute("data-drag-count", "");
    badge.textContent = String(opts.count);
    el.appendChild(badge);
  }

  const hintEl = document.createElement("div");
  hintEl.className = "drag-lift-hint-pill";
  hintEl.setAttribute("data-drag-hint", "");
  hintEl.dataset.tone = "neutral";
  hintEl.dataset.place = "below";
  hintEl.hidden = true;
  el.appendChild(hintEl);

  Object.assign(el.style, {
    position: "fixed",
    left: "0px",
    top: "0px",
    width: `${layout.width.toFixed(1)}px`,
    height: `${layout.height.toFixed(1)}px`,
    margin: "0",
    zIndex: "68",
    pointerEvents: "none",
    boxSizing: "border-box",
  });

  document.body.appendChild(el);
  state = { el, hintEl, sourceEl: opts.sourceEl, layout, x: opts.x, y: opts.y, raf: 0 };
  paint();
}

/** Updates pointer coordinates and schedules at most one paint per animation frame. */
export function ghostMove(x: number, y: number): void {
  if (!state) return;
  state.x = x;
  state.y = y;
  if (!state.raf) state.raf = requestAnimationFrame(paint);
}

/** Updates the external target hint pill without overlapping or shifting the follower. */
export function ghostHint(text: string, tone: GhostTone = "neutral"): void {
  if (!state) return;
  if (!text) {
    state.hintEl.hidden = true;
    state.hintEl.textContent = "";
    state.hintEl.dataset.tone = "neutral";
    return;
  }
  state.hintEl.hidden = false;
  state.hintEl.textContent = text;
  state.hintEl.dataset.tone = tone;
}

/** Immediately destroys any active follower or in-flight return transition. */
export function ghostAbort(): void {
  finishPending();
  if (!state) return;
  if (state.raf) cancelAnimationFrame(state.raf);
  state.el.remove();
  state = null;
}

/**
 * Ends the drag follower cleanly:
 * - "cancel": glides back to the source element's slot with zero flicker and runs `onDone`
 *   in the same tick the follower unmounts so the slot is never empty or doubled.
 * - "drop" / "delete": runs `onDone` immediately and fades out smoothly.
 */
export function ghostEnd(
  outcome: "drop" | "delete" | "cancel",
  opts?: { onDone?: () => void },
): void {
  if (!state) {
    opts?.onDone?.();
    return;
  }
  const s = state;
  state = null;
  if (s.raf) cancelAnimationFrame(s.raf);

  const el = s.el;
  s.hintEl.hidden = true;

  if (outcome === "cancel") {
    const canGlideBack = !reducedMotion() && s.sourceEl.isConnected;
    if (canGlideBack) {
      const home = s.sourceEl.getBoundingClientRect();
      const visible =
        home.width > 0 &&
        home.height > 0 &&
        home.bottom > 0 &&
        home.top < window.innerHeight &&
        home.right > 0 &&
        home.left < window.innerWidth;
      if (visible) {
        const dur = 180;
        let done = false;
        let timer = 0;
        const cleanup = () => {
          if (done) return;
          done = true;
          if (timer) window.clearTimeout(timer);
          if (pendingCleanup === cleanup) pendingCleanup = null;
          el.remove();
          opts?.onDone?.();
        };
        pendingCleanup = cleanup;
        el.dataset.out = "cancel";
        el.style.transition = `transform ${dur}ms var(--ease-enter), width ${dur}ms var(--ease-enter)`;
        requestAnimationFrame(() => {
          if (done) return;
          el.style.width = `${home.width.toFixed(1)}px`;
          el.style.transform = `translate3d(${home.left.toFixed(1)}px, ${home.top.toFixed(1)}px, 0)`;
        });
        timer = window.setTimeout(cleanup, dur + 20);
        return;
      }
    }
    el.remove();
    opts?.onDone?.();
    return;
  }

  opts?.onDone?.();
  if (reducedMotion()) {
    el.remove();
    return;
  }
  const pos = computeDragFollowerPosition(s.x, s.y, s.layout.grabOffsetX, s.layout.grabOffsetY);
  const dur = outcome === "delete" ? 180 : 140;
  el.dataset.out = outcome;
  el.style.transition = `opacity ${dur}ms var(--ease-exit), transform ${dur}ms var(--ease-exit)`;
  requestAnimationFrame(() => {
    el.style.opacity = "0";
    el.style.transform = `translate3d(${pos.x.toFixed(1)}px, ${pos.y.toFixed(1)}px, 0) scale(0.96)`;
  });
  window.setTimeout(() => el.remove(), dur + 30);
}
