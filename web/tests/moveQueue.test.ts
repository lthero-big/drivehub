import test from "node:test";
import assert from "node:assert/strict";
import { createMoveQueue } from "../src/lib/dragLogic.ts";

const tick = (ms = 5) => new Promise((r) => setTimeout(r, ms));

test("enqueue hides items immediately, enforces per-mount concurrency=1, and settles once across multiple batches", async () => {
  let activeSameMount = 0;
  let maxActiveSameMount = 0;
  const resolvers: (() => void)[] = [];
  const itemDonePaths: string[] = [];
  const settledEvents: { succeeded: string[]; failedCount: number }[] = [];

  const q = createMoveQueue({
    execMove: () => {
      activeSameMount++;
      maxActiveSameMount = Math.max(maxActiveSameMount, activeSameMount);
      return new Promise((resolve) => {
        resolvers.push(() => {
          activeSameMount--;
          resolve({});
        });
      });
    },
    getTask: async () => ({ status: "done" }),
    onItemDone: (src) => itemDonePaths.push(src),
  });
  q.onSettled((ev) => settledEvents.push({ succeeded: ev.succeeded, failedCount: ev.failed.length }));

  // Batch 1: 2 files on /local
  const b1 = q.enqueue(["/local/a.txt", "/local/b.txt"], "/local/dst");
  assert.equal(b1.length, 2);
  assert.equal(q.hasPending(), true);
  assert.equal(q.getSnapshot().hiddenPaths.has("/local/a.txt"), true);
  assert.equal(q.getSnapshot().hiddenPaths.has("/local/b.txt"), true);
  assert.equal(activeSameMount, 1, "same mount must run at concurrency 1");

  // Batch 2 arrives while Batch 1 is still in flight
  const b2 = q.enqueue(["/local/c.txt"], "/local/dst2");
  assert.equal(b2.length, 1);
  assert.equal(q.getSnapshot().totalCount, 3);
  assert.equal(q.getSnapshot().hiddenPaths.has("/local/c.txt"), true);
  assert.equal(activeSameMount, 1, "same mount stays concurrency 1 across batches");

  // Finish item 1 -> item 2 starts, not yet settled
  resolvers.shift()!();
  await tick();
  assert.equal(q.getSnapshot().doneCount, 1);
  assert.equal(settledEvents.length, 0);
  assert.equal(activeSameMount, 1);

  // Finish item 2 -> item 3 starts, still not settled
  resolvers.shift()!();
  await tick();
  assert.equal(q.getSnapshot().doneCount, 2);
  assert.equal(settledEvents.length, 0);

  // Finish item 3 -> entire queue settles ONCE
  resolvers.shift()!();
  await tick();
  assert.equal(maxActiveSameMount, 1);
  assert.equal(q.hasPending(), false);
  assert.equal(settledEvents.length, 1);
  assert.deepEqual(settledEvents[0], {
    succeeded: ["/local/a.txt", "/local/b.txt", "/local/c.txt"],
    failedCount: 0,
  });
  assert.deepEqual(itemDonePaths, ["/local/a.txt", "/local/b.txt", "/local/c.txt"]);

  // Done paths stay hidden until FileBrowser acknowledges silent refresh
  assert.equal(q.getSnapshot().hiddenPaths.has("/local/a.txt"), true);
  q.acknowledgeDone(settledEvents[0].succeeded);
  assert.equal(q.getSnapshot().hiddenPaths.size, 0);
});

test("different mounts can execute in parallel while each mount stays concurrency=1", async () => {
  let active = 0;
  let maxActive = 0;
  const resolvers: (() => void)[] = [];

  const q = createMoveQueue({
    execMove: () => {
      active++;
      maxActive = Math.max(maxActive, active);
      return new Promise((resolve) => {
        resolvers.push(() => {
          active--;
          resolve({});
        });
      });
    },
    getTask: async () => ({ status: "done" }),
  });

  q.enqueue(["/mountA/1.txt", "/mountA/2.txt"], "/mountA/sub");
  q.enqueue(["/mountB/1.txt"], "/mountB/sub");
  assert.equal(active, 2, "mountA and mountB run concurrently");
  assert.equal(maxActive, 2);

  while (resolvers.length) {
    resolvers.shift()!();
    await tick();
  }
  assert.equal(q.hasPending(), false);
});

test("partial failure restores failed item visibility immediately, continues others, and supports retry", async () => {
  let failSecond = true;
  const settled: number[] = [];

  const q = createMoveQueue({
    execMove: async (src) => {
      if (src.endsWith("b.txt") && failSecond) {
        const err = Object.assign(new Error("permission denied: write"), { status: 403 });
        throw err;
      }
      return {};
    },
    getTask: async () => ({ status: "done" }),
  });
  q.onSettled((ev) => settled.push(ev.failed.length));

  q.enqueue(["/local/a.txt", "/local/b.txt", "/local/c.txt"], "/local/dst");
  await tick(20);

  const snap = q.getSnapshot();
  assert.equal(snap.doneCount, 2);
  assert.equal(snap.errorCount, 1);
  // Succeeded items remain optimistically hidden until silent refresh; failed item is restored immediately!
  assert.equal(snap.hiddenPaths.has("/local/a.txt"), true);
  assert.equal(snap.hiddenPaths.has("/local/c.txt"), true);
  assert.equal(snap.hiddenPaths.has("/local/b.txt"), false, "failed item must be unhidden immediately");
  assert.match(snap.jobs.find((j) => j.src === "/local/b.txt")?.error ?? "", /没有写入权限/);
  assert.deepEqual(settled, [1]);

  // Retry failed item -> hides again and succeeds
  failSecond = false;
  q.retryFailed();
  assert.equal(q.getSnapshot().hiddenPaths.has("/local/b.txt"), true, "retried item hidden immediately");
  await tick(20);

  const afterRetry = q.getSnapshot();
  assert.equal(afterRetry.errorCount, 0);
  assert.equal(afterRetry.doneCount, 3);
  assert.deepEqual(settled, [1, 0]);
});

test("cross-mount task_id polls server task until final done or failed result", async () => {
  const taskStatuses: Record<number, { status: string; error?: string }> = {
    101: { status: "running" },
    102: { status: "running" },
  };
  let nextTaskId = 101;
  const doneItems: string[] = [];

  const q = createMoveQueue({
    execMove: async () => ({ task_id: nextTaskId++ }),
    getTask: async (id) => taskStatuses[id],
    pollIntervalMs: 15,
    onItemDone: (src) => doneItems.push(src),
  });
  q.onSettled(() => {});

  q.enqueue(["/m1/ok.txt", "/m1/bad.txt"], "/m2/target");
  await tick(25);
  assert.equal(q.hasPending(), true, "still pending while server tasks are running");
  assert.equal(q.getSnapshot().hiddenPaths.has("/m1/ok.txt"), true);
  assert.equal(q.getSnapshot().hiddenPaths.has("/m1/bad.txt"), true);

  // Task 101 succeeds, task 102 fails
  taskStatuses[101] = { status: "done" };
  taskStatuses[102] = { status: "failed", error: "quota exceeded" };
  await tick(40);

  const snap = q.getSnapshot();
  assert.equal(q.hasPending(), false);
  assert.equal(snap.doneCount, 1);
  assert.equal(snap.errorCount, 1);
  assert.deepEqual(doneItems, ["/m1/ok.txt"]);
  assert.equal(snap.hiddenPaths.has("/m1/ok.txt"), true);
  assert.equal(snap.hiddenPaths.has("/m1/bad.txt"), false, "failed cross-mount task restores source item");
  assert.equal(snap.jobs.find((j) => j.src === "/m1/bad.txt")?.error, "quota exceeded");
});
