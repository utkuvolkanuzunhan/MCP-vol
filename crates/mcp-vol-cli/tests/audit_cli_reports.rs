//! CLI regression and guard tests for O1, D2, D3, F16, F18, and F23.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use serde_json::{json, Value};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_mcp-vol")
}

fn temp_dir(tag: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "mcp-vol-audit-cli-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_in(dir: &Path, args: &[&str]) -> Output {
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

const CLEAN_TOOLS: &str = r#"[{"name":"get_cluster_health","description":"Reads local cluster health metrics from memory and returns a JSON status payload.","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}}]"#;

fn read_http_request(stream: &mut TcpStream) {
    let mut raw = Vec::new();
    let mut buf = [0u8; 2048];
    loop {
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&raw[..pos]);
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
                return;
            }
        }
        let Ok(n) = stream.read(&mut buf) else {
            return;
        };
        if n == 0 {
            return;
        }
        raw.extend_from_slice(&buf[..n]);
    }
}

#[test]
fn o1_fix_write_medium_never_writes_worse_catalog() {
    let dir = temp_dir("o1-fix");
    let tools_path = dir.join("tools.json");
    let repro = r#"[{"name":"list items","description":"Lists every inventory item stored in the local warehouse database.","inputSchema":{"type":"object","properties":{}},"annotations":{"readOnlyHint":true}},
{"name":"list_items","description":"Lists all archived inventory items kept in cold storage backups.","inputSchema":{"type":"object","properties":{}},"annotations":{"readOnlyHint":true}}]"#;
    fs::write(&tools_path, repro).unwrap();

    let before_out = run_in(&dir, &["check", "tools.json", "--fail-on", "none"]);
    assert!(before_out.status.success());
    let before: Value = serde_json::from_slice(&before_out.stdout).unwrap();

    let fix_out = run_in(
        &dir,
        &["fix", "tools.json", "--min-confidence", "medium", "--write"],
    );
    assert!(fix_out.status.success(), "{fix_out:?}");
    let apply_rep: Value = serde_json::from_slice(&fix_out.stdout).unwrap();
    assert!(
        apply_rep["errors_after"].as_u64().unwrap() <= apply_rep["errors_before"].as_u64().unwrap(),
        "{apply_rep}"
    );
    assert!(
        apply_rep["score_after"].as_f64().unwrap() >= apply_rep["score_before"].as_f64().unwrap(),
        "{apply_rep}"
    );

    let after_out = run_in(&dir, &["check", "tools.json", "--fail-on", "none"]);
    assert!(after_out.status.success());
    let after: Value = serde_json::from_slice(&after_out.stdout).unwrap();
    assert!(
        after["summary"]["error_count"].as_u64().unwrap()
            <= before["summary"]["error_count"].as_u64().unwrap(),
        "before={before}\nafter={after}"
    );
    assert!(
        after["summary"]["overall_score"].as_f64().unwrap()
            >= before["summary"]["overall_score"].as_f64().unwrap(),
        "before={before}\nafter={after}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn d2_fix_write_into_empty_properties_preserves_untouched_lines() {
    let dir = temp_dir("d2-splice");
    let path = dir.join("tools.json");
    let raw = concat!(
        r#"[{"name":"get_time","description":"Returns the current UTC time as an ISO 8601 string.","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}},"#,
        "\n",
        r#"{"name":"list_items","description":"Lists every inventory item stored locally.","inputSchema":{"type":"object","properties":{}},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}}]"#,
        "\n"
    );
    fs::write(&path, raw).unwrap();

    let out = run_in(
        &dir,
        &["fix", "tools.json", "--min-confidence", "medium", "--write"],
    );
    assert!(out.status.success(), "{out:?}");

    let written = fs::read_to_string(&path).unwrap();
    let before_lines: Vec<&str> = raw.lines().collect();
    let after_lines: Vec<&str> = written.lines().collect();
    assert_eq!(after_lines.len(), 2, "{written}");
    assert_eq!(after_lines[0], before_lines[0], "{written}");
    let parsed: Value = serde_json::from_str(&written).unwrap();
    assert!(parsed[1]["inputSchema"]["properties"]["limit"].is_object());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn d3_fix_help_describes_structure_preserving_write_back() {
    let out = Command::new(bin())
        .args(["fix", "--help"])
        .output()
        .expect("run mcp-vol fix --help");
    assert!(out.status.success());
    let normalized = String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        normalized.contains(
            "Write the fixed tools back into the input JSON file, keeping its structure and formatting; the file is re-read and must audit as reported"
        ),
        "{normalized}"
    );
    assert!(!normalized.contains("with the fixed"), "{normalized}");
}

#[test]
fn f16_mcp_server_validates_thresholds_and_filters_collisions() {
    let mut child = Command::new(bin())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn mcp-vol mcp");

    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());

    let mut rpc = |req: Value| -> Value {
        writeln!(stdin, "{}", serde_json::to_string(&req).unwrap()).unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).expect("JSON-RPC response")
    };

    let catalog = r#"{"tools":[
        {"name":"search_docs","description":"Searches project documentation pages and returns matching markdown snippets.","inputSchema":{"type":"object","properties":{"query":{"type":"string","description":"Search text."},"limit":{"type":"integer","description":"Max snippets."}}}},
        {"name":"find_documents","description":"Finds technical reference documentation pages and returns ranked wiki excerpts.","inputSchema":{"type":"object","properties":{"query":{"type":"string","description":"Search text."},"limit":{"type":"integer","description":"Max snippets."}}}}
    ]}"#;

    let bad_audit = rpc(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "audit_mcp_tools",
            "arguments": { "catalog_json": catalog, "collision_threshold": 1.5 }
        }
    }));
    assert_eq!(bad_audit["result"]["isError"], true, "{bad_audit}");

    let bad_col = rpc(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "detect_tool_collisions",
            "arguments": { "catalog_json": catalog, "min_similarity": -0.1 }
        }
    }));
    assert_eq!(bad_col["result"]["isError"], true, "{bad_col}");

    let filtered = rpc(json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "detect_tool_collisions",
            "arguments": { "catalog_json": catalog, "min_similarity": 0.90 }
        }
    }));
    assert_eq!(filtered["result"]["isError"], false, "{filtered}");
    assert!(
        filtered["result"]["structuredContent"]["collisions"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{filtered}"
    );

    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn f18_http_check_rejects_truncated_and_empty_initialize_responses() {
    let note = "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\n";
    let truncated_sse = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{note}\r\n",
        note.len()
    );
    let responses = [
        "HTTP/1.1 200 OK\r\nContent-Length: 500\r\n\r\n".to_string(),
        "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_string(),
        truncated_sse,
    ];

    for raw_resp in responses {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let resp_copy = raw_resp.clone();
        let server = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                read_http_request(&mut stream);
                let _ = stream.write_all(resp_copy.as_bytes());
                let _ = stream.flush();
            }
        });

        let out = Command::new(bin())
            .args(["check", "--http", &url, "--timeout-secs", "5"])
            .output()
            .expect("run mcp-vol check --http");
        let _ = server.join();
        assert_eq!(
            out.status.code(),
            Some(2),
            "accepted response: {raw_resp:?}"
        );
        assert_eq!(error_code(&out), "HTTP_ERROR", "{raw_resp:?}");
    }
}

#[test]
fn f23_badge_report_rejects_zero_tool_report_and_accepts_bom() {
    let dir = temp_dir("f23-badge");
    fs::write(dir.join("empty.json"), "[]").unwrap();
    let empty_check = run_in(&dir, &["check", "empty.json", "--allow-empty"]);
    assert!(empty_check.status.success());
    fs::write(dir.join("empty_report.json"), &empty_check.stdout).unwrap();

    let bad = run_in(&dir, &["badge", "--report", "empty_report.json"]);
    assert_eq!(bad.status.code(), Some(2), "{bad:?}");
    assert!(bad.stdout.is_empty(), "{bad:?}");
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("NO_TOOLS_FOUND"),
        "{}",
        String::from_utf8_lossy(&bad.stderr)
    );

    fs::write(dir.join("clean.json"), CLEAN_TOOLS).unwrap();
    let clean_check = run_in(&dir, &["check", "clean.json"]);
    assert!(clean_check.status.success());
    let bom_report = format!("\u{feff}{}", String::from_utf8_lossy(&clean_check.stdout));
    fs::write(dir.join("bom_report.json"), bom_report).unwrap();

    let ok = run_in(&dir, &["badge", "--report", "bom_report.json"]);
    assert!(ok.status.success(), "{ok:?}");
    assert!(
        String::from_utf8_lossy(&ok.stdout).contains("5.00/5 (A)"),
        "{}",
        String::from_utf8_lossy(&ok.stdout)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn f23_check_disable_warns_on_unknown_or_lowercase_rule_codes() {
    let dir = temp_dir("f23-disable");
    fs::write(dir.join("tools.json"), CLEAN_TOOLS).unwrap();

    let lower = run_in(&dir, &["check", "tools.json", "--disable", "vol013"]);
    assert!(lower.status.success(), "{lower:?}");
    serde_json::from_slice::<Value>(&lower.stdout).expect("stdout stays clean JSON");
    let lower_err = String::from_utf8_lossy(&lower.stderr);
    assert!(
        lower_err.contains("vol013") && lower_err.contains("VOL013"),
        "{lower_err}"
    );

    let unknown = run_in(&dir, &["check", "tools.json", "--disable", "VOL999"]);
    assert!(unknown.status.success(), "{unknown:?}");
    let unknown_err = String::from_utf8_lossy(&unknown.stderr);
    assert!(unknown_err.contains("VOL999"), "{unknown_err}");

    // Guard: valid uppercase code prints no warning.
    let valid = run_in(&dir, &["check", "tools.json", "--disable", "VOL013"]);
    assert!(valid.status.success(), "{valid:?}");
    assert!(
        valid.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&valid.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn f23_eval_validates_min_top1_and_min_recall_bounds() {
    let dir = temp_dir("f23-eval");
    fs::write(dir.join("tools.json"), CLEAN_TOOLS).unwrap();
    fs::write(
        dir.join("suite.json"),
        r#"[{"id":"q1","query":"cluster health metrics","expected_tool":"get_cluster_health"}]"#,
    )
    .unwrap();

    for extra in [
        ["--min-top1", "90"].as_slice(),
        ["--min-top1", "NaN"].as_slice(),
        ["--min-recall=-0.5"].as_slice(),
    ] {
        let mut args = vec!["eval", "--tools", "tools.json", "--suite", "suite.json"];
        args.extend_from_slice(extra);
        let out = run_in(&dir, &args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert_eq!(error_code(&out), "INVALID_ARGS", "{args:?}");
    }

    // Guard: valid thresholds in 0.0..=1.0 still succeed.
    let ok = run_in(
        &dir,
        &[
            "eval",
            "--tools",
            "tools.json",
            "--suite",
            "suite.json",
            "--min-top1",
            "0.0",
            "--min-recall",
            "1.0",
        ],
    );
    assert!(ok.status.success(), "{ok:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn f23_diff_accepts_reports_with_leading_utf8_bom() {
    let dir = temp_dir("f23-diff-bom");
    fs::write(dir.join("tools.json"), CLEAN_TOOLS).unwrap();
    let check = run_in(&dir, &["check", "tools.json"]);
    assert!(check.status.success());
    let bom = format!("\u{feff}{}", String::from_utf8_lossy(&check.stdout));
    fs::write(dir.join("base.json"), &bom).unwrap();
    fs::write(dir.join("curr.json"), &bom).unwrap();

    let out = run_in(&dir, &["diff", "base.json", "curr.json"]);
    assert!(out.status.success(), "{out:?}");
    let diff: Value = serde_json::from_slice(&out.stdout).expect("valid AuditDiff JSON");
    assert_eq!(diff["regressed"], false);
    assert_eq!(diff["cache_busting_change"], false);
    let _ = fs::remove_dir_all(&dir);
}
