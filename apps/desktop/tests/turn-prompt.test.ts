import { strict as assert } from "node:assert";
import { managedPreviewRuntimeForTurn } from "../src/lib/managedPreviewRuntime.js";
import { folderLabel } from "../src/lib/projectColors.js";
import { looksLikeMcpToolRequest, looksLikeMemoryWriteRequest, looksLikeScheduleRequest } from "../src/lib/turnPrompt.js";

assert.equal(folderLabel("C:\\Users\\USER\\Documents\\DEV\\milim"), "milim");

const managedRuntime = managedPreviewRuntimeForTurn({
  kind: "app",
  status: "running",
  url: "http://127.0.0.1:5173/dashboard",
  active: true,
  ready: true,
});
assert.deepEqual(managedRuntime, {
  kind: "app",
  status: "running",
  active: true,
  ready: true,
  url: "http://127.0.0.1:5173/dashboard",
});

assert.equal(managedPreviewRuntimeForTurn({
  kind: "app",
  status: "stopped",
  url: "http://127.0.0.1:5173",
  active: false,
  ready: false,
}), null, "stopped runtimes must not leak stale awareness into later turns");
assert.deepEqual(managedPreviewRuntimeForTurn({
  kind: "app",
  status: "starting",
  active: true,
  ready: false,
}), {
  kind: "app",
  status: "starting",
  active: true,
  ready: false,
}, "active but unhealthy runtimes should still be visible to the agent without tools");

assert.equal(looksLikeMemoryWriteRequest("remember that I prefer tabs"), true);
assert.equal(looksLikeMemoryWriteRequest("don't remember this"), false);
assert.equal(looksLikeMcpToolRequest("use the MCP server"), true);
assert.equal(looksLikeMcpToolRequest("hello"), false);
assert.equal(looksLikeScheduleRequest("run this every 5 minutes"), true);
assert.equal(looksLikeScheduleRequest("what is a cron job"), false);
