//! Regression and guard tests for TypeScript static source scanner audit findings (F04, F05).

use std::collections::BTreeMap;

use mcp_vol::prelude::*;

fn by_name(tools: &[ToolSpec]) -> BTreeMap<&str, &ToolSpec> {
    tools.iter().map(|t| (t.name.as_str(), t)).collect()
}

#[test]
fn f04_inline_array_join_and_template_trim_resolve() {
    let src = r#"
server.registerTool(
  "list_files",
  {
    description: ["Lists files.", "Returns JSON."].join(" "),
    inputSchema: {},
  },
  async () => ({}),
);

server.registerTool(
  "delete_records",
  {
    description: `
  Deletes all records.
`.trim(),
    inputSchema: {},
  },
  async () => ({}),
);

server.registerTool(
  "chained_summary",
  {
    description: ["  First line.", "Second line.  "].join("\n").trim(),
    inputSchema: {},
  },
  async () => ({}),
);

server.registerTool(
  "quoted_trim",
  {
    description: "  Reads status.  ".trim(),
    inputSchema: {},
  },
  async () => ({}),
);
"#;
    let tools = scan_source_str("server.ts", src, SourceLanguage::TypeScript);
    let map = by_name(&tools);

    assert_eq!(
        map["list_files"].description.as_deref(),
        Some("Lists files. Returns JSON.")
    );
    assert!(map["list_files"].unresolved.is_empty());

    assert_eq!(
        map["delete_records"].description.as_deref(),
        Some("Deletes all records.")
    );
    assert!(map["delete_records"].unresolved.is_empty());

    assert_eq!(
        map["chained_summary"].description.as_deref(),
        Some("First line.\nSecond line.")
    );
    assert!(map["chained_summary"].unresolved.is_empty());

    assert_eq!(
        map["quoted_trim"].description.as_deref(),
        Some("Reads status.")
    );
    assert!(map["quoted_trim"].unresolved.is_empty());
}

#[test]
fn f04_join_with_unknown_item_or_separator_is_unresolved() {
    let src = r#"
const PARTS = ["Intro.", unknownFn()];
const KNOWN = ["Intro.", "Details."];

server.registerTool(
  "from_const_unknown_item",
  {
    description: PARTS.join(" "),
    inputSchema: {},
  },
  async () => ({}),
);

server.registerTool(
  "from_inline_unknown_item",
  {
    description: ["Intro.", unknownFn()].join(" "),
    inputSchema: {},
  },
  async () => ({}),
);

server.registerTool(
  "from_unknown_sep",
  {
    description: KNOWN.join(unknownSep()),
    inputSchema: {},
  },
  async () => ({}),
);
"#;
    let tools = scan_source_str("server.ts", src, SourceLanguage::TypeScript);
    let map = by_name(&tools);

    for name in [
        "from_const_unknown_item",
        "from_inline_unknown_item",
        "from_unknown_sep",
    ] {
        let tool = map[name];
        assert!(
            tool.description.is_none(),
            "{name} should not keep a truncated description: {:?}",
            tool.description
        );
        assert!(
            tool.is_unresolved("/description"),
            "{name} should mark /description unresolved: {:?}",
            tool.unresolved
        );
    }

    let report = Auditor::default().audit(&Catalog::new(tools));
    assert!(
        report.findings.iter().all(|f| f.code != "VOL001"),
        "unresolved joins must not emit VOL001: {:?}",
        report.findings
    );
}

#[test]
fn f04_guard_default_join_separator_numbers_and_paren_in_sep() {
    let src = r#"
const MAX = 50;
const PARTS = ["Lists items", "returns JSON."];

server.registerTool(
  "default_sep",
  {
    description: PARTS.join(),
    inputSchema: {},
  },
  async () => ({}),
);

server.registerTool(
  "empty_sep",
  {
    description: ["Reads ", "config."].join(""),
    inputSchema: {},
  },
  async () => ({}),
);

server.registerTool(
  "numeric_item",
  {
    description: ["Returns up to", MAX, "rows."].join(" "),
    inputSchema: {},
  },
  async () => ({}),
);

server.registerTool(
  "paren_in_sep",
  {
    description: ["1", "2"].join(") "),
    inputSchema: {},
  },
  async () => ({}),
);

server.registerTool(
  "non_array_path_join",
  {
    description: path.join("a", "b"),
    inputSchema: {},
  },
  async () => ({}),
);
"#;
    let tools = scan_source_str("server.ts", src, SourceLanguage::TypeScript);
    let map = by_name(&tools);

    assert_eq!(
        map["default_sep"].description.as_deref(),
        Some("Lists items,returns JSON.")
    );
    assert_eq!(
        map["empty_sep"].description.as_deref(),
        Some("Reads config.")
    );
    assert_eq!(
        map["numeric_item"].description.as_deref(),
        Some("Returns up to 50 rows.")
    );
    assert_eq!(map["paren_in_sep"].description.as_deref(), Some("1) 2"));
    assert!(map["non_array_path_join"].description.is_none());
    assert!(map["non_array_path_join"].is_unresolved("/description"));
}

#[test]
fn f05_plain_tool_object_ignores_strings_and_unbalanced_prose() {
    let src = r#"
const DOC = '{"name": "ghost_tool", "inputSchema": {"type": "object"}}';
const TMPL_DOC = `{ name: "ghost_tmpl", inputSchema: { type: "object" } }`;
const TOOLS = [{
  name: "export_report",
  description: "Exports a report. Options: 1) json, 2) csv.",
  inputSchema: {
    type: "object",
    properties: {
      id: { type: "string", description: "Report ID." },
    },
  },
}];
"#;
    let tools = scan_source_str("tools.ts", src, SourceLanguage::TypeScript);
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["export_report"]);
    assert_eq!(
        tools[0].description.as_deref(),
        Some("Exports a report. Options: 1) json, 2) csv.")
    );
    assert_eq!(tools[0].parameter_names(), vec!["id"]);
}

#[test]
fn f05_guard_quoted_object_keys_and_template_interpolations_still_extract() {
    let src = r#"
const EXTRA = "Returns UTF-8 text.";
const NOT_A_TOOL = {
  name: "not_a_tool",
  field: flag ? "inputSchema" : "other",
};
const TOOLS = [
  {
    "name": "export_json",
    "description": "Exports records. Modes: 1) compact, 2) pretty.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "id": { "type": "string", "description": "Record ID." }
      }
    }
  },
  {
    'name': 'export_csv',
    'description': `Exports rows. Options: 1) header, 2) raw. ${EXTRA}`,
    'input_schema': {
      type: 'object',
      properties: {
        id: { type: 'string', description: 'Record ID.' }
      }
    }
  }
];
"#;
    let tools = scan_source_str("tools.ts", src, SourceLanguage::TypeScript);
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["export_json", "export_csv"]);
    let map = by_name(&tools);
    assert_eq!(
        map["export_json"].description.as_deref(),
        Some("Exports records. Modes: 1) compact, 2) pretty.")
    );
    assert_eq!(map["export_json"].parameter_names(), vec!["id"]);
    assert_eq!(
        map["export_csv"].description.as_deref(),
        Some("Exports rows. Options: 1) header, 2) raw. Returns UTF-8 text.")
    );
    assert_eq!(map["export_csv"].parameter_names(), vec!["id"]);
}
