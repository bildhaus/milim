import { invoke } from "@tauri-apps/api/core";
import type { ControlAttachmentV1 } from "../generated/control-v1.js";
import { goalConfigured, normalizeGoalSettings, type GoalSettings } from "./goals.js";

export type GoalRunAction =
  | { kind: "list" }
  | {
      kind: "start";
      thread: string;
      goal: GoalSettings;
      context?: string;
      attachments?: ControlAttachmentV1[];
    }
  | { kind: "pause"; thread: string; reason: string }
  | { kind: "forget"; thread: string };

/** Drive Rust-owned goal runs. Resolves to every saved goal by thread id. */
export function desktopGoals(action: GoalRunAction) {
  return invoke<Record<string, Partial<GoalSettings>>>("desktop_goals", { action });
}

/**
 * Fold Rust's progress into a thread's stored goal. The window owns what the
 * goal is, Rust owns how far it got, so an edit made while a run is stopping
 * is never undone by that run's last update. Returns null when there is
 * nothing newer to take.
 */
export function adoptGoalProgress(
  local: GoalSettings,
  remote: Partial<GoalSettings> | undefined,
): GoalSettings | null {
  // An empty objective means the goal was deleted here.
  if (!remote || !goalConfigured(local)) return null;
  // Equal times still count: a reload shows a running goal as paused until
  // Rust says otherwise.
  if ((remote.updatedAt ?? 0) < (local.updatedAt ?? 0)) return null;
  const next = normalizeGoalSettings({
    ...local,
    status: remote.status,
    lastReason: remote.lastReason,
    nextPrompt: remote.nextPrompt,
    turns: remote.turns,
    startedAt: remote.startedAt,
    updatedAt: remote.updatedAt,
  });
  return JSON.stringify(next) === JSON.stringify(local) ? null : next;
}
