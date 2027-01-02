/*
 * Folio Kit Switch — React controlled implementation of Glisse Switch
 * (Glass unified theme & Mono solid thumb), restored strictly from
 * /kit/glisse-theme.txt and /kit/glisse-mono.txt.
 *
 * Upstream license (retained per distribution requirement):
 * https://github.com/0kzh/glisse/blob/main/LICENSE
 *
 * MIT License
 *
 * Copyright (c) 2026 Kelvin Zhang
 *
 * Permission is hereby granted, free of charge, to any person obtaining a copy
 * of this software and associated documentation files (the "Software"), to deal
 * in the Software without restriction, including without limitation the rights
 * to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
 * copies of the Software, and to permit persons to whom the Software is
 * furnished to do so, subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in all
 * copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
 * AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
 * LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
 * OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
 * SOFTWARE.
 */

import { useEffect, useRef, type ButtonHTMLAttributes } from "react";
import { cx } from "../lib/util";

export type KitSwitchStyle = "glass" | "mono";
export type PrefsSwitchStyle = "default" | KitSwitchStyle;

export const PREFS_SWITCH_STYLE_STORAGE_KEY = "dh_prefs_switch_style";

export function normalizePrefsSwitchStyle(raw: string | null | undefined): PrefsSwitchStyle {
  return raw === "glass" || raw === "mono" ? raw : "default";
}

export const KIT_SWITCH_TRAVEL = 24;
export const KIT_SWITCH_POS_SPRING = { k: 860, c: 58 } as const;
export const KIT_SWITCH_COL_SPRING = { k: 860, c: 58 } as const;
export const KIT_SWITCH_LIFT_SPRING = { k: 1450, c: 64 } as const;

export interface SpringState {
  v: number;
  to: number;
  vel: number;
  k: number;
  c: number;
  write: (v: number) => void;
}

export function clamp01(v: number, a = 0, b = 1): number {
  return Math.min(b, Math.max(a, v));
}

/** Exact analytical damped harmonic oscillator step from Folio Kit Glisse Switch. */
export function stepKitSpring(s: SpringState, dt: number): void {
  const x = s.v - s.to;
  const v = s.vel;
  const h = s.c * 0.5;
  const d = h * h - s.k;
  if (Math.abs(d) < 1e-4) {
    const e = Math.exp(-h * dt);
    const b = v + h * x;
    s.v = s.to + e * (x + b * dt);
    s.vel = e * (v - h * b * dt);
  } else if (d > 0) {
    const r = Math.sqrt(d);
    const r1 = -h + r;
    const r2 = -h - r;
    const a = (v - r2 * x) / (r1 - r2);
    const b = x - a;
    s.v = s.to + a * Math.exp(r1 * dt) + b * Math.exp(r2 * dt);
    s.vel = a * r1 * Math.exp(r1 * dt) + b * r2 * Math.exp(r2 * dt);
  } else {
    const w = Math.sqrt(-d);
    const e = Math.exp(-h * dt);
    const co = Math.cos(w * dt);
    const si = Math.sin(w * dt);
    s.v = s.to + e * (x * co + ((v + h * x) / w) * si);
    s.vel = e * (v * co - ((h * v + s.k * x) / w) * si);
  }
}

/** Rubber-band drag mapping from Folio Kit Glisse Switch (1/18 overshoot damping). */
export function computeKitDragPosition(from: 0 | 1, dx: number): { raw: number; pos: number; fill: 0 | 1 } {
  const raw = from + dx / KIT_SWITCH_TRAVEL;
  const over = raw < 0 ? raw : raw > 1 ? raw - 1 : 0;
  return {
    raw,
    pos: clamp01(raw) + over / 18,
    fill: raw > 0.5 ? 1 : 0,
  };
}

const activeSprings = new Set<SpringState>();
let rafId = 0;
let lastT = 0;

function isReducedMotion(): boolean {
  return typeof matchMedia === "function" && matchMedia("(prefers-reduced-motion: reduce)").matches;
}

function tickSprings(now: number): void {
  rafId = 0;
  const dt = Math.min(0.1, Math.max(0.001, (now - lastT) / 1000));
  lastT = now;
  for (const s of [...activeSprings]) {
    stepKitSpring(s, dt);
    if (Math.abs(s.v - s.to) < 5e-4 && Math.abs(s.vel) < 5e-3) {
      s.v = s.to;
      s.vel = 0;
      activeSprings.delete(s);
    }
    s.write(s.v);
  }
  if (activeSprings.size) {
    rafId = requestAnimationFrame(tickSprings);
  }
}

interface SpringHandle {
  set: (to: number, instant?: boolean) => void;
  snap: () => void;
  dispose: () => void;
}

function createSpring(init: number, k: number, c: number, write: (v: number) => void): SpringHandle {
  const s: SpringState = { v: init, to: init, vel: 0, k, c, write };
  return {
    set(to: number, instant = false) {
      s.to = to;
      if (instant || (typeof document !== "undefined" && document.hidden) || isReducedMotion()) {
        s.v = to;
        s.vel = 0;
        activeSprings.delete(s);
        write(to);
        return;
      }
      activeSprings.add(s);
      if (!rafId && typeof requestAnimationFrame === "function") {
        lastT = performance.now();
        rafId = requestAnimationFrame(tickSprings);
      }
    },
    snap() {
      s.v = s.to;
      s.vel = 0;
      activeSprings.delete(s);
      write(s.v);
    },
    dispose() {
      activeSprings.delete(s);
    },
  };
}

interface DragGesture {
  id: number;
  startX: number;
  from: 0 | 1;
  moved: boolean;
  box: DOMRect;
}

export interface KitSwitchProps
  extends Omit<ButtonHTMLAttributes<HTMLButtonElement>, "type" | "role" | "onChange"> {
  checked: boolean;
  onChange: (checked: boolean) => void;
  styleVariant: KitSwitchStyle;
}

export function KitSwitch({
  checked,
  onChange,
  styleVariant,
  disabled = false,
  className,
  onClick,
  ...rest
}: KitSwitchProps) {
  const btnRef = useRef<HTMLButtonElement>(null);
  const checkedRef = useRef(checked);
  const disabledRef = useRef(disabled);
  const onChangeRef = useRef(onChange);
  const onClickRef = useRef(onClick);
  const springsRef = useRef<{
    pos: SpringHandle;
    col: SpringHandle;
    lift: SpringHandle;
    cancelGesture: () => void;
  } | null>(null);
  const mountedRef = useRef(false);

  checkedRef.current = checked;
  disabledRef.current = disabled;
  onChangeRef.current = onChange;
  onClickRef.current = onClick;

  useEffect(() => {
    const btn = btnRef.current;
    if (!btn) return;

    const init = checkedRef.current ? 1 : 0;
    const spPos = createSpring(init, KIT_SWITCH_POS_SPRING.k, KIT_SWITCH_POS_SPRING.c, (v) => {
      btn.style.setProperty("--x", `${(v * KIT_SWITCH_TRAVEL).toFixed(2)}px`);
    });
    const spCol = createSpring(init, KIT_SWITCH_COL_SPRING.k, KIT_SWITCH_COL_SPRING.c, (v) => {
      btn.style.setProperty("--fill", clamp01(v).toFixed(3));
    });
    const spLift = createSpring(0, KIT_SWITCH_LIFT_SPRING.k, KIT_SWITCH_LIFT_SPRING.c, (v) => {
      const l = clamp01(v);
      btn.style.setProperty("--lift", l.toFixed(3));
      btn.style.setProperty("--sc", (0.68 + 0.27 * v).toFixed(4));
    });

    btn.style.setProperty("--x", `${(init * KIT_SWITCH_TRAVEL).toFixed(2)}px`);
    btn.style.setProperty("--fill", String(init));
    btn.style.setProperty("--lift", "0");
    btn.style.setProperty("--sc", "0.68");

    let g: DragGesture | null = null;
    let ignoreClick = false;
    let ignoreTimer: ReturnType<typeof setTimeout> | null = null;

    const scheduleResetIgnoreClick = () => {
      if (ignoreTimer !== null) clearTimeout(ignoreTimer);
      ignoreTimer = setTimeout(() => {
        ignoreClick = false;
        ignoreTimer = null;
      }, 0);
    };

    const finishGesture = (next: boolean | undefined) => {
      const old = g;
      g = null;
      spLift.set(0, false);
      try {
        if (old && btn.hasPointerCapture(old.id)) btn.releasePointerCapture(old.id);
      } catch {
        // ignore release errors if pointer is already gone
      }
      if (typeof next === "boolean" && next !== checkedRef.current) {
        // Set resting target to current checked first so rejected/uncontrolled updates spring back;
        // when React commits the new `checked` prop, the effect updates targets before next frame.
        spPos.set(checkedRef.current ? 1 : 0, false);
        spCol.set(checkedRef.current ? 1 : 0, false);
        onChangeRef.current(next);
      } else {
        spPos.set(checkedRef.current ? 1 : 0, false);
        spCol.set(checkedRef.current ? 1 : 0, false);
      }
    };

    const snapAll = () => {
      if (g) finishGesture(undefined);
      else spLift.set(0, true);
      spLift.snap();
      spPos.snap();
      spCol.snap();
    };

    const onPointerDown = (e: PointerEvent) => {
      if (!e.isPrimary || e.button !== 0 || disabledRef.current || btn.disabled) return;
      ignoreClick = false;
      const box = btn.getBoundingClientRect();
      g = {
        id: e.pointerId,
        startX: e.clientX,
        from: checkedRef.current ? 1 : 0,
        moved: false,
        box,
      };
      try {
        btn.setPointerCapture(e.pointerId);
      } catch {
        // ignore capture errors in synthetic environments
      }
      spLift.set(1, false);
    };

    const onPointerMove = (e: PointerEvent) => {
      if (!g || e.pointerId !== g.id) return;
      const dx = e.clientX - g.startX;
      if (!g.moved && Math.abs(dx) < 4) return;
      g.moved = true;
      const { pos, fill } = computeKitDragPosition(g.from, dx);
      spPos.set(pos, false);
      spCol.set(fill, false);
    };

    const onPointerUp = (e: PointerEvent) => {
      if (!g || e.pointerId !== g.id) return;
      ignoreClick = true;
      const { from, startX, moved, box } = g;
      const raw = from + (e.clientX - startX) / KIT_SWITCH_TRAVEL;
      // Only toggle on tap if release lands inside/near the switch (never misfires at (-50,-50))
      const inside =
        e.clientX >= box.left - 18 &&
        e.clientX <= box.right + 18 &&
        e.clientY >= box.top - 18 &&
        e.clientY <= box.bottom + 18;
      if (moved) finishGesture(raw > 0.5);
      else finishGesture(inside ? !checkedRef.current : undefined);
      scheduleResetIgnoreClick();
    };

    const onPointerCancel = (e: PointerEvent) => {
      if (!g || e.pointerId !== g.id) return;
      ignoreClick = true;
      finishGesture(undefined);
      scheduleResetIgnoreClick();
    };

    const onWindowBlur = () => {
      if (g) finishGesture(undefined);
    };

    // Supports keyboard Space/Enter, associated <label htmlFor>, and synthetic .click()
    const onNativeClick = (e: MouseEvent) => {
      if (ignoreClick) {
        ignoreClick = false;
        return;
      }
      if (disabledRef.current || btn.disabled) return;
      onClickRef.current?.(e as unknown as React.MouseEvent<HTMLButtonElement>);
      if (!e.defaultPrevented) {
        onChangeRef.current(!checkedRef.current);
      }
    };

    const onVisibilityChange = () => {
      if (document.hidden) snapAll();
    };

    const mqRM = typeof matchMedia === "function" ? matchMedia("(prefers-reduced-motion: reduce)") : null;
    const onRmChange = () => {
      if (mqRM?.matches) snapAll();
    };

    btn.addEventListener("pointerdown", onPointerDown);
    btn.addEventListener("click", onNativeClick);
    window.addEventListener("pointermove", onPointerMove);
    window.addEventListener("pointerup", onPointerUp);
    window.addEventListener("pointercancel", onPointerCancel);
    window.addEventListener("blur", onWindowBlur);
    document.addEventListener("visibilitychange", onVisibilityChange);
    mqRM?.addEventListener?.("change", onRmChange);

    springsRef.current = {
      pos: spPos,
      col: spCol,
      lift: spLift,
      cancelGesture: () => {
        if (g) finishGesture(undefined);
      },
    };
    mountedRef.current = true;

    return () => {
      mountedRef.current = false;
      springsRef.current = null;
      if (ignoreTimer !== null) clearTimeout(ignoreTimer);
      btn.removeEventListener("pointerdown", onPointerDown);
      btn.removeEventListener("click", onNativeClick);
      window.removeEventListener("pointermove", onPointerMove);
      window.removeEventListener("pointerup", onPointerUp);
      window.removeEventListener("pointercancel", onPointerCancel);
      window.removeEventListener("blur", onWindowBlur);
      document.removeEventListener("visibilitychange", onVisibilityChange);
      mqRM?.removeEventListener?.("change", onRmChange);
      spPos.dispose();
      spCol.dispose();
      spLift.dispose();
    };
  }, []);

  // Synchronize controlled `checked` changes (including external updates / save-failure rollback)
  useEffect(() => {
    const handles = springsRef.current;
    if (!handles || !mountedRef.current) return;
    const target = checked ? 1 : 0;
    handles.pos.set(target, false);
    handles.col.set(target, false);
  }, [checked]);

  // Cancel active drag if switch becomes disabled mid-gesture
  useEffect(() => {
    if (disabled) {
      springsRef.current?.cancelGesture();
    }
  }, [disabled]);

  return (
    <button
      ref={btnRef}
      type="button"
      role="switch"
      aria-checked={checked}
      disabled={disabled}
      data-kit-switch=""
      data-kit-style={styleVariant}
      className={cx("dh-kit-switch", className)}
      {...rest}
    >
      <span className="dh-kit-sw-track" aria-hidden="true">
        <span className="dh-kit-sw-fill" />
      </span>
      <span className="dh-kit-sw-thumb" aria-hidden="true">
        <span className="dh-kit-sw-lens" />
        <span className="dh-kit-sw-inset" />
        <span className="dh-kit-sw-face" />
        <span className="dh-kit-sw-caustic" />
        <span className="dh-kit-sw-rim" />
      </span>
    </button>
  );
}
