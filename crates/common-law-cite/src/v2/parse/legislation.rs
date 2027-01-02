//! Token-level legislation parser: titled statutes (with/without year), numbered acts (Arabic/Roman),
//! codes, series/chapter, Cap., subsidiary, EU, treaties, UN/international instruments, parliamentary debates.

use crate::model::{Authority, PinpointKind};
use crate::text::{contains_any_ascii_ci, contains_ascii_ci, ends_ascii_ci, in_word_list, matches_ascii_ci, starts_ascii_ci};
use crate::v2::ir::{ByteSpan, CiteKind, LegCite, ParsedCite, RefCite, SecCite};
use crate::v2::lex::{tok_flags as tf, DocScan, TokKind};
use crate::v2::parse::cur::{
    close_le, close_paren_within, eat_dotted, eat_wrapped_year, is_tight, is_tight_dot,
    is_upper_range, match_pat, no_bl as not_blank, no_nl as is_same_line, push_pinned, push_styled,
    scan_prov_id, skip_tight_dot, tok_eq_any, IdScanSpec, Pat, TokCur, ED_KW, MONARCH_ABBREVS,
    NO_KW, NO_NUM_KW, REV_KW, SUPP_KW,
};
use crate::v2::parse::{may_match_cs_surface, parse_year_i32, JurMask, ParseOutput};
use crate::v2::vocab::{is_month, sflags, vocab};
use crate::Options;

const PH_UNIQ_PREFIXES: &[&str] = &[
    "republic act", "republic acts", "commonwealth act", "commonwealth acts", "presidential decree", "presidential decrees", "batas pambansa", "batasang pambansa", "rep. act", "rep act",
];
const EXEC_SERIES_PREFIXES: &[&str] = &[
    "executive order", "executive orders", "exec. order", "administrative order", "administrative orders", "department order", "department orders", "memorandum circular", "memorandum circulars",
    "bsp circular", "public act", "public acts", "private act", "private acts", "local act", "local acts", "central bank circular", "dole labor advisory",
];
const ORDER_BOARD_PREFIXES: &[&str] = &[
    "general order", "general orders", "standing order", "standing orders", "board resolution", "board resolutions",
];
#[inline] fn is_ph_series_prefix(pfx: &str) -> bool { matches_ascii_ci(pfx, PH_UNIQ_PREFIXES) || matches_ascii_ci(pfx, EXEC_SERIES_PREFIXES) }
#[inline] fn is_dated_series_prefix(pfx: &str) -> bool { is_ph_series_prefix(pfx) || matches_ascii_ci(pfx, ORDER_BOARD_PREFIXES) }
#[inline] fn is_any_series_prefix(pfx: &str) -> bool { is_dated_series_prefix(pfx) || pfx.eq_ignore_ascii_case("ilo recommendation") }

const EXTRA_NUM_NOUNS: &[&str] = &[
    "circular", "resolutions", "res", "memorandum", "advisory", "notification", "notice", "direction", "resolution", "recommendation", "decision",
];
const CORE_ENACT_NOUNS: &[&str] = &[
    "act", "acts", "order", "decree", "law", "laws", "proclamation", "ordinance", "regulation", "regulations", "enactment", "protocol",
];
const EXTRA_ENACT_NOUNS: &[&str] = &["directive", "rule", "rules", "convention", "covenant", "treaty"];
#[inline] fn is_leg_num_noun(w: &str) -> bool { matches_ascii_ci(w, EXTRA_NUM_NOUNS) || w.eq_ignore_ascii_case("edict") || matches_ascii_ci(w, CORE_ENACT_NOUNS) }
const PROCLAM_EDICT: &[&str] = &["proclamation", "decree", "edict"];
const JUR_FALLBACK: &[&str] = &["Scotland", "Wales", "Northern Ireland", "Ireland", "England", "UK", "Cth", "NZ", "SA", "WA", "NSW", "Vic", "Qld", "Tas", "ACT", "NT", "Can", "Alta", "Sask", "Man", "Ont", "BC", "Que", "NS", "NB", "Nfld", "PEI", "New Zealand", "Australia", "Canada", "Singapore", "Malaysia", "India", "Hong Kong", "South Africa", "United Kingdom", "Imp", "Austl", "Aust", "PNG", "Fiji"];
const SERIES_KW: &[&str] = &["series", "s"];
const CHAP_KW: &[&str] = &["c", "ch", "chap", "chapitre", "chapter"];
const NO_BLG_KW: &[&str] = &["no", "nos", "number", "blg", "bil"];
const EU_TAGS: &[&str] = &["EU", "EC", "EEC", "Euratom", "CE", "UE"];
const RES_KW: &[&str] = &["res", "resolution"];
const DEB_KW: &[&str] = &["deb", "debate", "debates"];
const OF_THE_EU: &[&str] = &["of", "the", "european", "union", "communities", "community", "ec", "eu"];
const FOREIGN_GAZ_SERIES: &[&str] = &["bgbl", "staatsblad", "jorf", "boe", "b.o.e", "journal of laws", "official gazette", "uradni list", "sl list", "sl. list", "moniteur belge", "rps", "dao"];
const COUNTRY_POSSESSIVES: &[&str] = &[
    "EU", "European Union", "UN", "United Nations", "ILO", "Commonwealth", "Parliament", "International Labour Organisation", "International Labour Organization", "Britain", "Great Britain", "United States", "America", "France", "Germany", "Peru",
    "Japan", "China", "Russia", "Spain", "Italy", "Sweden", "Norway", "Denmark", "Finland", "Netherlands", "Holland", "Belgium", "Switzerland", "Austria", "Brazil", "Mexico", "Argentina", "Chile", "Colombia", "Nigeria", "Kenya", "Ghana", "Uganda",
    "Tanzania", "Pakistan", "Bangladesh", "Sri Lanka", "Jamaica", "Trinidad", "Barbados", "Fiji", "Samoa", "Israel", "Turkey", "Egypt", "Korea", "Taiwan", "Thailand", "Vietnam", "Indonesia", "Philippines", "Cyprus", "Malta", "Greece", "Poland", "Hungary", "Romania", "Ukraine",
];
const WALK_STOP_NOUNS: &[&str] = &[
    "Section", "Sections", "Article", "Part", "Division", "Div", "Pt", "Schedule", "Sched", "Rule", "Clause", "Item", "Paragraph", "Para", "Paras", "Order", "Regulation", "Chapter", "Matter", "Academy", "School", "Faculty", "University", "Institute", "Tribunal",
    "Conference", "Study", "Union", "Community", "Journal", "Review", "College", "Center", "Centre", "Society", "Association", "Foundation", "Department", "Ministry", "Committee", "Claimant", "Defendant", "Appellant", "Respondent", "Petitioner", "Applicant",
    "Analysis", "Critique", "Overview", "Appraisal", "Evaluation", "Impact", "Role", "Effect", "Effects", "Scope", "Comparison", "Introduction", "History", "Evolution", "Examination", "Discussion",
];
const GENERIC_YEARLESS_TITLES: &[&str] = &[
    "The Act", "This Act", "That Act", "An Act", "Said Act", "Such Act", "New Act", "Old Act", "Public Act", "Private Act", "Local Act", "Federal Act", "State Act", "Foreign Act", "Criminal Act", "Unlawful Act", "Wrongful Act", "Illegal Act", "Prior Act", "Original Act",
    "Principal Act", "Amending Act", "Enabling Act", "Parent Act", "Former Act", "Present Act", "Common Law", "Civil Law", "Criminal Law", "Natural Law", "Case Law", "International Law", "Domestic Law", "Public Law", "Private Law", "Administrative Law", "Constitutional Law",
    "Family Law", "Contract Law", "Tort Law", "Property Law", "Labour Law", "Labor Law", "Company Law", "Corporate Law", "Tax Law", "Environmental Law", "Human Rights Law", "Court Order", "Final Order", "Interim Order", "Consent Order", "General Order", "General Rule", "Golden Rule",
    "General Rules", "Local Rules", "Federal Rules", "Civil Action", "Federal Statute", "State Statute", "English Statute", "Foreign Statute", "Imperial Statute", "Colonial Statute", "British Statute", "State Constitution", "Code of Practice", "Practice Code", "Tax Code", "Existing Act",
    "Relevant Act", "Applicable Act", "Proposed Bill", "Draft Bill", "Martial Law", "Royal Charter", "Code of Conduct", "Customary International Law",
    "International Economic Law", "International Humanitarian Law", "International Human Rights Law", "Public International Law", "Private International Law", "International Criminal Law", "International Environmental Law", "Economic Law", "Humanitarian Law", "International Order",
    "Economic Order", "Tax Treaty",
];

type YearSpan = (ByteSpan, Option<i32>);
type OptYr = (Option<ByteSpan>, Option<i32>);

#[derive(Clone, Copy)]
struct SiblingSpec { y_sp: Option<ByteSpan>, y_num: Option<i32>, auth: Authority, reason: &'static str, slash_mode: bool, bill_mode: bool }

#[inline]
fn is_roman_numeral(s: &str) -> bool { crate::text::is_roman_ascii(s, 7) && s.bytes().all(|b| matches!(b, b'I' | b'V' | b'X' | b'L' | b'C')) }

#[inline]
pub(crate) fn leg_authority(noun: &str) -> Authority {
    if matches_ascii_ci(noun, &["regulation", "regulations", "order", "orders", "decree", "proclamation", "peraturan", "kaedah"]) { Authority::Regulation }
    else if matches_ascii_ci(noun, &["rule", "rules", "by-laws", "bye-laws"]) { Authority::CourtRule }
    else if matches_ascii_ci(noun, &["constitution", "charter", "charte"]) { Authority::Constitution }
    else if matches_ascii_ci(noun, &["treaty", "convention", "conventions", "protocol", "protocols", "covenant", "accord", "agreement", "declaration"]) { Authority::Treaty }
    else if matches_ascii_ci(noun, &["bill"]) { Authority::Bill } else { Authority::Statute }
}

#[inline(always)] fn is_enact_noun(w: &str) -> bool { matches_ascii_ci(w, &["resolution", "recommendation", "decision"]) || matches_ascii_ci(w, CORE_ENACT_NOUNS) || matches_ascii_ci(w, EXTRA_ENACT_NOUNS) }
#[inline(always)] fn is_us_code_ser(s: &str, with_cfr: bool) -> bool { s.contains("U.S.C") || matches_ascii_ci(s, &["USC", "USCA", "USCS"]) || (with_cfr && (s.contains("C.F.R") || s.eq_ignore_ascii_case("CFR"))) }
#[inline(always)] fn is_leg_noun(scan: &DocScan<'_>, i: usize) -> bool { scan.tokens.get(i).is_some_and(|t| t.kind == TokKind::Word && vocab().first_info(t.slice(scan.text)).is_some_and(|f| f.flags & sflags::LEG_NOUN != 0)) }
#[inline]
fn prev_dotted_series(scan: &DocScan<'_>, back: usize, letters: &[&str]) -> Option<(usize, ByteSpan)> {
    let n = letters.len() * 2;
    (back >= n && is_same_line(scan, back - n + 1) && letters.iter().enumerate().all(|(k, &w)| tok_word_eq(scan, back - n + k * 2, w) && scan.is_kind(back - n + k * 2 + 1, TokKind::Dot)))
        .then(|| (scan.tokens[back - n].start as usize, scan.tok_span(back - n, back)))
}
#[inline(always)] fn eat_item_pos(scan: &DocScan<'_>, k: usize) -> usize {
    if scan.is_kind(k, TokKind::Comma) && scan.is_word_any(k + 1, &["item", "pos"]) && scan.is_kind(k + 2, TokKind::Number) { k + 3 } else { k }
}
#[inline(always)] fn emit_numbered_leg(scan: &DocScan<'_>, out: &mut ParseOutput, (ts, ci, end_tok): (usize, usize, usize), (num_sp, yr, auth): (ByteSpan, OptYr, Authority), (is_bare_style, pfx_ok_styled, reason): (bool, bool, &'static str)) {
    let (full, pfx) = (scan.tok_span(ts, end_tok), &scan.text[scan.tokens[ts].start as usize..scan.tokens[ci].end()]);
    if ts < ci && matches_ascii_ci(pfx, PH_UNIQ_PREFIXES) { push_leg(out, full, cs_c(scan.tok_span(ts, ci + 1), yr.0, Some(num_sp), None, Authority::Statute), yr.1, "ph_statute_grammar"); }
    else if is_bare_style { push_leg(out, full, LegCite::Titled { year: None, jur_paren: None, authority: auth }, None, reason); }
    else if ts < ci && pfx_ok_styled { push_styled(out, scan.tok_span(scan.skip_comma(ci + 1), end_tok), full, Some(scan.tok_span(ts, ci + 1)), CiteKind::Leg(num_c(num_sp, yr.0, auth)), yr.1, reason); }
    else { push_leg(out, full, num_c(num_sp, yr.0, auth), yr.1, reason); }
}
#[inline(always)] fn push_leg(out: &mut ParseOutput, span: ByteSpan, kind: LegCite, y_num: Option<i32>, reason: &'static str) { out.cites.push(ParsedCite::new(span, CiteKind::Leg(kind), y_num, reason)); }
#[inline(always)] fn sub_c(series: ByteSpan, number: ByteSpan, year: Option<ByteSpan>, authority: Authority) -> LegCite { LegCite::Subsidiary { series, number, year, authority } }
#[inline(always)] fn num_c(number: ByteSpan, year: Option<ByteSpan>, authority: Authority) -> LegCite { LegCite::Numbered { number, year, authority } }
#[inline(always)] fn cs_c(series: ByteSpan, year: Option<ByteSpan>, chapter: Option<ByteSpan>, schedule: Option<ByteSpan>, authority: Authority) -> LegCite { LegCite::ChapterSeries { series, year, chapter, schedule, authority } }
#[inline(always)] fn leg_code_auth(s: &str) -> Authority { if s.contains("C.F.R") || s.eq_ignore_ascii_case("CFR") { Authority::Regulation } else { Authority::Statute } }
#[inline(always)] fn push_sub(out: &mut ParseOutput, span: ByteSpan, s_n: (ByteSpan, ByteSpan), yr: (Option<ByteSpan>, Option<i32>), authority: Authority, reason: &'static str) { push_leg(out, span, sub_c(s_n.0, s_n.1, yr.0, authority), yr.1, reason); }
#[inline(always)] fn push_bill(out: &mut ParseOutput, span: ByteSpan, bill: ByteSpan, yr: (Option<ByteSpan>, Option<i32>), reason: &'static str) { push_leg(out, span, LegCite::Bill { bill, session: None, year: yr.0 }, yr.1, reason); }
#[inline(always)] fn opt_yr(yr: Option<YearSpan>) -> (Option<ByteSpan>, Option<i32>) { yr.map_or((None, None), |(s, n)| (Some(s), n)) }
#[inline(always)] fn sub_authority_for_label(label: &str) -> Authority {
    if matches_ascii_ci(label.trim_end_matches('.'), &[
        "general assembly resolution", "general comment", "un", "unga", "fccc", "unhcr", "icc-asp", "wt", "cab",
        "gg", "government gazette", "extraordinary gazette", "gazette extraordinary", "official gazette",
        "rev rul", "rev. rul", "rev proc", "rev. proc", "circular", "notification", "resolution", "proclamation",
    ]) { Authority::GovernmentDocument } else { Authority::Regulation }
}
#[inline(always)] fn emit_sub_at(scan: &DocScan<'_>, out: &mut ParseOutput, ci: usize, ser_end: usize, label: &str) -> Option<(usize, ByteSpan, Option<ByteSpan>, Option<i32>)> {
    let (e, num_sp, ys, yn) = parse_subsidiary_tail(scan, ser_end, label)?;
    push_sub(out, scan.tok_span(ci, e), (scan.tok_span(ci, ser_end), num_sp), (ys, yn), sub_authority_for_label(label), "commonwealth_subsidiary_grammar");
    Some((e, num_sp, ys, yn))
}
#[inline(always)] fn try_ch_at(scan: &DocScan<'_>, i: usize, kws: &[&str]) -> Option<(usize, ByteSpan)> { scan.is_word_any(i, kws).then(|| parse_chapter_id(scan, scan.skip_dot(i + 1))).flatten() }
#[inline(always)] fn try_double_c_ch(scan: &DocScan<'_>, i: usize, kws: &[&str]) -> Option<(usize, ByteSpan)> {
    if !scan.is_word_any(i, kws) { return None; }
    if tok_word_eq(scan, i, "C")
        && ((is_tight_dot(scan, i + 1)
            && scan.tokens.get(i + 2).is_some_and(|t| !t.has(tf::SPACE_BEFORE) && t.kind == TokKind::Word && t.has(tf::ALL_UPPER))
            && is_tight_dot(scan, i + 3))
            || scan.tokens.get(i + 1).is_some_and(|t| !t.has(tf::SPACE_BEFORE) && t.kind == TokKind::Number))
    { return None; }
    let mut p = scan.skip_dot(i + 1);
    if tok_word_eq(scan, p, "c") && !scan.is_kind(p + 1, TokKind::Dash) { p = scan.skip_dot(p + 1); }
    parse_chapter_id(scan, p)
}
#[inline(always)] fn skip_punct_dots(scan: &DocScan<'_>, mut p: usize) -> usize { while scan.tokens.get(p).is_some_and(|t| matches!(t.kind, TokKind::Dot | TokKind::OtherPunct)) { p += 1; } p }
#[inline(always)] fn is_roman_tok(scan: &DocScan<'_>, i: usize) -> bool { scan.tokens.get(i).is_some_and(|t| t.kind == TokKind::Word && is_roman_numeral(t.slice(scan.text))) }
#[inline(always)] fn trim_em_dash(scan: &DocScan<'_>, start: usize, end: usize) -> usize { scan.tokens[start..end].iter().position(|t| t.kind == TokKind::Dash && t.slice(scan.text) == "\u{2014}").map_or(end, |r| start + r) }
#[inline(always)] fn parse_sec_sym_code(scan: &DocScan<'_>, sp: usize) -> Option<(usize, ByteSpan)> {
    if !scan.is_kind(sp, TokKind::Section) { return None; }
    let plural = scan.is_kind(sp + 1, TokKind::Section);
    parse_code_section_number(scan, sp + 1 + usize::from(plural), plural, false)
}
#[inline(always)] fn tok_word_eq(scan: &DocScan<'_>, i: usize, w: &str) -> bool { scan.tokens.get(i).is_some_and(|t| t.kind == TokKind::Word && t.slice(scan.text) == w) }
#[inline(always)] fn is_tight_word(scan: &DocScan<'_>, i: usize, w: &str) -> bool { scan.tokens.get(i).is_some_and(|t| !t.has(tf::SPACE_BEFORE) && t.kind == TokKind::Word && t.slice(scan.text) == w) }
#[inline(always)] fn is_tight_num_le(scan: &DocScan<'_>, i: usize, max_len: u16) -> bool { scan.tokens.get(i).is_some_and(|t| t.kind == TokKind::Number && !t.has(tf::SPACE_BEFORE) && t.len <= max_len) }
#[inline(always)] fn skip_no_opt(scan: &DocScan<'_>, i: usize, labels: &[&str]) -> usize { scan.skip_label_dot(i, labels).unwrap_or(i) }
#[inline(always)] fn eat_paren_year(scan: &DocScan<'_>, i: usize) -> Option<(usize, ByteSpan, Option<i32>)> { eat_wrapped_year(scan, i, TokKind::LParen, TokKind::RParen) }
#[inline(always)] fn eat_opt_paren_year(scan: &DocScan<'_>, i: usize) -> (usize, Option<ByteSpan>, Option<i32>) { eat_paren_year(scan, i).map_or((i, None, None), |(e, s, n)| (e, Some(s), n)) }
#[inline(always)] fn eat_dotted_req(scan: &DocScan<'_>, i: usize, letters: &[u8], tight: bool) -> Option<usize> { eat_dotted(scan, i, letters, tight, true, true) }

const BAD_PRE_KW: &[&str] = &[
    "case", "suit", "appeal", "petition", "application", "cause", "causes", "misc", "writ", "revision", "motion", "judgment", "judgement",
    "communication", "file", "docket", "matter", "summons", "divorce", "proceedings", "proceeding", "direction", "distraint", "plan", "unit",
    "practice", "matrimonial", "civil", "criminal", "record", "linked", "bill", "rule", "para", "paragraph", "section", "sec", "s", "ss",
    "article", "art", "item", "page", "vol", "part", "schedule", "chapter", "day", "month", "clause", "ordinance", "decree", "law", "laws",
    "order", "proclamation", "regulation", "regulations", "resolution", "circular", "notice", "notification", "gn", "ln", "si", "sr", "sro",
    "gg", "so", "sl", "stb", "cran", "crp", "crl", "civ", "cri", "crim", "app", "wp", "slp", "ca", "sa", "fa", "cr", "cpla",
    "award", "awards", "arbitral", "arbitration", "paper", "sessional", "referral", "scheme",
    "digest", "gazette", "bulletin", "report", "monitor", "alert",
];
const PROSE_PRE_KW: &[&str] = &[
    "in", "on", "by", "for", "since", "from", "to", "until", "after", "before", "during", "as", "out", "end", "start", "rest", "first",
    "second", "third", "fourth", "half", "quarter", "million", "billion", "thousand", "percent", "cases", "pages", "sections", "articles",
    "paragraphs", "items", "years", "months", "days", "weeks", "members", "votes", "seats", "states", "countries", "people", "persons", "men", "women",
];

struct RulePin { core_sp: ByteSpan, full_start: usize, style: Option<ByteSpan>, pcs_start: usize, pin_kind: PinpointKind, first_pin: ByteSpan, sec_end: usize, allow_comma: bool, max_extra: usize, reject_year: bool }

#[inline] fn eat_series_year_tail(scan: &DocScan<'_>, i: usize) -> Option<(usize, ByteSpan, Option<i32>)> {
    let mut c = TokCur::new(scan, i);
    c.eat_comma();
    if !c.eat_any_ci(SERIES_KW) { return None; }
    c.eat_dot(); c.eat_ci("of");
    let (y_span, y_num) = scan.tok_year(c.i)?;
    Some((c.i + 1, y_span, y_num))
}
#[inline] fn eat_rev_ed(scan: &DocScan<'_>, i: usize) -> Option<(usize, Option<YearSpan>)> {
    let (mut c, lead_yr) = (TokCur::new(scan, i), scan.tok_year(i));
    if lead_yr.is_some() { c.i += 1; }
    if !is_same_line(scan, c.i) || !c.eat_any_ci(REV_KW) { return None; }
    c.eat_dot();
    if !c.eat_any_ci(ED_KW) { return None; }
    c.eat_dot();
    let yr = lead_yr.or_else(|| scan.tok_year(c.i))?;
    Some((c.i + usize::from(lead_yr.is_none()), Some(yr)))
}
#[inline] fn eat_comma_pg(scan: &DocScan<'_>, i: usize) -> usize {
    if !scan.is_kind(i, TokKind::Comma) { return i; }
    let p = skip_no_opt(scan, i + 1, &["p", "pp"]);
    if scan.is_num_le(p, 6) { p + 1 } else { i }
}
#[inline] fn scan_to_pred(scan: &DocScan<'_>, start: usize, max_end: usize, mut stop: impl FnMut(usize) -> bool) -> usize {
    let mut k = start;
    while k < scan.tokens.len() && k < max_end && !scan.tokens[k].has(tf::BLANK_LINE_BEFORE) && !stop(k) { k += 1; }
    k
}
#[inline] fn emit_oic(scan: &DocScan<'_>, out: &mut ParseOutput, ci: usize, p: usize) -> Option<usize> {
    let (sep, n2) = (scan.tokens.get(p + 1)?, scan.tokens.get(p + 2)?);
    if !is_same_line(scan, p) || !scan.is_num_le(p, 5) || sep.has(tf::SPACE_BEFORE) || !matches!(sep.kind, TokKind::Dash | TokKind::Slash) || n2.has(tf::SPACE_BEFORE) || n2.kind != TokKind::Number || !(2..=4).contains(&n2.len) { return None; }
    let yr = opt_yr(scan.tok_year(p).or_else(|| scan.tok_year(p + 2)));
    push_sub(out, scan.tok_span(ci, p + 3), (scan.tok_span(ci, p), scan.tok_span(p, p + 3)), yr, Authority::Regulation, "ca_statute_grammar");
    Some(p + 3)
}
#[inline] fn try_dotted_or_plain(scan: &DocScan<'_>, i: usize, plain: &str, letters: &[u8]) -> Option<usize> {
    tok_word_eq(scan, i, plain).then_some(i + 1).or_else(|| eat_dotted_req(scan, i, letters, false))
}

/// Unified jurisdiction parenthetical text check (`jur_paren_codes`, `identity`, dot-stripped stack buffer).
fn is_jur_paren_any(inner: &str, with_fallback: bool) -> bool {
    let check = |s: &str| in_word_list("jur_paren_codes", s) || crate::v2::identity::is_jur_paren_text(s);
    if check(inner.trim_end_matches('.')) { return true; }
    if !with_fallback { return false; }
    let mut buf = [0u8; 32];
    let nodot = crate::v2::link::norm::strip_dots_buf(inner, &mut buf, false).trim();
    check(nodot) || matches_ascii_ci(nodot, JUR_FALLBACK)
}

/// First-byte-dispatched stopword table for `walk_title_back`.
#[inline]
fn is_walk_title_stop(w: &str) -> bool {
    let Some(&b0) = w.as_bytes().first() else { return false };
    match b0 | 0x20 {
        b'a' => matches_ascii_ci(w, &["accord", "all", "also", "although", "and", "another", "any", "application", "applying", "article", "articles", "as", "at"]),
        b'b' => matches_ascii_ci(w, &["because", "beneath", "both", "breach", "but", "by"]),
        b'c' => matches_ascii_ci(w, &["certain", "cf", "chapter", "citing", "clause", "clauses", "compare", "compliance", "concerning", "contra", "current"]),
        b'd' => matches_ascii_ci(w, &["despite", "div", "division"]),
        b'e' => matches_ascii_ci(w, &["each", "eight", "either", "every", "except"]),
        b'f' => matches_ascii_ci(w, &["file", "five", "following", "for", "former", "four", "from"]),
        b'h' => matches_ascii_ci(w, &["her", "his", "however"]),
        b'i' => matches_ascii_ci(w, &["ibid", "id", "if", "implementation", "in", "including", "infra", "item", "its"]),
        b'm' => matches_ascii_ci(w, &["many", "my"]),
        b'n' => matches_ascii_ci(w, &["neither", "nine", "no", "nor", "notwithstanding"]),
        b'o' => matches_ascii_ci(w, &["of", "on", "or", "other", "our"]),
        b'p' => matches_ascii_ci(w, &["para", "paragraph", "paras", "part", "parts", "preamble", "present", "prior", "provided", "pt", "pursuant"]),
        b'r' => matches_ascii_ci(w, &["regarding", "regulation", "regulations", "respecting", "rule", "rules"]),
        b's' => matches_ascii_ci(w, &["said", "schedule", "schedules", "section", "sections", "see", "seven", "several", "since", "six", "some", "subsection", "such", "supra"]),
        b't' => matches_ascii_ci(w, &["ten", "that", "the", "their", "therefore", "these", "this", "those", "three", "thus", "to", "two"]),
        b'u' => matches_ascii_ci(w, &["under", "unless", "until", "using"]),
        b'v' => matches_ascii_ci(w, &["various", "violation", "voir"]),
        b'w' => matches_ascii_ci(w, &["what", "when", "where", "whereas", "whether", "which", "while", "who", "whom", "whose", "with"]),
        _ => matches_ascii_ci(w, &["quoting", "yet", "your"]),
    }
}

/// Walk backward from a legislation noun token to collect its capitalized title.
fn walk_title_back(scan: &DocScan<'_>, noun_idx: usize) -> usize {
    const WALK_LEAD_PREPS: &[&str] = &["Against", "Between", "Within", "Without", "During", "Through", "Throughout", "Beyond", "Toward", "Towards", "Among", "Above", "Below", "Across", "Along", "Around", "Before", "After", "Upon", "Into", "Onto", "Over", "About"];
    const WALK_BOUNDARY_NOUNS: &[&str] = &["Act", "Acts", "Code", "Constitution", "Convention", "Treaty", "Charter", "Ordinance", "Regulation", "Regulations", "Directive", "Statute", "Rules", "Order", "Bill"];
    const LAW_BAD_START: &[&str] = &["Ministry", "Department", "Faculty", "School", "Professor", "Institute", "Council", "Commission", "Society", "Association", "Journal", "Review", "Tribunal", "Court", "Committee", "Board", "Panel", "Agency", "Bureau", "Centre", "Center", "Organization", "Organisation", "Union", "Parliament", "Assembly", "House", "Chamber", "Office", "Foundation", "Authority", "Bachelor", "Master", "Doctor", "Degree", "Reply", "Points", "Submissions", "Memorandum", "Statement", "Pleading"];
    let (toks, mut start, mut cur, mut words) = (&scan.tokens, noun_idx, noun_idx, 0usize);
    while cur > 0 && words < 16 && !toks[cur].has(tf::BLANK_LINE_BEFORE) {
        let prev = toks[cur - 1];
        match prev.kind {
            TokKind::Word => {
                if !prev.has(tf::SPACE_BEFORE) && cur >= 2 && toks[cur - 2].kind == TokKind::Number { break; }
                let w = prev.slice(scan.text);
                let hyphen_pfx = toks[cur].kind == TokKind::Dash && !toks[cur].has(tf::SPACE_BEFORE);
                if prev.has(tf::STARTS_UPPER) {
                    if is_walk_title_stop(w) && !hyphen_pfx {
                        let ok = prev.has(tf::ALL_UPPER) && cur < noun_idx && cur >= 2 && matches_ascii_ci(w, &["of", "the", "and", "for", "on", "in", "to", "at", "by", "with", "from"])
                            && toks[cur - 2].kind == TokKind::Word && toks[cur - 2].has(tf::ALL_UPPER) && !crate::v2::parse::cur::is_english_aux(toks[cur - 2].slice(scan.text)) && !matches_ascii_ci(toks[cur - 2].slice(scan.text), &[
                                "section", "sections", "article", "articles", "part", "schedule", "rule", "order", "in", "of", "the", "under", "pursuant", "matter", "no", "nos",
                                "how", "why", "what", "when", "where", "not", "whether",
                            ]);
                        if !ok { break; }
                    } else if !hyphen_pfx && ((WALK_LEAD_PREPS.contains(&w) && (cur < 2 || !toks[cur - 2].has(tf::STARTS_UPPER)))
                        || (start < noun_idx && cur < start && WALK_BOUNDARY_NOUNS.contains(&w)))
                    { break; }
                    else { start = cur - 1; }
                } else if matches!(w, "of" | "in" | "for" | "from" | "on") && cur < noun_idx {
                    if !cur.checked_sub(2).and_then(|k| toks.get(k)).is_some_and(|bp| {
                        let bw = bp.slice(scan.text);
                        bp.kind == TokKind::Word && bp.has(tf::STARTS_UPPER) && bp.len >= 2 && !(!bp.has(tf::SPACE_BEFORE) && cur >= 3 && toks[cur - 3].kind == TokKind::Number) && !is_roman_numeral(bw) && !matches_ascii_ci(bw, WALK_STOP_NOUNS)
                    }) { break; }
                } else if w == "the" { if !(cur >= 2 && scan.is_word_any(cur - 2, &["of", "for", "on", "to", "in", "against", "concerning"])) { break; } }
                else if !(in_word_list("title_connectors", w) || matches!(w, "and" | "de" | "la" | "du" | "des" | "et" | "sur")) { break; }
                cur -= 1; words += 1;
            }
            TokKind::Comma if cur >= 2 && scan.is_cap(cur - 2) && scan.is_cap(cur) && !matches!(toks[cur - 2].slice(scan.text), "Section" | "Article" | "Part" | "Division" | "Schedule" | "See" | "In" | "Under" | "Australia" | "Canada" | "England" | "Wales" | "Parliament") => cur -= 1,
            TokKind::QuoteClose | TokKind::QuoteStraight if !prev.has(tf::SPACE_BEFORE) => cur -= 1,
            TokKind::Amp => cur -= 1,
            TokKind::Dash if !prev.has(tf::SPACE_BEFORE) && prev.slice(scan.text) != "\u{2014}" => cur -= 1,
            TokKind::RParen => {
                if toks[cur].has(tf::NEWLINE_BEFORE) { break; }
                let Some(open) = scan.matching_open(cur - 1).filter(|&o| cur - o <= 18 && o + 1 < cur - 1) else { break };
                let inner = scan.text[toks[open + 1].start as usize..toks[cur - 2].end()].trim();
                if inner.len() < 2 || inner.bytes().next().is_some_and(|b| b.is_ascii_digit() || b.is_ascii_lowercase()) || inner.contains([';', '$', '\n'])
                    || starts_ascii_ci(inner, &["cap.", "cap ", "chapter ", "chap.", "chap "])
                    || (is_jur_paren_any(inner, false) && (open == 0 || toks[open - 1].has(tf::IS_YEAR) || !toks[open - 1].has(tf::STARTS_UPPER))) { break; }
                cur = open; words += 1;
            }
            TokKind::Dot if cur >= 2 && scan.is_cap(cur - 2) && toks[cur - 2].len <= 5 && !matches!(toks[cur - 2].slice(scan.text), "Zealand" | "Kong" | "Wales" | "Act" | "Code" | "Court") => cur -= 1,
            _ => break,
        }
    }
    while start < noun_idx && toks[start].kind == TokKind::Word && !toks[start].has(tf::STARTS_UPPER) { start += 1; }
    for pw in [3usize, 2, 1] {
        let q = start + pw;
        if q + 2 <= noun_idx && matches!(toks[q].kind, TokKind::QuoteClose | TokKind::QuoteStraight) && !toks[q].has(tf::SPACE_BEFORE) && scan.is_word_ci(q + 1, "s") {
            let owner = &scan.text[toks[start].start as usize..toks[q - 1].end()];
            if crate::v2::identity::is_jur_paren_text(owner) || matches_ascii_ci(owner, COUNTRY_POSSESSIVES) {
                start = q + 2;
                while start < noun_idx && toks[start].kind == TokKind::Word && !toks[start].has(tf::STARTS_UPPER) { start += 1; }
                break;
            }
        }
    }
    if start < noun_idx && ((tok_word_eq(scan, noun_idx, "Law") && matches_ascii_ci(toks[start].slice(scan.text), LAW_BAD_START)) || matches_ascii_ci(toks[start].slice(scan.text), &["Bachelor", "Master", "Doctor", "Professor", "Committee", "Board", "Tribunal", "Consultation"])) { return noun_idx; }
    start
}

/// Consume up to 2 optional trailing jurisdiction parentheticals/brackets (`(Cth)`, `(NSW)`, `(U.K.)`, `[Vic]`).
fn consume_jur_paren(scan: &DocScan<'_>, mut end_i: usize) -> (usize, Option<ByteSpan>) {
    let toks = &scan.tokens;
    let mut first_jp = None;
    for _ in 0..2 {
        if !toks.get(end_i).is_some_and(|t| matches!(t.kind, TokKind::LParen | TokKind::LBracket)) { break; }
        let Some(close) = scan.close_within(end_i, 9) else { break };
        if !is_jur_paren_any(&scan.text[toks[end_i + 1].start as usize..toks[close - 1].end()], true) { break; }
        if first_jp.is_none() { first_jp = Some(scan.tok_span(end_i + 1, close)); }
        end_i = close + 1;
    }
    (end_i, first_jp)
}

fn emit_rule_pins(scan: &DocScan<'_>, out: &mut ParseOutput, p: RulePin, kind: CiteKind, reason: &'static str) -> usize {
    let (mut pins, mut npins, mut sec_end) = ([ByteSpan::default(); 8], 1usize, p.sec_end);
    pins[0] = p.first_pin;
    for _ in 0..p.max_extra.min(pins.len() - 1) {
        let mut q = sec_end;
        let has_sep = if p.allow_comma && scan.is_kind(q, TokKind::Comma) { q += 1 + usize::from(scan.is_word_ci(q + 1, "and")); true }
            else if scan.is_word_ci(q, "and") { q += 1; true } else { false };
        if !has_sep { break; }
        if let Some(c) = close_le(scan, q, 4).filter(|_| scan.is_kind(q, TokKind::LParen) && not_blank(scan, q)) { pins[npins] = scan.tok_span(q, c + 1); npins += 1; sec_end = c + 1; }
        else if let Some((e2, sp2)) = parse_section_number(scan, q).filter(|_| !p.reject_year || !scan.is_year(q)) { pins[npins] = sp2; npins += 1; sec_end = e2; }
        else { break; }
    }
    let end_b = scan.tokens[sec_end - 1].end();
    push_pinned(out, (p.core_sp, ByteSpan::new(p.full_start, end_b), p.style), kind, (p.pin_kind, &pins[..npins], ByteSpan::new(p.pcs_start, end_b)), None, reason);
    sec_end
}

fn emit_plural_siblings(scan: &DocScan<'_>, out: &mut ParseOutput, end_tok: usize, sp: SiblingSpec) -> usize {
    let mut c = TokCur::new(scan, end_tok);
    c.eat_plural_chain(if sp.slash_mode { 4 } else { 8 }, |cur| {
        let q = cur.i;
        if sp.slash_mode {
            if !scan.is_num_le(q, 3) || !is_tight(scan, q + 1, TokKind::Slash) || !is_tight_num_le(scan, q + 2, 4) { return false; }
            let sib = scan.tok_span(q, q + 3);
            push_leg(out, sib, num_c(sib, sp.y_sp, sp.auth), sp.y_num, sp.reason);
            cur.i = q + 3;
        } else if scan.is_num_le(q, 5) && is_same_line(scan, q) {
            let sib_id = scan.tokens[q].span();
            if sp.bill_mode { let (se, sy, syn) = eat_opt_paren_year(scan, q + 1); push_bill(out, scan.tok_span(q, se), sib_id, (sy, syn), sp.reason); cur.i = se; }
            else { push_leg(out, sib_id, num_c(sib_id, sp.y_sp, sp.auth), sp.y_num, sp.reason); cur.i = q + 1; }
        } else { return false; }
        true
    });
    c.i
}

fn parse_cap_at(scan: &DocScan<'_>, ci: usize, is_cap: bool) -> Option<(usize, ByteSpan, LegCite, Option<i32>)> {
    let (toks, cw) = (&scan.tokens, scan.tokens[ci].slice(scan.text));
    let mut p = skip_tight_dot(scan, ci + 1);
    p += usize::from(if is_cap { scan.is_kind(p, TokKind::Colon) } else { is_tight(scan, p, TokKind::Colon) });
    if !not_blank(scan, p) { return None; }
    let (ch_end, ch_sp) = parse_chapter_id(scan, p)?;
    let ch_s = ch_sp.slice(scan.text);
    let chapter_colon_ok = ch_s.contains(':')
        && !is_tight(scan, ch_end, TokKind::Dash)
        && ((ci > 0 && toks[ci - 1].kind == TokKind::LParen)
            || (ci >= 2 && toks[ci - 1].kind == TokKind::Comma && is_leg_noun(scan, ci - 2))
            || ch_s.split_once(':').is_some_and(|(_, r)| r.len() == 2 && r.starts_with('0')));
    let ok = !matches_ascii_ci(cw, &["chapter", "chapitre"]) || (ci > 0 && toks[ci - 1].kind == TokKind::LParen) || chapter_colon_ok || ch_s.bytes().any(|b| b.is_ascii_alphabetic())
        || (is_cap && ((ci >= 2 && toks[ci - 1].kind == TokKind::Comma && is_leg_noun(scan, ci - 2))
            || (scan.is_word_ci(ch_end, "of") && scan.is_word_ci(ch_end + 1, "the") && scan.is_word_ci(ch_end + 2, "laws"))));
    if !ok { return None; }
    if !cw.eq_ignore_ascii_case("cap") {
        if ci >= 3 && toks[ci - 1].kind == TokKind::Comma && toks[ci - 2].has(tf::IS_YEAR) && toks[ci - 3].kind == TokKind::Comma
            && !(ci >= 4 && is_leg_noun(scan, ci - 4))
        { return None; }
        if let Some(rp) = (ci >= 2 && toks[ci - 1].kind == TokKind::Comma && toks[ci - 2].kind == TokKind::RParen).then_some(ci - 2).or_else(|| (ci >= 1 && toks[ci - 1].kind == TokKind::RParen).then_some(ci - 1)) {
            if scan.matching_open(rp).is_some_and(|op| (op + 1..rp).any(|k| toks[k].kind == TokKind::Colon) && (op + 1..rp).any(|k| toks[k].has(tf::IS_YEAR))) { return None; }
        }
    }
    if !is_cap {
        if toks[p].has(tf::NEWLINE_BEFORE) { return None; }
        if cw.eq_ignore_ascii_case("cap") {
            if !toks[p].has(tf::SPACE_BEFORE) && (p == ci + 1 || (ci > 0 && toks[ci - 1].kind == TokKind::Word && !is_leg_noun(scan, ci - 1))) { return None; }
        }
        return Some((ch_end, scan.tok_span(ci, ch_end), LegCite::Cap { chapter: ch_sp, year: None, authority: Authority::Statute }, None));
    }
    let (mut end_i, mut yr, q, mut cap_ch, mut cap_auth) = (ch_end, (None, None), scan.skip_comma(ch_end), ch_sp, Authority::Statute);
    if is_same_line(scan, q) && scan.is_word_ci(q, "sub") && scan.is_word_ci(scan.skip_dot(q + 1), "leg") {
        let q = scan.skip_dot(scan.skip_dot(q + 1) + 1);
        end_i = q + usize::from(toks.get(q).is_some_and(|t| !t.has(tf::NEWLINE_BEFORE) && matches!(t.kind, TokKind::Word | TokKind::Number) && t.len <= 5));
    } else if ci > 0 && toks[ci - 1].kind == TokKind::LParen && is_same_line(scan, q) {
        let named_sub = tok_eq_any(scan, q, &["Declaration", "Order", "Notification", "Direction"]) && scan.is_num_le(q + 1, 4) && scan.is_kind(q + 2, TokKind::RParen);
        let sub_tail = if named_sub || (tok_eq_any(scan, q, &["R", "Rg", "O", "N", "Rule"]) && scan.is_num_le(q + 1, 4) && scan.is_kind(q + 2, TokKind::RParen)) { Some(q + 2) }
            else if toks.get(q).is_some_and(|t| { let w = t.slice(scan.text); t.kind == TokKind::Word && (w.starts_with('R') || w.starts_with("Rg") || w.starts_with('O')) && w.len() <= 5 && w.as_bytes().last().is_some_and(u8::is_ascii_digit) }) && scan.is_kind(q + 1, TokKind::RParen) { Some(q + 1) } else { None };
        if let Some(te) = sub_tail.filter(|&te| !scan.is_word_any(te + 1, &["rules", "regulations", "order"]) || !scan.is_cap(te + 1)) {
            end_i = te;
            if named_sub { cap_ch = scan.tok_span(p, te); cap_auth = Authority::Regulation; }
        }
    }
    let tq = scan.skip_comma(end_i);
    if let Some(after_lfn) = try_dotted_or_plain(scan, tq, "LFN", b"LFN") {
        let yk = scan.skip_comma(after_lfn);
        if let Some((ys, yn)) = scan.tok_year(yk) { (yr, end_i) = ((Some(ys), yn), yk + 1); } else { end_i = after_lfn; }
    } else if let Some((re_end, ys, yn)) = {
        let (wrap_cl, rq) = if toks.get(tq).is_some_and(|t| matches!(t.kind, TokKind::LBracket | TokKind::LParen)) { (scan.matching_close(tq), tq + 1) } else { (None, tq) };
        try_dotted_or_plain(scan, rq, "RE", b"RE").and_then(|yk| { let yk = scan.skip_comma(yk); let (ys, yn) = scan.tok_year(yk)?; Some((yk + 1 + usize::from(wrap_cl == Some(yk + 1)), ys, yn)) })
    } { (yr, end_i) = ((Some(ys), yn), re_end); }
    else if let Some((ek, yr2)) = eat_rev_ed(scan, tq) { if yr2.is_some() { yr = opt_yr(yr2); } end_i = ek; }
    else {
        let mut lq = tq;
        if is_same_line(scan, lq) && scan.is_word_any(lq, &["vol", "volume"]) {
            let vq = scan.skip_dot(lq + 1);
            if scan.is_num_le(vq, 3) || toks.get(vq).is_some_and(|t| crate::text::is_roman_ascii(t.slice(scan.text), 5)) { lq = scan.skip_comma(vq + 1); }
        }
        lq += usize::from(is_same_line(scan, lq) && scan.is_word_ci(lq, "of")); lq += usize::from(scan.is_word_ci(lq, "the")); lq += usize::from(scan.is_word_ci(lq, "revised"));
        if is_same_line(scan, lq) && scan.is_word_any(lq, &["laws", "statutes"]) && scan.is_word_ci(lq + 1, "of") {
            if let Some(laws_end) = extend_of_on_title(scan, lq + 1) {
                end_i = laws_end; let yk = scan.skip_comma(end_i);
                if (yk > end_i || is_same_line(scan, yk)) && scan.is_year(yk) { if let Some((ys, yn)) = scan.tok_year(yk) { (yr, end_i) = ((Some(ys), yn), yk + 1); } }
            }
        }
    }
    let (end_i, _) = consume_jur_paren(scan, end_i);
    // Reject bare historical-treatise chapter citations (`... Common Lieux, Cap. 13.`) with no statute noun, edition, or jurisdiction.
    if cw.eq_ignore_ascii_case("cap") && end_i == ch_end && yr.0.is_none()
        && !(ci > 0 && matches!(toks[ci - 1].kind, TokKind::LParen | TokKind::LBracket))
        && ch_s.len() <= 2 && ch_s.bytes().all(|b| b.is_ascii_digit())
        && ci >= 2 && toks[ci - 1].kind == TokKind::Comma && !is_leg_noun(scan, ci - 2) && !toks[ci - 2].has(tf::IS_YEAR) && toks[ci - 2].kind != TokKind::RParen
        && scan.is_kind(end_i, TokKind::Dot)
    { return None; }
    Some((end_i, scan.tok_span(ci, end_i), LegCite::Cap { chapter: cap_ch, year: yr.0, authority: cap_auth }, yr.1))
}

fn parse_oj(scan: &DocScan<'_>, ci: usize) -> Option<(usize, ByteSpan, ByteSpan, ByteSpan, Option<i32>)> {
    let (toks, cw) = (&scan.tokens, scan.tokens[ci].slice(scan.text));
    let mut after_oj = if cw == "OJ" { ci + 1 }
        else if cw == "Official" && scan.is_word_ci(ci + 1, "Journal") { scan_to_pred(scan, ci + 2, ci + 10, |k| !scan.is_word_any(k, OF_THE_EU)) }
        else { eat_dotted_req(scan, ci, b"OJ", false)? };
    after_oj = scan.skip_comma(after_oj);
    let pre_yr = (ci >= 3 && toks[ci - 3].kind == TokKind::LBracket && toks[ci - 2].has(tf::IS_YEAR) && toks[ci - 1].kind == TokKind::RBracket).then_some(ci - 2);
    let mut y_idx = pre_yr;
    if y_idx.is_none() && scan.is_year(after_oj) { y_idx = Some(after_oj); after_oj += 1; }
    after_oj = skip_no_opt(scan, after_oj, NO_KW);
    if !toks.get(after_oj).is_some_and(|t| t.kind == TokKind::Word && matches!(t.slice(scan.text), "L" | "C")) { return None; }
    let (num_end, num_sp) = parse_section_number(scan, after_oj + 1 + usize::from(toks.get(after_oj + 1).is_some_and(|t| matches!(t.kind, TokKind::Comma | TokKind::Slash))))?;
    let mut tc = TokCur::new(scan, num_end);
    let final_end = if tc.eat_page_trail() { tc.i } else { num_end };
    let start_b = toks[if pre_yr.is_some() { ci - 3 } else { ci }].start as usize;
    Some((final_end, ByteSpan::new(start_b, toks[final_end - 1].end()), ByteSpan::new(toks[ci].start as usize, toks[after_oj].end()), num_sp, y_idx.and_then(|yi| parse_year_i32(toks[yi].slice(scan.text)))))
}

fn emit_ca_const_1982(scan: &DocScan<'_>, out: &mut ParseOutput, start_i: usize, const_i: usize, split_core: bool) -> Option<usize> {
    let (toks, i) = (&scan.tokens, scan.skip_comma(const_i + 2));
    let (y_span, y_num) = scan.tok_year(i)?;
    let (mut i, mut inline_pin) = (scan.skip_comma(i + 1), None);
    if let Some((sec_e, sec_sp)) = scan.skip_label_dot(i, &["s", "ss", "sec", "section"]).and_then(|p| parse_section_number(scan, p)) {
        inline_pin = Some((PinpointKind::Section, scan.tok_span(i, sec_e), sec_sp));
        i = scan.skip_comma(sec_e);
    }
    if !scan.is_word_any(i, &["being", "bemg"]) { return None; }
    let end_i = toks[i + 1..(i + 22).min(toks.len())].iter().enumerate().take_while(|(_, t)| !t.has(tf::BLANK_LINE_BEFORE)).find_map(|(off, _)| try_ch_at(scan, i + 1 + off, &["c", "ch"]).map(|(e, _)| e))?;
    let (s_b, end_b) = (toks[start_i].start as usize, toks[end_i - 1].end());
    let (full, core) = (ByteSpan::new(s_b, end_b), ByteSpan::new(s_b, if split_core { y_span.end as usize } else { end_b }));
    let kind = CiteKind::Leg(LegCite::Constitution { year: Some(y_span) });
    if let Some((pk, p_sp, p_first)) = inline_pin { push_pinned(out, (core, full, None), kind, (pk, &[p_first], p_sp), y_num, "ca_charter_grammar"); }
    else { push_styled(out, core, full, None, kind, y_num, "ca_charter_grammar"); }
    Some(end_i)
}

/// Parse all legislative citations from `DocScan`.
pub fn parse_legislation(scan: &DocScan<'_>, options: &Options, out: &mut ParseOutput) {
    let jm = JurMask::from_options(options);
    parse_num_and_low_legislation(scan, options, jm, out);
    parse_year_anchored_legislation(scan, jm, out);
    parse_cap_anchored_legislation(scan, options, jm, out);
}

/// Pass 1 & 1c: Number-anchored and lowercase-triggered legislative forms.
fn parse_num_and_low_legislation(scan: &DocScan<'_>, options: &Options, jm: JurMask, out: &mut ParseOutput) {
    let (voc, toks) = (vocab(), &scan.tokens);
    let is_uk_us_ca_prio = options.jurisdiction_priority.first().is_some_and(|j| matches!(j.split('-').next().unwrap_or(j), "uk" | "gb" | "sct" | "nir" | "us" | "ca"));
    const NUM_OF_JUR: u32 = JurMask::ZA | JurMask::IN | JurMask::PK | JurMask::BD | JurMask::NG | JurMask::KE | JurMask::TZ | JurMask::MW | JurMask::ZW | JurMask::GH | JurMask::UG | JurMask::LK | JurMask::MY | JurMask::SG | JurMask::PH | JurMask::CARIB | JurMask::AU | JurMask::NZ;
    let mut leg_cap_cur = 0usize;
    for &ni_u32 in &scan.num_tokens {
        let (ni, ntok) = (ni_u32 as usize, toks[ni_u32 as usize]);
        if (6..=8).contains(&ntok.len) && scan.is_kind(ni + 1, TokKind::Comma) && crate::text::is_year_bytes(&ntok.slice(scan.text).as_bytes()[ntok.len as usize - 4..]) {
            if let Some((ch_end, ch_sp)) = try_ch_at(scan, ni + 2, &["c", "ch"]) {
                let (raw, y_off) = (ntok.slice(scan.text), ntok.len as usize - 4);
                let y_sp = ByteSpan::new(ntok.start as usize + y_off, ntok.end());
                push_leg(out, ByteSpan::new(y_sp.start as usize, toks[ch_end - 1].end()), cs_c(y_sp, Some(y_sp), Some(ch_sp), None, Authority::Statute), parse_year_i32(&raw[y_off..]), "cap_statute_grammar"); continue;
            }
        }
        if ntok.len > 5 || (ntok.len == 5 && !toks.get(ni + 1).is_some_and(|t| t.kind == TokKind::Word && voc.first_info(t.slice(scan.text)).is_some_and(|f| f.flags & sflags::TREATY_SERIES != 0))) { continue; }
        if (ntok.len == 2 || ntok.has(tf::IS_YEAR)) && is_tight(scan, ni + 1, TokKind::Slash) {
            let eu_end = if (is_tight_word(scan, ni + 2, "C") || is_tight_word(scan, ni + 2, "L")) && scan.is_num_le(ni + 3, 4) && is_tight(scan, ni + 4, TokKind::Slash) && is_tight_num_le(scan, ni + 5, 4) { ni + 6 }
                else if is_tight_num_le(scan, ni + 2, 4) {
                    if is_tight(scan, ni + 3, TokKind::Slash) && tok_eq_any(scan, ni + 4, EU_TAGS) { ni + 5 }
                    else if toks.get(ni + 3).is_some_and(|t| !t.has(tf::SPACE_BEFORE) && matches!(t.slice(scan.text), "EC" | "EEC" | "EU")) { ni + 4 } else { 0 }
                } else { 0 };
            if eu_end > 0 {
                let (in_p, num_sp) = (ni > 0 && toks[ni - 1].kind == TokKind::LParen && scan.is_kind(eu_end, TokKind::RParen), scan.tok_span(ni, eu_end));
                let yn = ntok.has(tf::IS_YEAR).then(|| parse_year_i32(ntok.slice(scan.text))).flatten();
                push_leg(out, if in_p { scan.tok_span(ni - 1, eu_end + 1) } else { num_sp }, LegCite::Eu { series: num_sp, number: num_sp, authority: Authority::Statute }, yn, "foreign_statute_grammar"); continue;
            }
        }
        if ni > 0 && is_same_line(scan, ni) && ntok.len <= 4 && is_tight(scan, ni + 1, TokKind::Slash) && toks.get(ni + 2).is_some_and(|t| t.kind == TokKind::Number && matches!(t.len, 2 | 4) && !t.has(tf::SPACE_BEFORE)) {
            if toks[ni - 1].kind == TokKind::Word && !toks[ni - 1].has(tf::STARTS_UPPER) && matches_ascii_ci(toks[ni - 1].slice(scan.text), &["regulation", "directive"]) {
                let auth_eu = if toks[ni - 1].slice(scan.text).eq_ignore_ascii_case("regulation") { Authority::Regulation } else { Authority::Statute };
                let end_i = ni + if is_tight(scan, ni + 3, TokKind::Slash) && tok_eq_any(scan, ni + 4, &["EU", "EC", "EEC"]) { 5 } else { 3 };
                push_leg(out, scan.tok_span(ni - 1, end_i), LegCite::Eu { series: toks[ni - 1].span(), number: scan.tok_span(ni, end_i), authority: auth_eu }, ntok.has(tf::IS_YEAR).then(|| parse_year_i32(ntok.slice(scan.text))).flatten(), "foreign_statute_grammar"); continue;
            }
            if ni >= 2 && toks[ni - 1].kind == TokKind::Dot && !toks[ni - 1].has(tf::SPACE_BEFORE) && tok_word_eq(scan, ni - 2, "Reg") && !(ni >= 3 && (toks[ni - 3].kind == TokKind::Dot || toks[ni - 3].has(tf::STARTS_UPPER))) {
                let yr = opt_yr(scan.tok_year(ni + 2));
                push_sub(out, scan.tok_span(ni - 2, ni + 3), (scan.tok_span(ni - 2, ni), scan.tok_span(ni, ni + 3)), yr, Authority::Regulation, "commonwealth_subsidiary_grammar"); continue;
            }
        }
        if ntok.len <= 2 && !ntok.has(tf::IS_YEAR) {
            let has_amp = scan.is_kind(ni + 1, TokKind::Amp) && scan.is_num_le(ni + 2, 2);
            let mut p = ni + 1 + usize::from(has_amp) * 2;
            if toks.get(p).is_some_and(|t| t.kind == TokKind::Word && (3..=9).contains(&t.len) && matches!(scan.text.as_bytes()[t.start as usize] | 0x20, b'v' | b'e' | b'g' | b'w' | b'a' | b'c' | b'j' | b'h' | b'r' | b'p') && (matches_ascii_ci(t.slice(scan.text), MONARCH_ABBREVS) || matches_ascii_ci(t.slice(scan.text), &["jas", "ric"]))) {
                p = scan.skip_dot(p + 1);
                if scan.is_kind(p, TokKind::Amp) && scan.is_word_any(p + 1, &["mary", "mar", "m"]) { p = scan.skip_dot(p + 2); }
                else if is_roman_tok(scan, p) || scan.is_num_le(p, 1) { p = scan.skip_dot(p + 1); }
                let (regnal_end, mut start_b, mut reg_yn) = (p, ntok.start as usize, None);
                if ni >= 2 && toks[ni - 1].kind == TokKind::LParen && scan.is_kind(p, TokKind::RParen) { if toks[ni - 2].has(tf::IS_YEAR) && is_same_line(scan, ni - 1) { start_b = toks[ni - 2].start as usize; reg_yn = parse_year_i32(toks[ni - 2].slice(scan.text)); } p += 1; }
                p = scan.skip_comma(p);
                if let Some(sp) = scan.skip_label_dot(p, &["st", "stat"]) { p = scan.skip_comma(sp + usize::from(scan.is_num_le(sp, 2))); }
                if let Some((ch_end, ch_sp)) = try_ch_at(scan, p, &["c", "ch", "cap", "no"]) { push_leg(out, ByteSpan::new(start_b, toks[ch_end - 1].end()), LegCite::Regnal { regnal: scan.tok_span(ni, regnal_end), chapter: Some(ch_sp) }, reg_yn, "uk_statute_grammar"); continue; }
                if has_amp && ni >= 3 && toks[ni - 1].kind == TokKind::RParen && toks[ni - 2].has(tf::IS_YEAR) && toks[ni - 3].kind == TokKind::LParen && scan.is_num_le(p, 3) && !scan.is_year(p) { push_leg(out, scan.tok_span(ni - 3, p + 1), LegCite::Regnal { regnal: scan.tok_span(ni, regnal_end), chapter: Some(toks[p].span()) }, parse_year_i32(toks[ni - 2].slice(scan.text)), "uk_statute_grammar"); continue; }
            }
        }
        // Standalone `[No.] <N> <of|van> [(]<YYYY>[)]`
        if !is_uk_us_ca_prio && jm.has(NUM_OF_JUR) && ntok.len <= 4 && !ntok.has(tf::IS_YEAR) && is_same_line(scan, ni + 1) && scan.is_word_any(ni + 1, &["of", "van"]) {
            let is_van = scan.is_word_ci(ni + 1, "van");
            if let Some((yr_i, yr_end_i)) = (is_same_line(scan, ni + 2) && scan.is_year(ni + 2)).then_some((ni + 2, ni + 3)).or_else(|| eat_paren_year(scan, ni + 2).map(|(e, _, _)| (ni + 3, e))) {
                let (mut start_i, mut has_no_pfx) = (ni, false);
                if not_blank(scan, ni) { if ni >= 2 && toks[ni - 1].kind == TokKind::Dot && scan.is_word_any(ni - 2, NO_NUM_KW) { (start_i, has_no_pfx) = (ni - 2, true); } else if ni > 0 && scan.is_word_any(ni - 1, NO_NUM_KW) { (start_i, has_no_pfx) = (ni - 1, true); } }
                let in_p = start_i > 0 && toks[start_i - 1].kind == TokKind::LParen && scan.is_kind(yr_end_i, TokKind::RParen);
                let low_noun_i = if in_p { start_i.checked_sub(2) } else { start_i.checked_sub(1) };
                if let Some(lni) = low_noun_i.filter(|&k| toks[k].kind == TokKind::Word && !toks[k].has(tf::STARTS_UPPER) && matches!(toks[k].slice(scan.text), "act" | "law" | "order" | "ordinance" | "decree" | "regulation") && not_blank(scan, start_i)) {
                    let ts = walk_title_back(scan, lni);
                    push_leg(out, ByteSpan::new(toks[ts].start as usize, toks[if in_p { yr_end_i } else { yr_end_i - 1 }].end()), num_c(ntok.span(), Some(toks[yr_i].span()), leg_authority(toks[lni].slice(scan.text))), parse_year_i32(toks[yr_i].slice(scan.text)), "numbered_statute_grammar"); continue;
                }
                let bad_pre = (start_i.saturating_sub(14)..start_i).rev().take_while(|&k| toks[k].kind != TokKind::Semi && !toks[k].has(tf::BLANK_LINE_BEFORE)).any(|k| { let tk = toks[k]; if tk.kind != TokKind::Word { return false; } let w = tk.slice(scan.text); (tk.has(tf::STARTS_UPPER) && matches_ascii_ci(w, &["act", "acts"])) || matches_ascii_ci(w, BAD_PRE_KW) || (w.len() == 1 && tk.has(tf::ALL_UPPER) && is_tight_dot(scan, k + 1)) || is_month(w) })
                    // Broken PDF line wrap right after `Civil Application No.\n\nNai 189 of 2001`.
                    || (!has_no_pfx && !in_p && start_i >= 2 && toks[start_i - 1].has(tf::BLANK_LINE_BEFORE) && {
                        let pk = start_i - 2 - usize::from(start_i >= 3 && toks[start_i - 2].kind == TokKind::Dot);
                        scan.is_word_any(pk, NO_NUM_KW)
                    });
                let pre_u = if start_i >= 2 && toks[start_i - 1].kind == TokKind::Dot { start_i - 2 } else { start_i.saturating_sub(1) };
                let bare_caption_no = !in_p && !is_van && ((has_no_pfx && scan.is_word_ci(start_i, "number")) || (start_i > 0 && is_upper_range(scan, pre_u, 2, 5)));
                let ok_bare = has_no_pfx || is_van || in_p || (ntok.len <= 3 && {
                    let pre_t = start_i.checked_sub(1).map(|k| toks[k]);
                    !pre_t.is_some_and(|t| (t.kind == TokKind::Word && matches_ascii_ci(t.slice(scan.text), PROSE_PRE_KW)) || (t.kind == TokKind::OtherPunct && t.slice(scan.text) == "%"))
                        && (pre_t.is_some_and(|t| t.kind == TokKind::Word && t.has(tf::STARTS_UPPER) && t.len >= 2 && !ntok.has(tf::NEWLINE_BEFORE))
                            || ((ntok.has(tf::NEWLINE_BEFORE) || pre_t.is_none_or(|t| matches!(t.kind, TokKind::Semi | TokKind::Comma) || (t.kind == TokKind::Number && t.len <= 3 && t.has(tf::NEWLINE_BEFORE))))
                                && toks.get(yr_end_i).is_none_or(|t| matches!(t.kind, TokKind::Dot | TokKind::Semi | TokKind::Comma | TokKind::RParen | TokKind::LParen) || t.has(tf::NEWLINE_BEFORE))))
                });
                let mut after_span = yr_end_i + usize::from(in_p);
                if in_p && scan.is_kind(after_span, TokKind::RParen) { after_span += 1; }
                let case_paren_dkt = in_p && {
                    let pre = scan.clause_before(toks[start_i - 1].start as usize, 96);
                    DocScan::has_versus(pre) || contains_any_ascii_ci(pre, &[b"in re ", b"re "])
                };
                let followed_by_case = case_paren_dkt || toks.get(after_span).is_some_and(|t| {
                    (t.kind == TokKind::LBracket && scan.is_year(after_span + 1))
                        || (t.kind == TokKind::LParen && scan.is_word_ci(after_span + 1, "unreported"))
                        || (!has_no_pfx && !in_p && t.kind == TokKind::Semi && {
                            let mut hit_case_close = false;
                            for k in (after_span + 1)..(after_span + 14).min(toks.len()) {
                                if toks[k].has(tf::NEWLINE_BEFORE) || toks[k].kind == TokKind::LParen { break; }
                                if toks[k].kind == TokKind::RParen && scan.is_kind(k + 1, TokKind::LBracket) && scan.is_year(k + 2) { hit_case_close = true; break; }
                            }
                            hit_case_close
                        })
                });
                if !bad_pre && !bare_caption_no && !followed_by_case && ok_bare { push_leg(out, if in_p { scan.tok_span(start_i - 1, yr_end_i + 1) } else { scan.tok_span(start_i, yr_end_i) }, num_c(ntok.span(), Some(toks[yr_i].span()), Authority::Statute), parse_year_i32(toks[yr_i].slice(scan.text)), "numbered_statute_grammar"); continue; }
            }
        }
        // Volume-prefixed Code & Treaty series (`42 U.S.C. § 1983`, `516 U.N.T.S. 205`)
        if !scan.is_kind(ni + 1, TokKind::Word) { continue; }
        let wanted = if ntok.has(tf::IS_YEAR) { sflags::TREATY_SERIES } else { sflags::SERIES | sflags::TREATY_SERIES };
        if !may_match_cs_surface(scan, &out.cap_flags, &mut leg_cap_cur, ni + 1, wanted) { continue; }
        let Some((ser_end, flags)) = voc.match_surface(scan, ni + 1, wanted) else { continue };
        let (ser_span, vol_span) = (scan.tok_span(ni + 1, ser_end), ntok.span());
        if flags & sflags::TREATY_SERIES != 0 {
            let tp = skip_no_opt(scan, scan.skip_comma(ser_end), NO_KW);
            if scan.is_num_le(tp, 5) && not_blank(scan, tp) {
                let (mut end_i, yr_opt, vol_opt, yn) = if ntok.has(tf::IS_YEAR) {
                    (tp + 1, Some(vol_span), None, parse_year_i32(ntok.slice(scan.text)))
                } else if let Some((ye, ys, ynv)) = eat_paren_year(scan, tp + 1) {
                    (ye, Some(ys), Some(vol_span), ynv)
                } else {
                    (tp + 1, None, Some(vol_span), None)
                };
                if end_i < tp + 1 { end_i = tp + 1; }
                push_leg(out, scan.tok_span(ni, end_i), LegCite::Treaty { series: Some(ser_span), volume: vol_opt, number: Some(toks[tp].span()), year: yr_opt }, yn, "treaty_grammar"); continue;
            }
        }
        if flags & sflags::SERIES == 0 { continue; }
        let s_str = ser_span.slice(scan.text);
        let is_us_code_or_cfr = is_us_code_ser(s_str, true);
        let (mut p, mut has_sec_cue, mut has_sec_sym, mut sec_sym_count, mut plural_sec) = (ser_end, false, false, 0u8, false);
        while p < toks.len() && !toks[p].has(tf::BLANK_LINE_BEFORE) {
            if toks[p].kind == TokKind::Section { has_sec_cue = true; has_sec_sym = true; sec_sym_count += 1; plural_sec |= sec_sym_count >= 2; p += 1; }
            else if toks[p].kind == TokKind::Word && matches_ascii_ci(toks[p].slice(scan.text), &["s", "ss", "sec", "section", "sections", "part", "pt", "pts", "app", "chapter", "ch"]) { plural_sec |= matches_ascii_ci(toks[p].slice(scan.text), &["ss", "sections", "pts"]); has_sec_cue = true; p = scan.skip_dot(p + 1); } else { break; }
        }
        let (is_stat_vol, is_fed_reg) = (matches_ascii_ci(s_str, &["Stat", "Stat."]), matches_ascii_ci(s_str, &["Fed. Reg.", "Fed Reg", "FR"]));
        let is_us_other = is_stat_vol || is_fed_reg || s_str.eq_ignore_ascii_case("ILCS");
        if (((is_us_code_or_cfr && !has_sec_sym) || is_us_other) && !jm.has(JurMask::US)) || !(has_sec_cue || is_us_code_or_cfr || is_us_other) { continue; }
        if let Some((sec_end, sec_span)) = if is_stat_vol || is_fed_reg { parse_section_number(scan, p) } else { parse_code_section_number(scan, p, plural_sec, true) } {
            let (mut final_end, mut fr_yr) = (toks[sec_end - 1].end(), None);
            if let Some(c) = (is_fed_reg && not_blank(scan, sec_end)).then(|| close_paren_within(scan, sec_end, 8)).flatten().filter(|&c| c > sec_end + 2 && toks[sec_end + 1..c].iter().any(|t| t.kind == TokKind::Word && is_month(t.slice(scan.text)))) {
                if let Some(yt) = toks[sec_end + 1..c].iter().find(|t| t.has(tf::IS_YEAR)) { (final_end, fr_yr) = (toks[c].end(), parse_year_i32(yt.slice(scan.text))); }
            }
            let span = ByteSpan::new(ntok.start as usize, final_end);
            if is_stat_vol || is_fed_reg { push_leg(out, span, cs_c(ser_span, Some(vol_span), Some(sec_span), None, Authority::Statute), fr_yr, "statute_grammar"); }
            else { push_leg(out, span, LegCite::Code { volume: Some(vol_span), series: ser_span, section: sec_span, authority: leg_code_auth(s_str) }, None, "code_grammar"); }
        } else if is_us_code_or_cfr && !has_sec_cue && ni >= 3 && (toks[ni - 1].kind == TokKind::Comma || scan.is_word_ci(ni - 1, "of")) {
            if let Some(cue_i) = (ni.saturating_sub(12)..ni - 1).rev().find(|&k| toks[k].kind == TokKind::Section || scan.is_word_any(k, &["s", "ss", "sec", "section", "sections"])) {
                if let Some((_, sec_sp)) = parse_section_number(scan, cue_i + 1 + usize::from(toks.get(cue_i + 1).is_some_and(|t| matches!(t.kind, TokKind::Dot | TokKind::Section)))) { push_leg(out, scan.tok_span(cue_i, ser_end), LegCite::Code { volume: Some(vol_span), series: ser_span, section: sec_sp, authority: leg_code_auth(s_str) }, None, "code_grammar"); }
            }
        }
    }
    for &i_u32 in &scan.low_trigger_tokens {
        let (i, t) = (i_u32 as usize, toks[i_u32 as usize]);
        if t.has(tf::STARTS_UPPER) { continue; }
        let w = t.slice(scan.text);
        match w.as_bytes()[0] {
            b'c' if matches!(w, "cap" | "chap" | "chapitre" | "chapter") => if let Some((_, span, leg, yn)) = parse_cap_at(scan, i, false) { push_leg(out, span, leg, yn, "cap_statute_grammar"); },
            b'p' if w == "projet" && tok_word_eq(scan, i + 1, "de") && tok_word_eq(scan, i + 2, "loi") => {
                let p = if scan.is_word_any(i + 3, &["no", "n"]) { skip_punct_dots(scan, i + 4) } else { i + 3 };
                if scan.is_num_le(p, 4) { let span = scan.tok_span(i, p + 1); push_bill(out, span, span, (None, None), "ca_statute_grammar"); }
            }
            b'r' if matches!(w, "resolution" | "resolutions") && scan.is_num_le(i + 1, 5) && is_same_line(scan, i + 1) => {
                let a = i + 2 + usize::from(toks.get(i + 2).is_some_and(|x| !x.has(tf::SPACE_BEFORE) && x.kind == TokKind::Word && x.len == 1 && x.has(tf::ALL_UPPER)));
                if scan.is_kind(a, TokKind::LParen) && is_same_line(scan, a) {
                    if let Some(cl) = scan.matching_close(a).filter(|&cl| cl == a + 2 && is_roman_tok(scan, a + 1)) { push_leg(out, scan.tok_span(i, cl + 1), num_c(scan.tok_span(i + 1, cl + 1), None, Authority::GovernmentDocument), None, "international_grammar"); }
                } else if is_tight(scan, a, TokKind::Slash) && is_tight_num_le(scan, a + 1, 4) {
                    let (mut end_i, mut yr) = (a + 2, (None, None));
                    if scan.is_word_ci(end_i, "of") { let mut c = TokCur::new(scan, end_i + 1); if let Some(y) = c.eat_date() { yr = opt_yr(Some(y)); end_i = c.i; } }
                    push_leg(out, scan.tok_span(i, end_i), num_c(scan.tok_span(i + 1, a + 2), yr.0, Authority::GovernmentDocument), yr.1, "international_grammar");
                    if w == "resolutions" { emit_plural_siblings(scan, out, end_i, SiblingSpec { y_sp: yr.0, y_num: yr.1, auth: Authority::GovernmentDocument, reason: "international_grammar", slash_mode: true, bill_mode: false }); }
                }
            }
            _ => {}
        }
    }
}

/// Pass 2: Year-prefixed instruments (`1992 UN Declaration...`, NZ `2000 No 24`, Canadian `2025, c. 15`, BC `[Repealed 1999-39-57.]`).
fn parse_year_anchored_legislation(scan: &DocScan<'_>, jm: JurMask, out: &mut ParseOutput) {
    let (voc, toks) = (vocab(), &scan.tokens);
    for &yi_u32 in &scan.year_tokens {
        let (yi, ytok) = (yi_u32 as usize, toks[yi_u32 as usize]);
        let (y_sp, y_num) = (ytok.span(), parse_year_i32(ytok.slice(scan.text)));
        let prev_open_br = yi > 0 && matches!(toks[yi - 1].kind, TokKind::LParen | TokKind::LBracket);
        if jm.has(JurMask::CA) && yi >= 2 && toks[yi - 2].kind == TokKind::LBracket && scan.is_word_ci(yi - 1, "repealed") {
            if let Some((e, _, _)) = match_pat(scan, yi + 1, &[Pat::TightSym(TokKind::Dash), Pat::TightNum(1, 3), Pat::TightSym(TokKind::Dash), Pat::TightNum(1, 4)]) { push_leg(out, scan.tok_span(yi, e), cs_c(y_sp, Some(y_sp), Some(toks[yi + 2].span()), None, Authority::Statute), y_num, "ca_statute_grammar"); continue; }
        }
        if jm.has(JurMask::CA) && tok_word_eq(scan, yi + 1, "GOQ") && scan.is_num_le(yi + 2, 1) && scan.is_kind(yi + 3, TokKind::Comma) && scan.is_num_le(yi + 4, 5) {
            let e = yi + 5 + usize::from(scan.is_kind(yi + 5, TokKind::LBracket) && scan.is_num_le(yi + 6, 1) && scan.is_kind(yi + 7, TokKind::RBracket)) * 3;
            push_sub(out, scan.tok_span(yi, e), (toks[yi + 1].span(), scan.tok_span(yi + 2, e)), (Some(y_sp), y_num), Authority::Regulation, "securities_grammar"); continue;
        }
        let cp = yi + 1 + usize::from(is_tight(scan, yi + 1, TokKind::Dash) && toks.get(yi + 2).is_some_and(|t| t.kind == TokKind::Number && matches!(t.len, 2 | 4))) * 2;
        let (cp, jp_opt) = consume_jur_paren(scan, cp);
        let bracketed_series_yr = yi >= 2 && toks[yi - 2].kind == TokKind::LBracket && toks[yi - 1].kind == TokKind::Word && toks[yi - 1].has(tf::ALL_UPPER);
        let closed_br = (prev_open_br || bracketed_series_yr) && toks.get(cp).is_some_and(|t| matches!(t.kind, TokKind::RParen | TokKind::RBracket));
        let cp = scan.skip_comma(cp + usize::from(closed_br));
        let (mut start_b, mut ser_sp) = (if prev_open_br && closed_br { toks[yi - 1].start as usize } else { ytok.start as usize }, jp_opt.unwrap_or(y_sp));
        if prev_open_br && closed_br && is_same_line(scan, cp) {
            if let Some((ser_end, _)) = voc.match_surface(scan, cp, sflags::TREATY_SERIES) {
                if scan.is_num_le(ser_end, 5) && is_same_line(scan, ser_end) {
                    push_leg(out, ByteSpan::new(start_b, toks[ser_end].end()), LegCite::Treaty { series: Some(scan.tok_span(cp, ser_end)), volume: None, number: Some(toks[ser_end].span()), year: Some(y_sp) }, y_num, "treaty_grammar");
                    continue;
                }
            }
        }
        if let Some((ch_end, ch_sp)) = try_double_c_ch(scan, cp, &["c", "ch", "chapter"]) {
            let prev_lbracket = yi > 0 && toks[yi - 1].kind == TokKind::LBracket;
            let is_month_ch = !prev_open_br && jp_opt.is_none() && yi > 0 && toks[yi - 1].kind == TokKind::Word && is_month(toks[yi - 1].slice(scan.text));
            let is_author_book_ch = !prev_open_br && jp_opt.is_none() && scan.is_word_ci(cp, "ch")
                && yi >= 2 && toks[yi - 1].kind == TokKind::Comma && toks[yi - 2].kind == TokKind::Word
                && !is_leg_noun(scan, yi - 2)
                && voc.first_info(toks[yi - 2].slice(scan.text)).is_none_or(|f| f.flags & sflags::SERIES == 0);
            let is_leg_cap_ch = (!prev_open_br && jp_opt.is_none() && tok_word_eq(scan, cp, "Ch")
                && ((yi > 0 && scan.is_cap(yi - 1) && crate::text::is_instrument_trigger(toks[yi - 1].slice(scan.text)))
                    || (yi >= 2 && toks[yi - 1].kind == TokKind::Comma && !is_leg_noun(scan, yi - 2))))
                || is_author_book_ch
                || (prev_lbracket && !bracketed_series_yr && (scan.is_word_ci(cp, "ch") || tok_word_eq(scan, cp, "C")));
            if !is_month_ch && !is_leg_cap_ch && (!scan.is_word_ci(cp, "chapter") || bracketed_series_yr) && (!prev_open_br || jp_opt.is_some() || closed_br) {
                let back = yi - usize::from(yi > 0 && toks[yi - 1].kind == TokKind::Comma);
                if let Some(hit) = prev_dotted_series(scan, back, &["R", "C", "S"]).or_else(|| prev_dotted_series(scan, back, &["R", "S"])) { (start_b, ser_sp) = hit; }
                else if back >= 1 && tok_eq_any(scan, back - 1, &["RS", "RCS"]) && is_same_line(scan, yi) { (start_b, ser_sp) = (toks[back - 1].start as usize, toks[back - 1].span()); }
                else if yi >= 2 && toks[yi - 2].kind == TokKind::LBracket && toks[yi - 1].kind == TokKind::Word && voc.first_info(toks[yi - 1].slice(scan.text)).is_some_and(|f| f.flags & sflags::SERIES != 0) { (start_b, ser_sp) = (toks[yi - 2].start as usize, toks[yi - 1].span()); }
                push_leg(out, ByteSpan::new(start_b, toks[ch_end - 1].end()), cs_c(ser_sp, Some(y_sp), Some(ch_sp), None, Authority::Statute), y_num, "cap_statute_grammar"); continue;
            }
        }
        if prev_open_br { continue; }
        if is_same_line(scan, yi + 1) && scan.is_word_any(yi + 1, REV_KW) { if let Some((ep, _)) = eat_rev_ed(scan, yi) { push_leg(out, scan.tok_span(yi, ep), LegCite::Cap { chapter: y_sp, year: Some(y_sp), authority: Authority::Statute }, y_num, "cap_statute_grammar"); continue; } }
        if jm.has(JurMask::NZ) && scan.is_word_any(yi + 1, NO_KW) {
            let p = scan.skip_dot(yi + 2);
            let date_pre = yi > 0 && (toks[yi - 1].kind == TokKind::Slash || (toks[yi - 1].kind == TokKind::Word && is_month(toks[yi - 1].slice(scan.text))));
            let prose_wrap = yi > 0 && toks[yi - 1].kind == TokKind::Word && !toks[yi - 1].has(tf::STARTS_UPPER)
                && toks.get(p + 1).is_some_and(|nx| nx.kind == TokKind::Word && !nx.has(tf::STARTS_UPPER) && !nx.has(tf::NEWLINE_BEFORE));
            let is_bad = date_pre || prose_wrap || toks.get(p + 1).is_some_and(|nx| nx.kind == TokKind::Word && !nx.has(tf::NEWLINE_BEFORE) && matches!(nx.slice(scan.text), "JR" | "P" | "S" | "SP" | "CA" | "COS" | "SS" | "MCA")) || (yi >= 2 && toks[yi - 1].kind == TokKind::Colon && scan.is_word_ci(yi - 2, "no"));
            if !is_bad && scan.is_num_le(p, 4) && !scan.is_year(p) { push_leg(out, scan.tok_span(yi, p + 1), num_c(toks[p].span(), Some(y_sp), Authority::Statute), y_num, "numbered_statute_grammar"); continue; }
        }
        if yi > 0 && is_leg_noun(scan, yi - 1) { continue; }
        let (mut i, mut words) = (yi + 1, 0usize);
        while i < toks.len() && words < 6 && !toks[i].has(tf::NEWLINE_BEFORE) {
            let t = toks[i];
            if t.kind == TokKind::Word && t.has(tf::STARTS_UPPER) {
                let w = t.slice(scan.text);
                if matches!(w, "Convention" | "Declaration" | "Treaty" | "Protocol" | "Covenant" | "Charter" | "Constitution" | "Act" | "Code" | "Directive" | "Regulation") {
                    if i > yi + 1 && !scan.is_year(i + 1) { push_leg(out, scan.tok_span(yi, extend_of_on_title(scan, i + 1).unwrap_or(i + 1)), LegCite::Titled { year: Some(y_sp), jur_paren: None, authority: leg_authority(w) }, y_num, "title_year_statute_grammar"); }
                    break;
                }
                words += 1; i += 1;
            } else if t.kind == TokKind::Dash && words > 0 { i += 1; } else { break; }
        }
    }
}

/// Pass 3: Capitalized-anchor legislative forms.
fn parse_cap_anchored_legislation(scan: &DocScan<'_>, options: &Options, jm: JurMask, out: &mut ParseOutput) {
    const LEG_WANT_CAP: u32 = sflags::LEG_CAP_TRIG | sflags::LEG_NOUN | sflags::SERIES | sflags::SUBSIDIARY | sflags::TREATY_SERIES;
    let (voc, toks, prio_root) = (vocab(), &scan.tokens, options.jurisdiction_priority.first().map(|j| j.split('-').next().unwrap_or(j)));
    let (mut hk_scope, mut nz_scope, mut ph_scope, mut seen_scoped_mask, mut skip_until) = (None, None, None, 0u8, 0usize);
    let mut has_hk = || *hk_scope.get_or_insert_with(|| prio_root == Some("hk") || scan.text.contains("Hong Kong") || scan.text.contains("HKSAR") || scan.text.contains("HKBOR"));
    let mut has_nz = || *nz_scope.get_or_insert_with(|| prio_root == Some("nz") || scan.text.contains("New Zealand") || scan.text.contains("NZHC") || scan.text.contains("NZCA") || scan.text.contains("NZSC"));
    let mut has_ph = || *ph_scope.get_or_insert_with(|| prio_root == Some("ph") || ["Philippines", "Batas Pambansa", "SCRA", "G.R. No."].iter().any(|k| scan.text.contains(k)));
    crate::v2::parse::ensure_cap_tags(scan, out);
    for (cap_i, &ci_u32) in scan.cap_tokens.iter().enumerate() {
        let ci = ci_u32 as usize;
        if ci < skip_until { continue; }
        let (ctok, cflags) = (toks[ci], out.cap_flags[cap_i]);
        let is_dotted_initial = ctok.len == 1 && ctok.has(tf::ALL_UPPER) && scan.is_kind(ci + 1, TokKind::Dot) && is_same_line(scan, ci + 1);
        let is_upper_notice = is_upper_range(scan, ci, 2, 6) && toks.get(ci + 1).is_some_and(|t| t.len == 6 && t.slice(scan.text) == "Notice");
        if (cflags & LEG_WANT_CAP) == 0 && !is_dotted_initial && !is_upper_notice { continue; }
        let cw = ctok.slice(scan.text);
        if is_upper_notice {
            let p = skip_no_opt(scan, ci + 2, NO_KW);
            if scan.is_num_le(p, 6) && !scan.is_year(p) {
                let end_i = p + 1 + usize::from(toks.get(p + 1).is_some_and(|t| !t.has(tf::SPACE_BEFORE) && t.kind == TokKind::Word && t.len <= 2 && t.has(tf::ALL_UPPER)));
                push_sub(out, scan.tok_span(ci, end_i), (scan.tok_span(ci, ci + 2), scan.tok_span(p, end_i)), (None, None), Authority::Regulation, "commonwealth_subsidiary_grammar"); skip_until = end_i; continue;
            }
        }
        if (cflags & sflags::LEG_CAP_TRIG) != 0 { if let Some(end_i) = parse_cap_triggers(scan, &mut TrigCtx { jm, prio_root, out, seen_scoped_mask: &mut seen_scoped_mask, has_hk: &mut has_hk, has_nz: &mut has_nz }, ci, cw) { skip_until = end_i; continue; } }
        if cw.len() <= 2 && ctok.has(tf::ALL_UPPER) && is_tight_num_le(scan, ci + 1, 4) && !scan.is_year(ci + 1) && is_same_line(scan, ci + 2) && tok_word_eq(scan, ci + 2, "LFN") && scan.is_year(ci + 3) { push_leg(out, scan.tok_span(ci, ci + 4), LegCite::Cap { chapter: scan.tok_span(ci, ci + 2), year: Some(toks[ci + 3].span()), authority: Authority::Statute }, parse_year_i32(toks[ci + 3].slice(scan.text)), "cap_statute_grammar"); skip_until = ci + 4; continue; }
        if (cflags & (sflags::LEG_CAP_TRIG | sflags::SERIES)) != 0 && matches_ascii_ci(cw, &["cap", "chap", "chapitre", "chapter"]) { if let Some((end_i, span, leg, yn)) = parse_cap_at(scan, ci, true) { push_leg(out, span, leg, yn, "cap_statute_grammar"); skip_until = end_i; continue; } }
        if (cflags & LEG_WANT_CAP) == 0 && !is_dotted_initial { continue; }
        if cflags & sflags::TREATY_SERIES != 0 || is_dotted_initial {
            if let Some((y_sp, y_num, ser_end)) = voc.match_surface(scan, ci, sflags::TREATY_SERIES).and_then(|(se, _)| scan.tok_year(se).map(|(ys, yn)| (ys, yn, se))) {
                let p = if scan.is_kind(ser_end + 1, TokKind::Slash) { ser_end + 2 } else { skip_no_opt(scan, ser_end + 1, NO_KW) };
                if scan.is_num_le(p, 5) { push_leg(out, scan.tok_span(ci, p + 1), LegCite::Treaty { series: Some(scan.tok_span(ci, ser_end)), volume: None, number: Some(toks[p].span()), year: Some(y_sp) }, y_num, "treaty_grammar"); skip_until = p + 1; continue; }
            }
        }
        if cflags & sflags::SERIES != 0 || is_dotted_initial { if let Some(e) = parse_series_at(scan, prio_root, jm, ci, out, &mut has_ph) { skip_until = e; continue; } }
        if jm.has(JurMask::PH) && has_ph() && (cflags & sflags::LEG_CAP_TRIG != 0 || is_dotted_initial) { if let Some(e) = parse_ph_order_at(scan, ci, cw, out) { skip_until = e; continue; } }
        if cflags & sflags::SUBSIDIARY != 0 || is_dotted_initial {
            if let Some((ser_end, _)) = voc.match_surface(scan, ci, sflags::SUBSIDIARY) {
                let ser_txt = scan.tok_span(ci, ser_end).slice(scan.text);
                let skip_sub = (matches_ascii_ci(ser_txt.trim_end_matches('.'), &["AR", "A.R"]) && (scan.is_kind(ser_end, TokKind::Dot) || scan.is_word_any(ser_end, NO_KW) || toks.get(ser_end).is_some_and(|t| !t.has(tf::SPACE_BEFORE) && t.kind == TokKind::Number)))
                    || (matches!(ser_txt.trim_end_matches('.'), "FR" | "F.R") && (prio_root == Some("lk") || (ci > 0 && matches!(toks[ci - 1].kind, TokKind::Slash | TokKind::Dot))))
                    || (ci >= 2 && toks[ci - 1].kind == TokKind::Comma && scan.is_word_any(ci - 2, &["repealed", "revoked", "abrog\u{00e9}", "abroge"]))
                    || (ci >= 1 && scan.is_word_any(ci - 1, &["repealed", "revoked", "abrog\u{00e9}", "abroge"]))
                    || (ser_txt.eq_ignore_ascii_case("TR") && !scan.is_kind(ser_end, TokKind::Slash))
                    || (ser_txt.eq_ignore_ascii_case("SO") && !scan.is_kind(ser_end, TokKind::Slash) && !toks.get(ser_end + 1).is_some_and(|t| t.kind == TokKind::LParen || t.slice(scan.text).eq_ignore_ascii_case("dated")));
                if !skip_sub { if let Some((e, ..)) = emit_sub_at(scan, out, ci, ser_end, ser_txt) { skip_until = e; continue; } }
            }
        }
        let is_extra = (cflags & sflags::LEG_CAP_TRIG != 0) && matches_ascii_ci(cw, EXTRA_NUM_NOUNS);
        if cflags & sflags::LEG_NOUN != 0 || is_extra { if let Some(e) = parse_leg_noun_at(scan, jm, ci, cw, is_extra, out) { skip_until = e; } }
    }
}

const UN_DOC_PFX: &[&str] = &["A", "E", "S", "ST", "CEDAW", "CCPR", "CRC", "CAT", "CERD", "CESCR", "CMW", "CRPD", "UNHCR", "FCCC", "WT", "CM", "AG", "CAB", "OAU", "AU"];
const UN_DOC_SUB: &[&str] = &["RES", "Res", "CN", "HRC", "CONF", "C", "GC", "DS", "CP", "AI", "SGB", "IC", "AC", "PV", "P", "LEG"];
const TREATY_ABBREVS: &[&str] = &["ICCPR", "TFEU", "TEU", "UDHR", "UNCLOS", "ICESCR", "CEDAW", "TRIPS", "GATT", "ECHR"];
struct TrigCtx<'a> { jm: JurMask, prio_root: Option<&'a str>, out: &'a mut ParseOutput, seen_scoped_mask: &'a mut u8, has_hk: &'a mut dyn FnMut() -> bool, has_nz: &'a mut dyn FnMut() -> bool }

fn try_un_doc_or_res(scan: &DocScan<'_>, out: &mut ParseOutput, ci: usize, cw: &str) -> Option<usize> {
    let (toks, ctok) = (&scan.tokens, scan.tokens[ci]);
    let res_i = match cw {
        "Security" if scan.is_word_ci(ci + 1, "Council") && scan.is_word_any(ci + 2, RES_KW) => Some(ci + 2),
        "UNGA" | "GA" | "SC" if scan.is_word_any(ci + 1, RES_KW) => Some(ci + 1),
        "G" | "S" => eat_dotted_req(scan, ci, if cw == "G" { b"GA" } else { b"SC" }, false).filter(|&k| toks.get(k - 1).is_some_and(|t| t.kind == TokKind::Dot) && scan.is_word_any(k, RES_KW)),
        "Resolution" if scan.is_num_le(ci + 1, 5) && scan.is_kind(ci + 2, TokKind::LParen) && scan.is_kind(ci + 4, TokKind::RParen) && (toks[ci + 3].has(tf::IS_YEAR) || is_roman_tok(scan, ci + 3)) => Some(ci),
        _ => None,
    };
    if let Some(ri) = res_i.filter(|&ri| scan.is_num_le(scan.skip_dot(ri + 1), 5)) {
        let p = scan.skip_dot(ri + 1);
        let (mut e, mut yr) = (p + 1, (None, None));
        if is_tight(scan, e, TokKind::Slash) && scan.is_kind(e + 1, TokKind::Number) { e += 2; }
        else if let Some(c) = scan.is_kind(e, TokKind::LParen).then(|| close_le(scan, e, if cw == "UNGA" { 3 } else { 2 })).flatten().filter(|&c| cw == "UNGA" || (c == e + 2 && (toks[e + 1].has(tf::IS_YEAR) || is_roman_numeral(toks[e + 1].slice(scan.text))))) { yr = opt_yr(scan.tok_year(e + 1)); e = c + 1; }
        push_sub(out, scan.tok_span(ci, e), (scan.tok_span(ci, ri + 1), scan.tok_span(p, e)), yr, Authority::GovernmentDocument, if cw == "UNGA" { "commonwealth_subsidiary_grammar" } else { "international_grammar" });
        return Some(e);
    }
    let un_doc_dot = (cw == "U").then(|| eat_dotted_req(scan, ci, b"UN", false)).flatten().filter(|&k| scan.is_word_ci(k, "Doc")).map(|k| scan.skip_dot(k + 1));
    let ds = if ci > 0 && !ctok.has(tf::SPACE_BEFORE) && matches!(toks[ci - 1].kind, TokKind::Slash | TokKind::OtherPunct) { return None; }
        else if cw == "UN" && scan.is_word_ci(ci + 1, "Doc") { scan.skip_dot(ci + 2) }
        else if let Some(d) = un_doc_dot { d }
        else if (UN_DOC_PFX.contains(&cw) && is_tight(scan, ci + 1, TokKind::Slash) && toks.get(ci + 2).is_some_and(|t| UN_DOC_SUB.contains(&t.slice(scan.text)) || (matches!(cw, "A" | "E" | "S") && is_tight_num_le(scan, ci + 2, 3)))) || (cw == "ICC" && is_tight(scan, ci + 1, TokKind::Dash) && tok_word_eq(scan, ci + 2, "ASP") && scan.is_kind(ci + 3, TokKind::Slash)) { ci } else { return None; };
    let (mut p, mut slashes) = (ds, 0usize);
    while p < toks.len() && p < ds + 18 && (p == ds || !toks[p].has(tf::BLANK_LINE_BEFORE)) {
        if p > ds && toks[p].has(tf::SPACE_BEFORE) && !(p == ds + 2 && toks[p - 1].kind == TokKind::Slash) && !(p == ds + 3 && tok_word_eq(scan, ds + 2, "PV") && toks[p].kind == TokKind::Number) { break; }
        match toks[p].kind {
            TokKind::Slash => { slashes += 1; p += 1; }
            TokKind::Word | TokKind::Number | TokKind::Dot | TokKind::Dash => p += 1,
            TokKind::LParen if p > ds && !toks[p].has(tf::SPACE_BEFORE) => match close_le(scan, p, 3) { Some(c) => p = c + 1, None => break },
            _ => break,
        }
    }
    if slashes < if cw == "UN" || un_doc_dot.is_some() || matches!(cw, "CM" | "AG") || (cw == "S" && tok_word_eq(scan, ds + 2, "PV")) { 1 } else { 2 } || p <= ds + 2 { return None; }
    while p > ds && toks[p - 1].kind == TokKind::Dot { p -= 1; }
    push_sub(out, scan.tok_span(ci, p), (scan.tok_span(ci, ds + 1), scan.tok_span(ds, p)), (None, None), Authority::GovernmentDocument, "international_grammar");
    Some(p)
}

fn try_hs_bill(scan: &DocScan<'_>, out: &mut ParseOutput, ci: usize, cw: &str) -> Option<usize> {
    if match_pat(scan, ci + 1, &[Pat::TightSym(TokKind::Dot), Pat::TightUpper(1, 1)]).is_none() || !tok_eq_any(scan, ci + 2, &["B", "R"]) { return None; }
    let (mut bp, is_hr_plain) = (skip_tight_dot(scan, ci + 3), cw == "H" && tok_word_eq(scan, ci + 2, "R") && skip_tight_dot(scan, ci + 3) == ci + 4);
    if !is_hr_plain { bp = skip_no_opt(scan, bp, NO_KW); }
    if !scan.is_num_le(bp, 5) || !is_same_line(scan, bp) || (!is_hr_plain && scan.is_kind(bp + 1, TokKind::Slash)) { return None; }
    let span = scan.tok_span(ci, bp + 1);
    push_bill(out, span, span, (None, None), "us_state_code_grammar"); Some(bp + 1)
}

fn try_fed_rule(scan: &DocScan<'_>, out: &mut ParseOutput, ci: usize) -> Option<usize> {
    if !is_tight_dot(scan, ci + 1) || !scan.is_word_ci(ci + 2, "r") || !is_tight_dot(scan, ci + 3) || !scan.is_word_any(ci + 4, &["civ", "crim", "app", "bankr", "evid"]) { return None; }
    let mut p = skip_tight_dot(scan, ci + 5);
    if scan.is_word_ci(p, "p") { p = skip_tight_dot(scan, p + 1); }
    let ser_sp = scan.tok_span(ci, p);
    let Some((sec_end, sec_sp)) = parse_section_number(scan, p) else { push_leg(out, ser_sp, LegCite::Titled { year: None, jur_paren: None, authority: Authority::CourtRule }, None, "court_rules_grammar"); return Some(p); };
    Some(emit_rule_pins(scan, out, RulePin { core_sp: ser_sp, full_start: scan.tokens[ci].start as usize, style: Some(ser_sp), pcs_start: sec_sp.start as usize, pin_kind: PinpointKind::Rule, first_pin: sec_sp, sec_end, allow_comma: true, max_extra: 6, reject_year: true }, CiteKind::Leg(LegCite::Titled { year: None, jur_paren: None, authority: Authority::CourtRule }), "court_rules_grammar"))
}

fn try_us_state_code(scan: &DocScan<'_>, jm: JurMask, out: &mut ParseOutput, ci: usize) -> Option<usize> {
    if !jm.has(JurMask::US) { return None; }
    let mut sp = skip_tight_dot(scan, ci + 1);
    if scan.is_word_any(sp, &["ann", "annotated", "supp"]) { sp = skip_tight_dot(scan, sp + 1); }
    if let Some(p2) = scan.skip_label_dot(sp, &["ch", "chap", "tit", "title", "art", "pt"]).filter(|&p2| scan.is_kind(p2, TokKind::Number)) { sp = scan.skip_comma(p2 + 1); }
    let ((sec_end, section), ts) = (parse_sec_sym_code(scan, sp)?, walk_title_back(scan, ci));
    if ts >= ci { return None; }
    push_leg(out, scan.tok_span(ts, sec_end), LegCite::Code { volume: None, series: scan.tok_span(ts, sp - usize::from(scan.tokens[sp - 1].kind == TokKind::Comma)), section, authority: Authority::Statute }, None, "us_state_code_grammar");
    Some(sec_end)
}

fn parse_cap_triggers(scan: &DocScan<'_>, ctx: &mut TrigCtx<'_>, ci: usize, cw: &str) -> Option<usize> {
    use Pat::{Lit, LitAny, Num, OptNo, OptSym, Sym, TightSym, Year, Yr2Or4};
    use TokKind::{Comma, Dash, Dot, LParen, RParen, Slash};
    if let Some(e) = try_un_doc_or_res(scan, ctx.out, ci, cw) { return Some(e); }
    let (toks, ctok, jm, prio_root, out) = (&scan.tokens, scan.tokens[ci], ctx.jm, ctx.prio_root, &mut *ctx.out);
    match cw {
        "General" if scan.is_word_ci(ci + 1, "Comment") => { let p = skip_no_opt(scan, ci + 2, NO_KW); scan.is_num_le(p, 4).then(|| { push_sub(out, scan.tok_span(ci, p + 1), (scan.tok_span(ci, ci + 2), toks[p].span()), (None, None), Authority::GovernmentDocument, "international_grammar"); p + 1 }) }
        "General" if scan.is_word_ci(ci + 1, "Assembly") && scan.is_word_any(ci + 2, &["res", "resolution", "resolutions"]) => emit_sub_at(scan, out, ci, ci + 3, "General Assembly Resolution").map(|(e, _, y_sp, y_num)| if scan.is_word_ci(ci + 2, "resolutions") { emit_plural_siblings(scan, out, e, SiblingSpec { y_sp, y_num, auth: Authority::GovernmentDocument, reason: "international_grammar", slash_mode: true, bill_mode: false }) } else { e }),
        "Pub" if tok_word_eq(scan, ci + 2, "L") => match_pat(scan, ci + 1, &[TightSym(Dot), Lit("L"), OptSym(Dot), OptNo, Num(1, 5), Sym(Dash), Num(1, 5)]).map(|(mut e, _, _)| {
            let (num_sp, q) = (scan.tok_span(e - 3, e), scan.skip_comma(e));
            if scan.is_kind(q, TokKind::Number) && tok_word_eq(scan, q + 1, "Stat") { let q2 = scan.skip_dot(q + 2); if scan.is_kind(q2, TokKind::Number) { e = q2 + 1; } }
            let (e, y_sp, y_num) = eat_opt_paren_year(scan, e);
            push_leg(out, scan.tok_span(ci, e), cs_c(scan.tok_span(ci, ci + 3), y_sp, Some(num_sp), None, Authority::Statute), y_num, "statute_grammar"); e
        }),
        "Government" if scan.is_word_ci(ci + 1, "Notice") => emit_sub_at(scan, out, ci, ci + 2, "Government Notice").map(|r| r.0),
        "Hansard" | "Parliamentary" | "House" if cw == "Hansard" || (cw == "Parliamentary" && scan.is_word_ci(ci + 1, "Debates")) || (cw == "House" && scan.is_word_ci(ci + 1, "of") && tok_eq_any(scan, ci + 2, &["Commons", "Lords", "Representatives"]) && scan.is_word_ci(ci + 3, "Debates")) => parse_hansard_tail(scan, ci).map(|(e, year, y_num)| { out.cites.push(ParsedCite::new(scan.tok_span(ci, e), CiteKind::Sec(SecCite::Report { body: None, number: None, year, authority: Authority::Debate }), y_num, "foreign_parliamentary_grammar")); e }),
        "D\u{00e1}il" | "Dail" | "Seanad" if (cw != "Seanad" && (scan.is_word_any(ci + 1, DEB_KW) || (scan.is_word_any(ci + 1, &["\u{00e9}ireann", "eireann"]) && scan.is_word_any(ci + 2, DEB_KW)))) || (cw == "Seanad" && scan.is_word_any(ci + 1, DEB_KW)) => parse_hansard_tail(scan, ci).map(|(e, y_sp, y_num)| { let span = scan.tok_span(ci - usize::from(ci > 0 && scan.is_num_le(ci - 1, 4) && is_same_line(scan, ci - 1)), e); push_sub(out, span, (scan.tok_span(ci, ci + 2), span), (y_sp, y_num), Authority::Debate, "parliamentary_grammar"); e }),
        "Journal" if scan.is_word_ci(ci + 1, "Officiel") => {
            let k = scan_to_pred(scan, ci + 2, ci + 15, |p| matches!(toks[p].kind, TokKind::Comma | TokKind::Semi));
            if !scan.is_kind(k, TokKind::Comma) || !scan.is_num_le(k + 1, 2) { return None; }
            let d = k + 2 + usize::from(toks.get(k + 2).is_some_and(|t| !t.has(tf::SPACE_BEFORE) && matches_ascii_ci(t.slice(scan.text), &["er", "st", "nd", "rd", "th"])));
            let (y_sp, y_num) = scan.is_kind(d, TokKind::Word).then(|| scan.tok_year(d + 1)).flatten()?;
            let e = eat_comma_pg(scan, d + 2);
            push_sub(out, scan.tok_span(ci, e), (scan.tok_span(ci, k), scan.tok_span(k + 1, e)), (Some(y_sp), y_num), Authority::Regulation, "commonwealth_subsidiary_grammar"); Some(e)
        }
        "Bulletin" if scan.is_word_ci(ci + 1, "of") => {
            let mut k = ci + 2;
            while k < toks.len() && k <= ci + 16 && !toks[k].has(tf::BLANK_LINE_BEFORE) && !scan.is_word_any(k, NO_KW) { if matches!(toks[k].kind, TokKind::Semi | TokKind::Dot) { return None; } k += 1; }
            let (e, num_sp, y_sp, y_num) = (k < toks.len() && scan.is_word_any(k, NO_KW)).then(|| parse_subsidiary_tail(scan, k, "Bulletin")).flatten()?;
            let mut tc = TokCur::new(scan, e);
            let e = if scan.is_kind(e, TokKind::Comma) && scan.is_word_any(e + 1, &["p", "pp"]) && tc.eat_page_trail() { tc.i } else { e };
            push_sub(out, scan.tok_span(ci, e), (scan.tok_span(ci, k), num_sp), (y_sp, y_num), Authority::Regulation, "commonwealth_subsidiary_grammar"); Some(e)
        }
        "COM" | "SEC" | "Sec" | "C" => {
            let p = ci + 1 + usize::from(cw == "Sec" && scan.is_kind(ci + 1, Dot));
            let hit = if cw == "COM" { match_pat(scan, p, &[Sym(LParen), Yr2Or4, Sym(RParen), OptSym(Comma), Num(1, 5)]).or_else(|| match_pat(scan, p, &[Sym(Slash), Year, Sym(Slash), Num(1, 5)])) } else if cw != "C" || is_tight(scan, p, LParen) { match_pat(scan, p, &[Sym(LParen), Year, Sym(RParen), OptSym(Comma), Num(1, 5)]) } else { None };
            hit.map(|(e, _, yn)| { let end_i = e + usize::from(scan.is_word_ci(e, "final")); push_leg(out, scan.tok_span(ci, end_i), LegCite::Eu { series: ctok.span(), number: scan.tok_span(p, end_i), authority: Authority::Bill }, yn, "foreign_statute_grammar"); end_i })
        }
        "Direttiva" => match_pat(scan, ci + 1, &[Num(1, 4), Sym(Slash), Num(1, 4), Sym(Slash), LitAny(&["CE", "EU", "EC", "CEE", "UE"])]).map(|(e, _, _)| { push_leg(out, scan.tok_span(ci, e), LegCite::Eu { series: ctok.span(), number: scan.tok_span(ci + 1, e), authority: Authority::Statute }, parse_year_i32(toks[ci + 1].slice(scan.text)), "foreign_statute_grammar"); e }),
        "Practice" if scan.is_word_ci(ci + 1, "Direction") => {
            let (mut p, mut saw_id) = (ci + 2, false);
            while p < toks.len() && p < ci + 10 && !toks[p].has(tf::NEWLINE_BEFORE) {
                if toks[p].kind == TokKind::Number { saw_id = true; p += 1 + usize::from(toks.get(p + 1).is_some_and(|t| !t.has(tf::SPACE_BEFORE) && t.kind == TokKind::Word && t.len <= 2)); }
                else if scan.is_word_any(p, &["no", "nos", "of"]) { p = scan.skip_dot(p + 1); }
                else if toks[p].kind == Slash && saw_id { p += 1; } else { break; }
            }
            (saw_id && p > ci + 2).then(|| { push_leg(out, scan.tok_span(ci, p), num_c(scan.tok_span(ci + 2, p), None, Authority::CourtRule), None, "numbered_statute_grammar"); p })
        }
        "Policy" if scan.is_word_any(ci + 1, NO_KW) => parse_section_number(scan, scan.skip_dot(ci + 2)).map(|(e, num_sp)| { push_leg(out, scan.tok_span(walk_title_back(scan, ci), e), num_c(num_sp, None, Authority::GovernmentDocument), None, "numbered_statute_grammar"); e }),
        "Treaty" => match_pat(scan, ci + 1, &[OptNo, Num(1, 3)]).map(|(e, _, _)| { push_leg(out, scan.tok_span(ci, e), LegCite::Treaty { series: Some(ctok.span()), volume: None, number: Some(toks[e - 1].span()), year: None }, None, "treaty_grammar"); e }),
        "Basic" if jm.has(JurMask::HK) && tok_word_eq(scan, ci + 1, "Law") && (ctx.has_hk)() && !toks.get(ci + 2).is_some_and(|t| matches_ascii_ci(t.slice(scan.text), &["drafting", "consultative", "committee"]) || (t.slice(scan.text).eq_ignore_ascii_case("reference") && scan.is_word_ci(ci + 3, "collection"))) => { *ctx.seen_scoped_mask |= 1; push_leg(out, scan.tok_span(ci, ci + 2), LegCite::Constitution { year: None }, None, "hk_instrument_grammar"); Some(ci + 2) }
        "Part" if jm.has(JurMask::CA) && tok_eq_any(scan, ci + 1, &["I", "1"]) && scan.is_word_any(ci + 2, &["of", "af"]) && scan.is_word_ci(ci + 3, "the") && scan.is_word_ci(ci + 4, "Constitution") => emit_ca_const_1982(scan, out, ci, ci + 4, false),
        "Constitution" if tok_word_eq(scan, ci + 1, "Act") => emit_ca_const_1982(scan, out, ci, ci, true),
        "Charte" if jm.has(JurMask::CA) && scan.is_word_ci(ci + 1, "canadienne") => { let p = scan_to_pred(scan, ci + 2, ci + 10, |k| !matches!(toks[k].slice(scan.text), "des" | "droits" | "et" | "libert\u{00e9}s" | "libertes")); (p >= ci + 5).then(|| { push_leg(out, scan.tok_span(ci, p), LegCite::Constitution { year: None }, None, "ca_charter_grammar"); p }) }
        "Regulation" | "Directive" | "Decision" | "Council" | "Commission" | "Common" => parse_eu_leg(scan, ci).map(|(e, full_e, series, number, y_num, authority)| { push_styled(out, scan.tok_span(ci, e), scan.tok_span(ci, full_e), None, CiteKind::Leg(LegCite::Eu { series, number, authority }), y_num, "foreign_statute_grammar"); e }),
        "Laws" => {
            if scan.is_word_ci(ci + 1, "of") && !(ci > 0 && scan.is_word_any(ci - 1, &["revised", "the"])) && !out.cites.iter().any(|prev| matches!(prev.kind, CiteKind::Leg(LegCite::Cap { .. })) && (prev.span.end as usize) <= (ctok.start as usize) && (ctok.start as usize) - (prev.span.end as usize) <= 36) {
                if let Some((yp, (y_sp, y_num))) = extend_of_on_title(scan, ci + 1).map(|e| scan.skip_comma(e)).and_then(|yp| scan.tok_year(yp).map(|yr| (yp, yr))) { push_leg(out, scan.tok_span(ci, yp + 1), LegCite::Titled { year: Some(y_sp), jur_paren: None, authority: Authority::Statute }, y_num, "commonwealth_subsidiary_grammar"); return Some(yp + 1); }
            }
            try_us_state_code(scan, jm, out, ci)
        }
        "OJ" | "O" | "Official" => parse_oj(scan, ci).map(|(e, span, series, number, y_num)| { push_leg(out, span, LegCite::Eu { series, number, authority: Authority::Statute }, y_num, "foreign_statute_grammar"); e })
            .or_else(|| if cw == "O" && jm.has(JurMask::CA) { eat_dotted_req(scan, ci, b"OC", false).and_then(|p| emit_oic(scan, out, ci, p)) } else { None })
            .or_else(|| if cw == "Official" && not_blank(scan, ci + 1) && scan.is_word_ci(ci + 1, "gazette") { emit_sub_at(scan, out, ci, ci + 2, "Official Gazette").map(|r| r.0) } else { None }),
        "Order" if jm.has(JurMask::CA) && scan.is_word_ci(ci + 1, "in") && scan.is_word_ci(ci + 2, "council") => emit_oic(scan, out, ci, ci + 3),
        "OC" if jm.has(JurMask::CA) => emit_oic(scan, out, ci, ci + 1),
        "S" => toks.get(ci + 2).is_some_and(|t| !t.has(tf::SPACE_BEFORE)).then(|| match_pat(scan, ci + 1, &[TightSym(Dot), Lit("No"), OptSym(Dot), Num(1, 6), TightSym(LParen), Lit("E"), Sym(RParen)])).flatten().map(|(e, _, _)| { push_sub(out, scan.tok_span(ci, e), (scan.tok_span(ci, ci + 3), scan.tok_span(e - 4, e)), (None, None), Authority::Regulation, "commonwealth_subsidiary_grammar"); e }).or_else(|| try_hs_bill(scan, out, ci, cw)),
        "H" => try_hs_bill(scan, out, ci, cw),
        "F" => try_fed_rule(scan, out, ci),
        "Loi" | "D\u{00e9}cret" | "Decret" | "Ley" | "Legge" | "Law" | "Decree" => {
            if scan.is_word_any(ci + 1, &["no", "n", "num"]) {
                let p = skip_punct_dots(scan, ci + 2); let has_dash = is_tight(scan, p + 1, Dash) && scan.is_kind(p + 2, TokKind::Number);
                if scan.is_num_le(p, 5) && (!matches!(cw, "Law" | "Decree") || has_dash) { let (e, y_num) = (p + if has_dash { 3 } else { 1 }, (has_dash && scan.is_year(p)).then(|| parse_year_i32(toks[p].slice(scan.text))).flatten()); push_leg(out, scan.tok_span(ci, e), num_c(scan.tok_span(p, e), None, Authority::Statute), y_num, "numbered_statute_grammar"); return Some(e); }
            }
            (cw == "Loi" && jm.has(JurMask::CA)).then(|| match_pat(scan, ci + 1, &[Lit("constitutionnelle"), Lit("de"), Year])).flatten().map(|(e, year, yn)| { push_leg(out, scan.tok_span(ci, e), LegCite::Constitution { year }, yn, "ca_charter_grammar"); e })
        }
        "SB" | "HB" | "AB" | "HR" if (jm.has(JurMask::US) || jm.has(JurMask::NG)) && !(ci > 0 && !ctok.has(tf::SPACE_BEFORE) && matches!(toks[ci - 1].kind, TokKind::Word | TokKind::Number)) => {
            let has_dc = toks.get(ci + 1).is_some_and(|t| matches!(t.kind, Dot | TokKind::Colon) && !t.has(tf::SPACE_BEFORE));
            let bp = skip_no_opt(scan, ci + 1 + usize::from(has_dc && matches!(cw, "HB" | "SB")), NO_KW);
            let ok = ((jm.has(JurMask::US) && prio_root.is_none_or(|r| r == "us")) || (has_dc && matches!(cw, "HB" | "SB"))) && toks.get(bp).is_some_and(|t| t.kind == TokKind::Number && t.len <= 5 && (t.has(tf::SPACE_BEFORE) || has_dc) && !t.has(tf::NEWLINE_BEFORE)) && !toks.get(bp + 1).is_some_and(|t| t.kind == Slash || (!t.has(tf::SPACE_BEFORE) && t.kind == TokKind::Word));
            ok.then(|| { let span = scan.tok_span(ci, bp + 1); push_bill(out, span, span, (None, None), "us_state_code_grammar"); bp + 1 })
        }
        "Bill" | "Bills" => {
            let bp_opt = scan.skip_label_dot(ci + 1, NO_KW);
            let (has_bill_no, bp, chamber_pre) = (bp_opt.is_some(), bp_opt.unwrap_or(ci + 1), ci > 0 && scan.is_word_any(ci - 1, &["senate", "house", "assembly", "private", "public"]));
            let followed_yr_list = toks.get(bp + 1).is_some_and(|nx| (nx.kind == Comma && walk_title_back(scan, ci) == ci) || (nx.kind == LParen && scan.is_year(bp + 2)));
            let alnum_bill = has_bill_no && is_upper_range(scan, bp, 1, 2) && is_tight_num_le(scan, bp + 1, 5);
            if alnum_bill || (!(!has_bill_no && cw == "Bill" && !chamber_pre && !followed_yr_list && scan.is_year(bp) && walk_title_back(scan, ci) < ci) && scan.is_num_le(bp, 5) && is_same_line(scan, bp) && (has_bill_no || !scan.is_year(bp) || followed_yr_list)) {
                let bill_end = bp + 1 + usize::from(alnum_bill);
                let (mut e, mut y_sp, mut y_num) = eat_opt_paren_year(scan, bill_end);
                if y_sp.is_none() && !alnum_bill { if let Some((ys, yn)) = scan.tok_year(bp) { y_sp = Some(ys); y_num = yn; } }
                push_bill(out, scan.tok_span(ci - usize::from(chamber_pre), e), scan.tok_span(bp, bill_end), (y_sp, y_num), "ca_statute_grammar");
                if cw == "Bills" || (has_bill_no && scan.is_word_ci(ci + 1, "nos")) { e = emit_plural_siblings(scan, out, e, SiblingSpec { y_sp, y_num, auth: Authority::Bill, reason: "ca_statute_grammar", slash_mode: false, bill_mode: true }); }
                return Some(e);
            }
            if cw == "Bill" && tok_eq_any(scan, ci + 1, &["C", "S"]) && scan.is_kind(ci + 2, Dash) && scan.is_kind(ci + 3, TokKind::Number) {
                let (core, mut e) = (scan.tok_span(ci, ci + 4), ci + 4);
                if scan.is_kind(ci + 4, Comma) && tok_word_eq(scan, ci + 5, "An") && tok_word_eq(scan, ci + 6, "Act") { let q = scan_to_pred(scan, ci + 7, toks.len(), |k| matches!(toks[k].kind, Dot | TokKind::Semi)); if q > ci + 7 { e = q; } }
                push_styled(out, core, scan.tok_span(ci, e), None, CiteKind::Leg(LegCite::Bill { bill: scan.tok_span(ci + 1, ci + 4), session: None, year: None }), None, "ca_statute_grammar"); return Some(e);
            }
            if !jm.has(JurMask::NZ) || cw != "Bill" { return None; }
            let mut p = ci + 1;
            if let Some(c) = close_paren_within(scan, p, 4).filter(|_| scan.is_word_ci(p + 1, "no")) { p = c + 1; }
            let (p, y_sp, y_num) = scan.tok_year(p).map_or((p, None, None), |(ys, yn)| (p + 1, Some(ys), yn));
            match_pat(scan, p, &[Sym(LParen), Num(1, 4), Sym(Dash), Num(1, 2), Sym(RParen)]).map(|(e, _, _)| { let (core, ts) = (scan.tok_span(ci, e), walk_title_back(scan, ci)); push_styled(out, core, scan.tok_span(ts, e), (ts < ci).then(|| scan.tok_span(ts, ci)), CiteKind::Leg(LegCite::Bill { bill: core, session: None, year: y_sp }), y_num, "nz_bill_grammar"); e })
        }
        "CPR" | "FPR" | "CrPR" | "CrimPR" | "UCPR" | "SCR" | "HCR" | "DCR" | "BL" | "BOR" | "BoR" => {
            let (is_nz_abbr, is_hk_abbr) = (matches!(cw, "HCR" | "DCR"), matches!(cw, "BL" | "BOR" | "BoR"));
            if if is_nz_abbr { !jm.has(JurMask::NZ) || (ci > 0 && toks[ci - 1].kind == LParen) || !(ctx.has_nz)() } else { is_hk_abbr && (!jm.has(JurMask::HK) || !(ctx.has_hk)()) } { return None; }
            let (p, lead_pk) = if let Some(np) = scan.skip_label_dot(ci + 1, &["part", "pt"]) { (np, Some(PinpointKind::Part)) } else if let Some(np) = scan.skip_label_dot(ci + 1, &["o", "order"]) { (np, Some(PinpointKind::Order)) } else if let Some(np) = scan.skip_label_dot(ci + 1, &["r", "rule"]) { (np, None) } else { (ci + 1, None) };
            let (bit, auth, diag) = match cw { "BL" => (1u8, Authority::Constitution, "hk_instrument_grammar"), "BOR" | "BoR" => (2, Authority::Statute, "hk_instrument_grammar"), "HCR" => (4, Authority::CourtRule, "nz_rule_grammar"), "DCR" => (8, Authority::CourtRule, "nz_rule_grammar"), _ => (0, Authority::CourtRule, "court_rules_grammar") };
            let st_sp = ctok.span();
            if let Some((sec_end, sec_span)) = (!(scan.is_year(p) && p == ci + 1)).then(|| parse_section_number(scan, p)).flatten() {
                let is_repeat = bit != 0 && (*ctx.seen_scoped_mask & bit != 0);
                *ctx.seen_scoped_mask |= bit;
                let kind = if is_repeat { CiteKind::Ref(RefCite::PreOfNamed { authority: auth }) } else { CiteKind::Leg(LegCite::Titled { year: None, jur_paren: None, authority: auth }) };
                return Some(emit_rule_pins(scan, out, RulePin { core_sp: st_sp, full_start: ctok.start as usize, style: Some(st_sp), pcs_start: toks[ci + 1].start as usize, pin_kind: lead_pk.unwrap_or(if is_hk_abbr { PinpointKind::Article } else { PinpointKind::Rule }), first_pin: sec_span, sec_end, allow_comma: false, max_extra: 1, reject_year: false }, kind, diag));
            }
            (matches!(cw, "BoR" | "BOR") && !scan.is_kind(ci + 1, TokKind::Number)).then(|| { let is_repeat = *ctx.seen_scoped_mask & 2 != 0; *ctx.seen_scoped_mask |= 2; push_styled(out, st_sp, st_sp, Some(st_sp), if is_repeat { CiteKind::Ref(RefCite::PreOfNamed { authority: Authority::Statute }) } else { CiteKind::Leg(LegCite::Titled { year: None, jur_paren: None, authority: Authority::Statute }) }, None, "hk_instrument_grammar"); ci + 1 })
        }
        "Rule" | "Rules" if ci > 0 && !scan.is_year(ci + 1) => {
            let direct = tok_eq_any(scan, ci - 1, &["Staff", "Court", "Procedure", "Family", "Criminal", "Civil", "Federal"]);
            let comma_cr = ci >= 4 && toks[ci - 1].kind == Comma && scan.is_word_ci(ci - 2, "court") && scan.is_word_ci(ci - 3, "of") && scan.is_word_ci(ci - 4, "rules");
            let (sec_end, sec_span) = (direct || comma_cr).then(|| parse_section_number(scan, ci + 1)).flatten()?;
            let (ts, st_end) = if comma_cr { (walk_title_back(scan, ci - 4), ci - 1) } else { (walk_title_back(scan, ci), ci + 1) };
            let (st_sp, st_txt) = (scan.tok_span(ts, st_end), scan.tok_span(ts, st_end).slice(scan.text));
            if st_txt.contains("High Court Rule") { *ctx.seen_scoped_mask |= 4; } else if st_txt.contains("District Court Rule") { *ctx.seen_scoped_mask |= 8; }
            let (core_sp, style, pcs_start) = if comma_cr { (st_sp, None, ctok.start as usize) } else { (ByteSpan::default(), Some(st_sp), sec_span.start as usize) };
            let new_end = emit_rule_pins(scan, out, RulePin { core_sp, full_start: toks[ts].start as usize, style, pcs_start, pin_kind: PinpointKind::Rule, first_pin: sec_span, sec_end, allow_comma: true, max_extra: 6, reject_year: true }, CiteKind::Leg(LegCite::Titled { year: None, jur_paren: None, authority: Authority::CourtRule }), if st_txt.contains("Court Rule") && (ctx.has_nz)() { "nz_rule_grammar" } else { "court_rules_grammar" });
            if !comma_cr { if let Some(last) = out.cites.last_mut() { last.span = last.full_span; } }
            Some(new_end)
        }
        "Code" | "Stat" | "Statutes" => try_us_state_code(scan, jm, out, ci),
        _ if cw.eq_ignore_ascii_case("fed") => try_fed_rule(scan, out, ci),
        _ if cw.eq_ignore_ascii_case("title") && scan.is_num_le(ci + 1, 2) => { let (ser_end, _) = vocab().match_surface(scan, ci + 2, sflags::SERIES)?; let (ser_sp, vol_sp) = (scan.tok_span(ci + 2, ser_end), toks[ci + 1].span()); is_us_code_ser(ser_sp.slice(scan.text), false).then(|| { push_leg(out, scan.tok_span(ci, ser_end), LegCite::Code { volume: Some(vol_sp), series: ser_sp, section: vol_sp, authority: Authority::Statute }, None, "us_code_grammar"); ser_end }) }
        _ if jm.has(JurMask::MY) && matches_ascii_ci(cw, &["bil", "bilangan"]) => { let mp = scan.skip_dot(ci + 1); (!scan.is_year(mp)).then(|| match_pat(scan, mp, &[Num(1, 4), Lit("tahun"), Year])).flatten().map(|(e, ys, yn)| { push_leg(out, scan.tok_span(walk_title_back(scan, ci), e), num_c(toks[mp].span(), ys, Authority::Regulation), yn, "my_statute_grammar"); e }) }
        _ if jm.has(JurMask::MY) && matches_ascii_ci(cw, &["akta", "kanun", "enakmen", "ordinan", "kaedah", "peraturan"]) => {
            if cw.eq_ignore_ascii_case("akta") && scan.is_num_le(ci + 1, 4) && !scan.is_year(ci + 1) { push_leg(out, scan.tok_span(ci, ci + 2), num_c(toks[ci + 1].span(), None, Authority::Statute), None, "my_statute_grammar"); return Some(ci + 2); }
            let (mut p, mut cap_words, auth_my) = (ci + 1 + usize::from(is_tight(scan, ci + 1, Dash) && scan.is_kind(ci + 2, TokKind::Word)) * 2, 0usize, if matches_ascii_ci(cw, &["kaedah", "peraturan"]) { Authority::CourtRule } else { Authority::Statute });
            while p < toks.len() && p < ci + 14 && !toks[p].has(tf::NEWLINE_BEFORE) {
                let t = toks[p];
                if t.has(tf::IS_YEAR) && cap_words >= 1 { push_leg(out, scan.tok_span(ci, p + 1), LegCite::Titled { year: Some(t.span()), jur_paren: None, authority: auth_my }, parse_year_i32(t.slice(scan.text)), "my_statute_grammar"); return Some(p + 1); }
                if t.kind == LParen { match close_le(scan, p, 6) { Some(c) => { p = c + 1; continue; } None => break } }
                if t.kind == TokKind::Word && (t.has(tf::STARTS_UPPER) || matches!(t.slice(scan.text), "dan" | "di" | "ke" | "yang")) { cap_words += usize::from(t.has(tf::STARTS_UPPER)); p += 1; } else { break; }
            }
            None
        }
        _ if TREATY_ABBREVS.contains(&cw) && !(cw == "ECHR" && scan.is_kind(ci + 1, TokKind::Number)) => ((ci >= 2 && scan.is_word_ci(ci - 1, "the") && scan.is_word_ci(ci - 2, "of")) || (ci >= 1 && scan.is_word_ci(ci - 1, "of")) || scan.is_word_any(scan.skip_comma(ci + 1), &["art", "arts", "article", "articles"]) || (ci >= 2 && (ci.saturating_sub(8)..ci).rev().any(|k| scan.is_word_any(k, &["art", "arts", "article", "articles"]) && toks[k + 1..ci].iter().any(|t| t.kind == TokKind::Number) && !toks[k + 1..ci].iter().any(|t| matches!(t.kind, TokKind::Semi | TokKind::Colon) || t.has(tf::BLANK_LINE_BEFORE))))).then(|| { let sp = ctok.span(); push_leg(out, sp, LegCite::Treaty { series: Some(sp), volume: None, number: None, year: None }, None, "treaty_grammar"); ci + 1 }),
        _ => None,
    }
}

fn parse_series_at(scan: &DocScan<'_>, prio_root: Option<&str>, jm: JurMask, ci: usize, out: &mut ParseOutput, has_ph: &mut impl FnMut() -> bool) -> Option<usize> {
    let (toks, (ser_end, _)) = (&scan.tokens, vocab().match_surface(scan, ci, sflags::SERIES)?);
    let (ser_span, mut p) = (scan.tok_span(ci, ser_end), scan.skip_comma(ser_end));
    let (y_span, y_num) = if let Some((ys, yn)) = scan.tok_year(p) { p += 1; (Some(ys), yn) } else if let Some((e, ys, yn)) = eat_paren_year(scan, p) { p = e; (Some(ys), yn) } else { (None, None) };
    let (after_year_p, mut p) = (p, scan.skip_comma(p));
    if let Some(cl) = close_paren_within(scan, p, 6) {
        if toks[p + 1..cl].iter().any(|t| t.kind == TokKind::Word && matches_ascii_ci(t.slice(scan.text), &["supp", "suppl", "supplement"])) { p = scan.skip_comma(cl + 1); }
    } else if scan.is_num_le(p, 2) && scan.is_word_any(p + 1, &["e", "er", "st", "nd", "rd", "th"]) && scan.is_word_any(p + 2, SUPP_KW) { p = scan.skip_comma(scan.skip_dot(p + 3)); }
    if let Some((sec_end, section)) = not_blank(scan, p).then(|| parse_sec_sym_code(scan, p)).flatten() { push_leg(out, scan.tok_span(ci, sec_end), LegCite::Code { volume: None, series: ser_span, section, authority: Authority::Statute }, None, "us_state_code_grammar"); return Some(sec_end); }
    if toks.get(p).is_some_and(|t| t.has(tf::SPACE_BEFORE)) {
    if let Some((ch_end, ch_span)) = try_double_c_ch(scan, p, CHAP_KW) {
        if let Some((sec_end, section)) = parse_sec_sym_code(scan, scan.skip_comma(ch_end)) { push_leg(out, scan.tok_span(ci, sec_end), LegCite::Code { volume: None, series: scan.tok_span(ci, ch_end), section, authority: Authority::Statute }, None, "us_state_code_grammar"); return Some(sec_end); }
        let (mut end_i, mut schedule, mut auth) = (ch_end, None, Authority::Statute);
        if let Some(sp) = scan.skip_label_dot(scan.skip_comma(end_i), &["sched", "sch", "schedule"]).filter(|&sp| toks.get(sp).is_some_and(|t| matches!(t.kind, TokKind::Word | TokKind::Number) && t.len <= 4)) { schedule = Some(toks[sp].span()); end_i = sp + 1; }
        else if matches_ascii_ci(ser_span.slice(scan.text).trim_end_matches('.'), &["RRS", "R.R.S", "RRQ", "R.R.Q", "RLRQ", "R.L.R.Q", "CQLR", "C.Q.L.R"]) {
            if let Some(rp) = scan.skip_label_dot(scan.skip_comma(end_i), &["reg", "r"]).filter(|&rp| scan.is_num_le(rp, 5) && !scan.is_year(rp)) {
                let re = rp + 1 + usize::from(is_tight_dot(scan, rp + 1) && is_tight_num_le(scan, rp + 2, 4)) * 2;
                schedule = Some(scan.tok_span(rp, re)); end_i = re; auth = Authority::Regulation;
            }
        }
        let (end_i, _) = consume_jur_paren(scan, end_i);
        push_leg(out, scan.tok_span(ci, end_i), cs_c(ser_span, y_span, Some(ch_span), schedule, auth), y_num, "ca_statute_grammar"); return Some(end_i);
    }
    }
    if y_span.is_some() && !scan.is_word_any(p, CHAP_KW) && {
        let mut buf = [0u8; 8];
        matches!(crate::v2::link::norm::strip_dots_buf(ser_span.slice(scan.text), &mut buf, true), "RSC" | "LRC" | "RSO" | "RSBC" | "RSA" | "RSQ" | "LRQ" | "RSNB" | "RSNS" | "RSM" | "RSS" | "RSNL" | "RSPEI")
    } {
        if p > after_year_p && is_upper_range(scan, p, 1, 2) && is_tight_num_le(scan, p + 1, 4) && !scan.is_year(p + 1) { let (end_i, _) = consume_jur_paren(scan, p + 2); push_leg(out, scan.tok_span(ci, end_i), cs_c(ser_span, y_span, Some(scan.tok_span(p, p + 2)), None, Authority::Statute), y_num, "ca_statute_grammar"); return Some(end_i); }
        if ci > 0 && toks[ci - 1].kind == TokKind::Comma { push_leg(out, scan.tok_span(ci, after_year_p), cs_c(ser_span, y_span, None, None, Authority::Statute), y_num, "ca_statute_grammar"); return Some(after_year_p); }
    }
    let ser_trim = ser_span.slice(scan.text).trim_end_matches('.');
    if !jm.has(JurMask::PH) || !matches!(ser_trim, "R.A" | "RA" | "B.P" | "BP" | "P.D" | "PD" | "E.O" | "EO" | "C.A") { return None; }
    let (pre_dot_init, has_no, has_blg) = (ci >= 2 && is_tight_dot(scan, ci - 1) && is_upper_range(scan, ci - 2, 1, 1), is_same_line(scan, p) && scan.is_word_any(p, &["no", "nos", "blg"]), is_same_line(scan, p) && scan.is_word_ci(p, "blg"));
    let np = if has_no { scan.skip_dot(p + 1) } else { p };
    if pre_dot_init || !toks.get(np).is_some_and(|t| !t.has(tf::NEWLINE_BEFORE) && t.kind == TokKind::Number && ((has_no && t.len <= 6) || (!has_no && (2..=6).contains(&t.len) && !t.has(tf::IS_YEAR)))) { return None; }
    let (followed_by_month, is_ca_docket) = (
        toks.get(np + 1).is_some_and(|t| t.kind == TokKind::Word && is_month(t.slice(scan.text))),
        ser_trim == "C.A" && (scan.is_word_ci(np + 1, "of")
            || (scan.is_kind(np + 1, TokKind::Dash) && scan.is_kind(np + 2, TokKind::Number))
            || (has_no && scan.is_word_ci(p, "nos"))
            || toks[np].slice(scan.text).parse::<u32>().is_ok_and(|n| n > 733)
            || (scan.is_kind(np + 1, TokKind::Comma) && toks.get(np + 2).is_some_and(|t| t.kind == TokKind::Word && is_month(t.slice(scan.text))))
            || DocScan::has_versus(scan.clause_before(toks[ci].start as usize, 96))),
    );
    let (end_tok, eff_ys, eff_yn, has_ser) = eat_series_year_tail(scan, np + 1).map_or((np + 1, y_span, y_num, false), |(e, s, n)| (e, Some(s), n, true));
    if prio_root.is_some_and(|r| r != "ph") || !(has_ph() || has_ser || has_blg) || followed_by_month || is_ca_docket { return None; }
    push_leg(out, scan.tok_span(ci, end_tok), cs_c(ser_span, eff_ys, Some(toks[np].span()), None, Authority::Statute), eff_yn, "ph_statute_grammar");
    Some(end_tok)
}

fn parse_ph_order_at(scan: &DocScan<'_>, ci: usize, cw: &str, out: &mut ParseOutput) -> Option<usize> {
    let (dotted_ph, np) = if matches!(cw, "A" | "D" | "M") {
        let letter2 = if cw == "M" && is_tight_word(scan, ci + 2, "C") { b'C' } else if is_tight_word(scan, ci + 2, "O") { b'O' } else { return None };
        (true, eat_dotted_req(scan, ci, &[cw.as_bytes()[0], letter2], true)?)
    } else if matches!(cw, "MC" | "AO" | "DO" | "MO") { (false, ci + 1) } else { return None };
    let has_no = is_same_line(scan, np) && scan.is_word_any(np, NO_KW);
    let np = if has_no { scan.skip_dot(np + 1) } else { np };
    let is_yr_dash = is_same_line(scan, np) && scan.is_year(np) && is_tight(scan, np + 1, TokKind::Dash) && is_tight_num_le(scan, np + 2, 4);
    if !is_yr_dash && !(dotted_ph && has_no && is_same_line(scan, np) && scan.is_num_le(np, 5)) { return None; }
    let base_end = np + if is_yr_dash { 3 } else { 1 };
    let (y_sp, y_num) = if is_yr_dash { opt_yr(scan.tok_year(np)) } else { (None, None) };
    let (end_tok, y_sp, y_num) = eat_series_year_tail(scan, base_end).map_or((base_end, y_sp, y_num), |(e, s, n)| (e, Some(s), n));
    push_leg(out, scan.tok_span(ci, end_tok), num_c(scan.tok_span(np, base_end), y_sp, Authority::Regulation), y_num, "ph_statute_grammar");
    Some(end_tok)
}

fn parse_leg_noun_at(scan: &DocScan<'_>, jm: JurMask, ci: usize, cw: &str, is_extra: bool, out: &mut ParseOutput) -> Option<usize> {
    let toks = &scan.tokens;
    if ci > 0 && !toks[ci].has(tf::SPACE_BEFORE) && toks[ci - 1].kind == TokKind::Dash && !(ci >= 2 && matches_ascii_ci(toks[ci - 2].slice(scan.text), &["by", "bye"]) && matches_ascii_ci(cw, &["law", "laws"])) { return None; }
    let is_gov_order = cw.eq_ignore_ascii_case("order") && ci > 0 && scan.is_word_ci(ci - 1, "government");
    let auth = if is_extra || is_gov_order { Authority::GovernmentDocument } else { leg_authority(cw) };
    let (mut p, mut medial_jur) = (scan.skip_comma(ci + 1), None);
    if scan.is_word_any(p, &["of", "for", "on", "governing", "concerning"]) {
        let (mut mp, max_mp) = (p + 1, p + if is_extra { 6 } else { 14 });
        let mut saw_court_noun = false;
        while mp < toks.len() && mp < max_mp && !toks[mp].has(tf::BLANK_LINE_BEFORE) && !scan.is_word_any(mp, NO_NUM_KW) {
            let mt = toks[mp];
            if mt.kind == TokKind::Word && matches_ascii_ci(mt.slice(scan.text), &["court", "tribunal"]) { saw_court_noun = true; }
            if (mt.kind == TokKind::Word && (mt.has(tf::STARTS_UPPER) || matches!(mt.slice(scan.text), "the" | "of" | "and" | "for" | "on" | "to" | "in" | "from" | "subject"))) || mt.kind == TokKind::Comma { mp += 1; }
            else if mt.kind == TokKind::LParen { match close_le(scan, mp, 4) { Some(c) => mp = c + 1, None => break } } else { break; }
        }
        if cw.eq_ignore_ascii_case("decision") && saw_court_noun { return None; }
        if scan.is_word_any(mp, NO_NUM_KW)
            && !(mp > p + 1 && matches_ascii_ci(toks[mp - 1].slice(scan.text), &["paper", "report", "digest", "bulletin", "gazette", "memorandum"]))
        { p = mp; }
    }
    if let Some(c) = close_paren_within(scan, p, 6).filter(|_| !scan.is_year(p + 1)) {
        let inner = &scan.text[toks[p + 1].start as usize..toks[c - 1].end()];
        if !(starts_ascii_ci(inner, &["no.", "no ", "nos.", "nos "]) || (toks[p + 1].kind == TokKind::Number && toks.get(p + 2).is_some_and(|x| x.slice(scan.text).eq_ignore_ascii_case("of") || x.kind == TokKind::Slash))) { if is_jur_paren_any(inner, true) { medial_jur = Some(scan.tok_span(p + 1, c)); } p = scan.skip_comma(c + 1); }
    }
    if cw.eq_ignore_ascii_case("Batas") && scan.is_word_ci(ci + 1, "Pambansa") && scan.is_word_any(ci + 2, &["blg", "no"]) { let bp = scan.skip_dot(ci + 3); if scan.is_num_le(bp, 5) { push_leg(out, scan.tok_span(ci, bp + 1), cs_c(scan.tok_span(ci, ci + 2), None, Some(toks[bp].span()), None, Authority::Statute), None, "ph_statute_grammar"); return Some(bp + 1); } }
    let mut np = p + usize::from(p == ci + 1 && is_tight_dot(scan, p) && (matches_ascii_ci(cw, &["res", "reg", "ord", "proc"]) || (cw.eq_ignore_ascii_case("act") && scan.is_word_any(p + 1, NO_KW))));
    let has_no = scan.is_word_any(np, NO_BLG_KW) && (is_same_line(scan, np) || (matches_ascii_ci(cw, &["act", "law"]) && (np + 2..=(np + 6).min(toks.len().saturating_sub(1))).any(|k| scan.is_word_ci(k, "of"))));
    if has_no { np += 1 + usize::from(toks.get(np + 1).is_some_and(|t| matches!(t.kind, TokKind::Dot | TokKind::Colon))); if let Some(cl) = close_paren_within(scan, np, 5) { np = cl + 1; } }
    if jm.has(JurMask::MY) && cw.eq_ignore_ascii_case("Act") && is_same_line(scan, np) && tok_word_eq(scan, np, "A") && is_tight_num_le(scan, np + 1, 4) { push_leg(out, scan.tok_span(ci, np + 2), num_c(scan.tok_span(np, np + 2), None, auth), None, "my_statute_grammar"); return Some(np + 2); }
    let allow_year_as_num = has_no || (matches_ascii_ci(cw, &["resolution", "recommendation"]) && toks.get(np + 1).is_some_and(|t| matches!(t.kind, TokKind::Comma | TokKind::LParen) || t.slice(scan.text).eq_ignore_ascii_case("dated")));
    let is_alnum_dash = has_no && is_same_line(scan, np) && is_upper_range(scan, np, 1, 3) && toks.get(np + 1).is_some_and(|t| matches!(t.kind, TokKind::Dash | TokKind::Slash) && !t.has(tf::SPACE_BEFORE)) && scan.is_kind(np + 2, TokKind::Number);
    if is_alnum_dash || toks.get(np).is_some_and(|t| !t.has(tf::NEWLINE_BEFORE) && ((t.kind == TokKind::Number && t.len <= 6 && (allow_year_as_num || !t.has(tf::IS_YEAR))) || (t.kind == TokKind::Word && t.has(tf::ALL_UPPER) && is_roman_numeral(t.slice(scan.text))))) {
        if let Some(e) = parse_numbered_leg_tail(scan, (ci, cw, auth), (np, has_no, allow_year_as_num), out) { return Some(e); }
    }
    if is_extra { return None; }
    if let Some(cl) = close_paren_within(scan, ci + 1, 8) {
        let (ts, core_sp) = (walk_title_back(scan, ci), scan.tok_span(ci + 1, cl + 1));
        let emit_p = |out: &mut ParseOutput, leg: LegCite, yn: Option<i32>, rsn: &'static str| { push_styled(out, core_sp, scan.tok_span(ts, cl + 1), (ts < ci).then(|| scan.tok_span(ts, ci + 1)), CiteKind::Leg(leg), yn, rsn); Some(cl + 1) };
        if scan.is_word_ci(ci + 2, "asp") && scan.is_num_le(ci + 3, 2) { return emit_p(out, num_c(toks[ci + 3].span(), None, auth), None, "uk_statute_grammar"); }
        if ts < ci && cl == ci + 5 && scan.is_num_le(ci + 2, 3) && is_tight(scan, ci + 3, TokKind::Colon) && is_tight_num_le(scan, ci + 4, 3) { return emit_p(out, LegCite::Cap { chapter: scan.tok_span(ci + 2, ci + 5), year: None, authority: auth }, None, "cap_statute_grammar"); }
        let had_no = scan.is_word_any(ci + 2, &["no", "nos", "number", "act"]);
        let k = if had_no { scan.skip_dot(ci + 3) } else { ci + 2 };
        let k_ok = k < cl && ((scan.is_num_le(k, 5) && !scan.is_year(k)) || is_roman_tok(scan, k));
        if ts < ci && k_ok && k + 2 < cl && scan.is_word_ci(k + 1, "of") { if let Some((y_sp, y_num)) = scan.tok_year(k + 2) { return emit_p(out, num_c(toks[k].span(), Some(y_sp), auth), y_num, "numbered_statute_grammar"); } }
        else if had_no && k_ok && (k + 1 == cl || (k + 2 < cl && toks[k + 1].kind == TokKind::Slash)) {
            let has_slash_yr = k + 2 < cl && toks[k + 1].kind == TokKind::Slash && toks[k + 2].kind == TokKind::Number;
            if has_slash_yr || (!(scan.is_year(cl + 1) || (scan.is_kind(cl + 1, TokKind::LParen) && scan.is_year(cl + 2))) && is_enact_noun(cw)) {
                let (num_e, (y_sp, y_num)) = if has_slash_yr { (k + 3, opt_yr(scan.tok_year(k + 2))) } else { (k + 1, (None, None)) };
                return emit_p(out, num_c(scan.tok_span(k, num_e), y_sp, auth), y_num, "numbered_statute_grammar");
            }
        }
    }
    if let Some(vp) = scan.skip_label_dot(ci + 1, &["version", "ver"]).filter(|&vp| scan.is_num_le(vp, 3) && !scan.is_year(vp)) {
        let ts = walk_title_back(scan, ci);
        if ts < ci { let ve = vp + 1 + usize::from(is_tight_dot(scan, vp + 1) && is_tight_num_le(scan, vp + 2, 16)) * 2; let (ve2, y_sp, y_num) = eat_opt_paren_year(scan, ve); push_styled(out, scan.tok_span(ci + 1, ve2), scan.tok_span(ts, ve2), Some(scan.tok_span(ts, ci + 1)), CiteKind::Leg(num_c(scan.tok_span(vp, ve), y_sp, auth)), y_num, "numbered_statute_grammar"); return Some(ve2); }
    }
    let yp = p + usize::from(scan.is_word_ci(p, "of"));
    let yr_hit = if scan.is_year(yp) {
        let has_range = (is_tight(scan, yp + 1, TokKind::Dash) && scan.is_year(yp + 2) && !toks[yp + 2].has(tf::SPACE_BEFORE))
            || (cw.eq_ignore_ascii_case("acts") && is_same_line(scan, yp + 1) && scan.is_word_ci(yp + 1, "to") && is_same_line(scan, yp + 2) && scan.is_year(yp + 2));
        Some((yp, yp + if has_range { 3 } else { 1 }))
    } else { eat_paren_year(scan, yp).map(|(e, _, _)| (yp + 1, e)) };
    if let Some((yt_idx, end_raw)) = yr_hit { if let Some(e) = parse_title_year_leg(scan, (ci, cw, auth), medial_jur, (yt_idx, end_raw), out) { return Some(e); } }
    if let Some(ext_end) = scan.is_word_any(ci + 1, &["of", "on", "for"]).then(|| extend_of_on_title(scan, ci + 1)).flatten() {
        let mut yp2 = scan.skip_comma(ext_end);
        if !cw.eq_ignore_ascii_case("award") && scan.is_word_any(yp2, NO_KW)
            && !(yp2 > ci + 1 && matches_ascii_ci(toks[yp2 - 1].slice(scan.text), &["paper", "report", "digest", "bulletin", "gazette", "memorandum"]))
        { let np2 = scan.skip_dot(yp2 + 1); if scan.is_num_le(np2, 4) && scan.is_word_ci(np2 + 1, "of") { if let Some((y_sp, y_num)) = scan.tok_year(np2 + 2) { push_leg(out, scan.tok_span(walk_title_back(scan, ci), np2 + 3), num_c(toks[np2].span(), Some(y_sp), auth), y_num, "numbered_statute_grammar"); return Some(np2 + 3); } } }
        yp2 += usize::from(scan.is_word_any(yp2, &["of", "in"])); yp2 += usize::from(toks.get(yp2).is_some_and(|t| t.kind == TokKind::Word && is_month(t.slice(scan.text))));
        if let Some((y_sp, y_num)) = scan.tok_year(yp2) { let (end_i, jur_paren) = consume_jur_paren(scan, yp2 + 1); push_leg(out, scan.tok_span(walk_title_back(scan, ci), end_i), LegCite::Titled { year: Some(y_sp), jur_paren, authority: auth }, y_num, "title_year_statute_grammar"); return Some(end_i); }
    }
    parse_yearless_titled(scan, ci, cw, auth, out)
}

fn parse_numbered_leg_tail(scan: &DocScan<'_>, head: (usize, &str, Authority), num_p: (usize, bool, bool), out: &mut ParseOutput) -> Option<usize> {
    let ((ci, cw, auth), (np, has_no, allow_year_as_num), toks, ctok) = (head, num_p, &scan.tokens, scan.tokens[head.0]);
    if cw.eq_ignore_ascii_case("award") { return None; }
    let mut num_end_tok = np;
    if toks[np].kind == TokKind::Number && is_tight(scan, np + 1, TokKind::Comma) && is_tight_num_le(scan, np + 2, 3) && toks[np + 2].len == 3 { num_end_tok = np + 2; }
    else {
        while num_end_tok + 2 < toks.len() && matches!(toks[num_end_tok + 1].kind, TokKind::Dash | TokKind::Slash)
            && !toks[num_end_tok + 1].has(tf::SPACE_BEFORE) && !toks[num_end_tok + 2].has(tf::SPACE_BEFORE)
            && matches!(toks[num_end_tok + 2].kind, TokKind::Number | TokKind::Word) && toks[num_end_tok + 2].len <= 6
            && !(toks[num_end_tok + 1].kind == TokKind::Slash && toks[num_end_tok + 2].has(tf::IS_YEAR) && num_end_tok == np) { num_end_tok += 2; }
        if let Some(cl) = is_tight(scan, num_end_tok + 1, TokKind::LParen).then(|| scan.matching_close(num_end_tok + 1)).flatten().filter(|&cl| cl == num_end_tok + 3 && is_upper_range(scan, num_end_tok + 2, 1, 4)) { num_end_tok = cl; }
    }
    let (num_span, mut yp) = (scan.tok_span(np, num_end_tok + 1), num_end_tok + 1);
    let (mut has_series_of, mut has_dated) = (false, false);
    if let Some((e, _, _)) = eat_series_year_tail(scan, yp) { has_series_of = true; yp = e - 1; }
    else if scan.is_word_ci(scan.skip_comma(yp), "dated") { let mut c = TokCur::new(scan, scan.skip_comma(yp) + 1); if c.eat_date().is_some() { has_dated = true; yp = c.i - 1; } }
    let (has_of, has_slash) = (has_series_of || has_dated || scan.is_word_any(yp, &["of", "van", "year", "tahun"]), !has_series_of && !has_dated && is_tight(scan, yp, TokKind::Slash));
    if !has_series_of && !has_dated && (has_of || has_slash) {
        yp += 1;
        if has_of && yp + 2 < toks.len() { yp += usize::from(scan.is_word_ci(yp, "the")); let mut c = TokCur::new(scan, yp); if c.eat_date().is_some() { yp = c.i - 1; } }
    }
    let is_ph_bare_act = !has_no && matches_ascii_ci(cw, &["act", "acts"]) && toks[np].kind == TokKind::Number && ci > 0 && (scan.is_word_any(ci - 1, &["republic", "commonwealth", "batasang"]) || (ci >= 2 && toks[ci - 1].kind == TokKind::Dot && scan.is_word_ci(ci - 2, "rep")));
    let num_looks_pin = toks.get(np + 1).is_some_and(|t| !t.has(tf::SPACE_BEFORE) && (t.kind == TokKind::Word || (t.kind == TokKind::Dot && is_tight(scan, np + 2, TokKind::Number))));
    let is_bare_act_n = !has_no && !has_of && !has_slash && !num_looks_pin && np == ci + 1 && cw.eq_ignore_ascii_case("Act") && toks[np].kind == TokKind::Number && toks[np].has(tf::SPACE_BEFORE) && !toks[np].has(tf::IS_YEAR) && toks[np].len <= 5 && is_same_line(scan, np) && !scan.is_word_any(np + 1, &["scene", "part"])
        && !(cw == "ACT" && scan.is_kind(np + 1, TokKind::LParen) && toks.get(np + 2).is_some_and(|t| t.kind == TokKind::Word && is_month(t.slice(scan.text))))
        && !(ci > 0 && toks[ci - 1].kind == TokKind::RParen)
        && ((ci > 0 && matches!(toks[ci - 1].kind, TokKind::LBracket | TokKind::LParen) && toks.get(np + 1).is_some_and(|t| matches!(t.kind, TokKind::RBracket | TokKind::RParen))) || (toks[np].len >= 2 && !(ci > 0 && scan.is_word_ci(ci - 1, "the"))) || (ci > 0 && scan.is_word_any(ci - 1, &["of", "under", "in", "by"])));
    if has_slash && !has_of && matches_ascii_ci(cw, &["reg", "regs", "regulation", "regulations"]) && toks[np].kind == TokKind::Number && toks[np].len <= 5 && toks.get(num_end_tok).is_some_and(|t| t.kind == TokKind::Number && matches!(t.len, 2 | 4)) { push_sub(out, scan.tok_span(ci, num_end_tok + 1), (scan.tok_span(ci, skip_tight_dot(scan, ci + 1)), num_span), opt_yr(scan.tok_year(num_end_tok)), Authority::Regulation, "commonwealth_subsidiary_grammar"); return Some(num_end_tok + 1); }
    let (eff_yp_tok, eff_yp_end) = if has_of && eat_paren_year(scan, yp).is_some() { (yp + 1, yp + 3) } else { (yp, yp + 1) };
    let followed_by_dated_noun = has_of && scan.is_cap(eff_yp_end) && scan.is_word_any(eff_yp_end, &["act", "acts", "regulation", "regulations", "rule", "rules", "order", "orders", "ordinance", "code", "statute", "constitution", "decree", "directive"]);
    if !followed_by_dated_noun && (has_of || has_no || (has_slash && matches_ascii_ci(cw, &["decree", "law", "laws", "directive", "regulation", "order", "act", "resolution", "decision"]))) && scan.is_year(eff_yp_tok) {
        let ((y_span, y_num), ts) = (scan.tok_year(eff_yp_tok)?, walk_title_back(scan, ci));
        if is_numbered_leg_secondary_fp(scan, ts, ci, eff_yp_end) { return None; }
        let pfx = &scan.text[toks[ts].start as usize..ctok.end()];
        let is_ser_pfx = ts < ci && is_dated_series_prefix(pfx);
        emit_numbered_leg(scan, out, (ts, ci, eff_yp_end), (num_span, (Some(y_span), y_num), auth), (false, !has_series_of && !has_dated && !is_ser_pfx, "numbered_statute_grammar"));
        return Some(eff_yp_end);
    }
    let ok_num = (has_no && is_leg_num_noun(cw)) || is_ph_bare_act || is_bare_act_n
        || (!has_no && matches_ascii_ci(cw, PROCLAM_EDICT) && toks[np].kind == TokKind::Number)
        || (!has_no && matches_ascii_ci(cw, &["recommendation", "resolution"]) && toks[np].kind == TokKind::Number && (walk_title_back(scan, ci) < ci || allow_year_as_num))
        || (!has_no && matches_ascii_ci(cw, &["order", "circular"]) && toks[np].kind == TokKind::Number && ((ci > 0 && scan.is_word_any(ci - 1, &["executive", "administrative", "standing", "general", "memorandum", "bsp", "department"])) || (ci >= 2 && toks[ci - 1].kind == TokKind::Dot && scan.is_word_ci(ci - 2, "exec"))));
    if !ok_num { return None; }
    let (is_un_order, ts) = (cw.eq_ignore_ascii_case("order") && scan.is_kind(num_end_tok + 1, TokKind::LParen) && is_upper_range(scan, num_end_tok + 2, 2, 4) && scan.is_kind(num_end_tok + 3, TokKind::Slash), walk_title_back(scan, ci));
    if is_un_order || !(ts < ci || is_bare_act_n || matches_ascii_ci(cw, &["act", "acts"]) || matches_ascii_ci(cw, PROCLAM_EDICT) || (has_no && !matches_ascii_ci(cw, &["order", "res", "memorandum", "notification", "notice", "direction", "enactment"]))) { return None; }
    let (mut end_tok, y_sp, y_num) = eat_opt_paren_year(scan, num_end_tok + 1);
    if is_numbered_leg_secondary_fp(scan, ts, ci, end_tok) { return None; }
    let (pfx, reason) = (&scan.text[toks[ts].start as usize..ctok.end()], if is_ph_bare_act || matches_ascii_ci(cw, &["order", "proclamation", "decree", "circular", "resolution", "resolutions", "advisory"]) { "ph_statute_grammar" } else { "numbered_statute_grammar" });
    let is_ph_series = ts < ci && is_ph_series_prefix(pfx);
    let is_bare_style = y_sp.is_none() && !num_span.slice(scan.text).contains('/') && !is_ph_series && !is_ph_bare_act && !is_bare_act_n && !matches_ascii_ci(cw, &["act", "acts"]) && !(ts == ci && matches_ascii_ci(cw, &["regulation", "regulations"]));
    emit_numbered_leg(scan, out, (ts, ci, end_tok), (num_span, (y_sp, y_num), auth), (is_bare_style, !is_any_series_prefix(pfx), reason));
    if matches_ascii_ci(cw, &["acts", "decrees", "orders", "resolutions", "regulations", "laws", "circulars"]) || (has_no && scan.is_word_ci(ci + 1, "nos")) { end_tok = emit_plural_siblings(scan, out, end_tok, SiblingSpec { y_sp, y_num, auth, reason, slash_mode: false, bill_mode: false }); }
    Some(end_tok)
}

/// Reject numbered-legislation FPs inside case party styles (`Scheme, no 152/1978 vs Dorse`),
/// treatise commentaries (`Henochsberg on the Companies Act 71 of 2008`, `... Act No II of 1974, (11th Ed.)`),
/// and APA/Harvard bibliography article titles (`Author (2023). ... Under Law No. 30 of 2014 ... . Journal (`).
fn is_numbered_leg_secondary_fp(scan: &DocScan<'_>, ts: usize, ci: usize, end_tok: usize) -> bool {
    let toks = &scan.tokens;
    // 1. Immediately followed by case party `v` / `vs` / `versus` + Capitalized party (`Laguna Ridge Scheme, no 152/1978 vs Dorse`).
    if is_same_line(scan, end_tok) && scan.is_word_any(end_tok, &["v", "vs", "versus"]) {
        let ap = skip_tight_dot(scan, end_tok + 1);
        if is_same_line(scan, ap) && scan.is_cap(ap) { return true; }
    }
    // 2. Followed by a book edition parenthetical (`, (11th Ed.)`, `, 5th ed.`).
    let post = scan.skip_comma(end_tok);
    if is_same_line(scan, post) {
        let ep = post + usize::from(scan.is_kind(post, TokKind::LParen));
        if scan.is_num_le(ep, 2) && toks.get(ep + 1).is_some_and(|t| !t.has(tf::SPACE_BEFORE) && matches_ascii_ci(t.slice(scan.text), &["st", "nd", "rd", "th"]))
            && scan.is_word_any(ep + 2, &["ed", "edn", "edition"])
        { return true; }
    }
    // 3. Treatise commentary title `<ProperName> [Name] on the <Act>` (`Delport Henochsberg on the Companies Act 71 of 2008`).
    for k in ts..(ts + 2).min(ci.saturating_sub(2)) {
        if scan.is_word_ci(k + 1, "on") && scan.is_word_ci(k + 2, "the")
            && !is_leg_noun(scan, k)
            && !matches_ascii_ci(toks[k].slice(scan.text), &[
                "act", "law", "code", "convention", "treaty", "directive", "regulation", "charter", "declaration",
                "covenant", "protocol", "agreement", "rules", "bill", "statute", "ordinance", "decree", "order",
                "resolution", "report", "committee", "commission", "council", "tax", "duty", "ban", "moratorium",
                "restrictions", "limitation", "protection", "prohibition", "control", "decision", "opinion",
            ])
        { return true; }
    }
    // 4. Embedded inside an APA/Harvard bibliography article title (`Author, X. (2023). Title Under Law No. 30 of 2014 ... . Journal (`).
    let sb = toks[ts].start as usize;
    let line_pre = scan.text.get(crate::text::window_start(scan.text, sb, 200)..sb).unwrap_or("");
    let same_line_pre = line_pre.rsplit('\n').next().unwrap_or(line_pre);
    if let Some(p_yr) = same_line_pre.find(" (").and_then(|i| {
        let r = &same_line_pre[i + 2..];
        (r.len() >= 6 && crate::text::is_year_bytes(&r.as_bytes()[..4]) && r.as_bytes()[4] == b')' && r.as_bytes()[5] == b'.').then_some(i)
    }) {
        let before_yr = same_line_pre[..p_yr].trim();
        let after_yr = &same_line_pre[p_yr + 8..];
        if before_yr.contains(',') && !after_yr.contains(". ") {
            let eb = toks[end_tok.saturating_sub(1)].end();
            let line_post = scan.text.get(eb..crate::text::window_end(scan.text, eb, 180)).unwrap_or("");
            let same_line_post = line_post.split('\n').next().unwrap_or(line_post);
            if let Some(dot_p) = same_line_post.find(". ") {
                let tail = &same_line_post[dot_p + 2..];
                if crate::text::contains_any_ascii_ci(tail, &[b"journal", b"review", b"law rev", b"vol.", b"pp.", b"university press", b"publishing"]) {
                    return true;
                }
            }
        }
    }
    false
}

fn parse_title_year_leg(scan: &DocScan<'_>, head: (usize, &str, Authority), medial_jur: Option<ByteSpan>, yr: (usize, usize), out: &mut ParseOutput) -> Option<usize> {
    let ((ci, cw, auth), (yt_idx, end_raw), toks, ts) = (head, yr, &scan.tokens, walk_title_back(scan, head.0));
    let pre_txt = &scan.text[toks[ts].start as usize..toks[end_raw - 1].end()];
    let bad = pre_txt.contains("\n\n") || contains_ascii_ci(pre_txt, b". by ")
        || (cw == "Law" && (contains_any_ascii_ci(pre_txt, &[b"journal", b"review", b"school", b"faculty", b"university", b"institute", b"college"])
            || ends_ascii_ci(scan.clause_before(toks[ts].start as usize, 36).trim_end(), &["journal of", "review of", "yearbook of", "quarterly of"])
            || (toks[ci + 1].kind == TokKind::Comma && ts + 1 == ci && scan.is_word_any(ts, &["irwin", "kluwer", "sweet", "butterworths", "lexisnexis", "oxford", "cambridge", "carswell", "thomson", "wolters"]))));
    if bad || !(ts < ci || matches!(auth, Authority::Constitution | Authority::Treaty)) { return None; }
    let is_year_range = end_raw == yt_idx + 3
        && (scan.is_kind(yt_idx + 1, TokKind::Dash) || scan.is_word_ci(yt_idx + 1, "to"))
        && scan.is_year(yt_idx + 2)
        && toks[yt_idx].slice(scan.text) != toks[yt_idx + 2].slice(scan.text);
    let ((mut y_span, mut y_num), (mut end_i, trailing_jur)) = (
        if is_year_range { (scan.tok_span(yt_idx, end_raw), None) } else { scan.tok_year(yt_idx)? },
        consume_jur_paren(scan, end_raw),
    );
    let mut auth = auth;
    let mut jur_paren = trailing_jur.or(medial_jur);
    // Subordinate instruments named after their parent Act: e.g. `Merchant Shipping Act 1979 (Hong Kong) Order 1980`
    // or `Merchant Shipping Act 1979 (Commencement No. 1) Order, 1979`.
    if auth == Authority::Statute {
        let sub_p = close_paren_within(scan, end_i, 10).map_or(end_i, |cl| cl + 1);
        if is_same_line(scan, sub_p) && scan.is_cap(sub_p) && matches!(toks[sub_p].slice(scan.text), "Order" | "Rules" | "Regulations" | "Scheme") {
            let sub_yp = scan.skip_comma(sub_p + 1);
            if let Some((sy_sp, sy_num)) = scan.tok_year(sub_yp) {
                (y_span, y_num, auth) = (sy_sp, sy_num, Authority::Regulation);
                let (ne, nj) = consume_jur_paren(scan, sub_yp + 1);
                end_i = ne;
                jur_paren = nj.or(jur_paren);
            }
        }
    }
    if jur_paren.is_none() && scan.is_cap(end_i) && is_same_line(scan, end_i) {
        let jw = toks[end_i].slice(scan.text);
        let jp_end = if matches!(jw, "Cth" | "NSW" | "Vic" | "Qld" | "WA" | "SA" | "Tas" | "ACT" | "NT" | "UK" | "NZ") { Some(skip_tight_dot(scan, end_i + 1)) }
            else if jw == "N" { eat_dotted_req(scan, end_i, b"NSW", false) } else { None };
        if let Some(je) = jp_end { jur_paren = Some(scan.tok_span(end_i, je)); end_i = je; }
    }
    let (mut ch_opt, mut paren_chapter, cp) = (None, false, end_i);
    if let Some(cl) = scan.is_kind(cp, TokKind::LParen).then(|| scan.matching_close(cp)).flatten() {
        let emit_p = |out: &mut ParseOutput, core_e: usize, leg: LegCite, yn: Option<i32>, rsn: &'static str| { push_styled(out, scan.tok_span(cp + 1, core_e), scan.tok_span(ts, cl + 1), Some(scan.tok_span(ts, cp)), CiteKind::Leg(leg), yn, rsn); Some(cl + 1) };
        if cl <= cp + 14 && scan.is_word_any(cp + 1, &["asp", "asc", "anaw", "nia", "ukpga"]) && scan.is_num_le(cp + 2, 3) { ch_opt = Some(scan.tok_span(cp + 1, cp + 3)); paren_chapter = true; end_i = cl + 1; }
        else if cl <= cp + 5 && scan.is_word_any(cp + 1, &["c", "ch"]) { let ci2 = scan.skip_dot(cp + 2); if scan.is_kind(ci2, TokKind::Number) { ch_opt = Some(toks[ci2].span()); paren_chapter = true; end_i = cl + 1; } }
        else if cl <= cp + 6 && scan.is_year(cp + 1) && scan.is_word_any(cp + 2, NO_KW) { let ni2 = scan.skip_dot(cp + 3); if ni2 + 1 == cl && scan.is_num_le(ni2, 4) { let ny_sp = toks[cp + 1].span(); return emit_p(out, ni2 + 1, num_c(toks[ni2].span(), Some(ny_sp), auth), parse_year_i32(ny_sp.slice(scan.text)), "numbered_statute_grammar"); } }
        else if cl > cp + 2 && cl <= cp + 12 {
            if toks[cl - 1].has(tf::IS_YEAR) && cl >= cp + 4 && scan.is_word_ci(cl - 2, "of") && (toks[cl - 3].kind == TokKind::Number || (toks[cl - 3].len <= 6 && is_roman_tok(scan, cl - 3))) && (cl == cp + 4 || toks[cp + 1..cl - 3].iter().any(|t| t.kind == TokKind::Word && matches_ascii_ci(t.slice(scan.text), &["act", "ordinance", "order", "no", "nos", "p", "o", "proclamation", "decree", "law", "regulation", "si"]))) { let ny_sp = toks[cl - 1].span(); return emit_p(out, cl, num_c(toks[cl - 3].span(), Some(ny_sp), auth), parse_year_i32(ny_sp.slice(scan.text)), "numbered_statute_grammar"); }
            if let Some(q0) = (cl <= cp + 7).then(|| if scan.is_word_ci(cp + 1, "si") { Some(scan.skip_dot(cp + 2)) } else { eat_dotted_req(scan, cp + 1, b"SI", false) }).flatten() { let q = skip_no_opt(scan, q0, NO_KW); if q + 1 == cl && scan.is_num_le(q, 5) { return emit_p(out, cl, sub_c(scan.tok_span(cp + 1, q0), toks[q].span(), Some(y_span), Authority::Regulation), y_num, "commonwealth_subsidiary_grammar"); } }
        }
    } else if scan.is_kind(cp, TokKind::Comma) {
        if scan.is_year(cp + 1) { if let Some((ch_end, ch_sp)) = try_ch_at(scan, scan.skip_comma(cp + 2), &["c", "ch"]) { push_leg(out, scan.tok_span(ts, ch_end), cs_c(jur_paren.unwrap_or(y_span), Some(y_span), Some(ch_sp), None, auth), y_num, "uk_statute_grammar"); return Some(ch_end); } }
        else if let Some((ch_end, ch_sp)) = try_ch_at(scan, cp + 1, &["c", "ch"]) { (ch_opt, end_i) = (Some(ch_sp), ch_end); }
    }
    let span = scan.tok_span(ts, end_i);
    if let Some(ch_sp) = ch_opt {
        let kind = CiteKind::Leg(cs_c(jur_paren.unwrap_or(y_span), Some(y_span), Some(ch_sp), None, auth));
        if yt_idx > ts && (paren_chapter || toks[yt_idx - 1].kind == TokKind::Comma || jur_paren.is_none()) { push_styled(out, scan.tok_span(yt_idx, end_i), span, Some(scan.tok_span(ts, yt_idx - usize::from(toks[yt_idx - 1].kind == TokKind::Comma))), kind, y_num, "uk_statute_grammar"); } else { out.cites.push(ParsedCite::new(span, kind, y_num, "uk_statute_grammar")); }
    } else if !(!(scan.is_kind(end_i, TokKind::LBracket) && is_upper_range(scan, end_i + 1, 2, 6) && scan.is_word_any(end_i + 2, NO_KW)) && ts < ci && toks[ts].has(tf::NEWLINE_BEFORE) && toks.get(end_i).is_none_or(|t| t.has(tf::NEWLINE_BEFORE)) && toks[ts..=ci].iter().all(|t| t.kind != TokKind::Word || t.has(tf::ALL_UPPER))) { push_leg(out, span, LegCite::Titled { year: Some(y_span), jur_paren, authority: auth }, y_num, "title_year_statute_grammar"); }
    Some(end_i)
}

fn parse_yearless_titled(scan: &DocScan<'_>, ci: usize, cw: &str, auth: Authority, out: &mut ParseOutput) -> Option<usize> {
    if !matches!(cw, "Act" | "Constitution" | "Charter" | "Code" | "Ordinance" | "Convention" | "Treaty" | "Covenant" | "Statute" | "Declaration" | "Protocol" | "Agreement" | "Law" | "Rules" | "Regulation" | "Regulations" | "Order") { return None; }
    let (toks, ctok, ts) = (&scan.tokens, scan.tokens[ci], walk_title_back(scan, ci));
    let ext_end = extend_of_on_title(scan, ci + 1).or_else(|| (matches!(cw, "Protocol" | "Convention" | "Covenant" | "Treaty") && is_same_line(scan, ci + 1) && tok_eq_any(scan, ci + 1, &["I", "II", "III", "IV", "V"])).then_some(ci + 2));
    let te = ext_end.unwrap_or(ci + 1);
    if ts > 0 && toks[ts - 1].kind == TokKind::LParen && scan.is_kind(te, TokKind::RParen) && scan.is_cap(te + 1) && is_leg_noun(scan, te + 1) { return None; }
    let inside_short_def = (ts >= 2 && toks[ts - 1].kind == TokKind::QuoteOpen && scan.is_kind(te, TokKind::QuoteClose) && toks.get(te + 1).is_some_and(|t| matches!(t.kind, TokKind::RParen | TokKind::RBracket)))
        || toks.get(te).and_then(|t| {
            let rp = if matches!(t.kind, TokKind::RParen | TokKind::RBracket) { te }
                else if matches!(t.kind, TokKind::QuoteClose | TokKind::QuoteStraight) && toks.get(te + 1).is_some_and(|x| matches!(x.kind, TokKind::RParen | TokKind::RBracket)) { te + 1 }
                else if t.kind == TokKind::Comma && toks.get(te + 1).is_some_and(|x| x.kind == TokKind::Word && x.has(tf::ALL_UPPER)) && toks.get(te + 2).is_some_and(|x| matches!(x.kind, TokKind::RParen | TokKind::RBracket)) { te + 2 }
                else if t.kind == TokKind::Comma && scan.is_word_ci(te + 1, "as") && scan.is_word_ci(te + 2, "amended") && toks.get(te + 3).is_some_and(|x| matches!(x.kind, TokKind::RParen | TokKind::RBracket)) { te + 3 }
                else { return None };
            let op = scan.matching_open(rp)?;
            let bare_after_leg = (op + 1 == ts || (op + 2 == ts && matches!(toks[op + 1].kind, TokKind::QuoteOpen | TokKind::QuoteStraight))) && {
                let (op_b, pre) = (toks[op].start as usize, &scan.text[crate::text::window_start(scan.text, toks[op].start as usize, 48)..toks[op].start as usize]);
                !contains_any_ascii_ci(pre, &[b"repealing ", b"amending ", b"implementing ", b"supplementing "]) && out.cites.iter().any(|prev| prev.kind.authority().is_legislation() && (prev.full_span.end as usize) <= op_b && op_b - (prev.full_span.end as usize) <= 32 && !pre.ends_with('.'))
            };
            let named_def = op < ts && ts - op <= 8 && ((op + 2 == ts && scan.is_word_ci(op + 1, "the")) || (op + 3 == ts && matches!(toks[op + 1].kind, TokKind::QuoteOpen | TokKind::QuoteStraight) && scan.is_word_ci(op + 2, "the")) || toks[op + 1..ts].iter().any(|t| t.kind == TokKind::Word && matches_ascii_ci(t.slice(scan.text), &["hereinafter", "hereafter", "referred", "cited", "known", "called", "abbreviated", "short"])));
            (bare_after_leg || named_def).then_some(())
        }).is_some();
    if inside_short_def { return None; }
    let head = &scan.text[toks[ts].start as usize..ctok.end()];
    let is_canonical = (ts < ci && toks[ci - 1].kind == TokKind::RParen && matches!(cw, "Order" | "Act" | "Rules" | "Regulations" | "Ordinance"))
        || matches!(cw, "Constitution" | "Statute" | "Code" | "Treaty") || (cw == "Charter" && !head.contains(" and Charter"))
        || (cw == "Regulation" && ts + 2 <= ci && head.ends_with("Data Protection Regulation"))
        || (cw == "Law" && ts < ci && head.eq_ignore_ascii_case("Basic Law"))
        || (cw == "Rules" && (ext_end.is_some_and(|e| { let tail = &scan.text[ctok.start as usize..toks[e - 1].end()]; tail.eq_ignore_ascii_case("Rules of Court") || tail.contains("Civil Procedure") || tail.contains("Criminal Procedure") || tail.contains("Family Procedure") }) || (ts < ci && head.contains("Court Rules"))))
        || (matches!(cw, "Convention" | "Protocol") && (ts < ci || ext_end.is_some()) && !matches_ascii_ci(head, &["Constitutional Convention", "National Convention", "Democratic Convention", "Republican Convention", "Annual Convention", "Social Convention", "Standard Protocol", "Communication Protocol", "Internet Protocol", "Transfer Protocol", "File Transfer Protocol"]))
        || (cw == "Agreement" && ((ext_end.is_some() && ts < ci) || (ts + 1 == ci && toks[ts].has(tf::ALL_UPPER) && (3..=6).contains(&toks[ts].len)) || matches_ascii_ci(head, &["Paris Agreement", "Good Friday Agreement"])))
        || (cw == "Covenant" && ext_end.is_some()) || (cw == "Declaration" && ts < ci && ext_end.is_some());
    const JOURNAL_AFTER: &[&str] = &["review", "rev", "journal", "quarterly", "yearbook", "reports", "reporter", "studies", "book", "books", "directory", "manual", "guide", "handbook", "series", "digest", "foundation", "institute", "society", "association", "project", "centre", "center", "committee", "commission", "unit", "council", "board", "authority", "arbitration", "conference", "workshop", "symposium", "reader", "reform", "advisory"];
    if scan.is_word_any(te, JOURNAL_AFTER) || (ts >= 2 && scan.is_word_ci(ts - 1, "re") && scan.is_word_ci(ts - 2, "reference")) || (ts >= 2 && scan.is_word_ci(ts - 1, "new") && scan.is_word_any(ts - 2, &["a", "an", "each", "every"])) { return None; }
    let (nc, title_preview) = (scan.skip_comma(te), &scan.text[toks[ts].start as usize..toks[te - 1].end()]);
    let has_following_pin = scan.is_kind(nc, TokKind::Section) || scan.is_word_any(nc, &["s", "ss", "sec", "section", "sections", "art", "arts", "article", "articles", "pt", "part", "div", "sch", "sched", "schedule", "cl", "reg", "rule"]);
    let has_short_def = toks.get(te).is_some_and(|t| matches!(t.kind, TokKind::LParen | TokKind::LBracket)) && scan.close_within(te, 12).is_some_and(|c| {
        let inner = scan.text[toks[te + 1].start as usize..toks[c - 1].end()].trim();
        if let Some(lbl) = crate::text::defined_short_form_for(inner, true) { return crate::text::without_article(lbl).chars().next().is_some_and(char::is_uppercase); }
        c == te + 2 && is_upper_range(scan, te + 1, 2, 6) && !in_word_list("jur_paren_codes", inner) && crate::text::title_initials_match(title_preview, inner)
    });
    let (mut end_i, jur_paren) = consume_jur_paren(scan, te);
    let (mut rev_ed_year, mut rev_ed_chap) = (None::<YearSpan>, None::<(ByteSpan, ByteSpan)>);
    if let Some(cl) = (jur_paren.is_none()).then(|| close_paren_within(scan, end_i, 12)).flatten().filter(|&cl| cl > end_i + 2) {
        let (inner, has_cap_head) = (&toks[end_i + 1..cl], toks[end_i + 1].kind == TokKind::Word && matches_ascii_ci(toks[end_i + 1].slice(scan.text), &["chapter", "cap"]));
        if (end_i + 1..cl).any(|k| eat_rev_ed(scan, k).is_some()) || (has_cap_head && inner.windows(2).any(|w| w[0].has(tf::IS_YEAR) && w[1].kind == TokKind::Word && matches_ascii_ci(w[1].slice(scan.text), ED_KW))) {
            rev_ed_year = inner.iter().find(|t| t.has(tf::IS_YEAR)).map(|yt| (yt.span(), parse_year_i32(yt.slice(scan.text))));
            rev_ed_chap = has_cap_head.then(|| parse_chapter_id(scan, scan.skip_dot(end_i + 2))).flatten().map(|(_, ch_sp)| (scan.tok_span(end_i + 1, cl), ch_sp));
            end_i = cl + 1;
        }
    }
    let has_substance = (ts < ci && !(ts + 1 == ci && tok_eq_any(scan, ts, &["The", "This", "That", "A", "An"]))) || ext_end.is_some() || rev_ed_chap.is_some();
    let after_repealed = (ts >= 2 && scan.is_word_any(ts - 1, &["repealed", "revoked"])) || (ts >= 3 && scan.is_word_ci(ts - 1, "by") && scan.is_word_any(ts - 2, &["repealed", "revoked"])) || (ts >= 4 && scan.is_word_ci(ts - 1, "the") && scan.is_word_ci(ts - 2, "by") && scan.is_word_any(ts - 3, &["repealed", "revoked"]));
    let after_opt_paren = close_paren_within(scan, end_i, 6).map_or(end_i, |cl| cl + 1);
    let is_leg_at = |k: usize| scan.is_cap(k) && is_same_line(scan, k) && is_leg_noun(scan, k);
    let pre_indef_a = ts > 0 && scan.is_word_any(ts - 1, &["a", "an"]) && !has_following_pin && !has_short_def && jur_paren.is_none() && rev_ed_chap.is_none();
    if !(has_substance && !after_repealed && !(scan.is_word_ci(end_i, "set") && scan.is_word_ci(end_i + 1, "out")) && !(is_leg_at(end_i) || is_leg_at(end_i + 1) || (after_opt_paren > end_i && is_leg_at(after_opt_paren))) && !pre_indef_a && (is_canonical || has_following_pin || (has_short_def && !matches!(cw, "Law" | "Order")) || jur_paren.is_some() || rev_ed_year.is_some() || rev_ed_chap.is_some())) { return None; }
    let (title_sp, title) = (scan.tok_span(ts, te), scan.tok_span(ts, te).slice(scan.text));
    let non_statute = !has_following_pin && rev_ed_chap.is_none() && ((cw == "Code" && ts + 1 == ci && scan.is_kind(te, TokKind::Colon) && !toks.get(te + 1).is_some_and(|t| t.kind == TokKind::Section || (t.kind == TokKind::Word && matches_ascii_ci(t.slice(scan.text), &["s", "ss", "sec", "section", "art", "article", "r", "rule", "reg", "ch", "pt"]))))
        || ends_ascii_ci(title, &[" commission", " committee"]) || title.contains(", A/RES")
        || (jur_paren.is_none() && !has_short_def && (contains_any_ascii_ci(title, &[b"university", b"professor", b"conference of parties"]) || (title.contains(',') && (contains_any_ascii_ci(title, &[b"commission", b"committee", b"department", b"ministry"]) || cw == "Protocol")))));
    let mut lbuf = [0u8; 64];
    let in_excl = crate::text::ascii_lower_buf(title, &mut lbuf).is_some_and(|lo| in_word_list("titled_leg_exclude", lo));
    if (in_excl || matches_ascii_ci(title, GENERIC_YEARLESS_TITLES) || contains_any_ascii_ci(title, &[b"committee", b"board of"]) || non_statute) && rev_ed_chap.is_none() { return None; }
    let (full, (y_sp, y_num)) = (scan.tok_span(ts, end_i), opt_yr(rev_ed_year));
    if let Some((paren_sp, ch_sp)) = rev_ed_chap { push_styled(out, paren_sp, full, Some(title_sp), CiteKind::Leg(LegCite::Cap { chapter: ch_sp, year: y_sp, authority: auth }), y_num, "cap_statute_grammar"); } else { push_leg(out, full, LegCite::Titled { year: y_sp, jur_paren, authority: auth }, y_num, "titled_statute_grammar"); }
    Some(end_i)
}

fn extend_of_on_title(scan: &DocScan<'_>, start: usize) -> Option<usize> {
    let (toks, prep) = (&scan.tokens, scan.tokens.get(start)?.slice(scan.text));
    let ok_prep = matches_ascii_ci(prep, &["of", "on", "for", "af"])
        || (matches_ascii_ci(prep, &["against", "concerning"]) && start > 0 && scan.is_word_any(start - 1, &["convention", "treaty", "declaration", "protocol", "covenant", "act", "law"]));
    if !ok_prep || (prep.eq_ignore_ascii_case("af") && !(start > 0 && scan.is_word_ci(start - 1, "charter"))) { return None; }
    let (mut i, mut last_cap, mut words) = (start + 1, None, 0usize);
    while i < toks.len() && words < 12 && !toks[i].has(tf::BLANK_LINE_BEFORE) {
        let t = toks[i];
        if t.kind == TokKind::Word {
            let w = t.slice(scan.text);
            if t.has(tf::STARTS_UPPER) {
                let is_honorific = matches!(w, "Lord" | "Lady" | "Baroness" | "Justice" | "Judge" | "Sir" | "Dame" | "Mr" | "Mrs" | "Ms" | "Dr" | "Prof" | "Professor")
                    && scan.is_cap(i + 1) && !(i > start && scan.is_word_any(i - 1, &["of", "to", "for"]));
                if last_cap.is_some() && (matches!(w, "Between" | "In" | "Appeal" | "Appellant" | "Applicant" | "Respondent" | "Plaintiff" | "Defendant" | "Petitioner" | "The" | "Held" | "Per")
                    || is_honorific || (is_walk_title_stop(w) && !matches!(w, "Of" | "On" | "For" | "In" | "To"))
                    || (i + 1 < toks.len() && scan.is_word_any(i + 1, &["v", "vs", "vrs", "versus"]))) { break; }
                last_cap = Some(i + 1); i += 1; words += 1;
            } else if matches!(w, "the" | "of" | "and" | "for" | "from" | "on" | "all" | "to" | "in" | "de" | "la" | "des" | "against" | "concerning") {
                if w == "from" && last_cap.is_some() && toks[i + 1..(i + 5).min(toks.len())].iter().any(|kt| kt.kind == TokKind::Word && matches!(kt.slice(scan.text), "Court" | "Tribunal")) { break; }
                if w == "and" && last_cap.is_some() && toks[i + 1..(i + 7).min(toks.len())].iter().take_while(|kt| !kt.has(tf::BLANK_LINE_BEFORE) && matches!(kt.kind, TokKind::Word | TokKind::Dash | TokKind::Amp)).any(|kt| kt.kind == TokKind::Word && kt.has(tf::STARTS_UPPER) && matches_ascii_ci(kt.slice(scan.text), &["act", "acts", "code", "constitution", "convention", "treaty", "charter", "ordinance", "regulation", "regulations", "statute", "rules", "order"])) { break; }
                i += 1; words += 1;
            } else { break; }
        } else if last_cap.is_some() && ((t.kind == TokKind::Comma && scan.is_cap(i + 1) && !matches!(toks[i + 1].slice(scan.text), "Part" | "Parts" | "Section" | "Sections" | "Article" | "Articles" | "Schedule" | "Schedules" | "Chapter" | "Cap" | "Chap" | "Division" | "Rule" | "Rules" | "Clause" | "Order" | "Regulation" | "Regulations" | "Para" | "Paragraph" | "Item" | "Title" | "Subpart"))
            || t.kind == TokKind::Dash || (t.kind == TokKind::Dot && !t.has(tf::SPACE_BEFORE) && i > start + 1 && toks[i - 1].kind == TokKind::Word && toks[i - 1].len <= 3 && scan.is_cap(i + 1) && is_same_line(scan, i + 1))) { i += 1; }
        else if matches!(t.kind, TokKind::QuoteClose | TokKind::QuoteStraight) && !t.has(tf::SPACE_BEFORE) && last_cap.is_some() {
            i += 1;
            if toks.get(i).is_some_and(|nx| !nx.has(tf::SPACE_BEFORE) && nx.kind == TokKind::Word && nx.slice(scan.text).eq_ignore_ascii_case("s")) { last_cap = Some(i + 1); i += 1; }
        } else { break; }
    }
    last_cap
}

fn parse_hansard_tail(scan: &DocScan<'_>, start: usize) -> Option<(usize, Option<ByteSpan>, Option<i32>)> {
    let toks = &scan.tokens;
    toks[start + 1..(start + 26).min(toks.len())].iter().enumerate().take_while(|(_, t)| !t.has(tf::BLANK_LINE_BEFORE) && t.kind != TokKind::Semi).find_map(|(off, t)| {
        let i = start + 1 + off;
        let yi = t.has(tf::IS_YEAR).then_some(i).or_else(|| (t.kind == TokKind::Word && is_month(t.slice(scan.text)) && scan.is_year(i + 1)).then_some(i + 1))?;
        Some((scan.skip_opt(yi + 1, TokKind::RParen), Some(toks[yi].span()), parse_year_i32(toks[yi].slice(scan.text))))
    })
}

/// Section number parser for US `§` codes: preserves `include_sub_parens` (`true` for `code_grammar`, `false` for `us_state_code_grammar`).
fn parse_code_section_number(scan: &DocScan<'_>, start: usize, plural: bool, include_sub_parens: bool) -> Option<(usize, ByteSpan)> {
    if !scan.is_kind(start, TokKind::Number) { return None; }
    let spec = IdScanSpec { allow_space_paren: false, allow_brackets: false, allow_dash_upper: true, allow_sub_parens: include_sub_parens, max_word: 3 };
    let mut i = trim_em_dash(scan, start, scan_prov_id(scan, start, scan.text.len(), spec)?);
    if plural {
        let bare_spec = IdScanSpec { allow_sub_parens: false, ..spec };
        if scan.tokens.get(i).is_some_and(|t| t.kind == TokKind::Dash && t.slice(scan.text) != "\u{2014}") && scan.is_kind(i + 1, TokKind::Number) { i += 2; }
        loop {
            let mut q = i;
            while let Some(c) = is_tight(scan, q, TokKind::LParen).then(|| close_le(scan, q, 3)).flatten() { q = c + 1; }
            let sep_q = q; q = scan.skip_comma(q);
            if scan.is_kind(q, TokKind::Amp) || scan.is_word_ci(q, "and") { q += 1; }
            if !(q > sep_q && scan.is_kind(q, TokKind::Number) && !scan.is_year(q) && not_blank(scan, q)) || (scan.is_kind(q + 1, TokKind::Word) && vocab().match_surface(scan, q + 1, sflags::SERIES).is_some()) { break; }
            i = trim_em_dash(scan, q, scan_prov_id(scan, q, scan.text.len(), bare_spec).unwrap_or(q + 1));
        }
    }
    Some((i, scan.tok_span(start, i)))
}
fn parse_section_number(scan: &DocScan<'_>, start: usize) -> Option<(usize, ByteSpan)> {
    if !scan.is_kind(start, TokKind::Number) { return None; }
    let mut i = scan_prov_id(scan, start, scan.text.len(), IdScanSpec { allow_space_paren: true, allow_brackets: false, allow_dash_upper: true, allow_sub_parens: true, max_word: 3 })?;
    while is_tight(scan, i, TokKind::Dot) && is_tight(scan, i + 1, TokKind::LParen) {
        let Some(c) = close_le(scan, i + 1, 3) else { break }; i = c + 1;
        while let Some(c2) = is_tight(scan, i, TokKind::LParen).then(|| close_le(scan, i, 3)).flatten() { i = c2 + 1; }
    }
    while i >= start + 3 && scan.is_kind(i - 1, TokKind::RParen) && scan.is_kind(i - 3, TokKind::LParen) && scan.tokens[i - 3].has(tf::SPACE_BEFORE) && (scan.tokens[i - 2].has(tf::IS_YEAR) || scan.tokens[i - 2].has(tf::HAS_UPPER)) { i -= 3; }
    Some((i, scan.tok_span(start, i)))
}

fn parse_chapter_id(scan: &DocScan<'_>, start: usize) -> Option<(usize, ByteSpan)> {
    let (toks, t0, mut i) = (&scan.tokens, *scan.tokens.get(start)?, start);
    if t0.kind == TokKind::Word && t0.len <= 3 && t0.has(tf::ALL_UPPER) {
        i += 1 + usize::from(toks.get(start + 1).is_some_and(|t| matches!(t.kind, TokKind::Dash | TokKind::Dot) && !t.has(tf::NEWLINE_BEFORE)));
        if is_upper_range(scan, i, 1, 1) && !toks[i].has(tf::SPACE_BEFORE) && toks.get(i + 1).is_some_and(|t| matches!(t.kind, TokKind::Dot | TokKind::Dash) && !t.has(tf::SPACE_BEFORE)) { i += 2; }
        if !scan.is_kind(i, TokKind::Number) || !is_same_line(scan, i) { return None; }
        i += 1 + usize::from(is_tight_dot(scan, i + 1) && is_tight(scan, i + 2, TokKind::Number)) * 2;
    } else if t0.kind == TokKind::Number && t0.len <= 4 {
        i += 1 + usize::from(toks.get(start + 1).is_some_and(|t| matches!(t.kind, TokKind::Colon | TokKind::Dash | TokKind::Dot) && !t.has(tf::SPACE_BEFORE)) && is_tight(scan, start + 2, TokKind::Number)) * 2;
        i += usize::from(is_upper_range(scan, i, 1, 2) && !toks[i].has(tf::SPACE_BEFORE));
    } else { return None; }
    Some((i, scan.tok_span(start, i)))
}

fn parse_eu_leg(scan: &DocScan<'_>, start: usize) -> Option<(usize, usize, ByteSpan, ByteSpan, Option<i32>, Authority)> {
    let (toks, mut i) = (&scan.tokens, start);
    if tok_word_eq(scan, i, "Common") { if !scan.is_word_ci(i + 1, "Position") { return None; } i += 1; }
    else if tok_eq_any(scan, i, &["Council", "Commission"]) { i += 1 + usize::from(scan.is_word_any(i + 1, &["implementing", "delegated"])); if !scan.is_word_any(i, &["regulation", "directive", "decision"]) { return None; } }
    let (auth, mut has_eu_tag) = (if scan.is_word_ci(i, "regulation") { Authority::Regulation } else { Authority::Statute }, false);
    i += 1;
    if let Some(c) = toks.get(i).is_some_and(|t| matches!(t.kind, TokKind::LParen | TokKind::LBracket)).then(|| scan.matching_close(i)).flatten().filter(|&c| c == i + 2 && tok_eq_any(scan, i + 1, &["EU", "EC", "EEC", "Euratom"])) { has_eu_tag = true; i = c + 1; }
    i = skip_no_opt(scan, i, &["no", "number"]);
    let (n1, n2) = (*toks.get(i)?, *toks.get(i + 2)?);
    if n1.kind != TokKind::Number || !scan.is_kind(i + 1, TokKind::Slash) || n2.kind != TokKind::Number { return None; }
    let mut end_i = i + 3;
    if scan.is_kind(end_i, TokKind::Slash) && tok_eq_any(scan, end_i + 1, &["EU", "EC", "EEC", "CFSP", "JHA"]) { has_eu_tag = true; end_i += 2; }
    if !has_eu_tag && !n1.has(tf::IS_YEAR) && !n2.has(tf::IS_YEAR) && !(tok_word_eq(scan, start, "Directive") && n1.len == 2 && (2..=4).contains(&n2.len)) { return None; }
    let y_num = n1.has(tf::IS_YEAR).then(|| parse_year_i32(n1.slice(scan.text))).flatten().or_else(|| n2.has(tf::IS_YEAR).then(|| parse_year_i32(n2.slice(scan.text))).flatten());
    let (ser, num, mut full_end) = (scan.tok_span(start, i), scan.tok_span(i, end_i), end_i);
    if scan.is_word_ci(end_i, "of") && scan.is_word_ci(end_i + 1, "the") && tok_eq_any(scan, end_i + 2, &["European", "Council", "Commission"]) {
        let mut p = scan_to_pred(scan, end_i + 3, end_i + 56, |k| {
            let t = toks[k];
            matches!(t.kind, TokKind::Dot | TokKind::Semi | TokKind::LParen | TokKind::LBracket) || (t.kind == TokKind::Word && { let w = t.slice(scan.text); w == "OJ" || (matches_ascii_ci(w, &["repealing", "amending", "supplementing"]) && scan.is_word_any(k + 1, &["directive", "regulation", "decision", "council", "commission"])) || (matches_ascii_ci(w, &["directive", "regulation", "decision"]) && (k + 1..(k + 6).min(toks.len())).any(|j| toks[j].kind == TokKind::Slash && scan.is_kind(j + 1, TokKind::Number))) })
        });
        if p > end_i + 4 { while p > end_i && (toks[p - 1].kind == TokKind::Comma || scan.is_word_ci(p - 1, "and")) { p -= 1; } full_end = p; }
    }
    Some((end_i, full_end, ser, num, y_num, auth))
}

fn parse_subsidiary_tail(scan: &DocScan<'_>, start: usize, ser_txt: &str) -> Option<(usize, ByteSpan, Option<ByteSpan>, Option<i32>)> {
    let (toks, mut i) = (&scan.tokens, start);
    if i >= toks.len() || toks[i].has(tf::BLANK_LINE_BEFORE) { return None; }
    let ret = |e: usize, s_b: usize, (ys, yn): (Option<ByteSpan>, Option<i32>)| Some((e, ByteSpan::new(s_b, toks[e - 1].end()), ys, yn));
    let ser_clean = ser_txt.trim_end_matches('.');
    if matches_ascii_ci(ser_clean, FOREIGN_GAZ_SERIES) {
        let g0 = scan.skip_comma(i);
        if ser_txt.eq_ignore_ascii_case("rps") && scan.is_year(g0) && scan.is_kind(g0 + 1, TokKind::Slash) && scan.is_num_le(g0 + 2, 3) && scan.is_kind(g0 + 3, TokKind::Slash) && scan.is_num_le(g0 + 4, 4) { return ret(g0 + 5, toks[g0].start as usize, opt_yr(scan.tok_year(g0))); }
        let dm = g0 + usize::from(scan.is_word_ci(g0, "of")); let mut c = TokCur::new(scan, dm);
        if let Some((ys, yn)) = c.eat_date() { return ret(if scan.is_kind(c.i, TokKind::Slash) && scan.is_num_le(c.i + 1, 6) { c.i + 2 } else { eat_comma_pg(scan, c.i) }, toks[dm].start as usize, (Some(ys), yn)); }
        let g = g0 + usize::from(tok_eq_any(scan, g0, &["RS", "SFRY"]));
        if let Some((g_ys, g_yn)) = scan.tok_year(g) {
            let k = skip_no_opt(scan, scan.skip_comma(g + 1 + usize::from(tok_eq_any(scan, g + 1, &["I", "II"]))), &["p", "pp", "item", "pos", "no", "nos", "nr", "number"]);
            if scan.is_num_le(k, 6) { return ret(eat_item_pos(scan, k + 1), toks[g].start as usize, (Some(g_ys), g_yn)); }
        }
        let mut g = g0;
        if scan.is_word_any(g, &["n", "no", "nos", "nr"]) {
            g += 1 + usize::from(toks.get(g + 1).is_some_and(|t| t.kind == TokKind::Dot || t.slice(scan.text) == "\u{00b0}"));
            if scan.is_num_le(g, 6) {
                let (mut ke, mut yr) = (g + 1, (None, None));
                if scan.is_kind(ke, TokKind::Slash) && toks.get(ke + 1).is_some_and(|t| t.kind == TokKind::Number && matches!(t.len, 2 | 4)) { yr = opt_yr(scan.tok_year(ke + 1)); ke += 2; }
                else { ke = eat_item_pos(scan, ke); }
                return ret(ke, toks[g].start as usize, yr);
            }
        }
    }
    if toks[i].kind == TokKind::Slash {
        return toks.get(i + 1).zip(toks.get(i + 2)).zip(toks.get(i + 3)).and_then(|((n1, d), n2)| {
            if !(n1.kind == TokKind::Number && (n1.len == 2 || n1.has(tf::IS_YEAR)) && d.kind == TokKind::Dash && n2.kind == TokKind::Number && n2.len <= 5) { return None; }
            let mut e = i + 4;
            if let Some(c) = close_paren_within(scan, e, 3).filter(|&c| c == e + 2 && scan.is_word_any(e + 1, &["nt", "nu"])) { e = c + 1; }
            else if is_same_line(scan, e) && tok_eq_any(scan, e, &["NT", "NU"]) { e += 1; }
            ret(e, n1.start as usize, opt_yr(scan.tok_year(i + 1)))
        });
    }
    let p0 = scan.skip_comma(i);
    let is_ca_reg_comp = matches_ascii_ci(ser_clean, &["crc", "c.r.c", "rrs", "r.r.s", "rrq", "r.r.q", "rro", "r.r.o"]);
    if p0 > i || is_ca_reg_comp {
        if let Some(p) = scan.skip_label_dot(p0, &["c", "ch", "reg"]).filter(|&p| scan.is_num_le(p, 5)) {
            let e = p + 1 + usize::from(is_tight_dot(scan, p + 1) && is_tight_num_le(scan, p + 2, 3)) * 2;
            return Some((e, scan.tok_span(p, e), None, None));
        }
    }
    if toks[i].has(tf::IS_YEAR) && scan.is_kind(i + 1, TokKind::Comma) { if let Some(p) = scan.skip_label_dot(i + 2, &["reg", "r", "c"]).filter(|&p| scan.is_num_le(p, 5)) { return Some((p + 1, toks[p].span(), Some(toks[i].span()), parse_year_i32(toks[i].slice(scan.text)))); } }
    if is_ca_reg_comp { return None; }
    i = skip_no_opt(scan, scan.skip_dot(i), &["no", "nos", "number", "numbers", "res", "resolution"]);
    let (orig_start, mut letter_prefixed) = (toks.get(i)?.start as usize, false);
    if tok_eq_any(scan, i, &["R", "A", "B"]) {
        if is_tight(scan, i + 1, TokKind::Number) { letter_prefixed = true; i += 1; } else if is_tight(scan, i + 1, TokKind::Dash) && is_tight(scan, i + 2, TokKind::Number) { letter_prefixed = true; i += 2; }
    }
    let n1 = *toks.get(i).filter(|t| t.kind == TokKind::Number && t.len <= 6)?;
    let (num_start, mut yr) = (if letter_prefixed { orig_start } else { n1.start as usize }, opt_yr(scan.tok_year(i)));
    i += 1;
    if is_tight(scan, i, TokKind::LParen) {
        if let Some(c) = scan.matching_close(i).filter(|&c| c == i + 2 && tok_word_eq(scan, i + 1, "E")) { return ret(c + 1, num_start, yr); }
        if let Some(c) = close_le(scan, i, 4).filter(|&c| scan.is_kind(c + 1, TokKind::Slash)) { i = c + 1; }
    }
    if is_tight(scan, i, TokKind::Dash) && toks.get(i + 1).is_some_and(|t| t.kind == TokKind::Word && t.len <= 8) { i += 2; }
    if toks.get(i).is_some_and(|t| matches!(t.kind, TokKind::Slash | TokKind::Dash)) && scan.is_kind(i + 1, TokKind::Number) {
        if yr.0.is_none() { if let Some((ys, yn)) = scan.tok_year(i + 1) { yr = (Some(ys), yn); } }
        i += 2;
        if let Some(c) = close_paren_within(scan, i, 7).filter(|&c| scan.text[toks[i + 1].start as usize..toks[c - 1].end()].contains("N.I")) { i = c + 1; }
        return ret(i, num_start, yr);
    }
    if yr.0.is_some() && scan.is_word_any(i, NO_KW) { let np = scan.skip_dot(i + 1); if scan.is_num_le(np, 6) { return Some((np + 1, toks[np].span(), yr.0, yr.1)); } }
    if scan.is_word_any(i, &["of", "dated"]) {
        if let Some((e, (ys, yn))) = scan.tok_year(i + 1).map(|yr| (i + 2, yr)).or_else(|| { let mut c = TokCur::new(scan, i + 1); c.eat_date().map(|yr| (c.i, yr)) }) { return Some((e, ByteSpan::new(num_start, toks[i - 1].end()), Some(ys), yn)); }
    }
    ((letter_prefixed || matches_ascii_ci(ser_clean, &["gg", "gnr", "government gazette", "extraordinary gazette", "gazette extraordinary"])) && n1.len >= 3 && !n1.has(tf::IS_YEAR)).then(|| ret(i, num_start, yr)).flatten()
}
