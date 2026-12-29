// Pure spreadsheet preview constants, types, link sanitizer, and `.xlsx` freeze-pane extractor.
// Kept DOM/React-free so it can run inside the Web Worker and in `node --test` unit tests.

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

async function readZipText(bytes: Uint8Array, item: ZipDirItem, maxBytes = 2 * 1024 * 1024): Promise<string | null> {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const off = item.localOffset;
  if (off + 30 > bytes.byteLength || view.getUint32(off, true) !== 0x04034b50) return null;
  const nl = view.getUint16(off + 26, true);
  const xl = view.getUint16(off + 28, true);
  const start = off + 30 + nl + xl;
  const end = start + item.compressedSize;
  if (end > bytes.byteLength) return null;
  const raw = bytes.subarray(start, end);

  let inflated: Uint8Array;
  if (item.compression === 0) {
    if (raw.byteLength > maxBytes) return null;
    inflated = raw;
  } else if (item.compression === 8 && typeof DecompressionStream !== "undefined") {
    try {
      const ds = new DecompressionStream("deflate-raw");
      const writer = ds.writable.getWriter();
      const copy = new Uint8Array(raw.byteLength);
      copy.set(raw);
      void writer.write(copy).then(() => writer.close()).catch(() => {});
      const reader = ds.readable.getReader();
      const chunks: Uint8Array[] = [];
      let total = 0;
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        total += value.byteLength;
        if (total > maxBytes) {
          await reader.cancel().catch(() => {});
          return null;
        }
        chunks.push(value);
      }
      inflated = new Uint8Array(total);
      let pos = 0;
      for (const ch of chunks) {
        inflated.set(ch, pos);
        pos += ch.byteLength;
      }
    } catch {
      return null;
    }
  } else {
    return null;
  }
  return new TextDecoder("utf-8").decode(inflated);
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
    // Only need the first portion of worksheet XML where <sheetViews> lives, but readZipText is bounded.
    const wsXml = await readZipText(bytes, wsEntry, 4 * 1024 * 1024);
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
