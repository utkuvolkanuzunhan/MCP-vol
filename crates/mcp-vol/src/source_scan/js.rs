//! TypeScript / JavaScript extractor for `@modelcontextprotocol/sdk` (`registerTool`, `tool`),
//! FastMCP-style `addTool({...})`, and plain tool objects (`{ name, description, inputSchema }`)
//! as returned by a raw `ListTools` handler.
//!
//! The extractor does not run code. It masks comments, then evaluates the small subset of
//! expressions tool definitions are written in: string literals, templates and `+` joins,
//! `const` bindings and one-expression functions (in the same file or, through
//! [`collect_symbols`], exported from another scanned file), zod chains, and JSON Schema
//! object literals. Anything else is recorded in [`ToolSpec::unresolved`] instead of being
//! reported as missing.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use super::{byte_to_location, empty_object_schema, find_balanced, split_top_level_args};
use crate::model::{ToolHints, ToolSpec};

/// Maximum nesting depth when following identifiers, calls and nested schemas.
const MAX_DEPTH: usize = 24;

/// Bindings visible to the evaluator: `name -> expression text`.
/// A name bound more than once maps to `None` (ambiguous, never guessed).
#[derive(Debug, Default, Clone)]
pub(crate) struct Symbols {
    map: BTreeMap<String, Option<String>>,
}

impl Symbols {
    fn insert(&mut self, name: &str, expr: &str) {
        let expr = expr.trim().to_string();
        match self.map.get_mut(name) {
            Some(slot) => {
                if slot.as_deref() != Some(expr.as_str()) {
                    *slot = None;
                }
            }
            None => {
                self.map.insert(name.to_string(), Some(expr));
            }
        }
    }

    /// Adds every binding of `other` that `self` does not define (local names shadow).
    pub(crate) fn merge_missing(&mut self, other: &Symbols) {
        for (k, v) in &other.map {
            self.map.entry(k.clone()).or_insert_with(|| v.clone());
        }
    }

    /// Merges bindings from another file into a project-wide table; a name exported by
    /// two files becomes ambiguous.
    pub(crate) fn merge_global(&mut self, other: &Symbols) {
        for (k, v) in &other.map {
            match (self.map.get_mut(k), v) {
                (Some(slot), Some(expr)) => {
                    if slot.as_deref() != Some(expr.as_str()) {
                        *slot = None;
                    }
                }
                (Some(slot), None) => *slot = None,
                (None, _) => {
                    self.map.insert(k.clone(), v.clone());
                }
            }
        }
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.map.get(name).and_then(|v| v.as_deref())
    }
}

/// Bindings of one file, for cross-file resolution in `scan_path`. Not only exported
/// ones: an exported schema is often built from a file-private helper. A name bound in
/// two files becomes ambiguous through [`Symbols::merge_global`] and is never guessed.
pub(crate) fn collect_file_symbols(src: &str) -> Symbols {
    let masked = mask_comments(src);
    collect_bindings(&masked)
}

/// Extracts every tool declared in `src`. `globals` holds bindings exported by other files.
pub(crate) fn scan(file_path: &str, src: &str, globals: &Symbols) -> Vec<ToolSpec> {
    let masked = mask_comments(src);
    let mut symbols = collect_bindings(&masked);
    symbols.merge_missing(globals);
    let ev = Eval { syms: &symbols };

    let mut tools: Vec<(usize, ToolSpec)> = Vec::new();
    let mut claimed: Vec<(usize, usize)> = Vec::new();

    // `const help = "call server.tool( to register"` is text, not a call: matches inside a
    // string literal are skipped, and an unbalanced match never ends the search early.
    let in_literal = literal_bytes(&masked);
    for method in [".registerTool(", ".tool(", ".addTool("] {
        let mut from = 0usize;
        while let Some(rel) = masked[from..].find(method) {
            let pos = from + rel;
            let open = pos + method.len() - 1;
            if in_literal.get(pos).copied().unwrap_or(false) {
                from = open + 1;
                continue;
            }
            let Some(close) = find_balanced(&masked, open, b'(', b')') else {
                from = open + 1;
                continue;
            };
            from = open + 1;
            let args = split_top_level_args(&masked[open + 1..close]);
            let draft = match method {
                ".registerTool(" => ev.register_tool(&args),
                ".tool(" => ev.positional_tool(&args),
                _ => ev.add_tool(&args),
            };
            if let Some(draft) = draft {
                claimed.push((open, close));
                let spec = draft.into_spec(byte_to_location(file_path, src, pos));
                tools.push((pos, spec));
            }
        }
    }

    // Plain tool objects: `{ name: "...", description: ..., inputSchema: ... }`.
    let mut seen_names: Vec<String> = tools.iter().map(|(_, t)| t.name.clone()).collect();
    for key in ["inputSchema", "input_schema"] {
        let mut from = 0usize;
        while let Some(rel) = masked[from..].find(key) {
            let pos = from + rel;
            from = pos + key.len();
            if !is_object_key_at(&masked, pos, key.len(), &in_literal) {
                continue;
            }
            if claimed.iter().any(|(a, b)| *a < pos && pos < *b) {
                continue;
            }
            let Some(obj_start) = enclosing_object_start(&masked, pos, &in_literal) else {
                continue;
            };
            let Some(obj_end) = find_balanced(&masked, obj_start, b'{', b'}') else {
                continue;
            };
            let entries = object_entries(&masked[obj_start..=obj_end]);
            let Some(draft) = ev.tool_object(&entries) else {
                continue;
            };
            if seen_names.contains(&draft.name) {
                continue;
            }
            seen_names.push(draft.name.clone());
            claimed.push((obj_start, obj_end));
            tools.push((
                obj_start,
                draft.into_spec(byte_to_location(file_path, src, obj_start)),
            ));
        }
    }

    tools.sort_by_key(|(pos, _)| *pos);
    tools.into_iter().map(|(_, t)| t).collect()
}

// ---------------------------------------------------------------------------
// Tool drafts
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct Draft {
    name: String,
    title: Option<String>,
    description: Option<String>,
    input_schema: Option<Map<String, Value>>,
    annotations: Option<ToolHints>,
    unresolved: Vec<String>,
}

impl Draft {
    fn into_spec(self, loc: crate::model::SourceLocation) -> ToolSpec {
        let schema = self.input_schema.unwrap_or_else(empty_object_schema);
        let mut spec = ToolSpec::new(self.name, self.description, schema).with_source_location(loc);
        if let Some(t) = self.title {
            spec = spec.with_title(t);
        }
        if let Some(a) = self.annotations {
            spec = spec.with_annotations(a);
        }
        for u in self.unresolved {
            spec = spec.with_unresolved(u);
        }
        spec
    }

    fn set_description(&mut self, ev: &Eval<'_>, expr: &str) {
        match ev.string(expr, 0) {
            Some(s) if !s.trim().is_empty() => self.description = Some(s),
            Some(_) => {}
            None => self.unresolved.push("/description".into()),
        }
    }

    fn set_input_schema(&mut self, ev: &Eval<'_>, expr: &str) {
        let mut unresolved = Vec::new();
        let schema = ev.input_schema(expr, &mut unresolved);
        self.unresolved
            .extend(unresolved.into_iter().map(|u| format!("/inputSchema{u}")));
        self.input_schema = Some(schema);
    }

    fn set_annotations(&mut self, ev: &Eval<'_>, expr: &str) {
        match ev.annotations(expr) {
            Some(Some(h)) => {
                if self.title.is_none() {
                    self.title.clone_from(&h.title);
                }
                if h.has_any_behavior_hint() || h.title.is_some() {
                    self.annotations = Some(h);
                }
            }
            Some(None) => {}
            None => self.unresolved.push("/annotations".into()),
        }
    }
}

struct Eval<'a> {
    syms: &'a Symbols,
}

impl Eval<'_> {
    /// `server.registerTool(name, { title, description, inputSchema, annotations }, cb)`.
    fn register_tool(&self, args: &[&str]) -> Option<Draft> {
        let name = self.string(args.first()?, 0)?;
        let mut d = Draft {
            name,
            ..Draft::default()
        };
        if let Some(cfg) = args.get(1) {
            let entries = self.object_of(cfg, 0).unwrap_or_default();
            self.apply_config(&mut d, &entries, "inputSchema");
        }
        Some(d)
    }

    /// `server.addTool({ name, description, parameters, annotations, execute })`.
    fn add_tool(&self, args: &[&str]) -> Option<Draft> {
        let entries = self.object_of(args.first()?, 0)?;
        let name = self.string(lookup(&entries, "name")?, 0)?;
        let mut d = Draft {
            name,
            ..Draft::default()
        };
        self.apply_config(&mut d, &entries, "parameters");
        Some(d)
    }

    /// `{ name, description, inputSchema, annotations }` found anywhere (tool arrays).
    fn tool_object(&self, entries: &[(String, String)]) -> Option<Draft> {
        let name = self.string(lookup(entries, "name")?, 0)?;
        if name.trim().is_empty() {
            return None;
        }
        let schema_key = if lookup(entries, "inputSchema").is_some() {
            "inputSchema"
        } else if lookup(entries, "input_schema").is_some() {
            "input_schema"
        } else {
            return None;
        };
        let mut d = Draft {
            name,
            ..Draft::default()
        };
        self.apply_config(&mut d, entries, schema_key);
        Some(d)
    }

    fn apply_config(&self, d: &mut Draft, entries: &[(String, String)], schema_key: &str) {
        if let Some(t) = lookup(entries, "title").and_then(|e| self.string(e, 0)) {
            d.title = Some(t);
        }
        if let Some(e) = lookup(entries, "description") {
            d.set_description(self, e);
        }
        if let Some(e) = lookup(entries, schema_key) {
            d.set_input_schema(self, e);
        }
        if let Some(e) = lookup(entries, "annotations") {
            d.set_annotations(self, e);
        }
        if entries.iter().any(|(k, _)| k == "...") {
            // A spread can carry any of the fields above.
            for (field, ptr) in [
                ("description", "/description"),
                ("annotations", "/annotations"),
            ] {
                if lookup(entries, field).is_none() {
                    d.unresolved.push(ptr.into());
                }
            }
        }
    }

    /// `server.tool(name, [description], [paramsSchema], [annotations], callback)`.
    fn positional_tool(&self, args: &[&str]) -> Option<Draft> {
        if args.len() < 2 {
            return None;
        }
        let name = self.string(args[0], 0)?;
        let mut d = Draft {
            name,
            ..Draft::default()
        };
        // The callback is always last; everything between is optional and positional.
        let middle = &args[1..args.len() - 1];
        let mut rest: Vec<&str> = Vec::new();
        for (i, a) in middle.iter().enumerate() {
            if i == 0 && self.is_stringish(a) {
                d.set_description(self, a);
            } else {
                rest.push(a);
            }
        }
        match rest.as_slice() {
            [] => {}
            [one] => {
                if self.looks_like_annotations(one) {
                    d.set_annotations(self, one);
                } else {
                    d.set_input_schema(self, one);
                }
            }
            [schema, ann, ..] => {
                d.set_input_schema(self, schema);
                d.set_annotations(self, ann);
            }
        }
        Some(d)
    }

    fn is_stringish(&self, expr: &str) -> bool {
        let e = strip_parens(strip_type_suffix(expr.trim()));
        if e.starts_with(['"', '\'', '`']) {
            return true;
        }
        if matches!(split_trailing_call(e), Some((_, "join", _))) {
            return true;
        }
        self.string(e, 0).is_some()
    }

    fn looks_like_annotations(&self, expr: &str) -> bool {
        const HINT_KEYS: &[&str] = &[
            "title",
            "readOnlyHint",
            "destructiveHint",
            "idempotentHint",
            "openWorldHint",
        ];
        self.object_of(expr, 0).is_some_and(|entries| {
            !entries.is_empty()
                && entries.iter().all(|(k, _)| HINT_KEYS.contains(&k.as_str()))
                && entries.iter().any(|(k, _)| k != "title")
        })
    }

    // -----------------------------------------------------------------------
    // Values
    // -----------------------------------------------------------------------

    /// Follows an identifier or a zero-logic call to the expression it stands for.
    fn deref<'s>(&'s self, expr: &'s str) -> Option<&'s str> {
        let e = strip_parens(strip_type_suffix(expr.trim()));
        if is_ident(e) {
            return self.syms.get(e);
        }
        // `name(...)` of a one-expression function.
        if let Some(open) = e.find('(') {
            let callee = e[..open].trim();
            if is_ident(callee) && find_balanced(e, open, b'(', b')') == Some(e.len() - 1) {
                return self
                    .syms
                    .get(callee)
                    .and_then(|body| body.strip_prefix(FN_MARK));
            }
        }
        None
    }

    /// Evaluates a string-valued expression. `None` when it cannot be known statically.
    fn string(&self, expr: &str, depth: usize) -> Option<String> {
        if depth > MAX_DEPTH {
            return None;
        }
        let e = strip_parens(strip_type_suffix(expr.trim()));
        if e.is_empty() {
            return None;
        }
        if let Some(lit) = full_string_literal(e) {
            return Some(lit);
        }
        if e.starts_with('`') && template_end(e) == Some(e.len() - 1) {
            return self.template(&e[1..e.len() - 1], depth);
        }
        // `cond ? "a" : "b"`: either branch is what a model may see; take the first.
        if let Some((_, then, other)) = split_ternary(e) {
            return self
                .string(then, depth + 1)
                .or_else(|| self.string(other, depth + 1));
        }
        for op in ["??", "||"] {
            let parts = split_top_level_op(e, op);
            if parts.len() > 1 {
                return parts.iter().find_map(|p| self.string(p, depth + 1));
            }
        }
        // `"a" + B + "c"`: known only when every part is, so an unknown piece makes the
        // whole value unresolved instead of a silently shortened text.
        let parts = split_top_level_op(e, "+");
        if parts.len() > 1 {
            let mut out = String::new();
            for p in parts {
                out.push_str(&self.interpolated(p, depth + 1)?);
            }
            return Some(out);
        }
        // `[...].join(sep)` and `"...".trim()` (including literal and chained receivers).
        if let Some((base, method, raw_args)) = split_trailing_call(e) {
            match method {
                "join" => {
                    let sep_args: Vec<&str> = split_top_level_args(raw_args)
                        .into_iter()
                        .map(str::trim)
                        .filter(|a| !a.is_empty())
                        .collect();
                    let sep = match sep_args.as_slice() {
                        [] | ["undefined"] => ",".to_string(),
                        [arg] => self.string(arg, depth + 1)?,
                        _ => return None,
                    };
                    let items = self.array_items(base, depth + 1)?;
                    let strs = items
                        .iter()
                        .map(|i| self.interpolated(i, depth + 1))
                        .collect::<Option<Vec<String>>>()?;
                    return (!strs.is_empty()).then(|| strs.join(&sep));
                }
                "trim" if raw_args.trim().is_empty() => {
                    return self.string(base, depth + 1).map(|s| s.trim().into());
                }
                _ => {}
            }
        }
        if let Some(target) = self.deref(e) {
            let target = target.to_string();
            return self.string(&target, depth + 1);
        }
        // `OBJ.KEY` on a const object literal.
        if let Some((obj, key)) = e.rsplit_once('.') {
            if is_ident(key.trim()) && is_ident(obj.trim()) {
                let entries = self.object_of(obj, depth + 1)?;
                let v = lookup(&entries, key.trim())?.to_string();
                return self.string(&v, depth + 1);
            }
        }
        None
    }

    /// A piece spliced into a string (`${X}` or `+ X`): a string, or a number or boolean
    /// constant in its JavaScript text form (`const LIMIT = 50` gives `"50"`).
    fn interpolated(&self, expr: &str, depth: usize) -> Option<String> {
        if depth > MAX_DEPTH {
            return None;
        }
        if let Some(s) = self.string(expr, depth) {
            return Some(s);
        }
        let mut e = strip_parens(strip_type_suffix(expr.trim())).to_string();
        for _ in 0..MAX_DEPTH {
            if e == "true" || e == "false" {
                return Some(e);
            }
            if !e.is_empty()
                && e.bytes()
                    .all(|b| b.is_ascii_digit() || b == b'.' || b == b'_')
                && e.bytes().next().is_some_and(|b| b.is_ascii_digit())
            {
                return Some(js_number_text(&e));
            }
            let next = self.deref(&e)?.to_string();
            e = strip_parens(strip_type_suffix(next.trim())).to_string();
        }
        None
    }

    /// The text of a template literal body; `None` when any `${...}` part is unknown.
    fn template(&self, body: &str, depth: usize) -> Option<String> {
        let bytes = body.as_bytes();
        let mut out = String::new();
        let mut i = 0usize;
        let mut lit_start = 0usize;
        while i < bytes.len() {
            match bytes[i] {
                b'\\' => {
                    // Skip the escaped char (so `\${` is literal); the segment is decoded below.
                    i += 1 + body[i + 1..].chars().next().map_or(0, char::len_utf8);
                }
                b'$' if bytes.get(i + 1) == Some(&b'{') => {
                    out.push_str(&super::decode_escapes(
                        &body[lit_start..i],
                        super::EscapeFlavor::Js,
                    ));
                    let end = find_balanced(body, i + 1, b'{', b'}').unwrap_or(bytes.len() - 1);
                    out.push_str(&self.interpolated(&body[i + 2..end], depth + 1)?);
                    i = end + 1;
                    lit_start = i;
                }
                _ => i += 1,
            }
        }
        out.push_str(&super::decode_escapes(
            &body[lit_start.min(body.len())..],
            super::EscapeFlavor::Js,
        ));
        Some(out)
    }

    fn bool(&self, expr: &str, depth: usize) -> Option<bool> {
        let e = strip_parens(strip_type_suffix(expr.trim()));
        match e {
            "true" | "!0" => Some(true),
            "false" | "!1" => Some(false),
            _ if depth < MAX_DEPTH => {
                let t = self.deref(e)?.to_string();
                self.bool(&t, depth + 1)
            }
            _ => None,
        }
    }

    /// Entries of an object literal, following identifiers and `{ ...spread }`.
    fn object_of(&self, expr: &str, depth: usize) -> Option<Vec<(String, String)>> {
        if depth > MAX_DEPTH {
            return None;
        }
        let e = strip_parens(strip_type_suffix(expr.trim()));
        if e.starts_with('{') && find_balanced(e, 0, b'{', b'}') == Some(e.len() - 1) {
            let mut out = Vec::new();
            for (k, v) in object_entries(e) {
                if k == "..." {
                    if let Some(inner) = self.object_of(&v, depth + 1) {
                        for (ik, iv) in inner {
                            out.retain(|(ok, _): &(String, String)| ok != &ik);
                            out.push((ik, iv));
                        }
                        continue;
                    }
                }
                out.retain(|(ok, _)| ok != &k || k == "...");
                out.push((k, v));
            }
            return Some(out);
        }
        let t = self.deref(e)?.to_string();
        self.object_of(&t, depth + 1)
    }

    fn array_items(&self, expr: &str, depth: usize) -> Option<Vec<String>> {
        if depth > MAX_DEPTH {
            return None;
        }
        let e = strip_parens(strip_type_suffix(expr.trim()));
        if e.starts_with('[') && find_balanced(e, 0, b'[', b']') == Some(e.len() - 1) {
            let mut out = Vec::new();
            for item in split_top_level_args(&e[1..e.len() - 1]) {
                let item = item.trim();
                if item.is_empty() {
                    continue;
                }
                if let Some(spread) = item.strip_prefix("...") {
                    out.extend(self.array_items(spread, depth + 1)?);
                } else {
                    out.push(item.to_string());
                }
            }
            return Some(out);
        }
        // `Object.values(X)` / `Object.keys(X)` of a const object.
        for (prefix, values) in [("Object.values(", true), ("Object.keys(", false)] {
            if let Some(inner) = e.strip_prefix(prefix).and_then(|r| r.strip_suffix(')')) {
                let entries = self.object_of(inner, depth + 1)?;
                return Some(
                    entries
                        .into_iter()
                        .filter(|(k, _)| k != "...")
                        .map(|(k, v)| if values { v } else { format!("\"{k}\"") })
                        .collect(),
                );
            }
        }
        let t = self.deref(e)?.to_string();
        self.array_items(&t, depth + 1)
    }

    /// `Some(Some(hints))`: evaluated; `Some(None)`: explicitly empty; `None`: unknown.
    fn annotations(&self, expr: &str) -> Option<Option<ToolHints>> {
        let e = strip_parens(expr.trim());
        if e == "undefined" || e == "null" {
            return Some(None);
        }
        let entries = self.object_of(e, 0)?;
        let get = |k: &str| lookup(&entries, k).and_then(|v| self.bool(v, 0));
        let hints = ToolHints {
            title: lookup(&entries, "title").and_then(|v| self.string(v, 0)),
            read_only_hint: get("readOnlyHint"),
            destructive_hint: get("destructiveHint"),
            idempotent_hint: get("idempotentHint"),
            open_world_hint: get("openWorldHint"),
        };
        let unknown_value = entries
            .iter()
            .any(|(k, v)| k == "..." || (k.ends_with("Hint") && self.bool(v, 0).is_none()));
        if unknown_value && !hints.has_any_behavior_hint() {
            return None;
        }
        Some(Some(hints))
    }

    // -----------------------------------------------------------------------
    // Schemas
    // -----------------------------------------------------------------------

    /// `inputSchema` / `parameters`: a zod raw shape, a zod object, a JSON Schema literal,
    /// `zodToJsonSchema(X)`, or an identifier bound to one of those.
    fn input_schema(&self, expr: &str, unresolved: &mut Vec<String>) -> Map<String, Value> {
        let e = strip_parens(strip_type_suffix(expr.trim()));
        if e.starts_with('{') {
            if let Some(entries) = self.object_of(e, 0) {
                if looks_like_json_schema(&entries) {
                    let mut local = Vec::new();
                    if let Value::Object(map) = self.literal_value(e, "", &mut local, 0) {
                        unresolved.extend(local);
                        let mut map = map;
                        map.entry("type").or_insert_with(|| json!("object"));
                        return map;
                    }
                }
                let p = self.shape(&entries, 0);
                unresolved.extend(p.unresolved);
                return p.schema;
            }
        }
        for conv in [
            "zodToJsonSchema(",
            "z.toJSONSchema(",
            "toJSONSchema(",
            "zodToJson(",
        ] {
            if let Some(rest) = e.strip_prefix(conv) {
                if let Some(close) = find_balanced(e, conv.len() - 1, b'(', b')') {
                    let first = split_top_level_args(&rest[..close - conv.len()])
                        .first()
                        .map(|s| s.trim().to_string())
                        .unwrap_or_default();
                    let p = self.zod(&first, 0);
                    unresolved.extend(p.unresolved);
                    return object_or_empty(p.schema);
                }
            }
        }
        let p = self.zod(e, 0);
        unresolved.extend(p.unresolved);
        if p.schema.is_empty() {
            unresolved.push(String::new());
            return empty_object_schema();
        }
        object_or_empty(p.schema)
    }

    /// Converts a JS object/array literal written as JSON Schema into a `Value`.
    fn literal_value(
        &self,
        expr: &str,
        ptr: &str,
        unresolved: &mut Vec<String>,
        depth: usize,
    ) -> Value {
        if depth > MAX_DEPTH {
            unresolved.push(ptr.to_string());
            return Value::Null;
        }
        let e = strip_parens(strip_type_suffix(expr.trim()));
        if e.starts_with('{') && find_balanced(e, 0, b'{', b'}') == Some(e.len() - 1) {
            let mut map = Map::new();
            for (k, v) in self.object_of(e, depth).unwrap_or_default() {
                if k == "..." {
                    // Unknown extra keys; the listed ones stay known.
                    unresolved.push(format!("{ptr}/{UNKNOWN_EXTRA}"));
                    continue;
                }
                let child_ptr = format!("{ptr}/{}", k.replace('~', "~0").replace('/', "~1"));
                let val = self.literal_value(&v, &child_ptr, unresolved, depth + 1);
                if !val.is_null() || v.trim() == "null" {
                    map.insert(k, val);
                }
            }
            return Value::Object(map);
        }
        if e.starts_with('[') {
            if let Some(items) = self.array_items(e, depth) {
                return Value::Array(
                    items
                        .iter()
                        .enumerate()
                        .map(|(i, it)| {
                            self.literal_value(it, &format!("{ptr}/{i}"), unresolved, depth + 1)
                        })
                        .collect(),
                );
            }
        }
        match e {
            "true" => return Value::Bool(true),
            "false" => return Value::Bool(false),
            "null" | "undefined" => return Value::Null,
            _ => {}
        }
        if let Ok(n) = e.replace('_', "").parse::<f64>() {
            if let Some(num) = serde_json::Number::from_f64(n) {
                if n.fract() == 0.0 && n.abs() < 9.0e15 {
                    return json!(n as i64);
                }
                return Value::Number(num);
            }
        }
        if let Some(s) = self.string(e, depth + 1) {
            return Value::String(s);
        }
        if let Some(t) = self.deref(e) {
            let t = t.to_string();
            return self.literal_value(&t, ptr, unresolved, depth + 1);
        }
        unresolved.push(ptr.to_string());
        Value::Null
    }

    /// A zod raw shape `{ key: zodExpr, ... }` as a JSON Schema object.
    fn shape(&self, entries: &[(String, String)], depth: usize) -> Prop {
        let mut props = Map::new();
        let mut required = Vec::new();
        let mut unresolved = Vec::new();
        for (key, val) in entries {
            if key == "..." {
                // `...OtherShape` that could not be followed: more parameters may exist,
                // the ones listed here are still known.
                unresolved.push(format!("/properties/{UNKNOWN_EXTRA}"));
                continue;
            }
            let p = self.zod(val, depth + 1);
            let child = format!("/properties/{}", key.replace('~', "~0").replace('/', "~1"));
            unresolved.extend(p.unresolved.iter().map(|u| format!("{child}{u}")));
            if !p.optional {
                required.push(Value::String(key.clone()));
            }
            props.insert(key.clone(), Value::Object(p.schema));
        }
        let mut schema = empty_object_schema();
        schema.insert("properties".into(), Value::Object(props));
        if !required.is_empty() {
            schema.insert("required".into(), Value::Array(required));
        }
        Prop {
            schema,
            optional: false,
            unresolved,
        }
    }

    /// Evaluates a zod expression (`z.string().optional().describe("...")`, an identifier
    /// bound to one, or a call to a helper that returns one).
    fn zod(&self, expr: &str, depth: usize) -> Prop {
        if depth > MAX_DEPTH {
            return Prop::unknown();
        }
        let e = strip_parens(strip_type_suffix(expr.trim()));
        // A raw shape where a schema is expected (`z.object(shape)`'s argument, a const).
        if e.starts_with('{') {
            return match self.object_of(e, depth + 1) {
                Some(entries) => self.shape(&entries, depth + 1),
                None => Prop::unknown(),
            };
        }
        if let Some((_, then, other)) = split_ternary(e) {
            let p = self.zod(then, depth + 1);
            return if p.unresolved.iter().any(String::is_empty) {
                self.zod(other, depth + 1)
            } else {
                p
            };
        }
        let segs = split_chain(e);
        if segs.is_empty() {
            return Prop::unknown();
        }

        let (mut prop, rest_from) = match segs[0] {
            ("z" | "zod", None) if segs.len() >= 2 => {
                let mut idx = 1;
                // `z.coerce.number()`
                if segs[idx] == ("coerce", None) && segs.len() > 2 {
                    idx += 1;
                }
                (
                    self.zod_constructor(segs[idx].0, segs[idx].1.unwrap_or(""), depth),
                    idx + 1,
                )
            }
            (name, _) if is_ident(name) => {
                let head_len = segs[0].0.len() + segs[0].1.map_or(0, |a| a.len() + 2);
                let head = &e[..head_len.min(e.len())];
                match self.deref(head) {
                    Some(t) => {
                        let t = t.to_string();
                        (self.zod(&t, depth + 1), 1)
                    }
                    None => (Prop::unknown(), 1),
                }
            }
            _ => (Prop::unknown(), segs.len()),
        };

        let mut described = prop.schema.contains_key("description");
        for &(method, args) in segs.iter().skip(rest_from) {
            let args = first_arg(args.unwrap_or(""));
            match method {
                "optional" | "nullish" | "default" | "catch" => prop.optional = true,
                "describe" => {
                    described = true;
                    prop.unresolved.retain(|u| u != "/description");
                    match self.string(args, depth + 1) {
                        Some(d) => {
                            prop.schema.insert("description".into(), json!(d));
                        }
                        None => prop.unresolved.push("/description".into()),
                    }
                }
                "int" => {
                    prop.schema.insert("type".into(), json!("integer"));
                }
                "regex" => {
                    let pat = self.string(args, depth + 1).unwrap_or_else(|| ".*".into());
                    prop.schema.insert("pattern".into(), json!(pat));
                }
                "email" | "url" | "uuid" | "datetime" | "date" | "ipv4" | "ipv6" => {
                    prop.schema.insert("format".into(), json!(method));
                }
                "array" => {
                    let inner = std::mem::replace(&mut prop.schema, Map::new());
                    prop.schema.insert("type".into(), json!("array"));
                    prop.schema.insert("items".into(), Value::Object(inner));
                    prop.unresolved = prop
                        .unresolved
                        .into_iter()
                        .map(|u| format!("/items{u}"))
                        .collect();
                }
                "extend" | "merge" | "safeExtend" => {
                    let extra = if method == "merge" {
                        self.zod(args, depth + 1)
                    } else {
                        match self.object_of(args, depth + 1) {
                            Some(entries) => self.shape(&entries, depth + 1),
                            None => Prop::unknown(),
                        }
                    };
                    merge_object_props(&mut prop, extra);
                }
                "partial" => {
                    prop.schema.remove("required");
                }
                "or" => {
                    let other = self.zod(args, depth + 1);
                    let left = std::mem::take(&mut prop.schema);
                    prop.schema.insert(
                        "anyOf".into(),
                        json!([Value::Object(left), Value::Object(other.schema)]),
                    );
                }
                _ => {}
            }
        }
        if !described && prop.unresolved.iter().any(String::is_empty) {
            // An unknown base may carry its own `.describe(...)`.
            prop.unresolved.push("/description".into());
        }
        prop
    }

    fn zod_constructor(&self, ctor: &str, args: &str, depth: usize) -> Prop {
        let mut p = Prop::default();
        let s = &mut p.schema;
        match ctor {
            "string" => {
                s.insert("type".into(), json!("string"));
            }
            "number" => {
                s.insert("type".into(), json!("number"));
            }
            "bigint" | "int" | "int32" | "int64" => {
                s.insert("type".into(), json!("integer"));
            }
            "boolean" => {
                s.insert("type".into(), json!("boolean"));
            }
            "date" => {
                s.insert("type".into(), json!("string"));
                s.insert("format".into(), json!("date-time"));
            }
            "null" => {
                s.insert("type".into(), json!("null"));
            }
            "any" | "unknown" => {}
            "array" | "set" => {
                let first = split_top_level_args(args).first().copied().unwrap_or("");
                let inner = self.zod(first, depth + 1);
                s.insert("type".into(), json!("array"));
                s.insert("items".into(), Value::Object(inner.schema));
                p.unresolved = inner
                    .unresolved
                    .into_iter()
                    .map(|u| format!("/items{u}"))
                    .collect();
            }
            "object" | "strictObject" | "looseObject" => {
                let first = split_top_level_args(args).first().copied().unwrap_or("{}");
                return match self.object_of(first, depth + 1) {
                    Some(entries) => self.shape(&entries, depth + 1),
                    None => {
                        let mut u = Prop::unknown();
                        u.schema.insert("type".into(), json!("object"));
                        u
                    }
                };
            }
            "record" | "map" => {
                s.insert("type".into(), json!("object"));
            }
            "enum" | "nativeEnum" => {
                s.insert("type".into(), json!("string"));
                let first = split_top_level_args(args).first().copied().unwrap_or("");
                let items = if ctor == "enum" {
                    self.array_items(first, depth + 1).or_else(|| {
                        // zod 4 also accepts an object of values.
                        self.object_of(first, depth + 1)
                            .map(|e| e.into_iter().map(|(_, v)| v).collect())
                    })
                } else {
                    self.object_of(first, depth + 1).map(|e| {
                        e.into_iter()
                            .filter(|(k, _)| k != "...")
                            .map(|(_, v)| v)
                            .collect()
                    })
                };
                let values: Option<Vec<Value>> = items.map(|items| {
                    items
                        .iter()
                        .filter_map(|i| self.string(i, depth + 1).map(Value::String))
                        .collect()
                });
                match values {
                    Some(v) if !v.is_empty() => {
                        s.insert("enum".into(), Value::Array(v));
                    }
                    // A zod enum is a closed set even when its values live elsewhere.
                    _ => p.unresolved.push("/enum".into()),
                }
            }
            "literal" => {
                if let Some(v) = self.string(args, depth + 1) {
                    s.insert("type".into(), json!("string"));
                    s.insert("const".into(), json!(v));
                } else if let Some(b) = self.bool(args, depth + 1) {
                    s.insert("type".into(), json!("boolean"));
                    s.insert("const".into(), json!(b));
                } else if let Ok(n) = args.trim().parse::<f64>() {
                    s.insert("type".into(), json!("number"));
                    s.insert("const".into(), json!(n));
                } else {
                    p.unresolved.push("/const".into());
                }
            }
            "union" | "discriminatedUnion" => {
                let list = if ctor == "union" {
                    split_top_level_args(args).first().copied().unwrap_or("")
                } else {
                    split_top_level_args(args).get(1).copied().unwrap_or("")
                };
                let members: Vec<Prop> = self
                    .array_items(list, depth + 1)
                    .unwrap_or_default()
                    .iter()
                    .map(|m| self.zod(m, depth + 1))
                    .collect();
                let consts: Option<Vec<Value>> = members
                    .iter()
                    .map(|m| m.schema.get("const").cloned())
                    .collect();
                match consts {
                    Some(c) if !c.is_empty() => {
                        s.insert("type".into(), json!("string"));
                        s.insert("enum".into(), Value::Array(c));
                    }
                    _ => {
                        let any: Vec<Value> = members
                            .into_iter()
                            .map(|m| Value::Object(m.schema))
                            .collect();
                        s.insert("anyOf".into(), Value::Array(any));
                    }
                }
            }
            "preprocess" => {
                let second = split_top_level_args(args).get(1).copied().unwrap_or("");
                return self.zod(second, depth + 1);
            }
            "optional" | "nullable" => {
                let mut inner = self.zod(args, depth + 1);
                inner.optional = ctor == "optional" || inner.optional;
                return inner;
            }
            _ => return Prop::unknown(),
        }
        p
    }
}

#[derive(Debug, Default, Clone)]
struct Prop {
    schema: Map<String, Value>,
    optional: bool,
    /// Pointers relative to this schema; `""` means the whole schema is unknown.
    unresolved: Vec<String>,
}

impl Prop {
    fn unknown() -> Self {
        Prop {
            schema: Map::new(),
            optional: false,
            unresolved: vec![String::new()],
        }
    }
}

fn merge_object_props(base: &mut Prop, extra: Prop) {
    let extra_props = extra
        .schema
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let props = base
        .schema
        .entry("properties")
        .or_insert_with(|| Value::Object(Map::new()));
    if let Value::Object(p) = props {
        for (k, v) in extra_props {
            p.insert(k, v);
        }
    }
    if let Some(Value::Array(req)) = extra.schema.get("required") {
        let entry = base
            .schema
            .entry("required")
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(r) = entry {
            for v in req {
                if !r.contains(v) {
                    r.push(v.clone());
                }
            }
        }
    }
    base.schema.entry("type").or_insert_with(|| json!("object"));
    base.unresolved.extend(extra.unresolved);
}

fn object_or_empty(mut schema: Map<String, Value>) -> Map<String, Value> {
    if schema.get("type").and_then(Value::as_str) != Some("object")
        && !schema.contains_key("properties")
    {
        return empty_object_schema();
    }
    schema.entry("type").or_insert_with(|| json!("object"));
    schema
}

fn looks_like_json_schema(entries: &[(String, String)]) -> bool {
    let has = |k: &str| entries.iter().any(|(ek, _)| ek == k);
    if has("properties") || has("$schema") || has("required") && has("type") {
        return true;
    }
    lookup(entries, "type").is_some_and(|v| {
        let v = v.trim();
        v == "\"object\"" || v == "'object'"
    })
}

fn lookup<'a>(entries: &'a [(String, String)], key: &str) -> Option<&'a str> {
    entries
        .iter()
        .rev()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

// ---------------------------------------------------------------------------
// Lexing helpers
// ---------------------------------------------------------------------------

/// Pointer segment recorded for an unfollowed spread (`{ ...other }`): keys beyond the
/// listed ones may exist. It never matches a concrete key.
const UNKNOWN_EXTRA: &str = "*";

/// Marks a stored binding as the body of a function (so `f()` resolves but `f` does not).
const FN_MARK: &str = "\u{1}fn:";

/// Blanks `//` and `/* */` comments (keeping newlines and byte offsets) and rewrites
/// regex literals as same-length string literals, so delimiter matching never trips on
/// a quote or bracket inside either.
pub(crate) fn mask_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0usize;
    // Stack of brace depths at which a template literal's `${` was opened.
    let mut template_stack: Vec<usize> = Vec::new();
    let mut brace_depth = 0usize;
    let mut last_sig: u8 = b'(';
    let mut last_word = String::new();

    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    out[i] = b' ';
                    i += 1;
                }
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let end = src[i + 2..]
                    .find("*/")
                    .map_or(bytes.len(), |r| i + 2 + r + 2);
                for o in out.iter_mut().take(end).skip(i) {
                    if *o != b'\n' {
                        *o = b' ';
                    }
                }
                i = end;
                continue;
            }
            b'/' if regex_can_start(last_sig, &last_word) => {
                if let Some(end) = regex_end(bytes, i) {
                    out[i] = b'"';
                    let mut j = i + 1;
                    while j < end {
                        if out[j] == b'"' {
                            out[j] = b'\'';
                        }
                        j += 1;
                    }
                    out[end] = b'"';
                    let mut k = end + 1;
                    while k < bytes.len() && bytes[k].is_ascii_alphabetic() {
                        out[k] = b' ';
                        k += 1;
                    }
                    i = k;
                    last_sig = b'"';
                    last_word.clear();
                    continue;
                }
            }
            b'"' | b'\'' => {
                i = skip_simple_string(bytes, i);
                last_sig = b'"';
                last_word.clear();
                continue;
            }
            b'`' => {
                i = skip_template(bytes, i + 1, &mut template_stack, brace_depth);
                last_sig = b'"';
                last_word.clear();
                continue;
            }
            b'{' => brace_depth += 1,
            b'}' => {
                if template_stack.last() == Some(&brace_depth) {
                    template_stack.pop();
                    brace_depth = brace_depth.saturating_sub(1);
                    i = skip_template(bytes, i + 1, &mut template_stack, brace_depth);
                    last_sig = b'"';
                    continue;
                }
                brace_depth = brace_depth.saturating_sub(1);
            }
            _ => {}
        }
        if b.is_ascii_alphanumeric() || b == b'_' || b == b'$' {
            if !(last_sig.is_ascii_alphanumeric() || last_sig == b'_' || last_sig == b'$') {
                last_word.clear();
            }
            last_word.push(b as char);
        }
        if !b.is_ascii_whitespace() {
            last_sig = b;
        }
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| src.to_string())
}

/// `1_000` and `50.0` as JavaScript prints them (`"1000"`, `"50"`).
fn js_number_text(lit: &str) -> String {
    let digits = lit.replace('_', "");
    match digits.split_once('.') {
        Some((int, frac)) if frac.bytes().all(|b| b == b'0') => int.to_string(),
        Some((int, frac)) => format!("{int}.{}", frac.trim_end_matches('0')),
        None => digits,
    }
}

/// For text from [`mask_comments`]: `true` for every byte inside a string or template
/// literal's text (quotes included), `false` for code, including `${...}` expressions.
fn literal_bytes(masked: &str) -> Vec<bool> {
    let bytes = masked.as_bytes();
    let mut out = vec![false; bytes.len()];
    let mut template_stack: Vec<usize> = Vec::new();
    let mut brace_depth = 0usize;
    let mut i = 0usize;
    let mark = |out: &mut Vec<bool>, from: usize, to: usize| {
        for o in out.iter_mut().take(to.min(bytes.len())).skip(from) {
            *o = true;
        }
    };
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                let end = skip_simple_string(bytes, i);
                mark(&mut out, i, end);
                i = end;
                continue;
            }
            b'`' => {
                let stack_before = template_stack.len();
                let end = skip_template(bytes, i + 1, &mut template_stack, brace_depth);
                mark(&mut out, i, end);
                if template_stack.len() > stack_before && end < bytes.len() {
                    // Mark `${`'s `{` alongside its closing `}` so backward bracket scans
                    // treat template interpolations symmetrically.
                    out[end] = true;
                }
                i = end;
                continue;
            }
            b'{' => brace_depth += 1,
            b'}' => {
                if template_stack.last() == Some(&brace_depth) {
                    template_stack.pop();
                    brace_depth = brace_depth.saturating_sub(1);
                    let stack_before = template_stack.len();
                    let end = skip_template(bytes, i + 1, &mut template_stack, brace_depth);
                    mark(&mut out, i, end);
                    if template_stack.len() > stack_before && end < bytes.len() {
                        out[end] = true;
                    }
                    i = end;
                    continue;
                }
                brace_depth = brace_depth.saturating_sub(1);
            }
            _ => {}
        }
        i += 1;
    }
    out
}

fn regex_can_start(last_sig: u8, last_word: &str) -> bool {
    if last_sig.is_ascii_alphanumeric() || last_sig == b'_' || last_sig == b'$' {
        return matches!(
            last_word,
            "return" | "typeof" | "case" | "in" | "of" | "delete" | "void" | "throw" | "new"
        );
    }
    !matches!(last_sig, b')' | b']' | b'}' | b'"')
}

fn regex_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    let mut in_class = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => return None,
            b'\\' => i += 1,
            b'[' => in_class = true,
            b']' => in_class = false,
            b'/' if !in_class => return (i > start + 1).then_some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

fn skip_simple_string(bytes: &[u8], start: usize) -> usize {
    let q = bytes[start];
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'\n' => return i,
            c if c == q => return i + 1,
            _ => i += 1,
        }
    }
    i.min(bytes.len())
}

/// Skips template text from `i` (just after a backtick or a closing `}` of `${`) to the
/// closing backtick, or stops at `${` and records the brace depth it opened at.
fn skip_template(bytes: &[u8], mut i: usize, stack: &mut Vec<usize>, brace_depth: usize) -> usize {
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'`' => return i + 1,
            b'$' if bytes.get(i + 1) == Some(&b'{') => {
                stack.push(brace_depth + 1);
                return i + 1; // the `{` is handled (and counted) by the caller
            }
            _ => i += 1,
        }
    }
    i
}

/// Index of the closing backtick of a template literal starting at `s[0]`.
fn template_end(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 1usize;
    while i < bytes.len() {
        if !super::budget::tick() {
            return None;
        }
        match bytes[i] {
            b'\\' => i += 2,
            b'`' => return Some(i),
            b'$' if bytes.get(i + 1) == Some(&b'{') => {
                i = find_balanced(s, i + 1, b'{', b'}')? + 1;
            }
            _ => i += 1,
        }
    }
    None
}

/// A whole-expression `"..."` / `'...'` literal, unescaped.
fn full_string_literal(e: &str) -> Option<String> {
    let q = *e.as_bytes().first()?;
    if q != b'"' && q != b'\'' {
        return None;
    }
    if skip_simple_string(e.as_bytes(), 0) != e.len() {
        return None;
    }
    super::parse_quoted_string(e, super::EscapeFlavor::Js)
}

/// The first top-level argument of an argument list (drops a trailing comma).
fn first_arg(args: &str) -> &str {
    split_top_level_args(args)
        .first()
        .copied()
        .unwrap_or("")
        .trim()
}

fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

fn strip_parens(mut e: &str) -> &str {
    loop {
        let t = e.trim();
        if t.starts_with('(') && find_balanced(t, 0, b'(', b')') == Some(t.len() - 1) {
            e = &t[1..t.len() - 1];
        } else {
            return t;
        }
    }
}

/// Drops a trailing `as const`, `as Type`, `satisfies Type` or non-null `!`.
fn strip_type_suffix(e: &str) -> &str {
    let mut t = e.trim();
    loop {
        let before = t;
        for kw in [" as ", " satisfies "] {
            if let Some(idx) = last_top_level(t, kw) {
                t = t[..idx].trim_end();
            }
        }
        if t.ends_with('!') && !t.ends_with("!=") {
            t = t[..t.len() - 1].trim_end();
        }
        if t == before {
            return t;
        }
    }
}

fn last_top_level(s: &str, needle: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut i = 0usize;
    let mut found = None;
    while i < bytes.len() {
        if !super::budget::tick() {
            return found;
        }
        match bytes[i] {
            b'"' | b'\'' => {
                i = skip_simple_string(bytes, i);
                continue;
            }
            b'`' => {
                i = template_end(&s[i..]).map_or(bytes.len(), |e| i + e + 1);
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ if depth == 0 && bytes[i..].starts_with(needle.as_bytes()) => found = Some(i),
            _ => {}
        }
        i += 1;
    }
    found
}

/// Splits `a op b op c` at top level (outside brackets and strings).
fn split_top_level_op<'s>(s: &'s str, op: &str) -> Vec<&'s str> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if !super::budget::tick() {
            break;
        }
        match bytes[i] {
            b'"' | b'\'' => {
                i = skip_simple_string(bytes, i);
                continue;
            }
            b'`' => {
                i = template_end(&s[i..]).map_or(bytes.len(), |e| i + e + 1);
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ if depth == 0 && bytes[i..].starts_with(op.as_bytes()) => {
                // `+` must not be part of `++` or `+=`.
                let next = bytes.get(i + op.len()).copied();
                if op == "+" && (next == Some(b'+') || next == Some(b'=')) {
                    i += 2;
                    continue;
                }
                out.push(&s[start..i]);
                i += op.len();
                start = i;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&s[start..]);
    out
}

fn split_ternary(s: &str) -> Option<(&str, &str, &str)> {
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut q: Option<usize> = None;
    let mut nested = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                i = skip_simple_string(bytes, i);
                continue;
            }
            b'`' => {
                i = template_end(&s[i..]).map_or(bytes.len(), |e| i + e + 1);
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'?' if depth == 0 => {
                let next = bytes.get(i + 1).copied();
                if next == Some(b'?') || next == Some(b'.') {
                    i += 2;
                    continue;
                }
                if q.is_none() {
                    q = Some(i);
                } else {
                    nested += 1;
                }
            }
            b':' if depth == 0 && q.is_some() => {
                if nested == 0 {
                    let qi = q?;
                    return Some((&s[..qi], &s[qi + 1..i], &s[i + 1..]));
                }
                nested -= 1;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Splits `a.b(x).c<T>(y)` into `[("a", None), ("b", Some("x")), ("c", Some("y"))]`.
/// Returns an empty list when the expression is not a plain member/call chain.
fn split_chain(e: &str) -> Vec<(&str, Option<&str>)> {
    let bytes = e.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    loop {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$')
        {
            i += 1;
        }
        if i == start {
            return Vec::new();
        }
        let name = &e[start..i];
        // Generic arguments: `z.array<string>(...)`.
        if bytes.get(i) == Some(&b'<') {
            if let Some(end) = find_balanced(e, i, b'<', b'>') {
                i = end + 1;
            }
        }
        let mut args = None;
        if bytes.get(i) == Some(&b'(') {
            let Some(end) = find_balanced(e, i, b'(', b')') else {
                return Vec::new();
            };
            args = Some(&e[i + 1..end]);
            i = end + 1;
        }
        out.push((name, args));
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            return out;
        }
        if bytes[i] == b'!' {
            i += 1;
        }
        if bytes.get(i) == Some(&b'?') && bytes.get(i + 1) == Some(&b'.') {
            i += 1;
        }
        if bytes.get(i) != Some(&b'.') {
            return Vec::new();
        }
        i += 1;
    }
}

/// Splits a trailing `.method(args)` (or `?.method(args)`) call from an expression whose
/// receiver may be any expression, including `[...]` or a string/template literal.
fn split_trailing_call(e: &str) -> Option<(&str, &str, &str)> {
    let bytes = e.as_bytes();
    let mut depth = 0i32;
    let mut last_dot = None;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                i = skip_simple_string(bytes, i);
                continue;
            }
            b'`' => {
                i = template_end(&e[i..]).map_or(bytes.len(), |end| i + end + 1);
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'.' if depth == 0 => last_dot = Some(i),
            _ => {}
        }
        i += 1;
    }
    let dot = last_dot?;
    let base_end = if dot > 0 && bytes[dot - 1] == b'?' && (dot < 2 || bytes[dot - 2] != b'?') {
        dot - 1
    } else {
        dot
    };
    let base = e[..base_end].trim_end();
    if base.is_empty() {
        return None;
    }
    let after_dot = e[dot + 1..].trim_start();
    let name_end = after_dot
        .bytes()
        .take_while(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
        .count();
    let name = &after_dot[..name_end];
    if !is_ident(name) {
        return None;
    }
    let rest = after_dot[name_end..].trim_start();
    if !rest.starts_with('(') {
        return None;
    }
    let close = find_balanced(rest, 0, b'(', b')')?;
    if close != rest.len() - 1 {
        return None;
    }
    Some((base, name, &rest[1..close]))
}

/// `true` when `src[pos..pos+len]` is an object literal key (`key:` or `"key":`) in code,
/// not text inside a string or template literal.
fn is_object_key_at(src: &str, pos: usize, len: usize, in_literal: &[bool]) -> bool {
    let bytes = src.as_bytes();
    let (key_start, after_key) = if in_literal.get(pos).copied().unwrap_or(false) {
        // Quoted object key (`"inputSchema":` / `'inputSchema':`): matching quotes must
        // wrap only the key itself, with surrounding syntax outside any string literal.
        if pos == 0 {
            return false;
        }
        let q = bytes[pos - 1];
        if !matches!(q, b'"' | b'\'') || bytes.get(pos + len) != Some(&q) {
            return false;
        }
        (pos - 1, pos + len + 1)
    } else {
        if pos > 0 {
            let prev = bytes[pos - 1];
            if prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'.' || prev == b'$' {
                return false;
            }
        }
        (pos, pos + len)
    };
    let mut prev = key_start;
    while prev > 0 && bytes[prev - 1].is_ascii_whitespace() {
        prev -= 1;
    }
    if prev == 0
        || in_literal.get(prev - 1).copied().unwrap_or(false)
        || !matches!(bytes[prev - 1], b'{' | b',')
    {
        return false;
    }
    let mut j = after_key;
    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
        j += 1;
    }
    bytes.get(j) == Some(&b':') && !in_literal.get(j).copied().unwrap_or(false)
}

/// Walks back from `pos` to the `{` that opens the object literal containing it,
/// ignoring delimiters inside string and template literals.
fn enclosing_object_start(src: &str, pos: usize, in_literal: &[bool]) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut depth = 0i32;
    let mut i = pos;
    while i > 0 {
        if !super::budget::tick() {
            return None;
        }
        i -= 1;
        if in_literal.get(i).copied().unwrap_or(false) {
            continue;
        }
        match bytes[i] {
            b'}' | b')' | b']' => depth += 1,
            b'(' | b'[' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
            }
            b'{' => {
                if depth == 0 {
                    return Some(i);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

/// Top-level `key: value` entries of an object literal `{...}`. Shorthand `{ a }` yields
/// `("a", "a")`, a spread `...x` yields `("...", "x")`; methods are skipped.
fn object_entries(obj: &str) -> Vec<(String, String)> {
    let t = obj.trim();
    let inner = t
        .strip_prefix('{')
        .and_then(|r| r.strip_suffix('}'))
        .unwrap_or(t);
    let mut out = Vec::new();
    for entry in split_top_level_args(inner) {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        if let Some(spread) = entry.strip_prefix("...") {
            out.push(("...".to_string(), spread.trim().to_string()));
            continue;
        }
        if is_ident(entry) {
            out.push((entry.to_string(), entry.to_string()));
            continue;
        }
        let (key, rest) = if entry.starts_with(['"', '\'']) {
            let end = skip_simple_string(entry.as_bytes(), 0);
            let Some(k) = super::parse_quoted_string(&entry[..end], super::EscapeFlavor::Js) else {
                continue;
            };
            (k, entry[end..].trim_start())
        } else {
            let end = entry
                .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                .unwrap_or(entry.len());
            (entry[..end].to_string(), entry[end..].trim_start())
        };
        let rest = rest.strip_prefix('?').unwrap_or(rest).trim_start();
        if let Some(value) = rest.strip_prefix(':') {
            if !key.is_empty() {
                out.push((key, value.trim().to_string()));
            }
        }
    }
    out
}

/// Collects `const|let|var NAME = expr` and `function NAME(...) { return expr }`
/// bindings (any nesting level).
fn collect_bindings(src: &str) -> Symbols {
    let mut syms = Symbols::default();
    let bytes = src.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                i = skip_simple_string(bytes, i);
                continue;
            }
            b'`' => {
                i = template_end(&src[i..]).map_or(bytes.len(), |e| i + e + 1);
                continue;
            }
            _ => {}
        }
        let at_word = i == 0
            || !(bytes[i - 1].is_ascii_alphanumeric()
                || bytes[i - 1] == b'_'
                || bytes[i - 1] == b'$'
                || bytes[i - 1] == b'.');
        if !at_word || !src.is_char_boundary(i) {
            i += 1;
            continue;
        }
        let rest = &src[i..];
        let kw = ["const ", "let ", "var ", "function ", "async function "]
            .into_iter()
            .find(|k| rest.starts_with(k));
        let Some(kw) = kw else {
            i += 1;
            continue;
        };
        let after = i + kw.len();
        let name_start = after + (src[after..].len() - src[after..].trim_start().len());
        let name_end = src[name_start..]
            .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
            .map_or(src.len(), |r| name_start + r);
        let name = &src[name_start..name_end];
        if name.is_empty() || !is_ident(name) {
            i = after;
            continue;
        }
        if kw.ends_with("function ") {
            if let Some(body) = function_return_expr(src, name_end) {
                syms.insert(name, &format!("{FN_MARK}{body}"));
            }
            i = name_end;
            continue;
        }
        let Some(eq) = binding_equals(src, name_end) else {
            i = name_end;
            continue;
        };
        let end = expr_end(src, eq + 1);
        let value = src[eq + 1..end].trim();
        if let Some(body) = arrow_body(value) {
            syms.insert(name, &format!("{FN_MARK}{body}"));
        } else {
            syms.insert(name, value);
        }
        i = name_end;
    }
    syms
}

/// After `NAME`, finds the `=` of `NAME[: Type] = value` (not `==`, `=>`).
fn binding_equals(src: &str, from: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut i = from;
    let mut depth = 0i32;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' | b'<' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'>' if bytes.get(i.wrapping_sub(1)) != Some(&b'=') => depth -= 1,
            b'=' if depth == 0 => {
                let next = bytes.get(i + 1).copied();
                if next == Some(b'=') || next == Some(b'>') {
                    i += 2;
                    continue;
                }
                return Some(i);
            }
            // `let x;`: a declaration without a value.
            b';' if depth <= 0 => return None,
            _ => {}
        }
        if depth < 0 {
            return None;
        }
        i += 1;
    }
    None
}

/// End (exclusive) of the expression starting at `from`, in a statement context.
fn expr_end(src: &str, from: usize) -> usize {
    let bytes = src.as_bytes();
    let mut depth = 0i32;
    let mut i = from;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                i = skip_simple_string(bytes, i);
                continue;
            }
            b'`' => {
                i = template_end(&src[i..]).map_or(bytes.len(), |e| i + e + 1);
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                if depth == 0 {
                    return i;
                }
                depth -= 1;
            }
            b';' | b',' if depth == 0 => return i,
            b'\n' if depth == 0 => {
                let prev = src[from..i].trim_end().bytes().last();
                let next = src[i..].trim_start().bytes().next();
                let continues_prev = matches!(
                    prev,
                    Some(
                        b'=' | b'('
                            | b'['
                            | b'{'
                            | b','
                            | b'+'
                            | b'-'
                            | b'*'
                            | b'/'
                            | b'|'
                            | b'&'
                            | b'?'
                            | b':'
                            | b'>'
                            | b'<'
                    ) | None
                );
                let continues_next = matches!(
                    next,
                    Some(
                        b'.' | b'?' | b':' | b'+' | b'-' | b'*' | b'/' | b'|' | b'&' | b'>' | b'<'
                    )
                );
                if !continues_prev && !continues_next {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

/// The returned expression of `(params) => expr` / `async () => { ... return expr }`.
fn arrow_body(value: &str) -> Option<String> {
    let v = value.trim();
    let v = v.strip_prefix("async").map_or(v, str::trim_start);
    let after_params = if v.starts_with('(') {
        let close = find_balanced(v, 0, b'(', b')')?;
        &v[close + 1..]
    } else {
        let end = v.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))?;
        if end == 0 {
            return None;
        }
        &v[end..]
    };
    let after_params = after_params.trim_start();
    // Optional return type annotation before `=>`.
    let arrow = if after_params.starts_with("=>") {
        0
    } else if after_params.starts_with(':') {
        after_params.find("=>")?
    } else {
        return None;
    };
    let body = after_params[arrow + 2..].trim();
    if body.starts_with('{') {
        let close = find_balanced(body, 0, b'{', b'}')?;
        return last_return(&body[1..close]);
    }
    Some(body.to_string())
}

/// For `function NAME(...)[: T] { body }`, the expression of its last top-level `return`.
fn function_return_expr(src: &str, name_end: usize) -> Option<String> {
    let open = name_end + src[name_end..].find('(')?;
    let close = find_balanced(src, open, b'(', b')')?;
    let brace = close + src[close..].find('{')?;
    let end = find_balanced(src, brace, b'{', b'}')?;
    last_return(&src[brace + 1..end])
}

fn last_return(body: &str) -> Option<String> {
    let bytes = body.as_bytes();
    let mut depth = 0i32;
    let mut i = 0usize;
    let mut found = None;
    while i < bytes.len() {
        if !super::budget::tick() {
            return found;
        }
        match bytes[i] {
            b'"' | b'\'' => {
                i = skip_simple_string(bytes, i);
                continue;
            }
            b'`' => {
                i = template_end(&body[i..]).map_or(bytes.len(), |e| i + e + 1);
                continue;
            }
            b'{' => depth += 1,
            b'}' => depth -= 1,
            b'r' if depth == 0
                && body[i..].starts_with("return")
                && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
                && body[i + 6..].starts_with(|c: char| {
                    c.is_whitespace() || c == '(' || c == '`' || c == '"' || c == '\''
                }) =>
            {
                let start = i + 6;
                let end = expr_end(body, start);
                found = Some(body[start..end].trim().to_string());
                i = end;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    found.filter(|f| !f.is_empty())
}
