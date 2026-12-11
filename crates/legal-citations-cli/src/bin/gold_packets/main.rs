//! Annotate, place, score, and track clean-slate citation ground truth (`DocGold`).

mod annotate;
mod corpus;
mod place;
mod score;
mod status;
mod types;

use clap::{Args, Parser, Subcommand};
use legal_citations_data as _;
use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "gold-packets",
    about = "Annotate, place, score, and track citation benchmark gold (`DocGold`)"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Annotate corpus documents via constrained JSON schema (`claude`, `codex`, or `agy`) -> `DocGold` JSONL
    Annotate(AnnotateArgs),
    /// Place constrained JSON mentions (`{"mentions":[...]}`) onto a manifest document and emit `DocGold` JSON
    Place(PlaceArgs),
    /// Score legal-citations against `DocGold` JSONL across detection, fields, history, and resolution
    Score(ScoreArgs),
    /// Summarize per-jurisdiction manifest, gold, missing doc, and mention counts
    Status(StatusArgs),
}

#[derive(Args)]
pub(crate) struct AnnotateArgs {
    /// Corpus manifest JSONL
    #[arg(long)]
    pub(crate) manifest: PathBuf,
    /// Output `DocGold` JSONL (resumable: existing doc IDs are skipped)
    #[arg(long)]
    pub(crate) out: PathBuf,
    /// Optional comma-separated doc IDs to annotate
    #[arg(long)]
    pub(crate) docs: Option<String>,
    /// Optional corpus root override
    #[arg(long)]
    pub(crate) corpus_root: Option<PathBuf>,
    /// Additional completed `DocGold` JSONL files whose doc IDs to skip
    #[arg(long)]
    pub(crate) existing: Vec<PathBuf>,
    /// Optional directory to write raw constrained-JSON model responses
    #[arg(long)]
    pub(crate) raw_dir: Option<PathBuf>,
    /// CLI runner: `claude`, `codex`, or `agy`
    #[arg(long, default_value = "claude")]
    pub(crate) runner: String,
    /// Model override passed to runner (defaults to `opus` for claude, codex default for codex, `gemini-4-hydrogen-xhigh` for agy)
    #[arg(long)]
    pub(crate) model: Option<String>,
    /// Reasoning effort override (defaults to `high` for claude, codex default for codex)
    #[arg(long)]
    pub(crate) effort: Option<String>,
    /// Concurrent worker threads
    #[arg(long, default_value_t = 2)]
    pub(crate) workers: usize,
    /// Maximum surgical repair rounds for unplaced mentions
    #[arg(long, default_value_t = 2)]
    pub(crate) max_retries: usize,
    /// Run a full second-pass LLM recall audit on every document
    #[arg(long)]
    pub(crate) audit_recall: bool,
}

#[derive(Args)]
pub(crate) struct PlaceArgs {
    /// Corpus manifest JSONL
    #[arg(long)]
    pub(crate) manifest: PathBuf,
    /// Document ID inside the manifest
    #[arg(long)]
    pub(crate) doc: String,
    /// JSON file containing `{"mentions": [...]}` (reads stdin when omitted)
    #[arg(long)]
    pub(crate) input: Option<PathBuf>,
    /// Optional corpus root override
    #[arg(long)]
    pub(crate) corpus_root: Option<PathBuf>,
}

#[derive(Args)]
pub(crate) struct ScoreArgs {
    /// `DocGold` JSONL file to score
    #[arg(long)]
    pub(crate) gold: PathBuf,
    /// Manifest JSONL mapping doc ids to corpus paths
    #[arg(long)]
    pub(crate) manifest: PathBuf,
    /// Optional works extents pack registered via `legal_citations::register_extents`
    #[arg(long)]
    pub(crate) extents_pack: Option<PathBuf>,
    /// Optional corpus root override
    #[arg(long)]
    pub(crate) corpus_root: Option<PathBuf>,
    /// Optional JSON output path
    #[arg(long)]
    pub(crate) out: Option<PathBuf>,
    /// Print top FPs, missed mentions, and wrong resolutions to stderr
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
pub(crate) struct StatusArgs {
    /// Directory containing per-jurisdiction manifest JSONL files
    #[arg(long, default_value = "benchmarks/public/manifests")]
    pub(crate) manifest_dir: PathBuf,
    /// Directory containing per-jurisdiction `DocGold` JSONL files
    #[arg(long, default_value = "benchmarks/public/gold")]
    pub(crate) gold_dir: PathBuf,
    /// Target documents per jurisdiction
    #[arg(long, default_value_t = 256)]
    pub(crate) target: usize,
}

fn run_place(args: PlaceArgs) -> Result<bool, String> {
    let manifest: Vec<types::ManifestRow> = corpus::read_jsonl(&args.manifest)?;
    let row = manifest
        .into_iter()
        .find(|m| m.id == args.doc)
        .ok_or_else(|| format!("doc {:?} not found in {}", args.doc, args.manifest.display()))?;
    let loaded = corpus::load_doc(
        &row.corpus_path,
        row.units_file.as_deref(),
        args.corpus_root.as_deref(),
        &args.manifest,
    )?;
    let raw_json = match args.input {
        Some(path) => fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?,
        None => {
            let mut buf = String::new();
            io::stdin()
                .read_to_string(&mut buf)
                .map_err(|e| format!("read stdin: {e}"))?;
            buf
        }
    };
    let parsed: place::ModelOutput =
        serde_json::from_str(&raw_json).map_err(|e| format!("parse input JSON: {e}"))?;
    let res = place::place_mentions(&row.id, &loaded.sha256, None, &loaded.text, &parsed.mentions);
    for f in &res.failed {
        eprintln!("unplaced (line {}): {}", f.raw.line, f.reason);
    }
    println!("{}", serde_json::to_string(&res.gold).map_err(|e| e.to_string())?);
    Ok(res.failed.is_empty())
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
        Command::Annotate(args) => annotate::run(args),
        Command::Place(args) => run_place(args),
        Command::Score(args) => score::run(args),
        Command::Status(args) => status::run(args),
    }
}
