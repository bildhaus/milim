import { invoke } from "@tauri-apps/api/core";
import type { ResponseMetrics } from "../api.js";
import { formatThreadMetrics, summarizeResponseMetrics } from "./usageMetrics.js";

export const CHECKS = ["git diff --check", "cargo test", "npm test", "pnpm test", "go test ./..."] as const;
export const PRIORITIES = ["Low", "Normal", "High"];
export type Check = typeof CHECKS[number];
export type Task = {
  id: string; thread: string; prompt: string; model: string; folder: string; priority: number;
  check: Check | null; retries: number; created: number;
  status: "queued" | "paused" | "running" | "checking" | "completed" | "failed" | "cancelled";
  attempts: { run_id: string; passed: boolean | null; metrics: ResponseMetrics | null }[];
  detail: string;
};
export type Board = { tasks: Task[]; limit: number };
export type TaskAction =
  | { kind: "list" | "clear" }
  | { kind: "add" } & Pick<Task, "id" | "thread" | "prompt" | "model" | "folder" | "priority" | "check" | "retries">
  | { kind: "priority"; id: string; priority: number }
  | { kind: "limit"; limit: number }
  | { kind: "cancel" | "resume"; id: string };

export function desktopTasks(action: TaskAction) {
  return invoke<Board>("desktop_tasks", { action });
}

export function activeTask(task: Task) {
  return task.status === "running" || task.status === "checking";
}

export function taskOrder(a: Task, b: Task) {
  const rank = (t: Task) => activeTask(t) ? 0 : t.status === "queued" ? 1 : t.status === "paused" ? 2 : 3;
  return rank(a) - rank(b) || (a.status === "queued" ? b.priority - a.priority || a.created - b.created : b.created - a.created);
}

export function taskMetrics(task: Task) {
  return formatThreadMetrics(summarizeResponseMetrics(task.attempts.map(({ metrics }) => ({
    role: "assistant", content: "", metrics: metrics ?? undefined,
  }))));
}
