import { strict as assert } from "node:assert";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const api = readFileSync(join(root, "src", "api.ts"), "utf8");
const chatView = readFileSync(
  join(root, "src", "components", "ChatView.tsx"),
  "utf8",
);
const chatMessageRow = readFileSync(
  join(root, "src", "components", "ChatMessageRow.tsx"),
  "utf8",
);

assert.match(
  chatMessageRow,
  /m\.steering[\s\S]*m\.steeringPending \? "pending-steer-message" : "applied-steer"[\s\S]*m\.steeringPending \? "Steer · Pending" : "Steer"/,
  "pending and applied steering input must remain visibly distinguished in the transcript",
);

function section(source, start, end) {
  const startIndex = source.indexOf(start);
  const endIndex = source.indexOf(end, startIndex + start.length);
  assert.notEqual(startIndex, -1, `missing contract start: ${start}`);
  assert.notEqual(endIndex, -1, `missing contract end: ${end}`);
  return source.slice(startIndex, endIndex);
}

const completion = section(
  api,
  "export async function completeChatWithMetrics(",
  "export async function requestComposerCompletion(",
);
assert.match(completion, /options\.toolContext\?\.workspace/);
assert.match(completion, /options\.toolContext\?\.privacy_mode/);

const aiTitle = section(
  chatView,
  "async function maybeGenerateAiThreadTitle(",
  "async function createCompactionCheckpoint(",
);
assert.match(aiTitle, /const titleSettings = store\.getSettings\(sessionId\)/);
assert.match(aiTitle, /workspace: titleSettings\.folder\.trim\(\) \|\| null/);
assert.match(aiTitle, /privacy_mode: titleSettings\.privacy/);
assert.match(aiTitle, /toolContext: titleToolContext/);

const compaction = section(
  chatView,
  "async function createCompactionCheckpoint(",
  "async function compactThreadManually(",
);
assert.match(compaction, /toolContext: AgentToolContext/);
assert.match(compaction, /toolContext: options\.toolContext/);
assert.ok(
  (compaction.match(/milim_context: utilityAccountRuntimeMilimContext/g) ?? [])
    .length >= 1 && /summary = await summarizeWithHarness\(/.test(compaction),
  "every account-runtime compaction must share the call that carries the captured run context",
);

const runTurn = section(chatView, "async function runTurn(", "function send()");
assert.match(
  runTurn,
  /return runCanonicalControlTurn\(/,
  "every turn must run in Rust; the window has no runner of its own",
);
assert.doesNotMatch(chatView, /stream(?:Chat|AgentRun|HarnessRun)\(/);

const canonicalModelWrite = section(
  chatView,
  "function writeCanonicalThreadModel(",
  "function requireChatModel()",
);
assert.match(canonicalModelWrite, /kind: "thread\.set_model"/);
assert.match(canonicalModelWrite, /reasoning_effort: reasoningEffort/);

const canonicalTurn = section(
  chatView,
  "async function runCanonicalControlTurn(",
  "async function runTurn(",
);
const settle = section(
  chatView,
  "async function settleCanonicalThread(",
  "/** Hand the thread's saved goal to Rust",
);
const modelWriteIndex = settle.indexOf(
  "await writeCanonicalThreadModel(sessionId, selectedModel)",
);
const canonicalFlushIndex = settle.indexOf("await flushDeferredUserStateWrites()");
const settleIndex = canonicalTurn.indexOf("await settleCanonicalThread(");
const canonicalClaimIndex = canonicalTurn.indexOf("claimTurnGeneration({");
assert.ok(
  modelWriteIndex >= 0 &&
    modelWriteIndex < canonicalFlushIndex &&
    settleIndex >= 0 &&
    settleIndex < canonicalClaimIndex,
  "canonical sends must commit the selected model and persisted task state before generation",
);

for (const [name, body] of [
  [
    "normal send",
    section(chatView, "function send()", "function sendArtifactFixPrompt("),
  ],
  [
    "Plan execution",
    section(chatView, "function executePlan(", "function answerUserDecision("),
  ],
  [
    "decision answer",
    section(chatView, "function answerUserDecision(", "/** Re-run the last user turn"),
  ],
  [
    "regenerate",
    section(chatView, "function regenerate()", "/** Replace the user message"),
  ],
  [
    "edit and resend",
    section(chatView, "function editResend(", "async function stopSessionRun("),
  ],
]) {
  assert.match(
    body,
    /runTurnAndDrain\(/,
    `${name} must use the shared pre-claim persistence path`,
  );
}
assert.match(
  section(chatView, "async function runGoalInRust(", "function approveToolApproval("),
  /await settleCanonicalThread\([\s\S]*await startGoalInRust\(/,
  "Rust must see the thread's saved model and settings before it runs a goal",
);

const workerResume = section(
  chatView,
  "async function maybeResumeAfterWorkerRun(",
  "function retryWorkerRunReconciliation(",
);
assert.match(workerResume, /appendWorkerRunSynthesisOnce/);
assert.match(workerResume, /if \(!nextMessages\)/);
assert.match(
  workerResume,
  /canonicalAction: "join_worker_run"/,
  "Rust must join finished Worker results so a reload cannot lose the turn",
);

assert.match(
  chatView,
  /canSteer=\{Boolean\(canonicalActiveRun\?\.steering\)\}/,
  "steering availability must render from reactive canonical run state",
);
assert.match(
  chatView,
  /data-testid="pending-steer"/,
  "accepted steering must remain visible until the canonical inbox claims it",
);

const canonicalQueueActivation = section(
  chatView,
  "async function activateCanonicalQueuedMessage(",
  "function activateQueuedMessage(",
);
assert.match(canonicalQueueActivation, /kind: "turn\.queue_resume"/);
assert.match(canonicalQueueActivation, /interrupt_active: interrupting/);
assert.doesNotMatch(canonicalQueueActivation, /stopSessionRun|getControlBootstrap|setTimeout/);
