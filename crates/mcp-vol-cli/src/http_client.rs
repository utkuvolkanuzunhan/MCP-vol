use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use mcp_vol::Catalog;
use serde_json::{json, Value};

use crate::pagination::collect_tools_list_pages;

/// Request headers the client manages itself; `--header` may not override them.
const RESERVED_HEADERS: &[&str] = &[
    "accept",
    "connection",
    "content-length",
    "content-type",
    "host",
    "mcp-session-id",
    "transfer-encoding",
];

/// Per-process options for `--http`, set once from the CLI's global flags.
#[derive(Debug, Default, Clone)]
pub struct HttpOptions {
    /// Extra request headers (`--header`, `--bearer-token-env`), already validated.
    pub headers: Vec<(String, String)>,
    /// Extra PEM CA bundle trusted for `https://` (`--ca-cert`), on top of the Mozilla roots.
    #[cfg_attr(not(feature = "https"), allow(dead_code))]
    pub ca_cert: Option<PathBuf>,
}

static HTTP_OPTIONS: OnceLock<HttpOptions> = OnceLock::new();

/// Installs the process-wide `--http` options. Later calls are ignored.
pub fn set_http_options(options: HttpOptions) {
    let _ = HTTP_OPTIONS.set(options);
}

fn http_options() -> &'static HttpOptions {
    HTTP_OPTIONS.get_or_init(HttpOptions::default)
}

/// Parses and validates one `--header "Name: value"` argument.
pub fn parse_header(raw: &str) -> Result<(String, String), String> {
    // Never echo `raw`: a mistyped `--header` is often a pasted secret.
    let (name, value) = raw
        .split_once(':')
        .ok_or_else(|| "invalid --header argument: expected `Name: value`".to_string())?;
    let name = name.trim();
    let value = value.trim();
    let valid_name = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
    if !valid_name {
        return Err(
            "invalid --header name: use RFC 9110 token characters (letters, digits, `-`)"
                .to_string(),
        );
    }
    if value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
        return Err(format!(
            "invalid --header '{name}': value must not contain CR, LF, or NUL"
        ));
    }
    if RESERVED_HEADERS.contains(&name.to_ascii_lowercase().as_str()) {
        return Err(format!(
            "--header '{name}' is managed by mcp-vol and cannot be overridden"
        ));
    }
    Ok((name.to_string(), value.to_string()))
}

/// Builds the `Authorization: Bearer <token>` header from the named environment variable.
pub fn bearer_header_from_env(var: &str) -> Result<(String, String), String> {
    let token = std::env::var(var)
        .map_err(|_| format!("--bearer-token-env: environment variable `{var}` is not set"))?;
    let token = token.trim();
    if token.is_empty() {
        return Err(format!(
            "--bearer-token-env: environment variable `{var}` is empty"
        ));
    }
    parse_header(&format!("Authorization: Bearer {token}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scheme {
    Http,
    Https,
}

#[derive(Debug)]
struct Endpoint<'a> {
    scheme: Scheme,
    host: &'a str,
    port: u16,
    path: &'a str,
}

/// The URL as it may appear in an error message: user-info (`user:pw@`), the query string
/// (`?token=...`) and the fragment are replaced by `***`, so a secret passed in the URL never
/// reaches stderr or a CI log.
fn url_for_message(url: &str) -> String {
    let (scheme, rest) = match url.find("://") {
        Some(idx) => (&url[..idx + 3], &url[idx + 3..]),
        None => ("", url),
    };
    let cut = rest.find(['?', '#']);
    let (before, hidden_tail) = match cut {
        Some(idx) => (&rest[..idx], true),
        None => (rest, false),
    };
    let (authority, path) = match before.find('/') {
        Some(idx) => (&before[..idx], &before[idx..]),
        None => (before, ""),
    };
    let authority = match authority.rsplit_once('@') {
        Some((_, host)) => format!("***@{host}"),
        None => authority.to_string(),
    };
    let mut out = format!("{scheme}{authority}{path}");
    if hidden_tail {
        out.push_str("?***");
    }
    out
}

fn parse_url(url: &str) -> Result<Endpoint<'_>, String> {
    let (scheme, rest) = if let Some(rest) = url.strip_prefix("http://") {
        (Scheme::Http, rest)
    } else if let Some(rest) = url.strip_prefix("https://") {
        (Scheme::Https, rest)
    } else {
        return Err(format!(
            "invalid `--http` URL '{}': expected `http(s)://<host>[:<port>]/<path>`",
            url_for_message(url)
        ));
    };
    // Drop any `#fragment`: it is client-side only and must not be sent.
    let rest = rest.split('#').next().unwrap_or(rest);
    // `http://host?x=1` has an empty path: `path` is then `?x=1`, sent as `/?x=1`.
    let (authority, path) = match rest.find(['/', '?']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if authority.contains('@') {
        return Err(format!(
            "credentials in `--http` URL '{}' are not supported; use `--header` or `--bearer-token-env`",
            url_for_message(url)
        ));
    }
    let default_port = if scheme == Scheme::Https { 443 } else { 80 };
    let (host, port) = match authority.rsplit_once(':') {
        // `[::1]` without a port has its last colon inside the brackets.
        Some((h, p)) if !p.contains(']') => (
            h,
            p.parse::<u16>()
                .map_err(|_| format!("invalid port in URL '{}'", url_for_message(url)))?,
        ),
        _ => (authority, default_port),
    };
    if host.is_empty() {
        return Err(format!("missing host in URL '{}'", url_for_message(url)));
    }
    Ok(Endpoint {
        scheme,
        host,
        port,
        path,
    })
}

/// `scheme://host:port` of an `http(s)://` URL (host lower-cased), used to tell servers apart.
pub fn url_origin(url: &str) -> Result<String, String> {
    let ep = parse_url(url)?;
    let scheme = match ep.scheme {
        Scheme::Http => "http",
        Scheme::Https => "https",
    };
    Ok(format!(
        "{scheme}://{}:{}",
        ep.host.to_ascii_lowercase(),
        ep.port
    ))
}

/// Warning for user headers (API keys, tokens) sent unencrypted to a remote host.
fn plain_http_header_warning(ep: &Endpoint<'_>, headers: &[(String, String)]) -> Option<String> {
    if headers.is_empty() || ep.scheme != Scheme::Http || is_loopback_host(ep.host) {
        return None;
    }
    let names: Vec<&str> = headers.iter().map(|(k, _)| k.as_str()).collect();
    Some(format!(
        "warning: sending request header(s) {} over plain http:// to non-loopback host '{}'; use https:// for remote servers",
        names.join(", "),
        ep.host
    ))
}

/// A server-chosen `protocolVersion` is echoed in a request header, so it must be a plain
/// token (`2025-06-18`), never something that could inject header lines.
fn valid_protocol_version(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 64
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
}

/// `Mcp-Session-Id` as the MCP spec allows it: 1-1024 visible ASCII characters (0x21-0x7E).
fn valid_session_id(v: &str) -> bool {
    !v.is_empty() && v.len() <= 1024 && v.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

fn is_loopback_host(host: &str) -> bool {
    let h = host.trim_start_matches('[').trim_end_matches(']');
    h.eq_ignore_ascii_case("localhost")
        || h.parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Fetches an MCP server's `tools/list` catalog over Streamable HTTP.
///
/// The default build speaks plain `http://` over `std::net::TcpStream` with zero HTTP/TLS crates;
/// `https://` needs the opt-in `https` feature (rustls). Extra headers come from [`HttpOptions`].
///
/// `timeout` is one wall-clock deadline for the whole exchange (connects, handshake, every
/// `tools/list` page), not a per-read idle timeout.
pub fn fetch_catalog_over_http(url: &str, timeout: Duration) -> Result<Catalog, String> {
    let deadline = Instant::now() + timeout;
    let endpoint = parse_url(url)?;
    if endpoint.scheme == Scheme::Https && !cfg!(feature = "https") {
        return Err(
            "`https://` needs the opt-in `https` feature: `cargo install mcp-vol-cli --features https` (or pipe JSON via `curl -sS <url> ... | mcp-vol check -`)".into(),
        );
    }
    if let Some(warning) = plain_http_header_warning(&endpoint, &http_options().headers) {
        eprintln!("{warning}");
    }
    let ep = &endpoint;

    // 1) MCP `initialize`
    let init_body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "mcp-vol", "version": env!("CARGO_PKG_VERSION") }
        }
    });
    let init_resp = http_post_json(ep, &init_body, &Session::default(), deadline)?;
    if let Some(err) = init_resp.payload.get("error") {
        return Err(format!("MCP HTTP initialize error: {err}"));
    }
    // Streamable HTTP: every request after `initialize` carries the negotiated version.
    let session = Session {
        id: init_resp.session_id,
        protocol_version: init_resp.payload["result"]["protocolVersion"]
            .as_str()
            .filter(|v| valid_protocol_version(v))
            .map(str::to_string),
    };

    // 2) Best-effort `notifications/initialized` (some servers return 202/204 with empty body)
    let notif_body = json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    });
    let _ = http_post_json(ep, &notif_body, &session, deadline);

    // 3) MCP `tools/list`, following `nextCursor` across pages on the same session.
    let tools = collect_tools_list_pages(|req| {
        http_post_json(ep, req, &session, deadline).map(|r| r.payload)
    })
    .map_err(|e| format!("MCP HTTP: {e}"))?;

    Ok(Catalog::new(tools))
}

struct HttpJsonResponse {
    payload: Value,
    session_id: Option<String>,
}

/// Per-connection state sent on every request after `initialize`.
#[derive(Debug, Default)]
struct Session {
    id: Option<String>,
    protocol_version: Option<String>,
}

fn timed_out(addr: &str) -> String {
    format!("timed out waiting for the MCP HTTP server at {addr}")
}

/// Time left before `deadline`, or the timeout error.
fn remaining(deadline: Instant, addr: &str) -> Result<Duration, String> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        Err(timed_out(addr))
    } else {
        Ok(left)
    }
}

/// Resolves `addr` and connects within the deadline (`TcpStream::connect` alone can hang for
/// minutes on an unreachable host).
fn connect(addr: &str, deadline: Instant) -> Result<TcpStream, String> {
    let targets: Vec<_> = addr
        .to_socket_addrs()
        .map_err(|e| format!("failed to resolve MCP HTTP server address {addr}: {e}"))?
        .collect();
    let mut last_err = None;
    for target in targets {
        match TcpStream::connect_timeout(&target, remaining(deadline, addr)?) {
            Ok(stream) => return Ok(stream),
            Err(e) => last_err = Some(e),
        }
    }
    Err(match last_err {
        Some(e) if e.kind() == std::io::ErrorKind::TimedOut => timed_out(addr),
        Some(e) => format!("failed to connect to MCP HTTP server at {addr}: {e}"),
        None => format!("MCP HTTP server address {addr} resolved to nothing"),
    })
}

fn http_post_json(
    ep: &Endpoint<'_>,
    body: &Value,
    session: &Session,
    deadline: Instant,
) -> Result<HttpJsonResponse, String> {
    let addr = format!("{}:{}", ep.host, ep.port);
    let default_port = if ep.scheme == Scheme::Https { 443 } else { 80 };
    let host_header = if ep.port == default_port {
        ep.host.to_string()
    } else {
        addr.clone()
    };

    let payload_bytes = serde_json::to_vec(body).map_err(|e| e.to_string())?;
    let slash = if ep.path.starts_with('?') { "/" } else { "" };
    let mut req = format!(
        "POST {slash}{} HTTP/1.1\r\nHost: {host_header}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n",
        ep.path,
        payload_bytes.len()
    );
    if let Some(sid) = &session.id {
        req.push_str(&format!("Mcp-Session-Id: {sid}\r\n"));
    }
    let user_headers = &http_options().headers;
    if let Some(version) = &session.protocol_version {
        let user_set = user_headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("mcp-protocol-version"));
        if !user_set {
            req.push_str(&format!("MCP-Protocol-Version: {version}\r\n"));
        }
    }
    for (name, value) in user_headers {
        req.push_str(&format!("{name}: {value}\r\n"));
    }
    req.push_str("\r\n");

    let mut wire = req.into_bytes();
    wire.extend_from_slice(&payload_bytes);

    let stream = connect(&addr, deadline)?;
    let exchange = Exchange {
        wire: &wire,
        addr: &addr,
        request_id: body.get("id"),
        deadline,
    };
    let raw = match ep.scheme {
        Scheme::Http => plain_exchange(stream, &exchange)?,
        Scheme::Https => tls::exchange(stream, ep.host, &exchange)?,
    };

    // Split and de-chunk on raw bytes: a multi-byte UTF-8 character can straddle a chunk
    // boundary, so decoding to text first would corrupt the body.
    let (head_bytes, body_bytes) = split_head_body(&raw)
        .ok_or_else(|| "malformed HTTP response (missing header/body separator)".to_string())?;
    let headers_part = String::from_utf8_lossy(head_bytes);

    let status_line = headers_part.lines().next().unwrap_or("");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);

    let mut resp_session_id = None;
    let mut is_chunked = false;
    let mut is_sse = false;
    for line in headers_part.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if key == "mcp-session-id" && !val.is_empty() {
                // Echoed in later request headers, so it must not be able to inject header
                // lines; the MCP spec limits session ids to visible ASCII (0x21-0x7E).
                if !valid_session_id(val) {
                    return Err(
                        "MCP HTTP server sent an invalid Mcp-Session-Id (only visible ASCII is allowed)"
                            .to_string(),
                    );
                }
                resp_session_id = Some(val.to_string());
            } else if key == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                is_chunked = true;
            } else if key == "content-type"
                && val.to_ascii_lowercase().contains("text/event-stream")
            {
                is_sse = true;
            }
        }
    }

    let decoded_body = if is_chunked {
        String::from_utf8_lossy(&decode_chunked(body_bytes)).into_owned()
    } else {
        String::from_utf8_lossy(body_bytes).into_owned()
    };

    if !(200..300).contains(&status_code) {
        let snippet: String = decoded_body.trim().chars().take(240).collect();
        return Err(format!(
            "MCP HTTP server returned HTTP {status_code}:\n{}",
            crate::untrusted_text::quote_server_text(&snippet)
        ));
    }

    let trimmed = decoded_body.trim();
    if trimmed.is_empty() {
        if body.get("id").is_some() {
            return Err(
                "MCP HTTP server returned an empty body for a JSON-RPC request".to_string(),
            );
        }
        return Ok(HttpJsonResponse {
            payload: json!({}),
            session_id: resp_session_id,
        });
    }

    let json_text = if is_sse || trimmed.starts_with("event:") || trimmed.starts_with("data:") {
        extract_sse_response(trimmed, body.get("id"))
            .ok_or_else(|| "SSE stream contained no matching JSON-RPC response".to_string())?
    } else {
        trimmed.to_string()
    };

    let payload: Value = serde_json::from_str(&json_text)
        .map_err(|e| format!("invalid JSON payload from MCP HTTP server: {e}"))?;

    Ok(HttpJsonResponse {
        payload,
        session_id: resp_session_id,
    })
}

/// One request/response round trip.
struct Exchange<'a> {
    wire: &'a [u8],
    addr: &'a str,
    /// JSON-RPC id of the request, used to spot the matching event in an SSE stream.
    request_id: Option<&'a Value>,
    deadline: Instant,
}

/// A byte stream whose socket read timeout can be moved as the deadline approaches.
trait DeadlineRead: Read {
    fn set_read_budget(&mut self, budget: Duration);
}

impl DeadlineRead for TcpStream {
    fn set_read_budget(&mut self, budget: Duration) {
        let _ = self.set_read_timeout(Some(budget));
    }
}

fn plain_exchange(mut stream: TcpStream, ex: &Exchange<'_>) -> Result<Vec<u8>, String> {
    let _ = stream.set_write_timeout(Some(remaining(ex.deadline, ex.addr)?));
    stream
        .write_all(ex.wire)
        .and_then(|_| stream.flush())
        .map_err(|e| format!("failed to send HTTP request to {}: {e}", ex.addr))?;
    read_response(&mut stream, ex, false)
}

/// How far a buffered HTTP response is.
#[derive(Debug, PartialEq, Eq)]
enum Progress {
    /// Everything the framing promised (or the matching SSE event) has arrived.
    Complete,
    /// `Content-Length` or chunked framing says more bytes are due.
    Short,
    /// Unframed body or open SSE stream: only the server closing it ends it.
    Open,
}

fn response_progress(raw: &[u8], request_id: Option<&Value>) -> Progress {
    let Some((head, body)) = split_head_body(raw) else {
        return Progress::Short;
    };
    let head = String::from_utf8_lossy(head);
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    if status == 204 || status == 304 {
        return Progress::Complete;
    }
    let mut content_length = None;
    let mut chunked = false;
    let mut sse = false;
    for line in head.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_ascii_lowercase();
            match key.as_str() {
                "content-length" => content_length = val.parse::<usize>().ok(),
                "transfer-encoding" => chunked |= val.contains("chunked"),
                "content-type" => sse |= val.contains("text/event-stream"),
                _ => {}
            }
        }
    }
    let framed_done = if chunked {
        chunked_body_complete(body)
    } else {
        content_length.map(|len| body.len() >= len)
    };
    if sse {
        let text = if chunked {
            String::from_utf8_lossy(&decode_chunked(body)).into_owned()
        } else {
            String::from_utf8_lossy(body).into_owned()
        };
        if framed_done == Some(true) || sse_has_response(&text, request_id) {
            return Progress::Complete;
        }
        return match framed_done {
            Some(false) => Progress::Short,
            _ => Progress::Open,
        };
    }
    match framed_done {
        Some(true) => Progress::Complete,
        Some(false) => Progress::Short,
        None => Progress::Open,
    }
}

/// `Some(true)` once a chunked body's last (`0`) chunk and its trailer end have arrived.
fn chunked_body_complete(mut bytes: &[u8]) -> Option<bool> {
    loop {
        let Some(pos) = bytes.windows(2).position(|w| w == b"\r\n") else {
            return Some(false);
        };
        let size_line = std::str::from_utf8(&bytes[..pos]).unwrap_or("");
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size_hex, 16) else {
            // Not chunked framing after all: only the server closing ends it.
            return None;
        };
        let rest = &bytes[pos + 2..];
        if size == 0 {
            // Optional trailer fields, then an empty line.
            return Some(rest.starts_with(b"\r\n") || rest.windows(4).any(|w| w == b"\r\n\r\n"));
        }
        if rest.len() < size + 2 {
            return Some(false);
        }
        bytes = &rest[size + 2..];
    }
}

/// Reads until the response is complete, the server closes, or the deadline passes.
fn read_response<R: DeadlineRead>(
    stream: &mut R,
    ex: &Exchange<'_>,
    tls: bool,
) -> Result<Vec<u8>, String> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        stream.set_read_budget(remaining(ex.deadline, ex.addr)?);
        match stream.read(&mut buf) {
            Ok(0) => {
                if response_progress(&raw, ex.request_id) == Progress::Short {
                    let what = if tls { "HTTPS" } else { "HTTP" };
                    return Err(format!(
                        "{what} response from {} was truncated before the declared body length",
                        ex.addr
                    ));
                }
                return Ok(raw);
            }
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                check_response_size(&raw, ex.addr)?;
                if response_progress(&raw, ex.request_id) == Progress::Complete {
                    return Ok(raw);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return Err(timed_out(ex.addr));
            }
            // Many HTTPS servers close without TLS `close_notify`. That is fine for an unframed
            // body, but a body shorter than its framing promised was cut off.
            Err(e) if tls && e.kind() == std::io::ErrorKind::UnexpectedEof && !raw.is_empty() => {
                return match response_progress(&raw, ex.request_id) {
                    Progress::Short => Err(format!(
                        "HTTPS response from {} was cut off before the declared body length",
                        ex.addr
                    )),
                    _ => Ok(raw),
                };
            }
            Err(e) => {
                let what = if tls { "HTTPS" } else { "HTTP" };
                return Err(format!(
                    "failed to read {what} response from {} (TLS/IO): {e}",
                    ex.addr
                ));
            }
        }
    }
}

/// Largest HTTP response body (headers included) accepted from an MCP server. Real
/// `tools/list` pages are kilobytes; the cap stops a misbehaving or hostile server from
/// exhausting memory.
const MAX_RESPONSE_BYTES: u64 = 64 * 1024 * 1024;

fn check_response_size(raw: &[u8], addr: &str) -> Result<(), String> {
    if raw.len() as u64 > MAX_RESPONSE_BYTES {
        return Err(format!(
            "HTTP response from {addr} exceeds {} MiB; refusing to buffer it",
            MAX_RESPONSE_BYTES / (1024 * 1024)
        ));
    }
    Ok(())
}

#[cfg(feature = "https")]
mod tls {
    use std::io::Write;
    use std::net::TcpStream;
    use std::sync::Arc;

    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, ServerName};

    use super::{http_options, read_response, remaining, DeadlineRead, Exchange};

    type TlsStream = rustls::StreamOwned<rustls::ClientConnection, TcpStream>;

    impl DeadlineRead for TlsStream {
        fn set_read_budget(&mut self, budget: std::time::Duration) {
            let _ = self.sock.set_read_timeout(Some(budget));
        }
    }

    fn client_config() -> Result<Arc<rustls::ClientConfig>, String> {
        let mut roots = rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        if let Some(path) = &http_options().ca_cert {
            let certs = CertificateDer::pem_file_iter(path)
                .map_err(|e| format!("--ca-cert '{}': {e}", path.display()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("--ca-cert '{}': {e}", path.display()))?;
            if certs.is_empty() {
                return Err(format!(
                    "--ca-cert '{}': no PEM certificates found",
                    path.display()
                ));
            }
            for cert in certs {
                roots
                    .add(cert)
                    .map_err(|e| format!("--ca-cert '{}': {e}", path.display()))?;
            }
        }
        // rustls 0.23.50+ deprecates the ring provider because it has no post-quantum key exchange. We keep ring:
        // the `https` feature must stay pure Rust with no C/CMake toolchain (aws-lc-rs needs one), and this client
        // only fetches `tools/list` from servers the user points it at.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("TLS setup failed: {e}"))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Arc::new(config))
    }

    pub(super) fn exchange(
        stream: TcpStream,
        host: &str,
        ex: &Exchange<'_>,
    ) -> Result<Vec<u8>, String> {
        let addr = ex.addr;
        let sni = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        let server_name = ServerName::try_from(sni)
            .map_err(|e| format!("invalid TLS server name '{host}': {e}"))?;
        let conn = rustls::ClientConnection::new(client_config()?, server_name)
            .map_err(|e| format!("TLS setup failed for {addr}: {e}"))?;
        // The handshake reads and writes, so both timeouts follow the deadline.
        let budget = remaining(ex.deadline, addr)?;
        let _ = stream.set_read_timeout(Some(budget));
        let _ = stream.set_write_timeout(Some(budget));
        let mut tls: TlsStream = rustls::StreamOwned::new(conn, stream);
        tls.write_all(ex.wire)
            .and_then(|_| tls.flush())
            .map_err(|e| format!("TLS handshake/send to {addr} failed: {e}"))?;
        read_response(&mut tls, ex, true)
    }
}

#[cfg(not(feature = "https"))]
mod tls {
    use std::net::TcpStream;

    pub(super) fn exchange(
        _stream: TcpStream,
        _host: &str,
        _ex: &super::Exchange<'_>,
    ) -> Result<Vec<u8>, String> {
        Err("`https://` needs the opt-in `https` feature".into())
    }
}

fn split_head_body(raw: &[u8]) -> Option<(&[u8], &[u8])> {
    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
        return Some((&raw[..pos], &raw[pos + 4..]));
    }
    raw.windows(2)
        .position(|w| w == b"\n\n")
        .map(|pos| (&raw[..pos], &raw[pos + 2..]))
}

/// Decodes an HTTP/1.1 `Transfer-Encoding: chunked` body. A body that is not valid chunked
/// framing is returned unchanged so the JSON parser reports the real problem.
fn decode_chunked(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut bytes = raw;
    while let Some(pos) = bytes.windows(2).position(|w| w == b"\r\n") {
        let size_line = std::str::from_utf8(&bytes[..pos]).unwrap_or("");
        let after = &bytes[pos + 2..];
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size_hex, 16) else {
            break;
        };
        if size == 0 {
            break;
        }
        // A truncated last chunk keeps what arrived; the JSON parser then names the problem.
        let take = size.min(after.len());
        out.extend_from_slice(&after[..take]);
        let mut rest = &after[take..];
        if rest.starts_with(b"\r\n") {
            rest = &rest[2..];
        }
        bytes = rest;
    }
    if out.is_empty() {
        raw.to_vec()
    } else {
        out
    }
}

/// `true` once an SSE event terminated by a blank line holds the JSON-RPC response to
/// `request_id` (any response, when the request had no id).
fn sse_has_response(sse: &str, request_id: Option<&Value>) -> bool {
    let normalized = sse.replace("\r\n", "\n");
    // Only events followed by a blank line are complete; drop the trailing partial one.
    let Some(end) = normalized.rfind("\n\n") else {
        return false;
    };
    normalized[..end].split("\n\n").any(|event| {
        let data: Vec<&str> = event
            .lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .map(|v| v.strip_prefix(' ').unwrap_or(v))
            .collect();
        if data.is_empty() {
            return false;
        }
        let Ok(v) = serde_json::from_str::<Value>(data.join("\n").trim()) else {
            return false;
        };
        let is_response =
            v.get("method").is_none() && (v.get("result").is_some() || v.get("error").is_some());
        is_response && request_id.is_none_or(|id| v.get("id") == Some(id))
    })
}

/// Picks the JSON-RPC response out of an SSE stream.
///
/// Per the SSE spec, the `data:` lines of one event are joined with `\n`; events end at a
/// blank line. A Streamable HTTP server may send notifications or its own requests on the same
/// stream before or after the response, so when `request_id` is `Some` only a non-method JSON-RPC
/// response matching that `id` (or an `id: null` JSON-RPC error) is accepted; when `request_id`
/// is `None` the last JSON object is used.
fn extract_sse_response(sse: &str, request_id: Option<&Value>) -> Option<String> {
    let mut events = Vec::new();
    let mut data: Option<String> = None;
    for line in sse.lines().chain(std::iter::once("")) {
        if line.is_empty() {
            if let Some(d) = data.take() {
                events.push(d);
            }
            continue;
        }
        if let Some(value) = line.strip_prefix("data:") {
            let value = value.strip_prefix(' ').unwrap_or(value);
            match &mut data {
                Some(d) => {
                    d.push('\n');
                    d.push_str(value);
                }
                None => data = Some(value.to_string()),
            }
        }
    }
    let objects: Vec<(String, Value)> = events
        .into_iter()
        .filter_map(|e| {
            let v = serde_json::from_str::<Value>(e.trim()).ok()?;
            v.is_object().then(|| (e.trim().to_string(), v))
        })
        .collect();
    if let Some(id) = request_id {
        if let Some((text, _)) = objects
            .iter()
            .find(|(_, v)| v.get("method").is_none() && v.get("id") == Some(id))
        {
            return Some(text.clone());
        }
        return objects
            .iter()
            .rev()
            .find(|(_, v)| {
                v.get("method").is_none()
                    && v.get("error").is_some()
                    && v.get("id").is_none_or(Value::is_null)
            })
            .map(|(text, _)| text.clone());
    }
    objects.last().map(|(text, _)| text.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_http_and_https_urls_with_default_ports() {
        let ep = parse_url("https://mcp.example.com/mcp").unwrap();
        assert_eq!(
            (ep.scheme, ep.host, ep.port, ep.path),
            (Scheme::Https, "mcp.example.com", 443, "/mcp")
        );
        let ep = parse_url("http://127.0.0.1:8080").unwrap();
        assert_eq!(
            (ep.scheme, ep.host, ep.port, ep.path),
            (Scheme::Http, "127.0.0.1", 8080, "/")
        );
        let ep = parse_url("http://[::1]/mcp").unwrap();
        assert_eq!((ep.host, ep.port), ("[::1]", 80));
        assert!(parse_url("ftp://x/").is_err());
        assert!(parse_url("https://user:pw@x/").is_err());
    }

    #[test]
    fn url_query_and_fragment_do_not_leak_into_the_host() {
        let ep = parse_url("http://localhost:3000?token=abc#frag").unwrap();
        assert_eq!(
            (ep.host, ep.port, ep.path),
            ("localhost", 3000, "?token=abc")
        );
        let ep = parse_url("http://localhost/mcp?x=1#y").unwrap();
        assert_eq!(ep.path, "/mcp?x=1");
    }

    #[test]
    fn url_errors_never_print_credentials_or_query_secrets() {
        for (url, secret) in [
            ("https://alice:hunter2@example.com/mcp", "hunter2"),
            ("http://example.com:notaport/mcp?token=s3cr3t", "s3cr3t"),
            ("ftp://example.com/mcp?api_key=s3cr3t", "s3cr3t"),
            ("http://:80/mcp?token=s3cr3t", "s3cr3t"),
        ] {
            let Err(err) = parse_url(url) else {
                panic!("{url} should be rejected")
            };
            assert!(!err.contains(secret), "{err}");
        }
        assert_eq!(
            url_for_message("https://u:p@host:8443/a/b?t=1#f"),
            "https://***@host:8443/a/b?***"
        );
        assert_eq!(url_for_message("http://host/mcp"), "http://host/mcp");
    }

    #[test]
    fn session_ids_must_be_visible_ascii() {
        assert!(valid_session_id("1868a90c-4b5e-4d1f-9a3b-7f0e2d1c6b5a"));
        assert!(!valid_session_id("abc\rX-Injected: 1"));
        assert!(!valid_session_id("has space"));
        assert!(!valid_session_id(""));
        assert!(!valid_session_id(&"a".repeat(1025)));
    }

    #[test]
    fn chunked_bodies_split_inside_a_utf8_character_decode_cleanly() {
        let text = "{\"d\":\"Çalışma ✓\"}".as_bytes();
        // Cut inside the 2-byte `Ç` and the 3-byte `✓`.
        let cuts = [7, 21];
        let mut wire = Vec::new();
        let mut start = 0;
        for end in cuts.into_iter().chain([text.len()]) {
            wire.extend_from_slice(format!("{:x}\r\n", end - start).as_bytes());
            wire.extend_from_slice(&text[start..end]);
            wire.extend_from_slice(b"\r\n");
            start = end;
        }
        wire.extend_from_slice(b"0\r\n\r\n");
        assert_eq!(decode_chunked(&wire), text);
        // Not chunked framing at all: passed through untouched.
        assert_eq!(decode_chunked(b"{\"a\":1}"), b"{\"a\":1}");
    }

    #[test]
    fn sse_joins_multiline_data_and_picks_the_matching_response() {
        let stream =
            "event: message\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\n\
            : keep-alive comment\n\
            data: {\"jsonrpc\":\"2.0\",\"id\":2,\n\
            data:  \"result\":{\"tools\":[]}}\n\n\
            data: {\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n\n\
            data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\"}\n";
        let picked = extract_sse_response(stream, Some(&json!(2))).unwrap();
        let v: Value = serde_json::from_str(&picked).unwrap();
        assert_eq!(v["result"]["tools"], json!([]));
        // Without a request id the last JSON object wins (notification-only streams).
        let last = extract_sse_response(stream, None).unwrap();
        assert!(last.contains("notifications/message"));
        assert!(extract_sse_response("event: x\n\n", None).is_none());
    }

    #[test]
    fn splits_head_and_body_on_bytes() {
        let raw = b"HTTP/1.1 200 OK\r\nA: b\r\n\r\n{\"x\":1}";
        let (head, body) = split_head_body(raw).unwrap();
        assert_eq!(head, b"HTTP/1.1 200 OK\r\nA: b");
        assert_eq!(body, b"{\"x\":1}");
        assert_eq!(split_head_body(b"HTTP/1.1 204\n\n").unwrap().1, b"");
        assert!(split_head_body(b"garbage").is_none());
    }

    #[test]
    fn validates_header_arguments() {
        assert_eq!(
            parse_header("X-Api-Key:  abc123 ").unwrap(),
            ("X-Api-Key".to_string(), "abc123".to_string())
        );
        assert!(parse_header("no-colon").is_err());
        assert!(parse_header("Bad Name: x").is_err());
        assert!(parse_header("X-Evil: a\r\nHost: other").is_err());
        assert!(parse_header("Content-Length: 1").is_err());
        assert!(parse_header("mcp-session-id: forged").is_err());
    }

    #[test]
    fn response_progress_follows_http_framing() {
        let id = json!(2);
        let p = |raw: &str| response_progress(raw.as_bytes(), Some(&id));
        assert_eq!(p("HTTP/1.1 200 OK\r\nContent-Len"), Progress::Short);
        assert_eq!(
            p("HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n{\"a\":"),
            Progress::Short
        );
        assert_eq!(
            p("HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\n{\"a\":1}"),
            Progress::Complete
        );
        assert_eq!(p("HTTP/1.1 204 No Content\r\n\r\n"), Progress::Complete);
        assert_eq!(p("HTTP/1.1 200 OK\r\n\r\n{\"a\":1}"), Progress::Open);
        let chunked = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n7\r\n{\"a\":1}\r\n";
        assert_eq!(p(chunked), Progress::Short);
        assert_eq!(p(&format!("{chunked}0\r\n\r\n")), Progress::Complete);
        // SSE: done at the matching response event, not at a notification or a partial event.
        let sse = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";
        let note = "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\n";
        let resp = "data: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{}}";
        assert_eq!(p(&format!("{sse}{note}")), Progress::Open);
        assert_eq!(p(&format!("{sse}{note}{resp}")), Progress::Open);
        assert_eq!(
            p(&format!("{sse}{note}{resp}\n\n: ping\n")),
            Progress::Complete
        );
        let other = "data: {\"jsonrpc\":\"2.0\",\"id\":9,\"result\":{}}\n\n";
        assert_eq!(p(&format!("{sse}{other}")), Progress::Open);
    }

    #[test]
    fn warns_about_any_custom_header_over_remote_plain_http() {
        let headers = vec![("X-Api-Key".to_string(), "k".to_string())];
        let remote = parse_url("http://mcp.example.com/mcp").unwrap();
        let warning = plain_http_header_warning(&remote, &headers).unwrap();
        assert!(warning.contains("X-Api-Key") && !warning.contains(": k"));
        let local = parse_url("http://127.0.0.1:3000/mcp").unwrap();
        assert!(plain_http_header_warning(&local, &headers).is_none());
        let tls = parse_url("https://mcp.example.com/mcp").unwrap();
        assert!(plain_http_header_warning(&tls, &headers).is_none());
        assert!(plain_http_header_warning(&remote, &[]).is_none());
    }

    #[test]
    fn only_token_like_protocol_versions_are_echoed() {
        assert!(valid_protocol_version("2025-06-18"));
        assert!(!valid_protocol_version("2025\r\nX-Evil: 1"));
        assert!(!valid_protocol_version(""));
    }

    #[test]
    fn origins_ignore_path_and_host_case() {
        assert_eq!(
            url_origin("http://LOCALHOST:3000/a").unwrap(),
            url_origin("http://localhost:3000/b?x=1").unwrap()
        );
        assert_ne!(
            url_origin("http://localhost:3000/").unwrap(),
            url_origin("http://localhost:3001/").unwrap()
        );
        assert_eq!(url_origin("https://h/").unwrap(), "https://h:443");
    }

    #[test]
    fn detects_loopback_hosts() {
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("[::1]"));
        assert!(!is_loopback_host("mcp.example.com"));
    }

    struct MockStream(std::io::Cursor<Vec<u8>>);

    impl Read for MockStream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.0.read(buf)
        }
    }

    impl DeadlineRead for MockStream {
        fn set_read_budget(&mut self, _budget: Duration) {}
    }

    #[test]
    fn f18_read_response_rejects_truncated_clean_eof_and_sse_notification_fallback() {
        let req_id = json!(1);
        let ex = Exchange {
            wire: b"",
            addr: "127.0.0.1:8080",
            request_id: Some(&req_id),
            deadline: Instant::now() + Duration::from_secs(5),
        };

        // 1) Truncated Content-Length ending in clean EOF (`Ok(0)`).
        let truncated_cl = b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\n".to_vec();
        let mut s1 = MockStream(std::io::Cursor::new(truncated_cl));
        assert!(
            read_response(&mut s1, &ex, false).is_err(),
            "truncated Content-Length on clean EOF must error"
        );

        // 2) Truncated chunked SSE containing only a notification and no `0\r\n\r\n` terminator.
        let note = "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\n";
        let truncated_sse = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{note}\r\n",
            note.len()
        );
        let mut s2 = MockStream(std::io::Cursor::new(truncated_sse.into_bytes()));
        assert!(
            read_response(&mut s2, &ex, false).is_err(),
            "truncated chunked SSE on clean EOF must error"
        );

        // 3) SSE extractor must not return a notification or server request for an id-bearing request.
        assert!(
            extract_sse_response(note, Some(&req_id)).is_none(),
            "notification must not satisfy a JSON-RPC request"
        );
        let server_req = "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n\n";
        assert!(
            extract_sse_response(server_req, Some(&req_id)).is_none(),
            "server-to-client request must not satisfy a JSON-RPC request"
        );

        // Guard: unframed HTTP response closed cleanly at EOF still succeeds.
        let unframed =
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}"
                .to_vec();
        let mut s3 = MockStream(std::io::Cursor::new(unframed));
        assert!(read_response(&mut s3, &ex, false).is_ok());

        // Guard: notification-only SSE stream without a request id still returns the last event.
        assert!(extract_sse_response(note, None).is_some());
    }
}
