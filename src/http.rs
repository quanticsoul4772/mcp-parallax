//! The Streamable HTTP transport (`PARALLAX_TRANSPORT=http`;
//! docs/decisions/http-transport.md): rmcp's `StreamableHttpService` at
//! `/mcp`, behind a bearer-token check, with rmcp's Host check kept.

use crate::config::{HttpSettings, HttpToken};
use crate::server::Parallax;
use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::{StreamableHttpServerConfig, StreamableHttpService};
use std::sync::Arc;

/// rmcp's default allowed hosts. `with_allowed_hosts` replaces that list, so
/// these are passed again beside the configured ones (D5).
const LOOPBACK_HOSTS: [&str; 3] = ["localhost", "127.0.0.1", "::1"];

/// The `/mcp` router: the bearer check (D2) in front of rmcp's service, which
/// builds one [`Parallax::for_http_session`] per MCP session (D6, D7).
pub fn router(server: Parallax, token: HttpToken, allowed_hosts: &[String]) -> axum::Router {
    let hosts: Vec<String> = LOOPBACK_HOSTS
        .iter()
        .map(|host| (*host).to_string())
        .chain(allowed_hosts.iter().cloned())
        .collect();
    let config = StreamableHttpServerConfig::default().with_allowed_hosts(hosts);
    let service = StreamableHttpService::new(
        move || Ok(server.for_http_session()),
        Arc::new(LocalSessionManager::default()),
        config,
    );
    axum::Router::new()
        .nest_service("/mcp", service)
        .layer(middleware::from_fn_with_state(
            Arc::new(token),
            require_token,
        ))
}

/// Serve `server` over HTTP on `settings.bind` until Ctrl+C or a listener
/// failure; on Ctrl+C, open requests finish before it returns.
///
/// # Errors
///
/// Returns the bind or serve error, or an error when no token is configured.
pub async fn serve(server: Parallax, settings: &HttpSettings) -> std::io::Result<()> {
    let token = settings.token.clone().ok_or_else(|| {
        std::io::Error::other("PARALLAX_HTTP_TOKEN is required for the http transport")
    })?;
    let listener = tokio::net::TcpListener::bind(settings.bind).await?;
    axum::serve(listener, router(server, token, &settings.allowed_hosts))
        .with_graceful_shutdown(ctrl_c())
        .await
}

/// Resolves on Ctrl+C. If the handler cannot be installed, it says so and never
/// resolves, so the server keeps serving instead of stopping at once.
async fn ctrl_c() {
    if let Err(e) = tokio::signal::ctrl_c().await {
        tracing::error!("cannot listen for Ctrl+C; stop the process to shut down: {e}");
        std::future::pending::<()>().await;
    }
}

async fn require_token(
    State(token): State<Arc<HttpToken>>,
    request: Request,
    next: Next,
) -> Response {
    let presented = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(bearer_token);
    match presented {
        Some(presented) if same_bytes(presented.as_bytes(), token.as_str().as_bytes()) => {
            next.run(request).await
        }
        // No WWW-Authenticate resource_metadata: Claude reads that header as the
        // start of an OAuth sign-in (D2).
        _ => StatusCode::UNAUTHORIZED.into_response(),
    }
}

/// The token after a `Bearer ` scheme, matched in any case (RFC 9110 scheme
/// names are case-insensitive; review finding 7).
fn bearer_token(value: &str) -> Option<&str> {
    let (scheme, token) = value.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then_some(token)
}

/// Equality whose time does not depend on where the bytes first differ.
fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0_u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::same_bytes;

    #[test]
    fn same_bytes_is_equality() {
        assert!(same_bytes(b"abc", b"abc"));
        assert!(!same_bytes(b"abc", b"abd"));
        assert!(!same_bytes(b"abc", b"abcd"));
        assert!(!same_bytes(b"", b"a"));
    }
}
