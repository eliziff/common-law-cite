use super::corpus::{load_doc, overlap_len, read_jsonl};
use super::types::{DocGold, ManifestRow, Mention, MentionRole, TextSpan};
use super::ScoreArgs;
use legal_citations::api::{extract, ExtractRequest, ExtractResponse};
use legal_citations::model::{Citation, Form, NoteRange};
use legal_citations::UnitRange;
use legal_citations::{OffsetUnit, Options};
use regex::Regex;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

#[derive(Clone)]
struct PredCite {
    index: usize,
    form: Form,
    start: usize,
    end: usize,
    full_start: usize,
    full_end: usize,
    text: String,
    style: Option<(usize, usize)>,
    pin: Option<(usize, usize)>,
    pinpoints: Vec<(usize, usize)>,
    short: Option<(usize, usize)>,
    history: Vec<(usize, usize, Option<usize>)>,
    parallel_group: Option<usize>,
    key: Option<String>,
    cluster_id: Option<usize>,
    antecedent_idx: Option<usize>,
    target: Option<(usize, usize, String)>,
    target_part: Option<(usize, usize, String)>,
    reason: String,
    res_reason: Option<String>,
}

fn extract_engine_cites(
    text: &str,
    notes: Vec<NoteRange>,
    units: Vec<UnitRange>,
    jurisdiction_priority: Vec<String>,
    split_tier: legal_citations::SplitTier,
) -> Result<Vec<PredCite>, String> {
    let req = ExtractRequest {
        text: text.to_owned(),
        options: Options {
            resolve: true,
            notes: if notes.is_empty() { None } else { Some(notes) },
            units: if units.is_empty() { None } else { Some(units) },
            jurisdiction_priority,
            split_tier,
            ..Options::default()
        },
        offset_unit: OffsetUnit::Char,
    };
    let resp: ExtractResponse = extract(&req).map_err(|e| format!("extract error: {e}"))?;
    let by_idx: HashMap<usize, &Citation> = resp.citations.iter().map(|c| (c.index, c)).collect();
    let res_map: HashMap<usize, usize> = resp
        .resolutions
        .iter()
        .enumerate()
        .map(|(pos, r)| (r.index, pos))
        .collect();
    let mut cluster_of: HashMap<usize, usize> = HashMap::new();
    for (cid, members) in resp.authorities.iter().enumerate() {
        for &m_idx in members {
            cluster_of.insert(m_idx, cid);
        }
    }

    let mut out = Vec::with_capacity(resp.citations.len());
    for c in &resp.citations {
        let (full_start, full_end) = if c.full_span.end > c.full_span.start {
            (c.full_span.start, c.full_span.end)
        } else {
            (c.span.start, c.span.end)
        };
        let mut target = None;
        let mut target_part = None;
        let mut antecedent_idx = c.antecedent;
        let mut res_reason = None;
        if c.form != Form::Full {
            if let Some(&r_pos) = res_map.get(&c.index) {
                let res = &resp.resolutions[r_pos];
                res_reason = Some(res.reason.to_owned());
                if let Some(ant_idx) = res.antecedent {
                    antecedent_idx = Some(ant_idx);
                    if let Some(ant) = by_idx.get(&ant_idx) {
                        let span = if ant.full_span.end > ant.full_span.start {
                            &ant.full_span
                        } else {
                            &ant.span
                        };
                        target = Some((span.start, span.end, span.text.clone()));
                    }
                } else if let Some(sp_idx) = res.source_part {
                    if let Some(part) = resp.source_parts.get(sp_idx) {
                        target = Some((part.start, part.end, part.text.clone()));
                    }
                }
                if let Some(tp_idx) = res.target_part {
                    if let Some(part) = resp.source_parts.get(tp_idx) {
                        target_part = Some((part.start, part.end, part.text.clone()));
                    }
                }
            }
        }
        out.push(PredCite {
            index: c.index,
            form: c.form,
            start: c.span.start,
            end: c.span.end,
            full_start,
            full_end,
            text: c.span.text.clone(),
            style: c.style.as_ref().map(|s| (s.start, s.end)),
            pin: c.fields.pin_cite.as_ref().map(|s| (s.start, s.end)),
            pinpoints: c
                .pinpoints
                .iter()
                .map(|p| (p.span.start, p.span.end))
                .collect(),
            short: c
                .fields
                .explicit_short_span
                .as_ref()
                .map(|s| (s.start, s.end)),
            history: c
                .history
                .iter()
                .map(|h| (h.span.start, h.span.end, h.target))
                .collect(),
            parallel_group: c.parallel_group,
            key: c.key.clone(),
            cluster_id: cluster_of.get(&c.index).copied(),
            antecedent_idx,
            target,
            target_part,
            reason: c.reasons.first().cloned().unwrap_or_default(),
            res_reason,
        });
    }
    Ok(out)
}

#[derive(Serialize)]
struct DetectionStats {
    docs: usize,
    gold: usize,
    pred: usize,
    tp: usize,
    exact_span_tp: usize,
    precision_pct: f64,
    recall_pct: f64,
    f1_pct: f64,
    exact_span_pct: f64,
    unknown_omitted: usize,
}

#[derive(Serialize)]
struct RoleRecallStats {
    gold: usize,
    recalled: usize,
    exact_span: usize,
    recall_pct: f64,
}

#[derive(Serialize)]
struct SpanFieldStats {
    gold: usize,
    matched_mentions: usize,
    pred_with_field: usize,
    overlap_tp: usize,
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
struct ResolutionStats {
    total: usize,
    detected: usize,
    scored: usize,
    right: usize,
    wrong: usize,
    none: usize,
    right_pct: f64,
    wrong_share_pct: f64,
}

#[derive(Serialize)]
struct ScoreReport {
    gold_file: String,
    docs: usize,
    sha256_mismatches: usize,
    total_mentions: usize,
    detection: DetectionStats,
    by_shape: BTreeMap<String, RoleRecallStats>,
    by_authority_type: BTreeMap<String, RoleRecallStats>,
    quoted_detection: RoleRecallStats,
    style: SpanFieldStats,
    cite: SpanFieldStats,
    pinpoint: SpanFieldStats,
    short_form: SpanFieldStats,
    history: HistoryStats,
    clustering: ClusteringStats,
    resolution_overall: ResolutionStats,
    resolution_by_ref_type: BTreeMap<String, ResolutionStats>,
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

fn pred_overlap(p: &PredCite, start: usize, end: usize) -> usize {
    overlap_len(p.start, p.end, start, end).max(overlap_len(p.full_start, p.full_end, start, end))
}

fn best_matching_pred(preds: &[PredCite], start: usize, end: usize) -> Option<&PredCite> {
    let mut best = None;
    let mut best_ov = 0usize;
    for p in preds {
        let ov = pred_overlap(p, start, end);
        if ov > best_ov {
            best_ov = ov;
            best = Some(p);
        }
    }
    best
}

fn role_matches(role: MentionRole, form: Form) -> bool {
    match role {
        MentionRole::Src => form == Form::Full,
        MentionRole::Ref => !matches!(form, Form::Full | Form::Unknown),
        MentionRole::Toa => false,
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

fn ref_subtype(m: &Mention) -> &'static str {
    static IBID_RE: OnceLock<Regex> = OnceLock::new();
    static SUPRA_RE: OnceLock<Regex> = OnceLock::new();

    if m.cite.is_none() && m.name.is_none() {
        return "dangling_pin";
    }
    let Some(cite) = &m.cite else {
        return "name_ref";
    };
    let ibid_re =
        IBID_RE.get_or_init(|| Regex::new(r"(?i)^(?:id\.?|ibid\.?|at\s+\[?\d)").unwrap());
    if ibid_re.is_match(cite.text.trim()) {
        return "ibid";
    }
    let supra_re = SUPRA_RE.get_or_init(|| {
        Regex::new(r"(?i)\b(?:supra|above|op\.?\s*cit|loc\.?\s*cit|pr[eé]cit[eé])\b|\(n\s*\d+\)")
            .unwrap()
    });
    if supra_re.is_match(&cite.text) {
        return "supra";
    }
    "short_cite"
}

fn authority_type_label(doc_gold: &DocGold, m: &Mention) -> &'static str {
    m.auth
        .and_then(|a| doc_gold.authorities.get(&a))
        .map_or("untyped", |ty| ty.as_str())
}

fn finish_res_stats(det: usize, right: usize, wrong: usize, none: usize, total: usize) -> ResolutionStats {
    let scored = right + wrong + none;
    let attempted = right + wrong;
    ResolutionStats {
        total,
        detected: det,
        scored,
        right,
        wrong,
        none,
        right_pct: pct(right, scored),
        wrong_share_pct: pct(wrong, attempted),
    }
}

fn score_doc_set(
    gold_file: String,
    sha256_mismatches: usize,
    docs: &[DocGold],
    preds_by_doc: &HashMap<String, Vec<PredCite>>,
    meta_by_doc: &HashMap<String, ManifestRow>,
) -> ScoreReport {
    let mut unknown_omitted = 0usize;
    let mut gold_n = 0usize;
    let mut pred_n = 0usize;
    let mut tp = 0usize;
    let mut exact_tp = 0usize;

    let mut shape_gold: BTreeMap<String, usize> = BTreeMap::new();
    let mut shape_rec: BTreeMap<String, usize> = BTreeMap::new();
    let mut shape_exact: BTreeMap<String, usize> = BTreeMap::new();

    let mut type_gold: BTreeMap<String, usize> = BTreeMap::new();
    let mut type_rec: BTreeMap<String, usize> = BTreeMap::new();
    let mut type_exact: BTreeMap<String, usize> = BTreeMap::new();

    let (mut quoted_gold, mut quoted_rec, mut quoted_exact) = (0usize, 0usize, 0usize);

    let (mut style_gold, mut style_matched, mut style_pred, mut style_ov_tp, mut style_ex_tp) =
        (0usize, 0usize, 0usize, 0usize, 0usize);
    let (mut cite_gold, mut cite_matched, mut cite_pred, mut cite_ov_tp, mut cite_ex_tp) =
        (0usize, 0usize, 0usize, 0usize, 0usize);
    let (mut pin_gold, mut pin_matched, mut pin_pred, mut pin_ov_tp, mut pin_ex_tp) =
        (0usize, 0usize, 0usize, 0usize, 0usize);
    let (mut short_gold, mut short_matched, mut short_pred, mut short_ov_tp, mut short_ex_tp) =
        (0usize, 0usize, 0usize, 0usize, 0usize);

    let mut hist_cue_gold = 0usize;
    let mut hist_cue_rec = 0usize;
    let mut hist_target_gold = 0usize;
    let mut hist_target_right = 0usize;

    let mut cluster_total = 0usize;
    let mut cluster_both = 0usize;
    let mut cluster_linked = 0usize;

    let mut res_all = (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut res_by_ref_type: BTreeMap<String, (usize, usize, usize, usize, usize)> =
        BTreeMap::new();
    let mut res_by_auth_type: BTreeMap<String, (usize, usize, usize, usize, usize)> =
        BTreeMap::new();
    let mut res_by_jur: BTreeMap<String, (usize, usize, usize, usize, usize)> = BTreeMap::new();
    let mut res_by_bucket: BTreeMap<String, (usize, usize, usize, usize, usize)> = BTreeMap::new();
    let mut res_by_era: BTreeMap<String, (usize, usize, usize, usize, usize)> = BTreeMap::new();

    let mut total_mentions = 0usize;

    for doc_gold in docs {
        let all_preds = preds_by_doc
            .get(&doc_gold.doc)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        unknown_omitted += all_preds.iter().filter(|p| p.form == Form::Unknown).count();
        let det_preds: Vec<&PredCite> = all_preds
            .iter()
            .filter(|p| p.form != Form::Unknown)
            .collect();
        let pred_by_idx: HashMap<usize, &PredCite> =
            all_preds.iter().map(|p| (p.index, p)).collect();

        let ms = &doc_gold.mentions;
        total_mentions += ms.len();
        gold_n += ms.len();
        pred_n += det_preds.len();

        for p in &det_preds {
            if p.style.is_some() {
                style_pred += 1;
            }
            cite_pred += 1;
            if p.pin.is_some() || !p.pinpoints.is_empty() {
                pin_pred += 1;
            }
            if p.short.is_some() {
                short_pred += 1;
            }
        }

        let mut pairs: Vec<(usize, bool, bool, usize, usize)> = Vec::new();
        for (gi, m) in ms.iter().enumerate() {
            let (ms_lo, ms_hi) = m.primary_envelope();
            for (pi, p) in det_preds.iter().enumerate() {
                let ov = pred_overlap(p, ms_lo, ms_hi);
                if ov > 0 {
                    let exact = (p.start == ms_lo && p.end == ms_hi)
                        || (p.full_start == ms_lo && p.full_end == ms_hi);
                    let same_role = role_matches(m.role, p.form);
                    pairs.push((ov, exact, same_role, gi, pi));
                }
            }
        }
        pairs.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| b.1.cmp(&a.1))
        });

        let mut match_for_m: Vec<Option<usize>> = vec![None; ms.len()];
        let mut used_p = vec![false; det_preds.len()];
        for (_ov, exact, _sr, gi, pi) in pairs {
            if match_for_m[gi].is_some() || used_p[pi] {
                continue;
            }
            match_for_m[gi] = Some(pi);
            used_p[pi] = true;
            tp += 1;
            if exact {
                exact_tp += 1;
            }
        }

        // Collect non-TOA canonical anchors per auth ID: every `src`, plus any `ref` that carries
        // an explicit citation span (e.g., when a doc first mentions a bare statute name as `src`
        // and later gives its full statutory citation as `ref` under the same `auth`).
        let mut src_spans_by_auth: HashMap<usize, Vec<(usize, usize)>> = HashMap::new();
        let mut first_src_idx_by_auth: HashMap<usize, usize> = HashMap::new();
        for (gi, m) in ms.iter().enumerate() {
            if m.role == MentionRole::Src
                || (m.role == MentionRole::Ref && (m.cite.is_some() || m.name.is_some()))
            {
                if let Some(a) = m.auth {
                    src_spans_by_auth
                        .entry(a)
                        .or_default()
                        .push(m.primary_envelope());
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

        for (gi, m) in ms.iter().enumerate() {
            let (ms_lo, ms_hi) = m.primary_envelope();
            let role_key = match m.role {
                MentionRole::Src => "role:src",
                MentionRole::Ref => "role:ref",
                MentionRole::Toa => "role:toa",
            };
            let shape_key = mention_shape_label(m);
            let auth_type_key = authority_type_label(doc_gold, m);
            *shape_gold.entry(role_key.to_owned()).or_default() += 1;
            *shape_gold.entry(format!("shape:{shape_key}")).or_default() += 1;
            *type_gold.entry(auth_type_key.to_owned()).or_default() += 1;
            if m.quoted {
                quoted_gold += 1;
            }

            if let Some(pi) = match_for_m[gi] {
                let p = det_preds[pi];
                let exact = (p.start == ms_lo && p.end == ms_hi)
                    || (p.full_start == ms_lo && p.full_end == ms_hi);
                *shape_rec.entry(role_key.to_owned()).or_default() += 1;
                *shape_rec.entry(format!("shape:{shape_key}")).or_default() += 1;
                *type_rec.entry(auth_type_key.to_owned()).or_default() += 1;
                if m.quoted {
                    quoted_rec += 1;
                }
                if exact {
                    *shape_exact.entry(role_key.to_owned()).or_default() += 1;
                    *shape_exact.entry(format!("shape:{shape_key}")).or_default() += 1;
                    *type_exact.entry(auth_type_key.to_owned()).or_default() += 1;
                    if m.quoted {
                        quoted_exact += 1;
                    }
                }

                if let Some(name) = &m.name {
                    style_gold += 1;
                    style_matched += 1;
                    if let Some((ps, pe)) = p.style {
                        if overlap_len(ps, pe, name.start, name.end) > 0 {
                            style_ov_tp += 1;
                        }
                        if ps == name.start && pe == name.end {
                            style_ex_tp += 1;
                        }
                    }
                }
                if let Some(cite) = &m.cite {
                    cite_gold += 1;
                    cite_matched += 1;
                    if pred_overlap(p, cite.start, cite.end) > 0 {
                        cite_ov_tp += 1;
                    }
                    if (p.start == cite.start && p.end == cite.end)
                        || (p.full_start == cite.start && p.full_end == cite.end)
                    {
                        cite_ex_tp += 1;
                    }
                }
                if let Some(pin) = &m.pin {
                    pin_gold += 1;
                    pin_matched += 1;
                    let mut spans: Vec<(usize, usize)> = p.pinpoints.clone();
                    if let Some(sp) = p.pin {
                        spans.push(sp);
                    }
                    if spans
                        .iter()
                        .any(|&(ps, pe)| overlap_len(ps, pe, pin.start, pin.end) > 0)
                    {
                        pin_ov_tp += 1;
                    }
                    if spans
                        .iter()
                        .any(|&(ps, pe)| ps == pin.start && pe == pin.end)
                    {
                        pin_ex_tp += 1;
                    }
                }
                if let Some(short) = &m.short {
                    short_gold += 1;
                    short_matched += 1;
                    if let Some((ps, pe)) = p.short {
                        if overlap_len(ps, pe, short.start, short.end) > 0 {
                            short_ov_tp += 1;
                        }
                        if ps == short.start && pe == short.end {
                            short_ex_tp += 1;
                        }
                    }
                }
            } else {
                if m.name.is_some() {
                    style_gold += 1;
                }
                if m.cite.is_some() {
                    cite_gold += 1;
                }
                if m.pin.is_some() {
                    pin_gold += 1;
                }
                if m.short.is_some() {
                    short_gold += 1;
                }
            }

            // History grading: check against all preds near the mention or its principal
            for hist in &m.hist {
                hist_cue_gold += 1;
                let cue_hit = all_preds.iter().any(|p| {
                    p.history
                        .iter()
                        .any(|&(hs, he, _)| overlap_len(hs, he, hist.cue.start, hist.cue.end) > 0)
                });
                if cue_hit {
                    hist_cue_rec += 1;
                }
                if let Some(principal_auth) = hist.of {
                    hist_target_gold += 1;
                    let target_ok = all_preds.iter().any(|p| {
                        p.history.iter().any(|&(hs, he, target_idx)| {
                            if overlap_len(hs, he, hist.cue.start, hist.cue.end) == 0 {
                                return false;
                            }
                            let Some(t_idx) = target_idx else {
                                return false;
                            };
                            let Some(tp) = pred_by_idx.get(&t_idx) else {
                                return false;
                            };
                            let overlaps_history = pred_overlap(tp, ms_lo, ms_hi) > 0;
                            let overlaps_principal =
                                src_spans_by_auth.get(&principal_auth).is_some_and(|srcs| {
                                    srcs.iter().any(|&(ss, se)| pred_overlap(tp, ss, se) > 0)
                                });
                            overlaps_history || overlaps_principal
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
                                let p = det_preds[pi];
                                let fp = det_preds[first_pi];
                                let same_group =
                                    p.parallel_group.is_some() && p.parallel_group == fp.parallel_group;
                                let ant_link = p.antecedent_idx == Some(fp.index)
                                    || fp.parallel_group.is_some()
                                        && p.antecedent_idx == fp.parallel_group;
                                let same_key = p.key.is_some() && p.key == fp.key;
                                let same_cluster =
                                    p.cluster_id.is_some() && p.cluster_id == fp.cluster_id;
                                if same_group || ant_link || same_key || same_cluster {
                                    cluster_linked += 1;
                                }
                            }
                        }
                    }
                }
            }

            // Resolution grading for Ref mentions whose auth has at least one non-TOA anchor.
            // Use the 1-to-1 detection match `match_for_m[gi]` so a citation whose `full_span`
            // includes an explanatory parenthetical is not falsely matched against a second
            // authority mentioned inside that parenthetical.
            if m.role == MentionRole::Ref {
                if let Some(a) = m.auth {
                    if let Some(srcs) = src_spans_by_auth.get(&a) {
                        let hit = match_for_m[gi].map(|pi| det_preds[pi]);
                        let (mut det_inc, mut r_inc, mut w_inc, mut n_inc) =
                            (0usize, 0usize, 0usize, 0usize);
                        if hit.is_some() {
                            det_inc = 1;
                        }
                        let target_matches = |ts: usize, te: usize| -> bool {
                            srcs.iter()
                                .any(|&(ss, se)| overlap_len(ts, te, ss, se) > 0)
                        };
                        match hit.and_then(|h| {
                            h.target
                                .as_ref()
                                .map(|t| (t, h.target_part.as_ref()))
                        }) {
                            None => n_inc = 1,
                            Some(((ts, te, _), tp))
                                if target_matches(*ts, *te)
                                    || tp.is_some_and(|(ps, pe, _)| target_matches(*ps, *pe)) =>
                            {
                                r_inc = 1
                            }
                            Some(_) => w_inc = 1,
                        }

                        res_all.0 += 1;
                        res_all.1 += det_inc;
                        res_all.2 += r_inc;
                        res_all.3 += w_inc;
                        res_all.4 += n_inc;

                        let rsub = ref_subtype(m);
                        for (map, key) in [
                            (&mut res_by_ref_type, rsub),
                            (&mut res_by_auth_type, auth_type_key),
                            (&mut res_by_jur, jur.as_str()),
                            (&mut res_by_bucket, bucket.as_str()),
                            (&mut res_by_era, era.as_str()),
                        ] {
                            let e = map.entry(key.to_owned()).or_default();
                            e.0 += 1;
                            e.1 += det_inc;
                            e.2 += r_inc;
                            e.3 += w_inc;
                            e.4 += n_inc;
                        }
                    }
                }
            }
        }
    }

    let p = pct(tp, pred_n);
    let r = pct(tp, gold_n);
    let f1 = if p + r > 0.0 {
        round2(2.0 * p * r / (p + r))
    } else {
        0.0
    };
    let detection = DetectionStats {
        docs: docs.len(),
        gold: gold_n,
        pred: pred_n,
        tp,
        exact_span_tp: exact_tp,
        precision_pct: p,
        recall_pct: r,
        f1_pct: f1,
        exact_span_pct: pct(exact_tp, tp),
        unknown_omitted,
    };

    let build_role_map =
        |gold_map: BTreeMap<String, usize>,
         rec_map: &BTreeMap<String, usize>,
         exact_map: &BTreeMap<String, usize>|
         -> BTreeMap<String, RoleRecallStats> {
            gold_map
                .into_iter()
                .map(|(k, g)| {
                    let rec = *rec_map.get(&k).unwrap_or(&0);
                    let ex = *exact_map.get(&k).unwrap_or(&0);
                    (
                        k,
                        RoleRecallStats {
                            gold: g,
                            recalled: rec,
                            exact_span: ex,
                            recall_pct: pct(rec, g),
                        },
                    )
                })
                .collect()
        };

    let by_shape = build_role_map(shape_gold, &shape_rec, &shape_exact);
    let by_authority_type = build_role_map(type_gold, &type_rec, &type_exact);
    let quoted_detection = RoleRecallStats {
        gold: quoted_gold,
        recalled: quoted_rec,
        exact_span: quoted_exact,
        recall_pct: pct(quoted_rec, quoted_gold),
    };

    let field_stats = |g, mm, pr, ov, ex| SpanFieldStats {
        gold: g,
        matched_mentions: mm,
        pred_with_field: pr,
        overlap_tp: ov,
        exact_tp: ex,
        recall_pct: pct(ov, g),
        precision_pct: pct(ov, pr),
    };

    let build_res_map = |m: BTreeMap<String, (usize, usize, usize, usize, usize)>| {
        m.into_iter()
            .map(|(k, v)| (k, finish_res_stats(v.1, v.2, v.3, v.4, v.0)))
            .collect()
    };

    ScoreReport {
        gold_file,
        docs: docs.len(),
        sha256_mismatches,
        total_mentions,
        detection,
        by_shape,
        by_authority_type,
        quoted_detection,
        style: field_stats(style_gold, style_matched, style_pred, style_ov_tp, style_ex_tp),
        cite: field_stats(cite_gold, cite_matched, cite_pred, cite_ov_tp, cite_ex_tp),
        pinpoint: field_stats(pin_gold, pin_matched, pin_pred, pin_ov_tp, pin_ex_tp),
        short_form: field_stats(short_gold, short_matched, short_pred, short_ov_tp, short_ex_tp),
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
        resolution_overall: finish_res_stats(res_all.1, res_all.2, res_all.3, res_all.4, res_all.0),
        resolution_by_ref_type: build_res_map(res_by_ref_type),
        resolution_by_authority_type: build_res_map(res_by_auth_type),
        resolution_by_jurisdiction: build_res_map(res_by_jur),
        resolution_by_bucket: build_res_map(res_by_bucket),
        resolution_by_era: build_res_map(res_by_era),
    }
}

fn span_snippet(s: &Option<TextSpan>) -> &str {
    s.as_ref().map_or("", |t| t.text.as_str())
}

fn dump_error_samples(docs: &[DocGold], preds_by_doc: &HashMap<String, Vec<PredCite>>) {
    let mut fp_counts: HashMap<(String, String), usize> = HashMap::new();
    let mut det_by_reason: HashMap<String, (usize, usize)> = HashMap::new();
    let mut res_by_reason: HashMap<String, (usize, usize)> = HashMap::new();
    let mut missed_refs: Vec<String> = Vec::new();
    let mut wrong_res: Vec<String> = Vec::new();

    for doc_gold in docs {
        let all_preds = preds_by_doc
            .get(&doc_gold.doc)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let det_preds: Vec<&PredCite> = all_preds
            .iter()
            .filter(|p| p.form != Form::Unknown)
            .collect();
        for p in &det_preds {
            let any_hit = doc_gold.mentions.iter().any(|m| {
                let (s, e) = m.primary_envelope();
                pred_overlap(p, s, e) > 0
            });
            let entry = det_by_reason.entry(p.reason.clone()).or_default();
            if any_hit {
                entry.0 += 1;
            } else {
                entry.1 += 1;
                let snippet: String = p.text.chars().take(48).collect();
                *fp_counts
                    .entry((format!("{:?}", p.form), snippet))
                    .or_default() += 1;
            }
        }
        let mut srcs_by_auth: HashMap<usize, Vec<(usize, usize)>> = HashMap::new();
        for m in &doc_gold.mentions {
            if m.role == MentionRole::Src
                || (m.role == MentionRole::Ref && (m.cite.is_some() || m.name.is_some()))
            {
                if let Some(a) = m.auth {
                    srcs_by_auth
                        .entry(a)
                        .or_default()
                        .push(m.primary_envelope());
                }
            }
        }
        for m in &doc_gold.mentions {
            let (s, e) = m.primary_envelope();
            let hit = best_matching_pred(all_preds, s, e);
            if hit.is_none() && missed_refs.len() < 15 {
                let label = if m.cite.is_some() {
                    span_snippet(&m.cite)
                } else if m.name.is_some() {
                    span_snippet(&m.name)
                } else {
                    span_snippet(&m.pin)
                };
                missed_refs.push(format!("{}: {:?}", doc_gold.doc, label));
            }
            if m.role == MentionRole::Ref {
                if let (Some(a), Some(h)) = (m.auth, hit) {
                    if let (Some(srcs), Some((ts, te, ttext))) =
                        (srcs_by_auth.get(&a), &h.target)
                    {
                        let ok = srcs
                            .iter()
                            .any(|&(ss, se)| overlap_len(*ts, *te, ss, se) > 0)
                            || h.target_part.as_ref().is_some_and(|(ps, pe, _)| {
                                srcs.iter()
                                    .any(|&(ss, se)| overlap_len(*ps, *pe, ss, se) > 0)
                            });
                        let rr = h.res_reason.as_deref().unwrap_or("none").to_owned();
                        let re = res_by_reason.entry(rr).or_default();
                        if ok {
                            re.0 += 1;
                        } else {
                            re.1 += 1;
                        }
                        if !ok && wrong_res.len() < 35 {
                            let pt_s: String = ttext.chars().take(45).collect();
                            let ht_s: String = h.text.chars().take(35).collect();
                            wrong_res.push(format!(
                                "[{}] {}: {:?} -> wrong target {:?}",
                                h.res_reason.as_deref().unwrap_or("?"),
                                doc_gold.doc,
                                ht_s,
                                pt_s
                            ));
                        }
                    }
                }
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
    let mut det_rows: Vec<_> = det_by_reason.into_iter().filter(|(_, (_, fp))| *fp > 0).collect();
    det_rows.sort_by_key(|a| std::cmp::Reverse(a.1.1));
    for (reason, (tp, fp)) in det_rows {
        let ratio = if fp > 0 { tp as f64 / fp as f64 } else { f64::INFINITY };
        eprintln!("  {reason:32} TP={tp:5} FP={fp:4}  ratio={ratio:6.1}:1  P={:.2}%", pct(tp, tp + fp));
    }
    eprintln!("=== RESOLUTION BY REASON (sorted by wrong) ===");
    let mut res_rows: Vec<_> = res_by_reason.into_iter().collect();
    res_rows.sort_by_key(|a| std::cmp::Reverse(a.1.1));
    for (reason, (right, wrong)) in res_rows {
        let ratio = if wrong > 0 { right as f64 / wrong as f64 } else { f64::INFINITY };
        eprintln!("  {reason:36} R={right:4} W={wrong:3}  ratio={ratio:6.1}:1  wrong={:.2}%", pct(wrong, right + wrong));
    }
    eprintln!("=== SAMPLE WRONG RESOLUTIONS (first 10) ===");
    for item in wrong_res {
        eprintln!("  {item}");
    }
}

pub(super) fn run(args: ScoreArgs) -> Result<bool, String> {
    let gold_path: &Path = &args.gold;
    let manifest_path: &Path = &args.manifest;
    let corpus_root = args.corpus_root.as_deref();

    let split_tier = match args.tier.to_ascii_lowercase().as_str() {
        "safest" => legal_citations::SplitTier::Safest,
        "safe" => legal_citations::SplitTier::Safe,
        "moderate" => legal_citations::SplitTier::Moderate,
        "aggressive" => legal_citations::SplitTier::Aggressive,
        other => {
            return Err(format!(
                "unknown --tier {other:?} (expected safest|safe|moderate|aggressive)"
            ))
        }
    };
    if let Some(pack_path) = args.extents_pack.as_deref() {
        let pack = fs::read_to_string(pack_path)
            .map_err(|e| format!("read extents pack {}: {e}", pack_path.display()))?;
        legal_citations::register_extents(&pack);
    }

    let docs: Vec<DocGold> = read_jsonl(gold_path)?;
    let manifest: Vec<ManifestRow> = read_jsonl(manifest_path)?;
    let meta_by_doc: HashMap<String, ManifestRow> =
        manifest.into_iter().map(|m| (m.id.clone(), m)).collect();

    legal_citations::warm();
    let workers = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(4)
        .min(docs.len().max(1));
    let next_idx = std::sync::atomic::AtomicUsize::new(0);
    let sha_mismatches = std::sync::atomic::AtomicUsize::new(0);
    type DocPredChunk = Vec<(String, Vec<PredCite>)>;

    let results: Result<Vec<DocPredChunk>, String> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                let next_idx = &next_idx;
                let docs = &docs;
                let meta_by_doc = &meta_by_doc;
                let sha_mismatches = &sha_mismatches;
                s.spawn(move || -> Result<DocPredChunk, String> {
                    let mut local = Vec::new();
                    loop {
                        let i = next_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(doc_gold) = docs.get(i) else {
                            break;
                        };
                        let m = meta_by_doc.get(&doc_gold.doc).ok_or_else(|| {
                            format!(
                                "doc {:?} missing from {}",
                                doc_gold.doc,
                                manifest_path.display()
                            )
                        })?;
                        let loaded = load_doc(
                            &m.corpus_path,
                            m.units_file.as_deref(),
                            corpus_root,
                            manifest_path,
                        )?;
                        if !doc_gold.sha256.is_empty() && loaded.sha256 != doc_gold.sha256 {
                            sha_mismatches.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            eprintln!(
                                "warning: sha256 mismatch for {}: gold={} text={}",
                                doc_gold.doc, doc_gold.sha256, loaded.sha256
                            );
                        }
                        let priority = if args.scoped
                            && !m.jurisdiction.is_empty()
                            && legal_citations::registry::registry()
                                .jurisdiction(&m.jurisdiction)
                                .is_some()
                        {
                            vec![m.jurisdiction.clone()]
                        } else {
                            Vec::new()
                        };
                        let cites = extract_engine_cites(
                            &loaded.text.text,
                            loaded.notes,
                            loaded.units,
                            priority,
                            split_tier,
                        )?;
                        local.push((doc_gold.doc.clone(), cites));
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

    let mut preds_by_doc: HashMap<String, Vec<PredCite>> = HashMap::with_capacity(docs.len());
    for chunk in results? {
        for (doc_id, cites) in chunk {
            preds_by_doc.insert(doc_id, cites);
        }
    }

    if args.dump_errors {
        dump_error_samples(&docs, &preds_by_doc);
    }

    let report = score_doc_set(
        gold_path.display().to_string(),
        sha_mismatches.load(std::sync::atomic::Ordering::Relaxed),
        &docs,
        &preds_by_doc,
        &meta_by_doc,
    );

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
    fn scores_detection_fields_history_and_excludes_toa_from_resolution() {
        let mut authorities = BTreeMap::new();
        authorities.insert(1, AuthorityType::Case);
        authorities.insert(2, AuthorityType::Case);

        let doc = DocGold {
            doc: "doc1".to_owned(),
            sha256: "abc".to_owned(),
            model: Some("opus".to_owned()),
            authorities,
            mentions: vec![
                // TOA entry must NOT act as body resolution anchor
                Mention {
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

        let preds = vec![
            PredCite {
                index: 0,
                form: Form::Full,
                start: 12,
                end: 23,
                full_start: 0,
                full_end: 23,
                text: "2016 SCC 27".to_owned(),
                style: Some((0, 10)),
                pin: None,
                pinpoints: vec![],
                short: None,
                history: vec![],
                parallel_group: None,
                key: None,
                antecedent_idx: None,
                target: None,
                target_part: None,
                reason: String::new(),
                res_reason: None,
            },
            PredCite {
                index: 1,
                form: Form::Full,
                start: 52,
                end: 63,
                full_start: 40,
                full_end: 83,
                text: "2016 SCC 27".to_owned(),
                style: Some((40, 50)),
                pin: Some((64, 74)),
                pinpoints: vec![(65, 74)],
                short: Some((75, 83)),
                history: vec![(85, 90, Some(2))],
                parallel_group: None,
                key: None,
                antecedent_idx: None,
                target: None,
                target_part: None,
                reason: String::new(),
                res_reason: None,
            },
            PredCite {
                index: 2,
                form: Form::Full,
                start: 91,
                end: 101,
                full_start: 91,
                full_end: 101,
                text: "2019 SCC 1".to_owned(),
                style: None,
                pin: None,
                pinpoints: vec![],
                short: None,
                history: vec![],
                parallel_group: None,
                key: None,
                antecedent_idx: None,
                target: None,
                target_part: None,
                reason: String::new(),
                res_reason: None,
            },
            // Wrongly resolves to TOA (0..23) -> must be WRONG because TOA is not a Src anchor
            PredCite {
                index: 3,
                form: Form::Ibid,
                start: 110,
                end: 113,
                full_start: 110,
                full_end: 113,
                text: "Id.".to_owned(),
                style: None,
                pin: None,
                pinpoints: vec![],
                short: None,
                history: vec![],
                parallel_group: None,
                key: None,
                antecedent_idx: Some(0),
                target: Some((0, 23, "R v Jordan, 2016 SCC 27".to_owned())),
                target_part: None,
                reason: String::new(),
                res_reason: None,
            },
        ];

        let mut preds_by_doc = HashMap::new();
        preds_by_doc.insert("doc1".to_owned(), preds);
        let report =
            score_doc_set("test.jsonl".to_owned(), 0, &[doc], &preds_by_doc, &HashMap::new());
        assert_eq!(report.detection.tp, 4);
        assert_eq!(report.detection.recall_pct, 100.0);
        assert_eq!(report.by_authority_type.get("case").unwrap().recalled, 4);
        assert_eq!(report.quoted_detection.gold, 1);
        assert_eq!(report.quoted_detection.recalled, 1);
        assert_eq!(report.style.exact_tp, 2);
        assert_eq!(report.pinpoint.exact_tp, 1);
        assert_eq!(report.short_form.exact_tp, 1);
        assert_eq!(report.history.cue_recalled, 1);
        assert_eq!(report.history.target_right, 1);
        assert_eq!(report.resolution_overall.scored, 1);
        assert_eq!(report.resolution_overall.wrong, 1);
        assert_eq!(report.resolution_overall.right, 0);
        assert_eq!(report.resolution_by_ref_type.get("ibid").unwrap().wrong, 1);
        assert_eq!(
            report.resolution_by_authority_type.get("case").unwrap().wrong,
            1
        );
    }
}
