//! Goal runs: a thread working toward an objective until a controller call
//! says it is complete or blocked.
//!
//! Rust owns the loop, so a goal survives a hidden or reloaded window. Every
//! step is a normal canonical turn with the same thread lock, approvals and
//! run limits; between steps one tool-less model call decides what happens
//! next. The window mirrors each `goal.updated` event into the thread's
//! settings and never advances a goal itself.
use std::collections::BTreeMap;

use milim_core::api::openai::ChatMessage;
use milim_inference::{CompletionRequest, SamplingParams};
use serde_json::json;

use super::harness::{account_runtime_harness_prompt, canonical_harness_headers};
use super::*;
use crate::routes::{service_for_run, RunContext};
use crate::AppState;

const KEY: &str = "milim.goalRuns.v1";
/// Finished goals kept so a window that was closed can catch up.
const MAX_SAVED_GOALS: usize = 200;
const MAX_GOAL_CHARS: usize = 32_000;
const DECISION_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const DECISION_MAX_TOKENS: u32 = 2_000;
const DECISION_MESSAGES: usize = 10;
const DECISION_MESSAGE_CHARS: usize = 1_200;
const RUN_POLL: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 300 });

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    List,
    Start {
        thread: String,
        goal: Box<Goal>,
        /// Results the next turn needs but the transcript does not show,
        /// such as joined Worker reports.
        #[serde(default)]
        context: Option<String>,
        #[serde(default)]
        attachments: Vec<ControlAttachmentV1>,
    },
    Pause {
        thread: String,
        reason: String,
    },
    /// Drop the saved state of a goal the user deleted.
    Forget {
        thread: String,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Idle,
    Running,
    WaitingForWorkerApproval,
    Paused,
    Complete,
    Blocked,
    Error,
}

/// A goal in the shape the desktop stores in a thread's settings.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Goal {
    objective: String,
    success_criteria: String,
    constraints: String,
    status: Status,
    last_reason: String,
    next_prompt: String,
    turns: u32,
    started_at: Option<i64>,
    updated_at: Option<i64>,
    developer_max_turns: Option<u32>,
}

#[derive(Default)]
pub(super) struct Goals {
    saved: BTreeMap<String, Goal>,
    running: HashMap<String, watch::Sender<bool>>,
    stopping: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Decision {
    Continue,
    Complete,
    Blocked,
}

fn invalid(reason: &str) -> Error {
    Error::InvalidRequest(reason.to_string())
}

impl Goal {
    fn capped(&self) -> bool {
        self.developer_max_turns
            .is_some_and(|max| max > 0 && self.turns >= max)
    }

    fn describe(&self) -> String {
        [
            ("Objective", &self.objective),
            ("Success criteria", &self.success_criteria),
            ("Constraints", &self.constraints),
        ]
        .iter()
        .filter(|(_, value)| !value.trim().is_empty())
        .map(|(label, value)| format!("{label}: {}", value.trim()))
        .collect::<Vec<_>>()
        .join("\n")
    }

    /// The user turn the transcript shows.
    fn prompt(&self) -> String {
        let next = self.next_prompt.trim();
        if !next.is_empty() {
            next.to_string()
        } else if self.turns == 0 {
            self.objective.trim().to_string()
        } else {
            format!(
                "Continue working toward the active goal: {}",
                self.objective.trim()
            )
        }
    }

    fn apply(&mut self, decision: Decision, reason: String, next: String) {
        self.turns += 1;
        self.last_reason = reason;
        self.next_prompt = next;
        self.status = match decision {
            Decision::Complete => {
                self.next_prompt.clear();
                Status::Complete
            }
            Decision::Blocked => Status::Blocked,
            Decision::Continue if self.capped() => {
                self.last_reason = "Developer max-turn cap reached.".into();
                Status::Paused
            }
            Decision::Continue => Status::Running,
        };
    }
}

impl RunManager {
    fn with_goals<T>(&self, edit: impl FnOnce(&mut Goals) -> Result<T>) -> Result<T> {
        let mut slot = self
            .goals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.is_none() {
            let mut saved: BTreeMap<String, Goal> = match self.store.get_json(KEY)? {
                Some(raw) => {
                    serde_json::from_str(&raw).map_err(|_| invalid("Unable to read saved goals"))?
                }
                None => BTreeMap::new(),
            };
            for goal in saved.values_mut() {
                if goal.status == Status::Running {
                    goal.status = Status::Paused;
                    goal.last_reason = "Interrupted by restart. Resume when ready.".into();
                    goal.updated_at = Some(now_ms());
                }
            }
            *slot = Some(Goals {
                saved,
                ..Goals::default()
            });
        }
        edit(slot.as_mut().unwrap())
    }

    fn save_goals(&self, goals: &mut Goals) -> Result<()> {
        while goals.saved.len() > MAX_SAVED_GOALS {
            let Some(oldest) = goals
                .saved
                .iter()
                .filter(|(thread, _)| !goals.running.contains_key(*thread))
                .min_by_key(|(_, goal)| goal.updated_at)
                .map(|(thread, _)| thread.clone())
            else {
                break;
            };
            goals.saved.remove(&oldest);
        }
        self.store.set_json(
            KEY,
            &serde_json::to_string(&goals.saved).map_err(|_| invalid("Could not save goals"))?,
        )
    }

    fn edit_goal(&self, thread: &str, edit: impl FnOnce(&mut Goal)) -> Result<Goal> {
        let goal = self.with_goals(|goals| {
            let goal = goals
                .saved
                .get_mut(thread)
                .ok_or_else(|| Error::NotFound("Goal unavailable".into()))?;
            edit(goal);
            goal.updated_at = Some(now_ms());
            let goal = goal.clone();
            self.save_goals(goals)?;
            Ok(goal)
        })?;
        self.emit(
            "goal.updated",
            Some(thread),
            None,
            None,
            json!({ "goal": goal }),
        );
        Ok(goal)
    }

    pub(super) fn goal_is_running(&self, thread: &str) -> bool {
        self.with_goals(|goals| Ok(goals.running.contains_key(thread)))
            .unwrap_or(false)
    }

    pub(super) fn stop_goals(&self) {
        let _ = self.with_goals(|goals| {
            goals.stopping = true;
            for stop in goals.running.values() {
                let _ = stop.send(true);
            }
            Ok(())
        });
    }

    /// Apply one window action and return every saved goal by thread.
    pub fn desktop_goals(self: &Arc<Self>, state: AppState, action: Action) -> Result<Value> {
        let _guard = self.mutation_guard()?;
        match action {
            Action::List => {}
            Action::Start {
                thread,
                goal,
                context,
                attachments,
            } => self.start_goal(state, thread, *goal, context, attachments)?,
            Action::Pause { thread, reason } => {
                let running = self.with_goals(|goals| {
                    Ok(goals.running.get(&thread).map(|stop| stop.send(true)))
                })?;
                if running.is_some() {
                    self.edit_goal(&thread, |goal| {
                        goal.status = Status::Paused;
                        goal.last_reason = reason;
                    })?;
                }
            }
            Action::Forget { thread } => self.forget_goal(&thread)?,
        }
        self.with_goals(|goals| Ok(json!(goals.saved)))
    }

    pub(super) fn forget_goal(&self, thread: &str) -> Result<()> {
        self.with_goals(|goals| {
            if let Some(stop) = goals.running.get(thread) {
                let _ = stop.send(true);
            }
            if goals.saved.remove(thread).is_some() {
                self.save_goals(goals)?;
            }
            Ok(())
        })
    }

    fn start_goal(
        self: &Arc<Self>,
        state: AppState,
        thread: String,
        mut goal: Goal,
        context: Option<String>,
        attachments: Vec<ControlAttachmentV1>,
    ) -> Result<()> {
        if goal.objective.trim().is_empty() {
            return Err(invalid("Add a goal objective before running."));
        }
        if goal.describe().len() + goal.next_prompt.len() > MAX_GOAL_CHARS {
            return Err(invalid("This goal is too long."));
        }
        self.ensure_goal_thread(&thread, None)?;
        let now = now_ms();
        goal.last_reason = if goal.started_at.is_some() {
            "Goal resumed."
        } else {
            "Goal run started."
        }
        .into();
        goal.status = Status::Running;
        goal.started_at.get_or_insert(now);
        let (tx, stop) = watch::channel(false);
        self.with_goals(|goals| {
            if goals.stopping {
                return Err(invalid("Desktop shutting down"));
            }
            if goals.running.contains_key(&thread) {
                return Err(invalid("This goal is already running."));
            }
            goals.saved.insert(thread.clone(), goal);
            goals.running.insert(thread.clone(), tx);
            Ok(())
        })?;
        if let Err(error) = self.edit_goal(&thread, |_| {}) {
            self.with_goals(|goals| {
                goals.running.remove(&thread);
                Ok(())
            })?;
            return Err(error);
        }
        let manager = self.clone();
        tokio::spawn(async move {
            let ended = manager
                .run_goal(&state, &thread, context, attachments, stop.clone())
                .await;
            // Free the slot first, so whoever sees the goal stop can resume it.
            let _ = manager.with_goals(|goals| {
                goals.running.remove(&thread);
                Ok(())
            });
            // A pause or a deletion already recorded why it stopped.
            let stopped = *stop.borrow();
            let (status, reason) = match ended {
                Ok(end) => end,
                Err(error) => (Status::Error, format!("Goal controller failed: {error}")),
            };
            let saved = manager.with_goals(|goals| Ok(goals.saved.contains_key(&thread)));
            if !matches!(saved, Ok(true)) {
                return;
            }
            if let Err(error) = manager.edit_goal(&thread, |goal| {
                if goal.status == Status::Running {
                    goal.status = if stopped { Status::Paused } else { status };
                    goal.last_reason = if stopped {
                        "Goal paused.".into()
                    } else {
                        reason
                    };
                }
            }) {
                tracing::error!(thread, "a goal's final state could not be saved: {error}");
            }
        });
        Ok(())
    }

    /// Refuse to add a turn to a chat that is busy, waiting on the user, or
    /// was taken over since `previous`. Callers that go on to send a turn
    /// hold the thread lock.
    fn ensure_goal_thread(&self, thread: &str, previous: Option<&str>) -> Result<()> {
        let record = self
            .store
            .control_thread(thread)?
            .ok_or_else(|| Error::NotFound("Chat no longer exists".into()))?;
        let value: Value =
            serde_json::from_str(&record.session_json).map_err(|_| invalid("Cannot read chat"))?;
        if !value["archivedAt"].is_null() || !value["worker"].is_null() {
            return Err(invalid("Goals run in unarchived regular chats."));
        }
        let busy = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(thread);
        if busy
            || !self.store.control_queued_turns(Some(thread))?.is_empty()
            || self.task_is_active(thread)?
        {
            return Err(invalid("This chat has another turn running or queued."));
        }
        if previous.is_some() && self.last_run_id_in_timeline(thread)?.as_deref() != previous {
            return Err(invalid("Another turn took over the chat."));
        }
        Ok(())
    }

    async fn run_goal(
        self: &Arc<Self>,
        state: &AppState,
        thread: &str,
        mut context: Option<String>,
        mut attachments: Vec<ControlAttachmentV1>,
        mut stop: watch::Receiver<bool>,
    ) -> Result<(Status, String)> {
        let _admission = self.mutation_guard()?;
        let paused = |reason: &str| Ok((Status::Paused, reason.to_string()));
        let mut previous: Option<String> = None;
        loop {
            let goal = self.with_goals(|goals| {
                goals
                    .saved
                    .get(thread)
                    .cloned()
                    .ok_or_else(|| Error::NotFound("Goal deleted".into()))
            })?;
            if goal.capped() {
                return paused("Developer max-turn cap reached.");
            }
            let run_id = {
                let lease = self.lock_for_thread(thread);
                let _thread = lease.lock().await;
                if *stop.borrow() {
                    return paused("Goal paused.");
                }
                if let Err(error) = self.ensure_goal_thread(thread, previous.as_deref()) {
                    return paused(&format!("Goal paused: {error}"));
                }
                let prompt = goal.prompt();
                let text = [
                    Some(format!(
                        "Active autonomous goal for this thread.\n{}\nWork toward this goal in \
                         the visible assistant turn. Do not output goal-controller JSON in the \
                         visible reply.",
                        goal.describe()
                    )),
                    context.take(),
                    Some(prompt.clone()),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join("\n\n");
                let command = ControlCommandV1 {
                    command_id: format!("goal-{}", Uuid::new_v4()),
                    kind: ControlCommandKindV1::TurnSend,
                    thread_id: Some(thread.to_string()),
                    expected_revision: None,
                    payload: json!({
                        "text": text,
                        "display_text": prompt,
                        "attachments": std::mem::take(&mut attachments),
                    }),
                    confirmation_token: None,
                };
                self.accept_turn(state.clone(), &command)
                    .await?
                    .run_id
                    .ok_or_else(|| invalid("The goal turn did not start"))?
            };
            while self.run_is_active(thread, &run_id) {
                if *stop.borrow() {
                    let active = self
                        .active
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(run) = active.get(thread).filter(|run| run.run_id == run_id) {
                        let _ = run.stop.send(true);
                    }
                }
                tokio::select! {
                    _ = stop.changed() => (),
                    _ = tokio::time::sleep(RUN_POLL) => (),
                }
            }
            let run = self
                .store
                .control_run(&run_id)?
                .ok_or_else(|| invalid("Run unavailable"))?;
            if *stop.borrow() || run.status == "cancelled" {
                return paused("Goal paused.");
            }
            if run.status != "completed" {
                let reason = run
                    .error_json
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                    .and_then(|error| error["message"].as_str().map(str::to_string))
                    .unwrap_or_else(|| "Goal run stopped before the turn completed.".into());
                return Ok((Status::Error, reason));
            }
            let proposed = match state.threads.as_ref() {
                Some(workers) => workers
                    .store()
                    .proposed_worker_threads()?
                    .iter()
                    .any(|parent| parent == thread),
                None => false,
            };
            if proposed {
                return Ok((
                    Status::WaitingForWorkerApproval,
                    "Goal waiting for worker approval.".into(),
                ));
            }
            if self.pending_user_decision(thread)?.is_some() {
                return paused("Goal paused: the model needs an answer from you.");
            }
            let messages = self
                .store
                .session_messages_page(thread, None, DECISION_MESSAGES)?
                .messages;
            // A run limit or an interruption ends a run early without failing it.
            if messages
                .iter()
                .rev()
                .find(|message| message["role"] == "assistant" && message["runId"] == run_id)
                .is_some_and(|reply| reply["interruption"].is_string())
            {
                return paused("Goal paused: the last turn ended early.");
            }
            if let Err(error) = self.ensure_goal_thread(thread, Some(&run_id)) {
                return paused(&format!("Goal paused: {error}"));
            }
            let raw = tokio::select! {
                _ = stop.changed() => return paused("Goal paused."),
                raw = tokio::time::timeout(
                    DECISION_TIMEOUT,
                    self.goal_decision(state, thread, &goal, &messages),
                ) => raw.map_err(|_| Error::Other("the goal decision timed out".into()))??,
            };
            if *stop.borrow() {
                return paused("Goal paused.");
            }
            let (decision, reason, next) = parse_decision(&raw);
            let goal = self.edit_goal(thread, |goal| goal.apply(decision, reason, next))?;
            if goal.status != Status::Running {
                return Ok((goal.status, goal.last_reason));
            }
            previous = Some(run_id);
        }
    }

    /// Ask the thread's model whether to go on. The call has no tools and
    /// leaves nothing in the transcript or in a native session.
    async fn goal_decision(
        &self,
        state: &AppState,
        thread: &str,
        goal: &Goal,
        messages: &[Value],
    ) -> Result<String> {
        let record = self
            .store
            .control_thread(thread)?
            .ok_or_else(|| Error::NotFound("Chat no longer exists".into()))?;
        let config = self.resolve_turn_config(state, &record, Vec::new(), "running a goal")?;
        let system = "You are milim's autonomous goal controller.\n\
            Decide whether the active goal should continue, complete, or stop as blocked.\n\
            Return only strict JSON with exactly these keys: status, reason, next.\n\
            status must be one of: continue, complete, blocked.\n\
            For continue, next is the next synthetic user turn. For complete or blocked, next may be empty.";
        let user = format!(
            "{}\n\nRecent transcript:\n{}\n\nReturn JSON like \
             {{\"status\":\"continue\",\"reason\":\"...\",\"next\":\"...\"}}",
            goal.describe(),
            decision_transcript(messages),
        );
        if matches!(
            config.adapter.as_str(),
            "codex" | "claude" | "opencode" | "pi"
        ) {
            return self
                .harness_goal_decision(state, config, system, user)
                .await;
        }
        let context =
            RunContext::from_control(state, config.workspace.as_deref(), &config.privacy)?;
        let output = service_for_run(state, &context)
            .complete(CompletionRequest {
                model: config.model,
                messages: vec![
                    ChatMessage::text("system", system),
                    ChatMessage::text("user", user),
                ],
                tools: Vec::new(),
                tool_choice: None,
                response_format: None,
                prompt: None,
                suffix: None,
                sampling: SamplingParams {
                    temperature: Some(0.0),
                    max_tokens: Some(DECISION_MAX_TOKENS),
                    ..Default::default()
                },
                reasoning_effort: None,
            })
            .await?;
        Ok(output.message.text_content())
    }

    async fn harness_goal_decision(
        &self,
        state: &AppState,
        config: FrozenRunConfigV1,
        system: &str,
        user: String,
    ) -> Result<String> {
        use futures::StreamExt;

        // Pi has no review mode, so its side calls are guarded and plan-only.
        let guarded = config.adapter == "pi";
        let approval = if guarded { "guarded" } else { "review" };
        let (prompt, developer_instructions) =
            account_runtime_harness_prompt(&config.adapter, user, system.to_string());
        let request = crate::routes::HarnessRunRequest {
            prompt,
            developer_instructions,
            images: Vec::new(),
            model: config.model.clone(),
            cwd: config.workspace.clone(),
            reasoning_effort: config
                .reasoning_effort
                .clone()
                .filter(|_| config.adapter != "opencode"),
            native_session_id: None,
            persist_session: Some(false),
            tool_approval_policy: Some(approval.into()),
            tool_approval_grant: false,
            interactive_tool_approval: false,
            plan_mode: guarded,
            allow_session_recovery: false,
            account_profile_id: Some(config.account_profile_id.clone()),
            milim_context: Some(json!({
                "tool_context": {
                    "workspace": config.workspace,
                    "privacy_mode": config.privacy,
                    "tool_approval_policy": approval,
                    "tool_approval_grant": false,
                    "interactive_tool_approval": false,
                    "plan_mode": guarded,
                },
                "memory_context": {},
                "tool_mode": "none",
                "enabled_tools": [],
                "skill_mode": "none",
                "enabled_skills": [],
            })),
        };
        let headers = canonical_harness_headers(state.config.port)?;
        let mut stream =
            crate::routes::account_harness_stream(state, &headers, &config.adapter, request)
                .map_err(|error| error.0)?;
        let mut content = String::new();
        while let Some(event) = stream.next().await {
            let value = serde_json::to_value(&event)
                .map_err(|error| Error::Other(format!("serialize harness event: {error}")))?;
            let message = || {
                value["message"]
                    .as_str()
                    .unwrap_or("account runtime failed")
                    .to_string()
            };
            match value["type"].as_str().unwrap_or_default() {
                "text_delta" => content.push_str(value["text"].as_str().unwrap_or_default()),
                "runtime_notice" if value["level"] == "error" => {
                    return Err(Error::Other(message()));
                }
                "turn_completed" => {
                    crate::routes::drain_harness_after_terminal(&config.adapter, stream);
                    return Ok(content);
                }
                _ if event.is_terminal() => return Err(Error::Other(message())),
                _ => {}
            }
        }
        Err(Error::Other(
            "account runtime ended without a terminal event".into(),
        ))
    }
}

fn decision_transcript(messages: &[Value]) -> String {
    messages
        .iter()
        .map(|message| {
            let role = match message["role"].as_str() {
                Some("assistant") => "Assistant",
                Some("system") => "System",
                _ => "User",
            };
            let content = message["content"].as_str().unwrap_or_default().trim();
            let mut clipped: String = content.chars().take(DECISION_MESSAGE_CHARS).collect();
            if clipped.len() < content.len() {
                clipped.push_str("...");
            }
            format!("{role}: {clipped}")
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Read a controller reply. Models wrap the JSON in prose or a code fence, so
/// this takes the first object that parses. Anything else blocks the goal:
/// an unreadable answer must not keep an unattended loop going.
fn parse_decision(raw: &str) -> (Decision, String, String) {
    let blocked = |reason: &str| (Decision::Blocked, reason.to_string(), String::new());
    let Some(value) = raw.match_indices('{').find_map(|(start, _)| {
        serde_json::Deserializer::from_str(&raw[start..])
            .into_iter::<Value>()
            .next()?
            .ok()
    }) else {
        return blocked("Goal decision was not valid JSON.");
    };
    let decision = match value["status"].as_str() {
        Some("continue") => Decision::Continue,
        Some("complete") => Decision::Complete,
        Some("blocked") => Decision::Blocked,
        _ => return blocked("Goal decision status was invalid."),
    };
    let text = |key: &str| value[key].as_str().unwrap_or_default().trim().to_string();
    let reason = Some(text("reason"))
        .filter(|reason| !reason.is_empty())
        .unwrap_or_else(|| "No reason provided.".into());
    (decision, reason, text("next"))
}

#[cfg(test)]
mod tests;
