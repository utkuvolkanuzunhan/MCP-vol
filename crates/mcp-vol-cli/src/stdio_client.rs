use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use mcp_vol::Catalog;
use serde_json::{json, Value};

use crate::pagination::collect_tools_list_pages;

/// Bytes of server stderr kept for error messages; the rest is drained and discarded.
const STDERR_KEEP_BYTES: usize = 4096;

/// Default wall-clock timeout for `--stdio` MCP server handshake and `tools/list`.
pub const DEFAULT_STDIO_TIMEOUT_SECS: u64 = 15;

/// Spawns a local MCP server over stdio, completes the JSON-RPC 2.0 handshake,
/// fetches all paginated `tools/list` entries within `timeout`, and returns a [`Catalog`].
pub fn fetch_catalog_over_stdio(command_line: &str, timeout: Duration) -> Result<Catalog, String> {
    let parts = split_command_line(command_line)?;
    let (program, args) = parts
        .split_first()
        .ok_or_else(|| "empty --stdio command".to_string())?;

    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn '{program}': {e}"))?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "failed to open child stdin".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "failed to open child stdout".to_string())?;
    let stderr = child.stderr.take();

    // Read stdout lines asynchronously on a helper thread so we can enforce hard deadlines.
    let (tx, rx) = mpsc::channel::<Result<Option<String>, String>>();
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => {
                    let _ = tx.send(Ok(None));
                    break;
                }
                Ok(_) => {
                    if tx.send(Ok(Some(line.clone()))).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = tx.send(Err(format!("failed to read child stdout: {e}")));
                    break;
                }
            }
        }
    });

    // Keep the first 4 KiB of stderr for diagnostics, then keep draining (and discarding) the
    // rest until the pipe closes. Closing the pipe early would make a chatty server die with
    // EPIPE / SIGPIPE on its next log line, and a full pipe would block it.
    let stderr_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let (stderr_done_tx, stderr_done_rx) = mpsc::channel::<()>();
    if let Some(mut err_stream) = stderr {
        let buf = Arc::clone(&stderr_buf);
        thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            loop {
                match err_stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if let Ok(mut kept) = buf.lock() {
                            let room = STDERR_KEEP_BYTES.saturating_sub(kept.len());
                            kept.extend_from_slice(&chunk[..n.min(room)]);
                        }
                    }
                }
            }
            let _ = stderr_done_tx.send(());
        });
    }

    let deadline = Instant::now() + timeout;
    let outcome = run_mcp_handshake_and_list(&mut stdin, &rx, deadline);

    drop(stdin);
    terminate_child(&mut child);
    // A grandchild (e.g. `npx` -> `node`) can keep stderr open after the child is killed, so
    // wait only briefly for the drain thread instead of joining it.
    let _ = stderr_done_rx.recv_timeout(Duration::from_millis(500));
    let stderr_text = stderr_buf
        .lock()
        .map(|kept| String::from_utf8_lossy(&kept).trim().to_string())
        .unwrap_or_default();

    outcome.map_err(|msg| {
        if stderr_text.is_empty() {
            msg
        } else {
            format!("{msg}\nserver stderr:\n{stderr_text}")
        }
    })
}

fn run_mcp_handshake_and_list(
    stdin: &mut impl Write,
    rx: &Receiver<Result<Option<String>, String>>,
    deadline: Instant,
) -> Result<Catalog, String> {
    // 1. Send MCP initialize request.
    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {
                "name": "mcp-vol",
                "version": env!("CARGO_PKG_VERSION")
            }
        }
    });
    send_json_line(stdin, &init_req)?;
    let init_resp = read_response_for_id(rx, 1, deadline)?;
    if let Some(err) = init_resp.get("error") {
        return Err(format!("MCP initialize failed: {err}"));
    }

    // 2. Send initialized notification.
    let initialized_note = json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    });
    send_json_line(stdin, &initialized_note)?;

    // 3. Paginate tools/list via `nextCursor` (loop and page-cap protected).
    let all_tools = collect_tools_list_pages(|req| {
        send_json_line(stdin, req)?;
        let id = req["id"].as_u64().unwrap_or_default();
        read_response_for_id(rx, id, deadline)
    })?;

    Ok(Catalog::new(all_tools))
}

fn terminate_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn send_json_line(writer: &mut impl Write, payload: &Value) -> Result<(), String> {
    let serialized =
        serde_json::to_string(payload).map_err(|e| format!("failed to serialize request: {e}"))?;
    writeln!(writer, "{serialized}").map_err(|e| format!("failed to write to child stdin: {e}"))?;
    writer
        .flush()
        .map_err(|e| format!("failed to flush child stdin: {e}"))
}

fn read_response_for_id(
    rx: &Receiver<Result<Option<String>, String>>,
    expected_id: u64,
    deadline: Instant,
) -> Result<Value, String> {
    for _ in 0..1000 {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(format!(
                "timed out waiting for MCP JSON-RPC response id {expected_id}"
            ));
        }
        match rx.recv_timeout(remaining) {
            Ok(Ok(Some(line))) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                    // Skip stray non-JSON log lines emitted on stdout by noisy servers.
                    continue;
                };
                if val.get("id").and_then(Value::as_u64) == Some(expected_id) {
                    return Ok(val);
                }
            }
            Ok(Ok(None)) => {
                return Err("MCP server exited before sending a JSON-RPC response".to_string());
            }
            Ok(Err(io_err)) => return Err(io_err),
            Err(RecvTimeoutError::Timeout) => {
                return Err(format!(
                    "timed out waiting for MCP JSON-RPC response id {expected_id}"
                ));
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err("MCP server closed stdout unexpectedly".to_string());
            }
        }
    }
    Err(format!(
        "exceeded maximum skipped messages while waiting for JSON-RPC id {expected_id}"
    ))
}

/// Minimal POSIX-like command line splitter supporting single and double quotes.
pub fn split_command_line(input: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escape = false;

    for ch in input.chars() {
        if escape {
            current.push(ch);
            escape = false;
            continue;
        }
        if ch == '\\' && !in_single {
            escape = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if ch.is_whitespace() && !in_single && !in_double {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(ch);
    }

    if in_single || in_double {
        return Err("unclosed quote in --stdio command".to_string());
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    Ok(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_quoted_commands() {
        let parts =
            split_command_line(r#"npx -y "@modelcontextprotocol/server-memory" --flag 'a b'"#)
                .unwrap();
        assert_eq!(
            parts,
            vec![
                "npx",
                "-y",
                "@modelcontextprotocol/server-memory",
                "--flag",
                "a b"
            ]
        );
    }

    #[test]
    fn handshake_follows_next_cursor_over_stdio_framing() {
        let (tx, rx) = mpsc::channel::<Result<Option<String>, String>>();
        let lines = [
            r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"mock","version":"0"}}}"#,
            "server log line that is not JSON",
            r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"a","inputSchema":{"type":"object"}}],"nextCursor":"page-2"}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/message","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":3,"result":{"tools":[{"name":"b","inputSchema":{"type":"object"}}]}}"#,
        ];
        for line in lines {
            tx.send(Ok(Some(format!("{line}\n")))).unwrap();
        }

        let mut written = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        let catalog = run_mcp_handshake_and_list(&mut written, &rx, deadline).unwrap();
        let names: Vec<&str> = catalog.tools().iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["a", "b"]);

        let sent: Vec<Value> = String::from_utf8(written)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let list_reqs: Vec<&Value> = sent
            .iter()
            .filter(|r| r["method"] == "tools/list")
            .collect();
        assert_eq!(list_reqs.len(), 2);
        assert_eq!(list_reqs[0]["params"], json!({}));
        assert_eq!(list_reqs[1]["id"], 3);
        assert_eq!(list_reqs[1]["params"]["cursor"], "page-2");
    }
}
