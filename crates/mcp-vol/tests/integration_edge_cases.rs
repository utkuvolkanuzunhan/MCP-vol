use std::time::Instant;

use mcp_vol::{
    AuditConfig, Auditor, Bm25Ranker, Catalog, EvalCase, EvalSuite, HybridRanker, Severity,
    TfIdfRanker, ToolHints, ToolSpec,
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

#[test]
fn deep_nested_and_ref_schema_defects_are_caught_without_cycles() {
    let tool = ToolSpec::new(
        "search_orders",
        Some("Searches customer orders in local storage; returns at most 50 matches."),
        schema(json!({
            "type": "object",
            "$defs": {
                "DateWindow": {
                    "type": "object",
                    "properties": {
                        "start_date": { "type": ["string", "null"], "description": "Window start." }
                    }
                },
                "CycleNode": {
                    "type": "object",
                    "properties": {
                        "next": { "$ref": "#/$defs/CycleNode", "description": "Next linked node." }
                    }
                }
            },
            "properties": {
                "window": { "$ref": "#/$defs/DateWindow", "description": "Date range filter." },
                "filters": {
                    "type": "array",
                    "description": "Filter predicates.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "status": { "type": "string", "description": "Lifecycle filter." },
                            "tag": { "type": "string" }
                        }
                    }
                },
                "limit": { "type": "integer", "description": "Max rows returned." },
                "tree": { "$ref": "#/$defs/CycleNode", "description": "Cyclic ref test." }
            }
        })),
    )
    .with_annotations(clean_hints());

    let report = Auditor::default().audit(&Catalog::new([tool]));
    // Nested missing description (`filters[].tag`)
    let vol009 = report.findings.iter().find(|f| f.code == "VOL009").unwrap();
    assert!(vol009.message.contains("filters[].tag"));
    // Nested unconstrained closed-set string (`filters[].status`)
    let vol010 = report.findings.iter().find(|f| f.code == "VOL010").unwrap();
    assert!(vol010.message.contains("filters[].status"));
    // $ref-resolved nullable date string missing format (`window.start_date`)
    let vol011 = report.findings.iter().find(|f| f.code == "VOL011").unwrap();
    assert!(vol011.message.contains("window.start_date"));
}

#[test]
fn vol016_detects_empty_output_schema_stub() {
    let empty_stub = ToolSpec::new(
        "get_health",
        Some("Returns service health status from memory."),
        schema(json!({"type": "object"})),
    )
    .with_annotations(clean_hints())
    .with_output_schema(schema(json!({"type": "object"})));

    let rich = ToolSpec::new(
        "get_metrics",
        Some("Returns service latency histograms from memory."),
        schema(json!({"type": "object"})),
    )
    .with_annotations(clean_hints())
    .with_output_schema(schema(json!({
        "type": "object",
        "properties": {
            "p99_ms": { "type": "number", "description": "99th percentile latency in milliseconds." }
        }
    })));

    let report = Auditor::default().audit(&Catalog::new([empty_stub, rich]));
    assert!(report
        .findings
        .iter()
        .any(|f| f.code == "VOL016" && f.tool == "get_health"));
    assert!(!report
        .findings
        .iter()
        .any(|f| f.code == "VOL016" && f.tool == "get_metrics"));
}

#[test]
fn vol017_detects_invalid_sep986_and_mixed_catalog_styles() {
    let tools = vec![
        ToolSpec::new(
            "get_user",
            Some("Fetches one user record by ID from local storage. Use this when you have a user ID."),
            schema(json!({"type": "object"})),
        )
        .with_annotations(clean_hints()),
        ToolSpec::new(
            "listUsers",
            Some("Lists users in local storage, capped at 50 results. Use this when browsing users."),
            schema(json!({"type": "object"})),
        )
        .with_annotations(clean_hints()),
        ToolSpec::new(
            "create-team",
            Some("Creates a team record in local storage. Modifies team table; use this for new teams."),
            schema(json!({"type": "object"})),
        )
        .with_annotations(ToolHints {
            read_only_hint: Some(false),
            destructive_hint: Some(false),
            idempotent_hint: Some(false),
            open_world_hint: Some(false),
            ..Default::default()
        }),
        ToolSpec::new(
            "bad tool/name",
            Some("Inspects cluster topology metadata from memory. Use this for diagnostics."),
            schema(json!({"type": "object"})),
        )
        .with_annotations(clean_hints()),
    ];

    let report = Auditor::default().audit(&Catalog::new(tools));
    assert!(report
        .findings
        .iter()
        .any(|f| f.code == "VOL017" && f.tool == "bad tool/name"));
    assert!(report
        .findings
        .iter()
        .any(|f| f.code == "VOL017" && f.tool == "<catalog>"));
}

#[test]
fn vol018_detects_unbounded_list_and_accepts_bounded_list() {
    let unbounded = ToolSpec::new(
        "list_events",
        Some("Lists all audit events stored in the ledger."),
        schema(json!({
            "type": "object",
            "properties": {
                "actor": { "type": "string", "description": "Actor username." }
            }
        })),
    )
    .with_annotations(clean_hints());

    let bounded = ToolSpec::new(
        "list_invoices",
        Some("Lists billing invoices for a customer account."),
        schema(json!({
            "type": "object",
            "properties": {
                "limit": { "type": "integer", "description": "Maximum invoices per page." }
            }
        })),
    )
    .with_annotations(clean_hints());

    let report = Auditor::default().audit(&Catalog::new([unbounded, bounded]));
    assert!(report
        .findings
        .iter()
        .any(|f| f.code == "VOL018" && f.tool == "list_events"));
    assert!(!report
        .findings
        .iter()
        .any(|f| f.code == "VOL018" && f.tool == "list_invoices"));
}

#[test]
fn hybrid_and_tfidf_rankers_handle_paraphrased_queries() {
    let catalog = Catalog::from_mcp_json(
        r#"{
          "tools": [
            {
              "name": "read_text_file",
              "description": "Read the complete contents of a single text file from the file system.",
              "inputSchema": { "type": "object", "properties": { "path": { "type": "string", "description": "File path." } } }
            },
            {
              "name": "read_multiple_files",
              "description": "Read the contents of multiple files simultaneously in one call.",
              "inputSchema": { "type": "object", "properties": { "paths": { "type": "array", "description": "List of file paths." } } }
            }
          ]
        }"#,
    )
    .unwrap();

    let suite = EvalSuite::new([EvalCase {
        id: "batch".into(),
        query: "read several files at once in a single batch call".into(),
        expected_tool: "read_multiple_files".into(),
        acceptable_tools: vec![],
    }]);

    let bm25 = suite.run(&catalog, &Bm25Ranker::default(), 2);
    let tfidf = suite.run(&catalog, &TfIdfRanker::default(), 2);
    let hybrid = suite.run(&catalog, &HybridRanker::default(), 2);

    assert_eq!(bm25.top1_accuracy, 1.0);
    assert_eq!(tfidf.top1_accuracy, 1.0);
    assert_eq!(hybrid.top1_accuracy, 1.0);
    assert!(hybrid.to_markdown().contains("Top-1 Accuracy"));
}

#[test]
fn permutation_invariance_and_repair_plan_and_cost_estimates() {
    let t1 = ToolSpec::new(
        "broken_one",
        None::<String>,
        schema(json!({"type": "object"})),
    );
    let t2 = ToolSpec::new(
        "healthy_two",
        Some("Inspects local build cache status. Read-only inspection."),
        schema(json!({"type": "object"})),
    )
    .with_annotations(clean_hints());

    let cfg = AuditConfig::default()
        .with_fail_on(Some(Severity::Error))
        .with_input_price_per_million(3.0);
    let auditor = Auditor::new(cfg);

    let r_ab = auditor.audit(&Catalog::new([t1.clone(), t2.clone()]));
    let r_ba = auditor.audit(&Catalog::new([t2, t1]));

    assert_eq!(r_ab.findings, r_ba.findings);
    assert_eq!(r_ab.tool_scores, r_ba.tool_scores);
    assert_eq!(r_ab.summary, r_ba.summary);
    assert!(
        r_ab.summary.estimated_200_turn_session_usd >= r_ab.summary.estimated_200_turn_cached_usd
    );

    let plan = r_ab.to_repair_plan();
    assert_eq!(plan.items[0].tool, "broken_one");
    assert!(plan.to_markdown().contains("broken_one"));
    assert!(r_ab.to_markdown().contains("Dimension Scores"));
}

#[test]
fn partial_json_config_deserializes_with_defaults() {
    let cfg: AuditConfig =
        serde_json::from_str(r#"{"max_tool_tokens": 180, "disabled_rules": ["VOL013"]}"#).unwrap();
    assert_eq!(cfg.max_tool_tokens, 180);
    assert_eq!(cfg.collision_threshold, 0.72);
    assert_eq!(cfg.disabled_rules, vec!["VOL013"]);
}

#[test]
fn empty_catalog_and_200_tool_scale_performance() {
    let empty = Auditor::default().audit(&Catalog::default());
    assert!(empty.passed());
    assert_eq!(empty.summary.tool_count, 0);

    let tools: Vec<ToolSpec> = (0..200)
        .map(|i| {
            ToolSpec::new(
                format!("get_resource_{i}"),
                Some(format!(
                    "Reads resource domain_{i} metadata from local index. Use this when querying domain_{i}; do not use for writes."
                )),
                schema(json!({
                    "type": "object",
                    "properties": {
                        "resource_id": { "type": "string", "description": "Unique identifier." }
                    },
                    "required": ["resource_id"]
                })),
            )
            .with_annotations(clean_hints())
        })
        .collect();

    let t0 = Instant::now();
    let report = Auditor::default().audit(&Catalog::new(tools));
    let elapsed = t0.elapsed();
    assert_eq!(report.summary.tool_count, 200);
    assert!(
        elapsed.as_secs_f32() < 3.0,
        "200-tool catalog took too long in debug mode: {elapsed:?}"
    );
}

#[test]
fn prelude_facades_compact_and_max_findings() {
    use mcp_vol::prelude::*;

    let clean_json = r#"{"tools":[{"name":"get_status","description":"Reads local service health metrics from memory.","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}}]}"#;
    let report = audit_json(clean_json).unwrap();
    assert!(report.passed());
    let compact = report.to_json_compact().unwrap();
    assert!(!compact.contains('\n'));

    let catalog = Catalog::from_mcp_json(clean_json).unwrap();
    assert_catalog_clean(&catalog);

    let noisy_json = r#"[{"name":"delete_all","description":"Deletes rows.","inputSchema":{"type":"object","properties":{"id":{"type":"string"}}},"outputSchema":{"type":"object"},"annotations":{"readOnlyHint":true,"destructiveHint":false}}]"#;
    let full = audit_json(noisy_json).unwrap();
    assert!(full.findings.len() >= 3);
    let capped = full.with_max_findings(1);
    assert_eq!(capped.findings.len(), 1);
    assert_eq!(capped.summary.error_count, full.summary.error_count);
    assert_eq!(capped.findings[0].severity, Severity::Error);
}

#[test]
fn suggest_patches_covers_mechanical_rules_deterministically() {
    use mcp_vol::prelude::*;
    use mcp_vol::PatchConfidence;

    let tools = vec![
        // VOL006 (readOnlyHint contradiction) + VOL016 (empty outputSchema)
        ToolSpec::new(
            "delete_records",
            Some("Deletes matching rows permanently from disk."),
            schema(json!({"type": "object"})),
        )
        .with_annotations(clean_hints())
        .with_output_schema(schema(json!({"type": "object"}))),
        // VOL007 (missing annotations) + VOL017 (invalid SEP-986 name) + VOL018 (unbounded list)
        ToolSpec::new(
            "list bad/items",
            Some("Lists every inventory item stored locally."),
            schema(json!({"type": "object"})),
        ),
    ];

    let catalog = Catalog::new(tools);
    let report = Auditor::default().audit(&catalog);
    let patch_set = suggest_patches(&catalog, &report);

    let codes: Vec<&str> = patch_set.patches.iter().map(|p| p.code.as_str()).collect();
    for expected in ["VOL006", "VOL007", "VOL016", "VOL017", "VOL018"] {
        assert!(
            codes.contains(&expected),
            "expected patch for {expected}, got: {codes:?}"
        );
    }
    // High-confidence patches sort ahead of Medium-confidence patches.
    assert_eq!(patch_set.patches[0].confidence, PatchConfidence::High);
    assert!(!patch_set.to_json_compact().unwrap().contains('\n'));
    assert_eq!(
        patch_set.patch_count + patch_set.manual_prose_findings,
        report.findings.len()
    );
}

#[test]
fn json_schema_for_all_targets_returns_draft_2020_12() {
    use mcp_vol::prelude::*;

    let targets = [
        SchemaTarget::AuditReport,
        SchemaTarget::EvalReport,
        SchemaTarget::AuditDiff,
        SchemaTarget::RepairPlan,
        SchemaTarget::PatchSet,
        SchemaTarget::ApplyReport,
        SchemaTarget::ComposeReport,
        SchemaTarget::SourceScanReport,
        SchemaTarget::RankerComparison,
        SchemaTarget::AuditConfig,
    ];
    for target in targets {
        let s = json_schema_for(target);
        assert_eq!(s["$schema"], "https://json-schema.org/draft/2020-12/schema");
        assert_eq!(s["type"], "object");
        assert!(s["properties"].is_object());
    }
}

#[test]
fn vol006_distinguishes_noun_objects_from_clause_opening_mutations() {
    let read_posts = ToolSpec::new(
        "list_blog_posts",
        Some("Lists published blog posts from local storage, capped at 50 entries."),
        schema(json!({"type": "object"})),
    )
    .with_annotations(clean_hints());

    let suggest_patches_tool = ToolSpec::new(
        "suggest_tool_patches",
        Some("Computes deterministic RFC 6902 JSON Patch proposals for static defects."),
        schema(json!({"type": "object"})),
    )
    .with_annotations(clean_hints());

    let sneaky_writer = ToolSpec::new(
        "sync_state",
        Some("Reads local config; updates remote database records."),
        schema(json!({"type": "object"})),
    )
    .with_annotations(clean_hints());

    let report = Auditor::default().audit(&Catalog::new([
        read_posts,
        suggest_patches_tool,
        sneaky_writer,
    ]));

    assert!(!report
        .findings
        .iter()
        .any(|f| f.code == "VOL006" && f.tool == "list_blog_posts"));
    assert!(!report
        .findings
        .iter()
        .any(|f| f.code == "VOL006" && f.tool == "suggest_tool_patches"));
    assert!(report
        .findings
        .iter()
        .any(|f| f.code == "VOL006" && f.tool == "sync_state"));
}

#[test]
fn apply_patches_lifts_score_deterministically() {
    use mcp_vol::prelude::*;

    let raw = r#"{
      "tools": [
        {
          "name": "delete_records",
          "description": "Deletes matching rows permanently from disk.",
          "inputSchema": { "type": "object" },
          "outputSchema": { "type": "object" },
          "annotations": { "readOnlyHint": true, "destructiveHint": false }
        },
        {
          "name": "list bad/items",
          "description": "Lists every inventory item stored locally.",
          "inputSchema": { "type": "object" }
        }
      ]
    }"#;

    let catalog = Catalog::from_mcp_json(raw).unwrap();

    // High confidence fixes VOL006 + VOL016 only.
    let (_high_cat, high_rep) =
        apply_patches(&catalog, &AuditConfig::default(), PatchConfidence::High);
    assert_eq!(high_rep.applied_patch_count, 2);
    assert!(high_rep.skipped_patch_count >= 3);
    assert_eq!(high_rep.errors_after, 0);
    assert!(high_rep.score_after > high_rep.score_before);

    // Medium confidence fixes all 5 mechanical defects (VOL006, VOL007, VOL016, VOL017, VOL018).
    let (med_cat, med_rep) =
        apply_patches(&catalog, &AuditConfig::default(), PatchConfidence::Medium);
    assert_eq!(med_rep.applied_patch_count, 5);
    assert_eq!(med_rep.errors_after, 0);
    assert!(med_rep.score_after > high_rep.score_after);
    assert!(med_cat.get("list_bad_items").is_some());
    assert!(med_cat
        .get("list_bad_items")
        .unwrap()
        .parameter_names()
        .contains(&"limit"));
    assert!(med_cat
        .get("delete_records")
        .unwrap()
        .output_schema
        .is_none());
    assert!(!med_cat.to_mcp_json_compact().unwrap().contains('\n'));
}

#[test]
fn generate_baseline_eval_suite_roundtrips_and_runs() {
    use mcp_vol::prelude::*;

    let raw = r#"{
      "tools": [
        {
          "name": "create_issue",
          "description": "Creates a new GitHub issue in a repository.",
          "inputSchema": {
            "type": "object",
            "properties": {
              "owner": { "type": "string", "description": "Org or user." },
              "repo": { "type": "string", "description": "Repo name." },
              "title": { "type": "string", "description": "Issue title." }
            },
            "required": ["owner", "repo", "title"]
          }
        },
        {
          "name": "list_commits",
          "description": "Lists recent git commits for a branch.",
          "inputSchema": {
            "type": "object",
            "properties": {
              "branch": { "type": "string", "description": "Branch name." }
            }
          }
        }
      ]
    }"#;

    let catalog = Catalog::from_mcp_json(raw).unwrap();
    let suite = EvalSuite::generate_baseline(&catalog);
    assert_eq!(suite.cases().len(), 4);

    let json_str = suite.to_json_pretty().unwrap();
    let reparsed = EvalSuite::from_json(&json_str).unwrap();
    let eval = reparsed.run(&catalog, &Bm25Ranker::default(), 2);
    assert_eq!(eval.top1_accuracy, 1.0);
    assert!(!eval.to_json_compact().unwrap().contains('\n'));
    assert!(!suite.to_json_compact().unwrap().contains('\n'));
}

#[test]
fn apply_patches_fixes_vol020_vol021_and_is_idempotent() {
    use mcp_vol::prelude::*;

    let raw = r#"{
      "tools": [
        {
          "name": "broken_schema",
          "description": "Reads account metrics from local cache and returns JSON.",
          "inputSchema": {
            "type": "array",
            "properties": {
              "account_id": { "type": "string", "description": "Account ID." }
            },
            "required": ["account_id", "nonexistent_prop"]
          },
          "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false }
        }
      ]
    }"#;

    let catalog = Catalog::from_mcp_json(raw).unwrap();
    // Dropping an undeclared `required` name is a guess (the server may need it), so the
    // default high-confidence pass only fixes the root type.
    let (high_cat, high_rep) =
        apply_patches(&catalog, &AuditConfig::default(), PatchConfidence::High);
    assert_eq!(high_rep.applied_codes, vec!["VOL020".to_string()]);
    assert_eq!(
        high_cat.get("broken_schema").unwrap().input_schema["required"],
        json!(["account_id", "nonexistent_prop"])
    );

    let (once_cat, once_rep) =
        apply_patches(&catalog, &AuditConfig::default(), PatchConfidence::Medium);
    assert_eq!(once_rep.applied_patch_count, 2);
    assert_eq!(once_rep.errors_after, 0);
    let fixed_tool = once_cat.get("broken_schema").unwrap();
    assert_eq!(
        fixed_tool.input_schema.get("type").and_then(Value::as_str),
        Some("object")
    );
    assert_eq!(
        fixed_tool
            .input_schema
            .get("required")
            .and_then(Value::as_array)
            .unwrap(),
        &vec![json!("account_id")]
    );

    // Second pass must be a complete no-op (idempotency guarantee).
    let (twice_cat, twice_rep) =
        apply_patches(&once_cat, &AuditConfig::default(), PatchConfidence::Medium);
    assert_eq!(twice_rep.applied_patch_count, 0);
    assert_eq!(twice_rep.score_before, twice_rep.score_after);
    assert_eq!(
        once_cat.to_mcp_json().unwrap(),
        twice_cat.to_mcp_json().unwrap()
    );
}

#[test]
fn bm25_index_matches_stateless_ranker_and_scales_to_1000_tools() {
    use mcp_vol::prelude::*;

    let tools: Vec<ToolSpec> = (0..1000)
        .map(|i| {
            ToolSpec::new(
                format!("service_{i:04}_fetch_metrics"),
                Some(format!(
                    "Fetches domain_{i:04} latency histograms and throughput counters for cluster_{i:04}."
                )),
                schema(json!({
                    "type": "object",
                    "properties": {
                        "cluster_id": { "type": "string", "description": format!("Target cluster_{i:04} identifier.") }
                    }
                })),
            )
            .with_annotations(clean_hints())
        })
        .collect();
    let catalog = Catalog::new(tools);

    let index = Bm25Index::build(&catalog);
    assert_eq!(index.len(), 1000);
    assert!(!index.is_empty());

    // Exact score & order equivalence with stateless Bm25Ranker
    let stateless = Bm25Ranker::default();
    for q in [
        "domain_0042 latency histograms",
        "cluster_0999 throughput counters",
        "service_0000 fetch metrics",
    ] {
        let a = stateless.rank(q, &catalog, 5);
        let b = index.search(q, 5);
        assert_eq!(a.len(), b.len());
        for (ra, rb) in a.iter().zip(b.iter()) {
            assert_eq!(ra.tool_name, rb.tool_name);
            assert!(
                (ra.score - rb.score).abs() < 1e-4,
                "score mismatch: {ra:?} vs {rb:?}"
            );
        }
    }

    // 100 queries on 1,000 tools must stay fast even in unoptimized debug builds
    let t0 = Instant::now();
    for i in 0..100 {
        let id = i * 9;
        let res = index.search(&format!("cluster_{id:04} latency"), 3);
        assert_eq!(res[0].tool_name, format!("service_{id:04}_fetch_metrics"));
    }
    let elapsed = t0.elapsed();
    assert!(
        elapsed.as_secs_f32() < 3.0,
        "100 Bm25Index queries over 1000 tools took too long: {elapsed:?}"
    );
}

#[test]
fn explain_query_and_adversarial_eval_and_compare_rankers() {
    use mcp_vol::prelude::*;

    let catalog = Catalog::from_mcp_json(
        r#"{
          "tools": [
            {
              "name": "create_issue",
              "description": "Creates a new bug issue in a repository and returns its issue number.",
              "inputSchema": {
                "type": "object",
                "properties": {
                  "repository": { "type": "string", "description": "Target repository slug." },
                  "title": { "type": "string", "description": "Short issue headline." }
                }
              }
            },
            {
              "name": "close_issue",
              "description": "Closes an existing repository issue with a resolution reason and returns status.",
              "inputSchema": {
                "type": "object",
                "properties": {
                  "issue_number": { "type": "integer", "description": "Existing issue ID." },
                  "reason": { "type": "string", "description": "Closure reason." }
                }
              }
            },
            {
              "name": "list_issues",
              "description": "Lists open repository issues paginated by cursor and returns JSON.",
              "inputSchema": {
                "type": "object",
                "properties": {
                  "cursor": { "type": "string", "description": "Pagination cursor." }
                }
              }
            }
          ]
        }"#,
    )
    .unwrap();

    // 1) explain_query
    let explanation = explain_query(
        &catalog,
        "close existing issue resolution zzzunknown",
        Bm25Ranker::default(),
        3,
    );
    assert_eq!(explanation.candidates[0].tool_name, "close_issue");
    assert!(explanation
        .unmatched_catalog_terms
        .contains(&"zzzunknown".to_string()));
    assert!(explanation.candidates[0]
        .term_contributions
        .iter()
        .any(|t| t.matched_fields.contains(&"name".to_string())));
    assert!(explanation.to_text().contains("close_issue"));

    // 2) generate_adversarial + ndcg_at_k + per_tool_accuracy
    let adv_suite = EvalSuite::generate_adversarial(&catalog);
    assert!(!adv_suite.cases().is_empty());
    let bm25 = Bm25Index::build(&catalog);
    let tfidf = TfIdfRanker::default();
    let hybrid = HybridRanker::default();

    let eval_rep = adv_suite.run(&catalog, &bm25, 3);
    assert!(eval_rep.ndcg_at_k >= 0.0 && eval_rep.ndcg_at_k <= 1.0);
    assert!(!eval_rep.per_tool_accuracy.is_empty());
    assert!(eval_rep.to_markdown().contains("NDCG@"));

    // 3) compare_rankers
    let cmp = compare_rankers(
        &adv_suite,
        &catalog,
        &[("bm25", &bm25), ("tfidf", &tfidf), ("hybrid", &hybrid)],
        3,
    );
    assert_eq!(cmp.results.len(), 3);
    assert!(!cmp.winner.is_empty());
    assert!(cmp.to_markdown().contains("Ranker Comparison"));
    assert!(!cmp.to_json_compact().unwrap().contains('\n'));
}

#[test]
fn compose_catalogs_and_client_config_and_namespace_prefix() {
    use mcp_vol::prelude::*;

    let server_a = Catalog::from_mcp_json(
        r#"{"tools":[
          {"name":"create_issue","description":"Creates a GitHub issue and returns its URL.","inputSchema":{"type":"object","properties":{"title":{"type":"string","description":"Title."}}}},
          {"name":"search_code","description":"Searches source code across GitHub repositories and returns matches.","inputSchema":{"type":"object","properties":{"query":{"type":"string","description":"Query."}}}}
        ]}"#,
    )
    .unwrap();
    let server_b = Catalog::from_mcp_json(
        r#"{"tools":[
          {"name":"create_issue","description":"Creates a GitLab issue and returns its URL.","inputSchema":{"type":"object","properties":{"title":{"type":"string","description":"Title."}}}},
          {"name":"list_pipelines","description":"Lists CI pipelines for a GitLab project and returns JSON.","inputSchema":{"type":"object","properties":{"limit":{"type":"integer","description":"Max rows."}}}}
        ]}"#,
    )
    .unwrap();

    // Tight catalog budget forces deferral recommendations
    let cfg = AuditConfig {
        max_catalog_tokens: 50,
        ..Default::default()
    };
    let report = compose_catalogs(
        &[
            ("github".into(), server_a.clone()),
            ("gitlab".into(), server_b),
        ],
        &cfg,
    );
    assert_eq!(report.server_count, 2);
    assert_eq!(report.total_tools, 4);
    assert_eq!(report.cross_server_exact_duplicates, 1);
    assert_eq!(report.exact_duplicates_if_namespaced, 0);
    assert!(report
        .cross_server_collisions
        .iter()
        .any(|c| c.exact_name_duplicate));
    assert!(!report.deferral_recommendations.is_empty());
    assert!(report.to_markdown().contains("Multi-Server Composition"));
    assert!(!report.to_json_compact().unwrap().contains('\n'));

    // Namespace prefix helper
    let prefixed = server_a.with_namespace_prefix("github");
    assert!(prefixed.get("github_create_issue").is_some());

    // parse_mcp_client_config supports both mcpServers and servers
    let claude_cfg = r#"{
      "mcpServers": {
        "local": { "command": "npx", "args": ["-y", "@modelcontextprotocol/server-memory"] },
        "remote": { "url": "http://127.0.0.1:8080/mcp" }
      }
    }"#;
    let specs = parse_mcp_client_config(claude_cfg).unwrap();
    assert_eq!(specs.len(), 2);
    assert!(specs
        .iter()
        .any(|s| s.name == "local" && s.stdio_command.is_some()));
    assert!(specs.iter().any(|s| s.name == "remote" && s.url.is_some()));
}

#[test]
fn static_source_scan_emits_sarif_physical_location_across_rust_ts_python() {
    use mcp_vol::prelude::*;
    use std::fs;

    let tmp = std::env::temp_dir().join("mcp_vol_source_scan_sarif_test");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    fs::write(
        tmp.join("server.rs"),
        r#"
#[tool(description = "")]
async fn broken_rust_tool(Parameters(req): Parameters<Req>) -> Result<String, String> {
    Ok(String::new())
}
"#,
    )
    .unwrap();

    fs::write(
        tmp.join("server.ts"),
        r#"
server.registerTool("ts_lookup", {
  description: "Reads user records from local storage and returns JSON.",
  inputSchema: z.object({ user_id: z.string().describe("User identifier.") })
}, async () => ({}));
"#,
    )
    .unwrap();

    fs::write(
        tmp.join("server.py"),
        r#"
@mcp.tool()
def py_fetch(item_id: str):
    """Fetches an item by ID from local storage and returns JSON."""
    return {}
"#,
    )
    .unwrap();

    let scan = scan_path(&tmp).unwrap();
    assert_eq!(scan.files_scanned, 3);
    assert_eq!(scan.tools.len(), 3);
    assert!(scan.tools.iter().all(|t| t.source_location.is_some()));

    let report = Auditor::default().audit(&scan.to_catalog());
    let vol001 = report
        .findings
        .iter()
        .find(|f| f.code == "VOL001" && f.tool == "broken_rust_tool")
        .expect("VOL001 expected on empty-description Rust tool");
    let loc = vol001
        .source_location
        .as_ref()
        .expect("source_location propagated");
    assert!(loc.file.ends_with("server.rs"));
    assert!(loc.line >= 2);

    #[cfg(feature = "sarif")]
    {
        let sarif_str = report.to_sarif_json().unwrap();
        let sarif: Value = serde_json::from_str(&sarif_str).unwrap();
        let results = sarif["runs"][0]["results"].as_array().unwrap();
        let rust_res = results
            .iter()
            .find(|r| r["ruleId"] == "VOL001")
            .expect("VOL001 in SARIF");
        let phys = &rust_res["locations"][0]["physicalLocation"];
        assert!(phys["artifactLocation"]["uri"]
            .as_str()
            .unwrap()
            .ends_with("server.rs"));
        assert!(phys["region"]["startLine"].as_u64().unwrap() >= 2);
    }

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn static_source_scan_extracts_go_tools_skips_vendor_and_emits_sarif_locations() {
    use mcp_vol::prelude::*;
    use std::fs;

    let tmp = std::env::temp_dir().join("mcp_vol_source_scan_go_test");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(tmp.join("vendor/github.com/acme/lib")).unwrap();

    fs::write(
        tmp.join("main.go"),
        r#"package main

func register(s *server.MCPServer) {
	s.AddTool(mcp.NewTool("go_lookup",
		mcp.WithDescription("Reads a user record from local storage and returns it as JSON."),
		mcp.WithReadOnlyHintAnnotation(true),
		mcp.WithDestructiveHintAnnotation(false),
		mcp.WithIdempotentHintAnnotation(true),
		mcp.WithOpenWorldHintAnnotation(false),
		mcp.WithString("user_id", mcp.Required(), mcp.Description("User identifier.")),
	), lookupHandler)

	mcp.AddTool(server, &mcp.Tool{Name: "go_broken", Description: ""}, brokenHandler)
}
"#,
    )
    .unwrap();
    // Vendored dependencies must never be attributed to the scanned server.
    fs::write(
        tmp.join("vendor/github.com/acme/lib/tools.go"),
        r#"var t = mcp.NewTool("vendored_tool", mcp.WithDescription("Should be skipped."))"#,
    )
    .unwrap();

    let scan = scan_path(&tmp).unwrap();
    assert_eq!(scan.files_scanned, 1);
    assert_eq!(scan.by_language.get("go"), Some(&2));
    let names: Vec<&str> = scan.tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["go_lookup", "go_broken"]);

    let report = Auditor::default().audit(&scan.to_catalog());
    assert!(
        !report
            .findings
            .iter()
            .any(|f| f.tool == "go_lookup" && f.severity == Severity::Error),
        "clean mcp-go tool must not raise errors: {:?}",
        report.findings
    );
    let vol001 = report
        .findings
        .iter()
        .find(|f| f.code == "VOL001" && f.tool == "go_broken")
        .expect("VOL001 expected on empty-description go-sdk tool");
    let loc = vol001
        .source_location
        .as_ref()
        .expect("source_location propagated");
    // Paths are reported as the scan was given them (here an absolute temp dir), so SARIF
    // URIs resolve from where the scan ran.
    let main_go = tmp.join("main.go").to_string_lossy().replace('\\', "/");
    assert_eq!((loc.file.as_str(), loc.line), (main_go.as_str(), 13));

    #[cfg(feature = "sarif")]
    {
        let sarif: Value = serde_json::from_str(&report.to_sarif_json().unwrap()).unwrap();
        let res = sarif["runs"][0]["results"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["ruleId"] == "VOL001")
            .expect("VOL001 in SARIF");
        let phys = &res["locations"][0]["physicalLocation"];
        assert_eq!(phys["artifactLocation"]["uri"], main_go.as_str());
        assert_eq!(phys["region"]["startLine"], 13);
    }

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn adversarial_stress_deep_nesting_cyclic_refs_giant_text_and_wire_fingerprint_stability() {
    // 1) Depth-64 deeply nested schema must not stack-overflow
    let mut nested = json!({"type": "string", "description": "Deep leaf."});
    for i in 0..64 {
        nested = json!({
            "type": "object",
            "description": format!("Level {i}."),
            "properties": { "child": nested }
        });
    }
    let deep_tool = ToolSpec::new(
        "deep_64",
        Some("Queries a 64-level nested document and returns JSON."),
        schema(nested),
    )
    .with_annotations(clean_hints());

    // 2) Multi-hop circular $ref (A -> B -> C -> A) must terminate cleanly
    let cyclic_tool = ToolSpec::new(
        "cyclic_abc",
        Some("Traverses a cyclic graph schema and returns JSON."),
        schema(json!({
            "type": "object",
            "$defs": {
                "A": { "type": "object", "properties": { "b": { "$ref": "#/$defs/B", "description": "To B." } } },
                "B": { "type": "object", "properties": { "c": { "$ref": "#/$defs/C", "description": "To C." } } },
                "C": { "type": "object", "properties": { "a": { "$ref": "#/$defs/A", "description": "Back to A." } } }
            },
            "properties": {
                "root": { "$ref": "#/$defs/A", "description": "Entry node." }
            }
        })),
    )
    .with_annotations(clean_hints());

    // 3) 100 KB giant description + Unicode/emoji/control chars
    let giant = format!(
        "Searches multilingual 🚀 documentation and returns JSON. {}",
        "alpha beta gamma delta ".repeat(4500)
    );
    let giant_tool = ToolSpec::new("giant_desc", Some(giant), schema(json!({"type": "object"})))
        .with_annotations(clean_hints());

    // 4) 3x identical duplicate tool names
    let dup1 = ToolSpec::new(
        "dup_tool",
        Some("Reads shard records and returns JSON."),
        schema(json!({"type": "object"})),
    )
    .with_annotations(clean_hints());
    let dup2 = dup1.clone();
    let dup3 = dup1.clone();

    let report = Auditor::default().audit(&Catalog::new([
        deep_tool,
        cyclic_tool,
        giant_tool,
        dup1,
        dup2,
        dup3,
    ]));
    assert!(report
        .findings
        .iter()
        .any(|f| f.code == "VOL023" && f.tool == "deep_64"));
    assert!(report
        .findings
        .iter()
        .any(|f| f.code == "VOL012" && f.tool == "giant_desc"));
    assert!(report
        .findings
        .iter()
        .any(|f| f.code == "VOL014" && f.tool == "dup_tool"));

    // 5) Wire-only fingerprint & token count stay invariant across source_location / source_server edits
    let mut loc_a = ToolSpec::new(
        "stable_wire",
        Some("Reads stable wire metadata and returns JSON."),
        schema(json!({"type": "object"})),
    )
    .with_annotations(clean_hints());
    let mut loc_b = loc_a.clone();
    loc_a.source_location = Some(mcp_vol::SourceLocation {
        file: "src/a.rs".into(),
        line: 10,
        column: 1,
    });
    loc_a.source_server = Some("alpha".into());
    loc_b.source_location = Some(mcp_vol::SourceLocation {
        file: "src/b.rs".into(),
        line: 999,
        column: 4,
    });
    loc_b.source_server = Some("beta".into());
    assert_eq!(loc_a.fingerprint(), loc_b.fingerprint());
    assert_eq!(
        loc_a.estimated_total_tokens(),
        loc_b.estimated_total_tokens()
    );

    // 6) Invalid/empty JSON inputs return Err cleanly (never panic)
    assert!(Catalog::from_mcp_json("").is_err());
    assert!(Catalog::from_mcp_json("   \n\t ").is_err());
    assert!(Catalog::from_mcp_json("{not json").is_err());
}

#[test]
fn shared_ref_diamond_graph_is_audited_quickly_and_flagged_as_complex() {
    // Each definition references the next one twice, so naive re-expansion of local `$ref`s
    // would visit 2^40 nodes. The walker's node budget must keep this linear.
    let mut defs = serde_json::Map::new();
    let depth = 40;
    for i in 0..depth {
        defs.insert(
            format!("D{i}"),
            serde_json::json!({
                "type": "object",
                "allOf": [
                    { "$ref": format!("#/$defs/D{}", i + 1) },
                    { "$ref": format!("#/$defs/D{}", i + 1) }
                ]
            }),
        );
    }
    defs.insert(
        format!("D{depth}"),
        serde_json::json!({
            "type": "object",
            "properties": { "leaf": { "type": "string", "description": "Leaf value." } }
        }),
    );
    let input_schema = serde_json::json!({
        "type": "object",
        "properties": { "root": { "$ref": "#/$defs/D0", "description": "Root node." } },
        "$defs": defs
    });
    let tool = mcp_vol::ToolSpec::new(
        "diamond_tool",
        Some("Returns a value computed from a nested definition graph."),
        input_schema.as_object().unwrap().clone(),
    );

    let started = std::time::Instant::now();
    let report = mcp_vol::Auditor::default().audit(&mcp_vol::Catalog::new([tool]));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "audit took {:?}",
        started.elapsed()
    );
    let vol023 = report
        .findings
        .iter()
        .find(|f| f.code == "VOL023")
        .expect("pathological $ref graph must be reported as excessive complexity");
    assert_eq!(vol023.evidence["ref_expansion_budget_exhausted"], true);
}

#[test]
fn eval_scores_only_the_first_k_distinct_candidates_of_a_custom_ranker() {
    use mcp_vol::{RankedTool, Ranker};

    // A sloppy third-party ranker: ignores `top_k` and repeats a tool.
    struct Sloppy;
    impl Ranker for Sloppy {
        fn rank(&self, _query: &str, _catalog: &Catalog, _top_k: usize) -> Vec<RankedTool> {
            ["a", "a", "b", "c", "target"]
                .iter()
                .enumerate()
                .map(|(i, name)| RankedTool {
                    tool_name: (*name).to_string(),
                    score: 10.0 - i as f32,
                })
                .collect()
        }
    }

    let catalog =
        Catalog::from_mcp_json(r#"[{"name":"a"},{"name":"b"},{"name":"c"},{"name":"target"}]"#)
            .unwrap();
    let suite = EvalSuite::new([EvalCase {
        id: "c1".into(),
        query: "anything".into(),
        expected_tool: "target".into(),
        acceptable_tools: vec!["target".into()],
    }]);
    // `target` is the 4th distinct tool, so it is outside the top 3.
    let report = suite.run(&catalog, &Sloppy, 3);
    assert_eq!(report.topk_hits, 0);
    assert_eq!(report.recall_at_k, 0.0);
    assert_eq!(report.mrr, 0.0);
    assert!(report.failures[0].ranked_top_k.len() <= 3);

    // A perfect ranking scores NDCG = 1.0 even when `acceptable_tools` repeats the primary tool.
    let perfect = suite.run(
        &catalog,
        &{
            struct Perfect;
            impl Ranker for Perfect {
                fn rank(&self, _q: &str, _c: &Catalog, _k: usize) -> Vec<RankedTool> {
                    vec![RankedTool {
                        tool_name: "target".into(),
                        score: 1.0,
                    }]
                }
            }
            Perfect
        },
        3,
    );
    assert_eq!(perfect.ndcg_at_k, 1.0);
}

/// Minimal, strict RFC 6902 applier (add / replace / remove on objects and arrays) used to
/// prove that `suggest_patches` output is a real JSON Patch, not a name-keyed look-alike.
fn rfc6902_apply(doc: &mut Value, op: &mcp_vol::JsonPatchOp) -> Result<(), String> {
    let tokens: Vec<String> = op
        .path
        .strip_prefix('/')
        .ok_or_else(|| format!("path must start with '/': {}", op.path))?
        .split('/')
        .map(|t| t.replace("~1", "/").replace("~0", "~"))
        .collect();
    let (last, parents) = tokens.split_last().ok_or("empty path")?;
    let mut node = doc;
    for t in parents {
        node = match node {
            Value::Object(m) => m
                .get_mut(t)
                .ok_or_else(|| format!("missing '{t}' in {}", op.path))?,
            Value::Array(a) => {
                let i: usize = t
                    .parse()
                    .map_err(|_| format!("bad index '{t}' in {}", op.path))?;
                a.get_mut(i)
                    .ok_or_else(|| format!("index {i} out of range in {}", op.path))?
            }
            _ => return Err(format!("cannot descend into scalar at {}", op.path)),
        };
    }
    let obj = node
        .as_object_mut()
        .ok_or_else(|| format!("parent of {} is not an object", op.path))?;
    match op.op.as_str() {
        "add" => {
            obj.insert(last.clone(), op.value.clone().ok_or("add without value")?);
        }
        "replace" => {
            let slot = obj
                .get_mut(last)
                .ok_or_else(|| format!("replace target missing: {}", op.path))?;
            *slot = op.value.clone().ok_or("replace without value")?;
        }
        "remove" => {
            obj.remove(last)
                .ok_or_else(|| format!("remove target missing: {}", op.path))?;
        }
        other => return Err(format!("unsupported op {other}")),
    }
    Ok(())
}

#[test]
fn patch_sets_apply_with_a_standard_rfc6902_applier_and_match_apply_patches() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = vec![root.join("examples/sample_tools.json")];
    for entry in std::fs::read_dir(root.join("benchmarks/catalogs")).unwrap() {
        files.push(entry.unwrap().path());
    }
    files.sort();
    let mut total_ops = 0usize;
    for path in files {
        let raw = std::fs::read_to_string(&path).unwrap();
        let catalog = Catalog::from_mcp_json(&raw).unwrap();
        let report = Auditor::default().audit(&catalog);
        let patches = mcp_vol::suggest_patches(&catalog, &report);

        // Apply every operation, in order, to the catalog in `ListToolsResult` shape.
        let mut doc = json!({ "tools": catalog.tools() });
        for patch in &patches.patches {
            for op in &patch.operations {
                rfc6902_apply(&mut doc, op)
                    .unwrap_or_else(|e| panic!("{}: {} {e}", path.display(), patch.code));
                total_ops += 1;
            }
        }

        let via_rfc6902 = Catalog::from_mcp_json(&doc.to_string()).unwrap();
        let (via_apply, applied) = mcp_vol::apply_patches(
            &catalog,
            &AuditConfig::default(),
            mcp_vol::PatchConfidence::Medium,
        );
        // `apply_patches` skips patches that would make the whole catalog audit worse (audit
        // finding O1), so the two may differ only when applying everything is in fact worse.
        let all = Auditor::default().audit(&via_rfc6902).summary;
        let before = &report.summary;
        if all.error_count > before.error_count || all.overall_score < before.overall_score {
            assert!(applied.skipped_patch_count > 0, "{}", path.display());
            assert!(applied.errors_after <= applied.errors_before);
            assert!(applied.score_after >= applied.score_before);
            continue;
        }
        assert_eq!(
            serde_json::to_value(via_rfc6902.tools()).unwrap(),
            serde_json::to_value(via_apply.tools()).unwrap(),
            "{}: standard RFC 6902 application diverges from apply_patches",
            path.display()
        );
    }
    assert!(
        total_ops > 50,
        "expected real patch coverage, got {total_ops} ops"
    );
}

#[test]
fn patches_skip_tools_whose_name_is_ambiguous() {
    // Two tools share a name (a VOL005 finding): a name-keyed finding cannot say which one it
    // means, so no index-addressed patch may silently land on the first.
    let raw = r#"{"tools":[
        {"name":"delete_index","description":"Deletes the search index permanently.","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":false,"destructiveHint":true}},
        {"name":"delete_index","description":"Deletes the local cache index from disk.","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}},
        {"name":"get_time","description":"Returns the current UTC time as an ISO 8601 string.","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true,"destructiveHint":true}}
    ]}"#;
    let catalog = Catalog::from_mcp_json(raw).unwrap();
    let report = Auditor::default().audit(&catalog);
    assert!(report.findings.iter().any(|f| f.tool == "delete_index"));
    let patches = mcp_vol::suggest_patches(&catalog, &report);
    assert!(patches.patches.iter().all(|p| p.tool != "delete_index"));
    // The unambiguous tool is still patched, by its own index.
    assert!(patches
        .patches
        .iter()
        .filter(|p| p.tool == "get_time")
        .flat_map(|p| &p.operations)
        .all(|op| op.path.starts_with("/tools/2/")));
}

#[test]
fn catalog_errors_name_the_offending_tool_and_accept_a_bom() {
    let err = Catalog::from_mcp_json(r#"{"tools":[{"name":"ok"},{"description":"no name"}]}"#)
        .unwrap_err()
        .to_string();
    assert!(err.contains("tool #1"), "{err}");
    let err = Catalog::from_mcp_json(r#"{"tools":"nope"}"#)
        .unwrap_err()
        .to_string();
    assert!(err.contains("must be an array"), "{err}");
    let err = Catalog::from_mcp_json(
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"Method not found"}}"#,
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("JSON-RPC error response"), "{err}");
    let bom = "\u{feff}[{\"name\":\"get_time\",\"inputSchema\":{\"type\":\"object\"}}]";
    assert_eq!(Catalog::from_mcp_json(bom).unwrap().len(), 1);
    assert!(EvalSuite::from_json(
        "\u{feff}[{\"id\":\"a\",\"query\":\"q\",\"expected_tool\":\"t\"}]"
    )
    .is_ok());
}

#[test]
fn mcp_client_config_skips_disabled_servers() {
    let cfg = r#"{"mcpServers":{"on":{"command":"srv"},"off":{"command":"srv2","disabled":true}}}"#;
    let launches = mcp_vol::parse_mcp_client_config(cfg).unwrap();
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0].name, "on");
}
