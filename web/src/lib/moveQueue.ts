// Singleton move queue wired to DriveHub's API client, tabs/favorites cleanup,
// beforeunload guard, and React's useSyncExternalStore.
import { useSyncExternalStore } from "react";
import { ApiError, client, ok } from "./api";
import { createMoveQueue, type MoveQueueSnapshot } from "./dragLogic";
import { favorites } from "./favs";
import { shareFolder } from "./shareFolder";
import { tabs } from "./tabs";
import { baseName, errMsg } from "./util";

export type {
  MoveJob,
  MoveQueueController,
  MoveQueueDeps,
  MoveQueueSnapshot,
  MoveSettledEvent,
  MoveStatus,
} from "./dragLogic";

export const moveQueue = createMoveQueue({
  execMove: (src, dst) => ok(client.POST("/api/fs/move", { body: { src, dst } })),
  getTask: (id) => ok(client.GET("/api/tasks/{id}", { params: { path: { id } } })),
  pollIntervalMs: 1500,
  onItemDone: (src, dst) => {
    tabs.forget([src]);
    favorites.forget([src]);
    shareFolder.onMove(src, dst);
  },
  formatError: (e, dstDir) =>
    e instanceof ApiError && e.status === 403
      ? `没有写入权限，无法移动到「${baseName(dstDir)}」`
      : errMsg(e),
});

if (typeof window !== "undefined") {
  window.addEventListener("beforeunload", (e) => {
    if (!moveQueue.hasPending()) return;
    e.preventDefault();
    e.returnValue = "";
  });
}

export function useMoveQueue(): MoveQueueSnapshot {
  return useSyncExternalStore(moveQueue.subscribe, moveQueue.getSnapshot);
}
