import type { ChatMessage } from "../api";

export type GoalStatus =
  | "idle"
  | "running"
  | "waiting_for_worker_approval"
  | "paused"
  | "complete"
  | "blocked"
  | "error";

export interface GoalSettings {
  objective: string;
  successCriteria: string;
  constraints: string;
  status: GoalStatus;
  lastReason: string;
  nextPrompt: string;
  turns: number;
  startedAt: number | null;
  updatedAt: number | null;
  lastSeenAt: number | null;
  developerMaxTurns: number | null;
}

export const DEFAULT_GOAL_SETTINGS: GoalSettings = {
  objective: "",
  successCriteria: "",
  constraints: "",
  status: "idle",
  lastReason: "",
  nextPrompt: "",
  turns: 0,
  startedAt: null,
  updatedAt: null,
  lastSeenAt: null,
  developerMaxTurns: null,
};

const GOAL_STATUSES: GoalStatus[] = [
  "idle",
  "running",
  "waiting_for_worker_approval",
  "paused",
  "complete",
  "blocked",
  "error",
];

function stringValue(value: unknown): string {
  return typeof value === "string" ? value : "";
}

function nullableTimestamp(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

function maxTurnsValue(value: unknown): number | null {
  const numeric = typeof value === "number"
    ? value
    : typeof value === "string" && value.trim()
      ? Number(value)
      : null;
  return typeof numeric === "number" && Number.isFinite(numeric) && numeric > 0
    ? Math.floor(numeric)
    : null;
}

export function normalizeGoalSettings(
  value?: Partial<GoalSettings> | null,
  options: { pauseRunning?: boolean } = {},
): GoalSettings {
  const raw = value ?? {};
  const status = GOAL_STATUSES.includes(raw.status as GoalStatus) ? raw.status as GoalStatus : DEFAULT_GOAL_SETTINGS.status;
  return {
    objective: stringValue(raw.objective),
    successCriteria: stringValue(raw.successCriteria),
    constraints: stringValue(raw.constraints),
    status: options.pauseRunning && status === "running" ? "paused" : status,
    lastReason: stringValue(raw.lastReason),
    nextPrompt: stringValue(raw.nextPrompt),
    turns: typeof raw.turns === "number" && Number.isFinite(raw.turns) && raw.turns > 0 ? Math.floor(raw.turns) : 0,
    startedAt: nullableTimestamp(raw.startedAt),
    updatedAt: nullableTimestamp(raw.updatedAt),
    lastSeenAt: nullableTimestamp(raw.lastSeenAt),
    developerMaxTurns: maxTurnsValue(raw.developerMaxTurns),
  };
}

export function goalConfigured(goal: GoalSettings): boolean {
  return goal.objective.trim().length > 0;
}

export function goalChipVisible(goal: GoalSettings): boolean {
  const completeUnread = goal.status === "complete" && (goal.updatedAt ?? 0) > (goal.lastSeenAt ?? 0);
  return goal.status === "running" || goal.status === "waiting_for_worker_approval" || goal.status === "paused" || goal.status === "blocked" || goal.status === "error" || completeUnread;
}

export function goalInstructionMessage(goal: GoalSettings): ChatMessage | null {
  const objective = goal.objective.trim();
  if (!objective) return null;
  const lines = [
    "Active autonomous goal for this thread.",
    `Objective: ${objective}`,
    goal.successCriteria.trim() ? `Success criteria: ${goal.successCriteria.trim()}` : "",
    goal.constraints.trim() ? `Constraints: ${goal.constraints.trim()}` : "",
    "Work toward this goal in the visible assistant turn. Do not output goal-controller JSON in the visible reply.",
  ].filter(Boolean);
  return { role: "system", content: lines.join("\n") };
}

export type GoalDraft = {
  objective: string;
  successCriteria: string;
  constraints: string;
  developerMaxTurns: number | null;
};

/** Apply an edited draft to a thread's goal. */
export function draftToGoal(
  draft: GoalDraft,
  current: GoalSettings,
): GoalSettings {
  const contentChanged =
    draft.objective !== current.objective ||
    draft.successCriteria !== current.successCriteria ||
    draft.constraints !== current.constraints;
  const finished =
    current.status === "complete" ||
    current.status === "blocked" ||
    current.status === "error";
  const status = !draft.objective.trim()
    ? "idle"
    : current.status === "running"
      ? "paused"
      : contentChanged && finished
        ? "paused"
        : current.status;
  return normalizeGoalSettings({
    ...current,
    // A new objective after a finished goal is a new goal: its turn cap and
    // first prompt start over.
    ...(finished && draft.objective !== current.objective
      ? { turns: 0, startedAt: null, nextPrompt: "" }
      : {}),
    objective: draft.objective,
    successCriteria: draft.successCriteria,
    constraints: draft.constraints,
    developerMaxTurns: draft.developerMaxTurns,
    status,
    lastReason:
      current.status === "running"
        ? "Goal paused for edits."
        : current.lastReason,
    updatedAt: Date.now(),
  });
}
