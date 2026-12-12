use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::auditor::{AuditConfig, Auditor};
use crate::error::Result;
use crate::model::{AuditReport, Catalog, Severity, ToolHints, ToolSpec, SCHEMA_VERSION};
use crate::text::{infer_polarity, leading_name_verb, tokenize_raw, ActionPolarity};

/// Confidence tier of an automatically generated RFC 6902 patch suggestion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PatchConfidence {
    /// Heuristic fix that an AI agent or maintainer should verify against actual handler behavior.
    Medium,
    /// Mechanically certain fix (e.g., removing an empty outputSchema stub or resolving a direct contradiction).
    High,
}

/// Single RFC 6902 JSON Patch operation (`add`, `replace`, `remove`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonPatchOp {
    /// RFC 6902 operation name (`"add"`, `"replace"`, or `"remove"`).
    pub op: String,
    /// RFC 6901 JSON Pointer into the catalog in MCP `ListToolsResult` shape
    /// (`{"tools": [...]}`), addressing the tool by array index (`/tools/3/annotations`).
    /// The whole [`PatchSet`] applies in order with any standard RFC 6902 implementation.
    pub path: String,
    /// Value to add or replace (omitted for `"remove"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

/// Actionable machine-applicable patch linked back to a specific `VOL###` finding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SuggestedPatch {
    /// Rule code that triggered this patch (e.g., `"VOL006"`, `"VOL007"`, `"VOL016"`, `"VOL018"`).
    pub code: String,
    /// Target tool name.
    pub tool: String,
    /// Mechanical confidence level (`"high"` or `"medium"`).
    pub confidence: PatchConfidence,
    /// Short rationale explaining why this deterministic edit resolves the finding.
    pub rationale: String,
    /// Ordered RFC 6902 JSON Patch operations to apply.
    pub operations: Vec<JsonPatchOp>,
}

/// Collection of deterministic RFC 6902 patch suggestions returned by [`suggest_patches`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatchSet {
    /// Schema version.
    pub schema_version: String,
    /// Number of patches generated.
    pub patch_count: usize,
    /// Number of remaining findings that require prose authoring rather than mechanical patching.
    pub manual_prose_findings: usize,
    /// Suggested patches sorted highest confidence first, then code, then tool.
    pub patches: Vec<SuggestedPatch>,
}

impl PatchSet {
    /// Serializes this patch set as pretty-printed JSON.
    pub fn to_json_pretty(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Serializes this patch set as minified single-line JSON for token-constrained AI agents.
    pub fn to_json_compact(&self) -> Result<String> {
        Ok(serde_json::to_string(self)?)
    }
}

/// Generates deterministic RFC 6902 JSON Patch suggestions for mechanically fixable findings
/// (`VOL006`, `VOL007`, `VOL016`, `VOL017` tool names, `VOL018`) without calling an LLM.
#[must_use]
pub fn suggest_patches(catalog: &Catalog, report: &AuditReport) -> PatchSet {
    let mut patches = Vec::new();

    const DESTRUCTIVE_VERBS: &[&str] = &[
        "delete",
        "remove",
        "drop",
        "destroy",
        "purge",
        "truncate",
        "erase",
        "wipe",
        "overwrite",
        "reset",
        "revoke",
    ];
    const OPEN_WORLD_VERBS: &[&str] = &[
        "http", "fetch", "web", "slack", "github", "gitlab", "maps", "sentry", "brave", "send",
        "post", "publish", "deploy", "navigate",
    ];

    for finding in &report.findings {
        // Findings name their tool; when several tools share that name (itself a VOL005
        // finding) the target is ambiguous, so no index-addressed patch is emitted for it.
        let mut same_name = catalog
            .tools()
            .iter()
            .enumerate()
            .filter(|(_, t)| t.name == finding.tool)
            .map(|(i, _)| i);
        let (Some(tool_idx), None) = (same_name.next(), same_name.next()) else {
            continue;
        };
        let tool = &catalog.tools()[tool_idx];
        // Index-addressed so the operations are valid RFC 6902 against `{"tools": [...]}`.
        let ptr_tool = tool_idx.to_string();
        // `VOL020` / `VOL021` also report a broken `outputSchema`; the patches below only know
        // how to repair `inputSchema`, so output-schema findings stay manual.
        if finding.evidence.get("schema").and_then(Value::as_str) == Some("outputSchema") {
            continue;
        }

        match finding.code.as_str() {
            "VOL006" => {
                let ann = tool.annotations.as_ref();
                let mut ops = Vec::new();
                let mut set = |field: &str, value: bool| {
                    ops.push(JsonPatchOp {
                        op: "add".into(),
                        path: format!("/tools/{ptr_tool}/annotations/{field}"),
                        value: Some(json!(value)),
                    });
                };
                if finding.json_pointer.ends_with("/readOnlyHint") {
                    // Case 1: readOnlyHint is true, but the name or prose states mutation.
                    set("readOnlyHint", false);
                    if leading_name_verb(&tool.name, DESTRUCTIVE_VERBS).is_some() {
                        set("destructiveHint", true);
                    }
                } else if finding.json_pointer.ends_with("/destructiveHint") {
                    // The rule raises two different contradictions on this pointer; the
                    // evidence says which hint value was wrong.
                    match finding
                        .evidence
                        .get("destructive_hint")
                        .and_then(Value::as_bool)
                    {
                        // Case 2: destructiveHint is false, but the tool deletes/overwrites.
                        Some(false) => {
                            set("destructiveHint", true);
                            if ann.and_then(|a| a.read_only_hint) == Some(true) {
                                set("readOnlyHint", false);
                            }
                        }
                        // Case 3: destructiveHint is true on a tool that says it is read-only.
                        Some(true) => {
                            set("destructiveHint", false);
                            set("readOnlyHint", true);
                        }
                        None => {}
                    }
                }
                if !ops.is_empty() {
                    patches.push(SuggestedPatch {
                        code: "VOL006".into(),
                        tool: tool.name.clone(),
                        confidence: PatchConfidence::High,
                        rationale: "Align ToolAnnotations with the tool's declared action polarity to remove the behavioral contradiction.".into(),
                        operations: ops,
                    });
                }
            }
            "VOL007" => {
                let polarity = infer_polarity(&tool.name, None);
                let is_read = polarity == ActionPolarity::Read;
                let is_destructive =
                    !is_read && leading_name_verb(&tool.name, DESTRUCTIVE_VERBS).is_some();
                let is_open_world = tokenize_raw(&tool.name)
                    .iter()
                    .any(|t| OPEN_WORLD_VERBS.contains(&t.as_str()));

                patches.push(SuggestedPatch {
                    code: "VOL007".into(),
                    tool: tool.name.clone(),
                    confidence: PatchConfidence::Medium,
                    rationale: "Infer baseline MCP ToolAnnotations from tool name polarity (verify against actual handler implementation).".into(),
                    operations: if tool.annotations.is_some() {
                        // Keep existing annotation members (e.g. `title`): add each hint.
                        [
                            ("readOnlyHint", is_read),
                            ("destructiveHint", is_destructive),
                            ("idempotentHint", is_read),
                            ("openWorldHint", is_open_world),
                        ]
                        .into_iter()
                        .map(|(field, val)| JsonPatchOp {
                            op: "add".into(),
                            path: format!("/tools/{ptr_tool}/annotations/{field}"),
                            value: Some(json!(val)),
                        })
                        .collect()
                    } else {
                        vec![JsonPatchOp {
                            op: "add".into(),
                            path: format!("/tools/{ptr_tool}/annotations"),
                            value: Some(json!({
                                "readOnlyHint": is_read,
                                "destructiveHint": is_destructive,
                                "idempotentHint": is_read,
                                "openWorldHint": is_open_world
                            })),
                        }]
                    },
                });
            }
            "VOL016" => {
                patches.push(SuggestedPatch {
                    code: "VOL016".into(),
                    tool: tool.name.clone(),
                    confidence: PatchConfidence::High,
                    rationale: "Remove uninformative empty `{\"type\":\"object\"}` outputSchema stub until typed return properties are defined.".into(),
                    operations: vec![JsonPatchOp {
                        op: "remove".into(),
                        path: format!("/tools/{ptr_tool}/outputSchema"),
                        value: None,
                    }],
                });
            }
            "VOL017" if finding.tool != "<catalog>" => {
                if let Some(sanitized) = sep986_name(&tool.name).filter(|n| *n != tool.name) {
                    patches.push(SuggestedPatch {
                        code: "VOL017".into(),
                        tool: tool.name.clone(),
                        confidence: PatchConfidence::Medium,
                        rationale: format!(
                            "Normalize tool identifier to SEP-986-compliant snake_case ('{sanitized}')."
                        ),
                        operations: vec![JsonPatchOp {
                            op: "replace".into(),
                            path: format!("/tools/{ptr_tool}/name"),
                            value: Some(json!(sanitized)),
                        }],
                    });
                }
            }
            "VOL018" => {
                patches.push(SuggestedPatch {
                    code: "VOL018".into(),
                    tool: tool.name.clone(),
                    confidence: PatchConfidence::Medium,
                    rationale: "Add an optional `limit` parameter (default 50, max 100) to cap context-window output. Only apply it once the server handler enforces the limit: a schema-only `limit` the server ignores makes agents believe results are capped when they are not.".into(),
                    operations: {
                        let limit = json!({
                            "type": "integer",
                            "minimum": 1,
                            "maximum": 100,
                            "default": 50,
                            "description": "Maximum number of items to return per call (default 50, max 100)."
                        });
                        // RFC 6902 `add` needs the parent to exist; create `properties` if absent.
                        if tool.input_schema.get("properties").is_some_and(Value::is_object) {
                            vec![JsonPatchOp {
                                op: "add".into(),
                                path: format!("/tools/{ptr_tool}/inputSchema/properties/limit"),
                                value: Some(limit),
                            }]
                        } else {
                            vec![JsonPatchOp {
                                op: "add".into(),
                                path: format!("/tools/{ptr_tool}/inputSchema/properties"),
                                value: Some(json!({ "limit": limit })),
                            }]
                        }
                    },
                });
            }
            "VOL020" => {
                if finding
                    .evidence
                    .get("root_not_object")
                    .and_then(Value::as_bool)
                    == Some(true)
                {
                    let op = if tool.input_schema.contains_key("type") {
                        "replace"
                    } else {
                        "add"
                    };
                    patches.push(SuggestedPatch {
                        code: "VOL020".into(),
                        tool: tool.name.clone(),
                        confidence: PatchConfidence::High,
                        rationale: "Set root `inputSchema.type` to `\"object\"` for strict MCP & LLM tool-calling compatibility.".into(),
                        operations: vec![JsonPatchOp {
                            op: op.into(),
                            path: format!("/tools/{ptr_tool}/inputSchema/type"),
                            value: Some(json!("object")),
                        }],
                    });
                }
            }
            "VOL021" => {
                // Only the root-level dangling `required` names the finding reports; a finding
                // raised for an empty `enum` or inverted bounds gets no patch. The rule does not
                // report dangling names on objects with `allOf`/`oneOf`/`anyOf`, so names
                // declared in a combinator branch are never touched.
                let dangling: BTreeSet<&str> = finding
                    .evidence
                    .get("dangling_required")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|d| d.get("pointer").and_then(Value::as_str) == Some(""))
                    .filter_map(|d| d.get("property").and_then(Value::as_str))
                    .collect();
                let req_arr = tool.input_schema.get("required").and_then(Value::as_array);
                if let (false, Some(req_arr)) = (dangling.is_empty(), req_arr) {
                    let cleaned: Vec<Value> = req_arr
                        .iter()
                        .filter(|v| v.as_str().is_none_or(|name| !dangling.contains(name)))
                        .cloned()
                        .collect();
                    if cleaned.len() < req_arr.len() {
                        patches.push(SuggestedPatch {
                            code: "VOL021".into(),
                            tool: tool.name.clone(),
                            // The server may really need the undeclared field (the right fix
                            // can be declaring it), so this is a guess to verify.
                            confidence: PatchConfidence::Medium,
                            rationale: "Remove undeclared property names from root `inputSchema.required` so the schema is satisfiable (or declare them in `properties` if the server needs them).".into(),
                            operations: vec![JsonPatchOp {
                                op: "replace".into(),
                                path: format!("/tools/{ptr_tool}/inputSchema/required"),
                                value: Some(Value::Array(cleaned)),
                            }],
                        });
                    }
                }
            }
            _ => {}
        }
    }

    // A high-confidence patch is a promise: it must not trade one finding for another.
    patches.retain(|p| p.confidence != PatchConfidence::High || high_patch_is_safe(catalog, p));

    patches.sort_by(|a, b| {
        b.confidence
            .cmp(&a.confidence)
            .then_with(|| a.code.cmp(&b.code))
            .then_with(|| a.tool.cmp(&b.tool))
    });

    let patch_count = patches.len();
    let patched: BTreeSet<(&str, &str)> = patches
        .iter()
        .map(|p| (p.code.as_str(), p.tool.as_str()))
        .collect();
    let manual_prose_findings = report
        .findings
        .iter()
        .filter(|f| !patched.contains(&(f.code.as_str(), f.tool.as_str())))
        .count();

    PatchSet {
        schema_version: SCHEMA_VERSION.into(),
        patch_count,
        manual_prose_findings,
        patches,
    }
}

/// Verified before/after summary produced by [`apply_patches`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApplyReport {
    /// Schema version.
    pub schema_version: String,
    /// Minimum patch confidence applied (`"high"` or `"medium"`).
    pub min_confidence: PatchConfidence,
    /// Number of patches successfully applied to the catalog.
    pub applied_patch_count: usize,
    /// Number of suggested patches skipped (below confidence threshold or unsafe rename collision).
    pub skipped_patch_count: usize,
    /// Catalog overall score before applying patches (1.0–5.0).
    pub score_before: f64,
    /// Catalog overall score after applying patches (1.0–5.0).
    pub score_after: f64,
    /// Error count before patching.
    pub errors_before: usize,
    /// Error count after patching.
    pub errors_after: usize,
    /// Warning count before patching.
    pub warnings_before: usize,
    /// Warning count after patching.
    pub warnings_after: usize,
    /// Deduplicated rule codes remediated in this pass.
    pub applied_codes: Vec<String>,
    /// Remaining findings after patching (typically prose/schema authoring items).
    pub remaining_findings: usize,
}

impl ApplyReport {
    /// Serializes this apply report as pretty-printed JSON.
    pub fn to_json_pretty(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Serializes this apply report as minified single-line JSON.
    pub fn to_json_compact(&self) -> Result<String> {
        Ok(serde_json::to_string(self)?)
    }
}

/// Deterministically applies all mechanical patches at or above `min_confidence` to a cloned
/// [`Catalog`], re-audits the result, and returns both the repaired catalog and a verified
/// before/after [`ApplyReport`].
#[must_use]
pub fn apply_patches(
    catalog: &Catalog,
    config: &AuditConfig,
    min_confidence: PatchConfidence,
) -> (Catalog, ApplyReport) {
    let auditor = Auditor::new(config.clone());
    let before = auditor.audit(catalog);
    let patch_set = suggest_patches(catalog, &before);

    let mut tools = catalog.tools().to_vec();
    let mut applied_patch_count = 0usize;
    let mut skipped_patch_count = 0usize;
    let mut applied_codes_set: BTreeSet<String> = BTreeSet::new();

    for patch in &patch_set.patches {
        if patch.confidence < min_confidence {
            skipped_patch_count += 1;
            continue;
        }
        // Paths are index-addressed, so a rename by an earlier patch cannot misroute this one.
        let Some(tool_idx) = patch
            .operations
            .first()
            .and_then(|op| op.path.strip_prefix("/tools/"))
            .and_then(|rest| rest.split('/').next())
            .and_then(|idx| idx.parse::<usize>().ok())
            .filter(|idx| *idx < tools.len())
        else {
            skipped_patch_count += 1;
            continue;
        };

        let applied_any = apply_ops(&mut tools, tool_idx, &patch.operations);

        if applied_any {
            applied_patch_count += 1;
            applied_codes_set.insert(patch.code.clone());
        } else {
            skipped_patch_count += 1;
        }
    }

    let fixed_catalog = Catalog::new(tools);
    let after = auditor.audit(&fixed_catalog);

    // Whole-catalog safety check: if applying the batch raised error count or lowered the
    // overall score (for instance, two medium `VOL018` limit patches pushing similar siblings
    // over `collision_threshold`), replay greedily and skip any patch that worsens the audit.
    let (fixed_catalog, after) = if after.summary.error_count > before.summary.error_count
        || after.summary.overall_score < before.summary.overall_score
    {
        let mut safe_tools = catalog.tools().to_vec();
        let mut safe_report = before.clone();
        applied_patch_count = 0;
        skipped_patch_count = 0;
        applied_codes_set.clear();

        for patch in &patch_set.patches {
            if patch.confidence < min_confidence {
                skipped_patch_count += 1;
                continue;
            }
            let Some(tool_idx) = patch_tool_index(patch) else {
                skipped_patch_count += 1;
                continue;
            };
            if tool_idx >= safe_tools.len() {
                skipped_patch_count += 1;
                continue;
            }
            let mut candidate_tools = safe_tools.clone();
            if !apply_ops(&mut candidate_tools, tool_idx, &patch.operations) {
                skipped_patch_count += 1;
                continue;
            }
            let candidate_catalog = Catalog::new(candidate_tools);
            let candidate_report = auditor.audit(&candidate_catalog);
            if candidate_report.summary.error_count <= safe_report.summary.error_count
                && candidate_report.summary.overall_score >= safe_report.summary.overall_score
            {
                safe_tools = candidate_catalog.tools().to_vec();
                safe_report = candidate_report;
                applied_patch_count += 1;
                applied_codes_set.insert(patch.code.clone());
            } else {
                skipped_patch_count += 1;
            }
        }
        (Catalog::new(safe_tools), safe_report)
    } else {
        (fixed_catalog, after)
    };

    let report = ApplyReport {
        schema_version: SCHEMA_VERSION.into(),
        min_confidence,
        applied_patch_count,
        skipped_patch_count,
        score_before: round2_f64(before.summary.overall_score),
        score_after: round2_f64(after.summary.overall_score),
        errors_before: before.summary.error_count,
        errors_after: after.summary.error_count,
        warnings_before: before.summary.warning_count,
        warnings_after: after.summary.warning_count,
        applied_codes: applied_codes_set.into_iter().collect(),
        remaining_findings: after.findings.len(),
    };

    (fixed_catalog, report)
}

/// Applies one patch's operations to `tools[tool_idx]` and reports whether any took effect.
/// Every path is `/tools/<index>/<field...>`; only the field part is read.
fn apply_ops(tools: &mut [ToolSpec], tool_idx: usize, operations: &[JsonPatchOp]) -> bool {
    let mut applied_any = false;
    for op in operations {
        // Every path is `/tools/<index>/<field...>`; dispatch on the field part.
        let field = op
            .path
            .strip_prefix("/tools/")
            .and_then(|rest| rest.split_once('/'))
            .map_or("", |(_, field)| field);
        let value = op.value.as_ref();
        let tool = &mut tools[tool_idx];
        match (op.op.as_str(), field) {
            ("add" | "replace", "annotations") => {
                if let Some(hints) =
                    value.and_then(|v| serde_json::from_value::<ToolHints>(v.clone()).ok())
                {
                    tool.annotations = Some(hints);
                    applied_any = true;
                }
            }
            ("add" | "replace", hint) if hint.starts_with("annotations/") => {
                if let Some(val) = value.and_then(Value::as_bool) {
                    let hints = tool.annotations.get_or_insert_with(ToolHints::default);
                    let slot = match &hint["annotations/".len()..] {
                        "readOnlyHint" => Some(&mut hints.read_only_hint),
                        "destructiveHint" => Some(&mut hints.destructive_hint),
                        "idempotentHint" => Some(&mut hints.idempotent_hint),
                        "openWorldHint" => Some(&mut hints.open_world_hint),
                        _ => None,
                    };
                    if let Some(slot) = slot {
                        *slot = Some(val);
                        applied_any = true;
                    }
                }
            }
            ("remove", "outputSchema") => {
                tool.output_schema = None;
                applied_any = true;
            }
            ("add" | "replace", "inputSchema/type" | "inputSchema/required") => {
                if let Some(val) = value {
                    let key = &field["inputSchema/".len()..];
                    tool.input_schema.insert(key.to_string(), val.clone());
                    applied_any = true;
                }
            }
            ("add", "inputSchema/properties") => {
                if let Some(val) = value {
                    tool.input_schema
                        .insert("properties".to_string(), val.clone());
                    applied_any = true;
                }
            }
            ("add", prop) if prop.starts_with("inputSchema/properties/") => {
                if let Some(val) = value {
                    let prop_name = unescape_pointer(&prop["inputSchema/properties/".len()..]);
                    let props_entry = tool
                        .input_schema
                        .entry("properties".to_string())
                        .or_insert_with(|| Value::Object(Map::new()));
                    if let Some(props_map) = props_entry.as_object_mut() {
                        props_map.insert(prop_name, val.clone());
                        applied_any = true;
                    }
                }
            }
            ("replace", "name") => {
                if let Some(new_name) = value.and_then(Value::as_str) {
                    let collision = tools
                        .iter()
                        .enumerate()
                        .any(|(i, t)| i != tool_idx && t.name == new_name);
                    if !collision {
                        tools[tool_idx].name = new_name.to_string();
                        applied_any = true;
                    }
                }
            }
            _ => {}
        }
    }
    applied_any
}

/// Applies a high-confidence patch to a lone copy of its tool and checks that it does not
/// trade one defect for another: no new error-severity finding and no new finding of the
/// patch's own rule may appear. (A warning that only becomes applicable once the hints are
/// truthful, such as `VOL008` asking a now-destructive tool to disclose its side effects, is
/// the honest consequence of the fix, not a regression.)
fn high_patch_is_safe(catalog: &Catalog, patch: &SuggestedPatch) -> bool {
    let Some(tool) = patch_tool_index(patch).and_then(|idx| catalog.tools().get(idx)) else {
        return false;
    };
    let auditor = Auditor::default();
    let keys = |t: &ToolSpec| -> BTreeSet<(String, String)> {
        auditor
            .audit(&Catalog::new([t.clone()]))
            .findings
            .into_iter()
            .filter(|f| f.severity == Severity::Error || f.code == patch.code)
            .map(|f| (f.code, f.json_pointer))
            .collect()
    };
    let mut lone = vec![tool.clone()];
    if !apply_ops(&mut lone, 0, &patch.operations) {
        return false;
    }
    keys(&lone[0]).is_subset(&keys(tool))
}

fn patch_tool_index(patch: &SuggestedPatch) -> Option<usize> {
    patch
        .operations
        .first()
        .and_then(|op| op.path.strip_prefix("/tools/"))
        .and_then(|rest| rest.split('/').next())
        .and_then(|idx| idx.parse::<usize>().ok())
}

/// SEP-986 tool identifiers are 1-128 ASCII characters from `[A-Za-z0-9._-]`.
const SEP986_MAX_LEN: usize = 128;

/// Builds a SEP-986-valid snake_case identifier from `name`: Latin letters with diacritics are
/// folded to ASCII (`araç` -> `arac`), any other character separates words, and the result is
/// cut at a word boundary to 128 characters. `None` when nothing ASCII is left to keep.
fn sep986_name(name: &str) -> Option<String> {
    let mut folded = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii() {
            folded.push(c);
        } else {
            folded.push_str(fold_to_ascii(c));
        }
    }
    let mut out = String::new();
    for token in tokenize_raw(&folded) {
        let extra = usize::from(!out.is_empty()) + token.len();
        if out.len() + extra > SEP986_MAX_LEN {
            break;
        }
        if !out.is_empty() {
            out.push('_');
        }
        out.push_str(&token);
    }
    (!out.is_empty()).then_some(out)
}

/// Folds common Latin letters with diacritics to their ASCII base letter; every other non-ASCII
/// character becomes a space (a word separator). Callers pass only non-ASCII characters.
fn fold_to_ascii(c: char) -> &'static str {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'Ā' | 'Ă' | 'Ą' => "A",
        'ç' | 'ć' | 'č' => "c",
        'Ç' | 'Ć' | 'Č' => "C",
        'ď' | 'đ' => "d",
        'Ď' | 'Đ' => "D",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ę' | 'ě' => "e",
        'È' | 'É' | 'Ê' | 'Ë' | 'Ē' | 'Ę' | 'Ě' => "E",
        'ğ' => "g",
        'Ğ' => "G",
        'ì' | 'í' | 'î' | 'ï' | 'ī' | 'ı' => "i",
        'Ì' | 'Í' | 'Î' | 'Ï' | 'Ī' | 'İ' => "I",
        'ł' => "l",
        'Ł' => "L",
        'ñ' | 'ń' | 'ň' => "n",
        'Ñ' | 'Ń' | 'Ň' => "N",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => "o",
        'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' | 'Ō' | 'Ő' => "O",
        'ř' => "r",
        'Ř' => "R",
        'ś' | 'š' | 'ş' => "s",
        'Ś' | 'Š' | 'Ş' => "S",
        'ť' | 'ţ' => "t",
        'Ť' | 'Ţ' => "T",
        'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' => "u",
        'Ù' | 'Ú' | 'Û' | 'Ü' | 'Ū' | 'Ů' | 'Ű' => "U",
        'ý' | 'ÿ' => "y",
        'Ý' | 'Ÿ' => "Y",
        'ź' | 'ż' | 'ž' => "z",
        'Ź' | 'Ż' | 'Ž' => "Z",
        'ß' => "ss",
        'æ' => "ae",
        'Æ' => "AE",
        _ => " ",
    }
}

fn round2_f64(v: f32) -> f64 {
    (f64::from(v) * 100.0).round() / 100.0
}

fn unescape_pointer(segment: &str) -> String {
    segment.replace("~1", "/").replace("~0", "~")
}
