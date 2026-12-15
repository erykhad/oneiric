//! The MCP server: streamable HTTP at `http://127.0.0.1:<port>/mcp`.
//!
//! Stateless (no MCP sessions) with plain JSON responses, so any HTTP client
//! can call it with one POST per JSON-RPC request, and an agent's connection
//! survives the app restarting.

use std::io::Cursor;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::extract::Request as HttpRequest;
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, ServerHandler, tool, tool_handler, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::{Options, Reply, Request};

/// How long a tool waits for the window (a minimised window draws no frames).
const WINDOW_TIMEOUT: Duration = Duration::from_secs(10);

/// Bind `127.0.0.1:<port>` now (so a busy port is reported to the caller)
/// and serve on a thread of its own.
pub(super) fn spawn(
    options: Options,
    requests: mpsc::UnboundedSender<Request>,
) -> std::io::Result<SocketAddr> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", options.port))?;
    listener.set_nonblocking(true)?;
    let addr = listener.local_addr()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let app = router(Tools::new(requests, options.shots_dir));
    std::thread::Builder::new()
        .name("oneiric-automation".into())
        .spawn(move || {
            runtime.block_on(async move {
                match tokio::net::TcpListener::from_std(listener) {
                    Ok(listener) => {
                        if let Err(err) = axum::serve(listener, app).await {
                            eprintln!("automation server stopped: {err}");
                        }
                    }
                    Err(err) => eprintln!("automation server could not listen: {err}"),
                }
            });
        })?;
    Ok(addr)
}

fn router(tools: Tools) -> Router {
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        // Also refuse every Origin inside rmcp; the middleware below already does.
        .enforce_origin_validation();
    let service = StreamableHttpService::new(
        move || Ok(tools.clone()),
        Arc::new(NeverSessionManager::default()),
        config,
    );
    Router::new()
        .nest_service("/mcp", service)
        .layer(middleware::from_fn(local_only))
}

/// The same rule as `oneiricd`: no browser `Origin`, loopback `Host` only.
async fn local_only(request: HttpRequest, next: Next) -> Response {
    match oneiric_loopback::check_local_request(request.headers()) {
        Ok(()) => next.run(request).await,
        Err(reason) => (StatusCode::FORBIDDEN, reason).into_response(),
    }
}

#[derive(Clone)]
struct Tools {
    requests: mpsc::UnboundedSender<Request>,
    shots_dir: PathBuf,
}

#[derive(Debug, Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct ScreenshotParams {
    /// File name without extension: letters, digits, `-` and `_`. Defaults
    /// to `live-<unix millis>`.
    name: Option<String>,
}

#[derive(Debug, Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct ClickParams {
    /// An element selector from `list_elements`, e.g. `new-thread-button`.
    selector: String,
}

#[derive(Debug, Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct TypeTextParams {
    /// Text to type into the focused element, one keystroke per character.
    text: String,
}

#[derive(Debug, Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct PressKeysParams {
    /// Space-separated keystrokes in GPUI notation, e.g. `enter` or `ctrl-a backspace`.
    keys: String,
}

#[tool_router]
impl Tools {
    fn new(requests: mpsc::UnboundedSender<Request>, shots_dir: PathBuf) -> Self {
        Self {
            requests,
            shots_dir,
        }
    }

    #[tool(
        description = "Capture the oneiric desktop window as rendered (not the screen). Saves a PNG under .dev/shots/ and returns its path, size and the image."
    )]
    async fn screenshot(
        &self,
        Parameters(params): Parameters<ScreenshotParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let name = match screenshot_name(params.name.as_deref()) {
            Ok(name) => name,
            Err(message) => return Ok(CallToolResult::error(vec![ContentBlock::text(message)])),
        };
        let image = match self.ask(Request::Screenshot).await {
            Ok(image) => image,
            Err(message) => return Ok(CallToolResult::error(vec![ContentBlock::text(message)])),
        };
        let path = self.shots_dir.join(format!("{name}.png"));
        match save_png(&image, &path) {
            Ok(png) => {
                let summary = json!({
                    "path": path.display().to_string(),
                    "width": image.width(),
                    "height": image.height(),
                });
                Ok(CallToolResult::success(vec![
                    ContentBlock::text(summary.to_string()),
                    ContentBlock::image(
                        base64::engine::general_purpose::STANDARD.encode(png),
                        "image/png",
                    ),
                ]))
            }
            Err(err) => Ok(CallToolResult::error(vec![ContentBlock::text(format!(
                "could not save {}: {err}",
                path.display()
            ))])),
        }
    }

    #[tool(
        description = "List the elements of the last frame that can be acted on: selector, role, label and bounds in logical window pixels."
    )]
    async fn list_elements(&self) -> Result<CallToolResult, ErrorData> {
        Ok(json_result(self.ask(Request::Elements).await))
    }

    #[tool(
        description = "Click the centre of an element by selector, through the window's real mouse input (move, down, up)."
    )]
    async fn click(
        &self,
        Parameters(ClickParams { selector }): Parameters<ClickParams>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(json_result(
            self.ask(|reply| Request::Click { selector, reply }).await,
        ))
    }

    #[tool(
        description = "Type text into whatever has keyboard focus (click an input first), through the window's real key input."
    )]
    async fn type_text(
        &self,
        Parameters(TypeTextParams { text }): Parameters<TypeTextParams>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(json_result(
            self.ask(|reply| Request::TypeText { text, reply }).await,
        ))
    }

    #[tool(
        description = "Press keystrokes, e.g. `enter`, `escape`, `ctrl-a backspace`, through the window's real key input, so key bindings apply."
    )]
    async fn press_keys(
        &self,
        Parameters(PressKeysParams { keys }): Parameters<PressKeysParams>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(json_result(
            self.ask(|reply| Request::PressKeys { keys, reply }).await,
        ))
    }

    #[tool(
        description = "The thread list's view-model as JSON: connection, status line, last command notice, threads and composer text."
    )]
    async fn state(&self) -> Result<CallToolResult, ErrorData> {
        Ok(json_result(self.ask(Request::State).await))
    }
}

#[tool_handler(
    name = "oneiric-desktop",
    instructions = "Drives the running oneiric desktop app (dev builds only). Use list_elements to find selectors, click/type_text/press_keys to act, then state or screenshot to check the result."
)]
impl ServerHandler for Tools {}

impl Tools {
    /// Send a request to the GPUI main thread and wait for its answer.
    async fn ask<T>(&self, request: impl FnOnce(Reply<T>) -> Request) -> Result<T, String> {
        let (reply, answer) = oneshot::channel();
        self.requests
            .send(request(reply))
            .map_err(|_| "the desktop window has closed".to_owned())?;
        match tokio::time::timeout(WINDOW_TIMEOUT, answer).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err("the desktop window has closed".into()),
            Err(_) => Err("the window did not answer in time (is it minimised?)".into()),
        }
    }
}

fn json_result(result: Result<Value, String>) -> CallToolResult {
    match result {
        Ok(value) => CallToolResult::success(vec![ContentBlock::text(value.to_string())]),
        Err(message) => CallToolResult::error(vec![ContentBlock::text(message)]),
    }
}

/// A safe file stem for a screenshot: no paths, no surprises.
fn screenshot_name(requested: Option<&str>) -> Result<String, String> {
    match requested {
        None => {
            let millis = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_millis());
            Ok(format!("live-{millis}"))
        }
        Some(name)
            if !name.is_empty()
                && name.len() <= 64
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') =>
        {
            Ok(name.to_owned())
        }
        Some(name) => Err(format!(
            "invalid screenshot name {name:?}: use 1-64 letters, digits, '-' or '_'"
        )),
    }
}

/// Encode as PNG, write it to `path` and return the bytes.
fn save_png(image: &image::RgbaImage, path: &Path) -> std::io::Result<Vec<u8>> {
    let mut png = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(std::io::Error::other)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, &png)?;
    Ok(png)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A server whose "window" answers state and elements requests with
    /// fixed JSON, so the HTTP and MCP layers are tested without GPUI.
    async fn serve_fake() -> SocketAddr {
        let (requests, mut receiver) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(request) = receiver.recv().await {
                match request {
                    Request::State(reply) => {
                        let _ = reply.send(Ok(json!({ "status_line": "0 threads" })));
                    }
                    Request::Click { selector, reply } => {
                        let _ = reply.send(Err(format!("no element {selector:?}")));
                    }
                    _ => {}
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = router(Tools::new(requests, PathBuf::from(".")));
        tokio::spawn(async move { axum::serve(listener, app).await });
        addr
    }

    /// POST a JSON-RPC body with raw HTTP/1.1; returns (status, body).
    async fn post(addr: SocketAddr, extra_headers: &str, body: &Value) -> (u16, String) {
        let body = body.to_string();
        let request = format!(
            "POST /mcp HTTP/1.1\r\nHost: {addr}\r\n{extra_headers}\
             Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        let status = response[9..12].parse().unwrap();
        let body = response
            .split_once("\r\n\r\n")
            .map(|(_, body)| body.to_owned())
            .unwrap_or_default();
        (status, body)
    }

    fn call(id: u64, method: &str, params: Value) -> Value {
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
    }

    fn initialize() -> Value {
        call(
            1,
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "test", "version": "0" },
            }),
        )
    }

    #[tokio::test]
    async fn browser_origins_and_foreign_hosts_are_refused() {
        let addr = serve_fake().await;
        let (status, _) = post(addr, "Origin: http://127.0.0.1\r\n", &initialize()).await;
        assert_eq!(status, 403);
        let request = format!(
            "POST /mcp HTTP/1.1\r\nHost: evil.example:{}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
            addr.port()
        );
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 403"), "{response}");
    }

    #[tokio::test]
    async fn lists_the_tools_and_answers_calls_statelessly() {
        let addr = serve_fake().await;
        let (status, body) = post(addr, "", &initialize()).await;
        assert_eq!(status, 200, "{body}");
        assert!(body.contains("oneiric-desktop"), "{body}");

        // No session: each POST stands alone.
        let (status, body) = post(addr, "", &call(2, "tools/list", json!({}))).await;
        assert_eq!(status, 200, "{body}");
        let list: Value = serde_json::from_str(&body).unwrap();
        let mut names: Vec<&str> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "click",
                "list_elements",
                "press_keys",
                "screenshot",
                "state",
                "type_text"
            ]
        );

        let (_, body) = post(
            addr,
            "",
            &call(3, "tools/call", json!({ "name": "state", "arguments": {} })),
        )
        .await;
        let result: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(result["result"]["isError"], json!(false), "{body}");
        assert_eq!(
            result["result"]["content"][0]["text"],
            json!(r#"{"status_line":"0 threads"}"#)
        );

        let (_, body) = post(
            addr,
            "",
            &call(
                4,
                "tools/call",
                json!({ "name": "click", "arguments": { "selector": "nope" } }),
            ),
        )
        .await;
        let result: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(result["result"]["isError"], json!(true), "{body}");
    }

    #[test]
    fn screenshot_names_cannot_escape_the_shots_directory() {
        assert_eq!(screenshot_name(Some("empty-state")).unwrap(), "empty-state");
        assert!(screenshot_name(None).unwrap().starts_with("live-"));
        for bad in ["", "../x", "a/b", "a.png", "C:x", &"x".repeat(65)] {
            assert!(screenshot_name(Some(bad)).is_err(), "{bad:?}");
        }
    }
}
