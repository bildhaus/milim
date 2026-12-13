import assert from "node:assert/strict";
import type { AccountProfileList, ModelInfo, ProviderInfo, RunInspectionV1 } from "../src/api.js";
import { chooseAutoRoute, type AutoRouteInput } from "../src/lib/autoRoute.js";
import { readRoutingHistory, recordRoutingOutcome, routingEvidence, routingModelId, routingRequest, routingTask } from "../src/lib/routingHistory.js";
import { readUserStateKey, writeUserStateKey } from "../src/persistence/userStateStorage.js";

const cloud: ProviderInfo = {
  id: "cloud", kind: "openai_compatible", name: "Cloud", enabled: true, has_key: true,
  base_url: "https://cloud.example/v1", models: ["mini", "large", "other"],
};
const local: ProviderInfo = {
  ...cloud, id: "local", name: "Local", has_key: false,
  base_url: "http://127.0.0.1:11434/v1", models: ["small", "local-reason"],
};
const reasoning: ModelInfo["reasoning"] = { supported_efforts: ["high"] };
const models: ModelInfo[] = [
  { id: "mini", owned_by: "Cloud", provider_id: "cloud" },
  { id: "large", owned_by: "Cloud", provider_id: "cloud", reasoning },
  { id: "other", owned_by: "Cloud", provider_id: "cloud", reasoning },
  { id: "small", owned_by: "Local", provider_id: "local" },
  { id: "local-reason", owned_by: "Local", provider_id: "local", reasoning },
  { id: "codex:deep", owned_by: "Codex", reasoning, capabilities: { imageInput: true } },
  { id: "claude:haiku", owned_by: "Claude" },
  { id: "pi:ollama/model", owned_by: "Pi" },
  { id: "pi:openai/model", owned_by: "Pi", reasoning },
];
const input: AutoRouteInput = {
  current: "mini", favorites: ["codex:deep"], models, providers: [cloud, local],
  draft: "Investigate the race condition", enabled: { claude: true, codex: true, opencode: true, pi: true },
  needsTools: true, hasImage: false, messages: [], tokens: 100, privacy: "off",
};
const list: AccountProfileList = {
  runtime: "codex", auto_selection: "second",
  profiles: [
    { id: "default", runtime: "codex", label: "Default", is_default: true, enabled: true, priority: 0, cooled_until_ms: 200 },
    { id: "second", runtime: "codex", label: "Second", is_default: false, enabled: true, priority: 1, short_window_percent: 30 },
  ],
};
const route = (options: Partial<AutoRouteInput> = {}, lists: AccountProfileList[] = []) =>
  chooseAutoRoute({ ...input, ...options }, lists, 100);
assert.equal(route()?.target.id, "codex:deep");
assert.equal(route({ draft: "Explain this" })?.target.id, "mini");
assert.equal(route({ favorites: [] })?.target.id, "mini");
assert.equal(route({ current: "missing" }), null);
assert.equal(route({ enabled: { ...input.enabled, codex: false } })?.target.id, "mini");
assert.equal(route({ current: "small", favorites: ["codex:deep", "large"] })?.target.id, "small");
assert.equal(route({ current: "small", favorites: ["large", "local-reason"] })?.target.id, "local-reason");
assert.equal(route({ current: "pi:ollama/model", favorites: ["pi:openai/model"] })?.target.id, "pi:ollama/model");
assert.equal(route({ privacy: "redact" })?.target.id, "mini");
assert.equal(route({ privacy: "block", favorites: ["codex:deep", "local-reason"] })?.target.id, "local-reason");
assert.equal(route({ hasImage: true })?.target.id, "codex:deep");
assert.equal(route({ hasImage: true, favorites: [] }), null);
assert.equal(route({ tokens: 5_000_000 }), null);
assert.equal(route({ favorites: [], providers: [{ ...cloud, error: "Down" }] }), null);
assert.equal(route({ models: models.map((model) => ({ ...model, capabilities: { toolUse: false } })) }), null);
assert.equal(route({ models: models.map((model) => ({ ...model, capabilities: { imageOutput: true } })) }), null);
assert.equal(route({}, [list])?.target.id, "mini", "pinned default is in cooldown");
assert.equal(route({ accounts: { codex: "auto" } }, [list])?.target.id, "codex:deep");
assert.match(route({ accounts: { codex: "second" } }, [list])!.reason, /70% quota left/);
assert.equal(route({ accounts: { codex: "auto" } }, [{
  ...list, profiles: list.profiles.map((profile) => ({ ...profile, long_window_percent: 96 })),
}])?.target.id, "mini");
const faster = route({
  current: "large", favorites: ["other"],
  messages: [
    { role: "assistant", content: "...", metrics: { startedAt: 1, model: "large", durationMs: 16000 } },
    { role: "assistant", content: "...", metrics: { startedAt: 2, model: "other", durationMs: 2000 } },
  ],
});
assert.equal(faster?.target.id, "other");
assert.match(faster!.reason, /2.0s typical reply/);

assert.equal(routingModelId("provider", "provider:host:deep"), "provider:host:deep");
assert.equal(routingModelId("codex", "deep"), "codex:deep");
assert.equal(routingModelId("pi", "local/deep"), "pi:local/deep");
assert.equal(routingTask("Write unit tests"), "testing");
assert.equal(routingTask("Refactor the parser"), "refactoring");
assert.equal(routingTask("Review this diff"), "review");

const inspection = {
  run: { id: "run", thread_id: "thread", status: "completed", adapter: "codex", config: { model: "deep" } },
  composition: { prompt_sections: [
    { kind: "global_instructions", content: "Review the code" },
    { kind: "user", content: "Debug this\n\n[Attached files]\nprivate" },
  ] },
} as unknown as RunInspectionV1;
assert.deepEqual(routingRequest(inspection, "thread"), { runId: "run", model: "codex:deep", prompt: "Debug this" });
assert.equal(routingRequest(inspection, "other-thread"), null);
assert.equal(routingRequest({ ...inspection, run: { ...inspection.run, status: "cancelled" } }, "thread"), null);
const key = "milim.routingHistory.v1";
await writeUserStateKey(key, "broken");
assert.deepEqual(await readRoutingHistory(), []);
await writeUserStateKey(key, JSON.stringify([null, { source: "assistant", passed: true }]));
assert.deepEqual(await readRoutingHistory(), []);
const race = { runId: "first", model: "other", prompt: "Investigate the private regression", source: "check", passed: true } as const;
await Promise.all([
  recordRoutingOutcome(race),
  recordRoutingOutcome({ ...race, runId: "second", model: "large", passed: false }),
]);
let history = await readRoutingHistory();
assert.equal(history.length, 2, "concurrent checks must both survive");
assert(!String(await readUserStateKey(key)).includes("private"), "persist the category only");
const comparable = { current: "large", favorites: ["other"], history };
assert.equal(route(comparable)?.target.id, "other");
assert.match(route(comparable)!.reason, /debugging history · 1\/1 passed/);
assert.equal(route({ ...comparable, draft: "Refactor these functions" })?.target.id, "large");
assert.equal(routingEvidence(history, "codex:other", "debugging"), null, "exact routes only");
assert.equal(route({
  ...comparable, history: [],
  messages: [{ role: "assistant", content: "All tests passed for other" }],
})?.target.id, "large", "self-reported outcomes carry no weight");
await recordRoutingOutcome({ ...race, source: "user", passed: false });
await recordRoutingOutcome(race);
history = await readRoutingHistory();
assert.equal(history.length, 2, "one observation per run");
assert.equal(history.find((row) => row.runId === race.runId)?.passed, false, "user judgment overrides automation");
assert.match(routingEvidence(history, "other", "debugging")!.label, /1 rated/);
await recordRoutingOutcome({ ...race, source: "user" });
assert.equal((await readRoutingHistory()).find((row) => row.runId === race.runId)?.passed, true);

const many = Array.from({ length: 250 }, (_, i) => ({
  runId: String(i), model: "codex:deep", task: "debugging", source: "check", passed: true,
}));
await writeUserStateKey(key, JSON.stringify(many));
await recordRoutingOutcome({ ...race, model: "codex:deep" });
history = await readRoutingHistory();
assert.equal(history.length, 250);
assert.equal(history[0].runId, "1");
const evidence = routingEvidence(history, "codex:deep", "debugging")!;
assert.match(evidence.label, /20\/20/);
assert(evidence.weight > 0 && evidence.weight < 1);
assert.equal(route({ current: "small", history })?.target.id, "small");
assert.equal(route({ privacy: "block", history })?.target.id, "mini");
assert.equal(route({ history }, [list])?.target.id, "mini", "a good history cannot override cooldown");
