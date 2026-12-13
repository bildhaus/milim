<h1>
  <img src="./apps/desktop/public/milim-single-m.svg" alt="" width="38" />
  milim
</h1>

**Your local control plane for coding agents.** Use your own models and subscriptions, keep one canonical thread, review the diff, and ship.

milim is a model-agnostic software development app built around a Rust-owned agent runtime with interchangeable desktop and mobile clients. Connect hosted providers, local model servers, or installed coding-agent CLIs without rebuilding your workflow around one vendor.

[Website](https://milim.ai/) · [Documentation](https://docs.milim.ai/) · [Latest release](https://github.com/bildhaus/milim/releases/latest) · [Source](https://github.com/bildhaus/milim)

Release artifacts target Windows and macOS. Linux packaging is not a primary release target, but the Rust server and Tauri app remain source-buildable.

## Why milim

- **One canonical thread.** Conversation, workspace context, attachments, tool activity, approvals, and review history stay together when you change models or runtimes.
- **Threads can collaborate.** Drag one root chat into another to create a reciprocal link with bounded transcript reads, durable mailbox sends, and explicit reply waits, without merging either history.
- **Your runtime choice.** Switch the next turn between hosted providers, Ollama, LM Studio, or vLLM, and separately installed Codex, Claude, OpenCode, or Pi runtimes. Thread history stays put; provider turns can keep per-model generation and capability overrides. Codex and Claude can hold several signed-in accounts, and a chat pins one or lets milim pick whichever has the most room left.
- **Compare models or get a recommendation.** Run a draft across two or three models in separate Git worktrees. Compare diffs, reported checks, duration and available cost data, then apply one reviewed result. **Auto for this draft** considers local check outcomes and your ratings for similar tasks when choosing between the current model and favorites.
- **Background tasks and workflows.** Use `/tasks` to prioritize work across projects, track approvals and cost, and optionally verify changes with a local check and bounded repairs. Use `/workflow` to turn completed chat prompts into reusable steps with named inputs.
- **Local code search.** Open **Search code** from the project menu to find definitions, imports and related code. Choose which excerpts to include in a draft.
- **Project briefs.** Review the local scan of repository layout, conventions and commands, add decisions, and save a brief for reuse across chats with Memory enabled.
- **Explicit local boundaries.** Workspace selection, model routing, outbound privacy, and approval mode remain visible and under your control.
- **Execution you can inspect.** Consequential tool calls can pause for review. Review a completed turn’s Git diff and undo its changes while preserving later, non-conflicting edits. The desktop **Attention** bell brings approvals, questions, blocked work, and Worker proposals together across projects.
- **A workbench when you need it.** The **Tools** launcher opens MCP servers (local stdio commands or remote Streamable HTTP URLs with OAuth sign-in) and Apps, Skills, Schedules, media generation, Pull requests, and Usage. `Ctrl/Cmd+K` opens a command palette for every manager, including Providers, Agents, Memory, Google Workspace, and Mobile, plus panels, chat actions, and slash commands. Markdown files in `.milim/commands` or `.claude/commands`, in the project or your home folder, add [custom slash commands](docs/wiki/desktop.md#custom-slash-commands) with `$ARGUMENTS` templates. Workers and previews extend the thread from the inspector.
- **Direct mobile control.** The native iOS and Android companion connects to paired desktops over Tailscale, trusted LAN discovery, or a manual URL. Enabled desktop transports restore automatically after milim restarts. milim operates no relay, account service, or cloud transcript store for this path.

Provider-backed chat and installed account runtimes remain distinct. Provider models use milim's tool-agent loop, which adds milim's coding-agent base prompt, your instructions ordered from broadest to most specific, a stable environment block, a compact index of installed skills (user skills plus the workspace's `.milim/skills` and `.claude/skills` folders) that the model loads on demand, and a per-turn note with the date and Git state. Later turns replay earlier turns' tool calls and output as the model saw them, so a follow-up builds on what was already read and the provider's prompt cache stays warm ([details](docs/wiki/agents.md#conversation-history-across-turns)). The loop retries transient provider failures, tells the model when it keeps repeating the same failing or denied call, and compacts older context instead of failing when a prompt no longer fits ([details](docs/wiki/agents.md#agent-loop-behavior)). Its built-in tools include file search, [web search](docs/wiki/desktop.md#web-and-checklist-tools) (DuckDuckGo, or a saved Brave Search or Tavily key), readable page fetches, and a task checklist, and `ask_user` for multiple-choice questions when a wrong guess would be costly; in Plan mode the model hands over its plan with `exit_plan_mode` for one-click approval. Large MCP catalogs and rarely used tool groups (schedules, MCP server management) are [deferred](docs/wiki/agents.md#deferred-tools): the model looks them up with `tool_search`, so the request's tool list stays short and its prompt cache stays valid. Account runtimes retain their own sessions, prompts, and tools behind the same visible approval policy. [Hooks](docs/wiki/agents.md#hooks) in `.milim/settings.json` (project) or `~/.milim/settings.json` (user) run your own commands before and after tool calls, when a turn starts, and before a run finishes; project hooks run only after you review and trust them. File edits also report new language-server errors, and a read-only `diagnostics` tool checks files on demand ([details](docs/wiki/desktop.md#language-server-diagnostics)).

## Core workflow

1. Connect a hosted provider, local model server, or installed account runtime.
2. Optionally choose a workspace and confirm the privacy and approval boundaries above the composer.
3. Send a bounded task, approve consequential actions when required, and inspect the resulting diff or preview.
4. Choose **Review with…** for a read-only second opinion, then **Select findings** and **Prepare fixes** to draft a follow-up for the original model in the same thread.

The [quickstart](https://docs.milim.ai/quickstart) walks through this safe-change loop end to end.

## Get started

### Install the desktop app

Download the Windows portable EXE or macOS universal DMG from the [latest GitHub release](https://github.com/bildhaus/milim/releases/latest).

The desktop app embeds the server and runs as a single instance, so normal use does not require a separate `milim serve` process. On first run, choose a runtime, optionally choose a workspace folder, and open milim.

### Run the desktop app from source

Use Node 22.23.4+ (22.x) or 24.22.1+ (24.x) with the repository-pinned pnpm 9.15.9, then run from the repository root:

```powershell
corepack enable
pnpm -C apps/desktop install
pnpm -C apps/desktop tauri:dev
```

Desktop Tauri commands load an ignored repository-root `.env.local` when it exists. Provider credentials can also be added through the app and are stored in encrypted local state.

### Run the native mobile app from source

The companion is a bare React Native project; it does not include Expo or EAS.

```powershell
pnpm -C apps/mobile install --frozen-lockfile
pnpm -C apps/mobile verify
pnpm -C apps/mobile android
```

Run iOS from macOS with CocoaPods and `apps/mobile/ios/MilimMobile.xcworkspace`. Pairing and control require the milim desktop process to remain alive. Signed beta builds are delivered from immutable release tags through the protected, manual mobile-store workflow to TestFlight and Play internal testing; public promotion remains a separate manual store action.

### Run the standalone server

The `milim` CLI exposes OpenAI-, Ollama-, and Anthropic-compatible routes over a local HTTP API. Point `MILIM_REMOTE_BASE_URL` at an OpenAI-compatible backend such as Ollama, LM Studio, vLLM, OpenAI, or OpenRouter:

```powershell
cargo build --release
$env:MILIM_REMOTE_BASE_URL = "http://localhost:11434/v1"
cargo run -p milim-cli -- serve
```

In another terminal:

```powershell
cargo run -p milim-cli -- status
cargo run -p milim-cli -- models
```

OpenAI-compatible clients can use `http://127.0.0.1:7377/v1`. milim does not ship a GGUF inference runtime; local inference remains the responsibility of the configured model server. See the [API reference](https://docs.milim.ai/api) for supported routes, authentication, and examples.

## Architecture

| Part | Responsibility |
|---|---|
| Desktop app | Tauri 2 with Vite, React, and TypeScript. Presents canonical thread state plus desktop-only workspace, preview, Git review, and a dedicated theme-aware full-window Settings surface that leaves the active workspace mounted. |
| Native mobile app | Bare React Native with TypeScript and Metro. Acts as a bounded, multi-host controller and cache for paired desktops; live events and transcript projection are frame-coalesced and incremental, streamed answers re-render only the Markdown block being written, the thread drawer and keyboard tracking run on the native UI thread, binary attachments use a native streamed upload when supported, and thread height follows the native keyboard so the composer and followed transcript tail remain visible. |
| Embedded server | In-process Axum server and Rust `RunManager`. Owns active turns, queues, approvals, normalized events, and runtime adapters. |
| Local data | Desktop SQLite is authoritative for threads, reciprocal thread links, mailbox exchanges, runs, timelines, queues, approvals, and favorite model IDs. Mobile SQLite is a host-partitioned cache for timelines, drafts, and client-only picker layout. |
| Model sources | Hosted providers, local OpenAI-compatible servers, and separately installed account-runtime CLIs connect through explicit routing and privacy boundaries. |

Desktop and mobile are replicas of Rust-owned canonical state. Model and reasoning changes, message deletion, thread branching, favorites, queues, approvals, and linked-chat exchanges commit there before clients reconcile. Accepted work survives a hidden or reloaded desktop window; quitting or restarting interrupts unfinished runs. A few turn kinds are still driven by the desktop window itself (edit and resend, goal loops) and stop if that window reloads.

- **Conversation and review.** Long histories load in pages and keep a bounded number of rows mounted while preserving the reader's position. Streaming keeps following the latest output until the reader scrolls upward. Model switches retain the thread and add a quiet history notice. Attach supported files and images, inspect effective context before sending, steer a compatible active run, or queue a follow-up. Provider run limits can bound further model and tool steps. See [desktop workflows](docs/wiki/desktop.md), [history loading](docs/wiki/desktop.md#desktop-performance-and-history-loading), and [models and providers](docs/wiki/models.md).
- **Workspaces and previews.** Folder-backed chats share one managed App runtime per workspace. Preview actions stay bound to the originating chat; App and URL previews retain their own zoom, mute, and navigation state. Healthy runtime details collapse automatically, including after switching through Code. An optional `.milim/preview.json` specifies the launch command and readiness checks. See [artifacts and previews](docs/wiki/desktop.md#artifacts) and [Git review](docs/wiki/desktop.md#git-side-panel).
- **Host coding tools.** With a folder selected, provider and local models read files by numbered line range (images, and Jupyter notebooks as cells), find files with gitignore-aware paged `glob` and paged, optionally multi-line `grep`, look up definitions, references, and symbols through the language server, make whitespace-tolerant edits that require a prior read, show a diff, and refuse stale content, apply all-or-nothing multi-file patches (OpenAI GPT, o-series, and Codex models), edit notebook cells, and run bash or PowerShell commands with per-call timeouts. Read records, the shell's working directory and exported environment, and background processes such as dev servers persist across a chat's turns. Missing paths come back with similarly named files. See [host file and shell tools](docs/wiki/desktop.md#host-file-and-shell-tools).
- **Several accounts per runtime.** Codex and Claude keep their whole account state in one relocatable folder, so milim can offer more than one signed-in account per runtime without reading, copying, or storing a credential. Each chat pins an account or leaves it on Auto, which prefers the account with the most reported headroom and steps around one that is rate limited. See [account runtimes](docs/account-runtimes.md#multiple-accounts-per-runtime).
- **Agents and continuity.** Linked chats exchange bounded reads and durable messages. Scheduled occurrences freeze their model, workspace, privacy, time zone, and approval boundary and appear on both clients. Codex, Claude, OpenCode, and Pi retain native session bindings and sync only intervening conversation; Codex receives frozen instructions through its native developer channel. See [linked chats](docs/wiki/desktop.md#linked-chats-and-mailbox), [Agents and schedules](docs/wiki/agents.md), and [account runtimes](docs/account-runtimes.md).
- **Local data and privacy.** Canonical messages retain usage and cost provenance, and the local run ledger supports inspection without loading diagnostics into the ordinary transcript. Privacy gates cover outbound text and structured tool data, but for account runtimes only the prompt milim sends: files the CLI reads with its own tools reach its provider ungated. Backups use atomic file replacement, support files larger than 64 MiB, and require an idle runtime before restore. Memory has explicit review, archive, restore, deletion, and retrieval benchmarks. See [privacy and recovery](docs/wiki/privacy.md) and [memory](docs/wiki/memory.md).
- **Mobile recovery.** Paired phones use the same desktop model catalog and canonical favorites, with local caches and drafts partitioned by desktop. Foreground reconnect catches up from canonical state without sending drafts or decisions. An uncertain command result exposes an explicit retry with the original ID and desktop association. See [pairing and foreground synchronization](docs/wiki/voice-media-mobile.md#mobile-companion).

App-wide Custom instructions apply to newly accepted turns; repository `AGENTS.md` and `CLAUDE.md` remain workspace-scoped. Detailed attachment limits, approval policies, notification counts, preview lifecycles, steering, and shutdown behavior live in the [desktop reference](docs/wiki/desktop.md).

## Development

Use the smallest relevant check for the area changed:

```powershell
# Rust workspace
cargo test
cargo clippy --workspace --all-targets

# Desktop
pnpm -C apps/desktop verify
pnpm -C apps/desktop test            # all tests/*.test.* files; pass a name to filter, e.g. `test google-workspace`

# Release-runtime performance proof (Windows WebView2)
pnpm -C apps/desktop perf:canonical

# Seven fresh canonical processes with median/p95 reporting
pnpm -C apps/desktop perf:suite

# Native mobile
pnpm -C apps/mobile verify

# Site and documentation
pnpm -C apps/site build
```

Agent-quality evals live in [`evals/`](evals/README.md). `node evals/run.mjs` drives a running desktop app through `/control/v1` with a paired Mobile device key, runs 34 fixture tasks (bug fixes, spec implementations, multi-file refactors, large-file and large-context edits, AGENTS.md compliance, read-only questions, multi-step work, multi-turn continuity where later turns depend on what earlier turns listed, changed, or started, ambiguous edits, Python, TypeScript, Rust, debugging from a CI log, test writing graded by seeded mutants, tool-error recovery, a background server, and approval denials), grades each with a deterministic check that can also read the run's trajectory (each turn's answer and workspace snapshot, tool calls, approval decisions), and records steps, tool calls and errors, tokens, cost, wall time, and trajectory waste (redundant re-reads, failed edits, repeated identical calls, test/build runs, steps to the first change, denied-call retries). A task can carry an approval policy, which runs it in Review mode and denies matching requests. `--repeat N` samples each task N times and reports pass fractions and pass@k. `node evals/validate.mjs` checks every grader against reference, alternative, and wrong solutions without a model and runs in CI. A check passes only when its process exits 0 and prints the runner's one-time verdict line, results record the harness commit, app version, and a hash of the first request's system prompt and tool list, and every sample that does not pass keeps its trajectory and workspace diff. `node evals/compare.mjs` compares one or more result files per side with a per-task Fisher exact test, a suite-level sign test, and a pooled exact stratified test; timeouts, unfinished runs, and errors are reported separately, stay out of those tests, and fail the comparison when they exceed 20% of the candidate's samples. When `MILIM_EVAL_PROVIDER_KEY` and `MILIM_EVAL_MODEL` are configured, the Desktop integration workflow runs a four-task subset against the real Tauri debug app, and the Eval regression gate runs a subset three times on pull requests that touch the agent harness and fails on a significant drop against the committed baseline in `evals/baselines/` for that model. When the secret, the model variable, or the baseline is missing, neither runs; each says so with a "DID NOT RUN" warning annotation and job summary, and the gate's eval job shows as skipped rather than green.

Platform release work should also follow the [release guide](https://docs.milim.ai/release). The broader packaged-app and Tauri smoke path is available through `pnpm -C apps/desktop verify:tester-ready`.

Pull-request and `main`-push CI splits complete desktop verification between the Rust matrix, an MSRV check, a dependency audit (both Cargo lockfiles plus a check that they agree), the frontend job (including bundle-size budgets), and a Windows WebView2 close-to-tray check. Cargo builds, tests, and lints in CI run with the committed lockfiles (`--locked`). A newer push to a pull request cancels that pull request's superseded CI run; runs on `main` are never cancelled. The mobile iOS and Android jobs run on pushes to `main` and on pull requests that change `apps/mobile/`, `contracts/`, `crates/milim-control-contract/`, `VERSION`, or the CI and mobile-store workflows. A weekly scheduled workflow reruns the dependency audit on `main` for both lockfiles and keeps one tracking issue open while it fails. Workflow actions are pinned to full commit SHAs (except three artifact upload/download references in the release workflow that `verify-release-workflow.mjs` asserts by tag), and Dependabot proposes their updates as one grouped weekly pull request. The Desktop integration workflow runs on pushes to `main` and manual dispatch, with no scheduled reruns of unchanged commits. It runs the full Windows WebView2 E2E suite and the seven-process perf suite with timing budgets reported, and builds and launches the macOS desktop app in debug for a control-API smoke test. Performance budgets are enforced only on a pinned benchmark machine. Release runs reuse that protected validation and add the canonical Windows runtime benchmark plus packaged-artifact checks.

## Documentation

| Topic | Reference |
|---|---|
| First run and the core desktop loop | [Quickstart](docs/wiki/quickstart.md) |
| Desktop workflows and controls | [Desktop app](docs/wiki/desktop.md) |
| Providers, local models, and runtime lanes | [Models and providers](docs/wiki/models.md) |
| Compatible endpoints and authentication | [API](docs/wiki/api.md) |
| Outbound data controls and backup recovery | [Privacy](docs/wiki/privacy.md) |
| Pairing, mobile control, and reconnection | [Media and mobile](docs/wiki/voice-media-mobile.md) |
| Codex, Claude, OpenCode, and Pi boundaries | [Account runtimes](docs/account-runtimes.md) |
| Builds, artifacts, and verification | [Release](docs/wiki/release.md) |

The public documentation site is generated from `docs/wiki/*.md`; those pages are the canonical source for detailed behavior.

## Third-party account runtimes

Codex, Claude, OpenCode, and Pi integrations invoke separately installed tools and do not bundle their CLIs, credentials, subscriptions, or provider access. Authentication and direct provider communication remain governed by each tool and provider. milim is not affiliated with or endorsed by Anthropic, and Claude usage remains subject to Anthropic's terms.

Review the [account-runtime reference](docs/account-runtimes.md) before enabling permissive tool modes.

## License

[MIT](LICENSE)
