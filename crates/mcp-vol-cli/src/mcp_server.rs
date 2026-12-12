use std::io::{self, BufRead, Read, Write};
use std::panic::AssertUnwindSafe;

use mcp_vol::{
    all_rules, compose_catalogs, suggest_patches, AuditConfig, Auditor, Bm25Index, Catalog,
    EvalSuite, HybridRanker, Ranker, Severity, TfIdfRanker,
};
use serde_json::{json, Value};

/// Runs `mcp-vol` as a spec-compliant stdio JSON-RPC 2.0 MCP server so AI coding agents
/// (Claude Code, Cursor, Codex, Antigravity) can self-audit and repair their own MCP tools.
pub fn run_mcp_server() -> Result<(), String> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    let mut input = stdin.lock();
    let mut raw = Vec::new();

    loop {
        raw.clear();
        let read = (&mut input)
            .take(MAX_REQUEST_LINE_BYTES + 1)
            .read_until(b'\n', &mut raw)
            .map_err(|e| format!("stdin read error: {e}"))?;
        if read == 0 {
            break;
        }
        if read as u64 > MAX_REQUEST_LINE_BYTES {
            // Skip the rest of the oversized line without buffering it, then answer once.
            if !raw.ends_with(b"\n") {
                discard_until_newline(&mut input)?;
            }
            write_json(
                &mut out,
                &json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": {
                        "code": -32600,
                        "message": format!(
                            "Invalid Request: message larger than {} MiB",
                            MAX_REQUEST_LINE_BYTES / (1024 * 1024)
                        )
                    }
                }),
            )?;
            continue;
        }
        let line = String::from_utf8_lossy(&raw);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                write_json(&mut out, &err_resp)?;
                continue;
            }
        };

        // JSON-RPC batches were removed from MCP in 2025-06-18; answer with one error instead
        // of silently dropping every request in the batch.
        if req.is_array() {
            write_json(
                &mut out,
                &json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32600, "message": "Invalid Request: JSON-RPC batches are not supported by MCP" }
                }),
            )?;
            continue;
        }

        let id = req.get("id").cloned();
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        // Notifications have no `id` and must not receive a JSON-RPC response.
        if id.is_none() || method.starts_with("notifications/") {
            continue;
        }
        let id_val = id.unwrap_or(Value::Null);

        let response = match method {
            "initialize" => {
                let proto = negotiate_protocol_version(
                    params.get("protocolVersion").and_then(Value::as_str),
                );
                json!({
                    "jsonrpc": "2.0",
                    "id": id_val,
                    "result": {
                        "protocolVersion": proto,
                        "capabilities": {
                            "tools": { "listChanged": false }
                        },
                        "serverInfo": {
                            "name": "mcp-vol",
                            "version": env!("CARGO_PKG_VERSION")
                        }
                    }
                })
            }
            "ping" => json!({
                "jsonrpc": "2.0",
                "id": id_val,
                "result": {}
            }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": id_val,
                "result": {
                    "tools": server_tools()
                }
            }),
            "tools/call" => {
                // A bug triggered by one odd catalog must not take the whole server down.
                let call = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    handle_tool_call(id_val.clone(), &params)
                }));
                call.unwrap_or_else(|_| {
                    json!({
                        "jsonrpc": "2.0",
                        "id": id_val,
                        "error": {
                            "code": -32603,
                            "message": "Internal error while running the tool; please report the input that caused it"
                        }
                    })
                })
            }
            _ => json!({
                "jsonrpc": "2.0",
                "id": id_val,
                "error": {
                    "code": -32601,
                    "message": format!("Method not found: {method}")
                }
            }),
        };

        write_json(&mut out, &response)?;
    }

    Ok(())
}

/// Largest single JSON-RPC message accepted on stdin. Catalogs of thousands of tools are a
/// few MiB; anything larger is refused instead of being buffered.
const MAX_REQUEST_LINE_BYTES: u64 = 16 * 1024 * 1024;

/// Consumes input up to and including the next newline (or end of input) in small chunks.
fn discard_until_newline(input: &mut impl BufRead) -> Result<(), String> {
    loop {
        let buf = input
            .fill_buf()
            .map_err(|e| format!("stdin read error: {e}"))?;
        if buf.is_empty() {
            return Ok(());
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            input.consume(pos + 1);
            return Ok(());
        }
        let len = buf.len();
        input.consume(len);
    }
}

/// MCP protocol revisions this server speaks, oldest first. Every revision since 2024-11-05
/// shares the `initialize` / `tools/list` / `tools/call` shapes used here.
const SUPPORTED_PROTOCOL_VERSIONS: &[&str] =
    &["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

/// Per the MCP lifecycle spec: echo the client's version when supported, otherwise answer
/// with the latest version this server supports and let the client decide.
fn negotiate_protocol_version(requested: Option<&str>) -> &'static str {
    let latest = SUPPORTED_PROTOCOL_VERSIONS[SUPPORTED_PROTOCOL_VERSIONS.len() - 1];
    requested
        .and_then(|v| {
            SUPPORTED_PROTOCOL_VERSIONS
                .iter()
                .find(|s| **s == v)
                .copied()
        })
        .unwrap_or(latest)
}

/// Returns the seven self-audited MCP tool definitions exposed by `mcp-vol mcp`.
/// These definitions are continuously self-tested in CI to score 5.00/5.00 (Tier A).
pub fn server_tools() -> Vec<Value> {
    vec![
        json!({
            "name": "audit_mcp_tools",
            "title": "Audit MCP Tool Catalog",
            "description": "Audits a single MCP tool catalog JSON against all 24 deterministic VOL001-VOL024 rules and returns 1.0-5.0 dimension scores, token/USD cost estimates, and actionable fix_hint instructions. Use this when linting one server before committing; to evaluate multiple servers together use compose_mcp_catalogs, for a worst-tool-first checklist use generate_repair_plan, and to inspect only similarity pairs use detect_tool_collisions. Purely local and read-only with zero LLM or network calls.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "catalog_json": {
                        "type": "string",
                        "description": "Serialized JSON string containing an MCP tools/list response, {\"tools\":[...]}, or a raw JSON array of MCP tool definitions."
                    },
                    "collision_threshold": {
                        "type": "number",
                        "description": "Pairwise similarity cutoff in 0.0-1.0 above which VOL014 flags a collision error. Defaults to 0.72."
                    },
                    "max_tool_tokens": {
                        "type": "integer",
                        "description": "Per-tool description token budget threshold for VOL012. Defaults to 250 tokens."
                    },
                    "fail_on": {
                        "type": "string",
                        "enum": ["error", "warn", "info", "none"],
                        "description": "Minimum severity level that marks summary.passed as false. Defaults to \"error\"."
                    }
                },
                "required": ["catalog_json"]
            },
            "outputSchema": {
                "type": "object",
                "properties": {
                    "schema_version": { "type": "string", "description": "Audit report schema version." },
                    "summary": { "type": "object", "description": "Gate status, 1.0-5.0 score, tier, token and USD cost estimates, and finding counters." },
                    "findings": { "type": "array", "description": "Sorted list of VOL001-VOL024 findings with json_pointer and fix_hint." },
                    "collisions": { "type": "array", "description": "High-overlap and shadowed sibling tool pairs." }
                },
                "required": ["schema_version", "summary", "findings"]
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "compose_mcp_catalogs",
            "title": "Compose & Federation-Audit Multiple MCP Servers",
            "description": "Combines multiple named MCP server catalogs into one agent stack to measure per-server token/USD share, cross-server exact duplicates, namespace-prefixing score lift, and on-demand deferral recommendations. Use this when auditing an agent wired to two or more MCP servers; for auditing a single server catalog use audit_mcp_tools instead. Purely local and read-only without external network calls.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "servers_json": {
                        "type": "string",
                        "description": "Serialized JSON object mapping each logical server name to its tools array or {\"tools\":[...]} catalog object."
                    },
                    "max_catalog_tokens": {
                        "type": "integer",
                        "description": "Total token ceiling above which deferral recommendations are emitted. Defaults to 15000 tokens."
                    }
                },
                "required": ["servers_json"]
            },
            "outputSchema": {
                "type": "object",
                "properties": {
                    "server_count": { "type": "integer", "description": "Number of composed MCP servers." },
                    "total_tools": { "type": "integer", "description": "Total tools loaded across all composed servers." },
                    "total_estimated_tokens": { "type": "integer", "description": "Combined serialized token footprint." },
                    "cross_server_exact_duplicates": { "type": "integer", "description": "Exact tool-name duplicates shared across distinct servers." },
                    "score_if_namespaced": { "type": "number", "description": "Simulated score when each server is prefixed with <server>_." },
                    "servers": { "type": "array", "description": "Per-server token share and standalone quality breakdown." },
                    "cross_server_collisions": { "type": "array", "description": "Cross-server duplicate and semantic overlap records." },
                    "deferral_recommendations": { "type": "array", "description": "Suggested heavy servers to defer behind on-demand search." }
                },
                "required": ["server_count", "total_tools", "total_estimated_tokens", "cross_server_exact_duplicates", "servers"]
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "generate_repair_plan",
            "title": "Generate Prioritized Repair Plan",
            "description": "Produces a compact, worst-tool-first repair checklist grouped by tool name so an AI coding agent can iteratively lift catalog quality with minimal edits. Use this when planning prose and schema fixes after an audit fails; for machine-applicable RFC 6902 JSON Patches use suggest_tool_patches, and for raw per-rule metrics use audit_mcp_tools instead. Purely local and deterministic with zero side effects.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "catalog_json": {
                        "type": "string",
                        "description": "Serialized JSON string containing an MCP tools/list object or raw JSON array of tool definitions."
                    },
                    "max_tool_tokens": {
                        "type": "integer",
                        "description": "Per-tool description token budget threshold for VOL012. Defaults to 250 tokens."
                    }
                },
                "required": ["catalog_json"]
            },
            "outputSchema": {
                "type": "object",
                "properties": {
                    "current_overall_score": { "type": "number", "description": "Catalog score before repairs (1.0-5.0)." },
                    "tools_to_fix": { "type": "integer", "description": "Number of tools containing at least one finding." },
                    "total_findings": { "type": "integer", "description": "Total findings across all repair items." },
                    "items": { "type": "array", "description": "Tools sorted ascending by score with ordered findings and fix_hints." }
                },
                "required": ["current_overall_score", "tools_to_fix", "total_findings", "items"]
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "suggest_tool_patches",
            "title": "Suggest RFC 6902 Tool Patches",
            "description": "Computes deterministic RFC 6902 JSON Patch proposals with confidence tiers for mechanically fixable defects (VOL006, VOL007, VOL016, VOL017, VOL018, VOL020, VOL021). Use this when automating mechanical schema or annotation fixes; for prose rewrites and a full prioritized checklist use generate_repair_plan instead. Purely local and read-only without modifying files.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "catalog_json": {
                        "type": "string",
                        "description": "Serialized JSON string containing an MCP tools/list object or raw JSON array of tool definitions."
                    }
                },
                "required": ["catalog_json"]
            },
            "outputSchema": {
                "type": "object",
                "properties": {
                    "patch_count": { "type": "integer", "description": "Number of mechanical RFC 6902 patches emitted." },
                    "manual_prose_findings": { "type": "integer", "description": "Count of remaining findings that require prose authoring." },
                    "patches": { "type": "array", "description": "Patch entries containing code, tool, confidence, rationale, and RFC 6902 operations." }
                },
                "required": ["patch_count", "manual_prose_findings", "patches"]
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "detect_tool_collisions",
            "title": "Detect Sibling Collisions & Shadowing",
            "description": "Computes pairwise lexical, character-trigram, and parameter-overlap similarity across all tools in a catalog and flags TDQS shadowed-tool asymmetries. Use this when diagnosing why an agent confuses sibling tools; for full VOL001-VOL024 rule diagnostics use audit_mcp_tools instead. Read-only and deterministic with zero external calls.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "catalog_json": {
                        "type": "string",
                        "description": "Serialized JSON string containing an MCP tools/list object or raw tool array to analyze."
                    },
                    "min_similarity": {
                        "type": "number",
                        "description": "Minimum composite similarity in 0.0-1.0 required to include a tool pair in the output. Defaults to 0.50."
                    }
                },
                "required": ["catalog_json"]
            },
            "outputSchema": {
                "type": "object",
                "properties": {
                    "tool_count": { "type": "integer", "description": "Total number of analyzed tools." },
                    "collision_count": { "type": "integer", "description": "Pairs exceeding the collision threshold." },
                    "shadowing_count": { "type": "integer", "description": "Pairs flagged with TDQS shadowing asymmetry." },
                    "collisions": { "type": "array", "description": "Ranked pairwise similarity records." }
                },
                "required": ["tool_count", "collision_count", "shadowing_count", "collisions"]
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "benchmark_tool_routing",
            "title": "Benchmark Tool Selection Routing",
            "description": "Evaluates a query-to-expected-tool test suite against an MCP catalog using Okapi BM25, TF-IDF, or Reciprocal Rank Fusion hybrid ranking and returns Top-1 accuracy, Recall@k, MRR, NDCG@k, and confusion pairs. Use this when verifying whether description edits improve tool retrieval; for static schema and prose checks use audit_mcp_tools instead. Runs locally in memory without network access.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "catalog_json": {
                        "type": "string",
                        "description": "Serialized JSON string of the MCP tool catalog to index and search."
                    },
                    "eval_suite_json": {
                        "type": "string",
                        "description": "Serialized JSON array or {\"cases\":[...]} object of query-to-expected_tool evaluation cases."
                    },
                    "ranker": {
                        "type": "string",
                        "enum": ["bm25", "tfidf", "hybrid"],
                        "description": "Ranking algorithm to benchmark. Defaults to \"bm25\"."
                    },
                    "top_k": {
                        "type": "integer",
                        "description": "Number of ranked candidate tools considered for Recall@k and failure lists. Defaults to 3."
                    }
                },
                "required": ["catalog_json", "eval_suite_json"]
            },
            "outputSchema": {
                "type": "object",
                "properties": {
                    "total_cases": { "type": "integer", "description": "Number of evaluated query cases." },
                    "top1_accuracy": { "type": "number", "description": "Fraction of queries ranked #1 correctly." },
                    "recall_at_k": { "type": "number", "description": "Fraction of queries matching within top_k." },
                    "mrr": { "type": "number", "description": "Mean Reciprocal Rank across all cases." },
                    "ndcg_at_k": { "type": "number", "description": "Normalized Discounted Cumulative Gain at top_k." },
                    "confusion_matrix": { "type": "array", "description": "Aggregated expected-vs-predicted misrouting counts." },
                    "failures": { "type": "array", "description": "Per-case details for all Top-1 misses." }
                },
                "required": ["total_cases", "top1_accuracy", "recall_at_k", "mrr"]
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "get_vol_rule_catalog",
            "title": "List VOL001-VOL024 Audit Rules",
            "description": "Returns the static specification for all 24 built-in VOL001-VOL024 rules, including rule codes, dimensions, default severities, and remediation patterns. Use this when explaining a finding code or configuring disabled rules; to run an audit on tools use audit_mcp_tools instead. Purely local metadata lookup with no side effects.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dimension_filter": {
                        "type": "string",
                        "enum": [
                            "purpose_clarity",
                            "usage_guidelines",
                            "behavioral_transparency",
                            "parameter_semantics",
                            "conciseness",
                            "contextual_completeness"
                        ],
                        "description": "Optional quality dimension filter to return only rules belonging to one rubric category."
                    }
                }
            },
            "outputSchema": {
                "type": "object",
                "properties": {
                    "rule_count": { "type": "integer", "description": "Number of returned rule specifications." },
                    "rules": { "type": "array", "description": "Rule metadata objects containing code, slug, dimension, default_severity, summary, and remediation." }
                },
                "required": ["rule_count", "rules"]
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
    ]
}

fn handle_tool_call(id_val: Value, params: &Value) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let outcome: Result<Value, String> = match name {
        "audit_mcp_tools" => exec_audit(&args),
        "compose_mcp_catalogs" => exec_compose(&args),
        "generate_repair_plan" => exec_repair_plan(&args),
        "suggest_tool_patches" => exec_patches(&args),
        "detect_tool_collisions" => exec_collisions(&args),
        "benchmark_tool_routing" => exec_benchmark(&args),
        "get_vol_rule_catalog" => exec_rules(&args),
        // Unknown tools are protocol errors (-32602), not tool execution errors.
        _ => {
            return json!({
                "jsonrpc": "2.0",
                "id": id_val,
                "error": { "code": -32602, "message": format!("Unknown tool: {name}") }
            })
        }
    };

    match outcome {
        Ok(structured) => {
            let text =
                serde_json::to_string_pretty(&structured).unwrap_or_else(|_| "{}".to_string());
            json!({
                "jsonrpc": "2.0",
                "id": id_val,
                "result": {
                    "content": [{ "type": "text", "text": text }],
                    "structuredContent": structured,
                    "isError": false
                }
            })
        }
        Err(msg) => json!({
            "jsonrpc": "2.0",
            "id": id_val,
            "result": {
                "content": [{ "type": "text", "text": msg }],
                "isError": true
            }
        }),
    }
}

fn parse_threshold_arg(args: &Value, name: &str) -> Result<Option<f32>, String> {
    let Some(raw) = args.get(name) else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let val = raw
        .as_f64()
        .ok_or_else(|| format!("`{name}` must be a number between 0.0 and 1.0"))?;
    if !(0.0..=1.0).contains(&val) {
        return Err(format!("`{name}` must be between 0.0 and 1.0, got {val}"));
    }
    Ok(Some(val as f32))
}

fn exec_audit(args: &Value) -> Result<Value, String> {
    let catalog_json = args
        .get("catalog_json")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required string argument `catalog_json`".to_string())?;
    let catalog = Catalog::from_mcp_json(catalog_json).map_err(|e| e.to_string())?;

    let mut cfg = AuditConfig::default();
    if let Some(t) = parse_threshold_arg(args, "collision_threshold")? {
        cfg.collision_threshold = t;
    }
    if let Some(m) = args.get("max_tool_tokens").and_then(Value::as_u64) {
        cfg.max_tool_tokens = m as usize;
    }
    if let Some(sev) = args.get("fail_on").and_then(Value::as_str) {
        cfg.fail_on = match sev {
            "error" => Some(Severity::Error),
            "warn" => Some(Severity::Warn),
            "info" => Some(Severity::Info),
            "none" => None,
            other => return Err(format!("invalid fail_on value: {other}")),
        };
    }

    let report = Auditor::new(cfg).audit(&catalog);
    serde_json::to_value(report).map_err(|e| e.to_string())
}

fn exec_compose(args: &Value) -> Result<Value, String> {
    let servers_json = args
        .get("servers_json")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required string argument `servers_json`".to_string())?;
    let parsed: Value = serde_json::from_str(servers_json).map_err(|e| e.to_string())?;
    let obj = parsed.as_object().ok_or_else(|| {
        "`servers_json` must be a JSON object mapping server_name -> tools catalog".to_string()
    })?;

    let mut servers = Vec::with_capacity(obj.len());
    for (srv_name, val) in obj {
        let raw = serde_json::to_string(val).map_err(|e| e.to_string())?;
        let cat = Catalog::from_mcp_json(&raw)
            .map_err(|e| format!("invalid catalog for server '{srv_name}': {e}"))?;
        servers.push((srv_name.clone(), cat));
    }

    let mut cfg = AuditConfig::default();
    if let Some(m) = args.get("max_catalog_tokens").and_then(Value::as_u64) {
        cfg.max_catalog_tokens = m as usize;
    }
    let report = compose_catalogs(&servers, &cfg);
    serde_json::to_value(report).map_err(|e| e.to_string())
}

fn exec_repair_plan(args: &Value) -> Result<Value, String> {
    let catalog_json = args
        .get("catalog_json")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required string argument `catalog_json`".to_string())?;
    let catalog = Catalog::from_mcp_json(catalog_json).map_err(|e| e.to_string())?;

    let mut cfg = AuditConfig::default();
    if let Some(m) = args.get("max_tool_tokens").and_then(Value::as_u64) {
        cfg.max_tool_tokens = m as usize;
    }
    let plan = Auditor::new(cfg).audit(&catalog).to_repair_plan();
    serde_json::to_value(plan).map_err(|e| e.to_string())
}

fn exec_patches(args: &Value) -> Result<Value, String> {
    let catalog_json = args
        .get("catalog_json")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required string argument `catalog_json`".to_string())?;
    let catalog = Catalog::from_mcp_json(catalog_json).map_err(|e| e.to_string())?;
    let report = Auditor::default().audit(&catalog);
    let patch_set = suggest_patches(&catalog, &report);
    serde_json::to_value(patch_set).map_err(|e| e.to_string())
}

fn exec_collisions(args: &Value) -> Result<Value, String> {
    let catalog_json = args
        .get("catalog_json")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required string argument `catalog_json`".to_string())?;
    let catalog = Catalog::from_mcp_json(catalog_json).map_err(|e| e.to_string())?;
    let min_sim = parse_threshold_arg(args, "min_similarity")?.unwrap_or(0.50);

    let cfg = AuditConfig {
        sibling_disambiguation_threshold: min_sim,
        ..AuditConfig::default()
    };
    let collision_threshold = cfg.collision_threshold;
    let report = Auditor::new(cfg).audit(&catalog);
    let collisions: Vec<_> = report
        .collisions
        .into_iter()
        .filter(|p| p.score >= min_sim)
        .collect();
    let collision_count = collisions
        .iter()
        .filter(|p| p.tool_a == p.tool_b || p.score >= collision_threshold)
        .count();
    let shadowing_count = collisions.iter().filter(|p| p.shadowing_risk).count();

    Ok(json!({
        "tool_count": report.summary.tool_count,
        "collision_count": collision_count,
        "shadowing_count": shadowing_count,
        "collisions": collisions,
    }))
}

fn exec_benchmark(args: &Value) -> Result<Value, String> {
    let catalog_json = args
        .get("catalog_json")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required string argument `catalog_json`".to_string())?;
    let suite_json = args
        .get("eval_suite_json")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required string argument `eval_suite_json`".to_string())?;
    let top_k = args.get("top_k").and_then(Value::as_u64).unwrap_or(3) as usize;
    let ranker_name = args.get("ranker").and_then(Value::as_str).unwrap_or("bm25");

    let catalog = Catalog::from_mcp_json(catalog_json).map_err(|e| e.to_string())?;
    let suite = EvalSuite::from_json(suite_json).map_err(|e| e.to_string())?;
    let ranker: Box<dyn Ranker> = match ranker_name {
        "bm25" => Box::new(Bm25Index::build(&catalog)),
        "tfidf" => Box::new(TfIdfRanker::default()),
        "hybrid" => Box::new(HybridRanker::default()),
        other => {
            return Err(format!(
                "invalid ranker '{other}': expected bm25, tfidf, or hybrid"
            ))
        }
    };

    let report = suite.run(&catalog, ranker.as_ref(), top_k);
    serde_json::to_value(report).map_err(|e| e.to_string())
}

fn exec_rules(args: &Value) -> Result<Value, String> {
    let filter = args.get("dimension_filter").and_then(Value::as_str);
    let rules: Vec<_> = all_rules()
        .into_iter()
        .filter(|r| filter.is_none_or(|f| r.dimension.as_str() == f))
        .collect();
    Ok(json!({
        "rule_count": rules.len(),
        "rules": rules,
    }))
}

fn write_json(out: &mut impl Write, payload: &Value) -> Result<(), String> {
    let line = serde_json::to_string(payload).map_err(|e| e.to_string())?;
    writeln!(out, "{line}").map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negotiates_supported_protocol_versions_and_falls_back_to_latest() {
        assert_eq!(negotiate_protocol_version(Some("2025-06-18")), "2025-06-18");
        assert_eq!(negotiate_protocol_version(Some("2024-11-05")), "2024-11-05");
        assert_eq!(negotiate_protocol_version(Some("1999-01-01")), "2025-11-25");
        assert_eq!(negotiate_protocol_version(None), "2025-11-25");
    }

    #[test]
    fn f16_detect_tool_collisions_filters_by_min_similarity_and_validates_thresholds() {
        let catalog = json!({
            "tools": [
                {
                    "name": "search_docs",
                    "description": "Searches project documentation pages and returns matching markdown snippets.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "query": { "type": "string", "description": "Search text." },
                            "limit": { "type": "integer", "description": "Max snippets." }
                        }
                    }
                },
                {
                    "name": "find_documents",
                    "description": "Finds technical reference documentation pages and returns ranked wiki excerpts.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "query": { "type": "string", "description": "Search text." },
                            "limit": { "type": "integer", "description": "Max snippets." }
                        }
                    }
                },
                {
                    "name": "list_players",
                    "description": "Returns all players in the league roster without filtering.",
                    "inputSchema": { "type": "object", "properties": {} }
                },
                {
                    "name": "query_players_filtered",
                    "description": "Queries players in the league roster filtered by team, role, season, and active status.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "team": { "type": "string", "description": "Team code." },
                            "role": { "type": "string", "enum": ["forward", "guard", "center"], "description": "Position." },
                            "season": { "type": "integer", "description": "Season year." },
                            "active_only": { "type": "boolean", "description": "Only active players." }
                        },
                        "required": ["team", "season"]
                    }
                }
            ]
        })
        .to_string();

        let high = exec_collisions(&json!({
            "catalog_json": catalog,
            "min_similarity": 0.90
        }))
        .unwrap();
        assert_eq!(high["collisions"].as_array().unwrap().len(), 0, "{high}");
        assert_eq!(high["collision_count"], 0, "{high}");
        assert_eq!(high["shadowing_count"], 0, "{high}");

        // Guard: lowering `min_similarity` back to 0.50 still returns the ~0.75 doc pair.
        let mid = exec_collisions(&json!({
            "catalog_json": catalog,
            "min_similarity": 0.50
        }))
        .unwrap();
        assert!(
            mid["collisions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["tool_a"] == "find_documents" && p["tool_b"] == "search_docs"),
            "{mid}"
        );

        // Threshold validation in `audit_mcp_tools` and `detect_tool_collisions`.
        for bad in [json!(1.5), json!(-0.1), json!("0.5")] {
            assert!(
                exec_audit(&json!({
                    "catalog_json": catalog,
                    "collision_threshold": bad
                }))
                .is_err(),
                "exec_audit accepted invalid collision_threshold {bad}"
            );
            assert!(
                exec_collisions(&json!({
                    "catalog_json": catalog,
                    "min_similarity": bad
                }))
                .is_err(),
                "exec_collisions accepted invalid min_similarity {bad}"
            );
        }

        // Guard: boundary values 0.0 and 1.0 are valid.
        for ok in [0.0, 1.0] {
            assert!(exec_audit(&json!({
                "catalog_json": catalog,
                "collision_threshold": ok
            }))
            .is_ok());
            assert!(exec_collisions(&json!({
                "catalog_json": catalog,
                "min_similarity": ok
            }))
            .is_ok());
        }
    }
}
