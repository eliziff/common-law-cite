//! Build, merge, validate, seed, score, and audit LLM verification packets for citation gold.

mod audit;
mod corpus;
mod merge;
mod packets;
mod score;
mod seed;
mod status;
mod types;
mod validate;

pub(crate) use corpus::*;
pub(crate) use types::*;

use clap::{Args, Parser, Subcommand};
use legal_citations_data as _;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "gold-packets",
    about = "Generate compact LLM adjudication packets, validate/merge decisions into verified gold, and audit gold JSONL"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Generate compact adjudication packets (and optional inline-tagged recall files)
    Packets(PacketsArgs),
    /// Merge LLM adjudication decisions + auto-accepts from index.json into verified gold JSONL
    Merge(MergeArgs),
    /// Score legal-citations (and optional cached eyecite) for unified Detection P/R/F1 and Resolution
    Score(ScoreArgs),
    /// Deterministically validate gold JSONL spans, uniqueness, and target ordering
    Audit(AuditArgs),
    /// Validate decisions JSONL against packet index, corpus spans, and rubric rules
    Validate(ValidateArgs),
    /// Seed decisions JSONL from existing merged gold JSONL for recall-audit upgrades
    Seed(SeedArgs),
    /// Summarize per-jurisdiction manifest, gold, verified/legacy provenance, and missing doc counts
    Status(StatusArgs),
}

#[derive(Args)]
pub(crate) struct PacketsArgs {
    /// Manifest JSONL (id, corpus_path, bucket, era, reporter, cite, title)
    #[arg(long)]
    pub(crate) manifest: PathBuf,
    /// Output directory for packets/, recall/, and index.json
    #[arg(long)]
    pub(crate) out_dir: PathBuf,
    /// Root directory containing CAP corpus files (optional; defaults to %LOCALAPPDATA%/OpenLegalData)
    #[arg(long)]
    pub(crate) corpus_root: Option<PathBuf>,
    /// Comma-separated bucket filter (e.g. state-early,state-mid,state-modern,state-recent)
    #[arg(long)]
    pub(crate) buckets: Option<String>,
    /// Comma-separated era filter (e.g. 1850-1929,1930-1969)
    #[arg(long)]
    pub(crate) eras: Option<String>,
    /// Comma-separated jurisdiction filter (e.g. uk,au,nz,za)
    #[arg(long)]
    pub(crate) jurisdictions: Option<String>,
    /// Comma-separated exact document ID allowlist
    #[arg(long)]
    pub(crate) ids: Option<String>,
    /// Maximum number of documents to emit
    #[arg(long)]
    pub(crate) limit: Option<usize>,
    /// Existing gold JSONL whose document IDs should be skipped
    #[arg(long)]
    pub(crate) exclude_gold: Option<PathBuf>,
    /// Optional cached eyecite predictions JSON (e.g. from %LOCALAPPDATA%/OpenLegalData/eyecite_cache)
    #[arg(long)]
    pub(crate) eyecite_cache: Option<PathBuf>,
    /// Optional works extents pack file registered via legal_citations::register_extents
    #[arg(long)]
    pub(crate) extents_pack: Option<PathBuf>,
    /// Deterministic percentage (0-100) of clean agreements included as SPOT_CHECK
    #[arg(long, default_value_t = 10)]
    pub(crate) spot_check_pct: u8,
    /// Emit inline-tagged recall/<doc>.txt files for detecting misses from both engines
    #[arg(long)]
    pub(crate) emit_recall: bool,
}

#[derive(Args)]
pub(crate) struct MergeArgs {
    /// Path to index.json emitted by `packets`
    #[arg(long)]
    pub(crate) index: PathBuf,
    /// Path to decisions JSONL
    #[arg(long)]
    pub(crate) decisions: PathBuf,
    /// Output verified gold JSONL path
    #[arg(long)]
    pub(crate) out: PathBuf,
    /// Optional root override for resolving corpus paths
    #[arg(long)]
    pub(crate) corpus_root: Option<PathBuf>,
    /// Also emit verified full citations (`A1..Ak` unless skipped, plus added full recall rows)
    #[arg(long)]
    pub(crate) include_fulls: bool,
}

#[derive(Args)]
pub(crate) struct ScoreArgs {
    /// Gold JSONL file to score
    #[arg(long)]
    pub(crate) gold: PathBuf,
    /// Manifest JSONL mapping doc ids to corpus paths
    #[arg(long)]
    pub(crate) manifest: PathBuf,
    /// Optional cached eyecite predictions JSON
    #[arg(long)]
    pub(crate) eyecite_cache: Option<PathBuf>,
    /// Optional works extents pack registered via legal_citations::register_extents
    #[arg(long)]
    pub(crate) extents_pack: Option<PathBuf>,
    /// Optional corpus root override
    #[arg(long)]
    pub(crate) corpus_root: Option<PathBuf>,
    /// Optional JSON output path
    #[arg(long)]
    pub(crate) out: Option<PathBuf>,
    /// Print top false positives, wrong `ibid` links, and form mismatches to stderr
    #[arg(long)]
    pub(crate) dump_errors: bool,
    /// Pass each manifest row's jurisdiction as `jurisdiction_priority`
    #[arg(long)]
    pub(crate) scoped: bool,
    /// Linking/precision tier: safest, safe (default), moderate, aggressive
    #[arg(long, default_value = "safe")]
    pub(crate) tier: String,
}

#[derive(Args)]
pub(crate) struct AuditArgs {
    /// Gold JSONL file to validate
    #[arg(long)]
    pub(crate) gold: PathBuf,
    /// Manifest JSONL file mapping doc ids to corpus paths
    #[arg(long)]
    pub(crate) manifest: PathBuf,
    /// Optional corpus root override
    #[arg(long)]
    pub(crate) corpus_root: Option<PathBuf>,
}

#[derive(Args)]
pub(crate) struct ValidateArgs {
    /// Path to index.json emitted by `packets`
    #[arg(long)]
    pub(crate) index: PathBuf,
    /// Path to decisions JSONL to validate
    #[arg(long)]
    pub(crate) decisions: PathBuf,
    /// Optional comma-separated doc IDs to validate
    #[arg(long)]
    pub(crate) docs: Option<String>,
    /// Optional corpus root override
    #[arg(long)]
    pub(crate) corpus_root: Option<PathBuf>,
}

#[derive(Args)]
pub(crate) struct SeedArgs {
    /// Path to index.json emitted by `packets`
    #[arg(long)]
    pub(crate) index: PathBuf,
    /// Existing merged gold JSONL to seed from
    #[arg(long)]
    pub(crate) gold: PathBuf,
    /// Output seeded decisions JSONL path
    #[arg(long)]
    pub(crate) out: PathBuf,
    /// Optional comma-separated doc IDs to seed
    #[arg(long)]
    pub(crate) docs: Option<String>,
    /// Optional corpus root override
    #[arg(long)]
    pub(crate) corpus_root: Option<PathBuf>,
}

#[derive(Args)]
pub(crate) struct StatusArgs {
    /// Directory containing per-jurisdiction manifest JSONL files
    #[arg(long, default_value = "benchmarks/public/manifests")]
    pub(crate) manifest_dir: PathBuf,
    /// Directory containing per-jurisdiction gold JSONL + provenance files
    #[arg(long, default_value = "benchmarks/public/gold")]
    pub(crate) gold_dir: PathBuf,
    /// Target documents per jurisdiction
    #[arg(long, default_value_t = 256)]
    pub(crate) target: usize,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(2)
        }
    }
}

fn run(cli: Cli) -> Result<bool, String> {
    match cli.command {
        Command::Packets(args) => packets::run(args),
        Command::Merge(args) => merge::run(args),
        Command::Score(args) => score::run(args),
        Command::Audit(args) => audit::run(args),
        Command::Validate(args) => validate::run(args),
        Command::Seed(args) => seed::run(args),
        Command::Status(args) => status::run(args),
    }
}
