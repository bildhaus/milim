import { type ClipboardEvent, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { isTauriRuntime, openExternalUrl, type Agent, type ChatAttachment, type CustomSlashCommand, type MediaKind, type SkillInfo, type ToolInfo } from "../api";
import type { WorkspaceFileSuggestion } from "../api";
import { composerAutocompleteTriggerAt, composerCommandRunsOnSelection, composerSuggestionMatchScore, mcpToolTagCompletion, replaceComposerAutocompleteTrigger, skillTagCompletion } from "../lib/composerAutocomplete";
import { canNavigateComposerHistory, moveComposerHistory, type ComposerHistoryDirection } from "../lib/composerHistory";
import { clipboardFiles, isDuplicateClipboardPaste, type ClipboardPasteStamp } from "../lib/clipboardFiles";
import { composerDisplayForText, composerLinkClickAction, composerTokensForText, pasteComposerUrl, type ComposerToken } from "../lib/composerTokens";
import { composerEnterAction, isComposingKeyEvent, shortcutLabel } from "../ui/shortcuts";
import { useUiPreferences } from "../ui/store";
import { customSlashCommandSourceLabel, mergeCustomSlashCommands, resolveCustomSlashCommand, SLASH_COMMANDS, type SlashCommand } from "../lib/slashCommands";
import { AgentAvatar } from "./AgentAvatar";
import { ArrowUp, ChevronDown, Folder, FolderOpen, GitHub, Paperclip, PlusSquare, Search, Square, UserRound, X } from "./icons";
import { formatBytes as attachmentSizeLabel } from "../lib/artifacts";
import { folderLabel } from "../lib/projectColors";
const COMPOSER_HISTORY_NOTICE_MS = 1800;


function agentMenuDetail(agent: Agent): string {
  const mode = agent.tool_mode ?? ((agent.enabled_tools ?? []).length === 0 ? "all" : "custom");
  const tools = mode === "all" ? "all tools" : mode === "none" ? "no tools" : `${agent.enabled_tools?.length ?? 0} tools`;
  const skillMode = agent.skill_mode ?? ((agent.enabled_skills ?? []).length === 0 ? "auto" : "custom");
  const skills = skillMode === "auto" ? "auto skills" : skillMode === "none" ? "no skills" : `${agent.enabled_skills?.length ?? 0} skills`;
  return `${tools} / ${skills}`;
}

type Suggestion =
  | { kind: "action"; group: "Add"; key: string; name: string; label: string; hint: string }
  | { kind: "command"; group: SlashCommand["group"]; command: SlashCommand }
  | { kind: "custom"; group: "Custom commands"; command: CustomSlashCommand }
  | { kind: "file"; group: "Files"; file: WorkspaceFileSuggestion }
  | { kind: "mcp"; group: "MCP"; tool: ToolInfo }
  | { kind: "skill"; group: "Skills"; skill: SkillInfo };

type WorkspaceProject = {
  name: string;
  folder: string;
};

function parseSlashInput(value: string): { id: string; argument: string } | null {
  const match = value.trim().match(/^\/([a-z-]+)(?:\s+(.*))?$/i);
  if (!match) return null;
  return { id: match[1].toLowerCase(), argument: match[2]?.trim() ?? "" };
}

function isGithubLinkToken(token: ComposerToken): boolean {
  return token.kind === "link" && token.label !== token.value;
}

export function Composer({
  value,
  onChange,
  onSend,
  onSteer,
  onStop,
  attachments,
  onAttachFiles,
  onSearchCode,
  onAttachWorkspaceFile,
  onRemoveAttachment,
  onSlashCommand,
  customCommands = [],
  onCustomCommand,
  agents,
  activeAgentId,
  onAgent,
  onManageAgents,
  instructions,
  onInstructions,
  skills = [],
  tools = [],
  workspaceFolder = "",
  workspaceProjects = [],
  workspaceChangeStartsNewChat = false,
  onWorkspaceFolder,
  onPickWorkspaceFolder,
  listWorkspaceFiles,
  mediaActive = false,
  mediaKind = "image",
  mediaTargetLabel,
  sentHistory = [],
  requestCompletion,
  tokens,
  contextBudgetTokens,
  busy,
  imageAttachmentsBlocked = false,
  sendBlocked = false,
  canSteer = false,
  hasReviewComments = false,
}: {
  value: string;
  onChange: (v: string) => void;
  onSend: () => void;
  onSteer?: () => void;
  onStop: () => void;
  attachments: ChatAttachment[];
  onAttachFiles: (files?: File[]) => void;
  onSearchCode?: () => void;
  onAttachWorkspaceFile: (file: WorkspaceFileSuggestion) => Promise<boolean>;
  onRemoveAttachment: (id: string) => void;
  onSlashCommand: (id: string, argument: string) => boolean;
  customCommands?: CustomSlashCommand[];
  onCustomCommand?: (command: CustomSlashCommand, argument: string) => void;
  agents: Agent[];
  activeAgentId: string | null;
  onAgent: (agent: Agent | null) => void;
  onManageAgents: () => void;
  instructions: string;
  onInstructions: (v: string) => void;
  skills?: SkillInfo[];
  tools?: ToolInfo[];
  workspaceFolder?: string;
  workspaceProjects?: WorkspaceProject[];
  workspaceChangeStartsNewChat?: boolean;
  onWorkspaceFolder: (folder: string) => void;
  onPickWorkspaceFolder: () => void;
  listWorkspaceFiles: (workspace: string, query: string, limit?: number) => Promise<WorkspaceFileSuggestion[]>;
  mediaActive?: boolean;
  mediaKind?: MediaKind;
  mediaTargetLabel?: string;
  sentHistory?: string[];
  requestCompletion?: (text: string, signal: AbortSignal) => Promise<string | null>;
  tokens: number;
  contextBudgetTokens?: number;
  busy: boolean;
  imageAttachmentsBlocked?: boolean;
  sendBlocked?: boolean;
  canSteer?: boolean;
  hasReviewComments?: boolean;
}) {
  const ref = useRef<HTMLTextAreaElement>(null);
  const inputWrapRef = useRef<HTMLDivElement>(null);
  const highlightRef = useRef<HTMLDivElement>(null);
  const fileRef = useRef<HTMLInputElement>(null);
  const personaRef = useRef<HTMLDivElement>(null);
  const busyActionsRef = useRef<HTMLDivElement>(null);
  const projectRef = useRef<HTMLDivElement>(null);
  const composerSendShortcut = useUiPreferences((s) => s.composerSendShortcut);
  const composerDensity = useUiPreferences((s) => s.composerDensity);
  const autocompleteMode = useUiPreferences((s) => s.autocompleteMode);
  const autocompleteSources = useUiPreferences((s) => s.autocompleteSources);
  const personalizedSuggestions = useUiPreferences((s) => s.personalizedSuggestions);
  const suggestionUsage = useUiPreferences((s) => s.suggestionUsage);
  const recordSuggestionUse = useUiPreferences((s) => s.recordSuggestionUse);
  const valueRef = useRef(value);
  const applyingHistoryRef = useRef(false);
  const historyDraftRef = useRef("");
  const historyNoticeTimerRef = useRef<number | null>(null);
  const completionControllerRef = useRef<AbortController | null>(null);
  const lastClipboardPasteRef = useRef<ClipboardPasteStamp | null>(null);
  const pendingSelectionRef = useRef<{
    start: number;
    end: number;
    direction: "forward" | "backward" | "none";
  } | null>(null);
  const [personaOpen, setPersonaOpen] = useState(false);
  const [busyActionsOpen, setBusyActionsOpen] = useState(false);
  const [projectOpen, setProjectOpen] = useState(false);
  const [slashOpen, setSlashOpen] = useState(false);
  const [slashFocusIndex, setSlashFocusIndex] = useState(0);
  const [slashDismissedValue, setSlashDismissedValue] = useState("");
  const [cursor, setCursor] = useState(0);
  const [workspaceFiles, setWorkspaceFiles] = useState<WorkspaceFileSuggestion[]>([]);
  const [historyIndex, setHistoryIndex] = useState<number | null>(null);
  const [historyNotice, setHistoryNotice] = useState<string | null>(null);
  const [ghostCompletion, setGhostCompletion] = useState("");
  const [imeComposing, setImeComposing] = useState(false);
  const [hoveredLink, setHoveredLink] = useState<{
    value: string;
    top: number;
    left?: number;
    right?: number;
  } | null>(null);

  useEffect(() => {
    if (slashDismissedValue && value !== slashDismissedValue) {
      setSlashDismissedValue("");
    }
  }, [slashDismissedValue, value]);

  const slashInput = parseSlashInput(value);
  const activeTrigger = composerAutocompleteTriggerAt(value, cursor);
  const suggestionPrefix = activeTrigger?.prefix ?? "";
  const suggestionQuery = activeTrigger?.query ?? "";
  const tokenLabel = tokens >= 1000 ? `~${(tokens / 1000).toFixed(1)}k` : `~${tokens}`;
  const contextTokenLabel = contextBudgetTokens
    ? `${tokenLabel} / ${contextBudgetTokens >= 1000 ? `${(contextBudgetTokens / 1000).toFixed(contextBudgetTokens < 10_000 ? 1 : 0)}k` : contextBudgetTokens} tokens`
    : `${tokenLabel} tokens`;
  const activeAgent = agents.find((agent) => agent.id === activeAgentId) ?? null;
  const hasInstr = instructions.trim().length > 0;
  const activeWorkspaceFolder = workspaceFolder.trim();
  const activeWorkspaceLabel = activeWorkspaceFolder
    ? workspaceProjects.find((project) => project.folder === activeWorkspaceFolder)?.name ?? folderLabel(activeWorkspaceFolder, "No project")
    : "No project";
  const workspaceControlLabel = workspaceChangeStartsNewChat
    ? "Start new chat in..."
    : activeWorkspaceLabel;
  const showWorkspaceSelector = true;
  const availableSlashCommands = autocompleteSources.commands ? SLASH_COMMANDS : [];
  const mergedCustomCommands = useMemo(() => mergeCustomSlashCommands(customCommands), [customCommands]);
  const availableCustomCommands = autocompleteSources.commands && onCustomCommand ? mergedCustomCommands : [];
  const suggestions = useMemo(() => {
    const scored: Array<{ item: Suggestion; score: number; usageId?: string }> = [];
    const add = (item: Suggestion, text: string, usageId?: string, penalty = 0) => {
      const matchScore = composerSuggestionMatchScore(text, suggestionQuery);
      if (matchScore == null) return;
      const usage = personalizedSuggestions && usageId ? suggestionUsage[usageId] : undefined;
      scored.push({ item, usageId, score: matchScore + penalty - Math.min(0.75, (usage?.count ?? 0) * 0.05) });
    };
    if (!suggestionPrefix && composerSuggestionMatchScore("files folders attach", suggestionQuery) != null) {
      add({ kind: "action", group: "Add", key: "files", name: "Files", label: "Files and folders", hint: "Attach local context" }, "files folders attach");
    }
    if (suggestionPrefix === "@" && autocompleteSources.files) {
      workspaceFiles.forEach((file) => add({ kind: "file", group: "Files", file }, `${file.name} ${file.path}`));
    }
    if (suggestionPrefix !== "@") {
      availableSlashCommands.forEach((command) => add(
        { kind: "command", group: command.group, command },
        `${command.id} ${command.label} ${command.hint}`,
        `command:${command.id}`,
      ));
      // Custom commands rank just behind built-ins on equal matches.
      availableCustomCommands.forEach((command) => add(
        { kind: "custom", group: "Custom commands", command },
        `${command.name} ${command.description}`,
        `custom:${command.name}`,
        0.001,
      ));
    }
    if (suggestionPrefix === "/" && autocompleteSources.mcp) {
      tools.filter((tool) => tool.name.includes("__")).forEach((tool) => add(
        { kind: "mcp", group: "MCP", tool },
        `${tool.name} ${tool.description}`,
        `mcp:${tool.name}`,
      ));
    }
    if (autocompleteSources.skills) {
      skills.filter((skill) => skill.enabled).forEach((skill) => add(
        { kind: "skill", group: "Skills", skill },
        `${skill.name} ${skill.description}`,
        `skill:${skill.id}`,
      ));
    }
    return scored.sort((left, right) => left.score - right.score).map(({ item }) => item);
  }, [autocompleteSources, availableCustomCommands, availableSlashCommands, personalizedSuggestions, skills, suggestionPrefix, suggestionQuery, suggestionUsage, tools, workspaceFiles]);
  const suggestionGroups = useMemo(() => {
    const groups: Array<{ label: Suggestion["group"]; items: Suggestion[] }> = [];
    for (const item of suggestions) {
      const group = groups.find((g) => g.label === item.group);
      if (group) group.items.push(item);
      else groups.push({ label: item.group, items: [item] });
    }
    return groups;
  }, [suggestions]);
  const orderedSuggestions = useMemo(() => suggestionGroups.flatMap((group) => group.items), [suggestionGroups]);
  const autoSlashMenuOpen = autocompleteMode === "automatic" && Boolean(activeTrigger) && orderedSuggestions.length > 0 && value !== slashDismissedValue;
  const showSlashMenu = autocompleteMode !== "off" && (slashOpen || autoSlashMenuOpen);
  const canSend = !sendBlocked && Boolean(value.trim() || attachments.length || hasReviewComments);
  const sendShortcutLabel = composerSendShortcut === "modEnter" ? shortcutLabel("Mod+Enter") : "Enter";
  const queueShortcutLabel = canSteer && onSteer && composerSendShortcut === "modEnter"
    ? null
    : sendShortcutLabel;
  const sentHistoryKey = useMemo(() => sentHistory.join("\0"), [sentHistory]);
  const placeholder = mediaActive
    ? `Describe the ${mediaKind} to generate...`
    : "Message or attach files...";
  const composerTokens = useMemo(
    () => composerTokensForText(value, { skills, tools, workspaceFiles }),
    [skills, tools, value, workspaceFiles],
  );
  const composerDisplay = useMemo(
    () => composerDisplayForText(value, composerTokens),
    [composerTokens, value],
  );
  const showCompactGithubLinks = composerTokens.some(isGithubLinkToken);
  const hasTokenLayer = composerTokens.length > 0;
  const showComposerOverlay = hasTokenLayer || Boolean(ghostCompletion);

  useLayoutEffect(() => {
    const pending = pendingSelectionRef.current;
    const input = ref.current;
    if (!pending || !input) return;
    pendingSelectionRef.current = null;
    input.focus({ preventScroll: true });
    input.setSelectionRange(
      composerDisplay.displayOffset(pending.start, "start"),
      composerDisplay.displayOffset(pending.end, "end"),
      pending.direction,
    );
  }, [composerDisplay]);

  // Auto-grow the textarea up to a cap before paint so send does not fling the thread.
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const resize = () => {
      el.style.height = "0px";
      const contentHeight = el.scrollHeight;
      el.style.height = `${contentHeight}px`;
      el.style.overflowY = contentHeight > el.clientHeight ? "auto" : "hidden";
      if (highlightRef.current) {
        highlightRef.current.style.height = `${el.clientHeight}px`;
        highlightRef.current.scrollTop = el.scrollTop;
        highlightRef.current.scrollLeft = el.scrollLeft;
      }
    };
    resize();
    window.addEventListener("resize", resize);
    return () => window.removeEventListener("resize", resize);
  }, [composerDisplay.text]);

  useEffect(() => {
    valueRef.current = value;
  }, [value]);

  useEffect(() => {
    if (applyingHistoryRef.current) {
      applyingHistoryRef.current = false;
      return;
    }
    setHistoryIndex(null);
    hideHistoryNotice();
  }, [value]);

  useEffect(() => {
    historyDraftRef.current = "";
    setHistoryIndex(null);
    hideHistoryNotice();
  }, [sentHistoryKey]);

  useEffect(() => () => clearHistoryNoticeTimer(), []);

  useEffect(() => {
    completionControllerRef.current?.abort();
    completionControllerRef.current = null;
    setGhostCompletion("");
    if (!requestCompletion || busy || mediaActive || showSlashMenu || imeComposing || value.replace(/\s/g, "").length < 20) return;
    const controller = new AbortController();
    completionControllerRef.current = controller;
    const timer = window.setTimeout(() => {
      void requestCompletion(value, controller.signal)
        .then((completion) => {
          if (!controller.signal.aborted && completion) setGhostCompletion(completion);
        })
        .catch((error) => {
          if (!(error instanceof DOMException && error.name === "AbortError")) setGhostCompletion("");
        });
    }, 600);
    return () => {
      window.clearTimeout(timer);
      controller.abort();
    };
  }, [busy, imeComposing, mediaActive, requestCompletion, showSlashMenu, value]);

  useEffect(() => {
    const openSuggestions = () => {
      if (autocompleteMode === "off") return;
      ref.current?.focus();
      setSlashOpen(true);
    };
    window.addEventListener("milim:open-composer-suggestions", openSuggestions);
    return () => window.removeEventListener("milim:open-composer-suggestions", openSuggestions);
  }, [autocompleteMode]);

  useEffect(() => {
    setSlashFocusIndex(0);
  }, [suggestionPrefix, suggestionQuery, orderedSuggestions.length]);

  useEffect(() => {
    setCursor((current) => Math.min(current, value.length));
  }, [value.length]);

  useEffect(() => {
    if (!showCompactGithubLinks) setHoveredLink(null);
  }, [showCompactGithubLinks]);

  useEffect(() => {
    if (autocompleteMode === "off" || !autocompleteSources.files || suggestionPrefix !== "@" || !workspaceFolder.trim()) {
      setWorkspaceFiles([]);
      return;
    }
    let cancelled = false;
    void listWorkspaceFiles(workspaceFolder, suggestionQuery, 12)
      .then((files) => {
        if (!cancelled) setWorkspaceFiles(files);
      })
      .catch(() => {
        if (!cancelled) setWorkspaceFiles([]);
      });
    return () => {
      cancelled = true;
    };
  }, [autocompleteMode, autocompleteSources.files, listWorkspaceFiles, suggestionPrefix, suggestionQuery, workspaceFolder]);

  useEffect(() => {
    if (!busy) setBusyActionsOpen(false);
  }, [busy]);

  useEffect(() => {
    if (!busyActionsOpen) return;
    const onDoc = (e: MouseEvent) => {
      if (busyActionsRef.current && !busyActionsRef.current.contains(e.target as Node)) setBusyActionsOpen(false);
    };
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape") setBusyActionsOpen(false);
    };
    document.addEventListener("mousedown", onDoc);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDoc);
      document.removeEventListener("keydown", onKey);
    };
  }, [busyActionsOpen]);

  useEffect(() => {
    if (!personaOpen) return;
    const onDoc = (e: MouseEvent) => {
      if (personaRef.current && !personaRef.current.contains(e.target as Node)) setPersonaOpen(false);
    };
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape") setPersonaOpen(false);
    };
    document.addEventListener("mousedown", onDoc);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDoc);
      document.removeEventListener("keydown", onKey);
    };
  }, [personaOpen]);

  useEffect(() => {
    if (!projectOpen) return;
    const onDoc = (e: MouseEvent) => {
      if (projectRef.current && !projectRef.current.contains(e.target as Node)) setProjectOpen(false);
    };
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape") setProjectOpen(false);
    };
    document.addEventListener("mousedown", onDoc);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDoc);
      document.removeEventListener("keydown", onKey);
    };
  }, [projectOpen]);

  function attachFromPicker() {
    if (isTauriRuntime()) {
      onAttachFiles();
      return;
    }
    fileRef.current?.click();
  }

  function rawSelection(target: HTMLTextAreaElement) {
    const collapsed = target.selectionStart === target.selectionEnd;
    return {
      start: composerDisplay.rawOffset(target.selectionStart, collapsed ? "nearest" : "start"),
      end: composerDisplay.rawOffset(target.selectionEnd, collapsed ? "nearest" : "end"),
      direction: target.selectionDirection ?? "none",
    };
  }

  function syncCursor(target: HTMLTextAreaElement) {
    const selection = rawSelection(target);
    setCursor(selection.start);
  }

  function selectRawRange(
    start: number,
    end = start,
    direction: "forward" | "backward" | "none" = "none",
  ) {
    const input = ref.current;
    if (!input) return;
    input.focus({ preventScroll: true });
    input.setSelectionRange(
      composerDisplay.displayOffset(start, "start"),
      composerDisplay.displayOffset(end, "end"),
      direction,
    );
    setCursor(start);
  }

  function queueRawSelection(
    start: number,
    end = start,
    direction: "forward" | "backward" | "none" = "none",
  ) {
    pendingSelectionRef.current = { start, end, direction };
    setCursor(start);
  }

  function syncHighlightScroll(target: HTMLTextAreaElement) {
    if (!highlightRef.current) return;
    highlightRef.current.scrollTop = target.scrollTop;
    highlightRef.current.scrollLeft = target.scrollLeft;
  }

  function runSlash(id: string, argument = "") {
    const handled = onSlashCommand(id, argument);
    if (handled) {
      setSlashOpen(false);
      onChange("");
    }
    return handled;
  }

  function insertSkill(skill: SkillInfo) {
    const prefix = activeTrigger?.prefix === "/" ? "/" : "@";
    insertCompletion(skillTagCompletion(prefix, skill.name));
  }

  function insertCompletion(completion: string) {
    const trigger = activeTrigger;
    const next = trigger
      ? replaceComposerAutocompleteTrigger(value, trigger, completion)
      : value.slice(0, cursor) + completion + value.slice(cursor);
    const nextCursor = (trigger?.start ?? cursor) + completion.length;
    setSlashDismissedValue(next);
    queueRawSelection(nextCursor);
    onChange(next);
    setSlashOpen(false);
  }

  function activateSuggestedCommand(commandId: string) {
    if (!onSlashCommand(commandId, "")) return;
    const trigger = activeTrigger;
    const next = trigger
      ? replaceComposerAutocompleteTrigger(value, trigger, "")
      : value;
    const nextCursor = trigger?.start ?? cursor;
    setSlashDismissedValue(next);
    queueRawSelection(nextCursor);
    onChange(next);
    setSlashOpen(false);
  }

  async function completeSuggestion(item: Suggestion) {
    if (item.kind === "action") {
      setSlashOpen(false);
      attachFromPicker();
      return;
    }
    if (item.kind === "file") {
      if (await onAttachWorkspaceFile(item.file)) {
        const path = item.file.path.includes(" ") ? `"${item.file.path}"` : item.file.path;
        insertCompletion(`@${path} `);
      }
      return;
    }
    if (item.kind === "skill") {
      recordSuggestionUse(`skill:${item.skill.id}`);
      insertSkill(item.skill);
      return;
    }
    if (item.kind === "mcp") {
      recordSuggestionUse(`mcp:${item.tool.name}`);
      insertCompletion(mcpToolTagCompletion(item.tool.name));
      return;
    }
    if (item.kind === "custom") {
      recordSuggestionUse(`custom:${item.command.name}`);
      insertCompletion(`/${item.command.name} `);
      return;
    }
    if (composerCommandRunsOnSelection(item.command.id)) {
      recordSuggestionUse(`command:${item.command.id}`);
      activateSuggestedCommand(item.command.id);
      return;
    }
    recordSuggestionUse(`command:${item.command.id}`);
    insertCompletion(`/${item.command.id} `);
  }

  function selectedSuggestion(): Suggestion | undefined {
    return orderedSuggestions[Math.min(slashFocusIndex, Math.max(0, orderedSuggestions.length - 1))];
  }

  function moveSlashFocus(step: number) {
    if (!orderedSuggestions.length) return;
    setSlashFocusIndex((index) => (index + step + orderedSuggestions.length) % orderedSuggestions.length);
  }

  function clearHistoryNoticeTimer() {
    if (historyNoticeTimerRef.current === null) return;
    window.clearTimeout(historyNoticeTimerRef.current);
    historyNoticeTimerRef.current = null;
  }

  function hideHistoryNotice() {
    clearHistoryNoticeTimer();
    setHistoryNotice(null);
  }

  function showHistoryNotice(index: number | null) {
    clearHistoryNoticeTimer();
    if (index === null) {
      setHistoryNotice(null);
      return;
    }
    setHistoryNotice(`History ${sentHistory.length - index} / ${sentHistory.length}`);
    historyNoticeTimerRef.current = window.setTimeout(() => {
      setHistoryNotice(null);
      historyNoticeTimerRef.current = null;
    }, COMPOSER_HISTORY_NOTICE_MS);
  }

  function recallHistory(direction: ComposerHistoryDirection, target: HTMLTextAreaElement): boolean {
    const currentIndex = historyIndex;
    const selection = rawSelection(target);
    if (!canNavigateComposerHistory(value, selection.start, selection.end, direction, currentIndex)) return false;
    const draft = currentIndex === null ? value : historyDraftRef.current;
    const next = moveComposerHistory(sentHistory, draft, currentIndex, direction);
    if (!next) return false;
    if (currentIndex === null) historyDraftRef.current = value;
    applyingHistoryRef.current = next.value !== value;
    setHistoryIndex(next.index);
    showHistoryNotice(next.index);
    setSlashOpen(false);
    setSlashDismissedValue(next.value);
    queueRawSelection(next.value.length);
    onChange(next.value);
    return true;
  }

  function copyRawSelection(event: ClipboardEvent<HTMLTextAreaElement>, cut = false) {
    const selection = rawSelection(event.currentTarget);
    if (selection.start === selection.end) return;
    event.preventDefault();
    event.clipboardData.setData("text/plain", value.slice(selection.start, selection.end));
    if (!cut) return;
    const next = value.slice(0, selection.start) + value.slice(selection.end);
    queueRawSelection(selection.start);
    onChange(next);
  }

  function submitComposer() {
    completionControllerRef.current?.abort();
    setGhostCompletion("");
    if (!busy && slashInput && runSlash(slashInput.id, slashInput.argument)) return;
    const custom = onCustomCommand ? resolveCustomSlashCommand(value, mergedCustomCommands) : null;
    if (custom && onCustomCommand) {
      setSlashOpen(false);
      onCustomCommand(custom.command, custom.argument);
      return;
    }
    onSend();
  }

  function applyAgent(agent: Agent | null) {
    onAgent(agent);
    setPersonaOpen(false);
  }

  function applyWorkspaceFolder(folder: string) {
    setProjectOpen(false);
    onWorkspaceFolder(folder);
  }

  function pickWorkspaceFolder() {
    setProjectOpen(false);
    onPickWorkspaceFolder();
  }

  return (
    <div
      className={`composer ${composerDensity === "compact" ? "compact" : "comfortable"}`}
      data-testid="composer"
    >
      <input
        ref={fileRef}
        type="file"
        multiple
        hidden
        data-testid="composer-file-input"
        onChange={(e) => {
          const files = Array.from(e.currentTarget.files ?? []);
          e.currentTarget.value = "";
          if (files.length) onAttachFiles(files);
        }}
      />
      {attachments.length > 0 && (
        <div className="attachment-tray" data-testid="attachment-tray">
          {attachments.map((attachment) => (
            <span key={attachment.id} className="attachment-pill" data-testid={`attachment-pill-${attachment.id}`} title={attachment.name}>
              {attachment.dataUrl ? <img className="attachment-thumb" src={attachment.dataUrl} alt={`Attachment preview: ${attachment.name}`} /> : <Paperclip size={13} />}
              <span className="attachment-name">{attachment.name}</span>
              <span className="attachment-meta">
                {attachmentSizeLabel(attachment.size)}
                {attachment.truncated ? " clipped" : ""}
              </span>
              <button
                type="button"
                className="attachment-remove"
                title="Remove attachment"
                aria-label={`Remove attachment ${attachment.name}`}
                onClick={() => onRemoveAttachment(attachment.id)}
              >
                <X size={12} />
              </button>
            </span>
          ))}
        </div>
      )}
      <div ref={inputWrapRef} className="composer-input-wrap">
        {showComposerOverlay && (
          <div
            ref={highlightRef}
            className={`composer-input-highlight${showCompactGithubLinks ? " compact-github-links" : ""}`}
            aria-hidden="true"
            data-testid="composer-token-layer"
          >
            {composerDisplay.parts.map((part, index) => {
              if (part.kind === "token") {
                const compactGithubLink = isGithubLinkToken(part.token);
                return (
                <span
                  key={`${part.token.kind}-${part.token.start}-${index}`}
                  className={`composer-token composer-token-${part.token.kind}${compactGithubLink ? " composer-token-github" : ""}`}
                  data-testid={`composer-token-${part.token.kind}`}
                >
                  {compactGithubLink ? (
                    <a
                      className="composer-token-github-label"
                      href={part.token.value}
                      tabIndex={-1}
                      onMouseEnter={(event) => {
                        const wrap = inputWrapRef.current?.getBoundingClientRect();
                        if (!wrap) return;
                        const link = event.currentTarget.getBoundingClientRect();
                        const alignRight = link.left + link.width / 2 > wrap.left + wrap.width / 2;
                        setHoveredLink({
                          value: part.token.value,
                          top: link.top - wrap.top - 6,
                          ...(alignRight
                            ? { right: wrap.right - link.right }
                            : { left: link.left - wrap.left }),
                        });
                      }}
                      onMouseLeave={() => setHoveredLink(null)}
                      onMouseDown={(event) => {
                        if (event.button !== 0) return;
                        event.preventDefault();
                        if (composerLinkClickAction(event)) return;
                        const input = ref.current;
                        if (!input) return;
                        if (event.shiftKey) {
                          const selection = rawSelection(input);
                          const target = part.rawEnd <= selection.start
                            ? part.rawStart
                            : part.rawEnd;
                          const anchor = selection.start === selection.end
                            ? selection.start
                            : selection.direction === "backward"
                              ? selection.end
                              : selection.start;
                          selectRawRange(
                            Math.min(anchor, target),
                            Math.max(anchor, target),
                            target < anchor ? "backward" : "forward",
                          );
                          return;
                        }
                        selectRawRange(part.rawStart, part.rawEnd);
                      }}
                      onClick={(event) => {
                        const action = composerLinkClickAction(event);
                        event.preventDefault();
                        if (!action) return;
                        if (action === "sidepanel") {
                          window.dispatchEvent(new CustomEvent("milim-open-browser-url", {
                            detail: { url: part.token.value },
                          }));
                          return;
                        }
                        void openExternalUrl(part.token.value).catch((error) => {
                          console.warn("failed to open composer link", error);
                        });
                      }}
                      onContextMenu={() => {
                        selectRawRange(part.rawStart, part.rawEnd);
                      }}
                    >
                      <GitHub size={13} />
                      <span className="composer-token-github-text">{part.token.label}</span>
                    </a>
                  ) : part.text}
                </span>
                );
              }
              return <span key={`text-${index}`}>{part.text}</span>;
            })}
            {ghostCompletion ? <span className="composer-ghost-text">{ghostCompletion}</span> : null}
            <span className="composer-highlight-sentinel">{"\u200b"}</span>
          </div>
        )}
        <textarea
          ref={ref}
          className={"composer-input" + (showComposerOverlay ? " has-token-layer" : "")}
          data-testid="composer-input"
          rows={1}
          value={composerDisplay.text}
          dir="auto"
          spellCheck
          placeholder={placeholder}
          onChange={(e) => {
            const edit = composerDisplay.applyEdit(e.target.value);
            queueRawSelection(edit.cursor);
            syncHighlightScroll(e.currentTarget);
            onChange(edit.value);
          }}
          onCompositionStart={() => setImeComposing(true)}
          onCompositionEnd={() => setImeComposing(false)}
          onClick={(e) => syncCursor(e.currentTarget)}
          onKeyUp={(e) => syncCursor(e.currentTarget)}
          onSelect={(e) => syncCursor(e.currentTarget)}
          onScroll={(e) => syncHighlightScroll(e.currentTarget)}
          onCopy={(e) => copyRawSelection(e)}
          onCut={(e) => copyRawSelection(e, true)}
          onKeyDown={(e) => {
            if (imeComposing || isComposingKeyEvent(e)) return;
            if (
              !e.altKey
              && !e.ctrlKey
              && !e.metaKey
              && e.currentTarget.selectionStart === e.currentTarget.selectionEnd
            ) {
              const token = composerDisplay.parts.find((candidate) =>
                candidate.kind === "token"
                && isGithubLinkToken(candidate.token)
                && (
                  ((e.key === "ArrowLeft" || e.key === "Backspace") && candidate.displayEnd === e.currentTarget.selectionStart)
                  || ((e.key === "ArrowRight" || e.key === "Delete") && candidate.displayStart === e.currentTarget.selectionStart)
                ),
              );
              if (token) {
                e.preventDefault();
                if (e.key === "Backspace" || e.key === "Delete") {
                  queueRawSelection(token.rawStart);
                  onChange(value.slice(0, token.rawStart) + value.slice(token.rawEnd));
                  return;
                }
                if (e.shiftKey) {
                  selectRawRange(
                    token.rawStart,
                    token.rawEnd,
                    e.key === "ArrowLeft" ? "backward" : "forward",
                  );
                  return;
                }
                selectRawRange(e.key === "ArrowLeft" ? token.rawStart : token.rawEnd);
                return;
              }
            }
            if (ghostCompletion && e.key === "Tab" && !e.shiftKey) {
              e.preventDefault();
              const next = value + ghostCompletion;
              setGhostCompletion("");
              queueRawSelection(next.length);
              onChange(next);
              return;
            }
            if (ghostCompletion && e.key === "Escape") {
              e.preventDefault();
              completionControllerRef.current?.abort();
              setGhostCompletion("");
              return;
            }
            if (e.key === "Escape" && showSlashMenu) {
              e.preventDefault();
              setSlashDismissedValue(value);
              setSlashOpen(false);
              return;
            }
            if (showSlashMenu && orderedSuggestions.length > 0) {
              if (e.key === "ArrowDown" || e.key === "ArrowUp") {
                e.preventDefault();
                moveSlashFocus(e.key === "ArrowDown" ? 1 : -1);
                return;
              }
              if (e.key === "Enter" || e.key === "Tab") {
                e.preventDefault();
                const item = selectedSuggestion();
                if (item) void completeSuggestion(item);
                return;
              }
            }
            if ((e.key === "ArrowUp" || e.key === "ArrowDown") && !e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey) {
              if (recallHistory(e.key === "ArrowUp" ? "previous" : "next", e.currentTarget)) {
                e.preventDefault();
                return;
              }
            }
            const enterAction = composerEnterAction(e, {
              sendShortcut: composerSendShortcut,
              busy,
              canSteer: Boolean(canSteer && onSteer),
            });
            if (enterAction !== "none") {
              e.preventDefault();
              if (enterAction === "steer") onSteer?.();
              else submitComposer();
            }
          }}
          onPaste={(e) => {
            const files = clipboardFiles(e.clipboardData);
            if (files.length) {
              const decision = isDuplicateClipboardPaste(files, lastClipboardPasteRef.current);
              lastClipboardPasteRef.current = decision.stamp;
              if (!decision.duplicate) onAttachFiles(files);
              if (imageAttachmentsBlocked && e.clipboardData.getData("text/plain")) return;
              e.preventDefault();
              return;
            }
            const selection = rawSelection(e.currentTarget);
            const edit = pasteComposerUrl(
              value,
              selection.start,
              selection.end,
              e.clipboardData.getData("text/plain"),
            );
            if (!edit) return;
            e.preventDefault();
            queueRawSelection(edit.cursor);
            onChange(edit.value);
          }}
        />
        {hoveredLink ? (
          <span
            className="composer-link-tooltip"
            role="tooltip"
            style={{ top: hoveredLink.top, left: hoveredLink.left, right: hoveredLink.right }}
          >
            {hoveredLink.value}
          </span>
        ) : null}
      </div>
      {showSlashMenu && (
        <div className="slash-menu" data-testid="slash-menu">
          {(() => {
            let itemIndex = -1;
            return suggestionGroups.map((group) => (
            <div className="slash-group" key={group.label}>
              <div className="slash-group-label">{group.label}</div>
              {group.items.map((item) => {
                itemIndex += 1;
                const index = itemIndex;
                if (item.kind === "action") {
                  return (
                    <button
                      key={item.key}
                      type="button"
                      className={"slash-item" + (index === slashFocusIndex ? " active" : "")}
                      data-testid={`suggestion-${item.key}`}
                      onClick={() => {
                        setSlashOpen(false);
                        attachFromPicker();
                      }}
                    >
                      <span className="slash-name">{item.name}</span>
                      <span className="slash-label">{item.label}</span>
                      <span className="slash-hint">{item.hint}</span>
                    </button>
                  );
                }
                if (item.kind === "skill") {
                  return (
                    <button
                      key={item.skill.id}
                      type="button"
                      className={"slash-item" + (index === slashFocusIndex ? " active" : "")}
                      data-testid={`skill-suggestion-${item.skill.id}`}
                      onClick={() => void completeSuggestion(item)}
                    >
                      <span className="slash-name">{suggestionPrefix === "/" ? "/" : "@"}{item.skill.name}</span>
                      <span className="slash-label">{item.skill.name}</span>
                      <span className="slash-hint">{item.skill.description || "Use this skill"}</span>
                    </button>
                  );
                }
                if (item.kind === "mcp") {
                  return (
                    <button
                      key={item.tool.name}
                      type="button"
                      className={"slash-item" + (index === slashFocusIndex ? " active" : "")}
                      data-testid={`mcp-suggestion-${item.tool.name}`}
                      onClick={() => void completeSuggestion(item)}
                    >
                      <span className="slash-name">/{item.tool.name}</span>
                      <span className="slash-label">{item.tool.name}</span>
                      <span className="slash-hint">{item.tool.description || "Use this MCP tool"}</span>
                    </button>
                  );
                }
                if (item.kind === "custom") {
                  const sourceLabel = customSlashCommandSourceLabel(item.command);
                  return (
                    <button
                      key={`custom:${item.command.name}`}
                      type="button"
                      className={"slash-item" + (index === slashFocusIndex ? " active" : "")}
                      data-testid={`custom-command-${item.command.name}`}
                      title={item.command.path}
                      onClick={() => void completeSuggestion(item)}
                    >
                      <span className="slash-name">/{item.command.name}</span>
                      <span className="slash-label">{item.command.description || `${sourceLabel} command`}</span>
                      <span className="slash-hint">
                        {item.command.argument_hint ? `${sourceLabel} · ${item.command.argument_hint}` : sourceLabel}
                      </span>
                    </button>
                  );
                }
                if (item.kind === "file") {
                  return (
                    <button
                      key={item.file.full_path}
                      type="button"
                      className={"slash-item" + (index === slashFocusIndex ? " active" : "")}
                      data-testid={`file-suggestion-${item.file.path}`}
                      onClick={() => void completeSuggestion(item)}
                    >
                      <span className="slash-name">@{item.file.path}</span>
                      <span className="slash-label">{item.file.name}</span>
                      <span className="slash-hint">{attachmentSizeLabel(item.file.size)}</span>
                    </button>
                  );
                }
                return (
                  <button
                    key={item.command.id}
                    type="button"
                    className={"slash-item" + (index === slashFocusIndex ? " active" : "")}
                    data-testid={`slash-command-${item.command.id}`}
                    onClick={() =>
                      activeTrigger || composerCommandRunsOnSelection(item.command.id)
                        ? void completeSuggestion(item)
                        : runSlash(item.command.id, "")
                    }
                  >
                    <span className="slash-name">/{item.command.id}</span>
                    <span className="slash-label">{item.command.label}</span>
                    <span className="slash-hint">{item.command.placeholder ?? item.command.hint}</span>
                  </button>
                );
              })}
            </div>
            ));
          })()}
        </div>
      )}
      <div className="composer-bar">
        <div className="composer-tools">
          {showWorkspaceSelector && (
            <div className="project-chip-wrap" ref={projectRef}>
              <button
                type="button"
                className={"project-chip" + (activeWorkspaceFolder ? " active" : "")}
                data-testid="composer-project-selector"
                title={activeWorkspaceFolder || "Don't work in a project"}
                aria-label={
                  workspaceChangeStartsNewChat
                    ? `Start new chat in another project, current ${activeWorkspaceLabel}`
                    : `Project, current ${activeWorkspaceLabel}`
                }
                aria-expanded={projectOpen}
                aria-haspopup="menu"
                onClick={() => {
                  setProjectOpen((open) => !open);
                  setSlashOpen(false);
                  setPersonaOpen(false);
                }}
              >
                <Folder size={14} />
                <span>{workspaceControlLabel}</span>
                <ChevronDown size={12} />
              </button>
              {projectOpen && (
                <div
                  className="menu project-chip-menu"
                  role="menu"
                  aria-label={
                    workspaceChangeStartsNewChat
                      ? "Start new chat in"
                      : "Project"
                  }
                >
                  {activeWorkspaceFolder && onSearchCode && !mediaActive && <>
                    <button type="button" role="menuitem" className="menu-item" onClick={() => {
                      setProjectOpen(false);
                      onSearchCode();
                    }}>
                      <Search size={14} />
                      <span>Search code</span>
                    </button>
                    <div className="menu-sep" />
                  </>}
                  <button
                    type="button"
                    role="menuitem"
                    className={"menu-item" + (!activeWorkspaceFolder ? " active" : "")}
                    data-testid="composer-project-none"
                    onClick={() => applyWorkspaceFolder("")}
                  >
                    <Folder size={14} />
                    <span>
                      {workspaceChangeStartsNewChat
                        ? "Start without a project"
                        : "Don't work in a project"}
                    </span>
                  </button>
                  {workspaceProjects.length > 0 && <div className="menu-sep" />}
                  {workspaceProjects.map((project) => (
                    <button
                      type="button"
                      role="menuitem"
                      key={project.folder}
                      className={"menu-item" + (project.folder === activeWorkspaceFolder ? " active" : "")}
                      title={project.folder}
                      onClick={() => applyWorkspaceFolder(project.folder)}
                    >
                      <Folder size={14} />
                      <span className="project-chip-menu-name">{project.name}</span>
                    </button>
                  ))}
                  <div className="menu-sep" />
                  <button type="button" role="menuitem" className="menu-item" onClick={pickWorkspaceFolder}>
                    <FolderOpen size={14} />
                    <span>
                      {workspaceChangeStartsNewChat
                        ? "Start in another folder..."
                        : "Choose folder..."}
                    </span>
                  </button>
                </div>
              )}
            </div>
          )}
          <button className="tool-btn" data-testid="attach-files" title="Attach files" aria-label="Attach files" onClick={attachFromPicker}>
            <Paperclip size={16} />
          </button>
          <div className="persona-wrap" ref={personaRef}>
            <button
              className={"tool-btn persona-btn" + (activeAgent || hasInstr ? " active" : "")}
              data-testid="agent-switcher"
              title="Persona"
              aria-label={`Persona, current ${activeAgent?.name ?? "Default chat"}`}
              aria-expanded={personaOpen}
              aria-haspopup="dialog"
              onClick={() => {
                setPersonaOpen((v) => !v);
                setSlashOpen(false);
              }}
            >
              {activeAgent ? (
                <AgentAvatar id={activeAgent.id} name={activeAgent.name} avatar={activeAgent.avatar} />
              ) : (
                <span className="agent-badge" aria-hidden="true"><UserRound size={13} /></span>
              )}
            </button>
            {personaOpen && (
              <div className="menu menu-wide chat-menu persona-menu">
                <div className="menu-title">Persona</div>
                <button type="button" className={"menu-item" + (!activeAgentId ? " active" : "")} onClick={() => applyAgent(null)}>
                  <span className="agent-badge" aria-hidden="true"><UserRound size={13} /></span>
                  <span>Default chat</span>
                </button>
                {agents.map((agent) => (
                  <button
                    type="button"
                    key={agent.id}
                    className={"menu-item" + (agent.id === activeAgentId ? " active" : "")}
                    data-testid={`agent-option-${agent.name}`}
                    onClick={() => applyAgent(agent)}
                  >
                    <AgentAvatar id={agent.id} name={agent.name} avatar={agent.avatar} />
                    <span className="agent-mono">{agent.name}</span>
                    <span className="agent-model">{agentMenuDetail(agent)}</span>
                  </button>
                ))}
                <button
                  type="button"
                  className="menu-item"
                  data-testid="manage-agents"
                  onClick={() => {
                    setPersonaOpen(false);
                    onManageAgents();
                  }}
                >
                  <PlusSquare size={15} />
                  <span>Manage agents...</span>
                </button>
                <div className="menu-sep" />
                <div className="menu-title">Instructions</div>
                <textarea
                  className="instr-input"
                  value={instructions}
                  placeholder="System prompt the assistant always follows..."
                  onChange={(e) => onInstructions(e.target.value)}
                />
                {hasInstr && (
                  <button type="button" className="menu-clear" onClick={() => onInstructions("")}>
                    Clear
                  </button>
                )}
              </div>
            )}
          </div>
        </div>
        <div className="composer-send">
          <span
            className={"composer-status" + (historyNotice ? " history" : "") + (busy ? " shiny-text" : "")}
            data-testid={historyNotice ? "composer-history-status" : undefined}
            role="status"
            aria-live="polite"
            title={historyNotice ?? undefined}
          >
            {busy
              ? "generating..."
              : historyNotice
                ? historyNotice
                : mediaActive
                  ? mediaTargetLabel ?? `${mediaKind} mode`
                  : contextTokenLabel}
          </span>
          {busy ? (
            <>
              <div className={`composer-queue-actions${canSteer && onSteer ? " split" : ""}`}>
                <button className="send-btn" data-testid="composer-send" onClick={submitComposer} disabled={!canSend} title={queueShortcutLabel ? `Queue (${queueShortcutLabel})` : "Queue"} aria-label="Queue message">
                  <ArrowUp size={18} />
                </button>
                {canSteer && onSteer ? (
                  <div className="composer-busy-actions" ref={busyActionsRef}>
                    <button
                      type="button"
                      className="composer-busy-toggle"
                      aria-label="More actions for active run"
                      aria-haspopup="menu"
                      aria-expanded={busyActionsOpen}
                      disabled={!canSend}
                      onClick={() => setBusyActionsOpen((open) => !open)}
                    >
                      <ChevronDown size={13} />
                    </button>
                    <div
                      className="menu composer-busy-menu"
                      role="menu"
                      data-open={busyActionsOpen ? "true" : "false"}
                      aria-hidden={!busyActionsOpen}
                    >
                      <button
                        type="button"
                        className="menu-item"
                        role="menuitem"
                        tabIndex={busyActionsOpen ? 0 : -1}
                        disabled={!canSend}
                        onClick={() => {
                          setBusyActionsOpen(false);
                          onSteer();
                        }}
                      >
                        Steer next step · {shortcutLabel("Mod+Enter")}
                      </button>
                    </div>
                  </div>
                ) : null}
              </div>
              <button className="send-btn stop" onClick={onStop} title="Stop generating" aria-label="Stop generating">
                <Square size={13} />
              </button>
            </>
          ) : (
            <button className="send-btn" data-testid="composer-send" onClick={submitComposer} disabled={!canSend} title={`Send (${sendShortcutLabel})`} aria-label="Send message">
              <ArrowUp size={18} />
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
