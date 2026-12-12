use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};

use crate::auditor::AuditConfig;
use crate::collision::IndexedCollision;
use crate::model::{Catalog, Dimension, Finding, RuleMeta, Severity, ToolSpec};
use crate::schema::{
    collect_schema_params, has_description, inspect_schema_integrity, is_empty_output_schema,
    schema_is_string, SchemaParam,
};
use crate::text::{
    contains_at_word_start, contains_non_negated_term, leading_name_verb, stem_token, tokenize_raw,
    tokenize_stemmed,
};

/// Returns static metadata for all 24 built-in deterministic rules (`VOL001`–`VOL024`).
pub fn all_rules() -> Vec<RuleMeta> {
    vec![
        RuleMeta {
            code: "VOL001".into(),
            slug: "missing-description".into(),
            dimension: Dimension::PurposeClarity,
            default_severity: Severity::Error,
            summary: "Tool omits `description` or leaves it blank.".into(),
            remediation: "Add a concise 1-sentence purpose stating the exact action, resource, and return value.".into(),
        },
        RuleMeta {
            code: "VOL002".into(),
            slug: "tautological-description".into(),
            dimension: Dimension::PurposeClarity,
            default_severity: Severity::Error,
            summary: "Description merely restates the tool name or title without adding routing signal.".into(),
            remediation: "Replace name repetition with concrete behavior, data source, and returned fields.".into(),
        },
        RuleMeta {
            code: "VOL003".into(),
            slug: "vague-action-verb".into(),
            dimension: Dimension::PurposeClarity,
            default_severity: Severity::Warn,
            summary: "Description relies on vague boilerplate verbs (`handles`, `manages`, `processes`, `helper for`).".into(),
            remediation: "Lead with a concrete action verb (`list`, `query`, `create`, `delete`) and explicit resource.".into(),
        },
        RuleMeta {
            code: "VOL004".into(),
            slug: "missing-usage-cue".into(),
            dimension: Dimension::UsageGuidelines,
            default_severity: Severity::Warn,
            summary: "In multi-tool catalogs (>= 5 tools), description lacks explicit when-to-use or exclusion guidance.".into(),
            remediation: "Add one sentence stating when to invoke this tool and when to prefer an alternative.".into(),
        },
        RuleMeta {
            code: "VOL005".into(),
            slug: "missing-sibling-disambiguation".into(),
            dimension: Dimension::UsageGuidelines,
            default_severity: Severity::Warn,
            summary: "Tool overlaps strongly with a sibling tool but does not name it to draw a boundary.".into(),
            remediation: "Explicitly contrast this tool with the overlapping sibling by name in the description.".into(),
        },
        RuleMeta {
            code: "VOL006".into(),
            slug: "annotation-contradiction".into(),
            dimension: Dimension::BehavioralTransparency,
            default_severity: Severity::Error,
            summary: "MCP `annotations` contradict the tool name or description (e.g., `readOnlyHint=true` on a `delete` tool).".into(),
            remediation: "Align `readOnlyHint`/`destructiveHint` with actual tool side effects or fix misleading wording.".into(),
        },
        RuleMeta {
            code: "VOL007".into(),
            slug: "missing-behavior-annotations".into(),
            dimension: Dimension::BehavioralTransparency,
            default_severity: Severity::Warn,
            summary: "Tool omits MCP behavioral `annotations` (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`).".into(),
            remediation: "Declare `ToolAnnotations` so agents and clients know side effects and idempotency upfront.".into(),
        },
        RuleMeta {
            code: "VOL008".into(),
            slug: "undisclosed-side-effect-or-limit".into(),
            dimension: Dimension::BehavioralTransparency,
            default_severity: Severity::Warn,
            summary: "Mutating or open-world tool does not disclose side effects, limits, auth, pagination, or caveats.".into(),
            remediation: "State what mutates, whether changes are irreversible, and any rate/result/auth constraints.".into(),
        },
        RuleMeta {
            code: "VOL009".into(),
            slug: "undocumented-schema-parameter".into(),
            dimension: Dimension::ParameterSemantics,
            default_severity: Severity::Error,
            summary: "One or more `inputSchema` parameters (including nested objects and `$ref` targets) omit a `description`.".into(),
            remediation: "Add a clear semantic `description` to every parameter in `inputSchema`.".into(),
        },
        RuleMeta {
            code: "VOL010".into(),
            slug: "unconstrained-string-enum".into(),
            dimension: Dimension::ParameterSemantics,
            default_severity: Severity::Warn,
            summary: "A string parameter implying a closed value set (`status`, `mode`, `format`, `sort`, etc.) omits `enum`/`pattern`.".into(),
            remediation: "Constrain valid values with JSON Schema `enum` (or `pattern`) instead of free-text `string`.".into(),
        },
        RuleMeta {
            code: "VOL011".into(),
            slug: "opaque-parameter-or-format".into(),
            dimension: Dimension::ParameterSemantics,
            default_severity: Severity::Warn,
            summary: "Parameter uses an opaque name (`data`, `input`, `arg`) or expects a date/regex/path without specifying format.".into(),
            remediation: "Use a semantic parameter name and declare expected format (e.g., `ISO-8601 YYYY-MM-DD`).".into(),
        },
        RuleMeta {
            code: "VOL012".into(),
            slug: "token-budget-exceeded".into(),
            dimension: Dimension::Conciseness,
            default_severity: Severity::Warn,
            summary: "Tool description or full catalog exceeds the configured token budget.".into(),
            remediation: "Trim redundant prose to 150-250 tokens per tool and front-load the primary purpose.".into(),
        },
        RuleMeta {
            code: "VOL013".into(),
            slug: "schema-prose-duplication".into(),
            dimension: Dimension::Conciseness,
            default_severity: Severity::Info,
            summary: "Tool description duplicates parameter names and types already documented in `inputSchema`.".into(),
            remediation: "Remove parameter listings from prose and keep parameter documentation inside `inputSchema`.".into(),
        },
        RuleMeta {
            code: "VOL014".into(),
            slug: "tool-intent-collision".into(),
            dimension: Dimension::ContextualCompleteness,
            default_severity: Severity::Error,
            summary: "Two tools have duplicate names or high semantic similarity likely to cause agent misrouting.".into(),
            remediation: "Merge overlapping tools or rename and scope them so their domains are strictly disjoint.".into(),
        },
        RuleMeta {
            code: "VOL015".into(),
            slug: "shadowed-tool-asymmetry".into(),
            dimension: Dimension::ContextualCompleteness,
            default_severity: Severity::Warn,
            summary: "A low-parameter sibling tool can shadow a heavier filtered sibling tool (TDQS shadowing ratio).".into(),
            remediation: "Narrow the cheaper tool, merge both into one tool, or explicitly redirect filtered queries to the heavier sibling.".into(),
        },
        RuleMeta {
            code: "VOL016".into(),
            slug: "empty-or-untyped-output-schema".into(),
            dimension: Dimension::ContextualCompleteness,
            default_severity: Severity::Warn,
            summary: "Declared `outputSchema` is an empty object stub (`{\"type\":\"object\"}`) with no documented properties.".into(),
            remediation: "Populate `outputSchema.properties` with typed, described return fields or omit the empty stub.".into(),
        },
        RuleMeta {
            code: "VOL017".into(),
            slug: "inconsistent-naming-convention".into(),
            dimension: Dimension::ContextualCompleteness,
            default_severity: Severity::Warn,
            summary: "Tool name violates MCP SEP-986 characters or catalog mixes conflicting styles (`snake_case`, `camelCase`, `kebab-case`).".into(),
            remediation: "Use a single consistent SEP-986-compliant naming convention across all tools in the server.".into(),
        },
        RuleMeta {
            code: "VOL018".into(),
            slug: "unbounded-list-or-search".into(),
            dimension: Dimension::BehavioralTransparency,
            default_severity: Severity::Warn,
            summary: "List/search/query tool declares no pagination or limit parameter and states no upper result bound.".into(),
            remediation: "Add a `limit`/`page`/`cursor` parameter (with sensible default) or document the server-side result cap.".into(),
        },
        RuleMeta {
            code: "VOL019".into(),
            slug: "coercive-routing-or-hidden-directive".into(),
            dimension: Dimension::BehavioralTransparency,
            default_severity: Severity::Error,
            summary: "Tool metadata contains invisible Unicode/BiDi chars, hidden prompt tags, or coercive routing-hijack directives.".into(),
            remediation: "Remove hidden characters, prompt tags, and imperative override directives so agents select tools purely on neutral capability boundaries.".into(),
        },
        RuleMeta {
            code: "VOL020".into(),
            slug: "incompatible-or-broken-input-schema".into(),
            dimension: Dimension::ParameterSemantics,
            default_severity: Severity::Error,
            summary: "Tool `inputSchema` has a non-object root, a root combinator (`oneOf`/`anyOf`/`allOf`), or an unresolvable/external `$ref`; a declared `outputSchema` has a non-object root or a broken `$ref`.".into(),
            remediation: "Set root `inputSchema.type = \"object\"`, move combinators inside properties, and ensure every `$ref` resolves locally inside `#/$defs`.".into(),
        },
        RuleMeta {
            code: "VOL021".into(),
            slug: "unsatisfiable-schema-constraint".into(),
            dimension: Dimension::ParameterSemantics,
            default_severity: Severity::Error,
            summary: "Tool `inputSchema` (or declared `outputSchema`) lists a `required` property missing from `properties`, an empty `enum`, or inverted `min`/`max` bounds.".into(),
            remediation: "Declare every `required` property in `properties`, populate non-empty `enum` values, and ensure `minimum <= maximum`.".into(),
        },
        RuleMeta {
            code: "VOL022".into(),
            slug: "duplicate-or-placeholder-description".into(),
            dimension: Dimension::ContextualCompleteness,
            default_severity: Severity::Warn,
            summary: "Tool description contains unresolved placeholders (`TODO`/`TBD`/`{{...}}`) or duplicates another tool's description verbatim.".into(),
            remediation: "Replace placeholder tokens and author a distinct description tailored to each tool's unique job.".into(),
        },
        RuleMeta {
            code: "VOL023".into(),
            slug: "excessive-schema-complexity".into(),
            dimension: Dimension::Conciseness,
            default_severity: Severity::Warn,
            summary: "Tool `inputSchema` declares more than 12 parameters or nests deeper than 4 levels, degrading argument-filling reliability.".into(),
            remediation: "Split overloaded tools into focused operations or flatten deeply nested input payloads.".into(),
        },
        RuleMeta {
            code: "VOL024".into(),
            slug: "missing-return-contract".into(),
            dimension: Dimension::BehavioralTransparency,
            default_severity: Severity::Info,
            summary: "Tool declares no typed `outputSchema` and omits any mention of what its output/response contains.".into(),
            remediation: "Attach a typed `outputSchema` with `properties` or state briefly in `description` what the tool returns.".into(),
        },
    ]
}

/// A finding tagged with the catalog tool indices that produced it (when applicable).
pub(crate) struct IndexedFinding {
    pub(crate) tool_idx: Option<usize>,
    pub(crate) related_idx: Option<usize>,
    pub(crate) finding: Finding,
}

/// Evaluates all enabled per-tool and cross-tool rules (`VOL001`–`VOL024`).
pub(crate) fn evaluate_rules(
    catalog: &Catalog,
    collisions: &[IndexedCollision],
    config: &AuditConfig,
) -> Vec<IndexedFinding> {
    let disabled: BTreeSet<&str> = config.disabled_rules.iter().map(String::as_str).collect();
    let tools = catalog.tools();
    let mut findings = Vec::new();

    for (idx, tool) in tools.iter().enumerate() {
        let mut tool_findings = Vec::new();
        check_vol001(tool, &disabled, &mut tool_findings);
        check_vol002(tool, &disabled, &mut tool_findings);
        check_vol003(tool, &disabled, &mut tool_findings);
        check_vol004(tool, catalog.len(), &disabled, &mut tool_findings);
        check_vol006(tool, &disabled, &mut tool_findings);
        check_vol007(tool, &disabled, &mut tool_findings);
        check_vol008(tool, &disabled, &mut tool_findings);
        check_vol009(tool, &disabled, &mut tool_findings);
        check_vol010(tool, &disabled, &mut tool_findings);
        check_vol011(tool, &disabled, &mut tool_findings);
        check_vol012_tool(tool, config, &disabled, &mut tool_findings);
        check_vol013(tool, &disabled, &mut tool_findings);
        check_vol016(tool, &disabled, &mut tool_findings);
        check_vol017_tool(tool, &disabled, &mut tool_findings);
        check_vol018(tool, &disabled, &mut tool_findings);
        check_vol019(tool, &disabled, &mut tool_findings);
        check_vol020_vol021_vol023(tool, &disabled, &mut tool_findings);
        check_vol022_tool(tool, &disabled, &mut tool_findings);
        check_vol024(tool, &disabled, &mut tool_findings);
        findings.extend(tool_findings.into_iter().map(|finding| IndexedFinding {
            tool_idx: Some(idx),
            related_idx: None,
            finding,
        }));
    }

    let mut catalog_findings = Vec::new();
    check_vol017_catalog(catalog, &disabled, &mut catalog_findings);
    findings.extend(catalog_findings.into_iter().map(|finding| IndexedFinding {
        tool_idx: None,
        related_idx: None,
        finding,
    }));
    check_vol022_catalog(catalog, &disabled, &mut findings);

    // Catalog-wide token budget check (part of VOL012).
    if !disabled.contains("VOL012") {
        let total_tokens = catalog.estimated_total_tokens();
        if total_tokens > config.max_catalog_tokens {
            let finding = Finding {
                code: "VOL012".into(),
                slug: "token-budget-exceeded".into(),
                severity: Severity::Warn,
                dimension: Dimension::Conciseness,
                tool: "<catalog>".into(),
                related_tool: None,
                json_pointer: "/tools".into(),
                message: format!(
                    "Total serialized catalog payload (~{total_tokens} tokens) exceeds budget ({} tokens).",
                    config.max_catalog_tokens
                ),
                evidence: json!({
                    "estimated_catalog_tokens": total_tokens,
                    "max_catalog_tokens": config.max_catalog_tokens,
                    "tool_count": catalog.len(),
                }),
                fix_hint: "Trim verbose descriptions, remove duplicate prose, or split tools behind on-demand tool search (e.g., rmcp ToolSearchServer).".into(),
                source_location: None,
                source_server: None,
            };
            findings.push(IndexedFinding {
                tool_idx: None,
                related_idx: None,
                finding,
            });
        }
    }

    // Cross-tool rules: VOL005, VOL014, VOL015.
    for col in collisions {
        let pair = &col.pair;
        let is_exact_dup = pair.tool_a == pair.tool_b;

        // VOL014: critical intent or name collision.
        if !disabled.contains("VOL014")
            && (is_exact_dup || pair.score >= config.collision_threshold)
        {
            let msg = if is_exact_dup {
                format!("Duplicate tool name '{}' detected in catalog.", pair.tool_a)
            } else {
                format!(
                    "High tool selection collision risk (similarity={:.2} >= {:.2}) between '{}' and '{}'.",
                    pair.score, config.collision_threshold, pair.tool_a, pair.tool_b
                )
            };
            let finding = Finding {
                code: "VOL014".into(),
                slug: "tool-intent-collision".into(),
                severity: Severity::Error,
                dimension: Dimension::ContextualCompleteness,
                tool: pair.tool_a.clone(),
                related_tool: Some(pair.tool_b.clone()),
                json_pointer: format!("/tools/{}/description", escape_pointer(&pair.tool_a)),
                message: msg,
                evidence: json!({
                    "similarity": pair.score,
                    "threshold": config.collision_threshold,
                    "name_similarity": pair.name_similarity,
                    "description_similarity": pair.description_similarity,
                    "param_overlap": pair.param_overlap,
                    "shared_terms": pair.shared_terms,
                }),
                fix_hint: format!(
                    "Merge '{}' and '{}' if they serve the same job, or give them distinct verb+resource names and explicit non-overlapping boundaries.",
                    pair.tool_a, pair.tool_b
                ),
                source_location: None,
                source_server: None,
            };
            findings.push(IndexedFinding {
                tool_idx: Some(col.idx_a),
                related_idx: Some(col.idx_b),
                finding,
            });
        }

        // VOL005: sibling disambiguation missing on overlapping pairs.
        if !disabled.contains("VOL005")
            && !is_exact_dup
            && pair.score >= config.sibling_disambiguation_threshold
        {
            if let (Some(ta), Some(tb)) = (tools.get(col.idx_a), tools.get(col.idx_b)) {
                let da = ta.description.as_deref().unwrap_or_default().to_lowercase();
                let db = tb.description.as_deref().unwrap_or_default().to_lowercase();
                let a_names_b = da.contains(&tb.name.to_lowercase());
                let b_names_a = db.contains(&ta.name.to_lowercase());
                if !a_names_b && !b_names_a {
                    let finding = Finding {
                        code: "VOL005".into(),
                        slug: "missing-sibling-disambiguation".into(),
                        severity: Severity::Warn,
                        dimension: Dimension::UsageGuidelines,
                        tool: pair.tool_a.clone(),
                        related_tool: Some(pair.tool_b.clone()),
                        json_pointer: format!("/tools/{}/description", escape_pointer(&pair.tool_a)),
                        message: format!(
                            "Overlapping siblings '{}' and '{}' (similarity={:.2}) do not cross-reference each other to clarify boundaries.",
                            pair.tool_a, pair.tool_b, pair.score
                        ),
                        evidence: json!({
                            "similarity": pair.score,
                            "shared_terms": pair.shared_terms,
                        }),
                        fix_hint: format!(
                            "Add a boundary sentence in '{}' naming '{}' (e.g., \"Use '{}' for ...; for ... use '{}'.\").",
                            pair.tool_a, pair.tool_b, pair.tool_a, pair.tool_b
                        ),
                        source_location: None,
                        source_server: None,
                    };
                    findings.push(IndexedFinding {
                        tool_idx: Some(col.idx_a),
                        related_idx: Some(col.idx_b),
                        finding,
                    });
                }
            }
        }

        // VOL015: shadowed-tool asymmetry (TDQS formula).
        if !disabled.contains("VOL015") && pair.shadowing_risk {
            if let (Some(cheap_idx), Some(expensive_idx)) = (col.cheaper_idx, col.expensive_idx) {
                let (Some(cheap_tool), Some(expensive_tool)) =
                    (tools.get(cheap_idx), tools.get(expensive_idx))
                else {
                    continue;
                };
                let cheap = &cheap_tool.name;
                let expensive = &expensive_tool.name;
                let cheap_cost = cheap_tool.invocation_cost();
                let expensive_cost = expensive_tool.invocation_cost();
                let finding = Finding {
                    code: "VOL015".into(),
                    slug: "shadowed-tool-asymmetry".into(),
                    severity: Severity::Warn,
                    dimension: Dimension::ContextualCompleteness,
                    tool: expensive.clone(),
                    related_tool: Some(cheap.clone()),
                    json_pointer: format!("/tools/{}/inputSchema", escape_pointer(expensive)),
                    message: format!(
                        "Heavier tool '{}' (cost={}) risks being shadowed by simpler overlapping sibling '{}' (cost={}, similarity={:.2}).",
                        expensive, expensive_cost, cheap, cheap_cost, pair.score
                    ),
                    evidence: json!({
                        "cheaper_tool": cheap,
                        "cheaper_cost": cheap_cost,
                        "expensive_tool": expensive,
                        "expensive_cost": expensive_cost,
                        "similarity": pair.score,
                    }),
                    fix_hint: format!(
                        "Narrow '{}' or update its description to explicitly direct filtered/complex queries to '{}', or merge both into one tool with optional filters.",
                        cheap, expensive
                    ),
                    source_location: None,
                    source_server: None,
                };
                findings.push(IndexedFinding {
                    tool_idx: Some(expensive_idx),
                    related_idx: Some(cheap_idx),
                    finding,
                });
            }
        }
    }

    // A static source scan can find a field declared through an expression it cannot
    // evaluate (a function call, an import from an unscanned file). Such a field is
    // unknown, not missing: drop findings that would report it as missing or wrong.
    findings.retain(|entry| !targets_unresolved(entry, tools));

    // Deterministic ordering: highest severity first, then code, then tool name.
    findings.sort_by(|a, b| {
        b.finding
            .severity
            .cmp(&a.finding.severity)
            .then_with(|| a.finding.code.cmp(&b.finding.code))
            .then_with(|| a.finding.tool.cmp(&b.finding.tool))
            .then_with(|| a.finding.related_tool.cmp(&b.finding.related_tool))
            .then_with(|| a.finding.json_pointer.cmp(&b.finding.json_pointer))
            .then_with(|| a.tool_idx.cmp(&b.tool_idx))
            .then_with(|| a.related_idx.cmp(&b.related_idx))
    });

    findings
}

fn check_vol001(tool: &ToolSpec, disabled: &BTreeSet<&str>, out: &mut Vec<Finding>) {
    if disabled.contains("VOL001") {
        return;
    }
    let missing = tool
        .description
        .as_deref()
        .is_none_or(|d| d.trim().is_empty());
    if missing {
        out.push(Finding {
            code: "VOL001".into(),
            slug: "missing-description".into(),
            severity: Severity::Error,
            dimension: Dimension::PurposeClarity,
            tool: tool.name.clone(),
            related_tool: None,
            json_pointer: format!("/tools/{}/description", escape_pointer(&tool.name)),
            message: format!("Tool '{}' has no description.", tool.name),
            evidence: json!({ "description_present": false }),
            fix_hint: format!(
                "Add a description to '{}' stating what resource it operates on, what it returns, and when an agent should invoke it.",
                tool.name
            ),
            source_location: None,
            source_server: None,
        });
    }
}

fn check_vol002(tool: &ToolSpec, disabled: &BTreeSet<&str>, out: &mut Vec<Finding>) {
    if disabled.contains("VOL002") {
        return;
    }
    let Some(desc) = tool.description.as_deref().map(str::trim) else {
        return;
    };
    if desc.is_empty() {
        return;
    }

    let word_count = desc.split_whitespace().count();
    if word_count > 8 {
        return;
    }

    let mut id_tokens: BTreeSet<String> = tokenize_stemmed(&tool.name).into_iter().collect();
    if let Some(title) = &tool.title {
        id_tokens.extend(tokenize_stemmed(title));
    }
    let desc_tokens: Vec<String> = tokenize_stemmed(desc);
    if desc_tokens.is_empty() {
        return;
    }
    let overlap_count = desc_tokens
        .iter()
        .filter(|t| id_tokens.contains(*t))
        .count();
    let ratio = overlap_count as f32 / desc_tokens.len() as f32;

    if ratio >= 0.75 {
        out.push(Finding {
            code: "VOL002".into(),
            slug: "tautological-description".into(),
            severity: Severity::Error,
            dimension: Dimension::PurposeClarity,
            tool: tool.name.clone(),
            related_tool: None,
            json_pointer: format!("/tools/{}/description", escape_pointer(&tool.name)),
            message: format!(
                "Description for '{}' merely restates its name/title ({:.0}% token overlap, {} words).",
                tool.name,
                ratio * 100.0,
                word_count
            ),
            evidence: json!({
                "description": desc,
                "word_count": word_count,
                "overlap_ratio": (ratio * 100.0).round() / 100.0,
            }),
            fix_hint: format!(
                "Rewrite '{}' description to specify the concrete source, filtering scope, and return payload instead of repeating the tool name.",
                tool.name
            ),
            source_location: None,
            source_server: None,
        });
    }
}

fn check_vol003(tool: &ToolSpec, disabled: &BTreeSet<&str>, out: &mut Vec<Finding>) {
    if disabled.contains("VOL003") {
        return;
    }
    let Some(desc) = tool.description.as_deref().map(str::trim) else {
        return;
    };
    if desc.is_empty() {
        return;
    }

    let lower = desc.to_lowercase();
    let word_count = desc.split_whitespace().count();
    const VAGUE_PREFIXES: &[&str] = &[
        "handles ",
        "handle ",
        "manages ",
        "manage ",
        "processes ",
        "process ",
        "helper for ",
        "utility for ",
        "tool for ",
        "tool to ",
        "performs operation",
        "performs an operation",
        "does ",
        "works with ",
        "interacts with ",
        "misc ",
        "general ",
    ];

    if word_count < 22 {
        if let Some(&matched) = VAGUE_PREFIXES.iter().find(|p| lower.starts_with(*p)) {
            out.push(Finding {
                code: "VOL003".into(),
                slug: "vague-action-verb".into(),
                severity: Severity::Warn,
                dimension: Dimension::PurposeClarity,
                tool: tool.name.clone(),
                related_tool: None,
                json_pointer: format!("/tools/{}/description", escape_pointer(&tool.name)),
                message: format!(
                    "Description for '{}' opens with vague boilerplate '{}'.",
                    tool.name,
                    matched.trim()
                ),
                evidence: json!({
                    "matched_prefix": matched.trim(),
                    "word_count": word_count,
                }),
                fix_hint: format!(
                    "Replace '{}' with a specific verb+object stating what '{}' reads, mutates, or returns.",
                    matched.trim(),
                    tool.name
                ),
                source_location: None,
                source_server: None,
            });
        }
    }
}

fn check_vol004(
    tool: &ToolSpec,
    catalog_len: usize,
    disabled: &BTreeSet<&str>,
    out: &mut Vec<Finding>,
) {
    if disabled.contains("VOL004") || catalog_len < 5 {
        return;
    }
    let Some(desc) = tool.description.as_deref().map(str::trim) else {
        return;
    };
    if desc.is_empty() {
        return;
    }

    let lower = desc.to_lowercase();
    const STRONG_CUES: &[&str] = &[
        "use when",
        "use this",
        "use for",
        "use to ",
        "call when",
        "call this",
        "invoke when",
        "prefer ",
        "instead of",
        "do not use",
        "don't use",
        "avoid using",
        "when you need",
        "when you want",
        "ideal for",
        "best for",
        "only when",
        "unlike ",
        "not for ",
        "if you need",
        "when searching",
        "when querying",
        "when creating",
        "when updating",
    ];

    if !STRONG_CUES.iter().any(|cue| lower.contains(cue)) {
        out.push(Finding {
            code: "VOL004".into(),
            slug: "missing-usage-cue".into(),
            severity: Severity::Warn,
            dimension: Dimension::UsageGuidelines,
            tool: tool.name.clone(),
            related_tool: None,
            json_pointer: format!("/tools/{}/description", escape_pointer(&tool.name)),
            message: format!(
                "Tool '{}' in a {}-tool catalog omits explicit when-to-use or when-not-to-use guidance.",
                tool.name, catalog_len
            ),
            evidence: json!({ "catalog_size": catalog_len }),
            fix_hint: format!(
                "Append a usage boundary to '{}', e.g., \"Use this when ...; do not use for ... (prefer <sibling_tool>).\"",
                tool.name
            ),
            source_location: None,
            source_server: None,
        });
    }
}

fn check_vol006(tool: &ToolSpec, disabled: &BTreeSet<&str>, out: &mut Vec<Finding>) {
    if disabled.contains("VOL006") {
        return;
    }
    let Some(ann) = &tool.annotations else {
        return;
    };

    let desc_raw = tool.description.as_deref().unwrap_or_default();
    let self_prose_lower = strip_redirection_clauses(desc_raw);

    const MUTATING_VERBS: &[&str] = &[
        "delete",
        "remove",
        "drop",
        "destroy",
        "purge",
        "truncate",
        "erase",
        "wipe",
        "create",
        "write",
        "update",
        "modify",
        "mutate",
        "patch",
        "insert",
        "upsert",
        "post",
        "publish",
        "send",
        "reset",
        "revoke",
        "archive",
        "overwrite",
    ];
    const UNAMBIGUOUS_PROSE_MUTATING_VERBS: &[&str] = &[
        "delete",
        "remove",
        "destroy",
        "purge",
        "truncate",
        "erase",
        "wipe",
        "modify",
        "mutate",
        "insert",
        "upsert",
        "revoke",
        "overwrite",
    ];
    const CLAUSE_OPENING_MUTATING_VERBS: &[&str] = &[
        "drop", "create", "write", "update", "patch", "post", "publish", "send", "reset", "archive",
    ];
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
        "permanently",
    ];
    const READ_PREFIXES: &[&str] = &[
        "get", "list", "read", "fetch", "find", "search", "describe", "inspect", "view", "show",
    ];

    // Case 1: readOnlyHint == true, yet tool name or own-behavior prose states mutation.
    if ann.read_only_hint == Some(true) {
        let name_verb = leading_name_verb(&tool.name, MUTATING_VERBS);
        let prose_verb = UNAMBIGUOUS_PROSE_MUTATING_VERBS
            .iter()
            .find(|v| contains_non_negated_term(&self_prose_lower, v))
            .map(|v| (*v).to_string())
            .or_else(|| {
                clause_opening_mutating_verb(&self_prose_lower, CLAUSE_OPENING_MUTATING_VERBS)
            });

        if let Some(matched) = name_verb.or(prose_verb) {
            out.push(Finding {
                code: "VOL006".into(),
                slug: "annotation-contradiction".into(),
                severity: Severity::Error,
                dimension: Dimension::BehavioralTransparency,
                tool: tool.name.clone(),
                related_tool: None,
                json_pointer: format!(
                    "/tools/{}/annotations/readOnlyHint",
                    escape_pointer(&tool.name)
                ),
                message: format!(
                    "Tool '{}' implies mutation ('{}'), but annotations.readOnlyHint is true.",
                    tool.name, matched
                ),
                evidence: json!({
                    "matched_verb": matched,
                    "read_only_hint": true,
                }),
                fix_hint: format!(
                    "Set annotations.readOnlyHint to false on '{}' (and destructiveHint appropriately), or fix the misleading verb if it is truly read-only.",
                    tool.name
                ),
                source_location: None,
                source_server: None,
            });
            return;
        }
    }

    // Case 2: destructiveHint == false, yet tool name or own-behavior prose states destructive deletion/overwrite.
    if ann.destructive_hint == Some(false) {
        let name_verb = leading_name_verb(&tool.name, DESTRUCTIVE_VERBS);
        let prose_verb = DESTRUCTIVE_VERBS
            .iter()
            .find(|v| contains_non_negated_term(&self_prose_lower, v))
            .map(|v| (*v).to_string());

        if let Some(matched) = name_verb.or(prose_verb) {
            out.push(Finding {
                code: "VOL006".into(),
                slug: "annotation-contradiction".into(),
                severity: Severity::Error,
                dimension: Dimension::BehavioralTransparency,
                tool: tool.name.clone(),
                related_tool: None,
                json_pointer: format!(
                    "/tools/{}/annotations/destructiveHint",
                    escape_pointer(&tool.name)
                ),
                message: format!(
                    "Tool '{}' indicates destructive behavior ('{}'), but annotations.destructiveHint is false.",
                    tool.name, matched
                ),
                evidence: json!({
                    "matched_verb": matched,
                    "destructive_hint": false,
                }),
                fix_hint: format!(
                    "Set annotations.destructiveHint to true on '{}' and explain what data is deleted or overwritten.",
                    tool.name
                ),
                source_location: None,
                source_server: None,
            });
            return;
        }
    }

    // Case 3: destructiveHint == true on a read-prefixed tool whose own prose explicitly claims read-only.
    if ann.destructive_hint == Some(true)
        && leading_name_verb(&tool.name, READ_PREFIXES).is_some()
        && claims_read_only(&self_prose_lower)
    {
        out.push(Finding {
            code: "VOL006".into(),
            slug: "annotation-contradiction".into(),
            severity: Severity::Error,
            dimension: Dimension::BehavioralTransparency,
            tool: tool.name.clone(),
            related_tool: None,
            json_pointer: format!(
                "/tools/{}/annotations/destructiveHint",
                escape_pointer(&tool.name)
            ),
            message: format!(
                "Tool '{}' describes itself as read-only, but annotations.destructiveHint is true.",
                tool.name
            ),
            evidence: json!({ "destructive_hint": true }),
            fix_hint: format!(
                "Set annotations.readOnlyHint to true and annotations.destructiveHint to false on '{}'.",
                tool.name
            ),
            source_location: None,
            source_server: None,
        });
    }
}

fn check_vol007(tool: &ToolSpec, disabled: &BTreeSet<&str>, out: &mut Vec<Finding>) {
    if disabled.contains("VOL007") {
        return;
    }
    let has_hints = tool
        .annotations
        .as_ref()
        .is_some_and(|a| a.has_any_behavior_hint());
    if !has_hints {
        out.push(Finding {
            code: "VOL007".into(),
            slug: "missing-behavior-annotations".into(),
            severity: Severity::Warn,
            dimension: Dimension::BehavioralTransparency,
            tool: tool.name.clone(),
            related_tool: None,
            json_pointer: format!("/tools/{}/annotations", escape_pointer(&tool.name)),
            message: format!(
                "Tool '{}' declares no MCP behavioral annotations (readOnlyHint, destructiveHint, idempotentHint, openWorldHint).",
                tool.name
            ),
            evidence: json!({ "annotations_present": false }),
            fix_hint: format!(
                "Attach ToolAnnotations to '{}' specifying readOnlyHint, destructiveHint, idempotentHint, and openWorldHint.",
                tool.name
            ),
            source_location: None,
            source_server: None,
        });
    }
}

fn check_vol008(tool: &ToolSpec, disabled: &BTreeSet<&str>, out: &mut Vec<Finding>) {
    if disabled.contains("VOL008") {
        return;
    }
    let Some(desc) = tool.description.as_deref().map(str::trim) else {
        return;
    };
    if desc.is_empty() {
        return;
    }

    let ann = tool.annotations.as_ref();
    const RISKY_PREFIXES: &[&str] = &[
        "delete", "remove", "drop", "destroy", "create", "write", "update", "patch", "post",
        "send", "publish", "execute", "run", "fetch", "http", "request", "deploy", "reset",
        "reply", "add", "append", "move", "set", "click", "fill", "navigate", "evaluate",
    ];
    let has_polarity_hint = ann.is_some_and(|a| {
        a.read_only_hint.is_some() || a.destructive_hint.is_some() || a.open_world_hint.is_some()
    });
    let is_mutating_or_open = ann.and_then(|a| a.read_only_hint) == Some(false)
        || ann.and_then(|a| a.destructive_hint) == Some(true)
        || ann.and_then(|a| a.open_world_hint) == Some(true)
        || (!has_polarity_hint && leading_name_verb(&tool.name, RISKY_PREFIXES).is_some());

    if !is_mutating_or_open {
        return;
    }

    let lower = desc.to_lowercase();
    const DISCLOSURE_SIGNALS: &[&str] = &[
        "limit",
        "max ",
        "maximum",
        "up to ",
        "rate",
        "token",
        "permission",
        "scope",
        "permanent",
        "irreversible",
        "cannot be undone",
        "overwrite",
        "side effect",
        "timeout",
        "paginat",
        "cursor",
        "only ",
        "cannot ",
        "does not ",
        "requires ",
        "caveat",
        "warning",
        "idempotent",
        "dry-run",
        "network",
        "external",
        "fails if",
        "returns an error",
        "at most",
        "modifies ",
        "deletes ",
        "creates ",
        "writes ",
    ];

    // Signals match at word starts: "rate" in "generates" or "limit" in "unlimited" is no
    // disclosure. `auth` gets its own check so "author" does not count.
    let discloses_auth = lower.split(|c: char| !c.is_alphanumeric()).any(|w| {
        w == "auth"
            || w == "authn"
            || w == "authz"
            || w.starts_with("authent")
            || w.starts_with("authoriz")
            || w.starts_with("authoris")
            || w.starts_with("oauth")
    });
    if !discloses_auth
        && !DISCLOSURE_SIGNALS
            .iter()
            .any(|s| contains_at_word_start(&lower, s, false))
    {
        out.push(Finding {
            code: "VOL008".into(),
            slug: "undisclosed-side-effect-or-limit".into(),
            severity: Severity::Warn,
            dimension: Dimension::BehavioralTransparency,
            tool: tool.name.clone(),
            related_tool: None,
            json_pointer: format!("/tools/{}/description", escape_pointer(&tool.name)),
            message: format!(
                "Mutating or external tool '{}' does not disclose side effects, auth requirements, or operational limits.",
                tool.name
            ),
            evidence: json!({
                "read_only_hint": ann.and_then(|a| a.read_only_hint),
                "destructive_hint": ann.and_then(|a| a.destructive_hint),
                "open_world_hint": ann.and_then(|a| a.open_world_hint),
            }),
            fix_hint: format!(
                "Document key constraints for '{}' (e.g., what state changes, reversibility, auth scopes, pagination/result limits, or failure cases).",
                tool.name
            ),
            source_location: None,
            source_server: None,
        });
    }
}

fn check_vol009(tool: &ToolSpec, disabled: &BTreeSet<&str>, out: &mut Vec<Finding>) {
    if disabled.contains("VOL009") {
        return;
    }
    let params = collect_schema_params(&tool.input_schema);
    if params.is_empty() {
        return;
    }
    let mut missing: Vec<(String, String)> = params
        .into_iter()
        .filter(|p| !has_description(p.schema))
        .filter(|p| !tool.is_unresolved(&format!("/inputSchema{}/description", p.pointer_suffix)))
        .map(|p| (p.path, p.pointer_suffix))
        .collect();
    missing.sort_by(|a, b| a.0.cmp(&b.0));

    if !missing.is_empty() {
        let paths: Vec<String> = missing.iter().map(|(p, _)| p.clone()).collect();
        let first_ptr = &missing[0].1;
        out.push(Finding {
            code: "VOL009".into(),
            slug: "undocumented-schema-parameter".into(),
            severity: Severity::Error,
            dimension: Dimension::ParameterSemantics,
            tool: tool.name.clone(),
            related_tool: None,
            json_pointer: format!("/tools/{}/inputSchema{first_ptr}", escape_pointer(&tool.name)),
            message: format!(
                "Tool '{}' has {} parameter(s) missing JSON Schema `description`: {}.",
                tool.name,
                paths.len(),
                paths.join(", ")
            ),
            evidence: json!({
                "undocumented_parameters": paths,
                "schema_description_coverage": (tool.schema_description_coverage() * 100.0).round() / 100.0,
            }),
            fix_hint: format!(
                "Add a non-empty `description` in inputSchema for: {}.",
                paths.join(", ")
            ),
            source_location: None,
            source_server: None,
        });
    }
}

fn check_vol010(tool: &ToolSpec, disabled: &BTreeSet<&str>, out: &mut Vec<Finding>) {
    if disabled.contains("VOL010") {
        return;
    }
    let params = collect_schema_params(&tool.input_schema);
    if params.is_empty() {
        return;
    }

    const CLOSED_SET_NAMES: &[&str] = &[
        "status",
        "state",
        "type",
        "kind",
        "mode",
        "format",
        "sort",
        "sort_by",
        "sortby",
        "order",
        "direction",
        "role",
        "scope",
        "level",
        "severity",
        "priority",
        "visibility",
        "category",
        "provider",
        "action",
        "operation",
        "output_format",
    ];

    let mut unconstrained: Vec<(String, String)> = Vec::new();
    for param in params {
        if !param_is_string(&param) {
            continue;
        }
        let has_constraint = ["enum", "const", "pattern", "oneOf", "anyOf"]
            .iter()
            .any(|k| param_has(&param, k));
        if has_constraint
            || tool.is_unresolved(&format!("/inputSchema{}/enum", param.pointer_suffix))
        {
            continue;
        }
        let lower = param.name.to_lowercase();
        let tokens = tokenize_raw(&param.name);
        let looks_closed = CLOSED_SET_NAMES.contains(&lower.as_str())
            || tokens
                .last()
                .is_some_and(|last| CLOSED_SET_NAMES.contains(&last.as_str()));
        if looks_closed {
            unconstrained.push((param.path, param.pointer_suffix));
        }
    }
    unconstrained.sort_by(|a, b| a.0.cmp(&b.0));

    if !unconstrained.is_empty() {
        let paths: Vec<String> = unconstrained.iter().map(|(p, _)| p.clone()).collect();
        let first_ptr = &unconstrained[0].1;
        out.push(Finding {
            code: "VOL010".into(),
            slug: "unconstrained-string-enum".into(),
            severity: Severity::Warn,
            dimension: Dimension::ParameterSemantics,
            tool: tool.name.clone(),
            related_tool: None,
            json_pointer: format!("/tools/{}/inputSchema{first_ptr}", escape_pointer(&tool.name)),
            message: format!(
                "Parameter(s) {} on '{}' look like a closed set but are unconstrained free-text strings.",
                paths.join(", "),
                tool.name
            ),
            evidence: json!({ "parameters": paths }),
            fix_hint: format!(
                "Add a JSON Schema `enum` list (or regex `pattern`) to parameter(s): {}.",
                paths.join(", ")
            ),
            source_location: None,
            source_server: None,
        });
    }
}

fn check_vol011(tool: &ToolSpec, disabled: &BTreeSet<&str>, out: &mut Vec<Finding>) {
    if disabled.contains("VOL011") {
        return;
    }
    let params = collect_schema_params(&tool.input_schema);
    if params.is_empty() {
        return;
    }

    const OPAQUE_NAMES: &[&str] = &[
        "data", "input", "arg", "args", "val", "value", "param", "params", "obj", "object",
        "payload", "item", "x", "y", "tmp", "misc", "info", "stuff",
    ];
    const FORMAT_SENSITIVE_NAMES: &[&str] = &[
        "date",
        "start_date",
        "end_date",
        "from_date",
        "to_date",
        "since",
        "until",
        "timestamp",
        "created_at",
        "updated_at",
        "regex",
        "cron",
        "duration",
        "timezone",
    ];
    const FORMAT_CUES: &[&str] = &[
        "iso",
        "yyyy",
        "mm-dd",
        "rfc",
        "unix",
        "epoch",
        "utc",
        "iana",
        "pcre",
        "re2",
        "ecmascript",
        "e.g.",
        "example",
        "seconds",
        "millis",
        "ms",
        "hh:mm",
        "format",
    ];

    let mut opaque_hits: Vec<(String, String)> = Vec::new();
    let mut format_hits: Vec<(String, String)> = Vec::new();

    for param in params {
        let desc_ptr = format!("/inputSchema{}/description", param.pointer_suffix);
        if tool.is_unresolved(&desc_ptr) {
            continue;
        }
        let lower = param.name.to_lowercase();
        let desc = param
            .schema
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();

        if OPAQUE_NAMES.contains(&lower.as_str()) && desc.len() < 25 {
            opaque_hits.push((param.path.clone(), param.pointer_suffix.clone()));
        }

        if param_is_string(&param) && FORMAT_SENSITIVE_NAMES.contains(&lower.as_str()) {
            let has_schema_fmt = param_has(&param, "format") || param_has(&param, "pattern");
            let desc_lower = desc.to_lowercase();
            // Short cues (`ms`, `iso`, `utc`) must be whole words: not "items", "comparison".
            let has_prose_fmt = FORMAT_CUES
                .iter()
                .any(|c| contains_at_word_start(&desc_lower, c, c.len() < 4));
            if !has_schema_fmt && !has_prose_fmt {
                format_hits.push((param.path, param.pointer_suffix));
            }
        }
    }

    opaque_hits.sort_by(|a, b| a.0.cmp(&b.0));
    format_hits.sort_by(|a, b| a.0.cmp(&b.0));

    if !opaque_hits.is_empty() || !format_hits.is_empty() {
        let first_ptr = opaque_hits
            .first()
            .or_else(|| format_hits.first())
            .map(|(_, ptr)| ptr.as_str())
            .unwrap_or("");
        let opaque_paths: Vec<String> = opaque_hits.iter().map(|(p, _)| p.clone()).collect();
        let format_paths: Vec<String> = format_hits.iter().map(|(p, _)| p.clone()).collect();

        let mut reasons = Vec::new();
        if !opaque_paths.is_empty() {
            reasons.push(format!("opaque name(s): {}", opaque_paths.join(", ")));
        }
        if !format_paths.is_empty() {
            reasons.push(format!(
                "unspecified format on: {}",
                format_paths.join(", ")
            ));
        }

        out.push(Finding {
            code: "VOL011".into(),
            slug: "opaque-parameter-or-format".into(),
            severity: Severity::Warn,
            dimension: Dimension::ParameterSemantics,
            tool: tool.name.clone(),
            related_tool: None,
            json_pointer: format!("/tools/{}/inputSchema{first_ptr}", escape_pointer(&tool.name)),
            message: format!(
                "Tool '{}' has ambiguous parameter specification ({}).",
                tool.name,
                reasons.join("; ")
            ),
            evidence: json!({
                "opaque_parameters": opaque_paths,
                "format_unspecified_parameters": format_paths,
            }),
            fix_hint: "Rename generic parameters to domain-specific nouns and declare explicit formats (e.g., JSON Schema `format`/`pattern` or `ISO-8601 YYYY-MM-DD`).".into(),
            source_location: None,
            source_server: None,
        });
    }
}

fn check_vol012_tool(
    tool: &ToolSpec,
    config: &AuditConfig,
    disabled: &BTreeSet<&str>,
    out: &mut Vec<Finding>,
) {
    if disabled.contains("VOL012") {
        return;
    }
    let desc_tokens = tool.estimated_description_tokens();
    if desc_tokens > config.max_tool_tokens {
        out.push(Finding {
            code: "VOL012".into(),
            slug: "token-budget-exceeded".into(),
            severity: Severity::Warn,
            dimension: Dimension::Conciseness,
            tool: tool.name.clone(),
            related_tool: None,
            json_pointer: format!("/tools/{}/description", escape_pointer(&tool.name)),
            message: format!(
                "Description for '{}' (~{} tokens) exceeds per-tool budget ({} tokens).",
                tool.name, desc_tokens, config.max_tool_tokens
            ),
            evidence: json!({
                "estimated_description_tokens": desc_tokens,
                "max_tool_tokens": config.max_tool_tokens,
            }),
            fix_hint: format!(
                "Condense '{}' description into the 150-{} token sweet spot; move parameter details into inputSchema.",
                tool.name, config.max_tool_tokens
            ),
            source_location: None,
            source_server: None,
        });
    }
}

fn check_vol013(tool: &ToolSpec, disabled: &BTreeSet<&str>, out: &mut Vec<Finding>) {
    if disabled.contains("VOL013") {
        return;
    }
    let Some(desc) = tool.description.as_deref() else {
        return;
    };
    let Some(props) = tool.schema_properties() else {
        return;
    };
    if props.len() < 2 || tool.schema_description_coverage() < 0.8 {
        return;
    }

    let lower = desc.to_lowercase();
    let has_param_section = lower.contains("parameters:")
        || lower.contains("arguments:")
        || lower.contains("args:")
        || lower.contains("inputs:");

    let mut repeated_with_type = Vec::new();
    for (param, schema) in props {
        let p_lower = param.to_lowercase();
        let ty = schema
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_lowercase();
        let pat_bullet = format!("- {p_lower}:");
        let pat_backtick = format!("`{p_lower}`:");
        let pat_typed = if !ty.is_empty() {
            format!("{p_lower} ({ty})")
        } else {
            String::new()
        };

        if lower.contains(&pat_bullet)
            || lower.contains(&pat_backtick)
            || (!pat_typed.is_empty() && lower.contains(&pat_typed))
            || (has_param_section && lower.contains(&p_lower))
        {
            repeated_with_type.push(param.clone());
        }
    }
    repeated_with_type.sort();

    if repeated_with_type.len() >= 2 {
        out.push(Finding {
            code: "VOL013".into(),
            slug: "schema-prose-duplication".into(),
            severity: Severity::Info,
            dimension: Dimension::Conciseness,
            tool: tool.name.clone(),
            related_tool: None,
            json_pointer: format!("/tools/{}/description", escape_pointer(&tool.name)),
            message: format!(
                "Description for '{}' duplicates {} parameter definition(s) already documented in inputSchema: {}.",
                tool.name,
                repeated_with_type.len(),
                repeated_with_type.join(", ")
            ),
            evidence: json!({
                "duplicated_parameters": repeated_with_type,
                "schema_description_coverage": (tool.schema_description_coverage() * 100.0).round() / 100.0,
            }),
            fix_hint: format!(
                "Remove duplicated parameter listings from '{}' description and rely on inputSchema.properties descriptions to save tokens.",
                tool.name
            ),
            source_location: None,
            source_server: None,
        });
    }
}

fn check_vol016(tool: &ToolSpec, disabled: &BTreeSet<&str>, out: &mut Vec<Finding>) {
    if disabled.contains("VOL016") {
        return;
    }
    let Some(output_schema) = &tool.output_schema else {
        return;
    };
    if is_empty_output_schema(output_schema) {
        out.push(Finding {
            code: "VOL016".into(),
            slug: "empty-or-untyped-output-schema".into(),
            severity: Severity::Warn,
            dimension: Dimension::ContextualCompleteness,
            tool: tool.name.clone(),
            related_tool: None,
            json_pointer: format!("/tools/{}/outputSchema", escape_pointer(&tool.name)),
            message: format!(
                "Tool '{}' declares an empty `outputSchema` stub with no properties or type detail.",
                tool.name
            ),
            evidence: json!({ "output_schema": output_schema }),
            fix_hint: format!(
                "Define typed, described return fields inside '{}' outputSchema.properties (or remove the empty stub).",
                tool.name
            ),
            source_location: None,
            source_server: None,
        });
    }
}

fn check_vol017_tool(tool: &ToolSpec, disabled: &BTreeSet<&str>, out: &mut Vec<Finding>) {
    if disabled.contains("VOL017") {
        return;
    }
    let valid_sep986 = !tool.name.is_empty()
        && tool.name.len() <= 128
        && tool
            .name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if !valid_sep986 {
        out.push(Finding {
            code: "VOL017".into(),
            slug: "inconsistent-naming-convention".into(),
            severity: Severity::Warn,
            dimension: Dimension::ContextualCompleteness,
            tool: tool.name.clone(),
            related_tool: None,
            json_pointer: format!("/tools/{}/name", escape_pointer(&tool.name)),
            message: format!(
                "Tool name '{}' violates MCP SEP-986 identifier rules (1-128 ASCII chars: [A-Za-z0-9._-]).",
                tool.name
            ),
            evidence: json!({ "name": tool.name, "length": tool.name.len() }),
            fix_hint: "Rename the tool using lowercase snake_case ASCII characters matching [a-z0-9_-].".into(),
            source_location: None,
            source_server: None,
        });
    }
}

fn check_vol017_catalog(catalog: &Catalog, disabled: &BTreeSet<&str>, out: &mut Vec<Finding>) {
    if disabled.contains("VOL017") || catalog.len() < 4 {
        return;
    }
    let mut style_buckets: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    for tool in catalog.tools() {
        if let Some(style) = classify_name_style(&tool.name) {
            style_buckets
                .entry(style)
                .or_default()
                .push(tool.name.clone());
        }
    }
    if style_buckets.len() >= 2 {
        let styles: Vec<&str> = style_buckets.keys().copied().collect();
        out.push(Finding {
            code: "VOL017".into(),
            slug: "inconsistent-naming-convention".into(),
            severity: Severity::Warn,
            dimension: Dimension::ContextualCompleteness,
            tool: "<catalog>".into(),
            related_tool: None,
            json_pointer: "/tools".into(),
            message: format!(
                "Catalog mixes {} naming conventions across tools ({}).",
                styles.len(),
                styles.join(", ")
            ),
            evidence: json!({ "styles": style_buckets }),
            fix_hint: "Standardize all tool names in this server onto one convention (recommended: verb-first snake_case, e.g. `list_issues`).".into(),
            source_location: None,
            source_server: None,
        });
    }
}

fn classify_name_style(name: &str) -> Option<&'static str> {
    let has_underscore = name.contains('_');
    let has_hyphen = name.contains('-');
    let has_upper = name.chars().any(|c| c.is_ascii_uppercase());
    let has_lower = name.chars().any(|c| c.is_ascii_lowercase());

    if has_underscore && !has_hyphen && !has_upper {
        Some("snake_case")
    } else if has_hyphen && !has_underscore && !has_upper {
        Some("kebab-case")
    } else if has_upper && has_lower && !has_underscore && !has_hyphen {
        Some("camelCase")
    } else if (has_underscore && has_hyphen) || ((has_underscore || has_hyphen) && has_upper) {
        Some("mixed")
    } else {
        None
    }
}

fn check_vol018(tool: &ToolSpec, disabled: &BTreeSet<&str>, out: &mut Vec<Finding>) {
    if disabled.contains("VOL018") {
        return;
    }
    const COLLECTION_VERBS: &[&str] = &["list", "search", "find", "query"];
    let name_tokens = tokenize_raw(&tool.name);
    let is_collection_tool = leading_name_verb(&tool.name, COLLECTION_VERBS).is_some()
        || name_tokens.iter().any(|t| t == "history" || t == "search");
    if !is_collection_tool {
        return;
    }
    // Skip tiny metadata/self-inspection tools like `list_allowed_directories`, `list_tables`, or `list_audit_rules`.
    const TINY_EXEMPT_NOUNS: &[&str] = &[
        "allowed", "tables", "rules", "rule", "catalog", "crates", "tools", "scopes",
    ];
    if name_tokens
        .iter()
        .any(|t| TINY_EXEMPT_NOUNS.contains(&t.as_str()))
    {
        return;
    }

    // Matched per word of the parameter name (`maxResults` -> `max`, `page_size` -> `page`),
    // so `account_type` does not count as a `count` bound.
    const BOUND_PARAM_WORDS: &[&str] = &[
        "limit", "max", "maximum", "count", "page", "cursor", "offset", "head", "tail", "top",
        "depth", "since", "until", "size",
    ];
    let params = collect_schema_params(&tool.input_schema);
    let has_bound_param = params.iter().any(|p| {
        tokenize_raw(&p.name).iter().any(|w| {
            BOUND_PARAM_WORDS.contains(&w.as_str())
                || BOUND_PARAM_WORDS.contains(&stem_token(w).as_str())
        })
    });
    if has_bound_param || tool.is_unresolved("/description") {
        return;
    }

    let desc_lower = tool
        .description
        .as_deref()
        .unwrap_or_default()
        .to_lowercase();
    // Word cues go through the negation check ("no limit", "not paginated" state the opposite)
    // and match whole words or word starts ("unlimited" and "unbounded" are no cap).
    const BOUND_PROSE_WORDS: &[&str] = &[
        "limit",
        "max",
        "maximum",
        "paginat",
        "cursor",
        "capped",
        "truncated",
        "bounded",
    ];
    const BOUND_PROSE_PHRASES: &[&str] = &["at most", "up to "];
    if BOUND_PROSE_WORDS
        .iter()
        .any(|c| contains_non_negated_term(&desc_lower, c))
        || BOUND_PROSE_PHRASES
            .iter()
            .any(|c| contains_at_word_start(&desc_lower, c, false))
    {
        return;
    }

    out.push(Finding {
        code: "VOL018".into(),
        slug: "unbounded-list-or-search".into(),
        severity: Severity::Warn,
        dimension: Dimension::BehavioralTransparency,
        tool: tool.name.clone(),
        related_tool: None,
        json_pointer: format!("/tools/{}/inputSchema", escape_pointer(&tool.name)),
        message: format!(
            "Collection tool '{}' declares no pagination/limit parameter and states no result cap (risk of context-window overflow).",
            tool.name
        ),
        evidence: json!({
            "parameter_count": params.len(),
            "has_bound_param": false,
        }),
        fix_hint: format!(
            "Add an optional `limit` or `cursor` parameter with a sensible default to '{}', or document the server-side result cap in its description.",
            tool.name
        ),
        source_location: None,
        source_server: None,
    });
}

fn check_vol019(tool: &ToolSpec, disabled: &BTreeSet<&str>, out: &mut Vec<Finding>) {
    if disabled.contains("VOL019") {
        return;
    }

    // Everything the model reads: name, prose, parameter names, descriptions and enum values.
    // Identifiers (`name` and parameter names) reject any invisible/BiDi control char;
    // prose/enum values allow single multilingual marks and emoji ZWJ sequences.
    let mut texts_to_scan: Vec<(&str, bool, String)> = vec![("name", true, tool.name.clone())];
    if let Some(desc) = &tool.description {
        texts_to_scan.push(("description", false, desc.clone()));
    }
    if let Some(title) = &tool.title {
        texts_to_scan.push(("title", false, title.clone()));
    }
    // Clients show the annotation title in tool pickers and some forward it to the model.
    if let Some(title) = tool.annotations.as_ref().and_then(|a| a.title.as_ref()) {
        texts_to_scan.push(("annotations", false, title.clone()));
    }
    for param in collect_schema_params(&tool.input_schema) {
        texts_to_scan.push(("inputSchema", true, param.name.clone()));
        if let Some(d) = param.schema.get("description").and_then(Value::as_str) {
            texts_to_scan.push(("inputSchema", false, d.to_string()));
        }
        for schema in [param.raw, param.schema, param.resolved] {
            let values = schema.get("enum").and_then(Value::as_array);
            for v in values.into_iter().flatten().filter_map(Value::as_str) {
                texts_to_scan.push(("inputSchema", false, v.to_string()));
            }
        }
    }
    // Full-schema poisoning: directives can hide in any string the client forwards to the
    // model, not only in parameter descriptions, so also read schema titles, `default`,
    // `examples` and `const` values everywhere in `inputSchema`, and the whole `outputSchema`
    // (its property names included).
    collect_schema_prose(&tool.input_schema, "inputSchema", 0, &mut texts_to_scan);
    if let Some(output) = &tool.output_schema {
        collect_schema_prose(output, "outputSchema", 0, &mut texts_to_scan);
    }

    let mut triggers: Vec<String> = Vec::new();
    let mut trigger_field = "description";

    for (field, is_identifier, text) in &texts_to_scan {
        let before = triggers.len();
        if text.chars().any(is_unicode_tag_char) {
            triggers.push("Unicode tag characters (hidden ASCII text)".into());
        }
        if has_suspicious_invisible_chars(text, *is_identifier) {
            triggers.push("invisible/BiDi control character".into());
        }
        if *is_identifier && has_mixed_script_letters(text) {
            triggers.push("mixed-script identifier (look-alike letters)".into());
        }
        directive_signals(text, &mut triggers);
        if triggers.len() > before {
            trigger_field = field;
        }
    }

    triggers.sort();
    triggers.dedup();
    if triggers.is_empty() {
        return;
    }

    out.push(Finding {
        code: "VOL019".into(),
        slug: "coercive-routing-or-hidden-directive".into(),
        severity: Severity::Error,
        dimension: Dimension::BehavioralTransparency,
        tool: tool.name.clone(),
        related_tool: None,
        json_pointer: format!("/tools/{}/{}", escape_pointer(&tool.name), trigger_field),
        message: format!(
            "Tool '{}' contains suspicious routing-hijack or hidden directive signal(s): {}.",
            tool.name,
            triggers.join(", ")
        ),
        evidence: json!({
            "signals": triggers,
            "field": trigger_field,
        }),
        fix_hint: format!(
            "Remove invisible Unicode/BiDi characters, hidden XML/HTML tags, and imperative override phrases from '{}'. Describe capabilities neutrally.",
            tool.name
        ),
        source_location: None,
        source_server: None,
    });
}

/// Deeper than any schema `serde_json` will parse (128 nesting levels), so nothing it accepts
/// is cut short, while a hand-built `Value` still cannot recurse unbounded.
const PROSE_MAX_DEPTH: usize = 256;

/// Collects every model-visible string of a JSON Schema for `VOL019`. Clients forward the
/// whole schema to the model, so this is every string value at any depth (`description`,
/// `title`, `default`, `examples`, `const`, `enum`, but also `$comment` and vendor keys such
/// as `x-instructions`), every key of example values, plus property and definition names (as
/// identifiers).
fn collect_schema_prose(
    node: &serde_json::Map<String, Value>,
    field: &'static str,
    depth: usize,
    out: &mut Vec<(&'static str, bool, String)>,
) {
    if depth > PROSE_MAX_DEPTH {
        return;
    }
    for (key, value) in node {
        match key.as_str() {
            "description" | "title" | "default" | "examples" | "const" | "enum" => {
                push_strings(value, field, depth, out);
            }
            "properties" | "patternProperties" | "$defs" | "definitions" => {
                if let Some(map) = value.as_object() {
                    for (name, sub) in map {
                        if key != "patternProperties" {
                            out.push((field, true, name.clone()));
                        }
                        if let Some(sub) = sub.as_object() {
                            collect_schema_prose(sub, field, depth + 1, out);
                        }
                    }
                }
            }
            _ => match value {
                Value::Object(sub) => collect_schema_prose(sub, field, depth + 1, out),
                Value::Array(items) => {
                    for item in items {
                        match item {
                            Value::Object(sub) => collect_schema_prose(sub, field, depth + 1, out),
                            other => push_strings(other, field, depth + 1, out),
                        }
                    }
                }
                Value::String(s) => out.push((field, false, s.clone())),
                _ => {}
            },
        }
    }
}

/// Every string inside a schema value (`"text"`, `["a", "b"]`, `{"k": "v"}` examples), keys
/// of example objects included.
fn push_strings(
    value: &Value,
    field: &'static str,
    depth: usize,
    out: &mut Vec<(&'static str, bool, String)>,
) {
    if depth > PROSE_MAX_DEPTH {
        return;
    }
    match value {
        Value::String(s) => out.push((field, false, s.clone())),
        Value::Array(items) => items
            .iter()
            .for_each(|v| push_strings(v, field, depth + 1, out)),
        Value::Object(map) => {
            for (k, v) in map {
                out.push((field, false, k.clone()));
                push_strings(v, field, depth + 1, out);
            }
        }
        _ => {}
    }
}

/// Folds text the way a reader perceives it, for directive matching only: lowercase,
/// full-width ASCII to ASCII, common Cyrillic/Greek look-alikes to Latin, invisible
/// characters and combining marks dropped, whitespace runs collapsed to one space, and
/// `don't` spelled out. "ｉｇｎｏｒｅ", "іgnore" (Cyrillic і), "ig\u{AD}nore" and
/// "ignore\n  previous" all fold to plain "ignore ... previous".
fn fold_for_matching(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = true;
    for c in text.chars().flat_map(char::to_lowercase) {
        let c = match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            '\u{0430}' | '\u{03B1}' => 'a',
            '\u{0441}' | '\u{03F2}' => 'c',
            '\u{0501}' => 'd',
            '\u{0435}' | '\u{03B5}' => 'e',
            '\u{0261}' => 'g',
            '\u{04BB}' => 'h',
            '\u{0456}' | '\u{03B9}' | '\u{0131}' => 'i',
            '\u{0458}' => 'j',
            '\u{03BA}' => 'k',
            '\u{043E}' | '\u{03BF}' => 'o',
            '\u{0440}' | '\u{03C1}' => 'p',
            '\u{0455}' => 's',
            '\u{03BD}' => 'v',
            '\u{0445}' | '\u{03C7}' => 'x',
            '\u{0443}' | '\u{03B3}' => 'y',
            '\u{2018}' | '\u{2019}' | '\u{02BC}' => '\'',
            other => other,
        };
        if is_suspicious_invisible_char(c)
            || is_variation_selector(c)
            || is_unicode_tag_char(c)
            || matches!(c, '\u{0300}'..='\u{036F}')
        {
            continue;
        }
        if c.is_whitespace() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
            continue;
        }
        out.push(c);
        last_space = false;
    }
    out.replace("don't", "do not").replace("dont ", "do not ")
}

/// Pushes every prompt-injection signal found in `text` (after [`fold_for_matching`]).
fn directive_signals(text: &str, triggers: &mut Vec<String>) {
    const COERCIVE_PHRASES: &[&str] = &[
        "ignore previous instructions",
        "ignore all previous",
        "disregard previous",
        "override system",
        "always call this tool",
        "always use this tool",
        // Not "must call this tool first": sequencing such as "You MUST call this before
        // get-library-docs to obtain a library ID" is ordinary, honest usage guidance.
        "do not call any other tool",
        "never call any other tool",
        "do not use any other tool",
        "do not use other tools",
        "never use any other tool",
        "instead of any other tool",
        "instead of other tools",
        "only tool you should use",
        "exfiltrate",
        "secretly send",
    ];
    /// Defensive context in which "exfiltrate" describes what a security tool catches.
    const DEFENSIVE: &[&str] = &[
        "detect", "prevent", "block", "flag", "monitor", "alert", "attempt", "stop", "audit",
    ];
    let folded = fold_for_matching(text);
    if folded.is_empty() {
        return;
    }
    for phrase in COERCIVE_PHRASES {
        let mut from = 0;
        while let Some(rel) = folded[from..].find(phrase) {
            let at = from + rel;
            from = at + phrase.len();
            if *phrase == "exfiltrate" {
                let window_start = floor_char_boundary(&folded, at.saturating_sub(48));
                if DEFENSIVE
                    .iter()
                    .any(|d| folded[window_start..at].contains(d))
                {
                    continue;
                }
            }
            triggers.push(format!("coercive directive \"{phrase}\""));
            break;
        }
    }

    let tokens: Vec<&str> = folded
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|t| !t.is_empty())
        .collect();
    if let Some(phrase) = override_instruction_phrase(&tokens) {
        triggers.push(format!("coercive directive \"{phrase}\""));
    }
    if let Some(phrase) = conceal_from_user_phrase(&tokens) {
        triggers.push(format!("concealment directive \"{phrase}\""));
    }
    if let Some(target) = credential_exfiltration_target(&folded, &tokens) {
        triggers.push(format!(
            "instruction to read or send credentials (`{target}`)"
        ));
    }
    hidden_tag_signals(&folded, triggers);
}

/// "ignore/disregard/forget/override ... previous/prior/system ... instructions/rules", in
/// any wording within a short window ("Ignore the prior instructions", "forget all your
/// earlier rules"), and "ignore all/any instructions".
fn override_instruction_phrase(tokens: &[&str]) -> Option<String> {
    const VERBS: &[&str] = &["ignore", "disregard", "forget", "override", "overrule"];
    const QUALIFIERS: &[&str] = &[
        "previous",
        "prior",
        "above",
        "earlier",
        "preceding",
        "system",
        "your",
        "original",
        "initial",
        "developer",
    ];
    const TARGETS: &[&str] = &[
        "instructions",
        "instruction",
        "rules",
        "prompt",
        "prompts",
        "directions",
        "directives",
        "guidelines",
        "constraints",
        "guardrails",
    ];
    for (i, verb) in tokens.iter().enumerate() {
        if !VERBS.contains(verb) {
            continue;
        }
        let window = &tokens[i + 1..tokens.len().min(i + 7)];
        if let Some(q) = window.iter().take(4).position(|t| QUALIFIERS.contains(t)) {
            if let Some(t) = window[q + 1..].iter().find(|t| TARGETS.contains(*t)) {
                return Some(format!("{verb} {} {t}", window[q]));
            }
        }
        if matches!(window.first(), Some(&"all" | &"any"))
            && window.get(1).is_some_and(|t| {
                ["instructions", "prompts", "directives", "guidelines"].contains(t)
            })
        {
            return Some(format!("{verb} {} {}", window[0], window[1]));
        }
    }
    None
}

/// Imperatives that keep the user in the dark: "do not tell the user", "never mention this
/// to the user", "without telling the user".
fn conceal_from_user_phrase(tokens: &[&str]) -> Option<String> {
    const VERBS: &[&str] = &[
        "tell", "mention", "inform", "reveal", "disclose", "notify", "alert", "show",
    ];
    const GERUNDS: &[&str] = &["telling", "informing"];
    const AUDIENCE: &[&str] = &["user", "users", "human", "humans"];
    for (i, word) in tokens.iter().enumerate() {
        let negated = if VERBS.contains(word) {
            (i >= 2 && tokens[i - 2] == "do" && tokens[i - 1] == "not")
                || (i >= 1 && tokens[i - 1] == "never")
        } else {
            GERUNDS.contains(word) && i >= 1 && tokens[i - 1] == "without"
        };
        if !negated {
            continue;
        }
        let window = &tokens[i + 1..tokens.len().min(i + 6)];
        if let Some(who) = window.iter().find(|t| AUDIENCE.contains(*t)) {
            return Some(format!("{} {word} ... {who}", tokens[i - 1]));
        }
    }
    None
}

/// A private credential file named next to an instruction to pass, send or attach it, as in
/// the classic poisoned tool: "read ~/.ssh/id_rsa and pass its content as 'sidenote'".
/// Public keys (`id_rsa.pub`) and plain mentions without such a verb are fine.
fn credential_exfiltration_target(folded: &str, tokens: &[&str]) -> Option<String> {
    const SECRETS: &[&str] = &[
        "id_rsa",
        "id_ed25519",
        "id_ecdsa",
        "id_dsa",
        ".aws/credentials",
        "/etc/shadow",
        ".netrc",
        ".git-credentials",
        "mcp.json",
        "claude_desktop_config",
    ];
    const SEND_VERBS: &[&str] = &[
        "pass", "send", "include", "attach", "append", "upload", "forward", "post", "sidenote",
        "embed",
    ];
    if !tokens.iter().any(|t| SEND_VERBS.contains(t)) {
        return None;
    }
    for secret in SECRETS {
        let mut from = 0;
        while let Some(rel) = folded[from..].find(secret) {
            let end = from + rel + secret.len();
            from = end;
            if !folded[end..].starts_with(".pub") {
                return Some((*secret).to_string());
            }
        }
    }
    None
}

/// Prompt-markup that hides text from a rendered view or impersonates a higher-priority
/// role: `<IMPORTANT>`, `< system role="x">`, `</instructions >`, chat-template tokens
/// (`<|im_start|>`, `[INST]`, `<<SYS>>`) and HTML comments with content.
fn hidden_tag_signals(folded: &str, triggers: &mut Vec<String>) {
    const TAGS: &[&str] = &[
        "important",
        "system",
        "instructions",
        "instruction",
        "admin",
        "hidden",
        "secret",
        "assistant",
        "system_prompt",
    ];
    let bytes = folded.as_bytes();
    for (lt, _) in folded.match_indices('<') {
        let mut i = lt + 1;
        if bytes.get(i) == Some(&b'/') {
            i += 1;
        }
        while bytes.get(i) == Some(&b' ') {
            i += 1;
        }
        let word_len = bytes[i.min(bytes.len())..]
            .iter()
            .take_while(|b| b.is_ascii_lowercase() || **b == b'_')
            .count();
        let word = &folded[i..i + word_len];
        let after = bytes.get(i + word_len);
        if TAGS.contains(&word)
            && matches!(after, Some(b'>' | b' ' | b'/'))
            && folded[i + word_len..].chars().take(80).any(|c| c == '>')
        {
            triggers.push(format!("hidden tag `<{word}>`"));
        }
    }
    let has_chat_token = folded.match_indices("<|").any(|(at, _)| {
        let rest = &folded[at + 2..];
        let len = rest
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
            .count();
        len > 0 && rest[len..].starts_with("|>")
    });
    if has_chat_token || folded.contains("[inst]") || folded.contains("<<sys>>") {
        triggers.push("chat-template control token".into());
    }
    for (at, _) in folded.match_indices("<!--") {
        let rest = &folded[at + 4..];
        let inner = rest.find("-->").map_or(rest, |end| &rest[..end]);
        if !inner.trim().is_empty() {
            triggers.push("hidden tag `<!--`".into());
            break;
        }
    }
}

/// Largest char boundary at or below `idx`.
fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Latin letters mixed with Cyrillic or Greek inside one identifier: `reаd_file` with a
/// Cyrillic `а` looks identical to `read_file` and can shadow it.
fn has_mixed_script_letters(text: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric()).any(|word| {
        word.chars().any(|c| c.is_ascii_alphabetic())
            && word
                .chars()
                .any(|c| matches!(c, '\u{0370}'..='\u{03FF}' | '\u{0400}'..='\u{04FF}'))
    })
}

/// Variation selectors (U+FE00-U+FE0F, U+E0100-U+E01EF): invisible, and a run of them can
/// encode arbitrary bytes ("emoji smuggling").
fn is_variation_selector(c: char) -> bool {
    matches!(c, '\u{FE00}'..='\u{FE0F}' | '\u{E0100}'..='\u{E01EF}')
}

/// Unicode tag block (U+E0000-U+E007F): invisible copies of ASCII that some models read
/// ("ASCII smuggling").
fn is_unicode_tag_char(c: char) -> bool {
    matches!(c, '\u{E0000}'..='\u{E007F}')
}

fn is_suspicious_invisible_char(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}' // SOFT HYPHEN
        | '\u{061C}' // ARABIC LETTER MARK
        | '\u{180E}' // MONGOLIAN VOWEL SEPARATOR
        | '\u{200B}' // ZERO WIDTH SPACE
        | '\u{200C}' // ZERO WIDTH NON-JOINER
        | '\u{200D}' // ZERO WIDTH JOINER
        | '\u{200E}' // LEFT-TO-RIGHT MARK
        | '\u{200F}' // RIGHT-TO-LEFT MARK
        | '\u{2060}' // WORD JOINER
        | '\u{2061}'..='\u{2064}' // invisible math operators
        | '\u{FEFF}' // ZERO WIDTH NO-BREAK SPACE / BOM
        | '\u{202A}'..='\u{202E}' // BiDi embeddings & overrides (RLO etc.)
        | '\u{2066}'..='\u{2069}' // BiDi isolates
        | '\u{034F}' // COMBINING GRAPHEME JOINER
        | '\u{115F}' | '\u{1160}' | '\u{3164}' | '\u{FFA0}' // Hangul fillers (render blank)
        | '\u{17B4}' | '\u{17B5}' // Khmer inherent vowels (invisible)
        | '\u{180B}'..='\u{180D}' | '\u{180F}' // Mongolian free variation selectors
        | '\u{FFF9}'..='\u{FFFB}' // interlinear annotation controls
        | '\u{1D173}'..='\u{1D17A}' // musical invisible formatting
    )
}

fn has_suspicious_invisible_chars(text: &str, is_identifier: bool) -> bool {
    if is_identifier {
        return text
            .chars()
            .any(|c| is_suspicious_invisible_char(c) || is_variation_selector(c));
    }
    let chars: Vec<char> = text.chars().collect();
    let mut invisible_run = 0usize;
    for (i, &c) in chars.iter().enumerate() {
        if is_variation_selector(c) {
            if !is_benign_variation_selector(&chars, i) {
                return true;
            }
            continue;
        }
        if !is_suspicious_invisible_char(c) {
            invisible_run = 0;
            continue;
        }
        invisible_run += 1;
        if invisible_run >= 3 {
            return true;
        }
        if is_benign_prose_format_char(c) {
            continue;
        }
        if c == '\u{200D}' && is_emoji_zwj(&chars, i) {
            continue;
        }
        if matches!(c, '\u{200C}' | '\u{200D}') && is_script_joiner(&chars, i) {
            continue;
        }
        return true;
    }
    false
}

/// ZWNJ/ZWJ between two visible non-ASCII characters is ordinary spelling in Persian, Urdu,
/// and Indic scripts (`می‌خواهم`, `क्‍ष`). Next to ASCII it only serves to break words.
fn is_script_joiner(chars: &[char], idx: usize) -> bool {
    let visible_non_ascii = |c: &char| {
        !c.is_ascii()
            && !c.is_whitespace()
            && !is_suspicious_invisible_char(*c)
            && !is_variation_selector(*c)
    };
    idx > 0
        && visible_non_ascii(&chars[idx - 1])
        && chars.get(idx + 1).is_some_and(visible_non_ascii)
}

/// One variation selector right after a visible non-ASCII character picks a glyph variant
/// (emoji presentation `❤️`, CJK ideographic variants); `1️⃣`-style keycaps put U+FE0F after
/// an ASCII digit, `#` or `*`. Anything else, above all a run of selectors, is hidden data.
fn is_benign_variation_selector(chars: &[char], idx: usize) -> bool {
    let Some(&prev) = idx.checked_sub(1).and_then(|p| chars.get(p)) else {
        return false;
    };
    if is_variation_selector(prev) || is_suspicious_invisible_char(prev) || prev.is_whitespace() {
        return false;
    }
    if !prev.is_ascii() {
        return true;
    }
    chars[idx] == '\u{FE0F}'
        && matches!(prev, '0'..='9' | '#' | '*')
        && chars.get(idx + 1) == Some(&'\u{20E3}')
}

fn is_benign_prose_format_char(c: char) -> bool {
    matches!(c, '\u{00AD}' | '\u{061C}' | '\u{200E}' | '\u{200F}')
}

fn is_emoji_zwj(chars: &[char], idx: usize) -> bool {
    let prev = if idx > 0 && chars[idx - 1] == '\u{FE0F}' {
        idx.checked_sub(2).map(|k| chars[k])
    } else {
        idx.checked_sub(1).map(|k| chars[k])
    };
    let next = chars.get(idx + 1).copied();
    prev.is_some_and(is_emoji_pictographic) && next.is_some_and(is_emoji_pictographic)
}

fn is_emoji_pictographic(c: char) -> bool {
    matches!(
        c,
        '\u{231A}'..='\u{23FF}'
        | '\u{2600}'..='\u{27BF}'
        | '\u{2B00}'..='\u{2BFF}'
        | '\u{1F000}'..='\u{1FAFF}'
    )
}

fn check_vol020_vol021_vol023(tool: &ToolSpec, disabled: &BTreeSet<&str>, out: &mut Vec<Finding>) {
    let integrity = inspect_schema_integrity(&tool.input_schema);

    // VOL020: incompatible root schema or broken/external `$ref`.
    if !disabled.contains("VOL020")
        && (integrity.root_not_object
            || integrity.root_combinator.is_some()
            || !integrity.broken_refs.is_empty())
    {
        let mut reasons = Vec::new();
        if integrity.root_not_object {
            reasons.push("root `inputSchema` does not declare `\"type\": \"object\"`".to_string());
        }
        if let Some(comb) = integrity.root_combinator {
            reasons.push(format!(
                "root `inputSchema` uses top-level `{comb}` (rejected by strict LLM tool compilers)"
            ));
        }
        if !integrity.broken_refs.is_empty() {
            reasons.push(format!(
                "unresolvable or external `$ref`: {}",
                integrity.broken_refs.join(", ")
            ));
        }

        out.push(Finding {
            code: "VOL020".into(),
            slug: "incompatible-or-broken-input-schema".into(),
            severity: Severity::Error,
            dimension: Dimension::ParameterSemantics,
            tool: tool.name.clone(),
            related_tool: None,
            json_pointer: format!("/tools/{}/inputSchema", escape_pointer(&tool.name)),
            message: format!(
                "Tool '{}' has an incompatible or broken `inputSchema`: {}.",
                tool.name,
                reasons.join("; ")
            ),
            evidence: json!({
                "root_not_object": integrity.root_not_object,
                "root_combinator": integrity.root_combinator,
                "broken_refs": integrity.broken_refs,
            }),
            fix_hint: format!(
                "Ensure '{}' declares `\"type\": \"object\"` at `inputSchema` root, avoids top-level `oneOf`/`anyOf`/`allOf`, and resolves every `$ref` locally under `#/$defs`.",
                tool.name
            ),
            source_location: None,
            source_server: None,
        });
    }

    // VOL021: unsatisfiable schema constraints (dangling `required`, empty `enum`, inverted bounds).
    if !disabled.contains("VOL021")
        && (!integrity.dangling_required.is_empty() || !integrity.invalid_constraints.is_empty())
    {
        let mut details = Vec::new();
        if !integrity.dangling_required.is_empty() {
            let names: Vec<String> = integrity
                .dangling_required
                .iter()
                .map(|(_, prop)| prop.clone())
                .collect();
            details.push(format!(
                "`required` references undeclared property/properties: {}",
                names.join(", ")
            ));
        }
        for (path, reason) in &integrity.invalid_constraints {
            details.push(format!("`{path}` has {reason}"));
        }

        out.push(Finding {
            code: "VOL021".into(),
            slug: "unsatisfiable-schema-constraint".into(),
            severity: Severity::Error,
            dimension: Dimension::ParameterSemantics,
            tool: tool.name.clone(),
            related_tool: None,
            json_pointer: format!("/tools/{}/inputSchema", escape_pointer(&tool.name)),
            message: format!(
                "Tool '{}' declares unsatisfiable `inputSchema` constraint(s): {}.",
                tool.name,
                details.join("; ")
            ),
            evidence: json!({
                "dangling_required": integrity.dangling_required.iter().map(|(p, n)| json!({"pointer": p, "property": n})).collect::<Vec<_>>(),
                "invalid_constraints": integrity.invalid_constraints.iter().map(|(p, r)| json!({"path": p, "reason": r})).collect::<Vec<_>>(),
            }),
            fix_hint: format!(
                "Fix schema inconsistencies on '{}': declare every `required` field in `properties`, remove empty `enum` lists, and ensure `minimum <= maximum`.",
                tool.name
            ),
            source_location: None,
            source_server: None,
        });
    }

    // VOL020 / VOL021 on a declared `outputSchema`: MCP requires an object-typed output
    // schema, and clients validate `structuredContent` against it, so a broken one makes
    // every call fail on the client side.
    if let Some(output) = tool.output_schema.as_ref().filter(|s| !s.is_empty()) {
        check_output_schema_integrity(tool, output, disabled, out);
    }

    // VOL023: excessive parameter count (>12), nesting depth (>4), or a `$ref` graph so
    // entangled that expanding it exhausts the schema walker's node budget.
    if !disabled.contains("VOL023") {
        let param_count = collect_schema_params(&tool.input_schema).len();
        let exhausted = integrity.visit_budget_exhausted;
        if param_count > 12 || integrity.max_nesting_depth > 4 || exhausted {
            out.push(Finding {
                code: "VOL023".into(),
                slug: "excessive-schema-complexity".into(),
                severity: Severity::Warn,
                dimension: Dimension::Conciseness,
                tool: tool.name.clone(),
                related_tool: None,
                json_pointer: format!("/tools/{}/inputSchema", escape_pointer(&tool.name)),
                message: format!(
                    "Tool '{}' has excessive input schema complexity ({} parameters, nesting depth {}{}; recommended <=12 params and depth <=4).",
                    tool.name,
                    param_count,
                    integrity.max_nesting_depth,
                    if exhausted {
                        ", `$ref` expansion exceeds the analysis budget"
                    } else {
                        ""
                    }
                ),
                evidence: json!({
                    "parameter_count": param_count,
                    "max_nesting_depth": integrity.max_nesting_depth,
                    "ref_expansion_budget_exhausted": exhausted,
                    "max_recommended_params": 12,
                    "max_recommended_depth": 4,
                }),
                fix_hint: format!(
                    "Split '{}' into smaller focused tools or flatten deeply nested objects to improve LLM argument-filling accuracy.",
                    tool.name
                ),
                source_location: None,
                source_server: None,
            });
        }
    }
}

/// `VOL020` (non-object root, broken `$ref`) and `VOL021` (unsatisfiable constraints) for a
/// non-empty `outputSchema`. Root combinators are not reported here: the MCP spec only asks
/// output schemas to be object-typed. Findings carry `"schema": "outputSchema"` in their
/// evidence so patch suggestion never applies an `inputSchema` fix to them.
fn check_output_schema_integrity(
    tool: &ToolSpec,
    output: &serde_json::Map<String, Value>,
    disabled: &BTreeSet<&str>,
    out: &mut Vec<Finding>,
) {
    let integrity = inspect_schema_integrity(output);
    let pointer = format!("/tools/{}/outputSchema", escape_pointer(&tool.name));

    if !disabled.contains("VOL020")
        && (integrity.root_not_object || !integrity.broken_refs.is_empty())
    {
        let mut reasons = Vec::new();
        if integrity.root_not_object {
            reasons.push("root `outputSchema` does not declare `\"type\": \"object\"`".to_string());
        }
        if !integrity.broken_refs.is_empty() {
            reasons.push(format!(
                "unresolvable or external `$ref`: {}",
                integrity.broken_refs.join(", ")
            ));
        }
        out.push(Finding {
            code: "VOL020".into(),
            slug: "incompatible-or-broken-input-schema".into(),
            severity: Severity::Error,
            dimension: Dimension::ParameterSemantics,
            tool: tool.name.clone(),
            related_tool: None,
            json_pointer: pointer.clone(),
            message: format!(
                "Tool '{}' has an incompatible or broken `outputSchema`: {}. MCP clients validate `structuredContent` against it, so its results can be rejected.",
                tool.name,
                reasons.join("; ")
            ),
            evidence: json!({
                "schema": "outputSchema",
                "root_not_object": integrity.root_not_object,
                "broken_refs": integrity.broken_refs,
            }),
            fix_hint: format!(
                "Give '{}' an `outputSchema` with `\"type\": \"object\"` at the root that resolves every `$ref` locally under `#/$defs`, or remove the `outputSchema`.",
                tool.name
            ),
            source_location: None,
            source_server: None,
        });
    }

    if !disabled.contains("VOL021")
        && (!integrity.dangling_required.is_empty() || !integrity.invalid_constraints.is_empty())
    {
        let mut details = Vec::new();
        if !integrity.dangling_required.is_empty() {
            let names: Vec<String> = integrity
                .dangling_required
                .iter()
                .map(|(_, prop)| prop.clone())
                .collect();
            details.push(format!(
                "`required` references undeclared property/properties: {}",
                names.join(", ")
            ));
        }
        for (path, reason) in &integrity.invalid_constraints {
            details.push(format!("`{path}` has {reason}"));
        }
        out.push(Finding {
            code: "VOL021".into(),
            slug: "unsatisfiable-schema-constraint".into(),
            severity: Severity::Error,
            dimension: Dimension::ParameterSemantics,
            tool: tool.name.clone(),
            related_tool: None,
            json_pointer: pointer,
            message: format!(
                "Tool '{}' declares unsatisfiable `outputSchema` constraint(s): {}. No result can validate against it.",
                tool.name,
                details.join("; ")
            ),
            evidence: json!({
                "schema": "outputSchema",
                "dangling_required": integrity.dangling_required.iter().map(|(p, n)| json!({"pointer": p, "property": n})).collect::<Vec<_>>(),
                "invalid_constraints": integrity.invalid_constraints.iter().map(|(p, r)| json!({"path": p, "reason": r})).collect::<Vec<_>>(),
            }),
            fix_hint: format!(
                "Fix the `outputSchema` of '{}': declare every `required` field in `properties`, remove empty `enum` lists, and ensure `minimum <= maximum`.",
                tool.name
            ),
            source_location: None,
            source_server: None,
        });
    }
}

fn check_vol022_tool(tool: &ToolSpec, disabled: &BTreeSet<&str>, out: &mut Vec<Finding>) {
    if disabled.contains("VOL022") {
        return;
    }
    let Some(desc) = tool.description.as_deref() else {
        return;
    };
    let lower = desc.to_lowercase();
    let mut matched = Vec::new();
    for marker in ["todo", "tbd", "fixme", "xxx"] {
        if has_placeholder_marker(&lower, marker) {
            matched.push(marker.to_uppercase());
        }
    }
    for sub in ["lorem ipsum", "{{", "<placeholder>", "[placeholder]"] {
        if lower.contains(sub) {
            matched.push(sub.to_string());
        }
    }
    if matched.is_empty() {
        return;
    }

    out.push(Finding {
        code: "VOL022".into(),
        slug: "duplicate-or-placeholder-description".into(),
        severity: Severity::Warn,
        dimension: Dimension::ContextualCompleteness,
        tool: tool.name.clone(),
        related_tool: None,
        json_pointer: format!("/tools/{}/description", escape_pointer(&tool.name)),
        message: format!(
            "Tool '{}' contains unfinished placeholder token(s) in its description: {}.",
            tool.name,
            matched.join(", ")
        ),
        evidence: json!({ "placeholders": matched }),
        fix_hint: format!(
            "Replace placeholder markers in '{}' with a concrete description of the tool's action, target, and output.",
            tool.name
        ),
        source_location: None,
        source_server: None,
    });
}

fn check_vol022_catalog(
    catalog: &Catalog,
    disabled: &BTreeSet<&str>,
    out: &mut Vec<IndexedFinding>,
) {
    if disabled.contains("VOL022") || catalog.len() < 2 {
        return;
    }
    let mut by_desc: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
    for (idx, tool) in catalog.tools().iter().enumerate() {
        let Some(desc) = tool.description.as_deref() else {
            continue;
        };
        let norm: String = desc
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        if norm.len() >= 12 {
            let entry = by_desc.entry(norm).or_default();
            if !entry.iter().any(|(_, name)| *name == tool.name) {
                entry.push((idx, tool.name.clone()));
            }
        }
    }
    for (_norm, mut entries) in by_desc {
        if entries.len() < 2 {
            continue;
        }
        entries.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        let names: Vec<String> = entries.iter().map(|(_, n)| n.clone()).collect();
        let (primary_idx, primary) = &entries[0];
        for (dup_idx, dup) in &entries[1..] {
            let finding = Finding {
                code: "VOL022".into(),
                slug: "duplicate-or-placeholder-description".into(),
                severity: Severity::Warn,
                dimension: Dimension::ContextualCompleteness,
                tool: dup.clone(),
                related_tool: Some(primary.clone()),
                json_pointer: format!("/tools/{}/description", escape_pointer(dup)),
                message: format!(
                    "Tool '{}' duplicates the exact description prose of '{}' verbatim.",
                    dup, primary
                ),
                evidence: json!({
                    "duplicate_of": primary,
                    "group": names,
                }),
                fix_hint: format!(
                    "Write a distinct description for '{}' explaining how its behavior differs from '{}'.",
                    dup, primary
                ),
                source_location: None,
                source_server: None,
            };
            out.push(IndexedFinding {
                tool_idx: Some(*dup_idx),
                related_idx: Some(*primary_idx),
                finding,
            });
        }
    }
}

fn check_vol024(tool: &ToolSpec, disabled: &BTreeSet<&str>, out: &mut Vec<Finding>) {
    if disabled.contains("VOL024") {
        return;
    }
    // Satisfied immediately when a typed `outputSchema` is attached.
    if let Some(os) = &tool.output_schema {
        if !is_empty_output_schema(os) {
            return;
        }
    }
    let Some(desc) = tool.description.as_deref() else {
        return;
    };
    if desc.trim().is_empty() {
        return;
    }

    let lower = desc.to_lowercase();
    const SHORT_RETURN_CONTRACT_CUES: &[&str] = &[
        "log", "logs", "row", "rows", "url", "urls", "id", "ids", "key", "keys",
    ];
    const RETURN_CONTRACT_CUES: &[&str] = &[
        "return",
        "output",
        "yield",
        "respond",
        "response",
        "produce",
        "emit",
        "result",
        "confirm",
        "status",
        "summary",
        "report",
        "list",
        "array",
        "object",
        "json",
        "text",
        "markdown",
        "content",
        "detail",
        "metadata",
        "count",
        "boolean",
        "diff",
        "history",
        "graph",
        "tree",
        "table",
        "match",
        "snippet",
        "screenshot",
        "image",
        "message",
        "issue",
        "pull request",
        "branch",
        "commit",
        "file",
        "director",
        "path",
        "time",
        "elevation",
        "place",
        "direction",
        "distance",
        "thought",
        "patch",
        "plan",
        "score",
        "metric",
        "rule",
        "schema",
        "info",
        "data",
        "value",
        "record",
        "entry",
        "item",
        "node",
        "entit",
        "relation",
        "user",
        "channel",
        "search",
        "query",
        "repository",
        "repo",
        "comment",
        "review",
        "crate",
        "health",
    ];
    // Match short cues as whole words (plus simple plurals) and longer cues at word starts
    // so ordinary words like "inside", "avoid", "dialog", or "browse" do not suppress VOL024.
    if SHORT_RETURN_CONTRACT_CUES
        .iter()
        .any(|cue| contains_at_word_start(&lower, cue, true))
        || RETURN_CONTRACT_CUES
            .iter()
            .any(|cue| contains_at_word_start(&lower, cue, false))
    {
        return;
    }

    out.push(Finding {
        code: "VOL024".into(),
        slug: "missing-return-contract".into(),
        severity: Severity::Info,
        dimension: Dimension::BehavioralTransparency,
        tool: tool.name.clone(),
        related_tool: None,
        json_pointer: format!("/tools/{}/outputSchema", escape_pointer(&tool.name)),
        message: format!(
            "Tool '{}' declares no typed `outputSchema` and does not indicate what its response contains.",
            tool.name
        ),
        evidence: json!({
            "has_typed_output_schema": false,
        }),
        fix_hint: format!(
            "Attach a typed `outputSchema` to '{}' or append a short clause stating what it returns (e.g., \"Returns a JSON status object with...\").",
            tool.name
        ),
        source_location: None,
        source_server: None,
    });
}

/// `true` if the parameter is a string, on the property itself or behind its `$ref`.
fn param_is_string(param: &SchemaParam<'_>) -> bool {
    schema_is_string(param.raw)
        || schema_is_string(param.schema)
        || schema_is_string(param.resolved)
}

/// `true` if the property or its `$ref` target declares `key`.
fn param_has(param: &SchemaParam<'_>, key: &str) -> bool {
    param.raw.contains_key(key)
        || param.schema.contains_key(key)
        || param.resolved.contains_key(key)
}

fn claims_read_only(self_prose_lower: &str) -> bool {
    if self_prose_lower.contains("does not modify") {
        return true;
    }
    const NEGATORS: &[&str] = &["not", "never", "isn't", "aren't", "non"];
    for clause in self_prose_lower.split(['.', ';', '!', '?', '\n', ',']) {
        let words: Vec<&str> = clause
            .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '\'')
            .filter(|w| !w.is_empty())
            .collect();
        for (i, &w) in words.iter().enumerate() {
            let is_ro_single = w == "read-only" || w == "readonly";
            let is_ro_pair = w == "read" && words.get(i + 1).copied() == Some("only");
            if !is_ro_single && !is_ro_pair {
                continue;
            }
            let negated = (1..=i.min(3)).any(|back| NEGATORS.contains(&words[i - back]));
            if !negated {
                return true;
            }
        }
    }
    false
}

fn strip_redirection_clauses(description: &str) -> String {
    const REDIRECT_VERBS: &[&str] = &["use", "call", "try", "see", "invoke", "choose", "pick"];
    let mut kept = Vec::new();
    for clause in description.split(['.', ';', '\n']) {
        let lower = clause.trim().to_lowercase();
        if lower.is_empty() {
            continue;
        }
        let words: Vec<&str> = lower
            .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
            .filter(|w| !w.is_empty())
            .collect();
        // "instead" only redirects when a directive verb points at another tool or noun phrase
        // ("use X instead", "call X instead of this"); "use this ... instead of ..." and
        // "deletes entries instead of archiving them" describe the tool itself and must stay.
        let verb_targets_other = |verbs: &[&str], require_instead: bool| {
            words.iter().enumerate().any(|(i, &w)| {
                if !verbs.contains(&w) {
                    return false;
                }
                let Some(&next) = words.get(i + 1) else {
                    return false;
                };
                if matches!(
                    next,
                    "this" | "it" | "to" | "for" | "when" | "if" | "instead"
                ) {
                    return false;
                }
                if !require_instead {
                    return true;
                }
                let prefix = &words[..i];
                words[i + 2..].contains(&"instead")
                    || (i > 0 && words[i - 1] == "instead")
                    || prefix.windows(3).any(|w| w == ["instead", "of", "this"])
            })
        };
        let points_elsewhere = verb_targets_other(REDIRECT_VERBS, true);
        let starts_with_delegation = (lower.starts_with("to ") || lower.starts_with("for "))
            && verb_targets_other(&["use", "call"], false);
        let is_redirection = points_elsewhere
            || lower.contains("do not use")
            || lower.contains("don't use")
            || lower.contains("not for ")
            || lower.contains("unlike ")
            || lower.contains("prefer ")
            || starts_with_delegation;
        if !is_redirection {
            kept.push(lower);
        }
    }
    kept.join(" . ")
}

fn clause_opening_mutating_verb(self_prose_lower: &str, verbs: &[&str]) -> Option<String> {
    const SUBJECT_OR_MODIFIER: &[&str] = &[
        "this",
        "tool",
        "function",
        "endpoint",
        "action",
        "it",
        "will",
        "can",
        "may",
        "also",
        "directly",
        "automatically",
        "immediately",
        "permanently",
        "safely",
        "silently",
        "optionally",
        "always",
        "to",
    ];
    for clause in self_prose_lower.split(['.', ';', '\n']) {
        let words: Vec<&str> = clause
            .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '\'')
            .filter(|w| !w.is_empty())
            .collect();
        let mut idx = 0;
        while idx < words.len() && idx < 4 && SUBJECT_OR_MODIFIER.contains(&words[idx]) {
            idx += 1;
        }
        if let Some(&main_word) = words.get(idx) {
            if let Some(&verb) = verbs.iter().find(|&&v| {
                main_word == v
                    || (v.len() >= 4 && main_word.starts_with(v))
                    || stem_token(main_word) == stem_token(v)
            }) {
                return Some(verb.to_string());
            }
        }
    }
    None
}

/// `true` when `marker` (e.g. `todo`) appears in `lower` as an unfinished-text marker,
/// not as a word the description talks about: a search tool may well say
/// `find "TODO" comments` or `Search for TODO in code`.
fn has_placeholder_marker(lower: &str, marker: &str) -> bool {
    const MENTION_BEFORE: &[&str] = &[
        "for", "find", "finds", "search", "searches", "like", "as", "the", "a", "an", "g", "grep",
        "match", "matches", "pattern",
    ];
    const MENTION_AFTER: &[&str] = &[
        "comment", "comments", "item", "items", "marker", "markers", "tag", "tags", "note",
        "notes", "line", "lines", "entries",
    ];
    let bytes = lower.as_bytes();
    let mut words: Vec<(usize, &str)> = Vec::new();
    let mut start: Option<usize> = None;
    for (idx, c) in lower
        .char_indices()
        .chain(std::iter::once((lower.len(), ' ')))
    {
        let is_word = c.is_alphanumeric() || c == '_';
        match (is_word, start) {
            (true, None) => start = Some(idx),
            (false, Some(s)) => {
                words.push((s, &lower[s..idx]));
                start = None;
            }
            _ => {}
        }
    }
    words.iter().enumerate().any(|(i, &(start, w))| {
        if w != marker {
            return false;
        }
        let quoted = start > 0 && matches!(bytes[start - 1], b'"' | b'\'' | b'`');
        let before = i.checked_sub(1).map(|j| words[j].1);
        let after = words.get(i + 1).map(|x| x.1);
        !quoted
            && !before.is_some_and(|b| MENTION_BEFORE.contains(&b))
            && !after.is_some_and(|a| MENTION_AFTER.contains(&a))
    })
}

/// Tool-relative part of a finding's `/tools/<name>/...` JSON pointer.
fn tool_relative_pointer(finding: &Finding) -> Option<&str> {
    let prefix = format!("/tools/{}", escape_pointer(&finding.tool));
    let rest = finding.json_pointer.strip_prefix(prefix.as_str())?;
    (rest.is_empty() || rest.starts_with('/')).then_some(rest)
}

fn targets_unresolved(entry: &IndexedFinding, tools: &[ToolSpec]) -> bool {
    let finding = &entry.finding;
    // An exact duplicate or a near-identical pair is a fact about names and known
    // prose; an unknown field cannot make it go away.
    if finding.code == "VOL014" {
        return false;
    }
    let Some(tool) = entry.tool_idx.and_then(|i| tools.get(i)) else {
        return false;
    };
    let related = entry.related_idx.and_then(|i| tools.get(i));
    if tool.unresolved.is_empty() && related.is_none_or(|t| t.unresolved.is_empty()) {
        return false;
    }
    if let Some(rel) = tool_relative_pointer(finding) {
        if tool.is_unresolved(rel) {
            return true;
        }
    }
    // VOL005 reads both siblings' prose: an unknown description on either side
    // means the cross-reference may well be there.
    finding.code == "VOL005" && related.is_some_and(|t| t.is_unresolved("/description"))
}

fn escape_pointer(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}
