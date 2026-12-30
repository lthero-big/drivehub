import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { after, before, describe, test } from "node:test";
import { createServer, type ViteDevServer } from "vite";

const webRoot = new URL("..", import.meta.url).pathname;

let vite: ViteDevServer;
let dropRoom: typeof import("../src/lib/dropRoom.ts");
let util: typeof import("../src/lib/util.ts");

before(async () => {
  vite = await createServer({
    root: webRoot,
    logLevel: "silent",
    server: { middlewareMode: true },
    appType: "custom",
  });
  dropRoom = (await vite.ssrLoadModule("/src/lib/dropRoom.ts")) as typeof import("../src/lib/dropRoom.ts");
  util = (await vite.ssrLoadModule("/src/lib/util.ts")) as typeof import("../src/lib/util.ts");
});

after(async () => {
  await vite?.close();
});

describe("drop-room default location selection", () => {
  test("selects the first writable local fs mount without hardcoding /local", () => {
    const items = [
      { path: "/cloud115", is_dir: true, mount_kind: "p115", read_only: false },
      { path: "/readonly-disk", is_dir: true, mount_kind: "fs", read_only: true },
      { path: "/nas-data", is_dir: true, mount_kind: "fs", read_only: false },
      { path: "/local", is_dir: true, mount_kind: "fs", read_only: false },
    ];
    assert.equal(dropRoom.pickDefaultRoomParent(items, false), "/nas-data");
  });

  test("returns empty string (unselected) when no writable local fs mount exists", () => {
    const items = [
      { path: "/s3", is_dir: true, mount_kind: "s3", read_only: false },
      { path: "/ro-local", is_dir: true, mount_kind: "fs", read_only: true },
    ];
    assert.equal(dropRoom.pickDefaultRoomParent(items, false), "");
    assert.equal(dropRoom.pickDefaultRoomParent([], false), "");
  });

  test("selects / for jailed non-admin accounts and ignores root_path for admins", () => {
    assert.equal(dropRoom.hasUserRoot({ role: "user", root_path: "/local/users/alice" }, false), true);
    assert.equal(dropRoom.hasUserRoot({ role: "user", root_path: "/" }, false), false);
    assert.equal(dropRoom.hasUserRoot({ role: "admin", root_path: "/local/users/admin" }, true), false);
    assert.equal(dropRoom.hasUserRoot({ role: "admin", root_path: "/local/users/admin" }), false);

    assert.equal(dropRoom.pickDefaultRoomParent([], true), "/");
    assert.equal(dropRoom.pickDefaultRoomParent([], false, "fs"), "/");
  });
});

describe("drop-room submission payload and validation", () => {
  const baseForm = {
    name: "资料收集",
    hours: "24",
    usePin: false,
    pin: "",
    allowUp: true,
    allowDl: true,
    visits: "",
    maxUp: "",
    maxMb: "",
  };

  test("submits exact picked mount or subfolder path", () => {
    const res = dropRoom.buildCreateRoomBody({
      ...baseForm,
      parent: "/nas-data/inbox",
      allowRoot: false,
    });
    assert.equal(res.ok, true);
    if (res.ok) {
      assert.deepEqual(res.body.paths, ["/nas-data/inbox"]);
      assert.equal(res.body.room, true);
      assert.equal(res.body.name, "资料收集");
      assert.equal(res.body.expires_in_secs, 86400);
    }
  });

  test("rejects empty or virtual root / when unjailed with Chinese prompt", () => {
    for (const parent of ["", "   ", "/", "///"]) {
      const res = dropRoom.buildCreateRoomBody({
        ...baseForm,
        parent,
        allowRoot: false,
      });
      assert.equal(res.ok, false);
      if (!res.ok) {
        assert.equal(res.error, "请选择一个具体的网盘或文件夹");
      }
    }
  });

  test("allows / when account has a configured root directory", () => {
    const res = dropRoom.buildCreateRoomBody({
      ...baseForm,
      parent: "/",
      hours: "",
      allowRoot: true,
    });
    assert.equal(res.ok, true);
    if (res.ok) {
      assert.deepEqual(res.body.paths, ["/"]);
      assert.equal("expires_in_secs" in res.body, false);
    }
  });
});

describe("error message mapping for drop-room errors", () => {
  test("maps server virtual-root 400 error code and message to Chinese", () => {
    assert.equal(
      util.errMsg({ errorCode: "room_parent_root", message: "room location must be a mount or folder" }),
      "请选择一个具体的网盘或文件夹",
    );
    assert.equal(
      util.errMsg(new Error("room location must be a mount or folder")),
      "请选择一个具体的网盘或文件夹",
    );
  });

  test("maps permission denied and read-only mount errors to readable Chinese", () => {
    assert.equal(
      util.errMsg(new Error("permission denied: upload,create,share,share_upload")),
      "没有权限（缺少：上传、新建、创建分享、收集分享）",
    );
    assert.equal(
      util.errMsg(new Error("mount 'local' is read-only")),
      "没有写入权限（目标存储为只读）",
    );
    assert.equal(
      util.errMsg(new Error("mount 'local' is disabled")),
      "目标存储已停用，请选择其他位置",
    );
  });
});

describe("NewRoom markup, DirPicker, and UI guidelines", () => {
  test("NewRoom displays plain-Chinese copy, no technical jargon, keeps permanent hint, and uses click-to-pick", () => {
    const sharesSrc = readFileSync(new URL("../src/pages/Shares.tsx", import.meta.url), "utf8");
    const newRoomBlock = sharesSrc.slice(sharesSrc.indexOf("export function NewRoom"));

    assert.ok(!newRoomBlock.includes(".droprooms"), "NewRoom must not expose .droprooms");
    assert.ok(!newRoomBlock.includes("/r/"), "NewRoom must not expose /r/<code>");
    assert.ok(newRoomBlock.includes('hint="留空 = 永久"'), "NewRoom must preserve permanent expiry hint");
    assert.ok(newRoomBlock.includes("<DirPicker"), "NewRoom must reuse DirPicker");
    assert.ok(!newRoomBlock.includes("value={parent}"), "NewRoom location must not use a text Input bound to parent");
    assert.equal(
      dropRoom.ROOM_DESCRIPTION,
      "创建一个临时文件夹，对方打开链接就能上传或下载，到期自动删除",
    );
  });

  test("DirPicker disables confirm on virtual root unless allowRoot is set and Modal tracks stacked Esc", () => {
    const pickerSrc = readFileSync(new URL("../src/components/DirPicker.tsx", import.meta.url), "utf8");
    const uiSrc = readFileSync(new URL("../src/ui/ui.tsx", import.meta.url), "utf8");

    assert.ok(pickerSrc.includes('const rootBlocked = dir === "/" && !allowRoot;'));
    assert.ok(pickerSrc.includes("disabled={rootBlocked}"));
    assert.ok(pickerSrc.includes("ROOM_LOCATION_ERROR"));
    assert.ok(uiSrc.includes("const modalStack: symbol[] = [];"));
    assert.ok(uiSrc.includes("if (modalStack[modalStack.length - 1] !== id) return;"));
  });

  test("modified files contain no forbidden motion classes or easing", () => {
    for (const rel of [
      "../src/lib/dropRoom.ts",
      "../src/lib/util.ts",
      "../src/components/DirPicker.tsx",
      "../src/pages/Shares.tsx",
      "../src/ui/ui.tsx",
    ]) {
      const src = readFileSync(new URL(rel, import.meta.url), "utf8");
      assert.ok(!src.includes("transition-all"), `${rel} must not contain transition-all`);
      assert.ok(!src.includes("animate-pulse"), `${rel} must not contain animate-pulse`);
      assert.ok(!src.includes("cubic-bezier(0.34, 1.56"), `${rel} must not contain overshoot easing`);
    }
  });
});
