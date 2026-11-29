//! Demonstrates zero-build static source scanning across Rust (`rmcp`),
//! TypeScript (`@modelcontextprotocol/sdk`), and Python (`FastMCP`) source files,
//! emitting SARIF 2.1.0 with exact `file:line:column` `physicalLocation`s.
use mcp_vol::prelude::*;

fn main() {
    let rust_src = r#"
#[tool(description = "")]
async fn get_invoice(Parameters(req): Parameters<InvoiceReq>) -> Result<String, String> {
    Ok(String::new())
}
"#;

    let ts_src = r#"
server.registerTool("search_docs", {
  description: "Searches markdown docs and returns matching snippets.",
  inputSchema: z.object({
    query: z.string().describe("Search query string."),
    limit: z.number().describe("Max snippets returned.")
  })
}, async () => ({}));
"#;

    let py_src = r#"
@mcp.tool()
def list_deployments(env: str):
    """Lists recent deployments in a target environment and returns JSON."""
    return []
"#;

    let mut tools = Vec::new();
    tools.extend(scan_source_str(
        "src/billing.rs",
        rust_src,
        SourceLanguage::Rust,
    ));
    tools.extend(scan_source_str(
        "src/docs.ts",
        ts_src,
        SourceLanguage::TypeScript,
    ));
    tools.extend(scan_source_str(
        "src/ops.py",
        py_src,
        SourceLanguage::Python,
    ));

    let catalog = Catalog::new(tools);
    assert_eq!(
        catalog.len(),
        3,
        "expected 3 extracted tools (Rust + TS + Python)"
    );
    let report = Auditor::default().audit(&catalog);
    println!("{}", report.to_text());

    #[cfg(feature = "sarif")]
    {
        let sarif = report.to_sarif_json().expect("serialize SARIF 2.1.0");
        println!("SARIF payload bytes: {}", sarif.len());
    }
}
