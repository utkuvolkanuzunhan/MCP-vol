//! `mcp-vol fix --write`: writes repaired tools back into the user's original JSON document.
//!
//! Re-serializing the parsed [`Catalog`] would drop everything `ToolSpec` does not model
//! (JSON-RPC envelopes, `nextCursor`, `_meta`, vendor `x-*` keys, unknown annotation fields)
//! and turn a bare array into `{"tools": [...]}`. Instead, only the fields a patch actually
//! changed are written into the original document; everything else is kept.
//!
//! `serde_json::Value` sorts object keys (the `preserve_order` feature would add a dependency),
//! so the document is held in a small order-preserving tree instead: a one-hint fix stays a
//! one-line diff instead of re-sorting the whole file. A leading byte order mark, compact vs.
//! pretty layout, and the trailing newline are kept as well.

use std::fmt;

use mcp_vol::Catalog;
use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};
use serde_json::{Map, Number, Value};

/// Applies the per-tool differences between `before` and `after` to `original_json` and
/// returns the updated document. Tools are matched by position, which the fixer preserves
/// (it renames tools in place and never adds, removes, or reorders them).
pub fn merge_fixed_tools(
    original_json: &str,
    before: &Catalog,
    after: &Catalog,
) -> Result<String, String> {
    let (bom, text) = match original_json.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", original_json),
    };
    let original: Node =
        serde_json::from_str(text).map_err(|e| format!("re-reading catalog: {e}"))?;
    let mut doc = original.clone();
    let tools = tools_array_mut(&mut doc)
        .ok_or_else(|| "catalog no longer contains a tools array".to_string())?;
    if tools.len() != before.len() || before.len() != after.len() {
        return Err(format!(
            "tool count changed while fixing ({} on disk, {} parsed, {} fixed)",
            tools.len(),
            before.len(),
            after.len()
        ));
    }

    for ((slot, old), new) in tools.iter_mut().zip(before.tools()).zip(after.tools()) {
        let Node::Object(slot) = slot else {
            continue;
        };
        let old = to_object(old)?;
        let new = to_object(new)?;
        merge_changed_keys(slot, &old, &new, Level::Tool);
    }

    // Preferred: splice only the changed values into the original text, keeping the user's
    // formatting everywhere else. Fallback: re-serialize the order-preserving tree.
    let body = match splice::apply(text, &original, &doc) {
        Some(spliced) => spliced,
        None => {
            let compact = !text.trim().contains('\n');
            let body = if compact {
                serde_json::to_string(&doc)
            } else {
                serde_json::to_string_pretty(&doc)
            }
            .map_err(|e| e.to_string())?;
            let newline = if text.ends_with('\n') || !compact {
                "\n"
            } else {
                ""
            };
            format!("{body}{newline}")
        }
    };

    // The file must read back as exactly the fixed catalog the report was computed from;
    // otherwise the report would claim a score the file on disk does not have.
    let reread = Catalog::from_mcp_json(&body)
        .map_err(|e| format!("the fixed catalog would not read back ({e})"))?;
    if reread.tools() != after.tools() {
        return Err("the fixed catalog would not read back as the repaired tools".into());
    }
    Ok(format!("{bom}{body}"))
}

/// Order-preserving JSON tree (objects keep their keys in document order).
#[derive(Debug, Clone, PartialEq)]
enum Node {
    Null,
    Bool(bool),
    Number(Number),
    String(String),
    Array(Vec<Node>),
    Object(Vec<(String, Node)>),
}

impl From<&Value> for Node {
    fn from(v: &Value) -> Self {
        match v {
            Value::Null => Node::Null,
            Value::Bool(b) => Node::Bool(*b),
            Value::Number(n) => Node::Number(n.clone()),
            Value::String(s) => Node::String(s.clone()),
            Value::Array(a) => Node::Array(a.iter().map(Node::from).collect()),
            Value::Object(o) => {
                Node::Object(o.iter().map(|(k, v)| (k.clone(), v.into())).collect())
            }
        }
    }
}

fn get_mut<'a>(obj: &'a mut [(String, Node)], key: &str) -> Option<&'a mut Node> {
    obj.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn contains(obj: &[(String, Node)], key: &str) -> bool {
    obj.iter().any(|(k, _)| k == key)
}

/// Replaces `key` in place, or appends it when absent.
fn insert(obj: &mut Vec<(String, Node)>, key: String, value: Node) {
    match get_mut(obj, &key) {
        Some(slot) => *slot = value,
        None => obj.push((key, value)),
    }
}

impl<'de> Deserialize<'de> for Node {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct NodeVisitor;
        impl<'de> Visitor<'de> for NodeVisitor {
            type Value = Node;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_unit<E>(self) -> Result<Node, E> {
                Ok(Node::Null)
            }
            fn visit_bool<E>(self, b: bool) -> Result<Node, E> {
                Ok(Node::Bool(b))
            }
            fn visit_i64<E>(self, n: i64) -> Result<Node, E> {
                Ok(Node::Number(n.into()))
            }
            fn visit_u64<E>(self, n: u64) -> Result<Node, E> {
                Ok(Node::Number(n.into()))
            }
            fn visit_f64<E: serde::de::Error>(self, n: f64) -> Result<Node, E> {
                Number::from_f64(n)
                    .map(Node::Number)
                    .ok_or_else(|| E::custom("non-finite number"))
            }
            fn visit_str<E>(self, s: &str) -> Result<Node, E> {
                Ok(Node::String(s.to_string()))
            }
            fn visit_string<E>(self, s: String) -> Result<Node, E> {
                Ok(Node::String(s))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Node, A::Error> {
                let mut out = Vec::new();
                while let Some(v) = seq.next_element()? {
                    out.push(v);
                }
                Ok(Node::Array(out))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Node, A::Error> {
                let mut out: Vec<(String, Node)> = Vec::new();
                while let Some((k, v)) = map.next_entry::<String, Node>()? {
                    // Duplicate keys: last one wins, as in `serde_json::Value`.
                    insert(&mut out, k, v);
                }
                Ok(Node::Object(out))
            }
        }
        d.deserialize_any(NodeVisitor)
    }
}

impl Serialize for Node {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Node::Null => s.serialize_unit(),
            Node::Bool(b) => s.serialize_bool(*b),
            Node::Number(n) => n.serialize(s),
            Node::String(v) => s.serialize_str(v),
            Node::Array(a) => {
                let mut seq = s.serialize_seq(Some(a.len()))?;
                for v in a {
                    seq.serialize_element(v)?;
                }
                seq.end()
            }
            Node::Object(o) => {
                let mut map = s.serialize_map(Some(o.len()))?;
                for (k, v) in o {
                    map.serialize_entry(k, v)?;
                }
                map.end()
            }
        }
    }
}

/// Same lookup order as `Catalog::from_mcp_json`: bare array, `tools`, then `result.tools`.
fn tools_array_mut(doc: &mut Node) -> Option<&mut Vec<Node>> {
    match doc {
        Node::Array(a) => Some(a),
        Node::Object(o) => {
            if contains(o, "tools") {
                match get_mut(o, "tools")? {
                    Node::Array(a) => Some(a),
                    _ => None,
                }
            } else {
                match get_mut(o, "result")? {
                    Node::Object(r) => match get_mut(r, "tools")? {
                        Node::Array(a) => Some(a),
                        _ => None,
                    },
                    _ => None,
                }
            }
        }
        _ => None,
    }
}

fn to_object(tool: &mcp_vol::ToolSpec) -> Result<Map<String, Value>, String> {
    match serde_json::to_value(tool).map_err(|e| e.to_string())? {
        Value::Object(map) => Ok(map),
        _ => Err("tool did not serialize to a JSON object".into()),
    }
}

/// Where in a tool object a key sits; only tool and annotation members have parser aliases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    Tool,
    Annotations,
    Other,
}

/// Alternative spellings `ToolSpec` accepts for tool-level members (see `mcp_vol::ToolSpec`).
const TOOL_ALIASES: &[(&str, &[&str])] = &[
    ("inputSchema", &["input_schema"]),
    ("outputSchema", &["output_schema"]),
    ("sourceLocation", &["source_location"]),
    ("sourceServer", &["source_server"]),
];

/// Alternative spellings `ToolHints` accepts for annotation members.
const ANNOTATION_ALIASES: &[(&str, &[&str])] = &[
    ("readOnlyHint", &["read_only_hint", "read_only"]),
    ("destructiveHint", &["destructive_hint", "destructive"]),
    ("idempotentHint", &["idempotent_hint", "idempotent"]),
    ("openWorldHint", &["open_world_hint", "open_world"]),
];

/// The spelling of `key` the user's document already uses at this level, so an edit replaces
/// `read_only_hint` instead of adding a second, conflicting `readOnlyHint` beside it.
fn user_spelling(slot: &[(String, Node)], key: &str, level: Level) -> String {
    let table = match level {
        Level::Tool => TOOL_ALIASES,
        Level::Annotations => ANNOTATION_ALIASES,
        Level::Other => &[],
    };
    if !contains(slot, key) {
        let aliases = table.iter().find(|(k, _)| *k == key).map(|(_, a)| *a);
        if let Some(alias) = aliases.into_iter().flatten().find(|a| contains(slot, a)) {
            return (*alias).to_string();
        }
    }
    key.to_string()
}

/// Writes keys whose value differs between `old` and `new` into `slot`, keeping key order.
/// Objects present on both sides are merged recursively, so unknown fields inside them (e.g.
/// vendor annotation keys or schema `x-*` keys) survive and untouched keys keep their place.
fn merge_changed_keys(
    slot: &mut Vec<(String, Node)>,
    old: &Map<String, Value>,
    new: &Map<String, Value>,
    level: Level,
) {
    let mut keys: Vec<&String> = old.keys().chain(new.keys()).collect();
    keys.sort();
    keys.dedup();
    for key in keys {
        let (before, after) = (old.get(key), new.get(key));
        if before == after {
            continue;
        }
        // The parser accepts snake_case aliases; keep the user's spelling.
        let target = user_spelling(slot, key, level);
        let child_level = if level == Level::Tool && key == "annotations" {
            Level::Annotations
        } else {
            Level::Other
        };
        match after {
            Some(Value::Object(after_obj)) => {
                let empty = Map::new();
                let before_obj = before.and_then(Value::as_object).unwrap_or(&empty);
                match get_mut(slot, &target) {
                    Some(Node::Object(existing)) => {
                        merge_changed_keys(existing, before_obj, after_obj, child_level);
                    }
                    _ => insert(slot, target, Node::from(&Value::Object(after_obj.clone()))),
                }
            }
            Some(value) => insert(slot, target, Node::from(value)),
            None => slot.retain(|(k, _)| *k != target),
        }
    }
}

/// Minimal text edits: replace, insert, or remove only the JSON values that changed.
mod splice {
    use serde_json::Value;

    use super::Node;

    struct Span {
        start: usize,
        end: usize,
        kind: Kind,
    }

    enum Kind {
        Scalar,
        Array(Vec<Span>),
        Object(Vec<Member>),
    }

    struct Member {
        key: String,
        key_start: usize,
        value: Span,
    }

    #[derive(Clone, Copy)]
    struct ParentStyle<'a> {
        multiline: bool,
        spaced: bool,
        indent: &'a str,
    }

    /// Returns `text` with the differences between `old` and `new` spliced in, or `None` when
    /// a safe minimal edit cannot be built (the caller then re-serializes the document).
    pub(super) fn apply(text: &str, old: &Node, new: &Node) -> Option<String> {
        let mut p = Parser {
            s: text.as_bytes(),
            i: 0,
        };
        p.ws();
        let root = p.value()?;
        let mut edits = Vec::new();
        let style = ParentStyle {
            multiline: false,
            spaced: text.contains(": "),
            indent: "",
        };
        diff(text, old, new, &root, style, &mut edits)?;
        edits.sort_by_key(|e: &(usize, usize, String)| (e.0, e.1));
        if edits.windows(2).any(|w| w[0].1 > w[1].0) {
            return None;
        }
        let mut out = text.to_string();
        for (start, end, with) in edits.into_iter().rev() {
            out.replace_range(start..end, &with);
        }
        // Safety net: the spliced text must parse to exactly the intended document.
        let got: Value = serde_json::from_str(&out).ok()?;
        let want: Value = serde_json::from_str(&serde_json::to_string(new).ok()?).ok()?;
        (got == want).then_some(out)
    }

    fn diff(
        text: &str,
        old: &Node,
        new: &Node,
        span: &Span,
        parent: ParentStyle<'_>,
        edits: &mut Vec<(usize, usize, String)>,
    ) -> Option<()> {
        if old == new {
            return Some(());
        }
        match (old, new, &span.kind) {
            (Node::Object(o), Node::Object(n), Kind::Object(members))
                if o.len() == members.len() =>
            {
                let obj_slice = &text[span.start..span.end];
                let child_style = ParentStyle {
                    multiline: obj_slice.contains('\n'),
                    spaced: if members.is_empty() {
                        parent.spaced
                    } else {
                        obj_slice.contains(": ")
                    },
                    indent: line_indent(text, span.start),
                };
                for (idx, m) in members.iter().enumerate() {
                    let old_v = &o[idx].1;
                    match n.iter().find(|(k, _)| *k == m.key) {
                        Some((_, new_v)) => diff(text, old_v, new_v, &m.value, child_style, edits)?,
                        None => edits.push(removal(members, idx)),
                    }
                }
                let added: Vec<&(String, Node)> = n
                    .iter()
                    .filter(|(k, _)| !o.iter().any(|(ok, _)| ok == k))
                    .collect();
                if !added.is_empty() {
                    edits.push(insertion(text, span, members, &added, parent)?);
                }
                Some(())
            }
            (Node::Array(o), Node::Array(n), Kind::Array(items))
                if o.len() == n.len() && o.len() == items.len() =>
            {
                let child_style = ParentStyle {
                    multiline: text[span.start..span.end].contains('\n'),
                    spaced: parent.spaced,
                    indent: line_indent(text, span.start),
                };
                for ((ov, nv), sp) in o.iter().zip(n).zip(items) {
                    diff(text, ov, nv, sp, child_style, edits)?;
                }
                Some(())
            }
            _ => {
                let indent = line_indent(text, span.start);
                let multiline = text[span.start..span.end].contains('\n');
                edits.push((span.start, span.end, render(new, multiline, indent)?));
                Some(())
            }
        }
    }

    fn removal(members: &[Member], idx: usize) -> (usize, usize, String) {
        let m = &members[idx];
        if idx > 0 {
            (members[idx - 1].value.end, m.value.end, String::new())
        } else if let Some(next) = members.get(1) {
            (m.key_start, next.key_start, String::new())
        } else {
            (m.key_start, m.value.end, String::new())
        }
    }

    fn insertion(
        text: &str,
        span: &Span,
        members: &[Member],
        added: &[&(String, Node)],
        parent: ParentStyle<'_>,
    ) -> Option<(usize, usize, String)> {
        let Some(last) = members.last() else {
            let multiline = text[span.start..span.end].contains('\n') || parent.multiline;
            let base_indent = line_indent(text, span.start);
            let step = base_indent
                .strip_prefix(parent.indent)
                .filter(|s| !s.is_empty())
                .unwrap_or("  ");
            let child_indent = format!("{base_indent}{step}");
            let mut out = String::from("{");
            for (idx, (key, value)) in added.iter().enumerate() {
                let key = serde_json::to_string(key).ok()?;
                if multiline {
                    if idx > 0 {
                        out.push(',');
                    }
                    out.push_str(&format!(
                        "\n{child_indent}{key}: {}",
                        render(value, true, &child_indent)?
                    ));
                } else {
                    let (comma, colon) = if parent.spaced {
                        (", ", ": ")
                    } else {
                        (",", ":")
                    };
                    if idx > 0 {
                        out.push_str(comma);
                    }
                    out.push_str(&format!("{key}{colon}{}", render(value, false, "")?));
                }
            }
            if multiline {
                out.push_str(&format!("\n{base_indent}}}"));
            } else {
                out.push('}');
            }
            return Some((span.start, span.end, out));
        };
        let multiline = text[span.start..span.end].contains('\n');
        let spaced = text[span.start..span.end].contains(": ");
        let mut out = String::new();
        for (key, value) in added {
            let key = serde_json::to_string(key).ok()?;
            if multiline {
                let indent = line_indent(text, last.key_start);
                out.push_str(&format!(
                    ",\n{indent}{key}: {}",
                    render(value, true, indent)?
                ));
            } else {
                let (comma, colon) = if spaced { (", ", ": ") } else { (",", ":") };
                out.push_str(&format!("{comma}{key}{colon}{}", render(value, false, "")?));
            }
        }
        Some((last.value.end, last.value.end, out))
    }

    fn render(v: &Node, multiline: bool, indent: &str) -> Option<String> {
        if !multiline {
            return serde_json::to_string(v).ok();
        }
        let pretty = serde_json::to_string_pretty(v).ok()?;
        Some(pretty.replace('\n', &format!("\n{indent}")))
    }

    /// Leading whitespace of the line containing byte `pos`.
    fn line_indent(text: &str, pos: usize) -> &str {
        let line_start = text[..pos].rfind('\n').map_or(0, |i| i + 1);
        let line = &text[line_start..pos];
        let n = line.len() - line.trim_start().len();
        &line[..n]
    }

    /// Span-recording JSON reader. The input already parsed with `serde_json`, so it is valid;
    /// any surprise yields `None` and the caller falls back to re-serializing.
    struct Parser<'a> {
        s: &'a [u8],
        i: usize,
    }

    impl Parser<'_> {
        fn ws(&mut self) {
            while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\t' | b'\n' | b'\r') {
                self.i += 1;
            }
        }

        fn value(&mut self) -> Option<Span> {
            let start = self.i;
            match *self.s.get(self.i)? {
                b'{' => {
                    self.i += 1;
                    let mut members = Vec::new();
                    self.ws();
                    if self.s.get(self.i) == Some(&b'}') {
                        self.i += 1;
                    } else {
                        loop {
                            self.ws();
                            let key_start = self.i;
                            self.string()?;
                            let key: String =
                                serde_json::from_slice(&self.s[key_start..self.i]).ok()?;
                            self.ws();
                            (self.s.get(self.i) == Some(&b':')).then_some(())?;
                            self.i += 1;
                            self.ws();
                            let value = self.value()?;
                            members.push(Member {
                                key,
                                key_start,
                                value,
                            });
                            self.ws();
                            match *self.s.get(self.i)? {
                                b',' => self.i += 1,
                                b'}' => {
                                    self.i += 1;
                                    break;
                                }
                                _ => return None,
                            }
                        }
                    }
                    // Duplicate keys would desynchronize members from the parsed tree.
                    let mut keys: Vec<&str> = members.iter().map(|m| m.key.as_str()).collect();
                    keys.sort_unstable();
                    if keys.windows(2).any(|w| w[0] == w[1]) {
                        return None;
                    }
                    Some(Span {
                        start,
                        end: self.i,
                        kind: Kind::Object(members),
                    })
                }
                b'[' => {
                    self.i += 1;
                    let mut items = Vec::new();
                    self.ws();
                    if self.s.get(self.i) == Some(&b']') {
                        self.i += 1;
                    } else {
                        loop {
                            self.ws();
                            items.push(self.value()?);
                            self.ws();
                            match *self.s.get(self.i)? {
                                b',' => self.i += 1,
                                b']' => {
                                    self.i += 1;
                                    break;
                                }
                                _ => return None,
                            }
                        }
                    }
                    Some(Span {
                        start,
                        end: self.i,
                        kind: Kind::Array(items),
                    })
                }
                b'"' => {
                    self.string()?;
                    Some(Span {
                        start,
                        end: self.i,
                        kind: Kind::Scalar,
                    })
                }
                _ => {
                    while self.i < self.s.len()
                        && !matches!(
                            self.s[self.i],
                            b',' | b']' | b'}' | b' ' | b'\t' | b'\n' | b'\r'
                        )
                    {
                        self.i += 1;
                    }
                    (self.i > start).then_some(Span {
                        start,
                        end: self.i,
                        kind: Kind::Scalar,
                    })
                }
            }
        }

        fn string(&mut self) -> Option<()> {
            (self.s.get(self.i) == Some(&b'"')).then_some(())?;
            self.i += 1;
            loop {
                match *self.s.get(self.i)? {
                    b'\\' => self.i += 2,
                    b'"' => {
                        self.i += 1;
                        return Some(());
                    }
                    _ => self.i += 1,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mcp_vol::{apply_patches, AuditConfig, PatchConfidence};

    fn fix(raw: &str) -> String {
        let before = Catalog::from_mcp_json(raw).unwrap();
        let (after, _) = apply_patches(&before, &AuditConfig::default(), PatchConfidence::Medium);
        merge_fixed_tools(raw, &before, &after).unwrap()
    }

    #[test]
    fn keeps_envelope_vendor_fields_and_unknown_annotation_keys() {
        let raw = r#"{"jsonrpc":"2.0","id":7,"result":{"nextCursor":null,"tools":[
            {"name":"delete_index","description":"Deletes the index.","_meta":{"k":1},"x-vendor":"keep",
             "annotations":{"readOnlyHint":true,"x-extra":"keep"},
             "inputSchema":{"type":"object","properties":{}}}]}}"#;
        let out: Value = serde_json::from_str(&fix(raw)).unwrap();
        assert_eq!(out["jsonrpc"], "2.0");
        assert_eq!(out["id"], 7);
        assert!(out["result"].get("nextCursor").is_some());
        let tool = &out["result"]["tools"][0];
        assert_eq!(tool["_meta"]["k"], 1);
        assert_eq!(tool["x-vendor"], "keep");
        assert_eq!(tool["annotations"]["x-extra"], "keep");
        assert_eq!(tool["annotations"]["readOnlyHint"], false);
    }

    #[test]
    fn keeps_bare_array_shape_and_untouched_tools_verbatim() {
        let raw = r#"[{"name":"delete_index","description":"Deletes the index.","annotations":{"readOnlyHint":true}},
                      {"name":"get_time","description":"Returns the time.","custom":[1,2]}]"#;
        let out: Value = serde_json::from_str(&fix(raw)).unwrap();
        assert!(out.is_array());
        assert_eq!(out[1]["custom"], serde_json::json!([1, 2]));
        assert!(out[1].get("inputSchema").is_none(), "no defaults injected");
    }

    #[test]
    fn a_one_hint_fix_is_a_one_line_diff() {
        let raw = "{\n  \"tools\": [\n    {\n      \"name\": \"delete_index\",\n      \"description\": \"Deletes the index.\",\n      \"inputSchema\": {\"type\": \"object\", \"properties\": {\"z\": {\"type\": \"string\"}, \"a\": {\"type\": \"string\"}}},\n      \"annotations\": {\"readOnlyHint\": true, \"destructiveHint\": false}\n    }\n  ]\n}\n";
        let before = Catalog::from_mcp_json(raw).unwrap();
        let (after, _) = apply_patches(&before, &AuditConfig::default(), PatchConfidence::High);
        let out = merge_fixed_tools(raw, &before, &after).unwrap();
        // Key order (name, description, inputSchema, annotations; z before a) is kept.
        let order = [
            "\"name\"",
            "\"description\"",
            "\"inputSchema\"",
            "\"z\"",
            "\"a\"",
            "\"annotations\"",
        ];
        let pos: Vec<usize> = order.iter().map(|k| out.find(k).unwrap()).collect();
        assert!(pos.windows(2).all(|w| w[0] < w[1]), "{out}");
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["tools"][0]["annotations"]["readOnlyHint"], false);
        assert_eq!(v["tools"][0]["annotations"]["destructiveHint"], true);
        assert!(out.ends_with("}\n"));
        // Only the two hint values changed; every other byte is the user's own formatting.
        let changed: Vec<(&str, &str)> = raw
            .lines()
            .zip(out.lines())
            .filter(|(a, b)| a != b)
            .collect();
        assert_eq!(changed.len(), 1, "{out}");
        assert_eq!(raw.lines().count(), out.lines().count());
    }

    #[test]
    fn splices_additions_and_removals_without_reformatting() {
        // VOL016 removes an empty outputSchema stub, VOL007 adds annotations.
        let raw = "{\"tools\": [\n  {\"name\": \"get_time\", \"description\": \"Returns the current UTC time as an ISO 8601 string.\",\n   \"inputSchema\": { \"type\": \"object\" },\n   \"outputSchema\": { \"type\": \"object\" }}\n]}\n";
        let out = fix(raw);
        assert!(
            out.contains("\"inputSchema\": { \"type\": \"object\" }"),
            "{out}"
        );
        assert!(!out.contains("outputSchema"), "{out}");
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["tools"][0]["annotations"]["readOnlyHint"], true);
        assert!(out.ends_with("]}\n"));
    }

    #[test]
    fn keeps_bom_and_compact_layout() {
        let raw = "\u{feff}[{\"name\":\"delete_index\",\"description\":\"Deletes the index.\",\"annotations\":{\"readOnlyHint\":true}}]";
        let out = fix(raw);
        assert!(
            out.starts_with("\u{feff}[{\"name\":\"delete_index\""),
            "{out}"
        );
        assert!(!out.contains('\n'));
    }

    /// The written file must parse again and audit exactly like the fixed catalog.
    fn assert_reparses_to_fixed(raw: &str, out: &str) {
        let before = Catalog::from_mcp_json(raw).unwrap();
        let (after, _) = apply_patches(&before, &AuditConfig::default(), PatchConfidence::Medium);
        let reread = Catalog::from_mcp_json(out).unwrap_or_else(|e| panic!("{e}\n{out}"));
        assert_eq!(reread.tools(), after.tools(), "{out}");
    }

    #[test]
    fn keeps_snake_case_annotation_and_output_schema_spellings() {
        let raw = r#"{"tools":[{"name":"delete_index","description":"Deletes the search index permanently.",
            "input_schema":{"type":"object","properties":{}},
            "output_schema":{"type":"object"},
            "annotations":{"read_only_hint":true,"destructive_hint":false}}]}"#;
        let out = fix(raw);
        assert_reparses_to_fixed(raw, &out);
        let v: Value = serde_json::from_str(&out).unwrap();
        let tool = &v["tools"][0];
        assert_eq!(tool["annotations"]["read_only_hint"], false, "{out}");
        assert!(tool["annotations"].get("readOnlyHint").is_none(), "{out}");
        assert!(tool.get("output_schema").is_none(), "{out}");
        assert!(tool.get("outputSchema").is_none(), "{out}");
    }

    #[test]
    fn keeps_short_annotation_aliases() {
        let raw = r#"[{"name":"get_cache_stats","description":"Removes expired entries from the cache.",
            "inputSchema":{"type":"object"},"annotations":{"destructive":false,"idempotent":true}}]"#;
        let out = fix(raw);
        assert_reparses_to_fixed(raw, &out);
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v[0]["annotations"]["destructive"], true, "{out}");
        assert!(
            v[0]["annotations"].get("destructiveHint").is_none(),
            "{out}"
        );
    }

    #[test]
    fn snake_case_input_schema_receives_schema_patches() {
        let raw = r#"[{"name":"list_items","description":"Lists every inventory item stored locally.",
            "input_schema":{"type":"array"}}]"#;
        let out = fix(raw);
        assert_reparses_to_fixed(raw, &out);
        assert!(!out.contains("\"inputSchema\""), "{out}");
    }

    #[test]
    fn node_round_trips_arbitrary_json_in_document_order() {
        let raw = r#"{"b":[1,-2,3.5,1e3,true,null,"\u00e9"],"a":{"y":{},"x":[]},"c":18446744073709551615}"#;
        let node: Node = serde_json::from_str(raw).unwrap();
        let out = serde_json::to_string(&node).unwrap();
        assert_eq!(
            out,
            r#"{"b":[1,-2,3.5,1000.0,true,null,"é"],"a":{"y":{},"x":[]},"c":18446744073709551615}"#
        );
    }

    #[test]
    fn d2_splices_into_empty_object_without_reformatting() {
        // Two-line compact catalog: only the second tool's empty `properties:{}` changes.
        let compact = concat!(
            r#"[{"name":"get_time","description":"Returns the current UTC time as an ISO 8601 string.","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}},"#,
            "\n",
            r#"{"name":"list_items","description":"Lists every inventory item stored locally.","inputSchema":{"type":"object","properties":{}},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}}]"#,
            "\n"
        );
        let out = fix(compact);
        assert_reparses_to_fixed(compact, &out);
        let raw_lines: Vec<&str> = compact.lines().collect();
        let out_lines: Vec<&str> = out.lines().collect();
        assert_eq!(out_lines.len(), 2, "{out}");
        assert_eq!(out_lines[0], raw_lines[0], "{out}");
        assert!(out_lines[1].contains(r#""properties":{"limit":"#), "{out}");

        // Pretty-printed catalog with 4-space indentation keeps surrounding formatting.
        let pretty = concat!(
            "{\n",
            "    \"tools\": [\n",
            "        {\n",
            "            \"name\": \"list_items\",\n",
            "            \"description\": \"Lists every inventory item stored locally.\",\n",
            "            \"inputSchema\": {\n",
            "                \"type\": \"object\",\n",
            "                \"properties\": {}\n",
            "            },\n",
            "            \"annotations\": { \"readOnlyHint\": true, \"destructiveHint\": false, \"idempotentHint\": true, \"openWorldHint\": false }\n",
            "        }\n",
            "    ]\n",
            "}\n"
        );
        let pretty_out = fix(pretty);
        assert_reparses_to_fixed(pretty, &pretty_out);
        assert!(
            pretty_out.contains("            \"annotations\": { \"readOnlyHint\": true, \"destructiveHint\": false, \"idempotentHint\": true, \"openWorldHint\": false }"),
            "untouched annotation line was reformatted:\n{pretty_out}"
        );
        assert!(
            pretty_out
                .contains("                \"properties\": {\n                    \"limit\":"),
            "inserted key did not match 4-space indentation:\n{pretty_out}"
        );
    }
}
