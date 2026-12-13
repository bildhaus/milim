import { useEffect, useState } from "react";
import { Trash, X } from "./icons";
import { completeSessionForExport } from "../lib/threadHistory";
import { extractWorkflowSteps, parseWorkflows, resolveWorkflow, workflowInputs, type Workflow } from "../lib/workflows";
import { readUserStateKey, writeUserStateKey } from "../persistence/userStateStorage";
import { SheetDialog } from "./SheetDialog";
import "./workflows.css";

const STORAGE_KEY = "milim.workflows.v1";
const blank: Workflow = { id: "", name: "", steps: [""] };

export default function WorkflowSheet({ sessionId, model, folder, blocked, onRun, onClose }: {
  sessionId: string;
  model: string;
  folder: string;
  blocked: boolean;
  onRun: (steps: string[]) => void;
  onClose: () => void;
}) {
  const [saved, setSaved] = useState<Workflow[] | null>(null);
  const [draft, setDraft] = useState(blank);
  const [values, setValues] = useState(new Map<string, string>());
  const [review, setReview] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [working, setWorking] = useState(false);
  const [error, setError] = useState("");

  function select(item: Workflow) {
    setDraft(item);
    setValues(new Map());
    setDeleting(false);
    setError("");
  }

  useEffect(() => {
    let closed = false;
    void (async () => {
      try {
        const items = parseWorkflows(await readUserStateKey(STORAGE_KEY));
        if (closed) return;
        setSaved(items);
        setDraft(items[0] ?? blank);
      } catch {
        if (!closed) setError("Could not load local workflows. Reopen this sheet to try again.");
      }
    })();
    return () => { closed = true; };
  }, []);

  async function extract() {
    setWorking(true);
    try {
      const source = await completeSessionForExport(sessionId);
      const steps = extractWorkflowSteps(source.messages);
      if (!steps.length) setError("No completed text prompts found. You can write your own steps here.");
      else select({ id: "", name: source.title, steps });
    } catch (err) {
      setError(String(err));
    } finally {
      setWorking(false);
    }
  }

  async function save(remove = false) {
    if (!saved) return;
    setWorking(true);
    try {
      const items = saved.filter((item) => item.id !== draft.id);
      if (!remove) items.unshift({ ...draft, name: draft.name.trim(), id: draft.id || crypto.randomUUID() });
      await writeUserStateKey(STORAGE_KEY, JSON.stringify(items));
      setSaved(items);
      if (remove) select(items[0] ?? blank);
      else {
        setDraft(items[0]);
        setError("");
      }
    } catch (err) {
      setError(String(err));
    } finally {
      setWorking(false);
    }
  }

  const steps = resolveWorkflow(draft.steps, values);
  const inputs = workflowInputs(draft.steps);
  const unchanged = saved?.includes(draft);
  const canSave = draft.name.trim() && draft.steps.every((step) => step.trim());
  return (
    <SheetDialog className="sheet workflow-sheet" title="Workflows" testId="workflow-sheet" onClose={onClose}>
      <div className="sheet-header">
        <h2>{review ? "Review workflow" : "Workflows"}</h2>
        <button type="button" className="icon-btn" aria-label="Close" onClick={onClose}><X size={16} /></button>
      </div>
      {error && <div role="alert" className="sheet-hint error">{error}</div>}
      {saved && (review && steps ? <>
        <p className="sheet-sub">Send these prompts in order in this chat with {model}{folder && " in " + folder}. Each turn may use tools and incur charges. Switching chats stops the remaining steps.</p>
        <ol>{steps.map((step, i) => <li key={i}>{step}</li>)}</ol>
        <div className="workflow-actions">
          <button type="button" className="btn-ghost" onClick={() => setReview(false)}>Edit steps</button>
          <button type="button" className="btn-accent" disabled={blocked} onClick={() => onRun(steps)}>
            Run {steps.length} {steps.length === 1 ? "step" : "steps"}
          </button>
        </div>
      </> : deleting ? <>
        <p>Delete "{draft.name}" from this device?</p>
        <div className="workflow-actions">
          <button type="button" className="btn-ghost" onClick={() => setDeleting(false)}>Cancel</button>
          <button type="button" className="btn-accent" disabled={working} onClick={() => void save(true)}>Confirm delete</button>
        </div>
      </> : <>
        <fieldset disabled={working}>
          <div className="workflow-actions">
            <select aria-label="Saved workflows" value={draft.id}
              onChange={(e) => select(saved.find((item) => item.id === e.target.value) ?? blank)}>
              <option value="">New workflow</option>
              {saved.map((item) => <option key={item.id} value={item.id}>{item.name}</option>)}
            </select>
            <button type="button" className="btn-ghost" onClick={() => void extract()}>Extract from chat</button>
          </div>
          <p className="sheet-sub">Extract completed text prompts or write your own. Replace private details with {"{{name}}"} before saving locally.</p>
          <input aria-label="Workflow name" placeholder="Workflow name" value={draft.name}
            onChange={(e) => setDraft({ ...draft, name: e.target.value })} />
          {draft.steps.map((step, i) => (
            <div className="workflow-actions" key={i}>
              <span>{i + 1}</span>
              <textarea aria-label={"Step " + (i + 1)} rows={3} value={step} placeholder="Write a prompt"
                onChange={(e) => setDraft({ ...draft, steps: draft.steps.map((item, n) => n === i ? e.target.value : item) })} />
              <button type="button" className="icon-btn" aria-label={"Remove step " + (i + 1)} disabled={draft.steps.length === 1}
                onClick={() => setDraft({ ...draft, steps: draft.steps.filter((_, n) => n !== i) })}><X size={14} /></button>
            </div>
          ))}
          <div className="workflow-actions">
            <button type="button" className="btn-ghost" onClick={() => setDraft({ ...draft, steps: [...draft.steps, ""] })}>Add step</button>
            {draft.id && <button type="button" className="icon-btn" aria-label="Delete workflow" onClick={() => setDeleting(true)}><Trash size={14} /></button>}
            <button type="button" className="btn-ghost" disabled={!canSave || unchanged}
              onClick={() => void save()}>{unchanged ? "Saved locally" : "Save workflow"}</button>
          </div>
          {inputs.length > 0 && <p className="sheet-sub">Fill in values for this run. Saved workflows keep the placeholders.</p>}
          {inputs.map((key) => (
            <label key={key}>{key}
              <input value={values.get(key) ?? ""} onChange={(e) => setValues(new Map(values).set(key, e.target.value))} />
            </label>
          ))}
          <button type="button" className="btn-accent" disabled={blocked || !steps} onClick={() => setReview(true)}>Review steps</button>
        </fieldset>
      </>)}
      {blocked && <p className="sheet-sub">To run, use an idle chat with a chat model, an empty queue and no pending decisions, attachments or special modes.</p>}
    </SheetDialog>
  );
}
