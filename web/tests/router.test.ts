import assert from "node:assert/strict";
import { describe, test } from "node:test";
import {
  canAccessAdminRoute,
  legacyAdminRedirect,
  legacyRouteRedirect,
  parseHash,
} from "../src/lib/routeRules.ts";

describe("legacy admin settings redirects", () => {
  const cases: Array<[string, string]> = [
    ["#/admin/settings", "#/admin/access"],
    ["#/admin/settings/", "#/admin/access"],
    ["#/admin/settings/access", "#/admin/access"],
    ["#/admin/settings/access/", "#/admin/access"],
    ["#/admin/settings/service", "#/admin/service"],
    ["#/admin/settings/ai", "#/admin/ai/models"],
    ["#/admin/settings/update", "#/admin/update"],
    ["#/admin/settings/unknown", "#/admin/access"],
  ];

  for (const [from, to] of cases) {
    test(`${from} redirects to ${to}`, () => {
      const route = parseHash(from);
      assert.equal(legacyRouteRedirect(route), to);
      // Destination itself must NOT redirect again (prevents redirect loops)
      assert.equal(legacyRouteRedirect(parseHash(to)), null);
    });
  }

  test("canonical admin and non-admin routes do not redirect", () => {
    const stay = [
      "#/admin",
      "#/admin/dashboard",
      "#/admin/mounts",
      "#/admin/users",
      "#/admin/groups",
      "#/admin/roles",
      "#/admin/acl",
      "#/admin/audit",
      "#/admin/update",
      "#/admin/ai",
      "#/admin/ai/models",
      "#/admin/ai/logs",
      "#/admin/access",
      "#/admin/service",
      "#/files",
      "#/account",
      "#/account/security",
      "#/search?q=settings",
    ];
    for (const hash of stay) {
      assert.equal(legacyRouteRedirect(parseHash(hash)), null, `should not redirect ${hash}`);
    }
    assert.equal(legacyAdminRedirect("access"), null);
    assert.equal(legacyAdminRedirect("service"), null);
    assert.equal(legacyAdminRedirect("update"), null);
    assert.equal(legacyAdminRedirect("ai/models"), null);
  });
});

describe("admin route permission guard", () => {
  const allRoutes = [
    "",
    "dashboard",
    "mounts",
    "users",
    "groups",
    "roles",
    "acl",
    "audit",
    "update",
    "ai",
    "ai/models",
    "ai/logs",
    "access",
    "service",
  ];

  test("admin can access every admin route", () => {
    for (const rest of allRoutes) {
      assert.equal(canAccessAdminRoute(rest, true, []), true, `admin should access ${rest}`);
    }
  });

  test("admin_settings-only user can access access/service/ai but not update or other admin routes", () => {
    const caps = ["admin_settings"];
    for (const rest of ["access", "service", "ai", "ai/models", "ai/logs"]) {
      assert.equal(canAccessAdminRoute(rest, false, caps), true, `admin_settings should access ${rest}`);
    }
    for (const rest of ["", "dashboard", "update", "mounts", "users", "groups", "roles", "acl", "audit"]) {
      assert.equal(canAccessAdminRoute(rest, false, caps), false, `admin_settings must be denied ${rest}`);
    }
  });

  test("other delegated admin cap cannot access access/service/ai/update", () => {
    const caps = ["admin_users"];
    assert.equal(canAccessAdminRoute("users", false, caps), true);
    for (const rest of ["access", "service", "ai", "ai/models", "update", "dashboard", ""]) {
      assert.equal(canAccessAdminRoute(rest, false, caps), false, `admin_users must be denied ${rest}`);
    }
  });

  test("regular user without admin caps is denied all admin routes", () => {
    for (const rest of allRoutes) {
      assert.equal(canAccessAdminRoute(rest, false, []), false, `regular user must be denied ${rest}`);
    }
  });
});
