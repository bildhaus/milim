//! Provider retry policy for the agent loop: which failures are worth another
//! attempt, and how long to wait before it.

use std::time::Duration;

use milim_core::provider_error::{classify_provider_error, ProviderErrorKind};

/// Retries after the first attempt of one model step. With the default
/// one-second base they wait about 1, 2, 4, 8, 16, 30, 30, and 30 seconds
/// (half to all of each), one to two minutes in total: long enough to ride
/// out a provider overload without failing an unattended run.
pub(crate) const MAX_PROVIDER_RETRIES: u32 = 8;
/// Error for a provider stream that ended without its completion event
/// (adapters raise the same text when their terminal marker is missing).
pub(crate) const STREAM_ENDED_EARLY: &str = "provider stream ended before a completion event";
const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// Longest wait a provider may ask for (`Retry-After`) and still be retried.
/// A longer cooldown fails the step at once instead of spending attempts
/// that are sure to be refused.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(5 * 60);
/// Longest total wait across the retries of one request.
const MAX_TOTAL_WAIT: Duration = Duration::from_secs(10 * 60);
/// Retry window for a request made beside the run's model steps (a context
/// summary or a wrap-up report), which cannot see the run's time limit.
pub(crate) const SIDE_REQUEST_RETRY_WINDOW: Duration = Duration::from_secs(60);

/// A retryable provider failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Retryable {
    /// Short label for the UI, e.g. `rate limited (429)`.
    pub reason: String,
    /// The wait the provider asked for, as sent.
    pub retry_after: Option<Duration>,
}

/// Classify a provider error. Only throttling, overload, server errors,
/// request timeouts/conflicts, connection failures, and streams cut off
/// before their completion event are retryable; every other 4xx (auth,
/// quota, context length, bad request) is final.
pub(crate) fn retryable(message: &str) -> Option<Retryable> {
    let info = classify_provider_error(message);
    let retry_after = info.retry_after_secs.map(Duration::from_secs);
    let with_status = |label: &str| match info.status {
        Some(status) => format!("{label} ({status})"),
        None => label.to_string(),
    };
    match info.kind {
        ProviderErrorKind::Auth
        | ProviderErrorKind::Quota
        | ProviderErrorKind::ContextLength
        | ProviderErrorKind::ModelNotFound => return None,
        ProviderErrorKind::RateLimited => {
            return Some(Retryable {
                reason: with_status("rate limited"),
                retry_after,
            })
        }
        ProviderErrorKind::ProviderUnavailable => {
            let label = if info.status == Some(529)
                || message.to_ascii_lowercase().contains("overloaded")
            {
                "provider overloaded"
            } else if info.status.is_some() {
                "provider error"
            } else {
                "connection error"
            };
            return Some(Retryable {
                reason: with_status(label),
                retry_after,
            });
        }
        ProviderErrorKind::Unknown => {}
    }
    match info.status {
        Some(408) => Some(Retryable {
            reason: with_status("request timeout"),
            retry_after,
        }),
        Some(409) => Some(Retryable {
            reason: with_status("request conflict"),
            retry_after,
        }),
        Some(_) => None,
        None => {
            let text = message.to_ascii_lowercase();
            if text.contains("stream ended before") {
                return Some(Retryable {
                    reason: "incomplete stream".into(),
                    retry_after: None,
                });
            }
            [
                "connection closed",
                "connection aborted",
                "broken pipe",
                "unexpected eof",
                "error decoding response body",
                "incomplete message",
                "timeout",
            ]
            .iter()
            .any(|needle| text.contains(needle))
            .then(|| Retryable {
                reason: "connection error".into(),
                retry_after: None,
            })
        }
    }
}

/// Whether the provider rejected the request because the prompt does not
/// fit the model's context window.
pub(crate) fn context_overflow(message: &str) -> bool {
    classify_provider_error(message).kind == ProviderErrorKind::ContextLength
}

/// Whether a raw finish reason says generation stopped because the context
/// window filled up. Adapters that normalize it to `length` are handled as
/// an ordinary output cut-off instead.
pub(crate) fn context_overflow_finish(reason: &str) -> bool {
    matches!(
        reason.to_ascii_lowercase().as_str(),
        "model_context_window_exceeded" | "context_window_exceeded" | "context_length_exceeded"
    )
}

/// What to do about one failed provider request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RetryDecision {
    /// Wait `delay`, then send the same request again.
    Retry { delay: Duration, reason: String },
    /// The failure is final. `note` says why, when the request had already
    /// been retried or a retryable failure was not worth another attempt.
    GiveUp { note: Option<String> },
}

/// The retries of one request: how many were made and how long they waited.
#[derive(Debug, Default)]
pub(crate) struct RetryLadder {
    retries: u32,
    waited: Duration,
}

impl RetryLadder {
    /// Decide what follows the failure `message`. `base` is the first
    /// backoff; `remaining` is the time left before the run's time limit,
    /// which a wait never outlasts.
    pub(crate) fn next(
        &mut self,
        message: &str,
        base: Duration,
        remaining: Option<Duration>,
    ) -> RetryDecision {
        let attempts = self.retries + 1;
        let give_up = |note: String| RetryDecision::GiveUp { note: Some(note) };
        let retry = retryable(message).filter(|_| self.retries < MAX_PROVIDER_RETRIES);
        let Some(retry) = retry else {
            return RetryDecision::GiveUp {
                note: (attempts > 1).then(|| format!("gave up after {attempts} attempts")),
            };
        };
        if let Some(asked) = retry.retry_after.filter(|asked| *asked > MAX_RETRY_AFTER) {
            return give_up(format!(
                "not retried: the provider asked to wait {}s, longer than the {}s milim waits for one; try again later",
                asked.as_secs(),
                MAX_RETRY_AFTER.as_secs()
            ));
        }
        let delay = backoff_delay(base, attempts, retry.retry_after);
        if remaining.is_some_and(|remaining| delay >= remaining) {
            return give_up(format!(
                "not retried: the run time limit would pass during the {}ms backoff",
                delay.as_millis()
            ));
        }
        if self.waited + delay > MAX_TOTAL_WAIT {
            return give_up(format!(
                "gave up after {attempts} attempts and {}s of waiting",
                self.waited.as_secs()
            ));
        }
        self.retries += 1;
        self.waited += delay;
        RetryDecision::Retry {
            delay,
            reason: retry.reason,
        }
    }
}

/// Wait before retry `attempt` (1-based): the provider's Retry-After when it
/// asked for one, otherwise exponential backoff from `base` with equal
/// jitter, capped at 30s.
pub(crate) fn backoff_delay(
    base: Duration,
    attempt: u32,
    retry_after: Option<Duration>,
) -> Duration {
    if let Some(retry_after) = retry_after {
        return retry_after;
    }
    let exponential = base
        .saturating_mul(1u32 << attempt.saturating_sub(1).min(16))
        .min(MAX_BACKOFF);
    let half = exponential / 2;
    let jitter_ms = u64::try_from(half.as_millis()).unwrap_or(u64::MAX);
    let jitter = if jitter_ms == 0 {
        Duration::ZERO
    } else {
        Duration::from_millis((uuid::Uuid::new_v4().as_u128() as u64) % (jitter_ms + 1))
    };
    half + jitter
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_retryable_provider_failures() {
        let rate = retryable(
            "upstream error: x chat/completions -> 429 Too Many Requests: slow down (retry after 12s)",
        )
        .unwrap();
        assert_eq!(rate.reason, "rate limited (429)");
        assert_eq!(rate.retry_after, Some(Duration::from_secs(12)));
        let long =
            retryable("x chat/completions -> 429 Too Many Requests: busy (retry after 600s)")
                .unwrap();
        assert_eq!(long.retry_after, Some(Duration::from_secs(600)));
        assert_eq!(
            retryable("x messages -> 529 : overloaded_error")
                .unwrap()
                .reason,
            "provider overloaded (529)"
        );
        assert_eq!(
            retryable("x chat/completions -> 503 Service Unavailable: ")
                .unwrap()
                .reason,
            "provider error (503)"
        );
        assert!(retryable("x chat/completions -> 408 Request Timeout: ").is_some());
        assert!(retryable("x chat/completions -> 409 Conflict: ").is_some());
        assert!(retryable("upstream error: error sending request for url (https://x)").is_some());
        assert!(retryable("error decoding response body: connection closed").is_some());
        assert_eq!(
            retryable(STREAM_ENDED_EARLY).unwrap().reason,
            "incomplete stream"
        );
        assert!(retryable(
            "upstream error: anthropic messages stream ended before a completion event"
        )
        .is_some());
    }

    #[test]
    fn recognizes_context_overflow() {
        assert!(context_overflow(
            "prompt is too long: 210000 tokens > 200000 maximum"
        ));
        assert!(context_overflow(
            "x chat/completions -> 400 Bad Request: context_length_exceeded"
        ));
        assert!(!context_overflow(
            "x chat/completions -> 400 Bad Request: invalid schema"
        ));
        assert!(context_overflow_finish("model_context_window_exceeded"));
        assert!(!context_overflow_finish("length"));
    }

    #[test]
    fn never_retries_other_client_errors() {
        for message in [
            "x chat/completions -> 400 Bad Request: invalid tool schema",
            "x chat/completions -> 401 Unauthorized: bad key",
            "x chat/completions -> 404 Not Found: model gpt-9",
            "x chat/completions -> 422 Unprocessable Entity: nope",
            "x chat/completions -> 429 Too Many Requests: insufficient_quota",
            "prompt is too long: 210000 tokens > 200000 maximum",
            "something odd happened",
        ] {
            assert_eq!(retryable(message), None, "{message}");
        }
    }

    #[test]
    fn backoff_grows_exponentially_with_bounded_jitter_and_honors_retry_after() {
        let base = Duration::from_millis(1000);
        for attempt in 1..=4 {
            let full = Duration::from_millis(1000 * (1 << (attempt - 1)));
            let delay = backoff_delay(base, attempt, None);
            assert!(delay >= full / 2 && delay <= full, "{attempt}: {delay:?}");
        }
        assert!(backoff_delay(base, 10, None) <= Duration::from_secs(30));
        assert_eq!(backoff_delay(Duration::ZERO, 3, None), Duration::ZERO);
        assert_eq!(
            backoff_delay(base, 1, Some(Duration::from_secs(7))),
            Duration::from_secs(7)
        );
    }

    const OVERLOADED: &str = "x messages -> 529 : overloaded_error";

    #[test]
    fn the_default_ladder_outlasts_a_minute_of_overload() {
        let mut ladder = RetryLadder::default();
        let mut waited = Duration::ZERO;
        let mut retries = 0;
        while let RetryDecision::Retry { delay, reason } =
            ladder.next(OVERLOADED, Duration::from_secs(1), None)
        {
            assert_eq!(reason, "provider overloaded (529)");
            assert!(delay <= MAX_BACKOFF);
            waited += delay;
            retries += 1;
        }
        assert_eq!(retries, MAX_PROVIDER_RETRIES);
        // Equal jitter keeps at least half of 1+2+4+8+16+30+30+30 seconds.
        assert!(waited >= Duration::from_secs(60), "{waited:?}");
        assert!(waited <= Duration::from_secs(121), "{waited:?}");
        assert_eq!(
            ladder.next(OVERLOADED, Duration::from_secs(1), None),
            RetryDecision::GiveUp {
                note: Some(format!(
                    "gave up after {} attempts",
                    MAX_PROVIDER_RETRIES + 1
                ))
            }
        );
    }

    #[test]
    fn final_errors_are_not_retried_and_say_so_only_after_a_retry() {
        let mut ladder = RetryLadder::default();
        let unauthorized = "x chat/completions -> 401 Unauthorized: bad key";
        assert_eq!(
            ladder.next(unauthorized, Duration::ZERO, None),
            RetryDecision::GiveUp { note: None }
        );
        assert!(matches!(
            ladder.next(OVERLOADED, Duration::ZERO, None),
            RetryDecision::Retry { .. }
        ));
        assert_eq!(
            ladder.next(unauthorized, Duration::ZERO, None),
            RetryDecision::GiveUp {
                note: Some("gave up after 2 attempts".into())
            }
        );
    }

    #[test]
    fn retry_after_is_honored_up_to_five_minutes_and_refused_beyond() {
        let base = Duration::from_secs(1);
        let asked = |seconds: u64| {
            format!("x chat/completions -> 429 Too Many Requests: busy (retry after {seconds}s)")
        };
        let mut ladder = RetryLadder::default();
        assert_eq!(
            ladder.next(&asked(240), base, None),
            RetryDecision::Retry {
                delay: Duration::from_secs(240),
                reason: "rate limited (429)".into()
            }
        );
        // A cooldown longer than milim waits fails at once, with the reason.
        let RetryDecision::GiveUp { note: Some(note) } = ladder.next(&asked(900), base, None)
        else {
            panic!("a 15-minute cooldown is not waited out");
        };
        assert!(note.contains("asked to wait 900s"), "{note}");
        // Waits never outlast the run time limit...
        let RetryDecision::GiveUp { note: Some(note) } =
            RetryLadder::default().next(&asked(240), base, Some(Duration::from_secs(120)))
        else {
            panic!("the run would pass its time limit while waiting");
        };
        assert!(note.contains("run time limit"), "{note}");
        // ...or ten minutes in total for one request.
        let mut ladder = RetryLadder::default();
        for _ in 0..2 {
            assert!(matches!(
                ladder.next(&asked(300), base, None),
                RetryDecision::Retry { .. }
            ));
        }
        let RetryDecision::GiveUp { note: Some(note) } = ladder.next(&asked(300), base, None)
        else {
            panic!("the total wait is bounded");
        };
        assert!(note.contains("600s of waiting"), "{note}");
    }
}
