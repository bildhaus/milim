import { useEffect, useRef, useState } from "react";
import { useControlAttention } from "../lib/attention";
import { activeTask, CHECKS, desktopTasks, PRIORITIES, taskMetrics, taskOrder, type Board, type Check, type TaskAction } from "../lib/desktopTasks";
import { folderLabel } from "../lib/projectColors";
import { syncTaskOutcomes } from "../lib/routingHistory";
import { formatResponseMetrics } from "../lib/usageMetrics";
import { flushDeferredUserStateWrites } from "../persistence/userStateStorage";
import { sessionProjectFolder, useSessions } from "../sessions/store";
import { SheetDialog } from "./SheetDialog";
import { X } from "./icons";
import "./tasks.css";

export default function TaskSheet({ thread, initialDraft, blocked, onOpen, onClose }: {
  thread: string; initialDraft: string; blocked: boolean; onOpen: (id: string) => void; onClose: () => void;
}) {
  const sessions = useSessions((s) => s.sessions);
  const host = useSessions((s) => s.hostBusySessionIds);
  const generating = useSessions((s) => s.generatingSessionIds);
  const reasons = useControlAttention((s) => s.reasons);
  const [board, setBoard] = useState<Board>();
  const [error, setError] = useState("");
  const [saving, setSaving] = useState(false);
  const [prompt, setPrompt] = useState(initialDraft);
  const [check, setCheck] = useState<Check | "">("");
  const [retries, setRetries] = useState(0);
  const [priority, setPriority] = useState(1);
  const [adding, setAdding] = useState(Boolean(initialDraft));
  const request = useRef(0);
  const submission = useRef({ key: "", id: "" });
  const chat = sessions.find((s) => s.id === thread);
  const settings = chat?.settings;
  const folder = settings?.folder.trim() ?? "";
  const canCheck = folder && !settings?.sandbox && settings?.toolApproval !== "guarded";
  const tasks = [...(board?.tasks ?? [])].sort(taskOrder);
  const active = tasks.filter(activeTask);
  const busy = new Set([...host, ...generating]);
  const other = sessions.filter((s) => !s.archivedAt && !s.worker && (busy.has(s.id) || reasons.has(s.id))
    && !active.some((task) => task.thread === s.id));
  const finished = tasks.filter((task) => !activeTask(task) && !["queued", "paused"].includes(task.status));
  const recent = sessions.filter((s) => !s.archivedAt && !s.worker && !busy.has(s.id) && !reasons.has(s.id) &&
    !tasks.some((t) => t.thread === s.id) && s.messages[s.messages.length - 1]?.role === "assistant")
    .sort((a, b) => b.updatedAt - a.updatedAt).slice(0, 8);

  useEffect(() => {
    if (saving) return;
    const id = ++request.current;
    let timer: number;
    async function refresh() {
      try {
        const next = await desktopTasks({ kind: "list" });
        if (request.current !== id) return;
        setBoard(next);
        if (next.tasks.some(activeTask)) timer = window.setTimeout(refresh, 1200);
      } catch (e) {
        if (request.current === id) setError(String(e));
      }
    }
    void refresh();
    return () => { request.current++; window.clearTimeout(timer); };
  }, [saving]);

  async function change(action: TaskAction) {
    if (saving) return;
    request.current++;
    setSaving(true);
    setError("");
    try {
      if (action.kind === "add") await flushDeferredUserStateWrites("milim.sessions");
      if (action.kind === "clear") await syncTaskOutcomes();
      setBoard(await desktopTasks(action));
      if (action.kind === "add") {
        submission.current.key = "";
        setAdding(false);
        setPrompt("");
        setPriority(1);
        setCheck("");
        setRetries(0);
      }
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  }

  return (
    <SheetDialog title="Tasks" className="sheet tasks-sheet" testId="tasks" onClose={onClose}>
      <div className="sheet-header">
        <h2>Tasks</h2>
        <button type="button" className="icon-btn" aria-label="Close tasks" onClick={onClose}><X size={16} /></button>
      </div>
      <div className="tasks-toolbar">
        <label>Run up to <select aria-label="Parallel tasks" value={board?.limit ?? 2} disabled={!board || saving}
          onChange={(e) => void change({ kind: "limit", limit: Number(e.target.value) })}>
          {[1, 2, 3, 4].map((n) => <option key={n}>{n}</option>)}
        </select> at once</label>
        {!adding && <button type="button" className="btn-accent" onClick={() => setAdding(true)}>New task</button>}
      </div>
      {error && <p className="sheet-hint error" role="alert">{error}</p>}
      {adding && <form onSubmit={(e) => {
        e.preventDefault();
        if (!settings?.model || blocked || !prompt.trim() || (check && !canCheck)) return;
        const task = { thread, model: settings.model, folder, prompt: prompt.trim(), priority,
          check: check || null, retries: check ? retries : 0 };
        const key = JSON.stringify(task);
        if (key !== submission.current.key) submission.current = { key, id: crypto.randomUUID() };
        void change({ kind: "add", id: submission.current.id, ...task });
      }}>
        <strong>{chat?.title && `${chat.title} · `}{settings?.model || "Choose a model"}</strong>
        <textarea autoFocus className="app-confirmation-input" aria-label="Task prompt" placeholder="What should run in this chat?"
          rows={3} value={prompt} onChange={(e) => setPrompt(e.target.value)} disabled={saving} />
        <div className="tasks-options">
          <select aria-label="Priority" value={priority} onChange={(e) => setPriority(Number(e.target.value))}>
            {PRIORITIES.map((name, i) => <option key={name} value={i}>{name} priority</option>)}
          </select>
          {canCheck && <select aria-label="Verify after each attempt" value={check} onChange={(e) => setCheck(e.target.value as Check | "")}>
            <option value="">No automatic check</option>
            {CHECKS.map((command) => <option key={command}>{command}</option>)}
          </select>}
          {check && <select aria-label="Repair attempts" value={retries} onChange={(e) => setRetries(Number(e.target.value))}>
            <option value="0">Report failure</option><option value="1">Retry once</option><option value="2">Retry twice</option>
          </select>}
        </div>
        {check && <span>Run {check} locally in {folder} after each attempt. Only allow this for projects you trust.</span>}
        {blocked && <span>Choose a regular chat outside Plan, Goal or workflow mode.</span>}
        <div className="tasks-options">
          <button type="button" className="btn-ghost" onClick={() => setAdding(false)}>Cancel</button>
          <button className="btn-accent" disabled={saving || !board || blocked || !prompt.trim() || !settings?.model || Boolean(check && !canCheck)}>
            {check ? "Queue and verify" : "Queue task"}
          </button>
        </div>
      </form>}
      <div className="task-list">
        {other.map((s) => <button key={s.id} type="button" className="task-link" onClick={() => onOpen(s.id)}>
          <strong>{s.title}</strong><span>{folderLabel(sessionProjectFolder(s), "Chats")} · {reasons.get(s.id) || "Running"}</span>
        </button>)}
        {!other.length && !tasks.length && !adding && board && <p className="sheet-sub">No tasks running. Queue work in this chat and follow progress here across projects.</p>}
        {tasks.map((task) => {
          const session = sessions.find((item) => item.id === task.thread);
          const pending = task.status === "paused" || task.status === "queued";
          const status = activeTask(task) && reasons.get(task.thread) || task.status;
          return <article key={task.id}>
            <div className="tasks-toolbar">
              <strong>{task.prompt}</strong>
              <span className={task.status === "failed" ? "task-failure" : ""}>{status}</span>
            </div>
            <span>{[folderLabel(task.folder, "Chats"), task.model, task.check,
              task.retries > 0 && `Attempt ${task.attempts.length} of ${task.retries + 1}`, taskMetrics(task)].filter(Boolean).join(" · ")}</span>
            {task.detail && (task.detail.includes("\n")
              ? <details><summary>{task.detail.split("\n")[0]}</summary><pre>{task.detail.slice(task.detail.indexOf("\n") + 1)}</pre></details>
              : <span>{task.detail}</span>)}
            {task.status === "paused" && task.check && <span>Resuming allows {task.check} to run in {task.folder}.</span>}
            <div className="tasks-options">
              {session && <button type="button" className="btn-ghost" onClick={() => onOpen(task.thread)}>Open chat</button>}
              {task.status === "queued" && <select aria-label="Change priority" value={task.priority} disabled={saving}
                onChange={(e) => void change({ kind: "priority", id: task.id, priority: Number(e.target.value) })}>
                {PRIORITIES.map((name, i) => <option key={name} value={i}>{name} priority</option>)}
              </select>}
              {task.status === "paused" && <button type="button" className="btn-ghost" disabled={saving}
                onClick={() => void change({ kind: "resume", id: task.id })}>Resume{task.check ? " and verify" : ""}</button>}
              {(pending || activeTask(task)) && <button type="button" className="btn-ghost" disabled={saving}
                onClick={() => void change({ kind: "cancel", id: task.id })}>{pending ? "Cancel" : "Stop"}</button>}
            </div>
          </article>;
        })}
        {finished.length > 0 && <button type="button" className="btn-ghost" disabled={saving} onClick={() => void change({kind: "clear"})}>Clear finished tasks</button>}
        {recent.length > 0 && <details><summary>Recent replies</summary>
          {recent.map((s) => <button key={s.id} type="button" className="task-link" onClick={() => onOpen(s.id)}>
            <strong>{s.title}</strong><span>{folderLabel(sessionProjectFolder(s), "Chats")} · {formatResponseMetrics(s.messages[s.messages.length - 1].metrics) || "Open chat"}</span>
          </button>)}
        </details>}
      </div>
    </SheetDialog>
  );
}
