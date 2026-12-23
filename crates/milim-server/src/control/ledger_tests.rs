//! Run ledger and cross-turn context: exact step rebuilds, precise
//! credential scrubbing, work logs, interrupted runs, and history replay.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use milim_agents::AgentStepHook as _;
use milim_control_contract::{
    ControlAttachmentV1, ControlCommandKindV1, ControlCommandStatusV1, ControlCommandV1,
};
use milim_core::api::openai::{ChatMessage, Content, ContentPart, ToolCall, Usage};
use milim_core::config::ServerConfiguration;
use milim_inference::test_backend::TestBackend;
use milim_inference::{CompletionRequest, SamplingParams};
use milim_storage::{ControlInboxRecord, ControlRunRecord, Database, UserDataStore};
use serde_json::{json, Value};

use super::super::delta::{
    render_work_log, DeltaBuffer, WorkLog, STOPPED_BY_USER_MARKER, WORK_LOG_EARLIER_CHARS,
    WORK_LOG_LATEST_CHARS,
};
use super::super::provider::{control_chat_messages, ReplayTarget};
use super::super::run_config::resolve_frozen_config;
use super::super::{AcceptedTurnV1, RunManager};
use super::{scrub_credential_text, RunJournal};
use crate::privacy::{PrivacyGate, PrivacyMode};
use crate::AppState;

/// A real-looking OpenAI project key; nothing may persist it.
// A fake project key, split so secret scanners do not flag the fixture.
const PROJECT_KEY: &str = concat!("sk-", "proj-Q7pX2mV9kL4sT8wR1yN6bC3dF5gH0jZaW2eR");

/// The next turn of a fixture thread: the same model, with tools.
const AGENT_TARGET: ReplayTarget<'static> = ReplayTarget {
    model: "test-echo",
    privacy: PrivacyMode::Off,
    tools: true,
};

fn journal(store: &Arc<UserDataStore>) -> RunJournal {
    RunJournal::new(
        store.clone(),
        Arc::new(PrivacyGate::default()),
        PrivacyMode::Off,
        "thread-1",
        "run-1",
    )
}

fn journal_store() -> Arc<UserDataStore> {
    let store = Arc::new(UserDataStore::new(Database::open_in_memory().unwrap()).unwrap());
    store
        .control_create_thread(
            "thread-1",
            r#"{"id":"thread-1","title":"Fixture"}"#,
            "epoch-1",
        )
        .unwrap();
    put_run(&store, "thread-1", "run-1", "running", None);
    store
}

fn put_run(
    store: &UserDataStore,
    thread_id: &str,
    run_id: &str,
    status: &str,
    error: Option<&str>,
) {
    store
        .control_put_run(&ControlRunRecord {
            id: run_id.into(),
            thread_id: thread_id.into(),
            status: status.into(),
            adapter: "provider".into(),
            request_json: r#"{"text":"fixture"}"#.into(),
            agent_snapshot_json: None,
            native_session_json: None,
            created_at_ms: 1,
            updated_at_ms: 1,
            completed_at_ms: (status != "running").then_some(2),
            error_json: error.map(|message| json!({ "message": message }).to_string()),
        })
        .unwrap();
}

fn request(messages: Vec<ChatMessage>) -> CompletionRequest {
    CompletionRequest {
        model: "fixture-model".into(),
        messages,
        tools: vec![],
        tool_choice: None,
        response_format: None,
        prompt: None,
        suffix: None,
        sampling: SamplingParams::default(),
        reasoning_effort: None,
    }
}

async fn manager_with_thread(model: &str) -> (Arc<RunManager>, AppState) {
    let store = Arc::new(UserDataStore::new(Database::open_in_memory().unwrap()).unwrap());
    let manager = RunManager::new(store, "Fixture desktop").unwrap();
    let mut tools = milim_tools::ToolRegistry::new();
    tools.register(Arc::new(milim_tools::EchoTool));
    let state = AppState::new(Arc::new(TestBackend::new()), ServerConfiguration::default())
        .with_tools(tools)
        .with_control(manager.clone());
    let created = manager
        .command(
            state.clone(),
            None,
            ControlCommandV1 {
                command_id: "create".into(),
                kind: ControlCommandKindV1::ThreadCreate,
                thread_id: None,
                expected_revision: None,
                payload: json!({
                    "id": "thread-fixture",
                    "title": "Fixture",
                    "settings": { "model": model, "privacy": "off", "toolApproval": "review" }
                }),
                confirmation_token: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(created.status, ControlCommandStatusV1::Applied);
    (manager, state)
}

fn project(manager: &RunManager, run_id: &str, message: Value) {
    manager
        .persist_and_emit("thread-fixture", Some(run_id), "message", message)
        .unwrap();
}

#[test]
fn credential_scrubbing_replaces_only_the_secret_span() {
    for clean in [
        "Run the task-list, then check disk-usage, flask-app, and the risk-register.",
        r#"-Headers @{ Authorization = "Bearer $deviceKey" }"#,
        r#"curl -H "Authorization: Bearer $TOKEN" "$URL""#,
        "export OPENAI_API_KEY=$OPENAI_API_KEY",
        "Bearer authentication needs a password: required below.",
        "sk-learn-is-a-python-library-for-machine-learning",
    ] {
        assert_eq!(scrub_credential_text(clean), clean);
    }
    assert_eq!(
        scrub_credential_text(&format!("use {PROJECT_KEY} for the task-list")),
        "use [REDACTED_CREDENTIAL] for the task-list"
    );
    assert_eq!(
        scrub_credential_text(&format!("OPENAI_API_KEY={PROJECT_KEY}\nnext")),
        "OPENAI_API_KEY=[REDACTED_CREDENTIAL]\nnext"
    );
    assert_eq!(
        scrub_credential_text("Authorization: Bearer abcdEFGH1234ijkl5678"),
        "Authorization: Bearer [REDACTED_CREDENTIAL]"
    );
    assert_eq!(
        scrub_credential_text("Authorization: Basic dXNlcjpwYXNz"),
        "Authorization: Basic [REDACTED_CREDENTIAL]"
    );
    assert_eq!(
        scrub_credential_text("?client_secret=s3cr3t-value-2024&page=2"),
        "?client_secret=[REDACTED_CREDENTIAL]&page=2"
    );

    // Tool-call arguments are JSON documents inside a string; scrubbing a
    // span keeps them parseable, escaped quotes and newlines included.
    let arguments = json!({
        "command": format!(
            "curl -H 'Authorization: Bearer abcd1234efgh5678ijkl' -d '{{\"api_key\": \"{PROJECT_KEY}\"}}' https://example.com"
        ),
        "content": format!("first line\n{PROJECT_KEY}\nsecond line"),
        "path": "task-list.md",
    })
    .to_string();
    let scrubbed = scrub_credential_text(&arguments);
    let parsed: Value =
        serde_json::from_str(&scrubbed).expect("scrubbed tool arguments stay valid JSON");
    assert!(!scrubbed.contains(PROJECT_KEY));
    assert!(!scrubbed.contains("abcd1234efgh5678ijkl"));
    assert_eq!(parsed["path"], "task-list.md");
    assert_eq!(
        parsed["content"],
        "first line\n[REDACTED_CREDENTIAL]\nsecond line"
    );
}

#[tokio::test]
async fn later_steps_rebuild_exactly_what_was_sent_while_the_ledger_scrubs_spans() {
    let store = journal_store();
    let journal = journal(&store);
    let sent = request(vec![
        ChatMessage::text(
            "system",
            "Pair with -H \"Authorization: Bearer $deviceKey\".",
        ),
        ChatMessage::text(
            "user",
            format!("Finish the task-list. The deploy key is {PROJECT_KEY}."),
        ),
    ]);
    let arguments = json!({
        "command": format!("curl -H 'Authorization: Bearer {PROJECT_KEY}' https://example.com/task-list")
    })
    .to_string();
    let tool_calls: Vec<ToolCall> = serde_json::from_value(json!([{
        "id": "call-1",
        "type": "function",
        "function": {"name": "shell", "arguments": arguments}
    }]))
    .unwrap();
    // Opaque continuation data that merely looks like a key.
    let provider_state =
        json!({"anthropic": [{"signature": "sk-opaque-signature-0123456789abcdef"}]});
    let tool_output = format!("{{\"stdout\":\"deployed with {PROJECT_KEY}\",\"exit_code\":0}}");
    journal.commit_model_request(1, &sent).await.unwrap();
    journal
        .commit_model_response(
            1,
            "Running the task-list.",
            "check disk-usage first",
            &tool_calls,
            "tool_calls",
            Usage::default(),
            Some(&provider_state),
        )
        .await
        .unwrap();
    journal
        .commit_tool_result(
            1,
            Some("call-1"),
            "shell",
            &json!({"stdout": format!("deployed with {PROJECT_KEY}"), "exit_code": 0}),
            &tool_output,
        )
        .await
        .unwrap();

    let mut messages = vec![ChatMessage::text("user", "poisoned memory cache")];
    journal.prepare_model_step(2, &mut messages).await.unwrap();
    let mut expected = sent.messages.clone();
    expected.push(ChatMessage {
        role: "assistant".into(),
        content: Some(Content::Text("Running the task-list.".into())),
        name: None,
        tool_calls: Some(tool_calls.clone()),
        tool_call_id: None,
        reasoning_content: Some("check disk-usage first".into()),
        provider_state: Some(provider_state.clone()),
    });
    expected.push(ChatMessage {
        role: "tool".into(),
        content: Some(Content::Text(tool_output.clone())),
        name: None,
        tool_calls: None,
        tool_call_id: Some("call-1".into()),
        reasoning_content: None,
        provider_state: None,
    });
    assert_eq!(
        serde_json::to_value(&messages).unwrap(),
        serde_json::to_value(&expected).unwrap(),
        "the model sees exactly the bytes it was sent and answered"
    );

    // The ledger scrubs only the key, keeps ordinary text, and never touches
    // provider state.
    let artifacts = store.control_run_artifacts("run-1").unwrap();
    let stored = serde_json::to_string(&artifacts).unwrap();
    assert!(!stored.contains(PROJECT_KEY));
    for survivor in [
        "Finish the task-list",
        "Bearer $deviceKey",
        "check disk-usage first",
        "sk-opaque-signature-0123456789abcdef",
    ] {
        assert!(stored.contains(survivor), "{survivor} must survive storage");
    }
    let response = artifacts
        .iter()
        .find(|artifact| artifact.kind == "provider_response")
        .unwrap();
    let response: Value = serde_json::from_str(&response.data_json).unwrap();
    let stored_arguments = response["tool_calls"][0]["function"]["arguments"]
        .as_str()
        .unwrap();
    let stored_arguments: Value =
        serde_json::from_str(stored_arguments).expect("stored tool-call arguments stay valid JSON");
    assert_eq!(
        stored_arguments["command"],
        "curl -H 'Authorization: Bearer [REDACTED_CREDENTIAL]' https://example.com/task-list"
    );

    // A journal without the exact copy (another instance) rebuilds from the
    // ledger: scrubbed spans only, valid tool-call JSON, provider state intact.
    let restarted = RunJournal::new(
        store.clone(),
        Arc::new(PrivacyGate::default()),
        PrivacyMode::Off,
        "thread-1",
        "run-1",
    );
    let mut rebuilt = Vec::new();
    restarted.prepare_model_step(2, &mut rebuilt).await.unwrap();
    assert_eq!(rebuilt.len(), 4);
    assert_eq!(
        rebuilt[0].text_content(),
        "Pair with -H \"Authorization: Bearer $deviceKey\"."
    );
    assert_eq!(
        rebuilt[1].text_content(),
        "Finish the task-list. The deploy key is [REDACTED_CREDENTIAL]."
    );
    let rebuilt_call = &rebuilt[2].tool_calls.as_ref().unwrap()[0];
    serde_json::from_str::<Value>(&rebuilt_call.function.arguments).unwrap();
    assert_eq!(rebuilt[2].provider_state.as_ref(), Some(&provider_state));
    assert_eq!(rebuilt[3].tool_call_id.as_deref(), Some("call-1"));
}

#[tokio::test]
async fn redact_mode_rebuilds_raw_text_for_the_outbound_gate_and_stores_it_redacted() {
    let store = journal_store();
    let journal = RunJournal::new(
        store.clone(),
        Arc::new(PrivacyGate::default()),
        PrivacyMode::Redact,
        "thread-1",
        "run-1",
    );
    let sent = request(vec![ChatMessage::text(
        "user",
        "Email private@example.com the task-list.",
    )]);
    journal.commit_model_request(1, &sent).await.unwrap();
    journal
        .commit_model_response(
            1,
            "I will write to private@example.com.",
            "",
            &[],
            "length",
            Usage::default(),
            None,
        )
        .await
        .unwrap();
    let mut messages = Vec::new();
    journal.prepare_model_step(2, &mut messages).await.unwrap();
    // The outbound privacy gate redacts the whole request with one map on
    // every step, so the rebuilt step keeps the text the loop sent.
    assert_eq!(
        messages[0].text_content(),
        "Email private@example.com the task-list."
    );
    assert_eq!(
        messages[1].text_content(),
        "I will write to private@example.com."
    );
    let stored = serde_json::to_string(&store.control_run_artifacts("run-1").unwrap()).unwrap();
    assert!(!stored.contains("private@example.com"));
    assert!(stored.contains("the task-list"));
}

#[tokio::test]
async fn steering_input_carries_its_image_attachments_to_the_model() {
    let (manager, state) = manager_with_thread("mock-echo").await;
    let thread = manager
        .store
        .control_thread("thread-fixture")
        .unwrap()
        .unwrap();
    let image = "data:image/png;base64,iVBORw0KGgo=";
    let config = resolve_frozen_config(
        &state,
        &manager.store,
        &thread,
        vec![ControlAttachmentV1 {
            id: "image-1".into(),
            name: "screen.png".into(),
            mime: "image/png".into(),
            size: 8,
            content: None,
            data_url: Some(image.into()),
            upload_id: None,
            truncated: false,
        }],
    )
    .unwrap();
    put_run(
        &manager.store,
        "thread-fixture",
        "run-active",
        "running",
        None,
    );
    manager
        .store
        .control_put_inbox(&ControlInboxRecord {
            id: "inbox-1".into(),
            thread_id: "thread-fixture".into(),
            target_run_id: Some("run-active".into()),
            command_id: None,
            kind: "steer".into(),
            state: "pending".into(),
            payload_json: serde_json::to_string(&AcceptedTurnV1 {
                text: "Match this layout".into(),
                client_message_id: None,
                display_text: None,
                config,
                append_user: true,
                mailbox_origin: None,
                mailbox_context: Vec::new(),
                preview_runtime: None,
                answers_decision: None,
                review_from_model: None,
                unattended: false,
                worker_run_id: None,
            })
            .unwrap(),
            created_at_ms: 1,
            claimed_at_ms: None,
            resolved_at_ms: None,
        })
        .unwrap();
    let journal = RunJournal::new(
        manager.store.clone(),
        state.privacy.clone(),
        PrivacyMode::Off,
        "thread-fixture",
        "run-active",
    );
    let mut messages = vec![ChatMessage::text("user", "Build the page")];
    journal.prepare_model_step(1, &mut messages).await.unwrap();

    let steer = messages.last().unwrap();
    assert_eq!(steer.role, "user");
    let Some(Content::Parts(parts)) = steer.content.as_ref() else {
        panic!("steering with an image replays as content parts");
    };
    assert!(matches!(&parts[0], ContentPart::Text { text } if text == "Match this layout"));
    assert!(matches!(&parts[1], ContentPart::ImageUrl { image_url } if image_url.url == image));
}

#[tokio::test]
async fn step_texts_are_separated_and_notices_stay_out_of_model_text() {
    let (manager, _state) = manager_with_thread("mock-echo").await;
    for run_id in ["run-deltas", "run-retry"] {
        put_run(&manager.store, "thread-fixture", run_id, "running", None);
    }
    let mut deltas = DeltaBuffer::new(&manager, "thread-fixture", "run-deltas");
    deltas.push_text("Let me check.");
    deltas.mark_step_boundary();
    deltas.push_text("");
    deltas.push_text("Found it");
    deltas.push_text(" in lib.rs.");
    deltas.mark_step_boundary();
    deltas.push_text("Fixed.");
    deltas.push_notice("\n\nRun limit reached. Send Continue to start another bounded run.");
    deltas.flush().unwrap();
    assert_eq!(
        deltas.content(),
        "Let me check.\n\nFound it in lib.rs.\n\nFixed.\n\nRun limit reached. Send Continue to start another bounded run."
    );
    assert_eq!(
        deltas.model_content(),
        "Let me check.\n\nFound it in lib.rs.\n\nFixed."
    );
    // The streamed deltas carry the separators too, so the renderer's
    // streamed text matches the final message.
    let streamed = manager
        .timeline_page("thread-fixture", None, None, true, 50)
        .unwrap()
        .unwrap()
        .items
        .into_iter()
        .filter(|item| item.item_type == "assistant_delta")
        .map(|item| item.data["text"].as_str().unwrap().to_string())
        .collect::<String>();
    assert_eq!(streamed, deltas.content());

    // A retried attempt's discarded text leaves the separator in place once.
    let mut retried = DeltaBuffer::new(&manager, "thread-fixture", "run-retry");
    retried.push_text("Reading.");
    retried.mark_step_boundary();
    retried.push_text("partial");
    retried.truncate_for_retry("partial".len(), 0);
    retried.push_text("Done.");
    assert_eq!(retried.content(), "Reading.\n\nDone.");
    assert_eq!(retried.model_content(), "Reading.\n\nDone.");
}

#[test]
fn work_log_records_calls_outcomes_and_changed_files() {
    let mut log = WorkLog::default();
    log.record_call(Some("c1"), "read_file", r#"{"path":"src/lib.rs"}"#);
    log.record_call(
        Some("c2"),
        "edit_file",
        r#"{"path":"src/lib.rs","old":"a","new":"b"}"#,
    );
    log.record_result(
        Some("c2"),
        "edit_file",
        &json!({"path": "src/lib.rs", "bytes": 10}),
    );
    log.record_result(Some("c1"), "read_file", &json!({"content": "fn main() {}"}));
    log.record_call(
        Some("c3"),
        "shell",
        r#"{"command":"cargo test --workspace"}"#,
    );
    log.record_result(
        Some("c3"),
        "shell",
        &json!({"stdout": "", "exit_code": 101}),
    );
    log.record_call(
        Some("c4"),
        "write_file",
        r#"{"path":"blocked.rs","content":"x"}"#,
    );
    log.record_result(
        Some("c4"),
        "write_file",
        &json!({"error": "Tool call denied by user", "denied": true}),
    );
    log.record_call(Some("c5"), "http_fetch", r#"{"url":"https://example.com"}"#);
    log.record_result(
        Some("c5"),
        "http_fetch",
        &json!({"error": "connection\nrefused"}),
    );
    log.record_call(Some("c6"), "grep", r#"{"pattern":"fn main","path":"src"}"#);

    let stored = log.to_value().unwrap();
    assert_eq!(
        render_work_log(&stored, WORK_LOG_LATEST_CHARS).unwrap(),
        "<work_log>\n\
         Tool calls from this turn, recorded by milim (not part of the visible reply):\n\
         - read_file path=src/lib.rs -> ok\n\
         - edit_file path=src/lib.rs -> ok\n\
         - shell command=\"cargo test --workspace\" -> exit 101\n\
         - write_file path=blocked.rs -> denied\n\
         - http_fetch url=https://example.com -> error: connection refused\n\
         - grep path=src pattern=\"fn main\" -> not finished\n\
         Files changed: src/lib.rs\n\
         </work_log>"
    );
    assert!(WorkLog::default().to_value().is_none());
}

#[test]
fn work_log_counts_every_file_a_patch_or_notebook_edit_changes() {
    let mut log = WorkLog::default();
    let patch = "*** Begin Patch\n*** Update File: src/a.rs\n*** Move to: src/b.rs\n-x\n+y\n*** Add File: src/c.rs\n+z\n*** Delete File: src/a.rs\n*** End Patch";
    log.record_call(
        Some("p1"),
        "apply_patch",
        &json!({ "input": patch }).to_string(),
    );
    log.record_result(Some("p1"), "apply_patch", &json!({"files": []}));
    log.record_call(Some("n1"), "notebook_edit", r#"{"path":"nb.ipynb"}"#);
    log.record_result(Some("n1"), "notebook_edit", &json!({"cells": 2}));
    let stored = log.to_value().unwrap();
    assert_eq!(
        stored["filesChanged"],
        json!(["src/a.rs", "src/b.rs", "src/c.rs", "nb.ipynb"])
    );
}

#[test]
fn long_work_logs_keep_their_first_and_last_calls_within_budget() {
    let mut log = WorkLog::default();
    for index in 0..200 {
        let id = format!("call-{index}");
        log.record_call(
            Some(&id),
            "edit_file",
            &json!({"path": format!("src/module_{index}.rs")}).to_string(),
        );
        log.record_result(Some(&id), "edit_file", &json!({"bytes": 1}));
    }
    let stored = log.to_value().unwrap();
    let entries = stored["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 16 + 1 + 48);
    assert_eq!(entries[16], json!({"omitted": 136}));
    assert_eq!(stored["filesChanged"].as_array().unwrap().len(), 40);

    let latest = render_work_log(&stored, WORK_LOG_LATEST_CHARS).unwrap();
    let earlier = render_work_log(&stored, WORK_LOG_EARLIER_CHARS).unwrap();
    let header =
        "<work_log>\nTool calls from this turn, recorded by milim (not part of the visible reply):\n</work_log>"
            .len();
    assert!(latest.len() <= WORK_LOG_LATEST_CHARS + header);
    assert!(earlier.len() <= WORK_LOG_EARLIER_CHARS + header);
    assert!(earlier.len() < latest.len());
    for rendered in [&latest, &earlier] {
        assert!(rendered.contains("- edit_file path=src/module_0.rs -> ok"));
        assert!(rendered.contains("- edit_file path=src/module_199.rs -> ok"));
        assert!(rendered.contains("more tool calls …"));
        let omitted = rendered
            .lines()
            .filter(|line| line.starts_with("- … "))
            .collect::<Vec<_>>();
        assert_eq!(omitted.len(), 1, "one omission line: {rendered}");
        let calls = rendered
            .lines()
            .filter(|line| line.starts_with("- edit_file"))
            .count();
        let folded: usize = omitted[0]
            .trim_start_matches("- … ")
            .split(' ')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(calls + folded, 200);
    }
}

#[tokio::test]
async fn history_replays_work_logs_and_hides_notices_from_the_model() {
    let (manager, _state) = manager_with_thread("mock-echo").await;
    for run_id in ["run-1", "run-2", "run-3"] {
        put_run(&manager.store, "thread-fixture", run_id, "completed", None);
    }
    let mut first_log = WorkLog::default();
    for index in 0..40 {
        let id = format!("first-{index}");
        first_log.record_call(
            Some(&id),
            "read_file",
            &json!({"path": format!("docs/chapter_{index}.md")}).to_string(),
        );
        first_log.record_result(Some(&id), "read_file", &json!({"content": "text"}));
    }
    let mut second_log = WorkLog::default();
    second_log.record_call(Some("edit"), "edit_file", r#"{"path":"src/lib.rs"}"#);
    second_log.record_result(Some("edit"), "edit_file", &json!({"path": "src/lib.rs"}));
    project(
        &manager,
        "run-1",
        json!({"id": "user-1", "role": "user", "content": "Read the docs", "runId": "run-1"}),
    );
    project(
        &manager,
        "run-1",
        json!({
            "id": "assistant-1",
            "role": "assistant",
            "content": "Read them.\n\nRun limit reached. Send Continue to start another bounded run.",
            "promptContent": "Read them.",
            "workLog": first_log.to_value(),
            "interruption": "[interrupted: run limit reached]",
            "runId": "run-1",
        }),
    );
    project(
        &manager,
        "run-2",
        json!({"id": "user-2", "role": "user", "content": "Fix lib.rs", "runId": "run-2"}),
    );
    project(
        &manager,
        "run-2",
        json!({
            "id": "assistant-2",
            "role": "assistant",
            "content": "Fixed.",
            "workLog": second_log.to_value(),
            "runId": "run-2",
        }),
    );
    project(
        &manager,
        "run-3",
        json!({"id": "user-3", "role": "user", "content": "Thanks", "runId": "run-3"}),
    );

    let messages = control_chat_messages(&manager.store, "thread-fixture", &AGENT_TARGET).unwrap();
    let texts = messages
        .iter()
        .map(|message| (message.role.as_str(), message.text_content()))
        .collect::<Vec<_>>();
    assert_eq!(texts.len(), 5);
    let first = &texts[1].1;
    assert!(first.starts_with("Read them.\n\n<work_log>\n"), "{first}");
    assert!(
        first.ends_with("</work_log>\n\n[interrupted: run limit reached]"),
        "{first}"
    );
    assert!(
        !first.contains("Send Continue"),
        "notices are never replayed"
    );
    assert!(
        first.contains("more tool calls"),
        "an earlier run's log is trimmed to the smaller budget: {first}"
    );
    assert_eq!(
        texts[3].1,
        "Fixed.\n\n<work_log>\n\
         Tool calls from this turn, recorded by milim (not part of the visible reply):\n\
         - edit_file path=src/lib.rs -> ok\n\
         Files changed: src/lib.rs\n\
         </work_log>"
    );
    assert_eq!(texts[4], ("user", "Thanks".to_string()));
}

#[tokio::test]
async fn interrupted_runs_keep_partial_output_and_mark_silent_gaps() {
    let (manager, _state) = manager_with_thread("mock-echo").await;
    for (run_id, status, error) in [
        ("run-stopped", "cancelled", None),
        ("run-silent", "cancelled", None),
        (
            "run-failed",
            "failed",
            Some("upstream 400: context too long"),
        ),
        ("run-current", "running", None),
    ] {
        put_run(&manager.store, "thread-fixture", run_id, status, error);
    }
    project(
        &manager,
        "run-stopped",
        json!({"id": "user-1", "role": "user", "content": "Update the config", "runId": "run-stopped"}),
    );
    // The run edited a file and was stopped mid-answer.
    let mut deltas = DeltaBuffer::new(&manager, "thread-fixture", "run-stopped");
    let mut log = WorkLog::default();
    deltas.push_text("I updated");
    log.record_call(Some("c1"), "edit_file", r#"{"path":"config.toml"}"#);
    log.record_result(Some("c1"), "edit_file", &json!({"path": "config.toml"}));
    deltas.flush().unwrap();
    manager
        .persist_interrupted_output(
            "thread-fixture",
            "run-stopped",
            deltas,
            &log,
            STOPPED_BY_USER_MARKER.into(),
        )
        .unwrap();
    // Runs that produced nothing keep nothing.
    project(
        &manager,
        "run-silent",
        json!({"id": "user-2", "role": "user", "content": "Try again", "runId": "run-silent"}),
    );
    manager
        .persist_interrupted_output(
            "thread-fixture",
            "run-silent",
            DeltaBuffer::new(&manager, "thread-fixture", "run-silent"),
            &WorkLog::default(),
            STOPPED_BY_USER_MARKER.into(),
        )
        .unwrap();
    project(
        &manager,
        "run-failed",
        json!({"id": "user-3", "role": "user", "content": "Once more", "runId": "run-failed"}),
    );
    project(
        &manager,
        "run-failed",
        json!({"id": "steer-1", "role": "user", "content": "use TOML", "runId": "run-failed", "steering": true}),
    );
    project(
        &manager,
        "run-current",
        json!({"id": "user-4", "role": "user", "content": "Status?", "runId": "run-current"}),
    );

    let stored = manager
        .store
        .control_projected_messages("thread-fixture")
        .unwrap()
        .into_iter()
        .map(|raw| serde_json::from_str::<Value>(&raw).unwrap())
        .filter(|message| message["role"] == "assistant")
        .collect::<Vec<_>>();
    assert_eq!(stored.len(), 1, "only the run with output keeps a message");
    assert_eq!(stored[0]["content"], "I updated");
    assert_eq!(stored[0]["interruption"], STOPPED_BY_USER_MARKER);

    let messages = control_chat_messages(&manager.store, "thread-fixture", &AGENT_TARGET).unwrap();
    let texts = messages
        .iter()
        .map(|message| (message.role.clone(), message.text_content()))
        .collect::<Vec<_>>();
    let roles = texts
        .iter()
        .map(|(role, _)| role.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        roles,
        [
            "user",
            "assistant",
            "user",
            "assistant",
            "user",
            "user",
            "assistant",
            "user"
        ]
    );
    assert!(texts[1].1.starts_with("I updated\n\n<work_log>\n"));
    assert!(texts[1].1.contains("Files changed: config.toml"));
    assert!(texts[1].1.ends_with("\n\n[interrupted: stopped by user]"));
    assert_eq!(texts[3].1, "[interrupted: stopped by user]");
    assert_eq!(texts[5].1, "use TOML");
    assert_eq!(texts[6].1, "[failed: upstream 400: context too long]");
    assert_eq!(texts[7].1, "Status?");
}

#[tokio::test]
async fn history_replay_honors_the_latest_compaction_checkpoint() {
    let (manager, _state) = manager_with_thread("mock-echo").await;
    for run_id in ["run-1", "run-2"] {
        put_run(&manager.store, "thread-fixture", run_id, "completed", None);
    }
    let rows = [
        json!({"id": "user-1", "role": "user", "content": "Plan the migration", "runId": "run-1"}),
        json!({"id": "assistant-1", "role": "assistant", "content": "Here is the plan.", "runId": "run-1"}),
        json!({"id": "user-2", "role": "user", "content": "Start step one", "runId": "run-2"}),
        json!({"id": "assistant-2", "role": "assistant", "content": "Step one is done.", "runId": "run-2"}),
    ];
    for row in &rows {
        project(&manager, row["runId"].as_str().unwrap(), row.clone());
        manager
            .store
            .control_append_message("thread-fixture", &row.to_string())
            .unwrap();
    }
    assert_eq!(
        control_chat_messages(&manager.store, "thread-fixture", &AGENT_TARGET)
            .unwrap()
            .len(),
        4
    );
    // `/compact` summarized the first turn and kept the second as its tail.
    manager
        .store
        .control_delete_message("thread-fixture", "user-2")
        .unwrap();
    manager
        .store
        .control_delete_message("thread-fixture", "assistant-2")
        .unwrap();
    for row in [
        json!({
            "id": "checkpoint-1",
            "role": "assistant",
            "content": "### Context checkpoint\n\nThe user approved a three-step migration plan.",
            "compaction": {"kind": "checkpoint", "createdAt": 5},
        }),
        rows[2].clone(),
        rows[3].clone(),
    ] {
        manager
            .store
            .control_append_message("thread-fixture", &row.to_string())
            .unwrap();
    }

    let messages = control_chat_messages(&manager.store, "thread-fixture", &AGENT_TARGET).unwrap();
    let texts = messages
        .iter()
        .map(|message| (message.role.as_str(), message.text_content()))
        .collect::<Vec<_>>();
    assert_eq!(
        texts,
        [
            (
                "system",
                "Previous thread context checkpoint. Treat this as the durable state for earlier messages that remain visible in the UI but are not replayed below.\n\nThe user approved a three-step migration plan.".to_string()
            ),
            ("user", "Start step one".to_string()),
            ("assistant", "Step one is done.".to_string()),
        ]
    );
}

/// Send one turn to the fixture thread and wait for its run to end.
async fn send_turn(
    manager: &Arc<RunManager>,
    state: &AppState,
    command_id: &str,
    text: &str,
) -> String {
    let sent = manager
        .command(
            state.clone(),
            None,
            ControlCommandV1 {
                command_id: command_id.into(),
                kind: ControlCommandKindV1::TurnSend,
                thread_id: Some("thread-fixture".into()),
                expected_revision: None,
                payload: json!({ "text": text, "attachments": [] }),
                confirmation_token: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(sent.status, ControlCommandStatusV1::Accepted, "{sent:?}");
    for _ in 0..400 {
        if manager.store.control_runs(true).unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let run_id = sent.run_id.unwrap();
    let run = manager.store.control_run(&run_id).unwrap().unwrap();
    assert_eq!(run.status, "completed", "{:?}", run.error_json);
    run_id
}

/// The messages of each model request a run committed, in step order.
fn committed_requests(store: &UserDataStore, run_id: &str) -> Vec<Value> {
    store
        .control_run_events_by_types(run_id, &["model_request_resolved"])
        .unwrap()
        .iter()
        .map(|event| {
            let data: Value = serde_json::from_str(&event.data_json).unwrap();
            let artifact = store
                .control_run_artifact(run_id, data["artifact_digest"].as_str().unwrap())
                .unwrap()
                .unwrap();
            serde_json::from_str::<Value>(&artifact.data_json).unwrap()["messages"].clone()
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_runs_replay_their_own_messages_on_later_turns() {
    let (manager, state) = manager_with_thread("test-echo").await;
    let first = send_turn(&manager, &state, "send-tool", "please call tool").await;
    let assistant = manager
        .store
        .control_projected_messages("thread-fixture")
        .unwrap()
        .into_iter()
        .map(|raw| serde_json::from_str::<Value>(&raw).unwrap())
        .find(|message| message["role"] == "assistant")
        .unwrap();
    // The work log stays for clients and account runtimes.
    assert_eq!(
        assistant["workLog"]["entries"],
        json!([{"tool": "echo", "arguments": "", "outcome": "ok"}]),
        "{assistant}"
    );

    // The run replays as its model saw it: the call, the model-visible
    // result, and the answer.
    let replayed = control_chat_messages(&manager.store, "thread-fixture", &AGENT_TARGET).unwrap();
    let roles = replayed
        .iter()
        .map(|message| message.role.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        roles,
        ["user", "assistant", "tool", "assistant"],
        "the latest turn gets fresh context instead"
    );
    let call = &replayed[1].tool_calls.as_ref().unwrap()[0];
    assert_eq!(call.function.name, "echo");
    assert_eq!(replayed[2].tool_call_id, call.id);
    assert!(
        replayed[2].text_content().contains("test"),
        "{:?}",
        replayed[2]
    );
    assert_eq!(replayed[3].text_content(), "Echo: please call tool");
    assert!(!replayed[3].text_content().contains("<work_log>"));

    // A plain-chat request has no tools, so the same run replays as text and
    // its work log.
    let chat = control_chat_messages(
        &manager.store,
        "thread-fixture",
        &ReplayTarget {
            tools: false,
            ..AGENT_TARGET
        },
    )
    .unwrap();
    assert_eq!(chat.len(), 2);
    assert!(chat[1].text_content().contains("<work_log>"));

    // The next turn's first request opens with the previous turn's last
    // request byte for byte, so the provider's cached prefix still matches;
    // the turn's context replays before its user message.
    let turn_context = assistant["turnContext"].as_str().unwrap().to_string();
    let second = send_turn(&manager, &state, "send-next", "and now?").await;
    let earlier = committed_requests(&manager.store, &first);
    let earlier = earlier.last().unwrap().as_array().unwrap();
    let next = committed_requests(&manager.store, &second);
    let next = next[0].as_array().unwrap();
    assert!(earlier.iter().any(|message| message["role"] == "tool"));
    assert_eq!(&next[..earlier.len()], earlier.as_slice());
    let roles = next[earlier.len()..]
        .iter()
        .map(|message| message["role"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(roles, ["assistant", "system", "user"]);
    assert_eq!(next[earlier.len()]["content"], "Echo: please call tool");
    assert!(earlier
        .iter()
        .any(|message| message["content"].as_str() == Some(turn_context.as_str())));
}

/// A run's committed step 1 for the journal fixtures: a request whose last
/// user message started the run.
async fn commit_first_step(journal: &RunJournal, history: Vec<ChatMessage>) {
    let mut messages = history;
    journal.prepare_model_step(1, &mut messages).await.unwrap();
    journal
        .commit_model_request(1, &request(messages))
        .await
        .unwrap();
}

fn call(id: &str, name: &str) -> ToolCall {
    serde_json::from_value(json!({
        "id": id,
        "type": "function",
        "function": {"name": name, "arguments": "{}"}
    }))
    .unwrap()
}

#[tokio::test]
async fn turn_messages_answer_every_call_and_keep_the_cut_off_step() {
    let store = journal_store();
    let run = journal(&store);
    commit_first_step(
        &run,
        vec![
            ChatMessage::text("system", "base prompt"),
            ChatMessage::text("user", "earlier turn"),
            ChatMessage::text("assistant", "earlier answer"),
            ChatMessage::text("user", "Read both files"),
        ],
    )
    .await;
    let calls = vec![call("call-a", "read_file"), call("call-b", "read_file")];
    run.commit_model_response(
        1,
        "Reading them.",
        "",
        &calls,
        "tool_calls",
        Usage::default(),
        None,
    )
    .await
    .unwrap();
    run.commit_tool_result(
        1,
        Some("call-a"),
        "read_file",
        &json!({}),
        "    1\tfn a() {}",
    )
    .await
    .unwrap();
    // The run stopped before `call-b` returned.
    run.commit_turn_messages("").unwrap();
    let turn = super::turn_messages(&store, "run-1").unwrap().unwrap();
    assert_eq!(turn.model, "fixture-model");
    assert_eq!(turn.privacy, "off");
    let shape = turn
        .messages
        .iter()
        .map(|message| {
            (
                message.role.as_str(),
                message.tool_call_id.as_deref(),
                message.text_content(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        shape,
        [
            ("assistant", None, "Reading them.".to_string()),
            ("tool", Some("call-a"), "    1\tfn a() {}".to_string()),
            (
                "tool",
                Some("call-b"),
                super::UNANSWERED_TOOL_CALL.to_string()
            ),
        ]
    );

    // A step cut off before its response keeps the text it streamed.
    let store = journal_store();
    let run = journal(&store);
    commit_first_step(&run, vec![ChatMessage::text("user", "Explain")]).await;
    run.commit_turn_messages("The answer is that").unwrap();
    let turn = super::turn_messages(&store, "run-1").unwrap().unwrap();
    assert_eq!(turn.messages.len(), 1);
    assert_eq!(turn.messages[0].role, "assistant");
    assert_eq!(turn.messages[0].text_content(), "The answer is that");
}

#[tokio::test]
async fn turn_messages_follow_the_request_through_steering_and_summaries() {
    let (manager, state) = manager_with_thread("mock-echo").await;
    let thread = manager
        .store
        .control_thread("thread-fixture")
        .unwrap()
        .unwrap();
    let config = resolve_frozen_config(&state, &manager.store, &thread, Vec::new()).unwrap();
    put_run(&manager.store, "thread-fixture", "run-1", "running", None);
    manager
        .store
        .control_put_inbox(&ControlInboxRecord {
            id: "inbox-1".into(),
            thread_id: "thread-fixture".into(),
            target_run_id: Some("run-1".into()),
            command_id: None,
            kind: "steer".into(),
            state: "pending".into(),
            payload_json: serde_json::to_string(&AcceptedTurnV1 {
                text: "also check tests".into(),
                client_message_id: None,
                display_text: None,
                config,
                append_user: true,
                mailbox_origin: None,
                mailbox_context: Vec::new(),
                preview_runtime: None,
                answers_decision: None,
                review_from_model: None,
                unattended: false,
                worker_run_id: None,
            })
            .unwrap(),
            created_at_ms: 1,
            claimed_at_ms: None,
            resolved_at_ms: None,
        })
        .unwrap();
    let journal = RunJournal::new(
        manager.store.clone(),
        state.privacy.clone(),
        PrivacyMode::Off,
        "thread-fixture",
        "run-1",
    );
    project(
        &manager,
        "run-1",
        json!({"id": "user-1", "role": "user", "content": "Fix the bug", "runId": "run-1"}),
    );
    // Steering claimed before step 1 lands after the request, which still
    // anchors the run.
    commit_first_step(
        &journal,
        vec![
            ChatMessage::text("user", "old question"),
            ChatMessage::text("assistant", "old answer"),
            ChatMessage::text("user", "Fix the bug"),
        ],
    )
    .await;
    let first_step = manager
        .store
        .control_run_events_by_types("run-1", &["model_request_resolved"])
        .unwrap();
    let first_step: Value = serde_json::from_str(&first_step[0].data_json).unwrap();
    assert_eq!(first_step["request_index"], 2);
    // An in-run summary folded the history and moved the request up.
    journal
        .commit_context_compaction(
            2,
            &milim_agents::ContextCompaction {
                elided_tool_results: 0,
                summarized_messages: 2,
                estimated_tokens_before: 100,
                estimated_tokens_after: 10,
                context_window_tokens: 120,
                summary_error: None,
                request_index: Some(0),
                history_compacted: true,
            },
        )
        .await
        .unwrap();
    journal
        .commit_model_request(
            2,
            &request(vec![
                ChatMessage::text("user", "Fix the bug"),
                ChatMessage::text(
                    "system",
                    "Summary of the earlier conversation: - asked a question",
                ),
                ChatMessage::text("user", "also check tests"),
            ]),
        )
        .await
        .unwrap();
    journal
        .commit_model_response(
            2,
            "Fixed and tested.",
            "",
            &[],
            "stop",
            Usage::default(),
            None,
        )
        .await
        .unwrap();
    journal.commit_turn_messages("").unwrap();
    let turn = super::turn_messages(&manager.store, "run-1")
        .unwrap()
        .unwrap();
    let texts = turn
        .messages
        .iter()
        .map(|message| (message.role.as_str(), message.text_content()))
        .collect::<Vec<_>>();
    assert_eq!(
        texts,
        [
            (
                "system",
                "Summary of the earlier conversation: - asked a question".to_string()
            ),
            ("user", "also check tests".to_string()),
            ("assistant", "Fixed and tested.".to_string()),
        ]
    );

    // Steering the run consumed replays once, inside its messages; steering
    // that arrived too late replays after them.
    project(
        &manager,
        "run-1",
        json!({"id": "steer-late", "role": "user", "content": "and the docs", "runId": "run-1", "steering": true}),
    );
    project(
        &manager,
        "run-1",
        json!({"id": "assistant-1", "role": "assistant", "content": "Fixed and tested.", "runId": "run-1"}),
    );
    let replayed = control_chat_messages(
        &manager.store,
        "thread-fixture",
        &ReplayTarget {
            model: "fixture-model",
            ..AGENT_TARGET
        },
    )
    .unwrap();
    let texts = replayed
        .iter()
        .map(|message| (message.role.as_str(), message.text_content()))
        .collect::<Vec<_>>();
    assert_eq!(
        texts,
        [
            ("user", "Fix the bug".to_string()),
            (
                "system",
                "Summary of the earlier conversation: - asked a question".to_string()
            ),
            ("user", "also check tests".to_string()),
            ("assistant", "Fixed and tested.".to_string()),
            ("user", "and the docs".to_string()),
        ]
    );
}

#[tokio::test]
async fn recorded_turns_adapt_to_the_next_model_and_privacy_mode() {
    let (manager, _state) = manager_with_thread("mock-echo").await;
    put_run(&manager.store, "thread-fixture", "run-1", "cancelled", None);
    put_run(&manager.store, "thread-fixture", "run-2", "running", None);
    let journal = RunJournal::new(
        manager.store.clone(),
        Arc::new(PrivacyGate::default()),
        PrivacyMode::Off,
        "thread-fixture",
        "run-1",
    );
    commit_first_step(
        &journal,
        vec![ChatMessage::text("user", "Look at the screenshot")],
    )
    .await;
    let calls = vec![call("functions.screenshot:0", "screenshot")];
    let state = json!({"anthropic": {"model": "fixture-model", "blocks": []}});
    journal
        .commit_model_response(
            1,
            "",
            "thinking",
            &calls,
            "tool_calls",
            Usage::default(),
            Some(&state),
        )
        .await
        .unwrap();
    journal
        .commit_tool_result(
            1,
            Some("functions.screenshot:0"),
            "screenshot",
            &json!({}),
            "Captured the screen.",
        )
        .await
        .unwrap();
    let mut image = ChatMessage::text("user", "");
    image.content = Some(Content::Parts(vec![
        ContentPart::Text {
            text: "Image from screenshot:".into(),
        },
        serde_json::from_value(json!({
            "type": "image_url",
            "image_url": {"url": "data:image/png;base64,AAAA"}
        }))
        .unwrap(),
    ]));
    let mut step_two = vec![ChatMessage::text("user", "Look at the screenshot")];
    journal.prepare_model_step(2, &mut step_two).await.unwrap();
    step_two.push(image);
    journal
        .commit_model_request(2, &request(step_two))
        .await
        .unwrap();
    journal
        .commit_model_response(
            2,
            "The build is red. Contact ops@example.com.",
            "",
            &[],
            "stop",
            Usage::default(),
            None,
        )
        .await
        .unwrap();
    journal.commit_turn_messages("").unwrap();
    for (id, role, content, run) in [
        ("user-1", "user", "Look at the screenshot", "run-1"),
        ("user-2", "user", "What next?", "run-2"),
    ] {
        project(
            &manager,
            run,
            json!({"id": id, "role": role, "content": content, "runId": run}),
        );
        if run == "run-1" {
            project(
                &manager,
                run,
                json!({
                    "id": "assistant-1",
                    "role": "assistant",
                    "content": "The build is red. Contact ops@example.com.",
                    "interruption": STOPPED_BY_USER_MARKER,
                    "runId": run,
                }),
            );
        }
    }

    let same = ReplayTarget {
        model: "fixture-model",
        ..AGENT_TARGET
    };
    let replayed = control_chat_messages(&manager.store, "thread-fixture", &same).unwrap();
    let roles = replayed
        .iter()
        .map(|message| message.role.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        roles,
        ["user", "assistant", "tool", "user", "assistant", "user"]
    );
    assert_eq!(replayed[1].provider_state.as_ref(), Some(&state));
    assert_eq!(replayed[1].reasoning_content.as_deref(), Some("thinking"));
    assert_eq!(
        replayed[2].tool_call_id.as_deref(),
        Some("functions.screenshot:0")
    );
    assert!(matches!(
        &replayed[3].content,
        Some(Content::Parts(parts)) if matches!(parts[1], ContentPart::ImageUrl { .. })
    ));
    assert_eq!(
        replayed[4].text_content(),
        format!("The build is red. Contact ops@example.com.\n\n{STOPPED_BY_USER_MARKER}")
    );

    // Another model gets no foreign continuation data and portable ids.
    let other = control_chat_messages(
        &manager.store,
        "thread-fixture",
        &ReplayTarget {
            model: "other-model",
            ..AGENT_TARGET
        },
    )
    .unwrap();
    assert!(other[1].provider_state.is_none() && other[1].reasoning_content.is_none());
    let id = other[1].tool_calls.as_ref().unwrap()[0].id.clone();
    assert_eq!(id.as_deref(), Some("functions_screenshot_0"));
    assert_eq!(other[2].tool_call_id, id);

    // Redact keeps the messages but never sends image data.
    let redact = control_chat_messages(
        &manager.store,
        "thread-fixture",
        &ReplayTarget {
            privacy: PrivacyMode::Redact,
            ..same
        },
    )
    .unwrap();
    assert_eq!(redact.len(), 6);
    assert!(redact[3].text_content().contains("not replayed"));
    assert!(!serde_json::to_string(&redact)
        .unwrap()
        .contains("data:image"));

    // Block would refuse the e-mail address, so the run replays as text.
    let block = control_chat_messages(
        &manager.store,
        "thread-fixture",
        &ReplayTarget {
            privacy: PrivacyMode::Block,
            ..same
        },
    )
    .unwrap();
    let roles = block
        .iter()
        .map(|message| message.role.as_str())
        .collect::<Vec<_>>();
    assert_eq!(roles, ["user", "assistant", "user"]);
}

#[tokio::test]
async fn runs_recorded_under_redact_replay_their_work_log() {
    let (manager, _state) = manager_with_thread("mock-echo").await;
    put_run(&manager.store, "thread-fixture", "run-1", "completed", None);
    let journal = RunJournal::new(
        manager.store.clone(),
        Arc::new(PrivacyGate::default()),
        PrivacyMode::Redact,
        "thread-fixture",
        "run-1",
    );
    commit_first_step(&journal, vec![ChatMessage::text("user", "Mail a@b.com")]).await;
    journal
        .commit_model_response(1, "Done.", "", &[], "stop", Usage::default(), None)
        .await
        .unwrap();
    journal.commit_turn_messages("").unwrap();
    assert_eq!(
        super::turn_messages(&manager.store, "run-1")
            .unwrap()
            .unwrap()
            .privacy,
        "redact"
    );
    project(
        &manager,
        "run-1",
        json!({"id": "user-1", "role": "user", "content": "Mail a@b.com", "runId": "run-1"}),
    );
    project(
        &manager,
        "run-1",
        json!({"id": "assistant-1", "role": "assistant", "content": "Done.", "runId": "run-1"}),
    );
    let replayed = control_chat_messages(&manager.store, "thread-fixture", &AGENT_TARGET).unwrap();
    assert_eq!(replayed.len(), 2);
    assert_eq!(replayed[1].text_content(), "Done.");
}

/// Records which threads the tool registry was asked to let go of.
#[derive(Default)]
struct ReleaseProbe(std::sync::Mutex<Vec<String>>);

#[async_trait::async_trait]
impl milim_tools::Tool for ReleaseProbe {
    fn name(&self) -> &str {
        "release_probe"
    }
    fn description(&self) -> &str {
        "Records thread releases."
    }
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn effect(&self) -> milim_tools::ToolEffect {
        milim_tools::ToolEffect::ReadOnly
    }
    fn release_thread(&self, thread_id: &str) {
        self.0.lock().unwrap().push(thread_id.to_string());
    }
    async fn invoke(&self, _args: Value) -> milim_core::Result<Value> {
        Ok(json!({}))
    }
}

#[tokio::test]
async fn deleted_archived_and_moved_threads_release_their_tool_state() {
    let store = Arc::new(UserDataStore::new(Database::open_in_memory().unwrap()).unwrap());
    let manager = RunManager::new(store, "Fixture desktop").unwrap();
    let probe = Arc::new(ReleaseProbe::default());
    let mut tools = milim_tools::ToolRegistry::new();
    tools.register(probe.clone());
    let state = AppState::new(Arc::new(TestBackend::new()), ServerConfiguration::default())
        .with_tools(tools)
        .with_control(manager.clone());
    let command = |id: &str, kind: ControlCommandKindV1, payload: Value| {
        let (manager, state) = (manager.clone(), state.clone());
        let id = id.to_string();
        let thread_id = (!matches!(kind, ControlCommandKindV1::ThreadCreate))
            .then(|| "thread-probe".to_string());
        async move {
            let mut command = ControlCommandV1 {
                command_id: id,
                kind,
                thread_id,
                expected_revision: None,
                payload,
                confirmation_token: None,
            };
            let mut result = manager
                .command(state.clone(), None, command.clone())
                .await
                .unwrap();
            if result.status == ControlCommandStatusV1::NeedsConfirmation {
                command.confirmation_token = result.confirmation_token;
                result = manager.command(state, None, command).await.unwrap();
            }
            assert_eq!(result.status, ControlCommandStatusV1::Applied, "{result:?}");
        }
    };
    let released = || probe.0.lock().unwrap().clone();
    command(
        "create",
        ControlCommandKindV1::ThreadCreate,
        json!({"id": "thread-probe", "title": "Probe", "settings": {"model": "mock-echo"}}),
    )
    .await;
    for (id, payload) in [
        ("folder", json!({"workspace": "/tmp/first"})),
        ("same-folder", json!({"workspace": "/tmp/first"})),
        ("memory", json!({"memory": false})),
    ] {
        command(
            id,
            ControlCommandKindV1::ThreadSetExecutionSettings,
            payload,
        )
        .await;
    }
    assert_eq!(released(), ["thread-probe"], "only a real move releases");
    command(
        "rename",
        ControlCommandKindV1::ThreadRename,
        json!({"title": "Renamed"}),
    )
    .await;
    command(
        "unarchive",
        ControlCommandKindV1::ThreadArchive,
        json!({"archived": false}),
    )
    .await;
    assert_eq!(released().len(), 1);
    command(
        "archive",
        ControlCommandKindV1::ThreadArchive,
        json!({"archived": true}),
    )
    .await;
    command("delete", ControlCommandKindV1::ThreadDelete, json!({})).await;
    assert_eq!(released(), ["thread-probe"; 3]);
}

/// The per-turn context message a turn's request is sent with.
fn turn_context_text(detail: &str) -> String {
    format!(
        "Context for this turn, captured when it started (re-check git state before relying on it):\n{detail}"
    )
}

const HISTORY_SUMMARY: &str = "Summary of the earlier conversation (older turns were condensed to save context; re-run tools if you need exact output):\n- asked an old question";

fn compaction(request_index: usize, history_compacted: bool) -> milim_agents::ContextCompaction {
    milim_agents::ContextCompaction {
        elided_tool_results: 0,
        summarized_messages: 3,
        estimated_tokens_before: 100,
        estimated_tokens_after: 10,
        context_window_tokens: 120,
        summary_error: None,
        request_index: Some(request_index),
        history_compacted,
    }
}

/// A thread with one earlier turn and the turn of `run-1`, whose run
/// summarized the earlier turn before its request, answered, and was
/// followed by another user turn. Returns the run's last request.
async fn thread_with_compacted_history() -> (Arc<RunManager>, Vec<ChatMessage>) {
    let (manager, state) = manager_with_thread("test-echo").await;
    put_run(&manager.store, "thread-fixture", "run-0", "completed", None);
    put_run(&manager.store, "thread-fixture", "run-1", "running", None);
    put_run(&manager.store, "thread-fixture", "run-2", "running", None);
    project(
        &manager,
        "run-0",
        json!({"id": "user-0", "role": "user", "content": "old question", "runId": "run-0"}),
    );
    project(
        &manager,
        "run-0",
        json!({
            "id": "assistant-0", "role": "assistant", "content": "old answer", "runId": "run-0",
            "turnContext": turn_context_text("turn 0"),
        }),
    );
    project(
        &manager,
        "run-1",
        json!({"id": "user-1", "role": "user", "content": "Fix the bug", "runId": "run-1"}),
    );
    let journal = RunJournal::new(
        manager.store.clone(),
        state.privacy.clone(),
        PrivacyMode::Off,
        "thread-fixture",
        "run-1",
    );
    // What a run sends first: the system prompt, the thread, and this turn's
    // context right before its request.
    let mut sent = vec![ChatMessage::text("system", "base prompt")];
    sent.extend(control_chat_messages(&manager.store, "thread-fixture", &AGENT_TARGET).unwrap());
    let texts = sent
        .iter()
        .map(ChatMessage::text_content)
        .collect::<Vec<_>>();
    assert_eq!(
        texts,
        [
            "base prompt",
            turn_context_text("turn 0").as_str(),
            "old question",
            "old answer",
            "Fix the bug"
        ]
    );
    sent.insert(4, ChatMessage::text("system", turn_context_text("turn 1")));
    commit_first_step(&journal, sent).await;
    // The provider rejected that as too long, so the run summarized the
    // history and sent the request again.
    let compacted = vec![
        ChatMessage::text("system", "base prompt"),
        ChatMessage::text("system", HISTORY_SUMMARY),
        ChatMessage::text("system", turn_context_text("turn 1")),
        ChatMessage::text("user", "Fix the bug"),
    ];
    journal
        .commit_context_compaction(1, &compaction(3, true))
        .await
        .unwrap();
    journal
        .commit_model_request(1, &request(compacted.clone()))
        .await
        .unwrap();
    journal
        .commit_model_response(1, "Fixed.", "", &[], "stop", Usage::default(), None)
        .await
        .unwrap();
    journal.commit_turn_messages("").unwrap();
    project(
        &manager,
        "run-1",
        json!({
            "id": "assistant-1", "role": "assistant", "content": "Fixed.", "runId": "run-1",
            "turnContext": turn_context_text("turn 1"),
        }),
    );
    project(
        &manager,
        "run-2",
        json!({"id": "user-2", "role": "user", "content": "and the tests?", "runId": "run-2"}),
    );
    (manager, compacted)
}

fn replayed_texts(manager: &RunManager, target: &ReplayTarget<'_>) -> Vec<String> {
    control_chat_messages(&manager.store, "thread-fixture", target)
        .unwrap()
        .iter()
        .map(ChatMessage::text_content)
        .collect()
}

#[tokio::test]
async fn a_run_that_compacts_earlier_turns_records_the_history_for_later_turns() {
    let (manager, compacted) = thread_with_compacted_history().await;
    let turn = super::turn_messages(&manager.store, "run-1")
        .unwrap()
        .unwrap();
    let history = turn.history.expect("the compacted history is recorded");
    assert_eq!(history.rows.request_id, "user-1");
    assert_eq!(history.rows.rows, 2);
    // The request's own context replays from the timeline, not from here.
    assert_eq!(
        history
            .messages
            .iter()
            .map(ChatMessage::text_content)
            .collect::<Vec<_>>(),
        [HISTORY_SUMMARY]
    );

    // The next turn starts from the run's last request, byte for byte, then
    // the run's answer and the new request.
    let replayed = control_chat_messages(&manager.store, "thread-fixture", &AGENT_TARGET).unwrap();
    assert_eq!(
        serde_json::to_value(&replayed[..3]).unwrap(),
        serde_json::to_value(&compacted[1..]).unwrap()
    );
    assert_eq!(
        replayed[3..]
            .iter()
            .map(|message| (message.role.as_str(), message.text_content()))
            .collect::<Vec<_>>(),
        [
            ("assistant", "Fixed.".to_string()),
            ("user", "and the tests?".to_string())
        ]
    );

    // The checkpoint is replay state: the transcript still holds every
    // message, and none was added.
    let rows = manager
        .store
        .control_projected_messages("thread-fixture")
        .unwrap()
        .into_iter()
        .map(|raw| serde_json::from_str::<Value>(&raw).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        rows.iter()
            .map(|row| row["content"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "old question",
            "old answer",
            "Fix the bug",
            "Fixed.",
            "and the tests?"
        ]
    );
    assert!(rows.iter().all(|row| row.get("compaction").is_none()));

    // Another model still starts from the summary; a request without tools
    // replays no run's own messages, so it gets the thread as it is.
    let switched = replayed_texts(
        &manager,
        &ReplayTarget {
            model: "another-model",
            ..AGENT_TARGET
        },
    );
    assert_eq!(switched[0], HISTORY_SUMMARY);
    let chat = replayed_texts(
        &manager,
        &ReplayTarget {
            tools: false,
            ..AGENT_TARGET
        },
    );
    assert!(!chat.contains(&HISTORY_SUMMARY.to_string()));
    assert!(chat.contains(&"old question".to_string()));

    // Deleting a later message leaves the history before the request as it
    // was, so the checkpoint still stands.
    delete_row(&manager, "user-2");
    assert_eq!(
        replayed_texts(&manager, &AGENT_TARGET),
        [HISTORY_SUMMARY, "Fix the bug", "Fixed."]
    );
}

/// Take a message out of the fixture thread's timeline, as `message.delete`
/// and regenerate do.
fn delete_row(manager: &RunManager, id: &str) {
    manager
        .persist_and_emit(
            "thread-fixture",
            None,
            "message_deleted",
            json!({ "message_id": id }),
        )
        .unwrap();
}

#[tokio::test]
async fn a_history_checkpoint_gives_way_when_the_timeline_before_it_changes() {
    // Deleting a message the checkpoint stands for: what is left replays as
    // it is. The summary still describes the deleted message, so it goes.
    let (manager, _) = thread_with_compacted_history().await;
    delete_row(&manager, "assistant-0");
    let texts = replayed_texts(&manager, &AGENT_TARGET);
    assert_eq!(
        texts,
        [
            "old question",
            turn_context_text("turn 1").as_str(),
            "Fix the bug",
            "Fixed.",
            "and the tests?"
        ],
        "nothing deleted comes back and nothing kept is lost"
    );

    // Regenerating deletes the run's reply. A summary of the history can sit
    // among the run's own messages, so without them the checkpoint is not
    // used and the earlier turns replay in full.
    let (manager, _) = thread_with_compacted_history().await;
    for id in ["user-2", "assistant-1"] {
        delete_row(&manager, id);
    }
    assert_eq!(
        replayed_texts(&manager, &AGENT_TARGET),
        [
            turn_context_text("turn 0").as_str(),
            "old question",
            "old answer",
            "Fix the bug"
        ]
    );

    // A changed message keeps its id but not its text.
    let (manager, _) = thread_with_compacted_history().await;
    let checkpoint = super::turn_messages(&manager.store, "run-1")
        .unwrap()
        .unwrap()
        .history
        .unwrap();
    let rows = manager
        .store
        .control_projected_messages("thread-fixture")
        .unwrap()
        .into_iter()
        .map(|raw| serde_json::from_str::<Value>(&raw).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        super::super::provider::HistoryRows::of(&rows[..2], &rows[2]).as_ref(),
        Some(&checkpoint.rows)
    );
    let mut edited = rows.clone();
    edited[1]["content"] = json!("a different answer");
    assert_ne!(
        super::super::provider::HistoryRows::of(&edited[..2], &edited[2]).as_ref(),
        Some(&checkpoint.rows)
    );
}

#[tokio::test]
async fn history_is_not_recorded_when_its_extent_is_uncertain() {
    let (manager, state) = manager_with_thread("test-echo").await;
    put_run(&manager.store, "thread-fixture", "run-1", "running", None);
    for (id, role, content) in [
        ("user-0", "user", "old question"),
        ("assistant-0", "assistant", "old answer"),
        ("user-1", "user", "Fix the bug"),
    ] {
        project(
            &manager,
            "run-1",
            json!({"id": id, "role": role, "content": content}),
        );
    }
    let journal = RunJournal::new(
        manager.store.clone(),
        state.privacy.clone(),
        PrivacyMode::Off,
        "thread-fixture",
        "run-1",
    );
    // A system message before the request that is not recognizably this
    // turn's context could as well be history.
    commit_first_step(
        &journal,
        vec![
            ChatMessage::text("system", "base prompt"),
            ChatMessage::text("user", "old question"),
            ChatMessage::text("assistant", "old answer"),
            ChatMessage::text("system", "Linked thread context"),
            ChatMessage::text("user", "Fix the bug"),
        ],
    )
    .await;
    assert!(manager
        .store
        .control_run_events_by_types("run-1", &["request_history_resolved"])
        .unwrap()
        .is_empty());
    journal
        .commit_context_compaction(1, &compaction(3, true))
        .await
        .unwrap();
    journal
        .commit_model_request(
            1,
            &request(vec![
                ChatMessage::text("system", "base prompt"),
                ChatMessage::text("system", HISTORY_SUMMARY),
                ChatMessage::text("system", "Linked thread context"),
                ChatMessage::text("user", "Fix the bug"),
            ]),
        )
        .await
        .unwrap();
    journal.commit_turn_messages("partial").unwrap();
    let turn = super::turn_messages(&manager.store, "run-1")
        .unwrap()
        .unwrap();
    assert!(turn.history.is_none());

    // A run that only compacted its own steps has no history to record.
    let (manager, state) = manager_with_thread("test-echo").await;
    put_run(&manager.store, "thread-fixture", "run-1", "running", None);
    for (id, role, content) in [
        ("user-0", "user", "old question"),
        ("assistant-0", "assistant", "old answer"),
        ("user-1", "user", "Fix the bug"),
    ] {
        project(
            &manager,
            "run-1",
            json!({"id": id, "role": role, "content": content}),
        );
    }
    let journal = RunJournal::new(
        manager.store.clone(),
        state.privacy.clone(),
        PrivacyMode::Off,
        "thread-fixture",
        "run-1",
    );
    let sent = vec![
        ChatMessage::text("system", "base prompt"),
        ChatMessage::text("user", "old question"),
        ChatMessage::text("assistant", "old answer"),
        ChatMessage::text("user", "Fix the bug"),
    ];
    commit_first_step(&journal, sent).await;
    assert_eq!(
        manager
            .store
            .control_run_events_by_types("run-1", &["request_history_resolved"])
            .unwrap()
            .len(),
        1
    );
    journal
        .commit_context_compaction(1, &compaction(3, false))
        .await
        .unwrap();
    journal.commit_turn_messages("partial").unwrap();
    let turn = super::turn_messages(&manager.store, "run-1")
        .unwrap()
        .unwrap();
    assert!(turn.history.is_none());
}

/// A provider with a real context limit. It rejects a request whose
/// conversation (everything but system messages) is over `limit` characters
/// the way providers do, writes a summary when asked for one, and otherwise
/// answers in a word.
struct LimitedBackend {
    limit: usize,
    /// Requests received, rejected ones included.
    requests: AtomicUsize,
    /// Summaries written.
    summaries: AtomicUsize,
}

impl LimitedBackend {
    fn is_summary_request(request: &CompletionRequest) -> bool {
        let opens = |message: Option<&ChatMessage>, start: &str| {
            message.is_some_and(|message| message.text_content().starts_with(start))
        };
        opens(request.messages.first(), "Condense the earlier part")
            || opens(request.messages.last(), "[Context compaction request]")
    }
}

#[async_trait::async_trait]
impl milim_inference::ModelService for LimitedBackend {
    fn name(&self) -> &str {
        "limited"
    }

    async fn list_models(&self) -> milim_core::Result<Vec<milim_core::api::openai::Model>> {
        Ok(vec![milim_core::api::openai::Model::local("test-echo", 0)])
    }

    async fn stream(
        &self,
        request: CompletionRequest,
    ) -> milim_core::Result<milim_inference::EventStream> {
        let conversation = request
            .messages
            .iter()
            .filter(|message| message.role != "system")
            .map(|message| message.text_content().chars().count())
            .sum::<usize>();
        self.requests.fetch_add(1, Ordering::SeqCst);
        if conversation > self.limit {
            return Err(milim_core::Error::Upstream(
                "x chat/completions -> 400 Bad Request: This model's maximum context length is 1000 tokens. However, your messages resulted in 3000 tokens (context_length_exceeded)".into(),
            ));
        }
        let text = if Self::is_summary_request(&request) {
            self.summaries.fetch_add(1, Ordering::SeqCst);
            "- the user sent two long notes"
        } else {
            "Noted."
        };
        Ok(Box::pin(futures::stream::iter(vec![
            Ok(milim_inference::StreamEvent::Delta(
                milim_inference::DeltaEvent::text(text),
            )),
            Ok(milim_inference::StreamEvent::Done {
                finish_reason: "stop".into(),
                usage: Usage::new(1, 1),
            }),
        ])))
    }

    async fn embed(&self, _model: &str, inputs: Vec<String>) -> milim_core::Result<Vec<Vec<f32>>> {
        Ok(inputs.into_iter().map(|_| vec![0.0]).collect())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_compacted_in_one_turn_starts_the_next_turn_from_the_compacted_history() {
    let backend = Arc::new(LimitedBackend {
        limit: 10_000,
        requests: AtomicUsize::new(0),
        summaries: AtomicUsize::new(0),
    });
    let summaries = || backend.summaries.load(Ordering::SeqCst);
    let store = Arc::new(UserDataStore::new(Database::open_in_memory().unwrap()).unwrap());
    let manager = RunManager::new(store, "Fixture desktop").unwrap();
    let mut tools = milim_tools::ToolRegistry::new();
    tools.register(Arc::new(milim_tools::EchoTool));
    let state = AppState::new(backend.clone(), ServerConfiguration::default())
        .with_tools(tools)
        .with_control(manager.clone());
    let created = manager
        .command(
            state.clone(),
            None,
            ControlCommandV1 {
                command_id: "create".into(),
                kind: ControlCommandKindV1::ThreadCreate,
                thread_id: None,
                expected_revision: None,
                payload: json!({
                    "id": "thread-fixture",
                    "title": "Fixture",
                    "settings": { "model": "test-echo", "privacy": "off", "toolApproval": "review" }
                }),
                confirmation_token: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(created.status, ControlCommandStatusV1::Applied);

    // Two long turns fit; the third does not, so its run summarizes the
    // first two and sends its request again.
    let note = |name: &str| format!("{name} note: {}", "n".repeat(4_000));
    send_turn(&manager, &state, "send-1", &note("first")).await;
    send_turn(&manager, &state, "send-2", &note("second")).await;
    assert_eq!(summaries(), 0);
    let third = send_turn(&manager, &state, "send-3", &note("third")).await;
    assert_eq!(summaries(), 1);
    let third = committed_requests(&manager.store, &third);
    assert_eq!(third.len(), 2, "rejected once, then sent compacted");
    let compacted = third[1].as_array().unwrap();
    let has = |messages: &[Value], needle: &str| {
        messages.iter().any(|message| {
            message["content"]
                .as_str()
                .is_some_and(|text| text.contains(needle))
        })
    };
    assert!(has(&third[0].as_array().unwrap()[..], "first note"));
    assert!(has(compacted, "- the user sent two long notes"));
    assert!(!has(compacted, "first note") && !has(compacted, "second note"));
    assert!(has(compacted, "third note"));

    // The next turn: before this was recorded, the thread came back in full
    // here, was rejected again, and was summarized all over again.
    let requests_before = backend.requests.load(Ordering::SeqCst);
    let fourth = send_turn(&manager, &state, "send-4", "and now?").await;
    let fourth = committed_requests(&manager.store, &fourth);
    assert_eq!(fourth.len(), 1, "the first request fits");
    assert_eq!(summaries(), 1, "nothing is summarized twice");
    assert_eq!(
        backend.requests.load(Ordering::SeqCst),
        requests_before + 1,
        "one request, not rejected"
    );
    let next = fourth[0].as_array().unwrap();
    assert_eq!(
        &next[..compacted.len()],
        compacted.as_slice(),
        "the next turn extends the previous turn's last request"
    );
    let rest = next[compacted.len()..]
        .iter()
        .map(|message| message["role"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(rest, ["assistant", "system", "user"]);
    assert_eq!(next.last().unwrap()["content"], "and now?");

    // The transcript the user sees still holds every message.
    let rows = manager
        .store
        .control_projected_messages("thread-fixture")
        .unwrap();
    assert_eq!(rows.len(), 8);
    assert!(rows.iter().any(|row| row.contains("first note")));
    assert!(!rows.iter().any(|row| row.contains("\"compaction\"")));
}
