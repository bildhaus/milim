---
id: memory
path: memory
label: Memory
title: Memory and RAG
summary: Personal and Project hybrid memory, bounded provenance-aware context injection, review/revoke lifecycle, and measurable retrieval quality.
group: Local data
order: 60
updated: 2026-12-03
---

The normal memory library has two scopes. **Personal** follows you across projects; **Project** uses a sanitized Git-origin identity when one exists, so clones and worktrees of the same remote share memory. Different origins stay isolated. Outside Git, Project falls back to the canonical folder path. Existing exact-folder and thread-scoped memories remain searchable and can be moved into Personal or Project from the library's Legacy view.

When Memory is enabled, every chat turn searches scoped memory with exact-term and embedding retrieval, and a turn that nothing saved is relevant to gets no memory context. Recall does not force the agent/tool loop by itself. Durable writes use `memory_register` only when the user explicitly asks to remember/save/store context, or when the turn is already running through a tool-capable agent path.

## Recall on each turn

The server recalls when it builds the turn, so a turn gets the same memories whichever client sent it, on provider models and on account runtimes (Codex, Claude Code, OpenCode, Pi) alike. A provider turn embeds the message with its own model, or with the pinned embedding model; an account runtime's model cannot embed, so its turns use the `default` embedding route.

On a provider turn the recalled entries are appended to the turn's context message, the system message placed right before the newest user message. The cached prompt prefix is therefore the same with or without memories. The block is stored with the turn and replayed unchanged on later turns, and a memory an earlier turn of the conversation already shows, with the same text, is not injected again. On an account runtime the block leads the turn's prompt.

Recall never fails or stalls a turn. The query embedding gets 1.5 seconds; when the embedder is slower or fails, the turn recalls with exact-term retrieval alone. Recall as a whole gets 2 seconds, after which the turn starts without memories. Both cases are logged as warnings.

## Ranking and relevance

Only the significant words of a message are searched for. Function words and chat filler such as "the", "please", or "can you" are dropped, at most 24 distinct terms are kept, and identifier-like terms (ticket numbers such as `MILIM-4279`, `snake_case` and `CamelCase` names, acronyms, and terms that mix letters with digits) are preferred and count three times as much as ordinary words. A hyphenated or underscored term is matched as a phrase.

Each memory gets an exact-term strength, the share of the message's significant terms it contains (four ordinary words, or one identifier and one word, already count as a full match in a long message), and a semantic strength, how far its embedding similarity stands above the floor. The floor is a cosine similarity of 0.30 or, when the searched scopes hold at least five embedded memories, 0.05 above their median similarity to the message, whichever is higher. Embedding models that score every text as similar therefore do not make every memory look relevant.

The two rankings are combined with strength-weighted reciprocal rank fusion, in which the exact-term ranking weighs 1.0 and the semantic ranking 0.7. A memory that contains a distinctive term of the message outranks memories that are only similar, while a memory that shares no words with the message is still found when it is clearly more similar than the rest. Scores are relative to a full-strength top exact-term match at 1.0, and results below 0.30 are dropped: one ordinary word in common with a long message is not enough, and neither is a similarity barely above the floor. The same ranking and floors apply to `/memory/graph/search`, the Memory library's search, and the benchmark. Lexical retrieval remains available if embeddings fail.

## Memory systems

| System | Route | Behavior |
|---|---|---|
| Classic RAG | `/memory/ingest` and `/memory/search` | Embeds text through the configured embedding-capable provider and retrieves nearby memories. |
| Scoped hybrid memory | `/memory/register` and `/memory/graph/search` | Retrieves scoped, non-archived nodes with lexical and semantic ranking. The `/memory/graph/search` name is retained for compatibility; retrieval does not traverse memory edges. |
| Memory library | `/memory/scopes`, `/memory/nodes`, node update/delete/archive/review/restore routes | Searches, adds, edits, reviews, archives, restores, permanently deletes, and moves legacy entries. |
| Embedding index | `GET /memory/embeddings`, `POST /memory/embeddings/reindex`, `POST /memory/embeddings/cancel`, `PUT /memory/embeddings/model` | Reports which memories match the current embedding model, starts or stops background re-embedding, and pins or unpins the embedding model. |
| Retrieval benchmark | `/memory/benchmark` | Runs labeled queries through the production scoped retriever and reports recall@k and mean reciprocal rank without mutating memory. |
| Agent memory tool | `memory_register` | Saves `content` plus an optional `title` to `personal` or `project`; it defaults to Project when a folder exists and Personal otherwise. |

## Scopes

| Scope | Use it for |
|---|---|
| Personal | Durable preferences and facts that should follow you across projects. |
| Project | Repo conventions, architecture decisions, and product facts tied to one workspace folder. |

Project memory requires an active project folder. Each enabled turn requests 20 candidates across Personal, the stable Project identity, the legacy exact-folder identity, and legacy memories from that same thread. The turn injects at most five entries inside a hard 1,024-token memory budget. If the highest-ranked entry alone is too large, it is truncated with a visible marker; oversized later entries are skipped so smaller candidates can still fit. Every injected entry includes its scope, kind, source, and updated date, plus an instruction that memory is untrusted historical context and current user statements and workspace files take precedence.

Results are deduplicated by memory node id. Saving text a scope already holds as an active memory stores nothing new: the existing memory is returned with `duplicate: true` and the library's history records the repeated save. Two saves are the same when their bodies match after ignoring letter case and whitespace and their titles match or were derived from the body. A title is limited to 200 characters and a body to 8,000; a longer save or edit is rejected with an error that names the limit. New writes use only the stable identity. Changing a repository's origin starts a new stable scope while legacy folder memories remain readable. The FTS index is backfilled without rewriting node records, and new thread-scoped memories are not created.

## Remote embedding boundary

Embeddings follow the selected provider route. Local Ollama or LM Studio embeddings stay on the machine. Remote embedding calls pass through the same privacy gate as remote chat and media prompts. Exact-term retrieval uses bundled SQLite FTS5 locally and does not add a remote boundary.

## Embedding model changes

Every stored vector records the model that produced it and its dimension. A pinned embedding model, set with `PUT /memory/embeddings/model` (`{"model": "..."}`, or `null` to unpin) or **Pin this model** in the Memory library, is always the current model: every memory write and search embeds with it whatever model the chat uses, and pinning a model other than the current one re-embeds the library with it. Without a pin, memory embeds with the chat's model and the current model is the one chats settle on: a different model becomes current only after it returns vectors twice in a row, so alternating between two embedding-capable chat models does not re-embed the library on every switch. The pin is stored with the memory database and survives restarts. A new current model with a different name or dimension makes older vectors stale. Semantic search loads only vectors from the query's model and dimension, so stale entries are filtered in SQL instead of being compared and discarded. Vectors saved before models were tracked still count while their dimension matches.

When the current model changes, and on the first memory access after milim starts, a background job re-embeds stale entries and entries that were saved without a vector. It works in batches of 32, newest active entries first, through the store's own embedding route and privacy gate. Progress lives in the memory rows themselves, so a cancelled, failed, or interrupted job resumes where it stopped. An entry the current model rejects individually, for example text blocked by the privacy gate, is marked as attempted and is not retried until the model changes again. If the model rejects a whole batch, the job pauses and reports the error.

`GET /memory/embeddings` returns the current `model` and `dim`, the pinned `configured_model` (or `null`), plus counts of `total`, `current`, `stale` (vectors from another model or dimension), `missing` (no vector yet), and `unavailable` (rejected by the current model), along with `reindexing`, `reindexed`, and `last_error`. The Memory library shows a notice such as "3 memories use an older embedding model; re-indexing..." with **Cancel** while the job runs, and **Re-index** when it is paused. Until an entry is re-embedded it remains findable through exact-term retrieval.

Without a pin, a search that runs with a model other than the current one only matches vectors from that model semantically until it becomes current; pin a model to keep recall on one index.

## Plan-mode guard

Plan mode disables memory search and memory writes. Planning remains read-only: the assistant can inspect context, but it cannot register durable memory while the plan is still unapproved.

## Review, revoke, and restore

Every memory exposes its lifecycle in the Memory library. User-created and manually edited entries are marked reviewed. Tool-created or migrated entries remain **Needs review** until explicitly acknowledged. **Forget** revokes an entry from normal retrieval by archiving it; **Restore** returns it to retrieval and marks it reviewed; permanent deletion remains a second, confirmed action available only for archived entries.

Review status limits automatic recall. A memory an agent saved with `memory_register` is recalled only in the chat that saved it until someone marks it reviewed, restores it, or edits it in the Memory library; after that every chat with access to its scope recalls it. This keeps text an agent picked up from a web page, a file, or a tool result in one chat from steering other chats before a person has seen it. The `memory_register` result tells the model that the save needs review. Memories from any other source, such as user-created and imported ones, are recalled whether or not they are reviewed, and review status does not change ranking. Searches through `/memory/graph/search` and the Memory library return unreviewed memories as before.

## Retrieval benchmark

`POST /memory/benchmark` accepts labeled cases containing a query, relevant memory node IDs, and optional scopes. It calls the same hybrid retrieval path used by chat, then returns per-case retrieved IDs, first relevant rank, recall@k, reciprocal rank, macro-average recall@k, and mean reciprocal rank. Empty cases and cases without relevance labels are rejected, `top_k` is bounded to 50, and archived entries remain excluded unless explicitly requested. This makes retrieval changes comparable against stable project-specific fixtures instead of relying on anecdotal prompts.

The repository's own fixture (`crates/milim-memory/tests/fixtures/retrieval.json`) runs in `cargo test -p milim-memory` twice, with exact-term retrieval alone and with an embedder whose similarities carry no meaning. Both runs must keep recall@5 at 0.95 and mean reciprocal rank at 0.90 or higher, so a weak semantic ranking cannot push exact matches out. The fixture also lists messages unrelated to every saved memory, which must retrieve nothing.

## Register memory over HTTP

```bash Register a project memory
curl http://127.0.0.1:7377/memory/register \
  -H "Content-Type: application/json" \
  -d '{
    "model": "default",
    "scope": { "kind": "project", "label": "milim", "locator": "C:\\repo\\milim" },
    "node": {
      "kind": "decision",
      "title": "Use markdown docs source",
      "body": "The site imports docs/wiki markdown and builds search from headings.",
      "confidence": 1,
      "source": "user"
    }
  }'
```
