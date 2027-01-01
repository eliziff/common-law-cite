//! `common-law-cite citator` subcommands: `build`, `noteup`, `metrics`, `parallels`, `cocited`, `top`, `stats`, `aliases`, `extents`.

use clap::{Parser, Subcommand};
use common_law_cite::{Authority, PinpointKind};
use common_law_cite_citator::{
    ingest::stream_inputs, is_valid_alias_key, key_canonical_rank, merge_alias_groups,
    AliasDiscoverer, AliasLedger, AliasOptions, AliasReport, BuildOptions, Citator, CitatorBuilder,
    DenseExtents, ExtentMode, ExtentOptions, ExtentsHarvester, NoteUpQuery, SignalFilter,
    SortOrder,
};
use serde::{de::DeserializeOwned, Serialize};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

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
        /// Minimum distinct documents required for an untrusted parallel-group link.
        #[arg(long, default_value_t = 1)]
        min_parallel_docs: u32,
        /// Optional extra alias-ledger TSV (`apart`/`typo`/`block` or `key_a\tkey_b`) appended to built-in ledger.
        #[arg(long)]
        ledger: Option<PathBuf>,
    },
    /// Discover evidence-gated parallel-citation aliases from a corpus (`alias_keys: false`).
    Aliases {
        /// Input files or directories.
        inputs: Vec<PathBuf>,
        /// Read inputs as JSON Lines.
        #[arg(long)]
        jsonl: bool,
        /// Optional output path (writes JSON or TSV report to disk and prints stats to stdout).
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Output format: `json` or `tsv`.
        #[arg(long, default_value = "json")]
        format: String,
        /// Minimum distinct documents required without own-case metadata.
        #[arg(long, default_value_t = 2)]
        min_docs: u32,
        /// Optional lower document threshold for court decisions (e.g. `1` for decision-trusted, journal-agreed mode).
        #[arg(long)]
        min_decision_docs: Option<u32>,
        /// Allow OCR-only journal pairs without non-OCR support.
        #[arg(long)]
        allow_ocr_only: bool,
        /// Require at least one journal document to support co-cited pairs.
        #[arg(long)]
        require_journal_agreement: bool,
        /// Optional extra alias-ledger TSV appended to the built-in reviewed ledger.
        #[arg(long)]
        ledger: Option<PathBuf>,
        /// Optional `work-extents.txt(.gz)` pack for dense-volume page-ceiling filtering.
        #[arg(long)]
        extents: Option<PathBuf>,
        /// Worker thread count (0 = auto).
        #[arg(long, default_value_t = 0)]
        threads: usize,
    },
    /// Harvest decision paragraphs, reporter/journal volume bounds, and statute extents (`N`/`V`/`S` pack).
    Extents {
        /// Input files or directories.
        inputs: Vec<PathBuf>,
        /// Read inputs as JSON Lines.
        #[arg(long)]
        jsonl: bool,
        /// Optional output path for the TSV extents pack (prints stats JSON to stdout when set).
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Volume-bounding convention: `commonwealth` (`next - 1`) or `us` (`next`).
        #[arg(long, default_value = "commonwealth")]
        mode: String,
        /// Minimum distinct citing works to confirm a first page.
        #[arg(long, default_value_t = 2)]
        min_citers: u32,
        /// Worker thread count (0 = auto).
        #[arg(long, default_value_t = 0)]
        threads: usize,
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
    /// Audit and refresh a `registry/aliases.json` table with full-registry gates, built-in ledger, PAVA, and extents.
    RefreshAliases {
        /// Output `aliases.json` path (modified in place when `--base` is omitted).
        out: PathBuf,
        /// Optional base `aliases.json` path to read from (defaults to `out`).
        #[arg(long)]
        base: Option<PathBuf>,
        /// Optional fresh `AliasReport` JSON produced by `aliases` or `a2aj-citator --harvest`.
        #[arg(long)]
        discovered: Option<PathBuf>,
        /// Optional `work-extents.txt(.gz)` pack for dense-volume page-ceiling validation.
        #[arg(long)]
        extents: Option<PathBuf>,
        /// Optional extra alias-ledger TSV appended to the built-in reviewed ledger.
        #[arg(long)]
        ledger: Option<PathBuf>,
    },
}

fn parse_enum<T: DeserializeOwned>(s: &str, kind: &str, hint: &str) -> Result<T, String> {
    serde_json::from_value(serde_json::Value::String(s.to_ascii_lowercase()))
        .map_err(|_| format!("unknown {kind} {s:?} (try {hint})"))
}

fn open_inputs(inputs: Vec<PathBuf>, jsonl: bool) -> Result<Box<dyn Iterator<Item = common_law_cite_citator::DocInput> + Send>, String> {
    if inputs.is_empty() { return Err("provide at least one input file or directory".into()); }
    stream_inputs(inputs, jsonl).map_err(|e| e.to_string())
}

fn open_citator(index: &Path) -> Result<Citator, String> { Citator::open(index).map_err(|e| e.to_string()) }

fn load_ledger(extra: Option<&Path>) -> Result<AliasLedger, String> {
    let mut ledger = AliasLedger::builtin();
    if let Some(p) = extra { ledger.extend(AliasLedger::load_tsv(p).map_err(|e| e.to_string())?); }
    Ok(ledger)
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T, String> {
    serde_json::from_slice(&std::fs::read(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

fn emit_json<T: Serialize>(value: &T, pretty: bool) -> Result<(), String> {
    let mut out = io::stdout().lock();
    (if pretty { serde_json::to_writer_pretty(&mut out, value) } else { serde_json::to_writer(&mut out, value) }).map_err(|e| e.to_string())?;
    writeln!(out).map_err(|e| e.to_string())
}

fn json_strs(v: &serde_json::Value) -> impl Iterator<Item = &str> {
    v.as_array().into_iter().flatten().filter_map(serde_json::Value::as_str)
}

pub fn run(args: impl IntoIterator<Item = String>) -> Result<(), String> {
    let cli = match CitatorCli::try_parse_from(args) {
        Ok(c) => c,
        Err(e) => { let _ = e.print(); return if e.use_stderr() { Err(String::new()) } else { Ok(()) }; }
    };
    match cli.cmd {
        Cmd::Build { inputs, out, jsonl, threads, cases_only, no_resolve, min_parallel_docs, ledger } => {
            let opts = BuildOptions {
                threads, resolve: !no_resolve, authorities: cases_only.then(|| vec![Authority::Case]),
                min_parallel_docs, ledger: load_ledger(ledger.as_deref())?, ..BuildOptions::default()
            };
            let stats = CitatorBuilder::build_to_path(&out, &opts, open_inputs(inputs, jsonl)?, |n, m, s| {
                eprintln!("{n} docs, {m} mentions ({s:.1}s)");
            }).map_err(|e| e.to_string())?;
            emit_json(&stats, cli.pretty)
        }
        Cmd::Aliases {
            inputs, jsonl, out, format, min_docs, min_decision_docs, allow_ocr_only, require_journal_agreement, ledger, extents, threads,
        } => {
            let opts = AliasOptions {
                threads, min_docs, min_decision_docs, require_non_ocr: !allow_ocr_only, require_journal_agreement,
                ledger: load_ledger(ledger.as_deref())?, extents_path: extents, ..AliasOptions::default()
            };
            let report = AliasDiscoverer::discover(&opts, open_inputs(inputs, jsonl)?, |n, s| eprintln!("aliases: {n} docs ({s:.1}s)"))
                .map_err(|e| e.to_string())?;
            let is_tsv = match format.to_ascii_lowercase().as_str() {
                "json" => false, "tsv" => true,
                other => return Err(format!("unknown --format {other:?} (use json or tsv)")),
            };
            if let Some(path) = out {
                let bytes = if is_tsv { report.to_tsv().into_bytes() }
                    else if cli.pretty { serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())? }
                    else { serde_json::to_vec(&report).map_err(|e| e.to_string())? };
                std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
                emit_json(&report.stats, cli.pretty)
            } else if is_tsv {
                io::stdout().lock().write_all(report.to_tsv().as_bytes()).map_err(|e| e.to_string())
            } else {
                emit_json(&report, cli.pretty)
            }
        }
        Cmd::Extents { inputs, jsonl, out, mode, min_citers, threads } => {
            let mode = match mode.to_ascii_lowercase().as_str() {
                "commonwealth" | "ca" => ExtentMode::Commonwealth, "us" => ExtentMode::Us,
                other => return Err(format!("unknown --mode {other:?} (use commonwealth or us)")),
            };
            let opts = ExtentOptions { threads, mode, min_citers, ..ExtentOptions::default() };
            let report = ExtentsHarvester::harvest(&opts, open_inputs(inputs, jsonl)?, |n, s| eprintln!("extents: {n} docs ({s:.1}s)"))
                .map_err(|e| e.to_string())?;
            if let Some(path) = out {
                std::fs::write(&path, &report.pack).map_err(|e| e.to_string())?;
                emit_json(&report.stats, cli.pretty)
            } else {
                let mut stdout = io::stdout().lock();
                stdout.write_all(report.pack.as_bytes()).map_err(|e| e.to_string())?;
                writeln!(stdout).map_err(|e| e.to_string())
            }
        }
        Cmd::Noteup {
            index, citation, court, min_court_level, from, to, pinpoint, pinpoint_kind,
            signal, no_parallels, full_only, exclude_quotes, sort, limit, offset,
        } => {
            let signal = match signal.to_ascii_lowercase().as_str() {
                "all" => SignalFilter::All, "negative" | "neg" => SignalFilter::Negative, "positive" | "pos" => SignalFilter::Positive,
                other => return Err(format!("unknown --signal {other:?} (use all, negative, positive)")),
            };
            let sort = match sort.to_ascii_lowercase().as_str() {
                "date" | "date_desc" => SortOrder::DateDesc, "date_asc" => SortOrder::DateAsc,
                "count" | "occurrences" => SortOrder::OccurrencesDesc, "court" | "court_level" => SortOrder::CourtLevelDesc,
                other => return Err(format!("unknown --sort {other:?} (use date, date_asc, count, court)")),
            };
            let pinpoint_kind = pinpoint_kind.as_deref().map(|s| parse_enum::<PinpointKind>(s, "pinpoint kind", "paragraph, page, section, article, rule")).transpose()?;
            let res = open_citator(&index)?.noteup(&citation, &NoteUpQuery {
                include_parallels: !no_parallels, include_resolved: !full_only, exclude_quotes, court, min_court_level,
                date_from: from, date_to: to, signal, pinpoint, pinpoint_kind, sort, limit, offset,
            });
            emit_json(&res, cli.pretty)
        }
        Cmd::Metrics { index, citations, no_parallels } => {
            let citator = open_citator(&index)?;
            emit_json(&citations.iter().map(|c| citator.metrics(c, !no_parallels)).collect::<Vec<_>>(), cli.pretty)
        }
        Cmd::Parallels { index, citation } => emit_json(&open_citator(&index)?.parallels(&citation), cli.pretty),
        Cmd::Cocited { index, citation, authority, limit } => {
            let auth = authority.as_deref().map(|s| parse_enum::<Authority>(s, "authority", "case, statute, regulation, constitution, journal")).transpose()?;
            emit_json(&open_citator(&index)?.co_cited(&citation, auth, limit), cli.pretty)
        }
        Cmd::Top { index, authority, limit } => {
            let auth = authority.as_deref().map(|s| parse_enum::<Authority>(s, "authority", "case, statute, regulation, constitution, journal")).transpose()?;
            emit_json(&open_citator(&index)?.top_authorities(auth, limit), cli.pretty)
        }
        Cmd::Stats { index } => emit_json(&open_citator(&index)?.stats(), cli.pretty),
        Cmd::RefreshAliases { out, base, discovered, extents, ledger } => {
            let eff_ledger = load_ledger(ledger.as_deref())?;
            let summary = refresh_aliases_json(base.as_deref().unwrap_or(out.as_path()), &out, discovered.as_deref(), extents.as_deref(), &eff_ledger)?;
            emit_json(&summary, cli.pretty)
        }
    }
}

fn is_fcr_vol_as_fc_neutral(target_key: &str, citation: &str) -> bool {
    let Some(rest) = target_key.strip_prefix("4:neutral:") else { return false };
    let mut it = rest.split(':');
    let (_, Some("fc"), Some("1" | "2" | "3" | "4"), None) = (it.next(), it.next(), it.next(), it.next()) else { return false };
    let c = citation.trim();
    c.starts_with('[') || c.contains("F.C") || c.contains("C.F") || c.contains("C. F.") || c.contains("R.C.F")
}

fn is_legacy_yearless_yv_key(alias_key: &str, target_key: &str) -> bool {
    let target_yr = target_key
        .split(':')
        .find(|s| s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse::<i32>().ok());
    let mut it = alias_key.split(':');
    let (Some("4"), Some("reporter"), Some(rid), Some(ser), Some(vol), Some(_), None) =
        (it.next(), it.next(), it.next(), it.next(), it.next(), it.next(), it.next()) else { return false };
    match (rid, ser, vol) {
        ("or", "or", "1" | "2" | "3") => target_yr.is_none_or(|y| (1931..=1973).contains(&y)),
        ("crappr", "crappr" | "crapprs", "1" | "2") => target_yr.is_some_and(|y| y >= 1996),
        ("tlr", "tlr", "1" | "2") => target_yr.is_some_and(|y| (1951..=1952).contains(&y)),
        ("mcgill-s-afr-lr", "safrlr", "1" | "2" | "3" | "4" | "5")
        | ("mcgill-ilrm", "ilrm", "1" | "2")
        | ("mcgill-lloyd-s-lr", "lloydslr", "1" | "2")
        | ("mcgill-flr", "flr", "1" | "2") => true,
        _ => false,
    }
}

fn refresh_aliases_json(
    base_path: &Path,
    out_path: &Path,
    disc_path: Option<&Path>,
    extents_path: Option<&Path>,
    ledger: &AliasLedger,
) -> Result<serde_json::Value, String> {
    use serde_json::{Map, Value};
    use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

    let mut data: Value = read_json(base_path)?;
    let dense = extents_path.map(|p| DenseExtents::load_path(p).map_err(|e| e.to_string())).transpose()?;
    let disc: Option<AliasReport> = disc_path.map(read_json).transpose()?;

    // 1. Sync `blockedForms` with `ledger.blocked_forms`.
    let mut blocked_set: BTreeSet<String> = json_strs(&data["blockedForms"]).map(str::to_owned).collect();
    blocked_set.extend(ledger.blocked_forms.iter().cloned());

    let alr_dsc: HashMap<String, u32> = data["aliases"].as_object().into_iter().flatten()
        .map(|(rec, val)| (rec.clone(), val.get("distinct_source_count").and_then(Value::as_u64).unwrap_or(0) as u32))
        .collect();

    // Track display citations and ALR records per key across both base and discovered tables.
    let (mut best_citation, mut key_records, mut base_heads) = (HashMap::new(), HashMap::<String, Vec<String>>::new(), HashSet::new());
    let mut old_targets: Vec<(String, String, Vec<String>)> = Vec::new();
    for (ak, val) in data["targets"].as_object().into_iter().flatten() {
        let (tk, cit) = (val["key"].as_str().unwrap_or("").to_owned(), val["citation"].as_str().unwrap_or("").to_owned());
        let recs: Vec<String> = json_strs(&val["records"]).map(str::to_owned).collect();
        if is_fcr_vol_as_fc_neutral(&tk, &cit) || is_legacy_yearless_yv_key(ak, &tk) || is_legacy_yearless_yv_key(&tk, ak) { continue; }
        if !cit.is_empty() { best_citation.entry(tk.clone()).or_insert(cit); }
        base_heads.insert(tk.clone());
        if !(recs.len() == 1 && recs[0] == "inventory") { key_records.insert(ak.clone(), recs.clone()); }
        old_targets.push((ak.clone(), tk, recs));
    }

    // 2. Priority-ordered undirected/directed edges fed into 2-cycle-free `merge_alias_groups`:
    //    Tier 0: Reviewed corrections (`reviews[form].status == "corrected"`) take highest precedence
    //    Tier 1: Fresh harvest (`own_docs` DESC, `support_docs` DESC)
    //    Tier 2: ALR-backed base edges (`max_dsc` DESC so high-support ALR beats typos/noise)
    //    Tier 3: `inventory`-only base edges
    let mut edges: Vec<(String, String)> = Vec::new();

    if let (Some(revs), Some(alr_obj)) = (data["reviews"].as_object(), data["aliases"].as_object()) {
        let mut scratch = common_law_cite::Scratch::new();
        let ca_opts = common_law_cite::Options {
            alias_keys: false,
            resolve: false,
            jurisdiction_priority: vec!["ca".into()],
            ..common_law_cite::Options::default()
        };
        let key_ca = |text: &str, sc: &mut common_law_cite::Scratch| -> Option<String> {
            let view = common_law_cite::extract_into(text, &ca_opts, sc);
            let mut only = None;
            for rc in view.cites().iter().filter(|c| c.form == common_law_cite::Form::Full) {
                if only.is_some() {
                    return None;
                }
                only = Some(rc);
            }
            only.and_then(|rc| view.cite_structural_key(rc).map(str::to_owned))
        };
        for (form, rev) in revs {
            if rev.get("status").and_then(Value::as_str) != Some("corrected") {
                continue;
            }
            let Some(canon_cit) = rev.get("canonicalCitation").and_then(Value::as_str) else { continue };
            let Some(obs_cit) = alr_obj
                .get(form)
                .and_then(|v| v.get("alias").or_else(|| v.get("observed_citation")))
                .and_then(Value::as_str)
            else {
                continue;
            };
            if let (Some(ak), Some(tk)) = (key_ca(obs_cit, &mut scratch), key_ca(canon_cit, &mut scratch)) {
                if ak != tk {
                    best_citation.insert(tk.clone(), canon_cit.to_owned());
                    edges.push((ak, tk));
                }
            }
        }
    }

    if let Some(report) = &disc {
        let mut fresh: Vec<(&String, &common_law_cite_citator::DiscoveredAlias)> = report.targets.iter().collect();
        fresh.sort_by(|(ka, a), (kb, b)| {
            b.own_docs
                .cmp(&a.own_docs)
                .then_with(|| b.support_docs.cmp(&a.support_docs))
                .then_with(|| ka.cmp(kb))
        });
        for (ak, item) in fresh {
            if ak == &item.key || is_fcr_vol_as_fc_neutral(&item.key, &item.citation) {
                continue;
            }
            if !item.citation.is_empty() {
                best_citation.insert(item.key.clone(), item.citation.clone());
            }
            if !item.alias_citation.is_empty() {
                best_citation.entry(ak.clone()).or_insert_with(|| item.alias_citation.clone());
            }
            edges.push((ak.clone(), item.key.clone()));
        }
    }

    let mut tiered: Vec<(u8, u32, String, String)> = Vec::new();
    let normalize_post2004_fcr = |k: String| -> String {
        if let Some(rest) = k.strip_prefix("4:reporter:fcr:fc:") {
            if rest.split_once(':').is_some_and(|(yr_s, _)| yr_s.parse::<i32>().is_ok_and(|y| y >= 2004)) {
                return format!("4:reporter:fcr:fcr:{rest}");
            }
        }
        k
    };
    for (raw_ak, raw_tk, records) in old_targets {
        let (ak, tk) = (normalize_post2004_fcr(raw_ak), normalize_post2004_fcr(raw_tk));
        if ak == tk { continue; }
        let is_inv_only = records.len() == 1 && records[0] == "inventory";
        if !is_inv_only && !records.is_empty() {
            let entry = key_records.entry(ak.clone()).or_default();
            for r in &records { if !entry.contains(r) { entry.push(r.clone()); } }
        }
        let (tier, dsc) = if is_inv_only {
            let is_official_ca = ak.starts_with("4:reporter:scr:") || (ak.starts_with("4:reporter:fcr:") && !tk.contains(":fca-au:"));
            (if is_official_ca { 0 } else { 2 }, 0)
        } else {
            let max_dsc = records.iter().filter_map(|r| alr_dsc.get(r).copied()).max().unwrap_or(0);
            (if max_dsc >= 3 { 1 } else { 3 }, max_dsc)
        };
        tiered.push((tier, dsc, ak, tk));
    }
    tiered.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| key_canonical_rank(&a.2).cmp(&key_canonical_rank(&b.2)))
            .then_with(|| a.2.cmp(&b.2))
    });
    edges.extend(tiered.into_iter().map(|(_, _, ak, tk)| (ak, tk)));

    // 3. Merge into 2-cycle-free, gate-verified, PAVA-cleaned equivalence groups!
    let (groups, reject_counts) = merge_alias_groups(&edges, ledger, dense.as_ref(), 1, 3, 32);

    // 4. Elect one canonical head per group (lowest rank -> existing base head -> has display citation -> lex).
    let mut final_targets: BTreeMap<String, (String, String, Vec<String>)> = BTreeMap::new();
    let mut identities = 0usize;
    for members in groups {
        if members.len() < 2 {
            continue;
        }
        identities += 1;
        let head = members
            .iter()
            .min_by(|a, b| {
                key_canonical_rank(a)
                    .cmp(&key_canonical_rank(b))
                    .then_with(|| base_heads.contains(b.as_str()).cmp(&base_heads.contains(a.as_str())))
                    .then_with(|| best_citation.contains_key(b.as_str()).cmp(&best_citation.contains_key(a.as_str())))
                    .then_with(|| a.cmp(b))
            })
            .unwrap()
            .clone();
        let head_cit = best_citation.get(&head).cloned().unwrap_or_else(|| head.clone());
        for m in members {
            if m == head {
                continue;
            }
            let recs = key_records.get(&m).cloned().unwrap_or_else(|| vec!["inventory".to_owned()]);
            final_targets.insert(m, (head.clone(), head_cit.clone(), recs));
        }
    }

    // Map surviving ALR records -> `(head_key, head_citation)`.
    let mut surviving_rec_target: HashMap<String, (String, String)> = HashMap::new();
    for (tk, tcit, recs) in final_targets.values() {
        for rec in recs {
            if rec != "inventory" {
                surviving_rec_target.insert(rec.clone(), (tk.clone(), tcit.clone()));
            }
        }
    }

    // 5. Rebuild `observed` cleanly: drop blocked forms, drop `no_identity` rows (already in `unresolved`),
    //    drop typo/invalid targets, and sync surviving rows to their canonical head.
    let mut new_unresolved: BTreeMap<String, Value> = data["unresolved"].as_object().into_iter().flatten()
        .filter(|(_, v)| v.as_str() != Some("pruned_by_alias_gates"))
        .map(|(k, v)| (k.clone(), v.clone())).collect();
    let mut new_observed: Map<String, Value> = Map::new();
    let (mut obs_dropped_blocked, mut obs_dropped_no_identity, mut obs_dropped_gated) = (0usize, 0usize, 0usize);
    let reg = common_law_cite::registry::registry();
    if let Some(obs_obj) = data["observed"].as_object() {
        let mut sorted_obs: Vec<(&String, &Value)> = obs_obj.iter().collect();
        sorted_obs.sort_by_key(|(k, _)| *k);
        for (folded, entry) in sorted_obs {
            if blocked_set.contains(folded) { obs_dropped_blocked += 1; continue; }
            let recs: Vec<&str> = json_strs(&entry["records"]).collect();
            if recs.iter().all(|r| new_unresolved.get(*r).and_then(Value::as_str) == Some("no_identity")) { obs_dropped_no_identity += 1; continue; }
            let keep_recs: Vec<&str> = recs.into_iter().filter(|r| surviving_rec_target.contains_key(*r)).collect();
            if keep_recs.is_empty() { obs_dropped_gated += 1; continue; }
            let (tk, tcit) = surviving_rec_target[keep_recs[0]].clone();
            if ledger.is_typo(&tk) || !is_valid_alias_key(&tk) || is_fcr_vol_as_fc_neutral(&tk, &tcit) { obs_dropped_gated += 1; continue; }
            let mut new_entry = entry.clone();
            let mut court_val = new_entry["court"].as_str().unwrap_or("").to_owned();
            if let Some(target_ct) = tk.strip_prefix("4:neutral:").and_then(|r| r.split(':').nth(1)) {
                court_val = target_ct.to_owned();
            } else if let Some(rep) = tk.strip_prefix("4:reporter:").and_then(|r| r.split(':').next()).and_then(|rid| reg.reporter(rid)) {
                if !rep.courts().is_empty() && !rep.courts().iter().any(|c| c == court_val) {
                    if let Some(first) = rep.courts().first() { court_val = first.to_owned(); }
                }
            }
            match folded.as_str() { "20crr2d152" => court_val = "abca".into(), "40or2d660" => court_val = "onca".into(), _ => {} }
            new_entry["key"] = Value::String(tk);
            new_entry["citation"] = Value::String(tcit);
            new_entry["court"] = Value::String(court_val);
            new_entry["records"] = Value::Array(keep_recs.into_iter().map(|s| Value::String(s.to_owned())).collect());
            new_observed.insert(folded.clone(), new_entry);
        }
    }

    // 6. Account for every ALR source record.
    let mut accounted: HashSet<String> = data["reviews"].as_object().into_iter().flatten().map(|(k, _)| k.clone()).collect();
    for vals in data["conflicts"].as_object().into_iter().flatten().map(|(_, v)| v) {
        accounted.extend(json_strs(vals).map(str::to_owned));
    }
    accounted.extend(new_unresolved.keys().cloned());
    accounted.extend(surviving_rec_target.keys().cloned());
    for entry in new_observed.values() { accounted.extend(json_strs(&entry["records"]).map(str::to_owned)); }
    let mut pruned_records = 0usize;
    for rec in data["aliases"].as_object().into_iter().flatten().map(|(k, _)| k) {
        if !accounted.contains(rec) { new_unresolved.insert(rec.clone(), Value::String("pruned_by_alias_gates".into())); pruned_records += 1; }
    }

    // 7. Serialize updated sections deterministically.
    let targets_json: Map<String, Value> = final_targets.iter()
        .map(|(ak, (tk, tcit, recs))| (ak.clone(), serde_json::json!({ "key": tk, "citation": tcit, "records": recs })))
        .collect();
    data["targets"] = Value::Object(targets_json);
    data["observed"] = Value::Object(new_observed);
    data["blockedForms"] = Value::Array(blocked_set.into_iter().map(Value::String).collect());
    data["unresolved"] = Value::Object(new_unresolved.into_iter().collect());

    std::fs::write(out_path, serde_json::to_vec(&data).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "identities": identities,
        "targets": final_targets.len(),
        "observed": data["observed"].as_object().map_or(0, Map::len),
        "blockedForms": data["blockedForms"].as_array().map_or(0, Vec::len),
        "unresolved": data["unresolved"].as_object().map_or(0, Map::len),
        "prunedAlrRecords": pruned_records,
        "obsDroppedBlocked": obs_dropped_blocked,
        "obsDroppedNoIdentity": obs_dropped_no_identity,
        "obsDroppedGated": obs_dropped_gated,
        "rejectedEdgeCounts": reject_counts,
    }))
}
