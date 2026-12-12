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

use std::collections::{BTreeMap, BTreeSet};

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
    /// Local classes inheriting from an MCP server constructor.
    mcp_classes: BTreeSet<String>,
    /// Local classes inheriting from a known non-MCP constructor.
    non_mcp_classes: BTreeSet<String>,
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
    let in_string = string_bytes(&masked);
    let syms = collect_symbols(&masked, &in_string);
    let ev = Eval { syms: &syms };
    let bytes = masked.as_bytes();
    let mut tools = Vec::new();
    let modules = imported_modules(&masked, &in_string);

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
            Some(e) => match ev.description_string(e) {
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

struct EvalString {
    text: String,
    has_literal_prose: bool,
    has_unresolved: bool,
}

struct Eval<'a> {
    syms: &'a Symbols,
}

impl Eval<'_> {
    fn value(&self, name: &str) -> Option<&str> {
        self.syms.values.get(name).and_then(|v| v.as_deref())
    }

    /// Evaluates a `str` expression strictly; `None` when any part of it is not static.
    fn string(&self, expr: &str, depth: usize) -> Option<String> {
        self.eval_string(expr, depth, false).map(|r| r.text)
    }

    /// Evaluates a description `str` expression. Unresolvable `{expr}` interpolations in
    /// f-strings stay visible verbatim when alphanumeric literal prose surrounds them;
    /// an f-string with unresolvable interpolations and no literal prose returns `None`.
    fn description_string(&self, expr: &str) -> Option<String> {
        let res = self.eval_string(expr, 0, true)?;
        if res.has_unresolved && !res.has_literal_prose {
            None
        } else {
            Some(res.text)
        }
    }

    fn eval_string(&self, expr: &str, depth: usize, keep_unresolved: bool) -> Option<EvalString> {
        if depth > MAX_DEPTH {
            return None;
        }
        let e = strip_parens(expr.trim());
        let bytes = e.as_bytes();
        let mut out = String::new();
        let mut any = false;
        let mut has_literal_prose = false;
        let mut has_unresolved = false;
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
                    let part = self.fstring(&body, depth, keep_unresolved)?;
                    out.push_str(&part.text);
                    has_literal_prose |= part.has_literal_prose;
                    has_unresolved |= part.has_unresolved;
                } else {
                    has_literal_prose |= body.chars().any(char::is_alphanumeric);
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
            let part = self.eval_string(&target, depth + 1, keep_unresolved)?;
            out.push_str(&part.text);
            has_literal_prose |= part.has_literal_prose;
            has_unresolved |= part.has_unresolved;
            any = true;
            expect_operand = false;
            i = end;
        }
        any.then_some(EvalString {
            text: out,
            has_literal_prose,
            has_unresolved,
        })
    }

    /// Evaluates an f-string body. When `keep_unresolved` is `false`, any unresolvable
    /// `{expr}` returns `None`; when `true`, unresolvable `{expr}` spans are kept verbatim
    /// and flagged on the returned `EvalString`.
    fn fstring(&self, body: &str, depth: usize, keep_unresolved: bool) -> Option<EvalString> {
        let mut out = String::new();
        let mut has_literal_prose = false;
        let mut has_unresolved = false;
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
                    let close = find_balanced(body, idx)?;
                    let raw_inner = &body[idx + 1..close];
                    let has_spec = top_level_find(raw_inner, b':').is_some()
                        || top_level_find(raw_inner, b'!').is_some();
                    let resolved = if has_spec {
                        None
                    } else {
                        self.interpolated(raw_inner.trim(), depth + 1)
                    };
                    match resolved {
                        Some(val) => out.push_str(&val),
                        None if keep_unresolved => {
                            out.push_str(&body[idx..=close]);
                            has_unresolved = true;
                        }
                        None => return None,
                    }
                    while chars.peek().is_some_and(|p| p.0 <= close) {
                        chars.next();
                    }
                }
                _ => {
                    if c.is_alphanumeric() {
                        has_literal_prose = true;
                    }
                    out.push(c);
                }
            }
        }
        Some(EvalString {
            text: out,
            has_literal_prose,
            has_unresolved,
        })
    }

    /// Evaluates an `{expr}` inside an f-string: static strings, numbers, and booleans.
    fn interpolated(&self, expr: &str, depth: usize) -> Option<String> {
        if depth > MAX_DEPTH {
            return None;
        }
        if let Some(s) = self.string(expr, depth) {
            return Some(s);
        }
        let mut e = strip_parens(expr.trim()).to_string();
        for step in depth..=MAX_DEPTH {
            if e == "True" || e == "False" {
                return Some(e);
            }
            if let Some(n) = py_number_text(&e) {
                return Some(n);
            }
            let (end, path) = dotted_name(&e, 0);
            if path.is_empty() || end != e.len() {
                return None;
            }
            let key = path.strip_suffix(".value").unwrap_or(path);
            let next = self.value(key)?.to_string();
            if let Some(s) = self.string(&next, step + 1) {
                return Some(s);
            }
            e = strip_parens(next.trim()).to_string();
        }
        None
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
            if matches!(name, "self" | "cls")
                || (matches!(name, "ctx" | "context") && ty.is_empty())
                || is_context_type(ty)
            {
                continue;
            }
            let ptr = format!("/properties/{}", name.replace('~', "~0").replace('/', "~1"));

            let (mut schema, mut ty_unresolved) = self.type_schema(ty, 0);
            unresolved.extend(ty_unresolved.drain(..).map(|u| format!("{ptr}{u}")));

            let field_desc = keyword_in(ty, "description")
                .or_else(|| default.and_then(|d| keyword_in(d, "description")));
            if let Some(d) = field_desc {
                match self.description_string(d) {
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
                Some(d) => match field_call_args(d) {
                    Some(inner) => field_has_default(inner),
                    None => true,
                },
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

/// Parses a decimal Python int/float literal into its formatted string (`1_000` -> `"1000"`).
fn py_number_text(expr: &str) -> Option<String> {
    let s = expr.trim();
    let first = *s.as_bytes().first()?;
    let (sign, rest) = match first {
        b'-' => ("-", &s[1..]),
        b'+' => ("", &s[1..]),
        _ => ("", s),
    };
    let is_num_byte = |b: u8| b.is_ascii_digit() || b == b'.' || b == b'_';
    if rest.is_empty()
        || !rest.as_bytes()[0].is_ascii_digit()
        || !rest.bytes().all(is_num_byte)
        || rest.ends_with('_')
        || rest.ends_with('.')
        || rest.contains("__")
        || rest.contains("._")
        || rest.contains("_.")
    {
        return None;
    }
    let clean: String = rest.chars().filter(|&c| c != '_').collect();
    if clean.parse::<i64>().is_ok() || clean.parse::<f64>().is_ok() {
        Some(format!("{sign}{clean}"))
    } else {
        None
    }
}

/// Returns `true` when `ty` names a `Context` type outside string literals.
fn is_context_type(ty: &str) -> bool {
    let bytes = ty.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if matches!(bytes[i], b'"' | b'\'') {
            i = string_literal_at(ty, i).map_or(bytes.len(), |(_, e)| e);
            continue;
        }
        if bytes[i..].starts_with(b"Context") {
            return true;
        }
        i += 1;
    }
    false
}

/// Extracts the argument slice of a `Field(...)` or `<module>.Field(...)` call.
fn field_call_args(expr: &str) -> Option<&str> {
    let e = strip_parens(expr.trim());
    let (end, callee) = dotted_name(e, 0);
    if callee != "Field" && !callee.ends_with(".Field") {
        return None;
    }
    if e.as_bytes().get(end) != Some(&b'(') {
        return None;
    }
    let close = find_balanced(e, end)?;
    (close == e.len() - 1).then_some(&e[end + 1..close])
}

/// `Field(default, ...)`/`Field(default=...)` gives a default; `Field(...)` or a
/// `Field(description=...)` with no default leaves the parameter required.
fn field_has_default(inner: &str) -> bool {
    let args = split_args(inner);
    if let Some(first) = args.first().map(|a| a.trim()) {
        if !first.is_empty() && top_level_find(first, b'=').is_none() {
            return first != "...";
        }
    }
    args.iter().any(|a| {
        top_level_find(a, b'=').is_some_and(|eq| match a[..eq].trim() {
            "default" => a[eq + 1..].trim() != "...",
            "default_factory" => true,
            _ => false,
        })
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

/// Extracts base class names (last path segment, without generics) from a `class` header,
/// returning `(bases, header_end_byte)`.
fn class_bases(src: &str, after_name_pos: usize, line_end: usize) -> (Vec<&str>, usize) {
    let trimmed = src[after_name_pos..].trim_start();
    if !trimmed.starts_with('(') {
        return (Vec::new(), line_end);
    }
    let open = src.len() - trimmed.len();
    let Some(close) = find_balanced(src, open) else {
        return (Vec::new(), line_end);
    };
    let bases = split_args(&src[open + 1..close])
        .into_iter()
        .filter_map(|b| {
            let head = b.trim().split('[').next()?.trim();
            let last = head.rsplit('.').next().unwrap_or(head);
            (!last.is_empty()).then_some(last)
        })
        .collect();
    (bases, close)
}

fn collect_symbols(src: &str, in_string: &[bool]) -> Symbols {
    let mut syms = Symbols::default();
    let lines = line_spans(src);
    let mut idx = 0usize;
    while idx < lines.len() {
        let (start, end) = lines[idx];
        let line = &src[start..end];
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        idx += 1;
        if trimmed.is_empty() || in_string.get(start + indent).copied().unwrap_or(false) {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("class ") {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let after_name = start + indent + "class ".len() + name.len();
            let (bases, header_end) = class_bases(src, after_name, end);
            while idx < lines.len() && lines[idx].0 <= header_end {
                idx += 1;
            }
            let is_enum = bases.iter().any(|b| b.contains("Enum"));
            let is_mcp_sub = bases
                .iter()
                .any(|b| MCP_SERVER_CTORS.contains(b) || syms.mcp_classes.contains(*b));
            let is_non_mcp_sub = bases
                .iter()
                .any(|b| NON_MCP_CTORS.contains(b) || syms.non_mcp_classes.contains(*b));
            if !name.is_empty() && is_mcp_sub {
                syms.mcp_classes.insert(name.clone());
            } else if !name.is_empty() && is_non_mcp_sub {
                syms.non_mcp_classes.insert(name.clone());
            }
            let mut members = Vec::new();
            let mut member_indent = None;
            while idx < lines.len() {
                let (ms, me) = lines[idx];
                let mline = &src[ms..me];
                let mt = mline.trim_start();
                let mi = mline.len() - mt.len();
                if mt.is_empty() || in_string.get(ms + mi).copied().unwrap_or(false) {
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
            if let Some(ret) = function_return(src, in_string, start + indent, indent) {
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
fn function_return(
    src: &str,
    in_string: &[bool],
    def_pos: usize,
    def_indent: usize,
) -> Option<String> {
    let open = def_pos + src[def_pos..].find('(')?;
    let close = find_balanced(src, open)?;
    let colon = close + 1 + top_level_find(&src[close + 1..], b':')?;
    let body_start = src[colon..].find('\n').map(|r| colon + r + 1)?;
    let mut body_indent = None;
    let mut found = None;
    // Lazily, line by line: the body ends at the first dedent, so collecting every line up
    // to the end of the file for each `def` made files with thousands of functions quadratic.
    let mut offset = 0usize;
    for raw in src[body_start..].split('\n') {
        let (s, e) = (offset, offset + raw.len());
        offset = e + 1;
        if !super::budget::tick() {
            break;
        }
        let line = &src[body_start + s..body_start + e];
        let t = line.trim_start();
        if t.is_empty() {
            continue;
        }
        let ind = line.len() - t.len();
        let line_pos = body_start + s + ind;
        if in_string.get(line_pos).copied().unwrap_or(false) {
            continue;
        }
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
fn imported_modules<'a>(masked: &'a str, in_string: &[bool]) -> Vec<&'a str> {
    line_spans(masked)
        .into_iter()
        .filter_map(|(start, end)| {
            let line = &masked[start..end];
            let t = line.trim_start();
            let indent = line.len() - t.len();
            if t.is_empty() || in_string.get(start + indent).copied().unwrap_or(false) {
                return None;
            }
            let rest = t
                .strip_prefix("from ")
                .or_else(|| t.strip_prefix("import "))?;
            rest.split([' ', '.', ',']).next().filter(|m| !m.is_empty())
        })
        .collect()
}

/// Server constructors whose `.tool` decorator registers an MCP tool.
const MCP_SERVER_CTORS: &[&str] = &["FastMCP", "MCPServer", "Server", "MCP"];

/// Constructors from other frameworks whose `.tool` decorator is not an MCP tool.
const NON_MCP_CTORS: &[&str] = &["Agent", "Tool", "Router", "Blueprint"];

fn is_ctor_or_from_call(callee: &str, known: &[&str], local_classes: &BTreeSet<String>) -> bool {
    let c = callee.strip_prefix("await ").unwrap_or(callee).trim();
    let last = c.rsplit('.').next().unwrap_or(c);
    if known.contains(&last) || local_classes.contains(last) {
        return true;
    }
    if let Some((owner, method)) = c.rsplit_once('.') {
        let owner_last = owner.rsplit('.').next().unwrap_or(owner);
        return method.starts_with("from_")
            && (known.contains(&owner_last) || local_classes.contains(owner_last));
    }
    false
}

/// `@agent.tool` (pydantic-ai) and other frameworks also use a `.tool` decorator. Reject
/// only when there is positive evidence the receiver is not an MCP server (bound to a
/// known non-MCP constructor such as `Agent(...)`, or in a file that imports `pydantic_ai`
/// without `mcp`/`fastmcp`). Factory calls (`build_server(...)`), `FastMCP.from_*(...)`,
/// subclasses (`class MyServer(FastMCP)`), and imported receivers are kept.
fn is_mcp_receiver(syms: &Symbols, dec_name: &str, modules: &[&str]) -> bool {
    let Some((receiver, _)) = dec_name.rsplit_once('.') else {
        return true;
    };
    let imports_mcp = modules.iter().any(|m| matches!(*m, "mcp" | "fastmcp"));
    let imports_non_mcp = modules.contains(&"pydantic_ai");
    match syms.values.get(receiver) {
        Some(Some(expr)) => {
            let e = strip_parens(expr.trim());
            if let Some(open) = e.find('(') {
                let callee = e[..open].trim();
                if is_ctor_or_from_call(callee, MCP_SERVER_CTORS, &syms.mcp_classes) {
                    return true;
                }
                if is_ctor_or_from_call(callee, NON_MCP_CTORS, &syms.non_mcp_classes) {
                    return false;
                }
            }
            imports_mcp || !imports_non_mcp
        }
        Some(None) | None => imports_mcp || !imports_non_mcp,
    }
}

/// Blanks `#` comments outside strings, keeping byte offsets and newlines.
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
    super::decode_escapes(body, super::EscapeFlavor::Py)
}

/// Index of the bracket closing the one at `open` (`(`, `[` or `{`), skipping strings.
fn find_balanced(s: &str, open: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut i = open;
    while i < bytes.len() {
        if !super::budget::tick() {
            return None;
        }
        match bytes[i] {
            b'"' | b'\'' => {
                let end = string_literal_at(s, i).map_or(bytes.len(), |(_, e)| e);
                if !super::budget::spend(end - i) {
                    return None;
                }
                i = end;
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
        if !super::budget::tick() {
            return None;
        }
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
        if !super::budget::tick() {
            return None;
        }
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
    // Only an `r` prefix makes a docstring raw; `u"""..."""` still decodes escapes.
    let text = if body[..prefix_len].contains(['r', 'R']) {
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
