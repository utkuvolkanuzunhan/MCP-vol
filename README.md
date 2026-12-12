# mcp-vol

**Clippy / Ruff for MCP tools.** A zero-LLM, deterministic linter and CI gate for Model Context Protocol tool definitions.
It reads tools straight from Rust, TypeScript, Python and Go source, so you can lint a server **without building or running it**, or point it at a live server.
It audits all 16 official MCP reference servers (115 tools) in **about 37 ms** on one developer machine, with **$0 API cost** and the same result on every run.

**[▶ Try it in your browser](https://utkuvolkanuzunhan.github.io/MCP-vol/)**: paste a `tools/list` response or server source and get the score, findings and fix hints instantly. Runs locally in WebAssembly, nothing is uploaded.

[![CI](https://github.com/utkuvolkanuzunhan/MCP-vol/actions/workflows/ci.yml/badge.svg)](https://github.com/utkuvolkanuzunhan/MCP-vol/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/mcp-vol.svg)](https://crates.io/crates/mcp-vol)
[![docs.rs](https://docs.rs/mcp-vol/badge.svg)](https://docs.rs/mcp-vol)
[![Self-Audit](https://img.shields.io/badge/self--audit-5.00%2F5.00%20Tier%20A-brightgreen.svg)](benchmarks/REPORT.md)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![Rust 1.85+](https://img.shields.io/badge/rust-1.85%2B-orange.svg)](#architecture--minimal-dependencies)

<p align="center">
  <img src="docs/demo/demo.gif" alt="mcp-vol scanning a Python FastMCP server: the scan fails with VOL002 and VOL009 errors and file:line locations, then a live stdio check of a clean server passes with 5.00/5.00" width="900">
</p>

- **Catches what makes agents pick the wrong tool:** 24 rules (`VOL001`–`VOL024`) for vague purpose, missing parameter docs, contradictory annotations, broken schemas, hidden Unicode, and token bloat.
- **Works on any MCP server:** JSON catalogs, live `stdio` / Streamable HTTP servers, or a zero-build source scan of Rust (`rmcp`), TypeScript, Python and Go.
- **Fits CI:** SARIF 2.1.0 with `file:line:column`, a drop-in GitHub Action, and RFC 6902 auto-fixes for mechanical defects.
- **Tiny core:** 3 dependencies (`serde`, `serde_json`, `thiserror`). No LLM SDK, no async runtime, no HTTP client.

Try it on any server you already use, no files needed:

```bash
npx mcp-vol check --stdio "npx -y @modelcontextprotocol/server-everything" --format text
```

```bash
npx mcp-vol check tools.json --format text           # Node: no install, no Rust toolchain
uvx mcp-vol scan ./src --format text                 # Python: or `pipx run mcp-vol ...`
cargo binstall mcp-vol-cli                           # Rust: or `cargo install mcp-vol-cli`
mcp-vol scan ./src --format sarif > mcp-vol.sarif    # scan source, no build needed
```

```text
$ mcp-vol check examples/sample_tools.json --format text
mcp-vol audit: FAIL | score 3.74/5.00 (Tier B) | worst tool 3.45 | 3 tools | ~181 tokens (~$0.11/200-turn uncached, ~$0.01 cached)
findings: 3 error, 7 warn, 0 info | collisions: 0 | shadowing risks: 0

[ERROR] VOL006 (annotation-contradiction) delete_index
  Tool 'delete_index' implies mutation ('delete'), but annotations.readOnlyHint is true.
[ERROR] VOL009 (undocumented-schema-parameter) find_docs
  Tool 'find_docs' has 1 parameter(s) missing JSON Schema `description`: query.
```

More: [Playground](https://utkuvolkanuzunhan.github.io/MCP-vol/) · [Quick Start](#quick-start) · [GitHub Action](#2-drop-in-github-action-actionyml--zero-rust-required) · [Benchmark](#real-world-benchmark-16-official-mcp-reference-servers-115-tools) · [Rules](#built-in-rules-vol001vol024) · [docs.rs](https://docs.rs/mcp-vol)


---

## Why `mcp-vol`?

When MCP catalogs grow — or when agents mount 4–6 MCP servers simultaneously — models pick the wrong tool, pass invalid arguments, and burn thousands of prompt tokens:

- **97.1%** of public MCP tool descriptions contain at least one quality smell and **56%** fail to state their purpose clearly ([arXiv 2602.14878](https://arxiv.org/html/2602.14878)).
- **~70%** of public MCP tools omit per-parameter descriptions ([arXiv 2602.18914](https://arxiv.org/abs/2602.18914)).
- Existing quality scorers (e.g., [Glama TDQS](https://github.com/glama-ai/tool-definition-quality-score)) rely on an LLM judge—great for registries, but slow, costly, and non-deterministic in CI.
- `mcp-vol` runs the same kind of checks deterministically: 24 rules (`VOL001`–`VOL024`) mapped to the same 6 dimensions (purpose clarity, usage guidelines, behavioral transparency, parameter semantics, conciseness, contextual completeness), with no LLM calls and 3 core dependencies (`serde`, `serde_json`, `thiserror`).

### How it compares

There are several good deterministic MCP checkers now. Pick by what you need:

| | mcp-vol | [mcp-assert](https://github.com/blackwell-systems/mcp-assert) | [mcpscore](https://github.com/mcp-box/mcpscore) | [mcp-surface-lint](https://github.com/DLeibner/mcp-surface-lint) |
|---|---|---|---|---|
| Needs a running server | No (source scan), or live stdio/HTTP | Yes | Yes | Yes (or a `tools/list` dump) |
| Reads source code | Rust (`rmcp`), TS, Python, Go | No | No | No |
| Strongest at | Lint in the PR, `file:line` SARIF, multi-server collisions | Assertions, fuzzing and tests beyond linting | Broadest rule set (144 server rules), editor plugins | Web playground, public server directory |
| Auto-fix | RFC 6902 patches (7 rules) | `--fix` | Not listed | Not listed |
| GitHub Action | Yes | Yes | Yes | Threshold flag, no Action |

Based on each project's README on 12 December 2026. If a cell is wrong, please open an issue and it will be corrected.

### Built for AI coding agents

```mermaid
flowchart LR
    A["Source (Rust/TS/Py/Go) or Live MCP (stdio/HTTP)"] --> B["mcp-vol scan / check --compact"]
    A --> C["mcp-vol compose (Multi-Server Stack)"]
    B -->|Mechanical defects| D["mcp-vol fix / patch (RFC 6902)"]
    B -->|Prose & schema defects| E["mcp-vol plan (worst-tool-first)"]
    D --> F["mcp-vol gen-eval (--adversarial) & compare-rankers"]
    E --> F
    F --> G["mcp-vol explain & diff (Prompt-Cache Gate) & SARIF 2.1.0"]
```

Outputs are made for agents that write and run code:

- **Rust API:** `use mcp_vol::prelude::*;` and one-line helpers (`audit_json`, `assert_catalog_clean`, `audit_rmcp`, `assert_rmcp_tools_clean`, `scan_path`, `compose_catalogs`, `explain_query`, `compare_rankers`).
- **Source scan (`mcp-vol scan ./src`):** Rust (`rmcp` `#[tool]`), TypeScript/JS (`@modelcontextprotocol/sdk` + Zod), Python (`FastMCP` / `Field`) and Go (`mcp-go` `NewTool`, official go-sdk `mcp.AddTool`), with `file:line:column` SARIF 2.1.0 locations for inline PR annotations.
- **Multi-server stacks (`mcp-vol compose`):** reads `claude_desktop_config.json`, `.mcp.json` or `.cursor/mcp.json`, shows each server's share of tool tokens, finds duplicate and overlapping tool names across servers, and suggests which servers to load on demand.
- **Tool-routing eval:** a pre-indexed BM25 index (about 40 µs per query over 1,000 tools), `mcp-vol explain` for per-term scores, NDCG@k and per-tool accuracy, and `compare-rankers` for your own ranker.
- **Auto-fix (`mcp-vol fix` / `patch`):** RFC 6902 patches for the mechanical rules (`VOL006`, `VOL007`, `VOL016`, `VOL017`, `VOL018`, `VOL020`, `VOL021`); running a fix twice changes nothing.
- **Machine-readable everything:** JSON by default, `--compact`, `--max-findings`, JSON error envelopes on stderr, 10 JSON Schemas (`mcp-vol schema ...`), Streamable HTTP with header/bearer auth, a 7-tool `mcp-vol mcp` server, and a distroless `Dockerfile`.
- **Discovery files:** [`llms.txt`](llms.txt), [`llms-full.txt`](llms-full.txt), [`context7.json`](context7.json), [`server.json`](server.json), [`skills/mcp-vol-audit/SKILL.md`](skills/mcp-vol-audit/SKILL.md), [`AGENTS.md`](AGENTS.md) and the GitHub Action [`action.yml`](action.yml).

---

## Real-World Benchmark (16 Official MCP Reference Servers, 115 Tools)

Auditing all **16 official Model Context Protocol reference servers** ([`benchmarks/catalogs/`](benchmarks/catalogs/), 115 published tools, ~15,130 serialized tokens) against all **24 rules (`VOL001`–`VOL024`)** takes **36.6 ms merged** (**81.6 ms** across 16 cold process spawns; single runs on one developer machine, so expect different numbers on yours) with $0 LLM spend. The error rules `VOL019`–`VOL023` (hidden directives, broken or unsatisfiable schemas, placeholders, over-complex schemas) did not fire on any of these 115 tools, so this set says nothing yet about their false-positive rate:

| Official Server | Tools | Score | Tier | Worst Tool | Est. Tokens | Est. $/200t | Errors | Warnings | Info | Key Verified Findings |
|---|---:|---:|:---:|---:|---:|---:|---:|---:|---:|---|
| `mcp-vol mcp` *(self-audit)* | 7 | **5.00** | A | 5.00 | 2,772 | $1.66 | 0 | 0 | 0 | Continuous CI gate (`--fail-on info`) |
| `time` *(2026 ref)* | 3 | **4.92** | A | 4.85 | 347 | $0.21 | 0 | 1 | 0 | `VOL015` (1 shadowing pair) |
| `sequentialthinking` *(2026)* | 1 | **4.85** | A | 4.85 | 530 | $0.32 | 0 | 1 | 0 | `VOL012` (~253 tokens, right at 250-token cap) |
| `filesystem` *(2026 ref)* | 16 | **4.58** | A | 4.33 | 3,391 | $2.03 | 0 | 18 | 0 | `VOL004` (13), `VOL015` (1), `VOL018` (3 unbounded lists) |
| `memory` *(2026 ref)* | 9 | **4.47** | B | 4.18 | 1,819 | $1.09 | 0 | 13 | 0 | `VOL004` (6), `VOL008` (4), `VOL010` (3) |
| `slack` | 8 | **4.21** | B | 3.95 | 780 | $0.47 | 0 | 21 | 0 | `VOL005` (`get_users` ↔ `get_user_profile`, sim `0.63`), `VOL011` (`timestamp`) |
| `puppeteer` | 7 | **4.11** | B | 3.88 | 614 | $0.37 | 0 | 20 | 5 | `VOL007` (7), `VOL008` (4), `VOL011`, `VOL024` (5 opaque actions) |
| `postgres` | 1 | **4.05** | B | 4.05 | 33 | $0.02 | **1** | 2 | 0 | **`VOL009`** (`sql` lacks description), `VOL007`, `VOL018` |
| `google-maps` | 7 | **4.03** | B | 3.60 | 661 | $0.40 | **2** | 17 | 2 | **`VOL009`** nested `locations[].latitude/longitude`, `VOL018`, `VOL024` |
| `git` *(2026 ref)* | 14 | **3.97** | B | 3.68 | 1,435 | $0.86 | **12** | 24 | 1 | **`VOL009`** (12 tools omit param descriptions), `VOL005`, `VOL024` |
| `gitlab` | 9 | **3.86** | B | 3.68 | 1,017 | $0.61 | **7** | 23 | 3 | **`VOL009`** (7), `VOL007` (9), `VOL008` (5), `VOL024` (3) |
| `github` | 26 | **3.60** | B | **2.83** | 3,129 | $1.88 | **15** | 87 | 0 | **`VOL002`** (5 tautologies), **`VOL009`** (10), `VOL005` (12), `VOL015` (13) |

> **Multi-server & scale highlights:**
> - **DevOps Stack (`github` + `gitlab` + `slack` + `redis` + `sentry` + `postgres`, 49 tools):** `mcp-vol compose` catches **8 exact duplicate names (`sim = 1.00`)** + **1 semantic overlap** (`gitlab::create_merge_request` ↔ `github::merge_pull_request`), shows `github` consumes **58.4%** of total context, and shows `<server>_` namespacing takes exact duplicates from **8 → 0** (combined score 3.56 → 3.57, Tier B).
> - **Coding Agent Stack (`filesystem` + `git` + `github` + `memory` + `fetch` + `sequentialthinking`, 67 tools, ~10,597 tokens):** catches `github::create_branch` ↔ `git::git_create_branch` (`sim = 0.62`) and recommends deferring `filesystem` (**saves ~3,391 tokens / ~$2.03 per 200-turn session**).
> - **1,000-Tool `Bm25Index` Latency:** **39.6 µs/query** (**495.6× faster** than stateless BM25; 100/100 Top-1 hits; reproducible via `cargo run --release -p mcp-vol --example bm25_scale_bench`). Across 44 real eval queries on `filesystem`, `slack`, `github`, and `git`, `Bm25Index` scores **100.0% Top-1 / 100.0% Recall@3 / 1.0000 NDCG@3**. These 44 queries were written by this project, so treat them as a regression check, not a general accuracy claim. See [`benchmarks/REPORT.md`](benchmarks/REPORT.md) for full tables.

---

## Quick Start

### 0. Try It in the Browser (No Install)

The [playground](https://utkuvolkanuzunhan.github.io/MCP-vol/) runs the same auditor compiled to WebAssembly. Paste a `tools/list` JSON or Rust / TypeScript / Python / Go server source, or pick one of the 16 official reference servers, and get the 1–5 score, every `VOL` finding with its JSON pointer and `fix_hint`, the RFC 6902 patches, and the auto-fixed catalog. "Copy share link" encodes the input in the URL so you can send a result to a teammate.

### 1. CLI (Works with ANY MCP Server: Rust, TypeScript, Python, Go)

Pick whichever package manager you already have. Every channel ships the same prebuilt native binary
(Linux x64/arm64 static, macOS x64/arm64, Windows x64; `https://` support included):

| You use | Run without installing | Install permanently |
|---|---|---|
| Node.js / npm | `npx mcp-vol <command>` | `npm install -g mcp-vol` |
| Python (uv / pipx / pip) | `uvx mcp-vol <command>` or `pipx run mcp-vol <command>` | `uv tool install mcp-vol` / `pipx install mcp-vol` / `pip install mcp-vol` |
| Rust / cargo | — | `cargo binstall mcp-vol-cli` (prebuilt) or `cargo install mcp-vol-cli` |
| Anything else | — | Download an archive from [GitHub Releases](https://github.com/utkuvolkanuzunhan/MCP-vol/releases) |

npm and PyPI packages are published from `v0.2.0` onwards.

```bash

# Bootstrap `.mcp-vol.json` (and optional `tests/mcp_vol_gate.rs` with `--rmcp`)
mcp-vol init --rmcp

# Zero-build static source scan across Rust (rmcp), TypeScript (SDK/Zod), Python (FastMCP), and Go (mcp-go / go-sdk)
mcp-vol scan ./src --format sarif > mcp-vol.sarif

# Audit a JSON catalog, live stdio server, or local Streamable HTTP MCP server
mcp-vol check examples/sample_tools.json --format text
mcp-vol check --stdio "npx -y @modelcontextprotocol/server-memory" --compact --max-findings 20
mcp-vol check --http http://127.0.0.1:8080/mcp --compact

# Audit a multi-server agent stack (from files, stdio/HTTP, or claude_desktop_config.json / .mcp.json)
mcp-vol compose --server github=github.json --server gitlab=gitlab.json --fail-on-duplicates --format markdown
mcp-vol compose --mcp-config ~/.cursor/mcp.json --format text  # uses command/args/url; export each server's env vars first

# Auto-apply deterministic mechanical RFC 6902 fixes (VOL006/007/016/017/018/020/021)
mcp-vol fix examples/sample_tools.json --min-confidence medium --compact
mcp-vol fix tools.json --min-confidence high --write

# Bootstrap baseline or adversarial sibling eval suites, compare rankers (with NDCG@k), & explain queries
mcp-vol gen-eval benchmarks/catalogs/github.json --adversarial > adv_evals.json
mcp-vol compare-rankers --tools benchmarks/catalogs/github.json --suite benchmarks/evals/github_eval.json --format markdown
mcp-vol explain --tools benchmarks/catalogs/github.json --query "create pull request review" --format text

# Inspect all 10 Draft 2020-12 JSON Schemas (audit|eval|diff|plan|patch|apply|compose|scan|compare|config)
mcp-vol schema compose

# Detect quality regressions & LLM prompt-cache-busting schema mutations between commits
mcp-vol diff baseline.json current.json --fail-on-regression --format markdown

# Pin the approved tool surface: fail when any tool is added, removed or its definition changes
mcp-vol diff baseline.json current.json --fail-on-drift --format text

# Self-audit mcp-vol's own 7-tool MCP server (scores 5.00/5.00 Tier A)
mcp-vol check --stdio "mcp-vol mcp" --fail-on info --format text

# Print a README badge for the score (see "Show the Score in Your README" below)
mcp-vol badge --scan ./src
```

Place a `.mcp-vol.json` in your repository root (see [`examples/mcp-vol.json`](examples/mcp-vol.json)) to persist thresholds, disabled rules, and token pricing automatically.

### 2. Drop-In GitHub Action (`action.yml` — Zero Rust Required)

Downloads the prebuilt release binary in ~1 second (works natively in TypeScript, Python, Go, and Rust repos) with automatic `cargo install` fallback. Supports `scan:` (zero-build inline PR annotations), `stdio:`, `http:`, or `file:`:

```yaml
- uses: utkuvolkanuzunhan/MCP-vol@v0.2.0
  with:
    scan: "./src"            # or stdio: "node dist/index.js" / http: "http://127.0.0.1:8080/mcp" / file: "tools.json"
    format: markdown
    fail-on: error
    sarif-output: mcp-vol.sarif
```

Pass `allow-empty: true` if an intentionally empty catalog or scan result should pass instead of exiting 2.

**Optional pull request comment:** off by default. With `comment: true` the action posts the report as one comment per pull request and edits that same comment on later pushes, so it never adds a new comment per run (only bot comments carrying the marker are updated, so a human comment is never overwritten; a comment posted with a personal token is not found again, so each push adds a new one). A small `Checked by mcp-vol` line sits under it; `footer: false` removes it. The job needs `permissions: pull-requests: write`. On forks (read-only token) and non-PR events the comment is skipped with a notice, and the comment never changes the step result.

```yaml
permissions:
  contents: read
  pull-requests: write
steps:
  - uses: utkuvolkanuzunhan/MCP-vol@v0.2.0
    with:
      scan: "./src"
      comment: true
      footer: false   # optional
```

**Remote / authenticated servers:** prebuilt binaries (npm, PyPI, GitHub Releases / `cargo binstall`), the GitHub Action and the Docker image include `https://` support. From source it is an opt-in build feature (pure-Rust `rustls`; the default `cargo install` build stays dependency-free):

```bash
cargo install mcp-vol-cli --features https
MCP_TOKEN=... mcp-vol check --http https://mcp.example.com/mcp --bearer-token-env MCP_TOKEN
# Other schemes: --header "X-Api-Key: ..." (repeatable); private CAs: --ca-cert ca.pem
```

**pre-commit:** with `mcp-vol` on `PATH` (`pipx install mcp-vol`, `npm install -g mcp-vol` or `cargo binstall mcp-vol-cli`), add the static scan hook to `.pre-commit-config.yaml`:

```yaml
- repo: https://github.com/utkuvolkanuzunhan/MCP-vol
  rev: v0.2.0
  hooks:
    - id: mcp-vol-scan
      args: ["./src", "--format", "text", "--fail-on", "error"]
```

### 3. Rust Library + `rmcp` v3.12 CI Gate & Sub-Millisecond `Bm25Index`

```toml
[dev-dependencies]
mcp-vol = { version = "0.2", features = ["rmcp"] }
```

```rust
use mcp_vol::prelude::*;

#[test]
fn rmcp_tools_pass_selection_audit() {
    let tools: Vec<rmcp::model::Tool> = my_server_tools();

    // 1. One-line deterministic 24-rule audit gate (panics with worst-tool-first RepairPlan)
    assert_rmcp_tools_clean(&tools);

    // 2. Or inspect report, RFC 6902 patches, and Bm25Index routing accuracy
    let catalog = Catalog::from_rmcp(&tools);
    let report = audit_rmcp(&tools);
    let _patches = suggest_patches(&catalog, &report);

    let index = Bm25Index::build(&catalog);
    let suite = EvalSuite::from_json(include_str!("tool_evals.json")).unwrap();
    let eval = suite.run(&catalog, &index, 3);
    assert!(eval.top1_accuracy >= 0.90 && eval.ndcg_at_k >= 0.92, "{}", eval.to_markdown());
}
```

### 4. Register as an MCP Server for AI Coding Agents (Native Binary or Distroless Docker)

**Claude Code plugin** (MCP server, the `mcp-vol-audit` skill and a `/mcp-vol:lint-mcp-tools` command in one step):

```text
/plugin install mcp-vol --marketplace utkuvolkanuzunhan/MCP-vol
```

Other clients:

```json
{
  "mcpServers": {
    "mcp-vol": {
      "command": "mcp-vol",
      "args": ["mcp"]
    }
  }
}
```

Without a global install, use `"command": "npx", "args": ["-y", "mcp-vol", "mcp"]` or `"command": "uvx", "args": ["mcp-vol", "mcp"]`.

A minimal distroless [`Dockerfile`](Dockerfile) (labeled with `io.modelcontextprotocol.server.name="io.github.utkuvolkanuzunhan/mcp-vol"`) is also included for containerized agent runtimes.

Exposed MCP tools (7 read-only, deterministic, zero-network tools with full `outputSchema`, self-audited at **5.00/5.00 Tier A**):
- `audit_mcp_tools` — Full `VOL001`–`VOL024` audit + 1–5 dimension scores + token/USD cost + `fix_hint`s
- `generate_repair_plan` — Compact worst-tool-first repair checklist for agent loops
- `suggest_tool_patches` — Deterministic RFC 6902 JSON Patch proposals (`VOL006`, `VOL007`, `VOL016`, `VOL017`, `VOL018`, `VOL020`, `VOL021`)
- `detect_tool_collisions` — Pairwise similarity matrix & TDQS shadowing analysis
- `compose_mcp_catalogs` — Multi-server token/USD share, cross-server duplicates/overlaps, `<server>_` namespace simulation & deferral recommendations
- `benchmark_tool_routing` — Pre-indexed `bm25`, `tfidf`, or `hybrid` RRF routing accuracy, NDCG@k & confusion pairs
- `get_vol_rule_catalog` — Static metadata for all 24 rules

### 5. Show the Score in Your README (Optional Badge)

`mcp-vol badge` prints a badge for the same sources as `check`, plus `--scan <path>` or `--report report.json` (an existing `check --format json` report). It only formats text: nothing is sent anywhere.

```bash
mcp-vol badge --scan ./src
# [![mcp-vol: 4.78/5 (A)](https://img.shields.io/badge/mcp--vol-4.78%2F5%20%28A%29-brightgreen)](https://github.com/utkuvolkanuzunhan/MCP-vol)
```

Paste the printed line into your README. Other formats:

- `--format svg > docs/mcp-vol.svg` writes a self-contained SVG, for READMEs that should not load images from shields.io.
- `--format json > docs/mcp-vol.json` writes a [shields.io endpoint](https://shields.io/badges/endpoint-badge) document, so a CI job can refresh the score and the badge follows `https://img.shields.io/endpoint?url=<raw URL of the file>`.
- `--label` changes the left-hand text and `--link` the link target (for example your own CI run).

Using the badge in a public project? You can add it to [`USED_BY.md`](USED_BY.md) with a pull request. Entirely optional.

---

## Built-In Rules (`VOL001`–`VOL024`)

| Code | Dimension | Default | Slug | What It Catches |
|---|---|---:|---|---|
| `VOL001` | Purpose Clarity | `error` | `missing-description` | Missing or blank tool description (caps Purpose to 1.0) |
| `VOL002` | Purpose Clarity | `error` | `tautological-description` | Description merely restates tool name/title |
| `VOL003` | Purpose Clarity | `warn` | `vague-action-verb` | Opens with vague boilerplate (`handles`, `manages`, `helper for`) |
| `VOL004` | Usage Guidelines | `warn` | `missing-usage-cue` | Multi-tool catalog (≥5 tools) missing when-to-use / exclusion cue |
| `VOL005` | Usage Guidelines | `warn` | `missing-sibling-disambiguation` | Overlapping siblings do not name each other to mark boundaries |
| `VOL006` | Behavioral Transparency | `error` | `annotation-contradiction` | `ToolAnnotations` contradict tool name/prose (caps Behavior to 1.0) |
| `VOL007` | Behavioral Transparency | `warn` | `missing-behavior-annotations` | Omits `readOnlyHint` / `destructiveHint` / `idempotentHint` / `openWorldHint` |
| `VOL008` | Behavioral Transparency | `warn` | `undisclosed-side-effect-or-limit` | Mutating or open-world tool omits side-effect, auth, or limit disclosure |
| `VOL009` | Parameter Semantics | `error` | `undocumented-schema-parameter` | Parameter (including nested objects, array items, and `$ref`s) omits `description` |
| `VOL010` | Parameter Semantics | `warn` | `unconstrained-string-enum` | Closed-set parameter (`status`, `mode`, `format`, `sort`) has no `enum`/`pattern` |
| `VOL011` | Parameter Semantics | `warn` | `opaque-parameter-or-format` | Opaque param name (`data`, `value`, `arg`) or unspecified date/regex format |
| `VOL012` | Conciseness | `warn` | `token-budget-exceeded` | Tool description (>250 tok) or full catalog (>15k tok) exceeds budget |
| `VOL013` | Conciseness | `info` | `schema-prose-duplication` | Prose duplicates parameter lists already documented in `inputSchema` |
| `VOL014` | Contextual Completeness | `error` | `tool-intent-collision` | Duplicate names or high semantic/name/param similarity (≥0.72) |
| `VOL015` | Contextual Completeness | `warn` | `shadowed-tool-asymmetry` | Low-argument sibling shadows a heavier filtered sibling (TDQS cost ratio) |
| `VOL016` | Contextual Completeness | `warn` | `empty-or-untyped-output-schema` | Declared `outputSchema` is an empty `{"type":"object"}` stub |
| `VOL017` | Contextual Completeness | `warn` | `inconsistent-naming-convention` | Violates MCP SEP-986 charset or mixes `snake_case`/`camelCase`/`kebab-case` |
| `VOL018` | Behavioral Transparency | `warn` | `unbounded-list-or-search` | List/search/query tool lacks pagination/limit param and states no result cap |
| `VOL019` | Behavioral Transparency | `error` | `coercive-routing-or-hidden-directive` | Hidden zero-width/BiDi/tag-block Unicode, XML/HTML directives, or coercive routing overrides anywhere the model reads: name, title, description, and every `inputSchema` / `outputSchema` description, title, enum, default, example and property name (caps Behavior to 1.0) |
| `VOL020` | Parameter Semantics | `error` | `incompatible-or-broken-input-schema` | Non-object root `inputSchema`, root `oneOf`/`anyOf`/`allOf`, or external/unresolvable `$ref`; also a declared `outputSchema` with a non-object root or broken `$ref` |
| `VOL021` | Parameter Semantics | `error` | `unsatisfiable-schema-constraint` | `required` references undeclared property, empty `enum: []`, or inverted min/max bounds (in `inputSchema` or a declared `outputSchema`) |
| `VOL022` | Contextual Completeness | `warn` | `duplicate-or-placeholder-description` | Unfinished `TODO`/`TBD`/`{{template}}` placeholders or verbatim duplicate descriptions across distinct tools |
| `VOL023` | Conciseness | `warn` | `excessive-schema-complexity` | Over-complex `inputSchema` (>12 parameters or >4 nesting depth) harming model argument accuracy |
| `VOL024` | Behavioral Transparency | `info` | `missing-return-contract` | Tool declares neither a typed `outputSchema` nor a prose return/output contract |

Run `mcp-vol rules --format json` to inspect the full machine-readable rule registry.

**A field that is open on purpose.** `VOL010` is a name heuristic (`warn`, never fails the default `--fail-on error` gate). When a closed-sounding parameter such as `provider` or `type` is deliberately free text, either give it a `pattern` that states the accepted shape (e.g. `^[a-z0-9_]+$`, which also tells the model what to send), or turn the rule off for the repository with `"disabled_rules": ["VOL010"]` in `.mcp-vol.json`. Rules are switched off per repository, not per field.

---

## Pluggable `Ranker` Trait & Pre-Indexed `Bm25Index`

`mcp-vol` ships with four zero-dependency rankers (`Bm25Index` precomputed inverted index, stateless `Bm25Ranker`, `TfIdfRanker`, and Reciprocal Rank Fusion `HybridRanker`), and exposes a single-method trait (annotated with `#[diagnostic::on_unimplemented]`) so you can benchmark any embedding model, `rmcp::tool_search` index, or LLM router against the exact same `EvalSuite` with `compare_rankers`:

```rust
pub trait Ranker: Send + Sync {
    fn rank(&self, query: &str, catalog: &Catalog, top_k: usize) -> Vec<RankedTool>;
}
```

**Local embeddings example:** [`examples/fastembed-ranker`](examples/fastembed-ranker) is a standalone crate (not a workspace member, so `fastembed` / ONNX Runtime never enter `mcp-vol`'s dependency tree) that implements `Ranker` with `fastembed` (`bge-small-en-v1.5`) plus a BM25 + embedding RRF fusion, and prints a side-by-side `compare_rankers` table:

```bash
cd examples/fastembed-ranker
cargo run --release -- ../../benchmarks/catalogs/filesystem.json ../../benchmarks/evals/filesystem_eval.json
```

---

## Architecture & Minimal Dependencies

- **`crates/mcp-vol`** (core library, `#![deny(missing_docs)]`): depends **only** on `serde`, `serde_json`, `thiserror`. Zero async runtime, zero HTTP client, zero LLM SDKs. Optional features: `sarif` (default, zero extra deps) and `rmcp` (`rmcp 3.12`, `default-features = false`).
- **Minimum Rust:** library `1.82`, CLI `1.85` (clap 4.6), library with the `rmcp` feature `1.88` (rmcp 3.12's own minimum).
- **`crates/mcp-vol-cli`** (`mcp-vol` binary): adds only `clap` plus zero-dependency JSON-RPC 2.0 stdio (`--stdio`) and Streamable HTTP (`--http`, pure `std::net::TcpStream` with `Mcp-Session-Id` & SSE support; TLS only behind the opt-in `https` feature) clients and the 7-tool stdio MCP server (`mcp-vol mcp`).
- **`crates/mcp-vol-wasm`** (unpublished): a C-ABI wrapper that compiles the core to `wasm32-unknown-unknown` for the [browser playground](https://utkuvolkanuzunhan.github.io/MCP-vol/) (`playground/`, built with `./playground/build.sh`). No `wasm-bindgen`, no extra dependencies beyond the core and `serde_json`.

---

## Links, Contributing & Security

- AI Agent Index: [`llms.txt`](llms.txt) · [`llms-full.txt`](llms-full.txt) · [`context7.json`](context7.json) · [`skills/mcp-vol-audit/SKILL.md`](skills/mcp-vol-audit/SKILL.md)
- MCP Registry name: `mcp-name: io.github.utkuvolkanuzunhan/mcp-vol`
- Found a false positive, or a defect `mcp-vol` missed? [Open an issue](https://github.com/utkuvolkanuzunhan/MCP-vol/issues/new/choose) with the smallest `tools/list` excerpt that shows it. New here? Look for [`good first issue`](https://github.com/utkuvolkanuzunhan/MCP-vol/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22).
- See [`CONTRIBUTING.md`](CONTRIBUTING.md) for the development setup, rule design guidelines, and the PR checklist, and [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md) for community expectations.
- See [`SECURITY.md`](SECURITY.md) for the threat model and private vulnerability reporting.
- See [`CHANGELOG.md`](CHANGELOG.md) for release notes and [`benchmarks/NOTICE.md`](benchmarks/NOTICE.md) for upstream benchmark catalog attribution.

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
```

## License

Dual-licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT License](LICENSE-MIT) at your option.
