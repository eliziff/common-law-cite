//! Annotate, score, and track citation benchmark gold (version3 inline-XML).

mod annotate;
mod compare;
mod prompt;
mod responses;
mod status;
use common_law_cite_cli::gold_packets::{corpus, lines, score, types, v3};
use score::ScoreArgs;

use clap::{Args, Parser, Subcommand};
use common_law_cite_data as _;
use std::{path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(name = "gold-packets", about = "Annotate, score, and track version3 citation benchmark gold")]
struct Cli { #[command(subcommand)] command: Command }

#[derive(Subcommand)]
enum Command {
    /// Annotate corpus documents via constrained v3 JSON schema (`claude`, `codex`, or `agy`) -> v3 JSONL
    Annotate(AnnotateArgs),
    /// Compare annotation fields and authority links, allowing a separately tagged pinpoint
    Compare { reference: PathBuf, candidate: PathBuf },
    /// Score common-law-cite against v3 gold JSONL across detection, fields, history, and resolution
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
pub(crate) struct StatusArgs {
    #[arg(long, default_value = "benchmarks/public/manifests")] pub(crate) manifest_dir: PathBuf,
    #[arg(long, default_value = "benchmarks/public/gold/version3")] pub(crate) gold_dir: PathBuf,
    #[arg(long)] pub(crate) corpus_root: Option<PathBuf>,
    #[arg(long)] pub(crate) verify: bool,
    #[arg(long, default_value_t = 16)] pub(crate) target: usize,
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
        Command::Score(args) => score::run(args),
        Command::ScoreSpans { gold } => score::score_spans(&gold),
        Command::Status(args) => status::run(args),
    }
}
