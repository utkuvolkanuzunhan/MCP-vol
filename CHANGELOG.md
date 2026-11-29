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

- **`ToolSpec::unresolved` / `ToolSpec::with_unresolved` / `ToolSpec::is_unresolved`:** tool-relative JSON pointers (`/description`, `/annotations`, `/inputSchema/properties/<p>/description`, `.../enum`) that a static scan found declared but could not evaluate. Rules skip findings about those locations instead of reporting the value as missing. The field is empty for live and JSON catalogs, omitted from serialized output when empty, and excluded from `fingerprint()` and token estimates.
- **Real-world scanner fixtures (`crates/mcp-vol/tests/fixtures/source_scan/`, `integration_source_scan.rs`):** excerpts of the `git`, `time` and `memory` reference servers, Exa, Desktop Commander, Tavily and Firecrawl, each pinning one false positive below and the true positives that must stay.

### Fixed
- **TypeScript scanner rewritten as a small static evaluator** (`source_scan/js.rs`). It masks comments and regex literals, then follows `const` bindings and one-expression helpers in the same file and across scanned files (`z.enum(SEARCH_TYPES)` imported from `./searchType.js`, `lenientOptionalNumber().describe(...)`), evaluates templates, `+` joins, ternaries and `[...].join()`, and reads tool config by key. False positives fixed:
  - `VOL009`: the `annotations` object's `readOnlyHint`/... were read as parameters when `inputSchema` was an identifier (Exa `agent_run`).
  - `VOL001`: a description built by a function call (`buildAgentRunDescription(...)`) was reported as missing.
  - `VOL009`: `.describe()` on a helper call or a shared zod constant was not seen (Exa `highlightsMaxCharacters`, memory `observationLimit`).
  - `VOL010`: `z.enum(CONSTANT)` was not recognized as an enum.
  - `VOL007`: positional annotations in `server.tool(name, description, shape, annotations, cb)` were missed.
  - Coverage: `addTool({...})` (FastMCP TS), raw `ListTools` handlers returning `{ name, description, inputSchema }` objects, JSON Schema literals and `zodToJsonSchema(X)` are now found (Firecrawl, Tavily, Desktop Commander previously yielded 0 tools).
- **Python scanner rewritten** (`source_scan/py.rs`): comments are masked before parsing (`time` `convert_time` comments were read as parameters, `VOL009`); parenthesized and implicitly concatenated descriptions, f-strings and string constants are evaluated (`git` `log`/`merge`/`remote`, `VOL001`); multi-line `Annotated[..., Field(description=(...))]` is read (`VOL009`); `name=GitTools.STATUS.value` resolves through `str` enums; `annotations=READ_ONLY` and helpers such as `writes(destructive=True, idempotent=True)` resolve to their hints (`VOL007`); `Literal[...]` and `Enum` parameter types become `enum` (`VOL010`); `Field(...)` without a default stays required.
- **`VOL006`:** a negation now covers a coordinated verb list within its clause, so "does not close, link, comment on, or otherwise modify any issue" no longer reads as a write (github-mcp-server `find_duplicate`). The scope ends at the sentence end or at a contrast word (`but`, `however`, ...).
- **`VOL022`:** `TODO`/`FIXME` quoted or used as a search term ("find TODO comments", `pattern="TODO"`) is no longer reported as a placeholder.

### Changed
- `SourceLanguage` is now `#[non_exhaustive]` so future scanner languages are not breaking changes.
- `--stdio` and `--http` share one pagination loop (`pagination.rs`). A repeated cursor, a non-string `nextCursor`, or more than 100 pages now fails with an actionable error instead of silently auditing a truncated catalog.

### Known limitations
- TypeScript/Python values built at runtime (a call into an unscanned package, a loop) stay unknown: they are listed in `unresolved` and not reported. Use `mcp-vol check --stdio` for a full audit of such servers.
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
