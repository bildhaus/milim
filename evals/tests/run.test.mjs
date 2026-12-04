// Result provenance in evals/run.mjs: the harness commit and app version, the
// hash of the first provider request's system prompt and tool list, and the
// thread title the agent can see. Also the log redaction CI applies before
// it keeps the app log.
//
//   node --test evals/tests/*.test.mjs

import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { redact } from "../ci/redact-log.mjs";
import { git, prepareRepo } from "../lib/tasks.mjs";
import { emptyTrajectory } from "../lib/trajectory.mjs";
import { harnessProvenance, neutralTitle, requestFingerprint, saveFailureArtifacts } from "../run.mjs";

const ROOT = dirname(dirname(dirname(fileURLToPath(import.meta.url))));

const TOOLS = [
  { type: "function", function: { name: "shell", description: "Run a command", parameters: { type: "object", properties: { command: { type: "string" } } } } },
  { type: "function", function: { name: "read_file", description: "Read a file", parameters: { type: "object" } } },
];
/** Ledger events of one run whose first provider request used `workspace`. */
const events = (workspace, { tools = TOOLS, system = "You are milim's coding agent." } = {}) => [
  { type: "run_started", data: {} },
  {
    type: "model_request_resolved",
    data: {
      artifact_digest: "d1",
      artifact: {
        model: "m",
        messages: [
          { role: "system", content: `${system}\nWorkspace: ${workspace}` },
          { role: "user", content: "Fix the failing test." },
        ],
        tools,
      },
    },
  },
  {
    type: "model_request_resolved",
    data: { artifact: { messages: [{ role: "system", content: "a later, different request" }], tools: [] } },
  },
];

test("requestFingerprint hashes the first request and ignores the workspace path", () => {
  const one = requestFingerprint(events("/tmp/project-aaaaaa"), { workspace: "/tmp/project-aaaaaa" });
  const two = requestFingerprint(events("/tmp/project-bbbbbb"), { workspace: "/tmp/project-bbbbbb" });
  assert.deepEqual(one, two, "two samples differing only in their temporary path must hash the same");
  assert.match(one.system_prompt_sha256, /^[0-9a-f]{64}$/);
  assert.match(one.tools_sha256, /^[0-9a-f]{64}$/);
  assert.match(one.request_sha256, /^[0-9a-f]{64}$/);
  assert.equal(one.tool_count, 2);
  assert.equal(one.system_prompt_chars, "You are milim's coding agent.\nWorkspace: <workspace>".length);
});

test("requestFingerprint separates prompt changes from tool-list changes", () => {
  const workspace = "/tmp/project-aaaaaa";
  const base = requestFingerprint(events(workspace), { workspace });
  const prompt = requestFingerprint(events(workspace, { system: "You are a different agent." }), { workspace });
  assert.notEqual(prompt.system_prompt_sha256, base.system_prompt_sha256);
  assert.equal(prompt.tools_sha256, base.tools_sha256);
  assert.notEqual(prompt.request_sha256, base.request_sha256);
  const described = structuredClone(TOOLS);
  described[0].function.description = "Run a shell command";
  const tools = requestFingerprint(events(workspace, { tools: described }), { workspace });
  assert.equal(tools.system_prompt_sha256, base.system_prompt_sha256);
  assert.notEqual(tools.tools_sha256, base.tools_sha256);
  // Key order inside a tool definition is not a change; tool order is.
  const reordered = TOOLS.map((tool) => ({ function: tool.function, type: tool.type }));
  assert.equal(requestFingerprint(events(workspace, { tools: reordered }), { workspace }).tools_sha256, base.tools_sha256);
  assert.notEqual(requestFingerprint(events(workspace, { tools: [...TOOLS].reverse() }), { workspace }).tools_sha256, base.tools_sha256);
});

test("requestFingerprint is null without a recorded provider request", () => {
  assert.equal(requestFingerprint([]), null);
  // Account runtimes record a harness boundary, and an event without the
  // inlined artifact carries only its digest.
  assert.equal(requestFingerprint([{ type: "harness_request_committed", data: {} }]), null);
  assert.equal(requestFingerprint([{ type: "model_request_resolved", data: { artifact_digest: "d1" } }]), null);
});

test("harnessProvenance reads the checkout's commit and VERSION", () => {
  const provenance = harnessProvenance();
  assert.match(provenance.commit, /^[0-9a-f]{40}$/);
  assert.equal(typeof provenance.dirty, "boolean");
  assert.equal(provenance.app_version, readFileSync(join(ROOT, "VERSION"), "utf8").trim());
  // Outside a checkout nothing is known, and nothing throws.
  const elsewhere = mkdtempSync(join(tmpdir(), "provenance-test-"));
  try {
    assert.deepEqual(harnessProvenance(elsewhere), { commit: null, dirty: null, app_version: null });
  } finally {
    rmSync(elsewhere, { recursive: true, force: true });
  }
});

test("saveFailureArtifacts keeps the trajectory, the record, and the workspace as one diff", () => {
  const fixture = mkdtempSync(join(tmpdir(), "artifact-test-"));
  let repo;
  try {
    mkdirSync(join(fixture, "repo"));
    writeFileSync(join(fixture, "repo", "a.txt"), "one\n");
    repo = prepareRepo({ id: "sample-task", dir: fixture });
    const baseline = git(repo, ["rev-parse", "HEAD"]).trim();
    writeFileSync(join(repo, "a.txt"), "two\n");
    const dir = join(fixture, "artifacts", "sample-task-1");
    const trajectory = { ...emptyTrajectory(), turns: [{ turn: 1, prompt: "Fix it.", answer: "Done." }] };
    const record = { id: "sample-task", sample: 1, status: "fail", check: { exit_code: 1, output: "FAIL a.txt" } };
    saveFailureArtifacts(dir, { record, trajectory, repo, baseline });
    assert.deepEqual(readdirSync(dir).sort(), ["record.json", "trajectory.json", "workspace.diff"]);
    assert.deepEqual(JSON.parse(readFileSync(join(dir, "trajectory.json"), "utf8")).turns[0].answer, "Done.");
    assert.equal(JSON.parse(readFileSync(join(dir, "record.json"), "utf8")).check.output, "FAIL a.txt");
    const diff = readFileSync(join(dir, "workspace.diff"), "utf8");
    assert.match(diff, /^-one$/m);
    assert.match(diff, /^\+two$/m);
    // A sample that errored before its workspace existed still gets the rest.
    const early = join(fixture, "artifacts", "sample-task-2");
    saveFailureArtifacts(early, { record: { ...record, status: "error" }, trajectory: emptyTrajectory() });
    assert.deepEqual(readdirSync(early).sort(), ["record.json", "trajectory.json"]);
  } finally {
    if (repo) rmSync(repo, { recursive: true, force: true });
    rmSync(fixture, { recursive: true, force: true });
  }
});

test("neutralTitle reads like a user's first line", () => {
  assert.equal(neutralTitle("Fix the failing test in test/paginate.test.js.\nDo not edit the tests."), "Fix the failing test in test/paginate.test.js.");
  const long = neutralTitle("x".repeat(200));
  assert.equal(long.length, 50);
  assert.ok(long.endsWith("..."));
  assert.equal(neutralTitle("   \n"), "New chat");
  assert.equal(neutralTitle(undefined), "New chat");
});

test("redact removes the provider key and credential-shaped strings from a log", () => {
  const key = "or-v1-0123456789abcdef0123456789abcdef";
  const log = [
    `request failed for key ${key}`,
    "Authorization: Bearer abcdefghijklmnopqrstuvwxyz012345",
    "using sk-ant-REDACTME0123456789abcdef",
    'config {"api_key": "plainsecretvalue123"}',
    "total_tokens: 12345678, steps: 4",
    "listening on http://127.0.0.1:7390",
  ].join("\n");
  const clean = redact(log, [key]);
  assert.ok(!clean.includes(key));
  assert.ok(!clean.includes("abcdefghijklmnopqrstuvwxyz012345"));
  assert.ok(!clean.includes("REDACTME"));
  assert.ok(!clean.includes("plainsecretvalue123"));
  assert.match(clean, /request failed for key \[redacted\]/);
  assert.match(clean, /Authorization: Bearer \[redacted\]/);
  // Ordinary log lines are untouched.
  assert.match(clean, /total_tokens: 12345678, steps: 4/);
  assert.match(clean, /listening on http:\/\/127\.0\.0\.1:7390/);
  // An unset key (undefined) or a short one is not used as a pattern.
  assert.equal(redact("abc", [undefined, "abc"]), "abc");
});
