mod badge;
mod http_client;
mod mcp_server;
mod pagination;
mod stdio_client;
mod untrusted_text;
mod write_back;

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand, ValueEnum};
use mcp_vol::{
    all_rules, apply_patches, compare_rankers, compose_catalogs, diff_reports, explain_query,
    json_schema_for, parse_mcp_client_config, scan_path, suggest_patches, AuditConfig, AuditReport,
    Auditor, Bm25Index, Bm25Ranker, Catalog, EvalSuite, HybridRanker, PatchConfidence, Ranker,
    SchemaTarget, Severity, TfIdfRanker,
};
use serde_json::json;

#[derive(Debug, Parser)]
#[command(
    name = "mcp-vol",
    version,
    about = "Zero-LLM, deterministic MCP tool auditor (VOL001-VOL024), static source scanner, multi-server composer, RFC 6902 auto-fixer, and BM25/hybrid eval harness for AI agents."
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,

    /// Extra request header for `--http` sources, e.g. `--header "X-Api-Key: ..."` (repeatable).
    #[arg(long = "header", global = true, value_name = "NAME: VALUE")]
    headers: Vec<String>,

    /// Send `Authorization: Bearer <token>` on `--http`, reading the token from this environment variable
    /// (keeps secrets out of shell history and process lists).
    #[arg(long = "bearer-token-env", global = true, value_name = "ENV_VAR")]
    bearer_token_env: Option<String>,

    /// Extra PEM CA bundle to trust for `--http https://...` (requires the `https` feature).
    #[arg(long = "ca-cert", global = true, value_name = "PEM_FILE")]
    ca_cert: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Audit an MCP tool catalog from a JSON file, stdin (`-`), live `--stdio`, or local `--http`.
    Check {
        /// Path to a JSON file containing MCP tools (`-` for stdin). Omit when using `--stdio`/`--http`.
        file: Option<PathBuf>,

        /// Spawn a live MCP server command over stdio and inspect its `tools/list` output.
        #[arg(long)]
        stdio: Option<String>,

        /// Inspect a Streamable HTTP MCP server (`http://127.0.0.1:<port>/mcp`; `https://` with the `https` feature).
        #[arg(long)]
        http: Option<String>,

        /// Wall-clock timeout in seconds for `--stdio` or `--http` inspection.
        #[arg(long, default_value_t = stdio_client::DEFAULT_STDIO_TIMEOUT_SECS)]
        timeout_secs: u64,

        /// Optional JSON config file path (auto-loads `.mcp-vol.json` in CWD if present).
        #[arg(long)]
        config: Option<PathBuf>,

        /// Output format (defaults to `json` for AI agents and CI pipelines).
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,

        /// Emit minified single-line JSON (saves ~30-50% agent context tokens).
        #[arg(long)]
        compact: bool,

        /// Cap the number of findings returned (retains highest-severity findings first; keeps full summary totals).
        #[arg(long)]
        max_findings: Option<usize>,

        /// Minimum finding severity that triggers a non-zero exit code.
        #[arg(long, value_enum)]
        fail_on: Option<FailOnArg>,

        /// Composite similarity cutoff for VOL014 collision errors (0.0-1.0).
        #[arg(long)]
        collision_threshold: Option<f32>,

        /// Per-tool description token budget threshold for VOL012.
        #[arg(long)]
        max_tool_tokens: Option<usize>,

        /// Full catalog serialized token budget threshold for VOL012.
        #[arg(long)]
        max_catalog_tokens: Option<usize>,

        /// Disable specific rule IDs (repeatable, e.g., `--disable VOL013`).
        #[arg(long = "disable")]
        disabled_rules: Vec<String>,

        /// Pass even when the catalog has no tools (by default an empty catalog exits 2, because
        /// it would otherwise score a perfect 5.00 and pass CI without auditing anything).
        #[arg(long)]
        allow_empty: bool,
    },

    /// Statically scan Rust (`rmcp`), TypeScript, Python, and Go (`mcp-go` / go-sdk) source files for MCP tools without compiling or running the server.
    Scan {
        /// Source file or directory path to scan recursively.
        #[arg(default_value = ".")]
        path: PathBuf,

        /// Optional JSON config file path (auto-loads `.mcp-vol.json` in CWD if present).
        #[arg(long)]
        config: Option<PathBuf>,

        /// Output format (defaults to `json`; `sarif` emits inline `file:line:col` PR annotations).
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,

        /// Emit the raw `SourceScanReport` JSON (discovered tools + locations) instead of running the audit.
        #[arg(long)]
        emit_catalog: bool,

        /// Emit minified single-line JSON for token-constrained AI agents.
        #[arg(long)]
        compact: bool,

        /// Cap the number of findings returned.
        #[arg(long)]
        max_findings: Option<usize>,

        /// Minimum finding severity that triggers exit code 1.
        #[arg(long, value_enum)]
        fail_on: Option<FailOnArg>,

        /// Pass even when no MCP tools are found (by default an empty scan exits 2, because a
        /// wrong path or an unsupported registration pattern would otherwise pass CI silently).
        #[arg(long)]
        allow_empty: bool,
    },

    /// Audit a composed multi-server agent stack for per-server token share, cross-server duplicates, and deferral candidates.
    Compose {
        /// Named server catalog inputs (`name=path.json` or `name=stdio:<cmd>` or `name=http://...`). Repeatable.
        #[arg(long = "server")]
        servers: Vec<String>,

        /// Path to a client MCP config (`claude_desktop_config.json`, `.mcp.json`, `.cursor/mcp.json`).
        /// Every server's `command` is started as a local process with this shell's environment,
        /// exactly like your MCP client would: only pass configs you trust (not one from a freshly
        /// cloned repository you have not read).
        /// Only `command`/`args`/`url` are used; per-server `env`, `cwd`, and `headers` are not
        /// applied (servers inherit this shell's environment) and `"disabled": true` servers are skipped.
        #[arg(long)]
        mcp_config: Option<PathBuf>,

        /// Wall-clock timeout in seconds when connecting to live stdio/HTTP servers.
        #[arg(long, default_value_t = stdio_client::DEFAULT_STDIO_TIMEOUT_SECS)]
        timeout_secs: u64,

        /// Optional JSON config file path (auto-loads `.mcp-vol.json` in CWD if present).
        #[arg(long)]
        config: Option<PathBuf>,

        /// Output format (`json`, `text`, or `markdown`).
        #[arg(long, value_enum, default_value_t = EvalFormat::Json)]
        format: EvalFormat,

        /// Emit minified single-line JSON.
        #[arg(long)]
        compact: bool,

        /// Exit with code 1 if any exact duplicate tool names collide across distinct servers.
        #[arg(long)]
        fail_on_duplicates: bool,
    },

    /// Generate a prioritized, worst-tool-first repair plan for AI coding agents.
    Plan {
        /// Path to a JSON file containing MCP tools (`-` for stdin). Omit when using `--stdio`/`--http`.
        file: Option<PathBuf>,

        /// Spawn a live MCP server command over stdio.
        #[arg(long)]
        stdio: Option<String>,

        /// Inspect a Streamable HTTP MCP server (`http://127.0.0.1:<port>/mcp`; `https://` with the `https` feature).
        #[arg(long)]
        http: Option<String>,

        /// Wall-clock timeout in seconds for `--stdio` or `--http` inspection.
        #[arg(long, default_value_t = stdio_client::DEFAULT_STDIO_TIMEOUT_SECS)]
        timeout_secs: u64,

        /// Optional JSON config file path (auto-loads `.mcp-vol.json` in CWD if present).
        #[arg(long)]
        config: Option<PathBuf>,

        /// Output format (`json` or `markdown`).
        #[arg(long, value_enum, default_value_t = PlanFormat::Markdown)]
        format: PlanFormat,
    },

    /// Emit deterministic RFC 6902 JSON Patch suggestions for mechanically fixable findings.
    Patch {
        /// Path to a JSON file containing MCP tools (`-` for stdin). Omit when using `--stdio`/`--http`.
        file: Option<PathBuf>,

        /// Spawn a live MCP server command over stdio.
        #[arg(long)]
        stdio: Option<String>,

        /// Inspect a Streamable HTTP MCP server (`http://127.0.0.1:<port>/mcp`; `https://` with the `https` feature).
        #[arg(long)]
        http: Option<String>,

        /// Wall-clock timeout in seconds for `--stdio` or `--http` inspection.
        #[arg(long, default_value_t = stdio_client::DEFAULT_STDIO_TIMEOUT_SECS)]
        timeout_secs: u64,

        /// Optional JSON config file path (auto-loads `.mcp-vol.json` in CWD if present).
        #[arg(long)]
        config: Option<PathBuf>,

        /// Emit minified single-line JSON for token-constrained AI agents.
        #[arg(long)]
        compact: bool,
    },

    /// Deterministically apply mechanical RFC 6902 patches and verify before/after score lift.
    Fix {
        /// Path to a JSON file containing MCP tools (`-` for stdin). Omit when using `--stdio`/`--http`.
        file: Option<PathBuf>,

        /// Spawn a live MCP server command over stdio.
        #[arg(long)]
        stdio: Option<String>,

        /// Inspect a Streamable HTTP MCP server (`http://127.0.0.1:<port>/mcp`; `https://` with the `https` feature).
        #[arg(long)]
        http: Option<String>,

        /// Wall-clock timeout in seconds for `--stdio` or `--http` inspection.
        #[arg(long, default_value_t = stdio_client::DEFAULT_STDIO_TIMEOUT_SECS)]
        timeout_secs: u64,

        /// Optional JSON config file path (auto-loads `.mcp-vol.json` in CWD if present).
        #[arg(long)]
        config: Option<PathBuf>,

        /// Minimum patch confidence to apply (`high` = safe contradictions/stubs/schema bugs; `medium` = also infer annotations/names/limits).
        #[arg(long, value_enum, default_value_t = ConfidenceArg::High)]
        min_confidence: ConfidenceArg,

        /// Write the fixed tools back into the input JSON file, keeping its structure and formatting; the file is re-read and must audit as reported.
        #[arg(long)]
        write: bool,

        /// Emit minified single-line JSON for token-constrained AI agents.
        #[arg(long)]
        compact: bool,
    },

    /// Synthesize a deterministic zero-LLM starter (or `--adversarial` sibling-disambiguation) EvalSuite JSON.
    GenEval {
        /// Path to a JSON file containing MCP tools (`-` for stdin). Omit when using `--stdio`/`--http`.
        file: Option<PathBuf>,

        /// Spawn a live MCP server command over stdio.
        #[arg(long)]
        stdio: Option<String>,

        /// Inspect a Streamable HTTP MCP server (`http://127.0.0.1:<port>/mcp`; `https://` with the `https` feature).
        #[arg(long)]
        http: Option<String>,

        /// Wall-clock timeout in seconds for `--stdio` or `--http` inspection.
        #[arg(long, default_value_t = stdio_client::DEFAULT_STDIO_TIMEOUT_SECS)]
        timeout_secs: u64,

        /// Generate hard sibling-disambiguation queries targeting overlapping pairs instead of baseline coverage queries.
        #[arg(long)]
        adversarial: bool,

        /// Emit minified single-line JSON for token-constrained AI agents.
        #[arg(long)]
        compact: bool,
    },

    /// Evaluate query-to-tool selection accuracy (Top-1, Recall@k, MRR, NDCG@k, confusion matrix).
    Eval {
        /// Path to MCP tools JSON file (omit when using `--stdio`/`--http`).
        #[arg(long)]
        tools: Option<PathBuf>,

        /// Spawn a live MCP server over stdio to obtain the tool catalog.
        #[arg(long)]
        stdio: Option<String>,

        /// Inspect a Streamable HTTP MCP server (`http://127.0.0.1:<port>/mcp`; `https://` with the `https` feature).
        #[arg(long)]
        http: Option<String>,

        /// Wall-clock timeout in seconds for `--stdio` or `--http` inspection.
        #[arg(long, default_value_t = stdio_client::DEFAULT_STDIO_TIMEOUT_SECS)]
        timeout_secs: u64,

        /// Path to the query-to-expected-tool evaluation suite JSON file.
        #[arg(long)]
        suite: PathBuf,

        /// Built-in deterministic ranker algorithm (`bm25`, `tfidf`, or `hybrid` RRF).
        #[arg(long, value_enum, default_value_t = RankerChoice::Bm25)]
        ranker: RankerChoice,

        /// Number of top ranked tools to inspect for Recall@k and failure diagnostics.
        #[arg(long, default_value_t = 3)]
        top_k: usize,

        /// Fail with exit code 1 if Top-1 accuracy is strictly below this threshold (0.0-1.0).
        #[arg(long)]
        min_top1: Option<f32>,

        /// Fail with exit code 1 if Recall@k is strictly below this threshold (0.0-1.0).
        #[arg(long)]
        min_recall: Option<f32>,

        /// Output format (`json`, `text`, or `markdown`).
        #[arg(long, value_enum, default_value_t = EvalFormat::Json)]
        format: EvalFormat,
    },

    /// Explain term-by-term and field-by-field why BM25 ranked specific tools for a query.
    Explain {
        /// Path to MCP tools JSON file (omit when using `--stdio`/`--http`).
        #[arg(long)]
        tools: Option<PathBuf>,

        /// Spawn a live MCP server over stdio.
        #[arg(long)]
        stdio: Option<String>,

        /// Inspect a Streamable HTTP MCP server (`http://127.0.0.1:<port>/mcp`; `https://` with the `https` feature).
        #[arg(long)]
        http: Option<String>,

        /// Wall-clock timeout in seconds for `--stdio` or `--http` inspection.
        #[arg(long, default_value_t = stdio_client::DEFAULT_STDIO_TIMEOUT_SECS)]
        timeout_secs: u64,

        /// Natural-language query to trace through BM25 ranking.
        #[arg(long)]
        query: String,

        /// Number of top candidates to explain.
        #[arg(long, default_value_t = 5)]
        top_k: usize,

        /// Output format (`json` or `text`).
        #[arg(long, value_enum, default_value_t = RulesFormat::Json)]
        format: RulesFormat,

        /// Emit minified single-line JSON.
        #[arg(long)]
        compact: bool,
    },

    /// Benchmark `bm25`, `tfidf`, and `hybrid` rankers side-by-side on the same eval suite.
    CompareRankers {
        /// Path to MCP tools JSON file (omit when using `--stdio`/`--http`).
        #[arg(long)]
        tools: Option<PathBuf>,

        /// Spawn a live MCP server over stdio.
        #[arg(long)]
        stdio: Option<String>,

        /// Inspect a Streamable HTTP MCP server (`http://127.0.0.1:<port>/mcp`; `https://` with the `https` feature).
        #[arg(long)]
        http: Option<String>,

        /// Wall-clock timeout in seconds for `--stdio` or `--http` inspection.
        #[arg(long, default_value_t = stdio_client::DEFAULT_STDIO_TIMEOUT_SECS)]
        timeout_secs: u64,

        /// Path to the query-to-expected-tool evaluation suite JSON file.
        #[arg(long)]
        suite: PathBuf,

        /// Number of top ranked tools to evaluate for Recall@k and NDCG@k.
        #[arg(long, default_value_t = 3)]
        top_k: usize,

        /// Output format (`json`, `text`, or `markdown`).
        #[arg(long, value_enum, default_value_t = EvalFormat::Json)]
        format: EvalFormat,

        /// Emit minified single-line JSON.
        #[arg(long)]
        compact: bool,
    },

    /// Compare two `mcp-vol check --format json` reports for quality regressions and cache-busting drift.
    Diff {
        /// Baseline audit report JSON path.
        baseline: PathBuf,

        /// Current audit report JSON path.
        current: PathBuf,

        /// Output format (`json`, `text`, or `markdown`).
        #[arg(long, value_enum, default_value_t = EvalFormat::Json)]
        format: EvalFormat,

        /// Exit with code 1 if quality score dropped or new errors were introduced.
        #[arg(long)]
        fail_on_regression: bool,

        /// Exit with code 1 if any tool was added, removed, or changed its wire definition
        /// (name, description, schemas, annotations) since the baseline, even when the score
        /// stayed the same. Pins an approved tool surface in CI, so a silent change (a
        /// "rug pull") needs a reviewed baseline update.
        #[arg(long)]
        fail_on_drift: bool,
    },

    /// Scaffold `.mcp-vol.json` (and optional Rust `rmcp` CI gate test) in a repository.
    Init {
        /// Target repository directory (defaults to current working directory).
        #[arg(long, default_value = ".")]
        dir: PathBuf,

        /// Also create a starter Rust `rmcp` test gate (`tests/mcp_vol_gate.rs`).
        #[arg(long)]
        rmcp: bool,

        /// Overwrite existing scaffold files if present.
        #[arg(long)]
        force: bool,
    },

    /// Print Draft 2020-12 JSON Schema for any `mcp-vol` report or `.mcp-vol.json` config.
    Schema {
        /// Target schema (`audit`, `eval`, `diff`, `plan`, `patch`, `apply`, `compose`, `scan`, `compare`, or `config`).
        #[arg(value_enum, default_value_t = SchemaArg::Audit)]
        target: SchemaArg,
    },

    /// List all 24 built-in deterministic VOL001-VOL024 audit rules.
    Rules {
        /// Output format (`json` or `text`).
        #[arg(long, value_enum, default_value_t = RulesFormat::Json)]
        format: RulesFormat,
    },

    /// Print a README badge for the audit score (shields.io Markdown, shields endpoint JSON, or a self-contained SVG).
    Badge {
        /// Path to a JSON tools catalog (`-` for stdin). Omit when using `--stdio`, `--http`, `--scan`, or `--report`.
        file: Option<PathBuf>,

        /// Spawn a live MCP server command over stdio and audit its `tools/list` output.
        #[arg(long)]
        stdio: Option<String>,

        /// Audit a Streamable HTTP MCP server (`http://127.0.0.1:<port>/mcp`; `https://` with the `https` feature).
        #[arg(long)]
        http: Option<String>,

        /// Statically scan a source file or directory instead of reading a catalog.
        #[arg(long)]
        scan: Option<PathBuf>,

        /// Reuse an existing `mcp-vol check --format json` (or `scan`) report instead of auditing again.
        #[arg(long)]
        report: Option<PathBuf>,

        /// Wall-clock timeout in seconds for `--stdio` or `--http` inspection.
        #[arg(long, default_value_t = stdio_client::DEFAULT_STDIO_TIMEOUT_SECS)]
        timeout_secs: u64,

        /// Optional JSON config file path (auto-loads `.mcp-vol.json` in CWD if present).
        #[arg(long)]
        config: Option<PathBuf>,

        /// `markdown` (shields.io image link for a README), `json` (shields endpoint document), or `svg` (no external service).
        #[arg(long, value_enum, default_value_t = BadgeFormat::Markdown)]
        format: BadgeFormat,

        /// Left-hand badge text.
        #[arg(long, default_value = "mcp-vol")]
        label: String,

        /// Link target of the Markdown badge (e.g. your own CI run or report).
        #[arg(long, default_value = badge::DEFAULT_LINK)]
        link: String,
    },

    /// Run `mcp-vol` as a stdio MCP server exposing 7 self-audited tools for AI coding agents.
    Mcp,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum BadgeFormat {
    Markdown,
    Json,
    Svg,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum OutputFormat {
    Json,
    Text,
    Markdown,
    Sarif,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum EvalFormat {
    Json,
    Text,
    Markdown,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum PlanFormat {
    Json,
    Markdown,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum RulesFormat {
    Json,
    Text,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum RankerChoice {
    Bm25,
    Tfidf,
    Hybrid,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum SchemaArg {
    Audit,
    Eval,
    Diff,
    Plan,
    Patch,
    Apply,
    Compose,
    Scan,
    Compare,
    Config,
}

impl From<SchemaArg> for SchemaTarget {
    fn from(arg: SchemaArg) -> Self {
        match arg {
            SchemaArg::Audit => SchemaTarget::AuditReport,
            SchemaArg::Eval => SchemaTarget::EvalReport,
            SchemaArg::Diff => SchemaTarget::AuditDiff,
            SchemaArg::Plan => SchemaTarget::RepairPlan,
            SchemaArg::Patch => SchemaTarget::PatchSet,
            SchemaArg::Apply => SchemaTarget::ApplyReport,
            SchemaArg::Compose => SchemaTarget::ComposeReport,
            SchemaArg::Scan => SchemaTarget::SourceScanReport,
            SchemaArg::Compare => SchemaTarget::RankerComparison,
            SchemaArg::Config => SchemaTarget::AuditConfig,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum FailOnArg {
    Error,
    Warn,
    Info,
    None,
}

impl From<FailOnArg> for Option<Severity> {
    fn from(arg: FailOnArg) -> Self {
        match arg {
            FailOnArg::Error => Some(Severity::Error),
            FailOnArg::Warn => Some(Severity::Warn),
            FailOnArg::Info => Some(Severity::Info),
            FailOnArg::None => None,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ConfidenceArg {
    High,
    Medium,
}

impl From<ConfidenceArg> for PatchConfidence {
    fn from(arg: ConfidenceArg) -> Self {
        match arg {
            ConfidenceArg::High => PatchConfidence::High,
            ConfidenceArg::Medium => PatchConfidence::Medium,
        }
    }
}

struct CliErr {
    code: &'static str,
    message: String,
    hint: &'static str,
}

impl CliErr {
    fn new(code: &'static str, message: impl Into<String>, hint: &'static str) -> Self {
        Self {
            code,
            message: message.into(),
            hint,
        }
    }
}

/// `println!` that exits quietly when stdout is closed early (e.g. `mcp-vol check ... | head`).
///
/// `println!` panics on `EPIPE`. Exit status 141 matches what a shell reports for a process
/// killed by `SIGPIPE`, so `set -o pipefail` scripts still see the pipeline as interrupted.
macro_rules! outln {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let mut stdout = std::io::stdout().lock();
        if let Err(e) = writeln!(stdout, $($arg)*).and_then(|()| stdout.flush()) {
            if e.kind() == std::io::ErrorKind::BrokenPipe {
                std::process::exit(141);
            }
            panic!("failed printing to stdout: {e}");
        }
    }};
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let json_errors = matches!(
        cli.command,
        Commands::Check {
            format: OutputFormat::Json,
            ..
        } | Commands::Scan {
            format: OutputFormat::Json,
            ..
        } | Commands::Compose {
            format: EvalFormat::Json,
            ..
        } | Commands::Patch { .. }
            | Commands::Fix { .. }
            | Commands::GenEval { .. }
            | Commands::Eval {
                format: EvalFormat::Json,
                ..
            }
            | Commands::Explain {
                format: RulesFormat::Json,
                ..
            }
            | Commands::CompareRankers {
                format: EvalFormat::Json,
                ..
            }
            | Commands::Diff {
                format: EvalFormat::Json,
                ..
            }
            | Commands::Plan {
                format: PlanFormat::Json,
                ..
            }
            | Commands::Init { .. }
            | Commands::Schema { .. }
            | Commands::Badge {
                format: BadgeFormat::Json,
                ..
            }
    );

    match run(cli) {
        Ok(code) => code,
        Err(err) => {
            if json_errors {
                let payload = json!({
                    "error": {
                        "code": err.code,
                        "message": err.message,
                        "hint": err.hint
                    }
                });
                eprintln!("{payload}");
            } else {
                eprintln!("error [{}]: {}\nhint: {}", err.code, err.message, err.hint);
            }
            ExitCode::from(2)
        }
    }
}

/// Hint for a server that fails to start from `--mcp-config`.
const MCP_CONFIG_LAUNCH_HINT: &str = "`--mcp-config` applies only `command`/`args`/`url`: per-server `env`, `cwd`, and `headers` are not read, so export required variables (API keys) in this shell first, or audit the server alone with `--server name=stdio:<cmd>`.";

fn configure_http(cli: &Cli) -> Result<(), CliErr> {
    let invalid = |e: String| {
        CliErr::new(
            "INVALID_ARGS",
            e,
            "Use `--header \"Name: value\"` and `--bearer-token-env VAR` with a set, non-empty variable.",
        )
    };
    let mut headers = Vec::with_capacity(cli.headers.len() + 1);
    for raw in &cli.headers {
        headers.push(http_client::parse_header(raw).map_err(invalid)?);
    }
    if let Some(var) = &cli.bearer_token_env {
        headers.push(http_client::bearer_header_from_env(var).map_err(invalid)?);
    }
    if cli.ca_cert.is_some() && !cfg!(feature = "https") {
        return Err(CliErr::new(
            "INVALID_ARGS",
            "`--ca-cert` needs the opt-in `https` feature",
            "Install with `cargo install mcp-vol-cli --features https`.",
        ));
    }
    http_client::set_http_options(http_client::HttpOptions {
        headers,
        ca_cert: cli.ca_cert.clone(),
    });
    Ok(())
}

fn run(cli: Cli) -> Result<ExitCode, CliErr> {
    configure_http(&cli)?;
    match cli.command {
        Commands::Check {
            file,
            stdio,
            http,
            timeout_secs,
            config,
            format,
            compact,
            max_findings,
            fail_on,
            collision_threshold,
            max_tool_tokens,
            max_catalog_tokens,
            disabled_rules,
            allow_empty,
        } => {
            if let Some(t) = collision_threshold {
                validate_threshold("--collision-threshold", t).map_err(|e| {
                    CliErr::new(
                        "INVALID_ARGS",
                        e,
                        "Similarity thresholds are fractions between 0.0 and 1.0 (default 0.72).",
                    )
                })?;
            }
            let mut cfg = load_config(config.as_deref())?;
            let catalog = load_catalog(
                file.as_ref(),
                stdio.as_deref(),
                http.as_deref(),
                Duration::from_secs(timeout_secs.max(1)),
            )?;
            if catalog.is_empty() && !allow_empty {
                return Err(CliErr::new(
                    "NO_TOOLS_FOUND",
                    "the catalog contains no MCP tools, so there is nothing to audit",
                    "Check that the file or server is the one that registers your tools, or pass `--allow-empty` if an empty catalog is expected.",
                ));
            }
            if let Some(f) = fail_on {
                cfg.fail_on = f.into();
            }
            if let Some(t) = collision_threshold {
                cfg.collision_threshold = t;
            }
            if let Some(m) = max_tool_tokens {
                cfg.max_tool_tokens = m;
            }
            if let Some(m) = max_catalog_tokens {
                cfg.max_catalog_tokens = m;
            }
            if !disabled_rules.is_empty() {
                let rules = all_rules();
                let codes: Vec<&str> = rules.iter().map(|r| r.code.as_str()).collect();
                for code in &disabled_rules {
                    if let Some(warning) = unknown_rule_warning("`--disable` value", code, &codes) {
                        eprintln!("warning: {warning}");
                    }
                }
            }
            cfg.disabled_rules.extend(disabled_rules);

            render_audit_and_exit(&catalog, cfg, format, compact, max_findings)
        }

        Commands::Scan {
            path,
            config,
            format,
            emit_catalog,
            compact,
            max_findings,
            fail_on,
            allow_empty,
        } => {
            let scan_report = scan_path(&path).map_err(|e| {
                CliErr::new(
                    "SCAN_IO_ERROR",
                    format!("failed to scan '{}': {e}", path.display()),
                    "Verify the target file or directory path exists and is readable.",
                )
            })?;
            for issue in &scan_report.syntax_issues {
                eprintln!(
                    "warning: {}:{}:{}: {}; this file would not compile or run as written, so tools read from it may be missing or wrong",
                    issue.file, issue.line, issue.column, issue.message
                );
            }

            if emit_catalog {
                let out = if compact {
                    scan_report.to_json_compact()
                } else {
                    scan_report.to_json_pretty()
                }
                .map_err(|e| {
                    CliErr::new(
                        "SERIALIZE_ERROR",
                        e.to_string(),
                        "SourceScanReport serialization failed.",
                    )
                })?;
                outln!("{out}");
                return Ok(ExitCode::SUCCESS);
            }

            let catalog = scan_report.to_catalog();
            if catalog.is_empty() && !allow_empty {
                return Err(CliErr::new(
                    "NO_TOOLS_FOUND",
                    format!(
                        "no MCP tool definitions found in '{}' ({} source file(s) scanned)",
                        path.display(),
                        scan_report.files_scanned
                    ),
                    "Point `scan` at the directory that registers your tools, audit the live server with `mcp-vol check --stdio \"<cmd>\"`, or pass `--allow-empty` if an empty result is expected.",
                ));
            }
            let mut cfg = load_config(config.as_deref())?;
            if let Some(f) = fail_on {
                cfg.fail_on = f.into();
            }
            render_audit_and_exit(&catalog, cfg, format, compact, max_findings)
        }

        Commands::Compose {
            servers,
            mcp_config,
            timeout_secs,
            config,
            format,
            compact,
            fail_on_duplicates,
        } => {
            let timeout = Duration::from_secs(timeout_secs.max(1));
            let mut loaded_servers: Vec<(String, Catalog)> = Vec::new();

            let mut specs = Vec::with_capacity(servers.len());
            for spec in &servers {
                specs.push(spec.split_once('=').ok_or_else(|| {
                    CliErr::new(
                        "INVALID_ARGS",
                        format!("invalid `--server` entry '{spec}'"),
                        "Expected `name=path.json`, `name=stdio:<cmd>`, or `name=http://host:port/mcp`.",
                    )
                })?);
            }
            let launches = match &mcp_config {
                Some(cfg_path) => {
                    let raw = fs::read_to_string(cfg_path).map_err(|e| {
                        CliErr::new(
                            "IO_ERROR",
                            format!("failed to read MCP config '{}': {e}", cfg_path.display()),
                            "Pass a valid `claude_desktop_config.json`, `.mcp.json`, or `.cursor/mcp.json` path.",
                        )
                    })?;
                    parse_mcp_client_config(&raw).map_err(|e| {
                        CliErr::new(
                            "INVALID_MCP_CONFIG",
                            e.to_string(),
                            "Config must contain a top-level `mcpServers` or `servers` object.",
                        )
                    })?
                }
                None => Vec::new(),
            };

            // `--header` / `--bearer-token-env` are global: with several HTTP origins in one
            // stack, a token meant for one server would be sent to all of them.
            if !cli.headers.is_empty() || cli.bearer_token_env.is_some() {
                let urls = specs
                    .iter()
                    .map(|(_, source)| *source)
                    .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
                    .chain(launches.iter().filter_map(|l| {
                        l.stdio_command
                            .is_none()
                            .then_some(l.url.as_deref())
                            .flatten()
                    }));
                let mut origins = std::collections::BTreeSet::new();
                for url in urls {
                    if let Ok(origin) = http_client::url_origin(url) {
                        origins.insert(origin);
                    }
                }
                if origins.len() > 1 {
                    return Err(CliErr::new(
                        "INVALID_ARGS",
                        format!(
                            "`--header` / `--bearer-token-env` would be sent to {} different HTTP servers ({})",
                            origins.len(),
                            origins.into_iter().collect::<Vec<_>>().join(", ")
                        ),
                        "Request headers apply to every `--http` server, so they are only allowed when all HTTP servers in the stack share one origin. Audit each authenticated server separately with `mcp-vol check --http <url>`, or compose saved `tools/list` JSON files instead.",
                    ));
                }
            }

            for (name, source) in specs {
                let cat = if let Some(cmd) = source.strip_prefix("stdio:") {
                    load_catalog(None, Some(cmd), None, timeout)
                } else if source.starts_with("http://") || source.starts_with("https://") {
                    load_catalog(None, None, Some(source), timeout)
                } else {
                    let p = PathBuf::from(source);
                    load_catalog(Some(&p), None, None, timeout)
                }
                .map_err(|e| CliErr {
                    message: format!("server '{name}': {}", e.message),
                    ..e
                })?;
                loaded_servers.push((name.to_string(), cat));
            }

            if let Some(cfg_path) = mcp_config {
                for launch in launches {
                    let cat = if let Some(cmd) = launch.stdio_command.as_deref() {
                        load_catalog(None, Some(cmd), None, timeout)
                    } else if let Some(url) = launch.url.as_deref() {
                        load_catalog(None, None, Some(url), timeout)
                    } else {
                        continue;
                    };
                    // Name the server, and say what the config's launch block lacks here.
                    let cat = cat.map_err(|e| CliErr {
                        message: format!(
                            "server '{}' from '{}': {}",
                            launch.name,
                            cfg_path.display(),
                            e.message
                        ),
                        hint: MCP_CONFIG_LAUNCH_HINT,
                        ..e
                    })?;
                    loaded_servers.push((launch.name, cat));
                }
            }

            if loaded_servers.is_empty() {
                return Err(CliErr::new(
                    "MISSING_INPUT",
                    "provide at least one `--server name=source` or `--mcp-config <path>`",
                    "Example: `mcp-vol compose --server github=github.json --server gitlab=gitlab.json`.",
                ));
            }

            let cfg = load_config(config.as_deref())?;
            let report = compose_catalogs(&loaded_servers, &cfg);
            let rendered = match format {
                EvalFormat::Json => if compact {
                    report.to_json_compact()
                } else {
                    report.to_json_pretty()
                }
                .map_err(|e| {
                    CliErr::new(
                        "SERIALIZE_ERROR",
                        e.to_string(),
                        "ComposeReport serialization failed.",
                    )
                })?,
                EvalFormat::Text => report.to_text(),
                EvalFormat::Markdown => report.to_markdown(),
            };
            outln!("{rendered}");

            if fail_on_duplicates && report.cross_server_exact_duplicates > 0 {
                Ok(ExitCode::from(1))
            } else {
                Ok(ExitCode::SUCCESS)
            }
        }

        Commands::Plan {
            file,
            stdio,
            http,
            timeout_secs,
            config,
            format,
        } => {
            let catalog = load_catalog(
                file.as_ref(),
                stdio.as_deref(),
                http.as_deref(),
                Duration::from_secs(timeout_secs.max(1)),
            )?;
            let cfg = load_config(config.as_deref())?;
            let plan = Auditor::new(cfg).audit(&catalog).to_repair_plan();

            let rendered = match format {
                PlanFormat::Json => plan.to_json_pretty().map_err(|e| {
                    CliErr::new(
                        "SERIALIZE_ERROR",
                        e.to_string(),
                        "RepairPlan serialization failed.",
                    )
                })?,
                PlanFormat::Markdown => plan.to_markdown(),
            };
            outln!("{rendered}");
            Ok(ExitCode::SUCCESS)
        }

        Commands::Patch {
            file,
            stdio,
            http,
            timeout_secs,
            config,
            compact,
        } => {
            let catalog = load_catalog(
                file.as_ref(),
                stdio.as_deref(),
                http.as_deref(),
                Duration::from_secs(timeout_secs.max(1)),
            )?;
            let cfg = load_config(config.as_deref())?;
            let report = Auditor::new(cfg).audit(&catalog);
            let patches = suggest_patches(&catalog, &report);

            let rendered = if compact {
                patches.to_json_compact()
            } else {
                patches.to_json_pretty()
            }
            .map_err(|e| {
                CliErr::new(
                    "SERIALIZE_ERROR",
                    e.to_string(),
                    "PatchSet serialization failed.",
                )
            })?;
            outln!("{rendered}");
            Ok(ExitCode::SUCCESS)
        }

        Commands::Fix {
            file,
            stdio,
            http,
            timeout_secs,
            config,
            min_confidence,
            write,
            compact,
        } => {
            if write
                && (stdio.is_some()
                    || http.is_some()
                    || file.as_ref().is_none_or(|p| p.as_os_str() == "-"))
            {
                return Err(CliErr::new(
                    "INVALID_ARGS",
                    "`--write` requires a concrete JSON file path (cannot write in-place to stdin, `--stdio`, or `--http`)",
                    "Omit `--write` to print the repaired catalog JSON to stdout, or pass a file path.",
                ));
            }
            let catalog = load_catalog(
                file.as_ref(),
                stdio.as_deref(),
                http.as_deref(),
                Duration::from_secs(timeout_secs.max(1)),
            )?;
            let cfg = load_config(config.as_deref())?;
            let (fixed_catalog, report) = apply_patches(&catalog, &cfg, min_confidence.into());

            if write {
                // With nothing applied (or if the audit did not improve) leave the file untouched.
                if report.applied_patch_count > 0
                    && report.errors_after <= report.errors_before
                    && report.score_after >= report.score_before
                {
                    let path = file.as_ref().expect("validated above");
                    write_fixed_catalog(path, &catalog, &fixed_catalog)?;
                }
                let out = if compact {
                    report.to_json_compact()
                } else {
                    report.to_json_pretty()
                }
                .map_err(|e| {
                    CliErr::new(
                        "SERIALIZE_ERROR",
                        e.to_string(),
                        "ApplyReport serialization failed.",
                    )
                })?;
                outln!("{out}");
            } else {
                let combined = json!({
                    "report": report,
                    "tools": fixed_catalog.tools(),
                });
                let out = if compact {
                    serde_json::to_string(&combined)
                } else {
                    serde_json::to_string_pretty(&combined)
                }
                .map_err(|e| {
                    CliErr::new(
                        "SERIALIZE_ERROR",
                        e.to_string(),
                        "Fix output serialization failed.",
                    )
                })?;
                outln!("{out}");
            }
            Ok(ExitCode::SUCCESS)
        }

        Commands::GenEval {
            file,
            stdio,
            http,
            timeout_secs,
            adversarial,
            compact,
        } => {
            let catalog = load_catalog(
                file.as_ref(),
                stdio.as_deref(),
                http.as_deref(),
                Duration::from_secs(timeout_secs.max(1)),
            )?;
            let suite = if adversarial {
                EvalSuite::generate_adversarial(&catalog)
            } else {
                EvalSuite::generate_baseline(&catalog)
            };
            let rendered = if compact {
                suite.to_json_compact()
            } else {
                suite.to_json_pretty()
            }
            .map_err(|e| {
                CliErr::new(
                    "SERIALIZE_ERROR",
                    e.to_string(),
                    "EvalSuite serialization failed.",
                )
            })?;
            outln!("{rendered}");
            Ok(ExitCode::SUCCESS)
        }

        Commands::Eval {
            tools,
            stdio,
            http,
            timeout_secs,
            suite,
            ranker,
            top_k,
            min_top1,
            min_recall,
            format,
        } => {
            if let Some(t) = min_top1 {
                validate_threshold("--min-top1", t).map_err(|e| {
                    CliErr::new(
                        "INVALID_ARGS",
                        e,
                        "Accuracy thresholds are fractions between 0.0 and 1.0 (e.g. `0.90`).",
                    )
                })?;
            }
            if let Some(t) = min_recall {
                validate_threshold("--min-recall", t).map_err(|e| {
                    CliErr::new(
                        "INVALID_ARGS",
                        e,
                        "Recall thresholds are fractions between 0.0 and 1.0 (e.g. `0.95`).",
                    )
                })?;
            }
            let catalog = load_catalog(
                tools.as_ref(),
                stdio.as_deref(),
                http.as_deref(),
                Duration::from_secs(timeout_secs.max(1)),
            )?;
            let eval_suite = load_eval_suite(&suite)?;
            let ranker_impl: Box<dyn Ranker> = match ranker {
                RankerChoice::Bm25 => Box::new(Bm25Index::build(&catalog)),
                RankerChoice::Tfidf => Box::new(TfIdfRanker::default()),
                RankerChoice::Hybrid => Box::new(HybridRanker::default()),
            };
            let report = eval_suite.run(&catalog, ranker_impl.as_ref(), top_k);

            let rendered = match format {
                EvalFormat::Json => report.to_json_pretty().map_err(|e| {
                    CliErr::new(
                        "SERIALIZE_ERROR",
                        e.to_string(),
                        "EvalReport serialization failed.",
                    )
                })?,
                EvalFormat::Text => report.to_text(),
                EvalFormat::Markdown => report.to_markdown(),
            };
            outln!("{rendered}");

            let failed_top1 = min_top1.is_some_and(|min| report.top1_accuracy < min);
            let failed_recall = min_recall.is_some_and(|min| report.recall_at_k < min);
            if failed_top1 || failed_recall {
                Ok(ExitCode::from(1))
            } else {
                Ok(ExitCode::SUCCESS)
            }
        }

        Commands::Explain {
            tools,
            stdio,
            http,
            timeout_secs,
            query,
            top_k,
            format,
            compact,
        } => {
            let catalog = load_catalog(
                tools.as_ref(),
                stdio.as_deref(),
                http.as_deref(),
                Duration::from_secs(timeout_secs.max(1)),
            )?;
            let explanation = explain_query(&catalog, &query, Bm25Ranker::default(), top_k);
            let rendered = match format {
                RulesFormat::Json => if compact {
                    serde_json::to_string(&explanation)
                } else {
                    serde_json::to_string_pretty(&explanation)
                }
                .map_err(|e| {
                    CliErr::new(
                        "SERIALIZE_ERROR",
                        e.to_string(),
                        "QueryExplanation serialization failed.",
                    )
                })?,
                RulesFormat::Text => explanation.to_text(),
            };
            outln!("{rendered}");
            Ok(ExitCode::SUCCESS)
        }

        Commands::CompareRankers {
            tools,
            stdio,
            http,
            timeout_secs,
            suite,
            top_k,
            format,
            compact,
        } => {
            let catalog = load_catalog(
                tools.as_ref(),
                stdio.as_deref(),
                http.as_deref(),
                Duration::from_secs(timeout_secs.max(1)),
            )?;
            let eval_suite = load_eval_suite(&suite)?;
            let bm25 = Bm25Index::build(&catalog);
            let tfidf = TfIdfRanker::default();
            let hybrid = HybridRanker::default();
            let comparison = compare_rankers(
                &eval_suite,
                &catalog,
                &[("bm25", &bm25), ("tfidf", &tfidf), ("hybrid", &hybrid)],
                top_k,
            );

            let rendered = match format {
                EvalFormat::Json => if compact {
                    comparison.to_json_compact()
                } else {
                    comparison.to_json_pretty()
                }
                .map_err(|e| {
                    CliErr::new(
                        "SERIALIZE_ERROR",
                        e.to_string(),
                        "RankerComparison serialization failed.",
                    )
                })?,
                EvalFormat::Text => comparison.to_text(),
                EvalFormat::Markdown => comparison.to_markdown(),
            };
            outln!("{rendered}");
            Ok(ExitCode::SUCCESS)
        }

        Commands::Diff {
            baseline,
            current,
            format,
            fail_on_regression,
            fail_on_drift,
        } => {
            let base_raw = fs::read_to_string(&baseline).map_err(|e| {
                CliErr::new(
                    "IO_ERROR",
                    format!("failed to read baseline '{}': {e}", baseline.display()),
                    "Generate reports first via `mcp-vol check <tools> --format json > baseline.json`.",
                )
            })?;
            let curr_raw = fs::read_to_string(&current).map_err(|e| {
                CliErr::new(
                    "IO_ERROR",
                    format!("failed to read current '{}': {e}", current.display()),
                    "Generate reports first via `mcp-vol check <tools> --format json > current.json`.",
                )
            })?;
            let base_report: AuditReport =
                serde_json::from_str(strip_bom(&base_raw)).map_err(|e| {
                    CliErr::new(
                        "INVALID_REPORT_JSON",
                        format!("invalid baseline report JSON: {e}"),
                        "Run `mcp-vol schema audit` to inspect the expected AuditReport JSON schema.",
                    )
                })?;
            let curr_report: AuditReport =
                serde_json::from_str(strip_bom(&curr_raw)).map_err(|e| {
                    CliErr::new(
                        "INVALID_REPORT_JSON",
                        format!("invalid current report JSON: {e}"),
                        "Run `mcp-vol schema audit` to inspect the expected AuditReport JSON schema.",
                    )
                })?;

            let diff = diff_reports(&base_report, &curr_report);
            let rendered = match format {
                EvalFormat::Json => diff.to_json_pretty().map_err(|e| {
                    CliErr::new(
                        "SERIALIZE_ERROR",
                        e.to_string(),
                        "Diff serialization failed.",
                    )
                })?,
                EvalFormat::Text => diff.to_text(),
                EvalFormat::Markdown => diff.to_markdown(),
            };
            outln!("{rendered}");

            let drifted = !diff.added_tools.is_empty()
                || !diff.removed_tools.is_empty()
                || !diff.modified_tools.is_empty();
            if (fail_on_regression && diff.regressed) || (fail_on_drift && drifted) {
                Ok(ExitCode::from(1))
            } else {
                Ok(ExitCode::SUCCESS)
            }
        }

        Commands::Init { dir, rmcp, force } => {
            fs::create_dir_all(&dir).map_err(|e| {
                CliErr::new(
                    "IO_ERROR",
                    format!("failed to create '{}': {e}", dir.display()),
                    "Verify directory write permissions.",
                )
            })?;
            let mut created = Vec::new();
            let cfg_path = dir.join(".mcp-vol.json");
            if force || !cfg_path.exists() {
                let default_cfg =
                    serde_json::to_string_pretty(&AuditConfig::default()).map_err(|e| {
                        CliErr::new(
                            "SERIALIZE_ERROR",
                            e.to_string(),
                            "Config serialization failed.",
                        )
                    })?;
                fs::write(&cfg_path, format!("{default_cfg}\n")).map_err(|e| {
                    CliErr::new(
                        "IO_ERROR",
                        format!("failed to write '{}': {e}", cfg_path.display()),
                        "Verify write permissions or pass `--force`.",
                    )
                })?;
                created.push(cfg_path.to_string_lossy().to_string());
            }

            if rmcp {
                let tests_dir = dir.join("tests");
                fs::create_dir_all(&tests_dir).map_err(|e| {
                    CliErr::new(
                        "IO_ERROR",
                        format!("failed to create '{}': {e}", tests_dir.display()),
                        "Verify write permissions.",
                    )
                })?;
                let test_path = tests_dir.join("mcp_vol_gate.rs");
                if force || !test_path.exists() {
                    let stub = r#"//! Deterministic MCP tool-selection CI gate powered by `mcp-vol`.
//! Add `mcp-vol = { version = "0.2", features = ["rmcp"] }` under `[dev-dependencies]`.
use mcp_vol::prelude::*;

#[test]
fn mcp_tools_are_agent_ready() {
    // Replace with your server's `Vec<rmcp::model::Tool>` builder:
    let tools: Vec<rmcp::model::Tool> = Vec::new();
    assert_rmcp_tools_clean(&tools);
}
"#;
                    fs::write(&test_path, stub).map_err(|e| {
                        CliErr::new(
                            "IO_ERROR",
                            format!("failed to write '{}': {e}", test_path.display()),
                            "Verify write permissions.",
                        )
                    })?;
                    created.push(test_path.to_string_lossy().to_string());
                }
            }

            outln!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "initialized": true,
                    "created_files": created,
                    "next_step": "Run `mcp-vol scan ./src --format text` or `mcp-vol check --stdio \"<cmd>\" --compact`."
                }))
                .unwrap_or_else(|_| "{}".into())
            );
            Ok(ExitCode::SUCCESS)
        }

        Commands::Schema { target } => {
            let schema = json_schema_for(target.into());
            let out = serde_json::to_string_pretty(&schema).map_err(|e| {
                CliErr::new(
                    "SERIALIZE_ERROR",
                    e.to_string(),
                    "Schema serialization failed.",
                )
            })?;
            outln!("{out}");
            Ok(ExitCode::SUCCESS)
        }

        Commands::Rules { format } => {
            let rules = all_rules();
            match format {
                RulesFormat::Json => {
                    let out = serde_json::to_string_pretty(&rules).map_err(|e| {
                        CliErr::new(
                            "SERIALIZE_ERROR",
                            e.to_string(),
                            "Rule list serialization failed.",
                        )
                    })?;
                    outln!("{out}");
                }
                RulesFormat::Text => {
                    for r in rules {
                        outln!(
                            "{} [{}] ({}) — {}\n  fix: {}",
                            r.code,
                            r.default_severity.as_str().to_uppercase(),
                            r.dimension,
                            r.summary,
                            r.remediation
                        );
                    }
                }
            }
            Ok(ExitCode::SUCCESS)
        }

        Commands::Badge {
            file,
            stdio,
            http,
            scan,
            report,
            timeout_secs,
            config,
            format,
            label,
            link,
        } => {
            let data = badge_data(BadgeSource {
                file: file.as_ref(),
                stdio: stdio.as_deref(),
                http: http.as_deref(),
                scan: scan.as_deref(),
                report: report.as_deref(),
                timeout: Duration::from_secs(timeout_secs.max(1)),
                config: config.as_deref(),
            })?;
            let rendered = match format {
                BadgeFormat::Markdown => badge::markdown(&label, &link, &data),
                BadgeFormat::Json => badge::endpoint_json(&label, &data),
                BadgeFormat::Svg => badge::svg(&label, &data),
            };
            outln!("{rendered}");
            Ok(ExitCode::SUCCESS)
        }

        Commands::Mcp => {
            mcp_server::run_mcp_server().map_err(|e| {
                CliErr::new(
                    "MCP_SERVER_ERROR",
                    e,
                    "Ensure the client speaks line-delimited JSON-RPC 2.0 over stdio.",
                )
            })?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

struct BadgeSource<'a> {
    file: Option<&'a PathBuf>,
    stdio: Option<&'a str>,
    http: Option<&'a str>,
    scan: Option<&'a Path>,
    report: Option<&'a Path>,
    timeout: Duration,
    config: Option<&'a Path>,
}

fn badge_data(src: BadgeSource<'_>) -> Result<badge::BadgeData, CliErr> {
    let catalog_sources = usize::from(src.file.is_some())
        + usize::from(src.stdio.is_some())
        + usize::from(src.http.is_some());
    let extra = usize::from(src.scan.is_some()) + usize::from(src.report.is_some());
    if extra > 1 || (extra == 1 && catalog_sources > 0) {
        return Err(CliErr::new(
            "INVALID_ARGS",
            "provide only one badge source: a catalog (file, `--stdio`, `--http`), `--scan`, or `--report`",
            "Remove extra source arguments so exactly one source is specified.",
        ));
    }

    if let Some(path) = src.report {
        return badge_data_from_report(path);
    }

    let catalog = match src.scan {
        Some(path) => scan_path(path)
            .map_err(|e| {
                CliErr::new(
                    "SCAN_IO_ERROR",
                    format!("failed to scan '{}': {e}", path.display()),
                    "Verify the target file or directory path exists and is readable.",
                )
            })?
            .to_catalog(),
        None => load_catalog(src.file, src.stdio, src.http, src.timeout)?,
    };
    if catalog.is_empty() {
        // An empty catalog scores a perfect 5.00/A; never print that as a README badge.
        return Err(CliErr::new(
            "NO_TOOLS_FOUND",
            match src.scan {
                Some(path) => format!("no MCP tool definitions found in '{}'", path.display()),
                None => "the catalog contains no MCP tools".to_string(),
            },
            "Point the badge at the directory or server that registers your tools.",
        ));
    }
    let summary = Auditor::new(load_config(src.config)?)
        .audit(&catalog)
        .summary;
    Ok(badge::BadgeData {
        score: summary.overall_score,
        tier: summary.tier,
    })
}

fn badge_data_from_report(path: &Path) -> Result<badge::BadgeData, CliErr> {
    let invalid = |detail: String| {
        CliErr::new(
            "INVALID_REPORT",
            format!("'{}' is not an mcp-vol audit report: {detail}", path.display()),
            "Create one with `mcp-vol check <source> --format json > report.json` (or `mcp-vol scan`).",
        )
    };
    let raw = fs::read_to_string(path).map_err(|e| {
        CliErr::new(
            "IO_ERROR",
            format!("failed to read '{}': {e}", path.display()),
            "Pass an existing `mcp-vol check --format json` report path.",
        )
    })?;
    let value: serde_json::Value =
        serde_json::from_str(strip_bom(&raw)).map_err(|e| invalid(e.to_string()))?;
    let summary = &value["summary"];
    let score = summary["overall_score"]
        .as_f64()
        .ok_or_else(|| invalid("missing `summary.overall_score`".into()))?;
    let tier = summary["tier"]
        .as_str()
        .and_then(badge::parse_tier)
        .ok_or_else(|| invalid("missing or unknown `summary.tier`".into()))?;
    if summary
        .get("tool_count")
        .and_then(serde_json::Value::as_u64)
        == Some(0)
    {
        return Err(CliErr::new(
            "NO_TOOLS_FOUND",
            format!("report '{}' audited 0 MCP tools", path.display()),
            "Generate a report from a non-empty catalog before creating a README badge.",
        ));
    }
    Ok(badge::BadgeData {
        score: score as f32,
        tier,
    })
}

fn render_audit_and_exit(
    catalog: &Catalog,
    cfg: AuditConfig,
    format: OutputFormat,
    compact: bool,
    max_findings: Option<usize>,
) -> Result<ExitCode, CliErr> {
    let full_report = Auditor::new(cfg).audit(catalog);
    let passed = full_report.passed();
    let report = match max_findings {
        Some(limit) => full_report.with_max_findings(limit),
        None => full_report,
    };

    let rendered = match format {
        OutputFormat::Json => if compact {
            report.to_json_compact()
        } else {
            report.to_json_pretty()
        }
        .map_err(|e| {
            CliErr::new(
                "SERIALIZE_ERROR",
                e.to_string(),
                "Report serialization failed.",
            )
        })?,
        OutputFormat::Text => report.to_text(),
        OutputFormat::Markdown => report.to_markdown(),
        OutputFormat::Sarif => report.to_sarif_json().map_err(|e| {
            CliErr::new(
                "SERIALIZE_ERROR",
                e.to_string(),
                "SARIF serialization failed.",
            )
        })?,
    };
    outln!("{rendered}");

    if passed {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::from(1))
    }
}

/// `fix --write`: splices the repaired tools into the original file (so envelopes, `_meta`,
/// vendor fields, and the user's formatting survive) and replaces it atomically.
fn write_fixed_catalog(path: &Path, before: &Catalog, after: &Catalog) -> Result<(), CliErr> {
    let original = fs::read_to_string(path).map_err(|e| {
        CliErr::new(
            "IO_ERROR",
            format!("failed to re-read '{}': {e}", path.display()),
            "Verify the catalog file was not moved or deleted while fixing.",
        )
    })?;
    let serialized = write_back::merge_fixed_tools(&original, before, after).map_err(|e| {
        CliErr::new(
            "SERIALIZE_ERROR",
            e,
            "Fixed catalog serialization failed; the file was not modified.",
        )
    })?;
    write_atomically(path, &serialized).map_err(|e| {
        CliErr::new(
            "IO_ERROR",
            format!("failed to write '{}': {e}", path.display()),
            "Verify write permissions on the catalog file and its directory; the original file was not modified.",
        )
    })
}

/// Writes `contents` to a sibling temp file, then renames it over `path`, so an interrupted or
/// failed write (disk full, killed process) never leaves a truncated catalog behind. The
/// original file's permissions are kept.
///
/// A catalog that is a symbolic link is written through to its target (the link stays a link),
/// and the temp file is created with `create_new`, so a pre-planted file or link at the temp
/// name is never followed or overwritten.
fn write_atomically(path: &Path, contents: &str) -> io::Result<()> {
    use std::io::Write;
    let resolved;
    let path = if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        resolved = fs::canonicalize(path)?;
        resolved.as_path()
    } else {
        path
    };
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a file path"))?;
    let mut tmp_name = std::ffi::OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(format!(".mcp-vol-{}.tmp", std::process::id()));
    let tmp = path.with_file_name(tmp_name);
    let create_tmp = || {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
    };
    let mut file = match create_tmp() {
        Ok(f) => f,
        // A stale temp file (or a planted link) from an earlier run: remove the entry itself,
        // never what it points to, and create a fresh file.
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            fs::remove_file(&tmp)?;
            create_tmp()?
        }
        Err(e) => return Err(e),
    };
    let result = (|| {
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        drop(file);
        if let Ok(meta) = fs::metadata(path) {
            fs::set_permissions(&tmp, meta.permissions())?;
        }
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn load_eval_suite(path: &Path) -> Result<EvalSuite, CliErr> {
    let suite_raw = fs::read_to_string(path).map_err(|e| {
        CliErr::new(
            "IO_ERROR",
            format!("failed to read suite '{}': {e}", path.display()),
            "Verify the `--suite` path points to a valid JSON array or `{\"cases\":[...]}` file.",
        )
    })?;
    EvalSuite::from_json(&suite_raw).map_err(|e| {
        CliErr::new(
            "INVALID_EVAL_SUITE",
            e.to_string(),
            "Each eval case requires `id`, `query`, and `expected_tool` string fields.",
        )
    })
}

fn load_config(explicit: Option<&Path>) -> Result<AuditConfig, CliErr> {
    let candidate = match explicit {
        Some(p) => Some(p.to_path_buf()),
        None => {
            let default_path = PathBuf::from(".mcp-vol.json");
            if default_path.exists() {
                Some(default_path)
            } else {
                None
            }
        }
    };
    let Some(path) = candidate else {
        return Ok(AuditConfig::default());
    };
    let raw = fs::read_to_string(&path).map_err(|e| {
        CliErr::new(
            "CONFIG_IO_ERROR",
            format!("failed to read config '{}': {e}", path.display()),
            "Verify the `--config` path exists or run `mcp-vol schema config` for the schema.",
        )
    })?;
    let invalid = |e: String| {
        CliErr::new(
            "INVALID_CONFIG",
            format!("invalid JSON config '{}': {e}", path.display()),
            "Run `mcp-vol schema config` to inspect all valid `.mcp-vol.json` fields.",
        )
    };
    let value: serde_json::Value =
        serde_json::from_str(strip_bom(&raw)).map_err(|e| invalid(e.to_string()))?;
    let cfg: AuditConfig =
        serde_json::from_value(value.clone()).map_err(|e| invalid(e.to_string()))?;
    for (name, t) in [
        ("collision_threshold", cfg.collision_threshold),
        (
            "sibling_disambiguation_threshold",
            cfg.sibling_disambiguation_threshold,
        ),
        (
            "shadow_similarity_threshold",
            cfg.shadow_similarity_threshold,
        ),
    ] {
        validate_threshold(&format!("`{name}`"), t).map_err(invalid)?;
    }
    // Typos must not silently change what is audited, but must not break CI either: warn.
    for warning in config_warnings(&value) {
        eprintln!("warning: {}: {warning}", path.display());
    }
    Ok(cfg)
}

/// Drops a leading UTF-8 byte order mark (written by some Windows editors and PowerShell).
fn strip_bom(raw: &str) -> &str {
    raw.strip_prefix('\u{feff}').unwrap_or(raw)
}

/// Similarity thresholds are fractions; anything else silently disables or floods a rule.
fn validate_threshold(name: &str, value: f32) -> Result<(), String> {
    if (0.0..=1.0).contains(&value) {
        Ok(())
    } else {
        Err(format!("{name} must be between 0.0 and 1.0, got {value}"))
    }
}

fn unknown_rule_warning(label: &str, code: &str, known: &[&str]) -> Option<String> {
    if known.contains(&code) {
        return None;
    }
    let upper = code.to_ascii_uppercase();
    Some(if known.contains(&upper.as_str()) {
        format!("{label} `{code}` matches no rule (codes are upper-case: `{upper}`)")
    } else {
        format!("{label} `{code}` matches no rule (see `mcp-vol rules`)")
    })
}

/// Unknown keys and unknown `disabled_rules` codes in a `.mcp-vol.json` document.
fn config_warnings(value: &serde_json::Value) -> Vec<String> {
    let mut warnings = Vec::new();
    let known = serde_json::to_value(AuditConfig::default()).unwrap_or_default();
    let known: Vec<&str> = known
        .as_object()
        .map(|o| o.keys().map(String::as_str).collect())
        .unwrap_or_default();
    if let Some(obj) = value.as_object() {
        for key in obj.keys() {
            if known.contains(&key.as_str()) || key == "$schema" {
                continue;
            }
            let suggestion = known
                .iter()
                .map(|k| (edit_distance(key, k), *k))
                .filter(|(d, _)| *d <= 3)
                .min();
            warnings.push(match suggestion {
                Some((_, k)) => format!("unknown key `{key}` is ignored (did you mean `{k}`?)"),
                None => format!("unknown key `{key}` is ignored"),
            });
        }
    }
    let rules = all_rules();
    let codes: Vec<&str> = rules.iter().map(|r| r.code.as_str()).collect();
    let disabled = value
        .get("disabled_rules")
        .and_then(serde_json::Value::as_array);
    for code in disabled.into_iter().flatten().filter_map(|c| c.as_str()) {
        if let Some(warning) = unknown_rule_warning("`disabled_rules` entry", code, &codes) {
            warnings.push(warning);
        }
    }
    warnings
}

/// Levenshtein distance, used only to suggest the intended config key.
fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut row = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != *cb);
            row.push((prev[j] + cost).min(prev[j + 1] + 1).min(row[j] + 1));
        }
        prev = row;
    }
    prev[b.len()]
}

/// `true` when `--stdio` starts the server through a package runner that may download it first.
fn is_package_runner(command_line: &str) -> bool {
    let program = stdio_client::split_command_line(command_line)
        .ok()
        .and_then(|parts| parts.into_iter().next())
        .unwrap_or_default();
    let base = Path::new(&program)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(base.as_str(), "npx" | "uvx" | "pipx" | "bunx" | "pnpx")
}

fn load_catalog(
    file: Option<&PathBuf>,
    stdio: Option<&str>,
    http: Option<&str>,
    timeout: Duration,
) -> Result<Catalog, CliErr> {
    let count =
        usize::from(file.is_some()) + usize::from(stdio.is_some()) + usize::from(http.is_some());
    if count > 1 {
        return Err(CliErr::new(
            "INVALID_ARGS",
            "provide only one catalog source: a JSON file path, `--stdio`, or `--http`",
            "Remove extra source arguments so exactly one catalog source is specified.",
        ));
    }

    if let Some(cmd) = stdio {
        return stdio_client::fetch_catalog_over_stdio(cmd, timeout).map_err(|e| {
            let code = if e.contains("timed out") {
                "STDIO_TIMEOUT"
            } else {
                "STDIO_ERROR"
            };
            let hint = if code == "STDIO_TIMEOUT" && is_package_runner(cmd) {
                "The first `npx` / `uvx` / `pipx` / `bunx` run downloads the server package, which can take longer than the default 15 s: retry with `--timeout-secs 60`."
            } else {
                "Verify the MCP server command starts cleanly over stdio, or increase `--timeout-secs`."
            };
            CliErr::new(code, e, hint)
        });
    }

    if let Some(url) = http {
        return http_client::fetch_catalog_over_http(url, timeout).map_err(|e| {
            CliErr::new(
                "HTTP_ERROR",
                e,
                "Verify the Streamable HTTP MCP server is reachable at `http(s)://<host>[:<port>]/<path>` and that any required `--header` / `--bearer-token-env` auth is set.",
            )
        });
    }

    if let Some(path) = file {
        let raw = if path.as_os_str() == "-" {
            let mut buf = String::new();
            io::stdin().read_to_string(&mut buf).map_err(|e| {
                CliErr::new(
                    "IO_ERROR",
                    format!("failed to read stdin: {e}"),
                    "Pipe a valid MCP `tools/list` JSON document into stdin.",
                )
            })?;
            buf
        } else {
            fs::read_to_string(path).map_err(|e| {
                CliErr::new(
                    "IO_ERROR",
                    format!("failed to read '{}': {e}", path.display()),
                    "Pass an existing JSON file path, `-` for stdin, `--stdio \"<cmd>\"`, or `--http \"http://...\"`.",
                )
            })?
        };
        return Catalog::from_mcp_json(&raw).map_err(|e| {
            CliErr::new(
                "INVALID_CATALOG_JSON",
                e.to_string(),
                "Expected a JSON array `[...]`, `{\"tools\":[...]}`, or JSON-RPC `{\"result\":{\"tools\":[...]}}`.",
            )
        });
    }

    Err(CliErr::new(
        "MISSING_INPUT",
        "provide a tools JSON file path (`-` for stdin), `--stdio \"<cmd>\"`, or `--http \"http://...\"`",
        "Example: `mcp-vol check tools.json` or `mcp-vol check --stdio \"npx -y @modelcontextprotocol/server-memory\"`.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_runners_get_the_first_download_timeout_hint() {
        assert!(is_package_runner(
            "npx -y @modelcontextprotocol/server-memory"
        ));
        assert!(is_package_runner("uvx mcp-server-fetch"));
        assert!(is_package_runner("/usr/local/bin/npx.cmd -y srv"));
        assert!(!is_package_runner("node dist/index.js"));
        assert!(!is_package_runner("./target/debug/mcp-vol mcp"));
    }

    #[test]
    fn config_warnings_suggest_the_intended_key() {
        let warnings = config_warnings(&json!({ "disable_rules": [], "fail_on": "warn" }));
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("did you mean `disabled_rules`"));
        assert!(
            config_warnings(&json!({ "$schema": "x", "disabled_rules": ["VOL001"] })).is_empty()
        );
    }
}
