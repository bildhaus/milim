// A turn outlives the thread being on screen: its send can fail, queue, or
// end after the reader switched chats. Its notice still belongs to the thread
// that raised it, never to whichever thread happens to be active.

export type ThreadNoticeTone = "info" | "warning" | "error";

/**
 * Where a notice raised by `originThreadId` goes: the chat banner when that
 * thread is on screen, the app-wide notices when it is not and the reader
 * needs to know (errors and warnings), and nowhere for background info.
 */
export function threadNoticeRoute(
  activeThreadId: string,
  originThreadId: string,
  tone: ThreadNoticeTone,
): "chat" | "app" | "drop" {
  if (activeThreadId === originThreadId) return "chat";
  return tone === "info" ? "drop" : "app";
}

/** Names the originating chat, since an app notice shows outside of it. */
export function backgroundThreadNoticeMessage(title: string | undefined, message: string): string {
  const name = title?.trim();
  return name ? `${name}: ${message}` : message;
}

/** The notice for a send whose delivery stayed unknown after a retry. */
export function unconfirmedSendMessage(reason: string): string {
  const detail = reason.trim().replace(/[.\s]+$/, "");
  return `milim could not confirm that the message was delivered${detail ? ` (${detail})` : ""}. It stays in this chat. If no reply starts, send it again.`;
}
