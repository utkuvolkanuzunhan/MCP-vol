use mcp_vol::prelude::*;

fn main() {
    let catalog_json = r#"{
      "tools": [
        {
          "name": "search",
          "description": "Searches documents for text.",
          "inputSchema": {
            "type": "object",
            "properties": {
              "query": { "type": "string" }
            },
            "required": ["query"]
          }
        },
        {
          "name": "find_docs",
          "description": "Finds documents matching a text query.",
          "inputSchema": {
            "type": "object",
            "properties": {
              "query": { "type": "string" }
            },
            "required": ["query"]
          }
        }
      ]
    }"#;

    let catalog = Catalog::from_mcp_json(catalog_json).expect("valid MCP JSON");
    let report = Auditor::new(AuditConfig::default()).audit(&catalog);
    println!("{}", report.to_json_pretty().expect("serialize report"));

    let patches = suggest_patches(&catalog, &report);
    eprintln!(
        "Generated {} deterministic RFC 6902 patch(es).",
        patches.patch_count
    );
}
