use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use mcp_vol::Catalog;
use serde_json::{json, Value};

/// Fetches an MCP server's `tools/list` catalog from a local Streamable HTTP endpoint
/// (`http://127.0.0.1:...` or `http://localhost:...`) using pure `std::net::TcpStream`
/// with zero external HTTP/TLS crate dependencies.
pub fn fetch_catalog_over_http(url: &str, timeout: Duration) -> Result<Catalog, String> {
    if url.starts_with("https://") {
        return Err(
            "zero-dependency `--http` supports local `http://` MCP dev servers; for remote `https://` endpoints pipe JSON via `curl -sS <url> ... | mcp-vol check -`".into(),
        );
    }
    let rest = url.strip_prefix("http://").ok_or_else(|| {
        format!("invalid `--http` URL '{url}': expected `http://<host>:<port>/<path>`")
    })?;

    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (
            h,
            p.parse::<u16>()
                .map_err(|_| format!("invalid port in URL '{url}'"))?,
        ),
        None => (authority, 80),
    };
    if host.is_empty() {
        return Err(format!("missing host in URL '{url}'"));
    }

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
    let init_resp = http_post_json(host, port, path, &init_body, None, timeout)?;
    if let Some(err) = init_resp.payload.get("error") {
        return Err(format!("MCP HTTP initialize error: {err}"));
    }
    let session_id = init_resp.session_id.as_deref();

    // 2) Best-effort `notifications/initialized` (some servers return 202/204 with empty body)
    let notif_body = json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    });
    let _ = http_post_json(host, port, path, &notif_body, session_id, timeout);

    // 3) MCP `tools/list`
    let list_body = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {}
    });
    let list_resp = http_post_json(host, port, path, &list_body, session_id, timeout)?;
    if let Some(err) = list_resp.payload.get("error") {
        return Err(format!("MCP HTTP tools/list error: {err}"));
    }

    let serialized = serde_json::to_string(&list_resp.payload)
        .map_err(|e| format!("failed to re-serialize HTTP MCP response: {e}"))?;
    Catalog::from_mcp_json(&serialized)
        .map_err(|e| format!("failed to parse HTTP `tools/list` response: {e}"))
}

struct HttpJsonResponse {
    payload: Value,
    session_id: Option<String>,
}

fn http_post_json(
    host: &str,
    port: u16,
    path: &str,
    body: &Value,
    session_id: Option<&str>,
    timeout: Duration,
) -> Result<HttpJsonResponse, String> {
    let addr = format!("{host}:{port}");
    let mut stream = TcpStream::connect(&addr)
        .map_err(|e| format!("failed to connect to MCP HTTP server at {addr}: {e}"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let payload_bytes = serde_json::to_vec(body).map_err(|e| e.to_string())?;
    let mut req = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}:{port}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n",
        payload_bytes.len()
    );
    if let Some(sid) = session_id {
        req.push_str(&format!("Mcp-Session-Id: {sid}\r\n"));
    }
    req.push_str("\r\n");

    let mut wire = req.into_bytes();
    wire.extend_from_slice(&payload_bytes);
    stream
        .write_all(&wire)
        .and_then(|_| stream.flush())
        .map_err(|e| format!("failed to send HTTP request to {addr}: {e}"))?;

    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("failed to read HTTP response from {addr} (timeout/IO): {e}"))?;

    let raw_str = String::from_utf8_lossy(&raw);
    let (headers_part, body_part) = raw_str
        .split_once("\r\n\r\n")
        .or_else(|| raw_str.split_once("\n\n"))
        .ok_or_else(|| "malformed HTTP response (missing header/body separator)".to_string())?;

    let status_line = headers_part.lines().next().unwrap_or("");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    if !(200..300).contains(&status_code) {
        return Err(format!(
            "MCP HTTP server returned HTTP {status_code}: {}",
            body_part.chars().take(240).collect::<String>()
        ));
    }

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
        decode_chunked(body_part)
    } else {
        body_part.to_string()
    };

    let trimmed = decoded_body.trim();
    if trimmed.is_empty() {
        return Ok(HttpJsonResponse {
            payload: json!({}),
            session_id: resp_session_id,
        });
    }

    let json_text = if is_sse || trimmed.starts_with("event:") || trimmed.starts_with("data:") {
        extract_last_sse_json(trimmed)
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

fn decode_chunked(raw: &str) -> String {
    let mut out = Vec::new();
    let mut bytes = raw.as_bytes();
    while let Some(pos) = bytes.windows(2).position(|w| w == b"\r\n") {
        let size_line = std::str::from_utf8(&bytes[..pos]).unwrap_or("");
        let after = &bytes[pos + 2..];
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size_hex, 16) else {
            break;
        };
        if size == 0 || after.len() < size {
            break;
        }
        out.extend_from_slice(&after[..size]);
        let mut rest = &after[size..];
        if rest.starts_with(b"\r\n") {
            rest = &rest[2..];
        }
        bytes = rest;
    }
    if out.is_empty() {
        raw.to_string()
    } else {
        String::from_utf8_lossy(&out).into_owned()
    }
}

fn extract_last_sse_json(sse: &str) -> Option<String> {
    let mut last = None;
    for line in sse.lines() {
        if let Some(data) = line.strip_prefix("data:") {
            let trimmed = data.trim();
            if trimmed.starts_with('{') {
                last = Some(trimmed.to_string());
            }
        }
    }
    last
}
