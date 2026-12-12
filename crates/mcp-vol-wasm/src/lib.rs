#![deny(missing_docs)]
//! # `mcp-vol-wasm` — browser build of the `mcp-vol` auditor
//!
//! A tiny C-ABI wrapper around [`mcp_vol`] compiled to `wasm32-unknown-unknown` for the static
//! GitHub Pages playground. It deliberately avoids `wasm-bindgen` so the build needs nothing but
//! `cargo build --target wasm32-unknown-unknown` and the core crate keeps its three dependencies.
//!
//! ## Protocol
//!
//! 1. JS calls [`vol_alloc`] for the UTF-8 input length and copies the bytes into wasm memory.
//! 2. JS calls [`vol_run`] with a mode (see [`run`]) and the pointer/length.
//! 3. The result is a UTF-8 JSON string at the returned pointer, [`vol_out_len`] bytes long.
//! 4. JS releases the input with [`vol_free`]; the output buffer is reused by the next call.
//!
//! The pure-Rust entry point [`run`] is what the exports call, so it is unit tested on the host.

use mcp_vol::{
    apply_patches, check_source_syntax, scan_source_str, suggest_patches, AuditConfig, Auditor,
    Catalog, PatchConfidence, SourceLanguage,
};
use serde_json::{json, Value};
use std::cell::RefCell;

/// Audit a `tools/list` JSON payload (object with `tools` or a bare array).
pub const MODE_TOOLS_JSON: u32 = 0;
/// Statically scan Rust (`rmcp`) source, then audit the extracted tools.
pub const MODE_RUST: u32 = 1;
/// Statically scan TypeScript / JavaScript source, then audit the extracted tools.
pub const MODE_TYPESCRIPT: u32 = 2;
/// Statically scan Python (`FastMCP` / `mcp`) source, then audit the extracted tools.
pub const MODE_PYTHON: u32 = 3;
/// Statically scan Go (`mcp-go` / official `go-sdk`) source, then audit the extracted tools.
pub const MODE_GO: u32 = 4;

/// Runs one playground request and returns a JSON document.
///
/// Success: `{"ok":true,"report":…,"patches":…,"apply":…,"fixed_catalog":…}`.
/// Failure: `{"ok":false,"error":"…"}`. The function never panics on bad input.
#[must_use]
pub fn run(mode: u32, input: &str) -> String {
    match run_inner(mode, input) {
        Ok(value) => value.to_string(),
        Err(error) => json!({ "ok": false, "error": error }).to_string(),
    }
}

fn run_inner(mode: u32, input: &str) -> Result<Value, String> {
    let mut syntax_issues = Vec::new();
    let catalog = match mode {
        MODE_TOOLS_JSON => Catalog::from_mcp_json(input).map_err(|e| e.to_string())?,
        MODE_RUST | MODE_TYPESCRIPT | MODE_PYTHON | MODE_GO => {
            let (file, language) = match mode {
                MODE_RUST => ("playground.rs", SourceLanguage::Rust),
                MODE_TYPESCRIPT => ("playground.ts", SourceLanguage::TypeScript),
                MODE_PYTHON => ("playground.py", SourceLanguage::Python),
                _ => ("playground.go", SourceLanguage::Go),
            };
            syntax_issues = check_source_syntax(file, input, language);
            Catalog::new(scan_source_str(file, input, language))
        }
        other => return Err(format!("unknown mode {other}")),
    };
    if catalog.is_empty() {
        return Err(match syntax_issues.first() {
            Some(issue) => format!(
                "No MCP tools found, and the source has a syntax error at line {}, column {}: {}.",
                issue.line, issue.column, issue.message
            ),
            None => "No MCP tools found in the input.".to_string(),
        });
    }

    let config = AuditConfig::default();
    let mut report = Auditor::new(config.clone()).audit(&catalog);
    // A source that does not parse cannot run, so its score means nothing: the gate fails and
    // the result says the score is not valid instead of showing the same number as before.
    let score_valid = syntax_issues.is_empty();
    if !score_valid {
        report.summary.passed = false;
    }
    let patches = suggest_patches(&catalog, &report);
    let (fixed, apply) = apply_patches(&catalog, &config, PatchConfidence::High);
    let fixed_catalog: Value = fixed
        .to_mcp_json()
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);

    Ok(json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "score_valid": score_valid,
        "syntax_issues": syntax_issues,
        "extracted_catalog": if mode == MODE_TOOLS_JSON { Value::Null } else {
            catalog.to_mcp_json().ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null)
        },
        "report": report,
        "patches": patches,
        "apply": apply,
        "fixed_catalog": fixed_catalog,
    }))
}

thread_local! {
    static OUTPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// Allocates `len` bytes inside wasm memory for the caller to fill with UTF-8 input.
#[no_mangle]
pub extern "C" fn vol_alloc(len: usize) -> *mut u8 {
    let mut buf = Vec::<u8>::with_capacity(len.max(1));
    let ptr = buf.as_mut_ptr();
    std::mem::forget(buf);
    ptr
}

/// Frees a buffer previously returned by [`vol_alloc`] with the same `len`.
///
/// # Safety
///
/// `ptr` must come from [`vol_alloc`] called with exactly `len`, and must not be used afterwards.
#[no_mangle]
pub unsafe extern "C" fn vol_free(ptr: *mut u8, len: usize) {
    if !ptr.is_null() {
        // SAFETY: the caller guarantees `ptr`/`len` came from `vol_alloc`.
        drop(unsafe { Vec::from_raw_parts(ptr, 0, len.max(1)) });
    }
}

/// Runs [`run`] on `len` bytes at `ptr` and returns a pointer to the JSON result.
///
/// # Safety
///
/// `ptr` must point to `len` initialized bytes (normally a [`vol_alloc`] buffer).
#[no_mangle]
pub unsafe extern "C" fn vol_run(mode: u32, ptr: *const u8, len: usize) -> *const u8 {
    let bytes = if len == 0 || ptr.is_null() {
        &[][..]
    } else {
        // SAFETY: the caller guarantees `len` readable bytes at `ptr`.
        unsafe { std::slice::from_raw_parts(ptr, len) }
    };
    let out = match std::str::from_utf8(bytes) {
        Ok(input) => run(mode, input),
        Err(_) => json!({ "ok": false, "error": "input is not valid UTF-8" }).to_string(),
    };
    OUTPUT.with(|cell| {
        let mut buf = cell.borrow_mut();
        *buf = out.into_bytes();
        buf.as_ptr()
    })
}

/// Length in bytes of the JSON produced by the last [`vol_run`] call.
#[no_mangle]
pub extern "C" fn vol_out_len() -> usize {
    OUTPUT.with(|cell| cell.borrow().len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(out: &str) -> Value {
        serde_json::from_str(out).expect("valid JSON output")
    }

    #[test]
    fn audits_tools_json_and_suggests_fixes() {
        let input = r#"[{"name":"delete_all","description":"Deletes records.","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true,"destructiveHint":false}}]"#;
        let out = parse(&run(MODE_TOOLS_JSON, input));
        assert_eq!(out["ok"], true);
        assert!(!out["report"]["findings"].as_array().unwrap().is_empty());
        assert!(out["patches"]["patch_count"].as_u64().unwrap() >= 1);
        assert!(
            out["apply"]["score_after"].as_f64().unwrap()
                > out["apply"]["score_before"].as_f64().unwrap()
        );
        assert!(out["fixed_catalog"]["tools"].is_array());
    }

    #[test]
    fn reports_invalid_json_without_panicking() {
        let out = parse(&run(MODE_TOOLS_JSON, "{not json"));
        assert_eq!(out["ok"], false);
        assert!(!out["error"].as_str().unwrap().is_empty());
    }

    #[test]
    fn rejects_unknown_mode_and_empty_catalog() {
        assert_eq!(parse(&run(99, "[]"))["ok"], false);
        assert_eq!(parse(&run(MODE_PYTHON, "print('hi')"))["ok"], false);
    }

    #[test]
    fn scans_python_source() {
        let src = "from mcp.server.fastmcp import FastMCP\nmcp = FastMCP('x')\n\n@mcp.tool()\ndef get_weather(city: str) -> str:\n    \"\"\"Gets the weather.\"\"\"\n    return city\n";
        let out = parse(&run(MODE_PYTHON, src));
        assert_eq!(out["ok"], true, "{out}");
        assert_eq!(out["report"]["summary"]["tool_count"], 1);
        assert!(out["extracted_catalog"]["tools"].is_array());
    }

    #[test]
    fn broken_source_invalidates_the_score() {
        let good = "from mcp.server.fastmcp import FastMCP\nmcp = FastMCP('x')\n\n@mcp.tool()\ndef get_weather(city: str) -> str:\n    \"\"\"Gets the weather.\"\"\"\n    return city\n";
        let ok = parse(&run(MODE_PYTHON, good));
        assert_eq!(ok["score_valid"], true, "{ok}");
        assert!(ok["syntax_issues"].as_array().unwrap().is_empty());

        // A deleted bracket, quote or colon often still extracts the same tool, so the score
        // alone would not move; the result must say the source is broken (or refuse it).
        let assert_flagged = |mode: u32, src: &str| {
            let out = parse(&run(mode, src));
            if out["ok"] == true {
                assert_eq!(out["score_valid"], false, "{out}");
                assert_eq!(out["report"]["summary"]["passed"], false, "{out}");
                assert_eq!(out["syntax_issues"].as_array().unwrap().len(), 1, "{out}");
            } else {
                assert!(
                    out["error"].as_str().unwrap().contains("syntax error"),
                    "{out}"
                );
            }
        };
        assert_flagged(MODE_PYTHON, &good.replace("city: str)", "city: str"));
        assert_flagged(MODE_PYTHON, &good.replace("-> str:", "-> str"));
        assert_flagged(MODE_PYTHON, &good.replace("FastMCP('x')", "FastMCP('x)"));
        let ts = "server.registerTool(\"ping\", { description: \"Checks that the server is alive.\", inputSchema: {} }, async () => ({ content: [] }));\n";
        assert_eq!(parse(&run(MODE_TYPESCRIPT, ts))["score_valid"], true);
        assert_flagged(MODE_TYPESCRIPT, &ts.replacen("}));", "});", 1));
        assert_flagged(
            MODE_TYPESCRIPT,
            &ts.replacen("inputSchema: {}", "inputSchema: {", 1),
        );
        assert_flagged(MODE_TYPESCRIPT, &ts.replacen("alive.\"", "alive.", 1));
    }

    #[test]
    fn tools_json_mode_has_no_syntax_issues() {
        let input =
            r#"[{"name":"ping","description":"Checks liveness.","inputSchema":{"type":"object"}}]"#;
        let out = parse(&run(MODE_TOOLS_JSON, input));
        assert_eq!(out["score_valid"], true);
    }

    #[test]
    fn exports_round_trip_through_memory() {
        let input = br#"[{"name":"ping","description":"Checks liveness.","inputSchema":{"type":"object"}}]"#;
        let ptr = vol_alloc(input.len());
        // SAFETY: `ptr` has capacity for `input.len()` bytes.
        unsafe { std::ptr::copy_nonoverlapping(input.as_ptr(), ptr, input.len()) };
        // SAFETY: the buffer holds `input.len()` initialized bytes.
        let out_ptr = unsafe { vol_run(MODE_TOOLS_JSON, ptr, input.len()) };
        // SAFETY: `vol_out_len` bytes are valid at `out_ptr` until the next call.
        let out = unsafe { std::slice::from_raw_parts(out_ptr, vol_out_len()) };
        assert_eq!(parse(std::str::from_utf8(out).unwrap())["ok"], true);
        // SAFETY: same pointer and length as the allocation.
        unsafe { vol_free(ptr, input.len()) };
    }
}
