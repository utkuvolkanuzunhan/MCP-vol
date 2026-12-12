use std::fs;
use std::path::{Path, PathBuf};

use mcp_vol::{AuditConfig, Severity, Tier};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn read_repo_file(rel: &str) -> String {
    let path = repo_root().join(rel);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}

fn workspace_minor_version() -> String {
    let cargo = read_repo_file("Cargo.toml");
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

fn extract_action_jq_filter(action_yml: &str) -> String {
    let needle = "jq -r --arg m \"$marker\" '";
    let start = action_yml
        .find(needle)
        .expect("PR comment jq command in action.yml")
        + needle.len();
    let rest = &action_yml[start..];
    let end = rest.find('\'').expect("closing quote for jq filter");
    rest[..end].to_string()
}

fn parse_toml_section(toml: &str, header: &str) -> Vec<(String, String)> {
    let mut in_section = false;
    let mut entries = Vec::new();
    for raw_line in toml.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_section = line == header;
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim().to_string();
            let val = v.trim().trim_matches('"').to_string();
            entries.push((key, val));
        }
    }
    entries
}

fn section_value<'a>(entries: &'a [(String, String)], key: &str) -> Option<&'a str> {
    entries
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

fn extract_cli_error_codes(main_rs: &str) -> Vec<String> {
    let mut codes = Vec::new();
    let mut rest = main_rs;
    while let Some(idx) = rest.find("CliErr::new(") {
        rest = &rest[idx + "CliErr::new(".len()..];
        let code = rest
            .trim_start()
            .strip_prefix('"')
            .and_then(|s| s.split_once('"'))
            .map(|(code, _)| code);
        if let Some(code) = code.filter(|code| !codes.iter().any(|c| c == code)) {
            codes.push(code.to_string());
        }
    }
    for extra in ["STDIO_TIMEOUT", "STDIO_ERROR"] {
        if main_rs.contains(&format!("\"{extra}\"")) && !codes.iter().any(|c| c == extra) {
            codes.push(extra.to_string());
        }
    }
    codes.sort();
    codes
}

#[test]
fn f19_action_strips_leading_v_and_enables_https_in_cargo_fallback() {
    let action = read_repo_file("action.yml");
    assert!(
        action.contains("VERSION=\"${MCP_VOL_VERSION#v}\""),
        "action.yml must strip a leading `v` from MCP_VOL_VERSION"
    );
    assert!(
        !action.contains("VERSION=\"$MCP_VOL_VERSION\""),
        "raw VERSION=\"$MCP_VOL_VERSION\" doubles `v` into `vv...`"
    );
    // Guard: plain semver still gets a single `v` tag prefix.
    assert!(
        action.contains("TAG=\"v$VERSION\""),
        "action.yml must keep TAG=\"v$VERSION\""
    );

    let cargo_lines: Vec<&str> = action
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("cargo install mcp-vol-cli"))
        .collect();
    assert!(
        cargo_lines.len() >= 2,
        "expected pinned and unpinned cargo fallback lines, found {cargo_lines:?}"
    );
    for line in cargo_lines {
        assert!(
            line.contains("--features https") && line.contains("--locked"),
            "cargo fallback line must include `--locked` and `--features https`: {line}"
        );
    }
}

#[test]
fn f19_action_rejects_multiple_sources_and_guards_null_comment_bodies() {
    let action = read_repo_file("action.yml");
    assert!(
        action.contains("Provide only one of"),
        "action.yml must reject mutually exclusive source inputs"
    );
    // Guard: missing source input still produces an error.
    assert!(
        action.contains("Provide one of"),
        "action.yml must keep missing-input error"
    );

    let jq_filter = extract_action_jq_filter(&action);
    assert!(
        jq_filter.contains("(.body // \"\")"),
        "jq filter must guard null comment bodies: {jq_filter}"
    );
    assert!(
        jq_filter.contains("startswith($m)"),
        "jq filter must keep marker prefix check: {jq_filter}"
    );
}

#[test]
fn o5_action_pr_comment_matches_only_bot_comments() {
    let action = read_repo_file("action.yml");
    let jq_filter = extract_action_jq_filter(&action);
    assert!(
        jq_filter.contains(".user.type == \"Bot\""),
        "PR comment selector must restrict matches to Bot authors: {jq_filter}"
    );
    // Guard: marker check and empty fallback stay intact.
    assert!(
        jq_filter.contains("startswith($m)") && jq_filter.contains("// empty"),
        "PR comment selector must keep marker check and empty fallback: {jq_filter}"
    );

    let readme = read_repo_file("README.md");
    assert!(
        readme.contains("bot comments"),
        "README Action section should note that only bot comments are updated"
    );
}

#[test]
fn d4_action_exposes_allow_empty_input_default_false() {
    let action = read_repo_file("action.yml");
    let mut lines = action.lines();
    assert!(
        lines.any(|l| l == "  allow-empty:"),
        "action.yml must declare `allow-empty` input"
    );
    let input_section: String = lines
        .take_while(|l| l.starts_with("    "))
        .collect::<Vec<_>>()
        .join("\n");
    // Guard: default must stay "false" so empty catalogs still fail by default.
    assert!(
        input_section.contains("default: \"false\""),
        "allow-empty must default to \"false\", got:\n{input_section}"
    );
    assert!(
        action.contains("INPUT_ALLOW_EMPTY: ${{ inputs.allow-empty }}"),
        "action.yml must pass inputs.allow-empty via INPUT_ALLOW_EMPTY"
    );
    assert!(
        action.contains("if [ \"$INPUT_ALLOW_EMPTY\" = \"true\" ]; then")
            && action.contains("SRC_ARGS+=(--allow-empty)"),
        "action.yml must append --allow-empty to SRC_ARGS only when INPUT_ALLOW_EMPTY is true"
    );

    let readme = read_repo_file("README.md");
    assert!(
        readme.contains("allow-empty"),
        "README Action section should document allow-empty"
    );
}

#[test]
fn f20_binstall_metadata_matches_release_archive_extensions() {
    let cli_toml = read_repo_file("crates/mcp-vol-cli/Cargo.toml");
    let unix = parse_toml_section(&cli_toml, "[package.metadata.binstall]");
    let win = parse_toml_section(
        &cli_toml,
        "[package.metadata.binstall.overrides.x86_64-pc-windows-msvc]",
    );

    let unix_url = section_value(&unix, "pkg-url").expect("binstall pkg-url");
    assert!(
        unix_url.ends_with(".tar.gz"),
        "Unix binstall pkg-url must end in .tar.gz, got {unix_url}"
    );
    assert!(
        !unix_url.contains("{ archive-format }") && !unix_url.ends_with(".tgz"),
        "Unix binstall pkg-url must not expand to .tgz: {unix_url}"
    );
    // Guard: archive extractor format and binary path stay intact.
    assert_eq!(section_value(&unix, "pkg-fmt"), Some("tgz"));
    assert_eq!(
        section_value(&unix, "bin-dir"),
        Some("{ bin }{ binary-ext }")
    );

    let win_url = section_value(&win, "pkg-url").expect("Windows binstall pkg-url override");
    assert!(
        win_url.ends_with(".zip"),
        "Windows binstall pkg-url must end in .zip, got {win_url}"
    );
    assert!(
        !win_url.contains("{ archive-format }"),
        "Windows binstall pkg-url must not rely on archive-format: {win_url}"
    );
    assert_eq!(section_value(&win, "pkg-fmt"), Some("zip"));

    let expanded_unix = unix_url
        .replace("{ repo }", "https://github.com/utkuvolkanuzunhan/MCP-vol")
        .replace("{ version }", "0.2.0")
        .replace("{ target }", "x86_64-unknown-linux-gnu");
    assert_eq!(
        expanded_unix,
        "https://github.com/utkuvolkanuzunhan/MCP-vol/releases/download/v0.2.0/mcp-vol-v0.2.0-x86_64-unknown-linux-gnu.tar.gz"
    );

    let expanded_win = win_url
        .replace("{ repo }", "https://github.com/utkuvolkanuzunhan/MCP-vol")
        .replace("{ version }", "0.2.0")
        .replace("{ target }", "x86_64-pc-windows-msvc");
    assert_eq!(
        expanded_win,
        "https://github.com/utkuvolkanuzunhan/MCP-vol/releases/download/v0.2.0/mcp-vol-v0.2.0-x86_64-pc-windows-msvc.zip"
    );
}

#[test]
fn f24_precommit_check_hook_iterates_multiple_files() {
    let hooks = read_repo_file(".pre-commit-hooks.yaml");
    let check_block = hooks
        .split_once("- id: mcp-vol-check")
        .map(|(_, rest)| rest)
        .expect("mcp-vol-check hook");
    assert!(
        !check_block
            .lines()
            .any(|l| l.trim() == "entry: mcp-vol check"),
        "mcp-vol-check must not pass batched filenames directly to single-file `mcp-vol check`"
    );
    assert!(
        check_block.contains("sh -c") && check_block.contains("mcp-vol check"),
        "mcp-vol-check must wrap `mcp-vol check` to audit each file"
    );
    // Guard: mcp-vol-scan still runs with pass_filenames: false.
    let scan_block = hooks
        .split_once("- id: mcp-vol-scan")
        .and_then(|(_, rest)| rest.split_once("- id: mcp-vol-check"))
        .map(|(scan, _)| scan)
        .expect("mcp-vol-scan hook");
    assert!(scan_block.contains("entry: mcp-vol scan"));
    assert!(scan_block.contains("pass_filenames: false"));
}

#[test]
fn f25_llms_full_audit_config_snippet_uses_real_api() {
    let llms_full = read_repo_file("llms-full.txt");
    assert!(
        !llms_full.contains("with_disabled_rules"),
        "llms-full.txt must not reference non-existent with_disabled_rules"
    );
    assert!(
        llms_full.contains(".disable_rule(\"VOL013\")"),
        "llms-full.txt must show .disable_rule(\"VOL013\")"
    );

    // Compile-and-run verification of the documented builder chain.
    let config = AuditConfig::default()
        .with_collision_threshold(0.72)
        .with_max_tool_tokens(250)
        .with_max_catalog_tokens(15_000)
        .with_fail_on(Some(Severity::Error))
        .disable_rule("VOL013")
        .with_input_price_per_million(3.0);
    assert_eq!(config.disabled_rules, ["VOL013"]);
    assert_eq!(config.max_tool_tokens, 250);
    assert_eq!(config.max_catalog_tokens, 15_000);
}

#[test]
fn f25_llms_full_tier_cutoffs_match_tier_from_score() {
    assert_eq!(Tier::from_score(4.5), Tier::A);
    assert_eq!(Tier::from_score(3.5), Tier::B);
    assert_eq!(Tier::from_score(2.5), Tier::C);
    assert_eq!(Tier::from_score(1.8), Tier::D);
    assert_eq!(Tier::from_score(1.79), Tier::F);
    assert_eq!(Tier::from_score(1.5), Tier::F);

    let llms_full = read_repo_file("llms-full.txt");
    let expected = "`D` (\u{2265}1.8), `F` (<1.8)";
    assert!(
        llms_full.contains(expected),
        "llms-full.txt must document Tier D/F cutoff as 1.8"
    );
    assert!(
        !llms_full.contains("(\u{2265}1.5)") && !llms_full.contains("(<1.5)"),
        "llms-full.txt must not document stale 1.5 Tier cutoff"
    );
}

#[test]
fn f25_llms_full_lists_all_cli_error_codes() {
    let main_rs = read_repo_file("crates/mcp-vol-cli/src/main.rs");
    let llms_full = read_repo_file("llms-full.txt");
    let error_line = llms_full
        .lines()
        .find(|l| l.starts_with("Error codes:"))
        .expect("Error codes line in llms-full.txt");

    let cli_codes = extract_cli_error_codes(&main_rs);
    assert!(cli_codes.iter().any(|c| c == "NO_TOOLS_FOUND"));
    assert!(cli_codes.iter().any(|c| c == "INVALID_REPORT"));
    for code in &cli_codes {
        assert!(
            error_line.contains(&format!("`{code}`")),
            "llms-full.txt Error codes line is missing `{code}`: {error_line}"
        );
    }
}

#[test]
fn f25_docs_and_scaffolds_match_workspace_minor_version_and_current_behavior() {
    let minor = workspace_minor_version();
    let expected_dep = format!("mcp-vol = {{ version = \"{minor}\", features = [\"rmcp\"] }}");
    for rel in [
        "README.md",
        "llms.txt",
        "llms-full.txt",
        "crates/mcp-vol/src/lib.rs",
        "crates/mcp-vol-cli/src/main.rs",
    ] {
        let text = read_repo_file(rel);
        assert!(
            text.contains(&expected_dep),
            "{rel} must recommend `{expected_dep}`"
        );
        assert!(
            !text.contains("mcp-vol = { version = \"0.1\""),
            "{rel} still recommends stale 0.1 version"
        );
    }

    let main_rs = read_repo_file("crates/mcp-vol-cli/src/main.rs");
    assert!(
        !main_rs.contains("with the fixed `{\"tools\":[...]}` catalog"),
        "main.rs fix --write help text still has stale rewrite wording"
    );

    let security = read_repo_file("SECURITY.md");
    assert!(
        !security.contains("when an `Authorization` header would travel over plain `http://`"),
        "SECURITY.md still says plain-HTTP warning triggers for Authorization only"
    );
    assert!(
        security.contains("custom request header"),
        "SECURITY.md should state that any custom request header triggers the plain-HTTP warning"
    );
}

#[test]
fn council_action_keeps_the_comment_token_away_from_the_audited_server() {
    let action = read_repo_file("action.yml");
    // The token only enters the step when the opt-in comment is on ...
    assert!(
        action.contains("GH_TOKEN: ${{ inputs.comment == 'true' && inputs.github-token || '' }}"),
        "GH_TOKEN must only be set when `comment: true`"
    );
    // ... and every mcp-vol run (which may spawn the PR's own server) goes through the wrapper
    // that removes it from the environment.
    assert!(action.contains("env -u GH_TOKEN -u GITHUB_TOKEN mcp-vol \"$@\""));
    for line in action.lines().map(str::trim) {
        if line.contains("mcp-vol \"${SRC_ARGS[@]}\"") {
            assert!(
                line.contains("run_mcp_vol \"${SRC_ARGS[@]}\""),
                "mcp-vol must run through run_mcp_vol: {line}"
            );
        }
    }
}

#[test]
fn council_action_installs_a_prebuilt_binary_only_with_a_matching_checksum() {
    let action = read_repo_file("action.yml");
    assert!(
        action.contains("no checksum published for $base; not using it."),
        "a missing .sha256 must fall back to the cargo build"
    );
    let verify = action
        .split_once("verify_sha256() {")
        .and_then(|(_, rest)| rest.split_once("\n          }"))
        .map(|(body, _)| body)
        .expect("verify_sha256 body");
    assert!(
        !verify.contains("return 0"),
        "verify_sha256 must fail closed when no checksum tool exists"
    );
}
