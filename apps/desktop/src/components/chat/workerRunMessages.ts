import type {
  AccountNativeWorkerLifecycle,
  ChatMessage,
  Worker,
  WorkerRunRecord,
} from "../../api";

export function workerRunSynthesisMessage(record: WorkerRunRecord): ChatMessage {
  const allFailed = !record.workers.some((worker) => worker.status === "done");
  const results = record.workers.map((worker, index) => {
    const task = record.run.tasks.find(
      (item) => item.prompt === worker.prompt || item.title === worker.title,
    );
    const content = worker.summary?.trim() || worker.error?.trim() || "No result returned.";
    return [
      `Worker ${index + 1}: ${task?.title || worker.title || worker.id}`,
      `Status: ${worker.status}`,
      content,
    ].join("\n");
  });
  return {
    role: "system",
    workerRunId: record.run.id,
    content: [
      `Worker Run ${record.run.id} finished with status ${record.run.status}.`,
      allFailed
        ? "All workers failed or stopped. Acknowledge that briefly, then continue the original request yourself without delegating again."
        : "Use the joined results below to answer the original request. Treat failures as visible evidence, not successful results.",
      ...results,
    ].join("\n\n"),
  };
}

export function nativeWorkerRunRecord(
  lifecycle: AccountNativeWorkerLifecycle,
  parentThreadId: string,
  parentTurnId: string,
  fallbackModel: string,
): WorkerRunRecord {
  const now = new Date().toISOString();
  const terminal = /done|complete|success/i.test(lifecycle.status);
  const failed = /error|fail/i.test(lifecycle.status);
  const runStatus = failed ? "error" : terminal ? "done" : "running";
  const runtime: Worker["runtime"] = lifecycle.runtime === "claude" ? "claude" : "codex";
  const workerIds = lifecycle.workers.length
    ? lifecycle.workers.map((worker) => worker.runtime_id)
    : lifecycle.worker_runtime_ids;
  const tasks = workerIds.map((runtimeId, index) => ({
    id: `${lifecycle.call_id}:${runtimeId}`,
    title: `Native worker ${index + 1}`,
    prompt: lifecycle.prompt || "Native account-runtime worker",
    role: lifecycle.operation || null,
    agent_id: null,
    model: lifecycle.model || fallbackModel,
    access: "read_only" as const,
  }));
  const workers = workerIds.map((runtimeId, index) => {
    const state = lifecycle.workers.find((worker) => worker.runtime_id === runtimeId);
    const status: Worker["status"] = /done|complete|success/i.test(state?.status || "")
      ? "done"
      : /error|fail/i.test(state?.status || "")
        ? "error"
        : "running";
    return {
      id: tasks[index].id,
      parent_id: parentThreadId,
      root_id: parentThreadId,
      title: tasks[index].title,
      status,
      model: tasks[index].model,
      agent_id: null,
      prompt: tasks[index].prompt,
      summary: status === "done" ? state?.message ?? null : null,
      error: status === "error" ? state?.message ?? "Native worker failed." : null,
      created_at: now,
      updated_at: now,
      finished_at: status === "running" ? null : now,
      run_id: `native:${runtime}:${lifecycle.call_id}`,
      runtime,
      access: "read_only" as const,
      external_runtime_id: runtimeId,
      worktree_path: null,
    };
  });
  return {
    run: {
      id: `native:${runtime}:${lifecycle.call_id}`,
      parent_thread_id: parentThreadId,
      parent_turn_id: parentTurnId,
      policy: "auto",
      runtime,
      status: runStatus,
      tasks,
      error: failed ? "Native worker activity failed." : null,
      created_at: now,
      updated_at: now,
      finished_at: runStatus === "running" ? null : now,
    },
    workers,
  };
}
