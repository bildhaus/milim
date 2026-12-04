#!/usr/bin/env node
// Compare eval results: per-task pass rates with a significance test, plus
// aggregate deltas. `a` is the baseline, `b` the candidate. Each side may be
// several result files (repeated runs, or runs made with --repeat); all their
// samples are pooled per task.
//
// Only graded samples (status `pass` or `fail`) enter the significance tests.
// Samples that ended `timeout`, `unfinished`, or `error` did not produce a
// verdict about the agent's work (a slow provider looks the same as a slow
// agent), so they are counted and reported separately, and too many of them
// on the candidate side fail --fail-on-regression on their own.
//
//   node evals/compare.mjs evals/results/<a>.json evals/results/<b>.json [--fail-on-regression]
//   node evals/compare.mjs --a a1.json a2.json --b b1.json b2.json [--alpha 0.05] [--fail-on-regression]
//   node evals/compare.mjs evals/baselines/<model>.json gate.json --shared-only --fail-on-regression

import { readFileSync } from "node:fs";
import { basename, resolve } from "node:path";
import { fileURLToPath } from "node:url";

// ----- statistics -----

const logFactorials = [0];
function logFactorial(n) {
  for (let index = logFactorials.length; index <= n; index += 1) {
    logFactorials[index] = logFactorials[index - 1] + Math.log(index);
  }
  return logFactorials[n];
}
const logChoose = (n, k) => (k < 0 || k > n ? -Infinity : logFactorial(n) - logFactorial(k) - logFactorial(n - k));

/**
 * Slack for `p <= alpha`. The p-values here are sums of exp(log-factorial)
 * terms, so a value that is exactly alpha on paper (3/3 to 0/3 is 1/20)
 * comes out a few ulps below or above it. The decision must not depend on
 * which.
 */
export const P_EPSILON = 1e-9;

/** Whether `p` is significant at `alpha`, tolerant of floating-point rounding. */
export const isSignificant = (p, alpha) => p <= alpha + P_EPSILON;

/**
 * Hypergeometric distribution of the baseline's passes in one 2x2 table
 *   baseline:  passesA  (nA - passesA)
 *   candidate: passesB  (nB - passesB)
 * with both margins fixed. Returns `{ lo, pmf }`: `pmf[i]` is the probability
 * of the baseline holding `lo + i` of the pooled passes.
 */
function baselinePassDistribution(passesA, nA, passesB, nB) {
  const total = nA + nB;
  const passes = passesA + passesB;
  const lo = Math.max(0, passes - nB);
  const hi = Math.min(passes, nA);
  const denominator = logChoose(total, nA);
  const pmf = [];
  for (let x = lo; x <= hi; x += 1) {
    pmf.push(Math.exp(logChoose(passes, x) + logChoose(total - passes, nA - x) - denominator));
  }
  return { lo, pmf };
}

/**
 * One-sided Fisher's exact test on one task's 2x2 table. Returns the
 * probability, with both margins fixed, of the baseline getting at least
 * `passesA` of the pooled passes, i.e. a candidate drop at least as large as
 * observed if both sides had the same pass rate.
 */
export function fisherDropP(passesA, nA, passesB, nB) {
  const { lo, pmf } = baselinePassDistribution(passesA, nA, passesB, nB);
  let p = 0;
  for (let index = Math.max(0, passesA - lo); index < pmf.length; index += 1) p += pmf[index];
  return Math.min(1, p);
}

/**
 * Exact one-sided stratified test over several tasks, the exact counterpart
 * of the Cochran-Mantel-Haenszel test. Each stratum is one task's 2x2 table
 * `{ passesA, nA, passesB, nB }`. The null hypothesis is that within every
 * task both sides have the same pass rate; tasks may differ in difficulty,
 * which is why the tables are not simply added up. With every table's
 * margins fixed, the baseline's passes are an independent hypergeometric
 * count per task, so their sum has the convolution of those distributions.
 * Returns the probability of that sum being at least the observed one: a
 * pooled candidate drop at least this large by chance.
 *
 * Unlike the per-task test it accumulates evidence across tasks, so a
 * moderate drop on several tasks is detectable when no single task is. With
 * one stratum it equals `fisherDropP`.
 */
export function stratifiedDropP(strata) {
  // distribution[i] = P(sum of (baseline passes - its minimum) over the strata so far = i)
  let distribution = [1];
  let observed = 0;
  for (const { passesA, nA, passesB, nB } of strata) {
    if (nA === 0 || nB === 0) continue;
    const { lo, pmf } = baselinePassDistribution(passesA, nA, passesB, nB);
    observed += passesA - lo;
    const next = new Array(distribution.length + pmf.length - 1).fill(0);
    for (let i = 0; i < distribution.length; i += 1) {
      for (let j = 0; j < pmf.length; j += 1) next[i + j] += distribution[i] * pmf[j];
    }
    distribution = next;
  }
  let p = 0;
  for (let index = observed; index < distribution.length; index += 1) p += distribution[index];
  return Math.min(1, p);
}

/** Exact one-sided sign test: P(X >= k) for X ~ Binomial(n, 1/2). */
export function signTestP(k, n) {
  let p = 0;
  for (let x = k; x <= n; x += 1) p += Math.exp(logChoose(n, x) - n * Math.LN2);
  return Math.min(1, p);
}

// ----- loading -----

function load(path) {
  const result = JSON.parse(readFileSync(path, "utf8"));
  if (![1, 2].includes(result.schema_version)) throw new Error(`${path}: unsupported schema_version ${result.schema_version}`);
  return result;
}

/** Pool every sample record of `results` per task id. */
export function poolSide(results) {
  const tasks = new Map();
  for (const result of results) {
    for (const record of result.tasks) {
      if (record.status === "skipped") continue;
      if (!tasks.has(record.id)) tasks.set(record.id, []);
      tasks.get(record.id).push(record);
    }
  }
  return tasks;
}

const mean = (values) => {
  const finite = values.filter(Number.isFinite);
  return finite.length ? finite.reduce((a, b) => a + b, 0) / finite.length : null;
};

/** Statuses that carry a verdict about the agent's work. */
const GRADED = new Set(["pass", "fail"]);

/** Count of every status that is not a verdict (`timeout`, `unfinished`, `error`, ...). */
function inconclusiveCounts(samples) {
  const counts = {};
  for (const sample of samples) {
    if (!GRADED.has(sample.status)) counts[sample.status] = (counts[sample.status] ?? 0) + 1;
  }
  return counts;
}

const describeCounts = (counts) =>
  Object.entries(counts)
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([status, count]) => `${count} ${status}`)
    .join(", ");

/**
 * One task's samples on one side. `n`, `passes`, and `fraction` cover graded
 * samples only (pass or fail); `inconclusive` counts the rest.
 */
export function taskStats(samples) {
  const passes = samples.filter((sample) => sample.status === "pass").length;
  const graded = samples.filter((sample) => GRADED.has(sample.status)).length;
  const metric = (pick) => mean(samples.map((sample) => (sample.metrics ? pick(sample.metrics) : null)));
  return {
    samples: samples.length,
    n: graded,
    passes,
    fraction: graded ? passes / graded : null,
    inconclusive: samples.length - graded,
    inconclusive_by_status: inconclusiveCounts(samples),
    steps: metric((m) => m.steps),
    tool_calls: metric((m) => m.tool_calls),
    tokens: metric((m) => m.total_tokens),
  };
}

/** Aggregate over the shared tasks so deltas compare like with like. */
function sideStats(pool, ids) {
  const samples = [...ids].flatMap((id) => pool.get(id) ?? []);
  const metric = (pick) => mean(samples.map((sample) => (sample.metrics ? pick(sample.metrics) : null)));
  const passes = samples.filter((sample) => sample.status === "pass").length;
  const graded = samples.filter((sample) => GRADED.has(sample.status)).length;
  const taskPass = mean([...ids].map((id) => taskStats(pool.get(id) ?? []).fraction));
  return {
    samples: samples.length,
    graded,
    passed: passes,
    failed: graded - passes,
    pass_rate: graded ? (passes / graded) * 100 : null,
    mean_task_pass: taskPass === null ? null : taskPass * 100,
    inconclusive: samples.length - graded,
    inconclusive_by_status: inconclusiveCounts(samples),
    unfinished: samples.filter((sample) => sample.status === "unfinished").length,
    timeouts: samples.filter((sample) => sample.status === "timeout").length,
    errors: samples.filter((sample) => sample.status === "error").length,
    mean_steps: metric((m) => m.steps),
    mean_tool_calls: metric((m) => m.tool_calls),
    mean_tool_errors: metric((m) => m.tool_errors),
    mean_tool_argument_rejections: metric((m) => m.tool_argument_rejections),
    mean_context_compactions: metric((m) => m.context_compactions),
    mean_retries: metric((m) => m.retries),
    mean_tokens: metric((m) => m.total_tokens),
    mean_cached_input_tokens: metric((m) => m.cached_input_tokens),
    mean_cost_usd: metric((m) => m.cost_usd),
    mean_wall_s: mean(samples.map((sample) => sample.wall_ms / 1000)),
    // Trajectory waste (lib/trajectory.mjs); null for results recorded
    // before these metrics existed.
    mean_redundant_reads: metric((m) => m.redundant_reads),
    mean_failed_edits: metric((m) => m.failed_edits),
    mean_repeated_identical_calls: metric((m) => m.repeated_identical_calls),
    mean_test_build_runs: metric((m) => m.test_build_runs),
    mean_denied_retries: metric((m) => m.denied_retries),
    mean_steps_to_first_change: metric((m) => m.steps_to_first_change),
    mean_first_change_s: metric((m) => (Number.isFinite(m.first_change_ms) ? m.first_change_ms / 1000 : null)),
  };
}

/** Default share of candidate samples that may be inconclusive before --fail-on-regression fails. */
export const DEFAULT_MAX_INCONCLUSIVE = 0.2;

/**
 * Compare two pooled sides (`poolSide` maps of task id to sample records).
 * Pure: no I/O, so the decisions are unit-testable.
 *
 * - `rows`: one per task with both sides' `taskStats`, a `change` label, and
 *   the per-task Fisher p (null when the graded pass rate did not move);
 * - `sign`: tasks down against tasks up (exact sign test);
 * - `pooled`: graded passes over all shared tasks (exact stratified test);
 * - `inconclusive`: candidate samples without a verdict, and the shared
 *   tasks the candidate could not grade at all;
 * - `failures`: why --fail-on-regression would fail; empty when it would not.
 */
export function compare(poolA, poolB, { alpha = 0.05, sharedOnly = false, maxInconclusive = DEFAULT_MAX_INCONCLUSIVE } = {}) {
  const shared = new Set([...poolA.keys()].filter((id) => poolB.has(id)));
  // --shared-only lists only tasks both sides ran, e.g. a CI subset against
  // a full-suite baseline; the suite-level tests always use shared tasks.
  const ids = (sharedOnly ? [...shared] : [...new Set([...poolA.keys(), ...poolB.keys()])]).sort();
  const rows = [];
  const strata = [];
  const ungraded = [];
  let regressions = 0;
  let down = 0;
  let up = 0;
  for (const id of ids) {
    const before = poolA.has(id) ? taskStats(poolA.get(id)) : null;
    const after = poolB.has(id) ? taskStats(poolB.get(id)) : null;
    let change = "";
    let p = null;
    if (!before) change = "new";
    else if (!after) change = "removed";
    else if (before.n === 0 || after.n === 0) {
      // No verdict on one side: nothing to test. A candidate that could not
      // grade a task the baseline graded is reported as its own failure.
      change = "not graded";
      if (before.n > 0) ungraded.push(id);
    } else {
      strata.push({ passesA: before.passes, nA: before.n, passesB: after.passes, nB: after.n });
      if (after.fraction < before.fraction) {
        down += 1;
        p = fisherDropP(before.passes, before.n, after.passes, after.n);
        const regressed = isSignificant(p, alpha);
        change = regressed ? "REGRESSED" : "down (noise)";
        if (regressed) regressions += 1;
      } else if (after.fraction > before.fraction) {
        up += 1;
        p = fisherDropP(after.passes, after.n, before.passes, before.n);
        change = isSignificant(p, alpha) ? "IMPROVED" : "up (noise)";
      }
    }
    rows.push({ id, before, after, change, p });
  }

  // Suite level, paired by task: tasks whose graded pass rate went down
  // against those that went up.
  const signP = down + up > 0 ? signTestP(down, down + up) : 1;
  const sign = { down, up, p: signP, regressed: down > up && isSignificant(signP, alpha) };

  // Suite level, pooled: graded passes over every shared task, stratified
  // by task so an easy and a hard task are never mixed in one table.
  const total = (pick) => strata.reduce((sum, stratum) => sum + pick(stratum), 0);
  const pooledP = stratifiedDropP(strata);
  const pooledUpP = stratifiedDropP(strata.map(({ passesA, nA, passesB, nB }) => ({ passesA: passesB, nA: nB, passesB: passesA, nB: nA })));
  const pooled = {
    tasks: strata.length,
    passes_a: total((stratum) => stratum.passesA),
    n_a: total((stratum) => stratum.nA),
    passes_b: total((stratum) => stratum.passesB),
    n_b: total((stratum) => stratum.nB),
    p: pooledP,
    regressed: strata.length > 0 && isSignificant(pooledP, alpha),
    improved: strata.length > 0 && isSignificant(pooledUpP, alpha),
  };

  const a = sideStats(poolA, shared);
  const b = sideStats(poolB, shared);
  const fraction = b.samples ? b.inconclusive / b.samples : 0;
  const inconclusive = {
    baseline: a.inconclusive,
    baseline_samples: a.samples,
    candidate: b.inconclusive,
    candidate_samples: b.samples,
    candidate_by_status: b.inconclusive_by_status,
    fraction,
    limit: maxInconclusive,
    exceeded: fraction > maxInconclusive + P_EPSILON,
    ungraded_tasks: ungraded,
  };

  const failures = [];
  if (regressions > 0) failures.push(`${regressions} task(s) regressed beyond noise`);
  if (sign.regressed) failures.push("the suite-level sign test is significant");
  if (pooled.regressed) failures.push("the pooled stratified test is significant");
  if (inconclusive.exceeded) {
    failures.push(
      `${b.inconclusive} of ${b.samples} candidate sample(s) were not graded (${describeCounts(b.inconclusive_by_status)}), above the ${(maxInconclusive * 100).toFixed(0)}% limit`,
    );
  }
  if (ungraded.length > 0) failures.push(`no candidate sample of ${ungraded.join(", ")} was graded`);
  return { shared, rows, regressions, sign, pooled, inconclusive, aggregate: { a, b }, failures };
}

// ----- report -----

const fmt = (value, digits = 1) => (value === null || value === undefined || Number.isNaN(value) ? "-" : Number(value).toFixed(digits));
const delta = (before, after, digits = 1) => {
  if (before == null || after == null || Number.isNaN(before) || Number.isNaN(after)) return "-";
  const diff = after - before;
  return `${diff > 0 ? "+" : ""}${diff.toFixed(digits)}`;
};
const describe = (paths, results) =>
  paths.map((path, index) => `${basename(path)} (${results[index].model}, ${results[index].started_at})`).join(", ");

/** What a result file says it was recorded from (run.mjs `harness`), for the header. */
function provenance(results) {
  const parts = new Set();
  for (const result of results) {
    const harness = result.harness;
    if (!harness) continue;
    const commit = harness.commit ? `${harness.commit.slice(0, 12)}${harness.dirty ? " (dirty)" : ""}` : "unknown commit";
    const tools = harness.tools_sha256?.length ? `, tools ${harness.tools_sha256.map((hash) => hash.slice(0, 12)).join("/")}` : "";
    parts.add(`${commit}, app ${harness.app_version ?? "?"}${tools}`);
  }
  return parts.size ? [...parts].join("; ") : "not recorded";
}

function parseArgs(argv) {
  const sides = { a: [], b: [], positional: [] };
  let current = "positional";
  let alpha = 0.05;
  let maxInconclusive = DEFAULT_MAX_INCONCLUSIVE;
  let failOnRegression = false;
  let sharedOnly = false;
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--a" || arg === "--b") current = arg.slice(2);
    else if (arg === "--alpha") alpha = Number(argv[(index += 1)]);
    else if (arg === "--max-inconclusive") maxInconclusive = Number(argv[(index += 1)]);
    else if (arg === "--fail-on-regression") failOnRegression = true;
    else if (arg === "--shared-only") sharedOnly = true;
    else if (arg.startsWith("--")) throw new Error(`unknown option ${arg}`);
    else sides[current].push(arg);
  }
  if (sides.a.length === 0 && sides.b.length === 0 && sides.positional.length === 2) {
    [sides.a, sides.b] = [[sides.positional[0]], [sides.positional[1]]];
  } else if (sides.positional.length > 0) {
    throw new Error("give either two positional files or --a ... --b ...");
  }
  if (sides.a.length === 0 || sides.b.length === 0) throw new Error("both a baseline and a candidate are required");
  if (!(alpha > 0 && alpha < 1)) throw new Error("--alpha must be between 0 and 1");
  if (!(maxInconclusive >= 0 && maxInconclusive <= 1)) throw new Error("--max-inconclusive must be between 0 and 1");
  return { a: sides.a, b: sides.b, alpha, maxInconclusive, failOnRegression, sharedOnly };
}

function main() {
  let options;
  try {
    options = parseArgs(process.argv.slice(2));
  } catch (error) {
    console.error(`${error.message}\nusage: node evals/compare.mjs <baseline.json> <candidate.json> [--fail-on-regression] [--shared-only]
       node evals/compare.mjs --a <baseline.json>... --b <candidate.json>... [--alpha 0.05] [--max-inconclusive 0.2] [--fail-on-regression] [--shared-only]`);
    process.exit(2);
  }
  const { alpha } = options;
  const resultsA = options.a.map(load);
  const resultsB = options.b.map(load);
  const result = compare(poolSide(resultsA), poolSide(resultsB), options);
  const { shared, sign, pooled, inconclusive } = result;

  console.log(`# Eval comparison\n`);
  console.log(`- Baseline: ${describe(options.a, resultsA)}`);
  console.log(`- Candidate: ${describe(options.b, resultsB)}`);
  console.log(`- Recorded from: baseline ${provenance(resultsA)}; candidate ${provenance(resultsB)}`);
  console.log(`- Pass counts are over graded samples (pass or fail). Timeouts, unfinished runs, and errors are listed under "Not graded" and stay out of the tests.`);
  console.log(`- REGRESSED/IMPROVED need a one-sided Fisher exact p <= ${alpha}; other changes are within noise.\n`);

  console.log("| Task | Baseline | Candidate | Change | p | Not graded (baseline / candidate) | Steps | Tool calls | Tokens |");
  console.log("|---|---:|---:|---|---:|---|---:|---:|---:|");
  const cell = (stats) => (stats ? `${stats.passes}/${stats.n}` : "-");
  const notGraded = (stats) => (!stats ? "-" : stats.inconclusive ? describeCounts(stats.inconclusive_by_status) : "0");
  for (const { id, before, after, change, p } of result.rows) {
    console.log(
      `| ${id} | ${cell(before)} | ${cell(after)} | ${change} | ${p === null ? "" : fmt(p, 3)} | ${notGraded(before)} / ${notGraded(after)} | ${delta(before?.steps, after?.steps)} | ${delta(before?.tool_calls, after?.tool_calls)} | ${delta(before?.tokens, after?.tokens, 0)} |`,
    );
  }

  const { a: sa, b: sb } = result.aggregate;
  console.log(`\n## Aggregate over ${shared.size} shared task(s)\n`);
  console.log("| Metric | Baseline | Candidate | Delta |");
  console.log("|---|---:|---:|---:|");
  for (const [label, key, digits] of [
    ["Samples", "samples", 0],
    ["Graded samples", "graded", 0],
    ["Passed", "passed", 0],
    ["Failed (check failed)", "failed", 0],
    ["Pass rate % (of graded)", "pass_rate", 1],
    ["Mean task pass % (of graded)", "mean_task_pass", 1],
    ["Not graded", "inconclusive", 0],
    ["Unfinished", "unfinished", 0],
    ["Timeouts", "timeouts", 0],
    ["Errors", "errors", 0],
    ["Mean steps", "mean_steps", 1],
    ["Mean tool calls", "mean_tool_calls", 1],
    ["Mean tool errors", "mean_tool_errors", 2],
    ["Mean tool-argument rejections", "mean_tool_argument_rejections", 2],
    ["Mean context compactions", "mean_context_compactions", 2],
    ["Mean provider retries", "mean_retries", 2],
    ["Mean tokens", "mean_tokens", 0],
    ["Mean cached input tokens", "mean_cached_input_tokens", 0],
    ["Mean cost USD", "mean_cost_usd", 4],
    ["Mean wall s", "mean_wall_s", 1],
    ["Mean redundant reads", "mean_redundant_reads", 2],
    ["Mean failed edits", "mean_failed_edits", 2],
    ["Mean repeated identical calls", "mean_repeated_identical_calls", 2],
    ["Mean test/build runs", "mean_test_build_runs", 1],
    ["Mean denied-call retries", "mean_denied_retries", 2],
    ["Mean steps to first change", "mean_steps_to_first_change", 1],
    ["Mean s to first change", "mean_first_change_s", 1],
  ]) {
    console.log(`| ${label} | ${fmt(sa[key], digits)} | ${fmt(sb[key], digits)} | ${delta(sa[key], sb[key], digits)} |`);
  }

  const verdict = (regressed, lower) => (regressed ? " — REGRESSED" : lower ? " (within noise)" : "");
  console.log(
    `\nSuite, by task: ${sign.down} task(s) down, ${sign.up} up; one-sided sign test p = ${fmt(sign.p, 3)}${verdict(sign.regressed, sign.down > sign.up)}.`,
  );
  const pooledLower = pooled.n_a > 0 && pooled.n_b > 0 && pooled.passes_b / pooled.n_b < pooled.passes_a / pooled.n_a;
  console.log(
    `Suite, pooled: ${pooled.passes_a}/${pooled.n_a} to ${pooled.passes_b}/${pooled.n_b} graded passes over ${pooled.tasks} task(s); stratified exact test p = ${fmt(pooled.p, 3)}${pooled.improved ? " — IMPROVED" : verdict(pooled.regressed, pooledLower)}.`,
  );
  console.log(
    `Not graded: baseline ${inconclusive.baseline}/${inconclusive.baseline_samples} sample(s), candidate ${inconclusive.candidate}/${inconclusive.candidate_samples}` +
      (inconclusive.candidate ? ` (${fmt(inconclusive.fraction * 100, 1)}%: ${describeCounts(inconclusive.candidate_by_status)})` : "") +
      `; limit ${fmt(inconclusive.limit * 100, 0)}%${inconclusive.exceeded ? " — EXCEEDED" : ""}.`,
  );
  if (inconclusive.ungraded_tasks.length > 0) {
    console.log(`No graded candidate sample: ${inconclusive.ungraded_tasks.join(", ")}.`);
  }
  if (result.regressions > 0) console.log(`${result.regressions} task(s) regressed beyond noise.`);
  if (result.failures.length > 0) {
    console.log(`\n**${options.failOnRegression ? "FAILED" : "Would fail --fail-on-regression"}:** ${result.failures.join("; ")}.`);
  }
  if (options.failOnRegression && result.failures.length > 0) process.exit(1);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main();
}
