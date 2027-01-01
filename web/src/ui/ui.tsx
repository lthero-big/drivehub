import { Children, createContext, forwardRef, isValidElement, useCallback, useContext, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type ButtonHTMLAttributes, type CSSProperties, type InputHTMLAttributes, type ReactElement, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { Check, ChevronDown, ChevronLeft, ChevronRight, Loader2, X } from "lucide-react";
import { cx } from "../lib/util";
import { SegmentedDrag } from "./motion";
import { LbDone, LbSpin, useMorph, type Phase } from "./morph";

type BtnProps = ButtonHTMLAttributes<HTMLButtonElement> & {
  variant?: "primary" | "ghost" | "outline" | "danger";
  size?: "sm" | "md";
  /** async state: pill shrinks to a circle with an arc (unified loading button) */
  loading?: boolean;
  /** driven phase (LoadingButton): idle | run | done | error */
  phase?: Phase;
  doneLabel?: string;
  errorLabel?: string;
  /** hover floods the button with a dot + inverted label (multistate button) */
  hoverFill?: boolean;
};
/** Key-like button: raised surface, lift on hover, press-down on :active, ring on focus.
 *  Buttons that pass `loading` / `phase` use the shared morph: shrink → arc → ✓ (motion-mp-loading-button). */
export const Button = forwardRef<HTMLButtonElement, BtnProps>(function Button({ variant = "outline", size = "md", loading, phase, doneLabel = "完成", errorLabel = "失败", hoverFill, className, children, disabled, ...rest }, ref) {
  const inner = useRef<HTMLButtonElement | null>(null);
  const ph: Phase = phase ?? (loading ? "run" : "idle");
  useMorph(inner, ph);
  const morph = loading !== undefined || phase !== undefined || hoverFill;
  return (
    <button
      ref={(el) => {
        inner.current = el;
        if (typeof ref === "function") ref(el);
        else if (ref) ref.current = el;
      }}
      disabled={disabled || loading || (phase !== undefined && phase !== "idle")}
      data-state={morph ? ph : undefined}
      aria-busy={ph === "run" || undefined}
      className={cx(
        "btn-key inline-flex items-center justify-center gap-1.5 rounded-xl font-medium whitespace-nowrap select-none disabled:opacity-50 disabled:pointer-events-none",
        size === "sm" ? "h-8 px-3 text-[13px]" : "h-10 px-4 text-sm",
        variant === "primary" && "btn-primary bg-accent text-accent-fg",
        variant === "outline" && "btn-outline border border-line bg-panel hover:bg-panel-2",
        variant === "ghost" && "btn-ghost hover:bg-hover",
        variant === "danger" && "btn-danger bg-danger text-white",
        morph && "lb",
        hoverFill && "ms",
        className,
      )}
      {...rest}
    >
      {morph ? (
        <>
          <span className={cx("lb-label", hoverFill && "ms-a")}>{children}</span>
          {hoverFill && <span className="ms-b" aria-hidden>{children}</span>}
          <LbSpin />
          <LbDone label={ph === "error" ? errorLabel : doneLabel} error={ph === "error"} />
        </>
      ) : (
        children
      )}
    </button>
  );
});

/** Control sizes (DEPTAI-485 r6 #2) — one scale for every input-like control:
 *  - "md" (h-10, 14px): form fields stacked under a <Field> label (dialogs, settings forms)
 *  - "sm" (h-8, 13px): controls placed *beside* text — page-header actions, filter bars, card headers, toolbars
 *  - "xs" (h-7, 12px): dense chrome such as the code-viewer header
 *  Labels next to an sm control use 13px text so label and control share one baseline. */
export type CtlSize = "xs" | "sm" | "md";
export const CTL_H: Record<CtlSize, string> = { xs: "h-7 rounded-lg px-2 text-xs", sm: "h-8 rounded-md px-2.5 text-[13px]", md: "h-10 rounded-xl px-3 text-sm" };

type FieldCtx = { labelId: string; registerNonLabelable: () => () => void };
const FieldContext = createContext<FieldCtx | null>(null);

function hasSelectChild(node: ReactNode): boolean {
  let found = false;
  Children.forEach(node, (child) => {
    if (found || !isValidElement(child)) return;
    if (child.type === Select) {
      found = true;
      return;
    }
    const props = child.props as { children?: ReactNode };
    if (props.children !== undefined && hasSelectChild(props.children)) {
      found = true;
    }
  });
  return found;
}

export function IconButton({ label, className, children, size = "md", ...rest }: ButtonHTMLAttributes<HTMLButtonElement> & { label: string; size?: CtlSize }) {
  return (
    <button aria-label={label} title={label} className={cx("btn-key btn-icon inline-flex shrink-0", size === "md" ? "size-9" : size === "sm" ? "size-8 [&>svg]:size-4" : "size-7 [&>svg]:size-3.5", "items-center justify-center rounded-xl text-muted hover:bg-hover hover:text-fg disabled:opacity-40", className)} {...rest}>
      {children}
    </button>
  );
}

export const Input = forwardRef<HTMLInputElement, InputHTMLAttributes<HTMLInputElement> & { ctl?: CtlSize }>(function Input({ className, ctl = "md", ...rest }, ref) {
  return <input ref={ref} className={cx("field-input w-full border border-line bg-panel outline-none", CTL_H[ctl], " placeholder:text-faint hover:border-faint/60 focus:border-accent", className)} {...rest} />;
});

type SelectProps = { value: string | undefined; required?: boolean; onChange: (e: { target: { value: string } }) => void; children: ReactNode; className?: string; "aria-label"?: string; "aria-labelledby"?: string; disabled?: boolean; size?: CtlSize };
/** Custom listbox. Keeps the native-select call shape: <Select value onChange={(e)=>e.target.value}><option value>…</option></Select>. */
export function Select({ value, onChange, children, className, disabled, size = "md", ...rest }: SelectProps) {
  const field = useContext(FieldContext);
  useLayoutEffect(() => field?.registerNonLabelable(), [field]);
  const opts = useMemo(() => {
    const out: { value: string; label: ReactNode }[] = [];
    Children.forEach(children, (c) => {
      if (isValidElement(c) && c.type === "option") {
        const p = (c as ReactElement<{ value?: string; children?: ReactNode }>).props;
        out.push({ value: p.value ?? String(p.children), label: p.children });
      }
    });
    return out;
  }, [children]);
  const [open, setOpen] = useState(false);
  const [hi, setHi] = useState(0);
  const box = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLUListElement>(null);
  const id = useId();
  const cur = opts.find((o) => o.value === (value ?? ""));
  const anchor = useMemo(() => (open && box.current ? { el: box.current } : null), [open]);
  const pos = usePopoverPos(open, anchor, list, { matchWidth: true });
  useEffect(() => {
    if (!open) return;
    const f = (e: MouseEvent) => !box.current?.contains(e.target as Node) && !list.current?.contains(e.target as Node) && setOpen(false);
    const onEsc = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      e.stopPropagation();
      setOpen(false);
      box.current?.querySelector("button")?.focus();
    };
    document.addEventListener("mousedown", f);
    window.addEventListener("keydown", onEsc, true);
    return () => {
      document.removeEventListener("mousedown", f);
      window.removeEventListener("keydown", onEsc, true);
    };
  }, [open]);
  const pick = (v: string) => {
    onChange({ target: { value: v } });
    setOpen(false);
    box.current?.querySelector("button")?.focus();
  };
  const onKey = (e: React.KeyboardEvent) => {
    if (e.key === "Escape") {
      if (!open) return;
      e.preventDefault();
      e.stopPropagation();
      setOpen(false);
      return;
    }
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (opts.length === 0) return;
      if (!open) {
        setHi(Math.max(0, opts.findIndex((o) => o.value === value)));
        return setOpen(true);
      }
      setHi((h) => (h + (e.key === "ArrowDown" ? 1 : opts.length - 1)) % opts.length);
    } else if ((e.key === "Enter" || e.key === " ") && open) {
      e.preventDefault();
      if (opts[hi]) pick(opts[hi].value);
    }
  };
  const ariaLabel = rest["aria-label"];
  const ariaLabelledBy = rest["aria-labelledby"] ?? (!ariaLabel ? field?.labelId : undefined);
  return (
    <div ref={box} className={cx("relative inline-block", className)} onKeyDown={onKey}>
      <button
        type="button"
        role="combobox"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={id}
        aria-label={ariaLabel}
        aria-labelledby={ariaLabelledBy}
        disabled={disabled}
        onClick={() => (setHi(Math.max(0, opts.findIndex((o) => o.value === value))), setOpen((o) => !o))}
        data-size={size}
        className={cx("btn-key field-input flex w-full items-center justify-between gap-2 border border-line bg-panel text-left hover:border-faint/60 disabled:opacity-50", CTL_H[size], size === "md" ? "min-w-28" : "min-w-20")}
      >
        <span className="truncate">{cur?.label ?? "请选择"}</span>
        <ChevronDown className={cx(size === "md" ? "size-4" : "size-3.5", "shrink-0 text-faint transition-transform duration-200", open && "rotate-180")} />
      </button>
      {open &&
        createPortal(
          <ul ref={list} id={id} role="listbox" style={pos} className="pop-in dh-glass-popover pop-surface scroll-thin relative z-[75] max-h-64 overflow-auto rounded-xl p-1">
            <span aria-hidden className="pop-hi" style={{ transform: `translateY(${hi * 40}px)` }} />
            {opts.map((o, i) => (
              <li
                key={o.value}
                role="option"
                aria-selected={o.value === value}
                onMouseEnter={() => setHi(i)}
                onMouseDown={(e) => (e.preventDefault(), pick(o.value))}
                className={cx("flex min-h-10 cursor-pointer items-center gap-2 rounded-lg px-2.5 text-sm whitespace-nowrap", "relative", o.value === value && "font-medium text-accent")}
              >
                <span className="flex-1">{o.label}</span>
                {o.value === value && <Check className="size-4" />}
              </li>
            ))}
          </ul>,
          document.body,
        )}
    </div>
  );
}

/** Custom checkbox: hidden native input for a11y, big (>=40px) hit area, animated tick. */
export function Checkbox({ checked, onChange, children, label, className, indeterminate, stopClick }: { checked: boolean; onChange: (v: boolean) => void; children?: ReactNode; label?: string; className?: string; indeterminate?: boolean; stopClick?: boolean }) {
  return (
    <label className={cx("check group inline-flex min-h-10 min-w-10 cursor-pointer items-center justify-center gap-2 rounded-xl select-none", children ? "px-2" : "", className)} onClick={stopClick ? (e) => e.stopPropagation() : undefined}>
      <input type="checkbox" className="peer sr-only" aria-label={label} checked={checked} onChange={(e) => onChange(e.target.checked)} />
      <span className="check-box flex size-5 shrink-0 items-center justify-center rounded-md border border-faint/70 bg-panel text-accent-fg transition-[background-color,border-color,transform] duration-150 group-hover:border-accent group-active:scale-95 peer-checked:border-accent peer-checked:bg-accent peer-focus-visible:ring-2 peer-focus-visible:ring-accent/50 peer-focus-visible:ring-offset-2 peer-focus-visible:ring-offset-panel">
        {checked ? <Check className="size-3.5 stroke-[3]" /> : indeterminate ? <span className="h-0.5 w-2.5 rounded bg-faint" /> : null}
      </span>
      {children && <span className="text-sm">{children}</span>}
    </label>
  );
}

/** Custom radio group. */
export function RadioGroup<T extends string>({ value, onChange, options, label }: { value: T; onChange: (v: T) => void; options: { value: T; label: ReactNode }[]; label: string }) {
  const name = useId();
  return (
    <div role="radiogroup" aria-label={label} className="flex flex-wrap gap-1">
      {options.map((o) => (
        <label key={o.value} className="group inline-flex min-h-10 cursor-pointer items-center gap-2 rounded-xl px-2 select-none">
          <input type="radio" name={name} className="peer sr-only" checked={o.value === value} onChange={() => onChange(o.value)} />
          <span className="flex size-5 items-center justify-center rounded-full border border-faint/70 bg-panel transition-[border-color,transform] duration-150 group-hover:border-accent group-active:scale-95 peer-checked:border-accent peer-focus-visible:ring-2 peer-focus-visible:ring-accent/50 peer-focus-visible:ring-offset-2 peer-focus-visible:ring-offset-panel [&>i]:scale-0 peer-checked:[&>i]:scale-100">
            <i className="size-2.5 rounded-full bg-accent transition-transform duration-150" />
          </span>
          <span className="text-sm">{o.label}</span>
        </label>
      ))}
    </div>
  );
}

/** Tabs: draggable segmented control (affectUI) — the pill stretches toward the target, drag across to switch. */
export function Tabs<T extends string>({ tabs, value, onChange, className }: { tabs: { id: T; label: ReactNode; icon?: ReactNode }[]; value: T; onChange: (v: T) => void; className?: string }) {
  return (
    <div className={cx("scroll-thin -mx-1 overflow-x-auto px-1 py-1", className)}>
      <SegmentedDrag<T> role="tablist" label="标签页" value={value} onChange={onChange} options={tabs.map((t) => ({ value: t.id, label: t.label, icon: t.icon }))} />
    </div>
  );
}

const PAGE_SIZES = [10, 20, 50, 100];
const sizeKey = (k: string) => `dh_pagesize_${k}`;
/** Client-side paging. `key` persists the chosen page size per list (localStorage). */
export function usePaged<T>(items: T[], size = 20, resetKey: unknown = "", key?: string) {
  const [page, setPage] = useState(1);
  const [sz, setSz] = useState(() => (key && Number(localStorage.getItem(sizeKey(key)))) || size);
  const pages = Math.max(1, Math.ceil(items.length / sz));
  useEffect(() => setPage(1), [resetKey, sz]);
  const p = Math.min(page, pages);
  const setSize = (n: number) => (setSz(n), key && localStorage.setItem(sizeKey(key), String(n)));
  const sizes = [...new Set([size, ...PAGE_SIZES])].sort((x, y) => x - y);
  return { page: p, pages, setPage, total: items.length, slice: items.slice((p - 1) * sz, p * sz), size: sz, setSize, sizes };
}

/** Page numbers with ellipsis: 1 … 4 5 [6] 7 8 … 20 */
export function pageList(page: number, pages: number): (number | "…")[] {
  if (pages <= 7) return Array.from({ length: pages }, (_, i) => i + 1);
  const out: (number | "…")[] = [1];
  const lo = Math.max(2, Math.min(page - 1, pages - 4));
  const hi = Math.min(pages - 1, Math.max(page + 1, 5));
  if (lo > 2) out.push("…");
  for (let i = lo; i <= hi; i++) out.push(i);
  if (hi < pages - 1) out.push("…");
  out.push(pages);
  return out;
}

/** Unified pagination (DEPTAI-485 r6 #8): range label · page size · numbered pages · jump to page.
 *  Works for client lists (usePaged) and server lists (pass total / size / setPage / setSize). */
export function Pager({
  page,
  pages,
  setPage,
  total,
  size,
  setSize,
  sizes = PAGE_SIZES,
  unit = "条",
  dragHoverKey,
  dragHoverSeq = 0,
  dragHoverDurationMs = 600,
}: {
  page: number;
  pages: number;
  setPage: (n: number) => void;
  total: number;
  size: number;
  setSize?: (n: number) => void;
  sizes?: number[];
  unit?: string;
  dragHoverKey?: string | null;
  dragHoverSeq?: number;
  dragHoverDurationMs?: number;
}) {
  const [jump, setJump] = useState("");
  const minSize = Math.min(...sizes);
  if (total <= 0) return null;
  if (total <= size && (!setSize || total <= minSize)) return <p className="px-1 pt-3 text-xs text-faint" data-pager="single">共 {total} {unit}</p>;
  const from = (page - 1) * size + 1;
  const to = Math.min(total, page * size);
  const go = (n: number) => setPage(Math.max(1, Math.min(pages, n)));
  const hoverBar = (key: string) =>
    dragHoverKey === key ? (
      <span
        key={`${key}-${dragHoverSeq}`}
        aria-hidden
        className="drop-dwell-bar"
        style={{ "--dwell-ms": `${dragHoverDurationMs}ms` } as CSSProperties}
      />
    ) : null;
  return (
    <nav aria-label="分页" data-pager className="ctl-sm flex flex-wrap items-center justify-between gap-x-4 gap-y-2 pt-3 text-[13px] text-muted">
      <span className="flex items-center gap-2">
        <span className="tabular-nums" data-pager-range>{from}–{to} / 共 {total} {unit}</span>
        {setSize && (
          <Select size="sm" value={String(size)} onChange={(e) => (setSize(Number(e.target.value)), setPage(1))} aria-label="每页条数">
            {[...new Set([...sizes, size])].sort((a, b) => a - b).map((n) => <option key={n} value={String(n)}>{n} {unit}/页</option>)}
          </Select>
        )}
      </span>
      {pages > 1 && (
        <span className="flex flex-wrap items-center gap-1">
          <IconButton
            size="sm"
            label="上一页"
            disabled={page <= 1}
            data-drag-page={page > 1 ? "prev" : undefined}
            data-drag-hover={dragHoverKey === "prev" ? "true" : undefined}
            className={cx("relative overflow-hidden", dragHoverKey === "prev" && "drop-pager-hover")}
            onClick={() => go(page - 1)}
          >
            <ChevronLeft className="size-4" />
            {hoverBar("prev")}
          </IconButton>
          {pageList(page, pages).map((n, i) =>
            n === "…" ? <span key={`e${i}`} className="w-6 text-center text-faint">…</span> : (
              <button
                key={n}
                type="button"
                aria-current={n === page ? "page" : undefined}
                aria-label={`第 ${n} 页`}
                data-drag-page={n !== page ? String(n) : undefined}
                data-drag-hover={dragHoverKey === String(n) ? "true" : undefined}
                onClick={() => go(n)}
                className={cx(
                  "btn-key relative h-8 min-w-8 overflow-hidden rounded-lg px-2 tabular-nums",
                  n === page ? "bg-accent font-semibold text-accent-fg" : "hover:bg-hover hover:text-fg",
                  dragHoverKey === String(n) && "drop-pager-hover",
                )}
              >
                {n}
                {hoverBar(String(n))}
              </button>
            ),
          )}
          <IconButton
            size="sm"
            label="下一页"
            disabled={page >= pages}
            data-drag-page={page < pages ? "next" : undefined}
            data-drag-hover={dragHoverKey === "next" ? "true" : undefined}
            className={cx("relative overflow-hidden", dragHoverKey === "next" && "drop-pager-hover")}
            onClick={() => go(page + 1)}
          >
            <ChevronRight className="size-4" />
            {hoverBar("next")}
          </IconButton>
          {pages > 5 && (
            <form className="ml-1 flex items-center gap-1" onSubmit={(e) => (e.preventDefault(), jump && go(Number(jump)), setJump(""))}>
              <span className="ctl-label">跳至</span>
              <Input ctl="sm" className="w-14 text-center tabular-nums" inputMode="numeric" aria-label="跳转页码" placeholder={String(page)} value={jump} onChange={(e) => setJump(e.target.value.replace(/\D/g, ""))} />
              <span className="ctl-label">页</span>
            </form>
          )}
        </span>
      )}
    </nav>
  );
}

export function PageHeader({ title, desc, actions }: { title: ReactNode; desc?: ReactNode; actions?: ReactNode }) {
  return (
    <div className="flex flex-wrap items-end gap-3 pb-3">
      <div className="min-w-[220px] max-w-full flex-1">
        <h1 className="text-[24px] leading-tight font-semibold tracking-tight sm:text-[28px]">{title}</h1>
        {desc && <p className="mt-1.5 text-sm text-muted">{desc}</p>}
      </div>
      {actions && <div className="ctl-sm flex flex-wrap items-center gap-2">{actions}</div>}
    </div>
  );
}

export function StatCard({ icon, label, value, hint, tone = "accent" }: { icon?: ReactNode; label: string; value: ReactNode; hint?: ReactNode; tone?: "accent" | "ok" | "warn" | "danger" }) {
  return (
    <div className="dh-st-panel card-lift p-4 sm:p-5">
      <div className="flex items-center justify-between gap-2 text-[13px] text-fg-3">
        <span>{label}</span>
        {icon && (
          <span className={cx("inline-flex size-4 shrink-0 items-center justify-center [&>svg]:size-4", tone === "danger" ? "text-danger" : tone === "warn" ? "text-warn" : tone === "ok" ? "text-ok" : "text-fg-4")}>
            {icon}
          </span>
        )}
      </div>
      <p className="mt-3 text-[28px] leading-none font-semibold tracking-tight text-fg tabular-nums sm:text-[32px]">{value}</p>
      {hint && <p className="mt-2 text-xs text-fg-4">{hint}</p>}
    </div>
  );
}

export function Field({ label, hint, children }: { label: string; hint?: ReactNode; children: ReactNode }) {
  const labelId = useId();
  const [nonLabelCount, setNonLabelCount] = useState(0);
  const registerNonLabelable = useCallback(() => {
    setNonLabelCount((c) => c + 1);
    return () => setNonLabelCount((c) => Math.max(0, c - 1));
  }, []);
  const ctx = useMemo(() => ({ labelId, registerNonLabelable }), [labelId, registerNonLabelable]);
  const nonLabel = hasSelectChild(children) || nonLabelCount > 0;
  const content = (
    <>
      <span id={labelId} className="block text-[13px] font-medium text-muted">{label}</span>
      {children}
      {hint && <span className="block text-xs text-faint">{hint}</span>}
    </>
  );
  return (
    <FieldContext.Provider value={ctx}>
      {nonLabel ? <div className="space-y-1.5">{content}</div> : <label className="block space-y-1.5">{content}</label>}
    </FieldContext.Provider>
  );
}

export function Switch({
  checked,
  onChange,
  label,
  hint,
  hideLabel,
  className,
}: {
  checked: boolean;
  onChange: (v: boolean) => void;
  label: string;
  hint?: ReactNode;
  hideLabel?: boolean;
  className?: string;
}) {
  const id = useId();
  const hintId = `${id}-hint`;
  const button = (
    <button
      id={hideLabel ? undefined : id}
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={hideLabel ? label : undefined}
      aria-describedby={!hideLabel && hint ? hintId : undefined}
      onClick={() => onChange(!checked)}
      className={cx("group inline-flex h-10 min-w-12 shrink-0 items-center justify-center rounded-xl", hideLabel && className)}
    >
      <span className={cx("relative inline-flex h-6 w-11 items-center rounded-full transition-colors duration-200 group-focus-visible:ring-2 group-focus-visible:ring-accent/50 group-focus-visible:ring-offset-2 group-focus-visible:ring-offset-panel", checked ? "bg-accent" : "bg-line-3")}>
        <span className={cx("inline-block size-5 rounded-full bg-white shadow-sm transition-transform duration-200 ease-[var(--ease-enter)]", checked ? "translate-x-[22px]" : "translate-x-0.5")} />
      </span>
    </button>
  );
  if (hideLabel) return button;
  return (
    <div className={cx("inline-flex max-w-full items-start gap-2", className)}>
      {button}
      <div className="min-w-0 py-2">
        <label htmlFor={id} className="block cursor-pointer text-[13px] leading-6 text-fg select-none">
          {label}
        </label>
        {hint && (
          <p id={hintId} className="mt-0.5 text-xs leading-relaxed text-faint">
            {hint}
          </p>
        )}
      </div>
    </div>
  );
}

export function Badge({ tone = "neutral", children }: { tone?: "neutral" | "accent" | "ok" | "danger" | "warn"; children: ReactNode }) {
  return (
    <span
      className={cx(
        "inline-flex items-center rounded-md px-1.5 py-0.5 text-[11px] font-medium",
        tone === "neutral" && "bg-hover text-muted",
        tone === "accent" && "bg-accent-soft text-accent",
        tone === "ok" && "bg-ok/12 text-ok",
        tone === "danger" && "bg-danger/12 text-danger",
        tone === "warn" && "bg-warn/15 text-warn",
      )}
    >
      {children}
    </span>
  );
}

export function Card({ title, actions, children, className }: { title?: ReactNode; actions?: ReactNode; children: ReactNode; className?: string }) {
  return (
    <section className={cx("rounded-2xl border border-line bg-panel shadow-card", className)}>
      {(title || actions) && (
        <header className="flex items-center justify-between gap-2 border-b border-line px-5 py-3.5">
          <h2 className="text-[15px] font-semibold tracking-tight">{title}</h2>
          <div className="ctl-sm flex items-center gap-2">{actions}</div>
        </header>
      )}
      <div className="p-5">{children}</div>
    </section>
  );
}

export function Spinner({ className }: { className?: string }) {
  return <Loader2 className={cx("size-5 animate-spin text-faint", className)} aria-label="加载中" />;
}

export function Empty({ icon, title, children }: { icon?: ReactNode; title: string; children?: ReactNode }) {
  return (
    <div className="flex flex-col items-center justify-center gap-2 px-6 py-16 text-center">
      {icon && <div className="text-faint">{icon}</div>}
      <p className="text-sm font-medium">{title}</p>
      {children && <div className="text-[13px] text-muted">{children}</div>}
    </div>
  );
}

const modalStack: symbol[] = [];

export function Modal({ open, onClose, title, children, footer, wide, dataAttr }: { open: boolean; onClose: () => void; title: ReactNode; children: ReactNode; footer?: ReactNode; wide?: boolean; dataAttr?: boolean }) {
  const ref = useRef<HTMLDivElement>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const [depth, setDepth] = useState(0);
  useEffect(() => {
    if (!open) return;
    const id = Symbol("modal");
    const myDepth = modalStack.length;
    modalStack.push(id);
    setDepth(myDepth);
    const prev = document.activeElement as HTMLElement | null;
    const f = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented) return;
      if (modalStack[modalStack.length - 1] !== id) return;
      e.preventDefault();
      e.stopPropagation();
      onCloseRef.current();
    };
    window.addEventListener("keydown", f);
    // Autofocus only when the dialog opens. Do not depend on onClose — callers often
    // pass an inline lambda, which would re-run this effect on every keystroke and
    // steal focus back to the first field (e.g. PikPak password → 名称).
    const t = setTimeout(() => {
      if (!ref.current || ref.current.contains(document.activeElement)) return;
      const target = ref.current.querySelector<HTMLElement>("input:not([type=checkbox]),textarea,[data-autofocus]");
      (target ?? ref.current).focus({ preventScroll: true });
    }, 0);
    return () => {
      const idx = modalStack.lastIndexOf(id);
      if (idx >= 0) modalStack.splice(idx, 1);
      window.removeEventListener("keydown", f);
      clearTimeout(t);
      prev?.focus?.();
    };
  }, [open]);
  if (!open) return null;
  return createPortal(
    <div
      style={{ zIndex: 50 + Math.min(depth, 15) }}
      className="fixed inset-0 flex items-end justify-center bg-black/30 p-0 backdrop-blur-[4px] backdrop-in sm:items-center sm:p-4"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) {
          e.stopPropagation();
          onClose();
        }
      }}
    >
      <div ref={ref} tabIndex={-1} role="dialog" aria-modal="true" data-ask-dialog={dataAttr ? "" : undefined} className={cx("pop-in dh-glass-dialog flex max-h-[92dvh] w-full flex-col overflow-hidden rounded-t-[20px] outline-none sm:rounded-[20px]", wide ? "sm:max-w-3xl" : "sm:max-w-md")}>
        <header className="flex items-center justify-between gap-2 border-b border-line-1/80 px-5 py-3.5">
          <h2 className="truncate text-base font-semibold tracking-tight">{title}</h2>
          <IconButton type="button" label="关闭" size="sm" onClick={onClose}>
            <X className="size-4" />
          </IconButton>
        </header>
        <div className="scroll-thin min-h-0 flex-1 overflow-auto p-5">{children}</div>
        {footer && <footer className="flex flex-wrap items-center justify-end gap-2 border-t border-line-1/80 px-5 py-3.5">{footer}</footer>}
      </div>
    </div>,
    document.body,
  );
}

// ---- toasts + prompt/confirm ----------------------------------------------

type Toast = { id: number; text: string; tone: "ok" | "danger" | "neutral" };
type UndoToast = { id: number; text: string; ms: number; onUndo: () => void; onCommit: () => void; from: DOMRect | null };
let pushToast: (t: Omit<Toast, "id">) => void = () => {};
let pushUndo: (t: Omit<UndoToast, "id" | "from">) => void = () => {};
const reduceMotion = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;
/** Rect of the confirm dialog that was just closed — the undo toast morphs out of it (dialog → toast). */
let lastDialog: { rect: DOMRect; t: number } | null = null;
export const toast = {
  ok: (text: string) => pushToast({ text, tone: "ok" }),
  err: (text: string) => pushToast({ text, tone: "danger" }),
  info: (text: string) => pushToast({ text, tone: "neutral" }),
  /** Toast with an 「撤销」 button and a draining progress bar; onCommit runs when the window elapses (hover pauses). */
  undo: (text: string, o: { onUndo: () => void; onCommit: () => void; ms?: number }) => pushUndo({ text, ms: o.ms ?? 5000, onUndo: o.onUndo, onCommit: o.onCommit }),
};

type Ask = { title: string; label?: string; value?: string; confirm?: string; danger?: boolean; input: boolean; resolve: (v: string | null) => void };
let pushAsk: (a: Ask) => void = () => {};
export const ask = (title: string, opts: { label?: string; value?: string; confirm?: string } = {}) =>
  new Promise<string | null>((resolve) => pushAsk({ title, ...opts, input: true, resolve }));
export const confirmDlg = (title: string, opts: { label?: string; confirm?: string; danger?: boolean } = {}) =>
  new Promise<boolean>((resolve) => pushAsk({ title, ...opts, input: false, resolve: (v) => resolve(v !== null) }));

function UndoToastView({ t, done }: { t: UndoToast; done: (undo: boolean) => void }) {
  const ref = useRef<HTMLDivElement>(null);
  const settled = useRef(false);
  const finish = (undo: boolean) => {
    if (settled.current) return;
    settled.current = true;
    if (undo) t.onUndo();
    else t.onCommit();
    const el = ref.current;
    if (el && !reduceMotion()) el.animate([{ opacity: 1, transform: "none" }, { opacity: 0, transform: "translateY(-10px) scale(.96)" }], { duration: 180, easing: "ease-in", fill: "forwards" }).onfinish = () => done(undo);
    else done(undo);
  };
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el || reduceMotion()) return;
    const to = el.getBoundingClientRect();
    const from = t.from ?? new DOMRect(to.left, to.top - 16, to.width, to.height);
    const dx = from.left + from.width / 2 - (to.left + to.width / 2);
    const dy = from.top + from.height / 2 - (to.top + to.height / 2);
    // FLIP: start at the dialog's box, glide + shrink into the top-center notice slot (520ms, ease-out-expo)
    el.animate(
      [
        { transform: `translate(${dx}px, ${dy}px) scale(${from.width / to.width}, ${from.height / to.height})`, borderRadius: "24px", opacity: t.from ? 1 : 0 },
        { transform: "none", borderRadius: "16px", opacity: 1 },
      ],
      { duration: t.from ? 520 : 260, easing: "cubic-bezier(0.22,1,0.36,1)" },
    );
    el.querySelector(".toast-body")?.animate([{ opacity: 0 }, { opacity: 0, offset: 0.45 }, { opacity: 1 }], { duration: t.from ? 520 : 200 });
  }, []); // eslint-disable-line react-hooks/exhaustive-deps
  return (
    <div ref={ref} role="status" data-testid="undo-toast" className="toast-undo pop-surface pointer-events-auto relative w-[340px] max-w-full overflow-hidden rounded-2xl">
      <div className="toast-body flex min-h-16 items-center gap-3 px-4 py-3">
        <span className="flex size-8 shrink-0 items-center justify-center rounded-full bg-ok/12 text-ok"><Check className="size-4 stroke-[2.5]" /></span>
        <span className="min-w-0 flex-1 truncate text-sm">{t.text}</span>
        <button onClick={() => finish(true)} className="btn-key h-8 shrink-0 rounded-lg px-3 text-[13px] font-semibold text-accent hover:bg-accent-soft">撤销</button>
        <button aria-label="立即提交" onClick={() => finish(false)} className="shrink-0 rounded-md p-1 text-faint hover:bg-hover hover:text-fg"><X className="size-3.5" /></button>
      </div>
      <i className="toast-bar absolute inset-x-0 bottom-0 h-[3px] origin-left bg-accent" style={{ animationDuration: `${t.ms}ms` }} onAnimationEnd={() => finish(false)} />
    </div>
  );
}

export function Overlays({ topSlot }: { topSlot?: ReactNode } = {}) {
  const [toasts, setToasts] = useState<Toast[]>([]);
  const [undos, setUndos] = useState<UndoToast[]>([]);
  const [a, setA] = useState<Ask | null>(null);
  const [v, setV] = useState("");
  useEffect(() => {
    let n = 0;
    pushToast = (t) => {
      const id = ++n;
      setToasts((x) => [...x.slice(-3), { ...t, id }]);
      setTimeout(() => setToasts((x) => x.filter((y) => y.id !== id)), 3500);
    };
    pushUndo = (t) => {
      const id = ++n;
      const from = lastDialog && performance.now() - lastDialog.t < 800 ? lastDialog.rect : null;
      lastDialog = null;
      setUndos((x) => [...x, { ...t, id, from }]);
    };
    pushAsk = (x) => {
      setV(x.value ?? "");
      setA(x);
    };
  }, []);
  const close = (val: string | null) => {
    const d = document.querySelector<HTMLElement>("[data-ask-dialog]");
    if (d && val !== null) lastDialog = { rect: d.getBoundingClientRect(), t: performance.now() };
    a?.resolve(val);
    setA(null);
  };
  return (
    <>
      <div
        aria-live="polite"
        data-testid="notice-stack"
        className="dh-notice-stack pointer-events-none fixed z-[70] flex flex-col items-center gap-2"
        style={{
          top: "var(--dh-overlay-top, 12px)",
          left: "var(--dh-overlay-center-x, 50%)",
          width: "var(--dh-overlay-max-w, calc(100vw - 1.5rem))",
          transform: "translateX(-50%)",
        }}
      >
        {toasts.map((t) => (
          <div
            key={t.id}
            data-testid="toast"
            className={cx("anim-in pop-surface pointer-events-auto max-w-full rounded-xl px-3 py-2 text-sm sm:max-w-md", t.tone === "danger" ? "text-danger" : t.tone === "ok" ? "text-ok" : "")}
          >
            {t.text}
          </div>
        ))}
        {undos.map((t) => (
          <UndoToastView key={t.id} t={t} done={() => setUndos((x) => x.filter((y) => y.id !== t.id))} />
        ))}
        {topSlot && (
          <div className="dh-queue-stack pointer-events-none flex w-full max-w-[340px] flex-col items-center gap-2">
            {topSlot}
          </div>
        )}
      </div>
      <Modal
        open={!!a}
        onClose={() => close(null)}
        title={a?.title ?? ""}
        dataAttr
        footer={
          <>
            <Button onClick={() => close(null)}>取消</Button>
            <Button data-autofocus variant={a?.danger ? "danger" : "primary"} onClick={() => close(a?.input ? v : "")}>
              {a?.confirm ?? "确定"}
            </Button>
          </>
        }
      >
        {a?.input ? (
          <form onSubmit={(e) => (e.preventDefault(), close(v))}>
            <Field label={a.label ?? ""}>
              <Input value={v} onChange={(e) => setV(e.target.value)} onFocus={(e) => e.target.select()} />
            </Field>
          </form>
        ) : (
          <p className="text-sm text-muted">{a?.label}</p>
        )}
      </Modal>
    </>
  );
}

/**
 * Two-step destructive button (Arc UI confirm-morph): the pill widens in place into 「取消 / 确认」,
 * faces cross-fade (old out 80ms, new in 240ms), Esc cancels, auto-disarms after 6s,
 * then shows a spinner while onConfirm runs and a tick when it resolves.
 */
export function ConfirmButton({ icon, label, confirmLabel = "确认删除", onConfirm, iconOnly, size = "md", className }: { icon: ReactNode; label: string; confirmLabel?: string; onConfirm: () => unknown | Promise<unknown>; iconOnly?: boolean; size?: "sm" | "md"; className?: string }) {
  const [st, setSt] = useState<"idle" | "armed" | "busy" | "done">("idle");
  const inner = useRef<HTMLSpanElement>(null);
  const [w, setW] = useState<number | undefined>(undefined);
  const box = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    const el = inner.current;
    if (!el) return;
    const m = () => setW(el.scrollWidth);
    m();
    const ro = new ResizeObserver(m);
    ro.observe(el);
    return () => ro.disconnect();
  }, [st]);
  useEffect(() => {
    if (st !== "armed") return;
    const k = (e: KeyboardEvent) => e.key === "Escape" && setSt("idle");
    const f = (e: MouseEvent) => !box.current?.contains(e.target as Node) && setSt("idle");
    const t = setTimeout(() => setSt("idle"), 6000);
    window.addEventListener("keydown", k);
    document.addEventListener("mousedown", f);
    setTimeout(() => box.current?.querySelector<HTMLElement>("[data-confirm]")?.focus(), 0);
    return () => (clearTimeout(t), window.removeEventListener("keydown", k), document.removeEventListener("mousedown", f));
  }, [st]);
  useEffect(() => {
    const el = inner.current;
    if (!el || reduceMotion()) return;
    Array.from(el.children).forEach((c, i) => (c as HTMLElement).animate([{ opacity: 0, filter: "blur(3px)", transform: "scale(.92)" }, { opacity: 1, filter: "blur(0)", transform: "none" }], { duration: 240, delay: 80 + i * 40, easing: "cubic-bezier(0.22,1,0.36,1)", fill: "backwards" }));
  }, [st]);
  const go = async () => {
    setSt("busy");
    try {
      await onConfirm();
      setSt("done");
      setTimeout(() => setSt("idle"), 1100);
    } catch {
      setSt("idle");
    }
  };
  const h = size === "sm" ? "h-8 text-[13px]" : "h-10 text-sm";
  return (
    <span ref={box} data-state={st} className={cx("confirm-morph inline-flex shrink-0 overflow-hidden rounded-full align-middle", st === "armed" ? "bg-danger/10 ring-1 ring-danger/30" : st === "idle" ? "" : "bg-hover", className)} style={{ width: w }} onClick={(e) => e.stopPropagation()}>
      <span ref={inner} className="inline-flex shrink-0 items-center gap-1 whitespace-nowrap">
        {st === "idle" && (
          <button type="button" aria-label={label} title={label} onClick={() => setSt("armed")} className={cx("btn-key inline-flex items-center justify-center gap-1.5 rounded-full font-medium text-danger hover:bg-danger/10 [&>svg]:size-4", h, iconOnly ? (size === "sm" ? "w-8" : "w-9") : "px-3.5")}>
            {icon}
            {!iconOnly && <span>{label}</span>}
          </button>
        )}
        {st === "armed" && (
          <>
            <button type="button" onClick={() => setSt("idle")} className={cx("rounded-full px-3 font-medium text-muted hover:bg-hover hover:text-fg", h)}>取消</button>
            <button type="button" data-confirm onClick={go} className={cx("btn-key inline-flex items-center gap-1.5 rounded-full bg-danger px-3.5 font-semibold text-white [&>svg]:size-4", h)}>
              {icon}
              {confirmLabel}
            </button>
          </>
        )}
        {st === "busy" && (
          <span className={cx("inline-flex items-center gap-1.5 px-3.5 text-muted", h)}>
            <Loader2 className="size-4 animate-spin" /> 处理中
          </span>
        )}
        {st === "done" && (
          <span className={cx("inline-flex items-center gap-1.5 px-3.5 font-medium text-ok", h)}>
            <span className="tick-pop flex size-5 items-center justify-center rounded-full bg-ok text-white"><Check className="size-3 stroke-[3]" /></span> 完成
          </span>
        )}
      </span>
    </span>
  );
}

type Anchor = { el: HTMLElement } | { x: number; y: number };
/**
 * Position a portaled popover next to an anchor element (or a point) and keep it inside the viewport:
 * flips to the other side when there is not enough room, shifts horizontally, and caps the height.
 */
export function usePopoverPos(
  open: boolean,
  anchor: Anchor | null,
  pop: React.RefObject<HTMLElement | null>,
  opts: { side?: "top" | "bottom" | "left" | "right"; align?: "left" | "right"; gap?: number; matchWidth?: boolean } = {},
) {
  const [st, setSt] = useState<React.CSSProperties>({ position: "fixed", top: -9999, left: -9999, visibility: "hidden" });
  const { side = "bottom", align = "left", gap = 6, matchWidth } = opts;
  useLayoutEffect(() => {
    if (!open || !anchor) return;
    const place = () => {
      const el = pop.current;
      if (!el) return;
      const M = 8;
      const vw = window.innerWidth, vh = window.innerHeight;
      const r = "el" in anchor ? anchor.el.getBoundingClientRect() : { left: anchor.x, right: anchor.x, top: anchor.y, bottom: anchor.y, width: 0, height: 0 };
      const prevMaxHeight = el.style.maxHeight;
      const prevScrollTop = el.scrollTop;
      el.style.maxHeight = "";
      const w = Math.max(el.offsetWidth, matchWidth ? r.width : 0);
      const borderY = el.offsetHeight - el.clientHeight;
      const h = Math.max(el.offsetHeight, el.scrollHeight + borderY);
      el.style.maxHeight = prevMaxHeight;
      el.scrollTop = prevScrollTop;
      if (side === "right" || side === "left") {
        const rightRoom = vw - r.right - gap - M;
        const leftRoom = r.left - gap - M;
        let hs: "left" | "right" = side;
        if (hs === "right" && w > rightRoom && leftRoom > rightRoom) hs = "left";
        else if (hs === "left" && w > leftRoom && rightRoom > leftRoom) hs = "right";
        let left = hs === "right" ? r.right + gap : r.left - gap - w;
        left = Math.max(M, Math.min(left, vw - M - w));
        const maxH = Math.max(0, vh - 2 * M);
        const height = Math.min(h, maxH);
        const top = Math.max(M, Math.min(r.top, vh - M - height));
        setSt({
          position: "fixed",
          top,
          left,
          minWidth: matchWidth ? r.width : undefined,
          maxHeight: h > maxH ? maxH : undefined,
          transformOrigin: `${hs === "right" ? "left" : "right"} top`,
        });
        return;
      }
      const below = vh - r.bottom - gap - M, above = r.top - gap - M;
      let s = side;
      if (s === "bottom" && h > below && above > below) s = "top";
      else if (s === "top" && h > above && below > above) s = "bottom";
      let room = s === "bottom" ? below : above;
      let height = Math.min(h, room);
      let top = s === "bottom" ? r.bottom + gap : r.top - gap - height;
      if (h > room && h <= vh - 2 * M) {
        // fits on neither side: keep the whole menu visible and let it overlap the anchor
        room = vh - 2 * M;
        height = h;
        top = s === "bottom" ? vh - M - h : M;
      }
      top = Math.max(M, Math.min(top, vh - M - height));
      let left = "el" in anchor ? (align === "right" ? r.right - w : r.left) : r.left;
      if (!("el" in anchor) && left + w > vw - M) left = r.left - w; // context menu: open to the left of the pointer
      left = Math.max(M, Math.min(left, vw - M - w));
      setSt({ position: "fixed", top, left, minWidth: matchWidth ? r.width : undefined, maxHeight: room < h ? room : undefined, transformOrigin: `${align === "right" ? "right" : "left"} ${s === "bottom" ? "top" : "bottom"}` });
    };
    place();
    const ro = new ResizeObserver(place);
    if (pop.current) ro.observe(pop.current);
    if ("el" in anchor) ro.observe(anchor.el);
    const onScroll = (e: Event) => {
      if (e.target === pop.current) return;
      place();
    };
    window.addEventListener("resize", place);
    window.addEventListener("scroll", onScroll, true);
    return () => {
      ro.disconnect();
      window.removeEventListener("resize", place);
      window.removeEventListener("scroll", onScroll, true);
    };
  }, [open, anchor, side, align, gap, matchWidth, pop]);
  return st;
}

/** Arrow-key navigation between menuitems inside a menu element. */
function menuKeys(e: React.KeyboardEvent<HTMLElement>) {
  if (e.key !== "ArrowDown" && e.key !== "ArrowUp" && e.key !== "Home" && e.key !== "End") return;
  e.preventDefault();
  const items = Array.from(e.currentTarget.querySelectorAll<HTMLElement>("[role=menuitem]:not([disabled])"));
  if (items.length === 0) return;
  const i = items.indexOf(document.activeElement as HTMLElement);
  const n = e.key === "Home" ? 0 : e.key === "End" ? items.length - 1 : e.key === "ArrowDown" ? (i + 1) % items.length : (i - 1 + items.length) % items.length;
  items[n]?.focus();
}

/** Anchored dropdown menu, portaled to <body> so it is never clipped by scroll containers; opaque surface. */
export function Menu({
  trigger,
  children,
  align = "right",
  side = "bottom",
  gap,
  matchWidth,
  className,
  menuClassName,
  label,
  open: controlledOpen,
  onOpenChange,
}: {
  trigger: (open: () => void, state: { open: boolean; menuId: string }) => ReactNode;
  children: (close: () => void) => ReactNode;
  align?: "left" | "right";
  side?: "top" | "bottom" | "left" | "right";
  gap?: number;
  matchWidth?: boolean;
  className?: string;
  menuClassName?: string;
  label?: string;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
}) {
  const [innerOpen, setInnerOpen] = useState(false);
  const open = controlledOpen ?? innerOpen;
  const setOpen = useCallback(
    (next: boolean) => {
      if (controlledOpen === undefined) setInnerOpen(next);
      onOpenChange?.(next);
    },
    [controlledOpen, onOpenChange],
  );
  const menuId = useId();
  const ref = useRef<HTMLDivElement>(null);
  const pop = useRef<HTMLDivElement>(null);
  const anchor = useMemo(() => (open && ref.current ? { el: (ref.current.firstElementChild as HTMLElement) ?? ref.current } : null), [open]);
  const style = usePopoverPos(open, anchor, pop, { side, align, gap, matchWidth });
  const ready = open && style.visibility !== "hidden";
  useEffect(() => {
    if (!ready) return;
    const target =
      pop.current?.querySelector<HTMLElement>('[role="menuitem"][aria-current="page"]:not([disabled])') ??
      pop.current?.querySelector<HTMLElement>('[role="menuitem"]:not([disabled])');
    target?.focus({ preventScroll: true });
  }, [ready]);
  useEffect(() => {
    if (!open) return;
    const f = (e: MouseEvent) => !ref.current?.contains(e.target as Node) && !pop.current?.contains(e.target as Node) && setOpen(false);
    const k = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      e.stopPropagation();
      setOpen(false);
      (ref.current?.querySelector("button") as HTMLElement | null)?.focus();
    };
    document.addEventListener("mousedown", f);
    window.addEventListener("keydown", k, true);
    return () => {
      document.removeEventListener("mousedown", f);
      window.removeEventListener("keydown", k, true);
    };
  }, [open, setOpen]);
  return (
    <div ref={ref} className={className ?? "relative"}>
      {trigger(() => setOpen(!open), { open, menuId })}
      {open &&
        createPortal(
          <div
            ref={pop}
            id={menuId}
            role="menu"
            aria-label={label}
            style={style}
            onKeyDown={menuKeys}
            onClick={(e) => e.stopPropagation()}
            onContextMenu={(e) => e.preventDefault()}
            className={cx("pop-in dh-glass-popover pop-surface scroll-thin z-[75] min-w-48 overflow-auto rounded-2xl p-1.5", menuClassName)}
          >
            {children(() => setOpen(false))}
          </div>,
          document.body,
        )}
    </div>
  );
}

/** Context menu at a pointer position (right click / long press). Same opaque surface + viewport collision. */
export function ContextMenu({ at, onClose, children, label }: { at: { x: number; y: number } | null; onClose: () => void; children: (close: () => void) => ReactNode; label?: string }) {
  const pop = useRef<HTMLDivElement>(null);
  const style = usePopoverPos(!!at, at, pop, { gap: 2 });
  useEffect(() => {
    if (!at) return;
    const f = (e: MouseEvent) => !pop.current?.contains(e.target as Node) && onClose();
    const k = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    document.addEventListener("mousedown", f);
    window.addEventListener("keydown", k);
    window.addEventListener("blur", onClose);
    setTimeout(() => pop.current?.querySelector<HTMLElement>("[role=menuitem]")?.focus({ preventScroll: true }), 0);
    return () => {
      document.removeEventListener("mousedown", f);
      window.removeEventListener("keydown", k);
      window.removeEventListener("blur", onClose);
    };
  }, [at, onClose]);
  if (!at) return null;
  return createPortal(
    <div ref={pop} role="menu" aria-label={label} style={style} onKeyDown={menuKeys} onContextMenu={(e) => e.preventDefault()} className="pop-in dh-glass-popover pop-surface scroll-thin z-[75] min-w-56 overflow-auto rounded-2xl p-1.5">
      {children(onClose)}
    </div>,
    document.body,
  );
}

export function MenuSep() {
  return <div role="separator" className="mx-2 my-1 h-px bg-line" />;
}

export function MenuItem({
  icon,
  children,
  onClick,
  danger,
  kbd,
  disabled,
  active,
}: {
  icon?: ReactNode;
  children: ReactNode;
  onClick: () => void;
  danger?: boolean;
  kbd?: string;
  disabled?: boolean;
  active?: boolean;
}) {
  return (
    <button
      type="button"
      role="menuitem"
      aria-current={active ? "page" : undefined}
      data-active={active ? "" : undefined}
      disabled={disabled}
      onClick={onClick}
      className={cx(
        "flex min-h-9 w-full items-center gap-2 rounded-xl px-2.5 py-1.5 text-left text-[13px] whitespace-nowrap outline-none transition-colors duration-150 active:scale-[0.98] disabled:pointer-events-none disabled:opacity-40",
        danger
          ? "text-danger hover:bg-danger/10 focus-visible:bg-danger/10"
          : active
            ? "bg-accent-soft font-medium text-accent shadow-[inset_0_0_0_1px_color-mix(in_oklab,var(--accent)_18%,transparent)] hover:bg-accent-soft focus-visible:bg-accent-soft focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-accent/45"
            : "hover:bg-hover focus-visible:bg-hover",
      )}
    >
      <span className={cx("shrink-0 [&>svg]:size-4", danger ? "text-danger" : active ? "text-accent" : "text-muted")}>{icon}</span>
      <span className="flex-1">{children}</span>
      {kbd && <kbd className="pl-4 font-sans text-[11px] text-faint">{kbd}</kbd>}
    </button>
  );
}

export function Progress({ value, tone = "accent" }: { value: number; tone?: "accent" | "ok" | "danger" }) {
  const ratio = Math.max(0, Math.min(1, value));
  return (
    <div className="h-1.5 w-full overflow-hidden rounded-full bg-hover">
      <div
        className={cx("h-full w-full origin-left rounded-full transition-transform duration-300 ease-[var(--ease-enter)]", tone === "accent" ? "bg-accent" : tone === "ok" ? "bg-ok" : "bg-danger")}
        style={{ transform: `scaleX(${ratio})` }}
      />
    </div>
  );
}
