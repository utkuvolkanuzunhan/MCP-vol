//! Regression tests for CLI and transport defects found in the November 2026 audits:
//! empty catalogs, config typos, threshold validation, HTTP deadlines, and header scoping.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_mcp-vol")
}

fn temp_dir(tag: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "mcp-vol-fix-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

const CLEAN_TOOLS: &str = r#"[{"name":"get_cluster_health","description":"Reads local cluster health metrics from memory and returns a JSON status payload.","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}}]"#;

fn run_in(dir: &PathBuf, args: &[&str]) -> Output {
    Command::new(bin())
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run mcp-vol")
}

fn error_code(output: &Output) -> String {
    let err: Value = serde_json::from_slice(&output.stderr).unwrap_or_else(|_| {
        panic!(
            "expected JSON error envelope, got stderr={}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    err["error"]["code"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

#[test]
fn check_rejects_an_empty_catalog_unless_allowed() {
    let dir = temp_dir("empty-check");
    fs::write(dir.join("tools.json"), "[]").unwrap();
    let out = run_in(&dir, &["check", "tools.json"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(error_code(&out), "NO_TOOLS_FOUND");

    let allowed = run_in(&dir, &["check", "tools.json", "--allow-empty"]);
    assert!(allowed.status.success(), "{allowed:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn badge_never_prints_an_a_for_an_empty_scan_or_catalog() {
    let dir = temp_dir("empty-badge");
    fs::write(
        dir.join("util.ts"),
        "export const add = (a: number) => a;\n",
    )
    .unwrap();
    fs::write(dir.join("tools.json"), "[]").unwrap();
    for args in [
        ["badge", "--scan", "."].as_slice(),
        ["badge", "tools.json"].as_slice(),
    ] {
        let out = run_in(&dir, args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{args:?} printed a badge");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("NO_TOOLS_FOUND"), "{stderr}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn unknown_config_keys_and_rule_codes_warn_instead_of_being_ignored_silently() {
    let dir = temp_dir("config-typo");
    fs::write(dir.join("tools.json"), CLEAN_TOOLS).unwrap();
    fs::write(
        dir.join(".mcp-vol.json"),
        r#"{"disable_rules":["VOL007"],"disabled_rules":["vol013","VOL999"]}"#,
    )
    .unwrap();
    let out = run_in(&dir, &["check", "tools.json"]);
    // Still audits (a typo must not break CI), but says what was ignored.
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice::<Value>(&out.stdout).expect("stdout stays a clean JSON report");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("`disable_rules`"), "{stderr}");
    assert!(stderr.contains("`disabled_rules`"), "{stderr}");
    assert!(stderr.contains("`vol013`"), "{stderr}");
    assert!(stderr.contains("`VOL999`"), "{stderr}");

    // A clean config prints nothing.
    fs::write(
        dir.join(".mcp-vol.json"),
        r#"{"disabled_rules":["VOL013"]}"#,
    )
    .unwrap();
    let out = run_in(&dir, &["check", "tools.json"]);
    assert!(out.status.success());
    assert!(
        out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn out_of_range_thresholds_are_rejected() {
    let dir = temp_dir("thresholds");
    fs::write(dir.join("tools.json"), CLEAN_TOOLS).unwrap();
    let out = run_in(&dir, &["check", "tools.json", "--collision-threshold", "7"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(error_code(&out), "INVALID_ARGS");

    fs::write(
        dir.join(".mcp-vol.json"),
        r#"{"sibling_disambiguation_threshold":-0.5}"#,
    )
    .unwrap();
    let out = run_in(&dir, &["check", "tools.json"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(error_code(&out), "INVALID_CONFIG");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn invalid_header_errors_do_not_echo_the_secret_value() {
    let out = Command::new(bin())
        .args([
            "check",
            "--http",
            "http://127.0.0.1:9/mcp",
            "--header",
            "sk-live-SECRET123",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("SECRET123"), "{stderr}");
}

// ---------- Mock Streamable HTTP server ----------

/// Reads one HTTP request (headers + `Content-Length` body); returns `(head, body)`.
fn read_request(stream: &mut TcpStream) -> Option<(String, Value)> {
    let mut raw = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&raw[..pos]).into_owned();
            let len = head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.trim()
                        .eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);
            if raw.len() >= pos + 4 + len {
                let body = serde_json::from_slice(&raw[pos + 4..pos + 4 + len]).ok()?;
                return Some((head, body));
            }
        }
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        raw.extend_from_slice(&chunk[..n]);
    }
}

fn json_rpc_result(id: &Value, method: &str) -> Value {
    let result = match method {
        "initialize" => json!({
            "protocolVersion": "2025-03-26",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "mock", "version": "0" }
        }),
        _ => json!({ "tools": serde_json::from_str::<Value>(CLEAN_TOOLS).unwrap() }),
    };
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// How the mock answers JSON-RPC requests that carry an `id`.
#[derive(Clone, Copy)]
enum Style {
    /// `Content-Length` JSON, then the socket stays open (ignores `Connection: close`).
    KeepAliveJson,
    /// SSE response event, then `: ping` keep-alives with the stream left open.
    OpenSse,
    /// SSE keep-alives only, never a response.
    TrickleForever,
}

/// Serves `connections` requests; returns every request head it saw.
///
/// The receiver yields the instant the first connection was accepted, so timing assertions
/// measure the client's HTTP work and not process start-up on a loaded machine.
fn spawn_mock(
    style: Style,
    connections: usize,
) -> (
    String,
    thread::JoinHandle<Vec<String>>,
    mpsc::Receiver<Instant>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let (first_accept, first_accept_rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        let mut heads = Vec::new();
        let mut open = Vec::new();
        for _ in 0..connections {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            if heads.is_empty() && open.is_empty() {
                let _ = first_accept.send(Instant::now());
            }
            let Some((head, body)) = read_request(&mut stream) else {
                break;
            };
            heads.push(head);
            let method = body["method"].as_str().unwrap_or_default().to_string();
            if body.get("id").is_none() {
                let _ = stream.write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n");
                open.push(stream);
                continue;
            }
            let payload = json_rpc_result(&body["id"], &method).to_string();
            match style {
                Style::KeepAliveJson => {
                    let _ = stream.write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
                            payload.len()
                        )
                        .as_bytes(),
                    );
                    open.push(stream);
                }
                Style::OpenSse | Style::TrickleForever => {
                    let mut s = stream;
                    thread::spawn(move || {
                        let _ = s.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n",
                        );
                        if matches!(style, Style::OpenSse) {
                            let _ = s.write_all(
                                format!("event: message\ndata: {payload}\n\n").as_bytes(),
                            );
                        }
                        for _ in 0..200 {
                            if s.write_all(b": ping\n\n").is_err() {
                                break;
                            }
                            thread::sleep(Duration::from_millis(100));
                        }
                    });
                }
            }
        }
        thread::sleep(Duration::from_millis(200));
        drop(open);
        heads
    });
    (url, handle, first_accept_rx)
}

/// Time from the mock's first accepted connection to `finished`.
fn since_first_accept(first_accept: &mpsc::Receiver<Instant>, finished: Instant) -> Duration {
    let first = first_accept
        .recv_timeout(Duration::ZERO)
        .expect("the client never connected to the mock server");
    finished.saturating_duration_since(first)
}

#[test]
fn http_responses_complete_without_waiting_for_the_server_to_close() {
    for style in [Style::KeepAliveJson, Style::OpenSse] {
        let (url, server, first_accept) = spawn_mock(style, 3);
        let out = Command::new(bin())
            .args(["check", "--http", &url, "--timeout-secs", "8"])
            .output()
            .unwrap();
        let elapsed = since_first_accept(&first_accept, Instant::now());
        assert!(
            out.status.success(),
            "stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(elapsed < Duration::from_secs(5), "took {elapsed:?}");
        let heads = server.join().unwrap();
        assert_eq!(heads.len(), 3);
    }
}

#[test]
fn http_timeout_is_a_wall_clock_deadline() {
    let (url, _server, first_accept) = spawn_mock(Style::TrickleForever, 1);
    let out = Command::new(bin())
        .args(["check", "--http", &url, "--timeout-secs", "2"])
        .output()
        .unwrap();
    let elapsed = since_first_accept(&first_accept, Instant::now());
    assert_eq!(out.status.code(), Some(2));
    assert!(
        elapsed < Duration::from_secs(6),
        "a trickling server kept the client for {elapsed:?}"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("timed out"), "{stderr}");
}

#[test]
fn http_sends_the_negotiated_protocol_version_after_initialize() {
    let (url, server, _) = spawn_mock(Style::KeepAliveJson, 3);
    let out = Command::new(bin())
        .args(["check", "--http", &url])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let heads = server.join().unwrap();
    let has_version = |h: &str| {
        h.lines()
            .any(|l| l.eq_ignore_ascii_case("mcp-protocol-version: 2025-03-26"))
    };
    assert!(!has_version(&heads[0]), "initialize must not send it");
    assert!(heads[1..].iter().all(|h| has_version(h)), "{heads:#?}");
}

#[test]
fn compose_refuses_to_send_auth_headers_to_several_http_origins() {
    let first = TcpListener::bind("127.0.0.1:0").unwrap();
    let second = TcpListener::bind("127.0.0.1:0").unwrap();
    first.set_nonblocking(true).unwrap();
    second.set_nonblocking(true).unwrap();
    let a = format!("a=http://{}/mcp", first.local_addr().unwrap());
    let b = format!("b=http://{}/mcp", second.local_addr().unwrap());
    let out = Command::new(bin())
        .env("MCP_VOL_TEST_TOKEN", "tok-123")
        .args([
            "compose",
            "--server",
            &a,
            "--server",
            &b,
            "--bearer-token-env",
            "MCP_VOL_TEST_TOKEN",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert_eq!(error_code(&out), "INVALID_ARGS");
    // Nothing was sent anywhere.
    assert!(first.accept().is_err());
    assert!(second.accept().is_err());
}

#[test]
fn compose_still_sends_headers_when_all_http_servers_share_one_origin() {
    let (url, server, _) = spawn_mock(Style::KeepAliveJson, 3);
    let dir = temp_dir("compose-one-origin");
    fs::write(dir.join("local.json"), CLEAN_TOOLS).unwrap();
    let remote = format!("remote={url}");
    let out = Command::new(bin())
        .current_dir(&dir)
        .args([
            "compose",
            "--server",
            &remote,
            "--server",
            "local=local.json",
            "--header",
            "X-Api-Key: k1",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let heads = server.join().unwrap();
    assert!(heads.iter().all(|h| h.contains("X-Api-Key: k1")));
    let _ = fs::remove_dir_all(&dir);
}
