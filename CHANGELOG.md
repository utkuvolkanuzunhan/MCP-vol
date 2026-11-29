# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- **Go support in the static source scanner (`SourceLanguage::Go`, `mcp-vol scan`):** `.go` files are now scanned without building the server.
  - `mark3labs/mcp-go`: `mcp.NewTool(...)` with `WithDescription`, `WithToolTitle`, property options (`WithString`/`WithNumber`/`WithInteger`/`WithBoolean`/`WithArray`/`WithObject`/`WithAny` + `Required`, `Description`, `Enum`, `Default*`, `Min`/`Max`, `MinLength`/`MaxLength`, `MinItems`/`MaxItems`, `Pattern`, `With*Items`), annotation options, `WithInputSchema[T]()` struct schemas, `WithRawInputSchema(...)`, and `NewToolWithRawSchema(...)`. The `NewTool` wire defaults (`readOnlyHint: false`, `destructiveHint: true`, `idempotentHint: false`, `openWorldHint: true`) are applied unless overridden or cleared with `WithoutDefaultAnnotations()`, so scans match what clients see over `tools/list`.
  - Official `modelcontextprotocol/go-sdk`: `&mcp.Tool{Name, Title, Description, Annotations, InputSchema}` literals, typed handler inputs resolved from `mcp.AddTool(server, tool, handler)` (`json` + `jsonschema` struct tags, `omitempty`/`omitzero` optionality), and inline or local-variable `&jsonschema.Schema{...}` literals.
  - Static string resolution for constants (including `+` concatenation and named string types such as `string(ToolName)`) and translation helpers like `t("KEY", "default text")`; comments are masked before parsing so commented-out tools are ignored.
  - `vendor/` directories and `_test.go` files are skipped.
- **pre-commit integration (`.pre-commit-hooks.yaml`):** `mcp-vol-scan` (static scan, runs when Rust/TS/JS/Python/Go files change) and opt-in `mcp-vol-check` (committed `tools/list` JSON catalog). Both call the `mcp-vol` binary from `PATH`.
- **`tools/list` pagination over `--http`:** the zero-dependency Streamable HTTP client now follows `nextCursor` across pages on the same `Mcp-Session-Id`, matching `--stdio`.

- **Authenticated and HTTPS `--http` sources (CLI):** global `--header "Name: value"` (repeatable) and `--bearer-token-env VAR` (sends `Authorization: Bearer` from an environment variable, keeping tokens out of shell history). `https://` URLs work with the opt-in `https` Cargo feature (`cargo install mcp-vol-cli --features https`), which uses pure-Rust `rustls` + Mozilla roots and no async runtime; `--ca-cert` adds a private CA. The default build is unchanged and dependency-free. Header values are validated against CR/LF injection, client-managed headers (`Host`, `Content-Length`, `Mcp-Session-Id`, ...) cannot be overridden, URL-embedded credentials are rejected, and a warning is printed when `Authorization` would go over plain `http://` to a non-loopback host. Full OAuth flows are out of scope; pass an already-issued access token.
- **`fastembed` embedding-ranker example (`examples/fastembed-ranker`):** standalone crate implementing `Ranker` with local `fastembed` embeddings and a BM25 + embedding Reciprocal Rank Fusion, benchmarked with `compare_rankers`. It is not a workspace member, so neither the libraries nor CI pull in ONNX Runtime.

### Changed
- **`mcp-vol scan` fails on an empty result:** when no MCP tools are discovered it now exits 2 with `NO_TOOLS_FOUND` instead of passing with 5.00/5.00, so a wrong path or an unsupported registration pattern cannot turn CI green silently. Pass `--allow-empty` to keep the old behavior.
- `SourceLanguage` is now `#[non_exhaustive]` so future scanner languages are not breaking changes.
- `--stdio` and `--http` share one pagination loop (`pagination.rs`). A repeated cursor, a non-string `nextCursor`, or more than 100 pages now fails with an actionable error instead of silently auditing a truncated catalog.

### Fixed
- **Exponential `$ref` expansion (hang / DoS):** a ~3 KB `inputSchema` whose local definitions each reference the next one twice (`allOf: [{"$ref": B}, {"$ref": B}]`) made `check`, `scan`, and the `mcp-vol mcp` tools run for minutes. Both schema walkers now stop after 10,000 visited nodes, and such schemas are reported as `VOL023` with `evidence.ref_expansion_budget_exhausted = true`.
- **Eval metrics with third-party rankers:** `EvalSuite::run` now scores only the first `k` distinct candidates, so a `Ranker` that ignores `top_k` or repeats a tool can no longer inflate Recall@k, MRR, or NDCG@k. A perfect ranking also scores NDCG = 1.0 when `acceptable_tools` repeats the primary tool.
- **`--stdio` with chatty servers:** mcp-vol stopped reading the child's stderr after 4 KiB and closed the pipe, so a server that kept logging died of `EPIPE` / `SIGPIPE` and could not be audited. stderr is now drained until the child exits (the first 4 KiB are still kept for error messages), and a grandchild holding the pipe open (e.g. `npx` -> `node`) can no longer stall shutdown.
- **`fix --write` data loss:** the file was rewritten from the parsed catalog, dropping JSON-RPC envelopes, `nextCursor`, `_meta`, vendor `x-*` keys, and unknown annotation fields, and turning a bare array into `{"tools": [...]}`. Only the tool fields a patch changed are now written back into the original document.
- **`mcp-vol mcp` protocol conformance:** `initialize` negotiates the protocol version (echoes a supported one, otherwise answers with `2025-11-25`) instead of echoing any string; JSON-RPC batches get a `-32600` error instead of no response; unknown tool names are a `-32602` protocol error.
- **MSRV claim:** the README badge and `rust-version` said Rust 1.82 for everything, but the CLI does not build below 1.85 (clap 4.6 uses edition 2024) and the `rmcp` feature needs 1.88. `mcp-vol-cli` now declares `rust-version = "1.85"` and the docs state all three minimums (each verified with that toolchain).
- `SECURITY.md` now covers `https`, auth headers, the response cap, and the fact that `compose --mcp-config` launches every command in the given config.
- `--http` refuses responses larger than 64 MiB instead of buffering without limit.
- `VOL006` fix hints name the wire fields (`annotations.readOnlyHint`, `destructiveHint`) instead of Rust-only `Some(...)` syntax, so they read correctly for TypeScript, Python, and Go servers.

### Known limitations
- Patch operation paths and finding `json_pointer`s address tools by **name** (`/tools/<name>/...`), not by array index, so they are RFC 6902-shaped operations rather than pointers a generic JSON Patch library can apply to `{"tools": [...]}` directly; map the name to its index first, or let `mcp-vol fix` apply them.
- Go descriptions or schemas built at runtime (e.g. `fmt.Sprintf`, `strings.Builder`, schemas generated by helper functions) cannot be resolved statically; such descriptions are reported as missing. Use `mcp-vol check --stdio` for those servers.

## [0.1.0] - 2026-11-27

### Added
- **Core library (`mcp-vol`, `#![deny(missing_docs)]`):** Zero-LLM, deterministic MCP tool-selection auditor depending strictly on `serde`, `serde_json`, and `thiserror`.
- **24 research-backed deterministic rules (`VOL001`–`VOL024`):**
  - Core quality & semantics (`VOL001`–`VOL018`): aligned with arXiv 2602.14878, arXiv 2602.18914, MCP SEP-986, and Glama TDQS across 6 weighted dimensions (`purpose_clarity`, `usage_guidelines`, `behavioral_transparency`, `parameter_semantics`, `conciseness`, `contextual_completeness`).
  - Structural schema integrity, security directives & hygiene (`VOL019`–`VOL024`): coercive routing & hidden zero-width/BiDi Unicode or XML/HTML directives (`VOL019`, hard-caps Behavior to 1.0), incompatible root `inputSchema` / root combinators / external or broken `$ref` (`VOL020`), unsatisfiable constraints like dangling `required`, empty `enum: []`, or inverted min/max bounds (`VOL021`), `TODO`/`TBD`/`{{template}}` placeholders & verbatim duplicate descriptions (`VOL022`), excessive parameter count (>12) or nesting depth (>4) (`VOL023`), and missing return contract (`VOL024`).
- **Zero-dependency multi-language static source scanner (`source_scan` / `mcp-vol scan`):** Extracts MCP tools and exact `file:line:column` `SourceLocation`s directly from Rust (`rmcp` `#[tool]`), TypeScript/JS (`@modelcontextprotocol/sdk` + Zod), and Python (`FastMCP` / `Field`) without compiling or spawning servers, automatically emitting SARIF 2.1.0 `physicalLocation` regions for GitHub PR inline annotations.
- **Multi-server composition & federation engine (`compose` / `mcp-vol compose`):** Computes per-server token/USD share, detects cross-server exact duplicates and semantic overlaps, simulates `<server>_` namespace prefixing (`Catalog::with_namespace_prefix`), generates on-demand deferral recommendations, and parses `claude_desktop_config.json` / `.mcp.json` / `.cursor/mcp.json` / VS Code `mcp.json` (`parse_mcp_client_config`).
- **Recursive JSON Schema & structural integrity walker:** Traverses nested objects, array item objects, union types (`["string", "null"]`), and local `#/$defs` / `#/definitions` `$ref` targets with cycle protection; wire-only `ToolSpec::fingerprint()` and `estimated_total_tokens()` stay invariant across source-line shifts.
- **Collision matrix & shadowed-tool detection:** Catalog-scoped TF-IDF cosine, verb-synonym canonicalization, character trigrams, schema parameter overlap, read/write polarity dampening, and TDQS cost-ratio shadowing detection (`VOL015`).
- **Pre-indexed `Bm25Index` (39.6 µs/query at 1,000 tools, 495.6× speedup), explainability & IR eval harness:**
  - `Bm25Index::build` precomputes posting weights for microsecond runtime tool search (`rmcp #1448`) while implementing `Ranker`.
  - `explain_query` (`mcp-vol explain`) provides per-term IDF/TF contributions, matched fields (`name`/`title`/`description`/`parameters`), and unmatched catalog terms.
  - `EvalSuite::generate_baseline`, `EvalSuite::generate_adversarial` (`--adversarial`), graded **NDCG@k**, `per_tool_accuracy`, `compare_rankers` (`mcp-vol compare-rankers`), plus `Bm25Ranker`, `TfIdfRanker`, and Reciprocal Rank Fusion `HybridRanker`.
- **Prioritized Repair Plans (`RepairPlan`), RFC 6902 Patch Suggester (`suggest_patches`) & Idempotent Auto-Fix (`apply_patches`):** Emits and deterministically applies RFC 6902 JSON Patch operations (`high`/`medium` confidence tiers) for `VOL006`, `VOL007`, `VOL016`, `VOL017`, `VOL018`, `VOL020`, and `VOL021` with verified before/after score lift (`ApplyReport`).
- **Agent-First Rust DX:** Single-line `mcp_vol::prelude::*`, one-line facades (`audit_json`, `assert_catalog_clean`, `audit_rmcp`, `assert_rmcp_tools_clean`), 10 Draft 2020-12 JSON Schemas (`json_schema_for`), and `#[diagnostic::on_unimplemented]` compiler guidance on `Ranker`.
- **Native `rmcp` v3.12 integration (`rmcp` feature):** Direct `From<&rmcp::model::Tool>` conversion, `Catalog::from_rmcp`, `audit_rmcp`, and `assert_rmcp_tools_clean`.
- **CLI, zero-dep local Streamable HTTP inspector, 7-tool stdio MCP server & distroless Docker (`mcp-vol-cli`):**
  - 15 subcommands: `check`, `scan`, `compose`, `fix`, `patch`, `plan`, `gen-eval`, `eval`, `explain`, `compare-rankers`, `diff`, `init`, `schema`, `rules`, `mcp` with `.mcp-vol.json` auto-discovery and structured JSON stderr error envelopes.
  - Pure `std::net::TcpStream` Streamable HTTP MCP client (`--http`) supporting `Mcp-Session-Id`, chunked transfer encoding, JSON, and SSE `data:` framing with zero external crates, alongside hardened `--stdio` inspection (`--timeout-secs`).
  - `mcp-vol mcp`: Spec-compliant stdio MCP server exposing 7 self-audited tools (`audit_mcp_tools`, `generate_repair_plan`, `suggest_tool_patches`, `detect_tool_collisions`, `compose_mcp_catalogs`, `benchmark_tool_routing`, `get_vol_rule_catalog`) scoring **5.00/5.00 (Tier A)** under continuous live CI self-audit.
  - Distroless multi-stage `Dockerfile` (MCP Registry OCI label) and `[package.metadata.binstall]` for instant `cargo binstall mcp-vol-cli`.
- **AI Discovery & Ecosystem Integration:** Ships with `llms.txt`, `llms-full.txt`, `context7.json`, official MCP Registry `server.json`, `skills/mcp-vol-audit/SKILL.md`, `AGENTS.md`, prebuilt-binary Composite GitHub Action (`action.yml` supporting `scan`, `file`, `stdio`, `http`), and cross-platform Release workflow (`release.yml`).
- **Reproducible real-world benchmark:** 16 official MCP reference servers (115 tools), 2 multi-server stacks (Coding Agent & DevOps), 4 selection eval suites (44 queries with NDCG@3), and 1,000-tool `Bm25Index` scale benchmark in `benchmarks/REPORT.md`.
