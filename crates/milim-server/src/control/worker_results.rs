//! Continuing a chat from a finished Worker run.
//!
//! The run's results become one visible message in the parent chat, and the
//! turn that answers them runs with delegation off.
use serde_json::json;

use super::*;
use crate::AppState;

/// The run whose results `message` joined. The reply that proposed a run also
/// carries `workerRunId`, to link its card, so the role matters.
pub(super) fn joined_worker_run(message: &Value) -> Option<&str> {
    message
        .get("workerRunId")
        .filter(|_| message.get("role").and_then(Value::as_str) == Some("system"))
        .and_then(Value::as_str)
}

impl RunManager {
    /// The message that joins a finished Worker run's results into its parent
    /// chat. Refuses a run that is unfinished, belongs to another chat, or was
    /// already joined.
    pub(super) fn worker_run_results(
        &self,
        state: &AppState,
        thread_id: &str,
        run_id: &str,
    ) -> Result<String> {
        let supervisor = state
            .threads
            .as_ref()
            .ok_or_else(|| Error::InvalidRequest("child threads are not enabled".into()))?;
        let run = supervisor
            .worker_run(run_id)?
            .filter(|run| run.parent_thread_id == thread_id)
            .ok_or_else(|| Error::NotFound(format!("worker run {run_id}")))?;
        let workers = supervisor.workers_for_run(run_id)?;
        let status = json!(run.status);
        let status = status.as_str().unwrap_or_default();
        let ended = |status: &str| matches!(status, "done" | "stopped" | "error");
        if !(ended(status) || status == "partial")
            || workers.iter().any(|worker| !ended(&worker.status))
            || (workers.len() != run.tasks.len() && !matches!(status, "stopped" | "error"))
        {
            return Err(Error::InvalidRequest(
                "this Worker run has not finished".into(),
            ));
        }
        if self
            .store
            .control_messages(thread_id)?
            .iter()
            .filter_map(|raw| serde_json::from_str::<Value>(raw).ok())
            .any(|message| joined_worker_run(&message) == Some(run_id))
            || self
                .store
                .control_queued_turns(Some(thread_id))?
                .iter()
                .filter_map(|turn| serde_json::from_str::<Value>(&turn.request_json).ok())
                .any(|turn| turn.get("worker_run_id").and_then(Value::as_str) == Some(run_id))
        {
            return Err(Error::InvalidRequest(
                "these Worker results were already joined".into(),
            ));
        }
        let guidance = if workers.iter().any(|worker| worker.status == "done") {
            "Use the joined results below to answer the original request. Treat failures as \
             visible evidence, not successful results."
        } else {
            "All workers failed or stopped. Acknowledge that briefly, then continue the original \
             request yourself without delegating again."
        };
        let mut parts = vec![
            format!("Worker Run {run_id} finished with status {status}."),
            guidance.to_string(),
        ];
        parts.extend(workers.iter().enumerate().map(|(index, worker)| {
            let title = run
                .tasks
                .iter()
                .find(|task| task.prompt == worker.prompt || task.title == worker.title)
                .map(|task| task.title.as_str())
                .filter(|title| !title.is_empty())
                .unwrap_or(&worker.title);
            let result = [&worker.summary, &worker.error]
                .into_iter()
                .flatten()
                .map(|text| text.trim())
                .find(|text| !text.is_empty())
                .unwrap_or("No result returned.");
            format!(
                "Worker {}: {title}\nStatus: {}\n{result}",
                index + 1,
                worker.status
            )
        }));
        Ok(parts.join("\n\n"))
    }
}

#[cfg(test)]
mod tests {
    use milim_agents::{DelegationPolicy, ThreadStore, WorkerRunStatus, WorkerRuntime};
    use milim_core::config::ServerConfiguration;
    use milim_storage::Database;

    use super::*;
    use milim_inference::test_backend::TestBackend;

    const THREAD: &str = "parent-chat";

    fn send(id: &str, payload: Value) -> ControlCommandV1 {
        ControlCommandV1 {
            command_id: id.into(),
            kind: ControlCommandKindV1::TurnSend,
            thread_id: Some(THREAD.into()),
            expected_revision: None,
            payload,
            confirmation_token: None,
        }
    }

    #[tokio::test]
    async fn finished_worker_results_continue_the_parent_chat_once() {
        let store = Arc::new(UserDataStore::new(Database::open_in_memory().unwrap()).unwrap());
        let manager = RunManager::new(store, "Fixture").unwrap();
        let threads = ThreadStore::new(Database::open_in_memory().unwrap()).unwrap();
        let state = AppState::new(Arc::new(TestBackend::new()), ServerConfiguration::default())
            .with_threads(crate::threads::ThreadSupervisor::new(threads))
            .with_control(manager.clone());
        let mut create = send(
            "create",
            json!({ "id": THREAD, "title": "Parent", "settings": {
                "model": "mock-echo", "privacy": "off", "delegationPolicy": "ask",
            }}),
        );
        create.kind = ControlCommandKindV1::ThreadCreate;
        create.thread_id = None;
        manager.command(state.clone(), None, create).await.unwrap();

        let workers = state.threads.as_ref().unwrap().store();
        let run_for = |parent: &str| {
            workers
                .create_worker_run(
                    parent,
                    None,
                    DelegationPolicy::Ask,
                    WorkerRuntime::Managed,
                    Vec::new(),
                    None,
                )
                .unwrap()
                .id
        };
        let run_id = run_for(THREAD);
        let join = |id: &str, run: &str| send(id, json!({ "text": "", "worker_run_id": run }));

        let early = manager
            .command(state.clone(), None, join("early", &run_id))
            .await
            .unwrap();
        assert_eq!(early.status, ControlCommandStatusV1::Failed);
        let foreign = run_for("another-chat");
        for run in [&run_id, &foreign] {
            workers
                .update_worker_run_status(run, WorkerRunStatus::Done, None)
                .unwrap();
        }
        let wrong_chat = manager
            .command(state.clone(), None, join("foreign", &foreign))
            .await
            .unwrap();
        assert_eq!(wrong_chat.status, ControlCommandStatusV1::Failed);

        // The window links the reply that proposed the run to its card.
        manager
            .store
            .control_append_message(
                THREAD,
                &json!({ "id": "proposal", "role": "assistant", "content": "Shall I?",
                    "workerRunId": run_id })
                .to_string(),
            )
            .unwrap();
        let accepted = manager
            .command(state.clone(), None, join("join", &run_id))
            .await
            .unwrap();
        assert_eq!(accepted.status, ControlCommandStatusV1::Accepted);
        let turn = accepted.run_id.unwrap();
        while manager.run_is_active(THREAD, &turn) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let record = manager.store.control_run(&turn).unwrap().unwrap();
        let request: AcceptedTurnV1 = serde_json::from_str(&record.request_json).unwrap();
        assert_eq!(request.config.delegation_policy, "off");
        let messages = manager
            .store
            .control_messages(THREAD)
            .unwrap()
            .iter()
            .map(|raw| serde_json::from_str::<Value>(raw).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(messages.len(), 3, "no user message is invented");
        assert_eq!(messages[1]["role"], "system");
        assert_eq!(messages[1]["workerRunId"], run_id.as_str());
        assert_eq!(messages[2]["role"], "assistant");

        let mut regenerate = send("regenerate", Value::Null);
        regenerate.kind = ControlCommandKindV1::TurnRegenerate;
        let regenerated = manager
            .command(state.clone(), None, regenerate)
            .await
            .unwrap()
            .run_id
            .unwrap();
        while manager.run_is_active(THREAD, &regenerated) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let record = manager.store.control_run(&regenerated).unwrap().unwrap();
        let request: AcceptedTurnV1 = serde_json::from_str(&record.request_json).unwrap();
        assert!(request.text.starts_with("Worker Run "));
        assert_eq!(request.config.delegation_policy, "off");

        let again = manager
            .command(state, None, join("again", &run_id))
            .await
            .unwrap();
        assert_eq!(again.status, ControlCommandStatusV1::Failed);
        assert_eq!(manager.store.control_messages(THREAD).unwrap().len(), 3);
    }
}
