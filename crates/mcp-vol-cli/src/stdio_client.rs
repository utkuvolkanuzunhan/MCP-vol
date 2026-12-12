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
/// Longest single stdout line (one JSON-RPC message) accepted from a `--stdio` server; the
/// same 64 MiB ceiling the HTTP client puts on a response body.
const MAX_STDOUT_LINE_BYTES: u64 = 64 * 1024 * 1024;
/// Stdout lines buffered ahead of the reader before the helper thread waits.
const STDOUT_QUEUE_LINES: usize = 256;

/// Default wall-clock timeout for `--stdio` MCP server handshake and `tools/list`.
pub const DEFAULT_STDIO_TIMEOUT_SECS: u64 = 15;

/// Spawns a local MCP server over stdio, completes the JSON-RPC 2.0 handshake,
/// fetches all paginated `tools/list` entries within `timeout`, and returns a [`Catalog`].
pub fn fetch_catalog_over_stdio(command_line: &str, timeout: Duration) -> Result<Catalog, String> {
    let parts = split_command_line(command_line)?;
    let (program, args) = parts
        .split_first()
        .ok_or_else(|| "empty --stdio command".to_string())?;

    let mut child = Command::new(resolve_program(program))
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
    // The channel is bounded (back-pressure instead of an ever-growing queue) and so is each
    // line: a server that never sends a newline cannot grow memory until the deadline.
    let (tx, rx) = mpsc::sync_channel::<Result<Option<String>, String>>(STDOUT_QUEUE_LINES);
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = Vec::new();
        loop {
            line.clear();
            // Byte-oriented: a non-UTF-8 log line on stdout must be skipped, not abort the run.
            match (&mut reader)
                .take(MAX_STDOUT_LINE_BYTES + 1)
                .read_until(b'\n', &mut line)
            {
                Ok(0) => {
                    let _ = tx.send(Ok(None));
                    break;
                }
                Ok(n) if n as u64 > MAX_STDOUT_LINE_BYTES => {
                    let _ = tx.send(Err(format!(
                        "MCP server wrote a stdout line longer than {} MiB",
                        MAX_STDOUT_LINE_BYTES / (1024 * 1024)
                    )));
                    break;
                }
                Ok(_) => {
                    let text = String::from_utf8_lossy(&line).into_owned();
                    if tx.send(Ok(Some(text))).is_err() {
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
            format!(
                "{msg}\nserver stderr:\n{}",
                crate::untrusted_text::quote_server_text(&stderr_text)
            )
        }
    })
}

/// On Windows, `Command` only appends `.exe` when searching `PATH`, so the usual
/// `npx` / `uvx` launchers (`npx.cmd`) are not found. Resolve a bare program name to the first
/// `PATH` entry with a `PATHEXT` extension; everywhere else (and for paths) use it as given.
fn resolve_program(program: &str) -> std::ffi::OsString {
    if cfg!(windows) {
        if let (Some(path), Some(pathext)) = (std::env::var_os("PATH"), std::env::var_os("PATHEXT"))
        {
            let dirs: Vec<std::path::PathBuf> = std::env::split_paths(&path).collect();
            let exts = pathext.to_string_lossy().into_owned();
            if let Some(found) = find_windows_launcher(program, &dirs, &exts, |p| p.is_file()) {
                return found.into_os_string();
            }
        }
    }
    program.into()
}

/// Pure lookup behind [`resolve_program`], kept platform-independent so it is unit-tested.
fn find_windows_launcher(
    program: &str,
    dirs: &[std::path::PathBuf],
    pathext: &str,
    is_file: impl Fn(&std::path::Path) -> bool,
) -> Option<std::path::PathBuf> {
    let bare =
        !program.contains(['/', '\\', ':']) && std::path::Path::new(program).extension().is_none();
    if !bare {
        return None;
    }
    for dir in dirs {
        for ext in pathext.split(';').map(str::trim).filter(|e| !e.is_empty()) {
            let candidate = dir.join(format!("{program}{}", ext.to_ascii_lowercase()));
            if is_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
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
    let init_resp = read_response_for_id(stdin, rx, 1, deadline)?;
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
        read_response_for_id(stdin, rx, id, deadline)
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

/// Waits for the response to `expected_id`, skipping log lines and notifications and answering
/// server-to-client requests (`ping` gets `{}`, anything else "method not found", since the
/// client declares no capabilities). Only the deadline bounds the wait.
fn read_response_for_id(
    stdin: &mut impl Write,
    rx: &Receiver<Result<Option<String>, String>>,
    expected_id: u64,
    deadline: Instant,
) -> Result<Value, String> {
    loop {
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
                // Server-to-client requests (`ping`, `roots/list`, ...) carry a `method` and
                // use their own id space, so an id match alone does not make a response.
                if let Some(method) = val.get("method").and_then(Value::as_str) {
                    if let Some(id) = val.get("id").filter(|id| !id.is_null()) {
                        let reply = if method == "ping" {
                            json!({ "jsonrpc": "2.0", "id": id, "result": {} })
                        } else {
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": {
                                    "code": -32601,
                                    "message": format!("Method not found: {method}")
                                }
                            })
                        };
                        send_json_line(stdin, &reply)?;
                    }
                    continue;
                }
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
}

/// Splits a `--stdio` command line into program and arguments (no expansion, no globbing).
///
/// - Whitespace separates words; inside `'...'` every character is literal.
/// - Quoted empty strings (`''`, `""`) are kept as empty arguments.
/// - On Unix, backslashes follow `sh`: outside quotes `\` escapes the next character, inside
///   `"..."` it only escapes `"`, `\`, `$`, and `` ` ``.
/// - On Windows, where `\` is the path separator, a backslash only escapes a quote character,
///   so `C:\Users\me\server.exe` and `\\host\share` work unquoted.
pub fn split_command_line(input: &str) -> Result<Vec<String>, String> {
    split_command_line_with(input, !cfg!(windows))
}

fn split_command_line_with(input: &str, posix_backslash: bool) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    // True once the current word has started, even if it is still empty (`''`).
    let mut in_word = false;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '\'' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(c) => current.push(c),
                        None => return Err("unclosed quote in --stdio command".to_string()),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.peek() {
                            Some(&next @ ('"' | '\\' | '$' | '`'))
                                if posix_backslash || next == '"' =>
                            {
                                current.push(next);
                                chars.next();
                            }
                            _ => current.push('\\'),
                        },
                        Some(c) => current.push(c),
                        None => return Err("unclosed quote in --stdio command".to_string()),
                    }
                }
            }
            '\\' => {
                in_word = true;
                match chars.peek() {
                    Some(&next) if posix_backslash || matches!(next, '"' | '\'') => {
                        current.push(next);
                        chars.next();
                    }
                    _ => current.push('\\'),
                }
            }
            c if c.is_whitespace() => {
                if in_word {
                    tokens.push(std::mem::take(&mut current));
                    in_word = false;
                }
            }
            c => {
                in_word = true;
                current.push(c);
            }
        }
    }
    if in_word {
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
    fn splitter_follows_posix_quoting() {
        let split = |s: &str| split_command_line_with(s, true).unwrap();
        // Backslashes are literal inside double quotes unless they escape `"`, `\`, `$`, `` ` ``.
        assert_eq!(
            split(r#"node "C:\Users\me\server.js" --name "say \"hi\"""#),
            ["node", r"C:\Users\me\server.js", "--name", r#"say "hi""#]
        );
        // Quoted empty arguments survive; adjacent quoted parts join into one word.
        assert_eq!(
            split("srv '' --x=\"\" a'b'\"c\""),
            ["srv", "", "--x=", "abc"]
        );
        assert_eq!(split(r"a\ b 'it'\''s'"), ["a b", "it's"]);
        assert!(split_command_line_with("srv 'open", true).is_err());
        assert!(split("   ").is_empty());
    }

    #[test]
    fn windows_splitting_keeps_backslashes_in_paths() {
        let split = |s: &str| split_command_line_with(s, false).unwrap();
        assert_eq!(
            split(r#"C:\a\target\mcp-vol.exe mcp \\host\share\x "D:\My Files\s.js" --q=\"hi\""#),
            [
                r"C:\a\target\mcp-vol.exe",
                "mcp",
                r"\\host\share\x",
                r"D:\My Files\s.js",
                r#"--q="hi""#
            ]
        );
        assert_eq!(split(r"'it'\''s'"), ["it's"]);
    }

    #[test]
    fn mcp_client_config_commands_round_trip_through_the_splitter() {
        let args = [
            "",
            "plain",
            "with space",
            r"C:\Program Files\srv\index.js",
            r"C:\srv\index.js",
            "it's",
            r#"say "hi""#,
            "tab\there",
            r"trailing\",
            "--opt=$HOME",
        ];
        let cfg = json!({ "mcpServers": { "s": { "command": "node", "args": args } } });
        let launches = mcp_vol::parse_mcp_client_config(&cfg.to_string()).unwrap();
        let cmd = launches[0].stdio_command.as_deref().unwrap();
        for posix in [true, false] {
            let parts = split_command_line_with(cmd, posix).unwrap();
            assert_eq!(parts[0], "node");
            assert_eq!(&parts[1..], &args[..]);
        }
    }

    #[test]
    fn windows_launcher_lookup_finds_cmd_shims_only_for_bare_names() {
        let dirs = [
            std::path::PathBuf::from("/bin"),
            std::path::PathBuf::from("/nodejs"),
        ];
        let exists = |p: &std::path::Path| p == std::path::Path::new("/nodejs/npx.cmd");
        assert_eq!(
            find_windows_launcher("npx", &dirs, ".COM;.EXE;.BAT;.CMD", exists),
            Some(std::path::PathBuf::from("/nodejs/npx.cmd"))
        );
        assert_eq!(
            find_windows_launcher("npx.cmd", &dirs, ".CMD", exists),
            None
        );
        assert_eq!(
            find_windows_launcher(r"C:\x\npx", &dirs, ".CMD", exists),
            None
        );
        assert_eq!(
            find_windows_launcher("node", &dirs, ".EXE;.CMD", exists),
            None
        );
    }

    #[test]
    fn server_requests_with_a_colliding_id_are_not_taken_as_responses() {
        let (tx, rx) = mpsc::channel::<Result<Option<String>, String>>();
        for line in [
            r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":{}}"#,
        ] {
            tx.send(Ok(Some(format!("{line}\n")))).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let resp = read_response_for_id(&mut Vec::new(), &rx, 1, deadline).unwrap();
        assert!(resp.get("method").is_none());
        assert_eq!(resp["result"], json!({}));
    }

    #[test]
    fn server_requests_are_answered_while_waiting() {
        let (tx, rx) = mpsc::channel::<Result<Option<String>, String>>();
        for line in [
            r#"{"jsonrpc":"2.0","id":"p1","method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":7,"method":"roots/list"}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/message","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":{}}"#,
        ] {
            tx.send(Ok(Some(format!("{line}\n")))).unwrap();
        }
        let mut written = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        read_response_for_id(&mut written, &rx, 1, deadline).unwrap();
        let replies: Vec<Value> = String::from_utf8(written)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(
            replies,
            [
                json!({"jsonrpc":"2.0","id":"p1","result":{}}),
                json!({"jsonrpc":"2.0","id":7,"error":{"code":-32601,"message":"Method not found: roots/list"}}),
            ]
        );
    }

    #[test]
    fn many_log_lines_before_the_response_are_skipped_until_the_deadline() {
        let (tx, rx) = mpsc::channel::<Result<Option<String>, String>>();
        for i in 0..2500 {
            tx.send(Ok(Some(format!("log line {i}\n")))).unwrap();
        }
        tx.send(Ok(Some(
            r#"{"jsonrpc":"2.0","id":1,"result":{}}"#.to_string() + "\n",
        )))
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        assert!(read_response_for_id(&mut Vec::new(), &rx, 1, deadline).is_ok());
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
