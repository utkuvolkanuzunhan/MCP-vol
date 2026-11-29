# Contributing to `mcp-vol`

Contributions, bug reports, false-positive reports on real MCP servers, and new deterministic rules are very welcome.

## Design Principles

1. **Zero LLM / zero network in core:** `crates/mcp-vol` must stay fast, deterministic, and dependency-light (`serde`, `serde_json`, `thiserror` by default). Any optional embedding or LLM adapter belongs behind an opt-in Cargo feature.
2. **Deterministic outputs:** All slices (`findings`, `collisions`, `tool_scores`, `RankedTool`, `confusion_matrix`) must have stable tie-broken ordering so CI diffs and JSON snapshots never flake.
3. **Actionable for AI agents:** Every finding must include a stable `VOL###` code, a `json_pointer`, structured `evidence`, and a concrete `fix_hint` that an agent or maintainer can act on immediately.
4. **Low false-positive bias:** Before adding or tightening a rule, test it against `benchmarks/catalogs/*.json` to ensure it surfaces genuine tool-selection defects without noisy alerts on well-written servers.

## Adding a Rule

1. Register the rule metadata in `all_rules()` inside `crates/mcp-vol/src/rules.rs` using the next sequential `VOL###` code.
2. Implement the deterministic check in `crates/mcp-vol/src/rules.rs`.
3. Add both positive (triggers) and negative (does not false-positive) tests in `crates/mcp-vol/tests/integration_rules.rs`.
4. Update the rule table in `README.md`.

## Local Verification Checklist

Before opening a pull request, run:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo doc --workspace --no-deps --all-features
cargo build --bin mcp-vol
./target/debug/mcp-vol check --stdio "./target/debug/mcp-vol mcp" --fail-on info --format text
```
