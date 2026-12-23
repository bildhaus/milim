import type {
  ArtifactWritePreview,
  ChatArtifact,
  ChatMessage,
  PreviewAppFile,
  PreviewAppStatus,
} from "../../api";
import { isCompactionCheckpoint } from "../../lib/contextCompaction";
import {
  artifactPreviewAutoOpenKey,
  extractLivePreviewArtifactFromContent,
  isPreviewableArtifact,
  previewRuntimeBrowserUrl,
} from "../../lib/artifacts";
import { previewRuntimeText } from "./useChatInspectorController";
import {
  type SessionBrowserSession,
  type SessionBrowserTab,
  type SessionPreviewRuntime,
  type SessionVirtualFile,
  normalizeVirtualFilePath,
  useSessions,
} from "../../sessions/store";
import {
  type ManagedPreviewRuntimeContext,
  managedPreviewRuntimeForTurn,
} from "../../lib/managedPreviewRuntime";
import { previewRuntimeKeyForThread } from "../../lib/previewRuntimeKeys";
import type { ArtifactRevision, ArtifactRevisionGroup } from "../../lib/artifactRevisions";

const previewArtifactCache = new WeakMap<ChatMessage, ChatArtifact[] | null>();

export function attachmentId(): string {
  return crypto.randomUUID();
}

export function previewArtifactsForMessage(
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

export function preferredPreviewArtifact(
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

export function previewAutoOpenKey(
  messageIndex: number,
  message: ChatMessage,
  artifact: ChatArtifact,
): string {
  return `${messageIndex}\0${message.run?.startedAt ?? ""}\0${artifactPreviewAutoOpenKey(artifact)}`;
}

export function localhostPreviewArtifact(url: string): ChatArtifact {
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

export function blankBrowserPreviewSelection(): PreviewSelection {
  const artifact = blankBrowserArtifact();
  return { artifact, artifacts: [artifact], previewDeferred: false };
}

export function blankWorkspaceReviewSelection(): PreviewSelection {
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

export function emptyBrowserSession(): InspectorBrowserSession {
  const tab = emptyBrowserTab();
  return {
    profileId: `session-${Math.random().toString(36).slice(2)}`,
    tabs: [tab],
    activeTabId: tab.id,
  };
}

export function appBrowserSessionAtUrl(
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

export function emptyBrowserTab(url: string | null = null): InspectorBrowserTab {
  return {
    id: `tab-${Math.random().toString(36).slice(2)}`,
    url,
    input: url ?? "",
    history: url ? [url] : [],
    historyIndex: url ? 0 : -1,
  };
}

export function browserPreviewSelection(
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

export function previewIdleStatus(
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

export function mergePreviewAppFiles(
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

export function virtualArtifactPreview(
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

export function textBytes(content: string): number {
  return new TextEncoder().encode(content).byteLength;
}

export function virtualChatArtifact(file: SessionVirtualFile): ChatArtifact {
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

export function previewSelectionFromRuntime(
  runtime?: SessionPreviewRuntime,
): PreviewSelection | null {
  const url = previewRuntimeBrowserUrl(runtime);
  if (!url) return null;
  const artifact = localhostPreviewArtifact(url);
  return { artifact, artifacts: [artifact], previewDeferred: false };
}

export function managedPreviewRuntimeForSession(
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

export function extensionOf(filename: string): string {
  const dot = filename.lastIndexOf(".");
  return dot >= 0 ? filename.slice(dot + 1).toLowerCase() : "";
}

export type PreviewSelection = {
  artifact: ChatArtifact;
  artifacts: ChatArtifact[];
  revision?: ArtifactRevision;
  revisionGroup?: ArtifactRevisionGroup;
  previewDeferred?: boolean;
  autoOpenKey?: string;
};

export type InspectorPreviewSource = "artifact" | "app" | "url";

type InspectorBrowserTab = SessionBrowserTab;

export type InspectorBrowserSession = SessionBrowserSession;
