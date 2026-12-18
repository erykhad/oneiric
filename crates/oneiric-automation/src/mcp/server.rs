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
use tokio::sync::mpsc;

use super::{Options, Pointer, Request, Shot, Ticket, ticket};
use crate::driver;

/// How long a request may wait for the window to take it (requests are
/// handled one at a time). Past that it is abandoned, never performed.
const QUEUE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a request the window has taken may run (typing the longest
/// allowed text in a debug build takes a few seconds).
const RUN_TIMEOUT: Duration = Duration::from_secs(60);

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
    let app = router(Tools::new(
        requests,
        options.shots_dir,
        QUEUE_TIMEOUT,
        RUN_TIMEOUT,
    ));
    std::thread::Builder::new()
        .name("oneiric-automation".into())
        .spawn(move || {
            runtime.block_on(async move {
                match tokio::net::TcpListener::from_std(listener) {
                    Ok(listener) => {
                        if let Err(err) = axum::serve(listener, app).await {
                            tracing::error!("automation server stopped: {err}");
                        }
                    }
                    Err(err) => tracing::error!("automation server could not listen: {err}"),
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
    queue_timeout: Duration,
    run_timeout: Duration,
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
    /// Text to type into the focused element, one keystroke per character
    /// (a newline presses Enter). At most 1000 characters per call.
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
    fn new(
        requests: mpsc::UnboundedSender<Request>,
        shots_dir: PathBuf,
        queue_timeout: Duration,
        run_timeout: Duration,
    ) -> Self {
        Self {
            requests,
            shots_dir,
            queue_timeout,
            run_timeout,
        }
    }

    #[tool(
        description = "Capture the oneiric desktop window as rendered (not the screen). Saves a PNG under .dev/shots/ and returns its path, size in device pixels, scale_factor (device pixels per logical pixel) and the image. Fails at once while the window is minimised."
    )]
    async fn screenshot(
        &self,
        Parameters(params): Parameters<ScreenshotParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let name = match screenshot_name(params.name.as_deref()) {
            Ok(name) => name,
            Err(message) => return Ok(CallToolResult::error(vec![ContentBlock::text(message)])),
        };
        let Shot {
            image,
            scale_factor,
        } = match self.ask(Request::Screenshot).await {
            Ok(shot) => shot,
            Err(message) => return Ok(CallToolResult::error(vec![ContentBlock::text(message)])),
        };
        let path = self.shots_dir.join(format!("{name}.png"));
        match save_png(&image, &path) {
            Ok(png) => {
                let summary = json!({
                    "path": path.display().to_string(),
                    "width": image.width(),
                    "height": image.height(),
                    "scale_factor": scale_factor,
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
        description = "Redraw the window and list the visible elements that can be acted on: selector, role (AccessKit's, in snake_case: button, text_input, list_item, status), label and visible bounds in logical window pixels, plus scale_factor (device pixels per logical pixel). Fails at once while the window is minimised."
    )]
    async fn list_elements(&self) -> Result<CallToolResult, ErrorData> {
        Ok(json_result(self.ask(Request::Elements).await))
    }

    #[tool(
        description = "Redraw the window, then click the centre of the visible part of an element by selector, through the window's real mouse input (move, down, up). Fails at once while the window is minimised."
    )]
    async fn click(
        &self,
        Parameters(ClickParams { selector }): Parameters<ClickParams>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(json_result(
            self.ask(|ticket| Request::Pointer {
                pointer: Pointer::Click,
                selector,
                ticket,
            })
            .await,
        ))
    }

    #[tool(
        description = "Redraw the window, then move the pointer to the centre of the visible part of an element by selector and leave it there, through the window's real mouse input, so hover styles and tooltips show (screenshot after the tooltip delay, about a second). A click hides a tooltip. Fails at once while the window is minimised."
    )]
    async fn hover(
        &self,
        Parameters(ClickParams { selector }): Parameters<ClickParams>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(json_result(
            self.ask(|ticket| Request::Pointer {
                pointer: Pointer::Hover,
                selector,
                ticket,
            })
            .await,
        ))
    }

    #[tool(
        description = "Type text into whatever has keyboard focus (click an input first), one key at a time through the window's real key input; a newline presses Enter. At most 1000 characters per call."
    )]
    async fn type_text(
        &self,
        Parameters(TypeTextParams { text }): Parameters<TypeTextParams>,
    ) -> Result<CallToolResult, ErrorData> {
        // Refuse text that is too long here, at once, before it is queued.
        let gesture = match driver::type_text(&text) {
            Ok(gesture) => gesture,
            Err(message) => return Ok(json_result(Err(message))),
        };
        Ok(json_result(
            self.ask(|ticket| Request::TypeText {
                text,
                gesture,
                ticket,
            })
            .await,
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
            self.ask(|ticket| Request::PressKeys { keys, ticket }).await,
        ))
    }

    #[tool(
        description = "The workspace's view-model as JSON: connection, status line, notice about the last command that did not go through, projects, threads (project_id null for none; each says whether it is archived), selection, whether the sidebar and the right pane are open, whether the sidebar shows the archive in place of the projects (\"archived_open\"), the sidebar's rows top to bottom (\"no_threads_in\" under a project without threads; while the archive is open, only what is archived), the rename in progress (the project or thread and the text in its field, null for none), and composer text. Current even while the window is minimised."
    )]
    async fn state(&self) -> Result<CallToolResult, ErrorData> {
        Ok(json_result(self.ask(Request::State).await))
    }
}

#[tool_handler(
    name = "oneiric-desktop",
    instructions = "Drives the running oneiric desktop app (dev builds only). Use list_elements to find selectors, click/hover/type_text/press_keys to act, then state or screenshot to check the result."
)]
impl ServerHandler for Tools {}

impl Tools {
    /// Send a request to the GPUI main thread and wait for its answer. If the
    /// window does not take the request in time, it is abandoned and will
    /// not be performed later.
    async fn ask<T>(&self, request: impl FnOnce(Ticket<T>) -> Request) -> Result<T, String> {
        let (ticket, waiter) = ticket();
        self.requests
            .send(request(ticket))
            .map_err(|_| "the desktop window has closed".to_owned())?;
        waiter.wait(self.queue_timeout, self.run_timeout).await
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

    /// What the fake window did with each request.
    type Log = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

    /// A server whose "window" takes `busy` to get to each request, then
    /// answers state with fixed JSON and claims actions as the real one does,
    /// so the HTTP and MCP layers are tested without GPUI.
    async fn serve_fake(busy: Duration, queue_timeout: Duration) -> (SocketAddr, Log) {
        let log = Log::default();
        let (requests, mut receiver) = mpsc::unbounded_channel();
        let window_log = log.clone();
        tokio::spawn(async move {
            while let Some(request) = receiver.recv().await {
                tokio::time::sleep(busy).await;
                let mut log = window_log.lock().unwrap();
                match request {
                    Request::State(ticket) if ticket.start() => {
                        ticket.answer(Ok(json!({ "status_line": "0 threads" })));
                    }
                    Request::Pointer {
                        selector, ticket, ..
                    } => {
                        if ticket.start() {
                            log.push(format!("clicked {selector}"));
                            ticket.answer(Err(format!("no element {selector:?}")));
                        } else {
                            log.push(format!("skipped {selector}"));
                        }
                    }
                    Request::TypeText { text, ticket, .. } if ticket.start() => {
                        log.push(format!("typed {text}"));
                        ticket.answer(Ok(json!({ "typed": text })));
                    }
                    _ => {}
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = router(Tools::new(
            requests,
            PathBuf::from("."),
            queue_timeout,
            Duration::from_secs(10),
        ));
        tokio::spawn(async move { axum::serve(listener, app).await });
        (addr, log)
    }

    async fn serve_idle() -> SocketAddr {
        serve_fake(Duration::ZERO, Duration::from_secs(10)).await.0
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
        let addr = serve_idle().await;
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
        let addr = serve_idle().await;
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
                "hover",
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

    fn tool_call(id: u64, name: &str, arguments: Value) -> Value {
        call(
            id,
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )
    }

    #[tokio::test]
    async fn a_request_the_window_did_not_take_in_time_is_never_performed() {
        let (addr, log) = serve_fake(Duration::from_millis(300), Duration::from_millis(50)).await;

        let (_, body) = post(addr, "", &tool_call(1, "click", json!({ "selector": "x" }))).await;

        let result: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(result["result"]["isError"], json!(true), "{body}");
        let message = result["result"]["content"][0]["text"].as_str().unwrap();
        assert!(message.contains("not performed"), "{message}");
        // The window gets to it later and skips it.
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(*log.lock().unwrap(), ["skipped x"]);
    }

    #[tokio::test]
    async fn too_long_text_is_refused_at_once_and_not_queued() {
        // A window that would take 5 s to get to the request.
        let (addr, log) = serve_fake(Duration::from_secs(5), Duration::from_secs(10)).await;
        let text = "x".repeat(driver::MAX_TYPED_CHARS + 1);

        let started = std::time::Instant::now();
        let (_, body) = post(
            addr,
            "",
            &tool_call(1, "type_text", json!({ "text": text })),
        )
        .await;

        assert!(started.elapsed() < Duration::from_secs(2));
        let result: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(result["result"]["isError"], json!(true), "{body}");
        let message = result["result"]["content"][0]["text"].as_str().unwrap();
        assert!(message.contains("at most 1000"), "{message}");
        assert!(log.lock().unwrap().is_empty());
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
