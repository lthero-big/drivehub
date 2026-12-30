import type { FsItem, Me } from "./api";

export const ROOM_LOCATION_ERROR = "请选择一个具体的网盘或文件夹";
export const ROOM_DESCRIPTION = "创建一个临时文件夹，对方打开链接就能上传或下载，到期自动删除";

export function normalizeRoomPath(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) return "";
  const segs = trimmed.split("/").filter(Boolean);
  return segs.length ? `/${segs.join("/")}` : "/";
}

/** True when a non-admin account has a configured root directory (`Principal::map_in` maps `/` to it). */
export function hasUserRoot(
  me: Pick<Me, "role" | "root_path"> | null | undefined,
  isAdmin?: boolean,
): boolean {
  if (!me) return false;
  if (isAdmin ?? me.role === "admin") return false;
  return (me.root_path ?? "").replace(/^\/+|\/+$/g, "").length > 0;
}

/**
 * Picks the default drop-room parent folder:
 * - Jailed account (`allowRoot` or `/` already resolves inside a mount): `"/"`
 * - Otherwise: first listed, enabled, writable local (`fs`) mount from `/api/fs/list?path=/`
 * - None available: `""` (unselected)
 */
export function pickDefaultRoomParent(
  items: Pick<FsItem, "path" | "is_dir" | "mount_kind" | "read_only">[],
  allowRoot: boolean,
  listMountKind?: string | null,
): string {
  if (allowRoot || Boolean(listMountKind)) return "/";
  const local = items.find((i) => i.is_dir && i.mount_kind === "fs" && i.read_only !== true);
  return local ? normalizeRoomPath(local.path) : "";
}

export type RoomParentCheck = { ok: true; path: string } | { ok: false; error: string };

export function validateRoomParent(parent: string, allowRoot: boolean): RoomParentCheck {
  const path = normalizeRoomPath(parent);
  if (!path || (path === "/" && !allowRoot)) {
    return { ok: false, error: ROOM_LOCATION_ERROR };
  }
  return { ok: true, path };
}

export type CreateRoomForm = {
  parent: string;
  allowRoot: boolean;
  name: string;
  hours: string;
  usePin: boolean;
  pin: string;
  allowUp: boolean;
  allowDl: boolean;
  visits: string;
  maxUp: string;
  maxMb: string;
};

export type CreateRoomPayloadResult =
  | { ok: true; body: Record<string, unknown> }
  | { ok: false; error: string };

export function buildCreateRoomBody(f: CreateRoomForm): CreateRoomPayloadResult {
  const checked = validateRoomParent(f.parent, f.allowRoot);
  if (!checked.ok) return checked;
  return {
    ok: true,
    body: {
      room: true,
      paths: [checked.path],
      name: f.name || null,
      ...(f.hours ? { expires_in_secs: Math.round(Number(f.hours) * 3600) } : {}),
      ...(f.usePin ? (f.pin ? { pin: f.pin } : { random_pin: true }) : {}),
      allow_upload: f.allowUp,
      allow_download: f.allowDl,
      max_visits: f.visits ? Number(f.visits) : null,
      max_uploads: f.maxUp ? Number(f.maxUp) : null,
      max_bytes: f.maxMb ? Math.round(Number(f.maxMb) * 2 ** 20) : null,
    },
  };
}
