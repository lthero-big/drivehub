import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { after, before, describe, test } from "node:test";
import { createServer, type ViteDevServer } from "vite";

const webRoot = new URL("..", import.meta.url).pathname;

let vite: ViteDevServer;
let focusMod: typeof import("../src/lib/dirPickerFocus.ts");

before(async () => {
  vite = await createServer({
    root: webRoot,
    logLevel: "silent",
    server: { middlewareMode: true },
    appType: "custom",
  });
  focusMod = (await vite.ssrLoadModule("/src/lib/dirPickerFocus.ts")) as typeof import("../src/lib/dirPickerFocus.ts");
});

after(async () => {
  await vite?.close();
});

describe("DirPicker path normalization", () => {
  test("normalizes root, trailing slashes, duplicate slashes, and whitespace", () => {
    assert.equal(focusMod.normalizeDirPath(""), "/");
    assert.equal(focusMod.normalizeDirPath("   "), "/");
    assert.equal(focusMod.normalizeDirPath("/"), "/");
    assert.equal(focusMod.normalizeDirPath("///"), "/");
    assert.equal(focusMod.normalizeDirPath("/local/photos/"), "/local/photos");
    assert.equal(focusMod.normalizeDirPath("/local//a/b///"), "/local/a/b");
    assert.equal(focusMod.normalizeDirPath("local/docs/"), "/local/docs");
  });
});

describe("DirPicker focus target resolution", () => {
  test("entering a folder with subfolders focuses the first subfolder", () => {
    const target = focusMod.resolveDirFocusTarget(
      { kind: "enter", dir: "/local/a", seq: 2, viaPointer: false },
      {
        status: "ready",
        dir: "/local/a",
        seq: 2,
        items: [{ path: "/local/a/first" }, { path: "/local/a/second" }],
      },
    );
    assert.deepEqual(target, { type: "dir", path: "/local/a/first" });
  });

  test("entering an empty subfolder focuses the parent-up button", () => {
    const target = focusMod.resolveDirFocusTarget(
      { kind: "enter", dir: "/local/empty", seq: 3, viaPointer: false },
      { status: "ready", dir: "/local/empty", seq: 3, items: [] },
    );
    assert.deepEqual(target, { type: "up" });
  });

  test("opening an empty root keeps focus on the list container", () => {
    const target = focusMod.resolveDirFocusTarget(
      { kind: "open", dir: "/", seq: 1, viaPointer: true },
      { status: "ready", dir: "/", seq: 1, items: [] },
    );
    assert.deepEqual(target, { type: "container" });
  });

  test("returning to parent focuses the exact subfolder just left", () => {
    const target = focusMod.resolveDirFocusTarget(
      { kind: "up", dir: "/local/a", fromDir: "/local/a/second", seq: 4, viaPointer: false },
      {
        status: "ready",
        dir: "/local/a",
        seq: 4,
        items: [{ path: "/local/a/first" }, { path: "/local/a/second" }, { path: "/local/a/third" }],
      },
    );
    assert.deepEqual(target, { type: "dir", path: "/local/a/second" });
  });

  test("returning to root focuses the exact mount/folder just left (even though up button disappears)", () => {
    const target = focusMod.resolveDirFocusTarget(
      { kind: "up", dir: "/", fromDir: "/local", seq: 5, viaPointer: false },
      {
        status: "ready",
        dir: "/",
        seq: 5,
        items: [{ path: "/cloud" }, { path: "/local" }],
      },
    );
    assert.deepEqual(target, { type: "dir", path: "/local" });
  });

  test("returning to parent falls back to first subfolder when left folder no longer exists", () => {
    const target = focusMod.resolveDirFocusTarget(
      { kind: "up", dir: "/local", fromDir: "/local/deleted", seq: 6, viaPointer: false },
      {
        status: "ready",
        dir: "/local",
        seq: 6,
        items: [{ path: "/local/other" }],
      },
    );
    assert.deepEqual(target, { type: "dir", path: "/local/other" });
  });

  test("load failure focuses parent-up button in nested directory and container at root", () => {
    assert.deepEqual(
      focusMod.resolveDirFocusTarget(
        { kind: "enter", dir: "/local/broken", seq: 7, viaPointer: false },
        { status: "error", dir: "/local/broken", seq: 7, error: "network error" },
      ),
      { type: "up" },
    );
    assert.deepEqual(
      focusMod.resolveDirFocusTarget(
        { kind: "open", dir: "/", seq: 8, viaPointer: true },
        { status: "error", dir: "/", seq: 8, error: "network error" },
      ),
      { type: "container" },
    );
  });

  test("ignores stale responses after rapid consecutive directory switches", () => {
    const pending = { kind: "up" as const, dir: "/local", fromDir: "/local/a", seq: 10, viaPointer: false };
    const staleSeqResult = {
      status: "ready" as const,
      dir: "/local/a/b",
      seq: 9,
      items: [{ path: "/local/a/b/c" }],
    };
    assert.equal(focusMod.resolveDirFocusTarget(pending, staleSeqResult), null);

    const mismatchedDirResult = {
      status: "ready" as const,
      dir: "/other",
      seq: 10,
      items: [{ path: "/other/x" }],
    };
    assert.equal(focusMod.resolveDirFocusTarget(pending, mismatchedDirResult), null);
  });
});

describe("DirPicker focus ownership (never stealing user focus)", () => {
  test("never steals focus when user moved focus to Cancel, Confirm, or Close inside the dialog", () => {
    assert.equal(focusMod.shouldApplyDirFocus("in-dialog-other", "open", true), false);
    assert.equal(focusMod.shouldApplyDirFocus("in-dialog-other", "enter", true), false);
    assert.equal(focusMod.shouldApplyDirFocus("in-dialog-other", "up", true), false);
    assert.equal(focusMod.shouldApplyDirFocus("in-dialog-other", "open", false), false);
  });

  test("applies focus when focus stayed in list, on dialog shell, or fell to body", () => {
    for (const loc of ["in-list", "dialog-shell", "body-or-none"] as const) {
      assert.equal(focusMod.shouldApplyDirFocus(loc, "open", true), true);
      assert.equal(focusMod.shouldApplyDirFocus(loc, "enter", true), true);
      assert.equal(focusMod.shouldApplyDirFocus(loc, "up", true), true);
    }
  });

  test("handles fast initial open before Modal autofocus, without stealing focus once user leaves dialog", () => {
    assert.equal(focusMod.shouldApplyDirFocus("outside-dialog", "open", false), true);
    assert.equal(focusMod.shouldApplyDirFocus("outside-dialog", "open", true), false);
    assert.equal(focusMod.shouldApplyDirFocus("outside-dialog", "enter", true), false);
    assert.equal(focusMod.shouldApplyDirFocus("outside-dialog", "up", true), false);
  });

  test("classifyActiveFocus distinguishes list, dialog shell, other dialog controls, body, and outside", () => {
    const body = { contains: () => false } as unknown as Element;
    const docEl = { contains: () => false } as unknown as Element;
    const cancelBtn = { contains: () => false } as unknown as Element;
    const optionBtn = { contains: () => false } as unknown as Element;
    const outsideBtn = { contains: () => false } as unknown as Element;
    const listBox = {
      contains: (el: Element | null) => el === listBox || el === optionBtn,
    } as unknown as Element;
    const dialog = {
      contains: (el: Element | null) =>
        el === dialog || el === listBox || el === optionBtn || el === cancelBtn,
    } as unknown as Element;

    assert.equal(focusMod.classifyActiveFocus(null, listBox, dialog, body, docEl), "body-or-none");
    assert.equal(focusMod.classifyActiveFocus(body, listBox, dialog, body, docEl), "body-or-none");
    assert.equal(focusMod.classifyActiveFocus(listBox, listBox, dialog, body, docEl), "in-list");
    assert.equal(focusMod.classifyActiveFocus(optionBtn, listBox, dialog, body, docEl), "in-list");
    assert.equal(focusMod.classifyActiveFocus(dialog, listBox, dialog, body, docEl), "dialog-shell");
    assert.equal(focusMod.classifyActiveFocus(cancelBtn, listBox, dialog, body, docEl), "in-dialog-other");
    assert.equal(focusMod.classifyActiveFocus(outsideBtn, listBox, dialog, body, docEl), "outside-dialog");
  });
});

describe("DirPicker roving tabIndex resolution", () => {
  test("prefers active option when valid, otherwise first subfolder, otherwise parent-up, otherwise null", () => {
    const items = [{ path: "/a/1" }, { path: "/a/2" }];
    assert.equal(focusMod.resolveTabbableOptionKey("/a/2", true, items), "/a/2");
    assert.equal(focusMod.resolveTabbableOptionKey(focusMod.UP_OPTION_KEY, true, items), focusMod.UP_OPTION_KEY);
    assert.equal(focusMod.resolveTabbableOptionKey("/a/stale", true, items), "/a/1");
    assert.equal(focusMod.resolveTabbableOptionKey(null, true, items), "/a/1");
    assert.equal(focusMod.resolveTabbableOptionKey(null, true, []), focusMod.UP_OPTION_KEY);
    assert.equal(focusMod.resolveTabbableOptionKey(null, true, null), focusMod.UP_OPTION_KEY);
    assert.equal(focusMod.resolveTabbableOptionKey(null, false, []), null);
    assert.equal(focusMod.resolveTabbableOptionKey(null, false, null), null);
  });
});

describe("DirPicker markup & motion guidelines", () => {
  test("list container is focusable without outline, supports autofocus, and keeps motion rules clean", () => {
    const pickerSrc = readFileSync(new URL("../src/components/DirPicker.tsx", import.meta.url), "utf8");
    const uiSrc = readFileSync(new URL("../src/ui/ui.tsx", import.meta.url), "utf8");

    assert.ok(pickerSrc.includes("tabIndex={-1}"));
    assert.ok(pickerSrc.includes("data-autofocus"));
    assert.ok(pickerSrc.includes("data-dir-up"));
    assert.ok(pickerSrc.includes("outline-none"));
    assert.ok(uiSrc.includes("if (!ref.current || ref.current.contains(document.activeElement)) return;"));

    for (const rel of [
      "../src/lib/dirPickerFocus.ts",
      "../src/components/DirPicker.tsx",
      "../src/ui/ui.tsx",
    ]) {
      const src = readFileSync(new URL(rel, import.meta.url), "utf8");
      assert.ok(!src.includes("transition-all"), `${rel} must not contain transition-all`);
      assert.ok(!src.includes("animate-pulse"), `${rel} must not contain animate-pulse`);
      assert.ok(!src.includes("cubic-bezier(0.34, 1.56"), `${rel} must not contain overshoot easing`);
    }
  });
});
