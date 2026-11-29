# AGENTS.md — AI Coding Agent Instructions for `mcp-vol`

> Copy the section below into your own MCP server repository's `AGENTS.md` or `CLAUDE.md`
> to give your AI coding agent a deterministic, zero-LLM self-healing loop for MCP tools.

## MCP Tool Definition Self-Audit Loop

Whenever you add, rename, or edit any MCP tool (`#[tool]`, `rmcp::model::Tool`, `server.registerTool`, `@mcp.tool()`, Go `mcp.NewTool` / `mcp.AddTool`, or JSON tool schemas):

1. Run a zero-build static source scan or live `mcp-vol check` with token-compact output:
   ```bash
   mcp-vol scan ./src --format json --compact --max-findings 20 --fail-on error
   # Or against a live stdio / local Streamable HTTP MCP server:
   mcp-vol check --stdio "<command-to-start-mcp-server>" --format json --compact --max-findings 20 --fail-on error
   mcp-vol check --http http://127.0.0.1:8080/mcp --format json --compact --max-findings 20 --fail-on error
   ```
   Or if `mcp-vol mcp` is registered as an MCP tool server in your agent harness, call `audit_mcp_tools` (or `compose_mcp_catalogs` for multi-server stacks).
2. Auto-apply or inspect deterministic RFC 6902 patches for mechanical defects (`VOL006`/`VOL007`/`VOL016`/`VOL017`/`VOL018`/`VOL020`/`VOL021`):
   ```bash
   mcp-vol fix tools.json --min-confidence high --write --compact
   # Or inspect patches read-only over stdio / MCP (`suggest_tool_patches`):
   mcp-vol patch --stdio "<command-to-start-mcp-server>" --compact
   ```
3. For prose and parameter schema fixes, inspect `findings[]` or generate a worst-tool-first checklist (`mcp-vol plan --stdio "<command>" --format markdown`):
   - `code`: stable rule identifier (`VOL001`–`VOL024`).
   - `json_pointer`: exact field to edit, with the tool addressed by name (e.g., `/tools/delete_index/annotations/readOnlyHint`).
   - `source_location`: exact `file:line:column` when scanning source code.
   - `fix_hint`: exact remediation action to apply.
4. Re-run `mcp-vol scan` / `mcp-vol check` until `summary.passed == true` and `summary.overall_score >= 4.0`.
5. Bootstrap adversarial routing tests, compare rankers (Top-1, Recall@k, MRR, NDCG@k), and diagnose misroutes:
   ```bash
   mcp-vol gen-eval --stdio "<command>" --adversarial > tests/tool_evals.json
   mcp-vol compare-rankers --stdio "<command>" --suite tests/tool_evals.json --top-k 3 --format markdown
   mcp-vol explain --stdio "<command>" --query "<failing query>" --format text
   ```
6. When mounting multiple MCP servers together, verify cross-server duplicate names and token share:
   ```bash
   mcp-vol compose --mcp-config .mcp.json --fail-on-duplicates --format markdown
   ```
7. Before opening a PR, compare against the baseline snapshot to check LLM prompt-cache stability:
   ```bash
   mcp-vol diff baseline_audit.json current_audit.json --fail-on-regression --format json
   ```
8. Need exact JSON contracts? Run `mcp-vol schema audit|eval|diff|plan|patch|apply|compose|scan|compare|config` (or read `llms-full.txt`).

## Developing Inside This Repository

- Keep `crates/mcp-vol` free of network, LLM, or async runtime dependencies by default (`serde`, `serde_json`, `thiserror` only) and keep `#![deny(missing_docs)]` clean.
- Keep the default `crates/mcp-vol-cli` build free of heavy network/TLS/async crates (`clap` + `mcp-vol` + `serde`/`serde_json` only; `--http` uses pure `std::net::TcpStream`). TLS lives only behind the opt-in `https` feature (`rustls` + `webpki-roots`, no async runtime); never add it to `default`.
- Preserve deterministic sorting on `findings`, `collisions`, `tool_scores`, and `RankedTool` outputs, and keep `ToolSpec::fingerprint()` / `estimated_total_tokens()` strictly wire-MCP-only.
- Every new rule MUST have: a stable `VOL###` code, a `Dimension`, a concrete `fix_hint`, and positive + negative integration tests in `crates/mcp-vol/tests/integration_rules.rs`.
- Always run before committing:
  ```bash
  cargo fmt --all -- --check
  cargo check -p mcp-vol --no-default-features
  cargo clippy --workspace --all-targets --all-features -- -D warnings
  cargo test --workspace --all-features
  RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features
  cargo build --bin mcp-vol
  ./target/debug/mcp-vol check --stdio "./target/debug/mcp-vol mcp" --fail-on info --format text
  ```
