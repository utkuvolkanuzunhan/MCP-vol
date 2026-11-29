# Contributing to `mcp-vol`

Thanks for taking the time to help. Bug reports, false-positive reports from real MCP servers, documentation fixes, and new deterministic rules are all welcome.

By taking part you agree to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## Ways to help

- **Report a false positive or a missed defect.** This is the most valuable feedback the project gets. Pick the false positive template on the [new issue page](https://github.com/utkuvolkanuzunhan/MCP-vol/issues/new/choose) and paste the smallest `tools/list` excerpt (or source snippet) that reproduces it.
- **Pick up a starter issue.** Issues labelled [`good first issue`](https://github.com/utkuvolkanuzunhan/MCP-vol/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22) are scoped to a single file or rule and list the files to touch.
- **Run it on your own server** and tell us how it went, good or bad.
- **Improve the docs.** If something in the README was confusing, it is a bug.

Please open an issue before starting a large change (a new rule, a new scanner language, a new subcommand) so we can agree on the design first.

## Development setup

You need a stable Rust toolchain (MSRV: library 1.82, CLI 1.85, `rmcp` feature 1.88).

```bash
git clone https://github.com/utkuvolkanuzunhan/MCP-vol
cd MCP-vol
cargo test --workspace --all-features
cargo run --bin mcp-vol -- check examples/sample_tools.json --format text
```

Repository layout:

| Path | What lives there |
|---|---|
| `crates/mcp-vol/src/rules.rs` | The `VOL001`–`VOL024` rules and their metadata |
| `crates/mcp-vol/src/source_scan.rs` | Static scanners for Rust, TypeScript, Python, and Go |
| `crates/mcp-vol/tests/` | Integration tests (`integration_rules.rs` holds per-rule tests) |
| `crates/mcp-vol-cli/` | The `mcp-vol` binary and its stdio MCP server |
| `benchmarks/catalogs/` | Real `tools/list` catalogs used to check for false positives |

## Design principles

1. **No LLM and no network in the core.** `crates/mcp-vol` depends only on `serde`, `serde_json`, and `thiserror`. Optional integrations go behind an opt-in Cargo feature or into a separate example crate.
2. **Deterministic output.** Every list (`findings`, `collisions`, `tool_scores`, `RankedTool`, `confusion_matrix`) has a stable, tie-broken order so CI diffs and JSON snapshots never flake.
3. **Actionable findings.** Every finding carries a stable `VOL###` code, a `json_pointer`, structured `evidence`, and a concrete `fix_hint`.
4. **Low false-positive bias.** A noisy rule is worse than a missing one. Before adding or tightening a rule, run it against `benchmarks/catalogs/*.json` and check that it stays quiet on well-written servers.

## Adding a rule

1. Register the rule metadata in `all_rules()` in `crates/mcp-vol/src/rules.rs` with the next free `VOL###` code.
2. Implement the check in `crates/mcp-vol/src/rules.rs`.
3. Add both a positive test (the rule fires) and a negative test (it does not fire on a good tool) in `crates/mcp-vol/tests/integration_rules.rs`.
4. Update the rule table in `README.md` and add a line to `CHANGELOG.md` under `[Unreleased]`.

## Before you open a pull request

CI runs the same checks, so running them locally saves a round trip:

```bash
cargo fmt --all -- --check
cargo check -p mcp-vol --no-default-features
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features
cargo build --bin mcp-vol
./target/debug/mcp-vol check --stdio "./target/debug/mcp-vol mcp" --fail-on info --format text
```

Keep pull requests focused on one change, describe what changed and why, and link the issue it closes. Small PRs get reviewed faster.

## Regenerating the README assets

- Terminal demo: `docs/demo/demo.tape` (needs [VHS](https://github.com/charmbracelet/vhs)); the command is in the file header.
- Social preview image: `docs/assets/social-preview.html`, rendered at 1280×640 to `docs/assets/social-preview.png`.

## License

Unless you state otherwise, any contribution you submit is dual-licensed under MIT OR Apache-2.0, like the rest of the project, without additional terms or conditions.
