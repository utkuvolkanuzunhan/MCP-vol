use mcp_vol::{Bm25Ranker, Catalog, EvalCase, EvalSuite, RankedTool, Ranker};

#[test]
fn bm25_eval_computes_accuracy_mrr_and_confusion_matrix() {
    let catalog_json = r#"{
      "tools": [
        {
          "name": "list_pull_requests",
          "description": "Lists open or merged pull requests in a GitHub repository.",
          "inputSchema": {
            "type": "object",
            "properties": {
              "repo": { "type": "string", "description": "Repository name." }
            }
          }
        },
        {
          "name": "create_issue",
          "description": "Opens a new bug report or feature request issue in a repository.",
          "inputSchema": {
            "type": "object",
            "properties": {
              "title": { "type": "string", "description": "Issue headline." }
            }
          }
        },
        {
          "name": "search_code",
          "description": "Searches source code files and symbol definitions across a codebase.",
          "inputSchema": {
            "type": "object",
            "properties": {
              "query": { "type": "string", "description": "Code search expression." }
            }
          }
        }
      ]
    }"#;

    let catalog = Catalog::from_mcp_json(catalog_json).unwrap();
    let suite = EvalSuite::new([
        EvalCase {
            id: "pr_list".into(),
            query: "show open pull requests for this repo".into(),
            expected_tool: "list_pull_requests".into(),
            acceptable_tools: vec![],
        },
        EvalCase {
            id: "new_bug".into(),
            query: "file a new bug report issue".into(),
            expected_tool: "create_issue".into(),
            acceptable_tools: vec![],
        },
        EvalCase {
            id: "code_find".into(),
            query: "find symbol definitions in source code".into(),
            expected_tool: "search_code".into(),
            acceptable_tools: vec![],
        },
    ]);

    let report = suite.run(&catalog, &Bm25Ranker::default(), 3);
    assert_eq!(report.total_cases, 3);
    assert_eq!(report.top1_accuracy, 1.0);
    assert_eq!(report.recall_at_k, 1.0);
    assert_eq!(report.mrr, 1.0);
    assert!(report.failures.is_empty());
    assert!(report.confusion_matrix.is_empty());
}

struct AlwaysFirstRanker;

impl Ranker for AlwaysFirstRanker {
    fn rank(&self, _query: &str, catalog: &Catalog, top_k: usize) -> Vec<RankedTool> {
        catalog
            .tools()
            .iter()
            .take(top_k)
            .enumerate()
            .map(|(idx, t)| RankedTool {
                tool_name: t.name.clone(),
                score: 1.0 / ((idx + 1) as f32),
            })
            .collect()
    }
}

#[test]
fn custom_ranker_tracks_confusion_and_mrr() {
    let catalog = Catalog::from_mcp_json(
        r#"[
            {"name": "alpha", "description": "First tool.", "inputSchema": {"type": "object"}},
            {"name": "beta", "description": "Second tool.", "inputSchema": {"type": "object"}}
        ]"#,
    )
    .unwrap();

    let suite = EvalSuite::new([
        EvalCase {
            id: "q1".into(),
            query: "pick alpha".into(),
            expected_tool: "alpha".into(),
            acceptable_tools: vec![],
        },
        EvalCase {
            id: "q2".into(),
            query: "pick beta".into(),
            expected_tool: "beta".into(),
            acceptable_tools: vec![],
        },
    ]);

    let report = suite.run(&catalog, &AlwaysFirstRanker, 2);
    assert_eq!(report.top1_hits, 1);
    assert_eq!(report.topk_hits, 2);
    assert!((report.top1_accuracy - 0.5).abs() < 1e-4);
    assert!((report.recall_at_k - 1.0).abs() < 1e-4);
    assert!((report.mrr - 0.75).abs() < 1e-4);
    assert_eq!(report.confusion_matrix.len(), 1);
    assert_eq!(report.confusion_matrix[0].expected, "beta");
    assert_eq!(report.confusion_matrix[0].predicted, "alpha");
}
