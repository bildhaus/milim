#![recursion_limit = "256"]

//! `milim-server` — the axum HTTP server exposing the public API contract.
//!
//! Mirrors milim's OpenAI/Ollama-compatible surface so existing clients work
//! unchanged: streamed and non-streamed chat completions, model listing, and
//! embeddings, with bearer auth + loopback trust, CORS, and a body-size cap.

mod account_profiles;
mod account_runtime_common;
mod account_runtime_events;
mod account_runtime_update;
mod agent_prompt;
mod approval_allowances;
mod auth;
mod blocking;
mod child_process;
mod claude_bridge;
#[cfg(not(windows))]
mod cli_path;
mod codex_bridge;
pub mod companion;
pub mod control;
mod custom_commands;
mod error;
pub mod google_workspace;
pub mod host_guard;
mod keyed_lock;
pub mod mcp_bridge;
pub mod media_library;
mod opencode_bridge;
mod pi_bridge;
pub mod preview_runtime;
pub mod privacy;
pub mod providers;
mod routes;
mod runtime_binaries;
mod sse;
mod state;
pub mod threads;
mod translate;
mod user_hooks;
mod workspace_context;

use std::future::Future;
use std::net::SocketAddr;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::routing::{delete, get, patch, post, put};
use axum::Router;

use milim_control_contract::{
    ControlCommandKindV1, ControlCommandStatusV1, ControlCommandV1, ThreadOriginV1,
    CONTROL_MAX_ATTACHMENT_BYTES,
};
use milim_core::{Error, Result};
use tower_http::cors::{Any, CorsLayer};
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::trace::TraceLayer;

pub use host_guard::HostPolicy;
pub use state::AppState;

/// The `PATH` used to locate helper CLIs such as `rg` from a GUI launch: the
/// inherited entries, then the login shell's, then common install directories.
#[cfg(not(windows))]
pub fn cli_search_path() -> std::ffi::OsString {
    cli_path::search_path()
}

/// Assemble the application router with all routes and middleware. The
/// accepted `Host` names follow `expose_to_network`; listeners served through
/// [`serve_listener`] derive them from the bound address instead.
pub fn build_router(state: AppState) -> Router {
    let policy = if state.config.expose_to_network {
        HostPolicy::Network
    } else {
        HostPolicy::Loopback
    };
    build_router_with_host_policy(state, policy)
}

/// Assemble the application router, accepting only `Host` names allowed by
/// `host_policy` (DNS-rebinding protection).
pub fn build_router_with_host_policy(state: AppState, host_policy: HostPolicy) -> Router {
    host_policy.warm();
    #[cfg(not(windows))]
    cli_path::warm_login_shell_path();
    let body_limit = state.config.max_request_body_bytes;
    let cors = build_cors(&state.config.allowed_origins);
    let host_policy = host_guard::HostGuard::new(host_policy, &state.config.allowed_origins);

    Router::new()
        .route("/health", get(routes::health))
        // Native mobile pairing, credentials, and control-v1 administration.
        .route("/mobile", get(routes::mobile_companion_probe))
        .route("/mobile/", get(routes::mobile_companion_probe))
        .route("/mobile/status", get(routes::mobile_companion_status))
        .route("/mobile/enabled", post(routes::mobile_companion_enabled))
        .route("/mobile/pairing", post(routes::mobile_companion_pairing))
        .route("/mobile/pair", post(routes::mobile_companion_pair))
        .route("/mobile/hello", post(routes::mobile_companion_hello))
        .route(
            "/mobile/pair-requests",
            post(routes::mobile_companion_pairing_request_create),
        )
        .route(
            "/mobile/pair-requests/{id}",
            get(routes::mobile_companion_pairing_request_status)
                .delete(routes::mobile_companion_pairing_request_cancel),
        )
        .route(
            "/mobile/pair-requests/{id}/claim",
            post(routes::mobile_companion_pairing_request_claim),
        )
        .route(
            "/mobile/pair-requests/{id}/decision",
            post(routes::mobile_companion_pairing_request_decision),
        )
        .route(
            "/mobile/device/status",
            get(routes::mobile_companion_device_status),
        )
        .route(
            "/mobile/device",
            delete(routes::mobile_companion_device_revoke_self),
        )
        .route(
            "/mobile/devices/{id}",
            delete(routes::mobile_companion_device_revoke),
        )
        // Canonical desktop/native-mobile control contract. This namespace is
        // intentionally distinct from legacy Worker `/threads/*` routes.
        .route("/control/v1/bootstrap", get(routes::control_bootstrap))
        .route(
            "/control/v1/appearance/background",
            get(routes::control_appearance_background),
        )
        .route(
            "/control/v1/threads/{id}/timeline",
            get(routes::control_timeline),
        )
        .route(
            "/control/v1/threads/{id}/effective-run",
            post(routes::control_effective_run_preview),
        )
        .route(
            "/control/v1/threads/{id}/approval-allowances",
            get(routes::control_approval_allowances)
                .delete(routes::control_approval_allowances_revoke),
        )
        .route(
            "/control/v1/attachments/{id}",
            put(routes::control_attachment_upload).layer(RequestBodyLimitLayer::new(
                CONTROL_MAX_ATTACHMENT_BYTES as usize,
            )),
        )
        .route(
            "/control/v1/runs/{run_id}",
            get(routes::control_run_inspection),
        )
        .route(
            "/control/v1/runs/{run_id}/events",
            get(routes::control_run_events),
        )
        .route(
            "/control/v1/runs/{run_id}/replay",
            post(routes::control_run_replay),
        )
        .route("/control/v1/commands", post(routes::control_command))
        .route(
            "/control/v1/socket-ticket",
            post(routes::control_socket_ticket),
        )
        .route("/control/v1/ws", get(routes::control_socket))
        // Model listing (OpenAI + Ollama)
        .route("/v1/models", get(routes::openai_models))
        .route("/models", get(routes::openai_models))
        // Provider registry (OpenAI-compatible remotes)
        .route(
            "/providers",
            get(routes::providers_list).post(routes::provider_upsert),
        )
        .route("/providers/discover", get(routes::providers_discover))
        .route(
            "/providers/{id}/models/verify",
            post(routes::provider_model_verify),
        )
        .route("/providers/{id}", delete(routes::provider_delete))
        // Desktop-selected Google Drive, Docs, Sheets, and Slides.
        .route(
            "/google-workspace/status",
            get(google_workspace::status_route),
        )
        .route(
            "/google-workspace/picker",
            post(google_workspace::picker_start_route),
        )
        .route(
            "/google-workspace/picker/{id}",
            get(google_workspace::picker_status_route),
        )
        .route(
            "/google-workspace/files",
            get(google_workspace::file_list_route),
        )
        .route(
            "/google-workspace/files/{id}",
            delete(google_workspace::file_remove_route),
        )
        .route(
            "/google-workspace/disconnect",
            post(google_workspace::disconnect_route),
        )
        .route(
            "/google-workspace/preview/{id}",
            get(google_workspace::preview_route),
        )
        .route(
            "/google-workspace/content/{id}",
            get(google_workspace::content_route),
        )
        .route(
            "/google-workspace/sheets/{id}/edit",
            post(google_workspace::sheet_edit_route),
        )
        .route(
            "/google-workspace/docs/{id}/edit",
            post(google_workspace::doc_edit_route),
        )
        .route(
            "/google-workspace/slides/{id}/edit",
            post(google_workspace::slide_edit_route),
        )
        // Media generation through encrypted remote provider credentials
        .route("/media/models", get(routes::media_models))
        .route("/media/model-schema", get(routes::media_model_schema))
        .route("/media/status", get(routes::media_status))
        .route("/media/content", get(routes::media_content))
        .route("/media/generate", post(routes::media_generate))
        .route("/media/library", get(routes::media_library_list))
        .route(
            "/media/library/{id}/refresh",
            post(routes::media_library_refresh),
        )
        .route(
            "/media/library/{id}/content/{index}",
            get(routes::media_library_content),
        )
        .route("/media/library/{id}", delete(routes::media_library_delete))
        // Usage dashboard aggregates over canonical message metrics
        .route("/usage/summary", get(routes::usage_summary))
        .route("/usage/harness", get(routes::usage_harness))
        // Host working folder (drives the filesystem/shell tools)
        .route(
            "/workspace",
            get(routes::workspace_get).post(routes::workspace_set),
        )
        .route("/workspace/git", get(routes::workspace_git_status))
        .route("/workspace/context", get(routes::workspace_context))
        .route("/workspace/code-search", post(routes::code_search))
        .route(
            "/workspace/project-brief",
            get(routes::project_brief_get).post(routes::project_brief_set),
        )
        .route("/workspace/git/action", post(routes::workspace_git_action))
        // User and project slash commands (Markdown prompt templates)
        .route("/commands", get(routes::custom_commands_list))
        .route("/hooks", get(routes::hooks_status))
        .route("/hooks/trust", post(routes::hooks_trust))
        .route("/commands/expand", post(routes::custom_commands_expand))
        // Managed preview apps for no-folder chat artifacts.
        .route("/preview-apps/{thread_id}", get(routes::preview_app_get))
        .route(
            "/preview-apps/{thread_id}/stage",
            post(routes::preview_app_stage),
        )
        .route(
            "/preview-apps/{thread_id}/preflight",
            post(routes::preview_app_preflight),
        )
        .route(
            "/preview-apps/{thread_id}/start",
            post(routes::preview_app_start),
        )
        .route(
            "/preview-apps/{thread_id}/static",
            post(routes::preview_app_static),
        )
        .route(
            "/preview-apps/{thread_id}/stop",
            post(routes::preview_app_stop),
        )
        .route(
            "/preview-apps/{thread_id}/restart",
            post(routes::preview_app_restart),
        )
        .route(
            "/preview-apps/{thread_id}/logs",
            get(routes::preview_app_logs),
        )
        // Computer-use gate (screen capture + mouse/keyboard)
        .route(
            "/computer",
            get(routes::computer_get).post(routes::computer_set),
        )
        .route("/api/tags", get(routes::ollama_tags))
        // Chat completions
        .route("/v1/chat/completions", post(routes::openai_chat))
        .route("/chat/completions", post(routes::openai_chat))
        .route("/v1/completions", post(routes::openai_completions))
        .route("/completions", post(routes::openai_completions))
        .route("/v1/responses", post(routes::openai_responses))
        .route("/api/chat", post(routes::ollama_chat))
        .route("/api/generate", post(routes::ollama_generate))
        // Anthropic Messages
        .route("/anthropic/v1/messages", post(routes::anthropic_messages))
        .route("/anthropic/messages", post(routes::anthropic_messages))
        .route("/v1/messages", post(routes::anthropic_messages))
        // Codex app-server bridge (separate from OpenAI-compatible providers)
        .route("/codex/account", get(routes::codex_account))
        .route("/codex/login/device", post(routes::codex_login_device))
        .route(
            "/codex/login/chatgpt-device",
            post(routes::codex_login_chatgpt_device),
        )
        .route("/codex/login/api-key", post(routes::codex_login_api_key))
        .route("/codex/logout", post(routes::codex_logout))
        .route("/codex/rate-limits", get(routes::codex_rate_limits))
        .route("/codex/models", get(routes::codex_models))
        .route("/codex/threads", get(routes::codex_threads))
        .route("/codex/threads/{id}", get(routes::codex_thread_recover))
        .route("/codex/run", post(routes::codex_run))
        // Installed Claude CLI bridge (separate from Anthropic API-key providers)
        .route("/claude/status", get(routes::claude_status))
        .route("/claude/threads", get(routes::claude_threads))
        .route("/claude/threads/{id}", get(routes::claude_thread_import))
        .route("/claude/run", post(routes::claude_run))
        // User-installed OpenCode ACP runtime
        .route("/opencode/status", get(routes::opencode_status))
        .route("/opencode/models", get(routes::opencode_models))
        .route("/opencode/run", post(routes::opencode_run))
        // User-installed Pi JSONL RPC runtime
        .route("/pi/status", get(routes::pi_status))
        .route("/pi/models", get(routes::pi_models))
        .route("/pi/run", post(routes::pi_run))
        .route("/harnesses/{id}/run", post(routes::harness_run))
        .route(
            "/account-runtimes/updates",
            get(routes::account_runtime_updates),
        )
        .route(
            "/account-runtimes/{runtime}/update",
            post(routes::account_runtime_update),
        )
        .route(
            "/account-runtimes/binaries",
            get(routes::account_runtime_binaries),
        )
        .route(
            "/account-runtimes/{runtime}/binary",
            put(routes::account_runtime_binary_set),
        )
        // Multiple signed-in accounts per account runtime
        .route(
            "/account-runtimes/{runtime}/profiles",
            get(routes::account_profiles_list).post(routes::account_profiles_create),
        )
        .route(
            "/account-runtimes/{runtime}/profiles/{id}",
            patch(routes::account_profiles_update).delete(routes::account_profiles_delete),
        )
        .route(
            "/internal/claude-approvals/{run_id}/mcp",
            post(routes::claude_approval_mcp),
        )
        .route(
            "/internal/account-runtime-tools/{run_id}/mcp",
            post(routes::account_runtime_tool_mcp),
        )
        // MCP tools (server bridge: exposes our tools to MCP clients)
        .route("/mcp/tools", get(routes::mcp_tools))
        .route("/mcp/call", post(routes::mcp_call))
        .route(
            "/mcp/apps/resources/read",
            post(routes::mcp_app_resource_read),
        )
        .route("/mcp/apps/tools/call", post(routes::mcp_app_tool_call))
        .route("/mcp/apps/views/{id}", get(routes::mcp_app_view))
        // MCP client: external MCP servers whose tools we consume
        .route(
            "/mcp/servers",
            get(routes::mcp_servers_list).post(routes::mcp_server_upsert),
        )
        .route("/mcp/servers/test", post(routes::mcp_server_test_draft))
        .route(
            "/mcp/servers/{id}/test",
            post(routes::mcp_server_test_saved),
        )
        .route("/mcp/servers/{id}", delete(routes::mcp_server_delete))
        .route(
            "/mcp/servers/{id}/reconnect",
            post(routes::mcp_server_reconnect),
        )
        .route(
            "/mcp/servers/{id}/auth",
            post(routes::mcp_server_sign_in).delete(routes::mcp_server_sign_out),
        )
        // Agents (server-side tool-use loop + named agents)
        .route("/agents/run", post(routes::agents_run))
        .route(
            "/tool-approvals/{id}",
            get(routes::tool_approval_status).post(routes::tool_approval_resolve),
        )
        .route(
            "/agents",
            get(routes::agents_list).post(routes::agent_create),
        )
        .route(
            "/agents/{id}",
            get(routes::agent_get)
                .put(routes::agent_update)
                .delete(routes::agent_delete),
        )
        .route("/agents/{id}/run", post(routes::agent_run_by_id))
        .route(
            "/threads/{id}",
            get(routes::thread_get).delete(routes::thread_delete),
        )
        .route("/threads/{id}/children", get(routes::thread_children))
        .route("/threads/{id}/events", get(routes::thread_events))
        .route("/threads/{id}/stop", post(routes::thread_stop))
        .route(
            "/worker-runs",
            get(routes::worker_runs_list).post(routes::worker_run_create),
        )
        .route(
            "/worker-runs/{id}",
            get(routes::worker_run_get).delete(routes::worker_run_delete),
        )
        .route("/worker-runs/{id}/events", get(routes::worker_run_events))
        .route("/worker-runs/{id}/start", post(routes::worker_run_start))
        .route("/worker-runs/{id}/stop", post(routes::worker_run_stop))
        .route(
            "/worker-runs/{id}/tasks/{task_id}/retry",
            post(routes::worker_run_task_retry),
        )
        .route(
            "/worker-runs/{id}/workers/{worker_id}/stop",
            post(routes::worker_run_worker_stop),
        )
        .route(
            "/worker-runs/{id}/workers/{worker_id}/diff",
            get(routes::worker_run_worker_diff),
        )
        .route(
            "/worker-runs/{id}/workers/{worker_id}/apply",
            post(routes::worker_run_worker_apply),
        )
        // Memory / RAG
        .route("/memory/ingest", post(routes::memory_ingest))
        .route("/memory/search", post(routes::memory_search))
        .route("/memory/register", post(routes::memory_register))
        .route("/memory/graph/search", post(routes::memory_graph_search))
        .route("/memory/benchmark", post(routes::memory_benchmark))
        .route("/memory/scopes", get(routes::memory_scopes))
        .route("/memory/nodes", get(routes::memory_nodes))
        .route(
            "/memory/nodes/{id}",
            put(routes::memory_node_update).delete(routes::memory_node_delete),
        )
        .route(
            "/memory/nodes/{id}/archive",
            post(routes::memory_node_archive),
        )
        .route(
            "/memory/nodes/{id}/restore",
            post(routes::memory_node_restore),
        )
        .route(
            "/memory/nodes/{id}/review",
            post(routes::memory_node_review),
        )
        .route("/memory/embeddings", get(routes::memory_embeddings))
        .route(
            "/memory/embeddings/reindex",
            post(routes::memory_embeddings_reindex),
        )
        .route(
            "/memory/embeddings/cancel",
            post(routes::memory_embeddings_cancel),
        )
        .route(
            "/memory/embeddings/model",
            put(routes::memory_embedding_model_set),
        )
        // Privacy filter
        .route("/privacy/scan", post(routes::privacy_scan))
        .route(
            "/privacy/mode",
            get(routes::privacy_mode_get).post(routes::privacy_mode_set),
        )
        // Sandbox (isolated command execution)
        .route("/sandbox/run", post(routes::sandbox_run))
        // Skills
        .route(
            "/skills",
            get(routes::skills_list).post(routes::skill_create),
        )
        .route("/skills/select", post(routes::skills_select))
        .route(
            "/skills/{id}",
            get(routes::skill_get)
                .put(routes::skill_update)
                .delete(routes::skill_delete),
        )
        // Schedules (cron)
        .route(
            "/schedules",
            get(routes::schedules_list).post(routes::schedule_create),
        )
        .route(
            "/schedules/{id}",
            put(routes::schedule_update).delete(routes::schedule_delete),
        )
        // Embeddings
        .route("/v1/embeddings", post(routes::openai_embeddings))
        .route("/embeddings", post(routes::openai_embeddings))
        .route("/api/embed", post(routes::ollama_embeddings))
        .route("/api/embeddings", post(routes::ollama_embeddings))
        // Middleware (the last layer runs first)
        .layer(TraceLayer::new_for_http())
        .layer(cors)
        .layer(RequestBodyLimitLayer::new(body_limit))
        .layer(axum::middleware::from_fn_with_state(
            host_policy,
            host_guard::validate_host,
        ))
        .with_state(state)
}

/// Assemble the phone-facing companion router only. This is intentionally
/// narrower than the local API so it can be exposed through Tailscale Serve.
/// It always accepts LAN and Tailscale `Host` names ([`HostPolicy::Network`]).
pub fn build_mobile_companion_router(state: AppState) -> Router {
    let host_policy = HostPolicy::Network;
    host_policy.warm();
    let body_limit = state.config.max_request_body_bytes;
    let mut state = state;
    state.mobile_control_only = true;
    let host_policy = host_guard::HostGuard::new(host_policy, &[]);

    Router::new()
        .route("/mobile", get(routes::mobile_companion_probe))
        .route("/mobile/", get(routes::mobile_companion_probe))
        .route("/mobile/pair", post(routes::mobile_companion_pair))
        .route("/mobile/hello", post(routes::mobile_companion_hello))
        .route(
            "/mobile/pair-requests",
            post(routes::mobile_companion_pairing_request_create),
        )
        .route(
            "/mobile/pair-requests/{id}",
            get(routes::mobile_companion_pairing_request_status)
                .delete(routes::mobile_companion_pairing_request_cancel),
        )
        .route(
            "/mobile/pair-requests/{id}/claim",
            post(routes::mobile_companion_pairing_request_claim),
        )
        .route(
            "/mobile/device/status",
            get(routes::mobile_companion_device_status),
        )
        .route(
            "/mobile/device",
            delete(routes::mobile_companion_device_revoke_self),
        )
        .route("/control/v1/bootstrap", get(routes::control_bootstrap))
        .route(
            "/control/v1/appearance/background",
            get(routes::control_appearance_background),
        )
        .route(
            "/control/v1/threads/{id}/timeline",
            get(routes::control_timeline),
        )
        .route(
            "/control/v1/threads/{id}/effective-run",
            post(routes::control_effective_run_preview),
        )
        .route(
            "/control/v1/threads/{id}/approval-allowances",
            get(routes::control_approval_allowances)
                .delete(routes::control_approval_allowances_revoke),
        )
        .route(
            "/control/v1/attachments/{id}",
            put(routes::control_attachment_upload).layer(RequestBodyLimitLayer::new(
                CONTROL_MAX_ATTACHMENT_BYTES as usize,
            )),
        )
        .route(
            "/control/v1/runs/{run_id}",
            get(routes::control_run_inspection),
        )
        .route(
            "/control/v1/runs/{run_id}/events",
            get(routes::control_run_events),
        )
        .route(
            "/control/v1/runs/{run_id}/replay",
            post(routes::control_run_replay),
        )
        .route("/control/v1/commands", post(routes::control_command))
        .route(
            "/control/v1/socket-ticket",
            post(routes::control_socket_ticket),
        )
        .route("/control/v1/ws", get(routes::control_socket))
        .layer(TraceLayer::new_for_http())
        .layer(RequestBodyLimitLayer::new(body_limit))
        .layer(axum::middleware::from_fn_with_state(
            host_policy,
            host_guard::validate_host,
        ))
        .with_state(state)
}

/// Serve on a freshly-bound socket at `addr`.
pub async fn serve(state: AppState, addr: SocketAddr) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    serve_listener(state, listener).await
}

/// Serve on an already-bound listener (lets callers learn the port first).
pub async fn serve_listener(
    state: AppState,
    listener: tokio::net::TcpListener,
) -> std::io::Result<()> {
    serve_listener_with_graceful_shutdown(state, listener, shutdown_signal()).await
}

/// Serve on an already-bound listener with a caller-provided shutdown signal.
pub async fn serve_listener_with_graceful_shutdown<S>(
    state: AppState,
    listener: tokio::net::TcpListener,
    shutdown: S,
) -> std::io::Result<()>
where
    S: Future<Output = ()> + Send + 'static,
{
    let host_policy = HostPolicy::for_bound_address(listener.local_addr()?);
    let app = build_router_with_host_policy(state.clone(), host_policy);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(with_graceful_shutdown(state, shutdown))
    .await
}

/// Await a shutdown signal and stop active work before the server exits.
pub async fn with_graceful_shutdown<S>(state: AppState, shutdown: S)
where
    S: Future<Output = ()>,
{
    shutdown.await;
    if let Some(threads) = state.threads.as_ref() {
        if let Err(err) = threads.stop_running_children("stopped by server shutdown") {
            tracing::warn!("failed to stop child threads during shutdown: {err}");
        }
        if let Err(err) = threads
            .store()
            .update_non_terminal_worker_runs("stopped by server shutdown")
        {
            tracing::warn!("failed to stop worker runs during shutdown: {err}");
        }
    }
    if let Err(err) = state.preview_runtime.stop_all().await {
        tracing::warn!("failed to stop preview apps during shutdown: {err}");
    }
}

async fn shutdown_signal() {
    if let Err(err) = tokio::signal::ctrl_c().await {
        tracing::warn!("failed to install Ctrl-C shutdown handler: {err}");
        std::future::pending::<()>().await;
    }
}

/// Serve only the phone-facing companion surface on an already-bound listener.
pub async fn serve_mobile_companion_listener(
    state: AppState,
    listener: tokio::net::TcpListener,
) -> std::io::Result<()> {
    serve_mobile_companion_listener_with_graceful_shutdown(state, listener, std::future::pending())
        .await
}

/// Serve only the phone-facing companion surface with caller-controlled shutdown.
pub async fn serve_mobile_companion_listener_with_graceful_shutdown<S>(
    state: AppState,
    listener: tokio::net::TcpListener,
    shutdown: S,
) -> std::io::Result<()>
where
    S: Future<Output = ()> + Send + 'static,
{
    let app = build_mobile_companion_router(state);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await
}

/// Build a CORS layer. An empty allow-list grants no browser origin
/// cross-origin access; a non-empty list allows exactly those origins.
fn build_cors(origins: &[String]) -> CorsLayer {
    if origins.is_empty() {
        return CorsLayer::new();
    }
    let allow = origins
        .iter()
        .filter_map(|o| o.parse().ok())
        .collect::<Vec<axum::http::HeaderValue>>();
    CorsLayer::new()
        .allow_origin(allow)
        .allow_methods(Any)
        .allow_headers(Any)
}

/// Current unix time in whole seconds.
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Current time formatted as RFC-3339 (for Ollama `created_at`).
pub fn rfc3339_now() -> String {
    use time::format_description::well_known::Rfc3339;
    time::OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_string())
}

/// Generate a response id like `chatcmpl-<hex>`.
pub fn gen_id(prefix: &str) -> String {
    format!("{prefix}-{}", uuid::Uuid::new_v4().simple())
}

/// Skill context for one native agent run: a compact index of the run's skills
/// (loaded on demand with `load_skill`) plus the full bodies of skills the user
/// explicitly mentioned with `@name` or `/name`.
///
/// The index depends only on which skills are installed, so it can sit in the
/// cached prompt prefix. What depends on the request (the skills relevant to
/// it when too many are installed to list, and explicitly mentioned bodies)
/// goes with the turn instead.
#[derive(Default)]
pub(crate) struct AgentSkillContext {
    pub index: Option<String>,
    pub relevant: Option<String>,
    pub explicit: Option<String>,
}

pub(crate) fn agent_skill_context(
    state: &AppState,
    skill_mode: &str,
    enabled_skills: &[String],
    query: &str,
    workspace: Option<&std::path::Path>,
) -> AgentSkillContext {
    let Some(store) = state.skills.as_ref() else {
        return AgentSkillContext::default();
    };
    let mode = milim_agents::normalize_skill_mode(skill_mode, enabled_skills);
    let skills = match mode.as_str() {
        "custom" => store.run_skills(Some(enabled_skills), None),
        _ => store.run_skills(None, workspace),
    }
    .unwrap_or_default();
    let query = milim_skills::SkillQuery::new(query);
    let explicit: Vec<_> = skills
        .iter()
        .filter(|skill| query.mentions(skill))
        .cloned()
        .collect();
    // Skill mode "none" keeps explicit mentions but exposes no index or tools.
    let skills = if mode == "none" { Vec::new() } else { skills };
    let (index, relevant) = skill_index_blocks(&query, skills);
    AgentSkillContext {
        index,
        relevant,
        explicit: explicit_skill_block(&explicit),
    }
}

const MAX_INDEXED_SKILLS: usize = 20;
const SKILL_INDEX_INTRO: &str = "Installed skills are folders of task-specific instructions and resources. When the request matches a skill's description, call load_skill with its name before starting and follow what it returns. Skills are optional guidance; the user's request and repository instructions take precedence. A skill marked \"(from this repository)\" is a file in the current repository, not one the user installed.";

/// The stable skill index and, when too many skills are installed to list
/// them all, the per-request list of the most relevant ones. Listings are
/// ordered by name.
fn skill_index_blocks(
    query: &milim_skills::SkillQuery,
    skills: Vec<milim_skills::SkillDef>,
) -> (Option<String>, Option<String>) {
    let total = skills.len();
    if total == 0 {
        return (None, None);
    }
    if total <= MAX_INDEXED_SKILLS {
        let mut text = String::from(SKILL_INDEX_INTRO);
        push_skill_lines(&mut text, skills);
        return (Some(text), None);
    }
    let index = format!(
        "{SKILL_INDEX_INTRO}\n{total} skills are installed. The ones most relevant to each request are listed with it; use milim_skill_search to find others by task."
    );
    let mut relevant: Vec<_> = skills
        .into_iter()
        .map(|skill| (query.score(&skill), skill))
        .filter(|(_, skill)| query.is_relevant(skill))
        .collect();
    relevant.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    let relevant: Vec<_> = relevant
        .into_iter()
        .take(MAX_INDEXED_SKILLS)
        .map(|(_, skill)| skill)
        .collect();
    let relevant = (!relevant.is_empty()).then(|| {
        let mut text = String::from("Installed skills most relevant to this request:");
        push_skill_lines(&mut text, relevant);
        text
    });
    (Some(index), relevant)
}

fn push_skill_lines(text: &mut String, mut skills: Vec<milim_skills::SkillDef>) {
    const MAX_DESCRIPTION_CHARS: usize = 200;
    skills.sort_by_key(|skill| skill.name.to_lowercase());
    for skill in &skills {
        let description = skill
            .description
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let description = if description.chars().count() > MAX_DESCRIPTION_CHARS {
            format!(
                "{}...",
                description
                    .chars()
                    .take(MAX_DESCRIPTION_CHARS)
                    .collect::<String>()
                    .trim_end()
            )
        } else {
            description
        };
        text.push_str(&format!("\n- {}", milim_skills::listed_skill_name(skill)));
        if !description.is_empty() {
            text.push_str(&format!(": {description}"));
        }
    }
}

fn explicit_skill_block(skills: &[milim_skills::SkillDef]) -> Option<String> {
    const MAX_SKILL_CHARS: usize = 12_000;
    let mut blocks = Vec::new();
    for skill in skills {
        let block = format!(
            "## {}\nWhen to use: {}\nInstructions:\n{}",
            skill.name, skill.description, skill.instructions
        );
        if !blocks.is_empty()
            && blocks.iter().map(String::len).sum::<usize>() + (blocks.len() * 2) + block.len()
                > MAX_SKILL_CHARS
        {
            continue;
        }
        blocks.push(block);
    }
    let omitted = skills.len().saturating_sub(blocks.len());
    let mut body = blocks.join("\n\n");
    if omitted > 0 {
        body.push_str(&format!(
            "\n\n[{omitted} additional skill{} omitted by the prompt budget; load {} with load_skill]",
            if omitted == 1 { "" } else { "s" },
            if omitted == 1 { "it" } else { "them" }
        ));
    }
    if body.trim().is_empty() {
        return None;
    }
    Some(format!(
        "The user referenced these skills for this request. Follow their instructions where they apply.\n\n{body}"
    ))
}

/// Dispatch every schedule occurrence due at `now_unix` through the canonical
/// control ledger. The durable command receipts make retries idempotent.
///
/// An occurrence whose dispatch fails stays due and is retried on later
/// calls, at most [`milim_automation::MAX_DISPATCH_ATTEMPTS`] times. After
/// that it is skipped, so one failing occurrence cannot hold back the
/// schedule's later ones.
pub async fn fire_due(state: &AppState, now_unix: i64) -> Result<usize> {
    let Some(schedules) = state.schedules.clone() else {
        return Ok(0);
    };
    let due = schedules.due(now_unix)?;
    let limit = std::sync::Arc::new(tokio::sync::Semaphore::new(4));
    let mut jobs = tokio::task::JoinSet::new();
    for occurrence in due {
        let state = state.clone();
        let schedules = schedules.clone();
        let limit = limit.clone();
        jobs.spawn(async move {
            let _permit = limit.acquire_owned().await.ok();
            let schedule_id = occurrence.schedule.id.clone();
            let scheduled_for = occurrence.scheduled_for;
            match fire_schedule(state.clone(), occurrence).await {
                Ok(outcome) => {
                    schedules.mark_ran(&schedule_id, now_unix)?;
                    Ok::<ScheduleDispatchOutcome, Error>(outcome)
                }
                Err(error) => {
                    let attempts = schedules.record_failed_dispatch(&schedule_id, scheduled_for);
                    if attempts >= milim_automation::MAX_DISPATCH_ATTEMPTS {
                        skip_failed_occurrence(&state, &schedule_id, scheduled_for, &error);
                        schedules.mark_ran(&schedule_id, now_unix)?;
                    }
                    Err(error)
                }
            }
        });
    }

    let mut fired = 0;
    let mut first_error = None;
    while let Some(result) = jobs.join_next().await {
        match result {
            Ok(Ok(ScheduleDispatchOutcome::TurnAccepted)) => fired += 1,
            Ok(Ok(ScheduleDispatchOutcome::FailureRecorded)) => {}
            Ok(Err(error)) => {
                tracing::warn!("scheduled run dispatch failed: {error}");
                first_error.get_or_insert(error);
            }
            Err(error) => {
                tracing::warn!("scheduled run task failed: {error}");
                first_error.get_or_insert_with(|| Error::Other(error.to_string()));
            }
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(fired),
    }
}

/// Thread that holds one schedule occurrence's turn.
fn schedule_thread_id(schedule_id: &str, scheduled_for: i64) -> String {
    format!("schedule-{schedule_id}-{scheduled_for}")
}

/// Report an occurrence the scheduler is giving up on: always in the log,
/// and in the occurrence's own thread when that much of it was created.
fn skip_failed_occurrence(state: &AppState, schedule_id: &str, scheduled_for: i64, error: &Error) {
    tracing::error!(
        schedule_id,
        scheduled_for,
        "scheduled run was skipped after {} failed dispatch attempts: {error}",
        milim_automation::MAX_DISPATCH_ATTEMPTS
    );
    let Some(control) = state.control.as_ref() else {
        return;
    };
    let thread_id = schedule_thread_id(schedule_id, scheduled_for);
    if matches!(control.store().control_thread(&thread_id), Ok(Some(_))) {
        let _ = control.record_schedule_error(
            &thread_id,
            &format!("This scheduled run could not be started and was skipped: {error}"),
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScheduleDispatchOutcome {
    TurnAccepted,
    FailureRecorded,
}

async fn fire_schedule(
    state: AppState,
    occurrence: milim_automation::DueSchedule,
) -> Result<ScheduleDispatchOutcome> {
    let schedule = &occurrence.schedule;
    let control = state.control.clone().ok_or_else(|| {
        Error::Other("scheduled runs require the canonical control manager".to_string())
    })?;
    let model = if schedule.model.trim().is_empty() {
        schedule
            .agent_id
            .as_deref()
            .and_then(|id| state.agents.as_ref()?.get(id).ok().flatten())
            .map(|agent| agent.model)
            .unwrap_or_default()
    } else {
        schedule.model.trim().to_string()
    };
    let thread_id = schedule_thread_id(&schedule.id, occurrence.scheduled_for);
    // `thread.create` with a fixed thread id is idempotent, so each retry of
    // a failed dispatch may use its own command id. A failure recorded under
    // an earlier id (or an outcome left uncertain by a crash) then cannot be
    // replayed to every later attempt. The turn itself keeps one id per
    // occurrence, so it is never sent twice.
    let create_command_id = match occurrence.failed_attempts {
        0 => format!(
            "schedule:{}:{}:create",
            schedule.id, occurrence.scheduled_for
        ),
        attempt => format!(
            "schedule:{}:{}:create:retry-{attempt}",
            schedule.id, occurrence.scheduled_for
        ),
    };
    let origin = ThreadOriginV1::Schedule {
        schedule_id: schedule.id.clone(),
        schedule_name: schedule.name.clone(),
        occurrence_unix: occurrence.scheduled_for,
    };
    let created = control
        .command(
            state.clone(),
            Some("system:scheduler".to_string()),
            ControlCommandV1 {
                command_id: create_command_id,
                kind: ControlCommandKindV1::ThreadCreate,
                thread_id: None,
                expected_revision: None,
                payload: serde_json::json!({
                    "id": thread_id,
                    "title": format!("Schedule: {}", schedule.name),
                    "settings": {
                        "model": model,
                        "folder": schedule.workspace,
                        "activeAgentId": schedule.agent_id,
                        "toolApproval": "guarded",
                        "memory": false,
                        "delegationPolicy": "off",
                        "computerUse": false,
                        "sandbox": false,
                        "planMode": false,
                        "privacy": schedule.privacy
                    },
                    "origin": origin,
                }),
                confirmation_token: None,
            },
        )
        .await?;
    // Whatever the command reported, the occurrence can proceed once its
    // thread exists: an earlier attempt may have created it without managing
    // to record that.
    if created.status != ControlCommandStatusV1::Applied
        && control.store().control_thread(&thread_id)?.is_none()
    {
        return Err(Error::Other(created.message.unwrap_or_else(|| {
            "The scheduled run thread could not be created.".to_string()
        })));
    }

    if let Err(error) =
        milim_automation::message_with_attachments(&schedule.prompt, &schedule.attachments)
    {
        control.record_schedule_error(&thread_id, &error.to_string())?;
        return Ok(ScheduleDispatchOutcome::FailureRecorded);
    }
    let prompt = milim_automation::prompt_with_attachments(&schedule.prompt, &schedule.attachments);

    let attachments = schedule
        .attachments
        .iter()
        .map(|attachment| {
            serde_json::json!({
                "id": attachment.id,
                "name": attachment.name,
                "mime": attachment.mime,
                "size": attachment.size,
                "content": attachment.content,
                "data_url": attachment.data_url,
                "truncated": attachment.truncated,
            })
        })
        .collect::<Vec<_>>();
    let sent = control
        .command(
            state,
            Some("system:scheduler".to_string()),
            ControlCommandV1 {
                command_id: format!("schedule:{}:{}:send", schedule.id, occurrence.scheduled_for),
                kind: ControlCommandKindV1::TurnSend,
                thread_id: Some(thread_id.clone()),
                expected_revision: None,
                payload: serde_json::json!({
                    "text": prompt,
                    "display_text": schedule.prompt,
                    "attachments": attachments,
                    // Nobody is there to answer `ask_user` or approve a plan.
                    "unattended": true,
                }),
                confirmation_token: None,
            },
        )
        .await?;
    if sent.status == ControlCommandStatusV1::Failed {
        control.record_schedule_error(
            &thread_id,
            sent.message
                .as_deref()
                .unwrap_or("The scheduled turn could not be accepted."),
        )?;
        return Ok(ScheduleDispatchOutcome::FailureRecorded);
    }
    if sent.status != ControlCommandStatusV1::Accepted {
        control.record_schedule_error(
            &thread_id,
            sent.message
                .as_deref()
                .unwrap_or("The scheduled turn was not accepted."),
        )?;
        return Ok(ScheduleDispatchOutcome::FailureRecorded);
    }
    Ok(ScheduleDispatchOutcome::TurnAccepted)
}

/// Run the background scheduler loop (checks for due schedules every 30s).
pub async fn scheduler_loop(state: AppState) {
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(30));
    loop {
        ticker.tick().await;
        match fire_due(&state, now_unix() as i64).await {
            Ok(n) if n > 0 => tracing::info!("scheduler fired {n} run(s)"),
            Ok(_) => {}
            Err(e) => tracing::warn!("schedule fire_due failed: {e}"),
        }
    }
}

/// Spawn the background scheduler loop on the currently entered Tokio runtime.
pub fn spawn_scheduler(state: AppState) {
    tokio::spawn(scheduler_loop(state));
}

#[cfg(test)]
mod tests {
    use super::*;

    use milim_core::config::ServerConfiguration;
    use milim_inference::test_backend::TestBackend;
    use milim_storage::{Database, UserDataStore};
    use std::sync::Arc;

    fn control_state() -> (AppState, Arc<control::RunManager>, Arc<UserDataStore>) {
        let store = Arc::new(UserDataStore::new(Database::open_in_memory().unwrap()).unwrap());
        let control = control::RunManager::new(store.clone(), "Schedule fixture").unwrap();
        let state = AppState::new(Arc::new(TestBackend::new()), ServerConfiguration::default())
            .with_control(control.clone());
        (state, control, store)
    }

    #[test]
    fn skill_index_is_stable_across_requests_and_relevance_moves_to_the_turn() {
        let store = milim_skills::SkillStore::new(Database::open_in_memory().unwrap()).unwrap();
        store.create("Mailer", "Send email", "Use SMTP.").unwrap();
        store
            .create("Release", "Cut a release", "Run the script.")
            .unwrap();
        let state = AppState::new(Arc::new(TestBackend::new()), ServerConfiguration::default())
            .with_skills(store);
        let plain = agent_skill_context(&state, "auto", &[], "fix the parser", None);
        let mention = agent_skill_context(&state, "auto", &[], "use @mailer to announce", None);
        let index = plain.index.clone().unwrap();
        assert!(index.contains("- Mailer: Send email") && index.contains("- Release"));
        assert_eq!(
            mention.index, plain.index,
            "an explicit mention keeps the index"
        );
        assert!(plain.explicit.is_none() && plain.relevant.is_none());
        assert!(mention.explicit.unwrap().contains("Use SMTP."));

        let many = milim_skills::SkillStore::new(Database::open_in_memory().unwrap()).unwrap();
        for index in 0..MAX_INDEXED_SKILLS + 5 {
            many.create(&format!("Tool {index:02}"), "Generic helper", "Body.")
                .unwrap();
        }
        many.create("Changelog", "Write changelog entries", "Body.")
            .unwrap();
        let state = AppState::new(Arc::new(TestBackend::new()), ServerConfiguration::default())
            .with_skills(many);
        let first = agent_skill_context(&state, "auto", &[], "update the changelog", None);
        let second = agent_skill_context(&state, "auto", &[], "fix a typo", None);
        assert_eq!(first.index, second.index);
        let index = first.index.unwrap();
        assert!(index.contains("26 skills are installed"), "{index}");
        assert!(!index.contains("Changelog"), "{index}");
        assert!(first
            .relevant
            .unwrap()
            .contains("- Changelog: Write changelog entries"));
    }

    fn occurrence(schedule: milim_automation::Schedule) -> milim_automation::DueSchedule {
        milim_automation::DueSchedule {
            schedule,
            scheduled_for: 3_600,
            failed_attempts: 0,
        }
    }

    #[tokio::test]
    async fn scheduled_occurrence_creates_one_canonical_thread_and_run() {
        let (state, control, store) = control_state();
        let schedule = milim_automation::Schedule {
            id: "daily-review".to_string(),
            name: "Daily review".to_string(),
            cron: "0 0 * * * *".to_string(),
            agent_id: None,
            model: "test-echo".to_string(),
            prompt: "hello".to_string(),
            attachments: Vec::new(),
            enabled: true,
            workspace: None,
            privacy: "off".to_string(),
            timezone_mode: "utc".to_string(),
            created_unix: 0,
            last_run: None,
        };

        assert_eq!(
            fire_schedule(state.clone(), occurrence(schedule.clone()))
                .await
                .unwrap(),
            ScheduleDispatchOutcome::TurnAccepted
        );
        assert_eq!(
            fire_schedule(state.clone(), occurrence(schedule))
                .await
                .unwrap(),
            ScheduleDispatchOutcome::TurnAccepted
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        let bootstrap = control.bootstrap(&state).await.unwrap();
        assert_eq!(bootstrap.threads.len(), 1);
        assert_eq!(bootstrap.threads[0].title, "Schedule: Daily review");
        assert!(matches!(
            bootstrap.threads[0].origin,
            Some(ThreadOriginV1::Schedule { ref schedule_id, occurrence_unix: 3_600, .. })
                if schedule_id == "daily-review"
        ));
        let runs = store.control_runs(false).unwrap();
        assert_eq!(runs.len(), 1);
        // No one is present to answer `ask_user` on a scheduled turn.
        let accepted: serde_json::Value = serde_json::from_str(&runs[0].request_json).unwrap();
        assert_eq!(accepted["unattended"], true);
    }

    #[tokio::test]
    async fn invalid_schedule_input_is_recorded_in_the_canonical_timeline() {
        let (state, control, _) = control_state();
        let schedule = milim_automation::Schedule {
            id: "legacy-image".to_string(),
            name: "Legacy image".to_string(),
            cron: "0 0 * * * *".to_string(),
            agent_id: None,
            model: "test-echo".to_string(),
            prompt: "describe it".to_string(),
            attachments: vec![milim_automation::ScheduleAttachment {
                id: "image".to_string(),
                name: "missing.png".to_string(),
                mime: "image/png".to_string(),
                size: 75,
                content: None,
                data_url: None,
                truncated: false,
                source_path: None,
            }],
            enabled: true,
            workspace: None,
            privacy: "off".to_string(),
            timezone_mode: "utc".to_string(),
            created_unix: 0,
            last_run: None,
        };

        assert_eq!(
            fire_schedule(state, occurrence(schedule)).await.unwrap(),
            ScheduleDispatchOutcome::FailureRecorded
        );
        let timeline = control
            .timeline_page("schedule-legacy-image-3600", None, None, true, 20)
            .unwrap()
            .unwrap();
        assert!(timeline.items.iter().any(|item| {
            item.item_type == "runtime_notice"
                && item.data["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("reattach it"))
        }));
    }

    fn hourly_schedule(id: &str) -> milim_automation::Schedule {
        milim_automation::Schedule {
            id: id.to_string(),
            name: "Hourly".to_string(),
            cron: "0 0 * * * *".to_string(),
            agent_id: None,
            model: "test-echo".to_string(),
            prompt: "hello".to_string(),
            attachments: Vec::new(),
            enabled: true,
            workspace: None,
            privacy: "off".to_string(),
            timezone_mode: "utc".to_string(),
            created_unix: 0,
            last_run: None,
        }
    }

    fn schedule_store(schedule: &milim_automation::Schedule) -> milim_automation::ScheduleStore {
        let schedules =
            milim_automation::ScheduleStore::new(Database::open_in_memory().unwrap()).unwrap();
        schedules.upsert(schedule).unwrap();
        schedules
    }

    #[tokio::test]
    async fn recorded_create_failure_does_not_wedge_its_schedule() {
        let (state, control, store) = control_state();
        let state = state.with_schedules(schedule_store(&hourly_schedule("wedged")));
        // An earlier build stored this occurrence's failed `thread.create`
        // and answered every later tick from that receipt.
        store
            .control_put_command_receipt(&milim_storage::ControlCommandReceiptRecord {
                command_id: "schedule:wedged:3600:create".to_string(),
                device_id: Some("system:scheduler".to_string()),
                thread_id: None,
                command_kind: "thread.create".to_string(),
                request_json: "{}".to_string(),
                result_json: serde_json::json!({
                    "command_id": "schedule:wedged:3600:create",
                    "status": "failed",
                    "message": "sqlite: database is locked",
                    "data": null,
                })
                .to_string(),
                created_at_ms: 1,
            })
            .unwrap();

        assert!(fire_due(&state, 10_000).await.is_err());
        let schedules = state.schedules.clone().unwrap();
        let due = schedules.due(10_000).unwrap();
        assert_eq!(due.len(), 1, "a failed occurrence stays due for its retry");
        assert_eq!(due[0].failed_attempts, 1);

        // The retry creates the thread under its own command id.
        assert_eq!(fire_due(&state, 10_030).await.unwrap(), 1);
        assert!(schedules.due(10_060).unwrap().is_empty());
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(store
            .control_thread("schedule-wedged-3600")
            .unwrap()
            .is_some());
        assert_eq!(store.control_runs(false).unwrap().len(), 1);
        drop(control);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn occurrence_that_keeps_failing_is_skipped_after_bounded_retries() {
        let path =
            std::env::temp_dir().join(format!("milim-schedule-fault-{}.db", uuid::Uuid::new_v4()));
        let store = Arc::new(UserDataStore::new(Database::open(&path).unwrap()).unwrap());
        let control = control::RunManager::new(store.clone(), "Schedule fault fixture").unwrap();
        let state = AppState::new(Arc::new(TestBackend::new()), ServerConfiguration::default())
            .with_control(control)
            .with_schedules(schedule_store(&hourly_schedule("flaky")));
        let injector = Database::open(&path).unwrap();
        injector
            .conn()
            .execute_batch(
                "CREATE TRIGGER fail_thread_insert BEFORE INSERT ON user_sessions
                 BEGIN SELECT RAISE(ABORT, 'injected storage failure'); END;",
            )
            .unwrap();
        let schedules = state.schedules.clone().unwrap();

        for attempt in 1..=milim_automation::MAX_DISPATCH_ATTEMPTS {
            let now = 10_000 + i64::from(attempt) * 30;
            assert_eq!(schedules.due(now).unwrap().len(), 1, "attempt {attempt}");
            let error = fire_due(&state, now).await.unwrap_err();
            assert!(error.to_string().contains("injected storage failure"));
        }
        // The occurrence is given up on instead of being retried forever.
        assert!(schedules.due(10_200).unwrap().is_empty());
        assert!(store.control_runs(false).unwrap().is_empty());

        // The schedule's next occurrence fires normally once storage works.
        injector
            .conn()
            .execute_batch("DROP TRIGGER fail_thread_insert;")
            .unwrap();
        let next = schedules.due(20_000).unwrap();
        assert_eq!(next[0].scheduled_for, 10_800);
        assert_eq!(next[0].failed_attempts, 0);
        assert_eq!(fire_due(&state, 20_000).await.unwrap(), 1);
        assert!(store
            .control_thread("schedule-flaky-10800")
            .unwrap()
            .is_some());

        for extension in ["db", "db-wal", "db-shm"] {
            let _ = std::fs::remove_file(path.with_extension(extension));
        }
    }
}
