//! Desktop background tasks own scheduling only. Every attempt is a normal
//! canonical turn, with the same thread lock, approvals and run limits.
use super::*;
use crate::AppState;
use serde_json::json;

const KEY: &str = "milim.desktopTasks.v1";

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    List,
    Add {
        id: String,
        thread: String,
        model: String,
        folder: String,
        prompt: String,
        priority: u8,
        check: Option<Check>,
        retries: u8,
    },
    Limit {
        limit: u8,
    },
    Priority {
        id: String,
        priority: u8,
    },
    Cancel {
        id: String,
    },
    Resume {
        id: String,
    },
    Clear,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum Check {
    #[serde(rename = "cargo test")]
    Cargo,
    #[serde(rename = "npm test")]
    Npm,
    #[serde(rename = "pnpm test")]
    Pnpm,
    #[serde(rename = "go test ./...")]
    Go,
    #[serde(rename = "git diff --check")]
    Git,
}

impl Check {
    fn command(self) -> &'static str {
        match self {
            Self::Cargo => "cargo test",
            Self::Npm => "npm test",
            Self::Pnpm => "pnpm test",
            Self::Go => "go test ./...",
            Self::Git => "git diff --check",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Queued,
    Running,
    Checking,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Clone, Serialize, Deserialize)]
struct Task {
    id: String,
    thread: String,
    model: String,
    folder: String,
    prompt: String,
    priority: u8,
    check: Option<Check>,
    retries: u8,
    status: Status,
    created: i64,
    attempts: Vec<Attempt>,
    boundaries: Value,
    detail: String,
    #[serde(skip)]
    stop: Option<watch::Sender<bool>>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Attempt {
    run_id: String,
    passed: Option<bool>,
    metrics: Option<Value>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Board {
    limit: u8,
    tasks: Vec<Task>,
    #[serde(skip)]
    stopping: bool,
}

impl Board {
    fn recover(&mut self) {
        self.limit = self.limit.clamp(1, 4);
        for task in &mut self.tasks {
            match task.status {
                Status::Running | Status::Checking => {
                    task.status = Status::Failed;
                    task.detail =
                        "Interrupted by restart. Inspect the chat before retrying.".into();
                }
                Status::Queued => task.status = Status::Paused,
                _ => {}
            }
        }
    }

    fn next(&self) -> Option<usize> {
        if self.stopping
            || self.tasks.iter().filter(|t| t.stop.is_some()).count() >= usize::from(self.limit)
        {
            return None;
        }
        self.tasks
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                t.status == Status::Queued
                    && !self.tasks.iter().any(|s| {
                        s.stop.is_some()
                            && (s.thread == t.thread
                                || (!t.folder.is_empty() && t.folder == s.folder))
                    })
            })
            .min_by_key(|(_, t)| (std::cmp::Reverse(t.priority), t.created))
            .map(|(i, _)| i)
    }

    fn task(&mut self, id: &str) -> Result<&mut Task> {
        self.tasks
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or_else(|| Error::NotFound("Task unavailable".into()))
    }
}

fn invalid(reason: &str) -> Error {
    Error::InvalidRequest(reason.to_string())
}

impl RunManager {
    fn edit_tasks<T>(&self, write: bool, edit: impl FnOnce(&mut Board) -> Result<T>) -> Result<T> {
        let mut slot = self
            .tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.is_none() {
            let mut board = match self.store.get_json(KEY)? {
                Some(raw) => {
                    serde_json::from_str(&raw).map_err(|_| invalid("Unable to read saved tasks"))?
                }
                None => Board {
                    limit: 2,
                    tasks: vec![],
                    stopping: false,
                },
            };
            board.recover();
            *slot = Some(board);
        }
        let board = slot.as_mut().unwrap();
        if !write {
            return edit(board);
        }
        let mut next = board.clone();
        let output = edit(&mut next)?;
        self.store.set_json(
            KEY,
            &serde_json::to_string(&next).map_err(|_| invalid("Could not save tasks"))?,
        )?;
        *board = next;
        Ok(output)
    }

    pub(super) fn task_is_active(&self, thread: &str) -> Result<bool> {
        self.edit_tasks(false, |board| {
            Ok(board
                .tasks
                .iter()
                .any(|task| task.thread == thread && task.stop.is_some()))
        })
    }

    pub(super) fn stop_desktop_tasks(&self) {
        if let Some(board) = self
            .tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_mut()
        {
            board.stopping = true;
            for task in &board.tasks {
                if let Some(stop) = &task.stop {
                    let _ = stop.send(true);
                }
            }
        }
    }

    fn task_context(&self, thread: &str, check: Option<Check>) -> Result<(String, String, Value)> {
        let session = self
            .store
            .control_thread(thread)?
            .ok_or_else(|| invalid("Chat no longer exists"))?;
        let value: Value =
            serde_json::from_str(&session.session_json).map_err(|_| invalid("Cannot read chat"))?;
        let settings = &value["settings"];
        if !value["archivedAt"].is_null()
            || !value["worker"].is_null()
            || settings["planMode"] == true
            || settings["activeAgentId"]
                .as_str()
                .is_some_and(|id| !id.is_empty())
            || matches!(
                settings["goal"]["status"].as_str(),
                Some("running" | "waiting_for_worker_approval")
            )
            || self.goal_is_running(thread)
        {
            return Err(invalid(
                "Use an unarchived regular chat outside Plan or Goal mode.",
            ));
        }
        let model = settings["model"].as_str().unwrap_or_default().trim();
        if model.is_empty() {
            return Err(invalid("Choose a model first."));
        }
        let folder = settings["folder"].as_str().unwrap_or_default().trim();
        if check.is_some()
            && (folder.is_empty()
                || settings["sandbox"] == true
                || settings["toolApproval"] == "guarded")
        {
            return Err(invalid(
                "Host checks require a project folder outside Sandbox and Guarded modes.",
            ));
        }
        let boundaries = json!({
            "approval": settings["toolApproval"].as_str().unwrap_or("review"),
            "privacy": settings["privacy"].as_str().unwrap_or("off"),
            "sandbox": settings["sandbox"] == true,
            "computerUse": settings["computerUse"] == true,
            "accounts": settings["accountProfiles"],
        });
        Ok((model.to_owned(), folder.to_owned(), boundaries))
    }

    pub fn desktop_tasks(self: &Arc<Self>, state: AppState, action: Action) -> Result<Value> {
        let _guard = self.mutation_guard()?;
        let change = !matches!(action, Action::List);
        self.edit_tasks(change, |board| {
            if board.stopping {
                return Err(invalid("Desktop shutting down"));
            }
            match action {
                Action::List => {}
                Action::Add {
                    id,
                    thread,
                    model,
                    folder,
                    prompt,
                    priority,
                    check,
                    retries,
                } => {
                    if board.tasks.iter().any(|t| t.id == id) {
                        return Ok(());
                    }
                    if Uuid::parse_str(&id).is_err()
                        || prompt.trim().is_empty()
                        || prompt.len() > 32_000
                        || retries > 2
                        || priority > 2
                        || (check.is_none() && retries > 0)
                    {
                        return Err(invalid("Invalid task, priority or retry budget."));
                    }
                    if board.tasks.len() >= 100 {
                        return Err(invalid("Clear finished tasks before adding more."));
                    }
                    let (current, workspace, boundaries) = self.task_context(&thread, check)?;
                    if current != model || workspace != folder {
                        return Err(invalid("Workspace or model changed. Reopen Tasks."));
                    }
                    board.tasks.push(Task {
                        id,
                        thread,
                        model,
                        folder,
                        prompt,
                        priority,
                        check,
                        retries,
                        status: Status::Queued,
                        created: now_ms(),
                        boundaries,
                        attempts: vec![],
                        detail: String::new(),
                        stop: None,
                    });
                }
                Action::Limit {
                    limit: limit @ 1..=4,
                } => board.limit = limit,
                Action::Priority {
                    id,
                    priority: priority @ 0..=2,
                } => {
                    let task = board.task(&id)?;
                    if task.status != Status::Queued {
                        return Err(invalid("This task has already started."));
                    }
                    task.priority = priority;
                }
                Action::Cancel { id } => {
                    let task = board.task(&id)?;
                    if let Some(stop) = &task.stop {
                        let _ = stop.send(true);
                    } else if matches!(task.status, Status::Paused | Status::Queued) {
                        task.status = Status::Cancelled;
                    }
                }
                Action::Resume { id } => {
                    let task = board.task(&id)?;
                    if task.status != Status::Paused {
                        return Err(invalid("Only paused tasks can resume."));
                    }
                    task.status = Status::Queued;
                    task.detail.clear();
                }
                Action::Clear => board.tasks.retain(|t| {
                    matches!(t.status, Status::Queued | Status::Paused) || t.stop.is_some()
                }),
                _ => return Err(invalid("Invalid limit or priority")),
            }
            Ok(())
        })?;
        if change {
            self.dispatch_tasks(state)?;
        }
        self.edit_tasks(false, |board| Ok(json!(board)))
    }

    fn dispatch_tasks(self: &Arc<Self>, state: AppState) -> Result<()> {
        while self.edit_tasks(false, |board| Ok(board.next().is_some()))? {
            let Some((task, stop)) = self.edit_tasks(true, |board| {
                let Some(i) = board.next() else {
                    return Ok(None);
                };
                let task = &mut board.tasks[i];
                task.status = Status::Running;
                let (tx, rx) = watch::channel(false);
                task.stop = Some(tx);
                Ok(Some((task.clone(), rx)))
            })?
            else {
                break;
            };
            let manager = self.clone();
            let state = state.clone();
            tokio::spawn(async move {
                let result = manager.run_task(&state, &task, stop).await;
                let saved = manager.edit_tasks(true, |board| {
                    let current = board.task(&task.id)?;
                    let cancelled = current.stop.take().is_some_and(|s| *s.borrow());
                    current.status = if cancelled {
                        Status::Cancelled
                    } else {
                        match result {
                            Ok(status) => status,
                            Err(err) => {
                                current.detail = err.to_string();
                                Status::Failed
                            }
                        }
                    };
                    if current.status != Status::Completed {
                        for queued in &mut board.tasks {
                            if queued.thread == task.thread && queued.status == Status::Queued {
                                queued.status = Status::Paused;
                                queued.detail =
                                    "Previous task stopped. Review the chat before resuming."
                                        .into();
                            }
                        }
                    }
                    Ok(())
                });
                if let Err(error) = saved.and_then(|_| manager.dispatch_tasks(state)) {
                    tracing::error!("Could not advance task queue: {error}");
                }
            });
        }
        Ok(())
    }

    fn ensure_task_context(&self, task: &Task, previous: Option<&str>) -> Result<()> {
        let (model, folder, boundaries) = self.task_context(&task.thread, task.check)?;
        if model != task.model || folder != task.folder || boundaries != task.boundaries {
            return Err(invalid(
                "The chat model, permissions or workspace changed. Review the task before resubmitting.",
            ));
        }
        if self.pending_user_decision(&task.thread)?.is_some()
            || !self
                .store
                .control_queued_turns(Some(&task.thread))?
                .is_empty()
            || self
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(&task.thread)
        {
            return Err(invalid(
                "The chat needs attention or has another turn. Open it before resubmitting.",
            ));
        }
        if let Some(id) = previous {
            if self.last_run_id_in_timeline(&task.thread)?.as_deref() != Some(id) {
                return Err(invalid(
                    "Another turn took over the chat. Check the conversation.",
                ));
            }
        }
        Ok(())
    }

    async fn run_task(
        self: &Arc<Self>,
        state: &AppState,
        task: &Task,
        mut stop: watch::Receiver<bool>,
    ) -> Result<Status> {
        let _admission = self.mutation_guard()?;
        let mut prompt = task.prompt.clone();
        let mut previous = None;
        for attempt in 0..=task.retries {
            // A foreground turn might have started while the task waited for a slot.
            // Leave the thread lock available for its approvals and shutdown.
            while previous.is_none()
                && self
                    .active
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .contains_key(&task.thread)
            {
                if *stop.borrow() {
                    return Ok(Status::Cancelled);
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            let run_id = {
                let lease = self.lock_for_thread(&task.thread);
                let _thread = lease.lock().await;
                if *stop.borrow() {
                    return Ok(Status::Cancelled);
                }
                self.ensure_task_context(task, previous.as_deref())?;
                let command = ControlCommandV1 {
                    command_id: format!("task-{}-{attempt}", task.id),
                    kind: ControlCommandKindV1::TurnSend,
                    thread_id: Some(task.thread.clone()),
                    expected_revision: None,
                    payload: json!({"text": prompt}),
                    confirmation_token: None,
                };
                self.accept_turn(state.clone(), &command)
                    .await?
                    .run_id
                    .ok_or_else(|| invalid("Task did not start"))?
            };
            self.edit_tasks(true, |board| {
                let task = board.task(&task.id)?;
                task.status = Status::Running;
                task.attempts.push(Attempt {
                    run_id: run_id.clone(),
                    passed: None,
                    metrics: None,
                });
                Ok(())
            })?;
            while self.run_is_active(&task.thread, &run_id) {
                if *stop.borrow() {
                    let active = self
                        .active
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(run) = active.get(&task.thread).filter(|r| r.run_id == run_id) {
                        let _ = run.stop.send(true);
                    }
                }
                tokio::select! {
                    _ = stop.changed() => (),
                    _ = tokio::time::sleep(Duration::from_millis(300)) => (),
                }
            }
            let run = self
                .store
                .control_run(&run_id)?
                .ok_or_else(|| invalid("Run unavailable"))?;
            if *stop.borrow() || run.status == "cancelled" {
                return Ok(Status::Cancelled);
            }
            if run.status != "completed" {
                return Err(invalid("Turn failed. Open the chat for details."));
            }
            let page = self.store.session_messages_page(&task.thread, None, 8)?;
            let reply = page
                .messages
                .iter()
                .rev()
                .find(|m| m["role"] == "assistant" && m["runId"] == run_id)
                .ok_or_else(|| invalid("No final reply available. Inspect the chat."))?;
            if reply["interruption"].is_string() {
                return Err(invalid(
                    "Turn interrupted. Inspect the chat before continuing.",
                ));
            }
            let metrics = reply.get("metrics").cloned();
            self.edit_tasks(true, |board| {
                let current = board.task(&task.id)?;
                current.attempts.last_mut().unwrap().metrics = metrics;
                if task.check.is_some() {
                    current.status = Status::Checking;
                }
                Ok(())
            })?;
            self.ensure_task_context(task, Some(&run_id))?;
            let Some(check) = task.check else {
                return Ok(Status::Completed);
            };
            let command = check.command();
            if *stop.borrow() {
                return Ok(Status::Cancelled);
            }
            let (passed, output) = tokio::select! {
                _ = stop.changed() => return Ok(Status::Cancelled),
                result = crate::user_hooks::project_check(command, task.folder.as_ref()) => result.map_err(Error::Other)?,
            };
            self.ensure_task_context(task, Some(&run_id))?;
            let detail = if passed {
                format!("{command} passed")
            } else {
                let snippet = state.privacy.redact_text(&output).text;
                format!(
                    "{command} failed\n{}",
                    snippet.chars().take(1600).collect::<String>()
                )
            };
            self.edit_tasks(true, |board| {
                let current = board.task(&task.id)?;
                current.attempts.last_mut().unwrap().passed = Some(passed);
                current.detail = detail;
                Ok(())
            })?;
            if passed {
                return Ok(Status::Completed);
            }
            // Keep test logs local. The agent can reproduce through the normal tool gate.
            prompt = format!("The project check `{command}` failed after your last change. Reproduce the failure, diagnose it and fix the implementation without weakening the check. I will run it again.");
            previous = Some(run_id);
        }
        Ok(Status::Failed)
    }
}
