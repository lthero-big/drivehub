import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { after, before, describe, test } from "node:test";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer, type ViteDevServer } from "vite";

const webRoot = new URL("..", import.meta.url).pathname;

let vite: ViteDevServer;
let kitSwitch: typeof import("../src/ui/kit-switch.tsx");
let settingsUi: typeof import("../src/ui/settings-ui.tsx");

before(async () => {
  vite = await createServer({
    root: webRoot,
    logLevel: "silent",
    server: { middlewareMode: true },
    appType: "custom",
  });
  kitSwitch = (await vite.ssrLoadModule("/src/ui/kit-switch.tsx")) as typeof import("../src/ui/kit-switch.tsx");
  settingsUi = (await vite.ssrLoadModule("/src/ui/settings-ui.tsx")) as typeof import("../src/ui/settings-ui.tsx");
});

after(async () => {
  await vite?.close();
});

describe("KitSwitch physics and normalization", () => {
  test("normalizePrefsSwitchStyle defaults safely for unknown or empty values", () => {
    assert.equal(kitSwitch.normalizePrefsSwitchStyle(null), "default");
    assert.equal(kitSwitch.normalizePrefsSwitchStyle(undefined), "default");
    assert.equal(kitSwitch.normalizePrefsSwitchStyle(""), "default");
    assert.equal(kitSwitch.normalizePrefsSwitchStyle("original"), "default");
    assert.equal(kitSwitch.normalizePrefsSwitchStyle("glass"), "glass");
    assert.equal(kitSwitch.normalizePrefsSwitchStyle("mono"), "mono");
  });

  test("computeKitDragPosition reproduces 24px travel, 0.5 threshold, and 1/18 rubber-band overshoot", () => {
    const mid = kitSwitch.computeKitDragPosition(0, 12);
    assert.equal(mid.raw, 0.5);
    assert.equal(mid.pos, 0.5);
    assert.equal(mid.fill, 0);

    const pastMid = kitSwitch.computeKitDragPosition(0, 13);
    assert.equal(pastMid.fill, 1);

    const overRight = kitSwitch.computeKitDragPosition(1, 36); // raw = 1 + 1.5 = 2.5, over = 1.5
    assert.equal(overRight.raw, 2.5);
    assert.ok(Math.abs(overRight.pos - (1 + 1.5 / 18)) < 1e-9);
    assert.equal(overRight.fill, 1);

    const overLeft = kitSwitch.computeKitDragPosition(0, -36); // raw = -1.5, over = -1.5
    assert.equal(overLeft.raw, -1.5);
    assert.ok(Math.abs(overLeft.pos - -1.5 / 18) < 1e-9);
    assert.equal(overLeft.fill, 0);
  });

  test("stepKitSpring converges smoothly to target for position (k=860,c=58) and lift (k=1450,c=64)", () => {
    const posState = {
      v: 0,
      to: 1,
      vel: 0,
      k: kitSwitch.KIT_SWITCH_POS_SPRING.k,
      c: kitSwitch.KIT_SWITCH_POS_SPRING.c,
      write: () => {},
    };
    for (let i = 0; i < 60; i++) kitSwitch.stepKitSpring(posState, 1 / 60);
    assert.ok(Math.abs(posState.v - 1) < 1e-3, `expected pos to converge near 1, got ${posState.v}`);
    assert.ok(Math.abs(posState.vel) < 1e-2, `expected vel near 0, got ${posState.vel}`);

    const liftState = {
      v: 0,
      to: 1,
      vel: 0,
      k: kitSwitch.KIT_SWITCH_LIFT_SPRING.k,
      c: kitSwitch.KIT_SWITCH_LIFT_SPRING.c,
      write: () => {},
    };
    for (let i = 0; i < 60; i++) kitSwitch.stepKitSpring(liftState, 1 / 60);
    assert.ok(Math.abs(liftState.v - 1) < 1e-3, `expected lift to converge near 1, got ${liftState.v}`);
  });
});

describe("SettingSwitch kitStyle rendering and a11y semantics", () => {
  test("default kitStyle preserves exact native checkbox markup", () => {
    const html = renderToStaticMarkup(
      React.createElement(settingsUi.SettingSwitch, {
        checked: true,
        onChange: () => {},
        label: "原地打开文件",
      }),
    );
    assert.ok(html.startsWith("<input "), `expected native input, got: ${html}`);
    assert.ok(html.includes(`type="checkbox"`));
    assert.ok(html.includes(`role="switch"`));
    assert.ok(html.includes(`aria-label="原地打开文件"`));
    assert.ok(html.includes(`class="dh-switch-native"`));
    assert.ok(!html.includes("data-kit-switch"));
  });

  test("glass and mono kitStyle render role=switch button with complete layer structure and disabled semantics", () => {
    for (const style of ["glass", "mono"] as const) {
      const html = renderToStaticMarkup(
        React.createElement(settingsUi.SettingSwitch, {
          kitStyle: style,
          checked: true,
          disabled: true,
          onChange: () => {},
          label: "图片悬停预览",
        }),
      );
      assert.ok(html.startsWith("<button "), `expected button for ${style}, got: ${html}`);
      assert.ok(html.includes(`type="button"`));
      assert.ok(html.includes(`role="switch"`));
      assert.ok(html.includes(`aria-checked="true"`));
      assert.ok(html.includes(`aria-label="图片悬停预览"`));
      assert.ok(html.includes(`disabled=""`));
      assert.ok(html.includes(`data-kit-style="${style}"`));
      for (const cls of [
        "dh-kit-sw-track",
        "dh-kit-sw-fill",
        "dh-kit-sw-thumb",
        "dh-kit-sw-lens",
        "dh-kit-sw-inset",
        "dh-kit-sw-face",
        "dh-kit-sw-caustic",
        "dh-kit-sw-rim",
      ]) {
        assert.ok(html.includes(cls), `${style} switch missing layer .${cls}`);
      }
    }
  });

  test("card variant with kitStyle keeps htmlFor label association", () => {
    const html = renderToStaticMarkup(
      React.createElement(settingsUi.SettingSwitch, {
        variant: "card",
        kitStyle: "glass",
        checked: false,
        onChange: () => {},
        label: "开启功能",
        description: "立即生效",
      }),
    );
    const idMatch = html.match(/<button[^>]*role="switch"[^>]*id="([^"]+)"/);
    assert.ok(idMatch, `expected kit switch button with id: ${html}`);
    assert.ok(html.includes(`for="${idMatch[1]}"`));
    assert.ok(html.includes(`aria-describedby="${idMatch[1]}-desc"`));
  });
});

describe("CSS isolation, license retention, and scope guards", () => {
  test("kit-switch CSS is strictly scoped and does not override host :root tokens", () => {
    const css = readFileSync(new URL("../src/ui/kit-switch.css", import.meta.url), "utf8");
    const cssNoComments = css.replace(/\/\*[\s\S]*?\*\//g, "");
    const tsx = readFileSync(new URL("../src/ui/kit-switch.tsx", import.meta.url), "utf8");

    assert.ok(!cssNoComments.includes(":root"), "kit-switch.css must not declare global :root tokens");
    assert.ok(!cssNoComments.includes("data-glass-theme"), "kit-switch.css should bridge to DriveHub [data-theme=dark]");
    assert.ok(css.includes('[data-theme="dark"] button.dh-kit-switch[data-kit-style="glass"]'));
    assert.ok(css.includes('[data-theme="dark"] button.dh-kit-switch[data-kit-style="mono"]'));
    assert.ok(css.includes("MIT License") && css.includes("Kelvin Zhang"), "MIT license must be retained in CSS");
    assert.ok(tsx.includes("MIT License") && tsx.includes("Kelvin Zhang"), "MIT license must be retained in TSX");
    assert.ok(!css.includes("transition-all") && !tsx.includes("transition-all"));
    assert.ok(!css.includes("animate-pulse") && !tsx.includes("animate-pulse"));
    assert.ok(!css.includes("cubic-bezier(0.34, 1.56") && !tsx.includes("cubic-bezier(0.34, 1.56"));
  });

  test("Account.tsx wires all 4 preference switches to kitStyle", () => {
    const accountSrc = readFileSync(new URL("../src/pages/Account.tsx", import.meta.url), "utf8");
    const matches = accountSrc.match(/<SettingSwitch\s+kitStyle=\{switchStyle\}/g) ?? [];
    assert.equal(matches.length, 4, `expected 4 SettingSwitch instances in Account.tsx, got ${matches.length}`);
  });
});
