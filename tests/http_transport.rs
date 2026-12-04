//! The Streamable HTTP transport (docs/decisions/http-transport.md): the
//! bearer check, the Host check and the six-tool catalog, served on an
//! ephemeral loopback port with the model endpoint pointed nowhere.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use mcp_parallax::client::AnthropicClient;
use mcp_parallax::config::HttpToken;
use mcp_parallax::server::{Parallax, HTTP_TOOLS};
use mcp_parallax::storage::SqliteStorage;
use mcp_parallax::traits::clock::SystemClock;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// Serve the full server over HTTP on 127.0.0.1:<ephemeral>; return its /mcp URL.
async fn start() -> String {
    let config = common::test_config(2_000);
    let storage = Arc::new(SqliteStorage::connect(":memory:").await.unwrap());
    let client = Arc::new(AnthropicClient::with_base_url(
        &config,
        "http://127.0.0.1:1",
    ));
    let server = Parallax::new(client, storage, Arc::new(SystemClock), &config, false).unwrap();
    let router = mcp_parallax::http::router(server, HttpToken::new(TOKEN.into()), &[]);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{addr}/mcp")
}

fn post(
    url: &str,
    token: Option<&str>,
    session: Option<&str>,
    body: &serde_json::Value,
) -> reqwest::RequestBuilder {
    let mut request = reqwest::Client::new()
        .post(url)
        .header("accept", "application/json, text/event-stream")
        .header("content-type", "application/json")
        .json(body);
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    if let Some(session) = session {
        request = request.header("mcp-session-id", session);
    }
    request
}

fn initialize() -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "http-transport-test", "version": "0" }
        }
    })
}

#[tokio::test]
async fn a_missing_token_gets_401_without_an_oauth_hint() {
    let url = start().await;
    let response = post(&url, None, None, &initialize()).send().await.unwrap();
    assert_eq!(response.status(), 401);
    let hint = response.headers().get("www-authenticate");
    assert!(
        hint.is_none_or(|h| !h.to_str().unwrap_or("").contains("resource_metadata")),
        "a 401 must not start an OAuth sign-in: {hint:?}"
    );
}

/// Review finding 7: the auth scheme name is case-insensitive (RFC 9110);
/// the token itself is still compared exactly.
#[tokio::test]
async fn a_lowercase_bearer_scheme_is_accepted() {
    let url = start().await;
    let response = reqwest::Client::new()
        .post(&url)
        .header("accept", "application/json, text/event-stream")
        .header("content-type", "application/json")
        .header("authorization", format!("bearer {TOKEN}"))
        .json(&initialize())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
}

/// claude.ai sends standard header names on every request; the token is
/// also accepted as `x-api-key: <token>`, and a wrong one is refused.
#[tokio::test]
async fn an_x_api_key_header_is_accepted() {
    let url = start().await;
    let send = |key: String| {
        reqwest::Client::new()
            .post(&url)
            .header("accept", "application/json, text/event-stream")
            .header("content-type", "application/json")
            .header("x-api-key", key)
            .json(&initialize())
            .send()
    };
    assert_eq!(send(TOKEN.to_string()).await.unwrap().status(), 200);
    assert_eq!(send("f".repeat(64)).await.unwrap().status(), 401);
}

/// A Bearer token, when present, is the one checked: a wrong Bearer fails
/// even beside the right x-api-key.
#[tokio::test]
async fn a_bearer_token_takes_precedence_over_x_api_key() {
    let url = start().await;
    let wrong = "f".repeat(64);
    let response = post(&url, Some(&wrong), None, &initialize())
        .header("x-api-key", TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 401);
}

/// Review finding 8: an HTTP session's instructions name only tools it has.
#[tokio::test]
async fn http_instructions_name_no_tool_the_session_lacks() {
    let url = start().await;
    let body = post(&url, Some(TOKEN), None, &initialize())
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let data = body
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(str::trim)
        .find(|line| line.contains("serverInfo"))
        .map_or(body.as_str(), |line| line);
    let reply: serde_json::Value = serde_json::from_str(data).expect("initialize JSON");
    let instructions = reply["result"]["instructions"].as_str().unwrap_or_default();
    assert!(
        instructions.contains("verify"),
        "instructions: {instructions}"
    );
    for absent in ["checkpoint", "recall", "research", "grounded_verify"] {
        assert!(
            !instructions.contains(absent),
            "HTTP instructions mention `{absent}`: {instructions}"
        );
    }
}

#[tokio::test]
async fn a_wrong_token_gets_401() {
    let url = start().await;
    let wrong = "f".repeat(64);
    let response = post(&url, Some(&wrong), None, &initialize())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 401);
}

/// claude.ai's sign-in discovery at Continue: addresses outside /mcp answer
/// 404 without a token, so no sign-in is detected; /mcp keeps its 401.
#[tokio::test]
async fn paths_outside_mcp_get_404_without_a_token() {
    let url = start().await;
    let base = url.trim_end_matches("/mcp");
    for path in [
        "/.well-known/oauth-protected-resource/mcp",
        "/.well-known/oauth-protected-resource",
        "/.well-known/oauth-authorization-server",
    ] {
        let response = reqwest::get(format!("{base}{path}")).await.unwrap();
        assert_eq!(response.status(), 404, "{path}");
    }
    let response = post(&format!("{url}/x"), None, None, &initialize())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 401, "/mcp/x without a token");
}

/// Review finding 4: a tool left out of the HTTP catalog is refused when
/// called, not only missing from the list.
#[tokio::test]
async fn a_tool_outside_the_six_is_refused_over_http() {
    let url = start().await;
    let response = post(&url, Some(TOKEN), None, &initialize())
        .send()
        .await
        .unwrap();
    let session = response
        .headers()
        .get("mcp-session-id")
        .expect("a session id")
        .to_str()
        .unwrap()
        .to_string();
    let initialized =
        serde_json::json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    post(&url, Some(TOKEN), Some(&session), &initialized)
        .send()
        .await
        .unwrap();

    let call = serde_json::json!({
        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
        "params": { "name": "checkpoint_turn", "arguments": {} }
    });
    let body = post(&url, Some(TOKEN), Some(&session), &call)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let data = body
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(str::trim)
        .find(|line| line.contains("\"id\":3"))
        .map_or(body.as_str(), |line| line);
    let reply: serde_json::Value = serde_json::from_str(data).expect("tools/call JSON");
    assert!(
        reply.get("result").is_none(),
        "refused tool returned a result: {reply}"
    );
    let message = reply["error"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("not found"),
        "the refusal should say the tool was not found: {reply}"
    );
}

#[tokio::test]
async fn initialize_succeeds_and_tools_list_is_exactly_the_six_tools() {
    let url = start().await;
    let response = post(&url, Some(TOKEN), None, &initialize())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let session = response
        .headers()
        .get("mcp-session-id")
        .expect("a session id")
        .to_str()
        .unwrap()
        .to_string();
    let body = response.text().await.unwrap();
    assert!(body.contains("serverInfo"), "initialize reply: {body}");

    let initialized =
        serde_json::json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    let ack = post(&url, Some(TOKEN), Some(&session), &initialized)
        .send()
        .await
        .unwrap();
    assert!(ack.status().is_success(), "initialized: {}", ack.status());

    let list = serde_json::json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" });
    let body = post(&url, Some(TOKEN), Some(&session), &list)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let data = body
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(str::trim)
        .find(|line| line.contains("\"tools\""))
        .map_or(body.as_str(), |line| line);
    let reply: serde_json::Value = serde_json::from_str(data).expect("tools/list JSON");
    let mut names: Vec<String> = reply["result"]["tools"]
        .as_array()
        .expect("a tools array")
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    let mut expected: Vec<String> = HTTP_TOOLS.iter().map(ToString::to_string).collect();
    expected.sort();
    assert_eq!(names, expected);
}

#[tokio::test]
async fn a_foreign_host_header_gets_403() {
    let url = start().await;
    let addr = url
        .trim_start_matches("http://")
        .trim_end_matches("/mcp")
        .to_string();
    let body = initialize().to_string();
    let request = format!(
        "POST /mcp HTTP/1.1\r\nHost: evil.example\r\nAuthorization: Bearer {TOKEN}\r\n\
         Accept: application/json, text/event-stream\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = tokio::net::TcpStream::connect(&addr).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    let status_line = reply.lines().next().unwrap_or("");
    assert!(status_line.contains(" 403"), "status line: {status_line}");
}
