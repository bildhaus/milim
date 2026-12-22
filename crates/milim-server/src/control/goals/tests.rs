use super::*;
use async_trait::async_trait;
use milim_core::api::openai::{Model, Usage};
use milim_core::config::ServerConfiguration;
use milim_inference::{DeltaEvent, EventStream, ModelService, StreamEvent};
use milim_storage::Database;

const THREAD: &str = "goal-chat";

/// Answers controller calls from a script, last entry repeating.
struct Controller(Mutex<Vec<&'static str>>);

#[async_trait]
impl ModelService for Controller {
    fn name(&self) -> &str {
        "controller"
    }
    async fn list_models(&self) -> Result<Vec<Model>> {
        Ok(vec![])
    }
    async fn stream(&self, _: CompletionRequest) -> Result<EventStream> {
        let mut script = self.0.lock().unwrap();
        let reply = if script.len() > 1 {
            script.remove(0)
        } else {
            script[0]
        };
        Ok(Box::pin(futures::stream::iter([
            Ok(StreamEvent::Delta(DeltaEvent::text(reply))),
            Ok(StreamEvent::Done {
                finish_reason: "stop".into(),
                usage: Usage::new(1, 1),
            }),
        ])))
    }
    async fn embed(&self, _: &str, _: Vec<String>) -> Result<Vec<Vec<f32>>> {
        Ok(vec![])
    }
}

const GO: &str = r#"{"status":"continue","reason":"more to do","next":"Write the tests"}"#;
const DONE: &str = r#"Sure: ```json
{"status":"complete","reason":"All done","next":""}
```"#;

async fn fixture(script: &[&'static str]) -> (Arc<RunManager>, AppState) {
    let store = Arc::new(UserDataStore::new(Database::open_in_memory().unwrap()).unwrap());
    let manager = RunManager::new(store, "Fixture").unwrap();
    let service = Arc::new(Controller(Mutex::new(script.to_vec())));
    let state =
        AppState::new(service, ServerConfiguration::default()).with_control(manager.clone());
    let create = command(
        "create",
        ControlCommandKindV1::ThreadCreate,
        json!({
            "id": THREAD,
            "title": "Goal",
            "settings": { "model": "mock-echo", "privacy": "off", "toolApproval": "review" },
        }),
    );
    manager.command(state.clone(), None, create).await.unwrap();
    (manager, state)
}

fn command(id: &str, kind: ControlCommandKindV1, payload: Value) -> ControlCommandV1 {
    ControlCommandV1 {
        command_id: id.into(),
        thread_id: (kind != ControlCommandKindV1::ThreadCreate).then(|| THREAD.into()),
        kind,
        expected_revision: None,
        payload,
        confirmation_token: None,
    }
}

fn start(manager: &Arc<RunManager>, state: &AppState, goal: Value) -> Result<Value> {
    manager.desktop_goals(
        state.clone(),
        serde_json::from_value(json!({ "kind": "start", "thread": THREAD, "goal": goal })).unwrap(),
    )
}

async fn settled(manager: &Arc<RunManager>, state: &AppState) -> Value {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let goals = manager.desktop_goals(state.clone(), Action::List).unwrap();
            if goals[THREAD]["status"] != "running" && !manager.goal_is_running(THREAD) {
                break goals[THREAD].clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("goal settled")
}

fn transcript(manager: &RunManager) -> Vec<(String, String)> {
    manager
        .store
        .control_messages(THREAD)
        .unwrap()
        .iter()
        .map(|raw| serde_json::from_str::<Value>(raw).unwrap())
        .map(|message| {
            (
                message["role"].as_str().unwrap().into(),
                message["content"].as_str().unwrap().into(),
            )
        })
        .collect()
}

fn user_turns(manager: &RunManager) -> Vec<String> {
    transcript(manager)
        .into_iter()
        .filter(|(role, _)| role == "user")
        .map(|(_, content)| content)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_goal_runs_turns_until_the_controller_completes_it() {
    let (manager, state) = fixture(&[GO, DONE]).await;
    let mut events = manager.subscribe();
    start(&manager, &state, json!({ "objective": "Ship the parser" })).unwrap();
    assert!(start(&manager, &state, json!({ "objective": "Again" })).is_err());
    let goal = settled(&manager, &state).await;
    assert_eq!(goal["status"], "complete", "{goal}");
    assert_eq!(goal["turns"], 2);
    assert_eq!(goal["lastReason"], "All done");
    // The transcript shows the plain prompts, not the controller framing.
    assert_eq!(user_turns(&manager), ["Ship the parser", "Write the tests"]);
    // The model still gets the objective on each turn.
    assert!(transcript(&manager)[3]
        .1
        .contains("Objective: Ship the parser"));
    let mut mirrored = Vec::new();
    while let Ok(event) = events.try_recv() {
        if event.event_type == "goal.updated" {
            mirrored.push(event.data["goal"]["status"].as_str().unwrap().to_string());
        }
    }
    assert_eq!(mirrored.first().map(String::as_str), Some("running"));
    assert_eq!(mirrored.last().map(String::as_str), Some("complete"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_goal_stops_at_its_turn_cap_and_on_an_unreadable_decision() {
    let (manager, state) = fixture(&[GO]).await;
    start(
        &manager,
        &state,
        json!({ "objective": "Loop", "developerMaxTurns": 2 }),
    )
    .unwrap();
    let goal = settled(&manager, &state).await;
    assert_eq!(goal["status"], "paused", "{goal}");
    assert_eq!(goal["turns"], 2);
    assert_eq!(user_turns(&manager).len(), 2);

    let (manager, state) = fixture(&["I think we should keep going"]).await;
    start(&manager, &state, json!({ "objective": "Loop" })).unwrap();
    let goal = settled(&manager, &state).await;
    assert_eq!(goal["status"], "blocked", "{goal}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pausing_stops_the_turn_and_a_restart_never_resumes_alone() {
    let (manager, state) = fixture(&[GO]).await;
    let long = "x".repeat(4_000);
    start(&manager, &state, json!({ "objective": long })).unwrap();
    tokio::time::sleep(Duration::from_millis(60)).await;
    manager
        .desktop_goals(
            state.clone(),
            Action::Pause {
                thread: THREAD.into(),
                reason: "Paused for edits.".into(),
            },
        )
        .unwrap();
    let goal = settled(&manager, &state).await;
    assert_eq!(goal["status"], "paused");
    assert_eq!(goal["lastReason"], "Paused for edits.");
    assert_eq!(goal["turns"], 0);
    assert_eq!(user_turns(&manager).len(), 1);

    manager
        .edit_goal(THREAD, |goal| goal.status = Status::Running)
        .unwrap();
    let reopened = RunManager::new(manager.store.clone(), "Fixture").unwrap();
    let goals = reopened.desktop_goals(state.clone(), Action::List).unwrap();
    assert_eq!(goals[THREAD]["status"], "paused");
    assert!(!reopened.goal_is_running(THREAD));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_queued_user_message_takes_the_chat_back_from_a_goal() {
    let (manager, state) = fixture(&[GO]).await;
    start(
        &manager,
        &state,
        json!({ "objective": "Long work ".repeat(20) }),
    )
    .unwrap();
    tokio::time::sleep(Duration::from_millis(60)).await;
    let sent = manager
        .command(
            state.clone(),
            None,
            command(
                "user",
                ControlCommandKindV1::TurnSend,
                json!({ "text": "Stop and look at this" }),
            ),
        )
        .await
        .unwrap();
    assert_eq!(sent.status, ControlCommandStatusV1::Queued);
    let goal = settled(&manager, &state).await;
    assert_eq!(goal["status"], "paused", "{goal}");
    assert_eq!(goal["turns"], 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deleting_a_goal_leaves_nothing_to_adopt_again() {
    let (manager, state) = fixture(&[DONE]).await;
    start(&manager, &state, json!({ "objective": "Ship" })).unwrap();
    settled(&manager, &state).await;
    let goals = manager
        .desktop_goals(
            state.clone(),
            Action::Forget {
                thread: THREAD.into(),
            },
        )
        .unwrap();
    assert_eq!(goals, json!({}));
    assert!(start(&manager, &state, json!({ "objective": "  " })).is_err());
}

#[test]
fn decisions_are_read_from_prose_and_fail_closed() {
    assert_eq!(parse_decision(DONE).0, Decision::Complete);
    assert_eq!(
        parse_decision("use {braces} then {\"status\":\"continue\",\"next\":\"go\"}"),
        (
            Decision::Continue,
            "No reason provided.".into(),
            "go".into()
        )
    );
    for raw in ["", "{bad json", "[]", r#"{"status":"maybe"}"#] {
        assert_eq!(parse_decision(raw).0, Decision::Blocked, "{raw}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_edited_message_replaces_everything_after_it() {
    let (manager, state) = fixture(&[GO]).await;
    let send = |id: &'static str, payload: Value| {
        let (manager, state) = (manager.clone(), state.clone());
        async move {
            let sent = manager
                .command(
                    state,
                    None,
                    command(id, ControlCommandKindV1::TurnSend, payload),
                )
                .await
                .unwrap();
            while manager.run_is_active(THREAD, sent.run_id.as_deref().unwrap_or_default()) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            sent
        }
    };
    send("one", json!({ "text": "first", "client_message_id": "m1" })).await;
    send(
        "two",
        json!({ "text": "second", "client_message_id": "m2" }),
    )
    .await;
    send(
        "three",
        json!({ "text": "third", "client_message_id": "m3" }),
    )
    .await;
    // A stored native session has seen the messages about to be removed.
    manager
        .store
        .control_compare_and_set_runtime_session(
            THREAD,
            "codexThreadId:work",
            None,
            Some("native-1"),
            Some("m3"),
        )
        .unwrap();
    let missing = send(
        "bad",
        json!({ "text": "x", "replace_message_id": "not-there" }),
    )
    .await;
    assert_eq!(missing.status, ControlCommandStatusV1::Failed);
    assert_eq!(user_turns(&manager), ["first", "second", "third"]);

    let edited = send(
        "edit",
        json!({ "text": "second, edited", "client_message_id": "m4", "replace_message_id": "m2" }),
    )
    .await;
    assert_eq!(
        edited.status,
        ControlCommandStatusV1::Accepted,
        "{edited:?}"
    );
    assert_eq!(
        transcript(&manager),
        [
            ("user".into(), "first".into()),
            ("assistant".into(), "Echo: first".into()),
            ("user".into(), "second, edited".into()),
            ("assistant".into(), "Echo: second, edited".into()),
        ]
    );
    let stored = manager.store.control_thread(THREAD).unwrap().unwrap();
    assert!(!stored.session_json.contains("native-1"));
}
