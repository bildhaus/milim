// Unit tests for the statistics and decisions in evals/compare.mjs. Every
// expected value is small enough to work out by hand; the derivation is in
// the comment next to it.
//
//   node --test evals/tests/*.test.mjs

import assert from "node:assert/strict";
import { test } from "node:test";
import { compare, fisherDropP, isSignificant, poolSide, signTestP, stratifiedDropP } from "../compare.mjs";

const close = (actual, expected, label) => assert.ok(Math.abs(actual - expected) < 1e-12, `${label}: expected ${expected}, got ${actual}`);

/** A pooled side from `{ taskId: ["pass", "fail", ...] }`. */
const side = (tasks) =>
  poolSide([
    {
      tasks: Object.entries(tasks).flatMap(([id, statuses]) => statuses.map((status) => ({ id, status, wall_ms: 1000 }))),
    },
  ]);
const repeat = (status, count) => Array.from({ length: count }, () => status);

test("fisherDropP matches hand-computed hypergeometric tails", () => {
  // 3/3 to 0/3: the only table with the baseline holding all 3 passes,
  // C(3,3) C(3,0) / C(6,3) = 1/20.
  close(fisherDropP(3, 3, 0, 3), 1 / 20, "3/3 to 0/3");
  // 1/1 to 0/1: C(1,1) C(1,0) / C(2,1) = 1/2.
  close(fisherDropP(1, 1, 0, 1), 1 / 2, "1/1 to 0/1");
  // 5/5 to 2/5: C(7,5) C(3,0) / C(10,5) = 21/252.
  close(fisherDropP(5, 5, 2, 5), 21 / 252, "5/5 to 2/5");
  // 3/3 to 1/3: C(4,3) C(2,0) / C(6,3) = 4/20.
  close(fisherDropP(3, 3, 1, 3), 4 / 20, "3/3 to 1/3");
  // No drop at all: the tail is the whole distribution.
  close(fisherDropP(0, 3, 3, 3), 1, "0/3 to 3/3");
});

test("p <= alpha does not depend on floating-point rounding", () => {
  // 3/3 to 0/3 is exactly alpha on paper. Whatever side of 0.05 the computed
  // value lands on, it is significant at 0.05.
  const p = fisherDropP(3, 3, 0, 3);
  assert.ok(isSignificant(p, 0.05), `3/3 to 0/3 (p = ${p}) must be significant at 0.05`);
  assert.ok(isSignificant(0.05 + 1e-12, 0.05), "a few ulps above alpha is still alpha");
  assert.ok(isSignificant(0.05 - 1e-12, 0.05), "a few ulps below alpha is alpha");
  assert.ok(!isSignificant(0.0501, 0.05), "a p-value really above alpha is not significant");
  assert.ok(!isSignificant(fisherDropP(5, 5, 2, 5), 0.05), "5/5 to 2/5 (p = 0.083) is not significant at 0.05");
  // A stricter alpha must still reject the borderline case.
  assert.ok(!isSignificant(p, 0.01), "3/3 to 0/3 is not significant at 0.01");
});

test("signTestP is the exact binomial tail", () => {
  close(signTestP(5, 5), 1 / 32, "5 of 5 down");
  close(signTestP(3, 3), 1 / 8, "3 of 3 down");
  // P(X >= 4) for X ~ Binomial(5, 1/2) = (5 + 1) / 32.
  close(signTestP(4, 5), 6 / 32, "4 of 5 down");
  close(signTestP(0, 4), 1, "none down");
});

test("stratifiedDropP with one stratum is the per-task Fisher test", () => {
  for (const [passesA, nA, passesB, nB] of [
    [3, 3, 0, 3],
    [5, 5, 2, 5],
    [2, 4, 1, 3],
    [0, 3, 3, 3],
  ]) {
    close(stratifiedDropP([{ passesA, nA, passesB, nB }]), fisherDropP(passesA, nA, passesB, nB), `${passesA}/${nA} to ${passesB}/${nB}`);
  }
});

test("stratifiedDropP multiplies independent strata", () => {
  const flip = { passesA: 1, nA: 1, passesB: 0, nB: 1 };
  // Each 1/1 to 0/1 table has the baseline holding the single pass with
  // probability 1/2; all k tables at once is (1/2)^k.
  close(stratifiedDropP([flip, flip]), 1 / 4, "two single-sample flips");
  close(stratifiedDropP([flip, flip, flip]), 1 / 8, "three single-sample flips");
  // 3/3 to 2/3: 5 passes among 6, the baseline holds 3 of them with
  // probability C(5,3) C(1,0) / C(6,3) = 10/20. Six such tasks: (1/2)^6.
  const slip = { passesA: 3, nA: 3, passesB: 2, nB: 3 };
  close(stratifiedDropP(Array.from({ length: 6 }, () => slip)), 1 / 64, "six tasks slipping 3/3 to 2/3");
  // 3/3 to 1/3 is 4/20 per task; three of them: (1/5)^3.
  const drop = { passesA: 3, nA: 3, passesB: 1, nB: 3 };
  close(stratifiedDropP([drop, drop, drop]), 1 / 125, "three tasks dropping 3/3 to 1/3");
});

test("stratifiedDropP convolves strata that move in opposite directions", () => {
  // Task one, 2/2 to 1/2: 3 passes among 4, the baseline holds 1 or 2 of
  // them, each with probability 3/6. Task two, 1/2 to 2/2: the same
  // distribution, observed at its minimum. The sum of the two offsets is
  // 0, 1, 2 with probability 1/4, 1/2, 1/4, and the observed offset is
  // 1 + 0, so p = P(sum >= 1) = 3/4.
  close(
    stratifiedDropP([
      { passesA: 2, nA: 2, passesB: 1, nB: 2 },
      { passesA: 1, nA: 2, passesB: 2, nB: 2 },
    ]),
    3 / 4,
    "one task down, one up",
  );
});

test("stratifiedDropP ignores strata that cannot move and empty sides", () => {
  const drop = { passesA: 3, nA: 3, passesB: 1, nB: 3 };
  // 3/3 to 3/3 has one possible table, so it contributes a factor of 1.
  close(stratifiedDropP([drop, { passesA: 3, nA: 3, passesB: 3, nB: 3 }]), 4 / 20, "an unchanged all-pass task");
  close(stratifiedDropP([drop, { passesA: 0, nA: 0, passesB: 2, nB: 3 }]), 4 / 20, "a task with no graded baseline sample");
  close(stratifiedDropP([]), 1, "no strata");
});

test("compare: the pooled test catches a moderate drop no single task shows", () => {
  // Three tasks drop 3/3 to 1/3 (p = 0.2 each, not significant) and three
  // stay at 3/3. Sign test: 3 down, 0 up, p = 1/8. Pooled: (1/5)^3 = 0.008.
  const tasks = ["a", "b", "c", "d", "e", "f"];
  const baseline = side(Object.fromEntries(tasks.map((id) => [id, repeat("pass", 3)])));
  const candidate = side({
    a: ["pass", "fail", "fail"],
    b: ["pass", "fail", "fail"],
    c: ["pass", "fail", "fail"],
    d: repeat("pass", 3),
    e: repeat("pass", 3),
    f: repeat("pass", 3),
  });
  const result = compare(baseline, candidate);
  assert.equal(result.regressions, 0);
  assert.deepEqual(
    result.rows.map((row) => row.change),
    ["down (noise)", "down (noise)", "down (noise)", "", "", ""],
  );
  assert.deepEqual([result.sign.down, result.sign.up, result.sign.regressed], [3, 0, false]);
  close(result.sign.p, 1 / 8, "sign test");
  assert.deepEqual([result.pooled.passes_a, result.pooled.n_a, result.pooled.passes_b, result.pooled.n_b], [18, 18, 12, 18]);
  close(result.pooled.p, 1 / 125, "pooled test");
  assert.equal(result.pooled.regressed, true);
  assert.deepEqual(result.failures, ["the pooled stratified test is significant"]);
});

test("compare: 3/3 to 0/3 on one task regresses at the default alpha", () => {
  const result = compare(side({ a: repeat("pass", 3), b: repeat("pass", 3) }), side({ a: repeat("fail", 3), b: repeat("pass", 3) }));
  assert.equal(result.rows[0].change, "REGRESSED");
  assert.equal(result.regressions, 1);
  assert.ok(result.failures.includes("1 task(s) regressed beyond noise"));
});

test("compare: identical sides and improvements do not fail", () => {
  const same = { a: ["pass", "pass", "fail"], b: repeat("pass", 3) };
  const unchanged = compare(side(same), side(same));
  assert.deepEqual(unchanged.failures, []);
  assert.deepEqual([unchanged.sign.down, unchanged.sign.up, unchanged.sign.p], [0, 0, 1]);
  // Task a, 2/3 on both sides: 4 passes among 6, the baseline holds 1, 2, or
  // 3 of them with probability 4/20, 12/20, 4/20, so P(X >= 2) = 16/20.
  // Task b (3/3 on both sides) has a single possible table.
  close(unchanged.pooled.p, 16 / 20, "identical sides: pooled p");
  assert.equal(unchanged.pooled.regressed, false);
  const better = compare(side({ a: repeat("fail", 3), b: repeat("fail", 3) }), side({ a: repeat("pass", 3), b: repeat("pass", 3) }));
  assert.deepEqual(better.rows.map((row) => row.change), ["IMPROVED", "IMPROVED"]);
  assert.equal(better.pooled.improved, true);
  assert.equal(better.pooled.regressed, false);
  assert.deepEqual(better.failures, []);
});

test("compare: timeouts, unfinished runs, and errors are not model failures", () => {
  // Six tasks, three samples each. On the candidate side one sample of
  // task a timed out, one of b errored, one of c did not finish: 3 of 18
  // (16.7%) not graded, under the 20% limit. Graded pass rates did not move.
  const tasks = ["a", "b", "c", "d", "e", "f"];
  const baseline = side(Object.fromEntries(tasks.map((id) => [id, repeat("pass", 3)])));
  const candidate = side({
    a: ["pass", "pass", "timeout"],
    b: ["pass", "pass", "error"],
    c: ["pass", "pass", "unfinished"],
    d: repeat("pass", 3),
    e: repeat("pass", 3),
    f: repeat("pass", 3),
  });
  const result = compare(baseline, candidate);
  const a = result.rows[0];
  assert.deepEqual([a.after.passes, a.after.n, a.after.inconclusive], [2, 2, 1]);
  assert.deepEqual(a.after.inconclusive_by_status, { timeout: 1 });
  assert.equal(a.change, "", "2/2 graded is not a drop from 3/3");
  assert.deepEqual([result.sign.down, result.regressions], [0, 0]);
  assert.deepEqual(result.inconclusive.candidate_by_status, { timeout: 1, error: 1, unfinished: 1 });
  assert.deepEqual([result.inconclusive.candidate, result.inconclusive.candidate_samples, result.inconclusive.exceeded], [3, 18, false]);
  assert.deepEqual(result.aggregate.b.failed, 0);
  assert.deepEqual(result.failures, []);
});

test("compare: too many candidate samples without a verdict fail loudly", () => {
  // 4 of 18 (22.2%) is above the 20% limit.
  const tasks = ["a", "b", "c", "d", "e", "f"];
  const baseline = side(Object.fromEntries(tasks.map((id) => [id, repeat("pass", 3)])));
  const candidate = side({
    a: ["pass", "timeout", "timeout"],
    b: ["pass", "pass", "timeout"],
    c: ["pass", "pass", "error"],
    d: repeat("pass", 3),
    e: repeat("pass", 3),
    f: repeat("pass", 3),
  });
  const result = compare(baseline, candidate);
  assert.equal(result.inconclusive.exceeded, true);
  assert.equal(result.regressions, 0, "no task regressed: the samples that ran all passed");
  assert.deepEqual(result.failures, ["4 of 18 candidate sample(s) were not graded (1 error, 3 timeout), above the 20% limit"]);
  // The limit is configurable, and exactly at the limit is allowed.
  assert.equal(compare(baseline, candidate, { maxInconclusive: 0.25 }).inconclusive.exceeded, false);
  const atLimit = compare(side({ a: repeat("pass", 5) }), side({ a: ["pass", "pass", "pass", "pass", "timeout"] }));
  assert.deepEqual([atLimit.inconclusive.fraction, atLimit.inconclusive.exceeded], [0.2, false]);
});

test("compare: a task the candidate could not grade at all fails on its own", () => {
  // One task's three samples all timed out: 3 of 18 is under the limit, and
  // no test can run on it, but it must not pass silently.
  const tasks = ["a", "b", "c", "d", "e", "f"];
  const baseline = side(Object.fromEntries(tasks.map((id) => [id, repeat("pass", 3)])));
  const candidate = side({ ...Object.fromEntries(tasks.map((id) => [id, repeat("pass", 3)])), c: repeat("timeout", 3) });
  const result = compare(baseline, candidate);
  assert.equal(result.rows[2].change, "not graded");
  assert.equal(result.rows[2].p, null);
  assert.equal(result.inconclusive.exceeded, false);
  assert.deepEqual(result.inconclusive.ungraded_tasks, ["c"]);
  assert.deepEqual(result.failures, ["no candidate sample of c was graded"]);
  assert.equal(result.pooled.tasks, 5, "the ungraded task is not a stratum");
});

test("compare: skipped samples are dropped and --shared-only limits the rows", () => {
  const baseline = side({ a: repeat("pass", 3), b: repeat("pass", 3), extra: repeat("pass", 3) });
  const candidate = poolSide([
    {
      tasks: [
        ...repeat("pass", 3).map((status) => ({ id: "a", status })),
        ...repeat("skipped", 3).map((status) => ({ id: "b", status })),
        { id: "new", status: "pass" },
      ],
    },
  ]);
  const all = compare(baseline, candidate);
  assert.deepEqual(all.rows.map((row) => [row.id, row.change]), [
    ["a", ""],
    ["b", "removed"],
    ["extra", "removed"],
    ["new", "new"],
  ]);
  assert.deepEqual(compare(baseline, candidate, { sharedOnly: true }).rows.map((row) => row.id), ["a"]);
  assert.deepEqual([...all.shared], ["a"]);
});
