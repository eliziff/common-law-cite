use super::packets::extract_engine_cites;
use super::{load_doc, overlap_len, read_jsonl, EyeciteCacheFile, GoldRow, ManifestRow, SpanRef};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;

#[derive(Clone)]
struct PredCite {
    form: String,
    start: usize,
    end: usize,
    full_start: usize,
    full_end: usize,
    text: String,
    target: Option<SpanRef>,
    target_part: Option<SpanRef>,
}

#[derive(Serialize)]
struct DetectionStats {
    docs: usize,
    gold: usize,
    pred: usize,
    tp: usize,
    exact_span_tp: usize,
    form_match_tp: usize,
    precision_pct: f64,
    recall_pct: f64,
    f1_pct: f64,
    exact_span_pct: f64,
    unknown_omitted: usize,
}

#[derive(Serialize)]
struct FormDetectionStats {
    gold: usize,
    pred: usize,
    tp: usize,
    recalled_any_form: usize,
    precision_pct: f64,
    recall_pct: f64,
    f1_pct: f64,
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
struct EngineScoreReport {
    #[serde(skip_serializing_if = "Option::is_none")]
    detection_overall: Option<DetectionStats>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    detection_by_form: BTreeMap<String, FormDetectionStats>,
    resolution_overall: ResolutionStats,
    resolution_by_form: BTreeMap<String, ResolutionStats>,
    resolution_by_bucket: BTreeMap<String, ResolutionStats>,
    resolution_by_era: BTreeMap<String, ResolutionStats>,
}

#[derive(Serialize)]
struct UnifiedScoreReport {
    gold_file: String,
    docs: usize,
    complete_detection_docs: usize,
    total_rows: usize,
    scored_rows: usize,
    legal_citations: EngineScoreReport,
    #[serde(skip_serializing_if = "Option::is_none")]
    eyecite: Option<EngineScoreReport>,
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn best_matching_pred(preds: &[PredCite], start: usize, end: usize) -> Option<&PredCite> {
    let mut best = None;
    let mut best_ov = 0;
    for p in preds {
        let ov = overlap_len(p.start, p.end, start, end)
            .max(overlap_len(p.full_start, p.full_end, start, end));
        if ov > best_ov {
            best_ov = ov;
            best = Some(p);
        }
    }
    best
}

fn target_matches_gold(pt: &SpanRef, row: &GoldRow) -> bool {
    if let Some(t) = &row.target {
        if overlap_len(pt.start, pt.end, t.start, t.end) > 0 {
            return true;
        }
    }
    row.alt_targets
        .iter()
        .any(|alt| overlap_len(pt.start, pt.end, alt.start, alt.end) > 0)
}

fn score_resolution_slice(preds_by_doc: &HashMap<String, Vec<PredCite>>, items: &[&GoldRow]) -> ResolutionStats {
    let mut det = 0usize;
    let mut right = 0usize;
    let mut wrong = 0usize;
    let mut none = 0usize;
    for g in items {
        let preds = preds_by_doc.get(&g.doc).map(Vec::as_slice).unwrap_or(&[]);
        let hit = best_matching_pred(preds, g.start, g.end);
        if hit.is_some() {
            det += 1;
        }
        if !g.scored || g.target.is_none() {
            continue;
        }
        match hit.and_then(|h| h.target.as_ref().map(|pt| (pt, h.target_part.as_ref()))) {
            None => none += 1,
            Some((pt, tp))
                if target_matches_gold(pt, g)
                    || tp.is_some_and(|tp| target_matches_gold(tp, g)) =>
            {
                right += 1
            }
            Some(_) => wrong += 1,
        }
    }
    let scored = right + wrong + none;
    let attempted = right + wrong;
    ResolutionStats {
        total: items.len(),
        detected: det,
        scored,
        right,
        wrong,
        none,
        right_pct: if scored > 0 { round2(100.0 * right as f64 / scored as f64) } else { 0.0 },
        wrong_share_pct: if attempted > 0 { round2(100.0 * wrong as f64 / attempted as f64) } else { 0.0 },
    }
}

fn score_engine(
    preds_by_doc: &HashMap<String, Vec<PredCite>>,
    rows: &[GoldRow],
    meta_by_doc: &HashMap<String, ManifestRow>,
    complete_docs: &HashSet<String>,
) -> EngineScoreReport {
    let mut detection_overall = None;
    let mut detection_by_form = BTreeMap::new();

    if !complete_docs.is_empty() {
        let mut unknown_omitted = 0usize;
        let mut gold_n = 0usize;
        let mut pred_n = 0usize;
        let mut tp = 0usize;
        let mut exact_tp = 0usize;
        let mut form_tp = 0usize;

        let mut form_gold: HashMap<String, usize> = HashMap::new();
        let mut form_pred: HashMap<String, usize> = HashMap::new();
        let mut form_tp_map: HashMap<String, usize> = HashMap::new();
        let mut form_any_map: HashMap<String, usize> = HashMap::new();

        for doc_id in complete_docs {
            let doc_gold: Vec<&GoldRow> = rows.iter().filter(|r| &r.doc == doc_id).collect();
            let all_preds = preds_by_doc.get(doc_id).map(Vec::as_slice).unwrap_or(&[]);
            unknown_omitted += all_preds.iter().filter(|p| p.form == "unknown").count();
            let doc_preds: Vec<&PredCite> = all_preds.iter().filter(|p| p.form != "unknown").collect();

            gold_n += doc_gold.len();
            pred_n += doc_preds.len();
            for g in &doc_gold {
                *form_gold.entry(g.form.clone()).or_default() += 1;
            }
            for p in &doc_preds {
                *form_pred.entry(p.form.clone()).or_default() += 1;
            }

            // Greedy 1-to-1 matching by max overlap
            let mut pairs: Vec<(usize, bool, bool, usize, usize)> = Vec::new();
            for (gi, g) in doc_gold.iter().enumerate() {
                for (pi, p) in doc_preds.iter().enumerate() {
                    let ov = overlap_len(p.start, p.end, g.start, g.end)
                        .max(overlap_len(p.full_start, p.full_end, g.start, g.end));
                    if ov > 0 {
                        let exact = (p.start == g.start && p.end == g.end)
                            || (p.full_start == g.start && p.full_end == g.end);
                        let same_form = p.form == g.form;
                        pairs.push((ov, exact, same_form, gi, pi));
                    }
                }
            }
            pairs.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| b.2.cmp(&a.2))
                    .then_with(|| b.1.cmp(&a.1))
            });

            let mut used_g = vec![false; doc_gold.len()];
            let mut used_p = vec![false; doc_preds.len()];
            for (_ov, exact, same_form, gi, pi) in pairs {
                if used_g[gi] || used_p[pi] {
                    continue;
                }
                used_g[gi] = true;
                used_p[pi] = true;
                tp += 1;
                if exact {
                    exact_tp += 1;
                }
                *form_any_map.entry(doc_gold[gi].form.clone()).or_default() += 1;
                if same_form {
                    form_tp += 1;
                    *form_tp_map.entry(doc_gold[gi].form.clone()).or_default() += 1;
                }
            }
        }

        let p = if pred_n > 0 { round2(100.0 * tp as f64 / pred_n as f64) } else { 0.0 };
        let r = if gold_n > 0 { round2(100.0 * tp as f64 / gold_n as f64) } else { 0.0 };
        let f1 = if p + r > 0.0 { round2(2.0 * p * r / (p + r)) } else { 0.0 };
        detection_overall = Some(DetectionStats {
            docs: complete_docs.len(),
            gold: gold_n,
            pred: pred_n,
            tp,
            exact_span_tp: exact_tp,
            form_match_tp: form_tp,
            precision_pct: p,
            recall_pct: r,
            f1_pct: f1,
            exact_span_pct: if tp > 0 { round2(100.0 * exact_tp as f64 / tp as f64) } else { 0.0 },
            unknown_omitted,
        });

        let mut all_forms: HashSet<String> = form_gold.keys().cloned().collect();
        all_forms.extend(form_pred.keys().cloned());
        for fm in all_forms {
            let fg = *form_gold.get(&fm).unwrap_or(&0);
            let fp = *form_pred.get(&fm).unwrap_or(&0);
            let ftp = *form_tp_map.get(&fm).unwrap_or(&0);
            let fany = *form_any_map.get(&fm).unwrap_or(&0);
            let pr = if fp > 0 { round2(100.0 * ftp as f64 / fp as f64) } else { 0.0 };
            let rc = if fg > 0 { round2(100.0 * ftp as f64 / fg as f64) } else { 0.0 };
            let ff1 = if pr + rc > 0.0 { round2(2.0 * pr * rc / (pr + rc)) } else { 0.0 };
            detection_by_form.insert(
                fm,
                FormDetectionStats {
                    gold: fg,
                    pred: fp,
                    tp: ftp,
                    recalled_any_form: fany,
                    precision_pct: pr,
                    recall_pct: rc,
                    f1_pct: ff1,
                },
            );
        }
    }

    let scored_rows: Vec<&GoldRow> = rows.iter().filter(|r| r.scored).collect();
    let resolution_overall = score_resolution_slice(preds_by_doc, &scored_rows);

    let mut by_form_items: BTreeMap<String, Vec<&GoldRow>> = BTreeMap::new();
    let mut by_bucket_items: BTreeMap<String, Vec<&GoldRow>> = BTreeMap::new();
    let mut by_era_items: BTreeMap<String, Vec<&GoldRow>> = BTreeMap::new();
    for &r in &scored_rows {
        by_form_items.entry(r.form.clone()).or_default().push(r);
        let bucket = meta_by_doc
            .get(&r.doc)
            .map(|m| m.bucket.clone())
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| r.bucket.clone());
        let era = meta_by_doc
            .get(&r.doc)
            .map(|m| m.era.clone())
            .filter(|e| !e.is_empty())
            .unwrap_or_else(|| r.era.clone());
        by_bucket_items.entry(bucket).or_default().push(r);
        by_era_items.entry(era).or_default().push(r);
    }

    let resolution_by_form = by_form_items
        .into_iter()
        .map(|(k, v)| (k, score_resolution_slice(preds_by_doc, &v)))
        .collect();
    let resolution_by_bucket = by_bucket_items
        .into_iter()
        .map(|(k, v)| (k, score_resolution_slice(preds_by_doc, &v)))
        .collect();
    let resolution_by_era = by_era_items
        .into_iter()
        .map(|(k, v)| (k, score_resolution_slice(preds_by_doc, &v)))
        .collect();

    EngineScoreReport {
        detection_overall,
        detection_by_form,
        resolution_overall,
        resolution_by_form,
        resolution_by_bucket,
        resolution_by_era,
    }
}

fn print_error_breakdown(
    preds_by_doc: &HashMap<String, Vec<PredCite>>,
    rows: &[GoldRow],
    complete_docs: &HashSet<String>,
) {
    let mut fp_counts: HashMap<(String, String), usize> = HashMap::new();
    let mut form_mismatches: HashMap<(String, String), usize> = HashMap::new();
    let mut ibid_wrongs: Vec<String> = Vec::new();

    for doc_id in complete_docs {
        let doc_gold: Vec<&GoldRow> = rows.iter().filter(|r| &r.doc == doc_id).collect();
        let doc_preds: Vec<&PredCite> = preds_by_doc
            .get(doc_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
            .iter()
            .filter(|p| p.form != "unknown")
            .collect();
        for p in &doc_preds {
            if !doc_gold
                .iter()
                .any(|g| overlap_len(p.start, p.end, g.start, g.end).max(overlap_len(p.full_start, p.full_end, g.start, g.end)) > 0)
            {
                let snippet: String = p.text.chars().take(48).collect();
                *fp_counts.entry((p.form.clone(), snippet)).or_default() += 1;
            }
        }
        for g in &doc_gold {
            if let Some(hit) = best_matching_pred(
                preds_by_doc.get(doc_id).map(Vec::as_slice).unwrap_or(&[]),
                g.start,
                g.end,
            ) {
                if hit.form != g.form {
                    *form_mismatches.entry((g.form.clone(), hit.form.clone())).or_default() += 1;
                }
                if g.scored && g.form == "ibid" {
                    if let (Some(pt), Some(gt)) = (&hit.target, &g.target) {
                        if !target_matches_gold(pt, g) && ibid_wrongs.len() < 10 {
                            let gt_s: String = gt.text.chars().take(45).collect();
                            let pt_s: String = pt.text.chars().take(45).collect();
                            ibid_wrongs.push(format!("{doc_id}: {:?} -> got {:?} (gold {:?})", g.text, pt_s, gt_s));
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
    let mut top_forms: Vec<_> = form_mismatches.into_iter().collect();
    top_forms.sort_by_key(|a| std::cmp::Reverse(a.1));
    eprintln!("=== FORM MISMATCHES (gold -> pred) ===");
    for ((gf, pf), count) in top_forms.into_iter().take(10) {
        eprintln!("  {count:4} {gf} -> {pf}");
    }
    eprintln!("=== SAMPLE IBID WRONGS (first 10) ===");
    for item in ibid_wrongs {
        eprintln!("  {item}");
    }
}

pub(super) fn run(args: super::ScoreArgs) -> Result<bool, String> {
    let gold_path: &Path = &args.gold;
    let manifest_path: &Path = &args.manifest;
    let eyecite_cache_path = args.eyecite_cache.as_deref();
    let extents_pack = args.extents_pack.as_deref();
    let corpus_root = args.corpus_root.as_deref();
    let out_path = args.out.as_deref();
    let dump_errors = args.dump_errors;
    let scoped = args.scoped;
    let split_tier = match args.tier.to_ascii_lowercase().as_str() {
        "safest" => legal_citations::SplitTier::Safest,
        "safe" => legal_citations::SplitTier::Safe,
        "moderate" => legal_citations::SplitTier::Moderate,
        "aggressive" => legal_citations::SplitTier::Aggressive,
        other => return Err(format!("unknown --tier {other:?} (expected safest|safe|moderate|aggressive)")),
    };
    if let Some(pack_path) = extents_pack {
        let pack = fs::read_to_string(pack_path)
            .map_err(|e| format!("read extents pack {}: {e}", pack_path.display()))?;
        legal_citations::register_extents(&pack);
    }

    let gold: Vec<GoldRow> = read_jsonl(gold_path)?;
    let manifest: Vec<ManifestRow> = read_jsonl(manifest_path)?;
    let meta_by_doc: HashMap<String, ManifestRow> =
        manifest.into_iter().map(|m| (m.id.clone(), m)).collect();

    let mut doc_ids: Vec<String> = Vec::new();
    let mut seen_docs = HashSet::new();
    let mut complete_docs = HashSet::new();
    for r in &gold {
        if seen_docs.insert(r.doc.clone()) {
            doc_ids.push(r.doc.clone());
        }
        if r.form == "full" {
            complete_docs.insert(r.doc.clone());
        }
    }

    legal_citations::warm();
    let workers = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(4)
        .min(doc_ids.len().max(1));
    let next_idx = std::sync::atomic::AtomicUsize::new(0);
    type DocPredChunk = Vec<(String, Vec<PredCite>)>;
    let results: Result<Vec<DocPredChunk>, String> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                let next_idx = &next_idx;
                let doc_ids = &doc_ids;
                let meta_by_doc = &meta_by_doc;
                s.spawn(move || -> Result<DocPredChunk, String> {
                    let mut local = Vec::new();
                    loop {
                        let i = next_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(doc_id) = doc_ids.get(i) else {
                            break;
                        };
                        let m = meta_by_doc.get(doc_id).ok_or_else(|| {
                            format!("doc {doc_id:?} missing from {}", manifest_path.display())
                        })?;
                        let loaded = load_doc(
                            &m.corpus_path,
                            m.units_file.as_deref(),
                            corpus_root,
                            manifest_path,
                        )?;
                        let priority = if scoped
                            && !m.jurisdiction.is_empty()
                            && legal_citations::registry::registry()
                                .jurisdiction(&m.jurisdiction)
                                .is_some()
                        {
                            vec![m.jurisdiction.clone()]
                        } else {
                            Vec::new()
                        };
                        let cites = extract_engine_cites(&loaded.text.text, loaded.notes, priority, split_tier)?
                            .into_iter()
                            .map(|c| PredCite {
                                form: c.form,
                                start: c.start,
                                end: c.end,
                                full_start: c.full_start,
                                full_end: c.full_end,
                                text: c.text,
                                target: c.target,
                                target_part: c.target_part,
                            })
                            .collect();
                        local.push((doc_id.clone(), cites));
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
    let mut eng_preds: HashMap<String, Vec<PredCite>> = HashMap::with_capacity(doc_ids.len());
    for chunk in results? {
        for (doc_id, cites) in chunk {
            eng_preds.insert(doc_id, cites);
        }
    }

    let eyecite_report = match eyecite_cache_path {
        Some(path) => {
            let raw = fs::read_to_string(path)
                .map_err(|e| format!("read eyecite cache {}: {e}", path.display()))?;
            let parsed: EyeciteCacheFile = serde_json::from_str(&raw)
                .map_err(|e| format!("parse eyecite cache {}: {e}", path.display()))?;
            let mut eye_preds: HashMap<String, Vec<PredCite>> = HashMap::new();
            for doc_id in &doc_ids {
                let list = parsed
                    .by_id
                    .get(doc_id)
                    .map(|e| {
                        e.citations
                            .iter()
                            .map(|y| PredCite {
                                form: y.form.clone(),
                                start: y.start,
                                end: y.end,
                                full_start: y.full_start.unwrap_or(y.start),
                                full_end: y.full_end.unwrap_or(y.end),
                                text: String::new(),
                                target: y.target.as_ref().map(|t| SpanRef {
                                    start: t.start,
                                    end: t.end,
                                    text: t.text.clone(),
                                }),
                                target_part: None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                eye_preds.insert(doc_id.clone(), list);
            }
            Some(score_engine(&eye_preds, &gold, &meta_by_doc, &complete_docs))
        }
        None => None,
    };

    if dump_errors {
        print_error_breakdown(&eng_preds, &gold, &complete_docs);
    }
    let eng_report = score_engine(&eng_preds, &gold, &meta_by_doc, &complete_docs);
    let scored_rows = gold.iter().filter(|r| r.scored).count();
    let report = UnifiedScoreReport {
        gold_file: gold_path.display().to_string(),
        docs: doc_ids.len(),
        complete_detection_docs: complete_docs.len(),
        total_rows: gold.len(),
        scored_rows,
        legal_citations: eng_report,
        eyecite: eyecite_report,
    };

    let json_text = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    if let Some(out) = out_path {
        if let Some(parent) = out.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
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
    use crate::TargetSpan;

    fn sample_row(target: Option<TargetSpan>, alt_targets: Vec<TargetSpan>) -> GoldRow {
        GoldRow {
            doc: "doc1".to_owned(),
            bucket: String::new(),
            era: String::new(),
            reporter: String::new(),
            jurisdiction: "us".to_owned(),
            style: "bluebook".to_owned(),
            form: "ibid".to_owned(),
            unit: 0,
            note_id: None,
            start: 50,
            end: 53,
            full_start: Some(50),
            full_end: Some(58),
            text: "Id.".to_owned(),
            scored: true,
            target,
            alt_targets,
        }
    }

    #[test]
    fn best_matching_pred_picks_largest_overlap_including_full_span() {
        let preds = vec![
            PredCite {
                form: "short".to_owned(),
                start: 10,
                end: 20,
                full_start: 10,
                full_end: 20,
                text: "other".to_owned(),
                target: None,
                target_part: None,
            },
            PredCite {
                form: "ibid".to_owned(),
                start: 50,
                end: 53,
                full_start: 50,
                full_end: 58,
                text: "Id.".to_owned(),
                target: None,
                target_part: None,
            },
        ];
        let matched = best_matching_pred(&preds, 51, 58).unwrap();
        assert_eq!(matched.text, "Id.");
        assert!(best_matching_pred(&preds, 80, 90).is_none());
    }

    #[test]
    fn target_matches_gold_accepts_primary_or_alt_target_overlap() {
        let row = sample_row(
            Some(TargetSpan {
                unit: 0,
                note_id: None,
                start: 10,
                end: 25,
                text: "100 U.S. 1".to_owned(),
            }),
            vec![TargetSpan {
                unit: 0,
                note_id: None,
                start: 27,
                end: 40,
                text: "10 S. Ct. 2".to_owned(),
            }],
        );
        let primary_hit = SpanRef {
            start: 12,
            end: 22,
            text: "100 U.S. 1".to_owned(),
        };
        let alt_hit = SpanRef {
            start: 28,
            end: 39,
            text: "10 S. Ct. 2".to_owned(),
        };
        let miss = SpanRef {
            start: 100,
            end: 110,
            text: "other".to_owned(),
        };
        assert!(target_matches_gold(&primary_hit, &row));
        assert!(target_matches_gold(&alt_hit, &row));
        assert!(!target_matches_gold(&miss, &row));
    }
}
