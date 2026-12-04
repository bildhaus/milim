use super::*;

pub(crate) type AccountHarnessStream = std::pin::Pin<
    Box<dyn futures::Stream<Item = crate::account_runtime_events::HarnessEvent> + Send>,
>;

#[derive(Debug, Deserialize)]
pub(crate) struct AccountProfileQuery {
    /// Profile id, `auto`, or absent for the runtime's own configuration home.
    profile: Option<String>,
}

/// An owned handle to the canonical store for a stream that outlives the
/// request. A standalone server has none, and simply records nothing.
fn profile_store(st: &AppState) -> Option<std::sync::Arc<milim_storage::UserDataStore>> {
    st.control.as_ref().map(|control| control.store().clone())
}

/// Name the account a runtime response describes, so a client that asked for
/// `auto` learns which profile actually answered.
fn annotate_profile(value: &mut Value, profile: &crate::account_profiles::ResolvedAccountProfile) {
    let Some(object) = value.as_object_mut() else {
        return;
    };
    object.insert("profile_id".into(), Value::String(profile.id.clone()));
    object.insert("profile_label".into(), Value::String(profile.label.clone()));
    if let Some(hint) = crate::account_profiles::login_hint(profile) {
        object.insert("login_hint".into(), hint);
    }
}

// ----- Codex app-server bridge -----

#[derive(Deserialize)]
pub(crate) struct CodexAccountQuery {
    #[serde(default)]
    refresh: bool,
    profile: Option<String>,
}

/// `GET /codex/account` - current Codex-managed auth state.
pub(crate) async fn codex_account(
    State(st): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    Query(query): Query<CodexAccountQuery>,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let profile = crate::account_profiles::resolve_for(&st, "codex", query.profile.as_deref());
    let mut account = crate::codex_bridge::account(&profile, query.refresh)
        .await
        .map_err(ApiError)?;
    annotate_profile(&mut account, &profile);
    Ok(Json(account).into_response())
}

/// `POST /codex/login/device` - start ChatGPT login and stream completion.
pub(crate) async fn codex_login_device(
    State(st): State<AppState>,
    Query(query): Query<AccountProfileQuery>,
    headers: HeaderMap,
    peer: Peer,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let profile = crate::account_profiles::resolve_for(&st, "codex", query.profile.as_deref());
    Ok(Sse::new(crate::codex_bridge::login_device_stream(profile))
        .keep_alive(KeepAlive::default())
        .into_response())
}

/// `POST /codex/login/chatgpt-device` - start ChatGPT device-code login.
pub(crate) async fn codex_login_chatgpt_device(
    State(st): State<AppState>,
    Query(query): Query<AccountProfileQuery>,
    headers: HeaderMap,
    peer: Peer,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let profile = crate::account_profiles::resolve_for(&st, "codex", query.profile.as_deref());
    Ok(
        Sse::new(crate::codex_bridge::login_chatgpt_device_code_stream(
            profile,
        ))
        .keep_alive(KeepAlive::default())
        .into_response(),
    )
}

/// `POST /codex/login/api-key` - sign Codex in with an OpenAI API key.
pub(crate) async fn codex_login_api_key(
    State(st): State<AppState>,
    Query(query): Query<AccountProfileQuery>,
    headers: HeaderMap,
    peer: Peer,
    Json(req): Json<crate::codex_bridge::CodexApiKeyLoginRequest>,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let profile = crate::account_profiles::resolve_for(&st, "codex", query.profile.as_deref());
    let result = crate::codex_bridge::login_api_key(&profile, req.api_key)
        .await
        .map_err(ApiError)?;
    Ok(Json(result).into_response())
}

/// `POST /codex/logout` - clear Codex-managed auth.
pub(crate) async fn codex_logout(
    State(st): State<AppState>,
    Query(query): Query<AccountProfileQuery>,
    headers: HeaderMap,
    peer: Peer,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let profile = crate::account_profiles::resolve_for(&st, "codex", query.profile.as_deref());
    let result = crate::codex_bridge::logout(&profile)
        .await
        .map_err(ApiError)?;
    Ok(Json(result).into_response())
}

/// `GET /codex/rate-limits` - read Codex account usage buckets.
pub(crate) async fn codex_rate_limits(
    State(st): State<AppState>,
    Query(query): Query<AccountProfileQuery>,
    headers: HeaderMap,
    peer: Peer,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let profile = crate::account_profiles::resolve_for(&st, "codex", query.profile.as_deref());
    let mut result = crate::codex_bridge::rate_limits(&profile)
        .await
        .map_err(ApiError)?;
    // Codex publishes its own window percentages, so Auto can prefer the
    // account with the most headroom before a turn rather than after a refusal.
    if let Some(store) = crate::account_profiles::store_of(&st) {
        let (short, long, resets_at_ms) = crate::account_profiles::codex_usage(&result);
        let _ = crate::account_profiles::record_usage(
            store,
            "codex",
            &profile.id,
            short,
            long,
            resets_at_ms,
        );
    }
    annotate_profile(&mut result, &profile);
    Ok(Json(result).into_response())
}

/// `GET /codex/models` - list models exposed by the installed Codex app-server.
pub(crate) async fn codex_models(
    State(st): State<AppState>,
    Query(query): Query<AccountProfileQuery>,
    headers: HeaderMap,
    peer: Peer,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let profile = crate::account_profiles::resolve_for(&st, "codex", query.profile.as_deref());
    let result = crate::codex_bridge::models(&profile)
        .await
        .map_err(ApiError)?;
    Ok(Json(result).into_response())
}

#[derive(Debug, Deserialize)]
pub(crate) struct CodexThreadsQuery {
    cursor: Option<String>,
    search: Option<String>,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    all: bool,
    profile: Option<String>,
}

/// `GET /codex/threads` - page through recoverable Codex app-server threads.
pub(crate) async fn codex_threads(
    State(st): State<AppState>,
    Query(query): Query<CodexThreadsQuery>,
    headers: HeaderMap,
    peer: Peer,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let profile = crate::account_profiles::resolve_for(&st, "codex", query.profile.as_deref());
    let result = crate::codex_bridge::threads(
        &profile,
        query.cursor,
        query.search,
        query.archived,
        query.all,
    )
    .await
    .map_err(ApiError)?;
    Ok(Json(result).into_response())
}

/// `GET /codex/threads/{id}` - recover visible messages from one Codex thread.
pub(crate) async fn codex_thread_recover(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<AccountProfileQuery>,
    headers: HeaderMap,
    peer: Peer,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let profile = crate::account_profiles::resolve_for(&st, "codex", query.profile.as_deref());
    let result = crate::codex_bridge::recover_thread(&profile, &id)
        .await
        .map_err(ApiError)?;
    Ok(Json(result).into_response())
}

/// `POST /codex/run` - run a Codex turn as a separate account runtime.
pub(crate) async fn codex_run(
    State(st): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    Json(req): Json<crate::codex_bridge::CodexRunRequest>,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let stream = codex_harness_stream(&st, &headers, req)?;
    Ok(Sse::new(crate::account_runtime_events::legacy_sse_stream(
        "codex", stream,
    ))
    .keep_alive(KeepAlive::default())
    .into_response())
}

pub(crate) fn codex_harness_stream(
    st: &AppState,
    headers: &HeaderMap,
    mut req: crate::codex_bridge::CodexRunRequest,
) -> Result<AccountHarnessStream, ApiError> {
    let run_context =
        RunContext::from_account_runtime(st, req.milim_context.as_ref(), req.cwd.as_deref())
            .map_err(ApiError)?;
    req.cwd = run_context.workspace_text();
    if req.prompt.trim().is_empty() && req.images.is_empty() {
        return Err(ApiError(Error::InvalidRequest(
            "Codex requires a prompt or at least one image".to_string(),
        )));
    }
    append_account_runtime_instruction(
        &mut req.developer_instructions,
        account_runtime_workspace_instructions(&run_context, "claude"),
    );
    let (prompt, developer_instructions, redactions) = account_runtime_codex_inputs_for_remote(
        st,
        &run_context,
        &req.prompt,
        req.developer_instructions.as_deref(),
    )
    .map_err(ApiError)?;
    account_runtime_images_for_remote(&run_context, &req.images, "Codex").map_err(ApiError)?;
    req.prompt = prompt;
    req.developer_instructions = developer_instructions;
    let endpoint = account_runtime_tool_endpoint(
        st,
        headers,
        req.milim_context.as_ref(),
        &run_context,
        req.model.as_deref().unwrap_or_default(),
        &req.prompt,
    )?;
    let mut instructions = req.developer_instructions.take().unwrap_or_default();
    add_account_runtime_preview_instructions(&mut instructions, endpoint.as_ref());
    req.developer_instructions = (!instructions.trim().is_empty()).then_some(instructions);
    req.milim_mcp = endpoint.clone();
    let profile =
        crate::account_profiles::resolve_for(st, "codex", req.account_profile_id.as_deref());
    req.account_profile = Some(profile.clone());
    let approvals = Some(st.tool_approvals.clone());
    Ok(Box::pin(account_runtime_harness_stream(
        crate::account_profiles::observe_limits(
            crate::codex_bridge::run_stream(req, redactions, approvals),
            profile_store(st),
            "codex",
            &profile.id,
        ),
        st,
        endpoint.as_ref(),
        true,
    )))
}

/// `GET /claude/status` - current installed Claude CLI auth/runtime state.
pub(crate) async fn claude_status(
    State(st): State<AppState>,
    Query(query): Query<AccountProfileQuery>,
    headers: HeaderMap,
    peer: Peer,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let profile = crate::account_profiles::resolve_for(&st, "claude", query.profile.as_deref());
    let status = crate::claude_bridge::status(profile)
        .await
        .map_err(ApiError)?;
    Ok(Json(status).into_response())
}

#[derive(Debug, Deserialize)]
pub(crate) struct ClaudeThreadsQuery {
    cursor: Option<String>,
    search: Option<String>,
    #[serde(default)]
    all: bool,
    profile: Option<String>,
}

/// `GET /claude/threads` - page through locally retained Claude CLI chats.
pub(crate) async fn claude_threads(
    State(st): State<AppState>,
    Query(query): Query<ClaudeThreadsQuery>,
    headers: HeaderMap,
    peer: Peer,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let profile = crate::account_profiles::resolve_for(&st, "claude", query.profile.as_deref());
    let result = crate::claude_bridge::threads(profile, query.cursor, query.search, query.all)
        .await
        .map_err(ApiError)?;
    Ok(Json(result).into_response())
}

/// `GET /claude/threads/{id}` - import visible messages from one local Claude chat.
pub(crate) async fn claude_thread_import(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<AccountProfileQuery>,
    headers: HeaderMap,
    peer: Peer,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let profile = crate::account_profiles::resolve_for(&st, "claude", query.profile.as_deref());
    let result = crate::claude_bridge::import_thread(profile, &id)
        .await
        .map_err(ApiError)?;
    Ok(Json(result).into_response())
}

/// `GET /opencode/status` - installed OpenCode CLI and configured-model state.
pub(crate) async fn opencode_status(
    State(st): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    Ok(Json(crate::opencode_bridge::status().await.map_err(ApiError)?).into_response())
}

/// `GET /opencode/models` - models exposed by the installed OpenCode CLI.
pub(crate) async fn opencode_models(
    State(st): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    Ok(Json(crate::opencode_bridge::models().await.map_err(ApiError)?).into_response())
}

/// `POST /opencode/run` - create or resume one OpenCode ACP session turn.
pub(crate) async fn opencode_run(
    State(st): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    Json(req): Json<crate::opencode_bridge::OpenCodeRunRequest>,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let stream = opencode_harness_stream(&st, &headers, req)?;
    Ok(Sse::new(crate::account_runtime_events::legacy_sse_stream(
        "opencode", stream,
    ))
    .keep_alive(KeepAlive::default())
    .into_response())
}

pub(crate) fn opencode_harness_stream(
    st: &AppState,
    headers: &HeaderMap,
    mut req: crate::opencode_bridge::OpenCodeRunRequest,
) -> Result<AccountHarnessStream, ApiError> {
    let run_context =
        RunContext::from_account_runtime(st, req.milim_context.as_ref(), req.cwd.as_deref())
            .map_err(ApiError)?;
    req.cwd = run_context.workspace_text();
    if req.prompt.trim().is_empty() && req.images.is_empty() {
        return Err(ApiError(Error::InvalidRequest(
            "OpenCode requires a prompt or at least one image".to_string(),
        )));
    }
    req.prompt = account_runtime_workspace_prompt(&run_context, &req.prompt, "agents");
    let (prompt, redactions) =
        account_runtime_prompt_for_remote(st, &run_context, &req.prompt, "OpenCode")
            .map_err(ApiError)?;
    account_runtime_images_for_remote(&run_context, &req.images, "OpenCode").map_err(ApiError)?;
    req.prompt = prompt;
    let endpoint = account_runtime_tool_endpoint(
        st,
        headers,
        req.milim_context.as_ref(),
        &run_context,
        &req.model,
        &req.prompt,
    )?;
    add_account_runtime_preview_instructions(&mut req.prompt, endpoint.as_ref());
    req.milim_mcp = endpoint.clone();
    Ok(Box::pin(account_runtime_harness_stream(
        crate::opencode_bridge::run_stream(req, redactions, Some(st.tool_approvals.clone())),
        st,
        endpoint.as_ref(),
        true,
    )))
}

/// `GET /pi/status` - installed Pi CLI and configured-model state.
pub(crate) async fn pi_status(
    State(st): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    Ok(Json(crate::pi_bridge::status().await.map_err(ApiError)?).into_response())
}

/// `GET /pi/models` - models exposed by the installed Pi CLI.
pub(crate) async fn pi_models(
    State(st): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    Ok(Json(crate::pi_bridge::models().await.map_err(ApiError)?).into_response())
}

/// `POST /pi/run` - create or resume one Pi RPC session turn.
pub(crate) async fn pi_run(
    State(st): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    Json(req): Json<crate::pi_bridge::PiRunRequest>,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let stream = pi_harness_stream(&st, &headers, req)?;
    Ok(Sse::new(crate::account_runtime_events::legacy_sse_stream(
        "pi", stream,
    ))
    .keep_alive(KeepAlive::default())
    .into_response())
}

pub(crate) fn pi_harness_stream(
    st: &AppState,
    headers: &HeaderMap,
    mut req: crate::pi_bridge::PiRunRequest,
) -> Result<AccountHarnessStream, ApiError> {
    let run_context =
        RunContext::from_account_runtime(st, req.milim_context.as_ref(), req.cwd.as_deref())
            .map_err(ApiError)?;
    req.cwd = run_context.workspace_text();
    if req.prompt.trim().is_empty() && req.images.is_empty() {
        return Err(ApiError(Error::InvalidRequest(
            "Pi requires a prompt or at least one image".to_string(),
        )));
    }
    req.prompt = account_runtime_workspace_prompt(&run_context, &req.prompt, "native");
    let (prompt, redactions) =
        account_runtime_prompt_for_remote(st, &run_context, &req.prompt, "Pi").map_err(ApiError)?;
    account_runtime_images_for_remote(&run_context, &req.images, "Pi").map_err(ApiError)?;
    req.prompt = prompt;
    let endpoint = account_runtime_tool_endpoint(
        st,
        headers,
        req.milim_context.as_ref(),
        &run_context,
        &req.model,
        &req.prompt,
    )?;
    add_account_runtime_preview_instructions(&mut req.prompt, endpoint.as_ref());
    req.milim_mcp = endpoint.clone();
    Ok(Box::pin(account_runtime_harness_stream(
        crate::pi_bridge::run_stream(req, redactions, Some(st.tool_approvals.clone())),
        st,
        endpoint.as_ref(),
        true,
    )))
}

/// `GET /account-runtimes/updates` - installed and latest versions for user-owned CLIs.
pub(crate) async fn account_runtime_updates(
    State(st): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    Ok(Json(crate::account_runtime_update::statuses().await).into_response())
}

/// `POST /account-runtimes/{runtime}/update` - run the CLI's own updater.
pub(crate) async fn account_runtime_update(
    State(st): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    Path(runtime): Path<String>,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let runtime = crate::account_runtime_update::AccountRuntime::parse(&runtime)
        .ok_or_else(|| ApiError(Error::InvalidRequest("Unknown account runtime".into())))?;
    Ok(Json(
        crate::account_runtime_update::update(runtime)
            .await
            .map_err(ApiError)?,
    )
    .into_response())
}

/// `GET /account-runtimes/binaries` - user-located executables per runtime.
pub(crate) async fn account_runtime_binaries(
    State(st): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    Ok(Json(json!({ "binaries": crate::runtime_binaries::overrides() })).into_response())
}

#[derive(Debug, Deserialize)]
pub(crate) struct AccountRuntimeBinaryRequest {
    /// Absolute executable path, or null/empty to return to discovery.
    #[serde(default)]
    path: Option<String>,
}

/// `PUT /account-runtimes/{runtime}/binary` - set or clear the executable
/// Milim spawns for one runtime.
pub(crate) async fn account_runtime_binary_set(
    State(st): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    Path(runtime): Path<String>,
    Json(req): Json<AccountRuntimeBinaryRequest>,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let store = crate::account_profiles::store_of(&st).ok_or_else(|| {
        ApiError(Error::InvalidRequest(
            "Binary overrides require the desktop's canonical store.".into(),
        ))
    })?;
    crate::runtime_binaries::set(store, &runtime, req.path.as_deref()).map_err(ApiError)?;
    Ok(Json(json!({ "binaries": crate::runtime_binaries::overrides() })).into_response())
}

// ----- Account profiles (multiple signed-in accounts per runtime) -----

/// The canonical store, or an error explaining why profiles are unavailable.
fn require_profile_store(st: &AppState) -> Result<&milim_storage::UserDataStore, ApiError> {
    crate::account_profiles::store_of(st).ok_or_else(|| {
        ApiError(Error::InvalidRequest(
            "Account profiles require the desktop's canonical store.".into(),
        ))
    })
}

fn require_profile_runtime(runtime: &str) -> Result<&str, ApiError> {
    crate::account_profiles::PROFILE_RUNTIMES
        .iter()
        .find(|supported| **supported == runtime)
        .copied()
        .ok_or_else(|| {
            ApiError(Error::InvalidRequest(format!(
                "{runtime} does not support account profiles."
            )))
        })
}

/// `GET /account-runtimes/{runtime}/profiles` - every account for one runtime.
pub(crate) async fn account_profiles_list(
    State(st): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    Path(runtime): Path<String>,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let runtime = require_profile_runtime(&runtime)?;
    let store = require_profile_store(&st)?;
    // Expired cooldowns would otherwise linger as stale timers in the UI.
    let _ = crate::account_profiles::clear_expired_cooldowns(store);
    let profiles = crate::account_profiles::list(store, runtime);
    let selected = crate::account_profiles::select(store, runtime);
    Ok(Json(json!({
        "runtime": runtime,
        "profiles": profiles,
        "auto_selection": selected.id,
    }))
    .into_response())
}

#[derive(Debug, Deserialize)]
pub(crate) struct AccountProfileCreateRequest {
    label: String,
    /// Optional absolute folder. Defaults to a Milim-owned directory.
    #[serde(default)]
    config_dir: Option<String>,
}

/// `POST /account-runtimes/{runtime}/profiles` - add an account.
///
/// This creates an empty configuration home and returns the command that signs
/// it in. Milim never handles the resulting credential: the runtime's own
/// login writes it inside that folder.
pub(crate) async fn account_profiles_create(
    State(st): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    Path(runtime): Path<String>,
    Json(req): Json<AccountProfileCreateRequest>,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let runtime = require_profile_runtime(&runtime)?;
    let store = require_profile_store(&st)?;
    let record =
        crate::account_profiles::create(store, runtime, &req.label, req.config_dir.as_deref())
            .map_err(ApiError)?;
    let profile = crate::account_profiles::resolve(Some(store), runtime, Some(&record.id));
    Ok(Json(json!({
        "profile": record,
        "login_hint": crate::account_profiles::login_hint(&profile),
    }))
    .into_response())
}

#[derive(Debug, Deserialize)]
pub(crate) struct AccountProfileUpdateRequest {
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    priority: Option<i32>,
}

/// `PATCH /account-runtimes/{runtime}/profiles/{id}` - rename or pause one.
pub(crate) async fn account_profiles_update(
    State(st): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    Path((runtime, id)): Path<(String, String)>,
    Json(req): Json<AccountProfileUpdateRequest>,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let runtime = require_profile_runtime(&runtime)?;
    let store = require_profile_store(&st)?;
    let record = crate::account_profiles::update(
        store,
        runtime,
        &id,
        req.label.as_deref(),
        req.enabled,
        req.priority,
    )
    .map_err(ApiError)?;
    Ok(Json(json!({ "profile": record })).into_response())
}

/// `DELETE /account-runtimes/{runtime}/profiles/{id}` - forget one.
///
/// The configuration folder is left on disk: it holds the runtime's own
/// credentials and native transcripts, which are not Milim's to delete.
pub(crate) async fn account_profiles_delete(
    State(st): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    Path((runtime, id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let runtime = require_profile_runtime(&runtime)?;
    let store = require_profile_store(&st)?;
    let removed = crate::account_profiles::remove(store, runtime, &id).map_err(ApiError)?;
    Ok(Json(json!({
        "removed": removed.is_some(),
        "retained_folder": removed,
    }))
    .into_response())
}

/// `POST /claude/run` - run an installed Claude CLI turn as a separate account runtime.
pub(crate) async fn claude_run(
    State(st): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    Json(req): Json<crate::claude_bridge::ClaudeRunRequest>,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let stream = claude_harness_stream(&st, &headers, req)?;
    Ok(Sse::new(crate::account_runtime_events::legacy_sse_stream(
        "claude", stream,
    ))
    .keep_alive(KeepAlive::default())
    .into_response())
}

pub(crate) fn claude_harness_stream(
    st: &AppState,
    headers: &HeaderMap,
    req: crate::claude_bridge::ClaudeRunRequest,
) -> Result<AccountHarnessStream, ApiError> {
    let prepared = prepare_claude_run(st, headers, req)?;
    let stream = account_runtime_harness_stream(
        crate::account_profiles::observe_limits(
            crate::claude_bridge::run_stream(prepared.req, prepared.redactions, prepared.approvals),
            profile_store(st),
            "claude",
            &prepared.profile.id,
        ),
        st,
        prepared.endpoint.as_ref(),
        false,
    );
    // The approval token lives exactly as long as the stream, including a
    // stream that is dropped before it is ever polled.
    let approval_lease = prepared.approval_lease;
    Ok(Box::pin(async_stream::stream! {
        let _approval_lease = approval_lease;
        futures::pin_mut!(stream);
        while let Some(event) = stream.next().await {
            yield event;
        }
    }))
}

/// A Claude turn with its privacy gate applied and its per-run MCP endpoints
/// registered, ready to hand to the bridge.
struct PreparedClaudeRun {
    req: crate::claude_bridge::ClaudeRunRequest,
    redactions: BTreeMap<String, String>,
    endpoint: Option<AccountRuntimeToolEndpoint>,
    profile: crate::account_profiles::ResolvedAccountProfile,
    approvals: Option<Arc<milim_agents::ToolApprovalBroker>>,
    approval_lease: Option<ClaudeApprovalLease>,
}

/// Holds one run's Review approval token; dropping it revokes the token.
struct ClaudeApprovalLease {
    tokens: Arc<Mutex<HashMap<String, String>>>,
    run_id: String,
}

impl ClaudeApprovalLease {
    /// Mint the bearer token the Claude CLI presents to
    /// `/internal/claude-approvals/{run_id}/mcp`. It is scoped to this run,
    /// so the CLI's configuration file never needs a caller's credential.
    fn mint(st: &AppState, run_id: &str) -> (Self, String) {
        let token = uuid::Uuid::new_v4().to_string();
        st.claude_approval_tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(run_id.to_string(), token.clone());
        (
            Self {
                tokens: st.claude_approval_tokens.clone(),
                run_id: run_id.to_string(),
            },
            token,
        )
    }
}

impl Drop for ClaudeApprovalLease {
    fn drop(&mut self) {
        self.tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.run_id);
    }
}

fn prepare_claude_run(
    st: &AppState,
    headers: &HeaderMap,
    mut req: crate::claude_bridge::ClaudeRunRequest,
) -> Result<PreparedClaudeRun, ApiError> {
    let run_context =
        RunContext::from_account_runtime(st, req.milim_context.as_ref(), req.cwd.as_deref())
            .map_err(ApiError)?;
    req.cwd = run_context.workspace_text();
    if req.prompt.trim().is_empty() && req.images.is_empty() {
        return Err(ApiError(Error::InvalidRequest(
            "Claude requires a prompt or at least one image".to_string(),
        )));
    }
    req.prompt = account_runtime_workspace_prompt(&run_context, &req.prompt, "agents");
    let (prompt, redactions) =
        account_runtime_prompt_for_remote(st, &run_context, &req.prompt, "Claude")
            .map_err(ApiError)?;
    account_runtime_images_for_remote(&run_context, &req.images, "Claude").map_err(ApiError)?;
    req.prompt = prompt;
    req.interactive_tool_approval = crate::claude_bridge::claude_interactive_tool_approval(&req);
    let profile =
        crate::account_profiles::resolve_for(st, "claude", req.account_profile_id.as_deref());
    req.account_profile = Some(profile.clone());
    let endpoint = account_runtime_tool_endpoint(
        st,
        headers,
        req.milim_context.as_ref(),
        &run_context,
        req.model.as_deref().unwrap_or_default(),
        &req.prompt,
    )?;
    add_account_runtime_preview_instructions(&mut req.prompt, endpoint.as_ref());
    req.milim_mcp = endpoint.clone();
    let mut approval_lease = None;
    let approvals = if req.interactive_tool_approval {
        let run_id = endpoint
            .as_ref()
            .map(|endpoint| endpoint.run_id.clone())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let host = headers
            .get(HOST)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("127.0.0.1:7377");
        let host = loopback_host(host).ok_or_else(|| {
            ApiError(Error::InvalidRequest(
                "Claude Review requires a loopback milim server address".to_string(),
            ))
        })?;
        req.approval_run_id = Some(run_id.clone());
        req.approval_mcp_url = Some(format!(
            "http://{host}/internal/claude-approvals/{run_id}/mcp"
        ));
        // A canonical run has no caller credential to forward, and a legacy
        // caller's bearer must not be written into the CLI's configuration.
        let (lease, token) = ClaudeApprovalLease::mint(st, &run_id);
        req.approval_mcp_authorization = Some(format!("Bearer {token}"));
        approval_lease = Some(lease);
        Some(st.tool_approvals.clone())
    } else {
        None
    };
    Ok(PreparedClaudeRun {
        req,
        redactions,
        endpoint,
        profile,
        approvals,
        approval_lease,
    })
}

pub(crate) fn loopback_host(value: &str) -> Option<String> {
    let value = value.trim();
    let url = reqwest::Url::parse(&format!("http://{value}")).ok()?;
    let host = url.host_str()?;
    (host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback()))
    .then(|| value.to_string())
}

pub(crate) async fn claude_approval_mcp(
    State(st): State<AppState>,
    Path(run_id): Path<String>,
    headers: HeaderMap,
    peer: Peer,
    Json(request): Json<Value>,
) -> Result<Response, ApiError> {
    // Only the Claude CLI that milim started for this run may ask for an
    // approval: it runs on this machine and holds the run's own token. A
    // desktop or API credential is neither required nor sufficient.
    if !peer_addr(peer).is_some_and(|addr| addr.ip().is_loopback()) {
        return Ok(StatusCode::FORBIDDEN.into_response());
    }
    let token = st
        .claude_approval_tokens
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&run_id)
        .cloned();
    let Some(token) = token else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let authorization = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !crate::auth::constant_time_eq(authorization, &format!("Bearer {token}")) {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    }
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let result = match method {
        "initialize" => json!({
            "protocolVersion": "2025-06-18",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "milim-approval", "version": env!("CARGO_PKG_VERSION") }
        }),
        "tools/list" => json!({ "tools": [{
            "name": "request_tool_approval",
            "description": "Ask the Milim user to approve one Claude tool call.",
            "inputSchema": {
                "type": "object",
                "properties": { "tool_name": { "type": "string" }, "input": { "type": "object" } },
                "required": ["tool_name", "input"]
            }
        }] }),
        "tools/call" => {
            let params = request.get("params").unwrap_or(&Value::Null);
            if params.get("name").and_then(Value::as_str) != Some("request_tool_approval") {
                return Ok(Json(json!({
                    "jsonrpc": "2.0", "id": id,
                    "error": { "code": -32601, "message": "unknown approval tool" }
                }))
                .into_response());
            }
            let args = params.get("arguments").unwrap_or(&Value::Null);
            let name = args
                .get("tool_name")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_string();
            let input = args.get("input").cloned().unwrap_or(Value::Null);
            let arguments = serde_json::to_string(&input).unwrap_or_else(|_| "{}".to_string());
            let effect = match name.as_str() {
                "Bash" | "PowerShell" => ToolEffect::Command,
                "Edit" | "Write" | "NotebookEdit" => ToolEffect::Mutating,
                _ => ToolEffect::Unknown,
            };
            let mut pending = st
                .tool_approvals
                .request_external(run_id, None, name, arguments, effect);
            let mut approved = pending.wait().await.approved;
            let delivery_error = pending.deliver().err();
            if delivery_error.is_some() {
                approved = false;
            }
            let payload = if approved {
                json!({ "behavior": "allow", "updatedInput": input })
            } else {
                json!({
                    "behavior": "deny",
                    "message": delivery_error
                        .as_deref()
                        .unwrap_or("Tool call denied by user")
                })
            };
            json!({
                "content": [{ "type": "text", "text": payload.to_string() }],
                "isError": false
            })
        }
        _ if method.starts_with("notifications/") => {
            return Ok(StatusCode::ACCEPTED.into_response())
        }
        _ => {
            return Ok(Json(json!({
                "jsonrpc": "2.0", "id": id,
                "error": { "code": -32601, "message": "method not found" }
            }))
            .into_response())
        }
    };
    Ok(Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })).into_response())
}

pub(crate) async fn account_runtime_tool_mcp(
    State(st): State<AppState>,
    Path(run_id): Path<String>,
    headers: HeaderMap,
    peer: Peer,
    Json(request): Json<Value>,
) -> Result<Response, ApiError> {
    if !peer_addr(peer).is_some_and(|addr| addr.ip().is_loopback()) {
        return Ok(StatusCode::FORBIDDEN.into_response());
    }
    let authorization = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let session = st
        .account_runtime_tools
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&run_id)
        .cloned();
    let Some(session) = session else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    if !crate::auth::constant_time_eq(authorization, &format!("Bearer {}", session.token)) {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    }
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if method.starts_with("notifications/") {
        return Ok(StatusCode::ACCEPTED.into_response());
    }
    let result = match method {
        "initialize" => json!({
            "protocolVersion": "2025-06-18",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "milim", "version": env!("CARGO_PKG_VERSION") }
        }),
        "tools/list" => json!({
            "tools": session.registry.list().into_iter().map(|tool| json!({
                "name": tool.name,
                "description": tool.description,
                "inputSchema": tool.input_schema,
                "annotations": { "readOnlyHint": tool.effect == ToolEffect::ReadOnly },
            })).collect::<Vec<_>>()
        }),
        "tools/call" => {
            let params = request.get("params").unwrap_or(&Value::Null);
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let Some(effect) = session.registry.effect(name) else {
                return Ok(Json(json!({
                    "jsonrpc": "2.0", "id": id,
                    "error": { "code": -32601, "message": format!("unknown tool: {name}") }
                }))
                .into_response());
            };
            if session.review && effect != ToolEffect::ReadOnly {
                let mut pending = st.tool_approvals.request_external(
                    run_id.clone(),
                    request
                        .pointer("/params/_meta/toolCallId")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    name.to_string(),
                    serde_json::to_string(&args).unwrap_or_else(|_| "{}".into()),
                    effect,
                );
                let approved = pending.wait().await.approved;
                let delivery_error = pending.deliver().err();
                if let Some(error) = delivery_error {
                    json!({
                        "content": [{ "type": "text", "text": error }],
                        "isError": true
                    })
                } else if !approved {
                    json!({
                        "content": [{ "type": "text", "text": "Tool call denied by user." }],
                        "isError": true
                    })
                } else {
                    account_runtime_mcp_call(&session.registry, name, args).await
                }
            } else {
                account_runtime_mcp_call(&session.registry, name, args).await
            }
        }
        _ => {
            return Ok(Json(json!({
                "jsonrpc": "2.0", "id": id,
                "error": { "code": -32601, "message": "method not found" }
            }))
            .into_response())
        }
    };
    Ok(Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })).into_response())
}

async fn account_runtime_mcp_call(registry: &ToolRegistry, name: &str, args: Value) -> Value {
    match registry.call_for_agent(name, args).await {
        Ok(result) => json!({
            "content": [{ "type": "text", "text": serde_json::to_string(&result.result).unwrap_or_else(|_| "null".into()) }],
            "isError": false
        }),
        Err(error) => json!({
            "content": [{ "type": "text", "text": error.to_string() }],
            "isError": true
        }),
    }
}

fn account_runtime_workspace_prompt(
    run_context: &RunContext,
    prompt: &str,
    family: &str,
) -> String {
    match account_runtime_workspace_instructions(run_context, family) {
        Some(instructions) => format!("{instructions}\n\nUser request:\n{prompt}"),
        None => prompt.to_string(),
    }
}

fn account_runtime_workspace_instructions(
    run_context: &RunContext,
    family: &str,
) -> Option<String> {
    let context = crate::workspace_context::resolve(run_context.workspace());
    crate::workspace_context::formatted(&context, Some(family))
}

fn append_account_runtime_instruction(target: &mut Option<String>, addition: Option<String>) {
    let Some(addition) = addition.filter(|value| !value.trim().is_empty()) else {
        return;
    };
    match target.as_mut().filter(|value| !value.trim().is_empty()) {
        Some(current) => {
            current.push_str("\n\n");
            current.push_str(&addition);
        }
        None => *target = Some(addition),
    }
}

const ACCOUNT_RUNTIME_PREVIEW_INSTRUCTIONS: &str = "Milim preview runtime instruction: For a local project preview, call preview_prepare_app. Reuse its URL when it reports an active preview; otherwise call preview_start_app with its source_fingerprint, poll preview_prepare_app until ready, then open the returned loopback URL with preview_open_url. The managed preview remains running between turns; do not start a preview dev server with a shell command.";

fn add_account_runtime_preview_instructions(
    prompt: &mut String,
    endpoint: Option<&AccountRuntimeToolEndpoint>,
) {
    let Some(endpoint) = endpoint else {
        return;
    };
    let has_tool = |name: &str| endpoint.tools.iter().any(|tool| tool.name == name);
    if has_tool("preview_prepare_app")
        && has_tool("preview_start_app")
        && has_tool("preview_open_url")
    {
        prompt.insert_str(0, &format!("{ACCOUNT_RUNTIME_PREVIEW_INSTRUCTIONS}\n\n"));
    }
}

fn account_runtime_prompt_for_remote(
    st: &AppState,
    run_context: &RunContext,
    prompt: &str,
    runtime: &str,
) -> milim_core::Result<(String, BTreeMap<String, String>)> {
    match run_context.privacy_mode() {
        PrivacyMode::Off => Ok((prompt.to_string(), BTreeMap::new())),
        PrivacyMode::Block => {
            let detections = st.privacy.scan_text(prompt);
            if detections.is_empty() {
                Ok((prompt.to_string(), BTreeMap::new()))
            } else {
                Err(Error::InvalidRequest(format!(
                    "blocked by the privacy gate: {runtime} prompt contains {} ({} item(s)). Switch the gate to Redact or Off to send this to {runtime}.",
                    kinds_summary(&detections),
                    detections.len()
                )))
            }
        }
        PrivacyMode::Redact => {
            let redaction = st.privacy.redact_text(prompt);
            Ok((redaction.text, redaction.map))
        }
    }
}

fn account_runtime_codex_inputs_for_remote(
    st: &AppState,
    run_context: &RunContext,
    prompt: &str,
    developer_instructions: Option<&str>,
) -> milim_core::Result<(String, Option<String>, BTreeMap<String, String>)> {
    match run_context.privacy_mode() {
        PrivacyMode::Off => Ok((
            prompt.to_string(),
            developer_instructions.map(str::to_string),
            BTreeMap::new(),
        )),
        PrivacyMode::Block => {
            let detections = st
                .privacy
                .scan_text(prompt)
                .into_iter()
                .chain(
                    developer_instructions
                        .into_iter()
                        .flat_map(|instructions| st.privacy.scan_text(instructions)),
                )
                .collect::<Vec<_>>();
            if detections.is_empty() {
                Ok((
                    prompt.to_string(),
                    developer_instructions.map(str::to_string),
                    BTreeMap::new(),
                ))
            } else {
                Err(Error::InvalidRequest(format!(
                    "blocked by the privacy gate: Codex prompt contains {} ({} item(s)). Switch the gate to Redact or Off to send this to Codex.",
                    kinds_summary(&detections),
                    detections.len()
                )))
            }
        }
        PrivacyMode::Redact => {
            let mut redactor = milim_privacy::Redactor::new();
            let developer_instructions =
                developer_instructions.map(|instructions| redactor.redact(instructions));
            let prompt = redactor.redact(prompt);
            Ok((prompt, developer_instructions, redactor.into_map()))
        }
    }
}

fn account_runtime_images_for_remote(
    run_context: &RunContext,
    images: &[crate::codex_bridge::AccountImage],
    runtime: &str,
) -> milim_core::Result<()> {
    if images.is_empty() {
        return Ok(());
    }
    if run_context.privacy_mode() != PrivacyMode::Off {
        return Err(Error::InvalidRequest(format!(
            "blocked by the privacy gate: {runtime} image pixels can only be sent in Privacy Off because images cannot be safely redacted"
        )));
    }
    crate::codex_bridge::validate_account_images(images)
}

#[cfg(test)]
mod tests {
    use super::*;
    use milim_inference::test_backend::TestBackend;
    use milim_tools::{ToolEffect, ToolSpec};

    fn preview_endpoint(names: &[&str]) -> AccountRuntimeToolEndpoint {
        AccountRuntimeToolEndpoint {
            run_id: "run".to_string(),
            url: "http://127.0.0.1/mcp".to_string(),
            authorization: "Bearer test".to_string(),
            tools: names
                .iter()
                .map(|name| ToolSpec {
                    name: (*name).to_string(),
                    description: String::new(),
                    input_schema: json!({}),
                    effect: ToolEffect::ReadOnly,
                })
                .collect(),
        }
    }

    #[test]
    fn preview_instructions_are_shared_by_every_account_adapter() {
        let endpoint = preview_endpoint(&[
            "preview_prepare_app",
            "preview_start_app",
            "preview_open_url",
        ]);
        for runtime in ["Codex", "Claude", "OpenCode", "Pi"] {
            let mut prompt = format!("{runtime} request");
            add_account_runtime_preview_instructions(&mut prompt, Some(&endpoint));
            assert!(prompt.starts_with(ACCOUNT_RUNTIME_PREVIEW_INSTRUCTIONS));
            assert!(prompt.ends_with(&format!("{runtime} request")));
        }

        let mut prompt = "No preview tools".to_string();
        let incomplete = preview_endpoint(&["preview_open_url"]);
        add_account_runtime_preview_instructions(&mut prompt, Some(&incomplete));
        assert_eq!(prompt, "No preview tools");
    }

    #[test]
    fn account_runtime_privacy_uses_the_captured_mode() {
        let state = AppState::new(
            Arc::new(TestBackend::new()),
            milim_core::config::ServerConfiguration::default(),
        );
        state.privacy.set(PrivacyMode::Block);
        let blocked = RunContext::from_account_runtime(&state, None, None).unwrap();
        state.privacy.set(PrivacyMode::Off);

        assert!(account_runtime_prompt_for_remote(
            &state,
            &blocked,
            "contact person@example.com",
            "test runtime",
        )
        .is_err());

        let allowed = RunContext::from_account_runtime(&state, None, None).unwrap();
        state.privacy.set(PrivacyMode::Block);
        assert_eq!(
            account_runtime_prompt_for_remote(
                &state,
                &allowed,
                "contact person@example.com",
                "test runtime",
            )
            .unwrap()
            .0,
            "contact person@example.com"
        );

        let redacted_context = RunContext::from_control(&state, None, "redact").unwrap();
        let (prompt, instructions, map) = account_runtime_codex_inputs_for_remote(
            &state,
            &redacted_context,
            "reply to second@example.com",
            Some("Contact first@example.com"),
        )
        .unwrap();
        assert_eq!(instructions.as_deref(), Some("Contact [EMAIL_1]"));
        assert_eq!(prompt, "reply to [EMAIL_2]");
        assert_eq!(map["[EMAIL_1]"], "first@example.com");
        assert_eq!(map["[EMAIL_2]"], "second@example.com");
    }

    /// Serve `state` on a fresh loopback port, the way the desktop embeds
    /// the server: one API key and no loopback trust.
    async fn serve_keyed_state() -> (AppState, u16) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = AppState::new(
            Arc::new(TestBackend::new()),
            milim_core::config::ServerConfiguration {
                port,
                ..Default::default()
            },
        )
        .with_api_keys(["desktop-bearer-secret".to_string()])
        .with_loopback_trust(false);
        let served = state.clone();
        tokio::spawn(async move {
            crate::serve_listener_with_graceful_shutdown(served, listener, std::future::pending())
                .await
                .unwrap();
        });
        (state, port)
    }

    fn review_request() -> crate::claude_bridge::ClaudeRunRequest {
        serde_json::from_value(json!({
            "prompt": "edit the file",
            "tool_approval_policy": "review",
            "interactive_tool_approval": true,
        }))
        .unwrap()
    }

    /// The `milim_approval` server entry Claude would load for this run.
    fn approval_server(config: &crate::claude_bridge::ClaudeApprovalConfig) -> Value {
        let config: Value = serde_json::from_slice(&std::fs::read(config.path()).unwrap()).unwrap();
        config["mcpServers"]["milim_approval"].clone()
    }

    async fn post_as_claude(server: &Value, method: &str) -> reqwest::Response {
        let mut request = reqwest::Client::new()
            .post(server["url"].as_str().unwrap())
            .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": method }));
        if let Some(headers) = server["headers"].as_object() {
            for (name, value) in headers {
                request = request.header(name.as_str(), value.as_str().unwrap());
            }
        }
        request.send().await.unwrap()
    }

    #[tokio::test]
    async fn canonical_claude_review_reaches_its_approval_endpoint() {
        let (state, port) = serve_keyed_state().await;
        // A canonical run has no client request behind it.
        let headers = crate::control::canonical_harness_headers(port).unwrap();
        let prepared = prepare_claude_run(&state, &headers, review_request())
            .map_err(|error| error.0)
            .unwrap();
        let config = crate::claude_bridge::ClaudeApprovalConfig::materialize(&prepared.req)
            .unwrap()
            .expect("Review writes an approval configuration");
        let server = approval_server(&config);

        let response = post_as_claude(&server, "tools/list").await;
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let body: Value = response.json().await.unwrap();
        assert_eq!(body["result"]["tools"][0]["name"], "request_tool_approval");

        // The run's own token is the only credential the endpoint accepts.
        let mut desktop = server.clone();
        desktop["headers"] = json!({ "Authorization": "Bearer desktop-bearer-secret" });
        assert_eq!(
            post_as_claude(&desktop, "tools/list").await.status(),
            reqwest::StatusCode::UNAUTHORIZED
        );
        let mut anonymous = server.clone();
        anonymous["headers"] = Value::Null;
        assert_eq!(
            post_as_claude(&anonymous, "tools/list").await.status(),
            reqwest::StatusCode::UNAUTHORIZED
        );

        // The token dies with the run.
        drop(prepared);
        assert_eq!(
            post_as_claude(&server, "tools/list").await.status(),
            reqwest::StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn claude_approval_configuration_is_private_and_holds_no_caller_bearer() {
        let (state, port) = serve_keyed_state().await;
        // The legacy `/claude/run` route passes its caller's headers along.
        let mut headers = crate::control::canonical_harness_headers(port).unwrap();
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_static("Bearer desktop-bearer-secret"),
        );
        let prepared = prepare_claude_run(&state, &headers, review_request())
            .map_err(|error| error.0)
            .unwrap();
        let config = crate::claude_bridge::ClaudeApprovalConfig::materialize(&prepared.req)
            .unwrap()
            .expect("Review writes an approval configuration");

        let text = std::fs::read_to_string(config.path()).unwrap();
        assert!(!text.contains("desktop-bearer-secret"), "{text}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(config.path())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert_eq!(
            post_as_claude(&approval_server(&config), "initialize")
                .await
                .status(),
            reqwest::StatusCode::OK
        );

        let path = config.path().to_path_buf();
        drop(config);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn dropping_an_unpolled_claude_stream_revokes_its_approval_token() {
        let (state, port) = serve_keyed_state().await;
        let headers = crate::control::canonical_harness_headers(port).unwrap();
        let stream = claude_harness_stream(&state, &headers, review_request())
            .map_err(|error| error.0)
            .unwrap();
        assert_eq!(state.claude_approval_tokens.lock().unwrap().len(), 1);
        drop(stream);
        assert!(state.claude_approval_tokens.lock().unwrap().is_empty());
    }
}
