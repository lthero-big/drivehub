// Pure spreadsheet preview constants, types, link sanitizer, merge window helper,
// `.xlsx` freeze-pane prefix extractor, and workbook parser (XLSX passed in to keep bundle lazy).
// Kept DOM/React-free so it can run inside the Web Worker and in `node --test` unit tests.
import type * as XLSX from "xlsx";

export const EXCEL_MAX_FILE_BYTES = 20 * 1024 * 1024; // 20 MiB
export const EXCEL_MAX_CELLS = 200_000;
export const EXCEL_MAX_ROWS = 50_000;
export const EXCEL_MAX_COLS = 200;

export interface SheetMerge {
  r: number;
  c: number;
  rs: number;
  cs: number;
}

export interface SheetCell {
  /** Plain formatted display text (never HTML). */
  v: string;
  /** True when the cell is numeric/currency/percentage for tabular right-alignment. */
  num?: boolean;
  /** Validated safe hyperlink (`http:`, `https:`, `mailto:` only). */
  link?: string;
}

export interface ParsedSheet {
  name: string;
  rows: number;
  cols: number;
  colWidths: number[];
  merges: SheetMerge[];
  /** Number of frozen header rows detected from `.xlsx` `<pane>` (0 for `.xls` or unfrozen). */
  frozenRows: number;
  /** Number of frozen leading columns detected from `.xlsx` `<pane>`. */
  frozenCols: number;
  /** Sparse row map: index `r` -> array of `[colIndex, SheetCell]` pairs sorted by column. */
  cells: Array<Array<[number, SheetCell]>>;
  /** Set when this sheet exceeds EXCEL_MAX_CELLS / ROWS / COLS. */
  tooLarge?: { rows: number; cols: number; cells: number };
}

export interface ParsedWorkbook {
  format: "xlsx" | "xls" | "ods";
  sheets: ParsedSheet[];
}

export type SheetWorkerRequest = {
  type: "parse";
  buffer: ArrayBuffer;
  filename: string;
  maxCells?: number;
  maxRows?: number;
  maxCols?: number;
};

export type SheetWorkerResponse =
  | { type: "ok"; workbook: ParsedWorkbook }
  | { type: "error"; code: "encrypted" | "corrupted" | "too_large" | "empty"; message: string };

/** Converts 0-based column index to Excel column letters (0 -> A, 25 -> Z, 26 -> AA). */
export function colLabel(index: number): string {
  let n = index + 1;
  let out = "";
  while (n > 0) {
    const rem = (n - 1) % 26;
    out = String.fromCharCode(65 + rem) + out;
    n = Math.floor((n - 1) / 26);
  }
  return out;
}

/**
 * Allows only `http:`, `https:`, and `mailto:` URLs for cell hyperlinks.
 * Rejects `javascript:`, `data:`, `vbscript:`, `file:`, relative paths, and malformed URLs.
 */
export function sanitizeCellLink(raw?: string | null): string | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  try {
    const url = new URL(trimmed);
    const proto = url.protocol.toLowerCase();
    if (proto === "http:" || proto === "https:" || proto === "mailto:") {
      return url.href;
    }
    return null;
  } catch {
    return null;
  }
}

/**
 * Returns merge cells whose origin lies inside `[zoneRowMin..zoneRowMax] × [zoneColMin..zoneColMax]`
 * and OUTSIDE the normal rendered cell loop (`r < visRowStart || c < visColStart`), yet whose
 * spanned rectangle intersects `[visRowStart..visRowEnd] × [visColStart..visColEnd]`.
 * Prevents wide or tall merged cells from disappearing when scrolling horizontally or vertically.
 */
export function visibleOffscreenMerges(
  merges: SheetMerge[],
  zoneRowMin: number,
  zoneRowMax: number,
  zoneColMin: number,
  zoneColMax: number,
  visRowStart: number,
  visRowEnd: number,
  visColStart: number,
  visColEnd: number,
): SheetMerge[] {
  if (visRowEnd < visRowStart || visColEnd < visColStart) return [];
  const out: SheetMerge[] = [];
  for (const m of merges) {
    if (m.r < zoneRowMin || m.r > zoneRowMax || m.c < zoneColMin || m.c > zoneColMax) {
      continue;
    }
    const originInsideLoop =
      m.r >= visRowStart && m.r <= visRowEnd && m.c >= visColStart && m.c <= visColEnd;
    if (originInsideLoop) continue;
    const rowIntersects = m.r <= visRowEnd && m.r + m.rs - 1 >= visRowStart;
    const colIntersects = m.c <= visColEnd && m.c + m.cs - 1 >= visColStart;
    if (rowIntersects && colIntersects) {
      out.push(m);
    }
  }
  return out;
}

// ---------------------------------------------------------------- `.xlsx` freeze-pane extractor

interface ZipDirItem {
  name: string;
  compression: number;
  compressedSize: number;
  localOffset: number;
}

function parseZipEntries(bytes: Uint8Array): Map<string, ZipDirItem> {
  const out = new Map<string, ZipDirItem>();
  if (bytes.byteLength < 22) return out;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (view.getUint32(0, true) !== 0x04034b50) return out;

  const minEocd = Math.max(0, bytes.byteLength - (65557 + 22));
  let eocd = -1;
  for (let i = bytes.byteLength - 22; i >= minEocd; i--) {
    if (view.getUint32(i, true) === 0x06054b50) {
      eocd = i;
      break;
    }
  }
  if (eocd < 0) return out;

  const cdSize = view.getUint32(eocd + 12, true);
  const cdOff = view.getUint32(eocd + 16, true);
  if (cdOff + cdSize > bytes.byteLength) return out;

  const dec = new TextDecoder("utf-8");
  let p = cdOff;
  const end = cdOff + cdSize;
  let count = 0;
  while (p + 46 <= end && view.getUint32(p, true) === 0x02014b50 && count < 10_000) {
    count++;
    const compression = view.getUint16(p + 10, true);
    const compressedSize = view.getUint32(p + 20, true);
    const nameLen = view.getUint16(p + 28, true);
    const extraLen = view.getUint16(p + 30, true);
    const commentLen = view.getUint16(p + 32, true);
    const localOffset = view.getUint32(p + 42, true);
    if (p + 46 + nameLen > end) break;
    const name = dec.decode(bytes.subarray(p + 46, p + 46 + nameLen)).replace(/^\/+/, "");
    out.set(name.toLowerCase(), { name, compression, compressedSize, localOffset });
    p += 46 + nameLen + extraLen + commentLen;
  }
  return out;
}

async function readZipTextPrefix(
  bytes: Uint8Array,
  item: ZipDirItem,
  maxPrefixBytes = 128 * 1024,
  stopToken?: string,
): Promise<string | null> {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const off = item.localOffset;
  if (off + 30 > bytes.byteLength || view.getUint32(off, true) !== 0x04034b50) return null;
  const nl = view.getUint16(off + 26, true);
  const xl = view.getUint16(off + 28, true);
  const start = off + 30 + nl + xl;
  const end = start + item.compressedSize;
  if (end > bytes.byteLength) return null;
  const raw = bytes.subarray(start, end);

  if (item.compression === 0) {
    const slice = raw.subarray(0, Math.min(raw.byteLength, maxPrefixBytes));
    return new TextDecoder("utf-8").decode(slice);
  }
  if (item.compression !== 8 || typeof DecompressionStream === "undefined") {
    return null;
  }

  try {
    const ds = new DecompressionStream("deflate-raw");
    const writer = ds.writable.getWriter();
    const reader = ds.readable.getReader();

    let stopWriting = false;
    const writePromise = (async () => {
      const CHUNK = 16 * 1024;
      for (let pos = 0; pos < raw.byteLength && !stopWriting; pos += CHUNK) {
        const piece = raw.slice(pos, Math.min(pos + CHUNK, raw.byteLength));
        try {
          await writer.write(piece);
        } catch {
          return;
        }
      }
      if (!stopWriting) {
        await writer.close().catch(() => {});
      }
    })();

    const chunks: Uint8Array[] = [];
    let total = 0;
    const dec = new TextDecoder("utf-8");
    let textSoFar = "";
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      const take = Math.min(value.byteLength, maxPrefixBytes - total);
      if (take > 0) {
        const clipped = take === value.byteLength ? value : value.subarray(0, take);
        chunks.push(clipped);
        total += take;
        if (stopToken) {
          textSoFar += dec.decode(clipped, { stream: true });
          if (textSoFar.includes(stopToken)) {
            stopWriting = true;
            await reader.cancel().catch(() => {});
            await writer.abort().catch(() => {});
            break;
          }
        }
      }
      if (total >= maxPrefixBytes) {
        stopWriting = true;
        await reader.cancel().catch(() => {});
        await writer.abort().catch(() => {});
        break;
      }
    }
    await writePromise.catch(() => {});

    if (stopToken) {
      return textSoFar + dec.decode();
    }
    const merged = new Uint8Array(total);
    let p = 0;
    for (const ch of chunks) {
      merged.set(ch, p);
      p += ch.byteLength;
    }
    return new TextDecoder("utf-8").decode(merged);
  } catch {
    return null;
  }
}

async function readZipText(bytes: Uint8Array, item: ZipDirItem, maxBytes = 2 * 1024 * 1024): Promise<string | null> {
  return readZipTextPrefix(bytes, item, maxBytes);
}

function unescapeXml(s: string): string {
  return s
    .replace(/&amp;/g, "&")
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, '"')
    .replace(/&apos;/g, "'");
}

function attrOf(tag: string, attrName: string): string | null {
  const re = new RegExp(`(?:^|\\s)${attrName}=(["'])([^"']*)\\1`, "i");
  const m = re.exec(tag);
  return m ? unescapeXml(m[2]) : null;
}

/**
 * Extracts frozen row/column counts per sheet name from an `.xlsx` OpenXML package.
 * Reads `xl/workbook.xml`, `xl/_rels/workbook.xml.rels`, and each worksheet's `<sheetViews><sheetView><pane .../>`.
 */
export async function extractXlsxFreezePanes(
  bytes: Uint8Array,
): Promise<Record<string, { frozenRows: number; frozenCols: number }>> {
  const result: Record<string, { frozenRows: number; frozenCols: number }> = {};
  const entries = parseZipEntries(bytes);
  const wbEntry = entries.get("xl/workbook.xml");
  const relsEntry = entries.get("xl/_rels/workbook.xml.rels");
  if (!wbEntry || !relsEntry) return result;

  const [wbXml, relsXml] = await Promise.all([
    readZipText(bytes, wbEntry),
    readZipText(bytes, relsEntry),
  ]);
  if (!wbXml || !relsXml) return result;

  // Map rId -> target worksheet path under xl/
  const relTarget = new Map<string, string>();
  const relRe = /<Relationship\b[^>]*>/gi;
  let m: RegExpExecArray | null;
  while ((m = relRe.exec(relsXml))) {
    const id = attrOf(m[0], "Id");
    const target = attrOf(m[0], "Target");
    if (!id || !target) continue;
    const norm = target.startsWith("/")
      ? target.replace(/^\/+/, "")
      : target.startsWith("xl/")
        ? target
        : `xl/${target.replace(/^\.\//, "")}`;
    relTarget.set(id, norm.toLowerCase());
  }

  const sheetRe = /<sheet\b[^>]*>/gi;
  while ((m = sheetRe.exec(wbXml))) {
    const name = attrOf(m[0], "name");
    const rId = attrOf(m[0], "r:id");
    if (!name || !rId) continue;
    const targetPath = relTarget.get(rId);
    if (!targetPath) continue;
    const wsEntry = entries.get(targetPath);
    if (!wsEntry) continue;
    // `<sheetViews>` always appears in the header before `<sheetData>`, so read only the XML prefix
    // (works even on 10+ MiB large sheets without inflating the full worksheet XML).
    const wsXml = await readZipTextPrefix(bytes, wsEntry, 128 * 1024, "<sheetData");
    if (!wsXml) continue;
    const paneMatch = /<pane\b[^>]*>/i.exec(wsXml);
    if (!paneMatch) continue;
    const state = (attrOf(paneMatch[0], "state") ?? "").toLowerCase();
    if (state !== "frozen" && state !== "frozensplit") continue;
    const xSplit = Number(attrOf(paneMatch[0], "xSplit") ?? "0");
    const ySplit = Number(attrOf(paneMatch[0], "ySplit") ?? "0");
    const frozenCols = Number.isFinite(xSplit) && xSplit > 0 ? Math.min(10, Math.floor(xSplit)) : 0;
    const frozenRows = Number.isFinite(ySplit) && ySplit > 0 ? Math.min(20, Math.floor(ySplit)) : 0;
    if (frozenRows > 0 || frozenCols > 0) {
      result[name] = { frozenRows, frozenCols };
    }
  }

  return result;
}

// ---------------------------------------------------------------- workbook parser (true A1 origin)

function estimateDisplayChars(s: string): number {
  let n = 0;
  for (let i = 0; i < Math.min(s.length, 48); i++) {
    const code = s.charCodeAt(i);
    n += code > 0xff ? 1.8 : 1;
  }
  return Math.ceil(n);
}

function estimateColWidths(
  ws: XLSX.WorkSheet,
  colCount: number,
  cells: Array<Array<[number, SheetCell]>>,
): number[] {
  const widths = new Array<number>(colCount).fill(108);
  const wsCols = ws["!cols"] as Array<{ wpx?: number; wch?: number; hidden?: boolean }> | undefined;
  for (let c = 0; c < colCount; c++) {
    const info = wsCols?.[c];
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
    widths[c] = 0;
  }

  const maxChars = new Array<number>(colCount).fill(0);
  let sampled = 0;
  for (let r = 0; r < cells.length && sampled < 120; r++) {
    if (cells[r].length === 0) continue;
    sampled++;
    for (const [c, cell] of cells[r]) {
      if (widths[c] > 0) continue;
      const len = estimateDisplayChars(cell.v);
      if (len > maxChars[c]) maxChars[c] = len;
    }
  }
  for (let c = 0; c < colCount; c++) {
    const info = wsCols?.[c];
    if (info?.hidden) continue;
    if (widths[c] === 0) {
      widths[c] = Math.max(84, Math.min(280, Math.round(maxChars[c] * 8.4 + 24)));
    }
  }
  return widths;
}

export type ParseWorkbookResult =
  | { ok: true; workbook: ParsedWorkbook }
  | { ok: false; code: "encrypted" | "corrupted" | "too_large" | "empty"; message: string };

/**
 * Parses `.xlsx`, `.xls`, or `.ods` bytes into a `ParsedWorkbook` anchored at true Excel
 * coordinate `(0, 0) = A1` so sheets starting at non-A1 cells (e.g. `C5`) keep exact row/col
 * headers, merge ranges, and freeze-pane coordinates.
 */
export async function parseSpreadsheetWith(
  xlsxMod: typeof XLSX,
  bytes: Uint8Array,
  filename: string,
  limits: { maxCells?: number; maxRows?: number; maxCols?: number } = {},
): Promise<ParseWorkbookResult> {
  const maxCells = limits.maxCells ?? EXCEL_MAX_CELLS;
  const maxRows = limits.maxRows ?? EXCEL_MAX_ROWS;
  const maxCols = limits.maxCols ?? EXCEL_MAX_COLS;

  const lowerName = filename.toLowerCase();
  const format: "xlsx" | "xls" | "ods" = lowerName.endsWith(".xlsx")
    ? "xlsx"
    : lowerName.endsWith(".ods")
      ? "ods"
      : "xls";
  const isXlsx = format === "xlsx";

  let wb: XLSX.WorkBook;
  try {
    wb = xlsxMod.read(bytes, {
      type: "array",
      cellFormula: false,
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
    return {
      ok: false,
      code: isEncrypted ? "encrypted" : "corrupted",
      message: isEncrypted ? "此表格已受密码保护，无法在线预览" : `无法解析表格文件：${raw}`,
    };
  }

  if (!wb.SheetNames || wb.SheetNames.length === 0) {
    return { ok: false, code: "empty", message: "工作簿不包含任何工作表" };
  }

  const freezeMap = isXlsx
    ? await extractXlsxFreezePanes(bytes).catch(
        () => ({}) as Record<string, { frozenRows: number; frozenCols: number }>,
      )
    : {};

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

    const range = xlsxMod.utils.decode_range(ws["!ref"]);
    const rowCount = Math.max(0, range.e.r + 1);
    const colCount = Math.max(0, range.e.c + 1);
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
      const r = m.s.r;
      const c = m.s.c;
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
    for (let r = range.s.r; r <= range.e.r; r++) {
      const rowBucket = cells[r];
      for (let c = range.s.c; c <= range.e.c; c++) {
        const addr = xlsxMod.utils.encode_cell({ r, c });
        const cell = ws[addr] as XLSX.CellObject | undefined;
        if (!cell) continue;
        const text = xlsxMod.utils.format_cell(cell);
        const link = sanitizeCellLink((cell as { l?: { Target?: string } }).l?.Target);
        if (!text && !link) continue;
        const isNum = cell.t === "n" && !link;
        const item: SheetCell = { v: text || link || "" };
        if (isNum) item.num = true;
        if (link) item.link = link;
        rowBucket.push([c, item]);
      }
    }

    const colWidths = estimateColWidths(ws, colCount, cells);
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

  return { ok: true, workbook: { format, sheets } };
}
