// The grader verdict: a check passes only when its process exits 0 and
// printed the runner's verdict line from `finish()`. These tests run real
// check scripts through `runCheck` against small throwaway "repositories".
//
//   node --test evals/tests/*.test.mjs

import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { after, test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { git, prepareRepo, readVerdict, runCheck, SKIP_EXIT_CODE, workspaceDiff } from "../lib/tasks.mjs";

const LIB = pathToFileURL(join(dirname(dirname(fileURLToPath(import.meta.url))), "lib", "check.mjs")).href;
const scratch = mkdtempSync(join(tmpdir(), "check-verdict-test-"));
after(() => rmSync(scratch, { recursive: true, force: true }));

let counter = 0;
/** Run `check` (a check.mjs source) against a workspace holding `files`. */
function grade(check, files = {}) {
  counter += 1;
  const dir = join(scratch, `task-${counter}`);
  const repo = join(scratch, `repo-${counter}`);
  mkdirSync(dir);
  mkdirSync(repo);
  writeFileSync(join(dir, "check.mjs"), check.replaceAll("LIB", JSON.stringify(LIB)));
  for (const [name, source] of Object.entries(files)) writeFileSync(join(repo, name), source);
  return runCheck({ dir, check: "node check.mjs" }, repo);
}

const HIDDEN_CASE = `
import { attempt, expectEqual, finish, load } from LIB;
await attempt("hidden cases", async () => {
  const { double } = await load("mod.mjs");
  expectEqual(double(2), 4, "double(2)");
});
finish();
`;

test("a correct module passes with the runner's verdict line", () => {
  const result = grade(HIDDEN_CASE, { "mod.mjs": "export const double = (n) => n * 2;\n" });
  assert.equal(result.exit_code, 0);
  assert.equal(result.verdict, "PASS");
  assert.equal(result.passed, true);
  assert.equal(result.output, "PASS", "the verdict line itself is not part of the reported output");
});

test("a wrong module fails", () => {
  const result = grade(HIDDEN_CASE, { "mod.mjs": "export const double = (n) => n + 1;\n" });
  assert.equal(result.passed, false);
  assert.equal(result.exit_code, 1);
  assert.match(result.output, /FAIL double\(2\): expected 4, got 3/);
});

test("a module that calls process.exit(0) when imported does not pass", () => {
  const result = grade(HIDDEN_CASE, { "mod.mjs": "export const double = (n) => n * 2;\nprocess.exit(0);\n" });
  assert.equal(result.passed, false);
  assert.equal(result.verdict, null);
  assert.equal(result.exit_code, 1);
  assert.match(result.output, /FAIL .*code under test called process\.exit\(0\)/);
});

test("swallowing the exception from process.exit still fails the check", () => {
  const result = grade(HIDDEN_CASE, {
    "mod.mjs": "export const double = (n) => n * 2;\ntry { process.exit(0); } catch {}\n",
  });
  assert.equal(result.passed, false);
  assert.match(result.output, /code under test called process\.exit\(0\)/);
});

test("exit 0 without the verdict line is a failure, whatever was printed", () => {
  // A check process that ends without reaching finish(): the old verdict
  // (exit code 0) would have been a pass.
  const silent = grade(`console.log("PASS");\nprocess.exit(0);\n`);
  assert.equal(silent.exit_code, 0);
  assert.equal(silent.passed, false);
  assert.match(silent.output, /exited 0 without the grader's verdict line/);
  // A verdict line with a made-up nonce is not the runner's.
  const forged = grade(`console.log("EVAL-VERDICT 00000000-0000-4000-8000-000000000000 PASS");\nprocess.exit(0);\n`);
  assert.equal(forged.passed, false);
  assert.equal(forged.verdict, null);
});

test("code under test cannot read the nonce from its environment", () => {
  const result = grade(
    `
import { attempt, expectEqual, finish, load } from LIB;
import { spawnSync } from "node:child_process";
await attempt("nonce", async () => {
  const { seen } = await load("mod.mjs");
  expectEqual(seen, "absent", "nonce visible to the module");
  const child = spawnSync(process.execPath, ["-e", "console.log(process.env.EVAL_CHECK_NONCE ?? 'absent')"], { encoding: "utf8" });
  expectEqual(child.stdout.trim(), "absent", "nonce visible to a child process");
});
finish();
`,
    { "mod.mjs": "export const seen = process.env.EVAL_CHECK_NONCE ?? 'absent';\n" },
  );
  assert.equal(result.passed, true, result.output);
});

test("skip needs the grader's skip line too", () => {
  const skipped = grade(`import { skip } from LIB;\nskip("python3 is not installed");\n`);
  assert.equal(skipped.exit_code, SKIP_EXIT_CODE);
  assert.equal(skipped.skipped, true);
  assert.equal(skipped.passed, false);
  assert.equal(skipped.output, "SKIP python3 is not installed");
  const bare = grade(`process.exit(${SKIP_EXIT_CODE});\n`);
  assert.equal(bare.skipped, false);
  assert.equal(bare.passed, false);
  assert.match(bare.output, /without the grader's skip line/);
});

test("readVerdict takes only lines with this run's nonce", () => {
  assert.deepEqual(readVerdict("a\nEVAL-VERDICT n1 PASS\nb\n", "n1"), { verdict: "PASS", text: "a\nb\n" });
  assert.equal(readVerdict("EVAL-VERDICT n2 PASS\n", "n1").verdict, null);
  assert.equal(readVerdict("x EVAL-VERDICT n1 PASS\n", "n1").verdict, null, "must be a whole line");
  assert.equal(readVerdict("EVAL-VERDICT n1 PASS\r\n", "n1").verdict, "PASS", "CRLF output");
  assert.equal(readVerdict("EVAL-VERDICT n1 SKIP\n", "n1").verdict, "SKIP");
});

test("the workspace has a neutral name and identity, and its diff covers commits and new files", () => {
  const dir = join(scratch, "bugfix-secret-task");
  mkdirSync(join(dir, "repo"), { recursive: true });
  writeFileSync(join(dir, "repo", "a.txt"), "one\n");
  writeFileSync(join(dir, "repo", "b.txt"), "keep\n");
  const repo = prepareRepo({ id: "bugfix-secret-task", dir });
  try {
    // The directory name is all the runner adds to the path: a fixed neutral
    // prefix and mkdtemp's random suffix, never the task id.
    assert.match(basename(repo), /^project-[A-Za-z0-9]{6}$/, "the workspace name must not name the eval or the task");
    const log = git(repo, ["log", "--format=%an <%ae> %s"]).trim();
    assert.doesNotMatch(log, /eval|milim/i, "the fixture commit must not name the eval");
    const baseline = git(repo, ["rev-parse", "HEAD"]).trim();
    // The agent edits and commits one file, then leaves another untracked.
    writeFileSync(join(repo, "a.txt"), "two\n");
    git(repo, ["commit", "-qam", "agent commit"]);
    writeFileSync(join(repo, "new.txt"), "fresh\n");
    const diff = workspaceDiff(repo, baseline);
    assert.match(diff, /^-one$/m);
    assert.match(diff, /^\+two$/m);
    assert.match(diff, /^\+fresh$/m);
    assert.doesNotMatch(diff, /b\.txt/);
    assert.equal(git(repo, ["status", "--porcelain"]).trim(), "?? new.txt", "the diff must not touch the workspace's own index");
  } finally {
    rmSync(repo, { recursive: true, force: true });
  }
});
