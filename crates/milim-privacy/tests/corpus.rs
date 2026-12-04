//! Labelled corpus for the shared detector set: what the outbound privacy
//! gate must catch (one entry per credential family and PII kind), and the
//! ordinary coding content it must leave alone.
//!
//! Credential-shaped fixtures are assembled from parts so the file itself
//! holds no literal that a secret scanner would flag.

use milim_privacy::{is_clean, redact, scan, scrub_credentials, unredact, DetectionKind};

const ALNUM: &str = "Q7pX2mV9kL4sT8wR1yN6bC3dF5gH0jZaW2eRuY4tP8";

fn token(prefix: &str, length: usize) -> String {
    format!("{prefix}{}", &ALNUM[..length])
}

fn pem(label: &str) -> String {
    format!(
        "-----BEGIN {label}-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASC\nBKcwggSjAgEAAoIBAQC7\n-----END {label}-----"
    )
}

/// `(label, text, secret that must be detected, expected kind)`.
fn must_detect() -> Vec<(&'static str, String, String, DetectionKind)> {
    use DetectionKind::*;
    let mut corpus = Vec::new();
    let mut add = |label: &'static str, template: &str, secret: String, kind: DetectionKind| {
        corpus.push((label, template.replace("{}", &secret), secret, kind));
    };

    // Provider API keys.
    add(
        "openai project key in .env",
        "OPENAI_API_KEY={}\nPORT=8080",
        token("sk-proj-", 40),
        ApiKey,
    );
    add(
        "openai legacy key",
        "use {} for the request",
        token("sk-", 40),
        ApiKey,
    );
    add(
        "anthropic key",
        "x-api-key: {}",
        token("sk-ant-api03-", 40),
        ApiKey,
    );
    add(
        "openrouter key",
        "key = \"{}\"",
        token("sk-or-v1-", 40),
        ApiKey,
    );
    add(
        "stripe live key",
        "stripe.api_key = '{}'",
        token("sk_live_", 24),
        ApiKey,
    );
    add(
        "slack bot token",
        "SLACK_TOKEN={}",
        format!("xoxb-{}-{}", &ALNUM[..12], &ALNUM[12..36]),
        ApiKey,
    );
    add(
        "google api key",
        "maps key {} here",
        token("AIza", 35),
        ApiKey,
    );
    add(
        "gitlab token",
        "glab auth login --token {}",
        token("glpat-", 20),
        ApiKey,
    );
    add(
        "hugging face token",
        "HF_TOKEN={}",
        token("hf_", 34),
        ApiKey,
    );
    add(
        "npm token",
        "//registry.npmjs.org/:_authToken={}",
        token("npm_", 36),
        ApiKey,
    );

    // GitHub tokens, every prefix.
    for (label, prefix) in [
        ("github personal token", "ghp_"),
        ("github oauth token", "gho_"),
        ("github user token", "ghu_"),
        ("github server token", "ghs_"),
        ("github refresh token", "ghr_"),
    ] {
        add(
            label,
            "git clone https://{}@github.com/org/repo.git",
            token(prefix, 36),
            GithubToken,
        );
    }
    add(
        "github fine-grained token",
        "GH_TOKEN={}",
        format!("github_pat_{}_{}", &ALNUM[..22], &ALNUM[..20]),
        GithubToken,
    );

    // AWS.
    add(
        "aws access key id",
        "aws_access_key_id = {}",
        ["AKIA", "IOSFODNN7EXAMPLE"].concat(),
        AwsAccessKey,
    );
    add(
        "aws temporary access key id",
        "export AWS_ACCESS_KEY_ID={}",
        ["ASIA", "IOSFODNN7EXAMPLE"].concat(),
        AwsAccessKey,
    );
    add(
        "aws secret access key",
        "AWS_SECRET_ACCESS_KEY={}",
        ["wJalrXUtnFEMI/K7MDENG", "/bPxRfiCYEXAMPLEKEY"].concat(),
        Secret,
    );

    // Private keys.
    for (label, pem_label) in [
        ("rsa private key", "RSA PRIVATE KEY"),
        ("openssh private key", "OPENSSH PRIVATE KEY"),
        ("ec private key", "EC PRIVATE KEY"),
        ("pkcs8 private key", "PRIVATE KEY"),
    ] {
        add(label, "cat id_rsa\n{}\n$ ", pem(pem_label), PrivateKey);
    }

    // Authorization headers, bearer tokens, JWTs.
    add(
        "authorization bearer header",
        "curl -H 'Authorization: Bearer {}' https://api.example.com",
        "abcd1234efgh5678ijkl".into(),
        AuthToken,
    );
    add(
        "authorization basic header",
        "Authorization: Basic {}",
        "dXNlcjpwYXNzd29yZDEyMw==".into(),
        AuthToken,
    );
    add(
        "bearer token in prose",
        "send it as bearer {} please",
        "abcd1234efgh5678ijkl9012".into(),
        AuthToken,
    );
    add(
        "json web token",
        "id_token: {}",
        format!("eyJ{}.eyJ{}.{}", &ALNUM[..17], &ALNUM[..30], &ALNUM[..40]),
        AuthToken,
    );

    // Credential-named key/value pairs.
    add(
        "password in .env",
        "DB_PASSWORD={}\nDB_HOST=db",
        "s3cr3t-value-2024".into(),
        Secret,
    );
    add(
        "password in json",
        "{\"user\": \"app\", \"password\": \"{}\"}",
        "hunter2-hunter2".into(),
        Secret,
    );
    add(
        "client secret in a query string",
        "?client_secret={}&page=2",
        "s3cr3t-value-2024".into(),
        Secret,
    );
    add(
        "django secret key",
        "SECRET_KEY = '{}'",
        "django-insecure-9x!k2m#p4q".into(),
        Secret,
    );
    add(
        "refresh token in yaml",
        "refresh_token: {}",
        "1//0gAbCdEfGhIjKlMnOpQrStUv".into(),
        Secret,
    );
    add(
        "database url password",
        "DATABASE_URL=postgres://app:{}@db.internal:5432/app",
        "Xk29fLq8".into(),
        Secret,
    );

    // PII.
    add(
        "email address",
        "contact {} about the invoice",
        "jane.doe@example.com".into(),
        Email,
    );
    add("us ssn", "SSN {} on file", "123-45-6789".into(), Ssn);
    add(
        "visa card number",
        "card {} exp 12/29",
        "4111 1111 1111 1111".into(),
        CreditCard,
    );
    add(
        "amex card number",
        "amex {}",
        "378282246310005".into(),
        CreditCard,
    );
    add(
        "us phone number",
        "call {} after 5",
        "(555) 123-4567".into(),
        Phone,
    );
    add(
        "international phone number",
        "whatsapp {}",
        "+44 20 7946 0958".into(),
        Phone,
    );
    add(
        "public ip address",
        "ssh deploy@{} -p 2222",
        "203.0.113.7".into(),
        IpAddress,
    );
    corpus
}

/// Ordinary coding content, labelled by why it is easy to mistake.
const MUST_NOT_DETECT: &[(&str, &str)] = &[
    // URLs.
    ("url in a comment", "// see https://github.com/rust-lang/rust/issues/12345"),
    ("url in code", r#"let res = fetch("https://api.example.com/v1/users?page=2&sort=asc");"#),
    ("loopback url", "curl http://127.0.0.1:7377/health"),
    ("localhost dev server", "devUrl: http://localhost:5180"),
    ("markdown link", "[docs](https://docs.rs/regex/1.11.1/regex/#syntax)"),
    ("url with a port", "proxy_pass http://backend.internal:8080/api;"),
    ("scp-style git remote", "origin\tgit@github.com:bildhaus/milim.git (fetch)"),
    // Versions.
    ("semver", "milim 0.2.77 -> 0.2.78"),
    ("v-prefixed tag", "git tag v1.12.3"),
    ("cargo dependency", r#"serde = { version = "1.0.219", features = ["derive"] }"#),
    ("four-part version", r#""version": "1.2.3.4""#),
    ("assembly version", r#"[assembly: AssemblyVersion("1.0.0.0")]"#),
    ("browser user agent", "Mozilla/5.0 Chrome/120.0.6099.71 Safari/537.36"),
    ("npm package spec", "npm install react@18.2.0 typescript@5.6.3"),
    ("pre-release spec", "react@18.3.0-canary.abc"),
    ("retina asset", "require('./assets/icon@2x.png')"),
    ("pinned requirement", "numpy==1.26.4.0"),
    // Timestamps and other long numbers.
    ("unix seconds", "created: 1700000000"),
    ("unix milliseconds", "created_at_ms: 1733221530123"),
    ("unix nanoseconds", "ts=1733221530123456789"),
    ("iso timestamp", "2026-12-03T10:15:30.123Z"),
    ("ten digit id", "order 5551234567 shipped"),
    ("sixteen digit id", "trace 1700000000000000"),
    ("max safe integer", "Number.MAX_SAFE_INTEGER = 9007199254740991"),
    ("u64 max", "u64::MAX = 18446744073709551615"),
    ("long float", "loss: 0.4111111111111111"),
    ("isbn", "ISBN 9781492052590"),
    ("aws arn", "arn:aws:iam::123456789012:role/Admin"),
    ("number columns", "  120   4567   88210 total"),
    ("line and column", "src/main.rs:120:15: error[E0308]"),
    // Hashes and ids.
    ("git sha", "commit 9aafceb1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7"),
    ("sha256", "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"),
    ("md5", "etag: d41d8cd98f00b204e9800998ecf8427e"),
    ("sri hash", r#"integrity="sha512-Xk3fLq8Zr1N6bC3dF5gH0jZaW2eRuY4tP8Q7pX2mV9kL4sT8wR1yN6bC3dF5gH0jZaW2eRuY4tP8Q7pX2mV9kA==""#),
    ("cargo checksum", r#"checksum = "3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855e""#),
    ("uuid", "id: 123e4567-e89b-12d3-a456-426614174000"),
    ("numeric uuid", "id: 12345678-1234-1234-1234-123456789012"),
    ("docker digest", "FROM rust@sha256:0d1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f9"),
    // Addresses that identify nobody.
    ("bind all interfaces", "listen 0.0.0.0:8080"),
    ("loopback address", "host = 127.0.0.1"),
    ("netmask", "netmask 255.255.255.0"),
    // Code that handles credentials without containing one.
    ("env lookup in js", "const client = new OpenAI({ apiKey: process.env.OPENAI_API_KEY });"),
    ("env lookup in python", r#"api_key = os.environ["OPENAI_API_KEY"]"#),
    ("env passthrough", "export OPENAI_API_KEY=$OPENAI_API_KEY"),
    ("shell variable header", r#"curl -H "Authorization: Bearer $TOKEN" "$URL""#),
    ("powershell header", r#"-Headers @{ Authorization = "Bearer $deviceKey" }"#),
    ("python f-string header", r#"headers = {"Authorization": f"Bearer {token}"}"#),
    ("js template header", "headers: { Authorization: `Bearer ${session.accessToken}` }"),
    ("rust struct field", "pub struct Login { pub password: Option<String>, pub api_key: Arc<Mutex<Option<String>>> }"),
    ("typescript type", "interface Credentials { password: string; apiKey?: string }"),
    ("zod schema", "password: z.string().min(8),"),
    ("function call value", "let password = rpassword::read_password()?;"),
    ("settings reference", "secret_key = settings.DJANGO_SECRET_KEY"),
    ("constant reference", "api_key=DEFAULT_OPENAI_API_KEY_ENV_NAME"),
    ("github actions secret", "password: ${{ secrets.REGISTRY_PASSWORD }}"),
    ("placeholder in docs", "API_KEY=<your-api-key-here>"),
    ("masked value", "password: ********"),
    ("templated database url", "postgres://{user}:{password}@{host}/{db}"),
    ("documented database url", "postgres://user:password@localhost:5432/app"),
    ("prose about auth", "Bearer authentication needs a password: required below."),
    ("words that start like a key", "sk-learn-is-a-python-library-for-machine-learning"),
    ("hyphenated words", "Run the task-list, then check disk-usage, flask-app, and the risk-register."),
    // Misc.
    ("css color", "color: rgb(255, 255, 255); border: 1px solid #ff00ff;"),
    ("python decorator", "@app.route(\"/users\")"),
    ("jsx scoped package", "import { Button } from \"@acme/ui\";"),
];

#[test]
fn every_credential_family_and_pii_kind_is_detected() {
    for (label, text, secret, kind) in must_detect() {
        let detections = scan(&text);
        let hit = detections.iter().find(|detection| {
            detection.value.contains(&secret) || secret.contains(&detection.value)
        });
        let Some(hit) = hit else {
            panic!("{label}: nothing detected in {text:?} (got {detections:?})");
        };
        assert_eq!(hit.kind, kind, "{label}: wrong kind for {text:?}");
        assert!(!is_clean(&text), "{label}");

        // Redact removes the value, leaves a clean text, and round-trips.
        let redaction = redact(&text);
        assert!(
            !redaction.text.contains(&secret),
            "{label}: redacted text still holds the value: {:?}",
            redaction.text
        );
        assert!(
            is_clean(&redaction.text),
            "{label}: redacted text is not clean: {:?}",
            redaction.text
        );
        assert_eq!(unredact(&redaction.text, &redaction.map), text, "{label}");

        // The ledger scrubber masks every credential the gate detects, and
        // leaves PII to the selected privacy mode.
        let scrubbed = scrub_credentials(&text);
        if kind.is_credential() {
            assert!(
                !scrubbed.contains(&secret),
                "{label}: scrubbed text still holds the credential: {scrubbed:?}"
            );
            assert!(scrubbed.contains("[REDACTED_CREDENTIAL]"), "{label}");
        } else {
            assert_eq!(scrubbed, text, "{label}");
        }
    }
}

#[test]
fn ordinary_coding_content_is_left_alone() {
    for (label, text) in MUST_NOT_DETECT {
        let detections = scan(text);
        assert!(
            detections.is_empty(),
            "{label}: {text:?} was detected as {detections:?}"
        );
        assert_eq!(scrub_credentials(text), *text, "{label}");
        assert_eq!(redact(text).text, *text, "{label}");
    }
}

#[test]
fn a_realistic_env_file_is_blocked_and_a_realistic_source_file_is_not() {
    let env_file = format!(
        "# local settings\nNODE_ENV=development\nPORT=3000\nOPENAI_API_KEY={}\nDATABASE_URL=postgres://app:{}@127.0.0.1:5432/app\n",
        token("sk-proj-", 40),
        "Xk29fLq8",
    );
    let kinds = scan(&env_file)
        .into_iter()
        .map(|detection| detection.kind)
        .collect::<Vec<_>>();
    assert_eq!(kinds, [DetectionKind::ApiKey, DetectionKind::Secret]);

    let source_file = r#"
use std::time::{SystemTime, UNIX_EPOCH};

/// Client for https://api.example.com/v2 (see https://docs.example.com/auth#keys).
pub struct Client {
    base_url: String, // e.g. http://127.0.0.1:7377
    api_key: String,
}

impl Client {
    pub fn from_env() -> Result<Self, Error> {
        let api_key = std::env::var("EXAMPLE_API_KEY")?;
        Ok(Self { base_url: DEFAULT_BASE_URL.to_string(), api_key })
    }

    fn authorize(&self, request: Request) -> Request {
        request.header("Authorization", format!("Bearer {}", self.api_key))
    }
}

#[test]
fn stamps_requests() {
    let started = 1733221530; // 2024-12-03
    assert_eq!(VERSION, "0.2.77");
    assert_eq!(digest, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
}
"#;
    let detections = scan(source_file);
    assert!(detections.is_empty(), "{detections:?}");
}
