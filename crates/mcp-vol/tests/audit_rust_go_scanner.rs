use std::collections::BTreeMap;

use mcp_vol::prelude::*;
use serde_json::{json, Value};

fn by_name(tools: &[ToolSpec]) -> BTreeMap<&str, &ToolSpec> {
    tools.iter().map(|t| (t.name.as_str(), t)).collect()
}

#[test]
fn f01_rust_structs_with_apostrophes_and_lifetimes_do_not_drop_fields_or_later_structs() {
    let src = r##"
struct First<'a> {
    /// User's query string.
    pub q: &'a str,
}

struct Second {
    #[schemars(description = r#"Target "owner/repo" slug."#)]
    pub slug: String,
    pub repo: String,
}

#[tool(description = "Runs the first query and returns matching records.")]
async fn run_first<'a>(Parameters(p): Parameters<First<'a>>) -> String {
    let _ = p;
    String::new()
}

#[tool(description = "Inspects the second repository and returns metadata.")]
async fn run_second(Parameters(p): Parameters<Second>) -> String {
    let _ = p;
    String::new()
}
"##;
    let tools = scan_source_str("src/tools.rs", src, SourceLanguage::Rust);
    let map = by_name(&tools);
    assert_eq!(map.len(), 2);

    let first_props = map["run_first"]
        .schema_properties()
        .expect("First struct parameters");
    assert_eq!(first_props["q"]["description"], "User's query string.");
    assert_eq!(first_props["q"]["type"], "string");

    let second_props = map["run_second"]
        .schema_properties()
        .expect("Second struct parameters");
    assert_eq!(
        second_props["slug"]["description"],
        "Target \"owner/repo\" slug."
    );
    assert!(second_props.contains_key("repo"));

    let report = Auditor::default().audit(&Catalog::new(tools));
    let vol009 = report
        .findings
        .iter()
        .find(|f| f.code == "VOL009" && f.tool == "run_second")
        .expect("undocumented `repo` must trigger VOL009");
    assert_eq!(vol009.evidence["undocumented_parameters"], json!(["repo"]));
}

#[test]
fn f01_guard_commented_and_unit_rust_structs_are_not_parsed_as_schemas() {
    let src = r#"
// struct FakeInput { pub ghost: String }
const EXAMPLE: &str = "struct StringInput { pub fake: String }";
struct Marker;
struct RealInput {
    /// Concrete item identifier.
    pub item_id: String,
}

#[tool(description = "Loads a real item by identifier and returns JSON.")]
async fn get_real(Parameters(p): Parameters<RealInput>) -> String {
    let _ = p;
    String::new()
}

#[tool(description = "Uses a commented-out struct name.")]
async fn use_fake(Parameters(p): Parameters<FakeInput>) -> String {
    let _ = p;
    String::new()
}
"#;
    let tools = scan_source_str("src/tools.rs", src, SourceLanguage::Rust);
    let map = by_name(&tools);
    let real_props = map["get_real"]
        .schema_properties()
        .expect("RealInput parameters");
    assert_eq!(
        real_props["item_id"]["description"],
        "Concrete item identifier."
    );
    assert!(map["use_fake"].schema_properties().is_none());
}

#[test]
fn f02_go_backtick_inside_string_or_rune_does_not_swallow_following_consts() {
    let cases = [
        r#"package main

const bt = "`"
const ToolName = "list_items"
const ToolDesc = "Lists stored items and returns JSON."

var t = mcp.NewTool(ToolName, mcp.WithDescription(ToolDesc))
"#,
        r#"package main

var runeBt = '`'
const ToolName = "list_items"
const ToolDesc = "Lists stored items and returns JSON."

var t = mcp.NewTool(ToolName, mcp.WithDescription(ToolDesc))
"#,
    ];

    for src in cases {
        let tools = scan_source_str("main.go", src, SourceLanguage::Go);
        assert_eq!(tools.len(), 1, "tool dropped for:\n{src}");
        assert_eq!(tools[0].name, "list_items");
        assert_eq!(
            tools[0].description.as_deref(),
            Some("Lists stored items and returns JSON.")
        );
    }
}

#[test]
fn f02_guard_go_multiline_raw_string_const_with_quotes_still_resolves() {
    let src = "package main\n\nconst escaped = \"\\\"`\"\nconst longDesc = `Reads \"quoted\" records.\nReturns JSON.`\n\nvar t = mcp.NewTool(\"read_records\", mcp.WithDescription(longDesc))\n";
    let tools = scan_source_str("main.go", src, SourceLanguage::Go);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "read_records");
    assert_eq!(
        tools[0].description.as_deref(),
        Some("Reads \"quoted\" records.\nReturns JSON.")
    );
}

#[test]
fn f03_go_general_string_calls_do_not_return_last_argument_literal() {
    let src = r#"package main

const envDesc = os.Getenv("TOOL_DESC")

func register() {
    _ = mcp.NewTool("search_logs", mcp.WithDescription(strings.Join(parts, "\n")))
    _ = mcp.NewTool("read_env", mcp.WithDescription(envDesc))
    _ = mcp.NewTool(strings.TrimPrefix(rawName, "v1_"), mcp.WithDescription("Dynamic name tool."))
}
"#;
    let tools = scan_source_str("main.go", src, SourceLanguage::Go);
    let map = by_name(&tools);
    assert_eq!(
        map.keys().copied().collect::<Vec<_>>(),
        vec!["read_env", "search_logs"]
    );
    assert!(map["search_logs"].description.is_none());
    assert!(map["search_logs"].is_unresolved("/description"));
    assert!(map["read_env"].description.is_none());
    assert!(map["read_env"].is_unresolved("/description"));

    let report = Auditor::default().audit(&Catalog::new(tools));
    assert!(
        report.findings.iter().all(|f| f.code != "VOL001"),
        "{:?}",
        report.findings
    );
}

#[test]
fn f03_guard_go_allowlisted_passthrough_and_translation_calls_still_resolve() {
    let src = r#"package main

type ToolName string
const ListAlerts ToolName = "list_alerts"

func register(t func(string, string) string) {
    _ = mcp.NewTool(
        string(ListAlerts),
        mcp.WithDescription(strings.TrimSpace("  Lists open alerts and returns JSON.  ")),
    )
    _ = mcp.NewTool(
        "get_alert",
        mcp.WithDescription(t(
            "TOOL_GET_ALERT_DESC",
            "Fetches one alert by ID and returns JSON.",
        )),
    )
    _ = mcp.NewTool("key_only", mcp.WithDescription(t("TOOL_KEY_ONLY")))
}
"#;
    let tools = scan_source_str("main.go", src, SourceLanguage::Go);
    let map = by_name(&tools);
    assert_eq!(
        map["list_alerts"].description.as_deref(),
        Some("Lists open alerts and returns JSON.")
    );
    assert_eq!(
        map["get_alert"].description.as_deref(),
        Some("Fetches one alert by ID and returns JSON.")
    );
    assert!(map["key_only"].description.is_none());
    assert!(map["key_only"].is_unresolved("/description"));
}

#[test]
fn f07_go_raw_backtick_string_ending_with_backslash_keeps_following_options() {
    let src = r#"package main

var t = mcp.NewTool("match_path",
    mcp.WithDescription(`Matches Windows paths ending in \`),
    mcp.WithString("path", mcp.Required(), mcp.Description(`Directory ending in \`)),
    mcp.WithReadOnlyHintAnnotation(true),
)
"#;
    let tools = scan_source_str("main.go", src, SourceLanguage::Go);
    assert_eq!(tools.len(), 1);
    let tool = &tools[0];
    assert_eq!(tool.name, "match_path");
    assert_eq!(
        tool.description.as_deref(),
        Some(r"Matches Windows paths ending in \")
    );
    assert_eq!(tool.parameter_names(), vec!["path"]);
    assert_eq!(tool.required_parameters(), vec!["path"]);
    let props = tool.schema_properties().expect("path property");
    assert_eq!(props["path"]["description"], r"Directory ending in \");
    assert_eq!(
        tool.annotations.as_ref().and_then(|a| a.read_only_hint),
        Some(true)
    );
}

#[test]
fn f07_guard_ts_template_literal_escaped_backtick_still_honors_backslash() {
    let src = r#"
server.tool(
  "format_code",
  `Wraps code in \`backticks\` and ) parens.`,
  { code: z.string().describe("Source snippet.") },
  async () => ({}),
);
"#;
    let tools = scan_source_str("server.ts", src, SourceLanguage::TypeScript);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "format_code");
    assert_eq!(
        tools[0].description.as_deref(),
        Some("Wraps code in `backticks` and ) parens.")
    );
    assert_eq!(tools[0].parameter_names(), vec!["code"]);
}

#[test]
fn f08_go_with_string_enum_items_non_literal_omits_empty_enum() {
    let src = r#"package main

var t = mcp.NewTool("filter_logs",
    mcp.WithDescription("Filters log entries by severity level and returns JSON."),
    mcp.WithArray("levels",
        mcp.Description("Severity levels to include."),
        mcp.WithStringEnumItems([]string{pkg.Info, pkg.Warn}),
    ),
)
"#;
    let tools = scan_source_str("main.go", src, SourceLanguage::Go);
    assert_eq!(tools.len(), 1);
    let props = tools[0].schema_properties().expect("levels property");
    let items = props["levels"]["items"].as_object().expect("items object");
    assert_eq!(items.get("type").and_then(Value::as_str), Some("string"));
    assert!(
        items.get("enum").is_none(),
        "non-literal items must not emit empty enum: {items:?}"
    );

    let report = Auditor::default().audit(&Catalog::new(tools));
    assert!(
        report.findings.iter().all(|f| f.code != "VOL021"),
        "{:?}",
        report.findings
    );
}

#[test]
fn f08_guard_go_with_string_enum_items_literals_and_explicit_empty_slice() {
    let src = r#"package main

var good = mcp.NewTool("filter_logs",
    mcp.WithDescription("Filters log entries by severity level and returns JSON."),
    mcp.WithArray("levels",
        mcp.Description("Severity levels to include."),
        mcp.WithStringEnumItems([]string{"info", "warn",}),
    ),
)

var empty = mcp.NewTool("bad_filter",
    mcp.WithDescription("Filters log entries with an empty allowlist."),
    mcp.WithArray("levels",
        mcp.Description("Severity levels."),
        mcp.WithStringEnumItems([]string{}),
    ),
)
"#;
    let tools = scan_source_str("main.go", src, SourceLanguage::Go);
    let map = by_name(&tools);
    let good_props = map["filter_logs"].schema_properties().unwrap();
    assert_eq!(
        good_props["levels"]["items"]["enum"],
        json!(["info", "warn"])
    );

    let empty_props = map["bad_filter"].schema_properties().unwrap();
    assert_eq!(empty_props["levels"]["items"]["enum"], json!([]));
    let report = Auditor::default().audit(&Catalog::new(tools));
    assert!(report
        .findings
        .iter()
        .any(|f| f.code == "VOL021" && f.tool == "bad_filter"));
}

#[test]
fn f10_rust_tool_new_non_literal_description_is_unresolved_not_missing() {
    let src = r#"
const FETCH_DESC: &str = "Fetches one item by ID.";

fn tools() -> Vec<Tool> {
    vec![
        Tool::new("fetch_item", FETCH_DESC, json!({"type": "object"})),
        Tool::new("empty_desc", "", json!({"type": "object"})),
    ]
}
"#;
    let tools = scan_source_str("src/tools.rs", src, SourceLanguage::Rust);
    let map = by_name(&tools);
    assert!(map["fetch_item"].description.is_none());
    assert_eq!(
        map["fetch_item"].unresolved,
        vec!["/description".to_string()]
    );
    assert!(map["empty_desc"].unresolved.is_empty());

    let report = Auditor::default().audit(&Catalog::new(tools));
    assert!(report
        .findings
        .iter()
        .all(|f| !(f.code == "VOL001" && f.tool == "fetch_item")));
    assert!(report
        .findings
        .iter()
        .any(|f| f.code == "VOL001" && f.tool == "empty_desc"));
}

#[test]
fn f10_rust_comment_with_fn_and_multiline_attr_before_fn_keep_tool() {
    let src = r#"
impl Server {
    #[tool(description = "Reads runtime metrics and returns JSON.")]
    // internal fn note for maintainers
    #[allow(
        clippy::too_many_arguments,
        dead_code
    )]
    pub(crate) async fn read_metrics(&self) -> String {
        String::new()
    }
}
"#;
    let tools = scan_source_str("src/metrics.rs", src, SourceLanguage::Rust);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "read_metrics");
    assert_eq!(
        tools[0].description.as_deref(),
        Some("Reads runtime metrics and returns JSON.")
    );
}

#[test]
fn f10_guard_rust_tool_attr_before_non_fn_item_does_not_capture_later_fn() {
    let src = r#"
#[tool(description = "Stray attribute on a struct.")]
pub struct NotAFunction;

fn unrelated_helper() {}
"#;
    let tools = scan_source_str("src/tools.rs", src, SourceLanguage::Rust);
    assert!(
        tools.is_empty(),
        "stray #[tool] must not attach to a later fn: {tools:?}"
    );
}

#[test]
fn f10_o4_rust_crlf_line_continuation_matches_lf() {
    let lf = "#[tool(description = \"Searches the catalog and \\\n        returns products.\")]\nasync fn search_catalog() {}\n";
    let crlf = lf.replace('\n', "\r\n");

    let lf_tools = scan_source_str("src/tools.rs", lf, SourceLanguage::Rust);
    let crlf_tools = scan_source_str("src/tools.rs", &crlf, SourceLanguage::Rust);
    assert_eq!(lf_tools.len(), 1);
    assert_eq!(crlf_tools.len(), 1);
    assert_eq!(
        lf_tools[0].description.as_deref(),
        Some("Searches the catalog and returns products.")
    );
    assert_eq!(crlf_tools[0].description, lf_tools[0].description);
}

#[test]
fn f10_o4_guard_rust_escaped_r_escape_is_preserved() {
    let src = "#[tool(description = \"Line one\\r\\nLine two\")]\nasync fn crlf_literal() {}\n";
    let tools = scan_source_str("src/tools.rs", src, SourceLanguage::Rust);
    assert_eq!(tools.len(), 1);
    assert_eq!(
        tools[0].description.as_deref(),
        Some("Line one\r\nLine two")
    );
}
