//! Regression tests for the deterministic fixer (`suggest_patches` / `apply_patches`).
//!
//! Every high-confidence patch must leave the catalog strictly better: the finding it targets
//! goes away (or shrinks) and no new finding appears.

use std::collections::BTreeSet;

use mcp_vol::{
    apply_patches, suggest_patches, AuditConfig, Auditor, Catalog, PatchConfidence, ToolSpec,
};
use serde_json::{json, Value};

fn catalog(raw: Value) -> Catalog {
    Catalog::from_mcp_json(&raw.to_string()).unwrap()
}

fn finding_keys(catalog: &Catalog) -> BTreeSet<(String, String, String)> {
    Auditor::default()
        .audit(catalog)
        .findings
        .into_iter()
        .map(|f| (f.code, f.tool, f.json_pointer))
        .collect()
}

fn hint(tool: &ToolSpec, f: impl Fn(&mcp_vol::ToolHints) -> Option<bool>) -> Option<bool> {
    tool.annotations.as_ref().and_then(f)
}

#[test]
fn vol006_destructive_prose_patch_marks_tool_destructive_not_read_only() {
    // A read-looking name with destructive prose and `destructiveHint: false`.
    let cat = catalog(json!({"tools": [{
        "name": "get_cache_stats",
        "description": "Removes expired entries from the cache and returns hit/miss statistics.",
        "inputSchema": {"type": "object"},
        "annotations": {"destructiveHint": false}
    }]}));
    let (fixed, report) = apply_patches(&cat, &AuditConfig::default(), PatchConfidence::High);
    let tool = fixed.get("get_cache_stats").unwrap();
    assert_eq!(hint(tool, |a| a.destructive_hint), Some(true));
    assert_ne!(hint(tool, |a| a.read_only_hint), Some(true));
    assert!(
        !finding_keys(&fixed).iter().any(|(c, _, _)| c == "VOL006"),
        "{report:?}"
    );
}

#[test]
fn vol006_read_only_claim_patch_clears_destructive_hint() {
    let cat = catalog(json!({"tools": [{
        "name": "get_report",
        "description": "Read-only view of the monthly usage report.",
        "inputSchema": {"type": "object"},
        "annotations": {"destructiveHint": true}
    }]}));
    let (fixed, _) = apply_patches(&cat, &AuditConfig::default(), PatchConfidence::High);
    let tool = fixed.get("get_report").unwrap();
    assert_eq!(hint(tool, |a| a.destructive_hint), Some(false));
    assert_eq!(hint(tool, |a| a.read_only_hint), Some(true));
    assert!(!finding_keys(&fixed).iter().any(|(c, _, _)| c == "VOL006"));
}

#[test]
fn high_patch_that_would_raise_a_new_contradiction_is_not_suggested() {
    // Case 3 fires (read prefix + "read-only" + destructiveHint: true), but the prose also
    // says it deletes files: flipping to readOnlyHint: true would only trade one
    // contradiction for another.
    let cat = catalog(json!({"tools": [{
        "name": "get_report",
        "description": "Read-only report view. Deletes temporary export files afterwards.",
        "inputSchema": {"type": "object"},
        "annotations": {"destructiveHint": true}
    }]}));
    let before = finding_keys(&cat);
    let (fixed, _) = apply_patches(&cat, &AuditConfig::default(), PatchConfidence::High);
    let after = finding_keys(&fixed);
    assert!(
        after.is_subset(&before),
        "new findings: {after:?} vs {before:?}"
    );
}

#[test]
fn vol021_patch_leaves_required_alone_when_the_finding_is_about_bounds() {
    // `device_id` is declared in an `allOf` branch; the finding is the inverted range.
    let cat = catalog(json!({"tools": [{
        "name": "set_mode",
        "description": "Sets the fan speed level on one device.",
        "inputSchema": {
            "type": "object",
            "allOf": [{"properties": {"device_id": {"type": "string", "description": "Device ID."}}}],
            "properties": {"level": {"type": "integer", "minimum": 5, "maximum": 1, "description": "Speed level."}},
            "required": ["device_id"]
        },
        "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}
    }]}));
    let report = Auditor::default().audit(&cat);
    assert!(report.findings.iter().any(|f| f.code == "VOL021"));
    let patches = suggest_patches(&cat, &report);
    assert!(
        !patches.patches.iter().any(|p| p.code == "VOL021"),
        "{patches:?}"
    );
    let (fixed, _) = apply_patches(&cat, &AuditConfig::default(), PatchConfidence::Medium);
    assert_eq!(
        fixed.get("set_mode").unwrap().input_schema["required"],
        json!(["device_id"])
    );
}

#[test]
fn vol021_dangling_required_patch_is_medium_confidence() {
    // The server may really need `nonexistent_prop`; dropping it from `required` is a guess.
    let cat = catalog(json!({"tools": [{
        "name": "get_account",
        "description": "Reads one account record from the local cache.",
        "inputSchema": {
            "type": "object",
            "properties": {"account_id": {"type": "string", "description": "Account ID."}},
            "required": ["account_id", "nonexistent_prop"]
        },
        "annotations": {"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}
    }]}));
    let report = Auditor::default().audit(&cat);
    let patches = suggest_patches(&cat, &report);
    let p = patches.patches.iter().find(|p| p.code == "VOL021").unwrap();
    assert_eq!(p.confidence, PatchConfidence::Medium);
    assert_eq!(p.operations[0].value, Some(json!(["account_id"])));
}

#[test]
fn vol017_patch_produces_a_sep986_valid_name() {
    let long = format!("list {}", "very long name ".repeat(12));
    let cat = Catalog::new([
        ToolSpec::new(
            "araç listele",
            Some("Lists the tools."),
            json!({"type": "object"}).as_object().unwrap().clone(),
        ),
        ToolSpec::new(
            long.clone(),
            Some("Lists items."),
            json!({"type": "object"}).as_object().unwrap().clone(),
        ),
        ToolSpec::new(
            "列出 工具",
            Some("Lists items."),
            json!({"type": "object"}).as_object().unwrap().clone(),
        ),
    ]);
    let report = Auditor::default().audit(&cat);
    let patches = suggest_patches(&cat, &report);
    let valid = |s: &str| {
        !s.is_empty()
            && s.len() <= 128
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    };
    let renames: Vec<(&str, &str)> = patches
        .patches
        .iter()
        .filter(|p| p.code == "VOL017")
        .map(|p| {
            (
                p.tool.as_str(),
                p.operations[0].value.as_ref().unwrap().as_str().unwrap(),
            )
        })
        .collect();
    for (_, new_name) in &renames {
        assert!(valid(new_name), "invalid rename {new_name:?}");
    }
    assert!(
        renames.contains(&("araç listele", "arac_listele")),
        "{renames:?}"
    );
    assert!(renames.iter().any(|(t, _)| *t == long));
    // Nothing ASCII to keep: no rename is better than a made-up one.
    assert!(
        !renames.iter().any(|(t, _)| *t == "列出 工具"),
        "{renames:?}"
    );
}

#[test]
fn vol018_limit_patch_rationale_warns_that_the_server_must_enforce_it() {
    let cat = catalog(json!({"tools": [{
        "name": "list_items",
        "description": "Lists every inventory item stored locally.",
        "inputSchema": {"type": "object", "properties": {}}
    }]}));
    let report = Auditor::default().audit(&cat);
    let patches = suggest_patches(&cat, &report);
    let p = patches.patches.iter().find(|p| p.code == "VOL018").unwrap();
    assert_eq!(p.confidence, PatchConfidence::Medium);
    assert!(
        p.rationale.contains("server") && p.rationale.contains("enforce"),
        "{}",
        p.rationale
    );
}

#[test]
fn high_confidence_fix_never_adds_findings_on_the_benchmark_catalogs() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = vec![root.join("examples/sample_tools.json")];
    for entry in std::fs::read_dir(root.join("benchmarks/catalogs")).unwrap() {
        files.push(entry.unwrap().path());
    }
    files.sort();
    for path in files {
        let raw = std::fs::read_to_string(&path).unwrap();
        let cat = Catalog::from_mcp_json(&raw).unwrap();
        let before = finding_keys(&cat);
        let (fixed, report) = apply_patches(&cat, &AuditConfig::default(), PatchConfidence::High);
        let after = finding_keys(&fixed);
        let added: Vec<_> = after.difference(&before).collect();
        assert!(added.is_empty(), "{}: {added:?}", path.display());
        assert!(report.errors_after <= report.errors_before);
    }
}
