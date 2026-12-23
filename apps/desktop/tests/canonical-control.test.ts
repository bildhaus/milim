import { strict as assert } from "node:assert";
import {
  appendControlTimelineItems,
  canonicalNativeSessionAction,
  completedToolNames,
  controlQueuedMessage,
  controlRunError,
  hostBusySessionIdsFromBootstrap,
  isGoogleWorkspaceEditTool,
  mailboxMessagesFromTimeline,
  mergeMailboxMessages,
  mergeModelChangeMessages,
  mergeControlRunMessages,
  modelChangeMessagesFromTimeline,
  nativeWorkerLifecycles,
  pendingInputsAfterProjection,
  pendingSteerMessages,
  projectControlRunMessages,
  shouldReconcileControlRunProjection,
  shouldQueueCanonicalFollowup,
  streamPlaceholderMessageId,
} from "../src/lib/canonicalControl.js";
import type { ControlPendingInputV1, ControlQueuedTurnV1, ControlTimelineItemV1 } from "../src/api.js";

const item = (
  seq: number,
  type: string,
  data: Record<string, unknown>,
): ControlTimelineItemV1 => ({
  id: `event-${seq}`,
  thread_id: "thread-1",
  epoch: "epoch-1",
  seq,
  run_id: "run-1",
  type,
  data,
  created_at_ms: seq,
});

{
  const timeline: ControlTimelineItemV1[] = [];
  const known = new Set<string>();
  appendControlTimelineItems(timeline, known, [
    item(1, "assistant_delta", { text: "a" }),
    item(2, "assistant_delta", { text: "b" }),
  ]);
  appendControlTimelineItems(timeline, known, [
    item(2, "assistant_delta", { text: "b" }),
    item(3, "assistant_delta", { text: "c" }),
  ]);
  assert.deepEqual(
    timeline.map((entry) => entry.seq),
    [1, 2, 3],
    "overlapping timeline pages should not duplicate an epoch:seq item",
  );
  appendControlTimelineItems(timeline, known, [
    item(0, "run_status", { status: "accepted" }),
  ]);
  assert.deepEqual(
    timeline.map((entry) => `${entry.epoch}:${entry.seq}`),
    ["epoch-1:0", "epoch-1:1", "epoch-1:2", "epoch-1:3"],
    "an out-of-order page is re-sorted by seq",
  );

  // A rewritten timeline restarts seq under a new epoch. Its items replace the
  // old epoch's instead of interleaving with them by seq.
  const epoch2 = (seq: number, text: string): ControlTimelineItemV1 => ({
    ...item(seq, "assistant_delta", { text }),
    id: `epoch-2-event-${seq}`,
    epoch: "epoch-2",
  });
  appendControlTimelineItems(timeline, known, [epoch2(1, "x"), epoch2(2, "y")]);
  assert.deepEqual(
    timeline.map((entry) => `${entry.epoch}:${entry.seq}`),
    ["epoch-2:1", "epoch-2:2"],
    "a page from a new epoch should drop every item from the old epoch",
  );
  assert.deepEqual([...known].sort(), ["epoch-2:1", "epoch-2:2"], "the dedupe keys should follow the epoch change");
  appendControlTimelineItems(timeline, known, [epoch2(2, "y"), epoch2(3, "z")]);
  assert.deepEqual(
    timeline.map((entry) => entry.seq),
    [1, 2, 3],
    "later pages of the new epoch should merge as usual",
  );
  appendControlTimelineItems(timeline, known, [], "epoch-3");
  assert.deepEqual(timeline, [], "an empty page that reports a new epoch should still drop the old items");
  assert.equal(known.size, 0, "an empty page from a new epoch should clear the dedupe keys");
  appendControlTimelineItems(timeline, known, [epoch2(9, "stale"), { ...epoch2(1, "new"), epoch: "epoch-3" }], "epoch-3");
  assert.deepEqual(
    timeline.map((entry) => `${entry.epoch}:${entry.seq}`),
    ["epoch-3:1"],
    "items that do not belong to the page's epoch should be ignored",
  );
  appendControlTimelineItems(timeline, known, []);
  assert.equal(timeline.length, 1, "an empty page with no epoch should change nothing");
}

assert.deepEqual(
  canonicalNativeSessionAction([
    item(1, "session_established", { native_session_id: "codex-thread-1" }),
    item(2, "turn_completed", { native_session_id: "codex-thread-1" }),
  ], "run-1"),
  { kind: "set", nativeSessionId: "codex-thread-1" },
  "canonical timeline replication should copy the established native session into the renderer replica",
);
assert.deepEqual(
  canonicalNativeSessionAction([
    item(1, "session_established", { native_session_id: "codex-thread-1" }),
    item(2, "session_recovery_required", { native_session_id: "codex-thread-1" }),
    item(3, "turn_failed", { native_session_id: "codex-thread-1" }),
  ], "run-1"),
  { kind: "clear", expectedSessionId: "codex-thread-1" },
  "a failed terminal event after recovery must not restore the rejected session",
);
assert.equal(
  canonicalNativeSessionAction([
    item(1, "session_recovery_required", { native_session_id: "obsolete" }),
    { ...item(2, "session_established", { native_session_id: "current" }), run_id: "run-2" },
  ], "run-2")?.kind,
  "set",
  "recovery history from an older run must not clear the current run's binding",
);
assert.deepEqual(
  canonicalNativeSessionAction([
    item(1, "session_established", { native_session_id: "codex-thread-1" }),
    item(2, "message", { id: "assistant-1", role: "assistant", content: "done" }),
  ], "run-1"),
  { kind: "set", nativeSessionId: "codex-thread-1", lastSyncedMessageId: "assistant-1" },
  "completed native turns should advance the renderer's per-adapter sync cursor",
);

assert.equal(
  shouldQueueCanonicalFollowup("thread-1", ["thread-1"]),
  true,
  "a Rust-owned busy thread should queue canonically before the local run id reattaches",
);
assert.equal(
  shouldQueueCanonicalFollowup("thread-1", [], "run-1"),
  true,
  "an attached canonical run should queue canonically",
);
assert.equal(shouldQueueCanonicalFollowup("thread-1", []), false);
assert.deepEqual(
  hostBusySessionIdsFromBootstrap({
    threads: [{ id: "thread-1", busy: false, queued_turns: 1 }],
    active_runs: [],
    queued_turns: [{ thread_id: "thread-1" }],
  } as never),
  [],
  "a preserved queue without an active run must not keep the composer in stop mode",
);

const streaming = projectControlRunMessages(
  [
    item(1, "message", { id: "user-1", role: "user", content: "hello" }),
    item(2, "assistant_delta", { text: "hel", reasoning: "think" }),
    item(3, "assistant_delta", { text: "lo", reasoning: "" }),
  ],
  "run-1",
);
assert.equal(streaming.length, 2);
assert.equal(streaming[1].content, "hello");
assert.equal(streaming[1].id, "control-stream-run-1");

const streamedReasoning = projectControlRunMessages(
  [
    item(1, "assistant_delta", { text: "", reasoning: "first " }),
    item(2, "assistant_delta", { text: "", reasoning: "second " }),
    item(3, "assistant_delta", { text: "answer", reasoning: "" }),
    item(4, "assistant_delta", { text: " continued", reasoning: "" }),
  ],
  "run-1",
)[0];
assert.deepEqual(streamedReasoning.streamParts, [
  { kind: "thinking", content: "first second " },
  { kind: "text", content: "answer continued" },
]);

const interleavedReasoning = projectControlRunMessages(
  [
    item(1, "assistant_delta", { text: "Let me see what gcloud", reasoning: "" }),
    item(2, "assistant_delta", { text: "", reasoning: "working folder... " }),
    item(3, "assistant_delta", { text: " has configured.", reasoning: "" }),
  ],
  "run-1",
)[0];
assert.deepEqual(interleavedReasoning.streamParts, [
  { kind: "text", content: "Let me see what gcloud has configured." },
  { kind: "thinking", content: "working folder... " },
]);

const omittedClaudeReasoning = projectControlRunMessages(
  [
    item(1, "runtime_notice", {
      code: "claude_reasoning_diagnostics",
      message: "Claude reasoning stream diagnostics: raw_thinking_deltas=0, emitted_reasoning_events=0",
    }),
    item(2, "runtime_notice", {
      code: "claude_reasoning_omitted",
      message: "Claude did not emit a reasoning summary for this high-effort turn.",
    }),
    item(3, "assistant_delta", { text: "answer", reasoning: "" }),
  ],
  "run-1",
)[0];
assert.deepEqual(omittedClaudeReasoning.streamParts, [
  {
    kind: "event",
    eventType: "status",
    label: "No reasoning summary",
    detail: "Claude did not emit a reasoning summary for this high-effort turn.",
    status: "done",
  },
  { kind: "text", content: "answer" },
]);

const completed = projectControlRunMessages(
  [
    item(1, "message", { id: "user-1", role: "user", content: "hello" }),
    item(2, "assistant_delta", { text: "hello", reasoning: "think" }),
    item(3, "message", {
      id: "assistant-1",
      role: "assistant",
      content: "hello",
      reasoning: "think",
    }),
  ],
  "run-1",
);
assert.equal(completed[1].id, "assistant-1");

const completedWithSteer = projectControlRunMessages(
  [
    item(1, "message", { id: "user-1", role: "user", content: "original" }),
    item(2, "assistant_delta", { text: "working", reasoning: "" }),
    item(3, "message", {
      id: "steer-1",
      role: "user",
      content: "change direction",
      steering: true,
      steeringInboxId: "inbox-steer-1",
    }),
    item(4, "message", { id: "assistant-1", role: "assistant", content: "done" }),
  ],
  "run-1",
);
assert.deepEqual(
  completedWithSteer.map((message) => message.id),
  ["user-1", "steer-1", "assistant-1"],
  "an applied steer must remain a separate user turn without replacing the original prompt",
);
assert.equal(completedWithSteer[1].steering, true);
assert.equal(completedWithSteer[1].steeringInboxId, "inbox-steer-1");
assert.deepEqual(
  mergeControlRunMessages(
    [{ id: "optimistic-user", role: "user", content: "original" }],
    "run-1",
    completedWithSteer,
  ).map((message) => message.id),
  ["optimistic-user", "steer-1", "assistant-1"],
  "run reconciliation must preserve both the optimistic original prompt and the applied steer",
);
const pendingInputs = [
  {
    id: "inbox-steer-1",
    thread_id: "thread-1",
    target_run_id: "run-1",
    kind: "steer",
    state: "pending",
    display_text: "change direction",
    attachments: [],
    created_at_ms: 1,
  },
  {
    id: "inbox-steer-2",
    thread_id: "thread-1",
    target_run_id: "run-1",
    kind: "steer",
    state: "pending",
    display_text: "then verify it",
    attachments: [],
    created_at_ms: 2,
  },
] as ControlPendingInputV1[];
assert.deepEqual(
  pendingSteerMessages(pendingInputs, "thread-1", []).map((message) => ({
    content: message.content,
    pending: message.steeringPending,
    inboxId: message.steeringInboxId,
  })),
  [
    { content: "change direction", pending: true, inboxId: "inbox-steer-1" },
    { content: "then verify it", pending: true, inboxId: "inbox-steer-2" },
  ],
  "accepted steers must render immediately as pending transcript messages",
);
assert.deepEqual(
  pendingSteerMessages(pendingInputs, "thread-1", completedWithSteer).map((message) => message.steeringInboxId),
  ["inbox-steer-2"],
  "a canonical claimed steer must replace its pending transcript message",
);
assert.deepEqual(
  pendingInputsAfterProjection(pendingInputs, completedWithSteer).map((input) => input.id),
  ["inbox-steer-2"],
  "projecting an applied steer must clear only its matching pending indicator",
);

const completedWithProviderCost = projectControlRunMessages(
  [
    item(1, "message", {
      id: "assistant-cost",
      role: "assistant",
      content: "priced",
      metrics: {
        startedAt: 10,
        endedAt: 30,
        durationMs: 20,
        model: "provider:openrouter:openai/gpt-5",
        provider: "OpenRouter",
        usage: {
          prompt_tokens: 120_000,
          completion_tokens: 656,
          total_tokens: 120_656,
          cost_usd: 0.1745104,
          cache_read_tokens: 90_000,
        },
        costUsd: 0.1745104,
        costSource: "provider",
      },
    }),
  ],
  "run-1",
)[0];
assert.deepEqual(completedWithProviderCost.metrics, {
  startedAt: 10,
  endedAt: 30,
  durationMs: 20,
  model: "provider:openrouter:openai/gpt-5",
  provider: "OpenRouter",
  usage: {
    prompt_tokens: 120_000,
    completion_tokens: 656,
    total_tokens: 120_656,
    cache_read_tokens: 90_000,
  },
  costUsd: 0.1745104,
  costSource: "provider",
});

const longRunTimeline = [
  item(1, "start", {}),
  item(2, "message", { id: "user-long", role: "user", content: "long run" }),
  ...Array.from({ length: 600 }, (_, index) =>
    item(index + 3, "assistant_delta", { text: "", reasoning: `step-${index}` }),
  ),
  item(603, "message", {
    id: "assistant-long",
    role: "assistant",
    content: "done",
    reasoning: "complete reasoning",
  }),
];
const longRunTail = longRunTimeline.slice(-500);
assert.equal(
  shouldReconcileControlRunProjection(longRunTimeline, "run-1", true),
  true,
  "a complete timeline may refresh an existing run projection",
);
assert.equal(
  shouldReconcileControlRunProjection(longRunTail, "run-1", true),
  false,
  "an incomplete tail must not replace an existing full run projection",
);
assert.equal(
  shouldReconcileControlRunProjection(longRunTail, "run-1", false),
  true,
  "an incomplete tail may recover a run that has no renderer projection",
);
assert.equal(
  shouldReconcileControlRunProjection(longRunTimeline, "run-1", true, "run-1"),
  false,
  "background reconciliation must not compete with an attached run poller",
);

const afterUserDeletion = projectControlRunMessages(
  [
    item(1, "message", { id: "user-deleted", role: "user", content: "remove me" }),
    item(2, "message", { id: "assistant-kept", role: "assistant", content: "still here" }),
    {
      ...item(3, "message_deleted", { message_id: "user-deleted" }),
      run_id: null,
    },
  ],
  "run-1",
);
assert.deepEqual(
  afterUserDeletion.map((message) => message.id),
  ["assistant-kept"],
  "a canonical deletion tombstone must remove the projected message even though the tombstone is not run-scoped",
);

const afterAssistantDeletion = projectControlRunMessages(
  [
    item(1, "message", { id: "user-kept", role: "user", content: "keep me" }),
    item(2, "assistant_delta", { text: "temporary", reasoning: "" }),
    item(3, "message", { id: "assistant-deleted", role: "assistant", content: "temporary" }),
    {
      ...item(4, "message_deleted", { message_id: "assistant-deleted" }),
      run_id: null,
    },
  ],
  "run-1",
);
assert.deepEqual(
  afterAssistantDeletion.map((message) => message.id),
  ["user-kept"],
  "deleting a completed assistant message must not resurrect its streamed placeholder",
);

const afterPlaceholderDeletion = projectControlRunMessages(
  [
    item(1, "message", { id: "user-kept", role: "user", content: "keep me" }),
    item(2, "assistant_delta", { text: "partial", reasoning: "" }),
    item(3, "run_status", { run_id: "run-1", status: "failed", error: { message: "boom" } }),
    {
      ...item(4, "message_deleted", { message_id: streamPlaceholderMessageId("run-1") }),
      run_id: null,
    },
  ],
  "run-1",
);
assert.deepEqual(
  afterPlaceholderDeletion.map((message) => message.id),
  ["user-kept"],
  "a failed run's stream placeholder must stay gone once its tombstone is recorded",
);

const completedWithOrderedWork = projectControlRunMessages(
  [
    item(1, "assistant_delta", { text: "I'll inspect.", reasoning: "Planning." }),
    item(2, "tool_call", { call_id: "call-1", name: "shell" }),
    item(3, "tool_result", { call_id: "call-1", name: "shell" }),
    item(4, "assistant_delta", { text: "Complete.", reasoning: "" }),
    item(5, "message", {
      id: "assistant-ordered",
      role: "assistant",
      content: "I'll inspect.Complete.",
      reasoning: "Planning.",
    }),
  ],
  "run-1",
)[0];
assert.deepEqual(
  completedWithOrderedWork.streamParts?.map((part) =>
    part.kind === "event"
      ? `${part.kind}:${part.name}:${part.status}`
      : `${part.kind}:${part.content}`,
  ),
  [
    "text:I'll inspect.",
    "thinking:Planning.",
    "event:shell:done",
    "text:Complete.",
  ],
  "completion should preserve the streamed order around tool activity",
);

const reconciledTools = projectControlRunMessages(
  [
    item(1, "tool_call", {
      call_id: "call-1",
      name: "read_file",
    }),
    item(2, "tool_result", {
      call_id: "call-1",
      name: "read_file",
    }),
    item(3, "tool_start", {
      callId: "call-2",
      tool_name: "list_dir",
    }),
    item(4, "tool_end", {
      callId: "call-2",
      tool_name: "list_dir",
    }),
    item(5, "message", {
      id: "assistant-tools",
      role: "assistant",
      content: "done",
    }),
  ],
  "run-1",
)[0];
const reconciledParts = reconciledTools.streamParts ?? [];
assert.equal(reconciledParts.length, 3, "tool results should replace their starts instead of duplicating them");
assert.deepEqual(
  reconciledParts.filter((part) => part.kind === "event").map((part) => part.status),
  ["done", "done"],
  "canonical tool rows should be terminal when the assistant message is complete",
);

const sameNameTools = projectControlRunMessages(
  [
    item(1, "tool_call", { call_id: "call-a", name: "edit_file" }),
    item(2, "tool_call", { call_id: "call-b", name: "edit_file" }),
    item(3, "tool_result", { call_id: "call-a", name: "edit_file" }),
    item(4, "tool_result", { call_id: "call-b", name: "edit_file" }),
  ],
  "run-1",
)[0];
assert.deepEqual(
  sameNameTools.streamParts?.map((part) => part.kind === "event" ? [part.callId, part.status] : null),
  [["call-a", "done"], ["call-b", "done"]],
  "parallel tools with the same name should reconcile by call id",
);

const mismatchedToolIds = projectControlRunMessages(
  [
    item(1, "tool_call", { call_id: "call-left", name: "read_file" }),
    item(2, "tool_result", { call_id: "call-right", name: "read_file" }),
  ],
  "run-1",
)[0];
assert.deepEqual(
  mismatchedToolIds.streamParts?.map((part) => part.kind === "event" ? [part.callId, part.status] : null),
  [["call-left", "running"], ["call-right", "done"]],
  "a present call id should never fall back to a different same-name start",
);

const interruptedCanonicalTool = projectControlRunMessages(
  [
    item(1, "tool_call", { call_id: "call-interrupted", name: "shell" }),
    item(2, "run_status", { status: "aborted" }),
  ],
  "run-1",
)[0];
assert.equal(
  interruptedCanonicalTool.streamTerminalOutcome,
  "interrupted",
  "canonical aborted turns should not let the renderer synthesize a successful tool result",
);

const approval = projectControlRunMessages(
  [
    item(1, "tool_approval_required", {
      approval_id: "approval-1",
      name: "run_command",
    }),
    item(2, "approval_resolved", {
      approval_id: "approval-1",
      decision: "approve",
    }),
  ],
  "run-1",
)[0];
const approvalPart = approval.streamParts?.at(-1);
assert.equal(
  approvalPart?.kind === "event" ? approvalPart.approvalStatus : undefined,
  "approved",
);
assert.equal(
  mergeControlRunMessages(
    [{ id: "old", role: "user", content: "old" }, ...streaming],
    "run-1",
    completed,
  ).length,
  3,
);

const optimisticUser = { id: "local-user", role: "user" as const, content: "hello" };
assert.deepEqual(
  mergeControlRunMessages(
    [{ id: "old", role: "user", content: "old" }, optimisticUser],
    "run-1",
    streaming.filter((message) => message.role === "assistant"),
  ).map((message) => message.id),
  ["old", "local-user", "control-stream-run-1"],
  "an optimistic user turn should stay visible until the control plane echoes it",
);
assert.deepEqual(
  mergeControlRunMessages(
    [{ id: "old", role: "user", content: "old" }, optimisticUser],
    "run-1",
    completed,
  ).map((message) => message.id),
  ["old", "local-user", "assistant-1"],
  "the echoed user turn should reuse the optimistic message id",
);
assert.equal(
  mergeControlRunMessages(
    [{ id: "old", role: "user", content: "old" }, optimisticUser],
    "run-1",
    completed,
  )[1].canonicalId,
  "user-1",
  "the optimistic row must retain the canonical ID used by durable message actions",
);

const queued = controlQueuedMessage({
  id: "queue-1",
  thread_id: "thread-1",
  command_id: "command-1",
  accepted_at_ms: 42,
  display_text: "Queued content",
  attachments: [{
    id: "attachment-1",
    name: "note.txt",
    mime: "text/plain",
    size: 4,
    content: "note",
    truncated: false,
  }],
} satisfies ControlQueuedTurnV1);
assert.equal(queued.content, "Queued content");
assert.equal(queued.createdAt, 42);
assert.equal(queued.attachments?.[0].content, "note");

const mailbox = mailboxMessagesFromTimeline([{
  ...item(30, "mailbox_reply", {
    exchange_id: "exchange-1",
    target_thread_id: "thread-2",
    status: "replied",
    reply: {
      target_title: "Research",
      target_project: "milim",
      content: "The result is ready.",
    },
  }),
  run_id: null,
}]);
assert.equal(mailbox[0].content, "The result is ready.");
assert.equal(mailbox[0].mailboxReply?.targetTitle, "Research");
assert.deepEqual(
  mergeMailboxMessages(
    [{ id: "mailbox-exchange-1", role: "assistant", content: "stale" }, { id: "later", role: "user", content: "later" }],
    mailbox,
  ).map((message) => message.id),
  ["mailbox-exchange-1", "later"],
  "mailbox refreshes should update in place instead of moving replies to the transcript tail",
);

const provenance = projectControlRunMessages([
  item(31, "message", {
    id: "mail-user",
    role: "user",
    content: "Question",
    mailboxOrigin: {
      exchange_id: "exchange-1",
      origin_thread_id: "thread-1",
      origin_title: "Origin",
    },
  }),
], "run-1")[0];
assert.equal(provenance.mailboxOrigin?.origin_title, "Origin");

const modelChanges = modelChangeMessagesFromTimeline([{
  ...item(32, "model_changed", {
    previous_model: "codex:gpt-5",
    model: "claude:sonnet",
  }),
  run_id: null,
}]);
assert.deepEqual(modelChanges[0].modelChange, {
  previousModel: "codex:gpt-5",
  model: "claude:sonnet",
});
assert.deepEqual(
  mergeModelChangeMessages(
    [
      { id: "before", role: "assistant", content: "before", controlSeq: 31 },
      { id: "after", role: "user", content: "after", controlSeq: 33 },
    ],
    modelChanges,
  ).map((message) => message.id),
  ["before", "timeline-event-32", "after"],
  "model changes should keep their canonical position between turns",
);

const coalescedModelChanges = modelChangeMessagesFromTimeline([
  { ...item(33, "model_changed", { previous_model: "codex:gpt-5", model: "claude:sonnet" }), run_id: null },
  { ...item(34, "model_changed", { previous_model: "claude:sonnet", model: "openai:gpt-5" }), run_id: null },
  { ...item(35, "message", { id: "next-user", role: "user", content: "Continue" }), run_id: null },
  { ...item(36, "model_changed", { previous_model: "openai:gpt-5", model: "codex:gpt-5" }), run_id: null },
]);
assert.deepEqual(
  coalescedModelChanges.map((message) => message.modelChange),
  [
    { previousModel: "codex:gpt-5", model: "openai:gpt-5" },
    { previousModel: "openai:gpt-5", model: "codex:gpt-5" },
  ],
  "model switches should coalesce only until the next user message",
);
assert.equal(coalescedModelChanges[0].id, "timeline-event-33");
assert.equal(coalescedModelChanges[0].controlSeq, 34);

const canceledModelChange = modelChangeMessagesFromTimeline([
  { ...item(37, "model_changed", { previous_model: "codex:gpt-5", model: "claude:sonnet" }), run_id: null },
  { ...item(38, "model_changed", { previous_model: "claude:sonnet", model: "codex:gpt-5" }), run_id: null },
]);
assert.deepEqual(
  mergeModelChangeMessages(modelChanges, canceledModelChange),
  [],
  "returning to the original model before a user message should remove the pending divider",
);

assert.deepEqual(
  controlRunError({
    code: "upstream_error",
    message: "upstream error: x -> 429 Too Many Requests: busy (retry after 9s)",
    provider_error: { kind: "rate_limited", status: 429, retry_after_secs: 9 },
  }),
  {
    error: "upstream error: x -> 429 Too Many Requests: busy (retry after 9s)",
    providerError: { kind: "rate_limited", status: 429, retry_after_secs: 9 },
  },
  "canonical run errors carry the Rust classification to the composer",
);
assert.deepEqual(
  controlRunError({ code: "internal_error", message: "account runtime failed" }),
  { error: "account runtime failed", providerError: undefined },
  "older servers without a classification still report the raw message",
);
assert.deepEqual(controlRunError(null), {}, "missing errors stay empty");

const autoApproved = projectControlRunMessages([
  item(1, "message", { id: "user-1", role: "user", content: "run tests" }),
  item(2, "approval_requested", {
    approval_id: "approval-auto",
    name: "shell",
    arguments: '{"command":"cargo test"}',
    auto_approved: { scope: "thread", allowance: "command:cargo test" },
  }),
  item(3, "approval_requested", {
    approval_id: "approval-ask",
    name: "shell",
    arguments: '{"command":"cargo publish"}',
  }),
], "run-1").find((message) => message.role === "assistant");
const approvalParts = (autoApproved?.streamParts ?? []).filter(
  (part) => part.kind === "event" && part.approvalId,
);
assert.equal(approvalParts.length, 2);
assert.equal(
  approvalParts[0]?.kind === "event" ? approvalParts[0].approvalStatus : undefined,
  "approved",
  "a request covered by a chat allowance never renders as pending",
);
assert.equal(
  approvalParts[1]?.kind === "event" ? approvalParts[1].detail : undefined,
  '{"command":"cargo publish"}',
  "pending canonical approvals keep the exact request for review",
);

const checkpointData = {
  ref: "refs/milim/checkpoints/turn-1",
  createdAt: 42,
  folder: "/work",
  root: "/work",
  head: "abc123",
};
const checkpointed = projectControlRunMessages([
  item(1, "message", { id: "user-1", role: "user", content: "edit" }),
  item(2, "workspace_checkpoint", { status: "created", checkpoint: checkpointData }),
  item(3, "assistant_delta", { text: "partial" }),
  item(4, "run_status", { status: "failed" }),
], "run-1").find((message) => message.role === "assistant");
assert.deepEqual(
  checkpointed?.workspaceCheckpoint,
  checkpointData,
  "a Rust checkpoint stays attached even when the run failed before its reply",
);
assert.deepEqual(checkpointed?.streamParts?.[0], {
  kind: "event",
  eventType: "status",
  label: "Workspace checkpoint",
  detail: "Restore is available from this turn.",
  status: "done",
});
const persistedCheckpoint = projectControlRunMessages([
  item(1, "message", {
    id: "assistant-1",
    role: "assistant",
    content: "done",
    workspaceCheckpoint: checkpointData,
  }),
], "run-1")[0];
assert.equal(persistedCheckpoint.workspaceCheckpoint?.ref, checkpointData.ref);
const skippedCheckpoint = projectControlRunMessages([
  item(1, "workspace_checkpoint", {
    status: "skipped",
    reason: "not_git",
    message: "No Git repository found in the selected folder",
  }),
  item(2, "workspace_checkpoint", { status: "skipped", reason: "error", message: "disk full" }),
  item(3, "assistant_delta", { text: "ok" }),
], "run-1")[0];
assert.equal(skippedCheckpoint.workspaceCheckpoint, undefined);
assert.deepEqual(
  skippedCheckpoint.streamParts?.slice(0, 2).map((part) =>
    part.kind === "event" ? [part.eventType, part.label, part.detail] : null
  ),
  [
    ["status", "Workspace checkpoint skipped", "No Git repository found in the selected folder"],
    ["warning", "Workspace checkpoint skipped", "disk full"],
  ],
);
assert.equal(
  projectControlRunMessages([
    item(1, "workspace_checkpoint", {
      status: "created",
      checkpoint: { ...checkpointData, ref: "refs/heads/main" },
    }),
    item(2, "assistant_delta", { text: "ok" }),
  ], "run-1")[0].workspaceCheckpoint,
  undefined,
  "only milim checkpoint refs become restore points",
);

const prefixed = projectControlRunMessages([
  item(1, "approval_requested", {
    approval_id: "approval-prefix",
    name: "shell",
    arguments: '{"command":"cargo test -p core"}',
    allowance_prefix: "cargo test",
  }),
], "run-1")[0];
assert.equal(
  prefixed.streamParts?.[0]?.kind === "event" ? prefixed.streamParts[0].allowancePrefix : undefined,
  "cargo test",
  "pending approvals carry the prefix Rust would allow for the chat",
);

const hooked = projectControlRunMessages([
  item(1, "hook", {
    event: "*",
    hook: ".milim/settings.json",
    source: "project",
    outcome: "skipped",
    duration_ms: 0,
    message: "Project hooks did not run.",
    trust: { workspace: "/repo", config_hash: "abc123" },
  }),
  item(2, "hook", {
    event: "PreToolUse",
    hook: "./guard.sh",
    source: "user",
    tool_name: "shell",
    outcome: "deny",
    duration_ms: 12,
    message: "no rm -rf",
  }),
  item(3, "hook", {
    event: "PostToolUse",
    hook: "cargo fmt",
    source: "user",
    tool_name: "edit_file",
    outcome: "ok",
    duration_ms: 40,
  }),
], "run-1")[0];
assert.deepEqual(hooked.streamParts, [
  {
    kind: "event",
    eventType: "warning",
    label: "Project hooks are not trusted",
    detail: "Project hooks did not run.",
    status: "done",
    hookTrust: { workspace: "/repo", configHash: "abc123" },
  },
  {
    kind: "event",
    eventType: "warning",
    label: "PreToolUse hook (shell) denied in 12 ms",
    detail: "./guard.sh: no rm -rf",
    status: "done",
  },
  {
    kind: "event",
    eventType: "tool",
    label: "PostToolUse hook (edit_file) ran in 40 ms",
    name: "PostToolUse hook",
    icon: "tool",
    detail: "cargo fmt",
    status: "done",
  },
], "hook events render as warnings, with a trust action for untrusted project hooks");

// A provider retry drops the failed attempt's partial output (UTF-8 bytes)
// and shows a pending notice until the retried attempt streams.
const retryItems = [
  item(1, "assistant_delta", { text: "Plan: ", reasoning: "think" }),
  item(2, "assistant_delta", { text: "caf\u00e9 \u{1f600}", reasoning: "ing" }),
  item(3, "provider_retry", {
    attempt: 2,
    delay_ms: 4000,
    reason: "rate limited (429)",
    discarded_content_bytes: 10,
    discarded_reasoning_bytes: 3,
  }),
];
const retrying = projectControlRunMessages(retryItems, "run-1")[0];
assert.equal(retrying.content, "Plan: ", "the live stream drops the failed attempt's text");
assert.deepEqual(
  retrying.streamParts?.map((part) => part.kind === "event" ? [part.label, part.status] : [part.kind, part.content]),
  [
    ["text", "Plan: "],
    ["thinking", "think"],
    ["Retrying after rate limit (attempt 2, 4s)...", "running"],
  ],
);
const retried = projectControlRunMessages([
  ...retryItems,
  item(4, "assistant_delta", { text: "done" }),
  item(5, "message", { id: "assistant-1", role: "assistant", content: "Plan: done", reasoning: "think" }),
], "run-1")[0];
assert.deepEqual(
  retried.streamParts?.map((part) => part.kind === "event" ? [part.label, part.status] : [part.kind, part.content]),
  [
    ["text", "Plan: "],
    ["thinking", "think"],
    ["Retried after rate limit (attempt 2)", "done"],
    ["text", "done"],
  ],
  "the final message keeps the live parts once the retried text matches",
);

const compacted = projectControlRunMessages([
  item(1, "context_compacted", {
    elided_tool_results: 12,
    summarized_messages: 30,
    estimated_tokens_before: 150000,
    estimated_tokens_after: 60000,
  }),
], "run-1")[0];
assert.deepEqual(
  compacted.streamParts?.map((part) => part.kind === "event" ? [part.eventType, part.label, part.detail] : []),
  [["status", "Context compacted: 12 older tool outputs elided, 30 messages summarized", "About 150,000 to 60,000 tokens"]],
);

const timedOut = projectControlRunMessages([
  item(1, "tool_approval_required", { approval_id: "approval-late", name: "shell" }),
  item(2, "tool_approval_resolved", { approval_id: "approval-late", decision: "deny", reason: "timed_out" }),
], "run-1")[0];
assert.deepEqual(
  timedOut.streamParts?.map((part) => part.kind === "event" ? [part.label, part.approvalStatus] : []),
  [["Approval timed out", "denied"]],
  "a timed-out approval resolves its own card",
);

console.log("canonical control projection tests passed");

{
  const review = [
    item(1, "message", { role: "user", id: "u", content: "My custom review", reviewFromModel: "codex:gpt" }),
    item(2, "message", { role: "assistant", id: "a", content: "1. Broken import", reviewFromModel: "codex:gpt" }),
  ];
  const project = (status: string) => projectControlRunMessages([
    ...review, item(3, "run_status", { status }),
  ], "run-1").at(-1);
  assert.equal(project("completed")?.reviewFromModel, "codex:gpt");
  assert.equal(project("running")?.reviewFromModel, undefined);
  assert.equal(project("cancelled")?.reviewFromModel, undefined);
  assert.equal(projectControlRunMessages([
    review[1], item(3, "run_status", { status: "completed" }),
  ], "run-1").at(-1)?.reviewFromModel, "codex:gpt", "a reloaded tail needs only the final answer");
}

{
  const chart = { type: "bar", title: "Sales", data: [{ x: "a", y: 1 }] };
  const items = [
    item(1, "message", { role: "user", id: "u", content: "draw it" }),
    item(2, "tool_call", { call_id: "c1", name: "shell", arguments: '{"command":"cargo test"}' }),
    item(3, "tool_result", { call_id: "c1", name: "shell", result: { exit_code: 0 } }),
    item(4, "tool_call", { call_id: "c2", name: "render_chart", arguments: JSON.stringify(chart), mcp_app: { kind: "native_chart" } }),
    item(5, "tool_result", { call_id: "c2", name: "render_chart", result: chart, mcp_app: { kind: "native_chart" }, mcp_app_result: chart }),
    item(6, "tool_call", { call_id: "c3", name: "read_file", arguments: '{"path":"a.rs"}' }),
    item(7, "tool_result", { call_id: "c3", name: "read_file", result: { error: "missing" } }),
    item(8, "message", { role: "assistant", id: "a", content: "Done" }),
  ];
  const parts = (projectControlRunMessages(items, "run-1").at(-1)?.streamParts ?? [])
    .flatMap((part) => part.kind === "event" ? [part] : []);
  assert.deepEqual(
    parts.map((part) => [part.label, part.detail, part.status]),
    [
      ["Ran command", "cargo test", "done"],
      ["Rendered chart", undefined, "done"],
      [parts[2].label, "a.rs: missing", "error"],
    ],
    "tool activity names what ran and keeps the arguments of the call",
  );
  assert.deepEqual(parts[1].mcpApp, { kind: "native_chart" }, "charts render in ordinary chats");
  assert.deepEqual(parts[1].mcpAppResult, chart);
  assert.equal(parts[1].toolArguments, JSON.stringify(chart));
  assert.deepEqual(completedToolNames(items, "run-1"), ["shell", "render_chart"], "a failed tool did not complete");
}

{
  const items = [
    item(1, "tool_started", { id: "t1", name: "Bash", status: "running", label: "Running Bash", detail: "ls" }),
    item(2, "tool_updated", { id: "t1", name: "Bash", status: "running", label: "Running Bash", detail: "ls -la" }),
    item(3, "tool_finished", { id: "t1", name: "Bash", status: "completed", label: "Ran Bash" }),
    item(4, "tool_finished", { id: "t2", name: "mcp__milim__google_docs_edit", status: "completed" }),
    item(5, "tool_finished", { id: "t3", name: "Write", status: "failed", error: "denied" }),
    item(6, "image_generated", { id: "i1", status: "completed", url: "data:image/png;base64,AAAA" }),
    item(7, "native_worker_updated", { lifecycle: { runtime: "claude", call_id: "w", operation: "spawn", status: "running", worker_runtime_ids: [], workers: [] } }),
    item(8, "native_worker_updated", { lifecycle: null }),
  ];
  const assistant = projectControlRunMessages(items, "run-1").at(-1);
  assert.deepEqual(
    assistant?.streamParts?.map((part) => part.kind === "event" ? [part.label, part.detail, part.status] : []),
    [
      ["Ran Bash", "ls -la", "done"],
      ["Used mcp__milim__google_docs_edit", undefined, "done"],
      ["Write failed", "denied", "error"],
    ],
    "account runtime tools fold into one line each",
  );
  assert.equal(assistant?.mediaResults?.[0].media[0].url, "data:image/png;base64,AAAA");
  assert.equal(completedToolNames(items, "run-1").filter(isGoogleWorkspaceEditTool).length, 1);
  assert.equal(isGoogleWorkspaceEditTool("google_docs_read"), false);
  assert.equal(nativeWorkerLifecycles(items, "run-1").length, 1);
}

{
  const joined = projectControlRunMessages([
    item(1, "message", { role: "system", id: "w", content: "Worker Run r finished", workerRunId: "r" }),
    item(2, "message", { role: "assistant", id: "a", content: "Summary" }),
  ], "run-1");
  assert.deepEqual(joined.map((message) => [message.role, message.workerRunId]), [["system", "r"], ["assistant", undefined]]);
  const proposal = projectControlRunMessages([
    item(1, "message", { role: "assistant", id: "p", content: "Shall I?", workerRunId: "r" }),
  ], "run-1");
  assert.equal(proposal.length, 1, "the reply that proposed a run is not a joined result");
}
