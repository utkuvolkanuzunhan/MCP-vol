//! Transport-agnostic `tools/list` pagination shared by the `--stdio` and `--http` clients.
//!
//! MCP servers may split `tools/list` across pages: each `result` carries an opaque
//! `nextCursor` string, and the client repeats the request with `params.cursor` until the
//! cursor is absent. This module owns that loop so both transports behave identically.

use std::collections::HashSet;

use mcp_vol::ToolSpec;
use serde_json::{json, Value};

/// Upper bound on `tools/list` pages fetched from a single server.
pub const MAX_TOOLS_LIST_PAGES: usize = 100;

/// JSON-RPC id used for the first `tools/list` request (`initialize` uses `1`).
pub const FIRST_TOOLS_LIST_ID: u64 = 2;

/// Builds the JSON-RPC `tools/list` request for `id`, including `params.cursor` when set.
pub fn tools_list_request(id: u64, cursor: Option<&str>) -> Value {
    let params = match cursor {
        Some(c) => json!({ "cursor": c }),
        None => json!({}),
    };
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/list",
        "params": params
    })
}

/// Repeatedly calls `send` with a `tools/list` request and collects every page.
///
/// `send` receives the full JSON-RPC request and returns the full JSON-RPC response.
/// The loop stops when `nextCursor` is absent, `null` or empty. It fails instead of
/// returning a partial catalog when the server repeats a cursor (pagination loop) or
/// exceeds [`MAX_TOOLS_LIST_PAGES`], because an audit of a truncated catalog would be wrong.
pub fn collect_tools_list_pages<F>(mut send: F) -> Result<Vec<ToolSpec>, String>
where
    F: FnMut(&Value) -> Result<Value, String>,
{
    let mut all_tools: Vec<ToolSpec> = Vec::new();
    let mut seen_cursors: HashSet<String> = HashSet::new();
    let mut cursor: Option<String> = None;

    for page_index in 0..MAX_TOOLS_LIST_PAGES {
        let id = FIRST_TOOLS_LIST_ID + page_index as u64;
        let request = tools_list_request(id, cursor.as_deref());
        let resp = send(&request)?;

        if let Some(err) = resp.get("error") {
            return Err(format!(
                "MCP tools/list failed on page {}: {err}",
                page_index + 1
            ));
        }
        let result = resp
            .get("result")
            .ok_or_else(|| "MCP tools/list response missing `result`".to_string())?;
        let tools_val = result
            .get("tools")
            .ok_or_else(|| "MCP tools/list result missing `tools`".to_string())?;
        let page: Vec<ToolSpec> = serde_json::from_value(tools_val.clone()).map_err(|e| {
            format!(
                "failed to parse tools/list payload on page {}: {e}",
                page_index + 1
            )
        })?;
        all_tools.extend(page);

        let next = match result.get("nextCursor") {
            None | Some(Value::Null) => return Ok(all_tools),
            Some(Value::String(s)) if s.is_empty() => return Ok(all_tools),
            Some(Value::String(s)) => s.clone(),
            Some(other) => {
                return Err(format!(
                    "MCP tools/list `nextCursor` must be a string, got {other}"
                ))
            }
        };
        if !seen_cursors.insert(next.clone()) {
            return Err(format!(
                "MCP tools/list pagination loop: server returned cursor {next:?} twice"
            ));
        }
        cursor = Some(next);
    }

    Err(format!(
        "MCP tools/list exceeded {MAX_TOOLS_LIST_PAGES} pages; refusing to audit a truncated catalog"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str) -> Value {
        json!({ "name": name, "description": "d", "inputSchema": { "type": "object" } })
    }

    fn page(id: &Value, tools: Vec<Value>, next: Option<Value>) -> Value {
        let mut result = json!({ "tools": tools });
        if let Some(n) = next {
            result["nextCursor"] = n;
        }
        json!({ "jsonrpc": "2.0", "id": id, "result": result })
    }

    #[test]
    fn single_page_without_cursor_sends_empty_params() {
        let mut requests = Vec::new();
        let tools = collect_tools_list_pages(|req| {
            requests.push(req.clone());
            Ok(page(&req["id"], vec![tool("a")], None))
        })
        .unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["id"], 2);
        assert_eq!(requests[0]["params"], json!({}));
    }

    #[test]
    fn follows_next_cursor_across_pages_in_order() {
        let mut requests = Vec::new();
        let tools = collect_tools_list_pages(|req| {
            requests.push(req.clone());
            Ok(match req["params"].get("cursor").and_then(Value::as_str) {
                None => page(&req["id"], vec![tool("a"), tool("b")], Some(json!("p2"))),
                Some("p2") => page(&req["id"], vec![tool("c")], Some(json!("p3"))),
                Some("p3") => page(&req["id"], vec![tool("d")], Some(Value::Null)),
                Some(other) => panic!("unexpected cursor {other}"),
            })
        })
        .unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["a", "b", "c", "d"]);
        let ids: Vec<u64> = requests.iter().map(|r| r["id"].as_u64().unwrap()).collect();
        assert_eq!(ids, [2, 3, 4]);
        assert_eq!(requests[1]["params"]["cursor"], "p2");
        assert_eq!(requests[2]["params"]["cursor"], "p3");
    }

    #[test]
    fn empty_cursor_ends_pagination() {
        let tools =
            collect_tools_list_pages(|req| Ok(page(&req["id"], vec![tool("a")], Some(json!("")))))
                .unwrap();
        assert_eq!(tools.len(), 1);
    }

    #[test]
    fn repeated_cursor_is_reported_as_loop() {
        let err = collect_tools_list_pages(|req| {
            Ok(page(&req["id"], vec![tool("a")], Some(json!("same"))))
        })
        .unwrap_err();
        assert!(err.contains("pagination loop"), "{err}");
    }

    #[test]
    fn page_cap_is_an_error_not_silent_truncation() {
        let mut n = 0_u32;
        let err = collect_tools_list_pages(|req| {
            n += 1;
            Ok(page(&req["id"], vec![], Some(json!(format!("c{n}")))))
        })
        .unwrap_err();
        assert!(err.contains("exceeded 100 pages"), "{err}");
        assert_eq!(n as usize, MAX_TOOLS_LIST_PAGES);
    }

    #[test]
    fn non_string_cursor_and_error_pages_fail() {
        let err = collect_tools_list_pages(|req| Ok(page(&req["id"], vec![], Some(json!(7)))))
            .unwrap_err();
        assert!(err.contains("must be a string"), "{err}");

        let err = collect_tools_list_pages(|req| {
            Ok(match req["params"].get("cursor") {
                None => page(&req["id"], vec![tool("a")], Some(json!("p2"))),
                Some(_) => json!({ "jsonrpc": "2.0", "id": req["id"], "error": { "code": -32602, "message": "bad cursor" } }),
            })
        })
        .unwrap_err();
        assert!(
            err.contains("page 2") && err.contains("bad cursor"),
            "{err}"
        );
    }
}
