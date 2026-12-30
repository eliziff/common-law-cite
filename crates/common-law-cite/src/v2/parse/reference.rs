//! Token-level reference parser: `Ibid.` / `Id.` / `op. cit.` / `supra` / `above n N` / `(n N)`
//! and standalone `§ N` (`section_symbol`).

use crate::model::{NoteDirection as Dir, NoteReference, Span};
use crate::text::matches_ascii_ci as mci;
use crate::v2::ir::{CiteKind, ParsedCite, RefCite};
use crate::v2::lex::{tok_flags as F, DocScan, TokKind as K, Token};
use crate::v2::parse::cur::{self, IdScanSpec, TokCur};
use crate::v2::parse::ParseOutput;
use crate::Options;

const NOTE_FULL_KW: &[&str] = &["n", "fn", "note", "notes", "footnote", "footnotes", "nn", "fns"];
const IBID_KW: &[&str] = &["ibid", "ibidem", "id"];
const PROV_SPEC: IdScanSpec = IdScanSpec { allow_space_paren: true, allow_brackets: false, allow_dash_upper: true, allow_sub_parens: true, max_word: 2 };
const XREF_NOUNS: &[&str] = &["judgment", "judgement", "decision", "order", "opinion", "paper", "article", "report", "chapter", "section", "essay", "thesis", "note", "brief", "factum", "submission", "reasons"];
const ABOVE_EXCL: &[&str] = &["table", "figure", "section", "part", "chapter", "note", "see", "as", "the", "para", "paragraph", "item", "schedule", "appendix", "text", "list", "page", "justice", "judge", "lord", "lady", "chief"];
const PIN_CUES: &[&str] = &["at", "p", "pp", "page", "pages", "para", "paras", "s", "ss", "art", "cl", "ch"];

#[inline]
fn parse_note_num(scan: &DocScan<'_>, start: usize, kws: &[&str], tight_dot: bool, reject_currency: bool) -> Option<(u32, usize)> {
    let mut c = TokCur::new(scan, start);
    let kw_tok = c.tok().filter(|t| t.kind == K::Word && mci(t.slice(scan.text), kws))?;
    c.i = if tight_dot { cur::skip_tight_dot(scan, c.i + 1) } else { c.i += 1; c.eat_dot(); c.i };
    let num_tok = c.tok().filter(|t| t.kind == K::Number && t.len <= 4)?;
    // Reject glued currency amounts (`above N25million`).
    if reject_currency && kw_tok.slice(scan.text) == "N" && !num_tok.has(F::SPACE_BEFORE) && c.tok_at(1).is_some_and(|x| !x.has(F::SPACE_BEFORE) && x.kind == K::Word) { return None; }
    Some((num_tok.slice(scan.text).parse::<u32>().ok()?, c.i + 1))
}

#[inline]
fn parse_paren_note(scan: &DocScan<'_>, open_i: usize, kws: &[&str]) -> Option<(u32, usize)> {
    let close = scan.close_within(open_i, 4)?;
    let (note, end_i) = parse_note_num(scan, open_i + 1, kws, false, false)?;
    (end_i == close).then_some((note, close + 1))
}

#[inline]
fn parse_op_loc_cit(scan: &DocScan<'_>, start: usize, tight_dot: bool) -> Option<usize> {
    let mut c = TokCur::new(scan, start);
    if !c.eat_any_ci(&["op", "loc"]) { return None; }
    if tight_dot { c.i = cur::skip_tight_dot(scan, c.i); } else { c.eat_dot(); }
    if !c.eat_ci("cit") { return None; }
    Some(if tight_dot { cur::skip_tight_dot(scan, c.i) } else { c.eat_dot(); c.i })
}

#[inline]
fn parse_opt_note_after(scan: &DocScan<'_>, p: usize, kws: &[&str], allow_paren: bool, reject_currency: bool) -> (Option<u32>, usize) {
    let np = scan.skip_comma(p);
    if allow_paren && scan.is_kind(np, K::LParen) {
        if let Some((n, e)) = parse_paren_note(scan, np, kws) { return (Some(n), e); }
    }
    parse_note_num(scan, np, kws, false, reject_currency).map_or((None, p), |(n, e)| (Some(n), e))
}

/// Extract footnote cross-references (`supra note 4`, `infra footnote 12`, `(n 6)`, `note 11 ci-dessus`, `see footnote 7`).
pub fn note_references(text: &str) -> Vec<NoteReference> {
    let (scan, mut out, mut i) = (DocScan::scan(text), Vec::new(), 0usize);
    let toks = &scan.tokens;
    let push = |out: &mut Vec<NoteReference>, s: usize, e: usize, note: u32, direction: Dir| {
        out.push(NoteReference { span: Span { start: s, end: e, text: text[s..e].to_owned() }, note, direction });
    };
    while i < toks.len() {
        let t = toks[i];
        if t.kind == K::LParen {
            if let Some((note, end_i)) = parse_paren_note(&scan, i, NOTE_FULL_KW) { push(&mut out, t.start as usize, toks[end_i - 1].end(), note, Dir::Back); i = end_i; continue; }
            i += 1; continue;
        }
        if t.kind != K::Word { i += 1; continue; }
        let w = t.slice(text);
        let dir_prefix = if mci(w, &["supra", "above"]) { Some((Dir::Back, i + 1)) }
            else if mci(w, &["infra", "below"]) { Some((Dir::Forward, i + 1)) }
            else { parse_op_loc_cit(&scan, i, false).map(|p| (Dir::Back, p)) };
        if let Some((dir, p)) = dir_prefix {
            if let Some((note, end_i)) = parse_note_num(&scan, scan.skip_comma(p), NOTE_FULL_KW, false, false) { push(&mut out, t.start as usize, toks[end_i - 1].end(), note, dir); i = end_i; continue; }
        }
        if let Some((note, mut end_i)) = parse_note_num(&scan, i, NOTE_FULL_KW, false, true) {
            let dir = if scan.is_word_any(end_i, &["above", "supra"]) { end_i += 1; Some(Dir::Back) }
                else if scan.is_word_any(end_i, &["below", "infra"]) { end_i += 1; Some(Dir::Forward) }
                else if scan.is_word_ci(end_i, "ci") && scan.is_kind(end_i + 1, K::Dash) && scan.is_word_any(end_i + 2, &["dessus", "dessous"]) {
                    let d = if scan.is_word_ci(end_i + 2, "dessus") { Dir::Back } else { Dir::Forward };
                    end_i += 3; Some(d)
                } else { None };
            let p = if i > 0 && toks[i - 1].kind == K::Comma { i - 1 } else { i };
            let lead = if p >= 3 && scan.is_word_ci(p - 1, "la") && scan.is_word_ci(p - 2, "aussi") && scan.is_word_ci(p - 3, "voir") { Some(p - 3) }
                else if p >= 2 && ((scan.is_word_ci(p - 1, "also") && scan.is_word_ci(p - 2, "see")) || (scan.is_word_any(p - 1, &["la", "aussi"]) && scan.is_word_ci(p - 2, "voir"))) { Some(p - 2) }
                else if p > 0 && scan.is_word_any(p - 1, &["see", "voir"]) { Some(p - 1) } else { None };
            if dir.is_some() || lead.is_some() {
                push(&mut out, toks[lead.unwrap_or(i)].start as usize, toks[end_i - 1].end(), note, dir.unwrap_or(Dir::Unspecified));
                i = end_i; continue;
            }
        }
        i += 1;
    }
    out
}

#[inline]
fn is_internal_xref_after(scan: &DocScan<'_>, after_i: usize) -> bool {
    let Some(w) = scan.tokens.get(after_i).filter(|t| t.kind == K::Word).map(|t| t.slice(scan.text)) else { return false };
    mci(w, &["above", "below", "infra", "supra", "hereof", "herein", "working"])
        || (mci(w, &["of", "in"]) && scan.is_word_any(after_i + 1, &["this", "these"]) && scan.is_word_any(after_i + 2, XREF_NOUNS))
}

/// Parse ibids, supras, `op. cit.`, `(n N)`, and standalone `§ N` over pre-indexed `scan.ref_tokens`.
pub fn parse_references(scan: &DocScan<'_>, _options: &Options, out: &mut ParseOutput) {
    let (toks, mut skip_until) = (&scan.tokens, 0usize);
    let emit = |out: &mut ParseOutput, s: usize, e: usize, kind: RefCite, reason: &'static str, sk: &mut usize| {
        out.cites.push(ParsedCite::new(scan.tok_span(s, e), CiteKind::Ref(kind), None, reason));
        *sk = e;
    };
    for &i_u32 in &scan.ref_tokens {
        let i = i_u32 as usize;
        if i < skip_until { continue; }
        let t = toks[i];
        // 1. `§ 1983` / `§§ 12-14` -> `section_symbol`; skip `§`/`§§` right after `Article N` / `Rule N`.
        if t.kind == K::Section {
            let after_art = i >= 2 && toks[i - 1].kind == K::Number && !t.has(F::NEWLINE_BEFORE)
                && scan.is_word_any(i - 2 - usize::from(i >= 3 && cur::is_tight_dot(scan, i - 2)), &["art", "article", "articles", "rule", "rules", "r"]);
            let is_plural = scan.is_kind(i + 1, K::Section);
            if after_art { skip_until = i + 1 + usize::from(is_plural); continue; }
            if let Some(mut end_i) = consume_prov_value(scan, i + 1 + usize::from(is_plural)) {
                if is_plural {
                    let mut c = TokCur::new(scan, end_i);
                    c.eat_plural_chain(6, |cur| !cur.tok().is_some_and(|x| x.has(F::BLANK_LINE_BEFORE)) && consume_prov_value(scan, cur.i).is_some_and(|ne| { cur.i = ne; true }));
                    end_i = c.i;
                }
                if !is_internal_xref_after(scan, end_i) && !(scan.is_word_ci(end_i, "of") && scan.is_word_ci(end_i + 1, "the")) {
                    emit(out, i, end_i, RefCite::BareProvision, "section_symbol", &mut skip_until);
                }
            }
            continue;
        }
        let (w, tight_dot_next) = (t.slice(scan.text), cur::is_tight_dot(scan, i + 1));
        let b0 = w.as_bytes()[0].to_ascii_lowercase();
        // 2. `(n 42)` / `(note 42)` / `(fn. 42)` — skip `ibid (n 7)` / `id. (n 7)`.
        if matches!(b0, b'n' | b'f') && i > 0 && toks[i - 1].kind == K::LParen && NOTE_FULL_KW[..4].contains(&w) {
            let pk = i - 1 - usize::from(i >= 2 && toks[i - 2].kind == K::Dot);
            if !(pk > 0 && scan.is_word_any(pk - 1, IBID_KW)) {
                if let Some((n, end_i)) = parse_paren_note(scan, i - 1, &NOTE_FULL_KW[..4]) {
                    emit(out, i - 1, end_i, RefCite::Supra { note: Some(n), direction: Dir::Unspecified }, "reference_grammar", &mut skip_until);
                    continue;
                }
            }
        }
        // 3. `Ibid.` / `Id.` / `Idem` / dotless `Id at ...`
        if b0 == b'i' && !toks.get(i + 1).is_some_and(|x| x.kind == K::Word && !x.has(F::NEWLINE_BEFORE) && mci(x.slice(scan.text), &["limited", "ltd", "inc", "corp", "corporation", "llc", "llp", "plc", "pty", "co"])) {
            let prev_brk = i == 0 || t.has(F::NEWLINE_BEFORE) || matches!(toks[i - 1].kind, K::Dot | K::Semi | K::LParen | K::LBracket);
            let is_id = matches!(w, "Id" | "id");
            let dotless_id_ok = is_id && prev_brk && toks.get(i + 1).is_some_and(|x| x.kind == K::LBracket || (x.kind == K::Word && mci(x.slice(scan.text), &["at", "fn", "n", "para", "paras", "p", "pp", "s", "ss", "art"])));
            let idem_ok = w.eq_ignore_ascii_case("idem") && !(i > 0 && scan.is_word_any(i - 1, &["ad", "in", "per"])) && !scan.is_word_ci(i + 1, "per") && (t.has(F::STARTS_UPPER) || prev_brk);
            let is_ditto = w.eq_ignore_ascii_case("id") && i > 0 && toks[i - 1].kind == K::Number && !t.has(F::NEWLINE_BEFORE) && toks.get(i + 2).is_some_and(|x| x.kind == K::Number && !x.has(F::NEWLINE_BEFORE));
            if !is_ditto && (w.eq_ignore_ascii_case("ibid") || w.eq_ignore_ascii_case("ibidem") || idem_ok || dotless_id_ok || (is_id && tight_dot_next)) {
                emit(out, i, i + 1 + usize::from(tight_dot_next), RefCite::Ibid, "reference_grammar", &mut skip_until);
                continue;
            }
        }
        // 4. `op. cit.` / `loc. cit.`
        if matches!(b0, b'o' | b'l') {
            if let Some(p) = parse_op_loc_cit(scan, i, true) {
                let (note, end_i) = parse_opt_note_after(scan, p, NOTE_FULL_KW, true, false);
                emit(out, i, end_i, RefCite::Supra { note, direction: Dir::Back }, "reference_grammar", &mut skip_until);
                continue;
            }
        }
        // 5. `As above` / `cited above` / `above-cited` / `n 32 above` / `note 12 ci-dessus` / `et al., note 12`
        if b0 == b'a' && w.eq_ignore_ascii_case("above") {
            if i > 0 && matches!(toks[i - 1].slice(scan.text), "As" | "as") {
                let (as_i, as_t) = (i - 1, toks[i - 1]);
                let after_fn = as_i > 0 && toks[as_i - 1].kind == K::Number && toks[as_i - 1].len <= 4 && toks[as_i - 1].has(F::NEWLINE_BEFORE);
                let start_ok = !(as_i > 0 && toks[as_i - 1].kind == K::LParen && scan.is_kind(i + 1, K::RParen))
                    && (as_i == 0 || as_t.has(F::NEWLINE_BEFORE) || after_fn || matches!(toks[as_i - 1].kind, K::Dot | K::Semi | K::Colon | K::LBracket));
                let is_pin_cue = |tok: Token| tok.kind == K::LBracket || (tok.kind == K::Word && mci(tok.slice(scan.text), PIN_CUES));
                let has_pin = toks.get(i + 1).is_some_and(|&nx| is_pin_cue(nx) || (nx.kind == K::Comma && toks.get(i + 2).is_some_and(|&n2| is_pin_cue(n2) || n2.kind == K::Number)));
                let end_ok = has_pin || ((after_fn || as_t.has(F::NEWLINE_BEFORE) || as_t.has(F::STARTS_UPPER))
                    && toks.get(i + 1).is_none_or(|&nx| matches!(nx.kind, K::Dot | K::Semi | K::RParen | K::RBracket) || nx.has(F::NEWLINE_BEFORE)));
                if start_ok && end_ok { emit(out, as_i, i + 1, RefCite::Ibid, "reference_grammar", &mut skip_until); continue; }
            }
            if i > 0 && scan.is_word_ci(i - 1, "cited") && (i >= 2 && matches!(toks[i - 2].kind, K::Comma | K::LParen | K::LBracket)) {
                let (note, p_end) = parse_opt_note_after(scan, i + 1, NOTE_FULL_KW, false, true);
                let wrap = note.is_none() && i >= 2 && matches!((toks[i - 2].kind, toks.get(p_end).map(|x| x.kind)), (K::LParen, Some(K::RParen)) | (K::LBracket, Some(K::RBracket)));
                emit(out, i - 1 - usize::from(wrap), p_end + usize::from(wrap), RefCite::Supra { note, direction: Dir::Back }, "reference_grammar", &mut skip_until);
                continue;
            }
            if cur::is_tight(scan, i + 1, K::Dash) && cur::is_tight(scan, i + 2, K::Word) && scan.is_word_ci(i + 2, "cited")
                && !(i > 0 && scan.is_word_any(i - 1, &["the", "a", "an", "this", "these", "those", "any", "each", "as"]))
            {
                let (note, p_end) = parse_opt_note_after(scan, i + 3, NOTE_FULL_KW, false, true);
                let wrap = note.is_none() && i > 0 && matches!((toks[i - 1].kind, toks.get(p_end).map(|x| x.kind)), (K::LParen, Some(K::RParen)) | (K::LBracket, Some(K::RBracket)));
                emit(out, i - usize::from(wrap), p_end + usize::from(wrap), RefCite::Supra { note, direction: Dir::Back }, "reference_grammar", &mut skip_until);
                continue;
            }
        }
        if matches!(b0, b'n' | b'f') {
            if let Some((note, np)) = parse_note_num(scan, i, NOTE_FULL_KW, true, false) {
                let tail_end = if scan.is_word_ci(np, "above") { Some(np + 1) }
                    else if scan.is_word_ci(np, "ci") && cur::is_tight(scan, np + 1, K::Dash) && scan.is_word_ci(np + 2, "dessus") { Some(np + 3) }
                    else { None };
                if let Some(te) = tail_end {
                    let wrap = i > 0 && toks[i - 1].kind == K::LParen && scan.is_kind(te, K::RParen);
                    emit(out, i - usize::from(wrap), te + usize::from(wrap), RefCite::Supra { note: Some(note), direction: Dir::Back }, "reference_grammar", &mut skip_until);
                    continue;
                }
                if w.eq_ignore_ascii_case("note") {
                    let pk = i - usize::from(i > 0 && toks[i - 1].kind == K::Comma);
                    let pk = pk - usize::from(pk > 0 && toks[pk - 1].kind == K::Dot);
                    if pk >= 2 && scan.is_word_ci(pk - 1, "al") && scan.is_word_ci(pk - 2, "et") {
                        emit(out, pk - 2, np, RefCite::Supra { note: Some(note), direction: Dir::Back }, "reference_grammar", &mut skip_until);
                        continue;
                    }
                }
            }
        }
        // 6. `supra [,] [note N]` / `(supra)` / `[supra]` / `précité [note N]` / `préc.` / `above n N` / `(above)`
        let is_precite = b0 == b'p' && (mci(w, &["precite", "precitee", "precites", "precitees", "précité", "précitée", "précités", "précitées"])
            || (mci(w, &["préc", "prec"]) && tight_dot_next)
            || (t.has(F::HAS_NON_ASCII) && { let wl = w.to_lowercase(); matches!(wl.as_str(), "précité" | "précitée" | "précités" | "précitées") || (wl == "préc" && tight_dot_next) }));
        if !((b0 == b's' && w.eq_ignore_ascii_case("supra")) || (b0 == b'a' && w.eq_ignore_ascii_case("above")) || is_precite) { continue; }
        if (!is_precite && t.has(F::ALL_UPPER) && w.len() >= 4) || cur::is_tight(scan, i + 1, K::Dash) { continue; }
        let (note, mut p_end) = parse_opt_note_after(scan, i + 1 + usize::from(is_precite && tight_dot_next), NOTE_FULL_KW, false, true);
        if note.is_none() && b0 == b's' { p_end = cur::skip_tight_dot(scan, p_end); }
        let internal_supra = b0 == b's' && (
            scan.is_word_ci(p_end, "orbital")
            || (note.is_none() && !(i > 0 && toks[i - 1].kind == K::Comma) && (scan.is_word_any(p_end, &["part", "parts", "pt", "pts", "pp"])
                || (scan.is_word_any(p_end, &["section", "sections", "sec", "secs"]) && toks.get(p_end + 1).is_some_and(|x| crate::text::is_roman_ascii(x.slice(scan.text), 7)))))
            || (note.is_none() && i >= 3 && toks[i - 1].kind == K::Comma && {
                let pk = if toks[i - 2].kind == K::RParen { scan.matching_open(i - 2).unwrap_or(i - 1) } else { i - 1 };
                pk >= 2 && toks[pk - 1].kind == K::Number && scan.is_word_any(pk - 2, &["pt", "part", "sec", "section", "ch", "chapter"])
            })
            || (note.is_some() && !(i > 0 && (toks[i - 1].kind == K::Comma || scan.is_cap(i - 1))) && scan.is_word_ci(p_end, "and") && scan.is_word_ci(p_end + 1, "accompanying"))
        );
        let in_parens = i > 0 && toks[i - 1].kind == K::LParen && scan.is_kind(p_end, K::RParen);
        let in_brackets = b0 == b's' && i > 0 && toks[i - 1].kind == K::LBracket && scan.is_kind(p_end, K::RBracket);
        let bare_above_ok = b0 == b'a' && in_parens && i >= 2 && scan.is_cap(i - 2)
            && !(i >= 3 && !toks[i - 2].has(F::NEWLINE_BEFORE) && scan.is_word_any(i - 3, &ABOVE_EXCL[17..]))
            && !scan.is_word_any(i - 2, ABOVE_EXCL);
        let bare_supra_ok = !internal_supra && (bare_above_ok || ((b0 == b's' || is_precite) && (
            i == 0 || matches!(toks[i - 1].kind, K::Comma | K::LParen | K::LBracket | K::Semi | K::Dot)
                || (toks[i - 1].kind == K::Word && (toks[i - 1].has(F::STARTS_UPPER) || mci(toks[i - 1].slice(scan.text), &["al", "discussed", "cited", "noted", "quoted", "mentioned", "referred", "seen", "see"])))
                || toks.get(p_end).is_some_and(|x| matches!(x.kind, K::Comma | K::RParen | K::RBracket | K::Dot | K::Semi) || mci(x.slice(scan.text), &["at", "au", "aux", "p", "para", "paras", "s", "ss", "ch"]))
        )));
        if (note.is_some() && !internal_supra) || bare_supra_ok {
            let (s_i, e_i) = if (in_parens || in_brackets) && note.is_none() { (i - 1, p_end + 1) } else { (i, p_end) };
            emit(out, s_i, e_i, RefCite::Supra { note, direction: Dir::Back }, "reference_grammar", &mut skip_until);
        }
    }
}

/// Consume a provision value (`1983`, `4(1)(a)`, `(1)`, `29.1(o)`, `31 (6) (a) (b)`).
#[inline]
fn consume_prov_value(scan: &DocScan<'_>, start: usize) -> Option<usize> {
    let t0 = *scan.tokens.get(start)?;
    if t0.kind == K::LParen {
        let mut i = scan.close_within(start, 3)? + 1;
        while let Some(c) = cur::is_tight(scan, i, K::LParen).then(|| scan.close_within(i, 3)).flatten() { i = c + 1; }
        return Some(i);
    }
    if t0.kind != K::Number || t0.len > 5 { return None; }
    let mut e = cur::scan_prov_id(scan, start, scan.text.len(), PROV_SPEC)?;
    while e >= start + 3 && scan.is_kind(e - 1, K::RParen) && scan.is_kind(e - 3, K::LParen) && scan.tokens[e - 3].has(F::SPACE_BEFORE) && scan.tokens[e - 2].has(F::HAS_UPPER) { e -= 3; }
    Some(e)
}
