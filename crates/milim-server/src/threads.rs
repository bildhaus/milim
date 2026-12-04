//! Runtime supervision for Milim child agent threads.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::{Stream, StreamExt};
use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

use milim_agents::{
    thread_status_terminal, AgentEvent, AgentThread, ThreadEvent, ThreadStore, ToolInterceptor,
    WorkerAccess, WorkerRun, WorkerRunStatus, WorkerRuntime, THREAD_STATUS_DONE,
    THREAD_STATUS_ERROR, THREAD_STATUS_RUNNING, THREAD_STATUS_STOPPED,
};
use milim_core::api::openai::{ChatMessage, ReasoningEffort};
use milim_core::{Error, Result};
use milim_inference::{SamplingParams, SharedService};
use milim_tools::ToolRegistry;

const TOKEN_EVENT_FLUSH_INTERVAL: Duration = Duration::from_millis(250);

pub type ChildAgentStream = std::pin::Pin<Box<dyn Stream<Item = AgentEvent> + Send + 'static>>;
pub type ChildStreamFactory =
    Arc<dyn Fn(ChildRunSpec) -> Result<ChildAgentStream> + Send + Sync + 'static>;

/// How far a native Worker runs before it stops and reports. Workers are
/// bounded by their work (model steps and tokens), with a long wall-clock
/// limit as a safety net rather than the usual stop.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkerBudget {
    /// Model steps each Worker may take.
    pub max_steps: usize,
    /// Prompt plus completion tokens each Worker may use across its steps.
    pub max_tokens: u64,
    /// Wall-clock limit for a Worker Run, measured from when its Workers
    /// start. A Worker checks it between steps; the run is stopped outright
    /// shortly after.
    pub max_duration: Duration,
}

pub const DEFAULT_WORKER_MAX_STEPS: usize = 60;
pub const DEFAULT_WORKER_MAX_TOKENS: u64 = 4_000_000;
pub const DEFAULT_WORKER_MAX_DURATION: Duration = Duration::from_secs(30 * 60);

impl Default for WorkerBudget {
    fn default() -> Self {
        Self {
            max_steps: DEFAULT_WORKER_MAX_STEPS,
            max_tokens: DEFAULT_WORKER_MAX_TOKENS,
            max_duration: DEFAULT_WORKER_MAX_DURATION,
        }
    }
}

impl WorkerBudget {
    /// Loop configuration for one native Worker.
    pub fn run_config(
        &self,
        interceptor: Option<Arc<dyn ToolInterceptor>>,
    ) -> milim_agents::AgentRunConfig {
        milim_agents::AgentRunConfig {
            max_iterations: self.max_steps,
            limits: milim_agents::AgentRunLimits {
                max_duration: Some(self.max_duration),
                max_tokens: Some(self.max_tokens),
                ..Default::default()
            },
            interceptor,
            wrap_up_on_limit: true,
            ..Default::default()
        }
    }

    /// Loop configuration for one native Worker on a model with `settings`.
    pub fn worker_config(
        &self,
        interceptor: Option<Arc<dyn ToolInterceptor>>,
        settings: &WorkerModelSettings,
    ) -> milim_agents::AgentRunConfig {
        milim_agents::AgentRunConfig {
            context_window_tokens: settings.context_window_tokens,
            sampling: settings.sampling.clone(),
            ..self.run_config(interceptor)
        }
    }
}

/// What a native Worker's loop needs to know about the Worker's model, so
/// it is driven like a chat's own turns on that model rather than with bare
/// defaults.
#[derive(Clone, Debug, Default)]
pub struct WorkerModelSettings {
    /// The model's context window. With it the Worker elides and
    /// summarizes older context before a step would overflow.
    pub context_window_tokens: Option<u32>,
    /// Generation controls for the model. The prompt-cache key is replaced
    /// by the Worker's own id when it starts.
    pub sampling: SamplingParams,
    pub reasoning_effort: Option<ReasoningEffort>,
}

#[derive(Clone)]
enum ChildRunSource {
    Agent {
        service: SharedService,
        tools: Arc<ToolRegistry>,
        config: Box<milim_agents::AgentRunConfig>,
        reasoning_effort: Option<ReasoningEffort>,
    },
    Stream(ChildStreamFactory),
}

#[derive(Clone)]
pub struct ThreadSupervisor {
    store: Arc<ThreadStore>,
    handles: Arc<Mutex<HashMap<String, JoinHandle<()>>>>,
    events: broadcast::Sender<SupervisorEvent>,
}

#[derive(Debug, Clone)]
pub struct ChildRunSpec {
    pub parent_id: String,
    pub title: String,
    pub model: String,
    pub agent_id: Option<String>,
    pub system_prompt: Option<String>,
    pub prompt: String,
    pub run_id: Option<String>,
    pub runtime: WorkerRuntime,
    pub access: WorkerAccess,
    pub worktree_path: Option<String>,
    /// Account profile inherited from the parent thread, so a delegated run
    /// uses the same subscription. `None` keeps the runtime's default account.
    pub account_profile_id: Option<String>,
    /// Native Worker runs: milim's base agent prompt for the Worker's tools,
    /// placed first like a native tool-agent run's.
    pub base_prompt: Option<String>,
    /// Native Worker runs: the environment snapshot that ends the leading
    /// system block.
    pub environment: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SupervisorEvent {
    ChildThreadStarted {
        thread: AgentThread,
    },
    ChildThreadDone {
        thread: AgentThread,
    },
    ChildThreadError {
        thread: AgentThread,
        message: String,
    },
    ChildThreadStopped {
        thread: AgentThread,
        message: String,
    },
    ChildThreadEvent {
        thread: AgentThread,
        event: ThreadEvent,
    },
}

impl SupervisorEvent {
    pub fn thread(&self) -> &AgentThread {
        match self {
            SupervisorEvent::ChildThreadStarted { thread }
            | SupervisorEvent::ChildThreadDone { thread }
            | SupervisorEvent::ChildThreadError { thread, .. }
            | SupervisorEvent::ChildThreadStopped { thread, .. }
            | SupervisorEvent::ChildThreadEvent { thread, .. } => thread,
        }
    }
}

impl ThreadSupervisor {
    pub fn new(store: ThreadStore) -> Self {
        if let Err(err) =
            store.update_non_terminal_status(THREAD_STATUS_ERROR, Some("interrupted by restart"))
        {
            tracing::warn!("failed to sweep interrupted child threads: {err}");
        }
        if let Err(err) = store.update_non_terminal_worker_runs("interrupted by restart") {
            tracing::warn!("failed to sweep interrupted worker runs: {err}");
        }
        let (events, _) = broadcast::channel(512);
        Self {
            store: Arc::new(store),
            handles: Arc::new(Mutex::new(HashMap::new())),
            events,
        }
    }

    pub fn store(&self) -> Arc<ThreadStore> {
        self.store.clone()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SupervisorEvent> {
        self.events.subscribe()
    }

    pub fn spawn(
        &self,
        service: SharedService,
        tools: ToolRegistry,
        spec: ChildRunSpec,
    ) -> Result<AgentThread> {
        self.spawn_with_hooks(
            service,
            tools,
            None,
            WorkerBudget::default(),
            WorkerModelSettings::default(),
            spec,
        )
    }

    /// Spawn one native child run whose tool calls and turn pass through the
    /// user's hooks, bounded by `budget` and driven with its model's
    /// `settings`.
    pub fn spawn_with_hooks(
        &self,
        service: SharedService,
        tools: ToolRegistry,
        interceptor: Option<Arc<dyn ToolInterceptor>>,
        budget: WorkerBudget,
        settings: WorkerModelSettings,
        spec: ChildRunSpec,
    ) -> Result<AgentThread> {
        self.spawn_batch_from(
            ChildRunSource::Agent {
                service,
                tools: Arc::new(tools),
                config: Box::new(budget.worker_config(interceptor, &settings)),
                reasoning_effort: settings.reasoning_effort,
            },
            vec![spec],
        )?
        .pop()
        .ok_or_else(|| Error::Other("worker batch created no worker".to_string()))
    }

    pub fn spawn_batch(
        &self,
        service: SharedService,
        tools: ToolRegistry,
        specs: Vec<ChildRunSpec>,
    ) -> Result<Vec<AgentThread>> {
        self.spawn_batch_from(
            ChildRunSource::Agent {
                service,
                tools: Arc::new(tools),
                config: Box::new(WorkerBudget::default().run_config(None)),
                reasoning_effort: None,
            },
            specs,
        )
    }

    pub fn spawn_stream(
        &self,
        factory: ChildStreamFactory,
        spec: ChildRunSpec,
    ) -> Result<AgentThread> {
        self.spawn_batch_from(ChildRunSource::Stream(factory), vec![spec])?
            .pop()
            .ok_or_else(|| Error::Other("worker batch created no worker".to_string()))
    }

    fn spawn_batch_from(
        &self,
        source: ChildRunSource,
        specs: Vec<ChildRunSpec>,
    ) -> Result<Vec<AgentThread>> {
        const MAX_ACTIVE_CHILDREN: usize = 16;
        const MAX_ACTIVE_CHILDREN_PER_PARENT: usize = 4;
        if specs.is_empty() || specs.len() > MAX_ACTIVE_CHILDREN_PER_PARENT {
            return Err(Error::InvalidRequest(
                "worker runs require 1 to 4 tasks".to_string(),
            ));
        }
        let parent_id = specs[0].parent_id.clone();
        if specs.iter().any(|spec| spec.parent_id != parent_id) {
            return Err(Error::InvalidRequest(
                "all workers in a run must share one parent thread".to_string(),
            ));
        }
        let mut active = self
            .handles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if active.len() + specs.len() > MAX_ACTIVE_CHILDREN {
            return Err(Error::InvalidRequest(format!(
                "at most {MAX_ACTIVE_CHILDREN} child threads may run at once"
            )));
        }
        let parent_active = active
            .keys()
            .filter_map(|id| self.store.get(id).ok().flatten())
            .filter(|thread| thread.parent_id == parent_id)
            .count();
        if parent_active + specs.len() > MAX_ACTIVE_CHILDREN_PER_PARENT {
            return Err(Error::InvalidRequest(format!(
                "at most {MAX_ACTIVE_CHILDREN_PER_PARENT} child threads may run for one parent"
            )));
        }
        let mut workers = Vec::with_capacity(specs.len());
        for spec in specs {
            let thread = self.store.create_worker(
                &spec.parent_id,
                &spec.title,
                &spec.model,
                spec.agent_id.as_deref(),
                &spec.prompt,
                spec.run_id.as_deref(),
                spec.runtime,
                spec.access,
            )?;
            let thread = if let Some(path) = spec.worktree_path.as_deref() {
                self.store
                    .update_worker_worktree(&thread.id, path)?
                    .unwrap_or(thread)
            } else {
                thread
            };
            let thread = self
                .store
                .update_status(&thread.id, THREAD_STATUS_RUNNING, None, None)?
                .unwrap_or(thread);
            if let Ok(event) = self.store.append_event(&thread.id, "started", json!({})) {
                let _ = self.events.send(SupervisorEvent::ChildThreadEvent {
                    thread: thread.clone(),
                    event,
                });
            }
            let _ = self.events.send(SupervisorEvent::ChildThreadStarted {
                thread: thread.clone(),
            });
            let id = thread.id.clone();
            let task_id = id.clone();
            let task_thread = thread.clone();
            let store = self.store.clone();
            let handles = self.handles.clone();
            let events = self.events.clone();
            let source = source.clone();
            let handle = tokio::spawn(async move {
                let stream = match &source {
                    ChildRunSource::Agent {
                        service,
                        tools,
                        config,
                        reasoning_effort,
                    } => {
                        // Like a chat, each Worker keys the provider's
                        // prompt cache by its own thread id, so its steps
                        // reuse one cached prefix.
                        let mut config = config.as_ref().clone();
                        config.sampling.prompt_cache_key = Some(task_thread.id.clone());
                        agent_child_stream(
                            service.clone(),
                            tools.clone(),
                            config,
                            *reasoning_effort,
                            spec.clone(),
                        )
                    }
                    ChildRunSource::Stream(factory) => match factory(spec.clone()) {
                        Ok(stream) => stream,
                        Err(error) => Box::pin(futures::stream::once(async move {
                            AgentEvent::Error {
                                message: error.to_string(),
                            }
                        })),
                    },
                };
                run_child_stream(store, events, stream, task_thread, spec).await;
                let _ = handles.lock().map(|mut h| h.remove(&task_id));
            });
            active.insert(id, handle);
            workers.push(thread);
        }
        Ok(workers)
    }

    pub fn get(&self, id: &str) -> Result<Option<AgentThread>> {
        self.store.get(id)
    }

    pub fn children(
        &self,
        parent_id: &str,
        status: Option<&str>,
        limit: usize,
    ) -> Result<Vec<AgentThread>> {
        self.store.list_children(parent_id, status, limit)
    }

    pub fn events(&self, thread_id: &str, limit: usize) -> Result<Vec<ThreadEvent>> {
        self.store.events(thread_id, limit)
    }

    pub fn events_after(
        &self,
        thread_id: &str,
        after_seq: i64,
        limit: usize,
    ) -> Result<Vec<ThreadEvent>> {
        self.store.events_after(thread_id, after_seq, limit)
    }

    pub fn child_events_after(
        &self,
        parent_id: &str,
        after_seq: i64,
        limit: usize,
    ) -> Result<Vec<(AgentThread, ThreadEvent)>> {
        self.store.child_events_after(parent_id, after_seq, limit)
    }

    pub fn event_count(&self, thread_id: &str) -> Result<usize> {
        self.store.event_count(thread_id)
    }

    pub fn worker_run(&self, id: &str) -> Result<Option<WorkerRun>> {
        self.store.get_worker_run(id)
    }

    pub fn worker_runs(&self, parent_id: &str, limit: usize) -> Result<Vec<WorkerRun>> {
        self.store.list_worker_runs(parent_id, limit)
    }

    pub fn workers_for_run(&self, run_id: &str) -> Result<Vec<AgentThread>> {
        self.store.workers_for_run(run_id)
    }

    pub fn worker_events_after(
        &self,
        run_id: &str,
        after_seq: i64,
        limit: usize,
    ) -> Result<Vec<(AgentThread, ThreadEvent)>> {
        self.store.worker_events_after(run_id, after_seq, limit)
    }

    pub async fn wait_run(&self, run_id: &str, timeout_ms: u64) -> Result<Option<WorkerRun>> {
        let mut events = self.subscribe();
        let timeout = tokio::time::sleep(Duration::from_millis(timeout_ms));
        tokio::pin!(timeout);
        loop {
            let run = self.store.refresh_worker_run_status(run_id)?;
            if run
                .as_ref()
                .map(|run| {
                    !matches!(
                        run.status,
                        WorkerRunStatus::Proposed | WorkerRunStatus::Running
                    )
                })
                .unwrap_or(true)
            {
                return Ok(run);
            }
            tokio::select! {
                _ = &mut timeout => return self.store.get_worker_run(run_id),
                received = events.recv() => match received {
                    Ok(event) if event.thread().run_id.as_deref() == Some(run_id) => {},
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {},
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return self.store.get_worker_run(run_id),
                }
            }
        }
    }

    pub fn stop_run(&self, run_id: &str, message: &str) -> Result<Option<WorkerRun>> {
        for worker in self.store.workers_for_run(run_id)? {
            if !thread_status_terminal(&worker.status) {
                self.stop(&worker.id)?;
            }
        }
        self.store
            .update_worker_run_status(run_id, WorkerRunStatus::Stopped, Some(message))
    }

    pub async fn wait(&self, id: &str, timeout_ms: u64) -> Result<Option<AgentThread>> {
        let mut events = self.subscribe();
        let current = self.store.get(id)?;
        if current
            .as_ref()
            .map(|t| thread_status_terminal(&t.status))
            .unwrap_or(true)
        {
            return Ok(current);
        }

        let timeout = tokio::time::sleep(Duration::from_millis(timeout_ms));
        tokio::pin!(timeout);
        loop {
            tokio::select! {
                _ = &mut timeout => return self.store.get(id),
                received = events.recv() => {
                    match received {
                        Ok(event) => {
                            if event.thread().id == id && thread_status_terminal(&event.thread().status) {
                                return Ok(Some(event.thread().clone()));
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let current = self.store.get(id)?;
                            if current
                                .as_ref()
                                .map(|t| thread_status_terminal(&t.status))
                                .unwrap_or(true)
                            {
                                return Ok(current);
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return self.store.get(id),
                    }
                }
            }
        }
    }

    pub fn stop(&self, id: &str) -> Result<Option<AgentThread>> {
        if let Some(handle) = self
            .handles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id)
        {
            handle.abort();
        }
        let updated =
            self.store
                .update_status(id, THREAD_STATUS_STOPPED, None, Some("stopped by parent"))?;
        if let Some(thread) = updated.as_ref() {
            let _ = self.events.send(SupervisorEvent::ChildThreadStopped {
                thread: thread.clone(),
                message: thread
                    .error
                    .clone()
                    .unwrap_or_else(|| "stopped by parent".to_string()),
            });
            if let Some(run_id) = thread.run_id.as_deref() {
                let _ = self.store.refresh_worker_run_status(run_id);
            }
            return Ok(updated);
        }
        self.store.get(id)
    }

    pub fn stop_running_children(&self, message: &str) -> Result<usize> {
        let mut handles = self
            .handles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (_, handle) in handles.drain() {
            handle.abort();
        }
        drop(handles);
        self.store
            .update_running_status(THREAD_STATUS_STOPPED, Some(message))
    }

    pub fn delete_tree(&self, id: &str) -> Result<Vec<String>> {
        let ids = self.store.tree_ids(id)?;
        if ids.is_empty() {
            return Ok(ids);
        }
        let mut handles = self
            .handles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for thread_id in &ids {
            if let Some(handle) = handles.remove(thread_id) {
                handle.abort();
            }
        }
        drop(handles);
        self.store.delete_tree(id)
    }
}

fn emit_thread_event(
    store: &ThreadStore,
    events: &broadcast::Sender<SupervisorEvent>,
    thread: &AgentThread,
    kind: &str,
    payload: Value,
) {
    if let Ok(event) = store.append_event(&thread.id, kind, payload) {
        let _ = events.send(SupervisorEvent::ChildThreadEvent {
            thread: thread.clone(),
            event,
        });
    }
}

fn flush_token_event(
    store: &ThreadStore,
    events: &broadcast::Sender<SupervisorEvent>,
    thread: &AgentThread,
    token_buffer: &mut String,
) {
    if token_buffer.is_empty() {
        return;
    }
    let text = std::mem::take(token_buffer);
    emit_thread_event(store, events, thread, "token", json!({ "text": text }));
}

fn agent_child_stream(
    service: SharedService,
    tools: Arc<ToolRegistry>,
    config: milim_agents::AgentRunConfig,
    reasoning_effort: Option<ReasoningEffort>,
    spec: ChildRunSpec,
) -> ChildAgentStream {
    let messages = worker_messages(&spec);
    Box::pin(milim_agents::run_agent_stream_with_config(
        service,
        tools,
        spec.model,
        messages,
        reasoning_effort,
        config,
    ))
}

/// A native Worker's conversation, laid out like a native tool-agent run:
/// the base prompt, then the run and Agent instructions and the Worker role,
/// then the environment snapshot, then the delegated task.
pub(crate) fn worker_messages(spec: &ChildRunSpec) -> Vec<ChatMessage> {
    let non_empty = |value: &Option<String>| {
        value
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .map(|text| ChatMessage::text("system", text))
    };
    let mut messages = Vec::new();
    messages.extend(non_empty(&spec.base_prompt));
    messages.extend(non_empty(&spec.system_prompt));
    let role = match spec.access {
        milim_agents::WorkerAccess::ReadOnly => {
            "You are a Milim Worker. Complete only the delegated task and return a concise final report. Do not delegate more work. Your tools are read-only: investigate and report what you find, and do not try to change files or run commands."
        }
        milim_agents::WorkerAccess::WriteReview => {
            "You are a Milim Worker. Complete only the delegated task and return a concise final report. Do not delegate more work."
        }
    };
    messages.push(ChatMessage::text("system", role));
    messages.extend(non_empty(&spec.environment));
    messages.push(ChatMessage::text("user", &spec.prompt));
    messages
}

async fn run_child_stream(
    store: Arc<ThreadStore>,
    events: broadcast::Sender<SupervisorEvent>,
    mut stream: ChildAgentStream,
    mut thread: AgentThread,
    spec: ChildRunSpec,
) {
    let mut text = String::new();
    let mut final_text = None;
    let mut token_buffer = String::new();
    let mut last_token_flush = Instant::now();

    while let Some(event) = stream.next().await {
        match event {
            AgentEvent::Token { text: chunk } | AgentEvent::Notice { text: chunk } => {
                text.push_str(&chunk);
                token_buffer.push_str(&chunk);
                if last_token_flush.elapsed() >= TOKEN_EVENT_FLUSH_INTERVAL {
                    flush_token_event(&store, &events, &thread, &mut token_buffer);
                    last_token_flush = Instant::now();
                }
            }
            AgentEvent::ProviderRetry {
                discarded_content_bytes,
                ..
            } => {
                // The retried step streams the discarded partial text again.
                text.truncate(text.len().saturating_sub(discarded_content_bytes));
            }
            AgentEvent::Reasoning { text } => {
                flush_token_event(&store, &events, &thread, &mut token_buffer);
                emit_thread_event(
                    &store,
                    &events,
                    &thread,
                    "reasoning",
                    json!({ "text": text }),
                );
            }
            AgentEvent::UsageDelta { usage } => {
                flush_token_event(&store, &events, &thread, &mut token_buffer);
                emit_thread_event(
                    &store,
                    &events,
                    &thread,
                    "usage_delta",
                    json!({ "usage": usage }),
                );
            }
            AgentEvent::ToolCall {
                call_id,
                name,
                arguments,
                mcp_app,
            } => {
                flush_token_event(&store, &events, &thread, &mut token_buffer);
                emit_thread_event(
                    &store,
                    &events,
                    &thread,
                    "tool_call",
                    json!({
                        "call_id": call_id,
                        "name": name,
                        "arguments": arguments,
                        "mcp_app": mcp_app,
                    }),
                );
            }
            AgentEvent::ToolResult {
                call_id,
                name,
                result,
                mcp_app,
                mcp_app_result,
            } => {
                flush_token_event(&store, &events, &thread, &mut token_buffer);
                emit_thread_event(
                    &store,
                    &events,
                    &thread,
                    "tool_result",
                    json!({
                        "call_id": call_id,
                        "name": name,
                        "result": result,
                        "mcp_app": mcp_app,
                        "mcp_app_result": mcp_app_result,
                    }),
                );
            }
            AgentEvent::Final { content } => {
                flush_token_event(&store, &events, &thread, &mut token_buffer);
                final_text = Some(content.clone());
                emit_thread_event(
                    &store,
                    &events,
                    &thread,
                    "final",
                    json!({ "content": content }),
                );
            }
            AgentEvent::Done {
                iterations,
                stopped_at_limit,
                usage,
                ..
            } => {
                flush_token_event(&store, &events, &thread, &mut token_buffer);
                let summary = final_text
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| text.trim());
                match store.update_status(&thread.id, THREAD_STATUS_DONE, Some(summary), None) {
                    Ok(Some(done)) => thread = done,
                    Ok(None) => return,
                    Err(_) => return,
                }
                if let Ok(event) = store.append_event(
                    &thread.id,
                    "done",
                    json!({
                        "iterations": iterations,
                        "stopped_at_limit": stopped_at_limit,
                        "usage": usage
                    }),
                ) {
                    let _ = events.send(SupervisorEvent::ChildThreadEvent {
                        thread: thread.clone(),
                        event,
                    });
                }
                let _ = events.send(SupervisorEvent::ChildThreadDone { thread });
                if let Some(run_id) = spec.run_id.as_deref() {
                    let _ = store.refresh_worker_run_status(run_id);
                }
                return;
            }
            AgentEvent::Error { message } => {
                flush_token_event(&store, &events, &thread, &mut token_buffer);
                match store.update_status(&thread.id, THREAD_STATUS_ERROR, None, Some(&message)) {
                    Ok(Some(error_thread)) => thread = error_thread,
                    Ok(None) => return,
                    Err(_) => return,
                }
                if let Ok(event) =
                    store.append_event(&thread.id, "error", json!({ "message": message }))
                {
                    let _ = events.send(SupervisorEvent::ChildThreadEvent {
                        thread: thread.clone(),
                        event,
                    });
                }
                let _ = events.send(SupervisorEvent::ChildThreadError { thread, message });
                if let Some(run_id) = spec.run_id.as_deref() {
                    let _ = store.refresh_worker_run_status(run_id);
                }
                return;
            }
            AgentEvent::Start { .. }
            | AgentEvent::ToolApprovalRequired { .. }
            | AgentEvent::ToolApprovalResolved { .. }
            | AgentEvent::ContextCompacted { .. }
            | AgentEvent::Hook(_)
            | AgentEvent::MemoryRegistered { .. }
            | AgentEvent::ChildThreadStarted { .. }
            | AgentEvent::ChildThreadDone { .. }
            | AgentEvent::ChildThreadError { .. }
            | AgentEvent::WorkerRunProposed { .. }
            | AgentEvent::WorkerRunStarted { .. }
            | AgentEvent::WorkerRunDone { .. }
            | AgentEvent::WorkerRunError { .. }
            | AgentEvent::UserDecisionRequested { .. } => {}
        }
    }

    flush_token_event(&store, &events, &thread, &mut token_buffer);
    let message = "child thread ended without a terminal event";
    if let Ok(Some(error_thread)) =
        store.update_status(&thread.id, THREAD_STATUS_ERROR, None, Some(message))
    {
        let _ = events.send(SupervisorEvent::ChildThreadError {
            thread: error_thread,
            message: message.to_string(),
        });
    }
    if let Some(run_id) = spec.run_id.as_deref() {
        let _ = store.refresh_worker_run_status(run_id);
    }
}

pub fn missing_threads_error() -> Error {
    Error::InvalidRequest("child thread storage is not configured".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use milim_storage::Database;

    fn supervisor() -> ThreadSupervisor {
        ThreadSupervisor::new(ThreadStore::new(Database::open_in_memory().unwrap()).unwrap())
    }

    #[tokio::test]
    async fn wait_returns_latest_thread_on_timeout() {
        let supervisor = supervisor();
        let thread = supervisor
            .store()
            .create("parent-1", "Worker", "test-echo", None, "work")
            .unwrap();
        supervisor
            .store()
            .update_status(&thread.id, THREAD_STATUS_RUNNING, None, None)
            .unwrap();

        let waited = supervisor.wait(&thread.id, 5).await.unwrap().unwrap();

        assert_eq!(waited.id, thread.id);
        assert_eq!(waited.status, THREAD_STATUS_RUNNING);
    }

    #[tokio::test]
    async fn wait_wakes_from_stopped_event() {
        let supervisor = supervisor();
        let thread = supervisor
            .store()
            .create("parent-1", "Worker", "test-echo", None, "work")
            .unwrap();
        supervisor
            .store()
            .update_status(&thread.id, THREAD_STATUS_RUNNING, None, None)
            .unwrap();
        let waiter = {
            let supervisor = supervisor.clone();
            let id = thread.id.clone();
            tokio::spawn(async move { supervisor.wait(&id, 10_000).await.unwrap().unwrap() })
        };
        tokio::time::sleep(Duration::from_millis(10)).await;

        supervisor.stop(&thread.id).unwrap();
        let stopped = waiter.await.unwrap();

        assert_eq!(stopped.status, THREAD_STATUS_STOPPED);
    }

    #[tokio::test]
    async fn custom_worker_stream_uses_the_same_supervisor_lifecycle() {
        let supervisor = supervisor();
        let factory: ChildStreamFactory = Arc::new(|_| {
            Ok(Box::pin(futures::stream::iter(vec![
                AgentEvent::Token {
                    text: "account result".to_string(),
                },
                AgentEvent::Final {
                    content: "account result".to_string(),
                },
                AgentEvent::Done {
                    iterations: 1,
                    stopped_at_limit: false,
                    usage: milim_core::api::openai::Usage::new(1, 2),
                    finish_reason: None,
                },
            ])))
        });
        let worker = supervisor
            .spawn_stream(
                factory,
                ChildRunSpec {
                    parent_id: "parent-1".to_string(),
                    title: "Account Worker".to_string(),
                    model: "codex:gpt-5.6".to_string(),
                    agent_id: None,
                    system_prompt: None,
                    prompt: "work".to_string(),
                    run_id: None,
                    runtime: WorkerRuntime::Managed,
                    access: WorkerAccess::ReadOnly,
                    worktree_path: None,
                    account_profile_id: None,
                    base_prompt: None,
                    environment: None,
                },
            )
            .unwrap();

        let done = supervisor.wait(&worker.id, 10_000).await.unwrap().unwrap();
        assert_eq!(done.status, THREAD_STATUS_DONE);
        assert_eq!(done.summary.as_deref(), Some("account result"));
        assert!(supervisor
            .events(&worker.id, 10)
            .unwrap()
            .iter()
            .any(|event| event.kind == "done"));
    }

    #[test]
    fn native_worker_messages_follow_the_native_run_layout() {
        let spec = ChildRunSpec {
            parent_id: "parent-1".to_string(),
            title: "Worker".to_string(),
            model: "model-x".to_string(),
            agent_id: None,
            system_prompt: Some("Workspace: /repo".to_string()),
            prompt: "Find the bug.".to_string(),
            run_id: None,
            runtime: WorkerRuntime::Managed,
            access: WorkerAccess::ReadOnly,
            worktree_path: None,
            account_profile_id: None,
            base_prompt: Some("You are milim's coding agent.".to_string()),
            environment: Some("<environment>\n</environment>".to_string()),
        };
        let messages = worker_messages(&spec);
        let layout: Vec<(String, String)> = messages
            .iter()
            .map(|message| (message.role.clone(), message.text_content()))
            .collect();
        assert_eq!(layout[0].1, "You are milim's coding agent.");
        assert_eq!(layout[1].1, "Workspace: /repo");
        assert!(layout[2].1.starts_with("You are a Milim Worker."));
        assert_eq!(layout[3].1, "<environment>\n</environment>");
        assert_eq!(layout[4], ("user".to_string(), "Find the bug.".to_string()));

        let bare = worker_messages(&ChildRunSpec {
            base_prompt: None,
            environment: None,
            system_prompt: None,
            ..spec
        });
        assert_eq!(bare.len(), 2, "legacy Workers keep the role and task only");

        let read_only = worker_messages(&ChildRunSpec {
            access: milim_agents::WorkerAccess::ReadOnly,
            ..bare_spec_for_access()
        });
        assert!(read_only[0]
            .text_content()
            .contains("Your tools are read-only"));
        let writer = worker_messages(&ChildRunSpec {
            access: milim_agents::WorkerAccess::WriteReview,
            ..bare_spec_for_access()
        });
        assert!(!writer[0].text_content().contains("read-only"));
    }

    fn bare_spec_for_access() -> ChildRunSpec {
        ChildRunSpec {
            parent_id: "parent-1".into(),
            title: "Worker".into(),
            model: "model-x".into(),
            agent_id: None,
            system_prompt: None,
            prompt: "Find the bug.".into(),
            run_id: None,
            runtime: milim_agents::WorkerRuntime::Managed,
            access: milim_agents::WorkerAccess::ReadOnly,
            worktree_path: None,
            account_profile_id: None,
            base_prompt: None,
            environment: None,
        }
    }

    #[test]
    fn stop_emits_stopped_not_error_and_preserves_terminal_state() {
        let supervisor = supervisor();
        let mut events = supervisor.subscribe();
        let thread = supervisor
            .store()
            .create("parent-1", "Worker", "test-echo", None, "work")
            .unwrap();
        supervisor
            .store()
            .update_status(&thread.id, THREAD_STATUS_RUNNING, None, None)
            .unwrap();

        let stopped = supervisor.stop(&thread.id).unwrap().unwrap();
        let done_after_stop = supervisor
            .store()
            .update_status(&thread.id, THREAD_STATUS_DONE, Some("done"), None)
            .unwrap();
        let event = events.try_recv().unwrap();

        assert_eq!(stopped.status, THREAD_STATUS_STOPPED);
        assert!(done_after_stop.is_none());
        assert!(matches!(event, SupervisorEvent::ChildThreadStopped { .. }));
        assert_eq!(
            supervisor.store().get(&thread.id).unwrap().unwrap().status,
            THREAD_STATUS_STOPPED
        );
    }

    #[tokio::test]
    async fn lagged_worker_events_replay_all_stored_sequences() {
        let supervisor = supervisor();
        let store = supervisor.store();
        let run = store
            .create_worker_run(
                "parent-1",
                Some("turn-1"),
                milim_agents::DelegationPolicy::Ask,
                WorkerRuntime::Managed,
                vec![],
                None,
            )
            .unwrap();
        let worker = store
            .create_worker(
                "parent-1",
                "Worker",
                "test-echo",
                None,
                "work",
                Some(&run.id),
                WorkerRuntime::Managed,
                WorkerAccess::ReadOnly,
            )
            .unwrap();
        let mut live = supervisor.subscribe();
        for index in 0..2_505 {
            let event = store
                .append_event(&worker.id, "token", json!({ "index": index }))
                .unwrap();
            supervisor
                .events
                .send(SupervisorEvent::ChildThreadEvent {
                    thread: worker.clone(),
                    event,
                })
                .unwrap();
        }
        assert!(matches!(
            live.recv().await,
            Err(broadcast::error::RecvError::Lagged(_))
        ));

        let mut cursor = 0;
        let mut sequences = Vec::with_capacity(2_505);
        loop {
            let page = supervisor
                .worker_events_after(&run.id, cursor, 1_000)
                .unwrap();
            if page.is_empty() {
                break;
            }
            cursor = page.last().unwrap().1.seq;
            sequences.extend(page.into_iter().map(|(_, event)| event.seq));
        }
        assert_eq!(sequences, (1..=2_505).collect::<Vec<_>>());
    }

    /// Records each request it receives and answers "done".
    struct RecordingBackend {
        requests: Arc<Mutex<Vec<milim_inference::CompletionRequest>>>,
    }

    #[async_trait::async_trait]
    impl milim_inference::ModelService for RecordingBackend {
        fn name(&self) -> &str {
            "recording"
        }

        async fn list_models(&self) -> Result<Vec<milim_core::api::openai::Model>> {
            Ok(Vec::new())
        }

        async fn stream(
            &self,
            req: milim_inference::CompletionRequest,
        ) -> Result<milim_inference::EventStream> {
            self.requests.lock().unwrap().push(req);
            Ok(Box::pin(futures::stream::iter(vec![
                Ok(milim_inference::StreamEvent::Delta(
                    milim_inference::DeltaEvent::text("done"),
                )),
                Ok(milim_inference::StreamEvent::Done {
                    finish_reason: "stop".into(),
                    usage: milim_core::api::openai::Usage::new(1, 1),
                }),
            ])))
        }

        async fn embed(&self, _model: &str, inputs: Vec<String>) -> Result<Vec<Vec<f32>>> {
            Ok(inputs.into_iter().map(|_| vec![0.0]).collect())
        }
    }

    #[tokio::test]
    async fn native_workers_run_with_their_model_settings_and_their_own_cache_key() {
        let settings = WorkerModelSettings {
            context_window_tokens: Some(200_000),
            sampling: SamplingParams {
                temperature: Some(0.2),
                prompt_cache_key: Some("parent-thread".into()),
                ..Default::default()
            },
            reasoning_effort: Some(ReasoningEffort::High),
        };
        let config = WorkerBudget::default().worker_config(None, &settings);
        assert_eq!(
            config.context_window_tokens,
            Some(200_000),
            "a Worker compacts before its model's window overflows"
        );
        assert_eq!(config.max_iterations, DEFAULT_WORKER_MAX_STEPS);
        assert!(config.wrap_up_on_limit);

        let requests = Arc::new(Mutex::new(Vec::new()));
        let supervisor = supervisor();
        let worker = supervisor
            .spawn_with_hooks(
                Arc::new(RecordingBackend {
                    requests: requests.clone(),
                }),
                ToolRegistry::new(),
                None,
                WorkerBudget::default(),
                settings,
                bare_spec_for_access(),
            )
            .unwrap();
        let done = supervisor.wait(&worker.id, 10_000).await.unwrap().unwrap();
        assert_eq!(done.status, THREAD_STATUS_DONE);
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].sampling.temperature, Some(0.2));
        assert_eq!(
            requests[0].sampling.prompt_cache_key.as_deref(),
            Some(worker.id.as_str()),
            "each Worker keys the prompt cache by its own id"
        );
        assert_eq!(requests[0].reasoning_effort, Some(ReasoningEffort::High));
    }
}
