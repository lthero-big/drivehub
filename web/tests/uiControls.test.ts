import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { after, before, describe, test } from "node:test";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer, type ViteDevServer } from "vite";

const webRoot = new URL("..", import.meta.url).pathname;

let vite: ViteDevServer;
let ui: typeof import("../src/ui/ui.tsx");

before(async () => {
  vite = await createServer({
    root: webRoot,
    logLevel: "silent",
    server: { middlewareMode: true },
    appType: "custom",
  });
  ui = (await vite.ssrLoadModule("/src/ui/ui.tsx")) as typeof import("../src/ui/ui.tsx");
});

after(async () => {
  await vite?.close();
});

describe("Switch visible label and a11y semantics", () => {
  test("renders visible label linked via htmlFor without duplicate aria-label", () => {
    const html = renderToStaticMarkup(
      React.createElement(ui.Switch, {
        checked: false,
        onChange: () => {},
        label: "需要登录才能访问",
        hint: "开启后，对方必须登录本站账号才能打开分享",
      }),
    );
    const idMatch = html.match(/<button id="([^"]+)"[^>]*role="switch"/);
    assert.ok(idMatch, `expected switch button with id, got: ${html}`);
    const id = idMatch[1];

    assert.ok(html.includes(`for="${id}"`), "label should reference switch button id via htmlFor");
    assert.ok(html.includes(">需要登录才能访问</label>"), "visible label text should be rendered");
    assert.ok(!html.includes(`aria-label="需要登录才能访问"`), "visible-label switch must not duplicate aria-label");
    assert.ok(html.includes(`aria-describedby="${id}-hint"`), "hint should be associated via aria-describedby");
    assert.ok(html.includes(`id="${id}-hint"`), "hint element should carry the describedby id");
    assert.ok(html.includes("开启后，对方必须登录本站账号才能打开分享"), "hint text should be rendered");
  });

  test("hideLabel renders icon-only switch button with aria-label and no visible text", () => {
    const html = renderToStaticMarkup(
      React.createElement(ui.Switch, {
        checked: true,
        onChange: () => {},
        label: "全部用户",
        hideLabel: true,
      }),
    );
    assert.ok(html.startsWith("<button "), "hideLabel should render bare switch button");
    assert.ok(html.includes(`role="switch"`));
    assert.ok(html.includes(`aria-checked="true"`));
    assert.ok(html.includes(`aria-label="全部用户"`));
    assert.ok(!html.includes("<label"), "hideLabel must not render an inner <label>");
    assert.ok(!html.includes(">全部用户<"), "hideLabel must not render visible text");
  });
});

describe("Field + Select click scope and accessibility", () => {
  test("Field wrapping a direct Select renders a <div> instead of <label> and links aria-labelledby", () => {
    const html = renderToStaticMarkup(
      React.createElement(
        ui.Field,
        { label: "权限", hint: "说明文字" },
        React.createElement(
          ui.Select,
          { value: "download", size: "sm", onChange: () => {} },
          React.createElement("option", { value: "preview" }, "仅预览"),
          React.createElement("option", { value: "download" }, "可下载"),
        ),
      ),
    );
    assert.ok(html.startsWith("<div "), `Field with Select must not wrap in <label>: ${html}`);
    assert.ok(!html.includes("<label"), "Field with Select must not emit <label>");
    const spanId = html.match(/<span id="([^"]+)"[^>]*>权限<\/span>/)?.[1];
    assert.ok(spanId, "Field label span must have an id");
    assert.ok(html.includes(`aria-labelledby="${spanId}"`), "Select combobox must reference Field label id");
    assert.ok(html.includes(`data-size="sm"`));
    assert.ok(html.includes("h-8 rounded-md px-2.5 text-[13px]"), "sm Select must match .ctl-sm scale");
  });

  test("Field wrapping a nested Select inside a flex container still avoids <label>", () => {
    const html = renderToStaticMarkup(
      React.createElement(
        ui.Field,
        { label: "提取码 (PIN)" },
        React.createElement(
          "div",
          { className: "flex items-center gap-2" },
          React.createElement(
            ui.Select,
            { value: "custom", size: "sm", onChange: () => {} },
            React.createElement("option", { value: "custom" }, "自定义"),
          ),
          React.createElement(ui.Input, { ctl: "sm", value: "", onChange: () => {}, "aria-label": "自定义提取码" }),
        ),
      ),
    );
    assert.ok(html.startsWith("<div "), "Field with nested Select must render <div>");
    assert.ok(!html.includes("<label"), "Field with nested Select must not wrap in <label>");
    const spanId = html.match(/<span id="([^"]+)"[^>]*>提取码 \(PIN\)<\/span>/)?.[1];
    assert.ok(spanId);
    assert.ok(html.includes(`aria-labelledby="${spanId}"`));
  });

  test("Field wrapping an Input keeps <label> so clicking the label focuses the input", () => {
    const html = renderToStaticMarkup(
      React.createElement(
        ui.Field,
        { label: "有效天数" },
        React.createElement(ui.Input, { ctl: "sm", value: "7", onChange: () => {} }),
      ),
    );
    assert.ok(html.startsWith("<label "), `Field with Input should preserve <label>: ${html}`);
    assert.ok(html.includes("h-8 rounded-md px-2.5 text-[13px]"), "sm Input must align with sm Select");
  });

  test("explicit aria-label on Select takes precedence over Field aria-labelledby", () => {
    const html = renderToStaticMarkup(
      React.createElement(
        ui.Field,
        { label: "权限" },
        React.createElement(
          ui.Select,
          { value: "download", size: "sm", "aria-label": "自定义名称", onChange: () => {} },
          React.createElement("option", { value: "download" }, "可下载"),
        ),
      ),
    );
    assert.ok(html.includes(`aria-label="自定义名称"`));
    assert.ok(!html.includes("aria-labelledby="));
  });
});

describe("regression guards for share dialogs, existing switches, and motion rules", () => {
  test("existing switches with external visible text opt into hideLabel or avoid outer duplicate label", () => {
    const sharesSrc = readFileSync(new URL("../src/pages/Shares.tsx", import.meta.url), "utf8");
    const tagSrc = readFileSync(new URL("../src/components/TagDialog.tsx", import.meta.url), "utf8");
    const usersSrc = readFileSync(new URL("../src/pages/admin/Users.tsx", import.meta.url), "utf8");

    assert.match(sharesSrc, /<Switch\s+hideLabel\s+checked=\{all\}[^>]*label="全部用户"/);
    assert.match(sharesSrc, /<Switch\s+hideLabel\s+checked=\{!s\.revoked\}/);
    assert.match(tagSrc, /<Switch\s+hideLabel\s+checked=\{blurOn\}[^>]*label="模糊封面"/);
    assert.ok(!/<label[^>]*>[^<]*<Switch/.test(usersSrc), "Users.tsx must not nest Switch inside an outer <label>");
  });

  test("modified files do not introduce forbidden motion classes or easing", () => {
    for (const rel of [
      "../src/ui/ui.tsx",
      "../src/components/ShareDialog.tsx",
      "../src/pages/Shares.tsx",
      "../src/pages/admin/Users.tsx",
      "../src/components/TagDialog.tsx",
    ]) {
      const src = readFileSync(new URL(rel, import.meta.url), "utf8");
      assert.ok(!src.includes("transition-all"), `${rel} must not contain transition-all`);
      assert.ok(!src.includes("animate-pulse"), `${rel} must not contain animate-pulse`);
      assert.ok(!src.includes("cubic-bezier(0.34, 1.56"), `${rel} must not contain overshoot easing`);
    }
  });
});
