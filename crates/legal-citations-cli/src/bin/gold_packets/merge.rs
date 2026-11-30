use super::{
    load_doc, overlap_len, read_jsonl, CharText, DecisionRow, DocIndex, GoldRow, LoadedDoc,
    PacketIndexFile, SpanRef, TargetSpan,
};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

fn find_quote_before(doc: &CharText, limit_char: usize, needle: &str) -> Result<SpanRef, String> {
    if needle.is_empty() {
        return Err("empty target_quote".to_owned());
    }
    let limit_byte = doc.char_bytes[limit_char.min(doc.char_len())];
    let byte_start = doc.text[..limit_byte]
        .rfind(needle)
        .ok_or_else(|| format!("target_quote {needle:?} not found before char {limit_char}"))?;
    let start = doc.byte_to_char(byte_start);
    let end = doc.byte_to_char(byte_start + needle.len());
    Ok(SpanRef {
        start,
        end,
        text: needle.to_owned(),
    })
}

pub(super) fn trim_span_by_quote(
    doc: &CharText,
    orig_start: usize,
    orig_end: usize,
    orig_text: &str,
    span_quote: Option<&str>,
) -> Result<(usize, usize, String), String> {
    let Some(quote) = span_quote else {
        return Ok((orig_start, orig_end, orig_text.to_owned()));
    };
    let frag = doc.slice(orig_start, orig_end).unwrap_or(orig_text);
    if let Some(rel_byte) = frag.find(quote) {
        let frag_byte_start = doc.char_bytes[orig_start];
        let s = doc.byte_to_char(frag_byte_start + rel_byte);
        let e = doc.byte_to_char(frag_byte_start + rel_byte + quote.len());
        return Ok((s, e, quote.to_owned()));
    }
    // Fall back to searching nearby (+/- 128 chars) if a clipped boundary expanded or trimmed outside
    let lo = orig_start.saturating_sub(128);
    let hi = (orig_end + 128).min(doc.char_len());
    let wide = doc.slice(lo, hi).ok_or_else(|| "span_quote out of range".to_owned())?;
    let rel_byte = wide
        .find(quote)
        .ok_or_else(|| format!("span_quote {quote:?} not found near {orig_start}..{orig_end}"))?;
    let wide_byte = doc.char_bytes[lo];
    let s = doc.byte_to_char(wide_byte + rel_byte);
    let e = doc.byte_to_char(wide_byte + rel_byte + quote.len());
    Ok((s, e, quote.to_owned()))
}

pub(super) fn find_span_by_quote(
    doc: &CharText,
    doc_id: &str,
    span_quote: &str,
    context_quote: Option<&str>,
) -> Result<(usize, usize, String), String> {
    if span_quote.is_empty() {
        return Err(format!("{doc_id}: empty span_quote"));
    }
    let matches: Vec<(usize, usize)> = doc
        .text
        .match_indices(span_quote)
        .map(|(b, _)| (doc.byte_to_char(b), doc.byte_to_char(b + span_quote.len())))
        .collect();
    if matches.is_empty() {
        return Err(format!("{doc_id}: span_quote {span_quote:?} not found in document"));
    }
    if matches.len() == 1 {
        return Ok((matches[0].0, matches[0].1, span_quote.to_owned()));
    }
    if let Some(ctx) = context_quote.filter(|c| !c.is_empty()) {
        let mut ctx_locs = doc.text.match_indices(ctx);
        if let Some((ctx_byte, _)) = ctx_locs.next() {
            if ctx_locs.next().is_some() {
                return Err(format!("{doc_id}: context_quote {ctx:?} is not unique in document"));
            }
            let ctx_start = doc.byte_to_char(ctx_byte);
            let ctx_end = doc.byte_to_char(ctx_byte + ctx.len());
            let mut inside: Vec<(usize, usize)> = matches
                .iter()
                .copied()
                .filter(|&(s, e)| overlap_len(s, e, ctx_start, ctx_end) > 0)
                .collect();
            if inside.is_empty() {
                inside = matches
                    .iter()
                    .copied()
                    .filter(|&(s, e)| {
                        overlap_len(
                            s,
                            e,
                            ctx_start.saturating_sub(16),
                            (ctx_end + 16).min(doc.char_len()),
                        ) > 0
                    })
                    .collect();
            }
            if inside.len() > 1 {
                return Err(format!(
                    "{doc_id}: span_quote {span_quote:?} appears multiple times inside context_quote"
                ));
            }
            if let Some(&(s, e)) = inside.first() {
                return Ok((s, e, span_quote.to_owned()));
            }
        }
    }
    Err(format!(
        "{doc_id}: span_quote {span_quote:?} matched {} locations and context_quote did not uniquely disambiguate it",
        matches.len()
    ))
}

fn trim_ws_span(start: usize, end: usize, text: String) -> (usize, usize, String) {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.len() == text.len() {
        return (start, end, text);
    }
    let lead_bytes = text.len() - text.trim_start().len();
    let trail_bytes = text.len() - text.trim_end().len();
    let lead_chars = text[..lead_bytes].chars().count();
    let trail_chars = text[text.len() - trail_bytes..].chars().count();
    (
        start + lead_chars,
        end.saturating_sub(trail_chars),
        trimmed.to_owned(),
    )
}

pub(super) fn resolve_alt_targets(
    doc_idx: &DocIndex,
    loaded: &LoadedDoc,
    aids: &[String],
) -> Result<Vec<TargetSpan>, String> {
    let mut out = Vec::with_capacity(aids.len());
    for aid in aids {
        let auth = doc_idx
            .authorities
            .iter()
            .find(|a| &a.aid == aid)
            .ok_or_else(|| format!("{}: unknown alt_target_aid {aid:?}", doc_idx.id))?;
        let (s, e, text) = trim_ws_span(auth.start, auth.end, auth.text.clone());
        out.push(TargetSpan {
            unit: loaded.unit_of(s),
            note_id: None,
            start: s,
            end: e,
            text,
        });
    }
    Ok(out)
}

pub(super) fn resolve_target_from_decision(
    doc_idx: &DocIndex,
    loaded: &LoadedDoc,
    cand_start: usize,
    decision: &DecisionRow,
) -> Result<SpanRef, String> {
    if let Some(aid) = &decision.target_aid {
        let auth = doc_idx
            .authorities
            .iter()
            .find(|a| &a.aid == aid)
            .ok_or_else(|| format!("{}: unknown target_aid {aid:?}", doc_idx.id))?;
        return Ok(SpanRef {
            start: auth.start,
            end: auth.end,
            text: auth.text.clone(),
        });
    }
    if let Some(quote) = &decision.target_quote {
        if let Ok(found) = find_quote_before(&loaded.text, cand_start, quote) {
            return Ok(found);
        }
        if !loaded.notes.is_empty() {
            if let Some(b) = loaded.text.text.find(quote.as_str()) {
                let s = loaded.text.byte_to_char(b);
                let e = loaded.text.byte_to_char(b + quote.len());
                if loaded.unit_of(s) != loaded.unit_of(cand_start) {
                    return Ok(SpanRef {
                        start: s,
                        end: e,
                        text: quote.clone(),
                    });
                }
            }
        }
        return find_quote_before(&loaded.text, cand_start, quote);
    }
    Err(format!(
        "{} {:?}: action=keep requires target_aid or target_quote",
        doc_idx.id, decision.cid
    ))
}

struct GoldRowInput {
    form: String,
    start: usize,
    end: usize,
    full_start: usize,
    full_end: usize,
    text: String,
    scored: bool,
    target: Option<SpanRef>,
    alt_targets: Vec<TargetSpan>,
}

fn make_gold_row(doc_idx: &DocIndex, loaded: &LoadedDoc, row: GoldRowInput) -> GoldRow {
    let (s, e, text) = trim_ws_span(row.start, row.end, row.text);
    let full_start = if row.full_start == row.start { s } else { row.full_start };
    let full_end = if row.full_end == row.end { e } else { row.full_end };
    GoldRow {
        doc: doc_idx.id.clone(),
        bucket: doc_idx.bucket.clone(),
        era: doc_idx.era.clone(),
        reporter: doc_idx.reporter.clone(),
        jurisdiction: doc_idx.jurisdiction.clone(),
        style: doc_idx.style.clone(),
        form: row.form,
        unit: loaded.unit_of(s),
        note_id: None,
        start: s,
        end: e,
        full_start: Some(full_start),
        full_end: Some(full_end),
        text,
        scored: row.scored,
        target: row.target.map(|t| {
            let (ts, te, ttext) = trim_ws_span(t.start, t.end, t.text);
            TargetSpan {
                unit: loaded.unit_of(ts),
                note_id: None,
                start: ts,
                end: te,
                text: ttext,
            }
        }),
        alt_targets: row.alt_targets,
    }
}

pub(super) fn run(args: super::MergeArgs) -> Result<bool, String> {
    let index_path: &Path = &args.index;
    let decisions_path: &Path = &args.decisions;
    let out_path: &Path = &args.out;
    let corpus_root = args.corpus_root.as_deref();
    let include_fulls = args.include_fulls;
    let raw_index = fs::read_to_string(index_path)
        .map_err(|e| format!("read {}: {e}", index_path.display()))?;
    let index: PacketIndexFile = serde_json::from_str(&raw_index)
        .map_err(|e| format!("parse {}: {e}", index_path.display()))?;

    let decisions: Vec<DecisionRow> = read_jsonl(decisions_path)?;
    let mut dec_by_key: HashMap<(String, String), DecisionRow> = HashMap::new();
    let mut aid_by_key: HashMap<(String, String), DecisionRow> = HashMap::new();
    let mut extra_by_doc: HashMap<String, Vec<DecisionRow>> = HashMap::new();
    for d in decisions {
        if let Some(cid) = d.cid.clone().filter(|c| !c.is_empty()) {
            dec_by_key.insert((d.doc.clone(), cid), d);
        } else if let Some(aid) = d.aid.clone().filter(|a| !a.is_empty()) {
            aid_by_key.insert((d.doc.clone(), aid), d);
        } else {
            extra_by_doc.entry(d.doc.clone()).or_default().push(d);
        }
    }

    let mut out_rows: Vec<GoldRow> = Vec::new();
    let mut missing_review = 0usize;

    for doc_idx in &index.docs {
        let loaded = load_doc(
            &doc_idx.corpus_path,
            doc_idx.units_file.as_deref(),
            corpus_root,
            index_path,
        )?;
        let doc_text = &loaded.text;
        let mut doc_rows: Vec<GoldRow> = Vec::new();
        let mut seen_spans: HashSet<(usize, usize)> = HashSet::new();

        if include_fulls {
            for auth in &doc_idx.authorities {
                if let Some(dec) = aid_by_key.get(&(doc_idx.id.clone(), auth.aid.clone())) {
                    if dec.action == "skip" {
                        continue;
                    }
                    let (s, e, txt) = trim_span_by_quote(
                        doc_text,
                        auth.start,
                        auth.end,
                        &auth.text,
                        dec.span_quote.as_deref(),
                    )?;
                    let form = dec.form.clone().unwrap_or_else(|| "full".to_owned());
                    let is_full = form == "full";
                    let scored = !is_full && dec.action == "keep";
                    let target = if scored {
                        Some(resolve_target_from_decision(doc_idx, &loaded, s, dec)?)
                    } else {
                        None
                    };
                    let alts = if scored {
                        resolve_alt_targets(doc_idx, &loaded, &dec.alt_target_aids)?
                    } else {
                        Vec::new()
                    };
                    if seen_spans.insert((s, e)) {
                        doc_rows.push(make_gold_row(doc_idx, &loaded, GoldRowInput {
                            form,
                            start: s,
                            end: e,
                            full_start: s,
                            full_end: e,
                            text: txt,
                            scored,
                            target,
                            alt_targets: alts,
                        }));
                    }
                } else if seen_spans.insert((auth.start, auth.end)) {
                    doc_rows.push(make_gold_row(doc_idx, &loaded, GoldRowInput {
                        form: "full".to_owned(),
                        start: auth.start,
                        end: auth.end,
                        full_start: auth.start,
                        full_end: auth.end,
                        text: auth.text.clone(),
                        scored: false,
                        target: None,
                        alt_targets: Vec::new(),
                    }));
                }
            }
        }

        for aa in &doc_idx.auto_accepts {
            if let Some(cid) = &aa.cid {
                if let Some(dec) = dec_by_key.get(&(doc_idx.id.clone(), cid.clone())) {
                    if dec.action == "skip" {
                        continue;
                    }
                    let (s, e, txt) = trim_span_by_quote(
                        doc_text,
                        aa.start,
                        aa.end,
                        &aa.text,
                        dec.span_quote.as_deref(),
                    )?;
                    let form = dec.form.clone().unwrap_or_else(|| aa.form.clone());
                    let is_full = form == "full";
                    let scored = !is_full && dec.action != "unscored";
                    let target = if !scored {
                        None
                    } else if dec.target_aid.is_some() || dec.target_quote.is_some() {
                        Some(resolve_target_from_decision(doc_idx, &loaded, s, dec)?)
                    } else {
                        Some(aa.target.clone())
                    };
                    let alts = if scored {
                        resolve_alt_targets(doc_idx, &loaded, &dec.alt_target_aids)?
                    } else {
                        Vec::new()
                    };
                    if seen_spans.insert((s, e)) {
                        doc_rows.push(make_gold_row(doc_idx, &loaded, GoldRowInput {
                            form,
                            start: s,
                            end: e,
                            full_start: s.min(aa.full_start),
                            full_end: e.max(aa.full_end),
                            text: txt,
                            scored,
                            target,
                            alt_targets: alts,
                        }));
                    }
                    continue;
                }
            }
            if seen_spans.insert((aa.start, aa.end)) {
                doc_rows.push(make_gold_row(doc_idx, &loaded, GoldRowInput {
                    form: aa.form.clone(),
                    start: aa.start,
                    end: aa.end,
                    full_start: aa.full_start,
                    full_end: aa.full_end,
                    text: aa.text.clone(),
                    scored: true,
                    target: Some(aa.target.clone()),
                    alt_targets: Vec::new(),
                }));
            }
        }

        for cand in &doc_idx.candidates {
            if cand.auto_accepted {
                continue;
            }
            let Some(dec) = dec_by_key.get(&(doc_idx.id.clone(), cand.cid.clone())) else {
                missing_review += 1;
                continue;
            };
            match dec.action.as_str() {
                "skip" => continue,
                "unscored" | "keep" => {
                    let (s, e, txt) = trim_span_by_quote(
                        doc_text,
                        cand.start,
                        cand.end,
                        &cand.text,
                        dec.span_quote.as_deref(),
                    )?;
                    let form = dec.form.clone().unwrap_or_else(|| cand.form.clone());
                    let scored = form != "full" && dec.action == "keep";
                    let target = if scored {
                        Some(resolve_target_from_decision(doc_idx, &loaded, s, dec)?)
                    } else {
                        None
                    };
                    let alts = if scored {
                        resolve_alt_targets(doc_idx, &loaded, &dec.alt_target_aids)?
                    } else {
                        Vec::new()
                    };
                    if seen_spans.insert((s, e)) {
                        doc_rows.push(make_gold_row(doc_idx, &loaded, GoldRowInput {
                            form,
                            start: s,
                            end: e,
                            full_start: s.min(cand.full_start),
                            full_end: e.max(cand.full_end),
                            text: txt,
                            scored,
                            target,
                            alt_targets: alts,
                        }));
                    }
                }
                other => {
                    return Err(format!(
                        "{} {}: unknown action {other:?}",
                        doc_idx.id, cand.cid
                    ));
                }
            }
        }

        // Optional recall-added entries supplied without a candidate/authority id (explicit offsets OR span_quote + context_quote)
        if let Some(extras) = extra_by_doc.get(&doc_idx.id) {
            for ex in extras {
                if ex.action == "skip" {
                    continue;
                }
                let (s, e, txt) = match (ex.start, ex.end) {
                    (Some(s), Some(e)) => {
                        let txt = doc_text
                            .slice(s, e)
                            .ok_or_else(|| format!("{}: recall span {s}..{e} out of bounds", doc_idx.id))?
                            .to_owned();
                        (s, e, txt)
                    }
                    _ => {
                        let sq = ex
                            .span_quote
                            .as_deref()
                            .ok_or_else(|| format!("{}: recall decision missing start/end or span_quote", doc_idx.id))?;
                        find_span_by_quote(doc_text, &doc_idx.id, sq, ex.context_quote.as_deref())?
                    }
                };
                let form = ex
                    .form
                    .clone()
                    .ok_or_else(|| format!("{}: recall decision missing form", doc_idx.id))?;
                let scored = form != "full" && ex.action == "keep";
                let target = if scored {
                    Some(resolve_target_from_decision(doc_idx, &loaded, s, ex)?)
                } else {
                    None
                };
                let alts = if scored {
                    resolve_alt_targets(doc_idx, &loaded, &ex.alt_target_aids)?
                } else {
                    Vec::new()
                };
                if seen_spans.insert((s, e)) {
                    doc_rows.push(make_gold_row(doc_idx, &loaded, GoldRowInput {
                        form,
                        start: s,
                        end: e,
                        full_start: s,
                        full_end: e,
                        text: txt,
                        scored,
                        target,
                        alt_targets: alts,
                    }));
                }
            }
        }

        doc_rows.sort_by_key(|r| (r.start, r.end));
        doc_rows.dedup_by_key(|r| (r.start, r.end));
        out_rows.extend(doc_rows);
    }

    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
        }
    }
    let out_file =
        File::create(out_path).map_err(|e| format!("create {}: {e}", out_path.display()))?;
    let mut writer = BufWriter::new(out_file);
    let scored_count = out_rows.iter().filter(|r| r.scored).count();
    let full_count = out_rows.iter().filter(|r| r.form == "full").count();
    for r in &out_rows {
        let line = serde_json::to_string(r).map_err(|e| e.to_string())?;
        writeln!(writer, "{line}").map_err(|e| e.to_string())?;
    }
    writer.flush().map_err(|e| e.to_string())?;

    if missing_review > 0 {
        eprintln!("warning: {missing_review} review candidates had no matching decision");
    }
    println!(
        "Wrote {} rows ({} full, {} scored non-full) -> {}",
        out_rows.len(),
        full_count,
        scored_count,
        out_path.display()
    );
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_quote_before_picks_latest_prior_occurrence() {
        let doc = CharText::new("See Roe v. Wade, 410 U.S. 113. Later Roe v. Wade again; Id.".to_owned());
        let first_end = doc.text.find("Later").unwrap();
        let limit = doc.byte_to_char(doc.text.rfind("Id.").unwrap());
        let hit = find_quote_before(&doc, limit, "Roe v. Wade").unwrap();
        assert!(hit.start > doc.byte_to_char(first_end));
        assert_eq!(doc.slice(hit.start, hit.end), Some("Roe v. Wade"));
        assert!(find_quote_before(&doc, limit, "").is_err());
    }

    #[test]
    fn trim_span_by_quote_narrows_and_uses_wide_window() {
        let text = "Intro Brown v. Board of Ed., 347 U.S. 483 (1954), discussed supra.";
        let doc = CharText::new(text.to_owned());
        let orig_s = doc.byte_to_char(text.find("Intro").unwrap());
        let orig_e = doc.byte_to_char(text.find(", discussed").unwrap());
        let (s, e, q) = trim_span_by_quote(&doc, orig_s, orig_e, "", Some("347 U.S. 483")).unwrap();
        assert_eq!(q, "347 U.S. 483");
        assert_eq!(doc.slice(s, e), Some("347 U.S. 483"));

        // Falls back to nearby window when the target quote sits right outside the original span.
        let (ws, we, wq) = trim_span_by_quote(&doc, orig_s, orig_e, "", Some("supra")).unwrap();
        assert_eq!(wq, "supra");
        assert_eq!(doc.slice(ws, we), Some("supra"));
    }

    #[test]
    fn find_span_by_quote_disambiguates_with_context() {
        let text = "First note: Id. at 5. Some intervening discussion follows here. Second note: Id. at 12.";
        let doc = CharText::new(text.to_owned());
        assert!(find_span_by_quote(&doc, "doc1", "Id.", None).is_err());

        let (s, e, q) =
            find_span_by_quote(&doc, "doc1", "Id.", Some("Second note: Id. at 12.")).unwrap();
        assert_eq!(q, "Id.");
        assert_eq!(doc.slice(s, e), Some("Id."));
        assert_eq!(s, doc.byte_to_char(text.rfind("Id.").unwrap()));

        // Exact context containment wins even when an earlier match sits within 16 chars.
        let tight = "First note: Id. at 5. Second note: Id. at 12.";
        let tight_doc = CharText::new(tight.to_owned());
        let (ts, te, tq) =
            find_span_by_quote(&tight_doc, "doc1", "Id.", Some("Second note: Id. at 12.")).unwrap();
        assert_eq!(tq, "Id.");
        assert_eq!(ts, tight_doc.byte_to_char(tight.rfind("Id.").unwrap()));
        assert_eq!(tight_doc.slice(ts, te), Some("Id."));
    }

    #[test]
    fn trim_ws_span_strips_outer_whitespace_preserving_char_offsets() {
        let doc = "See \u{00a7} 1962(c) now.";
        let start = doc.find('\u{00a7}').unwrap();
        let raw = " \u{00a7} 1962(c) ";
        let char_s = doc[..start - 1].chars().count();
        let char_e = char_s + raw.chars().count();
        let (ts, te, trimmed) = trim_ws_span(char_s, char_e, raw.to_owned());
        assert_eq!(trimmed, "\u{00a7} 1962(c)");
        assert_eq!((ts, te), (char_s + 1, char_e - 1));
    }
}
