use std::fs;
use std::process::Command;

use serde_json::Value;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_mcp-vol")
}

fn first_sarif_uri(stdout: &[u8]) -> String {
    let sarif: Value = serde_json::from_slice(stdout).expect("valid SARIF JSON");
    let loc = &sarif["runs"][0]["results"][0]["locations"][0]["physicalLocation"];
    loc["artifactLocation"]["uri"]
        .as_str()
        .expect("located SARIF result")
        .to_string()
}

#[test]
fn o3_absolute_scan_path_under_cwd_emits_relative_sarif_uri() {
    let root = std::env::temp_dir().join(format!("mcp-vol-o3-rel-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let src_dir = root.join("src");
    fs::create_dir_all(&src_dir).unwrap();
    fs::write(
        src_dir.join("server.ts"),
        "server.tool(\"get_item\", \"\", {}, async () => ({}));\n",
    )
    .unwrap();

    let src_arg = src_dir.to_str().unwrap();
    let output = Command::new(bin())
        .current_dir(&root)
        .args(["scan", src_arg, "--format", "sarif", "--fail-on", "none"])
        .output()
        .expect("run mcp-vol scan with absolute path inside cwd");
    assert!(
        output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(first_sarif_uri(&output.stdout), "src/server.ts");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn o3_guard_relative_and_outside_cwd_absolute_paths_behave_as_expected() {
    let pid = std::process::id();
    let cwd_root = std::env::temp_dir().join(format!("mcp-vol-o3-cwd-{pid}"));
    let outside_root = std::env::temp_dir().join(format!("mcp-vol-o3-out-{pid}"));
    let _ = fs::remove_dir_all(&cwd_root);
    let _ = fs::remove_dir_all(&outside_root);

    fs::create_dir_all(cwd_root.join("src")).unwrap();
    fs::create_dir_all(outside_root.join("src")).unwrap();
    fs::write(
        cwd_root.join("src/server.ts"),
        "server.tool(\"get_item\", \"\", {}, async () => ({}));\n",
    )
    .unwrap();
    fs::write(
        outside_root.join("src/server.ts"),
        "server.tool(\"get_item\", \"\", {}, async () => ({}));\n",
    )
    .unwrap();

    let rel_out = Command::new(bin())
        .current_dir(&cwd_root)
        .args(["scan", "./src", "--format", "sarif", "--fail-on", "none"])
        .output()
        .expect("run mcp-vol scan ./src");
    assert!(rel_out.status.success());
    assert_eq!(first_sarif_uri(&rel_out.stdout), "src/server.ts");

    let outside_src = outside_root.join("src");
    let outside_arg = outside_src.to_str().unwrap();
    let out_out = Command::new(bin())
        .current_dir(&cwd_root)
        .args([
            "scan",
            outside_arg,
            "--format",
            "sarif",
            "--fail-on",
            "none",
        ])
        .output()
        .expect("run mcp-vol scan outside cwd");
    assert!(out_out.status.success());
    let out_uri = first_sarif_uri(&out_out.stdout);
    assert!(
        out_uri.ends_with("/src/server.ts") && out_uri != "src/server.ts",
        "{out_uri}"
    );
    assert!(!out_uri.contains('\\'), "SARIF URI must use `/`: {out_uri}");

    let _ = fs::remove_dir_all(&cwd_root);
    let _ = fs::remove_dir_all(&outside_root);
}
