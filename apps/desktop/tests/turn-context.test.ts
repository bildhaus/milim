import { strict as assert } from "node:assert";
import type {
  AgentToolContext,
  ChatMessage,
  ModelInfo,
  ReasoningEffort,
} from "../src/api.js";
import { checkpointMessage } from "../src/lib/contextCompaction.js";
import {
  accountRuntimeSelectionError,
  appendUserTurn,
  editResendConversation,
  regenerateTurnConversation,
  resolveTurnModel,
  resolveTurnSetup,
} from "../src/lib/turnContext.js";

const tinyModel: ModelInfo = {
  id: "tiny",
  owned_by: "Test",
  context_length: 1200,
};
const effort: ReasoningEffort = "medium";
const toolContext: AgentToolContext = {
  workspace: "C:\\work",
  privacy_mode: "block",
};

function user(content: string): ChatMessage {
  return { role: "user", content };
}

function assistant(content: string): ChatMessage {
  return { role: "assistant", content };
}

const attachment = [
  { id: "a1", name: "note.txt", mime: "text/plain", size: 4, content: "test" },
];
const priorAssistant = assistant("old");
const appended = appendUserTurn([priorAssistant], "new", attachment);
assert.equal(appended[0], priorAssistant);
assert.equal(typeof appended[1].id, "string");
assert.ok(appended[1].id?.trim());
assert.deepEqual(appended[1], {
  id: appended[1].id,
  role: "user",
  content: "new",
  attachments: attachment,
});
const retryWithTrailingAssistants = [
  user("u1"),
  assistant("a1"),
  assistant("a2"),
];
assert.deepEqual(regenerateTurnConversation(retryWithTrailingAssistants), [
  retryWithTrailingAssistants[0],
]);
const retryFromLatestUser = [user("u1"), assistant("a1"), user("u2")];
assert.deepEqual(
  regenerateTurnConversation(retryFromLatestUser),
  retryFromLatestUser,
);
assert.equal(
  regenerateTurnConversation([
    user("u1"),
    checkpointMessage("saved context", { auto: true, sourceTokens: 10 }),
  ]),
  null,
);
assert.equal(regenerateTurnConversation([assistant("orphan")]), null);
const edited = editResendConversation(
  [
    { role: "user", content: "old", attachments: attachment },
    assistant("drop"),
  ],
  0,
  " new ",
);
assert.deepEqual(edited, [
  {
    id: edited?.[0].id,
    role: "user",
    content: "new",
    attachments: attachment,
  },
]);
assert.equal(editResendConversation([user("old")], 0, "   "), null);
assert.equal(editResendConversation([user("old")], 2, "new"), null);

let requiredModelCalls = 0;
const requireModel = () => {
  requiredModelCalls += 1;
  return "required-model";
};
assert.deepEqual(
  resolveTurnModel({
    selectedModel: "selected-model",
    session: { worker: { model: "worker-model" } },
    activeAgent: { model: "agent-model" },
    settings: { model: "settings-model" },
    requireModel,
  }),
  { ok: true, model: "selected-model" },
);
assert.deepEqual(
  resolveTurnModel({
    session: { worker: { model: " worker-model " } },
    activeAgent: { model: "agent-model" },
    settings: { model: "settings-model" },
    requireModel,
  }),
  { ok: true, model: "worker-model" },
);
assert.deepEqual(
  resolveTurnModel({
    session: null,
    activeAgent: { model: " agent-model " },
    settings: { model: "settings-model" },
    requireModel,
  }),
  { ok: true, model: "settings-model" },
);
assert.deepEqual(
  resolveTurnModel({
    session: null,
    activeAgent: null,
    settings: { model: " settings-model " },
    requireModel,
  }),
  { ok: true, model: "settings-model" },
);
assert.deepEqual(
  resolveTurnModel({
    selectedModel: "",
    session: null,
    activeAgent: null,
    settings: { model: "" },
    requireModel,
  }),
  { ok: true, model: "required-model" },
);
assert.equal(requiredModelCalls, 1);
assert.deepEqual(
  resolveTurnModel({
    session: null,
    activeAgent: null,
    settings: { model: "" },
    requireModel: () => "",
  }),
  { ok: false, error: "No model selected." },
);

const setupSettings = {
  model: "thread-model",
  instructions: "Use tests.",
  folder: "C:\\work",
  sandbox: false,
  computerUse: false,
  memory: true,
  privacy: "block" as const,
  activeAgentId: "agent-1",
  toolApproval: "guarded" as const,
  delegationPolicy: "ask" as const,
  workerModel: "",
  planMode: false,
};
const setup = resolveTurnSetup({
  sessionId: "s1",
  sessions: [{ id: "s1", title: "Thread title", worker: null }],
  settings: setupSettings,
  agents: [{ id: "agent-1", model: "agent-model" }],
  activeTitle: "Active title",
  requireModel,
  codexRuntimeModel: () => null,
  claudeRuntimeModel: () => null,
  isCodexModel: () => false,
  isClaudeModel: () => false,
});
assert.equal(setup.ok, true);
if (setup.ok) {
  assert.equal(setup.model, "thread-model");
  assert.equal(setup.title, "Thread title");
  assert.equal(setup.settings, setupSettings);
  assert.equal(setup.activeAgent?.id, "agent-1");
}
assert.deepEqual(
  resolveTurnSetup({
    sessionId: "missing",
    selectedModel: "codex:",
    sessions: [],
    settings: { ...setupSettings, activeAgentId: null, model: "" },
    agents: [],
    activeTitle: "Active title",
    requireModel: () => "fallback",
    codexRuntimeModel: () => null,
    claudeRuntimeModel: () => null,
    isCodexModel: (model) => model.startsWith("codex:"),
    isClaudeModel: () => false,
  }),
  { ok: false, error: "Choose a concrete Codex model." },
);

assert.equal(
  accountRuntimeSelectionError({
    model: "codex:",
    codexModel: null,
    claudeModel: null,
    isCodexModel: (model) => model.startsWith("codex:"),
    isClaudeModel: () => false,
  }),
  "Choose a concrete Codex model.",
);
assert.equal(
  accountRuntimeSelectionError({
    model: "claude:",
    codexModel: null,
    claudeModel: null,
    isCodexModel: () => false,
    isClaudeModel: (model) => model.startsWith("claude:"),
  }),
  "Choose a concrete Claude CLI model.",
);
assert.equal(
  accountRuntimeSelectionError({
    model: "codex:gpt-5",
    codexModel: "gpt-5",
    claudeModel: null,
    isCodexModel: (model) => model.startsWith("codex:"),
    isClaudeModel: () => false,
  }),
  null,
);
assert.equal(
  accountRuntimeSelectionError({
    model: "codex:gpt-5",
    codexModel: "gpt-5",
    claudeModel: null,
    isCodexModel: (model) => model.startsWith("codex:"),
    isClaudeModel: () => false,
    accountRuntimeEnabled: {
      codex: false,
      claude: true,
      opencode: true,
      pi: true,
    },
  }),
  "Codex is disabled in Providers.",
);
