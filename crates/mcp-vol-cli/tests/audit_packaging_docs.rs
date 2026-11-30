use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_mcp-vol")
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn temp_dir(tag: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "mcp-vol-pkg-docs-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn workspace_minor_version() -> String {
    let cargo = fs::read_to_string(repo_root().join("Cargo.toml")).expect("read Cargo.toml");
    let section = cargo
        .split_once("[workspace.package]")
        .map(|(_, rest)| rest)
        .expect("[workspace.package] section");
    for line in section.lines() {
        let Some(val) = line
            .trim()
            .strip_prefix("version")
            .and_then(|s| s.trim_start().strip_prefix('='))
        else {
            continue;
        };
        let ver = val.trim().trim_matches('"');
        let mut parts = ver.split('.');
        let major = parts.next().expect("major version");
        let minor = parts.next().expect("minor version");
        return format!("{major}.{minor}");
    }
    panic!("workspace version not found in Cargo.toml");
}

#[test]
fn f25_init_rmcp_scaffold_uses_current_minor_version() {
    let dir = temp_dir("init-rmcp");
    let output = Command::new(bin())
        .args(["init", "--dir", dir.to_str().expect("utf8 path"), "--rmcp"])
        .output()
        .expect("run mcp-vol init --rmcp");
    assert!(
        output.status.success(),
        "init --rmcp failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let gate = fs::read_to_string(dir.join("tests/mcp_vol_gate.rs")).expect("read gate test");
    let minor = workspace_minor_version();
    let expected = format!("mcp-vol = {{ version = \"{minor}\", features = [\"rmcp\"] }}");
    assert!(
        gate.contains(&expected),
        "scaffolded gate test must reference `{expected}`, got:\n{gate}"
    );
    assert!(
        !gate.contains("version = \"0.1\""),
        "scaffolded gate test must not reference stale 0.1 version"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn f25_fix_help_describes_preserving_structure_and_formatting() {
    let output = Command::new(bin())
        .args(["fix", "--help"])
        .output()
        .expect("run mcp-vol fix --help");
    assert!(output.status.success());
    let help = String::from_utf8_lossy(&output.stdout);
    assert!(
        !help.contains("{\"tools\":[...]}"),
        "fix --help must not claim --write rewrites as {{\"tools\":[...]}}:\n{help}"
    );
    assert!(
        help.contains("structure") && help.contains("formatting"),
        "fix --help should explain that --write preserves structure and formatting:\n{help}"
    );
}

#[test]
fn d4_check_and_scan_allow_empty_flag_behavior() {
    let dir = temp_dir("allow-empty");
    let empty_catalog = dir.join("empty.json");
    fs::write(&empty_catalog, r#"{"tools":[]}"#).expect("write empty catalog");
    let empty_src = dir.join("src");
    fs::create_dir_all(&empty_src).expect("create src dir");
    fs::write(empty_src.join("util.ts"), "export const x = 1;\n").expect("write ts file");

    let check_denied = Command::new(bin())
        .args(["check", empty_catalog.to_str().expect("utf8 path")])
        .output()
        .expect("run check");
    assert_eq!(check_denied.status.code(), Some(2));

    let check_allowed = Command::new(bin())
        .args([
            "check",
            empty_catalog.to_str().expect("utf8 path"),
            "--allow-empty",
        ])
        .output()
        .expect("run check --allow-empty");
    assert!(
        check_allowed.status.success(),
        "check --allow-empty failed: {}",
        String::from_utf8_lossy(&check_allowed.stderr)
    );

    let scan_denied = Command::new(bin())
        .args(["scan", empty_src.to_str().expect("utf8 path")])
        .output()
        .expect("run scan");
    assert_eq!(scan_denied.status.code(), Some(2));

    let scan_allowed = Command::new(bin())
        .args([
            "scan",
            empty_src.to_str().expect("utf8 path"),
            "--allow-empty",
        ])
        .output()
        .expect("run scan --allow-empty");
    assert!(
        scan_allowed.status.success(),
        "scan --allow-empty failed: {}",
        String::from_utf8_lossy(&scan_allowed.stderr)
    );

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
fn parse_precommit_hook(yaml: &str, hook_id: &str) -> (String, Vec<String>) {
    let lines: Vec<&str> = yaml.lines().collect();
    let mut i = 0;
    let target = format!("- id: {hook_id}");
    while i < lines.len() && lines[i].trim() != target {
        i += 1;
    }
    assert!(i < lines.len(), "hook {hook_id} not found");
    i += 1;

    let mut entry = None;
    let mut args = Vec::new();
    while i < lines.len() && !lines[i].starts_with("- id:") {
        let line = lines[i];
        if let Some(rest) = line.strip_prefix("  entry:") {
            let val = rest.trim();
            if val == ">-" || val == ">" {
                let mut folded = Vec::new();
                i += 1;
                while i < lines.len() && (lines[i].starts_with("    ") || lines[i].is_empty()) {
                    let trimmed = lines[i].trim();
                    if !trimmed.is_empty() {
                        folded.push(trimmed);
                    }
                    i += 1;
                }
                entry = Some(folded.join(" "));
                continue;
            }
            entry = Some(val.to_string());
        } else if let Some(rest) = line.strip_prefix("  args:") {
            args = serde_json::from_str(rest.trim()).expect("parse hook args JSON array");
        }
        i += 1;
    }
    (entry.expect("hook entry"), args)
}

#[cfg(unix)]
fn split_posix_entry(entry: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut has_token = false;
    for ch in entry.chars() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                current.push(ch);
            }
        } else if ch == '\'' {
            in_single = true;
            has_token = true;
        } else if ch.is_ascii_whitespace() {
            if has_token {
                parts.push(std::mem::take(&mut current));
                has_token = false;
            }
        } else {
            current.push(ch);
            has_token = true;
        }
    }
    if has_token {
        parts.push(current);
    }
    assert!(!in_single, "unterminated single quote in entry: {entry}");
    parts
}

#[cfg(unix)]
#[test]
fn f24_precommit_check_hook_audits_multiple_catalogs_with_real_binary() {
    let hooks =
        fs::read_to_string(repo_root().join(".pre-commit-hooks.yaml")).expect("read hooks yaml");
    let (entry, args) = parse_precommit_hook(&hooks, "mcp-vol-check");
    let argv = split_posix_entry(&entry);
    assert!(!argv.is_empty(), "empty hook entry");

    let dir = temp_dir("precommit-check");
    let clean = r#"[{"name":"get_cluster_health","description":"Reads local cluster health metrics from memory and returns a JSON status payload.","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}}]"#;
    let broken = r#"[{"name":"broken_tool","inputSchema":{"type":"object"}}]"#;

    let cat1 = dir.join("cat1.json");
    let spaced_dir = dir.join("dir with spaces");
    fs::create_dir_all(&spaced_dir).expect("create spaced dir");
    let cat2 = spaced_dir.join("cat 2.json");
    let bad = dir.join("bad.json");
    fs::write(&cat1, clean).expect("write cat1");
    fs::write(&cat2, clean).expect("write cat2");
    fs::write(&bad, broken).expect("write bad");

    let bin_dir = Path::new(bin()).parent().expect("binary parent dir");
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let path_env = format!("{}:{orig_path}", bin_dir.display());

    let run_hook = |files: &[&Path]| {
        Command::new(&argv[0])
            .args(&argv[1..])
            .args(&args)
            .args(files)
            .env("PATH", &path_env)
            .output()
            .expect("run pre-commit mcp-vol-check entry")
    };

    // Two clean catalogs (including spaces in path) must both pass.
    let ok = run_hook(&[&cat1, &cat2]);
    assert_eq!(
        ok.status.code(),
        Some(0),
        "expected exit 0 for two clean catalogs, stdout={} stderr={}",
        String::from_utf8_lossy(&ok.stdout),
        String::from_utf8_lossy(&ok.stderr)
    );

    // Guard: a failing second catalog must fail the hook with exit 1 (not 0 or 2).
    let fail_second = run_hook(&[&cat1, &bad]);
    assert_eq!(
        fail_second.status.code(),
        Some(1),
        "expected exit 1 when second catalog fails, stdout={} stderr={}",
        String::from_utf8_lossy(&fail_second.stdout),
        String::from_utf8_lossy(&fail_second.stderr)
    );

    // Guard: a clean second catalog must not mask an earlier failing catalog.
    let fail_first = run_hook(&[&bad, &cat1]);
    assert_eq!(
        fail_first.status.code(),
        Some(1),
        "expected exit 1 when first catalog fails, stdout={} stderr={}",
        String::from_utf8_lossy(&fail_first.stdout),
        String::from_utf8_lossy(&fail_first.stderr)
    );

    let _ = fs::remove_dir_all(&dir);
}
