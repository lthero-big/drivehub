import { cpSync, existsSync, mkdirSync, readFileSync, statSync } from "node:fs";
import { resolve } from "node:path";
import { defineConfig, type Plugin } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

// Every build stamps a unique id. dist/version.json lets the server tell open
// pages that a newer bundle is on disk (GET /api/version -> web_build).
const version = process.env.DRIVEHUB_WEB_VERSION ?? process.env.npm_package_version ?? "0.1.0";
const build = version + "+" + Date.now().toString(36);

const versionJson = (): Plugin => ({
  name: "drivehub-version-json",
  apply: "build",
  generateBundle() {
    this.emitFile({ type: "asset", fileName: "version.json", source: JSON.stringify({ version, build }) + "\n" });
  },
});

// Self-host pdfjs-dist CMaps and standard fonts so CJK / non-embedded-font PDFs render offline with zero CDN calls.
const pdfjsAssets = (): Plugin => {
  const srcRoot = resolve(__dirname, "node_modules/pdfjs-dist");
  const distRoot = resolve(__dirname, "dist/pdfjs");
  return {
    name: "drivehub-pdfjs-assets",
    configureServer(server) {
      server.middlewares.use("/pdfjs", (req, res, next) => {
        const rel = (req.url ?? "").split("?")[0].replace(/^\/+/, "");
        if (!rel.startsWith("cmaps/") && !rel.startsWith("standard_fonts/")) return next();
        const full = resolve(srcRoot, rel);
        if (!full.startsWith(srcRoot) || !existsSync(full) || !statSync(full).isFile()) return next();
        res.setHeader("content-type", rel.endsWith(".bcmap") ? "application/octet-stream" : "application/octet-stream");
        res.end(readFileSync(full));
      });
    },
    closeBundle() {
      for (const dir of ["cmaps", "standard_fonts"]) {
        const from = resolve(srcRoot, dir);
        if (!existsSync(from)) continue;
        const to = resolve(distRoot, dir);
        mkdirSync(to, { recursive: true });
        cpSync(from, to, { recursive: true });
      }
    },
  };
};

export default defineConfig({
  plugins: [react(), tailwindcss(), versionJson(), pdfjsAssets()],
  define: { __WEB_VERSION__: JSON.stringify(version), __WEB_BUILD__: JSON.stringify(build) },
  server: { proxy: { "/api": "http://127.0.0.1:8470" } },
});
