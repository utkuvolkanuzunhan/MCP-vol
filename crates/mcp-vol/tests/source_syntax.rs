//! The syntax sanity check must flag a source with a deleted bracket, quote or colon (so the
//! playground and `scan` stop showing the unchanged score of a file that cannot run) and must
//! stay silent on every valid file, including this repository's own code.

use std::path::{Path, PathBuf};

use mcp_vol::{check_source_syntax, scan_path, SourceLanguage};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn valid_repository_sources_have_no_syntax_issues() {
    // Every Rust file in the workspace (including the scanner's own tricky test strings),
    // the TS/Py/Go fixtures, and the JS/Python helper scripts are valid code.
    for rel in ["crates", "playground", "packaging", "docs/demo", "examples"] {
        let report = scan_path(&repo_root().join(rel)).expect("scan");
        assert!(
            report.syntax_issues.is_empty(),
            "false syntax warning in {rel}: {:#?}",
            report.syntax_issues
        );
    }
}

#[test]
fn deleted_characters_in_a_valid_server_are_flagged() {
    let ts = r#"import { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import { z } from "zod";

const server = new McpServer({ name: "demo", version: "1.0.0" });
const SLUG = /^\w+$/;

server.registerTool(
  "get_issue",
  {
    description: `Reads one issue by its slug and returns it as JSON.`,
    inputSchema: { slug: z.string().regex(SLUG).describe("Issue slug.") },
  },
  async ({ slug }) => ({ content: [{ type: "text", text: String(slug) }] }),
);
"#;
    assert!(check_source_syntax("server.ts", ts, SourceLanguage::TypeScript).is_empty());

    // Remove each bracket or quote in turn: every single deletion must be reported.
    let positions: Vec<usize> = ts
        .char_indices()
        .filter(|(_, c)| matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '"' | '`'))
        .map(|(i, _)| i)
        .collect();
    assert!(positions.len() > 30);
    for i in positions {
        let mut broken = ts.to_string();
        broken.remove(i);
        let issues = check_source_syntax("server.ts", &broken, SourceLanguage::TypeScript);
        assert_eq!(
            issues.len(),
            1,
            "deleting byte {i} ({:?}) went unnoticed",
            &ts[i..=i]
        );
    }
}

#[test]
fn deleted_characters_in_python_rust_and_go_are_flagged() {
    let py = "@mcp.tool()\ndef get_weather(city: str) -> str:\n    \"\"\"Gets the weather.\"\"\"\n    return city\n";
    let rs = "#[tool(description = \"Gets the weather.\")]\nasync fn get_weather(&self, city: String) -> String {\n    city\n}\n";
    let go = "s.AddTool(mcp.NewTool(\"get_weather\", mcp.WithDescription(\"Gets the weather.\")), handler)\n";
    for (src, lang) in [
        (py, SourceLanguage::Python),
        (rs, SourceLanguage::Rust),
        (go, SourceLanguage::Go),
    ] {
        assert!(check_source_syntax("f", src, lang).is_empty(), "{lang:?}");
        for (i, c) in src.char_indices() {
            if !matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '"') {
                continue;
            }
            let mut broken = src.to_string();
            broken.remove(i);
            assert_eq!(
                check_source_syntax("f", &broken, lang).len(),
                1,
                "{lang:?}: deleting {c:?} at {i} went unnoticed"
            );
        }
    }
    // Python headers need their colon.
    let no_colon = py.replace("-> str:", "-> str");
    assert_eq!(
        check_source_syntax("f", &no_colon, SourceLanguage::Python).len(),
        1
    );
}

#[test]
fn scan_report_lists_the_broken_file() {
    let dir = std::env::temp_dir().join(format!("mcp-vol-syntax-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("server.py");
    std::fs::write(
        &file,
        "@mcp.tool()\ndef get_weather(city: str -> str:\n    \"\"\"Gets the weather.\"\"\"\n    return city\n",
    )
    .unwrap();
    let report = scan_path(&file).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(report.syntax_issues.len(), 1, "{report:#?}");
    assert_eq!(report.syntax_issues[0].line, 2);
    let json = report.to_json_compact().unwrap();
    assert!(json.contains("\"syntax_issues\""));
}
