import test from "node:test";
import assert from "node:assert/strict";
import { deflateRawSync } from "node:zlib";
import * as XLSX from "xlsx";
import {
  colLabel,
  extractXlsxFreezePanes,
  sanitizeCellLink,
} from "../src/lib/sheetLimits.ts";

function buildZip(files: Array<[string, Uint8Array]>): Uint8Array {
  const chunks: Uint8Array[] = [];
  const cds: Uint8Array[] = [];
  let offset = 0;

  for (const [name, content] of files) {
    const nb = new TextEncoder().encode(name);
    const comp = new Uint8Array(deflateRawSync(content));
    const lfh = new Uint8Array(30 + nb.length);
    const lv = new DataView(lfh.buffer);
    lv.setUint32(0, 0x04034b50, true);
    lv.setUint16(4, 20, true);
    lv.setUint16(8, 8, true);
    lv.setUint32(18, comp.length, true);
    lv.setUint32(22, content.length, true);
    lv.setUint16(26, nb.length, true);
    lfh.set(nb, 30);

    chunks.push(lfh, comp);

    const cd = new Uint8Array(46 + nb.length);
    const cv = new DataView(cd.buffer);
    cv.setUint32(0, 0x02014b50, true);
    cv.setUint16(4, 20, true);
    cv.setUint16(6, 20, true);
    cv.setUint16(10, 8, true);
    cv.setUint32(20, comp.length, true);
    cv.setUint32(24, content.length, true);
    cv.setUint16(28, nb.length, true);
    cv.setUint32(42, offset, true);
    cd.set(nb, 46);
    cds.push(cd);

    offset += lfh.length + comp.length;
  }

  const cdStart = offset;
  let cdSize = 0;
  for (const cd of cds) {
    chunks.push(cd);
    cdSize += cd.length;
  }
  const eocd = new Uint8Array(22);
  const ev = new DataView(eocd.buffer);
  ev.setUint32(0, 0x06054b50, true);
  ev.setUint16(8, cds.length, true);
  ev.setUint16(10, cds.length, true);
  ev.setUint32(12, cdSize, true);
  ev.setUint32(16, cdStart, true);
  chunks.push(eocd);

  const total = chunks.reduce((s, c) => s + c.length, 0);
  const out = new Uint8Array(total);
  let p = 0;
  for (const c of chunks) {
    out.set(c, p);
    p += c.length;
  }
  return out;
}

test("colLabel formats Excel column letters", () => {
  assert.equal(colLabel(0), "A");
  assert.equal(colLabel(25), "Z");
  assert.equal(colLabel(26), "AA");
  assert.equal(colLabel(27), "AB");
  assert.equal(colLabel(701), "ZZ");
  assert.equal(colLabel(702), "AAA");
});

test("sanitizeCellLink permits only http, https, and mailto", () => {
  assert.equal(sanitizeCellLink("https://example.com/a?b=1"), "https://example.com/a?b=1");
  assert.equal(sanitizeCellLink("http://example.org"), "http://example.org/");
  assert.equal(sanitizeCellLink("mailto:user@example.com"), "mailto:user@example.com");
  assert.equal(sanitizeCellLink("javascript:alert(1)"), null);
  assert.equal(sanitizeCellLink("JAVASCRIPT:void(0)"), null);
  assert.equal(sanitizeCellLink("data:text/html,<script>alert(1)</script>"), null);
  assert.equal(sanitizeCellLink("file:///etc/passwd"), null);
  assert.equal(sanitizeCellLink("vbscript:msgbox(1)"), null);
  assert.equal(sanitizeCellLink("relative/path"), null);
  assert.equal(sanitizeCellLink(""), null);
  assert.equal(sanitizeCellLink(null), null);
});

test("extractXlsxFreezePanes reads frozen rows and columns per sheet", async () => {
  const enc = new TextEncoder();
  const zip = buildZip([
    [
      "xl/workbook.xml",
      enc.encode(
        `<?xml version="1.0"?><workbook xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="销售汇总" sheetId="1" r:id="rId1"/><sheet name="明细" sheetId="2" r:id="rId2"/></sheets></workbook>`,
      ),
    ],
    [
      "xl/_rels/workbook.xml.rels",
      enc.encode(
        `<?xml version="1.0"?><Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Target="worksheets/sheet2.xml"/></Relationships>`,
      ),
    ],
    [
      "xl/worksheets/sheet1.xml",
      enc.encode(
        `<?xml version="1.0"?><worksheet><sheetViews><sheetView workbookViewId="0"><pane xSplit="1" ySplit="2" topLeftCell="B3" activePane="bottomRight" state="frozen"/></sheetView></sheetViews></worksheet>`,
      ),
    ],
    [
      "xl/worksheets/sheet2.xml",
      enc.encode(
        `<?xml version="1.0"?><worksheet><sheetViews><sheetView workbookViewId="0"/></sheetViews></worksheet>`,
      ),
    ],
  ]);

  const panes = await extractXlsxFreezePanes(zip);
  assert.deepEqual(panes, { "销售汇总": { frozenRows: 2, frozenCols: 1 } });
});

test("SheetJS CE 0.20.3 parses Chinese text, dates, merges, and cached formula results in xlsx, xls & ods", () => {
  const wb = XLSX.utils.book_new();
  const ws: XLSX.WorkSheet = {
    "!ref": "A1:C3",
    "!merges": [{ s: { r: 0, c: 0 }, e: { r: 0, c: 2 } }],
    A1: { t: "s", v: "2026 年度财务汇总" },
    A2: { t: "s", v: "日期" },
    B2: { t: "s", v: "金额" },
    C2: { t: "s", v: "公式结果" },
    A3: { t: "n", v: 46023, z: "yyyy-mm-dd" }, // 2026-01-01 (Excel serial date)
    B3: { t: "n", v: 12345.6, z: "#,##0.00" },
    C3: { t: "n", v: 24691.2, f: "B3*2", z: "#,##0.00" },
  };
  XLSX.utils.book_append_sheet(wb, ws, "汇总");
  XLSX.utils.book_append_sheet(wb, XLSX.utils.aoa_to_sheet([["第二页", 42]]), "明细");

  for (const bookType of ["xlsx", "biff8", "ods"] as const) {
    const raw = XLSX.write(wb, { type: "buffer", bookType });
    const parsed = XLSX.read(raw, {
      type: "buffer",
      cellFormula: false,
      cellHTML: false,
      cellNF: true,
    });
    assert.deepEqual(parsed.SheetNames, ["汇总", "明细"]);
    const s1 = parsed.Sheets["汇总"];
    assert.equal(XLSX.utils.format_cell(s1["A1"]), "2026 年度财务汇总");
    if (bookType !== "ods") {
      assert.equal(XLSX.utils.format_cell(s1["A3"]), "2026-01-01");
      assert.equal(XLSX.utils.format_cell(s1["B3"]), "12,345.60");
      assert.equal(XLSX.utils.format_cell(s1["C3"]), "24,691.20");
    } else {
      assert.ok(XLSX.utils.format_cell(s1["B3"]).includes("12345.6") || XLSX.utils.format_cell(s1["B3"]).includes("12,345.6"));
      assert.ok(XLSX.utils.format_cell(s1["C3"]).includes("24691.2") || XLSX.utils.format_cell(s1["C3"]).includes("24,691.2"));
    }
    assert.equal((s1["C3"] as { f?: string }).f, undefined, "formula string should not be exposed");
    assert.equal(s1["!merges"]?.length, 1);
  }
});
