// Lazy-loaded in-browser Excel (`.xlsx` / `.xls`) viewer with Web Worker parsing,
// sheet switcher, merged cells, formatted dates/numbers, safe links, freeze panes, and 2D virtual scrolling.
import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent as RKeyboardEvent } from "react";
import { AlertTriangle, Download, Lock, PanelTop, RotateCw, Table2 } from "lucide-react";
import { fileUrl, rawFetch, type FsItem } from "../lib/api";
import {
  colLabel,
  EXCEL_MAX_CELLS,
  EXCEL_MAX_COLS,
  EXCEL_MAX_FILE_BYTES,
  EXCEL_MAX_ROWS,
  visibleOffscreenMerges,
  type ParsedSheet,
  type ParsedWorkbook,
  type SheetCell,
  type SheetMerge,
  type SheetWorkerRequest,
  type SheetWorkerResponse,
} from "../lib/sheetLimits";
import { cx, fmtSize } from "../lib/util";
import { Button } from "../ui/ui";
import { SkTable } from "../ui/r6";
import { FileIcon } from "./FileIcon";

const ROW_HEIGHT = 30;
const HEADER_HEIGHT = 28;
const ROW_GUTTER_WIDTH = 50;
const OVERSCAN_ROWS = 10;
const OVERSCAN_COLS = 4;

type SheetLayout = {
  colOffsets: number[];
  totalWidth: number;
  totalHeight: number;
  cellMap: Array<Map<number, SheetCell>>;
  mergeByOrigin: Map<string, SheetMerge>;
  coveredCells: Set<string>;
};

function buildSheetLayout(sheet: ParsedSheet): SheetLayout {
  const colOffsets = new Array<number>(sheet.cols + 1);
  colOffsets[0] = 0;
  for (let c = 0; c < sheet.cols; c++) {
    colOffsets[c + 1] = colOffsets[c] + (sheet.colWidths[c] ?? 108);
  }
  const totalWidth = colOffsets[sheet.cols];
  const totalHeight = sheet.rows * ROW_HEIGHT;

  const cellMap = sheet.cells.map((row) => {
    const m = new Map<number, SheetCell>();
    for (const [c, cell] of row) m.set(c, cell);
    return m;
  });

  const mergeByOrigin = new Map<string, SheetMerge>();
  const coveredCells = new Set<string>();
  for (const m of sheet.merges) {
    mergeByOrigin.set(`${m.r}:${m.c}`, m);
    for (let rr = m.r; rr < m.r + m.rs; rr++) {
      for (let cc = m.c; cc < m.c + m.cs; cc++) {
        if (rr === m.r && cc === m.c) continue;
        coveredCells.add(`${rr}:${cc}`);
      }
    }
  }

  return { colOffsets, totalWidth, totalHeight, cellMap, mergeByOrigin, coveredCells };
}

function findColAt(offsets: number[], x: number): number {
  let lo = 0;
  let hi = offsets.length - 2;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (offsets[mid + 1] <= x) lo = mid + 1;
    else hi = mid;
  }
  return Math.max(0, Math.min(offsets.length - 2, lo));
}

function ErrorPanel({
  item,
  title,
  detail,
  canRetry,
  onRetry,
  icon = "warn",
}: {
  item: FsItem;
  title: string;
  detail: string;
  canRetry?: boolean;
  onRetry?: () => void;
  icon?: "warn" | "lock";
}) {
  return (
    <div className="flex h-full flex-col items-center justify-center gap-3 px-4 py-14 text-center" data-sheet-error="">
      <div className="flex size-14 items-center justify-center rounded-2xl border border-line-1 bg-surface-1 text-muted shadow-card">
        {icon === "lock" ? <Lock className="size-6 text-warn" /> : <AlertTriangle className="size-6 text-warn" />}
      </div>
      <div className="space-y-1">
        <p className="text-sm font-semibold text-fg">{title}</p>
        <p className="max-w-md text-[13px] text-muted">{detail}</p>
      </div>
      <div className="flex flex-wrap items-center justify-center gap-2 pt-1">
        {canRetry && onRetry && (
          <Button variant="outline" onClick={onRetry}>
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

export default function SpreadsheetViewer({ item }: { item: FsItem }) {
  const [wb, setWb] = useState<ParsedWorkbook | null>(null);
  const [activeSheet, setActiveSheet] = useState(0);
  const [loading, setLoading] = useState(true);
  const [err, setErr] = useState<{ title: string; detail: string; canRetry: boolean; icon?: "warn" | "lock" } | null>(null);
  const [reloadTick, setReloadTick] = useState(0);
  const [freezeFirstOverride, setFreezeFirstOverride] = useState<boolean | null>(null);
  const [focusCell, setFocusCell] = useState<{ r: number; c: number } | null>(null);

  const scrollRef = useRef<HTMLDivElement | null>(null);
  const [viewport, setViewport] = useState({ width: 900, height: 560 });
  const [scrollPos, setScrollPos] = useState({ top: 0, left: 0 });

  useEffect(() => {
    setWb(null);
    setActiveSheet(0);
    setFreezeFirstOverride(null);
    setFocusCell(null);
    setScrollPos({ top: 0, left: 0 });

    if (item.size > EXCEL_MAX_FILE_BYTES) {
      setLoading(false);
      setErr({
        title: "表格文件过大，无法在线预览",
        detail: `当前文件 ${fmtSize(item.size)}，超出浏览器在线预览上限（${fmtSize(EXCEL_MAX_FILE_BYTES)}）。请下载后在本地打开。`,
        canRetry: false,
      });
      return;
    }

    let alive = true;
    const ac = new AbortController();
    let worker: Worker | null = null;
    setLoading(true);
    setErr(null);

    (async () => {
      try {
        const resp = await rawFetch(fileUrl(item.path, { proxy: true }), { signal: ac.signal });
        if (!resp.ok) {
          throw new Error(`HTTP ${resp.status}`);
        }
        const buf = await resp.arrayBuffer();
        if (!alive) return;
        if (buf.byteLength > EXCEL_MAX_FILE_BYTES) {
          setErr({
            title: "表格文件过大，无法在线预览",
            detail: `文件体积超出浏览器在线预览上限（${fmtSize(EXCEL_MAX_FILE_BYTES)}），请下载后查看。`,
            canRetry: false,
          });
          setLoading(false);
          return;
        }

        worker = new Worker(new URL("../lib/sheetWorker.ts", import.meta.url), { type: "module" });
        const w = worker;
        await new Promise<void>((resolve, reject) => {
          w.onmessage = (ev: MessageEvent<SheetWorkerResponse>) => {
            if (!alive) return resolve();
            const res = ev.data;
            if (res.type === "ok") {
              setWb(res.workbook);
              setActiveSheet(0);
              setLoading(false);
              resolve();
            } else {
              setErr({
                title: res.code === "encrypted" ? "表格已加密" : "无法解析表格",
                detail: res.message,
                canRetry: res.code !== "encrypted",
                icon: res.code === "encrypted" ? "lock" : "warn",
              });
              setLoading(false);
              resolve();
            }
          };
          w.onerror = (e) => {
            reject(new Error(e.message || "表格解析工作线程异常"));
          };
          const req: SheetWorkerRequest = {
            type: "parse",
            buffer: buf,
            filename: item.name,
            maxCells: EXCEL_MAX_CELLS,
            maxRows: EXCEL_MAX_ROWS,
            maxCols: EXCEL_MAX_COLS,
          };
          w.postMessage(req, [buf]);
        });
      } catch (e) {
        if (!alive || ac.signal.aborted) return;
        const msg = e instanceof Error ? e.message : String(e);
        setErr({
          title: "表格加载失败",
          detail: msg || "网络或解析错误，请重试或下载原文件。",
          canRetry: true,
        });
        setLoading(false);
      } finally {
        if (worker) {
          worker.terminate();
          worker = null;
        }
      }
    })();

    return () => {
      alive = false;
      ac.abort();
      if (worker) {
        worker.terminate();
        worker = null;
      }
    };
  }, [item.path, item.name, item.size, reloadTick]);

  const sheet = wb?.sheets[activeSheet] ?? null;

  useEffect(() => {
    setFreezeFirstOverride(null);
    setFocusCell(null);
    if (scrollRef.current) {
      scrollRef.current.scrollTop = 0;
      scrollRef.current.scrollLeft = 0;
    }
    setScrollPos({ top: 0, left: 0 });
  }, [activeSheet]);

  const layout = useMemo(() => (sheet && !sheet.tooLarge ? buildSheetLayout(sheet) : null), [sheet]);

  // Measure scroll viewport for accurate 2D virtualization.
  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const measure = () => setViewport({ width: el.clientWidth, height: el.clientHeight });
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [sheet, loading]);

  const effectiveFrozenRows = useMemo(() => {
    if (!sheet) return 0;
    if (freezeFirstOverride === true) return Math.max(1, sheet.frozenRows);
    if (freezeFirstOverride === false) return 0;
    return sheet.frozenRows;
  }, [sheet, freezeFirstOverride]);

  const effectiveFrozenCols = useMemo(() => {
    if (!sheet) return 0;
    return sheet.frozenCols;
  }, [sheet]);

  const onScroll = useCallback(() => {
    const el = scrollRef.current;
    if (!el) return;
    setScrollPos({ top: el.scrollTop, left: el.scrollLeft });
  }, []);

  const ensureCellVisible = useCallback(
    (r: number, c: number) => {
      const el = scrollRef.current;
      if (!el || !layout) return;
      const frozenH = HEADER_HEIGHT + effectiveFrozenRows * ROW_HEIGHT;
      const frozenW = ROW_GUTTER_WIDTH + layout.colOffsets[effectiveFrozenCols];
      if (r >= effectiveFrozenRows) {
        const topY = r * ROW_HEIGHT;
        const botY = topY + ROW_HEIGHT;
        if (topY < el.scrollTop + effectiveFrozenRows * ROW_HEIGHT) {
          el.scrollTop = Math.max(0, topY - effectiveFrozenRows * ROW_HEIGHT);
        } else if (botY + HEADER_HEIGHT > el.scrollTop + el.clientHeight) {
          el.scrollTop = Math.max(0, botY + HEADER_HEIGHT - el.clientHeight);
        }
      }
      if (c >= effectiveFrozenCols) {
        const leftX = layout.colOffsets[c];
        const rightX = layout.colOffsets[c + 1];
        if (leftX < el.scrollLeft + (frozenW - ROW_GUTTER_WIDTH)) {
          el.scrollLeft = Math.max(0, leftX - (frozenW - ROW_GUTTER_WIDTH));
        } else if (rightX + ROW_GUTTER_WIDTH > el.scrollLeft + el.clientWidth) {
          el.scrollLeft = Math.max(0, rightX + ROW_GUTTER_WIDTH - el.clientWidth);
        }
      }
      void frozenH;
    },
    [layout, effectiveFrozenRows, effectiveFrozenCols],
  );

  const onGridKeyDown = useCallback(
    (e: RKeyboardEvent<HTMLDivElement>) => {
      if (!sheet || sheet.rows === 0 || sheet.cols === 0) return;
      const cur = focusCell ?? { r: 0, c: 0 };
      let nr = cur.r;
      let nc = cur.c;
      if (e.key === "ArrowDown") nr = Math.min(sheet.rows - 1, cur.r + 1);
      else if (e.key === "ArrowUp") nr = Math.max(0, cur.r - 1);
      else if (e.key === "ArrowRight") nc = Math.min(sheet.cols - 1, cur.c + 1);
      else if (e.key === "ArrowLeft") nc = Math.max(0, cur.c - 1);
      else if (e.key === "PageDown") nr = Math.min(sheet.rows - 1, cur.r + 15);
      else if (e.key === "PageUp") nr = Math.max(0, cur.r - 15);
      else if (e.key === "Home") nc = 0;
      else if (e.key === "End") nc = sheet.cols - 1;
      else return;

      e.preventDefault();
      setFocusCell({ r: nr, c: nc });
      ensureCellVisible(nr, nc);
    },
    [sheet, focusCell, ensureCellVisible],
  );

  if (loading) {
    return (
      <div className="flex h-full flex-col gap-3 p-2" data-sheet-loading="">
        <div className="flex items-center gap-2 text-xs text-muted">
          <FileIcon name={item.name} isDir={false} className="size-4" />
          <span>正在解析表格工作簿…</span>
        </div>
        <SkTable cols={[1, 3, 2, 2, 2]} rows={10} label="正在解析表格" />
      </div>
    );
  }

  if (err || !wb || !sheet) {
    return (
      <ErrorPanel
        item={item}
        title={err?.title ?? "表格加载失败"}
        detail={err?.detail ?? "请重试或下载原文件查看。"}
        canRetry={err?.canRetry ?? true}
        onRetry={() => setReloadTick((t) => t + 1)}
        icon={err?.icon}
      />
    );
  }

  const frozenColsWidth = layout ? layout.colOffsets[effectiveFrozenCols] : 0;
  const frozenRowsHeight = effectiveFrozenRows * ROW_HEIGHT;

  // Compute visible non-frozen row and column ranges for virtualization.
  const bodyStartRow = Math.max(
    effectiveFrozenRows,
    Math.floor(scrollPos.top / ROW_HEIGHT) - OVERSCAN_ROWS,
  );
  const bodyEndRow = Math.min(
    sheet.rows - 1,
    Math.ceil((scrollPos.top + viewport.height) / ROW_HEIGHT) + OVERSCAN_ROWS,
  );
  const bodyStartCol = layout
    ? Math.max(effectiveFrozenCols, findColAt(layout.colOffsets, scrollPos.left) - OVERSCAN_COLS)
    : 0;
  const bodyEndCol = layout
    ? Math.min(sheet.cols - 1, findColAt(layout.colOffsets, scrollPos.left + viewport.width) + OVERSCAN_COLS)
    : -1;

  // Helper to render a single cell (or merged block) at exact coordinates.
  const renderCell = (r: number, c: number, zone: "corner" | "top" | "left" | "body") => {
    if (!layout) return null;
    const key = `${r}:${c}`;
    if (layout.coveredCells.has(key)) return null;
    const merge = layout.mergeByOrigin.get(key);
    const rs = merge?.rs ?? 1;
    const cs = merge?.cs ?? 1;
    const width = layout.colOffsets[c + cs] - layout.colOffsets[c];
    if (width <= 0) return null;
    const height = rs * ROW_HEIGHT;
    const cell = layout.cellMap[r]?.get(c);
    const focused = focusCell?.r === r && focusCell?.c === c;
    const isHeaderRow = r < effectiveFrozenRows;

    const left = zone === "corner" || zone === "left"
      ? ROW_GUTTER_WIDTH + layout.colOffsets[c]
      : ROW_GUTTER_WIDTH + layout.colOffsets[c];
    const top = HEADER_HEIGHT + r * ROW_HEIGHT;

    return (
      <div
        key={`${zone}:${key}`}
        role="gridcell"
        aria-rowindex={r + 1}
        aria-colindex={c + 1}
        data-cell={`${r}:${c}`}
        data-merge={merge ? `${rs}x${cs}` : undefined}
        onClick={() => setFocusCell({ r, c })}
        title={cell?.v}
        className={cx(
          "absolute flex items-center overflow-hidden border-r border-b border-line-1 px-2 text-[13px] leading-tight select-text",
          isHeaderRow ? "bg-surface-2 font-medium text-fg" : "bg-surface-1 text-fg",
          cell?.num && "justify-end font-mono tabular-nums",
          focused && "z-10 ring-2 ring-inset ring-accent",
        )}
        style={{
          left,
          top,
          width,
          height,
        }}
      >
        {cell?.link ? (
          <a
            href={cell.link}
            target="_blank"
            rel="noopener noreferrer"
            className="truncate text-accent underline decoration-accent/50 underline-offset-2 hover:decoration-accent"
            onClick={(e) => e.stopPropagation()}
          >
            {cell.v}
          </a>
        ) : (
          <span className="truncate whitespace-pre">{cell?.v ?? ""}</span>
        )}
      </div>
    );
  };

  // Collect merge origins outside each virtualized viewport window whose span intersects the window
  // (covers horizontal wide merges, vertical tall merges, and 2D diagonal merges across body, frozen rows, and frozen cols).
  const spanningBodyMerges =
    layout && !sheet.tooLarge
      ? visibleOffscreenMerges(
          sheet.merges,
          effectiveFrozenRows,
          sheet.rows - 1,
          effectiveFrozenCols,
          sheet.cols - 1,
          bodyStartRow,
          bodyEndRow,
          bodyStartCol,
          bodyEndCol,
        )
      : [];
  const spanningTopMerges =
    layout && !sheet.tooLarge && effectiveFrozenRows > 0
      ? visibleOffscreenMerges(
          sheet.merges,
          0,
          effectiveFrozenRows - 1,
          effectiveFrozenCols,
          sheet.cols - 1,
          0,
          effectiveFrozenRows - 1,
          bodyStartCol,
          bodyEndCol,
        )
      : [];
  const spanningLeftMerges =
    layout && !sheet.tooLarge && effectiveFrozenCols > 0
      ? visibleOffscreenMerges(
          sheet.merges,
          effectiveFrozenRows,
          sheet.rows - 1,
          0,
          effectiveFrozenCols - 1,
          bodyStartRow,
          bodyEndRow,
          0,
          effectiveFrozenCols - 1,
        )
      : [];

  const focusedValue =
    focusCell && layout ? layout.cellMap[focusCell.r]?.get(focusCell.c)?.v ?? "" : "";

  return (
    <div
      className="flex h-full min-w-0 flex-col overflow-hidden rounded-2xl border border-line-1 bg-surface-0"
      data-spreadsheet-viewer=""
    >
      {/* Top toolbar (liquid-glass chrome) */}
      <div className="dh-glass-bar z-30 flex flex-wrap items-center justify-between gap-2 border-b border-line-1 px-3 py-2">
        <div className="flex min-w-0 items-center gap-2 text-xs text-muted">
          <Table2 className="size-4 shrink-0 text-accent" />
          <span className="rounded-md bg-surface-2 px-1.5 py-0.5 font-mono text-[11px] uppercase text-fg-2">
            .{wb.format}
          </span>
          <span className="truncate tabular-nums">
            {sheet.rows.toLocaleString()} 行 × {sheet.cols.toLocaleString()} 列
          </span>
          {focusCell && (
            <span className="hidden items-center gap-1.5 border-l border-line-2 pl-2 sm:inline-flex">
              <span className="font-mono text-[11px] font-medium text-fg">
                {colLabel(focusCell.c)}
                {focusCell.r + 1}
              </span>
              {focusedValue && (
                <span className="max-w-56 truncate text-fg-2" title={focusedValue}>
                  {focusedValue}
                </span>
              )}
            </span>
          )}
        </div>

        <div className="flex items-center gap-1.5">
          {!sheet.tooLarge && sheet.rows > 0 && (
            <Button
              size="sm"
              variant={effectiveFrozenRows > 0 ? "outline" : "ghost"}
              onClick={() => setFreezeFirstOverride((prev) => !(prev ?? sheet.frozenRows > 0))}
              className={cx(effectiveFrozenRows > 0 && "border-accent/40 text-accent")}
              aria-pressed={effectiveFrozenRows > 0}
              data-freeze-toggle=""
            >
              <PanelTop className="size-3.5" />
              <span>{effectiveFrozenRows > 0 ? `已冻结前 ${effectiveFrozenRows} 行` : "冻结首行"}</span>
            </Button>
          )}
          <a
            href={fileUrl(item.path, { download: true })}
            download={item.name}
            className="inline-flex size-8 items-center justify-center rounded-xl text-fg-3 transition-colors hover:bg-hover hover:text-fg"
            title="下载原文件"
            aria-label="下载原文件"
          >
            <Download className="size-4" />
          </a>
        </div>
      </div>

      {/* Main grid body */}
      {sheet.tooLarge ? (
        <ErrorPanel
          item={item}
          title={`工作表「${sheet.name}」数据量超出在线预览上限`}
          detail={`当前工作表包含 ${sheet.tooLarge.rows.toLocaleString()} 行 × ${sheet.tooLarge.cols.toLocaleString()} 列（约 ${sheet.tooLarge.cells.toLocaleString()} 单元格），超出单表 ${EXCEL_MAX_CELLS.toLocaleString()} 单元格 / ${EXCEL_MAX_ROWS.toLocaleString()} 行 / ${EXCEL_MAX_COLS} 列的浏览器预览上限。请切换其他工作表或下载原文件查看。`}
          canRetry={false}
        />
      ) : sheet.rows === 0 || sheet.cols === 0 || !layout ? (
        <div className="flex flex-1 items-center justify-center text-sm text-muted">
          当前工作表为空
        </div>
      ) : (
        <div
          ref={scrollRef}
          tabIndex={0}
          role="grid"
          aria-label={`工作表 ${sheet.name}`}
          aria-rowcount={sheet.rows}
          aria-colcount={sheet.cols}
          onScroll={onScroll}
          onKeyDown={onGridKeyDown}
          className="scroll-thin relative min-h-0 flex-1 overflow-auto bg-surface-0 outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-accent/40"
          data-sheet-grid=""
        >
          <div
            className="relative"
            style={{
              width: ROW_GUTTER_WIDTH + layout.totalWidth,
              height: HEADER_HEIGHT + layout.totalHeight,
            }}
          >
            {/* 1. Scrollable non-frozen body cells */}
            {Array.from(
              { length: Math.max(0, bodyEndRow - bodyStartRow + 1) },
              (_, i) => bodyStartRow + i,
            ).map((r) =>
              Array.from(
                { length: Math.max(0, bodyEndCol - bodyStartCol + 1) },
                (_, j) => bodyStartCol + j,
              ).map((c) => renderCell(r, c, "body")),
            )}
            {spanningBodyMerges.map((m) => renderCell(m.r, m.c, "body"))}

            {/* 2. Sticky row gutter (left) + frozen columns */}
            <div
              className="pointer-events-none sticky left-0 z-20"
              style={{
                width: ROW_GUTTER_WIDTH + frozenColsWidth,
                height: 0,
                top: 0,
              }}
            >
              {Array.from(
                { length: Math.max(0, bodyEndRow - bodyStartRow + 1) },
                (_, i) => bodyStartRow + i,
              ).map((r) => (
                <div key={`rg:${r}`} className="pointer-events-auto">
                  <div
                    className="absolute flex items-center justify-center border-r border-b border-line-2 bg-surface-2 font-mono text-[11px] text-muted tabular-nums select-none"
                    style={{
                      left: 0,
                      top: HEADER_HEIGHT + r * ROW_HEIGHT,
                      width: ROW_GUTTER_WIDTH,
                      height: ROW_HEIGHT,
                    }}
                  >
                    {r + 1}
                  </div>
                  {Array.from({ length: effectiveFrozenCols }, (_, c) => renderCell(r, c, "left"))}
                </div>
              ))}
              {spanningLeftMerges.map((m) => (
                <div key={`slm:${m.r}:${m.c}`} className="pointer-events-auto">
                  {renderCell(m.r, m.c, "left")}
                </div>
              ))}
            </div>

            {/* 3. Sticky column headers + frozen rows (top) */}
            <div
              className="pointer-events-none sticky top-0 z-30"
              style={{
                width: ROW_GUTTER_WIDTH + layout.totalWidth,
                height: 0,
                left: 0,
              }}
            >
              {/* Column letters for visible columns */}
              {Array.from(
                { length: Math.max(0, bodyEndCol - bodyStartCol + 1) },
                (_, j) => bodyStartCol + j,
              ).map((c) => {
                const w = sheet.colWidths[c] ?? 108;
                if (w <= 0) return null;
                return (
                  <div
                    key={`ch:${c}`}
                    role="columnheader"
                    className="pointer-events-auto absolute flex items-center justify-center border-r border-b border-line-2 bg-surface-2 font-mono text-[11px] font-medium text-muted select-none"
                    style={{
                      left: ROW_GUTTER_WIDTH + layout.colOffsets[c],
                      top: 0,
                      width: w,
                      height: HEADER_HEIGHT,
                    }}
                  >
                    {colLabel(c)}
                  </div>
                );
              })}

              {/* Frozen rows (non-frozen columns) */}
              {Array.from({ length: effectiveFrozenRows }, (_, r) =>
                Array.from(
                  { length: Math.max(0, bodyEndCol - bodyStartCol + 1) },
                  (_, j) => bodyStartCol + j,
                ).map((c) => (
                  <div key={`fr:${r}:${c}`} className="pointer-events-auto">
                    {renderCell(r, c, "top")}
                  </div>
                )),
              )}
              {spanningTopMerges.map((m) => (
                <div key={`stm:${m.r}:${m.c}`} className="pointer-events-auto">
                  {renderCell(m.r, m.c, "top")}
                </div>
              ))}
            </div>

            {/* 4. Top-left sticky corner (gutter corner + frozen col headers + frozen intersection) */}
            <div
              className="sticky top-0 left-0 z-40 bg-surface-2"
              style={{
                width: ROW_GUTTER_WIDTH + frozenColsWidth,
                height: HEADER_HEIGHT + frozenRowsHeight,
              }}
            >
              <div
                className="absolute top-0 left-0 border-r border-b border-line-2 bg-surface-2"
                style={{ width: ROW_GUTTER_WIDTH, height: HEADER_HEIGHT }}
              />
              {Array.from({ length: effectiveFrozenCols }, (_, c) => {
                const w = sheet.colWidths[c] ?? 108;
                if (w <= 0) return null;
                return (
                  <div
                    key={`fch:${c}`}
                    role="columnheader"
                    className="absolute top-0 flex items-center justify-center border-r border-b border-line-2 bg-surface-2 font-mono text-[11px] font-medium text-muted select-none"
                    style={{
                      left: ROW_GUTTER_WIDTH + layout.colOffsets[c],
                      width: w,
                      height: HEADER_HEIGHT,
                    }}
                  >
                    {colLabel(c)}
                  </div>
                );
              })}
              {Array.from({ length: effectiveFrozenRows }, (_, r) => (
                <div key={`frg:${r}`}>
                  <div
                    className="absolute left-0 flex items-center justify-center border-r border-b border-line-2 bg-surface-2 font-mono text-[11px] text-muted tabular-nums select-none"
                    style={{
                      top: HEADER_HEIGHT + r * ROW_HEIGHT,
                      width: ROW_GUTTER_WIDTH,
                      height: ROW_HEIGHT,
                    }}
                  >
                    {r + 1}
                  </div>
                  {Array.from({ length: effectiveFrozenCols }, (_, c) => renderCell(r, c, "corner"))}
                </div>
              ))}
            </div>
          </div>
        </div>
      )}

      {/* Bottom sheet tabs */}
      <div
        role="tablist"
        aria-label="工作表切换"
        className="scroll-thin flex shrink-0 items-center gap-1 overflow-x-auto border-t border-line-1 bg-surface-2/80 px-2 py-1.5"
        data-sheet-tabs=""
      >
        {wb.sheets.map((s, idx) => {
          const active = idx === activeSheet;
          return (
            <button
              key={`${idx}:${s.name}`}
              type="button"
              role="tab"
              aria-selected={active}
              onClick={() => setActiveSheet(idx)}
              className={cx(
                "shrink-0 rounded-lg px-3 py-1 text-xs font-medium transition-colors outline-none focus-visible:ring-2 focus-visible:ring-accent/50",
                active
                  ? "border border-line-2 bg-surface-1 text-fg shadow-xs"
                  : "border border-transparent text-muted hover:bg-hover hover:text-fg",
              )}
            >
              {s.name}
            </button>
          );
        })}
      </div>
    </div>
  );
}
