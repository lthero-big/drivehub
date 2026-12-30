// Context bridging Layout's topbar / sticky-overlay calculations with FilesArea's
// unified two-row header (Row 1 breadcrumb in <header>, Row 2 sticky subbar in <main>).
import { createContext, useContext } from "react";

export type FilesShellContextValue = {
  topbarSlotEl: HTMLDivElement | null;
  setSubbarHeight: (height: number) => void;
  scrolled: boolean;
};

export const FilesShellContext = createContext<FilesShellContextValue>({
  topbarSlotEl: null,
  setSubbarHeight: () => {},
  scrolled: false,
});

export function useFilesShell(): FilesShellContextValue {
  return useContext(FilesShellContext);
}
