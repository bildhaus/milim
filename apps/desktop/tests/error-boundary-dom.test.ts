// Exercises the render error boundaries in headless Chrome. Catching a render
// error needs a mounted React tree, which the static-markup tests in
// error-boundary.test.tsx cannot provide, so this mounts the real components in
// a page served by the app's own Vite config.
//
// Uses an installed Google Chrome (preinstalled on GitHub's ubuntu runners).
// Without one, the test is skipped locally and fails on CI.
import { chromium, type Browser } from "playwright-core";
import { createServer, type Plugin } from "vite";
import type { AddressInfo } from "node:net";

function assert(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

const HARNESS_ID = "virtual:milim-error-boundary-harness";
const RESOLVED_HARNESS_ID = `\0${HARNESS_ID}`;
const HARNESS_PATH = "/__error-boundary-harness.html";

// One transcript-like tree: a healthy sibling, a row that can be told to
// throw, and a manager-style panel that always throws.
const harnessModule = `
import { createElement, useState } from "react";
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { ErrorBoundary, MessageErrorFallback, PanelErrorBoundary } from "/src/components/ErrorBoundary.tsx";

const harness = { explode: true, closed: 0, setMessage: null };
window.milimBoundaryHarness = harness;

function Row({ message }) {
  if (harness.explode) throw new Error("chart spec is not an object");
  return createElement("p", { className: "row-ok" }, message.content);
}

function BrokenPanel() {
  throw new Error("panel exploded");
}

function Transcript() {
  const [message, setMessage] = useState({ content: "raw **text** <b>not markup</b>" });
  harness.setMessage = (content) => flushSync(() => setMessage({ content }));
  return createElement("div", null,
    createElement("p", { id: "sibling" }, "sibling row"),
    createElement(ErrorBoundary, {
      label: "message row",
      resetKey: message,
      fallback: (error, retry) => createElement(MessageErrorFallback, { error, rawText: message.content, onRetry: retry }),
    }, createElement(Row, { message })),
    createElement(PanelErrorBoundary, { title: "Agents", overlay: true, onClose: () => { harness.closed += 1; } },
      createElement(BrokenPanel)),
  );
}

const container = document.createElement("div");
document.body.append(container);
createRoot(container).render(createElement(Transcript));
window.milimHarnessReady = true;
`;

const harnessPlugin: Plugin = {
  name: "milim-error-boundary-harness",
  resolveId: (id) => (id === HARNESS_ID ? RESOLVED_HARNESS_ID : undefined),
  load: (id) => (id === RESOLVED_HARNESS_ID ? harnessModule : undefined),
  configureServer(server) {
    server.middlewares.use((req, res, next) => {
      if (req.url !== HARNESS_PATH) return next();
      res.setHeader("Content-Type", "text/html");
      res.end(`<!doctype html><html><head><meta charset="utf-8"><link rel="icon" href="data:,"></head><body>
<script type="module" src="/@id/__x00__${HARNESS_ID}"></script></body></html>`);
    });
  },
};

type Harness = { explode: boolean; closed: number; setMessage: (content: string) => void };
declare const window: { milimBoundaryHarness: Harness; milimHarnessReady?: boolean };

let browser: Browser | undefined;
try {
  browser = await chromium.launch({ channel: "chrome", headless: true });
} catch (error) {
  if (process.env.CI) throw error;
  console.log(`Skipping error boundary browser test: Google Chrome is unavailable (${String(error).split("\n")[0]})`);
}

if (browser) {
  const server = await createServer({
    root: process.cwd(),
    logLevel: "silent",
    clearScreen: false,
    plugins: [harnessPlugin],
    server: { host: "127.0.0.1", port: 0, strictPort: false, hmr: false, watch: null },
    // A private cache keeps the other Vite-backed tests, which run in
    // parallel, from re-optimizing dependencies under this page.
    cacheDir: "node_modules/.vite-error-boundary",
    optimizeDeps: { entries: ["src/components/ErrorBoundary.tsx"], include: ["react-dom/client", "react-dom"] },
  });
  try {
    await server.listen();
    const { port } = server.httpServer!.address() as AddressInfo;
    const page = await browser.newPage();
    await page.goto(`http://127.0.0.1:${port}${HARNESS_PATH}`);
    await page.waitForFunction(() => window.milimHarnessReady, null, { timeout: 120_000 });

    const row = page.locator('[data-testid="message-render-error"]');
    await row.waitFor({ timeout: 10_000 });
    assert(await page.locator("#sibling").innerText() === "sibling row", "a throwing row must not unmount its siblings");
    assert((await row.innerText()).includes("This message could not be displayed."), "the row fallback should replace the throwing row");
    assert((await row.innerText()).includes("chart spec is not an object"), "the row fallback should show the error message");
    assert(!(await row.locator("pre").isVisible()), "raw text should stay collapsed until requested");
    await row.locator("summary").click();
    assert(
      await row.locator("pre").innerText() === "raw **text** <b>not markup</b>",
      "Show raw text should reveal the stored text as plain text",
    );
    assert(await row.locator("pre b").count() === 0, "raw text must never be parsed as markup");

    // Retrying while the row still throws lands back on the fallback.
    await row.getByRole("button", { name: "Try again" }).click();
    await row.waitFor();
    assert(await page.locator(".row-ok").count() === 0, "a row that still throws should stay on its fallback");

    // Retrying once the cause is gone restores the row.
    await page.evaluate(() => { window.milimBoundaryHarness.explode = false; });
    await row.getByRole("button", { name: "Try again" }).click();
    await page.locator(".row-ok").waitFor({ timeout: 5_000 });
    assert(await row.count() === 0, "a successful retry should remove the fallback");

    // A new message object resets the boundary without a click.
    await page.evaluate(() => {
      window.milimBoundaryHarness.explode = true;
      window.milimBoundaryHarness.setMessage("second version");
    });
    await row.waitFor({ timeout: 5_000 });
    await page.evaluate(() => {
      window.milimBoundaryHarness.explode = false;
      window.milimBoundaryHarness.setMessage("third version");
    });
    await page.locator(".row-ok").waitFor({ timeout: 5_000 });
    assert(await page.locator(".row-ok").innerText() === "third version", "an updated message should get a fresh render");

    // A panel failure shows its own notice and can be closed.
    const panel = page.locator('.render-error-overlay [data-testid="panel-render-error"]');
    assert((await panel.innerText()).includes("Agents could not be displayed."), "a throwing panel should show its own fallback");
    assert((await panel.innerText()).includes("panel exploded"), "the panel fallback should show the error message");
    await panel.getByRole("button", { name: "Close" }).click();
    assert(await page.evaluate(() => window.milimBoundaryHarness.closed) === 1, "Close should reach the panel's close handler");
    assert(await page.locator("#sibling").count() === 1, "the rest of the tree should survive both failures");
    console.log("Caught, retried, and reset render errors in Chrome");
  } finally {
    await browser.close();
    await server.close();
  }
}

export {};
