//! Acceptance tests: a reasoning call's question and answer are kept locally,
//! redacted, so that a later review can check them.
//!
//! The contract: table `invocation_texts` (`invocation_id`, `tool`,
//! `created_at` as RFC 3339, `arguments`, `result`) in the server's database,
//! one row per reasoning call, `invocation_id` being the id of its
//! `invocation_records` row. On unless `Config::record_content` is false
//! (`PARALLAX_RECORD_CONTENT=off`). Rows over 30 days old are deleted when the
//! storage is opened.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::significant_drop_tightening
)]

use std::sync::Arc;

use mcp_parallax::client::AnthropicClient;
use mcp_parallax::config::Config;
use mcp_parallax::server::Parallax;
use mcp_parallax::storage::SqliteStorage;
use mcp_parallax::traits::clock::SystemClock;
use rmcp::model::CallToolRequestParams;
use rmcp::ServiceExt;
use serde_json::{json, Value};
use sqlx::{Connection, Row, SqliteConnection};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::*;

/// A made-up key the redactor removes, built from pieces so that no secret
/// scanner reads it as one in the source.
fn secret() -> String {
    ["sk-", "test", "Secret", "Value", "42"].concat()
}

/// One stored row.
struct Kept {
    invocation_id: String,
    tool: String,
    arguments: String,
    result: String,
}

async fn open(db: &str) -> SqliteConnection {
    SqliteConnection::connect(&format!("sqlite:{db}"))
        .await
        .unwrap()
}

async fn kept(db: &str) -> Vec<Kept> {
    let mut conn = open(db).await;
    let rows = sqlx::query("SELECT invocation_id, tool, arguments, result FROM invocation_texts")
        .fetch_all(&mut conn)
        .await
        .unwrap();
    conn.close().await.unwrap();
    rows.iter()
        .map(|row| Kept {
            invocation_id: row.get("invocation_id"),
            tool: row.get("tool"),
            arguments: row.get("arguments"),
            result: row.get("result"),
        })
        .collect()
}

/// One `unstick` call against a server whose database is the file `db`.
async fn unstick(db: &str, config: Config, status: u16, problem: &str) {
    let mock = MockServer::start().await;
    let reply = json!({
        "next_step": "Read the log marker quux.",
        "rationale": "r",
        "expected_signal": "s",
    });
    let response = if status == 200 {
        ResponseTemplate::new(200).set_body_json(end_turn(&reply))
    } else {
        ResponseTemplate::new(status)
    };
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(response)
        .mount(&mock)
        .await;
    let storage = Arc::new(SqliteStorage::connect(db).await.unwrap());
    let anthropic =
        Arc::new(AnthropicClient::with_base_url(&config, &mock.uri()).with_backoff_base_ms(1));
    let server = Parallax::new(anthropic, storage, Arc::new(SystemClock), &config, false).unwrap();
    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    let server_task = tokio::spawn(async move { server.serve(server_io).await });
    let client = ().serve(client_io).await.expect("client init");
    let _running = server_task.await.expect("join").expect("server init");
    let mut params = CallToolRequestParams::new("unstick");
    params.arguments = json!({ "goal": "Get the build to pass.", "blocked": problem })
        .as_object()
        .cloned();
    let called = client.call_tool(params).await;
    assert_eq!(called.is_ok(), status == 200, "{called:?}");
    client.cancel().await.unwrap();
}

fn database() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("p.db").to_str().unwrap().to_string();
    (dir, db)
}

fn problem() -> String {
    format!("The build loops. Marker zorp. api_key={}", secret())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_keeps_its_redacted_question_and_its_answer() {
    let (_dir, db) = database();
    unstick(&db, test_config(5_000), 200, &problem()).await;

    let rows = kept(&db).await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.tool, "unstick");
    assert!(row.arguments.contains("Marker zorp"), "{}", row.arguments);
    assert!(!row.arguments.contains(&secret()), "{}", row.arguments);
    let result: Value = serde_json::from_str(&row.result).expect("result is JSON");
    assert_eq!(result["next_step"], "Read the log marker quux.");

    let mut conn = open(&db).await;
    let record: String = sqlx::query_scalar("SELECT id FROM invocation_records")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    conn.close().await.unwrap();
    assert_eq!(row.invocation_id, record);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_call_keeps_the_question_and_what_went_wrong() {
    let (_dir, db) = database();
    unstick(&db, test_config(5_000), 400, &problem()).await;

    let rows = kept(&db).await;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].arguments.contains("Marker zorp"));
    assert!(
        rows[0].result.contains("provider_rejected"),
        "{}",
        rows[0].result
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_kept_when_it_is_turned_off() {
    let (_dir, db) = database();
    let mut config = test_config(5_000);
    config.record_content = false;
    unstick(&db, config, 200, &problem()).await;

    assert!(kept(&db).await.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rows_older_than_30_days_are_deleted_when_the_storage_opens() {
    let (_dir, db) = database();
    unstick(&db, test_config(5_000), 200, &problem()).await;
    let mut conn = open(&db).await;
    let old = (chrono::Utc::now() - chrono::Duration::days(31)).to_rfc3339();
    let recent = (chrono::Utc::now() - chrono::Duration::days(29)).to_rfc3339();
    for (id, at) in [("old", &old), ("recent", &recent)] {
        sqlx::query(
            "INSERT INTO invocation_texts (invocation_id, tool, created_at, arguments, result) \
             VALUES (?, 'unstick', ?, '{}', '{}')",
        )
        .bind(id)
        .bind(at)
        .execute(&mut conn)
        .await
        .unwrap();
    }
    conn.close().await.unwrap();

    drop(SqliteStorage::connect(&db).await.unwrap());

    let ids: Vec<String> = kept(&db)
        .await
        .into_iter()
        .map(|row| row.invocation_id)
        .collect();
    assert_eq!(ids.len(), 2, "{ids:?}");
    assert!(ids.contains(&"recent".to_string()), "{ids:?}");
    assert!(!ids.contains(&"old".to_string()), "{ids:?}");
}
