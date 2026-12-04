---
id: agents
path: agents
label: Agents
title: Agents, tools, skills, and schedules
summary: Reusable Agent profiles, Worker Runs, tool modes, skills, schedules, and approval policies.
group: Core
order: 50
updated: 2026-09-27
---

Agents are for repeatable behavior, tool access, and longer work. Keep one-off questions in plain chat; save an agent when the same instructions or tool policy should survive across threads.

## Agent building blocks

| Block | Behavior |
|---|---|
| Named Agents | Model-agnostic profiles with name, description, deterministic avatar seed, system prompt, tool mode, and skill mode. **Start chat** creates a normal thread bound to the Agent while model choice remains thread-owned. The generated avatar follows the Agent through desktop persona, schedule, and assigned Worker surfaces plus the native mobile composer and Agent sheet; unassigned Workers receive deterministic run-local identities. An Agent is a saved role; a Worker is one live instance of that role. |
| Tool modes | `all`, `custom`, or `none`. `all` [defers](#deferred-tools) the `schedule_*` and `mcp_server_*` groups, `list_agents` (unless delegation or Plan mode uses it), and a large MCP catalog: they stay callable but are left out of the request's tool list until the model looks them up with `tool_search`. `current_time` stays hidden because each turn carries the date. A `custom` Agent lists every tool it names directly, and account runtimes always list the schedule and MCP groups. |
| Skill modes | `auto`, `custom`, or `none`. Auto offers every enabled user and project skill, Custom only the Agent's allowlisted user skills, and None no index or skill tools. Explicit `@Skill Name` and `/Skill Name` prompt tags load a matching enabled skill in full for that turn, limited to the allowlist in Custom. See [Skills](#skills). |
| Run timeline | Start, token, reasoning, tool call, bounded tool result, [hook](#hooks), memory, Worker Run, per-request usage deltas, final usage, and error events render as structured stream parts. Tool results are capped before timeline persistence and again for model replay (see [Agent loop behavior](#agent-loop-behavior)). Worker events carry monotonic cursors and reload on demand. Runs stop at 100 model turns by default (`stopped_at_limit: true`). |
| Schedules | Cron schedules capture an explicit model, creation workspace, prompt, files, and optional Agent. Each occurrence is a normal canonical thread with a durable schedule origin, complete run ledger, and desktop/mobile visibility. Retrying the same occurrence is idempotent. Legacy schedules with no model temporarily fall back to their Agent's deprecated saved model; editing persists that fallback. Missing both records a visible error. |
| Tool approval | The UI sends approval policy to the server-side agent loop and resolves exact one-shot Review requests inline. |
| MCP Apps | Negotiated MCP tools may attach a server-authored `ui://` view. The agent sees bounded fallback content while the transcript retains the full structured App result and descriptor. App-only tools stay out of the model catalog. |

## Agent loop behavior

These rules apply to milim-native provider runs, streamed or not: a non-streaming `/agents/run` collects the same loop, with the same retries, compaction, and cut-off recovery. Account runtimes use their own loops.

| Concern | Behavior |
|---|---|
| Limits | A run stops at its step limit (100 model turns by default), its optional time or spend limit, or the user's Stop. Limits are checked between model and tool boundaries, and time spent waiting for a person to answer approvals does not count against the time limit. A time limit does not slow a step down: its parallel-safe read-only calls still run together, and a call still queued behind a slower one when the limit passes is skipped. The stop reason ("… Send Continue to start another bounded run") arrives as a `notice` event: it is shown to the user and never replayed to the model as assistant text. An answer that was already complete when the time or token limit passed is delivered as the answer, followed by a notice that the limit was reached ("… The answer is complete."); a spend limit still pauses the run. Before the step limit the model is told when two steps remain and when the last one starts, and that tool calls in its last response will not run, so it ends with a final answer. A paused run can be continued, and Continue starts a run that sees the stopped run's own messages (see [Conversation history across turns](#conversation-history-across-turns)). |
| Provider retries | Rate limits (429), overload (529), server errors (5xx), request timeouts or conflicts (408/409), connection failures, and a stream that closes without its completion event ("provider stream ended before a completion event") are retried up to 8 times with exponential backoff and jitter (from 1 s, at most 30 s per wait, about two minutes in all). A provider `Retry-After`, Gemini `retryDelay`, or "retry in Ns" is waited out in full up to 5 minutes; a longer one fails the run at once with "not retried: the provider asked to wait …", as does a wait that would pass the run time limit. One step waits at most 10 minutes in total, and the final error says how many attempts were made. A 429 counts as a rate limit unless its body reports hard billing or credit exhaustion (such as `insufficient_quota`), which fails at once like auth, unknown-model, and bad-request errors; context-length errors are handled under Context overflow. Tool calls are neither announced nor run until their stream completes, so a failed step is discarded and retried even after tool-call arguments started streaming. Each retry emits a `provider_retry` event with the attempt, delay, reason, and the bytes of text and reasoning the failed attempt streamed. The chat drops that partial text at once and shows a quiet "Retrying after rate limit (attempt 2, 4s)..." line while it waits, which folds into the work summary once the retried step streams; the run timeline shows the same line. Mobile shows a compact "Retried after..." row. Backoff never outlasts the run time limit, and Stop cancels it. |
| Tool arguments | Arguments that are not valid JSON, miss required properties, or give a top-level property the wrong type are answered with an error the model can act on, and the tool does not run. Empty arguments count as `{}`. An unknown tool name returns the list of available tools, and points to `tool_search` when the run has deferred tools. When the response was cut off at the output token limit, the error says so and asks for smaller calls. |
| Repeated calls | milim tracks each call in a run by tool name and arguments, ignoring key order and whitespace. A call fails when its result carries an `error`, a non-zero `exit_code`, or `timed_out`, so a command that keeps exiting non-zero counts. From the third time the same call fails with the same arguments, its result tells the model to stop retrying it unchanged and change approach; the call succeeding, or any call that is not read-only succeeding, resets the count, and another call failing does not. The fifth failure warns that the run ends at the next one, and the sixth pauses the run like a limit ("Stopped because `shell` failed 6 times in a row with the same arguments…"; a Worker writes its report first). A read-only call that returns the same result a third time with no such state-changing call in between gets a lighter note to use the output it already has. A call that a person or a `PreToolUse` hook denied is not run, sent to hooks, or sent for approval again in that run: an identical call gets the earlier denial plus a note. An approval that timed out is not remembered as a denial. Notes are appended to the model-visible tool result as `[milim] …`, like hook feedback, and the run ledger records them exactly as sent. |
| Deferred tools | See [Deferred tools](#deferred-tools). A `call_tool` call is validated, approved, hooked, shown, and run as the deferred tool it names. |
| Cut-off responses | A response cut off at the output token limit (`length`, including Anthropic `max_tokens`) does not end the run: milim adds a short note asking the model to continue with smaller tool calls and takes another step, at most twice in a row. |
| Unusable responses | A response with no text and no tool call, or one the provider ended with finish reason `error`, is not taken as the answer. milim discards it and asks again, at most twice in a row: each emits a `provider_retry` ("empty response" or "response ended with an error"), and the second also tells the model its last response could not be used. A response that still ends in `error` fails the run; one that is still empty ends it with the notice "The model ended its turn without a reply, even after it was asked again." A final response stopped by the provider's content filter (`content_filter`) is delivered with a notice saying so. The `done` event carries the final response's `finish_reason`. |
| Tool output | The model receives a tool's plain-text projection verbatim when it has one. Otherwise a string result is sent raw, and an object's multi-line string fields are lifted out of the JSON into `--- field ---` sections with real newlines. Output over 2,000 lines or 50 KiB keeps its head and tail around a `[… N lines / M bytes omitted …]` marker. All tool results of one step together add at most 100 KiB of model-visible text; over that, the largest results are shortened first. The full text is saved under `~/.milim/tool-output/<run id>/<call id>.txt`, and the model is told the path so it can page through it with `read_file` offset/limit or `grep`. Saved output older than seven days is pruned at startup. The transcript keeps the structured result. |
| Context window | When the model's context window is known (see [Models](models#context-windows)), milim estimates the prompt before each step: characters / 4, calibrated by the `prompt_tokens` the provider reported for the previous step and never below the raw estimate. Above 60% of the window, tool results older than the six most recent are replaced with a short stub, oldest first, until the estimate is back at 45%. Eliding edits messages the provider may have cached, so it happens in one batch that lasts several steps, and a pass that could free less than 5% of the window waits (unless the prompt is also over the summary threshold). Results under 1 KB, results of `load_skill`, and results for the latest turn are never touched, and every tool call keeps its result. The stub of a read-only call says to re-run the tool if the output is needed; the stub of any other call says the call already ran and must not be repeated to see its output. Above 85%, one request to the same model summarizes the oldest messages. The user request that started the run, the exchange it replies to (the previous user message through its answer, unless that alone is over a quarter of the window), the latest assistant turn, and the last four turns stay verbatim. Per-turn context and `UserPromptSubmit` hook context from earlier turns are dropped, neither kept nor summarized; only the latest of each stays. The summary is asked for under fixed headings (user requests and constraints, decisions, files, commands and results, errors and fixes, current state, next step) and a size bound of about 5% of the window (1,500 to 12,000 characters; a reply over twice that is cut in the middle). After it milim appends, verbatim, the state it holds itself: the unfinished `todo_write` checklist, background processes still running, and, once Plan mode has ended, the plan handed over with `exit_plan_mode` when the summary folded that call away. An earlier summary is folded into the new one instead of stacking, and its plan is carried over. The summary request resends the run's own messages up to the end of the summarized span, as they were last sent and with the same tools, tool choice, reasoning effort, and thinking budget, so the provider can reuse its cached prompt prefix, then adds one user message asking for a text-only summary. `tool_choice` is left exactly as the steps send it, since Anthropic drops cached messages when it changes; a reply that calls a tool anyway counts as no summary. If that prefix would fill more than 85% of the window, it uses the messages with this pass's elisions instead. When neither fits, the reply has no summary, or the provider rejects the prefix request with an error retries cannot fix (such as a context-length error), it falls back to a standalone request with a transcript capped at half the window, sent with provider-default sampling and no reasoning settings. Either way it uses the same retry policy and no stop sequences, raises a run output cap to at least 4,096 tokens, and counts toward the run's usage. If it fails, milim elides the older tool results instead and `context_compacted` carries `summary_error`. A `context_compacted` event reports what changed, shown in the chat as a quiet notice such as "Context compacted: 12 older tool outputs elided, 30 messages summarized", and the request committed to the run ledger is exactly the one sent. When the pass changed messages from earlier turns, the event carries `history_compacted` and the result is [kept for later turns](#conversation-history-across-turns). |
| Context overflow | A context-length error, or a `model_context_window_exceeded` stop, does not fail the run. milim emits a `provider_retry` with reason "context window exceeded", force-compacts (elides every tool result before the latest assistant turn, except those under 1 KB and loaded skills, keeps the request and the last two turns, and summarizes the rest, including the exchange before the request), and retries the step once, even when the model's window is unknown. The rejected prompt's size becomes the run's effective window. If the prompt still does not fit, the run fails with "The conversation no longer fits this model's context window, even after compacting older context". |
| Approvals | All approval requests of one step appear at once and can be answered in any order; the results are applied in call order. An interactive approval waits up to 60 minutes. On expiry the call is denied, the model sees "approval request timed out", the approval card reads "Approval timed out", and the stored approval is marked expired. |
| Decisions for the user | `ask_user` (one to four multiple-choice questions, each with a header of at most 12 characters, two to four options, and an optional multi-select) and, in Plan mode only, `exit_plan_mode` (a Markdown plan) are read-only, so they never ask for approval. Calling one ends the run once every result of that step is recorded; only a step's first decision counts. The model sees "Waiting for the user's answer; it will arrive as the next message", the run records a `user_decision_requested` timeline item, and the decision's Markdown text is appended to the assistant message. The user's answer is the thread's next `turn.send`, which names the decision in `answers_decision`; the decision is closed by a `user_decision_resolved` item (`answered`, or `superseded` when another turn starts first). The tools are offered only to interactive canonical turns: not to Workers, scheduled turns, linked-thread mailbox turns, `/agents/run` or `/v1` requests, or account runtimes. |
| Timing | Each model step records a `model_timing` run event (start time, time to first token, duration, attempts, finish reason) and each executed tool a `tool_timing` event (duration and whether it failed, including a non-zero exit code or a timeout). |

## Approval modes

| Mode | Server behavior |
|---|---|
| `review` | Read-only tools run automatically. Every mutating, command, or unknown call pauses before execution and shows its exact arguments inline. `http_fetch` runs automatically only for a host the user linked in the chat or `web_search` returned; any other host asks first. A call that names a file under `.git`, `.milim`, `.claude`, or `.vscode` (hooks, settings, skills, commands, editor tasks) asks every time: no **Allow for this chat** rule or hook covers it, and the prompt says why. Approve or Deny resolves only that invocation; Stop, disconnect, restart, or the run ending for any other reason cancels it, and a request left unanswered for 60 minutes is denied with "approval request timed out" and stored as expired. This is the default for new chats. |
| `guarded` | Only tools declaring a read-only effect are exposed. Writes, commands, schedules, computer/preview actions, memory writes, and unclassified MCP tools are withheld. External MCP tools count as read-only only when their server marks them `readOnlyHint` and the user enabled **Trust this server's read-only hints**; otherwise Guarded withholds them. |
| `open` | Host filesystem and shell tools run with unrestricted machine access; the selected folder is their working directory, not a sandbox boundary. Supported account runtimes receive their native full-access mode. Enabled-tool, computer-use, MCP, memory, skill, connector-input, and connector-authorization gates still apply. Switching to Open auto-approves ordinary pending and subsequent command, file-change, and permission requests. |

milim-native uses the registry's effect metadata. Review and Guarded bind host filesystem tools to the selected workspace; Open removes that boundary. The separate **Docker sandbox** setting only enables the bounded `run_command` tool and does not constrain Open host tools. Codex keeps `on-request` approval and relays app-server command, file, and permission requests: Review uses a workspace-write sandbox after approval, while Open uses Codex `danger-full-access` and auto-approves ordinary requests. Claude uses a temporary per-run Streamable HTTP MCP permission tool and deletes its run token/configuration on completion. A runtime that cannot support its approval protocol fails Review instead of silently switching modes. API callers may still set `tool_approval_grant: true` as an explicit whole-run compatibility grant; streamed desktop runs do not.

Each turn also reloads workspace instructions. milim-native receives both AGENTS and Claude families. Codex relies on its native AGENTS discovery and receives Claude-family additions; Claude relies on native Claude discovery and receives AGENTS-family additions. Conditional Claude rules with `paths:` frontmatter are reported but not globally applied by milim.

## Hooks

Hooks run your own shell commands at fixed points of a milim-native run: before a tool call, after it, when a turn starts, and when the run is about to finish. Managed Workers on a milim model run them too, for the folder they work in (their review worktree when they have one). Account runtimes (Codex, Claude, OpenCode, Pi) keep their own hook systems and don't run milim hooks. Hooks run only for runs with a working folder.

Configure them under `hooks` in `~/.milim/settings.json` (user, or `$MILIM_HOME/settings.json`) and `<workspace>/.milim/settings.json` (project). User hooks run first, then project hooks, each in file order.

```json
{
  "hooks": {
    "PreToolUse": [{ "matcher": "shell|edit_file", "command": "./scripts/guard.sh", "timeout_secs": 30 }],
    "PostToolUse": [],
    "UserPromptSubmit": [],
    "Stop": []
  }
}
```

`matcher` is a regex that must match the whole tool name (`shell|edit_file`, or `github_.*__.*` for one [MCP server's tools](desktop#mcp-apps)); empty or missing matches every tool, and it is ignored for `UserPromptSubmit` and `Stop`. A tool also matches under its earlier names, so a matcher written for an older MCP tool name keeps working. `timeout_secs` defaults to 30 (max 600); a hook that runs longer is stopped with its whole process tree and logged as timed out. Commands run with `sh -c` (PowerShell on Windows) in the workspace folder, with the same search path as other helper tools. Milim's own secret `MILIM_*` variables are withheld; `MILIM_HOOK_EVENT` and `MILIM_WORKSPACE` are set. The event arrives as JSON on stdin:

```json
{"event": "PreToolUse", "tool_name": "shell", "tool_input": {"command": "cargo test"}, "call_id": "call_1", "run_id": "…", "thread_id": "…", "workspace": "/path/to/repo"}
```

`PostToolUse` adds `tool_output` (the tool's structured result), `UserPromptSubmit` has `prompt` instead of tool fields, and `Stop` has `last_message` and `stop_continuations`.

| Event | Exit 0 | Exit 2 | Other exit codes |
|---|---|---|---|
| `PreToolUse` | Runs before approval. Stdout `{"decision":"deny","reason":"…"}` denies the call with that reason. `{"decision":"allow"}` skips the Review approval prompt only when it comes from a user hook and user settings set `"allow_hooks_to_approve": true` (never read from project settings). A project hook can deny a call or add context but never approve one; its allow is logged and the approval policy still applies. Allow never adds a tool: Guarded and Plan mode still withhold what they withhold. Allow also never covers a call that names a file under `.git`, `.milim`, `.claude`, or `.vscode`; that call still asks. | Denies the call; the model sees stderr as the reason. | Logged as a hook error; the call proceeds. |
| `PostToolUse` | Non-empty stdout (up to 8 KiB) is appended to the model-visible tool result as `[hook] …`. | Stderr is appended the same way, as feedback. | Logged as a hook error. |
| `UserPromptSubmit` | Runs before the turn's first model step. Non-empty stdout is added as extra context in a system reminder. | Blocks the turn; the run ends with stderr as the reason. | Logged as a hook error. |
| `Stop` | The run finishes. | The run continues with stderr as a note to the model, at most 3 times per run. | Logged as a hook error. |

Every hook run appears in the run timeline with its event, command, outcome, and duration. Routine runs fold into the turn's work summary; denials, blocks, errors, and timeouts show as warnings.

**Project hooks need trust.** Project hooks are code from the repository, so they don't run until you trust them. A run that finds untrusted project hooks skips them and shows **Project hooks are not trusted** in the timeline; **Review and trust hooks** lists the commands and records trust for that workspace and that exact `hooks` configuration in `~/.milim/config/hook-trust.json`. The recorded SHA-256 covers the `hooks` value and the content of every workspace file a command names by its path from the workspace folder (`./scripts/guard.sh`, or a path under `$MILIM_WORKSPACE`), so any change to the project's hooks or to one of those scripts needs trust again, including a change made while a run is in progress: the run stops running project hooks and shows the notice. Up to 8 MiB of scripts is hashed by content and anything beyond that by size and modification time; files a script loads itself are not covered, so review what it sources. User hooks are always trusted. `GET /hooks?workspace=<path>` returns both configurations, the hashed script paths (`project.scripts`), and the trust state, and `POST /hooks/trust` with `{workspace, config_hash, trusted}` records or removes trust; trusting with a hash that no longer matches the file is refused.

Examples:

```json Block rm -rf
{"hooks": {"PreToolUse": [{
  "matcher": "shell",
  "command": "grep -q 'rm -rf' && { echo 'rm -rf is blocked in this repo' >&2; exit 2; }; exit 0"
}]}}
```

```json Format after edits
{"hooks": {"PostToolUse": [{
  "matcher": "edit_file|write_file",
  "command": "cargo fmt --quiet 2>&1 | tail -n 20"
}]}}
```

```json Append test results after edits
{"hooks": {"PostToolUse": [{
  "matcher": "edit_file|write_file",
  "command": "cargo test --quiet 2>&1 | tail -n 15",
  "timeout_secs": 300
}]}}
```

```json Keep going until tests pass
{"hooks": {"Stop": [{
  "command": "out=$(cargo test --quiet 2>&1) && exit 0; printf 'Tests fail:\\n%s\\n' \"$(printf '%s' \"$out\" | tail -n 40)\" >&2; exit 2",
  "timeout_secs": 300
}]}}
```

## Base prompt and environment

Every milim-native tool-agent run, whether it starts from desktop, mobile, a schedule, or the `/agents/run` API, sends a stable prefix, then the conversation, with one per-turn context message right before the latest user message. Account runtimes (Codex, Claude, OpenCode, Pi) keep their own harness prompts, and plain chat or a run whose policy leaves no tools gets no base prompt or environment.

| Part | Contents |
|---|---|
| Base prompt | First. Identifies milim's coding agent and covers working style (answer questions without editing files and make changes when asked, understand before changing, minimal consistent edits, keep working until the request is done instead of ending with next steps, verify with the project's tests or build, report outcomes honestly), tool use, safety (no destructive commands without clear intent, respect approvals, never exfiltrate secrets, and, when `shell` exists, never commit, push, amend, or rewrite Git history unless asked), and output (brief, `path:line` references). The tool section is built from the run's final registry and mentions only tools and parameters that exist, such as `glob`/`grep`, `read_file` ranges, `edit_file` versus `write_file`, `apply_patch` for multi-file changes, `notebook_edit`, `code_navigation`, parallel read-only calls, `shell` timeouts, persistent directory and environment, and background processes, `todo_write`, `web_search`/`http_fetch`, `delegate_workers` (and `wait: false` with `wait_workers`), `load_skill`, and `ask_user` (only for a genuine, costly ambiguity; the working-style rule to ask one short question then mentions it). When tools are deferred it names them, in name order and without their schemas, and says to look them up with `tool_search` and run them with `call_tool`. With `read_file` it adds that earlier turns are replayed with their tool calls and output, so a file needs re-reading only when its output was elided or condensed or it may have changed since. In Plan mode it adds the read-only planning rules, which end with a call to `exit_plan_mode` when that tool is available and with a plain-text plan otherwise. It states that the instructions that follow it take precedence. |
| `# Instructions` | One block with every instruction source, ordered from broadest to most specific so the later one wins on conflict: Milim custom instructions, user files (`AGENTS.override.md` or `AGENTS.md` in `$CODEX_HOME` or `~/.codex`, `~/.claude/CLAUDE.md`, and `~/.claude/rules`), the Agent's instructions, repository files from the repository root down to the working folder (`AGENTS.override.md` or `AGENTS.md`, `CLAUDE.md`, `.claude/CLAUDE.md`, `CLAUDE.local.md`, and `.claude/rules`), then thread instructions. |
| Caller system messages | System messages an API caller sent, in order. |
| Skill index | See [Skills](#skills). |
| Environment | A stable `<environment>` block: OS and architecture, shell dialect (`sh` or PowerShell), time zone, the absolute workspace root or "none", whether it is a Git repository, and the model id. |
| Per-turn context | "Context for this turn…": today's date, and in a Git repository the current branch, up to 20 `git status --porcelain` lines with the total count, and the five most recent commits; background processes an earlier turn of the chat left running, with their ids and commands; the chat's `todo_write` checklist while it has unfinished items; skills mentioned with `@` and relevant skills; preview-runtime and linked-chat context. Anthropic and Gemini receive it as `<system-reminder>` user text. Git commands run with a 3-second timeout and no optional locks. |

The prefix stays byte-identical from step to step and turn to turn (the date, at day granularity, and the Git state travel in the per-turn message), so provider prompt caching covers it. Each turn's context message is stored with its reply and replayed verbatim on later turns (see [Conversation history across turns](#conversation-history-across-turns)).

AGENTS files and Claude files (CLAUDE.md, rules, and their imports) each load within their own 32 KiB budget. A CLAUDE.md `@path` import resolves relative to the importing file, `@~/` from the home folder, or as an absolute path; imports follow at most four hops, skip cycles, and are ignored inside code spans and fenced blocks. Repository files may import only files inside the repository, and imported files load before the file that imports them.

Managed Workers on a milim model get the base prompt and environment too: the tool section follows the Worker's own read-only or worktree-scoped tools, and the environment and turn context describe the folder the Worker works in (its review worktree when it has one). The Worker's run context (with the parent's resolved instructions), Agent instructions, and Worker role sit between them.

## Deferred tools

Every tool a request lists costs prompt tokens on every step, and a long list makes tool choice worse. milim-native runs therefore defer tools that are large or rarely needed: they stay registered and callable, but the request lists `tool_search` and `call_tool` in their place, and the base prompt names them.

| Deferred | When |
|---|---|
| `schedule_*`, `mcp_server_*` | Always, in tool mode `all`. |
| `list_agents` | In tool mode `all`, unless delegation or Plan mode is available. |
| MCP server tools | When a run has more than 15 of them, or their names, descriptions, and schemas come to more than about 8,000 tokens (characters / 4). Below both, they are listed directly as before. |

`tool_search` takes keywords (matched as whole words against tool names, then descriptions, with plurals folded so `issues` finds `create_issue` and filler words such as "a" or "to" ignored; best first, up to `max_results`, default 5, at most 20) or `select:name1,name2` for exact names, and returns each tool's name, description, and full input schema. `call_tool` takes the tool's `name` and its `arguments` object. milim resolves the call before anything else, so schema validation, the approval card and its effect, Guarded and Plan mode filtering, [hooks](#hooks) and their matchers, MCP App views, and the transcript all see the real tool and its arguments; only the model's own message keeps `call_tool`. A deferred tool can also be called directly by name.

Because the deferred set does not depend on what a message says, the request's tool list and the base prompt stay the same for the whole thread, which keeps provider prompt caching effective. A read-only run defers only read-only tools, so `call_tool` cannot reach anything the run's policy withholds. Managed Workers inherit the deferral of the tools they are given. Account runtimes have no `call_tool` and list every milim tool directly.

## Conversation history across turns

A canonical turn builds its model input from the thread's SQLite timeline. Later steps of the same run are rebuilt from an exact in-memory copy of the request milim last sent, with the run ledger as the fallback; the ledger masks only credential spans (see [Privacy](privacy#what-is-enforced-server-side)).

When a milim-native tool run ends (completed, stopped, failed, or at a limit), milim records the run's own messages from its ledger as the model last saw them: everything after the user request in the run's last committed request (intermediate text, tool calls, model-visible tool results after truncation, image follow-ups, steering, and any in-run elision stubs or summary), then that step's response and tool results. Later turns replay those messages instead of a summary, so the model keeps what earlier turns read and ran. The replay is identical on every later turn, so a new turn's first request opens with the previous turn's last request byte for byte and the provider's prompt cache still matches. The loop's [context compaction](#agent-loop-behavior) keeps a long thread inside the window: older tool output from earlier turns is elided first, and older turns are summarized when that is not enough.

Compaction changes only what a run sends, never the timeline, so the transcript keeps every message. When a run compacts messages from before its request, milim records with the run's messages what that history became: the summary, the messages kept verbatim, and any elision stubs. The next turn starts from that record instead of the full history, so its first request still extends the previous turn's last request and nothing is summarized twice. The record is tied to the timeline rows it stands for (their ids, roles, and model-visible text). It is used only while those rows are unchanged and the run that wrote it still replays its own messages; otherwise the thread replays from the timeline as it is.

| History item | Replayed as |
|---|---|
| Tool-agent turn | Its recorded messages. Every tool call keeps a result; a call the run never answered (it stopped or hit its step limit first) gets `[no result: the turn ended before this tool call returned; it may not have run]`. A step cut off before its response keeps the text it had streamed. Steering the run never read follows its messages. |
| Other assistant turn | Its model-visible text, with step texts separated by a blank line, plus a compact `<work_log>` of the run's tool calls: tool, key arguments, outcome, and files changed (every file an `apply_patch` adds, updates, deletes, or moves to counts). The latest run's log gets about 3,500 characters and earlier runs about 1,000. This covers account-runtime and plain-chat turns, runs from before messages were recorded, runs recorded under Redact privacy, and every turn when the next request offers no tools (providers reject tool calls in a history sent without tools). |
| Stopped or failed run | Its reply (recorded messages, or partial text and work log) with a marker: `[interrupted: stopped by user]`, `[failed: <reason>]`, or `[interrupted: run limit reached]`. A run that produced nothing is answered by its marker, so every user message keeps a reply. |
| Per-turn context | Replayed verbatim before the same user message, which keeps the provider's cached prefix valid. |
| `/compact` checkpoint | Its summary replaces the messages it covers. |
| Compacted history | The history a tool-agent run recorded after compacting earlier turns replaces every message before that run's request, after any `/compact` note. Deleting or changing a message it covers, a newer `/compact` checkpoint that covers one, or deleting or regenerating that run's reply voids it: the remaining messages replay as they are, and nothing deleted comes back. A regenerated turn can compact again and record its own. A branch starts without it, since branched messages belong to no run. A request without tools does not use it. |
| Steering message | Sent with its image attachments. |

Recorded messages, and a recorded compacted history, follow the ledger's privacy rules. Their text is credential-scrubbed, so a credential an earlier turn saw replays as `[REDACTED_CREDENTIAL]`. Runs recorded under Redact replay as text and work log, since their stored placeholders would collide with the next request's own. Under Redact or Block, images in recorded turns are replaced by a short note, and under Block a recorded turn the gate would refuse falls back to its text and work log. When the thread switches to another model, recorded turns drop the provider continuation data and reasoning that only the original model can use, and tool call ids are rewritten to characters every adapter accepts.

Canonical assistant messages carry `promptContent` (the model-visible text when it differs from `content`), `workLog`, `interruption`, and `turnContext`; the recorded messages live in the run ledger as a `turn_messages` artifact, with a compacted history under its `history` field. When a thread switches to an account runtime, the synced milim turns include their work log.

## Skills

A skill is a folder with a `SKILL.md` (frontmatter `name` and `description`, then instructions) and optional resources such as scripts, references, and templates. milim imports user skills from `$CODEX_HOME/skills`, `~/.codex/skills`, `~/.agents/skills`, and `~/.claude/skills` into its skill store at startup. Each native run also discovers project skills from `<workspace>/.milim/skills/*/SKILL.md` and `<workspace>/.claude/skills/*/SKILL.md` for that run's workspace only; `.milim` wins over `.claude`. A project skill never replaces a user skill: when both have the same name, the user skill keeps it and the project skill is listed as `project:<name>`. The index marks every project skill `(from this repository)`, and loading one starts with a line saying it comes from the repository and that the user's request and approval settings take precedence.

Native runs use progressive disclosure instead of injecting skill bodies every turn:

- A compact index lists each available skill's name and one-line description. With 20 or fewer skills the index lists all of them in name order, so it stays stable across turns; with more it lists the 20 most relevant and points to `milim_skill_search` for the rest.
- `load_skill {name}` returns the full `SKILL.md` instructions plus the list of resource files in the skill folder. `load_skill {name, file}` reads one of those files. Paths must stay inside the skill folder, and files over 256 KiB or that are not UTF-8 text are refused. Both skill tools are read-only, run in parallel, and stay available in Plan mode.
- An explicit `@Skill Name` or `/Skill Name` mention injects that skill's full body up front, within a 12,000-character budget that keeps or omits whole skills.
- Skill scripts are never executed automatically; the model reads them with `load_skill` and runs them through the normal tools and approval policy.

Relevance ranking ignores stopwords and very common words, matches whole words with simple plural folding, scores name matches above description matches above body matches, and requires a minimum score, so a single incidental body match never selects a skill. `POST /skills/select` and `milim_skill_search` use the same ranking.

Approval is not just UI decoration. The server rebuilds the effective tool registry per run and removes tools that are not allowed by the current policy.

Approval controls execution, not a virtual patch queue. After an approved consequential call runs, the latest response's changed-files card inspects the resulting repository diff. Review failures retain **Retry** and **Open Git**, and **Undo** restores the pre-turn checkpoint.

The same policy is rechecked for calls made by an inline MCP App. Review approval is valid only for the exact displayed call; Guarded accepts only a tool whose MCP annotations declare it read-only on a server whose read-only hints are trusted; Open accepts eligible app-visible tools. An App can call only tools from its fixed originating server, so one server's view cannot use another server's private catalog.

## Agents, Workers, and Runs

The parent chat is canonical. Delegated work is stored as a Worker Run attached to one parent turn and never becomes a sidebar chat. A Run contains one to four independent tasks; each task creates a Worker. The model sees one `delegate_workers` operation, plus `wait_workers` to collect a Run it started without waiting, rather than lifecycle tools for spawning, listing, reading, and stopping children.

At run acceptance milim resolves a bound Agent exactly once and stores its complete immutable snapshot with the run. Worker proposals also freeze their assigned Agent snapshots before approval, so editing or deleting a profile cannot rewrite running work or an approved plan. Legacy nonterminal proposals without snapshots are stale and must be proposed again. If a thread's Agent is later deleted, history remains readable but new sends are blocked until the binding is cleared or replaced.

The read-only `list_agents` model tool returns Agent IDs, names, descriptions, avatars, and compact tool/skill capability summaries. It deliberately omits system prompts.

Each thread has a delegation policy:

| Policy | Behavior |
|---|---|
| `off` | Delegation is unavailable for that turn. |
| `ask` | The model may freeze an exact task plan. milim pauses for **Run workers** or **Continue solo** before executing it. This is the default for existing and new threads. |
| `auto` | Independent managed workers run in parallel and their results are joined before the parent answers. Read-only account-runtime turns may instead report native worker activity through the same Run contract. |

The Worker model control uses the searchable model catalog and defaults to the parent chat model.

Desktop shows compact Worker avatars plus planned/active/done counts in the thread's Context card. That summary opens the Workers inspector, which groups the canonical parent chat's history into Active and Done, focuses transcript-linked Runs, keeps Active Workers and the selected Worker stable while progress arrives, renders Worker transcripts and result fallbacks as Markdown, and keeps delegation/model settings, Ask approval, live results, stopping, retry, Run deletion, and diff review together. Worker elapsed times use the canonical UTC start timestamp. Failed or stopped Workers can retry with the same model or a model chosen from the existing catalog; each retry is a new Run that preserves the failed attempt and its approved access/context until that terminal Run is explicitly deleted. Deletion requires a second confirmation and removes the Run, Worker transcripts, and events; proposed or running Runs must be stopped first. The Worker Run stream is the sole owner of managed Worker progress. Before resuming the parent, desktop reloads the canonical terminal Run, verifies every returned Worker is terminal, and requires successful or partial Runs to include every planned Worker. Results enter model context exactly once through a hidden synthesis message, and a persisted pending marker lets an approved join finish after desktop reload. If no Worker succeeded, the parent acknowledges the failures and continues the original request with delegation disabled. Running Workers keep their parent thread visibly active in the sidebar. On narrow layouts Worker history stacks above the selected detail, grows only to its content up to half the inspector height, and scrolls beyond that cap. In Ask mode the parent turn stops at the frozen proposal and resumes only after the user chooses **Run workers** or **Continue solo**. On wide layouts Context can remain open beside the inspector; proposed or running Runs reveal Workers automatically.

Delegation is intended for independent work that benefits from parallelism, not short or sequential steps. Managed Workers receive the current request, selected goal and the parent's resolved instructions, workspace and branch, resolved Agent instructions and skills, supported attachments, their assigned task, and the task's `role` when one is given. They do not receive the full transcript. Each Worker has its own run state (checklist, shell working directory, background processes, and file-read records) and runs the user's [hooks](#hooks). The parent's request arrives inside a `<parent_context>` block marked as background, so a Worker carries out only its assigned task rather than the parent's whole goal, and read-only Workers are told to investigate and report instead of trying to change files.

Workers are limited to four per Run and sixteen process-wide. Each managed Worker on a milim model is bounded by its work: 60 model steps and 4,000,000 tokens (prompt plus output, across its steps) by default. A Worker that reaches either budget stops between steps and gets one more request, with its tools still listed, asking for a final report of what it found or changed and what remains; that reply is its report. If the reply is empty or calls a tool anyway, the report keeps the text it wrote so far and names the limit that stopped it. A Worker Run also has a wall-clock limit, 30 minutes by default, measured from when its Workers start: native Workers check it between steps, and a backstop timer stops anything still running two minutes later, including account-runtime Workers and work whose delegating call was cancelled. milim preserves available results and visible failures. Change the budget under **Settings > Model & agent defaults > Worker budget** (1 to 1,000 steps, 10,000 to 100,000,000 tokens, 1 to 1,440 minutes); it applies to Runs that start afterwards. A Worker's loop is told its model's context window, so it elides and summarizes older context as the chat's own turns do (see [Agent loop behavior](#agent-loop-behavior)); it keys the provider prompt cache by its own id and uses the generation settings and reasoning effort the chat has saved for the Worker's model. `/agents/run` resolves the context window the same way.

`delegate_workers` waits for the reports by default. With `wait: false` it returns the Run as soon as its Workers start, so the parent can keep working; `wait_workers` with that Run's `run_id` then waits up to `timeout_secs` (default 300, at most 600) and returns the reports, or the Run's current status if it is still running, and can be called again. It only reads Runs of the same chat. The model reads either result as plain Markdown: the Run's id and status, then each Worker's title, status, review worktree, stop note, and report. The reports share about 36 KiB, and only the longest give up their middle to fit; the transcript keeps the full structured result. A waiting `delegate_workers` call is allowed the Run's time limit plus the two-minute stop grace, two minutes of setup, and 30 seconds, instead of the default two-minute tool deadline, so its cleanup always runs; a non-waiting call gets the setup allowance and 30 seconds, `wait_workers` its timeout plus 30 seconds, and `linked_thread_wait` its requested wait plus 30 seconds. Waiting calls hold no tool-scheduler slots. Stopping the parent stops its active Run, and restart recovery marks unfinished Runs as errors so stale running states are never shown.

Managed Workers are read-only by default. In Open, their read tools inherit unrestricted host paths so audits can inspect sibling projects; the selected folder remains their working directory. An approved `ask` Run may request write-review access only when the parent uses Review with a grant or Open. Each writer runs against an isolated Git worktree and returns a reviewable diff that is never auto-applied. A non-Git workspace falls back to read-only.

The physical child-thread tables and `/threads/*` routes remain as compatibility storage. Desktop hydration turns legacy child sessions into singleton legacy Runs and hides them from normal navigation.

## Plan mode versus agent mode

| Mode | Use it when |
|---|---|
| Plain chat | You need drafting, comparison, or a short answer without saved behavior. |
| Named agent | The same identity, prompt, tool mode, or skill mode should be reusable across thread models. |
| Plan mode | You want read-only inspection before risky file or shell work. |
| Goal run | You want the thread to continue toward explicit success criteria across turns. |
| Schedule | The same prompt and saved file context should run on a clock without manually opening a thread. |

## Agent API

```bash Run an ad-hoc agent
curl http://127.0.0.1:7377/agents/run \
  -H "Content-Type: application/json" \
  -d '{
    "model": "gpt-4.1",
    "stream": true,
    "agent_max_iterations": 100,
    "tool_approval_policy": "guarded",
    "sandbox_enabled": true,
    "messages": [{"role": "user", "content": "Run tests and summarize failures."}]
  }'
```

```bash Create a schedule
curl http://127.0.0.1:7377/schedules \
  -H "Content-Type: application/json" \
  -d '{
    "name": "weekday check",
    "cron": "0 0 9 * * Mon-Fri",
    "model": "gpt-4.1",
    "prompt": "Summarize project status.",
    "agent_id": null,
    "attachments": [
      {
        "id": "notes",
        "name": "notes.md",
        "mime": "text/markdown",
        "size": 18,
        "content": "# Notes\nShip docs."
      }
    ]
  }'
```
