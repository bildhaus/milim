//! End-to-end checks for the local HTTP surface: input validation on the
//! privacy endpoints and the browser-origin guard on every listener.

use std::sync::Arc;

use milim_core::config::ServerConfiguration;
use milim_inference::test_backend::TestBackend;
use milim_server::AppState;
use serde_json::{json, Value};

/// Spawn the server on an ephemeral loopback port; return its base URL.
async fn spawn(state: AppState) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        milim_server::serve_listener(state, listener).await.unwrap();
    });
    format!("http://{addr}")
}

fn state_with(config: ServerConfiguration) -> AppState {
    AppState::new(Arc::new(TestBackend::new()), config)
}

async fn privacy_mode(client: &reqwest::Client, base: &str) -> Value {
    client
        .get(format!("{base}/privacy/mode"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn set_mode_from(
    client: &reqwest::Client,
    base: &str,
    origin: Option<&str>,
    mode: &str,
) -> reqwest::Response {
    let mut request = client
        .post(format!("{base}/privacy/mode"))
        .json(&json!({ "mode": mode }));
    if let Some(origin) = origin {
        request = request.header(reqwest::header::ORIGIN, origin);
    }
    request.send().await.unwrap()
}

#[tokio::test]
async fn privacy_mode_rejects_unknown_values_instead_of_turning_the_gate_off() {
    let base = spawn(state_with(ServerConfiguration::default())).await;
    let client = reqwest::Client::new();

    // Known modes are accepted in any letter case and echoed canonically.
    let set: Value = set_mode_from(&client, &base, None, "Block")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(set["mode"], "block");

    // An unknown mode is a 400 and leaves the current mode in place.
    for invalid in ["strict", "", "on"] {
        let response = set_mode_from(&client, &base, None, invalid).await;
        assert_eq!(
            response.status(),
            reqwest::StatusCode::BAD_REQUEST,
            "{invalid}"
        );
        let body: Value = response.json().await.unwrap();
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("unsupported privacy mode"),
            "{body}"
        );
        assert_eq!(privacy_mode(&client, &base).await["mode"], "block");
    }
}

#[tokio::test]
async fn cross_site_pages_cannot_fire_requests_at_the_loopback_server() {
    let base = spawn(state_with(ServerConfiguration::default())).await;
    let client = reqwest::Client::new();

    for origin in ["https://evil.example", "http://evil.example:7377", "null"] {
        let response = set_mode_from(&client, &base, Some(origin), "redact").await;
        assert_eq!(
            response.status(),
            reqwest::StatusCode::FORBIDDEN,
            "{origin}"
        );
        let body: Value = response.json().await.unwrap();
        assert_eq!(
            body["error"]["message"],
            "request Origin is not allowed for this listener"
        );
        // The side effect did not happen.
        assert_eq!(privacy_mode(&client, &base).await["mode"], "off");

        // Reads and preflights are refused the same way.
        let read = client
            .get(format!("{base}/v1/models"))
            .header(reqwest::header::ORIGIN, origin)
            .send()
            .await
            .unwrap();
        assert_eq!(read.status(), reqwest::StatusCode::FORBIDDEN, "{origin}");
        let preflight = client
            .request(reqwest::Method::OPTIONS, format!("{base}/privacy/mode"))
            .header(reqwest::header::ORIGIN, origin)
            .header("access-control-request-method", "POST")
            .send()
            .await
            .unwrap();
        assert_eq!(
            preflight.status(),
            reqwest::StatusCode::FORBIDDEN,
            "{origin}"
        );
    }
}

#[tokio::test]
async fn local_clients_and_the_desktop_webview_keep_working() {
    let base = spawn(state_with(ServerConfiguration::default())).await;
    let client = reqwest::Client::new();

    // No Origin: curl, the CLI, SDKs, the mobile app's HTTP client.
    let response = set_mode_from(&client, &base, None, "redact").await;
    assert!(response.status().is_success());

    // The desktop webview's origins on each platform, a local dev server,
    // and the listener's own origin.
    for origin in [
        "tauri://localhost",
        "http://tauri.localhost",
        "https://tauri.localhost",
        "http://localhost:5180",
        "http://127.0.0.1:5180",
        base.as_str(),
    ] {
        let response = set_mode_from(&client, &base, Some(origin), "block").await;
        assert!(response.status().is_success(), "{origin}");
    }
    assert_eq!(privacy_mode(&client, &base).await["mode"], "block");
}

#[tokio::test]
async fn configured_cors_origins_pass_the_origin_guard() {
    let config = ServerConfiguration {
        allowed_origins: vec!["https://app.example.com".to_string()],
        ..Default::default()
    };
    let base = spawn(state_with(config)).await;
    let client = reqwest::Client::new();

    let allowed = set_mode_from(&client, &base, Some("https://app.example.com"), "redact").await;
    assert!(allowed.status().is_success());
    assert_eq!(
        allowed
            .headers()
            .get(reqwest::header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|value| value.to_str().ok()),
        Some("https://app.example.com")
    );

    let other = set_mode_from(&client, &base, Some("https://other.example.com"), "off").await;
    assert_eq!(other.status(), reqwest::StatusCode::FORBIDDEN);
    assert_eq!(privacy_mode(&client, &base).await["mode"], "redact");
}

#[tokio::test]
async fn mobile_listener_accepts_its_own_origin_and_refuses_other_sites() {
    let state = state_with(ServerConfiguration::default()).with_mobile_companion(Arc::new(
        milim_server::companion::MobileCompanionBridge::default(),
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        milim_server::serve_mobile_companion_listener(state, listener)
            .await
            .unwrap();
    });
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();
    let probe = |origin: Option<&str>| {
        let mut request = client.get(format!("{base}/mobile"));
        if let Some(origin) = origin {
            request = request.header(reqwest::header::ORIGIN, origin);
        }
        request.send()
    };

    let baseline = probe(None).await.unwrap().status();
    assert_ne!(baseline, reqwest::StatusCode::FORBIDDEN);
    // React Native's WebSocket names the endpoint it dialled as its Origin.
    assert_eq!(probe(Some(&base)).await.unwrap().status(), baseline);
    assert_eq!(
        probe(Some("https://evil.example")).await.unwrap().status(),
        reqwest::StatusCode::FORBIDDEN
    );
}
