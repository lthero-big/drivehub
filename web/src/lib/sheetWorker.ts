/// <reference lib="webworker" />
// Dedicated Web Worker for parsing `.xlsx` and `.xls` workbooks off the main thread.
// SheetJS CE 0.20.3 (Apache-2.0) is bundled strictly into this lazy worker chunk.
import * as XLSX from "xlsx";
import {
  EXCEL_MAX_CELLS,
  EXCEL_MAX_COLS,
  EXCEL_MAX_ROWS,
  extractXlsxFreezePanes,
  sanitizeCellLink,
  type ParsedSheet,
  type SheetCell,
  type SheetMerge,
  type SheetWorkerRequest,
  type SheetWorkerResponse,
} from "./sheetLimits";

function estimateColWidths(
  ws: XLSX.WorkSheet,
  sCol: number,
  colCount: number,
  cells: Array<Array<[number, SheetCell]>>,
): number[] {
  const widths = new Array<number>(colCount).fill(108);
  const wsCols = ws["!cols"] as Array<{ wpx?: number; wch?: number; hidden?: boolean }> | undefined;
  for (let c = 0; c < colCount; c++) {
    const info = wsCols?.[sCol + c];
    if (info?.hidden) {
      widths[c] = 0;
      continue;
    }
    if (info?.wpx && info.wpx > 0) {
      widths[c] = Math.max(64, Math.min(360, Math.round(info.wpx)));
      continue;
    }
    if (info?.wch && info.wch > 0) {
      widths[c] = Math.max(64, Math.min(360, Math.round(info.wch * 8.2 + 18)));
      continue;
    }
    widths[c] = 0; // auto-sample below
  }

  // Sample first 120 rows for columns without explicit width.
  const maxChars = new Array<number>(colCount).fill(0);
  const sampleRows = Math.min(cells.length, 120);
  for (let r = 0; r < sampleRows; r++) {
    for (const [c, cell] of cells[r]) {
      if (widths[c] > 0) continue;
      const len = estimateDisplayChars(cell.v);
      if (len > maxChars[c]) maxChars[c] = len;
    }
  }
  for (let c = 0; c < colCount; c++) {
    const info = wsCols?.[sCol + c];
    if (info?.hidden) continue;
    if (widths[c] === 0) {
      widths[c] = Math.max(84, Math.min(280, Math.round(maxChars[c] * 8.4 + 24)));
    }
  }
  return widths;
}

function estimateDisplayChars(s: string): number {
  let n = 0;
  for (let i = 0; i < Math.min(s.length, 48); i++) {
    const code = s.charCodeAt(i);
    n += code > 0xff ? 1.8 : 1;
  }
  return Math.ceil(n);
}

self.onmessage = async (ev: MessageEvent<SheetWorkerRequest>) => {
  const msg = ev.data;
  if (!msg || msg.type !== "parse") return;

  const maxCells = msg.maxCells ?? EXCEL_MAX_CELLS;
  const maxRows = msg.maxRows ?? EXCEL_MAX_ROWS;
  const maxCols = msg.maxCols ?? EXCEL_MAX_COLS;

  const bytes = new Uint8Array(msg.buffer);
  const lowerName = msg.filename.toLowerCase();
  const format: "xlsx" | "xls" | "ods" = lowerName.endsWith(".xlsx")
    ? "xlsx"
    : lowerName.endsWith(".ods")
      ? "ods"
      : "xls";
  const isXlsx = format === "xlsx";

  let wb: XLSX.WorkBook;
  try {
    wb = XLSX.read(bytes, {
      type: "array",
      cellFormula: false, // Never evaluate or expose executable formulas; display cached result only.
      cellHTML: false,
      cellNF: true,
      cellDates: false,
      cellStyles: false,
      sheetStubs: false,
    });
  } catch (err) {
    const raw = err instanceof Error ? err.message : String(err);
    const lower = raw.toLowerCase();
    const isEncrypted =
      lower.includes("password") || lower.includes("encrypt") || lower.includes("protected");
    const resp: SheetWorkerResponse = {
      type: "error",
      code: isEncrypted ? "encrypted" : "corrupted",
      message: isEncrypted
        ? "此表格已受密码保护，无法在线预览"
        : `无法解析表格文件：${raw}`,
    };
    self.postMessage(resp);
    return;
  }

  if (!wb.SheetNames || wb.SheetNames.length === 0) {
    self.postMessage({
      type: "error",
      code: "empty",
      message: "工作簿不包含任何工作表",
    } satisfies SheetWorkerResponse);
    return;
  }

  const freezeMap = isXlsx ? await extractXlsxFreezePanes(bytes).catch(() => ({} as Record<string, { frozenRows: number; frozenCols: number }>)) : {};

  const sheets: ParsedSheet[] = [];
  for (const name of wb.SheetNames) {
    const ws = wb.Sheets[name];
    if (!ws || !ws["!ref"]) {
      sheets.push({
        name,
        rows: 0,
        cols: 0,
        colWidths: [],
        merges: [],
        frozenRows: 0,
        frozenCols: 0,
        cells: [],
      });
      continue;
    }

    const range = XLSX.utils.decode_range(ws["!ref"]);
    const sRow = range.s.r;
    const sCol = range.s.c;
    const rowCount = Math.max(0, range.e.r - sRow + 1);
    const colCount = Math.max(0, range.e.c - sCol + 1);
    const cellTotal = rowCount * colCount;

    if (rowCount > maxRows || colCount > maxCols || cellTotal > maxCells) {
      sheets.push({
        name,
        rows: rowCount,
        cols: colCount,
        colWidths: [],
        merges: [],
        frozenRows: 0,
        frozenCols: 0,
        cells: [],
        tooLarge: { rows: rowCount, cols: colCount, cells: cellTotal },
      });
      continue;
    }

    const merges: SheetMerge[] = [];
    for (const m of (ws["!merges"] ?? []) as XLSX.Range[]) {
      const r = m.s.r - sRow;
      const c = m.s.c - sCol;
      const rs = m.e.r - m.s.r + 1;
      const cs = m.e.c - m.s.c + 1;
      if (r >= 0 && c >= 0 && r < rowCount && c < colCount && (rs > 1 || cs > 1)) {
        merges.push({
          r,
          c,
          rs: Math.min(rs, rowCount - r),
          cs: Math.min(cs, colCount - c),
        });
      }
    }

    const cells: Array<Array<[number, SheetCell]>> = Array.from({ length: rowCount }, () => []);
    for (let r = 0; r < rowCount; r++) {
      const rowBucket = cells[r];
      for (let c = 0; c < colCount; c++) {
        const addr = XLSX.utils.encode_cell({ r: sRow + r, c: sCol + c });
        const cell = ws[addr] as XLSX.CellObject | undefined;
        if (!cell) continue;
        // Format using SheetJS SSF formatter -> plain text (respects dates, currencies, percentages, cached formula results).
        const text = XLSX.utils.format_cell(cell);
        const link = sanitizeCellLink((cell as { l?: { Target?: string } }).l?.Target);
        if (!text && !link) continue;
        const isNum = cell.t === "n" && !link;
        const item: SheetCell = { v: text || link || "" };
        if (isNum) item.num = true;
        if (link) item.link = link;
        rowBucket.push([c, item]);
      }
    }

    const colWidths = estimateColWidths(ws, sCol, colCount, cells);
    const freeze = freezeMap[name];
    sheets.push({
      name,
      rows: rowCount,
      cols: colCount,
      colWidths,
      merges,
      frozenRows: Math.min(freeze?.frozenRows ?? 0, rowCount),
      frozenCols: Math.min(freeze?.frozenCols ?? 0, colCount),
      cells,
    });
  }

  self.postMessage({
    type: "ok",
    workbook: {
      format,
      sheets,
    },
  } satisfies SheetWorkerResponse);
};
