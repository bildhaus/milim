import { runWorkspaceGitAction, type ChatMessage } from "../api.js";
import { useSessions, type RetryWorkspace, type Session } from "../sessions/store.js";
import { branchBoundary, branchCanonicalSession } from "./threadHistory.js";
import { formatThreadMetrics, summarizeResponseMetrics } from "./usageMetrics.js";

export const comparisonInstructions = "Run relevant checks in this worktree. End with one line starting with Tests: and list what passed, failed, or was not run.";

export function comparisonGroups(sessions: Session[], sourceId: string) {
  const groups = new Map<string, Session[]>();
  for (const session of sessions) {
    const retry = session.retryWorkspace;
    if (!retry?.comparisonModel || retry.sourceSessionId !== sourceId) continue;
    const group = groups.get(retry.baseCheckpoint) ?? [];
    group.push(session);
    groups.set(retry.baseCheckpoint, group);
  }
  return [...groups.entries()].sort(([, a], [, b]) => b[0].retryWorkspace!.createdAt - a[0].retryWorkspace!.createdAt);
}

export function comparisonReport(messages: ChatMessage[]) {
  // Canonical branching removes run IDs from the copied prefix.
  const own = messages.filter((message) => message.runId);
  const reply = [...own].reverse().find((message) => message.role === "assistant");
  const summary = summarizeResponseMetrics(own);
  return {
    task: own.find((message) => message.role === "user")?.content.split(comparisonInstructions)[0].trim(),
    reply,
    tests: reply?.content.match(/^\s*\**Tests\**:\**[ \t]*(.+)$/im)?.[1]?.trim(),
    metrics: [formatThreadMetrics(summary), summary.costUsd == null && "Cost unavailable"].filter(Boolean).join(" · "),
  };
}

type SendCandidate = (id: string, model: string, prompt: string) => Promise<{ status: string; error?: string }>;

function recordFailure(id: string, error: string) {
  const store = useSessions.getState();
  const retry = store.sessions.find((session) => session.id === id)?.retryWorkspace;
  if (retry) store.setRetryWorkspace(id, { ...retry, comparisonError: error });
}

export async function startComparison(source: Session, models: string[], draft: string, send: SendCandidate) {
  const originalFolder = source.settings?.folder.trim();
  if (!originalFolder || !draft.trim() || models.length < 2 || models.length > 3 ||
      models.some((model) => !model) || new Set(models).size !== models.length) {
    throw new Error("Choose a Git project, a task and two or three different models.");
  }
  const boundary = branchBoundary(source.messages[source.messages.length - 1]);
  const base = await runWorkspaceGitAction("checkpoint", { folder: originalFolder, message: "Model comparison" });
  if (!base.ok || !base.checkpoint) throw new Error(base.message || "A Git checkpoint is required.");
  const path = (value: string) => value.replace(/\\/g, "/").replace(/\/$/, "");
  if (!base.root || path(originalFolder) !== path(base.root)) {
    throw new Error("Open the Git repository root to compare models.");
  }
  const createdAt = Date.now();
  const children: { id: string; model: string }[] = [];
  let unassigned = "";
  // Serialize Git setup, then launch all turns together. Never send a partial batch.
  try {
    for (const model of models) {
      const result = await runWorkspaceGitAction("create_retry_worktree", { folder: originalFolder, checkpoint: base.checkpoint });
      if (!result.ok || !result.worktree) throw new Error(result.message || "Could not isolate the workspace.");
      unassigned = result.worktree;
      const retry = {
        sourceSessionId: source.id, originalFolder, baseCheckpoint: base.checkpoint,
        createdAt, worktreeFolder: result.worktree, comparisonModel: model,
      };
      const id = await branchCanonicalSession(source.id, boundary, {
        model, folder: result.worktree, activeAgentId: null, planMode: false,
      }, null, retry);
      if (!id) throw new Error("Could not create the comparison thread.");
      unassigned = "";
      children.push({ id, model });
    }
  } catch (error) {
    for (const { id } of children) recordFailure(id, "Setup failed. No task was sent.");
    if (unassigned) {
      const removed = await runWorkspaceGitAction("remove_retry_worktree", {
        folder: originalFolder, worktree: unassigned,
      }).catch(() => null);
      if (!removed?.ok) throw new Error(`${error} The unused worktree remains at ${unassigned}.`);
    }
    throw error;
  }
  const prompt = draft.trim() + "\n\n" + comparisonInstructions;
  for (const { id, model } of children) {
    void send(id, model, prompt).then((result) => {
      if (result.error || result.status === "aborted") recordFailure(id, result.error || "Stopped");
    }).catch((error) => recordFailure(id, String(error)));
  }
  return base.checkpoint;
}

export async function comparisonDiff(retry: RetryWorkspace, reviewedCheckpoint?: string) {
  const result = await runWorkspaceGitAction(reviewedCheckpoint ? "apply_retry_worktree" : "review_retry_worktree", {
    folder: retry.originalFolder,
    worktree: retry.worktreeFolder,
    checkpoint: retry.baseCheckpoint,
    diff_base: reviewedCheckpoint,
  });
  if (!result.ok) throw new Error([result.message, ...(result.conflicts ?? [])].join(" "));
  if (!reviewedCheckpoint && (!result.checkpoint || result.truncated)) {
    throw new Error("The complete diff is unavailable. Inspect the candidate in its thread.");
  }
  return result;
}
