//! In-run context management: a cheap prompt-size estimate calibrated by
//! the provider's real counts, eliding older tool outputs, and choosing
//! which span of the conversation to summarize.

use std::ops::Range;

use milim_core::api::openai::{ChatMessage, Content, ContentPart, Tool, ToolCall};

/// Elide old tool outputs above this share of the context window.
pub(crate) const PRUNE_THRESHOLD: f64 = 0.60;
/// Once eliding starts it frees down to this share, so the next several
/// steps stay under [`PRUNE_THRESHOLD`] and leave the sent prefix untouched.
pub(crate) const PRUNE_TARGET: f64 = 0.45;
/// An eliding pass that cannot free this share of the window waits until
/// enough older output has built up, instead of editing one message a step.
pub(crate) const PRUNE_MIN_BATCH: f64 = 0.05;
/// Summarize older turns when still above this share after pruning.
pub(crate) const SUMMARIZE_THRESHOLD: f64 = 0.85;
/// Tool results shorter than this are never elided: a stub saves nothing.
const ELIDE_MIN_BYTES: usize = 1_024;
/// Tools whose results are instructions the run keeps following.
const NEVER_ELIDED_TOOLS: &[&str] = &["load_skill"];
/// Rough token cost charged for one image part.
const IMAGE_TOKENS: usize = 1_000;
/// Per-message framing overhead in tokens.
const MESSAGE_OVERHEAD_TOKENS: usize = 4;
/// Per-message cap when rendering a transcript for summarization.
const TRANSCRIPT_MESSAGE_MAX_CHARS: usize = 4_000;
/// Smallest per-message share when a transcript must fit the window.
const TRANSCRIPT_MESSAGE_MIN_CHARS: usize = 300;
/// Share of the context window a summarization transcript may fill.
const TRANSCRIPT_WINDOW_SHARE: f64 = 0.5;
/// Share of the context window a summary is asked to stay under.
const SUMMARY_WINDOW_SHARE: f64 = 0.05;
/// Bounds, in characters, of the size a summary is asked to stay under.
const SUMMARY_MIN_CHARS: usize = 1_500;
const SUMMARY_MAX_CHARS: usize = 12_000;
/// Longest plan re-attached to a summary, in characters.
const PLAN_MAX_CHARS: usize = 8_000;
const SUMMARY_PREFIX: &str = "Summary of the earlier conversation (older turns were condensed to save context; re-run tools if you need exact output):";
/// Opens the harness-owned state appended to a summary.
const SUMMARY_STATE_MARKER: &str = "[State kept by milim, current when this summary was written]";
/// Opens the plan appended to a summary.
const SUMMARY_PLAN_MARKER: &str = "[Plan presented with exit_plan_mode before plan mode ended, verbatim; follow it unless the user has changed it since]";
/// The tool whose call carries a plan for the user to approve.
const EXIT_PLAN_MODE_TOOL: &str = "exit_plan_mode";
/// Opens the per-turn context message the server puts before a turn's user
/// message (date, git state, relevant skills). A later turn's supersedes it.
const TURN_CONTEXT_MARKER: &str = "Context for this turn";
/// Opens the context a `UserPromptSubmit` hook added to a turn (see
/// `intercept::context_message`).
const HOOK_CONTEXT_MARKER: &str = "<system-reminder>\nUserPromptSubmit hook context:";

/// How much recent context compaction keeps verbatim.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Retention {
    /// Most recent tool results kept when pruning (results answering the
    /// latest assistant turn are always kept).
    pub tool_results: usize,
    /// Most recent turns (assistant or user messages, with their tool
    /// results) kept when summarizing.
    pub turns: usize,
    /// Keep the exchange before the run's request verbatim: the previous
    /// user message through the answer the user is replying to. A request
    /// like "yes, go with option 2" means nothing without it.
    pub last_exchange: bool,
}

/// The exchange before the run's request is summarized after all when it
/// alone would fill more than this share of the context window.
pub(crate) const EXCHANGE_MAX_SHARE: f64 = 0.25;

/// Compaction under threshold pressure.
pub(crate) const RETAIN: Retention = Retention {
    tool_results: 6,
    turns: 4,
    last_exchange: true,
};
/// Compaction after the provider rejected the prompt as too long.
pub(crate) const RETAIN_FORCED: Retention = Retention {
    tool_results: 0,
    turns: 2,
    last_exchange: false,
};

/// Estimate prompt tokens as characters / 4 plus small per-message and
/// per-image allowances. No tokenizer is bundled; this errs toward
/// consistency, not precision.
pub(crate) fn estimate_tokens(messages: &[ChatMessage], tools: &[Tool]) -> usize {
    let mut chars = 0;
    let mut images = 0;
    for message in messages {
        match &message.content {
            Some(Content::Text(text)) => chars += text.chars().count(),
            Some(Content::Parts(parts)) => {
                for part in parts {
                    match part {
                        ContentPart::Text { text } => chars += text.chars().count(),
                        ContentPart::ImageUrl { .. } => images += 1,
                        _ => {}
                    }
                }
            }
            None => {}
        }
        if let Some(reasoning) = &message.reasoning_content {
            chars += reasoning.chars().count();
        }
        for call in message.tool_calls.iter().flatten() {
            chars += call.function.name.len() + call.function.arguments.chars().count();
        }
    }
    let tools_chars = serde_json::to_string(tools).map_or(0, |encoded| encoded.len());
    (chars + tools_chars).div_ceil(4)
        + images * IMAGE_TOKENS
        + messages.len() * MESSAGE_OVERHEAD_TOKENS
}

/// The run's view of its context window: the configured size, lowered once
/// a provider rejects a prompt as too long, and the provider's real prompt
/// count for the last request to calibrate the estimate.
#[derive(Debug, Clone, Default)]
pub(crate) struct ContextWindow {
    tokens: Option<usize>,
    /// (real prompt tokens, raw estimate) of the last answered request.
    calibration: Option<(usize, usize)>,
}

impl ContextWindow {
    pub(crate) fn new(tokens: Option<u32>) -> Self {
        Self {
            tokens: tokens
                .filter(|tokens| *tokens > 0)
                .map(|tokens| tokens as usize),
            calibration: None,
        }
    }

    /// The effective window, when known.
    pub(crate) fn tokens(&self) -> Option<usize> {
        self.tokens
    }

    /// Prompt tokens for `messages`: the provider's real count for the last
    /// request plus the estimated growth since, or the raw estimate before
    /// any request has reported usage. A provider that under-reports (for
    /// example by leaving out prompt tokens it served from a cache) never
    /// lowers the estimate below the raw count.
    pub(crate) fn estimate(&self, messages: &[ChatMessage], tools: &[Tool]) -> usize {
        let raw = estimate_tokens(messages, tools);
        match self.calibration {
            Some((real, estimated)) => raw.max((real + raw).saturating_sub(estimated)),
            None => raw,
        }
    }

    /// Record the real prompt size of a request whose raw estimate was
    /// `raw_estimate`. Providers that report no usage leave the estimate raw.
    pub(crate) fn calibrate(&mut self, raw_estimate: usize, prompt_tokens: u32) {
        if prompt_tokens > 0 {
            self.calibration = Some((prompt_tokens as usize, raw_estimate));
        }
    }

    /// A prompt estimated at `overflowing` tokens did not fit: treat that as
    /// the window for the rest of the run.
    pub(crate) fn lower(&mut self, overflowing: usize) {
        let overflowing = overflowing.max(1);
        self.tokens = Some(
            self.tokens
                .map_or(overflowing, |tokens| tokens.min(overflowing)),
        );
    }
}

/// What replaces an elided tool result. `repeatable` is whether running the
/// call again is harmless (a read-only call); for anything else the model is
/// told the action already happened instead of being invited to repeat it.
pub(crate) fn elided_stub(tool: &str, repeatable: bool) -> String {
    if repeatable {
        format!("[output of {tool} elided to save context; re-run the tool if you need it]")
    } else {
        format!("[output of {tool} elided to save context; the call already ran and its effects stand, so do not repeat it to see this output]")
    }
}

/// How much one eliding pass should free, in estimated tokens.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PruneGoal {
    /// The pass stops once it has freed this much.
    pub tokens: usize,
    /// The pass does nothing unless it can free at least this much.
    pub min_tokens: usize,
}

/// Replace the content of tool results older than the most recent `keep`
/// with a short stub, oldest first, until `goal` is met (every such result
/// without a goal). Results answering the latest assistant turn, results
/// under [`ELIDE_MIN_BYTES`], and [`NEVER_ELIDED_TOOLS`] are never touched,
/// and messages are only edited in place, so every tool_call keeps its
/// tool_result. `repeatable` says whether a call is safe to run again, which
/// picks the stub's wording. Returns the indexes of the elided messages.
pub(crate) fn elide_old_tool_results(
    messages: &mut [ChatMessage],
    keep: usize,
    goal: Option<PruneGoal>,
    repeatable: &dyn Fn(&ToolCall) -> bool,
) -> Vec<usize> {
    let latest_turn = messages
        .iter()
        .rposition(|message| message.role == "assistant" && message.tool_calls.is_some())
        .unwrap_or(messages.len());
    let tool_indexes = messages
        .iter()
        .enumerate()
        .filter(|(index, message)| message.role == "tool" && *index < latest_turn)
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    let keep_from = messages[latest_turn..]
        .iter()
        .filter(|message| message.role == "tool")
        .count();
    let prunable = tool_indexes
        .len()
        .saturating_sub(keep.saturating_sub(keep_from));
    // (index, stub, estimated tokens freed)
    let mut candidates = Vec::new();
    for &index in &tool_indexes[..prunable] {
        let current = messages[index].text_content();
        if current.starts_with("[output of ") || current.len() < ELIDE_MIN_BYTES {
            continue;
        }
        let call = tool_call_for(messages, index);
        let name = call.map_or("tool", |call| call.function.name.as_str());
        if NEVER_ELIDED_TOOLS.contains(&name) {
            continue;
        }
        let stub = elided_stub(name, call.is_some_and(repeatable));
        let freed = current.chars().count().saturating_sub(stub.chars().count()) / 4;
        if freed > 0 {
            candidates.push((index, stub, freed));
        }
    }
    if let Some(goal) = goal {
        let available: usize = candidates.iter().map(|(_, _, freed)| freed).sum();
        if available < goal.min_tokens {
            return Vec::new();
        }
    }
    let mut elided = Vec::new();
    let mut freed_total = 0;
    for (index, stub, freed) in candidates {
        if goal.is_some_and(|goal| freed_total >= goal.tokens) {
            break;
        }
        messages[index].content = Some(Content::Text(stub));
        freed_total += freed;
        elided.push(index);
    }
    elided
}

fn tool_call_for(messages: &[ChatMessage], tool_index: usize) -> Option<&ToolCall> {
    let call_id = messages[tool_index].tool_call_id.as_deref()?;
    messages[..tool_index]
        .iter()
        .rev()
        .filter_map(|message| message.tool_calls.as_ref())
        .flatten()
        .find(|call| call.id.as_deref() == Some(call_id))
}

/// Context a turn carries that the next turn's own copy supersedes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TurnBlock {
    /// The server's per-turn context (see [`TURN_CONTEXT_MARKER`]).
    Context,
    /// A `UserPromptSubmit` hook's context (see [`HOOK_CONTEXT_MARKER`]).
    Hook,
}

const TURN_BLOCKS: [TurnBlock; 2] = [TurnBlock::Context, TurnBlock::Hook];

fn turn_block(message: &ChatMessage) -> Option<TurnBlock> {
    if message.role != "system" {
        return None;
    }
    match &message.content {
        Some(Content::Text(text)) if text.starts_with(TURN_CONTEXT_MARKER) => {
            Some(TurnBlock::Context)
        }
        Some(Content::Text(text)) if text.starts_with(HOOK_CONTEXT_MARKER) => Some(TurnBlock::Hook),
        _ => None,
    }
}

/// Whether `message` is the per-turn context the server puts before a turn's
/// user message.
pub fn is_turn_context(message: &ChatMessage) -> bool {
    turn_block(message) == Some(TurnBlock::Context)
}

/// Where the conversation starts: the first message after the leading
/// system prompt. A summary or a turn's own context is part of the
/// conversation even though it is a system message. Compaction never changes
/// anything before it.
pub fn conversation_start(messages: &[ChatMessage]) -> usize {
    messages
        .iter()
        .position(|message| {
            message.role != "system" || is_summary(message) || turn_block(message).is_some()
        })
        .unwrap_or(messages.len())
}

/// Finds per-turn blocks that a newer one of their kind has replaced.
struct Superseded([Option<usize>; 2]);

impl Superseded {
    fn of(messages: &[ChatMessage]) -> Self {
        Self(TURN_BLOCKS.map(|kind| {
            messages
                .iter()
                .rposition(|message| turn_block(message) == Some(kind))
        }))
    }

    fn contains(&self, index: usize, message: &ChatMessage) -> bool {
        turn_block(message).is_some_and(|kind| self.0[kind as usize] != Some(index))
    }
}

/// What one summary replaces: stale messages before the user request that
/// started the run, and the run's own older turns after it. The request
/// sits between the two, after any exchange kept with it, and is never
/// summarized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SummaryPlan {
    pub before: Range<usize>,
    pub after: Range<usize>,
}

impl SummaryPlan {
    /// Where the summarized span ends. Messages from here on stay verbatim.
    pub(crate) fn end(&self) -> usize {
        if self.after.is_empty() {
            self.before.end
        } else {
            self.after.end
        }
    }

    fn indexes(&self) -> impl DoubleEndedIterator<Item = usize> {
        self.before.clone().chain(self.after.clone())
    }
}

/// Choose what to summarize. Everything after the leading system prompt is
/// a candidate, oldest first, up to the last `retain.turns` turns and never
/// past the latest assistant turn, so the current step stays coherent.
/// `anchor` is the user request that started the run (the first user
/// message when unknown); it is always kept, and with
/// `retain.last_exchange` so is the exchange it replies to, from the user
/// message that opened it. Spans start and end at turn boundaries, so no
/// tool_call is separated from its tool_result, and when only older history
/// is summarized the kept messages open with a user turn. `None` when there
/// is nothing old enough to summarize.
pub(crate) fn summary_span(
    messages: &[ChatMessage],
    anchor: Option<usize>,
    retain: Retention,
) -> Option<SummaryPlan> {
    let head = conversation_start(messages);
    if head >= messages.len() {
        return None;
    }
    let anchor = anchor
        .filter(|anchor| *anchor >= head && messages.get(*anchor).is_some_and(|m| m.role == "user"))
        .or_else(|| {
            messages[head..]
                .iter()
                .position(|message| message.role == "user")
                .map(|offset| head + offset)
        });
    let turn_starts = (head..messages.len())
        .filter(|index| matches!(messages[*index].role.as_str(), "assistant" | "user"))
        .collect::<Vec<_>>();
    let keep_turns = retain.turns.max(1);
    if turn_starts.len() <= keep_turns {
        return None;
    }
    let latest_assistant = messages
        .iter()
        .rposition(|message| message.role == "assistant")
        .unwrap_or(messages.len());
    let recent = turn_starts[turn_starts.len() - keep_turns].min(latest_assistant);
    let exchange = anchor
        .filter(|_| retain.last_exchange)
        .and_then(|anchor| exchange_start(messages, head, anchor));
    let plan = match anchor {
        Some(anchor) if anchor < recent => SummaryPlan {
            before: head..exchange.unwrap_or(anchor),
            after: anchor + 1..recent,
        },
        _ => {
            let end = (recent..messages.len())
                .find(|index| messages[*index].role == "user")
                .unwrap_or(recent);
            let end = exchange.map_or(end, |exchange| end.min(exchange));
            SummaryPlan {
                before: head..end,
                after: end..end,
            }
        }
    };
    plan.indexes()
        .any(|index| messages[index].role != "system")
        .then_some(plan)
}

/// The exchange the request at `anchor` replies to: from the user message
/// that opened the previous turn up to the request. `None` when the request
/// is the first one.
pub(crate) fn last_exchange(messages: &[ChatMessage], anchor: usize) -> Option<Range<usize>> {
    let anchor = anchor.min(messages.len());
    exchange_start(messages, conversation_start(messages), anchor).map(|start| start..anchor)
}

/// The user message that opens the exchange before the request at `anchor`.
/// A user message right after tool results is taken for a mid-turn note
/// (steering, an image follow-up), not a request, unless no other one
/// precedes the anchor; the exchange then starts one request earlier, which
/// keeps more, never less.
fn exchange_start(messages: &[ChatMessage], head: usize, anchor: usize) -> Option<usize> {
    let users = || {
        (head..anchor)
            .rev()
            .filter(|index| messages[*index].role == "user")
    };
    users()
        .find(|index| *index == 0 || messages[*index - 1].role != "tool")
        .or_else(|| users().next())
}

/// Replace the plan's messages with `summary` (see [`summary_message`]) and
/// return how many were folded into it or dropped. Earlier summaries are
/// folded, never kept, and a turn's context that a later turn superseded is
/// dropped. Other system context in the span (steering notes, injected
/// context) stays verbatim after the summary. The summary takes the place of
/// the run's own older turns, or of the older history when only history was
/// summarized; the request keeps its own turn context right before it.
/// `anchor` is shifted to match.
pub(crate) fn apply_summary(
    messages: &mut Vec<ChatMessage>,
    plan: &SummaryPlan,
    anchor: &mut Option<usize>,
    summary: ChatMessage,
) -> usize {
    let superseded = Superseded::of(messages);
    let kept = |range: Range<usize>| {
        range
            .filter(|index| {
                let message = &messages[*index];
                message.role == "system"
                    && !is_summary(message)
                    && !superseded.contains(*index, message)
            })
            .map(|index| messages[index].clone())
            .collect::<Vec<_>>()
    };
    let kept_before = kept(plan.before.clone());
    let kept_after = kept(plan.after.clone());
    let folded = plan.before.len() - kept_before.len() + plan.after.len() - kept_after.len();
    let before_replacement = if plan.after.is_empty() {
        let replacement = kept_before.len() + 1;
        messages.splice(
            plan.before.clone(),
            std::iter::once(summary).chain(kept_before),
        );
        replacement
    } else {
        let (own, others): (Vec<_>, Vec<_>) = kept_before.into_iter().partition(is_turn_context);
        messages.splice(
            plan.after.clone(),
            std::iter::once(summary).chain(others).chain(kept_after),
        );
        let replacement = own.len();
        messages.splice(plan.before.clone(), own);
        replacement
    };
    if let Some(index) = anchor.as_mut().filter(|index| **index >= plan.before.end) {
        *index = *index + before_replacement - plan.before.len();
    }
    folded
}

/// Render the plan's messages as a plain transcript for the summarization
/// request, so the request carries no tool_call pairing of its own. An
/// earlier summary is included in full so the new one can fold it in,
/// superseded turn context is left out, and other messages are cut to share
/// half of `window` tokens when it is known.
pub(crate) fn summary_transcript(
    messages: &[ChatMessage],
    plan: &SummaryPlan,
    window: Option<usize>,
) -> String {
    let superseded = Superseded::of(messages);
    let span = plan
        .indexes()
        .filter(|index| !superseded.contains(*index, &messages[*index]))
        .map(|index| &messages[index])
        .collect::<Vec<_>>();
    let per_message = window.map_or(TRANSCRIPT_MESSAGE_MAX_CHARS, |tokens| {
        let chars = (tokens as f64 * TRANSCRIPT_WINDOW_SHARE) as usize * 4;
        (chars / span.len().max(1))
            .clamp(TRANSCRIPT_MESSAGE_MIN_CHARS, TRANSCRIPT_MESSAGE_MAX_CHARS)
    });
    transcript(span.into_iter(), per_message)
}

fn transcript<'a>(messages: impl Iterator<Item = &'a ChatMessage>, max_chars: usize) -> String {
    let mut out = String::new();
    for message in messages {
        if is_summary(message) {
            let text = message.text_content();
            out.push_str(&format!(
                "### earlier summary\n{}\n\n",
                summary_parts(&text).0.trim()
            ));
            continue;
        }
        let mut text = message.text_content();
        for call in message.tool_calls.iter().flatten() {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&format!(
                "[called {} with {}]",
                call.function.name, call.function.arguments
            ));
        }
        if text.chars().count() > max_chars {
            text = text.chars().take(max_chars).collect::<String>() + " […]";
        }
        out.push_str(&format!("### {}\n{}\n\n", message.role, text.trim_end()));
    }
    out
}

pub(crate) const SUMMARY_INSTRUCTIONS: &str = "Condense the earlier part of an agent's working session so the agent can continue with less context. Write the summary under these headings, leaving out a heading with nothing to report:\n\
1. User requests and constraints: every request, correction, and constraint the user gave, in order, quoted verbatim where the wording matters.\n\
2. Decisions and approach: decisions made and the approach agreed with the user, in enough detail to keep following it, including options the user chose between and the one they picked.\n\
3. Files: files read, created, or changed, with what matters about each (key functions, line ranges, the change made).\n\
4. Commands and results: commands and tool calls that matter, with their key output.\n\
5. Errors and fixes: each error hit and how it was fixed, or that it is still open.\n\
6. Current state: what is done, what is in progress, and what has been verified.\n\
7. Next step: the immediate next step, tied to the latest request it serves.\n\
When the earlier part starts with an earlier summary, fold its content into yours. Leave out the bracketed state and plan sections milim appends to a summary; it re-attaches them itself. Do not invent details and do not address the user.";

/// The size a summary is asked to stay under, in characters: a small share
/// of the window when it is known. A reply over twice this is cut.
pub(crate) fn summary_limit_chars(window: Option<usize>) -> usize {
    window.map_or(SUMMARY_MAX_CHARS, |tokens| {
        ((tokens as f64 * SUMMARY_WINDOW_SHARE) as usize * 4)
            .clamp(SUMMARY_MIN_CHARS, SUMMARY_MAX_CHARS)
    })
}

/// [`SUMMARY_INSTRUCTIONS`] with the size the summary must stay under.
pub(crate) fn summary_instructions(limit_chars: usize) -> String {
    format!(
        "{SUMMARY_INSTRUCTIONS} Keep the whole summary under about {} words.",
        (limit_chars / 6).max(1)
    )
}

/// Opens the request that ends a summary request sent as the run's own
/// message prefix.
pub(crate) const SUMMARY_REQUEST_MARKER: &str = "[Context compaction request]";

/// The user message appended to the run's own message prefix to ask for its
/// summary. The prefix ends where the summarized span ends, so this message
/// is the marker the summary runs up to.
pub(crate) fn summary_request_message(limit_chars: usize) -> ChatMessage {
    ChatMessage::text(
        "user",
        format!(
            "{SUMMARY_REQUEST_MARKER}\nPause the task. Summarize the conversation above, from the first message after the system prompt up to this request. {} Reply with the summary only; do not call tools.",
            summary_instructions(limit_chars)
        ),
    )
}

/// State the harness holds itself and re-attaches to every summary, so a
/// summary can never lose it.
#[derive(Debug, Clone, Default)]
pub(crate) struct SummaryState {
    /// What the run's tools keep across steps, in their own words (the task
    /// checklist, background processes still running).
    pub notes: Vec<String>,
    /// The plan the user approved before plan mode ended (see
    /// [`approved_plan`]).
    pub plan: Option<String>,
}

/// The message that replaces a summarized span: the summary, cut to twice
/// `limit_chars` when the model ignored the size it was asked for, then the
/// harness-owned `state`.
pub(crate) fn summary_message(
    summary: &str,
    state: &SummaryState,
    limit_chars: usize,
) -> ChatMessage {
    let mut text = format!(
        "{SUMMARY_PREFIX}\n{}",
        bounded(summary.trim(), limit_chars.saturating_mul(2))
    );
    let notes = state
        .notes
        .iter()
        .map(|note| note.trim())
        .filter(|note| !note.is_empty())
        .collect::<Vec<_>>();
    if !notes.is_empty() {
        text.push_str(&format!(
            "\n\n{SUMMARY_STATE_MARKER}\n{}",
            notes.join("\n\n")
        ));
    }
    if let Some(plan) = state
        .plan
        .as_deref()
        .map(str::trim)
        .filter(|plan| !plan.is_empty())
    {
        text.push_str(&format!(
            "\n\n{SUMMARY_PLAN_MARKER}\n{}",
            bounded(plan, PLAN_MAX_CHARS)
        ));
    }
    ChatMessage::text("system", text)
}

/// `text` cut to `max_chars`, keeping its start and its end (where a summary
/// states what comes next).
fn bounded(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let head = max_chars * 2 / 3;
    let tail = max_chars - head;
    format!(
        "{}\n[… {} characters cut to fit the size limit …]\n{}",
        text.chars().take(head).collect::<String>().trim_end(),
        count - max_chars,
        text.chars()
            .skip(count - tail)
            .collect::<String>()
            .trim_start()
    )
}

/// A summary message's own text and the plan appended to it. The
/// harness-owned state is left out: it is rebuilt for every summary.
fn summary_parts(text: &str) -> (&str, Option<&str>) {
    let body = text.strip_prefix(SUMMARY_PREFIX).unwrap_or(text);
    let section = |marker: &str| body.find(&format!("\n\n{marker}\n"));
    let plan = section(SUMMARY_PLAN_MARKER)
        .map(|at| body[at + SUMMARY_PLAN_MARKER.len() + 3..].trim())
        .filter(|plan| !plan.is_empty());
    let end = [SUMMARY_STATE_MARKER, SUMMARY_PLAN_MARKER]
        .into_iter()
        .filter_map(section)
        .min()
        .unwrap_or(body.len());
    (&body[..end], plan)
}

/// The plan a summary of `plan`'s span must carry forward: the plan of the
/// latest `exit_plan_mode` call when the span would fold that call away, or
/// the plan an earlier summary in the span already carries when no such call
/// is left. `None` when the latest call stays verbatim outside the span. The
/// caller only asks once plan mode has ended, which is what approving a plan
/// does.
pub(crate) fn approved_plan(messages: &[ChatMessage], plan: &SummaryPlan) -> Option<String> {
    let presented = |message: &ChatMessage| {
        message
            .tool_calls
            .iter()
            .flatten()
            .rev()
            .filter(|call| call.function.name == EXIT_PLAN_MODE_TOOL)
            .find_map(|call| {
                serde_json::from_str::<serde_json::Value>(&call.function.arguments)
                    .ok()?
                    .get("plan")?
                    .as_str()
                    .map(str::trim)
                    .filter(|plan| !plan.is_empty())
                    .map(str::to_string)
            })
    };
    let in_span = |index: usize| plan.before.contains(&index) || plan.after.contains(&index);
    match messages
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, message)| Some((index, presented(message)?)))
    {
        Some((index, presented)) => in_span(index).then_some(presented),
        None => plan
            .indexes()
            .rev()
            .map(|index| &messages[index])
            .filter(|message| is_summary(message))
            .find_map(|message| {
                let text = message.text_content();
                summary_parts(&text).1.map(str::to_string)
            }),
    }
}

fn is_summary(message: &ChatMessage) -> bool {
    message.role == "system"
        && matches!(&message.content, Some(Content::Text(text)) if text.starts_with(SUMMARY_PREFIX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use milim_core::api::openai::FunctionCall;

    fn assistant_call(id: &str, name: &str) -> ChatMessage {
        assistant_call_with(id, name, "{}")
    }

    fn assistant_call_with(id: &str, name: &str, arguments: &str) -> ChatMessage {
        ChatMessage {
            role: "assistant".into(),
            content: None,
            name: None,
            tool_calls: Some(vec![ToolCall {
                id: Some(id.into()),
                kind: "function".into(),
                function: FunctionCall {
                    name: name.into(),
                    arguments: arguments.into(),
                },
            }]),
            tool_call_id: None,
            reasoning_content: None,
            provider_state: None,
        }
    }

    fn tool_result(id: &str, text: &str) -> ChatMessage {
        ChatMessage {
            role: "tool".into(),
            content: Some(Content::Text(text.into())),
            name: None,
            tool_calls: None,
            tool_call_id: Some(id.into()),
            reasoning_content: None,
            provider_state: None,
        }
    }

    /// One request followed by `turns` tool steps with `result_chars` of
    /// output each.
    fn conversation_of(turns: usize, result_chars: usize) -> Vec<ChatMessage> {
        let mut messages = vec![
            ChatMessage::text("system", "be useful"),
            ChatMessage::text("user", "do the task"),
        ];
        for turn in 0..turns {
            let id = format!("call-{turn}");
            messages.push(assistant_call(&id, &format!("tool_{turn}")));
            messages.push(tool_result(&id, &"x".repeat(result_chars)));
        }
        messages
    }

    fn conversation(turns: usize) -> Vec<ChatMessage> {
        conversation_of(turns, 1_500)
    }

    fn never(_: &ToolCall) -> bool {
        false
    }

    fn no_state() -> SummaryState {
        SummaryState::default()
    }

    fn summary(text: &str) -> ChatMessage {
        summary_message(text, &no_state(), SUMMARY_MAX_CHARS)
    }

    #[test]
    fn estimate_grows_with_content() {
        let small = estimate_tokens(&conversation(1), &[]);
        let large = estimate_tokens(&conversation(10), &[]);
        assert!(large > small + 1_000);
    }

    #[test]
    fn pruning_keeps_recent_results_and_pairing() {
        let mut messages = conversation(10);
        let before = messages.clone();
        let elided = elide_old_tool_results(&mut messages, RETAIN.tool_results, None, &never);
        // Tool results sit at 3, 5, ..., 21; the first four are elided.
        assert_eq!(elided, [3, 5, 7, 9]);
        assert_eq!(messages.len(), before.len());
        for (index, (after, before)) in messages.iter().zip(&before).enumerate() {
            assert_eq!(after.role, before.role);
            assert_eq!(after.tool_call_id, before.tool_call_id);
            assert_eq!(after.tool_calls.is_some(), before.tool_calls.is_some());
            if after.role == "tool" {
                if index <= 9 {
                    let turn = (index - 3) / 2;
                    assert_eq!(
                        after.text_content(),
                        elided_stub(&format!("tool_{turn}"), false)
                    );
                } else {
                    assert_eq!(after.text_content(), before.text_content());
                }
            }
        }
        assert!(
            elide_old_tool_results(&mut messages, RETAIN.tool_results, None, &never).is_empty(),
            "stubs are not re-elided"
        );
        // Forced pruning keeps only the latest turn's results.
        assert_eq!(
            elide_old_tool_results(&mut messages, 0, None, &never).len(),
            5
        );
        assert_eq!(messages[21].text_content(), "x".repeat(1_500));
    }

    #[test]
    fn pruning_never_touches_the_latest_turn_even_when_it_has_many_results() {
        let mut messages = vec![ChatMessage::text("user", "task")];
        let mut latest = assistant_call("a", "read");
        let calls = (0..8)
            .map(|n| ToolCall {
                id: Some(format!("latest-{n}")),
                kind: "function".into(),
                function: FunctionCall {
                    name: "read".into(),
                    arguments: "{}".into(),
                },
            })
            .collect();
        messages.push(assistant_call("old", "grep"));
        messages.push(tool_result("old", &"y".repeat(1_500)));
        latest.tool_calls = Some(calls);
        messages.push(latest);
        for n in 0..8 {
            messages.push(tool_result(&format!("latest-{n}"), &"z".repeat(1_500)));
        }
        assert_eq!(
            elide_old_tool_results(&mut messages, RETAIN.tool_results, None, &never),
            [2]
        );
        assert_eq!(messages[2].text_content(), elided_stub("grep", false));
        assert!(messages[4..]
            .iter()
            .all(|message| message.text_content() == "z".repeat(1_500)));
    }

    #[test]
    fn pruning_skips_small_results_and_skills_and_words_stubs_by_effect() {
        let mut messages = vec![
            ChatMessage::text("system", "be useful"),
            ChatMessage::text("user", "do the task"),
            assistant_call("small", "read_file"),
            tool_result("small", &"s".repeat(200)),
            assistant_call("skill", "load_skill"),
            tool_result("skill", &"k".repeat(5_000)),
            assistant_call("read", "read_file"),
            tool_result("read", &"r".repeat(5_000)),
            assistant_call("shell", "shell"),
            tool_result("shell", &"c".repeat(5_000)),
            assistant_call("latest", "read_file"),
            tool_result("latest", &"l".repeat(5_000)),
        ];
        let read_only = |call: &ToolCall| call.function.name == "read_file";
        let elided = elide_old_tool_results(&mut messages, 0, None, &read_only);
        assert_eq!(elided, [7, 9]);
        assert_eq!(
            messages[3].text_content(),
            "s".repeat(200),
            "small stays whole"
        );
        assert_eq!(
            messages[5].text_content(),
            "k".repeat(5_000),
            "a skill stays"
        );
        // A read can be repeated; a command that already ran must not be.
        assert_eq!(
            messages[7].text_content(),
            "[output of read_file elided to save context; re-run the tool if you need it]"
        );
        let shell = messages[9].text_content();
        assert!(
            shell.contains("the call already ran") && !shell.contains("re-run"),
            "{shell}"
        );
    }

    #[test]
    fn pruning_frees_down_to_its_goal_and_waits_for_a_batch() {
        // Twelve results of ~1,000 tokens each; the six most recent are kept.
        let mut messages = conversation_of(12, 4_000);
        // Too little to be worth breaking the sent prefix for.
        let waiting = elide_old_tool_results(
            &mut messages,
            RETAIN.tool_results,
            Some(PruneGoal {
                tokens: 2_000,
                min_tokens: 50_000,
            }),
            &never,
        );
        assert!(waiting.is_empty());
        assert!(messages
            .iter()
            .all(|message| !message.text_content().starts_with("[output of")));
        // Oldest first, and only until the goal is met.
        let elided = elide_old_tool_results(
            &mut messages,
            RETAIN.tool_results,
            Some(PruneGoal {
                tokens: 2_500,
                min_tokens: 500,
            }),
            &never,
        );
        assert_eq!(elided, [3, 5, 7]);
        assert_eq!(messages[9].text_content(), "x".repeat(4_000));
    }

    #[test]
    fn summary_span_keeps_task_and_recent_turns_on_turn_boundaries() {
        let messages = conversation(10);
        let plan = summary_span(&messages, Some(1), RETAIN).unwrap();
        assert!(plan.before.is_empty());
        assert_eq!(plan.after.start, 2);
        // The last four assistant turns (with their results) stay verbatim.
        assert_eq!(plan.after.end, messages.len() - 8);
        assert_eq!(messages[plan.after.end].role, "assistant");
        assert!(summary_span(&conversation(3), Some(1), RETAIN).is_none());
        let rendered = summary_transcript(&messages, &plan, None);
        assert!(rendered.contains("[called tool_0 with {}]"));
        assert!(rendered.contains("### tool"));
    }

    /// A thread with two earlier exchanges, then this run's request and
    /// `turns` tool steps.
    fn thread(turns: usize) -> Vec<ChatMessage> {
        let mut messages = vec![
            ChatMessage::text("system", "be useful"),
            ChatMessage::text("user", "first question"),
            ChatMessage::text("assistant", "first answer"),
            ChatMessage::text("user", "second question"),
            ChatMessage::text("assistant", "second answer"),
            ChatMessage::text("user", "current request"),
        ];
        for turn in 0..turns {
            let id = format!("call-{turn}");
            messages.push(assistant_call(&id, &format!("tool_{turn}")));
            messages.push(tool_result(&id, &"x".repeat(500)));
        }
        messages
    }

    #[test]
    fn summary_span_summarizes_stale_history_first_and_never_the_run_request() {
        let messages = thread(8);
        let anchor = 5;
        let plan = summary_span(&messages, Some(anchor), RETAIN).unwrap();
        // Older exchanges and the run's own older steps. The request stays,
        // and so does the exchange it replies to.
        assert_eq!(plan.before, 1..3);
        assert_eq!(messages[plan.before.end].text_content(), "second question");
        assert_eq!(plan.after, anchor + 1..messages.len() - 8);
        assert!(!plan.before.contains(&anchor) && !plan.after.contains(&anchor));
        assert_eq!(last_exchange(&messages, anchor), Some(3..anchor));
        assert_eq!(last_exchange(&conversation(8), 1), None);
        // An exchange too large to keep is summarized with the rest.
        let folded = Retention {
            last_exchange: false,
            ..RETAIN
        };
        let plan = summary_span(&messages, Some(anchor), folded).unwrap();
        assert_eq!(plan.before, 1..anchor);

        // Early in the run the request is among the recent turns: only the
        // history is summarized, and what is kept opens with a user turn.
        let early = thread(1);
        let plan = summary_span(&early, Some(anchor), RETAIN).unwrap();
        assert_eq!(plan.after.len(), 0);
        assert_eq!(plan.before, 1..3);
        assert_eq!(early[plan.before.end].role, "user");

        // Forced compaction still keeps the latest assistant turn.
        let messages = thread(3);
        let plan = summary_span(&messages, Some(anchor), RETAIN_FORCED).unwrap();
        let latest = messages.len() - 2;
        assert!(plan.after.end <= latest);
    }

    /// Two earlier turns that replay with their own steps, each after its
    /// per-turn context, then this turn's context and request.
    fn replayed_turns() -> Vec<ChatMessage> {
        let mut messages = vec![ChatMessage::text("system", "be useful")];
        for turn in ["first", "second"] {
            messages.push(ChatMessage::text(
                "system",
                format!(
                    "{TURN_CONTEXT_MARKER}, captured when it started:\ndate of the {turn} turn"
                ),
            ));
            messages.push(ChatMessage::text("user", format!("{turn} question")));
            for step in 0..3 {
                let id = format!("{turn}-{step}");
                messages.push(assistant_call(&id, "read_file"));
                messages.push(tool_result(&id, &"x".repeat(500)));
            }
            messages.push(ChatMessage::text("assistant", format!("{turn} answer")));
        }
        messages.push(ChatMessage::text(
            "system",
            format!("{TURN_CONTEXT_MARKER}, captured when it started:\ndate of this turn"),
        ));
        messages.push(ChatMessage::text("user", "yes, go with option 2"));
        messages
    }

    #[test]
    fn a_summary_before_the_run_starts_keeps_the_exchange_the_request_answers() {
        let mut messages = replayed_turns();
        let request = messages.len() - 1;
        let mut anchor = Some(request);
        let second_question = messages
            .iter()
            .position(|message| message.text_content() == "second question")
            .unwrap();
        let plan = summary_span(&messages, anchor, RETAIN).unwrap();
        // The previous turn had three tool steps, yet its request and answer
        // stay: the summary stops at the user message that opened it.
        assert_eq!(plan.before, 1..second_question);
        assert!(plan.after.is_empty());

        // Superseded turn context is neither kept nor summarized.
        let rendered = summary_transcript(&messages, &plan, None);
        assert!(rendered.contains("first answer"));
        assert!(!rendered.contains(TURN_CONTEXT_MARKER), "{rendered}");

        apply_summary(&mut messages, &plan, &mut anchor, summary("- first turn"));
        let texts = messages
            .iter()
            .filter(|message| message.role != "tool" && message.tool_calls.is_none())
            .map(ChatMessage::text_content)
            .collect::<Vec<_>>();
        assert_eq!(texts[0], "be useful");
        assert!(texts[1].ends_with("- first turn"));
        assert_eq!(texts[2], "second question");
        assert_eq!(texts[3], "second answer");
        assert!(texts[4].ends_with("date of this turn"));
        assert_eq!(texts[5], "yes, go with option 2");
        assert_eq!(texts.len(), 6, "{texts:?}");
        assert_eq!(anchor, Some(messages.len() - 1));
        assert_eq!(
            conversation_start(&messages),
            1,
            "the conversation still starts at the summary"
        );

        // A prompt the provider rejected keeps less: everything before the
        // request is folded, and only the request's own context stays.
        let mut messages = replayed_turns();
        let mut anchor = Some(request);
        let plan = summary_span(&messages, anchor, RETAIN_FORCED).unwrap();
        assert_eq!(plan.before, 1..request);
        apply_summary(&mut messages, &plan, &mut anchor, summary("- both turns"));
        assert_eq!(messages.len(), 4);
        assert!(is_summary(&messages[1]));
        assert!(messages[2].text_content().ends_with("date of this turn"));
        assert_eq!(anchor, Some(3));
    }

    #[test]
    fn a_summary_during_the_run_keeps_only_the_latest_turn_context() {
        let mut messages = replayed_turns();
        let request = messages.len() - 1;
        messages.push(
            crate::intercept::context_message(&["branch main".to_string()]).expect("hook context"),
        );
        for step in 0..8 {
            let id = format!("now-{step}");
            messages.push(assistant_call(&id, "read_file"));
            messages.push(tool_result(&id, &"x".repeat(500)));
            if step == 1 {
                messages.push(ChatMessage::text("system", "Injected context:\nuse TOML"));
            }
        }
        let second_question = messages
            .iter()
            .position(|message| message.text_content() == "second question")
            .unwrap();
        let original = messages.clone();
        let mut anchor = Some(request);
        let plan = summary_span(&messages, anchor, RETAIN).unwrap();
        assert_eq!(plan.before, 1..second_question);
        apply_summary(
            &mut messages,
            &plan,
            &mut anchor,
            summary("- did early work"),
        );
        let texts = messages
            .iter()
            .map(ChatMessage::text_content)
            .collect::<Vec<_>>();
        // The exchange the request replies to stays where it was, then the
        // request with its own context; the summary and what the run was
        // told on the way follow it.
        assert_eq!(texts[1], "second question");
        assert_eq!(texts[8], "second answer");
        assert!(texts[9].ends_with("date of this turn"));
        assert_eq!(texts[10], "yes, go with option 2");
        assert_eq!(anchor, Some(10));
        assert!(is_summary(&messages[11]));
        assert!(texts[12].contains("UserPromptSubmit hook context:\nbranch main"));
        assert_eq!(texts[13], "Injected context:\nuse TOML");
        assert_eq!(messages[14].role, "assistant");
        assert_eq!(
            texts
                .iter()
                .filter(|text| text.starts_with(TURN_CONTEXT_MARKER))
                .count(),
            1,
            "earlier turns' context is gone"
        );

        // A prompt the provider rejected folds that exchange too. The
        // request still keeps its own context right before it.
        let mut messages = original;
        let mut anchor = Some(request);
        let plan = summary_span(&messages, anchor, RETAIN_FORCED).unwrap();
        assert_eq!(plan.before, 1..request);
        apply_summary(
            &mut messages,
            &plan,
            &mut anchor,
            summary("- did early work"),
        );
        let texts = messages
            .iter()
            .map(ChatMessage::text_content)
            .collect::<Vec<_>>();
        assert!(texts[1].ends_with("date of this turn"));
        assert_eq!(texts[2], "yes, go with option 2");
        assert_eq!(anchor, Some(2));
        assert!(is_summary(&messages[3]));
        assert!(texts[4].contains("UserPromptSubmit hook context:\nbranch main"));
        assert_eq!(texts[5], "Injected context:\nuse TOML");
        assert_eq!(messages[6].role, "assistant");
    }

    #[test]
    fn applying_a_summary_folds_earlier_summaries_and_keeps_mid_run_context() {
        let mut messages = thread(8);
        messages.insert(
            8,
            ChatMessage::text("system", "Injected context:\nbranch main"),
        );
        let mut anchor = Some(5);
        let plan = summary_span(&messages, anchor, RETAIN).unwrap();
        let folded = apply_summary(
            &mut messages,
            &plan,
            &mut anchor,
            summary("- did early work"),
        );
        assert_eq!(
            anchor,
            Some(3),
            "the request moved up with the older exchange folded"
        );
        assert_eq!(messages[1].text_content(), "second question");
        assert_eq!(messages[3].text_content(), "current request");
        assert!(is_summary(&messages[4]));
        assert_eq!(messages[5].text_content(), "Injected context:\nbranch main");
        assert_eq!(folded, 2 + (plan.after.len() - 1));
        assert_eq!(
            messages
                .iter()
                .filter(|message| is_summary(message))
                .count(),
            1
        );

        // More steps later: the earlier summary is folded into the next one,
        // not kept next to it.
        for turn in 8..14 {
            let id = format!("call-{turn}");
            messages.push(assistant_call(&id, &format!("tool_{turn}")));
            messages.push(tool_result(&id, &"x".repeat(500)));
        }
        let plan = summary_span(&messages, anchor, RETAIN).unwrap();
        assert!(plan.before.is_empty(), "the kept exchange stays kept");
        assert!(
            plan.after.contains(&4),
            "the old summary is part of the span"
        );
        let rendered = summary_transcript(&messages, &plan, None);
        assert!(rendered.starts_with("### earlier summary\n- did early work"));
        apply_summary(
            &mut messages,
            &plan,
            &mut anchor,
            summary("- did all the work"),
        );
        let summaries = messages
            .iter()
            .filter(|message| is_summary(message))
            .collect::<Vec<_>>();
        assert_eq!(summaries.len(), 1);
        assert!(summaries[0].text_content().ends_with("- did all the work"));
        assert_eq!(anchor, Some(3));
        assert_eq!(messages[3].text_content(), "current request");
    }

    #[test]
    fn summaries_carry_harness_state_and_the_approved_plan_forward() {
        let mut messages = vec![
            ChatMessage::text("system", "be useful"),
            ChatMessage::text("user", "plan the migration"),
            assistant_call_with(
                "plan-1",
                EXIT_PLAN_MODE_TOOL,
                r#"{"plan":"1. Add the column\n2. Backfill"}"#,
            ),
            tool_result("plan-1", "Waiting for the user's answer"),
            ChatMessage::text("assistant", "That is the plan."),
            ChatMessage::text("user", "Approved, go ahead"),
            ChatMessage::text("assistant", "The column is added."),
            ChatMessage::text("user", "Now the backfill"),
        ];
        for step in 0..8 {
            let id = format!("call-{step}");
            messages.push(assistant_call(&id, "shell"));
            messages.push(tool_result(&id, &"x".repeat(500)));
        }
        let mut anchor = Some(7);
        let plan = summary_span(&messages, anchor, RETAIN).unwrap();
        assert_eq!(
            plan.before,
            1..5,
            "the plan's turn is older than the kept exchange"
        );
        let approved = approved_plan(&messages, &plan);
        assert_eq!(approved.as_deref(), Some("1. Add the column\n2. Backfill"));
        let state = SummaryState {
            notes: vec!["Todo list (1/2 completed):\n[x] Add the column\n[~] Backfill".into()],
            plan: approved,
        };
        let message = summary_message("- added the column", &state, SUMMARY_MAX_CHARS);
        let text = message.text_content();
        assert!(text.contains("- added the column"));
        assert!(text.contains(&format!(
            "\n\n{SUMMARY_STATE_MARKER}\nTodo list (1/2 completed):"
        )));
        assert!(text.ends_with(&format!(
            "\n\n{SUMMARY_PLAN_MARKER}\n1. Add the column\n2. Backfill"
        )));
        apply_summary(&mut messages, &plan, &mut anchor, message);

        // The next summary folds this one: its text goes to the summarizer
        // without the state milim rebuilds, and the plan is carried over.
        for step in 8..14 {
            let id = format!("call-{step}");
            messages.push(assistant_call(&id, "shell"));
            messages.push(tool_result(&id, &"x".repeat(500)));
        }
        let plan = summary_span(&messages, anchor, RETAIN).unwrap();
        let rendered = summary_transcript(&messages, &plan, None);
        assert!(rendered.starts_with("### earlier summary\n- added the column\n\n### "));
        assert!(!rendered.contains("Todo list"), "{rendered}");
        assert_eq!(
            approved_plan(&messages, &plan).as_deref(),
            Some("1. Add the column\n2. Backfill")
        );

        // A plan whose call stays verbatim needs no copy.
        let mut recent = vec![
            ChatMessage::text("system", "be useful"),
            ChatMessage::text("user", "plan it"),
        ];
        for step in 0..8 {
            let id = format!("call-{step}");
            recent.push(assistant_call(&id, "shell"));
            recent.push(tool_result(&id, &"x".repeat(500)));
        }
        recent.push(assistant_call_with(
            "plan-2",
            EXIT_PLAN_MODE_TOOL,
            r#"{"plan":"new plan"}"#,
        ));
        recent.push(tool_result("plan-2", "Waiting"));
        let plan = summary_span(&recent, Some(1), RETAIN).unwrap();
        assert_eq!(approved_plan(&recent, &plan), None);
    }

    #[test]
    fn summaries_are_asked_for_a_bounded_size_and_cut_when_they_ignore_it() {
        assert_eq!(summary_limit_chars(None), SUMMARY_MAX_CHARS);
        assert_eq!(summary_limit_chars(Some(1_000_000)), SUMMARY_MAX_CHARS);
        assert_eq!(summary_limit_chars(Some(40_000)), 8_000);
        assert_eq!(summary_limit_chars(Some(1_000)), SUMMARY_MIN_CHARS);
        let instructions = summary_instructions(6_000);
        assert!(instructions.starts_with(SUMMARY_INSTRUCTIONS));
        assert!(instructions.ends_with("under about 1000 words."));
        for heading in [
            "User requests and constraints",
            "Files",
            "Errors and fixes",
            "Current state",
            "Next step",
        ] {
            assert!(SUMMARY_INSTRUCTIONS.contains(heading), "{heading}");
        }

        let runaway = format!("START {} END", "word ".repeat(2_000));
        let message = summary_message(&runaway, &no_state(), 1_500);
        let text = message.text_content();
        let body = text.strip_prefix(SUMMARY_PREFIX).unwrap();
        assert!(body.chars().count() < 3_100, "{}", body.chars().count());
        assert!(body.trim_start().starts_with("START"));
        assert!(body.ends_with("END"));
        assert!(body.contains("characters cut to fit the size limit"));
        let fitting = summary_message("- short", &no_state(), 1_500);
        assert_eq!(fitting.text_content(), format!("{SUMMARY_PREFIX}\n- short"));
    }

    #[test]
    fn transcript_fits_a_share_of_a_known_window() {
        let messages = conversation(40);
        let plan = summary_span(&messages, Some(1), RETAIN).unwrap();
        let unbounded = summary_transcript(&messages, &plan, None);
        let bounded = summary_transcript(&messages, &plan, Some(2_000));
        assert!(bounded.len() < unbounded.len());
        assert!(bounded.contains(" […]"));
    }

    #[test]
    fn calibrated_estimate_follows_the_real_prompt_count() {
        let messages = conversation(4);
        let raw = estimate_tokens(&messages, &[]);
        let mut window = ContextWindow::new(Some(10_000));
        assert_eq!(window.estimate(&messages, &[]), raw);
        window.calibrate(raw, 0);
        assert_eq!(
            window.estimate(&messages, &[]),
            raw,
            "no usage, no calibration"
        );
        window.calibrate(raw, 3_000);
        assert_eq!(window.estimate(&messages, &[]), 3_000);
        let mut grown = messages.clone();
        grown.push(tool_result("call-9", &"y".repeat(400)));
        let growth = estimate_tokens(&grown, &[]) - raw;
        assert_eq!(window.estimate(&grown, &[]), 3_000 + growth);

        window.calibrate(raw, 10);
        assert_eq!(
            window.estimate(&messages, &[]),
            raw,
            "under-reports never lower it"
        );

        window.lower(2_500);
        assert_eq!(window.tokens(), Some(2_500));
        window.lower(9_000);
        assert_eq!(window.tokens(), Some(2_500), "the window only shrinks");
        let mut unknown = ContextWindow::new(None);
        assert_eq!(unknown.tokens(), None);
        unknown.lower(4_000);
        assert_eq!(unknown.tokens(), Some(4_000));
    }
}
