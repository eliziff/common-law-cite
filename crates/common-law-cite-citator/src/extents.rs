//! Native multi-threaded Rust work-extents harvester emitting `common_law_cite::extents::register`
//! packs (`N` neutral paragraphs, `V` reporter/journal volume page bounds, `S` statute section ranges).
//!
//! Also provides [`harvest_corpus`] to run both [`AliasDiscoverer`](crate::AliasDiscoverer) and
//! [`ExtentsHarvester`] in a single parallel pass over a corpus (`alias_keys: false`).

use crate::aliases::{
    collect_doc_alias_evidence, AliasCollector, AliasOptions, AliasReport, DenseExtents,
    DocAliasEvidence,
};
use crate::build::{court_info, extract_own_keys_with, resolve_full, DocInput, DocSource};
use crate::CitatorError;
use common_law_cite::{extract_into, Form, Options, PinpointKind, Scratch};
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Instant;

/// Volume-bounding convention for inferring a report's last page from the next confirmed first page.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ExtentMode {
    /// Commonwealth / Canadian convention: a report ends on the page before the next report's first page (`next - 1`).
    #[default]
    Commonwealth,
    /// US convention: a report typically ends on the same page the next report opens (`next`),
    /// skipping decision-numbered volumes (`avg gap < 1.5`) and sparse gaps (`> max_us_span`).
    Us,
}

/// Configuration for [`ExtentsHarvester`].
#[derive(Clone, Debug)]
pub struct ExtentOptions {
    /// Number of worker threads (`0` = available CPU threads).
    pub threads: usize,
    /// Page-bounding convention (`Commonwealth` or `Us`).
    pub mode: ExtentMode,
    /// Minimum distinct citing works required to treat a cited first page as confirmed (`default: 2`).
    pub min_citers: u32,
    /// Maximum gap allowed between consecutive first pages in [`ExtentMode::Us`] (`default: 350`).
    pub max_us_span: u32,
    /// Base extraction options (`alias_keys` is forced `false`, `resolve` forced `true`).
    pub extract_options: Options,
}

impl Default for ExtentOptions {
    fn default() -> Self {
        Self {
            threads: 0,
            mode: ExtentMode::Commonwealth,
            min_citers: 2,
            max_us_span: 350,
            extract_options: Options {
                resolve: true,
                alias_keys: false,
                notes: Some(Vec::new()),
                ..Options::default()
            },
        }
    }
}

/// Summary metrics for an extents harvest run.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtentsStats {
    pub docs: u32,
    pub neutral_decisions: u32,
    pub volumes: u32,
    pub reports: u32,
    pub bounded_reports: u32,
    pub statutes: u32,
    pub pack_bytes: u64,
    pub bytes_text: u64,
    pub seconds: f64,
    pub mb_per_sec: f64,
}

/// Complete output of [`ExtentsHarvester::harvest`].
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtentsReport {
    pub stats: ExtentsStats,
    /// Delta-encoded TSV pack (`N`/`V`/`S` lines) accepted directly by `common_law_cite::extents::register`.
    pub pack: String,
}

/// Fast native judgment paragraph-extent estimator for callers without precomputed outlines.
/// Scans line-leading `[N]` and `¶ N` markers and applies the `words <= paragraphs * 1000` guard.
pub fn estimate_paragraphs(text: &str) -> Option<u32> {
    let mut best = 0u32;
    let mut distinct: FxHashSet<u32> = FxHashSet::default();
    for line in text.lines() {
        let s = line.trim_start();
        let num = if let Some(rest) = s.strip_prefix('[') {
            let end = rest.find(']')?;
            if end == 0 || end > 4 {
                continue;
            }
            let after = &rest[end + 1..];
            if !after.is_empty() && !after.starts_with(|c: char| c.is_whitespace()) {
                continue;
            }
            rest[..end].parse::<u32>().ok()
        } else if let Some(rest) = s.strip_prefix('¶') {
            let rest = rest.trim_start();
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if digits.is_empty() || digits.len() > 4 {
                continue;
            }
            digits.parse::<u32>().ok()
        } else {
            None
        };
        if let Some(n) = num {
            if n == 0 || n > 9_999 {
                continue;
            }
            distinct.insert(n);
            if n > best {
                best = n;
            }
        }
    }
    if best == 0 || distinct.len() < 2 {
        return None;
    }
    // Reject sparse outliers (e.g. a lone `[2019]` footnote/year marker in an unnumbered decision).
    if best as usize > distinct.len() * 4 + 10 {
        // Fall back to highest sequential cluster value.
        let mut nums: Vec<u32> = distinct.into_iter().collect();
        nums.sort_unstable();
        let mut seq_max = 0u32;
        for w in nums.windows(2) {
            if w[1] <= w[0] + 10 {
                seq_max = w[1];
            } else if seq_max > 0 {
                break;
            }
        }
        best = seq_max;
    }
    if best == 0 {
        return None;
    }
    let words = text.split_whitespace().count();
    (words <= (best as usize) * 1000).then_some(best)
}

/// Fast native statute section-range estimator for callers without precomputed statute outlines.
pub fn estimate_sections(text: &str) -> Option<(u32, u32)> {
    let mut low = u32::MAX;
    let mut high = 0u32;
    let mut count = 0u32;
    for line in text.lines() {
        let s = line.trim_start();
        let rest = s
            .strip_prefix("Section ")
            .or_else(|| s.strip_prefix("section "))
            .or_else(|| s.strip_prefix("Article "))
            .or_else(|| s.strip_prefix("s. "))
            .unwrap_or(s);
        let digits_len = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits_len == 0 || digits_len > 5 {
            continue;
        }
        let after = &rest[digits_len..];
        let valid_sep = after.starts_with(" (")
            || after.starts_with(". ")
            || after.starts_with(".\t")
            || (after.starts_with(' ') && after[1..].starts_with(|c: char| c.is_ascii_uppercase() || c == '('));
        if !valid_sep {
            continue;
        }
        if let Ok(n) = rest[..digits_len].parse::<u32>() {
            if n == 0 || (1800..=2100).contains(&n) && count == 0 {
                continue;
            }
            low = low.min(n);
            high = high.max(n);
            count += 1;
        }
    }
    (count >= 1 && low <= high).then_some((low, high))
}

fn parse_pin_page_high(first_num: Option<u32>, loc: &str) -> Option<u32> {
    let mut best = first_num;
    if let Some((a, b)) = loc.split_once('-').or_else(|| loc.split_once('\u{2013}')).or_else(|| loc.split_once('\u{2014}')) {
        let a_digits: String = a.chars().skip_while(|c| !c.is_ascii_digit()).take_while(char::is_ascii_digit).collect();
        let b_digits: String = b.chars().skip_while(|c| !c.is_ascii_digit()).take_while(char::is_ascii_digit).collect();
        if !a_digits.is_empty() && !b_digits.is_empty() {
            let end_val = if b_digits.len() < a_digits.len() {
                let prefix = &a_digits[..a_digits.len() - b_digits.len()];
                format!("{prefix}{b_digits}").parse::<u32>().ok()
            } else {
                b_digits.parse::<u32>().ok()
            };
            if let Some(v) = end_val {
                best = Some(best.map_or(v, |cur| cur.max(v)));
            }
        }
    }
    best
}

fn split_paged_key(key: &str) -> Option<(&str, u32)> {
    let rest = key.strip_prefix("4:")?;
    if let Some(jrest) = rest.strip_prefix("journal:") {
        let slug = jrest.split(':').next()?;
        if slug.is_empty() || slug.len() > 32 {
            return None;
        }
    } else if !rest.starts_with("reporter:") {
        return None;
    }
    let (vol, page_s) = rest.rsplit_once(':')?;
    if page_s.is_empty() || !page_s.bytes().all(|b| b.is_ascii_digit()) || (page_s.len() > 1 && page_s.starts_with('0')) {
        return None;
    }
    let page = page_s.parse::<u32>().ok()?;
    (page > 0).then_some((vol, page))
}

fn split_neutral_key(key: &str) -> Option<(&str, &str, u32)> {
    let rest = key.strip_prefix("4:neutral:")?;
    let mut parts = rest.split(':');
    let year = parts.next()?;
    let court = parts.next()?;
    let num_s = parts.next()?;
    if parts.next().is_some() || num_s.is_empty() || !num_s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let num = num_s.parse::<u32>().ok()?;
    Some((court, year, num))
}

pub(crate) struct DocExtentEvidence {
    text_bytes: u64,
    /// Neutral `(court, year, number, paragraphs)` entries.
    neutral_paras: Vec<(String, String, u32, u32)>,
    /// Own paged entries `(volume_no_ver, page, explicit_last_page, paragraphs)`.
    own_paged: Vec<(String, u32, Option<u32>, Option<u32>)>,
    /// Own statute/regulation section bounds `(key_no_ver, low, high)`.
    own_statutes: Vec<(String, u32, u32)>,
    /// Cited paged works `(volume_no_ver, page, max_pin_page)` (deduped per citing document).
    cited_paged: Vec<(String, u32, u32)>,
}

pub(crate) fn collect_doc_extent_evidence(
    doc: &DocInput,
    view: &common_law_cite::ResolvedView<'_>,
    own_keys: &[(String, String)],
) -> DocExtentEvidence {
    let words = doc.text.split_whitespace().count();
    let paragraphs = match doc.paragraphs {
        Some(p) if p > 0 && (words == 0 || words <= (p as usize) * 1000) => Some(p),
        Some(_) => None,
        None if matches!(doc.source, DocSource::Decision | DocSource::Opinion | DocSource::Unknown) => {
            estimate_paragraphs(&doc.text)
        }
        None => None,
    };
    let explicit_last = doc.last_page.or_else(|| {
        doc.first_page
            .zip(doc.page_count)
            .filter(|&(_, c)| c > 0)
            .map(|(f, c)| f + c - 1)
    });
    let sections = match (doc.section_low, doc.section_high) {
        (Some(lo), Some(hi)) if hi >= lo => Some((lo, hi)),
        _ if doc.source == DocSource::Statute => estimate_sections(&doc.text),
        _ => None,
    };

    let mut own_set: FxHashSet<&str> = FxHashSet::default();
    let mut neutral_paras = Vec::new();
    let mut own_paged = Vec::new();
    let mut own_statutes = Vec::new();

    for (k, _) in own_keys {
        own_set.insert(k.as_str());
        if let Some((court, year, num)) = split_neutral_key(k) {
            if let Some(p) = paragraphs {
                neutral_paras.push((court.to_owned(), year.to_owned(), num, p));
            }
        } else if let Some((vol, page)) = split_paged_key(k) {
            let last = explicit_last.filter(|&l| l >= page);
            own_paged.push((vol.to_owned(), page, last, paragraphs));
        } else if let Some(rest) = k.strip_prefix("4:") {
            if let Some((lo, hi)) = sections.filter(|_| rest.starts_with("statute:") || rest.starts_with("regulation:")) {
                own_statutes.push((rest.to_owned(), lo, hi));
            }
        }
    }

    let cites = view.cites();
    let all_pins = view.pins();
    let mut cited_map: FxHashMap<(&str, u32), u32> = FxHashMap::default();
    for rc in cites {
        let target = if rc.form == Form::Full {
            rc
        } else {
            let Some(t) = resolve_full(cites, rc) else { continue };
            t
        };
        let Some(key) = view.cite_structural_key(target).filter(|k| !k.is_empty()) else {
            continue;
        };
        if own_set.contains(key) {
            continue;
        }
        let Some((vol, page)) = split_paged_key(key) else {
            continue;
        };
        let mut pin_high = 0u32;
        for p in &all_pins[rc.pins_range()] {
            if p.kind == PinpointKind::Page {
                if let Some(v) = parse_pin_page_high(p.first_num, view.pin_locator(p)) {
                    pin_high = pin_high.max(v);
                }
            }
        }
        cited_map
            .entry((vol, page))
            .and_modify(|h| *h = (*h).max(pin_high))
            .or_insert(pin_high);
    }

    let cited_paged = cited_map
        .into_iter()
        .map(|((vol, page), pin_high)| (vol.to_owned(), page, pin_high))
        .collect();

    DocExtentEvidence {
        text_bytes: doc.text.len() as u64,
        neutral_paras,
        own_paged,
        own_statutes,
        cited_paged,
    }
}

#[derive(Default)]
struct StartEntry {
    citers: u32,
    owners: u32,
    open: bool,
    pin_high: u32,
    explicit_last: Option<u32>,
    paragraphs: Option<u32>,
}

#[derive(Default)]
pub(crate) struct ExtentsCollector {
    docs: u32,
    bytes_text: u64,
    /// `(court, year) -> (decision_number -> max_paragraphs)`
    neutrals: BTreeMap<(String, String), BTreeMap<u32, u32>>,
    /// `volume_no_ver -> (first_page -> StartEntry)`
    volumes: BTreeMap<String, BTreeMap<u32, StartEntry>>,
    /// `statute_key_no_ver -> (low, high)`
    statutes: BTreeMap<String, (u32, u32)>,
}

impl ExtentsCollector {
    pub(crate) fn push(&mut self, ev: DocExtentEvidence) {
        self.docs += 1;
        self.bytes_text += ev.text_bytes;
        for (court, year, num, paras) in ev.neutral_paras {
            self.neutrals
                .entry((court, year))
                .or_default()
                .entry(num)
                .and_modify(|p| *p = (*p).max(paras))
                .or_insert(paras);
        }
        for (vol, page, last, paras) in ev.own_paged {
            let entry = self.volumes.entry(vol).or_default().entry(page).or_default();
            entry.owners += 1;
            if let Some(l) = last {
                entry.explicit_last = Some(entry.explicit_last.map_or(l, |cur| cur.max(l)));
            } else {
                entry.open = true;
            }
            if let Some(p) = paras {
                entry.paragraphs = Some(entry.paragraphs.map_or(p, |cur| cur.max(p)));
            }
        }
        for (key, lo, hi) in ev.own_statutes {
            self.statutes
                .entry(key)
                .and_modify(|(cur_lo, cur_hi)| {
                    *cur_lo = (*cur_lo).min(lo);
                    *cur_hi = (*cur_hi).max(hi);
                })
                .or_insert((lo, hi));
        }
        for (vol, page, pin_high) in ev.cited_paged {
            let entry = self.volumes.entry(vol).or_default().entry(page).or_default();
            entry.citers += 1;
            if pin_high > entry.pin_high {
                entry.pin_high = pin_high;
            }
        }
    }

    pub(crate) fn finish(self, options: &ExtentOptions, started: Instant) -> ExtentsReport {
        let mut lines: Vec<String> = Vec::new();
        let mut neutral_decisions = 0u32;

        // 1. Neutral decision paragraph extents (`N\tcourt\tyear\tgap:paras,...`).
        for ((court, year), nums) in self.neutrals {
            if nums.is_empty() {
                continue;
            }
            let mut line = format!("N\t{court}\t{year}\t");
            let mut prev = 0u32;
            for (idx, (num, paras)) in nums.into_iter().enumerate() {
                if idx > 0 {
                    line.push(',');
                }
                let gap = num - prev;
                prev = num;
                line.push_str(&format!("{gap}:{paras}"));
                neutral_decisions += 1;
            }
            lines.push(line);
        }

        // 2. Volume-bounded reporter and journal extents (`V\tvolume\tgap:span[:paras],...`).
        let mut volumes_emitted = 0u32;
        let mut reports_total = 0u32;
        let mut bounded_reports = 0u32;
        for (volume, pages) in self.volumes {
            let order: Vec<u32> = pages.keys().copied().collect();
            reports_total += order.len() as u32;
            if options.mode == ExtentMode::Us
                && order.len() >= 10
                && ((*order.last().unwrap() - order[0]) as f64 / (order.len() - 1) as f64) < 1.5
            {
                continue;
            }
            let confirmed: Vec<u32> = order
                .iter()
                .copied()
                .filter(|p| {
                    let e = &pages[p];
                    e.owners > 0 || e.citers >= options.min_citers
                })
                .collect();

            let mut row_items: Vec<(u32, Option<u32>, Option<u32>)> = Vec::new();
            for &page in &order {
                let found = &pages[&page];
                let shared = found.owners > 1 && found.open;
                let mut last = if shared { None } else { found.explicit_last };
                if last.is_none() && !shared {
                    let next_pos = confirmed.partition_point(|&other| other <= page);
                    if let Some(&next) = confirmed.get(next_pos) {
                        match options.mode {
                            ExtentMode::Commonwealth => {
                                let held = found.owners > 0 && pages[&next].owners > 0;
                                if held || found.pin_high < next {
                                    last = Some(next - 1);
                                }
                            }
                            ExtentMode::Us => {
                                if next - page <= options.max_us_span {
                                    last = Some(next);
                                }
                            }
                        }
                    }
                }
                if last.is_some() {
                    bounded_reports += 1;
                }
                if last.is_some() || found.paragraphs.is_some() {
                    row_items.push((page, last, found.paragraphs));
                }
            }
            if row_items.is_empty() {
                continue;
            }
            volumes_emitted += 1;
            let mut line = format!("V\t{volume}\t");
            let mut prev = 0u32;
            for (idx, (page, last, paras)) in row_items.into_iter().enumerate() {
                if idx > 0 {
                    line.push(',');
                }
                let gap = page - prev;
                prev = page;
                line.push_str(&gap.to_string());
                line.push(':');
                if let Some(l) = last {
                    line.push_str(&(l.saturating_sub(page)).to_string());
                }
                if let Some(p) = paras {
                    line.push(':');
                    line.push_str(&p.to_string());
                }
            }
            lines.push(line);
        }

        // 3. Statute / regulation section ranges (`S\tkey\tlow:high`).
        let statutes = self.statutes.len() as u32;
        for (key, (lo, hi)) in self.statutes {
            lines.push(format!("S\t{key}\t{lo}:{hi}"));
        }

        let pack = lines.join("\n");
        let seconds = started.elapsed().as_secs_f64();
        let stats = ExtentsStats {
            docs: self.docs,
            neutral_decisions,
            volumes: volumes_emitted,
            reports: reports_total,
            bounded_reports,
            statutes,
            pack_bytes: pack.len() as u64,
            bytes_text: self.bytes_text,
            seconds,
            mb_per_sec: if seconds > 0.0 {
                (self.bytes_text as f64 / 1_048_576.0) / seconds
            } else {
                0.0
            },
        };
        ExtentsReport { stats, pack }
    }
}

/// Multi-threaded streaming work-extents harvester.
pub struct ExtentsHarvester;

impl ExtentsHarvester {
    /// Stream documents across worker threads (with `alias_keys: false, resolve: true`) and produce
    /// an [`ExtentsReport`] whose `pack` can be loaded straight into `common_law_cite::extents::register`.
    pub fn harvest<I, F>(
        options: &ExtentOptions,
        docs: I,
        mut on_progress: F,
    ) -> Result<ExtentsReport, CitatorError>
    where
        I: IntoIterator<Item = DocInput>,
        I::IntoIter: Send,
        F: FnMut(u32, f64),
    {
        let started = Instant::now();
        let threads = if options.threads == 0 {
            std::thread::available_parallelism().map_or(4, std::num::NonZeroUsize::get)
        } else {
            options.threads.max(1)
        };
        let mut base_opts = options.extract_options.clone();
        base_opts.alias_keys = false;
        base_opts.resolve = true;

        let (job_tx, job_rx) = mpsc::sync_channel::<DocInput>(threads * 4);
        let job_rx = Arc::new(Mutex::new(job_rx));
        let (res_tx, res_rx) = mpsc::sync_channel::<DocExtentEvidence>(threads * 4);

        let mut collector = ExtentsCollector::default();
        let iter = docs.into_iter();
        std::thread::scope(|scope| {
            for _ in 0..threads {
                let (rx, tx, opts) = (Arc::clone(&job_rx), res_tx.clone(), &base_opts);
                std::thread::Builder::new()
                    .stack_size(32 << 20)
                    .spawn_scoped(scope, move || {
                        let mut scratch = Scratch::new();
                        loop {
                            let Ok(doc) = rx.lock().unwrap().recv() else { break };
                            let eff = scoped_opts_for_doc(&doc, opts);
                            let eff_ref = eff.as_ref().unwrap_or(opts);
                            let own_keys = extract_own_keys_with(&doc, eff_ref, &mut scratch);
                            let view = extract_into(&doc.text, eff_ref, &mut scratch);
                            let ev = collect_doc_extent_evidence(&doc, &view, &own_keys);
                            if tx.send(ev).is_err() {
                                break;
                            }
                        }
                    })
                    .expect("spawn extents worker");
            }
            drop(res_tx);

            let producer = scope.spawn(move || {
                for doc in iter {
                    if job_tx.send(doc).is_err() {
                        break;
                    }
                }
            });

            let mut n = 0u32;
            for ev in res_rx {
                collector.push(ev);
                n += 1;
                if n % 10_000 == 0 {
                    on_progress(n, started.elapsed().as_secs_f64());
                }
            }
            producer.join().expect("extents producer thread");
        });

        Ok(collector.finish(options, started))
    }
}

/// Run **both** [`AliasDiscoverer`](crate::AliasDiscoverer) and [`ExtentsHarvester`] in a single
/// parallel pass over `docs` (`alias_keys: false, resolve: true`), avoiding reading large corpora twice.
pub fn harvest_corpus<I, F>(
    alias_options: &AliasOptions,
    extent_options: &ExtentOptions,
    docs: I,
    mut on_progress: F,
) -> Result<(AliasReport, ExtentsReport), CitatorError>
where
    I: IntoIterator<Item = DocInput>,
    I::IntoIter: Send,
    F: FnMut(u32, f64),
{
    let started = Instant::now();
    let threads = if alias_options.threads != 0 {
        alias_options.threads.max(1)
    } else if extent_options.threads != 0 {
        extent_options.threads.max(1)
    } else {
        std::thread::available_parallelism().map_or(4, std::num::NonZeroUsize::get)
    };
    let mut base_opts = extent_options.extract_options.clone();
    base_opts.alias_keys = false;
    base_opts.resolve = true;

    let (job_tx, job_rx) = mpsc::sync_channel::<DocInput>(threads * 4);
    let job_rx = Arc::new(Mutex::new(job_rx));
    let (res_tx, res_rx) = mpsc::sync_channel::<(DocAliasEvidence, DocExtentEvidence)>(threads * 4);

    let mut alias_collector = AliasCollector::default();
    let mut extent_collector = ExtentsCollector::default();
    let iter = docs.into_iter();
    std::thread::scope(|scope| {
        for _ in 0..threads {
            let (rx, tx, opts) = (Arc::clone(&job_rx), res_tx.clone(), &base_opts);
            std::thread::Builder::new()
                .stack_size(32 << 20)
                .spawn_scoped(scope, move || {
                    let mut scratch = Scratch::new();
                    loop {
                        let Ok(doc) = rx.lock().unwrap().recv() else { break };
                        let eff = scoped_opts_for_doc(&doc, opts);
                        let eff_ref = eff.as_ref().unwrap_or(opts);
                        let own_keys = extract_own_keys_with(&doc, eff_ref, &mut scratch);
                        let view = extract_into(&doc.text, eff_ref, &mut scratch);
                        let a_ev = collect_doc_alias_evidence(&doc, &view, &own_keys);
                        let e_ev = collect_doc_extent_evidence(&doc, &view, &own_keys);
                        if tx.send((a_ev, e_ev)).is_err() {
                            break;
                        }
                    }
                })
                .expect("spawn harvest worker");
        }
        drop(res_tx);

        let producer = scope.spawn(move || {
            for doc in iter {
                if job_tx.send(doc).is_err() {
                    break;
                }
            }
        });

        let mut n = 0u32;
        for (a_ev, e_ev) in res_rx {
            alias_collector.push(a_ev);
            extent_collector.push(e_ev);
            n += 1;
            if n % 10_000 == 0 {
                on_progress(n, started.elapsed().as_secs_f64());
            }
        }
        producer.join().expect("harvest producer thread");
    });

    let extents_report = extent_collector.finish(extent_options, started);
    let dense = match &alias_options.extents_path {
        Some(p) => DenseExtents::load_path(p)?,
        None => DenseExtents::parse(&extents_report.pack),
    };
    let alias_report = alias_collector.finish(alias_options, Some(&dense), started);
    Ok((alias_report, extents_report))
}

fn scoped_opts_for_doc(doc: &DocInput, opts: &Options) -> Option<Options> {
    if !opts.jurisdiction_priority.is_empty() {
        return None;
    }
    let (_, c_jur) = court_info(doc.court.as_deref().unwrap_or(""));
    let jur = c_jur?;
    let mut prio = vec![jur.to_owned()];
    if let Some((parent, _)) = jur.split_once('-') {
        prio.push(parent.to_owned());
    }
    let mut o = opts.clone();
    o.jurisdiction_priority = prio;
    Some(o)
}
