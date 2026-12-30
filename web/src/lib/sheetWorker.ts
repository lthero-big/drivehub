/// <reference lib="webworker" />
// Dedicated Web Worker for parsing `.xlsx`, `.xls`, and `.ods` workbooks off the main thread.
// SheetJS CE 0.20.3 (Apache-2.0) is bundled strictly into this lazy worker chunk.
import * as XLSX from "xlsx";
import {
  parseSpreadsheetWith,
  type SheetWorkerRequest,
  type SheetWorkerResponse,
} from "./sheetLimits";

self.onmessage = async (ev: MessageEvent<SheetWorkerRequest>) => {
  const msg = ev.data;
  if (!msg || msg.type !== "parse") return;

  const res = await parseSpreadsheetWith(XLSX, new Uint8Array(msg.buffer), msg.filename, {
    maxCells: msg.maxCells,
    maxRows: msg.maxRows,
    maxCols: msg.maxCols,
  });

  if (res.ok) {
    self.postMessage({ type: "ok", workbook: res.workbook } satisfies SheetWorkerResponse);
  } else {
    self.postMessage({
      type: "error",
      code: res.code,
      message: res.message,
    } satisfies SheetWorkerResponse);
  }
};
