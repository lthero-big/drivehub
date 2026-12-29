import { useEffect, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { AlertTriangle, Check, Copy, Download, KeyRound, ShieldCheck, X } from "lucide-react";
import type { TotpVerifyBody } from "../lib/api";
import { cx } from "../lib/util";
import { OtpField, type OtpStatus } from "../ui/r5";
import { Button, Checkbox, IconButton, Input, toast } from "../ui/ui";

export type VerifyFactorMode = "totp" | "recovery";

/** Canonical plain-text representation shared by clipboard copy and .txt download. */
export function formatRecoveryCodesText(codes: readonly string[]): string {
  return codes.join("\n");
}

export async function copyRecoveryCodes(codes: readonly string[]): Promise<boolean> {
  const text = formatRecoveryCodesText(codes);
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // Fall through to legacy textarea copy when clipboard API is unavailable or denied.
  }
  try {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.setAttribute("readonly", "");
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.select();
    const ok = document.execCommand("copy");
    document.body.removeChild(ta);
    return ok;
  } catch {
    return false;
  }
}

export function downloadRecoveryCodes(codes: readonly string[], filename = "drivehub-recovery-codes.txt"): void {
  const blob = new Blob([formatRecoveryCodesText(codes)], { type: "text/plain;charset=utf-8" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  document.body.removeChild(a);
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export function buildTotpVerifyBody(mode: VerifyFactorMode, code: string, recoveryCode: string): TotpVerifyBody {
  return mode === "recovery" ? { recovery_code: recoveryCode.trim() } : { code };
}

export function isVerifyFactorReady(mode: VerifyFactorMode, code: string, recoveryCode: string): boolean {
  return mode === "recovery" ? recoveryCode.trim().length > 0 : code.length === 6;
}

const FOCUSABLE = 'a[href],button:not([disabled]),input:not([disabled]),select:not([disabled]),textarea:not([disabled]),[tabindex]:not([tabindex="-1"])';

export function RecoveryCodesModal({
  codes,
  reason,
  onClose,
}: {
  codes: string[] | null;
  reason: "enable" | "regenerate";
  onClose: () => void;
}) {
  const [saved, setSaved] = useState(false);
  const [copied, setCopied] = useState(false);
  const [needCheckHint, setNeedCheckHint] = useState(false);
  const dialogRef = useRef<HTMLDivElement>(null);
  const savedRef = useRef(saved);
  const onCloseRef = useRef(onClose);
  const titleId = useId();
  const descId = useId();

  savedRef.current = saved;
  onCloseRef.current = onClose;

  const open = !!codes && codes.length > 0;

  useEffect(() => {
    if (!open) return;
    setSaved(false);
    setCopied(false);
    setNeedCheckHint(false);
    const prev = document.activeElement as HTMLElement | null;
    const focusTimer = setTimeout(() => {
      dialogRef.current?.querySelector<HTMLElement>("[data-recovery-copy]")?.focus();
    }, 0);
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        if (savedRef.current) onCloseRef.current();
        else {
          setNeedCheckHint(true);
          dialogRef.current?.querySelector<HTMLInputElement>('input[type="checkbox"]')?.focus();
        }
        return;
      }
      if (e.key === "Tab" && dialogRef.current) {
        const items = Array.from(dialogRef.current.querySelectorAll<HTMLElement>(FOCUSABLE)).filter(
          (el) => el.offsetParent !== null || el.getAttribute("type") === "checkbox",
        );
        if (!items.length) return;
        const first = items[0];
        const last = items[items.length - 1];
        if (e.shiftKey && document.activeElement === first) {
          e.preventDefault();
          last.focus();
        } else if (!e.shiftKey && document.activeElement === last) {
          e.preventDefault();
          first.focus();
        }
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      clearTimeout(focusTimer);
      window.removeEventListener("keydown", onKeyDown, true);
      prev?.focus?.();
    };
  }, [open, codes]);

  if (!open || !codes) return null;

  const handleCopy = async () => {
    const ok = await copyRecoveryCodes(codes);
    if (ok) {
      setCopied(true);
      toast.ok(`已复制全部 ${codes.length} 个恢复码`);
      setTimeout(() => setCopied(false), 2000);
    } else {
      toast.err("复制失败，请使用下载功能或手动选择复制");
    }
  };

  const handleDownload = () => {
    downloadRecoveryCodes(codes);
    toast.ok("已下载恢复码文件");
  };

  return createPortal(
    <div className="fixed inset-0 z-50 flex items-end justify-center bg-black/30 p-0 backdrop-blur-[4px] backdrop-in sm:items-center sm:p-4">
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={descId}
        data-recovery-modal=""
        className="pop-in dh-glass-dialog flex max-h-[92dvh] w-full flex-col overflow-hidden rounded-t-[20px] sm:max-w-lg sm:rounded-[20px]"
      >
        <header className="flex items-center justify-between gap-2 border-b border-line-1/80 px-5 py-3.5">
          <h2 id={titleId} className="flex min-w-0 items-center gap-2 truncate text-sm font-semibold">
            <KeyRound className="size-4 shrink-0 text-accent" />
            <span>{reason === "enable" ? "两步验证已开启 · 保存恢复码" : "已生成新的恢复码"}</span>
          </h2>
          <IconButton
            label={saved ? "关闭" : "请先勾选我已保存"}
            disabled={!saved}
            onClick={onClose}
          >
            <X className="size-4" />
          </IconButton>
        </header>

        <div className="scroll-thin min-h-0 flex-1 space-y-4 overflow-auto p-4">
          <div id={descId} className="flex items-start gap-2.5 rounded-xl border border-warn/35 bg-warn/10 px-3 py-2.5 text-[13px] text-fg">
            <AlertTriangle className="mt-0.5 size-4 shrink-0 text-warn" aria-hidden />
            <div className="min-w-0 space-y-1">
              <p className="font-medium">恢复码仅显示这一次，关闭后无法再次查看。</p>
              <p className="text-xs text-muted">
                请立即复制或下载并存放在安全位置。每个恢复码仅可使用一次，可在验证器丢失时用于登录或关闭两步验证。
                {reason === "regenerate" ? "旧恢复码已立即全部作废。" : ""}
              </p>
            </div>
          </div>

          <div className="flex flex-wrap gap-2">
            <Button type="button" variant="outline" size="sm" onClick={handleCopy} data-recovery-copy="">
              {copied ? <Check className="size-4 text-ok" /> : <Copy className="size-4" />}
              {copied ? "已复制全部" : "复制全部"}
            </Button>
            <Button type="button" variant="outline" size="sm" onClick={handleDownload} data-recovery-download="">
              <Download className="size-4" />
              下载 txt
            </Button>
          </div>

          <ol
            aria-label="一次性恢复码列表"
            data-recovery-codes-list=""
            className="grid grid-cols-1 gap-2 sm:grid-cols-2"
          >
            {codes.map((c, idx) => (
              <li
                key={c}
                className="flex items-center gap-2.5 rounded-xl border border-line bg-hover/40 px-3 py-2"
              >
                <span aria-hidden className="w-5 shrink-0 text-right font-mono text-[11px] text-faint tabular-nums select-none">
                  {String(idx + 1).padStart(2, "0")}
                </span>
                <code data-recovery-code="" className="min-w-0 flex-1 font-mono text-[13px] font-medium tracking-wider select-all">
                  {c}
                </code>
              </li>
            ))}
          </ol>
        </div>

        <footer className="flex flex-col gap-2 border-t border-line-1/80 px-5 py-3.5 sm:flex-row sm:items-center sm:justify-between">
          <div className="min-w-0">
            <Checkbox
              checked={saved}
              onChange={(v) => {
                setSaved(v);
                if (v) setNeedCheckHint(false);
              }}
              className="px-1"
            >
              我已保存这些恢复码
            </Checkbox>
            {needCheckHint && !saved && (
              <p className="px-1 text-xs text-warn" role="alert">
                请先勾选「我已保存这些恢复码」后再关闭窗口
              </p>
            )}
          </div>
          <Button
            type="button"
            variant="primary"
            disabled={!saved}
            onClick={onClose}
            data-recovery-done=""
            className="w-full sm:w-auto"
          >
            完成
          </Button>
        </footer>
      </div>
    </div>,
    document.body,
  );
}

export function TotpSecondFactorField({
  mode,
  onModeChange,
  code,
  onCodeChange,
  recoveryCode,
  onRecoveryCodeChange,
  otpStatus,
  onCompleteTotp,
  label,
  disabled,
  autoFocus,
  recoveryHint,
}: {
  mode: VerifyFactorMode;
  onModeChange: (m: VerifyFactorMode) => void;
  code: string;
  onCodeChange: (v: string) => void;
  recoveryCode: string;
  onRecoveryCodeChange: (v: string) => void;
  otpStatus: OtpStatus;
  onCompleteTotp?: (v: string) => void;
  label: string;
  disabled?: boolean;
  autoFocus?: boolean;
  recoveryHint?: string;
}) {
  const recInputRef = useRef<HTMLInputElement>(null);

  const switchMode = (next: VerifyFactorMode) => {
    if (next === mode) return;
    onModeChange(next);
    if (next === "recovery") {
      setTimeout(() => recInputRef.current?.focus(), 0);
    }
  };

  return (
    <div className="space-y-2.5">
      <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label={`${label}验证方式`}>
        <button
          type="button"
          aria-pressed={mode === "totp"}
          disabled={disabled}
          onClick={() => switchMode("totp")}
          className={cx(
            "inline-flex h-7 items-center gap-1.5 rounded-lg border px-2.5 text-xs font-medium transition-colors",
            mode === "totp"
              ? "border-accent/40 bg-accent-soft text-accent"
              : "border-line bg-panel text-muted hover:bg-hover hover:text-fg",
          )}
        >
          <ShieldCheck className="size-3.5" />
          6 位验证码
        </button>
        <button
          type="button"
          aria-pressed={mode === "recovery"}
          disabled={disabled}
          onClick={() => switchMode("recovery")}
          className={cx(
            "inline-flex h-7 items-center gap-1.5 rounded-lg border px-2.5 text-xs font-medium transition-colors",
            mode === "recovery"
              ? "border-accent/40 bg-accent-soft text-accent"
              : "border-line bg-panel text-muted hover:bg-hover hover:text-fg",
          )}
        >
          <KeyRound className="size-3.5" />
          使用恢复码
        </button>
      </div>

      {mode === "totp" ? (
        <div className="max-w-full py-0.5 [&_.otp-cell]:h-10! [&_.otp-cell]:w-8! sm:[&_.otp-cell]:h-11! sm:[&_.otp-cell]:w-10! [&_.otp-grp]:gap-1! sm:[&_.otp-grp]:gap-1.5! [&_.otp-row]:gap-1.5! sm:[&_.otp-row]:gap-2!">
          <OtpField
            value={code}
            onChange={onCodeChange}
            onComplete={onCompleteTotp}
            status={otpStatus}
            label={`${label} 6 位验证码`}
            autoFocus={autoFocus}
          />
        </div>
      ) : (
        <div className="space-y-1">
          <Input
            ref={recInputRef}
            value={recoveryCode}
            onChange={(e) => onRecoveryCodeChange(e.target.value)}
            placeholder="XXXX-XXXX-XXXX-XXXX"
            autoComplete="one-time-code"
            autoCapitalize="characters"
            spellCheck={false}
            disabled={disabled}
            aria-label={`${label}恢复码`}
            className="max-w-xs font-mono tracking-wider uppercase"
          />
          <p className="text-xs text-faint">
            {recoveryHint ?? "输入一个未使用的 16 位恢复码，不区分大小写，忽略空格与连字符。"}
          </p>
        </div>
      )}
    </div>
  );
}
