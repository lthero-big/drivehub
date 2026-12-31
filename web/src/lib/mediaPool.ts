// Persistent media player pool (RHEA-930):
// - Retains up to 3 recently active video/audio players across tab & route switches
// - Never evicts a currently playing or currently active player
// - Enforces mutual exclusion (starting playback on one pauses any other playing player)
// - Coordinates native Picture-in-Picture on user tab/navigation clicks without throwing on unsupported browsers
// - Stops playback and releases media connections when tabs close, files are deleted/renamed, or user logs out
import { useSyncExternalStore } from "react";
import { ext, kindOf, parentOf } from "./util";

export const MAX_RETAINED_MEDIA = 3;

export type MediaKind = "video" | "audio";

export type MediaTabLike = {
  path: string;
  name: string;
  size: number;
  modified_unix?: number | null;
};

export type MediaEntry = {
  /** Stable React key kept across in-place audio playlist track switches. */
  slotId: string;
  path: string;
  name: string;
  size: number;
  modified_unix?: number | null;
  kind: MediaKind;
  /** Monotonic activation order for LRU eviction. */
  lastActiveAt: number;
  /** Live playback state reported by the media element. */
  playing: boolean;
  /** User manually dismissed PiP while hidden; reset when returning to this tab. */
  pipDismissed: boolean;
  /** Start playback automatically even if mounted in background (e.g. switching to an already-open evicted audio tab). */
  autoPlay?: boolean;
};

export type MediaPoolSnapshot = {
  entries: MediaEntry[];
  playingPath: string | null;
};

export type MediaPlayerHandle = {
  pause: (opts?: { exitPiP?: boolean }) => void;
  play?: () => void;
  release: () => void;
  isPlaying: () => boolean;
  /** Called synchronously inside a user click gesture before hiding, so engines like Firefox retain playback activation. */
  keepAliveInGesture?: () => void;
  requestPiP?: () => void;
  exitPiP?: () => void;
};

export function defaultCanPlayHls(): boolean {
  if (typeof document === "undefined") return false;
  try {
    return Boolean(document.createElement("video").canPlayType("application/vnd.apple.mpegurl"));
  } catch {
    return false;
  }
}

export function mediaKindForName(name: string, canPlayHls: () => boolean = defaultCanPlayHls): MediaKind | null {
  const k = kindOf(name);
  if (k === "audio") return "audio";
  if (k === "video") {
    if (ext(name) === "m3u8" && !canPlayHls()) return null;
    return "video";
  }
  return null;
}

/** Stop playback, exit PiP if needed, and abort any active HTTP media stream. */
export function releaseMediaElement(el: HTMLMediaElement | null | undefined) {
  if (!el) return;
  try {
    if (typeof document !== "undefined" && document.pictureInPictureElement === el) {
      void document.exitPictureInPicture?.().catch(() => {});
    }
  } catch {
    /* ignore */
  }
  try {
    el.pause();
  } catch {
    /* ignore */
  }
  try {
    el.removeAttribute("src");
    if ("srcObject" in el) el.srcObject = null;
    el.load();
  } catch {
    /* ignore */
  }
}

export type ExternalAudioHandle = {
  pause: () => void;
  stop?: () => void;
};

/**
 * Only clear the media pool when an authenticated user logs out (`id -> null`)
 * or switches to a different account (`idA -> idB`). Initial auth hydration
 * (`null -> id`) on page reload must preserve the synced pool.
 */
export function shouldClearMediaPoolOnUserChange(
  prevUserId: number | null,
  nextUserId: number | null,
): boolean {
  return prevUserId !== null && prevUserId !== nextUserId;
}

export type MediaPool = {
  get: () => MediaPoolSnapshot;
  subscribe: (listener: () => void) => () => void;
  syncTabs: (openTabs: MediaTabLike[], activePath: string | null) => void;
  /** Update an existing retained slot in-place (e.g. background or foreground audio playlist track advance). */
  replaceEntry: (slotId: string, nextTab: MediaTabLike) => void;
  /**
   * Transfer audio playback from `fromSlotId` to `target` when `target` already has its own open tab,
   * preserving `fromSlotId`'s slot instead of merging/deleting it.
   */
  switchToExistingTrack: (fromSlotId: string, target: MediaTabLike) => void;
  setVisiblePath: (path: string | null) => void;
  getVisiblePath: () => string | null;
  registerHandle: (slotId: string, handle: MediaPlayerHandle) => () => void;
  /** Register an external audio player (such as FileBrowser WaveList inlineAudio) for bidirectional mutual exclusion & logout stop. */
  registerExternalAudio: (handle: ExternalAudioHandle) => () => void;
  notifyPlay: (path: string) => void;
  notifyPause: (path: string) => void;
  /** Pause every retained media player (e.g. when WaveList inlineAudio starts playing). */
  pauseAll: (opts?: { exitPiP?: boolean }) => void;
  markPiPDismissed: (path: string) => void;
  /** Call synchronously inside user click handlers when switching tabs or leaving the files view. */
  prepareSwitch: (nextVisiblePath: string | null, opts?: { nextName?: string }) => void;
  maybeExitPiP: (path: string) => void;
  clearAll: () => void;
};

export function createMediaPool(opts?: {
  maxRetained?: number;
  canPlayHls?: () => boolean;
}): MediaPool {
  const maxRetained = opts?.maxRetained ?? MAX_RETAINED_MEDIA;
  const canPlayHls = opts?.canPlayHls ?? defaultCanPlayHls;

  let seq = 0;
  let slotSeq = 0;
  let entries: MediaEntry[] = [];
  let visiblePath: string | null = null;
  let snapshot: MediaPoolSnapshot = { entries, playingPath: null };
  const handles = new Map<string, MediaPlayerHandle>();
  const externalAudios = new Set<ExternalAudioHandle>();
  const listeners = new Set<() => void>();

  const commit = (next: MediaEntry[]) => {
    entries = next;
    const playingPath = entries.find((e) => e.playing)?.path ?? null;
    snapshot = { entries, playingPath };
    listeners.forEach((fn) => fn());
  };

  const releaseSlot = (slotId: string) => {
    const h = handles.get(slotId);
    if (h) {
      handles.delete(slotId);
      try {
        h.release();
      } catch {
        /* ignore */
      }
    }
  };

  const findByPath = (path: string | null) => (path ? entries.find((e) => e.path === path) ?? null : null);

  return {
    get: () => snapshot,
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    setVisiblePath(path) {
      visiblePath = path;
      if (path) {
        const idx = entries.findIndex((e) => e.path === path);
        if (idx >= 0 && entries[idx].pipDismissed) {
          const next = entries.slice();
          next[idx] = { ...next[idx], pipDismissed: false };
          commit(next);
        }
      }
    },
    getVisiblePath: () => visiblePath,
    registerHandle(slotId, handle) {
      handles.set(slotId, handle);
      return () => {
        if (handles.get(slotId) === handle) handles.delete(slotId);
      };
    },
    registerExternalAudio(handle) {
      externalAudios.add(handle);
      return () => {
        externalAudios.delete(handle);
      };
    },
    replaceEntry(slotId, nextTab) {
      const idx = entries.findIndex((e) => e.slotId === slotId);
      if (idx < 0) return;
      const oldPath = entries[idx].path;
      const next: MediaEntry[] = [];
      for (let i = 0; i < entries.length; i++) {
        const e = entries[i];
        if (i === idx) {
          next.push({
            ...e,
            path: nextTab.path,
            name: nextTab.name,
            size: nextTab.size,
            modified_unix: nextTab.modified_unix,
            pipDismissed: false,
          });
        } else if (e.path === nextTab.path) {
          // Deduplicate if the target track already occupied a separate slot
          releaseSlot(e.slotId);
        } else {
          next.push(e);
        }
      }
      if (visiblePath === oldPath) visiblePath = nextTab.path;
      commit(next);
    },
    switchToExistingTrack(fromSlotId, target) {
      const fromHandle = handles.get(fromSlotId);
      try {
        fromHandle?.pause({ exitPiP: true });
      } catch {
        /* ignore */
      }

      const kind = mediaKindForName(target.name, canPlayHls);
      if (!kind) return;

      let next = entries.map((e) => (e.slotId === fromSlotId && e.playing ? { ...e, playing: false } : e));
      const existingIdx = next.findIndex((e) => e.path === target.path);
      let existingHandle: MediaPlayerHandle | undefined;

      if (existingIdx >= 0) {
        const cur = next[existingIdx];
        existingHandle = handles.get(cur.slotId);
        next[existingIdx] = {
          ...cur,
          name: target.name,
          size: target.size,
          modified_unix: target.modified_unix,
          lastActiveAt: ++seq,
          pipDismissed: false,
          autoPlay: existingHandle ? false : true,
        };
      } else {
        next.push({
          slotId: `media-${++slotSeq}`,
          path: target.path,
          name: target.name,
          size: target.size,
          modified_unix: target.modified_unix,
          kind,
          lastActiveAt: ++seq,
          playing: false,
          pipDismissed: false,
          autoPlay: true,
        });
        while (next.length > maxRetained) {
          let victimIdx = -1;
          let oldest = Infinity;
          for (let i = 0; i < next.length; i++) {
            const e = next[i];
            if (e.path === target.path || e.path === visiblePath || e.playing) continue;
            if (e.lastActiveAt < oldest) {
              oldest = e.lastActiveAt;
              victimIdx = i;
            }
          }
          if (victimIdx < 0) break;
          const [evicted] = next.splice(victimIdx, 1);
          releaseSlot(evicted.slotId);
        }
      }

      commit(next);
      if (existingHandle?.play) {
        try {
          existingHandle.play();
        } catch {
          /* ignore */
        }
      }
    },
    syncTabs(openTabs, activePath) {
      const openMap = new Map<string, MediaTabLike>();
      for (const t of openTabs) openMap.set(t.path, t);

      let changed = false;
      let next = entries.slice();

      // Detect in-place audio playlist track switch (old audio tab replaced by another audio tab in same dir).
      const activeTab = activePath ? openMap.get(activePath) ?? null : null;
      const activeKind = activeTab ? mediaKindForName(activeTab.name, canPlayHls) : null;
      if (activeTab && activeKind === "audio" && !next.some((e) => e.path === activeTab.path)) {
        const activeDir = parentOf(activeTab.path);
        const replacedIdx = next.findIndex(
          (e) => e.kind === "audio" && !openMap.has(e.path) && parentOf(e.path) === activeDir,
        );
        if (replacedIdx >= 0) {
          next[replacedIdx] = {
            ...next[replacedIdx],
            path: activeTab.path,
            name: activeTab.name,
            size: activeTab.size,
            modified_unix: activeTab.modified_unix,
            lastActiveAt: ++seq,
            playing: false,
            pipDismissed: false,
          };
          changed = true;
        }
      }

      // 1. Remove entries whose tabs were closed / deleted / renamed / replaced.
      const kept: MediaEntry[] = [];
      for (const e of next) {
        const tab = openMap.get(e.path);
        if (!tab) {
          releaseSlot(e.slotId);
          changed = true;
          continue;
        }
        if (e.name !== tab.name || e.size !== tab.size || e.modified_unix !== tab.modified_unix) {
          kept.push({ ...e, name: tab.name, size: tab.size, modified_unix: tab.modified_unix });
          changed = true;
        } else {
          kept.push(e);
        }
      }
      next = kept;

      // 2. Ensure active playable media tab is in the pool and mark it most recently active.
      if (activeTab && activeKind) {
        const idx = next.findIndex((e) => e.path === activeTab.path);
        if (idx >= 0) {
          const cur = next[idx];
          const isMostRecent = next.every((o) => o === cur || cur.lastActiveAt > o.lastActiveAt);
          if (!isMostRecent || cur.pipDismissed) {
            next[idx] = { ...cur, lastActiveAt: ++seq, pipDismissed: false };
            changed = true;
          }
        } else {
          next.push({
            slotId: `media-${++slotSeq}`,
            path: activeTab.path,
            name: activeTab.name,
            size: activeTab.size,
            modified_unix: activeTab.modified_unix,
            kind: activeKind,
            lastActiveAt: ++seq,
            playing: false,
            pipDismissed: false,
          });
          changed = true;
        }
      }

      // 3. Enforce maxRetained by evicting least-recently-active non-playing, non-active entries.
      while (next.length > maxRetained) {
        let victimIdx = -1;
        let oldest = Infinity;
        for (let i = 0; i < next.length; i++) {
          const e = next[i];
          if (e.path === activePath || e.playing) continue;
          if (e.lastActiveAt < oldest) {
            oldest = e.lastActiveAt;
            victimIdx = i;
          }
        }
        if (victimIdx < 0) break;
        const [evicted] = next.splice(victimIdx, 1);
        releaseSlot(evicted.slotId);
        changed = true;
      }

      if (changed) commit(next);
    },
    notifyPlay(path) {
      const target = findByPath(path);
      if (!target) return;

      // Mutual exclusion: pause every external audio player (e.g. WaveList inlineAudio).
      for (const extAudio of externalAudios) {
        try {
          extAudio.pause();
        } catch {
          /* ignore */
        }
      }

      // Mutual exclusion: pause every other retained player (and exit its PiP if active).
      for (const e of entries) {
        if (e.path === path) continue;
        const h = handles.get(e.slotId);
        if (e.playing || h?.isPlaying()) {
          try {
            h?.pause({ exitPiP: true });
          } catch {
            /* ignore */
          }
        }
      }

      let changed = false;
      const next = entries.map((e) => {
        const shouldPlay = e.path === path;
        const clearAutoPlay = shouldPlay && e.autoPlay;
        if (e.playing !== shouldPlay || clearAutoPlay) {
          changed = true;
          return { ...e, playing: shouldPlay, autoPlay: clearAutoPlay ? false : e.autoPlay };
        }
        return e;
      });
      if (changed) commit(next);
    },
    pauseAll(pauseOpts) {
      const exitPiP = pauseOpts?.exitPiP ?? true;
      for (const e of entries) {
        const h = handles.get(e.slotId);
        if (e.playing || h?.isPlaying()) {
          try {
            h?.pause({ exitPiP });
          } catch {
            /* ignore */
          }
        }
      }
      if (entries.some((e) => e.playing)) {
        commit(entries.map((e) => (e.playing ? { ...e, playing: false } : e)));
      }
    },
    notifyPause(path) {
      const idx = entries.findIndex((e) => e.path === path);
      if (idx < 0 || !entries[idx].playing) return;
      const next = entries.slice();
      next[idx] = { ...next[idx], playing: false };
      commit(next);
    },
    markPiPDismissed(path) {
      const idx = entries.findIndex((e) => e.path === path);
      if (idx < 0 || entries[idx].pipDismissed) return;
      const next = entries.slice();
      next[idx] = { ...next[idx], pipDismissed: true };
      commit(next);
    },
    prepareSwitch(nextVisiblePath, switchOpts) {
      const prev = visiblePath;
      if (prev && prev !== nextVisiblePath) {
        const prevEntry = findByPath(prev);
        if (prevEntry) {
          // Avoid flashing PiP if the user is directly opening a brand-new media file that will autoplay
          // and immediately pause the previous media.
          const openingFreshMedia =
            Boolean(nextVisiblePath) &&
            !findByPath(nextVisiblePath) &&
            Boolean(switchOpts?.nextName && mediaKindForName(switchOpts.nextName, canPlayHls));
          if (!openingFreshMedia) {
            const h = handles.get(prevEntry.slotId);
            if (prevEntry.playing || h?.isPlaying()) {
              try {
                h?.keepAliveInGesture?.();
              } catch {
                /* ignore */
              }
              if (prevEntry.kind === "video" && !prevEntry.pipDismissed) {
                try {
                  h?.requestPiP?.();
                } catch {
                  /* unsupported or rejected */
                }
              }
            }
          }
        }
      }

      if (nextVisiblePath) {
        const nextEntry = findByPath(nextVisiblePath);
        if (nextEntry) {
          if (nextEntry.pipDismissed) {
            const next = entries.map((e) => (e.path === nextVisiblePath ? { ...e, pipDismissed: false } : e));
            commit(next);
          }
          const h = handles.get(nextEntry.slotId);
          try {
            h?.exitPiP?.();
          } catch {
            /* ignore */
          }
        }
      }
    },
    maybeExitPiP(path) {
      const entry = findByPath(path);
      if (!entry) return;
      const h = handles.get(entry.slotId);
      try {
        h?.exitPiP?.();
      } catch {
        /* ignore */
      }
    },
    clearAll() {
      for (const e of entries) releaseSlot(e.slotId);
      handles.clear();
      for (const extAudio of externalAudios) {
        try {
          if (extAudio.stop) extAudio.stop();
          else extAudio.pause();
        } catch {
          /* ignore */
        }
      }
      visiblePath = null;
      if (entries.length > 0 || snapshot.playingPath !== null) {
        commit([]);
      }
    },
  };
}

export const mediaPool = createMediaPool();

export function useMediaPool(): MediaPoolSnapshot {
  return useSyncExternalStore(mediaPool.subscribe, mediaPool.get);
}
