//! Deterministic, dependency-free fuzzing of every parser and pipeline stage.
//!
//! `cargo fuzz` needs nightly and extra crates, so this suite instead mutates the real-world
//! fixtures (truncation at every char boundary, random deletions, insertions of syntax-heavy
//! and multi-byte characters, span duplication) and generates random JSON tool catalogs with
//! a fixed-seed xorshift PRNG. The only property checked is the one that matters for a linter
//! run in CI and as an MCP server: no input may panic, hang, or blow the stack.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;

use mcp_vol::prelude::*;
use serde_json::{json, Map, Value};

/// Iteration multiplier: `MCP_VOL_FUZZ_SCALE=50 cargo test --release --test robustness_fuzz`
/// runs a much longer campaign locally; CI uses the fast default.
fn scale() -> usize {
    std::env::var("MCP_VOL_FUZZ_SCALE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1)
}

/// Seed override so a long local campaign explores new inputs: `MCP_VOL_FUZZ_SEED=7`.
fn seed(default: u64) -> u64 {
    std::env::var("MCP_VOL_FUZZ_SEED")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map_or(default, |s| default ^ s.wrapping_mul(0x9e37_79b9_7f4a_7c15))
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

const SPICE: &[&str] = &[
    "\"",
    "'",
    "`",
    "(",
    ")",
    "{",
    "}",
    "[",
    "]",
    "<",
    ">",
    "\\",
    "\n",
    "\r\n",
    "\t",
    "#",
    "/",
    "*",
    "=",
    ":",
    ",",
    ";",
    "@",
    "$",
    "é",
    "ğ",
    "🙂",
    "\u{200b}",
    "\"\"\"",
    "'''",
    "//",
    "/*",
    "*/",
    "r#\"",
    "${",
    "z.",
    "mcp.",
    "#[tool(",
    "@mcp.tool(",
    ".tool(",
    "Field(",
    "f\"",
];

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/source_scan")
}

fn corpus() -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut stack = vec![fixture_dir()];
    while let Some(dir) = stack.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&dir)
            .expect("fixture dir")
            .map(|e| e.expect("dir entry").path())
            .collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                stack.push(p);
            } else {
                let content = std::fs::read_to_string(&p).expect("utf-8 fixture");
                out.push((p.display().to_string(), content));
            }
        }
    }
    out
}

const LANGS: [SourceLanguage; 4] = [
    SourceLanguage::Rust,
    SourceLanguage::TypeScript,
    SourceLanguage::Python,
    SourceLanguage::Go,
];

fn char_boundaries(s: &str) -> Vec<usize> {
    s.char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(s.len()))
        .collect()
}

fn mutate(rng: &mut Rng, src: &str) -> String {
    let b = char_boundaries(src);
    let mut s = src.to_string();
    match rng.below(4) {
        0 => {
            let at = b[rng.below(b.len())];
            s.insert_str(at, SPICE[rng.below(SPICE.len())]);
        }
        1 => {
            let i = rng.below(b.len() - 1);
            let j = (i + 1 + rng.below(8)).min(b.len() - 1);
            s.replace_range(b[i]..b[j], "");
        }
        2 => {
            let i = rng.below(b.len() - 1);
            let j = (i + 1 + rng.below(64)).min(b.len() - 1);
            let span = src[b[i]..b[j]].to_string();
            s.insert_str(b[j], &span);
        }
        _ => {
            let at = b[rng.below(b.len())];
            s.truncate(at);
        }
    }
    s
}

fn scan_all_langs(path: &str, src: &str) {
    for lang in LANGS {
        let tools = scan_source_str(path, src, lang);
        // The extracted catalog must survive the full pipeline too.
        if !tools.is_empty() {
            run_pipeline(&Catalog::new(tools));
        }
    }
}

fn run_pipeline(catalog: &Catalog) {
    let auditor = Auditor::default();
    let report = auditor.audit(catalog);
    let _ = serde_json::to_string(&report);
    let _ = suggest_patches(catalog, &report);
    let (fixed, _) = apply_patches(catalog, &AuditConfig::default(), PatchConfidence::Medium);
    let _ = auditor.audit(&fixed);
    let _ = explain_query(catalog, "delete the search index", Bm25Ranker::default(), 3);
    let suite = EvalSuite::generate_adversarial(catalog);
    let _ = suite.run(catalog, &Bm25Ranker::default(), 3);
    let _ = compose_catalogs(
        &[("a".to_string(), catalog.clone()), ("b".to_string(), fixed)],
        &AuditConfig::default(),
    );
}

fn check<F: FnOnce()>(what: &str, input: &str, f: F) {
    if catch_unwind(AssertUnwindSafe(f)).is_err() {
        panic!("{what} panicked on input ({} bytes):\n{input}", input.len());
    }
}

#[test]
fn source_scanners_never_panic_on_any_truncation() {
    for (path, src) in corpus() {
        // Every boundary in a long campaign; ~800 evenly spaced cuts per file by default.
        let cuts = char_boundaries(&src);
        let step = (cuts.len() / (800 * scale())).max(1);
        for &at in cuts.iter().step_by(step) {
            let cut = &src[..at];
            check("truncated scan", cut, || {
                for lang in LANGS {
                    let _ = scan_source_str(&path, cut, lang);
                }
            });
        }
    }
}

#[test]
fn source_scanners_never_panic_on_random_mutations() {
    let mut rng = Rng(seed(0x9e37_79b9_7f4a_7c15));
    for (path, src) in corpus() {
        let mut cur = src.clone();
        for round in 0..100 * scale() {
            // Stack mutations for a while, then restart from the pristine fixture.
            if round % 25 == 0 {
                cur = src.clone();
            }
            cur = mutate(&mut rng, &cur);
            if cur.is_empty() {
                cur = src.clone();
            }
            let input = cur.clone();
            check("mutated scan", &input, || scan_all_langs(&path, &input));
        }
    }
}

fn random_string(rng: &mut Rng) -> String {
    const WORDS: &[&str] = &[
        "",
        " ",
        "search",
        "delete",
        "the",
        "index",
        "Deletes",
        "permanently",
        "file",
        "query",
        "é",
        "🙂",
        "\u{0}",
        "a/b",
        "~0",
        "~1",
        "~",
        "/",
        "TODO",
        "{}",
        "readOnlyHint",
        "properties",
        "$ref",
        "#/definitions/x",
        "-1",
        "1e400",
    ];
    let n = rng.below(6);
    let mut out = String::new();
    for i in 0..n {
        if i > 0 && rng.chance(70) {
            out.push(' ');
        }
        out.push_str(WORDS[rng.below(WORDS.len())]);
    }
    if rng.chance(3) {
        out.push_str(&"long ".repeat(rng.below(400)));
    }
    out
}

fn random_value(rng: &mut Rng, depth: usize) -> Value {
    let max = if depth > 6 { 4 } else { 8 };
    match rng.below(max) {
        0 => Value::Null,
        1 => Value::Bool(rng.chance(50)),
        2 => json!(rng.next() as i64 % 1000 - 500),
        3 => Value::String(random_string(rng)),
        4 | 5 => {
            let n = rng.below(4);
            Value::Array((0..n).map(|_| random_value(rng, depth + 1)).collect())
        }
        _ => Value::Object(random_schema(rng, depth + 1)),
    }
}

fn random_schema(rng: &mut Rng, depth: usize) -> Map<String, Value> {
    const KEYS: &[&str] = &[
        "type",
        "description",
        "properties",
        "required",
        "items",
        "enum",
        "default",
        "anyOf",
        "oneOf",
        "allOf",
        "$ref",
        "$defs",
        "definitions",
        "minimum",
        "maximum",
        "format",
        "additionalProperties",
        "title",
        "const",
        "examples",
        "pattern",
        "nullable",
    ];
    const TYPES: &[&str] = &[
        "object", "string", "integer", "number", "boolean", "array", "null", "weird",
    ];
    let mut m = Map::new();
    for _ in 0..rng.below(5) {
        let key = KEYS[rng.below(KEYS.len())];
        let v = match key {
            "type" if rng.chance(70) => json!(TYPES[rng.below(TYPES.len())]),
            "properties" | "$defs" | "definitions" if rng.chance(80) && depth < 8 => {
                let mut props = Map::new();
                for _ in 0..rng.below(4) {
                    props.insert(
                        random_string(rng),
                        Value::Object(random_schema(rng, depth + 1)),
                    );
                }
                Value::Object(props)
            }
            "required" if rng.chance(70) => Value::Array(
                (0..rng.below(3))
                    .map(|_| json!(random_string(rng)))
                    .collect(),
            ),
            "$ref" if rng.chance(70) => {
                json!(["#", "#/$defs/a", "#/properties", "#/"][rng.below(4)])
            }
            _ => random_value(rng, depth + 1),
        };
        m.insert(key.to_string(), v);
    }
    m
}

fn random_tool(rng: &mut Rng) -> Value {
    let mut t = Map::new();
    if rng.chance(95) {
        t.insert("name".into(), json!(random_string(rng)));
    }
    if rng.chance(85) {
        t.insert("description".into(), json!(random_string(rng)));
    }
    if rng.chance(30) {
        t.insert("title".into(), json!(random_string(rng)));
    }
    if rng.chance(90) {
        let mut s = random_schema(rng, 0);
        if rng.chance(80) {
            s.insert("type".into(), json!("object"));
        }
        t.insert("inputSchema".into(), Value::Object(s));
    }
    if rng.chance(20) {
        t.insert("outputSchema".into(), Value::Object(random_schema(rng, 0)));
    }
    if rng.chance(50) {
        let mut a = Map::new();
        for k in [
            "readOnlyHint",
            "destructiveHint",
            "idempotentHint",
            "openWorldHint",
            "title",
        ] {
            if rng.chance(50) {
                a.insert(
                    k.into(),
                    if rng.chance(80) {
                        json!(rng.chance(50))
                    } else {
                        random_value(rng, 5)
                    },
                );
            }
        }
        t.insert("annotations".into(), Value::Object(a));
    }
    Value::Object(t)
}

#[test]
fn json_pipeline_never_panics_on_random_catalogs() {
    let mut rng = Rng(seed(0xdead_beef_cafe_f00d));
    for _ in 0..1500 * scale() {
        let tools: Vec<Value> = (0..1 + rng.below(5))
            .map(|_| random_tool(&mut rng))
            .collect();
        let raw = json!({ "tools": tools }).to_string();
        check("catalog pipeline", &raw, || {
            if let Ok(catalog) = Catalog::from_mcp_json(&raw) {
                run_pipeline(&catalog);
            }
        });
    }
}

#[test]
fn json_entry_points_never_panic_on_mutated_text() {
    let samples = [
        include_str!("../../../examples/sample_tools.json"),
        include_str!("../../../examples/sample_evals.json"),
        r#"{"mcpServers":{"fs":{"command":"npx","args":["-y","x"],"env":{"A":"1"}},"web":{"url":"http://127.0.0.1:1/mcp"}}}"#,
    ];
    let mut rng = Rng(seed(0x0123_4567_89ab_cdef));
    for src in samples {
        for _ in 0..400 * scale() {
            let input = mutate(&mut rng, src);
            check("json entry points", &input, || {
                let _ = audit_json(&input);
                let _ = EvalSuite::from_json(&input);
                let _ = parse_mcp_client_config(&input);
                if let Ok(c) = Catalog::from_mcp_json(&input) {
                    run_pipeline(&c);
                }
            });
        }
    }
}

#[test]
fn deeply_nested_schemas_do_not_overflow_the_stack() {
    // `serde_json` refuses input nested deeper than 128 levels, so build the deepest catalog
    // it accepts and push it through every stage; one level more must fail cleanly.
    let nest = |levels: usize| {
        let mut schema = r#"{"type":"string"}"#.to_string();
        for i in 0..levels {
            schema = if i % 2 == 0 {
                format!(r#"{{"type":"object","properties":{{"p":{schema}}}}}"#)
            } else {
                format!(r#"{{"type":"array","items":{schema}}}"#)
            };
        }
        format!(
            r#"{{"tools":[{{"name":"deep","description":"Reads a deeply nested structure and returns it unchanged.","inputSchema":{schema}}}]}}"#
        )
    };
    // Object levels cost 2 JSON levels (schema + `properties`), array levels 1.
    let deepest = nest(80);
    let catalog =
        Catalog::from_mcp_json(&deepest).expect("80 schema levels (~124 JSON levels) parse");
    run_pipeline(&catalog);
    let report = Auditor::default().audit(&catalog);
    assert!(report.findings.iter().any(|f| f.code == "VOL023"));
    assert!(Catalog::from_mcp_json(&nest(200)).is_err());
}
