import { useEffect, useMemo, useState } from "react";
import { isAccountRuntimeEnabled, type AccountRuntimeEnablement, type ModelInfo, type ProviderInfo, type WorkspaceGitActionResult } from "../api";
import { diffRows, diffStats } from "../lib/gitDiffRows";
import { comparisonDiff, comparisonGroups, comparisonInstructions, comparisonReport, startComparison } from "../lib/modelComparison";
import { isChatCapableModel } from "../lib/onboardingModel";
import { modelDevProfile, modelDisplayName, modelImageInputSupport } from "../lib/modelPicker";
import { completeSessionForExport } from "../lib/threadHistory";
import { useSessions, type Session } from "../sessions/store";
import { SheetDialog } from "./SheetDialog";
import "./model-comparison.css";

type Props = {
  sessionId: string;
  models: ModelInfo[];
  enabled: AccountRuntimeEnablement;
  providers: ProviderInfo[];
  draft: string;
  attachmentCount: number;
  hasImage: boolean;
  blocked: boolean;
  send: Parameters<typeof startComparison>[3];
  onOpen: (id: string) => void;
  onClose: () => void;
};

function Candidate({ session, running, canApply, onApply, onOpen }: {
  session: Session;
  running: boolean;
  canApply: boolean;
  onApply: (checkpoint: string) => Promise<void>;
  onOpen: () => void;
}) {
  const retry = session.retryWorkspace!;
  const [snapshot, setSnapshot] = useState<Session>();
  const [diff, setDiff] = useState<WorkspaceGitActionResult>();
  const [confirm, setConfirm] = useState(false);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    if (running || session.messagesHydrated !== false) return;
    let live = true;
    void completeSessionForExport(session.id).then((full) => {
      if (live) setSnapshot(full);
    }).catch((e) => { if (live) setError(String(e)); });
    return () => { live = false; };
  }, [running, session.id, session.updatedAt, session.messagesHydrated]);
  const report = comparisonReport(session.messagesHydrated === false && snapshot ? snapshot.messages : session.messages);
  const waiting = report.reply?.userDecision?.status === "pending" || report.reply?.approval?.status === "pending";
  const stats = useMemo(() => diff && diffStats(diffRows(diff.stdout)), [diff]);
  async function review() {
    setLoading(true);
    setConfirm(false);
    setError("");
    setDiff(undefined);
    try {
      setDiff(await comparisonDiff(retry));
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  }
  const status = retry.adoptedAt ? "Applied" : waiting ? "Needs input" : running ? "Running"
    : retry.comparisonError || report.reply?.streamTerminalOutcome === "interrupted" ? "Interrupted"
    : report.reply ? "Finished" : "Awaiting result";
  return (
    <section className="comparison-candidate">
      <strong>{retry.comparisonModel}</strong>
      <span role="status">{status}</span>
      {retry.comparisonError && <div className="sheet-hint error">{retry.comparisonError}</div>}
      {report.reply && <>
        <span>{report.metrics}</span>
        <div>Tests (model report) · {report.tests || "Not reported"}</div>
      </>}
      <div className="comparison-actions">
        <button type="button" className="btn-ghost" onClick={onOpen}>Open chat</button>
        <button type="button" className="btn-ghost" disabled={loading || running} onClick={() => void review()}>
          {loading ? "Loading..." : diff ? "Refresh diff" : "Review diff"}
        </button>
      </div>
      {error && <div role="alert" className="sheet-hint error">{error}</div>}
      {diff && stats && <>
        <strong>{diff.stdout ? `${stats.files} files · +${stats.additions} −${stats.deletions}` : "No changes"}</strong>
        {diff.stdout && <pre tabIndex={0}>{diff.stdout}</pre>}
        {diff.stdout && diff.checkpoint && canApply && !running && !waiting && (
          confirm ? <>
            <div>Apply this diff to {retry.originalFolder}?</div>
            <div className="comparison-actions">
              <button type="button" className="btn-accent" onClick={() => { setConfirm(false); void onApply(diff.checkpoint!); }}>Confirm apply</button>
              <button type="button" className="btn-ghost" onClick={() => setConfirm(false)}>Cancel</button>
            </div>
          </> : <button type="button" className="btn-accent" onClick={() => setConfirm(true)}>Apply to original...</button>
        )}
      </>}
    </section>
  );
}

export default function ModelComparison({ sessionId, models, enabled, providers, draft, attachmentCount, hasImage, blocked, send, onOpen, onClose }: Props) {
  const sessions = useSessions((s) => s.sessions);
  const generating = useSessions((s) => s.generatingSessionIds);
  const hostBusy = useSessions((s) => s.hostBusySessionIds);
  const current = sessions.find((item) => item.id === sessionId)!;
  const candidate = current.retryWorkspace?.comparisonModel ? current.retryWorkspace : undefined;
  const sourceId = candidate?.sourceSessionId ?? sessionId;
  const groups = comparisonGroups(sessions, sourceId);
  const [base, setBase] = useState(candidate?.baseCheckpoint ?? groups[0]?.[0] ?? "");
  const group = groups.find(([key]) => key === base)?.[1] ?? [];
  const [working, setWorking] = useState(false);
  const [error, setError] = useState("");
  const choices = useMemo(() => models.flatMap((model) => {
    if (!isChatCapableModel(model) || !isAccountRuntimeEnabled(model.id, enabled) || model.capabilities?.toolUse === false) return [];
    if (hasImage && modelImageInputSupport(model) === "unsupported") return [];
    const profile = modelDevProfile(model, model.id, { providers, toolIntent: true });
    return profile.setupTone === "ready" ? [{ id: model.id, label: `${modelDisplayName(model)} · ${profile.routeLabel}` }] : [];
  }), [models, enabled, providers, hasImage]);
  const [selection, setSelection] = useState([choices.find((choice) => choice.id === current.settings?.model)?.id ?? "", "", ""]);
  const targets = selection.filter(Boolean);
  const ready = targets.length >= 2 && new Set(targets).size === targets.length &&
    targets.every((id) => choices.some((choice) => choice.id === id));
  const running = (id: string) => generating.includes(id) || hostBusy.includes(id);
  const canApply = !working && !running(sourceId) && !group.some((item) => item.retryWorkspace?.comparisonWinner);
  async function perform(action: () => Promise<void>) {
    setWorking(true);
    setError("");
    try {
      await action();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setWorking(false);
    }
  }
  return (
    <SheetDialog title="Compare models" testId="model-comparison" className="sheet comparison-sheet" onClose={() => { if (!working) onClose(); }}>
      <div className="sheet-header">
        <h2>Compare models</h2>
        <button type="button" className="icon-btn" aria-label="Close" disabled={working} onClick={onClose}>×</button>
      </div>
      {groups.length > 0 && (
        <select aria-label="Comparison" value={base} disabled={working} onChange={(e) => { setError(""); setBase(e.target.value); }}>
          {!candidate && <option value="">New comparison</option>}
          {groups.map(([key, items]) => <option key={key} value={key}>
            {new Date(items[0].retryWorkspace!.createdAt).toLocaleString()} · {comparisonReport(items[0].messages).task?.slice(0, 72) || items.map((s) => s.retryWorkspace?.comparisonModel).join(", ")}
          </option>)}
        </select>
      )}
      {error && <div role="alert" className="sheet-hint error">{error}</div>}
      {!base ? <>
        <p className="sheet-sub">Each model gets the chat history and this draft in a separate Git worktree. Each run may incur charges. The draft stays here.</p>
        <pre>{draft.trim() || "Type a task in the composer first."}{draft.trim() && "\n\n" + comparisonInstructions}</pre>
        {attachmentCount > 0 && <span>Attachments included · {attachmentCount}</span>}
        {selection.map((value, i) => (
          <select key={i} aria-label={`Model ${i + 1}`} disabled={working} value={value}
            onChange={(e) => setSelection(selection.map((id, index) => index === i ? e.target.value : id))}>
            <option value="">{i === 2 ? "Add a third model (optional)" : `Choose model ${i + 1}`}</option>
            {choices.map(({ id, label }) => <option key={id} value={id} disabled={value !== id && targets.includes(id)}>{label}</option>)}
          </select>
        ))}
        {blocked ? <p className="sheet-sub">Use an idle chat with a regular task and no active agent, review, plan or goal mode.</p>
          : choices.length < 2 && <p className="sheet-sub">Connect at least two available coding models.</p>}
        <button type="button" className="btn-accent" disabled={working || blocked || !ready || !draft.trim()}
          onClick={() => void perform(async () => setBase(await startComparison(current, targets, draft, send)))}>
          {working ? "Preparing worktrees..." : "Run in parallel"}
        </button>
      </> : <>
        <p className="sheet-sub">{group[0]?.retryWorkspace?.comparisonWinner
          ? `Applied ${group[0].retryWorkspace.comparisonWinner} to ${group[0].retryWorkspace.originalFolder}.`
          : "Open a chat to handle approvals. Review each worktree against the shared starting point before applying one result."}</p>
        <div className="comparison-grid">
          {group.map((session) => (
            <Candidate key={session.id} session={session} running={running(session.id)} canApply={canApply}
              onOpen={() => { if (!working) { onClose(); onOpen(session.id); } }}
              onApply={(checkpoint) => perform(async () => {
                const retry = session.retryWorkspace!;
                const result = await comparisonDiff(retry, checkpoint);
                for (const item of group) {
                  useSessions.getState().setRetryWorkspace(item.id, {
                    ...item.retryWorkspace!, comparisonWinner: retry.comparisonModel,
                    ...(item.id === session.id && { adoptedAt: Date.now(), applyUndoCheckpoint: result.undo_checkpoint }),
                  });
                }
              })} />
          ))}
        </div>
      </>}
    </SheetDialog>
  );
}
