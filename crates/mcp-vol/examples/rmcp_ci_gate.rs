use std::sync::Arc;

use mcp_vol::prelude::*;
use rmcp::model::{JsonObject, Tool, ToolAnnotations};
use serde_json::json;

fn main() {
    let schema: Arc<JsonObject> = Arc::new(
        json!({
            "type": "object",
            "properties": {
                "repo": {
                    "type": "string",
                    "description": "Target repository in owner/name format."
                }
            },
            "required": ["repo"]
        })
        .as_object()
        .unwrap()
        .clone(),
    );

    let tools = vec![Tool::new(
        "list_open_issues",
        "Lists open GitHub issues for a single repository, capped at 50 results per page. Use this to browse issues; for cross-repo keyword search use search_issues. Read-only operation.",
        schema,
    )
    .with_title("List Open Issues")
    .with_annotations(ToolAnnotations::from_raw(
        Some("List Open Issues".into()),
        Some(true),
        Some(false),
        Some(true),
        Some(true),
    ))];

    let report = audit_rmcp(&tools);
    println!("{}", report.to_text());
    assert_rmcp_tools_clean(&tools);
}
