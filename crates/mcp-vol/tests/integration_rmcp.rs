#![cfg(feature = "rmcp")]

use std::sync::Arc;

use mcp_vol::{Auditor, Catalog};
use rmcp::model::{JsonObject, Tool, ToolAnnotations};
use serde_json::json;

fn json_obj(val: serde_json::Value) -> Arc<JsonObject> {
    Arc::new(val.as_object().unwrap().clone())
}

#[test]
fn converts_and_audits_rmcp_v3_tools() {
    let clean_tool = Tool::new(
        "list_crates",
        "Lists Rust crates in the current workspace with version and dependency metadata. Read-only inspection; does not modify Cargo.toml.",
        json_obj(json!({
            "type": "object",
            "properties": {
                "include_dev": {
                    "type": "boolean",
                    "description": "Whether to include dev-dependencies in the output."
                }
            }
        })),
    )
    .with_title("List Workspace Crates")
    .with_annotations(ToolAnnotations::from_raw(
        Some("List Workspace Crates".into()),
        Some(true),
        Some(false),
        Some(true),
        Some(false),
    ));

    let buggy_tool = Tool::new(
        "delete_workspace_cache",
        "Deletes target build artifacts permanently from disk.",
        json_obj(json!({
            "type": "object",
            "properties": {
                "profile": { "type": "string" }
            }
        })),
    )
    .with_annotations(ToolAnnotations::from_raw(
        None,
        Some(true), // Contradicts "delete"!
        Some(false),
        Some(true),
        Some(false),
    ));

    let tools = vec![clean_tool, buggy_tool];
    let catalog = Catalog::from_rmcp(&tools);
    assert_eq!(catalog.len(), 2);

    let report = Auditor::default().audit(&catalog);
    assert!(!report.passed());
    assert!(report
        .findings
        .iter()
        .any(|f| f.code == "VOL006" && f.tool == "delete_workspace_cache"));
    assert!(report
        .findings
        .iter()
        .any(|f| f.code == "VOL009" && f.tool == "delete_workspace_cache"));
    assert!(report.findings.iter().all(|f| f.tool != "list_crates"));
}

#[test]
fn audit_rmcp_and_assert_rmcp_tools_clean_facades_work() {
    use mcp_vol::prelude::*;

    let clean_tool = Tool::new(
        "get_workspace_info",
        "Reads Cargo workspace package metadata from memory without modifying files.",
        json_obj(json!({ "type": "object" })),
    )
    .with_annotations(ToolAnnotations::from_raw(
        None,
        Some(true),
        Some(false),
        Some(true),
        Some(false),
    ));

    let report = audit_rmcp(std::slice::from_ref(&clean_tool));
    assert!(report.passed());
    assert_rmcp_tools_clean(&[clean_tool]);
}

#[test]
#[should_panic(expected = "mcp-vol audit failed for rmcp tools")]
fn assert_rmcp_tools_clean_panics_with_repair_plan_on_error() {
    let broken = Tool::new("broken_tool", "", json_obj(json!({ "type": "object" })));
    mcp_vol::assert_rmcp_tools_clean(&[broken]);
}
