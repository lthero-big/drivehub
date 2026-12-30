// File / folder details (属性) dialog.
import { useEffect, useState } from "react";
import { client, ok, type FsItem } from "../lib/api";
import { fmtSize } from "../lib/util";
import { resolveFileIcon } from "../lib/fileIcons";
import { Button, Modal } from "../ui/ui";
import { FileIcon } from "./FileIcon";

export function DetailsDialog({ item, onClose }: { item: FsItem | null; onClose: () => void }) {
  const [info, setInfo] = useState<FsItem | null>(null);
  const [count, setCount] = useState<number | null>(null);
  useEffect(() => {
    setInfo(null);
    setCount(null);
    if (!item) return;
    ok(client.GET("/api/fs/stat", { params: { query: { path: item.path } } })).then(setInfo).catch(() => setInfo(item));
    if (item.is_dir) ok(client.GET("/api/fs/list", { params: { query: { path: item.path, page: 1, per_page: 1 } } })).then((r) => setCount(r.total)).catch(() => {});
  }, [item]);
  const i = info ?? item;
  const rows: [string, React.ReactNode][] = i
    ? [
        ["名称", i.name],
        ["类型", i.mount_kind ? `存储（${i.mount_kind}）` : resolveFileIcon({ name: i.name, isDir: i.is_dir }).label],
        ["位置", i.path],
        ...(i.is_dir ? ([["包含", count == null ? "…" : `${count} 项`]] as [string, React.ReactNode][]) : ([["大小", `${fmtSize(i.size)}（${i.size.toLocaleString()} 字节）`]] as [string, React.ReactNode][])),
        ["修改时间", i.modified_unix ? new Date(i.modified_unix * 1000).toLocaleString() : "—"],
        ["存储", i.path.split("/")[1] || "—"],
        ["权限", i.read_only ? "只读" : "可读写"],
      ]
    : [];
  return (
    <Modal open={!!item} onClose={onClose} title="属性" footer={<Button onClick={onClose}>关闭</Button>}>
      {i && (
        <div className="space-y-4">
          <div className="flex flex-col items-center gap-2 py-2">
            <FileIcon name={i.name} isDir={i.is_dir} mountKind={i.mount_kind} className="size-14" />
            <p className="max-w-full truncate text-sm font-semibold">{i.name}</p>
          </div>
          <dl className="divide-y divide-line rounded-2xl border border-line text-[13px]">
            {rows.map(([k, v]) => (
              <div key={k} className="flex gap-3 px-3.5 py-2.5">
                <dt className="w-16 shrink-0 text-muted">{k}</dt>
                <dd className="min-w-0 flex-1 break-all">{v}</dd>
              </div>
            ))}
          </dl>
        </div>
      )}
    </Modal>
  );
}
