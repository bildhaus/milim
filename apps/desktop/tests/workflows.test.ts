import assert from "node:assert/strict";
import type { ChatMessage } from "../src/api.js";
import { SLASH_COMMANDS } from "../src/lib/slashCommands.js";
import { extractWorkflowSteps, parseWorkflows, resolveWorkflow, runWorkflow, workflowInputs } from "../src/lib/workflows.js";

assert.equal(SLASH_COMMANDS.find((c) => c.id === "workflow")?.palette, "run");

const user: ChatMessage = { role: "user", content: "Analyze {{file}}", runId: "r" };
const reply: ChatMessage = { role: "assistant", content: "Done", runId: "r", streamTerminalOutcome: "completed" };
const decision: ChatMessage = { ...reply, userDecision: {
  id: "q", kind: "ask_user", questions: [], fallback_text: "Which file?", status: "pending",
} };
const stored: ChatMessage = {
  role: "assistant", content: "Done", runId: "s", metrics: { model: "local", startedAt: 1, endedAt: 2 },
};
const steps = extractWorkflowSteps([
  user, reply, user, { ...reply, streamTerminalOutcome: "interrupted" },
  { ...user, steering: true }, reply, user, decision, user, stored,
  { ...user, content: "Test {{file}} with {{ mode }}", runId: "s" }, stored, user,
]);
assert.deepEqual(steps, ["Analyze {{file}}", "Test {{file}} with {{ mode }}"]);
const template = { id: "id", name: "Test", steps };
assert.deepEqual(parseWorkflows(JSON.stringify([template])), [template]);
assert.throws(() => parseWorkflows('[{"steps":[123]}]'));
assert.deepEqual(parseWorkflows(null), []);

assert.deepEqual(workflowInputs(steps), ["file", "mode"]);
const values = new Map([["file", "$&{{mode}}"], ["mode", "  "]]);
assert.equal(resolveWorkflow(steps, values), null);
values.set("mode", "strict");
assert.deepEqual(resolveWorkflow(steps, values), ["Analyze $&{{mode}}", "Test $&{{mode}} with strict"]);
assert.equal(resolveWorkflow([""], values), null);
assert.equal(resolveWorkflow(["{{__proto__}}"], values), null);

const prompts = ["one", "two"];
const sent: string[] = [];
assert.equal(await runWorkflow(prompts, () => true, async (prompt) => {
  sent.push(prompt);
  return { status: "done", messages: [reply] };
}), null);
assert.deepEqual(sent, prompts);
for (const result of [
  { status: "done", messages: [decision] },
  { status: "done", messages: [] },
  { status: "aborted", messages: [reply] },
  { status: "skipped", messages: [reply] },
  { status: "error", messages: [reply] },
] as const) {
  sent.length = 0;
  assert.ok(await runWorkflow(prompts, () => true, async (prompt) => {
    sent.push(prompt);
    return { ...result, messages: [...result.messages] };
  }));
  assert.deepEqual(sent, ["one"]);
}
sent.length = 0;
assert.ok(await runWorkflow(prompts, () => !sent.length, async (prompt) => {
  sent.push(prompt);
  return { status: "done", messages: [reply] };
}));
assert.deepEqual(sent, ["one"]);
