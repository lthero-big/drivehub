import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, test } from "node:test";
import {
  ADMIN_NAV_ITEMS,
  canSeeAdminNavItem,
  getVisibleAdminNavItems,
  hasAdminUpdateIndicator,
  isAdminNavItemActive,
  isAnyAdminNavItemActive,
} from "../src/lib/adminNav.ts";
import { canAccessAdminRoute, parseHash } from "../src/lib/routeRules.ts";

describe("admin navigation permission filtering (RHEA-924)", () => {
  test("full admin sees all 11 admin entries in canonical order", () => {
    const items = getVisibleAdminNavItems(true, []);
    assert.deepEqual(
      items.map((item) => item.id),
      ["dashboard", "mounts", "users", "groups", "roles", "acl", "audit", "update", "ai", "access", "service"],
    );
    assert.deepEqual(
      items.map((item) => item.label),
      ["仪表盘", "挂载点", "用户", "用户组", "角色", "目录权限", "审计日志", "系统更新", "AI 中心", "注册与登录", "服务状态"],
    );
  });

  test("user without admin role or admin caps sees no admin entries", () => {
    assert.deepEqual(getVisibleAdminNavItems(false, []), []);
    assert.deepEqual(getVisibleAdminNavItems(false, ["unrelated_cap"]), []);
  });

  test("delegated admin caps only expose matching admin pages", () => {
    assert.deepEqual(
      getVisibleAdminNavItems(false, ["admin_mounts"]).map((i) => i.id),
      ["mounts"],
    );
    assert.deepEqual(
      getVisibleAdminNavItems(false, ["admin_users", "admin_audit"]).map((i) => i.id),
      ["users", "audit"],
    );
    assert.deepEqual(
      getVisibleAdminNavItems(false, ["admin_settings"]).map((i) => i.id),
      ["ai", "access", "service"],
    );
    assert.deepEqual(
      getVisibleAdminNavItems(false, ["admin_mounts", "admin_groups", "admin_roles", "admin_acl"]).map((i) => i.id),
      ["mounts", "groups", "roles", "acl"],
    );
  });

  test("admin-only pages (dashboard and update) are hidden for delegated non-admins", () => {
    const allDelegatedCaps = [
      "admin_mounts",
      "admin_users",
      "admin_groups",
      "admin_roles",
      "admin_acl",
      "admin_audit",
      "admin_settings",
    ];
    const items = getVisibleAdminNavItems(false, allDelegatedCaps);
    assert.equal(items.some((i) => i.id === "dashboard"), false);
    assert.equal(items.some((i) => i.id === "update"), false);
    assert.equal(items.length, 9);
  });

  test("admin nav visibility stays aligned with route permission checks", () => {
    const capSets: Array<[boolean, string[]]> = [
      [true, []],
      [false, []],
      [false, ["admin_mounts"]],
      [false, ["admin_users", "admin_roles"]],
      [false, ["admin_settings"]],
      [false, ["admin_acl", "admin_audit", "admin_groups"]],
    ];
    for (const [isAdmin, caps] of capSets) {
      for (const item of ADMIN_NAV_ITEMS) {
        const rest = item.href.replace(/^#\/admin\/?/, "");
        assert.equal(
          canSeeAdminNavItem(item, isAdmin, caps),
          canAccessAdminRoute(rest, isAdmin, caps),
          `mismatch for ${item.id} with isAdmin=${isAdmin} caps=${caps.join(",")}`,
        );
      }
    }
  });
});

describe("admin navigation active state & update indicator (RHEA-924)", () => {
  test("dashboard matches both #/admin and #/admin/dashboard", () => {
    const dashboard = ADMIN_NAV_ITEMS.find((i) => i.id === "dashboard")!;
    assert.equal(isAdminNavItemActive(dashboard, parseHash("#/admin")), true);
    assert.equal(isAdminNavItemActive(dashboard, parseHash("#/admin/")), true);
    assert.equal(isAdminNavItemActive(dashboard, parseHash("#/admin/dashboard")), true);
    assert.equal(isAdminNavItemActive(dashboard, parseHash("#/admin/mounts")), false);
    assert.equal(isAdminNavItemActive(dashboard, parseHash("#/files")), false);
  });

  test("AI center matches #/admin/ai and nested #/admin/ai/* tabs", () => {
    const ai = ADMIN_NAV_ITEMS.find((i) => i.id === "ai")!;
    assert.equal(isAdminNavItemActive(ai, parseHash("#/admin/ai")), true);
    assert.equal(isAdminNavItemActive(ai, parseHash("#/admin/ai/models")), true);
    assert.equal(isAdminNavItemActive(ai, parseHash("#/admin/ai/logs")), true);
    assert.equal(isAdminNavItemActive(ai, parseHash("#/admin/ai-other")), false);
    assert.equal(isAdminNavItemActive(ai, parseHash("#/admin/access")), false);
  });

  test("each admin entry activates only on its own route (including trailing slash)", () => {
    for (const item of ADMIN_NAV_ITEMS) {
      const route = parseHash(item.href);
      const trailingRoute = parseHash(item.href + "/");
      assert.equal(isAdminNavItemActive(item, route), true, `${item.id} should be active on ${item.href}`);
      assert.equal(isAdminNavItemActive(item, trailingRoute), true, `${item.id} should be active on ${item.href}/`);
      for (const other of ADMIN_NAV_ITEMS) {
        if (other.id === item.id) continue;
        assert.equal(
          isAdminNavItemActive(other, route),
          false,
          `${other.id} must not be active on ${item.href}`,
        );
      }
    }
  });

  test("isAnyAdminNavItemActive reflects whether current route is within visible admin entries", () => {
    const fullAdmin = getVisibleAdminNavItems(true, []);
    const mountsOnly = getVisibleAdminNavItems(false, ["admin_mounts"]);
    const settingsOnly = getVisibleAdminNavItems(false, ["admin_settings"]);

    assert.equal(isAnyAdminNavItemActive(fullAdmin, parseHash("#/admin")), true);
    assert.equal(isAnyAdminNavItemActive(fullAdmin, parseHash("#/admin/ai/models")), true);
    assert.equal(isAnyAdminNavItemActive(fullAdmin, parseHash("#/admin/update")), true);
    assert.equal(isAnyAdminNavItemActive(fullAdmin, parseHash("#/files")), false);
    assert.equal(isAnyAdminNavItemActive(fullAdmin, parseHash("#/account")), false);

    assert.equal(isAnyAdminNavItemActive(mountsOnly, parseHash("#/admin/mounts")), true);
    assert.equal(isAnyAdminNavItemActive(mountsOnly, parseHash("#/admin/users")), false);

    assert.equal(isAnyAdminNavItemActive(settingsOnly, parseHash("#/admin/ai/logs")), true);
    assert.equal(isAnyAdminNavItemActive(settingsOnly, parseHash("#/admin/access")), true);
    assert.equal(isAnyAdminNavItemActive(settingsOnly, parseHash("#/admin/service")), true);
    assert.equal(isAnyAdminNavItemActive(settingsOnly, parseHash("#/admin/update")), false);
  });

  test("update indicator appears only when updateAvailable and update entry is visible", () => {
    const fullAdmin = getVisibleAdminNavItems(true, []);
    const settingsOnly = getVisibleAdminNavItems(false, ["admin_settings"]);

    assert.equal(hasAdminUpdateIndicator(fullAdmin, true), true);
    assert.equal(hasAdminUpdateIndicator(fullAdmin, false), false);
    assert.equal(hasAdminUpdateIndicator(fullAdmin, undefined), false);
    assert.equal(hasAdminUpdateIndicator(settingsOnly, true), false);
    assert.equal(hasAdminUpdateIndicator([], true), false);
  });
});

describe("collapsed sidebar implementation guards (RHEA-924)", () => {
  test("modified files contain no forbidden motion classes or overshoot easing", () => {
    for (const rel of [
      "../src/lib/adminNav.ts",
      "../src/components/Layout.tsx",
      "../src/ui/ui.tsx",
      "../src/index.css",
    ]) {
      const src = readFileSync(new URL(rel, import.meta.url), "utf8");
      assert.ok(!src.includes("transition-all"), `${rel} must not contain transition-all`);
      assert.ok(!src.includes("animate-pulse"), `${rel} must not contain animate-pulse`);
      assert.ok(!src.includes("cubic-bezier(0.34, 1.56"), `${rel} must not contain overshoot easing`);
    }
  });

  test("usePopoverPos preserves maxHeight & scrollTop during measurement and MenuItem keeps default text color", () => {
    const uiSrc = readFileSync(new URL("../src/ui/ui.tsx", import.meta.url), "utf8");
    assert.ok(uiSrc.includes("const prevMaxHeight = el.style.maxHeight;"), "usePopoverPos must save maxHeight before measuring");
    assert.ok(uiSrc.includes("const prevScrollTop = el.scrollTop;"), "usePopoverPos must save scrollTop before measuring");
    assert.ok(uiSrc.includes("el.style.maxHeight = prevMaxHeight;"), "usePopoverPos must restore maxHeight after measuring");
    assert.ok(uiSrc.includes("el.scrollTop = prevScrollTop;"), "usePopoverPos must restore scrollTop after measuring");
    const menuItemBlock = uiSrc.slice(uiSrc.indexOf("export function MenuItem("), uiSrc.indexOf("export function Progress("));
    assert.ok(!menuItemBlock.includes("text-fg-2"), "default MenuItem must inherit body text color, not override with text-fg-2");
  });
});
