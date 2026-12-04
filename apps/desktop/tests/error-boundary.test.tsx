import { createElement, type ComponentType, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer } from "vite";
import { readFileSync } from "node:fs";
import { recoveryChatTarget, shouldResetErrorBoundary } from "../src/lib/errorRecovery.js";

function assert(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

function equal<T>(actual: T, expected: T, message: string): void {
  if (actual !== expected) {
    throw new Error(`${message}: expected ${String(expected)}, got ${String(actual)}`);
  }
}

// Reset logic: an error clears only when the boundary's content identity changes.
const firstMessage = { id: "m1" };
equal(shouldResetErrorBoundary(true, firstMessage, firstMessage), false, "the same message keeps its fallback");
equal(shouldResetErrorBoundary(true, firstMessage, { id: "m1" }), true, "an updated message object gets a fresh render");
equal(shouldResetErrorBoundary(false, firstMessage, { id: "m1" }), false, "a healthy boundary never resets");
equal(shouldResetErrorBoundary(true, "thread-a:git", "thread-a:git"), false, "the same panel keeps its fallback");
equal(shouldResetErrorBoundary(true, "thread-a:git", "thread-b:git"), true, "switching threads retries a panel");
equal(shouldResetErrorBoundary(true, Number.NaN, Number.NaN), false, "reset keys compare with Object.is");

// Root recovery: never reopen the chat that crashed, and never offer hidden chats.
const sessions = [
  { id: "crashed", title: "Crashing chart", updatedAt: 50 },
  { id: "older", title: "Older chat", updatedAt: 10 },
  { id: "recent", title: "  ", updatedAt: 40 },
  { id: "archived", title: "Archived", updatedAt: 99, archivedAt: 1 },
  { id: "worker", title: "Legacy worker", updatedAt: 98, worker: { parentId: "older" } },
  { id: "archived-project", title: "In archived project", updatedAt: 97, settings: { folder: "/work/old " } },
  { id: "live-project", title: "In live project", updatedAt: 30, settings: { folder: "/work/live" } },
];
const projects = [
  { folder: "/work/old", archivedAt: 5 },
  { folder: "/work/live" },
];
const target = recoveryChatTarget(sessions, projects, "crashed");
equal(target?.id, "recent", "recovery should offer the most recently updated visible chat");
equal(target?.title, "Untitled", "a blank title falls back to a readable label");
equal(recoveryChatTarget(sessions, projects, "recent")?.id, "crashed", "the active chat is the only one excluded by id");
equal(recoveryChatTarget([sessions[0]], projects, "crashed"), null, "no other chat means only New chat is offered");
equal(recoveryChatTarget([sessions[0], sessions[3], sessions[4], sessions[5]], projects, "crashed"), null, "hidden chats are never offered");

const server = await createServer({
  root: process.cwd(),
  appType: "custom",
  logLevel: "silent",
  server: { middlewareMode: true },
});

try {
  const { ErrorBoundary, MessageErrorFallback, PanelErrorBoundary, PanelErrorFallback, errorMessage } =
    (await server.ssrLoadModule("/src/components/ErrorBoundary.tsx")) as {
      ErrorBoundary: ComponentType<{
        label: string;
        resetKey?: unknown;
        fallback: (error: Error, retry: () => void) => ReactNode;
        children?: ReactNode;
      }> & { getDerivedStateFromError: (error: unknown) => { error: Error } };
      MessageErrorFallback: ComponentType<{ error: unknown; rawText: string; onRetry?: () => void }>;
      PanelErrorBoundary: ComponentType<{ title: string; overlay?: boolean; onClose?: () => void; children?: ReactNode }>;
      PanelErrorFallback: ComponentType<{ title: string; error: unknown; onRetry?: () => void; onClose?: () => void }>;
      errorMessage: (error: unknown) => string;
    };

  equal(errorMessage(new Error("  chart spec is not an object  ")), "chart spec is not an object", "error messages are trimmed");
  equal(errorMessage("plain string"), "plain string", "thrown strings are shown");
  equal(errorMessage(undefined), "Unknown render error.", "missing errors get a readable message");
  equal(errorMessage(new Error("")), "Unknown render error.", "empty errors get a readable message");
  equal(errorMessage(new Error("x".repeat(5000))).length, 600, "very long error messages are bounded");

  const derived = ErrorBoundary.getDerivedStateFromError("thrown string");
  assert(derived.error instanceof Error, "non-Error throws are normalized to Error");
  equal(derived.error.message, "thrown string", "a normalized error keeps its text");
  const original = new Error("original");
  equal(ErrorBoundary.getDerivedStateFromError(original).error, original, "Error instances are kept as thrown");

  const healthy = renderToStaticMarkup(createElement(ErrorBoundary, {
    label: "message row",
    fallback: () => createElement("span", null, "fallback"),
    children: createElement("p", null, "content"),
  }));
  equal(healthy, "<p>content</p>", "a healthy boundary renders its children untouched");

  const rawText = "Here is the chart:\n\n```chart\n{\"type\": <broken>\n```";
  const messageFallback = renderToStaticMarkup(createElement(MessageErrorFallback, {
    error: new Error("Cannot read properties of undefined (reading 'series')"),
    rawText,
    onRetry: () => {},
  }));
  assert(messageFallback.includes('data-testid="message-render-error"'), "the row fallback should be addressable");
  assert(messageFallback.includes("This message could not be displayed."), "the row fallback should say what happened");
  assert(messageFallback.includes("Cannot read properties of undefined (reading &#x27;series&#x27;)"), "the row fallback should show the error message");
  assert(messageFallback.includes("<summary>Show raw text</summary>"), "the row fallback should offer the raw text");
  assert(messageFallback.includes("{&quot;type&quot;: &lt;broken&gt;"), "raw text should render escaped, never as markup");
  assert(!messageFallback.includes("<details open"), "raw text should stay collapsed until requested");
  assert(messageFallback.includes("Try again"), "the row fallback should offer a retry");

  const emptyMessageFallback = renderToStaticMarkup(createElement(MessageErrorFallback, { error: new Error("boom"), rawText: "  \n" }));
  assert(!emptyMessageFallback.includes("Show raw text"), "a message without text has no raw-text toggle");
  assert(!emptyMessageFallback.includes("Try again"), "retry is hidden when no handler is given");

  const panelFallback = renderToStaticMarkup(createElement(PanelErrorFallback, {
    title: "Inspector",
    error: new Error("diff rows missing"),
    onRetry: () => {},
    onClose: () => {},
  }));
  assert(panelFallback.includes('role="alert"'), "a panel failure should be announced");
  assert(panelFallback.includes("Inspector could not be displayed."), "the panel fallback should name the panel");
  assert(panelFallback.includes("diff rows missing"), "the panel fallback should show the error message");
  assert(panelFallback.includes("running chats are not affected"), "the panel fallback should say runs keep going");
  assert(panelFallback.includes("Try again") && panelFallback.includes("Close"), "the panel fallback should offer retry and close");

  const healthyPanel = renderToStaticMarkup(createElement(PanelErrorBoundary, {
    title: "Agents",
    overlay: true,
    children: createElement("section", null, "manager"),
  }));
  equal(healthyPanel, "<section>manager</section>", "a healthy panel boundary adds no markup");
} finally {
  await server.close();
}

// The boundaries must stay wired where a single bad render used to blank the app.
const read = (path: string) => readFileSync(new URL(`../../src/${path}`, import.meta.url), "utf8");
const chatMessageRow = read("components/ChatMessageRow.tsx");
assert(
  /<ErrorBoundary\s+label="message row"\s+resetKey=\{message\}[\s\S]*<MessageErrorFallback[\s\S]*<MessageRowView \{\.\.\.props\} \/>/.test(chatMessageRow),
  "every transcript row should render inside its own error boundary",
);
assert(/export const MessageRow = memo\(\s*GuardedMessageRow,/.test(chatMessageRow), "the exported row should be the guarded one");
const chatView = read("components/ChatView.tsx");
for (const title of ["Context", "Inspector", "Providers", "MCP servers"]) {
  assert(new RegExp(`<PanelErrorBoundary\\s+title="${title}"`).test(chatView), `${title} should have a panel error boundary`);
}
const app = read("App.tsx");
for (const title of ["Settings", "Agents", "Skills", "Schedules", "Media", "Pull requests", "Usage"]) {
  assert(app.includes(`<PanelErrorBoundary title="${title}" overlay`), `${title} should have a panel error boundary`);
}
assert(/recover = \(\) =>\s*this\.setState\(\(state\) => \(\{ error: null, generation: state\.generation \+ 1 \}\)\)/.test(app), "root recovery should remount the tree without restarting");
assert(app.includes("<Fragment key={this.state.generation}>"), "root recovery should remount by key");
assert(/useSessions\.getState\(\)\.switchTo\(otherChat\.id\);\s*onRecovered\(\);/.test(app), "opening a different chat should move the selection before remounting");
assert(/if \(id === failedChatId\) \{[\s\S]*?return;\s*\}\s*onRecovered\(\);/.test(app), "a new chat should remount only once the selection has moved");
assert(app.includes("Restart milim"), "restart should stay available");

export {};
