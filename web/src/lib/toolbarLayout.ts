// Pure responsive density-tier decisions for the files page Row 2 bar (RHEA-932).
// Ensures tabs scroll smoothly on the left without squeezing tools on the right,
// and secondary tools fold cleanly into a "更多" menu when horizontal room is tight.

export type FolderToolbarTier = "full" | "compact" | "narrow";
export type FileActionsTier = "full" | "narrow";

/**
 * Picks how many folder tools appear inline vs inside the "更多工具" menu.
 * - "full": all tools inline (filter input, upload, upload folder, mkdir, publish gallery, sort, tags, view, refresh).
 * - "compact": filter toggle icon, upload, sort, view segmented, and "更多" menu (for secondary actions).
 * - "narrow": mobile/tight space — when tabs exist, only upload + "更多" stay inline so tabs have room to scroll;
 *   when no tabs exist, filter icon + upload icon + sort + view + "更多" stay inline.
 */
export function chooseFolderToolbarTier(input: {
  barWidth: number;
  hasTabs: boolean;
  isRoot?: boolean;
}): FolderToolbarTier {
  const w = input.barWidth;
  if (w <= 0) return "full";

  if (input.hasTabs) {
    if (w >= 780) return "full";
    if (w >= 460) return "compact";
    return "narrow";
  }

  if (w >= (input.isRoot ? 460 : 580)) return "full";
  if (w >= 390) return "compact";
  return "narrow";
}

/**
 * Picks whether file actions (download, open in new tab, share, details, minimize, close)
 * all show inline ("full") or fold secondary actions into a "更多" menu ("narrow").
 */
export function chooseFileActionsTier(barWidth: number): FileActionsTier {
  if (barWidth <= 0) return "full";
  return barWidth >= 480 ? "full" : "narrow";
}
