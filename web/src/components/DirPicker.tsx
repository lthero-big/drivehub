import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { ChevronRight, CornerLeftUp } from "lucide-react";
import { client, ok, type FsItem } from "../lib/api";
import {
  UP_OPTION_KEY,
  classifyActiveFocus,
  normalizeDirPath,
  resolveDirFocusTarget,
  resolveTabbableOptionKey,
  shouldApplyDirFocus,
  type DirLoadResult,
  type PendingDirFocus,
} from "../lib/dirPickerFocus";
import { ROOM_LOCATION_ERROR } from "../lib/dropRoom";
import { errMsg, parentOf } from "../lib/util";
import { Button, Modal } from "../ui/ui";
import { FileIcon } from "./FileIcon";
import { Sk, SkWrap } from "../ui/r6";

type DirPickerProps = {
  open: boolean;
  title: string;
  start: string;
  onClose: () => void;
  onPick: (dir: string) => void;
  allowRoot?: boolean;
};

type LoadState =
  | { status: "loading"; dir: string; seq: number }
  | ({ status: "ready"; dir: string; seq: number; items: FsItem[] } & DirLoadResult)
  | ({ status: "error"; dir: string; seq: number; error: string } & DirLoadResult);

/** Folder chooser for move / copy / gallery / ACL / drop-room targets. */
export function DirPicker(props: DirPickerProps) {
  if (!props.open) return null;
  return <DirPickerOpen {...props} />;
}

function DirPickerOpen({ title, start, onClose, onPick, allowRoot }: DirPickerProps) {
  const initialDir = normalizeDirPath(start);
  const seqRef = useRef(1);
  const prevStartRef = useRef(initialDir);
  const [nav, setNav] = useState<{ dir: string; seq: number }>({ dir: initialDir, seq: 1 });
  const [loadState, setLoadState] = useState<LoadState>({ status: "loading", dir: initialDir, seq: 1 });
  const [activeKey, setActiveKey] = useState<string | null>(null);
  const listBoxRef = useRef<HTMLDivElement>(null);
  const focusEnteredDialogRef = useRef(false);
  const pendingFocusRef = useRef<PendingDirFocus | null>({
    kind: "open",
    dir: initialDir,
    seq: 1,
    viaPointer: true,
  });

  const dir = nav.dir;
  const items = loadState.status === "ready" && loadState.seq === nav.seq ? loadState.items : null;
  const err = loadState.status === "error" && loadState.seq === nav.seq ? loadState.error : "";

  useEffect(() => {
    const dialog = listBoxRef.current?.closest<HTMLElement>('[role="dialog"]');
    if (!dialog) return;
    if (dialog.contains(document.activeElement)) {
      focusEnteredDialogRef.current = true;
    }
    const onFocusIn = () => {
      focusEnteredDialogRef.current = true;
    };
    dialog.addEventListener("focusin", onFocusIn);
    return () => dialog.removeEventListener("focusin", onFocusIn);
  }, []);

  useEffect(() => {
    const normalizedStart = normalizeDirPath(start);
    if (normalizedStart === prevStartRef.current) return;
    prevStartRef.current = normalizedStart;
    const nextSeq = ++seqRef.current;
    pendingFocusRef.current = {
      kind: "open",
      dir: normalizedStart,
      seq: nextSeq,
      viaPointer: true,
    };
    setActiveKey(null);
    setNav({ dir: normalizedStart, seq: nextSeq });
    setLoadState({ status: "loading", dir: normalizedStart, seq: nextSeq });
  }, [start]);

  useEffect(() => {
    let cancelled = false;
    const { dir: targetDir, seq } = nav;
    ok(client.GET("/api/fs/list", { params: { query: { path: targetDir, per_page: 1000 } } }))
      .then((r) => {
        if (!cancelled) {
          setLoadState({
            status: "ready",
            dir: targetDir,
            seq,
            items: r.items.filter((i) => i.is_dir),
          });
        }
      })
      .catch((e) => {
        if (!cancelled) {
          setLoadState({
            status: "error",
            dir: targetDir,
            seq,
            error: errMsg(e),
          });
        }
      });
    return () => {
      cancelled = true;
    };
  }, [nav]);

  useLayoutEffect(() => {
    if (loadState.status === "loading") return;
    const pending = pendingFocusRef.current;
    if (!pending) return;
    const target = resolveDirFocusTarget(pending, loadState);
    if (!target) return;

    pendingFocusRef.current = null;
    const listBox = listBoxRef.current;
    if (!listBox) return;
    const dialog = listBox.closest<HTMLElement>('[role="dialog"]');
    const location = classifyActiveFocus(
      document.activeElement,
      listBox,
      dialog,
      document.body,
      document.documentElement,
    );
    if (!shouldApplyDirFocus(location, pending.kind, focusEnteredDialogRef.current)) return;

    let targetEl: HTMLElement | null = null;
    if (target.type === "dir") {
      targetEl =
        Array.from(listBox.querySelectorAll<HTMLButtonElement>("button[data-dir-path]")).find(
          (btn) => btn.dataset.dirPath === target.path,
        ) ?? null;
      if (targetEl) setActiveKey(target.path);
    } else if (target.type === "up") {
      targetEl = listBox.querySelector<HTMLButtonElement>("button[data-dir-up]");
      if (targetEl) setActiveKey(UP_OPTION_KEY);
    } else {
      targetEl = listBox;
    }

    const focusEl = targetEl ?? listBox;
    if (focusEl === listBox || pending.viaPointer) {
      focusEl.focus({ preventScroll: true });
    } else {
      focusEl.focus();
    }
  }, [loadState]);

  const navigateTo = (nextDirRaw: string, kind: "enter" | "up", viaPointer: boolean) => {
    const nextDir = normalizeDirPath(nextDirRaw);
    // Keep focus inside the picker synchronously before old option buttons unmount.
    listBoxRef.current?.focus({ preventScroll: true });
    const nextSeq = ++seqRef.current;
    pendingFocusRef.current = {
      kind,
      dir: nextDir,
      fromDir: kind === "up" ? dir : undefined,
      seq: nextSeq,
      viaPointer,
    };
    setActiveKey(null);
    setNav({ dir: nextDir, seq: nextSeq });
    setLoadState({ status: "loading", dir: nextDir, seq: nextSeq });
  };

  const rootBlocked = dir === "/" && !allowRoot;
  const tabbableKey = resolveTabbableOptionKey(activeKey, dir !== "/", items);

  const onListKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp" && e.key !== "Home" && e.key !== "End") return;
    e.preventDefault();
    const btns = Array.from(listBoxRef.current?.querySelectorAll<HTMLButtonElement>("button[data-dir-option]") ?? []);
    if (!btns.length) return;
    const idx = btns.indexOf(document.activeElement as HTMLButtonElement);
    const next =
      e.key === "Home"
        ? 0
        : e.key === "End"
          ? btns.length - 1
          : e.key === "ArrowDown"
            ? (idx + 1) % btns.length
            : (idx <= 0 ? btns.length - 1 : idx - 1);
    btns[next]?.focus();
  };

  return (
    <Modal
      open
      onClose={onClose}
      title={title}
      footer={
        <>
          <span
            className="w-full min-w-0 truncate text-xs text-muted sm:mr-auto sm:w-auto sm:flex-1 sm:self-center"
            title={rootBlocked ? ROOM_LOCATION_ERROR : `目标：${dir}`}
            data-dir-picker-target
          >
            {rootBlocked ? ROOM_LOCATION_ERROR : `目标：${dir}`}
          </span>
          <div className="flex shrink-0 items-center gap-2">
            <Button type="button" onClick={onClose}>取消</Button>
            <Button
              type="button"
              variant="primary"
              disabled={rootBlocked}
              data-dir-picker-confirm
              onClick={() => {
                if (!rootBlocked) onPick(dir);
              }}
            >
              选择此文件夹
            </Button>
          </div>
        </>
      }
    >
      <div
        ref={listBoxRef}
        tabIndex={-1}
        data-autofocus
        className="min-h-64 outline-none"
        onKeyDown={onListKeyDown}
      >
        {dir !== "/" && (
          <button
            type="button"
            data-dir-option
            data-dir-up
            tabIndex={tabbableKey === UP_OPTION_KEY ? 0 : -1}
            onFocus={() => setActiveKey(UP_OPTION_KEY)}
            onClick={(e) => navigateTo(parentOf(dir), "up", e.detail > 0)}
            className="mb-1 flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-[13px] text-muted hover:bg-hover focus-visible:bg-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent/40"
          >
            <CornerLeftUp className="size-4 shrink-0" /> 上一级
          </button>
        )}
        {err && <p className="text-sm text-danger">{err}</p>}
        {!items && !err && <SkWrap label="正在加载文件夹" className="space-y-1 px-2 py-1">{Array.from({ length: 6 }, (_, i) => <span key={i} className="flex items-center gap-2 py-1.5"><Sk className="size-4 rounded" /><Sk className="h-3 rounded" style={{ width: `${35 + ((i * 23) % 40)}%` }} /></span>)}</SkWrap>}
        {items?.length === 0 && <p className="px-2 py-6 text-center text-[13px] text-faint">没有子文件夹</p>}
        <ul>
          {items?.map((i) => (
            <li key={i.path}>
              <button
                type="button"
                data-dir-option
                data-dir-path={i.path}
                tabIndex={tabbableKey === i.path ? 0 : -1}
                onFocus={() => setActiveKey(i.path)}
                onClick={(e) => navigateTo(i.path, "enter", e.detail > 0)}
                className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left text-[13px] hover:bg-hover focus-visible:bg-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent/40"
              >
                <FileIcon name={i.name} isDir mountKind={i.mount_kind} className="size-4 shrink-0" />
                <span className="min-w-0 flex-1 truncate">{i.name}</span>
                <ChevronRight className="size-4 shrink-0 text-faint" />
              </button>
            </li>
          ))}
        </ul>
      </div>
    </Modal>
  );
}
