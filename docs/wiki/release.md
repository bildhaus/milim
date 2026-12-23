---
id: release
path: release
label: Release
title: Release and verification
summary: Release artifacts, updater behavior, verification commands, and site build checks.
group: Reference
order: 110
updated: 2026-10-03
---

Release work should verify the Rust workspace, desktop app, site docs, and platform artifacts without reintroducing Linux packaging as a release target.

## Release artifacts

| Platform | Artifact |
|---|---|
| Windows | `milim-windows-x64-portable.exe` from the latest GitHub release. |
| macOS | `milim-macos-universal.dmg` and `milim.app.zip` from the latest GitHub release. |
| Linux | Not packaged as a release artifact. The Rust server and Tauri app remain source-buildable. |
| iOS | Protected manual store-delivery job archives a signed IPA and uploads it to TestFlight. |
| Android | Protected manual store-delivery job produces a signed AAB and uploads it to Play internal testing. |

Pull requests and pushes to `main` run full desktop verification in CI: the Rust matrix owns workspace and Tauri native checks, Ubuntu verifies the generated control contract, the frontend job runs the frontend-only suite, and Windows launches the real WebView2 app to verify that the custom title-bar Close control hides the window without exiting the process. Release tags do not repeat that coverage: the Release workflow records a canonical Windows runtime benchmark alongside production packaging, Tauri builds the frontend before compiling each platform artifact, and each packaged binary and manifest is verified. Desktop workflows use Node 22.23.4 and the pinned pnpm 9.15.9 toolchain; artifact transfer actions run on their maintained Node 24 releases. Every check that runtime conformance aggregates already runs in these pull-request jobs; the aggregate `verify:runtime-conformance` script, which writes a single JSON report, remains a manual release check. macOS release artifacts require the Apple signing secrets and intentionally enable Tauri's macOS private API for transparent preview activity overlay windows. The workflow publishes `manifest.json` plus an aggregate `SHA256SUMS.txt` from the current release run. Updater assets are verified with SHA-256 sidecars and the aggregate checksum file. A rerun may repair an unpublished draft, but every edit and asset upload rechecks draft status; published releases are immutable and require a new version.

CI also checks the Rust workspace on the `rust-version` declared in the root `Cargo.toml` (currently 1.89; the locked dependency graph needs it) and runs `cargo audit` against both the root and `apps/desktop/src-tauri` lockfiles. The same job runs `pnpm audit` against the desktop, mobile, and site lockfiles and fails on high or critical advisories. `apps/mobile/package.json` ignores two `domutils` advisories by id: the package is reached only through `react-native-svg/css`, which the app does not import, and `css-select` does not run on the patched major version. Remove the exception if that entry point is ever used or `react-native-svg` updates `css-select`. Vulnerability advisories fail the audit job; unmaintained and unsound advisories are reported as warnings. The same audit also runs weekly on the default branch (`.github/workflows/dependency-audit.yml`) and keeps one tracking issue open while it fails. A newer push to a pull request cancels that pull request's superseded CI run, and the mobile build jobs run only when mobile, contract, or version files change. The Tauri app keeps its own Cargo workspace and lockfile, so the same job runs `node apps/desktop/scripts/verify-lockfile-drift.mjs`, which fails when a crate used by the shared `milim-*` crates resolves to different versions in the two lockfiles; resolve drift by running the same `cargo update -p <crate>` in both. The Desktop integration workflow (`.github/workflows/nightly.yml`) runs on pushes to `main` and manual dispatch; there is no daily schedule. It runs the full Windows WebView2 E2E suite, the worker preview E2E even if the first suite fails, and `perf:suite`, and it uploads the perf evidence. Hosted runners report timing-budget misses without failing on them; benchmark correctness failures still fail the job. Use `perf:suite:enforce` only on a pinned benchmark machine. The workflow also builds the macOS desktop app in debug, launches the real binary with an isolated `MILIM_HOME`, and runs the control-API smoke against it. `node evals/smoke.mjs` runs that smoke (`thread.create` with `mock-echo`, `turn.send`, run inspection, timeline, and run events) against any host, given `MILIM_CONTROL_URL` and a `MILIM_DEVICE_KEY` or desktop `MILIM_API_TOKEN`.

WKWebView has no WebDriver, and the desktop API token is random per launch and handed only to the webview, so debug builds carry an end-to-end hook: launched with `MILIM_E2E_CONTROL_FILE=<path>`, the app writes `{"api_url": ..., "token": ...}` to that path once its listeners are bound, readable only by the current user (mode 0600, written beside the path and renamed into place), and deletes it when it quits. The hook is compiled only with `debug_assertions`, so release builds ignore the variable, and the token is never logged. A killed process leaves the file behind; the next launch replaces it. Point `evals/smoke.mjs` at the same variable instead of `MILIM_CONTROL_URL`: it waits for the file, then uses the desktop token, which the main listener accepts on every `/control/v1` route (paired-device keys are only needed on the mobile/control listener).

```sh
export MILIM_E2E_CONTROL_FILE="$(mktemp -d)/control.json"
apps/desktop/src-tauri/target/tauri-verify/debug/milim-desktop &
node evals/smoke.mjs
```

`pnpm -C apps/desktop test` discovers every `apps/desktop/tests/*.test.{ts,tsx,mjs}` file, compiles the TypeScript tests in one pass, and runs each file in its own process. Name filters narrow the run, for example `pnpm -C apps/desktop test google-workspace`. A file fails on a non-zero exit, a failed `node:test` case, or the per-file timeout (`MILIM_TEST_TIMEOUT_MS`, default 180 seconds). `verify:frontend` builds the app, runs `verify:bundle-size`, which fails when the JavaScript or CSS that `dist/index.html` loads at startup exceeds its budget in `apps/desktop/scripts/verify-bundle-size.mjs`, then runs the discovered tests and the release-notes and workflow checks. The Windows-only WebView2 E2E and perf harnesses exit 0 on other platforms but print a `SKIPPED:` line, so a local run there does not count as a pass.

Manual desktop release dispatch checks out the selected `refs/tags/<release_tag>` before comparing the tag with that checkout's package version. An unpublished draft can therefore be repaired even when the default branch has advanced to a newer version. The explicit tag ref prevents a same-named branch from being used; version checks and the refusal to modify published releases still apply.

## Updater behavior

The desktop app checks GitHub Releases for the latest platform artifact on startup unless it checked within the last 120 minutes, then keeps the existing 12-hour background check cadence. Automatic checks download updates by default, verify their SHA-256 checksum, and stage them in the local update directory; users can disable automatic downloads in Settings. A staged update appears in the top bar as a Restart to update action, and one click flushes pending user state before handing it to the existing Windows portable EXE or macOS app replacement flow without another confirmation. Quit allows up to two seconds for pending state to flush, then quit and restart signal both embedded servers and allow up to three seconds to stop active workers and previews; milim-owned MCP, agent-runtime, host-shell, sandbox, and preview process trees are contained so process exit closes any remaining descendants. A failed update flush aborts installation and leaves the staged update ready to retry. Updates that have not finished downloading retain the confirmation step. The top-bar dialog and Settings update panel show byte-based download progress, falling back to an indeterminate bar when the server does not provide a total size. Installation and restart never occur without an explicit user action. Update packages and checksum files are only downloaded from `bildhaus/milim` release URLs on `github.com` or `api.github.com`. On macOS, the staged app must pass `codesign --verify --deep --strict` and carry the same Team ID as the running app before it replaces the installed copy; unsigned or ad-hoc signed development builds skip that check. Windows portable builds are not Authenticode-signed, so their integrity rests on the release SHA-256 checksum.

Each release entry in `apps/desktop/src/update/releases.json` supplies the Markdown body created for its GitHub Release and may contain up to three bundled in-app update cards. Cards can keep contributor attribution separate from checked feature details with an optional `credit` line. A summary-only maintenance release uses an empty card array and shows no in-app deck. Desktop verification rejects larger decks; published versions `0.2.2` and `0.2.3` predate this limit and remain unchanged as the only exceptions. Verification also fails when `VERSION` has no matching, valid entry. After onboarding is complete, a non-empty deck appears on the first startup of that exact installed version and records dismissal in machine-local storage; Developer → Release UI can replay it without changing that state. The deck uses the installed version already loaded by the updater and does not fetch release notes at startup.

## Checks

```powershell Run release checks
cargo test
cargo clippy --workspace --all-targets
pnpm -C apps/desktop verify
pnpm -C apps/desktop verify:runtime-conformance
pnpm -C apps/desktop verify:tauri-webview
pnpm -C apps/desktop perf:canonical
pnpm -C apps/mobile verify
pnpm -C apps/site build
```

Pull requests separately verify the mobile protocol fixtures/reducer and build an Android debug APK plus an unsigned iOS simulator app. Simulator success does not replace installation on a real phone.

## Mobile store delivery

`.github/workflows/mobile-store.yml` is manual-only and uses the protected `mobile-store-ios` and `mobile-store-android` GitHub environments. Dispatchers select `both`, `ios`, or `android` and provide an existing immutable release tag. The workflow checks out that tag, aligns the mobile marketing version with `VERSION`, and derives a retry-safe numeric store build identity from the GitHub run number and attempt. Callers do not maintain separate counters.

The canonical iOS bundle identifier and Android application ID are both `com.omershatz.milim`. The iOS environment contains `IOS_DISTRIBUTION_CERTIFICATE_P12_BASE64`, `IOS_DISTRIBUTION_CERTIFICATE_PASSWORD`, `IOS_APPSTORE_PROFILE_BASE64`, `IOS_TEAM_ID`, `APP_STORE_CONNECT_KEY_ID`, `APP_STORE_CONNECT_ISSUER_ID`, and `APP_STORE_CONNECT_PRIVATE_KEY`. The Android environment contains `ANDROID_UPLOAD_KEYSTORE_BASE64`, `ANDROID_UPLOAD_STORE_PASSWORD`, `ANDROID_UPLOAD_KEY_ALIAS`, `ANDROID_UPLOAD_KEY_PASSWORD`, and `GOOGLE_PLAY_SERVICE_ACCOUNT_JSON`. The jobs fail before building when required credentials are absent or malformed; secret values are never written to source control or retained beyond the ephemeral runner.

Before upload, the iOS job validates the provisioning profile's team and application identifier, verifies the exported IPA metadata and Apple Distribution signature, and retains the IPA and dSYMs as evidence. The Android job verifies its upload keystore and signed AAB, then retains the AAB, mapping files, and native symbols before uploading to the Play internal track. Production promotion is not automated and should happen only after these exact TestFlight and internal-track builds are installed on real devices and the desktop/mobile compatibility evidence is attached.

Store declarations describe the actual v1 boundary: no milim account, tracking, managed relay, hosted transcript synchronization, or push gateway. The phone communicates directly with user-paired computers.

## Runtime evidence

`v*` tags and manual Release runs produce a Windows-only `runtime-evidence-windows` artifact. Successful runs contain `canonical-thread.json` and benchmark screenshots from deterministic, mock-backed scenarios; a benchmark failure adds `failure.json` and `failure.png`.

Runtime conformance is a manual aggregate, run locally through `pnpm -C apps/desktop verify:runtime-conformance`; release runs do not repeat it. Its individual checks already run in pull-request CI (the Rust matrix, the generated-contract step, and the frontend job), but the aggregate script and its `runtime-conformance.json` report are not part of PR verification. It checks the generated `/control/v1` contract, v5 migration, ledger atomicity and privacy, durable inbox lifecycle, tool execution bounds, runtime adapters, and the quiet desktop run-details rendering. These checks require no credentials, make no paid or live completion calls, do not change authentication state, and do not establish live third-party compatibility.

Two integration tests provide explicit, self-skipping live proof. Set `MILIM_REAL_HARNESS_SMOKE=1` with `MILIM_REAL_HARNESS_BASE_URL`, `MILIM_REAL_HARNESS_API_KEY`, and `MILIM_REAL_HARNESS_MODEL`; optionally set `MILIM_REAL_HARNESS_KIND` to `anthropic` or `gemini` instead of the default `openai_compatible`. The test submits a real turn through `/control/v1`, waits through the authenticated inspection route, and verifies request/response ledger events without exposing the key. Set `MILIM_REAL_ACCOUNT_RUNTIME_SMOKE=1` plus one or more of `MILIM_REAL_CODEX_SMOKE_MODEL`, `MILIM_REAL_CLAUDE_SMOKE_MODEL`, `MILIM_REAL_OPENCODE_SMOKE_MODEL`, and `MILIM_REAL_PI_SMOKE_MODEL` to exercise installed, already-authenticated account CLIs and verify their `harness_boundary` journals. These tests return immediately unless their opt-in flag is set; enabled runs may incur provider usage.

The canonical benchmark builds and launches a Windows Tauri/WebView2 binary. Its timing measurements are advisory and have no pass/fail budgets; functional assertions, invalid layout, console errors, and missing evidence still fail the job.

`apps/desktop/tests/tauri-upgrade-smoke.mjs` exercises the actual Windows portable updater with isolated installation, data, and WebView profiles. Set `MILIM_UPGRADE_PREVIOUS_BINARY` to a downloaded public portable with its `.sha256` sidecar and `MILIM_UPGRADE_CANDIDATE_BINARY` to the staged candidate; set `MILIM_UPGRADE_FROM_VERSION` and `MILIM_UPGRADE_TO_VERSION` to their versions. The test checks native replacement/restart, complete history/settings/draft/attachment preservation, new-backup restoration, and compatibility with the previous version's backup. The candidate is staged locally, so this test does not establish public release discovery or download behavior.

## Agent evals, replay, and harness metrics

`evals/` holds an agent-quality suite that drives a running desktop app through `/control/v1`. Pair a device under Settings > Mobile, then run `node evals/run.mjs` with `MILIM_CONTROL_URL`, `MILIM_DEVICE_KEY`, and `MILIM_EVAL_MODEL` (optionally `MILIM_EVAL_TASKS`). Each task copies a small fixture repo to a temporary Git workspace, creates a thread bound to it with Open approval (Review for a task with an approval policy, whose deny rules the runner applies), sends the prompt or turns, waits for each run, runs the task's deterministic `check.mjs` with the run's trajectory (turn answers, per-turn workspace snapshots, tool calls, approval decisions), and reads steps, tool calls, tool errors, tokens, cost, wall time, and trajectory waste metrics from the run ledger and timeline. Results land in `evals/results/<timestamp>.json` (ignored by Git) with a Markdown summary on stdout; `node evals/compare.mjs a.json b.json` diffs pass/fail per task and aggregate metrics. The manual `Evals` workflow documents the self-hosted runner it needs and never runs on pull requests. The `Eval regression gate` workflow, also manual, runs a task subset three times and fails on a significant drop against the committed baseline in `evals/baselines/` for its model; when the provider secret, the model variable, or the baseline is missing it does not run: the workflow raises a "DID NOT RUN" warning and shows the gate job as skipped, so a green check there is not an eval pass. See `evals/README.md` for task authoring and limits.

`POST /control/v1/runs/{run_id}/replay` rebuilds the exact provider request a run recorded for one model step and re-sends it, optionally to another provider or local model, without executing tools. It returns the recorded and new responses side by side with a tool-call and text-similarity diff; `dry_run` returns only the reconstructed request. `milim replay <run-id> [--step N] [--model M] [--dry-run]` calls it. Account-runtime runs record a harness boundary instead of a provider request and cannot be replayed.

`GET /usage/harness` aggregates the run ledger into the Usage dashboard's Harness health section: runs by status, model step latency and time to first token, per-tool error rates, approval waits, steps and cost per run, and retries. `crates/milim-memory/tests/retrieval_benchmark.rs` runs the production memory benchmark over a labelled fixture in keyword-only and pseudo-embedding modes and fails `cargo test` when recall@5 or MRR drop below their floors.

## Docs site

The public docs site imports markdown from `docs/wiki/*.md` using Vite raw imports. The per-section search index is generated from headings and body text, so new sections become searchable without adding keywords in TypeScript. After Vite builds, the site emits route-specific title, description, canonical, Open Graph, and Twitter metadata plus a small Cloudflare Pages Worker that serves the correct static HTML for `docs.milim.ai` while keeping the landing page on `milim.ai`. Matching pull requests run the `Build` job; matching `main` pushes run `Deploy`, which builds once before publishing to Cloudflare Pages. A failed Wrangler publish retries up to five total attempts at one-minute intervals before the deployment fails. Changes to `VERSION` use that production deployment path so release-facing version surfaces stay current.

Use `docs/account-runtimes.md` as the style template for new long-form reference docs: short intro, route table, then behavior notes.
