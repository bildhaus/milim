---
id: api
path: api
label: API
title: HTTP API surface
summary: OpenAI-compatible, Anthropic-compatible, Ollama-compatible, providers, media, workspace, MCP, Agents, Worker Runs, memory, privacy, skills, schedules, mobile, and account runtime routes.
group: Reference
order: 90
updated: 2026-12-03
---

The standalone server accepts static bearer keys or `msk-v1` access keys when configured in `~/.milim/config/server.json`. The desktop app uses its own per-launch bearer token and resolves the actual loopback port through Tauri.

Every listener validates the request `Host` header and answers `403` for names it does not serve, so a web page cannot reach milim by pointing its own DNS name at your machine. A loopback listener accepts `localhost`, `127.0.0.1`, and `[::1]` on any port. `milim serve --expose` and the mobile listener also accept IP literals, `*.local`, `*.ts.net`, and this machine's host name. Add other names, such as a reverse proxy's, with the comma-separated `MILIM_ALLOWED_HOSTS` environment variable.

## Run the standalone server

```powershell Run the CLI server
cargo build --release
$env:MILIM_REMOTE_BASE_URL = "http://localhost:11434/v1"
cargo run -p milim-cli -- serve
```

In another terminal:

```powershell Probe the CLI server
cargo run -p milim-cli -- status
cargo run -p milim-cli -- models
```

```powershell OpenAI-compatible chat
curl http://127.0.0.1:7377/v1/chat/completions `
  -H "Content-Type: application/json" `
  -d '{"model":"llama3.2","messages":[{"role":"user","content":"hello"}],"stream":true}'
```

| Command | Use |
|---|---|
| `serve [--port N] [--expose]` | Start the HTTP server. |
| `status [--url URL] [--port N] [--token T] [--json]` | Probe a running server. |
| `models [--url URL] [--port N] [--token T] [--json]` | List server models. |
| `run [--url URL] [--port N] [--token T] <model> [prompt...]` | One-shot chat or interactive REPL through a running server. |
| `keys identity` | Print this machine identity address. |
| `keys mint [--audience A] [--label L] [--expires-secs N]` | Mint an `msk-v1` access token. |
| `mcp [--url URL] [--port N] [--token T]` | Run a stdio MCP bridge to the local server. |
| `replay [--url URL] [--token T] [--step N] [--model M] [--dry-run] [--json] <run-id>` | Replay one recorded model step of a canonical run through `POST /control/v1/runs/{run_id}/replay`. Point `--url` at the desktop mobile/control URL with a paired device key; `milim serve` has no canonical run store. |
| `version` | Print the binary version. |

## Compatible APIs

| API | Endpoint | Use |
|---|---|---|
| OpenAI chat | `POST /v1/chat/completions` | OpenAI-compatible SDKs and tools. |
| OpenAI responses | `POST /v1/responses` | Responses-compatible clients, including `input`, `instructions`, `tools`, streaming, reasoning effort, and `text.format`. |
| OpenAI completions | `POST /v1/completions` | Legacy prompt-completion clients. |
| OpenAI models | `GET /v1/models` | Model discovery. |
| OpenAI embeddings | `POST /v1/embeddings` | Embedding-compatible clients. |
| Anthropic messages | `POST /anthropic/v1/messages` | Claude Messages-compatible clients. |
| Ollama chat | `POST /api/chat` | Ollama clients that speak `/api/chat`, including `think` and streamed or final `message.thinking`. |
| Ollama generate | `POST /api/generate` | Ollama prompt-style generation, including `prompt`, `suffix`, `raw`, `options`, `think`, and `format`; empty-prompt `keep_alive` lifecycle calls are forwarded to native Ollama backends when available. |
| Ollama tags | `GET /api/tags` | Ollama-style model discovery. |

Structured-output controls are passed through to the selected backend: OpenAI `response_format`, Responses `text.format`, and Ollama `format` are normalized onto the internal completion request where supported. On `/anthropic/v1/messages`, a backend stop because the context window filled up is reported as `stop_reason: "model_context_window_exceeded"`.

Multimodal compatibility inputs remain provider-native: OpenAI Chat uses `image_url` content parts, Responses accepts `input_image`, Ollama accepts message `images`, and Anthropic Messages accepts base64 or HTTP(S) URL image sources. Malformed or unsupported Anthropic sources return an invalid-request error instead of being discarded. Gemini receives uploaded bytes as `inline_data`; only genuine `generativelanguage.googleapis.com/.../files/...` URIs become `file_data`, and arbitrary web image URLs fail validation without a server-side downloader.

Root aliases are also mounted for OpenAI chat, completions, models, and embeddings: `/chat/completions`, `/completions`, `/models`, and `/embeddings`.

## Route groups

| Area | Routes |
|---|---|
| Provider registry | `GET/POST /providers`, `GET /providers/discover`, `DELETE /providers/{id}` |
| Media | `GET /media/models`, `GET /media/model-schema`, `GET /media/status`, authenticated `GET /media/content`, `POST /media/generate`, `GET /media/library`, `POST /media/library/{id}/refresh`, `GET /media/library/{id}/content/{index}`, `DELETE /media/library/{id}` |
| Workspace | `GET/POST /workspace`, `GET /workspace/git`, `POST /workspace/git/action` (`diff`, sync, commit, checkpoint, restore checkpoint, create/apply/remove Hot Swap retry worktree) |
| Preview apps | `GET /preview-apps/{runtime_id}`, `POST /preview-apps/{runtime_id}/stage`, `POST /preview-apps/{runtime_id}/start`, command-free workspace HTML `POST /preview-apps/{runtime_id}/static`, `POST /preview-apps/{runtime_id}/stop`, `POST /preview-apps/{runtime_id}/restart`, `GET /preview-apps/{runtime_id}/logs` |
| MCP | `GET /mcp/tools`, `POST /mcp/call`, host-only `POST /mcp/apps/resources/read`, host-only `POST /mcp/apps/tools/call`, ephemeral `GET /mcp/apps/views/{id}`, `GET/POST /mcp/servers`, `POST /mcp/servers/test`, `POST /mcp/servers/{id}/test`, `DELETE /mcp/servers/{id}`, `POST /mcp/servers/{id}/reconnect`, `POST/DELETE /mcp/servers/{id}/auth` |
| Agents | `POST /agents/run`, `GET/POST /agents`, `GET/PUT/DELETE /agents/{id}`, `POST /agents/{id}/run` |
| Worker Runs | `GET/POST /worker-runs`, `GET/DELETE /worker-runs/{id}`, cursor-aware `GET /worker-runs/{id}/events?after_seq=N`, `POST /worker-runs/{id}/start`, `POST /worker-runs/{id}/stop`, `POST /worker-runs/{id}/tasks/{task_id}/retry`; writer diff review/apply routes are scoped to a worker in the Run. |
| Threads | `GET /threads/{id}` (`include_events=true&event_limit=N` returns `event_count` and `events_truncated`), `DELETE /threads/{id}`, `GET /threads/{id}/children`, `GET /threads/{id}/events`, `POST /threads/{id}/stop` |
| Memory | `POST /memory/ingest`, `POST /memory/search`, `POST /memory/register`, `POST /memory/graph/search`, `POST /memory/benchmark`, `GET /memory/scopes`, `GET /memory/nodes`, node update/delete/archive/review/restore routes, `GET /memory/embeddings`, `POST /memory/embeddings/reindex`, `POST /memory/embeddings/cancel`, `PUT /memory/embeddings/model` |
| Workspace context | `GET /workspace/context` |
| Usage | Desktop-authenticated `GET /usage/summary`, `GET /usage/harness` |
| Custom slash commands | `GET /commands?workspace=<path>`, `POST /commands/expand` |
| Tool approval | `POST /tool-approvals/{approval_id}` |
| Privacy | `POST /privacy/scan`, `GET/POST /privacy/mode` |
| Sandbox and computer | `POST /sandbox/run`, `GET/POST /computer` |
| Skills and schedules | `GET/POST /skills`, `POST /skills/select`, `GET/PUT/DELETE /skills/{id}`, `GET/POST /schedules`, `PUT/DELETE /schedules/{id}` |
| Mobile companion | Identity probe `GET /mobile`; unauthenticated host-verification handshake `POST /mobile/hello`; desktop-authenticated status, enablement, manual-pairing, pairing-request decision, and device revocation routes; private-key-protected `POST/GET/DELETE /mobile/pair-requests...` request, status, claim, and cancellation routes; public one-time manual claim `POST /mobile/pair`; paired-device `GET /mobile/device/status` and `DELETE /mobile/device` |
| Canonical control v1 | `GET /control/v1/bootstrap`, `GET /control/v1/threads/{id}/timeline`, read-only `POST /control/v1/threads/{id}/effective-run`, authenticated `PUT /control/v1/attachments/{client_attachment_id}`, `GET /control/v1/runs/{run_id}`, paged `GET /control/v1/runs/{run_id}/events`, `POST /control/v1/runs/{run_id}/replay`, `POST /control/v1/commands`, `POST /control/v1/socket-ticket`, `GET /control/v1/ws?ticket=...` |
| Account runtimes | Canonical `POST /harnesses/{id}/run`; compatibility and sideband routes: `GET /codex/account`, `POST /codex/login/device`, `POST /codex/login/chatgpt-device`, `POST /codex/login/api-key`, `POST /codex/logout`, `GET /codex/rate-limits`, `GET /codex/models`, read-only `GET /codex/threads` and `/codex/threads/{id}`, `POST /codex/run`, `GET /claude/status`, read-only `GET /claude/threads` and `/claude/threads/{id}`, `POST /claude/run`, `GET /opencode/status`, `GET /opencode/models`, `POST /opencode/run`, `GET /pi/status`, `GET /pi/models`, `POST /pi/run`. Codex and Claude routes accept `?profile=` to address one signed-in account. |
| Account profiles | `GET` and `POST /account-runtimes/{runtime}/profiles`, `PATCH` and `DELETE /account-runtimes/{runtime}/profiles/{id}` for `claude` and `codex`. A profile names an alternate configuration folder for that CLI; milim stores no credential for it. Requires the desktop's canonical store. |

`POST /memory/graph/search` is the compatibility route for scoped hybrid retrieval; it does not perform graph traversal. The request and response shapes are unchanged. Each `MemoryGraphHit.score` is normalized fused relevance in `0..1`, combining exact-term FTS and embedding ranks with equal-weight reciprocal rank fusion. Scope, archive, and `top_k` filters still apply. Desktop turns request 20 candidates and inject no more than five provenance-labeled entries within a 1,024-token memory budget.

`POST /memory/benchmark` accepts a model, bounded `top_k`, optional archive inclusion, and labeled cases shaped as `{ name?, query, relevant_node_ids, scopes? }`. It executes the production hybrid search and returns per-case retrieved IDs, first relevant rank, recall@k, reciprocal rank, macro recall@k, and mean reciprocal rank. It is read-only. `POST /memory/nodes/{id}/review` timestamps an active memory as reviewed; archive revokes it from ordinary retrieval, and `POST /memory/nodes/{id}/restore` clears the archive and marks it reviewed.

`GET /mcp/tools` is the complete agent-configuration catalog and each entry includes an `effect` (`read_only`, `mutating`, `command`, or `unknown`). `GET /mcp/tools?callable=true` returns the read-only subset that `POST /mcp/call` can invoke; mutations must run through an agent with Review approval or Open mode. External MCP tools are named `<server slug>_<4-hex id>__<tool>` (see [MCP Apps](desktop#mcp-apps)), cannot shadow first-party tools, and default to `unknown`; a `readOnlyHint` annotation makes them `read_only` only when that server's `trust_read_only_hints` is on, and `destructiveHint` makes them `mutating`. Earlier hash-only and display-name-derived MCP names remain accepted as non-advertised aliases for saved custom-agent selections and hook matchers. `POST /mcp/servers` records a server's name slug in `mcp.json` under `tool_names` when it is first saved.

The authenticated MCP Apps POST routes are for the desktop host, not iframe code. `resources/read` accepts only an advertised `ui://` resource from a server that negotiated Apps, requires `text/html;profile=mcp-app`, and caps decoded HTML at 5 MiB. For rendering, it returns a random, one-use `/mcp/apps/views/{id}` capability path backed only by bounded memory; the GET needs no bearer because its unguessable path is the capability, expires after ten minutes if unused, and returns `no-store`. `tools/call` resolves the app-visible tool in the supplied originating server, applies Review/Guarded/Open server-side, and enforces the 1 MiB result boundary. The iframe never receives the desktop's bearer token. The original read-only `/mcp/call` contract is unchanged.

`POST /mcp/servers` accepts `type` (`stdio`, the default for older configs, or `http`), stdio `command`/`args`/`cwd`/`env`, HTTP `url` and `headers` (a list of `{key, value, secret, required}` entries; `mcp.json` also accepts a `{name: value}` map), `trust_read_only_hints` (default false), `call_timeout_secs` (default 60, max 600), and an optional `oauth_client_id`. Each listed server reports `status` (`connected`, `connecting`, `reconnecting`, `auth_required`, `error`, `disabled`, or `disconnected`), `auth` (`not_required`, `required`, or `signed_in`, plus any sign-in `flow`), retry timing, `declared_read_only_tools`, and recent `logs`. `POST /mcp/servers/{id}/auth` starts OAuth sign-in and returns `flow.url` for the system browser; poll `GET /mcp/servers` for the flow status. `DELETE /mcp/servers/{id}/auth` forgets the server's tokens, and `POST /mcp/servers/{id}/reconnect` restarts its connection.

`http_fetch` accepts public HTTP(S) destinations only, validates every redirect, applies DNS/address checks, and limits transfer time and body size. It rejects loopback, private, link-local, multicast, and metadata-service addresses, including IPv4 and IPv6 address literals, and connects to the checked address directly, never through a system proxy. Requests send a generic `User-Agent` and `Accept`. In an agent run outside Open, only hosts the user linked or `web_search` returned are fetched freely: Review emits `tool_approval_required` for any other host, a run with nobody to ask refuses it, and a redirect to such a host is returned unfollowed with `redirect_to`. The run's `privacy_mode` refuses a URL carrying detected PII. It also accepts `format` (`markdown`, the default, `text`, or `raw`) and `offset`. HTML is converted to readable text and returned in pages of at most about 40 KB (1,000 lines), with `offset` counted in characters; JSON and plain text pass through unchanged. The result carries `status`, the final `url`, `content_type`, `format`, `body`, `offset`, `total_chars`, `next_offset`, and `truncated`.

`web_search` accepts `query` and an optional `max_results` (1 to 20, default 8). It calls Brave Search or Tavily when an enabled `brave_search` or `tavily` provider has a key, and DuckDuckGo's HTML endpoint otherwise. The result carries the `query` as sent, `query_redacted`, the `backend`, and `results` as `{ title, url, snippet }`. The privacy mode applies to the query first: `block` refuses one with detected PII and `redact` sends placeholders. `/mcp/call` uses the server's current privacy mode.

`POST /media/generate` and `GET /media/status` remain backward-compatible and additionally return `library_id` and `save_state` when the local library is enabled. `GET /media/library` accepts optional `query`, `kind`, `provider`, `status`, `cursor`, and `limit` parameters and returns `items` plus `next_cursor`. Refresh resumes a stored pending provider run or retries a failed local save. Content lookup serves only an allowlisted file recorded under that library item's UUID directory, and delete permanently removes the directory before removing the index record. The library index is `~/.milim/media/index.json`; media files are under `~/.milim/media/files/<library-id>/`.

`POST /schedules` and `PUT /schedules/{id}` require a provider/local API `model` for deterministic unattended execution; `codex:*`, `claude:*`, `opencode:*`, and `pi:*` account models are rejected. Requests also accept `enabled`, `workspace`, `privacy` (`off`, `redact`, or `block`), and `timezone_mode` (`local` or `utc`); responses include the server-computed `next_run_unix`. New omitted timezone values default to local time, while migrated schedules retain explicit UTC behavior. Scheduled runs always use Guarded approval. The optional `attachments` array uses the desktop chat shape (`id`, `name`, `mime`, `size`, `content`, `dataUrl`, `truncated`, `sourcePath`) with a twelve-item limit. Text content is appended to the scheduled prompt and stored image data becomes a real image part each time the automation fires. A legacy image without `dataUrl` records a visible error asking for reattachment. Existing schedules may have an empty model for compatibility; the runner falls back to their linked Agent's deprecated model, and records a visible error if neither exists. Each due occurrence creates one canonical control-v1 thread and turn with a durable schedule origin; deterministic command IDs make retries idempotent. An occurrence whose dispatch fails is retried on later scheduler ticks, at most three times in all, and is then skipped with a logged error so the schedule's later occurrences still run. Desktop and mobile discover those threads through bootstrap and timeline replication rather than a separate completion queue.

`POST /codex/run`, `POST /claude/run`, and `POST /pi/run` accept an optional `images` array of `{ "media_type": "image/png", "data": "<base64 bytes>" }`. PNG, JPEG, WebP, and GIF are limited to 2 MB each, and either a non-empty `prompt` or at least one valid image is required. Codex materializes validated bytes into temporary per-turn files and sends app-server `localImage` inputs; Claude pipes a native multimodal user message through `--input-format stream-json`; Pi sends native RPC image blocks. Account-runtime images require Privacy Off.

`POST /harnesses/{id}/run` is the desktop-facing facade for `codex`, `claude`, `opencode`, and `pi`. It accepts the existing run fields under one request shape, using `native_session_id` and `persist_session` for native continuity. Its SSE data is `{ "schema_version": 1, "run_id": "...", "seq": 1, "at_ms": 0, "harness_id": "codex", "event": { "type": "text_delta", "text": "..." } }`. Sequence numbers increase within a run, and the stream emits exactly one `turn_completed`, `turn_failed`, or `turn_cancelled` event. Other canonical event types cover session/turn identity, reasoning, tool and approval phases, usage/limits, images, native workers, runtime notices, and session recovery. Unknown v1 event variants are safe to ignore; unsupported schema versions must be rejected. The four legacy run routes retain their original request and event contracts.

`GET /pi/status` reports Pi availability, version, authentication/configuration state, provider count, normalized model metadata, and any actionable error. `GET /pi/models` returns the normalized catalog. `POST /pi/run` accepts the normal account-runtime fields plus a `pi:<provider>/<model>` selection (the HTTP body carries the prefix-stripped `provider/model`), optional `session_id`, and optional `persist_session`; desktop chat turns persist, while compaction and other side calls use `persist_session: false`.

`GET /commands` lists Markdown slash commands as `{ "commands": [{ "name", "description", "argument_hint", "source": "project" | "user", "path" }] }`. The optional `workspace` query selects the project folder; when omitted, the current host workspace is used, and an empty value lists user commands only. An invalid or missing folder returns `400`. `POST /commands/expand` accepts `{ "workspace"?, "name", "arguments"? }`, applies the same discovery and precedence, and returns `{ "name", "source", "path", "prompt" }` with `$ARGUMENTS` and `$1`–`$9` filled in; an unknown name returns `404`. Discovery and template rules are described in [custom slash commands](desktop#custom-slash-commands).

`GET /workspace/context` returns the canonical root, sanitized origin display, stable and legacy Project memory locators, ordered AGENTS/Claude instruction files with contents, byte counts and statuses, plus discovery warnings. AGENTS loading uses override precedence; AGENTS files and Claude files (with their `@path` imports and rules) each have their own 32 KiB aggregate limit. Path-conditional Claude rules are returned as conditional with a warning rather than applied globally. Import and ordering rules are in [Base prompt and environment](agents#base-prompt-and-environment).

Streamed run requests accept optional `interactive_tool_approval`. In Review, a consequential call emits `tool_approval_required { approval_id, call_id, name, arguments, effect }`; resolve it with authenticated `POST /tool-approvals/{approval_id}` and `{ "decision": "approve" | "deny" }`. A successful first resolution returns `204`, an expired/unknown id returns `404`, and a repeated resolution returns `409`. The stream then emits `tool_approval_resolved`. Approvals are ephemeral, exact, and one-shot. `tool_approval_grant: true` remains the explicit whole-run option for headless callers.

`POST /agents/run` accepts optional `workspace` and `privacy_mode` (`off`, `redact`, or `block`). Desktop sends both. Legacy callers may omit them, in which case the server snapshots its current defaults once at request start. An explicit invalid path or mode returns `400`; the server does not silently substitute a different context. New Worker Runs persist the originating workspace and privacy mode. Completed legacy Runs remain readable, but a legacy Run with no captured context cannot be approved or retried.

Worker and child event streams drain stored rows before live broadcast. Pass `after_seq` when reconnecting, deduplicate the monotonic `seq` values client-side, and reconcile terminal state through the canonical Run or thread GET route.

The isolated mobile listener no longer serves a browser PWA, relay queue, thread snapshot, or SSE compatibility routes. Native iOS and Android clients use the identity probe, pairing/device routes, and `/control/v1` directly.

`/control/v1` is separate from legacy Worker `/threads/*`. Bootstrap returns the stable host identity, supported protocol range and additive capabilities, the host's resolved `appearance` snapshot, thread summaries and revisions, model and Agent summaries, active runs, queued turns, `pending_inputs`, and pending approvals. Each thread summary may include reciprocal `linked_threads`; each queued mailbox turn may include `mailbox_origin`. Optional `run_ledger`, `run_inspection`, `steering`, `context_injection`, `thread_links`, and `attachment_uploads` capabilities remain inside protocol v1; a missing flag means unsupported. Each queued turn includes its bounded display text and validated attachments so a reconnecting client can restore queue content and controls without maintaining a second queue. Pending steering inputs expose the same bounded display projection while remaining atomically claimable by their exact target run; injected context stays opaque in the ordinary transcript. Run snapshots independently advertise whether that run is inspectable or steerable and whether its ledger visibility is `model_visible` or `harness_boundary`. Appearance is additive within v1 and falls back to Mono Dark for older clients or missing state; `appearance.updated` asks connected clients to refresh it. Successful provider catalog mutations and desktop provider refreshes similarly publish `models.updated`, which asks connected clients to reload bootstrap rather than retain a stale LM Studio or hosted-provider snapshot. `GET /control/v1/appearance/background?revision=...` returns only the active custom theme's bounded JPEG, PNG, GIF, or WebP data image, requires the same paired-device/control authentication, rejects stale revisions, and never resolves arbitrary remote CSS URLs. Before control clients are served, existing `user_session_messages` are idempotently projected into an empty canonical timeline with their stable message IDs, display content, and saved reasoning. Timeline reads accept bounded `tail`, `after_seq`, or `before_seq` queries and return the thread epoch, sequence coverage, pagination cursors, and projected items. A client replaces stale cache state on epoch mismatch and fills monotonic sequence gaps from this authoritative history.

When `attachment_uploads` is true, a paired device may send a binary body to `PUT /control/v1/attachments/{client_attachment_id}?name=<encoded>&size=<bytes>` with its bearer credential and MIME type in `Content-Type`. The response is `{ "upload_id": "...", "expires_at_ms": 0 }`. Each upload is limited to 2 MiB, each device may hold at most 12 pending uploads, repeated client attachment IDs are idempotent, and unclaimed uploads expire after 15 minutes. A later command attachment may carry `upload_id`; command acceptance verifies device ownership and matching metadata, converts it to the existing canonical `data_url` representation, consumes it after the durable command receipt is written, and never persists `upload_id` in run snapshots. Clients paired to desktops without the capability continue to send the legacy inline `data_url` payload. Text attachments remain on the bounded 128 KiB `content` path.

Commands carry a client-generated `command_id`, typed kind, target thread, optional expected revision, and payload. Desktop `turn.send` also supplies `client_message_id`, allowing the server to atomically adopt the already-persisted optimistic user row instead of appending a duplicate compatibility row; clients that omit it retain append behavior. A `turn.send` that answers a pending `ask_user` or `exit_plan_mode` decision adds `payload.answers_decision: { decision_id, response }` with `response` `answer`, `approve_plan` (Plan mode is turned off for the thread before the turn runs), or `revise_plan`; an answer to a decision that is already answered, superseded, or not the thread's latest returns `conflict`, and a response that does not fit the decision's kind fails. Scheduled turns set `payload.unattended: true`, which withholds both tools. Durable receipts make identical retries return the original `applied`, `accepted`, `queued`, `needs_confirmation`, `conflict`, or `failed` result; receipts are kept for 30 days, far beyond any client retry window. A `command_id` reused for a different command, or by a different device, returns `conflict` with `data.code: "command_id_reused"` and does not run. A failure caused by a storage, runtime, or other internal error is not recorded, so the same `command_id` can be sent again; a rejected request stays recorded. The receipt is written before the command takes effect and completed afterwards, so if milim stops in between, a retry returns `failed` with `data.code: "command_outcome_uncertain"` instead of running the command a second time. A command runs to completion even if its client disconnects. Conflicting approval decisions fail while an identical retry succeeds. Destructive commands that need confirmation return a one-use token. The supported kinds cover thread lifecycle, model/Agent binding, allowlisted `thread.set_execution_settings` mutations for workspace/privacy/approval and execution toggles, message deletion, send/stop/regenerate, queued-turn resume/move/delete, individual approval resolution, Worker start/continue-solo/stop, plus `turn.steer`, `context.inject`, `turn.inbox_delete`, `thread.link.add`, and `thread.link.remove`. Link commands use `thread_id` as the owner and require `payload.target_thread_id`; identical adds/removes are idempotent, while actual changes increment the owner revision and append canonical link events. `turn.queue_move` accepts a queued ID, target ID, and `before` or `after` position and persists that order independently from acceptance time. `turn.queue_resume` normally requires an idle thread; with `payload.interrupt_active: true`, the server validates and reserves that durable queue item, signals the active run to stop, and starts the selected item only after active-run teardown completes. Busy `turn.send` remains a future follow-up. `turn.steer` requires the exact active `run_id`; unsupported or mismatched runs reject it. `context.inject` stays pending for the next request and never starts work. Pending items can be removed only before their atomic claim.

A queued turn keeps the model and settings frozen when it was queued, and its attachments; only a stricter approval mode, privacy mode, or Plan mode chosen while it waited also applies to it. Regenerate replaces only the reply to the last user turn and keeps a `/compact` checkpoint. When a run ends for any reason (stop, failure, completion, or a crash), its pending approvals are cancelled and each gets an `approval_resolved` timeline item with `status: "cancelled"` and `reason: "run_ended"`; restart reconciliation instead appends `approval_resolved` with `status: "interrupted"` and `reason: "process_restarted"`, plus a `run_status` item with `status: "interrupted"`. `run.updated` also fires when a run ends. If a run's final status cannot be saved when it ends, milim retries the write; if it still fails, the run is closed later, at the next bootstrap at the latest, as `interrupted` with error code `run_outcome_unrecorded`. A turn that fails before its run starts gets a `run_status` item with `status: "failed"`, and linked-thread replies it had claimed go to the next turn. The control WebSocket is closed when a client does not take a message within five seconds; the client reconnects and resyncs.

The authenticated run inspection routes are deliberately absent from bootstrap and transcript reads. `GET /control/v1/runs/{run_id}` returns the frozen run and resolved composition, including additive `linked_thread_grants` and `claimed_mailbox_ids`. `GET /control/v1/runs/{run_id}/events?after_seq=N&limit=N` returns bounded ordered events and expands content-addressed artifact references only in that explicit response. Link, unlink, mailbox queued/running/replied/failed, and reply-consumed transitions are canonical timeline events. An agent may explicitly wait on an exchange created by its current run; successful waits record reply consumption in that run, while timeout or cancellation leaves the exchange claimable later. Ordinary transcript exports omit the ledger; control backup version 3 includes it, durable thread links, and mailbox state. Versions 1 and 2 remain restorable, and version 1 queued turns restore as follow-up inbox items.

`POST /control/v1/runs/{run_id}/replay` uses the same paired-device or desktop authentication as the other run routes. Its optional body is `{ "step": N, "model": "...", "dry_run": false }`. It rebuilds the exact provider request the run ledger recorded for that model step (default: the last one) and re-sends it to the recorded model or to `model`, which must be a provider or local model rather than an account runtime. Tools stay in the request so the model can choose them, but nothing is executed and nothing is written to the ledger. The response carries `run_id`, `step`, the effective `privacy` mode, `original` and `replay` objects (`model`, `content`, `reasoning`, `tool_calls`, `finish_reason`, `usage`, `latency_ms`, `first_token_ms`), and `diff` (`same_finish_reason`, `same_tool_call_count`, `same_tool_names`, `same_tool_arguments`, and a `0..1` character-bigram `text_similarity`). `dry_run: true` returns only `request`, the reconstructed provider request. The request goes through the same privacy-scoped provider router as a normal run, using the stricter of the run's recorded privacy mode and the current default, so Block still refuses and Redact still rewrites anything bound for a remote provider. Account-runtime runs return `400` because they record a harness boundary rather than a provider request; an unknown run returns `404`.

`GET /usage/harness?days=7&runtime=<adapter>&model=<model>` (or explicit `since_ms` and `until_ms`) aggregates the run ledger for runs created in the range. It returns `runs`, `runs_by_status`, `model_steps` and `timed_model_steps`, `step_latency`, `first_token`, and `approval_wait` as `{ samples, p50_ms, p95_ms }`, `pending_approvals`, `tool_calls`, `tool_errors`, `tool_error_rate`, per-tool `tools`, `avg_steps_per_run`, `avg_cost_usd_per_run` over `priced_runs`, `retries`, `runs_with_retries`, and the `available_runtimes` and `available_models` seen in the range. `model_timing` (`{ step, started_at_ms, first_token_ms, duration_ms, attempts, finish_reason }`) and `tool_timing` (`{ step, call_id, name, duration_ms, is_error }`) ledger events are authoritative for runs that recorded them. Older runs fall back to request and response event timestamps, repeated requests within a step as retries, and projected transcript tool results for errors. Approval waits come from pending-approval creation and resolution times, and run cost comes from the completed assistant message metrics.

`POST /control/v1/threads/{id}/effective-run` accepts the current draft text and control-v1 attachments, resolves the same frozen configuration and privacy boundary used at acceptance, and returns a composition plus the source thread revision. It does not append a message, claim inbox work, create a run, or invoke a model. Pending inbox inputs and runtime-inherited tool schemas are reported as warnings because they finalize only when execution starts.

All registry invocation paths use the fixed tool-execution pipeline, including canonical agents, Worker Runs, schedules, `/agents/run`, MCP, and MCP Apps. Consequential and unknown tools are exclusive within their own run; only tools declaring both ReadOnly and parallel safety may overlap, up to four calls per run and sixteen process-wide. External MCP tools remain exclusive within their run. Exclusivity never spans runs, so a long command in one chat does not hold up tools in another. Results append in model-call order, sibling failures remain independent, and the default deadline is 120 seconds unless a tool has a justified override; external MCP tools use their server's call timeout plus five seconds. Tools that only wait on other runs (`delegate_workers` and `linked_thread_wait`) take no scheduler slots while they wait, so the Workers or linked chats they wait on can still run their own tools.

Thread summaries include the validated per-model `reasoning_effort_overrides` map. `thread.set_model` requires `payload.model` and accepts an optional validated `payload.reasoning_effort`; when present, both values are persisted in the same thread revision so a mobile client does not need a second mutation after reconnect. Explicit `auto` is retained as a thread override so the chat can opt out of a non-auto app default.

Paired-device credentials are accepted only on the isolated mobile/control router. A credential exchanges for a short-lived, single-use socket ticket; only that ticket appears in the WebSocket URL. Device revocation invalidates subsequent HTTP and ticket access, and live sockets recheck authorization.

`POST /mobile/hello` lets a paired phone verify the desktop before it sends that credential. The body is `{"key_id": "<64 hex>", "client_nonce": "<32-128 hex>"}`, where `key_id` is `HMAC-SHA256(device_key, "milim-hello-key-id-v1")`. The response is `{"host_id", "server_nonce", "proof"}` with `proof = HMAC-SHA256(device_key, "milim-hello-v1\n" + host_id + "\n" + key_id + "\n" + client_nonce + "\n" + server_nonce)`; all hex values are lowercase. The route never receives the device key and authenticates nobody. An unknown or revoked `key_id`, or a disabled companion, gets the same response shape with a proof under a throwaway random key. It is not transport encryption: the credential itself still travels as a bearer header.

The built-in `memory_register` tool accepts `content`, optional `title`, and optional `scope` (`personal` or `project`). The lower-level `/memory/*` HTTP routes remain compatible with scoped node records.

## msk-v1 keys

`msk-v1` keys are signed local access tokens. The token layout is `msk-v1.<base64url(payload)>.<hex(sig65)>`. The payload is canonical JSON with alphabetical keys, and the signature is a secp256k1 recoverable signature over the `"Milim Signed Access"` domain-separated digest.

| Payload field | Meaning |
|---|---|
| `aud` | Audience address the key authorizes against. |
| `cnt` | Monotonic counter used with revocation. |
| `exp` | Optional Unix-seconds expiry. |
| `iat` | Issued-at Unix timestamp. |
| `iss` | Issuer address, which must match the recovered signer. |
| `lbl` | Optional human label. |
| `nonce` | Random nonce used with revocation. |

```powershell Mint an msk-v1 key
cargo run -p milim-cli -- keys identity
cargo run -p milim-cli -- keys mint --label local-client --expires-secs 86400
```

Set `authRequired: true` in `server.json` to make `milim serve` accept keys minted by this machine. `milim serve --expose` saves that setting and prints a one-time token when no auth is already configured. Use `--audience` when minting a key for a different milim identity. Omitting it mints for this machine's own address.

## Common failures

| Status | Usually means |
|---|---|
| 400 | An explicit workspace, privacy mode, cursor, or other request value is invalid. |
| 401 | Missing or invalid bearer token or access key. |
| 404 | Route group is not mounted in this build or the id does not exist. |
| 409 | Local state rejected the requested mutation. |
| 422 | JSON shape or enum value is invalid. |
| 500 | Provider, runtime, database, Docker, or external process failed. |
