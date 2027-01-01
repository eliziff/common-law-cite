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
    pub url_span: Option<ByteSpan>, pub is_reference_only: bool, pub is_prose_only: bool,
    pub is_host_container: bool, pub authority: Option<Authority>,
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
                TokKind::Comma | TokKind::Colon if depth == 0 && !in_cite && i + 2 < end_tok => {
                    let nx = toks[i + 1];
                    let is_colon = t.kind == TokKind::Colon;
                    let ok_sig = nx.kind == TokKind::Word && if is_colon {
                        matches_ascii_ci(nx.slice(scan.text), &["see", "cf", "contra", "compare", "voir"])
                    } else {
                        matches_ascii_ci(nx.slice(scan.text), &["see", "cf", "contra", "compare", "citing", "quoting"])
                            || (matches_ascii_ci(nx.slice(scan.text), &["cited", "quoted"]) && scan.is_word_any(i + 2, &["in", "by"]))
                    };
                    if ok_sig {
                        let mut a = scan.skip_dot(i + 2);
                        if a < end_tok && scan.is_word_any(a, &["also", "e", "eg", "generally", "in", "by"]) { a = scan.skip_dot(a + 1); }
                        if a < end_tok && scan.is_cap(a) && ts > part_start && (is_colon || has_cite_contained(note_cites, part_start, ts) || scan.text[part_start..ts].bytes().any(|b| b.is_ascii_digit())) {
                            emit(part_start, ts); part_start = nx.start as usize;
                        }
                    }
                }
                TokKind::Dot if depth == 0 && i + 1 < end_tok && toks[i + 1].has(tok_flags::SPACE_BEFORE)
                    && (!in_cite || note_cites.get(cp).is_some_and(|c| matches!(c.kind, CiteKind::Ref(RefCite::Ibid)) && (c.full_span.end as usize) == t.end())) =>
                {
                    let prev_abbrev = i > start_tok && toks[i - 1].kind == TokKind::Word && is_sentence_abbrev(toks[i - 1].slice(scan.text));
                    let at_ibid_end = in_cite && note_cites.get(cp).is_some_and(|c| matches!(c.kind, CiteKind::Ref(RefCite::Ibid)) && (c.full_span.end as usize) == t.end());
                    let split_ibid = !prev_abbrev && scan.is_cap(i + 1) && (at_ibid_end || (i > start_tok && scan.is_word_any(i - 1, &["ibid", "id"])));
                    if (!in_cite && !prev_abbrev && scan.is_cap(i + 1)) || split_ibid {
                        let (cut_end, next_start) = (t.end(), toks[i + 1].start as usize);
                        let lslice = &scan.text[part_start..cut_end];
                        let has_left_cite = has_cite_contained(note_cites, part_start, cut_end);
                        let left_is_ibid = has_left_cite && note_cites.iter().any(|c| (c.span.start as usize) >= part_start && (c.full_span.end as usize) <= cut_end && matches!(c.kind, CiteKind::Ref(RefCite::Ibid)));
                        let apa_author_year = !has_left_cite && lslice.len() < 80 && lslice.trim_end().ends_with(").")
                            && !lslice.contains(['"', '\u{201c}', '\u{2018}']) && lslice.bytes().filter(|&b| b == b',').count() <= 2;
                        let left_ok = has_left_cite || (!apa_author_year && lslice.bytes().any(|b| b.is_ascii_digit()));
                        let next_sent_end = scan_sentence_end(scan, i + 1, end_tok, ne);
                        let right_sig = matches_ascii_ci(toks[i + 1].slice(scan.text), &["see", "cf", "compare", "contra", "accord", "citing", "quoting", "voir"]);
                        let (right_cite, rslice) = (has_cite_starting_in(note_cites, next_start, next_sent_end), &scan.text[next_start..next_sent_end]);
                        let right_url = contains_any_ascii_ci(rslice, &[b"http://", b"https://"]);
                        let xref = !right_cite && (contains_any_ascii_ci(rslice, &[b" below", b" infra", b"see text at", b"see text accompanying"]) || (right_sig && contains_ascii_ci(rslice, b" part ") && !rslice.as_bytes().windows(4).any(crate::text::is_year_bytes)));
                        let book_imprint_end = !apa_author_year && lslice.len() >= 45 && rslice.len() >= 25 && {
                            let no_dot = lslice.trim_end().trim_end_matches('.');
                            no_dot.rfind(')').is_some_and(|rp| no_dot.len() - rp <= 32
                                && no_dot[..rp].rfind('(').is_some_and(|lp| rp - lp <= 64 && no_dot.as_bytes()[lp + 1..rp].windows(4).any(crate::text::is_year_bytes)))
                        };
                        if left_ok && (right_sig || right_cite || right_url || xref || left_is_ibid || at_ibid_end || book_imprint_end || rslice.bytes().any(|b| b.is_ascii_digit())) { emit(part_start, cut_end); part_start = next_start; }
                    }
                }
                _ => {}
            }
        }
        if part_start < ne { emit(part_start, ne); }
    }
}

#[derive(Clone, Copy)]
struct PartCtx<'a> { scan: &'a DocScan<'a>, note_idx: u32, base_cite_idx: usize, note_cites: &'a [ParsedCite] }

/// Split `raw_start..raw_end` at `, `, `, and `, or `, as added by ` between distinct styled cites.
fn emit_with_subsplits(scan: &DocScan<'_>, note_idx: u32, raw_start: usize, raw_end: usize, base: usize, note_cites: &[ParsedCite], out: &mut Vec<SourcePartSpan>) {
    let pctx = PartCtx { scan, note_idx, base_cite_idx: base, note_cites };
    let (mut cur, mut prev_end, mut prev_ibid) = (raw_start, None, false);
    for c in note_cites {
        let (cfs, cfe) = (c.full_span.start as usize, c.full_span.end as usize);
        if cfs < raw_start || cfe > raw_end { continue; }
        let cur_ibid = matches!(c.kind, CiteKind::Ref(RefCite::Ibid));
        if let Some(pe) = prev_end.filter(|&pe| cfs >= pe && (c.style.is_some() || (prev_ibid && !cur_ibid))) {
            let gap = &scan.text[pe..cfs];
            let split_at = if gap.trim() == "," && c.style.is_some() { gap.find(',').map(|p| pe + p + 1) } else {
                let cp = gap.rfind(',');
                let gt = cp.map_or(gap, |p| &gap[p + 1..]).trim();
                let ok_kw = if prev_ibid && !cur_ibid {
                    matches_ascii_ci(gt, &["and", "&", "and also", "et", "see", "see also", "cf", "cf."])
                } else {
                    matches_ascii_ci(gt, &["and", "et", "or", "as added by", "as amended by", "as enacted by", "as replaced by", "as repealed by", "see", "see also", "cf", "cf.", "compare", "contra"])
                };
                ok_kw.then(|| if prev_ibid && cp.is_none() { pe + gap.len() - gap.trim_start().len() } else { cp.map_or(pe + gap.len() - gap.trim_start().len(), |p| pe + p + 1) })
            };
            if let Some(cut) = split_at.filter(|&cut| cut > cur && cut < raw_end) { push_trimmed_part(pctx, cur, cut, false, out); cur = cut; }
        }
        prev_end = Some(cfe);
        prev_ibid = cur_ibid;
    }
    if cur < raw_end { push_trimmed_part(pctx, cur, raw_end, false, out); }
}

fn split_chapter_host(text: &str, s: usize, e: usize) -> Option<(usize, usize)> {
    let slice = &text[s..e];
    let bytes = slice.as_bytes();
    let (mut has_open_q, mut paren_depth, mut idx) = (false, 0i32, 0usize);
    while idx < bytes.len() {
        let ch = slice[idx..].chars().next()?;
        let clen = ch.len_utf8();
        if ch == '(' { paren_depth += 1; idx += clen; continue; }
        if ch == ')' { paren_depth = (paren_depth - 1).max(0); idx += clen; continue; }
        let is_open = matches!(ch, '"' | '\u{201c}' | '\u{2018}' | '\u{00ab}')
            || (ch == '\'' && (idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric()));
        let is_close = matches!(ch, '"' | '\u{201d}' | '\u{00bb}')
            || (matches!(ch, '\'' | '\u{2019}') && !(idx > 0 && bytes[idx - 1].is_ascii_alphanumeric() && bytes.get(idx + clen).is_some_and(u8::is_ascii_alphanumeric)));
        if paren_depth == 0 && has_open_q && is_close && idx >= 15 {
            let after_q = idx + clen;
            let mut p = after_q;
            while p < bytes.len() && matches!(bytes[p], b',' | b' ' | b'\t') { p += 1; }
            let rest = &slice[p..];
            let prep_len = if starts_ascii_ci(rest, &["in "]) { 3 }
                else if starts_ascii_ci(rest, &["dans "]) { 5 }
                else { 0 };
            if prep_len > 0 {
                let host_rel = p + prep_len;
                let host = slice[host_rel..].trim_start();
                let host_off = host_rel + (slice[host_rel..].len() - host.len());
                if host.len() >= 6 && host.chars().next().is_some_and(char::is_uppercase)
                    && !contains_any_ascii_ci(host, &[b" v. ", b" v ", b" vs. ", b" vs "])
                    && (host.bytes().any(|b| b.is_ascii_digit())
                        || contains_any_ascii_ci(host, &[b" ed", b"(ed", b" dir", b"(dir", b"supra", b"op cit", b"op. cit", b"("]))
                {
                    return Some((s + after_q, s + host_off));
                }
            }
        }
        if is_open { has_open_q = true; }
        idx += clen;
    }
    None
}

#[inline] fn find_matching_rparen(bytes: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (j, &b) in bytes[open..].iter().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => { depth -= 1; if depth == 0 { return Some(open + j); } }
            _ => {}
        }
    }
    None
}

fn trim_host_imprint_end(text: &str, host_start: usize, e: usize) -> usize {
    const TAIL_PFX: &[&str] = &["at ", "p.", "p ", "pp.", "pp ", "tab ", "\u{00e0} la ", "a la ", "ch.", "ch ", "chap.", "s.", "s ", "art.", "para.", "para ", "[", "(hereinafter", "(hereafter"];
    let slice = &text[host_start..e];
    let bytes = slice.as_bytes();
    let mut best_end = None;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'(' {
            if let Some(cl) = find_matching_rparen(bytes, i) {
                let j = cl + 1;
                if bytes[i + 1..cl].windows(4).any(crate::text::is_year_bytes) {
                    let tail = slice[j..].trim_start_matches([',', ' ', '\t']);
                    if tail.is_empty() || tail == "." || (tail.len() <= 64 && (tail.as_bytes()[0].is_ascii_digit() || starts_ascii_ci(tail, TAIL_PFX))) {
                        best_end = Some(host_start + j);
                    }
                }
                i = j;
                continue;
            }
        }
        i += 1;
    }
    if let Some(end) = best_end { return end; }
    // Handle comma-year host imprints (`..., 2010, p. 532.` or `..., 2013.`) without parens.
    let trimmed = slice.trim_end_matches([' ', '\t']);
    let no_dot = trimmed.strip_suffix('.').unwrap_or(trimmed);
    let nb = no_dot.as_bytes();
    if let Some(rel) = (0..nb.len().saturating_sub(5)).rev().find(|&k| {
        nb[k] == b',' && nb[k + 1] == b' ' && crate::text::is_year_bytes(&nb[k + 2..k + 6])
            && nb.get(k + 6).is_none_or(|&c| c == b',' || c == b' ')
    }) {
        let yr_end = rel + 6;
        let tail = no_dot[yr_end..].trim_start_matches([',', ' ', '\t']);
        if tail.is_empty() || (tail.len() <= 40 && (tail.as_bytes()[0].is_ascii_digit() || starts_ascii_ci(tail, TAIL_PFX))) {
            return host_start + yr_end;
        }
    }
    e
}

fn scan_top_level<R>(slice: &str, mut f: impl FnMut(usize, char) -> Option<R>) -> Option<R> {
    let (mut pd, mut qd, b) = (0i32, 0i32, slice.as_bytes());
    for (i, ch) in slice.char_indices() {
        match ch {
            '(' | '[' => pd += 1,
            ')' | ']' => pd = (pd - 1).max(0),
            '\u{201c}' | '\u{2018}' | '\u{00ab}' => qd += 1,
            '\u{201d}' | '\u{00bb}' => qd = (qd - 1).max(0),
            '\u{2019}' if !(i > 0 && b[i - 1].is_ascii_alphanumeric() && b.get(i + 3).is_some_and(u8::is_ascii_alphanumeric)) => qd = (qd - 1).max(0),
            _ if pd == 0 && qd == 0 => if let Some(hit) = f(i, ch) { return Some(hit); }
            _ => {}
        }
    }
    None
}

fn split_compound_unparsed(text: &str, s: usize, e: usize) -> Option<(usize, usize)> {
    let slice = &text[s..e];
    let is_caseish = |x: &str| x.len() >= 14 && x.bytes().any(|b| b.is_ascii_digit())
        && (x.contains(" v. ") || x.contains(" v ") || contains_any_ascii_ci(x, &[b"appl. no", b"case no", b"no. "]));
    scan_top_level(slice, |i, ch| match ch {
        ',' if starts_ascii_ci(&slice[i..], &[", and "]) && is_caseish(&slice[..i]) && is_caseish(slice[i + 6..].trim_start()) => Some((s + i, s + i + 6)),
        ' ' => [" and also ", " and "].iter().find_map(|&pat| (starts_ascii_ci(&slice[i..], &[pat]) && is_caseish(&slice[..i]) && is_caseish(slice[i + pat.len()..].trim_start())).then_some((s + i, s + i + pat.len()))),
        _ => None,
    })
}

const CITING_CUES: &[&str] = &["citing ", "quoting ", "cited in ", "quoted in ", "as cited in ", "as quoted in ", "reproduced in ", "reprinted in ", "also published in "];
#[inline] fn has_cite_cue_body(inner: &str) -> bool {
    inner.len() >= 8 && (inner.bytes().any(|b| b.is_ascii_digit()) || contains_any_ascii_ci(inner, &[b"supra", b" v. ", b" v "]))
}

fn split_unparen_citing(text: &str, s: usize, e: usize) -> Option<(usize, usize)> {
    let slice = &text[s..e];
    scan_top_level(slice, |i, ch| {
        if !matches!(ch, ' ' | ',') || i < 15 || !slice[..i].bytes().any(|b| b.is_ascii_digit()) { return None; }
        let rest = slice[i..].trim_start_matches([',', ' ', '\t']);
        let off = slice.len() - rest.len();
        CITING_CUES[..8].iter().find_map(|&pat| {
            let after = strip_prefix_ascii_ci(rest, pat)?.trim_start();
            (after.chars().next().is_some_and(char::is_uppercase) && has_cite_cue_body(after)).then_some((s + i, s + off))
        })
    })
}

fn split_trailing_citing_paren(text: &str, s: usize, e: usize) -> Option<(usize, usize)> {
    let trimmed = text[s..e].trim_end_matches(['.', ' ', '\t']);
    if trimmed.len() < 20 { return None; }
    let has_cite_cue = |inner: &str| starts_ascii_ci(inner, CITING_CUES) && has_cite_cue_body(inner);
    let bytes = trimmed.as_bytes();
    if trimmed.ends_with(')') {
        let (mut depth, mut open) = (0i32, None);
        for i in (0..bytes.len()).rev() {
            match bytes[i] {
                b')' => depth += 1,
                b'(' => { depth -= 1; if depth == 0 { open = Some(i); break; } }
                _ => {}
            }
        }
        let unbal = bytes.iter().filter(|&&b| b == b'(').count() > bytes.iter().filter(|&&b| b == b')').count();
        if let Some(o) = open {
            if o >= 3 && has_cite_cue(trimmed[o + 1..trimmed.len() - 1].trim_start()) { return Some((s + o, s + o)); }
        }
        if open.is_none() || unbal {
            // Unbalanced trailing paren (e.g. OCR/author omitted one closing `)` in `(citing ... (date) (url ... (accessed ...)).`).
            for (o, _) in trimmed.match_indices('(') {
                if o >= 3 && has_cite_cue(trimmed[o + 1..trimmed.len() - 1].trim_start()) { return Some((s + o, s + o)); }
            }
        }
        return None;
    }
    for (o, _) in trimmed.match_indices('(') {
        if o < 15 || !trimmed[..o].bytes().any(|b| b.is_ascii_digit()) { continue; }
        if let Some(cl) = find_matching_rparen(bytes, o) {
            if bytes.get(cl + 1).is_some_and(|&b| matches!(b, b',' | b';' | b'.')) && has_cite_cue(trimmed[o + 1..cl].trim_start()) {
                return Some((s + o, s + o));
            }
        }
    }
    None
}

fn split_ag_opinion_host(text: &str, s: usize, e: usize) -> Option<(usize, usize)> {
    let slice = &text[s..e];
    let mut head = slice.trim_start();
    for sig in ["see also ", "see ", "cf. ", "cf ", "compare ", "contra "] {
        if let Some(r) = strip_prefix_ascii_ci(head, sig) { head = r.trim_start(); break; }
    }
    let after_op = strip_prefix_ascii_ci(head, "opinion of ")?.trim_start();
    if !starts_ascii_ci(after_op, &["ag ", "a.g. ", "advocate general ", "mr advocate general ", "mrs advocate general ", "ms advocate general "]) { return None; }
    let op_off = slice.len() - after_op.len();
    for pat in [" in case ", " in cases ", " in joined cases "] {
        if let Some(rel) = crate::text::find_ascii_ci(&slice[op_off..], pat.as_bytes()) {
            let cut = op_off + rel;
            return Some((s + cut, s + cut + 4));
        }
    }
    None
}

fn push_trimmed_part(ctx: PartCtx<'_>, raw_start: usize, raw_end: usize, is_host_container: bool, out: &mut Vec<SourcePartSpan>) {
    let (scan, note_idx, base_cite_idx, note_cites) = (ctx.scan, ctx.note_idx, ctx.base_cite_idx, ctx.note_cites);
    let slice = &scan.text[raw_start..raw_end];
    let lead = slice.len() - slice.trim_start().len();
    let trimmed = slice[lead..].trim_end();
    if trimmed.is_empty() { return; }
    let (s, e) = (raw_start + lead, raw_start + lead + trimmed.len());
    if !is_host_container {
        if let Some((ch_end, host_start)) = split_chapter_host(scan.text, s, e) {
            let host_end = trim_host_imprint_end(scan.text, host_start, e);
            let trail_short = find_part_defined_short(scan.text, host_start, e);
            let short_for_host = trail_short.is_some_and(|es| {
                let es_s = es.slice(scan.text);
                let host_s = &scan.text[host_start..host_end];
                contains_ascii_ci(host_s, es_s.as_bytes())
                    || es_s.split(|c: char| !c.is_alphabetic()).filter(|w| w.len() >= 4).any(|w| contains_ascii_ci(host_s, w.as_bytes()))
            });
            push_trimmed_part(ctx, s, ch_end, false, out);
            if let Some(ch_part) = out.last_mut() {
                ch_part.is_prose_only = false;
                ch_part.is_reference_only = false;
                ch_part.authority = Some(Authority::BookChapter);
                if ch_part.explicit_short.is_none() && !short_for_host { ch_part.explicit_short = trail_short; }
            }
            push_trimmed_part(ctx, host_start, host_end, true, out);
            if short_for_host {
                if let Some(host_part) = out.last_mut() {
                    if host_part.explicit_short.is_none() { host_part.explicit_short = trail_short; }
                }
            }
            return;
        }
        if let Some((op_end, case_start)) = split_ag_opinion_host(scan.text, s, e) {
            push_trimmed_part(ctx, s, op_end, false, out);
            if let Some(op_part) = out.last_mut() {
                op_part.is_prose_only = false;
                op_part.is_reference_only = false;
            }
            push_trimmed_part(ctx, case_start, e, true, out);
            return;
        }
        if let Some((l_end, r_start)) = split_compound_unparsed(scan.text, s, e) {
            push_trimmed_part(ctx, s, l_end, false, out);
            push_trimmed_part(ctx, r_start, e, false, out);
            return;
        }
        if let Some((main_end, host_start)) = split_trailing_citing_paren(scan.text, s, e).or_else(|| split_unparen_citing(scan.text, s, e)) {
            push_trimmed_part(ctx, s, main_end, false, out);
            push_trimmed_part(ctx, host_start, e, true, out);
            return;
        }
    }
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
    let bare_uncited = !has_full && explicit_short.is_none() && url_span.is_none();
    let tiny_loc = bare_uncited && trimmed.len() <= 24
        && trimmed.bytes().any(|b| b.is_ascii_digit())
        && starts_ascii_ci(trimmed, &["para ", "para.", "paras ", "at ", "p.", "p ", "pp.", "pp ", "see n", "see fn", "see note", "n.", "n ", "fn.", "fn ", "note ", "section ", "sec. ", "sec ", "s. ", "s ", "article ", "art. ", "art ", "rule ", "clause "]);
    let pure_xref = bare_uncited
        && !trimmed.as_bytes().windows(4).any(crate::text::is_year_bytes)
        && (starts_ascii_ci(trimmed, &["for further ", "for a discussion", "for more ", "for details", "see text ", "see also text ", "see above", "see below", "see infra", "see part ", "see chapter ", "see section "])
            || contains_any_ascii_ci(trimmed, &[b"infra n", b"infra note", b"see text at", b"see text accompanying"]));
    let is_reference_only = tiny_loc || pure_xref || (has_ref && bare_uncited && !has_indep_prefix);
    let is_prose_only = bare_uncited && is_prose_or_caption(trimmed);
    out.push(SourcePartSpan { note_idx, span: ByteSpan::new(s, e), first_cite, explicit_short, url_span, is_reference_only, is_prose_only, is_host_container, authority });
}

/// True when an uncited note clause is narrative prose or a table/figure caption rather than
/// an unparsed bibliographic source (so `ibid` / `id` skips it instead of resolving to prose).
fn is_prose_or_caption(trimmed: &str) -> bool {
    let bytes = trimmed.as_bytes();
    if !bytes.iter().any(u8::is_ascii_digit) { return true; }
    // Table / figure / chart captions (including after a blank-line fragment like `(100%)\n\nTable 9.`).
    let is_cap_head = |s: &str| ["table ", "figure ", "fig. ", "fig ", "chart "].iter().any(|p| {
        strip_prefix_ascii_ci(s, p).is_some_and(|r| r.as_bytes().first().is_some_and(u8::is_ascii_digit))
    });
    if is_cap_head(trimmed) || trimmed.split("\n\n").skip(1).any(|seg| is_cap_head(seg.trim_start())) { return true; }
    // Digits appear only inside percentages (e.g. `30%`, `50%`, `100%`) -> not a citation.
    let mut i = 0;
    let mut non_pct_digit = false;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let mut j = i + 1;
            while j < bytes.len() && (bytes[j].is_ascii_digit() || matches!(bytes[j], b'.' | b',')) { j += 1; }
            if bytes.get(j) != Some(&b'%') { non_pct_digit = true; break; }
            i = j + 1;
        } else { i += 1; }
    }
    if !non_pct_digit { return true; }
    // Protect real uncited bibliographic entries (parenthetical/trailing publication years or bib cues).
    let has_paren_yr = bytes.windows(6).any(|w| w[0] == b'(' && crate::text::is_year_bytes(&w[1..5]) && matches!(w[5], b')' | b',' | b'a'..=b'z'))
        || bytes.windows(7).any(|w| w[0] == b',' && w[1] == b' ' && crate::text::is_year_bytes(&w[2..6]) && w[6] == b')');
    let trail_no_dot = trimmed.trim_end_matches(['.', ' ', ')']);
    let has_trail_comma_yr = trail_no_dot.len() >= 6 && {
        let tail = &trail_no_dot.as_bytes()[trail_no_dot.len() - 6..];
        tail[0] == b',' && tail[1] == b' ' && crate::text::is_year_bytes(&tail[2..6])
    };
    if has_paren_yr || has_trail_comma_yr
        || contains_any_ascii_ci(trimmed, &[
            b"(ed", b"(eds", b"(dir", b"et al", b"p. ", b"pp. ", b"vol.", b"no.", b"para.", b"paras.",
            b"v. ", b"interview", b"accessed", b"available at", b"http", b"www.", b"doi:", b"see ", b"cf.",
            b"press", b"university", b"journal", b"review", b"report", b"resolution", b"general comment",
        ])
        || trimmed.contains('\u{00a7}')
    {
        return false;
    }
    // Check remaining narrative-prose starters and unquoted finite-verb / clause markers.
    if starts_ascii_ci(trimmed, &[
        "it ", "its ", "they ", "their ", "there ", "these ", "those ", "this ", "that ",
        "during ", "he ", "she ", "we ", "cela ", "ceci ", "elle ", "ils ", "elles ", "nous ", "on ne ", "on peut ",
    ]) {
        return true;
    }
    // Zero-alloc scan of unquoted segments so quoted titles like `"Why It Was Wrong"` never trigger.
    const VERB_CUES: &[&[u8]] = &[
        b" is ", b" was ", b" were ", b" are ", b" had been ", b" has been ", b" have been ",
        b" would ", b" could ", b" should ", b" because ", b" that the ", b" which ",
    ];
    let (mut seg_start, mut in_dq, mut in_curly_dq) = (0usize, false, false);
    for (idx, ch) in trimmed.char_indices() {
        match ch {
            '"' => {
                if !in_dq && !in_curly_dq && contains_any_ascii_ci(&trimmed[seg_start..idx], VERB_CUES) { return true; }
                in_dq = !in_dq; seg_start = idx + 1;
            }
            '\u{201c}' => {
                if !in_dq && !in_curly_dq && contains_any_ascii_ci(&trimmed[seg_start..idx], VERB_CUES) { return true; }
                in_curly_dq = true; seg_start = idx + ch.len_utf8();
            }
            '\u{201d}' => { in_curly_dq = false; seg_start = idx + ch.len_utf8(); }
            _ => {}
        }
    }
    !in_dq && !in_curly_dq && contains_any_ascii_ci(&trimmed[seg_start..], VERB_CUES)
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
    if !is_ref && pre.len() >= 6 && no_semi {
        let pb = pre.as_bytes();
        let close_curly = pre.match_indices(['\u{2019}', '\u{201d}']).filter(|&(idx, q)| q == "\u{201d}" || !(idx > 0 && pb[idx - 1].is_ascii_alphanumeric() && pb.get(idx + q.len()).is_some_and(u8::is_ascii_alphanumeric))).count();
        let ascii_sq = pre.match_indices('\'').filter(|&(idx, _)| {
            let prev_alnum = idx > 0 && pb[idx - 1].is_ascii_alphanumeric();
            let next_alnum = pb.get(idx + 1).is_some_and(u8::is_ascii_alphanumeric);
            let plural_poss = idx > 0 && matches!(pb[idx - 1], b's' | b'S') && pb.get(idx + 1).is_none_or(|&b| !b.is_ascii_alphanumeric());
            !(prev_alnum && next_alnum) && !plural_poss
        }).count();
        if pre.matches(['\u{2018}', '\u{201c}']).count() > close_curly || pre.matches('"').count() % 2 == 1 || ascii_sq % 2 == 1 { return true; }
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
