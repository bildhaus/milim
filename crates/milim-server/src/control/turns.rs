//! Turn lifecycle: acceptance, steering, regeneration, the server-owned run
//! task, completion, and stop.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use milim_control_contract::{
    ControlAttachmentV1, ControlCommandKindV1, ControlCommandResultV1, ControlCommandStatusV1,
    ControlCommandV1, FrozenRunConfigV1, UserDecisionResponseV1, UserDecisionStatusV1,
};
use milim_core::{Error, Result};
use milim_storage::{
    ControlInboxRecord, ControlQueuedTurnRecord, ControlRunRecord, ControlThreadRecord,
};
use serde_json::{json, Value};
use tokio::sync::watch;
use uuid::Uuid;

use super::attachments::validate_control_attachments;
use super::commands::{required_payload_string, required_thread_id};
use super::journal::RunJournal;
use super::linked_threads::mailbox_context_from_record;
use super::preview_runtime::{preview_runtime_from_payload, sanitize_managed_preview_runtime};
use super::run_config::{resolve_frozen_config, thread_agent_id};
use super::views::{run_snapshot, thread_summary};
use super::{
    now_ms, AcceptedTurnV1, ActiveRun, RunManager, RunOutcome, ThreadPatch, TurnSendPayloadV1,
};
use crate::AppState;

/// Prefix of the id the renderer assigns to an assistant turn it projects
/// purely from stream events (a run that persisted no assistant message).
const STREAM_PLACEHOLDER_PREFIX: &str = "control-stream-";

impl RunManager {
    pub(super) async fn accept_turn(
        self: &Arc<Self>,
        state: AppState,
        command: &ControlCommandV1,
    ) -> Result<ControlCommandResultV1> {
        let thread_id = required_thread_id(command)?.to_string();
        let mut payload: TurnSendPayloadV1 = serde_json::from_value(command.payload.clone())
            .map_err(|error| {
                Error::InvalidRequest(format!("invalid turn.send payload: {error}"))
            })?;
        if let Some(run_id) = payload.worker_run_id.as_deref() {
            if payload.answers_decision.is_some()
                || payload.review_from_model.is_some()
                || payload.replace_message_id.is_some()
            {
                return Err(Error::InvalidRequest(
                    "worker_run_id cannot be combined with another kind of turn".into(),
                ));
            }
            payload.text = self.worker_run_results(&state, &thread_id, run_id)?;
            payload.display_text = Some("Continue with the Worker results".into());
        }
        if payload.text.trim().is_empty() && payload.attachments.is_empty() {
            return Err(Error::InvalidRequest(
                "turn.send requires text or at least one attachment".into(),
            ));
        }
        if payload
            .client_message_id
            .as_ref()
            .is_some_and(|id| id.trim().is_empty() || id.chars().count() > 200)
        {
            return Err(Error::InvalidRequest(
                "client_message_id must contain 1 to 200 characters".into(),
            ));
        }
        if payload.review_from_model.as_ref().is_some_and(|model| {
            model.trim().is_empty() || model.len() > 1024 || payload.answers_decision.is_some()
        }) {
            return Err(Error::InvalidRequest(
                "review_from_model requires a model ID and cannot answer a decision".into(),
            ));
        }
        validate_control_attachments(&payload.attachments)?;
        let mut thread = self
            .store
            .control_thread(&thread_id)?
            .ok_or_else(|| Error::NotFound(format!("thread {thread_id}")))?;
        if let Some(expected) = command.expected_revision {
            if expected != thread.revision {
                return Err(Error::InvalidRequest(format!(
                    "thread revision conflict: expected {expected}, current {}",
                    thread.revision
                )));
            }
        }
        let answered = match payload.answers_decision.as_ref() {
            Some(answer) => match self.answerable_user_decision(&thread_id, answer)? {
                Some(pending) => Some((answer.response, pending)),
                None => {
                    return Ok(ControlCommandResultV1 {
                        command_id: command.command_id.clone(),
                        status: ControlCommandStatusV1::Conflict,
                        thread_id: Some(thread_id),
                        revision: Some(thread.revision),
                        run_id: None,
                        queue_id: None,
                        confirmation_token: None,
                        message: Some(
                            "This decision was already answered or is no longer pending.".into(),
                        ),
                        data: json!({ "decision_id": answer.decision_id }),
                    });
                }
            },
            None => None,
        };
        if matches!(answered, Some((UserDecisionResponseV1::ApprovePlan, _))) {
            // An approved plan is implemented outside plan mode, whichever
            // client approved it.
            self.patch_thread(
                &ControlCommandV1 {
                    command_id: format!("{}:plan-approved", command.command_id),
                    kind: ControlCommandKindV1::ThreadSetExecutionSettings,
                    thread_id: Some(thread_id.clone()),
                    expected_revision: None,
                    payload: json!({ "plan_mode": false }),
                    confirmation_token: None,
                },
                ThreadPatch::Execution,
            )?;
            thread = self
                .store
                .control_thread(&thread_id)?
                .ok_or_else(|| Error::NotFound(format!("thread {thread_id}")))?;
        }
        let mut config =
            self.resolve_turn_config(&state, &thread, payload.attachments, "sending")?;
        config.plan_mode |= payload.review_from_model.is_some();
        if payload.worker_run_id.is_some() {
            config.delegation_policy = "off".into();
        }
        if let Some(message_id) = payload.replace_message_id.as_deref() {
            self.truncate_from_message(&thread_id, message_id)?;
        }
        let accepted = AcceptedTurnV1 {
            text: payload.text,
            client_message_id: payload.client_message_id,
            display_text: payload.display_text,
            config,
            append_user: payload.worker_run_id.is_none(),
            mailbox_origin: None,
            mailbox_context: Vec::new(),
            preview_runtime: sanitize_managed_preview_runtime(payload.preview_runtime),
            answers_decision: payload.answers_decision,
            review_from_model: payload.review_from_model,
            unattended: payload.unattended,
            worker_run_id: payload.worker_run_id,
        };
        if let Some((response, pending)) = answered.as_ref() {
            self.resolve_user_decision(
                &thread_id,
                pending,
                UserDecisionStatusV1::Answered,
                Some(*response),
                Some(&command.command_id),
            )?;
        }
        let busy = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(&thread_id);
        if busy {
            let queue_id = Uuid::new_v4().to_string();
            self.store.control_enqueue_turn(&ControlQueuedTurnRecord {
                id: queue_id.clone(),
                thread_id: thread_id.clone(),
                command_id: command.command_id.clone(),
                request_json: serde_json::to_string(&accepted)
                    .map_err(|error| Error::Other(format!("serialize accepted turn: {error}")))?,
                accepted_at_ms: now_ms(),
            })?;
            self.emit(
                "turn.queued",
                Some(&thread_id),
                Some(&thread.epoch),
                None,
                json!({ "queue_id": queue_id, "command_id": command.command_id }),
            );
            return Ok(ControlCommandResultV1 {
                command_id: command.command_id.clone(),
                status: ControlCommandStatusV1::Queued,
                thread_id: Some(thread_id),
                revision: Some(thread.revision),
                run_id: None,
                queue_id: Some(queue_id),
                confirmation_token: None,
                message: None,
                data: Value::Null,
            });
        }
        let run_id = self.start_turn(state, thread_id.clone(), accepted)?;
        let (run_capabilities, native_session_id, revision) =
            self.launched_run_details(&thread_id, &run_id);
        Ok(ControlCommandResultV1 {
            command_id: command.command_id.clone(),
            status: ControlCommandStatusV1::Accepted,
            thread_id: Some(thread_id),
            revision,
            run_id: Some(run_id),
            queue_id: None,
            confirmation_token: None,
            message: None,
            data: json!({
                "capabilities": run_capabilities,
                "native_session_id": native_session_id,
            }),
        })
    }

    /// What an accepted-turn result reports about the run it just launched:
    /// its capabilities, native session, and the thread revision. The run is
    /// already going, so a failed read here leaves a detail empty instead of
    /// failing the command; a failed command would invite a retry that sends
    /// the same turn twice.
    fn launched_run_details(
        &self,
        thread_id: &str,
        run_id: &str,
    ) -> (
        Option<milim_control_contract::RunCapabilitiesV1>,
        Option<String>,
        Option<u64>,
    ) {
        let run = self
            .store
            .control_run(run_id)
            .ok()
            .flatten()
            .and_then(|run| run_snapshot(run).ok());
        let revision = self
            .store
            .control_thread(thread_id)
            .ok()
            .flatten()
            .map(|thread| thread.revision);
        (
            run.as_ref().map(|run| run.capabilities.clone()),
            run.and_then(|run| run.config.native_session_id),
            revision,
        )
    }

    pub(super) fn steer_turn(
        &self,
        state: &AppState,
        command: &ControlCommandV1,
    ) -> Result<ControlCommandResultV1> {
        let thread_id = required_thread_id(command)?.to_string();
        let requested_run_id = required_payload_string(&command.payload, "run_id")?;
        let payload: TurnSendPayloadV1 =
            serde_json::from_value(command.payload.clone()).map_err(|error| {
                Error::InvalidRequest(format!("invalid turn.steer payload: {error}"))
            })?;
        if payload.text.trim().is_empty() && payload.attachments.is_empty() {
            return Err(Error::InvalidRequest(
                "turn.steer requires text or at least one attachment".into(),
            ));
        }
        validate_control_attachments(&payload.attachments)?;
        {
            let active = self
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(run) = active.get(&thread_id) else {
                return Err(Error::InvalidRequest("thread has no active turn".into()));
            };
            if run.run_id != requested_run_id {
                return Err(Error::InvalidRequest(
                    "turn.steer run_id does not match the active run".into(),
                ));
            }
            if !run.steering {
                return Err(Error::InvalidRequest(
                    "active runtime does not support steering".into(),
                ));
            }
        }
        let thread = self
            .store
            .control_thread(&thread_id)?
            .ok_or_else(|| Error::NotFound(format!("thread {thread_id}")))?;
        let accepted = AcceptedTurnV1 {
            text: payload.text,
            client_message_id: payload.client_message_id,
            display_text: payload.display_text,
            config: resolve_frozen_config(state, &self.store, &thread, payload.attachments)?,
            append_user: true,
            mailbox_origin: None,
            mailbox_context: Vec::new(),
            preview_runtime: sanitize_managed_preview_runtime(payload.preview_runtime),
            answers_decision: None,
            review_from_model: None,
            unattended: false,
            worker_run_id: None,
        };
        let inbox_id = Uuid::new_v4().to_string();
        self.store.control_put_inbox(&ControlInboxRecord {
            id: inbox_id.clone(),
            thread_id: thread_id.clone(),
            target_run_id: Some(requested_run_id.clone()),
            command_id: Some(command.command_id.clone()),
            kind: "steer".into(),
            state: "pending".into(),
            payload_json: serde_json::to_string(&accepted)
                .map_err(|error| Error::Other(format!("serialize steering input: {error}")))?,
            created_at_ms: now_ms(),
            claimed_at_ms: None,
            resolved_at_ms: None,
        })?;
        self.emit(
            "turn.inbox_updated",
            Some(&thread_id),
            Some(&thread.epoch),
            None,
            json!({ "inbox_id": inbox_id, "kind": "steer", "state": "pending" }),
        );
        Ok(ControlCommandResultV1 {
            command_id: command.command_id.clone(),
            status: ControlCommandStatusV1::Accepted,
            thread_id: Some(thread_id),
            revision: Some(thread.revision),
            run_id: Some(requested_run_id),
            queue_id: None,
            confirmation_token: None,
            message: None,
            data: json!({ "inbox_id": inbox_id }),
        })
    }

    pub(super) async fn regenerate_turn(
        self: &Arc<Self>,
        state: AppState,
        command: &ControlCommandV1,
        delegation_policy: Option<&str>,
    ) -> Result<ControlCommandResultV1> {
        let thread_id = required_thread_id(command)?.to_string();
        if self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(&thread_id)
        {
            return Err(Error::InvalidRequest(
                "stop the active turn before regenerating".into(),
            ));
        }
        let thread = self
            .store
            .control_thread(&thread_id)?
            .ok_or_else(|| Error::NotFound(format!("thread {thread_id}")))?;
        if let Some(expected) = command.expected_revision {
            if expected != thread.revision {
                return Err(Error::InvalidRequest(format!(
                    "thread revision conflict: expected {expected}, current {}",
                    thread.revision
                )));
            }
        }
        let messages = self
            .store
            .control_messages(&thread_id)?
            .into_iter()
            .filter_map(|raw| serde_json::from_str::<Value>(&raw).ok())
            .collect::<Vec<_>>();
        let user_index = messages
            .iter()
            .rposition(|message| {
                message.get("role").and_then(Value::as_str) == Some("user")
                    || super::worker_results::joined_worker_run(message).is_some()
            })
            .ok_or_else(|| Error::InvalidRequest("thread has no user turn to regenerate".into()))?;
        let user = &messages[user_index];
        let text = user
            .get("promptContent")
            .or_else(|| user.get("content"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let display_text = user
            .get("content")
            .and_then(Value::as_str)
            .map(str::to_string);
        let attachments = user
            .get("attachments")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|error| Error::Other(format!("stored attachments are invalid: {error}")))?
            .unwrap_or_default();
        // Only the reply to the last user turn is replaced: an earlier turn's
        // reply (when the last run saved none) and a `/compact` checkpoint
        // row are kept.
        if let Some(assistant_id) = messages[user_index + 1..]
            .iter()
            .rev()
            .find(|message| {
                message.get("role").and_then(Value::as_str) == Some("assistant")
                    && message.get("compaction").is_none_or(Value::is_null)
            })
            .and_then(|message| message.get("id"))
            .and_then(Value::as_str)
        {
            if self
                .store
                .control_delete_message(&thread_id, assistant_id)?
            {
                self.persist_and_emit(
                    &thread_id,
                    None,
                    "message_deleted",
                    json!({ "message_id": assistant_id, "reason": "regenerate" }),
                )?;
            }
        }
        // A failed or cancelled run that produced no output (or ran on an
        // account runtime) persists no assistant message; the renderer shows
        // its error from stream events under a placeholder id. Retire that
        // placeholder too so the regenerated reply replaces it after reload.
        if let Some(last_run_id) = self.last_run_id_in_timeline(&thread_id)? {
            let has_assistant = messages.iter().any(|message| {
                message.get("role").and_then(Value::as_str) == Some("assistant")
                    && message.get("runId").and_then(Value::as_str) == Some(last_run_id.as_str())
            });
            if !has_assistant {
                self.persist_and_emit(
                    &thread_id,
                    None,
                    "message_deleted",
                    json!({
                        "message_id": stream_placeholder_message_id(&last_run_id),
                        "reason": "regenerate",
                    }),
                )?;
            }
        }
        let mut config = resolve_frozen_config(&state, &self.store, &thread, attachments)?;
        config.linked_thread_grants = self.freeze_linked_thread_grants(&thread_id)?;
        if let Some(policy) = delegation_policy {
            config.delegation_policy = policy.to_string();
        } else if user.get("role").and_then(Value::as_str) != Some("user") {
            // Joined Worker results are answered without delegating again.
            config.delegation_policy = "off".into();
        }
        if config.agent.is_none() {
            if let Some(agent_id) = thread_agent_id(&thread) {
                return Err(Error::InvalidRequest(format!(
                    "thread is bound to missing Agent {agent_id}; replace or clear the binding before regenerating"
                )));
            }
        }
        let review_from_model = user
            .get("reviewFromModel")
            .and_then(Value::as_str)
            .map(str::to_owned);
        config.plan_mode |= review_from_model.is_some();
        let accepted = AcceptedTurnV1 {
            text,
            client_message_id: None,
            display_text,
            config,
            append_user: false,
            mailbox_origin: None,
            mailbox_context: Vec::new(),
            preview_runtime: preview_runtime_from_payload(&command.payload)?,
            answers_decision: None,
            review_from_model,
            unattended: false,
            worker_run_id: None,
        };
        let run_id = self.start_turn(state, thread_id.clone(), accepted)?;
        let (run_capabilities, native_session_id, revision) =
            self.launched_run_details(&thread_id, &run_id);
        Ok(ControlCommandResultV1 {
            command_id: command.command_id.clone(),
            status: ControlCommandStatusV1::Accepted,
            thread_id: Some(thread_id.clone()),
            revision,
            run_id: Some(run_id),
            queue_id: None,
            confirmation_token: None,
            message: None,
            data: json!({
                "regenerated": true,
                "capabilities": run_capabilities,
                "native_session_id": native_session_id,
            }),
        })
    }

    /// Resolve the thread's current settings into the config a turn runs
    /// with. `action` names what a missing Agent binding blocks.
    pub(super) fn resolve_turn_config(
        &self,
        state: &AppState,
        thread: &ControlThreadRecord,
        attachments: Vec<ControlAttachmentV1>,
        action: &str,
    ) -> Result<FrozenRunConfigV1> {
        let mut config = resolve_frozen_config(state, &self.store, thread, attachments)?;
        config.linked_thread_grants = self.freeze_linked_thread_grants(&thread.id)?;
        if config.agent.is_none() {
            if let Some(agent_id) = thread_agent_id(thread) {
                return Err(Error::InvalidRequest(format!(
                    "thread is bound to missing Agent {agent_id}; replace or clear the binding before {action}"
                )));
            }
        }
        Ok(config)
    }

    /// The run id of the most recent run recorded in a thread's timeline.
    pub(super) fn last_run_id_in_timeline(&self, thread_id: &str) -> Result<Option<String>> {
        let Some(page) = self
            .store
            .control_timeline_page(thread_id, None, None, true, 100)?
        else {
            return Ok(None);
        };
        Ok(page
            .items
            .iter()
            .rev()
            .find(|item| item.item_type == "run_status")
            .and_then(|item| item.run_id.clone()))
    }

    /// Whether `message_id` names the renderer's stream placeholder for a
    /// finished run that belongs to `thread_id`.
    pub(super) fn is_stream_placeholder_for_thread(
        &self,
        thread_id: &str,
        message_id: &str,
    ) -> Result<bool> {
        let Some(run_id) = message_id.strip_prefix(STREAM_PLACEHOLDER_PREFIX) else {
            return Ok(false);
        };
        Ok(self
            .store
            .control_run(run_id)?
            .is_some_and(|run| run.thread_id == thread_id && run.completed_at_ms.is_some()))
    }

    pub(super) fn start_turn(
        self: &Arc<Self>,
        state: AppState,
        thread_id: String,
        mut accepted: AcceptedTurnV1,
    ) -> Result<String> {
        let _admission = self.mutation_guard()?;
        if let Some(origin) = accepted.mailbox_origin.as_ref() {
            let target = self
                .store
                .control_thread(&thread_id)?
                .ok_or_else(|| Error::NotFound(format!("thread {thread_id}")))?;
            if thread_summary(&target, false, 0)?.archived_at_ms.is_some() {
                self.fail_mailbox_exchange_by_id(
                    &origin.exchange_id,
                    "The linked destination was archived before its queued turn could start.",
                )?;
                return Err(Error::InvalidRequest(
                    "linked destination is archived".into(),
                ));
            }
        }
        if self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(&thread_id)
        {
            return Err(Error::InvalidRequest(
                "thread already has an active turn".into(),
            ));
        }
        self.refresh_native_session_for_start(&thread_id, &mut accepted.config)?;
        let run_id = Uuid::new_v4().to_string();
        let (stop, stop_rx) = watch::channel(false);
        {
            let mut active = self
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if active.contains_key(&thread_id) {
                return Err(Error::InvalidRequest(
                    "thread already has an active turn".into(),
                ));
            }
            active.insert(
                thread_id.clone(),
                ActiveRun {
                    run_id: run_id.clone(),
                    review_from_model: accepted.review_from_model.clone(),
                    steering: accepted.config.agent.is_some()
                        || accepted.config.adapter == "provider",
                    stop,
                },
            );
        }
        let mut claimed_mail = Vec::new();
        if let Err(error) = self.launch_turn(
            state,
            thread_id.clone(),
            run_id.clone(),
            accepted,
            stop_rx,
            &mut claimed_mail,
        ) {
            self.abandon_unlaunched_run(&thread_id, &run_id, &claimed_mail, &error);
            return Err(error);
        }
        Ok(run_id)
    }

    /// Record an accepted run and spawn its task. The caller has already
    /// reserved the thread's active slot for `run_id`. The linked-thread
    /// replies the run claims are left in `claimed_mail`, so a caller whose
    /// launch fails can hand them back.
    fn launch_turn(
        self: &Arc<Self>,
        state: AppState,
        thread_id: String,
        run_id: String,
        mut accepted: AcceptedTurnV1,
        stop_rx: watch::Receiver<bool>,
        claimed_mail: &mut Vec<milim_storage::ControlMailboxRecord>,
    ) -> Result<()> {
        *claimed_mail = self
            .store
            .control_claim_mailbox_replies(&thread_id, &run_id, 20)?;
        accepted.config.claimed_mailbox_ids =
            claimed_mail.iter().map(|item| item.id.clone()).collect();
        accepted.mailbox_context = claimed_mail
            .iter()
            .filter_map(mailbox_context_from_record)
            .collect();
        let now = now_ms();
        let run_record = ControlRunRecord {
            id: run_id.clone(),
            thread_id: thread_id.clone(),
            status: "accepted".into(),
            adapter: accepted.config.adapter.clone(),
            request_json: serde_json::to_string(&accepted)
                .map_err(|error| Error::Other(format!("serialize run snapshot: {error}")))?,
            agent_snapshot_json: accepted
                .config
                .agent
                .as_ref()
                .map(serde_json::to_string)
                .transpose()
                .map_err(|error| Error::Other(format!("serialize Agent snapshot: {error}")))?,
            native_session_json: accepted
                .config
                .native_session_id
                .as_ref()
                .map(|value| json!({ "id": value }).to_string()),
            created_at_ms: now,
            updated_at_ms: now,
            completed_at_ms: None,
            error_json: None,
        };
        self.store.control_put_run(&run_record)?;
        if let Some(origin) = accepted.mailbox_origin.as_ref() {
            if let Some(mut exchange) = self.store.control_mailbox(&origin.exchange_id)? {
                exchange.status = "running".into();
                exchange.target_run_id = Some(run_id.clone());
                exchange.updated_at_ms = now_ms();
                self.store.control_put_mailbox(&exchange)?;
                let _ = self.persist_and_emit(
                    &exchange.origin_thread_id,
                    exchange.origin_run_id.as_deref(),
                    "mailbox_running",
                    json!({
                        "exchange_id": exchange.id,
                        "target_thread_id": exchange.target_thread_id,
                        "target_run_id": run_id,
                        "status": "running",
                    }),
                );
                self.emit(
                    "mailbox.running",
                    Some(&thread_id),
                    None,
                    None,
                    json!({ "exchange_id": origin.exchange_id, "run_id": run_id }),
                );
            }
        }
        for exchange in claimed_mail.iter() {
            let _ = self.persist_and_emit(
                &thread_id,
                Some(&run_id),
                "mailbox_reply_consumed",
                json!({
                    "exchange_id": exchange.id,
                    "target_thread_id": exchange.target_thread_id,
                    "status": exchange.status,
                }),
            );
        }
        let journal = RunJournal {
            store: self.store.clone(),
            privacy: state.privacy.clone(),
            privacy_mode: crate::privacy::PrivacyMode::parse(&accepted.config.privacy),
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            sent_step: Default::default(),
            request_index: Default::default(),
        };
        journal.commit_composition(&accepted)?;
        // Any other turn closes a decision the user left unanswered.
        self.supersede_pending_user_decision(&thread_id)?;
        if accepted.append_user {
            let user_message_id = accepted
                .client_message_id
                .clone()
                .unwrap_or_else(|| Uuid::new_v4().to_string());
            let mut user_message = json!({
                "id": user_message_id,
                "role": "user",
                "content": accepted.display_text.as_deref().unwrap_or(&accepted.text),
                "promptContent": accepted.text,
                "attachments": accepted.config.attachments,
                "runId": run_id,
                "mailboxOrigin": accepted.mailbox_origin.clone(),
            });
            if let Some(answer) = accepted.answers_decision.as_ref() {
                user_message["answersDecision"] = json!(answer);
            }
            if let Some(model) = accepted.review_from_model.as_ref() {
                user_message["reviewFromModel"] = json!(model);
            }
            if accepted.client_message_id.is_some() {
                self.persist_adopted_message_and_event(
                    &thread_id,
                    &run_id,
                    user_message,
                    "accepted_input_projected",
                    json!({"source": "turn.send", "adopted_optimistic_message": true}),
                )?;
            } else {
                self.persist_message_and_event(
                    &thread_id,
                    &run_id,
                    user_message,
                    None,
                    "accepted_input_projected",
                    json!({"source": "turn.send"}),
                )?;
            }
        }
        if let Some(worker_run_id) = accepted.worker_run_id.as_ref() {
            self.persist_message_and_event(
                &thread_id,
                &run_id,
                json!({
                    "id": Uuid::new_v4().to_string(),
                    "role": "system",
                    "content": accepted.text,
                    "workerRunId": worker_run_id,
                    "runId": run_id,
                }),
                None,
                "worker_results_joined",
                json!({ "worker_run_id": worker_run_id }),
            )?;
        }
        let guard = RunTaskGuard::new(self.clone(), state.clone(), &thread_id, &run_id);
        let manager = self.clone();
        tokio::spawn(async move {
            manager
                .run_turn(state, thread_id, run_id, accepted, stop_rx, guard)
                .await;
        });
        Ok(())
    }

    /// Undo a run whose task never started, so it neither keeps the thread
    /// busy, stays listed as an active run, nor keeps the linked-thread
    /// replies it claimed from the turn that does run next.
    fn abandon_unlaunched_run(
        &self,
        thread_id: &str,
        run_id: &str,
        claimed_mail: &[milim_storage::ControlMailboxRecord],
        error: &Error,
    ) {
        self.release_active_run(thread_id, run_id);
        for exchange in claimed_mail {
            let mut released = exchange.clone();
            released.consumed_at_ms = None;
            if let Err(error) = self.store.control_put_mailbox(&released) {
                tracing::error!(
                    thread_id,
                    run_id,
                    exchange_id = %exchange.id,
                    "a linked-thread reply claimed by a run that never started could not be \
                     released: {error}"
                );
            }
        }
        let run = match self.store.control_run(run_id) {
            Ok(run) => run,
            Err(store_error) => {
                // The orphan sweep finishes a record this could not reach.
                tracing::error!(
                    thread_id,
                    run_id,
                    "a run that never started could not be read to mark it failed: {store_error}"
                );
                return;
            }
        };
        let Some(mut run) = run.filter(|run| run.completed_at_ms.is_none()) else {
            return;
        };
        let error = milim_core::provider_error::run_error_value(error);
        run.status = "failed".into();
        run.updated_at_ms = now_ms();
        run.completed_at_ms = Some(run.updated_at_ms);
        run.error_json = Some(error.to_string());
        if let Err(store_error) = self.store.control_put_run(&run) {
            tracing::error!(
                thread_id,
                run_id,
                "a run that never started could not be marked failed; it stays listed as \
                 active until it is reconciled: {store_error}"
            );
            return;
        }
        if let Err(store_error) = self.persist_and_emit(
            thread_id,
            Some(run_id),
            "run_status",
            json!({ "run_id": run_id, "status": "failed", "error": error }),
        ) {
            tracing::error!(
                thread_id,
                run_id,
                "the failure of a run that never started could not be added to its \
                 timeline: {store_error}"
            );
        }
    }

    /// Free the thread's active slot if `run_id` still holds it.
    fn release_active_run(&self, thread_id: &str, run_id: &str) -> bool {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if active
            .get(thread_id)
            .is_some_and(|active_run| active_run.run_id == run_id)
        {
            active.remove(thread_id);
            true
        } else {
            false
        }
    }

    async fn run_turn(
        self: Arc<Self>,
        state: AppState,
        thread_id: String,
        run_id: String,
        accepted: AcceptedTurnV1,
        mut stop: watch::Receiver<bool>,
        mut guard: RunTaskGuard,
    ) {
        // Nothing can run without its record; the guard fails the run and
        // releases the thread.
        let Some(mut run) = self.store.control_run(&run_id).ok().flatten() else {
            return;
        };
        run.status = "running".into();
        run.updated_at_ms = now_ms();
        let _ = self.store.control_put_run(&run);
        self.emit(
            "run.updated",
            Some(&thread_id),
            self.store
                .control_thread(&thread_id)
                .ok()
                .flatten()
                .as_ref()
                .map(|thread| thread.epoch.as_str()),
            None,
            json!({ "run_id": run_id, "status": "running" }),
        );
        self.checkpoint_turn_workspace(&thread_id, &run_id, &accepted.config)
            .await;

        let outcome = if accepted.config.agent.is_some() || accepted.config.adapter == "provider" {
            self.run_agent(&state, &thread_id, &run_id, &accepted, &mut stop)
                .await
        } else if accepted.config.adapter == "mock" {
            self.run_mock(&thread_id, &run_id, &accepted, &mut stop)
                .await
        } else if matches!(
            accepted.config.adapter.as_str(),
            "codex" | "claude" | "opencode" | "pi"
        ) {
            self.run_harness(&state, &thread_id, &run_id, &accepted, &mut stop)
                .await
        } else {
            self.run_provider(&state, &thread_id, &run_id, &accepted, &mut stop)
                .await
        };

        if let Err(error) = &outcome {
            let journal = RunJournal {
                store: self.store.clone(),
                privacy: state.privacy.clone(),
                privacy_mode: crate::privacy::PrivacyMode::parse(&accepted.config.privacy),
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                sent_step: Default::default(),
                request_index: Default::default(),
            };
            let _ = journal.commit_failure(0, error);
        }

        let limited = matches!(&outcome, Ok(RunOutcome::Limited));
        let (status, error) = match outcome {
            Ok(RunOutcome::Completed | RunOutcome::Limited) => ("completed", None),
            Ok(RunOutcome::Cancelled) => ("cancelled", None),
            Err(error) => (
                "failed",
                Some(milim_core::provider_error::run_error_value(&error)),
            ),
        };
        let drain = status != "cancelled" && !limited;
        self.finish_run(state, &thread_id, &run_id, status, error, drain)
            .await;
        guard.finished = true;
    }

    /// Record a run's terminal status and release its thread. This holds the
    /// thread lock that sends, steers, and queue resumes take, so each of
    /// them either sees the run still active or sees it fully finished: its
    /// approvals closed, unclaimed steers queued, and the queue drained.
    async fn finish_run(
        self: &Arc<Self>,
        state: AppState,
        thread_id: &str,
        run_id: &str,
        status: &str,
        error: Option<Value>,
        drain: bool,
    ) {
        let lease = self.lock_for_thread(thread_id);
        let _thread = lease.lock().await;
        self.complete_turn_workspace(run_id).await;
        self.turn_contexts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(run_id);
        let status = match self
            .record_run_terminal(&state, thread_id, run_id, status, error.as_ref())
            .await
        {
            Ok(recorded) => recorded,
            Err(store_error) => {
                // The thread is released regardless, so the store now lists
                // a run that no task owns. The sweep closes it.
                tracing::error!(
                    thread_id,
                    run_id,
                    status,
                    "a finished run's status could not be recorded after \
                     {TERMINAL_WRITE_ATTEMPTS} attempts; it stays listed as active until it is \
                     reconciled: {store_error}"
                );
                self.schedule_orphan_sweep(state.clone());
                status.to_string()
            }
        };
        if let Err(store_error) = self.store.control_retarget_pending_steers(run_id) {
            tracing::error!(
                thread_id,
                run_id,
                "steers left by a finished run could not be queued as follow-ups: {store_error}"
            );
        }
        if !self.release_active_run(thread_id, run_id) {
            return;
        }
        self.emit(
            "run.updated",
            Some(thread_id),
            self.store
                .control_thread(thread_id)
                .ok()
                .flatten()
                .as_ref()
                .map(|thread| thread.epoch.as_str()),
            None,
            json!({ "run_id": run_id, "status": status }),
        );
        let interrupt_queue_id = self
            .queue_interrupts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(thread_id);
        if let Some(queue_id) = interrupt_queue_id {
            let _ = self.start_queued_turn(state, thread_id.to_string(), &queue_id, true);
        } else if drain {
            self.drain_queue(state, thread_id.to_string());
        }
    }

    /// Write a run's terminal record and what follows from it: its pending
    /// approvals closed, a `run_status` timeline item, and its linked-thread
    /// exchange failed unless the run completed. Returns the status on
    /// record, which is an earlier one when the run had already finished.
    ///
    /// The caller holds the thread lock. An error means the run record
    /// itself could not be read or written, after retries; failures of the
    /// follow-up writes are logged.
    async fn record_run_terminal(
        &self,
        state: &AppState,
        thread_id: &str,
        run_id: &str,
        status: &str,
        error: Option<&Value>,
    ) -> Result<String> {
        let run = match retry_store(|| self.store.control_run(run_id)).await {
            Ok(run) => run,
            Err(store_error) => {
                // Whatever the record says, the run's runtime is gone.
                let _ = self.cancel_run_approvals(state, thread_id, run_id, status);
                return Err(store_error);
            }
        };
        // A guard finishing after a panic must not overwrite a status the
        // run already recorded.
        let status = match &run {
            Some(run) if run.completed_at_ms.is_some() => run.status.clone(),
            _ => status.to_string(),
        };
        if let Err(store_error) = self.cancel_run_approvals(state, thread_id, run_id, &status) {
            tracing::error!(
                thread_id,
                run_id,
                "approvals left by a finished run could not be closed: {store_error}"
            );
        }
        let Some(mut run) = run.filter(|run| run.completed_at_ms.is_none()) else {
            return Ok(status);
        };
        run.status = status.clone();
        run.updated_at_ms = now_ms();
        run.completed_at_ms = Some(run.updated_at_ms);
        run.error_json = error.map(Value::to_string);
        retry_store(|| self.store.control_put_run(&run)).await?;
        if let Err(store_error) = retry_store(|| {
            self.persist_and_emit(
                thread_id,
                Some(run_id),
                "run_status",
                json!({ "run_id": run_id, "status": status, "error": error }),
            )
        })
        .await
        {
            tracing::error!(
                thread_id,
                run_id,
                status,
                "a finished run's status could not be added to its timeline: {store_error}"
            );
        }
        if status != "completed" {
            let failure = error
                .and_then(|value| value.get("message"))
                .and_then(Value::as_str)
                .unwrap_or(match status.as_str() {
                    "cancelled" => "The linked thread run was cancelled.",
                    "interrupted" => "The linked thread run was interrupted.",
                    _ => "The linked thread run failed.",
                });
            if let Err(store_error) = self.complete_mailbox_exchange(run_id, None, Some(failure)) {
                tracing::error!(
                    thread_id,
                    run_id,
                    "a finished run's linked-thread exchange could not be closed: {store_error}"
                );
            }
        }
        Ok(status)
    }

    /// Close every run the store still lists as active although no task
    /// owns it, and return how many were closed.
    ///
    /// A run ends up that way when its terminal status could not be written
    /// while it finished. Its thread was released at the time, so only the
    /// record is stale: clients would show the run as working forever. Such a
    /// run is recorded as `interrupted`, the status a restart gives a run it
    /// finds unfinished.
    pub(crate) async fn reconcile_orphaned_runs(
        self: &Arc<Self>,
        state: &AppState,
    ) -> Result<usize> {
        // A restore replaces the store; it reconciles on the restart it asks for.
        let Ok(_admission) = self.mutation_guard() else {
            return Ok(0);
        };
        let mut reconciled = 0;
        let mut failure = None;
        for run in self.store.control_runs(true)? {
            if self.run_is_active(&run.thread_id, &run.id) {
                continue;
            }
            let lease = self.lock_for_thread(&run.thread_id);
            let _thread = lease.lock().await;
            // A run is entered in `active` before its record is written and
            // leaves it only after `finish_run`, both under this lock.
            if self.run_is_active(&run.thread_id, &run.id) {
                continue;
            }
            let error = json!({
                "code": ORPHANED_RUN_ERROR_CODE,
                "message": "milim could not record how this run ended.",
            });
            match self
                .record_run_terminal(state, &run.thread_id, &run.id, "interrupted", Some(&error))
                .await
            {
                Ok(status) => {
                    reconciled += 1;
                    tracing::warn!(
                        thread_id = %run.thread_id,
                        run_id = %run.id,
                        status,
                        "closed a run that was still listed as active after it ended"
                    );
                    if let Err(store_error) = self.store.control_retarget_pending_steers(&run.id) {
                        tracing::error!(
                            thread_id = %run.thread_id,
                            run_id = %run.id,
                            "steers left by a reconciled run could not be queued as \
                             follow-ups: {store_error}"
                        );
                    }
                    self.emit(
                        "run.updated",
                        Some(&run.thread_id),
                        self.store
                            .control_thread(&run.thread_id)
                            .ok()
                            .flatten()
                            .as_ref()
                            .map(|thread| thread.epoch.as_str()),
                        None,
                        json!({ "run_id": run.id, "status": status }),
                    );
                }
                Err(store_error) => failure = Some(store_error),
            }
        }
        match failure {
            Some(store_error) => Err(store_error),
            None => Ok(reconciled),
        }
    }

    pub(super) fn run_is_active(&self, thread_id: &str, run_id: &str) -> bool {
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(thread_id)
            .is_some_and(|active_run| active_run.run_id == run_id)
    }

    /// Retry the orphan sweep in the background until it goes through once,
    /// for a run whose terminal write just failed. Bootstrap sweeps as well,
    /// so giving up here only delays the repair until a client next syncs.
    fn schedule_orphan_sweep(self: &Arc<Self>, state: AppState) {
        if self.orphan_sweep_scheduled.swap(true, Ordering::SeqCst) {
            return;
        }
        let manager = self.clone();
        tokio::spawn(async move {
            for delay in ORPHAN_SWEEP_DELAYS {
                tokio::time::sleep(delay).await;
                // Cleared first: a run orphaned from here on schedules anew.
                manager
                    .orphan_sweep_scheduled
                    .store(false, Ordering::SeqCst);
                match manager.reconcile_orphaned_runs(&state).await {
                    Ok(_) => return,
                    Err(store_error) => tracing::error!(
                        "runs still listed as active after they ended could not be \
                         reconciled: {store_error}"
                    ),
                }
                if manager.orphan_sweep_scheduled.swap(true, Ordering::SeqCst) {
                    return;
                }
            }
            manager
                .orphan_sweep_scheduled
                .store(false, Ordering::SeqCst);
        });
    }

    pub(super) fn complete_assistant_message(
        &self,
        thread_id: &str,
        run_id: &str,
        content: String,
        reasoning: String,
        metrics: Option<Value>,
    ) -> Result<String> {
        self.complete_assistant_message_with(
            thread_id,
            run_id,
            content,
            reasoning,
            metrics,
            super::delta::AssistantReplay::default(),
        )
    }

    /// Persist a completed run's assistant message with its model-replay
    /// fields and complete the run's linked-thread exchange.
    pub(super) fn complete_assistant_message_with(
        &self,
        thread_id: &str,
        run_id: &str,
        content: String,
        reasoning: String,
        metrics: Option<Value>,
        replay: super::delta::AssistantReplay,
    ) -> Result<String> {
        let mailbox_content = content.clone();
        let message_id =
            self.persist_assistant_message(thread_id, run_id, content, reasoning, metrics, replay)?;
        self.complete_mailbox_exchange(run_id, Some(&mailbox_content), None)?;
        Ok(message_id)
    }

    /// Persist a run's assistant message without touching its linked-thread
    /// exchange; a stopped or failed run leaves that to its terminal status.
    pub(super) fn persist_assistant_message(
        &self,
        thread_id: &str,
        run_id: &str,
        content: String,
        reasoning: String,
        metrics: Option<Value>,
        replay: super::delta::AssistantReplay,
    ) -> Result<String> {
        let message_id = Uuid::new_v4().to_string();
        let mut message = json!({
            "id": message_id,
            "role": "assistant",
            "content": content,
            "reasoning": reasoning,
            "runId": run_id,
            "ledgerVersion": 1,
            "metrics": metrics,
        });
        if replay.interruption.is_none() {
            if let Some(model) = self
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(thread_id)
                .filter(|run| run.run_id == run_id)
                .and_then(|run| run.review_from_model.as_ref())
            {
                message["reviewFromModel"] = json!(model);
            }
        }
        if let Some(prompt_content) = replay.prompt_content {
            message["promptContent"] = Value::String(prompt_content);
        }
        if let Some(work_log) = replay.work_log {
            message["workLog"] = work_log;
        }
        if let Some(interruption) = replay.interruption {
            message["interruption"] = Value::String(interruption);
        }
        if let Some(checkpoint) = self
            .turn_checkpoints
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(run_id)
        {
            message["workspaceCheckpoint"] = json!(checkpoint);
        }
        // The turn's context replays before its user message on later turns,
        // exactly as sent, so the provider's cached prefix still matches.
        if let Some(turn_context) = self
            .turn_contexts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(run_id)
        {
            message["turnContext"] = Value::String(turn_context.clone());
        }
        self.persist_message_and_event(
            thread_id,
            run_id,
            message,
            None,
            "assistant_message_projected",
            json!({"ledger_version": 1}),
        )?;
        Ok(message_id)
    }

    pub(super) fn stop_turn(&self, command: &ControlCommandV1) -> Result<ControlCommandResultV1> {
        let thread_id = required_thread_id(command)?;
        let active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let run = active.get(thread_id);
        if let Some(run) = run {
            let _ = run.stop.send(true);
        }
        Ok(ControlCommandResultV1 {
            command_id: command.command_id.clone(),
            status: ControlCommandStatusV1::Applied,
            thread_id: Some(thread_id.to_string()),
            revision: self
                .store
                .control_thread(thread_id)?
                .map(|thread| thread.revision),
            run_id: run.map(|run| run.run_id.clone()),
            queue_id: None,
            confirmation_token: None,
            message: None,
            data: json!({
                "queued_turns_preserved": true,
                "already_stopped": run.is_none(),
            }),
        })
    }
}

/// Store attempts at reading or writing a finished run's record before the
/// run is left to the orphan sweep.
const TERMINAL_WRITE_ATTEMPTS: u32 = 4;
const TERMINAL_WRITE_BACKOFF: Duration = Duration::from_millis(50);
/// Waits before each background attempt at the orphan sweep.
const ORPHAN_SWEEP_DELAYS: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(15),
    Duration::from_secs(60),
];
/// `error.code` of a run closed by the orphan sweep.
pub(crate) const ORPHANED_RUN_ERROR_CODE: &str = "run_outcome_unrecorded";

/// Run a store operation, retrying a failure a few times with a short,
/// growing pause. The store is local SQLite: what fails once (a busy
/// database, a full disk being cleared) often works moments later.
async fn retry_store<T>(mut operation: impl FnMut() -> Result<T>) -> Result<T> {
    let mut attempt = 1;
    loop {
        match operation() {
            Ok(value) => return Ok(value),
            Err(error) if attempt >= TERMINAL_WRITE_ATTEMPTS => return Err(error),
            Err(_) => {
                tokio::time::sleep(TERMINAL_WRITE_BACKOFF * attempt).await;
                attempt += 1;
            }
        }
    }
}

pub(super) fn stream_placeholder_message_id(run_id: &str) -> String {
    format!("{STREAM_PLACEHOLDER_PREFIX}{run_id}")
}

/// Owned by a run's task until the run finishes. If the task ends any other
/// way (a panic unwinds through it, or the runtime drops it), the guard
/// finishes the run as failed, so a dead run never leaves its thread busy,
/// its approvals actionable, or its queue stuck.
pub(super) struct RunTaskGuard {
    manager: Arc<RunManager>,
    state: AppState,
    thread_id: String,
    run_id: String,
    finished: bool,
}

impl RunTaskGuard {
    pub(super) fn new(
        manager: Arc<RunManager>,
        state: AppState,
        thread_id: &str,
        run_id: &str,
    ) -> Self {
        Self {
            manager,
            state,
            thread_id: thread_id.to_string(),
            run_id: run_id.to_string(),
            finished: false,
        }
    }
}

impl Drop for RunTaskGuard {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let manager = self.manager.clone();
        let state = self.state.clone();
        let thread_id = self.thread_id.clone();
        let run_id = self.run_id.clone();
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(async move {
                    let error = json!({
                        "code": "run_task_ended",
                        "message": "The run stopped unexpectedly before it finished.",
                    });
                    manager
                        .finish_run(state, &thread_id, &run_id, "failed", Some(error), true)
                        .await;
                });
            }
            // No runtime means the process is exiting; restart reconciliation
            // marks the run interrupted.
            Err(_) => {
                manager.release_active_run(&thread_id, &run_id);
            }
        }
    }
}
