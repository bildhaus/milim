import { deepEqual, equal, match } from "node:assert/strict";
import { taskOrder, taskMetrics, type Task } from "../src/lib/desktopTasks.js";
import { recordRoutingOutcome, syncTaskOutcomes } from "../src/lib/routingHistory.js";
import { writeUserStateKey } from "../src/persistence/userStateStorage.js";

const task: Task = {
  id: "t", prompt: "Debug private problem", model: "codex:test", thread: "thread", folder: "/project",
  check: "cargo test", priority: 1, created: 1, retries: 2, status: "completed", detail: "",
  attempts: [
    { run_id: "r1", passed: false, metrics: { model: "test", startedAt: 1, durationMs: 500, costUsd: 0.01 } },
    { run_id: "r2", passed: true, metrics: { model: "test", startedAt: 2, durationMs: 500, costUsd: 0.02 } },
    { run_id: "r3", passed: null, metrics: null },
  ],
};
const tasks: Task[] = [task, { ...task, id: "low", priority: 0, status: "queued" },
  { ...task, id: "high", created: 2, priority: 2, status: "queued" }, { ...task, id: "busy", status: "checking" }];
deepEqual(tasks.sort(taskOrder).map((t) => t.id), ["busy", "high", "low", "t"]);
match(taskMetrics(task)!, /0[.]03/);

const map = new Map<string,string>();
Object.defineProperty(globalThis, "localStorage", { configurable: true, value: {
  getItem: (key: string) => map.get(key) ?? null,
  setItem: (key: string, value: string) => map.set(key, value),
}});
await writeUserStateKey("milim.desktopTasks.v1", JSON.stringify({ tasks:[task] }));
const rows = await syncTaskOutcomes();
equal(rows.length, 2);
deepEqual(rows[0], { runId: "r1", task: "debugging", model: task.model, passed: false, source: "check" });
deepEqual(await syncTaskOutcomes(), rows);
await recordRoutingOutcome({ runId:"r1", model: task.model, prompt:task.prompt, source:"user", passed:true });
equal((await syncTaskOutcomes()).find((row) => row.runId === "r1")?.passed, true);
