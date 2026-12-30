import { useEffect, useRef, useState } from "react";
import { ChevronRight, CornerLeftUp } from "lucide-react";
import { client, ok, type FsItem } from "../lib/api";
import { ROOM_LOCATION_ERROR } from "../lib/dropRoom";
import { errMsg, parentOf } from "../lib/util";
import { Button, Modal } from "../ui/ui";
import { FileIcon } from "./FileIcon";
import { Sk, SkWrap } from "../ui/r6";

/** Folder chooser for move / copy / gallery / ACL / drop-room targets. */
export function DirPicker({ open, title, start, onClose, onPick, allowRoot }: { open: boolean; title: string; start: string; onClose: () => void; onPick: (dir: string) => void; allowRoot?: boolean }) {
  const initialDir = start.trim() || "/";
  const [dir, setDir] = useState(initialDir);
  const [items, setItems] = useState<FsItem[] | null>(null);
  const [err, setErr] = useState("");
  const listBoxRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (open) setDir(start.trim() || "/");
  }, [open, start]);
  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    setItems(null);
    setErr("");
    ok(client.GET("/api/fs/list", { params: { query: { path: dir, per_page: 1000 } } }))
      .then((r) => {
        if (!cancelled) setItems(r.items.filter((i) => i.is_dir));
      })
      .catch((e) => {
        if (!cancelled) setErr(errMsg(e));
      });
    return () => {
      cancelled = true;
    };
  }, [open, dir]);
  const rootBlocked = dir === "/" && !allowRoot;
  const onListKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp" && e.key !== "Home" && e.key !== "End") return;
    const btns = Array.from(listBoxRef.current?.querySelectorAll<HTMLButtonElement>("button[data-dir-option]") ?? []);
    if (!btns.length) return;
    e.preventDefault();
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
      open={open}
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
      <div ref={listBoxRef} className="min-h-64" onKeyDown={onListKeyDown}>
        {dir !== "/" && (
          <button
            type="button"
            data-dir-option
            onClick={() => setDir(parentOf(dir))}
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
                onClick={() => setDir(i.path)}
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
