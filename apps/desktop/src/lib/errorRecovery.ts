// Pure decisions behind the render error boundaries, kept out of the
// components so they can be tested without a DOM.

/** A boundary showing an error starts over once its reset key changes. */
export function shouldResetErrorBoundary(hasError: boolean, previousKey: unknown, nextKey: unknown): boolean {
  return hasError && !Object.is(previousKey, nextKey);
}

export type RecoverySession = {
  id: string;
  title: string;
  updatedAt?: number;
  archivedAt?: number;
  worker?: unknown;
  settings?: { folder?: string };
};

export type RecoveryProject = { folder: string; archivedAt?: number };

/**
 * The chat to offer when the active one cannot be rendered: the most recently
 * updated visible chat other than the active one. Archived chats, chats in
 * archived projects, and legacy Worker threads are never offered.
 */
export function recoveryChatTarget(
  sessions: readonly RecoverySession[],
  projects: readonly RecoveryProject[],
  activeId: string,
): { id: string; title: string } | null {
  const archivedFolders = new Set(
    projects.filter((project) => project.archivedAt).map((project) => project.folder.trim()),
  );
  let best: RecoverySession | null = null;
  for (const session of sessions) {
    if (session.id === activeId || session.archivedAt || session.worker) continue;
    const folder = session.settings?.folder?.trim() ?? "";
    if (folder && archivedFolders.has(folder)) continue;
    if (!best || (session.updatedAt ?? 0) > (best.updatedAt ?? 0)) best = session;
  }
  return best ? { id: best.id, title: best.title.trim() || "Untitled" } : null;
}
