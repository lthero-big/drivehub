import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { after, before, describe, test } from "node:test";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer, type ViteDevServer } from "vite";

const webRoot = new URL("..", import.meta.url).pathname;

let vite: ViteDevServer;
let r6: typeof import("../src/ui/r6.tsx");

before(async () => {
  vite = await createServer({
    root: webRoot,
    logLevel: "silent",
    server: { middlewareMode: true },
    appType: "custom",
  });
  r6 = (await vite.ssrLoadModule("/src/ui/r6.tsx")) as typeof import("../src/ui/r6.tsx");
});

after(async () => {
  await vite?.close();
});

describe("admin narrow form pages centering & skeleton alignment (RHEA-921)", () => {
  test("PageSkeleton kind='form' centers with max-w-4xl to match admin form pages", () => {
    const html = renderToStaticMarkup(React.createElement(r6.PageSkeleton, { kind: "form" }));
    const cls = html.match(/<div class="([^"]+)" data-page-skeleton="form">/)?.[1] ?? "";
    const tokens = new Set(cls.split(/\s+/).filter(Boolean));
    assert.ok(tokens.has("mx-auto"), `form skeleton must include mx-auto, got: ${cls}`);
    assert.ok(tokens.has("max-w-4xl"), `form skeleton must include max-w-4xl, got: ${cls}`);
    assert.ok(!tokens.has("max-w-6xl"), `form skeleton must not use max-w-6xl, got: ${cls}`);
  });

  test("non-form PageSkeleton kinds preserve mx-auto max-w-6xl", () => {
    for (const kind of ["files", "table", "stats", "cards", "dashboard", "acl", "account"] as const) {
      const html = renderToStaticMarkup(React.createElement(r6.PageSkeleton, { kind }));
      const cls = html.match(new RegExp(`<div class="([^"]+)" data-page-skeleton="${kind}">`))?.[1] ?? "";
      const tokens = new Set(cls.split(/\s+/).filter(Boolean));
      assert.ok(tokens.has("mx-auto"), `${kind} skeleton must include mx-auto`);
      assert.ok(tokens.has("max-w-6xl"), `${kind} skeleton must include max-w-6xl`);
    }
  });

  test("routeSkeleton maps update, access, and service admin routes to form", () => {
    assert.equal(r6.routeSkeleton("admin", "update"), "form");
    assert.equal(r6.routeSkeleton("admin", "access"), "form");
    assert.equal(r6.routeSkeleton("admin", "service"), "form");
    assert.equal(r6.routeSkeleton("admin", "ai"), "dashboard");
  });

  test("Access, Service, and both Update states center their max-w-4xl containers", () => {
    const accessSrc = readFileSync(new URL("../src/pages/admin/Access.tsx", import.meta.url), "utf8");
    const serviceSrc = readFileSync(new URL("../src/pages/admin/Service.tsx", import.meta.url), "utf8");
    const updateSrc = readFileSync(new URL("../src/pages/admin/Update.tsx", import.meta.url), "utf8");

    assert.match(accessSrc, /<div className="mx-auto max-w-4xl space-y-5" data-access-page="">/);
    assert.match(serviceSrc, /<div className="mx-auto max-w-4xl space-y-5" data-service-page="">/);
    const updateMatches = updateSrc.match(/<div className="mx-auto max-w-4xl space-y-5" data-update-page="">/g) ?? [];
    assert.equal(updateMatches.length, 2, "Update.tsx must center both loading and loaded states");
  });

  test("desktop scrollbar-gutter is reserved only for the three centered form pages and form skeleton", () => {
    const css = readFileSync(new URL("../src/index.css", import.meta.url), "utf8");
    assert.match(
      css,
      /@media\s*\(min-width:\s*1024px\)\s*\{\s*#main:has\(\[data-update-page\],\s*\[data-access-page\],\s*\[data-service-page\],\s*\[data-page-skeleton="form"\]\)\s*\{\s*scrollbar-gutter:\s*stable;\s*\}\s*\}/,
    );
  });

  test("modified files do not introduce forbidden motion classes or overshoot easing", () => {
    for (const rel of [
      "../src/pages/admin/Access.tsx",
      "../src/pages/admin/Service.tsx",
      "../src/pages/admin/Update.tsx",
      "../src/ui/r6.tsx",
      "../src/index.css",
    ]) {
      const src = readFileSync(new URL(rel, import.meta.url), "utf8");
      assert.ok(!src.includes("transition-all"), `${rel} must not contain transition-all`);
      assert.ok(!src.includes("animate-pulse"), `${rel} must not contain animate-pulse`);
      assert.ok(!src.includes("cubic-bezier(0.34, 1.56"), `${rel} must not contain overshoot easing`);
    }
  });
});
