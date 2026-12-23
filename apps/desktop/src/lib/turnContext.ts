import type {
  AccountRuntimeEnablement,
  ChatMessage,
  DelegationPolicy,
  PrivacyMode,
  ReasoningEffort,
  ToolApprovalMode,
} from "../api.js";
import {
  isCompactionCheckpoint,
} from "./contextCompaction.js";
import { createChatMessageId } from "./messageIds.js";

export type TurnModelResolution =
  { ok: true; model: string } | { ok: false; error: string };

export type AccountRuntimeReady =
  { ok: true } | { ok: false; message: string; warning?: boolean };

type TurnSetupSession = {
  title?: string;
  worker?: { model?: string | null } | null;
};

type TurnSetupSettings = {
  model: string;
  instructions: string;
  folder: string;
  sandbox: boolean;
  computerUse: boolean;
  memory: boolean;
  privacy: PrivacyMode;
  activeAgentId?: string | null;
  toolApproval: ToolApprovalMode;
  delegationPolicy: DelegationPolicy;
  workerModel: string;
  planMode: boolean;
  reasoningEffortOverrides?: Record<string, ReasoningEffort>;
};

type TurnSetupAgent = {
  id: string;
  model?: string | null;
  skill_mode?: string;
  enabled_skills?: string[];
};

export type TurnSetupResult =
  | {
      ok: true;
      session?: TurnSetupSession;
      settings: TurnSetupSettings;
      activeAgent: TurnSetupAgent | null;
      model: string;
      title: string;
      codexModel: string | null;
      claudeModel: string | null;
      opencodeModel: string | null;
      piModel: string | null;
    }
  | { ok: false; error: string };

export function appendUserTurn(
  messages: readonly ChatMessage[],
  content: string,
  attachments?: ChatMessage["attachments"],
): ChatMessage[] {
  const message: ChatMessage = {
    id: createChatMessageId(),
    role: "user",
    content,
  };
  if (attachments !== undefined) message.attachments = attachments;
  return [...messages, message];
}

export function regenerateTurnConversation(
  messages: readonly ChatMessage[],
  isCheckpoint: (message: ChatMessage) => boolean = isCompactionCheckpoint,
): ChatMessage[] | null {
  let end = messages.length;
  while (
    end > 0 &&
    messages[end - 1].role === "assistant" &&
    !isCheckpoint(messages[end - 1])
  )
    end -= 1;
  if (end === 0 || isCheckpoint(messages[end - 1])) return null;
  return messages.slice(0, end);
}

export function editResendConversation(
  messages: readonly ChatMessage[],
  index: number,
  content: string,
): ChatMessage[] | null {
  const text = content.trim();
  if (!text || index < 0 || index >= messages.length) return null;
  return appendUserTurn(
    messages.slice(0, index),
    text,
    messages[index].attachments,
  );
}

export function resolveTurnModel({
  selectedModel,
  session,
  settings,
  requireModel,
}: {
  selectedModel?: string;
  session?: { worker?: { model?: string | null } | null } | null;
  activeAgent?: { model?: string | null } | null;
  settings: { model: string };
  requireModel: () => string | null;
}): TurnModelResolution {
  const configuredModel = (
    session?.worker?.model || settings.model
  ).trim();
  const model = (selectedModel ?? configuredModel) || requireModel();
  return model
    ? { ok: true, model }
    : { ok: false, error: "No model selected." };
}

export function resolveTurnSetup({
  sessionId,
  selectedModel,
  sessions,
  settings,
  agents,
  activeTitle,
  requireModel,
  codexRuntimeModel,
  claudeRuntimeModel,
  opencodeRuntimeModel = () => null,
  piRuntimeModel = () => null,
  isCodexModel,
  isClaudeModel,
  isOpenCodeModel = () => false,
  isPiModel = () => false,
  accountRuntimeEnabled,
}: {
  sessionId: string;
  selectedModel?: string;
  sessions: Array<TurnSetupSession & { id: string }>;
  settings: TurnSetupSettings;
  agents: TurnSetupAgent[];
  activeTitle: string;
  requireModel: () => string | null;
  codexRuntimeModel: (model: string) => string | null;
  claudeRuntimeModel: (model: string) => string | null;
  opencodeRuntimeModel?: (model: string) => string | null;
  piRuntimeModel?: (model: string) => string | null;
  isCodexModel: (model: string) => boolean;
  isClaudeModel: (model: string) => boolean;
  isOpenCodeModel?: (model: string) => boolean;
  isPiModel?: (model: string) => boolean;
  accountRuntimeEnabled?: Readonly<AccountRuntimeEnablement>;
}): TurnSetupResult {
  const session = sessions.find((item) => item.id === sessionId);
  const activeAgent = settings.activeAgentId
    ? (agents.find((agent) => agent.id === settings.activeAgentId) ?? null)
    : null;
  const resolvedModel = resolveTurnModel({
    selectedModel,
    session,
    activeAgent,
    settings,
    requireModel,
  });
  if (resolvedModel.ok === false)
    return { ok: false, error: resolvedModel.error };
  const model = resolvedModel.model;
  const codexModel = codexRuntimeModel(model);
  const claudeModel = claudeRuntimeModel(model);
  const opencodeModel = opencodeRuntimeModel(model);
  const piModel = piRuntimeModel(model);
  const runtimeError = accountRuntimeSelectionError({
    model,
    codexModel,
    claudeModel,
    opencodeModel,
    piModel,
    isCodexModel,
    isClaudeModel,
    isOpenCodeModel,
    isPiModel,
    accountRuntimeEnabled,
  });
  if (runtimeError) return { ok: false, error: runtimeError };
  return {
    ok: true,
    session,
    settings,
    activeAgent,
    model,
    title: session?.title ?? activeTitle,
    codexModel,
    claudeModel,
    opencodeModel,
    piModel,
  };
}

export function accountRuntimeSelectionError({
  model,
  codexModel,
  claudeModel,
  opencodeModel,
  piModel,
  isCodexModel,
  isClaudeModel,
  isOpenCodeModel = () => false,
  isPiModel = () => false,
  accountRuntimeEnabled,
}: {
  model: string;
  codexModel?: string | null;
  claudeModel?: string | null;
  opencodeModel?: string | null;
  piModel?: string | null;
  isCodexModel: (model: string) => boolean;
  isClaudeModel: (model: string) => boolean;
  isOpenCodeModel?: (model: string) => boolean;
  isPiModel?: (model: string) => boolean;
  accountRuntimeEnabled?: Readonly<AccountRuntimeEnablement>;
}): string | null {
  if (isCodexModel(model) && accountRuntimeEnabled?.codex === false)
    return "Codex is disabled in Providers.";
  if (isClaudeModel(model) && accountRuntimeEnabled?.claude === false)
    return "Claude CLI is disabled in Providers.";
  if (isOpenCodeModel(model) && accountRuntimeEnabled?.opencode === false)
    return "OpenCode is disabled in Providers.";
  if (isPiModel(model) && accountRuntimeEnabled?.pi === false)
    return "Pi is disabled in Providers.";
  if (isCodexModel(model) && !codexModel)
    return "Choose a concrete Codex model.";
  if (isClaudeModel(model) && !claudeModel)
    return "Choose a concrete Claude CLI model.";
  if (isOpenCodeModel(model) && !opencodeModel)
    return "Choose a concrete OpenCode model.";
  if (isPiModel(model) && !piModel) return "Choose a concrete Pi model.";
  return null;
}
