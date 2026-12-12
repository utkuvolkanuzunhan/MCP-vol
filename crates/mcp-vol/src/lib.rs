#![deny(missing_docs)]
//! # `mcp-vol` — Deterministic MCP Tool Volatility & Selection Auditor
//!
//! Zero-LLM, deterministic **MCP tool linter**, **deep JSON Schema walker**, **sibling
//! collision analyzer**, **RFC 6902 patch suggester**, and **BM25 / TF-IDF / Hybrid RRF
//! evaluation harness** designed specifically for **AI coding agents** and Rust (`rmcp`) CI gates.
//!
//! ## AI Agent Quick Reference (Single-Read Cheat Sheet)
//!
//! ### 1. Recommended `Cargo.toml`
//! ```toml
//! [dev-dependencies]
//! mcp-vol = { version = "0.2", features = ["rmcp"] }
//! ```
//!
//! ### 2. One-Line Prelude & Facades (Minimal Boilerplate)
//! ```rust
//! use mcp_vol::prelude::*;
//!
//! let json = r#"{
//!   "tools": [
//!     {
//!       "name": "list_issues",
//!       "description": "Lists open or closed GitHub issues for a repository. Use this when browsing issues; for cross-repo keyword search use search_issues. Returns at most 50 issues per page.",
//!       "inputSchema": {
//!         "type": "object",
//!         "properties": {
//!           "repo": { "type": "string", "description": "Repository in owner/name format." },
//!           "state": { "type": "string", "enum": ["open", "closed", "all"], "description": "Issue state filter." },
//!           "limit": { "type": "integer", "description": "Maximum issues per page (default 50)." }
//!         },
//!         "required": ["repo"]
//!       },
//!       "annotations": {
//!         "readOnlyHint": true,
//!         "destructiveHint": false,
//!         "idempotentHint": true,
//!         "openWorldHint": true
//!       }
//!     }
//!   ]
//! }"#;
//!
//! // One-line JSON audit + assertion
//! let report = audit_json(json).unwrap();
//! assert!(report.passed());
//!
//! // Selection routing eval (Bm25Ranker, TfIdfRanker, or HybridRanker)
//! let catalog = Catalog::from_mcp_json(json).unwrap();
//! assert_catalog_clean(&catalog);
//! let suite = EvalSuite::new([EvalCase {
//!     id: "c1".into(),
//!     query: "show open issues in this repo".into(),
//!     expected_tool: "list_issues".into(),
//!     acceptable_tools: vec![],
//! }]);
//! assert_eq!(suite.run(&catalog, &Bm25Ranker::default(), 3).top1_accuracy, 1.0);
//! assert_eq!(suite.run(&catalog, &HybridRanker::default(), 3).top1_accuracy, 1.0);
//! ```
//!
//! ### 3. One-Line `rmcp` v3.12 Test Gate (`features = ["rmcp"]`)
//! ```rust,ignore
//! #[test]
//! fn mcp_tools_are_agent_ready() {
//!     let tools: Vec<rmcp::model::Tool> = my_server_tools();
//!     mcp_vol::assert_rmcp_tools_clean(&tools);
//! }
//! ```
//!
//! ### 4. Rule Codes (`VOL001`–`VOL024`)
//! - **Purpose Clarity:** `VOL001` missing description, `VOL002` tautology, `VOL003` vague verb
//! - **Usage Guidelines:** `VOL004` missing usage cue (catalog ≥ 5), `VOL005` missing sibling boundary
//! - **Behavioral Transparency:** `VOL006` annotation contradiction, `VOL007` missing annotations,
//!   `VOL008` undisclosed side effect/limit, `VOL018` unbounded list/search,
//!   `VOL019` coercive routing / hidden directive, `VOL024` missing return contract
//! - **Parameter Semantics (recursive `$ref`/nested):** `VOL009` undocumented param,
//!   `VOL010` unconstrained closed-set string, `VOL011` opaque name or missing date/regex format,
//!   `VOL020` incompatible/broken `inputSchema` or `$ref`, `VOL021` unsatisfiable schema constraint
//! - **Conciseness:** `VOL012` token budget exceeded (>250/tool or >15k/catalog), `VOL013` schema-prose duplication,
//!   `VOL023` excessive parameter count (>12) or nesting depth (>4)
//! - **Contextual Completeness:** `VOL014` tool collision (≥0.72 or dup), `VOL015` TDQS shadowing risk,
//!   `VOL016` empty `outputSchema` stub, `VOL017` SEP-986 / mixed naming style,
//!   `VOL022` duplicate or placeholder description
//!
//! ### 5. Mechanical RFC 6902 Auto-Fix, Baseline Eval Bootstrapping & Self-Describing Schemas
//! ```rust
//! use mcp_vol::prelude::*;
//!
//! let broken = r#"[{"name":"delete_all","description":"Deletes records.","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true,"destructiveHint":false}}]"#;
//! let catalog = Catalog::from_mcp_json(broken).unwrap();
//! let report = Auditor::default().audit(&catalog);
//! let patches = suggest_patches(&catalog, &report);
//! assert!(patches.patch_count >= 1);
//!
//! // Apply high-confidence patches deterministically and verify score lift
//! let (fixed_catalog, applied) = apply_patches(&catalog, &AuditConfig::default(), PatchConfidence::High);
//! assert_eq!(applied.errors_after, 0);
//! assert!(applied.score_after > applied.score_before);
//!
//! // Synthesize a starter routing eval suite in <1 ms, index with Bm25Index & inspect JSON Schemas
//! let suite = EvalSuite::generate_baseline(&fixed_catalog);
//! let index = Bm25Index::build(&fixed_catalog);
//! assert_eq!(suite.run(&fixed_catalog, &index, 1).top1_accuracy, 1.0);
//! assert!(json_schema_for(SchemaTarget::AuditReport)["properties"]["findings"].is_object());
//! ```

mod auditor;
mod collision;
mod compose;
mod error;
mod eval;
mod json_schema;
mod model;
mod patch;
mod ranker;
#[cfg(feature = "rmcp")]
mod rmcp_adapter;
mod rules;
#[cfg(feature = "sarif")]
mod sarif;
mod schema;
mod source_scan;
mod text;

pub use auditor::{diff_reports, AuditConfig, Auditor};
pub use compose::{
    compose_catalogs, parse_mcp_client_config, ComposeReport, CrossServerCollision,
    DeferralRecommendation, McpServerLaunch, ServerTokenShare,
};
pub use error::{Error, Result};
pub use eval::{
    compare_rankers, ConfusionEntry, EvalCase, EvalFailure, EvalReport, EvalSuite,
    RankerComparison, RankerScoreRow,
};
pub use json_schema::{json_schema_for, SchemaTarget};
pub use model::{
    AuditDiff, AuditReport, AuditSummary, Catalog, CollisionPair, Dimension, Finding, RepairPlan,
    RuleMeta, Severity, SourceLocation, Tier, ToolHints, ToolRepairItem, ToolScore, ToolSpec,
    SCHEMA_VERSION,
};
pub use patch::{
    apply_patches, suggest_patches, ApplyReport, JsonPatchOp, PatchConfidence, PatchSet,
    SuggestedPatch,
};
pub use ranker::{
    explain_query, Bm25Index, Bm25Ranker, HybridRanker, QueryExplanation, RankedTool, Ranker,
    TermContribution, TfIdfRanker, ToolExplanation,
};
#[cfg(feature = "rmcp")]
pub use rmcp_adapter::{assert_rmcp_tools_clean, audit_rmcp};
pub use rules::all_rules;
pub use source_scan::{
    check_source_syntax, scan_path, scan_source_str, SourceLanguage, SourceScanReport, SyntaxIssue,
};

/// Convenience one-line wildcard import for AI agents and test modules: `use mcp_vol::prelude::*;`.
pub mod prelude {
    #[cfg(feature = "rmcp")]
    pub use crate::rmcp_adapter::{assert_rmcp_tools_clean, audit_rmcp};
    pub use crate::{
        all_rules, apply_patches, assert_catalog_clean, audit_json, check_source_syntax,
        compare_rankers, compose_catalogs, diff_reports, explain_query, json_schema_for,
        parse_mcp_client_config, scan_path, scan_source_str, suggest_patches, ApplyReport,
        AuditConfig, AuditDiff, AuditReport, Auditor, Bm25Index, Bm25Ranker, Catalog,
        ComposeReport, Dimension, EvalCase, EvalReport, EvalSuite, Finding, HybridRanker,
        PatchConfidence, PatchSet, QueryExplanation, RankedTool, Ranker, RankerComparison,
        RepairPlan, SchemaTarget, Severity, SourceLanguage, SourceLocation, SourceScanReport,
        SyntaxIssue, TfIdfRanker, Tier, ToolHints, ToolSpec,
    };
}

/// One-line helper to parse and audit any MCP `tools/list` JSON string with default settings.
pub fn audit_json(json: &str) -> Result<AuditReport> {
    let catalog = Catalog::from_mcp_json(json)?;
    Ok(Auditor::new(AuditConfig::default()).audit(&catalog))
}

/// One-line `cargo test` assertion that panics with a prioritized agent-readable [`RepairPlan`]
/// if any finding meets or exceeds `Severity::Error`.
///
/// # Panics
///
/// Panics if [`AuditReport::passed`] is `false`.
pub fn assert_catalog_clean(catalog: &Catalog) {
    let report = Auditor::new(AuditConfig::default()).audit(catalog);
    assert!(
        report.passed(),
        "mcp-vol audit failed:\n{}",
        report.to_repair_plan().to_markdown()
    );
}
