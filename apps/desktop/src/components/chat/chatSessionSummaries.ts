import type { ChatMessage } from "../../api";
import { type Session, useSessions } from "../../sessions/store";

export const EMPTY: ChatMessage[] = [];

const NON_EMPTY_USAGE_MESSAGES: ChatMessage[] = [{ role: "user", content: "" }];

type ChatSessionSummary = {
  id: string;
  title: string;
  messages: ChatMessage[];
  settings?: {
    folder?: string;
    model?: string;
    sandbox?: boolean;
    computerUse?: boolean;
    privacy?: string;
  };
  model?: string | null;
  parentId?: string;
  updatedAt: number;
  archivedAt?: number;
  retryWorkspace?: { originalFolder: string };
};

function usageDateKey(value: number): string {
  const date = new Date(value);
  return Number.isFinite(date.getTime())
    ? `${date.getFullYear()}-${date.getMonth()}-${date.getDate()}`
    : "";
}

function sameChatSessionSummary(
  session: Session,
  summary: ChatSessionSummary,
): boolean {
  return (
    session.id === summary.id &&
    session.title === summary.title &&
    Boolean(session.messages.length) === Boolean(summary.messages.length) &&
    session.settings?.folder === summary.settings?.folder &&
    session.settings?.model === summary.settings?.model &&
    session.settings?.sandbox === summary.settings?.sandbox &&
    session.settings?.computerUse === summary.settings?.computerUse &&
    session.settings?.privacy === summary.settings?.privacy &&
    (session.worker?.model || session.settings?.model || null) ===
      summary.model &&
    session.parentId === summary.parentId &&
    usageDateKey(session.updatedAt) === usageDateKey(summary.updatedAt) &&
    session.archivedAt === summary.archivedAt &&
    session.retryWorkspace?.originalFolder ===
      summary.retryWorkspace?.originalFolder
  );
}

export function createChatSessionSummariesSelector() {
  let previous: ChatSessionSummary[] = [];
  return (
    state: ReturnType<typeof useSessions.getState>,
  ): ChatSessionSummary[] => {
    let changed = previous.length !== state.sessions.length;
    const next = state.sessions.map((session, index) => {
      const cached = previous[index];
      if (cached && sameChatSessionSummary(session, cached)) return cached;
      changed = true;
      return {
        id: session.id,
        title: session.title,
        messages: session.messages.length ? NON_EMPTY_USAGE_MESSAGES : EMPTY,
        settings: session.settings
          ? {
              folder: session.settings.folder,
              model: session.settings.model,
              sandbox: session.settings.sandbox,
              computerUse: session.settings.computerUse,
              privacy: session.settings.privacy,
            }
          : undefined,
        model: session.worker?.model || session.settings?.model || null,
        parentId: session.parentId,
        updatedAt: session.updatedAt,
        archivedAt: session.archivedAt,
        retryWorkspace: session.retryWorkspace
          ? { originalFolder: session.retryWorkspace.originalFolder }
          : undefined,
      };
    });
    if (!changed) return previous;
    previous = next;
    return next;
  };
}
