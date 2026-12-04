use std::collections::HashMap;

use milim_core::api::openai::{
    ChatMessage, Content, ContentPart, ImageUrl, ReasoningEffort, Tool, ToolFunction,
};
use milim_inference::{
    anthropic::AnthropicBackend, CompletionRequest, ModelService, SamplingParams,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;

#[derive(Debug)]
struct CapturedRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: serde_json::Value,
}

async fn spawn_once(
    response_body: &'static str,
    content_type: &'static str,
) -> (String, oneshot::Receiver<CapturedRequest>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = oneshot::channel();

    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut bytes = Vec::new();
        let mut buf = [0u8; 1024];

        loop {
            let n = socket.read(&mut buf).await.unwrap();
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&buf[..n]);
            if request_complete(&bytes) {
                break;
            }
        }

        let captured = parse_request(&bytes);
        let _ = tx.send(captured);

        let resp = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\n\r\n{}",
            response_body.len(),
            response_body
        );
        socket.write_all(resp.as_bytes()).await.unwrap();
    });

    (format!("http://{addr}/v1"), rx)
}

/// Serve one scripted `(status, content type, body)` response per connection,
/// in order, closing each connection so every request opens a new one.
async fn spawn_sequence(
    responses: Vec<(&'static str, &'static str, &'static str)>,
) -> (
    String,
    tokio::sync::mpsc::UnboundedReceiver<CapturedRequest>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();

    tokio::spawn(async move {
        for (status, content_type, body) in responses {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            let mut buf = [0u8; 1024];
            loop {
                let n = socket.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                bytes.extend_from_slice(&buf[..n]);
                if request_complete(&bytes) {
                    break;
                }
            }
            let _ = tx.send(parse_request(&bytes));
            let resp = format!(
                "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(resp.as_bytes()).await.unwrap();
        }
    });

    (format!("http://{addr}/v1"), rx)
}

const MINIMAL_SSE: &str = concat!(
    "event: message_start\n",
    r#"data: {"type":"message_start","message":{"usage":{"input_tokens":5,"cache_read_input_tokens":40,"output_tokens":0}}}"#,
    "\n\n",
    "event: content_block_delta\n",
    r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"ok"}}"#,
    "\n\n",
    "event: message_delta\n",
    r#"data: {"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":2}}"#,
    "\n\n",
    "event: message_stop\n",
    r#"data: {"type":"message_stop"}"#,
    "\n\n"
);

fn request_complete(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return false;
    };
    let len = head
        .lines()
        .find_map(|l| {
            l.strip_prefix("Content-Length:")
                .or_else(|| l.strip_prefix("content-length:"))
        })
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    body.len() >= len
}

fn parse_request(bytes: &[u8]) -> CapturedRequest {
    let text = String::from_utf8_lossy(bytes);
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let mut lines = head.lines();
    let first = lines.next().unwrap();
    let mut first_parts = first.split_whitespace();
    let method = first_parts.next().unwrap().to_string();
    let path = first_parts.next().unwrap().to_string();
    let headers = lines
        .filter_map(|line| {
            let (k, v) = line.split_once(':')?;
            Some((k.to_ascii_lowercase(), v.trim().to_string()))
        })
        .collect();
    let body = if body.trim().is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_str(body).unwrap()
    };

    CapturedRequest {
        method,
        path,
        headers,
        body,
    }
}

fn basic_req(model: &str) -> CompletionRequest {
    CompletionRequest {
        model: model.to_string(),
        messages: vec![
            ChatMessage::text("system", "Be concise."),
            ChatMessage::text("user", "Hello"),
        ],
        tools: vec![],
        tool_choice: None,
        response_format: None,
        prompt: None,
        suffix: None,
        sampling: SamplingParams {
            max_tokens: Some(64),
            temperature: Some(0.2),
            stop: vec!["END".to_string()],
            ..Default::default()
        },
        reasoning_effort: None,
    }
}

#[tokio::test]
async fn lists_anthropic_models_with_required_headers() {
    let body = r#"{"data":[{"id":"claude-sonnet-4-20250514","display_name":"Claude Sonnet 4","max_input_tokens":200000,"max_tokens":64000}],"has_more":false}"#;
    let (base, captured) = spawn_once(body, "application/json").await;
    let backend = AnthropicBackend::new("anthropic", base, Some("sk-ant-test".to_string()));

    let models = backend.list_models().await.unwrap();
    let req = captured.await.unwrap();

    assert_eq!(req.method, "GET");
    assert_eq!(req.path, "/v1/models");
    assert_eq!(
        req.headers.get("x-api-key").map(String::as_str),
        Some("sk-ant-test")
    );
    assert_eq!(
        req.headers.get("anthropic-version").map(String::as_str),
        Some("2023-06-01")
    );
    assert_eq!(models[0].id, "claude-sonnet-4-20250514");
    assert_eq!(models[0].owned_by, "anthropic");
    assert_eq!(models[0].context_length, Some(200_000));
    assert_eq!(models[0].max_completion_tokens, Some(64_000));
}

#[tokio::test]
async fn streams_text_and_builds_messages_body() {
    let sse = concat!(
        "event: message_start\n",
        r#"data: {"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","content":[],"model":"claude-sonnet-4-20250514","stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":7,"output_tokens":1}}}"#,
        "\n\n",
        "event: content_block_start\n",
        r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
        "\n\n",
        "event: content_block_delta\n",
        r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hello"}}"#,
        "\n\n",
        "event: message_delta\n",
        r#"data: {"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":3}}"#,
        "\n\n",
        "event: message_stop\n",
        r#"data: {"type":"message_stop"}"#,
        "\n\n"
    );
    let (base, captured) = spawn_once(sse, "text/event-stream").await;
    let backend = AnthropicBackend::new("anthropic", base, Some("sk-ant-test".to_string()));

    let mut input = basic_req("claude-sonnet-4-20250514");
    input.reasoning_effort = Some(ReasoningEffort::High);
    let out = backend.complete(input).await.unwrap();
    let req = captured.await.unwrap();

    assert_eq!(req.method, "POST");
    assert_eq!(req.path, "/v1/messages");
    assert_eq!(req.body["model"], "claude-sonnet-4-20250514");
    assert_eq!(
        req.body["system"],
        serde_json::json!([{
            "type": "text",
            "text": "Be concise.",
            "cache_control": { "type": "ephemeral" }
        }])
    );
    assert_eq!(req.body["messages"][0]["role"], "user");
    assert_eq!(
        req.body["messages"][0]["content"],
        serde_json::json!([{
            "type": "text",
            "text": "Hello",
            "cache_control": { "type": "ephemeral" }
        }])
    );
    assert_eq!(req.body["max_tokens"], 64);
    let temp = req.body["temperature"].as_f64().unwrap();
    assert!((temp - 0.2).abs() < 0.000_001, "temperature was {temp}");
    assert_eq!(req.body["stop_sequences"][0], "END");
    // Claude Sonnet 4 rejects `effort`, and a 64-token budget leaves no room
    // for manual thinking, so the request keeps its temperature instead.
    assert!(req.body.get("output_config").is_none());
    assert!(req.body.get("thinking").is_none());

    assert_eq!(out.message.text_content(), "Hello");
    assert_eq!(out.finish_reason, "stop");
    assert_eq!(out.usage.prompt_tokens, 7);
    assert_eq!(out.usage.completion_tokens, 3);
    assert_eq!(out.usage.total_tokens, 10);
}

#[tokio::test]
async fn sends_image_bytes_as_native_anthropic_blocks() {
    let sse = concat!(
        "event: message_start\n",
        r#"data: {"type":"message_start","message":{"usage":{"input_tokens":1,"output_tokens":0}}}"#,
        "\n\n",
        "event: message_stop\n",
        r#"data: {"type":"message_stop"}"#,
        "\n\n"
    );
    let (base, captured) = spawn_once(sse, "text/event-stream").await;
    let backend = AnthropicBackend::new("anthropic", base, Some("sk-ant-test".to_string()));
    let png = include_str!("fixtures/geometric-png.base64").trim();
    let mut req = basic_req("claude-sonnet-4-20250514");
    req.messages = vec![ChatMessage {
        role: "user".to_string(),
        content: Some(Content::Parts(vec![
            ContentPart::Text {
                text: "What colors are present?".to_string(),
            },
            ContentPart::ImageUrl {
                image_url: ImageUrl {
                    url: format!("data:image/png;base64,{png}"),
                    detail: None,
                },
            },
        ])),
        name: None,
        tool_calls: None,
        tool_call_id: None,
        reasoning_content: None,
        provider_state: None,
    }];

    backend.complete(req).await.unwrap();
    let sent = captured.await.unwrap();
    assert_eq!(sent.body["messages"][0]["content"][1]["type"], "image");
    assert_eq!(
        sent.body["messages"][0]["content"][1]["source"]["media_type"],
        "image/png"
    );
    assert_eq!(
        sent.body["messages"][0]["content"][1]["source"]["data"],
        png
    );
}

#[tokio::test]
async fn streams_tool_use_as_openai_tool_calls() {
    let sse = concat!(
        "event: message_start\n",
        r#"data: {"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","content":[],"model":"claude-sonnet-4-20250514","stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":12,"output_tokens":1}}}"#,
        "\n\n",
        "event: content_block_start\n",
        r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_1","name":"get_weather","input":{}}}"#,
        "\n\n",
        "event: content_block_delta\n",
        r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"location\":\""}}"#,
        "\n\n",
        "event: content_block_delta\n",
        r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"Paris\"}"}}"#,
        "\n\n",
        "event: message_delta\n",
        r#"data: {"type":"message_delta","delta":{"stop_reason":"tool_use","stop_sequence":null},"usage":{"output_tokens":9}}"#,
        "\n\n",
        "event: message_stop\n",
        r#"data: {"type":"message_stop"}"#,
        "\n\n"
    );
    let (base, captured) = spawn_once(sse, "text/event-stream").await;
    let backend = AnthropicBackend::new("anthropic", base, Some("sk-ant-test".to_string()));
    let mut req = basic_req("claude-sonnet-4-20250514");
    req.tools = vec![
        Tool {
            kind: "function".to_string(),
            function: ToolFunction {
                name: "get_weather".to_string(),
                description: Some("Get weather.".to_string()),
                parameters: Some(serde_json::json!({"type":"object"})),
            },
        },
        Tool {
            kind: "function".to_string(),
            function: ToolFunction {
                name: "no_description".to_string(),
                description: None,
                parameters: None,
            },
        },
    ];

    let out = backend.complete(req).await.unwrap();
    let sent = captured.await.unwrap();
    let calls = out.message.tool_calls.unwrap();

    assert_eq!(sent.body["tools"][0]["name"], "get_weather");
    assert_eq!(sent.body["tools"][0]["description"], "Get weather.");
    assert_eq!(sent.body["tools"][0]["input_schema"]["type"], "object");
    assert!(sent.body["tools"][1].get("description").is_none());
    assert_eq!(sent.body["tools"][1]["input_schema"]["type"], "object");
    assert_eq!(out.finish_reason, "tool_calls");
    assert_eq!(calls[0].id.as_deref(), Some("toolu_1"));
    assert_eq!(calls[0].function.name, "get_weather");
    assert_eq!(calls[0].function.arguments, r#"{"location":"Paris"}"#);
}

#[tokio::test]
async fn retries_once_with_the_model_output_limit_and_remembers_it() {
    let rejection = r#"{"type":"error","error":{"type":"invalid_request_error","message":"max_tokens: 16000 > 8192, which is the maximum allowed number of output tokens for claude-3-5-sonnet-custom"}}"#;
    let (base, mut captured) = spawn_sequence(vec![
        ("400 Bad Request", "application/json", rejection),
        ("200 OK", "text/event-stream", MINIMAL_SSE),
        ("200 OK", "text/event-stream", MINIMAL_SSE),
    ])
    .await;
    let backend = AnthropicBackend::new("anthropic", base, Some("sk-ant-test".to_string()));
    let mut req = basic_req("custom-sonnet-proxy");
    req.sampling.max_tokens = None;

    let out = backend.complete(req.clone()).await.unwrap();
    assert_eq!(out.message.text_content(), "ok");
    assert_eq!(out.usage.prompt_tokens, 45);
    assert_eq!(out.usage.cache_read_tokens, Some(40));
    assert_eq!(out.usage.cache_write_tokens, None);
    assert_eq!(captured.recv().await.unwrap().body["max_tokens"], 16_000);
    assert_eq!(captured.recv().await.unwrap().body["max_tokens"], 8_192);

    // The learned cap applies to the next request without another rejection.
    backend.complete(req).await.unwrap();
    assert_eq!(captured.recv().await.unwrap().body["max_tokens"], 8_192);
}

#[tokio::test]
async fn unrelated_bad_requests_are_not_retried() {
    let rejection = r#"{"type":"error","error":{"type":"invalid_request_error","message":"messages: roles must alternate"}}"#;
    let (base, _captured) =
        spawn_sequence(vec![("400 Bad Request", "application/json", rejection)]).await;
    let backend = AnthropicBackend::new("anthropic", base, Some("sk-ant-test".to_string()));

    let err = backend
        .complete(basic_req("claude-sonnet-4-6"))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("400"), "{err}");
    assert!(err.contains("roles must alternate"), "{err}");
}

#[tokio::test]
async fn mid_stream_error_events_are_typed_upstream_errors() {
    let sse = concat!(
        "event: message_start\n",
        r#"data: {"type":"message_start","message":{"usage":{"input_tokens":5,"output_tokens":0}}}"#,
        "\n\n",
        "event: error\n",
        r#"data: {"type":"error","error":{"type":"rate_limit_error","message":"Number of request tokens has exceeded your per-minute rate limit"}}"#,
        "\n\n"
    );
    let (base, _captured) = spawn_once(sse, "text/event-stream").await;
    let backend = AnthropicBackend::new("anthropic", base, Some("sk-ant-test".to_string()));

    let err = backend
        .complete(basic_req("claude-sonnet-4-6"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("-> 429 rate_limit_error"), "{err}");
    let hint = milim_core::provider_error::retry_hint(&err).unwrap();
    assert!(hint.retryable);
    assert_eq!(
        milim_core::provider_error::classify_provider_error(&err.to_string()).kind,
        milim_core::provider_error::ProviderErrorKind::RateLimited
    );
}

#[tokio::test]
async fn max_tokens_stop_reports_length() {
    let sse = concat!(
        "event: message_delta\n",
        r#"data: {"type":"message_delta","delta":{"stop_reason":"max_tokens"},"usage":{"output_tokens":64}}"#,
        "\n\n",
        "event: message_stop\n",
        r#"data: {"type":"message_stop"}"#,
        "\n\n"
    );
    let (base, _captured) = spawn_once(sse, "text/event-stream").await;
    let backend = AnthropicBackend::new("anthropic", base, None);
    let out = backend
        .complete(basic_req("claude-sonnet-4-6"))
        .await
        .unwrap();
    assert_eq!(out.finish_reason, "length");
}

const THINKING_TOOL_SSE: &str = concat!(
    "event: message_start\n",
    r#"data: {"type":"message_start","message":{"usage":{"input_tokens":12,"output_tokens":1}}}"#,
    "\n\n",
    "event: content_block_start\n",
    r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}"#,
    "\n\n",
    "event: content_block_delta\n",
    r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"The user wants Paris weather."}}"#,
    "\n\n",
    "event: content_block_delta\n",
    r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"EqQBCgIYAhIM1gbcDa9GJwZA2b=="}}"#,
    "\n\n",
    "event: content_block_stop\n",
    r#"data: {"type":"content_block_stop","index":0}"#,
    "\n\n",
    "event: content_block_start\n",
    r#"data: {"type":"content_block_start","index":1,"content_block":{"type":"redacted_thinking","data":"EmwKAhgBEgy3va3pzix/LafPsn4a"}}"#,
    "\n\n",
    "event: content_block_stop\n",
    r#"data: {"type":"content_block_stop","index":1}"#,
    "\n\n",
    "event: content_block_start\n",
    r#"data: {"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_1","name":"get_weather","input":{}}}"#,
    "\n\n",
    "event: content_block_delta\n",
    r#"data: {"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"location\":\"Paris\"}"}}"#,
    "\n\n",
    "event: content_block_stop\n",
    r#"data: {"type":"content_block_stop","index":2}"#,
    "\n\n",
    "event: message_delta\n",
    r#"data: {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":30}}"#,
    "\n\n",
    "event: message_stop\n",
    r#"data: {"type":"message_stop"}"#,
    "\n\n"
);

fn weather_tool() -> Tool {
    Tool {
        kind: "function".to_string(),
        function: ToolFunction {
            name: "get_weather".to_string(),
            description: None,
            parameters: Some(serde_json::json!({"type":"object"})),
        },
    }
}

#[tokio::test]
async fn thinking_blocks_round_trip_into_the_next_request() {
    let (base, mut captured) = spawn_sequence(vec![
        ("200 OK", "text/event-stream", THINKING_TOOL_SSE),
        ("200 OK", "text/event-stream", MINIMAL_SSE),
    ])
    .await;
    let backend = AnthropicBackend::new("anthropic", base, Some("sk-ant-test".to_string()));
    let mut first = basic_req("claude-opus-5-5");
    first.messages = vec![ChatMessage::text("user", "Weather in Paris?")];
    first.tools = vec![weather_tool()];
    first.sampling.max_tokens = None;

    let out = backend.complete(first.clone()).await.unwrap();
    let sent = captured.recv().await.unwrap().body;
    assert_eq!(
        sent["thinking"],
        serde_json::json!({ "type": "adaptive", "display": "summarized" })
    );
    assert_eq!(sent["max_tokens"], 64_000);
    assert!(sent.get("temperature").is_none());
    assert_eq!(
        out.message.reasoning_content.as_deref(),
        Some("The user wants Paris weather.")
    );
    assert_eq!(out.finish_reason, "tool_calls");
    let state = out.message.provider_state.clone().unwrap();
    assert_eq!(
        state,
        serde_json::json!({
            "anthropic": {
                "model": "claude-opus-5-5",
                "blocks": [
                    {
                        "type": "thinking",
                        "thinking": "The user wants Paris weather.",
                        "signature": "EqQBCgIYAhIM1gbcDa9GJwZA2b=="
                    },
                    { "type": "redacted_thinking", "data": "EmwKAhgBEgy3va3pzix/LafPsn4a" }
                ]
            }
        })
    );

    // The tool loop continues: the assistant turn goes back with its
    // thinking blocks first and unchanged, ahead of the tool call.
    let mut second = first;
    second.messages.push(out.message);
    second.messages.push(ChatMessage {
        tool_call_id: Some("toolu_1".to_string()),
        ..ChatMessage::text("tool", "20C and sunny")
    });
    backend.complete(second).await.unwrap();
    let sent = captured.recv().await.unwrap().body;
    let assistant = &sent["messages"][1];
    assert_eq!(assistant["role"], "assistant");
    assert_eq!(assistant["content"][0], state["anthropic"]["blocks"][0]);
    assert_eq!(assistant["content"][1], state["anthropic"]["blocks"][1]);
    assert_eq!(assistant["content"][2]["type"], "tool_use");
    assert_eq!(assistant["content"][2]["id"], "toolu_1");
    assert_eq!(assistant["content"].as_array().unwrap().len(), 3);
}

#[tokio::test]
async fn stream_without_message_stop_is_an_error() {
    let sse = concat!(
        "event: message_start\n",
        r#"data: {"type":"message_start","message":{"usage":{"input_tokens":5,"output_tokens":0}}}"#,
        "\n\n",
        "event: content_block_delta\n",
        r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"partial"}}"#,
        "\n\n"
    );
    let (base, _captured) = spawn_once(sse, "text/event-stream").await;
    let backend = AnthropicBackend::new("anthropic", base, None);
    let err = backend
        .complete(basic_req("claude-sonnet-4-6"))
        .await
        .unwrap_err();
    assert!(matches!(err, milim_core::Error::Other(_)), "{err:?}");
    assert!(
        err.to_string()
            .contains("provider stream ended before a completion event"),
        "{err}"
    );
}

#[tokio::test]
async fn rejected_thinking_replay_is_retried_once_then_left_out() {
    let rejection = r#"{"type":"error","error":{"type":"invalid_request_error","message":"messages.1.content.0: Invalid `signature` in `thinking` block. The block is bound to a different conversation."}}"#;
    let (base, mut captured) = spawn_sequence(vec![
        ("400 Bad Request", "application/json", rejection),
        ("200 OK", "text/event-stream", MINIMAL_SSE),
        ("200 OK", "text/event-stream", MINIMAL_SSE),
    ])
    .await;
    let backend = AnthropicBackend::new("anthropic", base, Some("sk-ant-test".to_string()));
    let mut request = basic_req("claude-fable-5-1");
    let mut assistant = ChatMessage::text("assistant", "Earlier answer.");
    assistant.provider_state = Some(serde_json::json!({
        "anthropic": {
            "model": "claude-fable-5-1",
            "blocks": [{ "type": "thinking", "thinking": "", "signature": "sig-refused-once" }]
        }
    }));
    request.messages = vec![
        ChatMessage::text("user", "First."),
        assistant,
        ChatMessage::text("user", "Second."),
    ];

    let out = backend.complete(request.clone()).await.unwrap();
    assert_eq!(out.message.text_content(), "ok");
    let first = captured.recv().await.unwrap().body;
    assert_eq!(first["messages"][1]["content"][0]["type"], "thinking");
    let retry = captured.recv().await.unwrap().body;
    let without_thinking = serde_json::json!("Earlier answer.");
    assert_eq!(retry["messages"][1]["content"], without_thinking);

    // The next step of the same conversation leaves the refused block out
    // up front instead of being refused again.
    backend.complete(request).await.unwrap();
    let next = captured.recv().await.unwrap().body;
    assert_eq!(next["messages"][1]["content"], without_thinking);
}

fn rejection(message: &str) -> &'static str {
    Box::leak(
        serde_json::json!({
            "type": "error",
            "error": { "type": "invalid_request_error", "message": message }
        })
        .to_string()
        .into_boxed_str(),
    )
}

/// A model released after the capability table was written rejects
/// `{type: "disabled"}`; the request is retried with the replacement the
/// error names, and later requests start with it.
#[tokio::test]
async fn rejected_disabled_thinking_is_retried_with_between_tools_and_remembered() {
    let (base, mut captured) = spawn_sequence(vec![
        (
            "400 Bad Request",
            "application/json",
            rejection(
                r#"To turn thinking off on this model, send "thinking": {"type": "between_tools"} instead of {"type": "disabled"}."#,
            ),
        ),
        ("200 OK", "text/event-stream", MINIMAL_SSE),
        ("200 OK", "text/event-stream", MINIMAL_SSE),
    ])
    .await;
    let backend = AnthropicBackend::new("anthropic", base, Some("sk-ant-test".to_string()));
    // Claude Sonnet 5 accepts `disabled`; this endpoint's copy does not.
    let mut request = basic_req("claude-sonnet-5");
    request.reasoning_effort = Some(ReasoningEffort::None);

    let out = backend.complete(request.clone()).await.unwrap();
    assert_eq!(out.message.text_content(), "ok");
    let first = captured.recv().await.unwrap().body;
    assert_eq!(first["thinking"], serde_json::json!({ "type": "disabled" }));
    let retry = captured.recv().await.unwrap().body;
    assert_eq!(
        retry["thinking"],
        serde_json::json!({ "type": "between_tools" })
    );
    assert_eq!(retry["messages"], first["messages"]);

    backend.complete(request).await.unwrap();
    let next = captured.recv().await.unwrap().body;
    assert_eq!(
        next["thinking"],
        serde_json::json!({ "type": "between_tools" })
    );
}

#[tokio::test]
async fn rejected_effort_and_forced_tool_choice_are_dropped_once_each() {
    let (base, mut captured) = spawn_sequence(vec![
        (
            "400 Bad Request",
            "application/json",
            rejection("output_config.effort: 'max' is not supported for this model."),
        ),
        (
            "400 Bad Request",
            "application/json",
            rejection(r#"tool_choice: type "tool" and "any" are not supported for this model."#),
        ),
        ("200 OK", "text/event-stream", MINIMAL_SSE),
        ("200 OK", "text/event-stream", MINIMAL_SSE),
    ])
    .await;
    let backend = AnthropicBackend::new("anthropic", base, Some("sk-ant-test".to_string()));
    let mut request = basic_req("claude-opus-5");
    request.reasoning_effort = Some(ReasoningEffort::Max);
    request.tools = vec![weather_tool()];
    request.tool_choice = Some(serde_json::json!("required"));

    let out = backend.complete(request.clone()).await.unwrap();
    assert_eq!(out.message.text_content(), "ok");
    let first = captured.recv().await.unwrap().body;
    assert_eq!(first["output_config"]["effort"], "max");
    assert_eq!(first["tool_choice"]["type"], "any");
    let without_effort = captured.recv().await.unwrap().body;
    assert!(without_effort.get("output_config").is_none());
    assert_eq!(without_effort["tool_choice"]["type"], "any");
    assert_eq!(without_effort["thinking"]["type"], "adaptive");
    let without_forcing = captured.recv().await.unwrap().body;
    assert!(without_forcing.get("output_config").is_none());
    assert_eq!(without_forcing["tool_choice"]["type"], "auto");
    assert_eq!(without_forcing["tools"], first["tools"]);

    // The next request asks for the nearest level still accepted and does
    // not force the tool.
    backend.complete(request).await.unwrap();
    let next = captured.recv().await.unwrap().body;
    assert_eq!(next["output_config"]["effort"], "xhigh");
    assert_eq!(next["tool_choice"]["type"], "auto");
}

#[tokio::test]
async fn rejected_sampling_is_dropped_and_a_second_rejection_is_returned() {
    let sampling = rejection("temperature: this model only supports the default value.");
    let (base, mut captured) = spawn_sequence(vec![
        ("400 Bad Request", "application/json", sampling),
        ("200 OK", "text/event-stream", MINIMAL_SSE),
        ("200 OK", "text/event-stream", MINIMAL_SSE),
    ])
    .await;
    let backend = AnthropicBackend::new("anthropic", base, Some("sk-ant-test".to_string()));
    let mut request = basic_req("claude-sonnet-4-6");
    request.reasoning_effort = Some(ReasoningEffort::None);

    backend.complete(request.clone()).await.unwrap();
    let first = captured.recv().await.unwrap().body;
    assert!(first.get("temperature").is_some());
    let retry = captured.recv().await.unwrap().body;
    assert!(retry.get("temperature").is_none());
    backend.complete(request).await.unwrap();
    let next = captured.recv().await.unwrap().body;
    assert!(next.get("temperature").is_none());

    // The same control rejected again is the caller's error, not a loop.
    let thinking = rejection("thinking: adaptive thinking is not supported on this model.");
    let (base, mut captured) = spawn_sequence(vec![
        ("400 Bad Request", "application/json", thinking),
        ("400 Bad Request", "application/json", thinking),
    ])
    .await;
    let backend = AnthropicBackend::new("anthropic", base, Some("sk-ant-test".to_string()));
    let mut request = basic_req("claude-opus-4-8");
    request.reasoning_effort = Some(ReasoningEffort::Auto);
    let err = backend.complete(request).await.unwrap_err().to_string();
    assert!(err.contains("400"), "{err}");
    let first = captured.recv().await.unwrap().body;
    assert_eq!(first["thinking"]["type"], "adaptive");
    let retry = captured.recv().await.unwrap().body;
    assert!(retry.get("thinking").is_none());
}

#[tokio::test]
async fn lists_every_page_and_follows_reported_capabilities() {
    let page_one = r#"{"data":[{"id":"claude-sonnet-5","max_input_tokens":1000000,"max_tokens":128000,"capabilities":{"image_input":{"supported":true},"effort":{"supported":true,"low":{"supported":true},"medium":{"supported":true},"high":{"supported":true},"xhigh":{"supported":false},"max":{"supported":true}},"thinking":{"supported":true,"types":{"adaptive":{"supported":true},"between_tools":{"supported":true},"disabled":{"supported":false},"enabled":{"supported":false}}}}}],"has_more":true,"first_id":"claude-sonnet-5","last_id":"claude-sonnet-5"}"#;
    let page_two = r#"{"data":[{"id":"claude-haiku-4-5","max_input_tokens":200000,"max_tokens":64000,"capabilities":{"image_input":{"supported":false},"effort":{"supported":false},"thinking":{"supported":true,"types":{"adaptive":{"supported":false},"between_tools":{"supported":false},"disabled":{"supported":true},"enabled":{"supported":true}}}}},{"id":"glm-4.6"}],"has_more":false,"last_id":"glm-4.6"}"#;
    let (base, mut captured) = spawn_sequence(vec![
        ("200 OK", "application/json", page_one),
        ("200 OK", "application/json", page_two),
        ("200 OK", "text/event-stream", MINIMAL_SSE),
    ])
    .await;
    let backend = AnthropicBackend::new("anthropic", base, Some("sk-ant-test".to_string()));

    let models = backend.list_models().await.unwrap();
    assert_eq!(captured.recv().await.unwrap().path, "/v1/models");
    assert_eq!(
        captured.recv().await.unwrap().path,
        "/v1/models?after_id=claude-sonnet-5"
    );
    let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(ids, ["claude-sonnet-5", "claude-haiku-4-5", "glm-4.6"]);

    // The picker offers what the API reported, not the built-in guess: no
    // `xhigh`, and "off" stays because `between_tools` is accepted.
    use ReasoningEffort::{High, Low, Max, Medium};
    let sonnet = models[0].reasoning.as_ref().unwrap();
    assert_eq!(
        sonnet.supported_efforts,
        [ReasoningEffort::None, Low, Medium, High, Max]
    );
    assert_eq!(sonnet.mandatory, Some(false));
    assert_eq!(
        models[0].capabilities.as_ref().unwrap().image_input,
        Some(true)
    );
    let haiku = models[1].reasoning.as_ref().unwrap();
    assert_eq!(
        haiku.supported_efforts,
        [ReasoningEffort::None, Low, Medium, High]
    );
    assert_eq!(
        models[1].capabilities.as_ref().unwrap().image_input,
        Some(false)
    );
    assert!(models[2].reasoning.is_none());
    assert!(models[2].capabilities.is_none());

    // Requests to this endpoint use the reported controls.
    let mut request = basic_req("claude-sonnet-5");
    request.reasoning_effort = Some(ReasoningEffort::None);
    backend.complete(request).await.unwrap();
    assert_eq!(
        captured.recv().await.unwrap().body["thinking"],
        serde_json::json!({ "type": "between_tools" })
    );
}

#[tokio::test]
async fn refusals_report_content_filter_with_the_stated_reason() {
    let sse = concat!(
        "event: message_start\n",
        r#"data: {"type":"message_start","message":{"usage":{"input_tokens":9,"output_tokens":0}}}"#,
        "\n\n",
        "event: message_delta\n",
        r#"data: {"type":"message_delta","delta":{"stop_reason":"refusal","stop_sequence":null,"stop_details":{"type":"refusal","category":"cyber","explanation":"This request was declined because it could enable cyber harm."}},"usage":{"output_tokens":0}}"#,
        "\n\n",
        "event: message_stop\n",
        r#"data: {"type":"message_stop"}"#,
        "\n\n"
    );
    let (base, _captured) = spawn_once(sse, "text/event-stream").await;
    let backend = AnthropicBackend::new("anthropic", base, None);
    let out = backend
        .complete(basic_req("claude-opus-5-5"))
        .await
        .unwrap();
    assert_eq!(out.finish_reason, "content_filter");
    assert_eq!(
        out.message.text_content(),
        "The model declined this request (refusal category: cyber). This request was declined because it could enable cyber harm."
    );
}

#[tokio::test]
async fn failed_tool_calls_are_sent_back_as_error_results() {
    let (base, captured) = spawn_once(MINIMAL_SSE, "text/event-stream").await;
    let backend = AnthropicBackend::new("anthropic", base, None);
    let mut request = basic_req("claude-sonnet-4-6");
    request.messages = vec![
        ChatMessage::text("user", "Read both files."),
        ChatMessage {
            content: None,
            tool_calls: Some(
                ["call_ok", "call_bad"]
                    .iter()
                    .map(|id| milim_core::api::openai::ToolCall {
                        id: Some(id.to_string()),
                        kind: "function".to_string(),
                        function: milim_core::api::openai::FunctionCall {
                            name: "read".to_string(),
                            arguments: "{}".to_string(),
                        },
                    })
                    .collect(),
            ),
            ..ChatMessage::text("assistant", "")
        },
        ChatMessage {
            tool_call_id: Some("call_ok".to_string()),
            ..ChatMessage::text("tool", r#"{"content":"hello"}"#)
        },
        ChatMessage {
            tool_call_id: Some("call_bad".to_string()),
            ..ChatMessage::text("tool", r#"{"error":"no such file"}"#)
        },
    ];
    backend.complete(request).await.unwrap();
    let body = captured.await.unwrap().body;
    let results = body["messages"][2]["content"].as_array().unwrap();
    assert_eq!(results[0]["tool_use_id"], "call_ok");
    assert!(results[0].get("is_error").is_none());
    assert_eq!(results[1]["tool_use_id"], "call_bad");
    assert_eq!(results[1]["is_error"], true);
}
