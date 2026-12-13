import { strict as assert } from "node:assert";
import type { ChatMessage } from "../src/api.js";
import { attentionByThread, controlAttention } from "../src/lib/attention.js";
import type { Project, Session, ThreadSettings } from "../src/sessions/store.js";

const session = (id: string, tail?: Partial<ChatMessage>): Session => ({
  id, title: id, createdAt: 1, updatedAt: 2,
  messages: tail ? [{ role: "assistant", content: "", ...tail }] : [],
});
const staleQuestion = session("answered", {
  userDecision: { id: "decision", kind: "ask_user", status: "pending", questions: [], fallback_text: "" },
});
const state = {
  sessions: [
    session("approval"), session("question"), session("plan"), session("workers"),
    session("queue"), session("busy"), session("running"), session("resolved"),
    { ...session("archived"), archivedAt: 5 },
    { ...session("hidden"), settings: { folder: "/archived" } as ThreadSettings },
    { ...session("blocked"), settings: { goal: { status: "blocked" } } as ThreadSettings },
    session("error", { streamTerminalOutcome: "interrupted" }),
    session("read", { streamTerminalOutcome: "interrupted" }),
    session("recovery", {
      approval: { kind: "claude_session_recovery", scope: "claude_session_recovery", status: "pending", requestedAt: 10 },
    }),
    staleQuestion,
    session("started"),
  ],
  projects: [{ folder: "/archived", archivedAt: 1 } as Project],
  workerRuns: [{ run: { parent_thread_id: "started", status: "proposed" } }],
  unreadSessionIds: ["error"],
  generatingSessionIds: [],
};

const snapshot = {
  threads: [{ id: "busy", busy: true }],
  active_runs: [{ thread_id: "running" }],
  pending_approvals: [
    { thread_id: "approval", status: "pending" },
    { thread_id: "approval", status: "pending" },
    { thread_id: "resolved", status: "approved" },
  ],
  queued_turns: ["queue", "busy", "running", "approval"].map((thread_id) => ({ thread_id })),
  proposed_worker_threads: ["workers", "archived", "hidden"],
  pending_decisions: { question: "ask_user", plan: "exit_plan_mode" },
} satisfies Parameters<typeof controlAttention>[0];
const attention = attentionByThread(state, controlAttention(snapshot));
assert.deepEqual(Object.fromEntries(attention), {
  approval: "Approval required", question: "Question", plan: "Plan ready",
  workers: "Worker proposal", queue: "Queue paused", blocked: "Goal blocked",
  recovery: "Approval required", error: "Run interrupted",
}, "one destination per chat, including unloaded threads, without stale decisions or running queues");

const legacy = attentionByThread(state, controlAttention({
  ...snapshot, pending_decisions: undefined, proposed_worker_threads: undefined,
}));
assert.equal(legacy.get("answered"), "Question");
assert.equal(legacy.get("started"), "Worker proposal");
const cleared = attentionByThread(state, controlAttention({
  ...snapshot, pending_approvals: [], queued_turns: [], pending_decisions: {}, proposed_worker_threads: [],
}));
assert.deepEqual([...cleared.keys()], ["blocked", "error", "recovery"], "a refresh clears resolved remote work");
