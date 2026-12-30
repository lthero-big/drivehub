// Server-converted Office (`.pptx` / `.ppt` / `.doc`) preview wrapper.
// Triggers conversion via `/api/fs/preview/pdf?prepare=true` with AbortController cancellation,
// maps structured server error codes cleanly, and reuses `PdfViewer` for Range-based reading.
import { lazy, Suspense, useEffect, useState } from "react";
import { AlertTriangle, Clock, Download, Lock, RotateCw, ServerOff } from "lucide-react";
import { fileUrl, previewPdfUrl, rawFetch, type FsItem } from "../lib/api";
import { ext, fmtSize } from "../lib/util";
import { Button, Spinner } from "../ui/ui";
import { SkPreview } from "../ui/r6";
import { FileIcon } from "./FileIcon";

const PdfViewer = lazy(() => import("./PdfViewer"));

type PreviewErrKind = "unavailable" | "too_large" | "encrypted" | "timeout" | "busy" | "failed";

interface OfficePdfError {
  kind: PreviewErrKind;
  title: string;
  detail: string;
  canRetry: boolean;
}

function classifyError(
  status: number,
  body: { code?: string; error_code?: string; error?: string },
): OfficePdfError {
  const code = body.code ?? body.error_code ?? "";
  const msg = body.error ?? "";

  if (code === "preview_converter_unavailable" || status === 503) {
    return {
      kind: "unavailable",
      title: "服务器未启用此格式的预览",
      detail: "服务端未安装或未启用 LibreOffice 文档转换组件，请下载原文件后在本地打开。",
      canRetry: false,
    };
  }
  if (code === "preview_file_too_large" || status === 413) {
    return {
      kind: "too_large",
      title: "文件过大，无法在线预览",
      detail: msg || "该文件超过服务端在线转换大小上限，请下载后查看。",
      canRetry: false,
    };
  }
  if (code === "preview_encrypted") {
    return {
      kind: "encrypted",
      title: "加密文档无法在线预览",
      detail: msg || "此文档受密码保护，请下载后输入密码打开。",
      canRetry: false,
    };
  }
  if (code === "preview_timeout" || status === 504) {
    return {
      kind: "timeout",
      title: "文档转换超时",
      detail: msg || "文档较复杂或页数较多，转换超出时限。您可以重试或直接下载查看。",
      canRetry: true,
    };
  }
  if (code === "preview_busy" || status === 429) {
    return {
      kind: "busy",
      title: "转换队列繁忙",
      detail: msg || "当前同时转换的文档较多，请稍后重试。",
      canRetry: true,
    };
  }
  if (code === "preview_invalid_format") {
    return {
      kind: "failed",
      title: "文件格式异常或已损坏",
      detail: msg || "文件内容与扩展名不符或已损坏，无法转换为 PDF。",
      canRetry: false,
    };
  }
  return {
    kind: "failed",
    title: "文档转换失败",
    detail: msg || `服务端返回状态 ${status}，请稍后重试或下载原文件。`,
    canRetry: true,
  };
}

export default function OfficePdfView({ item }: { item: FsItem }) {
  const [state, setState] = useState<"converting" | "ready" | "error">("converting");
  const [err, setErr] = useState<OfficePdfError | null>(null);
  const [retryTick, setRetryTick] = useState(0);

  useEffect(() => {
    let alive = true;
    const ac = new AbortController();
    setState("converting");
    setErr(null);

    (async () => {
      try {
        const resp = await rawFetch(previewPdfUrl(item.path, { prepare: true }), {
          signal: ac.signal,
        });
        if (!alive) return;
        if (!resp.ok) {
          const body = (await resp.json().catch(() => ({}))) as {
            code?: string;
            error_code?: string;
            error?: string;
          };
          setErr(classifyError(resp.status, body));
          setState("error");
          return;
        }
        setState("ready");
      } catch (e) {
        if (!alive || ac.signal.aborted) return;
        const msg = e instanceof Error ? e.message : String(e);
        setErr({
          kind: "failed",
          title: "文档转换失败",
          detail: msg || "网络连接中断，请重试或下载原文件。",
          canRetry: true,
        });
        setState("error");
      }
    })();

    return () => {
      alive = false;
      ac.abort();
    };
  }, [item.path, retryTick]);

  const e = ext(item.name);
  const formatLabel = e === "doc" ? "Word 文档" : e === "odt" ? "ODT 文档" : "演示文稿";

  if (state === "converting") {
    return (
      <div
        className="flex h-full flex-col items-center justify-center gap-4 rounded-2xl border border-line-1 bg-surface-0 px-4 py-16 text-center"
        role="status"
        aria-live="polite"
        data-office-converting=""
      >
        <div className="relative flex size-16 items-center justify-center rounded-2xl border border-line-1 bg-surface-1 shadow-card">
          <FileIcon name={item.name} isDir={false} className="size-9" />
        </div>
        <div className="space-y-1.5">
          <div className="flex items-center justify-center gap-2 text-sm font-medium text-fg">
            <Spinner className="size-4 text-accent" />
            <span>正在转换{formatLabel}为 PDF…</span>
          </div>
          <p className="max-w-sm text-[13px] text-muted">
            首次预览需要服务端转换并缓存，关闭此标签将立即取消等待。
          </p>
        </div>
        <a href={fileUrl(item.path, { download: true })} download={item.name}>
          <Button variant="outline" size="sm">
            <Download className="size-3.5" /> 直接下载（{fmtSize(item.size)}）
          </Button>
        </a>
      </div>
    );
  }

  if (state === "error" && err) {
    const Icon =
      err.kind === "unavailable"
        ? ServerOff
        : err.kind === "encrypted"
          ? Lock
          : err.kind === "timeout"
            ? Clock
            : AlertTriangle;
    return (
      <div
        className="flex h-full flex-col items-center justify-center gap-3 rounded-2xl border border-line-1 bg-surface-0 px-4 py-16 text-center"
        data-office-error={err.kind}
      >
        <div className="flex size-14 items-center justify-center rounded-2xl border border-line-1 bg-surface-1 shadow-card">
          <Icon className="size-6 text-warn" />
        </div>
        <div className="space-y-1">
          <p className="text-sm font-semibold text-fg">{err.title}</p>
          <p className="max-w-md text-[13px] text-muted">{err.detail}</p>
        </div>
        <div className="flex flex-wrap items-center justify-center gap-2 pt-1">
          {err.canRetry && (
            <Button variant="outline" onClick={() => setRetryTick((t) => t + 1)}>
              <RotateCw className="size-4" /> 重试
            </Button>
          )}
          <a href={fileUrl(item.path, { download: true })} download={item.name}>
            <Button variant="primary">
              <Download className="size-4" /> 下载原文件（{fmtSize(item.size)}）
            </Button>
          </a>
        </div>
      </div>
    );
  }

  return (
    <Suspense fallback={<SkPreview kind="page" />}>
      <PdfViewer item={item} pdfUrl={previewPdfUrl(item.path)} />
    </Suspense>
  );
}
