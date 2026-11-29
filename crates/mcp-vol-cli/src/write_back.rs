//! `mcp-vol fix --write`: writes repaired tools back into the user's original JSON document.
//!
//! Re-serializing the parsed [`Catalog`] would drop everything `ToolSpec` does not model
//! (JSON-RPC envelopes, `nextCursor`, `_meta`, vendor `x-*` keys, unknown annotation fields)
//! and turn a bare array into `{"tools": [...]}`. Instead, only the top-level tool fields that
//! a patch actually changed are written into the original document; everything else is kept.

use mcp_vol::Catalog;
use serde_json::{Map, Value};

/// Applies the per-tool differences between `before` and `after` to `original_json` and
/// returns the updated document, pretty-printed. Tools are matched by position, which the
/// fixer preserves (it renames tools in place and never adds, removes, or reorders them).
pub fn merge_fixed_tools(
    original_json: &str,
    before: &Catalog,
    after: &Catalog,
) -> Result<String, String> {
    let mut doc: Value =
        serde_json::from_str(original_json).map_err(|e| format!("re-reading catalog: {e}"))?;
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
        let Some(slot) = slot.as_object_mut() else {
            continue;
        };
        let old = to_object(old)?;
        let new = to_object(new)?;
        merge_changed_keys(slot, &old, &new, true);
    }

    serde_json::to_string_pretty(&doc)
        .map(|s| s + "\n")
        .map_err(|e| e.to_string())
}

/// Same lookup order as `Catalog::from_mcp_json`: bare array, `tools`, then `result.tools`.
fn tools_array_mut(doc: &mut Value) -> Option<&mut Vec<Value>> {
    if doc.is_array() {
        return doc.as_array_mut();
    }
    if doc.get("tools").is_some() {
        return doc.get_mut("tools")?.as_array_mut();
    }
    doc.get_mut("result")?.get_mut("tools")?.as_array_mut()
}

fn to_object(tool: &mcp_vol::ToolSpec) -> Result<Map<String, Value>, String> {
    match serde_json::to_value(tool).map_err(|e| e.to_string())? {
        Value::Object(map) => Ok(map),
        _ => Err("tool did not serialize to a JSON object".into()),
    }
}

/// Writes keys whose value differs between `old` and `new` into `slot`. At the tool level,
/// `annotations` is merged one level deeper so unknown annotation fields survive.
fn merge_changed_keys(
    slot: &mut Map<String, Value>,
    old: &Map<String, Value>,
    new: &Map<String, Value>,
    tool_level: bool,
) {
    let keys: Vec<String> = old.keys().chain(new.keys()).cloned().collect();
    for key in keys {
        let (before, after) = (old.get(&key), new.get(&key));
        if before == after {
            continue;
        }
        // The parser accepts `input_schema` as an alias; keep the user's spelling.
        let target = if tool_level
            && key == "inputSchema"
            && !slot.contains_key("inputSchema")
            && slot.contains_key("input_schema")
        {
            "input_schema".to_string()
        } else {
            key.clone()
        };
        match after {
            Some(Value::Object(after_obj)) if tool_level && key == "annotations" => {
                let empty = Map::new();
                let before_obj = before.and_then(Value::as_object).unwrap_or(&empty);
                let entry = slot
                    .entry(target)
                    .or_insert_with(|| Value::Object(Map::new()));
                if let Some(existing) = entry.as_object_mut() {
                    merge_changed_keys(existing, before_obj, after_obj, false);
                } else {
                    *entry = Value::Object(after_obj.clone());
                }
            }
            Some(value) => {
                slot.insert(target, value.clone());
            }
            None => {
                slot.remove(&target);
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
}
