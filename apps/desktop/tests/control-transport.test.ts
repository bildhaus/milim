// Covers the control transport's failure handling: token and base URL lookups
// that fail once, request deadlines, ambiguous command failures, and the run
// poller's wake-ups and epoch changes. `fetch`, the Tauri `invoke`, and the
// event socket are faked; nothing here talks to a real server.
import { deepEqual, equal, ok, rejects } from "node:assert/strict";
import { readFileSync } from "node:fs";
import { mock } from "node:test";
import type { ControlTimelineItemV1, ControlTimelinePageV1 } from "../src/api.js";

const invokeCalls: string[] = [];
const invokeFailures: Record<string, number> = { api_token: 1, api_base_url: 1 };
Object.defineProperty(globalThis, "window", {
  configurable: true,
  value: {
    __TAURI_INTERNALS__: {
      invoke: async (command: string) => {
        invokeCalls.push(command);
        if ((invokeFailures[command] ?? 0) > 0) {
          invokeFailures[command] -= 1;
          throw new Error(`${command} is not ready`);
        }
        if (command === "api_token") return "local-token";
        if (command === "api_base_url") return "http://127.0.0.1:9911";
        return null;
      },
    },
    setTimeout,
    clearTimeout,
    addEventListener() {},
    removeEventListener() {},
    dispatchEvent() {},
  },
});
Object.defineProperty(globalThis, "document", {
  configurable: true,
  value: { visibilityState: "visible", addEventListener() {}, removeEventListener() {} },
});

type FetchCall = { url: string; init: RequestInit; authorization: string | null };
let fetchCalls: FetchCall[] = [];
let fetchHandler: (call: FetchCall) => Promise<Response> | Response = () => Response.json({});
globalThis.fetch = (async (input: string | URL | Request, init: RequestInit = {}) => {
  const call = { url: String(input), init, authorization: new Headers(init.headers).get("Authorization") };
  fetchCalls.push(call);
  return fetchHandler(call);
}) as typeof fetch;

class FakeWebSocket {
  static instances: FakeWebSocket[] = [];
  onmessage: ((message: { data: unknown }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  constructor(readonly url: URL) {
    FakeWebSocket.instances.push(this);
  }
  close() {
    queueMicrotask(() => this.onclose?.());
  }
  deliver(event: Record<string, unknown>) {
    this.onmessage?.({ data: JSON.stringify(event) });
  }
}
Object.defineProperty(globalThis, "WebSocket", { configurable: true, value: FakeWebSocket });

const {
  ControlRequestError,
  ControlRequestTimeoutError,
  getControlBootstrap,
  isAmbiguousControlFailure,
  sendControlCommand,
  sendControlCommandWithRetry,
} = await import("../src/api.js");
const { pollControlRun } = await import("../src/lib/canonicalControl.js");
const { backgroundThreadNoticeMessage, threadNoticeRoute, unconfirmedSendMessage } = await import("../src/lib/threadNotices.js");

async function until(condition: () => boolean, label: string, timeoutMs = 1_000): Promise<number> {
  const started = performance.now();
  while (!condition()) {
    if (performance.now() - started > timeoutMs) throw new Error(`timed out waiting for ${label}`);
    await new Promise((resolve) => setImmediate(resolve));
  }
  return performance.now() - started;
}

// --- A failed token or base URL lookup is retried, not cached for the page lifetime.
{
  fetchCalls = [];
  fetchHandler = () => Response.json({ threads: [] });
  await getControlBootstrap();
  equal(fetchCalls[0].authorization, null, "the request made while the token lookup failed has no token");
  ok(fetchCalls[0].url.startsWith("http://127.0.0.1:7377/"), "a failed base URL lookup falls back to the default for that request");

  await getControlBootstrap();
  equal(fetchCalls[1].authorization, "Bearer local-token", "the next request should retry the token lookup");
  ok(fetchCalls[1].url.startsWith("http://127.0.0.1:9911/"), "the next request should retry the base URL lookup");

  await getControlBootstrap();
  equal(fetchCalls[2].authorization, "Bearer local-token", "a successful token lookup is reused");
  equal(invokeCalls.filter((command) => command === "api_token").length, 2, "a successful token lookup should be cached");
  equal(invokeCalls.filter((command) => command === "api_base_url").length, 2, "a successful base URL lookup should be cached");
}

// --- Ambiguous command failures retry once with the same command_id; definite ones do not.
const command = { command_id: "desktop-test-1", kind: "turn.send" as const, thread_id: "thread-1", payload: { text: "hi" } };
const accepted = { command_id: command.command_id, status: "accepted", run_id: "run-1", data: {} };
const sentCommandIds = () => fetchCalls.map((call) => (JSON.parse(String(call.init.body)) as { command_id: string }).command_id);
{
  fetchCalls = [];
  fetchHandler = () => Response.json({ error: { message: "revision conflict" } }, { status: 409 });
  const rejection = await sendControlCommandWithRetry(command).then(() => null, (error: unknown) => error);
  ok(rejection instanceof ControlRequestError, "an HTTP rejection should be a typed error");
  equal((rejection as InstanceType<typeof ControlRequestError>).status, 409);
  equal((rejection as Error).message, "revision conflict", "the server's message should be preserved");
  equal(isAmbiguousControlFailure(rejection), false, "a 4xx is a definite rejection");
  equal(fetchCalls.length, 1, "a definite rejection must not be retried");

  let attempts = 0;
  fetchCalls = [];
  fetchHandler = () => {
    attempts += 1;
    if (attempts === 1) throw new TypeError("Failed to fetch");
    return Response.json(accepted);
  };
  deepEqual(await sendControlCommandWithRetry(command), accepted, "a network failure should be retried");
  deepEqual(sentCommandIds(), ["desktop-test-1", "desktop-test-1"], "the retry must reuse the command_id");

  attempts = 0;
  fetchCalls = [];
  fetchHandler = () => {
    attempts += 1;
    return attempts === 1 ? new Response("upstream restarting", { status: 503 }) : Response.json(accepted);
  };
  deepEqual(await sendControlCommandWithRetry(command), accepted, "a 5xx should be retried");
  equal(fetchCalls.length, 2);

  attempts = 0;
  fetchCalls = [];
  fetchHandler = () => {
    attempts += 1;
    return attempts === 1 ? new Response("{\"command_id\":", { status: 200 }) : Response.json(accepted);
  };
  deepEqual(await sendControlCommandWithRetry(command), accepted, "an unreadable success body should be retried");

  fetchCalls = [];
  fetchHandler = () => {
    throw new TypeError("Failed to fetch");
  };
  const unconfirmed = await sendControlCommandWithRetry(command).then(() => null, (error: unknown) => error);
  equal(isAmbiguousControlFailure(unconfirmed), true, "two network failures leave the outcome unknown");
  equal(fetchCalls.length, 2, "an ambiguous failure is retried exactly once");

  fetchCalls = [];
  fetchHandler = () => Response.json(accepted);
  const oversized = { ...command, payload: { text: "x".repeat(31 * 1024 * 1024) } };
  const tooLarge = await sendControlCommandWithRetry(oversized).then(() => null, (error: unknown) => error);
  equal(isAmbiguousControlFailure(tooLarge), false, "a request that was never sent is a definite failure");
  equal(fetchCalls.length, 0, "an oversized request should not reach the network");

  equal(isAmbiguousControlFailure(new ControlRequestError("boom", 500)), true);
  equal(isAmbiguousControlFailure(new ControlRequestError("no", 422)), false);
  equal(isAmbiguousControlFailure(new ControlRequestTimeoutError()), true);
  equal(isAmbiguousControlFailure(new Error("Control command rejected.")), false, "an explicit result is a definite answer");
}

// --- Control requests have a deadline that covers the headers and the body.
{
  const abortable = (call: FetchCall) => new Promise<never>((_, reject) => {
    call.init.signal?.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError")));
  });
  mock.timers.enable({ apis: ["setTimeout"] });
  try {
    fetchCalls = [];
    fetchHandler = abortable;
    let settled: unknown = "pending";
    const stalled = sendControlCommand(command).then(() => "resolved", (error: unknown) => error);
    void stalled.then((value) => { settled = value; });
    await until(() => fetchCalls.length === 1, "the stalled request to start");
    ok(fetchCalls[0].init.signal, "control requests should carry an abort signal");
    mock.timers.tick(29_999);
    await new Promise((resolve) => setImmediate(resolve));
    equal(settled, "pending", "a control request should be allowed its full deadline");
    mock.timers.tick(1);
    const timeout = await stalled;
    ok(timeout instanceof ControlRequestTimeoutError, "a stalled control request should fail with a timeout");
    equal(isAmbiguousControlFailure(timeout), true, "a timed-out command may still have been applied");

    fetchCalls = [];
    fetchHandler = (call) => new Response(new ReadableStream({
      start(controller) {
        controller.enqueue(new TextEncoder().encode("{\"threads\":"));
        call.init.signal?.addEventListener("abort", () => controller.error(new DOMException("aborted", "AbortError")));
      },
    }));
    const stalledBody = getControlBootstrap().then(() => "resolved", (error: unknown) => error);
    await until(() => fetchCalls.length === 1, "the stalled body request to start");
    await new Promise((resolve) => setImmediate(resolve));
    mock.timers.tick(30_000);
    ok(await stalledBody instanceof ControlRequestTimeoutError, "a response whose body stalls should time out too");

    fetchCalls = [];
    fetchHandler = () => Response.json({ threads: [] });
    deepEqual(await getControlBootstrap(), { threads: [] }, "a prompt response is unaffected by the deadline");
    mock.timers.tick(60_000);
  } finally {
    mock.timers.reset();
  }
}

// --- pollControlRun: an event that lands during a fetch must not be lost.
const timelineItem = (epoch: string, seq: number, type: string, data: Record<string, unknown>): ControlTimelineItemV1 => ({
  id: `${epoch}-${seq}`,
  thread_id: "thread-1",
  epoch,
  seq,
  run_id: "run-1",
  type,
  data,
  created_at_ms: seq,
});
const timelinePage = (epoch: string, items: ControlTimelineItemV1[]): ControlTimelinePageV1 => ({
  thread_id: "thread-1",
  epoch,
  first_seq: items[0]?.seq ?? null,
  last_seq: items[items.length - 1]?.seq ?? null,
  has_older: false,
  has_newer: false,
  before_seq: null,
  after_seq: null,
  items,
});
const threadEvent = { event_id: "event-1", host_id: "host", thread_id: "thread-1", type: "timeline.appended", data: {} };

function controlServer() {
  const timelineRequests: Array<{ url: URL; respond: (page: ControlTimelinePageV1) => void }> = [];
  FakeWebSocket.instances = [];
  fetchCalls = [];
  fetchHandler = (call) => {
    const url = new URL(call.url);
    if (url.pathname.endsWith("/socket-ticket")) return Response.json({ ticket: "ticket-1" });
    return new Promise<Response>((resolve) => {
      timelineRequests.push({ url, respond: (page) => resolve(Response.json(page)) });
    });
  };
  return timelineRequests;
}

{
  const timelineRequests = controlServer();
  const controller = new AbortController();
  const run = pollControlRun("thread-1", "run-1", controller.signal, () => {});
  await until(() => timelineRequests.length === 1 && FakeWebSocket.instances.length === 1, "the first fetch and the socket");
  equal(timelineRequests[0].url.searchParams.get("tail"), "500", "the first fetch should read the timeline tail");

  // The terminal status is written while this fetch is in flight, so its
  // response does not include it and its event finds no waiter.
  FakeWebSocket.instances[0].deliver(threadEvent);
  timelineRequests[0].respond(timelinePage("epoch-1", [timelineItem("epoch-1", 1, "run_status", { status: "running" })]));
  const waited = await until(() => timelineRequests.length === 2, "the follow-up fetch after a wake during the fetch", 400);
  ok(waited < 400, `an event during a fetch should trigger the next fetch at once, waited ${waited.toFixed(0)} ms`);
  equal(timelineRequests[1].url.searchParams.get("after_seq"), "1", "the follow-up fetch should continue from the cursor");
  timelineRequests[1].respond(timelinePage("epoch-1", [timelineItem("epoch-1", 2, "run_status", { status: "completed" })]));
  deepEqual(await run, { status: "completed" });
  controller.abort();
}

{
  // Without an event during the fetch, the poller still waits for its timer.
  const timelineRequests = controlServer();
  const controller = new AbortController();
  const run = pollControlRun("thread-1", "run-1", controller.signal, () => {});
  await until(() => timelineRequests.length === 1 && FakeWebSocket.instances.length === 1, "the first fetch and the socket");
  timelineRequests[0].respond(timelinePage("epoch-1", [timelineItem("epoch-1", 1, "run_status", { status: "running" })]));
  await new Promise((resolve) => setTimeout(resolve, 150));
  equal(timelineRequests.length, 1, "a quiet run should not refetch before its timer or an event");

  // An event during the wait wakes it, as before.
  FakeWebSocket.instances[0].deliver(threadEvent);
  await until(() => timelineRequests.length === 2, "the fetch after a wake during the wait", 400);

  // --- An epoch change restarts from the new epoch's tail.
  timelineRequests[1].respond(timelinePage("epoch-1", [timelineItem("epoch-1", 2, "assistant_delta", { text: "old" })]));
  await new Promise((resolve) => setImmediate(resolve));
  FakeWebSocket.instances[0].deliver(threadEvent);
  await until(() => timelineRequests.length === 3, "the fetch that observes the new epoch", 400);
  equal(timelineRequests[2].url.searchParams.get("after_seq"), "2");
  timelineRequests[2].respond(timelinePage("epoch-2", [timelineItem("epoch-2", 3, "assistant_delta", { text: "partial" })]));
  await until(() => timelineRequests.length === 4, "the tail refetch after an epoch change", 400);
  equal(timelineRequests[3].url.searchParams.get("tail"), "500", "a new epoch should restart from the tail, not the old cursor");
  equal(timelineRequests[3].url.searchParams.get("after_seq"), null, "the old epoch's cursor must be dropped");
  controller.abort();
  timelineRequests[3].respond(timelinePage("epoch-2", []));
  deepEqual(await run, { status: "aborted" });
}

{
  const timelineRequests = controlServer();
  const controller = new AbortController();
  const seen: string[][] = [];
  const run = pollControlRun("thread-1", "run-1", controller.signal, (items) => {
    seen.push(items.map((item) => `${item.epoch}:${item.seq}`));
  });
  await until(() => timelineRequests.length === 1 && FakeWebSocket.instances.length === 1, "the first fetch and the socket");
  FakeWebSocket.instances[0].deliver(threadEvent);
  timelineRequests[0].respond(timelinePage("epoch-1", [
    timelineItem("epoch-1", 7, "run_status", { status: "running" }),
    timelineItem("epoch-1", 8, "assistant_delta", { text: "old" }),
  ]));
  await until(() => timelineRequests.length === 2, "the second fetch");
  FakeWebSocket.instances[0].deliver(threadEvent);
  timelineRequests[1].respond(timelinePage("epoch-2", [timelineItem("epoch-2", 9, "assistant_delta", { text: "skipped ahead" })]));
  await until(() => timelineRequests.length === 3, "the tail refetch");
  timelineRequests[2].respond(timelinePage("epoch-2", [
    timelineItem("epoch-2", 1, "message", { role: "user" }),
    timelineItem("epoch-2", 2, "run_status", { status: "failed", error: { message: "history was replaced" } }),
  ]));
  deepEqual(await run, { status: "failed", error: "history was replaced", providerError: undefined });
  deepEqual(seen, [["epoch-1:7", "epoch-1:8"], ["epoch-2:1", "epoch-2:2"]], "items from the old epoch should never be projected with the new one");
  controller.abort();
}

// --- Turn notices follow the thread that raised them.
equal(threadNoticeRoute("thread-a", "thread-a", "error"), "chat");
equal(threadNoticeRoute("thread-a", "thread-a", "info"), "chat");
equal(threadNoticeRoute("thread-b", "thread-a", "error"), "app", "an error for a background thread goes to the app notices");
equal(threadNoticeRoute("thread-b", "thread-a", "warning"), "app");
equal(threadNoticeRoute("thread-b", "thread-a", "info"), "drop", "a queued notice must not appear on another thread");
equal(backgroundThreadNoticeMessage("  Release notes ", "Run failed."), "Release notes: Run failed.");
equal(backgroundThreadNoticeMessage("  ", "Run failed."), "Run failed.");
equal(backgroundThreadNoticeMessage(undefined, "Run failed."), "Run failed.");
equal(
  unconfirmedSendMessage("Failed to fetch."),
  "milim could not confirm that the message was delivered (Failed to fetch). It stays in this chat. If no reply starts, send it again.",
);
equal(
  unconfirmedSendMessage("  "),
  "milim could not confirm that the message was delivered. It stays in this chat. If no reply starts, send it again.",
);

// --- The canonical turn must use these seams.
const chatView = readFileSync(new URL("../../src/components/ChatView.tsx", import.meta.url), "utf8");
const turnStart = chatView.indexOf("async function runCanonicalControlTurn(");
const turn = chatView.slice(turnStart, chatView.indexOf("async function runTurn(", turnStart));
ok(turnStart > 0 && turn.length > 0, "the canonical turn function should exist");
ok(
  /await sendControlCommandWithRetry\(\{\s*command_id: createControlCommandId\(\),[\s\S]*?"turn\.send"/.test(turn),
  "turn.send should retry an ambiguous failure with the same command_id",
);
ok(
  /if \(!accepted && !sendUnconfirmed && options\.canonicalAction !== "regenerate"\) \{\s*setMessages\(sessionId, baseMessages/.test(turn),
  "the optimistic user message should be rolled back only after a definite rejection",
);
equal((turn.match(/setChatNotice\(/g) ?? []).length, 1, "only the run-failure notice, which checks the active thread itself, may call setChatNotice directly");
ok(/if \(useSessions\.getState\(\)\.activeId === sessionId\) \{\s*setChatNotice\(errorNotice\(/.test(turn), "the run-failure notice should stay bound to its thread");
ok((turn.match(/notifyThread\(sessionId,/g) ?? []).length >= 3, "send, queue, and failure notices should be bound to the originating thread");
