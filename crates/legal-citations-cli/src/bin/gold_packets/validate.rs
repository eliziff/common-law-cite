use super::{
    check_span_hygiene, load_doc, merge, parse_csv_set, CharText, DecisionRow, DocIndex, LoadedDoc,
    PacketIndexFile,
};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::Path;

fn resolve_cand_span(
    doc_idx: &DocIndex,
    loaded: &LoadedDoc,
    row: &DecisionRow,
    auth_map: &HashMap<&str, usize>,
    cand_map: &HashMap<&str, (usize, usize, &str, &str)>,
) -> Result<(usize, usize, String, String), String> {
    if let Some(aid) = row.aid.as_deref().filter(|s| !s.is_empty()) {
        let idx = *auth_map
            .get(aid)
            .ok_or_else(|| format!("unknown aid {aid:?}"))?;
        let auth = &doc_idx.authorities[idx];
        let (s, e, txt) = merge::trim_span_by_quote(
            &loaded.text,
            auth.start,
            auth.end,
            &auth.text,
            row.span_quote.as_deref(),
        )?;
        let form = row.form.clone().unwrap_or_else(|| "full".to_owned());
        return Ok((s, e, txt, form));
    }
    if let Some(cid) = row.cid.as_deref().filter(|s| !s.is_empty()) {
        let &(orig_s, orig_e, orig_text, orig_form) = cand_map
            .get(cid)
            .ok_or_else(|| format!("unknown cid {cid:?}"))?;
        let (s, e, txt) = merge::trim_span_by_quote(
            &loaded.text,
            orig_s,
            orig_e,
            orig_text,
            row.span_quote.as_deref(),
        )?;
        let form = row.form.clone().unwrap_or_else(|| orig_form.to_owned());
        return Ok((s, e, txt, form));
    }
    let form = row
        .form
        .clone()
        .ok_or_else(|| "recall row missing form".to_owned())?;
    let (s, e, txt) = match (row.start, row.end) {
        (Some(s), Some(e)) => {
            let txt = loaded
                .text
                .slice(s, e)
                .filter(|_| s < e)
                .ok_or_else(|| format!("recall span {s}..{e} out of bounds"))?
                .to_owned();
            (s, e, txt)
        }
        (Some(_), None) | (None, Some(_)) => {
            return Err("recall row must provide both start and end".to_owned());
        }
        (None, None) => {
            let sq = row
                .span_quote
                .as_deref()
                .ok_or_else(|| "recall row missing start/end or span_quote".to_owned())?;
            merge::find_span_by_quote(&loaded.text, &doc_idx.id, sq, row.context_quote.as_deref())?
        }
    };
    Ok((s, e, txt, form))
}

fn check_target_order(
    loaded: &LoadedDoc,
    cand_s: usize,
    cand_e: usize,
    tgt_s: usize,
    tgt_e: usize,
    label: &str,
) -> Result<(), String> {
    if (tgt_s, tgt_e) == (cand_s, cand_e) {
        return Err(format!("self-targeting {label} span {cand_s}..{cand_e}"));
    }
    if loaded.unit_of(cand_s) == loaded.unit_of(tgt_s) && tgt_s >= cand_s {
        return Err(format!(
            "same-unit forward/equal {label} ({cand_s}..{cand_e} -> {tgt_s}..{tgt_e})"
        ));
    }
    Ok(())
}

pub(super) fn validate_doc(
    doc_idx: &DocIndex,
    loaded: &LoadedDoc,
    doc_rows: &[(usize, &DecisionRow)],
) -> Vec<String> {
    let mut errors = Vec::new();
    let auth_map: HashMap<&str, usize> = doc_idx
        .authorities
        .iter()
        .enumerate()
        .map(|(i, a)| (a.aid.as_str(), i))
        .collect();
    let mut cand_map: HashMap<&str, (usize, usize, &str, &str)> = doc_idx
        .candidates
        .iter()
        .filter(|c| !c.auto_accepted)
        .map(|c| (c.cid.as_str(), (c.start, c.end, c.text.as_str(), c.form.as_str())))
        .collect();
    for aa in &doc_idx.auto_accepts {
        if let Some(cid) = aa.cid.as_deref() {
            cand_map.insert(cid, (aa.start, aa.end, aa.text.as_str(), aa.form.as_str()));
        }
    }

    let mut seen_aid: HashSet<&str> = HashSet::new();
    let mut seen_cid: HashSet<&str> = HashSet::new();
    let mut skipped_aids: HashSet<&str> = HashSet::new();

    for &(ln, row) in doc_rows {
        let aid = row.aid.as_deref().filter(|s| !s.is_empty());
        let cid = row.cid.as_deref().filter(|s| !s.is_empty());
        if aid.is_some() && cid.is_some() {
            errors.push(format!("{} L{ln}: row cannot have both cid and aid", doc_idx.id));
        }
        if let Some(aid) = aid {
            if !seen_aid.insert(aid) {
                errors.push(format!("{} L{ln}: duplicate aid {aid:?}", doc_idx.id));
            }
            if !auth_map.contains_key(aid) {
                errors.push(format!("{} L{ln}: unknown aid {aid:?}", doc_idx.id));
            } else if row.action == "skip" {
                skipped_aids.insert(aid);
            }
        } else if let Some(cid) = cid {
            if !seen_cid.insert(cid) {
                errors.push(format!("{} L{ln}: duplicate cid {cid:?}", doc_idx.id));
            }
            if !cand_map.contains_key(cid) {
                errors.push(format!("{} L{ln}: unknown cid {cid:?}", doc_idx.id));
            }
        }
    }

    let mut missing_c: Vec<&str> = cand_map
        .keys()
        .copied()
        .filter(|c| !seen_cid.contains(c))
        .collect();
    missing_c.sort_unstable();
    if !missing_c.is_empty() {
        let preview: Vec<&str> = missing_c.iter().copied().take(5).collect();
        errors.push(format!(
            "{}: missing {} candidates (e.g. {preview:?})",
            doc_idx.id,
            missing_c.len()
        ));
    }

    let mut seen_spans: HashSet<(usize, usize)> = doc_idx
        .authorities
        .iter()
        .filter(|a| !seen_aid.contains(a.aid.as_str()))
        .map(|a| (a.start, a.end))
        .collect();

    for &(ln, row) in doc_rows {
        if row.action == "skip" {
            continue;
        }
        let label = row
            .cid
            .as_deref()
            .or(row.aid.as_deref())
            .unwrap_or("recall");
        let res = (|| -> Result<(), String> {
            let (s, e, txt, form) = resolve_cand_span(doc_idx, loaded, row, &auth_map, &cand_map)?;
            if !seen_spans.insert((s, e)) {
                return Err(format!("duplicate span {s}..{e} ({txt:?})"));
            }
            if let Some(issue) = check_span_hygiene(&txt) {
                return Err(format!("span {s}..{e} has {issue}: {txt:?}"));
            }
            let scored = form != "full" && row.action == "keep";
            if scored {
                if let Some(taid) = row.target_aid.as_deref() {
                    if skipped_aids.contains(taid) {
                        return Err(format!("target_aid {taid:?} was skipped"));
                    }
                }
                let tgt = merge::resolve_target_from_decision(doc_idx, loaded, s, row)?;
                check_target_order(loaded, s, e, tgt.start, tgt.end, "target")?;
                for alt in &row.alt_target_aids {
                    if skipped_aids.contains(alt.as_str()) {
                        return Err(format!("alt_target_aid {alt:?} was skipped"));
                    }
                }
                let alts = merge::resolve_alt_targets(doc_idx, loaded, &row.alt_target_aids)?;
                for (alt_name, alt_tgt) in row.alt_target_aids.iter().zip(alts.iter()) {
                    check_target_order(loaded, s, e, alt_tgt.start, alt_tgt.end, alt_name)?;
                }
            }
            Ok(())
        })();
        if let Err(err) = res {
            errors.push(format!("{} L{ln} ({label}): {err}", doc_idx.id));
        }
    }

    let _ = CharText::char_len;
    errors
}

type ParsedDecisions = (Vec<(usize, DecisionRow)>, Vec<String>);

fn parse_decisions_collecting_errors(
    decisions_path: &Path,
    docs_by_id: &HashMap<&str, &DocIndex>,
    doc_filter: Option<&HashSet<String>>,
) -> Result<ParsedDecisions, String> {
    let file =
        File::open(decisions_path).map_err(|e| format!("open {}: {e}", decisions_path.display()))?;
    let reader = BufReader::new(file);
    let mut rows = Vec::new();
    let mut errors = Vec::new();

    for (idx, line) in reader.lines().enumerate() {
        let line_no = idx + 1;
        let line = line.map_err(|e| format!("read {}:{line_no}: {e}", decisions_path.display()))?;
        let trimmed = line.trim().trim_start_matches('\u{feff}');
        if trimmed.is_empty() {
            continue;
        }
        let row: DecisionRow = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(e) => {
                errors.push(format!("line {line_no}: invalid decision JSON: {e}"));
                continue;
            }
        };
        if !matches!(row.action.as_str(), "keep" | "unscored" | "skip") {
            errors.push(format!(
                "line {line_no} ({}): invalid action {:?}",
                row.doc, row.action
            ));
        }
        if let Some(form) = row.form.as_deref() {
            if !matches!(form, "full" | "short" | "ibid" | "supra" | "reference") {
                errors.push(format!("line {line_no} ({}): invalid form {form:?}", row.doc));
            }
        }
        if !docs_by_id.contains_key(row.doc.as_str()) {
            errors.push(format!("line {line_no}: unknown doc {:?}", row.doc));
            continue;
        }
        if doc_filter.is_none_or(|f| f.contains(&row.doc)) {
            rows.push((line_no, row));
        }
    }

    Ok((rows, errors))
}

pub(super) fn run(args: super::ValidateArgs) -> Result<bool, String> {
    if !args.decisions.is_file() {
        eprintln!("ERROR: decisions file not found: {}", args.decisions.display());
        return Ok(false);
    }
    let raw_index = fs::read_to_string(&args.index)
        .map_err(|e| format!("read {}: {e}", args.index.display()))?;
    let index: PacketIndexFile = serde_json::from_str(&raw_index)
        .map_err(|e| format!("parse {}: {e}", args.index.display()))?;
    let docs_by_id: HashMap<&str, &DocIndex> =
        index.docs.iter().map(|d| (d.id.as_str(), d)).collect();
    let doc_filter = parse_csv_set(args.docs.as_deref());

    let (rows, mut errors) =
        parse_decisions_collecting_errors(&args.decisions, &docs_by_id, doc_filter.as_ref())?;

    let mut target_docs: BTreeSet<String> = BTreeSet::new();
    if let Some(ref f) = doc_filter {
        for did in f {
            if docs_by_id.contains_key(did.as_str()) {
                target_docs.insert(did.clone());
            } else {
                errors.push(format!(
                    "requested doc {did:?} not found in {}",
                    args.index.display()
                ));
            }
        }
    } else {
        for (_, row) in &rows {
            target_docs.insert(row.doc.clone());
        }
    }

    let mut by_doc: HashMap<&str, Vec<(usize, &DecisionRow)>> = HashMap::new();
    for (ln, row) in &rows {
        by_doc.entry(row.doc.as_str()).or_default().push((*ln, row));
    }

    for did in &target_docs {
        let doc_idx = docs_by_id[did.as_str()];
        let loaded = load_doc(
            &doc_idx.corpus_path,
            doc_idx.units_file.as_deref(),
            args.corpus_root.as_deref(),
            &args.index,
        )?;
        let doc_rows = by_doc.get(did.as_str()).map(Vec::as_slice).unwrap_or(&[]);
        errors.extend(validate_doc(doc_idx, &loaded, doc_rows));
    }

    if errors.is_empty() {
        println!("VALID: {} (0 errors)", args.decisions.display());
        return Ok(true);
    }
    for e in errors.iter().take(50) {
        eprintln!("ERROR: {e}");
    }
    if errors.len() > 50 {
        eprintln!("... and {} more errors", errors.len() - 50);
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AuthorityEntry, CandidateEntry};

    fn sample_doc_and_index() -> (DocIndex, LoadedDoc) {
        let text = "Intro Brown v. Board, 347 U.S. 483. Next Id. And later Smith.".to_owned();
        let auth_s = text.find("347 U.S. 483").unwrap();
        let auth_e = auth_s + "347 U.S. 483".len();
        let cand_s = text.find("Id.").unwrap();
        let cand_e = cand_s + "Id.".len();
        let doc_idx = DocIndex {
            id: "doc1".to_owned(),
            corpus_path: "unused.txt".to_owned(),
            units_file: None,
            bucket: "b".to_owned(),
            era: "e".to_owned(),
            reporter: "r".to_owned(),
            jurisdiction: "us".to_owned(),
            style: "bluebook".to_owned(),
            authorities: vec![AuthorityEntry {
                aid: "A1".to_owned(),
                core_start: auth_s,
                core_end: auth_e,
                start: auth_s,
                end: auth_e,
                text: "347 U.S. 483".to_owned(),
            }],
            candidates: vec![CandidateEntry {
                cid: "C1".to_owned(),
                form: "ibid".to_owned(),
                tag: "REVIEW".to_owned(),
                start: cand_s,
                end: cand_e,
                full_start: cand_s,
                full_end: cand_e,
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
            text: CharText::new(text),
            notes: Vec::new(),
            unit_spans: Vec::new(),
        };
        (doc_idx, loaded)
    }

    #[test]
    fn validate_doc_accepts_clean_and_rejects_bad_decisions() {
        let (doc_idx, loaded) = sample_doc_and_index();
        let ok_row = DecisionRow {
            doc: "doc1".to_owned(),
            cid: Some("C1".to_owned()),
            action: "keep".to_owned(),
            form: Some("ibid".to_owned()),
            target_aid: Some("A1".to_owned()),
            ..Default::default()
        };
        assert!(validate_doc(&doc_idx, &loaded, &[(1, &ok_row)]).is_empty());

        // Missing candidate C1 -> error
        assert!(!validate_doc(&doc_idx, &loaded, &[]).is_empty());

        // Skipped target_aid -> error
        let skip_a1 = DecisionRow {
            doc: "doc1".to_owned(),
            aid: Some("A1".to_owned()),
            action: "skip".to_owned(),
            ..Default::default()
        };
        assert!(!validate_doc(&doc_idx, &loaded, &[(1, &skip_a1), (2, &ok_row)]).is_empty());

        // Forward recall target in same unit -> error
        let recall_s = loaded.text.text.find("347").unwrap();
        let fwd_row = DecisionRow {
            doc: "doc1".to_owned(),
            action: "keep".to_owned(),
            form: Some("short".to_owned()),
            start: Some(0),
            end: Some(5),
            target_quote: Some("Smith".to_owned()),
            ..Default::default()
        };
        let _ = recall_s;
        assert!(!validate_doc(&doc_idx, &loaded, &[(1, &ok_row), (2, &fwd_row)]).is_empty());

        // deny_unknown_fields rejects extra keys
        assert!(serde_json::from_str::<DecisionRow>(
            r#"{"doc":"doc1","cid":"C1","action":"skip","bogus":1}"#
        )
        .is_err());
    }
}
