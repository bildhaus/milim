//! Credential detectors shared by the outbound privacy gate and the run
//! ledger's scrubber.
//!
//! Each rule marks only the secret span, so the surrounding text survives and
//! a JSON document embedded in a string (tool-call arguments) stays valid
//! JSON after the span is replaced.

use std::ops::Range;
use std::sync::OnceLock;

use regex::{Captures, Regex};

use crate::{Detection, DetectionKind};

/// The marker [`scrub_credentials`] writes in place of a credential.
pub const REDACTED_CREDENTIAL: &str = "[REDACTED_CREDENTIAL]";

#[derive(Clone, Copy)]
enum CredentialRule {
    /// A PEM private key block, replaced whole.
    PrivateKey,
    /// A provider token with a recognizable prefix, replaced whole.
    PrefixedToken,
    /// The value of an `Authorization` header.
    AuthorizationHeader,
    /// A bearer token outside an `Authorization` header.
    Bearer,
    /// The value of a credential-named `key=value` or `"key": "value"` pair.
    KeyValue,
    /// The password of a `scheme://user:password@host` URL.
    UrlPassword,
}

fn credential_rules() -> &'static [(CredentialRule, Regex)] {
    static RULES: OnceLock<Vec<(CredentialRule, Regex)>> = OnceLock::new();
    RULES.get_or_init(|| {
        vec![
            (
                CredentialRule::PrivateKey,
                Regex::new(
                    r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
                )
                .unwrap(),
            ),
            (
                CredentialRule::PrefixedToken,
                Regex::new(concat!(
                    r"(?:sk-(?:proj-|ant-|or-|svcacct-|admin-)?[A-Za-z0-9_-]{20,}",
                    r"|[sr]k_(?:live|test)_[A-Za-z0-9]{16,}",
                    r"|gh[pousr]_[A-Za-z0-9]{36,}",
                    r"|github_pat_[A-Za-z0-9_]{22,}",
                    r"|glpat-[A-Za-z0-9_-]{20,}",
                    r"|xox[abposr]-[A-Za-z0-9-]{10,}",
                    r"|(?:AKIA|ASIA)[0-9A-Z]{16}",
                    r"|AIza[0-9A-Za-z_-]{35}",
                    r"|hf_[A-Za-z0-9]{30,}",
                    r"|npm_[A-Za-z0-9]{36,}",
                    r"|eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,})",
                ))
                .unwrap(),
            ),
            (
                CredentialRule::AuthorizationHeader,
                Regex::new(
                    r#"(?i)authorization(?:\\?["'])?\s*[:=]\s*(?:\\?["'])?(?:(bearer|basic|token|bot|digest)\s+)?([A-Za-z0-9._~+/-]{8,}=*)"#,
                )
                .unwrap(),
            ),
            (
                CredentialRule::Bearer,
                Regex::new(r"(?i)bearer\s+([A-Za-z0-9._~+/-]{16,}=*)").unwrap(),
            ),
            (
                CredentialRule::KeyValue,
                Regex::new(concat!(
                    r"(?i)(?:api[_-]?key|device[_-]?key|access[_-]?key|private[_-]?key",
                    r"|secret(?:[_-]?(?:access[_-]?)?key)?",
                    r"|(?:access|refresh|auth|bearer|session)[_-]?token|password|passwd)",
                    r#"(?:\\?["'])?\s*[:=]\s*(?:\\?["'])?([^\s"'\\&;,]{8,})"#,
                ))
                .unwrap(),
            ),
            (
                CredentialRule::UrlPassword,
                Regex::new(r#"[A-Za-z][A-Za-z0-9+.-]*://[^\s/:@"'\\]+:([^\s/@"'\\]+)@"#).unwrap(),
            ),
        ]
    })
}

/// Prefixes that mark a value as a reference (`$TOKEN`, `${KEY}`,
/// `<your key>`, `%KEY%`), a mask (`****`), or a marker (`[EMAIL_1]`) rather
/// than a literal secret.
const REFERENCE_PREFIXES: [char; 6] = ['$', '{', '<', '%', '*', '['];

/// Whether a value in credential position reads as source code rather than a
/// literal: a call or index expression, a generic type, or a digit-free
/// identifier path such as `process.env.OPENAI_API_KEY` or `self.password`.
fn code_reference(value: &str) -> bool {
    if value.contains(['(', ')', '[', ']', '{', '}', '<', '>']) {
        return true;
    }
    let path = value.trim_end_matches(['!', '?', '.', ':']);
    !path.is_empty()
        && path
            .split("::")
            .flat_map(|part| part.split("->"))
            .flat_map(|part| part.split('.'))
            .all(|segment| {
                !segment.is_empty()
                    && segment
                        .bytes()
                        .all(|byte| byte.is_ascii_alphabetic() || byte == b'_')
            })
}

/// Whether a value in credential position looks like a secret rather than a
/// reference, a marker, source code, or an ordinary word.
///
/// A dotted token whose segments are all letters is treated as code, so a
/// digit-free secret of that shape under a credential name is not detected.
fn secret_like(value: &str) -> bool {
    !value.starts_with(REFERENCE_PREFIXES)
        && value.len() >= 8
        && !code_reference(value)
        && (value.len() >= 20 || value.bytes().any(|byte| byte.is_ascii_digit()))
}

/// Whether the password part of a URL is a literal rather than a template
/// (`{password}`, `$PW`, `<password>`) or a documentation stand-in.
fn url_password_like(password: &str) -> bool {
    const STAND_INS: [&str; 6] = ["password", "pass", "passwd", "pwd", "secret", "token"];
    !password.starts_with(REFERENCE_PREFIXES)
        && !password.contains(['(', ')', '[', ']', '{', '}', '<', '>'])
        && !STAND_INS
            .iter()
            .any(|stand_in| password.eq_ignore_ascii_case(stand_in))
        && !password.bytes().all(|byte| byte == b'x' || byte == b'X')
}

/// Whether a match at `start` begins a token rather than continuing a word,
/// counting an escape like `\n` inside JSON-encoded text as a separator.
fn starts_token(text: &str, start: usize) -> bool {
    let before = &text.as_bytes()[..start];
    match before {
        [] => true,
        [.., b'\\', b'n' | b'r' | b't'] => true,
        [.., last] => !(last.is_ascii_alphanumeric() || matches!(last, b'_' | b'-')),
    }
}

fn prefixed_token_kind(token: &str) -> DetectionKind {
    if token.starts_with("AKIA") || token.starts_with("ASIA") {
        DetectionKind::AwsAccessKey
    } else if token.starts_with("gh") || token.starts_with("github_pat_") {
        DetectionKind::GithubToken
    } else if token.starts_with("eyJ") {
        DetectionKind::AuthToken
    } else {
        DetectionKind::ApiKey
    }
}

fn credential_match(
    rule: CredentialRule,
    text: &str,
    captures: &Captures<'_>,
) -> Option<(DetectionKind, Range<usize>)> {
    let whole = captures.get(0)?;
    match rule {
        CredentialRule::PrivateKey => Some((DetectionKind::PrivateKey, whole.range())),
        CredentialRule::PrefixedToken => {
            let token = whole.as_str();
            (starts_token(text, whole.start())
                && (!token.starts_with("sk-") || token.bytes().any(|byte| byte.is_ascii_digit())))
            .then(|| (prefixed_token_kind(token), whole.range()))
        }
        CredentialRule::AuthorizationHeader => {
            let value = captures.get(2)?;
            (captures.get(1).is_some() || secret_like(value.as_str()))
                .then(|| (DetectionKind::AuthToken, value.range()))
        }
        CredentialRule::Bearer => {
            let value = captures.get(1)?;
            (starts_token(text, whole.start()) && secret_like(value.as_str()))
                .then(|| (DetectionKind::AuthToken, value.range()))
        }
        CredentialRule::KeyValue => {
            let value = captures.get(1)?;
            secret_like(value.as_str()).then(|| (DetectionKind::Secret, value.range()))
        }
        CredentialRule::UrlPassword => {
            let value = captures.get(1)?;
            url_password_like(value.as_str()).then(|| (DetectionKind::Secret, value.range()))
        }
    }
}

/// Every credential match in `text`, unmerged and in rule order.
pub(crate) fn detect(text: &str) -> Vec<Detection> {
    let mut detections = Vec::new();
    for (rule, regex) in credential_rules() {
        for captures in regex.captures_iter(text) {
            if let Some((kind, span)) = credential_match(*rule, text, &captures) {
                detections.push(Detection {
                    kind,
                    value: text[span.clone()].to_string(),
                    start: span.start,
                    end: span.end,
                });
            }
        }
    }
    detections
}

/// The credential spans in `text`, ordered by position with overlapping
/// matches merged into one span.
pub fn credential_spans(text: &str) -> Vec<Range<usize>> {
    let mut spans = detect(text)
        .into_iter()
        .map(|detection| detection.start..detection.end)
        .collect::<Vec<_>>();
    spans.sort_by_key(|span| (span.start, span.end));
    let mut merged: Vec<Range<usize>> = Vec::new();
    for span in spans {
        match merged.last_mut() {
            Some(last) if span.start < last.end => last.end = last.end.max(span.end),
            _ => merged.push(span),
        }
    }
    merged
}

/// Replace each credential span in `text` with [`REDACTED_CREDENTIAL`],
/// leaving the rest of the text untouched. The replacement is one-way.
pub fn scrub_credentials(text: &str) -> String {
    let spans = credential_spans(text);
    if spans.is_empty() {
        return text.to_string();
    }
    let mut scrubbed = String::with_capacity(text.len());
    let mut cursor = 0;
    for span in spans {
        scrubbed.push_str(&text[cursor..span.start]);
        scrubbed.push_str(REDACTED_CREDENTIAL);
        cursor = span.end;
    }
    scrubbed.push_str(&text[cursor..]);
    scrubbed
}

/// Whether a JSON object key names a field that holds a credential, such as
/// `api_key`, `accessToken`, or `password`.
pub fn is_credential_field_name(key: &str) -> bool {
    let normalized = key
        .chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect::<String>();
    matches!(
        normalized.as_str(),
        "authorization"
            | "apikey"
            | "accesstoken"
            | "refreshtoken"
            | "bearertoken"
            | "devicekey"
            | "clientsecret"
            | "password"
            | "secret"
    )
}

/// Whether a string stored under `key` in a JSON object is a literal
/// credential: the key names a credential field and the value is neither
/// empty nor a reference or marker (`$TOKEN`, `[SECRET_1]`).
pub fn is_credential_field(key: &str, value: &str) -> bool {
    is_credential_field_name(key) && !value.is_empty() && !value.starts_with(REFERENCE_PREFIXES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_references_are_not_secrets() {
        for value in [
            "process.env.OPENAI_API_KEY",
            "settings.SECRET_KEY",
            "self.password_field.get()",
            "os.environ[",
            "Arc<Mutex<Option<String>>>",
            "config::API_KEY_VALUE",
            "DEFAULT_OPENAI_API_KEY_NAME",
            "$OPENAI_API_KEY",
            "${{secrets.DEPLOY_KEY}}",
            "<your-api-key-here>",
            "[SECRET_1]",
            "********",
        ] {
            assert!(!secret_like(value), "{value}");
        }
        for value in [
            "s3cr3t-value-2024",
            "hunter2222",
            "correct-horse-battery-staple",
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        ] {
            assert!(secret_like(value), "{value}");
        }
    }

    #[test]
    fn overlapping_rules_collapse_to_one_span() {
        let key = ["sk-", "proj-Q7pX2mV9kL4sT8wR1yN6bC3dF5gH0jZaW2eR"].concat();
        let text = format!("Authorization: Bearer {key}");
        let spans = credential_spans(&text);
        assert_eq!(spans.len(), 1);
        assert_eq!(&text[spans[0].clone()], key);
        assert_eq!(
            scrub_credentials(&text),
            "Authorization: Bearer [REDACTED_CREDENTIAL]"
        );
    }

    #[test]
    fn credential_fields_follow_the_key_name() {
        assert!(is_credential_field("apiKey", "short"));
        assert!(is_credential_field("client_secret", "x"));
        assert!(!is_credential_field("password", ""));
        assert!(!is_credential_field("password", "$DB_PASSWORD"));
        assert!(!is_credential_field("password", "[SECRET_1]"));
        assert!(!is_credential_field("path", "task-list.md"));
    }
}
