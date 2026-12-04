// Checks in headless Chrome that Markdown never requests a remote image before
// a click and never lets a link navigate the webview. The static-markup tests
// in markdown-rendering.test.tsx see the placeholder, but only a real page can
// show which requests were made.
//
// Uses an installed Google Chrome (preinstalled on GitHub's ubuntu runners).
// Without one, the test is skipped locally and fails on CI.
import { chromium, type Browser } from "playwright-core";
import { createServer, type Plugin } from "vite";
import type { AddressInfo } from "node:net";

function assert(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

const HARNESS_ID = "virtual:milim-markdown-remote-harness";
const RESOLVED_HARNESS_ID = `\0${HARNESS_ID}`;
const HARNESS_PATH = "/__markdown-remote-harness.html";

const harnessModule = `
import { createElement, useState } from "react";
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { Markdown } from "/src/components/Markdown.tsx";

const harness = { opened: [], setContent: null };
window.milimMarkdownHarness = harness;
// Outside the desktop shell, external links open through window.open.
window.open = (url) => { harness.opened.push(String(url)); return null; };

function Page() {
  const [content, setContent] = useState("");
  harness.setContent = (next) => flushSync(() => setContent(next));
  return createElement(Markdown, { content, highlight: false, collapseArtifacts: false });
}

const container = document.createElement("div");
document.body.append(container);
createRoot(container).render(createElement(Page));
window.milimHarnessReady = true;
`;

const harnessPlugin: Plugin = {
  name: "milim-markdown-remote-harness",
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

type Harness = { opened: string[]; setContent: (content: string) => void };
declare const window: { milimMarkdownHarness: Harness; milimHarnessReady?: boolean };

let browser: Browser | undefined;
try {
  browser = await chromium.launch({ channel: "chrome", headless: true });
} catch (error) {
  if (process.env.CI) throw error;
  console.log(`Skipping Markdown remote content browser test: Google Chrome is unavailable (${String(error).split("\n")[0]})`);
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
    cacheDir: "node_modules/.vite-markdown-remote",
    optimizeDeps: { entries: ["src/components/Markdown.tsx"], include: ["react-dom/client", "react-dom"] },
  });
  try {
    await server.listen();
    const { port } = server.httpServer!.address() as AddressInfo;
    const context = await browser.newContext();
    const page = await context.newPage();
    const tinyPng = Buffer.from(
      "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=",
      "base64",
    );
    const requested: string[] = [];
    const serveImage = (route: import("playwright-core").Route) => {
      requested.push(route.request().url());
      return route.fulfill({ status: 200, contentType: "image/png", body: tinyPng });
    };
    await page.route("https://images.invalid/**", serveImage);
    await page.route("**/__local-preview.png", serveImage);
    const harnessUrl = `http://127.0.0.1:${port}${HARNESS_PATH}`;
    await page.goto(harnessUrl);
    await page.waitForFunction(() => window.milimHarnessReady, null, { timeout: 120_000 });
    const setContent = (content: string) => page.evaluate((value) => window.milimMarkdownHarness.setContent(value), content);
    const remoteRequests = () => requested.filter((url) => url.startsWith("https://images.invalid/"));

    const first = "https://images.invalid/a.png?d=secret-context";
    const original = [
      `Summary ![first](${first}) done.`,
      "",
      "[![badge](https://images.invalid/badge.png)](https://images.invalid/landing)",
      "",
      `![preview](http://127.0.0.1:${port}/__local-preview.png)`,
      "",
      "[docs](https://images.invalid/docs) [mail](mailto:test@example.com) [file](docs/readme.md) [js](javascript:alert(1))",
    ].join("\n");
    await setContent(original);
    await page.locator('img[alt="preview"]').waitFor({ timeout: 10_000 });
    await page.waitForTimeout(300);
    assert(requested.some((url) => url.endsWith("/__local-preview.png")), "loopback images should load automatically");
    assert(remoteRequests().length === 0, `no remote image may be requested before a click, saw ${remoteRequests().join(", ")}`);
    const placeholders = page.locator('[data-testid="md-remote-image"]');
    assert(await placeholders.count() === 2, "each remote image should render its own placeholder");

    // One click loads exactly that image.
    await page.getByRole("button", { name: "Load image from images.invalid" }).first().click();
    await page.locator('img[alt="first"]').waitFor({ timeout: 5_000 });
    assert(remoteRequests().length === 1 && remoteRequests()[0] === first, "a click should request only the clicked image");
    assert(await placeholders.count() === 1, "the other remote image should still wait for its own click");

    // A different URL in the same position starts from the placeholder again.
    await setContent("Summary ![first](https://images.invalid/b.png?d=other-context) done.");
    await page.waitForTimeout(300);
    assert(await page.locator('img[alt="first"]').count() === 0, "approving one URL must not load another that takes its place");
    assert(!remoteRequests().some((url) => url.includes("b.png")), "the replaced image must not be requested without a click");

    // The approved URL stays approved for the session, as when a row remounts.
    await setContent(original);
    await page.locator('img[alt="first"]').waitFor({ timeout: 5_000 });
    assert(await placeholders.count() === 1, "an approved image should not ask again");

    // Loading an image that sits inside a link must not follow the link.
    await page.getByRole("button", { name: "Load image from images.invalid" }).click();
    await page.locator('img[alt="badge"]').waitFor({ timeout: 5_000 });
    let opened = await page.evaluate(() => window.milimMarkdownHarness.opened);
    assert(opened.length === 0, `loading a linked image should not open its link, opened ${opened.join(", ")}`);

    // Links never navigate the webview; only HTTP(S) reaches the system browser.
    for (const name of ["mail", "file", "js"]) {
      await page.getByRole("link", { name, exact: true }).click();
    }
    await page.getByRole("link", { name: "docs", exact: true }).click();
    await page.waitForTimeout(200);
    opened = await page.evaluate(() => window.milimMarkdownHarness.opened);
    assert(
      opened.length === 1 && opened[0] === "https://images.invalid/docs",
      `only the HTTP(S) link should open externally, opened ${opened.join(", ")}`,
    );
    assert(page.url() === harnessUrl, `a link click must not navigate the page, now at ${page.url()}`);
    assert(context.pages().length === 1, "a link click must not open a new window");
    console.log("Gated remote images and routed links in Chrome");
  } finally {
    await browser.close();
    await server.close();
  }
}

export {};
