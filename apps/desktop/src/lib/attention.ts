import { create } from "zustand";
import type { ControlBootstrapV1 } from "../api.js";
import { sessionProjectFolder, type Project, type Session } from "../sessions/store.js";
import { pendingAttentionKey } from "../ui/sounds.js";

export type AttentionReason =
  | "Approval required" | "Question" | "Plan ready" | "Worker proposal"
  | "Goal blocked" | "Goal failed" | "Queue paused" | "Run interrupted";

type AttentionBootstrap = Pick<ControlBootstrapV1, "pending_decisions" | "proposed_worker_threads"> & {
  threads: Pick<ControlBootstrapV1["threads"][number], "id" | "busy">[];
  active_runs: Pick<ControlBootstrapV1["active_runs"][number], "thread_id">[];
  pending_approvals: Pick<ControlBootstrapV1["pending_approvals"][number], "thread_id" | "status">[];
  queued_turns: Pick<ControlBootstrapV1["queued_turns"][number], "thread_id">[];
};

// Keep only routing information from the existing control sync. Never retain
// approval arguments, queued prompts or attachments in the shell.
export function controlAttention(bootstrap: AttentionBootstrap) {
  const reasons = new Map<string, AttentionReason>();
  const busy = new Set(bootstrap.active_runs.map((run) => run.thread_id));
  for (const thread of bootstrap.threads) if (thread.busy) busy.add(thread.id);
  for (const turn of bootstrap.queued_turns) {
    if (!busy.has(turn.thread_id)) reasons.set(turn.thread_id, "Queue paused");
  }
  for (const id of bootstrap.proposed_worker_threads ?? []) reasons.set(id, "Worker proposal");
  for (const [id, kind] of Object.entries(bootstrap.pending_decisions ?? {})) {
    reasons.set(id, kind === "ask_user" ? "Question" : "Plan ready");
  }
  for (const approval of bootstrap.pending_approvals) {
    if (approval.status === "pending") reasons.set(approval.thread_id, "Approval required");
  }
  return {
    reasons,
    hasDecisions: bootstrap.pending_decisions != null,
    hasWorkers: bootstrap.proposed_worker_threads != null,
  };
}

type ControlAttention = ReturnType<typeof controlAttention>;
export const useControlAttention = create<ControlAttention>(() => ({
  reasons: new Map(), hasDecisions: false, hasWorkers: false,
}));

type AttentionSessions = {
  sessions: readonly Session[];
  projects: readonly Project[];
  workerRuns: readonly { run: { parent_thread_id: string; status: string } }[];
  unreadSessionIds: readonly string[];
  generatingSessionIds: readonly string[];
};

// One destination per chat. A fresh canonical snapshot wins over an old
// transcript card when another client has already answered it.
export function attentionByThread(state: AttentionSessions, control: ControlAttention) {
  const reasons = new Map<string, AttentionReason>();
  const archived = new Set(state.projects.filter((p) => p.archivedAt).map((p) => p.folder));
  const proposed = new Set<string>();
  if (!control.hasWorkers) {
    for (const { run } of state.workerRuns) {
      if (run.status === "proposed") proposed.add(run.parent_thread_id);
    }
  }
  for (const session of state.sessions) {
    if (session.worker || session.archivedAt || archived.has(sessionProjectFolder(session))) continue;
    const { id, messages } = session;
    const tail = messages[messages.length - 1];
    const goal = session.settings?.goal;
    let reason = control.reasons.get(id);
    if (tail?.approval?.status === "pending" ||
        (tail && !tail.runId && state.generatingSessionIds.includes(id) && pendingAttentionKey([tail]))) {
      reason = "Approval required";
    } else if (!control.hasDecisions && tail?.userDecision?.status === "pending") {
      reason ??= tail.userDecision.kind === "ask_user" ? "Question" : "Plan ready";
    } else if (tail?.plan?.status === "proposed") {
      reason ??= "Plan ready";
    } else if (proposed.has(id)) {
      reason ??= "Worker proposal";
    } else if (goal?.status === "blocked" || goal?.status === "error") {
      reason ??= goal.status === "blocked" ? "Goal blocked" : "Goal failed";
    } else if ((tail?.run?.status === "error" || tail?.streamTerminalOutcome === "interrupted")
        && state.unreadSessionIds.includes(id)) {
      reason ??= "Run interrupted";
    }
    if (reason) reasons.set(id, reason);
  }
  return reasons;
}
