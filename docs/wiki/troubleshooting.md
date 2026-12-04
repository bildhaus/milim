---
id: troubleshooting
path: troubleshooting
label: Troubleshooting
title: Troubleshooting
summary: Fix missing models, setup errors, workspace tool refusal, sandbox failures, privacy blocks, MCP disconnects, computer use, and busy ports.
group: Reference
order: 120
updated: 2026-09-27
---

Start with the current base URL and selected model. Most local issues are either a missing provider, a workspace folder that was never selected, or an optional runtime that is not running yet.

Desktop diagnostics are local-only under `<MILIM_HOME>/logs` (normally `~/.milim/logs`). milim retains `desktop.log` and one 5 MiB previous log, never uploads them automatically, and exposes the folder from **Settings → About & updates → Diagnostics** and the recovery screen. The log records the desktop app's own events from info level up, warnings and errors from the embedded server and its libraries, and the message and location of a crash; credentials that appear in an error message are masked before the line is written.

## Diagnostic order

| Question | Next check |
|---|---|
| Can the server answer `/health`? | If no, fix process startup, port, firewall, or desktop embedded-server state first. |
| Does `/v1/models` list the expected model? | If no, fix provider discovery, local runtime startup, or model id before testing chat. |
| Is a workspace folder selected? | If no, file, shell, artifact-save, and workspace tools should refuse to run. |
| Is privacy mode blocking the request? | If yes, switch to `redact`, remove the detected value, or use a local runtime. |
| Is the optional runtime installed? | Media, sandbox, computer use, Codex, and Claude each have separate setup. |

## Common symptoms

| Symptom | Fix |
|---|---|
| Models list is empty | Start Ollama or LM Studio, add a provider, or set `MILIM_REMOTE_BASE_URL` for CLI/server use. |
| Provider returns 401 | The composer shows **Update key**. Replace the provider key or verify the account has access to the selected model; the raw provider response is under **Technical details**. |
| Provider is rate limited | **Retry** counts down the provider's `Retry-After` when it sent one. A `429 insufficient_quota` is classified as quota instead; check billing or switch models. |
| Run fails with "no longer fits this model's context window" | milim already compacted older context and retried once. Run `/compact`, start a fresh chat for the next task, or switch to a model with a larger context window. |
| Codex, Claude, OpenCode, or Pi CLI not found | Launches from the Dock, Finder, or a desktop entry now also read your login shell's `PATH` (so nvm and fnm installs are found). Otherwise install with the command shown on that runtime's Providers page, or use **Locate binary...** to choose the executable. |
| An approval no longer asks | A previous **Allow for this chat** rule matched. Remove it under Session controls > Tool approval, or clear all rules there. |
| A read-only shell command asks anyway | It uses `$` expansion, an absolute path outside the workspace, `~`, `..`, or `git -C`, or the chat has exported environment variables; see [`shell`](desktop). Approve it, or rewrite it with paths relative to the workspace. |
| Workspace tools are missing | Select a folder. Host filesystem, shell, and Git tools are removed until a workspace exists. |
| Guarded approval cannot run shell | Switch to Open approval or use the Docker sandbox when command execution is appropriate. |
| Sandbox run fails | Start Docker, check `MILIM_DOCKER_BIN`, and verify the daemon can run containers. |
| App preview will not Run | Open Preview → App, choose **Review commands**, confirm the folder, exact commands, and source fingerprint, then choose **Run**. Any artifact or project change invalidates the review. |
| App preview is active but unhealthy | The process is still running but the loopback readiness probe failed or the app has a compile error. Keep the URL, inspect the runtime logs, use **Prepare fix** to queue editable context, and wait for recovery or Stop. |
| Preview says disconnected or stale | Status polling failed. milim keeps the last-known runtime and URL instead of clearing the inspector; confirm the embedded server is reachable, then retry or reopen the inspector. |
| URL preview controls stay disabled | Wait for the native child webview's real page-load-ready event. Only public HTTPS and loopback HTTP URLs are accepted; creation, navigation, and load errors appear in the inspector. |
| Computer use is unavailable | Build with the `computer-use` feature and enable the `/computer` gate. |
| MCP tools disappeared | Open **Tools → MCP Servers** (or search the command palette for "MCP") and check each server's status. Imported servers stay disabled and secret-looking env values become required placeholders; fill them and use Test connection before enabling. A **Reconnecting** server withholds its tools until it comes back; **Sign-in required** means an HTTP server needs **Sign in**. Tools that a server marks read-only still need approval, and Guarded mode hides them, unless that server's read-only hints are trusted. |
| Privacy block error | The server detected a credential or PII before a remote send; the error names the kinds found. Use Redact, Off, or a local runtime. |
| Desktop port is busy | The embedded server falls back to a free loopback port and the UI asks Tauri for the actual API base URL. |
| milim shows "milim could not start" | Startup could not open the local database, bind its loopback servers, or initialize the chat runtime. The alert names the failure; details are in the diagnostics log. Fix the reported cause, then relaunch. |
| A database "was written by a newer version of milim" | An older milim was started on data that a newer one already upgraded (for example after rolling back an update). milim refuses to open it rather than risk damaging it; the message names the schema version found and the newest one this build supports. Install the newer version again, or restore a backup made with the older one. |
| Request rejected with "request Origin is not allowed for this listener" | A browser page on another site called the local server. Serve the page from `localhost`, or add its origin to `allowedOrigins` in the server config. |
| Desktop recovery screen appears | Open the local logs for the recorded failure. **New chat** or **Open a different chat** reloads the window on another chat without stopping running chats; **Restart milim** restarts the app and interrupts unfinished runs. Saved chats and settings remain on device. |

## Next reading path

| If you are | Read |
|---|---|
| New user | Quickstart, Models, then Desktop app. |
| Daily operator | Agents, Memory, Privacy, then Media/mobile. |
| Integrator | API, Config, and Overview source links. |
| Release work | Release and verification, then Troubleshooting. |
