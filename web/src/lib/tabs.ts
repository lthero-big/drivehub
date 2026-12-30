// Open-file tabs (VS Code style): a small external store persisted in localStorage.
import { useSyncExternalStore } from "react";
import type { FsItem } from "./api";
import { prefs } from "./prefs";

export type Tab = Pick<FsItem, "path" | "name" | "size" | "modified_unix"> & { is_dir: false };
type State = { tabs: Tab[]; active: string | null };
const KEY = "dh_tabs";
const MAX = 20;

function load(): State {
  try {
    const s = JSON.parse(localStorage.getItem(KEY) ?? "") as State;
    if (Array.isArray(s.tabs)) return { tabs: s.tabs.slice(0, MAX), active: s.tabs.some((t) => t.path === s.active) ? s.active : null };
  } catch {
    /* ignore */
  }
  return { tabs: [], active: null };
}

let state = load();
const subs = new Set<() => void>();
function set(next: State) {
  state = next;
  localStorage.setItem(KEY, JSON.stringify(state));
  subs.forEach((f) => f());
}

export const parentOf = (p: string) => p.slice(0, p.lastIndexOf("/")) || "/";

export const tabs = {
  get: () => state,
  subscribe(f: () => void) {
    subs.add(f);
    return () => void subs.delete(f);
  },
  /** Opens a file. With the "open in place" preference (or `inPlace`), the active tab (or, from
   *  the folder view, the last opened tab) is replaced instead of adding a new one. */
  open(i: FsItem, inPlace = prefs.get().openInPlace) {
    const t: Tab = { path: i.path, name: i.name, size: i.size, modified_unix: i.modified_unix, is_dir: false };
    const has = state.tabs.some((x) => x.path === i.path);
    if (inPlace && !has && state.tabs.length) {
      const target = state.active ?? state.tabs[state.tabs.length - 1].path;
      return set({ tabs: state.tabs.map((x) => (x.path === target ? t : x)), active: i.path });
    }
    set({ tabs: has ? state.tabs.map((x) => (x.path === i.path ? t : x)) : [...state.tabs, t].slice(-MAX), active: i.path });
  },
  /**
   * Replace a specific tab (`oldPath`) in-place without disturbing the user's currently active tab
   * when `oldPath` is in the background (e.g. background audio playlist advancing to the next track).
   * When `oldPath` is the active tab, keeps it active on the new file.
   */
  replaceTab(oldPath: string, i: FsItem) {
    const idx = state.tabs.findIndex((x) => x.path === oldPath);
    if (idx < 0) return;
    const t: Tab = { path: i.path, name: i.name, size: i.size, modified_unix: i.modified_unix, is_dir: false };
    const wasActive = state.active === oldPath;
    if (oldPath === i.path) {
      return set({ tabs: state.tabs.map((x) => (x.path === oldPath ? t : x)), active: state.active });
    }
    const existingIdx = state.tabs.findIndex((x) => x.path === i.path);
    let nextTabs: Tab[];
    if (existingIdx >= 0) {
      // Target file already has a tab: update it and drop the replaced background tab to avoid duplicates.
      nextTabs = state.tabs.filter((x) => x.path !== oldPath).map((x) => (x.path === i.path ? t : x));
    } else {
      nextTabs = state.tabs.map((x) => (x.path === oldPath ? t : x));
    }
    set({ tabs: nextTabs, active: wasActive ? t.path : state.active });
  },
  activate(path: string | null) {
    if (state.active !== path) set({ ...state, active: path });
  },
  close(path: string) {
    const i = state.tabs.findIndex((t) => t.path === path);
    if (i < 0) return;
    const rest = state.tabs.filter((t) => t.path !== path);
    let active = state.active;
    if (active === path) active = rest.length ? rest[Math.min(i, rest.length - 1)].path : null;
    set({ tabs: rest, active });
  },
  closeOthers(path: string) {
    set({ tabs: state.tabs.filter((t) => t.path === path), active: path });
  },
  closeAll() {
    set({ tabs: [], active: null });
  },
  /** Keep tabs in sync after rename / move / delete. */
  forget(paths: string[]) {
    const gone = (p: string) => paths.some((x) => p === x || p.startsWith(x + "/"));
    if (!state.tabs.some((t) => gone(t.path))) return;
    const rest = state.tabs.filter((t) => !gone(t.path));
    set({ tabs: rest, active: state.active && gone(state.active) ? null : state.active });
  },
};

export function useTabs(): State {
  return useSyncExternalStore(tabs.subscribe, tabs.get);
}
