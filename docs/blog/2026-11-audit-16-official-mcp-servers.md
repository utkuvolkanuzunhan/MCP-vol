---
title: "We Audited 16 Official MCP Reference Servers in 36 ms Without an LLM — Here's What Breaks Tool Selection"
published: false
description: "A deterministic, zero-LLM audit of 115 tools from the official Model Context Protocol reference servers: missing parameter docs, nested schema gaps, cross-server name collisions, and what they cost in context tokens."
tags: mcp, rust, ai, devtools
canonical_url: https://github.com/utkuvolkanuzunhan/MCP-vol/blob/main/docs/blog/2026-11-audit-16-official-mcp-servers.md
---

# We Audited 16 Official MCP Reference Servers in 36 ms Without an LLM — Here's What Breaks Tool Selection

An MCP server is only as good as the tool definitions it sends to the model. The model never sees your code. It sees a name, a description, and a JSON Schema, and it has to pick the right tool and fill in the right arguments from those alone.

So we took the tool catalogs of **16 official Model Context Protocol reference servers** (**115 tools**) and ran them through [`mcp-vol`](https://github.com/utkuvolkanuzunhan/MCP-vol), a deterministic linter for MCP tool definitions. No LLM judge, no API key, no network. Auditing all 115 tools as one merged catalog took **36.6 ms**.

This post walks through what we found, why it matters for tool selection, and how to reproduce every number yourself.

## The setup

- **Catalogs:** verbatim tool metadata (`name`, `title`, `description`, `inputSchema`, `annotations`) from [`modelcontextprotocol/servers`](https://github.com/modelcontextprotocol/servers) (`fetch`, `filesystem`, `git`, `memory`, `sequentialthinking`, `time`) and [`modelcontextprotocol/servers-archived`](https://github.com/modelcontextprotocol/servers-archived) (`brave-search`, `github`, `gitlab`, `google-maps`, `postgres`, `puppeteer`, `redis`, `sentry`, `slack`, `sqlite`). Both are MIT-licensed; attribution is in [`benchmarks/NOTICE.md`](../../benchmarks/NOTICE.md).
- **Rules:** 24 deterministic rules, `VOL001`–`VOL024`, grouped into six dimensions: purpose clarity, usage guidelines, behavioral transparency, parameter semantics, conciseness, and contextual completeness.
- **Cost model:** token counts are estimates of the serialized tool payload; dollar figures assume $3.00 per 1M uncached input tokens over a 200-turn agent session.

One caveat up front: 10 of the 16 catalogs come from the archived repository. Those servers are no longer maintained upstream, but they are still widely copied as templates, which is exactly why their patterns are worth looking at.

## Result 1: Undocumented parameters are the most common hard error

`VOL009` fires when a parameter in `inputSchema` has no `description`. The model then has to guess what `repo_path` or `sql` means from the name alone.

- The official **`git`** server (current 2026 reference) has **12 tools** with missing parameter descriptions.
- The archived **`github`** server has **10 tools** with missing parameter descriptions, plus **5 tautological descriptions** (`VOL002`): descriptions that restate the tool name instead of saying what the tool does.
- **`postgres`** exposes a single tool, `query`, and its only parameter, `sql`, has no description.

## Result 2: Top-level linting misses nested gaps

Many checks only look at the first level of `inputSchema.properties`. `mcp-vol` walks the schema recursively, including arrays, nested objects, and `$ref`.

That is how it caught the **`google-maps`** case: `maps_elevation` takes `locations[]`, and the nested `latitude` and `longitude` fields have no descriptions. The same pattern appears in `maps_search_places` (`location.latitude`, `location.longitude`). A top-level-only check reports these tools as clean.

## Result 3: Servers that are fine alone collide when you mount them together

Real agents rarely run one MCP server. So we composed realistic stacks with `mcp-vol compose`.

**DevOps stack** (`github` + `gitlab` + `slack` + `redis` + `sentry` + `postgres`, 49 tools, ~5,355 tokens):

- **8 exact duplicate tool names** between `github` and `gitlab`: `create_branch`, `create_issue`, `create_or_update_file`, `create_repository`, `fork_repository`, `get_file_contents`, `push_files`, `search_repositories`.
- **3 semantic overlaps**, for example `gitlab::create_merge_request` ↔ `github::merge_pull_request`.
- `github` alone takes **58.4%** of the stack's tool context (3,129 tokens).
- Simulating `<server>_` namespacing removes all 8 exact duplicates and lifts the combined score from **3.28 (Tier C) to 3.57 (Tier B)**.

**Coding agent stack** (`filesystem` + `git` + `github` + `memory` + `fetch` + `sequentialthinking`, 67 tools, ~10,597 tokens):

- **0 exact duplicates**, but 1 semantic overlap: `github::create_branch` ↔ `git::git_create_branch` (similarity 0.62). One creates a remote branch on GitHub, the other a local git branch, and neither description says so.
- `filesystem` is 16 tools and 32.0% of the context. Deferring it behind tool search saves **~3,391 tokens per turn**, about **$2.03 per 200-turn session** under our cost model.

## Result 4: The context bill adds up

All 115 tools merged come to **~15,130 tokens**. That is roughly **$9.08 per 200-turn session uncached**, or about **$0.95 with stable prompt caching**. The merged catalog scores **3.47 / 5.00 (Tier C)**, with 47 errors, 301 warnings, 12 info findings, and 10 critical `VOL014` collisions.

Prompt caching only helps if the tool payload stays byte-stable between turns, which is why `mcp-vol diff` flags schema mutations that would bust the cache.

## What did not fire

A linter is only useful if it stays quiet when things are fine. The structural and security rules `VOL019`–`VOL023` (hidden zero-width/BiDi Unicode, coercive XML/HTML instructions, broken root schemas and `$ref`s, unsatisfiable constraints, placeholder or copy-pasted descriptions, excessive schema complexity) produced **0 findings across all 115 official tools**.

`VOL024` (info level) flagged exactly 12 action tools whose descriptions declare neither an `outputSchema` nor a return contract, such as `puppeteer_click`, `git_reset`, and `maps_reverse_geocode`.

## Routing: can plain BM25 pick the right tool?

Tool selection is a retrieval problem before it is a reasoning problem. We ran 44 routing queries across 4 servers (`filesystem`, `slack`, `github`, `git`) through `mcp-vol compare-rankers`.

| Server | Queries | `Bm25Index` Top-1 | Hybrid RRF Top-1 | TF-IDF Top-1 |
|---|---:|---:|---:|---:|
| `filesystem` | 14 | 100.0% | 100.0% | 100.0% |
| `slack` | 8 | 100.0% | 100.0% | 100.0% |
| `github` | 12 | 100.0% | 91.7% | 91.7% |
| `git` | 10 | 100.0% | 90.0% | 90.0% |

Field-weighted BM25 (`name > title > description > params`) with canonical verb/noun roots held 100% Top-1 and 1.0000 NDCG@3 on all four. 44 queries is a small suite, so read this as "BM25 is a strong baseline for identifier-heavy catalogs", not as a general claim.

At scale, a pre-indexed `Bm25Index` over **1,000 tools** builds once in **20.5 ms** and answers a query in **39.6 µs**, **495.6× faster** than re-tokenizing the catalog per query, with 100/100 Top-1 hits on that benchmark.

## How to fix the common problems

1. **Describe every parameter, including nested ones.** One sentence on meaning and format is enough.
2. **Write descriptions that do not repeat the name.** Say what the tool does, when to use it, and when to use its sibling instead.
3. **Namespace tools when servers might be mounted together.** `github_create_issue` and `gitlab_create_issue` cannot collide.
4. **Bound your list and search tools.** A `limit` parameter or a stated cap keeps one call from flooding the context.
5. **Keep the tool payload stable** so prompt caching can do its job.

Mechanical fixes (`VOL006`, `VOL007`, `VOL016`, `VOL017`, `VOL018`, `VOL020`, `VOL021`) can be applied automatically as RFC 6902 patches with `mcp-vol fix`.

## Reproduce it

```bash
cargo binstall mcp-vol-cli   # or: cargo install mcp-vol-cli

git clone https://github.com/utkuvolkanuzunhan/MCP-vol
cd MCP-vol

# Audit one official catalog
mcp-vol check benchmarks/catalogs/git.json --fail-on none --format text

# DevOps stack composition (8 exact duplicates)
mcp-vol compose \
  --server github=benchmarks/catalogs/github.json \
  --server gitlab=benchmarks/catalogs/gitlab.json \
  --server slack=benchmarks/catalogs/slack.json \
  --server redis=benchmarks/catalogs/redis.json \
  --server sentry=benchmarks/catalogs/sentry.json \
  --server postgres=benchmarks/catalogs/postgres.json \
  --format text

# Ranker comparison on the official GitHub catalog
mcp-vol compare-rankers \
  --tools benchmarks/catalogs/github.json \
  --suite benchmarks/evals/github_eval.json \
  --top-k 3 --format markdown
```

Full tables are in [`benchmarks/REPORT.md`](../../benchmarks/REPORT.md).

## Try it on your own server

```bash
# Scan source directly (Rust rmcp, TypeScript SDK + Zod, Python FastMCP, Go mcp-go / go-sdk)
mcp-vol scan ./src --format sarif > mcp-vol.sarif

# Or audit a running server
mcp-vol check --stdio "node dist/index.js" --format text
```

There is also a GitHub Action (`uses: utkuvolkanuzunhan/MCP-vol@v0.1.0`) that posts findings as inline PR annotations, and a Rust test helper for `rmcp` servers:

```rust
use mcp_vol::prelude::*;

#[test]
fn tools_pass_audit() {
    assert_rmcp_tools_clean(&my_server_tools());
}
```

The core crate has 3 default dependencies (`serde`, `serde_json`, `thiserror`) and no async runtime. `mcp-vol` also ships as a 7-tool MCP server (`mcp-vol mcp`) that audits itself in CI and scores 5.00 / 5.00.

If a rule fires where it should not on your server, please [open an issue](https://github.com/utkuvolkanuzunhan/MCP-vol/issues). False-positive reports are the most useful feedback we can get right now.

**Links:** [GitHub](https://github.com/utkuvolkanuzunhan/MCP-vol) · [crates.io](https://crates.io/crates/mcp-vol-cli) · [docs.rs](https://docs.rs/mcp-vol)
