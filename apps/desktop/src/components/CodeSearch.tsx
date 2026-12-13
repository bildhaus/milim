import { useEffect, useRef, useState } from "react";
import { searchWorkspaceCode, type CodeSearchResults } from "../api";
import { formatCodeExcerpt } from "../lib/codeExcerpt";
import { folderLabel } from "../lib/projectColors";
import { SheetDialog } from "./SheetDialog";
import { Refresh, X } from "./icons";
import "./code-search.css";

export default function CodeSearch({ workspace, onInsert, onClose }: {
  workspace: string;
  onInsert: (text: string) => void;
  onClose: () => void;
}) {
  const input = useRef<HTMLInputElement>(null);
  const [query, setQuery] = useState("");
  const [results, setResults] = useState<CodeSearchResults>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => { input.current?.focus(); }, []);

  async function search(refresh: boolean) {
    if (busy || !query.trim()) return;
    setError("");
    setResults(undefined);
    setBusy(true);
    try {
      setResults(await searchWorkspaceCode(workspace, query.trim(), refresh));
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <SheetDialog title="Search code" className="sheet code-search" onClose={onClose}>
      <div className="sheet-header">
        <div>
          <h2>Search code</h2>
          <p className="sheet-sub">Search {folderLabel(workspace, "this project")} locally. Add an excerpt to your draft to share it.</p>
        </div>
        <button type="button" className="icon-btn" aria-label="Close search" onClick={onClose}><X size={16} /></button>
      </div>
      <form onSubmit={(event) => { event.preventDefault(); void search(false); }}>
        <input ref={input} className="app-confirmation-input" aria-label="Search code" value={query} maxLength={200} readOnly={busy}
          placeholder="Symbol, dependency or pattern"
          onChange={(event) => { setQuery(event.currentTarget.value); setError(""); setResults(undefined); }} />
        <button className="btn-accent" type="submit" disabled={busy || !query.trim()}>Search</button>
        <button className="icon-btn" type="button" title="Rebuild index and search" aria-label="Rebuild index and search"
          disabled={busy || !query.trim()} onClick={() => void search(true)}><Refresh size={15} /></button>
      </form>
      {busy && <p role="status" className="sheet-hint">Searching local files...</p>}
      {error && <p role="alert" className="sheet-hint error">{error}</p>}
      {results && <>
        <p role="status" className="sheet-hint">
          {results.hits.length ? `Showing ${results.hits.length} matches` : "No matches"} · {results.files} files indexed
          {results.limited && " · Partial index. Select a smaller folder to narrow the search."}
        </p>
        <div className="code-search-results">
          {results.hits.map((hit) => (
            <article key={`${hit.path}:${hit.line}`}>
              <header>
                <div>
                  <strong>{hit.path}:{hit.line}</strong>
                  <div>{hit.kind} {hit.symbol}{hit.via && ` · Related through ${hit.via}`}</div>
                </div>
                <button className="btn-ghost" type="button" onClick={() => onInsert(formatCodeExcerpt(hit))}>Add to draft</button>
              </header>
              <pre tabIndex={0}>{hit.text}</pre>
            </article>
          ))}
        </div>
      </>}
    </SheetDialog>
  );
}
