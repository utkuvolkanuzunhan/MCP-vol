# `mcp-vol` Real-World Benchmark Report (November 2026)

This report evaluates **16 official Model Context Protocol reference servers** (**115 published tools**, **~15,130 serialized context tokens**) extracted verbatim from [`modelcontextprotocol/servers`](https://github.com/modelcontextprotocol/servers) and [`modelcontextprotocol/servers-archived`](https://github.com/modelcontextprotocol/servers-archived) (see [`NOTICE.md`](NOTICE.md) for upstream MIT attribution), plus `mcp-vol`'s own 7-tool stdio MCP server (`mcp-vol mcp`), two real multi-server agent stacks, four selection-routing suites (44 queries), and a 1,000-tool `Bm25Index` scale benchmark.

All audit results (scores, findings, token estimates) are **deterministic**, require **zero LLM calls** ($0.00 API cost), and reproduce exactly. Timings are single runs on one developer machine (hardware not recorded); they show the order of magnitude, and your numbers will differ.

---

## 1. Per-Server Audit Results (16 Official Servers, 115 Tools, 24 Rules `VOL001`–`VOL024`)

Measured with `target/release/mcp-vol check benchmarks/catalogs/<server>.json --fail-on none` (default $3.00 / 1M uncached input pricing for 200-turn session estimates):

| Server | Source Generation | Tools | Score | Tier | Worst Tool | Est. Tokens | Est. $/200t | Errors | Warnings | Info | Triggered Rules |
|---|---|---:|---:|:---:|---:|---:|---:|---:|---:|---:|---|
| **`mcp-vol mcp`** | **Self-Audit (live stdio)** | **7** | **5.00** | **A** | **5.00** | **2,772** | **$1.66** | **0** | **0** | **0** | **None (0 errors, 0 warnings, 0 info)** |
| `time` | 2026 Reference | 3 | **4.92** | A | 4.85 | 347 | $0.21 | 0 | 1 | 0 | `VOL015` (1) |
| `sequentialthinking` | 2026 Reference | 1 | **4.85** | A | 4.85 | 530 | $0.32 | 0 | 1 | 0 | `VOL012` (1) |
| `brave-search` | Classic Archived | 2 | **4.78** | A | 4.78 | 363 | $0.22 | 0 | 2 | 0 | `VOL007` (2) |
| `fetch` | 2026 Reference | 1 | **4.78** | A | 4.78 | 293 | $0.18 | 0 | 1 | 0 | `VOL008` (1) |
| `sentry` | Classic Archived | 1 | **4.78** | A | 4.78 | 148 | $0.09 | 0 | 1 | 0 | `VOL007` (1) |
| `filesystem` | 2026 Reference | 16 | **4.58** | A | 4.33 | 3,391 | $2.03 | 0 | 18 | 0 | `VOL004` (13), `VOL008` (1), `VOL015` (1), `VOL018` (3) |
| `memory` | 2026 Reference | 9 | **4.47** | B | 4.18 | 1,819 | $1.09 | 0 | 13 | 0 | `VOL004` (6), `VOL008` (4), `VOL010` (3) |
| `redis` | Classic Archived | 4 | **4.45** | B | 4.25 | 248 | $0.15 | 0 | 8 | 0 | `VOL007` (4), `VOL008` (2), `VOL011` (1), `VOL018` (1) |
| `sqlite` | Classic Archived | 6 | **4.23** | B | 4.10 | 322 | $0.19 | 0 | 17 | 1 | `VOL004` (6), `VOL007` (6), `VOL008` (3), `VOL018` (2), `VOL024` (1) |
| `slack` | Classic Archived | 8 | **4.21** | B | 3.95 | 780 | $0.47 | 0 | 21 | 0 | `VOL004` (8), `VOL005` (1), `VOL007` (8), `VOL008` (3), `VOL011` (1) |
| `puppeteer` | Classic Archived | 7 | **4.11** | B | 3.88 | 614 | $0.37 | 0 | 20 | 5 | `VOL004` (7), `VOL007` (7), `VOL008` (4), `VOL011` (2), `VOL024` (5) |
| `postgres` | Classic Archived | 1 | **4.05** | B | 4.05 | 33 | $0.02 | **1** | 2 | 0 | `VOL007` (1), **`VOL009` (1)**, `VOL018` (1) |
| `google-maps` | Classic Archived | 7 | **4.03** | B | 3.60 | 661 | $0.40 | **2** | 17 | 2 | `VOL004` (7), `VOL005` (1), `VOL007` (7), **`VOL009` (2)**, `VOL015` (1), `VOL018` (1), `VOL024` (2) |
| `git` | 2026 Reference | 14 | **3.97** | B | 3.68 | 1,435 | $0.86 | **12** | 24 | 1 | `VOL004` (14), `VOL005` (1), `VOL007` (6), `VOL008` (2), **`VOL009` (12)**, `VOL010` (1), `VOL024` (1) |
| `gitlab` | Classic Archived | 9 | **3.86** | B | 3.68 | 1,017 | $0.61 | **7** | 23 | 3 | `VOL004` (9), `VOL007` (9), `VOL008` (5), **`VOL009` (7)**, `VOL024` (3) |
| `github` | Classic Archived | 26 | **3.60** | B | **2.83** | 3,129 | $1.88 | **15** | 87 | 0 | **`VOL002` (5)**, `VOL004` (26), `VOL005` (12), `VOL007` (26), `VOL008` (9), **`VOL009` (10)**, `VOL011` (1), `VOL015` (13) |

- **`VOL019`–`VOL024` on real tools:** the structural and security rules `VOL019`–`VOL023` did not fire on any of the 115 official tools. That is a clean result for these servers, not a false-positive rate: a rule that never fires has nothing to be wrong about here. `VOL024` (`info`) isolated exactly **12 genuinely opaque action tools** (`puppeteer_click/evaluate/fill/hover/select`, `create_merge_request`, `create_repository`, `fork_repository` (GitLab), `git_reset`, `maps_geocode`, `maps_reverse_geocode`, `append_insight`) whose prose declares neither an `outputSchema` nor a return contract.
- **Total wall time:** **81.6 ms** across all 16 cold process spawns, or **36.6 ms** when auditing all **115 tools merged together** as one multi-server catalog.
- **Merged 115-tool multi-server payload:** **~15,130 tokens** (~$9.08 per 200-turn uncached agent session vs ~$0.95 with stable prompt caching), scoring **3.47 / 5.00 (Tier C)** with **47 errors**, **301 warnings**, **12 info**, and **10 critical `VOL014` collisions**.

---

## 2. Multi-Server Composition Benchmarks (`mcp-vol compose`)

Real AI agents rarely load a single MCP server in isolation. Composing official servers into realistic multi-server stacks immediately surfaces cross-server routing conflicts and token concentration:

### A. Coding Agent Stack (`filesystem` + `git` + `github` + `memory` + `fetch` + `sequentialthinking`)
- **Totals:** **6 servers | 67 tools | ~10,597 tokens** (~$6.36 / 200-turn uncached, ~$0.66 cached) | Score **3.80 / 5.00 (Tier B)**
- **Cross-server collisions:** **0 exact duplicates**, **1 semantic overlap** (`github::create_branch` ↔ `git::git_create_branch`, similarity `0.62` — remote GitHub branch creation vs local git branch creation).
- **Automatic on-demand deferral recommendation:** Defer `filesystem` (**16 tools, 32.0% of context** — saves **~3,391 tokens / ~$2.03 per 200-turn session** via BM25 tool search / `defer_loading`).

### B. DevOps Stack (`github` + `gitlab` + `slack` + `redis` + `sentry` + `postgres`)
- **Totals:** **6 servers | 49 tools | ~5,355 tokens** (~$3.21 / 200-turn uncached, ~$0.34 cached) | Score **3.56 / 5.00 (Tier B)**
- **Per-server token share:** `github` **58.4%** (3,129 tok) · `gitlab` **19.0%** (1,017 tok) · `slack` **14.6%** (780 tok) · `redis` **4.6%** (248 tok) · `sentry` **2.8%** (148 tok) · `postgres` **0.6%** (33 tok).
- **Cross-server collisions:** **8 exact duplicates (`sim = 1.00`)** (`create_branch`, `create_issue`, `create_or_update_file`, `create_repository`, `fork_repository`, `get_file_contents`, `push_files`, `search_repositories`) + **1 semantic overlap** (`gitlab::create_merge_request` ↔ `github::merge_pull_request`, similarity `0.52`).
- **Namespace-prefix simulation (`<server>_`):** Eliminates **8 → 0 exact duplicates**; combined score moves from **3.56 → 3.57 (Tier B)**. The duplicates are a routing hazard (an agent cannot tell which server a bare `create_issue` belongs to), not mainly a score penalty.

---

## 3. Highest-Signal Real Defects Discovered

1. **Multi-Server Name Collisions (`github` + `gitlab`, `VOL014` Error):** 8 exact duplicate tool names plus high-overlap GitHub PR siblings (`get_pull_request` ↔ `get_pull_request_files` at **0.79**, `get_pull_request` ↔ `get_pull_request_reviews` at **0.76**).
2. **Deep Nested Schema Catch (`google-maps`, `VOL009` Error):** Recursive JSON Schema walking uncovered undocumented nested coordinates that top-level-only linters miss: `maps_elevation` (`locations[].latitude`, `locations[].longitude`) and `maps_search_places` (`location.latitude`, `location.longitude`).
3. **Tautological Descriptions & Undocumented Parameters (`github` & `git`, `VOL002` + `VOL009`):** Official `github` has **5 tautological descriptions** and **10 tools missing parameter descriptions**; official 2026 `git` has **12 tools missing parameter descriptions**.
4. **Unbounded Collection Risks (`VOL018`) & Format Ambiguities (`VOL011`):** `maps_search_places`, `postgres::query`, `redis::list`, and `filesystem` directory listing tools expose no pagination/limit parameter or stated cap; `slack_add_reaction` leaves `timestamp` format unspecified.

---

## 4. Built-In Ranker Comparison (`mcp-vol compare-rankers`, 44 Queries Across 4 Official Servers)

Measured via `mcp-vol compare-rankers --tools benchmarks/catalogs/<srv>.json --suite benchmarks/evals/<srv>_eval.json --top-k 3`:

| Official Server | Eval Cases | `Bm25Index` / `Bm25Ranker` (Top-1 / R@3 / MRR / NDCG@3) | `HybridRanker` RRF (Top-1 / R@3 / MRR / NDCG@3) | `TfIdfRanker` (Top-1 / R@3 / MRR / NDCG@3) |
|---|---:|---|---|---|
| `filesystem` (16 tools) | 14 | **100.0%** / 100.0% / `1.0000` / **`1.0000`** | **100.0%** / 100.0% / `1.0000` / **`1.0000`** | **100.0%** / 100.0% / `1.0000` / **`1.0000`** |
| `slack` (8 tools) | 8 | **100.0%** / 100.0% / `1.0000` / **`1.0000`** | **100.0%** / 100.0% / `1.0000` / **`1.0000`** | **100.0%** / 100.0% / `1.0000` / **`1.0000`** |
| `github` (26 tools) | 12 | **100.0%** / 100.0% / `1.0000` / **`1.0000`** | 91.7% / 100.0% / `0.9583` / `0.9692` | 91.7% / 100.0% / `0.9444` / `0.9583` |
| `git` (14 tools) | 10 | **100.0%** / 100.0% / `1.0000` / **`1.0000`** | 90.0% / 100.0% / `0.9500` / `0.9631` | 90.0% / 100.0% / `0.9500` / `0.9631` |

> **Key takeaway:** On short, identifier-heavy MCP tool catalogs (`github`, `git`), field-weighted Okapi BM25 (`name > title > description > params`) with canonical verb/noun roots achieves **100.0% Top-1** and **1.0000 NDCG@3**, outperforming cosine TF-IDF and RRF fusion.
>
> **Limits:** the 44 queries were written by this project, and the verb/noun canonicalization was developed alongside them. Read these tables as a regression check for the built-in rankers, not as a general routing-accuracy claim; use `gen-eval --adversarial` or your own suite for your catalog.

---

## 5. 1,000-Tool Scale Latency (`Bm25Index` vs Stateless `Bm25Ranker`)

Measured in release mode via `cargo run --release -p mcp-vol --example bm25_scale_bench` (1,000 MCP tools, 1,018-term vocabulary, 100 queries, 100/100 Top-1 hits):

| Operation | Latency | Notes |
|---|---:|---|
| `Bm25Index::build` (1,000 tools) | **20.50 ms** | One-time build; precomputes exact BM25 posting weights |
| **`Bm25Index::search` (per query)** | **39.6 µs** | **>25,000 queries/sec** single-core; bit-identical ranking to `Bm25Ranker` |
| `Bm25Ranker::rank` (stateless, per query) | 19.64 ms | Re-tokenizes all 1,000 tools per query |
| **Speedup (`Bm25Index` vs stateless)** | **495.6× faster** | Directly usable for runtime `rmcp` tool search (`rmcp #1448`) |

---

## 6. Reproduce Locally

```bash
cargo build --release --bin mcp-vol

# 1. Audit all 16 official reference catalogs (24 rules)
for f in benchmarks/catalogs/*.json; do
  echo "=== $(basename "$f") ==="
  ./target/release/mcp-vol check "$f" --fail-on none --format text | head -n 2
done

# 2. Multi-server composition audit (DevOps stack: 8 exact duplicates!)
./target/release/mcp-vol compose \
  --server github=benchmarks/catalogs/github.json \
  --server gitlab=benchmarks/catalogs/gitlab.json \
  --server slack=benchmarks/catalogs/slack.json \
  --server redis=benchmarks/catalogs/redis.json \
  --server sentry=benchmarks/catalogs/sentry.json \
  --server postgres=benchmarks/catalogs/postgres.json \
  --format text

# 3. Side-by-side ranker comparison with NDCG@3 on official GitHub (26 tools)
./target/release/mcp-vol compare-rankers \
  --tools benchmarks/catalogs/github.json \
  --suite benchmarks/evals/github_eval.json \
  --top-k 3 --format markdown

# 4. Explain exactly why a query ranked specific tools
./target/release/mcp-vol explain \
  --tools benchmarks/catalogs/github.json \
  --query "create pull request review" --top-k 3 --format text

# 5. 1,000-tool Bm25Index microsecond latency benchmark
cargo run --release -p mcp-vol --example bm25_scale_bench

# 6. Live stdio self-audit (7 tools, 5.00/5.00 Tier A)
./target/release/mcp-vol check \
  --stdio "./target/release/mcp-vol mcp" \
  --fail-on info --format text
```
