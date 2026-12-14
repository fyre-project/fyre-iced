//! Debug-only hardened DevTools/MCP loopback server (`DevToolsServer`) and visual inspection
//! overlays (`FyreDiagnosticsOverlay`, `FyreNodeHighlightOverlay`) (`SPEC.md` §11.3–§11.4).
//!
//! Strictly compiled ONLY under `#[cfg(debug_assertions)]` so Release binaries contain
//! ZERO DevTools listener, guard, or overlay symbols (audited via `nm` in `scripts/benchmark.sh`).
//!
//! Security guarantees enforced via [`fyre_bridge::devtools_guard::DevToolsSecurityGuard`]:
//! - Loopback-only binding (`127.0.0.1` / `::1`) — rejects `0.0.0.0`, `::`, LAN IPs
//! - 256-bit OS CSPRNG Bearer token with constant-time validation (`401 Unauthorized`)
//! - Strict cross-origin `Origin` & DNS-rebinding `Host` header rejection (`403 Forbidden`)
//! - Zero wildcard CORS headers, `Cache-Control: no-store`
//! - Non-blocking bounded worker dispatch so `stop()` NEVER hangs on slow TCP peers!

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use fyre_bridge::devtools_guard::{DevToolsHttpRejection, DevToolsSecurityGuard};
use fyre_bridge::{
    FyreDiagnostic, FyreDiagnosticSeverity, FyreNodeId, FyreRect, JsonValue, diag_codes,
    write_json_string,
};
use iced::widget::{button, column, container, row, scrollable, text};
use iced::{Background, Border, Color, Element, Length, Padding};

const MAX_DEVTOOLS_HEADER_BYTES: usize = 64 * 1024;
const MAX_DEVTOOLS_BODY_BYTES: usize = 1024 * 1024;
const MAX_DEVTOOLS_WORKERS: usize = 16;
const REQUEST_TOTAL_DEADLINE: Duration = Duration::from_secs(2);
const READ_STEP_TIMEOUT: Duration = Duration::from_millis(150);
const WRITE_STEP_TIMEOUT: Duration = Duration::from_millis(500);

/// Callback invoked by the debug MCP server to serve `fyre.*` JSON-RPC inspection tools.
pub type McpToolDispatcher = Arc<dyn Fn(&str, &str) -> Result<String, String> + Send + Sync>;

/// Debug-only loopback HTTP/JSON-RPC DevTools & MCP server (`127.0.0.1` / `::1`).
pub struct DevToolsServer {
    bind_addr: SocketAddr,
    guard: Arc<DevToolsSecurityGuard>,
    running: Arc<AtomicBool>,
    highlighted_node: Arc<Mutex<Option<FyreNodeId>>>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for DevToolsServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DevToolsServer")
            .field("bind_addr", &self.bind_addr)
            .field("running", &self.running.load(Ordering::Acquire))
            .finish()
    }
}

impl DevToolsServer {
    /// Starts the debug-only loopback HTTP/MCP JSON-RPC server on `host:port` (`0` = ephemeral),
    /// rejecting non-loopback addresses via [`DevToolsSecurityGuard`] and generating a fresh
    /// 256-bit CSPRNG Bearer token.
    pub fn start(
        host: &str,
        port: u16,
        dispatcher: McpToolDispatcher,
    ) -> Result<Self, Box<FyreDiagnostic>> {
        let mut guard = DevToolsSecurityGuard::new(host, port)
            .map_err(|err| Box::new(err.to_diagnostic()))?;

        let listener = TcpListener::bind(guard.bind_addr()).map_err(|err| {
            Box::new(
                FyreDiagnostic::warning(
                    diag_codes::DEVTOOLS_ERROR,
                    format!("Failed to bind DevTools/MCP server on {}: {err}", guard.bind_addr()),
                )
                .with_hint("Use ephemeral port = 0 to bind an available loopback port"),
            )
        })?;
        let bound_addr = listener.local_addr().unwrap_or_else(|_| guard.bind_addr());
        guard.set_bound_port(bound_addr.port());
        let _ = listener.set_nonblocking(true);

        let guard = Arc::new(guard);
        let guard_clone = Arc::clone(&guard);
        let running = Arc::new(AtomicBool::new(true));
        let running_clone = Arc::clone(&running);
        let highlighted_node = Arc::new(Mutex::new(None));
        let highlight_clone = Arc::clone(&highlighted_node);
        let active_workers = Arc::new(AtomicUsize::new(0));

        let handle = thread::Builder::new()
            .name("fyre-iced-devtools".to_owned())
            .spawn(move || {
                while running_clone.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            if !running_clone.load(Ordering::Acquire) {
                                break;
                            }
                            let prev = active_workers.fetch_add(1, Ordering::AcqRel);
                            if prev >= MAX_DEVTOOLS_WORKERS {
                                active_workers.fetch_sub(1, Ordering::AcqRel);
                                let _ = write_http_response(
                                    &mut stream,
                                    503,
                                    "Service Unavailable",
                                    "{\"error\":\"too_many_connections\"}",
                                    None,
                                );
                                continue;
                            }
                            let workers_ref = Arc::clone(&active_workers);
                            let run_ref = Arc::clone(&running_clone);
                            let guard_ref = Arc::clone(&guard_clone);
                            let disp_ref = Arc::clone(&dispatcher);
                            let hl_ref = Arc::clone(&highlight_clone);
                            let spawn_res = thread::Builder::new()
                                .name("fyre-iced-devtools-worker".to_owned())
                                .spawn(move || {
                                    let _guard = WorkerCounterGuard(workers_ref);
                                    handle_connection(
                                        stream, &run_ref, &guard_ref, &disp_ref, &hl_ref,
                                    );
                                });
                            if spawn_res.is_err() {
                                active_workers.fetch_sub(1, Ordering::AcqRel);
                            }
                        }
                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            })
            .map_err(|err| {
                Box::new(FyreDiagnostic::warning(
                    diag_codes::DEVTOOLS_ERROR,
                    format!("Failed to spawn DevTools server thread: {err}"),
                ))
            })?;

        Ok(Self {
            bind_addr: bound_addr,
            guard,
            running,
            highlighted_node,
            thread: Some(handle),
        })
    }

    #[must_use]
    pub const fn port(&self) -> u16 {
        self.bind_addr.port()
    }

    #[must_use]
    pub const fn bind_addr(&self) -> SocketAddr {
        self.bind_addr
    }

    #[must_use]
    pub fn bearer_token(&self) -> &str {
        self.guard.bearer_token()
    }

    #[must_use]
    pub fn mcp_url(&self) -> String {
        if self.bind_addr.is_ipv6() {
            format!("http://[{}]:{}/mcp", self.bind_addr.ip(), self.bind_addr.port())
        } else {
            format!("http://{}:{}/mcp", self.bind_addr.ip(), self.bind_addr.port())
        }
    }

    #[must_use]
    pub fn highlighted_node(&self) -> Option<FyreNodeId> {
        self.highlighted_node.lock().ok().and_then(|g| *g)
    }

    pub fn set_highlighted_node(&self, node_id: Option<FyreNodeId>) {
        if let Ok(mut g) = self.highlighted_node.lock() {
            *g = node_id;
        }
    }

    /// Stops the accept loop promptly without blocking on any slow-loris TCP peers.
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Release);
        let _ = TcpStream::connect_timeout(&self.bind_addr, Duration::from_millis(50));
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for DevToolsServer {
    fn drop(&mut self) {
        self.stop();
    }
}

struct WorkerCounterGuard(Arc<AtomicUsize>);

impl Drop for WorkerCounterGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct ParsedHttpRequest {
    method: String,
    authorization: Option<String>,
    origin: Option<String>,
    host: Option<String>,
    body: String,
}

fn handle_connection(
    mut stream: TcpStream,
    running: &AtomicBool,
    guard: &DevToolsSecurityGuard,
    dispatcher: &McpToolDispatcher,
    highlight: &Arc<Mutex<Option<FyreNodeId>>>,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(READ_STEP_TIMEOUT));
    let _ = stream.set_write_timeout(Some(WRITE_STEP_TIMEOUT));

    let Some(req) = read_http_request(&mut stream, running) else {
        return;
    };

    // Unconditionally reject CORS preflight `OPTIONS` requests (`403 Forbidden`, zero CORS wildcards).
    if req.method.eq_ignore_ascii_case("OPTIONS") {
        let _ = write_http_response(
            &mut stream,
            403,
            "Forbidden",
            "{\"error\":\"cross_origin_forbidden\"}",
            None,
        );
        return;
    }

    if let Err(rejection) = guard.authorize_request(
        req.authorization.as_deref(),
        req.origin.as_deref(),
        req.host.as_deref(),
    ) {
        let extra = match rejection {
            DevToolsHttpRejection::Unauthorized => Some("WWW-Authenticate: Bearer realm=\"fyre-devtools\""),
            DevToolsHttpRejection::ForbiddenCrossOrigin => None,
        };
        let body = match rejection {
            DevToolsHttpRejection::Unauthorized => "{\"error\":\"unauthorized\"}",
            DevToolsHttpRejection::ForbiddenCrossOrigin => "{\"error\":\"forbidden_origin\"}",
        };
        let _ = write_http_response(
            &mut stream,
            rejection.status_code(),
            rejection.reason_phrase(),
            body,
            extra,
        );
        return;
    }

    let resp_json = handle_mcp_request(req.body.trim(), dispatcher, highlight);
    let _ = write_http_response(&mut stream, 200, "OK", &resp_json, None);
}

fn write_http_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    body: &str,
    extra_header: Option<&str>,
) -> std::io::Result<()> {
    let mut http = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(h) = extra_header {
        http.push_str(h);
        http.push_str("\r\n");
    }
    http.push_str("\r\n");
    http.push_str(body);
    stream.write_all(http.as_bytes())
}

/// Reads an HTTP request with bounded header/body caps, total deadline, and `running` checks.
fn read_http_request(stream: &mut TcpStream, running: &AtomicBool) -> Option<ParsedHttpRequest> {
    let deadline = Instant::now() + REQUEST_TOTAL_DEADLINE;
    let mut raw = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];

    let header_end = loop {
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if raw.len() >= MAX_DEVTOOLS_HEADER_BYTES
            || !running.load(Ordering::Acquire)
            || Instant::now() >= deadline
        {
            return None;
        }
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => raw.extend_from_slice(&chunk[..n]),
            Err(ref e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                if !running.load(Ordering::Acquire) || Instant::now() >= deadline {
                    return None;
                }
            }
            Err(_) => return None,
        }
    };

    let headers_str = String::from_utf8_lossy(&raw[..header_end]);
    let mut lines = headers_str.lines();
    let request_line = lines.next().unwrap_or("");
    let method = request_line.split_whitespace().next().unwrap_or("").to_owned();

    let mut authorization = None;
    let mut origin = None;
    let mut host = None;
    let mut content_length = 0usize;

    for line in lines {
        let Some((name, val)) = line.split_once(':') else {
            continue;
        };
        let key = name.trim();
        let v = val.trim();
        if key.eq_ignore_ascii_case("authorization") {
            authorization = Some(v.to_owned());
        } else if key.eq_ignore_ascii_case("origin") {
            origin = Some(v.to_owned());
        } else if key.eq_ignore_ascii_case("host") {
            host = Some(v.to_owned());
        } else if key.eq_ignore_ascii_case("content-length")
            && let Ok(len) = v.parse::<usize>()
        {
            content_length = len.min(MAX_DEVTOOLS_BODY_BYTES);
        }
    }

    let target_len = header_end.saturating_add(content_length);
    while raw.len() < target_len {
        if !running.load(Ordering::Acquire) || Instant::now() >= deadline {
            return None;
        }
        let to_read = (target_len - raw.len()).min(chunk.len());
        match stream.read(&mut chunk[..to_read]) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&chunk[..n]),
            Err(ref e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                if !running.load(Ordering::Acquire) || Instant::now() >= deadline {
                    return None;
                }
            }
            Err(_) => return None,
        }
    }

    let end = raw.len().min(target_len);
    let body = String::from_utf8_lossy(&raw[header_end..end]).into_owned();
    Some(ParsedHttpRequest { method, authorization, origin, host, body })
}

fn handle_mcp_request(
    body: &str,
    dispatcher: &McpToolDispatcher,
    highlight: &Arc<Mutex<Option<FyreNodeId>>>,
) -> String {
    let Ok(val) = JsonValue::parse(body) else {
        return "{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32700,\"message\":\"Parse error\"}}"
            .to_owned();
    };
    let id_json = val
        .get("id")
        .map(JsonValue::to_json_string)
        .unwrap_or_else(|| "null".to_owned());
    let Some(method) = val.get("method").and_then(JsonValue::as_str) else {
        return format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{id_json},\"error\":{{\"code\":-32600,\"message\":\"Invalid Request: missing method\"}}}}"
        );
    };

    if method == "initialize" {
        return format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{id_json},\"result\":{{\"protocolVersion\":\"2024-11-05\",\"serverInfo\":{{\"name\":\"fyre-iced-devtools\",\"version\":\"0.3.0\"}},\"capabilities\":{{\"tools\":{{}}}}}}}}"
        );
    }

    if method == "tools/list" {
        return format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{id_json},\"result\":{{\"tools\":[\
{{\"name\":\"fyre.getManifest\"}},\
{{\"name\":\"fyre.getTree\"}},\
{{\"name\":\"fyre.getGeometry\"}},\
{{\"name\":\"fyre.getDiagnostics\"}},\
{{\"name\":\"fyre.getAccessibilityTree\"}},\
{{\"name\":\"fyre.highlightNode\"}},\
{{\"name\":\"fyre.invokeCapability\"}},\
{{\"name\":\"fyre.invokeFunction\"}}\
]}}}}"
        );
    }

    let (effective_method, effective_params_val) = if method == "tools/call" {
        let tool_name = val
            .get("params")
            .and_then(|p| p.get("name"))
            .and_then(JsonValue::as_str)
            .unwrap_or("");
        let args = val.get("params").and_then(|p| p.get("arguments"));
        (tool_name, args)
    } else {
        (method, val.get("params"))
    };

    if effective_method == "fyre.highlightNode" {
        let node_id = effective_params_val
            .and_then(|p| p.get("nodeId"))
            .and_then(JsonValue::as_u64)
            .map(FyreNodeId);
        if let Ok(mut g) = highlight.lock() {
            *g = node_id;
        }
        return format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{id_json},\"result\":{{\"highlighted\":{}}}}}",
            node_id.map_or_else(|| "null".to_owned(), |id| id.0.to_string())
        );
    }

    let params_str = effective_params_val
        .map(JsonValue::to_json_string)
        .unwrap_or_else(|| "{}".to_owned());

    match dispatcher(effective_method, &params_str) {
        Ok(res_json) => {
            format!("{{\"jsonrpc\":\"2.0\",\"id\":{id_json},\"result\":{res_json}}}")
        }
        Err(err) => {
            let mut out = format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{id_json},\"error\":{{\"code\":-32602,\"message\":"
            );
            write_json_string(&mut out, &err);
            out.push_str("}}");
            out
        }
    }
}

/// Debug-only Iced diagnostics pill & expandable log drawer (`FyreDiagnosticsOverlay`).
pub struct FyreDiagnosticsOverlay;

impl FyreDiagnosticsOverlay {
    pub fn view<'a, Message: Clone + 'a>(
        diagnostics: &[FyreDiagnostic],
        expanded: bool,
        on_toggle: Message,
    ) -> Element<'a, Message> {
        let err_count = diagnostics
            .iter()
            .filter(|d| d.severity == FyreDiagnosticSeverity::Error)
            .count();
        let warn_count = diagnostics
            .iter()
            .filter(|d| d.severity == FyreDiagnosticSeverity::Warning)
            .count();
        let pill_label = format!("Fyre Diag: {err_count}E / {warn_count}W ({})", diagnostics.len());
        let pill = button(text(pill_label).size(12).color(Color::WHITE))
            .padding(Padding::from([4, 10]))
            .on_press(on_toggle);

        let panel: Element<'a, Message> = if !expanded {
            container(pill)
                .padding(6)
                .style(|_| container::Style {
                    background: Some(Background::Color(Color::from_rgba8(15, 23, 42, 0.92))),
                    border: Border {
                        color: Color::from_rgb8(249, 115, 22),
                        width: 1.0,
                        radius: 8.0.into(),
                    },
                    ..Default::default()
                })
                .into()
        } else {
            let mut rows = column![pill].spacing(6);
            for d in diagnostics.iter().rev().take(32) {
                let tint = match d.severity {
                    FyreDiagnosticSeverity::Error => Color::from_rgb8(248, 113, 113),
                    FyreDiagnosticSeverity::Warning => Color::from_rgb8(251, 191, 36),
                    FyreDiagnosticSeverity::Info => Color::from_rgb8(56, 189, 248),
                };
                rows = rows.push(
                    row![
                        text(format!("[{}]", d.code)).size(11).color(tint),
                        text(d.message.clone())
                            .size(11)
                            .color(Color::from_rgb8(226, 232, 240)),
                    ]
                    .spacing(6),
                );
            }

            container(scrollable(rows).height(Length::Fixed(200.0)))
                .width(Length::Fixed(460.0))
                .padding(10)
                .style(|_| container::Style {
                    background: Some(Background::Color(Color::from_rgba8(15, 23, 42, 0.96))),
                    border: Border {
                        color: Color::from_rgb8(249, 115, 22),
                        width: 1.5,
                        radius: 10.0.into(),
                    },
                    ..Default::default()
                })
                .into()
        };

        container(panel)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_right(Length::Fill)
            .align_bottom(Length::Fill)
            .padding(12)
            .into()
    }
}

/// Debug-only node bounding-box highlight badge (`FyreNodeHighlightOverlay`).
pub struct FyreNodeHighlightOverlay;

impl FyreNodeHighlightOverlay {
    pub fn view<'a, Message: 'a>(
        node_id: FyreNodeId,
        tag_name: &'a str,
        rect: FyreRect,
    ) -> Element<'a, Message> {
        let badge = text(format!(
            "<{tag_name} #{}> {:.0}×{:.0} @ ({:.0}, {:.0})",
            node_id.0, rect.width, rect.height, rect.x, rect.y
        ))
        .size(11)
        .color(Color::WHITE);

        container(badge)
            .padding(Padding::from([3, 8]))
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba8(249, 115, 22, 0.88))),
                border: Border {
                    color: Color::from_rgb8(255, 237, 213),
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            })
            .into()
    }
}
