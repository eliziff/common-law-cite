use super::{
    load_doc, merge, overlap_len, parse_csv_set, read_jsonl, DecisionRow, DocIndex, GoldRow,
    LoadedDoc, PacketIndexFile,
};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufWriter, Write};

struct SeedContext<'a> {
    doc_idx: &'a DocIndex,
    loaded: &'a LoadedDoc,
    skipped_aids: &'a HashSet<&'a str>,
    kept_auth_by_exact: &'a HashMap<(usize, usize), &'a str>,
}

fn valid_target_pos(loaded: &LoadedDoc, cand_s: usize, cand_e: usize, ts: usize, te: usize) -> bool {
    if !(ts < te && te <= loaded.text.char_len()) || (ts, te) == (cand_s, cand_e) {
        return false;
    }
    if loaded.unit_of(cand_s) == loaded.unit_of(ts) && ts >= cand_s {
        return false;
    }
    true
}

fn find_best_overlapping_aid(
    ctx: &SeedContext<'_>,
    cand_span: (usize, usize),
    target_span: (usize, usize),
    exclude: Option<&str>,
) -> Option<String> {
    ctx.doc_idx
        .authorities
        .iter()
        .filter(|a| !ctx.skipped_aids.contains(a.aid.as_str()))
        .filter(|a| Some(a.aid.as_str()) != exclude)
        .filter(|a| valid_target_pos(ctx.loaded, cand_span.0, cand_span.1, a.start, a.end))
        .filter_map(|a| {
            let ov = overlap_len(target_span.0, target_span.1, a.start, a.end);
            (ov > 0).then_some((ov, a.aid.as_str()))
        })
        .max_by_key(|&(ov, _)| ov)
        .map(|(_, aid)| aid.to_owned())
}

fn attach_target_fields(
    ctx: &SeedContext<'_>,
    row: &mut DecisionRow,
    cand_span: (usize, usize),
    g: &GoldRow,
) {
    if row.form.as_deref() == Some("full") || row.action != "keep" {
        return;
    }
    let Some(tgt) = &g.target else {
        row.action = "unscored".to_owned();
        return;
    };
    if !valid_target_pos(ctx.loaded, cand_span.0, cand_span.1, tgt.start, tgt.end) {
        row.action = "unscored".to_owned();
        return;
    }

    if let Some(&aid) = ctx.kept_auth_by_exact.get(&(tgt.start, tgt.end)) {
        row.target_aid = Some(aid.to_owned());
    } else if let Some(tq) = ctx.loaded.text.slice(tgt.start, tgt.end) {
        let probe = DecisionRow {
            doc: ctx.doc_idx.id.clone(),
            action: "keep".to_owned(),
            target_quote: Some(tq.to_owned()),
            ..Default::default()
        };
        if merge::resolve_target_from_decision(ctx.doc_idx, ctx.loaded, cand_span.0, &probe)
            .is_ok_and(|resolved| (resolved.start, resolved.end) == (tgt.start, tgt.end))
        {
            row.target_quote = Some(tq.to_owned());
        } else if let Some(aid) =
            find_best_overlapping_aid(ctx, cand_span, (tgt.start, tgt.end), None)
        {
            row.target_aid = Some(aid);
        }
    }

    if row.target_aid.is_none() && row.target_quote.is_none() {
        row.action = "unscored".to_owned();
        return;
    }

    let primary = row.target_aid.as_deref();
    for alt in &g.alt_targets {
        let aid = ctx
            .kept_auth_by_exact
            .get(&(alt.start, alt.end))
            .copied()
            .map(str::to_owned)
            .filter(|a| {
                Some(a.as_str()) != primary
                    && valid_target_pos(ctx.loaded, cand_span.0, cand_span.1, alt.start, alt.end)
            })
            .or_else(|| {
                find_best_overlapping_aid(ctx, cand_span, (alt.start, alt.end), primary)
            });
        if let Some(aid) = aid {
            if !row.alt_target_aids.contains(&aid) {
                row.alt_target_aids.push(aid);
            }
        }
    }
}

pub(super) fn seed_doc(
    doc_idx: &DocIndex,
    loaded: &LoadedDoc,
    existing_rows: &[GoldRow],
) -> Vec<DecisionRow> {
    let mut sorted_rows: Vec<&GoldRow> = existing_rows
        .iter()
        .filter(|g| g.start < g.end && g.end <= loaded.text.char_len())
        .collect();
    sorted_rows.sort_by_key(|g| (g.start, g.end));

    let mut unique_gold: Vec<&GoldRow> = Vec::with_capacity(sorted_rows.len());
    let mut seen_g: HashSet<(usize, usize)> = HashSet::new();
    for g in sorted_rows {
        if seen_g.insert((g.start, g.end)) {
            unique_gold.push(g);
        }
    }

    let mut cands: Vec<(&str, usize, usize, &str)> = doc_idx
        .candidates
        .iter()
        .filter(|c| !c.auto_accepted)
        .map(|c| (c.cid.as_str(), c.start, c.end, c.text.as_str()))
        .collect();
    for aa in &doc_idx.auto_accepts {
        if let Some(cid) = aa.cid.as_deref() {
            cands.push((cid, aa.start, aa.end, aa.text.as_str()));
        }
    }

    #[derive(Clone, Copy)]
    enum EngineKind {
        Auth(usize),
        Cand(usize),
    }

    struct ScoredPair {
        exact: u8,
        fit: u8,
        ov: usize,
        edge_delta: usize,
        kind: EngineKind,
        gi: usize,
    }

    let mut pairs: Vec<ScoredPair> = Vec::new();
    let score_pair = |es: usize, ee: usize, is_auth: bool, gi: usize, g: &GoldRow| -> Option<ScoredPair> {
        let ov = overlap_len(es, ee, g.start, g.end);
        if ov == 0 {
            return None;
        }
        let exact = u8::from(es == g.start && ee == g.end);
        let nested = u8::from((es <= g.start && g.end <= ee) || (g.start <= es && ee <= g.end));
        let form_fit = u8::from((is_auth && g.form == "full") || (!is_auth && g.form != "full"));
        let edge_delta = es.abs_diff(g.start) + ee.abs_diff(g.end);
        Some(ScoredPair {
            exact,
            fit: nested + form_fit,
            ov,
            edge_delta,
            kind: EngineKind::Auth(0),
            gi,
        })
    };

    for (ai, a) in doc_idx.authorities.iter().enumerate() {
        for (gi, g) in unique_gold.iter().enumerate() {
            if let Some(mut p) = score_pair(a.start, a.end, true, gi, g) {
                p.kind = EngineKind::Auth(ai);
                pairs.push(p);
            }
        }
    }
    for (ci, &(_, cs, ce, _)) in cands.iter().enumerate() {
        for (gi, g) in unique_gold.iter().enumerate() {
            if let Some(mut p) = score_pair(cs, ce, false, gi, g) {
                p.kind = EngineKind::Cand(ci);
                pairs.push(p);
            }
        }
    }

    pairs.sort_by(|a, b| {
        b.exact
            .cmp(&a.exact)
            .then_with(|| b.fit.cmp(&a.fit))
            .then_with(|| b.ov.cmp(&a.ov))
            .then_with(|| a.edge_delta.cmp(&b.edge_delta))
    });

    let mut matched_auth: HashMap<usize, (usize, Option<String>)> = HashMap::new();
    let mut matched_cand: HashMap<usize, (usize, Option<String>)> = HashMap::new();
    let mut used_gold: HashSet<usize> = HashSet::new();
    let mut claimed_spans: HashSet<(usize, usize)> = HashSet::new();

    for p in pairs {
        if used_gold.contains(&p.gi) {
            continue;
        }
        let g = unique_gold[p.gi];
        if claimed_spans.contains(&(g.start, g.end)) {
            continue;
        }
        let (es, ee, etxt) = match p.kind {
            EngineKind::Auth(ai) => {
                if matched_auth.contains_key(&ai) {
                    continue;
                }
                let a = &doc_idx.authorities[ai];
                (a.start, a.end, a.text.as_str())
            }
            EngineKind::Cand(ci) => {
                if matched_cand.contains_key(&ci) {
                    continue;
                }
                let &(_, cs, ce, ctxt) = &cands[ci];
                (cs, ce, ctxt)
            }
        };
        let span_quote = if (g.start, g.end) == (es, ee) {
            None
        } else {
            let Some(cand_quote) = loaded.text.slice(g.start, g.end) else {
                continue;
            };
            let Ok((ts, te, _)) =
                merge::trim_span_by_quote(&loaded.text, es, ee, etxt, Some(cand_quote))
            else {
                continue;
            };
            if (ts, te) != (g.start, g.end) {
                continue;
            }
            Some(cand_quote.to_owned())
        };
        used_gold.insert(p.gi);
        claimed_spans.insert((g.start, g.end));
        match p.kind {
            EngineKind::Auth(ai) => {
                matched_auth.insert(ai, (p.gi, span_quote));
            }
            EngineKind::Cand(ci) => {
                matched_cand.insert(ci, (p.gi, span_quote));
            }
        }
    }

    let skipped_aids: HashSet<&str> = doc_idx
        .authorities
        .iter()
        .enumerate()
        .filter(|(ai, _)| !matched_auth.contains_key(ai))
        .map(|(_, a)| a.aid.as_str())
        .collect();
    let kept_auth_by_exact: HashMap<(usize, usize), &str> = doc_idx
        .authorities
        .iter()
        .filter(|a| !skipped_aids.contains(a.aid.as_str()))
        .map(|a| ((a.start, a.end), a.aid.as_str()))
        .collect();

    let ctx = SeedContext {
        doc_idx,
        loaded,
        skipped_aids: &skipped_aids,
        kept_auth_by_exact: &kept_auth_by_exact,
    };

    let mut seeded = Vec::new();
    for (ai, a) in doc_idx.authorities.iter().enumerate() {
        let Some((gi, span_quote)) = matched_auth.get(&ai) else {
            seeded.push(DecisionRow {
                doc: doc_idx.id.clone(),
                aid: Some(a.aid.clone()),
                action: "skip".to_owned(),
                ..Default::default()
            });
            continue;
        };
        let g = unique_gold[*gi];
        if g.form == "full" && span_quote.is_none() {
            continue;
        }
        let action = if g.form == "full" || g.scored {
            "keep"
        } else {
            "unscored"
        };
        let mut row = DecisionRow {
            doc: doc_idx.id.clone(),
            aid: Some(a.aid.clone()),
            action: action.to_owned(),
            form: Some(g.form.clone()),
            span_quote: span_quote.clone(),
            ..Default::default()
        };
        attach_target_fields(&ctx, &mut row, (g.start, g.end), g);
        seeded.push(row);
    }

    for (ci, &(cid, _, _, _)) in cands.iter().enumerate() {
        let Some((gi, span_quote)) = matched_cand.get(&ci) else {
            seeded.push(DecisionRow {
                doc: doc_idx.id.clone(),
                cid: Some(cid.to_owned()),
                action: "skip".to_owned(),
                ..Default::default()
            });
            continue;
        };
        let g = unique_gold[*gi];
        let action = if g.form == "full" || g.scored {
            "keep"
        } else {
            "unscored"
        };
        let mut row = DecisionRow {
            doc: doc_idx.id.clone(),
            cid: Some(cid.to_owned()),
            action: action.to_owned(),
            form: Some(g.form.clone()),
            span_quote: span_quote.clone(),
            ..Default::default()
        };
        attach_target_fields(&ctx, &mut row, (g.start, g.end), g);
        seeded.push(row);
    }

    for (gi, g) in unique_gold.iter().enumerate() {
        if used_gold.contains(&gi) || !claimed_spans.insert((g.start, g.end)) {
            continue;
        }
        let action = if g.form == "full" || g.scored {
            "keep"
        } else {
            "unscored"
        };
        let mut row = DecisionRow {
            doc: doc_idx.id.clone(),
            action: action.to_owned(),
            form: Some(g.form.clone()),
            start: Some(g.start),
            end: Some(g.end),
            ..Default::default()
        };
        attach_target_fields(&ctx, &mut row, (g.start, g.end), g);
        seeded.push(row);
    }

    seeded
}

pub(super) fn run(args: super::SeedArgs) -> Result<bool, String> {
    let raw_index = fs::read_to_string(&args.index)
        .map_err(|e| format!("read {}: {e}", args.index.display()))?;
    let index: PacketIndexFile = serde_json::from_str(&raw_index)
        .map_err(|e| format!("parse {}: {e}", args.index.display()))?;
    let gold: Vec<GoldRow> = read_jsonl(&args.gold)?;
    let mut gold_by_doc: HashMap<String, Vec<GoldRow>> = HashMap::new();
    for g in gold {
        gold_by_doc.entry(g.doc.clone()).or_default().push(g);
    }

    let doc_filter = parse_csv_set(args.docs.as_deref());
    if let Some(ref f) = doc_filter {
        let idx_ids: HashSet<&str> = index.docs.iter().map(|d| d.id.as_str()).collect();
        let mut missing: Vec<&str> = f
            .iter()
            .map(String::as_str)
            .filter(|id| !idx_ids.contains(id))
            .collect();
        missing.sort_unstable();
        if !missing.is_empty() {
            return Err(format!(
                "requested docs missing from {}: {missing:?}",
                args.index.display()
            ));
        }
    }

    if let Some(parent) = args.out.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let out_file =
        File::create(&args.out).map_err(|e| format!("create {}: {e}", args.out.display()))?;
    let mut writer = BufWriter::new(out_file);
    let mut row_count = 0usize;
    let mut doc_count = 0usize;

    for doc_idx in &index.docs {
        if doc_filter.as_ref().is_some_and(|f| !f.contains(&doc_idx.id)) {
            continue;
        }
        let loaded = load_doc(
            &doc_idx.corpus_path,
            doc_idx.units_file.as_deref(),
            args.corpus_root.as_deref(),
            &args.index,
        )?;
        let existing = gold_by_doc
            .get(&doc_idx.id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let seeded = seed_doc(doc_idx, &loaded, existing);
        doc_count += 1;
        row_count += seeded.len();
        for row in seeded {
            let line = serde_json::to_string(&row).map_err(|e| e.to_string())?;
            writeln!(writer, "{line}").map_err(|e| e.to_string())?;
        }
    }
    writer.flush().map_err(|e| e.to_string())?;
    println!(
        "Seeded {row_count} decision rows for {doc_count} docs -> {}",
        args.out.display()
    );
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{validate, AuthorityEntry, CandidateEntry, CharText, TargetSpan};

    fn mk_gold(start: usize, end: usize, text: &str, form: &str, scored: bool, tgt: Option<TargetSpan>) -> GoldRow {
        GoldRow {
            doc: "doc1".to_owned(),
            bucket: "b".to_owned(),
            era: "e".to_owned(),
            reporter: "r".to_owned(),
            jurisdiction: "us".to_owned(),
            style: "bluebook".to_owned(),
            form: form.to_owned(),
            unit: 0,
            note_id: None,
            start,
            end,
            full_start: Some(start),
            full_end: Some(end),
            text: text.to_owned(),
            scored,
            target: tgt,
            alt_targets: Vec::new(),
        }
    }

    #[test]
    fn seed_doc_maps_entities_recalls_and_passes_validate() {
        let raw = "See Brown v. Board, 347 U.S. 483 (1954), also Foo Corp. See Id. And 99 U.S. 1.".to_owned();
        let a1_s = raw.find("Brown").unwrap();
        let a1_e = raw.find("(1954)").unwrap() + "(1954)".len();
        let a1_trim_e = raw.find(", 347 U.S. 483").unwrap() + ", 347 U.S. 483".len();
        let a2_s = raw.find("Foo Corp.").unwrap();
        let a2_e = a2_s + "Foo Corp.".len();
        let c1_s = raw.find("Id.").unwrap();
        let c1_e = c1_s + "Id.".len();
        let recall_s = raw.find("99 U.S. 1").unwrap();
        let recall_e = recall_s + "99 U.S. 1".len();

        let doc_idx = DocIndex {
            id: "doc1".to_owned(),
            corpus_path: "unused.txt".to_owned(),
            units_file: None,
            bucket: "b".to_owned(),
            era: "e".to_owned(),
            reporter: "r".to_owned(),
            jurisdiction: "us".to_owned(),
            style: "bluebook".to_owned(),
            authorities: vec![
                AuthorityEntry {
                    aid: "A1".to_owned(),
                    core_start: a1_s,
                    core_end: a1_trim_e,
                    start: a1_s,
                    end: a1_e,
                    text: raw[a1_s..a1_e].to_owned(),
                },
                AuthorityEntry {
                    aid: "A2".to_owned(),
                    core_start: a2_s,
                    core_end: a2_e,
                    start: a2_s,
                    end: a2_e,
                    text: "Foo Corp.".to_owned(),
                },
            ],
            candidates: vec![CandidateEntry {
                cid: "C1".to_owned(),
                form: "ibid".to_owned(),
                tag: "REVIEW".to_owned(),
                start: c1_s,
                end: c1_e,
                full_start: c1_s,
                full_end: c1_e,
                text: "Id.".to_owned(),
                eng_aid: Some("A1".to_owned()),
                eng_target: None,
                eye_aid: None,
                eye_target: None,
                auto_accepted: false,
            }],
            auto_accepts: Vec::new(),
        };
        let loaded = LoadedDoc {
            text: CharText::new(raw.clone()),
            notes: Vec::new(),
            unit_spans: Vec::new(),
        };
        let existing = vec![
            mk_gold(a1_s, a1_trim_e, &raw[a1_s..a1_trim_e], "full", false, None),
            mk_gold(
                c1_s,
                c1_e,
                "Id.",
                "ibid",
                true,
                Some(TargetSpan {
                    unit: 0,
                    note_id: None,
                    start: a1_s,
                    end: a1_trim_e,
                    text: raw[a1_s..a1_trim_e].to_owned(),
                }),
            ),
            mk_gold(recall_s, recall_e, "99 U.S. 1", "full", false, None),
        ];

        let seeded = seed_doc(&doc_idx, &loaded, &existing);
        let refs: Vec<(usize, &DecisionRow)> =
            seeded.iter().enumerate().map(|(i, r)| (i + 1, r)).collect();
        let errs = validate::validate_doc(&doc_idx, &loaded, &refs);
        assert!(errs.is_empty(), "seed failed validate: {errs:?}");

        // A1 trimmed -> has span_quote; A2 unused -> skipped; recall -> explicit start/end
        let a1_row = seeded.iter().find(|r| r.aid.as_deref() == Some("A1")).unwrap();
        assert_eq!(a1_row.span_quote.as_deref(), Some(&raw[a1_s..a1_trim_e]));
        let a2_row = seeded.iter().find(|r| r.aid.as_deref() == Some("A2")).unwrap();
        assert_eq!(a2_row.action, "skip");
        let rec_row = seeded
            .iter()
            .find(|r| r.aid.is_none() && r.cid.is_none())
            .unwrap();
        assert_eq!((rec_row.start, rec_row.end), (Some(recall_s), Some(recall_e)));
    }
}
