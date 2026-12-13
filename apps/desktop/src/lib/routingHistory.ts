import type { Board } from "./desktopTasks.js";
import type { RunInspectionV1 } from "../api.js";
import { readUserStateKey, writeUserStateKey } from "../persistence/userStateStorage.js";

const HISTORY_KEY = "milim.routingHistory.v1";
const HISTORY_LIMIT = 250;
const TASKS = ["debugging", "review", "refactoring", "testing", "implementation", "explanation", "general"] as const;
type RoutingTask = (typeof TASKS)[number];

export interface RoutingOutcome {
  runId: string;
  model: string;
  task: RoutingTask;
  source: "user" | "check";
  passed: boolean;
}

export function routingModelId(adapter: string, model: string): string {
  return ["codex", "claude", "opencode", "pi"].includes(adapter) ? `${adapter}:${model}` : model;
}

/** The frozen request survives model switches, regeneration and transcript paging. */
export function routingRequest({ run, composition }: RunInspectionV1, threadId: string) {
  if (run.thread_id !== threadId || run.status !== "completed") return null;
  for (const section of composition?.prompt_sections ?? []) {
    if (section && typeof section === "object" && !Array.isArray(section)
      && section.kind === "user" && typeof section.content === "string") {
      return {
        runId: run.id,
        model: routingModelId(run.adapter, run.config.model),
        prompt: section.content.split(/\n\n(?:\[Attached files\]|<milim_review_context>)/, 1)[0],
      };
    }
  }
  return null;
}

/** Classify only the request. An assistant's claims are never evidence. */
export function routingTask(prompt: string): RoutingTask {
  if (/\b(fix|debug|troubleshoot|investigate|diagnose|root cause|regression)\b/i.test(prompt)) return "debugging";
  if (/\b(review|audit|assess)\b/i.test(prompt)) return "review";
  if (/\b(refactor|migrate|migration|restructure|optimize)\b/i.test(prompt)) return "refactoring";
  if (/\b(tests?|testing|coverage|specs?)\b/i.test(prompt)) return "testing";
  if (/\b(add|implement|create|build|design)\b/i.test(prompt)) return "implementation";
  if (/\b(explain|why|how|describe|summarize)\b/i.test(prompt)) return "explanation";
  return "general";
}

export async function readRoutingHistory(): Promise<RoutingOutcome[]> {
  const raw = await readUserStateKey(HISTORY_KEY);
  if (!raw) return [];
  let rows: unknown;
  try {
    rows = JSON.parse(raw);
  } catch {
    return [];
  }
  if (!Array.isArray(rows)) return [];
  return rows.slice(-HISTORY_LIMIT).filter((row) =>
    typeof row?.runId === "string" && typeof row.model === "string"
    && TASKS.includes(row.task) && typeof row.passed === "boolean"
    && (row.source === "user" || row.source === "check"));
}

// Concurrent check completions share one local store. Count one verdict per
// run, with an explicit review taking precedence over an automated result.
let pendingWrite = Promise.resolve();
export function recordRoutingOutcome(
  { runId, model, prompt, source, passed }: Omit<RoutingOutcome, "task"> & { prompt: string },
): Promise<void> {
  const task = routingTask(prompt);
  const write = pendingWrite.then(async () => {
    const rows = await readRoutingHistory();
    if (source === "check" && rows.some((row) => row.runId === runId && row.source === "user")) return;
    const next = rows.filter((row) => row.runId !== runId);
    next.push({ runId, model, task, source, passed });
    await writeUserStateKey(HISTORY_KEY, JSON.stringify(next.slice(-HISTORY_LIMIT)));
  });
  pendingWrite = write.catch(() => {});
  return write;
}

// Import completed checks even when the task sheet was closed during execution.
// One verdict per run. Reopening Auto must not move older samples to the front.
export function syncTaskOutcomes(): Promise<RoutingOutcome[]> {
  const update = pendingWrite.then(async () => {
    const rows = await readRoutingHistory();
    const raw = await readUserStateKey("milim.desktopTasks.v1");
    if (!raw) return rows;
    const board: Board = JSON.parse(raw);
    const seen = new Set(rows.map((row) => row.runId));
    const additions: RoutingOutcome[] = [];
    for (const task of board.tasks) {
      for (const { run_id, passed } of task.attempts) {
        if (typeof passed !== "boolean" || seen.has(run_id)) continue;
        seen.add(run_id);
        additions.push({ runId: run_id, task: routingTask(task.prompt), model: task.model, passed, source: "check" });
      }
    }
    if (!additions.length) return rows;
    const next = rows.concat(additions).slice(-HISTORY_LIMIT);
    await writeUserStateKey(HISTORY_KEY, JSON.stringify(next));
    return next;
  });
  pendingWrite = update.then(() => {}, () => {});
  return update;
}

export function routingEvidence(history: RoutingOutcome[], model: string, task: RoutingTask) {
  const rows = history.filter((row) => row.model === model && row.task === task).slice(-20);
  const total = rows.length;
  if (!total) return null;
  const passed = rows.filter((row) => row.passed).length;
  const checks = rows.filter((row) => row.source === "check").length;
  return {
    // Smooth sparse samples toward zero. Evidence shifts the score by less
    // than one point and cannot override eligibility checks.
    weight: (2 * passed - total) / (total + 4),
    label: `${task} history · ${passed}/${total} passed (${checks} checked, ${total - checks} rated)`,
  };
}
