import type {
  ControlEventV1,
  JsonValue,
  PendingApprovalV1,
  PendingInputV1,
  TimelineItemV1,
  TimelinePageV1,
} from './types';
import type {UserDecisionResponseV1, UserDecisionV1} from './generated-v1';
import {
  parseUserDecision,
  parseUserDecisionResolution,
  stripDecisionFallback,
  USER_DECISION_REQUESTED,
  USER_DECISION_RESOLVED,
  type UserDecisionState,
} from './userDecisions';

export interface TimelineReplica {
  threadId: string;
  epoch: string;
  firstSeq: number | null;
  lastSeq: number | null;
  hasOlder: boolean;
  hasNewer: boolean;
  items: TimelineItemV1[];
  needsTailRefresh: boolean;
}

export function controlEventInvalidatesBootstrap(eventType: string): boolean {
  return eventType.startsWith('thread.') ||
    eventType.startsWith('run.') ||
    eventType.startsWith('turn.') ||
    eventType.startsWith('approval_') ||
    eventType.startsWith('worker.') ||
    eventType === 'appearance.updated' ||
    eventType === 'models.updated' ||
    eventType === 'model_favorites.updated' ||
    eventType === 'sync.required';
}

export function emptyReplica(threadId: string): TimelineReplica {
  return {
    threadId,
    epoch: '',
    firstSeq: null,
    lastSeq: null,
    hasOlder: false,
    hasNewer: false,
    items: [],
    needsTailRefresh: false,
  };
}

function uniqueSorted(items: TimelineItemV1[]): TimelineItemV1[] {
  const byCoordinate = new Map<string, TimelineItemV1>();
  for (const item of items) {
    byCoordinate.set(`${item.epoch}:${item.seq}`, item);
  }
  return [...byCoordinate.values()].sort((a, b) => a.seq - b.seq);
}

export function applyTimelinePage(
  current: TimelineReplica,
  page: TimelinePageV1,
  mode: 'tail' | 'after' | 'before',
): TimelineReplica {
  const epochChanged = Boolean(current.epoch && current.epoch !== page.epoch);
  const hasMiddleGap =
    mode === 'after' &&
    current.lastSeq !== null &&
    page.first_seq !== null &&
    page.first_seq > current.lastSeq + 1;
  if (epochChanged || hasMiddleGap || mode === 'tail' || !current.epoch) {
    return {
      threadId: page.thread_id,
      epoch: page.epoch,
      firstSeq: page.first_seq,
      lastSeq: page.last_seq,
      hasOlder: page.has_older,
      hasNewer: page.has_newer,
      items: uniqueSorted(page.items),
      needsTailRefresh: hasMiddleGap,
    };
  }
  const items = uniqueSorted([...current.items, ...page.items]);
  return {
    threadId: page.thread_id,
    epoch: page.epoch,
    firstSeq: items.at(0)?.seq ?? null,
    lastSeq: items.at(-1)?.seq ?? null,
    hasOlder: mode === 'before' ? page.has_older : current.hasOlder,
    hasNewer: mode === 'after' ? page.has_newer : current.hasNewer,
    items,
    needsTailRefresh: false,
  };
}

/**
 * Applies a fetched page to the replica as it is when the response arrives.
 * Live events can land while the request is in flight, so the page may be
 * older than the replica: items past the page's end are kept when they
 * continue it without a gap, instead of being overwritten by the page.
 */
export function mergeTimelinePage(
  latest: TimelineReplica,
  page: TimelinePageV1,
  mode: 'tail' | 'after' | 'before',
): TimelineReplica {
  const next = applyTimelinePage(latest, page, mode);
  if (
    !latest.epoch ||
    next.epoch !== latest.epoch ||
    latest.lastSeq === null ||
    next.lastSeq === null ||
    latest.lastSeq <= next.lastSeq
  ) {
    return next;
  }
  const end = next.lastSeq;
  const newer = latest.items.filter(item => item.seq > end);
  if (!newer.length || newer[0].seq !== end + 1) return next;
  return {
    ...next,
    lastSeq: newer[newer.length - 1].seq,
    items: [...next.items, ...newer],
  };
}

export function applyControlEvent(
  current: TimelineReplica,
  event: ControlEventV1,
  expectedHostId: string,
): TimelineReplica {
  return applyControlEvents(current, [event], expectedHostId);
}

export function applyControlEvents(
  current: TimelineReplica,
  events: ControlEventV1[],
  expectedHostId: string,
): TimelineReplica {
  let epoch = current.epoch;
  let lastSeq = current.lastSeq;
  let needsTailRefresh = current.needsTailRefresh;
  let appended: TimelineItemV1[] | null = null;

  for (const event of events) {
    if (event.host_id !== expectedHostId) continue;
    if (event.type === 'sync.required') {
      needsTailRefresh = true;
      continue;
    }
    if (event.type !== 'timeline.appended' || event.thread_id !== current.threadId) continue;
    const item = (event.data as {item?: TimelineItemV1})?.item;
    if (!item || (epoch && item.epoch !== epoch) || (event.epoch && epoch && event.epoch !== epoch)) {
      needsTailRefresh = true;
      continue;
    }
    if (lastSeq !== null && item.seq > lastSeq + 1) {
      needsTailRefresh = true;
      continue;
    }
    // Timeline coordinates are immutable. Replayed socket events are common
    // after reconnect and do not need a full Map allocation or resort. A
    // changed payload at an existing coordinate is exceptional and must be
    // reconciled from the authoritative tail.
    if (lastSeq !== null && item.seq <= lastSeq) {
      const existing = current.items.find(candidate => candidate.seq === item.seq);
      if (existing && (
        existing.id !== item.id ||
        existing.epoch !== item.epoch ||
        existing.type !== item.type ||
        existing.run_id !== item.run_id ||
        existing.created_at_ms !== item.created_at_ms ||
        JSON.stringify(existing.data) !== JSON.stringify(item.data)
      )) needsTailRefresh = true;
      continue;
    }
    appended ??= [];
    appended.push(item);
    epoch = item.epoch;
    lastSeq = item.seq;
  }

  if (!appended?.length && needsTailRefresh === current.needsTailRefresh) return current;
  const items = appended?.length ? [...current.items, ...appended] : current.items;
  return {
    ...current,
    epoch,
    firstSeq: items.at(0)?.seq ?? null,
    lastSeq: items.at(-1)?.seq ?? null,
    items,
    needsTailRefresh,
  };
}

export interface ProjectedMessage {
  kind: 'message';
  id: string;
  role: 'user' | 'assistant' | 'system';
  content: string;
  reasoning: string;
  runId: string | null;
  ledgerVersion?: number;
  steering?: boolean;
  steeringInboxId?: string;
  steeringPending?: boolean;
  seq: number;
  mailboxLabel?: string;
  mailboxStatus?: 'incoming' | 'replied' | 'failed';
}

export type ActivityStatus =
  | 'running'
  | 'completed'
  | 'warning'
  | 'failed'
  | 'approval';

export type ProjectedActivityIcon =
  | 'thinking'
  | 'tool'
  | 'command'
  | 'file'
  | 'worker'
  | 'image'
  | 'status';

export interface ProjectedActivityRow {
  id: string;
  kind: 'tool' | 'change' | 'status';
  seq: number;
  label: string;
  detail: string;
  status: ActivityStatus;
  icon: ProjectedActivityIcon;
  additions?: number;
  deletions?: number;
}

export interface ProjectedActivityGroup {
  kind: 'activity';
  id: string;
  runId: string;
  seq: number;
  status: ActivityStatus;
  label: string;
  detail: string;
  duration: string;
  rows: ProjectedActivityRow[];
}

export interface ProjectedApprovalItem {
  kind: 'approval';
  id: string;
  runId: string | null;
  seq: number;
  status: ActivityStatus;
  label: string;
  detail: string;
  approval: PendingApprovalV1 | null;
}

export interface ProjectedModelChange {
  kind: 'model-change';
  id: string;
  seq: number;
  previousModel: string;
  model: string;
}

export interface ProjectedUserDecision {
  kind: 'user-decision';
  id: string;
  threadId: string;
  runId: string | null;
  // Placed after the deciding run's final message.
  seq: number;
  requestSeq: number;
  decision: UserDecisionV1;
  state: UserDecisionState;
  response?: UserDecisionResponseV1;
}

export type ProjectedTranscriptItem =
  | ProjectedMessage
  | ProjectedActivityGroup
  | ProjectedApprovalItem
  | ProjectedModelChange
  | ProjectedUserDecision;

type MutableActivityGroup = {
  runId: string;
  seq: number;
  startedAtMs: number;
  completedAtMs: number | null;
  terminalStatus: ActivityStatus | null;
  rows: ProjectedActivityRow[];
  rowByKey: Map<string, ProjectedActivityRow>;
};

function asRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? value as Record<string, unknown>
    : null;
}

function stringField(record: Record<string, unknown> | null, ...keys: string[]): string {
  for (const key of keys) {
    const value = record?.[key];
    if (typeof value === 'string' && value.trim()) return value.trim();
  }
  return '';
}

function numberField(record: Record<string, unknown> | null, ...keys: string[]): number | undefined {
  for (const key of keys) {
    const value = record?.[key];
    if (typeof value === 'number' && Number.isFinite(value)) return value;
  }
  return undefined;
}

function compactText(value: string, max = 140): string {
  const text = value.trim().replace(/\s+/g, ' ');
  return text.length > max ? `${text.slice(0, max - 1).trimEnd()}…` : text;
}

/** Drop the last `bytes` UTF-8 bytes; Rust counts discarded stream output in bytes. */
function dropTrailingUtf8Bytes(text: string, bytes: number): string {
  let remaining = bytes;
  let end = text.length;
  while (remaining > 0 && end > 0) {
    const code = text.charCodeAt(end - 1);
    const pair = end >= 2 && code >= 0xdc00 && code <= 0xdfff &&
      (text.codePointAt(end - 2) ?? 0) >= 0x10000;
    if (pair) {
      end -= 2;
      remaining -= 4;
    } else {
      end -= 1;
      remaining -= code < 0x80 ? 1 : code < 0x800 ? 2 : 3;
    }
  }
  return text.slice(0, end);
}

function retryLabel(data: Record<string, unknown>): string {
  const cause = stringField(data, 'reason').replace(/\s*\(\d{3}\)$/, '');
  const phrase = cause === 'rate limited'
    ? 'rate limit'
    : cause === 'provider overloaded' ? 'provider overload' : cause || 'provider error';
  const attempt = numberField(data, 'attempt') ?? 1;
  return `Retried after ${phrase} (attempt ${attempt})`;
}

function humanize(value: string): string {
  const text = value.replaceAll('-', '_').split('_').filter(Boolean).join(' ');
  return text ? text[0].toUpperCase() + text.slice(1) : 'Activity update';
}

function parseArguments(value: unknown): Record<string, unknown> | null {
  if (typeof value !== 'string' || !value.trim()) return asRecord(value);
  try {
    return asRecord(JSON.parse(value));
  } catch {
    return null;
  }
}

function toolIcon(name: string): ProjectedActivityIcon {
  if (/^(?:shell|run_command|command)$/.test(name)) return 'command';
  if (/(?:file|patch|edit|write|read|list_dir)/.test(name)) return 'file';
  if (/(?:worker|thread)/.test(name)) return 'worker';
  if (/(?:image|screenshot|camera)/.test(name)) return 'image';
  return 'tool';
}

function toolLabel(name: string, completed: boolean, failed: boolean): string {
  const labels: Record<string, [string, string, string]> = {
    read_file: ['Reading file', 'Read file', 'Read file failed'],
    read_file_anchors: ['Reading anchored file', 'Read anchored file', 'Read anchored file failed'],
    list_dir: ['Listing files', 'Listed files', 'List files failed'],
    write_file: ['Creating file', 'Created file', 'Create file failed'],
    edit_file: ['Editing file', 'Edited file', 'Edit file failed'],
    patch_file: ['Patching file', 'Patched file', 'Patch file failed'],
    file_change: ['Changing file', 'Changed file', 'File change failed'],
    shell: ['Running command', 'Ran command', 'Command failed'],
    run_command: ['Running command', 'Ran command', 'Command failed'],
    command: ['Running command', 'Ran command', 'Command failed'],
    http_fetch: ['Fetching URL', 'Fetched URL', 'Fetch failed'],
    render_chart: ['Rendering chart', 'Rendered chart', 'Chart rendering failed'],
  };
  const known = labels[name];
  if (known) return known[failed ? 2 : completed ? 1 : 0];
  const readable = humanize(name || 'tool').toLocaleLowerCase();
  return failed
    ? `${humanize(name || 'tool')} failed`
    : completed
      ? `Used ${readable}`
      : `Using ${readable}`;
}

function toolStatus(itemType: string, data: Record<string, unknown>): ActivityStatus {
  const raw = stringField(data, 'status').toLowerCase();
  const result = asRecord(data.result);
  const failed = Boolean(stringField(data, 'error')) || Boolean(stringField(result, 'error')) ||
    ['failed', 'error', 'denied'].includes(raw);
  if (failed) return 'failed';
  if (['cancelled', 'canceled'].includes(raw)) return 'warning';
  if (itemType === 'tool_result' || itemType === 'tool_finished' || raw === 'completed') {
    return 'completed';
  }
  return 'running';
}

function toolStats(data: Record<string, unknown>): {additions?: number; deletions?: number} {
  const result = asRecord(data.result);
  return {
    additions: numberField(result, 'added', 'additions', 'insertions', 'lines_added'),
    deletions: numberField(result, 'removed', 'removals', 'deletions', 'lines_removed'),
  };
}

function toolDetail(data: Record<string, unknown>): string {
  const args = parseArguments(data.arguments);
  const result = asRecord(data.result);
  const error = stringField(data, 'error') || stringField(result, 'error');
  const path = stringField(args, 'path', 'file_path') || stringField(data, 'path', 'file_path');
  const command = stringField(args, 'command') || stringField(data, 'command');
  const url = stringField(args, 'url') || stringField(data, 'url');
  const explicit = stringField(data, 'detail');
  const {additions, deletions} = toolStats(data);
  const stats = additions !== undefined || deletions !== undefined
    ? `+${additions ?? 0} -${deletions ?? 0}`
    : '';
  if (error) return compactText(path ? `${path}: ${error}` : error);
  if (explicit) return [compactText(explicit, 320), stats].filter(Boolean).join(' ');
  if (command) return command.trim();
  if (path) return [path, stats].filter(Boolean).join(' ');
  if (url) return compactText(url, 320);
  const exitCode = numberField(result, 'exit_code');
  if (exitCode !== undefined) return `exit ${exitCode}`;
  return stats;
}

function durationLabel(startedAtMs: number, completedAtMs: number | null): string {
  if (completedAtMs === null || completedAtMs <= startedAtMs) return '';
  const seconds = Math.max(1, Math.round((completedAtMs - startedAtMs) / 1000));
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  const remainder = seconds % 60;
  if (minutes < 60) return remainder ? `${minutes}m ${remainder}s` : `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  const minuteRemainder = minutes % 60;
  return minuteRemainder ? `${hours}h ${minuteRemainder}m` : `${hours}h`;
}

const TOOL_EVENTS = new Set([
  'tool_call',
  'tool_started',
  'tool_updated',
  'tool_finished',
  'tool_result',
]);

const APPROVAL_EVENTS = new Set([
  'approval_requested',
  'approval_status',
  'approval_resolved',
  'approval_failed',
  'tool_approval_required',
  'tool_approval_resolved',
]);

/** Terminal `run_status` values and the activity status each one settles on. */
const RUN_END_STATUS: Record<string, ActivityStatus> = {
  completed: 'completed',
  cancelled: 'warning',
  canceled: 'warning',
  failed: 'failed',
  interrupted: 'failed',
};

const QUIET_EVENTS = new Set([
  'start',
  'session_established',
  'turn_started',
  'usage_delta',
  'usage_updated',
  'limit_updated',
  'final',
]);

function addOrUpdateToolRow(group: MutableActivityGroup, item: TimelineItemV1, data: Record<string, unknown>) {
  const name = stringField(data, 'name') || 'tool';
  const key = stringField(data, 'id', 'call_id') || `${name}:${item.id}`;
  const status = toolStatus(item.type, data);
  const completed = status !== 'running' && status !== 'approval';
  const explicitLabel = stringField(data, 'label');
  const stats = toolStats(data);
  const next: ProjectedActivityRow = {
    id: `activity-row-${item.run_id}-${key}`,
    kind: /(?:write|edit|patch|file_change)/.test(name) ? 'change' : 'tool',
    seq: item.seq,
    label: explicitLabel || toolLabel(name, completed, status === 'failed'),
    detail: toolDetail(data),
    status,
    icon: toolIcon(name),
    ...stats,
  };
  const previous = group.rowByKey.get(key);
  if (previous) {
    const mergedDetail = next.detail && /^[+-]\d/.test(next.detail) && previous.detail
      ? `${previous.detail} ${next.detail}`
      : next.detail || previous.detail;
    Object.assign(previous, next, {
      id: previous.id,
      detail: mergedDetail,
      additions: next.additions ?? previous.additions,
      deletions: next.deletions ?? previous.deletions,
    });
    return;
  }
  group.rowByKey.set(key, next);
  group.rows.push(next);
}

function statusRow(item: TimelineItemV1, data: Record<string, unknown>): ProjectedActivityRow | null {
  const message = stringField(data, 'message', 'detail');
  if (item.type === 'runtime_notice') {
    const level = stringField(data, 'level', 'kind').toLowerCase();
    return {
      id: `activity-row-${item.id}`,
      kind: 'status',
      seq: item.seq,
      label: message || 'Runtime notice',
      detail: stringField(data, 'detail'),
      status: level === 'error' ? 'failed' : level === 'warning' ? 'warning' : 'completed',
      icon: 'status',
    };
  }
  if (item.type === 'context_compacted') {
    const elided = numberField(data, 'elided_tool_results') ?? 0;
    const summarized = numberField(data, 'summarized_messages') ?? 0;
    return {
      id: `activity-row-${item.id}`,
      kind: 'status',
      seq: item.seq,
      label: 'Context compacted',
      detail: [
        elided ? `${elided} older tool output${elided === 1 ? '' : 's'} elided` : '',
        summarized ? `${summarized} message${summarized === 1 ? '' : 's'} summarized` : '',
      ].filter(Boolean).join(', '),
      status: 'completed',
      icon: 'status',
    };
  }
  if (item.type === 'session_recovery_required') {
    return {
      id: `activity-row-${item.id}`,
      kind: 'status',
      seq: item.seq,
      label: 'Session recovery required',
      detail: message,
      status: 'warning',
      icon: 'status',
    };
  }
  if (item.type === 'memory_registered') {
    return {
      id: `activity-row-${item.id}`,
      kind: 'status',
      seq: item.seq,
      label: 'Saved memory',
      detail: compactText(stringField(data, 'summary', 'scope_label')),
      status: 'completed',
      icon: 'tool',
    };
  }
  if (item.type === 'image_generated') {
    const rawStatus = stringField(data, 'status').toLowerCase();
    return {
      id: `activity-row-${item.id}`,
      kind: 'status',
      seq: item.seq,
      label: rawStatus === 'failed' ? 'Image generation failed' : 'Generated image',
      detail: compactText(stringField(data, 'saved_path', 'revised_prompt')),
      status: rawStatus === 'failed' ? 'failed' : 'completed',
      icon: 'image',
    };
  }
  if (/(?:worker|child_thread)/.test(item.type)) {
    const failed = /(?:error|failed)/.test(item.type) || stringField(data, 'status') === 'failed';
    const running = /(?:started|updated)/.test(item.type);
    const run = asRecord(data.run);
    const thread = asRecord(data.thread);
    return {
      id: `activity-row-${item.id}`,
      kind: 'status',
      seq: item.seq,
      label: stringField(run, 'title') || stringField(thread, 'title') || humanize(item.type),
      detail: compactText(message || stringField(data, 'operation', 'prompt')),
      status: failed ? 'failed' : running ? 'running' : 'completed',
      icon: 'worker',
    };
  }
  if (QUIET_EVENTS.has(item.type)) return null;
  const label = stringField(data, 'label', 'message', 'title');
  const detail = stringField(data, 'detail');
  if (!label && !detail) return null;
  const rawStatus = stringField(data, 'status', 'level').toLowerCase();
  return {
    id: `activity-row-${item.id}`,
    kind: 'status',
    seq: item.seq,
    label: compactText(label || humanize(item.type)),
    detail: compactText(detail),
    status: ['failed', 'error'].includes(rawStatus)
      ? 'failed'
      : rawStatus === 'warning'
        ? 'warning'
        : ['running', 'pending'].includes(rawStatus)
          ? 'running'
          : 'completed',
    icon: 'status',
  };
}

function approvalId(data: Record<string, unknown>): string {
  return stringField(data, 'approval_id', 'id');
}

function approvalRequest(item: TimelineItemV1, data: Record<string, unknown>): PendingApprovalV1 | null {
  const id = approvalId(data);
  if (!id) return null;
  const request = asRecord(data.request) ?? data;
  const requestKind = stringField(data, 'request_kind', 'kind') ||
    (stringField(data, 'name') === 'file_change' ? 'file_change' : 'command');
  return {
    id,
    run_id: item.run_id ?? '',
    thread_id: item.thread_id,
    kind: requestKind,
    request: request as JsonValue,
    status: 'pending',
    created_at_ms: item.created_at_ms,
  };
}

function closedApprovalLabel(status: string): string {
  return status === 'interrupted' ? 'Approval interrupted' : 'Approval cancelled';
}

function approvalCopy(approval: PendingApprovalV1 | null, data: Record<string, unknown>) {
  const request = approval ? asRecord(approval.request) : data;
  const label = stringField(request, 'name', 'title', 'server_name') || 'Runtime approval';
  const detail = stringField(request, 'command', 'arguments', 'prompt', 'message', 'url') ||
    stringField(data, 'arguments');
  const notice = stringField(request, 'environment_notice');
  return {
    label: compactText(label),
    detail: compactText([detail, notice].filter(Boolean).join(' · ')),
  };
}

export function projectTranscript(
  items: TimelineItemV1[],
  pendingApprovals: PendingApprovalV1[] = [],
  pendingInputs: PendingInputV1[] = [],
): ProjectedTranscriptItem[] {
  const messages: ProjectedMessage[] = [];
  const deleted = new Set<string>();
  const streaming = new Map<string, ProjectedMessage>();
  const groups = new Map<string, MutableActivityGroup>();
  const approvals = new Map<string, ProjectedApprovalItem>();
  const modelChanges: ProjectedModelChange[] = [];
  const modelChangeState: {pending: ProjectedModelChange | null} = {pending: null};
  const pendingById = new Map(pendingApprovals.map(approval => [approval.id, approval]));
  const latestAtByRun = new Map<string, number>();
  const endedRuns = new Set<string>();
  const decisions = new Map<string, ProjectedUserDecision>();

  const groupFor = (item: TimelineItemV1) => {
    if (!item.run_id) return null;
    const current = groups.get(item.run_id);
    if (current) return current;
    const created: MutableActivityGroup = {
      runId: item.run_id,
      seq: item.seq,
      startedAtMs: item.created_at_ms,
      completedAtMs: null,
      terminalStatus: null,
      rows: [],
      rowByKey: new Map(),
    };
    groups.set(item.run_id, created);
    return created;
  };

  for (const item of items) {
    if (item.run_id) latestAtByRun.set(item.run_id, item.created_at_ms);
    const data = asRecord(item.data) ?? {};
    if (item.type === 'message' && data.role === 'user') {
      // A later turn closes any decision still open, even before its
      // resolution item syncs.
      if (data.steering !== true) {
        for (const decision of decisions.values()) {
          if (decision.state === 'pending') decision.state = 'superseded';
        }
      }
      if (
        modelChangeState.pending &&
        modelChangeState.pending.previousModel !== modelChangeState.pending.model
      ) {
        modelChanges.push(modelChangeState.pending);
      }
      modelChangeState.pending = null;
    }
    if (item.type === 'message_deleted' && typeof data.message_id === 'string') {
      deleted.add(data.message_id);
      continue;
    }
    if (item.type === USER_DECISION_REQUESTED) {
      const decision = parseUserDecision(data);
      if (decision && !decisions.has(decision.id)) {
        decisions.set(decision.id, {
          kind: 'user-decision',
          id: `decision-${decision.id}`,
          threadId: item.thread_id,
          runId: item.run_id,
          seq: item.seq,
          requestSeq: item.seq,
          decision,
          state: 'pending',
        });
      }
      continue;
    }
    if (item.type === USER_DECISION_RESOLVED) {
      const resolution = parseUserDecisionResolution(data);
      const decision = resolution ? decisions.get(resolution.decisionId) : null;
      if (decision && resolution) {
        decision.state = resolution.status;
        decision.response = resolution.response;
      }
      continue;
    }
    if (item.type === 'model_changed') {
      const previousModel = stringField(data, 'previous_model');
      const model = stringField(data, 'model');
      if (previousModel && model && previousModel !== model) {
        if (modelChangeState.pending) {
          modelChangeState.pending = {...modelChangeState.pending, seq: item.seq, model};
        } else {
          modelChangeState.pending = {
            kind: 'model-change',
            id: `model-change-${item.id}`,
            seq: item.seq,
            previousModel,
            model,
          };
        }
      }
      continue;
    }
    if (item.type === 'assistant_delta' && item.run_id) {
      const message = streaming.get(item.run_id) ?? {
        kind: 'message' as const,
        id: `stream-${item.run_id}`,
        role: 'assistant' as const,
        content: '',
        reasoning: '',
        runId: item.run_id,
        seq: item.seq,
      };
      if (typeof data.text === 'string') message.content += data.text;
      if (typeof data.reasoning === 'string') message.reasoning += data.reasoning;
      streaming.set(item.run_id, message);
      continue;
    }
    if (item.type === 'provider_retry' && item.run_id) {
      // The failed attempt's partial output is not part of the answer.
      const message = streaming.get(item.run_id);
      if (message) {
        message.content = dropTrailingUtf8Bytes(
          message.content,
          numberField(data, 'discarded_content_bytes') ?? 0,
        );
        message.reasoning = dropTrailingUtf8Bytes(
          message.reasoning,
          numberField(data, 'discarded_reasoning_bytes') ?? 0,
        );
      }
      const group = groupFor(item);
      if (group) {
        group.rows.push({
          id: `activity-row-${item.id}`,
          kind: 'status',
          seq: item.seq,
          label: retryLabel(data),
          detail: '',
          status: 'completed',
          icon: 'status',
        });
      }
      continue;
    }
    if (item.type === 'message' && typeof data.id === 'string') {
      const role = data.role;
      if (role !== 'user' && role !== 'assistant' && role !== 'system') continue;
      if (item.run_id) streaming.delete(item.run_id);
      messages.push({
        kind: 'message',
        id: data.id,
        role,
        content: typeof data.content === 'string' ? data.content : '',
        reasoning: typeof data.reasoning === 'string' ? data.reasoning : '',
        runId: item.run_id,
        ledgerVersion: typeof data.ledgerVersion === 'number' ? data.ledgerVersion : undefined,
        steering: data.steering === true,
        steeringInboxId: typeof data.steeringInboxId === 'string' ? data.steeringInboxId : undefined,
        seq: item.seq,
        mailboxLabel: asRecord(data.mailboxOrigin)
          ? `From ${stringField(asRecord(data.mailboxOrigin)!, 'origin_title') || 'linked thread'}`
          : undefined,
        mailboxStatus: asRecord(data.mailboxOrigin) ? 'incoming' : undefined,
      });
      continue;
    }
    if (item.type === 'mailbox_reply') {
      const reply = asRecord(data.reply) ?? {};
      const failed = stringField(data, 'status') === 'failed';
      const targetTitle = stringField(reply, 'target_title') || 'Linked thread';
      messages.push({
        kind: 'message',
        id: `mailbox-${stringField(data, 'exchange_id') || item.id}`,
        role: 'assistant',
        content: failed
          ? stringField(reply, 'error') || 'The linked thread failed.'
          : stringField(reply, 'content'),
        reasoning: '',
        runId: null,
        seq: item.seq,
        mailboxLabel: `${failed ? 'Failure' : 'Reply'} from ${targetTitle}`,
        mailboxStatus: failed ? 'failed' : 'replied',
      });
      continue;
    }
    if (APPROVAL_EVENTS.has(item.type)) {
      const id = approvalId(data);
      if (!id) continue;
      const existing = approvals.get(id);
      const pending = pendingById.get(id) ?? existing?.approval ?? approvalRequest(item, data);
      const decision = stringField(data, 'decision').toLowerCase();
      const failed = item.type === 'approval_failed';
      const resolved = /resolved$/.test(item.type) || decision === 'approve' || decision === 'deny';
      // The run ended (or milim restarted) before anyone answered.
      const closedStatus = stringField(data, 'status').toLowerCase();
      const closed = resolved && ['cancelled', 'canceled', 'interrupted'].includes(closedStatus);
      const copy = approvalCopy(pending, data);
      approvals.set(id, {
        kind: 'approval',
        id: `approval-${id}`,
        runId: item.run_id,
        seq: existing?.seq ?? item.seq,
        status: failed ? 'failed' : resolved ? 'completed' : 'approval',
        label: failed
          ? 'Approval failed'
          : closed
            ? closedApprovalLabel(closedStatus)
            : resolved
              ? stringField(data, 'reason') === 'timed_out'
                ? 'Approval timed out'
                : decision === 'approve' ? 'Approved' : 'Denied'
              : copy.label,
        detail: failed ? compactText(stringField(data, 'message')) : copy.detail,
        approval: resolved || failed ? null : pending,
      });
      continue;
    }
    if (item.type === 'done' || item.type === 'turn_completed') {
      const group = groupFor(item);
      if (group) {
        group.terminalStatus = 'completed';
        group.completedAtMs = item.created_at_ms;
      }
      continue;
    }
    if (item.type === 'run_status') {
      // The run's final item. A stopped provider run or a restart emits
      // nothing else terminal, so this alone must settle the activity.
      const status = RUN_END_STATUS[stringField(data, 'status').toLowerCase()];
      const group = status ? groupFor(item) : null;
      if (status && item.run_id) endedRuns.add(item.run_id);
      if (group && status) {
        if (status === 'failed' && group.terminalStatus !== 'failed') {
          const error = asRecord(data.error);
          const row = statusRow(item, {
            status: 'failed',
            label: stringField(error, 'message') || stringField(data, 'message') || 'Run failed',
          });
          if (row) group.rows.push(row);
        }
        group.terminalStatus = status;
        group.completedAtMs ??= item.created_at_ms;
      }
      continue;
    }
    if (item.type === 'turn_cancelled') {
      const group = groupFor(item);
      if (group) {
        group.terminalStatus = 'warning';
        group.completedAtMs = item.created_at_ms;
      }
      continue;
    }
    if (item.type === 'error' || item.type === 'turn_failed') {
      const group = groupFor(item);
      if (group) {
        group.terminalStatus = 'failed';
        group.completedAtMs = item.created_at_ms;
        const row = statusRow(item, {...data, status: 'failed', label: stringField(data, 'message') || 'Run failed'});
        if (row) group.rows.push(row);
      }
      continue;
    }
    if (TOOL_EVENTS.has(item.type)) {
      const group = groupFor(item);
      if (group) addOrUpdateToolRow(group, item, data);
      continue;
    }
    const row = statusRow(item, data);
    if (row) {
      const group = groupFor(item);
      if (group) group.rows.push(row);
    }
  }
  if (
    modelChangeState.pending &&
    modelChangeState.pending.previousModel !== modelChangeState.pending.model
  ) {
    modelChanges.push(modelChangeState.pending);
  }

  const appliedSteerIds = new Set(
    messages.flatMap(message => message.steeringInboxId ? [message.steeringInboxId] : []),
  );
  const pendingSeq = (items.at(-1)?.seq ?? 0) + 1;
  for (const [index, input] of pendingInputs.entries()) {
    if (
      input.kind !== 'steer' ||
      input.state !== 'pending' ||
      !input.target_run_id ||
      typeof input.display_text !== 'string' ||
      appliedSteerIds.has(input.id)
    ) continue;
    messages.push({
      kind: 'message',
      id: `pending-steer-${input.id}`,
      role: 'user',
      content: input.display_text,
      reasoning: '',
      runId: input.target_run_id,
      steering: true,
      steeringInboxId: input.id,
      steeringPending: true,
      seq: pendingSeq + index,
    });
  }

  for (const approval of pendingApprovals) {
    if (approvals.has(approval.id)) {
      const projected = approvals.get(approval.id)!;
      // A resolution already in the timeline outranks a bootstrap that has
      // not caught up with it.
      if (projected.status !== 'approval') continue;
      projected.approval = approval;
      projected.status = 'approval';
      const copy = approvalCopy(approval, {});
      projected.label = copy.label;
      projected.detail = copy.detail;
      continue;
    }
    const copy = approvalCopy(approval, {});
    approvals.set(approval.id, {
      kind: 'approval',
      id: `approval-${approval.id}`,
      runId: approval.run_id || null,
      seq: items.at(-1)?.seq ?? 0,
      status: 'approval',
      label: copy.label,
      detail: copy.detail,
      approval,
    });
  }

  // An approval cannot outlive its run: nothing is left to deliver it to.
  for (const projected of approvals.values()) {
    if (projected.status !== 'approval' || !projected.runId || !endedRuns.has(projected.runId)) {
      continue;
    }
    projected.status = 'completed';
    projected.label = closedApprovalLabel('cancelled');
    projected.approval = null;
  }

  const shownMessages = [
    ...messages.filter(message => !deleted.has(message.id)),
    ...streaming.values(),
  ];
  const hiddenMessages = new Set<ProjectedMessage>();
  for (const decision of decisions.values()) {
    let final: ProjectedMessage | undefined;
    for (const message of shownMessages) {
      if (message.role === 'assistant' && decision.runId && message.runId === decision.runId) {
        final = message;
      }
    }
    if (!final) continue;
    final.content = stripDecisionFallback(final.content, decision.decision.fallback_text);
    if (!final.content.trim() && !final.reasoning.trim()) hiddenMessages.add(final);
    decision.seq = Math.max(decision.seq, final.seq);
  }
  const visibleMessages = hiddenMessages.size
    ? shownMessages.filter(message => !hiddenMessages.has(message))
    : shownMessages;
  const answeredRuns = new Set(
    visibleMessages
      .filter(message => message.role === 'assistant' && message.runId)
      .map(message => message.runId as string),
  );
  const projectedGroups: ProjectedActivityGroup[] = [];
  for (const group of groups.values()) {
    if (!group.rows.length) continue;
    if (!group.terminalStatus && answeredRuns.has(group.runId)) {
      group.terminalStatus = 'completed';
      group.completedAtMs = Math.max(
        group.startedAtMs,
        latestAtByRun.get(group.runId) ?? group.startedAtMs,
      );
    }
    const orderedRows = [...group.rows].sort((a, b) => a.seq - b.seq);
    const latestRow = orderedRows.at(-1)!;
    const status = group.terminalStatus ??
      (latestRow.status === 'failed'
        ? 'failed'
        : latestRow.status === 'warning'
          ? 'warning'
          : 'running');
    const duration = durationLabel(group.startedAtMs, group.completedAtMs);
    projectedGroups.push({
      kind: 'activity',
      id: `activity-${group.runId}-${group.seq}`,
      runId: group.runId,
      seq: group.seq,
      status,
      label: status === 'failed'
        ? 'Work stopped'
        : status === 'warning'
          ? 'Work paused'
          : status === 'completed'
            ? duration ? `Worked for ${duration}` : 'Work completed'
            : latestRow.status === 'running' ? latestRow.label : 'Working…',
      detail: status === 'running'
        ? latestRow.status === 'running' ? latestRow.detail : latestRow.label
        : latestRow.label,
      duration,
      rows: orderedRows,
    });
  }

  return [
    ...visibleMessages,
    ...modelChanges,
    ...projectedGroups,
    ...approvals.values(),
    ...decisions.values(),
  ].sort(
    (a, b) => a.seq - b.seq,
  );
}

export interface TranscriptProjectionCache {
  timelineItems: TimelineItemV1[];
  projected: ProjectedTranscriptItem[];
  runFirstSeq: Map<string, number>;
  pendingModelSeq: number | null;
  pendingApprovalsKey: string;
  pendingInputsKey: string;
}

function pendingApprovalsKey(values: PendingApprovalV1[]): string {
  return JSON.stringify(values);
}

function pendingInputsKey(values: PendingInputV1[]): string {
  return JSON.stringify(values);
}

function projectionState(items: TimelineItemV1[]) {
  const runFirstSeq = new Map<string, number>();
  let pendingModelSeq: number | null = null;
  for (const item of items) {
    if (item.run_id && !runFirstSeq.has(item.run_id)) runFirstSeq.set(item.run_id, item.seq);
    const data = asRecord(item.data);
    if (item.type === 'message' && data?.role === 'user') pendingModelSeq = null;
    if (item.type === 'model_changed' && pendingModelSeq === null) pendingModelSeq = item.seq;
  }
  return {runFirstSeq, pendingModelSeq};
}

function sameProjectionItem(
  previous: ProjectedTranscriptItem,
  next: ProjectedTranscriptItem,
): boolean {
  if (previous.kind !== next.kind || previous.id !== next.id) return false;
  if (previous.kind === 'message' && next.kind === 'message') {
    return previous.role === next.role && previous.content === next.content &&
      previous.reasoning === next.reasoning && previous.runId === next.runId &&
      previous.ledgerVersion === next.ledgerVersion && previous.steering === next.steering &&
      previous.steeringInboxId === next.steeringInboxId &&
      previous.steeringPending === next.steeringPending && previous.seq === next.seq &&
      previous.mailboxLabel === next.mailboxLabel && previous.mailboxStatus === next.mailboxStatus;
  }
  if (previous.kind === 'model-change' && next.kind === 'model-change') {
    return previous.seq === next.seq && previous.previousModel === next.previousModel &&
      previous.model === next.model;
  }
  if (previous.kind === 'approval' && next.kind === 'approval') {
    return previous.runId === next.runId && previous.seq === next.seq &&
      previous.status === next.status && previous.label === next.label &&
      previous.detail === next.detail && previous.approval?.id === next.approval?.id &&
      previous.approval?.status === next.approval?.status;
  }
  if (previous.kind === 'user-decision' && next.kind === 'user-decision') {
    return previous.runId === next.runId && previous.seq === next.seq &&
      previous.requestSeq === next.requestSeq && previous.state === next.state &&
      previous.response === next.response && previous.threadId === next.threadId &&
      (previous.decision === next.decision ||
        JSON.stringify(previous.decision) === JSON.stringify(next.decision));
  }
  if (previous.kind === 'activity' && next.kind === 'activity') {
    if (previous.runId !== next.runId || previous.seq !== next.seq ||
      previous.status !== next.status || previous.label !== next.label ||
      previous.detail !== next.detail || previous.duration !== next.duration ||
      previous.rows.length !== next.rows.length) return false;
    return previous.rows.every((row, index) => {
      const candidate = next.rows[index];
      return row.id === candidate.id && row.kind === candidate.kind && row.seq === candidate.seq &&
        row.label === candidate.label && row.detail === candidate.detail &&
        row.status === candidate.status && row.icon === candidate.icon &&
        row.additions === candidate.additions && row.deletions === candidate.deletions;
    });
  }
  return false;
}

function stabilizeProjection(
  previous: ProjectedTranscriptItem[],
  next: ProjectedTranscriptItem[],
): ProjectedTranscriptItem[] {
  const previousById = new Map(previous.map(item => [item.id, item]));
  let changed = previous.length !== next.length;
  const stable = next.map((item, index) => {
    const candidate = previousById.get(item.id);
    if (candidate && sameProjectionItem(candidate, item)) {
      if (previous[index] !== candidate) changed = true;
      return candidate;
    }
    changed = true;
    return item;
  });
  return changed ? stable : previous;
}

function firstIndexAtOrAfter(items: TimelineItemV1[], seq: number): number {
  let low = 0;
  let high = items.length;
  while (low < high) {
    const middle = Math.floor((low + high) / 2);
    if (items[middle].seq < seq) low = middle + 1;
    else high = middle;
  }
  return low;
}

export function projectTranscriptIncrementally(
  previous: TranscriptProjectionCache | null,
  items: TimelineItemV1[],
  pendingApprovals: PendingApprovalV1[] = [],
  pendingInputs: PendingInputV1[] = [],
): TranscriptProjectionCache {
  const approvalsKey = pendingApprovalsKey(pendingApprovals);
  const inputsKey = pendingInputsKey(pendingInputs);
  const appendOnly = Boolean(
    previous &&
    items.length >= previous.timelineItems.length &&
    (previous.timelineItems.length === 0 ||
      items[previous.timelineItems.length - 1] === previous.timelineItems.at(-1)),
  );
  const pendingChanged = !previous || previous.pendingApprovalsKey !== approvalsKey ||
    previous.pendingInputsKey !== inputsKey;
  const appendedItems = previous && appendOnly
    ? items.slice(previous.timelineItems.length)
    : items;
  const requiresFullProjection = !previous || !appendOnly || pendingChanged ||
    appendedItems.some(item => item.type === 'message_deleted');

  if (requiresFullProjection) {
    const state = projectionState(items);
    const projected = projectTranscript(items, pendingApprovals, pendingInputs);
    return {
      timelineItems: items,
      projected: previous ? stabilizeProjection(previous.projected, projected) : projected,
      ...state,
      pendingApprovalsKey: approvalsKey,
      pendingInputsKey: inputsKey,
    };
  }
  if (!appendedItems.length) return previous;

  const runFirstSeq = new Map(previous.runFirstSeq);
  let pendingModelSeq = previous.pendingModelSeq;
  let boundarySeq = appendedItems[0].seq;
  for (const item of appendedItems) {
    if (item.run_id) {
      const firstSeq = runFirstSeq.get(item.run_id) ?? item.seq;
      runFirstSeq.set(item.run_id, firstSeq);
      boundarySeq = Math.min(boundarySeq, firstSeq);
    }
    const data = asRecord(item.data);
    if (item.type === 'model_changed') {
      pendingModelSeq ??= item.seq;
      boundarySeq = Math.min(boundarySeq, pendingModelSeq);
    } else if (item.type === 'message' && data?.role === 'user') {
      if (pendingModelSeq !== null) boundarySeq = Math.min(boundarySeq, pendingModelSeq);
      pendingModelSeq = null;
    }
    if (APPROVAL_EVENTS.has(item.type)) {
      const id = approvalId(data ?? {});
      const existing = previous.projected.find(candidate => candidate.id === `approval-${id}`);
      if (existing) boundarySeq = Math.min(boundarySeq, existing.seq);
    }
    // A resolution or a later turn changes an earlier decision card: replay
    // from the deciding run so its request and final message re-project.
    const resolution = item.type === USER_DECISION_RESOLVED
      ? parseUserDecisionResolution(data)
      : null;
    const supersedes = item.type === 'message' && data?.role === 'user' && data.steering !== true;
    if (resolution || supersedes) {
      for (const candidate of previous.projected) {
        if (candidate.kind !== 'user-decision') continue;
        if (resolution ? candidate.decision.id !== resolution.decisionId : candidate.state !== 'pending') {
          continue;
        }
        const firstSeq = candidate.runId ? runFirstSeq.get(candidate.runId) : undefined;
        boundarySeq = Math.min(boundarySeq, firstSeq ?? candidate.requestSeq);
      }
    }
  }

  const suffixIndex = firstIndexAtOrAfter(items, boundarySeq);
  const prefix = previous.projected.filter(item => item.seq < boundarySeq);
  const affectedApprovals = pendingApprovals.filter(approval => {
    const firstSeq = approval.run_id ? runFirstSeq.get(approval.run_id) : undefined;
    return firstSeq === undefined || firstSeq >= boundarySeq;
  });
  const suffix = projectTranscript(items.slice(suffixIndex), affectedApprovals, pendingInputs);
  const projected = stabilizeProjection(previous.projected, [...prefix, ...suffix]);
  return {
    timelineItems: items,
    projected,
    runFirstSeq,
    pendingModelSeq,
    pendingApprovalsKey: approvalsKey,
    pendingInputsKey: inputsKey,
  };
}

export function projectMessages(items: TimelineItemV1[]): ProjectedMessage[] {
  return projectTranscript(items).filter(
    (item): item is ProjectedMessage => item.kind === 'message',
  );
}
