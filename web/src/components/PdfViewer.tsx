// In-browser PDF reader backed by pdfjs-dist (lazy chunk, works with direct/proxy mounts & mobile).
import { useCallback, useEffect, useRef, useState } from "react";
import type { PDFDocumentProxy, RenderTask } from "pdfjs-dist";
import {
  ChevronLeft,
  ChevronRight,
  Download,
  ExternalLink,
  Maximize2,
  RotateCw,
  ZoomIn,
  ZoomOut,
} from "lucide-react";
import { fileUrl, type FsItem } from "../lib/api";
import { openPdfDocument, type OpenedPdf } from "../lib/pdf";
import { cx, fmtSize } from "../lib/util";
import { Button, IconButton } from "../ui/ui";
import { SkPreview } from "../ui/r6";
import { FileIcon } from "./FileIcon";

type PageMetrics = { width: number; height: number };

function PdfPageCanvas({
  doc,
  pageNumber,
  scale,
  rotation,
  fallbackMetrics,
  scrollRoot,
  onBecomeVisible,
}: {
  doc: PDFDocumentProxy;
  pageNumber: number;
  scale: number;
  rotation: number;
  fallbackMetrics: PageMetrics;
  scrollRoot: HTMLDivElement | null;
  onBecomeVisible: (pageNumber: number, ratio: number) => void;
}) {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const [near, setNear] = useState(pageNumber <= 2);
  const [size, setSize] = useState<PageMetrics>(fallbackMetrics);
  const [rendered, setRendered] = useState(false);

  // Track proximity to viewport so long PDFs only render nearby pages.
  useEffect(() => {
    const el = hostRef.current;
    if (!el) return;
    const io = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          if (entry.isIntersecting) {
            setNear(true);
          }
        }
      },
      { root: scrollRoot, rootMargin: "700px 0px" },
    );
    io.observe(el);
    return () => io.disconnect();
  }, [scrollRoot]);

  // Track active page indicator while scrolling.
  useEffect(() => {
    const el = hostRef.current;
    if (!el) return;
    const io = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          onBecomeVisible(pageNumber, entry.isIntersecting ? entry.intersectionRatio : 0);
        }
      },
      { root: scrollRoot, threshold: [0, 0.25, 0.5, 0.75, 1] },
    );
    io.observe(el);
    return () => io.disconnect();
  }, [pageNumber, scrollRoot, onBecomeVisible]);

  useEffect(() => {
    if (!near) return;
    let cancelled = false;
    let renderTask: RenderTask | null = null;

    (async () => {
      try {
        const page = await doc.getPage(pageNumber);
        if (cancelled) {
          page.cleanup();
          return;
        }
        const cssViewport = page.getViewport({ scale, rotation });
        const cssW = Math.max(1, Math.round(cssViewport.width));
        const cssH = Math.max(1, Math.round(cssViewport.height));
        setSize({ width: cssW, height: cssH });

        const canvas = canvasRef.current;
        if (!canvas) {
          page.cleanup();
          return;
        }
        const dpr = Math.min(window.devicePixelRatio || 1, 2.5);
        const renderViewport = page.getViewport({ scale: scale * dpr, rotation });
        canvas.width = Math.max(1, Math.round(renderViewport.width));
        canvas.height = Math.max(1, Math.round(renderViewport.height));
        const ctx = canvas.getContext("2d");
        if (!ctx) {
          page.cleanup();
          return;
        }
        ctx.fillStyle = "#ffffff";
        ctx.fillRect(0, 0, canvas.width, canvas.height);

        renderTask = page.render({ canvas, canvasContext: ctx, viewport: renderViewport });
        await renderTask.promise;
        if (!cancelled) setRendered(true);
        page.cleanup();
      } catch (err) {
        if (cancelled) return;
        const name = (err as { name?: string })?.name;
        if (name !== "RenderingCancelledException") {
          setRendered(false);
        }
      }
    })();

    return () => {
      cancelled = true;
      if (renderTask) {
        try {
          renderTask.cancel();
        } catch {
          // ignore cancel error
        }
      }
    };
  }, [doc, pageNumber, scale, rotation, near]);

  const rotated = rotation % 180 !== 0;
  const estW = Math.round((rotated ? fallbackMetrics.height : fallbackMetrics.width) * scale);
  const estH = Math.round((rotated ? fallbackMetrics.width : fallbackMetrics.height) * scale);
  const w = rendered ? size.width : estW;
  const h = rendered ? size.height : estH;

  return (
    <div
      ref={hostRef}
      data-pdf-page={pageNumber}
      className="relative mx-auto overflow-hidden rounded-lg border border-line bg-white shadow-card"
      style={{ width: w, height: h }}
    >
      <canvas
        ref={canvasRef}
        className="block size-full"
        style={{ width: w, height: h }}
      />
      {!rendered && (
        <div className="absolute inset-0 flex items-center justify-center bg-surface-2/60 text-xs text-muted tabular-nums">
          第 {pageNumber} 页
        </div>
      )}
    </div>
  );
}

export default function PdfViewer({ item, pdfUrl }: { item: FsItem; pdfUrl?: string }) {
  const [doc, setDoc] = useState<PDFDocumentProxy | null>(null);
  const [numPages, setNumPages] = useState(0);
  const [pageMetrics, setPageMetrics] = useState<PageMetrics>({ width: 595, height: 842 });
  const [loading, setLoading] = useState(true);
  const [err, setErr] = useState<string | null>(null);

  const [currentPage, setCurrentPage] = useState(1);
  const [pageInput, setPageInput] = useState("1");
  const [fitMode, setFitMode] = useState(true);
  const [manualScale, setManualScale] = useState(1);
  const [containerWidth, setContainerWidth] = useState(800);
  const [rotation, setRotation] = useState(0);

  const scrollRef = useRef<HTMLDivElement | null>(null);
  const [scrollEl, setScrollEl] = useState<HTMLDivElement | null>(null);
  const ratiosRef = useRef<Map<number, number>>(new Map());

  const setScrollNode = useCallback((el: HTMLDivElement | null) => {
    scrollRef.current = el;
    setScrollEl(el);
  }, []);

  // Measure viewport width so "fit width" adapts cleanly across desktop/mobile & sidebar collapse.
  useEffect(() => {
    const el = scrollEl;
    if (!el) return;
    const measure = () => setContainerWidth(Math.max(260, el.clientWidth - 32));
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [scrollEl]);

  useEffect(() => {
    let alive = true;
    let loaded: OpenedPdf | null = null;
    setLoading(true);
    setErr(null);
    setDoc(null);
    setNumPages(0);
    setCurrentPage(1);
    setPageInput("1");
    setRotation(0);
    setFitMode(true);
    ratiosRef.current.clear();

    openPdfDocument(item.path, { url: pdfUrl })
      .then(async (opened) => {
        loaded = opened;
        const first = await opened.doc.getPage(1);
        const vp = first.getViewport({ scale: 1 });
        first.cleanup();
        if (!alive) {
          await opened.destroy();
          return;
        }
        setPageMetrics({ width: vp.width, height: vp.height });
        setNumPages(opened.doc.numPages);
        setDoc(opened.doc);
        setLoading(false);
      })
      .catch((e: unknown) => {
        if (!alive) return;
        const msg = e instanceof Error ? e.message : String(e);
        setErr(msg || "PDF 加载失败");
        setLoading(false);
      });

    return () => {
      alive = false;
      if (loaded) {
        void loaded.destroy().catch(() => {});
      }
    };
  }, [item.path, pdfUrl]);

  const baseWidth = rotation % 180 !== 0 ? pageMetrics.height : pageMetrics.width;
  // Allow scaling down to 20% so wide 16:9 landscape slides fit mobile viewports without clipping.
  const fitScale = Math.max(0.2, Math.min(2.2, containerWidth / Math.max(baseWidth, 1)));
  const effectiveScale = fitMode ? fitScale : manualScale;

  const zoomBy = useCallback(
    (factor: number) => {
      const next = Math.max(0.2, Math.min(3.5, +(effectiveScale * factor).toFixed(2)));
      setFitMode(false);
      setManualScale(next);
    },
    [effectiveScale],
  );

  const scrollToPage = useCallback(
    (target: number) => {
      if (!numPages) return;
      const clamped = Math.max(1, Math.min(numPages, Math.floor(target)));
      setCurrentPage(clamped);
      setPageInput(String(clamped));
      const el = scrollRef.current?.querySelector<HTMLElement>(`[data-pdf-page="${clamped}"]`);
      el?.scrollIntoView({ behavior: "smooth", block: "start" });
    },
    [numPages],
  );

  const onBecomeVisible = useCallback((pageNum: number, ratio: number) => {
    const map = ratiosRef.current;
    if (ratio > 0) map.set(pageNum, ratio);
    else map.delete(pageNum);
    let bestPage = 0;
    let bestRatio = -1;
    for (const [p, r] of map.entries()) {
      if (r > bestRatio || (r === bestRatio && p < bestPage)) {
        bestRatio = r;
        bestPage = p;
      }
    }
    if (bestPage > 0) {
      setCurrentPage(bestPage);
      setPageInput(String(bestPage));
    }
  }, []);

  useEffect(() => {
    if (!doc) return;
    const onKey = (e: KeyboardEvent) => {
      if ((e.target as HTMLElement)?.closest("input,textarea,select")) return;
      if (e.key === "ArrowLeft" || e.key === "PageUp") {
        e.preventDefault();
        scrollToPage(currentPage - 1);
      } else if (e.key === "ArrowRight" || e.key === "PageDown") {
        e.preventDefault();
        scrollToPage(currentPage + 1);
      } else if (e.key === "+" || e.key === "=") {
        e.preventDefault();
        zoomBy(1.2);
      } else if (e.key === "-") {
        e.preventDefault();
        zoomBy(1 / 1.2);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [doc, currentPage, scrollToPage, zoomBy]);

  if (loading) {
    return <SkPreview kind="page" />;
  }

  if (err || !doc) {
    return (
      <div className="flex flex-col items-center gap-3 py-16 text-center">
        <FileIcon name={item.name} isDir={false} className="size-14" />
        <p className="text-sm font-medium">{item.name}</p>
        <p className="max-w-md text-[13px] text-muted">无法在线渲染此 PDF：{err ?? "文件可能已加密或损坏"}</p>
        <div className="flex flex-wrap items-center justify-center gap-2">
          <a href={pdfUrl ?? fileUrl(item.path, { proxy: true })} target="_blank" rel="noopener noreferrer">
            <Button variant="outline">
              <ExternalLink className="size-4" /> 新窗口打开
            </Button>
          </a>
          <a href={fileUrl(item.path, { download: true })} download={item.name}>
            <Button variant="primary">
              <Download className="size-4" /> 下载（{fmtSize(item.size)}）
            </Button>
          </a>
        </div>
      </div>
    );
  }

  return (
    <div className="flex h-full flex-col overflow-hidden rounded-2xl border border-line-1 bg-surface-0" data-pdf-viewer="">
      {/* Liquid-glass reader toolbar */}
      <div className="dh-glass-bar sticky top-0 z-10 flex flex-wrap items-center justify-between gap-2 border-b border-line-1 px-3 py-2">
        <div className="flex items-center gap-1">
          <IconButton
            size="sm"
            label="上一页"
            disabled={currentPage <= 1}
            onClick={() => scrollToPage(currentPage - 1)}
          >
            <ChevronLeft className="size-4" />
          </IconButton>
          <form
            onSubmit={(e) => {
              e.preventDefault();
              const n = Number(pageInput);
              if (Number.isFinite(n) && n >= 1) scrollToPage(n);
              else setPageInput(String(currentPage));
            }}
            className="flex items-center gap-1.5 text-[13px] tabular-nums"
          >
            <input
              aria-label="当前页码"
              value={pageInput}
              onChange={(e) => setPageInput(e.target.value.replace(/[^\d]/g, ""))}
              onBlur={() => {
                const n = Number(pageInput);
                if (Number.isFinite(n) && n >= 1 && n !== currentPage) scrollToPage(n);
                else setPageInput(String(currentPage));
              }}
              className="h-7 w-12 rounded-lg border border-line bg-surface-0 px-1.5 text-center font-mono text-xs text-fg focus:border-accent focus:outline-none"
            />
            <span className="text-xs text-muted">/ {numPages}</span>
          </form>
          <IconButton
            size="sm"
            label="下一页"
            disabled={currentPage >= numPages}
            onClick={() => scrollToPage(currentPage + 1)}
          >
            <ChevronRight className="size-4" />
          </IconButton>
        </div>

        <div className="flex items-center gap-1">
          <IconButton size="sm" label="缩小" disabled={effectiveScale <= 0.22} onClick={() => zoomBy(1 / 1.2)}>
            <ZoomOut className="size-4" />
          </IconButton>
          <span className="w-12 text-center font-mono text-xs text-muted tabular-nums">
            {Math.round(effectiveScale * 100)}%
          </span>
          <IconButton size="sm" label="放大" disabled={effectiveScale >= 3.4} onClick={() => zoomBy(1.2)}>
            <ZoomIn className="size-4" />
          </IconButton>
          <Button
            size="sm"
            variant={fitMode ? "outline" : "ghost"}
            onClick={() => setFitMode(true)}
            title="适应宽度"
            className={cx(fitMode && "border-accent/40 text-accent")}
          >
            <Maximize2 className="size-3.5" />
            <span className="hidden sm:inline">适应宽度</span>
          </Button>
          <IconButton size="sm" label="顺时针旋转 90°" onClick={() => setRotation((r) => (r + 90) % 360)}>
            <RotateCw className="size-4" />
          </IconButton>
          <a
            href={pdfUrl ?? fileUrl(item.path, { proxy: true })}
            target="_blank"
            rel="noopener noreferrer"
            className="inline-flex size-8 items-center justify-center rounded-xl text-fg-3 transition-colors hover:bg-hover hover:text-fg"
            title="新窗口打开"
            aria-label="新窗口打开"
          >
            <ExternalLink className="size-4" />
          </a>
          <a
            href={fileUrl(item.path, { download: true })}
            download={item.name}
            className="inline-flex size-8 items-center justify-center rounded-xl text-fg-3 transition-colors hover:bg-hover hover:text-fg"
            title="下载"
            aria-label="下载"
          >
            <Download className="size-4" />
          </a>
        </div>
      </div>

      {/* Scrollable multi-page canvas container */}
      <div ref={setScrollNode} className="scroll-thin min-h-0 flex-1 overflow-auto p-4">
        <div className="flex flex-col items-center gap-4">
          {Array.from({ length: numPages }, (_, idx) => (
            <PdfPageCanvas
              key={`${item.path}:${idx + 1}`}
              doc={doc}
              pageNumber={idx + 1}
              scale={effectiveScale}
              rotation={rotation}
              fallbackMetrics={pageMetrics}
              scrollRoot={scrollEl}
              onBecomeVisible={onBecomeVisible}
            />
          ))}
        </div>
      </div>
    </div>
  );
}
