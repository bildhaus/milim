# Account Runtimes

milim can use signed-in Codex, bring-your-own Claude CLI, OpenCode, and Pi as chat runtimes. These are separate from saved provider records. Each runtime can be enabled or disabled independently in Providers; disabled runtimes remain authenticated but are not queried for the desktop model catalog, shown in model pickers, or allowed to start a desktop turn. The privacy gate scans, redacts, or blocks the prompt and developer instructions before any account runtime receives them. Image pixels cannot be scanned or redacted, so account-runtime images require Privacy Off. The gate stops at that boundary: files, command output, and web pages the CLI reads with its own tools during the turn go to its model provider without milim redaction or blocking, whatever the Privacy mode.

On Windows, milim refreshes its process search path from the current machine and user environment at startup. Account runtimes and their child tools—including Git, GitHub CLI, Cargo, and ripgrep—therefore see tools installed after sign-in even when Explorer launched milim with an older environment snapshot.

Account-runtime processes use the `AccountRuntimeInherited` environment policy: they inherit the user's environment plus adapter-specific overrides so their own authentication and developer tooling keep working. milim journals only the policy name and names of explicit grants, never environment values. Host-shell tools separately use `HostShellInherited`; configured MCP children start from OS essentials plus explicitly configured variables (`ConfiguredIntegrationSanitized`), and container payloads receive no host credentials unless explicitly granted (`SandboxSanitized`). Docker itself may inherit the host values needed to reach the daemon, but milim does not translate them into container `-e` values.

On macOS and Linux, Finder, Dock, and desktop-entry launches do not inherit the interactive shell's full search path. At startup milim asks the user's `$SHELL` once, as an interactive login shell with a 3-second timeout, for the `PATH` it exports, so directories that version managers such as nvm and fnm add from shell startup files are found. The search order is: inherited entries, then that login-shell `PATH`, then standard Homebrew, MacPorts, Cargo, pnpm, Bun, Volta, asdf, mise, and user-local install directories. The result applies to account runtimes, their updaters, and GitHub CLI. milim resolves symlinked launchers to their real executable target before spawning them, preserving app-bundle-relative companion lookup when a command in a directory such as `~/.local/bin` points into an application bundle.

Each runtime can also use an explicit executable. **Locate binary...** on its Providers page (or in onboarding) saves an absolute path in the canonical store (`PUT /account-runtimes/{runtime}/binary` with `{ "path": "..." }`, or `null` to reset; `GET /account-runtimes/binaries` lists them). The override wins for turns, status checks, model discovery, and updates. Its folder is placed first on the child's `PATH` so a Node launcher still finds the `node` beside it. An override that no longer points at an executable is ignored until it is fixed or reset.

When a CLI is missing, milim shows its official install command:

| Runtime | Install |
|---|---|
| Codex | `npm install -g @openai/codex` |
| Claude | `npm install -g @anthropic-ai/claude-code` |
| OpenCode | `npm install -g opencode-ai` |
| Pi | `npm install -g @earendil-works/pi-coding-agent` |

Each runtime's Providers page shows the detected CLI version and compares it with the latest stable version published for that CLI. An available update becomes the page's one emphasized action (**Update to vX**) and a rail hint, and Overview offers **Update all**; a current runtime shows a quiet **Up to date** beside its version. If the release check is unavailable, the updater stays available in the page's actions menu. Updating requires a second confirmation, then invokes that runtime's own updater (`codex update`, `claude update`, `opencode upgrade --pure`, or `pi update self --no-approve`) and rechecks the installed version. Finish active turns first. milim does not replace these tools' installers, credentials, or standalone configuration.

## Multiple accounts per runtime

Codex and Claude keep their credentials, settings, and native transcripts inside one configuration home, and each reads an environment variable that relocates it: `CODEX_HOME` and `CLAUDE_CONFIG_DIR`. An account profile is a named alternate home. Selecting one points that CLI at a different signed-in account for a turn. milim does not read, copy, move, or store any credential to do this; it supplies only the directory, and the CLI continues to own whatever it keeps there. OpenCode and Pi do not relocate their configuration this way and are unaffected.

Every runtime starts with one implicit **Default** profile, which is its own home with no override applied. An install that never adds a profile behaves exactly as it did before. Adding a profile from the runtime's Providers page creates an empty folder under milim's runtime data and shows the command that signs it in (`CLAUDE_CONFIG_DIR="..." claude auth login`, `CODEX_HOME="..." codex login`); that sign-in happens in the user's own terminal or through Codex's existing login flow scoped to the profile. Removing a profile forgets it in milim and leaves the folder on disk, because it holds that account's credentials and history.

Because account-runtime children inherit the user's environment, selecting the Default profile also clears an inherited `CODEX_HOME` or `CLAUDE_CONFIG_DIR` from milim's own process, so the default account cannot be silently routed into another account's home.

Each chat selects an account per runtime from the account chip, which appears only once a second account exists. The choice is one of:

- **Auto** re-picks before every turn, preferring the enabled account with the most reported headroom and skipping any that is currently rate limited. With nothing measured it stays on Default, so Auto never drifts on a fresh install.
- **A named account** pins every turn in that chat to it, including an account excluded from Auto.

The selected account is frozen into the run configuration at acceptance alongside model, workspace, privacy, and approval mode, so an account finishing a cooldown mid-turn cannot move a run that is already in flight. Managed Workers inherit their parent thread's account, so a delegated run bills the same subscription. Ephemeral side calls such as `/compact` summaries use the chat's account rather than the runtime default.

What milim knows about an account's limits is only what that runtime reports, since milim holds no credential for it. Codex publishes its own 5-hour and weekly percentages through `account/rateLimits/read`, so Auto can prefer the account with the most room before a turn starts. Claude reports a limit only when a turn reaches one, so its accounts show usage after a capped turn: milim records the reported reset instant as a cooldown, and a turn that Claude rejects ends with a nonterminal notice naming the account Auto will use next. milim does not retry the rejected turn on another account: that turn's prompt was built for a native session belonging to the exhausted account, and the next account holds none of that history. The following turn resolves Auto again and rebuilds its prompt for whichever account it picks.

Account profiles require the desktop's canonical store. A standalone `milim serve` has no canonical user data, so every runtime there uses its own configuration home.

Each milim thread owns a separate native binding and last-synced message cursor for Codex, Claude, OpenCode, and Pi. Rust preallocates Claude's UUID before its first turn and durably persists IDs established by Codex, OpenCode, or Pi into canonical thread state and the current run record. Later turns—including queued turns accepted before the prior ID arrived and the first turn after an app restart—refresh and resume that adapter's binding. A resumed adapter receives only messages added after its cursor, so switching runtimes preserves intervening milim context without replaying content the native session already owns; synced milim assistant turns include their condensed work log (see [Conversation history across turns](wiki/agents.md#conversation-history-across-turns)). Switching adapters also preserves the other bindings. A native session also lives inside one account's configuration home, so bindings are held per account as well as per adapter: a chat that switches accounts starts a fresh native session there and receives the thread's full visible history, while the previous account keeps its own session and cursor untouched. The default account keeps the unsuffixed binding field, so threads that predate account profiles resume exactly as before. Manual `/compact` still creates a visible milim checkpoint, but its summary call is ephemeral and clears only the selected runtime's stored native id afterward.

Every account-runtime turn must report an explicit completion, error, or intentional terminal notice. If a runtime exits or closes its stream without one, milim shows a runtime error instead of treating an empty response as success.

Review approvals use a shared lifecycle: requested, user-decided, delivered to the runtime, then acknowledged when the runtime resumes. The decision endpoint is idempotent for identical retries and does not report success until the runtime adapter accepts the response. Delivery failures, disconnects, and post-delivery silence terminalize the turn with an actionable error; only the human decision wait is unbounded. When a run ends for any reason, its pending approvals are cancelled; persisted transcripts reconcile unfinished ones as interrupted after restart (timeline items in [API](wiki/api.md)).

Each adapter maps the normalized Approve/Deny choice to its own protocol. Codex selects only from the request's advertised `availableDecisions`—including `cancel` rather than assuming `decline`—while Claude, OpenCode, and Pi keep their native response shapes.

`approval.resolve` accepts an optional `payload.scope` of `once` (the default when omitted) or `thread` ("Allow for this chat"); the desktop's `POST /tool-approvals/{id}` forwards the same optional `scope`. A thread-scoped approval of a command or file-change request records a per-thread rule in canonical Rust state and approves later matching requests in that thread automatically, from any runtime. Command-bearing requests are keyed by the exact command string, and shell-style tools without one are rejected rather than allowed by name; other tools are keyed by tool name. An optional `payload.allowance_match` of `prefix` (forwarded by `POST /tool-approvals/{id}`) records a `prefix:<program> <subcommand>` rule instead when the command is a simple command of a listed developer tool such as `cargo test`, `npm run`, or `git diff`; it falls back to the exact command otherwise. Prefix rules look through a `bash`/`sh`/`zsh -c` wrapper and never match chained, piped, redirected, or substituted commands. A pending request that could take a prefix rule carries `allowance_prefix` on its `approval_requested` timeline item. Every runtime receives a one-shot approval: Codex gets `accept` rather than `acceptForSession` and OpenCode `allow_once` rather than `allow_always`, so later requests always reach milim's rule check and revocation takes effect immediately. Permission elevations and MCP input or authorization stay one-shot. An auto-approved request's `approval_requested` timeline item carries `auto_approved: { "scope": "thread", "allowance": "<key>" }`. `GET /control/v1/threads/{id}/approval-allowances` lists the rules, `DELETE` on the same path revokes all of them or `{ "keys": [...] }`, and changes emit an `approval_allowances.updated` control event. Changing the thread's workspace folder or deleting the thread discards its rules.

A failed canonical run's `error` object may include `provider_error` (`kind`, optional `status` and `retry_after_secs`) classifying the failure as `auth`, `rate_limited`, `context_length`, `model_not_found`, `provider_unavailable`, or `quota`; see [Models](wiki/models.md#provider-errors).

A generic failure or user cancellation does not discard a session that may still be resumable. An explicit `session_recovery_required` event compare-and-clears only the matching adapter binding; a stale recovery event cannot erase a newer binding, and bindings for the other adapters remain untouched.

All account-runtime tool events keep their full input text behind the transcript's visual ellipsis. Claude no longer truncates structured tool inputs server-side, while OpenCode and Pi also preserve completion results and error details in the shared run trace.

## Canonical run-event boundary

Rust's canonical `RunManager` accepts desktop and native-mobile turns through `POST /control/v1/commands`. It freezes the selected runtime configuration, invokes a reusable `codex`, `claude`, `opencode`, or `pi` adapter, and persists normalized events in the thread timeline. `POST /harnesses/{id}/run` remains a compatibility facade for direct clients; its common request keeps the existing prompt, images, workspace, reasoning, approval, plan, privacy/milim context, and model fields, while `native_session_id` and `persist_session` replace bridge-specific names at this facade only.

When a canonical chat has reciprocal links, the frozen milim context exposes the same `linked_thread_list`, `linked_thread_read`, and eligible `linked_thread_send` / `linked_thread_wait` MCP tools to Codex, Claude, OpenCode, and Pi. List/read use the accepted run's immutable target grants and bounded visible transcript projection. Send and wait are absent in Plan and Guarded, send is approval-gated in Review and immediate in Open, and both remain subject to the selected Agent's tool allowlist. The destination always runs with its own frozen account/provider runtime, workspace, privacy, Agent, and approval configuration. A run may wait only on an exchange it created, for at most 90 seconds per call; a successful wait consumes the reply into that run, while a timeout leaves the late reply durable. Unwaited replies are claimed when the origin's next turn actually starts.

The response is SSE. Every JSON event has `schema_version: 1`, a per-run `run_id`, increasing `seq`, `at_ms`, `harness_id`, and one canonical application event. The event vocabulary covers native session and turn identity, text and reasoning deltas, tool start/update/finish, approval lifecycle, usage and limits, generated images, native workers, runtime and recovery notices, and exactly one completed, failed, or cancelled terminal event. That terminal event closes the desktop response immediately while the native adapter drains in the background for cleanup. Claude gets up to 2 minutes to exit on its own so its session registry is released; other adapters get 5 seconds. A thread's next runtime turn waits up to 15 seconds for the previous process to exit. Bridge protocol names, ACP update tags, and JSON-RPC correlation ids do not cross this desktop boundary.

This is an ownership cutover, not a replacement of native runtime behavior. The Run Manager owns acceptance, queueing, stop, frozen configuration, durable timeline, and approval state; Codex, Claude, OpenCode, and Pi still use their current native protocols, session stores, approval delivery, and management sidebands. Existing `/codex/run`, `/claude/run`, `/opencode/run`, and `/pi/run` request and SSE contracts remain compatibility facades.

Managed Workers inherit an account-runtime parent's adapter and model, but not its native session. Each Worker starts a fresh native session that milim does not bind or retain for reuse, runs under Guarded read-only access, disables further milim Worker delegation, and normalizes the harness stream into the existing Worker Run ledger. This keeps parallel Worker transcripts and native session locks isolated from the parent.

Canonical account-runtime turns also receive a local run ledger, but its visibility is explicitly `harness_boundary`. milim persists the privacy-processed prompt, images by digest/reference, normalized adapter events, terminal response, usage, approvals, and native-session boundary that it can observe. It does not claim to reconstruct Codex, Claude, OpenCode, or Pi internal system prompts, hidden context, or tool orchestration. These runs therefore advertise inspection but not steering.

Adapters produce typed canonical events inside the server. The compatibility routes serialize those events back to their legacy SSE shapes only at the HTTP boundary; the canonical route no longer calls another route or reparses its SSE/JSON output. Version-pinned native-protocol fixtures cover the installed Codex, Claude Code, OpenCode, and Pi wire shapes. Unsupported protocol updates emit metadata-only notices without copying prompt, tool, or environment payloads. Codex additionally accepts turn notifications only when their native thread and turn ids match the active request, preventing subagent or stale-turn notifications from completing or leaking into the visible turn.

## OpenCode

milim invokes the user-installed `opencode acp` process once per turn and speaks ACP v1 JSON-RPC over stdio. `GET /opencode/status` and `GET /opencode/models` discover configured models without refreshing OpenCode's network cache; `POST /opencode/run` creates or resumes the native session, applies the exact selected model, streams normalized events, and forwards permission requests to milim's one-shot approval cards. Plan, Guarded, Review, and Open map to a milim-owned permission overlay. Guarded and Review refuse to run when `opencode debug config` shows that higher-precedence configuration weakened the promised policy.

OpenCode also supports chats without a workspace folder. milim supplies a private managed ACP directory for protocol compatibility and disables OpenCode's native filesystem tools; milim-owned tools remain available.

OpenCode remains responsible for its providers, credentials, instructions, and plugins. milim does not bundle the CLI or read its credentials. Images use the existing outbound privacy gate and require Privacy Off. When supported by the installed CLI, verbose discovery supplies the picker with exact context, output, image, tool-use, and reasoning metadata.

## Pi

milim invokes the separately installed `pi` CLI in offline JSONL RPC mode. `GET /pi/status` reports availability, version, authentication/configuration state, provider count, normalized model metadata, and an actionable error; `GET /pi/models` returns the normalized catalog; `POST /pi/run` starts or resumes a milim-owned Pi session with the exact `provider/model`, reasoning level, prompt, image inputs, workspace, and approval fields. Pi model ids use the `pi:<provider>/<model>` desktop prefix. milim stores `piSessionId` plus its last-synced milim message cursor so later turns resume Pi's native JSONL session without replaying already-owned history. Compaction and other side calls are ephemeral and do not reuse that session.

Install Pi separately and authenticate inside Pi with `/login`. Pi owns its credentials and provider configuration; milim neither reads nor stores them. Catalog discovery confirms configured providers and models, while the first turn verifies the current credential; known expired-token failures show a `/login` recovery message. Pi is useful as a distinct lean agent experience with its own detailed multi-provider catalog and subscription-backed providers such as GitHub Copilot, even where individual models overlap OpenCode or saved milim providers.

Embedded runs always pass `--offline --no-extensions`. This prevents user or project extensions from executing startup code outside milim's approval boundary while leaving Pi's context files, prompt templates, and skills on their normal discovery path. Plan and Guarded expose only `read`, `grep`, `find`, and `ls`. Review loads one temporary milim-owned extension that pauses `bash`, `write`, `edit`, and any unknown tool call and forwards the exact generated arguments to milim's one-shot approval broker. Open exposes Pi's built-in tools without prompts. The temporary extension is removed after the run; standalone Pi settings are never modified.

Pi also supports chats without a workspace folder. Project context files remain disabled. Open runs start in a private per-session directory under milim's runtime data and expose Pi's built-in tools without prompts; that directory is a predictable working directory, not a filesystem sandbox. Plan, Guarded, and Review keep Pi's built-in tools disabled until a workspace folder is selected, while eligible milim-proxied tools remain available.

Images are sent as native RPC image blocks and require Privacy Off. Text uses the same server-side scan/redact/block gate as the other account runtimes. Pi discovery and startup failures are isolated from the other provider and account-runtime lanes.

CLI calls to an authenticated standalone server should pass `--token` or set `MILIM_API_TOKEN`; desktop account-runtime calls use the desktop app's per-launch bearer token internally.

## Codex

Codex uses the installed Codex CLI app-server.

| Surface | Behavior |
|---|---|
| `GET /codex/account` | Reads the current Codex account state. Accepts `?profile=`; every Codex surface below takes the same parameter. |
| `POST /codex/login/device` | Starts the ChatGPT browser login flow. This is what the desktop Providers UI uses. |
| `POST /codex/login/chatgpt-device` | Starts the ChatGPT device-code login flow. |
| `POST /codex/login/api-key` | Passes `{ "api_key": "..." }` to Codex app-server login. milim does not store this key. |
| `POST /codex/logout` | Logs out through Codex app-server. |
| `GET /codex/models` | Lists Codex models and forwards Codex model metadata to the picker. |
| `GET /codex/rate-limits` | Reads Codex account rate-limit state. Accepts `?profile=`, and records the reported window percentages for that account. |
| `GET /codex/threads` | Lists active or archived interactive Codex threads in cursor-based pages of 25, with optional `search`; `all=true` drains the matching catalog into one response. |
| `GET /codex/threads/{id}` | Reads one importable user/assistant transcript without changing or deleting the Codex thread. |
| `POST /codex/run` | Starts or resumes a Codex app-server thread with milim's selected tool approval and sandbox policy. |

`/codex/run` accepts `model`, `prompt`, optional `developer_instructions`, optional `images`, optional `cwd`, optional `reasoning_effort`, optional `thread_id`, optional `persist_thread`, and milim tool approval fields. Guarded and unapproved Review turns use Codex read-only mode, approved Review turns use workspace-write, and Open uses Codex `danger-full-access`; Plan stays read-only regardless of approval mode. A request is valid when the prompt is non-empty or at least one image is present. Each image is `{ "media_type": "image/png", "data": "<base64>" }`; PNG, JPEG, WebP, and GIF are accepted up to 2 MB each. milim validates the bytes after the privacy check, writes only those bytes into a private temporary per-turn directory, sends Codex app-server `localImage` inputs, and deletes the directory when the turn ends. Caller-supplied filesystem paths are never accepted as image inputs.

milim desktop persists the returned Codex thread id on the milim chat and sends it back on later turns, so reopening a chat resumes the same Codex app-server thread. Later turns send only messages after the stored sync cursor. Frozen milim global, thread, Agent, managed-preview, and cross-family workspace instructions use Codex app-server's `developerInstructions` channel and are not repeated inside the visible user prompt. One-off side calls omit `persist_thread` and remain ephemeral. Any effort except `auto` is forwarded to Codex as the app-server `effort` field.

The desktop model picker reads Codex `supportedReasoningEfforts`, `defaultReasoningEffort`, and `inputModalities`. Image-capable Codex models show Vision when Codex advertises image input; missing modality metadata remains unknown and does not block an attempted send. Text attachments remain bounded prompt context, while image attachments are sent as real multimodal inputs.

Codex image-generation results are streamed back as:

```json
{ "type": "image", "id": "...", "status": "completed", "url": "data:image/png;base64,..." }
```

milim renders those as generated image previews in chat. This covers Codex models that emit image-generation items when the installed Codex runtime exposes them.

Normal Codex processes initialize against the stable app-server API. milim starts one process per account operation or turn and safely declines interactive requests during non-interactive operations. A process that does not answer the `initialize` handshake within 30 seconds is stopped and the operation fails with that reason. When the app-server exits or stops answering, the error includes the last 2 KB it wrote to stderr. During turns, command and file-change approvals keep their existing Review behavior; additional permission requests always show the exact requested profile and grant it for that turn only. Standard MCP form elicitation supports top-level string, number, integer, boolean, and scalar-enum fields, with validation in both desktop and Rust. HTTP(S) URL elicitation requires explicit Open link and Continue actions. Unsupported schemas, OpenAI-specific forms, and unsafe URL schemes are decline-only. Entered form values are sent through the one-shot approval response and are not stored in the transcript, run trace, or resolved event.

milim's in-app Preview inspector is separate from the OpenAI Browser plugin. Codex, Claude, OpenCode, and Pi turns receive the same injected preview instruction and use the `preview_prepare_app` and `preview_start_app` milim MCP tools to inspect and start the selected project's dev command under milim's managed preview runtime, then use `preview_open_url` to open its loopback URL in the visible task. The managed process tree remains alive between account-runtime turns and is still covered by the Preview Stop action and milim shutdown cleanup. Once the page is ready, the existing scoped preview tools provide DOM inspection and interaction.

Codex warnings, configuration warnings, model reroutes/verifications, and deprecation notices appear as nonterminal run events. Unknown server requests receive JSON-RPC method-not-found responses instead of blocking the app-server stream.

The Providers screen exposes **Import chats** after Codex is connected. The picker loads the complete matching history, groups it by recorded project folder, and supports All, Active, and Archived scopes. Select a whole project, the no-project group, or individual chats; project selection is not narrowed by search, and existing imports are excluded. Missing folders remain visible under their recorded project but are display-only and never become the imported milim workspace. Selected chats import sequentially, continue past individual failures, and remain in the dialog for review or retry.

Import keeps only visible user/assistant text, replaces media-only messages with an omission marker, and omits reasoning, tool records, and local file references. milim attaches the original Codex thread id and the final imported message as its sync cursor, so the next Codex turn resumes without replaying the imported transcript. New milim chats have current local timestamps and no selected model; choose a Codex model before continuing. milim remains authoritative after this one-time import and does not continuously merge Codex history.

Legacy histories use stable `thread/read`. When Codex explicitly reports paginated history, chat import alone starts a narrowly experimental process and pages `thread/turns/list`; normal account operations and turns remain stable-only.

## Installed Claude CLI

milim does not include Claude Code, does not provide Anthropic credentials, and is not affiliated with or endorsed by Anthropic. This integration only invokes the user's separately installed official Claude CLI on the local machine. Use of Claude and Claude Code is governed by Anthropic's terms.

Claude CLI integration boundaries:

- milim invokes the local `claude` executable.
- milim uses Claude's documented `claude -p` stream-JSON interface and matches each structured `tool_result` to its `tool_use_id`.
- milim does not bundle Claude Code, proxy Claude access, or sell Claude access.
- Authentication and direct Anthropic communication are handled by the official Claude CLI; milim does not offer Claude.ai login.
- milim does not manage, store, or receive Claude credentials. Account profiles select a configuration folder for the CLI; the CLI still owns whatever credential it keeps there.
- Claude CLI usage remains subject to Anthropic's terms.
- Anthropic documents API-key or supported cloud-provider authentication as the unambiguous path for third-party and commercial integrations; milim does not represent subscription compatibility as an Anthropic partnership or entitlement.
- Some permission modes may allow Claude to run local tools and commands.
- Stale-session recovery asks before stopping a matching local Claude CLI process unless the turn is already in Open mode.

| Surface | Behavior |
|---|---|
| `GET /claude/status` | Checks installed CLI availability, auth state, account metadata, model aliases, and optional per-alias image capability metadata. Accepts `?profile=` to read one account profile. |
| `GET /claude/threads` | Lists locally retained top-level Claude chats in cursor-based pages of 25, with optional `search`; `all=true` returns the complete matching catalog. |
| `GET /claude/threads/{id}` | Reads the selected chat's active importable user/assistant branch without changing its Claude transcript. |
| `POST /claude/run` | Runs `claude -p --input-format stream-json --output-format stream-json` with milim's selected tool approval mode. |

`/claude/run` accepts `model`, `prompt`, the same optional base64 `images` array as Codex, optional `cwd`, optional `reasoning_effort`, optional `session_id`, optional `allow_session_recovery`, and milim tool approval fields. A request may be image-only. milim pipes a native user message containing text and Anthropic base64 image blocks into the CLI; no OCR or prompt-only image note is used. milim desktop stores one Claude session id per milim chat. New native sessions pass it as `--session-id`; existing Claude project transcripts pass it as `--resume`, so reopening a chat restores the same installed Claude CLI session instead of colliding with the existing transcript file. One-off side calls omit `session_id` and use `--no-session-persistence`.

The Claude account card also exposes **Import chats**. milim searches locally retained top-level UUID transcripts under Claude Code's project history and groups the complete newest-first catalog by recorded project folder. Select a whole project, the no-project group, or individual chats; search does not reduce project-wide selection, and existing imports open instead of duplicating. Selected chats import sequentially and failed transcripts remain selected for retry.

Import keeps human prompts and assistant text, joins assistant fragments around omitted tool activity, replaces media-only prompts with an omission marker, and omits reasoning, tools, task notifications, attachments, and internal command scaffolding. A retained project folder attaches the native session and sync cursor for `--resume`; a missing project remains grouped under its recorded path but imports as transcript-only and leaves the session stale so milim's existing Fresh/Resume choice appears before continuation. This is a one-time local import, not continuous synchronization or Claude.ai cloud history access.

If Claude reports that a persisted session id is already in use, Review and Guarded emit a recovery-required event and ask before milim tries to stop a matching local `claude`/`node` process for that exact session id and retry once. Open authorizes that recovery immediately. After stopping a match, milim waits for the recorded owner process to exit before removing only that session's registry file and retrying; an unrelated or still-live registry owner is preserved.

milim maps `low`, `medium`, `high`, `xhigh`, and `max` to Claude CLI `--effort`; `auto`, `none`, and `minimal` are omitted. Runs map milim approval modes onto Claude permission modes and do not set a max-turn cap. Guarded uses `dontAsk`, limits built-in tools with `--tools Read,Glob,Grep,TodoWrite,WebFetch,WebSearch`, still disallows shell and edit tools, and passes `--strict-mcp-config` so only milim's own MCP servers load; MCP servers and permission allow rules from the user's Claude configuration cannot add write or execute access. Open mode maps to Claude's `bypassPermissions` mode and authorizes exact-session recovery without another prompt; it may run tools and commands without additional Claude prompts, so use it only in trusted workspaces.

In Review, Claude asks for each approval through a per-run MCP endpoint on milim's loopback server. milim mints a token for that run alone and writes it, with the run's milim tool token, to a temporary configuration file that only the current user can read. The endpoint accepts only that token from a loopback peer, and the token and file are removed when the run ends. The desktop's own bearer token is never written to that file.

Claude's adaptive reasoning may omit a thinking summary even at an explicit high effort. milim preserves every streamed `thinking_delta` as a **Reasoning summary** and records one metadata-only diagnostic per successful turn with the raw thinking-delta count and projected reasoning-event count; the diagnostic never includes reasoning text and stays out of the visible transcript. When an explicit `high`, `xhigh`, or `max` turn produces no projected reasoning event, milim adds a calm **No reasoning summary** timeline notice instead of treating the turn as failed.

Claude CLI models in the picker advertise image input plus `low`, `medium`, `high`, `xhigh`, and `max` reasoning efforts. The built-in aliases include `sonnet`, `opus`, `haiku`, and `fable`.
