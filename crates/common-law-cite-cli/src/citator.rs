//! `common-law-cite citator` subcommands: `build`, `noteup`, `metrics`, `parallels`, `cocited`, `top`, `stats`.

use clap::{Parser, Subcommand};
use common_law_cite::{Authority, PinpointKind};
use common_law_cite_citator::{
    ingest::stream_inputs, BuildOptions, Citator, CitatorBuilder, NoteUpQuery, SignalFilter, SortOrder,
};
use serde::Serialize;
use std::io::{self, Write};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "common-law-cite citator", about = "Build and query compact .cites citator indexes")]
pub struct CitatorCli {
    #[arg(long, global = true)]
    pretty: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Build a .cites index from a folder of text files or JSONL corpus.
    Build {
        /// Input files or directories.
        inputs: Vec<PathBuf>,
        /// Output .cites index path.
        #[arg(short, long)]
        out: PathBuf,
        /// Read inputs as JSON Lines (`{"id","text","citation","court","date","ownCitations"}`).
        #[arg(long)]
        jsonl: bool,
        /// Worker thread count (0 = auto).
        #[arg(long, default_value_t = 0)]
        threads: usize,
        /// Index only case-law citations (default indexes all keyed authorities).
        #[arg(long)]
        cases_only: bool,
        /// Skip resolving short-form, ibid., and supra references.
        #[arg(long)]
        no_resolve: bool,
    },
    /// Note up an authority (citation string or canonical key) against a .cites index.
    Noteup {
        index: PathBuf,
        citation: String,
        #[arg(long)]
        court: Option<String>,
        #[arg(long)]
        min_court_level: Option<u8>,
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        pinpoint: Option<String>,
        #[arg(long)]
        pinpoint_kind: Option<String>,
        /// Signal filter: `all`, `negative`, or `positive`.
        #[arg(long, default_value = "all")]
        signal: String,
        #[arg(long)]
        no_parallels: bool,
        #[arg(long)]
        full_only: bool,
        #[arg(long)]
        exclude_quotes: bool,
        /// Sort order: `date`, `date_asc`, `count`, or `court`.
        #[arg(long, default_value = "date")]
        sort: String,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },
    /// Show citation metrics and treatment counts for one or more citations.
    Metrics {
        index: PathBuf,
        citations: Vec<String>,
        #[arg(long)]
        no_parallels: bool,
    },
    /// Show all corpus-discovered parallel citation keys for an authority.
    Parallels {
        index: PathBuf,
        citation: String,
    },
    /// Show authorities most frequently co-cited with a citation.
    Cocited {
        index: PathBuf,
        citation: String,
        #[arg(long)]
        authority: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Show the most-cited authorities in the index.
    Top {
        index: PathBuf,
        #[arg(long)]
        authority: Option<String>,
        #[arg(long, default_value_t = 25)]
        limit: usize,
    },
    /// Show index-wide statistics.
    Stats {
        index: PathBuf,
    },
}

fn parse_authority(s: &str) -> Result<Authority, String> {
    serde_json::from_value(serde_json::Value::String(s.to_ascii_lowercase()))
        .map_err(|_| format!("unknown authority {s:?} (try case, statute, regulation, constitution, journal)"))
}

fn parse_pin_kind(s: &str) -> Result<PinpointKind, String> {
    serde_json::from_value(serde_json::Value::String(s.to_ascii_lowercase()))
        .map_err(|_| format!("unknown pinpoint kind {s:?} (try paragraph, page, section, article, rule)"))
}

fn emit_json<T: Serialize>(value: &T, pretty: bool) -> Result<(), String> {
    let mut out = io::stdout().lock();
    let res = if pretty {
        serde_json::to_writer_pretty(&mut out, value)
    } else {
        serde_json::to_writer(&mut out, value)
    };
    res.map_err(|e| e.to_string())?;
    writeln!(out).map_err(|e| e.to_string())
}

pub fn run(args: impl IntoIterator<Item = String>) -> Result<(), String> {
    let cli = CitatorCli::try_parse_from(args).map_err(|e| {
        let _ = e.print();
        if e.use_stderr() { String::new() } else { "HELP".into() }
    });
    let cli = match cli {
        Ok(c) => c,
        Err(ref s) if s == "HELP" => return Ok(()),
        Err(e) => return Err(e),
    };
    match cli.cmd {
        Cmd::Build { inputs, out, jsonl, threads, cases_only, no_resolve } => {
            if inputs.is_empty() { return Err("provide at least one input file or directory".into()); }
            let docs = stream_inputs(inputs, jsonl).map_err(|e| e.to_string())?;
            let opts = BuildOptions {
                threads,
                resolve: !no_resolve,
                authorities: cases_only.then(|| vec![Authority::Case]),
                ..BuildOptions::default()
            };
            let stats = CitatorBuilder::build_to_path(&out, &opts, docs, |n, m, s| {
                eprintln!("{n} docs, {m} mentions ({s:.1}s)");
            }).map_err(|e| e.to_string())?;
            emit_json(&stats, cli.pretty)
        }
        Cmd::Noteup {
            index, citation, court, min_court_level, from, to, pinpoint, pinpoint_kind,
            signal, no_parallels, full_only, exclude_quotes, sort, limit, offset,
        } => {
            let citator = Citator::open(&index).map_err(|e| e.to_string())?;
            let signal = match signal.to_ascii_lowercase().as_str() {
                "all" => SignalFilter::All,
                "negative" | "neg" => SignalFilter::Negative,
                "positive" | "pos" => SignalFilter::Positive,
                other => return Err(format!("unknown --signal {other:?} (use all, negative, positive)")),
            };
            let sort = match sort.to_ascii_lowercase().as_str() {
                "date" | "date_desc" => SortOrder::DateDesc,
                "date_asc" => SortOrder::DateAsc,
                "count" | "occurrences" => SortOrder::OccurrencesDesc,
                "court" | "court_level" => SortOrder::CourtLevelDesc,
                other => return Err(format!("unknown --sort {other:?} (use date, date_asc, count, court)")),
            };
            let pinpoint_kind = pinpoint_kind.as_deref().map(parse_pin_kind).transpose()?;
            let res = citator.noteup(&citation, &NoteUpQuery {
                include_parallels: !no_parallels,
                include_resolved: !full_only,
                exclude_quotes,
                court,
                min_court_level,
                date_from: from,
                date_to: to,
                signal,
                pinpoint,
                pinpoint_kind,
                sort,
                limit,
                offset,
            });
            emit_json(&res, cli.pretty)
        }
        Cmd::Metrics { index, citations, no_parallels } => {
            let citator = Citator::open(&index).map_err(|e| e.to_string())?;
            let out: Vec<_> = citations.iter().map(|c| citator.metrics(c, !no_parallels)).collect();
            emit_json(&out, cli.pretty)
        }
        Cmd::Parallels { index, citation } => {
            let citator = Citator::open(&index).map_err(|e| e.to_string())?;
            emit_json(&citator.parallels(&citation), cli.pretty)
        }
        Cmd::Cocited { index, citation, authority, limit } => {
            let citator = Citator::open(&index).map_err(|e| e.to_string())?;
            let auth = authority.as_deref().map(parse_authority).transpose()?;
            emit_json(&citator.co_cited(&citation, auth, limit), cli.pretty)
        }
        Cmd::Top { index, authority, limit } => {
            let citator = Citator::open(&index).map_err(|e| e.to_string())?;
            let auth = authority.as_deref().map(parse_authority).transpose()?;
            emit_json(&citator.top_authorities(auth, limit), cli.pretty)
        }
        Cmd::Stats { index } => {
            let citator = Citator::open(&index).map_err(|e| e.to_string())?;
            emit_json(&citator.stats(), cli.pretty)
        }
    }
}
