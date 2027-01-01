//! Token-level secondary citation parser: Journals (registered + open-class), Book imprints/editions, Reports, News, URLs.

use crate::model::Authority as Auth;
use crate::text::{contains_any_ascii_ci as has_any, contains_ascii_ci as has_ci, is_roman_ascii, is_year_bytes, matches_ascii_ci as mci, starts_ascii_ci as starts_ci, window_end, window_start};
use crate::v2::ir::{ByteSpan as BS, CaseCite, CiteKind, ParsedCite, SecCite};
use crate::v2::lex::{tok_flags as F, DocScan as Sc, TokKind as K};
use crate::v2::parse::case::parse_page_or_num;
use crate::v2::parse::cur::{close_le, eat_dotted, eat_wrapped_year, extend_page_range as cur_ext_pg, is_no_nl, is_non_yr_num, is_tight, is_tight_dot, is_upper_range, match_pat, Pat, TokCur, ED_KW, NO_KW, NO_NUM_KW, ORD_KW, P_KW, P_PG_KW, REV_KW};
use crate::v2::parse::{cap_flags_at, ensure_cap_tags, parse_year_i32, ParseOutput as Out};
use crate::v2::vocab::{is_month, is_season, sflags as SF, vocab};
use crate::Options;

type OptS = Option<BS>;
type ImprintParts = (OptS, OptS, OptS, Option<i32>);

const P_ALL_KW: &[&str] = &["p", "pp", "at", "pg", "page", "pages"];
const VOL_NO_VN_KW: &[&str] = &["vol", "volume", "no", "nos", "v", "n"];
const ISS_ALL_KW: &[&str] = &["no", "nos", "issue", "iss", "number"];
const OPEN_J_BAD_START: &[&str] = &["This", "That", "In", "At", "On", "See", "Under", "Section", "Article", "Part", "Chapter", "No", "Nos", "Page", "Para", "Tab", "Motion", "Appeal", "Oral", "Record", "Exhibit", "Transcript", "Order", "Judgment", "Decision", "Ruling", "Notice", "Affidavit", "Statement", "Letter", "Email", "Memorandum", "Ibid", "Id", "Supra", "Infra", "Op", "Loc"];
const OPEN_J_PRE_BAD: &[&str] = &["chapter", "issue", "figure", "fig", "table", "example"];
const OPEN_J_LOWER_STOP: &[&str] = &["vol", "volume", "no", "nos", "issue", "iss", "number", "p", "pp", "at", "para", "paras", "s", "ss", "sec", "art", "see", "supra", "ibid", "id", "dated", "is", "was", "were", "are", "has", "have", "had", "will", "would", "could", "should", "may", "might", "must", "shall", "can", "did", "held", "stated", "noted", "found", "ruled", "said", "filed", "decided"];
const OPEN_J_NON_ABBREV: &[&str] = &["law", "bar", "sun", "new", "the", "age", "war", "tax", "sea", "air", "art", "act", "end", "one", "two", "six", "ten", "day", "way", "man", "men"];
const OPEN_J_NO_DOT_MID: &[&str] = &["law", "review", "journal", "studies", "press", "court", "act", "code", "case", "cases", "report", "reports", "paper", "book", "world", "state", "right", "rights", "human", "public", "legal"];
const OPEN_J_ABBREV: &[&str] = &["rev", "rep", "reps", "jour", "journ", "stud", "intl", "crim", "const", "admin", "comp", "proc", "evid", "prop", "envtl", "educ", "bull", "dig", "surv", "supp", "app", "cir", "dist", "ct", "univ", "assn", "natl", "fed", "amer", "hist", "probs", "aff", "pol", "soc", "econ", "med", "sci", "parliam", "persp", "resp", "quart", "psych", "philos", "sociol", "criminol", "comm", "gaz", "chron", "tech"];
const OPEN_J_BAD_SUBSTR: &[&[u8]] = &[b"for judicial review", b"school of law", b"press statement", b"law commission", b"restatement update", b" dated "];
const OPEN_J_FILING_SUBSTR: &[&[u8]] = &[b"motion record", b"appeal record", b"oral reasons", b"reasons for judgment"];
const OPEN_J_CONNS: &[&str] = &["of", "and", "in", "for", "the", "on", "de", "la", "des", "du", "et", "y", "en", "au", "aux", "für", "fur", "voor", "van", "droit", "travail", "social", "sociale", "cahiers", "revue", "tijdschrift", "recht", "industrielles"];
const OPEN_J_LEG_WORDS: &[&str] = &["act", "acts", "bill", "bills", "rules", "regulation", "regulations", "order", "orders", "ordinance", "directive", "article", "articles"];
const OPEN_J_BAD_1W: &[&str] = &["usd", "eur", "gbp", "cad", "aud", "section", "article", "part", "exhibit", "tab", "page", "para", "chapter", "rule", "order", "item", "schedule", "figure", "table", "no", "vol"];
const COLON_CITY_STOP: &[&str] = &["note", "see", "section", "article", "chapter", "part", "table", "figure", "schedule", "case", "law", "act", "re", "held", "per", "ratio", "issue", "question", "answer", "conclusion", "summary", "background", "introduction", "abstract", "keywords", "email", "tel", "fax", "source", "http", "https", "warning", "caution", "example", "parties", "plaintiff", "defendant", "counsel", "coram", "judge", "appellant", "respondent", "claimant", "petitioner", "applicant"];
const WORD_ORDINALS: &[&str] = &["first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth", "tenth", "eleventh", "twelfth", "thirteenth", "fourteenth", "fifteenth", "sixteenth", "seventeenth", "eighteenth", "nineteenth", "twentieth", "revised", "rev", "new"];
const PUB_CONNS: &[&str] = &["and", "of", "und", "et", "de", "la", "for", "in"];
const PUB_CUES: &[&str] = &["press", "university", "publishing", "publishers", "books", "verlag", "editions", "publications", "handbooks", "printer"];
const PUB_ABBREVS: &[&str] = &["co", "inc", "ltd", "bros", "sons", "corp", "univ", "pub", "publ", "ed", "st"];
const AU_STATES: &[&str] = &["NSW", "VIC", "QLD", "WA", "SA", "ACT", "TAS", "NT"];
const STD_CODES: &[&str] = &["AS", "NZS", "ISO", "IEC", "ASTM", "IEEE", "ANSI"];
const LRC_CODES: &[&str] = &["NZLC", "ALRC", "NSWLRC", "VLRC", "QLRC", "SALRC", "HKAS", "HKFRS", "Wai"];
const CMND_CODES: &[&str] = &["Cmnd", "Cmd", "Cm", "CP", "LRC"];
const SUBMISSION_CUES: &[&[u8]] = &[b"submission", b"consultation", b"exposure draft", b"working paper", b"guidelines", b"guidance", b"report", b"guide", b"manual", b"briefing", b"inquiry", b"white paper", b"green paper", b"discussion paper", b"issues paper", b"research paper", b"occasional paper", b"press release", b"statement"];
const URL_TAIL_CUES: &[&[u8]] = &[b"http://", b"https://", b"www.", b"online:", b"available at"];
const TREATY_NOUNS: &[&[u8]] = &[b"convention", b"treaty", b"protocol", b"agreement", b"charter"];
const INFRA_URLS: &[&[u8]] = &[b"orcid.org/", b"creativecommons.org/licenses/", b"w3.org/tr/"];
const MASTHEAD_PRE: &[&[u8]] = &[b"homepage:", b"home page:", b"downloaded from", b"cite this article", b"corresponding author", b"follow this and additional works", b"original article is properly cited", b"licensed under"];
const MASTHEAD_EARLY: &[&[u8]] = &[b"issn", b"suggested citation", b"recommended citation", b"published online", b"keywords:", b"abstract:"];
const DOI_META_PRE: &[&[u8]] = &[b"volume", b"vol.", b"issue", b"journal", b"keywords", b"published online", b"abstract", b"university", b"faculty of"];
const DOI_META_POST: &[&[u8]] = &[b"keywords", b"abstract", b"published online"];
const BOOK_CH_QUOTE_IN: &[&[u8]] = &[b"\" in ", b"\", in ", "\u{201d} in ".as_bytes(), "\u{201d}, in ".as_bytes(), "\u{2019} in ".as_bytes(), "\u{2019}, in ".as_bytes(), "\u{00bb} dans ".as_bytes(), "\u{00bb}, dans ".as_bytes(), "\u{201d} dans ".as_bytes(), b"\" dans "];
const BOOK_CH_ED_CUES: &[&[u8]] = &[b" ed", b" (ed", b"(eds", "\u{00e9}d".as_bytes(), b" dir.", b" dir,", b"(dir", b"handbook", b"companion"];
/// True when `s` reads as a quoted chapter inside an edited or `"in"`/`"dans"` book context.
#[inline] pub(crate) fn is_book_chapter_context(s: &str) -> bool {
    s.contains(['"', '\'', '\u{201d}', '\u{2019}', '\u{00bb}']) && (has_any(s, BOOK_CH_QUOTE_IN) || ((s.contains(" in ") || s.contains(" dans ")) && has_any(s, BOOK_CH_ED_CUES)))
}
const TREATISE_PATS: &[(&[Pat], bool, bool)] = &[
    (&[Pat::Lit("Canadian"), Pat::Lit("Encyclopedic"), Pat::Lit("Digest")], false, false),
    (&[Pat::Lit("Supreme"), Pat::Lit("Court"), Pat::Lit("Practice")], true, true), (&[Pat::Lit("White"), Pat::Lit("Book")], true, true),
];
type ReportPat = (u8, &'static [Pat], Auth, &'static str, i8, usize);
const REPORT_PATS: &[ReportPat] = &[
    (b'A', &[Pat::Lit("Alert"), Pat::Lit("Digest"), Pat::OptSym(K::Comma), Pat::LitAny(NO_KW), Pat::OptSym(K::Dot), Pat::Num(1, 3), Pat::Lit("of"), Pat::Year], Auth::GovernmentDocument, "report_grammar", -3, 2),
    (b'H', &[Pat::LitAny(&["HC", "HL"]), Pat::LitAny(&["deb", "debs", "debates"]), Pat::OptSym(K::Dot)], Auth::Debate, "parliamentary_grammar", 0, 2),
];

// -- Emission & token helpers --
#[inline(always)] fn ik(s: &Sc<'_>, i: usize, k: K) -> bool { s.is_kind(i, k) }
#[inline(always)] fn sp(s: &Sc<'_>, a: usize, b: usize) -> BS { s.tok_span(a, b) }
#[inline(always)] fn span_to(s: &Sc<'_>, sb: usize, ei: usize) -> BS { BS::new(sb, s.tokens[ei - 1].end()) }
#[inline(always)] fn skip_j_sep(s: &Sc<'_>, i: usize) -> (bool, usize) { let sep = s.tokens.get(i).is_some_and(|t| matches!(t.kind, K::Colon | K::Comma)); (sep, i + usize::from(sep)) }
#[inline(always)] fn cf_at(s: &Sc<'_>, cf: &[u32], cur: &mut usize, i: usize) -> u32 { cap_flags_at(&s.cap_tokens, cf, cur, i).unwrap_or(0) }
#[inline(always)] fn has_book_flag(s: &Sc<'_>, i: usize, flag: u32) -> bool { vocab().first_info(s.slice(i)).is_some_and(|f| f.flags & flag != 0) && vocab().match_surface(s, i, flag).is_some() }
#[inline(always)] fn close_2(s: &Sc<'_>, p: usize, open: K, no_nl: bool) -> bool { (if no_nl { is_no_nl(s, p, open) } else { ik(s, p, open) }) && s.matching_close(p) == Some(p + 2) }
#[inline(always)] fn is_vol_no_iss(w: &str) -> bool { w.len() <= 6 && matches!(w.as_bytes()[0] | 0x20, b'v' | b'n' | b'i') && (mci(w, &VOL_NO_VN_KW[..4]) || mci(w, &ISS_ALL_KW[2..4])) }
/// Shared `tight (: | . | / | -)` + optional `/NN` issue eater for volume- and year-anchored journals.
#[inline] fn eat_tight_iss(s: &Sc<'_>, q: usize, allow_dot: bool, allow_slash: bool, allow_dash: bool) -> Option<(usize, BS)> {
    let ts = &s.tokens;
    let sep = ts.get(q)?;
    let ok_sep = !sep.has(F::NEWLINE_BEFORE) && ((sep.kind == K::Colon && (allow_dot || !sep.has(F::SPACE_BEFORE)))
        || (!sep.has(F::SPACE_BEFORE) && ((allow_dot && sep.kind == K::Dot) || (allow_slash && sep.kind == K::Slash) || (allow_dash && sep.kind == K::Dash))));
    let n = ok_sep.then(|| ts.get(q + 1)).flatten()?;
    if n.kind != K::Number || n.len > 3 || n.has(F::NEWLINE_BEFORE) || (sep.kind != K::Colon && n.has(F::SPACE_BEFORE)) { return None; }
    if sep.kind == K::Dash && !ts.get(q + 2).is_some_and(|t| t.kind == K::Word && t.has(F::STARTS_UPPER) && t.has(F::SPACE_BEFORE)) { return None; }
    let ie = q + if allow_dot && is_tight(s, q + 2, K::Slash) && s.is_num_le(q + 3, 2) { 4 } else { 2 };
    Some((ie, sp(s, q + 1, ie)))
}
#[inline(always)] fn eat_imprint_paren(s: &Sc<'_>, p: usize, max_off: usize) -> Option<(usize, ImprintParts)> { let c = close_le(s, p, max_off).filter(|_| ik(s, p, K::LParen))?; Some((c + 1, parse_imprint_parts(s, p, c)?)) }
#[inline(always)] fn push_sec(out: &mut Out, span: BS, k: SecCite, yn: Option<i32>, r: &'static str) { out.cites.push(ParsedCite::new(span, CiteKind::Sec(k), yn, r)); }
#[inline(always)] fn emit_sec(out: &mut Out, span: BS, end: usize, k: SecCite, yn: Option<i32>, r: &'static str) -> Option<usize> { push_sec(out, span, k, yn, r); Some(end) }
#[inline(always)] fn j_sec(volume: OptS, year: OptS, journal: BS, issue: OptS, page: OptS, bracketed: bool) -> SecCite { SecCite::Journal { volume, year, journal, issue, page, bracketed } }
#[inline(always)] fn book_plain(place: OptS, publisher: OptS, year: OptS, page: OptS, chapter: bool) -> SecCite { SecCite::Book { edition: None, place, publisher, year, page, chapter } }
#[inline(always)] fn push_book_ed(out: &mut Out, span: BS, edition: OptS, year: OptS, yn: Option<i32>, r: &'static str) { push_sec(out, span, SecCite::Book { edition, place: None, publisher: None, year, page: None, chapter: false }, yn, r); }
#[inline(always)] fn is_paren_series_ord(s: &Sc<'_>, p: usize, c: usize) -> bool {
    ik(s, p, K::LParen) && c == p + 3 && s.is_num_le(p + 1, 2) && is_tight(s, p + 2, K::Word) && matches!(s.slice(p + 2), "st" | "nd" | "rd" | "th" | "d")
}
#[inline] fn skip_j_paren(s: &Sc<'_>, j_end: usize, allow_br: bool, check_fc: bool) -> (usize, usize, Option<usize>) {
    let ok = s.tokens.get(j_end).is_some_and(|tk| tk.kind == K::LParen || (allow_br && tk.kind == K::LBracket));
    let Some(c) = ok.then(|| s.close_within(j_end, 5)).flatten() else { return (j_end, j_end, None) };
    let fc = (check_fc && c == j_end + 2 && s.is_word_ci(j_end + 1, "forthcoming")).then_some(c + 1);
    if !s.tokens[j_end + 1].has(F::IS_YEAR) { (c + 1, if is_paren_series_ord(s, j_end, c) { c + 1 } else { j_end }, fc) } else { (j_end, j_end, fc) }
}
#[inline(always)] fn match_reg_journal(s: &Sc<'_>, i: usize, cf: u32, mask: u32) -> Option<usize> {
    if cf & mask == 0 && !(is_upper_range(s, i, 1, 1) && is_no_nl(s, i + 1, K::Dot)) { return None; }
    vocab().match_surface(s, i, mask).filter(|&(_, mf)| mf & SF::TREATY_SERIES == 0).map(|(je, _)| je)
}
#[inline(always)] fn ext_pg(s: &Sc<'_>, pe: usize) -> usize { if is_tight(s, pe, K::Dash) && s.tokens.get(pe + 1).is_some_and(|t| t.kind == K::Number && !t.has(F::BLANK_LINE_BEFORE) && t.len <= 6) { pe + 2 } else { pe } }
#[inline(always)] fn skip_pg_pre(s: &Sc<'_>, p: usize, labels: &[&str]) -> (usize, bool) { let p = s.skip_comma(p); s.skip_label_dot(p, labels).map_or((p, false), |np| (np, true)) }
#[inline(always)] fn parse_pg_rng(s: &Sc<'_>, p: usize) -> Option<(usize, BS)> { let (pe, ps) = parse_page_or_num(s, p)?; Some((ext_pg(s, pe), ps)) }
#[inline(always)] fn parse_pg_blank(s: &Sc<'_>, q: usize, allow_bl: bool) -> Option<(usize, BS)> { parse_page_or_num(s, q).or_else(|| (allow_bl && s.tokens.get(q).is_some_and(|t| t.has(F::BLANK_LINE_BEFORE) && t.kind == K::Number && t.len <= 5)).then(|| (q + 1, s.tokens[q].span()))) }
#[inline(always)] fn opt_pg(s: &Sc<'_>, p: usize, labels: &[&str]) -> (usize, OptS) { parse_pg_rng(s, skip_pg_pre(s, p, labels).0).map_or((p, None), |(pe, ps)| (pe, Some(ps))) }
#[inline(always)] fn eat_yr_comma(s: &Sc<'_>, p: usize) -> (usize, OptS, Option<i32>) { if ik(s, p + 1, K::Comma) { if let Some((ys, yn)) = s.tok_year(p) { return (p + 2, Some(ys), yn); } } (p, None, None) }
#[inline(always)] fn is_word_ord(w: &str) -> bool { mci(w, WORD_ORDINALS) }
#[inline(always)] fn yr_opt_pg(s: &Sc<'_>, p: usize) -> Option<(usize, BS, Option<i32>, OptS)> { let (ay, ys, yn) = trail_yr_paren(s, p); let ys = ys?; let (ei, pg) = opt_pg(s, ay, P_KW); Some((ei, ys, yn, pg)) }
#[inline] fn parse_labeled_num(s: &Sc<'_>, mut p: usize, labels: &[&str], max_len: u16, allow_yr: bool, allow_sep: bool) -> Option<(usize, BS, bool)> {
    let had = if let Some(np) = s.skip_label_dot(p, labels) { p = np; true } else { false };
    if s.is_word_any(p, NO_KW) { p = s.skip_dot(p + 1); }
    let t = s.tokens.get(p)?; if t.kind != K::Number || t.len > max_len || (!allow_yr && t.has(F::IS_YEAR)) { return None; }
    let end = p + 1 + if allow_sep && s.tokens.get(p + 1).is_some_and(|x| matches!(x.kind, K::Slash | K::Dash) && !x.has(F::SPACE_BEFORE)) && s.is_num_le(p + 2, 4) { 2 } else { 0 };
    Some((end, sp(s, p, end), had))
}
#[inline] fn parse_paren_issue(s: &Sc<'_>, p: usize, max_len: u16, allow_mo: bool, allow_fc: bool) -> Option<(usize, BS)> {
    if !is_no_nl(s, p, K::LParen) { return None; }
    let (ts, c) = (&s.tokens, s.matching_close(p)?);
    let ok = (c == p + 2 && ((ts[p + 1].kind == K::Number && ts[p + 1].len <= max_len && !ts[p + 1].has(F::IS_YEAR))
        || (allow_mo && ts[p + 1].kind == K::Word && (is_month(s.slice(p + 1)) || is_season(s.slice(p + 1)) || (allow_fc && s.slice(p + 1).eq_ignore_ascii_case("forthcoming"))))))
        || (c == p + 4 && s.is_num_le(p + 1, 3) && ik(s, p + 2, K::Dash) && s.is_num_le(p + 3, 3));
    ok.then(|| (c + 1, sp(s, p + 1, c)))
}
#[inline] fn is_ord_tok(s: &Sc<'_>, i: usize) -> Option<usize> {
    let (n, suf) = (*s.tokens.get(i)?, *s.tokens.get(i + 1)?);
    (n.kind == K::Number && n.len <= 2 && suf.kind == K::Word && !suf.has(F::NEWLINE_BEFORE) && mci(s.slice(i + 1), ORD_KW) && (!suf.has(F::SPACE_BEFORE) || s.is_word_any(i + 2, ED_KW))).then_some(i + 2)
}
#[inline] fn trail_yr_paren(s: &Sc<'_>, mut i: usize) -> (usize, OptS, Option<i32>) {
    let (ts, orig) = (&s.tokens, i);
    while ik(s, i, K::Comma) && is_non_yr_num(s, i + 1, 5) && i < orig + 12 { i = ext_pg(s, i + 2); }
    if !ts.get(i).is_some_and(|t| t.kind == K::LParen && !t.has(F::BLANK_LINE_BEFORE)) { return (orig, None, None); }
    if let Some((e, ys, yn)) = eat_wrapped_year(s, i, K::LParen, K::RParen) { return (e, Some(ys), yn); }
    let Some(c) = s.matching_close(i) else { return (orig, None, None); };
    let y_idx = if c == i + 3 && is_tight(s, i + 2, K::Word) && ts[i + 2].len == 1 { Some(i + 1) }
        else if (i + 3..=i + 6).contains(&c) && ts[i + 1..c - 1].iter().any(|t| t.kind == K::Word && (is_month(t.slice(s.text)) || is_season(t.slice(s.text))))
            && ts[i + 1..c - 1].iter().all(|t| matches!(t.kind, K::Dot | K::Comma | K::Dash | K::Slash) || (t.kind == K::Word && (is_month(t.slice(s.text)) || is_season(t.slice(s.text))))) { Some(c - 1) }
        else { None };
    if let Some((ys, yn)) = y_idx.and_then(|yi| s.tok_year(yi)) { return (c + 1, Some(ys), yn); }
    (orig, None, None)
}
#[inline] fn pre_quote(s: &Sc<'_>, mut k: usize) -> bool {
    let ts = &s.tokens; if k > 0 && ts[k - 1].kind == K::Comma { k -= 1; }
    k > 0 && match ts[k - 1].kind { K::QuoteStraight => true, K::QuoteClose => s.slice(k - 1) != "\u{2019}" || s.has_pair(k - 1), K::OtherPunct => matches!(s.slice(k - 1), "\u{00bb}" | "\u{2016}"), _ => false }
}
#[inline(always)] fn eat_opt_yr(s: &Sc<'_>, p: usize, no_nl: bool) -> Option<(usize, BS, Option<i32>)> {
    if no_nl && s.tokens.get(p).is_some_and(|t| t.has(F::NEWLINE_BEFORE)) { return None; }
    s.tok_year(p).map(|(ys, yn)| (p + 1, ys, yn)).or_else(|| eat_wrapped_year(s, p, K::LParen, K::RParen))
}
/// Shared URL scanner: walks from `start` up to `limit` stopping at whitespace, `>`, `)`, `]`, and optionally quotes.
#[inline] pub(crate) fn scan_url_end(text: &str, start: usize, limit: usize, stop_quotes: bool) -> usize {
    let (bytes, lim, mut end) = (text.as_bytes(), limit.min(text.len()), start);
    while end < lim {
        let b = bytes[end];
        if b.is_ascii_whitespace() || matches!(b, b'>' | b')' | b']') || (stop_quotes && matches!(b, b'"' | b'\'')) { break; }
        if stop_quotes && b >= 0x80 { if let Some(ch) = text[end..].chars().next() { if ch.is_whitespace() || matches!(ch, '\u{201c}' | '\u{201d}' | '\u{2018}' | '\u{2019}' | '\u{00ab}' | '\u{00bb}') { break; } end += ch.len_utf8(); continue; } }
        end += 1;
    }
    end
}
#[inline] pub(crate) fn trim_url_trail(bytes: &[u8], start: usize, mut end: usize) -> usize { while end > start && matches!(bytes[end - 1], b'.' | b',' | b';' | b':') { end -= 1; } end }
/// Validate a bare `domain.tld/path` URL without an explicit scheme (`globalnews.ca/news/...`).
#[inline] fn validate_bare_domain_url(inner: &str) -> bool {
    if inner.len() <= 8 || inner.contains("://") || starts_ci(inner, &["www.", "perma.cc/", "doi."]) || !inner.contains('/') || inner.contains('@') { return false; }
    let host = inner.split('/').next().unwrap_or("");
    host.rsplit_once('.').is_some_and(|(_, tld)| (2..=12).contains(&tld.len()) && tld.bytes().all(|b| b.is_ascii_alphabetic()) && host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')))
}

// -- Single-pass open-class journal scanner --
#[derive(Clone, Copy)] struct OpenScan { end: usize, words: usize, cap_words: usize, first_dot: Option<usize>, first_comma: Option<usize>, has_cue: bool, has_news: bool, has_filing: bool, last_cap_i: usize, last_cap_cf: u32 }
#[derive(Clone, Copy)] struct OpenJournal { end: usize, has_cue: bool, has_news: bool, cap_words: usize, ends_with_leg: bool }

/// Walk candidate open-class journal tokens ONCE, returning bounds + cue flags before `finalize_open_journal`.
fn scan_open_journal(s: &Sc<'_>, cf: &[u32], mut cap_cur: usize, start: usize, max_w: usize, allow_sc: bool, cap_mode: bool) -> Option<OpenScan> {
    let (ts, voc, t0) = (&s.tokens, vocab(), *s.tokens.get(start)?);
    if t0.kind != K::Word || !t0.has(F::STARTS_UPPER) { return None; }
    let w0 = t0.slice(s.text);
    let mo_blk = is_month(w0) && !(w0 == "Mai" && ts.get(start + 1).is_some_and(|nx| nx.kind == K::Word && (if nx.has(F::STARTS_UPPER) { let mut c = cap_cur; cf_at(s, cf, &mut c, start + 1) } else { voc.surface_flags(nx.slice(s.text)) }) & SF::JOURNAL_CUE != 0));
    if mo_blk || mci(w0, OPEN_J_BAD_START) || (start > 0 && s.is_word_any(start - 1, OPEN_J_PRE_BAD)) { return None; }
    let (mut i, mut words, mut cap_words, mut lo_pre, mut first_lo) = (start, 0usize, 0usize, 0usize, 0usize);
    let (mut has_cue, mut has_news, mut has_filing, mut prev_dot) = (false, false, false, false);
    let (mut first_dot, mut first_comma, mut last_cap_i, mut last_cap_cf) = (None, None, usize::MAX, 0u32);
    while i < ts.len() && words < max_w && (words == 0 || !ts[i].has(F::BLANK_LINE_BEFORE)) {
        let t = ts[i]; if words > 0 && t.has(F::NEWLINE_BEFORE) && (t.start as usize) >= s.line_floor(t.start as usize) + 4 { break; }
        match t.kind {
            K::Word => {
                let w = t.slice(s.text); if w.bytes().any(|b| b.is_ascii_digit()) { break; }
                if t.has(F::STARTS_UPPER) {
                    if words > 0 && is_vol_no_iss(w) { break; }
                    let sf = cf_at(s, cf, &mut cap_cur, i);
                    if sf & SF::NEWS_CUE != 0 { has_news = true; has_cue = true; } else if sf & SF::JOURNAL_CUE != 0 || w.eq_ignore_ascii_case("annals") { has_cue = true; }
                    last_cap_i = i; last_cap_cf = sf; if matches!(w.as_bytes()[0], b'R' | b'r') && mci(w, &["record", "reasons"]) { has_filing = true; }
                    words += 1; cap_words += 1; i += 1;
                    if is_tight_dot(s, i) {
                        if cap_mode && s.is_word_any(i + 1, &VOL_NO_VN_KW[..4]) { break; }
                        let (nd, ne) = (s.is_cap(i + 1) && is_tight_dot(s, i + 2), ts.get(i + 1).is_some_and(|nx| matches!(nx.kind, K::Comma | K::Amp | K::Number)));
                        if (w.len() <= 3 && !mci(w, OPEN_J_NON_ABBREV)) || (t.has(F::ALL_UPPER) && (nd || ne)) || (prev_dot && ne && w.len() <= 6) || (nd && w.len() <= 7 && !mci(w, OPEN_J_NO_DOT_MID)) || mci(w, OPEN_J_ABBREV) {
                            if first_dot.is_none() { first_dot = Some(i); } prev_dot = true; i += 1;
                        }
                    }
                } else if words > 0 && w == "l" && is_tight_dot(s, i + 1) && s.is_cap(i + 2) { has_cue = true; prev_dot = true; words += 1; i += 2; }
                else if words > 0 && OPEN_J_CONNS.contains(&w) { if matches!(w, "cahiers" | "revue" | "tijdschrift" | "recht") { has_cue = true; } words += 1; i += 1; }
                else if allow_sc && words > 0 && !mci(w, OPEN_J_LOWER_STOP) && !is_month(w) && (has_cue || lo_pre < 3) {
                    let sf_lo = if t.has(F::HAS_NON_ASCII) { voc.surface_flags(w) } else { voc.surface_flags_ascii(w.as_bytes()) };
                    if sf_lo & SF::JOURNAL_CUE != 0 || matches!(w, "journal" | "review" | "quarterly" | "yearbook" | "bulletin" | "gazette" | "forum") { has_cue = true; } else if !has_cue { if lo_pre == 0 { first_lo = i; } lo_pre += 1; }
                    words += 1; i += 1;
                } else { break; }
            }
            K::Amp | K::Dash if words > 0 => i += 1,
            K::Colon if words > 0 && !t.has(F::SPACE_BEFORE) && s.is_cap(i + 1) && !is_month(s.slice(i + 1)) => i += 1,
            K::Slash if words > 0 && !t.has(F::SPACE_BEFORE) && is_tight(s, i + 1, K::Word) && ts[i + 1].has(F::STARTS_UPPER) => i += 1,
            K::Comma if words > 0 && ts.get(i + 1).is_some_and(|x| (x.kind == K::Word && (x.has(F::STARTS_UPPER) || matches!(x.slice(s.text), "and" | "et")) && !is_month(x.slice(s.text)) && !is_vol_no_iss(x.slice(s.text))) || x.kind == K::Amp) => { if first_comma.is_none() { first_comma = Some(i); } i += 1; }
            K::Dot => { if first_dot.is_none() { first_dot = Some(i); } break; }
            K::QuoteClose | K::QuoteStraight if words > 0 && !t.has(F::SPACE_BEFORE) && matches!(t.slice(s.text), "'" | "\u{2019}" | "\u{201b}")
                && (ts.get(i + 1).is_some_and(|x| x.kind == K::Word && !x.has(F::SPACE_BEFORE) && (x.len <= 2 || x.has(F::STARTS_UPPER))) || (!s.has_pair(i) && ts[i - 1].kind == K::Word && s.slice(i - 1).ends_with('s') && s.is_cap(i + 1))) => { i += 1; if is_tight(s, i, K::Word) && ts[i].len <= 2 { i += 1; if is_tight_dot(s, i) { i += 1; } } }
            _ => break,
        }
    }
    if lo_pre > 0 && !has_cue { i = first_lo; }
    (i > start).then_some(OpenScan { end: i, words, cap_words, first_dot, first_comma, has_cue, has_news, has_filing, last_cap_i, last_cap_cf })
}
#[inline] fn finalize_open_journal(s: &Sc<'_>, cf: &[u32], cap_cur: usize, start: usize, os: OpenScan) -> Option<OpenJournal> {
    let (ts, voc, w0, mut has_news) = (&s.tokens, vocab(), s.slice(start), os.has_news);
    let the_news = w0 == "The" && os.cap_words == 2 && ts.get(start + 1).is_some_and(|t| {
        if t.kind != K::Word { return false; }
        let sf = if os.last_cap_i == start + 1 { os.last_cap_cf } else { voc.surface_flags(t.slice(s.text)) };
        if sf & SF::NEWS_CUE != 0 { has_news = true; }
        sf & (SF::NEWS_CUE | SF::JOURNAL_CUE) != 0 || pre_quote(s, start) || (start > 0 && ts[start - 1].kind == K::Number && !ts[start - 1].has(F::IS_YEAR))
    });
    if os.cap_words == 0 || (w0 == "The" && !the_news && (!os.has_cue || os.cap_words < 3)) { return None; }
    let raw_j = sp(s, start, os.end).slice(s.text);
    if raw_j.contains("    ") || (os.cap_words == 2 && ((raw_j.ends_with(" J.") && !raw_j[..raw_j.len() - 3].ends_with('.')) || (raw_j.ends_with(" J") && !raw_j[..raw_j.len() - 2].ends_with('.')))) || has_any(raw_j, OPEN_J_BAD_SUBSTR) || (os.has_filing && has_any(raw_j, OPEN_J_FILING_SUBSTR)) { return None; }
    let (eff_cue, last_jw) = (os.has_cue || the_news, s.slice(os.end - 1));
    let last_leg = if os.last_cap_i == os.end - 1 { os.last_cap_cf & SF::LEG_NOUN != 0 } else if s.is_cap(os.end - 1) { let mut c2 = cap_cur; cf_at(s, cf, &mut c2, os.end - 1) & SF::LEG_NOUN != 0 } else { false };
    Some(OpenJournal { end: os.end, has_cue: eff_cue, has_news, cap_words: os.cap_words, ends_with_leg: (!eff_cue && last_leg) || (!last_jw.eq_ignore_ascii_case("law") && last_leg) || mci(last_jw, &["section", "sections", "article", "articles", "clause", "rule", "schedule", "part", "division", "para", "paragraph"]) })
}
#[inline] fn parse_open_j(s: &Sc<'_>, cf: &[u32], cap_cur: usize, start: usize, allow_sc: bool) -> Option<OpenJournal> { finalize_open_journal(s, cf, cap_cur, start, scan_open_journal(s, cf, cap_cur, start, 14, allow_sc, false)?) }
pub fn parse_secondary(scan: &Sc<'_>, options: &Options, out: &mut Out) {
    parse_vol_anchored_journals(scan, out); parse_num_editions(scan, out); parse_colon_book_imprints(scan, out);
    parse_cap_anchored_secondary(scan, out); parse_year_anchored_secondary(scan, out); parse_urls(scan, options, out);
}

fn parse_vol_anchored_journals(s: &Sc<'_>, out: &mut Out) {
    let (ts, mut cap_cur) = (&s.tokens, 0usize); ensure_cap_tags(s, out);
    for &ni_u32 in &s.num_tokens {
        let (ni, ntok) = (ni_u32 as usize, ts[ni_u32 as usize]);
        if ntok.len > 5 || (ni > 0 && ((!ntok.has(F::SPACE_BEFORE) && matches!(ts[ni - 1].kind, K::Word | K::Dot | K::Slash)) || (ts[ni - 1].kind == K::OtherPunct && s.slice(ni - 1) == "#") || s.is_word_any(ni - 1, OPEN_J_PRE_BAD))) { continue; }
        let is_yr_v = ntok.has(F::IS_YEAR);
        if is_yr_v && ni > 0 && matches!(ts[ni - 1].kind, K::LParen | K::LBracket) && s.matching_close(ni - 1).is_some_and(|c| c <= ni + 4) { continue; }
        let (mut av, mut issue, mut pre_ys, mut pre_yn, mut glued_iss, mut s_start) = (ni + 1, None, None, None, false, ntok.start as usize);
        if !is_yr_v {
            if let Some((ne, iss)) = eat_tight_iss(s, av, false, true, true) { issue = Some(iss); av = ne; }
            else if close_2(s, av, K::LParen, true) {
                let inner = ts[av + 1];
                if inner.has(F::IS_YEAR) { pre_ys = Some(inner.span()); pre_yn = parse_year_i32(inner.slice(s.text)); av += 3; }
                else if (inner.kind == K::Number && inner.len <= 3) || (inner.kind == K::Word && (is_month(inner.slice(s.text)) || is_season(inner.slice(s.text)))) { issue = Some(inner.span()); glued_iss = true; av += 3; }
            }
        } else if !ts.get(av).is_some_and(|t| t.has(F::SPACE_BEFORE)) && close_2(s, av, K::LParen, true) && s.is_num_le(av + 1, 3) { issue = Some(ts[av + 1].span()); glued_iss = true; av += 3; }
        if let Some((_, ys, yn)) = (!is_yr_v && pre_ys.is_none() && ni >= 3 && !ntok.has(F::NEWLINE_BEFORE)).then(|| eat_wrapped_year(s, ni - 3, K::LParen, K::RParen)).flatten() { pre_ys = Some(ys); pre_yn = yn; s_start = ts[ni - 3].start as usize; }
        let av_cf = cf_at(s, &out.cap_flags, &mut cap_cur, av);
        let glued_pdf = av < ts.len() && !ts[av].has(F::SPACE_BEFORE) && s.is_cap(av) && ts[av].len >= 2 && if is_yr_v { av_cf & SF::JOURNAL_CUE != 0 } else { ts[av].has(F::ALL_UPPER) || is_tight_dot(s, av + 1) };
        if av >= ts.len() || ts[av].has(F::BLANK_LINE_BEFORE) || (!ts[av].has(F::SPACE_BEFORE) && !glued_iss && !glued_pdf) || !s.is_cap(av) { continue; }
        if let Some((pe, ps)) = (!is_yr_v && s.slice(av) == "NZPD").then(|| parse_page_or_num(s, av + 1)).flatten() { push_sec(out, BS::new(s_start, ts[pe - 1].end()), SecCite::Report { body: Some(ts[av].span()), number: Some(ps), year: None, authority: Auth::Debate }, None, "parliamentary_grammar"); continue; }
        if is_month(s.slice(av)) || !ts[av + 1..(av + 14).min(ts.len())].iter().take_while(|tk| !tk.has(F::BLANK_LINE_BEFORE) && tk.kind != K::Semi).any(|tk| matches!(tk.kind, K::Number | K::LParen)) { continue; }
        let (ev, eys, eyn) = if is_yr_v { (None, Some(ntok.span()), parse_year_i32(ntok.slice(s.text))) } else { (Some(ntok.span()), pre_ys, pre_yn) };
        if let Some(j_end) = match_reg_journal(s, av, av_cf, SF::JOURNAL | SF::TREATY_SERIES) {
            let (p, j_span_end, _) = skip_j_paren(s, j_end, false, false);
            let (p_num, had_p1) = skip_pg_pre(s, p, P_KW);
            let hit = match parse_pg_rng(s, p_num) {
                Some((pe, ps)) => {
                    if is_yr_v && !had_p1 && ev.is_none() && ik(s, pe, K::Comma) {
                        let (after_no, iss2) = parse_labeled_num(s, pe + 1, NO_KW, 10, true, false).map_or((pe + 1, issue), |(ne, isp, _)| (s.skip_dot(s.skip_comma(ne)), issue.or(Some(isp))));
                        let (ep, has_p2) = skip_pg_pre(s, after_no, P_KW);
                        if let Some((pe2, ps2)) = has_p2.then(|| parse_pg_rng(s, ep)).flatten() {
                            push_sec(out, span_to(s, s_start, pe2), j_sec(Some(ps), eys, sp(s, av, j_span_end), iss2, Some(ps2), false), eyn, "journal_grammar"); continue;
                        }
                    }
                    Some((pe, eys, eyn, Some(ps)))
                }
                None => yr_opt_pg(s, p_num).map(|(ei, ys, yn, pg)| (ei, eys.or(Some(ys)), eyn.or(yn), pg)),
            };
            if let Some((ei, ys, yn, pg)) = hit { push_sec(out, span_to(s, s_start, ei), j_sec(ev, ys, sp(s, av, j_span_end), issue, pg, false), yn, "journal_grammar"); continue; }
        }
        if ts[av].has(F::NEWLINE_BEFORE) { continue; }
        let Some(os) = scan_open_journal(s, &out.cap_flags, cap_cur, av, 10, is_yr_v, false) else { continue };
        let (fp, is_1w_code) = (skip_pg_pre(s, os.end, P_KW).0, os.words == 1 && is_yr_v && (2..=8).contains(&ts[av].len) && s.slice(av).bytes().filter(u8::is_ascii_uppercase).count() >= 2);
        let has_ty_q = (fp + 1..(fp + 8).min(ts.len())).any(|k| ik(s, k, K::LParen) && s.is_year(k + 1));
        if !((os.words >= 2 || is_1w_code || (os.words == 1 && !is_yr_v && has_ty_q)) && ts.get(fp).is_some_and(|t| !t.has(F::BLANK_LINE_BEFORE) && match t.kind { K::Number => !t.has(F::IS_YEAR) || (!is_yr_v && (has_ty_q || ts.get(fp + 1).is_some_and(|x| matches!(x.kind, K::Comma | K::Dash)))), K::LParen => true, K::Word => t.len <= 7, _ => false })) { continue; }
        let Some(oj) = finalize_open_journal(s, &out.cap_flags, cap_cur, av, os) else { continue };
        let (j_end, has_cue, cw_n, j_sp) = (oj.end, oj.has_cue, oj.cap_words, sp(s, av, oj.end));
        let (j_txt, is_dotted) = (j_sp.slice(s.text), j_sp.slice(s.text).contains('.') && cw_n >= 2);
        let j_bad_1w = cw_n == 1 && (av_cf & (SF::LEG_NOUN | SF::COURT) != 0 || is_month(s.slice(av)) || mci(j_txt.trim_end_matches('.'), OPEN_J_BAD_1W));
        let ok_1w = !j_bad_1w && ((ts[av].has(F::ALL_UPPER) && (2..=16).contains(&ts[av].len)) || is_1w_code || pre_quote(s, ni) || (ni > 0 && ik(s, ni - 1, K::Comma)));
        let glued_auth = glued_pdf && !is_yr_v && j_txt.contains(',') && is_upper_range(s, av + 1, 1, 1) && is_tight_dot(s, av + 2);
        let (mut leg_c, mut has_leg, mut last_lc) = (cap_cur, false, false);
        for (off, t) in ts[av..j_end].iter().enumerate() {
            if t.kind != K::Word || !t.has(F::STARTS_UPPER) { continue; }
            let (idx, w, cf) = (av + off, t.slice(s.text), cf_at(s, &out.cap_flags, &mut leg_c, av + off));
            if idx + 1 == j_end && cf & (SF::LEG_NOUN | SF::COURT) != 0 { last_lc = true; }
            if !(has_cue && w.eq_ignore_ascii_case("law")) && (mci(w, OPEN_J_LEG_WORDS) || ((!has_cue || idx + 1 == j_end) && cf & SF::LEG_NOUN != 0)) { has_leg = true; }
        }
        if j_txt.contains('\n') || glued_auth || (!is_dotted && j_txt.contains(',') && ntok.has(F::NEWLINE_BEFORE) && !is_yr_v) || has_leg || !(cw_n >= 2 || ok_1w) { continue; }
        let (mut p, mut had_no) = (s.skip_comma(j_end), false);
        if let Some((ne, iss, true)) = is_yr_v.then(|| parse_labeled_num(s, p, NO_KW, 4, true, false)).flatten() { issue = Some(iss); p = s.skip_comma(ne); had_no = true; }
        let (p, had_p) = skip_pg_pre(s, p, P_PG_KW);
        if let Some((pe_raw, pg_sp)) = (!ts.get(p).is_some_and(|t| t.has(F::NEWLINE_BEFORE) || t.slice(s.text).starts_with('_'))).then(|| parse_page_or_num(s, p)).flatten() {
            let (pe, (ty_e, ty_sp, ty_yn)) = (ext_pg(s, pe_raw), trail_yr_paren(s, ext_pg(s, pe_raw)));
            if !ts[p].has(F::IS_YEAR) || (!is_yr_v && (ty_sp.is_some() || pe > pe_raw || (had_p && has_cue) || (ik(s, pe, K::Comma) && s.is_num_le(pe + 1, 5)))) {
                if is_yr_v && pre_quote(s, ni) && ik(s, pe, K::Comma) {
                    let (ep, has_p2) = skip_pg_pre(s, parse_labeled_num(s, pe + 1, NO_KW, 10, true, false).map_or(pe + 1, |(ne, _, _)| s.skip_comma(ne)), P_KW);
                    if let Some((pe2, ps2)) = has_p2.then(|| parse_pg_rng(s, ep)).flatten() { push_sec(out, span_to(s, s_start, pe2), j_sec(Some(pg_sp), eys, j_sp, issue, Some(ps2), false), eyn, "journal_grammar"); continue; }
                }
                let allow_nc = ty_sp.is_some() && !is_yr_v && !j_bad_1w && (cw_n >= 2 || ok_1w) && !last_lc;
                let allow_by = is_yr_v && !j_bad_1w && (had_no || (is_1w_code && (had_p || pe > pe_raw || pre_quote(s, ni))) || (pre_quote(s, ni) && cw_n >= 2));
                if (has_cue && cw_n >= 2) || (is_dotted && ty_sp.is_some()) || allow_nc || allow_by {
                    let imm = ty_sp.is_some() && ik(s, pe, K::LParen);
                    push_sec(out, span_to(s, s_start, if imm { ty_e } else { pe }), j_sec(ev, if imm { eys.or(ty_sp) } else { eys }, j_sp, issue, Some(pg_sp), false), if imm { eyn.or(ty_yn) } else { eyn }, "journal_grammar"); continue;
                }
            }
        }
        if let Some((ei, ys, yn, pg)) = yr_opt_pg(s, p).filter(|&(_, _, _, pg)| (has_cue || (!is_yr_v && !j_bad_1w && (cw_n >= 2 || ok_1w))) && !(j_txt.contains(',') && pg.is_none() && issue.is_none()) && (has_cue || pg.is_some() || (issue.is_some() && ok_1w))) { push_sec(out, span_to(s, s_start, ei), j_sec(ev, eys.or(Some(ys)), j_sp, issue, pg, false), eyn.or(yn), "article_grammar"); }
    }
}

// -- Pass 2: Numeric book editions --
fn parse_num_editions(s: &Sc<'_>, out: &mut Out) {
    let ts = &s.tokens;
    for &ni_u32 in &s.num_tokens {
        let ni = ni_u32 as usize; if ts[ni].len > 2 { continue; }
        if s.is_word_any(ni + 1, ED_KW) && s.slice(ni).parse::<u32>().ok().is_some_and(|n| (1..=30).contains(&n)) {
            let p = s.skip_dot(ni + 2); let (mut ys, mut yn, mut ei, mut ok) = (None, None, p, false);
            if let Some((ne, (_, _, y, n))) = eat_imprint_paren(s, p, 16) { ys = y; yn = n; ei = ne; ok = true; } else if ik(s, p, K::Comma) && ts.get(p + 1).is_some_and(|x| x.kind == K::Number || mci(x.slice(s.text), &["p", "pp", "at", "para", "s"])) { ok = true; }
            if ok { push_book_ed(out, sp(s, ni, ei), Some(sp(s, ni, ni + 2)), ys, yn, if ys.is_some() { "book_grammar" } else { "book_edition_grammar" }); continue; }
        }
        if is_tight(s, ni + 1, K::Word) && mci(s.slice(ni + 1), &["e", "er", "de"]) && is_no_nl(s, ni + 2, K::Word) && mci(s.slice(ni + 2), &["ed", "edn", "edition", "uitg", "uitgawe", "éd", "édition"]) { let bsp = sp(s, ni, s.skip_dot(ni + 3)); push_book_ed(out, bsp, Some(bsp), None, None, "book_edition_grammar"); continue; }
        if !ts.get(ni + 1).is_some_and(|t| t.kind == K::Word && t.len == 2) { continue; }
        let Some(ao) = is_ord_tok(s, ni) else { continue };
        let Some(ei_t) = (if s.is_word_any(ao, ED_KW) { Some(ao) } else if is_no_nl(s, ao, K::Word) && ts[ao].len <= 14 && s.is_word_any(ao + 1, ED_KW) { Some(ao + 1) } else { None }) else { continue };
        let (ew, has_dot) = (s.slice(ei_t), is_tight_dot(s, ei_t + 1)); let mut ei = ei_t + 1 + usize::from(has_dot);
        let (ed_sp, has_cm, p) = (sp(s, ni, ao), ik(s, ei, K::Comma), s.skip_comma(ei));
        let (mut ys, mut yn, mut pl, mut pb, mut r) = (None, None, None, None, "book_edition_grammar");
        let pin_cap = ts.get(p).is_some_and(|t| matches!(t.kind, K::LBracket | K::Section) || (t.kind == K::Word && (t.has(F::STARTS_UPPER) || mci(t.slice(s.text), &["at", "p", "pp", "para", "paras", "s", "ch", "vol"]))));
        if let Some((ne, (a, b, y, n))) = eat_imprint_paren(s, p, 18) { pl = a; pb = b; ys = y; yn = n; ei = ne; r = "book_grammar"; } else if let Some((y, n)) = s.tok_year(p) { ys = Some(y); yn = n; ei = p + 1; }
        else if !ew.eq_ignore_ascii_case("edition") && !ew.eq_ignore_ascii_case("edn") && !(has_dot || has_cm || pin_cap || (ni > 0 && matches!(ts[ni - 1].kind, K::Comma | K::LParen)) || ei_t > ao) { continue; }
        if ni > 0 && ik(s, ni - 1, K::LParen) {
            if (ni >= 3 && (ik(s, ni - 3, K::Section) || (ni >= 5 && ik(s, ni - 5, K::Section)))) || s.clause_before(ts[ni - 1].start as usize, 140).as_bytes().windows(6).any(|w| w[0] == b'(' && is_year_bytes(&w[1..5]) && matches!(w[5], b')' | b',' | b'a'..=b'z')) { continue; }
            if let Some(cl) = s.matching_close(ni - 1).filter(|&cl| (ei..=ei + 4).contains(&cl) && ys.is_none() && !ts[ei..cl].iter().any(|t| t.has(F::IS_YEAR))) { push_book_ed(out, sp(s, ni - 1, cl + 1), Some(ed_sp), None, None, "book_edition_grammar"); } continue;
        }
        push_sec(out, sp(s, ni, ei), SecCite::Book { edition: Some(ed_sp), place: pl, publisher: pb, year: ys, page: None, chapter: false }, yn, r);
    }
}

// -- Pass 2b: Capitalized-anchor secondary forms --
struct VolFields { vol: OptS, iss: OptS, year: OptS, year_num: Option<i32>, page: OptS, end_i: usize }
fn parse_vol_fields(s: &Sc<'_>, mut q: usize, vol: OptS, year: OptS, year_num: Option<i32>, max_iters: usize, full: bool) -> VolFields {
    let (ts, mut f) = (&s.tokens, VolFields { vol, iss: None, year, year_num, page: None, end_i: q });
    for _ in 0..max_iters {
        if q >= ts.len() || ts[q].has(F::BLANK_LINE_BEFORE) { break; }
        if ts[q].kind == K::Comma { q += 1; continue; }
        if full && ts[q].kind == K::LParen && (f.vol.is_some() || f.iss.is_some()) {
            if let Some((c, yt)) = close_le(s, q, 6).and_then(|c| ts[q + 1..c].iter().find(|t| t.has(F::IS_YEAR)).map(|t| (c, t))) { f.year = Some(yt.span()); f.year_num = parse_year_i32(yt.slice(s.text)); q = c + 1; f.end_i = q; continue; }
        }
        if ts[q].kind == K::Word {
            let tw = s.slice(q);
            if full && (mci(tw, &VOL_NO_VN_KW[..2]) || (tw.eq_ignore_ascii_case("v") && ik(s, q + 1, K::Dot))) && s.is_num_le(s.skip_dot(q + 1), 4) {
                let np = s.skip_dot(q + 1); f.vol = Some(ts[np].span()); q = np + 1;
                if let Some((ne, iss)) = eat_tight_iss(s, q, false, false, false).or_else(|| is_tight(s, q, K::LParen).then(|| parse_paren_issue(s, q, 3, false, false)).flatten()) { f.iss = Some(iss); q = ne; }
            } else if mci(tw, if full { ISS_ALL_KW } else { &ISS_ALL_KW[..4] }) || (full && tw.eq_ignore_ascii_case("n") && ik(s, q + 1, K::Dot)) {
                let mut np = s.skip_dot(q + 1); if full && s.is_word_any(np, NO_KW) { np = s.skip_dot(np + 1); }
                if !s.is_num_le(np, 4) { break; }
                f.iss = Some(ts[np].span()); q = np + 1;
            } else if full && is_month(tw) { q = s.skip_dot(q + 1); continue; }
            else if mci(tw, P_ALL_KW) { let Some((pe, ps)) = parse_pg_rng(s, s.skip_dot(q + 1)) else { break }; f.page = Some(ps); q = pe; f.end_i = q; if full { break; } continue; }
            else { break; }
            f.end_i = q; continue;
        }
        if let Some((ys, yn)) = ((full && (f.vol.is_some() || f.iss.is_some())) || (!full && f.year.is_none())).then(|| s.tok_year(q)).flatten() { f.year = Some(ys); f.year_num = yn; q += 1; f.end_i = q; continue; }
        if full && s.is_num_le(q, 3) && f.vol.is_some() && ik(s, q + 1, K::Colon) { f.iss = Some(ts[q].span()); if let Some((pe, ps)) = parse_pg_rng(s, q + 2) { f.page = Some(ps); f.end_i = pe; } break; }
        if let Some((pe, ps)) = (is_non_yr_num(s, q, if full { 4 } else { 5 }) && f.page.is_none() && (!full || f.vol.is_some() || f.iss.is_some())).then(|| parse_pg_rng(s, q)).flatten() {
            f.page = Some(ps); let (ay, tys, tyn) = if full && f.year.is_some() { (pe, None, None) } else { trail_yr_paren(s, pe) };
            if tys.is_some() { f.year = tys; f.year_num = tyn; f.end_i = ay; } else if !full || f.year.is_some() { f.end_i = pe; }
        }
        break;
    }
    f
}

fn try_classic_treatise(s: &Sc<'_>, ci: usize, cw: &str, out: &mut Out) -> Option<usize> {
    if !matches!(cw, "Oxford" | "Concise" | "Shorter" | "Black" | "Blackstone" | "Stroud" | "Webster" | "Halsbury" | "Merriam" | "Canadian" | "CED" | "Corpus" | "C" | "Am" | "Supreme" | "White") { return None; }
    let (ts, emit) = (&s.tokens, |out: &mut Out, a: usize, b: usize, y: OptS, yn: Option<i32>| -> Option<usize> { let bsp = sp(s, a, b); emit_sec(out, bsp, b, book_plain(None, Some(bsp), y, None, false), yn, "book_treatise_grammar") });
    for &(pat, need_yr, req_cap) in TREATISE_PATS {
        let Some((e, _, _)) = match_pat(s, ci, pat).filter(|&(e, _, _)| !req_cap || (ci..e).all(|k| s.is_cap(k))) else { continue };
        if !need_yr { return emit(out, ci, e, None, None); }
        if let Some((ey, ys, yn)) = eat_opt_yr(s, s.skip_comma(e), false) { return emit(out, ci, ey, Some(ys), yn); }
    }
    if cw == "CED" && ts.get(ci + 1).is_some_and(|t| matches!(t.kind, K::LParen | K::Number)) { return emit(out, ci, ci + 1, None, None); }
    if cw == "Corpus" && s.is_word_ci(ci + 1, "Juris") {
        let e = ci + 2 + usize::from(s.is_word_ci(ci + 2, "Secundum"));
        if ci > 0 && s.is_num_le(ci - 1, 3) { return emit(out, ci - 1, e, None, None); }
        if let Some(c) = (ik(s, e, K::LParen) && s.is_word_any(e + 1, &VOL_NO_VN_KW[..2])).then(|| close_le(s, e, 12)).flatten() { return emit(out, ci, c + 1, None, None); }
    }
    let ab_e = if cw == "C" { eat_dotted(s, ci, b"CJS", false, false, true) } else if cw == "Am" { match_pat(s, ci, &[Pat::Lit("Am"), Pat::Sym(K::Dot), Pat::Lit("Jur"), Pat::OptSym(K::Dot)]).filter(|_| ts.get(ci + 2).is_some_and(|t| t.slice(s.text) == "Jur")).map(|(e, _, _)| e) } else { None };
    if let Some(e) = ab_e {
        if ci > 0 && ik(s, ci - 1, K::Number) { return emit(out, ci - 1, e, None, None); }
        if ci >= 2 && ik(s, ci - 2, K::Number) && ts[ci - 1].len == 1 { return emit(out, ci - 2, e, None, None); }
    }
    let mut p = ci + 1 + if ts.get(ci + 1).is_some_and(|t| matches!(t.kind, K::QuoteClose | K::QuoteStraight) && !t.has(F::SPACE_BEFORE)) { 1 + usize::from(s.is_word_ci(ci + 2, "s")) } else { 0 };
    while p < (ci + 9).min(ts.len()) && !ts[p].has(F::BLANK_LINE_BEFORE) {
        let tw = s.slice(p);
        if matches!(tw, "Dictionary" | "Encyclopedia" | "Encyclopaedia") || (cw == "Halsbury" && matches!(tw, "Laws" | "Law" | "Statutes")) || (cw == "Blackstone" && tw == "Practice" && s.is_year(p + 1)) { return emit(out, ci, if cw == "Blackstone" { p + 2 } else if matches!(tw, "Laws" | "Law") && ts.get(p + 1).is_some_and(|t| t.slice(s.text) == "of") && s.is_cap(p + 2) { p + 3 } else { p + 1 }, None, None); }
        if s.is_cap(p) || ts[p].kind == K::Dash { p += 1; } else { break; }
    }
    None
}
fn try_report_or_standard(s: &Sc<'_>, ci: usize, cw: &str, b0: u8, out: &mut Out) -> Option<usize> {
    let ts = &s.tokens;
    let rep = |out: &mut Out, a: usize, b: usize, body: OptS, number: OptS, authority: Auth| emit_sec(out, sp(s, a, b), b, SecCite::Report { body, number, year: None, authority }, None, "report_grammar");
    for &(pb, pat, authority, r, num_off, body_len) in REPORT_PATS {
        if b0 != pb { continue; }
        let Some((e, year, yn)) = match_pat(s, ci, pat) else { continue };
        if pb == b'H' {
            if !matches!(cw, "HC" | "HL") { continue; }
            if let Some(yi_d) = (e..(e + 10).min(ts.len())).find(|&k| ts[k].has(F::IS_YEAR)) { let (y, n) = s.tok_year(yi_d)?; return emit_sec(out, sp(s, ci, yi_d + 1), yi_d + 1, SecCite::Report { body: Some(sp(s, ci, ci + body_len)), number: None, year: Some(y), authority }, n, r); }
        } else { return emit_sec(out, sp(s, ci, e), e, SecCite::Report { body: Some(sp(s, ci, ci + body_len)), number: (num_off < 0).then(|| ts[(e as isize + num_off as isize) as usize].span()), year, authority }, yn, r); }
    }
    if is_upper_range(s, ci, 2, 4) && STD_CODES.contains(&cw) {
        let p = ci + if cw == "AS" && is_tight(s, ci + 1, K::Slash) && ts.get(ci + 2).is_some_and(|t| t.slice(s.text) == "NZS") { 3 } else { 1 };
        if is_no_nl(s, p, K::Number) && (3..=6).contains(&ts[p].len) && !ts[p].has(F::IS_YEAR) {
            let mut end = p + 1; while end + 1 < ts.len() && matches!(ts[end].kind, K::Dot | K::Dash | K::Colon) && !ts[end].has(F::SPACE_BEFORE) && ts[end + 1].kind == K::Number { end += 2; }
            if !(cw == "ISO" && (end..(end + 4).min(ts.len())).any(|k| !ts[k].has(F::NEWLINE_BEFORE) && s.is_word_any(k, &["logo", "mark", "certification", "certified", "certificate", "accreditation", "accredited"]))) { return rep(out, ci, end, Some(sp(s, ci, p)), Some(sp(s, p, end)), Auth::GovernmentDocument); }
        }
    }
    if b0 == b'S' && cw == "Standard" && ci > 0 && s.is_cap(ci - 1) && ik(s, ci + 1, K::Number) {
        let ei = ci + if ts.get(ci + 2).is_some_and(|t| matches!(t.kind, K::Dot | K::Dash) && !t.has(F::SPACE_BEFORE)) && ik(s, ci + 3, K::Number) { 4 } else { 2 };
        return rep(out, ci - 1, ei, Some(sp(s, ci - 1, ci + 1)), Some(sp(s, ci + 1, ei)), Auth::GovernmentDocument);
    }
    if cw.starts_with("NZLCR") && cw.len() <= 9 && cw[5..].bytes().all(|b| b.is_ascii_digit()) { let b = ts[ci].span(); return rep(out, ci, ci + 1, Some(b), Some(b), Auth::GovernmentDocument); }
    if let Some((ne, num_sp, _)) = LRC_CODES.contains(&cw).then(|| parse_labeled_num(s, ci + 1, &["report", "rep", "r", "ip", "dp", "cp", "pp", "no", "nos"], 5, false, false)).flatten() {
        let p = ne - 1; if ts[p].has(F::NEWLINE_BEFORE) { return None; }
        let wai_fp = cw == "Wai" && ((ci > 0 && (s.is_word_any(ci - 1, &["for", "and", "or", "claim", "claims", "claimant", "claimants"]) || (ci >= 2 && s.slice(ci - 2) == "Wai")))
            || ts.get(p + 1).is_some_and(|nx| nx.slice(s.text) == "Wai" || (nx.kind == K::Comma && ts.get(p + 2).is_some_and(|n2| n2.slice(s.text).starts_with('#') || n2.slice(s.text) == "Wai")))
            || !((ik(s, p + 1, K::LParen) && s.is_year(p + 2)) || has_any(s.clause_before(ts[ci].start as usize, 90), &[b"waitangi tribunal", b"report"])));
        if !wai_fp { return rep(out, ci, ne, Some(ts[ci].span()), Some(num_sp), Auth::GovernmentDocument); }
    }
    match b0 {
        b'L' | b'S' if matches!(cw, "Law" | "Scot") => {
            let k = ci + usize::from(cw == "Scot");
            if let Some((ne, num_sp, true)) = (ts.get(k).is_some_and(|t| t.slice(s.text) == "Law") && s.is_word_any(k + 1, &["com", "comm"])).then(|| parse_labeled_num(s, s.skip_dot(k + 2), &["no", "nos", "wp", "cp"], 4, true, false)).flatten() { return rep(out, ci, ne, Some(sp(s, ci, ne)), Some(num_sp), Auth::GovernmentDocument); }
        }
        b'S' | b'H' if matches!(cw, "S" | "H") && is_tight_dot(s, ci + 1) => {
            let p = ci + 2 + if cw == "H" && ts.get(ci + 2).is_some_and(|t| t.slice(s.text) == "R") { usize::from(ik(s, ci + 3, K::Dot)) + 1 } else { 0 };
            if let Some(np) = s.skip_label_dot(p, &["rep", "doc"]).map(|rp| s.skip_label_dot(rp, NO_KW).unwrap_or(rp)).filter(|&np| s.is_num_le(np, 4) && is_tight(s, np + 1, K::Dash) && s.is_num_le(np + 2, 4)) { return rep(out, ci, np + 3, Some(sp(s, ci, np)), Some(sp(s, np, np + 3)), Auth::ParliamentaryPaper); }
        }
        b'C' if cw == "Cong" && ci > 0 && s.is_num_le(ci - 1, 3) => {
            if let Some((p, _, _)) = match_pat(s, ci, &[Pat::Lit("Cong"), Pat::Sym(K::Dot), Pat::Lit("Rec"), Pat::OptSym(K::Dot)]).filter(|&(p, _, _)| s.is_num_le(p, 6) || (ts.get(p).is_some_and(|t| matches!(t.slice(s.text), "S" | "H" | "E") && !t.has(F::NEWLINE_BEFORE)) && is_tight(s, p + 1, K::Number))) {
                let e = p + 1 + usize::from(!ik(s, p, K::Number)); return emit_sec(out, sp(s, ci - 1, e), e, SecCite::Report { body: Some(sp(s, ci, ci + 3)), number: Some(sp(s, p, e)), year: None, authority: Auth::Debate }, None, "parliamentary_grammar");
            }
        }
        _ => {}
    }
    if matches!(b0, b'C' | b'L') && ts[ci].len <= 4 && CMND_CODES.contains(&cw) {
        let mut p = s.skip_dot(ci + 1); if cw == "LRC" && ts.get(p).is_some_and(|t| matches!(t.slice(s.text), "IP" | "CP" | "DP" | "R")) { p += 1; }
        if is_no_nl(s, p, K::Number) && ts[p].len <= 5 && (cw != "CP" || (ts[p].len >= 3 && !ts[p].has(F::IS_YEAR))) && (cw != "LRC" || !ts[p].has(F::IS_YEAR)) {
            let (mut ei, mut ys, mut yn) = (p + 1, None, None);
            if is_tight(s, ei, K::Dash) { if let Some((y, n)) = s.tok_year(ei + 1) { ys = Some(y); yn = n; ei += 2; } }
            let (mut rs, mut re) = (ts[ci].start as usize, ts[ei - 1].end());
            if let Some(cl) = (ci > 0 && ts[ci - 1].kind == K::LParen).then(|| s.matching_close(ci - 1)).flatten() {
                if cl == ei { rs = ts[ci - 1].start as usize; re = ts[cl].end(); ei = cl + 1; }
                else if ys.is_none() && cl == ei + 2 && ik(s, ei, K::Comma) { if let Some((y, n)) = s.tok_year(ei + 1) { ys = Some(y); yn = n; rs = ts[ci - 1].start as usize; re = ts[cl].end(); ei = cl + 1; } }
            }
            return emit_sec(out, BS::new(rs, re), ei, SecCite::Report { body: Some(ts[ci].span()), number: Some(BS::new(ts[p].start as usize, ts[ei - 1].end().min(re))), year: ys, authority: Auth::GovernmentDocument }, yn, "report_grammar");
        }
    }
    None
}

/// Match capitalized-anchor journal tail forms `(ii)`..`(vi)` against a finalized [`OpenJournal`].
fn try_cap_journal_tail(s: &Sc<'_>, ci: usize, oj: OpenJournal, mut p: usize, ci_q: bool, out: &mut Out) -> Option<usize> {
    let (ts, j_end, has_cue, has_news, cw_n, ends_leg) = (&s.tokens, oj.end, oj.has_cue, oj.has_news, oj.cap_words, oj.ends_with_leg);
    let j_sp = sp(s, ci, j_end);
    let emit = |out: &mut Out, a: usize, b: usize, k: SecCite, yn: Option<i32>, r: &'static str| emit_sec(out, sp(s, a, b), b, k, yn, r);
    if close_2(s, p, K::LParen, false) && is_upper_range(s, p + 1, 1, 8) { p += 3; }
    if !ends_leg {
        // (ii) Harvard/APA
        let (vp, ly_sp, ly_yn) = eat_yr_comma(s, s.skip_comma(p));
        if is_non_yr_num(s, vp, 4) {
            if let Some((ai, iss_sp)) = parse_paren_issue(s, vp + 1, 5, true, false) {
                let (sep, q) = skip_j_sep(s, ai);
                if let Some((pe_raw, pg_sp)) = parse_pg_blank(s, q, sep).filter(|_| sep || !ts[q].has(F::IS_YEAR)) { return emit(out, ci, ext_pg(s, pe_raw), j_sec(Some(ts[vp].span()), ly_sp, j_sp, Some(iss_sp), Some(pg_sp), false), ly_yn, "article_grammar"); }
                if !sep && !ts[vp + 1].has(F::SPACE_BEFORE) && !(ci > 0 && matches!(ts[ci - 1].kind, K::Number | K::Dot)) && (has_cue || ci_q) {
                    let (ay, ty_sp, ty_yn) = trail_yr_paren(s, ai); let ei = if ty_sp.is_some() { ay } else { ai };
                    if ty_sp.is_some() || ts.get(ei).is_none_or(|t| matches!(t.kind, K::Dot | K::Semi) || t.has(F::BLANK_LINE_BEFORE)) { return emit(out, ci, ei, j_sec(Some(ts[vp].span()), ly_sp.or(ty_sp), j_sp, Some(iss_sp), None, false), ly_yn.or(ty_yn), "article_grammar"); }
                }
            } else if ly_sp.is_some() && (has_cue || j_sp.slice(s.text).contains('.') || ik(s, p, K::Comma) || (ci > 0 && ik(s, ci - 1, K::LParen) && cw_n >= 2)) {
                let (v_or_p, (ei, pg_opt)) = (ts[vp].span(), if ik(s, vp + 1, K::Comma) { opt_pg(s, vp + 2, P_KW) } else { (vp + 1, None) });
                return emit(out, ci, ei, j_sec(pg_opt.is_some().then_some(v_or_p), ly_sp, j_sp, None, pg_opt.or(Some(v_or_p)), false), ly_yn, "article_grammar");
            }
        }
        // (ii-br) `<Journal>[,] [YYYY] (<vol>)[ (<iss>)][,:] <pg>`
        if (has_cue && cw_n >= 2) || ci_q {
            let (bp, by_sp, by_yn) = eat_wrapped_year(s, s.skip_comma(p), K::LBracket, K::RBracket).map_or((s.skip_comma(p), None, None), |(ey, ys, yn)| (ey, Some(ys), yn));
            let is_vr = |i: usize, mx: u16, ay: bool| (if ay { s.is_num_le(i, mx) } else { is_non_yr_num(s, i, mx) }) || (by_sp.is_some() && ts[i].kind == K::Word && is_roman_ascii(s.slice(i), 6));
            if close_2(s, bp, K::LParen, true) && is_vr(bp + 1, 4, false) {
                let (q, iss_sp) = if is_non_yr_num(s, bp + 3, 3) && !ts[bp + 3].has(F::SPACE_BEFORE) && ik(s, bp + 4, K::Colon) { (bp + 4, Some(ts[bp + 3].span())) } else if close_2(s, bp + 3, K::LParen, true) && is_vr(bp + 4, 3, true) { (bp + 6, Some(ts[bp + 4].span())) } else { (bp + 3, None) };
                let (sep, q) = skip_j_sep(s, q);
                if let Some((pe_raw, pg_sp)) = parse_page_or_num(s, q).filter(|_| !ts[q].has(F::IS_YEAR)) {
                    let pe = { let e = ext_pg(s, pe_raw); if e == pe_raw { cur_ext_pg(s, pe_raw, true) } else { e } };
                    if by_sp.is_some() || iss_sp.is_some() || sep || pe > pe_raw { return emit(out, ci, pe, j_sec(Some(ts[bp + 1].span()), by_sp, j_sp, iss_sp, Some(pg_sp), by_sp.is_some()), by_yn, "article_grammar"); }
                }
            }
        }
        // (iib)+(iic) Chicago/MLA/French colon journal
        let ch_p = s.skip_comma(p);
        let (col_vol, col_q, col_iss) = if is_non_yr_num(s, ch_p, 4) {
            let mut q = ch_p + 1;
            let iss = if is_tight_dot(s, q) && is_tight(s, q + 1, K::Number) && ts[q + 1].len <= 3 { q += 2; Some(ts[q - 1].span()) } else if let Some((ne, i, true)) = parse_labeled_num(s, s.skip_comma(q), &ISS_ALL_KW[..4], 4, false, true) { q = ne; Some(i) } else { None };
            (Some(ts[ch_p].span()), s.skip_comma(q), iss)
        } else if has_cue && cw_n >= 2 && ik(s, p, K::Comma) { parse_labeled_num(s, p + 1, &ISS_ALL_KW[..4], 4, false, true).filter(|t| t.2).map_or((None, p, None), |(ne, i, _)| (None, ne, Some(i))) } else { (None, p, None) };
        if col_vol.is_some() || col_iss.is_some() {
            let (ay, ys, yn) = trail_yr_paren(s, col_q);
            if ys.is_some() && (col_iss.is_some() || has_cue || cw_n >= 2) {
                if let Some((pe_raw, pg_sp)) = ts.get(ay).is_some_and(|t| t.kind == K::Colon || (col_vol.is_some() && col_iss.is_some() && t.kind == K::Comma)).then(|| parse_pg_blank(s, ay + 1, col_vol.is_some())).flatten() { return emit(out, ci, ext_pg(s, pe_raw), j_sec(col_vol, ys, j_sp, col_iss, Some(pg_sp), false), yn, "colon_journal_grammar"); }
                if col_vol.is_some() && col_iss.is_some() { return emit(out, ci, ay, j_sec(col_vol, ys, j_sp, col_iss, None, false), yn, "colon_journal_grammar"); }
            }
        }
        // (iv-b) Explicit `Vol.`/`No.` journal
        if cw_n >= 2 || has_cue {
            let (q, ly_sp, ly_yn) = eat_yr_comma(s, p + usize::from(ts.get(p).is_some_and(|t| matches!(t.kind, K::Comma | K::Dot))));
            if let Some(vf) = s.is_word_any(q, VOL_NO_VN_KW).then(|| parse_vol_fields(s, q, None, ly_sp, ly_yn, 12, true)).filter(|vf| (vf.vol.is_some() || (vf.iss.is_some() && (has_cue || (vf.year.is_some() && vf.page.is_some())))) && (vf.year.is_some() || vf.page.is_some() || (vf.vol.is_some() && vf.iss.is_some()))) { return emit(out, ci, vf.end_i, j_sec(vf.vol, vf.year, j_sp, vf.iss, vf.page, false), vf.year_num, "article_grammar"); }
        }
        // (i) Quoted or news-noun outlet `(Date)`
        if let Some((c, yt)) = (!mci(s.slice(j_end - 1), &["case", "cases", "factum", "brief", "affidavit", "submissions", "motion"]) && (ci_q || (has_cue && cw_n >= 2 && has_news)) && ik(s, p, K::LParen)).then(|| close_le(s, p, 10)).flatten().and_then(|c| { let inner = &ts[p + 1..c]; (!inner.iter().any(|t| t.kind == K::Word && mci(t.slice(s.text), &["unreported", "reported", "tribunal", "court"])) && inner.iter().any(|t| t.kind == K::Word && is_month(t.slice(s.text)))).then(|| inner.iter().find(|t| t.has(F::IS_YEAR)).map(|t| (c, t))).flatten() }) { return emit(out, ci, c + 1, j_sec(None, Some(yt.span()), j_sp, None, None, false), parse_year_i32(yt.slice(s.text)), "news_grammar"); }
    }
    // (iia-open) + (iia) Colon-volume journal
    let (has_cm, vp_cm) = (ik(s, p, K::Comma), s.skip_comma(p));
    let no_pre_num = has_cm || !(ci > 0 && ik(s, ci - 1, K::Number));
    let (ok_c, ok_o) = (has_cue && cw_n >= 2, !ends_leg && !has_cue && cw_n >= 3 && !has_cm);
    if let Some((pe_raw, pg_sp)) = (no_pre_num && is_non_yr_num(s, vp_cm, 4) && is_tight(s, vp_cm + 1, K::Colon) && (ok_c || ok_o)).then(|| parse_pg_blank(s, vp_cm + 2, ok_c)).flatten() { let pe = ext_pg(s, pe_raw); if ok_c || pe > pe_raw { return emit(out, ci, pe, j_sec(Some(ts[vp_cm].span()), None, j_sp, None, Some(pg_sp), false), None, "colon_journal_grammar"); } }
    if !(has_cue && cw_n >= 2) { return None; }
    // (ib) Newspaper + comma [+ City,] + full date
    if (has_news || ci_q) && has_cm {
        let d = p + if s.is_cap(p + 1) && !is_month(s.slice(p + 1)) && ik(s, p + 2, K::Comma) { 3 } else { 1 };
        let ok_d = ts.get(d).is_some_and(|t| !t.has(F::BLANK_LINE_BEFORE) && !(t.kind == K::Number && ts.get(d + 1).is_some_and(|x| matches!(x.kind, K::Dot | K::Slash) && !x.has(F::SPACE_BEFORE))));
        let mut cur = TokCur::new(s, d);
        if let Some((ys, yn)) = ok_d.then(|| cur.eat_date()).flatten().filter(|_| !ts[d + 1..cur.i].iter().any(|t| t.has(F::BLANK_LINE_BEFORE))) { let (si, ei) = if ci > 0 && ik(s, ci - 1, K::LParen) && ik(s, cur.i, K::RParen) { (ci - 1, cur.i + 1) } else { (ci, cur.i) }; return emit(out, si, ei, j_sec(None, Some(ys), j_sp, None, None, false), yn, "news_grammar"); }
    }
    // (iii) `<Journal>[,] <vol>, [p./pp.] <pg>`
    let pg3 = skip_pg_pre(s, vp_cm + 2, P_KW).0;
    if let Some((pe, pg_sp)) = (!ends_leg && no_pre_num && is_non_yr_num(s, vp_cm, 3) && ik(s, vp_cm + 1, K::Comma)).then(|| parse_pg_rng(s, pg3)).flatten() {
        let day_fp = has_news && ts[vp_cm].len <= 2 && ts[pg3].len <= 2 && (pe..(pe + 7).min(ts.len())).any(|k| !ts[k].has(F::BLANK_LINE_BEFORE) && ts[k].kind == K::Word && is_month(s.slice(k)));
        if !day_fp && (pe > pg3 + 1 || !ts[pg3].has(F::IS_YEAR)) { return emit(out, ci, pe, j_sec(Some(ts[vp_cm].span()), None, j_sp, None, Some(pg_sp), false), None, "article_grammar"); }
    }
    // (iv) `<Journal> No./Vol. <N> (<YYYY>) [pp. <P>]`
    if let Some((ei, ys, yn, pg, num_sp)) = parse_labeled_num(s, p, &["no", "vol"], 4, true, false).filter(|t| t.2).and_then(|(ne, ns, _)| yr_opt_pg(s, ne).map(|(ei, ys, yn, pg)| (ei, ys, yn, pg, ns))) { return emit(out, ci, ei, j_sec(Some(num_sp), Some(ys), j_sp, None, pg, false), yn, "article_grammar"); }
    // (v) `<Journal> <Vol|Pg[-Pg]> (<YYYY>)`
    let pre_vol = { let (mut b, lo) = (ci, ci.saturating_sub(6)); while b > lo && matches!(ts[b - 1].kind, K::Word | K::Dot | K::Amp) { if ts[b - 1].kind == K::Word && !ts[b - 1].has(F::STARTS_UPPER) { break; } b -= 1; } b > 0 && s.is_num_le(b - 1, 4) };
    let pe = ext_pg(s, p + 1);
    if !(ci > 0 && matches!(ts[ci - 1].kind, K::Number | K::Dot)) && !pre_vol && is_non_yr_num(s, p, 4) && !ts[p].has(F::NEWLINE_BEFORE) && (!j_sp.slice(s.text).contains('.') || has_cue) && ts.get(pe).is_some_and(|t| matches!(t.kind, K::LParen | K::Comma) && !t.has(F::NEWLINE_BEFORE)) {
        let (ay, ys, yn) = trail_yr_paren(s, pe); if ys.is_some() { let ns = ts[p].span(); return emit(out, ci, ay, j_sec((pe == p + 1).then_some(ns), ys, j_sp, None, (pe > p + 1).then_some(ns), false), yn, "article_grammar"); }
    }
    // (vi) `<Journal> (<YYYY> | forthcoming [YYYY])`
    if is_no_nl(s, p, K::LParen) {
        if ci_q { let (ay, ys, yn) = trail_yr_paren(s, p); if ys.is_some() { return emit(out, ci, ay, j_sec(None, ys, j_sp, None, None, false), yn, "article_grammar"); } }
        if let Some(c) = close_le(s, p, 4).filter(|_| s.is_word_ci(p + 1, "forthcoming")) { let yt = ts[p + 2..c].iter().find(|t| t.has(F::IS_YEAR)); return emit(out, ci, c + 1, j_sec(None, yt.map(|t| t.span()), j_sp, None, None, false), yt.and_then(|t| parse_year_i32(t.slice(s.text))), "article_grammar"); }
    }
    None
}

fn parse_cap_anchored_secondary(s: &Sc<'_>, out: &mut Out) {
    let (ts, mut skip_cap) = (&s.tokens, 0usize); ensure_cap_tags(s, out);
    for (cap_i, &ci_u32) in s.cap_tokens.iter().enumerate() {
        let ci = ci_u32 as usize; if ci < skip_cap { continue; }
        let (cflags, cw, b0) = (out.cap_flags[cap_i], s.slice(ci), s.slice(ci).as_bytes()[0]);
        if b0 == b'V' && (mci(cw, &VOL_NO_VN_KW[..2]) || (cw.eq_ignore_ascii_case("vo") && s.is_word_ci(ci + 1, "l"))) {
            let vp = s.skip_dot(ci + 1 + usize::from(cw.eq_ignore_ascii_case("vo")));
            if is_non_yr_num(s, vp, 4) {
                let vol_sp = ts[vp].span();
                if let Some((ay, ys, yn, Some(pg_sp), j_end)) = ik(s, vp + 1, K::Comma).then(|| parse_open_j(s, &out.cap_flags, cap_i, vp + 2, true)).flatten().filter(|oj| oj.has_cue && oj.cap_words >= 2).and_then(|oj| { let (pe, pg) = opt_pg(s, oj.end, P_KW); let (ay, ys, yn) = trail_yr_paren(s, pe); ys.map(|_| (ay, ys, yn, pg, oj.end)) }) {
                    push_sec(out, sp(s, ci, ay), j_sec(Some(vol_sp), ys, sp(s, vp + 2, j_end), None, Some(pg_sp), false), yn, "journal_grammar"); skip_cap = ay; continue;
                }
                if ci >= 2 && matches!(ts[ci - 1].kind, K::Comma | K::Dot) && !ts[ci].has(F::BLANK_LINE_BEFORE) {
                    let vf = parse_vol_fields(s, vp + 1, Some(vol_sp), None, None, 8, false);
                    let (mut js, mut jw, mut ti) = (ci - 1, 0usize, ci - 1);
                    if vf.year.is_some() && vf.page.is_some() {
                        while js > 0 && jw < 10 && !ts[js].has(F::BLANK_LINE_BEFORE) { match ts[js - 1].kind { K::Word => { ti = js - 1; jw += 1; js -= 1; } K::Dot | K::Amp | K::Dash => js -= 1, _ => break } }
                    }
                    if jw >= 1 { push_sec(out, sp(s, ti, vf.end_i), j_sec(vf.vol, vf.year, sp(s, ti, ci - 1), vf.iss, vf.page, false), vf.year_num, "article_grammar"); skip_cap = vf.end_i; continue; }
                }
            }
            if let Some((ne, i_sp, true)) = (cflags & SF::SEC_CAP_TRIG != 0 && cw.eq_ignore_ascii_case("Vol") && ts.get(ci + 1).is_some_and(|t| matches!(t.kind, K::Dot | K::Number)) && s.is_num_le(vp, 3)).then(|| parse_labeled_num(s, s.skip_comma(vp + 1), &["no", "nos", "issue"], 3, true, false)).flatten() {
                let js = s.skip_comma(ne);
                if let Some((oj, pe, ps)) = parse_open_j(s, &out.cap_flags, cap_i, js, true).filter(|oj| oj.has_cue && oj.cap_words >= 2).and_then(|oj| s.skip_label_dot(s.skip_comma(oj.end), &P_ALL_KW[..3]).and_then(|rp| parse_pg_rng(s, rp)).map(|(pe, ps)| (oj, pe, ps))) { push_sec(out, sp(s, ci, pe), j_sec(Some(ts[vp].span()), None, sp(s, js, oj.end), Some(i_sp), Some(ps), false), None, "article_grammar"); skip_cap = pe; continue; }
            }
        }
        if b0 == b'E' && cw == "Edition" && ci >= 2 && ts[ci - 1].kind == K::Word && is_word_ord(s.slice(ci - 1)) && ik(s, ci - 2, K::LParen) && ik(s, ci + 1, K::RParen) { push_book_ed(out, sp(s, ci - 2, ci + 2), Some(sp(s, ci - 1, ci + 1)), None, None, "book_edition_grammar"); skip_cap = ci + 2; continue; }
        if cflags & SF::SEC_CAP_TRIG != 0 {
            if s.is_word_any(ci + 1, ED_KW) && (is_word_ord(cw) || cw.eq_ignore_ascii_case("Reprint")) {
                if ci >= 2 && mci(cw, REV_KW) && ts[ci - 1].has(F::IS_YEAR) && ik(s, ci - 2, K::LParen) { continue; }
                let (mut ei, mut ys, mut yn, mut si) = (s.skip_dot(ci + 2), None, None, ci);
                if let Some((y, n)) = s.tok_year(ei) { ys = Some(y); yn = n; ei += 1; }
                if let Some(cl) = (ci > 0 && ik(s, ci - 1, K::LParen)).then(|| s.matching_close(ci - 1)).flatten().filter(|&cl| (ei..=ei + 8).contains(&cl)) { si = ci - 1; ei = cl + 1; }
                push_book_ed(out, sp(s, si, ei), Some(ts[ci].span()), ys, yn, "book_edition_grammar"); skip_cap = ei; continue;
            }
            if let Some(sk) = try_classic_treatise(s, ci, cw, out) { skip_cap = sk; continue; }
            if b0 == b'R' && cw == "Release" && is_non_yr_num(s, ci + 1, 4) { let bsp = sp(s, ci, ci + 2); push_book_ed(out, bsp, Some(bsp), None, None, "book_edition_grammar"); skip_cap = ci + 2; continue; }
            if let Some(sk) = try_report_or_standard(s, ci, cw, b0, out) { skip_cap = sk; continue; }
            let mod_pre = cw == "Report" && ci > 0 && matches!(s.slice(ci - 1), "Final" | "Interim" | "Annual" | "Special");
            let is_rep_h = matches!(b0, b'R' | b'F' | b'A' | b'W' | b'C' | b'D' | b'I' | b'O')
                && ((cw == "Report" && (mod_pre || (ci > 0 && ik(s, ci - 1, K::Comma))))
                    || (matches!(cw, "Formal" | "Advisory") && ts.get(ci + 1).is_some_and(|t| t.slice(s.text) == "Opinion"))
                    || (matches!(cw, "Working" | "Consultation" | "Discussion" | "Issues" | "Research" | "Occasional") && ts.get(ci + 1).is_some_and(|t| t.slice(s.text) == "Paper")));
            if is_rep_h {
                let (rs, mut p) = (ci - usize::from(mod_pre), ci + 1 + usize::from(cw != "Report"));
                if s.is_word_ci(p, "Series") { p += 1; }
                let (p, num_sp, has_no) = parse_labeled_num(s, p, NO_NUM_KW, 5, false, true).map_or((p, None, false), |(ne, ns, hn)| (ne, Some(ns), hn));
                let (ay, ys, yn) = trail_yr_paren(s, p);
                if ys.is_some() || (has_no && num_sp.is_some()) { let e = if ys.is_some() { ay } else { p }; push_sec(out, sp(s, rs, e), SecCite::Report { body: None, number: num_sp, year: ys, authority: Auth::GovernmentDocument }, yn, "report_grammar"); skip_cap = e; continue; }
            }
        }
        let Some(&nx1) = ts.get(ci + 1) else { continue; };
        let (ci_jcue, mut ci_q_opt) = (cflags & (SF::JOURNAL_CUE | SF::NEWS_CUE) != 0, None);
        match nx1.kind {
            K::Semi | K::RParen | K::RBracket | K::Slash | K::QuoteOpen | K::Section | K::Pilcrow | K::OtherPunct => continue,
            K::Colon if nx1.has(F::SPACE_BEFORE) => continue,
            K::Word if !nx1.has(F::STARTS_UPPER) && !ci_jcue => {
                let w1 = nx1.slice(s.text);
                if !(nx1.len <= 11 && matches!(w1.as_bytes()[0] | 0x20, b'o' | b'a' | b'i' | b'f' | b't' | b'd' | b'l' | b'e' | b'y' | b's' | b'n' | b'v' | b'j' | b'r') && (OPEN_J_CONNS.contains(&w1) || matches!(w1, "journal" | "review" | "law" | "rights" | "research" | "advanced" | "no" | "nos" | "vol" | "volume" | "issue" | "science"))) { if !pre_quote(s, ci) { continue; } ci_q_opt = Some(true); }
            }
            _ => {}
        }
        let Some(os) = scan_open_journal(s, &out.cap_flags, cap_i, ci, 14, true, true) else { continue };
        let qe = os.end;
        let is_ycv = |i: usize| s.is_year(i) && ik(s, i + 1, K::Comma) && (is_non_yr_num(s, i + 2, 4) || s.is_word_any(i + 2, VOL_NO_VN_KW));
        let num_foll = |i: usize, after_cm: bool| (is_non_yr_num(s, i, 4) && ts.get(i + 1).is_some_and(|n| matches!(n.kind, K::LParen | K::Dot | K::Comma | K::Colon) || (!after_cm && n.kind == K::Dash) || (n.kind == K::Word && if after_cm { is_month(n.slice(s.text)) } else { mci(n.slice(s.text), &ISS_ALL_KW[..4]) }))) || is_ycv(i);
        let has_foll = ts.get(qe).is_some_and(|t| match t.kind {
            K::Number => num_foll(qe, false),
            K::LBracket => s.is_year(qe + 1),
            K::LParen => ts.get(qe + 1).is_some_and(|nx| nx.kind == K::Number || (nx.kind == K::Word && ((nx.has(F::ALL_UPPER) && ik(s, qe + 2, K::RParen) && ts.get(qe + 3).is_some_and(|n3| matches!(n3.kind, K::Number | K::Comma | K::LParen | K::LBracket) || (n3.kind == K::Word && mci(n3.slice(s.text), VOL_NO_VN_KW)))) || is_month(nx.slice(s.text)) || is_season(nx.slice(s.text)) || nx.slice(s.text).eq_ignore_ascii_case("forthcoming") || ((nx.has(F::STARTS_UPPER) || nx.slice(s.text).eq_ignore_ascii_case("online")) && ik(s, qe + 2, K::Comma))))),
            K::Comma => ts.get(qe + 1).is_some_and(|nx| match nx.kind { K::Number => num_foll(qe + 1, true), K::LBracket => s.is_year(qe + 2), K::Word => is_month(nx.slice(s.text)) || mci(nx.slice(s.text), VOL_NO_VN_KW) || mci(nx.slice(s.text), &ISS_ALL_KW[..4]), _ => false }),
            K::Dot => s.is_word_any(qe + 1, &VOL_NO_VN_KW[..4]),
            K::Word => mci(t.slice(s.text), VOL_NO_VN_KW) || t.slice(s.text).eq_ignore_ascii_case("issue"), _ => false,
        });
        if !has_foll { if os.words < 14 { skip_cap = os.first_dot.map_or(qe, |d| d + 1); } continue; }
        let ci_q = ci_q_opt.unwrap_or_else(|| pre_quote(s, ci));
        let Some(oj) = finalize_open_journal(s, &out.cap_flags, cap_i, ci, os) else { continue };
        if let Some(sk) = try_cap_journal_tail(s, ci, oj, oj.end, ci_q, out) { skip_cap = sk; continue; }
        let adv = os.first_dot.into_iter().chain(os.first_comma).min().map_or(oj.end, |x| (x + 1).min(oj.end));
        if adv > ci + 1 { skip_cap = adv; }
    }
}

fn parse_colon_book_imprints(s: &Sc<'_>, out: &mut Out) {
    let (voc, ts, mut skip_b) = (vocab(), &s.tokens, 0usize);
    for &col_u32 in &s.colon_tokens {
        let c_end = col_u32 as usize;
        if c_end == 0 || c_end < skip_b || ts[c_end].has(F::NEWLINE_BEFORE) || !ts.get(c_end + 1).is_some_and(|t| t.kind == K::Word && t.has(F::STARTS_UPPER) && !t.has(F::NEWLINE_BEFORE)) { continue; }
        let (mut ci, lo) = (c_end, c_end.saturating_sub(6));
        while ci > lo && !ts[ci - 1].has(F::BLANK_LINE_BEFORE) {
            let prev = ts[ci - 1];
            match prev.kind {
                K::Word if prev.has(F::STARTS_UPPER) => { ci -= 1; if prev.has(F::NEWLINE_BEFORE) { break; } }
                K::Word if prev.slice(s.text) == "and" && ci >= 2 && s.is_cap(ci - 2) => ci -= 1,
                K::Dash if !prev.has(F::SPACE_BEFORE) && ci >= 2 && s.is_cap(ci - 2) => ci -= 1,
                K::Comma | K::Semi if ci < c_end && ci >= 2 && s.is_cap(ci - 2) && c_end - ci <= 2 && (voc.first_info(s.slice(ci - 2)).is_some_and(|f| f.flags & SF::BOOK_CITY != 0) || ci == 2 || matches!(ts[ci - 3].kind, K::Dot | K::Semi) || ts[ci - 2].has(F::NEWLINE_BEFORE)) => ci -= 1,
                _ => break,
            }
        }
        if ci == c_end || !s.is_cap(ci) || !(ci == 0 || matches!(ts[ci - 1].kind, K::Dot | K::Comma | K::Semi) || ts[ci].has(F::NEWLINE_BEFORE)) || mci(s.slice(ci), COLON_CITY_STOP) { continue; }
        let (is_city, mut pe, mut pw, mut has_pub) = (has_book_flag(s, ci, SF::BOOK_CITY), c_end + 1, 0usize, has_book_flag(s, c_end + 1, SF::BOOK_PUB));
        while pe < ts.len() && pw < 7 && !ts[pe].has(F::BLANK_LINE_BEFORE) {
            let pt = ts[pe];
            if pt.kind == K::Word && (pt.has(F::STARTS_UPPER) || PUB_CONNS.contains(&pt.slice(s.text))) { if mci(pt.slice(s.text), PUB_CUES) { has_pub = true; } pe += 1; pw += 1; }
            else if pw > 0 && (matches!(pt.kind, K::Amp | K::Dash) || (pt.kind == K::Dot && !pt.has(F::SPACE_BEFORE) && ts[pe - 1].kind == K::Word && (ts[pe - 1].len == 1 || mci(s.slice(pe - 1), PUB_ABBREVS)))) { pe += 1; } else { break; }
        }
        if pw == 0 || (!is_city && !has_pub) { continue; }
        let trail_y = eat_opt_yr(s, pe + usize::from(ts.get(pe).is_some_and(|t| matches!(t.kind, K::Comma | K::Semi))), true);
        let in_p = { let (mut d, mut hit) = (0i32, false); for k in (ci.saturating_sub(14)..ci).rev() { match ts[k].kind { K::RParen => d += 1, K::LParen => { if d == 0 { hit = true; break; } d -= 1; }, K::Semi => break, _ if ts[k].has(F::BLANK_LINE_BEFORE) => break, _ => {} } } hit };
        let (pl_sp, pb_sp) = (sp(s, ci, c_end), sp(s, c_end + 1, pe));
        if let Some((ey, ys, yn)) = (!in_p).then_some(trail_y).flatten() {
            let (mut sb, mut ed_opt, mut be) = (ts[ci].start as usize, None, ci - usize::from(ci > 0 && matches!(ts[ci - 1].kind, K::Comma | K::Dot)));
            if be > 0 && ik(s, be - 1, K::Dot) { be -= 1; }
            if be >= 2 && s.is_word_any(be - 1, ED_KW) && !ts[be - 1].has(F::BLANK_LINE_BEFORE) { if be >= 3 && ik(s, be - 3, K::Number) && is_ord_tok(s, be - 3) == Some(be - 1) { sb = ts[be - 3].start as usize; ed_opt = Some(sp(s, be - 3, be - 1)); } else if ts[be - 2].kind == K::Word && is_word_ord(s.slice(be - 2)) { sb = ts[be - 2].start as usize; ed_opt = Some(ts[be - 2].span()); } }
            push_sec(out, span_to(s, sb, ey), SecCite::Book { edition: ed_opt, place: Some(pl_sp), publisher: Some(pb_sp), year: Some(ys), page: None, chapter: false }, yn, "book_grammar"); skip_b = ey; continue;
        }
        let lo_b = s.para_floor(ts[ci].start as usize).max(window_start(s.text, ts[ci].start as usize, 320));
        let (pre, mut se, mut fy) = (&s.text[lo_b..ts[ci].start as usize], ts[ci].start as usize - lo_b, None);
        while let Some(op) = pre[..se].rfind('(') {
            let r = &pre[op + 1..]; if r.len() >= 5 && is_year_bytes(&r.as_bytes()[..4]) && matches!(r.as_bytes()[4], b')' | b',' | b'a'..=b'z' | b' ') { if (!r.contains(';') || has_any(r, &[b" in ", b"(ed"])) && !has_any(r, &[b"http://", b"https://", b"doi.org"]) { fy = Some(op); } break; }
            se = op;
        }
        if let Some(op) = fy { let ys = lo_b + op + 1; push_sec(out, sp(s, ci, pe), book_plain(Some(pl_sp), Some(pb_sp), Some(BS::new(ys, ys + 4)), None, false), parse_year_i32(&s.text[ys..ys + 4]), "book_grammar"); skip_b = pe; }
    }
}
struct YrTail { yi: usize, j_i: usize, j_end: usize, cs: usize, v: OptS, ys: BS, yn: Option<i32>, iss: OptS, br: bool, has_cue: bool, qb: bool, cw_n: usize, is_reg: bool }
fn finish_yr_j_tail(s: &Sc<'_>, t: YrTail, out: &mut Out) -> bool {
    let (ts, r) = (&s.tokens, if t.is_reg { "journal_grammar" } else { "article_grammar" });
    let (p, j_span_end, fc_end) = skip_j_paren(s, t.j_end, true, !t.is_reg);
    let j_sp = sp(s, t.j_i, j_span_end);
    let p = skip_pg_pre(s, p, P_PG_KW).0;
    let at_pg = if (t.is_reg || t.has_cue) && s.is_word_ci(p, "at") { parse_pg_rng(s, s.skip_label_dot(p + 1, P_PG_KW).unwrap_or(p + 1)) } else { None };
    if let Some((pe, pg_sp)) = parse_pg_rng(s, p).or(at_pg) { push_sec(out, span_to(s, t.cs, pe), j_sec(t.v, Some(t.ys), j_sp, t.iss, Some(pg_sp), t.br), t.yn, r); return true; }
    if !t.is_reg && !t.br && t.v.is_none() && is_non_yr_num(s, t.j_end, 4) && is_tight(s, t.j_end + 1, K::LParen) && close_2(s, t.j_end + 1, K::LParen, false) && ik(s, t.j_end + 2, K::Number) { push_sec(out, span_to(s, t.cs, t.j_end + 4), j_sec(Some(ts[t.j_end].span()), Some(t.ys), j_sp, Some(ts[t.j_end + 2].span()), None, false), t.yn, r); return true; }
    let ok = if t.is_reg { !t.br && t.v.is_some() && (t.qb || (t.yi >= 3 && s.is_word_ci(t.yi - 2, "in") && s.is_word_ci(t.yi - 3, "forthcoming"))) } else { !t.br && ((t.has_cue && (t.qb || (t.v.is_some() && t.iss.is_some()) || fc_end.is_some())) || (t.qb && t.v.is_some() && t.cw_n >= 2)) && !ts.get(p).is_some_and(|tk| tk.slice(s.text).eq_ignore_ascii_case("at") || tk.kind == K::LBracket) };
    if ok { push_sec(out, span_to(s, t.cs, fc_end.unwrap_or(t.j_end)), j_sec(t.v, Some(t.ys), j_sp, t.iss, None, false), t.yn, r); }
    ok
}
fn eat_yr_wrap(s: &Sc<'_>, yi: usize) -> (usize, usize, bool) {
    let ts = &s.tokens;
    if yi > 0 && ik(s, yi - 1, K::LParen) && (ik(s, yi + 1, K::RParen) || (ik(s, yi + 1, K::Dash) && ts.get(yi + 2).is_some_and(|t| t.kind == K::Number && matches!(t.len, 2 | 4)) && ik(s, yi + 3, K::RParen))) { (ts[yi - 1].start as usize, s.skip_comma(yi + if ik(s, yi + 1, K::Dash) { 4 } else { 2 }), false) }
    else if yi >= 2 && ik(s, yi - 2, K::LParen) && ts[yi - 1].kind == K::Word && is_month(s.slice(yi - 1)) && ik(s, yi + 1, K::RParen) && s.is_num_le(yi + 2, 3) { (ts[yi - 2].start as usize, yi + 2, false) }
    else if yi > 0 && ik(s, yi - 1, K::LBracket) && (ik(s, yi + 1, K::RBracket) || (ts.get(yi + 1).is_some_and(|t| matches!(t.kind, K::Dash | K::Slash)) && ts.get(yi + 2).is_some_and(|t| t.kind == K::Number && matches!(t.len, 1 | 2 | 4)) && ik(s, yi + 3, K::RBracket))) { (ts[yi - 1].start as usize, yi + if ts[yi + 1].kind != K::RBracket { 4 } else { 2 }, true) }
    else { (0, 0, false) }
}
fn try_yr_short_book(s: &Sc<'_>, yi: usize, ys: BS, yn: Option<i32>, out: &mut Out) {
    let (ts, voc) = (&s.tokens, vocab()); if yi == 0 || !ik(s, yi - 1, K::LParen) || !ik(s, yi + 1, K::RParen) { return; }
    if yi >= 3 && is_non_yr_num(s, yi - 2, 4) {
        let mut ps = yi - 2;
        while ps >= 2 && ik(s, ps - 1, K::Dash) { if ps >= 3 && ik(s, ps - 2, K::Dash) && s.is_num_le(ps - 3, 4) { ps -= 3; } else if s.is_num_le(ps - 2, 4) { ps -= 2; } else { break; } }
        let mut pp = ps - usize::from(ps >= 1 && s.is_word_ci(ps - 1, "at")); if pp >= 1 && ik(s, pp - 1, K::Comma) { pp -= 1; }
        if pp >= 2 && (ik(s, pp - 1, K::Number) || is_roman_ascii(s.slice(pp - 1), 5)) { let vi = pp - if pp > 2 && ik(s, pp - 2, K::Dot) { 3 } else { 2 }; if s.is_word_any(vi, &VOL_NO_VN_KW[..2]) { ps = vi; pp = vi - usize::from(vi >= 1 && ik(s, vi - 1, K::Comma)); } }
        if pp >= 1 && s.is_cap(pp - 1) && !is_month(s.slice(pp - 1)) && voc.first_info(s.slice(pp - 1)).is_none_or(|f| f.flags & (SF::LEG_NOUN | SF::REPORTER | SF::JOURNAL | SF::COURT) == 0 || s.slice(pp - 1).eq_ignore_ascii_case("law")) {
            let b4 = s.clause_before(ts[ps].start as usize, 140);
            if !Sc::has_versus(b4) && b4.contains(',') { push_sec(out, sp(s, ps, yi + 2), book_plain(None, None, Some(ys), Some(sp(s, ps, yi - 1)), false), yn, "book_grammar"); return; }
        }
    }
    let p = s.skip_comma(yi + 2);
    let foll = (s.is_word_any(p, &["at", "vol", "p", "pp", "bk", "book", "ch", "chap", "para", "paras"]) && ts.get(p + 1).is_some_and(|x| matches!(x.kind, K::Number | K::Dot | K::LBracket) || (x.kind == K::Word && (mci(x.slice(s.text), &["p", "pp", "para", "paras", "ch", "s"]) || (x.has(F::ALL_UPPER) && x.len <= 4)))))
        || (is_non_yr_num(s, p, 4) && !ts[p].has(F::NEWLINE_BEFORE) && ts.get(p + 1).is_some_and(|x| (x.kind == K::Dash && !x.has(F::SPACE_BEFORE)) || matches!(x.kind, K::Dot | K::Semi | K::Comma | K::RParen) || x.slice(s.text).eq_ignore_ascii_case("at")));
    let prev_ok = yi >= 3 && ((ik(s, yi - 2, K::Comma) && s.is_cap(yi - 3)) || (ts[yi - 2].kind == K::Word && !mci(s.slice(yi - 2), &["supra", "infra", "ibid", "report", "opinion", "case", "court", "decision", "judgment", "v", "vs"]) && (s.slice(yi - 2).eq_ignore_ascii_case("law") || voc.first_info(s.slice(yi - 2)).is_none_or(|f| f.flags & SF::LEG_NOUN == 0))));
    if foll && prev_ok {
        let (b4, lw) = (s.clause_before(ts[yi - 1].start as usize, 140), s.slice(yi - 2));
        let bad = (s.is_cap(yi - 2) && !lw.eq_ignore_ascii_case("law") && voc.surface_flags(lw) & SF::JOURNAL_CUE != 0) || b4.rsplit([',', ';', '"', '\u{201d}', '\u{2019}']).next().is_some_and(|x| has_any(x, &[b"journal", b"law review", b"l. rev."])) || has_any(b4, &[b"email:", b"faculty of", b"department of"]) || AU_STATES.contains(&lw);
        if !bad && !Sc::has_versus(b4) && (b4.contains(',') || b4.split_whitespace().filter(|w| w.as_bytes().first().is_some_and(u8::is_ascii_uppercase)).count() >= 3) { push_sec(out, sp(s, yi - 1, yi + 2), book_plain(None, None, Some(ys), None, false), yn, "book_grammar"); }
    } else if yi >= 6 && is_upper_range(s, yi - 2, 3, u16::MAX) && ts[yi - 3].kind == K::Word && ts[yi - 3].has(F::ALL_UPPER) && voc.first_info(s.slice(yi - 2)).is_none_or(|f| f.flags & (SF::LEG_NOUN | SF::COURT) == 0) {
        let b4 = s.clause_before(ts[yi - 1].start as usize, 120);
        if !Sc::has_versus(b4) { if let Some((a, t)) = b4.rsplit_once(',') { let up = |x: &str| x.split_whitespace().filter(|w| w.len() >= 2 && w.bytes().all(|b| !b.is_ascii_lowercase())).count(); if up(a) >= 2 && up(t) >= 2 { let bsp = sp(s, yi - 1, yi + 2); push_sec(out, bsp, book_plain(None, Some(bsp), Some(ys), None, false), yn, "book_grammar"); } } }
    }
    if ik(s, yi + 2, K::Dot) && yi >= 5 && ik(s, yi - 2, K::Dot) && is_upper_range(s, yi - 3, 1, 1) {
        let tail = s.text[ts[yi + 2].end()..window_end(s.text, ts[yi + 2].end(), 220)].split("\n\n").next().unwrap_or("");
        if let Some((tp, rp)) = (!has_any(tail, &[b"http", b"doi.org"])).then(|| tail.split_once(". ")).flatten() {
            let pc = rp.trim().split('.').next().unwrap_or("").trim();
            if tp.len() >= 12 && (4..=48).contains(&pc.len()) && pc.as_bytes()[0].is_ascii_uppercase() && !pc.contains([':', ',']) && !pc.bytes().any(|b| b.is_ascii_digit()) && (has_any(pc, &[b"press", b"publish"]) || !pc.split_whitespace().any(|w| voc.surface_flags(w) & SF::JOURNAL_CUE != 0)) && pc.split_whitespace().any(|w| voc.first_info(w).is_some_and(|f| f.flags & SF::BOOK_PUB != 0)) { let bsp = sp(s, yi - 1, yi + 2); push_sec(out, bsp, book_plain(None, Some(bsp), Some(ys), None, false), yn, "book_grammar"); }
        }
    }
}
fn try_yr_paren_sec(s: &Sc<'_>, oi: usize, ci: usize, ys: BS, yn: Option<i32>, cap_cur: usize, out: &mut Out) {
    let (ts, voc) = (&s.tokens, vocab()); if !(3..=24).contains(&(ci - oi)) { return; }
    let fw = s.slice(oi + 1);
    if mci(fw, &["submitted", "argued", "decided", "filed", "dated", "heard", "entered", "issued", "amended", "delivered", "unreported", "received", "accepted"]) { return; }
    let (mut has_col, mut has_cm, mut has_city, mut has_pub, mut has_ed, mut has_mo) = (false, false, false, false, false, false);
    let (mut is_news, mut is_rep, mut has_th, mut has_np, mut has_bad, mut has_lo) = (false, false, false, false, false, false);
    let (mut ed_p, mut p_cur) = (None, cap_cur);
    for (off, tk) in ts[oi + 1..ci].iter().enumerate() {
        let idx = oi + 1 + off;
        match tk.kind {
            K::Colon => has_col = true, K::Comma => has_cm = true, K::Number if idx < ci - 1 => has_np = true,
            K::Word => {
                let w = tk.slice(s.text);
                let is_ed_w = mci(w, ED_KW) || w.eq_ignore_ascii_case("eds");
                if is_ed_w { if !((idx > oi + 1 && s.is_word_any(idx - 1, REV_KW)) || (idx > oi + 2 && ik(s, idx - 1, K::Dot) && s.is_word_any(idx - 2, REV_KW))) { has_ed = true; if idx >= oi + 3 && s.is_num_le(idx - 2, 2) { ed_p = Some(sp(s, idx - 2, idx)); } } }
                else if mci(w, &PUB_CUES[..7]) { has_pub = true; if w.eq_ignore_ascii_case("press") && s.is_word_ci(idx + 1, "release") { is_news = true; } }
                else if mci(w, &["editorial", "blog", "podcast", "webpage", "speech"]) || (w.eq_ignore_ascii_case("web") && s.is_word_ci(idx + 1, "page")) || (mci(w, &["media", "news"]) && s.is_word_ci(idx + 1, "release")) { is_news = true; if w.eq_ignore_ascii_case("speech") { has_th = true; } }
                else if mci(w, &["briefing", "paper", "submission", "memorandum", "report", "inquiry", "consultation"]) { is_rep = true; }
                else if mci(w, &["phd", "thesis", "trans", "dissertation", "llm", "lecture", "address"]) { has_th = true; }
                else if idx < ci - 1 && (mci(w, &["supra", "infra", "ibid", "court", "tribunal", "unreported"]) || (w.eq_ignore_ascii_case("no") && idx > oi + 1 && s.is_word_ci(idx - 1, "id"))) { has_bad = true; }
                let wm = is_month(w); if wm { has_mo = true; }
                if !tk.has(F::STARTS_UPPER) && !wm && !is_season(w) && !matches!(w, "of" | "to" | "and" | "st" | "nd" | "rd" | "th") { has_lo = true; }
                if tk.has(F::STARTS_UPPER) {
                    let cf = cf_at(s, &out.cap_flags, &mut p_cur, idx);
                    if idx < ci - 1 && cf & (SF::LEG_NOUN | SF::COURT) != 0 && !w.eq_ignore_ascii_case("law") { has_bad = true; }
                    if cf & SF::BOOK_CITY != 0 && voc.match_surface(s, idx, SF::BOOK_CITY).is_some() { has_city = true; }
                    if !is_ed_w && cf & SF::BOOK_PUB != 0 && voc.match_surface(s, idx, SF::BOOK_PUB).is_some() { has_pub = true; }
                }
            }
            _ => {}
        }
    }
    let is_col_imp = has_col && !has_mo && ts[ci - 1].has(F::IS_YEAR) && s.is_cap(oi + 1) && !mci(fw, &["http", "https", "see", "cf", "eg", "note", "vol", "no", "art", "sec", "para", "part", "ch", "fig", "table", "online", "available"]);
    let is_acc = mci(fw, &["accessed", "last", "retrieved", "visited", "updated", "amended", "effective", "commenced", "as", "see", "cf", "cited", "quoted", "enacted", "passed", "emphasis", "online", "available", "in", "of", "for", "at", "by", "from", "with", "under", "on", "to", "since"]);
    let (bsp, after_sec) = (sp(s, oi, ci + 1), oi >= 2 && (ik(s, oi - 2, K::Section) || (oi >= 4 && ik(s, oi - 4, K::Section))));
    let dated_sub = has_mo && !is_news && !is_rep && !is_acc && !has_lo && ci - oi <= 6 && oi > 0 && !has_bad && !(oi.saturating_sub(5)..oi).any(|k| ts[k].kind == K::Slash)
        && (pre_quote(s, oi) || ((ts[oi - 1].kind != K::Word || ts[oi - 1].has(F::STARTS_UPPER)) && { let p = s.para_before(ts[oi].start as usize, 60); let p = p.rsplit(['.', ';']).next().unwrap_or(p); !Sc::has_versus(p) && has_any(p, SUBMISSION_CUES) }))
        && !{ let r = s.text.get(ts[ci].end()..window_end(s.text, ts[ci].end(), 160)).unwrap_or(""); let tl = r.split("\n\n").next().unwrap_or(r).split(';').next().unwrap_or(r); !has_ci(tl, b"doi.org") && has_any(tl, URL_TAIL_CUES) }
        && !{ let pc = s.clause_before(ts[oi].start as usize, 100); let cs = (ts[oi].start as usize).saturating_sub(pc.len()) as u32; let ob = ts[oi].start; has_any(pc, &[b"(lrc ", b"wt/ds"]) || (has_any(pc, &[b"no.", b"no "]) && pc.bytes().any(|b| b.is_ascii_digit())) || out.cites.iter().any(|c| c.span.end <= ob && c.span.start >= cs && matches!(c.kind, CiteKind::Sec(SecCite::Report { number: Some(_), .. }) | CiteKind::Case(CaseCite::Docket { .. }) | CiteKind::Leg(_))) };
    if (is_news && has_mo) || is_rep || dated_sub {
        let (auth, reason) = if is_news && has_mo { (Auth::Webpage, "news_grammar") } else { (Auth::GovernmentDocument, if dated_sub && !is_rep { "dated_work_grammar" } else { "report_grammar" }) };
        push_sec(out, bsp, SecCite::Report { body: None, number: None, year: Some(ys), authority: auth }, yn, reason); return;
    }
    if after_sec || !(has_pub || has_ed || (has_col && has_city) || is_col_imp || (!has_mo && !is_acc && !has_bad && (3..=12).contains(&(ci - oi)) && s.is_cap(oi + 1) && ts[ci - 1].has(F::IS_YEAR) && {
        let f_pg = ci <= oi + 5 && ts.get(ci + 1).is_some_and(|t| is_non_yr_num(s, ci + 1, 4) || (t.kind == K::LBracket && s.is_num_le(ci + 2, 4)) || mci(t.slice(s.text), &["at", "p", "pp", "ch", "chap", "chapter", "para", "paras"]) || (t.kind == K::Comma && ts.get(ci + 2).is_some_and(|x| x.kind == K::Number || mci(x.slice(s.text), &["p", "pp", "at", "ch", "chapter", "para"]))));
        let osc = !has_cm && !has_np && ci <= oi + 5 && ts.get(ci + 1).is_some_and(|t| matches!(t.kind, K::Dot | K::Semi)) && pre_quote(s, oi);
        ((has_city && !has_any(s.clause_before(ts[oi].start as usize, 120), TREATY_NOUNS)) || has_th || f_pg || osc) && { let reg = crate::registry::registry(); !reg.has_court_parenthetical(sp(s, oi + 1, ci - 1).slice(s.text).trim_end_matches(',').trim()) && !reg.has_court_parenthetical(fw) }
    })) { return; }
    let (pl, pb, y, n) = parse_imprint_parts(s, oi, ci).unwrap_or((None, has_pub.then_some(bsp), Some(ys), yn));
    let (mut eb, mut pg) = (bsp.end as usize, None);
    if let Some(pt) = ts.get(ci + 1).filter(|t| is_non_yr_num(s, ci + 1, 4) && !t.has(F::NEWLINE_BEFORE) && s.is_word_ci(ci + 2, "at")) { pg = Some(pt.span()); eb = pt.end(); }
    let is_ch = is_book_chapter_context(s.clause_before(ts[oi].start as usize, 260));
    push_sec(out, BS::new(bsp.start as usize, eb), SecCite::Book { edition: ed_p, place: pl, publisher: pb, year: y, page: pg, chapter: is_ch }, n, "book_grammar");
}

fn parse_year_anchored_secondary(s: &Sc<'_>, out: &mut Out) {
    let (voc, ts, mut cap_cur) = (vocab(), &s.tokens, 0usize); ensure_cap_tags(s, out);
    for &yi_u32 in &s.year_tokens {
        let yi = yi_u32 as usize; let (ytok, ys, yn, enc_p) = (ts[yi], ts[yi].span(), parse_year_i32(s.slice(yi)), find_enc_paren(s, yi));
        let win_lo = yi.saturating_sub(28) as u32; while cap_cur < s.cap_tokens.len() && s.cap_tokens[cap_cur] < win_lo { cap_cur += 1; }
        let (cs, after_y, br) = eat_yr_wrap(s, yi);
        if after_y > 0 && after_y < ts.len() && !ts[after_y].has(F::BLANK_LINE_BEFORE) {
            let (mut j_i, mut v_sp, mut iss) = (after_y, None, None);
            if s.is_num_le(j_i, 3) || (is_upper_range(s, j_i, 1, 5) && is_roman_ascii(s.slice(j_i), 5) && is_tight(s, j_i + 1, K::LParen)) {
                v_sp = Some(ts[j_i].span()); j_i += 1;
                if let Some((ne, i_sp)) = eat_tight_iss(s, j_i, true, true, false) { iss = Some(i_sp); j_i = ne; }
                else if let Some((ne, i_sp)) = parse_paren_issue(s, j_i, u16::MAX, true, true) { iss = Some(i_sp); j_i = ne + usize::from(ts.get(ne).is_some_and(|t| matches!(t.kind, K::Dot | K::Comma) && !t.has(F::SPACE_BEFORE))); }
                j_i += usize::from(is_tight(s, j_i, K::Comma));
            }
            if j_i < ts.len() && !ts[j_i].has(F::BLANK_LINE_BEFORE) {
                let (mut ji_c, qb) = (cap_cur, pre_quote(s, yi - 1));
                let ji_cf = if s.is_cap(j_i) { cf_at(s, &out.cap_flags, &mut ji_c, j_i) } else { 0 };
                if let Some(j_end) = match_reg_journal(s, j_i, ji_cf, SF::JOURNAL).filter(|&j_end| !(br && s.slice(j_i) == "CA" && ik(s, j_end, K::LParen) && ts.get(j_end + 1).is_some_and(|t| t.slice(s.text) == "Bda"))) {
                    if finish_yr_j_tail(s, YrTail { yi, j_i, j_end, cs, v: v_sp, ys, yn, iss, br, has_cue: true, qb, cw_n: 0, is_reg: true }, out) { continue; }
                }
                let br_cue = !br || { let mut kc = ji_c; (j_i..(j_i + 12).min(ts.len())).any(|k| { let tk = ts[k]; if k > j_i && (tk.has(F::BLANK_LINE_BEFORE) || matches!(tk.kind, K::Semi | K::Dot)) { return false; } tk.kind == K::Word && tk.has(F::STARTS_UPPER) && (cf_at(s, &out.cap_flags, &mut kc, k) & (SF::JOURNAL_CUE | SF::NEWS_CUE) != 0 || tk.slice(s.text).eq_ignore_ascii_case("annals")) }) };
                if let Some(oj) = br_cue.then(|| parse_open_j(s, &out.cap_flags, ji_c, j_i, false)).flatten() {
                    let jl = sp(s, j_i, oj.end).len();
                    let ok = if br { oj.has_cue && oj.cap_words >= 2 } else { oj.has_cue || (v_sp.is_some() && oj.cap_words <= 3 && jl <= if qb { 28 } else { 16 }) || iss.is_some() || (qb && (v_sp.is_some() || (oj.cap_words >= 2 && jl <= 36))) };
                    if ok && finish_yr_j_tail(s, YrTail { yi, j_i, j_end: oj.end, cs, v: v_sp, ys, yn, iss, br, has_cue: oj.has_cue, qb, cw_n: oj.cap_words, is_reg: false }, out) { continue; }
                }
            }
        }
        if let Some((oi, ci)) = enc_p.filter(|&(oi, ci)| (3..=7).contains(&(ci - oi)) && ts[oi + 1..ci].iter().any(|t| t.kind == K::Word && is_month(t.slice(s.text)))) {
            let apa_dot = ik(s, ci + 1, K::Dot); let (mut ap, mut dv, mut di) = (ci + 1 + usize::from(apa_dot), None, None);
            if !apa_dot && is_non_yr_num(s, ap, 4) { dv = Some(ts[ap].span()); ap += 1; if close_2(s, ap, K::LParen, false) && ik(s, ap + 1, K::Number) { di = Some(ts[ap + 1].span()); ap += 3; } }
            let is_apa = apa_dot && s.is_year(oi + 1);
            if let Some(oj) = (pre_quote(s, oi) || is_apa || dv.is_some()).then(|| parse_open_j(s, &out.cap_flags, cap_cur, ap, false).or_else(|| (ts.get(ap).is_some_and(|t| t.slice(s.text) == "The") && s.is_cap(ap + 1)).then_some(OpenJournal { end: ap + 2, has_cue: true, has_news: true, cap_words: 2, ends_with_leg: false })).filter(|oj| (!is_apa || oj.has_news) && (oj.has_cue || oj.cap_words >= 2))).flatten() {
                let (ei, pg) = parse_pg_rng(s, oj.end).filter(|_| !ts[oj.end].has(F::IS_YEAR)).map_or((oj.end, None), |(pe, ps)| (pe, Some(ps)));
                push_sec(out, sp(s, oi, ei), j_sec(dv, Some(ys), sp(s, ap, oj.end), di, pg, false), yn, "news_grammar"); continue;
            }
        }
        try_yr_short_book(s, yi, ys, yn, out);
        if !(yi > 0 && matches!(ts[yi - 1].kind, K::LParen | K::LBracket)) {
            let vp = yi + 1 + usize::from(ts.get(yi + 1).is_some_and(|t| t.kind == K::Word && is_month(t.slice(s.text))));
            if ik(s, vp, K::Semi) && is_non_yr_num(s, vp + 1, 4) {
                let (q, iss) = if is_tight(s, vp + 2, K::LParen) && s.matching_close(vp + 2) == Some(vp + 4) && ik(s, vp + 3, K::Number) { (vp + 5, Some(ts[vp + 3].span())) } else { (vp + 2, None) };
                if let Some((pe, pg_sp)) = ik(s, q, K::Colon).then(|| parse_pg_rng(s, q + 1)).flatten() {
                    let (mut js, mut jw, mut j_start) = (yi - usize::from(yi > 0 && ik(s, yi - 1, K::Dot)), 0usize, yi);
                    while js > 0 && jw < 7 && !ts[js].has(F::BLANK_LINE_BEFORE) { if s.is_cap(js - 1) { j_start = js - 1; js -= 1; jw += 1; } else if ik(s, js - 1, K::Dot) && js >= 2 && s.is_cap(js - 2) && ts[js - 2].len <= 5 { js -= 1; } else { break; } }
                    let j_sp = sp(s, j_start, yi);
                    if jw >= 2 && (j_sp.slice(s.text).trim_end_matches('.').contains('.') || ts[j_start..yi].iter().any(|t| t.kind == K::Word && voc.surface_flags(t.slice(s.text)) & SF::JOURNAL_CUE != 0)) { push_sec(out, sp(s, j_start, pe), j_sec(Some(ts[vp + 1].span()), Some(ys), j_sp, iss, Some(pg_sp), false), yn, "journal_grammar"); continue; }
                }
            }
        }
        let bare_py = yi >= 2 && ik(s, yi - 1, K::LParen) && ik(s, yi + 1, K::RParen);
        if yi >= 2 && (enc_p.is_none() || bare_py) && !ik(s, yi - 1, K::LBracket) {
            let back = yi - usize::from(bare_py) - usize::from(yi > usize::from(bare_py) && ik(s, yi - usize::from(bare_py) - 1, K::Comma));
            if back > 0 && !ts[yi].has(F::NEWLINE_BEFORE) {
                let (mut f_pub, mut f_city, mut si, mut ws, mut cp) = (false, false, back, back, cap_cur);
                while ws > back.saturating_sub(8) { let pt = ts[ws - 1]; if pt.has(F::BLANK_LINE_BEFORE) || matches!(pt.kind, K::Semi | K::Dot) { break; } ws -= 1; }
                for k in ws..back {
                    if s.is_cap(k) {
                        let cf = cf_at(s, &out.cap_flags, &mut cp, k);
                        if cf & SF::BOOK_PUB != 0 && voc.match_surface(s, k, SF::BOOK_PUB).is_some() { f_pub = true; si = si.min(k); }
                        if cf & SF::BOOK_CITY != 0 && voc.match_surface(s, k, SF::BOOK_CITY).is_some() { f_city = true; si = si.min(k); }
                    }
                }
                if !(ts[back - 1].kind == K::Word && AU_STATES.contains(&s.slice(back - 1))) && ((f_pub && (f_city || back - si <= 5)) || (f_city && !f_pub && back - si <= 6 && (ik(s, yi - 1, K::Comma) || bare_py))) && !((si..back).any(|gi| { let gt = ts[gi]; gt.kind == K::Word && (is_month(gt.slice(s.text)) || (!gt.has(F::STARTS_UPPER) && !matches!(gt.slice(s.text), "and" | "of" | "und" | "et" | "de" | "la" | "des" | "du"))) }) || (si > 0 && ik(s, si - 1, K::Dash) && !ts[si].has(F::SPACE_BEFORE))) {
                    let mut st = 0usize; while si > 0 && st < 4 && !ts[si].has(F::BLANK_LINE_BEFORE) && s.is_cap(si - 1) { si -= 1; st += 1; }
                    let cl = s.clause_before(ts[si].start as usize, 180);
                    let emp_fp = !bare_py && is_no_nl(s, yi + 1, K::Dash) && ts.get(yi + 2).is_some_and(|t| t.has(F::IS_YEAR) || (t.kind == K::Number && t.len == 2)) && (has_ci(sp(s, si, yi).slice(s.text), b"university") || has_any(cl, &[b"professor", b"dean", b"faculty", b"lecturer"]));
                    if !emp_fp && !Sc::has_versus(cl) && cl.len() >= 12 && cl.contains([',', '"', '\u{201d}', '\u{2019}']) { let bsp = sp(s, si, yi + 1 + usize::from(bare_py)); push_sec(out, bsp, book_plain(f_city.then_some(bsp), f_pub.then_some(bsp), Some(ys), None, false), yn, "book_grammar"); continue; }
                }
                if !bare_py && (yi.saturating_sub(28)..yi).any(|k| { let tk = ts[k]; tk.kind == K::Word && (2..=6).contains(&tk.len) && mci(tk.slice(s.text), &["ed", "eds", "dir", "edited", "coord", "coords", "hg", "hrsg"]) }) {
                    let cl = s.clause_before(ytok.start as usize, 180);
                    if (has_any(cl, &[b" in ", b" dans ", b" en "]) || starts_ci(cl.trim_start(), &["in ", "dans ", "en "])) && has_any(cl, &[b"(ed)", b"(eds)", b"(ed.)", b"(eds.)", b"(coord", b", ed,", b", eds,", b", dir,", b"edited by"]) { push_sec(out, ys, book_plain(None, None, Some(ys), None, true), yn, "book_grammar"); continue; }
                }
            }
        }
        if let Some((oi, ci)) = enc_p { try_yr_paren_sec(s, oi, ci, ys, yn, cap_cur, out); }
    }
}
#[inline] fn emit_url(out: &mut Out, url_sp: BS, full_sp: BS) { let mut c = ParsedCite::new(url_sp, CiteKind::Sec(SecCite::Url { url: url_sp, bare: true }), None, "online_grammar"); c.full_span = full_sp; c.url_span = Some(url_sp); out.cites.push(c); }
fn parse_urls(s: &Sc<'_>, options: &Options, out: &mut Out) {
    let (ts, bytes) = (&s.tokens, s.text.as_bytes());
    for &i_u32 in &s.url_tokens {
        let (i, t) = (i_u32 as usize, ts[i_u32 as usize]); let (w, b0) = (t.slice(s.text), t.slice(s.text).as_bytes()[0].to_ascii_lowercase());
        if b0 == b'<' && t.kind == K::OtherPunct {
            let (su, end) = (t.start as usize + 1, scan_url_end(s.text, t.start as usize + 1, t.start as usize + 321, false));
            if bytes.get(end) == Some(&b'>') && validate_bare_domain_url(&s.text[su..end]) { emit_url(out, BS::new(su, end), BS::new(t.start as usize, end + 1)); } continue;
        }
        if b0 == b'o' && w.eq_ignore_ascii_case("online") {
            let p = s.close_within(i + 1, 3).filter(|_| ik(s, i + 1, K::LParen)).map_or(i + 1, |c| c + 1);
            if let Some(u0) = ik(s, p, K::Colon).then(|| ts.get(p + 1)).flatten().filter(|u| u.kind == K::Word && !u.has(F::BLANK_LINE_BEFORE)) { let (su, end) = (u0.start as usize, trim_url_trail(bytes, u0.start as usize, scan_url_end(s.text, u0.start as usize, u0.start as usize + 320, true))); if validate_bare_domain_url(&s.text[su..end]) { emit_url(out, BS::new(su, end), BS::new(t.start as usize, end)); } }
            continue;
        }
        let is_sch = b0 == b'h' && mci(w, &["http", "https"]) && is_tight(s, i + 1, K::Colon) && is_tight(s, i + 2, K::Slash) && is_tight(s, i + 3, K::Slash);
        let is_www = b0 == b'w' && w.eq_ignore_ascii_case("www") && is_tight_dot(s, i + 1) && is_tight(s, i + 2, K::Word);
        let is_perma = b0 == b'p' && w.eq_ignore_ascii_case("perma") && is_tight_dot(s, i + 1) && ts.get(i + 2).is_some_and(|x| x.slice(s.text).eq_ignore_ascii_case("cc")) && is_tight(s, i + 3, K::Slash);
        let is_doi = b0 == b'd' && w.eq_ignore_ascii_case("doi") && ((ik(s, i + 1, K::Colon) && is_no_nl(s, i + 2, K::Number) && s.slice(i + 2) == "10") || (is_tight_dot(s, i + 1) && ts.get(i + 2).is_some_and(|x| x.slice(s.text).eq_ignore_ascii_case("org")) && is_tight(s, i + 3, K::Slash)));
        if (!is_sch && !is_www && !is_perma && !is_doi) || ((is_perma || is_doi) && i >= 2 && (ik(s, i - 1, K::Slash) || (ik(s, i - 1, K::Dot) && s.is_word_ci(i - 2, "dx") && i >= 3 && ik(s, i - 3, K::Slash)))) { continue; }
        let (sb, mut end) = (t.start as usize, trim_url_trail(bytes, t.start as usize, scan_url_end(s.text, if is_doi && ik(s, i + 1, K::Colon) { ts[i + 2].start as usize } else { t.start as usize }, bytes.len(), true)));
        for ext in [".pdf.", ".html.", ".htm.", ".aspx."] { if let Some(pos) = s.text[sb..end].find(ext) { end = sb + pos + ext.len() - 1; break; } }
        let url_txt = &s.text[sb..end]; if end <= t.end() + 4 || has_any(url_txt, INFRA_URLS) { continue; }
        let (pre_p, post_p) = (s.para_before(sb, 180), s.text[end..window_end(s.text, end, 120)].split("\n\n").next().unwrap_or(""));
        let is_web_mh = sb <= 2500 && has_any(pre_p, &[b"website:", b"web:"]) && (has_any(pre_p, &[b"tel", b"fax", b"email", b"issn"]) || pre_p.contains('@') || starts_ci(pre_p.trim_start(), &["website:", "web:"]));
        let is_doi_m = (has_ci(url_txt, b"doi.org/") || starts_ci(url_txt, &["doi:10.", "doi: 10.", "doi:\t10."])) && (has_any(pre_p, DOI_META_PRE) || has_any(post_p, DOI_META_POST));
        if is_web_mh || has_any(pre_p, MASTHEAD_PRE) || (matches!(options.detection_tier, crate::Tier::Safest | crate::Tier::Safe) && has_any(pre_p, &[b"tel :", b"tel:", b"fax:"])) || (sb <= 4096 && (has_any(pre_p, MASTHEAD_EARLY) || has_ci(post_p, b"issn") || is_doi_m)) { continue; }
        let (fs, fe) = if i > 0 && ((ik(s, i - 1, K::LBracket) && bytes.get(end) == Some(&b']')) || (ik(s, i - 1, K::OtherPunct) && s.slice(i - 1) == "<" && bytes.get(end) == Some(&b'>'))) { (ts[i - 1].start as usize, end + 1) } else { (sb, end) };
        emit_url(out, BS::new(sb, end), BS::new(fs, fe));
    }
}
fn find_enc_paren(s: &Sc<'_>, idx: usize) -> Option<(usize, usize)> {
    let (prev_lp, next_rp) = (idx > 0 && ik(s, idx - 1, K::LParen), ik(s, idx + 1, K::RParen)); if prev_lp && next_rp { return None; }
    if prev_lp { return close_le(s, idx - 1, 22).filter(|&c| c > idx + 1).map(|c| (idx - 1, c)); }
    next_rp.then(|| s.matching_open(idx + 1)).flatten().filter(|&o| o + 1 < idx && (idx + 1) - o <= 22).map(|o| (o, idx + 1))
}
fn parse_imprint_parts(s: &Sc<'_>, oi: usize, ci: usize) -> Option<ImprintParts> {
    let ts = &s.tokens; let yi = (oi + 1..ci).rev().find(|&k| ts[k].has(F::IS_YEAR))?;
    let (place, ps) = (oi + 1..ci).find(|&k| ts[k].kind == K::Colon).map_or((None, oi + 1), |k| ((k > oi + 1).then(|| sp(s, oi + 1, k)), k + 1));
    let pub_sp = if yi > ps { let pe = yi - usize::from(ts[yi - 1].kind == K::Comma); (pe > ps).then(|| sp(s, ps, pe)) } else if yi == oi + 1 && ci > yi + 2 { let k = s.skip_comma(yi + 1); (k < ci).then(|| sp(s, k, ci)) } else { None };
    let (ys, yn) = s.tok_year(yi)?; Some((place, pub_sp, Some(ys), yn))
}
