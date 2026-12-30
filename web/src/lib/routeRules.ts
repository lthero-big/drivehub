/** Pure route parsing, legacy admin redirect mapping, and admin route access checks (no DOM/React dependency). */
export type Route = { name: string; rest: string; q: URLSearchParams };

export function parseHash(hash: string): Route {
  const h = hash.replace(/^#\/?/, "");
  const qi = h.indexOf("?");
  const pathPart = qi >= 0 ? h.slice(0, qi) : h;
  const q = new URLSearchParams(qi >= 0 ? h.slice(qi + 1) : "");
  const [name, ...rest] = pathPart.split("/");
  return { name: name || "files", rest: decodeURIComponent(rest.join("/")), q };
}

/** Maps retired `#/admin/settings*` routes to their standalone destinations. Returns `null` for non-legacy routes. */
export function legacyAdminRedirect(rest: string): string | null {
  const trimmed = rest.replace(/\/+$/, "");
  if (trimmed === "settings") return "#/admin/access";
  if (!trimmed.startsWith("settings/")) return null;
  const sub = trimmed.slice("settings/".length).split("/")[0];
  switch (sub) {
    case "":
    case "access":
      return "#/admin/access";
    case "service":
      return "#/admin/service";
    case "ai":
      return "#/admin/ai/models";
    case "update":
      return "#/admin/update";
    default:
      return "#/admin/access";
  }
}

export function legacyRouteRedirect(route: Pick<Route, "name" | "rest">): string | null {
  if (route.name !== "admin") return null;
  return legacyAdminRedirect(route.rest);
}

/** Checks whether the current user is allowed to open `#/admin/<rest>` (matches sidebar visibility rules). */
export function canAccessAdminRoute(rest: string, isAdmin: boolean, caps: readonly string[] = []): boolean {
  if (isAdmin) return true;
  const sub = rest.replace(/\/+$/, "").split("/")[0] || "dashboard";
  switch (sub) {
    case "mounts":
      return caps.includes("admin_mounts");
    case "users":
      return caps.includes("admin_users");
    case "groups":
      return caps.includes("admin_groups");
    case "roles":
      return caps.includes("admin_roles");
    case "acl":
      return caps.includes("admin_acl");
    case "audit":
      return caps.includes("admin_audit");
    case "ai":
    case "access":
    case "service":
      return caps.includes("admin_settings");
    case "update":
    case "dashboard":
    default:
      return false;
  }
}
