//! Python extractor for `FastMCP` / `mcp` / `MCPServer` `@<server>.tool(...)` decorated
//! functions: decorator keywords, docstrings, and `Annotated[..., Field(description=...)]`
//! parameters.
//!
//! Like the TypeScript extractor it masks comments first and evaluates only the static
//! subset tool definitions use: string literals (implicit concatenation, `+`, f-strings,
//! parenthesized multi-line strings), module and class constants (`str` enums such as
//! `GitTools.STATUS.value`), constants and one-`return` helpers for annotations
//! (`READ_ONLY`, `writes(...)`), and `Literal[...]` / enum parameter types. Anything else
//! goes to [`ToolSpec::unresolved`].

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use super::{byte_to_location, empty_object_schema, extract_py_bool};
use crate::model::{ToolHints, ToolSpec};

const MAX_DEPTH: usize = 16;

#[derive(Debug, Default)]
struct Symbols {
    /// `NAME` / `Class.MEMBER` -> expression text; `None` when bound more than once.
    values: BTreeMap<String, Option<String>>,
    /// Function name -> expression of its last top-level `return`.
    functions: BTreeMap<String, Option<String>>,
    /// `Enum` subclass name -> member value expressions, in order.
    enums: BTreeMap<String, Vec<String>>,
}

fn insert(map: &mut BTreeMap<String, Option<String>>, key: String, value: String) {
    match map.get_mut(&key) {
        Some(slot) if slot.as_deref() != Some(value.as_str()) => *slot = None,
        Some(_) => {}
        None => {
            map.insert(key, Some(value));
        }
    }
}

/// Extracts every `@<x>.tool(...)` decorated function in `src`.
pub(crate) fn scan(file_path: &str, src: &str) -> Vec<ToolSpec> {
    let masked = mask_comments(src);
    let syms = collect_symbols(&masked);
    let ev = Eval { syms: &syms };
    let bytes = masked.as_bytes();
    let mut tools = Vec::new();
    let in_string = string_bytes(&masked);
    let modules = imported_modules(&masked);

    let mut line_start = 0usize;
    while line_start < masked.len() {
        let line_end = masked[line_start..]
            .find('\n')
            .map_or(masked.len(), |r| line_start + r);
        let line = &masked[line_start..line_end];
        let indent = line.len() - line.trim_start().len();
        let at = line_start + indent;
        let next_line = line_end + 1;
        // A `@app.tool()` line inside a docstring or other string is an example, not code.
        if bytes.get(at) != Some(&b'@') || in_string.get(at).copied().unwrap_or(false) {
            line_start = next_line;
            continue;
        }
        let (dec_name_end, dec_name) = dotted_name(&masked, at + 1);
        let is_tool = dec_name == "tool" || dec_name.ends_with(".tool");
        if !is_tool || !is_mcp_receiver(&syms, dec_name, &modules) {
            line_start = next_line;
            continue;
        }
        let (dec_args, dec_end) = if bytes.get(dec_name_end) == Some(&b'(') {
            match find_balanced(&masked, dec_name_end) {
                Some(close) => (&masked[dec_name_end + 1..close], close + 1),
                None => break,
            }
        } else {
            ("", dec_name_end)
        };

        let Some(def_pos) = next_def(&masked, dec_end) else {
            line_start = next_line;
            continue;
        };
        let after_def = if masked[def_pos..].starts_with("async ") {
            masked[def_pos + 6..].trim_start()
        } else {
            &masked[def_pos..]
        };
        let after_def = after_def
            .strip_prefix("def")
            .unwrap_or(after_def)
            .trim_start();
        let fn_name: String = after_def
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        let fn_name_pos = masked.len() - after_def.len();
        let Some(open) = masked[fn_name_pos..].find('(').map(|r| fn_name_pos + r) else {
            line_start = next_line;
            continue;
        };
        let Some(close) = find_balanced(&masked, open) else {
            break;
        };
        if fn_name.is_empty() {
            line_start = next_line;
            continue;
        }
        let params = &masked[open + 1..close];
        let docstring = docstring_after(&masked, close + 1);

        let kwargs = keyword_args(dec_args);
        let mut unresolved: Vec<String> = Vec::new();

        let name = match kwargs.get("name") {
            Some(e) => ev.string(e, 0).unwrap_or_else(|| fn_name.clone()),
            None => fn_name.clone(),
        };
        let description = match kwargs.get("description") {
            Some(e) => match ev.string(e, 0) {
                Some(d) => Some(d),
                None => {
                    unresolved.push("/description".into());
                    None
                }
            },
            None => docstring,
        };

        let (schema, schema_unresolved) = ev.params_schema(params);
        unresolved.extend(
            schema_unresolved
                .into_iter()
                .map(|u| format!("/inputSchema{u}")),
        );

        let annotations = match kwargs.get("annotations") {
            Some(e) => match ev.annotations(e, 0) {
                Some(h) => h,
                None => {
                    unresolved.push("/annotations".into());
                    None
                }
            },
            None => hints_in(dec_args),
        };

        let mut spec = ToolSpec::new(name, description, schema)
            .with_source_location(byte_to_location(file_path, src, at));
        if let Some(t) = kwargs.get("title").and_then(|e| ev.string(e, 0)) {
            spec = spec.with_title(t);
        }
        if let Some(a) = annotations {
            spec = spec.with_annotations(a);
        }
        for u in unresolved {
            spec = spec.with_unresolved(u);
        }
        tools.push(spec);

        line_start = masked[close..]
            .find('\n')
            .map_or(masked.len(), |r| close + r + 1);
    }
    tools
}

struct Eval<'a> {
    syms: &'a Symbols,
}

impl Eval<'_> {
    fn value(&self, name: &str) -> Option<&str> {
        self.syms.values.get(name).and_then(|v| v.as_deref())
    }

    /// Evaluates a `str` expression; `None` when any part of it is not static.
    fn string(&self, expr: &str, depth: usize) -> Option<String> {
        if depth > MAX_DEPTH {
            return None;
        }
        let e = strip_parens(expr.trim());
        let bytes = e.as_bytes();
        let mut out = String::new();
        let mut any = false;
        let mut i = 0usize;
        let mut expect_operand = true;
        while i < bytes.len() {
            let b = bytes[i];
            if b.is_ascii_whitespace() || b == b'\\' {
                i += 1;
                continue;
            }
            if b == b'+' && !expect_operand {
                expect_operand = true;
                i += 1;
                continue;
            }
            // String literal with an optional prefix (r, f, rf, u, ...).
            let prefix_len = e[i..]
                .bytes()
                .take_while(|c| matches!(c, b'r' | b'R' | b'f' | b'F' | b'u' | b'U' | b'b' | b'B'))
                .count();
            if prefix_len <= 2 && matches!(bytes.get(i + prefix_len), Some(b'"' | b'\'')) {
                let prefix = e[i..i + prefix_len].to_ascii_lowercase();
                let (raw_body, end) = string_literal_at(e, i + prefix_len)?;
                let body = if prefix.contains('r') {
                    raw_body.to_string()
                } else {
                    unescape(raw_body)
                };
                if prefix.contains('f') {
                    out.push_str(&self.fstring(&body, depth));
                } else {
                    out.push_str(&body);
                }
                any = true;
                expect_operand = false;
                i = end;
                continue;
            }
            if !expect_operand {
                return None;
            }
            // `NAME`, `Class.MEMBER` or `Class.MEMBER.value`.
            let (end, path) = dotted_name(e, i);
            if path.is_empty() || bytes.get(end) == Some(&b'(') || bytes.get(end) == Some(&b'[') {
                return None;
            }
            let key = path.strip_suffix(".value").unwrap_or(path);
            let target = self.value(key)?.to_string();
            out.push_str(&self.string(&target, depth + 1)?);
            any = true;
            expect_operand = false;
            i = end;
        }
        any.then_some(out)
    }

    fn fstring(&self, body: &str, depth: usize) -> String {
        let mut out = String::new();
        let mut chars = body.char_indices().peekable();
        while let Some((idx, c)) = chars.next() {
            match c {
                '{' if chars.peek().map(|p| p.1) == Some('{') => {
                    chars.next();
                    out.push('{');
                }
                '}' if chars.peek().map(|p| p.1) == Some('}') => {
                    chars.next();
                    out.push('}');
                }
                '{' => {
                    let rest = &body[idx + 1..];
                    let end = rest.find('}').unwrap_or(rest.len());
                    let inner = rest[..end].split(['!', ':']).next().unwrap_or("").trim();
                    if let Some(s) = self.string(inner, depth + 1) {
                        out.push_str(&s);
                    }
                    for _ in 0..rest[..end.min(rest.len())].chars().count() + 1 {
                        chars.next();
                    }
                }
                _ => out.push(c),
            }
        }
        out
    }

    /// `Some(Some(h))`: hints found; `Some(None)`: explicitly none; `None`: unknown.
    fn annotations(&self, expr: &str, depth: usize) -> Option<Option<ToolHints>> {
        if depth > MAX_DEPTH {
            return None;
        }
        let e = strip_parens(expr.trim());
        if e == "None" {
            return Some(None);
        }
        if let Some(h) = hints_in(e) {
            return Some(Some(h));
        }
        let (end, path) = dotted_name(e, 0);
        if path.is_empty() {
            return None;
        }
        if end == e.len() {
            let target = self.value(path)?.to_string();
            return self.annotations(&target, depth + 1);
        }
        if e.as_bytes().get(end) == Some(&b'(') {
            if let Some(Some(body)) = self.syms.functions.get(path) {
                // `writes(destructive=True)` returning `ToolAnnotations(destructive_hint=destructive)`:
                // substitute the call's keyword arguments into the returned call.
                let call_args = find_balanced(e, end).map_or("", |c| &e[end + 1..c]);
                let bound = keyword_args(call_args);
                let body = match body
                    .find('(')
                    .and_then(|o| find_balanced(body, o).map(|c| (o, c)))
                {
                    Some((o, c)) => {
                        let mut parts = Vec::new();
                        for (k, v) in keyword_args(&body[o + 1..c]) {
                            let v = bound.get(&v).cloned().unwrap_or(v);
                            parts.push(format!("{k}={v}"));
                        }
                        format!("{}({})", &body[..o], parts.join(", "))
                    }
                    None => body.clone(),
                };
                return self.annotations(&body, depth + 1);
            }
        }
        None
    }

    /// The JSON Schema for a function's parameters, plus unresolved pointers inside it.
    fn params_schema(&self, params: &str) -> (Map<String, Value>, Vec<String>) {
        let mut props = Map::new();
        let mut required = Vec::new();
        let mut unresolved = Vec::new();

        for raw in split_args(params) {
            let param = raw.trim();
            if param.is_empty() || param == "*" || param == "/" || param.starts_with('*') {
                continue;
            }
            let (decl, default) = split_default(param);
            let (name, ty) = match top_level_find(decl, b':') {
                Some(idx) => (decl[..idx].trim(), decl[idx + 1..].trim()),
                None => (decl.trim(), ""),
            };
            if matches!(name, "self" | "cls" | "ctx" | "context") || ty.contains("Context") {
                continue;
            }
            let ptr = format!("/properties/{}", name.replace('~', "~0").replace('/', "~1"));

            let (mut schema, mut ty_unresolved) = self.type_schema(ty, 0);
            unresolved.extend(ty_unresolved.drain(..).map(|u| format!("{ptr}{u}")));

            let field_desc = keyword_in(ty, "description")
                .or_else(|| default.and_then(|d| keyword_in(d, "description")));
            if let Some(d) = field_desc {
                match self.string(d, 0) {
                    Some(text) => {
                        schema.insert("description".into(), json!(text));
                    }
                    None => unresolved.push(format!("{ptr}/description")),
                }
            }

            let nullable =
                ty.contains("Optional[") || ty.contains("| None") || ty.contains("None |");
            let has_default = match default {
                None => false,
                Some(d) if d.starts_with("Field(") => field_has_default(d),
                Some(_) => true,
            };
            if !(has_default || nullable) {
                required.push(Value::String(name.to_string()));
            }
            props.insert(name.to_string(), Value::Object(schema));
        }

        let mut root = empty_object_schema();
        if !props.is_empty() {
            root.insert("properties".into(), Value::Object(props));
        }
        if !required.is_empty() {
            root.insert("required".into(), Value::Array(required));
        }
        (root, unresolved)
    }

    fn type_schema(&self, ty: &str, depth: usize) -> (Map<String, Value>, Vec<String>) {
        let mut s = Map::new();
        let t = ty.trim();
        if t.is_empty() || depth > MAX_DEPTH {
            return (s, Vec::new());
        }
        if let Some((head, args)) = subscript(t) {
            let first = split_args(args)
                .first()
                .map(|a| a.trim().to_string())
                .unwrap_or_default();
            match head {
                "Annotated" | "Optional" | "Required" | "NotRequired" => {
                    return self.type_schema(&first, depth + 1);
                }
                "Literal" => {
                    let values: Vec<Value> = split_args(args)
                        .iter()
                        .filter_map(|a| literal_value(a, self))
                        .collect();
                    let ty = match values.first() {
                        Some(Value::Bool(_)) => "boolean",
                        Some(Value::Number(n)) if n.is_i64() => "integer",
                        Some(Value::Number(_)) => "number",
                        _ => "string",
                    };
                    s.insert("type".into(), json!(ty));
                    if values.is_empty() {
                        return (s, vec!["/enum".into()]);
                    }
                    s.insert("enum".into(), Value::Array(values));
                    return (s, Vec::new());
                }
                "list" | "List" | "Sequence" | "tuple" | "Tuple" | "set" | "Set" | "frozenset"
                | "Iterable" => {
                    let (items, u) = self.type_schema(&first, depth + 1);
                    s.insert("type".into(), json!("array"));
                    s.insert("items".into(), Value::Object(items));
                    return (s, u.into_iter().map(|p| format!("/items{p}")).collect());
                }
                "dict" | "Dict" | "Mapping" => {
                    s.insert("type".into(), json!("object"));
                    return (s, Vec::new());
                }
                "Union" => {
                    let members: Vec<String> = split_args(args)
                        .iter()
                        .map(|a| a.trim().to_string())
                        .filter(|a| a != "None")
                        .collect();
                    return match members.first() {
                        Some(m) => self.type_schema(m, depth + 1),
                        None => (s, Vec::new()),
                    };
                }
                _ => {}
            }
        }
        let parts = split_top_level(t, b'|');
        if parts.len() > 1 {
            let members: Vec<&str> = parts
                .iter()
                .map(|p| p.trim())
                .filter(|p| *p != "None")
                .collect();
            return match members.as_slice() {
                [one] => self.type_schema(one, depth + 1),
                [first, ..] => self.type_schema(first, depth + 1),
                [] => (s, Vec::new()),
            };
        }
        let ty = match t {
            "str" | "Path" | "UUID" | "AnyUrl" | "HttpUrl" => Some("string"),
            "int" => Some("integer"),
            "float" | "Decimal" => Some("number"),
            "bool" => Some("boolean"),
            "list" | "tuple" | "set" => Some("array"),
            "dict" => Some("object"),
            "datetime" | "date" | "time" => Some("string"),
            _ => None,
        };
        if let Some(ty) = ty {
            s.insert("type".into(), json!(ty));
            return (s, Vec::new());
        }
        if let Some(members) = self.syms.enums.get(t) {
            let values: Vec<Value> = members
                .iter()
                .filter_map(|m| literal_value(m, self))
                .collect();
            s.insert("type".into(), json!("string"));
            if values.is_empty() {
                return (s, vec!["/enum".into()]);
            }
            s.insert("enum".into(), Value::Array(values));
            return (s, Vec::new());
        }
        // A class or alias defined elsewhere: its shape is unknown, not missing.
        (s, Vec::new())
    }
}

fn literal_value(expr: &str, ev: &Eval<'_>) -> Option<Value> {
    let e = expr.trim();
    match e {
        "True" => return Some(Value::Bool(true)),
        "False" => return Some(Value::Bool(false)),
        _ => {}
    }
    if let Ok(i) = e.parse::<i64>() {
        return Some(json!(i));
    }
    if let Ok(f) = e.parse::<f64>() {
        return Some(json!(f));
    }
    ev.string(e, 0).map(Value::String)
}

/// `Field(default, ...)`/`Field(default=...)` gives a default; `Field(...)` or a
/// `Field(description=...)` with no default leaves the parameter required.
fn field_has_default(field_call: &str) -> bool {
    let inner = field_call
        .strip_prefix("Field(")
        .and_then(|r| r.strip_suffix(')'))
        .unwrap_or("");
    let args = split_args(inner);
    if let Some(first) = args.first().map(|a| a.trim()) {
        if !first.is_empty() && top_level_find(first, b'=').is_none() {
            return first != "...";
        }
    }
    args.iter().any(|a| {
        let a = a.trim_start();
        a.starts_with("default=") || a.starts_with("default_factory=")
    })
}

/// Old-style hint keywords anywhere in `text` (`readOnlyHint=True`, `"read_only_hint": True`).
fn hints_in(text: &str) -> Option<ToolHints> {
    let get = |camel: &str, snake: &str| {
        extract_py_bool(text, camel).or_else(|| extract_py_bool(text, snake))
    };
    let hints = ToolHints {
        title: None,
        read_only_hint: get("readOnlyHint", "read_only_hint"),
        destructive_hint: get("destructiveHint", "destructive_hint"),
        idempotent_hint: get("idempotentHint", "idempotent_hint"),
        open_world_hint: get("openWorldHint", "open_world_hint"),
    };
    hints.has_any_behavior_hint().then_some(hints)
}

// ---------------------------------------------------------------------------
// Symbols
// ---------------------------------------------------------------------------

fn collect_symbols(src: &str) -> Symbols {
    let mut syms = Symbols::default();
    let lines = line_spans(src);
    let mut idx = 0usize;
    while idx < lines.len() {
        let (start, end) = lines[idx];
        let line = &src[start..end];
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        idx += 1;
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("class ") {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let is_enum = rest[name.len()..].trim_start().starts_with('(')
                && rest
                    .split(')')
                    .next()
                    .is_some_and(|bases| bases.contains("Enum"));
            let mut members = Vec::new();
            let mut member_indent = None;
            while idx < lines.len() {
                let (ms, me) = lines[idx];
                let mline = &src[ms..me];
                let mt = mline.trim_start();
                let mi = mline.len() - mt.len();
                if mt.is_empty() {
                    idx += 1;
                    continue;
                }
                if mi <= indent {
                    break;
                }
                let first_indent = *member_indent.get_or_insert(mi);
                if mi == first_indent {
                    if let Some((member, value_start)) = assignment(src, ms + mi) {
                        let value_end = expr_end(src, value_start);
                        let value = src[value_start..value_end].trim().to_string();
                        insert(&mut syms.values, format!("{name}.{member}"), value.clone());
                        if is_enum {
                            members.push(value);
                        }
                    }
                }
                idx += 1;
            }
            if is_enum && !members.is_empty() {
                syms.enums.insert(name, members);
            }
            continue;
        }
        let def_rest = trimmed
            .strip_prefix("async def ")
            .or_else(|| trimmed.strip_prefix("def "));
        if let Some(rest) = def_rest {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if let Some(ret) = function_return(src, start + indent, indent) {
                match syms.functions.get_mut(&name) {
                    Some(slot) => *slot = None,
                    None => {
                        syms.functions.insert(name, Some(ret));
                    }
                }
            }
            continue;
        }
        if let Some((name, value_start)) = assignment(src, start + indent) {
            let value_end = expr_end(src, value_start);
            insert(
                &mut syms.values,
                name,
                src[value_start..value_end].trim().to_string(),
            );
        }
    }
    syms
}

/// `NAME[: type] = value` at `pos`: returns `(NAME, value_start)`.
fn assignment(src: &str, pos: usize) -> Option<(String, usize)> {
    let rest = &src[pos..];
    let name: String = rest
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    if name.is_empty() || name.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return None;
    }
    let line_end = rest.find('\n').unwrap_or(rest.len());
    let after = &rest[name.len()..line_end];
    let eq = top_level_find(after, b'=')?;
    let head = after[..eq].trim();
    if !(head.is_empty() || head.starts_with(':')) {
        return None;
    }
    let next = after.as_bytes().get(eq + 1).copied();
    if next == Some(b'=') {
        return None;
    }
    let value_start = pos + name.len() + eq + 1;
    Some((name, value_start))
}

/// Expression of the last `return` in the body of the `def` starting at `def_pos`.
fn function_return(src: &str, def_pos: usize, def_indent: usize) -> Option<String> {
    let open = def_pos + src[def_pos..].find('(')?;
    let close = find_balanced(src, open)?;
    let colon = close + 1 + top_level_find(&src[close + 1..], b':')?;
    let body_start = src[colon..].find('\n').map(|r| colon + r + 1)?;
    let mut body_indent = None;
    let mut found = None;
    for (s, e) in line_spans(&src[body_start..]) {
        let line = &src[body_start + s..body_start + e];
        let t = line.trim_start();
        if t.is_empty() {
            continue;
        }
        let ind = line.len() - t.len();
        if ind <= def_indent {
            break;
        }
        let bi = *body_indent.get_or_insert(ind);
        if ind == bi && t.starts_with("return ") {
            let at = body_start + s + ind + "return ".len();
            let end = expr_end(src, at);
            found = Some(src[at..end].trim().to_string());
        }
    }
    found
}

// ---------------------------------------------------------------------------
// Lexing helpers (Python-aware: triple quotes, string prefixes, `#` comments)
// ---------------------------------------------------------------------------

/// Blanks `#` comments outside strings, keeping byte offsets and newlines.
/// `true` for every byte inside a string literal (quotes included), for comment-masked text.
fn string_bytes(masked: &str) -> Vec<bool> {
    let bytes = masked.as_bytes();
    let mut out = vec![false; bytes.len()];
    let mut i = 0usize;
    while i < bytes.len() {
        if matches!(bytes[i], b'"' | b'\'') {
            let end = string_literal_at(masked, i).map_or(bytes.len(), |(_, end)| end);
            for o in out.iter_mut().take(end).skip(i) {
                *o = true;
            }
            i = end.max(i + 1);
        } else {
            i += 1;
        }
    }
    out
}

/// The top-level module names a file imports (`import mcp.types` and `from fastmcp import
/// FastMCP` give `mcp` and `fastmcp`).
fn imported_modules(masked: &str) -> Vec<&str> {
    masked
        .lines()
        .filter_map(|line| {
            let t = line.trim_start();
            let rest = t
                .strip_prefix("from ")
                .or_else(|| t.strip_prefix("import "))?;
            rest.split([' ', '.', ',']).next().filter(|m| !m.is_empty())
        })
        .collect()
}

/// Server constructors whose `.tool` decorator registers an MCP tool.
const MCP_SERVER_CTORS: &[&str] = &["FastMCP", "MCPServer", "Server", "MCP"];

/// `@agent.tool` (pydantic-ai) and other frameworks also use a `.tool` decorator. A receiver
/// bound in this file to a call of some other constructor (`agent = Agent(...)`) is not an
/// MCP server, and neither is an unbound one in a file that imports `pydantic_ai` but not
/// the MCP SDK. A receiver imported from another module (`from .server import mcp`) is kept.
fn is_mcp_receiver(syms: &Symbols, dec_name: &str, modules: &[&str]) -> bool {
    let Some((receiver, _)) = dec_name.rsplit_once('.') else {
        return true;
    };
    let imports_mcp = modules.iter().any(|m| matches!(*m, "mcp" | "fastmcp"));
    match syms.values.get(receiver) {
        Some(Some(expr)) if expr.contains('(') => {
            let callee = expr.split('(').next().unwrap_or("").trim();
            let last = callee.rsplit('.').next().unwrap_or(callee);
            MCP_SERVER_CTORS.contains(&last)
        }
        Some(_) => true,
        None => imports_mcp || !modules.contains(&"pydantic_ai"),
    }
}

fn mask_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                i = string_literal_at(src, i).map_or(bytes.len(), |(_, end)| end);
            }
            b'#' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    out[i] = b' ';
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| src.to_string())
}

/// Parses the string literal whose opening quote is at `start`: `(raw body, end index)`.
fn string_literal_at(s: &str, start: usize) -> Option<(&str, usize)> {
    let bytes = s.as_bytes();
    let q = *bytes.get(start)?;
    if q != b'"' && q != b'\'' {
        return None;
    }
    let triple = bytes.get(start + 1) == Some(&q) && bytes.get(start + 2) == Some(&q);
    let open_len = if triple { 3 } else { 1 };
    let mut i = start + open_len;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'\n' if !triple => return Some((&s[start + 1..i], i)),
            c if c == q => {
                if !triple {
                    return Some((&s[start + 1..i], i + 1));
                }
                if bytes.get(i + 1) == Some(&q) && bytes.get(i + 2) == Some(&q) {
                    return Some((&s[start + 3..i], i + 3));
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    Some((&s[start + open_len..], bytes.len()))
}

fn unescape(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\n') | None => {}
            Some(other) => out.push(other),
        }
    }
    out
}

/// Index of the bracket closing the one at `open` (`(`, `[` or `{`), skipping strings.
fn find_balanced(s: &str, open: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut i = open;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                i = string_literal_at(s, i).map_or(bytes.len(), |(_, e)| e);
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Splits at top-level occurrences of `sep` (outside brackets and strings).
fn split_top_level(s: &str, sep: u8) -> Vec<&str> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                i = string_literal_at(s, i).map_or(bytes.len(), |(_, e)| e);
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            c if c == sep && depth == 0 => {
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

fn split_args(s: &str) -> Vec<&str> {
    split_top_level(s, b',')
}

fn top_level_find(s: &str, needle: u8) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                i = string_literal_at(s, i).map_or(bytes.len(), |(_, e)| e);
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            c if c == needle && depth == 0 => {
                // `==`, `!=`, `<=`, `>=` are comparisons, not assignments.
                if needle == b'=' {
                    let prev = if i > 0 { bytes[i - 1] } else { b' ' };
                    let next = bytes.get(i + 1).copied().unwrap_or(b' ');
                    if next == b'=' || matches!(prev, b'=' | b'!' | b'<' | b'>') {
                        i += 2;
                        continue;
                    }
                }
                return Some(i);
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Splits `decl = default` at the top-level `=`.
fn split_default(param: &str) -> (&str, Option<&str>) {
    match top_level_find(param, b'=') {
        Some(idx) => (&param[..idx], Some(param[idx + 1..].trim())),
        None => (param, None),
    }
}

/// `key=value` keyword arguments of a call's argument list.
fn keyword_args(args: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for a in split_args(args) {
        if let Some(eq) = top_level_find(a, b'=') {
            let key = a[..eq].trim();
            if !key.is_empty() && key.chars().all(|c| c.is_alphanumeric() || c == '_') {
                out.insert(key.to_string(), a[eq + 1..].trim().to_string());
            }
        }
    }
    out
}

/// The value expression of `key=` inside any call in `text` (e.g. `Field(description=...)`).
fn keyword_in<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let bytes = text.as_bytes();
    let mut from = 0usize;
    while let Some(rel) = text[from..].find(key) {
        let pos = from + rel;
        from = pos + key.len();
        let prev_ok =
            pos == 0 || !(bytes[pos - 1].is_ascii_alphanumeric() || bytes[pos - 1] == b'_');
        let after = text[from..].trim_start();
        let Some(value) = after.strip_prefix('=') else {
            continue;
        };
        if !prev_ok || value.starts_with('=') {
            continue;
        }
        let value_start = text.len() - value.len();
        // The value runs to the next top-level `,` or the bracket closing its call.
        let mut depth = 0i32;
        let vb = value.as_bytes();
        let mut i = 0usize;
        while i < vb.len() {
            match vb[i] {
                b'"' | b'\'' => {
                    i = string_literal_at(value, i).map_or(vb.len(), |(_, e)| e);
                    continue;
                }
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                }
                b',' if depth == 0 => break,
                _ => {}
            }
            i += 1;
        }
        return Some(text[value_start..value_start + i].trim());
    }
    None
}

/// `Head[args]` -> `("Head", "args")` when the whole type is one subscript.
fn subscript(t: &str) -> Option<(&str, &str)> {
    let open = t.find('[')?;
    let head = t[..open].trim();
    let head = head.rsplit('.').next().unwrap_or(head);
    if head.is_empty() || !head.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let close = find_balanced(t, open)?;
    (close == t.len() - 1).then(|| (head, &t[open + 1..close]))
}

fn strip_parens(mut e: &str) -> &str {
    loop {
        let t = e.trim();
        if t.starts_with('(') && find_balanced(t, 0) == Some(t.len() - 1) {
            e = &t[1..t.len() - 1];
        } else {
            return t;
        }
    }
}

/// Reads `a.b.c` starting at `start`: `(end, "a.b.c")`.
fn dotted_name(s: &str, start: usize) -> (usize, &str) {
    let bytes = s.as_bytes();
    let mut i = start;
    while i < bytes.len()
        && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.')
    {
        i += 1;
    }
    let mut end = i;
    while end > start && bytes[end - 1] == b'.' {
        end -= 1;
    }
    (end, &s[start..end])
}

/// Position of the `def` / `async def` after a decorator, skipping further decorators.
fn next_def(src: &str, mut pos: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    loop {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let rest = &src[pos..];
        if rest.starts_with("def ") || rest.starts_with("async def ") {
            return Some(pos);
        }
        if !rest.starts_with('@') {
            return None;
        }
        let (end, _) = dotted_name(src, pos + 1);
        pos = if bytes.get(end) == Some(&b'(') {
            find_balanced(src, end)? + 1
        } else {
            end
        };
    }
}

/// The docstring of the function whose parameter list closes just before `after_params`.
fn docstring_after(src: &str, after_params: usize) -> Option<String> {
    let colon = after_params + top_level_find(&src[after_params..], b':')?;
    let body = src[colon + 1..].trim_start();
    let pos = src.len() - body.len();
    let prefix_len = body
        .bytes()
        .take_while(|c| matches!(c, b'r' | b'R' | b'u' | b'U'))
        .count();
    if !matches!(body.as_bytes().get(prefix_len), Some(b'"' | b'\'')) {
        return None;
    }
    let (raw, _) = string_literal_at(src, pos + prefix_len)?;
    let text = if prefix_len > 0 {
        raw.to_string()
    } else {
        unescape(raw)
    };
    let joined = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    (!joined.is_empty()).then_some(joined)
}

/// End of a statement's expression starting at `from` (newline outside brackets/strings).
fn expr_end(src: &str, from: usize) -> usize {
    let bytes = src.as_bytes();
    let mut depth = 0i32;
    let mut i = from;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                i = string_literal_at(src, i).map_or(bytes.len(), |(_, e)| e);
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                if depth == 0 {
                    return i;
                }
                depth -= 1;
            }
            b'\\' if bytes.get(i + 1) == Some(&b'\n') => i += 1,
            b'\n' | b';' if depth == 0 => return i,
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

/// Byte spans `(start, end)` of each line, without the newline.
fn line_spans(src: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0usize;
    for (i, b) in src.bytes().enumerate() {
        if b == b'\n' {
            out.push((start, i));
            start = i + 1;
        }
    }
    if start <= src.len() {
        out.push((start, src.len()));
    }
    out
}
