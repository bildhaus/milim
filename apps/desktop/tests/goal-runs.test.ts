import assert from "node:assert/strict";
import { adoptGoalProgress } from "../src/lib/goalRuns.js";
import { DEFAULT_GOAL_SETTINGS, draftToGoal, normalizeGoalSettings } from "../src/lib/goals.js";

const local = normalizeGoalSettings({
  ...DEFAULT_GOAL_SETTINGS,
  objective: "Ship it",
  status: "paused",
  updatedAt: 100,
  lastSeenAt: 90,
});

// A reload shows a running goal as paused at the same timestamp.
const running = adoptGoalProgress(local, { objective: "Ship it", status: "running", turns: 3, updatedAt: 100 });
assert.equal(running?.status, "running");
assert.equal(running?.turns, 3);
assert.equal(running?.lastSeenAt, 90, "read state belongs to the window");

// The user edited the goal while its last turn was stopping.
const edited = { ...local, objective: "Ship something else", updatedAt: 200 };
assert.equal(
  adoptGoalProgress(edited, { objective: "Ship it", status: "paused", turns: 1, updatedAt: 250 })?.objective,
  "Ship something else",
  "Rust progress must not undo an edit",
);
assert.equal(adoptGoalProgress(edited, { status: "running", updatedAt: 150 }), null, "stale progress is ignored");

// A deleted goal stays deleted when a late event arrives.
assert.equal(
  adoptGoalProgress(normalizeGoalSettings(DEFAULT_GOAL_SETTINGS), { objective: "Ship it", status: "running", updatedAt: 300 }),
  null,
);
assert.equal(adoptGoalProgress(local, undefined), null);
assert.equal(adoptGoalProgress(local, { ...local }), null, "unchanged progress must not rewrite the session");

// A new objective after a finished goal starts its turn cap and prompt over.
const finished = normalizeGoalSettings({
  ...local, status: "complete", turns: 9, startedAt: 50, nextPrompt: "Old step",
});
const draft = { objective: "Next job", successCriteria: "", constraints: "", developerMaxTurns: 10 };
const fresh = draftToGoal(draft, finished);
assert.deepEqual([fresh.status, fresh.turns, fresh.startedAt, fresh.nextPrompt], ["paused", 0, null, ""]);
// Refining a paused goal keeps its progress.
assert.equal(draftToGoal(draft, { ...finished, status: "paused" }).turns, 9);
