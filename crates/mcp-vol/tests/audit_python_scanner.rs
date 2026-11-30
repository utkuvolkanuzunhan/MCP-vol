//! Regression and guard tests for Python source scanner audit findings
//! (Y1/F09, F06, F22, D6).

use std::collections::BTreeMap;
use std::path::PathBuf;

use mcp_vol::prelude::*;
use serde_json::{json, Value};

fn names(tools: &[ToolSpec]) -> Vec<&str> {
    let mut v: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    v.sort_unstable();
    v
}

fn by_name(tools: &[ToolSpec]) -> BTreeMap<&str, &ToolSpec> {
    tools.iter().map(|t| (t.name.as_str(), t)).collect()
}

fn sorted(mut v: Vec<&str>) -> Vec<&str> {
    v.sort_unstable();
    v
}

fn prop<'a>(tool: &'a ToolSpec, name: &str) -> &'a Value {
    tool.input_schema
        .get("properties")
        .and_then(|p| p.get(name))
        .unwrap_or_else(|| panic!("{} has no parameter {name}", tool.name))
}

#[test]
fn y1_factory_and_from_classmethod_servers_keep_tools() {
    let from_fastapi = r#"from fastmcp import FastMCP

mcp = FastMCP.from_fastapi(app)

@mcp.tool()
def ping() -> str:
    """Checks service health and returns pong."""
    return "pong"
"#;
    let from_openapi = r#"from fastmcp import FastMCP

mcp = FastMCP.from_openapi(spec, client)

@mcp.tool()
def list_pets() -> list[str]:
    """Lists pets from the upstream API."""
    return []
"#;
    let factory = r#"from mcp.server.fastmcp import FastMCP

mcp = build_server("weather")

@mcp.tool()
def get_forecast(city: str) -> str:
    """Returns the weather forecast for a city."""
    return ""
"#;
    let tools = scan_source_str("fastapi_srv.py", from_fastapi, SourceLanguage::Python);
    assert_eq!(names(&tools), vec!["ping"]);
    let tools = scan_source_str("openapi_srv.py", from_openapi, SourceLanguage::Python);
    assert_eq!(names(&tools), vec!["list_pets"]);
    let tools = scan_source_str("factory_srv.py", factory, SourceLanguage::Python);
    assert_eq!(names(&tools), vec!["get_forecast"]);
}

#[test]
fn f09_subclass_server_keeps_tools() {
    let src = r#"from mcp.server.fastmcp import FastMCP

class MyServer(FastMCP):
    pass

mcp = MyServer("demo")

@mcp.tool()
def ping() -> str:
    """Checks service health and returns pong."""
    return "pong"
"#;
    let tools = scan_source_str("sub.py", src, SourceLanguage::Python);
    assert_eq!(names(&tools), vec!["ping"]);
}

#[test]
fn f09_docstring_assignments_and_imports_do_not_shadow_symbols() {
    let demo_client_doc = r#""""Example:
mcp = DemoClient()
"""
from .server import mcp

@mcp.tool()
def ping() -> str:
    """Checks health."""
    return "ok"
"#;
    let tools = scan_source_str("doc_client.py", demo_client_doc, SourceLanguage::Python);
    assert_eq!(names(&tools), vec!["ping"]);

    let agent_doc = r#""""Comparison example:
from pydantic_ai import Agent
mcp = Agent("demo")
"""
from .server import mcp

@mcp.tool()
def ping() -> str:
    """Checks health."""
    return "ok"
"#;
    let tools = scan_source_str("doc_agent.py", agent_doc, SourceLanguage::Python);
    assert_eq!(names(&tools), vec!["ping"]);

    let const_doc = r#""""Example:
DESC = "placeholder from docstring"
"""
DESC = "Checks service health and returns status."

@mcp.tool(description=DESC)
def ping() -> str:
    return "ok"
"#;
    let tools = scan_source_str("doc_const.py", const_doc, SourceLanguage::Python);
    assert_eq!(tools.len(), 1);
    assert_eq!(
        tools[0].description.as_deref(),
        Some("Checks service health and returns status.")
    );
    assert!(tools[0].unresolved.is_empty());

    let enum_doc = r#"from enum import Enum

class Mode(str, Enum):
    """Supported modes:
FAKE = "bad"
    """
    FAST = "fast"
    FULL = "full"

@mcp.tool()
def run_job(mode: Mode) -> str:
    """Runs the job in the selected mode."""
    return mode
"#;
    let tools = scan_source_str("doc_enum.py", enum_doc, SourceLanguage::Python);
    assert_eq!(tools.len(), 1);
    assert_eq!(prop(&tools[0], "mode")["enum"], json!(["fast", "full"]));
}

#[test]
fn y1_f09_guard_non_mcp_receivers_stay_skipped() {
    let pydantic_agent = r#"from pydantic_ai import Agent

agent = Agent("openai:gpt-4o")

@agent.tool
def agent_helper(ctx) -> str:
    """Helper for an agent, not an MCP tool."""
    return ""
"#;
    let tools = scan_source_str("agent.py", pydantic_agent, SourceLanguage::Python);
    assert!(tools.is_empty());

    let pydantic_factory = r#"from pydantic_ai import Agent

agent = build_agent()

@agent.tool
def agent_helper(ctx) -> str:
    """Helper for an agent factory, not an MCP tool."""
    return ""
"#;
    let tools = scan_source_str("agent_factory.py", pydantic_factory, SourceLanguage::Python);
    assert!(tools.is_empty());

    let router = r#"router = Router()

@router.tool()
def not_mcp() -> str:
    """Router method, not an MCP tool."""
    return ""
"#;
    let tools = scan_source_str("router.py", router, SourceLanguage::Python);
    assert!(tools.is_empty());

    let mixed = r#"from fastmcp import FastMCP
from pydantic_ai import Agent

mcp = FastMCP("demo")
agent = Agent("openai:gpt-4o")

@mcp.tool()
def real_tool() -> str:
    """Real MCP tool."""
    return ""

@agent.tool
def agent_only(ctx) -> str:
    """Agent-only helper."""
    return ""
"#;
    let tools = scan_source_str("mixed.py", mixed, SourceLanguage::Python);
    assert_eq!(names(&tools), vec!["real_tool"]);
}

#[test]
fn f06_fstring_unresolved_expr_marks_unresolved_not_empty() {
    let src = r#"@mcp.tool(description=f"{build_desc()}")
def dynamic_desc(
    query: str = Field(description=f"{build_param_help()}"),
    note: str = Field(description=f"({build_note()})"),
) -> str:
    return "ok"

@mcp.tool(description=f"Returns up to {runtime_limit()} rows.")
def partial_dynamic(
    timezone: str = Field(
        description=f"IANA timezone name. Defaults to '{local_tz}' when omitted."
    ),
) -> str:
    return "ok"

@mcp.tool(name=f"{prefix}_search", title=f"Search {scope}")
def search_docs() -> str:
    """Searches indexed documents and returns matches."""
    return "ok"
"#;
    let tools = scan_source_str("fstr.py", src, SourceLanguage::Python);
    assert_eq!(
        names(&tools),
        vec!["dynamic_desc", "partial_dynamic", "search_docs"]
    );
    let by = by_name(&tools);

    let dyn_tool = by["dynamic_desc"];
    assert!(dyn_tool.description.is_none());
    assert!(dyn_tool.is_unresolved("/description"));
    assert!(dyn_tool.is_unresolved("/inputSchema/properties/query/description"));
    assert!(prop(dyn_tool, "query").get("description").is_none());
    assert!(dyn_tool.is_unresolved("/inputSchema/properties/note/description"));
    assert!(prop(dyn_tool, "note").get("description").is_none());

    let partial = by["partial_dynamic"];
    assert_eq!(
        partial.description.as_deref(),
        Some("Returns up to {runtime_limit()} rows.")
    );
    assert!(!partial.is_unresolved("/description"));
    assert_eq!(
        prop(partial, "timezone")["description"],
        json!("IANA timezone name. Defaults to '{local_tz}' when omitted.")
    );
    assert!(partial.unresolved.is_empty());

    let search = by["search_docs"];
    assert!(search.title.is_none());
    assert_eq!(
        search.description.as_deref(),
        Some("Searches indexed documents and returns matches.")
    );

    let report = Auditor::default().audit(&Catalog::new(tools));
    let bad: Vec<&str> = report
        .findings
        .iter()
        .filter(|f| matches!(f.code.as_str(), "VOL001" | "VOL009" | "VOL011"))
        .map(|f| f.code.as_str())
        .collect();
    assert!(bad.is_empty(), "unexpected findings: {:?}", report.findings);
}

#[test]
fn f06_fstring_static_numeric_and_bool_constants_interpolate() {
    let src = r#"MAX = 50
LIMIT = 1_000
STRICT = True
UNIT = "rows"

@mcp.tool(description=f"Returns up to {MAX} {UNIT} (cap {LIMIT}, strict={STRICT}).")
def list_rows() -> str:
    return "ok"
"#;
    let tools = scan_source_str("fstr_const.py", src, SourceLanguage::Python);
    assert_eq!(tools.len(), 1);
    assert_eq!(
        tools[0].description.as_deref(),
        Some("Returns up to 50 rows (cap 1000, strict=True).")
    );
    assert!(tools[0].unresolved.is_empty());
}

#[test]
fn f06_guard_fstring_escaped_braces_and_static_strings_still_resolve() {
    let src = r#"FMT = "JSON"

@mcp.tool(description=f"Returns {{{FMT}}} payload with {{literal}} braces.")
def get_payload() -> str:
    return "{}"
"#;
    let tools = scan_source_str("fstr_guard.py", src, SourceLanguage::Python);
    assert_eq!(tools.len(), 1);
    assert_eq!(
        tools[0].description.as_deref(),
        Some("Returns {JSON} payload with {literal} braces.")
    );
    assert!(tools[0].unresolved.is_empty());
}

#[test]
fn f06_guard_fstring_mixed_static_and_runtime_prose() {
    let src = r#"MAX = 50

@mcp.tool(description=f"Returns up to {MAX} rows in '{local_tz}' ({rate:.1f}/s).")
def mixed_desc(
    tz: str = Field(
        description=(
            "Defaults to "
            f"'{local_tz}'"
            " when omitted."
        )
    ),
    mode: Literal[f"mode_{env}"] = "a",
) -> str:
    return "ok"

@mcp.tool(description=f"{rate:.1f}")
def format_only_desc() -> str:
    return "ok"
"#;
    let tools = scan_source_str("fstr_mixed.py", src, SourceLanguage::Python);
    assert_eq!(names(&tools), vec!["format_only_desc", "mixed_desc"]);
    let by = by_name(&tools);

    let mixed = by["mixed_desc"];
    assert_eq!(
        mixed.description.as_deref(),
        Some("Returns up to 50 rows in '{local_tz}' ({rate:.1f}/s).")
    );
    assert_eq!(
        prop(mixed, "tz")["description"],
        json!("Defaults to '{local_tz}' when omitted.")
    );
    assert!(prop(mixed, "mode").get("enum").is_none());
    assert!(mixed.is_unresolved("/inputSchema/properties/mode/enum"));
    assert!(!mixed.is_unresolved("/description"));

    let fmt_only = by["format_only_desc"];
    assert!(fmt_only.description.is_none());
    assert!(fmt_only.is_unresolved("/description"));
}

#[test]
fn f22_typed_context_and_qualified_pydantic_field_are_handled() {
    let src = r#"from mcp.server.fastmcp import FastMCP
import pydantic

mcp = FastMCP("k8s")

@mcp.tool()
def list_pods(
    context: str,
    ctx: str = pydantic.Field(description="Secondary context."),
    ns: str = pydantic.Field(description="Namespace."),
    cluster: Annotated[str, Field(description="Kubernetes Context name.")] = "prod",
) -> list[str]:
    """Lists pods in a cluster and returns JSON."""
    return []
"#;
    let tools = scan_source_str("k8s.py", src, SourceLanguage::Python);
    assert_eq!(tools.len(), 1);
    let t = &tools[0];
    assert_eq!(
        sorted(t.parameter_names()),
        vec!["cluster", "context", "ctx", "ns"]
    );
    assert_eq!(
        sorted(t.required_parameters()),
        vec!["context", "ctx", "ns"]
    );
    assert_eq!(prop(t, "ns")["description"], json!("Namespace."));

    let report = Auditor::default().audit(&Catalog::new(tools));
    let vol009 = report
        .findings
        .iter()
        .find(|f| f.code == "VOL009" && f.tool == "list_pods")
        .expect("undocumented `context` triggers VOL009");
    assert_eq!(
        vol009.evidence["undocumented_parameters"],
        json!(["context"])
    );
}

#[test]
fn f22_guard_untyped_or_context_typed_params_and_field_defaults() {
    let src = r#"from mcp.server.fastmcp import Context, FastMCP
import pydantic

mcp = FastMCP("k8s")

@mcp.tool()
def inspect_pod(
    ctx: Context,
    context,
    pod: str,
    ns: str = pydantic.Field(default="default", description="Namespace."),
    labels: list[str] = pydantic.Field(default_factory=list, description="Label filters."),
    note: str = "see pydantic.Field(description='example')",
) -> str:
    """Inspects a single pod and returns JSON."""
    return ""
"#;
    let tools = scan_source_str("k8s_guard.py", src, SourceLanguage::Python);
    assert_eq!(tools.len(), 1);
    let t = &tools[0];
    assert_eq!(
        sorted(t.parameter_names()),
        vec!["labels", "note", "ns", "pod"]
    );
    assert_eq!(t.required_parameters(), vec!["pod"]);
}

#[test]
fn d6_mask_comments_doc_comment_sits_on_mask_comments() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/source_scan/py.rs");
    let src = std::fs::read_to_string(&path)
        .expect("read py.rs")
        .replace("\r\n", "\n");
    let doc = "/// Blanks `#` comments outside strings, keeping byte offsets and newlines.";
    let expected = format!("{doc}\nfn mask_comments(");
    let misplaced = format!("{doc}\n/// `true` for every byte");
    assert!(
        src.contains(&expected),
        "mask_comments should carry its doc comment"
    );
    assert!(
        !src.contains(&misplaced),
        "string_bytes should not keep mask_comments doc"
    );
}
