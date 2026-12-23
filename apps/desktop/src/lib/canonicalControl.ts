import {
  getControlTimeline,
  streamControlEvents,
  type AccountNativeWorkerLifecycle,
  type AgentEvent,
  type ChatAttachment,
  type ChatMessage,
  type ChatStreamPart,
  type ControlBootstrapV1,
  type ControlPendingInputV1,
  type ControlQueuedTurnV1,
  type ControlTimelineItemV1,
  type HarnessEvent,
  type MediaGenerationResult,
  type WorkspaceCheckpoint,
} from "../api.js";
import {
  appendPhaseStreamPart,
  discardStreamContent,
  dropTrailingUtf8Bytes,
} from "./streamParts.js";
import {
  accountRuntimeToolPart,
  contextCompactedPart,
  providerRetryPart,
  toolCompletedPart,
  toolErrorMessage,
  toolStartedPart,
} from "./turnEvents.js";
import { hookEventPart } from "./hookEvents.js";
import { providerErrorFromValue, type ProviderErrorInfo } from "./providerErrors.js";
import {
  hasUserDecisionResolution,
  stripUserDecisionFallback,
  userDecisionForRun,
} from "./userDecisions.js";
import type { QueuedMessage } from "../sessions/store.js";

type CanonicalMessage = ChatMessage;

export type CanonicalNativeSessionAction =
  | { kind: "set"; nativeSessionId: string; lastSyncedMessageId?: string }
  | { kind: "clear"; expectedSessionId: string | null };

export function canonicalNativeSessionAction(
  items: readonly ControlTimelineItemV1[],
  runId: string,
): CanonicalNativeSessionAction | null {
  let established: string | null = null;
  let recoverySessionId: string | null = null;
  let recoveryRequired = false;
  let lastSyncedMessageId: string | null = null;
  for (const item of items) {
    if (item.run_id !== runId) continue;
    if (
      item.type === "message"
      && item.data.role === "assistant"
      && typeof item.data.id === "string"
      && item.data.id.trim()
    ) {
      lastSyncedMessageId = item.data.id.trim();
    }
    const nativeSessionId = typeof item.data.native_session_id === "string"
      ? item.data.native_session_id.trim()
      : "";
    if (item.type === "session_recovery_required") {
      recoveryRequired = true;
      recoverySessionId = nativeSessionId || established;
      continue;
    }
    if (!recoveryRequired && nativeSessionId) established = nativeSessionId;
  }
  if (recoveryRequired) {
    return { kind: "clear", expectedSessionId: recoverySessionId };
  }
  return established
    ? {
        kind: "set",
        nativeSessionId: established,
        ...(lastSyncedMessageId ? { lastSyncedMessageId } : {}),
      }
    : null;
}

function projectedResponseMetrics(value: unknown): ChatMessage["metrics"] | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const metrics = value as Record<string, unknown>;
  if (
    typeof metrics.startedAt !== "number"
    || !Number.isFinite(metrics.startedAt)
    || typeof metrics.model !== "string"
  ) {
    return undefined;
  }
  const usageValue = metrics.usage;
  const usage = usageValue && typeof usageValue === "object" && !Array.isArray(usageValue)
    ? usageValue as Record<string, unknown>
    : null;
  const parsedUsage = usage
    && typeof usage.prompt_tokens === "number"
    && typeof usage.completion_tokens === "number"
    && typeof usage.total_tokens === "number"
    ? {
        prompt_tokens: usage.prompt_tokens,
        completion_tokens: usage.completion_tokens,
        total_tokens: usage.total_tokens,
        ...(typeof usage.cache_read_tokens === "number"
          ? { cache_read_tokens: usage.cache_read_tokens }
          : {}),
        ...(typeof usage.cache_write_tokens === "number"
          ? { cache_write_tokens: usage.cache_write_tokens }
          : {}),
      }
    : undefined;
  const costUsd = typeof metrics.costUsd === "number"
    && Number.isFinite(metrics.costUsd)
    && metrics.costUsd >= 0
    ? metrics.costUsd
    : undefined;
  const costSource = costUsd != null
    && (metrics.costSource === "provider" || metrics.costSource === "estimate")
    ? metrics.costSource
    : undefined;
  return {
    startedAt: metrics.startedAt,
    endedAt: typeof metrics.endedAt === "number" ? metrics.endedAt : undefined,
    durationMs: typeof metrics.durationMs === "number" ? metrics.durationMs : undefined,
    model: metrics.model,
    provider: typeof metrics.provider === "string" ? metrics.provider : undefined,
    usage: parsedUsage,
    costUsd,
    costSource,
  };
}

/** A Rust-recorded workspace checkpoint in the desktop message shape. */
function projectedWorkspaceCheckpoint(value: unknown): WorkspaceCheckpoint | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const checkpoint = value as Record<string, unknown>;
  if (
    typeof checkpoint.ref !== "string"
    || !checkpoint.ref.startsWith("refs/milim/checkpoints/")
    || typeof checkpoint.folder !== "string"
    || typeof checkpoint.createdAt !== "number"
  ) {
    return undefined;
  }
  return {
    ref: checkpoint.ref,
    createdAt: checkpoint.createdAt,
    folder: checkpoint.folder,
    root: typeof checkpoint.root === "string" ? checkpoint.root : undefined,
    head: typeof checkpoint.head === "string" ? checkpoint.head : undefined,
  };
}

export function controlAttachments(attachments?: ChatAttachment[]) {
  return (attachments ?? []).map(({ dataUrl, sourcePath: _sourcePath, ...attachment }) => ({
    ...attachment,
    data_url: dataUrl,
    truncated: Boolean(attachment.truncated),
  }));
}

export function hostBusySessionIdsFromBootstrap(
  bootstrap: Pick<ControlBootstrapV1, "threads" | "active_runs" | "queued_turns">,
): string[] {
  const ids = new Set<string>();
  for (const thread of bootstrap.threads) {
    if (thread.busy) ids.add(thread.id);
  }
  for (const run of bootstrap.active_runs) {
    if (run.thread_id) ids.add(run.thread_id);
  }
  return [...ids].sort();
}

export function shouldQueueCanonicalFollowup(
  threadId: string,
  hostBusySessionIds: readonly string[],
  canonicalRunId?: string,
): boolean {
  return Boolean(canonicalRunId) || hostBusySessionIds.includes(threadId);
}

export function controlQueuedMessage(turn: ControlQueuedTurnV1): QueuedMessage {
  return {
    id: turn.id,
    content: turn.display_text,
    createdAt: turn.accepted_at_ms,
    attachments: turn.attachments.map(({ data_url, ...attachment }) => ({
      ...attachment,
      dataUrl: data_url,
    })),
    mailboxOrigin: turn.mailbox_origin,
  };
}

export function pendingSteerMessages(
  inputs: readonly ControlPendingInputV1[],
  threadId: string,
  appliedMessages: readonly ChatMessage[],
): ChatMessage[] {
  const appliedInboxIds = new Set(
    appliedMessages.flatMap((message) => message.steeringInboxId ? [message.steeringInboxId] : []),
  );
  return inputs.flatMap((input) => {
    if (
      input.thread_id !== threadId
      || input.kind !== "steer"
      || input.state !== "pending"
      || !input.target_run_id
      || appliedInboxIds.has(input.id)
      || typeof input.display_text !== "string"
    ) {
      return [];
    }
    return [{
      id: `pending-steer-${input.id}`,
      role: "user",
      content: input.display_text,
      runId: input.target_run_id,
      steering: true,
      steeringInboxId: input.id,
      steeringPending: true,
      attachments: (input.attachments ?? []).map(({ data_url, ...attachment }) => ({
        ...attachment,
        dataUrl: data_url,
      })),
    }];
  });
}

function streamEventCallId(item: ControlTimelineItemV1): string | undefined {
  const data = item.data;
  return typeof data.call_id === "string"
    ? data.call_id
    : typeof data.callId === "string"
      ? data.callId
      : typeof data.id === "string"
        ? data.id
        : undefined;
}

function streamEventName(item: ControlTimelineItemV1): string {
  const data = item.data;
  return typeof data.name === "string"
    ? data.name
    : typeof data.tool_name === "string"
      ? data.tool_name
      : item.type;
}

type AccountToolEvent = Extract<
  HarnessEvent,
  { type: "tool_started" | "tool_updated" | "tool_finished" }
>;

const ACCOUNT_TOOL_EVENTS = new Set(["tool_started", "tool_updated", "tool_finished"]);

/** `toolArguments` are those of the call that a `tool_result` answers. */
function eventPart(item: ControlTimelineItemV1, toolArguments?: string): ChatStreamPart | null {
  const data = item.data;
  const name = streamEventName(item);
  const callId = streamEventCallId(item);
  if (item.type === "tool_call" || item.type === "tool_start") {
    return { ...toolStartedPart(data as unknown as AgentEvent), name, callId };
  }
  if (item.type === "tool_result" || item.type === "tool_end") {
    const part = toolCompletedPart({ arguments: toolArguments, ...data } as unknown as AgentEvent);
    return { ...part, name, callId, status: data.error ? "error" : part.status };
  }
  if (ACCOUNT_TOOL_EVENTS.has(item.type)) {
    const part = accountRuntimeToolPart({ ...data, type: item.type } as unknown as AccountToolEvent);
    return { ...part, callId: callId ?? name };
  }
  if (item.type === "approval_requested" || item.type === "tool_approval_required") {
    const approvalId =
      typeof data.approval_id === "string" ? data.approval_id : undefined;
    // A chat allowance already approved this request in Rust.
    if (data.auto_approved && typeof data.auto_approved === "object") {
      return {
        kind: "event",
        eventType: "status",
        label: `Allowed for this chat: ${name}`,
        status: "done",
        approvalId,
        approvalStatus: "approved",
      };
    }
    return {
      kind: "event",
      eventType: "status",
      label: `Approval required: ${name}`,
      detail: typeof data.arguments === "string" ? data.arguments : undefined,
      status: "running",
      approvalId,
      approvalStatus: "pending",
      ...(typeof data.allowance_prefix === "string"
        ? { allowancePrefix: data.allowance_prefix }
        : {}),
    };
  }
  if (item.type === "approval_resolved" || item.type === "tool_approval_resolved") {
    const approvalId =
      typeof data.approval_id === "string" ? data.approval_id : undefined;
    const approved = data.decision === "approve" || data.approved === true;
    return {
      kind: "event",
      eventType: "status",
      label: data.reason === "timed_out"
        ? "Approval timed out"
        : approved ? "Tool call approved" : "Tool call denied",
      status: "done",
      approvalId,
      approvalStatus: approved ? "approved" : "denied",
    };
  }
  if (item.type === "context_compacted") {
    return contextCompactedPart({
      elided_tool_results: finiteNumber(data.elided_tool_results),
      summarized_messages: finiteNumber(data.summarized_messages),
      estimated_tokens_before: finiteNumber(data.estimated_tokens_before),
      estimated_tokens_after: finiteNumber(data.estimated_tokens_after),
    });
  }
  if (item.type === "warning" || item.type === "error") {
    return {
      kind: "event",
      eventType: item.type,
      label:
        typeof data.message === "string" ? data.message : `${item.type} from agent runtime`,
      status: item.type === "error" ? "error" : "done",
    };
  }
  if (item.type === "hook") return hookEventPart(data);
  if (item.type === "workspace_checkpoint") {
    if (data.status === "created") {
      return {
        kind: "event",
        eventType: "status",
        label: "Workspace checkpoint",
        detail: "Restore is available from this turn.",
        status: "done",
      };
    }
    return {
      kind: "event",
      eventType: data.reason === "not_git" ? "status" : "warning",
      label: "Workspace checkpoint skipped",
      detail: typeof data.message === "string" ? data.message : undefined,
      status: "done",
    };
  }
  if (item.type === "runtime_notice") {
    if (data.code === "claude_reasoning_diagnostics") return null;
    if (data.code === "claude_reasoning_omitted") {
      return {
        kind: "event",
        eventType: "status",
        label: "No reasoning summary",
        detail: typeof data.message === "string" ? data.message : undefined,
        status: "done",
      };
    }
  }
  return null;
}

function finiteNumber(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) ? value : undefined;
}

function providerRetryFields(data: Record<string, unknown>) {
  return {
    attempt: finiteNumber(data.attempt),
    delay_ms: finiteNumber(data.delay_ms),
    reason: typeof data.reason === "string" ? data.reason : undefined,
  };
}

function appendStreamContent(
  parts: ChatStreamPart[],
  kind: "text" | "thinking",
  content: string,
) {
  if (!content) return;
  const next = appendPhaseStreamPart(parts, kind, content);
  parts.length = 0;
  parts.push(...next);
}

function appendStreamEvent(
  parts: ChatStreamPart[],
  part: ChatStreamPart,
): void {
  // A decision lands on the approval card it resolves.
  if (part.kind === "event" && part.approvalId && part.approvalStatus !== "pending") {
    for (let index = parts.length - 1; index >= 0; index -= 1) {
      const current = parts[index];
      if (current.kind === "event" && current.approvalId === part.approvalId) {
        parts[index] = { ...current, ...part };
        return;
      }
    }
  }
  if (part.kind !== "event" || part.eventType !== "tool") {
    parts.push(part);
    return;
  }
  const runningIndex = (() => {
    if (part.callId) {
      for (let index = parts.length - 1; index >= 0; index -= 1) {
        const current = parts[index];
        if (
          current.kind === "event" &&
          current.eventType === "tool" &&
          current.status === "running" &&
          current.callId === part.callId
        ) return index;
      }
    }
    if (!part.callId && part.status !== "running") {
      for (let index = parts.length - 1; index >= 0; index -= 1) {
        const current = parts[index];
        if (
          current.kind === "event" &&
          current.eventType === "tool" &&
          current.status === "running" &&
          current.name === part.name
        ) return index;
      }
    }
    return -1;
  })();
  if (runningIndex < 0) {
    parts.push(part);
    return;
  }
  const started = parts[runningIndex];
  parts[runningIndex] = started.kind === "event"
    ? {
        ...started,
        ...part,
        detail: part.detail ?? started.detail,
        mcpApp: part.mcpApp ?? started.mcpApp,
        toolArguments: part.toolArguments ?? started.toolArguments,
      }
    : part;
}

/**
 * Id of the assistant turn projected purely from a run's stream events when
 * the run persisted no assistant message (it failed or was cancelled). The
 * server recognises this id in `message.delete` and `turn.regenerate`.
 */
export function streamPlaceholderMessageId(runId: string): string {
  return `control-stream-${runId}`;
}

/** Names of the tools a run has finished successfully, oldest first. */
export function completedToolNames(
  items: readonly ControlTimelineItemV1[],
  runId: string,
): string[] {
  return items.flatMap((item) =>
    item.run_id === runId
    && (item.type === "tool_finished"
      ? item.data.status === "completed"
      : (item.type === "tool_result" || item.type === "tool_end")
        && !item.data.error
        && !toolErrorMessage(item.data.result))
      ? [streamEventName(item)]
      : [],
  );
}

export function isGoogleWorkspaceEditTool(name: string): boolean {
  return /(?:^|_)google_(?:sheets|docs|slides)_edit$/.test(name);
}

/** Updates about sub-agents an account runtime started itself, oldest first. */
export function nativeWorkerLifecycles(
  items: readonly ControlTimelineItemV1[],
  runId: string,
): AccountNativeWorkerLifecycle[] {
  return items.flatMap((item) => {
    const lifecycle = item.data.lifecycle as AccountNativeWorkerLifecycle | undefined;
    return item.run_id === runId
      && item.type === "native_worker_updated"
      && Array.isArray(lifecycle?.workers)
      ? [lifecycle]
      : [];
  });
}

function generatedImage(data: Record<string, unknown>): MediaGenerationResult | null {
  if (typeof data.id !== "string" || typeof data.url !== "string" || !data.url) return null;
  return {
    id: data.id,
    object: "media.generation",
    provider_id: "codex",
    provider: "Codex",
    provider_kind: "openai_compatible",
    kind: "image",
    model: "",
    status: typeof data.status === "string" && data.status ? data.status : "completed",
    output: typeof data.revised_prompt === "string" ? data.revised_prompt : undefined,
    media: [{ url: data.url, kind: "image", mime: "image/png" }],
    urls: { web: data.url },
    privacy: { mode: "off", redacted: false, detections: 0, kinds: "" },
    raw: data,
  };
}

/** Fold the authoritative items for one run into its user-visible turns. */
export function projectControlRunMessages(
  items: ControlTimelineItemV1[],
  runId: string,
): CanonicalMessage[] {
  const deletedIds = new Set(
    items.flatMap((item) =>
      item.type === "message_deleted" && typeof item.data.message_id === "string"
        ? [item.data.message_id]
        : [],
    ),
  );
  const deletedRoles = new Set(
    items.flatMap((item) =>
      item.run_id === runId
      && item.type === "message"
      && typeof item.data.id === "string"
      && deletedIds.has(item.data.id)
      && typeof item.data.role === "string"
        ? [item.data.role]
        : [],
    ),
  );
  const users: CanonicalMessage[] = [];
  let assistant: CanonicalMessage | null = null;
  let streamingText = "";
  let streamingReasoning = "";
  let workspaceCheckpoint: WorkspaceCheckpoint | undefined;
  const streamParts: ChatStreamPart[] = [];
  const images = new Map<string, MediaGenerationResult>();
  const toolArguments = new Map<string, string>();
  let pendingRetry: { index: number; data: Record<string, unknown> } | null = null;
  const userDecision = userDecisionForRun(items, runId);
  for (const item of items) {
    if (item.run_id !== runId) continue;
    const data = item.data;
    if (pendingRetry) {
      // Anything after a retry means the retried attempt is under way.
      streamParts[pendingRetry.index] = providerRetryPart(providerRetryFields(pendingRetry.data), false);
      pendingRetry = null;
    }
    if (item.type === "provider_retry") {
      // Rust drops the failed attempt's partial output; the retried step
      // streams the answer again.
      const contentBytes = finiteNumber(data.discarded_content_bytes) ?? 0;
      const reasoningBytes = finiteNumber(data.discarded_reasoning_bytes) ?? 0;
      streamingText = dropTrailingUtf8Bytes(streamingText, contentBytes);
      streamingReasoning = dropTrailingUtf8Bytes(streamingReasoning, reasoningBytes);
      const kept = discardStreamContent(
        discardStreamContent(streamParts, "text", contentBytes),
        "thinking",
        reasoningBytes,
      );
      streamParts.length = 0;
      streamParts.push(...kept, providerRetryPart(providerRetryFields(data)));
      pendingRetry = { index: streamParts.length - 1, data };
      continue;
    }
    if (item.type === "workspace_checkpoint") {
      workspaceCheckpoint = projectedWorkspaceCheckpoint(data.checkpoint) ?? workspaceCheckpoint;
    }
    if (item.type === "image_generated") {
      const image = generatedImage(data);
      if (image) images.set(image.id, image);
    }
    if (item.type === "assistant_delta") {
      const text = typeof data.text === "string" ? data.text : "";
      const reasoning = typeof data.reasoning === "string" ? data.reasoning : "";
      streamingText += text;
      streamingReasoning += reasoning;
      appendStreamContent(streamParts, "text", text);
      appendStreamContent(streamParts, "thinking", reasoning);
      continue;
    }
    if (item.type === "message" && typeof data.id === "string") {
      if (deletedIds.has(data.id)) continue;
      const message: CanonicalMessage = {
        id: data.id,
        canonicalId: data.id,
        role: typeof data.role === "string" ? data.role : "assistant",
        content: typeof data.content === "string" ? data.content : "",
        runId,
        controlSeq: item.seq,
        ledgerVersion: typeof data.ledgerVersion === "number" ? data.ledgerVersion : undefined,
        steering: data.steering === true,
        steeringInboxId: typeof data.steeringInboxId === "string"
          ? data.steeringInboxId
          : undefined,
        mailboxOrigin: data.mailboxOrigin && typeof data.mailboxOrigin === "object"
          ? data.mailboxOrigin as CanonicalMessage["mailboxOrigin"]
          : undefined,
      };
      const answersDecision = data.answersDecision as Record<string, unknown> | undefined;
      if (
        answersDecision
        && typeof answersDecision.decision_id === "string"
        && (answersDecision.response === "answer"
          || answersDecision.response === "approve_plan"
          || answersDecision.response === "revise_plan")
      ) {
        message.answersDecision = {
          decision_id: answersDecision.decision_id,
          response: answersDecision.response,
        };
      }
      if (Array.isArray(data.attachments)) {
        message.attachments = data.attachments.map((raw) => {
          const attachment = raw as Record<string, unknown>;
          return {
            id: String(attachment.id ?? ""),
            name: String(attachment.name ?? "attachment"),
            mime: String(attachment.mime ?? "application/octet-stream"),
            size: Number(attachment.size ?? 0),
            content: typeof attachment.content === "string" ? attachment.content : undefined,
            dataUrl: typeof attachment.data_url === "string" ? attachment.data_url : undefined,
            truncated: Boolean(attachment.truncated),
          };
        });
      }
      if (typeof data.reviewFromModel === "string") message.reviewFromModel = data.reviewFromModel;
      if (typeof data.workerRunId === "string") message.workerRunId = data.workerRunId;
      // Joined Worker results open their turn in place of a user message.
      if (message.role === "user" || (message.role === "system" && message.workerRunId)) {
        users.push(message);
      }
      if (message.role === "assistant") {
        if (userDecision) {
          // The card shows the decision; the text fallback is for clients
          // without one.
          message.content = stripUserDecisionFallback(
            message.content,
            userDecision.fallback_text,
          );
          message.userDecision = userDecision;
        }
        message.metrics = projectedResponseMetrics(data.metrics);
        workspaceCheckpoint = projectedWorkspaceCheckpoint(data.workspaceCheckpoint)
          ?? workspaceCheckpoint;
        const reasoning = typeof data.reasoning === "string" ? data.reasoning : streamingReasoning;
        message.streamParts = message.content === streamingText && reasoning === streamingReasoning
          ? streamParts
          : [
              ...(reasoning ? [{ kind: "thinking", content: reasoning } as const] : []),
              ...streamParts.filter((part) => part.kind === "event"),
              ...(message.content ? [{ kind: "text", content: message.content } as const] : []),
            ];
        assistant = message;
      }
      continue;
    }
    const callId = streamEventCallId(item);
    if (callId && typeof data.arguments === "string") toolArguments.set(callId, data.arguments);
    const part = eventPart(item, callId ? toolArguments.get(callId) : undefined);
    if (part) appendStreamEvent(streamParts, part);
  }
  const placeholderId = streamPlaceholderMessageId(runId);
  if (
    !assistant
    && !deletedRoles.has("assistant")
    && !deletedIds.has(placeholderId)
    && (streamingText || streamingReasoning || streamParts.length || images.size)
  ) {
    const firstStreamSeq = items.find(
      (item) => item.run_id === runId && item.type === "assistant_delta",
    )?.seq;
    assistant = {
      id: placeholderId,
      role: "assistant",
      content: streamingText,
      runId,
      controlSeq: firstStreamSeq,
      streamParts,
      ...(userDecision ? { userDecision } : {}),
    };
  }
  if (assistant) {
    if (images.size) assistant.mediaResults = [...images.values()];
    // The timeline item keeps undo available when the run failed or stopped
    // after it started changing files.
    if (workspaceCheckpoint) assistant.workspaceCheckpoint = workspaceCheckpoint;
    const terminalStatus = lastRunStatusItem(items, runId)?.data.status;
    if (terminalStatus !== "completed" || assistant.userDecision) delete assistant.reviewFromModel;
    assistant.streamTerminalOutcome = terminalStatus === "completed"
      ? "completed"
      : typeof terminalStatus === "string" &&
          terminalStatus !== "accepted" &&
          terminalStatus !== "running"
        ? "interrupted"
        : "unknown";
  }
  return [...users, assistant].filter((message): message is CanonicalMessage => message !== null);
}

export function pendingInputsAfterProjection(
  current: ControlPendingInputV1[],
  projected: readonly ChatMessage[],
): ControlPendingInputV1[] {
  const claimedInboxIds = new Set(
    projected.flatMap((message) => message.steeringInboxId ? [message.steeringInboxId] : []),
  );
  if (!claimedInboxIds.size) return current;
  const next = current.filter((item) => !claimedInboxIds.has(item.id));
  return next.length === current.length ? current : next;
}

export function shouldReconcileControlRunProjection(
  items: ControlTimelineItemV1[],
  runId: string,
  hasCurrentProjection: boolean,
  attachedRunId?: string,
): boolean {
  if (attachedRunId === runId) return false;
  if (!hasCurrentProjection) return true;
  // Another client may have answered this run's decision.
  if (hasUserDecisionResolution(items, runId)) return true;
  return items.some(
    (item) =>
      item.run_id === runId &&
      (item.type === "start" ||
        (item.type === "message" && item.data.role === "user")),
  );
}

export function mailboxMessagesFromTimeline(
  items: ControlTimelineItemV1[],
): ChatMessage[] {
  return items.flatMap((item) => {
    if (item.type !== "mailbox_reply") return [];
    const exchangeId = typeof item.data.exchange_id === "string"
      ? item.data.exchange_id
      : item.id;
    const targetThreadId = typeof item.data.target_thread_id === "string"
      ? item.data.target_thread_id
      : "";
    const status = item.data.status === "failed" ? "failed" : "replied";
    const reply = item.data.reply && typeof item.data.reply === "object"
      ? item.data.reply as Record<string, unknown>
      : {};
    const targetTitle = typeof reply.target_title === "string"
      ? reply.target_title
      : "Linked thread";
    const content = status === "failed"
      ? (typeof reply.error === "string" ? reply.error : "The linked thread failed.")
      : (typeof reply.content === "string" ? reply.content : "");
    return [{
      id: `mailbox-${exchangeId}`,
      role: "assistant",
      content,
      controlSeq: item.seq,
      mailboxReply: {
        exchangeId,
        targetThreadId,
        targetTitle,
        targetProject: typeof reply.target_project === "string" ? reply.target_project : undefined,
        status,
      },
    }];
  });
}

export function modelChangeMessagesFromTimeline(
  items: ControlTimelineItemV1[],
): ChatMessage[] {
  const changes: ChatMessage[] = [];
  const state: { pending: ChatMessage | null } = { pending: null };
  for (const item of items) {
    if (item.type === "message" && item.data.role === "user") {
      if (state.pending) changes.push(state.pending);
      state.pending = null;
      continue;
    }
    if (item.type !== "model_changed") continue;
    const previousModel = typeof item.data.previous_model === "string"
      ? item.data.previous_model.trim()
      : "";
    const model = typeof item.data.model === "string" ? item.data.model.trim() : "";
    if (!previousModel || !model || previousModel === model) continue;
    if (state.pending) {
      state.pending = {
        ...state.pending,
        controlSeq: item.seq,
        modelChange: {
          previousModel: state.pending.modelChange!.previousModel,
          model,
        },
      };
    } else {
      state.pending = {
        id: `timeline-${item.id}`,
        role: "system",
        content: "",
        controlSeq: item.seq,
        modelChange: { previousModel, model },
      };
    }
  }
  if (state.pending) changes.push(state.pending);
  return changes;
}

function coalesceTranscriptModelChanges(messages: ChatMessage[]): ChatMessage[] {
  const result: ChatMessage[] = [];
  let pending: {
    previousModel: string;
    message: ChatMessage;
    resultIndex: number | null;
  } | null = null;
  for (const message of messages) {
    if (message.role === "user") {
      pending = null;
      result.push(message);
      continue;
    }
    if (!message.modelChange) {
      result.push(message);
      continue;
    }
    if (!pending) {
      pending = {
        previousModel: message.modelChange.previousModel,
        message,
        resultIndex: null,
      };
    }
    const coalesced = {
      ...pending.message,
      controlSeq: message.controlSeq,
      modelChange: {
        previousModel: pending.previousModel,
        model: message.modelChange.model,
      },
    };
    pending.message = coalesced;
    const visible = pending.previousModel !== coalesced.modelChange.model;
    if (pending.resultIndex == null) {
      if (visible) {
        pending.resultIndex = result.length;
        result.push(coalesced);
      }
    } else if (visible) {
      result[pending.resultIndex] = coalesced;
    } else {
      result.splice(pending.resultIndex, 1);
      pending.resultIndex = null;
    }
  }
  return result;
}

export function mergeModelChangeMessages(
  current: ChatMessage[],
  changes: ChatMessage[],
): ChatMessage[] {
  if (!changes.length) return current;
  const replacements = new Map(changes.map((message) => [message.id, message]));
  const merged = current.map((message) => replacements.get(message.id) ?? message);
  const existingIds = new Set(current.map((message) => message.id));
  for (const change of changes) {
    if (existingIds.has(change.id)) continue;
    const seq = change.controlSeq;
    const nextIndex = typeof seq === "number"
      ? merged.findIndex(
          (message) => typeof message.controlSeq === "number" && message.controlSeq > seq,
        )
      : -1;
    if (nextIndex >= 0) {
      merged.splice(nextIndex, 0, change);
      existingIds.add(change.id);
      continue;
    }
    let previousIndex = -1;
    if (typeof seq === "number") {
      for (let index = merged.length - 1; index >= 0; index -= 1) {
        const candidate = merged[index].controlSeq;
        if (typeof candidate === "number" && candidate <= seq) {
          previousIndex = index;
          break;
        }
      }
    }
    merged.splice(previousIndex >= 0 ? previousIndex + 1 : merged.length, 0, change);
    existingIds.add(change.id);
  }
  return coalesceTranscriptModelChanges(merged);
}

export function mergeMailboxMessages(
  current: ChatMessage[],
  mailbox: ChatMessage[],
): ChatMessage[] {
  if (!mailbox.length) return current;
  const byId = new Map(mailbox.map((message) => [message.id, message]));
  const merged = current.map((message) => byId.get(message.id) ?? message);
  const existingIds = new Set(current.map((message) => message.id));
  merged.push(...mailbox.filter((message) => !existingIds.has(message.id)));
  return merged;
}

export function mergeControlRunMessages(
  current: ChatMessage[],
  runId: string,
  projected: ChatMessage[],
): ChatMessage[] {
  const base = current.filter((message) => (message as CanonicalMessage).runId !== runId);
  if (projected.length === 0) return base;

  const projectedUser = projected.find((message) => message.role === "user");
  let nextBase = base;
  let nextProjected = projected;
  if (projectedUser) {
    for (let index = base.length - 1; index >= 0; index -= 1) {
      const candidate = base[index];
      if (
        candidate.role !== "user" ||
        (candidate as CanonicalMessage).runId ||
        (candidate.id !== projectedUser.id && candidate.content !== projectedUser.content)
      ) {
        continue;
      }
      nextBase = [...base.slice(0, index), ...base.slice(index + 1)];
      if (candidate.id && candidate.id !== projectedUser.id) {
        nextProjected = projected.map((message) =>
          message.id === projectedUser.id ? { ...message, id: candidate.id } : message,
        );
      }
      break;
    }
  }
  return [...nextBase, ...nextProjected];
}

/**
 * Merge a timeline page into `items`, which stays ordered by `seq`. `known`
 * holds the `epoch:seq` key of every item already present, so each page costs
 * O(page) rather than rescanning the whole timeline; a full sort only runs
 * when a page arrives out of order.
 *
 * A thread's epoch changes when its timeline is rewritten and `seq` restarts,
 * so items from an earlier epoch no longer describe the thread. A page from a
 * new epoch replaces them instead of interleaving with them by `seq`.
 */
export function appendControlTimelineItems(
  items: ControlTimelineItemV1[],
  known: Set<string>,
  page: readonly ControlTimelineItemV1[],
  pageEpoch: string | undefined = page[page.length - 1]?.epoch,
): void {
  if (pageEpoch !== undefined && items.length > 0 && items[items.length - 1].epoch !== pageEpoch) {
    items.length = 0;
    known.clear();
  }
  let ordered = true;
  for (const item of page) {
    if (pageEpoch !== undefined && item.epoch !== pageEpoch) continue;
    const key = `${item.epoch}:${item.seq}`;
    if (known.has(key)) continue;
    known.add(key);
    const last = items[items.length - 1];
    if (last && item.seq < last.seq) ordered = false;
    items.push(item);
  }
  if (!ordered) items.sort((left, right) => left.seq - right.seq);
}

function lastRunStatusItem(
  items: readonly ControlTimelineItemV1[],
  runId: string,
): ControlTimelineItemV1 | undefined {
  for (let index = items.length - 1; index >= 0; index -= 1) {
    const item = items[index];
    if (item.run_id === runId && item.type === "run_status") return item;
  }
  return undefined;
}

/** The raw message and optional structured classification of a run error. */
export function controlRunError(
  error: unknown,
): { error?: string; providerError?: ProviderErrorInfo } {
  if (!error || typeof error !== "object" || Array.isArray(error)) return {};
  const raw = error as { message?: unknown; provider_error?: unknown };
  return {
    error: "message" in raw ? String(raw.message ?? "") : undefined,
    providerError: providerErrorFromValue(raw.provider_error),
  };
}

export async function pollControlRun(
  threadId: string,
  runId: string,
  signal: AbortSignal,
  onItems: (items: ControlTimelineItemV1[]) => void,
): Promise<{ status: string; error?: string; providerError?: ProviderErrorInfo }> {
  let afterSeq: number | undefined;
  let epoch: string | undefined;
  const items: ControlTimelineItemV1[] = [];
  const knownItemKeys = new Set<string>();
  let wake: (() => void) | null = null;
  // An event that lands while a timeline fetch is in flight has no waiter to
  // wake. It is remembered so the next wait returns at once instead of leaving
  // a terminal `run_status` unseen until the fallback timer fires.
  let wakePending = false;
  let socketAvailable = false;
  void streamControlEvents(signal, (event) => {
    if (
      event.type === "sync.required" ||
      !event.thread_id ||
      event.thread_id === threadId
    ) {
      socketAvailable = true;
      if (wake) wake();
      else wakePending = true;
    }
  });
  for (;;) {
    if (signal.aborted) return { status: "aborted" };
    // Events before this point are covered by the fetch that starts now.
    wakePending = false;
    const page = await getControlTimeline(
      threadId,
      afterSeq == null ? { tail: 500 } : { afterSeq },
    );
    if (epoch !== undefined && page.epoch !== epoch) {
      // The timeline was rewritten: the cursor belongs to the old epoch, so
      // this page may skip items. Start over from the new epoch's tail.
      epoch = page.epoch;
      afterSeq = undefined;
      items.length = 0;
      knownItemKeys.clear();
      continue;
    }
    epoch = page.epoch;
    appendControlTimelineItems(items, knownItemKeys, page.items, page.epoch);
    afterSeq = page.last_seq ?? afterSeq;
    onItems(items);
    const terminal = lastRunStatusItem(items, runId);
    const status = terminal?.data.status;
    if (typeof status === "string" && status !== "accepted" && status !== "running") {
      return { status, ...controlRunError(terminal?.data.error) };
    }
    await new Promise<void>((resolve) => {
      let settled = false;
      let timer: number | undefined;
      const finish = () => {
        if (settled) return;
        settled = true;
        wake = null;
        if (timer !== undefined) window.clearTimeout(timer);
        signal.removeEventListener("abort", finish);
        document.removeEventListener("visibilitychange", visibilityChanged);
        resolve();
      };
      const visibilityChanged = () => {
        if (document.visibilityState === "visible") finish();
      };
      wake = finish;
      signal.addEventListener("abort", finish, { once: true });
      document.addEventListener("visibilitychange", visibilityChanged);
      if (document.visibilityState !== "hidden") {
        timer = window.setTimeout(finish, socketAvailable ? 1_500 : 500);
      }
      if (signal.aborted || wakePending) finish();
    });
  }
}
