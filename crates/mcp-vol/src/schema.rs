use std::collections::BTreeSet;

use serde_json::{Map, Value};

/// Maximum recursion depth when walking nested JSON Schema structures.
const MAX_SCHEMA_DEPTH: usize = 6;

/// Upper bound on schema nodes visited per walk. Local `$ref`s are re-expanded at every use
/// site (so each parameter path is reported), which lets a tiny adversarial schema whose
/// definitions reference each other twice (`allOf: [{$ref: B}, {$ref: B}]`) expand
/// exponentially. The budget keeps every walk linear in practice and is far above any real
/// tool schema.
const MAX_SCHEMA_NODE_VISITS: usize = 10_000;

/// A single flattened parameter discovered by walking an MCP tool's `inputSchema` recursively.
#[derive(Debug, Clone)]
pub(crate) struct SchemaParam<'a> {
    /// Dot-separated path (e.g. `query` or `filters.date_range.start_date`).
    pub(crate) path: String,
    /// Leaf property name (e.g. `start_date`).
    pub(crate) name: String,
    /// RFC 6901 JSON Pointer suffix relative to `/tools/<tool>/inputSchema`.
    pub(crate) pointer_suffix: String,
    /// Raw property schema object as declared in its parent `properties` map (before
    /// following `$ref`), so sibling keywords next to `$ref` remain visible.
    pub(crate) raw: &'a Map<String, Value>,
    /// JSON Schema object for this parameter's documentation: the property itself when it
    /// carries a `description` (even next to a `$ref`), otherwise the first `$ref` target
    /// carrying a `description` (or the final resolved target).
    pub(crate) schema: &'a Map<String, Value>,
    /// The final `$ref` target when the property is a resolvable local `$ref` (following
    /// chained `$ref`s), otherwise the property itself. Type and constraint checks read
    /// [`Self::raw`], [`Self::schema`], and this, so `{"$ref": "#/$defs/Status", "description": "..."}`
    /// and `{"$ref": "#/$defs/Str", "enum": [...]}` keep both target and sibling keywords.
    pub(crate) resolved: &'a Map<String, Value>,
    /// Whether this parameter is listed in its parent object's `required` array.
    pub(crate) is_required: bool,
}

/// Walks an `inputSchema` object recursively (resolving local `#/$defs/...` and
/// `#/definitions/...` `$ref`s safely with cycle protection) and returns all parameters.
pub(crate) fn collect_schema_params<'a>(root: &'a Map<String, Value>) -> Vec<SchemaParam<'a>> {
    let mut out = Vec::new();
    let mut state = WalkState {
        visited_refs: BTreeSet::new(),
        visits_remaining: MAX_SCHEMA_NODE_VISITS,
    };
    walk_object(root, root, "", "", 0, &mut state, &mut out);
    out
}

/// Returns `true` if `schema` declares `"type": "string"` or includes `"string"` in a type array.
pub(crate) fn schema_is_string(schema: &Map<String, Value>) -> bool {
    match schema.get("type") {
        Some(Value::String(s)) => s == "string",
        Some(Value::Array(arr)) => arr.iter().any(|v| v.as_str() == Some("string")),
        _ => false,
    }
}

/// Returns `true` if `schema` is a container type (`object` or `array`).
pub(crate) fn schema_is_container(schema: &Map<String, Value>) -> bool {
    let check = |s: &str| s == "object" || s == "array";
    match schema.get("type") {
        Some(Value::String(s)) => check(s),
        Some(Value::Array(arr)) => arr.iter().filter_map(Value::as_str).any(check),
        _ => schema.contains_key("properties") || schema.contains_key("items"),
    }
}

/// Returns `true` if `schema` carries a non-empty `description` string.
pub(crate) fn has_description(schema: &Map<String, Value>) -> bool {
    schema
        .get("description")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
}

/// Returns `true` if an `outputSchema` object is an uninformative stub (e.g., `{"type": "object"}`
/// with no `properties`, `$ref`, `oneOf`, `anyOf`, `allOf`, or typed `additionalProperties`).
pub(crate) fn is_empty_output_schema(output_schema: &Map<String, Value>) -> bool {
    let is_object = match output_schema.get("type") {
        Some(Value::String(s)) => s == "object",
        Some(Value::Array(arr)) => arr.iter().any(|v| v.as_str() == Some("object")),
        None => output_schema.is_empty(),
        _ => false,
    };
    if !is_object {
        return false;
    }

    let has_props = output_schema
        .get("properties")
        .and_then(Value::as_object)
        .is_some_and(|p| !p.is_empty());
    let has_combinator = output_schema.contains_key("$ref")
        || output_schema.contains_key("oneOf")
        || output_schema.contains_key("anyOf")
        || output_schema.contains_key("allOf");
    let has_typed_additional = output_schema
        .get("additionalProperties")
        .is_some_and(Value::is_object);

    !has_props && !has_combinator && !has_typed_additional
}

/// Mutable bookkeeping shared across one [`collect_schema_params`] walk.
struct WalkState {
    /// `$ref`s on the current recursion path (cycle protection).
    visited_refs: BTreeSet<String>,
    /// Nodes still allowed before the walk stops (see `MAX_SCHEMA_NODE_VISITS`).
    visits_remaining: usize,
}

fn walk_object<'a>(
    root: &'a Map<String, Value>,
    node: &'a Map<String, Value>,
    path_prefix: &str,
    ptr_prefix: &str,
    depth: usize,
    state: &mut WalkState,
    out: &mut Vec<SchemaParam<'a>>,
) {
    if depth > MAX_SCHEMA_DEPTH || state.visits_remaining == 0 {
        return;
    }
    state.visits_remaining -= 1;

    // Resolve local `$ref` if present, preventing infinite recursion on cyclic graphs.
    // Continue after resolving so Draft 2019-09 / 2020-12 sibling keywords next to `$ref`
    // (`properties`, `allOf`/`oneOf`/`anyOf`) are also walked.
    if let Some(ref_str) = node.get("$ref").and_then(Value::as_str) {
        if state.visited_refs.insert(ref_str.to_string()) {
            if let Some(target) = resolve_local_ref(root, ref_str) {
                walk_object(root, target, path_prefix, ptr_prefix, depth, state, out);
            }
            state.visited_refs.remove(ref_str);
        }
    }

    // Walk combinator branches (`allOf`, `oneOf`, `anyOf`).
    for combinator in ["allOf", "oneOf", "anyOf"] {
        if let Some(branches) = node.get(combinator).and_then(Value::as_array) {
            for (idx, branch) in branches.iter().enumerate() {
                if let Some(obj) = branch.as_object() {
                    let branch_ptr = format!("{ptr_prefix}/{combinator}/{idx}");
                    walk_object(root, obj, path_prefix, &branch_ptr, depth, state, out);
                }
            }
        }
    }

    let required: BTreeSet<&str> = node
        .get("required")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();

    let Some(props) = node.get("properties").and_then(Value::as_object) else {
        return;
    };

    for (prop_name, prop_val) in props {
        let Some(raw_obj) = prop_val.as_object() else {
            continue;
        };

        // Follow local `$ref` chains iteratively while keeping sibling `description` / constraints.
        let resolved = resolve_ref_chain(root, raw_obj, &state.visited_refs);
        let resolved_obj = resolved.target;
        let effective_schema = resolved.described.unwrap_or(resolved_obj);
        let ref_chain = resolved.chain;

        let path = if path_prefix.is_empty() {
            prop_name.clone()
        } else {
            format!("{path_prefix}.{prop_name}")
        };
        let ptr = format!("{ptr_prefix}/properties/{}", escape_ptr(prop_name));

        out.push(SchemaParam {
            path: path.clone(),
            name: prop_name.clone(),
            pointer_suffix: ptr.clone(),
            raw: raw_obj,
            schema: effective_schema,
            resolved: resolved_obj,
            is_required: required.contains(prop_name.as_str()),
        });

        // Recurse into `$ref` targets (including chains) and sibling nested objects/combinators.
        if raw_obj.contains_key("$ref")
            || raw_obj.contains_key("properties")
            || raw_obj.contains_key("allOf")
            || raw_obj.contains_key("oneOf")
            || raw_obj.contains_key("anyOf")
        {
            walk_object(root, raw_obj, &path, &ptr, depth + 1, state, out);
        }

        if let Some(items_obj) = raw_obj.get("items").and_then(Value::as_object) {
            let item_path = format!("{path}[]");
            let item_ptr = format!("{ptr}/items");
            walk_object(
                root,
                items_obj,
                &item_path,
                &item_ptr,
                depth + 1,
                state,
                out,
            );
        }

        if !std::ptr::eq(resolved_obj, raw_obj) {
            if let Some(items_obj) = resolved_obj.get("items").and_then(Value::as_object) {
                for rk in &ref_chain {
                    state.visited_refs.insert(rk.clone());
                }
                let item_path = format!("{path}[]");
                let item_ptr = format!("{ptr}/items");
                walk_object(
                    root,
                    items_obj,
                    &item_path,
                    &item_ptr,
                    depth + 1,
                    state,
                    out,
                );
                for rk in &ref_chain {
                    state.visited_refs.remove(rk);
                }
            }
        }
    }
}

struct ResolvedRefChain<'a> {
    target: &'a Map<String, Value>,
    described: Option<&'a Map<String, Value>>,
    chain: Vec<String>,
}

fn resolve_ref_chain<'a>(
    root: &'a Map<String, Value>,
    start: &'a Map<String, Value>,
    visited_refs: &BTreeSet<String>,
) -> ResolvedRefChain<'a> {
    let mut current = start;
    let mut described = has_description(start).then_some(start);
    let mut chain: Vec<String> = Vec::new();
    let mut hops = 0usize;

    while let Some(ref_str) = current.get("$ref").and_then(Value::as_str) {
        if hops >= MAX_SCHEMA_DEPTH + 4
            || visited_refs.contains(ref_str)
            || chain.iter().any(|s| s == ref_str)
        {
            break;
        }
        let Some(target) = resolve_local_ref(root, ref_str) else {
            break;
        };
        chain.push(ref_str.to_string());
        current = target;
        if described.is_none() && has_description(current) {
            described = Some(current);
        }
        hops += 1;
    }

    ResolvedRefChain {
        target: current,
        described,
        chain,
    }
}

fn parse_rfc6901_array_index(seg: &str) -> Option<usize> {
    if seg == "0" {
        return Some(0);
    }
    let bytes = seg.as_bytes();
    if bytes.first().is_some_and(|b| matches!(b, b'1'..=b'9'))
        && bytes.iter().all(u8::is_ascii_digit)
    {
        seg.parse::<usize>().ok()
    } else {
        None
    }
}

fn resolve_local_ref<'a>(
    root: &'a Map<String, Value>,
    ref_str: &str,
) -> Option<&'a Map<String, Value>> {
    let pointer = ref_str.strip_prefix('#')?;
    if pointer.is_empty() {
        return Some(root);
    }
    let Some(trimmed) = pointer.strip_prefix('/') else {
        // `#name` is a plain-name fragment: a subschema declaring `"$anchor": "name"`
        // (or, in drafts before 2019-09, `"$id": "#name"`).
        let mut budget = MAX_SCHEMA_NODE_VISITS;
        return find_anchor(root, pointer, &mut budget);
    };
    let mut parts = trimmed.split('/');
    let first_seg = parts.next()?.replace("~1", "/").replace("~0", "~");
    let mut current = root.get(&first_seg)?;
    for raw_seg in parts {
        let seg = raw_seg.replace("~1", "/").replace("~0", "~");
        current = match current {
            Value::Object(map) => map.get(&seg)?,
            Value::Array(arr) => {
                let idx = parse_rfc6901_array_index(&seg)?;
                arr.get(idx)?
            }
            _ => return None,
        };
    }
    current.as_object()
}

/// Depth-first search for the subschema whose `$anchor` (or legacy `$id: "#name"`) is `name`.
fn find_anchor<'a>(
    node: &'a Map<String, Value>,
    name: &str,
    budget: &mut usize,
) -> Option<&'a Map<String, Value>> {
    if *budget == 0 {
        return None;
    }
    *budget -= 1;
    let anchor = node.get("$anchor").and_then(Value::as_str);
    let legacy_id = node
        .get("$id")
        .and_then(Value::as_str)
        .and_then(|id| id.strip_prefix('#'));
    if anchor == Some(name) || legacy_id == Some(name) {
        return Some(node);
    }
    for value in node.values() {
        let found = match value {
            Value::Object(child) => find_anchor(child, name, budget),
            Value::Array(items) => items
                .iter()
                .filter_map(Value::as_object)
                .find_map(|child| find_anchor(child, name, budget)),
            _ => None,
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

/// Structural JSON Schema health diagnostics used by `VOL020`, `VOL021`, and `VOL023`.
#[derive(Debug, Clone, Default)]
pub(crate) struct SchemaIntegrityReport {
    /// True if root `inputSchema` declares a non-object type or omits `"type": "object"` while non-empty.
    pub(crate) root_not_object: bool,
    /// Present when root `inputSchema` uses a top-level combinator (`oneOf`/`anyOf`/`allOf`),
    /// which major LLM tool-calling compilers reject.
    pub(crate) root_combinator: Option<&'static str>,
    /// External or unresolvable `$ref` targets discovered anywhere in the schema.
    pub(crate) broken_refs: Vec<String>,
    /// `(object_pointer_suffix, missing_property_name)` pairs where `required` names an undeclared property.
    pub(crate) dangling_required: Vec<(String, String)>,
    /// `(param_path, description)` pairs for unsatisfiable constraints (empty enum, inverted bounds).
    pub(crate) invalid_constraints: Vec<(String, String)>,
    /// Maximum nested object/array depth encountered (cycle-safe).
    pub(crate) max_nesting_depth: usize,
    /// True when the walk stopped early because the schema expanded past
    /// `MAX_SCHEMA_NODE_VISITS` nodes (pathologically complex `$ref` graph).
    pub(crate) visit_budget_exhausted: bool,
    /// Nodes still allowed in this walk; private bookkeeping for the budget.
    visits_remaining: usize,
}

/// Inspects an `inputSchema` for structural compatibility, broken `$ref`s, dangling `required`
/// entries, unsatisfiable constraints, and excessive nesting depth without panicking on cycles.
pub(crate) fn inspect_schema_integrity(root: &Map<String, Value>) -> SchemaIntegrityReport {
    let mut report = SchemaIntegrityReport {
        visits_remaining: MAX_SCHEMA_NODE_VISITS,
        ..SchemaIntegrityReport::default()
    };

    // Check root type compatibility with MCP & OpenAI/Anthropic/Gemini function-calling compilers.
    match root.get("type") {
        Some(Value::String(s)) if s == "object" => {}
        Some(Value::String(_)) | Some(Value::Array(_)) | Some(_) => {
            report.root_not_object = true;
        }
        None => {
            if !root.is_empty() {
                report.root_not_object = true;
            }
        }
    }

    for comb in ["oneOf", "anyOf", "allOf"] {
        if root.contains_key(comb) {
            report.root_combinator = Some(comb);
            break;
        }
    }

    let mut visited_refs = BTreeSet::new();
    inspect_node(root, root, "", "", 0, &mut visited_refs, &mut report);

    report.broken_refs.sort();
    report.broken_refs.dedup();
    report
}

fn has_open_props(node: &Map<String, Value>) -> bool {
    node.contains_key("allOf")
        || node.contains_key("oneOf")
        || node.contains_key("anyOf")
        || node
            .get("patternProperties")
            .and_then(Value::as_object)
            .is_some_and(|m| !m.is_empty())
}

fn inspect_node<'a>(
    root: &'a Map<String, Value>,
    node: &'a Map<String, Value>,
    path_prefix: &str,
    ptr_prefix: &str,
    depth: usize,
    visited_refs: &mut BTreeSet<String>,
    report: &mut SchemaIntegrityReport,
) {
    if depth > report.max_nesting_depth {
        report.max_nesting_depth = depth;
    }
    if depth > MAX_SCHEMA_DEPTH + 4 {
        return;
    }
    if report.visits_remaining == 0 {
        report.visit_budget_exhausted = true;
        return;
    }
    report.visits_remaining -= 1;

    if let Some(ref_str) = node.get("$ref").and_then(Value::as_str) {
        if !ref_str.starts_with('#') {
            report.broken_refs.push(ref_str.to_string());
        } else {
            match resolve_local_ref(root, ref_str) {
                Some(target) => {
                    if visited_refs.insert(ref_str.to_string()) {
                        inspect_node(
                            root,
                            target,
                            path_prefix,
                            ptr_prefix,
                            depth,
                            visited_refs,
                            report,
                        );
                        visited_refs.remove(ref_str);
                    }
                }
                None => {
                    report.broken_refs.push(ref_str.to_string());
                }
            }
        }
        if report.visit_budget_exhausted {
            return;
        }
    }

    // Check empty enum and inverted numeric/length/item bounds on this node.
    let label = if path_prefix.is_empty() {
        "<root>"
    } else {
        path_prefix
    };
    if let Some(arr) = node.get("enum").and_then(Value::as_array) {
        if arr.is_empty() {
            report
                .invalid_constraints
                .push((label.to_string(), "empty `enum` array".into()));
        }
    }
    if let (Some(min), Some(max)) = (
        node.get("minimum").and_then(Value::as_f64),
        node.get("maximum").and_then(Value::as_f64),
    ) {
        if min > max {
            report.invalid_constraints.push((
                label.to_string(),
                format!("minimum ({min}) > maximum ({max})"),
            ));
        }
    }
    if let (Some(min), Some(max)) = (
        node.get("minLength").and_then(Value::as_u64),
        node.get("maxLength").and_then(Value::as_u64),
    ) {
        if min > max {
            report.invalid_constraints.push((
                label.to_string(),
                format!("minLength ({min}) > maxLength ({max})"),
            ));
        }
    }
    if let (Some(min), Some(max)) = (
        node.get("minItems").and_then(Value::as_u64),
        node.get("maxItems").and_then(Value::as_u64),
    ) {
        if min > max {
            report.invalid_constraints.push((
                label.to_string(),
                format!("minItems ({min}) > maxItems ({max})"),
            ));
        }
    }

    // Check `required` entries against declared `properties` (including resolved `$ref` targets).
    if let Some(req_arr) = node.get("required").and_then(Value::as_array) {
        let props = node.get("properties").and_then(Value::as_object);
        let mut ref_target = None;
        let mut unresolved_ref = false;
        if node.get("$ref").and_then(Value::as_str).is_some() {
            let resolved = resolve_ref_chain(root, node, visited_refs);
            if resolved.chain.is_empty() || resolved.target.contains_key("$ref") {
                unresolved_ref = true;
            } else {
                ref_target = Some(resolved.target);
            }
        }
        // A `required` name may be declared by a combinator or `patternProperties` regex;
        // without a regex engine (core dependencies stay minimal) it cannot be proven undeclared.
        if !unresolved_ref && !has_open_props(node) && !ref_target.is_some_and(has_open_props) {
            let ref_props = ref_target
                .and_then(|t| t.get("properties"))
                .and_then(Value::as_object);
            for req in req_arr.iter().filter_map(Value::as_str) {
                let declared = props.is_some_and(|m| m.contains_key(req))
                    || ref_props.is_some_and(|m| m.contains_key(req));
                if !declared {
                    report
                        .dangling_required
                        .push((ptr_prefix.to_string(), req.to_string()));
                }
            }
        }
    }

    for combinator in ["allOf", "oneOf", "anyOf"] {
        if let Some(branches) = node.get(combinator).and_then(Value::as_array) {
            for (idx, branch) in branches.iter().enumerate() {
                if let Some(obj) = branch.as_object() {
                    let branch_ptr = format!("{ptr_prefix}/{combinator}/{idx}");
                    inspect_node(
                        root,
                        obj,
                        path_prefix,
                        &branch_ptr,
                        depth,
                        visited_refs,
                        report,
                    );
                }
            }
        }
    }

    if let Some(props) = node.get("properties").and_then(Value::as_object) {
        for (prop_name, prop_val) in props {
            if let Some(prop_obj) = prop_val.as_object() {
                let next_path = if path_prefix.is_empty() {
                    prop_name.clone()
                } else {
                    format!("{path_prefix}.{prop_name}")
                };
                let next_ptr = format!("{ptr_prefix}/properties/{}", escape_ptr(prop_name));
                inspect_node(
                    root,
                    prop_obj,
                    &next_path,
                    &next_ptr,
                    depth + 1,
                    visited_refs,
                    report,
                );
            }
        }
    }

    if let Some(items_obj) = node.get("items").and_then(Value::as_object) {
        let item_path = if path_prefix.is_empty() {
            "[]".to_string()
        } else {
            format!("{path_prefix}[]")
        };
        let item_ptr = format!("{ptr_prefix}/items");
        inspect_node(
            root,
            items_obj,
            &item_path,
            &item_ptr,
            depth + 1,
            visited_refs,
            report,
        );
    }
}

fn escape_ptr(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn walks_nested_objects_arrays_and_local_refs_safely() {
        let schema = json!({
            "type": "object",
            "$defs": {
                "DateRange": {
                    "type": "object",
                    "properties": {
                        "start_date": { "type": "string" }
                    }
                },
                "Cyclic": {
                    "type": "object",
                    "properties": {
                        "next": { "$ref": "#/$defs/Cyclic" }
                    }
                }
            },
            "properties": {
                "range": { "$ref": "#/$defs/DateRange", "description": "Filter window." },
                "items": {
                    "type": "array",
                    "description": "Batch entries.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "mode": { "type": "string" }
                        }
                    }
                },
                "node": { "$ref": "#/$defs/Cyclic", "description": "Recursive node." }
            }
        })
        .as_object()
        .unwrap()
        .clone();

        let params = collect_schema_params(&schema);
        let paths: Vec<&str> = params.iter().map(|p| p.path.as_str()).collect();
        assert!(paths.contains(&"range.start_date"));
        assert!(paths.contains(&"items[].mode"));
    }

    #[test]
    fn detects_empty_output_schema() {
        let bare = json!({"type": "object"}).as_object().unwrap().clone();
        let rich = json!({
            "type": "object",
            "properties": { "ok": { "type": "boolean" } }
        })
        .as_object()
        .unwrap()
        .clone();
        assert!(is_empty_output_schema(&bare));
        assert!(!is_empty_output_schema(&rich));
    }
}
