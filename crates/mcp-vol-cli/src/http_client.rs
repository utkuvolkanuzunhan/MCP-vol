use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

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
    let (name, value) = raw
        .split_once(':')
        .ok_or_else(|| format!("invalid --header '{raw}': expected `Name: value`"))?;
    let name = name.trim();
    let value = value.trim();
    let valid_name = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
    if !valid_name {
        return Err(format!(
            "invalid --header name '{name}': use RFC 9110 token characters"
        ));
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

fn parse_url(url: &str) -> Result<Endpoint<'_>, String> {
    let (scheme, rest) = if let Some(rest) = url.strip_prefix("http://") {
        (Scheme::Http, rest)
    } else if let Some(rest) = url.strip_prefix("https://") {
        (Scheme::Https, rest)
    } else {
        return Err(format!(
            "invalid `--http` URL '{url}': expected `http(s)://<host>[:<port>]/<path>`"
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
            "credentials in `--http` URL '{url}' are not supported; use `--header` or `--bearer-token-env`"
        ));
    }
    let default_port = if scheme == Scheme::Https { 443 } else { 80 };
    let (host, port) = match authority.rsplit_once(':') {
        // `[::1]` without a port has its last colon inside the brackets.
        Some((h, p)) if !p.contains(']') => (
            h,
            p.parse::<u16>()
                .map_err(|_| format!("invalid port in URL '{url}'"))?,
        ),
        _ => (authority, default_port),
    };
    if host.is_empty() {
        return Err(format!("missing host in URL '{url}'"));
    }
    Ok(Endpoint {
        scheme,
        host,
        port,
        path,
    })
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
pub fn fetch_catalog_over_http(url: &str, timeout: Duration) -> Result<Catalog, String> {
    let endpoint = parse_url(url)?;
    if endpoint.scheme == Scheme::Https && !cfg!(feature = "https") {
        return Err(
            "`https://` needs the opt-in `https` feature: `cargo install mcp-vol-cli --features https` (or pipe JSON via `curl -sS <url> ... | mcp-vol check -`)".into(),
        );
    }
    let options = http_options();
    let sends_auth = options
        .headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("authorization"));
    if sends_auth && endpoint.scheme == Scheme::Http && !is_loopback_host(endpoint.host) {
        eprintln!(
            "warning: sending an Authorization header over plain http:// to non-loopback host '{}'; use https:// for remote servers",
            endpoint.host
        );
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
    let init_resp = http_post_json(ep, &init_body, None, timeout)?;
    if let Some(err) = init_resp.payload.get("error") {
        return Err(format!("MCP HTTP initialize error: {err}"));
    }
    let session_id = init_resp.session_id.as_deref();

    // 2) Best-effort `notifications/initialized` (some servers return 202/204 with empty body)
    let notif_body = json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    });
    let _ = http_post_json(ep, &notif_body, session_id, timeout);

    // 3) MCP `tools/list`, following `nextCursor` across pages on the same session.
    let tools = collect_tools_list_pages(|req| {
        http_post_json(ep, req, session_id, timeout).map(|r| r.payload)
    })
    .map_err(|e| format!("MCP HTTP: {e}"))?;

    Ok(Catalog::new(tools))
}

struct HttpJsonResponse {
    payload: Value,
    session_id: Option<String>,
}

fn http_post_json(
    ep: &Endpoint<'_>,
    body: &Value,
    session_id: Option<&str>,
    timeout: Duration,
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
    if let Some(sid) = session_id {
        req.push_str(&format!("Mcp-Session-Id: {sid}\r\n"));
    }
    for (name, value) in &http_options().headers {
        req.push_str(&format!("{name}: {value}\r\n"));
    }
    req.push_str("\r\n");

    let mut wire = req.into_bytes();
    wire.extend_from_slice(&payload_bytes);

    let stream = TcpStream::connect(&addr)
        .map_err(|e| format!("failed to connect to MCP HTTP server at {addr}: {e}"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let raw = match ep.scheme {
        Scheme::Http => plain_exchange(stream, &wire, &addr)?,
        Scheme::Https => tls::exchange(stream, ep.host, &wire, &addr)?,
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
        return Err(format!(
            "MCP HTTP server returned HTTP {status_code}: {}",
            decoded_body.trim().chars().take(240).collect::<String>()
        ));
    }

    let trimmed = decoded_body.trim();
    if trimmed.is_empty() {
        return Ok(HttpJsonResponse {
            payload: json!({}),
            session_id: resp_session_id,
        });
    }

    let json_text = if is_sse || trimmed.starts_with("event:") || trimmed.starts_with("data:") {
        extract_sse_response(trimmed, body.get("id"))
            .ok_or_else(|| "SSE stream contained no JSON `data:` payload".to_string())?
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

fn plain_exchange(mut stream: TcpStream, wire: &[u8], addr: &str) -> Result<Vec<u8>, String> {
    stream
        .write_all(wire)
        .and_then(|_| stream.flush())
        .map_err(|e| format!("failed to send HTTP request to {addr}: {e}"))?;
    let mut raw = Vec::new();
    (&mut stream)
        .take(MAX_RESPONSE_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|e| format!("failed to read HTTP response from {addr} (timeout/IO): {e}"))?;
    check_response_size(&raw, addr)?;
    Ok(raw)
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
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::Arc;

    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, ServerName};

    use super::http_options;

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
        wire: &[u8],
        addr: &str,
    ) -> Result<Vec<u8>, String> {
        let sni = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        let server_name = ServerName::try_from(sni)
            .map_err(|e| format!("invalid TLS server name '{host}': {e}"))?;
        let conn = rustls::ClientConnection::new(client_config()?, server_name)
            .map_err(|e| format!("TLS setup failed for {addr}: {e}"))?;
        let mut tls = rustls::StreamOwned::new(conn, stream);
        tls.write_all(wire)
            .and_then(|_| tls.flush())
            .map_err(|e| format!("TLS handshake/send to {addr} failed: {e}"))?;
        let mut raw = Vec::new();
        let read = (&mut tls)
            .take(super::MAX_RESPONSE_BYTES + 1)
            .read_to_end(&mut raw);
        match read {
            Ok(_) => {}
            // Many servers close `Connection: close` responses without TLS close_notify.
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof && !raw.is_empty() => {}
            Err(e) => {
                return Err(format!(
                    "failed to read HTTPS response from {addr} (TLS/timeout/IO): {e}"
                ))
            }
        }
        super::check_response_size(&raw, addr)?;
        Ok(raw)
    }
}

#[cfg(not(feature = "https"))]
mod tls {
    use std::net::TcpStream;

    pub(super) fn exchange(
        _stream: TcpStream,
        _host: &str,
        _wire: &[u8],
        _addr: &str,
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

/// Picks the JSON-RPC response out of an SSE stream.
///
/// Per the SSE spec, the `data:` lines of one event are joined with `\n`; events end at a
/// blank line. A Streamable HTTP server may send notifications or its own requests on the same
/// stream before or after the response, so the event whose `id` matches `request_id` (and that
/// has no `method`) wins; without such an event the last JSON object is used.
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
    fn detects_loopback_hosts() {
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("[::1]"));
        assert!(!is_loopback_host("mcp.example.com"));
    }
}
