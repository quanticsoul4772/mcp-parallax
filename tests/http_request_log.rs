//! The HTTP transport's per-request log line. In its own test binary because
//! `tracing` caches each callsite's interest process-wide: a test running in
//! parallel could hit the line first and leave it uncaptured here.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use mcp_parallax::client::AnthropicClient;
use mcp_parallax::config::HttpToken;
use mcp_parallax::server::Parallax;
use mcp_parallax::storage::SqliteStorage;
use mcp_parallax::traits::clock::SystemClock;
use std::sync::{Arc, Mutex};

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

fn post(url: &str, token: Option<&str>, body: &serde_json::Value) -> reqwest::RequestBuilder {
    let mut request = reqwest::Client::new()
        .post(url)
        .header("accept", "application/json, text/event-stream")
        .header("content-type", "application/json")
        .json(body);
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    request
}

fn initialize() -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "http-request-log-test", "version": "0" }
        }
    })
}

/// Each request logs one line with its status and whether an Authorization
/// header came, and never the token.
#[tokio::test]
async fn each_request_logs_one_line_without_the_token() {
    let buffer = Arc::new(Mutex::new(Vec::<u8>::new()));
    let sink = buffer.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || LogSink(sink.clone()))
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let url = start().await;
    post(&url, None, &initialize()).send().await.unwrap();
    post(&url, Some(TOKEN), &initialize()).send().await.unwrap();
    reqwest::Client::new()
        .post(&url)
        .header("accept", "application/json, text/event-stream")
        .header("content-type", "application/json")
        .header("x-api-key", TOKEN)
        .json(&initialize())
        .send()
        .await
        .unwrap();
    let log = String::from_utf8(buffer.lock().unwrap().clone()).unwrap();
    let lines: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("http request"))
        .collect();
    assert_eq!(lines.len(), 3, "{log}");
    for (line, expected) in lines.iter().zip([
        ["status=401", "has_auth=false", "has_api_key=false"],
        ["status=200", "has_auth=true", "has_api_key=false"],
        ["status=200", "has_auth=false", "has_api_key=true"],
    ]) {
        for field in expected {
            assert!(line.contains(field), "`{field}` missing from: {line}");
        }
    }
    assert!(!log.contains(TOKEN), "the token was logged: {log}");
}

struct LogSink(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogSink {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
