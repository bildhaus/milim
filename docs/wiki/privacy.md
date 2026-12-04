---
id: privacy
path: privacy
label: Privacy
title: Privacy and security
summary: Local and remote data boundaries, Google Workspace access, privacy modes, redaction, blocking, bearer auth, and CORS boundaries.
group: Local data
order: 70
updated: 2026-09-27
---

Privacy settings are easiest to reason about as a routing question: what stays local, what goes to a provider, and which gate runs before a remote send.

## Privacy modes

| Mode | Server behavior |
|---|---|
| `off` | No scanning, redaction, or blocking. Remote sends are forwarded as-is. |
| `redact` | Detected credentials and PII are replaced with reversible `[KIND_N]` placeholders before the remote call, then restored in streamed replies when possible. |
| `block` | Remote sends containing a detected credential or PII fail closed before the provider call. |

The scanner is deterministic and rule-based. It does not infer names or sensitive meaning from natural language.

| Detected | Shapes |
|---|---|
| Credentials | PEM private keys; provider keys by prefix (`sk-`, `sk-proj-`, `sk-ant-`, `sk-or-`, Stripe `sk_live_`/`rk_live_`, GitHub `ghp_`/`gho_`/`ghu_`/`ghs_`/`ghr_`/`github_pat_`, GitLab `glpat-`, Slack `xox…-`, AWS `AKIA`/`ASIA`, Google `AIza`, Hugging Face `hf_`, npm `npm_`); JSON Web Tokens; `Authorization` values and `Bearer` tokens; the values of credential-named `key=value` and `"key": "value"` pairs (API, access, secret, private, and device keys, access, refresh, auth, bearer, and session tokens, secrets, and passwords); string values under credential-named keys in JSON tool arguments; and the password in a `scheme://user:password@host` URL. |
| PII | Email addresses; phone numbers written with a `+` country code, a parenthesized area code, or dash or dot separators; US Social Security numbers; payment card numbers that pass the Luhn check and match a card network; and IPv4 addresses other than loopback, unspecified, multicast, and netmask values. |

Ordinary coding content is not treated as PII: URLs, version numbers, Unix timestamps and other bare digit runs, hashes, UUIDs, floats, package specifiers, and scp-style Git remotes pass. A credential-named field whose value is a reference or code rather than a literal (`$TOKEN`, `${{ secrets.KEY }}`, `<your key>`, `process.env.OPENAI_API_KEY`, `settings.SECRET_KEY`, a function call) also passes; as a result, a digit-free dotted value such as `password=Hunter.Secret` is not detected.

The remote completion gate also covers reasoning text, nested string values in tool-call arguments, tool descriptions and parameter schemas, response-format and tool-choice data, legacy prompt/suffix text, and stop strings. JSON arguments are parsed before scanning or redaction, so escaped text is checked as its decoded value and transformed arguments remain valid JSON. One reversible placeholder map covers the request. Returned tool arguments are buffered separately for each streamed call and restored after complete JSON parsing; malformed private arguments fail before tool dispatch. This text boundary does not inspect image pixels.

New desktop chats default to `off`. The first-send summary shows the selected runtime destination, workspace, Privacy mode, and Review status before a remote turn leaves the composer.

Because image content cannot be scanned or redacted by the text privacy gate, remote provider and account-runtime requests with image parts are blocked in `redact` and `block` modes. Switch to `off` only when sending those pixels to that provider or account runtime is intended. Local Ollama and LM Studio image inputs stay on the configured local endpoint and remain allowed.

## What is enforced server-side

| Route family | Privacy gate |
|---|---|
| Remote chat providers | Enforced before the provider router sends a completion request. |
| Remote embeddings | Enforced before embedding inputs leave the machine. |
| Remote media providers | Enforced before Replicate, fal, or OpenRouter image, video, or prompt-to-music prompts are sent. |
| Codex runtime | Prompt text is scanned/redacted/blocked before `/codex/run`; image pixels require Privacy Off before any bytes are decoded or written to temporary files. Files and output Codex reads with its own tools are not gated. |
| Installed Claude CLI | Prompt text is scanned/redacted/blocked before `/claude/run`; image pixels require Privacy Off before the native multimodal message is built. Files and output Claude reads with its own tools are not gated. |
| OpenCode and Pi | Prompt text is scanned/redacted/blocked before `/opencode/run` or `/pi/run`; image pixels require Privacy Off before native ACP/RPC input is built. Files and output these CLIs read with their own tools are not gated. |
| `web_search` tool | The query is scanned before it goes to Brave Search, Tavily, or DuckDuckGo. Block refuses a query with detected PII; Redact sends placeholders that are never restored. |
| `http_fetch` tool | The URL's host, path, and query are scanned before any request. Block and Redact both refuse a URL with detected PII, since a placeholder would make a different address. Outside Open, a host the user did not link and `web_search` did not return needs approval first. |
| Local Ollama or LM Studio | Not scanned by milim because the configured local runtime receives the prompt on the machine. |

### Account runtime tool reads

For Codex, Claude, OpenCode, and Pi, milim's gate covers only what milim sends: the prompt, developer instructions, and images. These CLIs then run their own tools inside the workspace, and the files, command output, and web pages those tools read go straight to the runtime's model provider. milim does not proxy that traffic, so Redact and Block do not apply to it. Treat a workspace opened with an account runtime as shared with that provider, keep secrets out of it, or use Guarded or Plan to limit which tools run. milim-native provider chats are different: their tool results pass through the remote completion gate before each model step.

Each desktop run snapshots its selected privacy mode and canonical workspace when the request starts. That immutable context is reused for every inference iteration, tool call, delegation, approval, and retry, so changing another thread cannot redirect or reclassify an in-flight run. Legacy API clients may omit the run mode; the server then snapshots the current `POST /privacy/mode` default once at request start. An invalid explicit mode or workspace is rejected instead of falling back: `thread.create`, the thread execution settings, `POST /privacy/mode`, and an explicit run mode accept only `off`, `redact`, or `block` (in any letter case) and fail on anything else. If a stored thread setting is not one of those values, the run uses `block`.

Schedules persist their own privacy and workspace boundary. New desktop schedules inherit the active thread's values, migrated schedules remain explicitly Privacy Off, and every occurrence freezes that saved context before it enters the canonical run path.

Canonical runs keep a local privacy-processed ledger for their lifetime. The resolved model request is transformed and committed before provider execution; a failed pre-request commit prevents the call, and a failed post-response or tool-result commit prevents another model step. Privacy Block rejects detected text before any request artifact is written. Redact persists the redacted form. Independently of the selected privacy mode, the ledger replaces credential spans with `[REDACTED_CREDENTIAL]` before persistence. It uses the same credential detectors as the outbound gate (see [Privacy modes](#privacy-modes)), so everything the ledger masks is also redacted or blocked before a remote send in `redact` and `block`. Only the span is replaced, so the surrounding text survives; shell variables such as `$TOKEN`, code references such as `process.env.OPENAI_API_KEY`, and ordinary words such as "task-list" are left alone. Later steps of a run are rebuilt from an exact in-memory copy of what was sent rather than from the masked ledger. Attachment bodies are not duplicated: the ledger stores identity, digest, metadata, and a durable reference.

## Data boundary

| Route | Boundary |
|---|---|
| Local Ollama or LM Studio | Prompt, files, and embeddings stay on the machine unless that runtime is configured otherwise. |
| Hosted model provider | Messages, selected context, embedding inputs, and tool-visible text go to the provider after the privacy mode is applied. |
| Account runtime | Prompt text and, only in Privacy Off, attached image pixels go to the selected Codex, Claude, OpenCode, or Pi runtime and its configured model provider. Anything the CLI reads with its own tools, such as workspace files, command output, and fetched pages, also goes to that provider without passing milim's privacy gate. |
| Media provider | Prompt text and model parameters go to Replicate, fal, OpenRouter media, or the selected media backend after the privacy mode is applied. OpenRouter video bytes return through an authenticated milim proxy; the provider key remains server-side. Generated media URLs or data URLs are stored with the chat result when persistence is enabled. |
| Mobile companion | Paired phone text, files, and photos travel directly to the user's running desktop over Tailscale, opt-in LAN, or a manual endpoint. Rust accepts the turn with the thread's current privacy configuration and applies the same provider/runtime gate. milim operates no managed relay or hosted transcript store. |
| MCP tools | External MCP servers run as configured local child processes or remotes; treat each configured server as its own trust boundary. |
| MCP Apps | App HTML comes from its configured MCP server, is re-fetched rather than persisted, and runs in an opaque-origin iframe. Validated HTML is held briefly in memory behind a random expiring capability URL; it receives no bearer token. Network access is denied by default and limited to valid `_meta.ui.csp` origins; host calls remain authenticated, same-server, visibility-checked, and approval-gated. |

## Local backups and restore

Settings > Data & privacy exports versioned `.milim-backup.json` files containing chats, projects, drafts, settings, UI preferences, and canonical control history, including the local run ledger. Provider credentials, Google Workspace tokens and selected-file registry, browser profiles, MCP secrets, paired-device tokens, memory databases, generated media, update packages, worktrees, and running jobs are excluded.

Exports and pre-restore recovery snapshots stream JSON to a temporary file beside the destination, flush it to disk, then atomically replace the destination. Inspection and restore use a streaming JSON reader and accept supported backups larger than 64 MiB; this removes the previous file-size rejection without changing the format. Earlier valid JSON backups remain readable. Parsing still materializes the backup state in memory, so available memory and disk space remain practical limits.

Restore validates the schema and nested canonical records before replacement and requires active runs, queued turns, and pending inbox work to be resolved first. While restore holds its exclusive admission guard, new canonical commands and desktop replica writes are rejected rather than waiting to overwrite the restored data. A recovery snapshot is created before one SQLite transaction replaces the selected local state; failure rolls back the replacement and reopens admission. After commit, writes remain blocked until milim restarts. The Settings restore action requests that restart; if restarting fails, restart the app before continuing work. Restore replaces state rather than merging or duplicating it.

## Google Workspace data

Google Workspace is optional. milim requests the non-sensitive `drive.file` scope, which limits access to Drive files and folders that you explicitly choose with Google Picker or that milim creates for you. milim does not receive general access to your Drive, Gmail, Calendar, Contacts, password, or Google account credentials.

milim uses authorized Google data only to provide user-facing features that you request: listing authorized files, rendering local previews, reading or editing Docs, Sheets, and Slides, transferring files, organizing Drive items, and applying explicitly approved sharing or trash/restore actions. milim does not sell Google user data, use it for advertising, or use it to train generalized AI models.

The OAuth refresh token and authorized-file registry are AES-GCM encrypted in milim's local application data and excluded from backups. The desktop encryption key is stored in Windows Credential Manager or macOS Keychain when available. macOS keeps a matching owner-only local recovery copy so encrypted state remains readable when a local rebuild changes the app's Keychain access identity; Settings > Data & privacy reports this restricted-file mode. File content is fetched directly from Google when needed and may appear in local previews, tool results, or chat history. Before a fresh connection, milim discloses that deliberately using a remote model or external tool with Google file content sends that content to the selected provider under milim's visible approval and privacy controls; milim does not operate an intermediary cloud service for the Google connection.

milim shares Google data only when necessary to perform an action you request—for example, with Google APIs, with a remote provider you selected for a tool-capable task, or with an exact Drive recipient you approved. Removing a file from milim deletes its local selected-file record but neither deletes the Drive file nor changes Google's authorization. Disconnecting Google Workspace makes a bounded revocation request and always removes the local token and registry when local deletion succeeds. milim reports whether Google confirmed revocation; if it could not confirm, you can review or revoke milim from your Google Account connections.

milim's use and transfer of information received from Google APIs adheres to the [Google API Services User Data Policy](https://developers.google.com/terms/api-services-user-data-policy), including its Limited Use requirements.

## Auth and CORS

The desktop app disables loopback trust and uses a per-launch bearer token for its embedded server. Standalone server auth supports static bearer tokens or `msk-v1` access keys when configured, and bearer secrets, device keys, and pairing secrets are compared in constant time. Empty CORS allow-list means no browser origins are allowed; configured origins are explicit. Every listener also rejects requests whose `Host` header names something it does not serve, which blocks DNS-rebinding pages from reaching the loopback server: loopback listeners accept only `localhost` and loopback addresses, while exposed and mobile listeners accept IP literals, `*.local`, `*.ts.net`, and the machine's host name (plus any `MILIM_ALLOWED_HOSTS` entries).

Every listener also refuses a request that carries a browser `Origin` header unless that origin is the listener's own address, a loopback origin (the desktop webview and local dev pages), or an entry in the CORS allow-list. A web page you happen to have open therefore cannot send requests to the server on your machine, even "simple" ones that browsers send without a CORS preflight. Requests without an `Origin` header (curl, SDKs, the CLI, the mobile app's HTTP calls) are unaffected. `milim serve` still accepts unauthenticated requests when no API key is configured; it prints a warning at startup that says so and names the config file to set `apiKeys` or `authRequired` in.

Chats, settings, and the run ledger are stored in plaintext SQLite databases under the data folder; only credentials and OAuth tokens are encrypted inside them. On macOS and Linux the data folder is created readable by your account only (`0700`) and its database files are owner-only (`0600`); a folder or database left more open by an earlier version is tightened at the next start. On Windows the per-user profile ACL already applies.

Inside the desktop app, Tauri's access control governs every native command. Only the main app webview holds a capability; the preview control overlay window and native URL/App preview webviews cannot call app or window commands, and previews refuse milim's own app origins. Model-run host-shell commands, and the language servers milim starts in a workspace, do not inherit milim's secret-named `MILIM_*` variables. Restoring a backup never turns on the LAN mobile listener.

The mobile listener exposes only a host identity probe, pairing and device authentication, and `/control/v1`; it cannot reach the full desktop/provider API and serves no legacy browser relay. Pairing creates a revocable per-device credential stored by the phone in Keychain or Keystore. A pairing secret is consumed by its first successful claim, and the native client verifies that the endpoint's stable host identity matches the scanned claim before submitting it. WebSockets use short-lived, single-use tickets, and revocation invalidates HTTP access, unused tickets, and live sockets. Optional LAN exposure is off by default and advertises only the isolated listener; plain HTTP carries an explicit trusted-network warning.

Every accepted control turn freezes its model, workspace, privacy and approval modes, plan state, Agent snapshot, enabled tools and skills, attachments, native session identity, and each linked chat's revision and maximum timeline sequence. Later settings, links, or Agent edits affect later turns only. Linked reads expose only canonical visible user/assistant content up to that frozen boundary; they omit hidden prompts, reasoning, tool ledgers, and account-runtime history. The consuming chat's privacy policy governs linked transcript reads, while a mailbox destination starts with its own frozen privacy and approval settings. Control backup version 3 includes canonical runs, timelines, the run ledger, content-addressed artifacts, durable inbox, reciprocal links, mailbox exchanges, command receipts, and approvals; paired-device secrets remain in their existing encrypted desktop store. Command receipts expire 30 days after creation. Ordinary transcript exports do not include the ledger. Ledger retention follows thread lifetime.

```bash Scan text before sending
curl http://127.0.0.1:7377/privacy/scan \
  -H "Content-Type: application/json" \
  -d '{"text":"email me at person@example.com"}'
```

```bash Block remote sends with detected PII
curl http://127.0.0.1:7377/privacy/mode \
  -H "Content-Type: application/json" \
  -d '{"mode":"block"}'
```
