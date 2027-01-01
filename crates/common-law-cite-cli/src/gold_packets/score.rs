pub mod resolution;
mod lookup;
use super::corpus::{load_doc, read_file_str, read_jsonl};
use super::types::{cite_body, span_bounds, span_str, CharText, DocGold, ManifestRow, Mention, MentionRole, SourceRole, TextSpan};
use clap::Args;
use std::path::PathBuf;

#[derive(Args)]
pub struct ScoreArgs {
    #[arg(long)] pub gold: PathBuf,
    #[arg(long)] pub limit_per_jurisdiction: Option<std::num::NonZeroUsize>,
    #[arg(long)] pub manifest: PathBuf,
    #[arg(long)] pub extents_pack: Option<PathBuf>,
    #[arg(long)] pub corpus_root: Option<PathBuf>,
    #[arg(long)] pub out: Option<PathBuf>,
    #[arg(long)] pub dump_errors: bool,
    #[arg(long)] pub dump_misses: Option<PathBuf>,
    #[arg(long)] pub dump_diagnostics: Option<PathBuf>,
    #[arg(long)] pub scoped: bool,
    #[arg(long, default_value = "safe")] pub detection_tier: String,
    #[arg(long, default_value = "safe")] pub resolution_tier: String,
}
use common_law_cite::api::{extract, ExtractRequest, ExtractResponse};
use common_law_cite::model::{Citation, Form, NoteRange};
use common_law_cite::UnitRange;
use common_law_cite::{OffsetUnit, Options};
use resolution::{Outcome, Stats as ResolutionStats};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

fn extract_engine_cites(
    text: &str, notes: Vec<NoteRange>, units: Vec<UnitRange>, jurisdiction_priority: Vec<String>,
    detection_tier: common_law_cite::Tier, resolution_tier: common_law_cite::Tier,
) -> Result<ExtractResponse, String> {
    let options = Options {
        resolve: true, notes: (!notes.is_empty()).then_some(notes), units: (!units.is_empty()).then_some(units),
        jurisdiction_priority, detection_tier, resolution_tier, ..Options::default()
    };
    extract(&ExtractRequest { text: text.to_owned(), options, offset_unit: OffsetUnit::Char })
        .map_err(|e| format!("extract error: {e}"))
}

#[derive(Serialize)]
struct DetectionStats { docs: usize, gold: usize, pred: usize, tp: usize, precision_pct: f64, recall_pct: f64, f1_pct: f64 }

#[derive(Default, Serialize)]
struct RoleRecallStats { gold: usize, recalled: usize, recall_pct: f64 }

#[derive(Default, Serialize)]
struct ScopeRecall { external: CitationRecall, internal: CitationRecall, self_header: RoleRecallStats }

#[derive(Default, Serialize)]
struct ByQuotation<T> { quoted: T, unquoted: T }

impl<T> ByQuotation<T> {
    // Group after matching. A reference can cite a source on either side of a quotation.
    fn for_mention(&mut self, m: &Mention) -> &mut T { if m.quoted { &mut self.quoted } else { &mut self.unquoted } }
}

#[derive(Default, Serialize)]
struct CitationRecall {
    all: RoleRecallStats, introducing: RoleRecallStats, name_only: RoleRecallStats, unlabeled_source: RoleRecallStats,
    parallel: RoleRecallStats, repeated_full: RoleRecallStats, references: RoleRecallStats, table_of_authorities: RoleRecallStats,
}

impl CitationRecall {
    fn add(&mut self, m: &Mention, hit: bool) {
        let role = match (m.role, m.source_role) {
            (MentionRole::Src, Some(SourceRole::Introducing)) => &mut self.introducing,
            (MentionRole::Src, Some(SourceRole::Parallel)) => &mut self.parallel,
            (MentionRole::Src, Some(SourceRole::RepeatedFull)) => &mut self.repeated_full,
            (MentionRole::Src, Some(SourceRole::NameOnly)) => &mut self.name_only,
            (MentionRole::Src, None) => &mut self.unlabeled_source,
            (MentionRole::Ref, _) => &mut self.references,
            (MentionRole::Toa | MentionRole::SelfHeader, _) => &mut self.table_of_authorities,
        };
        self.all.add(hit);
        role.add(hit);
    }
}

impl RoleRecallStats {
    fn add(&mut self, hit: bool) { self.gold += 1; self.recalled += usize::from(hit); self.recall_pct = pct(self.recalled, self.gold); }
}

#[derive(Default)]
struct OverlapByType { all: BTreeMap<String, RoleRecallStats>, full: BTreeMap<String, RoleRecallStats>, cited: BTreeMap<String, RoleRecallStats> }

impl OverlapByType {
    fn record(&mut self, ty: &str, m: &Mention, hit: bool) {
        self.all.entry(ty.to_owned()).or_default().add(hit);
        if is_full_source(m, ty) { self.full.entry(ty.to_owned()).or_default().add(hit); }
        if m.role == MentionRole::Src && m.cite.is_some() { self.cited.entry(ty.to_owned()).or_default().add(hit); }
    }
}

fn is_full_source(m: &Mention, ty: &str) -> bool {
    m.role == MentionRole::Src && m.source_role != Some(SourceRole::NameOnly) && (ty != "case" || m.cite.is_some())
}

fn fields_overlap(m: &Mention, ps: usize, pe: usize) -> bool {
    m.all_fields().any(|g| ps < g.end && g.start < pe)
}

fn cluster_map(response: &ExtractResponse) -> HashMap<usize, usize> {
    response.authorities.iter().enumerate().flat_map(|(id, group)| group.iter().map(move |&idx| (idx, id))).collect()
}

fn collect_input_files(path: &Path) -> Result<Vec<std::path::PathBuf>, String> {
    if !path.is_dir() { return Ok(vec![path.to_path_buf()]); }
    Ok(super::corpus::jurisdiction_files(path)?.into_values().collect())
}

#[derive(Default, Serialize)]
struct SpanFieldStats { gold: usize, pred_with_field: usize, exact_tp: usize, recall_pct: f64, precision_pct: f64 }

#[derive(Serialize)]
struct HistoryStats { gold_with_cue: usize, cue_recalled: usize, cue_recall_pct: f64, gold_with_target: usize, target_right: usize, target_pct: f64 }

#[derive(Serialize)]
struct ClusteringStats {
    total_non_first_src: usize,
    both_detected: usize,
    linked: usize,
    linked_pct: f64,
    merged_clusters: usize,
    pure_clusters: usize,
    impure_clusters: usize,
    cluster_purity_pct: f64,
    merged_full_links: usize,
    false_merges: usize,
    precision_pct: f64,
}

fn full_member_gold_auth(ms: &[Mention], exact_gi: Option<usize>, p: &Citation) -> Option<(usize, usize)> {
    if let Some(gi) = exact_gi {
        return ms[gi].auth.map(|a| (a, gi));
    }
    let core = p.core();
    let (ps, pe) = (core.start, core.end);
    let exact = ms.iter().any(|m| m.all_fields().any(|s| (s.start, s.end) == (ps, pe)));
    let mut found: Option<(usize, usize)> = None;
    for (gi, m) in ms.iter().enumerate() {
        let (ov, comp, flen) = m.all_fields()
            .map(|s| (super::corpus::overlap_len(ps, pe, s.start, s.end), (ps, pe) == (s.start, s.end), s.end.saturating_sub(s.start)))
            .max_by_key(|&(ov, comp, _)| (ov, comp)).unwrap_or_default();
        if ov == 0 || (exact && !comp) || ov * 2 < flen { continue; }
        let a = m.auth?;
        if found.is_some_and(|(other, _)| other != a) { return None; }
        found = Some((a, gi));
    }
    found
}

struct ImpureCluster {
    cluster_idx: usize,
    members: Vec<(usize, usize, usize)>, // (cite_idx, gold_auth, gold_idx)
    false_merges: usize,
}

fn eval_cluster_precision(
    ms: &[Mention],
    response: &ExtractResponse,
    match_for_m: &[Option<usize>],
) -> (usize, usize, usize, usize, Vec<ImpureCluster>) {
    let mut exact_gi_by_pi: HashMap<usize, usize> = HashMap::new();
    for (gi, pi_opt) in match_for_m.iter().enumerate() {
        if let Some(pi) = *pi_opt { exact_gi_by_pi.entry(pi).or_insert(gi); }
    }
    let pi_by_index: HashMap<usize, usize> = response.citations.iter().enumerate().map(|(pi, c)| (c.index, pi)).collect();
    let (mut merged_clusters, mut pure_clusters, mut merged_full_links, mut false_merges) = (0usize, 0usize, 0usize, 0usize);
    let mut impure = Vec::new();
    for (cluster_idx, group) in response.authorities.iter().enumerate() {
        if group.len() < 2 { continue; }
        let mut mapped: Vec<(usize, usize, usize)> = Vec::new();
        for &c_idx in group {
            let Some(&pi) = pi_by_index.get(&c_idx) else { continue };
            let p = &response.citations[pi];
            if p.form != Form::Full { continue; }
            if let Some((a, gi)) = full_member_gold_auth(ms, exact_gi_by_pi.get(&pi).copied(), p) {
                mapped.push((pi, a, gi));
            }
        }
        if mapped.len() < 2 { continue; }
        merged_clusters += 1;
        merged_full_links += mapped.len() - 1;
        let mut counts: HashMap<usize, usize> = HashMap::new();
        for &(_, a, _) in &mapped { *counts.entry(a).or_insert(0) += 1; }
        if counts.len() == 1 {
            pure_clusters += 1;
        } else {
            let max_c = counts.values().copied().max().unwrap_or(1);
            let fm = mapped.len() - max_c;
            false_merges += fm;
            impure.push(ImpureCluster { cluster_idx, members: mapped, false_merges: fm });
        }
    }
    (merged_clusters, pure_clusters, merged_full_links, false_merges, impure)
}

#[derive(Default, Serialize)]
struct PrecisionGroup {
    total: usize,
    all_fields_exact: usize,
    core_exact_other_field_diff: usize,
    core_in_gold_cite: usize,
    core_boundary_mismatch: usize,
    other_field_overlap: usize,
    no_overlap: usize,
    core_usable_pct: f64,
    overlap_pct: f64,
}

impl PrecisionGroup {
    fn finish(&mut self) {
        self.core_usable_pct = pct(self.all_fields_exact + self.core_exact_other_field_diff + self.core_in_gold_cite, self.total);
        self.overlap_pct = pct(self.total.saturating_sub(self.no_overlap), self.total);
    }
}

#[derive(Default, Serialize)]
struct PrecisionBreakdown {
    all: PrecisionGroup,
    locatable_core: PrecisionGroup,
    docket: PrecisionGroup,
    named_or_ref: PrecisionGroup,
}

fn is_locatable_format(fmt: Option<Format>) -> bool {
    matches!(fmt, Some(Format::Neutral | Format::Reporter | Format::CanLii | Format::Database
        | Format::StatuteVolume | Format::RegulationSeries | Format::Code | Format::Url))
}

/// Core locatable Case or Legislation citation (neutral/reporter/CanLII/statute-volume/reg-series/code).
pub fn is_core_cl_cite(c: &Citation) -> bool {
    (matches!(c.authority, common_law_cite::model::Authority::Case) || c.authority.is_legislation())
        && matches!(c.format, Some(Format::Neutral | Format::Reporter | Format::CanLii
            | Format::StatuteVolume | Format::RegulationSeries | Format::Code))
}

/// Honest citation-detection hit for a core Case/Legislation prediction:
/// overlaps any gold mention of the matching authority class (ignoring `<name>`/`<cite>`/`<pin>` sub-tag splits).
pub fn core_cl_hit(doc: &DocGold, gold_ms: &[Mention], p: &Citation) -> bool {
    use super::types::AuthorityType;
    let want = if matches!(p.authority, common_law_cite::model::Authority::Case) {
        AuthorityType::Case
    } else {
        AuthorityType::Leg
    };
    let (ps, pe) = (p.core().start, p.core().end);
    let (es, ee) = (p.extent.start, p.extent.end);
    gold_ms.iter().any(|m| {
        let ov = fields_overlap(m, ps, pe) || fields_overlap(m, es, ee);
        if !ov { return false; }
        match m.auth.and_then(|a| doc.authorities.get(&a).copied()) {
            Some(ty) => ty == want,
            None => true,
        }
    })
}

fn classify_pred_overlap<'a>(p: &Citation, ms: &'a [Mention]) -> (bool, bool, bool, Option<&'a TextSpan>) {
    let core = p.core();
    let (ps, pe) = (core.start, core.end);
    let (mut has_ov, mut core_exact, mut core_in, mut best_bound) = (false, false, false, None);
    for m in ms {
        if !fields_overlap(m, ps, pe) { continue; }
        has_ov = true;
        for g in m.cite.iter().chain(m.extra_cites.iter()) {
            if body_matches(g, p) || (ps == g.start && pe == g.end) { core_exact = true; break; }
            else if g.start <= ps && pe <= g.end { core_in = true; }
            else if ps < g.end && g.start < pe { best_bound = Some(g); }
        }
        if core_exact { break; }
    }
    (has_ov, core_exact, core_in, best_bound)
}

impl PrecisionBreakdown {
    fn record(&mut self, p: &Citation, exact: bool, ms: &[Mention]) {
        let bucket = if is_locatable_format(p.format) { &mut self.locatable_core }
            else if p.format == Some(Format::Docket) { &mut self.docket }
            else { &mut self.named_or_ref };
        let outcome = if exact { 0 } else {
            let (has_ov, core_exact, core_in, best_bound) = classify_pred_overlap(p, ms);
            if !has_ov { 5 } else if core_exact { 1 } else if core_in { 2 } else if best_bound.is_some() { 3 } else { 4 }
        };
        for target in [&mut self.all, bucket] {
            target.total += 1;
            match outcome {
                0 => target.all_fields_exact += 1,
                1 => target.core_exact_other_field_diff += 1,
                2 => target.core_in_gold_cite += 1,
                3 => target.core_boundary_mismatch += 1,
                4 => target.other_field_overlap += 1,
                _ => target.no_overlap += 1,
            }
        }
    }
    fn finish(&mut self) {
        self.all.finish();
        self.locatable_core.finish();
        self.docket.finish();
        self.named_or_ref.finish();
    }
}

fn cite_subtype(ty: &str, m: &Mention) -> &'static str {
    let has = |t: &str| m.cite_tags.iter().any(|x| x == t);
    if !m.cite_tags.is_empty() {
        return match ty {
            "case" => {
                if has("series") && (has("pages") || has("volume")) { "reported_case" }
                else if (has("court") || has("series")) && has("number") && !has("docket") { "neutral_case" }
                else if has("docket") { "unreported_docket" }
                else if has("url") { "url_only" }
                else { "unreported_date_court_or_other" }
            }
            "leg" => {
                if has("chapter") { "chapter_statute" }
                else if has("series") && (has("number") || has("pages") || has("volume")) { "series_code_or_reg" }
                else if has("number") { "numbered_act_or_instrument" }
                else if has("url") { "url_only" }
                else { "date_or_other" }
            }
            _ => "other",
        };
    }
    "v2_untagged"
}

#[derive(Serialize)]
struct ScoreReport {
    gold_file: String,
    docs: usize,
    total_mentions: usize,
    detection: DetectionStats,
    detection_overlap: DetectionStats,
    precision_breakdown: PrecisionBreakdown,
    v3_case_recall_by_kind: BTreeMap<String, RoleRecallStats>,
    v3_leg_recall_by_kind: BTreeMap<String, RoleRecallStats>,
    recall_by_scope: ScopeRecall,
    recall_by_quotation: ByQuotation<CitationRecall>,
    lookup: lookup::Report,
    by_shape: BTreeMap<String, RoleRecallStats>,
    by_authority_type: BTreeMap<String, RoleRecallStats>,
    overlap_by_authority_type: BTreeMap<String, RoleRecallStats>,
    overlap_full_by_authority_type: BTreeMap<String, RoleRecallStats>,
    overlap_cited_by_authority_type: BTreeMap<String, RoleRecallStats>,
    style: SpanFieldStats,
    cite: SpanFieldStats,
    pinpoint: SpanFieldStats,
    short_form: SpanFieldStats,
    history: HistoryStats,
    clustering: ClusteringStats,
    resolution_overall: ResolutionStats,
    resolution_by_quotation: ByQuotation<ResolutionStats>,
    resolution_by_reference_fields: BTreeMap<String, ResolutionStats>,
    resolution_by_authority_type: BTreeMap<String, ResolutionStats>,
    resolution_by_jurisdiction: BTreeMap<String, ResolutionStats>,
    resolution_by_bucket: BTreeMap<String, ResolutionStats>,
    resolution_by_era: BTreeMap<String, ResolutionStats>,
}

fn round2(v: f64) -> f64 { (v * 100.0).round() / 100.0 }
pub fn pct(num: usize, den: usize) -> f64 { if den > 0 { round2(100.0 * num as f64 / den as f64) } else { 0.0 } }

fn mention_shape_label(m: &Mention) -> &'static str {
    if m.role == MentionRole::Toa { "toa" } else if m.cite.is_some() { "has_cite" } else if m.name.is_some() { "name_only" } else { "pin_only" }
}

fn authority_type_label(doc_gold: &DocGold, m: &Mention) -> &'static str {
    m.auth.and_then(|a| doc_gold.authorities.get(&a)).map_or("untyped", |ty| ty.as_str())
}

use common_law_cite::model::{Format, Span};
#[cfg(test)]
use common_law_cite::model::PinpointKind;

fn code_section(c: &Citation) -> Option<&str> {
    (c.format == Some(Format::Code) || c.form == Form::Unknown).then_some(c.fields.section.as_deref()).flatten()
}

fn code_pin_tail(c: &Citation) -> Option<&Span> {
    let cs = c.cite.as_ref()?;
    c.pin.as_ref().filter(|s| s.start == cs.end)
}

fn pin_matches(g: &TextSpan, c: &Citation) -> bool {
    if code_section(c).is_none() {
        return c.pin.as_ref().is_some_and(|p| (p.start, p.end, &p.text) == (g.start, g.end, &g.text));
    }
    // Code citations store the section inside the token and may continue directly into a separate printed subdivision phrase.
    let cs = c.core();
    let mut section = cs.text.as_str();
    if let Some(series) = c.fields.series.as_deref() {
        let Some((_, suffix)) = section.rsplit_once(series) else { return false; };
        section = suffix.trim_start();
    }
    let tail = code_pin_tail(c);
    g.start + section.chars().count() == cs.end && g.end == tail.map_or(cs.end, |s| s.end)
        && g.text.strip_prefix(section) == Some(tail.map_or("", |s| s.text.as_str()))
}

fn cite(c: &Citation) -> Option<(usize, usize)> {
    use common_law_cite::model::ParentheticalKind::{Court, Date};
    let cs = c.cite.as_ref()?;
    let end = c.parentheticals.iter().filter(|p| matches!(p.kind, Court | Date) && p.span.start >= cs.end)
        .map(|p| p.span.end).max().unwrap_or(cs.end);
    if end == cs.end {
        let (start, end, _) = cite_body(cs.start, end, &cs.text);
        return Some((start, end));
    }
    Some((cs.start, end))
}

// Some annotations include the section or page in the body as well as in pin. Others annotate only the reporter in cite.
fn body_matches(g: &TextSpan, c: &Citation) -> bool {
    let Some(cs) = c.cite.as_ref() else { return false; };
    let (gs, ge, value) = g.body();
    if cite(c) == Some((gs, ge)) {
        // A court/date extension is sliced from the verified source.
        return ge > cs.end || cite_body(cs.start, cs.end, &cs.text).2 == value;
    }
    if g.start != cs.start || cite(c).is_some_and(|(_, end)| end > cs.end) { return false; }
    if c.format == Some(Format::Code) {
        return c.fields.series.as_ref().is_some_and(|series| g.text.ends_with(series) && cs.text.starts_with(&g.text));
    }
    c.form == Form::Short && cs.text.rsplit_once(" at ").is_some_and(|(reporter, _)| reporter.trim_end_matches(',') == g.text)
}

fn field_range(i: usize, s: &TextSpan) -> (usize, usize) {
    if i == 1 { let (start, end, _) = s.body(); (start, end) } else { (s.start, s.end) }
}

// One printed citation may name several authorities. Count the four written fields once, keeping original row indices.
pub fn positions(m: &Mention) -> [Option<(usize, usize)>; 4] {
    let fields = m.fields();
    std::array::from_fn(|i| fields[i].map(|s| field_range(i, s)))
}

pub fn occurrences(ms: &[Mention]) -> impl Iterator<Item = (usize, &Mention)> {
    let mut seen = std::collections::HashSet::with_capacity(ms.len());
    ms.iter().enumerate().filter(move |(_, m)| seen.insert(positions(m)))
}

fn native_range(p: &Citation, field: usize) -> Option<(usize, usize)> {
    let range = |s: &Span| (s.start, s.end);
    match field {
        0 => p.name.as_ref().map(range),
        1 => cite(p),
        2 if code_section(p).is_some() => {
            let cs = p.core();
            Some((cs.start, code_pin_tail(p).map_or(cs.end, |s| s.end)))
        }
        2 => p.pin.as_ref().map(range),
        _ => p.short_def.as_ref().map(range),
    }
}

pub fn external(doc: &DocGold, c: &Citation) -> bool {
    let core = c.core();
    let fields = std::iter::once((core.start, core.end))
        .chain((0..4).filter_map(|i| native_range(c, i)))
        .chain(c.pinpoints.iter().map(|pin| (pin.span.start, pin.span.end)));
    !doc.only_internal(fields)
}

fn match_predictions(ms: &[Mention], preds: &[Citation], totals: &mut [SpanFieldStats; 4]) -> Vec<Option<usize>> {
    score_fields(ms, preds, totals, native_range, body_matches, pin_matches)
}

// Each field can earn credit once, even if another field on the same
// citation is wrong. A whole mention must match a single prediction.
fn score_fields<P>(
    ms: &[Mention], preds: &[P], totals: &mut [SpanFieldStats; 4],
    range: impl Fn(&P, usize) -> Option<(usize, usize)>,
    body_matches: impl Fn(&TextSpan, &P) -> bool,
    pin_matches: impl Fn(&TextSpan, &P) -> bool,
) -> Vec<Option<usize>> {
    let mut pairs = vec![None; ms.len()];
    let mut fields = std::collections::HashSet::new();
    // Body variants share their start. Pinpoint labels may precede the value.
    let key = |i: usize, start: usize, end: usize| (i, if i == 1 { start } else { end });
    let mut index = HashMap::new();
    for (gi, m) in occurrences(ms) {
        for (i, span) in positions(m).into_iter().enumerate() {
            if let Some((start, end)) = span {
                if fields.insert((i, start, end)) { totals[i].gold += 1; }
                index.entry(key(i, start, end)).or_insert_with(Vec::new).push(gi);
            }
        }
    }
    for (pi, p) in preds.iter().enumerate() {
        let mut candidates = Vec::new();
        for (i, stat) in totals.iter_mut().enumerate() {
            let Some((start, end)) = range(p, i) else { continue };
            stat.pred_with_field += 1;
            if let Some(indices) = index.get(&key(i, start, end)) { candidates.extend_from_slice(indices); }
        }
        candidates.sort_unstable();
        candidates.dedup();
        let mut used = [false, false, false, false];
        let mut paired = false;
        for gi in candidates {
            let mut complete = true;
            for (i, g) in ms[gi].fields().into_iter().enumerate() {
                let Some(g) = g else {
                    complete &= range(p, i).is_none();
                    continue;
                };
                let hit = match i {
                    1 => body_matches(g, p),
                    2 => pin_matches(g, p),
                    _ => range(p, i) == Some((g.start, g.end)),
                };
                complete &= hit;
                let (start, end) = field_range(i, g);
                if hit && !used[i] && fields.remove(&(i, start, end)) {
                    totals[i].exact_tp += 1;
                    used[i] = true;
                }
            }
            if complete && !paired && pairs[gi].is_none() {
                pairs[gi] = Some(pi);
                paired = true;
            }
        }
    }
    pairs
}

fn is_clustered(p: &Citation, fp: &Citation, clusters: &HashMap<usize, usize>, include_reverse: bool) -> bool {
    (p.parallel_group.is_some() && p.parallel_group == fp.parallel_group) || p.antecedent == Some(fp.index)
        || (fp.parallel_group.is_some() && p.antecedent == fp.parallel_group)
        || (include_reverse && (fp.antecedent == Some(p.index) || (p.antecedent.is_some() && p.antecedent == fp.antecedent)))
        || (p.key.is_some() && p.key == fp.key)
        || clusters.get(&p.index).is_some_and(|id| Some(id) == clusters.get(&fp.index))
}

#[derive(Default)]
struct CoreTotals {
    field_totals: [SpanFieldStats; 4],
    recall_by_quotation: ByQuotation<CitationRecall>,
    ov: OverlapByType,
    res_all: ResolutionStats,
    res_by_quotation: ByQuotation<ResolutionStats>,
    res_by_ref_fields: BTreeMap<String, ResolutionStats>,
}

fn res_entry<'a>(map: &'a mut BTreeMap<String, ResolutionStats>, key: &str) -> &'a mut ResolutionStats {
    map.entry(if key.is_empty() { "unknown" } else { key }.to_owned()).or_default()
}
fn push_capped<M>(entry: &mut (usize, Vec<String>), lim: usize, make: M) where M: FnOnce() -> String {
    entry.0 += 1;
    if entry.1.len() < lim { entry.1.push(make()); }
}

#[derive(Default)]
struct DocEval<'a> {
    match_for_m: Vec<Option<usize>>, ov_hits: Vec<bool>,
    clusters: HashMap<usize, usize>, res: resolution::GradeResult<'a, Citation>,
}

impl CoreTotals {
    fn record_resolution(&mut self, m: &Mention, outcome: Outcome) {
        self.res_all.add(outcome);
        self.res_by_quotation.for_mention(m).add(outcome);
        res_entry(&mut self.res_by_ref_fields, &lookup::field_list(m.fields().map(|s| s.is_some()))).add(outcome);
    }
    fn record_extra_link(&mut self, m: Option<&Mention>, outcome: Outcome) {
        self.res_all.add_link(outcome);
        if let Some(m) = m {
            self.res_by_quotation.for_mention(m).add_link(outcome);
            res_entry(&mut self.res_by_ref_fields, &lookup::field_list(m.fields().map(|s| s.is_some()))).add_link(outcome);
        } else {
            self.res_by_quotation.unquoted.add_link(outcome);
            res_entry(&mut self.res_by_ref_fields, "no_gold_overlap").add_link(outcome);
        }
    }
    fn finish_fields(&mut self) {
        for field in &mut self.field_totals {
            field.recall_pct = pct(field.exact_tp, field.gold);
            field.precision_pct = pct(field.exact_tp, field.pred_with_field);
        }
    }
}

fn push_doc_sample(b: &mut Vec<String>, lim: usize, doc: &str, f: impl FnOnce() -> String) {
    if b.len() < lim && !b.iter().any(|s| s.starts_with(doc)) { b.push(f()); }
}
fn sorted_desc<K, V, O: Ord>(map: impl IntoIterator<Item = (K, V)>, key: impl Fn(&V) -> O) -> Vec<(K, V)> {
    let mut v: Vec<_> = map.into_iter().collect();
    v.sort_by_key(|(_, val)| std::cmp::Reverse(key(val)));
    v
}
fn print_list(header: &str, items: impl IntoIterator<Item = String>) {
    eprintln!("{header}");
    for item in items { eprintln!("  {item}"); }
}
fn print_grouped(header: &str, rows: impl IntoIterator<Item = (String, Vec<String>)>) {
    eprintln!("{header}");
    for (title, samples) in rows {
        eprintln!("-- {title} --");
        for sample in samples { eprintln!("    {sample}"); }
    }
}

fn detection_stats(docs: usize, gold: usize, pred: usize, tp: usize) -> DetectionStats {
    DetectionStats { docs, gold, pred, tp, precision_pct: pct(tp, pred), recall_pct: pct(tp, gold), f1_pct: pct(2 * tp, pred + gold) }
}

fn native_field_matches(i: usize, g: &TextSpan, p: &Citation, pred_r: Option<(usize, usize)>) -> bool {
    match i { 1 => body_matches(g, p), 2 => pin_matches(g, p), _ => pred_r == Some((g.start, g.end)) }
}

/// External extractors report only the fields they located in the input.
pub fn score_spans(path: &Path) -> Result<bool, String> {
    use std::io::BufRead;
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ExternalCitation {
        name: Option<(usize, usize)>, cite: Option<(usize, usize)>, reporter: Option<(usize, usize)>,
        pin: Option<(usize, usize)>, short: Option<(usize, usize)>, reference: Option<(usize, usize)>,
        target: Option<(usize, usize)>,
    }
    impl ExternalCitation {
        fn range(&self, i: usize) -> Option<(usize, usize)> { [self.name, self.cite, self.pin, self.short][i] }
        fn spans(&self) -> impl Iterator<Item = (usize, usize)> {
            [self.name, self.cite, self.pin, self.short, self.reporter, self.reference].into_iter().flatten()
        }
    }
    #[derive(serde::Deserialize)]
    struct Row { doc: String, text: String, predictions: Vec<ExternalCitation> }
    let raw_rows = read_raw_lines(path)?;
    let mut pending: HashMap<String, String> = HashMap::with_capacity(raw_rows.len());
    let count = raw_rows.len();
    for (doc_id, raw) in raw_rows {
        if pending.insert(doc_id, raw).is_some() { return Err("duplicate document in gold".into()); }
    }
    let mut core = CoreTotals::default();
    let (mut results, mut by_type) = (BTreeMap::new(), BTreeMap::new());
    let (mut gold, mut pred, mut matched, mut overlap_matched) = (0, 0, 0, 0);
    for line in std::io::stdin().lock().lines() {
        let mut row: Row = serde_json::from_str(&line.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        let raw_gold = pending.remove(row.doc.as_str()).ok_or_else(|| format!("unexpected document {}", row.doc))?;
        let text = CharText::new(row.text);
        let sha256 = super::corpus::sha256_hex(text.text.as_bytes());
        let mut doc = super::v3::load_row(&raw_gold, &text, &sha256)?;
        doc.check_source(&text, &sha256)?;
        for p in &mut row.predictions {
            if p.spans().chain(p.target).any(|(s, e)| s >= e || e > text.char_len()) || (p.target.is_some() && p.reference.is_none()) {
                return Err(format!("invalid character range or link in {}", row.doc));
            }
            if let Some((s, e)) = p.cite {
                let (start, end, _) = cite_body(s, e, text.slice(s, e).unwrap());
                p.cite = Some((start, end));
            }
        }
        row.predictions.retain(|p| !doc.only_internal(p.spans()));
        doc.retain_external();
        let pairs = score_fields(&doc.mentions, &row.predictions, &mut core.field_totals, ExternalCitation::range,
            |g, p| p.cite == Some((g.body().0, g.body().1)) || p.reporter == Some((g.start, g.end)),
            |g, p| p.pin == Some((g.start, g.end)));
        let refs = row.predictions.iter().filter_map(|p| p.reference.map(|(s, e)| (p, s, e)));
        let graded = resolution::grade(&doc.mentions, refs, |p| p.target, |p| p.target.is_some());
        for result in graded.rows {
            core.record_resolution(&doc.mentions[result.gold_index], result.outcome);
        }
        for extra in graded.extra {
            core.record_extra_link(extra.gold_index.map(|gi| &doc.mentions[gi]), extra.outcome);
        }
        pred += row.predictions.len();
        matched += pairs.iter().flatten().count();
        let ov_hits = overlap_hits_spans(&doc.mentions, row.predictions.iter().filter_map(|p| span_bounds(p.spans())));
        overlap_matched += ov_hits.iter().filter(|&&h| h).count();
        for ((gi, m), hit) in occurrences(&doc.mentions).zip(ov_hits) {
            core.recall_by_quotation.for_mention(m).add(m, pairs[gi].is_some());
            gold += 1;
            let ty = authority_type_label(&doc, m).to_owned();
            let counts = by_type.entry(ty.clone()).or_insert([0usize; 2]);
            counts[0] += 1;
            counts[1] += usize::from(pairs[gi].is_some());
            core.ov.record(&ty, m, hit);
        }
        results.insert(row.doc, serde_json::json!({"matches": pairs, "pred": row.predictions.len()}));
    }
    if !pending.is_empty() { return Err(format!("missing {} documents", pending.len())); }
    core.finish_fields();
    let [style, cite, pinpoint, short_form] = core.field_totals;
    println!(
        "{}",
        serde_json::json!({
            "style":style,"cite":cite,"pinpoint":pinpoint,"short_form":short_form,
            "detection": detection_stats(count, gold, pred, matched),
            "detection_overlap": detection_stats(count, gold, pred, overlap_matched),
            "recall_by_quotation": core.recall_by_quotation,
            "gold_exact_by_type": by_type,
            "overlap_by_authority_type": core.ov.all,
            "overlap_full_by_authority_type": core.ov.full,
            "overlap_cited_by_authority_type": core.ov.cited,
            "resolution_overall": core.res_all,
            "resolution_by_quotation": core.res_by_quotation,
            "resolution_by_reference_fields": core.res_by_ref_fields,
            "documents": results
        }));
    Ok(true)
}

/// Written span used for overlap matching against gold mentions: `cite` when present
/// (keeping parallel reporters distinct from the shared style of cause), else `extent`
/// (covering both `pin` and `name` on phrases like `s. 12 of that Act`).
pub(super) fn match_span(c: &Citation) -> &Span { c.cite.as_ref().unwrap_or(&c.extent) }

fn overlap_hits(ms: &[Mention], preds: &[Citation]) -> Vec<bool> {
    overlap_hits_spans(ms, preds.iter().map(|p| { let c = match_span(p); (c.start, c.end) }))
}

fn overlap_hits_spans(ms: &[Mention], spans: impl Iterator<Item = (usize, usize)>) -> Vec<bool> {
    let occs: Vec<_> = occurrences(ms).map(|(_, m)| m).collect();
    let mut used = vec![false; occs.len()];
    for (ps, pe) in spans {
        if let Some(pos) = occs.iter().enumerate().position(|(idx, m)| !used[idx] && fields_overlap(m, ps, pe)) {
            used[pos] = true;
        }
    }
    used
}

#[cfg(test)]
fn score_doc_set(
    gold_file: String,
    docs: &[DocGold],
    preds_by_doc: &HashMap<String, ExtractResponse>,
    meta_by_doc: &HashMap<String, ManifestRow>,
) -> ScoreReport {
    score_and_dump(gold_file, docs, preds_by_doc, meta_by_doc, None, false, None, None).unwrap()
}

#[allow(clippy::too_many_arguments)]
fn score_and_dump(
    gold_file: String,
    docs: &[DocGold],
    preds_by_doc: &HashMap<String, ExtractResponse>,
    meta_by_doc: &HashMap<String, ManifestRow>,
    texts_by_doc: Option<&HashMap<String, String>>,
    dump_errors: bool,
    dump_misses: Option<&Path>,
    dump_diagnostics: Option<&Path>,
) -> Result<ScoreReport, String> {
    let (mut core, mut recall_by_scope, mut lookup) = (CoreTotals::default(), ScopeRecall::default(), lookup::Report::default());
    let mut precision_breakdown = PrecisionBreakdown::default();
    let (mut v3_case_recall_by_kind, mut v3_leg_recall_by_kind) =
        (BTreeMap::<String, RoleRecallStats>::new(), BTreeMap::<String, RoleRecallStats>::new());
    let (mut pred_n, mut overlap_tp_total, mut total_mentions) = (0usize, 0usize, 0usize);
    let (mut by_shape, mut by_authority_type) =
        (BTreeMap::<String, RoleRecallStats>::new(), BTreeMap::<String, RoleRecallStats>::new());
    let (mut hist, mut cluster) = ([0usize, 0, 0, 0], [0usize; 7]);
    let mut res_maps: [BTreeMap<String, ResolutionStats>; 4] =
        std::array::from_fn(|_| BTreeMap::new());
    let mut err = ErrorDump::default();
    let mut miss_out = dump_misses.map(|path| {
        fs::File::create(path).map(|f| (path, std::io::BufWriter::new(f)))
            .map_err(|e| format!("create {}: {e}", path.display()))
    }).transpose()?;
    let mut diag_out = dump_diagnostics.map(DiagWriters::create).transpose()?;
    for doc_gold in docs {
        let response = &preds_by_doc[&doc_gold.doc];
        let (all_preds, ms) = (&response.citations, &doc_gold.mentions);
        let eval = DocEval {
            ov_hits: overlap_hits(ms, all_preds),
            clusters: cluster_map(response),
            match_for_m: match_predictions(ms, all_preds, &mut core.field_totals),
            res: resolution::rows(ms, response),
        };
        let (jur, bucket, era) = meta_by_doc.get(&doc_gold.doc)
            .map_or(("", "", ""), |m| (m.jurisdiction.as_str(), m.bucket.as_str(), m.era.as_str()));
        if dump_errors { err.record(doc_gold, response, &eval); }
        if let Some((path, out)) = miss_out.as_mut() { write_doc_misses(path, out, doc_gold, jur, &eval.ov_hits)?; }
        if let Some(dw) = diag_out.as_mut() {
            let text = texts_by_doc.and_then(|m| m.get(&doc_gold.doc)).map(String::as_str).unwrap_or("");
            dw.write_doc(doc_gold, response, &eval, jur, bucket, era, text)?;
        }
        total_mentions += ms.len();
        pred_n += all_preds.len();
        overlap_tp_total += eval.ov_hits.iter().filter(|&&h| h).count();
        let exact_preds: std::collections::HashSet<usize> = eval.match_for_m.iter().flatten().copied().collect();
        for (pi, p) in all_preds.iter().enumerate() {
            precision_breakdown.record(p, exact_preds.contains(&pi), ms);
        }
        lookup.record(doc_gold, all_preds, &eval.match_for_m);
        let (mut printed_types, mut sources_by_auth, mut first_src_idx_by_auth) =
            (HashMap::new(), HashMap::<usize, Vec<usize>>::new(), HashMap::<usize, usize>::new());
        for (gi, m) in ms.iter().enumerate() {
            let kind = authority_type_label(doc_gold, m);
            let entry = printed_types.entry(positions(m)).or_insert(kind);
            if *entry != kind { *entry = "mixed"; }
            if resolution::is_anchor(m) {
                if let Some(a) = m.auth {
                    if let Some(pi) = eval.match_for_m[gi] { sources_by_auth.entry(a).or_default().push(all_preds[pi].index); }
                    if m.role == MentionRole::Src { first_src_idx_by_auth.entry(a).or_insert(gi); }
                }
            }
        }
        for ((gi, m), ov_hit) in occurrences(ms).zip(eval.ov_hits) {
            let hit = eval.match_for_m[gi].is_some();
            recall_by_scope.external.add(m, hit);
            core.recall_by_quotation.for_mention(m).add(m, hit);
            let role_key = match m.role {
                MentionRole::Src => "role:src", MentionRole::Ref => "role:ref",
                MentionRole::Toa => "role:toa", MentionRole::SelfHeader => "role:self_header",
            };
            let auth_type_key = printed_types[&positions(m)];
            by_shape.entry(role_key.to_owned()).or_default().add(hit);
            by_shape.entry(format!("shape:{}", mention_shape_label(m))).or_default().add(hit);
            by_authority_type.entry(auth_type_key.to_owned()).or_default().add(hit);
            core.ov.record(auth_type_key, m, ov_hit);
            if is_full_source(m, auth_type_key) && m.cite.is_some() {
                let sub = cite_subtype(auth_type_key, m);
                if sub != "v2_untagged" {
                    if auth_type_key == "case" {
                        v3_case_recall_by_kind.entry(sub.to_owned()).or_default().add(ov_hit);
                    } else if auth_type_key == "leg" {
                        v3_leg_recall_by_kind.entry(sub.to_owned()).or_default().add(ov_hit);
                    }
                }
            }
            for h_link in &m.hist {
                hist[0] += 1;
                let mc = |h: &common_law_cite::model::History| (h.span.start, h.span.end) == (h_link.cue.start, h_link.cue.end);
                hist[1] += usize::from(all_preds.iter().any(|p| p.history.iter().any(mc)));
                if let Some(pa) = h_link.of {
                    hist[2] += 1;
                    hist[3] += usize::from(all_preds.iter().flat_map(|p| &p.history).any(|h| mc(h)
                        && h.target.is_some_and(|ti| eval.match_for_m[gi].is_some_and(|pi| all_preds[pi].index == ti)
                            || sources_by_auth.get(&pa).is_some_and(|srcs| srcs.contains(&ti)))));
                }
            }
            if m.role == MentionRole::Src {
                if let Some(&first_gi) = m.auth.and_then(|a| first_src_idx_by_auth.get(&a)).filter(|&&f| f != gi) {
                    cluster[0] += 1;
                    if let (Some(pi), Some(first_pi)) = (eval.match_for_m[gi], eval.match_for_m[first_gi]) {
                        cluster[1] += 1;
                        cluster[2] += usize::from(is_clustered(&all_preds[pi], &all_preds[first_pi], &eval.clusters, false));
                    }
                }
            }
        }
        let (mc, pc, mfl, fm, impure_clusters) = eval_cluster_precision(ms, response, &eval.match_for_m);
        cluster[3] += mc;
        cluster[4] += pc;
        cluster[5] += mfl;
        cluster[6] += fm;
        if dump_errors { err.record_impure_clusters(doc_gold, response, &impure_clusters); }
        if let Some(dw) = diag_out.as_mut() {
            dw.write_cluster_false_merges(doc_gold, response, &impure_clusters, jur, bucket)?;
        }
        for row in eval.res.rows {
            let m = &ms[row.gold_index];
            core.record_resolution(m, row.outcome);
            for (idx, key) in [authority_type_label(doc_gold, m), jur, bucket, era].into_iter().enumerate() {
                res_entry(&mut res_maps[idx], key).add(row.outcome);
            }
        }
        for extra in eval.res.extra {
            let m_opt = extra.gold_index.map(|gi| &ms[gi]);
            core.record_extra_link(m_opt, extra.outcome);
            let auth_ty = m_opt.map_or("no_gold_overlap", |m| authority_type_label(doc_gold, m));
            for (idx, key) in [auth_ty, jur, bucket, era].into_iter().enumerate() {
                res_entry(&mut res_maps[idx], key).add_link(extra.outcome);
            }
        }
    }
    if dump_errors { err.print(); }
    if let Some((path, mut out)) = miss_out {
        std::io::Write::flush(&mut out).map_err(|e| format!("flush {}: {e}", path.display()))?;
    }
    if let Some(dw) = diag_out { dw.flush()?; }
    let (all_gold, all_recalled) = (recall_by_scope.external.all.gold, recall_by_scope.external.all.recalled);
    core.finish_fields();
    precision_breakdown.finish();
    let [style, cite, pinpoint, short_form] = core.field_totals;
    let [res_by_auth_type, res_by_jur, res_by_bucket, res_by_era] = res_maps;
    Ok(ScoreReport {
        gold_file, recall_by_scope, recall_by_quotation: core.recall_by_quotation, lookup, docs: docs.len(),
        total_mentions, detection: detection_stats(docs.len(), all_gold, pred_n, all_recalled),
        detection_overlap: detection_stats(docs.len(), all_gold, pred_n, overlap_tp_total),
        precision_breakdown, v3_case_recall_by_kind, v3_leg_recall_by_kind,
        by_shape, by_authority_type, overlap_by_authority_type: core.ov.all,
        overlap_full_by_authority_type: core.ov.full, overlap_cited_by_authority_type: core.ov.cited,
        style, cite, pinpoint, short_form,
        history: HistoryStats {
            gold_with_cue: hist[0], cue_recalled: hist[1], cue_recall_pct: pct(hist[1], hist[0]),
            gold_with_target: hist[2], target_right: hist[3], target_pct: pct(hist[3], hist[2]),
        },
        clustering: ClusteringStats {
            total_non_first_src: cluster[0], both_detected: cluster[1],
            linked: cluster[2], linked_pct: pct(cluster[2], cluster[1]),
            merged_clusters: cluster[3], pure_clusters: cluster[4],
            impure_clusters: cluster[3].saturating_sub(cluster[4]),
            cluster_purity_pct: pct(cluster[4], cluster[3]),
            merged_full_links: cluster[5], false_merges: cluster[6],
            precision_pct: pct(cluster[5].saturating_sub(cluster[6]), cluster[5]),
        },
        resolution_overall: core.res_all, resolution_by_quotation: core.res_by_quotation,
        resolution_by_reference_fields: core.res_by_ref_fields,
        resolution_by_authority_type: res_by_auth_type, resolution_by_jurisdiction: res_by_jur,
        resolution_by_bucket: res_by_bucket, resolution_by_era: res_by_era,
    })
}

#[derive(Default)]
struct ResBucket { right: usize, wrong: usize, unans: usize, wrong_samples: Vec<String>, unans_samples: Vec<String> }

#[derive(Default)]
struct ErrorDump {
    fp_counts: HashMap<(String, String), usize>, det_by_reason: HashMap<String, (usize, usize)>,
    res_by_reason: HashMap<String, ResBucket>, missed: [Vec<String>; 3],
    ov_sigs: HashMap<String, (usize, std::collections::HashSet<String>, Vec<String>)>,
    ov_by_reason: HashMap<String, usize>, ov_total: usize,
    ov_fp_by_reason: HashMap<String, (usize, Vec<String>)>,
    missed_clusters: BTreeMap<String, (usize, Vec<String>)>,
    false_merge_clusters: BTreeMap<String, (usize, Vec<String>)>,
    loc_bound_by_reason: HashMap<String, (usize, Vec<String>)>,
    loc_no_ov_by_reason: HashMap<String, (usize, Vec<String>)>,
    docket_no_ov_by_reason: HashMap<String, (usize, Vec<String>)>,
    named_bound_by_reason: HashMap<String, (usize, Vec<String>)>,
    v3_missed_by_kind: BTreeMap<String, (usize, Vec<String>)>,
}

fn first_reason(p: &Citation) -> &str { p.reasons.first().map_or("", String::as_str) }
fn res_reason(response: &ExtractResponse, h: &Citation) -> &'static str {
    response.resolutions.iter().find(|r| r.index == h.index).map_or("none", |r| r.reason)
}

fn pred_pin_text(p: &Citation) -> String {
    if code_section(p).is_some() { format!("{}{}", p.core().text, code_pin_tail(p).map_or("", |s| s.text.as_str())) }
    else { p.pin.as_ref().map_or_else(String::new, |s| s.text.clone()) }
}

fn overlap_diff_sig(m: &Mention, p: &Citation, with_diffs: bool) -> (String, Vec<String>) {
    const NAMES: [&str; 4] = ["style", "cite", "pin", "short"];
    let (mut sig_parts, mut diff_parts) = (Vec::new(), Vec::new());
    for (i, g) in m.fields().into_iter().enumerate() {
        let pred_r = native_range(p, i);
        let kind = match (g, pred_r) {
            (None, None) => continue,
            (Some(_), None) => "missing",
            (None, Some(_)) => "extra",
            (Some(g), Some(_)) if native_field_matches(i, g, p, pred_r) => continue,
            (Some(_), Some(_)) => "span",
        };
        sig_parts.push(format!("{}:{kind}", NAMES[i]));
        if with_diffs {
            let pred_t = match i {
                0 => p.name.as_ref().map_or_else(String::new, |s| s.text.clone()),
                1 => p.cite.as_ref().map_or_else(String::new, |s| s.text.clone()),
                2 => pred_pin_text(p),
                _ => p.short_def.as_ref().map_or_else(String::new, |s| s.text.clone()),
            };
            let gt = g.map_or("", |s| s.text.as_str()).replace('\n', " ");
            diff_parts.push(format!("{}(G={gt:?} | P={:?})", NAMES[i], pred_t.replace('\n', " ")));
        }
    }
    (if sig_parts.is_empty() { "other".to_owned() } else { sig_parts.join("+") }, diff_parts)
}

fn for_each_cluster_miss(
    doc_gold: &DocGold, all_preds: &[Citation], eval: &DocEval<'_>,
    mut f: impl FnMut(&Mention, usize, &Citation, &Citation) -> Result<(), String>,
) -> Result<(), String> {
    let mut first_src = HashMap::<usize, usize>::new();
    for (gi, m) in doc_gold.mentions.iter().enumerate().filter(|(_, m)| m.role == MentionRole::Src) {
        let Some(a) = m.auth else { continue };
        let fgi = *first_src.entry(a).or_insert(gi);
        let (Some(pi), Some(fpi)) = (eval.match_for_m[gi], eval.match_for_m[fgi]) else { continue };
        if fgi != gi && !is_clustered(&all_preds[pi], &all_preds[fpi], &eval.clusters, true) {
            f(m, a, &all_preds[fpi], &all_preds[pi])?;
        }
    }
    Ok(())
}

impl ErrorDump {
    fn record_impure_clusters(&mut self, doc_gold: &DocGold, response: &ExtractResponse, impure: &[ImpureCluster]) {
        for ic in impure {
            let mut by_auth: BTreeMap<usize, Vec<String>> = BTreeMap::new();
            let mut types: Vec<&str> = Vec::new();
            for &(pi, a, gi) in &ic.members {
                let p = &response.citations[pi];
                let ty = authority_type_label(doc_gold, &doc_gold.mentions[gi]);
                if !types.contains(&ty) { types.push(ty); }
                by_auth.entry(a).or_default().push(format!("{:?}({})", p.core().text, first_reason(p)));
            }
            types.sort_unstable();
            let key = types.join("+");
            let entry = self.false_merge_clusters.entry(key).or_default();
            entry.0 += ic.false_merges;
            push_doc_sample(&mut entry.1, 10, &doc_gold.doc, || {
                let desc: Vec<String> = by_auth.iter().map(|(a, sp)| format!("a{a}:[{}]", sp.iter().take(2).cloned().collect::<Vec<_>>().join(", "))).collect();
                format!("{}: {}", doc_gold.doc, desc.join(" == "))
            });
        }
    }
    fn record(&mut self, doc_gold: &DocGold, response: &ExtractResponse, eval: &DocEval<'_>) {
        let all_preds = &response.citations;
        let fmt_p = |c: &Citation| format!("{:?} r={} key={:?} st={:?} sp={:?}",
            c.authority, first_reason(c), c.key, c.name.as_ref().map(|s| &s.text), c.core().text);
        let _ = for_each_cluster_miss(doc_gold, all_preds, eval, |_, a, fp, p| {
            let ty = doc_gold.authorities.get(&a).map_or_else(|| "unknown".to_owned(), |t| format!("{t:?}"));
            let key = format!("{ty}:{:?}->{:?}:k{}/{}", fp.form, p.form, usize::from(fp.key.is_some()), usize::from(p.key.is_some()));
            let entry = self.missed_clusters.entry(key).or_default();
            entry.0 += 1;
            push_doc_sample(&mut entry.1, 8, doc_gold.doc.split('-').next().unwrap_or(""), || {
                format!("{}: FIRST({}) vs NEXT({})", doc_gold.doc, fmt_p(fp), fmt_p(p))
            });
            Ok(())
        });
        let mut used = vec![false; all_preds.len()];
        for &index in eval.match_for_m.iter().flatten() { used[index] = true; }
        for (p, &any_hit) in all_preds.iter().zip(&used) {
            let entry = self.det_by_reason.entry(first_reason(p).to_owned()).or_default();
            if any_hit { entry.0 += 1; } else {
                entry.1 += 1;
                *self.fp_counts.entry((format!("{:?}", p.form), p.core().text.chars().take(48).collect())).or_default() += 1;
            }
        }
        let mut ov_used = used;
        for (pi, p) in all_preds.iter().enumerate() {
            if ov_used[pi] { continue; }
            let core = p.core();
            let (has_ov, core_exact, core_in, best_cite) = classify_pred_overlap(p, &doc_gold.mentions);
            let r = first_reason(p).to_owned();
            let loc = is_locatable_format(p.format);
            if !has_ov && loc {
                push_capped(self.loc_no_ov_by_reason.entry(r).or_default(), 8, || format!("{}: {:?} ({:?})", doc_gold.doc, core.text, p.format));
            } else if !has_ov && p.format == Some(Format::Docket) {
                push_capped(self.docket_no_ov_by_reason.entry(r).or_default(), 8, || format!("{}: {:?}", doc_gold.doc, core.text));
            } else if !(core_exact || core_in) {
                if let Some(g) = best_cite {
                    let map = if loc { &mut self.loc_bound_by_reason } else { &mut self.named_bound_by_reason };
                    push_capped(map.entry(r).or_default(), 8, || format!("{}: P={:?} (cite_end={:?}) vs G={:?}", doc_gold.doc, core.text, cite(p), g.text));
                }
            }
        }
        for ((_, m), &hit) in occurrences(&doc_gold.mentions).zip(&eval.ov_hits) {
            if hit { continue; }
            let ty = authority_type_label(doc_gold, m);
            if !is_full_source(m, ty) || m.cite.is_none() { continue; }
            let sub = cite_subtype(ty, m);
            if sub == "v2_untagged" { continue; }
            push_capped(self.v3_missed_by_kind.entry(format!("{ty}:{sub}")).or_default(), 10, || format!("{}: name={:?} cite={:?}", doc_gold.doc, span_str(&m.name), span_str(&m.cite)));
        }
        for (gi, m) in occurrences(&doc_gold.mentions) {
            if eval.match_for_m[gi].is_some() { continue; }
            let label = m.cite.as_ref().or(m.name.as_ref()).or(m.pin.as_ref());
            if self.missed[2].len() < 15 {
                self.missed[2].push(format!("{}: {:?}", doc_gold.doc, label.map_or("", |s| s.text.as_str())));
            }
            let Some(pi) = all_preds.iter().enumerate()
                .position(|(pi, p)| !ov_used[pi] && fields_overlap(m, match_span(p).start, match_span(p).end))
            else {
                let ty = authority_type_label(doc_gold, m);
                let bucket = if all_preds.iter().any(|p| fields_overlap(m, match_span(p).start, match_span(p).end)) || !is_full_source(m, ty) {
                    None
                } else if ty == "case" { Some(&mut self.missed[0]) }
                else if ty == "leg" && m.cite.is_some() { Some(&mut self.missed[1]) } else { None };
                if let Some(b) = bucket {
                    push_doc_sample(b, 25, &doc_gold.doc, || {
                        format!("{}: name={:?} cite={:?}", doc_gold.doc, span_str(&m.name), span_str(&m.cite))
                    });
                }
                continue;
            };
            ov_used[pi] = true;
            self.ov_total += 1;
            let p = &all_preds[pi];
            let reason = p.reasons.first().map_or("unknown", String::as_str);
            *self.ov_by_reason.entry(reason.to_owned()).or_default() += 1;
            let (sig, diff_parts) = overlap_diff_sig(m, p, true);
            let (count, doc_set, samples) = self.ov_sigs.entry(sig).or_default();
            *count += 1;
            let new_doc = doc_set.insert(doc_gold.doc.clone());
            if samples.len() < 4 && (new_doc || samples.is_empty()) {
                samples.push(format!("{} [{reason}] {}", doc_gold.doc, diff_parts.join("; ")));
            }
        }
        for (_, p) in all_preds.iter().enumerate().filter(|(pi, _)| !ov_used[*pi]) {
            push_capped(self.ov_fp_by_reason.entry(first_reason(p).to_owned()).or_default(), 6, || format!("{}: {:?}", doc_gold.doc, p.core().text.chars().take(60).collect::<String>()));
        }
        for row in &eval.res.rows {
            let Some(h) = row.prediction else { continue };
            let r_key = res_reason(response, h);
            let b = self.res_by_reason.entry(r_key.to_owned()).or_default();
            let style = h.name.as_ref().map(|s| s.text.as_str());
            match row.outcome {
                Outcome::Right => b.right += 1,
                Outcome::Wrong => {
                    b.wrong += 1;
                    push_doc_sample(&mut b.wrong_samples, 6, &doc_gold.doc, || format!(
                        "{}: {:?} (style={style:?}) -> {:?}, exp={:?}, got={:?}",
                        doc_gold.doc, h.core().text, resolution::target(response, h).map(|(_, _, t)| t),
                        doc_gold.mentions[row.gold_index].auth, row.target_auth));
                }
                Outcome::Unanswered => {
                    b.unans += 1;
                    push_doc_sample(&mut b.unans_samples, 5, &doc_gold.doc, || {
                        let target = doc_gold.mentions[row.gold_index].auth.and_then(|a| {
                            doc_gold.mentions.iter().find(|x| x.role == MentionRole::Src && x.auth == Some(a))
                                .map(|x| format!("{} | {}", span_str(&x.name), span_str(&x.cite)))
                        });
                        format!("{}: {:?} (style={style:?}, form={:?}) exp={target:?}", doc_gold.doc, h.core().text, h.form)
                    });
                }
                Outcome::Missed => {}
            }
        }
        for extra in &eval.res.extra {
            let h = extra.prediction;
            let r_key = res_reason(response, h);
            let b = self.res_by_reason.entry(r_key.to_owned()).or_default();
            if extra.outcome == Outcome::Right {
                b.right += 1;
            } else {
                b.wrong += 1;
                push_doc_sample(&mut b.wrong_samples, 6, &doc_gold.doc, || format!(
                    "{}: {:?} -> {:?} (extra:{:?})",
                    doc_gold.doc, h.core().text, resolution::target(response, h).map(|(_, _, t)| t), extra.reason));
            }
        }
    }

    fn print(self) {
        print_list("=== TOP 15 FPs ===", sorted_desc(self.fp_counts, |&c| c).into_iter().take(15)
            .map(|((form, text), count)| format!("{count:3} [{form}] {text:?}")));
        print_list("=== SAMPLE MISSED MENTIONS (first 15) ===", self.missed[2].clone());
        print_list("=== DETECTION BY REASON (FP > 0, sorted by FP) ===",
            sorted_desc(self.det_by_reason.into_iter().filter(|(_, (_, fp))| *fp > 0), |x| x.1).into_iter().map(|(r, (tp, fp))| {
                format!("{r:32} TP={tp:5} FP={fp:4}  ratio={:6.1}:1  P={:.2}%", tp as f64 / fp as f64, pct(tp, tp + fp))
            }));
        print_list("=== PURE OVERLAP FP BY REASON (sorted by count) ===",
            sorted_desc(self.ov_fp_by_reason, |x| x.0).into_iter().take(25)
                .map(|(r, (count, samples))| format!("{r:32} ovFP={count:4}  samples={}", samples.join(" | "))));
        let res_rows = sorted_desc(self.res_by_reason, |b| (b.wrong, b.unans));
        print_list("=== RESOLUTION BY REASON (sorted by wrong, then unanswered) ===", res_rows.iter().map(|(r, b)| {
            let ratio = if b.wrong > 0 { b.right as f64 / b.wrong as f64 } else { f64::INFINITY };
            format!("{r:36} R={:4} W={:3} U={:5}  ratio={ratio:6.1}:1  wrong={:.2}%", b.right, b.wrong, b.unans, pct(b.wrong, b.right + b.wrong))
        }));
        for (header, use_unans) in [
            ("=== SAMPLE WRONG RESOLUTIONS BY REASON ===", false),
            ("=== SAMPLE UNANSWERED RESOLUTIONS BY REASON ===", true),
        ] {
            let mut iter_rows: Vec<_> = res_rows.iter().collect();
            if use_unans { iter_rows.sort_by_key(|(_, b)| std::cmp::Reverse(b.unans)); }
            print_grouped(header, iter_rows.into_iter().filter_map(|(r, b)| {
                let (tag, count, samples) = if use_unans { ("U", b.unans, &b.unans_samples) } else { ("W", b.wrong, &b.wrong_samples) };
                (count > 0).then(|| (format!("[{r}] ({tag}={count})"), samples.to_vec()))
            }).take(12));
        }
        print_list("=== MISSED FULL CASES (no overlap, diverse docs) ===", self.missed[0].clone());
        print_list("=== MISSED FORMAL LEG (no overlap, diverse docs) ===", self.missed[1].clone());
        print_grouped("=== MISSED CLUSTERS BY AUTHORITY TYPE ===", sorted_desc(self.missed_clusters, |x| x.0).into_iter()
            .map(|(ty, (count, samples))| (format!("[{ty}] (missed={count})"), samples)));
        print_grouped("=== FALSE CLUSTER MERGES BY AUTHORITY TYPE ===", sorted_desc(self.false_merge_clusters, |x| x.0).into_iter()
            .map(|(ty, (count, samples))| (format!("[{ty}] (false_merges={count})"), samples)));
        let sig_rows = sorted_desc(self.ov_sigs, |x| x.0);
        print_list(&format!("=== OVERLAP-ONLY BREAKDOWN (total={}) ===", self.ov_total), sig_rows.iter().take(18)
            .map(|(sig, (count, docs, _))| format!("{count:5} ({:5.2}%, {:3} docs)  {sig}", pct(*count, self.ov_total), docs.len())));
        print_list("=== OVERLAP-ONLY BY REASON (top 15) ===", sorted_desc(self.ov_by_reason, |&c| c).into_iter().take(15)
            .map(|(r, count)| format!("{r:32} {count:5} ({:5.2}%)", pct(count, self.ov_total))));
        print_grouped("=== OVERLAP-ONLY SAMPLES (top 8 patterns in >= 5 docs) ===",
            sig_rows.into_iter().filter(|(_, (_, d, _))| d.len() >= 5).take(8)
                .map(|(sig, (count, docs, samples))| (format!("{sig} ({count} hits across {} docs)", docs.len()), samples)));
        for (hdr, map) in [
            ("=== LOCATABLE CORE BOUNDARY MISMATCHES ===", self.loc_bound_by_reason),
            ("=== LOCATABLE CORE NO-OVERLAP ===", self.loc_no_ov_by_reason),
            ("=== DOCKET NO-OVERLAP ===", self.docket_no_ov_by_reason),
            ("=== NAMED/REF CORE BOUNDARY MISMATCHES ===", self.named_bound_by_reason),
        ] {
            print_grouped(hdr, sorted_desc(map, |x| x.0).into_iter().take(10)
                .map(|(r, (c, s))| (format!("{r} ({c})"), s)));
        }
        print_grouped("=== V3 MISSED PRIMARY CITES BY SUBTYPE ===", self.v3_missed_by_kind.into_iter()
            .map(|(k, (c, s))| (format!("{k} (missed={c})"), s)));
    }
}

fn read_set<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Vec<T>, String> {
    let mut rows = Vec::new();
    for file in collect_input_files(path)? { rows.extend(read_jsonl::<T>(&file)?); }
    if rows.is_empty() { Err(format!("no rows in {}", path.display())) } else { Ok(rows) }
}

fn read_raw_lines(path: &Path) -> Result<Vec<(String, String)>, String> {
    #[derive(serde::Deserialize)]
    struct DocHeader { doc: String }
    let mut rows = Vec::new();
    for file in collect_input_files(path)? {
        let text = read_file_str(&file)?;
        for (line_no, line) in text.lines().enumerate().filter(|(_, l)| !l.trim().is_empty()) {
            let header: DocHeader = serde_json::from_str(line).map_err(|e| format!("{}:{}: {e}", file.display(), line_no + 1))?;
            rows.push((header.doc, line.to_owned()));
        }
    }
    if rows.is_empty() { return Err(format!("no rows in {}", path.display())); }
    Ok(rows)
}

fn parse_tier(raw: &str, flag: &str) -> Result<common_law_cite::Tier, String> {
    match raw.to_ascii_lowercase().as_str() {
        "safest" => Ok(common_law_cite::Tier::Safest), "safe" => Ok(common_law_cite::Tier::Safe),
        "moderate" => Ok(common_law_cite::Tier::Moderate), "aggressive" => Ok(common_law_cite::Tier::Aggressive),
        other => Err(format!("unknown {flag} {other:?} (expected safest|safe|moderate|aggressive)")),
    }
}

const DIAG_NAMES: [&str; 7] = [
    "misses_full.jsonl", "misses_ref.jsonl", "overlap_diffs.jsonl", "no_overlap_fps.jsonl",
    "resolution_errors.jsonl", "cluster_misses.jsonl", "cluster_false_merges.jsonl",
];
const DW_MISS_FULL: usize = 0; const DW_MISS_REF: usize = 1; const DW_OV_DIFF: usize = 2;
const DW_NO_OV: usize = 3; const DW_RES_ERR: usize = 4; const DW_CL_MISS: usize = 5; const DW_CL_FM: usize = 6;

struct DiagWriters([std::io::BufWriter<fs::File>; 7]);

fn char_ctx(text: &str, start_ch: usize, end_ch: usize, pad: usize) -> String {
    if text.is_empty() { return String::new(); }
    let (lo, hi, mut b_lo, mut b_hi) = (start_ch.saturating_sub(pad), end_ch.saturating_add(pad), 0usize, text.len());
    for (ci, (bi, _)) in text.char_indices().enumerate() {
        if ci == lo { b_lo = bi; }
        if ci == hi { b_hi = bi; break; }
    }
    text.get(b_lo..b_hi).unwrap_or("").replace('\n', "\\n")
}

impl DiagWriters {
    fn create(dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(dir).map_err(|e| format!("create_dir_all {}: {e}", dir.display()))?;
        let mut ws = Vec::with_capacity(DIAG_NAMES.len());
        for name in DIAG_NAMES {
            let p = dir.join(name);
            ws.push(fs::File::create(&p).map(std::io::BufWriter::new).map_err(|e| format!("create {}: {e}", p.display()))?);
        }
        Ok(Self(ws.try_into().ok().unwrap()))
    }

    fn write(&mut self, slot: usize, row: serde_json::Value) -> Result<(), String> {
        use std::io::Write;
        writeln!(self.0[slot], "{row}").map_err(|e| format!("write {}: {e}", DIAG_NAMES[slot]))
    }

    fn flush(mut self) -> Result<(), String> {
        use std::io::Write;
        for w in &mut self.0 { w.flush().map_err(|e| format!("flush diagnostics: {e}"))?; }
        Ok(())
    }

    fn write_cluster_false_merges(
        &mut self, doc_gold: &DocGold, response: &ExtractResponse, impure: &[ImpureCluster], jur: &str, bucket: &str,
    ) -> Result<(), String> {
        for ic in impure {
            let members: Vec<_> = ic.members.iter().map(|&(pi, a, gi)| {
                let (p, gm) = (&response.citations[pi], &doc_gold.mentions[gi]);
                serde_json::json!({
                    "auth": a, "ty": authority_type_label(doc_gold, gm),
                    "g_name": span_str(&gm.name), "g_cite": span_str(&gm.cite),
                    "p_span": p.core().text, "p_style": p.name.as_ref().map(|s| &s.text),
                    "p_key": p.key, "p_reason": first_reason(p),
                    "p_format": p.format.map(|f| format!("{f:?}")),
                })
            }).collect();
            self.write(DW_CL_FM, serde_json::json!({
                "doc": doc_gold.doc, "jur": jur, "bucket": bucket,
                "cluster_idx": ic.cluster_idx, "false_merges": ic.false_merges, "members": members,
            }))?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn write_doc(
        &mut self, doc_gold: &DocGold, response: &ExtractResponse, eval: &DocEval<'_>,
        jur: &str, bucket: &str, era: &str, text: &str,
    ) -> Result<(), String> {
        let all_preds = &response.citations;
        for_each_cluster_miss(doc_gold, all_preds, eval, |m, _, fp, p| {
            let ty = authority_type_label(doc_gold, m);
            let kind = format!("{ty}:{:?}->{:?}:k{}/{}", fp.form, p.form, usize::from(fp.key.is_some()), usize::from(p.key.is_some()));
            self.write(DW_CL_MISS, serde_json::json!({
                "doc": doc_gold.doc, "jur": jur, "bucket": bucket, "ty": ty, "kind": kind,
                "first_form": format!("{:?}", fp.form), "first_reason": first_reason(fp), "first_key": fp.key,
                "first_style": fp.name.as_ref().map(|s| &s.text), "first_span": fp.core().text,
                "next_form": format!("{:?}", p.form), "next_reason": first_reason(p), "next_key": p.key,
                "next_style": p.name.as_ref().map(|s| &s.text), "next_span": p.core().text,
            }))
        })?;
        for ((_, m), &hit) in occurrences(&doc_gold.mentions).zip(&eval.ov_hits) {
            if hit { continue; }
            let ty = authority_type_label(doc_gold, m);
            let ctx = m.cite.as_ref().or(m.name.as_ref()).or(m.pin.as_ref()).map_or_else(String::new, |s| char_ctx(text, s.start, s.end, 70));
            if is_full_source(m, ty) {
                self.write(DW_MISS_FULL, serde_json::json!({
                    "doc": doc_gold.doc, "jur": jur, "bucket": bucket, "era": era, "ty": ty,
                    "subtype": cite_subtype(ty, m), "role": format!("{:?}", m.role),
                    "name": span_str(&m.name), "cite": span_str(&m.cite), "pin": span_str(&m.pin), "ctx": ctx,
                }))?;
            } else if m.role == MentionRole::Ref {
                self.write(DW_MISS_REF, serde_json::json!({
                    "doc": doc_gold.doc, "jur": jur, "bucket": bucket, "ty": ty,
                    "name": span_str(&m.name), "cite": span_str(&m.cite), "pin": span_str(&m.pin),
                    "short": span_str(&m.short), "ctx": ctx,
                }))?;
            }
        }
        let mut ov_used = vec![false; all_preds.len()];
        for &idx in eval.match_for_m.iter().flatten() { ov_used[idx] = true; }
        for (gi, m) in occurrences(&doc_gold.mentions) {
            if eval.match_for_m[gi].is_some() { continue; }
            let Some(pi) = all_preds.iter().enumerate()
                .position(|(pi, p)| !ov_used[pi] && fields_overlap(m, match_span(p).start, match_span(p).end))
            else { continue };
            ov_used[pi] = true;
            let (p, (sig, _)) = (&all_preds[pi], overlap_diff_sig(m, &all_preds[pi], false));
            let core = p.core();
            self.write(DW_OV_DIFF, serde_json::json!({
                "doc": doc_gold.doc, "jur": jur, "bucket": bucket, "ty": authority_type_label(doc_gold, m),
                "role": format!("{:?}", m.role), "reason": first_reason(p),
                "format": p.format.map(|f| format!("{f:?}")), "form": format!("{:?}", p.form),
                "sig": sig, "g_name": span_str(&m.name), "p_name": p.name.as_ref().map_or("", |s| s.text.as_str()),
                "g_cite": span_str(&m.cite), "p_cite": p.cite.as_ref().map_or("", |s| s.text.as_str()),
                "g_pin": span_str(&m.pin), "p_pin": pred_pin_text(p), "p_span": core.text,
                "ctx": char_ctx(text, core.start, core.end, 60),
            }))?;
        }
        for (_, p) in all_preds.iter().enumerate().filter(|(pi, _)| !ov_used[*pi]) {
            let core = p.core();
            self.write(DW_NO_OV, serde_json::json!({
                "doc": doc_gold.doc, "jur": jur, "bucket": bucket, "reason": first_reason(p),
                "format": p.format.map(|f| format!("{f:?}")), "form": format!("{:?}", p.form),
                "auth": format!("{:?}", p.authority), "span": core.text,
                "style": p.name.as_ref().map(|s| &s.text),
                "ctx": char_ctx(text, core.start, core.end, 70),
            }))?;
        }
        for row in &eval.res.rows {
            if !matches!(row.outcome, Outcome::Wrong | Outcome::Unanswered) { continue; }
            let Some(h) = row.prediction else { continue };
            let gm = &doc_gold.mentions[row.gold_index];
            let exp_src = gm.auth.and_then(|a| doc_gold.mentions.iter().find(|x| x.role == MentionRole::Src && x.auth == Some(a)));
            let hc = h.core();
            self.write(DW_RES_ERR, serde_json::json!({
                "doc": doc_gold.doc, "jur": jur, "bucket": bucket,
                "outcome": if row.outcome == Outcome::Wrong { "wrong" } else { "unanswered" },
                "res_reason": res_reason(response, h), "pred_reason": first_reason(h), "form": format!("{:?}", h.form),
                "span": hc.text, "style": h.name.as_ref().map(|s| &s.text),
                "exp_ty": authority_type_label(doc_gold, gm),
                "exp_name": exp_src.map_or("", |x| span_str(&x.name)),
                "exp_cite": exp_src.map_or("", |x| span_str(&x.cite)),
                "got_span": resolution::target(response, h).map(|(_, _, t)| t),
                "ctx": char_ctx(text, hc.start, hc.end, 80),
            }))?;
        }
        for extra in &eval.res.extra {
            if extra.outcome == Outcome::Right { continue; }
            let (h, hc) = (extra.prediction, extra.prediction.core());
            self.write(DW_RES_ERR, serde_json::json!({
                "doc": doc_gold.doc, "jur": jur, "bucket": bucket,
                "outcome": format!("extra_{:?}", extra.reason).to_lowercase(),
                "res_reason": res_reason(response, h), "pred_reason": first_reason(h), "form": format!("{:?}", h.form),
                "span": hc.text, "style": h.name.as_ref().map(|s| &s.text),
                "got_span": resolution::target(response, h).map(|(_, _, t)| t),
                "ctx": char_ctx(text, hc.start, hc.end, 80),
            }))?;
        }
        Ok(())
    }
}

fn write_doc_misses(
    path: &Path, out: &mut impl std::io::Write, doc_gold: &DocGold, jur: &str, ov_hits: &[bool],
) -> Result<(), String> {
    for ((_, m), &hit) in occurrences(&doc_gold.mentions).zip(ov_hits) {
        if hit { continue; }
        let ty = authority_type_label(doc_gold, m);
        if !is_full_source(m, ty) || (ty == "leg" && m.cite.is_none()) { continue; }
        let row = serde_json::json!({
            "doc": doc_gold.doc, "jur": jur, "ty": ty, "role": format!("{:?}", m.role),
            "name": span_str(&m.name), "cite": span_str(&m.cite), "pin": span_str(&m.pin),
            "cite_start": m.cite.as_ref().map(|s| s.start), "cite_end": m.cite.as_ref().map(|s| s.end),
            "name_start": m.name.as_ref().map(|s| s.start), "name_end": m.name.as_ref().map(|s| s.end)});
        writeln!(out, "{row}").map_err(|e| format!("write {}: {e}", path.display()))?;
    }
    Ok(())
}

pub fn run(args: ScoreArgs) -> Result<bool, String> {
    let (gold_path, manifest_path, corpus_root) = (&*args.gold, &*args.manifest, args.corpus_root.as_deref());
    let detection_tier = parse_tier(&args.detection_tier, "--detection-tier")?;
    let resolution_tier = parse_tier(&args.resolution_tier, "--resolution-tier")?;
    if let Some(pack_path) = args.extents_pack.as_deref() { common_law_cite::register_extents(&read_file_str(pack_path)?); }
    let mut raw_rows = read_raw_lines(gold_path)?;
    let manifest: Vec<ManifestRow> = read_set(manifest_path)?;
    let mut meta_by_doc = HashMap::with_capacity(manifest.len());
    for row in manifest {
        if meta_by_doc.insert(row.id.clone(), row).is_some() { return Err("duplicate document in manifest".into()); }
    }
    let mut seen = std::collections::HashSet::new();
    for (doc_id, _) in &raw_rows {
        if !seen.insert(doc_id.clone()) { return Err(format!("duplicate document in gold: {doc_id}")); }
        if !meta_by_doc.contains_key(doc_id) { return Err(format!("doc {doc_id:?} missing from {}", manifest_path.display())); }
    }
    if let Some(limit) = args.limit_per_jurisdiction {
        let mut counts = HashMap::new();
        raw_rows.retain(|(doc_id, _)| { let c = counts.entry(&meta_by_doc[doc_id].jurisdiction).or_insert(0); *c += 1; *c <= limit.get() });
    }
    common_law_cite::warm();
    let need_texts = args.dump_diagnostics.is_some();
    let workers = std::thread::available_parallelism().map(std::num::NonZeroUsize::get).unwrap_or(4).min(raw_rows.len().max(1));
    let next_idx = std::sync::atomic::AtomicUsize::new(0);
    type DocPredChunk = Vec<(usize, DocGold, ExtractResponse, Option<String>)>;
    let results: Result<Vec<DocPredChunk>, String> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..workers).map(|_| s.spawn(|| -> Result<DocPredChunk, String> {
            let mut local = Vec::new();
            loop {
                let i = next_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some((doc_id, raw_line)) = raw_rows.get(i) else { break; };
                let m = &meta_by_doc[doc_id];
                let loaded = load_doc(&m.corpus_path, m.units_file.as_deref(), corpus_root, manifest_path)?;
                let doc_gold = super::v3::load_row(raw_line, &loaded.text, &loaded.sha256)?;
                doc_gold.check_source(&loaded.text, &loaded.sha256)?;
                let mapped_jur = match m.jurisdiction.as_str() { "sct" => "uk-sc", "nir" => "uk-ni", other => other };
                let priority = if args.scoped && !mapped_jur.is_empty() && common_law_cite::registry::registry().jurisdiction(mapped_jur).is_some() {
                    vec![mapped_jur.to_owned()]
                } else { Vec::new() };
                let resp = extract_engine_cites(&loaded.text.text, loaded.notes, loaded.units, priority, detection_tier, resolution_tier)?;
                let saved_text = need_texts.then_some(loaded.text.text);
                local.push((i, doc_gold, resp, saved_text));
            }
            Ok(local)
        })).collect();
        handles.into_iter().map(|h| h.join().map_err(|_| "score worker panicked".to_owned())?).collect()});
    let mut flat: Vec<_> = results?.into_iter().flatten().collect();
    flat.sort_by_key(|(i, _, _, _)| *i);
    let (mut docs, mut preds_by_doc) = (Vec::with_capacity(flat.len()), HashMap::with_capacity(flat.len()));
    let mut texts_by_doc = need_texts.then(|| HashMap::with_capacity(flat.len()));
    for (_, doc_gold, cites, text) in flat {
        if let (Some(map), Some(t)) = (texts_by_doc.as_mut(), text) { map.insert(doc_gold.doc.clone(), t); }
        preds_by_doc.insert(doc_gold.doc.clone(), cites);
        docs.push(doc_gold);
    }
    let mut internal = CitationRecall::default();
    let mut self_header = RoleRecallStats::default();
    for doc in &mut docs {
        let response = preds_by_doc.get_mut(&doc.doc).unwrap();
        // Diagnostic only. Use raw predictions before excluding record/self-header material from external scoring.
        let records: Vec<_> = doc.mentions.iter().filter(|m| m.internal && !m.author_error && m.role != MentionRole::SelfHeader).cloned().collect();
        if !records.is_empty() {
            let pairs = match_predictions(&records, &response.citations, &mut Default::default());
            for (i, m) in occurrences(&records) { internal.add(m, pairs[i].is_some()); }
        }
        let headers: Vec<_> = doc.mentions.iter().filter(|m| m.role == MentionRole::SelfHeader).cloned().collect();
        if !headers.is_empty() {
            let pairs = match_predictions(&headers, &response.citations, &mut Default::default());
            for (i, _) in occurrences(&headers) { self_header.add(pairs[i].is_some()); }
        }
        response.citations.retain(|c| external(doc, c));
        doc.retain_external();
    }
    let mut report = score_and_dump(
        gold_path.display().to_string(), &docs, &preds_by_doc, &meta_by_doc, texts_by_doc.as_ref(),
        args.dump_errors, args.dump_misses.as_deref(), args.dump_diagnostics.as_deref(),
    )?;
    report.recall_by_scope.internal = internal;
    report.recall_by_scope.self_header = self_header;
    let json_text = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    if let Some(out) = args.out.as_deref() {
        super::corpus::ensure_parent(out)?;
        fs::write(out, format!("{json_text}\n")).map_err(|e| format!("write {}: {e}", out.display()))?;
    }
    println!("{json_text}");
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use common_law_cite::model::{Parenthetical, ParentheticalKind, Pinpoint};

    fn span(start: usize, end: usize, text: &str) -> TextSpan { TextSpan { start, end, text: text.to_owned() } }
    fn native(start: usize, text: &str) -> Span { Span { start, end: start + text.chars().count(), text: text.into() } }
    fn mk(
        role: MentionRole, auth: Option<usize>, name: Option<TextSpan>,
        cite: Option<TextSpan>, pin: Option<TextSpan>, short: Option<TextSpan>,
    ) -> Mention {
        Mention {
            source_role: None, identifiers: vec![], internal: false, author_error: false, role, auth,
            name, cite, extra_cites: vec![], pin, short, hist: vec![], quoted: false, cite_tags: vec![],
        }
    }
    fn extract_safe(text: &str) -> ExtractResponse {
        extract_engine_cites(text, vec![], vec![], vec![], common_law_cite::Tier::Safe, common_law_cite::Tier::Safe).unwrap()
    }
    fn matches(ms: &[Mention], preds: &[Citation]) -> Vec<Option<usize>> {
        match_predictions(ms, preds, &mut Default::default())
    }

    #[derive(serde::Deserialize)]
    struct ScoreFx {
        delim: Vec<(String, usize, String, usize, bool)>,
        fields: Vec<(String, Option<String>, Option<String>, String)>,
        role_rows: Vec<Mention>,
        qdoc: DocGold,
        doc1: DocGold,
        grade_cases: Vec<(Vec<[usize; 2]>, Vec<String>)>,
        nested_grade: Vec<([usize; 2], String)>,
        pin_extract_cases: Vec<(String, String, String, Vec<String>)>,
    }
    fn score_fx() -> ScoreFx {
        serde_json::from_str(include_str!("../../tests/fixtures/score_cases.json")).unwrap()
    }

    #[test]
    fn exact_ranges_roles_and_delimiters() {
        let m = mk(MentionRole::Src, None, Some(span(1, 4, "Été")),
            Some(span(6, 16, "2020 SCC 1")), Some(span(17, 21, "at 2")), Some(span(22, 25, "[E]")));
        let mut pred = Citation {
            extent: native(1, "Été, 2020 SCC 1 at 2 [E]"),
            name: Some(native(1, "\u{c9}t\u{e9}")),
            cite: Some(native(6, "2020 SCC 1")),
            pin: Some(native(18, "t 2")),
            short_def: Some(native(22, "[E]")),
            ..Default::default()
        };
        assert_eq!(matches(std::slice::from_ref(&m), std::slice::from_ref(&pred)), [None]);
        pred.pin = Some(native(17, "at 2"));
        assert_eq!(
            (matches(std::slice::from_ref(&m), &[pred.clone(), pred.clone()]), matches(&[m.clone(), m], &[pred])),
            (vec![Some(0)], vec![Some(0), None]));
        let fx = score_fx();
        let mut rows = fx.role_rows;
        for _ in 0..2 {
            let mut st = CitationRecall::default();
            for row in &rows { st.add(row, true); }
            assert_eq!(
                (st.all.gold, st.name_only.gold, st.introducing.gold, st.parallel.gold, st.repeated_full.gold, st.unlabeled_source.gold),
                (5, 1, 1, 1, 1, 1));
            rows.reverse();
        }
        for (gold, at, pred, pos, hit) in fx.delim {
            let m = mk(MentionRole::Ref, Some(1), None, Some(span(at, at + gold.len(), &gold)), None, None);
            let s = native(pos, &pred);
            let c = Citation { extent: s.clone(), cite: Some(s), form: Form::Supra, ..Default::default() };
            assert_eq!(matches(&[m], &[c])[0].is_some(), hit, "{gold} / {pred}");
        }
    }

    #[test]
    fn field_scoring_pinpoints_and_nested_resolution() {
        for (text, name_s, body, pin) in score_fx().fields {
            let res = extract_safe(&text);
            let f = |v: &str| { let s = text[..text.find(v).unwrap()].chars().count(); span(s, s + v.chars().count(), v) };
            let mut g = [mk(MentionRole::Ref, None, name_s.as_deref().map(f), body.as_deref().map(f), Some(f(&pin)), None)];
            assert_eq!(matches(&g, &res.citations), [Some(0)], "{text}");
            let p = g[0].pin.as_mut().unwrap();
            p.start += 1;
            p.text.remove(0);
            let mut totals = Default::default();
            assert_eq!(match_predictions(&g, &res.citations, &mut totals), [None]);
            assert_eq!((totals[1].exact_tp, totals[2].exact_tp), (usize::from(body.is_some()), 0));
        }
        let src = |id, s, t: &str| mk(MentionRole::Src, Some(id), Some(span(s, s + t.len(), t)), None, None, None);
        let rf = |id| mk(MentionRole::Ref, Some(id), None, Some(span(24, 30, "nn 3-4")), None, None);
        let ms = [src(1, 0, "First"), src(2, 8, "Second"), rf(1), rf(2)];
        let mut totals = Default::default();
        let pairs = match_predictions(&ms,
            &[Citation { form: Form::Supra, extent: native(24, "nn 3-4"), cite: Some(native(24, "nn 3-4")), ..Default::default() }], &mut totals);
        assert_eq!((pairs, totals[1].gold, totals[1].exact_tp), (vec![None, None, Some(0), None], 1, 1));
        let fx = score_fx();
        let outcomes = |links: &[(usize, usize)]| {
            resolution::grade(&ms, links.iter().map(|p| (p, 24, 30)), |p| Some(*p), |_| true)
                .rows.into_iter().map(|r| format!("{:?}", r.outcome)).collect::<Vec<_>>()
        };
        for (links, exp) in &fx.grade_cases {
            let pairs: Vec<_> = links.iter().map(|&[s, e]| (s, e)).collect();
            assert_eq!(outcomes(&pairs), *exp);
        }
        let outer = "Act amending Rule 8";
        let nest = [src(1, 0, outer), src(2, 13, "Rule 8"), Mention { role: MentionRole::Ref, ..src(1, 30, "Act") }];
        for ([s, e], exp) in &fx.nested_grade {
            let got = resolution::grade(&nest, std::iter::once((&(), 30, 33)), |_| Some((*s, *e)), |_| true).rows[0].outcome;
            assert_eq!(format!("{got:?}"), *exp);
        }
        let br = "Bratt, 912 F.2d at 1072 (1990)";
        let mut br_res = extract_safe(br);
        br_res.citations[0].parentheticals = vec![Parenthetical {
            span: native(24, "(1990)"), content: "1990".into(), kind: ParentheticalKind::Date,
        }];
        assert!(!body_matches(&span(7, 15, "912 F.2d"), &br_res.citations[0])
            && body_matches(&span(7, 30, &br[7..]), &br_res.citations[0]));
        let at_g = mk(MentionRole::Ref, Some(3), None, None, Some(span(0, 7, "At [76]")), None);
        let mut at_p = Citation { form: Form::Ibid, extent: native(0, "At [76]"), pin: Some(native(0, "At [76]")), ..Default::default() };
        at_p.pinpoints.push(Pinpoint { kind: PinpointKind::Paragraph, span: native(3, "[76]"), first: "76".into(), last: None });
        assert_eq!(matches(std::slice::from_ref(&at_g), &[at_p.clone()]), [Some(0)]);
        at_p.cite = Some(native(0, "Id."));
        at_p.pin = None;
        assert_eq!(matches(&[at_g], &[at_p]), [None]);
        let fw = extract_safe("s 682(1)(d) of the Fair Work Act 2009 (Cth)");
        let fwg = [mk(MentionRole::Src, Some(1), Some(span(19, 43, "Fair Work Act 2009 (Cth)")),
            None, Some(span(0, 11, "s 682(1)(d)")), None)];
        let mut fwf = std::array::from_fn(|_| SpanFieldStats::default());
        assert_eq!(match_predictions(&fwg, &fw.citations, &mut fwf), [Some(0)]);
        assert_eq!((fwf[0].exact_tp, fwf[1].pred_with_field, fwf[2].exact_tp), (1, 0, 1));
        let mut wrong = fw.citations;
        assert_eq!((wrong[0].pinpoints[0].kind, wrong[0].pinpoints[0].span.text.as_str()), (PinpointKind::Section, "682(1)(d)"));
        wrong[0].pin = Some(native(2, "682(1)(d)"));
        let mut partial = Default::default();
        assert_eq!((match_predictions(&fwg, &wrong, &mut partial), partial[0].exact_tp, partial[2].exact_tp), (vec![None], 1, 0));
        let par = extract_safe("United States v. Corrick, 298 U.S. 435, 56 S.Ct. 829, 80 L.Ed. 1263 (1936).").citations;
        assert!(par.len() == 3 && par[0].name.as_ref().unwrap().text == "United States v. Corrick"
            && par[1].name.is_none() && par[2].name.is_none());
        for (text, pin_s, mut_pin, kinds) in &fx.pin_extract_cases {
            let mut ex = extract_safe(text);
            let start = text.find(pin_s).unwrap();
            let mg = span(start, start + pin_s.len(), pin_s);
            assert!(pin_matches(&mg, &ex.citations[0]), "{text}");
            let got_k: Vec<_> = ex.citations[0].pinpoints.iter().map(|p| format!("{:?}", p.kind)).collect();
            assert_eq!(got_k, *kinds, "{text}");
            ex.citations[0].pin = Some(native(start, mut_pin));
            assert!(!pin_matches(&mg, &ex.citations[0]), "{text}");
        }
    }

    #[test]
    fn quotation_history_and_authority_resolution() {
        let fx = score_fx();
        let mut qr = extract_safe("");
        qr.citations = vec![
            Citation { extent: native(0, "2016 SCC 27"), cite: Some(native(0, "2016 SCC 27")), ..Default::default() },
            Citation { index: 1, form: Form::Reference, extent: native(32, "Jordan"), name: Some(native(32, "Jordan")), antecedent: Some(0), ..Default::default() },
        ];
        let qrep = score_doc_set(String::new(), &[fx.qdoc], &HashMap::from([("quoted".into(), qr)]), &HashMap::new());
        let rq = qrep.recall_by_quotation;
        assert_eq!(
            ((qrep.detection.tp, qrep.detection.gold), (rq.quoted.all.recalled, rq.quoted.all.gold), rq.quoted.references.gold,
             (rq.unquoted.references.recalled, rq.unquoted.references.gold),
             (qrep.resolution_by_quotation.quoted.missed, qrep.resolution_by_quotation.unquoted.right),
             qrep.resolution_overall.total),
            ((1, 3), (1, 2), 1, (0, 1), (1, 1), 2));
        let doc = fx.doc1;
        let mut preds = extract_safe("");
        preds.citations = vec![
            Citation { extent: native(0, "R v Jordan, 2016 SCC 27"), cite: Some(native(12, "2016 SCC 27")), name: Some(native(0, "R v Jordan")), ..Default::default() },
            Citation {
                index: 1, extent: native(40, "R v Jordan, 2016 SCC 27 at para 46 [Jordan]"),
                cite: Some(native(52, "2016 SCC 27")), name: Some(native(40, "R v Jordan")),
                pin: Some(native(64, "at para 46")), short_def: Some(native(75, "[Jordan]")),
                ..Default::default()
            },
            Citation {
                index: 2, extent: native(91, "2019 SCC 1"), cite: Some(native(91, "2019 SCC 1")),
                history: vec![common_law_cite::model::History { relation: "affirmed".into(), span: native(85, "aff'd"), target: Some(1) }],
                ..Default::default()
            },
            Citation { index: 3, form: Form::Ibid, extent: native(110, "Id."), cite: Some(native(110, "Id.")), antecedent: Some(0), ..Default::default() }];
        let mut diff = doc.mentions.clone();
        diff[0].auth = Some(2);
        assert_eq!(resolution::rows(&diff, &preds).rows[0].outcome, Outcome::Wrong);
        assert!(resolution::rows(&doc.mentions[3..], &preds).rows.is_empty());
        assert_eq!(resolution::rows(&[doc.mentions[0].clone(), doc.mentions[3].clone()], &preds).rows[0].outcome, Outcome::Right);
        let mut clip = preds.clone();
        clip.citations[1].name = None;
        clip.citations[3].cite = Some(native(110, "Id. "));
        clip.citations[3].antecedent = Some(1);
        assert_eq!((matches(&doc.mentions, &clip.citations), resolution::rows(&doc.mentions, &clip).rows[0].outcome),
            (vec![Some(0), None, Some(2), None], Outcome::Right));
        clip.citations[3].antecedent = Some(2);
        assert_eq!(resolution::rows(&doc.mentions, &clip).rows[0].outcome, Outcome::Wrong);
        clip.citations[2].cite.as_mut().unwrap().start = 52;
        assert_eq!(resolution::rows(&doc.mentions, &clip).rows[0].outcome, Outcome::Wrong);
        let r = score_doc_set("test.jsonl".into(), &[doc], &HashMap::from([("doc1".into(), preds)]), &HashMap::new());
        assert_eq!(
            ((r.detection.tp, r.detection.recall_pct), r.by_authority_type["case"].recalled,
             (r.recall_by_quotation.quoted.all.gold, r.recall_by_quotation.quoted.all.recalled,
              r.recall_by_quotation.unquoted.all.recalled),
             (r.style.exact_tp, r.pinpoint.exact_tp, r.short_form.exact_tp),
             (r.history.cue_recalled, r.history.target_right),
             (r.resolution_overall.total, r.resolution_overall.wrong, r.resolution_overall.right),
             r.resolution_by_reference_fields["body"].right, r.resolution_by_authority_type["case"].right),
            ((4, 100.0), 4, (1, 1, 3), (2, 1, 1), (1, 1), (1, 0, 1), 1, 1));
    }

    #[test]
    fn resolution_grades_all_external_links() {
        let m_src1 = mk(MentionRole::Src, Some(1), Some(span(0, 10, "First Act.")), None, None, None);
        let m_src2 = mk(MentionRole::Src, Some(1), Some(span(20, 30, "First Act.")), None, None, None);
        let m_ref = mk(MentionRole::Ref, Some(1), Some(span(40, 47, "the Act")), None, None, None);
        let ms = [m_src1, m_src2, m_ref];
        // Repeated Src linked to same authority -> Right; no-gold FP -> Wrong;
        // duplicate split link on ref -> neutral if right authority, Wrong if wrong authority;
        // unclustered target outside gold -> Wrong.
        let mut resp = extract_safe("");
        let mk_c = |index, form, start, text, ant| Citation {
            index, form, extent: native(start, text), name: Some(native(start, text)), antecedent: ant, ..Default::default()
        };
        resp.citations = vec![
            mk_c(0, Form::Full, 0, "First Act.", None),
            mk_c(1, Form::Reference, 20, "First Act.", Some(0)),
            mk_c(2, Form::Reference, 40, "the Act", Some(0)),
            mk_c(3, Form::Reference, 44, "Act", Some(0)),
            mk_c(4, Form::Reference, 60, "bogus", Some(0)),
            mk_c(5, Form::Full, 80, "non-gold", None),
        ];
        let g = resolution::rows(&ms, &resp);
        let mut st = ResolutionStats::default();
        for row in &g.rows { st.add(row.outcome); }
        for ex in &g.extra { st.add_link(ex.outcome); }
        assert_eq!((st.right, st.ref_right, st.wrong, st.precision_pct), (2, 1, 1, Some(66.67)));
        // Duplicate split link pointing to a wrong/unclustered target counts as Wrong.
        resp.citations[3].antecedent = Some(5);
        let g_dup_wrong = resolution::rows(&ms, &resp);
        let mut st2 = ResolutionStats::default();
        for row in &g_dup_wrong.rows { st2.add(row.outcome); }
        for ex in &g_dup_wrong.extra { st2.add_link(ex.outcome); }
        assert_eq!((st2.right, st2.ref_right, st2.wrong, st2.precision_pct), (2, 1, 2, Some(50.0)));
        resp.citations[3].antecedent = Some(0);
        // Target pointing at unclustered non-gold text must be Wrong.
        resp.citations[2].antecedent = Some(5);
        assert_eq!(resolution::rows(&ms, &resp).rows[0].outcome, Outcome::Wrong);
        // Target pointing at an unannotated 1st copy (e.g. header) clustered with the annotated 2nd copy is Right.
        resp.authorities = vec![vec![5, 0, 2]];
        assert_eq!(resolution::rows(&ms, &resp).rows[0].outcome, Outcome::Right);
        // A polluted cluster merging two distinct gold authorities must be Wrong.
        let m_other = mk(MentionRole::Src, Some(2), Some(span(95, 105, "Other Act.")), None, None, None);
        let ms2 = [ms[0].clone(), ms[1].clone(), ms[2].clone(), m_other];
        resp.citations.push(mk_c(6, Form::Full, 95, "Other Act.", None));
        resp.authorities = vec![vec![5, 0, 6, 2]];
        assert_eq!(resolution::rows(&ms2, &resp).rows[0].outcome, Outcome::Wrong);
        // Clustering precision catches false merges of distinct gold authorities.
        let (mc, pc, mfl, fm, impure) = eval_cluster_precision(&ms2, &resp, &[Some(0), Some(1), Some(2), Some(6)]);
        assert_eq!((mc, pc, mfl, fm, impure.len()), (1, 0, 1, 1, 1));
        resp.authorities = vec![vec![0, 1]];
        resp.citations[1].form = Form::Full;
        let (mc2, pc2, mfl2, fm2, impure2) = eval_cluster_precision(&ms2, &resp, &[Some(0), Some(1), Some(2), Some(6)]);
        assert_eq!((mc2, pc2, mfl2, fm2, impure2.len()), (1, 1, 1, 0, 0));
        // A supra whose gold only tagged `<name>Furniss v Dawson</name>` (without `(supra)`) still matches via `p.name`.
        let ms_sup = [
            mk(MentionRole::Src, Some(1), Some(span(0, 16, "Furniss v Dawson")), None, None, None),
            mk(MentionRole::Ref, Some(1), Some(span(30, 46, "Furniss v Dawson")), None, None, None),
        ];
        let mut r_sup = extract_safe("");
        r_sup.citations = vec![
            mk_c(0, Form::Full, 0, "Furniss v Dawson", None),
            Citation {
                index: 1, form: Form::Supra, extent: native(30, "Furniss v Dawson (supra)"),
                name: Some(native(30, "Furniss v Dawson")), cite: Some(native(47, "(supra)")),
                antecedent: Some(0), ..Default::default()
            },
        ];
        let gs = resolution::rows(&ms_sup, &r_sup);
        assert_eq!((gs.rows[0].outcome, gs.extra.len()), (Outcome::Right, 0));

        // Exact SourcePart extent matching host book inside chapter `<cite>` (even when chapter's `<cite>`
        // equals host's `name+cite` and host also has a trailing `<short>`) identifies host (not chapter);
        // unsplit chapter+host identifies chapter (so expecting host is still Wrong); sloppy span is Wrong.
        let ch_m = mk(MentionRole::Src, Some(10), Some(span(0, 12, "Ch Author")), Some(span(16, 42, "Host Author, Book (2018)")), None, None);
        let host_m = mk(MentionRole::Src, Some(20), Some(span(16, 35, "Host Author, Book")), Some(span(36, 42, "(2018)")), None, Some(span(43, 55, "(hereafter H)")));
        let ref_host = mk(MentionRole::Ref, Some(20), Some(span(60, 71, "Host Author")), Some(span(73, 85, "supra note 1")), None, None);
        let ms_host = [ch_m, host_m, ref_host];
        assert_eq!(resolution::identify(&ms_host, 2, (16, 42)), Ok(20));
        assert_eq!(resolution::identify(&ms_host, 2, (0, 42)), Ok(10));
        assert_eq!(resolution::identify(&ms_host, 2, (5, 42)), Err(Outcome::Wrong));

        // Multi-<cite> excerpt (e.g. `<cite>Ibid.</cite>, <cite>69 L. Ed.</cite> <pin>at 551</pin>`):
        // extra_cites participates in resolution matching so right-authority `Ibid.` is not an EXTRA wrong,
        // while wrong-authority `Ibid.` still counts as Wrong.
        let mut m_multi = mk(MentionRole::Ref, Some(1), None, Some(span(37, 46, "69 L. Ed.")), Some(span(47, 53, "at 551")), None);
        m_multi.extra_cites = vec![span(30, 35, "Ibid.")];
        let ms_multi = [
            mk(MentionRole::Src, Some(1), Some(span(0, 12, "Carroll Case")), Some(span(14, 24, "267 US 132")), None, None),
            mk(MentionRole::Src, Some(2), Some(span(60, 70, "Other Case")), Some(span(72, 82, "300 US 100")), None, None),
            m_multi,
        ];
        let mut r_multi = extract_safe("");
        r_multi.citations = vec![
            mk_c(0, Form::Full, 0, "267 US 132", None),
            mk_c(1, Form::Full, 72, "300 US 100", None),
            Citation { index: 2, form: Form::Ibid, extent: native(30, "Ibid."), cite: Some(native(30, "Ibid.")), antecedent: Some(0), ..Default::default() },
            Citation { index: 3, form: Form::Short, extent: native(37, "69 L. Ed. at 551"), cite: Some(native(37, "69 L. Ed.")), pin: Some(native(47, "at 551")), antecedent: Some(0), ..Default::default() },
        ];
        let gm = resolution::rows(&ms_multi, &r_multi);
        assert_eq!((gm.rows[0].outcome, gm.extra.len()), (Outcome::Right, 0));
        r_multi.citations[2].antecedent = Some(1);
        let gm_bad = resolution::rows(&ms_multi, &r_multi);
        assert_eq!((gm_bad.rows[0].outcome, gm_bad.extra.len(), gm_bad.extra[0].outcome), (Outcome::Right, 1, Outcome::Wrong));
    }
}
