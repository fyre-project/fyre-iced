//! Debug-only DevTools/MCP loopback server (`DevToolsServer`) and visual inspection overlays
//! (`FyreDiagnosticsOverlay`, `FyreNodeHighlightOverlay`) (`SPEC.md` §11.3–§11.4).
//!
//! Strictly compiled ONLY under `#[cfg(debug_assertions)]` so Release binaries contain
//! ZERO DevTools listener or overlay symbols (audited via `nm` in `scripts/benchmark.sh`).

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const MAX_DEVTOOLS_HEADER_BYTES: usize = 64 * 1024;
const MAX_DEVTOOLS_BODY_BYTES: usize = 1024 * 1024;

use fyre_bridge::{
    FyreDiagnostic, FyreDiagnosticSeverity, FyreNodeId, FyreRect, JsonValue, write_json_string,
};
use iced::widget::{button, column, container, row, scrollable, text};
use iced::{Background, Border, Color, Element, Length, Padding};

/// Callback invoked by the debug MCP server to serve `fyre.*` JSON-RPC inspection tools.
pub type McpToolDispatcher = Arc<dyn Fn(&str, &str) -> Result<String, String> + Send + Sync>;

/// Debug-only loopback HTTP/JSON-RPC DevTools & MCP server (`127.0.0.1`).
pub struct DevToolsServer {
    host: String,
    port: u16,
    running: Arc<AtomicBool>,
    highlighted_node: Arc<Mutex<Option<FyreNodeId>>>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for DevToolsServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DevToolsServer")
            .field("port", &self.port)
            .field("running", &self.running.load(Ordering::Acquire))
            .finish()
    }
}

impl DevToolsServer {
    /// Starts the debug-only loopback HTTP/MCP JSON-RPC server on `host:port` (`0` = ephemeral).
    pub fn start(
        host: &str,
        port: u16,
        dispatcher: McpToolDispatcher,
    ) -> Result<Self, Box<FyreDiagnostic>> {
        let listener = TcpListener::bind((host, port)).map_err(|err| {
            Box::new(
                FyreDiagnostic::warning(
                    fyre_bridge::diag_codes::DEVTOOLS_ERROR,
                    format!("Failed to bind DevTools/MCP server on {host}:{port}: {err}"),
                )
                .with_hint("Use ephemeral port = 0 to bind an available loopback port"),
            )
        })?;
        let bound_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
        let _ = listener.set_nonblocking(true);

        let running = Arc::new(AtomicBool::new(true));
        let running_clone = Arc::clone(&running);
        let highlighted_node = Arc::new(Mutex::new(None));
        let highlight_clone = Arc::clone(&highlighted_node);

        let host_owned = host.to_owned();
        let handle = thread::Builder::new()
            .name("fyre-iced-devtools".to_owned())
            .spawn(move || {
                while running_clone.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            if !running_clone.load(Ordering::Acquire) {
                                break;
                            }
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                            if let Some(body) = read_http_body(&mut stream) {
                                let resp_json = handle_mcp_request(
                                    body.trim(),
                                    &dispatcher,
                                    &highlight_clone,
                                );
                                let http = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                    resp_json.len(),
                                    resp_json
                                );
                                let _ = stream.write_all(http.as_bytes());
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
                    fyre_bridge::diag_codes::DEVTOOLS_ERROR,
                    format!("Failed to spawn DevTools server thread: {err}"),
                ))
            })?;

        Ok(Self {
            host: host_owned,
            port: bound_port,
            running,
            highlighted_node,
            thread: Some(handle),
        })
    }

    #[must_use]
    pub const fn port(&self) -> u16 {
        self.port
    }

    #[must_use]
    pub fn mcp_url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.port)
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

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Release);
        // Best-effort loopback connect wakes accept immediately without waiting on sleep.
        let _ = TcpStream::connect((self.host.as_str(), self.port));
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

/// Reads an HTTP request up through the full `Content-Length` body (bounded to 1 MiB).
fn read_http_body(stream: &mut TcpStream) -> Option<String> {
    let mut raw = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if raw.len() >= MAX_DEVTOOLS_HEADER_BYTES {
            return None;
        }
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => raw.extend_from_slice(&chunk[..n]),
            Err(_) => return None,
        }
    };

    let headers_str = String::from_utf8_lossy(&raw[..header_end]);
    let content_length = headers_str
        .lines()
        .find_map(|line| {
            let (name, val) = line.split_once(':')?;
            if name.trim().eq_ignore_ascii_case("content-length") {
                val.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
        .unwrap_or(0)
        .min(MAX_DEVTOOLS_BODY_BYTES);

    let target_len = header_end.saturating_add(content_length);
    while raw.len() < target_len {
        let to_read = (target_len - raw.len()).min(chunk.len());
        match stream.read(&mut chunk[..to_read]) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&chunk[..n]),
            Err(_) => break,
        }
    }

    let end = raw.len().min(target_len);
    Some(String::from_utf8_lossy(&raw[header_end..end]).into_owned())
}

impl Drop for DevToolsServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn handle_mcp_request(
    body: &str,
    dispatcher: &McpToolDispatcher,
    highlight: &Arc<Mutex<Option<FyreNodeId>>>,
) -> String {
    let Ok(val) = JsonValue::parse(body) else {
        return "{\"jsonrpc\":\"2.0\",\"result\":{\"tools\":[\"fyre.getManifest\",\"fyre.getTree\",\"fyre.getGeometry\",\"fyre.getDiagnostics\",\"fyre.highlightNode\",\"fyre.invokeCapability\",\"fyre.invokeFunction\"]}}".to_owned();
    };
    let method = val.get("method").and_then(JsonValue::as_str).unwrap_or("");
    let params = val
        .get("params")
        .map(JsonValue::to_json_string)
        .unwrap_or_else(|| "{}".to_owned());

    if method == "fyre.highlightNode" {
        let node_id = val
            .get("params")
            .and_then(|p| p.get("nodeId"))
            .and_then(JsonValue::as_u64)
            .map(FyreNodeId);
        if let Ok(mut g) = highlight.lock() {
            *g = node_id;
        }
        return format!(
            "{{\"jsonrpc\":\"2.0\",\"result\":{{\"highlighted\":{}}}}}",
            node_id.map_or_else(|| "null".to_owned(), |id| id.0.to_string())
        );
    }

    match dispatcher(method, &params) {
        Ok(res_json) => format!("{{\"jsonrpc\":\"2.0\",\"result\":{res_json}}}"),
        Err(err) => {
            let mut out = String::from("{\"jsonrpc\":\"2.0\",\"error\":{\"message\":");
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
