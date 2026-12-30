export type DirFocusKind = "open" | "enter" | "up";

export type PendingDirFocus = {
  kind: DirFocusKind;
  dir: string;
  fromDir?: string;
  seq: number;
  viaPointer: boolean;
};

export type DirLoadResult =
  | { status: "ready"; dir: string; seq: number; items: readonly { path: string }[] }
  | { status: "error"; dir: string; seq: number; error: string };

export type DirFocusTarget =
  | { type: "dir"; path: string }
  | { type: "up" }
  | { type: "container" };

export type ActiveFocusLocation =
  | "in-list"
  | "dialog-shell"
  | "body-or-none"
  | "in-dialog-other"
  | "outside-dialog";

export const UP_OPTION_KEY = "__up__";

/** Normalize directory paths so comparisons like returning to `fromDir` stay consistent. */
export function normalizeDirPath(path: string): string {
  const trimmed = path.trim();
  if (!trimmed || trimmed === "/") return "/";
  const collapsed = trimmed.replace(/\/+/g, "/").replace(/\/+$/, "");
  if (!collapsed) return "/";
  return collapsed.startsWith("/") ? collapsed : `/${collapsed}`;
}

/** Decide where keyboard focus should land once a directory load settles (ready or error). */
export function resolveDirFocusTarget(
  pending: PendingDirFocus,
  result: DirLoadResult,
): DirFocusTarget | null {
  if (pending.seq !== result.seq || normalizeDirPath(pending.dir) !== normalizeDirPath(result.dir)) {
    return null;
  }

  const currentDir = normalizeDirPath(result.dir);
  const hasUp = currentDir !== "/";

  if (result.status === "ready") {
    if (pending.kind === "up" && pending.fromDir) {
      const targetFrom = normalizeDirPath(pending.fromDir);
      const matched = result.items.find((item) => normalizeDirPath(item.path) === targetFrom);
      if (matched) return { type: "dir", path: matched.path };
    }
    if (result.items.length > 0) {
      return { type: "dir", path: result.items[0].path };
    }
    return hasUp ? { type: "up" } : { type: "container" };
  }

  return hasUp ? { type: "up" } : { type: "container" };
}

/** Classify where `document.activeElement` currently sits relative to the picker list and dialog. */
export function classifyActiveFocus(
  active: Element | null,
  listBox: Element | null,
  dialog: Element | null,
  body: Element | null,
  docEl: Element | null,
): ActiveFocusLocation {
  if (!active || active === body || active === docEl) return "body-or-none";
  if (listBox && (active === listBox || listBox.contains(active))) return "in-list";
  if (dialog && active === dialog) return "dialog-shell";
  if (dialog && dialog.contains(active)) return "in-dialog-other";
  return "outside-dialog";
}

/**
 * Only move focus into the folder list when the user hasn't explicitly moved focus
 * to another dialog control (such as Cancel / Confirm / Close) during loading.
 */
export function shouldApplyDirFocus(
  location: ActiveFocusLocation,
  pendingKind: DirFocusKind,
  focusEnteredDialog: boolean,
): boolean {
  if (location === "in-dialog-other") return false;
  if (location === "in-list" || location === "dialog-shell" || location === "body-or-none") {
    return true;
  }
  return pendingKind === "open" && !focusEnteredDialog;
}

/** Compute the single roving-tabIndex option key so Tab exits the list cleanly to footer actions. */
export function resolveTabbableOptionKey(
  activeKey: string | null,
  hasUp: boolean,
  items: readonly { path: string }[] | null,
): string | null {
  const validKeys: string[] = [];
  if (hasUp) validKeys.push(UP_OPTION_KEY);
  if (items) {
    for (const item of items) validKeys.push(item.path);
  }
  if (validKeys.length === 0) return null;
  if (activeKey && validKeys.includes(activeKey)) return activeKey;
  return items && items.length > 0 ? items[0].path : UP_OPTION_KEY;
}
