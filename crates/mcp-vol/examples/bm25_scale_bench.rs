//! Reproducible 1,000-tool scale benchmark comparing pre-indexed [`Bm25Index`]
//! against stateless [`Bm25Ranker`] across 100 queries.
//!
//! Run in release mode for realistic numbers:
//! `cargo run --release -p mcp-vol --example bm25_scale_bench`
use std::time::Instant;

use mcp_vol::prelude::*;
use serde_json::{json, Map};

fn main() {
    const N_TOOLS: usize = 1_000;
    const N_QUERIES: usize = 100;

    let tools: Vec<ToolSpec> = (0..N_TOOLS)
        .map(|i| {
            let schema: Map<String, serde_json::Value> = json!({
                "type": "object",
                "properties": {
                    "cluster_id": {
                        "type": "string",
                        "description": format!("Target cluster_{i:04} identifier.")
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum rows returned."
                    }
                },
                "required": ["cluster_id"]
            })
            .as_object()
            .unwrap()
            .clone();
            ToolSpec::new(
                format!("service_{i:04}_fetch_metrics"),
                Some(format!(
                    "Fetches domain_{i:04} latency histograms and throughput counters for cluster_{i:04} and returns JSON."
                )),
                schema,
            )
        })
        .collect();
    let catalog = Catalog::new(tools);
    let queries: Vec<String> = (0..N_QUERIES)
        .map(|i| format!("cluster_{:04} latency histograms", i * 9))
        .collect();

    // 1) Build inverted index once
    let t_build = Instant::now();
    let index = Bm25Index::build(&catalog);
    let build_ms = t_build.elapsed().as_secs_f64() * 1_000.0;

    // 2) Benchmark 100 pre-indexed queries
    let t_idx = Instant::now();
    let mut hits = 0usize;
    for (i, q) in queries.iter().enumerate() {
        let top = index.search(q, 5);
        if top[0].tool_name == format!("service_{:04}_fetch_metrics", i * 9) {
            hits += 1;
        }
    }
    let idx_us_per_query = (t_idx.elapsed().as_secs_f64() * 1_000_000.0) / N_QUERIES as f64;

    // 3) Benchmark 100 stateless queries for comparison
    let stateless = Bm25Ranker::default();
    let t_stateless = Instant::now();
    for q in &queries {
        let _ = stateless.rank(q, &catalog, 5);
    }
    let stateless_ms_per_query = (t_stateless.elapsed().as_secs_f64() * 1_000.0) / N_QUERIES as f64;
    let speedup = (stateless_ms_per_query * 1_000.0) / idx_us_per_query.max(0.001);

    println!(
        "1,000-tool BM25 benchmark ({N_QUERIES} queries, {hits}/{N_QUERIES} Top-1 hits, vocab={} terms):",
        index.vocabulary_size()
    );
    println!("  Bm25Index::build   : {build_ms:.2} ms (one-time)");
    println!("  Bm25Index::search  : {idx_us_per_query:.1} us/query");
    println!("  Bm25Ranker::rank   : {stateless_ms_per_query:.2} ms/query");
    println!("  Query speedup      : {speedup:.1}x faster");
}
