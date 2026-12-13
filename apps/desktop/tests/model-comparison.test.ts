import { deepEqual, equal, match, ok, rejects } from "node:assert/strict";
import type { Session } from "../src/sessions/store.js";
import { useSessions } from "../src/sessions/store.js";
import { comparisonDiff, comparisonGroups, comparisonInstructions, comparisonReport, startComparison } from "../src/lib/modelComparison.js";

const source: Session = {
  id: "main", title: "Fix", createdAt: 1, updatedAt: 1,
  settings: { ...useSessions.getState().getSettings("main"), model: "local", folder: "/project" },
  messages: [{ id: "row", canonicalId: "boundary", role: "assistant", content: "Tests: inherited" }],
};
useSessions.setState({ activeId: source.id, sessions: [source] });
const calls: Record<string, string>[] = [];
let index = 0;
let fail = false;
let rejectBranch = false;
globalThis.fetch = (async (_url: unknown, init?: RequestInit) => {
  const req = JSON.parse(String(init?.body));
  if (req.action) {
    equal(req.folder, "/project");
    calls.push(req);
    if (req.action === "checkpoint") return Response.json({ ok: true, checkpoint: "base" + index, root: "/project" });
    if (req.action === "create_retry_worktree") {
      if (fail && index === 4) return Response.json({ ok: false, message: "disk full" });
      return Response.json({ ok: true, worktree: "/tree" + ++index });
    }
    if (req.action === "remove_retry_worktree") return Response.json({ ok: true });
    if (req.action === "review_retry_worktree") return Response.json({ ok: true, checkpoint: "review", stdout: "+winner" });
    if (req.action === "apply_retry_worktree") return Response.json({ ok: false, message: "Conflicts", conflicts: ["changed.rs"] });
  }
  equal(req.kind, "thread.create");
  equal(req.payload.source_thread_id, "main");
  equal(req.payload.through_message_id, "boundary");
  equal(req.payload.settings.folder, "/tree" + index);
  if (rejectBranch) return Response.json({ status: "failed", message: "boundary deleted" });
  const session = { ...source, id: req.thread_id, settings: { ...source.settings, ...req.payload.settings } };
  return Response.json({ status: "applied", data: { session } });
}) as typeof fetch;

const sent: string[] = [];
let finish!: () => void;
const waiting = new Promise<void>((resolve) => { finish = resolve; });
const send = async (id: string, model: string, text: string) => {
  const session = useSessions.getState().sessions.find((s) => s.id === id)!;
  equal(session.retryWorkspace?.comparisonModel, model);
  equal(session.settings?.model, model);
  equal(session.settings?.folder, session.retryWorkspace?.worktreeFolder);
  equal(text, "task\n\n" + comparisonInstructions);
  sent.push(model);
  await waiting;
  return { status: "done" };
};
await rejects(startComparison(source, ["local", "local"], "task", send), /different models/);
equal(calls.length, 0);
const models = ["claude:one", "codex:two", "local"];
const base = await startComparison(source, models, "task", send);
deepEqual(sent, models, "all children should start before any finishes");
finish();
equal(useSessions.getState().activeId, "main");
equal(useSessions.getState().projects.some((p) => p.folder.startsWith("/tree")), false);
deepEqual(calls.slice(1).map((r) => r.checkpoint), [base, base, base]);
const groups = comparisonGroups(useSessions.getState().sessions, source.id);
equal(groups.length, 1);
equal(groups[0][1].length, 3);
const retry = groups[0][1][0].retryWorkspace!;
const diff = await comparisonDiff(retry);
ok(diff.checkpoint);
await rejects(comparisonDiff(retry, diff.checkpoint), /changed.rs/);
equal(calls.at(-1)?.diff_base, "review");
equal(calls.at(-1)?.worktree, retry.worktreeFolder);
equal(comparisonReport(source.messages).tests, undefined);
const report = comparisonReport([...source.messages,
  { role: "user", runId: "new", content: "task\n\n" + comparisonInstructions },
  { role: "assistant", runId: "new", content: "ok\n**Tests:** pnpm test passed", metrics: {
    model: "local", startedAt: 1, endedAt: 2001, durationMs: 2000, costUsd: 0.01,
  } },
]);
equal(report.task, "task");
equal(report.tests, "pnpm test passed");
match(report.metrics, /2[.]0s/);
match(report.metrics, /0.01/);
fail = true;
await rejects(startComparison(source, models, "task", send), /disk full/);
deepEqual(sent, models, "a partial setup should not send any prompts");
equal(comparisonGroups(useSessions.getState().sessions, source.id).length, 2);
fail = false;
rejectBranch = true;
await rejects(startComparison(source, models, "task", send), /boundary deleted/);
equal(calls.at(-1)?.action, "remove_retry_worktree");
equal(calls.at(-1)?.worktree, "/tree5");
deepEqual(sent, models);
