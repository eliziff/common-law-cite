//! Stage 2b: Token-driven right attachment (pinpoints, parentheticals, explicit short names,
//! editorial brackets) and left attachment (case styles, statute titles, work titles, signals)
//! over `&DocScan` with zero regex execution on the hot path.

use crate::model::{Authority, ParentheticalKind as ParK, PinpointKind as PK};
use crate::registry::registry;
use crate::text::{contains_any_ascii_ci as has_any, contains_ascii_ci as has_ci, ends_ascii_ci, matches_ascii_ci as mci, starts_ascii_ci as starts_ci, without_article};
use crate::v2::ir::{ByteSpan as BS, CaseCite, CiteKind as CK, LegCite, ParsedCite, ParsedParen, ParsedPin, RefCite, SecCite};
use crate::v2::lex::{tok_flags as F, DocScan, TokKind as K, Token};
use crate::v2::parse::cur::{close_le, is_no_nl, is_non_yr_num, is_tight, is_tight_dot, skip_tight_dot, MONARCH_ABBREVS, NO_KW, ORD_KW};
use crate::v2::parse::secondary::{is_book_chapter_context, scan_url_end, trim_url_trail};
use crate::v2::parse::ParseOutput;
use crate::v2::vocab::{is_month, sflags, vocab};

// Standard titles first (..13); extended adds DCJ/LCJ/SCJ/PCA/VC.
const JUDGE_TITLES: &[&str] = &["J", "JJ", "CJ", "CJC", "LJ", "LJJ", "MR", "JA", "JJA", "P", "ACJ", "LC", "VP", "DCJ", "LCJ", "SCJ", "PCA", "VC"];
const COMMONWEALTH_COURTS: &[&str] = &[
    "CA", "HC", "SCA", "CC", "Ch", "QB", "KB", "LAC", "CFI", "GP", "WCC", "HCD", "AD", "OJ", "AJ", "KLR", "PC", "HL", "FC", "SC", "LC", "IH", "GJ", "Scot", "HCK", "COA", "HKPC", "ACHPR", "UgHC",
    "HC of A", "JM PC", "TT CA", "BB CA", "SLU CA", "TT PC", "KN SC", "Court of Final Appeal", "HCA", "FCA", "FCCA", "NSWCA", "NSWSC", "NSWCCA", "VSCA", "VSC", "QCA", "QSC", "WASCA", "SASC",
    "TASSC", "ACTSC", "NTSC", "EWCA", "EWHC", "UKSC", "UKPC", "SCC", "ONCA", "ONSC", "BCCA", "BCSC", "ABCA", "ABKB", "ABQB", "QCCA", "QCCS", "MBCA", "SKCA", "NSCA", "NBCA", "NLCA", "PECA", "SGCA",
    "SGHC", "HKCFA", "HKCA", "HKCFI", "CCJ", "SCJ", "Master", "C.A", "H.C", "S.C", "P.C", "H.L", "F.C", "Q.B", "S.C.J", "F.C.T.D", "Ont. Master", "Ont. H.C.J", "Ont. C.A", "Ont. Div. Ct", "Ont. Gen. Div", "Ont. S.C.J", "N.S. Co. Ct", "B.C.S.C", "B.C.C.A", "India", "UK", "BB", "VC", "TT", "DM", "RSA",
];
const COURT_SUBSTRS: &[&[u8]] = &[b"court of appeal", b"supreme court", b"high court", b"federal court", b"privy council", b"house of lords", b"constitutional court"];
const COURT_SUFFIXES: &[&str] = &[" master", " co. ct", " div. ct", " gen. div", " h.c.j", " s.c.j", " f.c.t.d", " c.a", " q.b"];
const BENCH_CODES: &[&str] = &["DB", "FB", "SB", "CB", "Mad", "Bom", "Cal", "Del", "All", "Ker", "Kar", "Guj", "Raj", "Pat", "Ori", "Gau", "MP", "AP", "HP", "SC", "HC", "CA"];
const UN_DOC_PREFIXES: &[&str] = &["un doc", "u.n. doc", "a/res/", "a/conf", "a/hrc/", "a/c.", "s/res/", "e/cn.4/", "e/c.12/", "fccc/"];
const TREATY_BODY_PREFIXES: &[&str] = &["cat/c/", "ccpr/c/", "crc/c/", "cedaw/c/", "cerd/c/", "crpd/c/"];
const SUBORD_CUES: &[&[u8]] = &[b"giving effect to", b"implementing ", b"amending ", b"repealing ", b"supplementing ", b"derogating from"];
const CASE_LEAD_STOPPERS: &[&str] = &["held", "decided", "stated", "noted", "explained", "observed", "found", "concluded", "ruled", "confirmed", "reaffirmed", "affirmed", "reversed", "overruled", "approved", "adopted", "rejected", "applied", "followed", "distinguished", "cited", "quoted", "discussed", "examined", "considered", "recognized", "established", "clarified", "compare", "contra", "accord", "citing", "quoting", "following", "applying", "distinguishing", "overruling", "per", "under", "between", "against", "wherein", "where", "which", "that", "when", "while", "although", "because", "since", "unless"];
const SIGNAL_OR_PROSE_LEAD: &[&str] = &["See", "Cf", "Compare", "Comparer", "Contra", "Accord", "Citing", "Quoting", "Following", "Applying", "Distinguishing", "Overruling", "Voir", "Consider", "In", "As", "For", "Under", "By", "From", "With", "Thus", "However", "Similarly", "Likewise", "Indeed", "Moreover", "Furthermore", "Finally", "Eg", "After", "Before", "Also", "But", "Yet", "And", "Or", "Nor", "Later", "Earlier", "Subsequently", "Previously", "Thereafter", "Meanwhile", "Alternatively", "Instead", "Otherwise", "Accordingly", "Consequently", "Nonetheless", "Nevertheless", "Therefore", "Additionally", "Specifically", "Notably", "Importantly", "Significantly"];
const SINGLE_PARTY_STOP: &[&str] = &["court", "tribunal", "judge", "justice", "appeal", "decision", "case", "cases", "judgment", "judgement", "order", "note", "notes", "para", "paras", "section", "act", "code", "rule", "rules", "part", "held", "citing", "quoting", "following", "applied", "distinguished", "referred", "noted", "considered", "discussed", "lord", "sir", "chief", "mr", "mrs", "ms", "dr", "hon", "per", "between", "appellant", "respondent", "plaintiff", "defendant", "petitioner", "applicant", "date", "heard", "decided", "delivered", "filed", "coram", "citation"];
const PARTY_LOWER_CONNS: &[&str] = &["of", "the", "and", "for", "others", "another", "anor", "ors", "de", "la", "du", "des", "le", "les", "et", "al", "van", "von", "ex", "rel", "s", "d", "l", "aux", "au", "sur", "plc", "t", "a"];
const FR_INST_ADJ: &[&str] = &["scolaire", "francophone", "nationale", "municipale", "générale", "generale"];
const BRACKET_SHORT_STOP: &[&str] = &["at", "in", "on", "of", "by", "to", "for", "or", "and", "see", "cf", "id", "ibid", "para", "paras", "sec", "s", "ss", "art", "p", "pp"];
const PRE_LOC_CUES: &[&str] = &["of", "to", "in", "under", "from", "the", "that", "this", "said", "present", "existing", "amended", "revised", "de", "du", "des", "la", "le", "les", "d", "l", "au", "aux", "dans", "sur", "schedule", "preamble"];
const LATIN_SUBDIVS: &[&str] = &["bis", "ter", "quater", "quinquies"];
// Bibliographic URL cues first (..5).
const URL_GAP_CUES: &[&str] = &["available at", "available on", "retrieved from", "online", "online at", "available", "doi", "url", "at", "link", "see", "via"];
const PAREN_RECORD_KW: &[&str] = &["record", "transcript", "transcripts", "transcription", "transcriptions", "webcast", "rollo", "exhibit", "affidavit", "brief", "factum", "appendix", "motion", "pleading"];
const PAREN_EXPL_KW: &[&str] = &["overruling", "affirming", "reversing", "remanding", "vacating", "modifying", "citing", "quoting", "following", "distinguishing", "applying", "explaining", "en", "plurality", "dissenting", "concurring", "memorandum", "per", "endorsement", "reasons", "concession", "obiter", "dicta", "unreported"];
const SUPRA_TRAIL_NOUNS: &[&str] = &["transcript", "record", "exhibit", "affidavit", "brief", "factum", "order", "report", "decision", "judgment", "judgement", "ruling", "opinion", "memorandum", "letter", "motion", "appendix"];
const SHORT_STYLE_STOP: &[&str] = &["the", "and", "for", "ltd", "inc", "pty", "corp", "llc"];

// -- Shared Zero-Cost Helpers --
#[inline(always)] fn in_lim(toks: &[Token], i: usize, lim: usize) -> bool { i < toks.len() && (toks[i].start as usize) < lim }
#[inline(always)] fn in_lim_nb(toks: &[Token], i: usize, lim: usize) -> bool { in_lim(toks, i, lim) && !toks[i].has(F::BLANK_LINE_BEFORE) }
#[inline(always)] fn is_judge_title(w: &str, ext: bool) -> bool { (if ext { JUDGE_TITLES } else { &JUDGE_TITLES[..13] }).contains(&w) }
#[inline(always)] fn is_qclose(t: Token) -> bool { matches!(t.kind, K::QuoteClose | K::QuoteStraight) }
#[inline(always)] fn union_opt(dst: &mut Option<BS>, sp: BS) { *dst = Some(dst.map_or(sp, |p| p.union(sp))); }
#[inline(always)] fn subspan(outer: BS, raw: &str, needle: &str) -> Option<BS> { let r = raw.find(needle)?; Some(BS::new(outer.start as usize + r, outer.start as usize + r + needle.len())) }
#[inline(always)] fn skip_paren_left(scan: &DocScan<'_>, floor_tok: usize, cur: usize, max_toks: usize) -> Option<usize> { scan.matching_open(cur - 1).filter(|&o| o >= floor_tok && cur - o <= max_toks) }
#[inline(always)] fn prev_kept(keep: &[bool], mut k: usize) -> Option<usize> { while k > 0 { k -= 1; if keep[k] { return Some(k); } } None }
#[inline(always)] fn gap_between<'a>(text: &'a str, cites: &[ParsedCite], a: usize, b: usize, max_len: usize) -> Option<&'a str> { let (pe, cs) = (cites[a].full_span.end as usize, cites[b].span.start as usize); (pe <= cs && cs - pe <= max_len).then(|| &text[pe..cs]) }
#[inline(always)] fn skip_section_sym(scan: &DocScan<'_>, i: usize) -> Option<usize> { scan.is_kind(i, K::Section).then(|| scan.skip_opt(i + 1, K::Section)) }
#[inline(always)] fn skip_as_amended(scan: &DocScan<'_>, i: usize) -> Option<usize> { (scan.is_word_ci(i, "as") && scan.is_word_ci(i + 1, "amended")).then_some(i + 2) }
#[inline] fn run_merge_pass(out: &mut ParseOutput, f: impl FnOnce(&mut [ParsedCite], &mut Vec<ParsedPin>, &mut [bool])) {
    if out.cites.len() < 2 { return; }
    out.keep.clear(); out.keep.resize(out.cites.len(), true);
    f(&mut out.cites, &mut out.pins, &mut out.keep);
    if !out.keep.iter().all(|&k| k) { let (mut k, keep) = (0usize, &out.keep); out.cites.retain(|_| { let r = keep[k]; k += 1; r }); }
}
#[inline] fn fill_opt<T>(dst: &mut Option<T>, src: Option<T>) { if dst.is_none() { *dst = src; } }
#[inline(always)] fn is_pin_term(t: Token) -> bool { matches!(t.kind, K::LParen | K::Comma | K::Dot | K::Semi | K::Dash | K::RParen) }
#[inline(always)] fn prev2_nonprose_cap(scan: &DocScan<'_>, floor_tok: usize, cur: usize) -> bool { cur >= floor_tok + 2 && scan.is_cap(cur - 2) && !is_prose_lead(scan, cur - 2) }
#[inline] fn merge_dkt_pair(text: &str, cites: &mut [ParsedCite], a: usize, b: usize) -> Option<usize> {
    let (ca, cb) = (cites[a], cites[b]);
    let gap = text.get(ca.full_span.end as usize..cb.span.start as usize).unwrap_or("x");
    if gap.contains("\n\n") || gap.contains(';') { return None; }
    let gt = gap.trim();
    if matches!(ca.kind, CK::Case(CaseCite::Docket { .. })) && gt == "," && matches!(cb.kind, CK::Case(CaseCite::Database { service, .. }) if { let s = service.slice(text); s == "WL" || has_ci(s, b"lexis") }) { cites[b].span.start = ca.span.start; cites[b].full_span.start = ca.full_span.start; return Some(a); }
    if matches!(ca.kind, CK::Case(CaseCite::Neutral { .. })) && matches!(cb.kind, CK::Case(CaseCite::Docket { .. })) && gt == "(" && text.as_bytes().get(cb.full_span.end as usize) == Some(&b')') { cites[a].full_span.end = cb.full_span.end + 1; return Some(b); }
    None
}
#[inline] pub(crate) fn merge_sorted_spans(v: &mut Vec<BS>) {
    if v.len() <= 1 { return; }
    v.sort_unstable_by_key(|s| (s.start, s.end));
    let mut w = 0usize;
    for r in 0..v.len() { let s = v[r]; if w > 0 && s.start <= v[w - 1].end { v[w - 1].end = v[w - 1].end.max(s.end); } else { v[w] = s; w += 1; } }
    v.truncate(w);
}
#[inline] fn gap_is_clean(text: &str, a_end: u32, b_start: u32, allow_dot: bool, allow_nl: bool) -> bool {
    text.get(a_end as usize..b_start as usize).is_some_and(|gap| (allow_nl || !gap.contains('\n')) && gap.trim_matches(|c: char| c.is_whitespace() || c == ',' || (allow_dot && c == '.')).is_empty())
}
#[inline(always)] fn skip_close_in(scan: &DocScan<'_>, open: usize, max_toks: usize, lim: usize) -> Option<usize> { scan.close_within(open, max_toks).filter(|&c| scan.tokens[c].end() <= lim) }
#[inline(always)] fn is_prose_lead(scan: &DocScan<'_>, i: usize) -> bool { SIGNAL_OR_PROSE_LEAD.contains(&scan.tokens[i].slice(scan.text)) }
#[inline(always)] fn next_pin_label(scan: &DocScan<'_>, at: usize, lim: usize, need_lim: bool) -> Option<(PK, usize)> {
    (in_lim_nb(&scan.tokens, at, lim) && scan.tokens[at].kind == K::Word).then(|| match_tail_pin_label(scan, at, scan.tokens[at].slice(scan.text))).flatten().filter(|&(_, al)| !need_lim || in_lim(&scan.tokens, al, lim))
}
#[inline] fn find_paren_short(text: &str, cite: &ParsedCite, parens: &[ParsedParen], style: &str, max_len: usize, allow_case_suffix: bool) -> Option<BS> {
    if cite.parens_len == 0 { return None; }
    let (ps, pe) = (cite.parens_start as usize, (cite.parens_start as usize + cite.parens_len as usize).min(parens.len()));
    parens[ps..pe].iter().filter(|pr| pr.kind == ParK::Explanatory).find_map(|pr| {
        let raw = pr.content.slice(text);
        if allow_case_suffix { subspan(pr.content, raw, valid_short_paren_label(raw, style, max_len, true)?) }
        else { valid_short_paren_label(raw, style, max_len, false).map(|_| pr.content) }
    })
}
#[inline] fn finish_prepend_pins(pins: &mut Vec<ParsedPin>, cite: &mut ParsedCite, new_start: u32, old_ps: usize, old_pe: usize, pre_pincite: Option<BS>) {
    let added = pins.len() - new_start as usize;
    if old_pe > old_ps { pins.extend_from_within(old_ps..old_pe); }
    cite.pins_start = new_start; cite.pins_len = (added + (old_pe - old_ps)).min(u16::MAX as usize) as u16;
    fill_opt(&mut cite.pin_cite_span, pre_pincite);
}
/// Zero-alloc prepend of pins `[pre_ps..pre_pe)` in front of `cite`'s existing pins.
#[inline] fn prepend_pins(pins: &mut Vec<ParsedPin>, cite: &mut ParsedCite, pre_ps: usize, pre_pe: usize, pre_pincite: Option<BS>) {
    if pre_pe <= pre_ps { return; }
    let (old_ps, old_pe, new_start) = (cite.pins_start as usize, cite.pins_start as usize + cite.pins_len as usize, pins.len() as u32);
    pins.extend_from_within(pre_ps..pre_pe);
    finish_prepend_pins(pins, cite, new_start, old_ps, old_pe, pre_pincite);
}
#[inline] fn spans_enclose(sorted: &[BS], sp: BS, skip_self: Option<BS>, strict: bool, max_back: u32) -> bool {
    let mut idx = sorted.partition_point(|s| s.start <= sp.start);
    while idx > 0 { idx -= 1; let o = sorted[idx]; if o.end >= sp.end { if skip_self != Some(o) && (!strict || o.start < sp.start || sp.end < o.end) { return true; } } else if sp.start - o.start > max_back { break; } }
    false
}
#[inline] fn is_bad_case_stat_pin(text: &str, phrase: BS, pins: &[ParsedPin]) -> bool {
    !phrase.slice(text).starts_with('\u{00a7}') && !pins.is_empty() && pins.iter().all(|p| matches!(p.kind, PK::Section | PK::Article | PK::Regulation | PK::Subsection | PK::Clause))
}
#[inline] fn is_bracket_decimal(scan: &DocScan<'_>, open_i: usize, close_i: usize) -> bool {
    close_i > open_i + 2 && close_i <= open_i + 7 && (close_i - open_i) % 2 == 0 && is_non_yr_num(scan, open_i + 1, 4)
        && scan.tokens[open_i + 1..close_i].iter().enumerate().all(|(idx, tk)| if idx % 2 == 0 { tk.kind == K::Number && tk.len <= 4 } else { tk.kind == K::Dot && !tk.has(F::SPACE_BEFORE) })
}
#[inline] fn is_wrapped_sub_paren(scan: &DocScan<'_>, open_i: usize, lim: usize, allow_word: bool) -> Option<usize> {
    let (toks, c) = (&scan.tokens, scan.is_kind(open_i, K::LParen).then(|| scan.matching_close(open_i)).flatten()?);
    (c == open_i + 2 && toks[c].end() <= lim && !toks[open_i + 1].has(F::IS_YEAR) && ((toks[open_i + 1].kind == K::Number && toks[open_i + 1].len <= 3) || (allow_word && toks[open_i + 1].kind == K::Word && toks[open_i + 1].len <= 3))).then_some(c)
}
#[inline] fn is_pub_or_month_word(scan: &DocScan<'_>, i: usize) -> bool {
    scan.tokens.get(i).is_some_and(|t| t.kind == K::Word && (is_month(t.slice(scan.text)) || (t.has(F::HAS_UPPER) && vocab().first_info(t.slice(scan.text)).is_some_and(|f| f.flags & (sflags::REPORTER | sflags::JOURNAL | sflags::COURT | sflags::SERIES) != 0))))
}
#[inline] fn is_conj_tok(scan: &DocScan<'_>, i: usize) -> bool {
    scan.tokens.get(i).is_some_and(|t| t.kind == K::Amp || (t.kind == K::Word && mci(t.slice(scan.text), &["and", "or", "et"])))
}
#[inline] fn is_clean_left_boundary(scan: &DocScan<'_>, floor_tok: usize, cur: usize, allow_comma: bool) -> bool {
    if cur == floor_tok { return true; }
    let pre = scan.tokens[cur - 1];
    pre.has(F::NEWLINE_BEFORE) || scan.tokens[cur].has(F::NEWLINE_BEFORE) || matches!(pre.kind, K::Semi | K::Colon | K::LParen | K::Number)
        || (allow_comma && pre.kind == K::Comma)
        || (pre.kind == K::Dot && (!allow_comma || (cur >= floor_tok + 2 && scan.is_kind(cur - 2, K::Number))))
        || (pre.kind == K::Word && mci(pre.slice(scan.text), &["see", "also", "cf", "compare", "contra", "accord", "citing", "quoting", "eg", "in", "voir", "but", "et", "and"]))
}

fn short_content_overlap(title: &str, label: &str, require_all: bool) -> bool {
    let (mut content, mut hits) = (0usize, 0usize);
    for w in label.split(|c: char| !c.is_alphanumeric()) {
        if w.len() < 3 || mci(w, SHORT_STYLE_STOP) { continue; }
        content += 1; if has_ci(title, w.as_bytes()) { hits += 1; } else if require_all { return false; }
    }
    if require_all { content >= 1 } else { hits >= 1 }
}

fn valid_short_paren_label<'a>(raw: &'a str, style: &str, max_len: usize, allow_case_suffix: bool) -> Option<&'a str> {
    let bare = if allow_case_suffix { raw.trim().trim_matches(|c: char| matches!(c, '"' | '\'' | '\u{201c}' | '\u{201d}' | '\u{2018}' | '\u{2019}' | ' ')) } else { raw.trim() };
    if bare.len() < 3 || bare.len() > max_len || bare.contains([',', ';', ':', '(', ')', '\n']) || !bare.chars().next().is_some_and(char::is_uppercase) || (allow_case_suffix && bare.bytes().any(|b| b.is_ascii_digit())) { return None; }
    let (mut wc, mut first, mut last, mut all_ok) = (0usize, "", "", true);
    for w in bare.split_whitespace() {
        if wc == 0 { first = w; } last = w; wc += 1;
        if !allow_case_suffix && (wc > 4 || !(w.chars().next().is_some_and(char::is_uppercase) || matches!(w, "of" | "the" | "and" | "v" | "v." | "case"))) { if wc > 4 { return None; } all_ok = false; }
    }
    if wc == 0 || !all_ok || is_judge_title(last.trim_end_matches('.'), false) || registry().has_court_parenthetical(bare) { return None; }
    if allow_case_suffix && (crate::text::in_word_list("jur_paren_codes", bare) || mci(bare, &["Canada", "Ontario", "Alberta", "Quebec", "India", "Australia", "England", "Wales", "Scotland", "Ireland", "Court", "Appeal", "Supreme", "Federal", "High", "District"])) { return None; }
    if !allow_case_suffix && mci(first, &["See", "Cf", "Per", "Coram", "Unreported", "Note", "No", "Nos", "Re"]) { return None; }
    let norm = without_article(bare).trim();
    let stripped = [" case", " Case", " III", " II", " I"].iter().find_map(|s| norm.strip_suffix(s)).unwrap_or(norm).trim();
    (stripped.len() >= 3 && (has_ci(style, stripped.as_bytes()) || ((3..=8).contains(&stripped.len()) && stripped.bytes().all(|b| b.is_ascii_uppercase()) && crate::text::title_initials_match(style, stripped)) || short_content_overlap(style, stripped, true))).then_some(bare)
}

#[derive(Clone, Copy)]
enum ShortMode { Paren, Bracket, BracketFiltered }

#[inline] fn try_short_delim(scan: &DocScan<'_>, open_i: usize, close_i: usize, mode: ShortMode, is_leg: bool, cite: &ParsedCite) -> Option<BS> {
    let toks = &scan.tokens;
    extract_defined_short(scan.text, BS::new(toks[open_i + 1].start as usize, toks[close_i - 1].end()), is_leg, cite).or_else(|| {
        if matches!(mode, ShortMode::Paren) { return None; }
        let outer = BS::new(toks[open_i].start as usize, toks[close_i].end());
        let (raw, lbl) = (outer.slice(scan.text), crate::text::explicit_short_form_label(outer.slice(scan.text))?);
        (!matches!(mode, ShortMode::BracketFiltered) || !mci(lbl.trim(), BRACKET_SHORT_STOP)).then(|| subspan(outer, raw, lbl)).flatten()
    })
}

// -- Top-Level Orchestration (2 fused linear merge passes + exact stage ordering) --
/// Run right attachment, merge title+series statutes, drop absorbed bare provisions/URLs, then run left attachment.
pub fn attach_all(scan: &DocScan<'_>, options: &crate::Options, out: &mut ParseOutput) {
    let text = scan.text;
    // Fused pre-tail pass: titled->series, docket<->neutral/wl, oj->leg, un_doc->intl, unrep->case.
    run_merge_pass(out, |cites, _, keep| {
        let (mut prev, mut prev_unrep) = (0usize, false);
        for i in 1..cites.len() {
            if !keep[prev] { match prev_kept(keep, i) { Some(p) => { prev = p; prev_unrep = false; } None => { prev = i; continue; } } }
            if try_merge_titled_series(text, cites, prev, i) { keep[prev] = false; prev = i; prev_unrep = false; }
            else if let Some(d) = (!prev_unrep).then(|| merge_dkt_pair(text, cites, prev, i)).flatten() { keep[d] = false; if d == prev { prev = i; prev_unrep = false; } }
            else if try_merge_oj_or_undoc(text, cites, prev, i) { cites[prev].full_span.end = cites[prev].full_span.end.max(cites[i].full_span.end); keep[i] = false; }
            else if matches!(cites[i].kind, CK::Case(CaseCite::Unreported { .. })) && matches!(cites[prev].kind, CK::Case(CaseCite::Docket { .. } | CaseCite::Neutral { .. })) && {
                let is_sl = has_ci(cites[i].span.slice(text), b"minutes");
                gap_between(text, cites, prev, i, if is_sl { 36 } else { 6 }).is_some_and(|gap| if is_sl { (gap.trim_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '\u{2013}' | '\u{2014}' | ',' | ';')).is_empty() || !gap.contains("\n\n")) && !gap.contains(" v ") && !gap.contains(" v. ") } else { gap_is_clean(text, cites[prev].full_span.end, cites[i].span.start, false, false) })
            } { cites[prev].full_span.end = cites[prev].full_span.end.max(cites[i].full_span.end); let y = cites[i].year_num; fill_opt(&mut cites[prev].year_num, y); keep[i] = false; prev_unrep = true; }
            else { prev = i; prev_unrep = false; }
        }
    });
    // 7. Drop inner statute citations already enclosed inside a Constitution enacting clause's `full_span`.
    out.tmp_spans_a.clear();
    out.tmp_spans_a.extend(out.cites.iter().filter(|c| matches!(c.kind, CK::Leg(LegCite::Constitution { .. })) && c.full_span.end > c.span.end).map(|c| c.full_span));
    if !out.tmp_spans_a.is_empty() { let cfs = &out.tmp_spans_a; out.cites.retain(|c| !matches!(c.kind, CK::Leg(_)) || !cfs.iter().any(|&cf| cf != c.full_span && cf.start < c.span.start && c.span.end <= cf.end)); }
    attach_tails(scan, out);
    drop_absorbed_bare_provisions_and_urls(scan, out);
    // 10. Merge book edition / imprint into preceding book
    run_merge_pass(out, |cites, _, keep| {
        for i in 0..cites.len() - 1 {
            if !keep[i] { continue; }
            let (CK::Sec(SecCite::Book { edition: e1, year: y1, .. }), CK::Sec(SecCite::Book { edition: e2, year: y2, .. })) = (cites[i].kind, cites[i + 1].kind) else { continue };
            let ed_pub = e1.is_some() && y1.is_none() && e2.is_none() && y2.is_some();
            if !((e1.is_none() && e2.is_some()) || ed_pub) || !gap_is_clean(text, cites[i].full_span.end, cites[i + 1].span.start, true, false) { continue; }
            cites[i].full_span.end = cites[i].full_span.end.max(cites[i + 1].full_span.end);
            if ed_pub { cites[i].span.end = cites[i].span.end.max(cites[i + 1].span.end); }
            let (ny, next_k) = (cites[i + 1].year_num, cites[i + 1].kind); fill_opt(&mut cites[i].year_num, ny);
            if cites[i].pins_len == 0 && cites[i + 1].pins_len > 0 { cites[i].pins_start = cites[i + 1].pins_start; cites[i].pins_len = cites[i + 1].pins_len; cites[i].pin_cite_span = cites[i + 1].pin_cite_span; }
            if let (CK::Sec(SecCite::Book { edition: e1, place: pl1, publisher: pb1, year: y1, .. }), CK::Sec(SecCite::Book { edition: e2, place: pl2, publisher: pb2, year: y2, .. })) = (&mut cites[i].kind, next_k) { fill_opt(e1, e2); fill_opt(pl1, pl2); fill_opt(pb1, pb2); fill_opt(y1, y2); }
            keep[i + 1] = false;
        }
    });
    attach_styles_and_signals(scan, options, out);
    attach_parallel_short_forms(scan, out);
    attach_pre_locators(scan, out);
    demote_defined_short_form_leg_mentions(scan, out);
    // Fused post-tail pass: charter->const, case_comment->journal, titled->supra, supra->short.
    run_merge_pass(out, |cites, pins, keep| {
        let (mut prev, mut prev_prev_end) = (0usize, 0usize);
        for i in 1..cites.len() {
            if !keep[prev] { match prev_kept(keep, i) { Some(p) => prev = p, None => { prev = i; continue; } } }
            let merged = if matches!(cites[prev].kind, CK::Leg(LegCite::Titled { year: None, .. })) && cites[prev].span.slice(text).contains("Charter") && matches!(cites[i].kind, CK::Leg(LegCite::Constitution { .. })) && gap_is_clean(text, cites[prev].full_span.end, cites[i].full_span.start, false, false) {
                let (st, cs, cps, cpe, cpc) = (cites[prev].span, cites[prev].full_span.start, cites[prev].pins_start as usize, cites[prev].pins_start as usize + cites[prev].pins_len as usize, cites[prev].pin_cite_span);
                cites[i].style = Some(st); cites[i].full_span.start = cites[i].full_span.start.min(cs); prepend_pins(pins, &mut cites[i], cps, cpe, cpc); true
            } else if matches!(cites[prev].kind, CK::Case(_)) && matches!(cites[i].kind, CK::Sec(SecCite::Journal { .. })) && gap_is_clean(text, cites[prev].full_span.end, cites[i].full_span.start, false, false) {
                let floor = prev_prev_end.max(scan.para_floor(cites[prev].full_span.start as usize));
                let ok = has_any(&text[floor..cites[prev].span.start as usize], &[b"case comment", b"comment on", b"note on"]);
                if ok { let ft = tighten_sentence_floor(scan, floor, cites[prev].full_span.start as usize); let st = BS::new(scan.tokens.get(ft).map_or(floor, |t| t.start as usize), cites[prev].full_span.end as usize); cites[i].style = Some(st); cites[i].full_span.start = st.start; } ok
            } else if matches!(cites[prev].kind, CK::Leg(LegCite::Titled { .. } | LegCite::Bill { .. } | LegCite::Treaty { volume: None, number: None, .. })) && cites[prev].pins_len == 0 && cites[prev].explicit_short.is_none() && matches!(cites[i].kind, CK::Ref(RefCite::Supra { .. })) && cites[i].style.is_none() && gap_is_clean(text, cites[prev].full_span.end, cites[i].span.start, false, false) {
                cites[i].style = Some(cites[prev].span); cites[i].full_span.start = cites[prev].full_span.start; let sig = cites[prev].signal; fill_opt(&mut cites[i].signal, sig); true
            } else if matches!(cites[prev].kind, CK::Ref(RefCite::Supra { .. })) && cites[prev].style.is_some() && matches!(cites[i].kind, CK::Ref(RefCite::ShortReporter { .. })) && gap_is_clean(text, cites[prev].full_span.end, cites[i].span.start, false, true) {
                cites[i].style = cites[prev].style; cites[i].full_span.start = cites[prev].full_span.start; true
            } else { false };
            if merged { keep[prev] = false; prev = i; }
            else if matches!(cites[prev].kind, CK::Case(CaseCite::Docket { .. })) && cites[prev].style.is_none() && matches!(cites[i].kind, CK::Ref(RefCite::Supra { note: None, .. }))
                && cites[i].style.is_some_and(|st| gap_is_clean(text, cites[prev].full_span.end, st.start, false, false) && (!text[cites[prev].full_span.end as usize..st.start as usize].contains(',') || starts_ci(cites[prev].span.slice(text), &["case ", "cases ", "joined cases "])))
            {
                let (st, end, ps, pl, pcs) = (cites[i].style, cites[i].full_span.end, cites[i].pins_start, cites[i].pins_len, cites[i].pin_cite_span);
                cites[prev].style = st; cites[prev].full_span.end = cites[prev].full_span.end.max(end);
                if cites[prev].pins_len == 0 && pl > 0 { cites[prev].pins_start = ps; cites[prev].pins_len = pl; cites[prev].pin_cite_span = pcs; }
                keep[i] = false;
            } else { prev_prev_end = cites[prev].full_span.end as usize; prev = i; }
        }
    });
    drop_leg_inside_work_style_and_dangling(scan, out);
}

#[inline] fn try_merge_titled_series(text: &str, cites: &mut [ParsedCite], prev: usize, i: usize) -> bool {
    if !matches!(cites[prev].kind, CK::Leg(LegCite::Titled { .. } | LegCite::Treaty { volume: None, number: None, .. })) || cites[i].style.is_some()
        || !matches!(cites[i].kind, CK::Leg(LegCite::ChapterSeries { .. } | LegCite::Cap { .. } | LegCite::Subsidiary { .. } | LegCite::Regnal { .. } | LegCite::Numbered { .. } | LegCite::Treaty { volume: Some(_), .. } | LegCite::Treaty { number: Some(_), .. }))
    { return false; }
    let gap = text.get(cites[prev].span.end as usize..cites[i].span.start as usize).unwrap_or("x");
    let gc = gap.trim_matches(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | '['));
    let simple = !gap.contains("\n\n") && (gc.is_empty() || mci(gc, &["imp.", "imp", "(imp.)", "(imp)"]) || (gc.len() <= 24 && ((gc.starts_with('(') && gc.ends_with(')') && crate::v2::identity::is_jur_paren_text(&gc[1..gc.len() - 1])) || crate::text::strip_prefix_ascii_ci(gc, "of ").is_some_and(|r| r.chars().next().is_some_and(char::is_uppercase) && !r.contains(';')))));
    let date_gap = matches!(cites[i].kind, CK::Leg(LegCite::Treaty { .. })) && gap.len() <= 130 && !gap.contains("\n\n") && !gap.contains(';') && (gap.trim_start().starts_with([',', '.', '(']) || gap.trim_end().ends_with([',', '.', ')']));
    if !simple && !date_gap { return false; }
    let mut st = cites[prev].span;
    if !gc.is_empty() && !date_gap && gap.ends_with([',', '(', '[']) { let te = text[st.start as usize..cites[i].span.start as usize].trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | '[')).len(); if te > st.len() { st = BS::new(st.start as usize, st.start as usize + te); } }
    cites[i].style = Some(st); cites[i].full_span.start = st.start;
    let nb = text.as_bytes().get(cites[i].full_span.end as usize);
    if (gap.contains('(') && nb == Some(&b')')) || (gap.contains('[') && nb == Some(&b']')) { cites[i].full_span.end += 1; }
    true
}
#[inline] fn try_merge_oj_or_undoc(text: &str, cites: &[ParsedCite], prev: usize, i: usize) -> bool {
    if matches!(cites[prev].kind, CK::Leg(_)) && matches!(cites[i].kind, CK::Leg(LegCite::Eu { series, .. }) if { let s = series.slice(text); s.starts_with("OJ") || s.starts_with("O.J") || starts_ci(s, &["official journal"]) })
        && gap_between(text, cites, prev, i, 200).is_some_and(|gap| !gap.contains(';') && !gap.contains("\n\n") && !gap.contains(". ") && !gap.contains(".\n") && !gap.contains(".\r") && !(gap.contains('/') || (gap.bytes().filter(|&b| b == b',').count() >= 2 && gap.split(',').skip(1).any(|seg| { let st = seg.trim(); st.as_bytes().first().is_some_and(u8::is_ascii_uppercase) && !starts_ci(st, &["OJ", "O.J", "Official Journal", "No", "Part", "Title", "Chapter", "Annex", "Protocol"]) })))) { return true; }
    if !matches!(cites[i].kind, CK::Leg(LegCite::Subsidiary { .. })) { return false; }
    let (sp, is_tb) = (cites[i].span.slice(text), starts_ci(cites[i].span.slice(text), TREATY_BODY_PREFIXES));
    (is_tb || starts_ci(sp, UN_DOC_PREFIXES))
        && if is_tb { matches!(cites[prev].kind, CK::Leg(LegCite::Treaty { .. } | LegCite::Numbered { .. } | LegCite::Titled { .. })) && (has_any(cites[prev].span.slice(text), &[b"general comment", b"general recommendation", b"views"]) || matches!(cites[prev].kind, CK::Leg(LegCite::Numbered { .. }))) } else { matches!(cites[prev].kind, CK::Leg(LegCite::Treaty { .. } | LegCite::Numbered { .. })) }
        && gap_between(text, cites, prev, i, 85).is_some_and(|gap| !gap.contains(';') && !gap.contains("\n\n") && !gap.contains(" and "))
}

fn demote_defined_short_form_leg_mentions(scan: &DocScan<'_>, out: &mut ParseOutput) {
    out.tmp_defined.clear(); out.tmp_seen_titles.clear();
    let eq_title = |a: BS, b: &str| without_article(a.slice(scan.text)).trim().eq_ignore_ascii_case(b);
    for c in &mut out.cites {
        let demotable = match c.kind { CK::Leg(LegCite::Titled { year: None, jur_paren: None, authority }) => Some(authority), CK::Leg(LegCite::Treaty { volume: None, number: None, year: None, .. }) => Some(Authority::Treaty), _ => None };
        if let Some(authority) = demotable {
            let sp = without_article(c.span.slice(scan.text)).trim();
            if c.explicit_short.is_none() && out.tmp_defined.iter().any(|&d| eq_title(d, sp)) { c.kind = CK::Ref(RefCite::PreOfNamed { authority }); fill_opt(&mut c.style, Some(c.span)); continue; }
            if sp.len() >= 3 && !out.tmp_seen_titles.iter().any(|&s| eq_title(s, sp)) { out.tmp_seen_titles.push(c.span); }
        }
        if let Some(es) = matches!(c.kind, CK::Leg(_)).then_some(c.explicit_short).flatten() {
            let lbl = without_article(es.slice(scan.text)).trim();
            if lbl.len() >= 2 && !out.tmp_seen_titles.iter().any(|&s| eq_title(s, lbl)) && !out.tmp_defined.iter().any(|&d| eq_title(d, lbl)) { out.tmp_defined.push(es); }
        }
    }
}
fn attach_parallel_short_forms(scan: &DocScan<'_>, out: &mut ParseOutput) {
    if out.cites.len() < 2 { return; }
    let toks = &scan.tokens;
    for i in 1..out.cites.len() {
        if !matches!(out.cites[i].kind, CK::Case(_)) || out.cites[i].style.is_some() || out.cites[i].explicit_short.is_some() { continue; }
        let (mut lead_style, mut cur_s, mut k) = (None, out.cites[i].span.start as usize, i);
        while k > 0 {
            k -= 1; let prev = &out.cites[k]; let pe = prev.full_span.end as usize;
            if !matches!(prev.kind, CK::Case(_)) || pe > cur_s || cur_s - pe > 140 { break; }
            let gap = &scan.text[pe..cur_s];
            if gap.contains("\n\n") || gap.contains(". ") || gap.trim_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '[' | ']')).len() > 24 { break; }
            if let Some(st) = prev.style { lead_style = Some(st.slice(scan.text)); break; }
            cur_s = prev.span.start as usize;
        }
        let Some(lead_st) = lead_style else { continue };
        if let Some(sp) = find_paren_short(scan.text, &out.cites[i], &out.parens, lead_st, 42, true) { out.cites[i].explicit_short = Some(sp); continue; }
        let (next_t, lim) = (scan.tok_after_byte(out.cites[i].full_span.end as usize), out.cites.get(i + 1).map_or(scan.text.len(), |nx| nx.full_span.start.min(nx.span.start) as usize));
        if let Some(cl) = (next_t < toks.len() && toks[next_t].kind == K::LParen && !toks[next_t].has(F::BLANK_LINE_BEFORE)).then(|| skip_close_in(scan, next_t, 8, lim)).flatten() {
            let raw_sp = scan.tok_span(next_t + 1, cl); let raw = raw_sp.slice(scan.text);
            if let Some(sp) = valid_short_paren_label(raw, lead_st, 42, true).and_then(|l| subspan(raw_sp, raw, l)) { out.cites[i].explicit_short = Some(sp); out.cites[i].full_span.end = toks[cl].end() as u32; }
        }
    }
}
#[inline] fn is_book_imprint(c: &ParsedCite) -> bool {
    matches!(c.kind, CK::Sec(SecCite::Book { place: Some(_), .. } | SecCite::Book { publisher: Some(_), .. }))
}
fn drop_leg_inside_work_style_and_dangling(scan: &DocScan<'_>, out: &mut ParseOutput) {
    let text = scan.text;
    out.tmp_spans_a.clear(); out.tmp_spans_b.clear(); out.tmp_spans_c.clear();
    let mut work_styles: Vec<BS> = Vec::new();
    for c in &out.cites {
        match c.kind {
            CK::Sec(SecCite::Journal { .. } | SecCite::Book { .. }) => {
                let s = c.style.map_or(c.span.start as usize, |st| st.start as usize);
                let ext_s = if matches!(c.kind, CK::Sec(SecCite::Journal { .. })) { let lo = crate::text::window_start(text, s, 140); let after_semi = text[lo..c.span.start as usize].rfind(';').map_or(lo, |p| lo + p + 1); if text[after_semi..c.span.start as usize].contains('(') { after_semi } else { s } } else { s };
                out.tmp_spans_a.push(BS::new(ext_s, c.full_span.end as usize));
                if matches!(c.kind, CK::Sec(SecCite::Journal { .. })) || is_book_imprint(c) {
                    if let Some(st) = c.style { work_styles.push(st); }
                }
            }
            CK::Sec(SecCite::Url { .. }) => {
                if let Some(st) = c.style { work_styles.push(st); }
            }
            CK::Leg(_) if c.full_span.len() > 8 => out.tmp_spans_b.push(c.full_span),
            _ => {}
        }
        if let Some(u) = c.url_span.or_else(|| matches!(c.kind, CK::Sec(SecCite::Url { .. })).then_some(c.span)) { out.tmp_spans_c.push(u); }
    }
    merge_sorted_spans(&mut out.tmp_spans_a);
    merge_sorted_spans(&mut work_styles);
    out.tmp_spans_b.sort_unstable_by_key(|s| (s.start, std::cmp::Reverse(s.end)));
    merge_sorted_spans(&mut out.tmp_spans_c);
    let (works, legs, urls) = (&out.tmp_spans_a, &out.tmp_spans_b, &out.tmp_spans_c);
    out.cites.retain(|c| {
        if !matches!(c.kind, CK::Sec(SecCite::Url { .. })) && spans_enclose(urls, c.span, None, false, u32::MAX) { return false; }
        if matches!(c.kind, CK::Leg(LegCite::Titled { year: None, .. } | LegCite::Constitution { year: None })) && spans_enclose(works, c.span, None, false, u32::MAX) { return false; }
        if matches!(c.kind, CK::Leg(_)) && {
            let mut idx = work_styles.partition_point(|s| s.start <= c.span.start);
            let mut enclosed = false;
            while idx > 0 {
                idx -= 1;
                let st = work_styles[idx];
                if st.end >= c.span.end && without_article(st.slice(text)).len() > without_article(c.full_span.slice(text)).len() { enclosed = true; break; }
            }
            enclosed
        } { return false; }
        if matches!(c.kind, CK::Leg(_)) && spans_enclose(legs, c.span, Some(c.full_span), true, 300) { return false; }
        if matches!(c.kind, CK::Sec(SecCite::Book { edition: None, .. })) && c.style.is_none() && c.span.slice(text).starts_with('(') { return false; }
        if c.diagnostic_reason == "book_edition_grammar" && c.style.is_none() { return false; }
        !(matches!(c.kind, CK::Ref(RefCite::Supra { note: None, .. })) && c.style.is_none() && c.pins_len == 0 && c.parens_len == 0)
    });
}

// -- 1. Right Attachment (pinpoints, parentheticals, explicit short names) --
fn attach_tails(scan: &DocScan<'_>, out: &mut ParseOutput) {
    let n = out.cites.len(); if n == 0 { return; }
    out.next_hard_start.clear(); out.next_hard_start.resize(n, scan.text.len());
    let mut cur_hard = scan.text.len();
    for i in (0..n).rev() {
        out.next_hard_start[i] = cur_hard;
        if !matches!(out.cites[i].kind, CK::Ref(RefCite::BareProvision) | CK::Sec(SecCite::Url { .. })) { cur_hard = out.cites[i].span.start as usize; }
    }
    for i in 0..n { if !matches!(out.cites[i].kind, CK::Ref(RefCite::BareProvision)) { attach_one_tail(scan, &mut out.cites[i], out.next_hard_start[i], &mut out.pins, &mut out.parens); } }
}

pub(crate) fn attach_one_tail(
    scan: &DocScan<'_>, cite: &mut ParsedCite, limit_byte: usize,
    pins_arena: &mut Vec<ParsedPin>, parens_arena: &mut Vec<ParsedParen>,
) {
    let toks = &scan.tokens;
    let existing_pins = cite.pins_len > 0;
    let (pins_start, parens_start) = (if existing_pins { cite.pins_start } else { pins_arena.len() as u32 }, parens_arena.len() as u32);
    let (mut cur, mut end_byte, mut pin_cite_span) = (scan.tok_after_byte(cite.full_span.end as usize), cite.full_span.end as usize, cite.pin_cite_span);
    let is_leg = cite.kind.authority().is_legislation() || cite.kind.authority() == Authority::Treaty;
    let allow_bare_page = matches!(cite.kind, CK::Case(CaseCite::Reporter { .. } | CaseCite::Neutral { .. } | CaseCite::CanLii { .. }) | CK::Sec(SecCite::Journal { .. } | SecCite::Book { .. }) | CK::Ref(RefCite::Ibid | RefCite::Supra { .. }));
    let (is_book_imprint, is_ibid_or_supra, is_ibid) = (matches!(cite.kind, CK::Sec(SecCite::Book { .. })), matches!(cite.kind, CK::Ref(RefCite::Ibid | RefCite::Supra { .. })), matches!(cite.kind, CK::Ref(RefCite::Ibid)));
    let cite_start_page: Option<u32> = match cite.kind { CK::Case(CaseCite::Reporter { page, .. }) | CK::Sec(SecCite::Journal { page: Some(page), .. }) => page.slice(scan.text).parse().ok(), _ => None };
    let is_oscola_n = matches!(cite.kind, CK::Ref(RefCite::Supra { note: Some(_), .. })) && cite.span.slice(scan.text).starts_with('(');
    let push_paren = |arena: &mut Vec<ParsedParen>, cite: &mut ParsedCite, open: usize, close: usize, kind: ParK, opt_yr: Option<i32>| {
        let ce = toks[close].end(); fill_opt(&mut cite.year_num, opt_yr);
        arena.push(ParsedParen { kind, span: BS::new(toks[open].start as usize, ce), content: scan.tok_span(open + 1, close) }); (close + 1, ce)
    };
    for round in 0..8 {
        if !in_lim(toks, cur, limit_byte) || (toks[cur].has(F::BLANK_LINE_BEFORE) && !(matches!(cite.kind, CK::Leg(LegCite::Code { .. })) && is_wrapped_sub_paren(scan, cur, limit_byte, false).is_some())) { break; }
        if round == 0 && matches!(cite.kind, CK::Leg(LegCite::Cap { .. } | LegCite::Regnal { .. })) && toks[cur].kind == K::RParen && toks[cur].end() <= limit_byte { end_byte = toks[cur].end(); cur += 1; continue; }
        if toks[cur].kind == K::Dot { if let Some((nc, ne, usp)) = try_consume_online_link_tail(scan, cur, limit_byte, true) { cur = nc; end_byte = ne; fill_opt(&mut cite.url_span, Some(usp)); continue; } break; }
        if toks[cur].kind == K::Semi { break; }
        // (a0) Code subsection tail (`et seq.`, `and (d)`, `(a)(2)`)
        if matches!(cite.kind, CK::Leg(LegCite::Code { .. })) {
            let sub_res = if scan.is_word_ci(cur, "et") && scan.is_word_ci(cur + 1, "seq") { Some((skip_tight_dot(scan, cur + 2), false)) }
                else if scan.is_word_any(cur, &["and", "or"]) && scan.is_kind(cur + 1, K::LParen) { skip_close_in(scan, cur + 1, 3, limit_byte).map(|c| (c + 1, false)) }
                else if scan.is_kind(cur, K::LParen) { skip_close_in(scan, cur, 3, limit_byte).filter(|&c| !toks[cur + 1].has(F::IS_YEAR) && (!toks[cur].has(F::SPACE_BEFORE) || (c == cur + 2 && toks[cur + 1].len <= 3))).map(|c| (c + 1, toks[cur].has(F::NEWLINE_BEFORE))) }
                else { None };
            if let Some((ne, was_nl)) = sub_res {
                let sub_start = toks[cur].start as usize; end_byte = toks[ne - 1].end(); cur = ne;
                if was_nl && pin_cite_span.is_none() && sub_start.saturating_sub(cite.span.end as usize) <= 4 { cite.span.end = end_byte as u32; } else { union_opt(&mut pin_cite_span, BS::new(sub_start, end_byte)); }
                continue;
            }
        }
        // (a0b) UK regnal chapter + reprint clause
        if matches!(cite.kind, CK::Leg(_)) && toks[cur].kind == K::Comma {
            let q = cur + 1;
            if let Some(cr) = (scan.is_num_le(q, 2) && scan.is_kind(q + 1, K::Amp) && scan.is_num_le(q + 2, 2) && scan.is_word_any(q + 3, MONARCH_ABBREVS)).then(|| scan.skip_label_dot(scan.skip_comma(scan.skip_dot(q + 4)), &["c", "ch"])).flatten().filter(|&cr| scan.is_kind(cr, K::Number)) { cur = cr + 1; end_byte = toks[cr].end(); continue; }
            if scan.is_word_ci(q, "reprinted") && scan.is_word_ci(q + 1, "in") {
                let mut r = q + 2; while r < toks.len() && !toks[r].has(F::BLANK_LINE_BEFORE) && !matches!(toks[r].kind, K::Semi | K::Dot) { r += 1; }
                if r > q + 2 { cur = r; end_byte = toks[r - 1].end(); continue; }
            }
        }
        // (a1) Trailing online/archive link tail + `as amended, <pin>`
        if !is_authored_bib_leg_title(scan, cite) { if let Some((nc, ne, usp)) = try_consume_online_link_tail(scan, cur, limit_byte, false) { cur = nc; end_byte = ne; fill_opt(&mut cite.url_span, Some(usp)); continue; } }
        if let Some((nc, ne, phr)) = (is_leg && toks[cur].kind == K::Comma).then(|| skip_as_amended(scan, cur + 1)).flatten().filter(|&aa| scan.is_kind(aa, K::Comma) && in_lim(toks, aa, limit_byte)).and_then(|aa| try_consume_pinpoint_group(scan, aa, limit_byte, PinGroupOpts::LEG, pins_arena)) { cur = nc; end_byte = ne; union_opt(&mut pin_cite_span, phr); continue; }
        // (a) Pinpoint group or seeded continuation
        let ibid_bare_ok = is_ibid && round == 0 && toks[cur].has(F::SPACE_BEFORE) && !(toks[cur].kind == K::Number && toks.get(cur + 1).is_some_and(|nx| !nx.has(F::SPACE_BEFORE) && nx.kind == K::Word)) && !(scan.text.as_bytes().get((cite.span.end as usize).saturating_sub(1)) == Some(&b'.') && toks[cur].kind == K::Number && (toks[cur].has(F::NEWLINE_BEFORE) || scan.is_cap(cur + 1)));
        let book_bare_ok = is_book_imprint && round == 0 && toks[cur].has(F::SPACE_BEFORE);
        if !existing_pins || round > 0 {
            let pbt = pins_arena.len();
            let opts = PinGroupOpts { allow_bare_page, allow_oscola_bare: (is_oscola_n && round == 0) || book_bare_ok || ibid_bare_ok, is_leg, check_other_inst: true, cite_start_page };
            if let Some((nc, ne, phr)) = try_consume_pinpoint_group(scan, cur, limit_byte, opts, pins_arena) {
                if cite.kind.authority() == Authority::Case && is_bad_case_stat_pin(scan.text, phr, &pins_arena[pbt..]) { pins_arena.truncate(pbt); }
                else {
                    let absorbed_ch = round == 0 && pins_arena.len() == pbt + 1 && matches!(cite.kind, CK::Sec(SecCite::Book { chapter: true, page: None, .. })) && toks[cur].kind != K::Comma && pins_arena[pbt].kind == PK::Page && !starts_ci(phr.slice(scan.text), &["at ", "p.", "p ", "pp.", "pp "]) && pins_arena[pbt].last.is_none_or(|ls| matches!((pins_arena[pbt].first.slice(scan.text).parse::<u32>().ok(), ls.slice(scan.text).parse::<u32>().ok()), (Some(a), Some(b)) if b >= a.saturating_add(5)));
                    cur = nc; end_byte = ne;
                    if absorbed_ch { let ch_sp = pins_arena.pop().unwrap().span; if let CK::Sec(SecCite::Book { ref mut page, .. }) = cite.kind { *page = Some(ch_sp); } } else { union_opt(&mut pin_cite_span, phr); }
                    continue;
                }
            }
        } else if pin_cite_span.is_some() {
            let (mut cont_i, mut ok_cont, mut allow_bare_cont) = (cur, false, false);
            if is_leg { ok_cont = pins_arena.get(pins_start as usize..).is_some_and(|ps| ps.iter().any(|p| matches!(p.kind, PK::Part | PK::Chapter | PK::Schedule | PK::Order | PK::Division))) && toks[cont_i].kind == K::Comma && next_pin_label(scan, cont_i + 1, limit_byte, false).is_some(); }
            else if toks[cont_i].kind == K::Comma { if toks.get(cont_i + 1).is_some_and(|t| t.kind == K::Number && !t.has(F::IS_YEAR)) { ok_cont = true; allow_bare_cont = true; } else { ok_cont = next_pin_label(scan, cont_i + 1, limit_byte, false).is_some(); } }
            else if (toks[cont_i].kind == K::Amp || scan.is_word_any(cont_i, &["and", "or", "to", "through"])) && toks.get(cont_i + 1).is_some_and(|t| t.kind == K::Number && !t.has(F::IS_YEAR)) { cont_i += 1; ok_cont = true; allow_bare_cont = true; }
            else if next_pin_label(scan, cont_i, limit_byte, false).is_some_and(|(pk, _)| matches!(pk, PK::Footnote | PK::Paragraph)) { ok_cont = true; }
            let copts = PinGroupOpts { allow_bare_page: allow_bare_cont, allow_oscola_bare: allow_bare_cont && cont_i > cur, is_leg, check_other_inst: true, cite_start_page };
            if let Some((nc, ne, phr)) = ok_cont.then(|| try_consume_pinpoint_group(scan, cont_i, limit_byte, copts, pins_arena)).flatten() { cur = nc; end_byte = ne; union_opt(&mut pin_cite_span, phr); continue; }
        }
        // (b) Parenthetical `(...)` or editorial/date/short-form bracket `[...]`
        let mut p = scan.skip_comma(cur);
        if is_leg && cite.explicit_short.is_none() {
            if let Some(q) = skip_as_amended(scan, p).map(|a| scan.skip_comma(a)).filter(|&q| toks.get(q).is_some_and(|t| matches!(t.kind, K::LParen | K::LBracket) && (t.start as usize) < limit_byte)) { p = q; }
        }
        if in_lim_nb(toks, p, limit_byte) && toks[p].kind == K::LParen {
            if let Some(close) = scan.matching_close(p).filter(|&cl| cl > p + 1 && toks[cl].end() <= limit_byte && toks[cl].end() - (toks[p].start as usize) <= 500) {
                let (close_end, inner_span) = (toks[close].end(), scan.tok_span(p + 1, close));
                let inner = inner_span.slice(scan.text).trim();
                let has_def_cue = inner.contains(['"', '\u{201c}', '\u{2018}']) || has_any(inner, &[b"hereafter", b"hereinafter", b"known as", b"referred to as", b"cited as"]);
                if matches!(cite.kind, CK::Case(_)) && !has_def_cue {
                    if let Some((pkind @ (ParK::Court | ParK::Date), opt_yr)) = classify_paren(scan, p, close, inner, cite.kind) { (cur, end_byte) = push_paren(parens_arena, cite, p, close, pkind, opt_yr); continue; }
                }
                if cite.explicit_short.is_none() && !is_ibid_or_supra {
                    if let Some(sp) = try_short_delim(scan, p, close, ShortMode::Paren, is_leg, cite).filter(|&sp| !is_subordinate_short_theft(scan.text, cite, sp)) { cite.explicit_short = Some(sp); cur = close + 1; end_byte = close_end; continue; }
                }
                let is_xref = has_any(inner, &[b"above", b"below", b"infra", b"supra", b"of this", b"of the present"]);
                let paren_pin_lbl = next_pin_label(scan, p + 1, limit_byte, false);
                let pin_ok = !is_xref && (matches!(toks[p + 1].kind, K::Section | K::Pilcrow)
                    || (!is_leg && starts_ci(inner, &["at ", "p ", "p.", "pp ", "pp."]))
                    || inner.eq_ignore_ascii_case("preamble")
                    || paren_pin_lbl.is_some_and(|(pk, _)| !(is_leg && matches!(pk, PK::Paragraph | PK::Page))));
                if pins_arena.len() == pins_start as usize && pin_ok {
                    if inner.eq_ignore_ascii_case("preamble") { pins_arena.push(ParsedPin { kind: PK::Section, span: inner_span, first: inner_span, last: None }); pin_cite_span = Some(inner_span); cur = close + 1; end_byte = close_end; continue; }
                    if let Some((_, _, phr)) = try_consume_pinpoint_group(scan, p + 1, toks[close].start as usize, PinGroupOpts { is_leg, ..PinGroupOpts::PLAIN }, pins_arena) { pin_cite_span = Some(phr); cur = close + 1; end_byte = close_end; continue; }
                }
                if let Some((pkind, opt_yr)) = classify_paren(scan, p, close, inner, cite.kind) { (cur, end_byte) = push_paren(parens_arena, cite, p, close, pkind, opt_yr); continue; }
            }
        } else if let Some(close) = (in_lim_nb(toks, p, limit_byte) && toks[p].kind == K::LBracket).then(|| skip_close_in(scan, p, 14, limit_byte)).flatten() {
            let (close_end, inner) = (toks[close].end(), scan.tok_span(p + 1, close).slice(scan.text).trim());
            if crate::text::is_editorial(inner) { cur = close + 1; end_byte = close_end; continue; }
            if let Some((pkind, opt_yr @ Some(_))) = (!is_leg).then(|| classify_paren(scan, p, close, inner, cite.kind)).flatten() { (cur, end_byte) = push_paren(parens_arena, cite, p, close, pkind, opt_yr); continue; }
            let is_rev_ed = starts_ci(inner, &["r.e.", "r.e ", "rev.", "rev ", "act ", "no.", "no "]) || (is_leg && starts_ci(inner, &["re "]) && inner.bytes().any(|b| b.is_ascii_digit()))
                || (inner.len() <= 14 && inner.bytes().any(|b| b.is_ascii_digit()) && (inner.starts_with("R.E") || inner.starts_with("R E") || inner.chars().all(|c| c.is_ascii_digit() || matches!(c, ',' | ' ' | '-' | '.' | '\u{2013}'))))
                || crate::text::in_word_list("jur_paren_codes", inner);
            if let Some(sp) = (cite.explicit_short.is_none() && !is_ibid_or_supra && !is_rev_ed && !inner.contains("://") && !starts_ci(inner, &["perma.cc/", "www.", "http"])).then(|| try_short_delim(scan, p, close, ShortMode::BracketFiltered, is_leg, cite)).flatten() {
                cite.explicit_short = Some(sp); cur = close + 1; if cite.url_span.is_none() { end_byte = close_end; } continue;
            }
        }
        // (c) Inline judicial attribution right before a pinpoint
        if let Some((nc, ne, phr)) = matches!(cite.kind, CK::Case(_) | CK::Ref(RefCite::Supra { .. } | RefCite::Ibid)).then(|| find_inline_judge_at(scan, p, limit_byte)).flatten().and_then(|at_i| try_consume_pinpoint_group(scan, at_i, limit_byte, PinGroupOpts { cite_start_page, ..PinGroupOpts::PLAIN }, pins_arena)) { cur = nc; end_byte = ne; union_opt(&mut pin_cite_span, phr); continue; }
        break;
    }
    let parens_end = parens_arena.len();
    for part in parens_arena[parens_start as usize..parens_end].iter().rev() {
        let ptxt = part.content.slice(scan.text);
        let is_quoted_expl = ptxt.trim_start().starts_with(['"', '\'', '\u{2018}', '\u{201c}']);
        if part.span.end as usize != end_byte || part.kind != ParK::Explanatory || (!is_quoted_expl && !crate::text::is_explanation(ptxt)) { break; }
        end_byte = cite.span.end as usize + scan.text[cite.span.end as usize..part.span.start as usize].trim_end_matches(|c: char| c.is_whitespace() || c == ',').len();
    }
    cite.full_span.end = end_byte as u32; cite.pins_start = pins_start;
    cite.pins_len = if existing_pins { cite.pins_len } else { (pins_arena.len() as u32 - pins_start).min(u16::MAX as u32) as u16 };
    cite.pin_cite_span = pin_cite_span; cite.parens_start = parens_start; cite.parens_len = (parens_end as u32 - parens_start).min(u16::MAX as u32) as u16;
}

#[inline] fn find_inline_judge_at(scan: &DocScan<'_>, p: usize, limit_byte: usize) -> Option<usize> {
    let toks = &scan.tokens;
    if p >= toks.len() || toks[p].kind != K::Word { return None; }
    if scan.is_word_any(p, &["per", "coram"]) { return (p + 1..(p + 10).min(toks.len())).find(|&k| in_lim_nb(toks, k, limit_byte) && (scan.is_word_ci(k, "at") || toks[k].kind == K::LBracket)); }
    if !toks[p].has(F::STARTS_UPPER) { return None; }
    for k in p + 1..(p + 8).min(toks.len()) {
        if !in_lim_nb(toks, k, limit_byte) { break; }
        if toks[k].kind == K::Word {
            let (kw, is_cj_dot) = (toks[k].slice(scan.text), toks[k].slice(scan.text) == "C" && scan.is_kind(k + 1, K::Dot) && toks.get(k + 2).is_some_and(|x| x.slice(scan.text) == "J"));
            if is_judge_title(kw, false) || is_cj_dot { let aj = scan.skip_comma(scan.skip_dot(k + if is_cj_dot { 3 } else { 1 })); if in_lim_nb(toks, aj, limit_byte) && (scan.is_word_ci(aj, "at") || toks[aj].kind == K::LBracket) { return Some(aj); } }
        } else if !matches!(toks[k].kind, K::Dot | K::Dash) { break; }
    }
    None
}
#[inline] fn skip_at_lead(scan: &DocScan<'_>, mut i: usize, limit_byte: usize) -> Option<(usize, bool)> {
    let (toks, mut at_led) = (&scan.tokens, false);
    if toks[i].kind == K::OtherPunct && toks[i].slice(scan.text) == "@" { at_led = true; i += 1; }
    else if toks[i].kind == K::Word {
        let w = toks[i].slice(scan.text);
        if mci(w, &["at", "au", "aux"]) { at_led = true; i += 1; }
        else if w == "à" { at_led = true; i += 1; if toks.get(i).is_some_and(|t| matches!(t.slice(scan.text), "la" | "l")) { i += 1 + usize::from(toks.get(i + 1).is_some_and(|&t| is_qclose(t))); } }
    }
    in_lim(toks, i, limit_byte).then_some((i, at_led))
}
#[inline] fn skip_per_judge(scan: &DocScan<'_>, i: usize, limit_byte: usize) -> usize {
    let (toks, mut p, mut saw_title) = (&scan.tokens, i + 1, false);
    while p < (i + 14).min(toks.len()) && (toks[p].start as usize) < limit_byte && !toks[p].has(F::NEWLINE_BEFORE) {
        match toks[p].kind {
            K::Comma if saw_title && toks.get(p + 1).is_some_and(|t| !t.has(F::NEWLINE_BEFORE) && matches!(t.kind, K::Number | K::LBracket) && !t.has(F::IS_YEAR) && (t.start as usize) < limit_byte) => return p + 1,
            K::Word if is_judge_title(toks[p].slice(scan.text), true) => { saw_title = true; p += 1; }
            K::Comma | K::Amp | K::Dash => p += 1,
            K::Word if toks[p].has(F::STARTS_UPPER) || mci(toks[p].slice(scan.text), &["and", "de", "van", "von", "of"]) => p += 1,
            K::Dot if toks.get(p + 1).is_some_and(|nx| !nx.has(F::NEWLINE_BEFORE) && !is_qclose(*nx) && !matches!(nx.kind, K::Number | K::LBracket)) => p += 1,
            _ => break,
        }
    }
    i
}
#[inline] fn skip_rw_clause(scan: &DocScan<'_>, i: usize) -> Option<usize> {
    if scan.is_word_any(i, &["read", "combined"]) && scan.is_word_ci(i + 1, "with") { Some(i + 2) }
    else if (scan.is_word_ci(i, "in") && scan.is_word_ci(i + 1, "conjunction") && scan.is_word_ci(i + 2, "with")) || (scan.is_word_ci(i, "r") && is_tight(scan, i + 1, K::Slash) && scan.tokens.get(i + 2).is_some_and(|t| t.kind == K::Word && !t.has(F::SPACE_BEFORE) && t.slice(scan.text).eq_ignore_ascii_case("w"))) { Some(i + 3) }
    else { None }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct PinGroupOpts { pub allow_bare_page: bool, pub allow_oscola_bare: bool, pub is_leg: bool, pub check_other_inst: bool, pub cite_start_page: Option<u32> }
impl PinGroupOpts {
    pub const PLAIN: Self = Self { allow_bare_page: false, allow_oscola_bare: false, is_leg: false, check_other_inst: false, cite_start_page: None };
    pub const LEG: Self = Self { is_leg: true, ..Self::PLAIN };
}

/// Try consuming a pinpoint group starting at `start_cur` (up to `limit_byte`).
pub(crate) fn try_consume_pinpoint_group(
    scan: &DocScan<'_>, start_cur: usize, limit_byte: usize, opts: PinGroupOpts, pins_arena: &mut Vec<ParsedPin>,
) -> Option<(usize, usize, BS)> {
    let PinGroupOpts { allow_bare_page, allow_oscola_bare, is_leg, check_other_inst, cite_start_page } = opts;
    let toks = &scan.tokens;
    let (mut i, had_comma) = (start_cur, toks[start_cur].kind == K::Comma);
    if had_comma { i += 1; if !in_lim_nb(toks, i, limit_byte) { return None; } }
    let phrase_start_byte = toks[i].start as usize;
    let (ni, at_led) = skip_at_lead(scan, i, limit_byte)?;
    i = ni; if i > start_cur && toks[i].has(F::BLANK_LINE_BEFORE) { return None; }
    // (1) Bracketed paragraph pinpoint: `[23]`, `[23]-[25]`, `[9.45]`, `[41] and [42]`
    if toks[i].kind == K::LBracket {
        let bad_open = !at_led && !had_comma && ((!toks[i].has(F::SPACE_BEFORE) && ((!allow_bare_page && !allow_oscola_bare && cite_start_page.is_none()) || i == 0 || toks[i - 1].kind != K::Number)) || is_leg || toks[i].has(F::NEWLINE_BEFORE) || scan.matching_close(i).is_some_and(|c| toks.get(c + 1).is_some_and(|nx| !nx.has(F::NEWLINE_BEFORE) && ((nx.kind == K::LParen && scan.is_year(c + 2)) || (nx.kind == K::Word && nx.has(F::ALL_UPPER) && (2..=8).contains(&nx.len) && scan.is_kind(c + 2, K::Number))))));
        if bad_open { return None; }
        let br_single = |b: usize| -> Option<(usize, BS, Option<BS>)> {
            let c = scan.is_kind(b, K::LBracket).then(|| scan.matching_close(b)).flatten().filter(|&c| toks[c].end() <= limit_byte)?;
            if c == b + 2 && is_non_yr_num(scan, b + 1, 5) { Some((c + 1, toks[b + 1].span(), None)) }
            else if c == b + 4 && is_non_yr_num(scan, b + 1, 5) && scan.is_kind(b + 2, K::Dash) && is_non_yr_num(scan, b + 3, 5) { Some((c + 1, toks[b + 1].span(), Some(toks[b + 3].span()))) }
            else { is_bracket_decimal(scan, b, c).then(|| (c + 1, scan.tok_span(b + 1, c), None)) }
        };
        let (mut end_i, mut added, mut cur_b) = (i, 0usize, i);
        for _ in 0..16 {
            let Some((mut item_end, first, mut last)) = br_single(cur_b) else { break };
            if last.is_none() && scan.is_kind(item_end, K::Dash) {
                if let Some((e2, sp2, None)) = br_single(item_end + 1) { last = Some(sp2); item_end = e2; }
            }
            pins_arena.push(ParsedPin { kind: PK::Paragraph, span: scan.tok_span(cur_b, item_end), first, last });
            end_i = item_end; added += 1;
            let sep = scan.skip_comma(item_end) + usize::from(is_conj_tok(scan, scan.skip_comma(item_end)));
            if sep > item_end && in_lim(toks, sep, limit_byte) && toks[sep].kind == K::LBracket { cur_b = sep; } else { break; }
        }
        return (added > 0).then(|| (end_i, toks[end_i - 1].end(), BS::new(phrase_start_byte, toks[end_i - 1].end())));
    }
    // (1b) `at (2)`
    if let Some(c) = (at_led && toks[i].kind == K::LParen).then(|| scan.matching_close(i)).flatten().filter(|&c| c == i + 2 && is_non_yr_num(scan, i + 1, 4) && toks[c].end() <= limit_byte) {
        pins_arena.push(ParsedPin { kind: PK::Paragraph, span: scan.tok_span(i, c + 1), first: toks[i + 1].span(), last: None });
        return Some((c + 1, toks[c].end(), BS::new(phrase_start_byte, toks[c].end())));
    }
    // (2) Explicit locator label
    let mut explicit_kind = None;
    if let Some(ni) = skip_section_sym(scan, i) { explicit_kind = Some(PK::Section); i = ni; }
    else if toks[i].kind == K::Pilcrow { explicit_kind = Some(PK::Paragraph); i = scan.skip_opt(i + 1, K::Pilcrow); }
    else if let Some((pk, ni)) = toks.get(i).filter(|t| t.kind == K::Word).and_then(|t| match_tail_pin_label(scan, i, t.slice(scan.text))) {
        if is_leg && pk == PK::Footnote && mci(toks[i].slice(scan.text), &["note", "notes"]) { return None; }
        explicit_kind = Some(pk); i = ni;
    }
    if !in_lim(toks, i, limit_byte) || (explicit_kind.is_none() && i > start_cur && toks[i].has(F::BLANK_LINE_BEFORE)) { return None; }
    if check_other_inst && (had_comma || is_leg) && !at_led && explicit_kind.is_some_and(|pk| !matches!(pk, PK::Page | PK::Paragraph | PK::Footnote)) && lookahead_belongs_to_other_inst(scan, i, limit_byte) { return None; }
    let bare_num_ok = scan.is_num_le(i, 5)
        && (!toks[i].has(F::IS_YEAR) || cite_start_page.is_some_and(|p0| toks[i].slice(scan.text).parse::<u32>().ok().is_some_and(|n| n >= p0 && n <= p0.saturating_add(500))))
        && !(is_tight(scan, i + 1, K::Colon) && toks.get(i + 2).is_some_and(|t| t.kind == K::Number && !t.has(F::SPACE_BEFORE)));
    let mut kind = if let Some(pk) = explicit_kind { pk } else if at_led || ((had_comma && allow_bare_page || allow_oscola_bare) && (bare_num_ok || (toks[i].kind == K::OtherPunct && toks[i].slice(scan.text) == "*")) && !is_pub_or_month_word(scan, i + 1)) { PK::Page } else { return None };
    let (added_before, mut last_end_tok) = (pins_arena.len(), i);
    for iter_idx in 0..64 {
        if !in_lim(toks, i, limit_byte) || ((iter_idx > 0 || (explicit_kind.is_none() && i > start_cur)) && toks[i].has(F::BLANK_LINE_BEFORE)) { break; }
        let item_start = i;
        let Some((val_end, first_span)) = consume_pin_atom(scan, i, kind, limit_byte, iter_idx == 0 && (explicit_kind.is_some() || i == start_cur)) else { break };
        i = val_end; let mut last_span = None;
        let is_dash_date = scan.is_kind(i, K::Dash) && scan.is_num_le(i + 1, 2) && is_tight(scan, i + 2, K::Slash) && scan.is_num_le(i + 3, 2) && is_tight(scan, i + 4, K::Slash);
        if !is_dash_date && in_lim(toks, i, limit_byte) && (toks[i].kind == K::Dash || (toks[i].kind == K::Word && (mci(toks[i].slice(scan.text), &["to", "through"]) || toks[i].slice(scan.text) == "\u{00e0}"))) {
            if let Some((r_end, r_span)) = consume_pin_atom(scan, i + 1, kind, limit_byte, false) { last_span = Some(r_span); i = r_end; }
            else if toks[i].kind == K::Dash && toks.get(i + 1).is_some_and(|rt| rt.kind == K::Word && rt.len == 1 && rt.has(F::ALL_UPPER) && rt.end() <= limit_byte && !rt.has(F::NEWLINE_BEFORE)) {
                let left_last = scan.text.as_bytes()[first_span.end as usize - 1];
                if left_last.is_ascii_uppercase() && scan.text.as_bytes()[toks[i + 1].start as usize] > left_last { last_span = Some(toks[i + 1].span()); i += 2; }
            }
        }
        if scan.is_word_ci(i, "ff") {
            i = skip_tight_dot(scan, i + 1);
        } else if scan.is_word_ci(i, "et") && scan.is_word_any(i + 1, &["seq", "seqq"]) { i = skip_tight_dot(scan, i + 2); }
        pins_arena.push(ParsedPin { kind, span: scan.tok_span(item_start, i), first: first_span, last: last_span });
        last_end_tok = i;
        if let Some((npk, al)) = explicit_kind.and_then(|_| next_pin_label(scan, i, limit_byte, true)).filter(|&(npk, _)| npk != kind) { kind = npk; i = al; continue; }
        if (at_led || matches!(kind, PK::Page | PK::Paragraph)) && in_lim(toks, i, limit_byte) && scan.is_word_ci(i, "per") { i = skip_per_judge(scan, i, limit_byte); if i != last_end_tok { continue; } }
        if explicit_kind.is_some() && !matches!(kind, PK::Page | PK::Footnote) && in_lim_nb(toks, i, limit_byte) {
            if scan.is_word_any(i, &["of", "in"]) {
                let nxt = i + 1 + usize::from(scan.is_word_ci(i + 1, "the"));
                if in_lim_nb(toks, nxt, limit_byte) {
                    if let Some(a) = skip_section_sym(scan, nxt) { kind = PK::Section; i = a; continue; }
                    if let Some((npk, al)) = next_pin_label(scan, nxt, limit_byte, true).filter(|&(_, al)| !toks[al].has(F::IS_YEAR) && (matches!(toks[al].kind, K::Number | K::LParen | K::LBracket) || (toks[al].kind == K::Word && toks[al].slice(scan.text).bytes().all(|b| matches!(b | 0x20, b'i' | b'v' | b'x' | b'l'))))) { kind = npk; i = al; continue; }
                }
            }
            if let Some(nxt) = skip_rw_clause(scan, i).filter(|&n| in_lim_nb(toks, n, limit_byte)) {
                if let Some(a) = skip_section_sym(scan, nxt).filter(|_| kind == PK::Section) { i = a; continue; }
                if let Some((_, al)) = next_pin_label(scan, nxt, limit_byte, true).filter(|&(npk, _)| npk == kind) { i = al; continue; }
                if toks[nxt].kind != K::Word && matches!(toks[nxt].kind, K::Number | K::LParen) && !toks[nxt].has(F::IS_YEAR) { i = nxt; continue; }
            }
        }
        if explicit_kind.is_some() && !matches!(kind, PK::Page | PK::Footnote | PK::Paragraph) && toks.get(i).is_some_and(|t| t.kind == K::Slash && (t.start as usize) < limit_byte) && toks.get(i + 1).is_some_and(|t| matches!(t.kind, K::Number | K::LParen) && !t.has(F::IS_YEAR) && (t.start as usize) < limit_byte) { i += 1; continue; }
        let mut sep = scan.skip_comma(i);
        let saw_conj = (explicit_kind.is_some() || at_led) && is_conj_tok(scan, sep);
        if saw_conj { sep += 1; if is_tight(scan, sep, K::Slash) && toks.get(sep + 1).is_some_and(|t| t.kind == K::Word && t.slice(scan.text).eq_ignore_ascii_case("or") && !t.has(F::SPACE_BEFORE)) { sep += 2; } }
        if sep > i && in_lim(toks, sep, limit_byte) {
            if check_other_inst && !saw_conj && explicit_kind.is_some_and(|pk| !matches!(pk, PK::Page | PK::Paragraph | PK::Footnote)) && lookahead_belongs_to_other_inst(scan, sep + 1, limit_byte) { break; }
            if (explicit_kind.is_some() || at_led) && matches!(toks[sep].kind, K::Number | K::LParen | K::LBracket) { i = sep; continue; }
            if let Some(a) = (explicit_kind.is_some() && kind == PK::Section).then(|| skip_section_sym(scan, sep)).flatten().filter(|&a| in_lim(toks, a, limit_byte)) { i = a; continue; }
            if let Some((npk, al)) = explicit_kind.and_then(|_| next_pin_label(scan, sep, limit_byte, true)).filter(|&(npk, _)| saw_conj || npk != kind) { kind = npk; i = al; continue; }
            if explicit_kind.is_none() && !at_led && is_non_yr_num(scan, sep, 5) && !is_pub_or_month_word(scan, sep + 1) { i = sep; continue; }
        }
        break;
    }
    if pins_arena.len() == added_before { return None; }
    let end_b = toks[last_end_tok - 1].end();
    Some((last_end_tok, end_b, BS::new(phrase_start_byte, end_b)))
}

#[inline] fn lookahead_belongs_to_other_inst(scan: &DocScan<'_>, from: usize, limit_byte: usize) -> bool {
    let toks = &scan.tokens;
    for k in from..(from + 14).min(toks.len()) {
        if !in_lim_nb(toks, k, limit_byte) || matches!(toks[k].kind, K::Comma | K::Semi | K::RBracket) { break; }
        if toks[k].kind == K::Dot && toks.get(k + 1).is_some_and(|nx| nx.has(F::SPACE_BEFORE) && nx.kind == K::Word && nx.has(F::STARTS_UPPER)) { break; }
        if scan.is_word_any(k, &["of", "to", "under"]) {
            let nx = k + 1 + usize::from(scan.is_word_any(k + 1, &["the", "our", "this", "that", "said", "a", "an"]));
            if toks.get(nx).is_some_and(|x| x.kind == K::Word && x.has(F::STARTS_UPPER) && match_tail_pin_label(scan, nx, x.slice(scan.text)).is_none()) { return true; }
        }
    }
    false
}

/// Stack-lowercased pinpoint label classifier (zero heap alloc; exact `attach.rs` mappings!).
#[inline] fn classify_pin_label_fast(w: &str) -> Option<(PK, bool)> {
    use PK::*;
    if w.is_empty() { return None; }
    let mut buf = [0u8; 15];
    let Some(lo) = crate::text::ascii_lower_buf(w, &mut buf) else { return PK::from_label(w).map(|pk| (pk, false)); };
    Some(match lo {
        "art" | "arts" => (Article, false), "article" | "articles" => (Article, true),
        "annex" | "annexes" | "appendix" | "appendices" | "schedule" | "schedules" => (Schedule, true), "sch" | "sched" => (Schedule, false),
        "bk" | "pt" | "pts" | "vol" | "vols" => (Part, false), "book" | "part" | "parts" | "title" | "titles" | "volume" => (Part, true),
        "c" | "ch" | "chap" => (Chapter, false), "chapter" | "chapters" => (Chapter, true),
        "cl" | "cls" | "subcl" | "subcls" => (Clause, false), "clause" | "clauses" | "item" | "items" | "subclause" | "subclauses" => (Clause, true),
        "div" | "divs" => (Division, false), "division" | "divisions" => (Division, true),
        "fn" | "fns" | "n" | "nn" => (Footnote, false), "footnote" | "footnotes" | "note" | "notes" => (Footnote, true),
        "o" | "ord" => (Order, false), "order" | "orders" => (Order, true),
        "p" | "pp" | "pg" | "pgs" => (Page, false), "page" | "pages" => (Page, true),
        "par" | "para" | "pars" | "paras" => (Paragraph, false), "paragraph" | "paragraphs" | "recital" | "recitals" => (Paragraph, true),
        "r" | "rr" => (Rule, false), "rule" | "rules" | "subrule" | "subrules" => (Rule, true),
        "reg" | "regs" | "subreg" | "subregs" => (Regulation, false), "regulation" | "regulations" | "subregulation" | "subregulations" => (Regulation, true),
        "s" | "ss" | "sec" | "secs" => (Section, false), "section" | "sections" => (Section, true),
        "subs" | "subsec" => (Subsection, false), "subsection" | "subsections" => (Subsection, true),
        _ => return PK::from_label(w).map(|pk| (pk, false)),
    })
}

pub(crate) fn match_tail_pin_label(scan: &DocScan<'_>, i: usize, w: &str) -> Option<(PK, usize)> {
    let toks = &scan.tokens;
    let sub_kind = |w2: &str| {
        let mut buf = [0u8; 12];
        match crate::text::ascii_lower_buf(w2, &mut buf)? {
            "s" | "ss" | "sec" | "section" | "sections" => Some(PK::Subsection),
            "cl" | "clause" | "clauses" => Some(PK::Clause),
            "reg" | "regs" | "regulation" | "regulations" => Some(PK::Regulation),
            "r" | "rule" | "rules" => Some(PK::Rule),
            "para" | "paras" | "paragraph" | "paragraphs" => Some(PK::Paragraph),
            _ => None,
        }
    };
    if is_tight(scan, i + 1, K::Dash) && is_tight(scan, i + 2, K::Word) {
        let w2 = toks[i + 2].slice(scan.text);
        if let Some(pk) = mci(w, &["sub", "s"]).then(|| sub_kind(w2)).flatten() { return Some((pk, skip_tight_dot(scan, i + 3))); }
        if mci(w, &["by", "bye"]) && mci(w2, &["law", "laws"]) { return Some((PK::Section, i + 3)); }
    }
    if let Some(pk) = (w.eq_ignore_ascii_case("sub") && is_no_nl(scan, i + 1, K::Word)).then(|| sub_kind(toks[i + 1].slice(scan.text))).flatten() { return Some((pk, skip_tight_dot(scan, i + 2))); }
    let (pk, is_full) = if mci(w, &["point", "points"]) {
        if toks.get(i + 1).is_some_and(|x| x.kind == K::Number && !x.has(F::IS_YEAR)) { (PK::Paragraph, true) } else { return None; }
    } else { classify_pin_label_fast(w)? };
    let (mut next, has_dot) = (i + 1, is_tight_dot(scan, i + 1));
    if has_dot {
        if is_full { return None; }
        // Never treat judicial title `C.J.` / `C.J.M.` as `Chapter J`.
        if w == "C" && toks.get(i + 2).is_some_and(|x| !x.has(F::SPACE_BEFORE) && x.slice(scan.text) == "J") && is_tight_dot(scan, i + 3) { return None; }
        next += 1;
    }
    else if (w == "PP" && scan.is_word_any(next, &["v", "vs"])) || (pk == PK::Order && scan.is_year(next)) { return None; }
    if w.len() == 1 && !has_dot {
        if w == "R" && !toks.get(next).is_some_and(|x| x.has(F::SPACE_BEFORE) && x.kind == K::Number) { return None; }
        let need_sp = matches!(w, "P" | "C" | "O" | "N" | "S");
        if w != "R" && !toks.get(next).is_some_and(|x| (!need_sp || x.has(F::SPACE_BEFORE)) && matches!(x.kind, K::Number | K::LParen | K::LBracket)) { return None; }
    }
    if !has_dot && !mci(w, &["section", "sections"]) && is_tight(scan, next, K::Dash) && toks.get(next + 1).is_some_and(|x| !x.has(F::SPACE_BEFORE) && matches!(x.kind, K::Number | K::LParen)) { next += 1; }
    Some((pk, next))
}

fn consume_pin_atom(scan: &DocScan<'_>, start: usize, kind: PK, limit_byte: usize, allow_blank_before: bool) -> Option<(usize, BS)> {
    let (toks, t0) = (&scan.tokens, *scan.tokens.get(start)?);
    if (t0.start as usize) >= limit_byte || (!allow_blank_before && t0.has(F::BLANK_LINE_BEFORE)) { return None; }
    let tight_at = |k: usize| toks.get(k).filter(|t| !t.has(F::SPACE_BEFORE) && t.end() <= limit_byte);
    let mut i = start;
    if t0.kind == K::OtherPunct && t0.slice(scan.text) == "*" && tight_at(start + 1).is_some_and(|n| n.kind == K::Number && n.len <= 5) { return Some((start + 2, scan.tok_span(start, start + 2))); }
    if t0.kind == K::Number && t0.len <= 6 && t0.end() <= limit_byte { if tight_at(start + 1).is_some_and(|nx| nx.kind == K::Word && mci(nx.slice(scan.text), ORD_KW)) { return None; } i += 1; }
    else if t0.kind == K::LBracket && (kind == PK::Paragraph || !matches!(kind, PK::Page | PK::Footnote)) {
        let c = scan.matching_close(start)?;
        return (c == start + 2 && is_non_yr_num(scan, start + 1, 5) && toks[c].end() <= limit_byte).then(|| (c + 1, toks[start + 1].span()));
    } else if t0.kind == K::LParen && !matches!(kind, PK::Page | PK::Footnote) {
        i = skip_close_in(scan, start, 3, limit_byte).filter(|_| !toks[start + 1].has(F::IS_YEAR) && !(toks[start + 1].kind == K::Number && toks[start + 1].len >= 4))? + 1;
    } else if t0.kind == K::Word && matches!(kind, PK::Part | PK::Schedule | PK::Division | PK::Chapter | PK::Page | PK::Order) {
        let w = t0.slice(scan.text);
        let is_roman = crate::text::is_roman_ascii(w, 6) && w.bytes().all(|b| matches!(b | 0x20, b'i' | b'v' | b'x' | b'l'))
            && (kind != PK::Order || (t0.has(F::ALL_UPPER) && !(w == "V" && toks.get(start + 1).is_some_and(|nx| nx.kind == K::Dot || (nx.kind == K::Word && nx.has(F::STARTS_UPPER))))));
        let is_ctr_l = !matches!(kind, PK::Page | PK::Order) && w.len() == 1 && t0.has(F::ALL_UPPER);
        if (!is_roman && !is_ctr_l) || t0.end() > limit_byte { return None; }
        i += 1; if is_ctr_l && tight_at(i).is_some_and(|nx| nx.kind == K::Number && nx.len <= 3) { i += 1; }
    } else { return None; }
    let is_prov = !matches!(kind, PK::Page | PK::Footnote | PK::Paragraph);
    while in_lim(toks, i, limit_byte) {
        if toks[i].has(F::BLANK_LINE_BEFORE) { if let Some(c) = is_prov.then(|| is_wrapped_sub_paren(scan, i, limit_byte, true)).flatten() { i = c + 1; continue; } break; }
        if toks[i].has(F::SPACE_BEFORE) {
            let nl = toks[i].has(F::NEWLINE_BEFORE);
            if kind == PK::Page && !nl && toks[i].kind == K::Word && toks[i].len == 1 && toks[i].has(F::ALL_UPPER) && toks[i].end() <= limit_byte
                && matches!(toks[i].slice(scan.text), "A" | "B" | "C" | "D" | "E" | "F" | "G" | "H") && toks.get(i + 1).is_none_or(|nx| matches!(nx.kind, K::Dash | K::Comma | K::Dot | K::Semi | K::RParen)) && !(toks[i].slice(scan.text) == "A" && scan.is_kind(i + 1, K::Word)) { i += 1; break; }
            if is_prov && toks[i].kind == K::LParen {
                if let Some(c) = skip_close_in(scan, i, 3, limit_byte).filter(|&c| !toks[i + 1].has(F::IS_YEAR) && toks[c - 1].end() - (toks[i + 1].start as usize) <= 4 && (scan.is_num_le(i + 1, 3) || (toks[i + 1].kind == K::Word && (toks[i + 1].len == 1 || (toks[i + 1].len <= 3 && (!toks[i + 1].has(F::HAS_UPPER) || nl)))))) { i = c + 1; continue; }
            } else if is_prov && !nl && toks[i].kind == K::Word && toks[i].end() <= limit_byte {
                let sw = toks[i].slice(scan.text);
                if mci(sw, LATIN_SUBDIVS) { i += 1; if toks.get(i).is_some_and(|nx| !nx.has(F::NEWLINE_BEFORE) && nx.kind == K::Number && nx.len <= 2 && nx.end() <= limit_byte) { i += 1; } continue; }
                let dotted_code = is_tight_dot(scan, i + 1) && tight_at(i + 2).is_some_and(|n2| n2.kind == K::Word && n2.len == 1);
                let ok_a = sw != "A" || toks.get(i + 1).is_none_or(|nx| is_pin_term(*nx) || (nx.kind == K::Word && mci(nx.slice(scan.text), &["and", "or", "of", "to", "read"])));
                let fr_c = sw == "C" && scan.is_word_any(i + 1, &["civ", "pén", "pen", "com", "proc", "pr", "tr", "r"]);
                if toks[i].len == 1 && toks[i].has(F::ALL_UPPER) && !dotted_code && ok_a && !fr_c && toks.get(i + 1).is_none_or(|nx| is_pin_term(*nx) || (nx.kind == K::Word && !nx.has(F::STARTS_UPPER))) { i += 1; continue; }
            }
            break;
        }
        match toks[i].kind {
            K::Word if (toks[i].len <= 2 || (is_prov && toks[i].len == 3 && toks[i].has(F::ALL_UPPER)) || (is_prov && mci(toks[i].slice(scan.text), LATIN_SUBDIVS))) && !toks[i].slice(scan.text).eq_ignore_ascii_case("ff") && !mci(toks[i].slice(scan.text), ORD_KW) && toks[i].end() <= limit_byte => i += 1,
            K::Dash if is_prov && tight_at(i + 1).is_some_and(|nx| nx.kind == K::Word && nx.len <= 2 && nx.has(F::ALL_UPPER)) => i += 2,
            K::OtherPunct if is_prov && toks[i].slice(scan.text) == "\u{00b0}" && toks[i].end() <= limit_byte => i += 1,
            K::Colon if kind == PK::Paragraph && tight_at(i + 1).is_some_and(|x| x.kind == K::Number) => i += 2,
            K::Dot if !(is_tight(scan, i + 1, K::Word) && toks[i + 1].len == 1 && is_tight_dot(scan, i + 2)) && tight_at(i + 1).is_some_and(|x| matches!(x.kind, K::Number | K::Word)) => i += 2,
            K::LParen if is_prov || kind == PK::Paragraph => {
                let Some(c) = close_le(scan, i, 4).filter(|&c| toks[c].end() <= limit_byte && !toks[i + 1].has(F::IS_YEAR)) else { break };
                let sub_r = is_prov && c == i + 4 && toks[i + 2].kind == K::Dash && toks[i + 1].len <= 4 && toks[i + 3].len <= 4;
                let sub_d = is_prov && c == i + 4 && toks[i + 2].kind == K::Dot && is_non_yr_num(scan, i + 1, 6) && scan.is_num_le(i + 3, 3);
                if sub_r || sub_d || (c <= i + 3 && c > i + 1 && (is_prov || (c == i + 2 && toks[i + 1].len <= 3))) { i = c + 1; } else { break; }
            }
            K::LBracket if is_prov => {
                let Some(c) = skip_close_in(scan, i, 3, limit_byte).filter(|&c| !toks[i + 1].has(F::IS_YEAR) && toks[i + 1].len <= 3 && (c == i + 2 || (toks[i + 2].kind == K::Word && toks[i + 2].len <= 2 && !toks[i + 2].has(F::SPACE_BEFORE)))) else { break };
                i = c + 1;
            }
            _ => break,
        }
    }
    Some((i, scan.tok_span(start, i)))
}

#[inline] fn is_subordinate_short_theft(text: &str, cite: &ParsedCite, short_sp: BS) -> bool {
    if !cite.kind.authority().is_legislation() { return false; }
    let start = cite.span.start as usize;
    let clause = text[crate::text::window_start(text, start, 110)..start].rsplit([';', '\n']).next().unwrap_or("");
    let (title, label) = (cite.style.unwrap_or(cite.span).slice(text), without_article(short_sp.slice(text)).trim());
    has_any(clause, SUBORD_CUES) && label.len() >= 2 && !crate::text::title_initials_match(title, label) && !short_content_overlap(title, label, false)
}
pub(crate) fn try_attach_explicit_short_only(scan: &DocScan<'_>, cite: &mut ParsedCite, limit_byte: usize) {
    let (toks, mut p) = (&scan.tokens, scan.tok_after_byte(cite.full_span.end as usize));
    if in_lim(toks, p, limit_byte) && matches!(toks[p].kind, K::LParen | K::LBracket) { if let Some(cl) = scan.matching_close(p).filter(|&cl| cl == p + 2 && is_non_yr_num(scan, p + 1, 3)) { p = cl + 1; } }
    if !in_lim_nb(toks, p, limit_byte) || !matches!(toks[p].kind, K::LParen | K::LBracket) { return; }
    let mode = if toks[p].kind == K::LBracket { ShortMode::Bracket } else { ShortMode::Paren };
    let Some(close) = skip_close_in(scan, p, 16, limit_byte) else { return };
    if let Some(sp) = try_short_delim(scan, p, close, mode, cite.kind.authority().is_legislation(), cite).filter(|&sp| !is_subordinate_short_theft(scan.text, cite, sp)) { cite.explicit_short = Some(sp); cite.full_span.end = toks[close].end() as u32; }
}

fn extract_defined_short(text: &str, inner_span: BS, is_leg: bool, cite: &ParsedCite) -> Option<BS> {
    let raw = inner_span.slice(text); let trimmed = raw.trim();
    let offset = inner_span.start as usize + (trimmed.as_ptr() as usize - raw.as_ptr() as usize);
    let (outer, cite_title) = (BS::new(offset, offset + trimmed.len()), cite.style.unwrap_or(cite.span).slice(text));
    if let Some(found) = crate::text::defined_short_form_for(trimmed, is_leg) {
        let bare = without_article(found);
        let is_prov_code = is_leg && !bare.contains(char::is_whitespace) && bare.bytes().any(|b| b.is_ascii_alphabetic()) && bare.bytes().any(|b| b.is_ascii_digit()) && !has_ci(cite_title, bare.as_bytes());
        if !is_prov_code && (!is_leg || bare.chars().next().is_some_and(|c| c.is_uppercase() || c.is_ascii_digit())) { return subspan(outer, trimmed, found); }
    }
    if !is_leg || trimmed.is_empty() || trimmed.len() > 40 || crate::text::in_word_list("jur_paren_codes", trimmed) { return None; }
    let mut parts = trimmed.split_whitespace();
    if let Some(mut first) = parts.next() {
        let had_the = first.eq_ignore_ascii_case("the"); if had_the { first = parts.next().unwrap_or(""); }
        let is_acro = ((2..=6).contains(&first.len()) || ((7..=10).contains(&first.len()) && crate::text::title_initials_match(cite_title, first))) && first.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) && first.bytes().any(|b| b.is_ascii_uppercase());
        let rest_ok = parts.next().is_none_or(|sec| parts.next().is_none() && (crate::text::is_year_bytes(sec.as_bytes()) || sec.bytes().all(|b| b.is_ascii_digit() || b == b'.')));
        if is_acro && rest_ok && !(!had_the && cite_title.find(" of the ").or_else(|| cite_title.find(" of ")).is_some_and(|pos| crate::text::title_initials_match(&cite_title[pos..], first) && !crate::text::title_initials_match(&cite_title[..pos], first) && !first.starts_with(cite_title.chars().next().unwrap_or('\0')))) { return Some(outer); }
    }
    if trimmed.contains([';', ',', ':', '(', ')', '.']) { return None; }
    let (mut words, mut wn) = ([""; 5], 0usize);
    for w in trimmed.split_whitespace() { if wn >= 5 { wn = 5; break; } words[wn] = w; wn += 1; }
    let is_cap_or_yr = |w: &str| w.chars().next().is_some_and(char::is_uppercase) || (w.len() == 4 && crate::text::is_year_bytes(w.as_bytes()));
    let is_cap_acro = |w: &str| (2..=5).contains(&w.len()) && w.bytes().all(|b| b.is_ascii_uppercase());
    let (had_the, tail, last) = if wn > 0 && words[0].eq_ignore_ascii_case("the") { (true, &words[1..wn], words[wn - 1]) } else { (false, &words[..wn], if wn > 0 { words[wn - 1] } else { "" }) };
    let valid = if had_the { (3..=4).contains(&wn) && tail.iter().all(|w| is_cap_or_yr(w)) && (crate::v2::link::norm::canonical_leg_noun(last).is_some() || mci(last, &["protocol", "covenant", "agreement", "order", "orders", "bill"]) || is_cap_acro(last)) }
        else { (2..=4).contains(&wn) && is_cap_or_yr(words[0]) && tail.iter().all(|w| is_cap_or_yr(w) || matches!(*w, "of" | "and" | "for" | "on")) && (crate::v2::link::norm::canonical_leg_noun(last).is_some() || (wn == 2 && is_cap_acro(last) && has_ci(cite_title, words[0].as_bytes()))) };
    valid.then_some(outer)
}

#[inline] fn is_source_paren(inner: &str) -> bool {
    if inner.len() > 32 || inner.bytes().any(|b| b.is_ascii_digit() || b == b'.') { return false; }
    let mut it = inner.split_whitespace();
    match (it.next(), it.next(), it.next()) {
        (Some(w1), None, None) => mci(w1, &[
            "ql", "wl", "wlcan", "wlnext", "westlaw", "westlawnext", "quicklaw", "lexis", "lexisnexis",
            "canlii", "bailii", "austlii", "nzlii", "vlex", "soquij", "azimut", "carswell", "lexum", "justia", "casetext",
        ]),
        (Some(w1), Some(w2), None) => (w1.eq_ignore_ascii_case("wl") && w2.eq_ignore_ascii_case("can"))
            || (w1.eq_ignore_ascii_case("westlaw") && mci(w2, &["can", "canada"]))
            || (w1.eq_ignore_ascii_case("westlawnext") && w2.eq_ignore_ascii_case("canada"))
            || (mci(w1, &["lexis", "lexisnexis"]) && mci(w2, &["ql", "quicklaw"])),
        _ => false,
    }
}

fn classify_paren(scan: &DocScan<'_>, open_i: usize, close_i: usize, inner: &str, cite_kind: CK) -> Option<(ParK, Option<i32>)> {
    let toks = &scan.tokens;
    if starts_ci(inner, &["under appeal", "order of "]) { return None; }
    if close_i == open_i + 2 || (close_i == open_i + 4 && toks[open_i + 2].kind == K::Dash && toks[open_i + 3].kind == K::Number && matches!(toks[open_i + 3].len, 2 | 4)) {
        if let Some((_, y)) = scan.tok_year(open_i + 1) { return Some((ParK::Date, y)); }
    }
    if close_i - open_i <= 6 {
        let (mut yr, mut has_m) = (None, false);
        for (off, tk) in toks[open_i + 1..close_i].iter().enumerate() {
            if let Some((_, y)) = scan.tok_year(open_i + 1 + off) { yr = y; }
            if tk.kind == K::Word && is_month(tk.slice(scan.text)) { has_m = true; }
        }
        if yr.is_some() && has_m {
            let ct = toks[open_i + 1].kind == K::Word && !is_month(toks[open_i + 1].slice(scan.text)) && registry().has_court_parenthetical(toks[open_i + 1].slice(scan.text));
            return Some((if ct { ParK::Court } else { ParK::Date }, yr));
        }
    }
    if matches!(cite_kind, CK::Leg(LegCite::Treaty { .. } | LegCite::Titled { .. })) && close_i - open_i <= 14 && !inner.contains('\n') && starts_ci(inner, &["entered into force", "in force", "opened for signature", "adopted", "signed", "concluded", "done at"]) {
        return Some((ParK::Date, (open_i + 1..close_i).rev().find_map(|k| scan.tok_year(k)).and_then(|(_, y)| y)));
    }
    if close_i - open_i <= 20 && !inner.contains('\n') {
        if is_source_paren(inner) { return Some((ParK::Source, None)); }
        let trailing_yr = scan.tok_year(close_i - 1).and_then(|(_, y)| y);
        let court_end = if trailing_yr.is_some() && close_i - 1 > open_i + 1 {
            let mut ce = close_i - 1;
            while ce > open_i + 1 { let pr = toks[ce - 1]; if matches!(pr.kind, K::Comma | K::Number) || (pr.kind == K::Word && is_month(pr.slice(scan.text))) || (pr.kind == K::Dot && ce >= open_i + 3 && toks[ce - 2].kind == K::Word && is_month(toks[ce - 2].slice(scan.text))) { ce -= 1; } else { break; } }
            if ce > open_i + 1 { ce } else { close_i - 1 }
        } else { close_i };
        let court_part = if court_end < close_i {
            scan.tok_span(open_i + 1, court_end).slice(scan.text).trim_end_matches([',', ' '])
        } else { inner };
        if !court_part.is_empty() && registry().has_court_parenthetical(court_part) { return Some((ParK::Court, trailing_yr)); }
        if matches!(cite_kind, CK::Case(_)) && !court_part.is_empty() { let cp = court_part.trim().trim_end_matches('.'); if COMMONWEALTH_COURTS.contains(&cp) || (close_i - open_i <= 10 && (has_any(cp, COURT_SUBSTRS) || ends_ascii_ci(cp, COURT_SUFFIXES) || starts_ci(cp, &["mahkamah "]))) { return Some((ParK::Court, trailing_yr)); } }
        let yr_or_range = trailing_yr.or_else(|| (close_i >= open_i + 4 && toks[close_i - 2].kind == K::Dash && scan.is_num_le(close_i - 1, 2)).then(|| scan.tok_year(close_i - 3)).flatten().and_then(|(_, y)| y));
        if yr_or_range.is_some() && cite_kind.authority().is_legislation() && starts_ci(inner, &["west", "lexis", "michie", "deering", "mckinney", "burns", "baldwin", "smith-hurd", "callaghan", "supp"]) { return Some((ParK::Date, yr_or_range)); }
        if trailing_yr.is_some() && court_part.contains("DCA") { return Some((ParK::Court, trailing_yr)); }
        if matches!(cite_kind, CK::Case(_)) && !court_part.is_empty() && close_i - open_i <= 10 && !court_part.contains([',', ';', ':', '"', '\u{201c}', '\'']) && !crate::text::is_explanation(inner) {
            let ct_toks = &toks[open_i + 1..court_end];
            let all_ct = !ct_toks.is_empty() && ct_toks.iter().enumerate().all(|(idx, t)| {
                let s = t.slice(scan.text);
                matches!(t.kind, K::Dot | K::Amp)
                    || (trailing_yr.is_some() && t.kind == K::Number && t.len <= 2)
                    || (trailing_yr.is_some() && t.kind == K::Word && idx > 0 && ct_toks[idx - 1].kind == K::Number && mci(s, &["st", "nd", "rd", "th", "d"]))
                    || (t.kind == K::Word && t.has(F::STARTS_UPPER) && t.len <= 8 && !mci(s, &["See", "Cf", "Per", "Coram", "Note", "No", "Nos", "Re", "In", "Unreported", "Supra", "Infra", "Ibid", "Id"]))
            });
            if (court_part.contains('.') && all_ct) || (!court_part.contains('.') && !court_part.bytes().any(|b| b.is_ascii_digit()) && court_end == open_i + 2 && toks[open_i + 1].kind == K::Word && BENCH_CODES.contains(&toks[open_i + 1].slice(scan.text))) { return Some((ParK::Court, trailing_yr)); }
        }
    }
    if starts_ci(inner, &["reprinted in ", "available at ", "per ", "coram "]) { return Some((ParK::Source, None)); }
    let first_w = toks[open_i + 1].slice(scan.text);
    if mci(first_w, PAREN_RECORD_KW) || starts_ci(inner, &["memorandum of argument of ", "memorandum of fact and argument of "]) { return Some((ParK::Record, None)); }
    let is_judge_bench = close_i - open_i <= 26 && !inner.contains('\n') && (is_judge_title(toks[close_i - 1].slice(scan.text), false)
        || (open_i + 2..close_i.min(open_i + 12)).any(|k| toks[k].kind == K::Word && is_judge_title(toks[k].slice(scan.text), false) && toks[k].slice(scan.text) != "P" && toks[k - 1].kind == K::Word && toks[k - 1].has(F::STARTS_UPPER)));
    if is_judge_bench || matches!(toks[open_i + 1].kind, K::QuoteOpen | K::QuoteStraight) || crate::text::is_explanation(inner) || mci(first_w, PAREN_EXPL_KW) { return Some((ParK::Explanatory, None)); }
    let is_author_remark = inner.as_bytes().first().is_some_and(u8::is_ascii_uppercase) && !inner.contains([',', ';', ':']) && inner.split_whitespace().skip(1).take(4).any(|w| {
        let w = w.trim_end_matches(|c: char| !c.is_ascii_alphabetic());
        crate::v2::parse::cur::is_english_aux(w)
    });
    (!is_author_remark && matches!(cite_kind, CK::Case(_) | CK::Sec(SecCite::Journal { .. } | SecCite::Book { .. }) | CK::Ref(RefCite::Ibid | RefCite::Supra { .. } | RefCite::ShortReporter { .. })) && !inner.contains('\n') && inner.len() <= 100 && close_i - open_i <= 6).then_some((ParK::Explanatory, None))
}

fn try_consume_online_link_tail(scan: &DocScan<'_>, start_cur: usize, limit_byte: usize, after_dot: bool) -> Option<(usize, usize, BS)> {
    let (toks, mut i, mut had_cue) = (&scan.tokens, if after_dot { start_cur + 1 } else { scan.skip_comma(start_cur) }, false);
    if !in_lim(toks, i, limit_byte) || ((after_dot || i > start_cur) && toks[i].has(F::BLANK_LINE_BEFORE)) { return None; }
    if !after_dot {
        if scan.is_word_ci(i, "online") { had_cue = true; i = scan.skip_opt(scan.close_within(i + 1, 4).filter(|_| scan.is_kind(i + 1, K::LParen)).map_or(i + 1, |c| c + 1), K::Colon); }
        else if scan.is_word_ci(i, "available") && scan.is_word_ci(i + 1, "at") { had_cue = true; i = scan.skip_opt(i + 2, K::Colon); }
        if !in_lim(toks, i, limit_byte) { return None; }
        if toks[i].kind == K::OtherPunct && toks[i].slice(scan.text) == "<" {
            for j in i + 1..toks.len() {
                if !in_lim_nb(toks, j, limit_byte) { break; }
                if toks[j].kind == K::OtherPunct && toks[j].slice(scan.text) == ">" {
                    let isp = BS::new(toks[i + 1].start as usize, toks[j].start as usize);
                    return (isp.slice(scan.text).contains("://") || (had_cue && isp.slice(scan.text).contains('.'))).then(|| (j + 1, toks[j].end(), isp));
                }
            }
            return None;
        }
    }
    if toks[i].kind == K::LBracket {
        let close = scan.matching_close(i).filter(|&c| c > i + 1 && toks[c].end() <= limit_byte)?;
        let isp = scan.tok_span(i + 1, close);
        let inner = isp.slice(scan.text);
        let ok = inner.contains("://") || starts_ci(inner.trim(), if after_dot { &["perma.cc/", "web.archive.org/"][..] } else { &["perma.cc/", "web.archive.org/", "www."][..] });
        return ok.then(|| (close + 1, toks[close].end(), isp));
    }
    let w = toks[i].slice(scan.text);
    let is_http = mci(w, &["http", "https"]) && if after_dot { is_tight(scan, i + 1, K::Colon) } else { scan.is_kind(i + 1, K::Colon) };
    let is_doi = after_dot && w.eq_ignore_ascii_case("doi") && (scan.is_kind(i + 1, K::Colon) || (scan.is_kind(i + 1, K::Dot) && scan.is_word_ci(i + 2, "org")));
    let is_perma = !after_dot && w.eq_ignore_ascii_case("perma") && scan.is_kind(i + 1, K::Dot);
    if is_http || is_doi || is_perma { let sc = if is_doi && scan.is_kind(i + 1, K::Colon) { toks.get(i + 2).map_or(toks[i].end(), |t| t.start as usize) } else { toks[i].start as usize }; let end = trim_url_trail(scan.text.as_bytes(), toks[i].start as usize, scan_url_end(scan.text, sc, limit_byte, false)); if end > toks[i].end() + 4 { return Some((scan.tok_after_byte(end), end, BS::new(toks[i].start as usize, end))); } }
    None
}
#[inline] fn is_authored_bib_leg_title(scan: &DocScan<'_>, c: &ParsedCite) -> bool {
    if !matches!(c.kind, CK::Leg(LegCite::Titled { .. })) || c.pins_len > 0 { return false; }
    let pre = scan.clause_before(c.span.start as usize, 120);
    let pre = pre.rsplit('\n').next().unwrap_or(pre);
    let Some((author, mid)) = pre.rsplit_once(',') else { return false };
    let mt = mid.trim();
    if !(mt.is_empty() || mt == "The" || mt.starts_with(['"', '\'', '\u{201c}', '\u{2018}'])) { return false; }
    let mut auth = author.trim().trim_start_matches(|ch: char| ch.is_ascii_digit() || matches!(ch, '.' | ')' | '(' | ' ' | '\t'));
    for sig in ["See also ", "See ", "Cf. ", "Cf "] { if let Some(r) = crate::text::strip_prefix_ascii_ci(auth, sig) { auth = r.trim_start(); break; } }
    let mut cap_words = 0usize;
    for w in auth.split_whitespace() {
        let wt = w.trim_matches(|ch: char| !ch.is_alphanumeric());
        if wt.is_empty() { continue; }
        if wt.chars().next().is_some_and(char::is_uppercase) { cap_words += 1; }
        else if !matches!(wt, "of" | "and" | "for" | "the" | "de" | "la" | "du" | "des" | "et" | "on" | "in") { return false; }
    }
    cap_words >= 2
}
fn drop_absorbed_bare_provisions_and_urls(scan: &DocScan<'_>, out: &mut ParseOutput) {
    let (text, bib_cues) = (scan.text, &URL_GAP_CUES[..5]);
    run_merge_pass(out, |cites, _, keep| {
        for i in 1..cites.len() {
            let Some(prev) = prev_kept(keep, i) else { continue };
            if !matches!(cites[i].kind, CK::Sec(SecCite::Url { .. })) || !matches!(cites[prev].kind, CK::Case(_) | CK::Leg(_) | CK::Sec(SecCite::Journal { .. } | SecCite::Book { .. } | SecCite::Report { .. })) || is_authored_bib_leg_title(scan, &cites[prev]) { continue; }
            let (pe, us, url_s) = (cites[prev].full_span.end as usize, cites[i].full_span.start as usize, cites[i].span.slice(text));
            let (is_doi, prev_sec) = (has_ci(url_s, b"doi.org/") || starts_ci(url_s, &["doi:10.", "doi: 10."]), matches!(cites[prev].kind, CK::Sec(SecCite::Journal { .. } | SecCite::Book { .. } | SecCite::Report { .. })));
            if pe > us || us - pe > if is_doi && prev_sec { 220 } else { 96 } { continue; }
            let (raw_gap, has_blank) = (&text[pe..us], text[pe..us].contains("\n\n"));
            let gap = raw_gap.trim_matches(|c: char| c.is_whitespace() || matches!(c, '.' | ',' | ';' | ':' | '<' | '[' | '(' | ']' | ')' | '-' | '\u{2013}' | '\u{2014}'));
            let (is_doi_wrap, is_cue) = (has_blank && prev_sec && raw_gap.len() <= 120 && !raw_gap.contains(';') && (is_doi || gap.is_empty() || mci(gap, bib_cues)), mci(gap, URL_GAP_CUES) && !(gap.eq_ignore_ascii_case("see") && raw_gap.contains(['.', ';', '\n'])));
            if (has_blank && !is_doi_wrap) || (matches!(cites[prev].kind, CK::Leg(_)) && !matches!(cites[prev].kind, CK::Leg(LegCite::Treaty { .. } | LegCite::Eu { .. } | LegCite::Titled { .. })) && raw_gap.contains(". ") && !is_cue) { continue; }
            let pg_tail = !has_blank && !gap.is_empty() && gap.len() <= 16 && gap.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'-' | b' ' | b'.' | b',' | b'p'));
            let sec_ok = prev_sec && !raw_gap.contains(';') && (is_doi || (!has_blank && (gap.is_empty() || ends_ascii_ci(gap, bib_cues))));
            if !(gap.is_empty() || pg_tail || is_cue || sec_ok || is_doi_wrap) { continue; }
            cites[prev].full_span.end = cites[i].full_span.end;
            if matches!(cites[prev].kind, CK::Sec(SecCite::Journal { .. })) && us - pe <= 48 && !has_blank { cites[prev].span.end = cites[i].span.end; }
            let u = cites[i].url_span.or(Some(cites[i].span)); fill_opt(&mut cites[prev].url_span, u); keep[i] = false;
        }
    });
    out.tmp_spans_a.clear(); out.tmp_spans_a.extend(out.cites.iter().filter(|c| !matches!(c.kind, CK::Ref(RefCite::BareProvision))).map(|c| c.full_span));
    let owners = &out.tmp_spans_a; if owners.is_empty() { return; }
    out.cites.retain(|c| {
        if matches!(c.kind, CK::Sec(SecCite::Url { .. })) { return !spans_enclose(owners, c.span, Some(c.full_span), false, 600); }
        if !matches!(c.kind, CK::Ref(RefCite::BareProvision)) { return true; }
        if c.diagnostic_reason == "section_symbol" { return !spans_enclose(owners, c.span, None, false, 600); }
        let idx = owners.partition_point(|o| o.end <= c.span.start);
        if owners.get(idx).is_some_and(|o| o.start < c.span.end) { return false; }
        if idx > 0 { let pe = owners[idx - 1].end as usize; if pe <= c.span.start as usize && (c.span.start as usize) - pe <= 12 && matches!(text[pe..c.span.start as usize].trim(), "" | "," | "at" | "and" | "&" | "or" | ":") { return false; } }
        if let Some(&next) = owners.get(idx) { if (c.span.end as usize) <= next.start as usize && (next.start as usize) - (c.span.end as usize) <= 16 && matches!(text[c.span.end as usize..next.start as usize].trim(), "" | "," | "of" | "of the" | "to" | "to the" | "in" | "in the" | "under" | "under the") { return false; } }
        true
    });
}
#[inline] fn attach_case_short_from_style(text: &str, cite: &mut ParsedCite, st: BS, parens: &[ParsedParen]) {
    if !matches!(cite.kind, CK::Case(_)) || cite.explicit_short.is_some() { return; }
    let st_s = st.slice(text).trim_end();
    if let Some(open) = st_s.strip_suffix(')').and_then(|b| b.rfind('(')) {
        let inner = st_s[open + 1..st_s.len() - 1].trim();
        if inner.starts_with("The ") && (6..=48).contains(&inner.len()) && !inner.contains('(') && !inner.contains("No") { let off = inner.as_ptr() as usize - text.as_ptr() as usize; cite.explicit_short = Some(BS::new(off, off + inner.len())); return; }
    }
    let found = find_paren_short(text, cite, parens, st_s, 36, false);
    fill_opt(&mut cite.explicit_short, found);
}

fn attach_styles_and_signals(scan: &DocScan<'_>, options: &crate::Options, out: &mut ParseOutput) {
    let (notes, mut note_cursor, mut prev_end, mut prev_non_leg_end, mut prev_authored_leg) = (options.notes.as_deref().unwrap_or(&[]), 0usize, 0usize, 0usize, false);
    for cite in &mut out.cites {
        let core_start = cite.span.start as usize;
        while note_cursor < notes.len() && notes[note_cursor].end <= core_start { note_cursor += 1; }
        let note_floor = notes.get(note_cursor).filter(|n| n.start <= core_start && core_start < n.end).map_or(0, |n| n.start);
        let (mut para_f, core_tok) = (scan.para_floor(core_start).max(note_floor), scan.tok_at_or_after(core_start));
        if matches!(cite.kind, CK::Case(_)) && para_f > prev_end && para_f > note_floor {
            let pf_tok = scan.tok_at_or_after(para_f);
            let starts_vs = pf_tok < core_tok && scan.tokens[pf_tok].kind == K::Word && matches!(scan.tokens[pf_tok].slice(scan.text), "v" | "vs" | "versus" | "c");
            let unbal_rp = (pf_tok..core_tok).any(|k| scan.tokens[k].kind == K::RParen && scan.matching_open(k).is_some_and(|o| o < pf_tok));
            let prev_t = scan.text[prev_end..para_f].trim_end();
            let prev_comma = (prev_t.ends_with(',') || ends_ascii_ci(prev_t, &["reported in", " and"])) && (DocScan::has_versus(prev_t) || prev_t.contains("dated ")) && !(pf_tok < core_tok && scan.is_num_le(pf_tok, 3));
            if starts_vs || unbal_rp || prev_comma { para_f = scan.para_floor(para_f.saturating_sub(2)).max(note_floor); }
        }
        let q_before = core_tok > 0 && (is_qclose(scan.tokens[core_tok - 1]) || (core_tok >= 2 && scan.tokens[core_tok - 1].kind == K::Comma && is_qclose(scan.tokens[core_tok - 2])));
        let eff_prev_end = if is_book_imprint(cite) || (q_before && matches!(cite.kind, CK::Sec(SecCite::Journal { .. }))) || (prev_authored_leg && matches!(cite.kind, CK::Sec(SecCite::Url { .. }))) { prev_non_leg_end } else { prev_end };
        let (floor_byte, floor_tok) = (eff_prev_end.max(para_f), tighten_sentence_floor(scan, eff_prev_end.max(para_f), core_start));
        if cite.style.is_none() && floor_tok < core_tok {
            let pft = scan.tok_at_or_after(floor_byte);
            let style_span = match cite.kind {
                CK::Case(CaseCite::Reporter { reporter, .. }) if q_before && vocab().surface_flags(reporter.slice(scan.text)) & sflags::JOURNAL != 0 => find_work_style(scan, floor_tok, pft, core_tok, false, false),
                CK::Case(_) => find_case_style(scan, floor_tok, core_tok),
                CK::Leg(LegCite::ChapterSeries { .. } | LegCite::Cap { .. } | LegCite::Subsidiary { .. } | LegCite::Code { .. }) => find_leg_style(scan, floor_tok, core_tok),
                CK::Sec(SecCite::Journal { .. }) if !q_before => DocScan::has_versus(scan.text.get(floor_byte..cite.span.start as usize).unwrap_or("")).then(|| find_case_style(scan, floor_tok, core_tok)).flatten().or_else(|| find_work_style(scan, floor_tok, pft, core_tok, false, false)),
                CK::Sec(SecCite::Journal { .. } | SecCite::Book { .. } | SecCite::Report { .. } | SecCite::Url { .. }) => find_work_style(scan, floor_tok, pft, core_tok, matches!(cite.kind, CK::Sec(SecCite::Book { .. })), matches!(cite.kind, CK::Sec(SecCite::Url { .. }))),
                CK::Ref(RefCite::Supra { .. } | RefCite::ShortReporter { .. }) => find_supra_or_short_style(scan, floor_tok, core_tok, matches!(cite.kind, CK::Ref(RefCite::Supra { .. }))),
                CK::Ref(RefCite::Ibid) => find_named_ibid_style(scan, floor_tok, core_tok),
                _ => None,
            };
            if let Some(st) = style_span {
                cite.style = Some(st); cite.full_span.start = cite.full_span.start.min(st.start);
                attach_case_short_from_style(scan.text, cite, st, &out.parens);
                let st_s = st.slice(scan.text);
                if let CK::Leg(LegCite::Subsidiary { ref mut authority, .. }) = cite.kind { if st_s.contains("Rules of Court") || st_s.contains("Court Rules") || st_s.contains("Civil Procedure Rules") { *authority = Authority::CourtRule; } }
                if let CK::Sec(SecCite::Book { ref mut chapter, .. }) = cite.kind { if is_book_chapter_context(st_s) && has_any(st_s, &[b", ed", b" (ed", b", dir", b" (dir", b"edited by"]) { *chapter = true; } }
            }
        }
        if let Some(st) = cite.style {
            cite.full_span.start = cite.full_span.start.min(st.start);
            if cite.year_num.is_none() && matches!(cite.kind, CK::Case(_)) { let gs = scan.tok_at_or_after(st.end as usize); if gs + 2 < core_tok && scan.is_kind(gs, K::LParen) && scan.is_kind(gs + 2, K::RParen) { if let Some((_, y)) = scan.tok_year(gs + 1) { cite.year_num = y; } } }
        }
        if let Some(sig) = find_leading_signal(scan, prev_end.max(scan.para_floor(cite.full_span.start as usize)), cite.full_span.start as usize) { cite.signal = Some(sig); }
        prev_end = prev_end.max(cite.full_span.end as usize);
        prev_authored_leg = is_authored_bib_leg_title(scan, cite);
        if !matches!(cite.kind, CK::Leg(_)) { prev_non_leg_end = prev_non_leg_end.max(cite.full_span.end as usize); }
    }
}
fn attach_pre_locators(scan: &DocScan<'_>, out: &mut ParseOutput) {
    let (toks, mut prev_end) = (&scan.tokens, 0usize);
    for cite in &mut out.cites {
        if matches!(cite.kind, CK::Leg(_) | CK::Case(_) | CK::Ref(RefCite::Supra { .. } | RefCite::PreOfNamed { .. })) {
            let (target_start, allow_direct) = (cite.full_span.start as usize, matches!(cite.kind, CK::Leg(LegCite::Titled { .. } | LegCite::Constitution { .. } | LegCite::Cap { .. } | LegCite::Numbered { .. } | LegCite::Treaty { .. })));
            let target_ti = scan.tok_at_or_after(target_start);
            let maybe_pre = target_ti > 0 && { let pi = target_ti - 1 - usize::from(target_ti > 1 && matches!(toks[target_ti - 1].kind, K::Comma | K::LParen | K::LBracket)); let pt = toks[pi]; matches!(pt.kind, K::Number | K::RParen | K::RBracket) || (pt.kind == K::Word && (mci(pt.slice(scan.text), PRE_LOC_CUES) || (allow_direct && (pt.len <= 2 || crate::text::is_roman_ascii(pt.slice(scan.text), 6))))) };
            if maybe_pre {
                let (floor, new_start, old_ps, old_pe) = (crate::v2::link::ref_pass::pre_locator_floor(scan, prev_end, target_start), out.pins.len() as u32, cite.pins_start as usize, cite.pins_start as usize + cite.pins_len as usize);
                if let Some((phrase, pin_sp)) = crate::v2::link::ref_pass::parse_pre_locator_before(scan, floor, target_ti, allow_direct, &mut out.pins) {
                    if matches!(cite.kind, CK::Case(_)) && is_bad_case_stat_pin(scan.text, phrase, &out.pins[new_start as usize..]) { out.pins.truncate(new_start as usize); }
                    else { finish_prepend_pins(&mut out.pins, cite, new_start, old_ps, old_pe, Some(pin_sp)); cite.full_span.start = phrase.start; cite.signal = find_leading_signal(scan, prev_end.max(scan.para_floor(phrase.start as usize)), phrase.start as usize); }
                }
            }
        }
        prev_end = prev_end.max(cite.full_span.end as usize);
    }
}

/// Shared zero-alloc backward capitalized-word walker (exact `STARTS_UPPER` semantics).
#[derive(Clone, Copy)]
struct CapWalk<'a> {
    max_words: usize, stop_nl: bool, stop_cs: &'a [&'a str], stop_ci: &'a [&'a str], stop_after_hit_only: bool,
    conns: &'a [&'a str], conns_cs: bool, conns_after_hit: bool, allow_comma_colon: bool, allow_tilde_tight: bool, min_cap_len: u16,
}
#[inline] fn walk_cap_back(scan: &DocScan<'_>, floor_tok: usize, end_i: usize, w: CapWalk<'_>) -> Option<(usize, usize, usize)> {
    let (toks, mut cur, mut best, mut words, mut cap_hits) = (&scan.tokens, end_i, None::<usize>, 0usize, 0usize);
    while cur > floor_tok && words < w.max_words {
        let prev = toks[cur - 1]; if w.stop_nl && prev.has(F::NEWLINE_BEFORE) && cur < end_i { break; }
        match prev.kind {
            K::Word if prev.has(F::STARTS_UPPER) && prev.len >= w.min_cap_len => {
                let s = prev.slice(scan.text);
                if (!w.stop_after_hit_only || best.is_some()) && (w.stop_cs.contains(&s) || mci(s, w.stop_ci)) { break; }
                best = Some(cur - 1); cur -= 1; words += 1; cap_hits += 1;
            }
            K::Word if (!w.conns_after_hit || best.is_some()) && { let s = prev.slice(scan.text); if w.conns_cs { w.conns.contains(&s) } else { mci(s, w.conns) } } => { cur -= 1; words += 1; }
            K::Amp | K::Dash | K::Dot if best.is_some() => cur -= 1,
            K::Comma | K::Colon if w.allow_comma_colon && best.is_some() => cur -= 1,
            K::OtherPunct if w.allow_tilde_tight && prev.slice(scan.text) == "~" && !prev.has(F::SPACE_BEFORE) => cur -= 1,
            _ => break,
        }
    }
    best.map(|s| (s, words, cap_hits))
}
fn find_named_ibid_style(scan: &DocScan<'_>, floor_tok: usize, core_tok: usize) -> Option<BS> {
    if core_tok <= floor_tok + 1 || scan.tokens[core_tok].has(F::NEWLINE_BEFORE) || scan.tokens[core_tok - 1].kind != K::Comma { return None; }
    let (s, _, _) = walk_cap_back(scan, floor_tok, core_tok - 1, CapWalk {
        max_words: 8, stop_nl: true, stop_cs: &[], stop_ci: &["see", "cf", "also", "but", "contra", "accord", "compare", "citing", "quoting", "in", "and", "or", "however", "moreover", "similarly", "further", "note", "voir"],
        stop_after_hit_only: false, conns: &["of", "the", "and", "v", "de", "du", "la", "le"], conns_cs: false, conns_after_hit: true, allow_comma_colon: false, allow_tilde_tight: false, min_cap_len: 1,
    })?;
    is_clean_left_boundary(scan, floor_tok, s, false).then(|| scan.tok_span(s, core_tok - 1))
}

fn tighten_sentence_floor(scan: &DocScan<'_>, floor_byte: usize, core_start: usize) -> usize {
    let toks = &scan.tokens;
    let (start_tok, mut i) = (scan.tok_at_or_after(floor_byte.max(core_start.saturating_sub(500))), scan.tok_at_or_after(core_start));
    let end_tok = i;
    while i > start_tok {
        i -= 1; let t = toks[i];
        if matches!(t.kind, K::QuoteClose | K::QuoteStraight) && i > start_tok && toks[i - 1].kind == K::Dot && i + 1 < end_tok && toks[i + 1].has(F::SPACE_BEFORE) {
            let abbrev = i >= start_tok + 2 && toks[i - 2].kind == K::Word && { let pw = toks[i - 2].slice(scan.text); pw.len() == 1 || vocab().is_non_sentence_abbrev(pw) };
            let nw = toks[i + 1];
            if !abbrev && nw.kind == K::Word && nw.has(F::STARTS_UPPER) { return i + 1; }
        }
        if matches!(t.kind, K::RParen | K::RBracket | K::QuoteClose) { if let Some(open) = scan.matching_open(i).filter(|&o| o >= start_tok) { i = open; continue; } }
        if t.kind == K::Semi {
            let is_ex = scan.is_word_ci(i + 1, "ex") && scan.is_word_any(i + 2, &["parte", "p", "rel"]);
            let is_vs = |x: &Token| x.kind == K::Word && matches!(x.slice(scan.text), "v" | "V" | "vs" | "Vs");
            let is_consol = !is_ex && i > start_tok && i + 2 < end_tok && toks[i + 1..end_tok].iter().any(is_vs) && toks[start_tok..i].iter().any(is_vs) && !toks[start_tok..i].iter().any(|x| x.has(F::IS_YEAR) || x.kind == K::Semi);
            if !is_ex && !is_consol { return i + 1; }
        }
        if t.kind == K::Dot && i + 1 < end_tok && toks[i + 1].has(F::SPACE_BEFORE) {
            if i > start_tok && toks[i - 1].kind == K::Word { let pw = toks[i - 1].slice(scan.text); if pw.len() == 1 || vocab().is_non_sentence_abbrev(pw) { continue; } }
            let nw = toks[i + 1]; if matches!(nw.kind, K::Amp | K::Dash | K::Number) || nw.slice(scan.text) == "_" || (nw.kind == K::Word && !nw.has(F::STARTS_UPPER)) { continue; }
            return i + 1;
        }
    }
    start_tok
}
fn find_case_style_right_trim(scan: &DocScan<'_>, floor_tok: usize, core_tok: usize) -> usize {
    let (toks, mut style_end) = (&scan.tokens, core_tok);
    let is_blank = |k: usize| matches!(toks[k].slice(scan.text), "_" | "-" | "—" | "–");
    for _ in 0..8 {
        let prev = style_end;
        while style_end > floor_tok && matches!(toks[style_end - 1].kind, K::Comma | K::LParen | K::LBracket | K::Colon) { style_end -= 1; }
        if style_end >= floor_tok + 3 && is_blank(style_end - 1) {
            let mut k = style_end - 1; while k > floor_tok && is_blank(k - 1) { k -= 1; }
            let mut r = k; while r > floor_tok && matches!(toks[r - 1].kind, K::Word | K::Dot) { r -= 1; }
            if r < k && r > floor_tok && is_blank(r - 1) { let mut k2 = r - 1; while k2 > floor_tok && is_blank(k2 - 1) { k2 -= 1; } style_end = k2; continue; }
        }
        if style_end >= floor_tok + 3 && toks[style_end - 1].kind == K::RBracket {
            if let Some(o) = scan.matching_open(style_end - 1).filter(|&o| o >= floor_tok) {
                if style_end - 1 == o + 2 && toks[o + 1].has(F::IS_YEAR) { style_end = o; continue; }
                if style_end - o <= 6 { if let Some(po) = (o.saturating_sub(11).max(floor_tok + 1)..=o).rev().find_map(|b| (toks[b - 1].kind == K::RParen).then(|| skip_paren_left(scan, floor_tok, b, usize::MAX).filter(|&po| toks[po + 1..b - 1].iter().any(|t| t.has(F::IS_YEAR)))).flatten()) { style_end = po; continue; } }
            }
        }
        if style_end >= floor_tok + 3 && toks[style_end - 1].kind == K::RParen { if let Some(o) = skip_paren_left(scan, floor_tok, style_end, 10).filter(|&o| toks[o + 1..style_end - 1].iter().any(|t| t.has(F::IS_YEAR))) { style_end = o; continue; } }
        if style_end >= floor_tok + 2 && scan.is_word_any(style_end - 1, &["in", "as", "at"]) && scan.is_word_ci(style_end - 2, "reported") { style_end -= 2; continue; }
        if style_end == prev { break; }
    }
    (floor_tok..style_end).find(|&k| toks[k].kind == K::Comma && k + 1 < style_end && ((toks[k + 1].slice(scan.text) == "Order" && scan.is_word_ci(k + 2, "of")) || (mci(toks[k + 1].slice(scan.text), NO_KW) && scan.is_kind(k + 2, K::Dot)))).unwrap_or(style_end)
}

pub(crate) fn find_case_style(scan: &DocScan<'_>, floor_tok: usize, core_tok: usize) -> Option<BS> {
    let (toks, style_end) = (&scan.tokens, find_case_style_right_trim(scan, floor_tok, core_tok));
    if style_end <= floor_tok { return None; }
    // 1. Versus style (`P v. D`)
    let (mut vs_idx, mut j) = (None, style_end);
    while j > floor_tok {
        j -= 1;
        if toks[j].kind == K::RParen { if let Some(o) = scan.matching_open(j).filter(|&o| o >= floor_tok) { j = o; continue; } }
        if toks[j].kind == K::Word {
            let w = toks[j].slice(scan.text);
            if matches!(w, "v" | "V" | "vs" | "Vs" | "VS" | "Vrs" | "VRS" | "versus" | "VERSUS" | "c" | "lwn" | "Lwn") && (w != "c" || is_tight_dot(scan, j + 1) || (j > floor_tok && toks[j - 1].slice(scan.text) == "R")) && j > floor_tok && j + 1 < style_end { vs_idx = Some(j); break; }
        }
    }
    if let Some(vi) = vs_idx {
        let (r, mut lower_run, mut pdepth) = (skip_tight_dot(scan, vi + 1), 0usize, 0usize);
        let mut right_prose = toks[style_end - 1].kind == K::Word && !toks[style_end - 1].has(F::STARTS_UPPER) && matches!(toks[style_end - 1].slice(scan.text), "at" | "in" | "of" | "by" | "to" | "for" | "from" | "on" | "is" | "was" | "were");
        for tk in &toks[r..style_end] {
            if tk.kind == K::LParen { pdepth += 1; continue; }
            if tk.kind == K::RParen { pdepth = pdepth.saturating_sub(1); lower_run = 0; continue; }
            if pdepth > 0 { continue; }
            if tk.kind == K::Word && !tk.has(F::STARTS_UPPER) && !PARTY_LOWER_CONNS[..16].contains(&tk.slice(scan.text)) { lower_run += 1; if lower_run >= 3 { right_prose = true; break; } }
            else if tk.kind == K::Word && tk.has(F::STARTS_UPPER) { lower_run = 0; }
        }
        if r >= style_end || right_prose || (toks[r].kind == K::Word && !toks[r].has(F::STARTS_UPPER) && !matches!(toks[r].slice(scan.text), "the" | "de" | "la" | "le" | "l")) { return None; }
        let sp = scan.tok_span(walk_party_left(scan, floor_tok, vi, toks[vi].slice(scan.text) == "c")?, style_end);
        if (5..=260).contains(&sp.len()) { return Some(sp); }
    }
    // 2. Trailing `(Re)`
    if style_end >= floor_tok + 3 && toks[style_end - 1].kind == K::RParen {
        if let Some(sp) = skip_paren_left(scan, floor_tok, style_end, 3).filter(|&o| style_end - 1 == o + 2 && scan.is_word_ci(o + 1, "re")).and_then(|o| walk_party_left(scan, floor_tok, o, false)).map(|ls| scan.tok_span(ls, style_end)).filter(|sp| (5..=220).contains(&sp.len())) { return Some(sp); }
    }
    // 3. Single-party (`Re`, `In re`, `Matter of`, `Ex parte`, `Reference re`, `Renvoi`)
    for k in (floor_tok..style_end).rev() {
        if toks[k].kind != K::Word { continue; }
        let w = toks[k].slice(scan.text);
        let is_lead = (w == "Re" && (scan.is_cap(k + 1) || (scan.is_kind(k + 1, K::Colon) && scan.is_cap(k + 2)))) || (w == "Matter" && scan.is_word_ci(k + 1, "of"))
            || (w.eq_ignore_ascii_case("In") && toks.get(k + 1).is_some_and(|t| t.slice(scan.text).eq_ignore_ascii_case("re") && !(w == "in" && t.slice(scan.text) == "Re")))
            || (w == "In" && scan.is_word_ci(k + 1, "Marriage") && scan.is_word_ci(k + 2, "of")) || (w.eq_ignore_ascii_case("In") && scan.is_word_ci(k + 1, "the") && scan.is_word_any(k + 2, &["matter", "marriage", "estate"]))
            || (w.eq_ignore_ascii_case("Ex") && scan.is_word_ci(k + 1, "parte")) || (w == "Reference" && scan.is_word_ci(k + 1, "re")) || w == "Renvoi";
        if !is_lead || (w.eq_ignore_ascii_case("Ex") && k > floor_tok && toks[k - 1].kind == K::Semi) || (w == "Matter" && k >= floor_tok + 2 && scan.is_word_ci(k - 1, "the") && scan.is_word_ci(k - 2, "in")) { continue; }
        if w == "Re" && k > floor_tok && (scan.is_word_ci(k - 1, "Reference") || (scan.is_word_ci(k - 1, "In") && !has_ci(scan.tok_span(k, style_end).slice(scan.text), b"ex parte"))) { continue; }
        let sp = scan.tok_span(k, style_end); if (5..=220).contains(&sp.len()) { return Some(sp); }
    }
    // 4. Short single-party case style or EU judgment name before `C-NNN/YY`
    let is_eu = core_tok < toks.len() && toks[core_tok].kind == K::Word && ((matches!(toks[core_tok].slice(scan.text), "C" | "T" | "F") && scan.is_kind(core_tok + 1, K::Dash)) || (scan.is_word_ci(core_tok, "case") && toks.get(core_tok + 1).is_some_and(|t| matches!(t.slice(scan.text), "C" | "T" | "F"))));
    if core_tok < toks.len() && (matches!(toks[core_tok].kind, K::LBracket | K::LParen) || is_eu) && style_end > floor_tok {
        let (mut cur, mut words) = (style_end, 0usize);
        while cur > floor_tok && words < 4 {
            let prev = toks[cur - 1]; if prev.has(F::NEWLINE_BEFORE) && cur < style_end { break; }
            if prev.kind == K::Word && prev.has(F::STARTS_UPPER) && (prev.len >= 3 || (is_eu && prev.len >= 2)) {
                let w = prev.slice(scan.text); if SIGNAL_OR_PROSE_LEAD.contains(&w) || mci(w, CASE_LEAD_STOPPERS) || is_month(w) || mci(w, SINGLE_PARTY_STOP) { break; }
                cur -= 1; words += 1;
            } else if is_eu && words > 0 && prev.kind == K::Word && matches!(prev.slice(scan.text), "and" | "of" | "de" | "la" | "des" | "du" | "van" | "von") { cur -= 1; } else { break; }
        }
        if words > 0 && is_clean_left_boundary(scan, floor_tok, cur, is_eu) { let sp = scan.tok_span(cur, style_end); if (2..=48).contains(&sp.len()) { return Some(sp); } }
    }
    None
}

fn walk_party_left(scan: &DocScan<'_>, floor_tok: usize, vs_idx: usize, is_fr_vs: bool) -> Option<usize> {
    let (toks, mut cur, mut best, mut words) = (&scan.tokens, vs_idx, None, 0usize);
    while cur > floor_tok && words < 16 {
        let prev = toks[cur - 1];
        if prev.kind == K::Word && matches!(prev.slice(scan.text), "References" | "Citations" | "Authorities") && cur >= floor_tok + 2 && matches!(toks[cur - 2].slice(scan.text), "Paragraph" | "Page" | "Case" | "Tab") && best.is_some() { break; }
        match prev.kind {
            K::RParen => {
                if toks[cur].has(F::NEWLINE_BEFORE) { break; }
                let Some(open) = skip_paren_left(scan, floor_tok, cur, 18).filter(|&o| !toks[o + 1..cur - 1].iter().any(|t| t.has(F::IS_YEAR) || t.slice(scan.text) == "$")) else { break };
                cur = open; words += 1;
            }
            K::Dot => { if cur >= floor_tok + 4 && scan.is_word_ci(cur - 2, "g") && scan.is_kind(cur - 3, K::Dot) && scan.is_word_ci(cur - 4, "e") && best.is_some() { break; } cur -= 1; }
            K::Amp | K::Dash | K::QuoteClose | K::QuoteStraight => cur -= 1,
            K::Semi if cur < vs_idx && scan.is_word_ci(cur, "ex") && scan.is_word_any(cur + 1, &["rel", "parte", "p"]) => cur -= 1,
            K::Slash if cur < vs_idx && toks[cur].slice(scan.text) == "a" && cur >= floor_tok + 2 && toks[cur - 2].slice(scan.text) == "t" => cur -= 1,
            K::Number if prev.len <= 8 => {
                let is_list_num = toks.get(cur).is_some_and(|t| t.kind == K::Dot && !t.has(F::SPACE_BEFORE));
                let pre_tab = cur >= floor_tok + 2 && scan.is_word_any(cur - 2, &["tab", "tabs", "para", "paras", "page", "ref"]);
                let pre_cue = cur >= floor_tok + 2 && ((scan.is_kind(cur - 2, K::Dot) && cur >= floor_tok + 3 && scan.is_word_any(cur - 3, NO_KW))
                    || scan.is_word_any(cur - 2, &["no", "nos", "local", "plan", "lot", "block", "district", "ward", "unit", "section", "division", "see", "cf", "re", "v", "vs"])
                    || (scan.is_kind(cur - 2, K::Dash) && !prev.has(F::SPACE_BEFORE) && !toks[cur - 2].has(F::SPACE_BEFORE) && prev.len == 4 && cur >= floor_tok + 3 && toks[cur - 3].kind == K::Number && toks[cur - 3].len == 4));
                let is_corp = (prev.len >= 5 && !prev.has(F::IS_YEAR)) || (prev.len == 4 && is_tight(scan, cur, K::Dash) && toks.get(cur + 1).is_some_and(|t| t.kind == K::Number && t.len == 4));
                let lead_yr = prev.has(F::IS_YEAR) && !prev.has(F::NEWLINE_BEFORE) && !toks[cur].has(F::NEWLINE_BEFORE) && best == Some(cur)
                    && (cur - 1 == floor_tok || matches!(toks[cur - 2].kind, K::Semi | K::Colon) || (toks[cur - 2].kind == K::Word && is_prose_lead(scan, cur - 2)));
                if is_list_num || pre_tab || ((prev.has(F::NEWLINE_BEFORE) || cur - 1 == floor_tok) && prev.len <= 4 && !pre_cue && !lead_yr && best.is_some()) || (prev.has(F::IS_YEAR) && !lead_yr && best.is_some()) { break; }
                if !is_corp && !pre_cue && !lead_yr && best.is_some() {
                    let after_sig = cur >= floor_tok + 2 && toks[cur - 2].kind == K::Word && matches!(toks[cur - 2].slice(scan.text), "See" | "Cf" | "Compare" | "Contra" | "Accord" | "Voir" | "In");
                    let mid_cap = !prev.has(F::NEWLINE_BEFORE) && prev.len <= 3 && prev2_nonprose_cap(scan, floor_tok, cur);
                    if !after_sig && !mid_cap { break; }
                }
                best = Some(cur - 1); cur -= 1; words += 1;
            }
            K::Word => {
                let w = prev.slice(scan.text);
                if mci(w, CASE_LEAD_STOPPERS) && best.is_some() { break; }
                if prev.has(F::STARTS_UPPER) {
                    let is_upper_in_stop = prev.has(F::ALL_UPPER) && w == "IN" && !(toks.get(cur).is_some_and(|t| { let tw = t.slice(scan.text); tw.eq_ignore_ascii_case("re") || (tw.eq_ignore_ascii_case("the") && scan.is_word_any(cur + 1, &["matter", "estate", "marriage"])) }));
                    if best.is_some() && (SIGNAL_OR_PROSE_LEAD.contains(&w) || is_upper_in_stop || mci(w, &["tab", "tabs", "us", "uk", "au", "ca", "nz"])) { break; }
                    best = Some(cur - 1); cur -= 1; words += 1;
                }
                else if w == "in" { if !(best.is_some() && toks.get(cur).is_some_and(|t| { let tw = t.slice(scan.text); tw.eq_ignore_ascii_case("re") || (tw.eq_ignore_ascii_case("the") && scan.is_word_any(cur + 1, &["matter", "estate", "marriage"])) || matches!(tw, "bankruptcy" | "liquidation" | "trust") })) { break; } cur -= 1; words += 1; }
                else if w == "on" { if !(best.is_some() && scan.is_word_any(cur, &["behalf", "the"])) { break; } cur -= 1; words += 1; }
                else if prev.has(F::HAS_UPPER) { best = Some(cur - 1); cur -= 1; words += 1; }
                else if !prev.has(F::SPACE_BEFORE) && cur >= floor_tok + 3 && toks[cur - 2].kind == K::Dot && !toks[cur - 2].has(F::SPACE_BEFORE) && scan.is_cap(cur - 3) && matches!(w, "com" | "org" | "net" | "ca" | "io" | "gov" | "edu" | "uk" | "au") { best = Some(cur - 3); cur -= 3; words += 1; }
                else if matches!(w, "de" | "van" | "von" | "la" | "le" | "du") && best == Some(cur) && scan.is_cap(cur) { best = Some(cur - 1); cur -= 1; words += 1; }
                else if PARTY_LOWER_CONNS.contains(&w) {
                    if (w == "of" && best.is_some() && cur >= floor_tok + 2 && toks[cur - 2].kind == K::Word && !toks[cur - 2].has(F::STARTS_UPPER)) || (matches!(w, "t" | "a") && !((w == "a" && cur >= floor_tok + 2 && scan.is_kind(cur - 2, K::Slash)) || (w == "t" && cur < vs_idx && scan.is_kind(cur, K::Slash)))) { break; }
                    cur -= 1; words += 1;
                } else if w == "or" && best.is_some() && prev2_nonprose_cap(scan, floor_tok, cur) { cur -= 1; words += 1; }
                else if !prev.has(F::SPACE_BEFORE) && cur >= floor_tok + 3 && toks[cur - 2].kind == K::Dash && !toks[cur - 2].has(F::SPACE_BEFORE) && scan.is_cap(cur - 3) { best = Some(cur - 3); cur -= 3; words += 1; }
                else if (is_fr_vs || toks.get(cur).is_some_and(|t| matches!(t.slice(scan.text), "des" | "du" | "de" | "la") || FR_INST_ADJ.contains(&t.slice(scan.text)))) && cur >= floor_tok + 2 && toks[cur - 2].kind == K::Word && (toks[cur - 2].has(F::STARTS_UPPER) || !w.is_ascii() || (cur >= floor_tok + 3 && scan.is_cap(cur - 3))) { cur -= 1; words += 1; }
                else { break; }
            }
            K::Comma if cur < vs_idx && toks[cur].kind == K::Word && (mci(toks[cur].slice(scan.text), &["inc", "ltd", "corp", "co", "llc", "llp", "plc", "jr", "sr", "s", "n", "a", "et", "and"]) || (toks[cur].has(F::STARTS_UPPER) && prev2_nonprose_cap(scan, floor_tok, cur))) => cur -= 1,
            _ => break,
        }
    }
    let mut s = best?;
    while s < vs_idx && toks[s].kind == K::Word && !toks[s].has(F::STARTS_UPPER) && !toks[s].has(F::HAS_UPPER) && !matches!(toks[s].slice(scan.text), "de" | "van" | "von" | "la" | "le" | "du") { s += 1; }
    (s < vs_idx).then_some(s)
}

pub(crate) fn find_leg_style(scan: &DocScan<'_>, floor_tok: usize, core_tok: usize) -> Option<BS> {
    let (toks, mut end_i) = (&scan.tokens, core_tok);
    while end_i > floor_tok && matches!(toks[end_i - 1].kind, K::Comma | K::LParen | K::LBracket) { end_i -= 1; }
    let last = if end_i > floor_tok { toks[end_i - 1] } else { return None };
    if last.kind != K::Word || !last.has(F::STARTS_UPPER) { return None; }
    let roc = last.slice(scan.text).eq_ignore_ascii_case("court") && end_i >= floor_tok + 3 && scan.is_word_ci(end_i - 2, "of") && scan.is_word_ci(end_i - 3, "rules");
    if !roc && vocab().first_info(last.slice(scan.text)).is_none_or(|f| f.flags & sflags::LEG_NOUN == 0) { return None; }
    let (mut start, mut cur, mut words) = (end_i - 1, end_i - 1, 0usize);
    while cur > floor_tok && words < 12 {
        let prev = toks[cur - 1];
        if prev.kind == K::Word && prev.has(F::STARTS_UPPER) && !is_prose_lead(scan, cur - 1) && !mci(prev.slice(scan.text), &["section", "sections", "article", "part", "division", "div", "schedule", "sched", "chapter", "clause", "the", "of", "in", "matter"]) { start = cur - 1; cur -= 1; words += 1; }
        else if prev.kind == K::Word && mci(prev.slice(scan.text), &["of", "and", "for", "the", "to", "on", "de", "la", "du", "des"]) {
            if prev.slice(scan.text).eq_ignore_ascii_case("of") && cur >= floor_tok + 2 { let bp = toks[cur - 2].slice(scan.text); if matches!(bp, "I" | "II" | "III" | "IV" | "V" | "VI" | "VII" | "VIII" | "IX" | "X") || mci(bp, &["section", "article", "part", "division", "schedule", "chapter", "matter"]) || toks[cur - 2].kind == K::Number { break; } }
            if prev.slice(scan.text).eq_ignore_ascii_case("the") && cur >= floor_tok + 2 && scan.is_word_any(cur - 2, &["of", "in", "under"]) { break; }
            cur -= 1; words += 1;
        } else if prev.kind == K::OtherPunct && prev.slice(scan.text) == "~" { return None; } else { break; }
    }
    (start < end_i - 1).then(|| scan.tok_span(start, end_i))
}

fn find_work_style(scan: &DocScan<'_>, floor_tok: usize, para_floor_tok: usize, core_tok: usize, is_book: bool, is_url: bool) -> Option<BS> {
    let (toks, mut end_i) = (&scan.tokens, core_tok);
    let trim_punct = |e: &mut usize| while *e > floor_tok && matches!(toks[*e - 1].kind, K::Comma | K::Colon | K::LBracket | K::Dot) { *e -= 1; };
    if is_url && end_i > floor_tok && toks[end_i - 1].kind == K::OtherPunct && toks[end_i - 1].slice(scan.text) == "<" { end_i -= 1; }
    trim_punct(&mut end_i);
    if end_i > floor_tok && scan.is_word_ci(end_i - 1, "online") { end_i -= 1; while end_i > floor_tok && toks[end_i - 1].kind == K::Comma { end_i -= 1; } if end_i >= floor_tok + 3 && toks[end_i - 1].kind == K::RParen { if let Some(o) = skip_paren_left(scan, floor_tok, end_i, 4) { end_i = o; } } while end_i > floor_tok && toks[end_i - 1].kind == K::Comma { end_i -= 1; } }
    else if is_url && end_i >= floor_tok + 2 && scan.is_word_ci(end_i - 1, "at") && scan.is_word_ci(end_i - 2, "available") { end_i -= 2; trim_punct(&mut end_i); }
    if is_url && end_i >= floor_tok + 3 && toks[end_i - 1].kind == K::RParen { if let Some(o) = skip_paren_left(scan, floor_tok, end_i, 6).filter(|&o| toks[o + 1..end_i - 1].iter().any(|t| t.has(F::IS_YEAR))) { end_i = o; while end_i > floor_tok && matches!(toks[end_i - 1].kind, K::Dot | K::Comma) { end_i -= 1; } } }
    if end_i <= floor_tok { return None; }
    if is_qclose(toks[end_i - 1]) {
        let close_ch = toks[end_i - 1].slice(scan.text);
        let match_open = |k: usize| match close_ch { "\u{201d}" => toks[k].slice(scan.text) == "\u{201c}", "\u{2019}" => toks[k].slice(scan.text) == "\u{2018}", _ => matches!(toks[k].kind, K::QuoteOpen | K::QuoteStraight) };
        if let Some(oq) = scan.matching_open(end_i - 1).filter(|&o| o >= floor_tok && match_open(o)).or_else(|| (floor_tok..end_i - 1).rev().find(|&k| match_open(k) && (k == floor_tok || toks[k].has(F::SPACE_BEFORE) || matches!(toks[k - 1].kind, K::Comma | K::Dot)))) { return Some(scan.tok_span(walk_author_left(scan, if !is_book && oq == floor_tok && oq > para_floor_tok + 1 && toks[oq - 1].kind == K::Dot { para_floor_tok } else { floor_tok }, oq), end_i)); }
    }
    if !is_book && !is_url { if let Some(oq) = (floor_tok..end_i).rev().find(|&k| matches!(toks[k].kind, K::QuoteOpen | K::QuoteStraight)).filter(|&oq| (3..=24).contains(&(end_i - oq))) { return Some(scan.tok_span(walk_author_left(scan, floor_tok, oq), end_i)); } }
    if is_book {
        let (mut cur, mut start, mut words, mut cap_non_art, mut has_comma, mut lower_run) = (end_i, None, 0usize, 0usize, false, 0usize);
        while cur > floor_tok && words < 60 {
            if cur < end_i && toks[cur].has(F::BLANK_LINE_BEFORE) { break; }
            let prev = toks[cur - 1]; if prev.kind == K::Semi { break; }
            if prev.kind == K::RParen {
                if let Some(open) = skip_paren_left(scan, floor_tok, cur, 9) { let ie = scan.tok_span(open + 1, cur - 1).slice(scan.text).trim().trim_end_matches('.'); if mci(ie, &["ed", "eds", "dir", "dirs", "trans", "comp", "rev"]) || (cur - open <= 8 && !ie.contains(';') && (ie.chars().next().is_some_and(|c| c.is_ascii_digit() || c.is_uppercase()) || has_any(ie, &[b"ed", b"vol", b"series", b"paper"]))) { cur = open; continue; } }
                break;
            }
            if prev.kind == K::Dot && cur < end_i && toks[cur].has(F::SPACE_BEFORE) && cur >= floor_tok + 2 && toks[cur - 2].kind == K::Word && toks[cur - 2].len > 3 && !vocab().is_non_sentence_abbrev(toks[cur - 2].slice(scan.text)) { break; }
            let is_ord = prev.kind == K::Number && cur < end_i && !toks[cur].has(F::SPACE_BEFORE) && toks[cur].kind == K::Word && mci(toks[cur].slice(scan.text), &["st", "nd", "rd", "th", "e", "er"]);
            let is_title_yr = prev.kind == K::Number && prev.has(F::IS_YEAR) && (cur == end_i || !matches!(toks[cur].kind, K::Comma | K::Dot));
            if prev.kind == K::Number && start.is_some() && !is_ord && !is_title_yr && (prev.has(F::NEWLINE_BEFORE) || (cur >= floor_tok + 2 && (toks[cur - 2].kind == K::Dot || (toks[cur - 2].kind == K::Word && !toks[cur - 2].has(F::STARTS_UPPER))))) { break; }
            if prev.kind == K::Word {
                let w = prev.slice(scan.text);
                if start.is_some() && (SIGNAL_OR_PROSE_LEAD[..13].contains(&w) || w == "Eg" || (w.eq_ignore_ascii_case("also") && cur >= floor_tok + 2 && scan.is_word_ci(cur - 2, "see")) || (w.eq_ignore_ascii_case("see") && (cur == floor_tok + 1 || matches!(toks[cur - 2].kind, K::Semi | K::Dot)))) { break; }
                if prev.has(F::STARTS_UPPER) { lower_run = 0; start = Some(cur - 1); if !matches!(w, "The" | "A" | "An" | "This" | "That" | "These" | "Those") { cap_non_art += 1; } } else { lower_run += 1; if lower_run > 10 && start.is_some() { break; } }
                cur -= 1; words += 1;
            } else if matches!(prev.kind, K::Comma | K::Colon | K::Amp | K::Dash | K::Dot | K::Slash | K::Number | K::QuoteOpen | K::QuoteClose | K::QuoteStraight) || (prev.kind == K::OtherPunct && matches!(prev.slice(scan.text), "?" | "!")) { if prev.kind == K::Comma { has_comma = true; } cur -= 1; } else { break; }
        }
        return start.filter(|_| words >= 2 && (cap_non_art >= 2 || (has_comma && cap_non_art >= 1))).map(|s| scan.tok_span(s, end_i));
    }
    let walk_end = if is_url && end_i >= floor_tok + 2 && toks[end_i - 1].has(F::IS_YEAR) && toks[end_i - 2].kind == K::Word && (toks[end_i - 2].has(F::STARTS_UPPER) || mci(toks[end_i - 2].slice(scan.text), &["of", "in"])) {
        end_i - 1 - usize::from(end_i >= floor_tok + 3 && mci(toks[end_i - 2].slice(scan.text), &["of", "in"]))
    } else { end_i };
    let (s, words, _) = walk_cap_back(scan, floor_tok, walk_end, CapWalk { max_words: 16, stop_nl: false, stop_cs: SIGNAL_OR_PROSE_LEAD, stop_ci: &[], stop_after_hit_only: true, conns: &["of", "the", "and", "for", "in", "on", "to", "a", "an", "de", "la", "du", "des", "et", "ed", "eds"], conns_cs: true, conns_after_hit: true, allow_comma_colon: true, allow_tilde_tight: true, min_cap_len: 1 })?;
    (words >= 2).then(|| scan.tok_span(s, end_i))
}

fn walk_author_left(scan: &DocScan<'_>, floor_tok: usize, open_q: usize) -> usize {
    let (mut cur, mut start, mut auth_words) = (open_q - usize::from(open_q > floor_tok && matches!(scan.tokens[open_q - 1].kind, K::Comma | K::Dot)), open_q, 0usize);
    while cur > floor_tok && auth_words < 10 {
        let prev = scan.tokens[cur - 1];
        if prev.kind == K::Word && prev.has(F::STARTS_UPPER) && !is_prose_lead(scan, cur - 1) { start = cur - 1; cur -= 1; auth_words += 1; }
        else if matches!(prev.kind, K::Dot | K::Amp | K::Dash | K::Comma) || (prev.kind == K::Word && matches!(prev.slice(scan.text), "and" | "et" | "al" | "de" | "la" | "van" | "von")) { cur -= 1; } else { break; }
    }
    start
}

fn find_supra_or_short_style(scan: &DocScan<'_>, floor_tok: usize, core_tok: usize, is_supra: bool) -> Option<BS> {
    let (toks, mut end_i) = (&scan.tokens, core_tok);
    if end_i > floor_tok && toks[end_i - 1].kind == K::Comma { end_i -= 1; } else if !is_supra { return None; }
    if is_supra && end_i > floor_tok && toks[end_i - 1].kind == K::Word {
        if scan.is_word_ci(end_i - 1, "also") && end_i >= floor_tok + 2 && scan.is_word_ci(end_i - 2, "see") { end_i -= 2; } else if scan.is_word_ci(end_i - 1, "see") { end_i -= 1; }
        if end_i > floor_tok && toks[end_i - 1].kind == K::Comma { end_i -= 1; }
    }
    if end_i <= floor_tok { return None; }
    if let Some(cs) = find_case_style(scan, floor_tok, end_i) { return Some(cs); }
    if is_supra && is_qclose(toks[end_i - 1]) {
        if let Some(ws) = find_work_style(scan, floor_tok, floor_tok, end_i, false, false) { return Some(ws); }
        if matches!(toks[end_i - 1].slice(scan.text), "\u{2019}" | "'") {
            let (mut qk, lim_q) = (end_i - 1, floor_tok.max(end_i.saturating_sub(24)));
            while qk > lim_q {
                qk -= 1; let qt = toks[qk];
                if qt.has(F::BLANK_LINE_BEFORE) || qt.kind == K::Semi { break; }
                if (qt.kind == K::QuoteOpen && qt.slice(scan.text) == "\u{2018}") || (qt.kind == K::QuoteStraight && qt.slice(scan.text) == "'" && qt.has(F::SPACE_BEFORE)) { if qk + 2 < end_i { let sp = scan.tok_span(qk + 1, end_i - 1); if sp.len() >= 4 { return Some(sp); } } break; }
            }
        }
    }
    let (mut cur, mut ended_q) = (end_i, false);
    if cur > floor_tok && toks[cur - 1].kind == K::Dot { cur -= 1; } else if is_supra && cur > floor_tok && toks[cur - 1].kind == K::OtherPunct && matches!(toks[cur - 1].slice(scan.text), "?" | "!") { ended_q = true; cur -= 1; }
    if cur >= floor_tok + 2 && ((scan.is_word_ci(cur - 1, "al") && scan.is_word_ci(cur - 2, "et")) || (scan.is_word_any(cur - 1, &["others", "another", "anor", "ors"]) && (toks[cur - 2].kind == K::Amp || scan.is_word_ci(cur - 2, "and")))) { cur -= 2; }
    let (mut start, mut words, mut spaced_letters) = (None, 0usize, 0usize);
    while cur > floor_tok && (words < 12 || (spaced_letters >= 2 && words < 32)) {
        let prev = toks[cur - 1];
        if prev.kind == K::RParen { if let Some(o) = skip_paren_left(scan, floor_tok, cur, 6) { cur = o; words += 1; continue; } break; }
        if prev.has(F::IS_YEAR) && cur >= floor_tok + 2 && scan.is_cap(cur - 2) { cur -= 1; words += 1; continue; }
        if is_supra && prev.kind == K::Number && prev.len <= 4 {
            if cur >= floor_tok + 4 && matches!(toks[cur - 2].kind, K::Dot | K::Dash) && !toks[cur - 2].has(F::SPACE_BEFORE) && !toks[cur - 1].has(F::SPACE_BEFORE) && scan.is_kind(cur - 3, K::Number) && scan.is_cap(cur - 4) { cur -= 3; words += 1; continue; }
            if cur >= floor_tok + 3 && scan.is_kind(cur - 2, K::Dot) && scan.is_word_any(cur - 3, NO_KW) { cur -= 3; words += 1; continue; }
            if cur >= floor_tok + 2 && toks[cur - 2].kind == K::Word && (toks[cur - 2].has(F::STARTS_UPPER) || mci(toks[cur - 2].slice(scan.text), NO_KW)) { cur -= 1; words += 1; continue; }
        }
        if prev.kind == K::Word && prev.has(F::STARTS_UPPER) {
            if is_prose_lead(scan, cur - 1) { break; }
            if prev.len == 1 { spaced_letters += 1; }
            start = Some(cur - 1); cur -= 1; words += 1;
        }
        else if prev.kind == K::Word && prev.len == 1 && is_supra && prev.slice(scan.text).as_bytes()[0].is_ascii_lowercase() && cur >= floor_tok + 2 && toks[cur - 2].kind == K::Word && toks[cur - 2].len == 1 { spaced_letters += 1; cur -= 1; words += 1; }
        else if (matches!(prev.kind, K::Amp | K::Dash | K::Dot | K::QuoteClose | K::QuoteStraight) && (start.is_some() || cur < end_i)) || (prev.kind == K::Comma && start.is_some() && (is_supra || scan.is_word_any(cur, &["jr", "sr", "inc", "ltd", "llc", "corp", "co", "plc"])) && cur >= floor_tok + 2 && toks[cur - 2].kind == K::Word && (toks[cur - 2].has(F::STARTS_UPPER) || (spaced_letters >= 2 && toks[cur - 2].len == 1)) && !is_prose_lead(scan, cur - 2)) { cur -= 1; }
        else if prev.kind == K::Word && (start.is_some() || cur == end_i) && {
            let pw = prev.slice(scan.text);
            matches!(pw, "and" | "of" | "the" | "on" | "for" | "to" | "et" | "al" | "de" | "la" | "van" | "von" | "case" | "s" | "others" | "another" | "anor" | "ors")
                || (is_supra && cur == end_i && SUPRA_TRAIL_NOUNS.contains(&pw))
                || (pw == "in" && !prev.has(F::SPACE_BEFORE))
                || (is_supra && start.is_some() && ((pw == "respect" && scan.is_word_ci(cur, "of")) || (pw == "in" && scan.is_word_ci(cur, "respect")) || (pw == "under" && cur >= floor_tok + 2 && scan.is_cap(cur - 2))))
                || (ended_q && !SIGNAL_OR_PROSE_LEAD.contains(&pw)) || (cur >= floor_tok + 2 && scan.is_cap(cur - 2) && FR_INST_ADJ.contains(&pw))
        } { cur -= 1; words += 1; } else { break; }
    }
    start.map(|s| scan.tok_span(s, end_i))
}

pub(crate) fn find_leading_signal(scan: &DocScan<'_>, floor_byte: usize, target_start: usize) -> Option<BS> {
    let (toks, target_tok, floor_tok) = (&scan.tokens, scan.tok_at_or_after(target_start), scan.tok_at_or_after(floor_byte));
    if target_tok <= floor_tok { return None; }
    let end = target_tok - usize::from(matches!(toks[target_tok - 1].kind, K::Comma | K::Colon));
    if end <= floor_tok { return None; }
    let p = if toks[end - 1].kind == K::Dot && end - 1 > floor_tok { end - 2 } else { end - 1 };
    if toks[p].kind != K::Word { return None; }
    let w = toks[p].slice(scan.text);
    if mci(w, &["see", "cf", "compare", "comparer", "contra", "accord", "citing", "quoting", "voir", "comp"]) {
        if w == "see" && p > floor_tok && scan.is_word_any(p - 1, &["did", "not", "to", "can", "could", "will", "would", "may", "might", "shall", "should", "must", "cannot", "do", "does", "never", "we", "they", "i"]) { return None; }
        return Some(scan.tok_span(p - usize::from(p > floor_tok && scan.is_word_ci(p - 1, "but")), end));
    }
    if mci(w, &["also", "generally", "aussi"]) && p > floor_tok && scan.is_word_any(p - 1, &["see", "voir"]) { return Some(scan.tok_span(p - 1, end)); }
    if w.eq_ignore_ascii_case("g") && p >= floor_tok + 2 && toks[p - 1].kind == K::Dot && scan.is_word_ci(p - 2, "e") { let s = p - 2 - usize::from(p - 2 > floor_tok && toks[p - 3].kind == K::Comma); return Some(scan.tok_span(s - usize::from(s > floor_tok && scan.is_word_ci(s - 1, "see")), end)); }
    None
}
