//! `milim-privacy` - milim's local privacy filter.
//!
//! Detects credentials and common PII with deterministic rules and redacts
//! them to stable `[KIND_N]` placeholders, with a reversible map so cloud
//! replies can be un-redacted on the way back.
//!
//! The same credential detectors back the outbound privacy gate ([`scan`],
//! [`redact`]) and the run ledger's one-way scrubber ([`scrub_credentials`]),
//! so whatever the ledger masks locally is also caught before a remote send.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;

mod credentials;
mod pii;

pub use credentials::{
    credential_spans, is_credential_field, is_credential_field_name, scrub_credentials,
    REDACTED_CREDENTIAL,
};

/// A category of detected credential or PII.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DetectionKind {
    Email,
    Phone,
    Ssn,
    CreditCard,
    IpAddress,
    AwsAccessKey,
    GithubToken,
    /// A provider API key with a recognizable prefix (`sk-`, `xoxb-`, `AIza`).
    ApiKey,
    /// A PEM private key block.
    PrivateKey,
    /// An `Authorization` header value, bearer token, or JWT.
    AuthToken,
    /// The value of a credential-named field (`password=`, `"api_key":`) or
    /// the password in a URL.
    Secret,
}

impl DetectionKind {
    /// Placeholder label, e.g. `EMAIL`.
    fn label(self) -> &'static str {
        match self {
            DetectionKind::Email => "EMAIL",
            DetectionKind::Phone => "PHONE",
            DetectionKind::Ssn => "SSN",
            DetectionKind::CreditCard => "CREDIT_CARD",
            DetectionKind::IpAddress => "IP",
            DetectionKind::AwsAccessKey => "AWS_KEY",
            DetectionKind::GithubToken => "GITHUB_TOKEN",
            DetectionKind::ApiKey => "API_KEY",
            DetectionKind::PrivateKey => "PRIVATE_KEY",
            DetectionKind::AuthToken => "AUTH_TOKEN",
            DetectionKind::Secret => "SECRET",
        }
    }

    /// Whether this kind is a credential rather than personal data.
    pub fn is_credential(self) -> bool {
        matches!(
            self,
            DetectionKind::AwsAccessKey
                | DetectionKind::GithubToken
                | DetectionKind::ApiKey
                | DetectionKind::PrivateKey
                | DetectionKind::AuthToken
                | DetectionKind::Secret
        )
    }
}

/// One detected span.
#[derive(Debug, Clone, Serialize)]
pub struct Detection {
    pub kind: DetectionKind,
    pub value: String,
    pub start: usize,
    pub end: usize,
}

/// The reversible result of [`redact`].
#[derive(Debug, Clone, Serialize)]
pub struct Redaction {
    /// Text with detections replaced by `[KIND_N]` placeholders.
    pub text: String,
    /// placeholder → original value (for [`unredact`]).
    pub map: BTreeMap<String, String>,
}

/// All non-overlapping credential and PII detections in `text`, ordered by
/// position.
pub fn scan(text: &str) -> Vec<Detection> {
    let mut all = credentials::detect(text);
    all.extend(pii::detect(text));
    merge_detections(text, all)
}

/// Detections for a string stored under `key` in a JSON object. A literal
/// value under a credential-named key is one credential, whatever it looks
/// like; any other value is scanned as text.
pub fn scan_field(key: &str, value: &str) -> Vec<Detection> {
    if is_credential_field(key, value) {
        vec![Detection {
            kind: DetectionKind::Secret,
            value: value.to_string(),
            start: 0,
            end: value.len(),
        }]
    } else {
        scan(value)
    }
}

/// Resolve overlaps by merging them into one span, so no part of a detected
/// value is left behind. A credential names the merged span; otherwise the
/// earliest, longest detection does.
fn merge_detections(text: &str, mut all: Vec<Detection>) -> Vec<Detection> {
    all.sort_by(|a, b| {
        a.start
            .cmp(&b.start)
            .then(b.kind.is_credential().cmp(&a.kind.is_credential()))
            .then(b.end.cmp(&a.end))
    });
    let mut chosen: Vec<Detection> = Vec::new();
    for detection in all {
        match chosen.last_mut() {
            Some(last) if detection.start < last.end => {
                if detection.kind.is_credential() && !last.kind.is_credential() {
                    last.kind = detection.kind;
                }
                if detection.end > last.end {
                    last.end = detection.end;
                    last.value = text[last.start..last.end].to_string();
                }
            }
            _ => chosen.push(detection),
        }
    }
    chosen
}

/// True if `text` contains no detectable credential or PII.
pub fn is_clean(text: &str) -> bool {
    scan(text).is_empty()
}

/// Replace detections with stable `[KIND_N]` placeholders (same value → same
/// placeholder), returning the reversible map.
pub fn redact(text: &str) -> Redaction {
    let mut r = Redactor::new();
    let out = r.redact(text);
    Redaction {
        text: out,
        map: r.map,
    }
}

/// Stateful redactor for redacting **multiple** texts consistently: the same
/// value maps to the same `[KIND_N]` placeholder across every [`Redactor::redact`]
/// call, accumulating one combined reversal map. Use this to redact a batch of
/// chat messages so a placeholder never means two different originals.
#[derive(Debug, Default)]
pub struct Redactor {
    value_to_ph: HashMap<(DetectionKind, String), String>,
    counters: HashMap<DetectionKind, usize>,
    map: BTreeMap<String, String>,
}

impl Redactor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Redact `text`, reusing/extending the shared placeholder map.
    pub fn redact(&mut self, text: &str) -> String {
        let dets = scan(text);
        // Number placeholders in reading order, then replace from the end so
        // earlier byte offsets stay valid.
        let placeholders = dets
            .iter()
            .map(|d| self.placeholder(d.kind, &d.value))
            .collect::<Vec<_>>();
        let mut out = text.to_string();
        for (d, placeholder) in dets.iter().zip(&placeholders).rev() {
            out.replace_range(d.start..d.end, placeholder);
        }
        out
    }

    /// Redact a string stored under `key` in a JSON object: a literal value
    /// under a credential-named key becomes one placeholder, and any other
    /// value is redacted as text.
    pub fn redact_field(&mut self, key: &str, value: &str) -> String {
        if is_credential_field(key, value) {
            self.placeholder(DetectionKind::Secret, value)
        } else {
            self.redact(value)
        }
    }

    fn placeholder(&mut self, kind: DetectionKind, value: &str) -> String {
        let key = (kind, value.to_string());
        if let Some(placeholder) = self.value_to_ph.get(&key) {
            return placeholder.clone();
        }
        let n = self.counters.entry(kind).or_insert(0);
        *n += 1;
        let placeholder = format!("[{}_{}]", kind.label(), n);
        self.map.insert(placeholder.clone(), value.to_string());
        self.value_to_ph.insert(key, placeholder.clone());
        placeholder
    }

    /// The accumulated placeholder → original map (for [`unredact`]).
    pub fn map(&self) -> &BTreeMap<String, String> {
        &self.map
    }

    /// Consume the redactor, yielding the accumulated reversal map.
    pub fn into_map(self) -> BTreeMap<String, String> {
        self.map
    }

    /// True if nothing has been redacted yet.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// Reverse a [`redact`] by substituting originals back in.
pub fn unredact(text: &str, map: &BTreeMap<String, String>) -> String {
    let mut out = text.to_string();
    for (placeholder, original) in map {
        out = out.replace(placeholder, original);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_common_pii() {
        let aws_key = ["AKIA", "ABCDEFGHIJKLMNOP"].concat();
        let text = format!("Mail a@b.com, call 555-123-4567, SSN 123-45-6789, key {aws_key}.");
        let kinds: Vec<DetectionKind> = scan(&text).into_iter().map(|d| d.kind).collect();
        assert!(kinds.contains(&DetectionKind::Email));
        assert!(kinds.contains(&DetectionKind::Phone));
        assert!(kinds.contains(&DetectionKind::Ssn));
        assert!(kinds.contains(&DetectionKind::AwsAccessKey));
    }

    #[test]
    fn redact_unredact_round_trips() {
        let text = "Email a@b.com or a@b.com again; SSN 123-45-6789.";
        let r = redact(text);
        assert!(r.text.contains("[EMAIL_1]"));
        assert!(r.text.contains("[SSN_1]"));
        assert!(!r.text.contains("a@b.com"));
        // Same value reuses the same placeholder.
        assert_eq!(r.text.matches("[EMAIL_1]").count(), 2);
        assert_eq!(r.map["[EMAIL_1]"], "a@b.com");
        assert_eq!(unredact(&r.text, &r.map), text);
    }

    #[test]
    fn redactor_is_stable_across_texts() {
        // The same value gets the same placeholder across separate redact calls,
        // and distinct values get distinct placeholders (no cross-message collision).
        let mut r = Redactor::new();
        let a = r.redact("ping a@b.com");
        let b = r.redact("again a@b.com and c@d.com");
        assert_eq!(a, "ping [EMAIL_1]");
        assert_eq!(b, "again [EMAIL_1] and [EMAIL_2]");
        assert_eq!(r.map()["[EMAIL_1]"], "a@b.com");
        assert_eq!(r.map()["[EMAIL_2]"], "c@d.com");
    }

    #[test]
    fn clean_text_is_clean_and_failclosed() {
        assert!(is_clean("just a normal sentence with no secrets"));
        // Fail-closed: a redacted document must itself be clean.
        let r = redact("reach me at a@b.com");
        assert!(is_clean(&r.text), "redacted text still leaked PII");
    }

    #[test]
    fn credentials_redact_to_reversible_placeholders_that_scan_clean() {
        let key = ["sk-", "proj-Q7pX2mV9kL4sT8wR1yN6bC3dF5gH0jZaW2eR"].concat();
        let pem = "-----BEGIN RSA PRIVATE KEY-----\nMIIEow\nIBAAKC\n-----END RSA PRIVATE KEY-----";
        let text = format!(
            "OPENAI_API_KEY={key}\nDB_PASSWORD=s3cr3t-value-2024\n{pem}\ncurl -H 'Authorization: Bearer abcd1234efgh5678ijkl'"
        );
        let r = redact(&text);
        assert_eq!(
            r.text,
            "OPENAI_API_KEY=[API_KEY_1]\nDB_PASSWORD=[SECRET_1]\n[PRIVATE_KEY_1]\ncurl -H 'Authorization: Bearer [AUTH_TOKEN_1]'"
        );
        assert_eq!(r.map["[API_KEY_1]"], key);
        assert_eq!(r.map["[PRIVATE_KEY_1]"], pem);
        assert!(is_clean(&r.text), "placeholders must not be re-detected");
        assert_eq!(unredact(&r.text, &r.map), text);
    }

    #[test]
    fn overlapping_detections_merge_under_the_credential_kind() {
        // The password is also an email address; the whole value is one secret.
        let detections = scan("password=hunter2222@example.com next");
        assert_eq!(detections.len(), 1);
        assert_eq!(detections[0].kind, DetectionKind::Secret);
        assert_eq!(detections[0].value, "hunter2222@example.com");
    }

    #[test]
    fn credential_fields_are_one_secret_whatever_their_shape() {
        let detections = scan_field("password", "hunter2");
        assert_eq!(detections.len(), 1);
        assert_eq!(detections[0].kind, DetectionKind::Secret);
        assert!(scan_field("password", "$DB_PASSWORD").is_empty());
        assert_eq!(
            scan_field("note", "mail a@b.com")[0].kind,
            DetectionKind::Email
        );

        let mut redactor = Redactor::new();
        assert_eq!(redactor.redact_field("apiKey", "hunter2"), "[SECRET_1]");
        assert_eq!(redactor.redact_field("apiKey", "[SECRET_1]"), "[SECRET_1]");
        assert_eq!(
            redactor.redact_field("note", "mail a@b.com"),
            "mail [EMAIL_1]"
        );
        assert_eq!(redactor.map()["[SECRET_1]"], "hunter2");
    }

    #[test]
    fn scrubbing_masks_exactly_what_the_gate_detects_as_credentials() {
        let key = ["sk-", "proj-Q7pX2mV9kL4sT8wR1yN6bC3dF5gH0jZaW2eR"].concat();
        let text = format!("mail a@b.com with OPENAI_API_KEY={key}");
        assert_eq!(
            scrub_credentials(&text),
            "mail a@b.com with OPENAI_API_KEY=[REDACTED_CREDENTIAL]"
        );
        let scrubbed_spans = credential_spans(&text);
        let gate_spans = scan(&text)
            .into_iter()
            .filter(|detection| detection.kind.is_credential())
            .map(|detection| detection.start..detection.end)
            .collect::<Vec<_>>();
        assert_eq!(scrubbed_spans, gate_spans);
    }
}
