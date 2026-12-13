import type { ChatMessage } from "../api.js";

export type Workflow = { id: string; name: string; steps: string[] };

export function parseWorkflows(raw: string | null): Workflow[] {
  if (!raw) return [];
  const saved = JSON.parse(raw);
  if (!Array.isArray(saved) || !saved.every((item) =>
    item && typeof item.id === "string" && item.id &&
    typeof item.name === "string" && item.name.trim() &&
    Array.isArray(item.steps) && item.steps.length &&
    item.steps.every((step: unknown) => typeof step === "string" && step.trim())
  )) throw new Error("Could not read the saved workflows.");
  return saved;
}

function completedReply(message?: ChatMessage) {
  if (message?.role !== "assistant" || message.userDecision || message.approval ||
    message.plan || message.workerRunId || message.mailboxReply || message.mediaResults?.length ||
    ("interruption" in message && message.interruption)) return false;
  // The stored canonical message has final metrics but may lack the live stream projection.
  if (message.streamTerminalOutcome) return message.streamTerminalOutcome === "completed";
  if (message.run) return message.run.status === "done";
  return Boolean(message.runId && message.metrics?.endedAt);
}

export function extractWorkflowSteps(messages: ChatMessage[]): string[] {
  const prompts: string[] = [];
  messages.forEach((message, i) => {
    if (message.role !== "user" || !message.content.trim() || message.attachments?.length ||
      message.reviewComments?.length || message.answersDecision || message.steering ||
      message.steeringPending || message.mailboxOrigin || message.reviewFromModel ||
      message.mediaRequestId || message.workerRunId) return;
    const reply = messages[i + 1];
    if (!completedReply(reply) || (message.runId && message.runId !== reply.runId)) return;
    prompts.push(message.content.trim());
  });
  return prompts;
}

const variable = /\{\{\s*([A-Za-z_][A-Za-z_0-9]*)\s*\}\}/g;

export function workflowInputs(steps: string[]): string[] {
  return [...new Set(steps.flatMap((step) => Array.from(step.matchAll(variable), (m) => m[1])))];
}

export function resolveWorkflow(steps: string[], values: ReadonlyMap<string, string>): string[] | null {
  if (!steps.length || steps.some((step) => !step.trim()) ||
    workflowInputs(steps).some((key) => !values.get(key)?.trim())) return null;
  return steps.map((step) => step.replace(variable, (_, key) => values.get(key)!).trim());
}

type TurnResult = { status: "done" | "aborted" | "error" | "skipped"; messages: ChatMessage[]; error?: string };

export async function runWorkflow(
  steps: string[],
  canContinue: () => boolean,
  send: (prompt: string, index: number) => Promise<TurnResult>,
): Promise<string | null> {
  for (const [index, prompt] of steps.entries()) {
    if (!canContinue()) return "Workflow stopped before step " + (index + 1) + ".";
    const result = await send(prompt, index);
    if (result.status !== "done") return result.error || "Workflow stopped at step " + (index + 1) + ".";
    const reply = result.messages[result.messages.length - 1];
    if (!completedReply(reply) || reply.streamParts?.some((part) =>
      part.kind === "event" && part.approvalStatus
    )) return "Workflow stopped. Review the latest reply before continuing.";
  }
  return null;
}
