import { useState } from "react";
import { createPortal } from "react-dom";
import { useShallow } from "zustand/react/shallow";
import { attentionByThread, useControlAttention, type AttentionReason } from "../lib/attention";
import { folderLabel } from "../lib/projectColors";
import { requestWorkspaceEditorLeave } from "../lib/workspaceEditorGuard";
import { sessionProjectFolder, useSessions, type Session } from "../sessions/store";
import { ArrowRight, Bell, X } from "./icons";
import { SheetDialog } from "./SheetDialog";

export function AttentionInbox({ sessions, onOpen }: {
  sessions: readonly Omit<Session, "messages">[];
  onOpen?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const control = useControlAttention();
  const reasons = useSessions(useShallow((state) => attentionByThread(state, control)));
  const projects = useSessions((state) => state.projects);
  const label = reasons.size ? `Attention (${reasons.size})` : "Attention";

  async function jump(id: string, reason: AttentionReason) {
    setOpen(false);
    const workers = reason === "Worker proposal";
    if ((id !== useSessions.getState().activeId || workers) && !(await requestWorkspaceEditorLeave("navigate"))) return;
    const store = useSessions.getState();
    if (attentionByThread(store, useControlAttention.getState()).get(id) !== reason) return;
    if (id === store.activeId) window.dispatchEvent(new Event("milim:show-attention"));
    else store.switchTo(id);
    if (workers) store.setInspectorTab(id, "workers");
  }

  return (
    <>
      <button
        type="button"
        className="icon-btn attention-trigger"
        data-testid="open-attention"
        aria-label={label}
        title={label}
        aria-haspopup="dialog"
        onClick={() => { onOpen?.(); setOpen(true); }}
      >
        <Bell size={16} />
        {reasons.size > 0 && <span>{reasons.size > 99 ? "99+" : reasons.size}</span>}
      </button>
      {open && createPortal(
        <SheetDialog title="Attention" className="sheet attention-sheet" testId="attention-inbox" onClose={() => setOpen(false)}>
          <header className="sheet-header">
            <h2 style={{ flex: 1 }}>Attention</h2>
            <button type="button" className="btn-ghost" onClick={() => {
              setOpen(false);
              window.dispatchEvent(new Event("milim:tasks"));
            }}>View tasks</button>
            <button type="button" className="icon-btn sheet-close" aria-label="Close attention" onClick={() => setOpen(false)}>
              <X size={16} />
            </button>
          </header>
          {!reasons.size && <p className="sheet-sub">No chats need your attention.</p>}
          <div className="attention-list">
            {sessions.filter((s) => reasons.has(s.id)).sort((a, b) => b.updatedAt - a.updatedAt).map((session) => {
              const reason = reasons.get(session.id)!;
              const folder = sessionProjectFolder(session);
              const project = projects.find((p) => p.folder === folder)?.name || folderLabel(folder, "Chats");
              return (
                <button key={session.id} className="attention-row" type="button" onClick={() => void jump(session.id, reason)}>
                  <span>
                    <strong>{session.title}</strong>
                    <small title={folder}>{project}</small>
                  </span>
                  <span>{reason}</span>
                  <ArrowRight size={14} />
                </button>
              );
            })}
          </div>
        </SheetDialog>,
        document.body,
      )}
    </>
  );
}
