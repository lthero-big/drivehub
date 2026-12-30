// Compact, zero-jitter drag ghost for internal file drags (RHEA-829).
// Pure translation at a constant offset from the pointer, updated at most once per animation frame
// from a single coordinate source (Pointer Events). Zero tilt, zero velocity calculation.
import { computeGhostPosition, GHOST_OFFSET_X, GHOST_OFFSET_Y } from "./dragLogic";

export type GhostTone = "neutral" | "accent" | "danger" | "muted";

export type GhostStartOpts = {
  x: number;
  y: number;
  name: string;
  count: number;
  isDir: boolean;
  /** Optional small icon element cloned from the dragged row/card. */
  iconEl?: Element | null;
};

type GhostState = {
  el: HTMLElement;
  hintEl: HTMLElement;
  x: number;
  y: number;
  raf: number;
};

let state: GhostState | null = null;

const reducedMotion = () =>
  typeof matchMedia !== "undefined" && matchMedia("(prefers-reduced-motion: reduce)").matches;

function fallbackIconSvg(isDir: boolean): string {
  if (isDir) {
    return `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" style="width:18px;height:18px;color:var(--folder-front-2,#f2b136)"><path d="M3 6.5A2.5 2.5 0 0 1 5.5 4h4.1c.6 0 1.1.3 1.5.7l1.3 1.6c.4.4.9.7 1.5.7H18.5A2.5 2.5 0 0 1 21 9.5v8A2.5 2.5 0 0 1 18.5 20h-13A2.5 2.5 0 0 1 3 17.5z"/></svg>`;
  }
  return `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" style="width:18px;height:18px;color:var(--fg-3)"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><path d="M14 2v6h6"/></svg>`;
}

function currentPos(s: GhostState) {
  return computeGhostPosition(s.x, s.y, GHOST_OFFSET_X, GHOST_OFFSET_Y, {
    width: window.innerWidth,
    height: window.innerHeight,
    cardWidth: s.el.offsetWidth,
    cardHeight: s.el.offsetHeight,
    margin: 14,
  });
}

function paint() {
  if (!state) return;
  state.raf = 0;
  const pos = currentPos(state);
  state.el.style.transform = `translate3d(${pos.x.toFixed(1)}px, ${pos.y.toFixed(1)}px, 0)`;
}

/** Mounts the compact drag card at (x + offsetX, y + offsetY). */
export function ghostStart(opts: GhostStartOpts): void {
  ghostAbort();

  const el = document.createElement("div");
  el.setAttribute("aria-hidden", "true");
  el.setAttribute("data-drag-lift", "");
  el.className = "drag-lift";
  if (opts.count > 1) el.dataset.many = "";

  const row = document.createElement("div");
  row.className = "drag-lift-row";

  const iconWrap = document.createElement("span");
  iconWrap.className = "drag-lift-icon";
  if (opts.iconEl) {
    const clone = opts.iconEl.cloneNode(true) as HTMLElement;
    clone.removeAttribute("id");
    clone.querySelectorAll?.("[id]").forEach((n) => n.removeAttribute("id"));
    clone.style.width = "20px";
    clone.style.height = "20px";
    clone.style.margin = "0";
    iconWrap.appendChild(clone);
  } else {
    iconWrap.innerHTML = fallbackIconSvg(opts.isDir);
  }

  const labelWrap = document.createElement("span");
  labelWrap.className = "drag-lift-text";

  const titleEl = document.createElement("span");
  titleEl.className = "drag-lift-name";
  titleEl.textContent = opts.count > 1 ? `${opts.name} 等 ${opts.count} 项` : opts.name;

  const hintEl = document.createElement("span");
  hintEl.className = "drag-lift-hint";
  hintEl.dataset.tone = "neutral";
  hintEl.hidden = true;

  labelWrap.appendChild(titleEl);
  labelWrap.appendChild(hintEl);

  row.appendChild(iconWrap);
  row.appendChild(labelWrap);
  el.appendChild(row);

  if (opts.count > 1) {
    const badge = document.createElement("span");
    badge.className = "drag-count";
    badge.textContent = String(opts.count);
    el.appendChild(badge);
  }

  Object.assign(el.style, {
    position: "fixed",
    left: "0px",
    top: "0px",
    margin: "0",
    zIndex: "68",
    pointerEvents: "none",
    boxSizing: "border-box",
  });

  document.body.appendChild(el);
  state = { el, hintEl, x: opts.x, y: opts.y, raf: 0 };
  paint();
}

/** Updates pointer coordinates and schedules at most one paint per animation frame. */
export function ghostMove(x: number, y: number): void {
  if (!state) return;
  state.x = x;
  state.y = y;
  if (!state.raf) state.raf = requestAnimationFrame(paint);
}

/** Updates the compact card's target hint line without disturbing position. */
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

/** Immediately destroys the ghost without animation. */
export function ghostAbort(): void {
  if (!state) return;
  if (state.raf) cancelAnimationFrame(state.raf);
  state.el.remove();
  state = null;
}

/** Fades out the ghost cleanly on drop, delete, or cancel. */
export function ghostEnd(outcome: "drop" | "delete" | "cancel"): void {
  if (!state) return;
  const s = state;
  state = null;
  if (s.raf) cancelAnimationFrame(s.raf);
  const el = s.el;
  if (reducedMotion()) {
    el.remove();
    return;
  }
  const pos = currentPos(s);
  const dur = outcome === "delete" ? 200 : 150;
  el.dataset.out = outcome;
  el.style.transition = `opacity ${dur}ms var(--ease-exit), transform ${dur}ms var(--ease-exit)`;
  requestAnimationFrame(() => {
    el.style.opacity = "0";
    el.style.transform = `translate3d(${pos.x.toFixed(1)}px, ${pos.y.toFixed(1)}px, 0) scale(0.95)`;
  });
  setTimeout(() => el.remove(), dur + 30);
}
