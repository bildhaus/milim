import {
  lazy,
  Suspense,
  useCallback,
  useDeferredValue,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent,
  type ReactNode,
  type SetStateAction,
} from "react";
import { useAgents } from "../agents/store";
import {
  inTauri,
  artifactFileStatus,
  applyWorkerDiff,
  claudeRuntimeModel,
  completeChat,
  completeChatWithMetrics,
  requestComposerCompletion,
  codexRuntimeModel,
  inferAttachmentMime,
  isAmbiguousControlFailure,
  createControlCommandId,
  getControlBootstrap,
  getControlEffectiveRunPreview,
  getControlTimeline,
  getClaudeStatus,
  getOpenCodeStatus,
  getPiStatus,
  getCodexAccount,
  getWorkspaceGitStatus,
  getWorkerRun,
  getWorkerDiff,
  isClaudeModel,
  accountRuntimeKind,
  isCliPathWarningMessage,
  isCodexModel,
  isOpenCodeModel,
  isPiModel,
  listWorkspaceFiles,
  listCustomSlashCommands,
  expandCustomSlashCommand,
  listModelsDetailed,
  listProviders,
  listTools,
  listWorkerRuns,
  openArtifactLocation,
  openDiagnosticsFolder,
  openExternalUrl,
  pickAttachmentFiles,
  previewArtifactFile,
  readWorkspaceAttachmentFile,
  resolveToolApproval,
  retryWorkerTask,
  deleteWorkerRun,
  runWorkspaceGitAction,
  saveArtifactFile,
  sendControlCommand,
  sendControlCommandWithRetry,
  searchGraphMemory,
  selectSkills,
  setComputerUse,
  setPrivacyMode,
  setWorkspace,
  startWorkerRun,
  stopChildThread,
  stopWorkerRun,
  stopWorker,
  streamControlEvents,
  streamAgentRun,
  streamChat,
  streamChildThreadEvents,
  streamWorkerRunEvents,
  streamHarnessRun,
  streamCodexDeviceLogin,
  opencodeRuntimeModel,
  piRuntimeModel,
  wireMessageContent,
  type AgentEvent,
  type AgentToolContext,
  type AccountNativeWorkerLifecycle,
  type ArtifactFileStatus,
  type ArtifactOpenTarget,
  type ArtifactWritePreview,
  type ChatArtifact,
  type ChatAttachment,
  type CustomSlashCommand,
  type ChatApprovalRequest,
  type ChatMessage,
  type UserDecisionResponseV1,
  type ChatStreamPart,
  type ControlPendingInputV1,
  type ControlQueuedTurnV1,
  type ControlTimelineItemV1,
  type ThreadLinkV1,
  type ChildThreadInfo,
  type DelegationPolicy,
  type CodexLoginEvent,
  type HarnessEvent,
  type MediaGenerationResult,
  type MemoryNotice,
  type ModelInfo,
  type PreviewAppFile,
  type PreviewAppStatus,
  type PreviewAppStartOptions,
  type ReviewComment,
  type ReasoningEffort,
  type RunTrace,
  type SavedArtifactFile,
  type TokenUsage,
  type WorkspaceFileSuggestion,
  type WorkspaceCheckpoint,
  type WorkspaceGitActionResult,
  type WorkspaceGitStatus,
  type Worker,
  type WorkerRunRecord,
} from "../api";
import { loadSessionMessagePage } from "../persistence/userStateStorage.js";
import {
  DEFAULT_THREAD_SETTINGS,
  getSessionComposerDraft,
  getSessionComposerState,
  updateSessionComposerState,
  useSessionComposerState,
  inspectorStateForSession,
  normalizeVirtualFilePath,
  sessionVirtualProjectFiles,
  useSessions,
  type QueuedMessage,
  type Session,
  type SessionBrowserSession,
  type SessionBrowserTab,
  type SessionPreviewRuntime,
  type SessionVirtualFile,
  type HotSwapAction,
  type NativeSessionMode,
  type ThreadSettingsPatch,
} from "../sessions/store";
import { consumeComposerDraft } from "../lib/composerDraft";
import { runWorkflow } from "../lib/workflows";
import { branchBoundary, branchCanonicalSession, canonicalMessageIndex, completeSessionForExport } from "../lib/threadHistory";
import {
  artifactPreviewAutoOpenKey,
  extractLivePreviewArtifactFromContent,
  extractLocalhostUrlFromRunTrace,
  hasPreviewPackageJson,
  isPreviewableArtifact,
  normalizeArtifactBrowserUrl,
  previewRuntimeBrowserUrl,
  previewRuntimeFiles,
} from "../lib/artifacts";
import {
  artifactOccurrenceKey,
  artifactRevisionChoiceByOccurrence,
  artifactRevisionGroups,
  type ArtifactRevision,
  type ArtifactRevisionGroup,
} from "../lib/artifactRevisions";
import {
  appendWorkerRunSynthesisOnce,
  rememberWorkerThreadEvent,
  workerRunReadyForSynthesis,
  workerRunSynthesisId,
} from "../lib/workerRuns";
import {
  browserFileAttachment,
  MAX_DESKTOP_ATTACHMENTS,
} from "../lib/attachmentInput";
import {
  buildEmptyStarterStrip,
  type EmptyStarterStrip,
  type EmptyStarterSuggestionIcon,
} from "../lib/emptyStarterSuggestions";
import {
  composerActionLabel as composerActionText,
  composerNoticeAction,
  composerNoticeAutoDismissMs,
  composerNoticeIsDismissible,
  modelComposerBlocker,
  prioritizeComposerNotice,
  type ComposerBlocker,
  type ComposerBlockerAction,
} from "../lib/composerBlocker";
import {
  checkpointMessage,
  compactionSummaryOutputCap,
  compactionSummaryMessages,
  compactionSummaryReasoningEffort,
  estimateMessagesTokens,
  isCompactionCheckpoint,
  messagesForModelContext,
  modelContextBudget,
  splitCompactionTail,
  validateCompactionCheckpointSummary,
} from "../lib/contextCompaction";
import {
  GIT_STATUS_REFRESH_INTERVAL_MS,
  shouldRefreshGitStatus,
} from "../lib/gitRefresh";
import {
  accountProfileForModel,
  accountProfileRuntimeForModel,
  withAccountProfile,
} from "../lib/accountProfiles";
import {
  collectHarnessUtilityRun,
  utilityHarnessForModel,
  type UtilityHarness,
} from "../lib/harnessUtility";
import { reasoningEffortForThread, reasoningEffortOverridesWithSelection } from "../lib/reasoningEffort";
import { managedPreviewRuntimeForTurn, type ManagedPreviewRuntimeContext } from "../lib/managedPreviewRuntime";
import {
  generationOverridesWithSelection,
  generationSettingsForModel,
} from "../lib/generationSettings";
import {
  buildQuickSummary,
  type QuickSummarySectionId,
  type QuickSummarySource,
} from "../lib/quickSummary";
import {
  nextRecentThreadSwitcherIndex,
  recentThreadSwitcherItems,
  rememberRecentThread,
  type RecentThreadSwitcherItem,
} from "../lib/recentThreads";
import {
  AI_THREAD_TITLE_SYSTEM_PROMPT,
  isThreadNamingModel,
  sanitizeAiThreadTitle,
  shouldReplaceThreadTitle,
} from "../lib/threadTitles";
import {
  backgroundThreadNoticeMessage,
  threadNoticeRoute,
  unconfirmedSendMessage,
} from "../lib/threadNotices";
import {
  chatExportFilename,
  exportedSessionCandidate,
  markdownSessionCandidate,
  sessionExportPayload,
  sessionMarkdownExport,
  type ThreadExportFormat,
} from "../lib/threadExport";
import {
  DEFAULT_GOAL_SETTINGS,
  applyGoalDecision,
  goalConfigured,
  goalContinuationPrompt,
  goalDecisionMessages,
  normalizeGoalSettings,
  parseGoalDecision,
  type GoalDecision,
  type GoalSettings,
} from "../lib/goals";
import {
  followScrollTop,
  peekEnteringMessageIds,
  scrollTopForRestoredAnchor,
  scrollTopAfterLayoutChange,
  shouldFollowAfterScroll,
  transcriptMessageRenderId,
  transcriptSpacerHeight,
} from "../lib/scroll";
import {
  mergeModelListsForPicker,
  modelDisplayName,
  modelImageInputSupport,
  providerOwnsModel,
  reconcileStoredThreadModel,
} from "../lib/modelPicker";
import { assessHotSwap, type HotSwapAssessment } from "../lib/hotSwap";
import {
  approvalWaitDuration,
  combineCostSources,
  costSnapshotForAmount,
  estimateResponseCostUsd,
  responseMetricsForTurn,
  summarizeMilimUsage,
  summarizeThreadMetricsBreakdown,
} from "../lib/usageMetrics";
import { markPerfRender, markPerfStage } from "../lib/perf";
import {
  previewControlActivityFromDebugUrl,
  previewControlActivityFromStreamParts,
} from "../lib/previewActivity";
import {
  previewRuntimeFoldersEqual,
  previewRuntimeKeyForThread,
} from "../lib/previewRuntimeKeys";
import { listenForPreviewOpenUrl } from "../lib/previewWebview";
import { statusPart } from "../lib/turnEvents";
import { controlAttention, useControlAttention } from "../lib/attention";
import { userDecisionAnswer } from "../lib/userDecisions";
import {
  accountRuntimeNotReadyForTurn,
  appendUserTurn,
  editResendConversation,
  prepareTurnOutbound,
  regenerateTurnConversation,
  resolveTurnSetup,
  type AccountRuntimeReady,
  type PrepareTurnOutboundOptions,
} from "../lib/turnContext";
import {
  looksLikeMcpToolRequest,
  looksLikeMemoryWriteRequest,
  looksLikeScheduleRequest,
  prepareTurnPromptContext,
  resolveTurnToolApproval,
} from "../lib/turnPrompt";
import {
  CLAUDE_SESSION_RECOVERY_REQUIRED,
  accountRuntimeInputFromMessages,
  createAgentRunEventHandler,
  createTurnAssistantStarter,
  createTurnMetricsCapture,
  createTurnRunTraceState,
  finalizeTurnRuntime,
  handleTurnRuntimeError,
  isGoogleWorkspaceEditTool,
  runModelChatTurn,
  runSelectedAccountRuntimeTurn,
  runToolAgentTurn,
  utilityAccountRuntimeMilimContext,
} from "../lib/turnRuntime";
import {
  autoApprovableToolApprovals,
  dismissToolApproval,
  pendingToolApprovals,
  toolApprovalPrompts,
} from "../lib/toolApproval";
import {
  hasQueuedMessages,
} from "../lib/turnQueue";
import {
  claimTurnGeneration,
  releaseTurnGeneration,
  startTurnStream,
} from "../lib/turnStream";
import { checkpointWorkspaceBeforeTurn } from "../lib/turnWorkspace";
import {
  controlAttachments,
  controlQueuedMessage,
  canonicalNativeSessionAction,
  hostBusySessionIdsFromBootstrap,
  mailboxMessagesFromTimeline,
  mergeMailboxMessages,
  mergeModelChangeMessages,
  mergeControlRunMessages,
  modelChangeMessagesFromTimeline,
  pendingInputsAfterProjection,
  pendingSteerMessages,
  pollControlRun,
  projectControlRunMessages,
  shouldReconcileControlRunProjection,
  shouldQueueCanonicalFollowup,
} from "../lib/canonicalControl.js";
import { createChatMessageId } from "../lib/messageIds.js";
import {
  syncCanonicalAccountProfile,
  syncCanonicalExecutionSettings,
  syncCanonicalThreadAgent,
} from "../lib/canonicalThreadMutations.js";
import { flushDeferredUserStateWrites, writeUserStateKey } from "../persistence/userStateStorage";
import { useSettings } from "../settings/store";
import { WINDOW_ATTACH_FILES_EVENT } from "../lib/windowFileDrop";
import { shortcutLabel, shortcutMatchesEvent } from "../ui/shortcuts";
import { sendMilimNotification } from "../lib/nativeNotifications";
import { createInteractiveChat } from "../lib/newChatCoordinator";
import { requestWorkspaceEditorLeave } from "../lib/workspaceEditorGuard";
import { isLoopbackProviderEndpoint } from "../lib/providerEndpoint.js";
import { pendingAttentionKey, playInterfaceSound } from "../ui/sounds";
import { PANES } from "../lib/paneSizes";
import { useUiPreferences } from "../ui/store";
import { paneKeyboardStep, usePaneResize } from "../ui/usePaneResize";
import { useTheme } from "../theme/store";
import { confirmApp, promptApp } from "../ui/confirmation";
import { Composer } from "./Composer";
import { ComposerSurface } from "./ComposerSurface";
import { ControlBar, requestOpenModelPicker } from "./ControlBar";
import { buildCommandRegistry } from "../lib/commandRegistry";
import { managerIdFromEvent, OPEN_MANAGER_EVENT, requestOpenManager } from "../lib/managers";
import { AssistantMessage } from "./AssistantMessage";
import type { ModelPickerSelection } from "./ModelPicker";
import { GoalPanel, type GoalPanelDraft } from "./GoalPanel";
import {
  ArrowRight,
  ChevronDown,
  Code,
  Eye,
  FileText,
  GitBranch,
  Pencil,
  Refresh,
  Sidebar as PanelIcon,
  UserRound,
  X,
} from "./icons";
import { InlineMediaControls } from "./InlineMediaControls";
import { ToolApprovalPrompt } from "./ToolApprovalPrompt";
import { CommandPalette, type RuntimeCommand } from "./ChatSearchPopover";
import { useContextMenu } from "./ContextMenu";
import type { GitPanelDiffRequest, GitPanelView } from "./GitPanel";
import { PaneResizeHandle } from "./PaneResizeHandle";
import {
  turnReviewFromDiff,
  type TurnReviewState,
} from "./TurnChangesCard";
import { SheetDialog } from "./SheetDialog";
import { PanelErrorBoundary } from "./ErrorBoundary";
import { WorkspaceLauncherButton } from "./WorkspaceLauncher";
import { AutoRouteSheet, BatonTargetSheet, HotSwapPreflightSheet } from "./HotSwapDialogs";
import {
  MessageRow,
  WorkerRunEvent,
  type MessageRowActions,
} from "./ChatMessageRow";
import {
  QueuedMessageTray,
  type QueuedMessageTrayItem,
} from "./QueuedMessageTray";
import { MilimUsageRidgeline } from "./MilimUsageRidgeline";
import { useChatCatalogController } from "./chat/useChatCatalogController";
import {
  previewRuntimeText,
  previewStatusFromRuntime,
  previewStatusMatchesFolder,
  useChatInspectorController,
} from "./chat/useChatInspectorController";
import { useChatConversationController } from "./chat/useChatConversationController";
import { useChatMediaController } from "./chat/useChatMediaController";
import { useChatWorkerController } from "./chat/useChatWorkerController";
import { useApprovalAllowances } from "./chat/useApprovalAllowances";
import { useRetryCountdown } from "./chat/useRetryCountdown";
import { errorNotice, type ProviderErrorInfo } from "../lib/providerErrors.js";
import type { ProvidersTarget } from "../lib/providerConnections";
const TaskSheet = lazy(() => import("./TaskSheet"));
const CodeSearch = lazy(() => import("./CodeSearch"));

const WorkflowSheet = lazy(() => import("./WorkflowSheet"));
const ModelComparison = lazy(() => import("./ModelComparison"));
const ProvidersManager = lazy(() =>
  import("./ProvidersManager").then((mod) => ({
    default: mod.ProvidersManager,
  })),
);
const McpManager = lazy(() =>
  import("./McpManager").then((mod) => ({ default: mod.McpManager })),
);
const MemoryManager = lazy(() =>
  import("./MemoryManager").then((mod) => ({ default: mod.MemoryManager })),
);
const GitWorkspacePanel = lazy(() =>
  Promise.all([import("../inspector.css"), import("./GitPanel")]).then(
    ([, mod]) => ({ default: mod.GitWorkspacePanel }),
  ),
);
const PreviewPanel = lazy(() =>
  Promise.all([import("../inspector.css"), import("./PreviewPanel")]).then(
    ([, mod]) => ({ default: mod.PreviewPanel }),
  ),
);
const QuickSummaryPanel = lazy(() =>
  Promise.all([import("../inspector.css"), import("./QuickSummaryPanel")]).then(
    ([, mod]) => ({ default: mod.QuickSummaryPanel }),
  ),
);
const WorkersInspector = lazy(() =>
  Promise.all([import("../inspector.css"), import("./WorkersInspector")]).then(
    ([, mod]) => ({ default: mod.WorkersInspector }),
  ),
);
const WorkersSummary = lazy(() =>
  Promise.all([import("../inspector.css"), import("./WorkersInspector")]).then(
    ([, mod]) => ({ default: mod.WorkersSummary }),
  ),
);
const MAX_MOUNTED_MESSAGE_ROWS = 200;
const MESSAGE_WINDOW_SHIFT = 100;
const DEFAULT_MESSAGE_ROW_HEIGHT = 180;
const MESSAGE_ROW_GAP = 12;
const EMPTY: ChatMessage[] = [];
const EMPTY_QUEUE: QueuedMessage[] = [];

function moveItemById<T extends { id: string }>(
  items: T[],
  id: string,
  targetId: string,
  position: "before" | "after",
): T[] {
  const sourceIndex = items.findIndex((item) => item.id === id);
  if (sourceIndex < 0 || id === targetId) return items;
  const next = [...items];
  const [source] = next.splice(sourceIndex, 1);
  const targetIndex = next.findIndex((item) => item.id === targetId);
  if (targetIndex < 0) return items;
  next.splice(targetIndex + (position === "after" ? 1 : 0), 0, source);
  return next;
}
const EMPTY_CONTEXT_SECTION_IDS: QuickSummarySectionId[] = [];
const NON_EMPTY_USAGE_MESSAGES: ChatMessage[] = [{ role: "user", content: "" }];
const PREVIEW_PANEL_MIN_WIDTH = PANES.inspector.min;
const DEFAULT_PREVIEW_PANEL_WIDTH = PANES.inspector.default ?? PREVIEW_PANEL_MIN_WIDTH;
const RECENT_THREAD_SWITCHER_CLOSE_MS = 1600;
const EVENT_STREAM_RECONNECT_MAX_MS = 5_000;
const previewArtifactCache = new WeakMap<ChatMessage, ChatArtifact[] | null>();

type CanonicalAccountRuntimeKind = "codex" | "claude" | "opencode" | "pi";

function setCanonicalNativeSession(
  sessionId: string,
  adapter: CanonicalAccountRuntimeKind,
  nativeSessionId: string,
  lastSyncedMessageId?: string,
) {
  const id = nativeSessionId.trim();
  if (!id) return;
  const store = useSessions.getState();
  const current = store.sessions.find((session) => session.id === sessionId)?.accountRuntime;
  const existing = adapter === "codex"
    ? current?.codexThreadId
    : adapter === "claude"
      ? current?.claudeSessionId
      : adapter === "opencode"
        ? current?.opencodeSessionId
        : current?.piSessionId;
  const existingCursor = adapter === "codex"
    ? current?.codexLastSyncedMessageId
    : adapter === "claude"
      ? current?.claudeLastSyncedMessageId
      : adapter === "opencode"
        ? current?.opencodeLastSyncedMessageId
        : current?.piLastSyncedMessageId;
  if (existing === id && (!lastSyncedMessageId || existingCursor === lastSyncedMessageId)) return;
  if (adapter === "codex") store.setAccountRuntime(sessionId, { codexThreadId: id, ...(lastSyncedMessageId ? { codexLastSyncedMessageId: lastSyncedMessageId } : {}) });
  else if (adapter === "claude") store.setAccountRuntime(sessionId, { claudeSessionId: id, ...(lastSyncedMessageId ? { claudeLastSyncedMessageId: lastSyncedMessageId } : {}) });
  else if (adapter === "opencode") store.setAccountRuntime(sessionId, { opencodeSessionId: id, ...(lastSyncedMessageId ? { opencodeLastSyncedMessageId: lastSyncedMessageId } : {}) });
  else store.setAccountRuntime(sessionId, { piSessionId: id, ...(lastSyncedMessageId ? { piLastSyncedMessageId: lastSyncedMessageId } : {}) });
}

function syncCanonicalNativeSession(
  sessionId: string,
  adapter: string,
  runId: string,
  items: readonly ControlTimelineItemV1[],
) {
  if (adapter !== "codex" && adapter !== "claude" && adapter !== "opencode" && adapter !== "pi") return;
  const action = canonicalNativeSessionAction(items, runId);
  if (!action) return;
  if (action.kind === "clear") {
    const store = useSessions.getState();
    const current = store.sessions.find((session) => session.id === sessionId)?.accountRuntime;
    const currentId = adapter === "codex"
      ? current?.codexThreadId
      : adapter === "claude"
        ? current?.claudeSessionId
        : adapter === "opencode"
          ? current?.opencodeSessionId
          : current?.piSessionId;
    if (!action.expectedSessionId || currentId === action.expectedSessionId) {
      store.clearAccountRuntimeKind(sessionId, adapter);
    }
    return;
  }
  setCanonicalNativeSession(
    sessionId,
    adapter,
    action.nativeSessionId,
    action.lastSyncedMessageId,
  );
}

type TranscriptScrollAnchor = {
  threadId: string;
  rowId: string;
  offset: number;
};

function waitForEventReconnect(
  signal: AbortSignal,
  attempt: number,
): Promise<void> {
  if (signal.aborted) return Promise.resolve();
  return new Promise((resolve) => {
    const done = () => {
      window.clearTimeout(timer);
      signal.removeEventListener("abort", done);
      resolve();
    };
    const timer = window.setTimeout(
      done,
      Math.min(500 * 2 ** attempt, EVENT_STREAM_RECONNECT_MAX_MS),
    );
    signal.addEventListener("abort", done, { once: true });
  });
}

function documentVisible(): boolean {
  return typeof document === "undefined" || document.visibilityState === "visible";
}

type CompactionSummaryResult = {
  content: string;
  usage?: TokenUsage;
  costUsd?: number;
  costSource?: "provider" | "estimate";
  finishReason?: string;
};

const UTILITY_HARNESS_PROVIDER_LABELS: Record<UtilityHarness["id"], string> = {
  codex: "Codex",
  claude: "Local Claude CLI",
  opencode: "Local OpenCode CLI",
  pi: "Local Pi CLI",
};

/**
 * `messages` without its last entry, keeping the previous array reference
 * while every prefix message is unchanged. Store updates preserve untouched
 * message objects, so this stays stable across stream flushes of the tail.
 */
function useSettledMessagePrefix(messages: ChatMessage[]): ChatMessage[] {
  const settledRef = useRef<ChatMessage[]>(EMPTY);
  const previous = settledRef.current;
  const length = Math.max(0, messages.length - 1);
  let unchanged = previous.length === length;
  for (let index = 0; unchanged && index < length; index += 1) {
    unchanged = previous[index] === messages[index];
  }
  if (!unchanged) settledRef.current = messages.slice(0, length);
  return settledRef.current;
}

/** Whether a message holds anything the approval and attention scans read. */
function messageHasApprovalActivity(message: ChatMessage | undefined): boolean {
  if (!message) return false;
  if (message.approval) return true;
  if (message.run?.steps.some((step) => step.approval)) return true;
  return (message.streamParts ?? []).some(
    (part) =>
      part.kind === "event" && Boolean(part.approvalId || part.approvalStatus),
  );
}

function mergeTokenUsage(
  left?: TokenUsage,
  right?: TokenUsage,
): TokenUsage | undefined {
  if (!left) return right;
  if (!right) return left;
  return {
    prompt_tokens: left.prompt_tokens + right.prompt_tokens,
    completion_tokens: left.completion_tokens + right.completion_tokens,
    total_tokens: left.total_tokens + right.total_tokens,
  };
}

function workerRunSynthesisMessage(record: WorkerRunRecord): ChatMessage {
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

function nativeWorkerRunRecord(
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

const CHAT_MAIN_MIN_WIDTH = 420;
const PREVIEW_RESIZE_HANDLE_WIDTH = 8;
// The Context card is resizable; stacking and coexistence use its minimum, and
// a wider saved width is clamped to the space left beside the transcript.
const CONTEXT_PANEL_MIN_WIDTH = PANES.context.min;
const INSPECTOR_STACK_THRESHOLD =
  PREVIEW_PANEL_MIN_WIDTH + CHAT_MAIN_MIN_WIDTH + PREVIEW_RESIZE_HANDLE_WIDTH;
const CONTEXT_STACK_THRESHOLD = CONTEXT_PANEL_MIN_WIDTH + CHAT_MAIN_MIN_WIDTH;
const CONCURRENT_PANEL_THRESHOLD = INSPECTOR_STACK_THRESHOLD + CONTEXT_PANEL_MIN_WIDTH;
const PREVIEW_PANEL_STAGE_OVERSHOOT = 32;
const PREVIEW_PANEL_ANIMATION_MS = 180;
const COLLAPSED_SIDEBAR_WIDTH = 48;
const HOT_SWAP_CONTINUE_PROMPT =
  "Continue from the current workspace and thread state. Inspect what is already complete, then finish the active task.";
const HOT_SWAP_REVIEW_PROMPT =
  "Review the previous model's response and the current workspace changes for correctness, regressions, and missing verification. Do not edit files. Report each finding as a separate numbered item with its file and line. If there are no findings, say so.";

type BatonRequest = {
  action: Exclude<HotSwapAction, "switch">;
  messageIndex: number;
};

type HotSwapPreflightRequest = {
  action: HotSwapAction;
  messageIndex?: number;
  target: ModelInfo;
  assessment: HotSwapAssessment;
  fixDraft?: string;
};
const APP_SESSION_ID = crypto.randomUUID();

function attachmentId(): string {
  return crypto.randomUUID();
}

function previewArtifactsForMessage(
  message: ChatMessage,
): ChatArtifact[] | undefined {
  const cached = previewArtifactCache.get(message);
  if (cached !== undefined) return cached ?? undefined;
  if (isCompactionCheckpoint(message)) return undefined;
  if (message.role !== "assistant") return undefined;
  const completed = message.artifacts ?? [];
  if (completed.length) return completed;
  if (!message.content) {
    previewArtifactCache.set(message, null);
    return undefined;
  }
  const live = extractLivePreviewArtifactFromContent(message.content);
  const artifacts = live ? [live] : null;
  previewArtifactCache.set(message, artifacts);
  return artifacts ?? undefined;
}

function preferredPreviewArtifact(
  artifacts?: readonly ChatArtifact[],
): ChatArtifact | null {
  const previewable = artifacts?.filter(isPreviewableArtifact) ?? [];
  if (!previewable.length) return null;
  return previewable
    .slice()
    .sort((a, b) => previewArtifactRank(a) - previewArtifactRank(b))[0];
}

function previewArtifactRank(artifact: ChatArtifact): number {
  const name =
    (artifact.filename ?? artifact.title).split(/[\\/]/).pop()?.toLowerCase() ??
    "";
  const source = (artifact.language || extensionOf(name)).toLowerCase();
  if (name === "index.html" || name === "index.htm") return 0;
  if (source === "html" || source === "htm") return 1;
  if (
    source === "js" ||
    source === "jsx" ||
    source === "mjs" ||
    source === "ts" ||
    source === "tsx"
  )
    return 2;
  if (source === "md" || source === "markdown") return 3;
  return 4;
}

function previewAutoOpenKey(
  messageIndex: number,
  message: ChatMessage,
  artifact: ChatArtifact,
): string {
  return `${messageIndex}\0${message.run?.startedAt ?? ""}\0${artifactPreviewAutoOpenKey(artifact)}`;
}

function localhostPreviewArtifact(url: string): ChatArtifact {
  return {
    id: `localhost-preview-${url.replace(/[^a-z0-9]+/gi, "-")}`,
    kind: "text",
    title: url,
    mime: "text/uri-list",
    content: url,
    size: url.length,
    language: "url",
    disposition: "preview",
  };
}

function blankBrowserArtifact(): ChatArtifact {
  return {
    id: "artifact-browser",
    kind: "text",
    title: "Browser",
    mime: "text/uri-list",
    content: "",
    size: 0,
    language: "url",
    disposition: "preview",
  };
}

function blankBrowserPreviewSelection(): PreviewSelection {
  const artifact = blankBrowserArtifact();
  return { artifact, artifacts: [artifact], previewDeferred: false };
}

function blankWorkspaceReviewSelection(): PreviewSelection {
  const artifact: ChatArtifact = {
    id: "workspace-review",
    kind: "text",
    title: "Workspace",
    mime: "text/plain",
    content: "Select a workspace file above to review it.",
    size: 0,
    language: "txt",
    disposition: "inline",
  };
  return { artifact, artifacts: [artifact], previewDeferred: false };
}

function emptyBrowserSession(): InspectorBrowserSession {
  const tab = emptyBrowserTab();
  return {
    profileId: `session-${Math.random().toString(36).slice(2)}`,
    tabs: [tab],
    activeTabId: tab.id,
  };
}

function appBrowserSessionAtUrl(
  current: InspectorBrowserSession | undefined,
  url: string,
): InspectorBrowserSession {
  if (!current) {
    const tab = emptyBrowserTab(url);
    return {
      profileId: `app-${Math.random().toString(36).slice(2)}`,
      tabs: [tab],
      activeTabId: tab.id,
    };
  }
  const activeTab =
    current.tabs.find((tab) => tab.id === current.activeTabId) ??
    current.tabs[0];
  if (!activeTab) {
    const tab = emptyBrowserTab(url);
    return { ...current, tabs: [tab], activeTabId: tab.id };
  }
  if (activeTab.url === url) return current;
  const history = activeTab.history.slice(0, activeTab.historyIndex + 1);
  if (history[history.length - 1] !== url) history.push(url);
  return {
    ...current,
    tabs: current.tabs.map((tab) =>
      tab.id === activeTab.id
        ? {
            ...tab,
            url,
            input: url,
            history,
            historyIndex: history.length - 1,
            title: undefined,
            faviconUrl: undefined,
          }
        : tab,
    ),
    activeTabId: activeTab.id,
  };
}

function emptyBrowserTab(url: string | null = null): InspectorBrowserTab {
  return {
    id: `tab-${Math.random().toString(36).slice(2)}`,
    url,
    input: url ?? "",
    history: url ? [url] : [],
    historyIndex: url ? 0 : -1,
  };
}

function browserPreviewSelection(
  session: InspectorBrowserSession,
): PreviewSelection {
  const tab = session.tabs.find((item) => item.id === session.activeTabId) ?? session.tabs[0];
  if (!tab?.url) return blankBrowserPreviewSelection();
  const artifact: ChatArtifact = {
    ...blankBrowserArtifact(),
    title: tab.url,
    content: tab.url,
    size: tab.url.length,
  };
  return { artifact, artifacts: [artifact], previewDeferred: false };
}

function previewIdleStatus(
  threadId: string,
  folder: string,
): PreviewAppStatus {
  const cwd = previewRuntimeText(folder) ?? "";
  return {
    thread_id: threadId,
    kind: "app",
    status: "idle",
    cwd,
    url: null,
    pid: null,
    command: null,
    message: null,
    active: false,
    ready: false,
    managed: !cwd,
    run_id: null,
    updated_at: Date.now(),
    error: null,
    preflight: null,
    logs: [],
  };
}

function mergePreviewAppFiles(
  base: readonly PreviewAppFile[],
  updates: readonly PreviewAppFile[],
): PreviewAppFile[] {
  const files = new Map<string, PreviewAppFile>();
  for (const file of [...base, ...updates]) {
    const path = normalizeVirtualFilePath(file.path);
    if (path) files.set(path, { path, content: file.content });
  }
  return [...files.values()].sort((left, right) =>
    left.path.localeCompare(right.path),
  );
}

function virtualArtifactPreview(
  path: string,
  content: string,
  existing?: SessionVirtualFile,
): ArtifactWritePreview {
  const oldContent = existing?.content ?? null;
  const changed = oldContent !== content;
  return {
    path,
    exists: Boolean(existing),
    changed,
    old_content: oldContent,
    new_content: content,
    old_bytes: existing?.bytes ?? null,
    new_bytes: textBytes(content),
    diff: changed ? simpleDiff(oldContent, content) : "",
    truncated: false,
  };
}

function simpleDiff(oldContent: string | null, newContent: string): string {
  const oldLines =
    oldContent == null
      ? []
      : oldContent.split(/\r?\n/).map((line) => `-${line}`);
  const newLines = newContent.split(/\r?\n/).map((line) => `+${line}`);
  return [...oldLines, ...newLines].join("\n");
}

function textBytes(content: string): number {
  return new TextEncoder().encode(content).byteLength;
}

function virtualChatArtifact(file: SessionVirtualFile): ChatArtifact {
  const language = extensionOf(file.path);
  return {
    id: `virtual-${file.path}-${file.version}`,
    kind: language === "json" ? "json" : language === "csv" ? "csv" : "code",
    title: file.path,
    filename: file.path,
    mime: mimeForVirtualFile(file.path),
    content: file.content,
    size: file.bytes,
    language,
    disposition: "file",
  };
}

function mimeForVirtualFile(path: string): string {
  const ext = extensionOf(path);
  if (ext === "json") return "application/json";
  if (ext === "csv") return "text/csv";
  if (ext === "md" || ext === "markdown") return "text/markdown";
  if (ext === "html" || ext === "htm") return "text/html";
  if (ext === "css") return "text/css";
  if (["js", "mjs", "jsx", "ts", "tsx"].includes(ext)) return "text/javascript";
  return "text/plain";
}

function previewSelectionFromRuntime(
  runtime?: SessionPreviewRuntime,
): PreviewSelection | null {
  const url = previewRuntimeBrowserUrl(runtime);
  if (!url) return null;
  const artifact = localhostPreviewArtifact(url);
  return { artifact, artifacts: [artifact], previewDeferred: false };
}

function managedPreviewRuntimeForSession(
  state: Pick<ReturnType<typeof useSessions.getState>, "sessions" | "previewRuntimesByKey">,
  sessionId: string,
): ManagedPreviewRuntimeContext | null {
  const session = state.sessions.find((item) => item.id === sessionId);
  const folder = session?.settings?.folder ?? "";
  const runtime = folder.trim()
    ? state.previewRuntimesByKey[previewRuntimeKeyForThread(sessionId, folder)]
    : session?.previewRuntime;
  return managedPreviewRuntimeForTurn(runtime);
}

function extensionOf(filename: string): string {
  const dot = filename.lastIndexOf(".");
  return dot >= 0 ? filename.slice(dot + 1).toLowerCase() : "";
}

function maxPreviewPanelWidth(
  chatBodyWidth?: number,
  reservedWidth = 0,
  overlay = false,
): number {
  const availableWidth =
    chatBodyWidth ??
    (typeof window === "undefined" ? undefined : window.innerWidth);
  if (availableWidth === undefined) return DEFAULT_PREVIEW_PANEL_WIDTH;
  return Math.max(
    PREVIEW_PANEL_MIN_WIDTH,
    availableWidth -
      (overlay ? PREVIEW_RESIZE_HANDLE_WIDTH : reservedWidth + CHAT_MAIN_MIN_WIDTH + PREVIEW_RESIZE_HANDLE_WIDTH),
  );
}

function maxContextPanelWidth(chatBodyWidth: number, inspectorDocked: boolean): number {
  return (
    chatBodyWidth -
    CHAT_MAIN_MIN_WIDTH -
    (inspectorDocked ? PREVIEW_PANEL_MIN_WIDTH + PREVIEW_RESIZE_HANDLE_WIDTH : 0)
  );
}

function clampPreviewPanelWidth(
  width: number,
  chatBodyWidth?: number,
  reservedWidth = 0,
  overlay = false,
): number {
  return Math.round(
    Math.min(
      Math.max(width, PREVIEW_PANEL_MIN_WIDTH),
      maxPreviewPanelWidth(chatBodyWidth, reservedWidth, overlay),
    ),
  );
}

function prefersReducedMotion(): boolean {
  return (
    typeof window !== "undefined" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches
  );
}

function emptyStarterIcon(icon: EmptyStarterSuggestionIcon): ReactNode {
  switch (icon) {
    case "arrow":
      return <ArrowRight size={13} />;
    case "git":
      return <GitBranch size={13} />;
    case "pencil":
      return <Pencil size={13} />;
    case "refresh":
      return <Refresh size={13} />;
    default:
      return <Code size={13} />;
  }
}

function EmptyStarterActions({
  strip,
  onSelect,
}: {
  strip: EmptyStarterStrip;
  onSelect: (id: string, prompt: string) => void;
}) {
  return (
    <section
      className={`empty-starter-strip${strip.context ? " has-context" : ""}${strip.loading ? " loading" : ""}`}
      data-testid="empty-starter-strip"
    >
      {strip.context && (
        <div
          className="empty-starter-context"
          data-testid="empty-starter-context"
          title={strip.context}
        >
          <span className="empty-starter-context-icon" aria-hidden="true">
            <GitBranch size={12} />
          </span>
          <span>{strip.context}</span>
        </div>
      )}
      <div
        className="empty-starter-actions"
        aria-label={strip.loading ? undefined : "Starter prompts"}
        aria-hidden={strip.loading || undefined}
      >
        {strip.loading
          ? [0, 1, 2].map((index) => (
              <span className="empty-starter-placeholder" key={index} />
            ))
          : strip.suggestions.map((suggestion) => (
              <button
                type="button"
                className="empty-starter-action"
                data-testid="empty-starter-action"
                key={suggestion.id}
                title={`${suggestion.label}: ${suggestion.detail}`}
                onClick={() => onSelect(suggestion.id, suggestion.prompt)}
              >
                <span className="empty-starter-icon" aria-hidden="true">
                  {emptyStarterIcon(suggestion.icon)}
                </span>
                <span className="empty-starter-copy">
                  <span className="empty-starter-label">
                    {suggestion.label}
                  </span>
                  <span className="empty-starter-detail">
                    {suggestion.detail}
                  </span>
                </span>
              </button>
            ))}
      </div>
    </section>
  );
}

type ChatNotice = {
  message: string;
  tone: "info" | "warning" | "error";
  /** Raw failure text shown under "Technical details". */
  detail?: string;
  providerError?: ProviderErrorInfo;
  retryAfterSecs?: number;
  /** Safety checkpoint taken by a restore; the notice offers to undo it. */
  undoCheckpoint?: WorkspaceCheckpoint;
};

type RunTurnResult = {
  status: "done" | "aborted" | "error" | "skipped";
  messages: ChatMessage[];
  error?: string;
};

type RunTurnOptions = {
  goal?: GoalSettings;
  toolApprovalGrant?: boolean;
  claudeSessionRecoveryGrant?: boolean;
  delegationPolicyOverride?: DelegationPolicy;
  canonicalAction?: "send" | "regenerate";
  legacyRuntime?: boolean;
};

type CanonicalModelWrite = {
  signature: string;
  promise: Promise<void>;
};

type ToolApprovalScope = ChatApprovalRequest["scope"];

function toolApprovalMessage(
  scope: ToolApprovalScope,
  model: string,
  detail?: string,
): ChatMessage {
  const kind =
    scope === "claude_session_recovery" ? "claude_session_recovery" : "tool";
  return {
    role: "assistant",
    content: "",
    approval: {
      kind,
      scope,
      status: "pending",
      requestedAt: Date.now(),
      model: model.trim() || undefined,
      detail,
    },
  };
}

function resolveApprovalMessage(
  message: ChatMessage,
  status: "approved" | "denied",
): ChatMessage {
  if (!message.approval) return message;
  return {
    ...message,
    approval: {
      ...message.approval,
      status,
      resolvedAt: Date.now(),
    },
  };
}

type PreviewSelection = {
  artifact: ChatArtifact;
  artifacts: ChatArtifact[];
  revision?: ArtifactRevision;
  revisionGroup?: ArtifactRevisionGroup;
  previewDeferred?: boolean;
  autoOpenKey?: string;
};

type InspectorPreviewSource = "artifact" | "app" | "url";

type InspectorBrowserTab = SessionBrowserTab;
type InspectorBrowserSession = SessionBrowserSession;

type ChatSessionSummary = {
  id: string;
  title: string;
  messages: ChatMessage[];
  settings?: {
    folder?: string;
    model?: string;
    sandbox?: boolean;
    computerUse?: boolean;
    privacy?: string;
  };
  model?: string | null;
  parentId?: string;
  updatedAt: number;
  archivedAt?: number;
  retryWorkspace?: { originalFolder: string };
};

type RecentThreadSwitcherState = {
  items: RecentThreadSwitcherItem[];
  activeIndex: number;
};

function RecentThreadSwitcherOverlay({
  state,
  onSelect,
}: {
  state: RecentThreadSwitcherState;
  onSelect: (id: string) => void;
}) {
  return (
    <div className="recent-thread-switcher" data-native-preview-blocker="true" aria-live="polite">
      <div
        className="recent-thread-switcher-popover"
        role="listbox"
        aria-label="Recently viewed threads"
      >
        <div className="recent-thread-switcher-title">Recently viewed</div>
        <div className="recent-thread-switcher-list">
          {state.items.map((item, index) => {
            const active = index === state.activeIndex;
            return (
              <button
                key={item.id}
                type="button"
                role="option"
                aria-selected={active}
                className={"recent-thread-switcher-row" + (active ? " active" : "")}
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => onSelect(item.id)}
              >
                <span className="recent-thread-switcher-row-title">
                  {item.title}
                </span>
                {item.metadata && (
                  <span className="recent-thread-switcher-row-meta">
                    {item.metadata}
                  </span>
                )}
              </button>
            );
          })}
        </div>
      </div>
    </div>
  );
}

function usageDateKey(value: number): string {
  const date = new Date(value);
  return Number.isFinite(date.getTime())
    ? `${date.getFullYear()}-${date.getMonth()}-${date.getDate()}`
    : "";
}

function sameChatSessionSummary(
  session: Session,
  summary: ChatSessionSummary,
): boolean {
  return (
    session.id === summary.id &&
    session.title === summary.title &&
    Boolean(session.messages.length) === Boolean(summary.messages.length) &&
    session.settings?.folder === summary.settings?.folder &&
    session.settings?.model === summary.settings?.model &&
    session.settings?.sandbox === summary.settings?.sandbox &&
    session.settings?.computerUse === summary.settings?.computerUse &&
    session.settings?.privacy === summary.settings?.privacy &&
    (session.worker?.model || session.settings?.model || null) ===
      summary.model &&
    session.parentId === summary.parentId &&
    usageDateKey(session.updatedAt) === usageDateKey(summary.updatedAt) &&
    session.archivedAt === summary.archivedAt &&
    session.retryWorkspace?.originalFolder ===
      summary.retryWorkspace?.originalFolder
  );
}

function createChatSessionSummariesSelector() {
  let previous: ChatSessionSummary[] = [];
  return (
    state: ReturnType<typeof useSessions.getState>,
  ): ChatSessionSummary[] => {
    let changed = previous.length !== state.sessions.length;
    const next = state.sessions.map((session, index) => {
      const cached = previous[index];
      if (cached && sameChatSessionSummary(session, cached)) return cached;
      changed = true;
      return {
        id: session.id,
        title: session.title,
        messages: session.messages.length ? NON_EMPTY_USAGE_MESSAGES : EMPTY,
        settings: session.settings
          ? {
              folder: session.settings.folder,
              model: session.settings.model,
              sandbox: session.settings.sandbox,
              computerUse: session.settings.computerUse,
              privacy: session.settings.privacy,
            }
          : undefined,
        model: session.worker?.model || session.settings?.model || null,
        parentId: session.parentId,
        updatedAt: session.updatedAt,
        archivedAt: session.archivedAt,
        retryWorkspace: session.retryWorkspace
          ? { originalFolder: session.retryWorkspace.originalFolder }
          : undefined,
      };
    });
    if (!changed) return previous;
    previous = next;
    return next;
  };
}

function executePlanPrompt(plan: string): string {
  return [
    "Execute the approved implementation plan below.",
    "Apply the changes in the current workspace. Keep the implementation scoped to the plan unless the code proves a small adjustment is necessary.",
    "",
    "Approved plan:",
    plan,
  ].join("\n");
}

function codexImageMediaResult(
  ev: Extract<HarnessEvent, { type: "image_generated" }>,
  model: string,
): MediaGenerationResult {
  return {
    id: ev.id || attachmentId(),
    object: "media.generation",
    provider_id: "codex",
    provider: "Codex",
    provider_kind: "openai_compatible",
    kind: "image",
    model,
    status: ev.status || "completed",
    output: ev.revised_prompt ?? undefined,
    media: [{ url: ev.url, kind: "image", mime: "image/png" }],
    urls: { web: ev.url },
    privacy: { mode: "off", redacted: false, detections: 0, kinds: "" },
    raw: ev,
  };
}

function appendAssistantMediaResult(
  sessionId: string,
  result: MediaGenerationResult,
): void {
  const store = useSessions.getState();
  const session = store.sessions.find((item) => item.id === sessionId);
  if (!session) return;
  const messages = session.messages.slice();
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const message = messages[index];
    if (message.role !== "assistant") continue;
    const current = message.mediaResults ?? [];
    const mediaResults = current.some(
      (item) =>
        item.provider_id === result.provider_id && item.id === result.id,
    )
      ? current.map((item) =>
          item.provider_id === result.provider_id && item.id === result.id
            ? result
            : item,
        )
      : [...current, result];
    messages[index] = { ...message, mediaResults };
    store.setMessages(sessionId, messages, { autoTitle: false });
    return;
  }
}

function attachAssistantWorkspaceCheckpoint(
  sessionId: string,
  checkpoint: WorkspaceCheckpoint,
): void {
  const store = useSessions.getState();
  const session = store.sessions.find((item) => item.id === sessionId);
  if (!session) return;
  const messages = session.messages.slice();
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    if (messages[index].role !== "assistant") continue;
    messages[index] = { ...messages[index], workspaceCheckpoint: checkpoint };
    store.setMessages(sessionId, messages, { autoTitle: false });
    return;
  }
}

function compactText(value: string, max = 96): string {
  const text = value.trim().replace(/\s+/g, " ");
  return text.length > max ? text.slice(0, max - 1).trimEnd() + "..." : text;
}

export function ChatView({
  onManageAgents,
  onOpenSchedules,
  onOpenSettings,
  composerDraft,
  gitPanelRequest = null,
  mcpManagerRequest = 0,
  chatSearchRequest = 0,
  onComposerDraftConsumed,
  skillsRevision = 0,
}: {
  onManageAgents: () => void;
  onOpenSchedules: () => void;
  onOpenSettings: () => void;
  composerDraft?: { id: number; text: string } | null;
  gitPanelRequest?: {
    id: number;
    sessionId?: string;
    view: GitPanelView;
  } | null;
  mcpManagerRequest?: number;
  chatSearchRequest?: number;
  onComposerDraftConsumed?: (id: number) => void;
  skillsRevision?: number;
}) {
  markPerfRender("ChatView");
  useEffect(() => {
    requestAnimationFrame(() => markPerfStage("transcript_interactive"));
  }, []);
  const { openContextMenu } = useContextMenu();
  const messageRowActionsRef = useRef<MessageRowActions | null>(null);
  const activeId = useSessions((s) => s.activeId);
  const { text: input, attachments: pendingAttachments } = useSessionComposerState(activeId);
  const approvalAllowances = useApprovalAllowances(activeId);
  const [providersOpen, setProvidersOpen] = useState(false);
  const [providersTarget, setProvidersTarget] = useState<ProvidersTarget | undefined>();
  const [mcpOpen, setMcpOpen] = useState(false);
  const [memoryOpen, setMemoryOpen] = useState(false);
  const [memoryTarget, setMemoryTarget] = useState<MemoryNotice | null>(null);
  const [attachmentPreview, setAttachmentPreview] = useState<ChatAttachment | null>(null);
  const [editing, setEditing] = useState<number | null>(null);
  const [reviewCommentsBySession, setReviewCommentsBySession] = useState<Record<string, ReviewComment[]>>({});
  const [, setPreviewSelection] =
    useState<PreviewSelection | null>(null);
  const [workerActionBusy, setWorkerActionBusy] = useState(false);
  const [workerFocusRunId, setWorkerFocusRunId] = useState("");
  const [workerSettingsOpen, setWorkerSettingsOpen] = useState(false);
  const [previewPanelClosing, setPreviewPanelClosing] = useState(false);
  const [, setPreviewSource] =
    useState<InspectorPreviewSource>("url");
  const [chatBodyWidth, setChatBodyWidth] = useState(() =>
    typeof window === "undefined" ? INSPECTOR_STACK_THRESHOLD : window.innerWidth,
  );
  const [gitStatus, setGitStatus] = useState<WorkspaceGitStatus | null>(null);
  const [gitStatusLoading, setGitStatusLoading] = useState(false);
  const [gitPanelView, setGitPanelView] = useState<GitPanelView>("changes");
  const [turnReview, setTurnReview] = useState<TurnReviewState | null>(null);
  const [turnReviewRevision, setTurnReviewRevision] = useState(0);
  const [gitDiffRequest, setGitDiffRequest] = useState<
    (GitPanelDiffRequest & { sessionId: string; folder: string }) | null
  >(null);
  const gitDiffRequestIdRef = useRef(0);
  const [dismissedPreviewKey, setDismissedPreviewKey] = useState<string | null>(
    null,
  );
  const [chatNotice, setChatNotice] = useState<ChatNotice | null>(null);
  const [customSlashCommands, setCustomSlashCommands] = useState<CustomSlashCommand[]>([]);
  // Custom commands expand asynchronously; send with the latest render's state.
  const sendComposerTextRef = useRef(sendComposerText);
  useEffect(() => {
    sendComposerTextRef.current = sendComposerText;
  });
  const [modelPickerRequest, setModelPickerRequest] = useState(0);
  const retryInSecs = useRetryCountdown(chatNotice?.retryAfterSecs, chatNotice);
  const [goalPanelOpen, setGoalPanelOpen] = useState(false);
  const [goalPrefill, setGoalPrefill] = useState<string | null>(null);
  const [goalComposerSessions, setGoalComposerSessions] = useState<
    Record<string, boolean>
  >({});
  const [taskDraft, setTaskDraft] = useState<{ thread: string; text: string } | null>(null);
  useEffect(() => {
    const open = () => setTaskDraft({ thread: activeId, text: "" });
    window.addEventListener("milim:tasks", open);
    return () => window.removeEventListener("milim:tasks", open);
  }, [activeId]);
  const [codeSearchId, setCodeSearchId] = useState<string | null>(null);
  const [chatSearchOpen, setChatSearchOpen] = useState(false);
  const [batonRequest, setBatonRequest] = useState<BatonRequest | null>(null);
  const [workflowId, setWorkflowId] = useState<string | null>(null);
  const [workflowProgress, setWorkflowProgress] = useState<{ id: string; step: number; total: number } | null>(null);
  const workflowRef = useRef<AbortController | null>(null);
  const [comparisonId, setComparisonId] = useState<string | null>(null);
  const [autoRouteOpen, setAutoRouteOpen] = useState(false);
  const [hotSwapPreflight, setHotSwapPreflight] =
    useState<HotSwapPreflightRequest | null>(null);
  const [queueInterrupts, setQueueInterrupts] = useState<
    Record<string, string>
  >({});
  const [canonicalQueuedTurns, setCanonicalQueuedTurns] = useState<
    ControlQueuedTurnV1[]
  >([]);
  const [canonicalPendingInputs, setCanonicalPendingInputs] = useState<
    ControlPendingInputV1[]
  >([]);
  const [canonicalActiveRuns, setCanonicalActiveRuns] = useState<
    Record<string, { id: string; steering: boolean }>
  >({});
  const [linkedThreads, setLinkedThreads] = useState<ThreadLinkV1[]>([]);
  const [sessionsHydrated, setSessionsHydrated] = useState(() =>
    useSessions.persist.hasHydrated(),
  );
  useEffect(() => {
    const linkThread = (event: Event) => {
      const detail = (event as CustomEvent<{ sourceThreadId?: string; targetThreadId?: string }>).detail;
      const sourceThreadId = detail?.sourceThreadId?.trim();
      const targetThreadId = detail?.targetThreadId?.trim();
      if (!sourceThreadId || !targetThreadId || targetThreadId !== activeId) return;
      const source = useSessions.getState().sessions.find((session) => session.id === sourceThreadId);
      if (!source || source.parentId) {
        setChatNotice({ tone: "error", message: "Only root chats can be linked." });
        return;
      }
      if (sourceThreadId === targetThreadId) {
        setChatNotice({ tone: "warning", message: "A chat cannot link to itself." });
        return;
      }
      if (linkedThreads.some((link) => link.target_thread_id === sourceThreadId)) {
        setChatNotice({ tone: "warning", message: `${source.title} is already linked here.` });
        return;
      }
      void (async () => {
        const result = await sendControlCommand({
          command_id: createControlCommandId("desktop-link"),
          kind: "thread.link.add",
          thread_id: targetThreadId,
          payload: { target_thread_id: sourceThreadId },
        });
        if (result.status !== "applied") {
          throw new Error(result.message || `Thread link ${result.status}.`);
        }
        const bootstrap = await getControlBootstrap();
        setLinkedThreads(
          bootstrap.threads.find((thread) => thread.id === activeId)?.linked_threads ?? [],
        );
        setChatNotice({ tone: "info", message: `Linked ${source.title} to this chat.` });
      })().catch((error) => {
        setChatNotice({
          tone: "error",
          message: `Could not link chat: ${error instanceof Error ? error.message : String(error)}`,
        });
      });
    };
    window.addEventListener("milim:link-thread", linkThread);
    return () => window.removeEventListener("milim:link-thread", linkThread);
  }, [activeId, linkedThreads]);

  async function unlinkThread(targetThreadId: string) {
    try {
      const result = await sendControlCommand({
        command_id: createControlCommandId("desktop-unlink"),
        kind: "thread.link.remove",
        thread_id: activeId,
        payload: { target_thread_id: targetThreadId },
      });
      if (result.status !== "applied") {
        throw new Error(result.message || `Thread unlink ${result.status}.`);
      }
      setLinkedThreads((current) =>
        current.filter((link) => link.target_thread_id !== targetThreadId),
      );
    } catch (error) {
      setChatNotice({
        tone: "error",
        message: `Could not unlink chat: ${error instanceof Error ? error.message : String(error)}`,
      });
    }
  }
  const pendingReviewComments = reviewCommentsBySession[activeId] ?? [];
  const setPendingReviewComments = useCallback((next: ReviewComment[] | ((current: ReviewComment[]) => ReviewComment[])) => {
    setReviewCommentsBySession((current) => ({
      ...current,
      [activeId]: typeof next === "function" ? next(current[activeId] ?? []) : next,
    }));
  }, [activeId]);
  useEffect(() => {
    const add = (event: Event) => {
      const comment = (event as CustomEvent<ReviewComment>).detail;
      if (!comment?.id || !comment.body?.trim()) return;
      setPendingReviewComments((current) => {
        const next = [...current, comment].slice(0, 20);
        if (new TextEncoder().encode(JSON.stringify(next)).byteLength > 64 * 1024) {
          setChatNotice({ tone: "error", message: "Review context is limited to 64 KiB per send." });
          return current;
        }
        return next;
      });
    };
    window.addEventListener("milim:add-review-comment", add);
    return () => window.removeEventListener("milim:add-review-comment", add);
  }, [setPendingReviewComments]);
  const sessionSummariesSelector = useMemo(
    createChatSessionSummariesSelector,
    [],
  );
  const sessionSummaries = useSessions(sessionSummariesSelector);
  const messages = useSessions(
    (s) => s.sessions.find((x) => x.id === s.activeId)?.messages ?? EMPTY,
  );
  const [messageWindow, setMessageWindow] = useState({
    threadId: activeId,
    start: Math.max(0, messages.length - MAX_MOUNTED_MESSAGE_ROWS),
  });
  const maximumMessageWindowStart = Math.max(
    0,
    messages.length - MAX_MOUNTED_MESSAGE_ROWS,
  );
  const messageWindowStart =
    messageWindow.threadId === activeId
      ? Math.min(messageWindow.start, maximumMessageWindowStart)
      : maximumMessageWindowStart;
  const messageWindowEnd = Math.min(
    messages.length,
    messageWindowStart + MAX_MOUNTED_MESSAGE_ROWS,
  );
  // Stream flushes replace only the tail message. Whole-thread scans run over
  // the stable settled prefix unless the tail carries data the scan reads, so
  // streamed text alone does not rescan the thread.
  const settledMessages = useSettledMessagePrefix(messages);
  const tailMessage =
    messages.length > settledMessages.length
      ? messages[messages.length - 1]
      : undefined;
  const approvalScanMessages = messageHasApprovalActivity(tailMessage)
    ? messages
    : settledMessages;
  const pendingApprovals = useMemo(
    () => pendingToolApprovals(approvalScanMessages),
    [approvalScanMessages],
  );
  const artifactScanMessages =
    tailMessage?.role === "assistant" && tailMessage.artifacts?.length
      ? messages
      : settledMessages;
  const artifactRevisionGroupsForThread = useMemo(
    () => artifactRevisionGroups(artifactScanMessages),
    [artifactScanMessages],
  );
  const artifactRevisionsByOccurrence = useMemo(
    () => artifactRevisionChoiceByOccurrence(artifactRevisionGroupsForThread),
    [artifactRevisionGroupsForThread],
  );
  const promptHistoryScope = useUiPreferences((s) => s.promptHistoryScope);
  const globalPromptHistory = useUiPreferences((s) => s.globalPromptHistory);
  const recordGlobalPrompt = useUiPreferences((s) => s.recordGlobalPrompt);
  const tailUserPrompt =
    tailMessage?.role === "user" ? tailMessage.content.trim() : "";
  const sentHistory = useMemo(() => {
    if (promptHistoryScope === "off") return [];
    if (promptHistoryScope === "global") return globalPromptHistory.slice().reverse();
    const history = settledMessages
      .filter((message) => message.role === "user" && message.content.trim())
      .map((message) => message.content.trim());
    if (tailUserPrompt) history.push(tailUserPrompt);
    return history;
  }, [globalPromptHistory, promptHistoryScope, settledMessages, tailUserPrompt]);
  const activeTitle = useSessions(
    (s) =>
      s.sessions.find((x) => x.id === s.activeId)?.title ?? "Current thread",
  );
  const activeWorker = useSessions(
    (s) => s.sessions.find((x) => x.id === s.activeId)?.worker,
  );
  // Narrow slices of the active session: subscribing to the whole session
  // object re-rendered on every stream flush.
  const activeBrowserSession = useSessions(
    (s) => s.sessions.find((x) => x.id === s.activeId)?.browserSession,
  );
  const activeHotSwap = useSessions(
    (s) => s.sessions.find((x) => x.id === s.activeId)?.pendingHotSwap,
  );
  const activeRetryWorkspace = useSessions(
    (s) => s.sessions.find((x) => x.id === s.activeId)?.retryWorkspace,
  );
  const activeSessionExists = useSessions((s) =>
    s.sessions.some((x) => x.id === s.activeId),
  );
  const activeSettledAt = useSessions(
    (s) => s.sessions.find((x) => x.id === s.activeId)?.settledAt,
  );
  const workerRuns = useSessions((s) => s.workerRuns);
  const activeWorkerRuns = useMemo(
    () =>
      workerRuns.filter((record) => record.run.parent_thread_id === activeId),
    [activeId, workerRuns],
  );
  const runningWorkerRuns = useMemo(
    () =>
      activeWorkerRuns.filter((record) => record.run.status === "running"),
    [activeWorkerRuns],
  );
  const activeWorkerRun = activeWorkerRuns[0];
  const announcedAttentionKeysRef = useRef(new Set<string>());
  const proposedWorkerRunId =
    activeWorkerRun?.run.status === "proposed" ? activeWorkerRun.run.id : undefined;
  const attentionKey = useMemo(
    () => pendingAttentionKey(approvalScanMessages, proposedWorkerRunId),
    [approvalScanMessages, proposedWorkerRunId],
  );
  useEffect(() => {
    if (!attentionKey || announcedAttentionKeysRef.current.has(attentionKey)) return;
    announcedAttentionKeysRef.current.add(attentionKey);
    const preferences = useUiPreferences.getState();
    if (
      document.visibilityState === "visible" &&
      preferences.interfaceSounds &&
      preferences.soundOnAttention
    ) playInterfaceSound(preferences.attentionSound);
    if (preferences.notifyNeedsAttention) {
      void sendMilimNotification("attention", {
        threadTitle: activeTitle,
        includeThreadTitle: preferences.notificationIncludeThreadTitle,
        onlyWhenUnfocused: preferences.notifyOnlyWhenUnfocused,
      });
    }
  }, [activeTitle, attentionKey]);
  const projects = useSessions((s) => s.projects);
  const generatingSessionIds = useSessions((s) => s.generatingSessionIds);
  const hostBusySessionIds = useSessions((s) => s.hostBusySessionIds);
  const liveWorkerSessionIdsKey = useSessions((s) =>
    s.sessions
      .filter(
        (session) =>
          session.worker?.status === "queued" ||
          session.worker?.status === "running",
      )
      .map((session) => session.id)
      .join("\0"),
  );
  const legacyQueuedMessages = useSessions(
    (s) => s.queuedMessagesBySession[s.activeId] ?? EMPTY_QUEUE,
  );
  const inspectorState = useSessions((s) =>
    inspectorStateForSession(
      s.inspectorByKey,
      s.sessions.find((session) => session.id === s.activeId),
    ),
  );
  const inspectorTab = inspectorState.tab;
  const inspectorOpen = inspectorState.open;
  const contextPanelOpen = useSessions(
    (s) =>
      s.sessions.find((x) => x.id === s.activeId)?.contextPanelOpen === true,
  );
  const contextCollapsedSectionIds = useSessions(
    (s) =>
      s.sessions.find((x) => x.id === s.activeId)
        ?.contextCollapsedSectionIds ?? EMPTY_CONTEXT_SECTION_IDS,
  );
  const activePreviewRuntime = useSessions((s) => {
    const session = s.sessions.find((x) => x.id === s.activeId);
    const activeFolder = session?.settings?.folder ?? "";
    return activeFolder.trim()
      ? s.previewRuntimesByKey[
          previewRuntimeKeyForThread(s.activeId, activeFolder)
        ]
      : session?.previewRuntime;
  });
  const setMessages = useSessions((s) => s.setMessages);
  const prependMessagePage = useSessions((s) => s.prependMessagePage);
  const markArtifactSaved = useSessions((s) => s.markArtifactSaved);
  const upsertVirtualFiles = useSessions((s) => s.upsertVirtualFiles);
  const commitResponseMetrics = useSessions((s) => s.commitResponseMetrics);
  const setSessionContextPanelOpen = useSessions((s) => s.setContextPanelOpen);
  const setSessionContextSectionCollapsed = useSessions(
    (s) => s.setContextSectionCollapsed,
  );
  const setSessionInspectorOpen = useSessions((s) => s.setInspectorOpen);
  const setSessionInspectorTab = useSessions((s) => s.setInspectorTab);
  const setSessionBrowserSession = useSessions((s) => s.setBrowserSession);
  const setPreviewBrowserSessionByKey = useSessions(
    (s) => s.setPreviewBrowserSessionByKey,
  );
  const updateThreadSettings = useSessions((s) => s.updateSettings);
  const switchToSession = useSessions((s) => s.switchTo);
  const enqueueQueuedMessage = useSessions((s) => s.enqueueQueuedMessage);
  const moveQueuedMessage = useSessions((s) => s.moveQueuedMessage);
  const removeQueuedMessage = useSessions((s) => s.removeQueuedMessage);
  const rawThreadSettings = useSessions(
    (s) => s.sessions.find((x) => x.id === s.activeId)?.settings,
  );
  const threadSettings = useMemo(
    () => ({
      ...DEFAULT_THREAD_SETTINGS,
      ...rawThreadSettings,
      goal: normalizeGoalSettings(
        rawThreadSettings?.goal ?? DEFAULT_GOAL_SETTINGS,
      ),
    }),
    [rawThreadSettings],
  );
  const agents = useAgents((s) => s.agents);
  const mediaSettings = useSettings((s) => s.media);
  const favoriteModels = useSettings((s) => s.favorites);
  const accountRuntimeEnabled = useSettings((s) => s.accountRuntimeEnabled);
  const reasoningEffortByModel = useSettings((s) => s.reasoningEffortByModel);
  const globalInstructions = useSettings((s) => s.globalInstructions);
  const configuredNewThreads = useSettings((s) => s.newThreadBehavior === "configured");
  const unavailableModelPolicy = useSettings((s) => s.unavailableModelPolicy);
  const setMediaSettings = useSettings((s) => s.setMediaSettings);
  const {
    models,
    modelsLoaded,
    modelsSettled,
    providers,
    skills,
    composerTools,
    setModels,
    setProviders,
    setComposerTools,
  } = useChatCatalogController(accountRuntimeEnabled, skillsRevision);
  const setPaneSize = useUiPreferences((s) => s.setPaneSize);
  const sidebarOpen = useUiPreferences((s) => s.sidebarOpen);
  const sidebarWidth = useUiPreferences((s) => s.paneSizes.sidebar ?? PANES.sidebar.default ?? PANES.sidebar.min);
  const threadNavigationPlacement = useUiPreferences((s) => s.threadNavigationPlacement);
  const setSidebarOpen = useUiPreferences((s) => s.setSidebarOpen);
  const appShortcuts = useUiPreferences((s) => s.appShortcuts);
  const toggleSidebar = useUiPreferences((s) => s.toggleSidebar);
  const verticalSidebarOpen = threadNavigationPlacement === "sidebar" && sidebarOpen;
  const autoTitleChats = useUiPreferences((s) => s.autoTitleChats);
  const experimentalHashlinePatch = useUiPreferences(
    (s) => s.experimentalHashlinePatch,
  );
  const showEmptyChatRidgeline = useUiPreferences((s) => s.showEmptyChatRidgeline);
  const quickActionMode = useUiPreferences((s) => s.quickActionMode);
  const pinnedQuickActions = useUiPreferences((s) => s.pinnedQuickActions);
  const projectQuickActionOverrides = useUiPreferences((s) => s.projectQuickActionOverrides);
  const recordSuggestionUse = useUiPreferences((s) => s.recordSuggestionUse);
  const personalizedSuggestions = useUiPreferences((s) => s.personalizedSuggestions);
  const suggestionUsage = useUiPreferences((s) => s.suggestionUsage);
  const threadExportFormat = useUiPreferences((s) => s.threadExportFormat);
  const composerCompletionMode = useUiPreferences((s) => s.composerCompletionMode);
  const remoteCompletionConfirmed = useUiPreferences((s) => s.remoteCompletionConfirmed);
  const {
    model,
    instructions,
    folder,
    sandbox,
    computerUse,
    memory,
    activeAgentId,
    privacy,
    toolApproval,
    delegationPolicy,
    workerModel,
    planMode,
    reasoningEffortOverrides,
    generationOverrides,
    accountProfiles,
    goal,
  } = threadSettings;
  const pendingReview = activeHotSwap?.action === "review" && activeHotSwap.toModel === model
    ? activeHotSwap
    : undefined;
  const visibleApprovalPrompts = useMemo(
    () => toolApprovalPrompts(pendingApprovals, toolApproval),
    [pendingApprovals, toolApproval],
  );
  const autoApprovingToolIdsRef = useRef(new Set<string>());
  useEffect(() => {
    if (toolApproval !== "open") return;
    for (const approval of autoApprovableToolApprovals(pendingApprovals)) {
      const id = approval.approvalId;
      if (!id || autoApprovingToolIdsRef.current.has(id)) continue;
      autoApprovingToolIdsRef.current.add(id);
      void resolveToolApproval(id, "approve")
        .catch(() => {})
        .finally(() => autoApprovingToolIdsRef.current.delete(id));
    }
  }, [pendingApprovals, toolApproval]);
  const {
    activePreviewRuntimeKey,
    activePreviewSurface,
    previewAppBusy,
    previewAppPreflight,
    previewAppPreflightBusy,
    previewAppStatus,
    preflightRuntime,
    restartRuntime,
    setActivePreviewSurface,
    startRuntime,
    startStaticRuntime,
    stopRuntime,
  } = useChatInspectorController({
    activeId,
    folder,
    sessionsHydrated,
    visible: inspectorOpen && (inspectorTab === "preview" || inspectorTab === "code"),
    onNotice: setChatNotice,
  });
  const goalComposerMode = Boolean(goalComposerSessions[activeId]);
  const activePreviewAppStatus =
    previewAppStatus?.thread_id === activePreviewRuntimeKey &&
    previewStatusMatchesFolder(previewAppStatus, folder)
      ? previewAppStatus
      : null;
  const activePreviewAppPreflight =
    previewAppPreflight?.thread_id === activePreviewRuntimeKey &&
    previewRuntimeFoldersEqual(previewAppPreflight.cwd, folder)
      ? previewAppPreflight
      : !folder.trim() &&
          previewAppPreflight?.thread_id === activePreviewRuntimeKey &&
          previewAppPreflight.managed
        ? previewAppPreflight
        : null;
  const canOpenGitPanel = gitStatus?.state === "ready" && gitStatus.is_repo;
  const gitPanelChecking = Boolean(folder.trim()) && gitStatus === null;
  const canShowGitPanel =
    canOpenGitPanel || (inspectorTab === "git" && gitPanelChecking);
  const gitStatusMatchesActiveFolder =
    !gitStatus?.folder || previewRuntimeFoldersEqual(gitStatus.folder, folder);
  const emptyStarterGitStatus = gitStatusMatchesActiveFolder ? gitStatus : null;
  const emptyStarterStatusLoading =
    gitStatusLoading ||
    Boolean(folder.trim() && gitStatus?.folder && !gitStatusMatchesActiveFolder);
  const emptyStarterStrip = useMemo(() => {
    if (quickActionMode === "pinned") {
      const projectId = projects.find((project) => project.folder === folder)?.id;
      const actions = projectId && Object.prototype.hasOwnProperty.call(projectQuickActionOverrides, projectId)
        ? projectQuickActionOverrides[projectId]
        : pinnedQuickActions;
      return {
        context: null,
        loading: false,
        suggestions: actions.map((action) => ({
          id: action.id,
          label: action.label,
          detail: "Pinned prompt",
          prompt: action.prompt,
          icon: "pencil" as const,
        })),
      };
    }
    const strip = buildEmptyStarterStrip(folder, emptyStarterGitStatus, emptyStarterStatusLoading);
    if (!personalizedSuggestions || strip.loading) return strip;
    return {
      ...strip,
      suggestions: strip.suggestions
        .map((suggestion, index) => ({ suggestion, index, count: suggestionUsage[`quick:${suggestion.id}`]?.count ?? 0 }))
        .sort((left, right) => right.count - left.count || left.index - right.index)
        .map(({ suggestion }) => suggestion),
    };
  }, [emptyStarterGitStatus, emptyStarterStatusLoading, folder, personalizedSuggestions, pinnedQuickActions, projectQuickActionOverrides, projects, quickActionMode, suggestionUsage]);
  const activeAgent = useMemo(
    () => agents.find((agent) => agent.id === activeAgentId) ?? null,
    [activeAgentId, agents],
  );
  const workspaceProjects = useMemo(
    () =>
      projects
        .filter((project) => !project.archivedAt)
        .map((project) => ({ name: project.name, folder: project.folder })),
    [projects],
  );
  const milimUsage = useMemo(
    () => summarizeMilimUsage(sessionSummaries, projects),
    [projects, sessionSummaries],
  );
  const effectiveModel = activeWorker?.model || model;
  const {
    compactionInFlightRef,
    deleteGoal,
    drainQueuedMessages,
    generationControllersRef,
    goalLoopRef,
    openGoalPanel,
    pauseGoalRun,
    runTurnAndDrain,
    saveGoalDraft,
    sessionGoal,
    updateGoalState,
  } = useChatConversationController({
    queueInterrupts,
    setQueueInterrupts,
    generatingSessionIds,
    liveWorkerSessionIdsKey,
    setChatNotice,
    setGoalPanelOpen,
    setGoalPrefill,
    sessionMessages,
    runTurn,
  });
  const persistingTurnIdsRef = useRef<Set<string>>(new Set());
  const canonicalRunIdsRef = useRef<Map<string, string>>(new Map());
  const canonicalModelWritesRef = useRef<Map<string, CanonicalModelWrite>>(new Map());
  const canonicalThreadMutationWritesRef = useRef<Map<string, Promise<void>>>(new Map());
  const canonicalThreadModelsRef = useRef(new Map<string, string>());
  const deletingMessageIdsRef = useRef(new Set<string>());
  const handledUnavailableModelRoutesRef = useRef(new Set<string>());
  const updateCanonicalActiveRun = useCallback((
    sessionId: string,
    run: { id: string; steering: boolean } | null,
    expectedRunId?: string,
  ) => {
    setCanonicalActiveRuns((current) => {
      const existing = current[sessionId];
      if (!run && expectedRunId && existing?.id !== expectedRunId) return current;
      if (run && existing?.id === run.id && existing.steering === run.steering) return current;
      if (!run && !existing) return current;
      const next = { ...current };
      if (run) next[sessionId] = run;
      else delete next[sessionId];
      return next;
    });
  }, []);
  const canonicalActiveRun = canonicalActiveRuns[activeId];
  const pendingSteerCount = canonicalPendingInputs.filter(
    (item) =>
      item.thread_id === activeId
      && item.kind === "steer"
      && item.state === "pending",
  ).length;
  const pendingSteerTranscriptMessages = useMemo(
    () => pendingSteerMessages(canonicalPendingInputs, activeId, messages),
    [activeId, canonicalPendingInputs, messages],
  );
  const undisplayedPendingSteerCount = Math.max(
    0,
    pendingSteerCount - pendingSteerTranscriptMessages.length,
  );
  const canonicalQueuedMessages = useMemo(
    () =>
      canonicalQueuedTurns
        .filter((turn) => turn.thread_id === activeId)
        .map((turn) => ({
          ...controlQueuedMessage(turn),
          source: "canonical" as const,
        })),
    [activeId, canonicalQueuedTurns],
  );
  const canonicalQueueIds = useMemo(
    () => new Set(canonicalQueuedMessages.map((message) => message.id)),
    [canonicalQueuedMessages],
  );
  const queuedMessages = useMemo(
    () => [
      ...canonicalQueuedMessages,
      ...legacyQueuedMessages
        .filter((message) => !canonicalQueueIds.has(message.id))
        .map((message) => ({ ...message, source: "legacy" as const })),
    ],
    [canonicalQueueIds, canonicalQueuedMessages, legacyQueuedMessages],
  );
  const {
    activeMediaTarget,
    mediaAdvanced,
    mediaError,
    mediaKind,
    mediaModelEntries,
    mediaParameterValues,
    mediaSchema,
    mediaSchemaLoading,
    sendMediaPrompt,
    setMediaKind,
    updateInlineMediaAdvanced,
    updateInlineMediaParameter,
  } = useChatMediaController({
    providers,
    effectiveModel,
    mediaSettings,
    setMediaSettings,
    pendingAttachments,
    setInput,
    setPendingAttachments,
    setChatNotice,
    generationControllersRef,
    createRequestId: attachmentId,
  });
  const quickSummary = useMemo(
    () =>
      buildQuickSummary({
        folder,
        model: effectiveModel,
        privacy,
        memory,
        planMode,
        goal,
        gitStatus,
        messages,
        pendingAttachments,
        previewUrl: activePreviewRuntime?.url ?? null,
        turnRunning: generatingSessionIds.includes(activeId),
      }),
    [
      activePreviewRuntime?.url,
      activeId,
      effectiveModel,
      folder,
      gitStatus,
      goal,
      memory,
      messages,
      pendingAttachments,
      planMode,
      privacy,
      generatingSessionIds,
    ],
  );
  function currentVirtualProjectFiles(sessionId = activeId): PreviewAppFile[] {
    return sessionVirtualProjectFiles(
      useSessions
        .getState()
        .sessions.find((session) => session.id === sessionId),
    );
  }

  function currentVirtualFile(
    path: string,
    sessionId = activeId,
  ): SessionVirtualFile | undefined {
    const normalized = normalizeVirtualFilePath(path);
    if (!normalized) return undefined;
    return useSessions
      .getState()
      .sessions.find((session) => session.id === sessionId)?.virtualFiles?.[
      normalized
    ];
  }

  function virtualRuntimeFilesWith(
    updates: readonly PreviewAppFile[],
  ): PreviewAppFile[] {
    return mergePreviewAppFiles(currentVirtualProjectFiles(), updates);
  }

  const pickerModels = useMemo(
    () => mergeModelListsForPicker(models, mediaModelEntries),
    [models, mediaModelEntries],
  );
  useEffect(() => {
    if (!modelsLoaded) return;
    void Promise.resolve(
      writeUserStateKey("milim.modelCatalog", JSON.stringify(pickerModels)),
    ).catch((error) => console.warn("Failed to publish mobile model catalog:", error));
  }, [modelsLoaded, pickerModels]);
  function unsupportedImageInputMessage(modelId: string): string | null {
    const selected = pickerModels.find((item) => item.id === modelId);
    if (modelImageInputSupport(selected) !== "unsupported") return null;
    const label = selected ? modelDisplayName(selected) : modelId;
    return `${label} does not support image input. Remove the image or choose a vision model.`;
  }

  function rejectUnsupportedImageAttachments(
    attachments: readonly ChatAttachment[],
    modelId = effectiveModel,
  ): boolean {
    if (!attachments.some((attachment) => attachment.mime.toLowerCase().startsWith("image/"))) {
      return false;
    }
    const message = unsupportedImageInputMessage(modelId);
    if (!message) return false;
    setChatNotice({ tone: "error", message });
    return true;
  }

  const modelRouteBlocker = useMemo(
    () => modelComposerBlocker({
      modelsLoaded,
      selectedModel: effectiveModel,
      models: pickerModels,
      providers,
      accountRuntimeEnabled,
    }),
    [accountRuntimeEnabled, effectiveModel, modelsLoaded, pickerModels, providers],
  );
  const imageAttachmentBlocker = useMemo<ComposerBlocker | null>(() => {
    if (!pendingAttachments.some((attachment) => attachment.mime.toLowerCase().startsWith("image/"))) {
      return null;
    }
    const selected = pickerModels.find((item) => item.id === effectiveModel);
    if (modelImageInputSupport(selected) !== "unsupported") return null;
    return {
      tone: "error",
      message: `${modelDisplayName(selected!)} does not support image input. Remove the image or choose a vision model.`,
      action: "manage_models",
    };
  }, [effectiveModel, pendingAttachments, pickerModels]);
  const proactiveModelBlocker = modelRouteBlocker ?? imageAttachmentBlocker;
  const composerNotice = prioritizeComposerNotice(chatNotice, proactiveModelBlocker);
  const composerNoticeDetail = composerNotice && composerNotice !== proactiveModelBlocker
    ? (composerNotice as ChatNotice).detail
    : undefined;
  const composerAction: ComposerBlockerAction | null = composerNotice
    ? composerNotice === proactiveModelBlocker
      ? proactiveModelBlocker.action
      : composerNoticeAction(
        composerNoticeDetail ?? composerNotice.message,
        (composerNotice as ChatNotice).providerError,
      )
    : null;
  const composerActionLabel = composerActionText(composerAction, retryInSecs);
  const composerNoticeDismissible = composerNoticeIsDismissible(composerNotice, proactiveModelBlocker);
  const composerUndoCheckpoint = composerNotice && composerNotice !== proactiveModelBlocker
    ? (composerNotice as ChatNotice).undoCheckpoint
    : undefined;
  useEffect(() => {
    if (chatNotice?.undoCheckpoint) return;
    const delay = composerNoticeAutoDismissMs(chatNotice);
    if (delay == null) return;
    const timer = window.setTimeout(() => {
      setChatNotice((notice) => (notice === chatNotice ? null : notice));
    }, delay);
    return () => window.clearTimeout(timer);
  }, [chatNotice]);
  const composerCompletionRequest = useMemo(() => {
    if (composerCompletionMode === "off" || !model.trim() || isCodexModel(model) || isClaudeModel(model) || isOpenCodeModel(model) || isPiModel(model)) return undefined;
    const modelInfo = pickerModels.find((item) => item.id === model);
    const provider = providers.find((item) => item.id === modelInfo?.provider_id);
    if (!provider) return undefined;
    if (composerCompletionMode === "local" && !isLoopbackProviderEndpoint(provider.base_url)) return undefined;
    if (composerCompletionMode === "current" && !remoteCompletionConfirmed) return undefined;
    return (text: string, signal: AbortSignal) => requestComposerCompletion(model, text, signal);
  }, [composerCompletionMode, model, pickerModels, providers, remoteCompletionConfirmed]);
  const unavailableDefaultHandledRef = useRef("");
  useEffect(() => {
    if (!modelsLoaded || !configuredNewThreads || messages.length || !model.trim()) return;
    if (pickerModels.some((item) => item.id === model)) return;
    const key = `${activeId}:${model}:${unavailableModelPolicy}`;
    if (unavailableDefaultHandledRef.current === key) return;
    unavailableDefaultHandledRef.current = key;
    if (unavailableModelPolicy === "blocked") {
      setChatNotice({ tone: "error", message: `${model} is unavailable. Configure its provider or choose another model.` });
      return;
    }
    const favorite = unavailableModelPolicy === "favorite"
      ? favoriteModels.find((favoriteId) => pickerModels.some((item) => item.id === favoriteId))
      : undefined;
    updateThreadSettings(activeId, { model: favorite ?? "" });
    if (!favorite) {
      setChatNotice({ tone: "info", message: `${model} is unavailable. Choose a model to continue.` });
      setProvidersOpen(true);
    }
  }, [activeId, configuredNewThreads, favoriteModels, messages.length, model, modelsLoaded, pickerModels, unavailableModelPolicy, updateThreadSettings]);
  const activeWorkerRunning =
    activeWorker?.status === "queued" ||
    activeWorker?.status === "running" ||
    activeWorkerRun?.run.status === "running";
  const activeTurnBusy =
    generatingSessionIds.includes(activeId) ||
    hostBusySessionIds.includes(activeId);
  const busy = activeTurnBusy || activeWorkerRunning;
  useEffect(() => {
    const selected = effectiveModel.trim();
    if (!sessionsHydrated || !modelsSettled || busy || !selected) return;
    const reconciliation = reconcileStoredThreadModel(selected, models);
    const sourceKey = `${activeId}\0${selected}`;
    if (reconciliation.status === "defer") return;
    if (reconciliation.status === "choose") {
      const choiceKey = `choose\0${sourceKey}`;
      if (handledUnavailableModelRoutesRef.current.has(choiceKey)) return;
      handledUnavailableModelRoutesRef.current.add(choiceKey);
      updateThreadSettings(activeId, { model: "" });
      void writeCanonicalThreadModel(activeId, "").catch((error) =>
        setChatNotice({
          tone: "error",
          message: `milim could not clear the unavailable model: ${error instanceof Error ? error.message : String(error)}`,
        }),
      );
      setChatNotice({
        tone: "error",
        message: "This chat's saved provider route is no longer available. Use the model picker to choose a model.",
      });
      return;
    }
    const target = reconciliation.model;
    if (canonicalThreadModelsRef.current.get(activeId) === target) return;
    const syncFailKey = `sync-fail\0${sourceKey}`;
    if (handledUnavailableModelRoutesRef.current.has(syncFailKey)) return;
    if (reconciliation.status === "repair") {
      updateThreadSettings(activeId, { model: target });
    }
    void writeCanonicalThreadModel(activeId, target)
      .then(() => {
        handledUnavailableModelRoutesRef.current.delete(syncFailKey);
        if (reconciliation.status === "repair") {
          setChatNotice({
            tone: "info",
            message: "milim repaired this chat's saved model route.",
          });
        }
      })
      .catch((error) => {
        handledUnavailableModelRoutesRef.current.add(syncFailKey);
        setChatNotice({
          tone: "error",
          message: `milim could not synchronize this chat's model: ${error instanceof Error ? error.message : String(error)}`,
        });
      });
  }, [
    activeId,
    busy,
    effectiveModel,
    models,
    modelsSettled,
    sessionsHydrated,
    updateThreadSettings,
  ]);
  const latestTurnMessage = messages[messages.length - 1];
  const latestTurnCheckpoint = latestTurnMessage?.workspaceCheckpoint;
  const latestTurnChangesKey =
    latestTurnMessage?.role === "assistant" && latestTurnCheckpoint
      ? `${activeId}:${latestTurnMessage.id ?? messages.length - 1}:${latestTurnCheckpoint.ref}`
      : "";

  useEffect(() => {
    if (
      busy ||
      !latestTurnChangesKey ||
      latestTurnMessage?.role !== "assistant" ||
      latestTurnMessage.plan ||
      !latestTurnCheckpoint ||
      !previewRuntimeFoldersEqual(latestTurnCheckpoint.folder, folder)
    ) {
      setTurnReview(null);
      return;
    }

    let cancelled = false;
    setTurnReview({
      key: latestTurnChangesKey,
      status: "checking",
      checkpoint: latestTurnCheckpoint,
    });
    void (async () => {
      try {
        const selected = await setWorkspace(latestTurnCheckpoint.folder);
        if (cancelled) return;
        if (!selected) {
          setTurnReview({
            key: latestTurnChangesKey,
            status: "unavailable",
            checkpoint: latestTurnCheckpoint,
            message: "The turn workspace is unavailable.",
          });
          return;
        }
        const result = await runWorkspaceGitAction("diff", {
          diff_scope: "last_turn",
          diff_base: latestTurnCheckpoint.ref,
        });
        if (cancelled) return;
        setTurnReview(
          turnReviewFromDiff(
            latestTurnChangesKey,
            latestTurnCheckpoint,
            result,
          ),
        );
      } catch (error) {
        if (!cancelled)
          setTurnReview({
            key: latestTurnChangesKey,
            status: "unavailable",
            checkpoint: latestTurnCheckpoint,
            message:
              error instanceof Error
                ? error.message
                : "Git could not load this turn's diff.",
          });
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [
    activeId,
    busy,
    folder,
    latestTurnChangesKey,
    latestTurnCheckpoint,
    latestTurnMessage,
    turnReviewRevision,
  ]);

  const chatScrollRef = useRef<HTMLDivElement>(null);
  const transcriptContentRef = useRef<HTMLDivElement>(null);
  const chatBodyRef = useRef<HTMLDivElement>(null);
  const chatDockRef = useRef<HTMLDivElement>(null);
  const contextLauncherRef = useRef<HTMLButtonElement>(null);
  const emptyDockTopRef = useRef<number | null>(null);
  const stickToBottomRef = useRef(true);
  const lastScrollTopRef = useRef<number | null>(null);
  const olderMessagePageRef = useRef<string | null>(null);
  const messageRowHeightsRef = useRef(
    new Map<string, Map<string, { height: number; index: number }>>(),
  );
  const messageRowElementsRef = useRef(new Map<string, HTMLDivElement>());
  const messageRowRefCallbacksRef = useRef(
    new Map<string, (node: HTMLDivElement | null) => void>(),
  );
  const messageRowObserverRef = useRef<ResizeObserver | null>(null);
  const pendingScrollAnchorRef = useRef<TranscriptScrollAnchor | null>(null);
  const pendingScrollDeltaRef = useRef(0);
  const scrollCorrectionFrameRef = useRef<number | null>(null);
  const lastAnimatedThreadIdRef = useRef<string | null>(null);
  const [enteringMessageIds, setEnteringMessageIds] = useState<string[]>([]);
  const [showJumpToLatest, setShowJumpToLatest] = useState(false);
  const {
    approvedWorkerRunsRef,
    childThreadEventControllersRef,
    childThreadEventsRef,
    childThreadLiveIdsRef,
    resumingWorkerRunsRef,
    workerRunEventControllersRef,
    workerRunReconcileRetriesRef,
  } = useChatWorkerController();

  function messageRowRef(messageId: string) {
    const existing = messageRowRefCallbacksRef.current.get(messageId);
    if (existing) return existing;
    const callback = (node: HTMLDivElement | null) => {
      const previous = messageRowElementsRef.current.get(messageId);
      if (previous && previous !== node) {
        messageRowObserverRef.current?.unobserve(previous);
        messageRowElementsRef.current.delete(messageId);
      }
      if (!node) return;
      if (!messageRowObserverRef.current) {
        messageRowObserverRef.current = new ResizeObserver((entries) => {
          const scroll = chatScrollRef.current;
          const scrollRect = scroll?.getBoundingClientRect();
          let heightDeltaAboveViewport = 0;
          for (const entry of entries) {
            const id = (entry.target as HTMLElement).dataset.messageWindowId;
            const threadId = (entry.target as HTMLElement).dataset.messageThreadId;
            const index = Number((entry.target as HTMLElement).dataset.messageIndex);
            if (!id || !threadId || !Number.isFinite(index)) continue;
            const height = entry.borderBoxSize?.[0]?.blockSize ?? entry.contentRect.height;
            if (!Number.isFinite(height) || height <= 0) continue;
            let threadHeights = messageRowHeightsRef.current.get(threadId);
            if (!threadHeights) {
              threadHeights = new Map();
              messageRowHeightsRef.current.set(threadId, threadHeights);
            }
            const previousHeight = threadHeights.get(id)?.height;
            threadHeights.set(id, { height, index });
            if (previousHeight === height) continue;
            if (
              previousHeight !== undefined &&
              scrollRect &&
              !stickToBottomRef.current &&
              entry.target.getBoundingClientRect().bottom <= scrollRect.top + 1
            ) {
              heightDeltaAboveViewport += height - previousHeight;
            }
          }
          if (stickToBottomRef.current) scheduleTranscriptScrollCorrection();
          else if (heightDeltaAboveViewport) {
            scheduleTranscriptScrollCorrection(heightDeltaAboveViewport);
          }
        });
      }
      messageRowElementsRef.current.set(messageId, node);
      messageRowObserverRef.current.observe(node);
    };
    messageRowRefCallbacksRef.current.set(messageId, callback);
    return callback;
  }

  useEffect(() => {
    return () => {
      messageRowObserverRef.current?.disconnect();
      if (scrollCorrectionFrameRef.current != null) {
        window.cancelAnimationFrame(scrollCorrectionFrameRef.current);
      }
    };
  }, []);

  useLayoutEffect(() => {
    const nextStart = Math.max(
      0,
      messages.length - MAX_MOUNTED_MESSAGE_ROWS,
    );
    if (messageWindow.threadId !== activeId) {
      setMessageWindow({ threadId: activeId, start: nextStart });
      return;
    }
    if (stickToBottomRef.current && messageWindow.start !== nextStart) {
      setTranscriptWindowStart(nextStart);
    }
  }, [activeId, messageWindow.start, messageWindow.threadId, messages.length]);
  // Progressive inspector drag: past the docked limit it first collapses the
  // sidebar, then overlays the transcript; reversing undoes each stage.
  const inspectorDragRef = useRef<{
    sidebarWasOpen: boolean;
    sidebarAutoCollapsed: boolean;
    sidebarCollapseBoundary: number;
    overlayBoundary: number;
    overlayActive: boolean;
  } | null>(null);
  const previewCloseTimeoutRef = useRef<number | null>(null);
  const stopShortcutConfirmUntilRef = useRef(0);
  const stopShortcutConfirmTimerRef = useRef<number | null>(null);
  const currentThreadIdRef = useRef(activeId);
  const recentThreadIdsRef = useRef<string[]>([activeId]);
  const recentThreadSwitcherTimerRef = useRef<number | null>(null);
  const restoredPreviewThreadRef = useRef<string | null>(null);
  const sidePanelOpenRef = useRef(false);
  const inspectorInvokerRef = useRef<HTMLElement | null>(null);
  const artifactSelectionsByThreadRef = useRef(
    new Map<string, PreviewSelection>(),
  );
  const previewSourcesByThreadRef = useRef(
    new Map<string, InspectorPreviewSource>(),
  );
  const preparedPreviewFilesByThreadRef = useRef(
    new Map<string, PreviewAppFile[]>(),
  );
  const gitStatusUpdatedAtRef = useRef<number | null>(null);
  const [previewPanelOverlay, setPreviewPanelOverlay] = useState(false);
  const [recentThreadSwitcher, setRecentThreadSwitcher] =
    useState<RecentThreadSwitcherState | null>(null);

  useEffect(() => {
    const body = chatBodyRef.current;
    if (!body) return;
    const update = () => setChatBodyWidth(body.getBoundingClientRect().width);
    update();
    if (typeof ResizeObserver === "undefined") {
      window.addEventListener("resize", update);
      return () => window.removeEventListener("resize", update);
    }
    const observer = new ResizeObserver(update);
    observer.observe(body);
    return () => observer.disconnect();
  }, []);

  function setInput(nextInput: SetStateAction<string>) {
    updateSessionComposerState(activeId, (current) => ({
      ...current,
      text: typeof nextInput === "function" ? nextInput(current.text) : nextInput,
    }));
  }

  function setPendingAttachments(next: SetStateAction<ChatAttachment[]>) {
    updateSessionComposerState(activeId, (current) => ({
      ...current,
      attachments: typeof next === "function" ? next(current.attachments) : next,
    }));
  }

  function clearPreviewCloseTimer() {
    if (previewCloseTimeoutRef.current == null) return;
    window.clearTimeout(previewCloseTimeoutRef.current);
    previewCloseTimeoutRef.current = null;
  }

  useEffect(() => {
    if (sessionsHydrated) return;
    if (useSessions.persist.hasHydrated()) {
      setSessionsHydrated(true);
      return;
    }
    return useSessions.persist.onFinishHydration(() =>
      setSessionsHydrated(true),
    );
  }, [sessionsHydrated]);

  useEffect(() => {
    if (currentThreadIdRef.current === activeId) return;
    currentThreadIdRef.current = activeId;
    setAutoRouteOpen(false);
    setBatonRequest(null);
    setHotSwapPreflight(null);
    recentThreadIdsRef.current = rememberRecentThread(
      recentThreadIdsRef.current,
      activeId,
    );
    const nextDraft = getSessionComposerDraft(activeId);
    if (!nextDraft && messages.length === 0) focusComposer();
  }, [activeId, messages.length]);

  useEffect(() => {
    return () => {
      if (recentThreadSwitcherTimerRef.current != null) {
        window.clearTimeout(recentThreadSwitcherTimerRef.current);
      }
    };
  }, []);

  function scrollToChatBottom() {
    const el = chatScrollRef.current;
    if (el && stickToBottomRef.current) {
      const nextTop = followScrollTop(el);
      if (nextTop !== el.scrollTop) {
        el.scrollTop = nextTop;
        lastScrollTopRef.current = el.scrollTop;
      }
    }
    scheduleTranscriptScrollCorrection();
  }

  function scheduleTranscriptScrollCorrection(heightDelta = 0) {
    pendingScrollDeltaRef.current += heightDelta;
    if (scrollCorrectionFrameRef.current != null) return;
    scrollCorrectionFrameRef.current = window.requestAnimationFrame(() => {
      scrollCorrectionFrameRef.current = null;
      const el = chatScrollRef.current;
      if (!el) {
        pendingScrollDeltaRef.current = 0;
        return;
      }
      if (stickToBottomRef.current) {
        pendingScrollDeltaRef.current = 0;
        const nextTop = followScrollTop(el);
        if (nextTop !== el.scrollTop) {
          el.scrollTop = nextTop;
          lastScrollTopRef.current = el.scrollTop;
        }
        return;
      }
      const delta = pendingScrollDeltaRef.current;
      pendingScrollDeltaRef.current = 0;
      if (delta) el.scrollTop = Math.max(0, el.scrollTop + delta);
    });
  }

  function captureVisibleTranscriptAnchor(
    nextStart = messageWindowStart,
    nextEnd = messageWindowEnd,
  ) {
    if (stickToBottomRef.current) return;
    const el = chatScrollRef.current;
    if (!el) return;
    const scrollRect = el.getBoundingClientRect();
    const candidates = [...messageRowElementsRef.current.entries()]
      .map(([rowId, node]) => ({
        rowId,
        node,
        index: Number(node.dataset.messageIndex),
      }))
      .filter(({ node, index }) =>
        node.dataset.messageThreadId === activeId &&
        Number.isFinite(index) &&
        index >= nextStart &&
        index < nextEnd
      )
      .sort((left, right) => left.index - right.index);
    const candidate = candidates.find(
      ({ node }) => node.getBoundingClientRect().bottom > scrollRect.top + 1,
    ) ?? candidates[0];
    if (!candidate) return;
    pendingScrollAnchorRef.current = {
      threadId: activeId,
      rowId: candidate.rowId,
      offset: candidate.node.getBoundingClientRect().top - scrollRect.top,
    };
  }

  function restorePendingTranscriptAnchor(): boolean {
    const anchor = pendingScrollAnchorRef.current;
    if (!anchor || anchor.threadId !== activeId) return false;
    const el = chatScrollRef.current;
    const row = messageRowElementsRef.current.get(anchor.rowId);
    pendingScrollAnchorRef.current = null;
    if (!el || !row) return false;
    const nextOffset =
      row.getBoundingClientRect().top - el.getBoundingClientRect().top;
    el.scrollTop = scrollTopForRestoredAnchor(
      el.scrollTop,
      anchor.offset,
      nextOffset,
    );
    return true;
  }

  function setTranscriptWindowStart(start: number) {
    if (
      messageWindow.threadId === activeId &&
      messageWindowStart === start
    ) return;
    const nextEnd = Math.min(messages.length, start + MAX_MOUNTED_MESSAGE_ROWS);
    captureVisibleTranscriptAnchor(start, nextEnd);
    setMessageWindow({ threadId: activeId, start });
  }

  useLayoutEffect(() => {
    const el = chatScrollRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => {
      const nextTop = scrollTopAfterLayoutChange(el, stickToBottomRef.current);
      if (nextTop !== el.scrollTop) scheduleTranscriptScrollCorrection();
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, [activeId]);

  useLayoutEffect(() => {
    const content = transcriptContentRef.current;
    if (!content || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => {
      if (stickToBottomRef.current) scheduleTranscriptScrollCorrection();
    });
    observer.observe(content);
    return () => observer.disconnect();
  }, [activeId]);

  useLayoutEffect(() => {
    if (restorePendingTranscriptAnchor()) return;
    if (stickToBottomRef.current) scrollToChatBottom();
  }, [activeId, messageWindowStart]);

  const markMessageEntered = useCallback((id: string) => {
    setEnteringMessageIds((current) => {
      if (!current.includes(id)) return current;
      return current.filter((item) => item !== id);
    });
  }, []);

  function jumpToLatest() {
    stickToBottomRef.current = true;
    setShowJumpToLatest(false);
    pendingScrollAnchorRef.current = null;
    if (messageWindowStart !== maximumMessageWindowStart) {
      setTranscriptWindowStart(maximumMessageWindowStart);
      return;
    }
    scrollToChatBottom();
  }

  useEffect(() => {
    window.addEventListener("milim:show-attention", jumpToLatest);
    return () => window.removeEventListener("milim:show-attention", jumpToLatest);
  }, [activeId, messageWindowStart, maximumMessageWindowStart]);

  function isLiveChildThread(thread: ChildThreadInfo): boolean {
    return thread.status === "queued" || thread.status === "running";
  }

  function stopChildThreadEventsIfIdle(parentId: string) {
    const live = childThreadLiveIdsRef.current.get(parentId);
    if (live?.size) return;
    childThreadLiveIdsRef.current.delete(parentId);
    const controller = childThreadEventControllersRef.current.get(parentId);
    if (!controller) return;
    controller.abort();
    childThreadEventControllersRef.current.delete(parentId);
  }

  function applyPushedChildThreadEvent(parentId: string, ev: AgentEvent) {
    const thread = ev.thread;
    if (!thread || thread.parent_id !== parentId) return;
    if (thread.run_id?.trim()) return;
    const live =
      childThreadLiveIdsRef.current.get(parentId) ?? new Set<string>();
    childThreadLiveIdsRef.current.set(parentId, live);
    if (isLiveChildThread(thread)) live.add(thread.id);
    else live.delete(thread.id);

    const store = useSessions.getState();
    const events = ev.event
      ? rememberWorkerThreadEvent(childThreadEventsRef.current, ev.event)
      : childThreadEventsRef.current.get(thread.id);
    if (ev.type === "child_thread_started") {
      store.upsertChildThread(parentId, thread, events);
    } else if (
      ev.type === "child_thread_event" ||
      ev.type === "child_thread_done" ||
      ev.type === "child_thread_error" ||
      ev.type === "child_thread_stopped"
    ) {
      store.updateChildThread(thread, events);
    }
    if (
      !isLiveChildThread(thread) &&
      !generationControllersRef.current.has(parentId)
    ) {
      stopChildThreadEventsIfIdle(parentId);
    }
  }

  function startChildThreadEvents(parentId: string) {
    if (childThreadEventControllersRef.current.has(parentId)) return;
    const controller = new AbortController();
    childThreadEventControllersRef.current.set(parentId, controller);
    childThreadLiveIdsRef.current.set(
      parentId,
      childThreadLiveIdsRef.current.get(parentId) ?? new Set(),
    );
    void (async () => {
      let afterSeq = 0;
      let retry = 0;
      while (!controller.signal.aborted) {
        try {
          await streamChildThreadEvents(
            parentId,
            (event) => {
              if (event.event?.seq)
                afterSeq = Math.max(afterSeq, event.event.seq);
              retry = 0;
              applyPushedChildThreadEvent(parentId, event);
            },
            controller.signal,
            afterSeq,
          );
        } catch (error) {
          if (!controller.signal.aborted)
            console.warn("child thread event stream failed", error);
        }
        if (controller.signal.aborted) break;
        const live = childThreadLiveIdsRef.current.get(parentId);
        if (!live?.size && !generationControllersRef.current.has(parentId))
          break;
        await waitForEventReconnect(controller.signal, retry);
        retry = Math.min(retry + 1, 4);
      }
    })().finally(() => {
        if (
          childThreadEventControllersRef.current.get(parentId) === controller
        ) {
          childThreadEventControllersRef.current.delete(parentId);
        }
      });
  }

  function applyWorkerRunEvent(event: AgentEvent) {
    const store = useSessions.getState();
    const run =
      event.run ??
      store.workerRuns.find((record) => record.run.id === event.run_id)?.run;
    if (run) {
      const record = {
        run,
        workers: event.workers ?? (event.worker ? [event.worker] : []),
      };
      store.upsertWorkerRun(record);
      const merged = useSessions.getState().workerRuns.find((item) => item.run.id === run.id);
      if (merged) void maybeResumeAfterWorkerRun(merged);
    }
    if (event.event?.id && (run?.id || event.run_id))
      store.setWorkerRunEvent(run?.id ?? event.run_id!, event.event);
  }

  async function maybeResumeAfterWorkerRun(record: WorkerRunRecord) {
    const store = useSessions.getState();
    const sessionId = record.run.parent_thread_id;
    const session = store.sessions.find((item) => item.id === sessionId);
    const pending =
      approvedWorkerRunsRef.current.has(record.run.id) ||
      session?.pendingWorkerRunIds?.includes(record.run.id);
    if (
      !pending ||
      !["done", "partial", "stopped", "error"].includes(record.run.status) ||
      resumingWorkerRunsRef.current.has(record.run.id)
    ) return;

    resumingWorkerRunsRef.current.add(record.run.id);
    try {
      const canonical = await getWorkerRun(record.run.id);
      store.upsertWorkerRun(canonical);
      if (!workerRunReadyForSynthesis(canonical)) {
        retryWorkerRunReconciliation(canonical);
        return;
      }
      workerRunReconcileRetriesRef.current.delete(canonical.run.id);

      const currentMessages = sessionMessages(sessionId);
      const nextMessages = appendWorkerRunSynthesisOnce(
        currentMessages,
        workerRunSynthesisMessage(canonical),
      );
      approvedWorkerRunsRef.current.delete(canonical.run.id);
      workerRunEventControllersRef.current.get(canonical.run.id)?.abort();
      if (!nextMessages) {
        store.setWorkerRunPending(sessionId, canonical.run.id, false);
        return;
      }
      setMessages(sessionId, nextMessages, { autoTitle: false });
      const settings = store.getSettings(sessionId);
      if (settings.goal.status === "waiting_for_worker_approval") {
        const runningGoal = updateGoalState(sessionId, {
          status: "running",
          lastReason: "Worker results joined. Goal resumed.",
        });
        goalLoopRef.current = { sessionId, stopped: false };
        void runGoalLoop(sessionId, settings.model, runningGoal, true);
        store.setWorkerRunPending(sessionId, canonical.run.id, false);
        return;
      }
      const resumed = runTurn(
        nextMessages,
        settings.model,
        { delegationPolicyOverride: "off" },
        sessionId,
      );
      store.setWorkerRunPending(sessionId, canonical.run.id, false);
      void resumed.then((result) => {
        if (result.status === "done")
          void drainQueuedMessages(sessionId, settings.model);
      });
    } catch (error) {
      console.warn("worker run reconciliation failed", error);
      retryWorkerRunReconciliation(record);
    } finally {
      resumingWorkerRunsRef.current.delete(record.run.id);
    }
  }

  function retryWorkerRunReconciliation(record: WorkerRunRecord) {
    const attempts = workerRunReconcileRetriesRef.current.get(record.run.id) ?? 0;
    if (attempts >= 3) return;
    workerRunReconcileRetriesRef.current.set(record.run.id, attempts + 1);
    window.setTimeout(() => {
      const latest = useSessions
        .getState()
        .workerRuns.find((item) => item.run.id === record.run.id);
      void workerRunHandlersRef.current.maybeResumeAfterWorkerRun(
        latest ?? record,
      );
    }, 500 * 2 ** attempts);
  }

  // Worker event streams and reconciliation timers outlive the render that
  // started them; they call through this ref so a resumed turn uses the
  // current providers, models, and settings instead of a stale closure.
  const workerRunHandlersRef = useRef({
    applyWorkerRunEvent,
    maybeResumeAfterWorkerRun,
    startWorkerRunEvents,
  });
  useLayoutEffect(() => {
    workerRunHandlersRef.current = {
      applyWorkerRunEvent,
      maybeResumeAfterWorkerRun,
      startWorkerRunEvents,
    };
  });

  function startWorkerRunEvents(record: WorkerRunRecord) {
    const run = record.run;
    if (
      run.status !== "proposed" &&
      run.status !== "running"
    )
      return;
    if (workerRunEventControllersRef.current.has(run.id)) return;
    const controller = new AbortController();
    workerRunEventControllersRef.current.set(run.id, controller);
    void (async () => {
      const persisted = useSessions
        .getState()
        .workerRuns.find((item) => item.run.id === run.id);
      let afterSeq = (persisted?.workers ?? []).reduce(
        (runMax, worker) =>
          Math.max(
            runMax,
            ...(worker.events ?? []).map((event) => event.seq),
          ),
        0,
      );
      let retry = 0;
      while (!controller.signal.aborted) {
        let terminalEvent = false;
        try {
          await streamWorkerRunEvents(
            run.id,
            (event) => {
              if (event.event?.seq)
                afterSeq = Math.max(afterSeq, event.event.seq);
              retry = 0;
              workerRunHandlersRef.current.applyWorkerRunEvent(event);
              terminalEvent = Boolean(
                event.run &&
                  ["done", "partial", "stopped", "error"].includes(
                    event.run.status,
                  ),
              );
              if (terminalEvent) controller.abort();
            },
            controller.signal,
            afterSeq,
          );
        } catch (error) {
          if (!controller.signal.aborted)
            console.warn("worker run event stream failed", error);
        }
        if (controller.signal.aborted && !terminalEvent) break;
        try {
          const canonical = await getWorkerRun(run.id);
          useSessions.getState().upsertWorkerRun(canonical);
          await workerRunHandlersRef.current.maybeResumeAfterWorkerRun(
            canonical,
          );
          if (
            ["done", "partial", "stopped", "error"].includes(
              canonical.run.status,
            )
          )
            break;
        } catch (error) {
          if (!controller.signal.aborted)
            console.warn("worker run reconciliation failed", error);
        }
        if (controller.signal.aborted) break;
        await waitForEventReconnect(controller.signal, retry);
        retry = Math.min(retry + 1, 4);
      }
    })().finally(() => {
        if (workerRunEventControllersRef.current.get(run.id) === controller)
          workerRunEventControllersRef.current.delete(run.id);
      });
  }

  useEffect(() => {
    if (!sessionsHydrated || !activeId) return;
    let cancelled = false;
    void listWorkerRuns(activeId)
      .then((records) => {
        if (cancelled) return;
        const store = useSessions.getState();
        const pending = new Set(
          store.sessions.find((session) => session.id === activeId)
            ?.pendingWorkerRunIds ?? [],
        );
        for (const record of records) {
          store.upsertWorkerRun(record);
          if (pending.has(record.run.id)) {
            approvedWorkerRunsRef.current.add(record.run.id);
            void workerRunHandlersRef.current.maybeResumeAfterWorkerRun(record);
          }
          workerRunHandlersRef.current.startWorkerRunEvents(record);
        }
      })
      .catch(() => {
        // Older embedded servers do not expose Worker Runs yet.
      });
    return () => {
      cancelled = true;
    };
  }, [activeId, sessionsHydrated]);

  useEffect(() => {
    for (const record of activeWorkerRuns)
      workerRunHandlersRef.current.startWorkerRunEvents(record);
  }, [activeWorkerRuns]);

  useEffect(() => {
    const running = new Set(generatingSessionIds);
    generationControllersRef.current.forEach((controller, id) => {
      if (running.has(id)) return;
      controller.abort();
      generationControllersRef.current.delete(id);
      stopChildThreadEventsIfIdle(id);
    });
  }, [generatingSessionIds]);

  useEffect(() => {
    if (!sessionsHydrated) return;
    let disposed = false;
    let controller: AbortController | null = null;
    let ownedRunId: string | null = null;
    let retryTimer: number | null = null;
    let syncPending = false;
    let wakeRequested = false;
    const syncActiveRun = async () => {
      if (disposed) return;
      if (syncPending) {
        wakeRequested = true;
        return;
      }
      syncPending = true;
      wakeRequested = false;
      try {
        const bootstrap = await getControlBootstrap();
        if (disposed) return;
        useSessions.getState().upsertScheduledControlThreads(bootstrap.threads);
        useControlAttention.setState(controlAttention(bootstrap));
        setCanonicalQueuedTurns(bootstrap.queued_turns);
        setCanonicalPendingInputs(bootstrap.pending_inputs);
        const controlThread = bootstrap.threads.find(
          (thread) => thread.id === activeId,
        );
        setLinkedThreads(
          controlThread?.linked_threads ?? [],
        );
        useSessions.getState().setHostBusySessionIds(
          hostBusySessionIdsFromBootstrap(bootstrap),
        );
        const run = bootstrap.active_runs.find((item) => item.thread_id === activeId);
        updateCanonicalActiveRun(
          activeId,
          run ? { id: run.id, steering: run.capabilities.steering } : null,
        );
        // A newly created renderer session can become active a few milliseconds
        // before its deferred persistence creates the canonical control row.
        // Bootstrap is the authority for whether a timeline is addressable.
        if (!controlThread) return;
        const alreadyAttached =
          canonicalRunIdsRef.current.has(activeId) ||
          generationControllersRef.current.has(activeId);
        const attachedRunId = alreadyAttached ? run?.id : undefined;
        const timeline = await getControlTimeline(activeId, { tail: 500 });
        if (disposed) return;
        if (run) syncCanonicalNativeSession(activeId, run.adapter, run.id, timeline.items);
        let reconciledMessages = sessionMessages(activeId);
        let timelineChanged = false;
        const timelineRunIds = new Set(
          timeline.items
            .map((item) => item.run_id)
            .filter((runId): runId is string => Boolean(runId)),
        );
        for (const runId of timelineRunIds) {
          const currentRunMessages = reconciledMessages.filter(
            (message) => message.runId === runId,
          );
          if (
            !shouldReconcileControlRunProjection(
              timeline.items,
              runId,
              currentRunMessages.length > 0,
              attachedRunId,
            )
          ) {
            continue;
          }
          const projected = projectControlRunMessages(timeline.items, runId);
          if (!projected.length) continue;
          setCanonicalPendingInputs((current) => pendingInputsAfterProjection(current, projected));
          if (JSON.stringify(currentRunMessages) === JSON.stringify(projected)) {
            continue;
          }
          reconciledMessages = mergeControlRunMessages(
            reconciledMessages,
            runId,
            projected,
          );
          timelineChanged = true;
        }
        const mailboxMessages = mailboxMessagesFromTimeline(timeline.items);
        if (mailboxMessages.length) {
          reconciledMessages = mergeMailboxMessages(
            reconciledMessages,
            mailboxMessages,
          );
          timelineChanged = true;
        }
        const modelChanges = modelChangeMessagesFromTimeline(timeline.items);
        if (modelChanges.length) {
          const withModelChanges = mergeModelChangeMessages(
            reconciledMessages,
            modelChanges,
          );
          if (JSON.stringify(withModelChanges) !== JSON.stringify(reconciledMessages)) {
            reconciledMessages = withModelChanges;
            timelineChanged = true;
          }
        }
        if (timelineChanged) {
          setMessages(activeId, reconciledMessages, { autoTitle: false });
        }
        if (!run || alreadyAttached) return;
        const store = useSessions.getState();
        controller = claimTurnGeneration({
          sessionId: activeId,
          store,
          generationControllersRef,
        });
        if (!controller) return;
        canonicalRunIdsRef.current.set(activeId, run.id);
        ownedRunId = run.id;
        socketController?.abort();
        socketController = null;
        // An attached run owns the sync loop until it ends. Keep other
        // threads' decisions current on the same visible polling cadence.
        let lastOverviewAt = Date.now();
        let overviewPending = false;
        await pollControlRun(activeId, run.id, controller.signal, (items) => {
          if (disposed) return;
          if (!overviewPending && document.visibilityState !== "hidden" && Date.now() - lastOverviewAt >= 1_500) {
            overviewPending = true;
            lastOverviewAt = Date.now();
            void getControlBootstrap().then((latest) => {
              if (disposed || !controller) return;
              useSessions.getState().upsertScheduledControlThreads(latest.threads);
              useControlAttention.setState(controlAttention(latest));
              setCanonicalQueuedTurns(latest.queued_turns);
            }).catch(() => {
              // The next visible poll retries without interrupting the run.
            }).finally(() => { overviewPending = false; });
          }
          syncCanonicalNativeSession(activeId, run.adapter, run.id, items);
          const projected = projectControlRunMessages(items, run.id);
          if (!projected.length) return;
          setCanonicalPendingInputs((current) => pendingInputsAfterProjection(current, projected));
          const current = sessionMessages(activeId);
          const reconciled = mergeModelChangeMessages(
            mergeControlRunMessages(current, run.id, projected),
            modelChangeMessagesFromTimeline(items),
          );
          setMessages(
            activeId,
            reconciled,
            { autoTitle: projected.some((message) => message.mailboxOrigin) ? false : autoTitleChats },
          );
        });
      } catch {
        // Startup remains usable with an older embedded server; control
        // compatibility is surfaced by the next explicit send.
      } finally {
        if (controller) {
          releaseTurnGeneration({
            sessionId: activeId,
            store: useSessions.getState(),
            generationControllersRef,
          });
        }
        if (
          ownedRunId
          && canonicalRunIdsRef.current.get(activeId) === ownedRunId
        ) {
          canonicalRunIdsRef.current.delete(activeId);
          updateCanonicalActiveRun(activeId, null, ownedRunId);
        }
        controller = null;
        syncPending = false;
        startControlSocket();
        if (!disposed && document.visibilityState !== "hidden") {
          const retryDelay = wakeRequested ? 0 : 1_500;
          wakeRequested = false;
          retryTimer = window.setTimeout(() => {
            retryTimer = null;
            void syncActiveRun();
          }, retryDelay);
        }
      }
    };
    const onVisible = () => {
      if (
        document.visibilityState === "visible" &&
        retryTimer === null &&
        !syncPending
      ) {
        void syncActiveRun();
      }
    };
    let socketController: AbortController | null = null;
    const startControlSocket = () => {
      if (disposed || socketController) return;
      const nextController = new AbortController();
      socketController = nextController;
      void streamControlEvents(nextController.signal, (event) => {
        if (
          event.type !== "sync.required" &&
          event.thread_id &&
          event.thread_id !== activeId
        ) {
          return;
        }
        wakeRequested = true;
        if (document.visibilityState === "hidden" || syncPending) return;
        if (retryTimer !== null) window.clearTimeout(retryTimer);
        retryTimer = window.setTimeout(() => {
          retryTimer = null;
          void syncActiveRun();
        }, 0);
      });
    };
    startControlSocket();
    document.addEventListener("visibilitychange", onVisible);
    void syncActiveRun();
    return () => {
      disposed = true;
      if (retryTimer !== null) window.clearTimeout(retryTimer);
      document.removeEventListener("visibilitychange", onVisible);
      socketController?.abort();
      socketController = null;
      controller?.abort();
    };
  }, [activeId, autoTitleChats, sessionsHydrated, setMessages, updateCanonicalActiveRun]);

  async function loadOlderMessages() {
    const activeSession = useSessions
      .getState()
      .sessions.find((session) => session.id === activeId);
    const beforeIndex = activeSession?.messagesLoadedFrom ?? 0;
    if (
      !inTauri ||
      !activeSession ||
      activeSession.messagesHydrated !== false ||
      beforeIndex <= 0 ||
      olderMessagePageRef.current === activeSession.id
    ) {
      return;
    }
    olderMessagePageRef.current = activeSession.id;
    captureVisibleTranscriptAnchor();
    try {
      const page = await loadSessionMessagePage(
        activeSession.id,
        beforeIndex,
        100,
      );
      const threadHeights = messageRowHeightsRef.current.get(activeSession.id);
      if (threadHeights && page.messages.length > 0) {
        for (const measurement of threadHeights.values()) {
          measurement.index += page.messages.length;
        }
      }
      prependMessagePage(
        activeSession.id,
        page.messages as ChatMessage[],
        page.first_index,
        page.total,
      );
    } finally {
      if (olderMessagePageRef.current === activeSession.id) {
        olderMessagePageRef.current = null;
      }
    }
  }

  function estimatedMessageRowHeight() {
    const heights = messageRowHeightsRef.current.get(activeId);
    if (!heights?.size) return DEFAULT_MESSAGE_ROW_HEIGHT;
    const total = [...heights.values()].reduce(
      (sum, measurement) => sum + measurement.height,
      0,
    );
    return heights.size > 0
      ? Math.min(1_000, Math.max(64, total / heights.size))
      : DEFAULT_MESSAGE_ROW_HEIGHT;
  }

  function knownMessageRowHeights(start: number, end: number): number[] {
    const heights = messageRowHeightsRef.current.get(activeId);
    if (!heights?.size) return [];
    return [...heights.values()]
      .filter((measurement) => measurement.index >= start && measurement.index < end)
      .map((measurement) => measurement.height);
  }

  function updateAutoScrollCoupling() {
    const el = chatScrollRef.current;
    if (!el) return;
    const following = shouldFollowAfterScroll(
      el,
      stickToBottomRef.current,
      lastScrollTopRef.current,
    );
    lastScrollTopRef.current = el.scrollTop;
    stickToBottomRef.current = following;
    setShowJumpToLatest(!following);
    const estimate = estimatedMessageRowHeight();
    const topSpacerHeight = transcriptSpacerHeight(
      messageWindowStart,
      estimate,
      MESSAGE_ROW_GAP,
      knownMessageRowHeights(0, messageWindowStart),
    );
    const bottomSpacerHeight = transcriptSpacerHeight(
      messages.length - messageWindowEnd,
      estimate,
      MESSAGE_ROW_GAP,
      knownMessageRowHeights(messageWindowEnd, messages.length),
    );
    if (el.scrollTop <= topSpacerHeight + 600) {
      if (messageWindowStart > 0) {
        setTranscriptWindowStart(
          Math.max(0, messageWindowStart - MESSAGE_WINDOW_SHIFT),
        );
      } else {
        void loadOlderMessages();
      }
    } else if (
      messageWindowEnd < messages.length &&
      el.scrollTop + el.clientHeight >=
        el.scrollHeight - bottomSpacerHeight - 600
    ) {
      setTranscriptWindowStart(
        Math.min(
          maximumMessageWindowStart,
          messageWindowStart + MESSAGE_WINDOW_SHIFT,
        ),
      );
    }
  }

  useEffect(() => {
    if (modelsLoaded && !model && models[0]?.id) {
      updateThreadSettings(activeId, { model: models[0].id });
    }
  }, [activeId, model, models, modelsLoaded, updateThreadSettings]);

  useLayoutEffect(() => {
    const dock = chatDockRef.current;
    const threadChanged = lastAnimatedThreadIdRef.current !== activeId;
    if (threadChanged) {
      lastAnimatedThreadIdRef.current = activeId;
      emptyDockTopRef.current = null;
      pendingScrollAnchorRef.current = null;
      pendingScrollDeltaRef.current = 0;
      if (enteringMessageIds.length) setEnteringMessageIds([]);
      stickToBottomRef.current = true;
      lastScrollTopRef.current = null;
      setShowJumpToLatest(false);
      if (dock) {
        dock.style.transition = "";
        dock.style.transform = "";
      }
    }
    if (dock) {
      if (messages.length === 0) {
        emptyDockTopRef.current = dock.getBoundingClientRect().top;
        dock.style.transition = "";
        dock.style.transform = "";
      } else if (!threadChanged) {
        const firstTop = emptyDockTopRef.current;
        emptyDockTopRef.current = null;
        const reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
        if (firstTop != null && !reduceMotion) {
          const delta = firstTop - dock.getBoundingClientRect().top;
          if (Math.abs(delta) > 1) {
            const clearDockMotion = () => {
              dock.style.transition = "";
              dock.style.transform = "";
              dock.removeEventListener("transitionend", clearDockMotion);
            };
            dock.style.transition = "none";
            dock.style.transform = `translateY(${delta}px)`;
            dock.getBoundingClientRect();
            dock.style.transition = "transform var(--motion-standard) var(--motion-ease-out)";
            dock.style.transform = "translateY(0)";
            dock.addEventListener("transitionend", clearDockMotion);
          }
        }
      }
    }
    if (restorePendingTranscriptAnchor()) return;
    if (stickToBottomRef.current) scrollToChatBottom();
  }, [activeId, enteringMessageIds.length, messages]);

  useEffect(() => {
    setChatNotice(null);
  }, [activeId]);

  useEffect(() => {
    if (!composerDraft) return;
    setInput(composerDraft.text);
    setChatNotice({
      tone: "info",
      message: "Git action loaded into composer.",
    });
    window.requestAnimationFrame(() => {
      document
        .querySelector<HTMLTextAreaElement>('[data-testid="composer-input"]')
        ?.focus();
    });
    onComposerDraftConsumed?.(composerDraft.id);
  }, [composerDraft, onComposerDraftConsumed]);

  useEffect(() => {
    if (!gitPanelRequest) return;
    if (gitPanelRequest.sessionId && gitPanelRequest.sessionId !== activeId)
      return;
    openGitPanel(gitPanelRequest.view);
  }, [activeId, gitPanelRequest]);

  useEffect(() => {
    if (!mcpManagerRequest) return;
    setMcpOpen(true);
  }, [mcpManagerRequest]);

  useEffect(() => {
    if (!chatSearchRequest) return;
    setChatSearchOpen(true);
  }, [chatSearchRequest]);

  useEffect(() => {
    return () => {
      if (previewCloseTimeoutRef.current != null) {
        window.clearTimeout(previewCloseTimeoutRef.current);
        previewCloseTimeoutRef.current = null;
      }
      if (stopShortcutConfirmTimerRef.current != null) {
        window.clearTimeout(stopShortcutConfirmTimerRef.current);
        stopShortcutConfirmTimerRef.current = null;
      }
    };
  }, []);

  // Keep the server's host working folder in sync with the picked folder, so
  // the read_file/write_file/edit_file/list_dir/shell tools operate within it.
  useEffect(() => {
    let cancelled = false;
    const nextFolder = folder ?? "";
    gitStatusUpdatedAtRef.current = null;
    setGitStatus(null);
    setGitStatusLoading(Boolean(nextFolder.trim()));
    void (async () => {
      const workspaceSet = await setWorkspace(nextFolder);
      if (cancelled) return;
      if (!workspaceSet || !nextFolder.trim()) {
        gitStatusUpdatedAtRef.current = Date.now();
        setGitStatusLoading(false);
        return;
      }
      const nextStatus = await getWorkspaceGitStatus();
      if (cancelled) return;
      gitStatusUpdatedAtRef.current = Date.now();
      setGitStatus(nextStatus);
      setGitStatusLoading(false);
    })();
    return () => {
      cancelled = true;
    };
  }, [folder]);

  // Custom slash commands come from the thread folder and the home folder;
  // refresh them when the folder changes or the window becomes visible again.
  useEffect(() => {
    let cancelled = false;
    const refresh = () => {
      void listCustomSlashCommands(folder).then((commands) => {
        if (!cancelled) setCustomSlashCommands(commands);
      });
    };
    refresh();
    const onVisible = () => {
      if (documentVisible()) refresh();
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      cancelled = true;
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [folder]);

  useEffect(() => {
    if (!folder.trim() || messages.length !== 0) return;
    let cancelled = false;
    async function refreshGitStatusIfStale() {
      if (
        !documentVisible() ||
        !shouldRefreshGitStatus(gitStatusUpdatedAtRef.current, Date.now())
      ) {
        return;
      }
      const nextStatus = await getWorkspaceGitStatus();
      if (cancelled) return;
      gitStatusUpdatedAtRef.current = Date.now();
      if (nextStatus) setGitStatus(nextStatus);
    }
    const timer = window.setInterval(
      () => void refreshGitStatusIfStale(),
      GIT_STATUS_REFRESH_INTERVAL_MS,
    );
    const onVisible = () => void refreshGitStatusIfStale();
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [folder, messages.length]);

  // Keep the server's computer-use gate in sync with the toggle.
  useEffect(() => {
    void setComputerUse(computerUse);
  }, [computerUse]);

  // Keep the server's process-global outbound privacy gate in sync with this thread's selected mode.
  useEffect(() => {
    void setPrivacyMode(privacy);
  }, [privacy]);

  function setPlanModeActive(active: boolean): boolean {
    if (active) {
      setGoalComposerSessions((current) => {
        if (!current[activeId]) return current;
        const next = { ...current };
        delete next[activeId];
        return next;
      });
    }
    void writeCanonicalExecutionSettings(
      activeId,
      { plan_mode: active },
      { planMode: active },
    ).catch(() => {});
    setChatNotice(
      active
        ? {
            tone: "info",
            message: "Plan Mode on. Tools are limited to read-only inspection.",
          }
        : null,
    );
    return true;
  }

  function setGoalComposerModeActive(active: boolean): boolean {
    if (
      active &&
      (goal.status === "running" ||
        goal.status === "waiting_for_worker_approval")
    ) {
      setChatNotice({
        tone: "info",
        message: "A goal is already active. Open its Goal pill to review or pause it.",
      });
      return true;
    }
    setGoalComposerSessions((current) => {
      if (Boolean(current[activeId]) === active) return current;
      const next = { ...current };
      if (active) next[activeId] = true;
      else delete next[activeId];
      return next;
    });
    if (active) {
      void writeCanonicalExecutionSettings(
        activeId,
        { plan_mode: false },
        { planMode: false },
      ).catch(() => {});
    }
    setChatNotice(
      active
        ? {
            tone: "info",
            message: "Goal mode on. Your next prompt becomes the goal objective.",
          }
        : null,
    );
    return true;
  }

  // The context meter is advisory, so it trails stream flushes and typing
  // instead of re-estimating on the urgent render path.
  const tokenEstimateMessages = useDeferredValue(messages);
  const tokenEstimateInput = useDeferredValue(input);
  const tokens = useMemo(() => {
    const fixed: ChatMessage[] = [globalInstructions, instructions]
      .map((content) => content.trim())
      .filter(Boolean)
      .map((content): ChatMessage => ({ role: "system", content }));
    const draft: ChatMessage[] =
      tokenEstimateInput.trim() || pendingAttachments.length
        ? [
            {
              role: "user",
              content: tokenEstimateInput,
              attachments: pendingAttachments,
            },
          ]
        : [];
    return estimateMessagesTokens(
      messagesForModelContext(fixed, [...tokenEstimateMessages, ...draft]),
    );
  }, [
    tokenEstimateMessages,
    tokenEstimateInput,
    globalInstructions,
    instructions,
    pendingAttachments,
  ]);
  const activeContextBudget = useMemo(
    () => modelContextBudget(effectiveModel.trim(), pickerModels),
    [effectiveModel, pickerModels],
  );

  function artifactRevisionChoice(messageIndex: number, artifactIndex: number) {
    return artifactRevisionsByOccurrence.get(
      artifactOccurrenceKey(messageIndex, artifactIndex),
    );
  }

  const latestPreviewSelection = useMemo((): PreviewSelection | null => {
    for (let i = messages.length - 1; i >= 0; i--) {
      const message = messages[i];
      if (message.role !== "assistant") continue;
      const previewDeferred = busy && i === messages.length - 1;
      const localhostUrl = extractLocalhostUrlFromRunTrace(message.run);
      if (localhostUrl) {
        const artifact = localhostPreviewArtifact(localhostUrl);
        return {
          artifact,
          artifacts: [artifact],
          previewDeferred: false,
          autoOpenKey: `${i}\0${message.run?.startedAt ?? ""}\0localhost\0${localhostUrl}`,
        };
      }
      const completed = preferredPreviewArtifact(message.artifacts);
      if (completed) {
        const artifactIndex =
          message.artifacts?.findIndex(
            (artifact) => artifact.id === completed.id,
          ) ?? -1;
        const choice =
          artifactIndex >= 0
            ? artifactRevisionChoice(i, artifactIndex)
            : undefined;
        return {
          artifact: choice?.revision.artifact ?? completed,
          artifacts: choice?.revision.artifacts ??
            message.artifacts ?? [completed],
          revision: choice?.revision,
          revisionGroup: choice?.group,
          previewDeferred,
          autoOpenKey: previewAutoOpenKey(i, message, completed),
        };
      }
      if (i === messages.length - 1 && message.content) {
        const live = extractLivePreviewArtifactFromContent(message.content);
        if (live)
          return {
            artifact: live,
            artifacts: [live],
            previewDeferred,
            autoOpenKey: previewAutoOpenKey(i, message, live),
          };
      }
    }
    return null;
  }, [artifactRevisionsByOccurrence, busy, messages]);

  const latestRuntimePreview = useMemo((): {
    key: string;
    artifacts: ChatArtifact[];
  } | null => {
    if (folder.trim() || busy) return null;
    for (let i = messages.length - 1; i >= 0; i--) {
      const message = messages[i];
      if (message.role !== "assistant" || !message.artifacts?.length) continue;
      if (extractLocalhostUrlFromRunTrace(message.run)) return null;
      const files = previewRuntimeFiles(message.artifacts);
      if (!files.length || !hasPreviewPackageJson(files)) continue;
      return {
        key: `${i}\0${message.run?.startedAt ?? ""}\0${message.artifacts.map((artifact) => artifact.id).join("\0")}`,
        artifacts: [...message.artifacts],
      };
    }
    return null;
  }, [busy, folder, messages]);

  const activeArtifactSelection =
    artifactSelectionsByThreadRef.current.get(activeId) ??
    latestPreviewSelection;

  const matchingPreviewRuntime = useMemo(() => {
    const status = previewStatusFromRuntime(
      activePreviewRuntimeKey,
      activePreviewRuntime,
    );
    return previewStatusMatchesFolder(status, folder)
      ? activePreviewRuntime
      : undefined;
  }, [activePreviewRuntime, activePreviewRuntimeKey, folder]);
  const runtimePreviewSelection = useMemo(
    () => previewSelectionFromRuntime(matchingPreviewRuntime),
    [matchingPreviewRuntime],
  );
  const activeInspectorPreviewSource =
    previewSourcesByThreadRef.current.get(activeId) ??
    (inspectorTab === "code" || activeArtifactSelection
      ? "artifact"
      : runtimePreviewSelection
        ? "app"
        : "url");
  const activeInspectorBrowserSession =
    activeBrowserSession ?? emptyBrowserSession();
  const activeInspectorAppBrowserSession = useSessions(
    (state) => state.previewBrowserSessionsByKey[activePreviewRuntimeKey],
  );

  useEffect(() => {
    const url = previewRuntimeBrowserUrl(matchingPreviewRuntime);
    if (!sessionsHydrated || !url || activeInspectorAppBrowserSession) return;
    setPreviewBrowserSessionByKey(
      activePreviewRuntimeKey,
      appBrowserSessionAtUrl(undefined, url),
    );
  }, [
    activeInspectorAppBrowserSession,
    activePreviewRuntimeKey,
    matchingPreviewRuntime,
    sessionsHydrated,
    setPreviewBrowserSessionByKey,
  ]);

  useEffect(() => {
    const restoreKey = `${activeId}:${sessionsHydrated ? "hydrated" : "initial"}`;
    if (restoredPreviewThreadRef.current === restoreKey) return;
    restoredPreviewThreadRef.current = restoreKey;
    clearPreviewCloseTimer();
    setPreviewPanelClosing(false);
    const restoredArtifact =
      artifactSelectionsByThreadRef.current.get(activeId) ??
      latestPreviewSelection ??
      null;
    if (restoredArtifact)
      artifactSelectionsByThreadRef.current.set(activeId, restoredArtifact);
    setPreviewSelection(restoredArtifact);
    const restoredBrowser = activeBrowserSession ?? emptyBrowserSession();
    if (!activeBrowserSession)
      setSessionBrowserSession(activeId, restoredBrowser);
    const restoredSource =
      previewSourcesByThreadRef.current.get(activeId) ??
      (inspectorTab === "code" || restoredArtifact
        ? "artifact"
        : runtimePreviewSelection
          ? "app"
          : "url");
    previewSourcesByThreadRef.current.set(activeId, restoredSource);
    setPreviewSource(restoredSource);
    setDismissedPreviewKey(
      inspectorOpen ? null : (latestPreviewSelection?.autoOpenKey ?? null),
    );
  }, [activeId, sessionsHydrated]);

  useEffect(() => {
    const openUrl = (threadId: string, value: unknown) => {
      if (typeof value !== "string") return;
      const url = normalizeArtifactBrowserUrl(value);
      if (!url) return;
      const target = useSessions
        .getState()
        .sessions.find((session) => session.id === threadId);
      if (!target) return;
      const current =
        target.browserSession ??
        emptyBrowserSession();
      const tab = emptyBrowserTab(url);
      const next = {
        ...current,
        tabs: [...current.tabs, tab],
        activeTabId: tab.id,
      };
      setSessionBrowserSession(threadId, next);
      previewSourcesByThreadRef.current.set(threadId, "url");
      if (threadId === activeId) {
        setPreviewSource("url");
        setPreviewPanelClosing(false);
      }
      setSessionInspectorTab(threadId, "preview");
      setSessionInspectorOpen(threadId, true);
    };
    const openWindowUrl = (event: Event) =>
      openUrl(activeId, (event as CustomEvent<{ url?: unknown }>).detail?.url);
    let disposed = false;
    let stopListening: () => void = () => undefined;
    void listenForPreviewOpenUrl((request) =>
      openUrl(request.threadId, request.url),
    )
      .then((unlisten) => {
        if (disposed) unlisten();
        else stopListening = unlisten;
      })
      .catch(() => undefined);
    window.addEventListener("milim-open-browser-url", openWindowUrl);
    return () => {
      disposed = true;
      stopListening();
      window.removeEventListener("milim-open-browser-url", openWindowUrl);
    };
  }, [
    activeId,
    setSessionBrowserSession,
    setSessionInspectorOpen,
    setSessionInspectorTab,
  ]);

  useEffect(() => {
    if (
      !latestPreviewSelection ||
      dismissedPreviewKey === latestPreviewSelection.autoOpenKey
    )
      return;
    if (
      !inspectorOpen ||
      inspectorTab === "git" ||
      inspectorTab === "workers" ||
      activeInspectorPreviewSource !== "artifact" ||
      (activeArtifactSelection?.revision != null &&
        activeArtifactSelection.revision.revisionNumber <
          activeArtifactSelection.revision.totalRevisions)
    ) {
      setDismissedPreviewKey(latestPreviewSelection.autoOpenKey ?? null);
      return;
    }
    clearPreviewCloseTimer();
    setPreviewPanelClosing(false);
    artifactSelectionsByThreadRef.current.set(activeId, latestPreviewSelection);
    setPreviewSelection(latestPreviewSelection);
  }, [
    activeId,
    dismissedPreviewKey,
    inspectorOpen,
    inspectorTab,
    latestPreviewSelection,
    latestPreviewSelection?.artifact.content,
    activeInspectorPreviewSource,
    activeArtifactSelection?.revision?.revisionNumber,
    activeArtifactSelection?.revision?.totalRevisions,
  ]);

  async function openGitPanel(view: GitPanelView = "changes") {
    if (!folder.trim() || (gitStatus && !canOpenGitPanel)) return;
    if (inspectorTab === "code" && !(await requestWorkspaceEditorLeave("navigate"))) return;
    rememberInspectorInvoker();
    clearPreviewCloseTimer();
    setPreviewPanelClosing(false);
    setDismissedPreviewKey(latestPreviewSelection?.autoOpenKey ?? null);
    setGitPanelView(view);
    setSessionInspectorTab(activeId, "git");
  }

  function reviewTurnChanges(
    checkpoint: WorkspaceCheckpoint,
    result: WorkspaceGitActionResult,
  ) {
    gitDiffRequestIdRef.current += 1;
    setGitDiffRequest({
      id: gitDiffRequestIdRef.current,
      sessionId: activeId,
      folder: checkpoint.folder,
      checkpoint: checkpoint.ref,
      result,
    });
    openGitPanel();
  }

  async function approveWorkerRun(runId: string) {
    setWorkerActionBusy(true);
    const store = useSessions.getState();
    const pendingRun = store.workerRuns.find((item) => item.run.id === runId);
    approvedWorkerRunsRef.current.add(runId);
    if (pendingRun)
      store.setWorkerRunPending(pendingRun.run.parent_thread_id, runId, true);
    try {
      const record = await startWorkerRun(runId);
      store.upsertWorkerRun(record);
      void maybeResumeAfterWorkerRun(record);
      startWorkerRunEvents(record);
    } catch (error) {
      approvedWorkerRunsRef.current.delete(runId);
      if (pendingRun)
        store.setWorkerRunPending(pendingRun.run.parent_thread_id, runId, false);
      setChatNotice({
        tone: "error",
        message: error instanceof Error ? error.message : String(error),
      });
    } finally {
      setWorkerActionBusy(false);
    }
  }

  async function stopActiveWorkerRun(runId: string) {
    setWorkerActionBusy(true);
    try {
      const store = useSessions.getState();
      const record = store.workerRuns.find((item) => item.run.id === runId);
      approvedWorkerRunsRef.current.delete(runId);
      if (record)
        store.setWorkerRunPending(record.run.parent_thread_id, runId, false);
      store.upsertWorkerRun(await stopWorkerRun(runId));
    } catch (error) {
      setChatNotice({
        tone: "error",
        message: error instanceof Error ? error.message : String(error),
      });
    } finally {
      setWorkerActionBusy(false);
    }
  }

  async function stopOneWorker(runId: string, workerId: string) {
    const result = await stopWorker(runId, workerId);
    const current = useSessions.getState().workerRuns.find((item) => item.run.id === runId);
    if (!current || !result.run) return;
    useSessions.getState().upsertWorkerRun({
      run: result.run,
      workers: current.workers.map((worker) => worker.id === workerId ? result.worker : worker),
    });
  }

  async function retryFailedWorker(runId: string, taskId: string, model?: string) {
    setWorkerActionBusy(true);
    try {
      const record = await retryWorkerTask(runId, taskId, model);
      approvedWorkerRunsRef.current.add(record.run.id);
      useSessions
        .getState()
        .setWorkerRunPending(record.run.parent_thread_id, record.run.id, true);
      useSessions.getState().upsertWorkerRun(record);
      void maybeResumeAfterWorkerRun(record);
      startWorkerRunEvents(record);
    } catch (error) {
      setChatNotice({
        tone: "error",
        message: error instanceof Error ? error.message : String(error),
      });
    } finally {
      setWorkerActionBusy(false);
    }
  }

  async function deleteFinishedWorkerRun(runId: string) {
    setWorkerActionBusy(true);
    try {
      const store = useSessions.getState();
      const record = store.workerRuns.find((item) => item.run.id === runId);
      await deleteWorkerRun(runId);
      approvedWorkerRunsRef.current.delete(runId);
      workerRunEventControllersRef.current.get(runId)?.abort();
      workerRunEventControllersRef.current.delete(runId);
      if (record)
        store.setWorkerRunPending(record.run.parent_thread_id, runId, false);
      store.removeWorkerRun(runId);
      setWorkerFocusRunId("");
    } catch (error) {
      setChatNotice({
        tone: "error",
        message: error instanceof Error ? error.message : String(error),
      });
    } finally {
      setWorkerActionBusy(false);
    }
  }

  async function continueWorkerRunSolo(runId: string) {
    if (busy) return;
    setWorkerActionBusy(true);
    try {
      const store = useSessions.getState();
      const record = store.workerRuns.find((item) => item.run.id === runId);
      approvedWorkerRunsRef.current.delete(runId);
      if (record)
        store.setWorkerRunPending(record.run.parent_thread_id, runId, false);
      store.upsertWorkerRun(await stopWorkerRun(runId));
      const conversation = regenerateTurnConversation(messages);
      if (conversation)
        await runTurnAndDrain(conversation, undefined, {
          delegationPolicyOverride: "off",
        });
    } catch (error) {
      setChatNotice({
        tone: "error",
        message: error instanceof Error ? error.message : String(error),
      });
    } finally {
      setWorkerActionBusy(false);
    }
  }

  function closeGitPanel() {
    clearPreviewCloseTimer();
    if (prefersReducedMotion()) {
      setPreviewPanelClosing(false);
      setSessionInspectorOpen(activeId, false);
      restoreInspectorInvokerFocus();
      return;
    }
    setPreviewPanelClosing(true);
    previewCloseTimeoutRef.current = window.setTimeout(() => {
      const state = useSessions.getState();
      if (inspectorStateForSession(
        state.inspectorByKey,
        state.sessions.find((session) => session.id === activeId),
      ).tab === "git") {
        setSessionInspectorOpen(activeId, false);
      }
      setPreviewPanelClosing(false);
      previewCloseTimeoutRef.current = null;
      restoreInspectorInvokerFocus();
    }, PREVIEW_PANEL_ANIMATION_MS);
  }

  function rememberInspectorInvoker() {
    if (inspectorOpen || typeof document === "undefined") return;
    const active = document.activeElement;
    if (active instanceof HTMLElement) inspectorInvokerRef.current = active;
  }

  function restoreInspectorInvokerFocus() {
    const target = inspectorInvokerRef.current;
    inspectorInvokerRef.current = null;
    window.requestAnimationFrame(() => {
      const fallback = document.querySelector<HTMLElement>(
        '[data-testid="open-artifact-browser"]',
      );
      (target?.isConnected ? target : fallback)?.focus();
    });
  }

  function loadGitActionDraft(text: string) {
    setInput(text);
    setChatNotice({
      tone: "info",
      message: "Git action loaded into composer.",
    });
    focusComposerInput();
  }

  function focusComposerInput() {
    window.requestAnimationFrame(() => {
      document
        .querySelector<HTMLTextAreaElement>('[data-testid="composer-input"]')
        ?.focus();
    });
  }

  function prefillEmptyStarter(prompt: string) {
    setInput(prompt);
    focusComposerInput();
  }

  async function closePreview() {
    if (inspectorTab === "code" && !(await requestWorkspaceEditorLeave("navigate"))) return;
    setDismissedPreviewKey(activeArtifactSelection?.autoOpenKey ?? null);
    if (prefersReducedMotion()) {
      clearPreviewCloseTimer();
      setPreviewPanelClosing(false);
      setSessionInspectorOpen(activeId, false);
      restoreInspectorInvokerFocus();
      return;
    }
    clearPreviewCloseTimer();
    setPreviewPanelClosing(true);
    previewCloseTimeoutRef.current = window.setTimeout(() => {
      setSessionInspectorOpen(activeId, false);
      setPreviewPanelClosing(false);
      previewCloseTimeoutRef.current = null;
      restoreInspectorInvokerFocus();
    }, PREVIEW_PANEL_ANIMATION_MS);
  }

  async function openPreviewArtifact(
    artifact: ChatArtifact,
    artifacts?: readonly ChatArtifact[],
    previewDeferred = false,
    revision?: ArtifactRevision,
  ) {
    if (inspectorTab === "code" && !(await requestWorkspaceEditorLeave("navigate"))) return;
    rememberInspectorInvoker();
    clearPreviewCloseTimer();
    setPreviewPanelClosing(false);
    setDismissedPreviewKey(latestPreviewSelection?.autoOpenKey ?? null);
    const choice = revision
      ? artifactRevisionChoice(revision.messageIndex, revision.artifactIndex)
      : undefined;
    const selection: PreviewSelection = {
      artifact: revision?.artifact ?? artifact,
      artifacts: [
        ...(revision?.artifacts ??
          (artifacts?.length ? artifacts : [artifact])),
      ],
      revision,
      revisionGroup: choice?.group,
      previewDeferred,
    };
    const target = selection.artifact;
    if (target.mime === "text/uri-list") {
      const url = target.content.trim() || null;
      const tab = emptyBrowserTab(url);
      const nextBrowser: InspectorBrowserSession = {
        profileId: `session-${Math.random().toString(36).slice(2)}`,
        tabs: [tab],
        activeTabId: tab.id,
      };
      setSessionBrowserSession(activeId, nextBrowser);
      selectPreviewSource("url");
    } else {
      artifactSelectionsByThreadRef.current.set(activeId, selection);
      setPreviewSelection(selection);
      selectPreviewSource("artifact");
    }
    setSessionInspectorTab(
      activeId,
      isPreviewableArtifact(target) ? "preview" : "code",
    );
  }

  function openAttachment(attachment: ChatAttachment) {
    if (attachment.sourcePath) {
      void openArtifactLocation(attachment.sourcePath).catch((error) =>
        setChatNotice({
          tone: "error",
          message: `Could not open attachment: ${error instanceof Error ? error.message : String(error)}`,
        }),
      );
      return;
    }
    if (attachment.dataUrl) {
      setAttachmentPreview(attachment);
      return;
    }
    if (attachment.content != null) {
      const artifact: ChatArtifact = {
        id: `attachment-${attachment.id}`,
        kind: attachment.mime === "application/json" ? "json" : "text",
        title: attachment.name,
        mime: attachment.mime,
        content: attachment.content,
        size: textBytes(attachment.content),
        filename: attachment.name,
        language: extensionOf(attachment.name) || undefined,
      };
      openPreviewArtifact(artifact, [artifact]);
      return;
    }
    setChatNotice({ tone: "error", message: "Attachment content is unavailable." });
  }

  function openQuickSummarySource(source: QuickSummarySource) {
    if (source.kind === "artifact") {
      const revision = artifactRevisionChoice(
        source.messageIndex,
        source.artifactIndex,
      )?.revision;
      openPreviewArtifact(
        revision?.artifact ?? source.artifact,
        revision?.artifacts ?? source.artifacts,
        false,
        revision,
      );
      return;
    }
    if (source.kind === "memory") {
      setMemoryTarget(source.memory);
      setMemoryOpen(true);
      return;
    }
    openAttachment(source.attachment);
  }

  function selectPreviewSource(source: InspectorPreviewSource) {
    previewSourcesByThreadRef.current.set(activeId, source);
    setPreviewSource(source);
  }

  function updateBrowserSession(session: InspectorBrowserSession) {
    setSessionBrowserSession(activeId, session);
  }

  function updateAppBrowserSession(session: InspectorBrowserSession) {
    setPreviewBrowserSessionByKey(activePreviewRuntimeKey, session);
  }

  function syncAppBrowserSession(url: string | null | undefined) {
    const normalizedUrl = normalizeArtifactBrowserUrl(url ?? "");
    if (!normalizedUrl) return;
    const current = useSessions.getState().previewBrowserSessionsByKey[
      activePreviewRuntimeKey
    ];
    const next = appBrowserSessionAtUrl(current, normalizedUrl);
    if (next !== current)
      setPreviewBrowserSessionByKey(activePreviewRuntimeKey, next);
  }

  function managedPreviewFiles(
    artifacts?: readonly ChatArtifact[],
  ): PreviewAppFile[] {
    const files = previewRuntimeFiles(artifacts);
    if (files.length) return virtualRuntimeFilesWith(files);
    return (
      preparedPreviewFilesByThreadRef.current.get(activeId) ??
      currentVirtualProjectFiles()
    );
  }

  async function preparePreviewRuntimeForArtifacts(
    artifacts?: readonly ChatArtifact[],
  ) {
    const files = folder.trim() ? [] : managedPreviewFiles(artifacts);
    if (!folder.trim() && (!files.length || !hasPreviewPackageJson(files))) {
      setChatNotice({
        tone: "error",
        message: "Preview runtime needs a named package.json artifact.",
      });
      return;
    }
    if (!folder.trim())
      preparedPreviewFilesByThreadRef.current.set(activeId, files);
    selectPreviewSource("app");
    setSessionInspectorTab(activeId, "preview");
    await preflightPreviewRuntime(files);
  }

  async function preflightPreviewRuntime(files?: PreviewAppFile[]) {
    const managedFiles = folder.trim()
      ? undefined
      : (files ??
        preparedPreviewFilesByThreadRef.current.get(activeId) ??
        managedPreviewFiles(latestRuntimePreview?.artifacts));
    if (managedFiles)
      preparedPreviewFilesByThreadRef.current.set(activeId, managedFiles);
    await preflightRuntime(
      folder.trim() ? { cwd: folder } : { files: managedFiles },
    );
  }

  function previewRuntimeRunOptions(): PreviewAppStartOptions | null {
    if (!activePreviewAppPreflight) {
      setChatNotice({
        tone: "info",
        message: "Review the preview commands before running them.",
      });
      return null;
    }
    return folder.trim()
      ? {
          cwd: folder,
          source_fingerprint: activePreviewAppPreflight.source_fingerprint,
        }
      : {
          files: managedPreviewFiles(),
          source_fingerprint: activePreviewAppPreflight.source_fingerprint,
        };
  }

  async function startWorkspaceHtmlPreview(path: string) {
    if (!folder.trim()) return;
    const status = await startStaticRuntime({
      cwd: folder,
      entry_path: path,
    });
    if (!status) return;
    syncAppBrowserSession(status.url);
    selectPreviewSource("app");
    setSessionInspectorTab(activeId, "preview");
  }

  async function startPreviewRuntime() {
    const options = previewRuntimeRunOptions();
    if (!options) return;
    const status = await startRuntime(options);
    if (!status) return;
    syncAppBrowserSession(status.url);
    if (!folder.trim() && options.files?.length)
      upsertVirtualFiles(activeId, options.files);
    selectPreviewSource("app");
    setSessionInspectorTab(activeId, "preview");
  }

  async function stopPreviewRuntime() {
    await stopRuntime();
  }

  async function restartPreviewRuntime() {
    const options = previewRuntimeRunOptions();
    if (!options) return;
    const status = await restartRuntime(options);
    if (status) syncAppBrowserSession(status.url);
    if (status && !folder.trim() && options.files?.length)
      upsertVirtualFiles(activeId, options.files);
  }

  async function openArtifactSidePanel(tab: "preview" | "code" = "preview") {
    const selection =
      activeArtifactSelection ??
      latestPreviewSelection ??
      (tab === "code" && folder.trim() ? blankWorkspaceReviewSelection() : null);
    if (!selection) return;
    if (inspectorTab === "code" && tab !== "code" && !(await requestWorkspaceEditorLeave("navigate"))) return;
    rememberInspectorInvoker();
    clearPreviewCloseTimer();
    setPreviewPanelClosing(false);
    artifactSelectionsByThreadRef.current.set(activeId, selection);
    if (tab === "preview") selectPreviewSource("artifact");
    setSessionInspectorTab(activeId, tab);
    setDismissedPreviewKey(null);
    setPreviewSelection(selection);
  }

  function openSelectedSidePanel() {
    if (inspectorTab === "git" && (canOpenGitPanel || gitPanelChecking)) {
      openGitPanel();
    } else if (inspectorTab === "workers") {
      openWorkersInspector();
    } else if (inspectorTab === "code") {
      openArtifactSidePanel("code");
    } else {
      openPreviewInspector();
    }
  }

  function selectPreviewRevision(revision: ArtifactRevision) {
    const choice = artifactRevisionChoice(
      revision.messageIndex,
      revision.artifactIndex,
    );
    const current = activeArtifactSelection;
    if (!current) return;
    const next = {
      ...current,
      artifact: revision.artifact,
      artifacts: [...revision.artifacts],
      revision,
      revisionGroup: choice?.group ?? current.revisionGroup,
    };
    artifactSelectionsByThreadRef.current.set(activeId, next);
    setPreviewSelection(next);
  }

  const availablePreviewSources: InspectorPreviewSource[] = [
    ...(activeArtifactSelection && isPreviewableArtifact(activeArtifactSelection.artifact)
      ? (["artifact"] as const)
      : []),
    ...(folder.trim() || latestRuntimePreview || activePreviewAppPreflight || activePreviewAppStatus
      ? (["app"] as const)
      : []),
    "url",
  ];
  const visiblePreviewSelection =
    inspectorTab === "code"
      ? (activeArtifactSelection ?? (folder.trim() ? blankWorkspaceReviewSelection() : null))
      : activeInspectorPreviewSource === "artifact"
        ? activeArtifactSelection
        : activeInspectorPreviewSource === "app"
          ? (runtimePreviewSelection ?? blankBrowserPreviewSelection())
          : browserPreviewSelection(activeInspectorBrowserSession);
  const sidePanelVisible = Boolean(
    inspectorOpen &&
    (inspectorTab === "workers"
      ? true
      : inspectorTab === "git"
        ? canShowGitPanel
        : visiblePreviewSelection),
  );
  const contextStacked = contextPanelOpen && chatBodyWidth < CONTEXT_STACK_THRESHOLD;
  const inspectorStacked = sidePanelVisible && chatBodyWidth < INSPECTOR_STACK_THRESHOLD;
  const panelsStacked = contextStacked || inspectorStacked;
  const inspectorDocked = sidePanelVisible && !panelsStacked && !previewPanelOverlay;
  const contextResize = usePaneResize("context", {
    direction: -1,
    // The card may squeeze a docked inspector down to its minimum, never the transcript.
    max: () => maxContextPanelWidth(chatBodyWidth, inspectorDocked),
    targetRef: chatBodyRef,
    cssVar: "--context-panel-width",
    controls: "quick-summary-panel",
    onCollapse: () => setSessionContextPanelOpen(activeId, false),
    onExpand: () => setSessionContextPanelOpen(activeId, true),
    // A docked inspector yields live while the card grows...
    onLiveSize: (width) => {
      if (!inspectorDocked) return;
      chatBodyRef.current?.style.setProperty(
        "--preview-panel-width",
        `${clampPreviewPanelWidth(inspectorResize.preference, chatBodyWidth, width)}px`,
      );
    },
    // ...and returns to its rendered width, which the committed size re-derives.
    onDragEnd: () => {
      if (!inspectorDocked) return;
      chatBodyRef.current?.style.setProperty("--preview-panel-width", `${resolvedPreviewPanelWidth}px`);
    },
  });
  const reservedContextWidth = contextPanelOpen && !contextStacked ? contextResize.size : 0;
  const dockedPreviewPanelWidth = maxPreviewPanelWidth(
    chatBodyWidth,
    reservedContextWidth,
  );
  const inspectorOverlayActive = () =>
    inspectorDragRef.current?.overlayActive ?? previewPanelOverlay;
  const inspectorResize = usePaneResize("inspector", {
    direction: -1,
    min: PREVIEW_PANEL_MIN_WIDTH,
    max: () => maxPreviewPanelWidth(chatBodyWidth, reservedContextWidth, inspectorOverlayActive()),
    targetRef: chatBodyRef,
    cssVar: "--preview-panel-width",
    label: "Resize side panel; keep expanding at the limit to collapse the sidebar, then overlay the transcript",
    valueText: (width) => `${width} pixels, ${inspectorOverlayActive() ? "overlay" : "docked"}`,
    onCollapse: () => {
      if (inspectorTab === "git") closeGitPanel();
      else void closePreview();
    },
    onExpand: () => {
      clearPreviewCloseTimer();
      setPreviewPanelClosing(false);
      setSessionInspectorOpen(activeId, true);
    },
    onDragStart: () => {
      const dockedLimit = maxPreviewPanelWidth(chatBodyWidth, reservedContextWidth);
      const sidebarGain = verticalSidebarOpen
        ? Math.max(0, sidebarWidth - COLLAPSED_SIDEBAR_WIDTH)
        : 0;
      inspectorDragRef.current = {
        sidebarWasOpen: verticalSidebarOpen,
        sidebarAutoCollapsed: false,
        sidebarCollapseBoundary: dockedLimit,
        overlayBoundary: dockedLimit + sidebarGain,
        overlayActive: previewPanelOverlay,
      };
    },
    onDrag: stageInspectorDrag,
    onDragEnd: (width) => {
      const drag = inspectorDragRef.current;
      inspectorDragRef.current = null;
      if (drag?.overlayActive && width <= maxPreviewPanelWidth(chatBodyWidth, reservedContextWidth)) {
        setPreviewPanelOverlay(false);
      }
    },
  });
  const resolvedPreviewPanelWidth = inspectorResize.size;
  const previewPanelStyle = {
    "--preview-panel-width": `${resolvedPreviewPanelWidth}px`,
    "--preview-panel-docked-width": `${dockedPreviewPanelWidth}px`,
    "--context-panel-width": `${contextResize.size}px`,
  } as CSSProperties;
  const inspectorLauncherLabel =
    inspectorTab === "workers"
      ? "Open Workers"
      : inspectorTab === "git"
      ? "Open Git"
      : inspectorTab === "code"
        ? `Open Code: ${activeArtifactSelection?.artifact.filename ?? activeArtifactSelection?.artifact.title ?? "artifact"}`
        : activeInspectorPreviewSource === "artifact"
          ? `Open Preview: ${activeArtifactSelection?.artifact.filename ?? activeArtifactSelection?.artifact.title ?? "artifact"}`
          : activeInspectorPreviewSource === "app"
            ? "Open Preview: App"
            : "Open Preview: URL";
  const previewToolsIntent = Boolean(
    sidePanelVisible &&
      (inspectorTab === "preview" || inspectorTab === "code") &&
      activePreviewSurface?.status === "ready" &&
      activePreviewSurface.capabilities.includes("dom_snapshot"),
  );
  const contextualModelToolIntent = Boolean(
    !planMode &&
      (folder.trim() ||
        sandbox ||
        computerUse ||
        previewToolsIntent ||
        looksLikeMcpToolRequest(input, composerTools) ||
        looksLikeScheduleRequest(input) ||
        (memory && looksLikeMemoryWriteRequest(input))),
  );
  const modelToolIntent = contextualModelToolIntent || Boolean(!planMode && activeAgentId != null);

  function hotSwapAssessment(target: ModelInfo): HotSwapAssessment {
    return assessHotSwap({
      currentModel: model,
      target,
      models: pickerModels,
      providers,
      session: useSessions
        .getState()
        .sessions.find((session) => session.id === activeId) ?? {
        messages,
        accountRuntime: undefined,
      },
      toolRequired: contextualModelToolIntent || Boolean(activeAgentId && activeAgent?.tool_mode !== "none"),
    });
  }

  async function prepareRetryWithModel(
    targetModel: string,
    messageIndex: number,
  ): Promise<void> {
    const selectedAssistant = messages[messageIndex];
    if (selectedAssistant?.role !== "assistant") return;
    let source: Session;
    let sourceMessageIndex: number;
    try {
      source = await completeSessionForExport(activeId);
      sourceMessageIndex = canonicalMessageIndex(source.messages, selectedAssistant);
      if (sourceMessageIndex < 0) throw new Error("The selected reply is no longer in this thread. Reload and retry.");
    } catch (error) {
      setChatNotice({ tone: "error", message: `Could not prepare retry: ${error instanceof Error ? error.message : String(error)}` });
      return;
    }
    const assistant = source.messages[sourceMessageIndex];
    let userIndex = sourceMessageIndex - 1;
    while (userIndex >= 0 && source.messages[userIndex].role !== "user") userIndex -= 1;
    const userMessage = source.messages[userIndex];
    if (userIndex < 0 || !userMessage) return;

    let retryFolder = "";
    const originalFolder = source.settings?.folder?.trim() ?? "";
    const readOnlyTurn = Boolean(assistant.plan);
    if (originalFolder && !readOnlyTurn) {
      if (!assistant.workspaceCheckpoint) {
        setChatNotice({
          tone: "error",
          message: "Clean Retry requires a Git workspace checkpoint for this turn.",
        });
        return;
      }
      try {
        await setWorkspace(originalFolder);
        const result = await runWorkspaceGitAction("create_retry_worktree", {
          checkpoint: assistant.workspaceCheckpoint.ref,
        });
        if (!result.ok || !result.worktree) throw new Error(result.message);
        retryFolder = result.worktree;
      } catch (error) {
        setChatNotice({
          tone: "error",
          message: `Retry workspace failed: ${error instanceof Error ? error.message : String(error)}`,
        });
        return;
      }
    }

    let forkedId: string | null;
    try {
      forkedId = await branchCanonicalSession(activeId, branchBoundary(source.messages[userIndex - 1]), {
        model: targetModel,
        ...(retryFolder ? { folder: retryFolder } : {}),
      }, activeId);
    } catch (error) {
      setChatNotice({ tone: "error", message: `Could not branch retry: ${error instanceof Error ? error.message : String(error)}` });
      return;
    }
    if (!forkedId) return;
    if (retryFolder && assistant.workspaceCheckpoint) {
      useSessions.getState().setRetryWorkspace(forkedId, {
        sourceSessionId: activeId,
        sourceMessageId: assistant.id,
        originalFolder,
        worktreeFolder: retryFolder,
        baseCheckpoint: assistant.workspaceCheckpoint.ref,
        createdAt: Date.now(),
      });
    }
    updateSessionComposerState(forkedId, () => ({ text: userMessage.content, attachments: userMessage.attachments ? [...userMessage.attachments] : [] }));
    setBatonRequest(null);
    if (useSessions.getState().activeId === forkedId) {
      setChatNotice({ tone: "info", message: "Retry prepared in an isolated thread." });
      focusComposer();
    }
  }

  function commitHotSwap(
    target: ModelInfo,
    action: HotSwapAction,
    messageIndex?: number,
    nativeSessionMode?: NativeSessionMode,
    fixDraft?: string,
  ) {
    // The route includes the runtime prefix that native usage metrics omit.
    const fromModel = model;
    const kind = target.id.startsWith("codex:")
      ? "codex"
      : target.id.startsWith("claude:")
        ? "claude"
        : target.id.startsWith("opencode:")
          ? "opencode"
          : target.id.startsWith("pi:")
            ? "pi"
          : null;
    if (kind && nativeSessionMode === "fresh") {
      useSessions.getState().clearAccountRuntimeKind(activeId, kind);
    } else if (kind && nativeSessionMode === "resume") {
      const runtime = useSessions.getState().sessions.find((item) => item.id === activeId)?.accountRuntime;
      if (kind === "codex" && runtime?.codexThreadId && !runtime.codexLastSyncedMessageId) {
        useSessions.getState().setAccountRuntime(activeId, {
          codexLastSyncedMessageId: "__milim_hot_swap_full__",
        });
      } else if (kind === "claude" && runtime?.claudeSessionId && !runtime.claudeLastSyncedMessageId) {
        useSessions.getState().setAccountRuntime(activeId, {
          claudeLastSyncedMessageId: "__milim_hot_swap_full__",
        });
      } else if (kind === "opencode" && runtime?.opencodeSessionId && !runtime.opencodeLastSyncedMessageId) {
        useSessions.getState().setAccountRuntime(activeId, {
          opencodeLastSyncedMessageId: "__milim_hot_swap_full__",
        });
      } else if (kind === "pi" && runtime?.piSessionId && !runtime.piLastSyncedMessageId) {
        useSessions.getState().setAccountRuntime(activeId, {
          piLastSyncedMessageId: "__milim_hot_swap_full__",
        });
      }
    }
    if (action === "retry" && messageIndex != null) {
      void prepareRetryWithModel(target.id, messageIndex);
      return;
    }
    setBatonRequest(null);
    return writeCanonicalThreadModel(activeId, target.id)
      .then(() => {
        updateThreadSettings(activeId, { model: target.id });
        if (action === "continue" || action === "review") {
          useSessions.getState().setPendingHotSwap(activeId, {
            fromModel,
            toModel: target.id,
            action,
            nativeSessionMode,
            sourceMessageId:
              messageIndex == null ? undefined : messages[messageIndex]?.id,
            createdAt: Date.now(),
          });
        }
        const draft = fixDraft ?? (action === "review"
          ? HOT_SWAP_REVIEW_PROMPT
          : action === "continue" ? HOT_SWAP_CONTINUE_PROMPT : undefined);
        if (draft) {
          setInput((current) => current ? `${draft}\n\n${current}` : draft);
          if (useSessions.getState().activeId === activeId) focusComposer();
        }
      })
      .catch((error) =>
        setChatNotice({
          tone: "error",
          message: `milim could not save this model selection: ${error instanceof Error ? error.message : String(error)}`,
        }),
      );
  }

  function requestHotSwap(
    selection: ModelPickerSelection,
    action: HotSwapAction = "switch",
    messageIndex?: number,
    fixDraft?: string,
  ) {
    if (busy || compactionInFlightRef.current || activeWorker) {
      setChatNotice({ tone: "warning", message: "Wait for the current model-controlled work to finish before switching." });
      return;
    }
    const target = pickerModels.find((item) => item.id === selection.model);
    if (!target) {
      setChatNotice({ tone: "error", message: `Model not found: ${selection.model}` });
      return;
    }
    if (target.capabilities?.imageOutput || target.capabilities?.videoOutput || target.capabilities?.musicOutput) {
      if (action === "switch" && !fixDraft) commitHotSwap(target, action, messageIndex);
      return;
    }
    const assessment = hotSwapAssessment(target);
    if (assessment.requiresConfirmation) {
      setBatonRequest(null);
      setHotSwapPreflight({ action, messageIndex, target, assessment, fixDraft });
      return;
    }
    commitHotSwap(target, action, messageIndex, undefined, fixDraft);
  }

  async function applyRetryWorkspace() {
    const retry = activeRetryWorkspace;
    if (!retry || busy) return;
    if (!(await confirmApp({
      title: "Apply retry changes?",
      message: `Apply this retry diff to the original workspace?\n\n${retry.originalFolder}`,
      confirmLabel: "Apply changes",
    }))) return;
    try {
      await setWorkspace(retry.originalFolder);
      const result = await runWorkspaceGitAction("apply_retry_worktree", {
        checkpoint: retry.baseCheckpoint,
        worktree: retry.worktreeFolder,
      });
      await setWorkspace(retry.worktreeFolder);
      if (!result.ok) {
        const conflicts = result.conflicts?.length
          ? ` Conflicting paths: ${result.conflicts.join(", ")}`
          : "";
        throw new Error(`${result.message}${conflicts}`);
      }
      useSessions.getState().setRetryWorkspace(activeId, {
        ...retry,
        adoptedAt: Date.now(),
        applyUndoCheckpoint: result.undo_checkpoint,
      });
      setChatNotice({ tone: "info", message: result.message });
    } catch (error) {
      await setWorkspace(retry.worktreeFolder).catch(() => undefined);
      setChatNotice({
        tone: "error",
        message: error instanceof Error ? error.message : String(error),
      });
    }
  }

  async function discardRetryWorkspace() {
    const retry = activeRetryWorkspace;
    if (!retry || busy) return;
    if (!(await confirmApp({
      title: retry.comparisonModel ? "Discard candidate?" : "Discard retry worktree?",
      message: "Remove this thread and its isolated worktree, including all local changes?",
      confirmLabel: "Discard",
      tone: "danger",
    }))) return;
    try {
      const result = await runWorkspaceGitAction("remove_retry_worktree", {
        folder: retry.originalFolder,
        worktree: retry.worktreeFolder,
      });
      if (!result.ok) throw new Error(result.message);
      useSessions.getState().remove(activeId);
      setChatNotice({ tone: "info", message: "Isolated worktree discarded." });
    } catch (error) {
      setChatNotice({
        tone: "error",
        message: error instanceof Error ? error.message : String(error),
      });
    }
  }
  const sidePanelAlreadyOpen =
    sidePanelOpenRef.current && sidePanelVisible && !previewPanelClosing;

  useEffect(() => {
    if (!sidePanelVisible || previewPanelClosing) {
      sidePanelOpenRef.current = false;
      return;
    }
    const timer = window.setTimeout(() => {
      sidePanelOpenRef.current = true;
    }, PREVIEW_PANEL_ANIMATION_MS);
    return () => window.clearTimeout(timer);
  }, [previewPanelClosing, sidePanelVisible]);

  useEffect(() => {
    if (
      contextPanelOpen &&
      sidePanelVisible &&
      chatBodyWidth < CONCURRENT_PANEL_THRESHOLD
    ) {
      setSessionContextPanelOpen(activeId, false);
    }
  }, [activeId, chatBodyWidth, contextPanelOpen, setSessionContextPanelOpen, sidePanelVisible]);

  useEffect(() => {
    setPreviewPanelOverlay(false);
    if (inspectorDragRef.current) {
      inspectorDragRef.current.overlayActive = false;
    }
  }, [activeId]);

  useEffect(() => {
    if (sidePanelVisible && !panelsStacked) return;
    setPreviewPanelOverlay(false);
    if (inspectorDragRef.current) {
      inspectorDragRef.current.overlayActive = false;
    }
  }, [panelsStacked, sidePanelVisible]);

  useEffect(() => {
    if (
      previewPanelOverlay &&
      !inspectorDragRef.current &&
      inspectorResize.preference <= dockedPreviewPanelWidth
    ) {
      setPreviewPanelOverlay(false);
    }
  }, [dockedPreviewPanelWidth, inspectorResize.preference, previewPanelOverlay]);

  // Keep a still pointer's drag target as the sidebar animates out of the way.
  useEffect(() => {
    inspectorResize.reapply();
  }, [chatBodyWidth, reservedContextWidth]);

  const liveWorkerRunId =
    activeWorkerRun?.run.status === "proposed" ||
    activeWorkerRun?.run.status === "running"
      ? activeWorkerRun.run.id
      : null;
  useEffect(() => {
    if (liveWorkerRunId) openWorkersInspector(liveWorkerRunId);
  }, [activeId, liveWorkerRunId]);

  useEffect(() => {
    if (
      !sidePanelVisible ||
      (inspectorTab !== "preview" && inspectorTab !== "code")
    ) setActivePreviewSurface(null);
  }, [inspectorTab, sidePanelVisible]);

  async function openWorkersInspector(runId?: string, settings = false) {
    if (inspectorTab === "code" && !(await requestWorkspaceEditorLeave("navigate"))) return;
    rememberInspectorInvoker();
    clearPreviewCloseTimer();
    setPreviewPanelClosing(false);
    setWorkerFocusRunId(runId ?? "");
    if (settings) setWorkerSettingsOpen(true);
    setSessionInspectorTab(activeId, "workers");
  }

  async function openContextPanel() {
    if (chatBodyWidth < CONCURRENT_PANEL_THRESHOLD && inspectorOpen) {
      if (inspectorTab === "code" && !(await requestWorkspaceEditorLeave("navigate"))) return;
      clearPreviewCloseTimer();
      setPreviewPanelClosing(false);
      setSessionInspectorOpen(activeId, false);
    }
    setSessionContextPanelOpen(activeId, true);
  }

  function closeContextPanel() {
    setSessionContextPanelOpen(activeId, false);
    window.requestAnimationFrame(() => contextLauncherRef.current?.focus());
  }

  function resizePreviewPanel(width: number, overlay = previewPanelOverlay) {
    setPaneSize(
      "inspector",
      clampPreviewPanelWidth(width, chatBodyWidth, reservedContextWidth, overlay),
    );
  }

  function stageInspectorDrag(width: number) {
    const drag = inspectorDragRef.current;
    if (!drag) return;
    if (drag.overlayActive && width <= drag.overlayBoundary) {
      drag.overlayActive = false;
      setPreviewPanelOverlay(false);
    }
    if (
      drag.sidebarWasOpen &&
      drag.sidebarAutoCollapsed &&
      width <= drag.sidebarCollapseBoundary
    ) {
      drag.sidebarAutoCollapsed = false;
      setSidebarOpen(true);
    } else if (
      drag.sidebarWasOpen &&
      !drag.sidebarAutoCollapsed &&
      width >= drag.sidebarCollapseBoundary + PREVIEW_PANEL_STAGE_OVERSHOOT
    ) {
      drag.sidebarAutoCollapsed = true;
      setSidebarOpen(false);
    }
    if (
      !drag.overlayActive &&
      (!drag.sidebarWasOpen || drag.sidebarAutoCollapsed) &&
      width >= drag.overlayBoundary + PREVIEW_PANEL_STAGE_OVERSHOOT
    ) {
      drag.overlayActive = true;
      setPreviewPanelOverlay(true);
    }
  }

  // Extends the shared keyboard contract with the same progressive stages as
  // dragging: grow docked, then collapse the sidebar, then overlay.
  function resizePreviewWithKeyboard(event: KeyboardEvent<HTMLDivElement>) {
    const step = paneKeyboardStep(event);
    if (event.key === "ArrowLeft") {
      event.preventDefault();
      if (previewPanelOverlay) {
        resizePreviewPanel(resolvedPreviewPanelWidth + step, true);
      } else if (resolvedPreviewPanelWidth < dockedPreviewPanelWidth) {
        resizePreviewPanel(resolvedPreviewPanelWidth + step, false);
      } else if (verticalSidebarOpen) {
        setSidebarOpen(false);
      } else {
        setPreviewPanelOverlay(true);
        resizePreviewPanel(resolvedPreviewPanelWidth + step, true);
      }
    } else if (event.key === "ArrowRight") {
      event.preventDefault();
      const nextWidth = resolvedPreviewPanelWidth - step;
      if (previewPanelOverlay && nextWidth <= dockedPreviewPanelWidth) {
        setPreviewPanelOverlay(false);
        resizePreviewPanel(dockedPreviewPanelWidth, false);
      } else {
        resizePreviewPanel(nextWidth, previewPanelOverlay);
      }
    } else if (event.key === "Home") {
      event.preventDefault();
      setPreviewPanelOverlay(false);
      resizePreviewPanel(PREVIEW_PANEL_MIN_WIDTH, false);
    } else if (event.key === "Enter") {
      event.preventDefault();
      resetPreviewPanelWidth();
    } else {
      inspectorResize.handleProps.onKeyDown(event);
    }
  }

  function resetPreviewPanelWidth() {
    setPreviewPanelOverlay(false);
    inspectorResize.reset();
  }

  function writeCanonicalThreadModel(
    sessionId: string,
    nextModel: string,
    reasoningEffort?: ReasoningEffort,
  ): Promise<void> {
    const model = nextModel.trim();
    const signature = `${model}\0${reasoningEffort ?? ""}`;
    const current = canonicalModelWritesRef.current.get(sessionId);
    if (current?.signature === signature) return current.promise;
    const previous = current?.promise.catch(() => undefined) ?? Promise.resolve();
    const promise = previous.then(async () => {
      await flushDeferredUserStateWrites("milim.sessions");
      const apply = () => sendControlCommand({
          command_id: createControlCommandId(),
          kind: "thread.set_model",
          thread_id: sessionId,
          payload: {
            model,
            ...(reasoningEffort ? { reasoning_effort: reasoningEffort } : {}),
          },
        });
      let result = await apply();
      if (
        result.status === "failed" &&
        /(?:model )?not found: thread\b/i.test(result.message ?? "")
      ) {
        await flushDeferredUserStateWrites("milim.sessions");
        result = await apply();
      }
      if (result.status !== "applied") {
        throw new Error(result.message || `Model synchronization ${result.status}.`);
      }
      canonicalThreadModelsRef.current.set(sessionId, model);
      try {
        const timeline = await getControlTimeline(sessionId, { tail: 500 });
        const changes = modelChangeMessagesFromTimeline(timeline.items);
        if (changes.length) {
          const currentMessages = sessionMessages(sessionId);
          const reconciled = mergeModelChangeMessages(currentMessages, changes);
          if (JSON.stringify(reconciled) !== JSON.stringify(currentMessages)) {
            setMessages(sessionId, reconciled, { autoTitle: false });
          }
        }
      } catch {
        // The command is already durable. Startup and socket reconciliation
        // will retry the timeline read without reverting the model selection.
      }
    });
    canonicalModelWritesRef.current.set(sessionId, { signature, promise });
    const clear = () => {
      if (canonicalModelWritesRef.current.get(sessionId)?.promise === promise) {
        canonicalModelWritesRef.current.delete(sessionId);
      }
    };
    void promise.then(clear, clear);
    return promise;
  }

  async function writeCanonicalExecutionSettings(
    sessionId: string,
    payload: Record<string, string | boolean | null>,
    patch: ThreadSettingsPatch,
  ): Promise<void> {
    const previous = canonicalThreadMutationWritesRef.current.get(sessionId)?.catch(() => undefined)
      ?? Promise.resolve();
    const promise = previous.then(async () => {
      await syncCanonicalExecutionSettings(sessionId, payload);
      updateThreadSettings(sessionId, patch);
    }).catch((error) => {
      const message = error instanceof Error ? error.message : String(error);
      setChatNotice({ tone: "error", message });
      throw error;
    });
    canonicalThreadMutationWritesRef.current.set(sessionId, promise);
    void promise.finally(() => {
      if (canonicalThreadMutationWritesRef.current.get(sessionId) === promise) {
        canonicalThreadMutationWritesRef.current.delete(sessionId);
      }
    }).catch(() => {});
    await promise;
  }

  /**
   * Which signed-in account of one account runtime this thread uses. The
   * canonical store owns it, so the thread's next turn resolves against the
   * value Rust accepted rather than an optimistic local one.
   */
  async function writeCanonicalAccountProfile(
    sessionId: string,
    runtime: string,
    profileId: string | null,
  ): Promise<void> {
    const previous = canonicalThreadMutationWritesRef.current.get(sessionId)?.catch(() => undefined)
      ?? Promise.resolve();
    const promise = previous.then(async () => {
      await syncCanonicalAccountProfile(sessionId, runtime, profileId);
      updateThreadSettings(sessionId, {
        accountProfiles: withAccountProfile(
          useSessions.getState().sessions.find((s) => s.id === sessionId)?.settings
            ?.accountProfiles,
          runtime,
          profileId,
        ),
      });
    }).catch((error) => {
      const message = error instanceof Error ? error.message : String(error);
      setChatNotice({ tone: "error", message });
      throw error;
    });
    canonicalThreadMutationWritesRef.current.set(sessionId, promise);
    void promise.finally(() => {
      if (canonicalThreadMutationWritesRef.current.get(sessionId) === promise) {
        canonicalThreadMutationWritesRef.current.delete(sessionId);
      }
    }).catch(() => {});
    await promise;
  }

  async function writeCanonicalThreadAgent(
    sessionId: string,
    agentId: string | null,
  ): Promise<void> {
    const previous = canonicalThreadMutationWritesRef.current.get(sessionId)?.catch(() => undefined)
      ?? Promise.resolve();
    const promise = previous.then(async () => {
      await syncCanonicalThreadAgent(sessionId, agentId);
      updateThreadSettings(sessionId, { activeAgentId: agentId });
    }).catch((error) => {
      const message = error instanceof Error ? error.message : String(error);
      setChatNotice({ tone: "error", message });
      throw error;
    });
    canonicalThreadMutationWritesRef.current.set(sessionId, promise);
    void promise.finally(() => {
      if (canonicalThreadMutationWritesRef.current.get(sessionId) === promise) {
        canonicalThreadMutationWritesRef.current.delete(sessionId);
      }
    }).catch(() => {});
    await promise;
  }

  function requireChatModel(): string | null {
    const selected = effectiveModel.trim();
    if (selected) {
      const runtime = accountRuntimeKind(selected);
      if (!runtime || accountRuntimeEnabled[runtime]) return selected;
      setChatNotice({
        tone: "error",
        message: `${runtime === "claude" ? "Claude CLI" : runtime === "opencode" ? "OpenCode" : runtime === "pi" ? "Pi" : "Codex"} is disabled in Providers.`,
      });
      setProvidersTarget({ view: "runtime", runtime });
      setProvidersOpen(true);
      return null;
    }
    setChatNotice({
      tone: "error",
      message:
        "Choose a model before sending. Add Ollama, LM Studio, or another provider in Providers.",
    });
    setProvidersOpen(true);
    return null;
  }

  function sessionMessages(
    sessionId: string,
    fallback: ChatMessage[] = [],
  ): ChatMessage[] {
    return (
      useSessions
        .getState()
        .sessions.find((session) => session.id === sessionId)?.messages ??
      fallback
    );
  }

  async function maybeGenerateAiThreadTitle(
    sessionId: string,
    turnModel: string,
  ): Promise<void> {
    const prefs = useUiPreferences.getState();
    if (!prefs.autoTitleChats || !prefs.aiThreadNames) return;
    const store = useSessions.getState();
    const session = store.sessions.find((item) => item.id === sessionId);
    if (
      !session ||
      session.messages.filter((message) => message.role === "user").length !== 1
    )
      return;
    const titleSettings = store.getSettings(sessionId);
    const titleToolContext: AgentToolContext = {
      workspace: titleSettings.folder.trim() || null,
      privacy_mode: titleSettings.privacy,
    };
    if (!shouldReplaceThreadTitle(session.title, session.messages)) return;
    const namingModel = (prefs.aiThreadNameModel || turnModel).trim();
    const namingModelInfo = pickerModels.find(
      (item) => item.id === namingModel,
    );
    if (!isThreadNamingModel(namingModelInfo ?? namingModel)) {
      console.info(
        "AI thread naming skipped: choose a provider chat model for Codex, Claude, or media chats.",
      );
      return;
    }
    const firstUser = session.messages.find(
      (message) => message.role === "user",
    );
    const firstAssistant = session.messages.find(
      (message) => message.role === "assistant" && message.content.trim(),
    );
    if (!firstUser || !firstAssistant) return;
    store.setSessionActivityBusy(sessionId, true);
    let rawTitle: string;
    try {
      rawTitle = await completeChat(
        namingModel,
        [
          { role: "system", content: AI_THREAD_TITLE_SYSTEM_PROMPT },
          {
            role: "user",
            content: [
              `User: ${compactText(wireMessageContent(firstUser), 700)}`,
              `Assistant: ${compactText(firstAssistant.content, 700)}`,
            ].join("\n"),
          },
        ],
        {
          maxTokens: 16,
          temperature: 0,
          toolContext: titleToolContext,
        },
      );
    } catch (error) {
      console.warn(
        `AI thread naming failed: ${error instanceof Error ? error.message : String(error)}`,
      );
      return;
    } finally {
      useSessions.getState().setSessionActivityBusy(sessionId, false);
    }
    const title = sanitizeAiThreadTitle(rawTitle);
    if (!title) {
      console.info(
        "AI thread naming skipped: model returned an unusable title.",
      );
      return;
    }
    const latest = useSessions
      .getState()
      .sessions.find((item) => item.id === sessionId);
    if (
      latest &&
      latest.messages.filter((message) => message.role === "user").length ===
        1 &&
      shouldReplaceThreadTitle(latest.title, latest.messages)
    ) {
      useSessions.getState().rename(sessionId, title);
    }
  }

  async function createCompactionCheckpoint(
    sessionId: string,
    sourceMessages: ChatMessage[],
    model: string,
    options: {
      auto: boolean;
      folder: string;
      toolContext: AgentToolContext;
      reasoningEffort: ReasoningEffort;
      signal?: AbortSignal;
    },
  ): Promise<ChatMessage> {
    const sourceContext = messagesForModelContext([], sourceMessages);
    if (!sourceContext.some((message) => wireMessageContent(message).trim())) {
      throw new Error("There is no thread context to compact.");
    }
    const baseline = summarizeThreadMetricsBreakdown(sourceMessages).lifetime;
    const harness = utilityHarnessForModel(model);
    const accountProfileId = accountProfileForModel(
      useSessions.getState().getSettings(sessionId).accountProfiles,
      model,
    );
    const summaryStartedAt = Date.now();
    const selectedProvider = providers.find(
      (item) => providerOwnsModel(item, model),
    );
    const provider = harness
      ? UTILITY_HARNESS_PROVIDER_LABELS[harness.id]
      : selectedProvider?.name;
    const summaryReasoningEffort =
      compactionSummaryReasoningEffort(selectedProvider);
    let usage: TokenUsage | undefined;
    let costUsd: number | undefined;
    let costSource: "provider" | "estimate" | "mixed" | undefined;
    let lastError = "Compaction failed.";

    for (let attempt = 0; attempt < 2; attempt += 1) {
      const retry = attempt > 0;
      const outputCapTokens = compactionSummaryOutputCap(
        model,
        pickerModels,
        retry,
      );
      const promptMessages = compactionSummaryMessages(
        sourceMessages,
        model,
        pickerModels,
        { retry, outputCapTokens },
      );
      let summary: CompactionSummaryResult;
      if (harness) {
        const ready = await ensureAccountRuntime(harness.id);
        if (!ready.ok) throw new Error(ready.message);
        summary = await summarizeWithHarness(
          harness,
          promptMessages,
          options.folder,
          options.reasoningEffort,
          options.toolContext,
          accountProfileId,
          options.signal,
        );
      } else {
        const completion = await completeChatWithMetrics(
          model,
          promptMessages,
          {
            maxTokens: outputCapTokens,
            temperature: 0,
            reasoningEffort: summaryReasoningEffort,
            signal: options.signal,
            toolContext: options.toolContext,
          },
        );
        const estimated = costSnapshotForAmount(
          estimateResponseCostUsd(model, completion.usage, providers),
          "estimate",
        );
        summary = {
          content: completion.content,
          usage: completion.usage,
          finishReason: completion.finishReason,
          costUsd: estimated?.costUsd,
          costSource: estimated?.costSource,
        };
      }

      usage = mergeTokenUsage(usage, summary.usage);
      if (typeof summary.costUsd === "number") {
        costUsd = (costUsd ?? 0) + summary.costUsd;
        if (summary.costSource) {
          costSource = combineCostSources(costSource, summary.costSource);
        }
      }

      const clean = summary.content.trim();
      const validationError = validateCompactionCheckpointSummary(clean, {
        finishReason: summary.finishReason,
        model,
        models: pickerModels,
        sourceMessages,
      });
      if (!validationError) {
        return checkpointMessage(clean, {
          auto: options.auto,
          sourceTokens: estimateMessagesTokens(sourceContext),
          baseline,
          summaryMetrics: {
            model,
            provider,
            durationMs: Date.now() - summaryStartedAt,
            usage,
            costUsd,
            costSource,
          },
        });
      }
      lastError = validationError;
    }

    throw new Error(lastError);
  }

  function ensureAccountRuntime(
    id: UtilityHarness["id"],
  ): Promise<AccountRuntimeReady> {
    switch (id) {
      case "codex":
        return ensureCodexAccount();
      case "claude":
        return ensureClaudeAccount();
      case "opencode":
        return ensureOpenCodeAccount();
      case "pi":
        return ensurePiAccount();
    }
  }

  async function summarizeWithHarness(
    harness: UtilityHarness,
    promptMessages: ChatMessage[],
    folder: string,
    reasoningEffort: ReasoningEffort,
    toolContext: AgentToolContext,
    accountProfileId: string | undefined,
    signal?: AbortSignal,
  ): Promise<CompactionSummaryResult> {
    const runtimeInput = accountRuntimeInputFromMessages(promptMessages);
    return await collectHarnessUtilityRun(
      harness.id,
      {
        model: harness.model,
        prompt: runtimeInput.prompt,
        cwd: folder.trim() || undefined,
        // OpenCode has no reasoning-effort control.
        ...(harness.id === "opencode"
          ? {}
          : { reasoning_effort: reasoningEffort }),
        images: runtimeInput.images,
        persist_session: false,
        tool_approval_policy: "guarded",
        tool_approval_grant: false,
        plan_mode: true,
        milim_context: utilityAccountRuntimeMilimContext({
          toolContext,
          toolApproval: "guarded",
          planMode: true,
        }),
      },
      // A side call bills a subscription, so it uses the same account as
      // this chat's turns rather than the runtime's default.
      { accountProfileId, signal },
    );
  }

  async function compactThreadManually() {
    if (busy || compactionInFlightRef.current) {
      setChatNotice({
        tone: "info",
        message: "Wait for the current run to finish before compacting.",
      });
      return;
    }
    if (activeMediaTarget) {
      setChatNotice({
        tone: "error",
        message: "Switch to a chat model before compacting context.",
      });
      return;
    }
    const selectedModel = requireChatModel();
    if (!selectedModel) return;
    const targetSessionId = activeId;
    const sessionsStore = useSessions.getState();
    const targetSettings = sessionsStore.getSettings(targetSessionId);
    const toolContext: AgentToolContext = {
      workspace: targetSettings.folder.trim() || null,
      privacy_mode: targetSettings.privacy,
    };
    const currentMessages =
      sessionsStore.sessions.find((session) => session.id === targetSessionId)
        ?.messages ?? messages;
    if (!currentMessages.length) {
      setChatNotice({
        tone: "info",
        message: "There is no thread context to compact.",
      });
      return;
    }
    compactionInFlightRef.current = true;
    useSessions.getState().setSessionActivityBusy(targetSessionId, true);
    setChatNotice({ tone: "info", message: "Compacting thread context..." });
    try {
      const reasoningEffort = reasoningEffortForThread(
        targetSettings.reasoningEffortOverrides,
        useSettings.getState().reasoningEffortByModel,
        selectedModel,
        pickerModels,
      );
      const split = splitCompactionTail(
        currentMessages,
        selectedModel,
        pickerModels,
      );
      const checkpoint = await createCompactionCheckpoint(
        targetSessionId,
        split.head,
        selectedModel,
        {
          auto: false,
          folder: targetSettings.folder,
          toolContext,
          reasoningEffort,
        },
      );
      const store = useSessions.getState();
      store.setMessages(
        targetSessionId,
        [...split.head, checkpoint, ...split.tail],
        {
          autoTitle: false,
        },
      );
      store.clearAccountRuntime(targetSessionId);
      setChatNotice({
        tone: "info",
        message:
          "Context checkpoint created. Future replies start from the summary.",
      });
      focusComposer();
    } catch (e) {
      setChatNotice({
        tone: "error",
        message: `Compaction failed: ${e instanceof Error ? e.message : String(e)}`,
      });
    } finally {
      compactionInFlightRef.current = false;
      useSessions.getState().setSessionActivityBusy(targetSessionId, false);
    }
  }

  function requestClaudeSessionRecoveryCard(
    sessionId: string,
    convo: ChatMessage[],
    selectedModel: string,
    detail: string,
  ) {
    const next = [
      ...convo.filter(
        (message) =>
          !(
            message.approval?.kind === "claude_session_recovery" &&
            message.approval.status === "pending"
          ),
      ),
      toolApprovalMessage("claude_session_recovery", selectedModel, detail),
    ];
    setMessages(sessionId, next, { autoTitle: autoTitleChats });
    setChatNotice({
      tone: "warning",
      message:
        "Claude session recovery needs approval before milim stops a local Claude CLI process.",
    });
  }

  function updateApprovalAt(
    messageIndex: number,
    status: "approved" | "denied",
    sessionId = activeId,
  ): ChatMessage[] {
    const latest = sessionMessages(sessionId);
    if (!latest[messageIndex]?.approval) return latest;
    const next = latest.map((message, index) =>
      index === messageIndex
        ? resolveApprovalMessage(message, status)
        : message,
    );
    setMessages(sessionId, next, { autoTitle: false });
    return next;
  }

  function startApprovedGoalRun(
    sessionId: string,
    selectedModel: string,
    compatibilityGrant = false,
  ) {
    if (goalLoopRef.current && !goalLoopRef.current.stopped) return;
    const savedGoal = sessionGoal(sessionId);
    if (!goalConfigured(savedGoal)) {
      openGoalPanel();
      setChatNotice({
        tone: "info",
        message: "Add a goal objective before running.",
      });
      return;
    }
    const now = Date.now();
    const runningGoal = normalizeGoalSettings({
      ...savedGoal,
      status: "running",
      lastReason:
        savedGoal.status === "paused" ? "Goal resumed." : "Goal run started.",
      startedAt: savedGoal.startedAt ?? now,
      updatedAt: now,
    });
    useSessions.getState().updateSettings(sessionId, { goal: runningGoal });
    goalLoopRef.current = { sessionId, stopped: false };
    setGoalPrefill(null);
    setGoalPanelOpen(false);
    setChatNotice({ tone: "info", message: "Goal running." });
    void runGoalLoop(sessionId, selectedModel, runningGoal, compatibilityGrant || undefined);
  }

  function approveToolApproval(messageIndex: number, message: ChatMessage) {
    const approval = message.approval;
    if (!approval || approval.status !== "pending" || busy || activeMediaTarget)
      return;
    const selectedModel = approval.model || requireChatModel();
    if (!selectedModel) return;
    const approvedMessages = updateApprovalAt(messageIndex, "approved");
    if (approval.kind === "claude_session_recovery") {
      setChatNotice({
        tone: "warning",
        message:
          "Claude session recovery approved. milim will try to stop the matching local Claude CLI process and retry.",
      });
      void runTurnAndDrain(approvedMessages, selectedModel, {
        claudeSessionRecoveryGrant: true,
      });
      return;
    }
    if (approval.scope === "goal") {
      startApprovedGoalRun(activeId, selectedModel, true);
      return;
    }
    setChatNotice({
      tone: "info",
      message: "Tool access approved for this reply.",
    });
    void runTurnAndDrain(approvedMessages, selectedModel, {
      toolApprovalGrant: true,
    });
  }

  function denyToolApproval(messageIndex: number, message: ChatMessage) {
    const approval = message.approval;
    if (!approval || approval.status !== "pending" || busy) return;
    updateApprovalAt(messageIndex, "denied");
    if (approval.kind === "claude_session_recovery") {
      setChatNotice({
        tone: "info",
        message:
          "Claude session recovery canceled. Resume or stop the Claude CLI process manually.",
      });
      return;
    }
    if (approval.scope === "goal") {
      updateGoalState(activeId, {
        status: "paused",
        lastReason: "Goal run canceled before tool approval.",
      });
    }
    setChatNotice({ tone: "info", message: "Tool access denied." });
  }

  async function requestGoalDecision(
    sessionId: string,
    turnModel: string,
    currentGoal: GoalSettings,
    latestMessages: ChatMessage[],
  ): Promise<GoalDecision> {
    const controller = new AbortController();
    const loop = goalLoopRef.current;
    if (loop?.sessionId === sessionId) loop.decisionController = controller;
    try {
      const decisionSettings = useSessions.getState().getSettings(sessionId);
      const decisionWorkspace = decisionSettings.folder.trim();
      const decisionToolContext: AgentToolContext = {
        workspace: decisionWorkspace || null,
        privacy_mode: decisionSettings.privacy,
      };
      const decisionMilimContext = utilityAccountRuntimeMilimContext({
        toolContext: decisionToolContext,
        toolApproval: "review",
        planMode: false,
      });
      const decisionMessages = goalDecisionMessages(
        currentGoal,
        latestMessages,
      );
      const decisionReasoningEffort = reasoningEffortForThread(
        decisionSettings.reasoningEffortOverrides,
        useSettings.getState().reasoningEffortByModel,
        turnModel,
        pickerModels,
      );
      const runtimeInput = accountRuntimeInputFromMessages(decisionMessages);
      let content = "";
      const selectedHarness = utilityHarnessForModel(turnModel);
      if (selectedHarness) {
        const guarded = selectedHarness.id === "pi";
        const result = await collectHarnessUtilityRun(
          selectedHarness.id,
          {
            model: selectedHarness.model,
            prompt: runtimeInput.prompt,
            images: runtimeInput.images,
            cwd: decisionWorkspace || undefined,
            ...(selectedHarness.id === "opencode"
              ? {}
              : { reasoning_effort: decisionReasoningEffort }),
            persist_session: false,
            tool_approval_policy: guarded ? "guarded" : "review",
            tool_approval_grant: false,
            plan_mode: guarded,
            milim_context: guarded
              ? utilityAccountRuntimeMilimContext({
                  toolContext: decisionToolContext,
                  toolApproval: "guarded",
                  planMode: true,
                })
              : decisionMilimContext,
          },
          {
            accountProfileId: accountProfileForModel(
              decisionSettings.accountProfiles,
              turnModel,
            ),
            signal: controller.signal,
          },
        );
        content = result.content;
      } else {
        content = await completeChat(turnModel, decisionMessages, {
          signal: controller.signal,
          maxTokens: 500,
          temperature: 0,
          toolContext: decisionToolContext,
        });
      }
      return parseGoalDecision(content);
    } finally {
      if (goalLoopRef.current?.decisionController === controller) {
        goalLoopRef.current.decisionController = undefined;
      }
    }
  }

  function goalConversation(
    sessionId: string,
    currentGoal: GoalSettings,
    nextPrompt?: string,
  ): ChatMessage[] {
    const latest = sessionMessages(sessionId);
    const last = latest[latest.length - 1];
    if (last?.role === "user") return latest;
    return [
      ...latest,
      {
        role: "user",
        content: goalContinuationPrompt(
          currentGoal,
          nextPrompt ?? currentGoal.nextPrompt,
        ),
      },
    ];
  }

  async function runGoalLoop(
    sessionId: string,
    selectedModel: string,
    initialGoal: GoalSettings,
    toolApprovalGrant?: boolean,
  ) {
    const loop = goalLoopRef.current;
    let currentGoal = initialGoal;
    try {
      for (;;) {
        if (!loop || loop.stopped) return;
        currentGoal = sessionGoal(sessionId);
        if (currentGoal.status !== "running") return;
        if (
          currentGoal.developerMaxTurns &&
          currentGoal.turns >= currentGoal.developerMaxTurns
        ) {
          updateGoalState(
            sessionId,
            {
              status: "paused",
              lastReason: "Developer max-turn cap reached.",
            },
            currentGoal,
          );
          return;
        }

        const turnResult = await runTurn(
          goalConversation(sessionId, currentGoal),
          selectedModel,
          {
            goal: currentGoal,
            toolApprovalGrant,
          },
          sessionId,
        );
        if (loop.stopped) return;
        if (turnResult.status === "aborted") {
          updateGoalState(sessionId, {
            status: "paused",
            lastReason: "Goal paused.",
          });
          return;
        }
        if (turnResult.status !== "done") {
          updateGoalState(sessionId, {
            status: turnResult.status === "skipped" ? "paused" : "error",
            lastReason:
              turnResult.error || "Goal run stopped before the turn completed.",
          });
          return;
        }
        if (loop.stopped) {
          updateGoalState(sessionId, {
            status: "paused",
            lastReason: "Goal paused.",
          });
          return;
        }
        const proposedRun = useSessions.getState().workerRuns.find(
          (record) =>
            record.run.parent_thread_id === sessionId &&
            record.run.status === "proposed",
        );
        if (proposedRun) {
          updateGoalState(sessionId, {
            status: "waiting_for_worker_approval",
            lastReason: "Goal waiting for worker approval.",
          });
          return;
        }
        if (hasQueuedMessages(sessionId)) {
          updateGoalState(sessionId, {
            status: "paused",
            lastReason: "Goal paused for queued user messages.",
          });
          await drainQueuedMessages(sessionId, selectedModel);
          return;
        }

        const decision = await requestGoalDecision(
          sessionId,
          selectedModel,
          currentGoal,
          turnResult.messages,
        );
        const afterDecisionGoal = sessionGoal(sessionId);
        currentGoal = updateGoalState(
          sessionId,
          applyGoalDecision(afterDecisionGoal, decision),
          afterDecisionGoal,
        );
        if (currentGoal.status !== "running") return;
      }
    } catch (e) {
      if (loop?.stopped) return;
      const aborted = e instanceof DOMException && e.name === "AbortError";
      updateGoalState(sessionId, {
        status: aborted ? "paused" : "error",
        lastReason: aborted
          ? "Goal paused."
          : `Goal controller failed: ${e instanceof Error ? e.message : String(e)}`,
      });
    } finally {
      if (goalLoopRef.current === loop) goalLoopRef.current = null;
    }
  }

  function startGoalRun(
    draft?: GoalPanelDraft,
    initialAttachments: ChatAttachment[] = [],
  ): boolean {
    if (activeMediaTarget) {
      setChatNotice({
        tone: "error",
        message: "Switch back to chat before running a goal.",
      });
      return false;
    }
    const selectedModel = requireChatModel();
    if (!selectedModel) return false;
    const sessionId = activeId;
    if (goalLoopRef.current && !goalLoopRef.current.stopped) return false;
    const savedGoal = draft
      ? saveGoalDraft(draft, sessionId)
      : sessionGoal(sessionId);
    if (!goalConfigured(savedGoal)) {
      openGoalPanel();
      setChatNotice({
        tone: "info",
        message: "Add a goal objective before running.",
      });
      return false;
    }
    if (initialAttachments.length > 0) {
      setMessages(
        sessionId,
        appendUserTurn(
          sessionMessages(sessionId),
          savedGoal.objective,
          initialAttachments,
        ),
      );
    }
    startApprovedGoalRun(sessionId, selectedModel);
    return true;
  }

  async function handleSaveArtifact(
    messageIndex: number,
    artifact: ChatArtifact,
    options?: {
      overwrite?: boolean;
      path?: string;
      source?: SavedArtifactFile["source"];
    },
    revision?: ArtifactRevision,
  ): Promise<SavedArtifactFile> {
    const target =
      options?.path?.trim() || (artifact.filename ?? artifact.title);
    const targetMessageIndex = revision?.messageIndex ?? messageIndex;
    const targetMessage = useSessions
      .getState()
      .sessions.find((s) => s.id === activeId)?.messages[targetMessageIndex];
    const targetMessageId = targetMessage?.id ?? targetMessageIndex;
    if (!folder.trim()) {
      const path = normalizeVirtualFilePath(target);
      if (!path) throw new Error("virtual project file path must be relative");
      const existing = currentVirtualFile(path);
      if (existing && !options?.overwrite)
        throw new Error("file already exists in virtual project");
      const saved: SavedArtifactFile = {
        path,
        bytes: textBytes(artifact.content),
        overwritten: Boolean(existing),
        savedAt: Date.now(),
        sourceSessionId: APP_SESSION_ID,
        sourceMessageIndex: targetMessageIndex,
        sourceRevisionNumber: revision?.revisionNumber,
        source: options?.source ?? "artifact",
      };
      upsertVirtualFiles(activeId, [{ path, content: artifact.content }], {
        sourceMessageIndex: targetMessageIndex,
        sourceRevisionNumber: revision?.revisionNumber,
      });
      markArtifactSaved(activeId, targetMessageId, artifact.id, saved);
      return saved;
    }
    const saved = await saveArtifactFile(
      folder,
      target,
      artifact.content,
      options?.overwrite ?? false,
    );
    const tracedSaved: SavedArtifactFile = {
      ...saved,
      savedAt: Date.now(),
      sourceSessionId: APP_SESSION_ID,
      sourceMessageIndex: targetMessageIndex,
      sourceRevisionNumber: revision?.revisionNumber,
      source: options?.source ?? "artifact",
    };
    markArtifactSaved(activeId, targetMessageId, artifact.id, tracedSaved);
    if (options?.source === "auto_artifact") {
      const message = useSessions
        .getState()
        .sessions.find((s) => s.id === activeId)?.messages[targetMessageIndex];
      if (message?.streamParts?.length && message.id) {
        useSessions.getState().appendStreamEvent(activeId, message.id, {
          kind: "event",
          eventType: "tool",
          label: "Created file",
          detail: target,
          icon: "file",
          name: "write_file",
          status: "done",
        });
      }
    }
    return tracedSaved;
  }

  async function handlePreviewArtifact(
    artifact: ChatArtifact,
    path?: string,
    _revision?: ArtifactRevision,
  ): Promise<ArtifactWritePreview> {
    const target = path?.trim() || (artifact.filename ?? artifact.title);
    if (!folder.trim()) {
      const normalized = normalizeVirtualFilePath(target);
      if (!normalized)
        throw new Error("virtual project file path must be relative");
      return virtualArtifactPreview(
        normalized,
        artifact.content,
        currentVirtualFile(normalized),
      );
    }
    return await previewArtifactFile(folder, target, artifact.content);
  }

  async function handleOpenArtifact(
    saved: SavedArtifactFile,
    target: ArtifactOpenTarget,
  ) {
    if (!folder.trim()) {
      const file = currentVirtualFile(saved.path);
      if (!file) throw new Error("virtual project file is unavailable");
      openPreviewArtifact(virtualChatArtifact(file), [
        virtualChatArtifact(file),
      ]);
      if (target === "folder")
        setChatNotice({
          tone: "info",
          message: "Opened the virtual project file.",
        });
      return;
    }
    await openArtifactLocation(saved.path, target, folder);
  }

  async function handleCheckArtifact(
    saved: SavedArtifactFile,
  ): Promise<ArtifactFileStatus> {
    if (!folder.trim()) {
      const file = currentVirtualFile(saved.path);
      return {
        path: saved.path,
        exists: Boolean(file),
        is_file: Boolean(file),
        is_dir: false,
        bytes: file?.bytes ?? null,
      };
    }
    return await artifactFileStatus(saved.path);
  }

  async function openFolderPicker(): Promise<string | null> {
    if (!inTauri) {
      setChatNotice({
        tone: "info",
        message:
          "Folder picker is available in the desktop app. Use /folder <path> to set a folder here.",
      });
      return null;
    }
    try {
      const { open } = await import("@tauri-apps/plugin-dialog");
      const sel = await open({ directory: true, multiple: false });
      return typeof sel === "string" ? sel : null;
    } catch {
      /* dialog unavailable */
    }
    return null;
  }

  async function pickFolder() {
    const selected = await openFolderPicker();
    if (selected) await startChatInFolder(selected).catch(() => {});
  }

  async function startChatInFolder(nextFolder: string) {
    if (messages.length === 0) {
      if (!(await requestWorkspaceEditorLeave("navigate"))) return;
      await writeCanonicalExecutionSettings(
        activeId,
        { workspace: nextFolder },
        { folder: nextFolder },
      );
    } else {
      await createInteractiveChat({ folder: nextFolder });
    }
    setChatNotice(null);
    focusComposer();
  }

  async function pickProjectFolder() {
    const selected = await openFolderPicker();
    if (selected) await startChatInFolder(selected).catch(() => {});
  }

  async function handleAttachFiles(files?: File[]) {
    try {
      let next: ChatAttachment[] = [];
      const unsupportedMessage = unsupportedImageInputMessage(effectiveModel);
      let rejectedImageCount = 0;
      if (files?.length) {
        const acceptedFiles = unsupportedMessage
          ? files.filter((file) => {
              const mime = file.type || inferAttachmentMime(file.name);
              const image = mime.toLowerCase().startsWith("image/");
              if (image) rejectedImageCount += 1;
              return !image;
            })
          : files;
        next = await Promise.all(acceptedFiles.map(browserFileAttachment));
      } else if (inTauri) {
        next = (await pickAttachmentFiles()).map((attachment) => ({
          id: attachmentId(),
          ...attachment,
        }));
      }
      const rejectedImages = unsupportedMessage
        ? next.filter((attachment) => attachment.mime.toLowerCase().startsWith("image/"))
        : [];
      if (rejectedImages.length) {
        rejectedImageCount += rejectedImages.length;
        next = next.filter((attachment) => !attachment.mime.toLowerCase().startsWith("image/"));
      }
      if (next.length) {
        const available = Math.max(0, MAX_DESKTOP_ATTACHMENTS - getSessionComposerState(activeId).attachments.length);
        if (next.length > available) {
          setChatNotice({
            tone: "warning",
            message: available > 0
              ? `Attached ${available} files. A message can include up to ${MAX_DESKTOP_ATTACHMENTS} attachments.`
              : `A message can include up to ${MAX_DESKTOP_ATTACHMENTS} attachments.`,
          });
        }
        setPendingAttachments((current) =>
          [...current, ...next].slice(0, MAX_DESKTOP_ATTACHMENTS),
        );
      }
      if (rejectedImageCount && unsupportedMessage) {
        setChatNotice({ tone: "error", message: unsupportedMessage });
      }
    } catch (e) {
      setChatNotice({
        tone: "error",
        message: `Could not attach file: ${e instanceof Error ? e.message : String(e)}`,
      });
    }
  }

  useEffect(() => {
    const attach = (event: Event) => {
      const files = (event as CustomEvent<File[]>).detail;
      if (Array.isArray(files) && files.length) void handleAttachFiles(files);
    };
    window.addEventListener(WINDOW_ATTACH_FILES_EVENT, attach);
    return () => window.removeEventListener(WINDOW_ATTACH_FILES_EVENT, attach);
  });

  async function handleAttachWorkspaceFile(
    file: WorkspaceFileSuggestion,
  ): Promise<boolean> {
    try {
      const next = {
        id: attachmentId(),
        ...(await readWorkspaceAttachmentFile(folder, file.path)),
      };
      if (rejectUnsupportedImageAttachments([next])) return false;
      setPendingAttachments((current) =>
        [...current, next].slice(0, MAX_DESKTOP_ATTACHMENTS),
      );
      return true;
    } catch (e) {
      setChatNotice({
        tone: "error",
        message: `Could not attach file: ${e instanceof Error ? e.message : String(e)}`,
      });
      return false;
    }
  }

  async function exportSessionById(
    sessionId = activeId,
    format: ThreadExportFormat = "json",
  ) {
    try {
      const session = await completeSessionForExport(sessionId);
      const content =
        format === "markdown"
          ? sessionMarkdownExport(session)
          : JSON.stringify(sessionExportPayload(session), null, 2);
      const blob = new Blob([content], {
        type: format === "markdown" ? "text/markdown" : "application/json",
      });
      const url = URL.createObjectURL(blob);
      const link = document.createElement("a");
      link.href = url;
      link.download = chatExportFilename(session.title, format);
      document.body.appendChild(link);
      link.click();
      link.remove();
      window.setTimeout(() => URL.revokeObjectURL(url), 1000);
      setChatNotice({
        tone: "info",
        message:
          format === "markdown"
            ? "Thread exported as Markdown."
            : "Thread exported.",
      });
    } catch (error) {
      setChatNotice({ tone: "error", message: `Export failed: ${error instanceof Error ? error.message : String(error)}` });
    }
  }

  function importSessionFromFile() {
    const input = document.createElement("input");
    input.type = "file";
    input.accept = "application/json,text/markdown,.json,.md,.milim-chat.json";
    input.onchange = () => {
      const file = input.files?.[0];
      if (!file) return;
      void file
        .text()
        .then((text) => {
          const isMarkdown =
            file.name.toLowerCase().endsWith(".md") ||
            file.type === "text/markdown";
          const candidate = isMarkdown
            ? markdownSessionCandidate(text)
            : exportedSessionCandidate(JSON.parse(text));
          if (!candidate)
            throw new Error("The selected file is not a milim thread export.");
          const importedId = useSessions.getState().importSession(candidate);
          if (!importedId)
            throw new Error(
              "The selected file did not contain a usable thread.",
            );
          setChatNotice({ tone: "info", message: "Thread imported." });
        })
        .catch((error) =>
          setChatNotice({
            tone: "error",
            message: `Import failed: ${error instanceof Error ? error.message : String(error)}`,
          }),
        );
    };
    input.click();
  }

  async function forkThreadAt(messageIndex: number) {
    if (busy) return;
    const message = messages[messageIndex];
    if (!message) return;
    try {
      const forkedId = await branchCanonicalSession(activeId, branchBoundary(message));
      if (!forkedId || useSessions.getState().activeId !== forkedId) return;
      setEditing(null);
      setChatNotice({ tone: "info", message: "Thread branched." });
      focusComposer();
    } catch (error) {
      setChatNotice({ tone: "error", message: `Could not branch thread: ${error instanceof Error ? error.message : String(error)}` });
    }
  }

  async function deleteMessageAt(messageIndex: number) {
    if (busy) return;
    const latest = sessionMessages(activeId);
    if (messageIndex < 0 || messageIndex >= latest.length) return;
    await deleteChatMessage(latest[messageIndex], false);
  }

  async function deleteChatMessage(message: ChatMessage, afterUndo: boolean) {
    const canonicalId = message.canonicalId?.trim() || message.id?.trim();
    if (!canonicalId) {
      setChatNotice({
        tone: "error",
        message: "This legacy message has no stable ID, so milim cannot delete it safely.",
      });
      return;
    }
    if (deletingMessageIdsRef.current.has(canonicalId)) return;
    deletingMessageIdsRef.current.add(canonicalId);
    try {
      const commandId = createControlCommandId();
      const command = {
        command_id: commandId,
        kind: "message.delete",
        thread_id: activeId,
        payload: { message_id: canonicalId },
      } as const;
      let result = await sendControlCommand(command);
      if (result.status === "needs_confirmation") {
        if (!result.confirmation_token) {
          throw new Error("The delete confirmation challenge did not include a token.");
        }
        if (!afterUndo && !(await confirmApp({
          title: "Delete this message?",
          message: "It will be removed from this chat and future model context.",
          confirmLabel: "Delete message",
          tone: "danger",
        }))) {
          return;
        }
        result = await sendControlCommand({
          ...command,
          confirmation_token: result.confirmation_token,
        });
      }
      if (result.status !== "applied") {
        throw new Error(result.message || `Control command ${result.status}.`);
      }
      setEditing(null);
      setMessages(
        activeId,
        sessionMessages(activeId).filter((candidate) =>
          (candidate.canonicalId?.trim() || candidate.id?.trim()) !== canonicalId,
        ),
        { autoTitle: false },
      );
      useSessions.getState().clearAccountRuntime(activeId);
      if (!afterUndo) setChatNotice({ tone: "info", message: "Message deleted." });
    } catch (error) {
      setChatNotice({
        tone: "error",
        message: `${afterUndo ? "Files reverted. " : ""}Could not delete message: ${error instanceof Error ? error.message : String(error)}`,
      });
    } finally {
      deletingMessageIdsRef.current.delete(canonicalId);
    }
  }

  async function restoreWorkspaceCheckpoint(checkpoint: WorkspaceCheckpoint) {
    if (busy) return;
    if (
      !(await confirmApp({
        title: "Restore workspace files?",
        message: `Restore the entire workspace to before this turn? This also replaces later edits.\n\n${checkpoint.folder}`,
        confirmLabel: "Restore files",
        tone: "danger",
      }))
    )
      return;
    try {
      await setWorkspace(checkpoint.folder);
      const result = await runWorkspaceGitAction("restore_checkpoint", {
        checkpoint: checkpoint.ref,
      });
      if (!result.ok) throw new Error(result.message);
      useSessions.getState().clearAccountRuntime(activeId);
      useSessions.getState().setPendingHotSwap(activeId, undefined);
      setChatNotice({
        tone: "info",
        message: "Workspace restored to before this turn.",
        undoCheckpoint: result.undo_checkpoint
          ? { ...checkpoint, ref: result.undo_checkpoint, createdAt: Date.now() }
          : undefined,
      });
      openGitPanel();
    } catch (error) {
      setChatNotice({
        tone: "error",
        message: error instanceof Error ? error.message : String(error),
      });
    }
  }

  async function undoWorkspaceRestore(checkpoint: WorkspaceCheckpoint) {
    if (busy) return;
    setChatNotice(null);
    try {
      await setWorkspace(checkpoint.folder);
      const result = await runWorkspaceGitAction("restore_checkpoint", {
        checkpoint: checkpoint.ref,
      });
      if (!result.ok) throw new Error(result.message);
      setChatNotice({ tone: "info", message: "Workspace restore undone." });
      openGitPanel();
    } catch (error) {
      setChatNotice({
        tone: "error",
        message: error instanceof Error ? error.message : String(error),
      });
    }
  }

  async function undoTurnChanges(messageIndex: number) {
    if (busy) return;
    const latest = sessionMessages(activeId);
    const assistant = latest[messageIndex];
    const checkpoint = assistant?.workspaceCheckpoint;
    if (!checkpoint || assistant.role !== "assistant") return;
    if (
      !(await confirmApp({
        title: "Undo this turn?",
        message: `Reverse this turn’s file changes and remove its response? If later edits conflict, undo will stop.\n\n${checkpoint.folder}`,
        confirmLabel: "Undo turn",
        tone: "danger",
      }))
    )
      return;
    try {
      const beforeUndo = sessionMessages(activeId);
      if (beforeUndo[beforeUndo.length - 1]?.workspaceCheckpoint?.ref !== checkpoint.ref) return;
      const result = await runWorkspaceGitAction("undo_turn", {
        folder: checkpoint.folder,
        checkpoint: checkpoint.ref,
      });
      if (!result.ok) throw new Error(result.message);
      useSessions.getState().clearAccountRuntime(activeId);
      useSessions.getState().setPendingHotSwap(activeId, undefined);
      setChatNotice({ tone: "info", message: "Turn changes undone. The original request is ready to retry." });
      // The undo confirmation covers removing this reply. Record a tombstone
      // so the next timeline refresh cannot bring it back.
      if (assistant.runId) {
        await deleteChatMessage(assistant, true);
      } else {
        const current = sessionMessages(activeId);
        if (current[current.length - 1]?.workspaceCheckpoint?.ref === checkpoint.ref) {
          setMessages(activeId, current.slice(0, -1), { autoTitle: false });
        }
      }
      if (useSessions.getState().activeId !== activeId) return;
      focusComposer();
      openGitPanel();
    } catch (error) {
      setChatNotice({
        tone: "error",
        message: error instanceof Error ? error.message : String(error),
      });
    }
  }

  function editMessageInPlace(messageIndex: number, newText: string) {
    const content = newText.trim();
    setEditing(null);
    if (busy || !content) return;
    const latest = sessionMessages(activeId);
    if (!latest[messageIndex]) return;
    const next = latest.map((message, index) =>
      index === messageIndex ? { ...message, content } : message,
    );
    setMessages(activeId, next, { autoTitle: false });
    useSessions.getState().clearAccountRuntime(activeId);
    setChatNotice({ tone: "info", message: "Message updated." });
  }

  const workflowBlocked = Boolean(
    busy || workflowProgress || !effectiveModel || modelRouteBlocker || activeMediaTarget || activeWorker ||
    activeAgentId || planMode || goalComposerMode || pendingReview || pendingReviewComments.length ||
    goal.status === "running" || goal.status === "waiting_for_worker_approval" || compactionInFlightRef.current ||
    pendingAttachments.length || queuedMessages.length || pendingSteerCount || attentionKey ||
    latestTurnMessage?.userDecision?.status === "pending"
  );
  useLayoutEffect(() => () => workflowRef.current?.abort(), [activeId]);
  useLayoutEffect(() => {
    if (attentionKey || pendingSteerCount || queuedMessages.length) workflowRef.current?.abort();
  }, [attentionKey, pendingSteerCount, queuedMessages.length]);

  async function startWorkflow(steps: string[]) {
    if (workflowBlocked || workflowRef.current) return;
    const target = requireChatModel();
    if (!target) return;
    const controller = new AbortController();
    workflowRef.current = controller;
    setWorkflowId(null);
    setChatNotice(null);
    try {
      const reason = await runWorkflow(steps, () => {
        const store = useSessions.getState();
        const current = store.getSettings(activeId);
        return !controller.signal.aborted && store.activeId === activeId &&
          current.model === target && current.folder === folder && current.toolApproval === toolApproval &&
          current.privacy === privacy && !current.activeAgentId && !current.planMode &&
          !store.queuedMessagesBySession[activeId]?.length && !compactionInFlightRef.current;
      }, (prompt, index) => {
        setWorkflowProgress({ id: activeId, step: index + 1, total: steps.length });
        return runTurn(appendUserTurn(sessionMessages(activeId), prompt), target, {}, activeId);
      });
      if (reason) notifyThread(activeId, { tone: "warning", message: reason });
    } catch (error) {
      notifyThread(activeId, { tone: "error", message: String(error) });
    } finally {
      workflowRef.current = null;
      setWorkflowProgress(null);
    }
  }

  function runSlashCommand(id: string, argument: string): boolean {
    const arg = argument.trim();
    switch (id) {
      case "tasks":
        setTaskDraft({ thread: activeId, text: arg });
        return true;
      case "workflow":
        setWorkflowId(activeId);
        return true;
      case "plan": {
        const normalized = arg.toLowerCase();
        if (!arg || normalized === "on") {
          setPlanModeActive(true);
          return true;
        }
        if (normalized === "off") {
          setPlanModeActive(false);
          return true;
        }
        if (activeMediaTarget) {
          setChatNotice({
            tone: "error",
            message: "Switch to a chat model before starting Plan Mode.",
          });
          return true;
        }
        const selectedModel = requireChatModel();
        if (!selectedModel) return true;
        if (rejectUnsupportedImageAttachments(pendingAttachments, selectedModel)) return true;
        void writeCanonicalExecutionSettings(
          activeId,
          { plan_mode: true },
          { planMode: true },
        ).catch(() => {});
        const attachments = pendingAttachments;
        setPendingAttachments([]);
        if (busy) {
          enqueueQueuedMessage(activeId, {
            content: arg,
            attachments: attachments.length ? attachments : undefined,
          });
          setChatNotice({
            tone: "info",
            message:
              "Plan request queued. Tools will be limited to read-only inspection.",
          });
          return true;
        }
        setChatNotice(null);
        void runTurnAndDrain(
          appendUserTurn(
            messages,
            arg,
            attachments.length ? attachments : undefined,
          ),
          selectedModel,
        );
        return true;
      }
      case "goal":
        if (arg) {
          setGoalComposerModeActive(false);
          startGoalRun({
            objective: arg,
            successCriteria: "",
            constraints: "",
            developerMaxTurns: null,
          });
        } else {
          setGoalComposerModeActive(true);
        }
        return true;
      case "model": {
        if (arg) {
          requestHotSwap({ model: arg });
        } else {
          setChatNotice({
            tone: "info",
            message:
              "Choose a model from the picker, or run /model <model-id>.",
          });
        }
        return true;
      }
      case "folder": {
        if (arg) void startChatInFolder(arg).catch(() => {});
        else void pickFolder();
        return true;
      }
      case "sandbox":
        void writeCanonicalExecutionSettings(activeId, { sandbox: true }, { sandbox: true }).catch(() => {});
        return true;
      case "nosandbox":
        void writeCanonicalExecutionSettings(activeId, { sandbox: false }, { sandbox: false }).catch(() => {});
        return true;
      case "computer":
        void writeCanonicalExecutionSettings(activeId, { computer_use: true }, { computerUse: true }).catch(() => {});
        return true;
      case "nocomputer":
        void writeCanonicalExecutionSettings(activeId, { computer_use: false }, { computerUse: false }).catch(() => {});
        return true;
      case "memory":
        void writeCanonicalExecutionSettings(activeId, { memory: true }, { memory: true }).catch(() => {});
        return true;
      case "nomemory":
        void writeCanonicalExecutionSettings(activeId, { memory: false }, { memory: false }).catch(() => {});
        return true;
      case "privacy": {
        if (arg === "off" || arg === "redact" || arg === "block") {
          void writeCanonicalExecutionSettings(activeId, { privacy: arg }, { privacy: arg }).catch(() => {});
        } else {
          setChatNotice({ tone: "info", message: "Use /privacy off, /privacy redact, or /privacy block." });
        }
        return true;
      }
      case "approval": {
        if (arg === "review" || arg === "guarded" || arg === "open") {
          void writeCanonicalExecutionSettings(activeId, { tool_approval: arg }, { toolApproval: arg }).catch(() => {});
        } else {
          setChatNotice({ tone: "info", message: "Use /approval review, /approval guarded, or /approval open." });
        }
        return true;
      }
      case "agent": {
        const target = arg.toLowerCase();
        if (
          !target ||
          target === "none" ||
          target === "off" ||
          target === "default"
        ) {
          void writeCanonicalThreadAgent(activeId, null).catch(() => {});
          return true;
        }
        const agent = agents.find(
          (a) =>
            a.id.toLowerCase() === target || a.name.toLowerCase() === target,
        );
        if (agent) {
          void writeCanonicalThreadAgent(activeId, agent.id).catch(() => {});
          setChatNotice(null);
        } else {
          setChatNotice({ tone: "error", message: `Agent not found: ${arg}` });
        }
        return true;
      }
      case "compact":
        void compactThreadManually();
        return true;
      case "export":
        exportSessionById(
          activeId,
          arg === "md" || arg === "markdown"
            ? "markdown"
            : arg === "json"
              ? "json"
              : threadExportFormat,
        );
        return true;
      case "import":
        importSessionFromFile();
        return true;
      case "clear":
        setPendingAttachments([]);
        void createInteractiveChat();
        focusComposer();
        return true;
      default:
        return false;
    }
  }

  async function ensureCodexAccount(): Promise<AccountRuntimeReady> {
    try {
      const account = await getCodexAccount(false);
      if (account.account || !account.requiresOpenaiAuth) return { ok: true };
    } catch (e) {
      const message = `Codex is unavailable: ${e instanceof Error ? e.message : String(e)}`;
      const warning = isCliPathWarningMessage(message);
      setChatNotice({ tone: warning ? "warning" : "error", message });
      return { ok: false, message, warning };
    }

    let completed = false;
    let failed: string | null = null;
    let warning = false;
    let opened = false;
    setChatNotice({ tone: "info", message: "Starting Codex login..." });
    try {
      await streamCodexDeviceLogin((ev: CodexLoginEvent) => {
        if (ev.type === "browser") {
          if (!opened) {
            opened = true;
            void openExternalUrl(ev.auth_url).catch((error) => {
              setChatNotice({
                tone: "error",
                message: `Could not open Codex login URL: ${error instanceof Error ? error.message : String(error)}`,
              });
            });
          }
          setChatNotice({
            tone: "info",
            message:
              "Complete Codex login in the browser. This turn will continue when login finishes.",
          });
        } else if (ev.type === "device_code") {
          if (!opened) {
            opened = true;
            void openExternalUrl(ev.verification_url).catch((error) => {
              setChatNotice({
                tone: "error",
                message: `Could not open Codex device-code URL: ${error instanceof Error ? error.message : String(error)}`,
              });
            });
          }
          setChatNotice({
            tone: "info",
            message: `Complete Codex login with code ${ev.user_code}. This turn will continue when login finishes.`,
          });
        } else if (ev.type === "done") {
          completed = ev.success;
          failed = ev.error ?? null;
        } else if (ev.type === "warning") {
          failed = ev.message;
          warning = true;
          setChatNotice({ tone: "warning", message: ev.message });
        } else if (ev.type === "error") {
          failed = ev.message;
        }
      });
    } catch (e) {
      const message = `Codex login failed: ${e instanceof Error ? e.message : String(e)}`;
      warning = isCliPathWarningMessage(message);
      setChatNotice({ tone: warning ? "warning" : "error", message });
      return { ok: false, message, warning };
    }
    if (completed) {
      setChatNotice({ tone: "info", message: "Codex login completed." });
      return { ok: true };
    }
    const message = failed || "Codex login did not complete.";
    warning ||= isCliPathWarningMessage(message);
    setChatNotice({ tone: warning ? "warning" : "error", message });
    return { ok: false, message, warning };
  }

  async function ensureClaudeAccount(): Promise<AccountRuntimeReady> {
    try {
      const status = await getClaudeStatus();
      if (status.available && status.authenticated) return { ok: true };
      const message = status.available
        ? "Claude CLI is not signed in. Authenticate through Claude's own tooling with `claude auth login`, then refresh models."
        : `Claude CLI is unavailable: ${status.error || "install Anthropic's official Claude CLI separately and make sure `claude` is on PATH."}`;
      const warning =
        Boolean(status.warning) || isCliPathWarningMessage(message);
      setChatNotice({
        tone: warning ? "warning" : "error",
        message,
      });
      return { ok: false, message, warning };
    } catch (e) {
      const message = `Claude CLI is unavailable: ${e instanceof Error ? e.message : String(e)}`;
      const warning = isCliPathWarningMessage(message);
      setChatNotice({ tone: warning ? "warning" : "error", message });
      return { ok: false, message, warning };
    }
  }

  async function ensureOpenCodeAccount(): Promise<AccountRuntimeReady> {
    try {
      const status = await getOpenCodeStatus();
      if (status.available && status.authenticated) return { ok: true };
      const message = status.available
        ? "OpenCode has no configured models. Configure a provider with the OpenCode CLI, then refresh models."
        : `OpenCode CLI is unavailable: ${status.error || "install OpenCode separately and make sure `opencode` is on PATH."}`;
      const warning = isCliPathWarningMessage(message);
      setChatNotice({ tone: warning ? "warning" : "error", message });
      return { ok: false, message, warning };
    } catch (e) {
      const message = `OpenCode CLI is unavailable: ${e instanceof Error ? e.message : String(e)}`;
      const warning = isCliPathWarningMessage(message);
      setChatNotice({ tone: warning ? "warning" : "error", message });
      return { ok: false, message, warning };
    }
  }

  async function ensurePiAccount(): Promise<AccountRuntimeReady> {
    try {
      const status = await getPiStatus();
      if (status.available && status.authenticated) return { ok: true };
      const message = status.available
        ? "Pi has no authenticated or configured models. Run Pi and use /login, then refresh models."
        : `Pi CLI is unavailable: ${status.error || "install Pi separately and make sure `pi` is on PATH."}`;
      const warning = isCliPathWarningMessage(message);
      setChatNotice({ tone: warning ? "warning" : "error", message });
      return { ok: false, message, warning };
    } catch (e) {
      const message = `Pi CLI is unavailable: ${e instanceof Error ? e.message : String(e)}`;
      const warning = isCliPathWarningMessage(message);
      setChatNotice({ tone: warning ? "warning" : "error", message });
      return { ok: false, message, warning };
    }
  }

  /** Shows a turn's notice on the thread that raised it, even after a switch. */
  function notifyThread(sessionId: string, notice: ChatNotice) {
    const sessions = useSessions.getState();
    const route = threadNoticeRoute(sessions.activeId, sessionId, notice.tone);
    if (route === "chat") {
      setChatNotice(notice);
    } else if (route === "app") {
      useUiPreferences.getState().pushNotice({
        tone: notice.tone,
        message: backgroundThreadNoticeMessage(
          sessions.sessions.find((session) => session.id === sessionId)?.title,
          notice.message,
        ),
      });
    }
  }

  async function runCanonicalControlTurn(
    convo: ChatMessage[],
    options: RunTurnOptions,
    sessionId: string,
    selectedModel: string,
  ): Promise<RunTurnResult> {
    const store = useSessions.getState();
    const managedPreviewRuntime = managedPreviewRuntimeForSession(store, sessionId);
    const last = convo[convo.length - 1];
    if (!last || last.role !== "user") {
      return {
        status: "error",
        messages: sessionMessages(sessionId, convo),
        error: "A canonical turn must end with a user message.",
      };
    }
    const baseMessages =
      options.canonicalAction === "regenerate" ? convo : convo.slice(0, -1);
    try {
      if (canonicalThreadModelsRef.current.get(sessionId) !== selectedModel.trim()) {
        await writeCanonicalThreadModel(sessionId, selectedModel);
      } else {
        await canonicalModelWritesRef.current.get(sessionId)?.promise;
      }
      await canonicalThreadMutationWritesRef.current.get(sessionId);
      await flushDeferredUserStateWrites();
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      if (options.canonicalAction !== "regenerate") {
        setMessages(sessionId, baseMessages, { autoTitle: false });
      }
      notifyThread(sessionId, { tone: "error", message });
      return { status: "error", messages: sessionMessages(sessionId, convo), error: message };
    }
    const controller = claimTurnGeneration({
      sessionId,
      store,
      generationControllersRef,
    });
    if (!controller) {
      return {
        status: "skipped",
        messages: sessionMessages(sessionId, convo),
        error: "A turn is already running.",
      };
    }
    store.setSessionHostBusy(sessionId, true);
    let accepted = false;
    // Set when the send failed without a definite answer even after its
    // retry: the runtime may have accepted the turn.
    let sendUnconfirmed = false;
    let activeRunId: string | null = null;
    if (options.canonicalAction !== "regenerate") {
      setMessages(sessionId, convo, { autoTitle: autoTitleChats });
    }
    try {
      const command = await sendControlCommandWithRetry({
        command_id: createControlCommandId(),
        kind:
          options.canonicalAction === "regenerate"
            ? "turn.regenerate"
            : "turn.send",
        thread_id: sessionId,
        payload:
          options.canonicalAction === "regenerate"
            ? {
                ...(managedPreviewRuntime ? { preview_runtime: managedPreviewRuntime } : {}),
              }
            : {
                text: wireMessageContent(last),
                client_message_id: last.id,
                display_text: last.content,
                attachments: controlAttachments(last.attachments),
                ...(managedPreviewRuntime ? { preview_runtime: managedPreviewRuntime } : {}),
                ...(last.answersDecision ? { answers_decision: last.answersDecision } : {}),
                ...(last.reviewFromModel ? { review_from_model: last.reviewFromModel } : {}),
              },
      }).catch((error: unknown) => {
        sendUnconfirmed = isAmbiguousControlFailure(error);
        throw error;
      });
      if (last.reviewFromModel && (command.status === "accepted" || command.status === "queued")) {
        store.setPendingHotSwap(sessionId, undefined);
      }
      if (command.status === "queued") {
        store.setSessionHostBusy(sessionId, true);
        notifyThread(sessionId, {
          tone: "info",
          message: "Message queued by the milim runtime and safe to close or reload.",
        });
        return { status: "skipped", messages: sessionMessages(sessionId) };
      }
      if (command.status !== "accepted" || !command.run_id) {
        throw new Error(command.message || `Control command ${command.status}.`);
      }
      accepted = true;
      if (options.canonicalAction === "regenerate") {
        // The server has retired the previous reply (persisted or a failed
        // run's placeholder); drop it locally so the new run replaces it.
        setMessages(sessionId, convo, { autoTitle: false });
      }
      const runId = command.run_id;
      activeRunId = runId;
      canonicalRunIdsRef.current.set(sessionId, runId);
      const runtimeKind = accountRuntimeKind(selectedModel);
      const acceptedNativeSessionId = command.data && typeof command.data === "object" && !Array.isArray(command.data)
        && typeof command.data.native_session_id === "string"
        ? command.data.native_session_id
        : null;
      if (runtimeKind && acceptedNativeSessionId) {
        setCanonicalNativeSession(sessionId, runtimeKind, acceptedNativeSessionId);
      }
      const capabilities = command.data && typeof command.data === "object" && !Array.isArray(command.data)
        ? command.data.capabilities
        : null;
      updateCanonicalActiveRun(sessionId, {
        id: runId,
        steering: Boolean(
          capabilities
          && typeof capabilities === "object"
          && !Array.isArray(capabilities)
          && capabilities.steering
        ),
      });
      const terminal = await pollControlRun(
        sessionId,
        runId,
        controller.signal,
        (items) => {
          if (runtimeKind) syncCanonicalNativeSession(sessionId, runtimeKind, runId, items);
          const projected = projectControlRunMessages(items, runId);
          if (!projected.length) return;
          setCanonicalPendingInputs((current) => pendingInputsAfterProjection(current, projected));
          const reconciled = mergeModelChangeMessages(
            mergeControlRunMessages(
              sessionMessages(sessionId, convo),
              runId,
              projected,
            ),
            modelChangeMessagesFromTimeline(items),
          );
          setMessages(
            sessionId,
            reconciled,
            { autoTitle: projected.some((message) => message.mailboxOrigin) ? false : autoTitleChats },
          );
        },
      );
      await flushDeferredUserStateWrites("milim.sessions");
      if (terminal.status === "completed") {
        return { status: "done", messages: sessionMessages(sessionId) };
      }
      if (terminal.status === "cancelled" || terminal.status === "aborted") {
        return { status: "aborted", messages: sessionMessages(sessionId) };
      }
      const failure = terminal.error || `Run ended with status ${terminal.status}.`;
      if (useSessions.getState().activeId === sessionId) {
        setChatNotice(errorNotice(failure, terminal.providerError));
      }
      return {
        status: "error",
        messages: sessionMessages(sessionId),
        error: failure,
      };
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      // Only a definite rejection removes the optimistic user message. After
      // an unconfirmed send the runtime may be running the turn, so the
      // message stays and the notice says its delivery is unknown.
      if (!accepted && !sendUnconfirmed && options.canonicalAction !== "regenerate") {
        setMessages(sessionId, baseMessages, { autoTitle: false });
      }
      notifyThread(sessionId, {
        tone: "error",
        message: sendUnconfirmed ? unconfirmedSendMessage(message) : message,
      });
      return { status: "error", messages: sessionMessages(sessionId), error: message };
    } finally {
      if (activeRunId && canonicalRunIdsRef.current.get(sessionId) === activeRunId) {
        canonicalRunIdsRef.current.delete(sessionId);
        updateCanonicalActiveRun(sessionId, null, activeRunId);
      }
      releaseTurnGeneration({
        sessionId,
        store,
        generationControllersRef,
      });
    }
  }

  /** Stream the assistant's reply to a conversation that ends with a user turn. */
  async function runTurn(
    convo: ChatMessage[],
    selectedModel?: string,
    options: RunTurnOptions = {},
    sessionId = activeId,
  ): Promise<RunTurnResult> {
    const id = sessionId;
    if (generationControllersRef.current.has(id)) {
      return {
        status: "skipped",
        messages: sessionMessages(id, convo),
        error: "A turn is already running.",
      };
    }
    const turnSetup = resolveTurnSetup({
      sessionId: id,
      selectedModel,
      sessions: useSessions.getState().sessions,
      settings: useSessions.getState().getSettings(id),
      agents: useAgents.getState().agents,
      activeTitle,
      requireModel: requireChatModel,
      codexRuntimeModel,
      claudeRuntimeModel,
      opencodeRuntimeModel,
      piRuntimeModel,
      isCodexModel,
      isClaudeModel,
      isOpenCodeModel,
      isPiModel,
      accountRuntimeEnabled: useSettings.getState().accountRuntimeEnabled,
    });
    if (!turnSetup.ok) {
      setChatNotice({ tone: "error", message: turnSetup.error });
      return {
        status: "error",
        messages: sessionMessages(id, convo),
        error: turnSetup.error,
      };
    }
    const turnSettings = turnSetup.settings;
    const turnActiveAgent = turnSetup.activeAgent;
    const turnModel = turnSetup.model;
    const latestUserAttachments = [...convo]
      .reverse()
      .find((message) => message.role === "user")
      ?.attachments ?? [];
    const imageInputError = latestUserAttachments.some((attachment) =>
      attachment.mime.toLowerCase().startsWith("image/"),
    )
      ? unsupportedImageInputMessage(turnModel)
      : null;
    if (imageInputError) {
      setChatNotice({ tone: "error", message: imageInputError });
      return {
        status: "error",
        messages: sessionMessages(id, convo),
        error: imageInputError,
      };
    }
    const turnInstructions = turnSettings.instructions;
    const turnFolder = turnSettings.folder;
    const turnSandbox = turnSettings.sandbox;
    const turnComputerUse = turnSettings.computerUse;
    const turnMemory = turnSettings.memory;
    const turnPrivacy = turnSettings.privacy;
    const turnActiveAgentId = turnSettings.activeAgentId ?? null;
    const turnToolApproval = turnSettings.toolApproval;
    const turnDelegationPolicy =
      options.delegationPolicyOverride ?? turnSettings.delegationPolicy;
    const pendingHotSwap = useSessions
      .getState()
      .sessions.find((item) => item.id === id)?.pendingHotSwap;
    const hotSwapReview =
      pendingHotSwap?.toModel === turnSetup.model &&
      pendingHotSwap.action === "review";
    const turnPlanMode = turnSettings.planMode || hotSwapReview;
    const turnReasoningEffort = reasoningEffortForThread(
      turnSettings.reasoningEffortOverrides,
      useSettings.getState().reasoningEffortByModel,
      turnModel,
      pickerModels,
    );
    const turnTitle = turnSetup.title;
    const codexModel = turnSetup.codexModel;
    const claudeModel = turnSetup.claudeModel;
    const opencodeModel = turnSetup.opencodeModel;
    const piModel = turnSetup.piModel;
    const canonicalEligible =
      !options.legacyRuntime &&
      !options.goal &&
      options.toolApprovalGrant == null &&
      options.claudeSessionRecoveryGrant == null &&
      options.delegationPolicyOverride == null;
    if (canonicalEligible) {
      return runCanonicalControlTurn(convo, options, id, turnModel);
    }
    const store = useSessions.getState();
    if (persistingTurnIdsRef.current.has(id)) {
      return {
        status: "skipped",
        messages: sessionMessages(id, convo),
        error: "This turn is still being saved.",
      };
    }
    persistingTurnIdsRef.current.add(id);
    try {
      setMessages(id, convo, { autoTitle: autoTitleChats });
      await flushDeferredUserStateWrites("milim.sessions");
    } catch (error) {
      const detail = error instanceof Error ? error.message : String(error);
      setChatNotice({
        tone: "error",
        message: `milim could not save this turn, so it was not sent: ${detail}`,
      });
      return {
        status: "error",
        messages: sessionMessages(id, convo),
        error: detail,
      };
    } finally {
      persistingTurnIdsRef.current.delete(id);
    }
    const controller = claimTurnGeneration({
      sessionId: id,
      store,
      generationControllersRef,
    });
    if (!controller) {
      return {
        status: "skipped",
        messages: sessionMessages(id, convo),
        error: "A turn is already running.",
      };
    }
    let notReady: Awaited<ReturnType<typeof accountRuntimeNotReadyForTurn>>;
    try {
      notReady = await accountRuntimeNotReadyForTurn({
        codexModel,
        claudeModel,
        opencodeModel,
        piModel,
        conversation: convo,
        ensureCodexAccount,
        ensureClaudeAccount,
        ensureOpenCodeAccount,
        ensurePiAccount,
      });
    } catch (e) {
      releaseTurnGeneration({
        sessionId: id,
        store,
        generationControllersRef,
      });
      throw e;
    }
    if (notReady) {
      releaseTurnGeneration({
        sessionId: id,
        store,
        generationControllersRef,
      });
      setMessages(id, notReady.messages, { autoTitle: autoTitleChats });
      return {
        status: notReady.status,
        messages: sessionMessages(id, convo),
        error: notReady.error,
      };
    }
    const startedAt = Date.now();
    let resultStatus: RunTurnResult["status"] = "done";
    let resultError: string | undefined;
    const turnId = attachmentId();
    const assistantMessageId = createChatMessageId();
    setChatNotice(null);

    const { streamBatcher, append, appendThinking } = startTurnStream({
      sessionId: id,
      messageId: assistantMessageId,
      store,
      controller,
    });
    const assistantStart = createTurnAssistantStarter({
      conversation: convo,
      planMode: turnSettings.planMode,
      setMessages: (nextMessages) =>
        setMessages(id, nextMessages, { autoTitle: autoTitleChats }),
      assistantMessageId,
    });
    const beginAssistant = assistantStart.beginAssistant;
    const metricsCapture = createTurnMetricsCapture();
    let promptContext: Awaited<ReturnType<typeof prepareTurnPromptContext>>;
    try {
      promptContext = await prepareTurnPromptContext({
        sessionId: id,
        threadTitle: turnTitle,
        folder: turnFolder,
        globalInstructions: useSettings.getState().globalInstructions,
        instructions: turnInstructions,
        planMode: turnPlanMode,
        memory: turnMemory,
        conversation: convo,
        activeAgent: turnActiveAgent ?? null,
        skills,
        goal: options.goal,
        turnId,
        codexModel,
        claudeModel,
        accountRuntimeKind: codexModel
          ? "codex"
          : claudeModel
            ? "claude"
            : opencodeModel
              ? "opencode"
              : piModel
                ? "pi"
                : undefined,
        model: turnModel,
        sandbox: turnSandbox,
        computerUse: turnComputerUse,
        privacy: turnPrivacy,
        managedPreviewRuntime: managedPreviewRuntimeForSession(store, id),
        previewSurface:
          sidePanelVisible &&
          (inspectorTab === "preview" || inspectorTab === "code") &&
          previewRuntimeKeyForThread(id, turnFolder) === activePreviewRuntimeKey
            ? activePreviewSurface
            : null,
        activeAgentId: turnActiveAgentId,
        toolApproval: turnToolApproval,
        toolApprovalGrant: false,
        experimentalHashlinePatch,
        delegationPolicy: turnDelegationPolicy,
        workerModel: turnSettings.workerModel,
        messageContent: wireMessageContent,
        searchMemory: searchGraphMemory,
        selectSkills,
        virtualProjectFiles: turnFolder.trim()
          ? []
          : sessionVirtualProjectFiles(
              store.sessions.find((session) => session.id === id),
            ),
        tools: composerTools,
      });
    } catch (e) {
      releaseTurnGeneration({
        sessionId: id,
        store,
        generationControllersRef,
      });
      throw e;
    }
    const { useTools, accountRuntimeMayUseTools, runMemoryContext } =
      promptContext;
    const toolApprovalDecision = resolveTurnToolApproval({
      useTools,
      accountRuntimeMayUseTools,
      toolApproval: turnToolApproval,
      planMode: turnPlanMode,
      requestedGrant: options.toolApprovalGrant,
    });
    if (toolApprovalDecision.status === "denied") {
      generationControllersRef.current.delete(id);
      store.setSessionGenerating(id, false);
      setMessages(id, convo, { autoTitle: autoTitleChats });
      setChatNotice({ tone: "info", message: "Tool run canceled." });
      return {
        status: "skipped",
        messages: sessionMessages(id, convo),
        error: toolApprovalDecision.error,
      };
    }
    const toolApprovalGrant = toolApprovalDecision.grant;
    const toolContext = {
      ...promptContext.toolContext,
      tool_approval_grant: toolApprovalGrant,
    };
    let startCheckpoint: string | undefined;
    const createWorkspaceCheckpoint = () =>
      checkpointWorkspaceBeforeTurn({
        sessionId: id,
        turnId,
        folder: turnFolder,
        planMode: turnPlanMode,
        useTools,
        accountRuntimeMayUseTools,
        setWorkspace,
        runWorkspaceGitAction,
        attachCheckpoint: (sessionId, checkpoint) => {
          startCheckpoint = checkpoint.ref;
          attachAssistantWorkspaceCheckpoint(sessionId, checkpoint);
        },
        appendStreamEvent: (targetId, part) =>
          store.appendStreamEvent(targetId, assistantMessageId, part),
      });

    const { runRef, snapshot } = createTurnRunTraceState((run) =>
      store.commitRun(id, assistantMessageId, run),
    );
    const commitLiveTurnMetrics = () => {
      if (!assistantStart.state.started) return;
      commitResponseMetrics(
        id,
        assistantMessageId,
        responseMetricsForTurn({
          startedAt,
          endedAt: Date.now(),
          pausedMs: approvalWaitDuration(runRef.current),
          model: turnModel,
          providers,
          codexModel,
          claudeModel,
          usage: metricsCapture.state.usage,
          costUsd: metricsCapture.state.costUsd,
          costSource: metricsCapture.state.costSource,
          limits: metricsCapture.state.limits,
        }),
      );
    };
    const captureAgentUsageDelta = (usage?: TokenUsage) => {
      const totalUsage = metricsCapture.captureUsageDelta(usage);
      if (!totalUsage) return;
      commitLiveTurnMetrics();
    };
    const captureHarnessRuntimeMetrics = (
      event: Parameters<typeof metricsCapture.captureRuntimeMetrics>[0],
    ) => {
      metricsCapture.captureRuntimeMetrics(event);
      if (event.usage || typeof event.cost_usd === "number") commitLiveTurnMetrics();
    };
    const onToolCompleted = (name: string) => {
      if (isGoogleWorkspaceEditTool(name)) {
        window.dispatchEvent(new Event("milim-google-workspace-refresh"));
      }
    };
    const onEvent = createAgentRunEventHandler({
      runRef,
      append,
      appendThinking,
      flush: () => streamBatcher.flush(),
      discardStreamed: (contentBytes, reasoningBytes) =>
        store.discardStreamContent(id, assistantMessageId, contentBytes, reasoningBytes),
      appendStreamEvent: (part) =>
        store.appendStreamEvent(id, assistantMessageId, part),
      completeStreamEvent: (name, part, callId) =>
        store.completeStreamEvent(id, assistantMessageId, name, part, callId),
      appendMemoryNotice: (notice) =>
        store.appendMemoryNotice(id, assistantMessageId, notice),
      upsertChildThread: (thread) => store.upsertChildThread(id, thread),
      updateChildThread: (thread) => store.updateChildThread(thread),
      upsertWorkerRun: (record) => {
        store.upsertWorkerRun(record);
        startWorkerRunEvents(record);
      },
      onToolCompleted,
      captureUsage: metricsCapture.captureUsage,
      captureUsageDelta: captureAgentUsageDelta,
      snapshot,
    });
    const onAgentEvent = (event: AgentEvent) => {
      onEvent(event);
      if (event.type === "tool_result" && event.name === "mcp_server_save") {
        void listTools().then(setComposerTools).catch(() => {});
      }
    };
    const prepareOutbound = (
      contextMessages: ChatMessage[],
      conversation: ChatMessage[],
      options?: PrepareTurnOutboundOptions,
    ) =>
      prepareTurnOutbound({
        sessionId: id,
        contextMessages,
        conversation,
        model: turnModel,
        models: pickerModels,
        folder: turnFolder,
        toolContext: promptContext.toolContext,
        reasoningEffort: turnReasoningEffort,
        compactionInFlightRef,
        setChatNotice,
        createCompactionCheckpoint,
        clearAccountRuntime: (targetId) => store.clearAccountRuntime(targetId),
        skipAutoCompaction: options?.skipAutoCompaction,
        signal: options?.signal,
        reservedContextMessages: options?.reservedContextMessages,
        fixedCategories: options?.fixedCategories,
      });

    try {
      if (codexModel || claudeModel || opencodeModel || piModel) {
        const accountRuntime = useSessions
          .getState()
          .sessions.find((session) => session.id === id)?.accountRuntime;
        const accountResult = await runSelectedAccountRuntimeTurn({
          codexModel,
          claudeModel,
          opencodeModel,
          piModel,
          accountRuntime,
          promptContext,
          conversation: assistantStart.state.activeConversation,
          prepareOutbound,
          beginAssistant,
          checkpointWorkspace: createWorkspaceCheckpoint,
          workspace: turnFolder.trim() || undefined,
          reasoningEffort: turnReasoningEffort,
          toolApproval: turnToolApproval,
          toolApprovalGrant,
          planMode: turnPlanMode,
          allowClaudeSessionRecovery: options.claudeSessionRecoveryGrant,
          append,
          appendThinking,
          flush: () => streamBatcher.flush(),
          appendStreamEvent: (part) =>
            store.appendStreamEvent(id, assistantMessageId, part),
          completeStreamEvent: (name, part) =>
            store.completeStreamEvent(id, assistantMessageId, name, part),
          captureRuntimeMetrics: captureHarnessRuntimeMetrics,
          captureProviderLimit: metricsCapture.captureProviderLimit,
          onToolCompleted,
          onNativeWorker:
            turnDelegationPolicy === "auto" &&
            (turnToolApproval === "guarded" || turnPlanMode)
              ? (lifecycle) =>
                  store.upsertWorkerRun(
                    nativeWorkerRunRecord(
                      lifecycle,
                      id,
                      assistantMessageId,
                      turnModel,
                    ),
                  )
              : undefined,
          setCodexThreadId: (threadId) =>
            store.setAccountRuntime(id, { codexThreadId: threadId }),
          appendImage: (ev) => {
            appendAssistantMediaResult(
              id,
              codexImageMediaResult(ev, codexModel ?? ""),
            );
            store.appendStreamEvent(
              id,
              assistantMessageId,
              statusPart(
                "Generated image",
                ev.revised_prompt ? compactText(ev.revised_prompt) : undefined,
              ),
            );
          },
          ensureClaudeSessionId: () =>
            useSessions.getState().ensureClaudeSessionId(id),
          setOpenCodeSessionId: (sessionId) =>
            store.setAccountRuntime(id, { opencodeSessionId: sessionId }),
          setPiSessionId: (sessionId) =>
            store.setAccountRuntime(id, { piSessionId: sessionId }),
          streamHarnessRun,
          signal: controller.signal,
          models: pickerModels,
          runRef,
          snapshot,
        });
        if (accountResult?.status === "skipped") {
          resultStatus = "skipped";
          resultError = accountResult.error;
          if (
            accountResult.error?.startsWith(CLAUDE_SESSION_RECOVERY_REQUIRED)
          ) {
            const detail = accountResult.error
              .slice(CLAUDE_SESSION_RECOVERY_REQUIRED.length + 1)
              .trim();
            requestClaudeSessionRecoveryCard(
              id,
              sessionMessages(id).filter(
                (message) => message.id !== assistantMessageId,
              ),
              turnModel,
              detail,
            );
            resultError = undefined;
          }
        }
      } else if (useTools) {
        startChildThreadEvents(id);
        const agentResult = await runToolAgentTurn({
          promptContext,
          conversation: assistantStart.state.activeConversation,
          prepareOutbound,
          beginAssistant,
          checkpointWorkspace: createWorkspaceCheckpoint,
          streamAgentRun,
          agentId: turnActiveAgentId,
          model: turnModel,
          onEvent: onAgentEvent,
          signal: controller.signal,
          runMemoryContext,
          toolContext,
          reasoningEffort: turnReasoningEffort,
          runRef,
          snapshot,
          workspace: turnFolder.trim() || undefined,
          sourceSessionId: APP_SESSION_ID,
          models: pickerModels,
        });
        if (agentResult.status === "error") {
          resultStatus = "error";
          resultError = agentResult.error || "Agent run failed.";
        }
      } else {
        await runModelChatTurn({
          promptContext,
          conversation: assistantStart.state.activeConversation,
          prepareOutbound,
          beginAssistant,
          streamChat,
          model: turnModel,
          append,
          signal: controller.signal,
          appendThinking,
          captureUsage: metricsCapture.captureUsage,
          reasoningEffort: turnReasoningEffort,
          models: pickerModels,
          runRef,
          snapshot,
          workspace: turnFolder.trim() || undefined,
        });
      }
      if (resultStatus === "done") await streamBatcher.drain();
      else streamBatcher.flush();
    } catch (e) {
      const errorResult = handleTurnRuntimeError({
        error: e,
        assistantStarted: assistantStart.state.started,
        append,
        flush: () => streamBatcher.flush(),
        setChatNotice,
        appendStreamEvent: (part) =>
          store.appendStreamEvent(id, assistantMessageId, part),
        runRef,
        snapshot,
        signal: controller.signal,
      });
      resultStatus = errorResult.status;
      resultError = errorResult.error;
    } finally {
      const endedAt = Date.now();
      if (startCheckpoint) {
        try {
          const result = await runWorkspaceGitAction("complete_turn", {
            checkpoint: startCheckpoint,
            folder: turnFolder,
          });
          if (!result.ok) throw new Error(result.message);
        } catch (error) {
          store.appendStreamEvent(
            id,
            assistantMessageId,
            statusPart("Turn snapshot unavailable", String(error), "warning"),
          );
        }
      }
      const pendingApprovals = runRef.current?.steps.filter(
        (step) =>
          step.approval?.status === "pending" ||
          step.approval?.status === "decided" ||
          step.approval?.status === "delivered",
      ) ?? [];
      for (const step of pendingApprovals) {
        const approval = step.approval;
        if (!approval) continue;
        approval.status = "canceled";
        approval.resolvedAt = endedAt;
        store.completeStreamEvent(
          id,
          assistantMessageId,
          `approval:${approval.id}`,
          {
            kind: "event",
            eventType: "status",
            label: "Tool approval canceled",
            detail: step.arguments,
            icon: "tool",
            name: `approval:${approval.id}`,
            status: "done",
            approvalId: approval.id,
            approvalStatus: "canceled",
          },
        );
      }
      if (pendingApprovals.length) snapshot();
      const runtimeKind = accountRuntimeKind(turnModel);
      if (
        assistantStart.state.started &&
        runtimeKind &&
        runRef.current?.context &&
        (resultStatus === "error" || resultStatus === "aborted")
      ) {
        store.clearAccountRuntimeKind(id, runtimeKind);
      } else if (resultStatus === "done" && assistantStart.state.started) {
        if (codexModel) {
          store.setAccountRuntime(id, {
            codexLastSyncedMessageId: assistantMessageId,
          });
        } else if (claudeModel) {
          store.setAccountRuntime(id, {
            claudeLastSyncedMessageId: assistantMessageId,
          });
        } else if (opencodeModel) {
          store.setAccountRuntime(id, {
            opencodeLastSyncedMessageId: assistantMessageId,
          });
        } else if (piModel) {
          store.setAccountRuntime(id, {
            piLastSyncedMessageId: assistantMessageId,
          });
        }
      }
      if (assistantStart.state.started && pendingHotSwap?.toModel === turnModel) {
        store.setPendingHotSwap(id, undefined);
      }
      const finalMetrics = assistantStart.state.started
        ? responseMetricsForTurn({
            startedAt,
            endedAt,
            pausedMs: approvalWaitDuration(runRef.current, endedAt),
            model: turnModel,
            providers,
            codexModel,
            claudeModel,
            usage: metricsCapture.state.usage,
            costUsd: metricsCapture.state.costUsd,
            costSource: metricsCapture.state.costSource,
            limits: metricsCapture.state.limits,
          })
        : undefined;
      finalizeTurnRuntime({
        sessionId: id,
        model: turnModel,
        status: resultStatus,
        flush: () => streamBatcher.flush(),
        metrics: finalMetrics,
        commitResponseMetrics: (targetId, metrics) =>
          commitResponseMetrics(targetId, assistantMessageId, metrics),
        finalizeMessageArtifacts: (targetId) =>
          store.finalizeMessageArtifacts(targetId, assistantMessageId),
        clearController: (targetId) =>
          generationControllersRef.current.delete(targetId),
        setSessionGenerating: store.setSessionGenerating,
        setSessionUnread: store.setSessionUnread,
        activeSessionId: useSessions.getState().activeId,
        stopChildThreadEventsIfIdle,
        maybeGenerateAiThreadTitle,
        flushUserState: () => flushDeferredUserStateWrites("milim.sessions"),
        signal: controller.signal,
      });
    }
    return {
      status: resultStatus,
      messages: sessionMessages(id, assistantStart.state.activeConversation),
      error: resultError,
    };
  }

  function send() {
    sendComposerText(input);
  }

  async function runCustomSlashCommand(command: CustomSlashCommand, argument: string) {
    try {
      const prompt = await expandCustomSlashCommand(folder, command.name, argument);
      if (!prompt.trim()) {
        setChatNotice({ tone: "error", message: `/${command.name} expanded to an empty prompt.` });
        return;
      }
      sendComposerTextRef.current(prompt);
    } catch (error) {
      setChatNotice({
        tone: "error",
        message: error instanceof Error ? error.message : String(error),
      });
    }
  }

  function sendComposerText(rawText: string) {
    const text = rawText.trim();
    if (!text && pendingAttachments.length === 0 && pendingReviewComments.length === 0) return;
    if (rejectUnsupportedImageAttachments(pendingAttachments)) return;
    if (compactionInFlightRef.current) {
      setChatNotice({
        tone: "info",
        message: "Wait for context compaction to finish before sending.",
      });
      return;
    }
    if (pendingReview && (busy || goalComposerMode)) {
      setChatNotice({ tone: "info", message: "Send a review when this chat is idle and Goal mode is off." });
      return;
    }
    if (busy) {
      if (pendingReviewComments.length) {
        setChatNotice({ tone: "info", message: "Wait for the current reply before sending review comments." });
        return;
      }
      if (goalComposerMode) {
        setChatNotice({
          tone: "info",
          message: "Wait for the current reply to finish before starting a goal.",
        });
        return;
      }
      if (activeMediaTarget) {
        setChatNotice({
          tone: "error",
          message:
            "Wait for media generation to finish before sending another media prompt.",
        });
        return;
      }
      if (
        shouldQueueCanonicalFollowup(
          activeId,
          hostBusySessionIds,
          canonicalRunIdsRef.current.get(activeId),
        )
      ) {
        void queueCanonicalFollowup(text, pendingAttachments);
        return;
      }
      enqueueQueuedMessage(activeId, {
        content: text,
        attachments: pendingAttachments,
      });
      if (text) recordGlobalPrompt(text);
      setInput("");
      setPendingAttachments([]);
      setChatNotice({
        tone: "info",
        message:
          "Message queued. It will run after the current reply finishes.",
      });
      return;
    }
    if (activeMediaTarget) {
      if (!text) {
        setChatNotice({
          tone: "error",
          message: "Describe the media to generate before sending.",
        });
        return;
      }
      recordGlobalPrompt(text);
      void sendMediaPrompt(text, activeMediaTarget);
      return;
    }
    if (goalComposerMode) {
      if (!text) return;
      if (
        startGoalRun(
          {
            objective: text,
            successCriteria: "",
            constraints: "",
            developerMaxTurns: null,
          },
          pendingAttachments,
        )
      ) {
        recordGlobalPrompt(text);
        setInput("");
        setPendingAttachments([]);
        setGoalComposerSessions((current) => {
          const next = { ...current };
          delete next[activeId];
          return next;
        });
      }
      return;
    }
    const selectedModel = requireChatModel();
    if (!selectedModel) return;
    const attachments = pendingAttachments;
    const reviewComments = pendingReviewComments;
    const conversation = appendUserTurn(messages, text, attachments);
    if (pendingReview) {
      conversation[conversation.length - 1].reviewFromModel = pendingReview.fromModel;
    }
    if (reviewComments.length) {
      conversation[conversation.length - 1] = {
        ...conversation[conversation.length - 1],
        reviewComments,
      };
    }
    stickToBottomRef.current = true;
    setShowJumpToLatest(false);
    const sentId = conversation[conversation.length - 1]?.id;
    const enteringIds = peekEnteringMessageIds(
      new Set(messages.map((message) => message.id).filter((id): id is string => Boolean(id))),
      [sentId],
      !prefersReducedMotion(),
    );
    if (enteringIds.length) {
      setEnteringMessageIds((current) =>
        [...new Set([...current, ...enteringIds])],
      );
    }
    setMessages(activeId, conversation, { autoTitle: autoTitleChats });
    setInput("");
    setPendingAttachments([]);
    setPendingReviewComments([]);
    if (text) recordGlobalPrompt(text);
    void runTurnAndDrain(
      conversation,
      selectedModel,
    );
  }

  async function queueCanonicalFollowup(text: string, attachments: ChatAttachment[]) {
    try {
      const commandId = createControlCommandId();
      const managedPreviewRuntime = managedPreviewRuntimeForSession(useSessions.getState(), activeId);
      const result = await sendControlCommand({
        command_id: commandId,
        kind: "turn.send",
        thread_id: activeId,
        payload: {
          text: wireMessageContent({ role: "user", content: text, attachments }),
          display_text: text,
          attachments: controlAttachments(attachments),
          ...(managedPreviewRuntime ? { preview_runtime: managedPreviewRuntime } : {}),
        },
      });
      if (result.status !== "queued") throw new Error(result.message || `Control command ${result.status}.`);
      if (!result.queue_id) throw new Error("The queued turn did not return an ID.");
      const queuedTurn: ControlQueuedTurnV1 = {
        id: result.queue_id,
        thread_id: activeId,
        command_id: commandId,
        accepted_at_ms: Date.now(),
        display_text: text,
        attachments: controlAttachments(attachments),
      };
      setCanonicalQueuedTurns((current) => [
        ...current.filter((turn) => turn.id !== queuedTurn.id),
        queuedTurn,
      ]);
      if (text) recordGlobalPrompt(text);
      updateSessionComposerState(activeId, (current) => consumeComposerDraft(current, { text, attachments }));
      if (useSessions.getState().activeId === activeId) setChatNotice({ tone: "info", message: "Message queued. It will run after the current reply finishes." });
    } catch (error) {
      setChatNotice({ tone: "error", message: error instanceof Error ? error.message : String(error) });
    }
  }

  async function steerCanonicalRun() {
    const runId = canonicalActiveRun?.id;
    const text = input.trim();
    const attachments = pendingAttachments;
    if (!runId) {
      setChatNotice({ tone: "warning", message: "The active run is still syncing. Try steering again." });
      return;
    }
    if (!text && attachments.length === 0) return;
    if (rejectUnsupportedImageAttachments(attachments)) return;
    try {
      const managedPreviewRuntime = managedPreviewRuntimeForSession(useSessions.getState(), activeId);
      const result = await sendControlCommand({
        command_id: createControlCommandId(),
        kind: "turn.steer",
        thread_id: activeId,
        payload: {
          run_id: runId,
          text: wireMessageContent({ role: "user", content: text, attachments }),
          display_text: text,
          attachments: controlAttachments(attachments),
          ...(managedPreviewRuntime ? { preview_runtime: managedPreviewRuntime } : {}),
        },
      });
      if (result.status !== "accepted") throw new Error(result.message || `Control command ${result.status}.`);
      const inboxId = result.data
        && typeof result.data === "object"
        && !Array.isArray(result.data)
        && typeof result.data.inbox_id === "string"
        ? result.data.inbox_id
        : null;
      if (inboxId) {
        setCanonicalPendingInputs((current) => [
          ...current.filter((item) => item.id !== inboxId),
          {
            id: inboxId,
            thread_id: activeId,
            target_run_id: runId,
            kind: "steer",
            state: "pending",
            display_text: text,
            attachments: controlAttachments(attachments),
            created_at_ms: Date.now(),
          },
        ]);
      }
      if (text) recordGlobalPrompt(text);
      updateSessionComposerState(activeId, (current) => consumeComposerDraft(current, { text, attachments }));
      if (useSessions.getState().activeId === activeId) setChatNotice(null);
    } catch (error) {
      setChatNotice({ tone: "error", message: error instanceof Error ? error.message : String(error) });
    }
  }

  function sendArtifactFixPrompt(prompt: string) {
    const text = prompt.trim();
    if (!text) return;
    enqueueQueuedMessage(activeId, { content: text });
    setChatNotice({
      tone: "info",
      message: "Fix prepared in the editable message queue.",
    });
  }

  function executePlan(messageIndex: number, planMessage: ChatMessage) {
    if (busy || activeMediaTarget) return;
    const planText = wireMessageContent(planMessage).trim();
    if (!planText) return;
    const selectedModel = requireChatModel();
    if (!selectedModel) return;
    const now = Date.now();
    const baseMessages = messages.map((message, index) =>
      index === messageIndex
        ? { ...message, plan: { status: "executed" as const, executedAt: now } }
        : message,
    );
    setChatNotice({ tone: "info", message: "Plan approved. Executing..." });
    void writeCanonicalExecutionSettings(
      activeId,
      { plan_mode: false },
      { planMode: false },
    ).then(() =>
      runTurnAndDrain(
        appendUserTurn(baseMessages, executePlanPrompt(planText)),
        selectedModel,
      ),
    ).catch(() => {});
  }

  /**
   * Answer the decision an assistant turn ended on (`ask_user` or
   * `exit_plan_mode`) with the next turn. Rust closes the decision when it
   * accepts the turn and rejects a stale or second answer.
   */
  function answerUserDecision(
    decisionMessage: ChatMessage,
    response: UserDecisionResponseV1,
    text: string,
  ): boolean {
    const decision = decisionMessage.userDecision;
    const answerText = text.trim();
    if (busy || activeMediaTarget || !decision || decision.status !== "pending" || !answerText) {
      return false;
    }
    const selectedModel = requireChatModel();
    if (!selectedModel) return false;
    const conversation = appendUserTurn(messages, answerText);
    conversation[conversation.length - 1] = {
      ...conversation[conversation.length - 1],
      answersDecision: userDecisionAnswer(decision, response),
    };
    stickToBottomRef.current = true;
    setShowJumpToLatest(false);
    if (response !== "approve_plan") {
      void runTurnAndDrain(conversation, selectedModel);
      return true;
    }
    // Rust also turns plan mode off when it accepts the approval; this keeps
    // the composer's Plan Mode toggle in step.
    setChatNotice({ tone: "info", message: "Plan approved. Implementing..." });
    void writeCanonicalExecutionSettings(
      activeId,
      { plan_mode: false },
      { planMode: false },
    ).then(() => runTurnAndDrain(conversation, selectedModel)).catch(() => {});
    return true;
  }

  /** Re-run the last user turn (drop trailing assistant message(s)). */
  function regenerate() {
    if (busy) return;
    const convo = regenerateTurnConversation(messages);
    if (!convo) return;
    const last = convo[convo.length - 1];
    if (activeMediaTarget && last?.role === "user" && last.content.trim()) {
      void sendMediaPrompt(
        last.content.trim(),
        activeMediaTarget,
        convo.slice(0, -1),
        false,
      );
      return;
    }
    void runTurnAndDrain(convo, undefined, { canonicalAction: "regenerate" });
  }

  /** Replace the user message at `index`, drop everything after it, re-run. */
  function editResend(index: number, newText: string) {
    setEditing(null);
    const text = newText.trim();
    if (busy || !text) return;
    if (activeMediaTarget) {
      void sendMediaPrompt(
        text,
        activeMediaTarget,
        messages.slice(0, index),
        false,
      );
      return;
    }
    const convo = editResendConversation(messages, index, text);
    if (!convo) return;
    void runTurnAndDrain(convo, undefined, { legacyRuntime: true });
  }

  async function stopSessionRun(sessionId: string) {
    const canonicalRunId = canonicalRunIdsRef.current.get(sessionId);
    if (canonicalRunId) {
      const result = await sendControlCommand({
        command_id: createControlCommandId(),
        kind: "turn.stop",
        thread_id: sessionId,
        payload: { run_id: canonicalRunId },
      });
      if (result.status !== "applied") {
        throw new Error(result.message || "The canonical run could not be stopped.");
      }
      generationControllersRef.current.get(sessionId)?.abort();
      return;
    }
    const workerRun = useSessions
      .getState()
      .workerRuns.find(
        (record) =>
          record.run.parent_thread_id === sessionId &&
          record.run.status === "running",
      );
    if (workerRun) {
      approvedWorkerRunsRef.current.delete(workerRun.run.id);
      const store = useSessions.getState();
      store.setWorkerRunPending(sessionId, workerRun.run.id, false);
      store.upsertWorkerRun(await stopWorkerRun(workerRun.run.id));
    }
    const session = useSessions
      .getState()
      .sessions.find((item) => item.id === sessionId);
    if (
      session?.worker?.status === "queued" ||
      session?.worker?.status === "running"
    ) {
      const thread = await stopChildThread(sessionId);
      useSessions.getState().updateChildThread(thread);
      return;
    }
    generationControllersRef.current.get(sessionId)?.abort();
  }

  function stop() {
    void stopSessionRun(activeId).catch((error) =>
      setChatNotice({
        tone: "error",
        message: `Worker stop failed: ${error instanceof Error ? error.message : String(error)}`,
      }),
    );
  }

  function focusComposer() {
    window.requestAnimationFrame(() => {
      document
        .querySelector<HTMLTextAreaElement>('[data-testid="composer-input"]')
        ?.focus();
    });
  }

  function openChatSearch() {
    setChatSearchOpen(true);
  }

  function clearRecentThreadSwitcherTimer() {
    if (recentThreadSwitcherTimerRef.current == null) return;
    window.clearTimeout(recentThreadSwitcherTimerRef.current);
    recentThreadSwitcherTimerRef.current = null;
  }

  function scheduleRecentThreadSwitcherClose() {
    clearRecentThreadSwitcherTimer();
    recentThreadSwitcherTimerRef.current = window.setTimeout(() => {
      setRecentThreadSwitcher(null);
      recentThreadSwitcherTimerRef.current = null;
    }, RECENT_THREAD_SWITCHER_CLOSE_MS);
  }

  function closeRecentThreadSwitcher() {
    clearRecentThreadSwitcherTimer();
    setRecentThreadSwitcher(null);
  }

  async function switchVisibleSession(id: string) {
    if (id === activeId) return;
    if (!(await requestWorkspaceEditorLeave("navigate"))) return;
    switchToSession(id);
  }

  function selectRecentThread(id: string) {
    closeRecentThreadSwitcher();
    switchVisibleSession(id);
  }

  function switchToPreviousThread() {
    if (recentThreadSwitcher?.items.length) {
      const activeIndex = nextRecentThreadSwitcherIndex(
        recentThreadSwitcher.activeIndex,
        recentThreadSwitcher.items.length,
      );
      const next = { ...recentThreadSwitcher, activeIndex };
      const nextId = next.items[activeIndex]?.id;
      setRecentThreadSwitcher(next);
      scheduleRecentThreadSwitcherClose();
      if (nextId) switchVisibleSession(nextId);
      return;
    }

    const items = recentThreadSwitcherItems(
      recentThreadIdsRef.current,
      activeId,
      sessionSummaries,
      projects,
    );
    const nextId = items[0]?.id;
    if (!nextId) return;
    setRecentThreadSwitcher({ items, activeIndex: 0 });
    scheduleRecentThreadSwitcherClose();
    switchVisibleSession(nextId);
  }

  function startShortcutNewChat() {
    setInput("");
    setPendingAttachments([]);
    setChatNotice(null);
    void createInteractiveChat();
    focusComposer();
  }

  function stopFromShortcut() {
    if (!busy) return;
    const now = Date.now();
    if (now <= stopShortcutConfirmUntilRef.current) {
      stopShortcutConfirmUntilRef.current = 0;
      if (stopShortcutConfirmTimerRef.current != null) {
        window.clearTimeout(stopShortcutConfirmTimerRef.current);
        stopShortcutConfirmTimerRef.current = null;
      }
      stop();
      return;
    }

    const message = `Press ${shortcutLabel(appShortcuts.stopGeneration)} again to stop generation.`;
    stopShortcutConfirmUntilRef.current = now + 2000;
    setChatNotice({ tone: "info", message });
    if (stopShortcutConfirmTimerRef.current != null)
      window.clearTimeout(stopShortcutConfirmTimerRef.current);
    stopShortcutConfirmTimerRef.current = window.setTimeout(() => {
      stopShortcutConfirmUntilRef.current = 0;
      setChatNotice((notice) => (notice?.message === message ? null : notice));
      stopShortcutConfirmTimerRef.current = null;
    }, 2000);
  }

  const themeIsDark = useTheme((s) => s.theme.isDark);
  const settledThreadsEnabled = useUiPreferences((s) => s.settledThreadsEnabled);
  const threadActionsAvailable = activeSessionExists && messages.length > 0;
  const archiveAvailable =
    threadActionsAvailable && (!settledThreadsEnabled || Boolean(activeSettledAt));
  const gitPanelOpen = sidePanelVisible && inspectorTab === "git";
  const previewPanelOpen = sidePanelVisible && inspectorTab === "preview";
  const codePanelOpen = sidePanelVisible && inspectorTab === "code";

  useEffect(() => {
    const onOpenManager = (event: Event) => {
      const id = managerIdFromEvent(event);
      if (id === "providers") setProvidersOpen(true);
      else if (id === "memory") {
        setMemoryTarget(null);
        setMemoryOpen(true);
      }
    };
    window.addEventListener(OPEN_MANAGER_EVENT, onOpenManager);
    return () => window.removeEventListener(OPEN_MANAGER_EVENT, onOpenManager);
  }, []);

  function toggleGitPanelFromCommand() {
    if (gitPanelOpen) closeGitPanel();
    else void openGitPanel();
  }

  function togglePreviewPanelFromCommand() {
    if (previewPanelOpen) void closePreview();
    else void openPreviewInspector();
  }

  function toggleCodePanelFromCommand() {
    if (codePanelOpen) void closePreview();
    else void openArtifactSidePanel("code");
  }

  function toggleThemeFromCommand() {
    const theme = useTheme.getState();
    const next = theme.builtins.find((item) => item.isDark !== theme.theme.isDark);
    if (next) theme.setTheme(next.id);
  }

  function sessionTitle(id: string): string {
    return useSessions.getState().sessions.find((x) => x.id === id)?.title ?? "";
  }

  async function renameActiveThreadFromCommand() {
    const id = activeId;
    const title = await promptApp({
      title: "Rename chat",
      message: "Choose a new name for this chat.",
      confirmLabel: "Rename",
      input: { label: "Chat name", defaultValue: sessionTitle(id) },
    });
    if (title == null) return;
    useSessions.getState().rename(id, title.trim());
  }

  async function branchActiveThreadFromCommand() {
    try {
      const forkedId = await branchCanonicalSession(activeId);
      if (!forkedId || useSessions.getState().activeId !== forkedId) return;
      setChatNotice({ tone: "info", message: "Thread branched." });
      focusComposer();
    } catch (error) {
      setChatNotice({ tone: "error", message: `Could not branch thread: ${error instanceof Error ? error.message : String(error)}` });
    }
  }

  async function archiveActiveThreadFromCommand() {
    if (!archiveAvailable) return;
    const id = activeId;
    const title = sessionTitle(id).trim() || "this chat";
    if (!(await confirmApp({
      title: "Archive chat?",
      message: `Archive "${title}"? Archived chats can be restored from Settings > Data & privacy.`,
      confirmLabel: "Archive",
    }))) return;
    if (!(await requestWorkspaceEditorLeave("navigate"))) return;
    useSessions.getState().archiveSession(id);
  }

  function prefillSlashCommandFromPalette(id: string) {
    setInput((current) => (current.trim() ? `/${id} ${current}` : `/${id} `));
    focusComposerInput();
  }

  const paletteCommands: RuntimeCommand[] = buildCommandRegistry({
    shortcuts: appShortcuts,
    state: {
      busy,
      inTauri,
      sidebarPlacement: threadNavigationPlacement === "sidebar",
      sidebarOpen,
      threadCount: sessionSummaries.length,
      threadActionsAvailable,
      archiveAvailable,
      gitAvailable: Boolean(folder.trim() && canOpenGitPanel),
      gitOpen: gitPanelOpen,
      previewOpen: previewPanelOpen,
      codeAvailable: Boolean(activeArtifactSelection || folder.trim()),
      codeOpen: codePanelOpen,
      planMode,
      darkTheme: themeIsDark,
    },
    actions: {
      newChat: startShortcutNewChat,
      focusComposer,
      openComposerSuggestions: () => window.dispatchEvent(new Event("milim:open-composer-suggestions")),
      toggleSidebar,
      previousThread: switchToPreviousThread,
      stopGeneration: stop,
      openSettings: onOpenSettings,
      openDiagnostics: () => {
        void openDiagnosticsFolder().catch((error) =>
          setChatNotice({
            tone: "error",
            message: error instanceof Error ? error.message : String(error),
          }),
        );
      },
      openManager: requestOpenManager,
      openModelPicker: requestOpenModelPicker,
      toggleGitPanel: toggleGitPanelFromCommand,
      togglePreviewPanel: togglePreviewPanelFromCommand,
      toggleCodePanel: toggleCodePanelFromCommand,
      togglePlanMode: () => setPlanModeActive(!planMode),
      toggleTheme: toggleThemeFromCommand,
      renameThread: () => void renameActiveThreadFromCommand(),
      branchThread: () => void branchActiveThreadFromCommand(),
      exportThread: () => void exportSessionById(activeId, threadExportFormat),
      archiveThread: () => void archiveActiveThreadFromCommand(),
      runSlashCommand: (id, argument = "") => {
        runSlashCommand(id, argument);
      },
      prefillSlashCommand: prefillSlashCommandFromPalette,
    },
  });

  function shortcutTargetBlocked(target: EventTarget | null): boolean {
    if (!(target instanceof HTMLElement)) return false;
    return Boolean(
      target.closest('[role="dialog"], [data-shortcut-recorder="true"]'),
    );
  }

  // The listener is registered once and calls the latest render's handler,
  // so shortcuts such as Stop never act on a stale `stop`/`busy` closure.
  const shortcutKeyDownRef = useRef<
    (event: globalThis.KeyboardEvent) => void
  >(() => {});
  useLayoutEffect(() => {
    shortcutKeyDownRef.current = (event: globalThis.KeyboardEvent) => {
      if (event.defaultPrevented || shortcutTargetBlocked(event.target)) return;
      if (recentThreadSwitcher && event.key === "Escape") {
        event.preventDefault();
        closeRecentThreadSwitcher();
        return;
      }
      if (shortcutMatchesEvent(appShortcuts.newChat, event)) {
        event.preventDefault();
        startShortcutNewChat();
      } else if (shortcutMatchesEvent(appShortcuts.focusSearch, event)) {
        event.preventDefault();
        openChatSearch();
      } else if (shortcutMatchesEvent(appShortcuts.focusComposer, event)) {
        event.preventDefault();
        focusComposer();
      } else if (shortcutMatchesEvent(appShortcuts.openComposerSuggestions, event)) {
        event.preventDefault();
        window.dispatchEvent(new Event("milim:open-composer-suggestions"));
      } else if (
        threadNavigationPlacement === "sidebar" &&
        shortcutMatchesEvent(appShortcuts.toggleSidebar, event)
      ) {
        event.preventDefault();
        toggleSidebar();
      } else if (shortcutMatchesEvent(appShortcuts.previousThread, event)) {
        event.preventDefault();
        switchToPreviousThread();
      } else if (shortcutMatchesEvent(appShortcuts.openSettings, event)) {
        event.preventDefault();
        onOpenSettings();
      } else if (shortcutMatchesEvent(appShortcuts.openModelPicker, event)) {
        event.preventDefault();
        requestOpenModelPicker();
      } else if (shortcutMatchesEvent(appShortcuts.toggleGitPanel, event)) {
        event.preventDefault();
        if (gitPanelOpen || (folder.trim() && canOpenGitPanel)) toggleGitPanelFromCommand();
      } else if (shortcutMatchesEvent(appShortcuts.togglePreviewPanel, event)) {
        event.preventDefault();
        togglePreviewPanelFromCommand();
      } else if (shortcutMatchesEvent(appShortcuts.togglePlanMode, event)) {
        event.preventDefault();
        setPlanModeActive(!planMode);
      } else if (shortcutMatchesEvent(appShortcuts.archiveThread, event)) {
        event.preventDefault();
        void archiveActiveThreadFromCommand();
      } else if (shortcutMatchesEvent(appShortcuts.stopGeneration, event)) {
        event.preventDefault();
        stopFromShortcut();
      }
    };
  });
  useEffect(() => {
    const onKeyDown = (event: globalThis.KeyboardEvent) =>
      shortcutKeyDownRef.current(event);
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, []);

  function promoteQueuedMessage(messageId: string) {
    const first =
      useSessions.getState().queuedMessagesBySession[activeId]?.[0]?.id;
    if (first && first !== messageId)
      moveQueuedMessage(activeId, messageId, first, "before");
  }

  async function moveCanonicalQueuedMessage(
    messageId: string,
    targetId: string,
    position: "before" | "after",
  ) {
    const result = await sendControlCommand({
      command_id: createControlCommandId(),
      kind: "turn.queue_move",
      thread_id: activeId,
      payload: {
        queue_id: messageId,
        target_id: targetId,
        position,
      },
    });
    if (result.status !== "applied") {
      throw new Error(result.message || "The queued message could not be moved.");
    }
    setCanonicalQueuedTurns((current) =>
      moveItemById(current, messageId, targetId, position),
    );
  }

  function moveQueuedMessageFromTray(
    item: QueuedMessageTrayItem,
    target: QueuedMessageTrayItem,
    position: "before" | "after",
  ) {
    const messageId = item.id;
    const targetId = target.id;
    const canonicalSource = item.source === "canonical";
    const canonicalTarget = target.source === "canonical";
    if (canonicalSource && canonicalTarget) {
      void moveCanonicalQueuedMessage(messageId, targetId, position).catch(
        (error) =>
          setChatNotice({
            tone: "error",
            message: error instanceof Error ? error.message : String(error),
          }),
      );
      return;
    }
    if (!canonicalSource && !canonicalTarget) {
      moveQueuedMessage(activeId, messageId, targetId, position);
      return;
    }
    setChatNotice({
      tone: "info",
      message: "Queued messages from different runtimes cannot be interleaved.",
    });
  }

  async function removeCanonicalQueuedMessage(messageId: string) {
    const result = await sendControlCommand({
      command_id: createControlCommandId(),
      kind: "turn.queue_delete",
      thread_id: activeId,
      payload: { queue_id: messageId },
    });
    if (result.status !== "applied") {
      throw new Error(result.message || "The queued message could not be removed.");
    }
    setCanonicalQueuedTurns((current) =>
      current.filter((turn) => turn.id !== messageId),
    );
  }

  function removeQueuedMessageFromTray(item: QueuedMessageTrayItem) {
    if (item.source === "legacy") {
      removeQueuedMessage(activeId, item.id);
      return;
    }
    void removeCanonicalQueuedMessage(item.id).catch((error) =>
      setChatNotice({
        tone: "error",
        message: error instanceof Error ? error.message : String(error),
      }),
    );
  }

  async function activateCanonicalQueuedMessage(item: QueuedMessageTrayItem) {
    if (queueInterrupts[activeId]) return;
    const interrupting = busy;
    try {
      if (interrupting) {
        setQueueInterrupts((current) => ({ ...current, [activeId]: item.id }));
      }
      const result = await sendControlCommand({
        command_id: createControlCommandId(),
        kind: "turn.queue_resume",
        thread_id: activeId,
        payload: { queue_id: item.id, interrupt_active: interrupting },
      });
      if (result.status !== "accepted") {
        throw new Error(result.message || "The queued message could not be started.");
      }
      setCanonicalQueuedTurns((current) =>
        current.filter((turn) => turn.id !== item.id),
      );
      setQueueInterrupts((current) => {
        const next = { ...current };
        delete next[activeId];
        return next;
      });
      setChatNotice({
        tone: "info",
        message: interrupting
          ? "Interrupting the current response; the selected message will run next."
          : "Running the selected queued message.",
      });
    } catch (error) {
      setQueueInterrupts((current) => {
        const next = { ...current };
        delete next[activeId];
        return next;
      });
      throw error;
    }
  }

  function activateQueuedMessage(item: QueuedMessageTrayItem) {
    if (queueInterrupts[activeId]) return;
    if (item.source === "canonical") {
      void activateCanonicalQueuedMessage(item).catch((error) =>
        setChatNotice({
          tone: "error",
          message: error instanceof Error ? error.message : String(error),
        }),
      );
      return;
    }
    if (activeMediaTarget) {
      setChatNotice({
        tone: "error",
        message: "Choose a chat model before running queued messages.",
      });
      return;
    }
    const selectedModel = requireChatModel();
    if (!selectedModel) return;
    promoteQueuedMessage(item.id);
    if (!busy) {
      void drainQueuedMessages(activeId, selectedModel);
      return;
    }
    const sessionId = activeId;
    setQueueInterrupts((current) => ({
      ...current,
      [sessionId]: item.id,
    }));
    void stopSessionRun(sessionId).catch((error) => {
      setQueueInterrupts((current) => {
        if (current[sessionId] !== item.id) return current;
        const next = { ...current };
        delete next[sessionId];
        return next;
      });
      setChatNotice({
        tone: "error",
        message: `Interrupt failed: ${error instanceof Error ? error.message : String(error)}`,
      });
    });
  }

  async function editQueuedMessage(item: QueuedMessageTrayItem) {
    if (input.trim() || pendingAttachments.length > 0) {
      setChatNotice({
        tone: "info",
        message: "Clear the composer before editing a queued message.",
      });
      return;
    }
    if (item.source === "canonical") {
      try {
        await removeCanonicalQueuedMessage(item.id);
      } catch (error) {
        setChatNotice({
          tone: "error",
          message: error instanceof Error ? error.message : String(error),
        });
        return;
      }
    } else {
      removeQueuedMessage(activeId, item.id);
    }
    setInput(item.content);
    setPendingAttachments(item.attachments ?? []);
    setChatNotice({
      tone: "info",
      message: "Queued message moved back to composer.",
    });
    window.requestAnimationFrame(() => {
      document
        .querySelector<HTMLTextAreaElement>('[data-testid="composer-input"]')
        ?.focus();
    });
  }

  const emptyThread = messages.length === 0;
  const showTranscriptThinking =
    activeTurnBusy && messages[messages.length - 1]?.role !== "assistant";
  const activeAssistantRuntime = useMemo(() => {
    if (!busy) return { run: null, streamParts: undefined };
    let run: RunTrace | null = null;
    let streamParts: ChatStreamPart[] | undefined;
    for (let i = messages.length - 1; i >= 0; i -= 1) {
      const message = messages[i];
      if (message.role !== "assistant") continue;
      run ??= message.run?.status === "running" ? message.run : null;
      streamParts ??= message.streamParts?.length
        ? message.streamParts
        : undefined;
      if (run && streamParts) break;
    }
    return { run, streamParts };
  }, [busy, messages]);
  const activeRun = activeAssistantRuntime.run;
  const activeStreamParts = activeAssistantRuntime.streamParts;
  const debugPreviewControlActivity =
    typeof window === "undefined"
      ? null
      : previewControlActivityFromDebugUrl(window.location.href);
  const streamPreviewControlActivity =
    previewControlActivityFromStreamParts(activeStreamParts);
  const streamPreviewControlActivityId =
    streamPreviewControlActivity?.id ?? null;
  const [recentPreviewControlActivity, setRecentPreviewControlActivity] =
    useState<ReturnType<typeof previewControlActivityFromStreamParts>>(null);
  useEffect(() => {
    if (!streamPreviewControlActivity) return;
    setRecentPreviewControlActivity(streamPreviewControlActivity);
    const timer = window.setTimeout(
      () => setRecentPreviewControlActivity(null),
      1900,
    );
    return () => window.clearTimeout(timer);
  }, [streamPreviewControlActivityId]);
  const previewControlActivity =
    debugPreviewControlActivity ??
    streamPreviewControlActivity ??
    recentPreviewControlActivity;
  const canOpenArtifactPanel = Boolean(activeArtifactSelection || folder.trim());

  async function openPreviewInspector() {
    if (inspectorTab === "code" && !(await requestWorkspaceEditorLeave("navigate"))) return;
    rememberInspectorInvoker();
    if (activeInspectorPreviewSource === "artifact" && !canOpenArtifactPanel) {
      selectPreviewSource(
        availablePreviewSources.includes("app") ? "app" : "url",
      );
    }
    setSessionInspectorTab(activeId, "preview");
  }

  function moveInspectorTabFocus(event: KeyboardEvent<HTMLDivElement>) {
    if (![
      "ArrowLeft",
      "ArrowRight",
      "Home",
      "End",
    ].includes(event.key)) return;
    const tabs = Array.from(
      event.currentTarget.querySelectorAll<HTMLButtonElement>(
        '[role="tab"]:not(:disabled)',
      ),
    );
    const currentIndex = tabs.indexOf(document.activeElement as HTMLButtonElement);
    if (!tabs.length || currentIndex < 0) return;
    event.preventDefault();
    const nextIndex =
      event.key === "Home"
        ? 0
        : event.key === "End"
          ? tabs.length - 1
          : (currentIndex + (event.key === "ArrowRight" ? 1 : -1) + tabs.length) % tabs.length;
    tabs[nextIndex]?.focus();
    tabs[nextIndex]?.click();
  }

  const inspectorTabSwitcher = (
    <div
      className="side-panel-switcher"
      role="tablist"
      aria-label="Inspector"
      onKeyDown={moveInspectorTabFocus}
    >
      <button
        id="inspector-tab-preview"
        type="button"
        className={inspectorTab === "preview" ? "active" : ""}
        role="tab"
        aria-selected={inspectorTab === "preview"}
        aria-controls="inspector-panel-preview"
        tabIndex={inspectorTab === "preview" ? 0 : -1}
        onClick={openPreviewInspector}
      >
        <Eye size={14} />
        <span>Preview</span>
      </button>
      {canOpenArtifactPanel && (
        <button
          id="inspector-tab-code"
          type="button"
          className={inspectorTab === "code" ? "active" : ""}
          role="tab"
          aria-selected={inspectorTab === "code"}
          aria-controls="inspector-panel-code"
          tabIndex={inspectorTab === "code" ? 0 : -1}
          onClick={() => openArtifactSidePanel("code")}
        >
          <Code size={14} />
          <span>Code</span>
        </button>
      )}
      {canShowGitPanel && (
        <button
          id="inspector-tab-git"
          type="button"
          className={inspectorTab === "git" ? "active" : ""}
          role="tab"
          aria-selected={inspectorTab === "git"}
          aria-controls="inspector-panel-git"
          tabIndex={inspectorTab === "git" ? 0 : -1}
          onClick={() => openGitPanel()}
        >
          <GitBranch size={14} />
          <span>Git</span>
        </button>
      )}
      <button
        id="inspector-tab-workers"
        type="button"
        className={inspectorTab === "workers" ? "active" : ""}
        role="tab"
        aria-selected={inspectorTab === "workers"}
        aria-controls="inspector-panel-workers"
        tabIndex={inspectorTab === "workers" ? 0 : -1}
        onClick={() => openWorkersInspector()}
      >
        <UserRound size={14} />
        <span>Workers</span>
      </button>
    </div>
  );

  messageRowActionsRef.current = {
    openContextMenu,
    setInspectorTab: setSessionInspectorTab,
    openWorkers: openWorkersInspector,
    preparePreviewRuntimeForArtifacts,
    openPreviewArtifact,
    artifactRevisionChoice,
    executePlan,
    answerUserDecision,
    restoreWorkspaceCheckpoint,
    forkThreadAt,
    setEditing,
    deleteMessageAt,
    regenerate,
    startBaton: (action, messageIndex) =>
      setBatonRequest({ action, messageIndex }),
    prepareReviewFixes: (route, draft) =>
      requestHotSwap({ model: route }, "switch", undefined, draft),
    undoTurnChanges,
    reviewTurnChanges,
    retryTurnReview: () => setTurnReviewRevision((value) => value + 1),
    openGit: () => openGitPanel(),
    editResend,
    editMessageInPlace,
    approveToolApproval,
    denyToolApproval,
    handleSaveArtifact,
    handlePreviewArtifact,
    handleCheckArtifact,
    handleOpenArtifact,
    openAttachment,
    onOpenSchedules,
  };
  // Draft changes rerender ChatView; keep virtual spacers stable while typing.
  const estimatedRowHeight = useMemo(
    () => estimatedMessageRowHeight(),
    [activeId, messageWindowStart, messages.length],
  );
  const transcriptTopSpacer = transcriptSpacerHeight(
    messageWindowStart,
    estimatedRowHeight,
    MESSAGE_ROW_GAP,
    knownMessageRowHeights(0, messageWindowStart),
  );
  const transcriptBottomSpacer = transcriptSpacerHeight(
    messages.length - messageWindowEnd,
    estimatedRowHeight,
    MESSAGE_ROW_GAP,
    knownMessageRowHeights(messageWindowEnd, messages.length),
  );
  const mountedMessages = messages.slice(
    messageWindowStart,
    messageWindowEnd,
  );

  return (
    <div
      className={"chat" + (emptyThread ? " chat-empty" : "")}
      data-testid="chat-shell"
    >
      <div
        ref={chatBodyRef}
        className={`chat-body${panelsStacked ? " inspector-stacked" : ""}${previewPanelOverlay && !panelsStacked ? " inspector-overlay" : ""}`}
        style={previewPanelStyle}
      >
        <div
          className={`chat-main${contextPanelOpen ? " context-open" : ""}`}
          data-thread-link-drop-target={activeId}
          data-linked-thread-ids={linkedThreads.map((link) => link.target_thread_id).join(" ")}
        >
          <div className="chat-main-actions">
            {folder.trim() && <WorkspaceLauncherButton folder={folder} />}
            {!contextPanelOpen && (
              <button
                ref={contextLauncherRef}
                className="icon-btn context-open-btn"
                data-testid="open-context-panel"
                type="button"
                title="Open context"
                aria-label="Open context"
                aria-expanded="false"
                aria-controls="quick-summary-panel"
                onClick={openContextPanel}
              >
                <FileText size={15} />
              </button>
            )}
            {!sidePanelVisible && (
              <button
                className="icon-btn preview-open-btn"
                data-testid="open-artifact-browser"
                title={inspectorLauncherLabel}
                aria-label={inspectorLauncherLabel}
                onClick={openSelectedSidePanel}
              >
                <PanelIcon size={16} />
              </button>
            )}
          </div>
          <div className="chat-scroll-shell">
            <div
              className="chat-scroll"
              ref={chatScrollRef}
              onScroll={updateAutoScrollCoupling}
            >
              <div className="chat-transcript-content" ref={transcriptContentRef}>
                {!emptyThread && (
                  <div className="messages">
                  {transcriptTopSpacer > 0 && (
                    <div
                      aria-hidden="true"
                      data-testid="transcript-top-spacer"
                      style={{ height: transcriptTopSpacer }}
                    />
                  )}
                  {mountedMessages.map((m, offset) => {
                    const i = messageWindowStart + offset;
                    if (workerRunSynthesisId(m)) return null;
                    const messageIsCompaction = isCompactionCheckpoint(m);
                    const isApprovalMessage = Boolean(m.approval);
                    const isLastAssistant =
                      m.role === "assistant" &&
                      !messageIsCompaction &&
                      !isApprovalMessage &&
                      i === messages.length - 1;
                    const messageTurnChangesKey = m.workspaceCheckpoint
                      ? `${activeId}:${m.id ?? i}:${m.workspaceCheckpoint.ref}`
                      : "";
                    const rowId = transcriptMessageRenderId(activeId, m, i);
                    return (
                      <div
                        key={rowId}
                        ref={messageRowRef(rowId)}
                        className="transcript-window-row"
                        data-message-window-id={rowId}
                        data-message-thread-id={activeId}
                        data-message-index={i}
                      >
                        <MessageRow
                          activeId={activeId}
                          appSessionId={APP_SESSION_ID}
                          message={m}
                          index={i}
                          isEditing={editing === i}
                          isLastAssistant={isLastAssistant}
                          assistantStreaming={busy && isLastAssistant}
                          busy={busy}
                          activeMediaTargetPresent={Boolean(activeMediaTarget)}
                          folderIsEmpty={!folder.trim()}
                          workspaceFolder={folder}
                          activeRun={activeRun}
                          previewArtifacts={previewArtifactsForMessage(m)}
                          previewAppBusy={previewAppBusy}
                          previewAppStatus={activePreviewAppStatus}
                          toolApproval={toolApproval}
                          turnReview={
                            isLastAssistant &&
                            turnReview?.key === messageTurnChangesKey
                              ? turnReview
                              : null
                          }
                          actionsRef={messageRowActionsRef}
                          entering={Boolean(
                            lastAnimatedThreadIdRef.current === activeId &&
                              m.id &&
                              enteringMessageIds.includes(m.id),
                          )}
                          onEntered={markMessageEntered}
                        />
                      </div>
                    );
                  })}
                  {pendingSteerTranscriptMessages.map((message, offset) => (
                    <div
                      key={message.id}
                      className="transcript-window-row"
                      data-message-thread-id={activeId}
                      data-testid="pending-steer-transcript-row"
                    >
                      <MessageRow
                        activeId={activeId}
                        appSessionId={APP_SESSION_ID}
                        message={message}
                        index={messages.length + offset}
                        isEditing={false}
                        isLastAssistant={false}
                        assistantStreaming={false}
                        busy
                        activeMediaTargetPresent={Boolean(activeMediaTarget)}
                        folderIsEmpty={!folder.trim()}
                        workspaceFolder={folder}
                        activeRun={activeRun}
                        previewAppBusy={previewAppBusy}
                        previewAppStatus={activePreviewAppStatus}
                        toolApproval={toolApproval}
                        actionsRef={messageRowActionsRef}
                      />
                    </div>
                  ))}
                  {transcriptBottomSpacer > 0 && (
                    <div
                      aria-hidden="true"
                      data-testid="transcript-bottom-spacer"
                      style={{ height: transcriptBottomSpacer }}
                    />
                  )}
                  {showTranscriptThinking && (
                    <div
                      className="transcript-window-row"
                      data-testid="transcript-thinking"
                    >
                      <div className="msg assistant">
                        <div className="msg-content" dir="auto">
                          <AssistantMessage content="" streaming />
                        </div>
                      </div>
                    </div>
                  )}
                  </div>
                )}
                {!emptyThread && runningWorkerRuns.length > 0 && (
                  <div
                    className="transcript-worker-runs"
                    data-testid="transcript-worker-runs"
                  >
                    {runningWorkerRuns.map((record) => (
                      <WorkerRunEvent
                        key={record.run.id}
                        record={record}
                        onOpen={() => openWorkersInspector(record.run.id)}
                      />
                    ))}
                  </div>
                )}
              </div>
            </div>
            {showJumpToLatest && !emptyThread && (
              <button
                type="button"
                className="chat-jump-latest"
                data-testid="chat-jump-latest"
                title="Jump to latest"
                aria-label="Jump to latest message"
                onClick={jumpToLatest}
              >
                <ChevronDown size={14} aria-hidden="true" />
                <span>Latest</span>
              </button>
            )}
          </div>

          <div className="dock" ref={chatDockRef}>
            {emptyThread && showEmptyChatRidgeline && <MilimUsageRidgeline usage={milimUsage} />}
            {composerNotice && (
              <div
                className={`sheet-hint dock-notice ${composerNotice.tone}${composerNoticeDetail ? " has-details" : ""}`}
                data-testid="chat-notice"
                role={composerNotice.tone === "error" ? "alert" : "status"}
                aria-live={composerNotice.tone === "error" ? "assertive" : "polite"}
              >
                <span>{composerNotice.message}</span>
                {composerAction && (
                  <button
                    type="button"
                    disabled={composerAction === "retry" && (retryInSecs > 0 || busy)}
                    onClick={() => {
                      if (composerAction === "manage_models" || composerAction === "update_key") {
                        setProvidersOpen(true);
                      } else if (composerAction === "choose_folder") void pickFolder();
                      else if (composerAction === "switch_model") {
                        setModelPickerRequest((request) => request + 1);
                      } else if (composerAction === "retry") {
                        setChatNotice(null);
                        regenerate();
                      } else onOpenSettings();
                    }}
                  >
                    {composerActionLabel}
                  </button>
                )}
                {composerUndoCheckpoint && (
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => void undoWorkspaceRestore(composerUndoCheckpoint)}
                  >
                    Undo restore
                  </button>
                )}
                {composerNoticeDetail && (
                  <details className="dock-notice-details">
                    <summary>Technical details</summary>
                    <code>{composerNoticeDetail}</code>
                  </details>
                )}
                {composerNoticeDismissible && (
                  <button
                    className="icon-btn dock-notice-dismiss"
                    type="button"
                    title="Dismiss"
                    aria-label="Dismiss notice"
                    onClick={() => setChatNotice(null)}
                  >
                    <X size={13} />
                  </button>
                )}
              </div>
            )}
            {pendingReview && (
              <div className="sheet-hint dock-notice info" data-testid="review-draft">
                <span>Read-only review for this turn</span>
                <button type="button" onClick={() => useSessions.getState().setPendingHotSwap(activeId, undefined)}>
                  Cancel review
                </button>
              </div>
            )}
            <ComposerSurface>
              {visibleApprovalPrompts.map((approval, index) => (
                <ToolApprovalPrompt
                  key={approval.approvalId}
                  part={approval}
                  keyboard={index === 0}
                  composerEmpty={!input.trim() && pendingAttachments.length === 0}
                  onResolved={(scope) => {
                    if (scope === "thread") approvalAllowances.refresh();
                  }}
                  onDismiss={() => {
                    if (!approval.approvalId) return;
                    setMessages(
                      activeId,
                      dismissToolApproval(messages, approval.approvalId),
                      { autoTitle: false },
                    );
                  }}
                />
              ))}
              {linkedThreads.length > 0 && (
                <div className="linked-thread-tray" data-testid="linked-thread-tray" aria-label="Linked chats">
                  {linkedThreads.map((link) => {
                    const status = link.target_archived_at_ms != null
                      ? "Archived"
                      : link.target_busy
                        ? "Working"
                        : link.target_queued_turns > 0
                          ? `${link.target_queued_turns} queued`
                          : "Ready";
                    const provenance = link.target_project || link.target_workspace || "No project";
                    return (
                      <span
                        key={link.target_thread_id}
                        className={`linked-thread-pill${link.target_archived_at_ms != null ? " archived" : ""}`}
                        data-testid={`linked-thread-pill-${link.target_thread_id}`}
                        title={`${link.target_title} / ${provenance} / ${link.target_model || link.target_runtime}`}
                      >
                        <span className="linked-thread-pill-copy">
                          <strong>{link.target_title}</strong>
                          <span className="linked-thread-pill-separator" aria-hidden="true">·</span>
                          <small className="linked-thread-pill-project">{provenance}</small>
                          <span className="linked-thread-pill-separator" aria-hidden="true">·</span>
                          <small className="linked-thread-pill-status">{status}</small>
                        </span>
                        <span className="linked-thread-pill-separator" aria-hidden="true">·</span>
                        <button
                          type="button"
                          title={`Unlink ${link.target_title}`}
                          aria-label={`Unlink ${link.target_title}`}
                          onClick={() => void unlinkThread(link.target_thread_id)}
                        >
                          <X size={11} />
                        </button>
                      </span>
                    );
                  })}
                </div>
              )}
              <ControlBar
                models={pickerModels}
                model={model}
                reasoningEffortByModel={reasoningEffortByModel}
                reasoningEffortOverrides={reasoningEffortOverrides}
                onReasoningEffort={(modelId, effort) => {
                  updateThreadSettings(activeId, {
                    reasoningEffortOverrides: reasoningEffortOverridesWithSelection(
                      reasoningEffortOverrides,
                      modelId,
                      effort,
                    ),
                  });
                  if (modelId === effectiveModel) {
                    void writeCanonicalThreadModel(activeId, modelId, effort).catch((error) =>
                      setChatNotice({
                        tone: "error",
                        message: `milim could not save this reasoning setting: ${error instanceof Error ? error.message : String(error)}`,
                      }),
                    );
                  }
                }}
                generationSettings={generationSettingsForModel(generationOverrides, model)}
                onGenerationSettings={(settings) => {
                  updateThreadSettings(activeId, {
                    generationOverrides: generationOverridesWithSelection(
                      generationOverrides,
                      model,
                      settings,
                    ),
                  });
                }}
                providers={providers}
                toolIntent={modelToolIntent}
                onModel={(m) => requestHotSwap(m)}
                onCompare={folder.trim() && !activeWorker && !activeMediaTarget ? () => setComparisonId(activeId) : undefined}
                onAutoRoute={busy || activeWorker || pendingReview || activeMediaTarget || goalComposerMode
                  ? undefined
                  : () => {
                      if (!input.trim() && !pendingAttachments.length) {
                        setChatNotice({ tone: "info", message: "Write a draft before choosing Auto." });
                        focusComposer();
                        return;
                      }
                      setAutoRouteOpen(true);
                    }}
                sandbox={sandbox}
                onToggleSandbox={() =>
                  void writeCanonicalExecutionSettings(
                    activeId,
                    { sandbox: !sandbox },
                    { sandbox: !sandbox },
                  ).catch(() => {})
                }
                computerUse={computerUse}
                onToggleComputer={() =>
                  void writeCanonicalExecutionSettings(
                    activeId,
                    { computer_use: !computerUse },
                    { computerUse: !computerUse },
                  ).catch(() => {})
                }
                memory={memory}
                onToggleMemory={() =>
                  void writeCanonicalExecutionSettings(
                    activeId,
                    { memory: !memory },
                    { memory: !memory },
                  ).catch(() => {})
                }
                planMode={planMode}
                onTogglePlanMode={() => setPlanModeActive(!planMode)}
                accountProfile={accountProfileForModel(accountProfiles, model)}
                onAccountProfile={(profileId) => {
                  const runtime = accountProfileRuntimeForModel(model);
                  if (!runtime) return;
                  void writeCanonicalAccountProfile(
                    activeId,
                    runtime,
                    profileId ?? null,
                  ).catch(() => {});
                }}
                privacy={privacy}
                onPrivacy={(next) =>
                  void writeCanonicalExecutionSettings(
                    activeId,
                    { privacy: next },
                    { privacy: next },
                  ).catch(() => {})
                }
                toolApproval={toolApproval}
                onToolApproval={(next) =>
                  void writeCanonicalExecutionSettings(
                    activeId,
                    { tool_approval: next },
                    { toolApproval: next },
                  ).catch(() => {})
                }
                approvalAllowances={approvalAllowances.allowances}
                onApprovalControlsOpen={approvalAllowances.refresh}
                onClearApprovalAllowances={(keys) =>
                  void approvalAllowances.clear(keys).catch((error) =>
                    setChatNotice({
                      tone: "error",
                      message: `milim could not clear chat allowances: ${error instanceof Error ? error.message : String(error)}`,
                    }),
                  )
                }
                openModelPickerRequest={modelPickerRequest}
                onManageProviders={() => setProvidersOpen(true)}
                onManageMcp={() => setMcpOpen(true)}
                onManageMemory={() => {
                  setMemoryTarget(null);
                  setMemoryOpen(true);
                }}
                goal={goal}
                goalMode={goalComposerMode}
                onToggleGoalMode={() => setGoalComposerModeActive(false)}
                onOpenGoal={() => openGoalPanel()}
                activeRun={activeRun}
                inlineControls={
                  activeMediaTarget ? (
                    <InlineMediaControls
                      providerName={activeMediaTarget.provider.name}
                      model={activeMediaTarget.model}
                      kind={mediaKind}
                      supportedKinds={activeMediaTarget.supportedKinds}
                      schema={mediaSchema}
                      schemaLoading={mediaSchemaLoading}
                      parameterValues={mediaParameterValues}
                      advanced={mediaAdvanced}
                      error={mediaError}
                      popover
                      onKindChange={setMediaKind}
                      onParameterChange={updateInlineMediaParameter}
                      onAdvancedChange={updateInlineMediaAdvanced}
                    />
                  ) : undefined
                }
              />
              {workflowProgress?.id === activeId && (
                <div className="review-comment-tray pending-steer-tray" role="status">
                  Workflow step {workflowProgress.step} of {workflowProgress.total}
                  {workflowProgress.step < workflowProgress.total && (
                    <button type="button" className="btn-ghost" onClick={() => {
                      workflowRef.current?.abort();
                      setWorkflowProgress(null);
                    }}>Stop after this step</button>
                  )}
                </div>
              )}
              <QueuedMessageTray
                items={queuedMessages}
                busy={busy}
                canActivate={!activeMediaTarget}
                interruptingMessageId={queueInterrupts[activeId]}
                openContextMenu={openContextMenu}
                onActivate={activateQueuedMessage}
                onEdit={(item) => void editQueuedMessage(item)}
                onMove={moveQueuedMessageFromTray}
                onRemove={removeQueuedMessageFromTray}
              />
              {undisplayedPendingSteerCount > 0 ? (
                <div
                  className="review-comment-tray pending-steer-tray"
                  data-testid="pending-steer"
                  role="status"
                  aria-live="polite"
                >
                  {undisplayedPendingSteerCount === 1
                    ? "Steering will be applied at the next model step."
                    : `${undisplayedPendingSteerCount} steering messages will be applied at the next model step.`}
                </div>
              ) : null}
              {pendingReviewComments.length ? (
                <div className="review-comment-tray" aria-label="Pending review comments">
                  <span>{pendingReviewComments.length} review comment{pendingReviewComments.length === 1 ? "" : "s"}</span>
                  {pendingReviewComments.map((comment) => (
                    <button
                      type="button"
                      key={comment.id}
                      title={comment.body}
                      onClick={() => {
                        const body = window.prompt("Edit review comment", comment.body);
                        if (body === null) return;
                        setPendingReviewComments((current) => body.trim()
                          ? current.map((item) => item.id === comment.id ? { ...item, body: body.trim() } : item)
                          : current.filter((item) => item.id !== comment.id));
                      }}
                    >
                      {comment.filePath || comment.preview?.selector || "Preview"}:{comment.startLine ?? "element"}
                    </button>
                  ))}
                  <button type="button" onClick={() => setPendingReviewComments([])}>Clear</button>
                </div>
              ) : null}
              <Composer
                value={input}
                onChange={setInput}
                onSend={send}
                onSteer={() => void steerCanonicalRun()}
                onStop={stop}
                attachments={pendingAttachments}
                onAttachFiles={handleAttachFiles}
                onSearchCode={() => setCodeSearchId(activeId)}
                onAttachWorkspaceFile={handleAttachWorkspaceFile}
                onRemoveAttachment={(id) =>
                  setPendingAttachments((current) =>
                    current.filter((attachment) => attachment.id !== id),
                  )
                }
                onSlashCommand={runSlashCommand}
                customCommands={customSlashCommands}
                onCustomCommand={(command, argument) => void runCustomSlashCommand(command, argument)}
                agents={agents}
                activeAgentId={activeAgentId}
                onAgent={(agent) => {
                  void writeCanonicalThreadAgent(activeId, agent?.id ?? null).catch(() => {});
                }}
                onManageAgents={onManageAgents}
                instructions={instructions}
                onInstructions={(v) =>
                  updateThreadSettings(activeId, { instructions: v })
                }
                skills={skills}
                tools={composerTools}
                workspaceFolder={folder}
                workspaceProjects={workspaceProjects}
                workspaceChangeStartsNewChat={!emptyThread}
                onWorkspaceFolder={startChatInFolder}
                onPickWorkspaceFolder={() => void pickProjectFolder()}
                listWorkspaceFiles={listWorkspaceFiles}
                mediaActive={Boolean(activeMediaTarget)}
                mediaKind={
                  activeMediaTarget?.supportedKinds.includes(mediaKind)
                    ? mediaKind
                    : (activeMediaTarget?.kind ?? mediaKind)
                }
                mediaTargetLabel={
                  activeMediaTarget
                    ? `${activeMediaTarget.kind} / ${activeMediaTarget.provider.name}`
                    : undefined
                }
                sentHistory={sentHistory}
                requestCompletion={composerCompletionRequest}
                tokens={tokens}
                contextBudgetTokens={activeContextBudget?.promptBudget}
                busy={busy}
                imageAttachmentsBlocked={Boolean(unsupportedImageInputMessage(effectiveModel))}
                sendBlocked={Boolean(imageAttachmentBlocker)}
                canSteer={Boolean(canonicalActiveRun?.steering)}
                hasReviewComments={pendingReviewComments.length > 0}
              />
            </ComposerSurface>
            {emptyThread && !input.trim() && !activeMediaTarget && quickActionMode !== "hidden" && (
              <EmptyStarterActions
                strip={emptyStarterStrip}
                onSelect={(id, prompt) => {
                  recordSuggestionUse(`quick:${id}`);
                  prefillEmptyStarter(prompt);
                }}
              />
            )}
          </div>
          {contextPanelOpen && (
            <PanelErrorBoundary title="Context" resetKey={activeId} onClose={closeContextPanel}>
            <Suspense fallback={null}>
              <QuickSummaryPanel
                summary={quickSummary}
                open
                workerPanel={(
                  <WorkersSummary
                    records={activeWorkerRuns}
                    policy={delegationPolicy}
                    workerModel={workerModel}
                    agents={agents}
                    models={pickerModels.filter(
                      (item) => !item.capabilities?.imageOutput && !item.capabilities?.videoOutput && !item.capabilities?.musicOutput,
                    )}
                    onOpen={() => openWorkersInspector()}
                    onOpenSettings={() => openWorkersInspector(undefined, true)}
                  />
                )}
                collapsedSections={contextCollapsedSectionIds}
                canOpenGit={canOpenGitPanel}
                onOpenChange={(open) => open ? openContextPanel() : closeContextPanel()}
                onSectionCollapsedChange={(sectionId, collapsed) =>
                  setSessionContextSectionCollapsed(activeId, sectionId, collapsed)
                }
                onOpenGit={openGitPanel}
                onOpenGoal={() => openGoalPanel()}
                onOpenSource={openQuickSummarySource}
                onInspectEffectiveRun={() => getControlEffectiveRunPreview(activeId, {
                  text: wireMessageContent({ role: "user", content: input, attachments: pendingAttachments }),
                  attachments: controlAttachments(pendingAttachments),
                })}
                resizeHandle={panelsStacked ? undefined : (
                  <PaneResizeHandle
                    resize={contextResize}
                    className="context-resize-handle"
                    data-testid="context-resize-handle"
                  />
                )}
              />
            </Suspense>
            </PanelErrorBoundary>
          )}
        </div>
        {sidePanelVisible && (
          <>
            {previewPanelOverlay && !panelsStacked && (
              <div className="preview-overlay-spacer" aria-hidden="true" />
            )}
            {!panelsStacked && (
              <PaneResizeHandle
                resize={inspectorResize}
                className={`preview-resize-handle${previewPanelClosing ? " closing" : ""}${sidePanelAlreadyOpen ? " no-enter" : ""}`}
                data-testid="preview-resize-handle"
                title="Drag to resize · Keep dragging at the limit for more space · Double-click to reset"
                tabIndex={previewPanelClosing ? -1 : 0}
                onKeyDown={resizePreviewWithKeyboard}
                onDoubleClick={resetPreviewPanelWidth}
              />
            )}
            <div
              id={inspectorTab === "git" ? "inspector-panel-git" : undefined}
              className={`inspector-shell${previewPanelClosing ? " closing" : ""}${sidePanelAlreadyOpen ? " no-enter" : ""}`}
              data-testid="inspector-shell"
              role={inspectorTab === "git" ? "tabpanel" : undefined}
              aria-labelledby={inspectorTab === "git" ? "inspector-tab-git" : undefined}
            >
            <PanelErrorBoundary
              title="Inspector"
              resetKey={`${activeId}:${inspectorTab}`}
              onClose={() => setSessionInspectorOpen(activeId, false)}
            >
            <Suspense fallback={null}>
            {inspectorTab === "workers" ? (
              <WorkersInspector
                records={activeWorkerRuns}
                focusRunId={workerFocusRunId}
                policy={delegationPolicy}
                workerModel={workerModel}
                agents={agents}
                models={pickerModels.filter(
                  (item) => !item.capabilities?.imageOutput && !item.capabilities?.videoOutput && !item.capabilities?.musicOutput,
                )}
                providers={providers}
                busy={workerActionBusy}
                settingsOpen={workerSettingsOpen}
                closing={previewPanelClosing}
                noEnterMotion={sidePanelAlreadyOpen}
                modeSwitcher={inspectorTabSwitcher}
                onSettingsOpenChange={setWorkerSettingsOpen}
                onPolicyChange={(next) =>
                  void writeCanonicalExecutionSettings(
                    activeId,
                    { delegation_policy: next },
                    { delegationPolicy: next },
                  ).catch(() => {})
                }
                onWorkerModelChange={(next) =>
                  void writeCanonicalExecutionSettings(
                    activeId,
                    { worker_model: next },
                    { workerModel: next },
                  ).catch(() => {})
                }
                onStart={(runId) => void approveWorkerRun(runId)}
                onStop={(runId) => void stopActiveWorkerRun(runId)}
                onContinueSolo={(runId) => void continueWorkerRunSolo(runId)}
                onStopWorker={stopOneWorker}
                onRetryWorker={retryFailedWorker}
                onDeleteRun={deleteFinishedWorkerRun}
                onLoadDiff={getWorkerDiff}
                onApplyDiff={applyWorkerDiff}
                onClose={closePreview}
              />
            ) : inspectorTab === "git" ? (
              <GitWorkspacePanel
                sessionId={activeId}
                folder={folder}
                model={effectiveModel}
                onDraftAction={loadGitActionDraft}
                requestedView={gitPanelView}
                diffRequest={
                  gitDiffRequest?.sessionId === activeId &&
                  previewRuntimeFoldersEqual(gitDiffRequest.folder, folder)
                    ? gitDiffRequest
                    : null
                }
                closing={previewPanelClosing}
                noEnterMotion={sidePanelAlreadyOpen}
                onClose={closeGitPanel}
                modeSwitcher={inspectorTabSwitcher}
                headerNotice={
                  activeRetryWorkspace ? (
                    <div className="hot-swap-retry-banner">
                      <div>
                        <strong>{activeRetryWorkspace.comparisonModel ? "Model comparison" : "Isolated Hot Swap retry"}</strong>
                        <span>
                          {activeRetryWorkspace.adoptedAt
                            ? "Applied to the original workspace; the retry remains available."
                            : "Review this diff before applying it to the original workspace."}
                        </span>
                      </div>
                      <div className="hot-swap-retry-actions">
                        {activeRetryWorkspace.comparisonModel ? (
                          <button className="btn-accent" type="button" onClick={() => setComparisonId(activeId)}>Compare results</button>
                        ) : (
                          <button className="btn-accent" type="button" disabled={busy} onClick={() => void applyRetryWorkspace()}>
                            Apply to original
                          </button>
                        )}
                        <button className="btn-ghost" type="button" disabled={busy} onClick={() => void discardRetryWorkspace()}>
                          {activeRetryWorkspace.comparisonModel ? "Discard candidate" : "Discard retry"}
                        </button>
                      </div>
                    </div>
                  ) : undefined
                }
              />
            ) : (
              visiblePreviewSelection && (
                <PreviewPanel
                  key={activePreviewRuntimeKey}
                  threadId={activeId}
                  artifact={visiblePreviewSelection.artifact}
                  artifacts={visiblePreviewSelection.artifacts}
                  revision={visiblePreviewSelection.revision}
                  revisionGroup={visiblePreviewSelection.revisionGroup}
                  previewDeferred={visiblePreviewSelection.previewDeferred}
                  closing={previewPanelClosing}
                  noEnterMotion={sidePanelAlreadyOpen}
                  onClose={closePreview}
                  onSelectRevision={selectPreviewRevision}
                  onPrepareArtifactFix={sendArtifactFixPrompt}
                  fixArtifact={activeArtifactSelection?.artifact}
                  fixArtifacts={activeArtifactSelection?.artifacts}
                  fixRevision={activeArtifactSelection?.revision}
                  activeTab={inspectorTab === "code" ? "code" : "preview"}
                  onActiveTabChange={(tab) =>
                    setSessionInspectorTab(activeId, tab)
                  }
                  previewSource={activeInspectorPreviewSource}
                  availablePreviewSources={availablePreviewSources}
                  onPreviewSourceChange={(source) => {
                    selectPreviewSource(source);
                    setSessionInspectorTab(activeId, "preview");
                  }}
                  browserSession={
                    activeInspectorPreviewSource === "url"
                      ? activeInspectorBrowserSession
                      : activeInspectorPreviewSource === "app"
                        ? activeInspectorAppBrowserSession
                        : undefined
                  }
                  onBrowserSessionChange={
                    activeInspectorPreviewSource === "url"
                      ? updateBrowserSession
                      : activeInspectorPreviewSource === "app"
                        ? updateAppBrowserSession
                        : undefined
                  }
                  runtimeStatus={
                    activeInspectorPreviewSource === "app"
                      ? (activePreviewAppStatus ??
                        previewIdleStatus(activePreviewRuntimeKey, folder))
                      : null
                  }
                  runtimePreflight={activePreviewAppPreflight}
                  runtimePreflightBusy={previewAppPreflightBusy}
                  runtimeStale={activePreviewAppStatus?.stale === true}
                  onRuntimePreflight={activePreviewAppStatus?.kind === "static" ? undefined : () => void preflightPreviewRuntime()}
                  runtimeBusy={previewAppBusy != null}
                  onRuntimeStart={activePreviewAppStatus?.kind === "static" ? undefined : () => void startPreviewRuntime()}
                  onRuntimeStop={() => void stopPreviewRuntime()}
                  onRuntimeRestart={activePreviewAppStatus?.kind === "static" ? undefined : () => void restartPreviewRuntime()}
                  controlActivity={previewControlActivity}
                  onSurfaceChange={setActivePreviewSurface}
                  modeSwitcher={inspectorTabSwitcher}
                  workspaceFolder={folder}
                  onPreviewWorkspaceFile={(path) => void startWorkspaceHtmlPreview(path)}
                />
              )
            )}
            </Suspense>
            </PanelErrorBoundary>
            </div>
          </>
        )}
      </div>

      {chatSearchOpen && (
        <CommandPalette
          projects={projects}
          activeId={activeId}
          commands={paletteCommands}
          onSelect={switchVisibleSession}
          onClose={() => setChatSearchOpen(false)}
        />
      )}

      {recentThreadSwitcher && (
        <RecentThreadSwitcherOverlay
          state={recentThreadSwitcher}
          onSelect={selectRecentThread}
        />
      )}

      {taskDraft?.thread === activeId && (
        <Suspense fallback={null}>
          <TaskSheet key={activeId} thread={activeId} initialDraft={taskDraft.text}
            blocked={Boolean(activeMediaTarget || activeWorker || activeAgentId || planMode || goalComposerMode ||
              pendingReview || goal.status === "running" || workflowProgress || !effectiveModel || modelRouteBlocker)}
            onOpen={(id) => { setTaskDraft(null); void switchVisibleSession(id); }}
            onClose={() => setTaskDraft(null)} />
        </Suspense>
      )}

      {codeSearchId === activeId && activeSessionExists && folder && (
        <Suspense fallback={null}>
          <CodeSearch
            key={folder}
            workspace={folder}
            onClose={() => setCodeSearchId(null)}
            onInsert={(context) => {
              setInput((draft) => draft ? `${draft}\n\n${context}` : context);
              setCodeSearchId(null);
              focusComposerInput();
            }}
          />
        </Suspense>
      )}

      {workflowId === activeId && activeSessionExists && (
        <Suspense fallback={null}>
          <WorkflowSheet sessionId={activeId} model={effectiveModel} folder={folder} blocked={workflowBlocked}
            onRun={(steps) => void startWorkflow(steps)} onClose={() => setWorkflowId(null)} />
        </Suspense>
      )}

      {comparisonId === activeId && activeSessionExists && (
        <Suspense fallback={null}>
          <ModelComparison
            sessionId={activeId}
            models={pickerModels}
            enabled={accountRuntimeEnabled}
            providers={providers}
            draft={input}
            attachmentCount={pendingAttachments.length}
            hasImage={pendingAttachments.some((file) => file.mime.toLowerCase().startsWith("image/"))}
            blocked={Boolean(busy || activeWorker || activeAgentId || planMode || goalComposerMode || pendingReview ||
              pendingReviewComments.length || compactionInFlightRef.current || input.trim().startsWith("/") ||
              latestTurnMessage?.userDecision?.status === "pending")}
            send={(id, target, prompt) => runTurn(
              appendUserTurn(sessionMessages(id), prompt, pendingAttachments), target, {}, id,
            )}
            onOpen={(id) => void switchVisibleSession(id)}
            onClose={() => setComparisonId(null)}
          />
        </Suspense>
      )}

      {batonRequest && (
        <BatonTargetSheet
          action={batonRequest.action}
          models={pickerModels.filter(
            (item) =>
              item.id !== model &&
              !item.capabilities?.imageOutput &&
              !item.capabilities?.videoOutput &&
              !item.capabilities?.musicOutput,
          )}
          model={model}
          providers={providers}
          toolIntent={modelToolIntent || Boolean(folder.trim())}
          onSelect={(target) =>
            requestHotSwap(
              target,
              batonRequest.action,
              batonRequest.messageIndex,
            )
          }
          onManageProviders={() => {
            setBatonRequest(null);
            setProvidersOpen(true);
          }}
          onClose={() => setBatonRequest(null)}
        />
      )}

      {autoRouteOpen && (
        <AutoRouteSheet
          input={{
            current: model,
            draft: input,
            models: pickerModels,
            favorites: favoriteModels,
            providers,
            privacy,
            enabled: accountRuntimeEnabled,
            accounts: accountProfiles,
            hasImage: pendingAttachments.some((file) => file.mime.toLowerCase().startsWith("image/")),
            needsTools: modelToolIntent,
            tokens,
            messages,
          }}
          assess={hotSwapAssessment}
          onConfirm={async (target, mode) => {
            if (!busy && !compactionInFlightRef.current && !activeWorker && !pendingReview && !activeMediaTarget && !goalComposerMode && target.id !== model) {
              await commitHotSwap(target, "switch", undefined, mode);
            }
            setAutoRouteOpen(false);
          }}
          onClose={() => setAutoRouteOpen(false)}
        />
      )}

      {hotSwapPreflight && (
        <HotSwapPreflightSheet
          fromModel={model}
          targetModel={hotSwapPreflight.target.id}
          assessment={hotSwapPreflight.assessment}
          onConfirm={(nativeMode) => {
            const request = hotSwapPreflight;
            setHotSwapPreflight(null);
            commitHotSwap(
              request.target,
              request.action,
              request.messageIndex,
              nativeMode,
              request.fixDraft,
            );
          }}
          onClose={() => setHotSwapPreflight(null)}
        />
      )}

      <Suspense fallback={null}>
        {providersOpen && (
          <PanelErrorBoundary title="Providers" overlay onClose={() => setProvidersOpen(false)}>
          <ProvidersManager
            initialTarget={providersTarget}
            onClose={() => {
              setProvidersOpen(false);
              setProvidersTarget(undefined);
              listModelsDetailed(
                useSettings.getState().accountRuntimeEnabled,
                { retry: true },
              ).then(setModels);
              listProviders().then(setProviders);
            }}
          />
          </PanelErrorBoundary>
        )}

        {mcpOpen && (
          <PanelErrorBoundary title="MCP servers" overlay onClose={() => setMcpOpen(false)}>
          <McpManager
            onClose={() => {
              setMcpOpen(false);
              void listTools().then(setComposerTools).catch(() => setComposerTools([]));
            }}
          />
          </PanelErrorBoundary>
        )}

        {attachmentPreview?.dataUrl && (
          <SheetDialog
            title={attachmentPreview.name}
            className="generated-media-dialog"
            overlayClassName="generated-media-overlay"
            testId="quick-summary-attachment-preview"
            onClose={() => setAttachmentPreview(null)}
          >
            <div className="generated-media-toolbar">
              <span>{attachmentPreview.name}</span>
              <button className="icon-btn" type="button" aria-label="Close attachment preview" onClick={() => setAttachmentPreview(null)}>
                <X size={18} />
              </button>
            </div>
            <div className="generated-media-stage">
              <img src={attachmentPreview.dataUrl} alt={attachmentPreview.name} />
            </div>
          </SheetDialog>
        )}

        {memoryOpen && (
          <MemoryManager
            initialNodeId={memoryTarget?.node_id}
            initialScopeKind={memoryTarget?.scope_kind}
            onClose={() => setMemoryOpen(false)}
          />
        )}

        {goalPanelOpen && (
          <GoalPanel
            goal={goal}
            prefillObjective={goalPrefill}
            onSave={(draft) => {
              saveGoalDraft(draft);
              setChatNotice({ tone: "info", message: "Goal saved." });
            }}
            onRun={(draft) => startGoalRun(draft)}
            onPause={() => pauseGoalRun()}
            onDelete={() => deleteGoal()}
            onClose={() => {
              setGoalPrefill(null);
              setGoalPanelOpen(false);
            }}
          />
        )}
      </Suspense>
    </div>
  );
}
