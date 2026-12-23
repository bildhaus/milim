import { useEffect } from "react";
import { streamControlEvents } from "../../api";
import { adoptGoalProgress, desktopGoals } from "../../lib/goalRuns";
import type { GoalSettings } from "../../lib/goals";
import { useSessions } from "../../sessions/store";

function adopt(threadId: string, remote: Partial<GoalSettings> | undefined) {
  const store = useSessions.getState();
  if (!store.sessions.some((session) => session.id === threadId)) return;
  const goal = adoptGoalProgress(store.getSettings(threadId).goal, remote);
  if (goal) store.updateSettings(threadId, { goal });
}

/** Start or resume a thread's goal in Rust and show its state at once. */
export async function startGoalInRust(
  action: Omit<Extract<Parameters<typeof desktopGoals>[0], { kind: "start" }>, "kind">,
) {
  const goals = await desktopGoals({ kind: "start", ...action });
  adopt(action.thread, goals[action.thread]);
}

/** Mirror Rust-owned goal progress into every thread, visible or not. */
export function useGoalRuns(enabled: boolean) {
  useEffect(() => {
    if (!enabled) return;
    const controller = new AbortController();
    const refresh = () =>
      desktopGoals({ kind: "list" })
        .then((goals) => {
          if (controller.signal.aborted) return;
          for (const [threadId, goal] of Object.entries(goals)) adopt(threadId, goal);
        })
        .catch((error) => console.warn("goal state refresh failed", error));
    void refresh();
    void streamControlEvents(controller.signal, (event) => {
      if (event.type === "goal.updated" && event.thread_id) {
        adopt(event.thread_id, event.data.goal as Partial<GoalSettings> | undefined);
      } else if (event.type === "sync.required") {
        void refresh();
      }
    });
    return () => controller.abort();
  }, [enabled]);
}
