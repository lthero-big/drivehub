// Session-only in-memory singleton store for the Share Folder (clears on reload and logout).
import { useSyncExternalStore } from "react";
import {
  addShareFolderItems,
  removeShareFolderItem,
  syncShareFolderOnDelete,
  syncShareFolderOnMove,
  syncShareFolderOnRename,
  type ShareFolderAddResult,
  type ShareFolderItem,
} from "./shareFolderLogic";

export * from "./shareFolderLogic";

let items: ShareFolderItem[] = [];
const listeners = new Set<() => void>();

function emit() {
  listeners.forEach((fn) => fn());
}

export const shareFolder = {
  get(): ShareFolderItem[] {
    return items;
  },
  subscribe(fn: () => void): () => void {
    listeners.add(fn);
    return () => void listeners.delete(fn);
  },
  add(incoming: readonly ShareFolderItem[]): ShareFolderAddResult {
    const res = addShareFolderItems(items, incoming);
    if (res.added.length > 0) {
      items = res.next;
      emit();
    }
    return res;
  },
  remove(path: string): void {
    const next = removeShareFolderItem(items, path);
    if (next.length !== items.length) {
      items = next;
      emit();
    }
  },
  clear(): void {
    if (items.length === 0) return;
    items = [];
    emit();
  },
  onDelete(deletedPaths: readonly string[]): void {
    const next = syncShareFolderOnDelete(items, deletedPaths);
    if (next.length !== items.length) {
      items = next;
      emit();
    }
  },
  onMove(srcPath: string, dstPath: string): void {
    const next = syncShareFolderOnMove(items, srcPath, dstPath);
    const changed =
      next.length !== items.length ||
      next.some((it, idx) => it.path !== items[idx]?.path || it.name !== items[idx]?.name);
    if (changed) {
      items = next;
      emit();
    }
  },
  onRename(oldPath: string, newName: string): void {
    const next = syncShareFolderOnRename(items, oldPath, newName);
    const changed =
      next.length !== items.length ||
      next.some((it, idx) => it.path !== items[idx]?.path || it.name !== items[idx]?.name);
    if (changed) {
      items = next;
      emit();
    }
  },
};

export function useShareFolder(): ShareFolderItem[] {
  return useSyncExternalStore(shareFolder.subscribe, shareFolder.get);
}
