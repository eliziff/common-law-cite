//! Annotate, place, score, and track clean-slate citation ground truth (`DocGold`).

mod annotate;
mod compare;
mod corpus;
mod lines;
mod place;
mod prompt;
mod responses;
mod score;
mod status;
mod types;
mod v3;

use clap::{Args, Parser, Subcommand};
use common_law_cite_data as _;
use std::{io::{self, Read}, path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(name = "gold-packets", about = "Annotate, place, score, and track citation benchmark gold (`DocGold`)")]
struct Cli { #[command(subcommand)] command: Command }

#[derive(Subcommand)]
enum Command {
    /// Annotate corpus documents via constrained JSON schema (`claude`, `codex`, or `agy`) -> `DocGold` JSONL
    Annotate(AnnotateArgs),
    /// Compare annotation fields and authority links, allowing a separately tagged pinpoint
    Compare { reference: PathBuf, candidate: PathBuf },
    /// Place constrained JSON mentions (`{"mentions":[...]}`) onto a manifest document and emit `DocGold` JSON
    Place(PlaceArgs),
    /// Score common-law-cite against `DocGold` JSONL across detection, fields, history, and resolution
    Score(ScoreArgs),
    /// Score JSONL documents with source text, citation field ranges and reference targets.
    ScoreSpans { #[arg(long)] gold: PathBuf },
    /// Summarize per-jurisdiction manifest, gold, missing doc, and mention counts
    Status(StatusArgs),
}

#[derive(Args)]
pub(crate) struct AnnotateArgs {
    #[arg(long)] pub(crate) manifest: PathBuf,
    #[arg(long)] pub(crate) out: PathBuf,
    #[arg(long)] pub(crate) docs: Option<String>,
    #[arg(long)] pub(crate) corpus_root: Option<PathBuf>,
    #[arg(long)] pub(crate) existing: Vec<PathBuf>,
    /// Read saved responses instead of running a model. Omit --audit-recall to replay just extraction and repairs.
    #[arg(long)] pub(crate) replay_dir: Option<PathBuf>,
    /// CLI runner: `claude`, `codex`, or `agy`
    #[arg(long, default_value = "claude")] pub(crate) runner: String,
    #[arg(long)] pub(crate) model: Option<String>,
    #[arg(long)] pub(crate) effort: Option<String>,
    #[arg(long, default_value_t = 2)] pub(crate) workers: usize,
    #[arg(long, default_value_t = 2)] pub(crate) max_retries: usize,
    #[arg(long)] pub(crate) audit_recall: bool,
}

#[derive(Args)]
pub(crate) struct PlaceArgs {
    #[arg(long)] pub(crate) manifest: PathBuf,
    #[arg(long)] pub(crate) doc: String,
    #[arg(long)] pub(crate) input: Option<PathBuf>,
    #[arg(long)] pub(crate) corpus_root: Option<PathBuf>,
}

#[derive(Args)]
pub(crate) struct ScoreArgs {
    #[arg(long)] pub(crate) gold: PathBuf,
    #[arg(long)] pub(crate) limit_per_jurisdiction: Option<std::num::NonZeroUsize>,
    #[arg(long)] pub(crate) manifest: PathBuf,
    #[arg(long)] pub(crate) extents_pack: Option<PathBuf>,
    #[arg(long)] pub(crate) corpus_root: Option<PathBuf>,
    #[arg(long)] pub(crate) out: Option<PathBuf>,
    #[arg(long)] pub(crate) dump_errors: bool,
    #[arg(long)] pub(crate) dump_misses: Option<PathBuf>,
    #[arg(long)] pub(crate) dump_diagnostics: Option<PathBuf>,
    #[arg(long)] pub(crate) scoped: bool,
    #[arg(long, default_value = "safe")] pub(crate) detection_tier: String,
    #[arg(long, default_value = "safe")] pub(crate) resolution_tier: String,
}

#[derive(Args)]
pub(crate) struct StatusArgs {
    #[arg(long, default_value = "benchmarks/public/manifests")] pub(crate) manifest_dir: PathBuf,
    #[arg(long, default_value = "benchmarks/public/gold/version3")] pub(crate) gold_dir: PathBuf,
    #[arg(long, default_value_t = 16)] pub(crate) target: usize,
}

fn run_place(args: PlaceArgs) -> Result<bool, String> {
    let row = corpus::read_jsonl::<types::ManifestRow>(&args.manifest)?
        .into_iter().find(|m| m.id == args.doc)
        .ok_or_else(|| format!("doc {:?} not found in {}", args.doc, args.manifest.display()))?;
    let loaded = corpus::load_doc(&row.corpus_path, row.units_file.as_deref(), args.corpus_root.as_deref(), &args.manifest)?;
    let raw_json = match args.input {
        Some(path) => corpus::read_file_str(&path)?,
        None => { let mut buf = String::new(); io::stdin().read_to_string(&mut buf).map_err(|e| format!("read stdin: {e}"))?; buf }
    };
    let parsed: place::ModelOutput = serde_json::from_str(&raw_json).map_err(|e| format!("parse input JSON: {e}"))?;
    let res = place::place_mentions(&row.id, &loaded.sha256, None, &loaded.text, &parsed.mentions);
    for f in &res.failed { eprintln!("unplaced (line {}): {}", f.raw.line, f.reason); }
    println!("{}", serde_json::to_string(&res.gold).map_err(|e| e.to_string())?);
    Ok(res.failed.is_empty())
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(err) => { eprintln!("error: {err}"); ExitCode::from(2) }
    }
}

fn run(cli: Cli) -> Result<bool, String> {
    match cli.command {
        Command::Annotate(args) => annotate::run(args),
        Command::Compare { reference, candidate } => compare::run(&reference, &candidate),
        Command::Place(args) => run_place(args),
        Command::Score(args) => score::run(args),
        Command::ScoreSpans { gold } => score::score_spans(&gold),
        Command::Status(args) => status::run(args),
    }
}
