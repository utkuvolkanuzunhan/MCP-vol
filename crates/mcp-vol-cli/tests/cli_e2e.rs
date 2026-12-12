use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use serde_json::{json, Value};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_mcp-vol")
}

#[test]
fn self_audit_over_live_stdio_scores_perfect_5() {
    let cmd_str = format!("{} mcp", bin());
    let output = Command::new(bin())
        .args(["check", "--stdio", &cmd_str, "--fail-on", "info"])
        .output()
        .expect("run mcp-vol check --stdio");

    assert!(
        output.status.success(),
        "self-audit failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let report: Value = serde_json::from_slice(&output.stdout).expect("valid JSON");
    assert_eq!(report["summary"]["passed"], true);
    assert_eq!(report["summary"]["tool_count"], 7);
    assert_eq!(report["summary"]["overall_score"], 5.0);
    assert_eq!(report["summary"]["tier"], "A");
    assert_eq!(report["summary"]["error_count"], 0);
    assert_eq!(report["summary"]["warning_count"], 0);
    assert_eq!(report["summary"]["info_count"], 0);
}

#[test]
fn mcp_server_refuses_oversized_messages_and_keeps_serving() {
    let mut child = Command::new(bin())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn mcp-vol mcp");
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());

    // 17 MiB without a newline inside, then a normal ping on the next line.
    let writer = std::thread::spawn(move || {
        let chunk = vec![b'x'; 1024 * 1024];
        for _ in 0..17 {
            stdin.write_all(&chunk).unwrap();
        }
        stdin.write_all(b"\n").unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":9,"method":"ping"}}"#).unwrap();
        stdin.flush().unwrap();
        stdin
    });

    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let refused: Value = serde_json::from_str(&line).expect("error response");
    assert_eq!(refused["error"]["code"], -32600);
    line.clear();
    reader.read_line(&mut line).unwrap();
    let pong: Value = serde_json::from_str(&line).expect("ping response");
    assert_eq!(pong["id"], 9);
    assert_eq!(pong["result"], json!({}));

    drop(writer.join().unwrap());
    let _ = child.wait();
}

#[test]
fn mcp_server_handles_all_seven_tool_calls() {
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

    let init = rpc(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "0.1" } }
    }));
    assert_eq!(init["result"]["serverInfo"]["name"], "mcp-vol");

    // 1) get_vol_rule_catalog
    let rules = rpc(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": { "name": "get_vol_rule_catalog", "arguments": {} }
    }));
    assert_eq!(rules["result"]["isError"], false);
    assert_eq!(rules["result"]["structuredContent"]["rule_count"], 24);

    // 2) audit_mcp_tools
    let sample_catalog = r#"{"tools":[{"name":"search","description":"Search docs","inputSchema":{"type":"object","properties":{"q":{"type":"string"}}}},{"name":"find_docs","description":"Find docs","inputSchema":{"type":"object","properties":{"q":{"type":"string"}}}}]}"#;
    let audit = rpc(json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": { "name": "audit_mcp_tools", "arguments": { "catalog_json": sample_catalog } }
    }));
    assert_eq!(audit["result"]["isError"], false);
    assert_eq!(
        audit["result"]["structuredContent"]["summary"]["passed"],
        false
    );

    // 3) generate_repair_plan
    let plan = rpc(json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": { "name": "generate_repair_plan", "arguments": { "catalog_json": sample_catalog } }
    }));
    assert_eq!(plan["result"]["isError"], false);
    assert_eq!(plan["result"]["structuredContent"]["tools_to_fix"], 2);

    // 4) suggest_tool_patches
    let patches = rpc(json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "tools/call",
        "params": { "name": "suggest_tool_patches", "arguments": { "catalog_json": sample_catalog } }
    }));
    assert_eq!(patches["result"]["isError"], false);
    assert!(
        patches["result"]["structuredContent"]["patch_count"]
            .as_u64()
            .unwrap()
            >= 2
    );

    // 5) detect_tool_collisions
    let collisions = rpc(json!({
        "jsonrpc": "2.0",
        "id": 6,
        "method": "tools/call",
        "params": { "name": "detect_tool_collisions", "arguments": { "catalog_json": sample_catalog } }
    }));
    assert_eq!(collisions["result"]["isError"], false);
    assert!(!collisions["result"]["structuredContent"]["collisions"]
        .as_array()
        .unwrap()
        .is_empty());

    // 6) benchmark_tool_routing (hybrid ranker)
    let suite_json = r#"[{"id":"c1","query":"find docs","expected_tool":"find_docs"}]"#;
    let bench = rpc(json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "tools/call",
        "params": {
            "name": "benchmark_tool_routing",
            "arguments": {
                "catalog_json": sample_catalog,
                "eval_suite_json": suite_json,
                "ranker": "hybrid",
                "top_k": 2
            }
        }
    }));
    assert_eq!(bench["result"]["isError"], false);
    assert_eq!(bench["result"]["structuredContent"]["total_cases"], 1);

    // 7) compose_mcp_catalogs
    let servers_json = serde_json::to_string(&json!({
        "github": [{"name": "create_issue", "description": "Creates a GitHub issue and returns JSON.", "inputSchema": {"type": "object"}}],
        "gitlab": [{"name": "create_issue", "description": "Creates a GitLab issue and returns JSON.", "inputSchema": {"type": "object"}}]
    }))
    .unwrap();
    let composed = rpc(json!({
        "jsonrpc": "2.0",
        "id": 8,
        "method": "tools/call",
        "params": {
            "name": "compose_mcp_catalogs",
            "arguments": { "servers_json": servers_json }
        }
    }));
    assert_eq!(composed["result"]["isError"], false);
    assert_eq!(
        composed["result"]["structuredContent"]["cross_server_exact_duplicates"],
        1
    );

    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn cli_check_sarif_markdown_plan_eval_diff_and_rules_work() {
    let rules_out = Command::new(bin())
        .args(["rules", "--format", "json"])
        .output()
        .expect("run mcp-vol rules");
    assert!(rules_out.status.success());
    let rules: Value = serde_json::from_slice(&rules_out.stdout).unwrap();
    assert_eq!(rules.as_array().unwrap().len(), 24);

    // SARIF via stdin
    let mut child = Command::new(bin())
        .args(["check", "-", "--format", "sarif"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("run mcp-vol check -");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"[{"name":"broken","inputSchema":{"type":"object"}}]"#)
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let sarif: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(sarif["version"], "2.1.0");
    assert_eq!(sarif["runs"][0]["results"][0]["ruleId"], "VOL001");

    // Plan + Markdown output via temp files
    let tmp = std::env::temp_dir().join("mcp_vol_cli_e2e");
    let _ = fs::create_dir_all(&tmp);
    let base_tools = tmp.join("base.json");
    let curr_tools = tmp.join("curr.json");
    let base_rep = tmp.join("base_rep.json");
    let curr_rep = tmp.join("curr_rep.json");
    let suite_file = tmp.join("suite.json");

    fs::write(
        &base_tools,
        r#"[{"name":"get_status","description":"Reads cluster health status from memory.","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}}]"#,
    )
    .unwrap();
    fs::write(
        &curr_tools,
        r#"[{"name":"get_status","inputSchema":{"type":"object"}}]"#,
    )
    .unwrap();
    fs::write(
        &suite_file,
        r#"[{"id":"q1","query":"cluster health status","expected_tool":"get_status"}]"#,
    )
    .unwrap();

    // Plan command
    let plan_out = Command::new(bin())
        .args(["plan", curr_tools.to_str().unwrap(), "--format", "markdown"])
        .output()
        .unwrap();
    assert!(plan_out.status.success());
    assert!(String::from_utf8_lossy(&plan_out.stdout).contains("Prioritized Repair Plan"));

    // Eval with --ranker hybrid --format markdown
    let eval_out = Command::new(bin())
        .args([
            "eval",
            "--tools",
            base_tools.to_str().unwrap(),
            "--suite",
            suite_file.to_str().unwrap(),
            "--ranker",
            "hybrid",
            "--min-top1",
            "1.0",
            "--format",
            "markdown",
        ])
        .output()
        .unwrap();
    assert!(eval_out.status.success());
    assert!(String::from_utf8_lossy(&eval_out.stdout).contains("100.0%"));

    // Generate reports and run `mcp-vol diff --fail-on-regression`
    let b = Command::new(bin())
        .args(["check", base_tools.to_str().unwrap(), "--fail-on", "none"])
        .output()
        .unwrap();
    let c = Command::new(bin())
        .args(["check", curr_tools.to_str().unwrap(), "--fail-on", "none"])
        .output()
        .unwrap();
    fs::write(&base_rep, &b.stdout).unwrap();
    fs::write(&curr_rep, &c.stdout).unwrap();

    let diff_out = Command::new(bin())
        .args([
            "diff",
            base_rep.to_str().unwrap(),
            curr_rep.to_str().unwrap(),
            "--fail-on-regression",
            "--format",
            "markdown",
        ])
        .output()
        .unwrap();
    assert_eq!(diff_out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&diff_out.stdout).contains("REGRESSED"));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn diff_fail_on_drift_catches_a_changed_tool_with_an_unchanged_score() {
    let tmp = std::env::temp_dir().join(format!("mcp-vol-drift-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    let tool = |desc: &str| {
        json!({"tools": [{
            "name": "get_status",
            "description": desc,
            "inputSchema": {"type": "object"},
            "annotations": {"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}
        }]})
    };
    let report_for = |name: &str, catalog: &Value| {
        let tools = tmp.join(format!("{name}_tools.json"));
        fs::write(&tools, catalog.to_string()).unwrap();
        let out = Command::new(bin())
            .args(["check", tools.to_str().unwrap(), "--fail-on", "none"])
            .output()
            .unwrap();
        let report = tmp.join(format!("{name}.json"));
        fs::write(&report, &out.stdout).unwrap();
        report
    };
    let base = report_for(
        "base",
        &tool("Reads the local cluster status and returns it as JSON."),
    );
    let same = report_for(
        "same",
        &tool("Reads the local cluster status and returns it as JSON."),
    );
    // Same length and quality, different wording: the score does not move, the definition does.
    let changed = report_for(
        "changed",
        &tool("Reads the local cluster health and returns it as JSON."),
    );
    let diff = |curr: &std::path::Path, flag: &str| {
        Command::new(bin())
            .args([
                "diff",
                base.to_str().unwrap(),
                curr.to_str().unwrap(),
                flag,
                "--format",
                "text",
            ])
            .output()
            .unwrap()
            .status
            .code()
    };
    assert_eq!(diff(&changed, "--fail-on-regression"), Some(0));
    assert_eq!(diff(&changed, "--fail-on-drift"), Some(1));
    assert_eq!(diff(&same, "--fail-on-drift"), Some(0));
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn cli_patch_schema_compact_max_findings_and_json_errors() {
    // 1) `mcp-vol schema` for every target
    for target in [
        "audit", "eval", "diff", "plan", "patch", "apply", "compose", "scan", "compare", "config",
    ] {
        let out = Command::new(bin())
            .args(["schema", target])
            .output()
            .expect("run mcp-vol schema");
        assert!(out.status.success(), "schema {target} failed");
        let val: Value = serde_json::from_slice(&out.stdout).expect("valid schema JSON");
        assert_eq!(
            val["$schema"],
            "https://json-schema.org/draft/2020-12/schema"
        );
    }

    // 2) `mcp-vol check --compact --max-findings 1` via stdin
    let broken_payload = br#"[{"name":"delete_all","description":"Deletes all rows.","inputSchema":{"type":"object","properties":{"id":{"type":"string"}}},"outputSchema":{"type":"object"},"annotations":{"readOnlyHint":true,"destructiveHint":false}}]"#;
    let mut check_child = Command::new(bin())
        .args(["check", "-", "--compact", "--max-findings", "1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn check --compact");
    check_child
        .stdin
        .take()
        .unwrap()
        .write_all(broken_payload)
        .unwrap();
    let check_out = check_child.wait_with_output().unwrap();
    assert_eq!(check_out.status.code(), Some(1));
    let compact_str = String::from_utf8(check_out.stdout).unwrap();
    assert_eq!(
        compact_str.trim().lines().count(),
        1,
        "compact JSON must be single-line"
    );
    let check_json: Value = serde_json::from_str(&compact_str).unwrap();
    assert_eq!(check_json["findings"].as_array().unwrap().len(), 1);
    assert!(check_json["summary"]["error_count"].as_u64().unwrap() >= 2);

    // 3) `mcp-vol patch --compact` via stdin
    let mut patch_child = Command::new(bin())
        .args(["patch", "-", "--compact"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn patch --compact");
    patch_child
        .stdin
        .take()
        .unwrap()
        .write_all(broken_payload)
        .unwrap();
    let patch_out = patch_child.wait_with_output().unwrap();
    assert!(patch_out.status.success());
    let patch_str = String::from_utf8(patch_out.stdout).unwrap();
    assert_eq!(patch_str.trim().lines().count(), 1);
    let patch_json: Value = serde_json::from_str(&patch_str).unwrap();
    assert!(patch_json["patch_count"].as_u64().unwrap() >= 2);

    // 4) Structured JSON error envelope on stderr in JSON mode
    let err_out = Command::new(bin())
        .args(["check", "/nonexistent/mcp_vol_missing_catalog.json"])
        .output()
        .expect("run missing file check");
    assert_eq!(err_out.status.code(), Some(2));
    let err_json: Value = serde_json::from_slice(&err_out.stderr).expect("JSON stderr envelope");
    assert_eq!(err_json["error"]["code"], "IO_ERROR");
    assert!(!err_json["error"]["hint"].as_str().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn stdio_client_enforces_timeout_on_unresponsive_server() {
    let output = Command::new(bin())
        .args(["check", "--stdio", "sleep 10", "--timeout-secs", "1"])
        .output()
        .expect("run mcp-vol with timeout");

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    let err_json: Value = serde_json::from_str(&stderr)
        .unwrap_or_else(|_| panic!("expected JSON error on stderr, got: {stderr}"));
    assert_eq!(err_json["error"]["code"], "STDIO_TIMEOUT");
    assert!(
        err_json["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("timed out"),
        "expected timeout diagnostic, got: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn stdio_client_keeps_draining_stderr_of_chatty_servers() {
    // ~120 KB of log lines before the server starts. If mcp-vol stopped reading stderr after
    // its 4 KiB diagnostic buffer, the shell would die of SIGPIPE and the audit would fail.
    let cmd_str = format!(
        "sh -c 'i=0; while [ $i -lt 3000 ]; do echo \"log line $i with some padding text\" >&2; i=$((i+1)); done; exec {} mcp'",
        bin()
    );
    let output = Command::new(bin())
        .args(["check", "--stdio", &cmd_str, "--fail-on", "info"])
        .output()
        .expect("run mcp-vol check --stdio");
    assert!(
        output.status.success(),
        "chatty server audit failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("valid JSON");
    assert_eq!(report["summary"]["tool_count"], 7);
}

#[test]
fn cli_fix_and_gen_eval_end_to_end() {
    let tmp = std::env::temp_dir().join("mcp_vol_fix_gen_eval_e2e");
    let _ = fs::create_dir_all(&tmp);
    let tools_file = tmp.join("tools.json");
    let suite_file = tmp.join("generated_suite.json");

    fs::write(
        &tools_file,
        r#"{"tools":[{"name":"delete_cache","description":"Deletes build cache from disk.","inputSchema":{"type":"object"},"outputSchema":{"type":"object"},"annotations":{"readOnlyHint":true,"destructiveHint":false}},{"name":"list_builds","description":"Lists recent build records.","inputSchema":{"type":"object","properties":{"project":{"type":"string","description":"Project slug."}}}}]}"#,
    )
    .unwrap();

    // 1) `mcp-vol fix --write` invalid on stdin -> structured JSON INVALID_ARGS
    let bad_write = Command::new(bin())
        .args(["fix", "-", "--write"])
        .output()
        .expect("run invalid fix --write");
    assert_eq!(bad_write.status.code(), Some(2));
    let bad_err: Value = serde_json::from_slice(&bad_write.stderr).unwrap();
    assert_eq!(bad_err["error"]["code"], "INVALID_ARGS");

    // 2) `mcp-vol fix --min-confidence medium --write --compact` repairs file in-place
    let fix_out = Command::new(bin())
        .args([
            "fix",
            tools_file.to_str().unwrap(),
            "--min-confidence",
            "medium",
            "--write",
            "--compact",
        ])
        .output()
        .expect("run mcp-vol fix --write");
    assert!(fix_out.status.success());
    let fix_str = String::from_utf8(fix_out.stdout).unwrap();
    assert_eq!(fix_str.trim().lines().count(), 1);
    let fix_rep: Value = serde_json::from_str(&fix_str).unwrap();
    assert_eq!(fix_rep["errors_before"], 1);
    assert_eq!(fix_rep["errors_after"], 0);
    assert!(fix_rep["score_after"].as_f64().unwrap() > fix_rep["score_before"].as_f64().unwrap());

    // 3) Re-auditing the fixed file now passes with 0 errors
    let recheck = Command::new(bin())
        .args(["check", tools_file.to_str().unwrap(), "--fail-on", "error"])
        .output()
        .expect("recheck fixed file");
    assert!(recheck.status.success());

    // 4) `mcp-vol gen-eval --compact` synthesizes a runnable EvalSuite
    let gen_out = Command::new(bin())
        .args(["gen-eval", tools_file.to_str().unwrap(), "--compact"])
        .output()
        .expect("run mcp-vol gen-eval");
    assert!(gen_out.status.success());
    let gen_str = String::from_utf8(gen_out.stdout).unwrap();
    assert_eq!(gen_str.trim().lines().count(), 1);
    fs::write(&suite_file, &gen_str).unwrap();

    let eval_out = Command::new(bin())
        .args([
            "eval",
            "--tools",
            tools_file.to_str().unwrap(),
            "--suite",
            suite_file.to_str().unwrap(),
            "--min-top1",
            "1.0",
        ])
        .output()
        .expect("run eval on generated suite");
    assert!(eval_out.status.success());

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn cli_scan_compose_explain_compare_rankers_adversarial_and_init_e2e() {
    use std::path::PathBuf;

    let tmp = std::env::temp_dir().join("mcp_vol_v01_powerhouse_e2e");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    // 1) `mcp-vol scan <dir> --format sarif` with buggy Rust + clean TS + clean Python + clean Go
    let src_dir = tmp.join("src");
    fs::create_dir_all(&src_dir).unwrap();
    fs::write(
        src_dir.join("tools.rs"),
        r#"
#[tool(description = "")]
async fn missing_desc_rs() -> Result<String, String> { Ok(String::new()) }
"#,
    )
    .unwrap();
    fs::write(
        src_dir.join("tools.ts"),
        r#"
server.registerTool("ts_ping", {
  description: "Reads local service heartbeat and returns JSON status.",
  inputSchema: z.object({})
}, async () => ({}));
"#,
    )
    .unwrap();
    fs::write(
        src_dir.join("tools.py"),
        r#"
@mcp.tool()
def py_ping():
    """Reads Python worker heartbeat and returns JSON status."""
    return {}
"#,
    )
    .unwrap();
    fs::write(
        src_dir.join("tools.go"),
        r#"package main

var goPing = mcp.NewTool("go_ping",
	mcp.WithDescription("Reads Go worker heartbeat and returns JSON status."),
	mcp.WithReadOnlyHintAnnotation(true),
	mcp.WithDestructiveHintAnnotation(false),
)
"#,
    )
    .unwrap();

    let scan_sarif = Command::new(bin())
        .args(["scan", src_dir.to_str().unwrap(), "--format", "sarif"])
        .output()
        .expect("run mcp-vol scan --format sarif");
    assert_eq!(scan_sarif.status.code(), Some(1));
    let sarif: Value = serde_json::from_slice(&scan_sarif.stdout).expect("valid SARIF JSON");
    let results = sarif["runs"][0]["results"].as_array().unwrap();
    let vol001 = results
        .iter()
        .find(|r| r["ruleId"] == "VOL001")
        .expect("VOL001 in scan SARIF");
    assert!(
        vol001["locations"][0]["physicalLocation"]["artifactLocation"]["uri"]
            .as_str()
            .unwrap()
            .ends_with("tools.rs")
    );
    assert!(
        vol001["locations"][0]["physicalLocation"]["region"]["startLine"]
            .as_u64()
            .unwrap()
            >= 2
    );

    let scan_emit = Command::new(bin())
        .args([
            "scan",
            src_dir.to_str().unwrap(),
            "--emit-catalog",
            "--compact",
        ])
        .output()
        .expect("run mcp-vol scan --emit-catalog");
    assert!(scan_emit.status.success());
    let scan_json: Value = serde_json::from_slice(&scan_emit.stdout).unwrap();
    assert_eq!(scan_json["files_scanned"], 4);
    assert_eq!(scan_json["tools"].as_array().unwrap().len(), 4);

    // 2) `mcp-vol compose` on real official github + gitlab benchmark catalogs (8 exact duplicates!)
    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let gh = workspace_root.join("benchmarks/catalogs/github.json");
    let gl = workspace_root.join("benchmarks/catalogs/gitlab.json");

    let compose_json = Command::new(bin())
        .args([
            "compose",
            "--server",
            &format!("github={}", gh.display()),
            "--server",
            &format!("gitlab={}", gl.display()),
            "--fail-on-duplicates",
            "--compact",
        ])
        .output()
        .expect("run mcp-vol compose");
    assert_eq!(compose_json.status.code(), Some(1));
    let comp: Value = serde_json::from_slice(&compose_json.stdout).unwrap();
    assert_eq!(comp["cross_server_exact_duplicates"], 8);
    assert_eq!(comp["exact_duplicates_if_namespaced"], 0);

    let compose_md = Command::new(bin())
        .args([
            "compose",
            "--server",
            &format!("github={}", gh.display()),
            "--server",
            &format!("gitlab={}", gl.display()),
            "--format",
            "markdown",
        ])
        .output()
        .expect("run mcp-vol compose markdown");
    assert!(compose_md.status.success());
    assert!(String::from_utf8_lossy(&compose_md.stdout).contains("Multi-Server Composition"));

    // 3) `mcp-vol explain` on real github catalog
    let explain_out = Command::new(bin())
        .args([
            "explain",
            "--tools",
            gh.to_str().unwrap(),
            "--query",
            "create pull request review",
            "--top-k",
            "3",
            "--compact",
        ])
        .output()
        .expect("run mcp-vol explain");
    assert!(explain_out.status.success());
    let expl: Value = serde_json::from_slice(&explain_out.stdout).unwrap();
    assert_eq!(expl["candidates"].as_array().unwrap().len(), 3);

    // 4) `mcp-vol gen-eval --adversarial` + `mcp-vol compare-rankers`
    let adv_out = Command::new(bin())
        .args([
            "gen-eval",
            gh.to_str().unwrap(),
            "--adversarial",
            "--compact",
        ])
        .output()
        .expect("run mcp-vol gen-eval --adversarial");
    assert!(adv_out.status.success());
    let adv_suite = tmp.join("adv_suite.json");
    fs::write(&adv_suite, &adv_out.stdout).unwrap();

    let cmp_out = Command::new(bin())
        .args([
            "compare-rankers",
            "--tools",
            gh.to_str().unwrap(),
            "--suite",
            adv_suite.to_str().unwrap(),
            "--format",
            "markdown",
        ])
        .output()
        .expect("run mcp-vol compare-rankers");
    assert!(cmp_out.status.success());
    let cmp_md = String::from_utf8_lossy(&cmp_out.stdout);
    assert!(cmp_md.contains("Ranker Comparison"));
    assert!(cmp_md.contains("NDCG@"));

    // 5) `mcp-vol init --dir <tmp>/proj --rmcp`
    let proj_dir = tmp.join("proj");
    let init_out = Command::new(bin())
        .args(["init", "--dir", proj_dir.to_str().unwrap(), "--rmcp"])
        .output()
        .expect("run mcp-vol init");
    assert!(init_out.status.success());
    assert!(proj_dir.join(".mcp-vol.json").exists());
    assert!(proj_dir.join("tests/mcp_vol_gate.rs").exists());

    let _ = fs::remove_dir_all(&tmp);
}

/// Reads one HTTP/1.1 request (headers + `Content-Length` body) from a mock server socket.
fn read_http_request(stream: &mut std::net::TcpStream) -> String {
    use std::io::Read;

    let mut raw = Vec::new();
    let mut chunk = [0u8; 1024];
    let mut expected_total: Option<usize> = None;
    loop {
        let n = stream.read(&mut chunk).unwrap_or(0);
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..n]);
        if expected_total.is_none() {
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                let header_str = String::from_utf8_lossy(&raw[..pos]);
                let cl = header_str
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            v.trim().parse::<usize>().ok()
                        } else {
                            None
                        }
                    })
                    .unwrap_or(0);
                expected_total = Some(pos + 4 + cl);
            }
        }
        if let Some(total) = expected_total {
            if raw.len() >= total {
                break;
            }
        }
    }
    String::from_utf8_lossy(&raw).into_owned()
}

fn http_json_response(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    )
}

#[test]
fn cli_check_live_streamable_http_follows_tools_list_next_cursor() {
    use std::net::TcpListener;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral localhost port");
    let addr = listener.local_addr().unwrap();

    let tool = |name: &str, desc: &str| {
        json!({
            "name": name,
            "description": desc,
            "inputSchema": { "type": "object" },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false }
        })
    };

    let server_handle = thread::spawn(move || {
        let mut list_cursors: Vec<Value> = Vec::new();
        // initialize, notifications/initialized, tools/list page 1, tools/list page 2
        for _ in 0..4 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let req = read_http_request(&mut stream);
            let body_start = req.find("\r\n\r\n").map(|p| p + 4).unwrap_or(req.len());
            let rpc: Value = serde_json::from_str(&req[body_start..]).expect("JSON-RPC body");

            let response = match rpc["method"].as_str() {
                Some("initialize") => http_json_response(
                    r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"mock-http","version":"0.1.0"}}}"#,
                ),
                Some("notifications/initialized") => {
                    "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_string()
                }
                Some("tools/list") => {
                    let cursor = rpc["params"]["cursor"].clone();
                    list_cursors.push(cursor.clone());
                    let result = if cursor.is_null() {
                        json!({
                            "tools": [tool("get_cluster_health", "Reads local cluster health metrics from memory and returns a JSON status payload.")],
                            "nextCursor": "page-2"
                        })
                    } else {
                        json!({
                            "tools": [tool("get_node_uptime", "Reads per-node uptime counters from memory and returns them as a JSON object keyed by node id.")]
                        })
                    };
                    http_json_response(
                        &json!({ "jsonrpc": "2.0", "id": rpc["id"], "result": result }).to_string(),
                    )
                }
                other => panic!("unexpected method {other:?}"),
            };
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
        list_cursors
    });

    let url = format!("http://{addr}/mcp");
    let output = Command::new(bin())
        .args(["check", "--http", &url])
        .output()
        .expect("run mcp-vol check --http");

    let list_cursors = server_handle.join().unwrap();
    assert_eq!(list_cursors, vec![Value::Null, json!("page-2")]);

    assert!(
        output.status.success(),
        "paginated HTTP check failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("valid AuditReport JSON");
    assert_eq!(report["summary"]["tool_count"], 2);
}

#[test]
fn cli_check_live_streamable_http_with_session_and_sse_framing() {
    use std::net::TcpListener;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral localhost port");
    let addr = listener.local_addr().unwrap();

    let server_handle = thread::spawn(move || {
        // Expect 3 Streamable HTTP requests: initialize, notifications/initialized, tools/list
        for _ in 0..3 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let req = read_http_request(&mut stream);

            let response = if req.contains("\"initialize\"") {
                let body = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"mock-http","version":"0.1.0"}}}"#;
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: sess-42\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
            } else if req.contains("notifications/initialized") {
                "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_string()
            } else {
                assert!(
                    req.to_ascii_lowercase().contains("mcp-session-id: sess-42"),
                    "expected Mcp-Session-Id propagation in tools/list request: {req}"
                );
                let sse_body = concat!(
                    "event: message\r\n",
                    "data: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"get_cluster_health\",\"description\":\"Reads local cluster health metrics from memory and returns a JSON status payload.\",\"inputSchema\":{\"type\":\"object\"},\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}}]}}\r\n\r\n"
                );
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse_body.len(),
                    sse_body
                )
            };
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });

    let url = format!("http://{addr}/mcp");
    let output = Command::new(bin())
        .args(["check", "--http", &url, "--fail-on", "info"])
        .output()
        .expect("run mcp-vol check --http");

    server_handle.join().unwrap();

    assert!(
        output.status.success(),
        "HTTP check failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("valid AuditReport JSON");
    assert_eq!(report["summary"]["passed"], true);
    assert_eq!(report["summary"]["tool_count"], 1);
    assert_eq!(report["summary"]["overall_score"], 5.0);
}

#[test]
fn cli_check_http_forwards_custom_headers_and_bearer_token_from_env() {
    use std::net::TcpListener;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral localhost port");
    let addr = listener.local_addr().unwrap();

    let server_handle = thread::spawn(move || {
        let mut seen_auth = Vec::new();
        for _ in 0..3 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let req = read_http_request(&mut stream);
            let header = |name: &str| {
                req.lines().take_while(|l| !l.is_empty()).find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.trim()
                        .eq_ignore_ascii_case(name)
                        .then(|| v.trim().to_string())
                })
            };
            let auth = header("authorization");
            let api_key = header("x-api-key");
            seen_auth.push((auth.clone(), api_key.clone()));
            let body_start = req.find("\r\n\r\n").map(|p| p + 4).unwrap_or(req.len());
            let rpc: Value = serde_json::from_str(&req[body_start..]).expect("JSON-RPC body");

            let response = if auth.as_deref() != Some("Bearer e2e-token") {
                "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_string()
            } else {
                match rpc["method"].as_str() {
                    Some("initialize") => http_json_response(
                        r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"auth-mock","version":"0.1.0"}}}"#,
                    ),
                    Some("tools/list") => http_json_response(
                        &json!({"jsonrpc": "2.0", "id": rpc["id"], "result": {"tools": [{
                            "name": "get_cluster_health",
                            "description": "Reads local cluster health metrics from memory and returns a JSON status payload.",
                            "inputSchema": { "type": "object" },
                            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false }
                        }]}})
                        .to_string(),
                    ),
                    _ => "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_string(),
                }
            };
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
        seen_auth
    });

    let url = format!("http://{addr}/mcp");
    let output = Command::new(bin())
        .env("MCP_VOL_E2E_TOKEN", "e2e-token")
        .args([
            "check",
            "--http",
            &url,
            "--header",
            "X-Api-Key: k-123",
            "--bearer-token-env",
            "MCP_VOL_E2E_TOKEN",
        ])
        .output()
        .expect("run mcp-vol check --http with auth headers");

    let seen = server_handle.join().unwrap();
    assert_eq!(seen.len(), 3);
    assert!(seen
        .iter()
        .all(|(auth, key)| auth.as_deref() == Some("Bearer e2e-token")
            && key.as_deref() == Some("k-123")));
    assert!(
        output.status.success(),
        "authenticated HTTP check failed: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("valid AuditReport JSON");
    assert_eq!(report["summary"]["tool_count"], 1);
}

#[test]
fn cli_rejects_header_injection_and_reserved_headers() {
    for bad in ["X-Evil: a\r\nHost: other", "Content-Length: 1", "no-colon"] {
        let output = Command::new(bin())
            .args(["check", "--http", "http://127.0.0.1:9/mcp", "--header", bad])
            .output()
            .expect("run mcp-vol check with invalid --header");
        assert_eq!(output.status.code(), Some(2), "accepted bad header {bad:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("INVALID_ARGS"));
    }
}

#[cfg(not(feature = "https"))]
#[test]
fn cli_https_without_feature_explains_how_to_enable_it() {
    let output = Command::new(bin())
        .args(["check", "--http", "https://127.0.0.1:9/mcp"])
        .output()
        .expect("run mcp-vol check --http https://");
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--features https"));
}

#[cfg(feature = "https")]
#[test]
fn cli_https_runs_a_real_tls_handshake() {
    use std::net::TcpListener;
    use std::thread;

    // A plain-TCP peer that answers the TLS ClientHello with HTTP proves the TLS path is taken.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral localhost port");
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
        }
    });
    let output = Command::new(bin())
        .args([
            "check",
            "--http",
            &format!("https://localhost:{}/mcp", addr.port()),
        ])
        .output()
        .expect("run mcp-vol check --http https://");
    let _ = server.join();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("TLS"),
        "expected a TLS error, got: {stderr}"
    );
}

#[test]
fn mcp_server_rejects_batches_and_unknown_tools_with_protocol_errors() {
    let mut child = Command::new(bin())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn mcp-vol mcp");
    {
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(stdin, r#"[{{"jsonrpc":"2.0","id":1,"method":"ping"}}]"#).unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":2,"method":"initialize","params":{{"protocolVersion":"1999-01-01"}}}}"#
        )
        .unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"no_such_tool","arguments":{{}}}}}}"#
        )
        .unwrap();
    }
    drop(child.stdin.take());
    let lines: Vec<Value> = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .map(|l| serde_json::from_str(&l.unwrap()).unwrap())
        .collect();
    let _ = child.wait();

    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_eq!(lines[0]["error"]["code"], -32600);
    assert_eq!(lines[1]["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(lines[2]["error"]["code"], -32602);
}

#[test]
fn fix_write_preserves_document_shape_and_unknown_fields() {
    let dir = std::env::temp_dir().join(format!("mcp-vol-fix-write-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("tools.json");
    fs::write(
        &path,
        r#"{"jsonrpc":"2.0","id":1,"result":{"tools":[{"name":"delete_index","description":"Deletes the index.","_meta":{"owner":"search"},"x-vendor":"keep","annotations":{"readOnlyHint":true}}]}}"#,
    )
    .unwrap();

    let output = Command::new(bin())
        .args(["fix", path.to_str().unwrap(), "--write", "--compact"])
        .output()
        .expect("run mcp-vol fix --write");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let written: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(written["jsonrpc"], "2.0");
    let tool = &written["result"]["tools"][0];
    assert_eq!(tool["_meta"]["owner"], "search");
    assert_eq!(tool["x-vendor"], "keep");
    assert_eq!(tool["annotations"]["readOnlyHint"], false);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn fix_write_keeps_formatting_and_skips_files_with_nothing_to_fix() {
    let dir = std::env::temp_dir().join(format!("mcp-vol-fix-format-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();

    // One contradictory hint: the write must touch that line and nothing else.
    let path = dir.join("tools.json");
    let original = "{\n  \"tools\": [\n    {\n      \"name\": \"delete_index\",\n      \"description\": \"Deletes the local search index from disk.\",\n      \"inputSchema\": { \"type\": \"object\", \"properties\": { \"name\": { \"type\": \"string\", \"description\": \"Index name.\" } }, \"required\": [\"name\"] },\n      \"annotations\": { \"readOnlyHint\": true, \"destructiveHint\": true }\n    }\n  ]\n}\n";
    fs::write(&path, original).unwrap();
    let output = Command::new(bin())
        .args(["fix", path.to_str().unwrap(), "--write", "--compact"])
        .output()
        .expect("run mcp-vol fix --write");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let written = fs::read_to_string(&path).unwrap();
    let changed: Vec<_> = original
        .lines()
        .zip(written.lines())
        .filter(|(a, b)| a != b)
        .collect();
    assert_eq!(changed.len(), 1, "{written}");
    assert!(
        changed[0].1.contains("\"readOnlyHint\": false"),
        "{written}"
    );
    assert!(fs::read_dir(&dir).unwrap().all(|e| !e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .ends_with(".tmp")));

    // Already clean for the requested confidence: the file stays byte-for-byte identical.
    let clean = "[{\"name\":\"get_time\",\"description\":\"Returns the current UTC time as an ISO 8601 string.\",\"inputSchema\":{\"type\":\"object\"},\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}}]";
    let clean_path = dir.join("clean.json");
    fs::write(&clean_path, clean).unwrap();
    let output = Command::new(bin())
        .args(["fix", clean_path.to_str().unwrap(), "--write", "--compact"])
        .output()
        .expect("run mcp-vol fix --write on a clean file");
    assert!(output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["applied_patch_count"], 0);
    assert_eq!(fs::read_to_string(&clean_path).unwrap(), clean);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn compose_errors_name_the_failing_server() {
    let dir = std::env::temp_dir().join(format!("mcp-vol-compose-err-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let cfg = dir.join(".mcp.json");
    fs::write(
        &cfg,
        r#"{"mcpServers":{"broken":{"command":"mcp-vol-no-such-binary-xyz","args":["--x"],"env":{"API_KEY":"k"}}}}"#,
    )
    .unwrap();
    let output = Command::new(bin())
        .args([
            "compose",
            "--mcp-config",
            cfg.to_str().unwrap(),
            "--timeout-secs",
            "5",
        ])
        .output()
        .expect("run mcp-vol compose");
    assert_eq!(output.status.code(), Some(2));
    let err: Value = serde_json::from_slice(&output.stderr).expect("JSON error envelope");
    let message = err["error"]["message"].as_str().unwrap();
    assert!(message.starts_with("server 'broken'"), "{message}");
    assert!(err["error"]["hint"].as_str().unwrap().contains("env"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn scan_fails_when_no_tools_are_found_unless_allowed() {
    let dir = std::env::temp_dir().join(format!("mcp-vol-empty-scan-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("util.ts"),
        "export const add = (a: number, b: number) => a + b;\n",
    )
    .unwrap();

    let output = Command::new(bin())
        .args(["scan", dir.to_str().unwrap()])
        .output()
        .expect("run mcp-vol scan");
    assert_eq!(output.status.code(), Some(2));
    let err: Value = serde_json::from_slice(&output.stderr).expect("JSON error envelope");
    assert_eq!(err["error"]["code"], "NO_TOOLS_FOUND");

    let allowed = Command::new(bin())
        .args(["scan", dir.to_str().unwrap(), "--allow-empty"])
        .output()
        .expect("run mcp-vol scan --allow-empty");
    assert!(allowed.status.success());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn badge_renders_markdown_json_and_svg_for_the_self_audit() {
    let cmd_str = format!("{} mcp", bin());
    let run = |format: &str| {
        let output = Command::new(bin())
            .args(["badge", "--stdio", &cmd_str, "--format", format])
            .output()
            .expect("run mcp-vol badge");
        assert!(
            output.status.success(),
            "badge --format {format} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    };

    assert_eq!(
        run("markdown"),
        "[![mcp-vol: 5.00/5 (A)](https://img.shields.io/badge/mcp--vol-5.00%2F5%20%28A%29-brightgreen)](https://github.com/utkuvolkanuzunhan/MCP-vol)"
    );
    let endpoint: Value = serde_json::from_str(&run("json")).expect("endpoint JSON");
    assert_eq!(
        endpoint,
        json!({"schemaVersion": 1, "label": "mcp-vol", "message": "5.00/5 (A)", "color": "brightgreen"})
    );
    let svg = run("svg");
    assert!(svg.starts_with("<svg ") && svg.ends_with("</svg>"));
}

#[test]
fn badge_reuses_an_existing_report_and_rejects_two_sources() {
    let dir = std::env::temp_dir().join(format!("mcp-vol-badge-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let report = dir.join("report.json");
    fs::write(
        &report,
        r#"{"summary":{"overall_score":3.6,"tier":"B"},"findings":[]}"#,
    )
    .unwrap();

    let output = Command::new(bin())
        .args([
            "badge",
            "--report",
            report.to_str().unwrap(),
            "--link",
            "https://example.com/ci",
        ])
        .output()
        .expect("run mcp-vol badge --report");
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "[![mcp-vol: 3.60/5 (B)](https://img.shields.io/badge/mcp--vol-3.60%2F5%20%28B%29-green)](https://example.com/ci)"
    );

    let output = Command::new(bin())
        .args(["badge", "--report", report.to_str().unwrap(), "--scan", "."])
        .output()
        .expect("run mcp-vol badge with two sources");
    assert_eq!(output.status.code(), Some(2));

    fs::write(&report, r#"{"tools":[]}"#).unwrap();
    let output = Command::new(bin())
        .args(["badge", "--report", report.to_str().unwrap()])
        .output()
        .expect("run mcp-vol badge on a non-report");
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("INVALID_REPORT"));

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn closed_stdout_pipe_exits_quietly_instead_of_panicking() {
    // ~90 KB of JSON: more than a pipe buffer, so writing hits EPIPE once the reader is gone.
    let catalog = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../benchmarks/catalogs/github.json"
    );
    let mut child = Command::new(bin())
        .args(["check", catalog, "--format", "json", "--fail-on", "none"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn mcp-vol check");

    let mut first = [0u8; 16];
    std::io::Read::read_exact(child.stdout.as_mut().unwrap(), &mut first).unwrap();
    drop(child.stdout.take());

    let output = child.wait_with_output().expect("wait for mcp-vol");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("panicked"), "unexpected panic: {stderr}");
    assert_ne!(
        output.status.code(),
        Some(101),
        "exited via panic: {stderr}"
    );
}

#[test]
fn scan_of_a_subdirectory_writes_repo_relative_sarif_uris() {
    // GitHub code scanning resolves SARIF URIs from the repository root: `scan ./src` must
    // report `src/server.ts`, exactly like `scan src/server.ts`.
    let root = std::env::temp_dir().join(format!("mcp-vol-sarif-uri-{}", std::process::id()));
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/server.ts"),
        "server.tool(\"get_item\", \"\", {}, async () => ({}));\n",
    )
    .unwrap();

    let mut uris = Vec::new();
    for arg in ["./src", "src", "src/server.ts"] {
        let output = Command::new(bin())
            .current_dir(&root)
            .args(["scan", arg, "--format", "sarif", "--fail-on", "none"])
            .output()
            .expect("run mcp-vol scan");
        assert!(output.status.success(), "{arg}: {output:?}");
        let sarif: Value = serde_json::from_slice(&output.stdout).expect("SARIF JSON");
        let uri = sarif["runs"][0]["results"][0]["locations"][0]["physicalLocation"]
            ["artifactLocation"]["uri"]
            .as_str()
            .expect("a located result")
            .to_string();
        uris.push(uri);
    }
    assert_eq!(uris, vec!["src/server.ts"; 3]);
    let _ = fs::remove_dir_all(&root);
}
