//! Clean token/enclosure-based note splitter over `&DocScan` + `&ParseOutput`.
//!
//! Splits footnotes into source clauses at top-level semicolons and sentence boundaries
//! (never splitting inside a citation span, parentheses, brackets, or quotes) and records
//! explicit short-form definitions + anchor spans without running any regexes or re-invoking `find`.

use crate::model::{Authority, NoteRange};
use crate::source::{SourceFields, SourcePart};
use crate::text::{contains_any_ascii_ci, contains_ascii_ci, ends_ascii_ci, matches_ascii_ci, starts_ascii_ci, strip_prefix_ascii_ci};
use crate::v2::ir::{ByteSpan, CiteKind, ParsedCite, RefCite, SecCite};
use crate::v2::lex::{tok_flags, DocScan, TokKind};
use crate::v2::link::norm::{is_non_leg_wrapper_title, is_sentence_abbrev};

/// Zero-alloc internal representation of one clause/source part inside a footnote.
#[derive(Clone, Copy, Debug)]
pub struct SourcePartSpan {
    pub note_idx: u32, pub span: ByteSpan, pub first_cite: Option<u32>, pub explicit_short: Option<ByteSpan>,
    pub url_span: Option<ByteSpan>, pub is_reference_only: bool, pub is_prose_only: bool, pub authority: Option<Authority>,
}

#[inline] fn has_cite_contained(nc: &[ParsedCite], lo: usize, hi: usize) -> bool {
    nc[nc.partition_point(|c| (c.span.start as usize) < lo)..].iter().take_while(|c| (c.span.start as usize) < hi).any(|c| (c.span.end as usize) <= hi)
}
#[inline] fn has_cite_starting_in(nc: &[ParsedCite], lo: usize, hi: usize) -> bool {
    nc.get(nc.partition_point(|c| (c.span.start as usize) < lo)).is_some_and(|c| (c.span.start as usize) < hi)
}
#[inline] fn is_sent_dot(scan: &DocScan<'_>, i: usize, s: usize, e: usize) -> bool {
    let toks = &scan.tokens;
    toks[i].kind == TokKind::Dot && i + 1 < e && toks[i + 1].has(tok_flags::SPACE_BEFORE)
        && !(i > s && toks[i - 1].kind == TokKind::Word && is_sentence_abbrev(toks[i - 1].slice(scan.text)))
}
#[inline] fn scan_sentence_end(scan: &DocScan<'_>, from: usize, end: usize, ne: usize) -> usize {
    let (toks, mut kd) = (&scan.tokens, 0i32);
    for (k, tk) in toks.iter().enumerate().take(end).skip(from) {
        match tk.kind {
            TokKind::LParen | TokKind::LBracket | TokKind::QuoteOpen => kd += 1,
            TokKind::RParen | TokKind::RBracket | TokKind::QuoteClose => kd = (kd - 1).max(0),
            TokKind::Semi if kd == 0 => return tk.start as usize,
            TokKind::Dot if kd == 0 && is_sent_dot(scan, k, from, end) => return tk.end(),
            _ => {}
        }
    }
    ne
}

/// Split all footnotes into compact [`SourcePartSpan`]s in one O(T) token pass.
pub fn split_note_parts(scan: &DocScan<'_>, notes: &[NoteRange], cites: &[ParsedCite], out: &mut Vec<SourcePartSpan>) {
    out.clear();
    if notes.is_empty() { return; }
    let (toks, mut cite_cursor) = (&scan.tokens, 0usize);
    for (note_idx, note) in notes.iter().enumerate() {
        let (ns, ne) = (note.start.min(scan.text.len()), note.end.min(scan.text.len()));
        if ns >= ne { continue; }
        while cite_cursor < cites.len() && (cites[cite_cursor].full_span.end as usize) <= ns { cite_cursor += 1; }
        let mut c_end = cite_cursor;
        while c_end < cites.len() && (cites[c_end].full_span.start as usize) < ne { c_end += 1; }
        let note_cites = &cites[cite_cursor..c_end];

        // Skip leading footnote number (`1 `, `1. `) ONLY if it is NOT the volume/year of a citation at note start.
        let (mut start_tok, end_tok) = (scan.tok_at_or_after(ns), scan.tok_at_or_after(ne));
        if start_tok < end_tok && toks[start_tok].kind == TokKind::Number && toks[start_tok].len <= 4 {
            let num_start = toks[start_tok].start;
            let starts_cite = note_cites.first().is_some_and(|c| c.full_span.start <= num_start && num_start < c.full_span.end);
            if !starts_cite && (note.number == u32::MAX || toks[start_tok].slice(scan.text).parse::<u32>().ok() == Some(note.number)) {
                let next = start_tok + 1 + usize::from(start_tok + 1 < end_tok && toks[start_tok + 1].kind == TokKind::Dot && !toks[start_tok + 1].has(tok_flags::SPACE_BEFORE));
                if next < end_tok { start_tok = next; }
            }
        }

        let (mut part_start, mut pd, mut bd, mut qd) = (if start_tok < end_tok { toks[start_tok].start as usize } else { ns }, 0i32, 0i32, 0i32);
        let (mut po, mut pc, mut cp) = (0usize, 0usize, 0usize);
        let mut emit = |s: usize, e: usize| emit_with_subsplits(scan, note_idx as u32, s, e, cite_cursor, note_cites, out);
        for i in start_tok..end_tok {
            let (t, ts) = (toks[i], toks[i].start as usize);
            while cp < note_cites.len() && (note_cites[cp].full_span.end as usize) <= ts { cp += 1; }
            let in_cite = note_cites.get(cp).is_some_and(|c| (c.full_span.start as usize) <= ts && ts < (c.full_span.end as usize));
            let depth = pd + bd + qd;
            match t.kind {
                TokKind::LParen => { if pd == 0 { po = ts; pc = scan.matching_close(i).map_or(ne, |cl| toks[cl].end().min(ne)); } pd += 1; }
                TokKind::RParen => pd = (pd - 1).max(0), TokKind::LBracket => bd += 1, TokKind::RBracket => bd = (bd - 1).max(0),
                TokKind::QuoteOpen => qd += 1, TokKind::QuoteClose => qd = (qd - 1).max(0),
                TokKind::Semi if !in_cite && (depth == 0 || (pd == 1 && bd == 0 && qd == 0 && has_cite_contained(note_cites, po, ts) && has_cite_contained(note_cites, ts + 1, pc))) => {
                    emit(part_start, ts); part_start = toks.get(i + 1).map_or(ne, |nx| nx.start as usize);
                }
                TokKind::Comma if depth == 0 && !in_cite && i + 2 < end_tok => {
                    let nx = toks[i + 1];
                    if nx.kind == TokKind::Word && matches_ascii_ci(nx.slice(scan.text), &["see", "cf", "contra", "compare", "citing", "quoting"]) {
                        let mut a = scan.skip_dot(i + 2);
                        if a < end_tok && scan.is_word_any(a, &["also", "e", "eg", "generally"]) { a = scan.skip_dot(a + 1); }
                        if a < end_tok && scan.is_cap(a) && ts > part_start && (has_cite_contained(note_cites, part_start, ts) || scan.text[part_start..ts].bytes().any(|b| b.is_ascii_digit())) {
                            emit(part_start, ts); part_start = nx.start as usize;
                        }
                    }
                }
                TokKind::Dot if depth == 0 && i + 1 < end_tok && toks[i + 1].has(tok_flags::SPACE_BEFORE)
                    && (!in_cite || note_cites.get(cp).is_some_and(|c| matches!(c.kind, CiteKind::Ref(RefCite::Ibid)) && (c.full_span.end as usize) == t.end())) =>
                {
                    let prev_abbrev = i > start_tok && toks[i - 1].kind == TokKind::Word && is_sentence_abbrev(toks[i - 1].slice(scan.text));
                    let split_ibid = !prev_abbrev && scan.is_cap(i + 1) && i > start_tok && scan.is_word_any(i - 1, &["ibid", "id"])
                        && (scan.is_word_ci(i + 1, "cf") || (scan.is_word_ci(i + 1, "see") && scan.is_word_ci(i + 2, "also")));
                    if (!in_cite && !prev_abbrev && scan.is_cap(i + 1)) || split_ibid {
                        let (cut_end, next_start) = (t.end(), toks[i + 1].start as usize);
                        let left_ok = has_cite_contained(note_cites, part_start, cut_end) || (note_cites.is_empty() && scan.text[part_start..cut_end].bytes().any(|b| b.is_ascii_digit()));
                        let next_sent_end = scan_sentence_end(scan, i + 1, end_tok, ne);
                        let right_sig = matches_ascii_ci(toks[i + 1].slice(scan.text), &["see", "cf", "compare", "contra", "accord", "citing", "quoting", "voir"]);
                        let (right_cite, rslice) = (has_cite_starting_in(note_cites, next_start, next_sent_end), &scan.text[next_start..next_sent_end]);
                        let xref = !right_cite && right_sig && (contains_any_ascii_ci(rslice, &[b" below", b" infra"]) || (contains_ascii_ci(rslice, b" part ") && !rslice.as_bytes().windows(4).any(crate::text::is_year_bytes)));
                        if left_ok && !xref && (right_sig || right_cite || rslice.bytes().any(|b| b.is_ascii_digit())) { emit(part_start, cut_end); part_start = next_start; }
                    }
                }
                _ => {}
            }
        }
        if part_start < ne { emit(part_start, ne); }
    }
}

/// Split `raw_start..raw_end` at `, `, `, and `, or `, as added by ` between distinct styled cites.
fn emit_with_subsplits(scan: &DocScan<'_>, note_idx: u32, raw_start: usize, raw_end: usize, base: usize, note_cites: &[ParsedCite], out: &mut Vec<SourcePartSpan>) {
    let (mut cur, mut prev_end) = (raw_start, None);
    for c in note_cites {
        let (cfs, cfe) = (c.full_span.start as usize, c.full_span.end as usize);
        if cfs < raw_start || cfe > raw_end { continue; }
        if let Some(pe) = prev_end.filter(|&pe| c.style.is_some() && cfs >= pe) {
            let gap = &scan.text[pe..cfs];
            let split_at = if gap.trim() == "," { gap.find(',').map(|p| pe + p + 1) } else {
                let cp = gap.rfind(',');
                matches_ascii_ci(cp.map_or(gap, |p| &gap[p + 1..]).trim(), &["and", "et", "or", "as added by", "as amended by", "as enacted by", "as replaced by", "as repealed by", "see", "see also", "cf", "cf.", "compare", "contra"])
                    .then(|| cp.map_or(pe + gap.len() - gap.trim_start().len(), |p| pe + p + 1))
            };
            if let Some(cut) = split_at.filter(|&cut| cut > cur && cut < raw_end) { push_trimmed_part(scan, note_idx, cur, cut, base, note_cites, out); cur = cut; }
        }
        prev_end = Some(cfe);
    }
    if cur < raw_end { push_trimmed_part(scan, note_idx, cur, raw_end, base, note_cites, out); }
}

fn push_trimmed_part(scan: &DocScan<'_>, note_idx: u32, raw_start: usize, raw_end: usize, base_cite_idx: usize, note_cites: &[ParsedCite], out: &mut Vec<SourcePartSpan>) {
    let slice = &scan.text[raw_start..raw_end];
    let lead = slice.len() - slice.trim_start().len();
    let trimmed = slice[lead..].trim_end();
    if trimmed.is_empty() { return; }
    let (s, e) = (raw_start + lead, raw_start + lead + trimmed.len());
    let (mut first_cite, mut first_ref_start, mut explicit_short, mut url_span, mut authority) = (None, None, None, None, None);
    let (mut has_full, mut has_ref) = (false, false);

    for (off, c) in note_cites.iter().enumerate() {
        let cs = c.span.start as usize;
        if cs < s || cs >= e { continue; }
        if first_cite.is_none() && !is_embedded_in_title(scan.text, s, e, c) { first_cite = Some((base_cite_idx + off) as u32); }
        match c.kind {
            CiteKind::Ref(_) => { has_ref = true; first_ref_start.get_or_insert(cs); }
            _ => { has_full = true; authority.get_or_insert_with(|| c.kind.authority()); }
        }
        if explicit_short.is_none() { explicit_short = c.explicit_short; }
        if url_span.is_none() { url_span = c.url_span; }
    }
    if explicit_short.is_none() { explicit_short = find_part_defined_short(scan.text, s, e); }

    let has_indep_prefix = first_ref_start.is_some_and(|rs| {
        let pre = scan.text[s..rs].trim();
        pre.len() >= 24 && (pre.contains(['"', '\u{201c}', '\u{2018}', '\''])
            || contains_any_ascii_ci(pre, &[b" in ", b" dans ", b"(ed", b"(dir", b"introduction to ", b"cited in", b"quoted in", b"noted by"]))
    });
    let tiny_loc = !has_full && explicit_short.is_none() && url_span.is_none() && trimmed.len() <= 16
        && trimmed.bytes().any(|b| b.is_ascii_digit())
        && starts_ascii_ci(trimmed, &["para ", "para.", "pa ra ", "paras ", "at ", "p.", "p ", "pp.", "pp ", "see n", "see fn", "see note", "n.", "n ", "fn.", "fn ", "note "]);
    let is_reference_only = tiny_loc || (has_ref && !has_full && explicit_short.is_none() && url_span.is_none() && !has_indep_prefix);
    let is_prose_only = first_cite.is_none() && explicit_short.is_none() && url_span.is_none() && !trimmed.bytes().any(|b| b.is_ascii_digit());
    out.push(SourcePartSpan { note_idx, span: ByteSpan::new(s, e), first_cite, explicit_short, url_span, is_reference_only, is_prose_only, authority });
}

/// Do not let a statute/case/parenthetical book imprint embedded deep inside an authored chapter,
/// quoted title, or wrapper report/handbook/factum hijack later `Ibid`/`supra` references.
fn is_embedded_in_title(text: &str, s: usize, e: usize, c: &ParsedCite) -> bool {
    let (pre, is_ref) = (text[s..c.span.start as usize].trim(), matches!(c.kind, CiteKind::Ref(_)));
    let (is_book, is_chapter) = match c.kind { CiteKind::Sec(SecCite::Book { chapter, .. }) => (true, chapter), _ => (false, false) };
    let (style_deep, no_semi) = (c.style.is_none_or(|st| (st.start as usize) > s + 24), !pre.contains(';'));
    let (pre_in, pre_ed, pre_q) = (contains_any_ascii_ci(pre, &[b" in ", b" dans "]), contains_any_ascii_ci(pre, &[b"(ed", b" eds", b" ed.", b"(dir"]), pre.contains(['"', '\u{201c}', '\u{2018}', '\'']));
    if (is_book && (is_chapter || (pre.len() >= 24 && no_semi && (
        (pre_q && (pre.contains("’, ") || pre.contains("', ") || pre.contains("”, ") || pre.contains("\", ")))
        || (contains_any_ascii_ci(c.span.slice(text), &[b" eds", b" ed.", b"(ed"]) && pre_in)
        || (pre_q && pre_in && pre_ed) || (style_deep && (pre_in || pre_ed))
    )))) || (!is_ref && !is_book && pre.len() >= 24 && no_semi && pre_q && pre_in && (pre_ed || contains_ascii_ci(pre, b"foreword"))) { return true; }
    if !is_ref && pre.len() >= 12 && no_semi {
        let pb = pre.as_bytes();
        let close_curly = pre.match_indices(['\u{2019}', '\u{201d}']).filter(|&(idx, q)| q == "\u{201d}" || !(idx > 0 && pb[idx - 1].is_ascii_alphanumeric() && pb.get(idx + q.len()).is_some_and(u8::is_ascii_alphanumeric))).count();
        if pre.matches(['\u{2018}', '\u{201c}']).count() > close_curly || pre.matches('"').count() % 2 == 1 { return true; }
    }
    let post = text.get((c.full_span.end as usize)..e).unwrap_or("");
    if !is_ref && !post.contains(';') && contains_any_ascii_ci(post, &[b"advisory committee", b"commentary"]) { return true; }
    if is_ref || !no_semi { return false; }
    if pre.len() >= 14 && (is_non_leg_wrapper_title(pre) || contains_any_ascii_ci(pre, &[b"explanatory notes", b"guidance on", b"advisory committee", b"foreword", b"factum of", b"memorandum of", b"handbook on", b"legal advice"])) { return true; }
    style_deep && pre.len() >= 28 && (contains_any_ascii_ci(pre, &[b"handbook", b"reference paper", b"report of", b"submission of", b"guidelines on"]) || ends_ascii_ci(pre, &["under the", "pursuant to the", "on the", "of the", "under"]))
}

/// Zero-regex scan for `(hereafter, "X")` / `[hereinafter X]` inside a note clause `[start..end)`.
pub fn find_part_defined_short(text: &str, start: usize, end: usize) -> Option<ByteSpan> {
    let bytes = &text.as_bytes()[start..end];
    let mut i = bytes.len();
    while i > 0 {
        i -= 1;
        if matches!(bytes[i], b'(' | b'[') {
            let Some(rel_close) = bytes[i + 1..].iter().position(|&b| b == if bytes[i] == b'(' { b')' } else { b']' }) else { continue };
            let inner = text[start + i + 1..start + i + 1 + rel_close].trim();
            let short = crate::text::defined_short_form(inner).or_else(|| {
                let body = strip_prefix_ascii_ci(inner, "shortened to")?.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ':' | ';'));
                let body = strip_prefix_ascii_ci(body, "as ").or_else(|| strip_prefix_ascii_ci(body, "the ")).unwrap_or(body);
                Some(body.trim().trim_matches(|c: char| matches!(c, '"' | '\'' | '“' | '”' | '‘' | '’' | '«' | '»' | '.')).trim())
            });
            if let Some(clean) = short.filter(|s| (2..=80).contains(&s.len())) {
                let ptr_off = clean.as_ptr() as usize - text.as_ptr() as usize;
                return Some(ByteSpan::new(ptr_off, ptr_off + clean.len()));
            }
        }
    }
    None
}

/// Project compact [`SourcePartSpan`]s to public [`SourcePart`] DTOs only when callers request `sourceParts`.
pub fn project_source_parts(text: &str, parts: &[SourcePartSpan], priority: &[String]) -> Vec<SourcePart> {
    parts.iter().map(|p| {
        let anchor_tag = if p.is_reference_only { "reference" } else {
            match p.authority {
                Some(Authority::Case) => "case", Some(a) if a.is_legislation() => "statute",
                Some(Authority::Journal) => "journal", Some(Authority::Book | Authority::BookChapter) => "book",
                Some(Authority::Webpage) => "url", _ => "document",
            }
        };
        let mut fields = SourceFields::default();
        if let Some(es) = p.explicit_short { fields.short_form = es.slice(text).to_owned(); }
        SourcePart { start: p.span.start as usize, end: p.span.end as usize, text: p.span.slice(text).to_owned(), anchors: vec![anchor_tag.to_owned()], resolved_url: p.url_span.map(|u| u.slice(text).to_owned()), jurisdiction_priority: priority.to_vec(), anchor_spans: Vec::new(), fields }
    }).collect()
}
