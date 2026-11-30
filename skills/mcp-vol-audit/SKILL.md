---
name: mcp-vol-audit
description: Deterministically audit MCP tool definitions (24 rules VOL001-VOL024), statically scan Rust/TypeScript/Python/Go MCP source code with SARIF file:line locations, audit multi-server compositions, auto-apply RFC 6902 patches, and benchmark BM25/hybrid routing using mcp-vol (zero LLM calls). Use whenever authoring, reviewing, composing, or refactoring an MCP server in Rust (rmcp), TypeScript, Python, or Go.
---

# MCP Tool Selection Audit (`mcp-vol`)

Use `mcp-vol` (`npx mcp-vol`, `uvx mcp-vol`, `cargo binstall mcp-vol-cli` or `cargo install mcp-vol-cli`) to catch tool-selection, schema-integrity, security-directive, and multi-server composition bugs before agents hit them in production.

## Workflow

1. **Zero-build static scan (Rust `rmcp`, TypeScript SDK/Zod, Python FastMCP, Go `mcp-go` / go-sdk) or live inspection:**
   ```bash
   # Static scan directly on source code (emits exact file:line:column locations & SARIF 2.1.0)
   mcp-vol scan ./src --format json --compact --max-findings 20 --fail-on error

   # Or audit a live stdio server, local Streamable HTTP endpoint, or JSON snapshot:
   mcp-vol check --stdio "<server-command>" --format json --compact --max-findings 20 --fail-on error
   mcp-vol check --http http://127.0.0.1:8080/mcp --format json --compact --fail-on error
   mcp-vol check tools.json --format json --compact --fail-on error
   ```

2. **Audit multi-server agent stacks (detect cross-server duplicate names, token concentration & deferrals):**
   ```bash
   mcp-vol compose --server github=github.json --server gitlab=gitlab.json --fail-on-duplicates --format markdown
   # Or inspect a real Claude Desktop / Cursor / VS Code MCP client config directly:
   mcp-vol compose --mcp-config ~/.cursor/mcp.json --format text
   ```

3. **Auto-fix or inspect deterministic RFC 6902 patches (`VOL006`, `VOL007`, `VOL016`, `VOL017`, `VOL018`, `VOL020`, `VOL021`):**
   ```bash
   mcp-vol fix tools.json --min-confidence high --write --compact
   # Or inspect patches read-only over stdio / HTTP:
   mcp-vol patch --stdio "<server-command>" --compact
   ```
   Apply `high`-confidence patches directly (`VOL006`, `VOL016`, `VOL020`); review `medium`-confidence patches (`VOL007`, `VOL017`, `VOL018`, `VOL021`) against handler behavior.

4. **Generate a prioritized worst-tool-first checklist for prose & schema edits:**
   ```bash
   mcp-vol plan --stdio "<server-command>" --format markdown
   ```
   Fix iteratively using `code` + `json_pointer` + `fix_hint` (+ `source_location` when scanning source):
   - `VOL001` / `VOL002` / `VOL003` — Rewrite missing, tautological, or vague descriptions with a concrete verb + resource + return contract.
   - `VOL004` / `VOL005` — Add explicit when-to-use boundaries and name overlapping sibling tools directly.
   - `VOL006` / `VOL007` / `VOL008` / `VOL018` / `VOL024` — Align `ToolAnnotations`, disclose side effects/limits, bound list/search tools with `limit`/`cursor`, and state return shape or `outputSchema`.
   - `VOL009` / `VOL010` / `VOL011` / `VOL020` / `VOL021` — Fix non-object roots, root `oneOf`/`anyOf`/`allOf`, broken `$ref`s, dangling `required`, empty `enum`, inverted bounds, and document every nested parameter.
   - `VOL012` / `VOL013` / `VOL023` — Keep descriptions ≤250 tokens, avoid repeating `inputSchema` in prose, and flatten overly wide (>12 params) or deep (>4 levels) schemas.
   - `VOL014` / `VOL015` / `VOL016` / `VOL017` / `VOL022` — Separate colliding/shadowed siblings, remove `TODO`/`{{...}}` placeholders and verbatim duplicate prose, populate empty `outputSchema` stubs, and unify SEP-986 naming.
   - `VOL019` — Remove hidden zero-width/BiDi Unicode, XML/HTML directives, or coercive routing overrides immediately.

5. **Bootstrap baseline or adversarial sibling evals, compare rankers (with NDCG@k) & explain misroutes:**
   ```bash
   mcp-vol gen-eval --stdio "<server-command>" --adversarial > tool_evals.json
   mcp-vol compare-rankers --stdio "<server-command>" --suite tool_evals.json --top-k 3 --format markdown
   mcp-vol explain --stdio "<server-command>" --query "<failing user query>" --format text
   ```

6. **Check for regressions and prompt-cache invalidation & inspect exact JSON Schemas:**
   ```bash
   mcp-vol diff baseline.json current.json --fail-on-regression --format json
   mcp-vol schema compose   # audit | eval | diff | plan | patch | apply | compose | scan | compare | config
   ```

## Rust (`rmcp`) Test Gate (One-Line)

```rust
use mcp_vol::prelude::*;

#[test]
fn rmcp_tools_are_agent_ready() {
    let tools: Vec<rmcp::model::Tool> = my_server_tools();
    assert_rmcp_tools_clean(&tools);
}
```

## MCP Server Registration (Optional)

Add `mcp-vol` directly to Claude Code, Cursor, Windsurf, or Codex MCP config so agents can invoke all 7 read-only tools (`audit_mcp_tools`, `generate_repair_plan`, `suggest_tool_patches`, `detect_tool_collisions`, `compose_mcp_catalogs`, `benchmark_tool_routing`, `get_vol_rule_catalog`) natively:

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
