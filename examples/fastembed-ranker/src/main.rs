//! Plugging a local embedding model into mcp-vol's `Ranker` trait.
//!
//! `mcp-vol` itself stays zero-LLM and dependency-light; this standalone example shows how to
//! benchmark a dense-embedding tool router (via [`fastembed`]) against the built-in BM25 index on
//! the exact same `EvalSuite`, using Top-1, Recall@k, MRR, and NDCG@k.
//!
//! ```bash
//! cd examples/fastembed-ranker
//! cargo run --release -- ../../benchmarks/catalogs/filesystem.json ../../benchmarks/evals/filesystem_eval.json
//! ```
//!
//! The first run downloads the ONNX Runtime and the `BAAI/bge-small-en-v1.5` model (~130 MB).

use std::collections::HashMap;
use std::error::Error;
use std::sync::Mutex;

use fastembed::{EmbeddingModel, TextEmbedding, TextInitOptions};
use mcp_vol::{compare_rankers, Bm25Index, Catalog, EvalSuite, RankedTool, Ranker, ToolSpec};

/// Dense-embedding ranker: cosine similarity between the query and each tool's metadata.
///
/// Tool vectors are computed once in [`EmbeddingRanker::build`], mirroring `Bm25Index::build`.
struct EmbeddingRanker {
    // `TextEmbedding::embed` needs `&mut self`; `Ranker` requires `Send + Sync` and `&self`.
    model: Mutex<TextEmbedding>,
    tool_vectors: HashMap<String, Vec<f32>>,
}

impl EmbeddingRanker {
    fn build(mut model: TextEmbedding, catalog: &Catalog) -> Result<Self, Box<dyn Error>> {
        let names: Vec<String> = catalog.tools().iter().map(|t| t.name.clone()).collect();
        let docs: Vec<String> = catalog.tools().iter().map(tool_document).collect();
        let vectors = model.embed(docs, None)?;
        let tool_vectors = names
            .into_iter()
            .zip(vectors.into_iter().map(normalize))
            .collect();
        Ok(Self {
            model: Mutex::new(model),
            tool_vectors,
        })
    }
}

impl Ranker for EmbeddingRanker {
    fn rank(&self, query: &str, catalog: &Catalog, top_k: usize) -> Vec<RankedTool> {
        // bge models expect this instruction prefix on queries (not on documents).
        let prompt = format!("Represent this sentence for searching relevant passages: {query}");
        let Ok(mut model) = self.model.lock() else {
            return Vec::new();
        };
        let Ok(mut out) = model.embed(vec![prompt], None) else {
            return Vec::new();
        };
        drop(model);
        let query_vec = normalize(out.remove(0));

        let mut ranked: Vec<RankedTool> = catalog
            .tools()
            .iter()
            .filter_map(|t| {
                let v = self.tool_vectors.get(&t.name)?;
                Some(RankedTool {
                    tool_name: t.name.clone(),
                    score: dot(&query_vec, v),
                })
            })
            .collect();
        // Deterministic order: score desc, then name asc.
        ranked.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.tool_name.cmp(&b.tool_name))
        });
        ranked.truncate(top_k);
        ranked
    }
}

/// Reciprocal Rank Fusion of two rankers (BM25 for exact keywords + embeddings for paraphrases).
struct RrfFusion<'a> {
    legs: [&'a dyn Ranker; 2],
    k: f32,
}

impl Ranker for RrfFusion<'_> {
    fn rank(&self, query: &str, catalog: &Catalog, top_k: usize) -> Vec<RankedTool> {
        let depth = catalog.len().max(top_k);
        let mut fused: HashMap<String, f32> = HashMap::new();
        for leg in self.legs {
            for (rank, hit) in leg.rank(query, catalog, depth).into_iter().enumerate() {
                *fused.entry(hit.tool_name).or_insert(0.0) += 1.0 / (self.k + rank as f32 + 1.0);
            }
        }
        let mut ranked: Vec<RankedTool> = fused
            .into_iter()
            .map(|(tool_name, score)| RankedTool { tool_name, score })
            .collect();
        ranked.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.tool_name.cmp(&b.tool_name))
        });
        ranked.truncate(top_k);
        ranked
    }
}

/// Text the embedding model sees for one tool: humanized name, title, description, parameters.
fn tool_document(tool: &ToolSpec) -> String {
    let mut parts = vec![tool.name.replace(['_', '-'], " ")];
    parts.extend(tool.title.clone());
    parts.extend(tool.description.clone());
    let params = tool.parameter_names().join(", ");
    if !params.is_empty() {
        parts.push(format!("Parameters: {params}"));
    }
    parts.join(". ")
}

fn normalize(mut v: Vec<f32>) -> Vec<f32> {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        v.iter_mut().for_each(|x| *x /= norm);
    }
    v
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let catalog_path = args
        .next()
        .unwrap_or_else(|| "../../benchmarks/catalogs/filesystem.json".into());
    let suite_path = args.next();

    let catalog = Catalog::from_mcp_json(&std::fs::read_to_string(&catalog_path)?)?;
    let suite = match suite_path {
        Some(p) => EvalSuite::from_json(&std::fs::read_to_string(p)?)?,
        // No hand-written suite: use mcp-vol's deterministic paraphrase stress cases.
        None => EvalSuite::generate_adversarial(&catalog),
    };

    let model = TextEmbedding::try_new(
        TextInitOptions::new(EmbeddingModel::BGESmallENV15).with_show_download_progress(true),
    )?;
    let embeddings = EmbeddingRanker::build(model, &catalog)?;
    let bm25 = Bm25Index::build(&catalog);
    let fused = RrfFusion {
        legs: [&bm25, &embeddings],
        k: 60.0,
    };

    let comparison = compare_rankers(
        &suite,
        &catalog,
        &[
            ("bm25_index", &bm25),
            ("fastembed_bge_small", &embeddings),
            ("rrf_bm25_fastembed", &fused),
        ],
        3,
    );
    println!("{}", comparison.to_markdown());
    Ok(())
}
