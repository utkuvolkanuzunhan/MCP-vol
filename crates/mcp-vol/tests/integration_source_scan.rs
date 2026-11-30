//! Static source scan against excerpts of real MCP servers (`tests/fixtures/source_scan/`).
//!
//! Each fixture reproduces a false positive `mcp-vol scan` reported on the upstream code
//! (2026-11): the tests pin what the scanner must extract, and that the audit keeps the
//! true positives while dropping the false ones.

use std::collections::BTreeMap;
use std::path::PathBuf;

use mcp_vol::prelude::*;
use serde_json::Value;

fn fixture(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/source_scan")
        .join(rel)
}

fn scan(rel: &str) -> BTreeMap<String, ToolSpec> {
    scan_path(&fixture(rel))
        .expect("fixture scans")
        .tools
        .into_iter()
        .map(|t| (t.name.clone(), t))
        .collect()
}

fn audit(rel: &str) -> AuditReport {
    let report = scan_path(&fixture(rel)).expect("fixture scans");
    Auditor::default().audit(&report.to_catalog())
}

fn prop<'a>(tool: &'a ToolSpec, name: &str) -> &'a Value {
    tool.input_schema
        .get("properties")
        .and_then(|p| p.get(name))
        .unwrap_or_else(|| panic!("{} has no parameter {name}", tool.name))
}

fn desc<'a>(tool: &'a ToolSpec, name: &str) -> Option<&'a str> {
    prop(tool, name).get("description").and_then(Value::as_str)
}

fn codes_for<'a>(report: &'a AuditReport, tool: &str) -> Vec<&'a str> {
    report
        .findings
        .iter()
        .filter(|f| f.tool == tool)
        .map(|f| f.code.as_str())
        .collect()
}

fn sorted(mut v: Vec<&str>) -> Vec<&str> {
    v.sort_unstable();
    v
}

// ---------------------------------------------------------------------------
// Python: modelcontextprotocol/servers `git` and `time`
// ---------------------------------------------------------------------------

#[test]
fn python_enum_names_constant_and_helper_annotations_resolve() {
    let tools = scan("python/git_server.py");
    assert_eq!(tools.len(), 14);
    // `name=GitTools.STATUS.value` resolves through the `str` enum.
    assert!(tools.contains_key("git_status"));
    assert!(tools.contains_key("git_remote"));

    // `annotations=READ_ONLY` (a module constant).
    let status = tools["git_status"].annotations.as_ref().expect("READ_ONLY");
    assert_eq!(status.read_only_hint, Some(true));
    assert_eq!(status.idempotent_hint, Some(true));
    // `annotations=writes(destructive=True, idempotent=True)` (a one-`return` helper).
    let reset = tools["git_reset"]
        .annotations
        .as_ref()
        .expect("writes(...)");
    assert_eq!(reset.read_only_hint, Some(false));
    assert_eq!(reset.destructive_hint, Some(true));
    assert_eq!(reset.idempotent_hint, Some(true));
    assert!(tools.values().all(|t| t.unresolved.is_empty()));
}

#[test]
fn python_parenthesized_multiline_descriptions_are_read() {
    let tools = scan("python/git_server.py");
    let log = tools["git_log"].description.as_deref().unwrap();
    assert!(log.starts_with("Shows the commit log, newest commit first. For the latest commits"));
    assert!(log.ends_with("because a range that holds no commits returns none."));
    assert!(tools["git_merge"]
        .description
        .as_deref()
        .unwrap()
        .contains("leaving the repository unchanged"));
    assert!(tools["git_remote"]
        .description
        .as_deref()
        .unwrap()
        .contains("shown as <redacted>"));
}

#[test]
fn python_multiline_annotated_field_descriptions_are_read() {
    let tools = scan("python/git_server.py");
    let log = &tools["git_log"];
    assert_eq!(
        desc(log, "max_count"),
        Some("Maximum number of commits to show. Must be at least 1.")
    );
    // f-string joined with a module constant.
    let start = desc(log, "start_timestamp").unwrap();
    assert!(start.starts_with("Optional: only show commits at or after this time. Omit for no lower bound. Accepts: ISO 8601"));
    assert_eq!(log.required_parameters(), vec!["repo_path"]);
    assert_eq!(
        desc(&tools["git_merge"], "source_branch"),
        Some("Branch, tag or commit to merge into the current branch")
    );
    assert_eq!(
        prop(&tools["git_merge"], "fast_forward_only")["type"],
        "boolean"
    );
}

#[test]
fn python_git_audit_keeps_true_positives_only() {
    let report = audit("python/git_server.py");
    let codes: Vec<&str> = report.findings.iter().map(|f| f.code.as_str()).collect();
    assert!(
        !codes.contains(&"VOL001"),
        "parenthesized descriptions are not empty"
    );
    assert!(
        !codes.contains(&"VOL007"),
        "READ_ONLY / writes(...) are annotations"
    );
    // Real: 21 parameters across 12 tools have no description (reported upstream).
    let undocumented: usize = report
        .findings
        .iter()
        .filter(|f| f.code == "VOL009")
        .map(|f| {
            f.evidence["undocumented_parameters"]
                .as_array()
                .unwrap()
                .len()
        })
        .sum();
    assert_eq!(undocumented, 21);
    let log_vol009 = report
        .findings
        .iter()
        .find(|f| f.code == "VOL009" && f.tool == "git_log")
        .unwrap();
    assert_eq!(
        log_vol009.evidence["undocumented_parameters"],
        serde_json::json!(["repo_path"])
    );
    // Real: `branch_type` takes only local/remote/all but is a free string.
    assert!(codes_for(&report, "git_branch").contains(&"VOL010"));
    // The location points at the decorator line.
    let loc = log_vol009.source_location.as_ref().unwrap();
    assert!(loc.file.ends_with("git_server.py"));
    let src = std::fs::read_to_string(fixture("python/git_server.py")).unwrap();
    let line = src.lines().nth(loc.line - 1).unwrap();
    assert_eq!(line.trim(), "@server.tool(");
    let next = src.lines().nth(loc.line).unwrap();
    assert_eq!(next.trim(), "name=GitTools.LOG.value,");
}

#[test]
fn python_comments_inside_signatures_are_not_parameters() {
    let tools = scan("python/time_server.py");
    assert_eq!(tools.len(), 3);
    let convert = &tools["convert_time"];
    assert_eq!(
        sorted(convert.parameter_names()),
        vec!["source_timezone", "target_timezone", "time"]
    );
    assert_eq!(convert.required_parameters(), vec!["time"]);
    assert!(desc(convert, "source_timezone")
        .unwrap()
        .starts_with("Source IANA timezone name"));
    let ago = &tools["get_time_ago"];
    assert_eq!(prop(ago, "days_ago")["type"], "integer");
    assert!(ago
        .description
        .as_deref()
        .unwrap()
        .starts_with("Get the time a given number of days"));

    let report = audit("python/time_server.py");
    for code in ["VOL001", "VOL007", "VOL009", "VOL010", "VOL011"] {
        assert!(
            report.findings.iter().all(|f| f.code != code),
            "{code}: {:?}",
            report.findings
        );
    }
}

#[test]
fn python_literal_and_enum_types_become_json_schema_enums() {
    let src = r#"
from enum import Enum

class Format(str, Enum):
    JSON = "json"
    TEXT = "text"

@mcp.tool(
    annotations={"readOnlyHint": True},
)
def export_report(
    mode: Literal["fast", "full"],  # a comment, with: punctuation
    output_format: Format = Format.JSON,
    note: str = Field(description=helper()),
) -> str:
    '''Exports the latest report in the requested format.'''
"#;
    let tools = scan_source_str("server.py", src, SourceLanguage::Python);
    assert_eq!(tools.len(), 1);
    let t = &tools[0];
    assert_eq!(prop(t, "mode")["enum"], serde_json::json!(["fast", "full"]));
    assert_eq!(
        prop(t, "output_format")["enum"],
        serde_json::json!(["json", "text"])
    );
    // `Field(...)` without a default leaves `note` required, as in pydantic.
    assert_eq!(t.required_parameters(), vec!["mode", "note"]);
    // `Field(description=helper())` is declared but not static.
    assert!(t.is_unresolved("/inputSchema/properties/note/description"));
    let report = Auditor::default().audit(&Catalog::new(tools));
    assert!(report.findings.iter().all(|f| f.code != "VOL010"));
    let vol009 = report.findings.iter().find(|f| f.code == "VOL009").unwrap();
    assert_eq!(
        vol009.evidence["undocumented_parameters"],
        serde_json::json!(["mode", "output_format"])
    );
}

// ---------------------------------------------------------------------------
// TypeScript: exa, memory, desktop-commander, tavily, firecrawl
// ---------------------------------------------------------------------------

#[test]
fn ts_description_built_by_a_function_is_read() {
    let tools = scan("typescript/exa");
    let d = tools["agent_run"].description.as_deref().unwrap();
    assert!(d.starts_with("Start or resume an Exa Agent run for multi-step research"));
    assert!(d.ends_with("An interrupted tool call is not an explicit cancellation request."));
    assert_eq!(tools["agent_run"].title.as_deref(), Some("Run Exa Agent"));
}

#[test]
fn ts_annotations_object_is_not_read_as_parameters() {
    let tools = scan("typescript/exa");
    let agent = &tools["agent_run"];
    assert_eq!(
        sorted(agent.parameter_names()),
        vec![
            "budget",
            "dataSources",
            "effort",
            "input",
            "outputSchema",
            "previousRunId",
            "query",
            "runId",
            "systemPrompt"
        ]
    );
    assert!(agent.required_parameters().is_empty());
    assert_eq!(
        agent.annotations.as_ref().unwrap().read_only_hint,
        Some(true)
    );
    // `effort: effortSchema.optional().describe(...)` follows the const to its z.enum.
    assert_eq!(prop(agent, "effort")["enum"].as_array().unwrap().len(), 7);
    // Nested object fields keep their descriptions.
    let budget = prop(agent, "budget");
    assert!(budget["properties"]["maxCostDollars"]["description"]
        .as_str()
        .unwrap()
        .starts_with("Maximum spend for the run"));
}

#[test]
fn ts_positional_annotations_helper_describes_and_imported_enums_resolve() {
    let tools = scan("typescript/exa");
    let adv = &tools["web_search_advanced_exa"];
    // `server.tool(name, description, shape, annotations, cb)`: the 4th argument.
    let ann = adv.annotations.as_ref().expect("positional annotations");
    assert_eq!(ann.read_only_hint, Some(true));
    assert_eq!(ann.idempotent_hint, Some(true));
    // `z.enum(SEARCH_TYPES)` with SEARCH_TYPES imported from searchType.ts.
    assert_eq!(
        prop(adv, "type")["enum"],
        serde_json::json!(["auto", "lite", "fast", "instant"])
    );
    // `.describe()` on a helper imported from validation.ts, and a ternary argument.
    assert!(desc(adv, "numResults")
        .unwrap()
        .starts_with("Number of results"));
    assert!(desc(adv, "highlightsMaxCharacters").is_some());
    assert_eq!(prop(adv, "numResults")["type"], "number");
    assert_eq!(adv.required_parameters(), vec!["query"]);
    assert_eq!(adv.parameter_names().len(), 28);
}

#[test]
fn ts_exa_audit_keeps_true_positives_only() {
    let report = audit("typescript/exa");
    for code in ["VOL001", "VOL007"] {
        assert!(report.findings.iter().all(|f| f.code != code), "{code}");
    }
    // Real: `input` is the one agent_run parameter without a description.
    let vol009: Vec<&Finding> = report
        .findings
        .iter()
        .filter(|f| f.code == "VOL009")
        .collect();
    assert_eq!(vol009.len(), 1);
    assert_eq!(
        vol009[0].evidence["undocumented_parameters"],
        serde_json::json!(["input"])
    );
    assert!(!codes_for(&report, "web_search_advanced_exa").contains(&"VOL010"));
}

#[test]
fn ts_shared_zod_constants_carry_their_describe() {
    let tools = scan("typescript/memory");
    assert_eq!(tools.len(), 2);
    for name in ["read_graph", "search_nodes"] {
        assert!(desc(&tools[name], "observationLimit")
            .unwrap()
            .starts_with("Return at most this many observations per entity"));
        assert_eq!(prop(&tools[name], "observationLimit")["type"], "integer");
    }
    assert_eq!(tools["search_nodes"].required_parameters(), vec!["query"]);
    let report = audit("typescript/memory");
    assert!(report.findings.is_empty(), "{:?}", report.findings);
}

#[test]
fn ts_raw_list_tools_handler_with_zod_to_json_schema_is_found() {
    let tools = scan("typescript/desktop-commander");
    assert_eq!(
        tools.keys().map(String::as_str).collect::<Vec<_>>(),
        vec!["get_config", "set_config_value", "start_search"]
    );
    let search = &tools["start_search"];
    // `wholeNumber(...)` is a file-private helper in tools/schemas.ts.
    assert_eq!(prop(search, "contextLines")["type"], "integer");
    assert_eq!(
        prop(search, "origin")["enum"],
        serde_json::json!(["ui", "llm"])
    );
    assert_eq!(
        sorted(search.required_parameters()),
        vec!["path", "pattern"]
    );
    assert!(search.unresolved.is_empty());
    // Template description with `${CMD_PREFIX_DESCRIPTION}` interpolated.
    assert!(tools["get_config"]
        .description
        .as_deref()
        .unwrap()
        .contains("This command can be referenced as \"DC: ...\""));
    assert_eq!(
        tools["get_config"]
            .annotations
            .as_ref()
            .unwrap()
            .title
            .as_deref(),
        Some("Get Configuration")
    );

    // Real: none of these parameters has a `.describe()`.
    let report = audit("typescript/desktop-commander");
    assert_eq!(
        report
            .findings
            .iter()
            .filter(|f| f.code == "VOL009")
            .count(),
        3
    );
    // "find TODO comments" in a search tool's examples is not a placeholder.
    assert!(report.findings.iter().all(|f| f.code != "VOL022"));
}

#[test]
fn ts_json_schema_literal_tool_array_is_found() {
    let tools = scan("typescript/tavily");
    let t = &tools["tavily_search"];
    assert_eq!(t.parameter_names().len(), 15);
    assert_eq!(
        prop(t, "topic")["enum"],
        serde_json::json!(["general", "news"])
    );
    assert_eq!(prop(t, "max_results")["maximum"], 20);
    assert_eq!(t.required_parameters(), vec!["query"]);
    // Real: tavily declares no annotations.
    assert!(codes_for(&audit("typescript/tavily"), "tavily_search").contains(&"VOL007"));
}

#[test]
fn ts_fastmcp_add_tool_and_unknown_helpers() {
    let tools = scan("typescript/firecrawl");
    let map = &tools["firecrawl_map"];
    assert!(map
        .description
        .as_deref()
        .unwrap()
        .contains("Enumerate URLs indexed"));
    assert_eq!(map.annotations.as_ref().unwrap().read_only_hint, Some(true));
    assert_eq!(prop(map, "sitemap")["enum"].as_array().unwrap().len(), 3);
    // `url: httpUrl()` comes from an unscanned module: unknown, not undocumented.
    assert!(map.is_unresolved("/inputSchema/properties/url/description"));
    let report = audit("typescript/firecrawl");
    let vol009 = report.findings.iter().find(|f| f.code == "VOL009").unwrap();
    let params = vol009.evidence["undocumented_parameters"]
        .as_array()
        .unwrap();
    assert_eq!(params.len(), 5);
    assert!(!params.contains(&Value::String("url".into())));
}

#[test]
fn ts_comments_and_regex_literals_do_not_confuse_the_scanner() {
    let src = r#"
// server.tool("ghost", "Commented out.", {}, async () => ({}));
/* server.registerTool("ghost2", { description: "Also commented out." }, cb); */
server.registerTool(
  "find_ids",
  {
    description: "Finds record IDs matching a prefix; returns at most 50 IDs.", // trailing ' quote
    inputSchema: {
      prefix: z.string().regex(/^[a-z"']+$/).describe("Lowercase ID prefix."),
    },
    annotations: { readOnlyHint: true },
  },
  async () => ({}),
);
"#;
    let tools = scan_source_str("src/ids.ts", src, SourceLanguage::TypeScript);
    assert_eq!(tools.len(), 1);
    let t = &tools[0];
    assert_eq!(t.name, "find_ids");
    assert_eq!(desc(t, "prefix"), Some("Lowercase ID prefix."));
    assert!(prop(t, "prefix").get("pattern").is_some());
    assert_eq!(t.source_location.as_ref().unwrap().line, 4);
}

#[test]
fn ts_unknown_description_and_annotations_are_unresolved_not_missing() {
    let src = r#"
import { describeTool, ANNOTATIONS } from "@acme/shared";
server.registerTool(
  "sync_inventory",
  {
    description: describeTool("sync_inventory"),
    inputSchema: { sku: z.string().describe("Stock keeping unit.") },
    annotations: ANNOTATIONS.write,
  },
  async () => ({}),
);
"#;
    let tools = scan_source_str("src/inv.ts", src, SourceLanguage::TypeScript);
    let t = &tools[0];
    assert!(t.description.is_none());
    assert!(t.is_unresolved("/description"));
    assert!(t.is_unresolved("/annotations"));
    let report = Auditor::default().audit(&Catalog::new(tools.clone()));
    assert!(report
        .findings
        .iter()
        .all(|f| !matches!(f.code.as_str(), "VOL001" | "VOL007")));
}

// ---------------------------------------------------------------------------
// Model and rule behaviour
// ---------------------------------------------------------------------------

#[test]
fn unresolved_pointers_do_not_change_the_wire_fingerprint() {
    let schema = serde_json::json!({"type": "object"})
        .as_object()
        .unwrap()
        .clone();
    let plain = ToolSpec::new("get_x", Some("Reads x."), schema.clone());
    let marked = plain.clone().with_unresolved("/annotations");
    assert_eq!(plain.fingerprint(), marked.fingerprint());
    assert_eq!(
        plain.estimated_total_tokens(),
        marked.estimated_total_tokens()
    );
    assert!(marked.is_unresolved("/annotations/readOnlyHint"));
    assert!(!marked.is_unresolved("/annotationsX"));
    // Live catalogs (no `unresolved`) serialize as before.
    let json = serde_json::to_value(&plain).unwrap();
    assert!(json.get("unresolved").is_none());
}

#[test]
fn read_only_tool_listing_what_it_does_not_modify_is_not_a_contradiction() {
    // github-mcp-server `find_duplicate` (pkg/github/__toolsnaps__, 2026-11).
    let schema = serde_json::json!({"type": "object"})
        .as_object()
        .unwrap()
        .clone();
    let tool = ToolSpec::new(
        "find_duplicate",
        Some("Find likely duplicate issues for an existing issue in a GitHub repository. This is a read-only search scoped to the source issue's repository: it returns ranked candidate issues with a similarity score and confidence, and does not close, link, comment on, or otherwise modify any issue."),
        schema,
    )
    .with_annotations(ToolHints {
        title: Some("Find duplicate issues".into()),
        read_only_hint: Some(true),
        destructive_hint: None,
        idempotent_hint: Some(false),
        open_world_hint: None,
    });
    let report = Auditor::default().audit(&Catalog::new(vec![tool]));
    assert!(
        report.findings.iter().all(|f| f.code != "VOL006"),
        "{:?}",
        report.findings
    );
}
