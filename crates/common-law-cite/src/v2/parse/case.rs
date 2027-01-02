//! Token-level case citation parser: Neutral, Reporter, Database, Docket, Unreported.

use crate::model::PinpointKind;
use crate::registry::registry;
use crate::text::{contains_any_ascii_ci, contains_ascii_ci, is_roman_ascii, is_year_bytes, matches_ascii_ci, starts_ascii_ci, window_end, window_start};
use crate::v2::ir::{ByteSpan, CaseCite, CiteKind, ParsedCite, ParsedPin, RefCite};
use crate::v2::lex::{tok_flags as tf, DocScan, TokKind};
use crate::v2::parse::cur::{
    close_le, close_paren_within, eat_dotted, eat_wrapped_year, is_non_yr_num, is_tight,
    is_tight_dot, is_upper_range, match_pat, no_bl, no_nl, push_case, push_docket, push_styled,
    skip_tight_dot, tok_eq_any, Pat, TokCur, AND_ET_TO, MONARCH_ABBREVS, NO_KW, NO_NUM_KW,
    PART_SUPP_KW, SUPP_KW, UNREP_KW,
};
use crate::v2::parse::{
    court_sub_allowed, court_surface_allowed, may_match_cs_surface, parse_year_i32,
    reporter_sub_allowed, reporter_surface_allowed, JurMask, ParseOutput,
};
use crate::v2::vocab::{is_month, sflags, vocab};
use crate::Options;

type OptYear = (Option<ByteSpan>, Option<i32>);

const PAGE_CUE_KW: &[&str] = &["p", "pp", "pg", "pge", "page", "pages"];
const ROMAN_VOL_KW: &[&str] = &["I", "II", "III", "IV", "V"];
const SHORT_CT_KW: &[&str] = &["SC", "CA", "HC", "FC", "PC"];
const ZA_REPS: &[&str] = &["SA", "SACR", "BCLR", "All SA", "AD"];
const SA_GLUED_COUNT: usize = 12;
const PRE_VOL_REPS: &[&str] = &["DLR", "BLD", "BLC", "BLT", "ADC", "MLR", "CLC", "BCR", "NLR", "SLR", "SCOB", "SCC", "SCR", "MLJ", "CLJ", "NWLR", "FWLR", "CLR", "ALR", "NSWLR", "VR", "SASR", "WLR", "QB", "KB", "Ch", "AC", "All ER"];
const CASE_NO_KW: &[&str] = &["case", "docket", "civil", "criminal", "action"];
const FILE_EXT_KW: &[&str] = &["pdf", "html", "htm", "doc", "aspx"];
const ECLI_SKIP_WORDS: &[&str] = &["THE", "IN", "OF", "AT", "ON", "BY", "TO", "OR", "AND", "FOR", "SEE", "NO", "NOS", "VS", "RE"];
const R_CWD: &str = "commonwealth_docket_grammar";
const R_INTL: &str = "international_case_grammar";
const R_EU: &str = "eu_case_grammar";
const R_CIV: &str = "civil_law_case_grammar";
const R_REP: &str = "reporter_grammar";
const R_DB: &str = "database_grammar";
const R_UNREP: &str = "unreported_grammar";
const R_CF: &str = "court_file_grammar";

#[derive(Clone, Copy)]
struct PageCue { next: usize, flags: u8 }
impl PageCue {
    const AT: u8 = 1;
    const PILCROW: u8 = 2;
    const NO: u8 = 4;
    #[inline(always)] const fn plain(next: usize) -> Self { Self { next, flags: 0 } }
    #[inline(always)] const fn saw_at(self) -> bool { self.flags & Self::AT != 0 }
    #[inline(always)] const fn saw_pilcrow(self) -> bool { self.flags & Self::PILCROW != 0 }
    #[inline(always)] const fn saw_no(self) -> bool { self.flags & Self::NO != 0 }
}

#[inline(always)] fn match_cs_opt(scan: &DocScan<'_>, out: &ParseOutput, cur: &mut usize, i: usize, flag: u32, jm: JurMask) -> Option<(usize, u32)> { if may_match_cs_surface(scan, &out.cap_flags, cur, i, flag) { vocab().match_surface_jur(scan, i, flag, jm.bits) } else { None } }
#[inline(always)] fn tok_yr(scan: &DocScan<'_>, i: usize) -> OptYear { scan.tok_year(i).map_or((None, None), |(s, n)| (Some(s), n)) }
#[inline(always)] fn bare_yr(scan: &DocScan<'_>, i: usize) -> Option<(ByteSpan, Option<i32>, usize)> { scan.tok_year(i).map(|(s, n)| (s, n, i + 1)) }
#[inline(always)] fn is_month_at(scan: &DocScan<'_>, i: usize) -> bool { scan.tokens.get(i).is_some_and(|t| t.kind == TokKind::Word && is_month(t.slice(scan.text))) }
#[inline(always)] fn is_num_rng(scan: &DocScan<'_>, i: usize, lo: u16, hi: u16, tight: bool, no_nl: bool) -> bool { scan.tokens.get(i).is_some_and(|t| t.kind == TokKind::Number && (lo..=hi).contains(&t.len) && (!tight || !t.has(tf::SPACE_BEFORE)) && (!no_nl || !t.has(tf::NEWLINE_BEFORE))) }
#[inline(always)] fn is_yr_2_4(scan: &DocScan<'_>, i: usize) -> bool { scan.tokens.get(i).is_some_and(|t| t.kind == TokKind::Number && matches!(t.len, 2 | 4)) }
#[inline(always)] fn is_yr_or_2(scan: &DocScan<'_>, i: usize, tight: bool) -> bool { scan.tokens.get(i).is_some_and(|t| t.kind == TokKind::Number && (t.len == 2 || t.has(tf::IS_YEAR)) && (!tight || !t.has(tf::SPACE_BEFORE))) }
#[inline(always)] fn is_tight_upper(scan: &DocScan<'_>, i: usize, lo: u16, hi: u16) -> bool { scan.tokens.get(i).is_some_and(|t| t.kind == TokKind::Word && t.has(tf::ALL_UPPER) && (lo..=hi).contains(&t.len) && !t.has(tf::SPACE_BEFORE)) }
#[inline(always)] fn eat_wrap_yr(scan: &DocScan<'_>, i: usize, open: TokKind, close: TokKind) -> Option<(ByteSpan, Option<i32>, usize)> { eat_wrapped_year(scan, i, open, close).map(|(nx, sp, yn)| (sp, yn, nx)) }
#[inline(always)] fn eat_paren_yr(scan: &DocScan<'_>, i: usize) -> Option<(ByteSpan, Option<i32>, usize)> { eat_wrap_yr(scan, i, TokKind::LParen, TokKind::RParen) }
#[inline(always)] fn eat_any_wrap_yr(scan: &DocScan<'_>, i: usize) -> Option<(ByteSpan, Option<i32>, usize)> { eat_wrap_yr(scan, i, TokKind::LBracket, TokKind::RBracket).or_else(|| eat_paren_yr(scan, i)) }
#[inline(always)] fn prev_wrap_yr(scan: &DocScan<'_>, i: usize, open: TokKind, close: TokKind, same_ln: bool) -> Option<(usize, OptYear)> {
    (i >= 3 && (!same_ln || no_nl(scan, i))).then(|| eat_wrap_yr(scan, i - 3, open, close)).flatten().map(|(ys, yn, _)| (scan.tokens[i - 3].start as usize, (Some(ys), yn)))
}
#[inline(always)] fn match_rep_page(scan: &DocScan<'_>, rs: usize, close_wrap: bool, reject_no: bool) -> Option<(usize, usize, ByteSpan)> {
    let (re, _) = vocab().match_surface(scan, rs, sflags::REPORTER)?;
    let ar = if !close_wrap { re } else if scan.tokens.get(re).is_some_and(|t| matches!(t.kind, TokKind::RBracket | TokKind::RParen)) { re + 1 } else { return None };
    skip_page_cue(scan, ar).filter(|c| !reject_no || !c.saw_no()).and_then(|c| parse_page_or_num(scan, c.next)).map(|(pe, ps)| (re, pe, ps))
}
#[inline]
fn find_series_letter(scan: &DocScan<'_>, from: usize, max_to: usize, require_af: bool) -> Option<(usize, usize)> {
    let s = (from..max_to.min(scan.tokens.len())).find(|&k| scan.is_word_any(k, &["ser", "series"]))?;
    let mut p = scan.skip_dot(s + 1);
    let is_af = |idx: usize| scan.tokens.get(idx).is_some_and(|t| t.kind == TokKind::Word && t.len == 1 && matches!(t.slice(scan.text), "A" | "B" | "C" | "D" | "E" | "F"));
    if !if require_af { is_af(p) } else { is_upper_range(scan, p, 1, 1) } { return None; }
    p += 1 + 2 * usize::from(require_af && scan.is_kind(p + 1, TokKind::Slash) && is_af(p + 2));
    Some((s, p))
}
#[inline(always)] fn eat_comma_3d(scan: &DocScan<'_>, i: usize) -> usize { i + 2 * usize::from(is_tight(scan, i, TokKind::Comma) && is_num_rng(scan, i + 1, 3, 3, true, false)) }
#[inline(always)] fn skip_opt_no(scan: &DocScan<'_>, i: usize) -> usize { if scan.is_word_any(i, NO_KW) { scan.skip_dot(i + 1) } else { i } }
#[inline(always)] fn skip_punct(scan: &DocScan<'_>, mut p: usize, k2: TokKind) -> usize { while scan.tokens.get(p).is_some_and(|t| t.kind == TokKind::Dot || t.kind == k2) { p += 1; } p }
#[inline(always)] fn skip_dot_colon(scan: &DocScan<'_>, p: usize) -> usize { skip_punct(scan, p, TokKind::Colon) }
#[inline(always)] fn skip_no_dots(scan: &DocScan<'_>, p: usize) -> usize { skip_punct(scan, p, TokKind::OtherPunct) }
#[inline(always)] fn skip_cue_page(scan: &DocScan<'_>, i: usize) -> Option<(usize, ByteSpan)> { skip_page_cue(scan, i).and_then(|c| parse_page_or_num(scan, c.next)) }
#[inline(always)] fn weq(scan: &DocScan<'_>, i: usize, w: &str) -> bool { scan.tokens.get(i).is_some_and(|t| t.slice(scan.text) == w) }
#[inline(always)] fn rep_c(year: Option<ByteSpan>, volume: Option<ByteSpan>, reporter: ByteSpan, division: Option<ByteSpan>, page: ByteSpan, bracketed: bool) -> CaseCite { CaseCite::Reporter { year, volume, reporter, division, page, bracketed } }
#[inline(always)] fn db_c(service: ByteSpan, year: Option<ByteSpan>, court: Option<ByteSpan>, number: ByteSpan, bracketed: bool) -> CaseCite { CaseCite::Database { service, year, court, number, bracketed } }
#[inline(always)] fn unrep_c(court: Option<ByteSpan>, year: Option<ByteSpan>, month: Option<ByteSpan>, day: Option<ByteSpan>) -> CaseCite { CaseCite::Unreported { court, year, month, day } }
#[inline(always)] fn neut_c(year: ByteSpan, court: ByteSpan, division: Option<ByteSpan>, number: ByteSpan, bracketed: bool) -> CaseCite { CaseCite::Neutral { year, court, division, number, bracketed } }
#[inline(always)] fn dkt_c(docket: ByteSpan, year: Option<ByteSpan>, month: Option<ByteSpan>, day: Option<ByteSpan>) -> CaseCite { CaseCite::Docket { docket, year, month, day, court: None } }
#[inline(always)] fn ret_case(scan: &DocScan<'_>, out: &mut ParseOutput, s: usize, e: usize, kind: CaseCite, y_num: Option<i32>, reason: &'static str) -> Option<usize> { push_case(out, scan.tok_span(s, e), kind, y_num, reason); Some(e) }
#[inline(always)] fn ret_dkt(scan: &DocScan<'_>, out: &mut ParseOutput, s: usize, e: usize, y: OptYear, reason: &'static str) -> Option<usize> { push_docket(out, scan.tok_span(s, e), y.0, y.1, reason); Some(e) }
#[inline(always)] fn is_dot_pair(scan: &DocScan<'_>, ci: usize, b: u8, tight: bool) -> bool {
    scan.tokens.get(ci + 1).is_some_and(|t| t.kind == TokKind::Dot && !t.has(tf::NEWLINE_BEFORE) && (!tight || !t.has(tf::SPACE_BEFORE)))
        && scan.tokens.get(ci + 2).is_some_and(|t| t.slice(scan.text).as_bytes() == [b] && !t.has(tf::NEWLINE_BEFORE))
}
#[inline(always)] fn parse_pg_or_pdf(scan: &DocScan<'_>, pg_i: usize, allow_rom1: bool) -> Option<(usize, ByteSpan)> {
    parse_page_or_num(scan, pg_i)
        .or_else(|| (scan.tokens[pg_i].has(tf::BLANK_LINE_BEFORE) && scan.is_num_le(pg_i, 4)).then(|| (pg_i + 1, scan.tokens[pg_i].span())))
        .or_else(|| (allow_rom1 && scan.tokens[pg_i].kind == TokKind::Word && scan.tokens[pg_i].len == 1 && tok_eq_any(scan, pg_i, &["i", "v", "x"]) && scan.tokens.get(pg_i + 1).is_none_or(|t| matches!(t.kind, TokKind::Dot | TokKind::Semi | TokKind::Comma | TokKind::RParen | TokKind::RBracket))).then(|| (pg_i + 1, scan.tokens[pg_i].span())))
}
#[inline(always)] fn emit_rep_or_at(scan: &DocScan<'_>, out: &mut ParseOutput, saw_at: bool, p: AtPin, kind: CiteKind, y_num: Option<i32>) {
    let reason = if matches!(kind, CiteKind::Sec(_)) { "journal_grammar" } else { R_REP };
    if saw_at { emit_at_page_pin(scan, out, p, kind, y_num, reason); }
    else { out.cites.push(ParsedCite::new(ByteSpan::new(p.span_start, scan.tokens[p.full_end_floor - 1].end()), kind, y_num, reason)); }
}

/// True when `cite_start` is immediately preceded by an article citation pattern:
/// `<Author> “<Title-Case Article Title>” [(YYYY)][,]` (e.g., `Suhail Akhtar, “Improprieties in Cross-Examination” (2004), 15 C.R. (6th) 236`,
/// `Dawson K “An Extraterritorial Dichotomy?” [2000] 2 Insolv L 81`, `Myburg "Interdicting Protected Strikes on Account of Violence" 2018 ILJ 706`).
fn preceded_by_quoted_article_title(text: &str, cite_start: usize) -> bool {
    let lo = crate::text::window_start(text, cite_start, 240);
    let pre_raw = text.get(lo..cite_start).unwrap_or("");
    let line = pre_raw.rsplit('\n').next().unwrap_or(pre_raw);
    let mut s = line.trim_end().trim_end_matches(',').trim_end();
    // Strip optional `<vol>:` (e.g. `(2015) 71:13 SCLR 331`) and `(YYYY)` between quoted article title and reporter volume/year.
    if let Some(before_col) = s.strip_suffix(':') {
        let d_start = before_col.trim_end_matches(|c: char| c.is_ascii_digit());
        if d_start.len() < before_col.len() && before_col.len() - d_start.len() <= 4
            && d_start.as_bytes().last().is_none_or(|b| !b.is_ascii_alphanumeric())
        {
            s = d_start.trim_end().trim_end_matches(',').trim_end();
        }
    }
    if let Some(before_rp) = s.strip_suffix(')') {
        if before_rp.len() >= 5 && before_rp.as_bytes()[before_rp.len() - 5] == b'('
            && crate::text::is_year_bytes(&before_rp.as_bytes()[before_rp.len() - 4..])
        {
            s = before_rp[..before_rp.len() - 5].trim_end().trim_end_matches(',').trim_end();
        }
    }
    let Some(close_ch) = s.chars().next_back().filter(|&ch| matches!(ch, '"' | '\u{201d}' | '\'' | '\u{2019}')) else { return false };
    let body_end = s.len() - close_ch.len_utf8();
    let before_close = &s[..body_end];
    let open_pos = before_close.char_indices().rev().find_map(|(idx, ch)| {
        let matches_q = match close_ch {
            '\u{201d}' => ch == '\u{201c}',
            '\u{2019}' => ch == '\u{2018}',
            _ => ch == close_ch,
        };
        if !matches_q { return None; }
        let intra = idx > 0 && before_close.as_bytes()[idx - 1].is_ascii_alphanumeric()
            && before_close.as_bytes().get(idx + ch.len_utf8()).is_some_and(u8::is_ascii_alphanumeric);
        (!intra).then_some((idx, ch.len_utf8()))
    });
    let Some((oq, oq_len)) = open_pos else { return false };
    let title = before_close[oq + oq_len..].trim();
    if !(6..=200).contains(&title.len()) {
        return false;
    }
    if crate::text::contains_any_ascii_ci(title, &[b" v. ", b" v ", b" vs ", b" vs. "]) {
        let is_case_comment = crate::text::starts_ascii_ci(title, &["annotation", "case comment", "comment on", "note on"])
            || title.contains(':')
            || title.ends_with('?');
        if !is_case_comment { return false; }
    }
    let (mut long_words, mut cap_long, mut any_cap, mut total_words) = (0usize, 0usize, 0usize, 0usize);
    for w in title.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty()) {
        total_words += 1;
        let su = w.chars().next().is_some_and(char::is_uppercase);
        if su { any_cap += 1; }
        if w.len() >= 4 {
            long_words += 1;
            if su { cap_long += 1; }
        }
    }
    let is_title_case = any_cap >= 2 && (long_words < 2 || cap_long * 2 >= long_words);
    let auth_pre = before_close[..oq].trim_end().trim_end_matches([',', ':', '.', ')']).trim_end();
    let last_w = auth_pre.rsplit(|c: char| !c.is_alphabetic()).next().unwrap_or("");
    if last_w.is_empty() || !last_w.chars().next().is_some_and(char::is_uppercase) {
        return false;
    }
    if matches_ascii_ci(last_w, &[
        "held", "said", "stated", "observed", "noted", "wrote", "explained", "remarked",
        "quoting", "citing", "in", "at", "per", "see", "compare", "contrast",
    ]) {
        return false;
    }
    if is_title_case { return true; }
    // Sentence-case article titles (AGLC / OSCOLA / NZLSG / De Jure: `DJ Solove 'Conceptualising privacy' (2002) 90 CLR 1088`).
    let starts_u = title.chars().next().is_some_and(char::is_uppercase);
    let has_author_pair = auth_pre.rsplit([';', '\n', '(']).next().unwrap_or(auth_pre)
        .split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty()).rev().take(3)
        .filter(|w| w.chars().next().is_some_and(char::is_uppercase) && !matches_ascii_ci(w, &["in", "see", "per", "at", "re", "the"]))
        .count() >= 2;
    starts_u && total_words >= 2 && !title.ends_with('.') && (has_author_pair || title.contains([':', '?', '\u{2013}', '\u{2014}']))
}
#[inline(always)] fn emit_ph_admin_db(scan: &DocScan<'_>, out: &mut ParseOutput, start: usize, svc: ByteSpan, num_sp: ByteSpan, end_num: usize, req_date: bool) -> Option<usize> {
    let has_date = scan.is_kind(end_num, TokKind::Comma) && is_month_at(scan, end_num + 1);
    if has_date {
        let mut c = TokCur::new(scan, end_num + 1);
        c.eat_date().map(|(ys, yn)| { push_case(out, ByteSpan::new(start, scan.tokens[c.i - 1].end()), db_c(svc, Some(ys), None, num_sp, false), yn, "ph_admin_matter_grammar"); c.i })
    } else if !req_date {
        has_case_pre(scan, start, 100, 0).then(|| { push_case(out, ByteSpan::new(start, scan.tokens[end_num - 1].end()), db_c(svc, None, None, num_sp, false), None, "ph_admin_matter_grammar"); end_num })
    } else { None }
}
#[inline(always)] fn find_yr_unrep(scan: &DocScan<'_>, out: &mut ParseOutput, s: usize, ct_end: usize, p: usize, max: usize, reason: &'static str) -> Option<usize> {
    find_year_within(scan, p, max, false).and_then(|y| ret_case(scan, out, s, y + 1, unrep_c(Some(scan.tok_span(s, ct_end)), Some(scan.tokens[y].span()), None, None), parse_year_i32(scan.tokens[y].slice(scan.text)), reason))
}
#[inline(always)] fn skip_my_dkt_words(scan: &DocScan<'_>, mut p: usize, max: usize, colon: bool) -> usize {
    while p < scan.tokens.len() && p < max && scan.is_word_any(p, &["jenayah", "sivil", "no", "nos"]) { p = if colon { skip_dot_colon(scan, p + 1) } else { scan.skip_dot(p + 1) }; }
    p
}
#[inline(always)] fn eat_of_yr(scan: &DocScan<'_>, i: usize, allow_2: bool) -> Option<(usize, OptYear)> {
    if !scan.is_word_ci(i, "of") { return None; }
    scan.tok_year(i + 1).map(|(ys, yn)| (i + 2, (Some(ys), yn)))
        .or_else(|| (allow_2 && is_num_rng(scan, i + 1, 2, 2, false, false)).then(|| (i + 2, (Some(scan.tokens[i + 1].span()), None))))
}
#[inline(always)] fn is_list_num_sep(scan: &DocScan<'_>, i: usize, num_seen: bool, no_yr: bool) -> bool {
    if !num_seen { return false; }
    let t = scan.tokens[i];
    match t.kind {
        TokKind::Comma | TokKind::Amp => scan.tokens.get(i + 1).is_some_and(|n| (n.kind == TokKind::Number && (!no_yr || !n.has(tf::IS_YEAR))) || n.slice(scan.text).eq_ignore_ascii_case("and")),
        TokKind::Word => t.slice(scan.text).eq_ignore_ascii_case("and") && scan.is_kind(i + 1, TokKind::Number),
        _ => false,
    }
}
#[inline]
fn find_year_within(scan: &DocScan<'_>, start: usize, end: usize, stop_semi_dot: bool) -> Option<usize> {
    (start..end.min(scan.tokens.len())).take_while(|&k| !scan.tokens[k].has(tf::BLANK_LINE_BEFORE) && (!stop_semi_dot || !matches!(scan.tokens[k].kind, TokKind::Semi | TokKind::Dot))).find(|&k| scan.is_year(k))
}
#[inline(always)]
fn skip_sc_ca(scan: &DocScan<'_>, i: usize) -> Option<usize> {
    let w = scan.tokens.get(i).filter(|t| !t.has(tf::BLANK_LINE_BEFORE))?.slice(scan.text);
    if matches!(w, "SC" | "CA") { Some(skip_tight_dot(scan, i + 1)) } else if matches!(w, "S" | "C") && is_tight_dot(scan, i + 1) && tok_eq_any(scan, i + 2, &["C", "A"]) { Some(skip_tight_dot(scan, i + 3)) } else { None }
}
/// Skip optional comma or page cue (`p.`, `pp.`, `page`, `pg.`, `pge`, `at`, `@`, `-`) before a page number.
#[inline]
fn skip_page_cue(scan: &DocScan<'_>, mut i: usize) -> Option<PageCue> {
    if !no_bl(scan, i) { return None; }
    let mut flags = 0u8;
    i += usize::from(matches!(scan.tokens[i].kind, TokKind::Comma | TokKind::Dash));
    for _ in 0..2 {
        if !no_bl(scan, i) { return None; }
        let t = scan.tokens[i];
        if t.kind == TokKind::Pilcrow { flags |= PageCue::PILCROW; i += 1; }
        else if t.kind == TokKind::OtherPunct && t.slice(scan.text) == "@" { flags |= PageCue::AT; i += 1; }
        else if t.kind == TokKind::Word {
            let w = t.slice(scan.text);
            if w.eq_ignore_ascii_case("at") { flags |= PageCue::AT; i += 1 + usize::from(scan.is_kind(i + 1, TokKind::Dash)); }
            else if matches_ascii_ci(w, PAGE_CUE_KW) || matches_ascii_ci(w, NO_KW) { if matches_ascii_ci(w, NO_KW) { flags |= PageCue::NO; } i = skip_tight_dot(scan, i + 1); i += usize::from(scan.is_kind(i, TokKind::Dash)); }
            else if w.eq_ignore_ascii_case("n") && is_tight_dot(scan, i + 1) && scan.is_kind(i + 2, TokKind::Number) { flags |= PageCue::NO; i += 2; }
            else { break; }
        } else { break; }
    }
    no_bl(scan, i).then_some(PageCue { next: i, flags })
}
/// Bounded same-paragraph/same-clause adversarial case cue check (`v`, `v.`, `vs`, `vs.`, plus optional extras).
#[inline]
fn has_case_pre(scan: &DocScan<'_>, off: usize, max: usize, mode: u8) -> bool {
    let pre = if mode == 3 { scan.clause_before(off, max) } else { scan.para_before(off, max) };
    DocScan::has_versus(pre) || (mode == 1 && pre.contains(" c. ")) || (mode == 2 && (contains_ascii_ci(pre, b"re ") || contains_ascii_ci(pre, b"ex p")))
}
/// Shared check for PDF blank-line page breaks directly before a pure 1-4 digit page number.
#[inline]
fn pdf_break_page_ok(scan: &DocScan<'_>, rep_txt: &str, cur: usize, req_blank: bool) -> bool {
    let (not_sent_dot, clean) = (!rep_txt.ends_with('.') || rep_txt[..rep_txt.len() - 1].contains('.'), rep_txt.trim_end_matches('.'));
    let next_prose = scan.tokens.get(cur + 1).is_some_and(|nx| {
        (is_tight_dot(scan, cur + 1) && scan.tokens[cur].len <= 2 && scan.tokens.get(cur + 2).is_some_and(|n2| n2.kind == TokKind::Word && n2.has(tf::STARTS_UPPER) && !n2.has(tf::NEWLINE_BEFORE)))
            || (nx.kind == TokKind::Word && nx.has(tf::STARTS_UPPER) && !nx.has(tf::NEWLINE_BEFORE) && !matches_ascii_ci(nx.slice(scan.text), &["at", "para", "paras", "sc", "ca", "hc", "fc", "pc"]))
    });
    not_sent_dot && !next_prose && (clean.len() >= 3 || rep_txt.contains('.')) && !is_month(clean) && is_non_yr_num(scan, cur, 4) && (!req_blank || scan.tokens[cur].has(tf::BLANK_LINE_BEFORE))
}

#[derive(Clone, Copy)]
struct AtPin { span_start: usize, span_end_tok: usize, full_end_floor: usize, pin_cue_tok: usize, pg_span: ByteSpan, pg_end_raw: usize, max_end_tok: usize, same_line_dash: bool }

#[inline]
fn emit_at_page_pin(scan: &DocScan<'_>, out: &mut ParseOutput, p: AtPin, kind: CiteKind, y_num: Option<i32>, reason: &'static str) {
    let (toks, mut pin_end, mut range_last) = (&scan.tokens, p.pg_end_raw, None);
    if toks.get(pin_end).is_some_and(|t| t.kind == TokKind::Dash && (!p.same_line_dash || !t.has(tf::NEWLINE_BEFORE))) { if let Some((re, rs)) = parse_page_or_num(scan, pin_end + 1).filter(|&(re, _)| re <= p.max_end_tok) { (pin_end, range_last) = (re, Some(rs)); } }
    let (pin_start, pins_idx) = (scan.skip_comma(p.pin_cue_tok), out.pins.len() as u32);
    out.pins.push(ParsedPin { kind: PinpointKind::Page, span: ByteSpan::new(p.pg_span.start as usize, toks[pin_end - 1].end()), first: p.pg_span, last: range_last });
    let mut pc = ParsedCite::new(ByteSpan::new(p.span_start, toks[p.span_end_tok - 1].end()), kind, y_num, reason);
    pc.full_span = ByteSpan::new(p.span_start, toks[p.full_end_floor.max(pin_end) - 1].end()); pc.pins_start = pins_idx; pc.pins_len = 1; pc.pin_cite_span = Some(ByteSpan::new(toks[pin_start].start as usize, toks[pin_end - 1].end()));
    out.cites.push(pc);
}
#[inline]
fn emit_unreported_if_date(scan: &DocScan<'_>, out: &mut ParseOutput, start: usize, date_pos: usize, court: Option<ByteSpan>, need_pre_v: bool, reason: &'static str) -> Option<usize> {
    if need_pre_v && !has_case_pre(scan, scan.tokens[start].start as usize, 100, 0) { return None; }
    let mut c = TokCur::new(scan, scan.skip_comma(date_pos));
    let (ds, (y_sp, y_num)) = (c.i, c.eat_date()?);
    let (month, day) = if c.i == ds + 3 && scan.is_num_le(ds, 2) && is_month_at(scan, ds + 1) { (Some(scan.tokens[ds + 1].span()), Some(scan.tokens[ds].span())) } else { (None, None) };
    ret_case(scan, out, start, c.i, unrep_c(court, Some(y_sp), month, day), y_num, reason)
}

/// Unified zero-alloc docket-ID segment scanner shared across court files, `No.`, `Judgment No.`, `Guaman`, `LPELR`, and `parse_docket`.
#[derive(Clone, Copy)]
struct DocketScanSpec { max_steps: usize, tight_all: bool, tight_after_first: bool, allow_slash: bool, allow_dot: bool, allow_dash: bool, max_word: u16, upper_only_word: bool, no_newline: bool }
const DKT_TIGHT_SD: DocketScanSpec = DocketScanSpec { max_steps: 6, tight_all: true, tight_after_first: false, allow_slash: true, allow_dot: false, allow_dash: true, max_word: 24, upper_only_word: false, no_newline: false };
const DKT_TIGHT_D: DocketScanSpec = DocketScanSpec { max_steps: 3, allow_slash: false, ..DKT_TIGHT_SD };
const DKT_CF_DASH: DocketScanSpec = DocketScanSpec { max_steps: 7, tight_all: false, tight_after_first: true, allow_slash: false, max_word: 4, upper_only_word: true, ..DKT_TIGHT_SD };
const DKT_JDG_ID: DocketScanSpec = DocketScanSpec { max_steps: 12, tight_all: false, tight_after_first: true, max_word: 8, upper_only_word: true, ..DKT_TIGHT_SD };
const DKT_LPELR: DocketScanSpec = DocketScanSpec { max_steps: 11, allow_dot: true, max_word: 6, no_newline: true, ..DKT_TIGHT_SD };
const DKT_GUAMAN: DocketScanSpec = DocketScanSpec { max_steps: 10, max_word: 4, ..DKT_TIGHT_SD };
const DKT_MY_EF: DocketScanSpec = DocketScanSpec { max_steps: 4, allow_slash: false, allow_dash: false, max_word: 4, upper_only_word: true, no_newline: true, ..DKT_TIGHT_SD };

#[derive(Clone, Copy)]
struct DocketScanRes { end: usize, year: OptYear, flags: u8 }
impl DocketScanRes {
    const NUM: u8 = 1; const SEP: u8 = 2; const DASH: u8 = 4;
    #[inline(always)] const fn has(self, f: u8) -> bool { self.flags & f != 0 }
}

#[inline]
fn scan_docket_id(scan: &DocScan<'_>, start: usize, spec: DocketScanSpec) -> DocketScanRes {
    let (toks, mut p, mut flags, mut y_sp, mut y_num) = (&scan.tokens, start, 0u8, None, None);
    for t in toks.iter().take((start + spec.max_steps).min(toks.len())).skip(start) {
        if t.has(tf::BLANK_LINE_BEFORE) || (spec.no_newline && t.has(tf::NEWLINE_BEFORE)) || ((spec.tight_all || (spec.tight_after_first && p > start)) && t.has(tf::SPACE_BEFORE)) { break; }
        match t.kind {
            TokKind::Dash if spec.allow_dash => { flags |= DocketScanRes::SEP | DocketScanRes::DASH; p += 1; }
            TokKind::Slash if spec.allow_slash => { flags |= DocketScanRes::SEP; p += 1; }
            TokKind::Dot if spec.allow_dot => { flags |= DocketScanRes::SEP; p += 1; }
            TokKind::Number => { flags |= DocketScanRes::NUM; if let Some((ys, yn)) = scan.tok_year(p) { (y_sp, y_num) = (Some(ys), yn); } p += 1; }
            TokKind::Word if t.len <= spec.max_word && (!spec.upper_only_word || t.has(tf::ALL_UPPER) || (spec.allow_slash && flags & DocketScanRes::SEP != 0)) => p += 1,
            _ => break,
        }
    }
    DocketScanRes { end: p, year: (y_sp, y_num), flags }
}

/// Parse a page or decision number token (`103`, `H1`, `SL2`, `123n`, `I-123`, `56-105`, `xiv`, `___`, `51192(U)`, `143684-B`).
#[inline]
pub(crate) fn parse_page_or_num(scan: &DocScan<'_>, i: usize) -> Option<(usize, ByteSpan)> {
    let (toks, t) = (&scan.tokens, *scan.tokens.get(i)?);
    if t.has(tf::BLANK_LINE_BEFORE) { return None; }
    if matches!(t.kind, TokKind::OtherPunct | TokKind::Dash) && matches!(t.slice(scan.text), "_" | "-") {
        let (mark, mut e) = (t.slice(scan.text), i + 1);
        while e < toks.len() && !toks[e].has(tf::SPACE_BEFORE) && toks[e].slice(scan.text) == mark { e += 1; }
        if e - i >= 2 { return Some((e, scan.tok_span(i, e))); }
    }
    if t.kind == TokKind::Number && t.len <= 9 {
        let nx = i + 1;
        if let Some(nt) = toks.get(nx).filter(|x| !x.has(tf::SPACE_BEFORE)) {
            if nt.kind == TokKind::Word {
                let nw = nt.slice(scan.text);
                if t.len <= 2 && matches_ascii_ci(nw, &["d", "st", "nd", "rd", "th"]) { return None; }
                if nw.len() == 1 { return Some((nx + 1, ByteSpan::new(t.start as usize, nt.end()))); }
                if nt.has(tf::ALL_UPPER) || (nw.len() <= 3 && !nt.has(tf::STARTS_UPPER) && !matches_ascii_ci(nw, &["at", "by", "in", "on", "of", "or", "to", "as", "is", "it", "if", "so", "no", "and", "for", "but", "not", "the", "per", "see", "was", "are", "has", "had", "may", "can", "who", "all", "its", "two", "one", "et", "du", "de", "la", "le", "en", "ou"])) { return None; }
                return Some((nx, t.span()));
            }
            if nt.kind == TokKind::Dash && toks.get(nx + 1).is_some_and(|n2| !n2.has(tf::SPACE_BEFORE) && ((n2.kind == TokKind::Number && ((n2.len >= 3 && t.len <= 3) || n2.slice(scan.text).starts_with('0'))) || (n2.kind == TokKind::Word && n2.len == 1 && n2.has(tf::ALL_UPPER)))) { return Some((nx + 2, scan.tok_span(i, nx + 2))); }
            if matches!(nt.kind, TokKind::LParen | TokKind::LBracket) && toks.get(nx + 1).is_some_and(|x| x.kind == TokKind::Word && x.len == 1 && matches!(x.slice(scan.text), "U" | "A")) && toks.get(nx + 2).is_some_and(|x| matches!(x.kind, TokKind::RParen | TokKind::RBracket)) { return Some((nx + 3, scan.tok_span(i, nx + 3))); }
        }
        return Some((nx, t.span()));
    }
    let s = t.slice(scan.text);
    if t.kind == TokKind::Word && !t.has(tf::HAS_UPPER) && t.len >= 2 && is_roman_ascii(s, 7) && !s.bytes().any(|b| matches!(b, b'd' | b'm')) { return Some((i + 1, t.span())); }
    if t.kind == TokKind::Word && (1..=2).contains(&t.len) && t.has(tf::ALL_UPPER) {
        if let Some(n) = toks.get(i + 1).filter(|x| !x.has(tf::SPACE_BEFORE)) {
            if n.kind == TokKind::Number && n.len <= 5 { return Some((i + 2, scan.tok_span(i, i + 2))); }
            if (t.len == 1 || s == "II") && n.kind == TokKind::Dash {
                if scan.is_num_le(i + 2, 5) { return Some((i + 3, scan.tok_span(i, i + 3))); }
                if is_tight_upper(scan, i + 2, 1, 1) && is_tight(scan, i + 3, TokKind::Dash) && is_num_rng(scan, i + 4, 1, 5, true, false) { return Some((i + 5, scan.tok_span(i, i + 5))); }
            }
            if t.len == 1 && n.kind == TokKind::Slash && is_num_rng(scan, i + 2, 1, 5, true, false) && !scan.is_year(i + 2) { return Some((i + 3, scan.tok_span(i, i + 3))); }
        }
    }
    None
}

/// Optional parenthesized court/series/division qualifier (`(AD)`, `(HCD)`, `(Civ)`, `(4th)`, `(N.S.W.)`).
#[inline]
fn parse_opt_paren_div(scan: &DocScan<'_>, i: usize) -> Option<(usize, ByteSpan)> {
    let close = close_paren_within(scan, i, 9)?;
    if scan.is_word_any(i + 1, &["supra", "infra", "ibid", "id", "above", "below", "nn", "fn", "fns", "note", "notes", "footnote", "footnotes", "cited", "op", "loc"])
        || (weq(scan, i + 1, "n") && scan.is_kind(skip_tight_dot(scan, i + 2), TokKind::Number))
    { return None; }
    let sp = scan.tok_span(i + 1, close);
    let inner = sp.slice(scan.text);
    (inner.len() <= 24 && !inner.contains('\n') && !(inner.len() == 4 && inner.bytes().all(|b| b.is_ascii_digit()))).then_some((close + 1, sp))
}

#[inline]
fn is_bad_bare_reporter(rep: &str, page_is_year: bool) -> bool {
    let clean = rep.trim_end_matches('.');
    let all_upper = clean.len() >= 2 && clean.bytes().all(|b| !b.is_ascii_lowercase());
    (is_month(clean) && (clean.len() >= 4 || matches_ascii_ci(clean, &["may", "mai"]) || (!all_upper && !rep.ends_with('.') && page_is_year)))
        || matches_ascii_ci(clean, &[
            "No", "Nos", "Act", "Art", "Sec", "Section", "Part", "Chapter", "Page", "Para", "Paras", "Rule", "Order", "Clause", "Schedule", "Division", "Div", "Table", "Figure", "Fig",
            "Item", "Note", "Notes", "Line", "Vol", "Volume", "Issue", "Series", "Edition", "Ed", "See", "In", "At", "On", "Of", "And", "The", "As", "By", "To", "Per", "For", "From", "With", "That", "This", "His", "Her", "Its", "Const",
        ]) || (page_is_year && clean.eq_ignore_ascii_case("CPR"))
}

#[inline]
fn consume_za_court_paren(scan: &DocScan<'_>, rep: &str, pg_end: usize) -> (usize, Option<ByteSpan>) {
    if ZA_REPS.contains(&rep.trim_end_matches('.')) && scan.tokens.get(pg_end).is_some_and(|t| t.kind == TokKind::LParen && !t.has(tf::BLANK_LINE_BEFORE))
        && scan.matching_close(pg_end) == Some(pg_end + 2) && is_upper_range(scan, pg_end + 1, 1, 5)
        && !tok_eq_any(scan, pg_end + 1, &["SA", "NO", "AT", "IN", "OF", "OR", "THE", "AND", "FOR", "SEE", "ED", "VOL"])
    { return (pg_end + 3, Some(scan.tokens[pg_end + 1].span())); }
    (consume_trailing_court_suffix(scan, pg_end).unwrap_or(pg_end), None)
}

fn consume_trailing_court_suffix(scan: &DocScan<'_>, pg_end: usize) -> Option<usize> {
    let (toks, i) = (&scan.tokens, scan.skip_comma(pg_end));
    let t0 = *toks.get(i)?;
    if t0.kind != TokKind::Word || t0.has(tf::NEWLINE_BEFORE) || !t0.has(tf::ALL_UPPER) { return None; }
    let w0 = t0.slice(scan.text);
    if matches!(w0, "SC" | "CA" | "PC" | "HC" | "FC" | "HL" | "GP" | "SCA" | "WCC" | "KZD" | "ECG" | "CC" | "LAC" | "LC") && !toks.get(i + 1).is_some_and(|t| matches!(t.kind, TokKind::Number | TokKind::Slash)) { return Some(i + 1); }
    (t0.len == 1 && matches!(w0, "C" | "S" | "P" | "H" | "F") && is_tight_dot(scan, i + 1) && is_upper_range(scan, i + 2, 1, 1) && no_nl(scan, i + 2) && is_tight_dot(scan, i + 3)
        && matches!((w0.as_bytes()[0], toks[i + 2].slice(scan.text).as_bytes()[0]), (b'C', b'A') | (b'S', b'C') | (b'P', b'C') | (b'H', b'C') | (b'H', b'L') | (b'F', b'C'))).then_some(i + 4)
}

fn parse_open_bracketed_pub(scan: &DocScan<'_>, start: usize) -> Option<(usize, ByteSpan, Option<ByteSpan>)> {
    let (toks, t0) = (&scan.tokens, *scan.tokens.get(start)?);
    let (is_dotted_initial, w0) = (t0.len == 1 && is_tight_dot(scan, start + 1), t0.slice(scan.text));
    if t0.kind != TokKind::Word || !t0.has(tf::STARTS_UPPER) || t0.len > 10 || (t0.len < 2 && !is_dotted_initial) || is_bad_bare_reporter(w0, false) { return None; }
    let (mut i, mut words, mut has_abbrev) = (start + 1, 1usize, t0.has(tf::ALL_UPPER) || w0.bytes().filter(u8::is_ascii_uppercase).count() >= 2);
    if is_tight_dot(scan, i) { has_abbrev = true; i += 1; }
    let (mut div, mut all_dotted_1) = (None, is_dotted_initial);
    while i < toks.len() && (words < 5 || (all_dotted_1 && words < 8)) && !toks[i].has(tf::BLANK_LINE_BEFORE) {
        let t = toks[i];
        if t.kind == TokKind::Word && t.has(tf::STARTS_UPPER) && t.len <= 8 {
            let tw = t.slice(scan.text);
            if vocab().surface_flags(tw) & sflags::NEUTRAL_DIV != 0 && words == 1 && t0.has(tf::ALL_UPPER) && t0.len >= 2 { i = skip_tight_dot(scan, i + 1); div = Some(ByteSpan::new(t.start as usize, toks[i - 1].end())); break; }
            if is_bad_bare_reporter(tw, false) && !tw.eq_ignore_ascii_case("Series") { break; }
            let has_dot = is_tight_dot(scan, i + 1);
            has_abbrev |= has_dot || t.has(tf::ALL_UPPER) || tw.bytes().filter(u8::is_ascii_uppercase).count() >= 2;
            words += 1; i += 1 + usize::from(has_dot);
            if t.len != 1 || !has_dot { all_dotted_1 = false; }
        } else if t.kind == TokKind::Amp && words < 3 { has_abbrev = true; all_dotted_1 = false; i += 1; } else { break; }
    }
    (has_abbrev && (t0.len != 1 || words >= 2)).then(|| (i, scan.tok_span(start, i - usize::from(div.is_some())), div))
}

/// Parse all case citations (Neutral, Reporter, Database, Docket, Unreported) from `DocScan`.
pub fn parse_cases(scan: &DocScan<'_>, options: &Options, out: &mut ParseOutput) {
    let jm = JurMask::from_options(options);
    parse_year_anchored_cases(scan, options, jm, out);
    parse_volume_anchored_cases(scan, options, jm, out);
    parse_prefix_anchored_cases(scan, options, jm, out);
    parse_number_and_low_cases(scan, options, jm, out);
}

// Declarative token patterns dispatched by head keyword via `match_pat`.
use Pat::{Lit, LitAny, Month, Num, OptNo, OptSym, Sym, TightNum, TightSym, TightUpper, Upper, Year, Yr2Or4};
use TokKind::{Comma, Dash, Dot, Slash};
#[derive(Clone, Copy)]
enum PatEmit { Dkt, DbTok2, DbFrom1, Neut3, DktFrom2 }
struct PatRule { heads: &'static [&'static str], jur: u32, tight_at: usize, emit: PatEmit, pat: &'static [Pat], reason: &'static str }
const PREFIX_PAT_RULES: &[PatRule] = &[
    PatRule { heads: &["ECW"], jur: 0, tight_at: 0, emit: PatEmit::Dkt, pat: &[Sym(Slash), Lit("ccj"), Sym(Slash), LitAny(&["jud", "jug", "app", "rul", "adm", "rev"]), Sym(Slash), Num(1, 4), Sym(Slash), Yr2Or4], reason: R_INTL },
    PatRule { heads: &["DAC", "MAC"], jur: 0, tight_at: 0, emit: PatEmit::Dkt, pat: &[TightSym(Dash), Num(5, 7), Sym(Dash), Year], reason: R_CWD },
    PatRule { heads: &["EDA"], jur: 0, tight_at: 0, emit: PatEmit::Dkt, pat: &[TightNum(4, 4)], reason: R_CWD },
    PatRule { heads: &["LTS"], jur: 0, tight_at: 0, emit: PatEmit::Dkt, pat: &[Sym(Slash), Upper(1, 6), Sym(Slash), Year, Sym(Slash), Num(1, 5)], reason: R_CWD },
    PatRule { heads: &["VT"], jur: 0, tight_at: 0, emit: PatEmit::Dkt, pat: &[Sym(Slash), Num(1, 5), Sym(Slash), Year], reason: R_CWD },
    PatRule { heads: &["AXA", "BVI", "SLU", "GDA", "ANU", "DOM", "SVG", "SKB"], jur: 0, tight_at: 0, emit: PatEmit::Dkt, pat: &[Upper(3, 6), Year, Sym(Slash), Num(1, 5)], reason: R_CWD },
    PatRule { heads: &["OC"], jur: 0, tight_at: 0, emit: PatEmit::Dkt, pat: &[TightSym(Dash), Num(1, 3), Sym(Slash), Num(2, 2)], reason: R_INTL },
    PatRule { heads: &["WT"], jur: 0, tight_at: 0, emit: PatEmit::Dkt, pat: &[Sym(Slash), Lit("ds"), TightNum(1, 4)], reason: R_INTL },
    PatRule { heads: &["DEC", "Dec"], jur: 0, tight_at: 3, emit: PatEmit::Dkt, pat: &[TightSym(Dash), TightUpper(1, 1), Year, Sym(Dash), Num(1, 4)], reason: R_CWD },
    PatRule { heads: &["CRP", "IR", "LM"], jur: JurMask::ZA, tight_at: 2, emit: PatEmit::Dkt, pat: &[TightNum(2, 4), Month, TightNum(2, 2)], reason: R_CWD },
    PatRule { heads: &["SU"], jur: 0, tight_at: 1, emit: PatEmit::Dkt, pat: &[Year, TightUpper(1, 4), TightNum(1, 6)], reason: R_CWD },
    PatRule { heads: &["Opinion"], jur: JurMask::EU | JurMask::UK | JurMask::IE | JurMask::INT, tight_at: 0, emit: PatEmit::Dkt, pat: &[Num(1, 2), TightSym(Slash), TightNum(2, 2)], reason: R_EU },
    PatRule { heads: &["AZ"], jur: 0, tight_at: 0, emit: PatEmit::DbTok2, pat: &[TightSym(Dash), Num(6, 10)], reason: R_DB },
    PatRule { heads: &["REJB", "EYB", "JE", "BE"], jur: 0, tight_at: 0, emit: PatEmit::DbFrom1, pat: &[Year, TightSym(Dash), Num(3, 7)], reason: R_DB },
    PatRule { heads: &["BB", "JM", "TT", "GY", "BS", "BZ", "DM", "GD", "KN", "LC", "VC", "AG", "KY", "BM", "VG", "AI", "MS"], jur: 0, tight_at: 0, emit: PatEmit::Neut3, pat: &[Year, LitAny(&["ca", "hc", "sc", "pc", "ccj", "fc", "mag", "ic"]), Num(1, 5)], reason: "neutral_grammar" },
    PatRule { heads: &["Series"], jur: 0, tight_at: 0, emit: PatEmit::Dkt, pat: &[LitAny(&["a", "b", "c"]), OptSym(Comma), LitAny(NO_NUM_KW), OptSym(Dot), Num(1, 4)], reason: R_INTL },
    PatRule { heads: &["ITLOS"], jur: 0, tight_at: 0, emit: PatEmit::Dkt, pat: &[Lit("case"), LitAny(NO_KW), OptSym(Dot), Num(1, 4)], reason: R_INTL },
    PatRule { heads: &["MC", "DC", "HC"], jur: 0, tight_at: 0, emit: PatEmit::Dkt, pat: &[Lit("suit"), OptNo, Num(1, 5), Lit("of"), Year], reason: R_CWD },
    PatRule { heads: &["Decision"], jur: 0, tight_at: 0, emit: PatEmit::DktFrom2, pat: &[Lit("note"), Upper(1, 1), Sym(Slash), Num(2, 2), Sym(Slash), Num(1, 4)], reason: R_CWD },
    PatRule { heads: &["ECHR"], jur: 0, tight_at: 0, emit: PatEmit::Dkt, pat: &[Num(3, 6), TightSym(Slash), TightNum(2, 2)], reason: R_INTL },
];

#[inline]
fn try_pat_docket(scan: &DocScan<'_>, out: &mut ParseOutput, ci: usize, pat: &[Pat], reason: &'static str) -> Option<usize> {
    let (end_i, y_sp, y_num) = match_pat(scan, ci, pat)?;
    ret_dkt(scan, out, ci, end_i, (y_sp, y_num), reason)
}

#[inline]
fn try_pat_rule(scan: &DocScan<'_>, out: &mut ParseOutput, ci: usize, r: &PatRule) -> Option<usize> {
    if r.tight_at != 0 && !scan.tokens.get(ci + r.tight_at).is_some_and(|t| !t.has(tf::SPACE_BEFORE)) { return None; }
    let ((e, y_sp, y_num), toks) = (match_pat(scan, ci + 1, r.pat)?, &scan.tokens);
    let kind = match r.emit {
        PatEmit::Dkt => return ret_dkt(scan, out, ci, e, (y_sp, y_num), r.reason),
        PatEmit::DbTok2 => db_c(toks[ci].span(), None, None, toks[ci + 2].span(), false),
        PatEmit::DbFrom1 => db_c(toks[ci].span(), y_sp, None, scan.tok_span(ci + 1, e), false),
        PatEmit::Neut3 => neut_c(y_sp?, scan.tok_span(ci, ci + 3), None, toks[ci + 3].span(), false),
        PatEmit::DktFrom2 => dkt_c(scan.tok_span(ci + 2, e), None, None, None),
    };
    ret_case(scan, out, ci, e, kind, y_num, r.reason)
}

#[inline]
fn parse_arb_tail(scan: &DocScan<'_>, mut p: usize) -> Option<usize> {
    if scan.is_kind(p, TokKind::LParen) { p = scan.close_within(p, 2).map_or(p, |c| c + 1); }
    match_pat(scan, p, &[Sym(Slash), Num(1, 3), Sym(Slash), Num(1, 4)]).map(|(e, _, _)| e)
}

/// Shared `LR[.] <vol> <rep words> <pg>` tail parser used by year-anchored LR and `try_dotted_reporter`.
#[inline]
fn parse_lr_tail(scan: &DocScan<'_>, start: usize, rep_end: usize, allow_comma: bool, reject_year_pg: bool) -> Option<(usize, ByteSpan, ByteSpan, ByteSpan)> {
    let toks = &scan.tokens;
    let vol_i = if allow_comma { scan.skip_comma(rep_end) } else { rep_end };
    if !toks.get(vol_i).is_some_and(|t| t.kind == TokKind::Number && t.len <= 2 && !t.has(tf::BLANK_LINE_BEFORE)) || is_tight_dot(scan, vol_i + 1) { return None; }
    let (mut r_i, mut has_word) = (vol_i + 1, false);
    while r_i < toks.len() && r_i < vol_i + 10 && !toks[r_i].has(tf::BLANK_LINE_BEFORE)
        && matches!(toks[r_i].kind, TokKind::Word | TokKind::Amp | TokKind::Dot) && (toks[r_i].kind != TokKind::Word || toks[r_i].has(tf::STARTS_UPPER))
    { has_word |= toks[r_i].kind == TokKind::Word; r_i += 1; }
    let p_i = if allow_comma { scan.skip_comma(r_i) } else { r_i };
    let (pg_end, pg_span) = has_word.then(|| parse_page_or_num(scan, p_i).filter(|_| !reject_year_pg || !scan.is_year(p_i)))??;
    Some((pg_end, toks[vol_i].span(), scan.tok_span(start, r_i), pg_span))
}

/// Emit `Unreported` for `<Day> <Month> <YYYY>` variants and return true if a docket consumed the year.
#[inline]
fn emit_year_unrep_and_news(scan: &DocScan<'_>, out: &mut ParseOutput, yi: usize, y_span: ByteSpan, y_num: Option<i32>) -> bool {
    let (toks, ytok) = (&scan.tokens, scan.tokens[yi]);
    if let Some((us, ue)) = find_enclosing_unreported(scan, yi) { push_case(out, ByteSpan::new(us, ue), unrep_c(None, Some(y_span), None, None), y_num, R_UNREP); }
    let is_dmy = yi >= 2 && is_month_at(scan, yi - 1) && scan.is_num_le(yi - 2, 2);
    let has_trail_unrep = scan.is_kind(yi + 1, TokKind::LParen) && scan.is_word_any(yi + 2, UNREP_KW) && scan.is_kind(yi + 3, TokKind::RParen);
    if is_dmy {
        let u_out = if scan.is_kind(yi + 1, TokKind::Comma) && scan.is_word_any(yi + 2, UNREP_KW) { Some((scan.tok_span(yi - 2, yi + 3), None)) }
            else if yi >= 5 && toks[yi - 3].kind == TokKind::RParen && scan.is_word_any(yi - 4, UNREP_KW) && toks[yi - 5].kind == TokKind::LParen { Some((scan.tok_span(yi - 5, yi + 1), None)) }
            else if has_trail_unrep {
                let (us, ct) = if yi >= 4 && toks[yi - 3].kind == TokKind::Comma && is_upper_range(scan, yi - 4, 2, 3) && tok_eq_any(scan, yi - 4, &["CA", "HC", "SC", "FC", "PC", "CCA", "HL"])
                    { (toks[yi - 4].start as usize, Some(toks[yi - 4].span())) } else { (toks[yi - 2].start as usize, None) };
                Some((ByteSpan::new(us, toks[yi + 3].end()), ct))
            } else if yi >= 5 && toks[yi - 3].kind == TokKind::RBracket && toks[yi - 4].has(tf::IS_YEAR) && toks[yi - 5].kind == TokKind::LBracket && toks[yi - 4].slice(scan.text) == ytok.slice(scan.text) && has_case_pre(scan, toks[yi - 5].start as usize, 100, 1) { Some((scan.tok_span(yi - 5, yi + 1), None)) }
            else { None };
        if let Some((sp, ct)) = u_out { push_case(out, sp, unrep_c(ct, Some(y_span), Some(toks[yi - 1].span()), Some(toks[yi - 2].span())), y_num, R_UNREP); }
    }
    let date_start = if is_dmy || (yi >= 2 && scan.is_num_le(yi - 1, 2) && is_month_at(scan, yi - 2)) { Some(yi - 2) }
        else if yi >= 3 && toks[yi - 1].kind == TokKind::Comma && scan.is_num_le(yi - 2, 2) && is_month_at(scan, yi - 3) { Some(yi - 3) } else { None };
    if let Some(ds) = date_start {
        if !is_dmy && has_trail_unrep { push_case(out, scan.tok_span(ds, yi + 4), unrep_c(None, Some(y_span), None, None), y_num, R_UNREP); }
        let np = ds - usize::from(ds > 0 && toks[ds - 1].kind == TokKind::Comma);
        if np > 0 && toks[np - 1].kind == TokKind::Word && !toks[ds].has(tf::BLANK_LINE_BEFORE) {
            let ps = match toks[np - 1].slice(scan.text) {
                "Times" | "Independent" if np >= 2 && tok_eq_any(scan, np - 2, &["The", "Irish", "Financial"]) => Some(np - 2),
                "Times" if np < 2 || !scan.is_cap(np - 2) => Some(np - 1),
                _ => None,
            };
            if let Some(ps) = ps {
                let pre = scan.para_before(toks[ps].start as usize, 120);
                if DocScan::has_versus(pre) || pre.contains("ex p") || pre.contains("Ex p") || pre.contains("Re ") { push_case(out, scan.tok_span(ps, yi + 1), rep_c(Some(y_span), None, scan.tok_span(ps, np), None, scan.tok_span(ds, yi + 1), false), y_num, "newspaper_case_grammar"); }
            }
        }
    }
    if let Some(ui) = (yi >= 4).then(|| (yi.saturating_sub(8)..yi - 1).rev().find(|&k| toks[k].kind == TokKind::Word && matches!(toks[k].len, 5 | 10) && scan.is_kind(k + 1, TokKind::Comma) && !(k > 0 && toks[k - 1].kind == TokKind::LParen) && matches_ascii_ci(toks[k].slice(scan.text), UNREP_KW))).flatten() {
        if (ui + 1..yi).any(|k| is_month_at(scan, k)) && !toks[ui..=yi].iter().any(|t| t.has(tf::BLANK_LINE_BEFORE) || t.kind == TokKind::Semi) { push_case(out, scan.tok_span(ui, yi + 1), unrep_c(None, Some(y_span), None, None), y_num, "ie_unreported_grammar"); }
    }
    if is_dmy && yi >= 3 && toks[yi - 3].kind == TokKind::LParen && scan.is_kind(yi + 1, TokKind::RParen) && scan.is_kind(yi + 2, TokKind::Comma) && scan.is_cap(yi + 3) && scan.is_num_le(yi + 4, 6) && is_tight(scan, yi + 5, TokKind::Dash) && scan.is_num_le(yi + 6, 8) {
        let bs = &scan.text[scan.para_floor(toks[yi - 3].start as usize)..toks[yi - 3].start as usize];
        if DocScan::has_versus(bs) || bs.contains(" c. ") || bs.contains("(Re)") || bs.contains("Re ") {
            let ei = close_paren_within(scan, yi + 7, 6).map_or(yi + 7, |c| c + 1);
            let ei = scan.is_kind(ei, TokKind::LBracket).then(|| close_le(scan, ei, 3)).flatten().map_or(ei, |c| c + 1);
            push_case(out, scan.tok_span(yi - 3, ei), dkt_c(scan.tok_span(yi + 4, yi + 7), Some(y_span), Some(toks[yi - 1].span()), Some(toks[yi - 2].span())), y_num, R_UNREP);
            return true;
        }
    }
    false
}

/// Year-anchored pre-header cases (`2009 HCV 123`, `2010/CLE/...`, `2010 vol 1 ...`, `2010 (AD) 45`, `(2008 APPEAL 12)`, `SUPP`).
fn try_year_header(scan: &DocScan<'_>, jm: JurMask, out: &mut ParseOutput, yi: usize, y_span: ByteSpan, y_num: Option<i32>) -> bool {
    let (voc, toks, prev_lbrack, prev_lparen) = (vocab(), &scan.tokens, yi > 0 && scan.tokens[yi - 1].kind == TokKind::LBracket, yi > 0 && scan.tokens[yi - 1].kind == TokKind::LParen);
    if !(prev_lbrack || prev_lparen) {
        if weq(scan, yi + 1, "HCV") && is_num_rng(scan, yi + 2, 1, 6, false, false) { return ret_dkt(scan, out, yi, yi + 3, (Some(y_span), y_num), R_CWD).is_some(); }
        if scan.is_kind(yi + 1, TokKind::Slash) && scan.is_word_ci(yi + 2, "cle") && scan.is_kind(yi + 3, TokKind::Slash) && toks.get(yi + 4).is_some_and(|t| t.kind == TokKind::Word && t.len <= 6) && scan.is_kind(yi + 5, TokKind::Slash) && scan.is_num_le(yi + 6, 6) { return ret_dkt(scan, out, yi, yi + 7, (Some(y_span), y_num), R_CWD).is_some(); }
        if scan.is_word_any(yi + 1, &["vol", "volume"]) {
            let (p, is_wrap) = (scan.skip_dot(yi + 2), toks.get(scan.skip_dot(yi + 2) + 1).is_some_and(|t| matches!(t.kind, TokKind::LBracket | TokKind::LParen)));
            let rs = p + 1 + usize::from(is_wrap);
            if let Some((re, pe, ps)) = toks.get(p).filter(|t| (t.kind == TokKind::Number && t.len <= 3) || (t.kind == TokKind::Word && t.has(tf::ALL_UPPER) && is_roman_ascii(t.slice(scan.text), 6))).and_then(|_| match_rep_page(scan, rs, is_wrap, false)) {
                return ret_case(scan, out, yi, pe, rep_c(Some(y_span), Some(toks[p].span()), scan.tok_span(rs, re), None, ps, false), y_num, R_REP).is_some();
            }
        }
        if let Some((c, rep_end)) = (!(yi > 0 && scan.is_word_ci(yi - 1, "of"))).then(|| toks.get(yi + 1)).flatten().filter(|t| matches!(t.kind, TokKind::LParen | TokKind::LBracket)).and_then(|_| scan.close_within(yi + 1, 7)).and_then(|c| voc.match_surface(scan, yi + 2, sflags::REPORTER).filter(|&(re, _)| re == c).map(|(re, _)| (c, re))) {
            let (rep_sp, rep_s) = (scan.tok_span(yi + 2, rep_end), scan.tok_span(yi + 2, rep_end).slice(scan.text));
            if !is_bad_bare_reporter(rep_s, false) && rep_s.trim_end_matches('.').len() >= 2 {
                if let Some((pe, ps)) = parse_page_or_num(scan, c + 1).filter(|_| !scan.is_year(c + 1)) { return ret_case(scan, out, yi, pe, rep_c(Some(y_span), None, rep_sp, None, ps, false), y_num, R_REP).is_some(); }
                if toks[yi + 1].kind == TokKind::LParen && c == yi + 3 && matches!(rep_s, "AD" | "EDL" | "TPD" | "CPD" | "NPD" | "OPD" | "WLD" | "SR") { return ret_case(scan, out, yi, c + 1, unrep_c(Some(rep_sp), Some(y_span), None, None), y_num, "za_reports_grammar").is_some(); }
            }
        }
    }
    if jm.has(JurMask::NZ) && prev_lparen && tok_eq_any(scan, yi + 1, &["APPEAL", "CJ"]) && is_non_yr_num(scan, yi + 2, 4) && scan.is_kind(yi + 3, TokKind::RParen) { return ret_case(scan, out, yi - 1, yi + 4, rep_c(Some(y_span), None, toks[yi + 1].span(), None, toks[yi + 2].span(), false), y_num, "nz_mlc_grammar").is_some(); }
    (prev_lparen && scan.is_kind(yi + 1, TokKind::LParen) && scan.is_word_any(yi + 2, SUPP_KW)).then(|| close_le(scan, yi + 1, 4)).flatten()
        .and_then(|sc| voc.match_surface(scan, sc + 1, sflags::REPORTER).map(|(re, _)| (sc, re)))
        .and_then(|(sc, re)| skip_cue_page(scan, re).map(|(pe, ps)| (sc, re, pe, ps)))
        .and_then(|(sc, re, pe, ps)| ret_case(scan, out, yi - 1, pe + usize::from(scan.is_kind(pe, TokKind::RParen)), rep_c(Some(y_span), None, scan.tok_span(sc + 1, re), Some(scan.tok_span(yi + 1, sc + 1)), ps, false), y_num, R_REP)).is_some()
}

#[derive(Clone, Copy)]
struct YearSite { body: usize, start: usize, y_span: ByteSpan, y_num: Option<i32>, brk: bool, par: bool }

/// Year-anchored (a) database match (`CanLII`, `LPELR`, `eKLR`, `SCC OnLine`, `Indlaw`, etc.).
fn try_year_db(scan: &DocScan<'_>, jm: JurMask, out: &mut ParseOutput, cur: &mut usize, ys: YearSite) -> bool {
    let (toks, YearSite { body: body_i, start: cite_start, y_span, y_num, brk: bracketed, par: prev_lparen }) = (&scan.tokens, ys);
    let Some((db_end, _)) = match_cs_opt(scan, out, cur, body_i, sflags::DATABASE, jm).or_else(|| ((bracketed || prev_lparen) && scan.is_word_any(body_i, &["lpelr", "canlii", "eklr"])).then_some((body_i + 1, sflags::DATABASE))) else { return false };
    let (db_span, db_str) = (scan.tok_span(body_i, db_end), scan.tok_span(body_i, db_end).slice(scan.text));
    if matches!(db_str, "OJ" | "O.J." | "O.J") && toks.get(db_end).is_some_and(|t| matches!(t.slice(scan.text), "L" | "C")) { return false; }
    if db_str.trim_end_matches('.').eq_ignore_ascii_case("eKLR") {
        if !jm.has(JurMask::KE) { return false; }
        let ce = db_span.end as usize - usize::from(db_str.ends_with('.'));
        push_case(out, ByteSpan::new(cite_start, ce), db_c(ByteSpan::new(db_span.start as usize, ce), Some(y_span), None, y_span, bracketed), y_num, "ke_case_grammar"); return true;
    }
    let (mut num_i, mut db_court) = (skip_opt_no(scan, db_end), None);
    let is_in_db = matches_ascii_ci(db_str, &["SCC OnLine", "SCCOnline", "Indlaw"]);
    if num_i == db_end && is_in_db && scan.is_cap(num_i) && toks[num_i].len <= 8 {
        let cs = num_i; num_i += 1;
        num_i += if is_tight(scan, num_i, TokKind::Amp) && scan.is_cap(num_i + 1) && toks[num_i + 1].len <= 4 { 2 } else { usize::from(is_upper_range(scan, num_i, 1, 4) && scan.is_kind(num_i + 1, TokKind::Number)) };
        db_court = Some(scan.tok_span(cs, num_i));
    }
    num_i += usize::from(toks.get(num_i).is_some_and(|t| matches!(t.kind, TokKind::Dash | TokKind::Slash)));
    if (db_str.eq_ignore_ascii_case("CanLII") && !jm.has(JurMask::CA)) || (db_str.eq_ignore_ascii_case("LPELR") && !jm.has(JurMask::NG)) || (is_in_db && !jm.has(JurMask::IN)) { return false; }
    let Some((num_end, num_span)) = parse_page_or_num(scan, num_i).or_else(|| {
        if !db_str.eq_ignore_ascii_case("LPELR") || !is_upper_range(scan, num_i, 1, 6) || toks[num_i].has(tf::BLANK_LINE_BEFORE) { return None; }
        let res = scan_docket_id(scan, num_i + 1, DKT_LPELR);
        (res.has(DocketScanRes::SEP) && res.has(DocketScanRes::NUM)).then(|| (res.end, scan.tok_span(num_i, res.end)))
    }) else { return false };
    let (span, (kind, rsn)) = (ByteSpan::new(cite_start, toks[num_end - 1].end()), if db_str.eq_ignore_ascii_case("CanLII") { (CaseCite::CanLii { year: y_span, number: num_span }, "canlii_grammar") } else if db_str.eq_ignore_ascii_case("LPELR") { (rep_c(Some(y_span), None, db_span, None, num_span, bracketed), R_REP) } else { (db_c(db_span, Some(y_span), db_court, num_span, bracketed), R_DB) });
    push_case(out, span, kind, y_num, rsn);
    true
}

/// Year-anchored (b) neutral citation match.
fn try_year_neutral(scan: &DocScan<'_>, options: &Options, jm: JurMask, out: &mut ParseOutput, cur: &mut usize, ys: YearSite) -> bool {
    let (voc, reg) = (vocab(), registry());
    let YearSite { body: body_i, start: cite_start, y_span, y_num, brk: bracketed, par: prev_lparen } = ys;
    let had_comma_before_ct = !bracketed && !prev_lparen && scan.tokens[body_i].kind == TokKind::Comma;
    let (mut ct_body_i, toks) = (body_i + usize::from(had_comma_before_ct), &scan.tokens);
    if let Some(c) = (prev_lparen && toks[ct_body_i].kind == TokKind::LParen).then(|| scan.close_within(ct_body_i, 8).filter(|&c| toks[ct_body_i + 1..c].iter().any(|t| t.kind == TokKind::Slash))).flatten() { ct_body_i = c + 1; }
    let Some((ct_end, _)) = match_cs_opt(scan, out, cur, ct_body_i, sflags::COURT, jm) else { return false };
    let (ct_span, ct_text) = (scan.tok_span(ct_body_i, ct_end), scan.tok_span(ct_body_i, ct_end).slice(scan.text));
    if (toks[ct_body_i].has(tf::BLANK_LINE_BEFORE) && ct_text.len() < 2) || !court_sub_allowed(reg, ct_text, jm, options) || !reg.has_court_surface(ct_text) || matches_ascii_ci(ct_text, &["ISSN", "ISBN", "ISMN"]) || ct_text == "Cm"
        || (ct_text == "ECHR" && had_comma_before_ct)
    { return false; }
    let is_court_div = |d: &str| -> bool {
        let dc = d.trim_matches(['(', ')', ' ', '.']);
        if !dc.bytes().any(|b| b.is_ascii_uppercase()) { return false; }
        if voc.surface_flags(dc) & sflags::NEUTRAL_DIV != 0 { return true; }
        if ct_text.len() + dc.len() + 4 > 96 { return false; }
        let (mut buf, n0) = ([0u8; 96], ct_text.len());
        buf[..n0].copy_from_slice(ct_text.as_bytes());
        buf[n0] = b' '; buf[n0 + 1] = b'('; buf[n0 + 2..n0 + 2 + dc.len()].copy_from_slice(dc.as_bytes()); buf[n0 + 2 + dc.len()] = b')';
        if std::str::from_utf8(&buf[..n0 + dc.len() + 3]).is_ok_and(|s| reg.has_court_surface(s)) { return true; }
        buf[n0 + 1..n0 + 1 + dc.len()].copy_from_slice(dc.as_bytes());
        std::str::from_utf8(&buf[..n0 + dc.len() + 1]).is_ok_and(|s| reg.has_court_surface(s))
    };
    let (after_div, pre_div) = if let Some((ni, ds)) = parse_opt_paren_div(scan, ct_end).filter(|(_, ds)| is_court_div(ds.slice(scan.text))) { (ni, Some(ds)) }
        else if scan.is_cap(ct_end) && is_court_div(toks[ct_end].slice(scan.text)) { let de = skip_tight_dot(scan, ct_end + 1); (de, Some(scan.tok_span(ct_end, de))) } else { (ct_end, None) };
    // Bracketed/parenthesized Canadian court codes that are also year-volume reporters (`[1995] FC 10`, `(1995) SCC 10`) are reporters, not neutral cites.
    if (bracketed || prev_lparen) && pre_div.is_none() && (voc.surface_flags(ct_text) & sflags::REPORTER != 0)
        && reg.surface_court_run(ct_text).all(|ct| crate::text::jurisdiction_within(ct.jurisdiction(), "ca"))
        && reg.surface_reporter_run(ct_text).any(|(r, _)| r.year_volume() && options.reads_jurisdiction(r.jurisdiction()))
    { return false; }
    let neut_num = parse_page_or_num(scan, after_div).or_else(|| (ct_text.eq_ignore_ascii_case("UKEAT") && toks.get(after_div).is_some_and(|t| t.kind == TokKind::Number && t.len == 10 && !t.has(tf::BLANK_LINE_BEFORE))).then(|| (after_div + 1, toks[after_div].span())));
    if let Some((mut num_end, mut num_span)) = neut_num {
        // Docket-style neutral suffixes (`2026 ONLAT 25-014304/AABS`, `/AABS-R`, `/AABS-PI`, `17975/MVDA-R`).
        if ct_text == "ONLAT" && is_tight(scan, num_end, TokKind::Slash) && is_tight_upper(scan, num_end + 1, 2, 8) {
            num_end += 2;
            if is_tight(scan, num_end, TokKind::Dash) && is_tight_upper(scan, num_end + 1, 1, 4) {
                num_end += 2;
            }
            num_span = ByteSpan::new(num_span.start as usize, toks[num_end - 1].end());
        }
        // Tight parenthesized tribunal decision-status suffixes (`1994 OHSTC 7(R)`, `1997 OHSTC 14(FC)`, `2010 OHSTC 2(S)(R)`).
        for _ in 0..2 {
            if toks.get(num_end).is_some_and(|t| t.kind == TokKind::LParen && !t.has(tf::SPACE_BEFORE))
                && toks.get(num_end + 1).is_some_and(|t| t.kind == TokKind::Word && !t.has(tf::SPACE_BEFORE) && matches!(t.slice(scan.text), "R" | "S" | "I" | "A" | "U" | "FC"))
                && toks.get(num_end + 2).is_some_and(|t| t.kind == TokKind::RParen && !t.has(tf::SPACE_BEFORE))
            {
                num_end += 3;
                num_span = ByteSpan::new(num_span.start as usize, toks[num_end - 1].end());
            } else {
                break;
            }
        }
        // OHSTC/TSSTC letter decisions (`2005 OHSTC 5 LETTER` / `2005 TSSTC 5 LETTRE`).
        if jm.has(JurMask::CA) && matches!(ct_text, "OHSTC" | "TSSTC")
            && toks.get(num_end).is_some_and(|t| t.kind == TokKind::Word && !t.has(tf::NEWLINE_BEFORE) && matches!(t.slice(scan.text), "LETTER" | "LETTRE"))
        {
            num_end += 1;
            num_span = ByteSpan::new(num_span.start as usize, toks[num_end - 1].end());
        }
        if pre_div.is_none() && scan.is_kind(num_end, TokKind::Comma) {
            let (mut pq, mut extra) = (num_end, 0usize);
            while extra < 6 && scan.is_kind(pq, TokKind::Comma) && is_num_rng(scan, pq + 1, 1, 4, false, true) { pq += 2; extra += 1; }
            if extra > 0 && parse_opt_paren_div(scan, pq).is_some_and(|(_, ds)| is_court_div(ds.slice(scan.text))) { num_end = pq; }
        }
        let (mut final_end, div) = if pre_div.is_none() {
            parse_opt_paren_div(scan, num_end).filter(|(_, ds)| is_court_div(ds.slice(scan.text)))
                .or_else(|| toks.get(num_end).filter(|t| t.kind == TokKind::Word && t.has(tf::STARTS_UPPER) && !t.has(tf::NEWLINE_BEFORE) && is_court_div(t.slice(scan.text))).map(|t| (num_end + 1, t.span())))
                .map_or((num_end, None), |(ni, ds)| (ni, Some(ds)))
        } else { (num_end + usize::from(no_nl(scan, num_end) && tok_eq_any(scan, num_end, &["Civ", "Crim", "Fam"])), pre_div) };
        if let Some((ni2, ds2)) = (div.is_some() && toks.get(final_end).is_some_and(|t| t.kind == TokKind::LParen && !t.has(tf::NEWLINE_BEFORE))).then(|| parse_opt_paren_div(scan, final_end)).flatten() {
            let d2 = ds2.slice(scan.text).trim_matches(['(', ')', ' ']);
            if (2..=3).contains(&d2.len()) && d2.bytes().all(|b| b.is_ascii_uppercase()) { final_end = ni2; }
        }
        push_case(out, ByteSpan::new(cite_start, toks[final_end - 1].end()), neut_c(y_span, ct_span, div, num_span, bracketed), y_num, "neutral_grammar"); return true;
    }
    if pre_div.is_none() && !toks.get(ct_end).is_some_and(|t| (!t.has(tf::SPACE_BEFORE) && (t.kind == TokKind::Word || (t.kind == TokKind::Dot && toks.get(ct_end + 1).is_some_and(|nx| !nx.has(tf::SPACE_BEFORE) && nx.kind == TokKind::Word)))) || (t.kind == TokKind::Word && matches_ascii_ci(t.slice(scan.text), NO_KW)))
        && ((!bracketed && !prev_lparen && toks.get(ct_end).is_some_and(|t| t.slice(scan.text).eq_ignore_ascii_case("at") || (t.kind == TokKind::LParen && scan.is_word_any(ct_end + 1, UNREP_KW)))) || (bracketed && has_case_pre(scan, cite_start, 90, 0)))
    { let ce = ct_span.end as usize - usize::from(ct_text.ends_with('.') && !ct_text[..ct_text.len() - 1].contains('.')); push_case(out, ByteSpan::new(cite_start, ce), unrep_c(Some(ByteSpan::new(ct_span.start as usize, ce)), Some(y_span), None, None), y_num, R_UNREP); return true; }
    false
}

/// Pass 1: Year-anchored cases (neutral, bracketed/parenthesized reporters, databases, unreported dates).
fn parse_year_anchored_cases(scan: &DocScan<'_>, options: &Options, jm: JurMask, out: &mut ParseOutput) {
    let (voc, reg, toks) = (vocab(), registry(), &scan.tokens);
    for &yi_u32 in &scan.year_tokens {
        let (yi, ytok) = (yi_u32 as usize, toks[yi_u32 as usize]);
        let (y_span, y_num) = (ytok.span(), parse_year_i32(ytok.slice(scan.text)));
        if emit_year_unrep_and_news(scan, out, yi, y_span, y_num) || try_year_header(scan, jm, out, yi, y_span, y_num) { continue; }
        let (prev_lbrack, prev_lparen_tok) = (yi > 0 && toks[yi - 1].kind == TokKind::LBracket, yi > 0 && toks[yi - 1].kind == TokKind::LParen);
        let is_dash_yr = |cl: TokKind| scan.is_kind(yi + 1, TokKind::Dash) && toks.get(yi + 2).is_some_and(|t| t.kind == TokKind::Number && matches!(t.len, 1 | 2 | 4)) && scan.is_kind(yi + 3, cl);
        let (cite_start, after_y, bracketed, prev_lparen) = if prev_lbrack && (toks.get(yi + 1).is_some_and(|t| matches!(t.kind, TokKind::RBracket | TokKind::RParen)) || is_dash_yr(TokKind::RBracket)) {
            let Some(cl) = close_le(scan, yi - 1, 4).or_else(|| scan.is_kind(yi + 1, TokKind::RParen).then_some(yi + 1)) else { continue };
            (toks[yi - 1].start as usize, cl + 1, true, false)
        } else if prev_lparen_tok && (toks.get(yi + 1).is_some_and(|t| matches!(t.kind, TokKind::RParen | TokKind::RBracket)) || is_dash_yr(TokKind::RParen)) {
            let (mut nx, mut sb) = (yi + if scan.is_kind(yi + 1, TokKind::Dash) { 4 } else { 2 }, toks[yi - 1].start as usize);
            if yi >= 2 && toks[yi - 2].kind == TokKind::LParen && scan.is_kind(nx, TokKind::RParen) { (sb, nx) = (toks[yi - 2].start as usize, nx + 1); }
            (sb, scan.skip_comma(nx), false, true)
        } else {
            if let Some((sep_kind, ce, mf, ne, ns)) = toks.get(yi + 1).filter(|t| matches!(t.kind, TokKind::Colon | TokKind::Dash) && !t.has(tf::SPACE_BEFORE)).map(|t| t.kind)
                .and_then(|sk| voc.match_surface_jur(scan, yi + 2, sflags::COURT | sflags::REPORTER, jm.bits).filter(|&(ce, _)| is_tight(scan, ce, sk)).and_then(|(ce, mf)| parse_page_or_num(scan, ce + 1).map(|(ne, ns)| (sk, ce, mf, ne, ns))))
            {
                let is_r = sep_kind == TokKind::Dash && mf & sflags::REPORTER != 0;
                push_case(out, scan.tok_span(yi, ne), if is_r { rep_c(Some(y_span), Some(y_span), scan.tok_span(yi + 2, ce), None, ns, false) } else { neut_c(y_span, scan.tok_span(yi + 2, ce), None, ns, false) }, y_num, if is_r { R_REP } else if sep_kind == TokKind::Colon { "neutral_colon_grammar" } else { "neutral_grammar" }); continue;
            }
            if is_tight(scan, yi + 1, TokKind::Dash) && is_num_rng(scan, yi + 2, 1, 5, true, false) && is_tight(scan, yi + 3, TokKind::LParen) && scan.matching_close(yi + 3) == Some(yi + 5) && tok_eq_any(scan, yi + 4, &["IT", "GST", "EI", "CPP"]) {
                push_docket(out, scan.tok_span(yi, yi + 6 + usize::from(toks.get(yi + 6).is_some_and(|t| !t.has(tf::SPACE_BEFORE) && matches!(t.slice(scan.text), "G" | "I")))), Some(y_span), y_num, R_CF); continue;
            }
            (ytok.start as usize, yi + 1, false, false)
        };
        if after_y >= toks.len() || (toks[after_y].has(tf::BLANK_LINE_BEFORE) && !bracketed && !prev_lparen) { continue; }
        if prev_lparen && no_bl(scan, after_y) && scan.is_cap(after_y) {
            if tok_eq_any(scan, after_y, &["Heisei", "Reiwa", "Showa"]) && scan.is_num_le(after_y + 1, 2) {
                if let Some(cl) = close_paren_within(scan, after_y + 2, 4).filter(|&cl| scan.is_num_le(cl + 1, 6)) { push_docket(out, ByteSpan::new(cite_start, toks[cl + 1].end()), Some(y_span), y_num, R_INTL); continue; }
            } else if is_num_rng(scan, after_y + 1, 3, 4, false, false) && scan.is_cap(after_y + 2) && scan.is_cap(after_y + 3)
                && (tok_eq_any(scan, after_y + 2, &["Min", "Xing", "Zhi", "Xingzheng", "Zhiyi"]) || tok_eq_any(scan, after_y + 3, &["Chu", "Zhong", "Zai", "Shen"]))
                && scan.is_num_le(skip_opt_no(scan, after_y + 4), 7)
            { push_docket(out, ByteSpan::new(cite_start, toks[skip_opt_no(scan, after_y + 4)].end()), Some(y_span), y_num, R_INTL); continue; }
        }
        if jm.has(JurMask::NZ) && no_bl(scan, after_y) && toks[after_y].kind == TokKind::Word && tok_eq_any(scan, after_y, &["Maori", "Māori", "Chief"]) {
            if let Some((mb_i, pe, ps)) = (after_y + 1..(after_y + 7).min(toks.len())).find(|&k| no_bl(scan, k) && weq(scan, k, "MB")).and_then(|mb| parse_page_or_num(scan, mb + 1).map(|(pe, ps)| (mb, pe, ps))) {
                push_case(out, ByteSpan::new(cite_start, toks[pe - 1].end()), rep_c(Some(y_span), None, scan.tok_span(after_y, mb_i + 1), None, ps, bracketed), y_num, "nz_mlc_grammar"); continue;
            }
        }
        if (bracketed || prev_lparen) && no_bl(scan, after_y) {
            let (vp, opt_ct) = if scan.is_kind(after_y, TokKind::LBracket) { scan.close_within(after_y, 6).map_or((after_y, None), |c| (c + 1, Some(scan.tok_span(after_y + 1, c)))) } else { (after_y, None) };
            let (k, p) = (scan.skip_dot(vp + 1), scan.skip_comma(scan.skip_dot(vp + 1) + 1));
            if scan.is_word_any(vp, &["vol", "volume"]) && is_non_yr_num(scan, k, 4) && scan.is_word_any(p, &["page", "pg", "p", "pp"]) && (opt_ct.is_some() || has_case_pre(scan, cite_start, 100, 0)) {
                if let Some((pe, ps)) = parse_page_or_num(scan, scan.skip_dot(p + 1)) { push_case(out, ByteSpan::new(cite_start, toks[pe - 1].end()), rep_c(Some(y_span), Some(toks[k].span()), opt_ct.unwrap_or_else(|| toks[vp].span()), None, ps, bracketed), y_num, R_REP); continue; }
            }
        }
        let mut body_cap_cur = 0usize;
        if bracketed && is_non_yr_num(scan, after_y, 4) && no_bl(scan, after_y + 1) {
            if let Some((ct_end, _)) = match_cs_opt(scan, out, &mut body_cap_cur, after_y + 1, sflags::COURT, jm) {
                let (ct_sp, ct_txt) = (scan.tok_span(after_y + 1, ct_end), scan.tok_span(after_y + 1, ct_end).slice(scan.text));
                // Canadian neutral citations are never bracketed (`[2004] 2 F.C.R. 459` / `[2004] 2 F.C.` are reporters),
                // and a court match must not split an abbreviation mid-token (e.g. `F.C.` inside `F.C.R.`).
                let is_ca_only = reg.surface_court_run(ct_txt).all(|ct| crate::text::jurisdiction_within(ct.jurisdiction(), "ca"));
                let continues_abbrev = toks.get(ct_end).is_some_and(|t| !t.has(tf::SPACE_BEFORE) && matches!(t.kind, TokKind::Word | TokKind::Dot));
                if !is_ca_only && !continues_abbrev && reg.has_court_surface(ct_txt) && court_sub_allowed(reg, ct_txt, jm, options) && parse_page_or_num(scan, ct_end).is_none() {
                    push_case(out, ByteSpan::new(cite_start, ct_sp.end as usize), neut_c(y_span, ct_sp, None, toks[after_y].span(), true), y_num, "neutral_grammar"); continue;
                }
            }
        }
        let is_date_year = !bracketed && !prev_lparen && (
            (yi >= 2 && is_month_at(scan, yi - 1) && scan.is_num_le(yi - 2, 2))
            || {
                let d = yi.saturating_sub(1 + usize::from(yi > 0 && toks[yi - 1].kind == TokKind::Comma));
                let m = d.saturating_sub(1 + usize::from(d >= 2 && toks[d - 1].kind == TokKind::Dot));
                yi >= 2 && d > 0 && scan.is_num_le(d, 2) && is_month_at(scan, m)
            }
        );
        if is_date_year { continue; }
        let (vol_span, body_i) = extract_vol_after_year(scan, after_y, bracketed, prev_lparen);
        if body_i >= toks.len() || (toks[body_i].has(tf::BLANK_LINE_BEFORE) && !bracketed && !prev_lparen) { continue; }
        let ys = YearSite { body: body_i, start: cite_start, y_span, y_num, brk: bracketed, par: prev_lparen };
        if vol_span.is_none() && (try_year_db(scan, jm, out, &mut body_cap_cur, ys) || try_year_neutral(scan, options, jm, out, &mut body_cap_cur, ys)) { continue; }
        if !bracketed && !prev_lparen && is_num_rng(scan, after_y, 3, 6, false, false) {
            if let Some((c, cir_at)) = close_paren_within(scan, after_y + 1, 13).and_then(|c| { let inner = scan.tok_span(after_y + 2, c).slice(scan.text); (inner.contains("La.App.") || inner.contains("La. App.")).then(|| inner.find("Cir.").map(|p| (c, p))).flatten() }) {
                let rep_s = toks[after_y + 2].start as usize;
                push_case(out, ByteSpan::new(cite_start, toks[c].end()), rep_c(Some(y_span), Some(y_span), ByteSpan::new(rep_s, rep_s + cir_at + 4), None, toks[after_y].span(), false), y_num, R_REP); continue;
            }
        }
        if vol_span.is_none() && toks[body_i].kind == TokKind::Word {
            let bw = toks[body_i].slice(scan.text);
            if let Some((pe, v_sp, r_sp, pg_sp)) = (if bw == "LR" { Some(body_i + 1) } else { eat_dotted(scan, body_i, b"LR", false, false, true) }).and_then(|ae| parse_lr_tail(scan, body_i, ae, false, false)) { push_case(out, ByteSpan::new(cite_start, toks[pe - 1].end()), rep_c(Some(y_span), Some(v_sp), r_sp, None, pg_sp, bracketed), y_num, R_REP); continue; }
            if matches_ascii_ci(bw, &["supp", "suppl", "supl", "supplement"]) {
                let sp = scan.skip_dot(body_i + 1);
                let (s_vol, rs) = if scan.is_num_le(sp, 2) { (Some(toks[sp].span()), sp + 1) } else if scan.is_kind(sp, TokKind::LParen) && scan.is_num_le(sp + 1, 2) && scan.is_kind(sp + 2, TokKind::RParen) { (Some(toks[sp + 1].span()), sp + 3) } else { (None, sp) };
                if let Some((re, pe, ps)) = match_rep_page(scan, rs, false, true).filter(|&(re, pe, _)| !scan.is_year(pe - 1) && scan.tok_span(rs, re).slice(scan.text).trim_end_matches('.').len() >= 2) { push_case(out, ByteSpan::new(cite_start, toks[pe - 1].end()), rep_c(Some(y_span), s_vol, scan.tok_span(rs, re), None, ps, bracketed), y_num, R_REP); continue; }
            }
        }
        // (c) Year-prefixed registered Reporter citation
        if let Some((rep_end, _)) = match_cs_opt(scan, out, &mut body_cap_cur, body_i, sflags::REPORTER, jm) {
            let (rep_span, rep_txt) = (scan.tok_span(body_i, rep_end), scan.tok_span(body_i, rep_end).slice(scan.text));
            let rep_clean = rep_txt.trim_end_matches('.');
            let bad = (!bracketed && !prev_lparen && vol_span.is_none() && (rep_clean.len() == 1 || matches!(rep_clean, "Crimes" | "ALT" | "ALD" | "INIT")))
                || (voc.surface_flags(rep_txt) & sflags::TREATY_SERIES != 0)
                || rep_txt == "Hl"
                || (bracketed && rep_txt == "C" && y_num.is_some_and(|y| y >= 1900))
                || (rep_txt == "South" && (vol_span.is_some_and(|vs| vs.slice(scan.text).contains('(')) || toks.get(rep_end).is_some_and(|t| t.kind == TokKind::Word && t.has(tf::STARTS_UPPER) && !t.has(tf::NEWLINE_BEFORE))))
                || (vol_span.is_some() && matches!(rep_clean, "MLR" | "M.L.R") && options.jurisdiction_priority.first().map(String::as_str) != Some("bd") && !scan.text.contains("Bangladesh"))
                || (matches!(rep_txt, "OJ" | "O.J." | "O.J") && tok_eq_any(scan, rep_end, &["L", "C"]))
                || (!bracketed && !prev_lparen && vol_span.is_none() && matches!(rep_clean, "Ch" | "CH") && yi > 0 && toks[yi - 1].kind == TokKind::Word && voc.first_info(toks[yi - 1].slice(scan.text)).is_some_and(|f| f.flags & sflags::LEG_NOUN != 0))
                || (toks[body_i].has(tf::BLANK_LINE_BEFORE) && rep_clean.len() < 2)
                || (rep_txt == "ICC" && is_tight(scan, rep_end, TokKind::Dash) && is_num_rng(scan, rep_end + 1, 2, 2, false, false) && scan.is_kind(rep_end + 2, TokKind::Slash));
            if reporter_sub_allowed(reg, rep_txt, jm, options) && !bad {
                let (mut after_div, mut div, mut had_ng_part, mut skip_to_journal) = (rep_end, None, false, false);
                if rep_txt == "ECR" && is_tight(scan, after_div, TokKind::Dash) && tok_eq_any(scan, after_div + 1, &["I", "II"]) { (div, after_div) = (Some(toks[after_div + 1].span()), after_div + 2); }
                for _ in 0..2 {
                    let Some((ni, ds)) = parse_opt_paren_div(scan, scan.skip_comma(after_div)) else { break };
                    if after_div == rep_end && !bracketed && vol_span.is_some() && is_yv_journal_series(reg, rep_txt, ds.slice(scan.text)) { skip_to_journal = true; break; }
                    had_ng_part |= starts_ascii_ci(ds.slice(scan.text), &["pt", "part"]) && ds.slice(scan.text).bytes().any(|b| b.is_ascii_digit());
                    (div, after_div) = (Some(ds), ni);
                }
                if skip_to_journal { continue; }
                let sp_i = scan.skip_comma(after_div);
                if scan.is_word_any(sp_i, SUPP_KW) { let q = scan.skip_dot(sp_i + 1); let q = q + 3 * usize::from(scan.is_kind(q, TokKind::LParen) && scan.matching_close(q) == Some(q + 2) && scan.is_num_le(q + 1, 2)); (div, after_div) = (Some(scan.tok_span(sp_i, q)), q); }
                if rep_txt == "MCL" && scan.is_word_any(after_div, &["para", "paras"]) { after_div = scan.skip_dot(after_div + 1); }
                if div.is_none() && matches!(rep_clean, "PLD" | "AIR" | "SCMR" | "PCrLJ" | "CLC" | "YLR" | "MLD" | "PLJ" | "NLR") && scan.is_cap(after_div) && toks[after_div].len <= 10 { (div, after_div) = (Some(toks[after_div].span()), after_div + 1); }
                else if div.is_some() && toks.get(after_div).is_some_and(|t| t.kind == TokKind::Word && { let w = t.slice(scan.text); !(w == "P" && is_tight_dot(scan, after_div + 1)) && (matches!(w, "L" | "Eq" | "Ch" | "QB" | "KB" | "B" | "D" | "P" | "HCD" | "AD") || (SHORT_CT_KW.contains(&w) && skip_cue_page(scan, after_div + 1).is_some())) }) { after_div += 1; }
                let part_i = scan.skip_comma(after_div);
                if scan.is_word_any(part_i, &["part", "pt"]) && is_non_yr_num(scan, scan.skip_dot(part_i + 1), 4) { let pp = scan.skip_dot(part_i + 1); (div, after_div, had_ng_part) = (Some(scan.tok_span(part_i, pp + 1)), scan.skip_comma(pp + 1), true); }
                let eff_vol0 = if vol_span.is_none() && !bracketed && !prev_lparen { Some(y_span) } else { vol_span };
                if scan.is_kind(after_div, TokKind::LBracket) && scan.is_num_le(after_div + 1, 5) && scan.is_kind(after_div + 2, TokKind::RBracket) && !scan.is_kind(after_div + 3, TokKind::Dash) {
                    push_case(out, ByteSpan::new(cite_start, toks[after_div + 2].end()), rep_c(Some(y_span), eff_vol0, rep_span, div, scan.tok_span(after_div, after_div + 3), bracketed), y_num, R_REP); continue;
                }
                let mut rejected = false;
                if let Some(cue) = skip_page_cue(scan, after_div).or_else(|| ((bracketed || prev_lparen) && pdf_break_page_ok(scan, rep_txt, after_div, false)).then_some(PageCue::plain(after_div))) {
                    let (pg_i, saw_at, saw_no) = (cue.next, cue.saw_at(), cue.saw_no());
                    rejected = (saw_no && !bracketed && (!prev_lparen || matches!(rep_clean, "HC" | "H.C" | "WP" | "W.P" | "GR" | "G.R" | "CA" | "C.A" | "SC" | "S.C")))
                        || (rep_txt.len() == 1 && !toks[pg_i].has(tf::SPACE_BEFORE))
                        || (pg_i == after_div && !toks[pg_i].has(tf::SPACE_BEFORE) && !bracketed && !prev_lparen && vol_span.is_none() && div.is_none() && !PRE_VOL_REPS[..SA_GLUED_COUNT].contains(&rep_clean));
                    if !rejected && !is_bad_bare_reporter(rep_txt, scan.is_year(pg_i)) {
                        if let Some((pg_end_raw, pg_span)) = parse_pg_or_pdf(scan, pg_i, bracketed || prev_lparen || vol_span.is_some()) {
                            let (eff_start, eff_vol_pre) = if prev_lparen && vol_span.is_none() && yi >= 2 && scan.is_num_le(yi - 2, 3) && no_nl(scan, yi - 2) && no_nl(scan, yi - 1) && PRE_VOL_REPS.contains(&rep_clean) { (toks[yi - 2].start as usize, Some(toks[yi - 2].span())) } else { (cite_start, vol_span) };
                            let (pe0, za_ct) = consume_za_court_paren(scan, rep_txt, pg_end_raw);
                            let pg_end = pe0 + usize::from(matches!(rep_txt, "CLJ" | "MLJ" | "AMR" | "MLJU") && tok_eq_any(scan, pe0, &["SC", "FC", "CA", "HC"]) && no_nl(scan, pe0));
                            let is_roman_article = matches!(rep_clean, "MLJ" | "M.L.J" | "CLJ" | "C.L.J") && pg_span.slice(scan.text).bytes().all(|b| matches!(b, b'i' | b'v' | b'x' | b'l' | b'c'));
                            let is_slt_news = rep_clean == "SLT" && div.is_some_and(|d| d.slice(scan.text).trim_matches(['(', ')', ' ']).eq_ignore_ascii_case("news"));
                            let is_au_alj = rep_txt == "A.L.J." && vol_span.is_some() && options.jurisdiction_priority.first().map(String::as_str) != Some("in");
                            let kind = if is_roman_article || is_slt_news || is_au_alj || preceded_by_quoted_article_title(scan.text, eff_start) {
                                CiteKind::Sec(crate::v2::ir::SecCite::Journal { year: Some(y_span), volume: eff_vol_pre, issue: None, journal: rep_span, page: Some(pg_span), bracketed })
                            } else {
                                CiteKind::Case(rep_c(Some(y_span), if eff_vol_pre.is_none() && !bracketed && !prev_lparen { Some(y_span) } else { eff_vol_pre }, rep_span, div.or(za_ct), pg_span, bracketed))
                            };
                            emit_rep_or_at(scan, out, saw_at, AtPin { span_start: eff_start, span_end_tok: after_div, full_end_floor: pg_end, pin_cue_tok: after_div, pg_span, pg_end_raw, max_end_tok: usize::MAX, same_line_dash: true }, kind, y_num);
                            continue;
                        }
                    }
                }
                let open_longer = bracketed && parse_open_bracketed_pub(scan, body_i).is_some_and(|(pe, _, _)| pe > after_div && skip_cue_page(scan, pe).is_some());
                let compound_rep = toks.get(after_div).is_some_and(|t| !t.has(tf::NEWLINE_BEFORE) && (t.kind == TokKind::Amp || (t.kind == TokKind::Word && t.has(tf::STARTS_UPPER) && (after_div + 1..(after_div + 5).min(toks.len())).any(|k| no_nl(scan, k) && is_non_yr_num(scan, k, 5)))));
                if had_ng_part || (!rejected && !open_longer && !compound_rep && (bracketed || prev_lparen || vol_span.is_some()) && rep_clean.len() >= 2 && !is_bad_bare_reporter(rep_txt, false)
                    && !toks.get(after_div).is_some_and(|t| t.kind == TokKind::Number || (!t.has(tf::SPACE_BEFORE) && (t.kind == TokKind::Word || (t.kind == TokKind::Dot && toks.get(after_div + 1).is_some_and(|nx| !nx.has(tf::SPACE_BEFORE) && nx.kind == TokKind::Word)))) || (t.kind == TokKind::Word && matches_ascii_ci(t.slice(scan.text), NO_KW)))
                    && (toks.get(scan.skip_comma(after_div)).is_some_and(|t| t.kind == TokKind::Pilcrow || matches_ascii_ci(t.slice(scan.text), &["at", "para", "paras", "p", "pp"])) || has_case_pre(scan, cite_start, 100, 2)))
                { let eb = toks[after_div - 1].end(); let empty = ByteSpan::new(eb, eb); push_case(out, ByteSpan::new(cite_start, eb), rep_c(Some(y_span), eff_vol0, rep_span, div, if had_ng_part { div.unwrap_or(empty) } else { empty }, bracketed), y_num, R_REP); continue; }
            }
        }
        // `(1873) LR 273`
        if vol_span.is_none() && weq(scan, body_i, "LR") && reporter_surface_allowed(voc, reg, "LR", jm, options) {
            if let Some((pg_end, pg_span)) = parse_page_or_num(scan, body_i + 1) { push_case(out, ByteSpan::new(cite_start, toks[pg_end - 1].end()), rep_c(Some(y_span), None, toks[body_i].span(), None, pg_span, bracketed), y_num, R_REP); continue; }
        }
        // (d) Open-class bracketed-year reporter/neutral/Quicklaw database
        if bracketed && no_bl(scan, body_i) {
            if let Some((pub_end, rep_span, div)) = parse_open_bracketed_pub(scan, body_i) {
                let rep_s = rep_span.slice(scan.text);
                let is_neut = vol_span.is_none() && (div.is_some() || matches!(rep_s, "NSWIRComm" | "NSWADT" | "NSWADTAP" | "NSWCATCD" | "NSWCATOD" | "NSWLC" | "NSWLEC" | "VCAT" | "QCAT" | "SAT") || (rep_s.starts_with("NSW") && rep_s.len() >= 5 && rep_s.bytes().all(|b| b.is_ascii_alphabetic())));
                let is_reg_journal_only = { let sf = voc.surface_flags(rep_s); sf & sflags::JOURNAL != 0 && sf & sflags::REPORTER == 0 };
                let is_treaty_ser = voc.surface_flags(rep_s) & sflags::TREATY_SERIES != 0;
                if !is_treaty_ser && !matches_ascii_ci(rep_s, &["OJ", "O.J.", "O.J", "CanLII", "eKLR", "LPELR", "SCC OnLine", "SCCOnline", "Indlaw"]) && !starts_ascii_ci(rep_s, &["oj ", "o.j. ", "o.j."]) && (is_neut || !is_reg_journal_only) && court_surface_allowed(voc, reg, rep_s, jm, options) && (is_neut || reporter_surface_allowed(voc, reg, rep_s, jm, options)) {
                    if let Some((cue, (pg_end, pg_span))) = skip_page_cue(scan, pub_end).and_then(|c| parse_page_or_num(scan, c.next).map(|p| (c, p))) {
                        let is_ql = !is_neut && vol_span.is_none() && div.is_none() && cue.saw_no() && !reg.has_reporter_surface(rep_s) && is_quicklaw_code(rep_s);
                        if !is_neut && !is_ql && preceded_by_quoted_article_title(scan.text, cite_start) {
                            out.cites.push(ParsedCite::new(ByteSpan::new(cite_start, toks[pg_end - 1].end()), CiteKind::Sec(crate::v2::ir::SecCite::Journal { year: Some(y_span), volume: vol_span, issue: None, journal: rep_span, page: Some(pg_span), bracketed: true }), y_num, "journal_grammar"));
                        } else {
                            let (kind, rsn) = if is_neut { (neut_c(y_span, rep_span, div, pg_span, true), "neutral_grammar") } else if is_ql { (db_c(rep_span, Some(y_span), None, pg_span, true), R_DB) } else { (rep_c(Some(y_span), vol_span, rep_span, div, pg_span, true), R_REP) };
                            push_case(out, ByteSpan::new(cite_start, toks[pg_end - 1].end()), kind, y_num, rsn);
                        }
                    }
                }
            }
        }
    }
}

#[inline]
fn is_quicklaw_code(s: &str) -> bool {
    let (mut n, mut ok) = (0usize, s.as_bytes().first().is_some_and(u8::is_ascii_uppercase));
    for &b in s.as_bytes() { if b.is_ascii_uppercase() { n += 1; } else if b != b'.' { ok = false; break; } }
    ok && (2..=5).contains(&n)
}

#[inline] fn is_yv_journal_series(reg: &crate::registry::Registry, rep: &str, div_txt: &str) -> bool {
    crate::v2::link::cluster::is_series_ordinal(div_txt) && reg.has_journal_surface(rep) && reg.surface_reporter_run(rep).all(|(r, _)| r.year_volume())
}

#[inline]
fn extract_vol_after_year(scan: &DocScan<'_>, after_y: usize, bracketed: bool, prev_lparen: bool) -> (Option<ByteSpan>, usize) {
    let toks = &scan.tokens;
    if scan.is_num_le(after_y, 3) {
        let mut vi = after_y + 1 + usize::from(is_tight_dot(scan, after_y + 1) && scan.is_cap(after_y + 2));
        vi += 3 * usize::from(is_tight(scan, vi, TokKind::LParen) && scan.matching_close(vi) == Some(vi + 2) && scan.is_kind(vi + 1, TokKind::Number));
        if scan.is_kind(vi, TokKind::LParen) {
            if let Some(c) = scan.close_within(vi, 5).filter(|_| scan.is_word_any(vi + 1, PART_SUPP_KW)) { vi = c + 1; }
        }
        (Some(scan.tok_span(after_y, vi)), vi)
    } else if scan.is_kind(after_y, TokKind::LParen) {
        match scan.matching_close(after_y) {
            Some(c) if c == after_y + 2 && (scan.is_num_le(after_y + 1, 2) || (toks[after_y + 1].kind == TokKind::Word && toks[after_y + 1].has(tf::ALL_UPPER) && is_roman_ascii(toks[after_y + 1].slice(scan.text), 5) && !tok_eq_any(scan, after_y + 1, &["C", "D", "M"]))) => (Some(toks[after_y + 1].span()), c + 1),
            Some(c) if c > after_y + 1 && c <= after_y + 4 && scan.is_word_any(after_y + 1, SUPP_KW) => (Some(scan.tok_span(after_y + 1, c)), c + 1),
            _ => (None, after_y),
        }
    } else if toks[after_y].kind == TokKind::Word && toks[after_y].has(tf::ALL_UPPER) && toks[after_y].len <= 4 && ROMAN_VOL_KW.contains(&toks[after_y].slice(scan.text))
        && scan.is_cap(after_y + 1) && (bracketed || prev_lparen || vocab().match_surface(scan, after_y + 1, sflags::REPORTER).is_some())
    { (Some(toks[after_y].span()), after_y + 1) } else { (None, after_y) }
}

/// Pass 2: Volume-anchored reporters (`347 U.S. 483`, `123 F.3d 456`, `26 DLR (4th) 200`, `12 SCOB [2019] HCD 42`).
fn parse_volume_anchored_cases(scan: &DocScan<'_>, options: &Options, jm: JurMask, out: &mut ParseOutput) {
    let (voc, reg, toks, mut vol_cap_cur) = (vocab(), registry(), &scan.tokens, 0usize);
    for &ni_u32 in &scan.num_tokens {
        let (ni, ntok) = (ni_u32 as usize, toks[ni_u32 as usize]);
        if ntok.len > 4 || ntok.has(tf::IS_YEAR) || (ni > 0 && scan.is_word_ci(ni - 1, "resolution")) { continue; }
        // Reject compound `YYYY-N` administrative volumes (`1981-1 C.B. 332` IRS Cumulative Bulletin, not English `1 C.B.`).
        if ni >= 2 && toks[ni - 1].kind == TokKind::Dash && !ntok.has(tf::SPACE_BEFORE) && toks[ni - 2].has(tf::IS_YEAR) { continue; }
        let glued_prev_cap = ni > 0 && !ntok.has(tf::SPACE_BEFORE) && toks[ni - 1].kind == TokKind::Word && toks[ni - 1].len >= 3 && toks[ni - 1].has(tf::STARTS_UPPER);
        let tight_comma_3d = ni >= 2 && is_tight(scan, ni - 1, TokKind::Comma) && !ntok.has(tf::SPACE_BEFORE) && scan.is_num_le(ni - 2, 3) && ntok.len == 3;
        if (ni > 0 && !ntok.has(tf::SPACE_BEFORE) && toks[ni - 1].kind == TokKind::Word && !glued_prev_cap) || (ni >= 3 && toks[ni - 1].kind == TokKind::Dot && toks[ni - 2].kind == TokKind::Dot && toks[ni - 3].kind == TokKind::Dot) { continue; }
        let after_vol = ni + 1 + 3 * usize::from(is_tight(scan, ni + 1, TokKind::LParen) && scan.matching_close(ni + 1) == Some(ni + 3) && is_non_yr_num(scan, ni + 2, 9));
        if after_vol >= toks.len() { continue; }
        let blank_after_vol = toks[after_vol].has(tf::BLANK_LINE_BEFORE);
        if jm.has(JurMask::NZ) && ntok.len <= 3 && !blank_after_vol && toks[after_vol].has(tf::SPACE_BEFORE) && scan.is_cap(after_vol) {
            if let Some((mbi, pe, pg_sp)) = find_nz_mb_after(scan, after_vol).and_then(|m| parse_page_or_num(scan, m + 1).map(|(e, s)| (m, e, s))) {
                let (ss, yr) = prev_wrap_yr(scan, ni, TokKind::LParen, TokKind::RParen, true).unwrap_or((ntok.start as usize, (None, None)));
                push_case(out, ByteSpan::new(ss, toks[pe - 1].end()), rep_c(yr.0, Some(scan.tok_span(ni, after_vol)), scan.tok_span(after_vol, mbi + 1), None, pg_sp, false), yr.1, "nz_mlc_grammar"); continue;
            }
        }
        if blank_after_vol && !(ntok.len <= 3 && (toks[after_vol].has(tf::ALL_UPPER) || is_tight_dot(scan, after_vol + 1)) && (toks[after_vol].len >= 3 || is_tight_dot(scan, after_vol + 1)) && voc.first_info(toks[after_vol].slice(scan.text)).is_some_and(|f| f.flags & sflags::REPORTER != 0)) { continue; }
        let aw = toks[after_vol].slice(scan.text);
        let glued_sa_rep = !toks[after_vol].has(tf::SPACE_BEFORE) && toks[after_vol].kind == TokKind::Word
            && (PRE_VOL_REPS[..SA_GLUED_COUNT].contains(&aw) || matches!(aw, "AIR" | "PLD" | "SCMR" | "TLRN")
                || (toks[after_vol].len <= 2 && toks[after_vol].has(tf::ALL_UPPER) && is_tight_dot(scan, after_vol + 1) && is_num_rng(scan, after_vol + 2, 1, 1, true, false)
                    && toks.get(after_vol + 3).is_some_and(|t| t.kind == TokKind::Word && !t.has(tf::SPACE_BEFORE) && matches_ascii_ci(t.slice(scan.text), &["d", "th"]))));
        if !toks[after_vol].has(tf::SPACE_BEFORE) && !glued_sa_rep { continue; }
        let Some((rep_end, _)) = match_cs_opt(scan, out, &mut vol_cap_cur, after_vol, sflags::REPORTER, jm) else { continue };
        let (mut rep_span, rep_str) = (scan.tok_span(after_vol, rep_end), scan.tok_span(after_vol, rep_end).slice(scan.text));
        let rep_clean = rep_str.trim_end_matches('.');
        if (tight_comma_3d && (!rep_str.contains('.') || ntok.slice(scan.text).starts_with('0')))
            || (voc.surface_flags(rep_str) & sflags::TREATY_SERIES != 0)
            || (glued_sa_rep && rep_str == "AIR" && scan.is_kind(rep_end, TokKind::LParen) && scan.is_year(rep_end + 1))
            || is_bad_bare_reporter(rep_str, false) || !reporter_sub_allowed(reg, rep_str, jm, options)
            || ((blank_after_vol || glued_prev_cap) && rep_clean.len() < 2) || (blank_after_vol && is_month(rep_clean))
            || (rep_str == "BL" && (ntok.has(tf::NEWLINE_BEFORE) || jm.has(JurMask::HK)))
            || rep_str == "B s"
            || rep_str == "SO"
            || (rep_str == "Will" && (ntok.slice(scan.text) != "1" || (ni > 0 && scan.is_word_any(ni - 1, &["section", "sec", "s"]))))
            || (rep_str == "South" && toks.get(rep_end).is_some_and(|t| t.kind == TokKind::Word && t.has(tf::STARTS_UPPER) && !t.has(tf::NEWLINE_BEFORE)))
            || (rep_clean == "Off. Gaz" && (options.jurisdiction_priority.first().map(String::as_str) == Some("ph") || contains_any_ascii_ci(scan.clause_before(ntok.start as usize, 100), &[b"administrative order", b"executive order", b"proclamation"])))
            || (rep_clean == "P" && ni > 0 && scan.is_word_any(ni - 1 - usize::from(ni >= 2 && toks[ni - 1].kind == TokKind::Dot), &["vol", "volume"]))
            || (rep_clean == "Ch" && ntok.len >= 2)
            || (matches!(rep_clean, "MLR" | "M.L.R") && options.jurisdiction_priority.first().map(String::as_str) != Some("bd") && !scan.text.contains("Bangladesh"))
            || (matches!(rep_str, "C" | "T" | "F") && is_tight(scan, rep_end, TokKind::Dash) && is_num_rng(scan, rep_end + 1, 1, 9, true, false) && scan.is_kind(rep_end + 2, TokKind::Slash) && is_num_rng(scan, rep_end + 3, 2, 2, false, false))
            || (rep_clean.len() == 1 && (toks[after_vol].has(tf::NEWLINE_BEFORE) || (!rep_str.ends_with('.') && toks[after_vol].start as usize - ntok.end() >= 2)))
        { continue; }
        let vol_span = scan.tok_span(ni, after_vol);
        let (mut cur, mut div, mut yr_span, mut yr_num, mut skip_to_journal) = (rep_end + usize::from(rep_str.ends_with('.') && is_tight_dot(scan, rep_end) && scan.is_kind(rep_end + 1, TokKind::Number)), None, None, None, false);
        for _ in 0..3 {
            if cur >= toks.len() || toks[cur].has(tf::BLANK_LINE_BEFORE) { break; }
            if let Some((ys, yn, nx)) = eat_any_wrap_yr(scan, cur) { (yr_span, yr_num, cur) = (Some(ys), yn, nx); continue; }
            if div.is_none() && scan.is_kind(cur, TokKind::LParen) {
                if let Some((next_c, d)) = parse_opt_paren_div(scan, cur) {
                    if cur == rep_end && is_yv_journal_series(reg, rep_str, d.slice(scan.text)) { skip_to_journal = true; break; }
                    // Nominative US reporter paren (`5 U.S. (1 Cranch) 137`): preserve trailing space on `U.S. `.
                    if cur == rep_end && matches!(rep_str, "U.S." | "U. S.") && scan.is_num_le(cur + 1, 2) && scan.is_cap(cur + 2) { rep_span = ByteSpan::new(rep_span.start as usize, toks[cur].start as usize); }
                    (div, cur) = (Some(d), next_c); continue;
                }
            }
            if div.is_none() && toks[cur].kind == TokKind::Word && toks[cur].has(tf::STARTS_UPPER) && voc.surface_flags(toks[cur].slice(scan.text)) & sflags::NEUTRAL_DIV != 0 { (div, cur) = (Some(toks[cur].span()), cur + 1); continue; }
            if yr_span.is_none() && div.is_some() && toks[cur].has(tf::IS_YEAR) && skip_page_cue(scan, cur + 1).is_some_and(|pc| !pc.saw_no() && !scan.is_year(pc.next) && parse_page_or_num(scan, pc.next).is_some()) { (yr_span, yr_num) = tok_yr(scan, cur); cur += 1; continue; }
            break;
        }
        let is_title_surname_book = yr_num.is_some_and(|y| y >= 1900)
            && !rep_str.contains('.')
            && rep_clean.len() >= 3
            && rep_clean.as_bytes()[0].is_ascii_uppercase()
            && rep_clean.as_bytes()[1..].iter().all(u8::is_ascii_lowercase);
        if skip_to_journal || is_title_surname_book || (rep_str == "COM" && yr_span.is_some()) { continue; }
        let try_vol_pageless = |out: &mut ParseOutput| {
            if yr_span.is_none() || scan.is_kind(cur, TokKind::Number) { return; }
            let (eb, us_slip) = (toks[cur - 1].end(), ntok.len <= 3 && div.is_none() && matches!(rep_str, "U.S." | "U. S." | "US" | "U.S"));
            if us_slip || (rep_clean.len() >= 2 && (has_case_pre(scan, ntok.start as usize, 100, 0) || scan.para_before(ntok.start as usize, 100).contains("Re ") || toks.get(cur).is_some_and(|t| t.kind == TokKind::Pilcrow || matches_ascii_ci(t.slice(scan.text), &["at", "para", "paras"])))) { push_case(out, ByteSpan::new(ntok.start as usize, eb), rep_c(yr_span, Some(vol_span), rep_span, if us_slip { None } else { div }, ByteSpan::new(eb, eb), false), yr_num, R_REP); }
        };
        let Some(cue) = skip_page_cue(scan, cur).or_else(|| (!blank_after_vol && pdf_break_page_ok(scan, rep_str, cur, true)).then_some(PageCue::plain(cur))) else { try_vol_pageless(out); continue; };
        let (pg_i, saw_at, saw_pilcrow, saw_no) = (cue.next, cue.saw_at(), cue.saw_pilcrow(), cue.saw_no());
        if saw_no || (saw_at && saw_pilcrow) { continue; }
        let glued_upper = (2..=4).contains(&rep_clean.len()) && scan.is_kind(pg_i, TokKind::Number) && (rep_str.ends_with('.') || (toks[pg_i].len >= 2 && rep_clean.bytes().all(|b| b.is_ascii_uppercase() || b == b'.')));
        if (pg_i == rep_end && !toks[pg_i].has(tf::SPACE_BEFORE) && !glued_sa_rep && !glued_upper && div.is_none() && !(pg_i > 0 && toks[pg_i - 1].kind == TokKind::RParen))
            || is_bad_bare_reporter(rep_str, scan.is_year(pg_i)) || (rep_clean.len() == 1 && toks[pg_i].has(tf::NEWLINE_BEFORE)) { continue; }
        let Some((pg_end, pg_span)) = parse_pg_or_pdf(scan, pg_i, false) else { try_vol_pageless(out); continue; };
        if is_vol_rep_fp(scan, ni, (rep_str, rep_clean), cur, (pg_i, pg_end, pg_span)) { continue; }
        if saw_at && yr_span.is_none() { emit_at_page_pin(scan, out, AtPin { span_start: ntok.start as usize, span_end_tok: pg_end, full_end_floor: pg_end, pin_cue_tok: cur, pg_span, pg_end_raw: pg_end, max_end_tok: usize::MAX, same_line_dash: false }, CiteKind::Ref(RefCite::ShortReporter { volume: Some(vol_span), reporter: rep_span, page: pg_span }), None, "short_case_grammar"); }
        else {
            let (span_start, eff_yr, eff_yr_num) = if options.ocr_repairs && yr_span.is_none() { recover_ocr_vol_year(scan, ni) } else { (ntok.start as usize, yr_span, yr_num) };
            let pg_end_c = consume_trailing_court_suffix(scan, pg_end).unwrap_or(pg_end);
            let is_roman_article = matches!(rep_clean, "MLJ" | "M.L.J" | "CLJ" | "C.L.J") && pg_span.slice(scan.text).bytes().all(|b| matches!(b, b'i' | b'v' | b'x' | b'l' | b'c'));
            // US American Law Reports (`A.L.R.`, `A.L.R. 2d..6th`, `A.L.R. Fed.`) are secondary annotations unless
            // explicitly preceded in the same clause by a case style (Australian `ALR` has no dots and remains a case reporter).
            let is_us_alr_annot = (rep_str.starts_with("A.L.R.")
                || (rep_str.starts_with("ALR ") && matches!(&rep_str[4..], "2d" | "3d" | "4th" | "5th" | "6th" | "Fed" | "Fed." | "Fed. 2d" | "Fed. 3d")))
                && (toks.get(pg_end_c).is_some_and(|t| t.kind == TokKind::Section)
                    || crate::text::contains_ascii_ci(scan.para_before(span_start, 200), b"annotation")
                    || !crate::text::contains_any_ascii_ci(scan.clause_before(span_start, 80), &[b" v. ", b" v ", b" vs. ", b" vs ", b"in re ", b"ex parte "]));
            let is_au_alj = rep_str == "A.L.J." && options.jurisdiction_priority.first().map(String::as_str) != Some("in");
            let kind = if is_roman_article || is_us_alr_annot || is_au_alj || preceded_by_quoted_article_title(scan.text, span_start) {
                CiteKind::Sec(crate::v2::ir::SecCite::Journal { year: eff_yr, volume: Some(vol_span), issue: None, journal: rep_span, page: Some(pg_span), bracketed: span_start < ntok.start as usize && scan.text.as_bytes()[span_start] == b'[' })
            } else {
                CiteKind::Case(rep_c(eff_yr, Some(vol_span), rep_span, div, pg_span, span_start < ntok.start as usize && scan.text.as_bytes()[span_start] == b'['))
            };
            emit_rep_or_at(scan, out, saw_at, AtPin { span_start, span_end_tok: cur, full_end_floor: pg_end_c, pin_cue_tok: cur, pg_span, pg_end_raw: pg_end, max_end_tok: usize::MAX, same_line_dash: true }, kind, eff_yr_num);
        }
    }
}
#[inline]
fn find_nz_mb_after(scan: &DocScan<'_>, after_vol: usize) -> Option<usize> {
    for (off, t) in scan.tokens[(after_vol + 1)..(after_vol + 5).min(scan.tokens.len())].iter().enumerate() {
        if t.has(tf::BLANK_LINE_BEFORE) || t.kind != TokKind::Word { break; }
        let kw = t.slice(scan.text);
        if kw == "MB" { return Some(after_vol + 1 + off); }
        if !t.has(tf::STARTS_UPPER) && !matches!(kw, "o" | "te" | "ki" | "a" | "i" | "ngā" | "nga") { break; }
    }
    None
}
#[inline]
fn is_vol_rep_fp(scan: &DocScan<'_>, ni: usize, rep: (&str, &str), cur: usize, pg: (usize, usize, ByteSpan)) -> bool {
    let ((rep_str, rep_clean), (pg_i, pg_end, pg_span), toks, ntok) = (rep, pg, &scan.tokens, scan.tokens[ni]);
    if (is_month(rep_clean) || rep_clean.eq_ignore_ascii_case("My")) && (scan.is_year(pg_i) || (ni > 0 && toks[ni - 1].kind == TokKind::Dash && !ntok.has(tf::SPACE_BEFORE)) || (scan.is_num_le(pg_i, 2) && ((scan.is_kind(pg_end, TokKind::Comma) && scan.is_year(pg_end + 1)) || (is_tight(scan, pg_end, TokKind::Dash) && scan.is_num_le(pg_end + 1, 2)))) || (toks[pg_i].kind == TokKind::Number && toks[pg_i].len == 2 && is_tight(scan, pg_i - 1, TokKind::Dash))) { return true; }
    let tight_pin = eat_comma_3d(scan, pg_end) > pg_end && !(rep_clean.len() >= 2 && pg_span.len() == 3 && {
        let p2 = toks[pg_end + 1].slice(scan.text);
        !p2.starts_with('0') && p2.as_bytes() > pg_span.slice(scan.text).as_bytes()
    });
    (rep_clean.len() == 1 && scan.is_kind(cur, TokKind::Comma) && is_tight(scan, pg_end, TokKind::Dash))
        || (rep_str.len() == 1 && (cur < pg_i || scan.is_year(pg_i) || ntok.slice(scan.text).starts_with('0') || toks[pg_i].kind != TokKind::Number || pg_end != pg_i + 1 || toks.get(pg_end).is_some_and(|t| !t.has(tf::SPACE_BEFORE) && (t.kind == TokKind::Word || (t.kind == TokKind::Dot && toks.get(pg_end + 1).is_some_and(|n2| !n2.has(tf::SPACE_BEFORE) && n2.kind == TokKind::Number))))))
        || (rep_str == "O" && toks.get(pg_end).is_some_and(|t| t.kind == TokKind::Word && !t.has(tf::NEWLINE_BEFORE) && matches_ascii_ci(t.slice(scan.text), &["r", "rr", "rule", "rules"])))
        || (rep_clean.len() == 1 && ((ni >= 1 && scan.is_word_any(ni - 1 - usize::from(ni >= 2 && toks[ni - 1].kind == TokKind::Dot), NO_KW))
            || toks.get(pg_end).is_some_and(|t| t.kind == TokKind::Word && !t.has(tf::NEWLINE_BEFORE) && matches_ascii_ci(t.slice(scan.text), &["st", "nd", "rd", "th", "ave", "avenue", "blvd", "street", "road", "rd"]))))
        || (cur < pg_i && scan.is_kind(cur, TokKind::Comma) && scan.is_year(pg_i))
        || tight_pin || (scan.is_year(pg_i) && scan.is_kind(pg_end, TokKind::Comma) && scan.is_word_any(pg_end + 1, &["c", "ch", "chap"]))
        || ((matches_ascii_ci(rep_clean, MONARCH_ABBREVS) || rep_clean == "Ric") && scan.is_word_any(scan.skip_comma(scan.skip_opt(pg_end, TokKind::RParen)), &["c", "ch", "chap", "cap", "st", "stat"]))
        || (rep_clean == "LRC" && (pg_span.slice(scan.text).starts_with("CP") || pg_span.slice(scan.text).starts_with("RP") || pg_span.slice(scan.text).rsplit_once('-').is_some_and(|(_, t)| is_year_bytes(t.as_bytes()))))
        || (rep_clean.len() == 1 && is_tight(scan, pg_end, TokKind::LParen) && scan.matching_close(pg_end).is_some_and(|cl| scan.is_word_ci(cl + 1, "of")))
        || (rep_str == "C" && ni >= 2 && toks[ni - 2].kind == TokKind::LParen && weq(scan, ni - 1, "V"))
        || (rep_str == "ECHR" && is_tight(scan, pg_end, TokKind::Slash))
}
#[inline]
fn recover_ocr_vol_year(scan: &DocScan<'_>, ni: usize) -> (usize, Option<ByteSpan>, Option<i32>) {
    let toks = &scan.tokens;
    if ni >= 2 && toks[ni - 1].kind == TokKind::Number && toks[ni - 1].len == 5 && toks[ni - 2].kind == TokKind::LBracket && toks[ni - 1].slice(scan.text).ends_with('1') && is_year_bytes(&toks[ni - 1].slice(scan.text).as_bytes()[..4]) { return (toks[ni - 2].start as usize, Some(ByteSpan::new(toks[ni - 1].start as usize, toks[ni - 1].start as usize + 4)), parse_year_i32(&toks[ni - 1].slice(scan.text)[..4])); }
    if ni >= 4 {
        let k = ni - 1 - usize::from(toks[ni - 1].kind == TokKind::Comma);
        if k >= 3 && toks[k].kind == TokKind::RParen && is_num_rng(scan, k - 1, 3, 3, true, false) && toks[k - 2].kind == TokKind::Word && tok_eq_any(scan, k - 2, &["l", "I"]) && toks[k - 3].kind == TokKind::LParen { return (toks[k - 3].start as usize, None, toks[k - 1].slice(scan.text).parse::<i32>().ok().map(|y| 1000 + y)); }
    }
    (toks[ni].start as usize, None, None)
}
/// Shared EU docket item parser (`C-362/14`, `T-182/96`, `C-485-486/93`, `C282/17`, `Case c-398/09`).
fn parse_eu_docket_chain(scan: &DocScan<'_>, start: usize, after_case_kw: bool) -> Option<usize> {
    let toks = &scan.tokens;
    let parse_one = |pos: usize| -> Option<usize> {
        let hs = toks.get(pos).filter(|h| h.kind == TokKind::Word)?.slice(scan.text);
        if if after_case_kw { !matches_ascii_ci(hs, &["c", "t", "f"]) } else { !matches!(hs, "C" | "T" | "F") } { return None; }
        let mut q = pos + 1;
        let has_dash = if after_case_kw { q += usize::from(scan.is_kind(q, TokKind::Dash)); is_num_rng(scan, q, 1, 4, false, true) } else if is_tight(scan, q, TokKind::Dash) && is_num_rng(scan, q + 1, 1, 4, true, false) { q += 1; true } else { false };
        let end_raw = if has_dash { q += 1; q += 2 * usize::from(toks.get(q).is_some_and(|t| matches!(t.kind, TokKind::Dash | TokKind::Amp) && (after_case_kw || !t.has(tf::SPACE_BEFORE))) && is_num_rng(scan, q + 1, 1, if after_case_kw { u16::MAX } else { 4 }, !after_case_kw, false)); (scan.is_kind(q, TokKind::Slash) && is_num_rng(scan, q + 1, 2, 2, false, false)).then_some(q + 2) }
            else if !after_case_kw && hs != "F" && !(pos >= 2 && toks[pos - 1].kind == TokKind::Comma && scan.is_word_ci(pos - 2, "report")) && is_num_rng(scan, q, 2, 4, true, false) && is_tight(scan, q + 1, TokKind::Slash) && is_num_rng(scan, q + 2, 2, 2, true, false) { Some(q + 3) } else { None };
        end_raw.map(|e| e + usize::from(tok_eq_any(scan, e, &["P", "R", "PPU"])))
    };
    let mut c = TokCur::new(scan, parse_one(start)?);
    c.eat_plural_chain(8, |cc| parse_one(cc.i).is_some_and(|ne| { cc.i = ne; true }));
    Some(c.i)
}

/// Pass 3: Prefix-anchored cases (ECLI, AIR/PLD/BCR, AZ/REJB/MANU, G.R./A.M., EU C-NN/YY, international & Commonwealth dockets).
fn parse_prefix_anchored_cases(scan: &DocScan<'_>, options: &Options, jm: JurMask, out: &mut ParseOutput) {
    let (voc, reg, toks, mut skip_until) = (vocab(), registry(), &scan.tokens, 0usize);
    crate::v2::parse::ensure_cap_tags(scan, out);
    const CASE_WANT_CAP: u32 = sflags::CASE_CAP_TRIG | sflags::DOCKET_WORD | sflags::DOCKET_CODE;
    for (cap_i, &ci_u32) in scan.cap_tokens.iter().enumerate() {
        let ci = ci_u32 as usize;
        if ci < skip_until { continue; }
        let (ctok, cflags) = (toks[ci], out.cap_flags[cap_i]);
        let is_dotted_cap = ctok.len == 1 && ctok.has(tf::ALL_UPPER) && is_tight_dot(scan, ci + 1);
        let is_upper_ecsc = ctok.has(tf::ALL_UPPER) && (4..=14).contains(&ctok.len) && toks.get(ci + 1).is_some_and(|t| t.has(tf::IS_YEAR) && !t.has(tf::NEWLINE_BEFORE));
        let is_roman_cap = ctok.has(tf::ALL_UPPER) && (1..=5).contains(&ctok.len) && matches!(scan.text.as_bytes()[ctok.start as usize], b'I' | b'V' | b'X');
        let is_paren_short_rep = (cflags & sflags::REPORTER) != 0 && ci > 0 && toks[ci - 1].kind == TokKind::LParen;
        let is_my_efiling_cand = jm.has(JurMask::MY) && ctok.has(tf::ALL_UPPER) && (1..=2).contains(&ctok.len) && is_tight(scan, ci + 1, TokKind::Dash);
        if (cflags & CASE_WANT_CAP) == 0 && !is_dotted_cap && !is_upper_ecsc && !is_roman_cap && !is_paren_short_rep && !is_my_efiling_cand { continue; }
        let cw = ctok.slice(scan.text);
        if is_my_efiling_cand {
            if let Some(end_i) = parse_my_efiling_docket(scan, ci) {
                let d_start = if ci >= 2 && scan.is_word_ci(ci - 1, "kes") && scan.is_word_ci(ci - 2, "no") { toks[ci - 2].start as usize } else { ctok.start as usize };
                let yr = tok_yr(scan, end_i - 1);
                push_docket(out, ByteSpan::new(d_start, toks[end_i - 1].end()), yr.0, yr.1, R_CWD); skip_until = end_i; continue;
            }
        }
        if cw == "Rayuan" && jm.has(JurMask::MY) {
            let p = skip_my_dkt_words(scan, ci + 1, ci + 6, true);
            if let Some(e) = (p > ci + 1 && is_upper_range(scan, p, 1, 2)).then(|| parse_my_efiling_docket(scan, p)).flatten().and_then(|e| ret_dkt(scan, out, ci, e, tok_yr(scan, e - 1), R_CWD)) { skip_until = e; continue; }
        }
        if is_paren_short_rep {
            if let Some((cp, re, rep_sp, pg_end, pg_sp)) = scan.close_within(ci - 1, 19).and_then(|cp| voc.match_surface_jur(scan, ci, sflags::REPORTER, jm.bits).filter(|&(re, _)| re < cp).map(|(re, _)| (cp, re))).and_then(|(cp, re)| {
                let (rep_sp, rep_s) = (scan.tok_span(ci, re), scan.tok_span(ci, re).slice(scan.text));
                (rep_s.trim_end_matches('.').len() >= 2 && !is_bad_bare_reporter(rep_s, false) && reporter_sub_allowed(reg, rep_s, jm, options) && scan.is_word_any(scan.skip_comma(re), &["at", "p", "pp", "pg", "page", "pages"]))
                    .then(|| skip_page_cue(scan, re).filter(|c| !c.saw_pilcrow() && !c.saw_no() && c.next < cp)).flatten()
                    .and_then(|cue| parse_page_or_num(scan, cue.next).filter(|&(pe, _)| pe <= cp).map(|(pe, ps)| (cp, re, rep_sp, pe, ps)))
            }) {
                emit_at_page_pin(scan, out, AtPin { span_start: ctok.start as usize, span_end_tok: pg_end, full_end_floor: pg_end, pin_cue_tok: re, pg_span: pg_sp, pg_end_raw: pg_end, max_end_tok: cp, same_line_dash: false }, CiteKind::Ref(RefCite::ShortReporter { volume: None, reporter: rep_sp, page: pg_sp }), None, "short_case_grammar");
                skip_until = if scan.is_kind(pg_end, TokKind::Dash) { parse_page_or_num(scan, pg_end + 1).filter(|&(r, _)| r <= cp).map_or(pg_end, |(r, _)| r) } else { pg_end }; continue;
            }
        }
        if let Some(ne) = ((cflags & sflags::CASE_CAP_TRIG) != 0 || is_roman_cap).then(|| try_prefix_dispatch(scan, options, jm, out, ci, cw)).flatten() { skip_until = ne; continue; }
        if ci > 0 && !ctok.has(tf::SPACE_BEFORE) && tok_eq_any(scan, ci - 1, &["/", "_", "-"]) { continue; }
        let file_ext_at = |e: usize| is_tight_dot(scan, e) && scan.is_word_any(e + 1, FILE_EXT_KW);
        if is_upper_ecsc && (!toks[ci + 1].has(tf::SPACE_BEFORE) || ctok.len >= 6 || voc.surface_flags(cw) & sflags::DOCKET_CODE != 0) && scan.is_kind(ci + 2, TokKind::Slash) && is_non_yr_num(scan, ci + 3, 6) && no_nl(scan, ci + 3) && !file_ext_at(ci + 4) {
            if ci > 0 && toks[ci - 1].kind == TokKind::LBracket && scan.is_kind(ci + 4, TokKind::RBracket) && !contains_any_ascii_ci(&scan.text[toks[ci + 4].end()..window_end(scan.text, toks[ci + 4].end(), 32)], &[b"delivered", b"unreported"]) { skip_until = ci + 5; continue; }
            push_docket(out, scan.tok_span(ci, ci + 4), Some(toks[ci + 1].span()), parse_year_i32(toks[ci + 1].slice(scan.text)), R_CWD); skip_until = ci + 4; continue;
        }
        if ctok.has(tf::ALL_UPPER) && ctok.len == 3 && voc.surface_flags(cw) & sflags::DOCKET_CODE != 0 && is_num_rng(scan, ci + 1, 1, 5, true, false) && scan.is_kind(ci + 2, TokKind::Slash) && scan.is_year(ci + 3) { push_docket(out, scan.tok_span(ci, ci + 4), Some(toks[ci + 3].span()), parse_year_i32(toks[ci + 3].slice(scan.text)), R_CWD); skip_until = ci + 4; continue; }
        if cw == "CA" && jm.has(JurMask::NZ) && is_num_rng(scan, ci + 1, 2, 4, true, false) && is_tight(scan, ci + 2, TokKind::Slash) && is_num_rng(scan, ci + 3, 2, 2, true, false) {
            let dp = scan.skip_comma(ci + 4);
            let (end_i, yr, ok) = if scan.is_num_le(dp, 2) && is_month_at(scan, dp + 1) && scan.is_year(dp + 2) { (dp + 3, tok_yr(scan, dp + 2), true) }
                else { (ci + 4, (None, None), (scan.is_word_ci(dp, "at") && scan.is_kind(dp + 1, TokKind::LBracket)) || has_case_pre(scan, ctok.start as usize, 90, 0)) };
            if ok { push_docket(out, scan.tok_span(ci, end_i), yr.0, yr.1, R_CWD); skip_until = end_i; continue; }
        }
        if let Some((e, ys, yn)) = (is_dotted_cap && scan.is_cap(ci + 2) && toks[ci + 2].len == 1 && toks[ci + 2].has(tf::ALL_UPPER)).then(|| parse_dotted_docket(scan, ci)).flatten() { push_docket(out, scan.tok_span(ci, e), ys, yn, R_CF); skip_until = e; continue; }
        let dkt_flags = cflags & (sflags::DOCKET_WORD | sflags::DOCKET_CODE);
        if let Some((e, ys, yn)) = (dkt_flags != 0).then(|| parse_docket(scan, ci, dkt_flags)).flatten().filter(|&(ei, _, _)| !file_ext_at(ei)) {
            let dkt_start = if cw.eq_ignore_ascii_case("case") && ci > 0 && no_nl(scan, ci) && is_upper_range(scan, ci - 1, 2, 5) && !ECLI_SKIP_WORDS.contains(&toks[ci - 1].slice(scan.text)) { toks[ci - 1].start as usize } else { ctok.start as usize };
            push_docket(out, ByteSpan::new(dkt_start, toks[e - 1].end()), ys, yn, R_CWD); skip_until = e;
        }
    }
}

/// Fast O(1) keyword dispatch for rigid `Pat` entries and structured prefix-anchored cases.
fn try_prefix_dispatch(scan: &DocScan<'_>, options: &Options, jm: JurMask, out: &mut ParseOutput, ci: usize, cw: &str) -> Option<usize> {
    let (toks, ctok) = (&scan.tokens, scan.tokens[ci]);
    if jm.has(JurMask::UK) && matches!(cw, "T" | "NT" | "UT") {
        let ut = match_pat(scan, ci + 1, &[TightSym(Slash), Year, TightSym(Slash), TightNum(1, 5)])
            .filter(|_| !toks[ci + 2].has(tf::SPACE_BEFORE))
            .map(|(e, ys, yn)| (e + 2 * usize::from(scan.is_kind(e, TokKind::Amp) && scan.is_num_le(e + 1, 5)), (ys, yn)))
            .or_else(|| (cw == "T" && toks.get(ci + 1).is_some_and(|t| !t.has(tf::SPACE_BEFORE) && t.has(tf::IS_YEAR)) && is_tight(scan, ci + 2, TokKind::Slash) && is_num_rng(scan, ci + 3, 1, 5, true, false)).then(|| (ci + 4, tok_yr(scan, ci + 1))));
        if let Some((e, yr)) = ut { return ret_dkt(scan, out, ci, e, yr, R_CWD); }
    }
    if jm.has(JurMask::EU | JurMask::UK | JurMask::IE | JurMask::INT) && matches!(cw, "C" | "T" | "F") {
        if let Some(e) = parse_eu_docket_chain(scan, ci, false) { return ret_dkt(scan, out, ci, e, (None, None), R_EU); }
    }
    if let Some(e) = PREFIX_PAT_RULES.iter().find(|r| r.heads.contains(&cw) && (r.jur == 0 || jm.has(r.jur))).and_then(|r| try_pat_rule(scan, out, ci, r)) { return Some(e); }
    let hit = match cw {
        "PSES" if no_nl(scan, ci + 1) => match_pat(scan, ci + 1, &[Num(1, 5), TightSym(Dash), TightNum(2, 2), TightSym(Slash), TightNum(2, 2)]).and_then(|(e, _, _)| ret_dkt(scan, out, ci, e + usize::from(is_upper_range(scan, e, 2, 2) && no_nl(scan, e)), (None, None), R_CWD)),
        "NCT" => match_pat(scan, ci + 1, &[OptSym(Slash), Num(3, 7), TightSym(Slash), Year]).filter(|&(e, _, _)| no_nl(scan, ci + 1) && !toks[e - 1].has(tf::SPACE_BEFORE)).and_then(|(mut e, ys, yn)| {
            if is_tight(scan, e, TokKind::Slash) && scan.is_num_le(e + 1, 4) { e += 2; for _ in 0..3 { match is_tight(scan, e, TokKind::LParen).then(|| close_le(scan, e, 2)).flatten() { Some(cl) => e = cl + 1, None => break } } }
            ret_dkt(scan, out, ci, e, (ys, yn), R_CWD)
        }),
        "IT" | "ICTR" | "ICC" | "SCSL" | "STL" | "MICT" => match_pat(scan, ci + 1, &[TightSym(Dash), TightNum(2, 2), TightSym(Dash), Num(1, 4)])
            .map(|(e, _, _)| if is_tight(scan, e, TokKind::Dash) && is_upper_range(scan, e + 1, 1, 3) && no_nl(scan, e + 1) { e + 2 + usize::from(is_num_rng(scan, e + 2, 1, 2, true, false)) } else { e })
            .or_else(|| (cw == "ICC").then(|| match_pat(scan, ci + 1, &[TightSym(Dash), TightNum(2, 2), Sym(Slash), Num(2, 2), Sym(Dash), Num(2, 2), Sym(Slash), Num(1, 4)])).flatten().map(|(e, _, _)| e + usize::from(is_upper_range(scan, e, 1, 3) && no_nl(scan, e))))
            .or_else(|| (cw == "ICC" && scan.is_word_ci(ci + 1, "Case")).then(|| { let p = skip_opt_no(scan, ci + 2); is_num_rng(scan, p, 3, 6, false, true).then_some(p + 1 + 2 * usize::from(is_tight(scan, p + 1, TokKind::Slash) && scan.is_cap(p + 2))) }).flatten())
            .and_then(|e| ret_dkt(scan, out, ci, e, (None, None), R_INTL)),
        "ITC" if is_non_yr_num(scan, ci + 1, 5) && toks[ci + 1].len >= 3 => ret_dkt(scan, out, ci, ci + 2, (None, None), R_CWD),
        "BGer" if is_num_rng(scan, ci + 1, 1, 1, false, false) && is_tight_upper(scan, ci + 2, 1, 1) && toks.get(ci + 3).is_some_and(|t| !t.has(tf::SPACE_BEFORE) && (t.kind == TokKind::Dot || t.slice(scan.text) == "_")) && scan.is_num_le(ci + 4, 4) && scan.is_kind(ci + 5, TokKind::Slash) => scan.tok_year(ci + 6).and_then(|(ys, yn)| ret_dkt(scan, out, ci, ci + 7, (Some(ys), yn), R_CIV)),
        "E" if jm.has(JurMask::EU | JurMask::UK | JurMask::IE | JurMask::INT) => match_pat(scan, ci + 1, &[TightSym(Dash), TightNum(1, 2), TightSym(Slash), TightNum(2, 2)]).filter(|_| { let pre = scan.para_before(ctok.start as usize, 120); pre.contains("Case ") || pre.contains("EFTA") || DocScan::has_versus(pre) }).and_then(|(e, _, _)| ret_dkt(scan, out, ci - usize::from(ci >= 1 && scan.is_word_ci(ci - 1, "Case")), e, (None, None), R_EU)),
        "D" => match_pat(scan, ci + 1, &[TightNum(1, 3), TightSym(Slash), TightNum(2, 2)]).filter(|&(e, _, _)| contains_any_ascii_ci(scan.para_before(ctok.start as usize, 48), &[b"case ", b"no.", b"irbrd"]) || scan.text[toks[e - 1].end()..window_end(scan.text, toks[e - 1].end(), 32)].contains("IRBRD")).and_then(|(e, _, _)| ret_dkt(scan, out, ci, e, (None, None), R_CWD)),
        "SpC" | "IHRL" if is_num_rng(scan, ci + 1, 3, 5, false, true) && (cw == "IHRL" || (jm.has(JurMask::UK) && ((ci > 0 && matches!(toks[ci - 1].kind, TokKind::LParen | TokKind::LBracket | TokKind::Comma)) || { let pre = scan.para_before(ctok.start as usize, 80); DocScan::has_versus(pre) || pre.contains("Commissioners") }))) => ret_case(scan, out, ci, ci + 2, rep_c(None, None, ctok.span(), None, toks[ci + 1].span(), false), None, "neutral_grammar"),
        "CAI" if scan.is_kind(ci + 1, TokKind::Comma) && scan.is_word_any(ci + 2, &["n", "no"]) => { let p = skip_no_dots(scan, ci + 3); (is_num_rng(scan, p, 2, 2, false, false) && is_num_rng(scan, p + 1, 2, 2, false, false)).then(|| ret_dkt(scan, out, ci, p + 2 + usize::from(is_num_rng(scan, p + 2, 2, 2, false, false)), (None, None), R_CF)).flatten() }
        "DS" if is_num_rng(scan, ci + 1, 3, 3, true, false) && ["WTO", "Panel", "Appellate Body", "Dispute", "DS"].iter().any(|k| scan.para_before(ctok.start as usize, 120).contains(k)) => ret_dkt(scan, out, ci, ci + 2, (None, None), R_INTL),
        "BC" if toks.get(ci + 1).is_some_and(|t| t.kind == TokKind::Number && ((!t.has(tf::SPACE_BEFORE) && (6..=9).contains(&t.len)) || ((7..=9).contains(&t.len) && (t.slice(scan.text).starts_with("19") || t.slice(scan.text).starts_with("20"))))) => ret_case(scan, out, ci, ci + 2, db_c(ctok.span(), None, None, toks[ci + 1].span(), false), None, R_DB),
        "MANU" | "LEX" if scan.is_kind(ci + 1, Slash) && scan.is_kind(ci + 2, TokKind::Word) && scan.is_kind(ci + 3, TokKind::Slash) && scan.is_kind(ci + 4, TokKind::Number) && scan.is_kind(ci + 5, TokKind::Slash) && scan.is_year(ci + 6) => ret_case(scan, out, ci, ci + 7, db_c(ctok.span(), Some(toks[ci + 6].span()), Some(toks[ci + 2].span()), scan.tok_span(ci, ci + 7), false), parse_year_i32(toks[ci + 6].slice(scan.text)), R_DB),
        "J" | "B" if is_dot_pair(scan, ci, b'E', true) && is_tight_dot(scan, ci + 3) && is_yr_or_2(scan, ci + 4, false) && is_tight(scan, ci + 5, TokKind::Dash) && is_num_rng(scan, ci + 6, 2, 6, false, false) => { let (ys, yn) = tok_yr(scan, ci + 4); ret_case(scan, out, ci, ci + 7, db_c(scan.tok_span(ci, ci + 4), ys, None, scan.tok_span(ci + 4, ci + 7), false), yn, R_DB) }
        "ECLI" | "EU" | "CE" if toks.get(ci + 1).is_some_and(|t| t.kind == TokKind::Colon && (!t.has(tf::SPACE_BEFORE) || (cw == "ECLI" && !t.has(tf::NEWLINE_BEFORE)))) => parse_ecli(scan, ci).and_then(|(e, ys, yn, ns)| ret_case(scan, out, ci, e, db_c(ctok.span(), Some(ys), None, ns, false), yn, R_DB)),
        "BVerfGE" | "BVerwGE" if scan.is_num_le(ci + 1, 3) && scan.is_kind(ci + 2, TokKind::Comma) => skip_cue_page(scan, ci + 2).and_then(|(pe, ps)| ret_case(scan, out, ci, pe, rep_c(None, Some(toks[ci + 1].span()), ctok.span(), None, ps, false), None, R_CIV)),
        "NJ" | "Jur" => { let p = skip_tight_dot(scan, ci + 1); scan.tok_year(p).filter(|_| toks.get(p + 1).is_some_and(|t| matches!(t.kind, TokKind::Comma | TokKind::Slash))).and_then(|(ys, yn)| (if toks[p + 1].kind == TokKind::Slash { parse_page_or_num(scan, p + 2) } else { skip_cue_page(scan, p + 1) }).map(|(pe, ps)| (ys, yn, pe, ps))).and_then(|(ys, yn, pe, ps)| ret_case(scan, out, ci, pe, rep_c(Some(ys), None, scan.tok_span(ci, p), None, ps, false), yn, R_CIV)) }
        "Coroners" if scan.is_word_ci(ci + 1, "Court") && toks.get(ci + 2).is_some_and(|t| t.kind == TokKind::Word && t.has(tf::STARTS_UPPER) && !t.has(tf::NEWLINE_BEFORE)) && is_upper_range(scan, ci + 3, 2, 5) && is_tight(scan, ci + 4, TokKind::Dash) && scan.is_year(ci + 5) => ret_dkt(scan, out, ci, scan_docket_id(scan, ci + 6, DKT_TIGHT_SD).end, tok_yr(scan, ci + 5), R_CWD),
        "ARB" => parse_arb_tail(scan, ci + 1).and_then(|e| ret_dkt(scan, out, ci, e, (None, None), R_INTL)),
        "Series" if tok_eq_any(scan, ci + 1, &["A", "B", "C"]) && scan.is_kind(ci + 2, TokKind::Slash) && tok_eq_any(scan, ci + 3, &["B", "C"]) => { let mut c = TokCur::new(scan, scan.skip_comma(ci + 4)); (c.eat_no_prefix() && c.is_num(4)).then(|| ret_dkt(scan, out, ci, c.i + 1, (None, None), R_INTL)).flatten() }
        "ITLOS" if scan.is_word_any(ci + 1, &["rep", "reps", "reports"]) && scan.is_year(ci + 2) => { let (ys, (ei, ps)) = (toks[ci + 2].span(), skip_cue_page(scan, ci + 3).unwrap_or((ci + 3, toks[ci + 2].span()))); ret_case(scan, out, ci, ei, rep_c(Some(ys), None, scan.tok_span(ci, ci + 2), None, ps, false), parse_year_i32(toks[ci + 2].slice(scan.text)), R_INTL) }
        "UNRIAA" | "IRBRD" => { let p = scan.skip_comma(ci + 1); let vp = scan.skip_dot(p + 1); (scan.is_word_any(p, &["vol", "volume"]) && toks.get(vp).is_some_and(|t| t.kind == TokKind::Number || (t.kind == TokKind::Word && t.has(tf::ALL_UPPER) && t.len <= 6))).then(|| skip_cue_page(scan, vp + 1)).flatten().and_then(|(pe, ps)| ret_case(scan, out, ci, pe, rep_c(None, Some(toks[vp].span()), ctok.span(), None, ps, false), None, if cw == "UNRIAA" { R_INTL } else { R_REP })) }
        "ICSID" | "PCA" if scan.is_word_ci(ci + 1, "Case") => {
            let p = skip_opt_no(scan, ci + 2);
            if cw == "ICSID" && weq(scan, p, "ARB") { parse_arb_tail(scan, p + 1).and_then(|e| ret_dkt(scan, out, ci, e, (None, None), R_INTL)) }
            else if cw == "PCA" && scan.is_num_le(p, 6) { ret_dkt(scan, out, ci, p + 1 + 2 * usize::from(toks.get(p + 1).is_some_and(|t| matches!(t.kind, TokKind::Dash | TokKind::Slash)) && scan.is_num_le(p + 2, 4)), (None, None), R_INTL) }
            else { None }
        }
        "ECHR" => scan.tok_year(ci + 1).and_then(|(ys, yn)| {
            if scan.is_kind(ci + 2, TokKind::Dash) && is_upper_range(scan, ci + 3, 1, 5) { return ret_case(scan, out, ci, ci + 4, rep_c(Some(ys), None, ctok.span(), None, toks[ci + 3].span(), false), yn, R_INTL); }
            let has_ext = scan.is_kind(ci + 2, TokKind::LParen) && scan.is_word_any(ci + 3, &["extracts", "extract"]) && scan.is_kind(ci + 4, TokKind::RParen);
            let pre = scan.para_before(ctok.start as usize, 48);
            (has_ext || (pre.contains('/') && contains_any_ascii_ci(pre, &[b"no.", b"no "]))).then(|| ret_case(scan, out, ci, ci + if has_ext { 5 } else { 2 }, rep_c(Some(ys), None, ctok.span(), None, ys, false), yn, R_INTL)).flatten()
        }),
        "Judgment" | "Judgement" | "Order" | "Decision" => {
            let mut kw_p = ci + 1;
            if matches!(cw, "Judgment" | "Judgement") && scan.is_word_ci(kw_p, "on") { let mut q = kw_p + 1; while q < toks.len() && q <= kw_p + 3 && scan.is_kind(q, TokKind::Word) && !scan.is_word_any(q, NO_NUM_KW) { q += 1; } if scan.is_word_any(q, NO_NUM_KW) { kw_p = q; } }
            if scan.is_word_any(kw_p, NO_NUM_KW) {
                let id_start = scan.skip_dot(kw_p + 1);
                let mut res = scan_docket_id(scan, id_start, DKT_JDG_ID);
                let mut has_struct = res.has(DocketScanRes::SEP);
                if !has_struct && res.end == id_start + 1 && toks[id_start].kind == TokKind::Number && scan.is_kind(res.end, TokKind::LParen) {
                    if let Some((ys, yn, nx)) = eat_paren_yr(scan, res.end) { (res.year, res.end, has_struct) = ((Some(ys), yn), nx, true); }
                    else if scan.matching_close(res.end) == Some(res.end + 4) && is_upper_range(scan, res.end + 1, 1, 6) && scan.is_kind(res.end + 2, TokKind::Slash) && scan.is_year(res.end + 3) { (res.year, res.end, has_struct) = (tok_yr(scan, res.end + 3), res.end + 5, true); }
                }
                if has_struct && res.end > id_start + 1 {
                    let (full, kind) = (scan.tok_span(ci, res.end), CiteKind::Case(dkt_c(scan.tok_span(id_start, res.end), res.year.0, None, None)));
                    if kw_p > ci + 1 { push_styled(out, scan.tok_span(kw_p, res.end), full, Some(scan.tok_span(ci, kw_p)), kind, res.year.1, R_INTL); } else { out.cites.push(ParsedCite::new(full, kind, res.year.1, R_INTL)); }
                    return Some(res.end);
                }
            }
            (cw == "Decision" && ci > 0 && toks[ci - 1].kind == TokKind::LParen && scan.is_num_le(ci + 1, 4) && is_tight(scan, ci + 2, TokKind::Slash) && is_yr_or_2(scan, ci + 3, true) && scan.is_kind(ci + 4, TokKind::RParen)).then(|| ret_case(scan, out, ci, ci + 4, dkt_c(scan.tok_span(ci + 1, ci + 4), None, None, None), None, R_CWD)).flatten()
        }
        "BSA" | "CC" => { let bp = scan.skip_comma(ci + 1); let p = if scan.is_word_any(bp + 1, NO_KW) { skip_dot_colon(scan, bp + 2) } else { bp + 1 }; (scan.is_word_ci(bp, "Decision") && scan.is_num_le(p, 5)).then(|| ret_dkt(scan, out, ci, p + 1 + 2 * usize::from(toks.get(p + 1).is_some_and(|t| matches!(t.kind, TokKind::Dash | TokKind::Slash) && !t.has(tf::SPACE_BEFORE)) && is_num_rng(scan, p + 2, 1, 4, true, false)), (None, None), R_CWD)).flatten() }
        "L" if is_tight(scan, ci + 1, TokKind::Dash) && is_num_rng(scan, ci + 2, 4, 6, false, false) => {
            let l_start = if ci >= 2 && toks[ci - 1].kind == TokKind::Dot && scan.is_word_any(ci - 2, NO_KW) { toks[ci - 2].start as usize } else if ci >= 1 && scan.is_word_any(ci - 1, NO_KW) { toks[ci - 1].start as usize } else { ctok.start as usize };
            let end_num = ci + 3 + 2 * usize::from(is_tight(scan, ci + 3, TokKind::Dash) && scan.is_num_le(ci + 4, 3));
            emit_ph_admin_db(scan, out, l_start, ctok.span(), scan.tok_span(ci + 2, end_num), end_num, false)
        }
        "Mor" | "Br" => {
            let mut p = skip_tight_dot(scan, ci + 1);
            let ok = cw == "Mor" || (tok_eq_any(scan, p, &["Supp", "Sup"]) && { p = skip_tight_dot(scan, p + 1); true });
            (ok && is_non_yr_num(scan, p, 5) && no_bl(scan, p) && toks[p].slice(scan.text).parse::<u32>().unwrap_or(99999) <= 25000).then(|| {
                let (mut ss, mut yr) = (ctok.start as usize, (None, None));
                if ci >= 2 && no_bl(scan, ci) {
                    let b = ci - 1 - usize::from(is_upper_range(scan, ci - 1, 1, 4));
                    let b = b - usize::from(toks[b].kind == TokKind::Comma && b >= 1);
                    if toks[b].kind == TokKind::Number && toks[b].len == 4 && no_bl(scan, b) {
                        if let Some(yv) = crate::v2::parse::parse_year_range_i32(toks[b].slice(scan.text), 1500, 1899) { (ss, yr) = (toks[b].start as usize, (Some(toks[b].span()), Some(yv))); }
                    }
                }
                push_case(out, ByteSpan::new(ss, toks[p].end()), rep_c(yr.0, None, scan.tok_span(ci, p), None, toks[p].span(), false), yr.1, "sct_mor_grammar"); p + 1
            })
        }
        "MB" if jm.has(JurMask::NZ) && ci >= 1 && no_bl(scan, ci) && scan.is_cap(ci - 1) && is_non_yr_num(scan, ci + 1, 4) && is_tight(scan, ci + 2, TokKind::Slash) && is_num_rng(scan, ci + 3, 1, 4, true, false) => {
            let mut ps = ci - 1;
            while ps > 0 && ci - ps < 3 && no_nl(scan, ps) && scan.is_cap(ps - 1) && !tok_eq_any(scan, ps - 1, &["In", "See", "At", "Re", "The"]) { ps -= 1; }
            ret_case(scan, out, ps, ci + 4, rep_c(None, Some(toks[ci + 1].span()), scan.tok_span(ps, ci + 1), None, toks[ci + 3].span(), false), None, "nz_mlc_grammar")
        }
        "No" | "Nos" | "Number" => {
            let p = skip_dot_colon(scan, ci + 1);
            if let Some((pe, ys, yn)) = parse_id_puu_tail(scan, p) { return ret_dkt(scan, out, ci, pe, (Some(ys), yn), R_INTL); }
            if cw == "No" && ci >= 4 && scan.is_kind(ci + 1, TokKind::Dot) && scan.is_year(ci - 2) { if let Some((de, dkt)) = parse_court_file_tail(scan, ci + 2, false) { return ret_case(scan, out, ci, de, dkt_c(dkt, None, None, None), None, R_CF); } }
            if cw != "Number" && no_bl(scan, p) { if let Some((q, ag, dkt, yr)) = parse_no_structured_docket(scan, ci, p) { push_case(out, ByteSpan::new(ag, toks[q - 1].end()), dkt_c(dkt, yr.0, None, None), yr.1, R_CWD); return Some(q); } }
            (jm.has(JurMask::PH) && is_num_rng(scan, p, 5, 6, false, false)).then(|| emit_ph_admin_db(scan, out, ctok.start as usize, ctok.span(), toks[p].span(), p + 1, true)).flatten()
        }
        "Court" => {
            if scan.is_word_ci(ci + 1, "File") && toks.get(ci + 2).is_some_and(|t| t.kind == TokKind::Word && (matches_ascii_ci(t.slice(scan.text), NO_KW) || (t.len <= 4 && scan.is_kind(ci + 3, TokKind::Dot)))) {
                let (p, reject) = (skip_dot_colon(scan, ci + 3), ci > 0 && (toks[ci - 1].kind == TokKind::LParen || (!toks[ci - 1].has(tf::STARTS_UPPER) && scan.is_word_any(ci - 1, &["for", "in", "of", "under", "see", "the", "a"]))));
                return parse_court_file_tail(scan, p, reject).and_then(|(de, dkt)| ret_case(scan, out, ci, de, dkt_c(dkt, None, None, None), None, R_CF)).or(Some(p.max(ci + 2)));
            }
            if scan.is_word_ci(ci + 1, "of") && scan.is_word_ci(ci + 2, "Appeal") && scan.is_kind(ci + 3, TokKind::Comma) && has_case_pre(scan, ctok.start as usize, 100, 0) { scan.tok_year(ci + 4).and_then(|(ys, yn)| ret_case(scan, out, ci, ci + 5, unrep_c(Some(scan.tok_span(ci, ci + 3)), Some(ys), None, None), yn, R_UNREP)) }
            else if ci >= 1 && no_nl(scan, ci) && tok_eq_any(scan, ci - 1, &["Sheriff", "Crown", "District"]) { let cs = ci - 1 - usize::from(ci >= 2 && no_nl(scan, ci - 1) && scan.is_cap(ci - 2)); emit_unreported_if_date(scan, out, cs, ci + 1, Some(scan.tok_span(cs, ci + 1)), true, R_UNREP) } else { None }
        }
        "Guaman" if jm.has(JurMask::MY) => {
            let p = skip_my_dkt_words(scan, ci + 1, toks.len(), false);
            toks.get(p).filter(|t| matches!(t.kind, TokKind::Number | TokKind::Word) && !t.has(tf::BLANK_LINE_BEFORE)).map(|_| scan_docket_id(scan, p, DKT_GUAMAN)).filter(|r| r.has(DocketScanRes::NUM) && r.has(DocketScanRes::SEP)).and_then(|r| ret_dkt(scan, out, ci, r.end, (None, None), R_CWD))
        }
        _ => None,
    };
    hit.or_else(|| try_prefix_complex(scan, options, jm, out, ci, cw))
}

/// Parse dash-separated court file ID tail (`S-154746`, `1601-06131`, `A-290-36`).
fn parse_court_file_tail(scan: &DocScan<'_>, id_start: usize, reject: bool) -> Option<(usize, ByteSpan)> {
    let res = scan_docket_id(scan, id_start, DKT_CF_DASH);
    (res.has(DocketScanRes::DASH) && res.has(DocketScanRes::NUM) && !reject).then(|| (res.end, scan.tok_span(id_start, res.end)))
}
/// Structured US / agency / Commonwealth docket after `No.` / `<2..4 UPPER> No.`.
fn parse_no_structured_docket(scan: &DocScan<'_>, ci: usize, p: usize) -> Option<(usize, usize, ByteSpan, OptYear)> {
    let (toks, ctok) = (&scan.tokens, scan.tokens[ci]);
    if ci > 0 && no_nl(scan, ci) && toks[ci - 1].kind == TokKind::Word && matches_ascii_ci(toks[ci - 1].slice(scan.text), &[
        "act", "bill", "order", "resolution", "regulation", "regulations", "rule", "rules", "directive", "decree", "ordinance", "statute", "law", "policy", "circular", "notice", "gazette",
        "section", "article", "clause", "schedule", "part", "chapter", "comment", "exhibit", "annex", "annexure", "appendix", "form", "table", "item", "report", "paper", "doc", "document",
        "serial", "account", "cheque", "check", "invoice", "receipt", "ticket",
    ]) { return None; }
    let ag = if ci > 0 && no_nl(scan, ci) && is_upper_range(scan, ci - 1, 2, 4) && !tok_eq_any(scan, ci - 1, ECLI_SKIP_WORDS) && !tok_eq_any(scan, ci - 1, &["ACT", "LAW"]) { toks[ci - 1].start as usize } else { ctok.start as usize };
    let (mut id_end, mut id_yr, mut is_scotus_dkt) = (None, (None, None), false);
    if is_num_rng(scan, p, 2, 6, false, false) && is_tight(scan, p + 1, TokKind::Dash) && is_num_rng(scan, p + 2, 2, 6, true, false) {
        is_scotus_dkt = toks[p].len == 2 && (2..=5).contains(&toks[p + 2].len);
        let mut q = p + 3 + usize::from(is_tight_upper(scan, p + 3, 1, 1));
        if toks.get(q).is_some_and(|t| t.kind == TokKind::Amp || t.slice(scan.text).eq_ignore_ascii_case("and")) && is_num_rng(scan, q + 1, 2, 5, false, false) && is_tight(scan, q + 2, TokKind::Dash) && is_num_rng(scan, q + 3, 2, 6, true, false) { q += 4; }
        id_end = Some(q + usize::from(ag < ctok.start as usize && is_upper_range(scan, q, 2, 4) && no_nl(scan, q)));
    } else if is_num_rng(scan, p, 2, 2, false, false) && is_tight_upper(scan, p + 1, 1, 1) && tok_eq_any(scan, p + 1, &["A", "M"]) && is_num_rng(scan, p + 2, 1, 5, true, false) { is_scotus_dkt = true; id_end = Some(p + 3); }
    else if is_upper_range(scan, p, 1, 3) && is_tight(scan, p + 1, TokKind::Dash) && is_num_rng(scan, p + 2, 4, 6, true, false) { id_yr = tok_yr(scan, p + 2); id_end = Some(p + 3 + 2 * usize::from(is_tight(scan, p + 3, TokKind::Dash) && is_num_rng(scan, p + 4, 2, 7, true, false))); }
    else if toks[p].kind == TokKind::Number && (4..=7).contains(&toks[p].len) && !toks[p].has(tf::IS_YEAR) && is_tight(scan, p + 1, TokKind::Slash) && toks.get(p + 2).is_some_and(|t| t.has(tf::IS_YEAR) && !t.has(tf::SPACE_BEFORE)) { id_yr = tok_yr(scan, p + 2); id_end = Some(p + 3); }
    else if is_num_rng(scan, p, 1, 4, false, false) && is_tight_upper(scan, p + 1, 2, 3) && is_num_rng(scan, p + 2, 4, 6, true, false) { id_end = Some(p + 3 + usize::from(is_tight_upper(scan, p + 3, 1, 8))); }
    let q = id_end?;
    if no_nl(scan, q) { if let Some((cl, yt)) = close_paren_within(scan, q, 18).filter(|&cl| cl > q + 2 && ["U.S.", "Cir.", "Ct.", "Dist.", "D.", "App.", "Bankr."].iter().any(|k| scan.tok_span(q + 1, cl).slice(scan.text).contains(k))).and_then(|cl| toks[q + 1..cl].iter().rev().find(|t| t.has(tf::IS_YEAR)).map(|yt| (cl, yt))) { return Some((cl + 1, ag, scan.tok_span(p, q), (Some(yt.span()), parse_year_i32(yt.slice(scan.text))))); } }
    let post = toks.get(q).filter(|t| t.kind == TokKind::Comma).map(|t| &scan.text[t.end()..window_end(scan.text, t.end(), 40)]);
    let wl = post.is_some_and(|s| s.contains(" WL ") || s.contains(" LEXIS "));
    ((!wl && post.is_some_and(|s| s.contains("High Court") || s.contains("[20") || s.contains("[19"))) || (!wl && has_case_pre(scan, ag, 100, 3) && (ag < ctok.start as usize || id_yr.0.is_some() || is_scotus_dkt || toks[p].kind == TokKind::Word || (toks[p].kind == TokKind::Number && toks[p].len >= 4)))).then(|| (q, ag, scan.tok_span(p, q), id_yr))
}

/// Shared dotted-initialism reporter parser (`AIR`/`PLD`/`BCR`, `ILR`, `LR`, `ICJ`, `PCIJ`).
fn try_dotted_reporter(scan: &DocScan<'_>, out: &mut ParseOutput, ci: usize, cw: &str) -> Option<usize> {
    let (toks, ctok) = (&scan.tokens, scan.tokens[ci]);
    let dot_end = |b: &[u8], tight: bool| eat_dotted(scan, ci, b, tight, false, true);
    if matches!(cw, "AIR" | "PLD" | "BCR" | "A") {
        let (rep_end, was_plain) = if matches!(cw, "AIR" | "PLD" | "BCR") { (ci + 1, true) }
            else if let Some(e) = dot_end(b"AIR", true) { (e, false) }
            else if cw == "A" && weq(scan, ci + 1, "I") && no_nl(scan, ci + 1) && weq(scan, ci + 2, "R") && no_nl(scan, ci + 2) { (ci + 3, false) }
            else if cw == "A" && toks.get(ci + 1).is_some_and(|t| t.has(tf::IS_YEAR) && !t.has(tf::NEWLINE_BEFORE)) && scan.is_cap(ci + 2) && toks[ci + 2].len <= 6 && { let pre = scan.para_before(ctok.start as usize, 80); DocScan::has_versus(pre) || pre.ends_with(": ") || pre.ends_with(':') || pre.ends_with(", ") } { (ci + 1, false) }
            else { return None };
        let mut p = rep_end + usize::from(was_plain && toks.get(rep_end).is_some_and(|t| matches!(t.kind, TokKind::Dot | TokKind::Comma)));
        p += 3 * usize::from(scan.is_kind(p, TokKind::LParen) && scan.is_num_le(p + 1, 3) && scan.is_kind(p + 2, TokKind::RParen));
        let (ys, yn, after_ya) = eat_any_wrap_yr(scan, p).or_else(|| bare_yr(scan, p))?;
        let (mut q, mut div) = (scan.skip_comma(after_ya), None);
        if let Some((nq, d)) = parse_opt_paren_div(scan, q) { (div, q) = (Some(d), nq); }
        else if scan.is_cap(q) {
            let ds = q; q += 1;
            if is_tight_dot(scan, q) { q += 1; if is_upper_range(scan, q, 1, 1) { q = skip_tight_dot(scan, q + 1); } }
            else if scan.is_word_ci(q, "Court") || (is_upper_range(scan, ds, 1, 1) && is_upper_range(scan, q, 1, 1) && no_nl(scan, q) && toks.get(q + 1).is_some_and(|t| t.kind == TokKind::Number && !t.has(tf::NEWLINE_BEFORE))) { q += 1; }
            div = Some(scan.tok_span(ds, q));
        }
        q += usize::from(is_tight(scan, q, TokKind::Semi) && toks.get(q + 1).is_some_and(|t| t.kind == TokKind::Number && !t.has(tf::NEWLINE_BEFORE)));
        let (pe, ps) = skip_cue_page(scan, q)?;
        return ret_case(scan, out, ci, pe, rep_c(Some(ys), None, scan.tok_span(ci, rep_end), div, ps, false), yn, R_REP);
    }
    if matches!(cw, "ILR" | "I") {
        if let Some(rep_end) = if cw == "ILR" { Some(ci + 1) } else { dot_end(b"ILR", false) } {
            let (mut p, rep_sp, mut ss, mut yr) = (rep_end, scan.tok_span(ci, rep_end), ctok.start as usize, (None, None));
            if let Some((a, b, nx)) = eat_paren_yr(scan, p).or_else(|| bare_yr(scan, p)) { (yr, p) = ((Some(a), b), nx); }
            else if let Some((s, y)) = prev_wrap_yr(scan, ci, TokKind::LParen, TokKind::RParen, true) { (ss, yr) = (s, y); }
            let vs = scan.is_num_le(p, 3).then(|| { p += 1; toks[p - 1].span() });
            if (vs.is_some() || yr.0.is_some()) && scan.is_cap(p) && toks[p].len <= 10 {
                if let Some((pe, ps)) = parse_page_or_num(scan, scan.skip_dot(p + 1)) { push_case(out, ByteSpan::new(ss, toks[pe - 1].end()), rep_c(yr.0, vs, rep_sp, Some(scan.tok_span(p, scan.skip_dot(p + 1))), ps, false), yr.1, R_REP); return Some(pe); }
            }
        }
    }
    if matches!(cw, "ICJ" | "I") {
        let rep_end = if cw == "ICJ" { ci + 1 } else { dot_end(b"ICJ", false)? };
        let p = if scan.is_kind(rep_end, TokKind::Comma) { (rep_end + 1..(rep_end + 7).min(toks.len())).find(|&k| no_bl(scan, k) && scan.is_word_any(k, &["rep", "reps", "reports", "report"])).unwrap_or(rep_end) } else { rep_end };
        if !scan.is_word_any(p, &["rep", "reps", "reports", "report"]) { return None; }
        let re = scan.skip_dot(p + 1);
        let (ys, yn, mut ei) = bare_yr(scan, re).or_else(|| eat_paren_yr(scan, re))?;
        ei += 3 * usize::from(scan.is_kind(ei, TokKind::LParen) && tok_eq_any(scan, ei + 1, &["I", "II", "III"]) && scan.is_kind(ei + 2, TokKind::RParen));
        let mut ps = ys;
        if !(scan.is_kind(ei, TokKind::Comma) && scan.is_word_any(ei + 1, &["p", "pp", "page", "pages", "pg"])) { if let Some((pe, p2)) = skip_cue_page(scan, ei) { (ps, ei) = (p2, pe); } }
        return ret_case(scan, out, ci, ei, rep_c(Some(ys), None, scan.tok_span(ci, re), None, ps, false), yn, R_INTL);
    }
    if matches!(cw, "LR" | "L") {
        let ae = if cw == "LR" { ci + 1 } else { dot_end(b"LR", false)? };
        let (pe, vs, rs, ps) = parse_lr_tail(scan, ci, ae, true, true)?;
        return ret_case(scan, out, ci, pe, rep_c(None, Some(vs), rs, None, ps, false), None, R_REP);
    }
    if matches!(cw, "PCIJ" | "P") {
        let mut p = scan.skip_comma(if cw == "PCIJ" { ci + 1 } else { dot_end(b"PCIJ", false)? });
        p = if scan.is_word_any(p, &["judgment", "judgement"]) { scan.skip_comma(p + 1) } else { p };
        let paren = scan.is_kind(p, TokKind::LParen);
        p += usize::from(paren);
        let (s_i, p_end) = find_series_letter(scan, p, p + 1, true)?;
        let p = scan.skip_comma(p_end + usize::from(paren && s_i == p && scan.is_kind(p_end, TokKind::RParen)));
        let q = skip_opt_no(scan, p);
        if q == p || !scan.is_num_le(q, 4) { return None; }
        let (ss, yr) = prev_wrap_yr(scan, ci, TokKind::LParen, TokKind::RParen, false)
            .or_else(|| (ci >= 1 && scan.is_year(ci - 1) && no_nl(scan, ci)).then(|| (toks[ci - 1].start as usize, tok_yr(scan, ci - 1))))
            .unwrap_or((ctok.start as usize, (None, None)));
        push_docket(out, ByteSpan::new(ss, toks[q].end()), yr.0, yr.1, R_INTL);
        return Some(q + 1);
    }
    None
}

/// Multi-shape prefix-anchored case parsers (dispatched after `try_prefix_dispatch`).
fn try_prefix_complex(scan: &DocScan<'_>, options: &Options, jm: JurMask, out: &mut ParseOutput, ci: usize, cw: &str) -> Option<usize> {
    let (voc, toks, ctok) = (vocab(), &scan.tokens, scan.tokens[ci]);
    if let Some(dr) = try_dotted_reporter(scan, out, ci, cw) { return Some(dr); }
    // `Bankr. L. Rep. (CCH) P12,345` & `T.C.M. (CCH) 12,345` / `T.C. Memo. 2010-123`
    if cw == "Bankr" && scan.is_kind(ci + 1, TokKind::Dot) {
        if let Some(p) = voc.match_surface(scan, ci, sflags::REPORTER).map(|(re, _)| parse_opt_paren_div(scan, re).map_or(re, |(np, _)| np)).filter(|&p| toks.get(p).is_some_and(|t| t.slice(scan.text) == "P" || t.kind == TokKind::Pilcrow) && scan.is_kind(p + 1, TokKind::Number)) {
            let ni = eat_comma_3d(scan, p + 2);
            return ret_case(scan, out, ci, ni, rep_c(None, None, scan.tok_span(ci, p), None, scan.tok_span(p + 1, ni), false), None, R_REP);
        }
    }
    if cw == "T" && scan.is_kind(ci + 1, TokKind::Dot) && weq(scan, ci + 2, "C") && scan.is_kind(ci + 3, TokKind::Dot) {
        if weq(scan, ci + 4, "M") {
            let mut p = scan.skip_dot(ci + 5);
            let rep_end_p = parse_opt_paren_div(scan, p).map_or(ci + 5, |(np, _)| { p = np; np });
            p += usize::from(scan.is_kind(p, TokKind::Pilcrow));
            if scan.is_kind(p, TokKind::Number) { let pe = eat_comma_3d(scan, p + 1); return ret_case(scan, out, ci, pe, rep_c(None, None, scan.tok_span(ci, rep_end_p), None, scan.tok_span(p, pe), false), None, R_REP); }
        }
        let tc_re = if scan.is_word_ci(ci + 4, "Memo") { Some(scan.skip_dot(ci + 5)) } else if scan.is_word_ci(ci + 4, "Summary") && scan.is_word_ci(ci + 5, "Opinion") { Some(ci + 6) } else { None };
        if let Some((p, ys, yn)) = tc_re.and_then(|p| scan.tok_year(p).filter(|_| scan.is_kind(p + 1, TokKind::Dash) && scan.is_num_le(p + 2, 5)).map(|(ys, yn)| (p, ys, yn))) { return ret_case(scan, out, ci, p + 3, rep_c(Some(ys), Some(ys), scan.tok_span(ci, p), None, toks[p + 2].span(), false), yn, R_REP); }
    }
    if matches!(cw, "High" | "Supreme" | "Circuit" | "Central" | "Special" | "Appeal") && scan.is_word_ci(ci + 1, "Court") {
        let mut q = ci + 2 + usize::from(scan.is_word_ci(ci + 2, "of"));
        if q > ci + 2 { while q < toks.len() && q <= ci + 5 && scan.is_cap(q) && !is_month(toks[q].slice(scan.text)) { q += 1; } }
        let (ct_end, dp) = (if q > ci + 3 { q } else { ci + 2 }, scan.skip_comma(if q > ci + 3 { q } else { ci + 2 }));
        if scan.is_word_any(dp, UNREP_KW) { return find_yr_unrep(scan, out, ci, ct_end, dp + 1, dp + 9, "ie_unreported_grammar"); }
        if let Some(e) = emit_unreported_if_date(scan, out, ci, dp, Some(scan.tok_span(ci, ct_end)), true, R_UNREP) { return Some(e); }
    }
    let roman_vol = if cw == "Vol" && scan.is_kind(ci + 1, TokKind::Dot) && is_upper_range(scan, ci + 2, 1, 8) && is_roman_ascii(toks[ci + 2].slice(scan.text), 8) { Some((ci + 2, ci + 3)) }
        else if ctok.has(tf::ALL_UPPER) && is_roman_ascii(cw, 5) && tok_eq_any(scan, ci + 1, &["ADC", "BLT", "BLD", "DLR", "ER", "E"]) { Some((ci, ci + 1)) } else { None };
    if let Some((vi, ri, re, ys, yn, pe, ps)) = roman_vol.and_then(|(vi, ri)| voc.match_surface(scan, ri, sflags::REPORTER).map(|(re, _)| (vi, ri, re))).and_then(|(vi, ri, re)| { let (ys, yn, cur) = eat_paren_yr(scan, re).map_or((None, None, re), |(ys, yn, nx)| (Some(ys), yn, nx)); skip_cue_page(scan, cur).map(|(pe, ps)| (vi, ri, re, ys, yn, pe, ps)) }) { return ret_case(scan, out, ci, pe, rep_c(ys, Some(toks[vi].span()), scan.tok_span(ri, re), None, ps, false), yn, R_REP); }
    if (cw == "Inter" && scan.is_kind(ci + 1, TokKind::Dash) && scan.is_word_ci(ci + 2, "Am")) || (cw == "I" && is_tight(scan, ci + 1, TokKind::Dash) && weq(scan, ci + 2, "ACtHR")) {
        for p in (ci + 3..(ci + 16).min(toks.len())).take_while(|&k| no_bl(scan, k)) {
            if let Some((_, q)) = find_series_letter(scan, p, p + 1, false) {
                let q2 = scan.skip_comma(scan.skip_opt(q, TokKind::RParen));
                if scan.is_word_any(q2, NO_KW) && scan.is_num_le(scan.skip_dot(q2 + 1), 4) { return ret_dkt(scan, out, ci, scan.skip_dot(q2 + 1) + 1, (None, None), R_INTL); }
            } else if scan.is_word_any(p, &["judgment", "judgement"]) && scan.is_word_ci(p + 1, "of") { if let Some(e) = find_yr_unrep(scan, out, ci, p, p + 2, p + 8, R_INTL) { return Some(e); } }
        }
    }
    if cw == "Eur" {
        let p = scan.skip_dot(ci + 1);
        if scan.is_word_ci(p, "Ct") {
            if let Some((_, q)) = find_series_letter(scan, p + 1, p + 12, false) {
                let q2 = scan.skip_opt(q, TokKind::RParen);
                let (ys, yn, end_i) = eat_paren_yr(scan, q2).map_or((None, None, q2), |(ys, yn, nx)| (Some(ys), yn, nx));
                let (ss, vs) = if ci >= 1 && no_nl(scan, ci) && scan.is_num_le(ci - 1, 3) { (toks[ci - 1].start as usize, Some(toks[ci - 1].span())) } else { (ctok.start as usize, None) };
                push_case(out, ByteSpan::new(ss, toks[end_i - 1].end()), rep_c(ys, vs, scan.tok_span(ci, q2), None, vs.unwrap_or_else(|| toks[q2 - 1].span()), false), yn, R_INTL); return Some(end_i);
            }
        }
    }
    if cw == "Cass" && is_tight_dot(scan, ci + 1) && scan.is_word_any(ci + 2, &["crim", "civ", "com", "soc", "pen", "req", "ass"]) {
        let p = scan.skip_comma(scan.skip_dot(ci + 3));
        if let Some(e) = find_yr_unrep(scan, out, ci, ci + 3, p, p + 8, R_CIV) { return Some(e); }
        let q = skip_no_dots(scan, p + 1);
        if scan.is_word_any(p, &["no", "nos", "n"]) && scan.is_kind(q, TokKind::Number) { let mut e = q + 1; while e + 1 < toks.len() && matches!(toks[e].kind, TokKind::Dash | TokKind::Dot) && !toks[e].has(tf::SPACE_BEFORE) && scan.is_kind(e + 1, TokKind::Number) { e += 2; } return ret_dkt(scan, out, ci, e, (None, None), R_CIV); }
    }
    if cw == "Corte" && scan.is_word_ci(ci + 1, "Cost") {
        let mut p = scan.skip_dot(ci + 2);
        if scan.is_word_ci(p, "sent") { p = scan.skip_dot(p + 1); }
        p = scan.skip_comma(p);
        if scan.is_word_any(p, &["no", "n"]) { let q = scan.skip_dot(p + 1); if scan.is_num_le(q, 4) && scan.is_kind(q + 1, TokKind::Slash) && is_yr_2_4(scan, q + 2) { return ret_dkt(scan, out, ci, q + 3, tok_yr(scan, q + 2), R_CIV); } }
        else if let Some(yc) = find_year_within(scan, p, p + 6, false) {
            let (np, nq) = (scan.skip_comma(yc + 1), scan.skip_dot(scan.skip_comma(yc + 1) + 1));
            return ret_case(scan, out, ci, if scan.is_word_any(np, &["n", "no"]) && is_num_rng(scan, nq, 1, 6, false, true) { nq } else { yc } + 1, unrep_c(Some(scan.tok_span(ci, ci + 2)), Some(toks[yc].span()), None, None), parse_year_i32(toks[yc].slice(scan.text)), R_CIV);
        }
    }
    if (cw == "Constitutional" && scan.is_word_ci(ci + 1, "Court")) || (cw == "Council" && scan.is_word_ci(ci + 1, "of") && scan.is_word_ci(ci + 2, "State")) {
        let p0 = ci + 2 + usize::from(cw == "Council");
        for (p, tk) in toks.iter().enumerate().take((p0 + 8).min(toks.len())).skip(p0) {
            if tk.has(tf::BLANK_LINE_BEFORE) || matches!(tk.kind, TokKind::Semi | TokKind::Dot) { break; }
            let q = if scan.is_word_any(p + 1, &["no", "n"]) { scan.skip_dot(p + 2) } else { p + 1 };
            if scan.is_word_any(p, &["decision", "ruling", "judgment"]) && scan.is_kind(q, TokKind::Number) {
                let res = scan_docket_id(scan, q + 1, DocketScanSpec { max_steps: 5, ..DKT_TIGHT_SD });
                if let Some(yd) = scan.is_word_ci(res.end, "of").then(|| find_year_within(scan, res.end + 1, res.end + 6, false)).flatten() { return ret_dkt(scan, out, ci, yd + 1, tok_yr(scan, yd), R_CIV); }
            }
        }
    }
    if matches!(cw, "HC" | "DC" | "FC" | "HRRT" | "LLA" | "ERA") && toks.get(ci + 1).is_some_and(|t| t.kind == TokKind::Word && t.has(tf::STARTS_UPPER) && !t.has(tf::NEWLINE_BEFORE)) {
        let (p, mut d_end, mut yr) = (ci + 2, None, (None, None));
        if is_upper_range(scan, p, 1, 5) && no_nl(scan, p) && scan.is_num_le(p + 1, 12) {
            let q = p + 2 + 2 * usize::from(is_tight(scan, p + 2, TokKind::Dash) && is_num_rng(scan, p + 3, 1, 6, true, false));
            if scan.is_kind(q, TokKind::Slash) && is_yr_2_4(scan, q + 1) { yr = tok_yr(scan, q + 1); d_end = Some(q + 2); }
            else if is_tight(scan, q, TokKind::Dash) && toks.get(q + 1).is_some_and(|t| !t.has(tf::SPACE_BEFORE) && matches!(t.kind, TokKind::Word | TokKind::Number)) { d_end = Some(scan_docket_id(scan, q + 2, DKT_TIGHT_D).end); }
        } else if cw == "ERA" && is_num_rng(scan, p, 1, 4, false, true) && is_num_rng(scan, p + 1, 6, 8, false, true) { d_end = Some(p + 2); }
        if let Some(mut end_i) = d_end {
            let ss = if cw == "ERA" { prev_wrap_yr(scan, ci, TokKind::LBracket, TokKind::RBracket, false).map_or(ctok.start as usize, |(s, y)| { yr = y; s }) } else { ctok.start as usize };
            let mut c = TokCur::new(scan, scan.skip_comma(end_i));
            if let Some((ys, yn)) = c.eat_date() { (end_i, yr) = (c.i, (Some(ys), yn)); }
            push_docket(out, ByteSpan::new(ss, toks[end_i - 1].end()), yr.0, yr.1, R_CWD); return Some(end_i);
        }
    }
    if jm.has(JurMask::LK) && (matches!(cw, "SC" | "CA") || (matches!(cw, "S" | "C") && is_tight_dot(scan, ci + 1) && tok_eq_any(scan, ci + 2, &["C", "A"]))) {
        if let Some((end_i, ys, yn, is_min)) = parse_sl_docket(scan, ci) { return if is_min { ret_case(scan, out, ci, end_i, unrep_c(Some(ctok.span()), ys, None, None), yn, "lk_docket_grammar") } else { ret_dkt(scan, out, ci, end_i, (ys, yn), "lk_docket_grammar") }; }
    }
    if jm.has(JurMask::PH) {
        let ph_prefix = if cw == "G" && is_dot_pair(scan, ci, b'R', false) { let p = ci + 3 + usize::from(scan.is_kind(ci + 3, TokKind::Dot) && no_nl(scan, ci + 3)); Some((scan.tok_span(ci, p), p)) }
            else if cw == "A" && is_dot_pair(scan, ci, b'M', true) { let p = skip_tight_dot(scan, ci + 3); Some((scan.tok_span(ci, p), p)) }
            else if matches!(cw, "GR" | "AM") { Some((ctok.span(), ci + 1)) } else { None };
        return ph_prefix.and_then(|(svc, a)| parse_ph_gr(scan, a, options.ocr_repairs).and_then(|(e, n, ys, yn)| ret_case(scan, out, ci, e, db_c(svc, ys, None, n, false), yn, R_DB)));
    }
    None
}

/// Pass 4: Number-anchored & lowercase-triggered cases (US federal dockets, ECtHR/ZA slash dockets, IE JR, lowercase case/app/communication/nomor).
fn parse_number_and_low_cases(scan: &DocScan<'_>, options: &Options, jm: JurMask, out: &mut ParseOutput) {
    let (voc, toks) = (vocab(), &scan.tokens);
    for &ni_u32 in &scan.num_tokens {
        let (ni, nt) = (ni_u32 as usize, toks[ni_u32 as usize]);
        if options.ocr_repairs && ni >= 2 && toks[ni - 2].kind == TokKind::LBracket && is_num_rng(scan, ni - 1, 1, 1, false, false) && tok_eq_any(scan, ni - 1, &["1", "2"]) && nt.len == 4 && nt.slice(scan.text).ends_with('1') {
            let ybuf = [toks[ni - 1].slice(scan.text).as_bytes()[0], nt.slice(scan.text).as_bytes()[0], nt.slice(scan.text).as_bytes()[1], nt.slice(scan.text).as_bytes()[2]];
            if is_year_bytes(&ybuf) {
                if let Some((re, pe, pg_sp)) = voc.match_surface(scan, ni + 1, sflags::REPORTER).and_then(|(re, _)| parse_page_or_num(scan, re).map(|(pe, ps)| (re, pe, ps))) {
                    push_case(out, scan.tok_span(ni - 2, pe), rep_c(None, None, scan.tok_span(ni + 1, re), None, pg_sp, true), std::str::from_utf8(&ybuf).ok().and_then(parse_year_i32), R_REP); continue;
                }
            }
        }
        // (4a) US federal docket `[N:]YY-(cv|cr|mc|md|mj|bk|ap|civ|crim)-NNNNN[-INIT]`
        if (nt.len == 2 || nt.has(tf::IS_YEAR)) && is_tight(scan, ni + 1, TokKind::Dash)
            && toks.get(ni + 2).is_some_and(|t| t.kind == TokKind::Word && !t.has(tf::SPACE_BEFORE) && matches_ascii_ci(t.slice(scan.text), &["cv", "cr", "mc", "md", "mj", "bk", "ap", "civ", "crim"]))
            && is_tight(scan, ni + 3, TokKind::Dash) && is_num_rng(scan, ni + 4, 2, 6, false, true)
        {
            let dkt_start = ni - 2 * usize::from(ni >= 2 && toks[ni - 1].kind == TokKind::Colon && !nt.has(tf::SPACE_BEFORE) && scan.is_num_le(ni - 2, 2));
            let back = dkt_start - usize::from(dkt_start > 0 && toks[dkt_start - 1].kind == TokKind::Dot);
            let full_start = if back > 0 && scan.is_word_any(back - 1, NO_KW) { back - 1 - usize::from(dkt_start > 1 && scan.is_word_any(back - 2, CASE_NO_KW)) } else { dkt_start };
            let dkt_end = ni + 5 + 2 * usize::from(is_tight(scan, ni + 5, TokKind::Dash) && is_tight_upper(scan, ni + 6, 2, 4));
            push_case(out, scan.tok_span(full_start, dkt_end), dkt_c(scan.tok_span(dkt_start, dkt_end), None, None, None), None, R_CF); continue;
        }
        if (toks.get(ni + 4).is_some_and(|t| !t.has(tf::SPACE_BEFORE)) && try_pat_docket(scan, out, ni, &[Num(2, 2), TightSym(Dash), TightNum(4, 5), TightSym(Dash), LitAny(&["cr", "cv"])], R_CF).is_some())
            || (nt.len <= 2 && tok_eq_any(scan, ni + 1, &["BvR", "BvL", "BvE", "BvF", "BvQ"]) && match_pat(scan, ni + 2, &[Num(1, 5), TightSym(Slash), TightNum(2, 2)]).and_then(|(e, ys, yn)| ret_dkt(scan, out, ni, e, (ys, yn), R_CIV)).is_some())
            || (jm.has(JurMask::ZA) && !nt.has(tf::IS_YEAR) && toks.get(ni + 2).is_some_and(|t| t.has(tf::ALL_UPPER)) && try_pat_docket(scan, out, ni, &[Num(1, 4), TightSym(Slash), LitAny(&["cac", "ir", "cr", "lm"]), TightSym(Slash), Month, Num(2, 2)], R_CWD).is_some())
        { continue; }
        // (4a2) UK Employment Tribunal case number (`2412345/2020`, `S/4100123/2019`)
        if jm.has(JurMask::UK) && (6..=8).contains(&nt.len) && is_tight(scan, ni + 1, TokKind::Slash)
            && toks.get(ni + 2).is_some_and(|t| !t.has(tf::SPACE_BEFORE) && t.has(tf::IS_YEAR) && (t.slice(scan.text).starts_with("19") || t.slice(scan.text).starts_with("20")))
            && !toks.get(ni + 3).is_some_and(|t| !t.has(tf::SPACE_BEFORE) && matches!(t.kind, TokKind::Slash | TokKind::Dash))
        {
            let st = ni - 2 * usize::from(ni >= 2 && toks[ni - 1].kind == TokKind::Slash && !nt.has(tf::SPACE_BEFORE) && !toks[ni - 1].has(tf::SPACE_BEFORE) && is_upper_range(scan, ni - 2, 1, 1));
            if st == 0 || toks[st - 1].kind != TokKind::Slash { push_case(out, scan.tok_span(st, ni + 3), dkt_c(scan.tok_span(st, ni + 3), Some(toks[ni + 2].span()), None, None), parse_year_i32(toks[ni + 2].slice(scan.text)), "employment_tribunal_grammar"); continue; }
        }
        // (4b) Parenthesized ECtHR app number, ZA slash dockets, unparenthesized `<4-6d>/<2d>, <Date>`
        if (2..=6).contains(&nt.len) && !nt.has(tf::IS_YEAR) && is_tight(scan, ni + 1, TokKind::Slash) && is_yr_or_2(scan, ni + 2, true) {
            if ni > 0 && toks[ni - 1].kind == TokKind::LParen && scan.is_kind(ni + 3, TokKind::RParen) {
                const ZA_CTS: &[&str] = &["ECHC", "GNP", "WCC", "KZD", "KZP", "GP", "FB", "SCA", "ECG", "NCK", "LP", "LCC", "LC", "ZAGPPHC", "ZAGPJHC", "ZAWCHC"];
                let adj_za = jm.has(JurMask::ZA) && ((no_nl(scan, ni + 4) && tok_eq_any(scan, ni + 4, ZA_CTS)) || (ni >= 4 && toks[ni - 2].kind == TokKind::RParen && toks[ni - 4].kind == TokKind::LParen && tok_eq_any(scan, ni - 3, ZA_CTS)));
                if adj_za { let (ys, yn) = tok_yr(scan, ni + 2); push_case(out, scan.tok_span(ni - 1, ni + 4), dkt_c(scan.tok_span(ni, ni + 3), ys, None, None), yn, R_CWD); }
                else if (4..=6).contains(&nt.len) && toks[ni + 2].len == 2 && has_case_pre(scan, toks[ni - 1].start as usize, 140, 1) { push_case(out, scan.tok_span(ni - 1, ni + 4), dkt_c(scan.tok_span(ni, ni + 3), None, None, None), None, R_INTL); }
            } else if (4..=6).contains(&nt.len) && toks[ni + 2].len == 2 && scan.is_kind(ni + 3, TokKind::Comma) && scan.is_num_le(ni + 4, 2) && is_month_at(scan, ni + 5) && scan.is_year(ni + 6) {
                push_case(out, scan.tok_span(ni, ni + 7), dkt_c(scan.tok_span(ni, ni + 3), Some(toks[ni + 6].span()), None, None), parse_year_i32(toks[ni + 6].slice(scan.text)), R_INTL);
            }
        }
        // Irish High Court Judicial Review dockets (IE-gated): `469JR/2012`, `2002/656JR`
        if jm.has(JurMask::IE) {
            if !nt.has(tf::IS_YEAR) && weq(scan, ni + 1, "JR") && no_nl(scan, ni + 1) { let _ = try_pat_docket(scan, out, ni, &[Num(1, 4), Lit("jr"), Sym(Slash), Year], R_CWD); }
            else if nt.has(tf::IS_YEAR) && weq(scan, ni + 3, "JR") && no_nl(scan, ni + 3) { let _ = try_pat_docket(scan, out, ni, &[Year, TightSym(Slash), Num(1, 5), Lit("jr")], R_CWD); }
        }
    }
    let mut skip_app = 0usize;
    for &i_u32 in &scan.low_trigger_tokens {
        let i = i_u32 as usize;
        if i < skip_app { continue; }
        let w = toks[i].slice(scan.text);
        let hit: Option<usize> = match w.as_bytes()[0].to_ascii_lowercase() {
            b'c' if matches_ascii_ci(w, &["communication", "communications"]) => parse_docket(scan, i, sflags::DOCKET_WORD).and_then(|(e, ys, yn)| ret_dkt(scan, out, i, e, (ys, yn), R_INTL)),
            b'c' if w == "case" => match_pat(scan, i + 1, &[LitAny(&["c", "t", "f"]), Sym(Dash), Num(1, 4), Sym(Slash), Num(2, 2)]).and_then(|(e, ys, yn)| ret_dkt(scan, out, i, e, (ys, yn), R_EU))
                .or_else(|| if scan.is_num_le(i + 1, 4) {
                    let q = i + 2 + 2 * usize::from(toks.get(i + 2).is_some_and(|t| matches!(t.kind, TokKind::Dash | TokKind::Amp) && !t.has(tf::SPACE_BEFORE)) && scan.is_num_le(i + 3, 4));
                    (is_tight(scan, q, TokKind::Slash) && is_num_rng(scan, q + 1, 2, 2, true, false)).then(|| ret_dkt(scan, out, i, q + 2, (None, None), R_EU)).flatten()
                } else { scan.is_word_any(i + 1, NO_NUM_KW).then(|| parse_docket(scan, i, sflags::DOCKET_WORD).and_then(|(e, ys, yn)| ret_dkt(scan, out, i, e, (ys, yn), R_CWD))).flatten() }),
            b'n' if w.eq_ignore_ascii_case("nomor") => parse_id_puu_tail(scan, skip_dot_colon(scan, i + 1)).and_then(|(pe, ys, yn)| ret_dkt(scan, out, i, pe, (Some(ys), yn), R_INTL)),
            b'n' if matches_ascii_ci(w, NO_KW) && i >= 1 && no_nl(scan, i) => {
                if scan.is_word_any(i - 1, &["ruling", "decision"]) { match_pat(scan, i - 1, &[LitAny(&["ruling", "decision"]), LitAny(NO_KW), OptSym(Dot), Year, Sym(Dash), Num(1, 4), LitAny(&["dc", "qpc", "l", "an"])]).filter(|&(e, _, _)| tok_eq_any(scan, e - 1, &["DC", "QPC", "L", "AN"])).and_then(|(e, ys, yn)| ret_dkt(scan, out, i - 1, e, (ys, yn), R_CIV)) }
                else if toks[i - 1].slice(scan.text).eq_ignore_ascii_case("suit") && !toks[i - 1].has(tf::STARTS_UPPER) { parse_docket(scan, i - 1, sflags::DOCKET_WORD).and_then(|(e, ys, yn)| ret_dkt(scan, out, i - 1, e, (ys, yn), R_CWD)) }
                else { None }
            }
            b'w' if w == "writ" => match_pat(scan, i + 1, &[Lit("petition"), LitAny(NO_KW), OptSym(Dot), Num(1, 9), Lit("of"), Year]).and_then(|(e, ys, yn)| ret_dkt(scan, out, i, e, (ys, yn), R_CWD)),
            b'a' | b'n' if matches_ascii_ci(w, &["appl", "app", "application", "no", "nos"]) => {
                let (mut p, has_appl) = (scan.skip_dot(i + 1), matches_ascii_ci(w, &["appl", "app", "application"]));
                if has_appl { let q = skip_opt_no(scan, p); if q > p { p = q; } else if !w.eq_ignore_ascii_case("application") { continue; } }
                let (Some(n1), Some(sl), Some(n2)) = (toks.get(p), toks.get(p + 1), toks.get(p + 2)) else { continue };
                let ok = n1.kind == TokKind::Number && ((has_appl && (2..=6).contains(&n1.len)) || (!has_appl && (4..=6).contains(&n1.len) && !n1.has(tf::IS_YEAR))) && sl.kind == TokKind::Slash && !sl.has(tf::SPACE_BEFORE) && n2.kind == TokKind::Number && !n2.has(tf::SPACE_BEFORE) && (n2.len == 2 || (has_appl && n2.has(tf::IS_YEAR)));
                ok.then(|| {
                    let (mut sb, mut yr) = (toks[i].start as usize, if n2.has(tf::IS_YEAR) { tok_yr(scan, p + 2) } else { (None, None) });
                    if has_appl { if let Some((s, y)) = prev_wrap_yr(scan, i, TokKind::LParen, TokKind::RParen, true) { sb = s; if yr.0.is_none() { yr = y; } } }
                    (has_appl || { let pre = scan.para_before(sb, 120); DocScan::has_versus(pre) || pre.contains("ECHR") || pre.contains("ECtHR") || pre.contains("Eur") }).then(|| { push_docket(out, ByteSpan::new(sb, n2.end()), yr.0, yr.1, R_INTL); p + 3 })
                }).flatten()
            }
            _ => None,
        };
        if let Some(e) = hit { skip_app = e; }
    }
}

/// Detect parenthesized unreported decision date clauses.
fn find_enclosing_unreported(scan: &DocScan<'_>, year_idx: usize) -> Option<(usize, usize)> {
    let (toks, mut open_i) = (&scan.tokens, None);
    for (j, t) in toks.iter().enumerate().take(year_idx).skip(year_idx.saturating_sub(18)).rev() {
        if t.has(tf::BLANK_LINE_BEFORE) { break; }
        if t.kind == TokKind::LParen { if let Some(c) = scan.matching_close(j).filter(|&c| c > year_idx && c - j <= 24) { open_i = Some((j, c)); } }
    }
    let (oi, ci) = open_i?;
    if oi + 1 < ci && scan.is_word_any(oi + 1, &["leave", "permission", "cert", "certiorari", "affirmed", "reversed", "overruled", "aff", "rev"]) { return None; }
    let inner = &toks[oi + 1..ci];
    if inner.iter().any(|t| t.kind == TokKind::Word && matches_ascii_ci(t.slice(scan.text), UNREP_KW)) { return Some((toks[oi].start as usize, toks[ci].end())); }
    let (has_month, has_day) = ((oi + 1..ci).any(|k| is_month_at(scan, k)), (year_idx >= oi + 3 && (scan.is_num_le(year_idx - 2, 2) || scan.is_num_le(year_idx - 1, 2))) || (year_idx >= oi + 4 && toks[year_idx - 1].kind == TokKind::Comma && scan.is_num_le(year_idx - 2, 2)));
    let (has_ct, has_deliv) = (inner.iter().any(|t| t.kind == TokKind::Word && matches_ascii_ci(t.slice(scan.text), &["court", "tribunal", "hc", "ca", "sc", "pc", "ccj", "fca", "nswsc", "vsc", "qsc"])), inner.iter().any(|t| t.kind == TokKind::Word && matches_ascii_ci(t.slice(scan.text), &["delivered", "decided", "pronounced"])));
    let after_ok = oi == 0 || scan.is_cap(oi - 1) || matches!(toks[oi - 1].kind, TokKind::RParen | TokKind::Semi | TokKind::Dot) || (scan.is_num_le(oi - 1, 4) && toks[oi - 1].has(tf::NEWLINE_BEFORE));
    (has_month && has_day && ci - oi <= 14 && ((has_ct && after_ok) || (has_deliv && has_case_pre(scan, toks[oi].start as usize, 120, 1)))).then(|| (toks[oi].start as usize, toks[ci].end()))
}
/// Sri Lanka SC/CA slash dockets + `Minutes [of|dated] <Date>`.
fn parse_sl_docket(scan: &DocScan<'_>, start: usize) -> Option<(usize, Option<ByteSpan>, Option<i32>, bool)> {
    let (toks, mut i) = (&scan.tokens, skip_sc_ca(scan, start)?);
    let parse_min = |pos: usize| -> Option<(usize, Option<ByteSpan>, Option<i32>)> {
        if !scan.is_word_ci(pos, "Minutes") { return None; }
        let mut c = TokCur::new(scan, pos + 1); c.eat_any_ci(&["of", "dated", "on"]);
        let (q, is_sep) = (c.i, |k: usize| toks.get(k).is_some_and(|t| matches!(t.kind, TokKind::Dot | TokKind::Slash | TokKind::Dash)));
        if scan.is_num_le(q, 2) && is_sep(q + 1) && scan.is_num_le(q + 2, 2) && is_sep(q + 3) && is_yr_or_2(scan, q + 4, false) { let yr = tok_yr(scan, q + 4); return Some((q + 5, yr.0, yr.1)); }
        c.eat_date().map(|(ys, yn)| (c.i, Some(ys), yn))
    };
    if let Some((e, ys, yn)) = parse_min(i) { return Some((e, ys, yn, true)); }
    let mut quals = 0usize;
    while i < toks.len() && quals < 6 && !toks[i].has(tf::BLANK_LINE_BEFORE) {
        if toks[i].kind == TokKind::Slash { i += 1; }
        else if let Some(c) = close_paren_within(scan, i, 4).filter(|_| scan.is_word_any(i + 1, &["spl", "fr", "hc", "hcca", "chc", "la", "ca", "writ", "app", "sd", "tax"])) { quals += 1; i = c + 1; }
        else if toks[i].kind == TokKind::Word && { let tw = toks[i].slice(scan.text); matches_ascii_ci(tw, &["app", "appeal", "fr", "spl", "la", "hcca", "chc", "hc", "writ", "contempt", "rule", "tax", "rev", "revision", "application", "petition", "ref", "reference", "tab", "sd", "no", "nos", "c", "f", "r", "l", "a", "s", "d", "h"]) && (tw.len() > 1 || is_tight_dot(scan, i + 1)) } { quals += usize::from(!matches_ascii_ci(toks[i].slice(scan.text), NO_KW)); i = skip_tight_dot(scan, i + 1); } else { break; }
    }
    i += usize::from(scan.is_kind(i, TokKind::Slash));
    if quals == 0 || !toks.get(i).is_some_and(|t| t.kind == TokKind::Number && t.len <= 5 && !t.has(tf::BLANK_LINE_BEFORE)) { return None; }
    i += 1;
    let (mut end_i, mut yr) = if scan.is_kind(i, TokKind::Slash) && is_num_rng(scan, i + 1, 2, 4, false, false) { (i + 2, tok_yr(scan, i + 1)) } else { eat_of_yr(scan, i, false)? };
    let mp = end_i + usize::from(toks.get(end_i).is_some_and(|t| matches!(t.kind, TokKind::Comma | TokKind::Semi | TokKind::Dash)));
    if let Some((me, my_sp, my_num)) = skip_sc_ca(scan, mp).and_then(parse_min) { end_i = me; if yr.0.is_none() { yr = (my_sp, my_num); } }
    Some((end_i, yr.0, yr.1, false))
}
fn parse_dotted_docket(scan: &DocScan<'_>, start: usize) -> Option<(usize, Option<ByteSpan>, Option<i32>)> {
    let (toks, mut i, mut letters) = (&scan.tokens, start, 0usize);
    while i < toks.len() && letters < 5 && toks[i].kind == TokKind::Word && toks[i].len == 1 && toks[i].has(tf::ALL_UPPER) { if is_tight_dot(scan, i + 1) { letters += 1; i += 2; } else { if letters >= 1 { letters += 1; i += 1; } break; } }
    if letters < 2 || (letters == 2 && { let p = (toks[start].slice(scan.text), toks[start + 2].slice(scan.text)); matches!(p, ("S", "I") | ("S", "R") | ("S", "O") | ("L", "N") | ("G", "N")) || (p == ("P", "O") && ((start > 0 && toks[start - 1].kind == TokKind::LParen) || contains_any_ascii_ci(&scan.text[window_start(scan.text, toks[start].start as usize, 64)..toks[start].start as usize], &[b"order", b"president"]))) }) { return None; }
    let had_paren = close_paren_within(scan, i, 3).map(|c| { i = c + 1; }).is_some();
    let j = skip_opt_no(scan, i);
    ((j > i || had_paren) && scan.is_kind(j, TokKind::Number) && (scan.is_word_ci(j + 1, "of") || scan.is_kind(j + 1, TokKind::Slash)) && is_yr_2_4(scan, j + 2)).then(|| { let yr = tok_yr(scan, j + 2); (j + 3, yr.0, yr.1) })
}
fn parse_ecli(scan: &DocScan<'_>, start: usize) -> Option<(usize, ByteSpan, Option<i32>, ByteSpan)> {
    let toks = &scan.tokens;
    let i = if toks[start].slice(scan.text) == "ECLI" { if toks.get(start + 1)?.kind != TokKind::Colon { return None; } start + 2 } else { start };
    let [cc, c1, ct, c2, yr, c3, num, ..] = toks.get(i..)? else { return None };
    if cc.kind != TokKind::Word || cc.len != 2 || (i > start && cc.has(tf::NEWLINE_BEFORE)) || [c1, ct, c2, yr, c3, num].iter().any(|t| t.has(tf::NEWLINE_BEFORE)) || c1.kind != TokKind::Colon || c2.kind != TokKind::Colon || c3.kind != TokKind::Colon || ct.kind != TokKind::Word || ct.len > 8 || !yr.has(tf::IS_YEAR) || !matches!(num.kind, TokKind::Number | TokKind::Word) { return None; }
    let mut e = i + 7;
    while e < toks.len() && !toks[e].has(tf::SPACE_BEFORE) && matches!(toks[e].kind, TokKind::Word | TokKind::Number) { e += 1; }
    let id = scan.tok_span(i + 6, e).slice(scan.text);
    (id.len() <= 25 && id.bytes().any(|b| b.is_ascii_digit())).then(|| (e, yr.span(), parse_year_i32(yr.slice(scan.text)), scan.tok_span(start, e)))
}
fn parse_ph_gr(scan: &DocScan<'_>, start: usize, ocr_repairs: bool) -> Option<(usize, ByteSpan, Option<ByteSpan>, Option<i32>)> {
    let (toks, t0) = (&scan.tokens, *scan.tokens.get(start)?);
    if t0.has(tf::BLANK_LINE_BEFORE) { return None; }
    let (mut i, bare) = if matches_ascii_ci(t0.slice(scan.text), NO_KW) { (start + 1, false) }
        else if t0.slice(scan.text).eq_ignore_ascii_case("n") && toks.get(start + 1).is_some_and(|t| t.slice(scan.text).eq_ignore_ascii_case("o") && !t.has(tf::NEWLINE_BEFORE)) && (ocr_repairs || scan.is_kind(start + 2, TokKind::Dot)) { (start + 2, false) }
        else if t0.kind == TokKind::Number && (5..=6).contains(&t0.len) && !t0.has(tf::IS_YEAR) { (start, true) } else { return None };
    if !bare && scan.is_kind(i, TokKind::Dot) && no_nl(scan, i) { i += 1; }
    if toks.get(i)?.has(tf::BLANK_LINE_BEFORE) { return None; }
    let num_start = i;
    if is_upper_range(scan, i, 1, 4) && is_tight(scan, i + 1, TokKind::Dash) { i += 2; }
    if toks.get(i).is_none_or(|t| t.kind != TokKind::Number || t.has(tf::BLANK_LINE_BEFORE)) { return None; }
    i += 1;
    while i + 1 < toks.len() && is_tight(scan, i, TokKind::Dash) && matches!(toks[i + 1].kind, TokKind::Number | TokKind::Word) { i += 2; }
    let (num_span, mut c, mut yr) = (scan.tok_span(num_start, i), TokCur::new(scan, i), (None, None));
    c.eat_plural_chain(8, |cc| cc.tok().is_some_and(|t| t.kind == TokKind::Number && (4..=7).contains(&t.len)) && { cc.i += 1; true });
    if c.is_kind(TokKind::Comma) { let mut dc = TokCur::new(scan, c.i + 1); if let Some((a, b)) = dc.eat_date() { c.i = dc.i; yr = (Some(a), b); } }
    (!bare || yr.0.is_some()).then_some((c.i, num_span, yr.0, yr.1))
}
/// Indonesian Constitutional Court tail: `<N>/PUU[-]<ROMAN>/<YYYY>`.
fn parse_id_puu_tail(scan: &DocScan<'_>, p: usize) -> Option<(usize, ByteSpan, Option<i32>)> {
    if !is_num_rng(scan, p, 1, 4, false, true) || !scan.is_kind(p + 1, TokKind::Slash) { return None; }
    let w2 = scan.tokens.get(p + 2).filter(|t| t.kind == TokKind::Word)?.slice(scan.text);
    let after = if w2.eq_ignore_ascii_case("puu") && scan.is_kind(p + 3, TokKind::Dash) && scan.tokens.get(p + 4).is_some_and(|t| t.kind == TokKind::Word && is_roman_ascii(t.slice(scan.text), 8)) { p + 5 } else if w2.len() > 3 && w2.as_bytes()[..3].eq_ignore_ascii_case(b"puu") && is_roman_ascii(&w2[3..], 8) { p + 3 } else { return None };
    (scan.is_kind(after, TokKind::Slash) && scan.is_year(after + 1)).then(|| (after + 2, scan.tokens[after + 1].span(), parse_year_i32(scan.tokens[after + 1].slice(scan.text))))
}
/// Malaysian e-filing docket `<1..2 UPPER>-<alnum-with-digit>-<1..4d>-<01..12>/<2|4d>`.
fn parse_my_efiling_docket(scan: &DocScan<'_>, start: usize) -> Option<usize> {
    if !is_tight(scan, start + 1, TokKind::Dash) { return None; }
    let res = scan_docket_id(scan, start + 2, DKT_MY_EF);
    let i = res.end;
    (res.has(DocketScanRes::NUM) && i > start + 2 && is_tight(scan, i, TokKind::Dash) && is_num_rng(scan, i + 1, 1, 4, true, false) && is_tight(scan, i + 2, TokKind::Dash) && scan.tokens.get(i + 3).is_some_and(|t| !t.has(tf::SPACE_BEFORE) && t.kind == TokKind::Number && t.len == 2 && (1..=12).contains(&t.slice(scan.text).parse::<u32>().unwrap_or(0))) && is_tight(scan, i + 4, TokKind::Slash) && is_yr_or_2(scan, i + 5, true)).then_some(i + 6)
}
/// Unified docket parser covering Commonwealth, HK, EU, US, UK, SG, NG, KE, IN, ZA court dockets.
fn parse_docket(scan: &DocScan<'_>, start: usize, first_flags: u32) -> Option<(usize, Option<ByteSpan>, Option<i32>)> {
    let (toks, voc, w0) = (&scan.tokens, vocab(), scan.tokens[start].slice(scan.text));
    if matches_ascii_ci(w0, &["case", "cases"]) && toks.get(start + 1).is_some_and(|t| t.kind == TokKind::Word && !t.has(tf::STARTS_UPPER) && !matches_ascii_ci(t.slice(scan.text), &["no", "nos", "number", "c", "t", "f", "of", "for", "in", "the", "and", "on"])) { return None; }
    if matches_ascii_ci(w0, &["case", "cases", "joined", "joint"]) {
        let i = start + 1 + usize::from(matches_ascii_ci(w0, &["joined", "joint"]) && scan.is_word_any(start + 1, &["case", "cases"]));
        if w0.eq_ignore_ascii_case("case") {
            let k = skip_opt_no(scan, i); let has_no_c = k > i;
            if has_no_c && is_num_rng(scan, k, 2, 2, false, false) && is_tight(scan, k + 1, TokKind::Dash) && is_num_rng(scan, k + 2, 4, 5, true, false) { return Some((k + 3, None, None)); }
            if is_num_rng(scan, k, 1, 2, false, false) && is_tight_dot(scan, k + 1) && is_num_rng(scan, k + 2, 3, 3, true, false) {
                let (pre, post) = (scan.para_before(toks[start].start as usize, 120), &scan.text[toks[k + 2].end()..window_end(scan.text, toks[k + 2].end(), 80)]);
                if has_no_c || DocScan::has_versus(pre) || pre.contains("Inter-Am") || pre.contains("IACHR") || post.contains("Inter-Am") || DocScan::has_versus(post) || scan.is_kind(k + 3, TokKind::LParen) { return Some((k + 3, None, None)); }
            }
        }
        if weq(scan, i, "R") && scan.is_num_le(i + 1, 5) && scan.is_kind(i + 2, TokKind::Slash) && scan.is_year(i + 3) { return Some((i + 4 + 2 * usize::from(is_tight(scan, i + 4, TokKind::Dash) && scan.is_num_le(i + 5, 2)), Some(toks[i + 3].span()), parse_year_i32(toks[i + 3].slice(scan.text)))); }
        if let Some(end) = parse_eu_docket_chain(scan, i, true) { return Some((end, None, None)); }
        if scan.is_num_le(i, 4) {
            let (mut q, mut had_list) = (i + 1, false);
            for _ in 0..8 {
                if toks.get(q).is_some_and(|t| matches!(t.kind, TokKind::Dash | TokKind::Amp) && !t.has(tf::SPACE_BEFORE)) && scan.is_num_le(q + 1, 4) {
                    if !had_list && toks[q].kind == TokKind::Dash && toks[q + 1].len == 2 && !scan.is_kind(q + 2, TokKind::Slash) && (50..=99).contains(&toks[q + 1].slice(scan.text).parse::<u32>().unwrap_or(0)) { return Some((q + 2, None, None)); }
                    q += 2; had_list = true;
                } else if (scan.is_kind(q, TokKind::Comma) || scan.is_kind(q, TokKind::Amp) || scan.is_word_any(q, AND_ET_TO)) && scan.is_num_le(q + 1, 4) { q += 2; had_list = true; } else { break; }
            }
            if is_tight(scan, q, TokKind::Slash) && is_num_rng(scan, q + 1, 2, 2, true, false) {
                let mut c = TokCur::new(scan, q + 2);
                c.eat_plural_chain(8, |cc| cc.is_num(4) && is_tight(cc.scan, cc.i + 1, TokKind::Slash) && is_num_rng(cc.scan, cc.i + 2, 2, 2, true, false) && { cc.i += 3; true });
                return Some((c.i, None, None));
            }
        }
    }
    if matches_ascii_ci(w0, &["communication", "communications", "comm"]) {
        let parse_comm_id = |pos: usize| -> Option<(usize, Option<ByteSpan>, Option<i32>)> {
            if !scan.is_num_le(pos, 4) { return None; }
            let q = pos + 1 + 2 * usize::from(is_tight(scan, pos + 1, TokKind::Dash) && scan.is_num_le(pos + 2, 4));
            if scan.is_kind(q, TokKind::Slash) && toks.get(q + 1).is_some_and(|t| t.kind == TokKind::Word && t.len <= 6) && scan.is_kind(q + 2, TokKind::Slash) && scan.is_num_le(q + 3, 4) {
                let (e, yr) = if scan.is_kind(q + 4, TokKind::Slash) && is_yr_2_4(scan, q + 5) { (q + 6, tok_yr(scan, q + 5)) } else { (q + 4, (None, None)) };
                return Some((e, yr.0, yr.1));
            }
            (scan.is_kind(q, TokKind::Slash) && no_nl(scan, q) && is_yr_2_4(scan, q + 1) && no_nl(scan, q + 1)).then(|| { let yr = tok_yr(scan, q + 1); (q + 2, yr.0, yr.1) })
        };
        if let Some((end0, y_sp, y_num)) = parse_comm_id(skip_opt_no(scan, scan.skip_dot(start + 1))) {
            let mut c = TokCur::new(scan, end0);
            c.eat_plural_chain(10, |cc| parse_comm_id(cc.i).is_some_and(|(ne, _, _)| { cc.i = ne; true }));
            return Some((c.i, y_sp, y_num));
        }
    }
    if (start > 0 && toks[start - 1].kind == TokKind::LParen && matches_ascii_ci(w0, &["court", "file"])) || w0.eq_ignore_ascii_case("Record")
        || (w0.eq_ignore_ascii_case("Court") && ((start > 0 && scan.is_word_any(start - 1, &["for", "in", "of", "under", "the", "a"])) || scan.is_word_ci(start + 1, "in")))
        || (matches!(w0, "SC" | "CA" | "HC" | "AD") && scan.is_year(start + 1) && scan.is_kind(start + 2, TokKind::Slash) && is_num_rng(scan, start + 3, 2, 2, false, false))
    { return None; }
    let bad_code = is_month(w0) || (w0.eq_ignore_ascii_case("COMP") && scan.is_kind(start + 1, TokKind::Dot)) || (w0 == "LRC" && scan.is_kind(start + 1, TokKind::Number) && scan.is_kind(start + 2, TokKind::Dash) && scan.is_year(start + 3));
    if first_flags & sflags::DOCKET_CODE != 0 && toks[start].len >= 2 && !bad_code {
        let mut i = close_paren_within(scan, start + 1, 3).map_or(start + 1, |c| c + 1);
        let (mut saw_sep, mut saw_num, mut saw_no_kw, mut yr, mut parts) = (false, false, false, (None, None), 0usize);
        while i < toks.len() && parts < 8 && !toks[i].has(tf::BLANK_LINE_BEFORE) {
            match toks[i].kind {
                TokKind::Slash | TokKind::Dash if !toks[i].has(tf::SPACE_BEFORE) || saw_num => { saw_sep = true; i += 1; }
                TokKind::Dot if !saw_num && !toks[i].has(tf::SPACE_BEFORE) => i += 1,
                TokKind::LParen if saw_num => { if let Some((c, y2)) = scan.matching_close(i).filter(|&c| c == i + 2 && toks[i + 1].kind == TokKind::Word && toks[i + 1].len <= 4).and_then(|c| eat_of_yr(scan, c + 1, false)) { (yr, saw_sep, parts, i) = (y2, true, parts + 1, c); } break; }
                TokKind::Word if toks[i].has(tf::ALL_UPPER) && toks[i].len <= 8 && (saw_sep || (!saw_num && toks[i].len == 1)) => { if saw_num && toks[i].has(tf::SPACE_BEFORE) { break; } parts += 1; i += 1; }
                TokKind::Comma | TokKind::Amp | TokKind::Word if is_list_num_sep(scan, i, saw_num, false) => i += 1,
                TokKind::Word if matches_ascii_ci(toks[i].slice(scan.text), &["no", "nos", "case", "appeal", "appl", "motion", "suit", "application"]) => {
                    saw_no_kw |= matches_ascii_ci(toks[i].slice(scan.text), NO_KW);
                    i = scan.skip_dot(i + 1 + 3 * usize::from(scan.is_kind(i + 1, TokKind::LParen) && scan.is_word_ci(i + 2, "s") && scan.is_kind(i + 3, TokKind::RParen)));
                }
                TokKind::Number if toks[i].len <= 8 => {
                    if let Some((ys, yn)) = scan.tok_year(i) { yr = (Some(ys), yn); }
                    saw_num = true; parts += 1; i += 1 + usize::from(is_tight_upper(scan, i + 1, 1, 3));
                    if let Some((e, y2)) = eat_of_yr(scan, i, false) { (yr, saw_sep, parts, i) = (y2, true, parts + 1, e); break; }
                    if scan.is_kind(i, TokKind::Slash) && (is_yr_or_2(scan, i + 1, false) || (w0 == "VA" && scan.is_num_le(i + 1, 3))) {
                        if let Some((ys, yn)) = scan.tok_year(i + 1) { yr = (Some(ys), yn); }
                        saw_sep = true; parts += 1; i += 2;
                        i += if is_tight(scan, i, TokKind::Slash) && toks.get(i + 1).is_some_and(|t| (t.kind == TokKind::Word && t.has(tf::ALL_UPPER) && t.len <= 4) || (t.kind == TokKind::Number && t.len <= 4)) { 2 } else { usize::from(is_tight_upper(scan, i, 1, 3)) };
                        break;
                    }
                }
                _ => break,
            }
        }
        if !saw_sep && saw_num && w0 == "WP" && scan.is_kind(i, TokKind::LParen) && scan.matching_close(i) == Some(i + 2) && is_upper_range(scan, i + 1, 1, 5) { return Some((i + 3, yr.0, yr.1)); }
        let is_amb2 = matches!(w0, "CC" | "CO" | "UD" | "WA" | "CM" | "VA");
        let short2_ok = !is_amb2 || { let (pre, post) = (scan.para_before(toks[start].start as usize, 120), &scan.text[toks[i.saturating_sub(1)].end()..window_end(scan.text, toks[i.saturating_sub(1)].end(), 80)]); saw_no_kw || DocScan::has_versus(pre) || DocScan::has_versus(post) || contains_any_ascii_ci(pre, &[b"no.", b"court", b"tribunal", b"case ", b"appeal", b"decision"]) || contains_any_ascii_ci(post, &[b"hc", b"court", b"tribunal"]) };
        let unamb = matches!(w0, "CCT" | "EAT" | "UKEAT" | "UKEATS" | "CIV" | "CRI" | "FAM" | "MHRT" | "SSC" | "EMPC" | "LCC" | "SCA" | "CAC" | "CWJC" | "CRRA" | "WPPIL" | "OMP" | "CrlMC" | "CICA" | "CJA" | "HRRT" | "LCRO" | "SSAA" | "CSU" | "CRN" | "LLA" | "ERA" | "PSES" | "NCT" | "SMW") || (is_amb2 && short2_ok) || (w0 == "CV" && start >= 1 && matches_ascii_ci(toks[start - 1].slice(scan.text), &["no", "nos", "."]));
        if short2_ok && saw_sep && saw_num && parts >= 2 && (yr.0.is_some() || parts >= 3 || unamb || (toks[start].len >= 4 && toks[start].has(tf::ALL_UPPER))) { return Some((i, yr.0, yr.1)); }
    }
    if first_flags & sflags::DOCKET_WORD != 0 {
        let (mut i, mut words, mut has_core) = (start, 0usize, false);
        while i < toks.len() && words < 8 && !(i > start && toks[i].has(tf::BLANK_LINE_BEFORE) && !scan.is_word_any(i, NO_KW)) {
            let t = toks[i];
            if t.kind == TokKind::Word {
                let tw = t.slice(scan.text);
                if matches_ascii_ci(tw, NO_NUM_KW) || (voc.first_info(tw).map_or(0, |x| x.flags) & (sflags::DOCKET_WORD | sflags::DOCKET_CODE) == 0 && !matches_ascii_ci(tw, &["of", "for", "to", "in", "the", "and", "civ", "app", "crim", "crl", "cr", "ref", "leave", "dossier", "appeals", "references", "inquiry", "adoption"])) { break; }
                has_core |= matches_ascii_ci(tw, &["appeal", "appeals", "app", "application", "petition", "suit", "cause", "case", "reference", "references", "ref", "matter", "claim", "action", "file", "dossier", "docket", "revision", "review", "trial", "session", "sessions", "communication", "communications", "complaint", "motion", "execution", "inquiry", "adoption", "proceeding", "proceedings", "rule", "opinion", "miscellaneous", "misc"]);
                words += 1; i = skip_tight_dot(scan, i + 1); i += usize::from(is_tight(scan, i, TokKind::Slash) && scan.is_cap(i + 1));
            } else if let Some(c) = (t.kind == TokKind::LParen).then(|| scan.close_within(i, 3).filter(|_| !scan.is_year(i + 1))).flatten() { i = c + 1; } else { break; }
        }
        if !has_core || i >= toks.len() || (w0.eq_ignore_ascii_case("review") && scan.is_word_ci(start + 1, "cycle")) || (words == 1 && matches_ascii_ci(w0, &["session", "sessions"]) && !scan.is_word_any(i, NO_KW)) || (toks[i].kind == TokKind::Colon && scan.is_num_le(i + 1, 2) && scan.is_kind(i + 2, TokKind::Slash) && scan.is_num_le(i + 3, 2) && scan.is_kind(i + 4, TokKind::Slash) && scan.is_year(i + 5)) { return None; }
        let mut c = TokCur::new(scan, i);
        let explicit_no = if c.eat_no_prefix() { c.i = skip_dot_colon(scan, c.i); true } else if toks[i].kind == TokKind::OtherPunct && toks[i].slice(scan.text) == "#" { c.i += 1; true } else { false };
        i = c.i;
        if i >= toks.len() || toks[i].has(tf::NEWLINE_BEFORE) { return None; }
        let (id_start_i, mut num_seen, mut saw_non_yr, mut saw_slash_yy, mut yr, mut steps) = (i, false, false, false, (None, None), 0usize);
        while i < toks.len() && steps < 18 && !toks[i].has(tf::NEWLINE_BEFORE) {
            steps += 1;
            match toks[i].kind {
                TokKind::Number => {
                    let cont = toks.get(i + 1).is_some_and(|t| (t.kind == TokKind::Slash && !t.has(tf::SPACE_BEFORE)) || (t.slice(scan.text).eq_ignore_ascii_case("of") && toks.get(i + 2).is_some_and(|y| y.has(tf::IS_YEAR) || (explicit_no && y.kind == TokKind::Number && y.len == 2))));
                    if toks[i].has(tf::IS_YEAR) && num_seen && !cont { yr = tok_yr(scan, i); i += 1; break; }
                    saw_non_yr |= !toks[i].has(tf::IS_YEAR);
                    saw_slash_yy |= num_seen && toks[i].len == 2 && i > id_start_i && toks[i - 1].kind == TokKind::Slash;
                    num_seen = true; i += 1 + usize::from(is_tight_upper(scan, i + 1, 1, 4));
                    i += 3 * usize::from(scan.is_kind(i, TokKind::LParen) && scan.matching_close(i) == Some(i + 2) && toks[i + 1].kind == TokKind::Word && toks[i + 1].len <= 4 && (toks[i + 1].has(tf::STARTS_UPPER) || toks[i + 1].len == 1));
                    if let Some((e, y2)) = eat_of_yr(scan, i, explicit_no) { (yr, i) = (y2, e); break; }
                }
                TokKind::Comma | TokKind::Amp | TokKind::Word if is_list_num_sep(scan, i, num_seen, true) => i += 1,
                TokKind::Slash | TokKind::Dash if !toks[i].has(tf::SPACE_BEFORE) || num_seen => i += 1,
                TokKind::Colon if (explicit_no || !w0.eq_ignore_ascii_case("review")) && (!toks[i].has(tf::SPACE_BEFORE) || num_seen) => i += 1,
                TokKind::Word if toks[i].len <= 6 && toks[i].has(tf::ALL_UPPER) && !is_month(toks[i].slice(scan.text)) && (!num_seen || !toks[i].has(tf::SPACE_BEFORE)) => i += 1 + usize::from(!num_seen && is_tight_dot(scan, i + 1)),
                _ => break,
            }
        }
        while i > start + 1 && matches!(toks[i - 1].kind, TokKind::Dash | TokKind::Comma | TokKind::Colon | TokKind::Slash) { i -= 1; }
        let ok = num_seen && ((yr.0.is_some() && (saw_non_yr || explicit_no))
            || (words == 1 && saw_slash_yy && matches_ascii_ci(w0, &["app", "application", "case", "communication", "communications"]) && is_num_rng(scan, id_start_i, 3, 6, false, false) && !toks[id_start_i].has(tf::IS_YEAR))
            || (explicit_no && words >= 2 && !matches_ascii_ci(w0, &["reference", "case", "file", "record", "court", "order"]))
            || (explicit_no && words >= 2 && steps >= 4 && matches_ascii_ci(w0, &["court", "file", "docket"]) && toks[start..i].iter().any(|t| t.kind == TokKind::Dash))
            || (explicit_no && steps >= 5 && !w0.eq_ignore_ascii_case("Reference")));
        if ok { return Some((i, yr.0, yr.1)); }
    }
    None
}
