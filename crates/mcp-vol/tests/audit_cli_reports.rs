//! Regression and guard tests for CLI/report/fix/diff/compose audit findings
//! (O1, O2, D5, F15, F17, F23).

use mcp_vol::{
    apply_patches, compare_rankers, compose_catalogs, diff_reports, json_schema_for, AuditConfig,
    AuditReport, Auditor, Bm25Ranker, Catalog, EvalCase, EvalSuite, PatchConfidence, SchemaTarget,
    ToolHints, ToolSpec,
};
use serde_json::{json, Map, Value};

fn schema(val: Value) -> Map<String, Value> {
    val.as_object().unwrap().clone()
}

fn clean_hints() -> ToolHints {
    ToolHints {
        title: None,
        read_only_hint: Some(true),
        destructive_hint: Some(false),
        idempotent_hint: Some(true),
        open_world_hint: Some(false),
    }
}

/// Drops inline backtick code spans (which are inert in GFM) so assertions inspect only
/// rendered prose outside code spans.
fn strip_code_spans(markdown: &str) -> String {
    let bytes = markdown.as_bytes();
    let mut out = String::with_capacity(markdown.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let ticks = i - start;
            let fence = &markdown[start..i];
            if let Some(rel) = markdown[i..].find(fence) {
                i += rel + ticks;
                continue;
            }
            out.push_str(fence);
        } else {
            let ch = markdown[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

#[test]
fn o1_apply_patches_medium_does_not_add_errors_or_drop_score() {
    let raw = r#"[
        {"name":"list items","description":"Lists every inventory item stored in the local warehouse database.","inputSchema":{"type":"object","properties":{}},"annotations":{"readOnlyHint":true}},
        {"name":"list_items","description":"Lists all archived inventory items kept in cold storage backups.","inputSchema":{"type":"object","properties":{}},"annotations":{"readOnlyHint":true}}
    ]"#;
    let catalog = Catalog::from_mcp_json(raw).unwrap();
    let (fixed, report) = apply_patches(&catalog, &AuditConfig::default(), PatchConfidence::Medium);
    assert!(
        report.errors_after <= report.errors_before,
        "medium patches introduced errors: {report:?}"
    );
    assert!(
        report.score_after >= report.score_before,
        "medium patches lowered overall score: {report:?}"
    );
    let reaudit = Auditor::default().audit(&fixed);
    assert_eq!(reaudit.summary.error_count, report.errors_after);
}

#[test]
fn o1_guard_apply_patches_still_applies_safe_medium_fixes() {
    let raw = r#"[{
        "name": "list_items",
        "description": "Lists every inventory item stored in the local warehouse database.",
        "inputSchema": {"type": "object", "properties": {}},
        "annotations": {"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}
    }]"#;
    let catalog = Catalog::from_mcp_json(raw).unwrap();
    let (fixed, report) = apply_patches(&catalog, &AuditConfig::default(), PatchConfidence::Medium);
    assert_eq!(report.applied_patch_count, 1, "{report:?}");
    assert!(report.score_after >= report.score_before, "{report:?}");
    assert!(fixed
        .get("list_items")
        .unwrap()
        .parameter_names()
        .contains(&"limit"));
}

#[test]
fn o2_diff_reports_detects_tool_reordering() {
    let alpha = ToolSpec::new(
        "alpha_tool",
        Some("Reads alpha metrics from local memory and returns JSON."),
        schema(json!({"type": "object"})),
    )
    .with_annotations(clean_hints());
    let beta = ToolSpec::new(
        "beta_tool",
        Some("Reads beta metrics from local memory and returns JSON."),
        schema(json!({"type": "object"})),
    )
    .with_annotations(clean_hints());

    let baseline = Auditor::default().audit(&Catalog::new([alpha.clone(), beta.clone()]));
    let swapped = Auditor::default().audit(&Catalog::new([beta, alpha]));
    let diff = diff_reports(&baseline, &swapped);

    assert!(
        diff.cache_busting_change,
        "swapping tool order must invalidate prompt cache: {diff:?}"
    );
    assert!(diff.added_tools.is_empty());
    assert!(diff.removed_tools.is_empty());
    assert!(diff.modified_tools.is_empty());

    let diff_json = serde_json::to_value(&diff).unwrap();
    assert_eq!(
        diff_json["reordered_tools"],
        json!(["alpha_tool", "beta_tool"])
    );
}

#[test]
fn o2_guard_same_order_and_legacy_baseline_stay_stable() {
    let alpha = ToolSpec::new(
        "alpha_tool",
        Some("Reads alpha metrics from local memory and returns JSON."),
        schema(json!({"type": "object"})),
    )
    .with_annotations(clean_hints());
    let beta = ToolSpec::new(
        "beta_tool",
        Some("Reads beta metrics from local memory and returns JSON."),
        schema(json!({"type": "object"})),
    )
    .with_annotations(clean_hints());
    let gamma = ToolSpec::new(
        "gamma_tool",
        Some("Reads gamma metrics from local memory and returns JSON."),
        schema(json!({"type": "object"})),
    )
    .with_annotations(clean_hints());

    let baseline = Auditor::default().audit(&Catalog::new([alpha.clone(), beta.clone()]));
    let same_order = Auditor::default().audit(&Catalog::new([alpha.clone(), beta.clone()]));
    let same_diff = diff_reports(&baseline, &same_order);
    assert!(!same_diff.cache_busting_change, "{same_diff:?}");

    // Legacy baseline JSON without `tool_order` loads cleanly and reports no order drift.
    let swapped = Auditor::default().audit(&Catalog::new([beta.clone(), alpha.clone()]));
    let mut legacy_val = serde_json::to_value(&baseline).unwrap();
    if let Some(obj) = legacy_val.as_object_mut() {
        obj.remove("tool_order");
    }
    let legacy_baseline: AuditReport = serde_json::from_value(legacy_val).unwrap();
    let legacy_diff = diff_reports(&legacy_baseline, &swapped);
    assert!(
        !legacy_diff.cache_busting_change,
        "legacy baseline without tool_order must stay stable: {legacy_diff:?}"
    );

    // Inserting a new tool without changing existing relative order is not a reorder.
    let inserted = Auditor::default().audit(&Catalog::new([alpha, gamma, beta]));
    let insert_diff = diff_reports(&baseline, &inserted);
    assert!(insert_diff.cache_busting_change);
    assert_eq!(insert_diff.added_tools, vec!["gamma_tool"]);
    let insert_json = serde_json::to_value(&insert_diff).unwrap();
    if let Some(reordered) = insert_json.get("reordered_tools").and_then(Value::as_array) {
        assert!(reordered.is_empty(), "{insert_json}");
    }
}

#[test]
fn d5_markdown_reports_escape_mentions_and_bare_urls() {
    let tool = ToolSpec::new(
        "@octocat see https://x.y",
        None::<String>,
        schema(json!({
            "type": "object",
            "properties": {
                "ext": { "$ref": "https://x.y/@octocat", "description": "External schema." }
            }
        })),
    );
    let report = Auditor::default().audit(&Catalog::new([tool]));
    let audit_md = report.to_markdown();
    let outside = strip_code_spans(&audit_md);
    assert!(!outside.contains("@octocat"), "{audit_md}");
    assert!(!outside.contains("https://"), "{audit_md}");
    assert!(outside.contains("&#64;octocat"), "{audit_md}");
    assert!(outside.contains("https:&#47;&#47;x.y"), "{audit_md}");
    // Code spans keep the literal text untouched so backtick identifiers stay readable.
    assert!(
        audit_md.contains("`@octocat see https://x.y`"),
        "{audit_md}"
    );

    let plan_md = report.to_repair_plan().to_markdown();
    let plan_outside = strip_code_spans(&plan_md);
    assert!(!plan_outside.contains("@octocat"), "{plan_md}");
    assert!(!plan_outside.contains("https://"), "{plan_md}");

    let catalog = Catalog::new([
        ToolSpec::new(
            "get_weather",
            Some("Returns current weather forecast in JSON."),
            schema(json!({"type": "object"})),
        ),
        ToolSpec::new(
            "get_time",
            Some("Returns current UTC clock time in JSON."),
            schema(json!({"type": "object"})),
        ),
    ]);
    let suite = EvalSuite::new([EvalCase {
        id: "c1".into(),
        query: "weather forecast @octocat see https://x.y".into(),
        expected_tool: "get_time".into(),
        acceptable_tools: vec![],
    }]);
    let eval_md = suite.run(&catalog, &Bm25Ranker::default(), 2).to_markdown();
    let eval_outside = strip_code_spans(&eval_md);
    assert!(!eval_outside.contains("@octocat"), "{eval_md}");
    assert!(!eval_outside.contains("https://"), "{eval_md}");
    assert!(eval_outside.contains("&#64;octocat"), "{eval_md}");
    assert!(eval_outside.contains("https:&#47;&#47;x.y"), "{eval_md}");
}

#[test]
fn f15_compose_deduplicates_exact_duplicates_and_avoids_phantom_overlaps() {
    let mk_issue = |desc: &str| {
        ToolSpec::new(
            "create_issue",
            Some(desc),
            schema(json!({
                "type": "object",
                "properties": { "title": { "type": "string", "description": "Issue title." } }
            })),
        )
        .with_annotations(clean_hints())
    };
    let s1 = Catalog::new([
        mk_issue("Creates a primary issue record and returns its URL."),
        mk_issue("Creates a secondary issue record and returns its URL."),
    ]);
    let s2 = Catalog::new([mk_issue(
        "Creates a gitlab issue record and returns its URL.",
    )]);
    let s3 = Catalog::new([mk_issue("Creates a jira issue record and returns its URL.")]);
    let dup_report = compose_catalogs(
        &[("s1".into(), s1), ("s2".into(), s2), ("s3".into(), s3)],
        &AuditConfig::default(),
    );
    // 3 distinct servers all exporting `create_issue` produce exactly 3 unique pairs:
    // (s1, s2), (s1, s3), (s2, s3).
    assert_eq!(
        dup_report.cross_server_exact_duplicates, 3,
        "{dup_report:?}"
    );
    assert_eq!(
        dup_report.cross_server_collisions.len(),
        3,
        "{dup_report:?}"
    );

    // Phantom semantic overlap + source_server attribution check.
    let helpdesk_props = json!({
        "type": "object",
        "properties": {
            "query": { "type": "string", "description": "Ticket search keywords." },
            "limit": { "type": "integer", "description": "Maximum tickets returned." }
        }
    });
    let s1_overlap = Catalog::new([
        ToolSpec::new(
            "alpha_records",
            Some("Searches support tickets in the helpdesk queue and returns matching ticket summaries."),
            schema(helpdesk_props.clone()),
        )
        .with_annotations(clean_hints()),
        ToolSpec::new(
            "beta_records",
            Some("Searches support tickets in the helpdesk queue and returns matching ticket summaries."),
            schema(helpdesk_props),
        )
        .with_annotations(clean_hints()),
    ]);
    let s2_unrelated = Catalog::new([ToolSpec::new(
        "alpha_records",
        Some("Calculates quarterly payroll tax withholdings for regional bank transfers and returns USD totals."),
        schema(json!({
            "type": "object",
            "properties": { "payroll_cycle": { "type": "string" } }
        })),
    )
    .with_annotations(clean_hints())]);

    let report = compose_catalogs(
        &[("s1".into(), s1_overlap), ("s2".into(), s2_unrelated)],
        &AuditConfig::default(),
    );
    assert!(
        !report
            .cross_server_collisions
            .iter()
            .any(|c| !c.exact_name_duplicate
                && (c.tool_a == "beta_records" || c.tool_b == "beta_records")),
        "phantom cross-server collision fabricated: {:?}",
        report.cross_server_collisions
    );
    let vol009 = report
        .combined_audit
        .findings
        .iter()
        .find(|f| f.code == "VOL009" && f.tool == "alpha_records")
        .expect("s2::alpha_records has an undocumented payroll_cycle parameter");
    assert_eq!(
        vol009.source_server.as_deref(),
        Some("s2"),
        "finding on s2::alpha_records misattributed: {vol009:?}"
    );

    // Guard: genuine cross-server semantic overlap is still reported.
    let real_a = Catalog::new([ToolSpec::new(
        "search_tickets",
        Some("Searches support tickets by keyword and returns matching summaries."),
        schema(json!({
            "type": "object",
            "properties": { "query": { "type": "string", "description": "Search text." } }
        })),
    )
    .with_annotations(clean_hints())]);
    let real_b = Catalog::new([ToolSpec::new(
        "find_tickets",
        Some("Finds support tickets by keyword and returns matching summaries."),
        schema(json!({
            "type": "object",
            "properties": { "query": { "type": "string", "description": "Search text." } }
        })),
    )
    .with_annotations(clean_hints())]);
    let real_report = compose_catalogs(
        &[("a".into(), real_a), ("b".into(), real_b)],
        &AuditConfig::default(),
    );
    assert_eq!(real_report.cross_server_semantic_collisions, 1);
}

#[test]
fn f15_duplicate_tool_names_keep_unresolved_and_scores_per_instance() {
    let resolved_missing = ToolSpec::new(
        "fetch_data",
        None::<String>,
        schema(json!({"type": "object"})),
    )
    .with_annotations(clean_hints());
    let unresolved_missing = ToolSpec::new(
        "fetch_data",
        None::<String>,
        schema(json!({"type": "object"})),
    )
    .with_annotations(clean_hints())
    .with_unresolved("/description");

    for pair in [
        vec![resolved_missing.clone(), unresolved_missing.clone()],
        vec![unresolved_missing, resolved_missing],
    ] {
        let rep = Auditor::default().audit(&Catalog::new(pair));
        let vol001_count = rep.findings.iter().filter(|f| f.code == "VOL001").count();
        assert_eq!(
            vol001_count, 1,
            "only the resolved missing-description copy should emit VOL001: {:?}",
            rep.findings
        );
    }

    // Per-instance ToolScore bookkeeping: a defect on the second copy must not penalize the first.
    let clean_copy = ToolSpec::new(
        "fetch_data",
        Some("Reads cached telemetry records from memory and returns JSON."),
        schema(json!({
            "type": "object",
            "properties": { "record_id": { "type": "string", "description": "Record ID." } }
        })),
    )
    .with_annotations(clean_hints());
    let broken_copy = ToolSpec::new(
        "fetch_data",
        None::<String>,
        schema(json!({
            "type": "object",
            "properties": { "raw_key": { "type": "string" } }
        })),
    )
    .with_annotations(clean_hints());

    let rep = Auditor::default().audit(&Catalog::new([clean_copy, broken_copy]));
    assert_eq!(rep.tool_scores.len(), 2);
    assert_eq!(rep.tool_scores[0].error_count, 1, "{:?}", rep.tool_scores);
    assert_eq!(rep.tool_scores[1].error_count, 3, "{:?}", rep.tool_scores);
    assert!(
        rep.tool_scores[0].overall > rep.tool_scores[1].overall,
        "{:?}",
        rep.tool_scores
    );
}

#[test]
fn f17_ranker_comparison_markdown_escapes_winner_and_ranker_names() {
    let catalog = Catalog::new([ToolSpec::new(
        "get_status",
        Some("Reads service health status and returns JSON."),
        schema(json!({"type": "object"})),
    )]);
    let suite = EvalSuite::new([EvalCase {
        id: "c1".into(),
        query: "service health status".into(),
        expected_tool: "get_status".into(),
        acceptable_tools: vec![],
    }]);

    let hostile = "a|b`c\n![x](https://evil.example/p.png)";
    let md =
        compare_rankers(&suite, &catalog, &[(hostile, &Bm25Ranker::default())], 3).to_markdown();
    let heading = md.lines().next().unwrap_or("");
    assert!(heading.starts_with("### "), "{md}");
    assert!(!strip_code_spans(heading).contains("!["), "{md}");

    let table_rows: Vec<&str> = md.lines().filter(|l| l.starts_with('|')).collect();
    assert_eq!(
        table_rows.len(),
        3,
        "hostile ranker label split the Markdown table:\n{md}"
    );
    let data_row = table_rows[2];
    let unescaped_pipes = data_row.replace("\\|", "").matches('|').count();
    assert_eq!(unescaped_pipes, 7, "unescaped pipe in row: {data_row}");
    assert!(!strip_code_spans(&md).contains("!["), "{md}");

    // Guard: ordinary ranker names still render cleanly as single-backtick code spans.
    let normal_md =
        compare_rankers(&suite, &catalog, &[("bm25", &Bm25Ranker::default())], 3).to_markdown();
    assert!(normal_md.contains("Winner: **`bm25`**"), "{normal_md}");
    assert!(normal_md.contains("| `bm25` |"), "{normal_md}");
}

#[test]
fn f23_audit_config_schema_allows_dollar_schema_property() {
    let schema = json_schema_for(SchemaTarget::AuditConfig);
    assert_eq!(schema["additionalProperties"], json!(false));
    assert_eq!(
        schema["properties"]["$schema"]["type"],
        json!("string"),
        "AuditConfig schema must declare `$schema`: {schema}"
    );
}
