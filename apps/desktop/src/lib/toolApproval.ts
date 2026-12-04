import type {
  ChatMessage,
  ChatStreamPart,
  McpApprovalField,
  ToolApprovalMode,
  ToolApprovalRequest,
} from "../api";

type ApprovalPart = Extract<ChatStreamPart, { kind: "event" }>;

export function pendingToolApprovals(messages: readonly ChatMessage[]): ApprovalPart[] {
  const approvals = new Map<string, ApprovalPart>();
  for (const message of messages) {
    for (const part of message.streamParts ?? []) {
      if (part.kind === "event" && part.approvalId) approvals.set(part.approvalId, part);
    }
  }
  return [...approvals.values()].filter((part) => part.approvalStatus === "pending");
}

function isAutoApprovableToolApproval(part: ApprovalPart): boolean {
  return (
    part.approvalRequest == null ||
    part.approvalRequest.kind === "command" ||
    part.approvalRequest.kind === "file_change" ||
    part.approvalRequest.kind === "permissions"
  );
}

export function autoApprovableToolApprovals(approvals: readonly ApprovalPart[]): ApprovalPart[] {
  return approvals.filter(isAutoApprovableToolApproval);
}

export function toolApprovalPrompts(
  approvals: readonly ApprovalPart[],
  mode: ToolApprovalMode,
): ApprovalPart[] {
  return mode === "open"
    ? approvals.filter((part) => !isAutoApprovableToolApproval(part))
    : [...approvals];
}

export function dismissToolApproval(
  messages: readonly ChatMessage[],
  approvalId: string,
  resolvedAt = Date.now(),
): ChatMessage[] {
  return messages.map((message) => {
    const hasPart = message.streamParts?.some(
      (part) => part.kind === "event" &&
        part.approvalId === approvalId &&
        part.approvalStatus === "pending",
    );
    const hasStep = message.run?.steps.some(
      (step) => step.approval?.id === approvalId && step.approval.status === "pending",
    );
    if (!hasPart && !hasStep) return message;
    return {
      ...message,
      streamParts: message.streamParts?.map((part) =>
        part.kind === "event" &&
        part.approvalId === approvalId &&
        part.approvalStatus === "pending"
          ? { ...part, label: "Tool approval dismissed", status: "done", approvalStatus: "canceled" }
          : part
      ),
      run: message.run ? {
        ...message.run,
        steps: message.run.steps.map((step) =>
          step.approval?.id === approvalId && step.approval.status === "pending"
            ? { ...step, approval: { ...step.approval, status: "canceled", resolvedAt } }
            : step
        ),
      } : undefined,
    };
  });
}

export function initialApprovalValues(request?: ToolApprovalRequest): Record<string, unknown> {
  if (request?.kind !== "mcp_form") return {};
  return Object.fromEntries(
    request.fields
      .filter((field) => field.default !== undefined || field.kind === "boolean")
      .map((field) => [field.name, field.default ?? false]),
  );
}

export function approvalResponse(
  request: ToolApprovalRequest | undefined,
  values: Record<string, unknown>,
): { response?: Record<string, unknown>; error?: string } {
  if (request?.kind !== "mcp_form") return {};
  const response: Record<string, unknown> = {};
  for (const field of request.fields) {
    const value = values[field.name];
    const blank = value === undefined || value === null || value === "";
    if (field.kind === "string") {
      if (!field.required && blank) continue;
      const text = typeof value === "string" ? value : "";
      if (field.min_length != null && [...text].length < field.min_length)
        return { error: `${field.label} is too short.` };
      if (field.max_length != null && [...text].length > field.max_length)
        return { error: `${field.label} is too long.` };
      response[field.name] = text;
      continue;
    }
    if (blank) {
      if (field.required) return { error: `${field.label} is required.` };
      continue;
    }
    if (field.kind === "number" || field.kind === "integer") {
      const number = typeof value === "number" ? value : Number(value);
      if (!Number.isFinite(number) || (field.kind === "integer" && !Number.isInteger(number)))
        return { error: `${field.label} must be a valid ${field.kind}.` };
      if (field.minimum != null && number < field.minimum)
        return { error: `${field.label} must be at least ${field.minimum}.` };
      if (field.maximum != null && number > field.maximum)
        return { error: `${field.label} must be at most ${field.maximum}.` };
      response[field.name] = number;
      continue;
    }
    if (field.kind === "boolean") {
      response[field.name] = value === true;
      continue;
    }
    if (!field.options?.some((option) => Object.is(option.value, value)))
      return { error: `${field.label} must match an allowed value.` };
    response[field.name] = value;
  }
  return { response };
}

export function updateApprovalField(
  field: McpApprovalField,
  rawValue: string | boolean,
): unknown {
  if (field.kind === "boolean") return rawValue === true;
  if (field.kind === "enum") {
    const index = Number(rawValue);
    return Number.isInteger(index) ? field.options?.[index]?.value : undefined;
  }
  return rawValue;
}

export type ToolApprovalScope = "once" | "thread";
export type ToolApprovalAllowanceMatch = "exact" | "prefix";

/** Mirrors `SHELL_TOOL_NAMES` in `crates/milim-server/src/approval_allowances.rs`. */
const SHELL_TOOL_NAMES = new Set([
  "shell",
  "bash",
  "command",
  "sh",
  "zsh",
  "powershell",
  "terminal",
  "exec",
  "exec_command",
  "run_command",
  "run_shell",
  "shell_command",
  "execute_command",
  "local_shell",
]);

/**
 * Tools that set up what runs later or reach another chat: each call is
 * approved on its own. Mirrors `ONE_SHOT_TOOL_PREFIXES` and `ONE_SHOT_TOOLS`
 * in `approval_allowances.rs`.
 */
const ONE_SHOT_TOOL_PREFIXES = ["mcp_server_", "schedule_", "linked_thread_", "child_thread_"];
const ONE_SHOT_TOOLS = new Set(["delegate_workers"]);

/** Mirrors `PROTECTED_DIRS` in `crates/milim-tools/src/protected.rs`. */
const PROTECTED_DIRS = new Map([
  [".git", "Git runs the hooks and configured programs stored there"],
  [".milim", "it holds milim's hooks, settings, skills, and commands"],
  [".claude", "it holds agent hooks, settings, skills, and commands"],
  [".vscode", "it holds editor tasks and settings that run commands"],
]);
const PATH_KEYS = new Set([
  "path",
  "file_path",
  "filepath",
  "filename",
  "notebook_path",
  "target_file",
  "destination",
  "new_path",
  "old_path",
]);
const PATCH_KEYS = new Set(["input", "patch", "diff"]);
const PATCH_HEADER = /^(?:\*\*\* (?:Add File|Update File|Delete File|Move to): |\+\+\+ |--- )(.*)$/;

function approvalToolName(part: ApprovalPart): string {
  return part.label.replace(/^(Approve|Approval required:)\s+/i, "").trim();
}

function approvalArguments(detail?: string): Record<string, unknown> | null {
  if (!detail) return null;
  let value: unknown;
  try {
    value = JSON.parse(detail);
  } catch {
    return null;
  }
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  return value as Record<string, unknown>;
}

/** The `command` argument of a request, whatever its type. */
function commandArgument(object: Record<string, unknown> | null): unknown {
  if (!object) return undefined;
  const input = object.input && typeof object.input === "object"
    ? (object.input as Record<string, unknown>)
    : undefined;
  return object.command ?? object.cmd ?? input?.command;
}

function approvalCommand(object: Record<string, unknown> | null): string | null {
  const command = commandArgument(object);
  if (typeof command === "string") return command.trim() || null;
  if (Array.isArray(command) && command.length && command.every((item) => typeof item === "string")) {
    return command.join(" ");
  }
  return null;
}

function protectedPathReason(path: string): string | null {
  for (const raw of path.split(/[\\/]/)) {
    const component = raw.trim().toLowerCase();
    const name = component === "git~1" ? ".git" : component.replace(/[. ]+$/, "");
    const why = PROTECTED_DIRS.get(name);
    if (why) return `${path} is inside ${name}, and ${why}. Changes there are approved one at a time.`;
  }
  return null;
}

function protectedPatchReason(patch: string): string | null {
  for (const line of patch.split("\n")) {
    const path = PATCH_HEADER.exec(line)?.[1]?.split("\t")[0]?.trim();
    const reason = path ? protectedPathReason(path) : null;
    if (reason) return reason;
  }
  return null;
}

function protectedReasonIn(value: unknown, depth: number): string | null {
  if (depth <= 0 || !value || typeof value !== "object") return null;
  if (Array.isArray(value)) {
    for (const item of value) {
      const reason = protectedReasonIn(item, depth - 1);
      if (reason) return reason;
    }
    return null;
  }
  for (const [rawKey, item] of Object.entries(value)) {
    const key = rawKey.toLowerCase();
    let reason: string | null = null;
    if (typeof item === "string") {
      if (PATH_KEYS.has(key)) reason = protectedPathReason(item);
      else if (PATCH_KEYS.has(key)) reason = protectedPatchReason(item);
    } else if (key === "changes" && item && typeof item === "object" && !Array.isArray(item)) {
      // Account runtimes report file changes keyed by path.
      for (const path of Object.keys(item)) {
        reason = protectedPathReason(path);
        if (reason) break;
      }
      reason ??= protectedReasonIn(item, depth - 1);
    } else {
      reason = protectedReasonIn(item, depth - 1);
    }
    if (reason) return reason;
  }
  return null;
}

/**
 * Why this request can only be approved one call at a time: it writes inside
 * `.git`, `.milim`, `.claude`, or `.vscode`, whose files run code or steer
 * the agent. Null for ordinary requests. Mirrors `protected_call_reason` in
 * `crates/milim-tools/src/protected.rs`; the server enforces it.
 */
export function approvalProtectedPathReason(part: ApprovalPart): string | null {
  const requestKind = part.approvalRequest?.kind;
  if (requestKind && requestKind !== "command" && requestKind !== "file_change") return null;
  return protectedReasonIn(approvalArguments(part.detail), 6);
}

/** The host an `http_fetch` URL contacts. Mirrors `fetch_host` in milim-tools. */
function fetchHost(url: unknown): string | null {
  if (typeof url !== "string") return null;
  let parsed: URL;
  try {
    parsed = new URL(url.trim());
  } catch {
    return null;
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return null;
  const host = parsed.hostname.toLowerCase().replace(/\.+$/, "").replace(/^www\./, "");
  return host || null;
}

/**
 * What "Allow for this chat" would allow, or null when the request must stay
 * one-shot. Mirrors `allowance_for` in `approval_allowances.rs`: a shell tool
 * is allowed only for its exact command, or for the command prefix Rust
 * offered for a simple developer-tool command; `http_fetch` is allowed per
 * host; a write to a protected path, a tool that configures later runs or
 * another chat, and any other tool that takes a command stay one-shot.
 */
export function approvalChatAllowance(
  part: ApprovalPart,
):
  | { kind: "prefix"; prefix: string }
  | { kind: "command"; command: string }
  | { kind: "tool"; tool: string }
  | null {
  const requestKind = part.approvalRequest?.kind;
  if (requestKind && requestKind !== "command" && requestKind !== "file_change") return null;
  const tool = approvalToolName(part);
  if (!tool) return null;
  if (approvalProtectedPathReason(part)) return null;
  const lowered = tool.toLowerCase();
  const args = approvalArguments(part.detail);
  if (
    SHELL_TOOL_NAMES.has(lowered) ||
    lowered.includes("shell") ||
    lowered.includes("bash") ||
    lowered.includes("terminal")
  ) {
    const prefix = part.allowancePrefix?.trim();
    if (prefix && requestKind !== "file_change") return { kind: "prefix", prefix };
    const command = approvalCommand(args);
    return command ? { kind: "command", command } : null;
  }
  if (commandArgument(args) !== undefined) return null;
  const base = lowered.split("__").pop() ?? lowered;
  if (ONE_SHOT_TOOLS.has(base) || ONE_SHOT_TOOL_PREFIXES.some((prefix) => base.startsWith(prefix))) {
    return null;
  }
  if (base === "http_fetch") {
    const host = fetchHost(args?.url);
    return host ? { kind: "tool", tool: `${tool} to ${host}` } : null;
  }
  return { kind: "tool", tool };
}

export type ApprovalShortcutTarget = "composer" | "editable" | "button" | "other";

/** Classify a keydown target for approval shortcuts. */
export function approvalShortcutTarget(target: EventTarget | null): ApprovalShortcutTarget {
  if (!target || typeof (target as Element).closest !== "function") return "other";
  const element = target as HTMLElement;
  if (element.closest('[data-testid="composer-input"]')) return "composer";
  // Form fields and other overlays (menus, pickers, sheets) keep their keys,
  // so Escape closes them instead of denying the approval.
  if (
    element.closest(
      "input, textarea, select, [contenteditable=''], [contenteditable='true'], [role='dialog'], [role='menu'], [role='listbox']",
    )
  ) {
    return "editable";
  }
  if (element.closest("button, a, summary")) return "button";
  return "other";
}

/**
 * Keyboard decision for a visible approval prompt. Enter/Y approve once and
 * Escape/N deny, only while the composer is empty. Letters never fire from a
 * text field, and Enter on a focused button keeps its native click.
 */
export function approvalShortcut(
  key: string,
  target: ApprovalShortcutTarget,
  composerEmpty: boolean,
): "approve" | "deny" | null {
  if (!composerEmpty || target === "editable") return null;
  const lowered = key.length === 1 ? key.toLowerCase() : key;
  if (lowered === "Escape") return "deny";
  if (lowered === "Enter") return target === "button" ? null : "approve";
  if (target === "composer") return null;
  if (lowered === "y") return "approve";
  if (lowered === "n") return "deny";
  return null;
}
