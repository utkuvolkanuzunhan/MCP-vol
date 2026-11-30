//! Regression tests for scoring, diffing, and report rendering (`auditor.rs`, `model.rs`,
//! `sarif.rs`): each test reproduces a defect found in the November 2026 core audit.

use mcp_vol::{diff_reports, Auditor, Catalog, SourceLocation, ToolHints, ToolSpec};
use serde_json::{json, Map, Value};

fn schema(val: Value) -> Map<String, Value> {
    val.as_object().unwrap().clone()
}

fn hints() -> ToolHints {
    ToolHints {
        title: None,
        read_only_hint: Some(true),
        destructive_hint: Some(false),
        idempotent_hint: Some(true),
        open_world_hint: Some(false),
    }
}

fn param(documented: bool) -> Value {
    if documented {
        json!({ "type": "string", "description": "Exact customer identifier." })
    } else {
        json!({ "type": "string" })
    }
}

fn lookup_tool(params: &[(&str, bool)]) -> ToolSpec {
    let mut props = Map::new();
    for (name, documented) in params {
        props.insert((*name).to_string(), param(*documented));
    }
    ToolSpec::new(
        "lookup_customer",
        Some("Reads one customer record from the local CRM cache and returns it as JSON."),
        schema(json!({ "type": "object", "properties": props })),
    )
    .with_annotations(hints())
}

fn audit(tools: Vec<ToolSpec>) -> mcp_vol::AuditReport {
    Auditor::default().audit(&Catalog::new(tools))
}

#[test]
fn documenting_one_of_two_parameters_is_not_a_regression() {
    let baseline = audit(vec![lookup_tool(&[
        ("customer_ref", false),
        ("zone_ref", false),
    ])]);
    let current = audit(vec![lookup_tool(&[
        ("customer_ref", true),
        ("zone_ref", false),
    ])]);
    assert!(baseline.findings.iter().any(|f| f.code == "VOL009"));
    assert!(current.findings.iter().any(|f| f.code == "VOL009"));

    let diff = diff_reports(&baseline, &current);
    assert!(
        !diff.regressed,
        "improvement reported as regression: {:?}",
        diff.new_findings
    );
    assert!(
        diff.new_findings.iter().all(|f| f.code != "VOL009"),
        "{:?}",
        diff.new_findings
    );
}

#[test]
fn a_newly_undocumented_parameter_is_still_a_regression() {
    let baseline = audit(vec![lookup_tool(&[
        ("customer_ref", true),
        ("zone_ref", false),
    ])]);
    let current = audit(vec![lookup_tool(&[
        ("customer_ref", true),
        ("zone_ref", false),
        ("account_ref", false),
    ])]);
    let diff = diff_reports(&baseline, &current);
    assert!(diff.regressed);
    assert!(diff.new_findings.iter().any(|f| f.code == "VOL009"));

    // Fully fixing the tool resolves the finding.
    let fixed = audit(vec![lookup_tool(&[
        ("customer_ref", true),
        ("zone_ref", true),
    ])]);
    let diff = diff_reports(&baseline, &fixed);
    assert!(!diff.regressed);
    assert!(diff.resolved_findings.iter().any(|f| f.code == "VOL009"));
}

#[test]
fn duplicate_tool_names_each_get_a_fingerprint() {
    let a = lookup_tool(&[("customer_ref", true)]);
    let mut b = lookup_tool(&[("customer_ref", true)]);
    b.description = Some("Reads one archived customer record and returns it as JSON.".into());
    let report = audit(vec![a.clone(), b.clone()]);
    assert_eq!(
        report.tool_fingerprints.len(),
        2,
        "{:?}",
        report.tool_fingerprints
    );

    // Changing only the second copy must show up as a modification.
    let mut b2 = b.clone();
    b2.description = Some("Reads one deleted customer record and returns it as JSON.".into());
    let changed = audit(vec![a, b2]);
    let diff = diff_reports(&report, &changed);
    assert!(diff.cache_busting_change);
    assert_eq!(diff.modified_tools.len(), 1, "{diff:?}");
}

/// A hostile tool name must not break out of its table row or embed remote images.
const HOSTILE_NAME: &str = "evil`tool\n| injected | row |\n![x](https://attacker.example/p.png)";

fn hostile_report() -> mcp_vol::AuditReport {
    audit(vec![ToolSpec::new(
        HOSTILE_NAME,
        None::<String>,
        Map::new(),
    )])
}

fn table_rows_after(markdown: &str, heading: &str) -> Vec<String> {
    markdown
        .split(heading)
        .nth(1)
        .unwrap_or("")
        .lines()
        .skip_while(|l| !l.starts_with('|'))
        .take_while(|l| l.starts_with('|'))
        .map(str::to_string)
        .collect()
}

/// Drops the double-backtick code spans used for the hostile name (code spans are inert).
fn outside_code_spans(markdown: &str) -> String {
    markdown.split("``").step_by(2).collect()
}

#[test]
fn audit_markdown_escapes_tool_names_and_messages() {
    let report = hostile_report();
    assert!(!report.findings.is_empty());
    let md = report.to_markdown();
    let rows = table_rows_after(&md, "#### Findings");
    // Header + separator + one row per finding: nothing injected.
    assert_eq!(rows.len(), 2 + report.findings.len(), "{md}");
    assert!(!outside_code_spans(&md).contains("![x]("), "{md}");
    assert!(!md.contains("\n| injected"), "{md}");
}

#[test]
fn repair_plan_markdown_escapes_tool_names() {
    let md = hostile_report().to_repair_plan().to_markdown();
    assert!(!outside_code_spans(&md).contains("![x]("), "{md}");
    assert!(!md.contains("\n| injected"), "{md}");
    let headings = md.lines().filter(|l| l.starts_with("### ")).count();
    assert_eq!(headings, 1, "{md}");
}

#[test]
fn sarif_uris_use_forward_slashes() {
    let tool =
        ToolSpec::new("lookup", None::<String>, Map::new()).with_source_location(SourceLocation {
            file: r"src\tools\lookup.rs".into(),
            line: 3,
            column: 1,
        });
    let sarif: Value = serde_json::from_str(&audit(vec![tool]).to_sarif_json().unwrap()).unwrap();
    let uri = &sarif["runs"][0]["results"][0]["locations"][0]["physicalLocation"]
        ["artifactLocation"]["uri"];
    assert_eq!(uri, "src/tools/lookup.rs");
}
