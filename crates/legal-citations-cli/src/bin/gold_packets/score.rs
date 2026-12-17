mod resolution;
mod lookup;
use super::corpus::{load_doc, read_jsonl};
use super::types::{cite_body, CharText, DocGold, ManifestRow, Mention, MentionRole, SourceRole, TextSpan};
use super::ScoreArgs;
use legal_citations::api::{extract, ExtractRequest, ExtractResponse};
use legal_citations::model::{Citation, Form, NoteRange};
use legal_citations::UnitRange;
use legal_citations::{OffsetUnit, Options};
use resolution::{Outcome, Stats as ResolutionStats};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

fn extract_engine_cites(
    text: &str,
    notes: Vec<NoteRange>,
    units: Vec<UnitRange>,
    jurisdiction_priority: Vec<String>,
    detection_tier: legal_citations::Tier,
    resolution_tier: legal_citations::Tier,
) -> Result<ExtractResponse, String> {
    let req = ExtractRequest {
        text: text.to_owned(),
        options: Options {
            resolve: true,
            notes: if notes.is_empty() { None } else { Some(notes) },
            units: if units.is_empty() { None } else { Some(units) },
            jurisdiction_priority,
            detection_tier,
            resolution_tier,
            ..Options::default()
        },
        offset_unit: OffsetUnit::Char,
    };
    extract(&req).map_err(|e| format!("extract error: {e}"))
}

#[derive(Serialize)]
struct DetectionStats {
    docs: usize,
    gold: usize,
    pred: usize,
    tp: usize,
    precision_pct: f64,
    recall_pct: f64,
    f1_pct: f64,
}

#[derive(Default, Serialize)]
struct RoleRecallStats {
    gold: usize,
    recalled: usize,
    recall_pct: f64,
}

#[derive(Default, Serialize)]
struct ScopeRecall {
    external: CitationRecall,
    internal: CitationRecall,
}

#[derive(Default, Serialize)]
struct ByQuotation<T> {
    quoted: T,
    unquoted: T,
}

impl<T> ByQuotation<T> {
    // Group after matching. A reference can cite a source on either side of a quotation.
    fn for_mention(&mut self, m: &Mention) -> &mut T {
        if m.quoted {
            &mut self.quoted
        } else {
            &mut self.unquoted
        }
    }
}

#[derive(Default, Serialize)]
struct CitationRecall {
    all: RoleRecallStats,
    introducing: RoleRecallStats,
    name_only: RoleRecallStats,
    unlabeled_source: RoleRecallStats,
    parallel: RoleRecallStats,
    repeated_full: RoleRecallStats,
    references: RoleRecallStats,
    table_of_authorities: RoleRecallStats,
}

impl CitationRecall {
    fn add(&mut self, m: &Mention, hit: bool) {
        let role = match m.role {
            MentionRole::Src => match m.source_role {
                Some(SourceRole::Introducing) => &mut self.introducing,
                Some(SourceRole::Parallel) => &mut self.parallel,
                Some(SourceRole::RepeatedFull) => &mut self.repeated_full,
                Some(SourceRole::NameOnly) => &mut self.name_only,
                None => &mut self.unlabeled_source,
            },
            MentionRole::Ref => &mut self.references,
            MentionRole::Toa => &mut self.table_of_authorities,
        };
        self.all.add(hit);
        role.add(hit);
    }
}

impl RoleRecallStats {
    fn add(&mut self, hit: bool) {
        self.gold += 1;
        self.recalled += usize::from(hit);
        self.recall_pct = pct(self.recalled, self.gold);
    }
}

#[derive(Default, Serialize)]
struct SpanFieldStats {
    gold: usize,
    pred_with_field: usize,
    exact_tp: usize,
    recall_pct: f64,
    precision_pct: f64,
}

#[derive(Serialize)]
struct HistoryStats {
    gold_with_cue: usize,
    cue_recalled: usize,
    cue_recall_pct: f64,
    gold_with_target: usize,
    target_right: usize,
    target_pct: f64,
}

#[derive(Serialize)]
struct ClusteringStats {
    total_non_first_src: usize,
    both_detected: usize,
    linked: usize,
    linked_pct: f64,
}

#[derive(Serialize)]
struct ScoreReport {
    gold_file: String,
    docs: usize,
    total_mentions: usize,
    detection: DetectionStats,
    detection_overlap: DetectionStats,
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
    unaligned_links: usize,
    resolution_by_reference_fields: BTreeMap<String, ResolutionStats>,
    resolution_by_authority_type: BTreeMap<String, ResolutionStats>,
    resolution_by_jurisdiction: BTreeMap<String, ResolutionStats>,
    resolution_by_bucket: BTreeMap<String, ResolutionStats>,
    resolution_by_era: BTreeMap<String, ResolutionStats>,
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn pct(num: usize, den: usize) -> f64 {
    if den > 0 {
        round2(100.0 * num as f64 / den as f64)
    } else {
        0.0
    }
}

fn mention_shape_label(m: &Mention) -> &'static str {
    if m.role == MentionRole::Toa {
        "toa"
    } else if m.cite.is_some() {
        "has_cite"
    } else if m.name.is_some() {
        "name_only"
    } else {
        "pin_only"
    }
}

fn authority_type_label(doc_gold: &DocGold, m: &Mention) -> &'static str {
    m.auth
        .and_then(|a| doc_gold.authorities.get(&a))
        .map_or("untyped", |ty| ty.as_str())
}

use legal_citations::model::{Format, Span};
#[cfg(test)]
use legal_citations::model::PinpointKind;

fn code_section(c: &Citation) -> Option<&str> {
    if c.format == Some(Format::Code) || c.form == Form::Unknown {
        c.fields.section.as_deref()
    } else {
        None
    }
}

// The gold pin is a printed phrase. It has no typed item annotations.
fn printed_pin(c: &Citation) -> Option<&Span> {
    c.fields.pin_cite.as_ref().or_else(|| bare_pin(c).then_some(&c.span))
}

fn pin_matches(g: &TextSpan, c: &Citation) -> bool {
    let Some(_) = code_section(c) else {
        return printed_pin(c).is_some_and(|p| (p.start, p.end, &p.text) == (g.start, g.end, &g.text));
    };
    // Code citations store the section inside the token and may continue
    // directly into a separate printed subdivision phrase.
    let mut section = c.span.text.as_str();
    if let Some(series) = c.fields.series.as_deref() {
        let Some((_, suffix)) = section.rsplit_once(series) else { return false; };
        section = suffix.trim_start();
    }
    let tail = c.fields.pin_cite.as_ref().filter(|s| s.start == c.span.end);
    g.start + section.chars().count() == c.span.end
        && g.end == tail.map_or(c.span.end, |s| s.end)
        && g.text.strip_prefix(section) == Some(tail.map_or("", |s| s.text.as_str()))
}

fn bare_pin(c: &Citation) -> bool {
    c.reasons.iter().any(|r| matches!(r.as_str(), "bare_provision_reference" | "bare_locator"))
        // "At [76]" implies ibid, but the only written field is the locator.
        || c.form == Form::Ibid && c.pinpoints.first()
            .is_some_and(|pin| c.span.start <= pin.span.start && pin.span.end <= c.span.end)
}

fn name(c: &Citation) -> Option<&Span> {
    // Parallel reporters inherit the lead case's style for resolution. It
    // occurs only once in the source, outside the later reporters' spans.
    c.style
        .as_ref()
        .filter(|style| c.parallel_group.is_none() || style.start >= c.full_span.start)
        .or_else(|| (title_only(c) && !bare_pin(c)).then_some(&c.span))
}

fn title_only(c: &Citation) -> bool {
    c.form == Form::Reference
        || (c.authority.is_legislation() && c.form == Form::Full && c.format.is_none())
}

fn cite(c: &Citation) -> Option<(usize, usize)> {
    use legal_citations::model::ParentheticalKind::{Court, Date};
    if bare_pin(c) || title_only(c) {
        return None;
    }
    if c.form == Form::Unknown && c.fields.section.is_some() {
        return None;
    }
    let end = c
        .parentheticals
        .iter()
        .filter(|p| matches!(p.kind, Court | Date) && p.span.start >= c.span.end)
        .map(|p| p.span.end)
        .max()
        .unwrap_or(c.span.end);
    if end == c.span.end {
        let (start, end, _) = cite_body(c.span.start, end, &c.span.text);
        return Some((start, end));
    }
    Some((c.span.start, end))
}

// Some annotations include the section or page in the body as well
// as in pin. Others annotate only the reporter in cite.
fn body_matches(g: &TextSpan, c: &Citation) -> bool {
    let (gs, ge, value) = g.body();
    if cite(c) == Some((gs, ge)) {
        // A court/date extension is sliced from the verified source.
        return ge > c.span.end || cite_body(c.span.start, c.span.end, &c.span.text).2 == value;
    }
    if g.start != c.span.start || cite(c).is_some_and(|(_, end)| end > c.span.end) {
        return false;
    }
    if c.format == Some(Format::Code) {
        return c
            .fields
            .series
            .as_ref()
            .is_some_and(|series| g.text.ends_with(series) && c.span.text.starts_with(&g.text));
    }
    c.form == Form::Short
        && c.span
            .text
            .rsplit_once(" at ")
            .is_some_and(|(reporter, _)| reporter == g.text)
}

fn field_range(i:usize, s:&TextSpan) -> (usize,usize) {
    if i == 1 {
        let (start,end,_) = s.body();
        (start,end)
    } else {
        (s.start,s.end)
    }
}

// One printed citation may name several authorities. Count the four written
// fields once, keeping the original row indices for authority and history checks.
fn positions(m: &Mention) -> [Option<(usize, usize)>; 4] {
    let fields = m.fields();
    std::array::from_fn(|i| fields[i].map(|s| field_range(i,s)))
}

fn occurrences(ms: &[Mention]) -> impl Iterator<Item = (usize, &Mention)> {
    let mut seen = std::collections::HashSet::with_capacity(ms.len());
    ms.iter().enumerate().filter(move |(_, m)| seen.insert(positions(m)))
}

fn native_range(p: &Citation, field: usize) -> Option<(usize,usize)> {
    let range = |s: &Span| (s.start, s.end);
    match field {
        0 => name(p).map(range),
        1 => cite(p),
        2 if code_section(p).is_some() => Some((p.span.start, p.fields.pin_cite.as_ref()
            .filter(|s| s.start == p.span.end).map_or(p.span.end, |s| s.end))),
        2 => printed_pin(p).map(range),
        _ => p.fields.explicit_short_span.as_ref().map(range),
    }
}

fn external(doc: &DocGold, c: &Citation) -> bool {
    let fields = std::iter::once((c.span.start, c.span.end))
        .chain((0..4).filter_map(|i| native_range(c, i)))
        .chain(c.pinpoints.iter().map(|pin| (pin.span.start, pin.span.end)));
    !doc.only_internal(fields)
}

fn match_predictions(
    ms: &[Mention],
    preds: &[Citation],
    totals: &mut [SpanFieldStats; 4],
) -> Vec<Option<usize>> {
    score_fields(ms, preds, totals, native_range, body_matches, pin_matches)
}

// Each field can earn credit once, even if another field on the same
// citation is wrong. A whole mention must match a single prediction.
fn score_fields<P>(
    ms: &[Mention],
    preds: &[P],
    totals: &mut [SpanFieldStats; 4],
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
                if fields.insert((i, start, end)) {
                    totals[i].gold += 1;
                }
                index.entry(key(i, start, end)).or_insert_with(Vec::new).push(gi);
            }
        }
    }
    for (pi, p) in preds.iter().enumerate() {
        let mut candidates = Vec::new();
        for (i, stat) in totals.iter_mut().enumerate() {
            let Some((start, end)) = range(p, i) else {
                continue;
            };
            stat.pred_with_field += 1;
            if let Some(indices) = index.get(&key(i, start, end)) {
                candidates.extend_from_slice(indices);
            }
        }
        candidates.sort_unstable();
        candidates.dedup();
        let mut used = [false; 4];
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

fn finish_fields(field_totals: &mut [SpanFieldStats; 4]) {
    for field in field_totals {
        field.recall_pct = pct(field.exact_tp, field.gold);
        field.precision_pct = pct(field.exact_tp, field.pred_with_field);
    }
}

fn detection_stats(docs: usize, gold: usize, pred: usize, tp: usize) -> DetectionStats {
    DetectionStats {
        docs,
        gold,
        pred,
        tp,
        precision_pct: pct(tp, pred),
        recall_pct: pct(tp, gold),
        f1_pct: pct(2 * tp, pred + gold),
    }
}

/// External extractors report only the fields they located in the input.
pub(super) fn score_spans(path: &Path) -> Result<bool, String> {
    use std::io::BufRead;
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ExternalCitation {
        name: Option<(usize, usize)>,
        cite: Option<(usize, usize)>,
        reporter: Option<(usize, usize)>,
        pin: Option<(usize, usize)>,
        short: Option<(usize, usize)>,
        reference: Option<(usize, usize)>,
        target: Option<(usize, usize)>,
    }
    impl ExternalCitation {
        fn range(&self, i: usize) -> Option<(usize, usize)> {
            [self.name, self.cite, self.pin, self.short][i]
        }
    }
    #[derive(serde::Deserialize)]
    struct Row {
        doc: String,
        text: String,
        predictions: Vec<ExternalCitation>,
    }
    #[derive(serde::Deserialize)]
    struct DocKey {
        doc: String,
    }
    let raw_rows = read_raw_lines(path)?;
    let count = raw_rows.len();
    let mut pending: HashMap<String, String> = HashMap::with_capacity(count);
    for (_, raw) in raw_rows {
        let key: DocKey = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        if pending.insert(key.doc, raw).is_some() {
            return Err("duplicate document in gold".into());
        }
    }
    let mut field_totals = std::array::from_fn(|_| SpanFieldStats::default());
    let mut results = BTreeMap::new();
    let (mut gold, mut pred, mut matched, mut overlap_matched) = (0, 0, 0, 0);
    let mut by_type = BTreeMap::new();
    let mut ov_by_type: BTreeMap<String, RoleRecallStats> = BTreeMap::new();
    let mut ov_full_by_type: BTreeMap<String, RoleRecallStats> = BTreeMap::new();
    let mut ov_cited_by_type: BTreeMap<String, RoleRecallStats> = BTreeMap::new();
    let mut recall_by_quotation = ByQuotation::<CitationRecall>::default();
    let mut resolution_overall = ResolutionStats::default();
    let mut resolution_by_quotation = ByQuotation::<ResolutionStats>::default();
    let mut resolution_by_reference_fields = BTreeMap::new();
    let mut unaligned_links = 0;
    for line in std::io::stdin().lock().lines() {
        let mut row: Row =
            serde_json::from_str(&line.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        let raw_gold = pending
            .remove(row.doc.as_str())
            .ok_or_else(|| format!("unexpected document {}", row.doc))?;
        let text = CharText::new(row.text);
        let sha256 = super::corpus::sha256_hex(text.text.as_bytes());
        let mut doc = super::v3::load_row(&raw_gold, &text, &sha256)?;
        doc.check_source(&text, &sha256)?;
        for p in &mut row.predictions {
            if [p.name, p.cite, p.pin, p.short, p.reporter, p.reference, p.target]
                .into_iter()
                .flatten()
                .any(|(start, end)| start >= end || end > text.char_len())
                || p.target.is_some() && p.reference.is_none()
            {
                return Err(format!("invalid character range or link in {}", row.doc));
            }
            if let Some((s, e)) = p.cite {
                let (start, end, _) = cite_body(s, e, text.slice(s, e).unwrap());
                p.cite = Some((start, end));
            }
        }
        row.predictions.retain(|p| {
            !doc.only_internal([p.name, p.cite, p.pin, p.short, p.reporter, p.reference].into_iter().flatten())
        });
        doc.retain_external();
        let pairs = score_fields(
            &doc.mentions,
            &row.predictions,
            &mut field_totals,
            ExternalCitation::range,
            |g, p| {
                let (s, e, _) = g.body();
                p.cite == Some((s, e)) || p.reporter == Some((g.start, g.end))
            },
            |g, p| p.pin == Some((g.start, g.end)),
        );
        let refs = row.predictions.iter().filter_map(|p| p.reference.map(|(s, e)| (p, s, e)));
        let mut links = row.predictions.iter().filter(|p| p.target.is_some()).count();
        for result in resolution::grade(&doc.mentions, refs, |p| p.target, |p| p.target.is_some()) {
            if result.prediction.is_some_and(|p| p.target.is_some()) {
                links -= 1;
            }
            let m = &doc.mentions[result.gold_index];
            resolution_overall.add(result.outcome);
            resolution_by_quotation.for_mention(m).add(result.outcome);
            resolution_by_reference_fields
                .entry(lookup::field_list(m.fields().map(|s| s.is_some())))
                .or_insert_with(ResolutionStats::default)
                .add(result.outcome);
        }
        unaligned_links += links;
        pred += row.predictions.len();
        matched += pairs.iter().flatten().count();
        let ov_hits = overlap_hits_spans(
            &doc.mentions,
            row.predictions.iter().filter_map(|p| {
                [p.name, p.cite, p.pin, p.short, p.reporter, p.reference]
                    .into_iter()
                    .flatten()
                    .reduce(|(as_, ae), (s, e)| (as_.min(s), ae.max(e)))
            }),
        );
        overlap_matched += ov_hits.iter().filter(|&&h| h).count();
        for ((gi, m), hit) in occurrences(&doc.mentions).zip(ov_hits) {
            let pair = pairs[gi];
            recall_by_quotation.for_mention(m).add(m, pair.is_some());
            gold += 1;
            let ty = authority_type_label(&doc, m).to_owned();
            let counts = by_type.entry(ty.clone()).or_insert([0usize; 2]);
            counts[0] += 1;
            counts[1] += usize::from(pair.is_some());
            ov_by_type.entry(ty.clone()).or_default().add(hit);
            if m.role == MentionRole::Src
                && m.source_role != Some(SourceRole::NameOnly)
                && (ty != "case" || m.cite.is_some())
            {
                ov_full_by_type.entry(ty.clone()).or_default().add(hit);
            }
            if m.role == MentionRole::Src && m.cite.is_some() {
                ov_cited_by_type.entry(ty).or_default().add(hit);
            }
        }
        results.insert(
            row.doc,
            serde_json::json!({"matches": pairs, "pred": row.predictions.len()}),
        );
    }
    if !pending.is_empty() {
        return Err(format!("missing {} documents", pending.len()));
    }
    finish_fields(&mut field_totals);
    let [style, cite, pinpoint, short_form] = field_totals;
    println!(
        "{}",
        serde_json::json!({
            "style":style,"cite":cite,"pinpoint":pinpoint,"short_form":short_form,
            "detection": detection_stats(count, gold, pred, matched),
            "detection_overlap": detection_stats(count, gold, pred, overlap_matched),
            "recall_by_quotation": recall_by_quotation,
            "gold_exact_by_type": by_type,
            "overlap_by_authority_type": ov_by_type,
            "overlap_full_by_authority_type": ov_full_by_type,
            "overlap_cited_by_authority_type": ov_cited_by_type,
            "resolution_overall": resolution_overall,
            "resolution_by_quotation": resolution_by_quotation,
            "resolution_by_reference_fields": resolution_by_reference_fields,
            "unaligned_links": unaligned_links,
            "documents": results
        })
    );
    Ok(true)
}

fn overlap_hits(ms: &[Mention], preds: &[Citation]) -> Vec<bool> {
    overlap_hits_spans(ms, preds.iter().map(|p| (p.span.start, p.span.end)))
}

fn overlap_hits_spans(ms: &[Mention], spans: impl Iterator<Item = (usize, usize)>) -> Vec<bool> {
    let occs: Vec<_> = occurrences(ms).map(|(_, m)| m).collect();
    let mut used = vec![false; occs.len()];
    for (ps, pe) in spans {
        if let Some(pos) = occs.iter().enumerate().position(|(idx, m)| {
            !used[idx]
                && m.fields()
                    .into_iter()
                    .flatten()
                    .any(|g| ps < g.end && g.start < pe)
        }) {
            used[pos] = true;
        }
    }
    used
}

fn score_doc_set(
    gold_file: String,
    docs: &[DocGold],
    preds_by_doc: &HashMap<String, ExtractResponse>,
    meta_by_doc: &HashMap<String, ManifestRow>,
) -> ScoreReport {
    let mut recall_by_scope = ScopeRecall::default();
    let mut recall_by_quotation = ByQuotation::<CitationRecall>::default();
    let mut lookup = lookup::Report::default();
    let mut pred_n = 0usize;
    let mut overlap_tp_total = 0usize;

    let mut shape_gold: BTreeMap<String, usize> = BTreeMap::new();
    let mut shape_rec: BTreeMap<String, usize> = BTreeMap::new();

    let mut type_gold: BTreeMap<String, usize> = BTreeMap::new();
    let mut type_rec: BTreeMap<String, usize> = BTreeMap::new();
    let mut ov_by_type: BTreeMap<String, RoleRecallStats> = BTreeMap::new();
    let mut ov_full_by_type: BTreeMap<String, RoleRecallStats> = BTreeMap::new();
    let mut ov_cited_by_type: BTreeMap<String, RoleRecallStats> = BTreeMap::new();

    let mut field_totals = std::array::from_fn(|_| SpanFieldStats::default());

    let mut hist_cue_gold = 0usize;
    let mut hist_cue_rec = 0usize;
    let mut hist_target_gold = 0usize;
    let mut hist_target_right = 0usize;

    let mut cluster_total = 0usize;
    let mut cluster_both = 0usize;
    let mut cluster_linked = 0usize;

    let mut res_all = ResolutionStats::default();
    let mut resolution_by_quotation = ByQuotation::<ResolutionStats>::default();
    let mut unaligned_links = 0;
    let mut res_by_reference_fields = BTreeMap::new();
    let mut res_by_auth_type = BTreeMap::new();
    let mut res_by_jur = BTreeMap::new();
    let mut res_by_bucket = BTreeMap::new();
    let mut res_by_era = BTreeMap::new();

    let mut total_mentions = 0usize;

    for doc_gold in docs {
        let response = &preds_by_doc[&doc_gold.doc];
        let all_preds = &response.citations;
        let clusters: HashMap<_, _> = response
            .authorities
            .iter()
            .enumerate()
            .flat_map(|(id, group)| group.iter().map(move |&idx| (idx, id)))
            .collect();
        let ms = &doc_gold.mentions;
        total_mentions += ms.len();
        pred_n += all_preds.len();
        let ov_hits = overlap_hits(ms, all_preds);
        overlap_tp_total += ov_hits.iter().filter(|&&h| h).count();

        let match_for_m = match_predictions(ms, all_preds, &mut field_totals);
        lookup.record(doc_gold, all_preds, &match_for_m);

        let mut printed_types = HashMap::new();
        let mut sources_by_auth: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut first_src_idx_by_auth: HashMap<usize, usize> = HashMap::new();
        for (gi, m) in ms.iter().enumerate() {
            let kind = authority_type_label(doc_gold, m);
            let entry = printed_types.entry(positions(m)).or_insert(kind);
            if *entry != kind {
                *entry = "mixed";
            }
            if resolution::is_anchor(m) {
                if let Some(a) = m.auth {
                    if let Some(pi) = match_for_m[gi] {
                        sources_by_auth
                            .entry(a)
                            .or_default()
                            .push(all_preds[pi].index);
                    }
                    if m.role == MentionRole::Src {
                        first_src_idx_by_auth.entry(a).or_insert(gi);
                    }
                }
            }
        }

        let meta = meta_by_doc.get(&doc_gold.doc);
        let jur = meta.map_or_else(String::new, |m| m.jurisdiction.clone());
        let bucket = meta.map_or_else(String::new, |m| m.bucket.clone());
        let era = meta.map_or_else(String::new, |m| m.era.clone());

        for ((gi, m), ov_hit) in occurrences(ms).zip(ov_hits) {
            let hit = match_for_m[gi].is_some();
            recall_by_scope.external.add(m, hit);
            recall_by_quotation.for_mention(m).add(m, hit);
            let role_key = match m.role {
                MentionRole::Src => "role:src",
                MentionRole::Ref => "role:ref",
                MentionRole::Toa => "role:toa",
            };
            let shape_key = mention_shape_label(m);
            let auth_type_key = printed_types[&positions(m)];
            *shape_gold.entry(role_key.to_owned()).or_default() += 1;
            *shape_gold.entry(format!("shape:{shape_key}")).or_default() += 1;
            *type_gold.entry(auth_type_key.to_owned()).or_default() += 1;
            if hit {
                *shape_rec.entry(role_key.to_owned()).or_default() += 1;
                *shape_rec.entry(format!("shape:{shape_key}")).or_default() += 1;
                *type_rec.entry(auth_type_key.to_owned()).or_default() += 1;
            }
            ov_by_type
                .entry(auth_type_key.to_owned())
                .or_default()
                .add(ov_hit);
            if m.role == MentionRole::Src
                && m.source_role != Some(SourceRole::NameOnly)
                && (auth_type_key != "case" || m.cite.is_some())
            {
                ov_full_by_type
                    .entry(auth_type_key.to_owned())
                    .or_default()
                    .add(ov_hit);
            }
            if m.role == MentionRole::Src && m.cite.is_some() {
                ov_cited_by_type
                    .entry(auth_type_key.to_owned())
                    .or_default()
                    .add(ov_hit);
            }

            // History grading: check against all preds near the mention or its principal
            for hist in &m.hist {
                hist_cue_gold += 1;
                let cue_hit = all_preds.iter().any(|p| {
                    p.history
                        .iter()
                        .any(|h| (h.span.start, h.span.end) == (hist.cue.start, hist.cue.end))
                });
                if cue_hit {
                    hist_cue_rec += 1;
                }
                if let Some(principal_auth) = hist.of {
                    hist_target_gold += 1;
                    let target_ok = all_preds.iter().any(|p| {
                        p.history.iter().any(|h| {
                            if (h.span.start, h.span.end) != (hist.cue.start, hist.cue.end) {
                                return false;
                            }
                            let Some(t_idx) = h.target else {
                                return false;
                            };
                            match_for_m[gi].is_some_and(|pi| all_preds[pi].index == t_idx)
                                || sources_by_auth
                                    .get(&principal_auth)
                                    .is_some_and(|srcs| srcs.contains(&t_idx))
                        })
                    });
                    if target_ok {
                        hist_target_right += 1;
                    }
                }
            }

            // Src clustering (non-first Src sharing auth)
            if m.role == MentionRole::Src {
                if let Some(a) = m.auth {
                    if let Some(&first_gi) = first_src_idx_by_auth.get(&a) {
                        if first_gi != gi {
                            cluster_total += 1;
                            if let (Some(pi), Some(first_pi)) =
                                (match_for_m[gi], match_for_m[first_gi])
                            {
                                cluster_both += 1;
                                let p = &all_preds[pi];
                                let fp = &all_preds[first_pi];
                                let same_group = p.parallel_group.is_some()
                                    && p.parallel_group == fp.parallel_group;
                                let ant_link = p.antecedent == Some(fp.index)
                                    || fp.parallel_group.is_some()
                                        && p.antecedent == fp.parallel_group;
                                let same_key = p.key.is_some() && p.key == fp.key;
                                let same_cluster = clusters
                                    .get(&p.index)
                                    .is_some_and(|id| Some(id) == clusters.get(&fp.index));
                                if same_group || ant_link || same_key || same_cluster {
                                    cluster_linked += 1;
                                }
                            }
                        }
                    }
                }
            }
        }

        let mut links = all_preds
            .iter()
            .filter(|p| resolution::has_link(response, p))
            .count();
        for row in resolution::rows(ms, response) {
            let m = &ms[row.gold_index];
            if row
                .prediction
                .is_some_and(|p| resolution::has_link(response, p))
            {
                links -= 1;
            }
            res_all.add(row.outcome);
            resolution_by_quotation.for_mention(m).add(row.outcome);
            let fields = lookup::field_list(m.fields().map(|s| s.is_some()));
            for (map, key) in [
                (&mut res_by_reference_fields, fields.as_str()),
                (&mut res_by_auth_type, authority_type_label(doc_gold, m)),
                (&mut res_by_jur, jur.as_str()),
                (&mut res_by_bucket, bucket.as_str()),
                (&mut res_by_era, era.as_str()),
            ] {
                let key = if key.is_empty() { "unknown" } else { key };
                map.entry(key.to_owned())
                    .or_insert_with(ResolutionStats::default)
                    .add(row.outcome);
            }
        }
        unaligned_links += links;
    }

    let all = &recall_by_scope.external.all;
    let detection = detection_stats(docs.len(), all.gold, pred_n, all.recalled);
    let detection_overlap = detection_stats(docs.len(), all.gold, pred_n, overlap_tp_total);

    let build_role_map = |gold_map: BTreeMap<String, usize>,
                          rec_map: &BTreeMap<String, usize>|
     -> BTreeMap<String, RoleRecallStats> {
        gold_map
            .into_iter()
            .map(|(k, g)| {
                let rec = *rec_map.get(&k).unwrap_or(&0);
                (
                    k,
                    RoleRecallStats {
                        gold: g,
                        recalled: rec,
                        recall_pct: pct(rec, g),
                    },
                )
            })
            .collect()
    };

    let by_shape = build_role_map(shape_gold, &shape_rec);
    let by_authority_type = build_role_map(type_gold, &type_rec);

    finish_fields(&mut field_totals);
    let [style, cite, pinpoint, short_form] = field_totals;

    ScoreReport {
        gold_file,
        recall_by_scope,
        recall_by_quotation,
        lookup,
        docs: docs.len(),
        total_mentions,
        detection,
        detection_overlap,
        by_shape,
        by_authority_type,
        overlap_by_authority_type: ov_by_type,
        overlap_full_by_authority_type: ov_full_by_type,
        overlap_cited_by_authority_type: ov_cited_by_type,
        style,
        cite,
        pinpoint,
        short_form,
        history: HistoryStats {
            gold_with_cue: hist_cue_gold,
            cue_recalled: hist_cue_rec,
            cue_recall_pct: pct(hist_cue_rec, hist_cue_gold),
            gold_with_target: hist_target_gold,
            target_right: hist_target_right,
            target_pct: pct(hist_target_right, hist_target_gold),
        },
        clustering: ClusteringStats {
            total_non_first_src: cluster_total,
            both_detected: cluster_both,
            linked: cluster_linked,
            linked_pct: pct(cluster_linked, cluster_both),
        },
        resolution_overall: res_all,
        resolution_by_quotation,
        unaligned_links,
        resolution_by_reference_fields: res_by_reference_fields,
        resolution_by_authority_type: res_by_auth_type,
        resolution_by_jurisdiction: res_by_jur,
        resolution_by_bucket: res_by_bucket,
        resolution_by_era: res_by_era,
    }
}

fn span_snippet(s: &Option<TextSpan>) -> &str {
    s.as_ref().map_or("", |t| t.text.as_str())
}

fn dump_error_samples(docs: &[DocGold], preds_by_doc: &HashMap<String, ExtractResponse>) {
    let mut fp_counts: HashMap<(String, String), usize> = HashMap::new();
    let mut det_by_reason: HashMap<String, (usize, usize)> = HashMap::new();
    let mut res_by_reason: HashMap<String, (usize, usize, usize)> = HashMap::new();
    let mut wrong_by_reason: HashMap<String, Vec<String>> = HashMap::new();
    let mut unans_by_reason: HashMap<String, Vec<String>> = HashMap::new();
    let mut missed_full_case: Vec<String> = Vec::new();
    let mut missed_formal_leg: Vec<String> = Vec::new();
    let mut missed_refs: Vec<String> = Vec::new();
    let mut ov_sig_counts: HashMap<String, usize> = HashMap::new();
    let mut ov_sig_docs: HashMap<String, std::collections::HashSet<String>> = HashMap::new();
    let mut ov_sig_samples: HashMap<String, Vec<String>> = HashMap::new();
    let mut ov_by_reason: HashMap<String, usize> = HashMap::new();
    let mut ov_fp_by_reason: HashMap<String, (usize, Vec<String>)> = HashMap::new();
    let mut ov_total = 0usize;
    let mut missed_clusters: BTreeMap<String, (usize, Vec<String>)> = BTreeMap::new();

    let pred_field_text = |p: &Citation, field: usize| -> String {
        match field {
            0 => name(p).map(|s| s.text.clone()).unwrap_or_default(),
            1 => {
                if cite(p).is_some() {
                    p.span.text.clone()
                } else {
                    String::new()
                }
            }
            2 => {
                if code_section(p).is_some() {
                    let tail = p.fields.pin_cite.as_ref().filter(|s| s.start == p.span.end)
                        .map_or("", |s| s.text.as_str());
                    format!("{}{tail}", p.span.text)
                } else {
                    printed_pin(p).map(|s| s.text.clone()).unwrap_or_default()
                }
            }
            _ => p.fields.explicit_short_span.as_ref().map(|s| s.text.clone()).unwrap_or_default(),
        }
    };

    for doc_gold in docs {
        let response = &preds_by_doc[&doc_gold.doc];
        let all_preds = &response.citations;
        let clusters: HashMap<_, _> = response
            .authorities
            .iter()
            .enumerate()
            .flat_map(|(id, group)| group.iter().map(move |&idx| (idx, id)))
            .collect();
        let match_for_m = match_predictions(&doc_gold.mentions, all_preds, &mut Default::default());
        {
            let mut first_src: HashMap<usize, usize> = HashMap::new();
            for (gi, m) in doc_gold.mentions.iter().enumerate() {
                if m.role == MentionRole::Src {
                    if let Some(a) = m.auth {
                        let first_gi = *first_src.entry(a).or_insert(gi);
                        if first_gi != gi {
                            if let (Some(pi), Some(fpi)) = (match_for_m[gi], match_for_m[first_gi]) {
                                let (p, fp) = (&all_preds[pi], &all_preds[fpi]);
                                let linked = (p.parallel_group.is_some() && p.parallel_group == fp.parallel_group)
                                    || p.antecedent == Some(fp.index)
                                    || fp.antecedent == Some(p.index)
                                    || (p.antecedent.is_some() && p.antecedent == fp.antecedent)
                                    || (p.key.is_some() && p.key == fp.key)
                                    || clusters.get(&p.index).is_some_and(|id| Some(id) == clusters.get(&fp.index));
                                if !linked {
                                    let auth_type = doc_gold.authorities.get(&a)
                                        .map_or_else(|| "unknown".to_owned(), |t| format!("{t:?}"));
                                    let bucket = format!("{auth_type}:{:?}->{:?}:k{}/{}", fp.form, p.form,
                                        usize::from(fp.key.is_some()), usize::from(p.key.is_some()));
                                    let entry = missed_clusters.entry(bucket).or_default();
                                    entry.0 += 1;
                                    let jur = doc_gold.doc.split('-').next().unwrap_or("");
                                    if entry.1.len() < 8 && !entry.1.iter().any(|s| s.starts_with(jur)) {
                                        let fmt_p = |c: &Citation| format!("{:?} r={} key={:?} st={:?} sp={:?}",
                                            c.authority, c.reasons.first().map_or("", String::as_str),
                                            c.key, c.style.as_ref().map(|s| &s.text), &c.span.text);
                                        entry.1.push(format!("{}: FIRST({}) vs NEXT({})", doc_gold.doc, fmt_p(fp), fmt_p(p)));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        let mut used = vec![false; all_preds.len()];
        for &index in match_for_m.iter().flatten() {
            used[index] = true;
        }
        for (p, any_hit) in all_preds.iter().zip(&used) {
            let entry = det_by_reason
                .entry(p.reasons.first().cloned().unwrap_or_default())
                .or_default();
            if *any_hit {
                entry.0 += 1;
            } else {
                entry.1 += 1;
                let snippet: String = p.span.text.chars().take(48).collect();
                *fp_counts
                    .entry((format!("{:?}", p.form), snippet))
                    .or_default() += 1;
            }
        }
        let occs: Vec<_> = occurrences(&doc_gold.mentions).collect();
        let mut ov_used = used.clone();
        for &(gi, m) in &occs {
            if match_for_m[gi].is_some() {
                continue;
            }
            let overlap_pi = all_preds.iter().enumerate().position(|(pi, p)| {
                !ov_used[pi]
                    && m.fields()
                        .into_iter()
                        .flatten()
                        .any(|g| p.span.start < g.end && g.start < p.span.end)
            });
            if let Some(pi) = overlap_pi {
                ov_used[pi] = true;
                ov_total += 1;
                let p = &all_preds[pi];
                let reason = p.reasons.first().map_or("unknown", String::as_str);
                *ov_by_reason.entry(reason.to_owned()).or_default() += 1;
                const NAMES: [&str; 4] = ["style", "cite", "pin", "short"];
                let mut sig_parts = Vec::new();
                let mut diff_parts = Vec::new();
                for (i, g) in m.fields().into_iter().enumerate() {
                    let pred_r = native_range(p, i);
                    let kind = match (g, pred_r) {
                        (None, None) => continue,
                        (Some(_), None) => "missing",
                        (None, Some(_)) => "extra",
                        (Some(g), Some(_)) => {
                            let ok = match i {
                                1 => body_matches(g, p),
                                2 => pin_matches(g, p),
                                _ => pred_r == Some((g.start, g.end)),
                            };
                            if ok { continue; }
                            "span"
                        }
                    };
                    sig_parts.push(format!("{}:{kind}", NAMES[i]));
                    let gt = g.map_or("", |s| s.text.as_str()).replace('\n', " ");
                    let pt = pred_field_text(p, i).replace('\n', " ");
                    diff_parts.push(format!("{}(G={gt:?} | P={pt:?})", NAMES[i]));
                }
                let sig = if sig_parts.is_empty() {
                    "other".to_owned()
                } else {
                    sig_parts.join("+")
                };
                *ov_sig_counts.entry(sig.clone()).or_default() += 1;
                let doc_set = ov_sig_docs.entry(sig.clone()).or_default();
                let is_new_doc = doc_set.insert(doc_gold.doc.clone());
                let samples = ov_sig_samples.entry(sig).or_default();
                if samples.len() < 4 && (is_new_doc || samples.is_empty()) {
                    samples.push(format!(
                        "{} [{reason}] {}",
                        doc_gold.doc,
                        diff_parts.join("; ")
                    ));
                }
            }
        }
        for (pi, p) in all_preds.iter().enumerate() {
            if !ov_used[pi] {
                let reason = p.reasons.first().cloned().unwrap_or_default();
                let entry = ov_fp_by_reason.entry(reason).or_default();
                entry.0 += 1;
                if entry.1.len() < 6 {
                    let s: String = p.span.text.chars().take(60).collect();
                    entry.1.push(format!("{}: {s:?}", doc_gold.doc));
                }
            }
        }
        for &(gi, m) in &occs {
            let hit = match_for_m[gi].map(|pi| &all_preds[pi]);
            if hit.is_none() {
                let label = if m.cite.is_some() {
                    span_snippet(&m.cite)
                } else if m.name.is_some() {
                    span_snippet(&m.name)
                } else {
                    span_snippet(&m.pin)
                };
                if missed_refs.len() < 15 {
                    missed_refs.push(format!("{}: {:?}", doc_gold.doc, label));
                }
                let ty = authority_type_label(doc_gold, m);
                let has_ov = all_preds.iter().any(|p| {
                    m.fields().into_iter().flatten().any(|g| p.span.start < g.end && g.start < p.span.end)
                });
                if !has_ov
                    && m.role == MentionRole::Src
                    && m.source_role != Some(SourceRole::NameOnly)
                    && (ty != "case" || m.cite.is_some())
                {
                    if ty == "case" && missed_full_case.len() < 25
                        && !missed_full_case.iter().any(|s| s.starts_with(&doc_gold.doc))
                    {
                        missed_full_case.push(format!(
                            "{}: name={:?} cite={:?}",
                            doc_gold.doc, span_snippet(&m.name), span_snippet(&m.cite)
                        ));
                    } else if ty == "leg" && m.cite.is_some() && missed_formal_leg.len() < 25
                        && !missed_formal_leg.iter().any(|s| s.starts_with(&doc_gold.doc))
                    {
                        missed_formal_leg.push(format!(
                            "{}: name={:?} cite={:?}",
                            doc_gold.doc, span_snippet(&m.name), span_snippet(&m.cite)
                        ));
                    }
                }
            }
        }
        for row in resolution::rows(&doc_gold.mentions, response) {
            let Some(h) = row.prediction else { continue };
            let rr = response
                .resolutions
                .iter()
                .find(|r| r.index == h.index)
                .map_or("none", |r| r.reason);
            let re = res_by_reason.entry(rr.to_owned()).or_default();
            match row.outcome {
                Outcome::Right => re.0 += 1,
                Outcome::Wrong => {
                    re.1 += 1;
                    let bucket = wrong_by_reason.entry(rr.to_owned()).or_default();
                    if bucket.len() < 6 && !bucket.iter().any(|s| s.starts_with(&doc_gold.doc)) {
                        bucket.push(format!(
                            "{}: {:?} (style={:?}) -> {:?}, exp={:?}, got={:?}",
                            doc_gold.doc,
                            h.span.text,
                            h.style.as_ref().map(|s| s.text.as_str()),
                            resolution::target(response, h).map(|(_, _, text)| text),
                            doc_gold.mentions[row.gold_index].auth,
                            row.target_auth
                        ));
                    }
                }
                Outcome::Unanswered => {
                    re.2 += 1;
                    let bucket = unans_by_reason.entry(rr.to_owned()).or_default();
                    if bucket.len() < 5 && !bucket.iter().any(|s| s.starts_with(&doc_gold.doc)) {
                        let gm = &doc_gold.mentions[row.gold_index];
                        let target = gm.auth.and_then(|a| {
                            doc_gold.mentions.iter().find(|x| x.role == MentionRole::Src && x.auth == Some(a))
                                .map(|x| format!("{} | {}", span_snippet(&x.name), span_snippet(&x.cite)))
                        });
                        bucket.push(format!(
                            "{}: {:?} (style={:?}, form={:?}) exp={:?}",
                            doc_gold.doc,
                            h.span.text,
                            h.style.as_ref().map(|s| s.text.as_str()),
                            h.form,
                            target
                        ));
                    }
                }
                _ => {}
            }
        }
    }

    let mut top_fps: Vec<_> = fp_counts.into_iter().collect();
    top_fps.sort_by_key(|a| std::cmp::Reverse(a.1));
    eprintln!("=== TOP 15 FPs ===");
    for ((form, text), count) in top_fps.into_iter().take(15) {
        eprintln!("  {count:3} [{form}] {text:?}");
    }
    eprintln!("=== SAMPLE MISSED MENTIONS (first 15) ===");
    for item in missed_refs {
        eprintln!("  {item}");
    }
    eprintln!("=== DETECTION BY REASON (FP > 0, sorted by FP) ===");
    let mut det_rows: Vec<_> = det_by_reason
        .into_iter()
        .filter(|(_, (_, fp))| *fp > 0)
        .collect();
    det_rows.sort_by_key(|a| std::cmp::Reverse(a.1 .1));
    for (reason, (tp, fp)) in det_rows {
        let ratio = if fp > 0 {
            tp as f64 / fp as f64
        } else {
            f64::INFINITY
        };
        eprintln!(
            "  {reason:32} TP={tp:5} FP={fp:4}  ratio={ratio:6.1}:1  P={:.2}%",
            pct(tp, tp + fp)
        );
    }
    eprintln!("=== PURE OVERLAP FP BY REASON (sorted by count) ===");
    let mut ov_fp_rows: Vec<_> = ov_fp_by_reason.into_iter().collect();
    ov_fp_rows.sort_by_key(|a| std::cmp::Reverse(a.1 .0));
    for (reason, (count, samples)) in ov_fp_rows.into_iter().take(25) {
        eprintln!("  {reason:32} ovFP={count:4}  samples={}", samples.join(" | "));
    }
    eprintln!("=== RESOLUTION BY REASON (sorted by wrong, then unanswered) ===");
    let mut res_rows: Vec<_> = res_by_reason.into_iter().collect();
    res_rows.sort_by_key(|a| std::cmp::Reverse((a.1 .1, a.1 .2)));
    for (reason, (right, wrong, unans)) in &res_rows {
        let ratio = if *wrong > 0 { *right as f64 / *wrong as f64 } else { f64::INFINITY };
        eprintln!(
            "  {reason:36} R={right:4} W={wrong:3} U={unans:5}  ratio={ratio:6.1}:1  wrong={:.2}%",
            pct(*wrong, right + wrong)
        );
    }
    eprintln!("=== SAMPLE WRONG RESOLUTIONS BY REASON ===");
    for (reason, (_, wrong, _)) in res_rows.iter().filter(|(_, (_, w, _))| *w > 0).take(12) {
        eprintln!("-- [{reason}] (W={wrong}) --");
        for item in wrong_by_reason.get(reason).into_iter().flatten() {
            eprintln!("    {item}");
        }
    }
    eprintln!("=== SAMPLE UNANSWERED RESOLUTIONS BY REASON ===");
    let mut unans_rows = res_rows.clone();
    unans_rows.sort_by_key(|a| std::cmp::Reverse(a.1 .2));
    for (reason, (_, _, unans)) in unans_rows.iter().filter(|(_, (_, _, u))| *u > 0).take(12) {
        eprintln!("-- [{reason}] (U={unans}) --");
        for item in unans_by_reason.get(reason).into_iter().flatten() {
            eprintln!("    {item}");
        }
    }
    eprintln!("=== MISSED FULL CASES (no overlap, diverse docs) ===");
    for item in missed_full_case { eprintln!("  {item}"); }
    eprintln!("=== MISSED FORMAL LEG (no overlap, diverse docs) ===");
    for item in missed_formal_leg { eprintln!("  {item}"); }
    eprintln!("=== MISSED CLUSTERS BY AUTHORITY TYPE ===");
    let mut cl_rows: Vec<_> = missed_clusters.into_iter().collect();
    cl_rows.sort_by_key(|a| std::cmp::Reverse(a.1 .0));
    for (auth_type, (count, samples)) in cl_rows {
        eprintln!("-- [{auth_type}] (missed={count}) --");
        for sample in samples { eprintln!("    {sample}"); }
    }
    eprintln!("=== OVERLAP-ONLY BREAKDOWN (total={ov_total}) ===");
    let mut sig_rows: Vec<_> = ov_sig_counts.into_iter().collect();
    sig_rows.sort_by_key(|a| std::cmp::Reverse(a.1));
    for (sig, count) in sig_rows.iter().take(18) {
        let doc_count = ov_sig_docs.get(sig).map_or(0, std::collections::HashSet::len);
        eprintln!(
            "  {count:5} ({:5.2}%, {doc_count:3} docs)  {sig}",
            pct(*count, ov_total)
        );
    }
    eprintln!("=== OVERLAP-ONLY BY REASON (top 15) ===");
    let mut ov_reason_rows: Vec<_> = ov_by_reason.into_iter().collect();
    ov_reason_rows.sort_by_key(|a| std::cmp::Reverse(a.1));
    for (reason, count) in ov_reason_rows.into_iter().take(15) {
        eprintln!("  {reason:32} {count:5} ({:5.2}%)", pct(count, ov_total));
    }
    eprintln!("=== OVERLAP-ONLY SAMPLES (top 8 patterns in >= 5 docs) ===");
    for (sig, count) in sig_rows
        .into_iter()
        .filter(|(sig, _)| ov_sig_docs.get(sig).is_some_and(|d| d.len() >= 5))
        .take(8)
    {
        let doc_count = ov_sig_docs[&sig].len();
        eprintln!("-- {sig} ({count} hits across {doc_count} docs) --");
        if let Some(samples) = ov_sig_samples.get(&sig) {
            for sample in samples {
                eprintln!("    {sample}");
            }
        }
    }
}

fn read_set<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Vec<T>, String> {
    if !path.is_dir() {
        return read_jsonl(path);
    }
    let mut rows = Vec::new();
    for file in super::corpus::jurisdiction_files(path)?.into_values() {
        rows.extend(read_jsonl::<T>(&file)?);
    }
    if rows.is_empty() {
        return Err(format!("no rows in {}", path.display()));
    }
    Ok(rows)
}

fn read_raw_lines(path: &Path) -> Result<Vec<(String, String)>, String> {
    #[derive(serde::Deserialize)]
    struct DocHeader {
        doc: String,
    }
    let mut rows = Vec::new();
    let files: Vec<_> = if !path.is_dir() {
        vec![path.to_path_buf()]
    } else {
        super::corpus::jurisdiction_files(path)?
            .into_values()
            .collect()
    };
    for file in files {
        let text = fs::read_to_string(&file).map_err(|e| format!("read {}: {e}", file.display()))?;
        for (line_no, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let header: DocHeader = serde_json::from_str(line)
                .map_err(|e| format!("{}:{}: {e}", file.display(), line_no + 1))?;
            rows.push((header.doc, line.to_owned()));
        }
    }
    if rows.is_empty() {
        return Err(format!("no rows in {}", path.display()));
    }
    Ok(rows)
}

fn parse_tier(raw: &str, flag: &str) -> Result<legal_citations::Tier, String> {
    match raw.to_ascii_lowercase().as_str() {
        "safest" => Ok(legal_citations::Tier::Safest),
        "safe" => Ok(legal_citations::Tier::Safe),
        "moderate" => Ok(legal_citations::Tier::Moderate),
        "aggressive" => Ok(legal_citations::Tier::Aggressive),
        other => Err(format!(
            "unknown {flag} {other:?} (expected safest|safe|moderate|aggressive)"
        )),
    }
}

fn dump_all_misses(
    path: &Path,
    docs: &[DocGold],
    preds_by_doc: &HashMap<String, ExtractResponse>,
    meta_by_doc: &HashMap<String, ManifestRow>,
) -> Result<(), String> {
    use std::io::Write;
    let file = std::fs::File::create(path).map_err(|e| format!("create {}: {e}", path.display()))?;
    let mut out = std::io::BufWriter::new(file);
    for doc_gold in docs {
        let Some(response) = preds_by_doc.get(&doc_gold.doc) else { continue };
        let jur = meta_by_doc.get(&doc_gold.doc).map_or("", |m| m.jurisdiction.as_str());
        let preds = &response.citations;
        let ov_hits = overlap_hits(&doc_gold.mentions, preds);
        for ((_, m), hit) in occurrences(&doc_gold.mentions).zip(ov_hits) {
            if hit { continue; }
            let ty = authority_type_label(doc_gold, m);
            let is_full_case = ty == "case"
                && m.role == MentionRole::Src
                && m.source_role != Some(SourceRole::NameOnly)
                && m.cite.is_some();
            let is_formal_leg = ty == "leg" && m.role == MentionRole::Src && m.cite.is_some();
            if !is_full_case && !is_formal_leg { continue; }
            let row = serde_json::json!({
                "doc": doc_gold.doc,
                "jur": jur,
                "ty": ty,
                "role": format!("{:?}", m.role),
                "name": m.name.as_ref().map_or("", |s| s.text.as_str()),
                "cite": m.cite.as_ref().map_or("", |s| s.text.as_str()),
                "pin": m.pin.as_ref().map_or("", |s| s.text.as_str()),
                "cite_start": m.cite.as_ref().map(|s| s.start),
                "cite_end": m.cite.as_ref().map(|s| s.end),
                "name_start": m.name.as_ref().map(|s| s.start),
                "name_end": m.name.as_ref().map(|s| s.end),
            });
            writeln!(out, "{row}").map_err(|e| format!("write {}: {e}", path.display()))?;
        }
    }
    out.flush().map_err(|e| format!("flush {}: {e}", path.display()))?;
    Ok(())
}

pub(super) fn run(args: ScoreArgs) -> Result<bool, String> {
    let gold_path: &Path = &args.gold;
    let manifest_path: &Path = &args.manifest;
    let corpus_root = args.corpus_root.as_deref();

    let detection_tier = parse_tier(&args.detection_tier, "--detection-tier")?;
    let resolution_tier = parse_tier(&args.resolution_tier, "--resolution-tier")?;
    if let Some(pack_path) = args.extents_pack.as_deref() {
        let pack = fs::read_to_string(pack_path)
            .map_err(|e| format!("read extents pack {}: {e}", pack_path.display()))?;
        legal_citations::register_extents(&pack);
    }

    let mut raw_rows = read_raw_lines(gold_path)?;
    let manifest: Vec<ManifestRow> = read_set(manifest_path)?;
    let mut meta_by_doc = HashMap::with_capacity(manifest.len());
    for row in manifest {
        if meta_by_doc.insert(row.id.clone(), row).is_some() {
            return Err("duplicate document in manifest".into());
        }
    }
    let mut seen = std::collections::HashSet::new();
    for (doc_id, _) in &raw_rows {
        if !seen.insert(doc_id.clone()) {
            return Err(format!("duplicate document in gold: {doc_id}"));
        }
        if !meta_by_doc.contains_key(doc_id) {
            return Err(format!(
                "doc {doc_id:?} missing from {}",
                manifest_path.display()
            ));
        }
    }
    if let Some(limit) = args.limit_per_jurisdiction {
        let mut counts = HashMap::new();
        raw_rows.retain(|(doc_id, _)| {
            let count = counts
                .entry(&meta_by_doc[doc_id].jurisdiction)
                .or_insert(0);
            *count += 1;
            *count <= limit.get()
        });
    }

    legal_citations::warm();
    let workers = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(4)
        .min(raw_rows.len().max(1));
    let next_idx = std::sync::atomic::AtomicUsize::new(0);
    type DocPredChunk = Vec<(usize, DocGold, ExtractResponse)>;

    let results: Result<Vec<DocPredChunk>, String> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                let next_idx = &next_idx;
                let raw_rows = &raw_rows;
                let meta_by_doc = &meta_by_doc;
                s.spawn(move || -> Result<DocPredChunk, String> {
                    let mut local = Vec::new();
                    loop {
                        let i = next_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some((doc_id, raw_line)) = raw_rows.get(i) else {
                            break;
                        };
                        let m = &meta_by_doc[doc_id];
                        let loaded = load_doc(
                            &m.corpus_path,
                            m.units_file.as_deref(),
                            corpus_root,
                            manifest_path,
                        )?;
                        let doc_gold = super::v3::load_row(raw_line, &loaded.text, &loaded.sha256)?;
                        doc_gold.check_source(&loaded.text, &loaded.sha256)?;
                        let mapped_jur = match m.jurisdiction.as_str() {
                            "sct" => "uk-sc",
                            "nir" => "uk-ni",
                            other => other,
                        };
                        let priority = if args.scoped
                            && !mapped_jur.is_empty()
                            && legal_citations::registry::registry()
                                .jurisdiction(mapped_jur)
                                .is_some()
                        {
                            vec![mapped_jur.to_owned()]
                        } else {
                            Vec::new()
                        };
                        let cites = extract_engine_cites(
                            &loaded.text.text,
                            loaded.notes,
                            loaded.units,
                            priority,
                            detection_tier,
                            resolution_tier,
                        )?;
                        local.push((i, doc_gold, cites));
                    }
                    Ok(local)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().map_err(|_| "score worker panicked".to_owned())?)
            .collect()
    });

    let mut flat: Vec<(usize, DocGold, ExtractResponse)> = results?.into_iter().flatten().collect();
    flat.sort_by_key(|(i, _, _)| *i);
    let mut docs = Vec::with_capacity(flat.len());
    let mut preds_by_doc: HashMap<String, ExtractResponse> = HashMap::with_capacity(flat.len());
    for (_, doc_gold, cites) in flat {
        preds_by_doc.insert(doc_gold.doc.clone(), cites);
        docs.push(doc_gold);
    }

    let mut internal = CitationRecall::default();
    for doc in &mut docs {
        let response = preds_by_doc.get_mut(&doc.doc).unwrap();
        // Diagnostic only. Use the raw predictions before excluding record
        // material from external precision, recall and authority resolution.
        let records: Vec<_> = doc.mentions.iter().filter(|m| m.internal).cloned().collect();
        if !records.is_empty() {
            let pairs = match_predictions(&records, &response.citations, &mut Default::default());
            for (i, m) in occurrences(&records) {
                internal.add(m, pairs[i].is_some());
            }
        }
        response
            .citations
            .retain(|c| external(doc, c));
        doc.retain_external();
    }
    if args.dump_errors {
        dump_error_samples(&docs, &preds_by_doc);
    }
    if let Some(miss_path) = &args.dump_misses {
        dump_all_misses(miss_path, &docs, &preds_by_doc, &meta_by_doc)?;
    }

    let mut report = score_doc_set(
        gold_path.display().to_string(),
        &docs,
        &preds_by_doc,
        &meta_by_doc,
    );

    report.recall_by_scope.internal = internal;
    let json_text = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    if let Some(out) = args.out.as_deref() {
        if let Some(parent) = out.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("create {}: {e}", parent.display()))?;
            }
        }
        fs::write(out, format!("{json_text}\n"))
            .map_err(|e| format!("write {}: {e}", out.display()))?;
    }
    println!("{json_text}");
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{AuthorityType, HistoryLink};

    fn span(start: usize, end: usize, text: &str) -> TextSpan {
        TextSpan {
            start,
            end,
            text: text.to_owned(),
        }
    }

    #[test]
    fn requires_exact_field_ranges_and_consumes_each_once() {
        let mention = Mention {
            source_role: None, identifiers: vec![],
            internal: false,
            role: MentionRole::Src,
            auth: None,
            name: Some(span(1, 4, "Été")),
            cite: Some(span(6, 16, "2020 SCC 1")),
            pin: Some(span(17, 21, "at 2")),
            short: Some(span(22, 25, "[E]")),
            hist: Vec::new(),
            quoted: false,
        };
        let gold = std::slice::from_ref(&mention);
        let mut pred = Citation {
            span: native(6, "2020 SCC 1"),
            style: Some(native(1, "\u{c9}t\u{e9}")),
            ..Default::default()
        };
        pred.fields.explicit_short_span = Some(native(22, "[E]"));
        pred.fields.pin_cite = Some(native(18, "t 2"));
        assert_eq!(matches(gold, std::slice::from_ref(&pred)), [None]);
        pred.fields.pin_cite = Some(native(17, "at 2"));
        assert_eq!(matches(gold, &[pred.clone(), pred.clone()]), [Some(0)]);
        assert_eq!(
            matches(&[mention.clone(), mention], &[pred]),
            [Some(0), None]
        );
    }

    fn matches(ms: &[Mention], preds: &[Citation]) -> Vec<Option<usize>> {
        match_predictions(ms, preds, &mut Default::default())
    }

    #[test]
    fn roles_come_only_from_the_annotated_occurrence() {
        let mut rows: Vec<Mention> = serde_json::from_value(serde_json::json!([
            {"role":"src","auth":1,"internal":false,"source_role":"name_only","name":span(0,12,"R. v. Wigman")},
            {"role":"src","auth":1,"internal":false,"source_role":"introducing","cite":span(42,61,"[1987] 1 S.C.R. 246")},
            {"role":"src","auth":1,"internal":false,"cite":span(63,73,"1987 SCC 1")},
            {"role":"src","auth":1,"internal":false,"source_role":"parallel","cite":span(80,90,"1987 SCC 2")},
            {"role":"src","auth":1,"internal":false,"source_role":"repeated_full","cite":span(97,116,"[1987] 1 S.C.R. 246")}
        ])).unwrap();
        for _ in 0..2 {
            let mut stats = CitationRecall::default();
            for row in &rows {
                stats.add(row, true);
            }
            assert_eq!(stats.all.gold, 5);
            assert_eq!(stats.name_only.gold, 1);
            assert_eq!(stats.introducing.gold, 1);
            assert_eq!(stats.parallel.gold, 1);
            assert_eq!(stats.repeated_full.gold, 1);
            assert_eq!(stats.unlabeled_source.gold, 1);
            rows.reverse();
        }
    }

    fn native(start: usize, text: &str) -> Span {
        Span {
            start,
            end: start + text.chars().count(),
            text: text.into(),
        }
    }

    #[test]
    fn optional_delimiters_preserve_every_citation_character_and_its_position() {
        for (gold, at, pred, pos, hit) in [
            ("(n 3)", 12, "n 3", 13, true),
            ("n 3", 13, "(n 3)", 12, true),
            ("(supra)", 10, "supra", 11, true),
            ("Ibid", 11, "Ibid.", 11, true),
            ("supra", 2, "supra,", 2, true),
            ("As above.", 11, "As above", 11, true),
            ("Ibid", 11, "Ibid.", 18, false),
            ("n 3", 13, "(n 4)", 12, false),
            ("n 3", 13, "(n 30)", 12, false),
            ("n 3", 13, "(n 3, at 10)", 12, false),
            ("2016 SCC 27", 11, "(2016 SCC 27)", 10, false),
            ("(Cap. 569)", 10, "Cap. 569", 11, true),
            ("Cap 322, R 5, 2014 Rev Ed", 11, "(Cap 322, R 5, 2014 Rev Ed)", 10, true),
            ("(Cap LXXVIII)", 10, "Cap LXXVIII", 11, true),
            ("No 14 of 2013", 11, "(No 14 of 2013)", 10, true),
            ("(Act No. 22 of 2020)", 10, "Act No. 22 of 2020", 11, true),
            ("Cap P8, LFN 2004", 11, "(Cap P8, LFN 2004)", 10, true),
            ("SI 230 of 1972", 11, "(SI 230 of 1972)", 10, true),
            ("(Act amended in 2020)", 10, "Act amended in 2020", 11, false),
            ("(No. 10-10038)", 10, "No. 10-10038", 11, false),
            ("(Cap 322, 2007 Rev Ed)", 10, "Cap 322", 11, false),
            ("Cap. 569", 11, "(Cap. 568)", 10, false),
            ("(Cap. 569)", 10, "Cap. 569", 39, false),
            ("(Cap. 569) (1997)", 10, "Cap. 569) (1997", 11, false),
            ("(1973)", 10, "1973", 11, false),
            ("(Cth)", 10, "Cth", 11, false),
        ] {
            let m = Mention {
                source_role: None, identifiers: vec![],
                internal: false, role: MentionRole::Ref, auth: Some(1),
                name: None, cite: Some(span(at, at + gold.len(), gold)), pin: None,
                short: None, hist: vec![], quoted: false,
            };
            let c = Citation { span: native(pos, pred), form: Form::Supra, ..Default::default() };
            assert_eq!(matches(&[m], &[c])[0].is_some(), hit, "{gold} / {pred}");
        }
    }

    #[test]
    fn sections_and_short_pages_are_scored_separately_from_the_body() {
        for (text, name, body, pin) in [
            (
                "29 U.S.C. \u{a7} 216(b)",
                None,
                Some("29 U.S.C."),
                "\u{a7} 216(b)",
            ),
            (
                "29 U.S.C. \u{a7} 216(b)",
                None,
                Some("29 U.S.C. \u{a7} 216(b)"),
                "\u{a7} 216(b)",
            ),
            (
                "Kan. Stat. Ann. \u{a7} 21-3516(a)(2)",
                None,
                Some("Kan. Stat. Ann."),
                "\u{a7} 21-3516(a)(2)",
            ),
            (
                "Ark. Code Ann. \u{a7} 23-3-119(a)(2) and (d) (1987)",
                None,
                Some("Ark. Code Ann. \u{a7} 23-3-119(a)(2) and (d) (1987)"),
                "\u{a7} 23-3-119(a)(2) and (d)",
            ),
            ("\u{a7} 260", None, None, "\u{a7} 260"),
            (
                "Bratt, 912 F.2d at 1072",
                Some("Bratt"),
                Some("912 F.2d"),
                "at 1072",
            ),
        ] {
            let response = extract_engine_cites(
                text,
                vec![],
                vec![],
                vec![],
                legal_citations::Tier::Safe,
                legal_citations::Tier::Safe,
            )
            .unwrap();
            let field = |value: &str| {
                let start = text[..text.find(value).unwrap()].chars().count();
                span(start, start + value.chars().count(), value)
            };
            let gold = [Mention {
                source_role: None, identifiers: vec![],
                internal: false,
                role: MentionRole::Ref,
                auth: None,
                name: name.map(field),
                cite: body.map(field),
                pin: Some(field(pin)),
                short: None,
                hist: vec![],
                quoted: false,
            }];
            assert_eq!(matches(&gold, &response.citations), [Some(0)], "{text}");
            let mut gold = gold;
            let pin = gold[0].pin.as_mut().unwrap();
            pin.start += 1;
            pin.text.remove(0);
            let mut totals = Default::default();
            assert_eq!(
                match_predictions(&gold, &response.citations, &mut totals),
                [None]
            );
            assert_eq!(totals[1].exact_tp, usize::from(body.is_some()));
            assert_eq!(totals[2].exact_tp, 0);
        }
    }

    #[test]
    fn one_written_note_can_require_two_independent_authority_links() {
        let source = |id, start, title:&str| Mention {
            source_role: None, identifiers: vec![],
            role: MentionRole::Src, auth: Some(id), internal:false,
            name:Some(span(start,start+title.len(),title)),
            cite:None, pin:None, short:None, hist:vec![], quoted:false
        };
        let reference = |id| Mention {
            role:MentionRole::Ref, name:None, cite:Some(span(24,30,"nn 3-4")),
            ..source(id,0,"")
        };
        let ms = [source(1,0,"First"),source(2,8,"Second"),reference(1),reference(2)];
        let mut totals = Default::default();
        let pairs = match_predictions(&ms, &[Citation{
            form:Form::Supra,span:native(24,"nn 3-4"),..Default::default()
        }],&mut totals);
        assert_eq!(pairs,[None,None,Some(0),None]);
        assert_eq!((totals[1].gold,totals[1].exact_tp),(1,1));
        let outcomes = |links:&[(usize,usize)]| {
            resolution::grade(&ms,links.iter().map(|p| (p,24,30)),|p|Some(*p),|_|true)
                .into_iter().map(|r|r.outcome).collect::<Vec<_>>()
        };
        assert_eq!(outcomes(&[]),[Outcome::Missed,Outcome::Missed]);
        assert_eq!(outcomes(&[(8,14)]),[Outcome::Unanswered,Outcome::Right]);
        assert_eq!(outcomes(&[(8,14),(0,5)]),[Outcome::Right,Outcome::Right]);
        assert_eq!(outcomes(&[(8,14),(8,14)]),[Outcome::Wrong,Outcome::Right]);
        assert_eq!(outcomes(&[(0,14),(0,5)]),[Outcome::Right,Outcome::Unverified]);
    }

    #[test]
    fn nested_instruments_are_resolved_by_the_field_actually_linked() {
        let law = |id, start, title: &str| Mention {
            source_role: None, identifiers: vec![],
            role: MentionRole::Src, auth: Some(id), internal:false,
            name:Some(span(start,start+title.len(),title)),
            cite:None, pin:None, short:None, hist:vec![], quoted:false
        };
        let outer = "Act amending Rule 8";
        let ms = [
            law(1, 0, outer),
            law(2, 13, "Rule 8"),
            Mention { role: MentionRole::Ref, ..law(1, 30, "Act") },
        ];
        let outcome = |target| {
            resolution::grade(&ms, std::iter::once((&(), 30, 33)), |_| Some(target), |_| true)[0].outcome
        };
        assert_eq!(outcome((0, outer.len())), Outcome::Right);
        assert_eq!(outcome((13, 19)), Outcome::Wrong);
        assert_eq!(outcome((13, 17)), Outcome::Unverified);
    }

    #[test]
    fn exact_fields_use_the_source_and_do_not_omit_a_court_date() {
        let text = "Bratt, 912 F.2d at 1072 (1990)";
        let mut response = extract_engine_cites(
            text, vec![],vec![],vec![],legal_citations::Tier::Safe,legal_citations::Tier::Safe
        ).unwrap();
        let c=&mut response.citations[0];
        let reporter = span(7,15,"912 F.2d");
        let date = native(24,"(1990)");
        c.parentheticals = vec![legal_citations::model::Parenthetical{
            span: date, content:"1990".into(), kind:legal_citations::model::ParentheticalKind::Date,
        }];
        assert!(!body_matches(&reporter,c));
        assert!(body_matches(&span(7,30,&text[7..]),c));
    }

    #[test]
    fn a_note_opening_with_at_only_prints_a_pinpoint() {
        let hint = "At [76]";
        let gold = Mention {
            source_role: None, identifiers: vec![],
            role: MentionRole::Ref, auth: Some(3), internal:false, quoted:false,
            name:None, cite:None, pin:Some(span(0,7,hint)), short:None, hist:vec![]
        };
        let mut parsed = Citation {form:Form::Ibid, span:native(0,hint), ..Default::default()};
        parsed.pinpoints.push(legal_citations::model::Pinpoint {
            kind:PinpointKind::Paragraph, span:native(3,"[76]"), first:"76".into(), last:None,
        });
        assert_eq!(matches(&[gold.clone()], &[parsed.clone()]), [Some(0)]);
        parsed.span = native(0,"Id.");
        assert_eq!(matches(&[gold], &[parsed]), [None]);
    }

    #[test]
    fn leading_section_does_not_hide_the_statute_name() {
        let text = "s 682(1)(d) of the Fair Work Act 2009 (Cth)";
        let preds = extract_engine_cites(
            text,
            vec![],
            vec![],
            vec![],
            legal_citations::Tier::Safe,
            legal_citations::Tier::Safe,
        )
        .unwrap();
        let gold = [Mention {
            source_role: None, identifiers: vec![],
            internal: false,
            role: MentionRole::Src,
            auth: Some(1),
            name: Some(span(19, 43, "Fair Work Act 2009 (Cth)")),
            cite: None,
            pin: Some(span(0, 11, "s 682(1)(d)")),
            short: None,
            hist: vec![],
            quoted: false,
        }];
        let mut fields = std::array::from_fn(|_| SpanFieldStats::default());
        assert_eq!(
            match_predictions(&gold, &preds.citations, &mut fields),
            [Some(0)]
        );
        assert_eq!(fields[0].exact_tp, 1);
        assert_eq!(fields[1].pred_with_field, 0);
        assert_eq!(fields[2].exact_tp, 1);
        let mut wrong = preds.citations;
        assert_eq!(wrong[0].pinpoints[0].kind, PinpointKind::Section);
        assert_eq!(wrong[0].pinpoints[0].span.text, "682(1)(d)");
        wrong[0].fields.pin_cite = Some(native(2, "682(1)(d)"));
        let mut partial = Default::default();
        assert_eq!(match_predictions(&gold, &wrong, &mut partial), [None]);
        assert_eq!(partial[0].exact_tp, 1);
        assert_eq!(partial[2].exact_tp, 0);
    }

    #[test]
    fn a_parallel_reporter_does_not_repeat_the_written_name() {
        let response = extract_engine_cites(
            "United States v. Corrick, 298 U.S. 435, 56 S.Ct. 829, 80 L.Ed. 1263 (1936).",
            vec![], vec![], vec![], legal_citations::Tier::Safe, legal_citations::Tier::Safe,
        ).unwrap();
        let citations = &response.citations;
        assert_eq!(citations.len(), 3);
        assert_eq!(name(&citations[0]).unwrap().text, "United States v. Corrick");
        assert!(name(&citations[1]).is_none());
        assert!(name(&citations[2]).is_none());
    }

    #[test]
    fn mixed_page_and_paragraph_require_both_values_and_the_right_kinds() {
        let text = "Example v Smith, (2006) 143 LGERA 277 at 292 [55].";
        let mut response = extract_engine_cites(
            text, vec![], vec![], vec![], legal_citations::Tier::Safe, legal_citations::Tier::Safe,
        ).unwrap();
        let c = &mut response.citations[0];
        let g = span(text.find("at ").unwrap(), text.len()-1, "at 292 [55]");
        assert!(pin_matches(&g,c));
        assert_eq!(c.pinpoints[0].kind, PinpointKind::Page);
        assert_eq!(c.pinpoints[1].kind, PinpointKind::Paragraph);
        c.fields.pin_cite = Some(native(g.start, "at 292"));
        assert!(!pin_matches(&g,c));
    }

    #[test]
    fn parser_extracts_list_members_and_grader_checks_the_printed_phrase() {
        let text = "R v Jordan, 2016 SCC 27 at paras 20, 23 and 25 [Jordan].";
        let mut response = extract_engine_cites(
            text,
            vec![],
            vec![],
            vec![],
            legal_citations::Tier::Safe,
            legal_citations::Tier::Safe,
        )
        .unwrap();
        let c = &mut response.citations[0];
        let g = span(24, 46, "at paras 20, 23 and 25");
        assert!(pin_matches(&g, c));
        assert_eq!(c.pinpoints.len(), 3);
        c.fields.pin_cite = Some(native(24, "at paras 20 and 25"));
        assert!(!pin_matches(&g, c));
    }

    #[test]
    fn unquoted_reference_can_resolve_to_a_quoted_source() {
        let doc: DocGold = serde_json::from_value(serde_json::json!({
            "doc": "quoted", "sha256": "", "authorities": {"1": "case"},
            "mentions": [
                {"role":"src","auth":1,"internal":false,"quoted":true,"cite":span(0,11,"2016 SCC 27")},
                {"role":"ref","auth":1,"internal":false,"quoted":true,"cite":span(14,18,"Ibid")},
                {"role":"ref","auth":1,"internal":false,"name":span(32,38,"Jordan"),"pin":span(39,44,"at 46")}
            ]
        })).unwrap();
        let mut response = extract_engine_cites(
            "", vec![], vec![], vec![], legal_citations::Tier::Safe, legal_citations::Tier::Safe,
        ).unwrap();
        response.citations = vec![
            Citation { span: native(0, "2016 SCC 27"), ..Default::default() },
            // The link is right even though the pinpoint is missing.
            Citation {
                index: 1, form: Form::Reference, span: native(32, "Jordan"),
                antecedent: Some(0), ..Default::default()
            },
        ];
        let predictions = HashMap::from([(doc.doc.clone(), response)]);
        let report = score_doc_set(String::new(), &[doc], &predictions, &HashMap::new());
        let recall = report.recall_by_quotation;
        assert_eq!((report.detection.tp, report.detection.gold), (1, 3));
        assert_eq!((recall.quoted.all.recalled, recall.quoted.all.gold), (1, 2));
        assert_eq!(recall.quoted.references.gold, 1);
        assert_eq!((recall.unquoted.references.recalled, recall.unquoted.references.gold), (0, 1));
        assert_eq!(report.resolution_by_quotation.quoted.missed, 1);
        assert_eq!(report.resolution_by_quotation.unquoted.right, 1);
        assert_eq!(report.resolution_overall.total, 2);
    }

    #[test]
    fn scores_detection_fields_history_and_resolves_by_authority_id() {
        let mut authorities = BTreeMap::new();
        authorities.insert(1, AuthorityType::Case);
        authorities.insert(2, AuthorityType::Case);

        let doc = DocGold {
            doc: "doc1".to_owned(),
            sha256: "abc".to_owned(),
            model: Some("opus".to_owned()),
            authorities,
            mentions: vec![
                Mention {
                    source_role: None, identifiers: vec![],
                    internal: false,
                    role: MentionRole::Toa,
                    auth: Some(1),
                    name: Some(span(0, 10, "R v Jordan")),
                    cite: Some(span(12, 23, "2016 SCC 27")),
                    pin: None,
                    short: None,
                    hist: vec![],
                    quoted: false,
                },
                // Real body Src
                Mention {
                    source_role: None, identifiers: vec![],
                    internal: false,
                    role: MentionRole::Src,
                    auth: Some(1),
                    name: Some(span(40, 50, "R v Jordan")),
                    cite: Some(span(52, 63, "2016 SCC 27")),
                    pin: Some(span(64, 74, "at para 46")),
                    short: Some(span(75, 83, "[Jordan]")),
                    hist: vec![],
                    quoted: false,
                },
                // History Src pointing to auth=1 with quoted flag
                Mention {
                    source_role: None, identifiers: vec![],
                    internal: false,
                    role: MentionRole::Src,
                    auth: Some(2),
                    name: None,
                    cite: Some(span(91, 101, "2019 SCC 1")),
                    pin: None,
                    short: None,
                    hist: vec![HistoryLink {
                        of: Some(1),
                        cue: span(85, 90, "aff'd"),
                    }],
                    quoted: true,
                },
                // Body Ref resolving to auth=1 (ibid subtype)
                Mention {
                    source_role: None, identifiers: vec![],
                    internal: false,
                    role: MentionRole::Ref,
                    auth: Some(1),
                    name: None,
                    cite: Some(span(110, 113, "Id.")),
                    pin: None,
                    short: None,
                    hist: vec![],
                    quoted: false,
                },
            ],
        };

        let mut preds =
            extract_engine_cites("", vec![], vec![], vec![], legal_citations::Tier::Safe, legal_citations::Tier::Safe)
                .unwrap();
        preds.citations = vec![
            Citation {
                span: native(12, "2016 SCC 27"),
                style: Some(native(0, "R v Jordan")),
                ..Default::default()
            },
            Citation {
                index: 1,
                span: native(52, "2016 SCC 27"),
                style: Some(native(40, "R v Jordan")),
                ..Default::default()
            },
            Citation {
                index: 2,
                span: native(91, "2019 SCC 1"),
                history: vec![legal_citations::model::History {
                    relation: "affirmed".into(),
                    span: native(85, "aff'd"),
                    target: Some(1),
                }],
                ..Default::default()
            },
            Citation {
                index: 3,
                form: Form::Ibid,
                span: native(110, "Id."),
                antecedent: Some(0),
                ..Default::default()
            },
        ];
        preds.citations[1].fields.pin_cite = Some(native(64, "at para 46"));
        preds.citations[1].fields.explicit_short_span = Some(native(75, "[Jordan]"));

        let mut different = doc.mentions.clone();
        different[0].auth = Some(2);
        assert_eq!(
            resolution::rows(&different, &preds)[0].outcome,
            Outcome::Wrong
        );
        assert!(resolution::rows(&doc.mentions[3..], &preds).is_empty());
        let only_table = [doc.mentions[0].clone(), doc.mentions[3].clone()];
        assert_eq!(
            resolution::rows(&only_table, &preds)[0].outcome,
            Outcome::Right
        );

        // Both the reference and the target have imperfect boundaries. A
        // reporter core identifies the same authority despite the missing name.
        let mut clipped = preds.clone();
        clipped.citations[1].style = None;
        clipped.citations[3].span = native(110, "Id. ");
        clipped.citations[3].antecedent = Some(1);
        assert_eq!(
            matches(&doc.mentions, &clipped.citations),
            [Some(0), None, Some(2), None]
        );
        assert_eq!(
            resolution::rows(&doc.mentions, &clipped)[0].outcome,
            Outcome::Right
        );
        clipped.citations[3].antecedent = Some(2);
        assert_eq!(
            resolution::rows(&doc.mentions, &clipped)[0].outcome,
            Outcome::Wrong
        );
        clipped.citations[2].span.start = 52;
        assert_eq!(
            resolution::rows(&doc.mentions, &clipped)[0].outcome,
            Outcome::Unverified
        );

        let mut preds_by_doc = HashMap::new();
        preds_by_doc.insert("doc1".to_owned(), preds);
        let report = score_doc_set(
            "test.jsonl".to_owned(),
            &[doc],
            &preds_by_doc,
            &HashMap::new(),
        );
        assert_eq!(report.detection.tp, 4);
        assert_eq!(report.detection.recall_pct, 100.0);
        assert_eq!(report.by_authority_type.get("case").unwrap().recalled, 4);
        assert_eq!(report.recall_by_quotation.quoted.all.gold, 1);
        assert_eq!(report.recall_by_quotation.quoted.all.recalled, 1);
        assert_eq!(report.recall_by_quotation.unquoted.all.recalled, 3);
        assert_eq!(report.style.exact_tp, 2);
        assert_eq!(report.pinpoint.exact_tp, 1);
        assert_eq!(report.short_form.exact_tp, 1);
        assert_eq!(report.history.cue_recalled, 1);
        assert_eq!(report.history.target_right, 1);
        assert_eq!(report.resolution_overall.total, 1);
        assert_eq!(report.resolution_overall.wrong, 0);
        assert_eq!(report.resolution_overall.right, 1);
        assert_eq!(report.resolution_by_reference_fields.get("body").unwrap().right, 1);
        assert_eq!(
            report
                .resolution_by_authority_type
                .get("case")
                .unwrap()
                .right,
            1
        );
    }
}
