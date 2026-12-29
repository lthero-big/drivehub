// Lazy-loaded PDF.js loader + bounded-concurrency page-1 cover thumbnailer.
import type { PDFDocumentProxy } from "pdfjs-dist";
import { authHeaders, fileUrl, refreshTokens, tokens } from "./api";

type PdfJsModule = typeof import("pdfjs-dist");

let pdfjsPromise: Promise<PdfJsModule> | null = null;

export async function loadPdfJs(): Promise<PdfJsModule> {
  if (!pdfjsPromise) {
    pdfjsPromise = Promise.all([
      import("pdfjs-dist"),
      import("pdfjs-dist/build/pdf.worker.min.mjs?url"),
    ]).then(([pdfjs, worker]) => {
      pdfjs.GlobalWorkerOptions.workerSrc = worker.default;
      return pdfjs;
    });
  }
  return pdfjsPromise;
}

function isAuthError(err: unknown): boolean {
  if (!err || typeof err !== "object") return false;
  const status = (err as { status?: number }).status;
  return status === 401;
}

export type OpenedPdf = {
  doc: PDFDocumentProxy;
  destroy: () => Promise<void>;
};

export async function openPdfDocument(
  path: string,
  opts: { disableAutoFetch?: boolean; disableStream?: boolean; url?: string } = {},
): Promise<OpenedPdf> {
  const pdfjs = await loadPdfJs();
  const loadOnce = async (): Promise<OpenedPdf> => {
    const task = pdfjs.getDocument({
      url: opts.url ?? fileUrl(path, { proxy: true }),
      httpHeaders: authHeaders(),
      cMapUrl: "/pdfjs/cmaps/",
      cMapPacked: true,
      standardFontDataUrl: "/pdfjs/standard_fonts/",
      rangeChunkSize: 65536,
      disableAutoFetch: opts.disableAutoFetch ?? false,
      disableStream: opts.disableStream ?? false,
    });
    const doc = await task.promise;
    return {
      doc,
      destroy: async () => {
        try {
          await doc.cleanup();
        } catch {
          // ignore cleanup errors
        }
        await task.destroy();
      },
    };
  };
  try {
    return await loadOnce();
  } catch (err) {
    if (isAuthError(err) && tokens.get() && (await refreshTokens())) {
      return loadOnce();
    }
    throw err;
  }
}

const MAX_POSTER_CACHE = 200;
const MAX_CONCURRENT_POSTERS = 2;

const pdfPosters = new Map<string, string | null>();
const inflightPosters = new Map<string, Promise<string | null>>();
let activePosters = 0;
const waitQueue: (() => void)[] = [];

function acquireSlot(): Promise<void> {
  if (activePosters < MAX_CONCURRENT_POSTERS) {
    activePosters += 1;
    return Promise.resolve();
  }
  return new Promise((resolve) => {
    waitQueue.push(() => {
      activePosters += 1;
      resolve();
    });
  });
}

function releaseSlot() {
  activePosters = Math.max(0, activePosters - 1);
  const next = waitQueue.shift();
  if (next) next();
}

function cachePoster(path: string, value: string | null) {
  if (pdfPosters.size >= MAX_POSTER_CACHE) {
    const oldest = pdfPosters.keys().next().value;
    if (oldest !== undefined) pdfPosters.delete(oldest);
  }
  pdfPosters.set(path, value);
}

export function cachedPdfPoster(path: string): string | null | undefined {
  return pdfPosters.get(path);
}

/** Renders page 1 of a PDF to a data URL cover thumbnail via Range reads, with caching and concurrency control. */
export function pdfPosterOf(path: string, maxEdge = 480): Promise<string | null> {
  if (pdfPosters.has(path)) return Promise.resolve(pdfPosters.get(path) ?? null);
  const pending = inflightPosters.get(path);
  if (pending) return pending;

  const job = (async () => {
    await acquireSlot();
    let opened: OpenedPdf | null = null;
    try {
      opened = await openPdfDocument(path, { disableAutoFetch: true, disableStream: true });
      const page = await opened.doc.getPage(1);
      try {
        const base = page.getViewport({ scale: 1 });
        const longest = Math.max(base.width, base.height, 1);
        const scale = Math.min(2, maxEdge / longest);
        const viewport = page.getViewport({ scale });
        const canvas = document.createElement("canvas");
        canvas.width = Math.max(1, Math.round(viewport.width));
        canvas.height = Math.max(1, Math.round(viewport.height));
        const ctx = canvas.getContext("2d");
        if (!ctx) return null;
        // Fill white paper backdrop before rendering transparent PDF content.
        ctx.fillStyle = "#ffffff";
        ctx.fillRect(0, 0, canvas.width, canvas.height);
        await page.render({ canvas, canvasContext: ctx, viewport }).promise;
        let dataUrl = canvas.toDataURL("image/webp", 0.78);
        if (!dataUrl.startsWith("data:image/webp")) {
          dataUrl = canvas.toDataURL("image/jpeg", 0.78);
        }
        cachePoster(path, dataUrl);
        return dataUrl;
      } finally {
        page.cleanup();
      }
    } catch {
      cachePoster(path, null);
      return null;
    } finally {
      if (opened) {
        try {
          await opened.destroy();
        } catch {
          // ignore cleanup errors
        }
      }
      releaseSlot();
    }
  })();

  inflightPosters.set(path, job);
  job.finally(() => inflightPosters.delete(path));
  return job;
}
