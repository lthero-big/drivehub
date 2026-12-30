import type { Route } from "./routeRules";

export type AdminNavId =
  | "dashboard"
  | "mounts"
  | "users"
  | "groups"
  | "roles"
  | "acl"
  | "audit"
  | "update"
  | "ai"
  | "access"
  | "service";

export type AdminNavItem = {
  id: AdminNavId;
  label: string;
  href: string;
  /** `null` means admin-only (`isAdmin`); string means `isAdmin || caps.includes(cap)`. */
  cap: string | null;
  /** Whether this entry carries the update-available indicator dot. */
  showUpdateDot?: boolean;
};

/** Single source of truth for admin sidebar entries (shared by expanded sidebar and collapsed popover menu). */
export const ADMIN_NAV_ITEMS: readonly AdminNavItem[] = [
  { id: "dashboard", label: "仪表盘", href: "#/admin/dashboard", cap: null },
  { id: "mounts", label: "挂载点", href: "#/admin/mounts", cap: "admin_mounts" },
  { id: "users", label: "用户", href: "#/admin/users", cap: "admin_users" },
  { id: "groups", label: "用户组", href: "#/admin/groups", cap: "admin_groups" },
  { id: "roles", label: "角色", href: "#/admin/roles", cap: "admin_roles" },
  { id: "acl", label: "目录权限", href: "#/admin/acl", cap: "admin_acl" },
  { id: "audit", label: "审计日志", href: "#/admin/audit", cap: "admin_audit" },
  { id: "update", label: "系统更新", href: "#/admin/update", cap: null, showUpdateDot: true },
  { id: "ai", label: "AI 中心", href: "#/admin/ai", cap: "admin_settings" },
  { id: "access", label: "注册与登录", href: "#/admin/access", cap: "admin_settings" },
  { id: "service", label: "服务状态", href: "#/admin/service", cap: "admin_settings" },
];

export function canSeeAdminNavItem(
  item: Pick<AdminNavItem, "cap">,
  isAdmin: boolean,
  caps: readonly string[] = [],
): boolean {
  if (isAdmin) return true;
  return item.cap !== null && caps.includes(item.cap);
}

export function getVisibleAdminNavItems(isAdmin: boolean, caps: readonly string[] = []): AdminNavItem[] {
  return ADMIN_NAV_ITEMS.filter((item) => canSeeAdminNavItem(item, isAdmin, caps));
}

export function isAdminNavItemActive(
  item: Pick<AdminNavItem, "id">,
  route: Pick<Route, "name" | "rest">,
): boolean {
  if (route.name !== "admin") return false;
  const rest = route.rest.replace(/\/+$/, "");
  if (item.id === "dashboard") return rest === "" || rest === "dashboard";
  if (item.id === "ai") return rest === "ai" || rest.startsWith("ai/");
  return rest === item.id;
}

export function isAnyAdminNavItemActive(
  items: readonly Pick<AdminNavItem, "id">[],
  route: Pick<Route, "name" | "rest">,
): boolean {
  return items.some((item) => isAdminNavItemActive(item, route));
}

export function hasAdminUpdateIndicator(
  items: readonly Pick<AdminNavItem, "showUpdateDot">[],
  updateAvailable?: boolean,
): boolean {
  return Boolean(updateAvailable) && items.some((item) => item.showUpdateDot);
}
