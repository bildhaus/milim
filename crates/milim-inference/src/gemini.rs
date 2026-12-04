//! Gemini API upstream backend.
//!
//! Translates the backend-neutral [`CompletionRequest`] into Gemini's
//! `generateContent` request shape and maps Gemini SSE responses back into the
//! neutral [`StreamEvent`] shape used by the rest of milim.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use milim_core::api::openai::{
    ChatMessage, Content, ContentPart, DeltaFunction, DeltaToolCall, Model, ReasoningEffort, Tool,
    Usage,
};
use milim_core::provider_error::upstream_stream_error;
use milim_core::{Error, Result};

use crate::service::{
    normalize_finish_reason, CompletionRequest, DeltaEvent, EventStream, ModelService, StreamEvent,
};
use crate::stall;

#[cfg(not(test))]
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
#[cfg(test)]
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_millis(50);

#[cfg(not(test))]
const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(60);
#[cfg(test)]
const DEFAULT_READ_TIMEOUT: Duration = Duration::from_millis(100);

/// Forwards generation to a Gemini API endpoint.
#[derive(Debug, Clone)]
pub struct GeminiBackend {
    label: String,
    base_url: String,
    api_key: Option<String>,
    client: reqwest::Client,
    /// Generation streams, whose idle budget is enforced per request.
    stream_client: reqwest::Client,
    signatures: Arc<Mutex<ThoughtSignatures>>,
}

/// This adapter's key in `ChatMessage::provider_state`: the turn's thought
/// signatures, `{"signatures": {call_id: signature}, "text_signature": ..}`.
const STATE_KEY: &str = "gemini";

/// Thought signatures Gemini attached to the function calls it streamed,
/// keyed by the call id milim assigned. Gemini 3 rejects a follow-up request
/// whose current-turn function call lacks its signature, so each one is sent
/// back with the call it came from. Each turn's signatures also travel in its
/// provider state, which wins on replay; this bounded cache (oldest entries
/// go first) covers history recorded without it.
#[derive(Debug, Default)]
struct ThoughtSignatures {
    by_call: HashMap<String, String>,
    order: VecDeque<String>,
}

const MAX_THOUGHT_SIGNATURES: usize = 4096;

/// Documented placeholder for a function call Gemini did not produce in this
/// process (history from another model, or from before a restart).
const SKIP_THOUGHT_SIGNATURE: &str = "skip_thought_signature_validator";

impl ThoughtSignatures {
    fn insert(&mut self, call_id: String, signature: String) {
        if self.by_call.insert(call_id.clone(), signature).is_none() {
            self.order.push_back(call_id);
        }
        while self.order.len() > MAX_THOUGHT_SIGNATURES {
            if let Some(oldest) = self.order.pop_front() {
                self.by_call.remove(&oldest);
            }
        }
    }
}

/// Process-unique call ids, seeded from the clock so ids from an earlier
/// process never match a signature recorded by this one.
fn next_call_id() -> String {
    static NEXT: OnceLock<AtomicU64> = OnceLock::new();
    let next = NEXT.get_or_init(|| {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_micros() as u64)
            .unwrap_or_default();
        AtomicU64::new(seed << 8)
    });
    format!("gemini_call_{:x}", next.fetch_add(1, Ordering::Relaxed))
}

impl GeminiBackend {
    /// Build a backend pointing at `base_url` (usually
    /// `https://generativelanguage.googleapis.com/v1beta`) with an optional API
    /// key.
    pub fn new(
        label: impl Into<String>,
        base_url: impl Into<String>,
        api_key: Option<String>,
    ) -> Self {
        Self {
            label: label.into(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key,
            client: default_client(),
            stream_client: stall::streaming_client(),
            signatures: Arc::default(),
        }
    }

    fn endpoint(&self, path: &str) -> String {
        format!("{}/{}", self.base_url, path.trim_start_matches('/'))
    }

    fn auth(&self, rb: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.api_key {
            Some(k) if !k.is_empty() => rb.header("x-goog-api-key", k),
            _ => rb,
        }
    }

    fn build_body(&self, req: &CompletionRequest) -> Result<Value> {
        let leading = leading_system_count(&req.messages);
        let mut body = json!({
            "contents": build_contents(&req.messages[leading..], &self.signatures)?,
        });

        let system = system_parts(&req.messages[..leading]);
        if !system.is_empty() {
            body["systemInstruction"] = json!({ "parts": system });
        }

        let generation_config = generation_config(req);
        if !generation_config.is_null() {
            body["generationConfig"] = generation_config;
        }

        if !req.tools.is_empty() {
            body["tools"] = json!([{
                "functionDeclarations": gemini_tools(&req.tools)
            }]);
        }

        if let Some(tool_config) = gemini_tool_config(req.tool_choice.as_ref()) {
            body["toolConfig"] = tool_config;
        }

        Ok(body)
    }
}

fn default_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(DEFAULT_CONNECT_TIMEOUT)
        .read_timeout(DEFAULT_READ_TIMEOUT)
        .build()
        .expect("valid reqwest client timeout configuration")
}

#[async_trait]
impl ModelService for GeminiBackend {
    fn name(&self) -> &str {
        &self.label
    }

    fn requires_privacy_gate(&self) -> bool {
        true
    }

    async fn list_models(&self) -> Result<Vec<Model>> {
        // The list is paged (`nextPageToken` -> `pageToken`).
        let mut models: Vec<GeminiModel> = Vec::new();
        let mut page_token: Option<String> = None;
        for _ in 0..MAX_MODELS_PAGES {
            let mut request = self.auth(self.client.get(self.endpoint("models")));
            if let Some(token) = &page_token {
                request = request.query(&[("pageToken", token)]);
            }
            let resp = request.send().await.map_err(upstream)?;
            if !resp.status().is_success() {
                return Err(Error::Upstream(format!(
                    "{} GET /models -> {}",
                    self.label,
                    resp.status()
                )));
            }
            let page: GeminiModelsResponse = resp.json().await.map_err(upstream)?;
            models.extend(page.models);
            match page.next_page_token.filter(|token| !token.is_empty()) {
                Some(token) if page_token.as_ref() != Some(&token) => page_token = Some(token),
                _ => break,
            }
        }

        Ok(models
            .into_iter()
            .map(|m| Model {
                id: model_id(&m.name).to_string(),
                object: "model".to_string(),
                created: 0,
                owned_by: self.label.clone(),
                provider_id: None,
                context_length: m.input_token_limit,
                max_prompt_tokens: m.input_token_limit,
                max_completion_tokens: m.output_token_limit,
                pricing: None,
                reasoning: None,
                capabilities: None,
                architecture: None,
            })
            .collect())
    }

    async fn stream(&self, req: CompletionRequest) -> Result<EventStream> {
        crate::image_input::validate_request_images(&req)?;
        let body = self.build_body(&req)?;
        let endpoint = format!(
            "{}?alt=sse",
            self.endpoint(&format!("{}:streamGenerateContent", model_path(&req.model)))
        );
        let idle = stall::stream_idle_timeout(&req.model, req.reasoning_effort);
        let resp = stall::send(
            self.auth(self.stream_client.post(endpoint)).json(&body),
            idle,
            &self.label,
            "streamGenerateContent",
        )
        .await?;

        if !resp.status().is_success() {
            return Err(crate::http_error::http_status_error(
                &self.label,
                "streamGenerateContent",
                resp,
            )
            .await);
        }

        let label = self.label.clone();
        let signatures = self.signatures.clone();
        let stream = async_stream::stream! {
            let mut lines = stall::SseLines::new(resp.bytes_stream(), idle, &label);
            let mut state = GeminiStreamState {
                signatures: signatures.clone(),
                ..GeminiStreamState::default()
            };

            while let Some(line) = lines.next().await {
                let line = match line {
                    Ok(line) => line,
                    Err(e) => {
                        yield Err(e);
                        return;
                    }
                };
                match parse_sse_line(&line, &mut state) {
                    GeminiLine::Delta(d) => {
                        if !d.is_empty() {
                            yield Ok(StreamEvent::Delta(d));
                        }
                    }
                    GeminiLine::Error { code, status, message } => {
                        yield Err(upstream_stream_error(
                            &label,
                            "streamGenerateContent",
                            code,
                            status.as_deref(),
                            &message,
                        ));
                        return;
                    }
                    GeminiLine::Ignore => {}
                }
            }

            // A blocked prompt returns no candidates, so no `finishReason`:
            // it is a final answer (sending the prompt again is blocked
            // again), reported as `content_filter` with Gemini's reason.
            if state.finish_reason.is_none() {
                if let Some(note) = state.prompt_block_note() {
                    yield Ok(StreamEvent::Delta(DeltaEvent {
                        content: Some(note),
                        ..Default::default()
                    }));
                    yield Ok(StreamEvent::Done {
                        finish_reason: "content_filter".to_string(),
                        usage: state.usage,
                    });
                    return;
                }
            }
            // The last chunk of a complete response carries `finishReason`.
            if state.finish_reason.is_none() {
                yield Err(stall::ended_early());
                return;
            }
            if let Some(provider_state) = state.provider_state() {
                yield Ok(StreamEvent::Delta(DeltaEvent {
                    provider_state: Some(provider_state),
                    ..Default::default()
                }));
            }
            yield Ok(StreamEvent::Done {
                finish_reason: gemini_finish_reason(&state.finish_reason, state.saw_tool_call),
                usage: state.usage,
            });
        };

        Ok(Box::pin(stream))
    }

    async fn embed(&self, _model: &str, _inputs: Vec<String>) -> Result<Vec<Vec<f32>>> {
        Err(Error::InvalidRequest(
            "Gemini embeddings are not implemented for this provider".to_string(),
        ))
    }
}

/// Most `GET /models` pages read for one catalog refresh (50 models a page
/// by default).
const MAX_MODELS_PAGES: usize = 20;

#[derive(Debug, Deserialize)]
struct GeminiModelsResponse {
    #[serde(default)]
    models: Vec<GeminiModel>,
    #[serde(default, rename = "nextPageToken")]
    next_page_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GeminiModel {
    name: String,
    #[serde(default, rename = "inputTokenLimit")]
    input_token_limit: Option<u32>,
    #[serde(default, rename = "outputTokenLimit")]
    output_token_limit: Option<u32>,
}

#[derive(Debug, Default)]
struct GeminiStreamState {
    usage: Usage,
    finish_reason: Option<String>,
    /// `promptFeedback.blockReason`: set when Gemini blocked the prompt and
    /// returned no candidates.
    prompt_block_reason: Option<String>,
    /// `promptFeedback.blockReasonMessage`, when Gemini sends one.
    prompt_block_message: Option<String>,
    saw_tool_call: bool,
    next_tool_index: u32,
    signatures: Arc<Mutex<ThoughtSignatures>>,
    /// This turn's function-call signatures by call id.
    call_signatures: Map<String, Value>,
    /// A signature Gemini attached to a text part of this turn.
    text_signature: Option<String>,
}

impl GeminiStreamState {
    /// The answer text for a prompt Gemini blocked, naming its reason.
    fn prompt_block_note(&self) -> Option<String> {
        let reason = self.prompt_block_reason.as_deref()?;
        let mut note = format!("Gemini blocked this prompt (block reason: {reason}).");
        if let Some(message) = &self.prompt_block_message {
            note.push(' ');
            note.push_str(message);
        }
        Some(note)
    }

    /// This turn's signatures as `provider_state`, when there are any.
    fn provider_state(&self) -> Option<Value> {
        if self.call_signatures.is_empty() && self.text_signature.is_none() {
            return None;
        }
        let mut state = json!({ "signatures": self.call_signatures });
        if let Some(signature) = &self.text_signature {
            state["text_signature"] = json!(signature);
        }
        Some(json!({ STATE_KEY: state }))
    }
}

enum GeminiLine {
    Delta(DeltaEvent),
    Error {
        code: Option<u16>,
        status: Option<String>,
        message: String,
    },
    Ignore,
}

fn parse_sse_line(line: &str, state: &mut GeminiStreamState) -> GeminiLine {
    let Some(data) = line.strip_prefix("data:") else {
        return GeminiLine::Ignore;
    };
    let data = data.trim();
    if data.is_empty() {
        return GeminiLine::Ignore;
    }
    let Ok(v) = serde_json::from_str::<Value>(data) else {
        return GeminiLine::Ignore;
    };

    if let Some(error) = v.get("error").filter(|e| e.is_object()) {
        return GeminiLine::Error {
            code: error
                .get("code")
                .and_then(Value::as_u64)
                .and_then(|code| u16::try_from(code).ok()),
            status: error
                .get("status")
                .and_then(Value::as_str)
                .map(str::to_string),
            message: error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        };
    }

    if let Some(usage) = v.get("usageMetadata") {
        let prompt = opt_u32(usage, "promptTokenCount").unwrap_or(0);
        // Thinking tokens are billed as output but reported apart from the
        // candidates.
        let completion = opt_u32(usage, "candidatesTokenCount").unwrap_or(0)
            + opt_u32(usage, "thoughtsTokenCount").unwrap_or(0);
        // `promptTokenCount` already includes implicitly cached tokens.
        state.usage = Usage {
            total_tokens: opt_u32(usage, "totalTokenCount").unwrap_or(prompt + completion),
            cache_read_tokens: opt_u32(usage, "cachedContentTokenCount").filter(|n| *n > 0),
            ..Usage::new(prompt, completion)
        };
    }

    if let Some(feedback) = v.get("promptFeedback") {
        let text = |key: &str| {
            feedback
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        };
        if let Some(reason) = text("blockReason").filter(|r| r != "BLOCK_REASON_UNSPECIFIED") {
            state.prompt_block_reason = Some(reason);
            state.prompt_block_message = text("blockReasonMessage");
        }
    }

    let mut delta = DeltaEvent::default();
    if let Some(candidates) = v.get("candidates").and_then(Value::as_array) {
        for candidate in candidates {
            if let Some(reason) = candidate.get("finishReason").and_then(Value::as_str) {
                state.finish_reason = Some(reason.to_string());
            }
            let Some(parts) = candidate
                .get("content")
                .and_then(|c| c.get("parts"))
                .and_then(Value::as_array)
            else {
                continue;
            };
            for part in parts {
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    delta.content.get_or_insert_with(String::new).push_str(text);
                }
                let signature = part
                    .get("thoughtSignature")
                    .or_else(|| part.get("thought_signature"))
                    .and_then(Value::as_str)
                    .filter(|signature| !signature.is_empty());
                if let Some(call) = part.get("functionCall") {
                    let index = state.next_tool_index;
                    state.next_tool_index += 1;
                    state.saw_tool_call = true;
                    let id = next_call_id();
                    if let Some(signature) = signature {
                        state.call_signatures.insert(id.clone(), json!(signature));
                        if let Ok(mut signatures) = state.signatures.lock() {
                            signatures.insert(id.clone(), signature.to_string());
                        }
                    }
                    delta.tool_calls.push(DeltaToolCall {
                        index,
                        id: Some(id),
                        kind: Some("function".to_string()),
                        function: DeltaFunction {
                            name: call.get("name").and_then(Value::as_str).map(str::to_string),
                            arguments: call.get("args").map(|args| args.to_string()),
                        },
                    });
                } else if let Some(signature) = signature {
                    // Streaming may deliver it on a trailing empty text part.
                    state.text_signature = Some(signature.to_string());
                }
            }
        }
    }

    if delta.is_empty() {
        GeminiLine::Ignore
    } else {
        GeminiLine::Delta(delta)
    }
}

fn leading_system_count(messages: &[ChatMessage]) -> usize {
    messages.iter().take_while(|m| m.role == "system").count()
}

/// The leading run of system messages, one `systemInstruction` part each.
fn system_parts(messages: &[ChatMessage]) -> Vec<Value> {
    messages
        .iter()
        .map(ChatMessage::text_content)
        .filter(|text| !text.trim().is_empty())
        .map(|text| json!({ "text": text }))
        .collect()
}

/// Build `contents` from the messages after the leading system run. A later
/// system message becomes user text wrapped in `<system-reminder>` at its
/// original position, and consecutive same-role turns are merged with
/// `functionResponse` parts kept first.
fn build_contents(
    messages: &[ChatMessage],
    signatures: &Mutex<ThoughtSignatures>,
) -> Result<Vec<Value>> {
    let signatures = signatures
        .lock()
        .map_err(|_| Error::Other("Gemini thought signature cache poisoned".into()))?;
    let mut tool_names = HashMap::new();
    let mut contents: Vec<Value> = Vec::new();
    for msg in messages {
        let content = if msg.role == "system" {
            let text = msg.text_content();
            if text.trim().is_empty() {
                continue;
            }
            json!({
                "role": "user",
                "parts": [{
                    "text": format!("<system-reminder>\n{}\n</system-reminder>", text.trim())
                }]
            })
        } else {
            message_to_gemini(msg, &mut tool_names, &signatures)?
        };
        match contents.last_mut() {
            Some(last) if last["role"] == content["role"] => merge_content(last, content),
            _ => contents.push(content),
        }
    }
    Ok(contents)
}

fn merge_content(into: &mut Value, next: Value) {
    let Value::Array(mut parts) = into["parts"].take() else {
        return;
    };
    if let Value::Array(more) = next["parts"].clone() {
        parts.extend(more);
    }
    let is_placeholder =
        |part: &Value| part.as_object().is_some_and(|p| p.len() == 1) && part["text"] == "";
    if parts.iter().any(|part| !is_placeholder(part)) {
        parts.retain(|part| !is_placeholder(part));
    }
    parts.sort_by_key(|part| part.get("functionResponse").is_none());
    into["parts"] = Value::Array(parts);
}

fn message_to_gemini(
    msg: &ChatMessage,
    tool_names: &mut HashMap<String, String>,
    signatures: &ThoughtSignatures,
) -> Result<Value> {
    if msg.role == "tool" {
        let name = msg
            .name
            .clone()
            .or_else(|| {
                msg.tool_call_id
                    .as_ref()
                    .and_then(|id| tool_names.get(id).cloned())
            })
            .or_else(|| msg.tool_call_id.clone())
            .unwrap_or_else(|| "tool_result".to_string());
        return Ok(json!({
            "role": "user",
            "parts": [{
                "functionResponse": {
                    "name": name,
                    "response": tool_response_value(&msg.text_content())
                }
            }]
        }));
    }

    let role = if msg.role == "assistant" {
        "model"
    } else {
        "user"
    };
    let mut parts = content_parts(msg)?;
    // Signatures saved with this turn win over the in-process cache.
    let saved = msg
        .provider_state
        .as_ref()
        .and_then(|state| state.get(STATE_KEY))
        .filter(|_| msg.role == "assistant");
    if let Some(signature) = saved.and_then(|state| state.get("text_signature")) {
        if let Some(part) = parts
            .iter_mut()
            .rev()
            .find(|part| part.get("text").is_some())
        {
            part["thoughtSignature"] = signature.clone();
        }
    }

    if let Some(calls) = &msg.tool_calls {
        let known = |call: &milim_core::api::openai::ToolCall| {
            let id = call.id.as_ref()?;
            saved
                .and_then(|state| state.get("signatures")?.get(id)?.as_str())
                .map(str::to_string)
                .or_else(|| signatures.by_call.get(id).cloned())
        };
        // Gemini signs only the first call of a parallel batch. Calls it never
        // signed here get the documented placeholder on the first part only.
        let any_known = calls.iter().any(|call| known(call).is_some());
        for (position, call) in calls.iter().enumerate() {
            if let Some(id) = &call.id {
                tool_names.insert(id.clone(), call.function.name.clone());
            }
            let args = serde_json::from_str::<Value>(&call.function.arguments)
                .unwrap_or_else(|_| Value::Object(Default::default()));
            let mut part = json!({
                "functionCall": {
                    "name": call.function.name,
                    "args": args
                }
            });
            let signature = match known(call) {
                Some(signature) => Some(signature),
                None if !any_known && position == 0 => Some(SKIP_THOUGHT_SIGNATURE.to_string()),
                None => None,
            };
            if let Some(signature) = signature {
                part["thoughtSignature"] = Value::String(signature);
            }
            parts.push(part);
        }
    }

    if parts.is_empty() {
        parts.push(json!({ "text": "" }));
    }
    Ok(json!({ "role": role, "parts": parts }))
}

fn content_parts(msg: &ChatMessage) -> Result<Vec<Value>> {
    match &msg.content {
        Some(Content::Text(text)) if !text.is_empty() => Ok(vec![json!({ "text": text })]),
        Some(Content::Parts(parts)) => parts
            .iter()
            .filter_map(|part| part_to_gemini(part).transpose())
            .collect(),
        _ => Ok(Vec::new()),
    }
}

fn part_to_gemini(part: &ContentPart) -> Result<Option<Value>> {
    match part {
        ContentPart::Text { text } => Ok(Some(json!({ "text": text }))),
        ContentPart::ImageUrl { image_url } => {
            let url = &image_url.url;
            if let Some((mime_type, data)) = parse_data_url(url) {
                Ok(Some(json!({
                    "inline_data": {
                        "mime_type": mime_type,
                        "data": data
                    }
                })))
            } else if is_gemini_file_uri(url) {
                Ok(Some(json!({
                    "file_data": {
                        "file_uri": url
                    }
                })))
            } else {
                Err(Error::InvalidRequest(
                    "Gemini image URLs must be inline data URLs or Gemini Files API URIs; arbitrary HTTP image URLs are not supported"
                        .to_string(),
                ))
            }
        }
        _ => Ok(None),
    }
}

fn is_gemini_file_uri(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://generativelanguage.googleapis.com/") else {
        return false;
    };
    let path = rest.split_once('?').map(|(path, _)| path).unwrap_or(rest);
    ["v1beta/files/", "v1/files/"]
        .iter()
        .any(|prefix| path.strip_prefix(prefix).is_some_and(|id| !id.is_empty()))
}

fn tool_response_value(text: &str) -> Value {
    match serde_json::from_str::<Value>(text) {
        Ok(v) if v.is_object() => v,
        _ => json!({ "content": text }),
    }
}

fn parse_data_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("data:")?;
    let (media_type, data) = rest.split_once(";base64,")?;
    Some((media_type, data))
}

fn generation_config(req: &CompletionRequest) -> Value {
    let mut cfg = serde_json::Map::new();
    if let Some(max_tokens) = req.sampling.max_tokens {
        cfg.insert("maxOutputTokens".to_string(), json!(max_tokens));
    }
    if let Some(temperature) = req.sampling.temperature {
        cfg.insert("temperature".to_string(), json!(temperature));
    }
    if let Some(top_p) = req.sampling.top_p {
        cfg.insert("topP".to_string(), json!(top_p));
    }
    if let Some(seed) = req.sampling.seed {
        cfg.insert("seed".to_string(), json!(seed));
    }
    if let Some(presence_penalty) = req.sampling.presence_penalty {
        cfg.insert("presencePenalty".to_string(), json!(presence_penalty));
    }
    if let Some(frequency_penalty) = req.sampling.frequency_penalty {
        cfg.insert("frequencyPenalty".to_string(), json!(frequency_penalty));
    }
    if !req.sampling.stop.is_empty() {
        cfg.insert("stopSequences".to_string(), json!(req.sampling.stop));
    }
    if let Some(thinking) = gemini_thinking_config(req.reasoning_effort, &req.model) {
        cfg.insert("thinkingConfig".to_string(), thinking);
    }
    if cfg.is_empty() {
        Value::Null
    } else {
        Value::Object(cfg)
    }
}

fn gemini_thinking_config(effort: Option<ReasoningEffort>, model: &str) -> Option<Value> {
    let effort = effort.filter(|e| !e.is_auto())?;
    let id = model.to_ascii_lowercase();
    if id.contains("gemini-3") {
        return match effort {
            ReasoningEffort::Minimal | ReasoningEffort::Low => {
                Some(json!({ "thinkingLevel": "LOW" }))
            }
            ReasoningEffort::Medium => Some(json!({ "thinkingLevel": "MEDIUM" })),
            ReasoningEffort::High | ReasoningEffort::Xhigh | ReasoningEffort::Max => {
                Some(json!({ "thinkingLevel": "HIGH" }))
            }
            ReasoningEffort::None | ReasoningEffort::Auto | ReasoningEffort::On => None,
        };
    }
    if id.contains("gemini-2.5") {
        return match effort {
            ReasoningEffort::None if id.contains("flash") => Some(json!({ "thinkingBudget": 0 })),
            ReasoningEffort::Minimal => Some(json!({ "thinkingBudget": 128 })),
            ReasoningEffort::Low => Some(json!({ "thinkingBudget": 1024 })),
            ReasoningEffort::Medium => Some(json!({ "thinkingBudget": 4096 })),
            ReasoningEffort::High => Some(json!({ "thinkingBudget": 8192 })),
            ReasoningEffort::Xhigh | ReasoningEffort::Max => {
                Some(json!({ "thinkingBudget": 16384 }))
            }
            ReasoningEffort::Auto | ReasoningEffort::None | ReasoningEffort::On => None,
        };
    }
    None
}

fn gemini_tools(tools: &[Tool]) -> Vec<Value> {
    tools
        .iter()
        .map(|t| {
            let mut tool = serde_json::Map::new();
            tool.insert("name".to_string(), Value::String(t.function.name.clone()));
            if let Some(description) = &t.function.description {
                tool.insert(
                    "description".to_string(),
                    Value::String(description.clone()),
                );
            }
            let mut parameters = t
                .function
                .parameters
                .clone()
                .unwrap_or_else(|| json!({"type":"object"}));
            inline_local_refs(&mut parameters);
            sanitize_gemini_schema(&mut parameters);
            tool.insert("parameters".to_string(), parameters);
            Value::Object(tool)
        })
        .collect()
}

/// Replace local `$ref`s (`#/$defs/..`, `#/definitions/..`, or any other
/// `#` pointer) with the schema they point to, since Gemini's `Schema` proto
/// has no references. Keywords beside a `$ref` win over the target's, and a
/// recursive reference becomes a plain object.
fn inline_local_refs(schema: &mut Value) {
    let root = schema.clone();
    inline_refs(schema, &root, &mut Vec::new());
}

fn inline_refs(node: &mut Value, root: &Value, expanding: &mut Vec<String>) {
    match node {
        Value::Object(map) => {
            let reference = map.get("$ref").and_then(Value::as_str).map(str::to_string);
            if let Some(reference) = reference {
                if let Some(target) = reference.strip_prefix('#').and_then(|p| root.pointer(p)) {
                    let target = if expanding.contains(&reference) {
                        json!({ "type": "object" })
                    } else {
                        let mut target = target.clone();
                        expanding.push(reference);
                        inline_refs(&mut target, root, expanding);
                        expanding.pop();
                        target
                    };
                    map.remove("$ref");
                    if let Value::Object(target) = target {
                        for (key, value) in target {
                            map.entry(key).or_insert(value);
                        }
                    }
                }
            }
            for (key, value) in map.iter_mut() {
                if key != "$defs" && key != "definitions" {
                    inline_refs(value, root, expanding);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                inline_refs(item, root, expanding);
            }
        }
        _ => {}
    }
}

/// Fold one `allOf` member into its parent schema: properties and required
/// lists merge, any other keyword keeps the parent's value.
fn merge_all_of(into: &mut Map<String, Value>, member: Value) {
    let Value::Object(member) = member else {
        return;
    };
    for (key, value) in member {
        if let Some(existing) = into.get_mut(&key) {
            match (existing, value) {
                (Value::Object(properties), Value::Object(more)) if key == "properties" => {
                    for (name, schema) in more {
                        properties.entry(name).or_insert(schema);
                    }
                }
                (Value::Array(required), Value::Array(more)) if key == "required" => {
                    for name in more {
                        if !required.contains(&name) {
                            required.push(name);
                        }
                    }
                }
                _ => {}
            }
        } else {
            into.insert(key, value);
        }
    }
}

/// Gemini's `parameters` is a strict OpenAPI 3.0 `Schema` proto, not full JSON
/// Schema: unknown keywords are a 400 and `type` must be a single value.
/// Strip what the proto cannot represent and fold nullable type unions into
/// `nullable: true`. `oneOf` becomes the proto's `anyOf` and `allOf` members
/// merge into the schema; run [`inline_local_refs`] first so referenced
/// definitions survive.
fn sanitize_gemini_schema(schema: &mut Value) {
    const UNSUPPORTED: &[&str] = &[
        "$schema",
        "$id",
        "$comment",
        "additionalProperties",
        "exclusiveMinimum",
        "exclusiveMaximum",
        "multipleOf",
        "const",
        "examples",
        "default",
        "patternProperties",
        "prefixItems",
        "unevaluatedProperties",
        "dependencies",
        "dependentRequired",
        "dependentSchemas",
        "contentMediaType",
        "contentEncoding",
        "definitions",
        "$defs",
        "$ref",
        "not",
        "if",
        "then",
        "else",
        "allOf",
        "oneOf",
        "readOnly",
        "writeOnly",
        "deprecated",
    ];

    match schema {
        Value::Object(map) => {
            // For tool arguments "exactly one of" and "any of" read the same.
            if let Some(one_of) = map.remove("oneOf") {
                map.entry("anyOf").or_insert(one_of);
            }
            if let Some(Value::Array(members)) = map.remove("allOf") {
                for member in members {
                    merge_all_of(map, member);
                }
            }
            for key in UNSUPPORTED {
                map.remove(*key);
            }
            if let Some(Value::Array(types)) = map.get("type") {
                let mut non_null: Vec<Value> = types
                    .iter()
                    .filter(|t| t.as_str() != Some("null"))
                    .cloned()
                    .collect();
                let nullable = non_null.len() != types.len();
                let ty = if non_null.is_empty() {
                    Value::String("string".to_string())
                } else {
                    non_null.remove(0)
                };
                map.insert("type".to_string(), ty);
                if nullable {
                    map.insert("nullable".to_string(), Value::Bool(true));
                }
            }
            if let Some(Value::Object(props)) = map.get_mut("properties") {
                for prop in props.values_mut() {
                    sanitize_gemini_schema(prop);
                }
            }
            if let Some(items) = map.get_mut("items") {
                match items {
                    // JSON Schema allows tuple-style `items: [..]`; the proto wants one schema.
                    Value::Array(list) => {
                        let mut first = list.first().cloned().unwrap_or_else(|| json!({}));
                        sanitize_gemini_schema(&mut first);
                        *items = first;
                    }
                    other => sanitize_gemini_schema(other),
                }
            }
            if let Some(Value::Array(variants)) = map.get_mut("anyOf") {
                for variant in variants.iter_mut() {
                    sanitize_gemini_schema(variant);
                }
            }
            // A property that carried only unsupported keywords (or came from
            // `additionalProperties: true`) needs a type to be a valid proto.
            if !map.contains_key("type") && !map.contains_key("anyOf") {
                map.insert("type".to_string(), Value::String("object".to_string()));
            }
        }
        // `true`/`false` schemas appear in generated tool definitions.
        Value::Bool(_) => *schema = json!({"type": "object"}),
        _ => {}
    }
}

/// Map an OpenAI-style `tool_choice`, in its string (`"auto"`, `"none"`,
/// `"required"`) or object form, onto Gemini's `functionCallingConfig`.
fn gemini_tool_config(choice: Option<&Value>) -> Option<Value> {
    let choice = choice?;
    let mode = choice
        .as_str()
        .or_else(|| choice.get("type").and_then(Value::as_str));
    let function_config = match mode {
        Some("function") => choice
            .get("function")
            .and_then(|f| f.get("name"))
            .and_then(Value::as_str)
            .map(|name| {
                json!({
                    "mode": "ANY",
                    "allowedFunctionNames": [name]
                })
            })?,
        Some("required" | "any") => json!({ "mode": "ANY" }),
        Some("none") => json!({ "mode": "NONE" }),
        Some("auto") | None => json!({ "mode": "AUTO" }),
        Some(other) => json!({ "mode": other.to_ascii_uppercase() }),
    };
    Some(json!({
        "functionCallingConfig": function_config
    }))
}

fn model_path(model: &str) -> String {
    if model.starts_with("models/") {
        model.to_string()
    } else {
        format!("models/{model}")
    }
}

fn model_id(name: &str) -> &str {
    name.strip_prefix("models/").unwrap_or(name)
}

/// The normalized finish reason for a response. One that made a tool call
/// reports `tool_calls` (Gemini says `STOP`), unless the output limit cut
/// it off: the last call may be incomplete, so `length` is kept.
fn gemini_finish_reason(reason: &Option<String>, saw_tool_call: bool) -> String {
    let normalized = normalize_finish_reason(reason.as_deref());
    if saw_tool_call && normalized != "length" {
        return "tool_calls".to_string();
    }
    normalized.to_string()
}

fn opt_u32(v: &Value, key: &str) -> Option<u32> {
    v.get(key).and_then(Value::as_u64).map(|n| n as u32)
}

fn upstream(e: impl std::fmt::Display) -> Error {
    Error::Upstream(e.to_string())
}

#[cfg(test)]
mod image_tests {
    use super::*;
    use milim_core::api::openai::ImageUrl;

    #[test]
    fn rejects_arbitrary_http_image_urls() {
        let part = ContentPart::ImageUrl {
            image_url: ImageUrl {
                url: "https://example.com/image.png".to_string(),
                detail: None,
            },
        };
        let error = part_to_gemini(&part).unwrap_err().to_string();
        assert!(error.contains("Gemini Files API URIs"));
    }

    #[test]
    fn accepts_genuine_gemini_files_api_uris() {
        let part = ContentPart::ImageUrl {
            image_url: ImageUrl {
                url: "https://generativelanguage.googleapis.com/v1beta/files/abc123".to_string(),
                detail: None,
            },
        };
        let value = part_to_gemini(&part).unwrap().unwrap();
        assert_eq!(
            value["file_data"]["file_uri"],
            "https://generativelanguage.googleapis.com/v1beta/files/abc123"
        );
    }
}

#[cfg(test)]
mod tool_config_tests {
    use super::*;

    #[test]
    fn maps_string_and_object_tool_choices() {
        let mode = |choice: Value| {
            gemini_tool_config(Some(&choice)).map(|config| config["functionCallingConfig"].clone())
        };
        assert_eq!(mode(json!("none")), Some(json!({ "mode": "NONE" })));
        assert_eq!(mode(json!("auto")), Some(json!({ "mode": "AUTO" })));
        assert_eq!(mode(json!("required")), Some(json!({ "mode": "ANY" })));
        assert_eq!(
            mode(json!({ "type": "none" })),
            Some(json!({ "mode": "NONE" }))
        );
        assert_eq!(
            mode(json!({ "type": "function", "function": { "name": "read" } })),
            Some(json!({ "mode": "ANY", "allowedFunctionNames": ["read"] }))
        );
        assert_eq!(gemini_tool_config(None), None);
    }
}

#[cfg(test)]
mod schema_tests {
    use super::*;

    #[test]
    fn strips_keywords_gemini_rejects_and_folds_null_types() {
        // Mirrors the shapes from a real upstream 400: additionalProperties at
        // every level, exclusiveMinimum, and `type: [.., "null"]` unions.
        let mut schema = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "count": { "type": "integer", "exclusiveMinimum": 0 },
                "name": { "type": ["string", "null"] },
                "tags": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": { "id": { "type": ["null", "string"] } }
                    }
                },
                "extra": { "type": "object", "additionalProperties": true },
                "anything": true,
                "choice": { "anyOf": [
                    { "type": "string", "const": "a" },
                    { "type": "number", "exclusiveMaximum": 5 }
                ]}
            }
        });
        sanitize_gemini_schema(&mut schema);

        assert!(schema.get("$schema").is_none());
        assert!(schema.get("additionalProperties").is_none());
        let props = &schema["properties"];
        assert_eq!(props["count"], json!({"type": "integer"}));
        assert_eq!(props["name"], json!({"type": "string", "nullable": true}));
        let items = &props["tags"]["items"];
        assert!(items.get("additionalProperties").is_none());
        assert_eq!(
            items["properties"]["id"],
            json!({"type": "string", "nullable": true})
        );
        assert_eq!(props["extra"], json!({"type": "object"}));
        assert_eq!(props["anything"], json!({"type": "object"}));
        assert_eq!(
            props["choice"]["anyOf"],
            json!([{"type": "string"}, {"type": "number"}])
        );
    }

    #[test]
    fn inlines_local_refs_and_folds_one_of_and_all_of() {
        let mut schema = json!({
            "type": "object",
            "$defs": {
                "path": { "type": "string", "description": "A file path." },
                "node": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string" },
                        "children": { "type": "array", "items": { "$ref": "#/$defs/node" } }
                    }
                }
            },
            "definitions": { "mode": { "type": "string", "enum": ["r", "w"] } },
            "properties": {
                "target": { "$ref": "#/$defs/path", "description": "Where to write." },
                "mode": { "$ref": "#/definitions/mode" },
                "tree": { "$ref": "#/$defs/node" },
                "value": { "oneOf": [{ "type": "string" }, { "$ref": "#/$defs/path" }] },
                "options": { "allOf": [
                    { "type": "object", "properties": { "a": { "type": "integer" } }, "required": ["a"] },
                    { "properties": { "b": { "type": "boolean" } }, "required": ["b"] }
                ]},
                "missing": { "$ref": "https://example.com/schema.json" }
            }
        });
        inline_local_refs(&mut schema);
        sanitize_gemini_schema(&mut schema);

        assert!(schema.get("$defs").is_none());
        assert!(schema.get("definitions").is_none());
        let props = &schema["properties"];
        assert_eq!(
            props["target"],
            json!({"type": "string", "description": "Where to write."})
        );
        assert_eq!(props["mode"], json!({"type": "string", "enum": ["r", "w"]}));
        // A recursive definition expands once; the self-reference inside it
        // becomes a plain object.
        let tree = &props["tree"]["properties"];
        assert_eq!(tree["name"]["type"], "string");
        assert_eq!(
            tree["children"],
            json!({"type": "array", "items": {"type": "object"}})
        );
        assert_eq!(
            props["value"]["anyOf"],
            json!([{"type": "string"}, {"type": "string", "description": "A file path."}])
        );
        assert_eq!(
            props["options"],
            json!({
                "type": "object",
                "properties": { "a": { "type": "integer" }, "b": { "type": "boolean" } },
                "required": ["a", "b"]
            })
        );
        // A remote reference cannot be resolved; it degrades to an object.
        assert_eq!(props["missing"], json!({"type": "object"}));
    }

    #[test]
    fn gemini_tools_use_sanitized_parameters() {
        use milim_core::api::openai::ToolFunction;
        let tool = Tool {
            kind: "function".to_string(),
            function: ToolFunction {
                name: "t".to_string(),
                description: None,
                parameters: Some(json!({"type": "object", "additionalProperties": false})),
            },
        };
        let out = gemini_tools(&[tool]);
        assert_eq!(out[0]["parameters"], json!({"type": "object"}));
    }
}

#[cfg(test)]
mod thought_signature_tests {
    use super::*;
    use milim_core::api::openai::{FunctionCall, ToolCall};

    fn assistant_calls(ids: &[&str]) -> ChatMessage {
        ChatMessage {
            role: "assistant".into(),
            content: None,
            name: None,
            tool_calls: Some(
                ids.iter()
                    .map(|id| ToolCall {
                        id: Some((*id).to_string()),
                        kind: "function".into(),
                        function: FunctionCall {
                            name: "list_dir".into(),
                            arguments: "{}".into(),
                        },
                    })
                    .collect(),
            ),
            tool_call_id: None,
            reasoning_content: None,
            provider_state: None,
        }
    }

    #[test]
    fn streamed_signature_returns_with_its_call() {
        let mut state = GeminiStreamState::default();
        let line = r#"data: {"candidates":[{"content":{"parts":[{"functionCall":{"name":"list_dir","args":{}},"thoughtSignature":"sig-1"},{"functionCall":{"name":"list_dir","args":{}}}]}}]}"#;
        let GeminiLine::Delta(delta) = parse_sse_line(line, &mut state) else {
            panic!("expected a delta");
        };
        let ids: Vec<&str> = delta
            .tool_calls
            .iter()
            .map(|call| call.id.as_deref().unwrap())
            .collect();
        assert_ne!(ids[0], ids[1], "call ids are unique");

        let contents = build_contents(&[assistant_calls(&ids)], &state.signatures).unwrap();
        let parts = contents[0]["parts"].as_array().unwrap();
        assert_eq!(parts[0]["thoughtSignature"], "sig-1");
        assert!(
            parts[1].get("thoughtSignature").is_none(),
            "the unsigned sibling of a parallel batch stays unsigned"
        );
    }

    #[test]
    fn unknown_calls_get_the_placeholder_on_the_first_part_only() {
        let signatures = Mutex::new(ThoughtSignatures::default());
        let contents = build_contents(
            &[assistant_calls(&["call_from_other_model", "second"])],
            &signatures,
        )
        .unwrap();
        let parts = contents[0]["parts"].as_array().unwrap();
        assert_eq!(parts[0]["thoughtSignature"], SKIP_THOUGHT_SIGNATURE);
        assert!(parts[1].get("thoughtSignature").is_none());
    }

    #[test]
    fn provider_state_signatures_survive_a_restart() {
        let mut state = GeminiStreamState::default();
        let line = r#"data: {"candidates":[{"content":{"parts":[{"text":"Let me look."},{"functionCall":{"name":"list_dir","args":{}},"thoughtSignature":"sig-call"},{"text":"","thoughtSignature":"sig-text"}]},"finishReason":"STOP"}]}"#;
        let GeminiLine::Delta(delta) = parse_sse_line(line, &mut state) else {
            panic!("expected a delta");
        };
        let id = delta.tool_calls[0].id.clone().unwrap();
        let provider_state = state.provider_state().unwrap();
        assert_eq!(
            provider_state,
            json!({"gemini": {"signatures": {id.clone(): "sig-call"}, "text_signature": "sig-text"}})
        );

        // A new process has an empty cache; the saved state still signs.
        let mut message = assistant_calls(&[&id]);
        message.content = Some(Content::Text("Let me look.".into()));
        message.provider_state = Some(provider_state);
        let contents =
            build_contents(&[message], &Mutex::new(ThoughtSignatures::default())).unwrap();
        let parts = contents[0]["parts"].as_array().unwrap();
        assert_eq!(
            parts[0],
            json!({"text": "Let me look.", "thoughtSignature": "sig-text"})
        );
        assert_eq!(parts[1]["thoughtSignature"], "sig-call");
    }

    #[test]
    fn signature_cache_is_bounded() {
        let mut signatures = ThoughtSignatures::default();
        for index in 0..MAX_THOUGHT_SIGNATURES + 10 {
            signatures.insert(format!("call-{index}"), "sig".into());
        }
        assert_eq!(signatures.by_call.len(), MAX_THOUGHT_SIGNATURES);
        assert!(!signatures.by_call.contains_key("call-0"));
    }
}
