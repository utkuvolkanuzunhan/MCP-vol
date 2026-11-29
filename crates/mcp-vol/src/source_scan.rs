use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::Result;
use crate::model::{Catalog, SourceLocation, ToolHints, ToolSpec, SCHEMA_VERSION};

/// Source language supported by [`scan_source_str`] and [`scan_path`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum SourceLanguage {
    /// Rust (`rmcp` `#[tool(...)]` attributes and `Tool::new(...)` constructors).
    Rust,
    /// TypeScript / JavaScript (`@modelcontextprotocol/sdk` `.tool(...)`, `.registerTool(...)`, or `tools: [...]`).
    TypeScript,
    /// Python (`FastMCP` / `mcp` `@*.tool(...)` decorated functions with docstrings and `Field(description=...)`).
    Python,
    /// Go (`mark3labs/mcp-go` `mcp.NewTool(...)` functional options and the official
    /// `modelcontextprotocol/go-sdk` `&mcp.Tool{...}` literals with typed input structs).
    Go,
}

impl SourceLanguage {
    /// Infers a supported source language from a file extension, if recognized.
    #[must_use]
    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "rs" => Some(Self::Rust),
            "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => Some(Self::TypeScript),
            "py" => Some(Self::Python),
            "go" => Some(Self::Go),
            _ => None,
        }
    }

    /// Canonical lowercase label for reporting.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::Python => "python",
            Self::Go => "go",
        }
    }
}

/// Output returned by [`scan_path`] summarizing static MCP tool extraction across a codebase.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceScanReport {
    /// Report schema version.
    pub schema_version: String,
    /// Number of source files inspected.
    pub files_scanned: usize,
    /// Total MCP tool definitions extracted across all scanned files.
    pub tools_discovered: usize,
    /// Count of discovered tools grouped by source language (`rust`, `typescript`, `python`, `go`).
    pub by_language: BTreeMap<String, usize>,
    /// Extracted tool specifications (each carrying exact [`SourceLocation`]).
    pub tools: Vec<ToolSpec>,
}

impl SourceScanReport {
    /// Converts the discovered tools into an auditable [`Catalog`].
    #[must_use]
    pub fn to_catalog(&self) -> Catalog {
        Catalog::new(self.tools.clone())
    }

    /// Serializes this scan report as pretty-printed JSON.
    pub fn to_json_pretty(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Serializes this scan report as minified single-line JSON.
    pub fn to_json_compact(&self) -> Result<String> {
        Ok(serde_json::to_string(self)?)
    }
}

/// Recursively scans a source file or directory for static Rust (`rmcp`), TypeScript, Python, and Go
/// MCP tool definitions without compiling or spawning the server.
pub fn scan_path(path: &Path) -> Result<SourceScanReport> {
    let mut files = Vec::new();
    collect_source_files(path, &mut files)?;
    files.sort();

    let mut tools = Vec::new();
    let mut by_language: BTreeMap<String, usize> = BTreeMap::new();
    let mut files_scanned = 0usize;

    for (file_path, lang) in files {
        let Ok(content) = fs::read_to_string(&file_path) else {
            continue;
        };
        files_scanned += 1;
        let display_path = file_path
            .strip_prefix(path)
            .ok()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(&file_path)
            .to_string_lossy()
            .replace('\\', "/");

        let extracted = scan_source_str(&display_path, &content, lang);
        if !extracted.is_empty() {
            *by_language.entry(lang.as_str().to_string()).or_insert(0) += extracted.len();
            tools.extend(extracted);
        }
    }

    Ok(SourceScanReport {
        schema_version: SCHEMA_VERSION.into(),
        files_scanned,
        tools_discovered: tools.len(),
        by_language,
        tools,
    })
}

/// Pure in-memory static extractor for a single Rust, TypeScript, Python, or Go source string.
///
/// ```
/// use mcp_vol::prelude::*;
///
/// let tools = scan_source_str(
///     "src/server.py",
///     "@mcp.tool()\ndef get_status():\n    \"\"\"Reads cluster status and returns JSON.\"\"\"\n    return {}\n",
///     SourceLanguage::Python,
/// );
/// assert_eq!(tools.len(), 1);
/// assert_eq!(tools[0].name, "get_status");
/// ```
#[must_use]
pub fn scan_source_str(file_path: &str, content: &str, language: SourceLanguage) -> Vec<ToolSpec> {
    match language {
        SourceLanguage::Rust => scan_rust(file_path, content),
        SourceLanguage::TypeScript => scan_typescript(file_path, content),
        SourceLanguage::Python => scan_python(file_path, content),
        SourceLanguage::Go => scan_go(file_path, content),
    }
}

fn collect_source_files(
    path: &Path,
    out: &mut Vec<(std::path::PathBuf, SourceLanguage)>,
) -> Result<()> {
    const SKIP_DIRS: &[&str] = &[
        ".git",
        "target",
        "node_modules",
        ".venv",
        "venv",
        "__pycache__",
        "dist",
        "build",
        ".next",
        "vendor",
    ];
    if path.is_file() {
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            if let Some(lang) = SourceLanguage::from_extension(ext) {
                out.push((path.to_path_buf(), lang));
            }
        }
        return Ok(());
    }

    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let p = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if p.is_dir() {
            if SKIP_DIRS.contains(&name_str.as_ref()) {
                continue;
            }
            collect_source_files(&p, out)?;
        } else if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
            // Go `_test.go` files only compile under `go test`, so their tools never reach the wire.
            if name_str.ends_with("_test.go") {
                continue;
            }
            if let Some(lang) = SourceLanguage::from_extension(ext) {
                out.push((p, lang));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Rust (`rmcp`) extractor: `#[tool(...)]` + parameter structs + `Tool::new(...)`
// ---------------------------------------------------------------------------

fn scan_rust(file_path: &str, src: &str) -> Vec<ToolSpec> {
    let structs = parse_rust_structs(src);
    let mut tools = Vec::new();

    // Pattern A: `#[tool(...)]` or `#[rmcp::tool(...)]` attributes.
    let bytes = src.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'#' && src[i..].starts_with("#[") {
            if let Some(attr_end) = find_balanced(src, i + 1, b'[', b']') {
                let inner = src[i + 2..attr_end].trim();
                let is_tool_attr = inner == "tool"
                    || inner.starts_with("tool(")
                    || inner.starts_with("rmcp::tool(")
                    || inner == "rmcp::tool";
                if is_tool_attr {
                    let attr_body = inner
                        .find('(')
                        .and_then(|open| inner.rfind(')').map(|close| &inner[open + 1..close]))
                        .unwrap_or("");
                    let loc = byte_to_location(file_path, src, i);

                    // Collect doc comments before or after the attribute and locate the `fn` item.
                    let leading_doc = collect_rust_doc_comments_before(src, i);
                    let after_attr = &src[attr_end + 1..];
                    let (trailing_doc, fn_offset_rel) = collect_rust_doc_and_fn_after(after_attr);

                    if let Some(fn_rel) = fn_offset_rel {
                        let fn_start = attr_end + 1 + fn_rel;
                        if let Some((fn_name, params_sig)) = parse_rust_fn_header(&src[fn_start..])
                        {
                            let explicit_name = extract_kv_string(attr_body, "name");
                            let name = explicit_name.unwrap_or(fn_name);
                            let explicit_desc = extract_kv_string(attr_body, "description");
                            let combined_doc = if !trailing_doc.is_empty() {
                                Some(trailing_doc)
                            } else if !leading_doc.is_empty() {
                                Some(leading_doc)
                            } else {
                                None
                            };
                            let description = explicit_desc.or(combined_doc);

                            let annotations = parse_rust_tool_annotations(attr_body);
                            let input_schema = build_rust_input_schema(&params_sig, &structs);

                            let mut spec = ToolSpec::new(name, description, input_schema)
                                .with_source_location(loc);
                            if let Some(title) = extract_kv_string(attr_body, "title") {
                                spec = spec.with_title(title);
                            }
                            if let Some(ann) = annotations {
                                spec = spec.with_annotations(ann);
                            }
                            tools.push(spec);
                            i = fn_start + 2;
                            continue;
                        }
                    }
                }
                i = attr_end + 1;
                continue;
            }
        }
        i += 1;
    }

    // Pattern B: `Tool::new("name", "description", ...)`
    let mut search_from = 0usize;
    while let Some(rel) = src[search_from..].find("Tool::new(") {
        let pos = search_from + rel;
        let open_paren = pos + "Tool::new".len();
        if let Some(close_paren) = find_balanced(src, open_paren, b'(', b')') {
            let args_raw = &src[open_paren + 1..close_paren];
            let args = split_top_level_args(args_raw);
            if args.len() >= 2 {
                if let Some(name) = parse_quoted_string(args[0].trim()) {
                    let desc = parse_quoted_string(args[1].trim());
                    let schema = args
                        .get(2)
                        .and_then(|a| extract_json_object_from_expr(a))
                        .unwrap_or_else(empty_object_schema);
                    let spec = ToolSpec::new(name, desc, schema)
                        .with_source_location(byte_to_location(file_path, src, pos));
                    tools.push(spec);
                }
            }
            search_from = close_paren + 1;
        } else {
            break;
        }
    }

    tools
}

#[derive(Debug, Clone)]
struct RustField {
    name: String,
    rust_type: String,
    description: Option<String>,
    optional: bool,
}

fn parse_rust_structs(src: &str) -> BTreeMap<String, Vec<RustField>> {
    let mut out = BTreeMap::new();
    let mut search_from = 0usize;
    while let Some(rel) = src[search_from..].find("struct ") {
        let pos = search_from + rel;
        let after = &src[pos + "struct ".len()..];
        let name: String = after
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if name.is_empty() {
            search_from = pos + 7;
            continue;
        }
        let rest_start = pos + "struct ".len() + name.len();
        let rest = &src[rest_start..];
        let Some(brace_rel) = rest.find('{') else {
            search_from = rest_start;
            continue;
        };
        // Skip tuple/unit structs if a `;` precedes `{`.
        if rest[..brace_rel].contains(';') {
            search_from = rest_start;
            continue;
        }
        let brace_pos = rest_start + brace_rel;
        let Some(brace_end) = find_balanced(src, brace_pos, b'{', b'}') else {
            break;
        };
        let body = &src[brace_pos + 1..brace_end];
        let fields = parse_rust_struct_fields(body);
        if !fields.is_empty() {
            out.insert(name, fields);
        }
        search_from = brace_end + 1;
    }
    out
}

fn parse_rust_struct_fields(body: &str) -> Vec<RustField> {
    let mut fields = Vec::new();
    let mut pending_docs: Vec<String> = Vec::new();
    let mut pending_schemars_desc: Option<String> = None;

    for raw_line in body.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(doc) = line.strip_prefix("///") {
            let trimmed = doc.trim();
            if !trimmed.is_empty() {
                pending_docs.push(trimmed.to_string());
            }
            continue;
        }
        if line.starts_with("#[") {
            if let Some(d) = extract_kv_string(line, "description") {
                pending_schemars_desc = Some(d);
            }
            continue;
        }
        if line.starts_with("//") {
            continue;
        }
        let cleaned = line
            .strip_prefix("pub(crate) ")
            .or_else(|| line.strip_prefix("pub(super) "))
            .or_else(|| line.strip_prefix("pub "))
            .unwrap_or(line);
        if let Some((lhs, rhs)) = cleaned.split_once(':') {
            let field_name = lhs.trim().trim_start_matches("r#");
            if !field_name.is_empty() && field_name.chars().all(|c| c.is_alphanumeric() || c == '_')
            {
                let ty = rhs
                    .split("//")
                    .next()
                    .unwrap_or(rhs)
                    .trim()
                    .trim_end_matches(',')
                    .trim();
                let optional = ty.starts_with("Option<");
                let desc = pending_schemars_desc.take().or_else(|| {
                    if pending_docs.is_empty() {
                        None
                    } else {
                        Some(pending_docs.join(" "))
                    }
                });
                pending_docs.clear();
                fields.push(RustField {
                    name: field_name.to_string(),
                    rust_type: ty.to_string(),
                    description: desc,
                    optional,
                });
            }
        }
    }
    fields
}

fn build_rust_input_schema(
    params_sig: &str,
    structs: &BTreeMap<String, Vec<RustField>>,
) -> Map<String, Value> {
    let mut props = Map::new();
    let mut required = Vec::new();

    // Check for `Parameters<StructName>` or `Json<StructName>` wrapper.
    for wrapper in ["Parameters<", "Json<"] {
        if let Some(idx) = params_sig.find(wrapper) {
            let after = &params_sig[idx + wrapper.len()..];
            let type_name: String = after
                .trim()
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if let Some(fields) = structs.get(&type_name) {
                for f in fields {
                    let mut prop = Map::new();
                    prop.insert("type".into(), json!(rust_type_to_json_type(&f.rust_type)));
                    if let Some(d) = &f.description {
                        prop.insert("description".into(), json!(d));
                    }
                    props.insert(f.name.clone(), Value::Object(prop));
                    if !f.optional {
                        required.push(Value::String(f.name.clone()));
                    }
                }
            }
        }
    }

    let mut root = empty_object_schema();
    if !props.is_empty() {
        root.insert("properties".into(), Value::Object(props));
    }
    if !required.is_empty() {
        root.insert("required".into(), Value::Array(required));
    }
    root
}

fn rust_type_to_json_type(ty: &str) -> &'static str {
    let inner = ty
        .strip_prefix("Option<")
        .and_then(|s| s.strip_suffix('>'))
        .unwrap_or(ty)
        .trim();
    match inner {
        "String" | "&str" | "Cow<str>" => "string",
        "bool" => "boolean",
        "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64" | "u128"
        | "usize" => "integer",
        "f32" | "f64" => "number",
        other if other.starts_with("Vec<") => "array",
        _ => "object",
    }
}

fn parse_rust_tool_annotations(attr_body: &str) -> Option<ToolHints> {
    let read_only = extract_kv_bool(attr_body, "read_only_hint")
        .or_else(|| extract_kv_bool(attr_body, "read_only"));
    let destructive = extract_kv_bool(attr_body, "destructive_hint")
        .or_else(|| extract_kv_bool(attr_body, "destructive"));
    let idempotent = extract_kv_bool(attr_body, "idempotent_hint")
        .or_else(|| extract_kv_bool(attr_body, "idempotent"));
    let open_world = extract_kv_bool(attr_body, "open_world_hint")
        .or_else(|| extract_kv_bool(attr_body, "open_world"));
    let hints = ToolHints {
        title: None,
        read_only_hint: read_only,
        destructive_hint: destructive,
        idempotent_hint: idempotent,
        open_world_hint: open_world,
    };
    if hints.has_any_behavior_hint() {
        Some(hints)
    } else {
        None
    }
}

fn collect_rust_doc_comments_before(src: &str, attr_start: usize) -> String {
    let prefix = &src[..attr_start];
    let mut lines = Vec::new();
    for line in prefix.lines().rev() {
        let trimmed = line.trim();
        if let Some(doc) = trimmed.strip_prefix("///") {
            let clean = doc.trim();
            if !clean.is_empty() {
                lines.push(clean.to_string());
            }
        } else if trimmed.starts_with("#[") || trimmed.is_empty() {
            continue;
        } else {
            break;
        }
    }
    lines.reverse();
    lines.join(" ")
}

fn collect_rust_doc_and_fn_after(after: &str) -> (String, Option<usize>) {
    let mut docs = Vec::new();
    let mut offset = 0usize;
    for raw_line in after.split_inclusive('\n') {
        let trimmed = raw_line.trim();
        if let Some(doc) = trimmed.strip_prefix("///") {
            let clean = doc.trim();
            if !clean.is_empty() {
                docs.push(clean.to_string());
            }
        } else if trimmed.contains("fn ") {
            if let Some(rel) = raw_line.find("fn ") {
                return (docs.join(" "), Some(offset + rel));
            }
        } else if !trimmed.is_empty()
            && !trimmed.starts_with("#[")
            && !trimmed.starts_with("//")
            && !trimmed.starts_with("pub")
            && !trimmed.starts_with("async")
        {
            break;
        }
        offset += raw_line.len();
    }
    (docs.join(" "), None)
}

fn parse_rust_fn_header(from_fn: &str) -> Option<(String, String)> {
    let after_fn = from_fn.strip_prefix("fn ")?;
    let name: String = after_fn
        .trim_start()
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    if name.is_empty() {
        return None;
    }
    let open = from_fn.find('(')?;
    let close = find_balanced(from_fn, open, b'(', b')')?;
    Some((name, from_fn[open + 1..close].to_string()))
}

// ---------------------------------------------------------------------------
// TypeScript / JavaScript (`@modelcontextprotocol/sdk`) extractor
// ---------------------------------------------------------------------------

fn scan_typescript(file_path: &str, src: &str) -> Vec<ToolSpec> {
    let mut tools = Vec::new();

    // Pattern A & B: `.registerTool("name", { ... })` and `.tool("name", ...)`
    for method in [".registerTool(", ".tool("] {
        let mut search_from = 0usize;
        while let Some(rel) = src[search_from..].find(method) {
            let pos = search_from + rel;
            let open_paren = pos + method.len() - 1;
            let Some(close_paren) = find_balanced(src, open_paren, b'(', b')') else {
                break;
            };
            let args_raw = &src[open_paren + 1..close_paren];
            let args = split_top_level_args(args_raw);
            if let Some(name) = args.first().and_then(|a| parse_quoted_string(a.trim())) {
                let loc = byte_to_location(file_path, src, pos);
                if method == ".registerTool(" {
                    let cfg = args.get(1).map(|s| s.trim()).unwrap_or("");
                    let desc = extract_js_string_prop(cfg, "description");
                    let title = extract_js_string_prop(cfg, "title");
                    let schema = extract_ts_input_schema(cfg);
                    let annotations = extract_js_annotations(cfg);
                    let mut spec = ToolSpec::new(name, desc, schema).with_source_location(loc);
                    if let Some(t) = title {
                        spec = spec.with_title(t);
                    }
                    if let Some(ann) = annotations {
                        spec = spec.with_annotations(ann);
                    }
                    tools.push(spec);
                } else {
                    // `.tool("name", "desc", { zodProps }, handler)` or `.tool("name", { zodProps }, handler)`
                    let second = args.get(1).map(|s| s.trim()).unwrap_or("");
                    let (desc, schema_arg) = if let Some(d) = parse_quoted_string(second) {
                        (Some(d), args.get(2).map(|s| s.trim()).unwrap_or(""))
                    } else {
                        (None, second)
                    };
                    let schema = parse_zod_object_schema(schema_arg);
                    tools.push(ToolSpec::new(name, desc, schema).with_source_location(loc));
                }
            }
            search_from = close_paren + 1;
        }
    }

    tools
}

fn extract_ts_input_schema(cfg_obj: &str) -> Map<String, Value> {
    if let Some(idx) = cfg_obj.find("inputSchema") {
        let rest = &cfg_obj[idx + "inputSchema".len()..];
        if let Some(brace_rel) = rest.find('{') {
            let start = idx + "inputSchema".len() + brace_rel;
            if let Some(end) = find_balanced(cfg_obj, start, b'{', b'}') {
                let inner = &cfg_obj[start..=end];
                if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(inner) {
                    return map;
                }
                return parse_zod_object_schema(inner);
            }
        }
    }
    empty_object_schema()
}

fn parse_zod_object_schema(expr: &str) -> Map<String, Value> {
    let trimmed = expr.trim();
    let Some(open) = trimmed.find('{') else {
        return empty_object_schema();
    };
    let Some(close) = find_balanced(trimmed, open, b'{', b'}') else {
        return empty_object_schema();
    };
    let body = &trimmed[open + 1..close];
    let entries = split_top_level_args(body);
    let mut props = Map::new();
    let mut required = Vec::new();

    for entry in entries {
        let Some((lhs, rhs)) = entry.split_once(':') else {
            continue;
        };
        let prop_name = lhs.trim().trim_matches(|c| c == '"' || c == '\'');
        if prop_name.is_empty()
            || !prop_name
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
        {
            continue;
        }
        let val = rhs.trim();
        let json_ty = if val.contains("z.number(") {
            if val.contains(".int(") {
                "integer"
            } else {
                "number"
            }
        } else if val.contains("z.boolean(") {
            "boolean"
        } else if val.contains("z.array(") {
            "array"
        } else if val.contains("z.object(") {
            "object"
        } else {
            "string"
        };

        let mut p = Map::new();
        p.insert("type".into(), json!(json_ty));
        if let Some(desc) = extract_call_first_string(val, ".describe(") {
            p.insert("description".into(), json!(desc));
        }
        if let Some(enum_vals) = extract_zod_enum(val) {
            p.insert("enum".into(), Value::Array(enum_vals));
        }
        props.insert(prop_name.to_string(), Value::Object(p));
        if !val.contains(".optional(") && !val.contains(".default(") {
            required.push(Value::String(prop_name.to_string()));
        }
    }

    let mut root = empty_object_schema();
    if !props.is_empty() {
        root.insert("properties".into(), Value::Object(props));
    }
    if !required.is_empty() {
        root.insert("required".into(), Value::Array(required));
    }
    root
}

fn extract_zod_enum(expr: &str) -> Option<Vec<Value>> {
    let idx = expr.find("z.enum(")?;
    let rest = &expr[idx + "z.enum(".len()..];
    let open = rest.find('[')?;
    let close = find_balanced(rest, open, b'[', b']')?;
    let items = split_top_level_args(&rest[open + 1..close]);
    let vals: Vec<Value> = items
        .into_iter()
        .filter_map(|i| parse_quoted_string(i.trim()).map(Value::String))
        .collect();
    if vals.is_empty() {
        None
    } else {
        Some(vals)
    }
}

fn extract_js_annotations(cfg: &str) -> Option<ToolHints> {
    let hints = ToolHints {
        title: None,
        read_only_hint: extract_js_bool_prop(cfg, "readOnlyHint"),
        destructive_hint: extract_js_bool_prop(cfg, "destructiveHint"),
        idempotent_hint: extract_js_bool_prop(cfg, "idempotentHint"),
        open_world_hint: extract_js_bool_prop(cfg, "openWorldHint"),
    };
    if hints.has_any_behavior_hint() {
        Some(hints)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Python (`FastMCP` / `mcp`) extractor: `@*.tool(...)` + docstrings + typing
// ---------------------------------------------------------------------------

fn scan_python(file_path: &str, src: &str) -> Vec<ToolSpec> {
    let mut tools = Vec::new();
    let lines: Vec<&str> = src.lines().collect();
    let mut idx = 0usize;

    while idx < lines.len() {
        let trimmed = lines[idx].trim();
        let is_tool_dec =
            trimmed.starts_with('@') && (trimmed.contains(".tool(") || trimmed.ends_with(".tool"));
        if !is_tool_dec {
            idx += 1;
            continue;
        }

        let dec_line_1based = idx + 1;
        let dec_col_1based = lines[idx].find('@').map(|c| c + 1).unwrap_or(1);

        // Collect full decorator expression (may span multiple lines).
        let mut dec_buf = trimmed.to_string();
        let mut cursor = idx;
        while dec_buf.matches('(').count() > dec_buf.matches(')').count()
            && cursor + 1 < lines.len()
        {
            cursor += 1;
            dec_buf.push(' ');
            dec_buf.push_str(lines[cursor].trim());
        }

        // Find following `def ` or `async def `.
        let mut fn_idx = cursor + 1;
        while fn_idx < lines.len()
            && (lines[fn_idx].trim().is_empty() || lines[fn_idx].trim().starts_with('@'))
        {
            fn_idx += 1;
        }
        if fn_idx >= lines.len() {
            break;
        }
        let fn_line = lines[fn_idx].trim();
        let after_def = fn_line
            .strip_prefix("async def ")
            .or_else(|| fn_line.strip_prefix("def "));
        let Some(after_def) = after_def else {
            idx = fn_idx + 1;
            continue;
        };

        let fn_name: String = after_def
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if fn_name.is_empty() {
            idx = fn_idx + 1;
            continue;
        }

        // Collect complete parameter signature across lines until matching `)`.
        let mut sig_buf = after_def.to_string();
        let mut sig_end_idx = fn_idx;
        while sig_buf.matches('(').count() > sig_buf.matches(')').count()
            && sig_end_idx + 1 < lines.len()
        {
            sig_end_idx += 1;
            sig_buf.push(' ');
            sig_buf.push_str(lines[sig_end_idx].trim());
        }
        let params_inner = sig_buf
            .find('(')
            .and_then(|o| find_balanced(&sig_buf, o, b'(', b')').map(|c| &sig_buf[o + 1..c]))
            .unwrap_or("");

        // Extract Python triple-quoted docstring on first body statement.
        let docstring = extract_python_docstring(&lines, sig_end_idx + 1);

        let dec_args = dec_buf
            .find('(')
            .and_then(|o| dec_buf.rfind(')').map(|c| &dec_buf[o + 1..c]))
            .unwrap_or("");
        let name = extract_kv_string(dec_args, "name").unwrap_or(fn_name);
        let desc = extract_kv_string(dec_args, "description").or(docstring);
        let input_schema = parse_python_params_schema(params_inner);

        let mut spec =
            ToolSpec::new(name, desc, input_schema).with_source_location(SourceLocation {
                file: file_path.to_string(),
                line: dec_line_1based,
                column: dec_col_1based,
            });
        if let Some(ann) = extract_python_annotations(dec_args) {
            spec = spec.with_annotations(ann);
        }
        tools.push(spec);
        idx = sig_end_idx + 1;
    }

    tools
}

fn extract_python_docstring(lines: &[&str], start_idx: usize) -> Option<String> {
    let mut i = start_idx;
    while i < lines.len() && lines[i].trim().is_empty() {
        i += 1;
    }
    let first = lines.get(i)?.trim();
    let quote = if first.starts_with("\"\"\"") {
        "\"\"\""
    } else if first.starts_with("'''") {
        "'''"
    } else {
        return None;
    };
    let rest = &first[3..];
    if let Some(end) = rest.find(quote) {
        let s = rest[..end].trim();
        return if s.is_empty() {
            None
        } else {
            Some(s.to_string())
        };
    }
    let mut collected = Vec::new();
    if !rest.trim().is_empty() {
        collected.push(rest.trim().to_string());
    }
    i += 1;
    while i < lines.len() {
        let l = lines[i].trim();
        if let Some(end) = l.find(quote) {
            let tail = l[..end].trim();
            if !tail.is_empty() {
                collected.push(tail.to_string());
            }
            break;
        }
        if !l.is_empty() {
            collected.push(l.to_string());
        }
        i += 1;
    }
    let joined = collected.join(" ");
    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
}

fn parse_python_params_schema(params_inner: &str) -> Map<String, Value> {
    let mut props = Map::new();
    let mut required = Vec::new();

    for raw in split_top_level_args(params_inner) {
        let param = raw.trim();
        if param.is_empty() || param == "*" || param == "/" || param.starts_with('*') {
            continue;
        }
        let (decl, default_rhs) = split_top_level_eq(param);
        let (name_raw, type_raw) = decl
            .split_once(':')
            .map(|(n, t)| (n.trim(), t.trim()))
            .unwrap_or((decl.trim(), ""));
        if matches!(name_raw, "self" | "cls" | "ctx" | "context") || type_raw.contains("Context") {
            continue;
        }

        let is_optional = default_rhs.is_some()
            || type_raw.contains("Optional[")
            || type_raw.contains("| None")
            || type_raw.contains("None |");
        let json_ty = if type_raw.contains("int") {
            "integer"
        } else if type_raw.contains("float") {
            "number"
        } else if type_raw.contains("bool") {
            "boolean"
        } else if type_raw.contains("list") || type_raw.contains("List") {
            "array"
        } else if type_raw.contains("dict") || type_raw.contains("Dict") {
            "object"
        } else {
            "string"
        };

        let mut p = Map::new();
        p.insert("type".into(), json!(json_ty));
        let desc = extract_kv_string(type_raw, "description")
            .or_else(|| default_rhs.and_then(|d| extract_kv_string(d, "description")));
        if let Some(d) = desc {
            p.insert("description".into(), json!(d));
        }
        props.insert(name_raw.to_string(), Value::Object(p));
        if !is_optional {
            required.push(Value::String(name_raw.to_string()));
        }
    }

    let mut root = empty_object_schema();
    if !props.is_empty() {
        root.insert("properties".into(), Value::Object(props));
    }
    if !required.is_empty() {
        root.insert("required".into(), Value::Array(required));
    }
    root
}

fn extract_python_annotations(dec_args: &str) -> Option<ToolHints> {
    let hints = ToolHints {
        title: None,
        read_only_hint: extract_py_bool(dec_args, "readOnlyHint")
            .or_else(|| extract_py_bool(dec_args, "read_only_hint")),
        destructive_hint: extract_py_bool(dec_args, "destructiveHint")
            .or_else(|| extract_py_bool(dec_args, "destructive_hint")),
        idempotent_hint: extract_py_bool(dec_args, "idempotentHint")
            .or_else(|| extract_py_bool(dec_args, "idempotent_hint")),
        open_world_hint: extract_py_bool(dec_args, "openWorldHint")
            .or_else(|| extract_py_bool(dec_args, "open_world_hint")),
    };
    if hints.has_any_behavior_hint() {
        Some(hints)
    } else {
        None
    }
}

fn extract_py_bool(text: &str, key: &str) -> Option<bool> {
    let idx = text.find(key)?;
    let rest = text[idx + key.len()..]
        .trim_start()
        .trim_start_matches(['"', '\''])
        .trim_start()
        .trim_start_matches(['=', ':'])
        .trim_start();
    if rest.starts_with("True") || rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("False") || rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Go extractor: `mark3labs/mcp-go` (`mcp.NewTool` + functional options) and the
// official `modelcontextprotocol/go-sdk` (`&mcp.Tool{...}` + typed input structs)
// ---------------------------------------------------------------------------

/// Wire annotations `mcp-go` `NewTool` stamps on every tool unless an option overrides them.
fn mcp_go_default_hints() -> ToolHints {
    ToolHints {
        title: None,
        read_only_hint: Some(false),
        destructive_hint: Some(true),
        idempotent_hint: Some(false),
        open_world_hint: Some(true),
    }
}

#[derive(Debug, Clone)]
struct GoField {
    name: String,
    json_type: Option<&'static str>,
    description: Option<String>,
    required: bool,
    enum_values: Vec<Value>,
}

fn scan_go(file_path: &str, src: &str) -> Vec<ToolSpec> {
    // Comments are blanked byte-for-byte so apostrophes or parentheses inside them cannot
    // derail delimiter matching, while every byte offset still maps onto `src`.
    let masked = mask_go_comments(src);
    let code = masked.as_str();
    let consts = parse_go_string_consts(code);
    let structs = parse_go_structs(code);
    let mut tools = Vec::new();

    // Pattern A: mcp-go `mcp.NewTool(name, opts...)` and `mcp.NewToolWithRawSchema(name, desc, raw)`.
    for ctor in ["NewTool(", "NewToolWithRawSchema("] {
        let mut search_from = 0usize;
        while let Some(rel) = code[search_from..].find(ctor) {
            let pos = search_from + rel;
            let open = pos + ctor.len() - 1;
            if !is_go_ident_boundary(code, pos) {
                search_from = open + 1;
                continue;
            }
            let Some(close) = find_balanced(code, open, b'(', b')') else {
                break;
            };
            let args = split_top_level_args(&code[open + 1..close]);
            if let Some(name) = args.first().and_then(|a| parse_go_string_expr(a, &consts)) {
                let spec = if ctor == "NewTool(" {
                    build_mcp_go_tool(name, &args[1..], &structs, &consts)
                } else {
                    let desc = args.get(1).and_then(|a| parse_go_string_expr(a, &consts));
                    let schema = args
                        .get(2)
                        .and_then(|a| parse_go_raw_json_schema(a, &consts))
                        .unwrap_or_else(empty_object_schema);
                    ToolSpec::new(name, desc, schema)
                };
                let loc = byte_to_location(file_path, src, go_qualified_start(code, pos));
                tools.push(spec.with_source_location(loc));
            }
            search_from = close + 1;
        }
    }

    // Pattern B: go-sdk `mcp.AddTool(server, &mcp.Tool{Name: ..., Description: ...}, handler)`
    // (also plain `mcp.Tool{...}` literals in mcp-go code).
    let mut search_from = 0usize;
    while let Some(rel) = code[search_from..].find("Tool{") {
        let pos = search_from + rel;
        let brace = pos + "Tool".len();
        // Require a package qualifier (`mcp.Tool{`) so `ServerTool{` or `myTool{` never match.
        if pos == 0 || code.as_bytes()[pos - 1] != b'.' {
            search_from = brace + 1;
            continue;
        }
        let Some(end) = find_balanced(code, brace, b'{', b'}') else {
            break;
        };
        let fields = parse_go_composite_fields(&code[brace + 1..end]);
        if let Some(name) = fields
            .get("Name")
            .and_then(|v| parse_go_string_expr(v, &consts))
        {
            let desc = fields
                .get("Description")
                .and_then(|v| parse_go_string_expr(v, &consts));
            let schema = fields
                .get("InputSchema")
                .and_then(|v| {
                    // `InputSchema: schema` refers to a local `schema := &jsonschema.Schema{...}`.
                    let v = find_go_local_assignment(code, pos, v).unwrap_or(v);
                    parse_go_raw_json_schema(v, &consts).or_else(|| {
                        match go_literal_to_json(v, &consts) {
                            Some(Value::Object(map)) => Some(map),
                            _ => None,
                        }
                    })
                })
                .or_else(|| {
                    go_handler_after_literal(code, end)
                        .and_then(|h| resolve_go_handler_input(code, h))
                        .and_then(|ty| go_struct_schema(ty, &structs))
                })
                .unwrap_or_else(empty_object_schema);
            let mut spec = ToolSpec::new(name, desc, schema).with_source_location(
                byte_to_location(file_path, src, go_qualified_start(code, pos)),
            );
            if let Some(title) = fields
                .get("Title")
                .and_then(|v| parse_go_string_expr(v, &consts))
            {
                spec = spec.with_title(title);
            }
            if let Some(ann) = fields.get("Annotations") {
                let hints = parse_go_annotation_literal(ann, &consts, true);
                if hints.has_any_behavior_hint() || hints.title.is_some() {
                    spec = spec.with_annotations(hints);
                }
            }
            tools.push(spec);
        }
        search_from = end + 1;
    }

    tools.sort_by_key(|t| t.source_location.as_ref().map(|l| (l.line, l.column)));
    tools
}

fn build_mcp_go_tool(
    name: String,
    opts: &[&str],
    structs: &BTreeMap<String, Vec<GoField>>,
    consts: &BTreeMap<String, String>,
) -> ToolSpec {
    let mut description = None;
    let mut title = None;
    let mut hints = mcp_go_default_hints();
    let mut props = Map::new();
    let mut required: Vec<Value> = Vec::new();
    let mut override_schema: Option<Map<String, Value>> = None;

    // Options apply in call order, exactly like `mcp-go` folds them onto the tool.
    for opt in opts {
        let Some((func, type_arg, inner)) = go_call_parts(opt) else {
            continue;
        };
        match func {
            "WithDescription" => description = parse_go_string_expr(inner, consts),
            "WithToolTitle" => title = parse_go_string_expr(inner, consts),
            "WithTitleAnnotation" => hints.title = parse_go_string_expr(inner, consts),
            "WithReadOnlyHintAnnotation" => {
                if let Some(v) = parse_go_bool(inner) {
                    hints.read_only_hint = Some(v);
                }
            }
            "WithDestructiveHintAnnotation" => {
                if let Some(v) = parse_go_bool(inner) {
                    hints.destructive_hint = Some(v);
                }
            }
            "WithIdempotentHintAnnotation" => {
                if let Some(v) = parse_go_bool(inner) {
                    hints.idempotent_hint = Some(v);
                }
            }
            "WithOpenWorldHintAnnotation" => {
                if let Some(v) = parse_go_bool(inner) {
                    hints.open_world_hint = Some(v);
                }
            }
            "WithoutDefaultAnnotations" => hints = ToolHints::default(),
            "WithToolAnnotation" => hints = parse_go_annotation_literal(inner, consts, false),
            "WithString" | "WithNumber" | "WithInteger" | "WithBoolean" | "WithObject"
            | "WithArray" | "WithAny" => {
                if let Some((pname, prop, is_required)) = parse_mcp_go_property(func, inner, consts)
                {
                    if is_required && !required.iter().any(|r| r == &Value::String(pname.clone())) {
                        required.push(Value::String(pname.clone()));
                    }
                    props.insert(pname, prop);
                }
            }
            "WithInputSchema" => {
                override_schema = type_arg.and_then(|t| go_struct_schema(t, structs));
            }
            "WithRawInputSchema" => override_schema = parse_go_raw_json_schema(inner, consts),
            _ => {}
        }
    }

    let schema = override_schema.unwrap_or_else(|| {
        let mut root = empty_object_schema();
        if !props.is_empty() {
            root.insert("properties".into(), Value::Object(props));
        }
        if !required.is_empty() {
            root.insert("required".into(), Value::Array(required));
        }
        root
    });

    let mut spec = ToolSpec::new(name, description, schema);
    if let Some(t) = title {
        spec = spec.with_title(t);
    }
    if hints.has_any_behavior_hint() || hints.title.is_some() {
        spec = spec.with_annotations(hints);
    }
    spec
}

fn parse_mcp_go_property(
    func: &str,
    inner: &str,
    consts: &BTreeMap<String, String>,
) -> Option<(String, Value, bool)> {
    let args = split_top_level_args(inner);
    let pname = parse_go_string_expr(args.first()?, consts)?;
    let mut prop = Map::new();
    let json_type = match func {
        "WithString" => Some("string"),
        "WithNumber" => Some("number"),
        "WithInteger" => Some("integer"),
        "WithBoolean" => Some("boolean"),
        "WithObject" => Some("object"),
        "WithArray" => Some("array"),
        _ => None,
    };
    if let Some(t) = json_type {
        prop.insert("type".into(), json!(t));
    }
    let is_required = apply_mcp_go_property_options(&mut prop, &args[1..], consts);
    Some((pname, Value::Object(prop), is_required))
}

/// Applies `mcp-go` `PropertyOption`s to a property schema; returns whether `mcp.Required()` was set.
fn apply_mcp_go_property_options(
    prop: &mut Map<String, Value>,
    opts: &[&str],
    consts: &BTreeMap<String, String>,
) -> bool {
    let mut is_required = false;
    for opt in opts {
        let Some((func, _, inner)) = go_call_parts(opt) else {
            continue;
        };
        match func {
            "Required" => is_required = true,
            "Description" | "Title" | "Pattern" | "DefaultString" => {
                let key = match func {
                    "Description" => "description",
                    "Title" => "title",
                    "Pattern" => "pattern",
                    _ => "default",
                };
                if let Some(v) = parse_go_string_expr(inner, consts) {
                    prop.insert(key.into(), json!(v));
                }
            }
            "Enum" => {
                let raw = split_top_level_args(inner);
                let vals: Vec<Value> = raw
                    .iter()
                    .filter_map(|v| parse_go_string_expr(v, consts))
                    .map(Value::String)
                    .collect();
                // Only record enums we fully resolved, so `Enum(values...)` never reads as `enum: []`.
                if vals.len() == raw.iter().filter(|r| !r.trim().is_empty()).count() {
                    prop.insert("enum".into(), Value::Array(vals));
                }
            }
            "DefaultNumber" | "DefaultBool" => {
                if let Some(v) = parse_go_scalar(inner) {
                    prop.insert("default".into(), v);
                }
            }
            "Min" | "Max" | "MinLength" | "MaxLength" | "MinItems" | "MaxItems"
            | "MinProperties" | "MaxProperties" => {
                let key = match func {
                    "Min" => "minimum",
                    "Max" => "maximum",
                    "MinLength" => "minLength",
                    "MaxLength" => "maxLength",
                    "MinItems" => "minItems",
                    "MaxItems" => "maxItems",
                    "MinProperties" => "minProperties",
                    _ => "maxProperties",
                };
                if let Some(v) = parse_go_scalar(inner).filter(Value::is_number) {
                    prop.insert(key.into(), v);
                }
            }
            "WithStringItems" | "WithNumberItems" | "WithIntegerItems" | "WithBooleanItems" => {
                let item_type = match func {
                    "WithStringItems" => "string",
                    "WithNumberItems" => "number",
                    "WithIntegerItems" => "integer",
                    _ => "boolean",
                };
                let mut items = Map::new();
                items.insert("type".into(), json!(item_type));
                apply_mcp_go_property_options(&mut items, &split_top_level_args(inner), consts);
                prop.insert("items".into(), Value::Object(items));
            }
            "WithStringEnumItems" => {
                let mut items = Map::new();
                items.insert("type".into(), json!("string"));
                if let Some(open) = inner.find('{') {
                    if let Some(close) = find_balanced(inner, open, b'{', b'}') {
                        let vals: Vec<Value> = split_top_level_args(&inner[open + 1..close])
                            .iter()
                            .filter_map(|v| parse_go_string_expr(v, consts))
                            .map(Value::String)
                            .collect();
                        items.insert("enum".into(), Value::Array(vals));
                    }
                }
                prop.insert("items".into(), Value::Object(items));
            }
            _ => {}
        }
    }
    is_required
}

fn parse_go_annotation_literal(
    expr: &str,
    consts: &BTreeMap<String, String>,
    omit_plain_false: bool,
) -> ToolHints {
    let mut hints = ToolHints::default();
    let Some(open) = expr.find('{') else {
        return hints;
    };
    let Some(close) = find_balanced(expr, open, b'{', b'}') else {
        return hints;
    };
    for (key, value) in parse_go_composite_fields(&expr[open + 1..close]) {
        match key {
            "Title" => hints.title = parse_go_string_expr(value, consts),
            // go-sdk declares `ReadOnlyHint` / `IdempotentHint` as plain `bool` with `omitempty`,
            // so a literal `false` never reaches the wire.
            "ReadOnlyHint" => hints.read_only_hint = go_hint_value(value, omit_plain_false),
            "DestructiveHint" => hints.destructive_hint = go_hint_value(value, false),
            "IdempotentHint" => hints.idempotent_hint = go_hint_value(value, omit_plain_false),
            "OpenWorldHint" => hints.open_world_hint = go_hint_value(value, false),
            _ => {}
        }
    }
    hints
}

fn go_hint_value(value: &str, omit_plain_false: bool) -> Option<bool> {
    let v = value.trim();
    let mut words = v.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
    if words.clone().any(|w| w == "true") {
        Some(true)
    } else if words.any(|w| w == "false") {
        if omit_plain_false && v == "false" {
            None
        } else {
            Some(false)
        }
    } else {
        None
    }
}

fn parse_go_bool(expr: &str) -> Option<bool> {
    match expr.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn parse_go_scalar(expr: &str) -> Option<Value> {
    let e = expr.trim();
    if let Some(b) = parse_go_bool(e) {
        return Some(Value::Bool(b));
    }
    if let Ok(i) = e.parse::<i64>() {
        return Some(json!(i));
    }
    e.parse::<f64>()
        .ok()
        .and_then(serde_json::Number::from_f64)
        .map(Value::Number)
}

/// Splits `pkg.Func[T](args)` into (`Func`, `Some("T")`, `args`).
fn go_call_parts(expr: &str) -> Option<(&str, Option<&str>, &str)> {
    let e = expr.trim();
    let open = e.find('(')?;
    let mut head = e[..open].trim_end();
    let mut type_arg = None;
    if let Some(lb) = head.find('[') {
        if head.ends_with(']') {
            type_arg = Some(head[lb + 1..head.len() - 1].trim());
        }
        head = &head[..lb];
    }
    let name = head.rsplit('.').next()?.trim();
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let close = find_balanced(e, open, b'(', b')')?;
    Some((name, type_arg, &e[open + 1..close]))
}

/// Parses `Key: value` entries of a Go composite literal body into a map of raw value slices.
fn parse_go_composite_fields(body: &str) -> BTreeMap<&str, &str> {
    let mut out = BTreeMap::new();
    for entry in split_top_level_args(body) {
        if let Some((key, value)) = entry.split_once(':') {
            let key = key.trim();
            if !key.is_empty() && key.chars().all(|c| c.is_alphanumeric() || c == '_') {
                out.entry(key).or_insert(value.trim());
            }
        }
    }
    out
}

/// Resolves a Go string expression: literals (`"..."`, raw `` `...` ``), `+` concatenation,
/// and identifiers bound to string constants in the same file.
fn parse_go_string_expr(expr: &str, consts: &BTreeMap<String, String>) -> Option<String> {
    let mut out = String::new();
    for part in split_go_concat(expr) {
        let p = part.trim();
        if let Some(raw) = p.strip_prefix('`') {
            let end = raw.find('`')?;
            if !raw[end + 1..].trim().is_empty() {
                return None;
            }
            out.push_str(&raw[..end]);
        } else if p.starts_with('"') {
            out.push_str(&parse_quoted_string(p)?);
        } else if let Some(v) = consts.get(p) {
            out.push_str(v);
        } else {
            // `string(NameConst)`, `strings.TrimSpace(...)`, or translation helpers such as
            // github-mcp-server's `t("TOOL_X_DESCRIPTION", "default text")`.
            out.push_str(&resolve_go_string_call(p, consts)?);
        }
    }
    if out.is_empty() && expr.trim().is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Resolves a call whose last argument is a static string; formatting calls are rejected because
/// their output differs from any single argument.
fn resolve_go_string_call(expr: &str, consts: &BTreeMap<String, String>) -> Option<String> {
    let (func, _, inner) = go_call_parts(expr)?;
    if func.starts_with("Sprint")
        || matches!(func, "Errorf" | "RawMessage")
        || !expr.trim_end().ends_with(')')
    {
        return None;
    }
    let last = split_top_level_args(inner).pop()?;
    parse_go_string_expr(last, consts)
}

fn split_go_concat(s: &str) -> Vec<&str> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut in_quote: Option<u8> = None;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && q != b'`' {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'`' | b'\'' => in_quote = Some(b),
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b'+' if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&s[start..]);
    out
}

/// Collects `name = "literal"` string constants/variables (including `+` continuation lines)
/// for identifier resolution.
fn parse_go_string_consts(code: &str) -> BTreeMap<String, String> {
    let mut consts = BTreeMap::new();
    let lines: Vec<&str> = code.lines().collect();
    let mut idx = 0usize;
    while idx < lines.len() {
        let mut joined = lines[idx].trim().to_string();
        idx += 1;
        while joined.ends_with('+') && idx < lines.len() {
            joined.push(' ');
            joined.push_str(lines[idx].trim());
            idx += 1;
        }
        let line = joined.as_str();
        let line = line
            .strip_prefix("const ")
            .or_else(|| line.strip_prefix("var "))
            .unwrap_or(line)
            .trim();
        let Some((lhs, rhs)) = line.split_once('=') else {
            continue;
        };
        if rhs.starts_with('=') {
            continue;
        }
        let lhs = lhs.trim().trim_end_matches(':').trim();
        let mut tokens = lhs.split_whitespace();
        let Some(ident) = tokens.next() else {
            continue;
        };
        // `name = "x"`, `name string = "x"`, or a named string type such as `ADD MCPTool = "add"`.
        let typed_ok = match tokens.next() {
            None => true,
            Some(ty) => {
                tokens.next().is_none()
                    && ty
                        .chars()
                        .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
            }
        };
        let valid_ident = ident
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
            && ident.chars().all(|c| c.is_alphanumeric() || c == '_');
        if !typed_ok || !valid_ident {
            continue;
        }
        if let Some(value) = parse_go_string_expr(rhs, &consts) {
            consts.entry(ident.to_string()).or_insert(value);
        }
    }
    consts
}

/// Converts a static Go value expression into JSON: `&jsonschema.Schema{Type: ..., Properties:
/// map[string]*jsonschema.Schema{...}}`, mcp-go `ToolInputSchema{...}` / `map[string]any{...}`
/// literals, slices, strings, numbers, booleans, and single-argument wrappers (`jsonschema.Ptr(x)`).
/// Entries whose values cannot be resolved statically are dropped rather than guessed.
fn go_literal_to_json(expr: &str, consts: &BTreeMap<String, String>) -> Option<Value> {
    let e = expr.trim().trim_start_matches('&').trim();
    if e.is_empty() {
        return None;
    }
    if let Some(s) = parse_go_string_expr(e, consts) {
        return Some(Value::String(s));
    }
    if let Some(v) = parse_go_scalar(e) {
        return Some(v);
    }
    if e == "nil" {
        return None;
    }

    // Composite literal: optional type prefix (`map[string]any`, `[]string`, `jsonschema.Schema`)
    // followed by a braced body, with no call parentheses before the brace.
    if let Some(brace) = e.find('{') {
        let prefix = e[..brace].trim();
        if !prefix.contains('(') && e.ends_with('}') {
            let close = find_balanced(e, brace, b'{', b'}')?;
            let body = &e[brace + 1..close];
            let entries: Vec<&str> = split_top_level_args(body)
                .into_iter()
                .filter(|x| !x.trim().is_empty())
                .collect();
            if prefix.starts_with("[]") {
                let mut items = Vec::new();
                for item in entries {
                    items.push(go_literal_to_json(item, consts)?);
                }
                return Some(Value::Array(items));
            }
            let mut obj = Map::new();
            for entry in entries {
                let Some((key, value)) = split_go_keyed_entry(entry) else {
                    continue;
                };
                let json_key = if key.starts_with('"') || key.starts_with('`') {
                    match parse_go_string_expr(key, consts) {
                        Some(k) => k,
                        None => continue,
                    }
                } else if key.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    go_field_to_json_key(key)
                } else {
                    continue;
                };
                if let Some(v) = go_literal_to_json(value, consts) {
                    obj.insert(json_key, v);
                }
            }
            return Some(Value::Object(obj));
        }
    }

    if let Some((func, _, inner)) = go_call_parts(e) {
        if func == "RawMessage" {
            let text = parse_go_string_expr(inner, consts)?;
            return serde_json::from_str(&text).ok();
        }
        let args = split_top_level_args(inner);
        if args.len() == 1 {
            return go_literal_to_json(args[0], consts);
        }
    }
    None
}

/// Finds the right-hand side of the nearest preceding `ident := expr` / `ident = expr`.
fn find_go_local_assignment<'a>(code: &'a str, before: usize, ident: &str) -> Option<&'a str> {
    let ident = ident.trim();
    if ident.is_empty() || !ident.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let bytes = code.as_bytes();
    let mut end = before.min(code.len());
    while let Some(pos) = code[..end].rfind(ident) {
        end = pos;
        let after = pos + ident.len();
        if !is_go_ident_boundary(code, pos)
            || bytes
                .get(after)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
        {
            continue;
        }
        let rest = code[after..].trim_start();
        let Some(rhs) = rest
            .strip_prefix(":=")
            .or_else(|| rest.strip_prefix('=').filter(|r| !r.starts_with('=')))
        else {
            continue;
        };
        let start = code.len() - rhs.trim_start().len();
        let line_end = code[start..].find('\n').map_or(code.len(), |n| start + n);
        return match code[start..line_end].find('{') {
            Some(rel) => {
                let close = find_balanced(code, start + rel, b'{', b'}')?;
                Some(code[start..=close].trim())
            }
            None => Some(code[start..line_end].trim()),
        };
    }
    None
}

/// Splits a composite-literal entry at its top-level `key:` colon (quotes and nesting aware).
fn split_go_keyed_entry(entry: &str) -> Option<(&str, &str)> {
    let bytes = entry.as_bytes();
    let mut depth = 0usize;
    let mut in_quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && q != b'`' {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'`' | b'\'' => in_quote = Some(b),
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b':' if depth == 0 => return Some((entry[..i].trim(), entry[i + 1..].trim())),
            _ => {}
        }
        i += 1;
    }
    None
}

/// Maps Go struct field names of schema types onto JSON Schema keywords (`MinLength` -> `minLength`).
fn go_field_to_json_key(field: &str) -> String {
    match field {
        "Types" => "type".into(),
        "Ref" => "$ref".into(),
        "Defs" => "$defs".into(),
        "Schema" => "$schema".into(),
        "ID" => "$id".into(),
        _ => {
            let mut chars = field.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_lowercase().chain(chars).collect()
            })
        }
    }
}

/// Extracts a JSON object from `json.RawMessage(`...`)`, `[]byte("...")`, or a string constant.
fn parse_go_raw_json_schema(
    expr: &str,
    consts: &BTreeMap<String, String>,
) -> Option<Map<String, Value>> {
    let e = expr.trim();
    let text = if e.starts_with('"') || e.starts_with('`') {
        parse_go_string_expr(e, consts)?
    } else if let Some((_, _, inner)) = go_call_parts(e) {
        return parse_go_raw_json_schema(inner, consts);
    } else {
        parse_go_string_expr(e, consts)?
    };
    match serde_json::from_str::<Value>(&text).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn parse_go_structs(code: &str) -> BTreeMap<String, Vec<GoField>> {
    const KEYWORDS: &[&str] = &["chan", "func", "interface", "map", "return", "type", "var"];
    let bytes = code.as_bytes();
    let mut out = BTreeMap::new();
    let mut search_from = 0usize;
    while let Some(rel) = code[search_from..].find("struct") {
        let pos = search_from + rel;
        let after = pos + "struct".len();
        search_from = after;
        if !is_go_ident_boundary(code, pos)
            || bytes
                .get(after)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
        {
            continue;
        }
        let before = code[..pos].trim_end();
        let name_len = before
            .bytes()
            .rev()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_')
            .count();
        let name = &before[before.len() - name_len..];
        if name.is_empty() || name.as_bytes()[0].is_ascii_digit() || KEYWORDS.contains(&name) {
            continue;
        }
        let rest = &code[after..];
        let brace = after + (rest.len() - rest.trim_start().len());
        if bytes.get(brace) != Some(&b'{') {
            continue;
        }
        let Some(end) = find_balanced(code, brace, b'{', b'}') else {
            break;
        };
        out.entry(name.to_string())
            .or_insert_with(|| parse_go_struct_fields(&code[brace + 1..end]));
        // Continue inside the body so nested named struct types are also indexed.
        search_from = brace + 1;
    }
    out
}

fn parse_go_struct_fields(body: &str) -> Vec<GoField> {
    let mut fields = Vec::new();
    let mut depth = 0i64;
    for raw in body.lines() {
        let line = raw.trim();
        let (decl, tag) = match (line.find('`'), line.rfind('`')) {
            (Some(a), Some(z)) if z > a => (line[..a].trim(), &line[a + 1..z]),
            _ => (line, ""),
        };
        let delta = decl.matches('{').count() as i64 - decl.matches('}').count() as i64;
        if depth > 0 {
            depth = (depth + delta).max(0);
            continue;
        }
        if delta > 0 {
            depth = delta;
        }
        let tokens: Vec<&str> = decl.split_whitespace().collect();
        let mut name_end = 0usize;
        while name_end < tokens.len() && tokens[name_end].ends_with(',') {
            name_end += 1;
        }
        // Embedded fields (`Base`, `*Base`) and blank lines carry no named property.
        if name_end + 1 >= tokens.len() {
            continue;
        }
        let go_type = tokens[name_end + 1..].join(" ");
        let json_type = if delta > 0 && go_type.starts_with("struct") {
            Some("object")
        } else {
            go_type_to_json_type(&go_type)
        };

        let json_tag = go_struct_tag(tag, "json").unwrap_or("");
        let mut json_parts = json_tag.split(',');
        let json_name = json_parts.next().unwrap_or("").trim();
        let omit = json_parts.any(|f| matches!(f.trim(), "omitempty" | "omitzero"));
        if json_name == "-" && !json_tag.contains(',') {
            continue;
        }

        let (mut description, tag_required, enum_values) =
            parse_go_jsonschema_tag(go_struct_tag(tag, "jsonschema").unwrap_or(""));
        if let Some(d) = go_struct_tag(tag, "jsonschema_description")
            .or_else(|| go_struct_tag(tag, "description"))
        {
            if !d.trim().is_empty() {
                description = Some(d.trim().to_string());
            }
        }

        for field_name in tokens[..=name_end].iter().map(|t| t.trim_end_matches(',')) {
            // encoding/json only serializes exported fields.
            if !field_name.chars().next().is_some_and(char::is_uppercase) {
                continue;
            }
            let name = if json_name.is_empty() || json_name == "-" {
                field_name.to_string()
            } else {
                json_name.to_string()
            };
            fields.push(GoField {
                name,
                json_type,
                description: description.clone(),
                required: tag_required || !omit,
                enum_values: enum_values.clone(),
            });
        }
    }
    fields
}

/// Reads a `jsonschema:"..."` tag. Supports google/jsonschema-go (whole tag = description) and
/// invopop/jsonschema (`required,description=...,enum=a,enum=b`).
fn parse_go_jsonschema_tag(value: &str) -> (Option<String>, bool, Vec<Value>) {
    let v = value.trim();
    if v.is_empty() {
        return (None, false, Vec::new());
    }
    let first = v.split(',').next().unwrap_or("").trim();
    let is_keyword_style = first == "required"
        || first.split_once('=').is_some_and(|(k, _)| {
            !k.is_empty() && k.chars().all(|c| c.is_ascii_lowercase() || c == '_')
        });
    if !is_keyword_style {
        return (Some(v.to_string()), false, Vec::new());
    }
    let mut description = None;
    let mut required = false;
    let mut enums = Vec::new();
    for part in split_unescaped_commas(v) {
        let part = part.trim();
        if part == "required" {
            required = true;
        } else if let Some(d) = part.strip_prefix("description=") {
            description = Some(d.replace("\\,", ","));
        } else if let Some(e) = part.strip_prefix("enum=") {
            enums.push(Value::String(e.replace("\\,", ",")));
        }
    }
    (description, required, enums)
}

fn split_unescaped_commas(s: &str) -> Vec<&str> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    for i in 0..bytes.len() {
        if bytes[i] == b',' && (i == 0 || bytes[i - 1] != b'\\') {
            out.push(&s[start..i]);
            start = i + 1;
        }
    }
    out.push(&s[start..]);
    out
}

fn go_struct_tag<'a>(tag: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("{key}:\"");
    let bytes = tag.as_bytes();
    let mut search_from = 0usize;
    while let Some(rel) = tag[search_from..].find(&needle) {
        let pos = search_from + rel;
        if pos == 0 || bytes[pos - 1].is_ascii_whitespace() {
            let start = pos + needle.len();
            let mut i = start;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    return Some(&tag[start..i]);
                }
                i += 1;
            }
            return None;
        }
        search_from = pos + needle.len();
    }
    None
}

fn go_type_to_json_type(ty: &str) -> Option<&'static str> {
    let t = ty.trim().trim_start_matches('*');
    if t == "[]byte" {
        return Some("string");
    }
    if t.starts_with('[') {
        return Some("array");
    }
    if t.starts_with("map[") {
        return Some("object");
    }
    match t {
        "string" | "time.Time" | "time.Duration" => Some("string"),
        "bool" => Some("boolean"),
        "int" | "int8" | "int16" | "int32" | "int64" | "uint" | "uint8" | "uint16" | "uint32"
        | "uint64" | "uintptr" | "byte" | "rune" => Some("integer"),
        "float32" | "float64" => Some("number"),
        "any" | "interface{}" | "json.RawMessage" => None,
        _ => Some("object"),
    }
}

fn go_struct_schema(
    type_name: &str,
    structs: &BTreeMap<String, Vec<GoField>>,
) -> Option<Map<String, Value>> {
    let fields = structs.get(normalize_go_type_name(type_name))?;
    let mut props = Map::new();
    let mut required = Vec::new();
    for f in fields {
        let mut p = Map::new();
        if let Some(t) = f.json_type {
            p.insert("type".into(), json!(t));
        }
        if let Some(d) = &f.description {
            p.insert("description".into(), json!(d));
        }
        if !f.enum_values.is_empty() {
            p.insert("enum".into(), Value::Array(f.enum_values.clone()));
        }
        props.insert(f.name.clone(), Value::Object(p));
        if f.required {
            required.push(Value::String(f.name.clone()));
        }
    }
    let mut root = empty_object_schema();
    if !props.is_empty() {
        root.insert("properties".into(), Value::Object(props));
    }
    if !required.is_empty() {
        root.insert("required".into(), Value::Array(required));
    }
    Some(root)
}

/// Normalizes `*pkg.Input`, `mcp.CallToolParamsFor[Input]`, or `pkg.Input` to `Input`.
fn normalize_go_type_name(ty: &str) -> &str {
    let mut t = ty.trim();
    if let (Some(lb), Some(rb)) = (t.find('['), t.rfind(']')) {
        if lb > 0 && rb > lb {
            t = t[lb + 1..rb].split(',').next().unwrap_or("").trim();
        }
    }
    t.trim_start_matches('*')
        .rsplit('.')
        .next()
        .unwrap_or(t)
        .trim()
}

/// Returns the handler argument that follows a `&mcp.Tool{...}` literal inside an `AddTool` call.
fn go_handler_after_literal(code: &str, literal_end: usize) -> Option<&str> {
    let rest = code.get(literal_end + 1..)?.trim_start();
    let rest = rest.strip_prefix(',')?.trim_start();
    let bytes = rest.as_bytes();
    let mut depth = 0usize;
    let mut in_quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && q != b'`' {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'`' | b'\'' => in_quote = Some(b),
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' if depth == 0 => break,
            b')' | b']' | b'}' => depth -= 1,
            b',' if depth == 0 => break,
            _ => {}
        }
        i += 1;
    }
    let handler = rest[..i].trim();
    (!handler.is_empty()).then_some(handler)
}

/// Finds the input type of a go-sdk typed handler (its last parameter).
fn resolve_go_handler_input<'a>(code: &'a str, handler: &'a str) -> Option<&'a str> {
    let params = if handler.starts_with("func") {
        let open = handler.find('(')?;
        let close = find_balanced(handler, open, b'(', b')')?;
        &handler[open + 1..close]
    } else {
        let ident = handler.rsplit('.').next()?.trim();
        if ident.is_empty() || !ident.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return None;
        }
        find_go_func_params(code, ident)?
    };
    let last = split_top_level_args(params).pop()?.trim();
    let ty = last
        .split_once(char::is_whitespace)
        .map_or(last, |(_, t)| t.trim());
    (!ty.is_empty()).then_some(ty)
}

fn find_go_func_params<'a>(code: &'a str, name: &str) -> Option<&'a str> {
    let bytes = code.as_bytes();
    let mut search_from = 0usize;
    while let Some(rel) = code[search_from..].find("func ") {
        let pos = search_from + rel;
        search_from = pos + "func ".len();
        if !is_go_ident_boundary(code, pos) {
            continue;
        }
        let mut p = skip_ascii_ws(code, search_from);
        if bytes.get(p) == Some(&b'(') {
            // Method receiver.
            p = skip_ascii_ws(code, find_balanced(code, p, b'(', b')')? + 1);
        }
        let ident_len = code[p..]
            .bytes()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_')
            .count();
        if &code[p..p + ident_len] != name {
            continue;
        }
        p += ident_len;
        if bytes.get(p) == Some(&b'[') {
            p = find_balanced(code, p, b'[', b']')? + 1;
        }
        p = skip_ascii_ws(code, p);
        if bytes.get(p) != Some(&b'(') {
            continue;
        }
        let close = find_balanced(code, p, b'(', b')')?;
        return Some(&code[p + 1..close]);
    }
    None
}

fn skip_ascii_ws(code: &str, mut p: usize) -> usize {
    while code.as_bytes().get(p).is_some_and(u8::is_ascii_whitespace) {
        p += 1;
    }
    p
}

fn is_go_ident_boundary(code: &str, pos: usize) -> bool {
    pos == 0 || {
        let prev = code.as_bytes()[pos - 1];
        !prev.is_ascii_alphanumeric() && prev != b'_'
    }
}

/// Walks back over a `pkg.` qualifier so locations point at `mcp.NewTool` / `mcp.Tool{`.
fn go_qualified_start(code: &str, pos: usize) -> usize {
    let bytes = code.as_bytes();
    let mut start = pos;
    while start > 0
        && (bytes[start - 1].is_ascii_alphanumeric() || matches!(bytes[start - 1], b'_' | b'.'))
    {
        start -= 1;
    }
    start
}

/// Replaces Go `//` and `/* */` comment bytes with spaces (newlines kept), preserving offsets.
fn mask_go_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            q @ (b'"' | b'\'') => {
                i += 1;
                while i < bytes.len() && bytes[i] != q && bytes[i] != b'\n' {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i += 1;
            }
            b'`' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'`' {
                    i += 1;
                }
                i += 1;
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    out[i] = b' ';
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let start = i;
                i += 2;
                while i < bytes.len() && !(bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/')) {
                    i += 1;
                }
                let end = (i + 2).min(bytes.len());
                for b in &mut out[start..end] {
                    if *b != b'\n' {
                        *b = b' ';
                    }
                }
                i = end;
            }
            _ => i += 1,
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| src.to_string())
}

// ---------------------------------------------------------------------------
// Shared balanced-delimiter & string literal utilities
// ---------------------------------------------------------------------------

fn empty_object_schema() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("type".into(), json!("object"));
    m
}

fn byte_to_location(file: &str, src: &str, byte_offset: usize) -> SourceLocation {
    let clamped = byte_offset.min(src.len());
    let prefix = &src[..clamped];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let last_nl = prefix.rfind('\n').map(|p| p + 1).unwrap_or(0);
    let column = prefix[last_nl..].chars().count() + 1;
    SourceLocation {
        file: file.to_string(),
        line,
        column,
    }
}

fn find_balanced(src: &str, open_idx: usize, open_ch: u8, close_ch: u8) -> Option<usize> {
    let bytes = src.as_bytes();
    if bytes.get(open_idx).copied() != Some(open_ch) {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open_idx;
    let mut in_quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' || b == b'`' {
            in_quote = Some(b);
            i += 1;
            continue;
        }
        if b == open_ch {
            depth += 1;
        } else if b == close_ch {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn split_top_level_args(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut depth_p = 0usize;
    let mut depth_b = 0usize;
    let mut depth_c = 0usize;
    let mut in_quote: Option<u8> = None;
    let mut start = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' | b'`' => in_quote = Some(b),
            b'(' => depth_p += 1,
            b')' => depth_p = depth_p.saturating_sub(1),
            b'[' => depth_b += 1,
            b']' => depth_b = depth_b.saturating_sub(1),
            b'{' => depth_c += 1,
            b'}' => depth_c = depth_c.saturating_sub(1),
            b',' if depth_p == 0 && depth_b == 0 && depth_c == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

fn split_top_level_eq(s: &str) -> (&str, Option<&str>) {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut in_quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => in_quote = Some(b),
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b'=' if depth == 0 => return (&s[..i], Some(s[i + 1..].trim())),
            _ => {}
        }
        i += 1;
    }
    (s, None)
}

fn parse_quoted_string(s: &str) -> Option<String> {
    let trimmed = s.trim();
    let first = trimmed.as_bytes().first().copied()?;
    if first != b'"' && first != b'\'' && first != b'`' {
        return None;
    }
    let mut out = String::new();
    let mut chars = trimmed[1..].chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(esc) = chars.next() {
                match esc {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'r' => out.push('\r'),
                    other => out.push(other),
                }
            }
        } else if c as u8 == first && c.is_ascii() {
            return Some(out);
        } else {
            out.push(c);
        }
    }
    None
}

fn extract_kv_string(text: &str, key: &str) -> Option<String> {
    let mut search = 0usize;
    while let Some(rel) = text[search..].find(key) {
        let pos = search + rel;
        let prev_ok = pos == 0
            || !text.as_bytes()[pos - 1].is_ascii_alphanumeric()
                && text.as_bytes()[pos - 1] != b'_';
        if prev_ok {
            let after = text[pos + key.len()..].trim_start();
            if let Some(rhs) = after.strip_prefix('=') {
                if let Some(val) = parse_quoted_string(rhs.trim_start()) {
                    return Some(val);
                }
            }
        }
        search = pos + key.len();
    }
    None
}

fn extract_kv_bool(text: &str, key: &str) -> Option<bool> {
    let mut search = 0usize;
    while let Some(rel) = text[search..].find(key) {
        let pos = search + rel;
        let prev_ok = pos == 0
            || !text.as_bytes()[pos - 1].is_ascii_alphanumeric()
                && text.as_bytes()[pos - 1] != b'_';
        if prev_ok {
            let after = text[pos + key.len()..].trim_start();
            if let Some(rhs) = after.strip_prefix('=') {
                let v = rhs.trim_start();
                if v.starts_with("true") {
                    return Some(true);
                }
                if v.starts_with("false") {
                    return Some(false);
                }
            }
        }
        search = pos + key.len();
    }
    None
}

fn extract_js_string_prop(obj: &str, key: &str) -> Option<String> {
    let mut search = 0usize;
    while let Some(rel) = obj[search..].find(key) {
        let pos = search + rel;
        let after = obj[pos + key.len()..]
            .trim_start()
            .trim_start_matches(['"', '\''])
            .trim_start();
        if let Some(rhs) = after.strip_prefix(':') {
            if let Some(val) = parse_quoted_string(rhs.trim_start()) {
                return Some(val);
            }
        }
        search = pos + key.len();
    }
    None
}

fn extract_js_bool_prop(obj: &str, key: &str) -> Option<bool> {
    let mut search = 0usize;
    while let Some(rel) = obj[search..].find(key) {
        let pos = search + rel;
        let after = obj[pos + key.len()..]
            .trim_start()
            .trim_start_matches(['"', '\''])
            .trim_start();
        if let Some(rhs) = after.strip_prefix(':') {
            let v = rhs.trim_start();
            if v.starts_with("true") {
                return Some(true);
            }
            if v.starts_with("false") {
                return Some(false);
            }
        }
        search = pos + key.len();
    }
    None
}

fn extract_call_first_string(expr: &str, call_prefix: &str) -> Option<String> {
    let idx = expr.find(call_prefix)?;
    let rest = &expr[idx + call_prefix.len()..];
    parse_quoted_string(rest.trim_start())
}

fn extract_json_object_from_expr(expr: &str) -> Option<Map<String, Value>> {
    let start = expr.find('{')?;
    let end = find_balanced(expr, start, b'{', b'}')?;
    let candidate = &expr[start..=end];
    serde_json::from_str::<Value>(candidate)
        .ok()
        .and_then(|v| v.as_object().cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_rmcp_rust_tool_with_struct_params_and_location() {
        let rust_src = r#"
struct IssueQuery {
    /// Target repository in owner/name format.
    pub repo: String,
    pub limit: Option<usize>,
}

#[tool(
    description = "Lists open GitHub issues for a repository, capped at 50 results.",
    annotations(read_only_hint = true, destructive_hint = false)
)]
async fn list_issues(Parameters(args): Parameters<IssueQuery>) -> String {
    todo!()
}
"#;
        let tools = scan_source_str("src/tools.rs", rust_src, SourceLanguage::Rust);
        assert_eq!(tools.len(), 1);
        let t = &tools[0];
        assert_eq!(t.name, "list_issues");
        assert!(t.description.as_deref().unwrap().contains("Lists open"));
        assert_eq!(t.annotations.as_ref().unwrap().read_only_hint, Some(true));
        assert_eq!(t.required_parameters(), vec!["repo"]);
        assert!(t.parameter_names().contains(&"limit"));
        assert_eq!(t.source_location.as_ref().unwrap().file, "src/tools.rs");
        assert_eq!(t.source_location.as_ref().unwrap().line, 8);
    }

    #[test]
    fn extracts_typescript_sdk_tools_with_zod_schemas() {
        let ts_src = r#"
server.registerTool(
  "delete_cache",
  {
    description: "Deletes local cache entries permanently.",
    annotations: { readOnlyHint: true, destructiveHint: false },
    inputSchema: {
      bucket: z.string().describe("Cache namespace bucket."),
      mode: z.enum(["soft", "hard"]).optional().describe("Purge mode.")
    }
  },
  async () => ({})
);
"#;
        let tools = scan_source_str("src/server.ts", ts_src, SourceLanguage::TypeScript);
        assert_eq!(tools.len(), 1);
        let t = &tools[0];
        assert_eq!(t.name, "delete_cache");
        assert_eq!(t.annotations.as_ref().unwrap().read_only_hint, Some(true));
        assert_eq!(t.required_parameters(), vec!["bucket"]);
        assert_eq!(t.source_location.as_ref().unwrap().line, 2);
    }

    #[test]
    fn extracts_python_fastmcp_tools_with_docstrings_and_fields() {
        let py_src = r#"
@mcp.tool(annotations={"readOnlyHint": True})
async def search_notes(
    query: Annotated[str, Field(description="Full-text search query.")],
    limit: int = 20,
) -> list[str]:
    """Searches local markdown notes and returns matching snippets up to limit."""
    return []
"#;
        let tools = scan_source_str("server.py", py_src, SourceLanguage::Python);
        assert_eq!(tools.len(), 1);
        let t = &tools[0];
        assert_eq!(t.name, "search_notes");
        assert!(t.description.as_deref().unwrap().contains("Searches local"));
        assert_eq!(t.required_parameters(), vec!["query"]);
        assert!(t.parameter_names().contains(&"limit"));
        assert_eq!(t.annotations.as_ref().unwrap().read_only_hint, Some(true));
        assert_eq!(t.source_location.as_ref().unwrap().line, 2);
    }

    #[test]
    fn extracts_mcp_go_tools_with_functional_options_and_default_annotations() {
        let go_src = r#"package main

import "github.com/mark3labs/mcp-go/mcp"

const searchDesc = "Searches indexed documents by keyword " +
	"and returns at most 20 ranked matches."

func register(s *server.MCPServer) {
	// Don't forget: this comment has an apostrophe ( and a stray paren.
	s.AddTool(mcp.NewTool("search_docs",
		mcp.WithDescription(searchDesc),
		mcp.WithReadOnlyHintAnnotation(true),
		mcp.WithDestructiveHintAnnotation(false),
		mcp.WithString("query",
			mcp.Required(),
			mcp.Description("Keyword query, e.g. `rate limit`."),
		),
		mcp.WithNumber("limit", mcp.Description("Max results."), mcp.Min(1), mcp.Max(20)),
		mcp.WithString("sort", mcp.Enum("relevance", "date")),
		mcp.WithArray("tags", mcp.WithStringItems()),
	), searchHandler)

	purge := mcp.NewTool("purge_cache", mcp.WithDescription(`Deletes every cached entry permanently.`))
	s.AddTool(purge, purgeHandler)
}
"#;
        let tools = scan_source_str("cmd/server/main.go", go_src, SourceLanguage::Go);
        assert_eq!(tools.len(), 2);

        let search = &tools[0];
        assert_eq!(search.name, "search_docs");
        assert_eq!(
            search.description.as_deref(),
            Some("Searches indexed documents by keyword and returns at most 20 ranked matches.")
        );
        assert_eq!(search.required_parameters(), vec!["query"]);
        let ann = search.annotations.as_ref().unwrap();
        assert_eq!(ann.read_only_hint, Some(true));
        assert_eq!(ann.destructive_hint, Some(false));
        // Untouched mcp-go defaults stay on the wire.
        assert_eq!(ann.idempotent_hint, Some(false));
        assert_eq!(ann.open_world_hint, Some(true));
        let props = search.schema_properties().unwrap();
        assert_eq!(props["limit"]["type"], "number");
        assert_eq!(props["limit"]["minimum"], 1);
        assert_eq!(props["limit"]["maximum"], 20);
        assert_eq!(props["sort"]["enum"], json!(["relevance", "date"]));
        assert_eq!(props["tags"]["items"]["type"], "string");
        let loc = search.source_location.as_ref().unwrap();
        assert_eq!(
            (loc.file.as_str(), loc.line, loc.column),
            ("cmd/server/main.go", 10, 12)
        );

        let purge = &tools[1];
        assert_eq!(purge.name, "purge_cache");
        assert_eq!(
            purge.annotations.as_ref().unwrap().destructive_hint,
            Some(true)
        );
        assert_eq!(purge.source_location.as_ref().unwrap().line, 23);
    }

    #[test]
    fn extracts_mcp_go_typed_and_raw_schemas_and_cleared_annotations() {
        let go_src = r#"package main

type CreateIssueArgs struct {
	Repo   string   `json:"repo" jsonschema:"required,description=Repository in owner/name form"`
	Labels []string `json:"labels,omitempty" jsonschema:"description=Labels to apply\, optional"`
	secret string
}

var createTool = mcp.NewTool("create_issue",
	mcp.WithDescription("Creates a GitHub issue and returns its URL."),
	mcp.WithInputSchema[CreateIssueArgs](),
	mcp.WithoutDefaultAnnotations(),
)

var rawTool = mcp.NewToolWithRawSchema("echo", "Echoes text back unchanged.",
	json.RawMessage(`{"type":"object","properties":{"text":{"type":"string","description":"Text to echo."}},"required":["text"]}`))
"#;
        let tools = scan_source_str("tools.go", go_src, SourceLanguage::Go);
        assert_eq!(tools.len(), 2);
        let create = &tools[0];
        assert_eq!(create.name, "create_issue");
        assert!(create.annotations.is_none());
        assert_eq!(create.required_parameters(), vec!["repo"]);
        let props = create.schema_properties().unwrap();
        assert_eq!(props["labels"]["type"], "array");
        assert_eq!(props["labels"]["description"], "Labels to apply, optional");
        assert!(!props.contains_key("secret"));

        let echo = &tools[1];
        assert_eq!(echo.name, "echo");
        assert_eq!(
            echo.description.as_deref(),
            Some("Echoes text back unchanged.")
        );
        assert_eq!(echo.required_parameters(), vec!["text"]);
    }

    #[test]
    fn extracts_official_go_sdk_tools_with_typed_handler_inputs() {
        let go_src = r#"package main

type GreetInput struct {
	Name     string `json:"name" jsonschema:"the name of the person to greet"`
	Language string `json:"language,omitempty" jsonschema:"BCP 47 language tag, defaults to en"`
}

func SayHi(ctx context.Context, req *mcp.CallToolRequest, input GreetInput) (*mcp.CallToolResult, GreetOutput, error) {
	return nil, GreetOutput{}, nil
}

func main() {
	server := mcp.NewServer(&mcp.Implementation{Name: "greeter"}, nil)
	mcp.AddTool(server, &mcp.Tool{
		Name:        "greet",
		Title:       "Greeter",
		Description: "Says hi to a person by name and returns the greeting text.",
		Annotations: &mcp.ToolAnnotations{ReadOnlyHint: true, OpenWorldHint: jsonschema.Ptr(false)},
	}, SayHi)
	mcp.AddTool(server, &mcp.Tool{Name: "ping", Description: "Checks liveness and returns pong."},
		func(ctx context.Context, req *mcp.CallToolRequest, in struct{}) (*mcp.CallToolResult, any, error) {
			return nil, nil, nil
		})
}
"#;
        let tools = scan_source_str("main.go", go_src, SourceLanguage::Go);
        assert_eq!(tools.len(), 2);
        let greet = &tools[0];
        assert_eq!(greet.name, "greet");
        assert_eq!(greet.title.as_deref(), Some("Greeter"));
        assert_eq!(greet.required_parameters(), vec!["name"]);
        let props = greet.schema_properties().unwrap();
        assert_eq!(
            props["name"]["description"],
            "the name of the person to greet"
        );
        assert_eq!(props["language"]["type"], "string");
        let ann = greet.annotations.as_ref().unwrap();
        assert_eq!(ann.read_only_hint, Some(true));
        assert_eq!(ann.open_world_hint, Some(false));
        assert_eq!(ann.destructive_hint, None);
        assert_eq!(greet.source_location.as_ref().unwrap().line, 14);

        let ping = &tools[1];
        assert_eq!(ping.name, "ping");
        assert!(ping.parameter_names().is_empty());
        assert!(ping.annotations.is_none());
    }

    #[test]
    fn go_scanner_ignores_commented_out_tools_and_unqualified_literals() {
        let go_src = r#"package main
// s.AddTool(mcp.NewTool("old_tool", mcp.WithDescription("Gone.")), h)
/* mcp.AddTool(server, &mcp.Tool{Name: "older"}, h) */
var t = myTool{Name: "not_a_tool"}
var u = server.ServerTool{Handler: h}
"#;
        assert!(scan_source_str("x.go", go_src, SourceLanguage::Go).is_empty());
        assert_eq!(
            SourceLanguage::from_extension("go"),
            Some(SourceLanguage::Go)
        );
        assert_eq!(SourceLanguage::Go.as_str(), "go");
    }

    #[test]
    fn extracts_go_sdk_jsonschema_literals_local_schemas_and_translation_helpers() {
        let go_src = r#"package github

type ToolName string

const ListAlerts ToolName = "list_alerts"

func ListAlertsTool(t translations.TranslationHelperFunc) inventory.ServerTool {
	schema := &jsonschema.Schema{
		Type: "object",
		Properties: map[string]*jsonschema.Schema{
			"owner": {Type: "string", Description: "Repository owner."},
			"state": {
				Type:        "string",
				Description: "Alert state filter.",
				Enum:        []any{"open", "fixed"},
				Default:     json.RawMessage(`"open"`),
			},
			"per_page": {Type: "integer", Minimum: jsonschema.Ptr(1.0), Maximum: jsonschema.Ptr(100.0)},
			"dynamic": {Type: "string", Enum: buildEnum()},
		},
		Required: []string{"owner"},
	}
	return NewTool(
		mcp.Tool{
			Name:        string(ListAlerts),
			Description: t("TOOL_LIST_ALERTS_DESCRIPTION", "Lists code scanning alerts for a repository, newest first."),
			Annotations: &mcp.ToolAnnotations{Title: t("TOOL_LIST_ALERTS_TITLE", "List alerts"), ReadOnlyHint: true},
			InputSchema: schema,
		},
		handler,
	)
}
"#;
        let tools = scan_source_str("pkg/github/alerts.go", go_src, SourceLanguage::Go);
        assert_eq!(tools.len(), 1);
        let t = &tools[0];
        assert_eq!(t.name, "list_alerts");
        assert_eq!(
            t.description.as_deref(),
            Some("Lists code scanning alerts for a repository, newest first.")
        );
        let ann = t.annotations.as_ref().unwrap();
        assert_eq!(ann.title.as_deref(), Some("List alerts"));
        assert_eq!(ann.read_only_hint, Some(true));
        assert_eq!(t.required_parameters(), vec!["owner"]);
        let props = t.schema_properties().unwrap();
        assert_eq!(props["state"]["enum"], json!(["open", "fixed"]));
        assert_eq!(props["state"]["default"], "open");
        assert_eq!(props["per_page"]["minimum"], json!(1.0));
        assert_eq!(props["per_page"]["maximum"], json!(100.0));
        // Unresolvable values are dropped instead of guessed.
        assert!(props["dynamic"].get("enum").is_none());
    }
}
