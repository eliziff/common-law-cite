//! Pinpoint ranges, parentheticals, subsequent history, parties and court.

use crate::find::span;
use crate::model::{Citation, History, Parenthetical, ParentheticalKind, Parties, Pinpoint, PinpointKind};
use crate::prefilter::linear;
use crate::text::{grammar_re, in_word_list, javascript_whitespace, lead_len, rfind_ascii_versus, strip_word_ci, word_list};
use legal_grammar::CompiledEcmascriptGrammar;
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

fn clean_pin_cite(text: &str, range: Range<usize>) -> Option<Range<usize>> {
    let raw = &text[range.clone()];
    let trim = |c: char| c == ',' || c.is_whitespace();
    let trimmed = raw.trim_matches(trim);
    let start = range.start + lead_len(raw, trim);
    (!trimmed.is_empty()).then_some(start..start + trimmed.len())
}
crate::prefilter::grammars! {
    built SHORT_FORM_SUFFIX: CompiledEcmascriptGrammar = linear("shortform.splitter");
    built DEFINED_TERM: CompiledEcmascriptGrammar = linear("attach.defined-term");
    built SOURCE: CompiledEcmascriptGrammar = linear("parenthetical.source");
    built REMARK: CompiledEcmascriptGrammar = linear("parenthetical.remark");
    built EXPLANATION: CompiledEcmascriptGrammar = linear("parenthetical.explanation");
    built RECORD: CompiledEcmascriptGrammar = linear("parenthetical.record");
    built LAW_PUBLICATION: CompiledEcmascriptGrammar = linear("parenthetical.law");
    built HISTORY: CompiledEcmascriptGrammar = linear("ref.history");
    built EDITORIAL: CompiledEcmascriptGrammar = linear("bracket.editorial");
}

/// End of an editorial bracket closing a citation (`[unpublished]`, `[emphasis added]`).
fn editorial_bracket(text: &str, start: usize, limit: usize) -> Option<usize> {
    let rest = &text[start..limit];
    let open = skip_ws(rest);
    let body = rest[open..].strip_prefix('[')?;
    let close = body.find(']')?;
    is_editorial(body[..close].trim_start()).then_some(start + open + close + 2)
}

pub(crate) fn is_editorial(text: &str) -> bool { EDITORIAL.is_match(text) }
pub(crate) fn is_explanation(text: &str) -> bool { EXPLANATION.is_match(text) }

pub(crate) fn is_english_month(word: &str, allow_abbrev: bool) -> bool {
    in_word_list("en_months", word) || (allow_abbrev && in_word_list("en_month_abbrevs", word))
}

pub(crate) fn is_date_bracket(text: &str) -> bool {
    let (mut count, mut has_year, mut has_day, mut has_month) = (0usize, false, false, false);
    for raw in text.split_whitespace() {
        count += 1;
        if count > 4 { return false; }
        let alnum = raw.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        has_year |= crate::text::is_year_bytes(alnum.as_bytes());
        has_day |= (1..=2).contains(&alnum.len()) && alnum.bytes().all(|b| b.is_ascii_digit());
        let alpha = raw.trim_matches(|c: char| !c.is_alphabetic());
        has_month |= ["en_months", "en_month_abbrevs", "fr_months"].into_iter().flat_map(word_list).chain(["févr"].iter())
            .any(|&m| if alpha.is_ascii() { alpha.eq_ignore_ascii_case(m) } else { alpha.to_lowercase() == m });
    }
    has_year && has_day && has_month
}

pub(crate) fn explicit_short_form_label(text: &str) -> Option<&str> {
    SHORT_FORM_SUFFIX.captures(text)?.name("short").map(|m| m.as_str().trim())
}

fn may_match_defined_term(text: &str) -> bool {
    let b = text.as_bytes();
    if b.iter().any(|&c| matches!(c, b'"' | b'\'' | 0xC2 | 0xE2))
        || crate::text::starts_ascii_ci(text, &["herein", "hereaf", "ci-apr", "also", "referr", "cited", "known", "for ", "in "])
    { return true; }
    let starts_year_ws = |s: &str| s.as_bytes().get(..5).is_some_and(|b| b[..4].iter().all(u8::is_ascii_digit) && b[4].is_ascii_whitespace());
    starts_year_ws(text)
        || text.strip_prefix("the").is_some_and(|r| { let t = r.trim_start(); t.len() < r.len() && starts_year_ws(t) })
        || ["Act", "Code", "Law", "Loi", "Constitution", "Convention"].iter()
            .any(|kw| text.strip_prefix(kw).is_some_and(|r| r.as_bytes().first().is_some_and(u8::is_ascii_whitespace)))
}

pub(crate) fn defined_short_form(text: &str) -> Option<&str> {
    let text = text.trim();
    if !may_match_defined_term(text) { return None; }
    let primary = if crate::text::starts_ascii_ci(text, &["hereinafter ", "hereafter ", "referred to as ", "cited as "]) {
        text.split_once(" or ").map_or(text, |(first, _)| first)
    } else { text };
    fn read(cand: &str) -> Option<&str> {
        let caps = DEFINED_TERM.captures(cand)?;
        ["short", "single_short", "bare_short", "unquoted_short"].into_iter()
            .find_map(|n| caps.name(n)).map(|m| m.as_str().trim())
    }
    read(primary).or_else(|| {
        let (left, right) = text.split_once(" or ")?;
        let is_q = |s: &str| s.starts_with(['"', '\'', '\u{2018}', '\u{201c}']);
        let (left, right) = (left.trim(), right.trim());
        is_q(left).then(|| read(left)).flatten().or_else(|| is_q(right).then(|| read(right)).flatten().filter(|s| {
            let bare = crate::text::without_article(s);
            bare.contains(char::is_whitespace) || bare.bytes().all(|b| b.is_ascii_uppercase())
        }))
    })
}

pub(crate) fn trailing_paren_inner(text: &str) -> Option<&str> {
    let close = text.strip_suffix(')')?;
    let mut depth = 1i32;
    let open = close.char_indices().rev().find_map(|(at, ch)| {
        depth += match ch { ')' => 1, '(' => -1, _ => 0 };
        (depth == 0).then_some(at)
    })?;
    Some(&close[open + 1..])
}

pub(crate) fn defined_short_form_suffix(text: &str) -> Option<&str> {
    defined_short_form(trailing_paren_inner(text.trim_end().trim_end_matches('.'))?)
}

pub(crate) fn strip_short_form(text: &str) -> String {
    if !text.contains('[') { return text.to_owned(); }
    let mut output = String::with_capacity(text.len());
    let mut last = 0;
    for found in SHORT_FORM_SUFFIX.find_iter(text) {
        output.push_str(&text[last..found.start()]);
        last = found.end();
    }
    if last == 0 { return text.to_owned(); }
    output.push_str(&text[last..]);
    output
}

const MAX_PARENTHETICAL: usize = 600;

#[derive(Clone, Copy, Default)]
pub(crate) struct TailRules {
    pub core_end: Option<usize>, pub bare_page: bool, pub oscola: bool, pub leg_parens: bool, pub inner: Option<(usize, usize)>,
}

#[derive(Default)]
pub(crate) struct Tail {
    pub paren_date: Option<CourtReading>, pub pinpoints: Vec<Pinpoint>, pub pin_cite: Option<crate::Span>,
    pub pin_cite_kind: Option<PinpointKind>, pub parentheticals: Vec<Parenthetical>,
    pub short: Option<String>, pub short_span: Option<crate::Span>, pub end: usize,
}

/// `7(2)` and `(4)` → `7(4)`; `191` and `92` → `192`; otherwise `last` as written.
fn range_end(first: &str, last: &str) -> String {
    if last.starts_with('(') { return format!("{}{last}", first.find('(').map_or(first, |at| &first[..at])); }
    let digits = |v: &str| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit());
    if digits(first) && digits(last) && last.len() < first.len() {
        let expanded = format!("{}{last}", &first[..first.len() - last.len()]);
        if expanded.parse::<u64>().ok() > first.parse::<u64>().ok() { return expanded; }
    }
    last.to_owned()
}

fn at_pin_lead(s: &str) -> bool {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(||
        regex::Regex::new(r"^@\s*(?:(?:\(|\[)(?i:sic)(?:\)|\])\s*)?\d").expect("at pin"));
    RE.is_match(s)
}

fn parse_locator_lead(s: &str) -> (usize, bool, bool) {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(concat!(
        r"^(?P<pre>[,\s]*)(?:(?P<at_lead>@\s*(?:(?:\(|\[)(?i:sic)(?:\)|\])\s*)?)\d",
        r"|(?P<lead>(?i:aux|au)(?:\s+|[^A-Za-z]|$))",
        r"|(?P<lead_at>(?i:at)\s+)",
        r"|(?P<lead_at_dig>(?i:at))\d",
        r"|(?P<lead_op>(?i:op)\s+)\d",
        r"|(?P<lead_fr>à\s+(?:la\s+|l['\u{2019}])?))?",
    )).expect("locator lead"));
    let Some(c) = RE.captures(s) else { return (0, false, false) };
    let pre = c.name("pre").map_or("", |m| m.as_str());
    let has_comma = pre.contains(',');
    let lead_end = if let Some(m) = c.name("at_lead") {
        if pre.is_empty() { return (0, false, false); }
        m.end()
    } else if let Some(m) = c.name("lead_at_dig") {
        if pre.is_empty() { return (0, false, false); }
        m.end()
    } else if let Some(m) = c.name("lead").or_else(|| c.name("lead_at"))
        .or_else(|| c.name("lead_op")).or_else(|| c.name("lead_fr"))
    {
        if c.name("lead").is_some() && !m.as_str().ends_with(char::is_whitespace) {
            let word_len = m.as_str().bytes().take_while(u8::is_ascii_alphabetic).count();
            return (m.start() + word_len, true, has_comma);
        }
        m.end()
    } else {
        return (pre.len(), false, has_comma);
    };
    (lead_end, true, has_comma)
}

/// Match `(?:\([ \t]*[A-Za-z0-9.]{1,5}[ \t]*\))+`.
fn parse_paren_subs(s: &str) -> usize {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(||
        regex::Regex::new(r"^(?:\([ \t]*[A-Za-z0-9.]{1,5}[ \t]*\))+").expect("paren subs"));
    RE.find(s).map_or(0, |m| m.end())
}

fn parse_roman_page(s: &str) -> Option<usize> {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(
        r"^(clv|cl|cv|lv|c?(?:xc|xl|l?x{1,3})(?:ix|iv|v?i{0,3})|c?l?(?:ix|iv|vi{0,3}|i{1,3}))(?:[^A-Za-z]|$)"
    ).expect("roman page"));
    RE.captures(s).and_then(|c| c.get(1)).map(|m| m.end())
}

/// A provision may wrap between its number and subdivisions, or use
/// spaced subdivisions. Do not consume a year, court or explanatory prose.
pub(crate) fn spaced_subdivisions(s: &str) -> usize {
    let mut rest = s;
    loop {
        let trimmed = rest.trim_start();
        let ws = rest.len() - trimmed.len();
        let (close, max_scan, parens) = match trimmed.as_bytes().first() {
            Some(b'(') => (b')', 8, true),
            Some(b'[') if ws <= 1 && !rest.starts_with(['\n', '\r', '\t']) => (b']', 5, false),
            _ => break,
        };
        let inner = &trimmed[1..];
        let Some(end) = inner.as_bytes().iter().take(max_scan).position(|&c| c == close) else { break };
        let raw = &inner[..end];
        if raw.contains(['\n', '\r']) || (!parens && raw.contains([' ', '\t'])) { break; }
        let item = raw.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\u{a0}'));
        let len = item.len();
        let b = item.as_bytes();
        let digits_ok = ((1..=3).contains(&len) && b[0].is_ascii_digit()
            && item.bytes().all(|c| c.is_ascii_digit() || (parens && c.is_ascii_uppercase()))
            && (parens || (len <= 2 && item.parse::<u16>().is_ok_and(|n| (1..=19).contains(&n)))))
            || (parens && (3..=5).contains(&len) && item.split_once('.').is_some_and(|(a, c)| {
                !a.is_empty() && !c.is_empty()
                    && a.bytes().all(|x| x.is_ascii_digit()) && c.bytes().all(|x| x.is_ascii_digit())
            }));
        if !(digits_ok || len == 1 && b[0].is_ascii_alphabetic()
            || (parens && len == 2 && b[0].is_ascii_lowercase() && (b[0] == b[1] || (b[0] == b'z' && b[1].is_ascii_lowercase())))
            || !item.is_empty() && (!parens && len <= 3 || parens) && parse_roman_page(item) == Some(len)) { break; }
        rest = &inner[end + 1..];
    }
    s.len() - rest.len()
}

/// Match one pinpoint value atom (digit-led or Roman page numeral).
fn parse_locator_atom(s: &str, provision: bool) -> Option<(usize, bool)> {
    let b = s.as_bytes();
    let parse_seg = |mut pos: usize| -> Option<usize> {
        if b.get(pos) == Some(&b'*') { pos += 1; }
        let digits = crate::text::count_digits(b, pos, b.len());
        if digits == 0 { return None; }
        pos += digits;
        let hyphen = usize::from(provision && b.get(pos) == Some(&b'-'));
        if b.get(pos + hyphen).is_some_and(u8::is_ascii_uppercase) {
            let letters = b[pos + hyphen..].iter().take_while(|c| c.is_ascii_uppercase()).count();
            if !b.get(pos + hyphen + letters).is_some_and(u8::is_ascii_alphabetic) { pos += hyphen + letters; }
        } else if provision && b.get(pos) == Some(&b' ') && b.get(pos + 1).is_some_and(u8::is_ascii_uppercase) {
            let letters = b[pos + 1..].iter().take_while(|c| c.is_ascii_uppercase()).count();
            if (1..=2).contains(&letters) && !b.get(pos + 1 + letters).is_some_and(u8::is_ascii_alphabetic) {
                let end = pos + 1 + letters;
                let after = &s[end..];
                let ok_after = after.is_empty() || after.starts_with(['(', ',', ';', '.', ')', ']'])
                    || (after.starts_with([' ', '\t']) && {
                        let tail = after.trim_start_matches([' ', '\t']);
                        tail.starts_with('(') || ["of", "to", "and", "or"].into_iter().any(|w| strip_word_ci(tail, w).is_some())
                    });
                if ok_after && (&s[pos + 1..end] != "I" || after.starts_with('(')) { pos = end; }
            }
        } else if b.get(pos).is_some_and(u8::is_ascii_lowercase) && !b.get(pos + 1).is_some_and(u8::is_ascii_alphabetic) {
            pos += 1;
        }
        Some(pos)
    };
    if let Some(mut pos) = parse_seg(0) {
        while b.get(pos).is_some_and(|c| matches!(c, b'.' | b':')) {
            let Some(next) = parse_seg(pos + 1) else { break };
            pos = next;
        }
        if provision && b.get(pos) == Some(&b'-') {
            if let Some(n1) = parse_seg(pos + 1).filter(|&n1| b.get(n1) == Some(&b'-') && parse_seg(n1 + 1).is_some()) {
                pos = n1;
                while b.get(pos) == Some(&b'-') {
                    let Some(next) = parse_seg(pos + 1) else { break };
                    pos = next;
                }
            }
        }
        pos += parse_paren_subs(&s[pos..]);
        if provision {
            let ws = skip_horiz_ws(&s[pos..]);
            if ws > 0 {
                if let Some(ord) = ["bis", "ter", "quater", "quinquies", "sexies", "septies", "octies"]
                    .into_iter().find(|&w| strip_word_ci(&s[pos + ws..], w).is_some())
                {
                    pos += ws + ord.len();
                    let sub_ws = skip_horiz_ws(&s[pos..]);
                    if sub_ws > 0 { if let Some(sub_end) = parse_seg(pos + sub_ws) { pos = sub_end; } }
                    pos += parse_paren_subs(&s[pos..]);
                }
            }
            pos += spaced_subdivisions(&s[pos..]);
        }
        return (b.get(pos) != Some(&b'%')).then_some((pos, false));
    }
    parse_roman_page(s).map(|len| (len, true))
}

#[inline] fn skip_ws(s: &str) -> usize { lead_len(s, char::is_whitespace) }
#[inline] fn skip_horiz_ws(s: &str) -> usize { crate::text::skip_hws(s.as_bytes(), 0) }

fn match_range_sep(s: &str) -> Option<usize> {
    if let Some(c) = s.chars().next().filter(|c| matches!(c, '-' | '–' | '—')) { return Some(c.len_utf8()); }
    if s.starts_with("to") { Some(2) } else if s.starts_with("through ") { Some(7) }
    else { s.starts_with('à').then_some('à'.len_utf8()) }
}

fn match_list_sep(s: &str) -> Option<usize> {
    let conjunction = |text: &str| {
        word_list("metadata_conjunctions").iter().find(|&&w| strip_word_ci(text, w).is_some()).map(|w| w.len())
            .or_else(|| ["and/or", "and", "or", "&", "et"].into_iter()
                .find(|&w| text.strip_prefix(w).is_some_and(|r| !r.starts_with(|c: char| c.is_ascii_alphabetic())))
                .map(str::len))
    };
    if let Some(after_comma) = s.strip_prefix(',') {
        let ws = skip_ws(after_comma);
        return Some(1 + ws + conjunction(&after_comma[ws..]).unwrap_or(0));
    }
    conjunction(s)
}

/// One keyword-led pinpoint group at `start`: `at paras 62-64 and 70`,
/// `, s 7(2)`, `au para 23`, `at 553, 559`.
pub(crate) fn pinpoint_group(text: &str, start: usize, limit: usize, bare_page: bool) -> Option<(Vec<Pinpoint>, Range<usize>)> {
    let slice = &text[start..crate::text::window_end(text, start, 256).min(limit)];
    if !locator_word_can_start(slice.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ':')), bare_page) { return None; }
    let (lead_end, led, has_comma) = parse_locator_lead(slice);
    let rest = &slice[lead_end..];
    let keyword = strip_word_ci(rest, "preamble").map(|_| (PinpointKind::Preamble, 0)).or_else(|| PinpointKind::read_label(rest));
    if keyword.is_none() && !led && !(bare_page && has_comma) { return None; }
    let (kind, len) = keyword.unwrap_or((PinpointKind::Page, 0));
    let cursor = lead_end + len + skip_ws(&slice[lead_end + len..]);
    let slice = if (start == 0 || text[..start].ends_with('\n')) && keyword.is_some() {
        slice.split_once("\n\n(").filter(|(head, rest)| {
            head.len() > cursor && head[cursor..].bytes().all(|c| c.is_ascii_digit())
                && rest.split_once(") ").is_some_and(|(n, prose)| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()) && prose.starts_with(char::is_uppercase))
        }).map_or(slice, |(head, _)| head)
    } else { slice };
    let pinpoints = locator_values(slice, text, start, cursor, kind);
    let mut end = pinpoints.last()?.span.end;
    if !bare_page && pinpoints.first().is_some_and(|p| p.kind == PinpointKind::Article) {
        if let Some(gloss_end) = echr_art_gloss_end(text, end, limit) { end = gloss_end; }
    }
    if keyword.is_none() && !led && text[end..limit].trim_start().starts_with(char::is_alphabetic)
        && !starts_with_per_judge(&text[end..limit]) && !starts_with_judge_title(&text[end..limit])
        && !bare_multi_before_prose(&pinpoints, text[end..limit].trim_start_matches([' ', '\t']))
    { return None; }
    Some((pinpoints, clean_pin_cite(text, start..end)?))
}

fn echr_art_gloss_end(text: &str, end: usize, limit: usize) -> Option<usize> {
    let tail = text.get(end..crate::text::window_end(text, end, 96).min(limit))?;
    let after = tail.trim_start_matches([' ', '\t']).strip_prefix('(')?;
    if !after.get(..4).is_some_and(|h| h.eq_ignore_ascii_case("art."))
        || !after[4..].trim_start_matches([' ', '\t']).starts_with(|c: char| c.is_ascii_digit()) { return None; }
    let close = after.find(')')?;
    (!after[..close].contains(['\n', '(']) && after[..close].split(|c: char| !c.is_alphabetic())
            .all(|w| w.is_empty() || w.eq_ignore_ascii_case("art") || w.eq_ignore_ascii_case("and") || w.len() <= 2))
        .then_some(end + (tail.len() - after.len()) + close + 1)
}

/// Legislative values can be Roman part numbers or an individual
/// subdivision such as "(d)" in "paragraphs (c) and (d)".
fn locator_value(s: &str, kind: PinpointKind) -> Option<usize> {
    use PinpointKind::*;
    if kind == Preamble { return s.get(..8).filter(|word| word.eq_ignore_ascii_case("preamble")).map(str::len); }
    if kind == Item && s.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
        && !s.as_bytes().get(1).is_some_and(u8::is_ascii_alphabetic)
    { return Some(1 + spaced_subdivisions(&s[1..])); }
    let provision = !matches!(kind, Page | Paragraph | Footnote);
    if matches!(kind, Part | Chapter | Division | Schedule | Article | Order)
        && s.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
    {
        let mut roman = [0u8; 13];
        let len = s.bytes().take(roman.len()).take_while(u8::is_ascii_alphabetic).count();
        roman[..len].copy_from_slice(&s.as_bytes()[..len]);
        roman[..len].make_ascii_lowercase();
        return parse_roman_page(std::str::from_utf8(&roman[..len]).ok()?);
    }
    if s.starts_with('[') && kind == Paragraph {
        let after = &s[1..];
        return (after.starts_with(|c: char| c.is_ascii_digit())).then(|| parse_locator_atom(after, false))
            .flatten().filter(|&(len, _)| len <= 20 && after[len..].starts_with(']'))
            .map(|(len, _)| len + 2);
    }
    if s.starts_with(['(', '[']) && !matches!(kind, Page | Footnote) {
        let len = spaced_subdivisions(s);
        return (len > 0).then_some(len);
    }
    let (len, roman) = parse_locator_atom(s, provision)?;
    if roman && !matches!(kind, Page | Part | Chapter | Division | Schedule | Article | Order) { return None; }
    let degree = kind == Article && s[len..].starts_with('\u{b0}');
    Some(len + if degree { '\u{b0}'.len_utf8() } else { 0 })
}

pub(crate) fn subdivision_values(text: &str, range: Range<usize>) -> Vec<Pinpoint> {
    let start = range.start;
    locator_values(&text[range], text, start, 0, PinpointKind::Subsection)
}

/// "Rule 32 of the Federal Rules …", "CPR Pt 35.6" and unlabelled
/// numbers such as "Staff Rule 1.2 (e)" or "BL 47(1)".
pub(crate) fn instrument_provision(
    text: &str, core: Range<usize>, limit: usize, implicit: PinpointKind,
) -> Option<(Range<usize>, Range<usize>, Vec<Pinpoint>)> {
    let written = &text[core.clone()];
    if PinpointKind::read_label(written).is_some() {
        let (pins, phrase) = pinpoint_group(text, core.start, core.end, false)?;
        let title = text[phrase.end..core.end].trim_start();
        let title = title.strip_prefix("of ").or_else(|| title.strip_prefix(", "))?.trim_start();
        let title = crate::text::without_article(title);
        return Some((core.end - title.len()..core.end, phrase, pins));
    }
    let (name, rest) = written.split_at(written.find(|c: char| c.is_ascii_digit())?);
    let name = name.trim_end();
    if name.ends_with("Rules") && crate::text::modern_year(rest) { return None; }
    let title = name.split_once(char::is_whitespace).filter(|(word, _)| *word == "CPR")
        .map_or(name, |(word, _)| word);
    let title = core.start..core.start + title.len();
    let start = core.end - text[title.end..core.end].trim_start().len();
    let limit = limit.max(core.end).min(crate::text::window_end(text, start, 256));
    if start < core.end - rest.len() {
        let (pins, phrase) = pinpoint_group(text, start, limit, false)?;
        return Some((title, phrase, pins));
    }
    let pins = locator_values(&text[start..limit], text, start, 0, implicit);
    let end = pins.last()?.span.end;
    Some((title, start..end, pins))
}

fn bare_multi_before_prose(pins: &[Pinpoint], tail: &str) -> bool {
    (pins.len() > 1 || (pins[0].last.is_some() && !crate::text::modern_year(&pins[0].first)))
        && tail.starts_with(|c: char| c.is_ascii_lowercase())
}

fn starts_with_per_judge(rest: &str) -> bool {
    let trimmed = rest.trim_start();
    trimmed.strip_prefix("per ").or_else(|| trimmed.strip_prefix("coram "))
        .is_some_and(|after| after.trim_start().starts_with(char::is_uppercase))
}

/// Read a list after its introduction. An unlabelled page in a note and
/// an explicit "at" use the same syntax for ranges and lists.
fn match_slash_sep(s: &str, kind: PinpointKind) -> Option<usize> {
    let after = matches!(kind, PinpointKind::Section | PinpointKind::Article | PinpointKind::Rule
        | PinpointKind::Regulation | PinpointKind::Clause | PinpointKind::Paragraph).then(|| s.strip_prefix('/'))??;
    let rest = &after[skip_ws(after)..];
    let n = locator_value(rest, kind)?;
    let tok = &rest[..n];
    (!rest[n..].starts_with('/') && !(crate::text::is_year_bytes(tok.as_bytes()) && !tok.starts_with("16"))).then_some(1)
}

const JUDGE_TITLES: &[(&str, bool)] = &[
    ("JJ", true), ("CJ", true), ("ACJ", true), ("LJ", true), ("LJJ", true), ("JA", true), ("JJA", true),
    ("JSC", true), ("JJSC", true), ("DCJ", true), ("C.J.", true), ("L.J.", true), ("L.JJ.", true),
    ("J", false), ("MR", false), ("VC", false), ("P", false), ("CB", false), ("J.", false), ("JJ.", false)];

/// Match capitalized judge name list ending at a judicial title (`Kiefel CJ, Bell and Keane JJ`,
/// `Vaughan Williams L J`), calling `accept(end, multi_letter)` at each title boundary.
fn scan_judge_names(win: &str, mut accept: impl FnMut(usize, bool) -> bool) -> Option<usize> {
    if !win.starts_with(|c: char| c.is_ascii_uppercase()) { return None; }
    let (mut pos, mut words, mut prev) = (0usize, 0usize, "");
    while pos < win.len() && words < 10 {
        let tok_len = win[pos..].find(|c: char| matches!(c, ' ' | '\t')).unwrap_or(win.len() - pos);
        let tok = win[pos..pos + tok_len].trim_end_matches([',', ':']);
        if tok.is_empty() || tok.contains(|c: char| c.is_ascii_digit() || matches!(c, ';' | '(' | ')' | '[' | ']'))
            || matches!(tok, "v" | "v." | "vs" | "vs.") || !(tok.starts_with(|c: char| c.is_ascii_uppercase())
                || matches!(tok, "and" | "&" | "of" | "the" | "de" | "la" | "van" | "von")) { return None; }
        words += 1;
        pos += tok_len;
        let ws = skip_horiz_ws(&win[pos..]);
        pos += ws;
        if words >= 2 {
            let multi = (tok == "J" && prev == "L").then_some(true)
                .or_else(|| JUDGE_TITLES.iter().find(|&&(t, _)| t == tok).map(|&(_, m)| m));
            if multi.is_some_and(|m| accept(pos, m)) { return Some(pos); }
        }
        prev = tok;
        if ws == 0 { break; }
    }
    None
}

fn starts_with_judge_title(rest: &str) -> bool {
    let trimmed = rest.trim_start();
    let cap = crate::text::window_end(trimmed, 0, 80);
    let win = &trimmed[..trimmed[..cap].find('\n').unwrap_or(cap)];
    scan_judge_names(win, |pos, multi| {
        multi || win[pos..].trim_start().starts_with(char::is_lowercase) || (pos >= 2 && win[..pos].trim_end().ends_with(','))
    }).is_some()
}

fn is_judge_paren(inner: &str) -> bool {
    let trimmed = inner.trim();
    !trimmed.contains('\n') && scan_judge_names(trimmed, |pos, _| pos == trimmed.len()).is_some()
}

/// Match a trailing judicial attribution ending in a judicial title (`Deane and Toohey JJ `,
/// `Mason CJ `) immediately before a valid locator on the same line.
fn judge_prefix_len(s: &str, kind: PinpointKind) -> Option<usize> {
    if !matches!(kind, PinpointKind::Paragraph | PinpointKind::Page) { return None; }
    let cap = crate::text::window_end(s, 0, 72);
    let win = &s[..s[..cap].find('\n').unwrap_or(cap)];
    scan_judge_names(win, |pos, _| locator_value(&s[pos..], kind).is_some())
}

fn marginal_letter_range<'a>(after: &'a str, first: &str) -> Option<(usize, String, &'a str)> {
    let is_margin = |b: u8| matches!(b, b'A'..=b'J');
    let margin_pair = |rest: &'a str| -> Option<(usize, &'a str)> {
        let ws1 = skip_horiz_ws(rest);
        let sep_len = rest[ws1..].chars().next().filter(|&c| matches!(c, '-' | '\u{2013}')).map(char::len_utf8)?;
        let l2_at = ws1 + sep_len + skip_horiz_ws(&rest[ws1 + sep_len..]);
        (rest.as_bytes().get(l2_at).copied().is_some_and(is_margin)
            && !rest.as_bytes().get(l2_at + 1).is_some_and(|&c| c.is_ascii_alphanumeric() || c == b'-'))
            .then(|| (l2_at + 1, &rest[l2_at..l2_at + 1]))
    };
    let fb = first.as_bytes();
    if fb.len() >= 2 && fb[fb.len() - 2].is_ascii_digit() && is_margin(fb[fb.len() - 1]) {
        let (consumed, l2) = margin_pair(after)?;
        return Some((consumed, first.to_owned(), l2));
    }
    if fb.last().is_some_and(u8::is_ascii_digit) {
        let ws = skip_horiz_ws(after);
        if ws > 0 && after.as_bytes().get(ws).copied().is_some_and(is_margin) {
            let (consumed, l2) = margin_pair(&after[ws + 1..])?;
            return Some((ws + 1 + consumed, format!("{first} {}", &after[ws..ws + 1]), l2));
        }
    }
    None
}

fn step_sep_and_judge(
    slice: &str, cursor: usize, sep_len: Option<usize>, kind: PinpointKind, need_judge: impl FnOnce(&str) -> bool,
) -> Option<usize> {
    if !matches!(kind, PinpointKind::Paragraph | PinpointKind::Page) { return None; }
    let sep_len = sep_len.or_else(|| slice[cursor..].starts_with(':').then_some(1))?;
    let next = cursor + sep_len + skip_ws(&slice[cursor + sep_len..]);
    need_judge(&slice[next..]).then(|| judge_prefix_len(&slice[next..], kind).map(|j| next + j)).flatten()
}

fn is_nested_kind(kind: PinpointKind, next: PinpointKind, at_led: bool, bare_or_comma: bool) -> bool {
    use PinpointKind as PK;
    matches!((kind, next),
        (PK::Order, PK::Rule) | (PK::Page, PK::Footnote | PK::Paragraph) | (PK::Section, PK::Part)
            | (PK::Paragraph, PK::Schedule)
            | (PK::Part | PK::Division, PK::Section | PK::Rule | PK::Regulation | PK::Clause)
            | (PK::Part, PK::Division)
            | (PK::Article, PK::Paragraph | PK::Subsection | PK::Section | PK::Clause)
            | (PK::Schedule, PK::Article | PK::Section | PK::Paragraph | PK::Rule | PK::Regulation | PK::Clause | PK::Part | PK::Item)
            | (PK::Chapter, PK::Article | PK::Section | PK::Part | PK::Division | PK::Rule | PK::Clause | PK::Paragraph)
    ) || (!at_led && bare_or_comma && matches!((kind, next),
        (PK::Section, PK::Article | PK::Rule | PK::Chapter | PK::Schedule | PK::Division)
            | (PK::Subsection, PK::Section | PK::Article) | (PK::Rule, PK::Section | PK::Order | PK::Part | PK::Schedule)
            | (PK::Clause, PK::Article | PK::Section | PK::Schedule | PK::Part)
            | (PK::Paragraph, PK::Section | PK::Article | PK::Rule)
    ))
}

fn locator_values(slice: &str, text: &str, start: usize, mut cursor: usize, mut kind: PinpointKind) -> Vec<Pinpoint> {
    let implicit = cursor == 0 && matches!(kind, PinpointKind::Article | PinpointKind::Rule);
    let mut pinpoints = Vec::new();
    loop {
        let item_start = cursor;
        let Some(first_len) = locator_value(&slice[cursor..], kind) else { break };
        let mut first = slice[cursor..cursor + first_len].to_owned();
        cursor += first_len;
        let save_after_first = cursor;
        cursor += skip_ws(&slice[cursor..]);
        let mut last = None;
        if kind == PinpointKind::Page {
            if let Some((consumed, next_first, l2)) = marginal_letter_range(&slice[save_after_first..], &first) {
                (first, last, cursor) = (next_first, Some(l2.to_owned()), save_after_first + consumed);
            }
        }
        if last.is_none() {
            if let Some(rsep) = match_range_sep(&slice[cursor..]) {
                cursor += rsep + skip_ws(&slice[cursor + rsep..]);
                if let Some((_, rlen)) = PinpointKind::read_label(&slice[cursor..]).filter(|(k, _)| *k == kind) {
                    cursor += rlen + skip_ws(&slice[cursor + rlen..]);
                }
                let last_start = cursor;
                let ext = locator_value(&slice[cursor..], kind).or_else(|| {
                    let p = parse_paren_subs(&slice[cursor..]);
                    (p > 0).then_some(p)});
                if let Some(n) = ext {
                    cursor += n;
                    last = Some(range_end(&first, &slice[last_start..cursor]));
                } else { cursor = save_after_first; }
            } else { cursor = save_after_first; }
        }
        let suf_ws = skip_ws(&slice[cursor..]);
        let after_ws = &slice[cursor + suf_ws..];
        if after_ws.starts_with("ff") && !after_ws[2..].starts_with(|c: char| c.is_ascii_alphabetic()) {
            cursor += suf_ws + 2;
            if slice.as_bytes().get(cursor) == Some(&b'.')
                && slice.as_bytes().get(cursor + 1).is_some_and(|&b| matches!(b, b',' | b';' | b')' | b']')) { cursor += 1; }
        } else if suf_ws > 0 && strip_word_ci(after_ws, "et").is_some() {
            let mid = skip_ws(&after_ws[2..]);
            if mid > 0 && strip_word_ci(&after_ws[2 + mid..], "seq").is_some() {
                cursor += suf_ws + 5 + mid;
                if slice.as_bytes().get(cursor) == Some(&b'.') { cursor += 1; }
            }
        }
        pinpoints.push(Pinpoint { kind, span: span(text, start + item_start..start + cursor), first, last });
        let separator = cursor + skip_ws(&slice[cursor..]);
        let of = slice[separator..].strip_prefix("of").is_some_and(|s| s.starts_with(char::is_whitespace))
            && !matches!(kind, PinpointKind::Page | PinpointKind::Footnote);
        let len = if of { Some(2) } else { match_slash_sep(&slice[separator..], kind).or_else(|| match_list_sep(&slice[separator..])) };
        if len.is_none() {
            if let Some(after_judge) = step_sep_and_judge(slice, separator, None, kind, |_| true) { cursor = after_judge; continue; }
            if slice[separator..].starts_with(':') { break; }
        }
        let next = separator + len.unwrap_or(0);
        let next = next + skip_ws(&slice[next..]);
        let label = PinpointKind::read_label(&slice[next..]);
        if (label.is_none() && pinpoints.last().is_some_and(|p| p.first.starts_with(|c: char| c.is_ascii_digit()))
            && slice[next..].starts_with('I') && !slice[next + 1..].starts_with(|c: char| c.is_ascii_alphabetic()))
            || (implicit && label.is_some()) || (of && label.is_none()) { break; }
        use PinpointKind as PK;
        let sep_is_comma = slice[separator..next].trim() == ",";
        let at_led = text[..start].ends_with("at ") || text[..start].ends_with("At ")
            || crate::text::starts_ascii_ci(slice.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ':')), &["at ", "au "]);
        let nested = label.is_some_and(|(k, _)| is_nested_kind(kind, k, at_led, len.is_none() || sep_is_comma));
        let is_unit = |k: PK| matches!(k, PK::Section | PK::Subsection | PK::Article | PK::Clause | PK::Regulation | PK::Rule);
        let is_struct = |k: PK| matches!(k, PK::Schedule | PK::Part | PK::Division | PK::Chapter | PK::Preamble);
        let conj_leg_pair = !at_led && !of && len.is_some() && !sep_is_comma
            && label.is_some_and(|(k, _)| (is_unit(kind) && is_struct(k)) || (is_struct(kind) && (is_unit(k) || is_struct(k))));
        let head_kind = pinpoints[0].kind;
        if label.is_some() && sep_is_comma && !nested && !matches!(kind, PK::Order | PK::Part | PK::Division | PK::Preamble)
            && !(matches!(head_kind, PK::Order | PK::Part | PK::Division)
                && matches!(kind, PK::Rule | PK::Section | PK::Regulation | PK::Clause)
                && label.is_some_and(|(k, _)| k == kind || k == head_kind)) { break; }
        if len.is_none() && !nested { break; }
        if label.is_none() {
            if let Some(jlen) = judge_prefix_len(&slice[next..], kind) { cursor = next + jlen; continue; }
        }
        cursor = next;
        if let Some((next_kind, length)) = label.filter(|(k, _)| *k == kind || nested || conj_leg_pair || of || kind == PK::Preamble
            || (*k == head_kind && matches!(head_kind, PK::Order | PK::Part | PK::Division)))
        {
            kind = next_kind;
            cursor += length + skip_ws(&slice[cursor + length..]);
        }
    }
    pinpoints
}

fn parenthetical_at(text: &str, start: usize, limit: usize) -> Option<Range<usize>> {
    if start >= limit { return None; }
    let open = start + lead_len(&text[start..limit], |c| javascript_whitespace(c) || c == ',');
    let opening = text[open..limit].chars().next()?;
    let closing = match opening { '(' => ')', '[' => ']', _ => return None };
    let mut depth = 0usize;
    for (offset, character) in text[open..].char_indices() {
        if offset > MAX_PARENTHETICAL || (character == '\n' && !(opening == '(' && !text[open + offset + 1..].starts_with('\n'))) {
            return None;
        }
        if character == opening { depth += 1; continue; }
        if character != closing { continue; }
        depth -= 1;
        if depth != 0 { continue; }
        let body = &text[open + 1..open + offset];
        if body.contains('\n') && defined_short_form(body).is_none() { return None; }
        if opening == '[' {
            let reading = read_court(body)?;
            if body.split_once(' ').is_some_and(|(abbr, year)| {
                abbr.len() >= 2 && abbr.bytes().all(|c| c.is_ascii_uppercase()) && crate::text::is_year_bytes(year.as_bytes())
                    && !crate::registry::registry().has_court_surface(abbr)
            }) { return None; }
            if reading.date.is_none() && reading.court.as_deref().is_none_or(|c| !crate::registry::registry().has_court_surface(c)) {
                return None;
            }
        }
        return Some(open..open + offset + 1);
    }
    None
}

/// Match a parenthetical that belongs to the citation (not an author sentence or renumbered provision).
pub(crate) fn citation_parenthetical(text: &str, start: usize, limit: usize) -> Option<Range<usize>> {
    parenthetical_at(text, start, limit).filter(|range| {
        let content = text[range.start + 1..range.end - 1].trim();
        !(content.as_bytes().first().is_some_and(u8::is_ascii_uppercase) && content.contains(char::is_whitespace)
            && REMARK.is_match(content)) && !content.split_once(char::is_whitespace).is_some_and(|(lead, rest)| {
            matches!(lead, "now" | "formerly" | "previously") && PinpointKind::read_label(rest.trim_start()).is_some()
        })
    })
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CourtReading {
    pub court: Option<String>, pub date: Option<String>,
    pub year: Option<String>, pub month: Option<String>, pub day: Option<String>,
}

impl CourtReading {
    fn year_only(year: String) -> Self { Self { date: Some(year.clone()), year: Some(year), ..Self::default() } }
}

fn is_valid_court_token(tok: &str, idx: usize) -> bool {
    let b = tok.as_bytes();
    if b.is_empty() || (idx == 0 && crate::text::is_year_bytes(b)) { return false; }
    if idx > 0 && matches!(tok, "of" | "&") { return true; }
    if b[0].is_ascii_uppercase() && ((b.ends_with(b".") && b[1..b.len() - 1].iter().all(u8::is_ascii_alphabetic))
        || ((2..=12).contains(&b.len()) && b[1..].iter().all(|&c| c.is_ascii_uppercase() || c == b'.' || c == b'&')))
    { return true; }
    let core = tok.strip_suffix('.').unwrap_or(tok).as_bytes();
    (1..=6).contains(&core.len()) && core[0].is_ascii_alphanumeric() && !core[0].is_ascii_lowercase()
        && core[1..].iter().all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'\'' | b'&' | b'-'))
}

fn is_valid_court(mut rest: &str) -> bool {
    let mut n = 0usize;
    while !rest.is_empty() && n < 6 {
        let ws = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let chunk = &rest[..ws];
        let len = if is_valid_court_token(chunk, n) { ws }
            else if let Some(d) = chunk.find('.').filter(|&d| is_valid_court_token(&chunk[..=d], n)) { d + 1 }
            else { return false };
        n += 1;
        rest = if len == ws { rest[len..].trim_start() } else { &rest[len..] };
    }
    n > 0 && rest.is_empty()
}

/// Match a trailing court date (e.g. `12 Jan. 2020`, `Jan. 12, 2020`, `1er mai 2021`, `2020-21`).
fn parse_court_date(trimmed: &str) -> Option<CourtReading> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        let mut months: Vec<&str> = word_list("en_months").iter().chain(word_list("en_month_abbrevs"))
            .chain(word_list("fr_months")).copied().collect();
        months.sort_by_key(|m| std::cmp::Reverse(m.len()));
        let m_alt = months.into_iter().map(regex::escape).collect::<Vec<_>>().join("|");
        Regex::new(&format!(
            r"(?:(?:(?P<db>1er|\d{{1,2}})\s+(?P<mon1>{m_alt})\.?|(?P<mon2>{m_alt})\.?(?:\s+(?P<da>\d{{1,2}}),)?)\s+)?(?P<yr>(?:1[6-9]|20)\d{{2}})(?:-\d{{2,4}})?$"
        )).expect("court date")
    });
    let caps = RE.captures(trimmed)?;
    let (m0, yr) = (caps.get(0)?, caps.name("yr")?);
    let ds = m0.start();
    let before = &trimmed[..ds];
    if !(ds == 0 || before.ends_with(['.', ',']) || before.ends_with(char::is_whitespace)) { return None; }
    let court_raw = before.trim_end().trim_end_matches(',').trim_end();
    if !(court_raw.is_empty() || is_valid_court(court_raw)) { return None; }
    let (month, day) = match caps.name("mon1").or_else(|| caps.name("mon2")) {
        Some(m) => {
            let dot_fr = m.as_str().len() < trimmed[m.start()..yr.start()].trim_end().trim_end_matches(',').len()
                && !word_list("en_months").iter().chain(word_list("en_month_abbrevs")).any(|&e| e == m.as_str());
            if dot_fr { return None; }
            let mon_end = m.end() + usize::from(trimmed[m.end()..].starts_with('.'));
            (Some(&trimmed[m.start()..mon_end]), caps.name("da").or_else(|| caps.name("db")).map(|d| d.as_str()))
        }
        None => (None, None),
    };
    Some(CourtReading {
        court: (!court_raw.is_empty()).then(|| court_raw.to_owned()),
        date: Some(trimmed[ds..].to_owned()),
        year: Some(yr.as_str().to_owned()),
        month: month.map(str::to_owned),
        day: day.map(str::to_owned),
    })
}

pub(crate) fn read_court(content: &str) -> Option<CourtReading> {
    let trimmed = content.trim();
    if trimmed.is_empty() { return None; }
    if crate::text::is_year_bytes(trimmed.as_bytes()) { return Some(CourtReading::year_only(trimmed.to_owned())); }
    if let Some(reading) = trimmed.as_bytes().last().filter(|b| b.is_ascii_digit()).and_then(|_| parse_court_date(trimmed)) {
        return Some(reading);
    }
    is_valid_court(trimmed).then(|| CourtReading { court: Some(trimmed.to_owned()), ..CourtReading::default() })
}

#[inline]
fn is_source_paren(content: &str) -> bool {
    let first_lc = content.as_bytes().first().map(u8::to_ascii_lowercase);
    content.len() <= 32 && matches!(first_lc, Some(b'a' | b'b' | b'c' | b'j' | b'l' | b'n' | b'q' | b's' | b'v' | b'w'))
        && !content.bytes().any(|b| b.is_ascii_digit() || b == b'.') && SOURCE.is_match(content)
}

#[inline]
fn is_record_paren(content: &str) -> bool {
    content.len() >= 5 && crate::text::starts_ascii_ci(content, &["transcript", "webcast", "rollo", "factum", "memorandum"])
        && RECORD.is_match(content)
}

fn parenthetical(text: &str, range: Range<usize>) -> (Parenthetical, Option<CourtReading>) {
    let content = text[range.start + 1..range.end - 1].trim().to_owned();
    let mut paren_date = None;
    let kind = if is_source_paren(&content) { ParentheticalKind::Source }
        else if is_record_paren(&content) { ParentheticalKind::Record }
        else if !content.is_empty() && content.bytes().all(|b| b.is_ascii_digit()) {
            if crate::text::is_year_bytes(content.as_bytes()) {
                paren_date = Some(CourtReading::year_only(content.clone()));
                ParentheticalKind::Date
            } else { ParentheticalKind::Explanatory }
        } else if let Some(reading) = read_court(&content) {
            let k = if reading.court.is_some() { ParentheticalKind::Court } else { ParentheticalKind::Date };
            if reading.date.is_some() { paren_date = Some(reading); }
            k
        } else { ParentheticalKind::Explanatory };
    (Parenthetical { kind, span: span(text, range), content }, paren_date)
}

fn explicit_short_form(text: &str, start: usize, limit: usize) -> Option<(String, crate::Span)> {
    let tail = text.get(start..limit)?;
    let ws = lead_len(tail, char::is_whitespace);
    let bracket = &tail[ws..];
    if !bracket.starts_with('[') { return None; }
    let end = ws + bracket[..crate::text::window_end(bracket, 0, 2 + 60 * 4)].find(']')? + 1;
    let captures = SHORT_FORM_SUFFIX.captures(&tail[..end]).filter(|c| c.get(0).unwrap().start() == 0)?;
    let label = captures.name("short").unwrap();
    let short = label.as_str().trim();
    if short.chars().all(|c| c.is_ascii_digit()) || is_date_bracket(short) || EDITORIAL.is_match(short) { return None; }
    let mut prev_tab = false;
    if short.split(|c: char| !c.is_alphanumeric()).any(|w| { let bad = prev_tab && w.starts_with(|c: char| c.is_ascii_digit()); prev_tab = w.eq_ignore_ascii_case("tab"); bad }) {
        return None;
    }
    Some((short.to_owned(), span(text, start + label.start() - 1..start + end)))
}

fn bare_pages(text: &str, start: usize, limit: usize) -> Option<(Vec<Pinpoint>, usize)> {
    let rest = &text[start..limit];
    let ws = lead_len(rest, |c| matches!(c, ' ' | '\t' | '\u{a0}'));
    let (at, body) = (start + ws, &rest[ws..]);
    if ws == 0 || !body.starts_with(|c: char| c.is_ascii_digit()) || body.trim_start_matches(|c: char| c.is_ascii_digit()).starts_with(':') {
        return None;
    }
    let pins = locator_values(body, text, at, 0, PinpointKind::Page);
    let end = pins.last()?.span.end;
    (!text[end..limit].starts_with(char::is_alphanumeric)).then_some((pins, end))
}

fn bracketed_paragraphs(text: &str, start: usize, limit: usize) -> Option<(Vec<Pinpoint>, usize)> {
    let slice = text.get(start..limit)?;
    let (mut cursor, _, _) = parse_locator_lead(slice);
    let read = |at: usize| {
        let after = slice.get(at..)?.strip_prefix('[')?;
        if !after.starts_with(|c: char| c.is_ascii_digit()) { return None; }
        let (len, _) = parse_locator_atom(after, false)?;
        let first = &after[..len];
        let (mut cur, mut inner_last) = (len + skip_ws(&after[len..]), None);
        if let Some(dash) = match_range_sep(&after[cur..]).filter(|_| !crate::text::is_year_bytes(first.as_bytes())) {
            let after_dash = cur + dash + skip_ws(&after[cur + dash..]);
            if let Some((len2, _)) = parse_locator_atom(&after[after_dash..], false) {
                (inner_last, cur) = (Some(range_end(first, &after[after_dash..after_dash + len2])), after_dash + len2);
            }
        }
        (len <= 20 && after[cur..].starts_with(']')).then(|| (first, inner_last, at + cur + 2))
    };
    let mut pins = Vec::new();
    while let Some((first, mut last, end)) = read(cursor) {
        let open = cursor;
        cursor = end;
        let separator = cursor + skip_ws(&slice[cursor..]);
        if last.is_none() {
            if let Some(length) = match_range_sep(&slice[separator..]) {
                let at = separator + length;
                if let Some((value, None, close)) = read(at + skip_ws(&slice[at..])) { (last, cursor) = (Some(value.to_owned()), close); }
            }
        }
        pins.push(Pinpoint { kind: PinpointKind::Paragraph, span: span(text, start + open..start + cursor), first: first.to_owned(), last });
        cursor += skip_ws(&slice[cursor..]);
        let list_len = match_list_sep(&slice[cursor..]);
        if let Some(next) = step_sep_and_judge(&slice[cursor..], 0, list_len, PinpointKind::Paragraph, |s| !s.starts_with('[')) { cursor += next; }
        else if let Some(len) = list_len { cursor += len + skip_ws(&slice[cursor + len..]); }
        else { break; }
    }
    let end = pins.last()?.span.end;
    Some((pins, end))
}

#[inline]
pub(crate) fn ends_with_pre_of_connector(before: &str) -> bool {
    if before.ends_with("l'") || before.ends_with("l\u{2019}") { return true; }
    let trimmed = before.trim_end();
    if trimmed.len() == before.len() { return false; }
    let bytes = trimmed.as_bytes();
    crate::text::word_list("pre_of_connectors").iter().any(|w| {
        let wb = w.as_bytes();
        bytes.len() >= wb.len() && bytes[bytes.len() - wb.len()..].eq_ignore_ascii_case(wb)
            && (bytes.len() == wb.len() || !bytes[bytes.len() - wb.len() - 1].is_ascii_alphanumeric())
    })
}

pub(crate) static PROVISION_CUE: LazyLock<Regex> = LazyLock::new(|| crate::text::build_grammar_re("metadata.provision-cue", true));

static OF_TITLE: LazyLock<Regex> = LazyLock::new(|| crate::text::build_grammar_re("metadata.of-title", true));

/// Walk backward across chained ordinal/point/proviso provision prefixes immediately before a locator:
/// `second paragraph of Article 8`, `first and second paragraphs of Article 2110`,
/// `point (c) of the first paragraph of Article 79`, `proviso to section 83(1)`.
pub(crate) fn leading_provision_prefix(text: &str, floor: usize, mut start: usize) -> usize {
    let prefix = crate::text::grammar_re!("metadata.leading-provision-prefix");
    for _ in 0..3 {
        let base = floor.max(crate::text::line_window_start(text, start, 96));
        let Some(before) = text.get(base..start) else { break };
        if !crate::text::ends_ascii_ci(before.trim_end_matches([' ', '\t']), &["of", "to", "the"]) { break; }
        let Some(head) = prefix.captures(before).and_then(|c| c.name("head").or_else(|| c.name("proviso"))) else { break };
        start = base + head.start();
    }
    start
}

/// Fast byte guard for direct juxtaposed legislative locators (`s 35 Act`, `s.7A Act`, `s 5[3] Act`, `Part IV Act`).
fn ends_like_locator_value(s: &str) -> bool {
    let b = s.as_bytes();
    let Some(&last) = b.last() else { return false };
    if last.is_ascii_digit() || matches!(last, b')' | b']') { return true; }
    if !last.is_ascii_alphabetic() { return false; }
    let letters = b.iter().rev().take_while(|c| c.is_ascii_alphabetic()).count();
    let prev = b.len().checked_sub(letters + 1).map(|i| b[i]);
    ((1..=2).contains(&letters) && prev.is_some_and(|c| c.is_ascii_digit())) || ((1..=5).contains(&letters)
            && prev.is_none_or(|c| !c.is_ascii_alphanumeric())
            && b[b.len() - letters..].iter().all(|c| matches!(c, b'I' | b'V' | b'X' | b'L' | b'C')))
}

/// An already recognised title may have its provision in front, either joined by a connector
/// (`s. 7 of the Charter`) or, when `allow_direct` is set, directly juxtaposed on the same line
/// (`s 35 Age Discrimination Act 2004`, `section 5[3] Terrorism Act 2006`, `Section 37 SDA`).
pub(crate) fn pre_locator(text: &str, floor: usize, start: usize, allow_direct: bool) -> Option<(Range<usize>, Vec<Pinpoint>)> {
    let base = floor.max(crate::text::window_start(text, start, 256));
    let before = text.get(base..start)?;
    let (end, direct) = if ends_with_pre_of_connector(before) {
        let m = OF_TITLE.find(before)?;
        if crate::text::has_blank_line(&before[m.start()..]) { return None; }
        (m.start(), false)
    } else if allow_direct {
        let trimmed = before.trim_end_matches([' ', '\t', '\u{a0}']);
        if trimmed.len() == before.len() || !ends_like_locator_value(trimmed) { return None; }
        (trimmed.len(), true)
    } else { return None };
    if !direct {
        if let Some(lead) = before[..end].strip_suffix(" Schedule") {
            let ordinal = lead.split_whitespace().next_back()?;
            let at = lead.len() - ordinal.len();
            if crate::find::STATUTE_PART.is_match_screened(&before[at..]) {
                let range = base + at..base + end;
                let pin = Pinpoint { kind: PinpointKind::Schedule, span: span(text, range.clone()),
                    first: ordinal.to_owned(), last: None };
                return Some((range, vec![pin]));
            }
        }
    }
    PROVISION_CUE.find_iter(&before[..end]).find_map(|cue| {
        if before.as_bytes()[cue.start()] == b')' { return None; }
        let (pins, mut phrase) = pinpoint_group(text, base + cue.start(), base + end, false)?;
        if phrase.end != base + end
            || (direct && pins.first().is_some_and(|p| matches!(p.kind, PinpointKind::Page | PinpointKind::Paragraph | PinpointKind::Footnote)))
        { return None; }
        phrase.start = leading_provision_prefix(text, floor, phrase.start);
        let before_pin = text[floor..phrase.start].trim_end_matches([' ', '\t']);
        if before_pin.len() < phrase.start - floor {
            if let Some(pre) = before_pin.strip_suffix("at").or_else(|| before_pin.strip_suffix("At")) {
                if pre.trim_end_matches([' ', '\t']).ends_with([',', ';', '(', '[', '\n']) { phrase.start = floor + pre.len(); }
            }
        }
        Some((phrase, pins))
    })
}

pub(crate) fn parenthesized_pinpoints(text: &str, part: &Parenthetical, strict_tail: bool, allow_leg: bool) -> Option<(Range<usize>, Vec<Pinpoint>, usize)> {
    let (inner_start, inner_end) = (part.span.start + 1, part.span.end.saturating_sub(1));
    let inner = text.get(inner_start..inner_end)?;
    let ws = lead_len(inner, char::is_whitespace);
    let trimmed = &inner[ws..];
    let tail_ok = crate::text::starts_ascii_ci(trimmed, &["at ", "p ", "p.", "pp ", "pp.", "para", "§", "¶"])
        || (trimmed.starts_with('[') && !trimmed[1..].as_bytes().get(..4).is_some_and(crate::text::is_year_bytes))
        || (allow_leg && (crate::text::starts_ascii_ci(trimmed, &["preamble"]) || PinpointKind::read_label(trimmed).is_some()));
    if !tail_ok && (strict_tail || !crate::text::starts_ascii_ci(trimmed, &["s ", "ss ", "sec", "art", "[", "see [", "see at "])) { return None; }
    let trimmed_start = inner_start + ws;
    let saw_see = crate::text::starts_ascii_ci(trimmed, &["see "]);
    let scan_start = trimmed_start + if saw_see { 3 } else if crate::text::starts_ascii_ci(trimmed, &["at "]) { 2 } else { 0 };
    let (pinpoints, phrase_start, end) = pinpoint_group(text, scan_start, inner_end, true)
        .map(|(pins, phrase)| (pins, if saw_see { phrase.start } else { trimmed_start }, phrase.end)).or_else(|| {
            let clean = scan_start + skip_ws(&text[scan_start..inner_end]);
            let (pins, end) = bracketed_paragraphs(text, clean, inner_end)?;
            Some((pins, if saw_see { clean } else { trimmed_start }, end))
        })?;
    (!pinpoints.is_empty() && end + 1 >= inner_end.saturating_sub(1))
        .then(|| clean_pin_cite(text, phrase_start..end).map(|r| (r, pinpoints, part.span.end)))?
}

pub(crate) fn note_at_locator(text: &str, start: usize, limit: usize) -> Option<(Vec<Pinpoint>, usize)> {
    let slice = text.get(start..limit)?;
    if slice.starts_with('[') { return bracketed_paragraphs(text, start, limit); }
    if let Some((pinpoints, phrase)) = pinpoint_group(text, start, limit, false).filter(|(p, ph)| !p.is_empty() && ph.start == start) {
        return Some((pinpoints, phrase.end));
    }
    if slice.starts_with(|c: char| c.is_ascii_digit()) {
        let pins = locator_values(slice, text, start, 0, PinpointKind::Page);
        let end = pins.last()?.span.end;
        let tail = text[end..limit].trim_start_matches([' ', '\t']);
        if tail.is_empty() || bare_multi_before_prose(&pins, tail) || tail.starts_with(['.', ',', ';', ')', ':', '(', '['])
            || ["per ", "citing ", "quoting ", "referring ", "above", "below", "at ", "see "].iter().any(|kw| tail.starts_with(kw))
        { return Some((pins, end)); }
    }
    None
}

impl Tail {
    /// The written phrase and the typed values come from the same read.
    /// Consecutive groups such as "at 292 [55]" share a single phrase.
    pub(crate) fn append_group(&mut self, text: &str, start: usize, pins: Vec<Pinpoint>, end: usize) {
        if let Some(phrase) = &mut self.pin_cite {
            if phrase.end <= start {
                phrase.text = text[phrase.start..end].to_owned();
                phrase.end = end;
            }
        } else {
            self.pin_cite_kind = pins.first().map(|p| p.kind);
            self.pin_cite = clean_pin_cite(text, start..end).map(|r| span(text, r));
        }
        self.pinpoints.extend(pins);
    }

    fn read_group(&mut self, text: &str, start: usize, limit: usize, bare_page: bool) -> Option<usize> {
        let (pins, end) = pinpoint_group(text, start, limit, bare_page).map(|(pins, phrase)| (pins, phrase.end))
            .or_else(|| bracketed_paragraphs(text, start, limit))?;
        // "BL 80, Article 14(1) of the ICCPR": the next provision
        // explicitly names its own instrument.
        if matches!(pins.first()?.kind, PinpointKind::Article | PinpointKind::Rule | PinpointKind::Section)
            && instrument_after(text[end..].trim_start()).is_some_and(|rest| {
                crate::text::without_article(rest.trim_start()).starts_with(char::is_uppercase)
            })
        { return None; }
        self.append_group(text, start, pins, end);
        Some(end)
    }
}

pub(crate) fn instrument_after(after: &str) -> Option<&str> {
    let after = after.strip_prefix([',', '[']).map_or(after, str::trim_start);
    ["of", "to", "under"].into_iter().find_map(|word| after.strip_prefix(word)
        .filter(|rest| rest.starts_with(char::is_whitespace)))
}

/// Occurrence discovery reads the same written suffix, without court,
/// publication, parenthetical or subsequent-history metadata.
pub(crate) fn native_tail(text: &str, start: usize, limit: usize) -> Tail {
    let mut result = Tail { end: start, ..Tail::default() };
    while let Some(end) = result.read_group(text, result.end, limit, false) { result.end = end; }
    if let Some((short, extent)) = explicit_short_form(text, result.end, limit) {
        result.end = extent.end;
        result.short = Some(short);
        result.short_span = Some(extent);
    }
    result
}

#[inline]
fn locator_word_can_start(trimmed: &str, bare_page: bool) -> bool {
    let Some(&first) = trimmed.as_bytes().first() else { return false };
    if first >= 0x80 || (bare_page && (first.is_ascii_digit() || first == b'*')) { return true; }
    if first == b'@' { return at_pin_lead(trimmed); }
    if !first.is_ascii_alphabetic() { return false; }
    let word = trimmed.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or_default();
    (bare_page && word.len() <= 8 && word.bytes().all(|b| b"ivxlcIVXLC".contains(&b)))
        || crate::text::matches_ascii_ci(word, &["at", "au", "aux", "preamble"])
        || (word.eq_ignore_ascii_case("op") && trimmed[2..].trim_start().starts_with(|c: char| c.is_ascii_digit()))
        || PinpointKind::read_label(trimmed).is_some()
}

/// Exact O(1) whitelist check for text after a citation/name that can possibly open any
/// pinpoint, parenthetical, bracketed paragraph, editorial bracket, or bracketed short form.
#[inline]
fn tail_first_cannot_start(trimmed: &str, first: u8, bare_page: bool, oscola: bool) -> bool {
    if first >= 0x80 || matches!(first, b'(' | b'[' | b'@')
        || ((bare_page || oscola) && (first.is_ascii_digit() || first == b'*'))
        || trimmed.split(|c: char| !c.is_ascii_alphabetic()).next().is_some_and(|w| crate::text::matches_ascii_ci(w, &["per", "coram"]))
    { return false; }
    !locator_word_can_start(trimmed, bare_page)
}

fn tail_cannot_start(rest: &str, bare_page: bool, oscola: bool) -> bool {
    let trimmed = rest.trim_start_matches(|c: char| javascript_whitespace(c) || matches!(c, ',' | ':'));
    let Some(&first) = trimmed.as_bytes().first() else { return true };
    tail_first_cannot_start(trimmed, first, bare_page, oscola)
}

pub(crate) fn tail(text: &str, start: usize, limit: usize, rules: TailRules) -> Tail {
    if rules.inner.is_none() && rules.core_end.is_none_or(|ce| ce == start)
        && text.get(start..limit).is_none_or(|r| r.is_empty() || tail_cannot_start(r, rules.bare_page, rules.oscola))
    { return Tail { end: start, ..Tail::default() }; }
    let mut result = Tail { end: start, ..rules.core_end.filter(|&c| c < start).map_or_else(Tail::default, |c| native_tail(text, c, start)) };
    if let Some((is, ie)) = rules.inner {
        if let Some((pins, phrase)) = pinpoint_group(text, is, ie, false) { result.append_group(text, is, pins, phrase.end); }
    }
    let (mut cursor, mut bare_page, mut judge_pin_parens) = (start, rules.bare_page, 0usize);
    if rules.oscola {
        if let Some((pins, end)) = bare_pages(text, cursor, limit) { result.append_group(text, cursor, pins, end); cursor = end; }
    }
    while cursor < limit {
        let rest = &text[cursor..limit];
        let trimmed = rest.trim_start_matches(|c: char| javascript_whitespace(c) || matches!(c, ',' | ':'));
        let Some(&first) = trimmed.as_bytes().first() else { break; };
        let bare_now = bare_page
            || (result.pin_cite_kind == Some(PinpointKind::Page) && result.pinpoints.last().is_some_and(|p| p.kind == PinpointKind::Paragraph));
        if judge_pin_parens == 0 && tail_first_cannot_start(trimmed, first, bare_now, false) { break; }
        let skip_to_paren = judge_pin_parens == 0 && first == b'(';
        if !skip_to_paren && (judge_pin_parens == 0 || result.pin_cite_kind == Some(PinpointKind::Page)) {
            if let Some(end) = result.read_group(text, cursor, limit, bare_now) {
                if judge_pin_parens > 0 {
                    let from = result.parentheticals.len().saturating_sub(judge_pin_parens);
                    result.parentheticals.drain(from..);
                    judge_pin_parens = 0;
                }
                (cursor, bare_page) = (end, false);
                continue;
            }
            if judge_pin_parens > 0 { break; }
        }
        let may_bracket = first == b'[' || first >= 0x80;
        if !skip_to_paren && may_bracket {
            if let Some(end) = editorial_bracket(text, cursor, limit) { cursor = end; continue; }
        }
        let next_paren = citation_parenthetical(text, cursor, limit).or_else(|| {
            let rest = text.get(cursor..limit)?;
            let ws = lead_len(rest, |c| matches!(c, ' ' | '\t'));
            let after_open = rest[ws..].strip_prefix('(')?;
            let close = after_open.find(')')?;
            let inside = &after_open[..close];
            let num = inside.trim();
            if !inside.contains('\n') || !(1..=3).contains(&num.len()) || !num.bytes().all(|b| b.is_ascii_digit()) { return None; }
            citation_parenthetical(text, cursor + ws + close + 2, limit)
                .filter(|r| defined_short_form(&text[r.start + 1..r.end - 1]).is_some())});
        if let Some(range) = next_paren {
            let (part, paren_date) = parenthetical(text, range.clone());
            if range.end > limit { break; }
            cursor = range.end;
            if result.pinpoints.is_empty() && part.kind == ParentheticalKind::Explanatory {
                if let Some((phrase, pins, _)) = parenthesized_pinpoints(text, &part, true, rules.leg_parens) {
                    result.append_group(text, phrase.start, pins, phrase.end);
                    judge_pin_parens = 0;
                    continue;
                }
            }
            let is_judge = result.pin_cite_kind == Some(PinpointKind::Page) && is_judge_paren(&part.content);
            if result.paren_date.is_none() { result.paren_date = paren_date; }
            result.parentheticals.push(part);
            judge_pin_parens = if is_judge { judge_pin_parens + 1 } else { 0 };
            continue;
        }
        if may_bracket && result.short.is_none() {
            if let Some((short, extent)) = explicit_short_form(text, cursor, limit) { (result.short, result.short_span) = (Some(short), Some(extent)); }
        }
        if let Some(label) = &result.short_span {
            if cursor <= label.start && text[cursor..label.start].trim().is_empty() { (cursor, bare_page) = (label.end, false); continue; }
        }
        if let Some(next_cursor) = skip_per_judge_before_pin(text, cursor, limit, &mut result) { (cursor, bare_page) = (next_cursor, false); continue; }
        break;
    }
    if result.short.is_none() {
        if let Some((short, span)) = result.parentheticals.iter().find_map(|p| defined_short_form(&p.content).map(|s| (s.to_owned(), p.span.clone()))) {
            (result.short, result.short_span) = (Some(short), Some(span));
        }
    }
    for part in result.parentheticals.iter().rev() {
        if part.span.end != cursor || part.kind != ParentheticalKind::Explanatory || part.span.start < start
            || result.short_span.as_ref().is_some_and(|s| s.end == cursor) || !EXPLANATION.is_match(&part.content) { break; }
        cursor = start + text[start..part.span.start].trim_end_matches(|ch: char| javascript_whitespace(ch) || ch == ',').len();
    }
    result.end = cursor.max(result.end);
    result
}

/// Normalized relation of a history phrase.
fn relation(phrase: &str) -> &'static str {
    let trimmed = phrase.trim();
    let first = trimmed.split_whitespace().next().unwrap_or_default();
    let last = trimmed.split_whitespace().next_back().unwrap_or_default();
    let eq = |w: &str| last.eq_ignore_ascii_case(w);
    let starts = |ps: &[&str]| crate::text::starts_ascii_ci(trimmed, ps);
    if starts(&["leave", "autorisation"]) {
        return if crate::text::matches_ascii_ci(last, &["granted", "allowed"]) || last == "accordée" {
            "leave_granted"
        } else { "leave_refused" };
    }
    if starts(&["appeal"]) {
        return if eq("allowed") { "appeal_allowed" } else if eq("quashed") { "appeal_quashed" }
            else if eq("abandoned") { "appeal_abandoned" } else { "appeal_dismissed" };
    }
    if starts(&["cert", "writ of cert"]) {
        return if eq("granted") { "cert_granted" } else if eq("dismissed") { "cert_dismissed" } else { "cert_denied" };
    }
    if starts(&["reh"]) { return if eq("granted") { "rehearing_granted" } else { "rehearing_denied" }; }
    const FIXED: &[(&[&str], &str)] = &[
        (&["on appeal"], "on_appeal"), (&["set aside", "quashed", "overturned"], "reversed"),
        (&["upheld"], "affirmed"), (&["disapproved"], "disapproved"),
    ];
    if let Some(&(_, r)) = FIXED.iter().find(|&&(ps, _)| starts(ps)) { return r; }
    let ing = first.as_bytes().last().is_some_and(|b| matches!(b, b'g' | b'G'));
    const VERBS: &[(&str, &str, &str)] = &[
        ("vacat", "vacating", "vacated"), ("remand", "remanding", "remanded"),
        ("abrogat", "abrogating", "abrogated"), ("supersed", "superseding", "superseded"),
    ];
    if let Some(&(_, a, p)) = VERBS.iter().find(|&&(pfx, _, _)| crate::text::starts_ascii_ci(first, &[pfx])) {
        return if ing { a } else { p };
    }
    match (first.as_bytes().first().map(u8::to_ascii_lowercase), ing) {
        (Some(b'a'), true) => "affirming", (Some(b'a'), false) | (Some(b'c'), _) => "affirmed",
        (Some(b'r'), true) => "reversing", (Some(b'r'), false) | (Some(b'i'), _) => "reversed",
        (Some(b'v'), true) => "varying", (Some(b'v'), false) | (Some(b'm'), _) => "varied",
        (Some(b'o'), true) => "overruling", (Some(b'o'), false) => "overruled",
        _ => "related",
    }
}

#[inline]
fn may_start_history(s: &str) -> bool {
    let trimmed = s.trim_start_matches(|c: char| c.is_whitespace() || c == ',' || c == ';');
    let Some(raw) = trimmed.as_bytes().get(..3) else { return false };
    let b = [raw[0].to_ascii_lowercase(), raw[1].to_ascii_lowercase(), raw[2].to_ascii_lowercase()];
    (&b[..2] == b"on" && trimmed[2..].starts_with(char::is_whitespace))
        || std::str::from_utf8(&b).is_ok_and(|p| in_word_list("metadata_history_prefixes", p))
}

/// The history phrase at the start of the gap after `citation`, and whether
/// the gap holds nothing else before `next_start`.
fn history(text: &str, from: usize, to: usize) -> Option<(History, bool)> {
    let whole = &text[from..to];
    if whole.is_empty() { return None; }
    let reaches = |gap: &str, end: usize| gap[end..]
        .trim_matches(|c: char| javascript_whitespace(c) || matches!(c, ',' | ':' | '(')).is_empty();
    let head_end = crate::text::window_end(whole, 0, 160);
    // A phrase may also follow the citation's pinpoint, a book tab or an opening parenthesis, as
    // long as it introduces the next citation: "…at para 32, BOA TAB 8, aff'd in 2010 ABCA 191".
    let from = if may_start_history(&whole[..head_end]) && HISTORY.find(&whole[..head_end]).is_some() { from } else {
        let tail_start = crate::text::window_start(whole, whole.len(), 160);
        let tail = &whole[tail_start..];
        from + tail_start + tail.char_indices()
            .filter(|&(_, c)| matches!(c, ',' | '(' | ';')).map(|(at, c)| at + c.len_utf8())
            .find(|&at| {
                let sub = &tail[at..];
                may_start_history(sub)
                    && sub.trim_start_matches([' ', '\t']).as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                    && HISTORY.find(sub).is_some_and(|m| reaches(sub, m.end()))
            })?
    };
    let gap = &text[from..to];
    let captures = HISTORY.captures(&gap[..crate::text::window_end(gap, 0, 160)])?;
    let (matched, phrase) = (captures.get(0)?, captures.name("relation")?);
    let end = captures.name("court").map(|c| c.end() + 1)
        .or_else(|| captures.name("qualifier").map(|q| q.end())).unwrap_or(phrase.end());
    Some((History { relation: relation(phrase.as_str()).to_owned(),
        span: span(text, from + phrase.start()..from + end.min(gap.len())), target: None }, reaches(gap, matched.end())))
}

/// A style of cause with one party: `Re Moore`, `Reference re Secession of
/// Quebec`, `Renvoi relatif à ...`, `Moore (Re)`, `Ex parte Smith`.
pub(crate) fn single_party(style: &str) -> bool {
    let trimmed = style.trim();
    crate::text::starts_ascii_ci(trimmed, &["re ", "reference re", "renvoi", "in re ", "in the matter of", "ex parte", "ex p "])
        || crate::text::ends_ascii_ci(trimmed, &["(re)", "(renvoi)"])
}

/// Split a two-party style of cause on its last `v`/`v.`/`c.`/`vs`.
pub(crate) fn parties(style: &str) -> Option<Parties> {
    if single_party(style) { return None; }
    let trim = |v: &str| v.trim_matches(|c: char| javascript_whitespace(c) || c == ',').to_owned();
    let (v_start, v_end) = if style.is_ascii() && !style.contains(['\t', '\n', '\r'])
        && !crate::text::contains_ascii_ci(style, b"versus")
    {
        rfind_ascii_versus(style, true)?
    } else {
        let versus = crate::find::CASE_VERSUS.find_all(style).filter(|m| {
            m.start() > 0 && style[m.end()..].chars().next().is_some_and(|c| c.is_uppercase() || c.is_numeric())
        }).last()?;
        (versus.start(), versus.end())
    };
    let (plaintiff, defendant) = (trim(&style[..v_start]), trim(&style[v_end..]));
    (!plaintiff.is_empty() && !defendant.is_empty()).then_some(Parties { plaintiff: Some(plaintiff), defendant: Some(defendant) })
}

/// O(1) check whether `&text[start..limit]` can open any pinpoint or parenthetical.
#[inline]
pub(crate) fn tail_can_have_pinpoint_or_paren(text: &str, start: usize, limit: usize) -> bool {
    if start >= limit { return false; }
    let trimmed = text[start..crate::text::window_end(text, start, 32).min(limit)]
        .trim_start_matches(|c: char| javascript_whitespace(c) || matches!(c, ',' | ':'));
    trimmed.starts_with(['(', '[']) || locator_word_can_start(trimmed, false)
}

/// The first dated court/date parenthetical, using the same parsed fields
/// for classification and metadata attachment.
pub(crate) fn parenthetical_date(citation: &Citation) -> Option<CourtReading> {
    citation.parentheticals.iter()
        .filter(|p| matches!(p.kind, ParentheticalKind::Court | ParentheticalKind::Date) && p.content.bytes().any(|b| b.is_ascii_digit()))
        .find_map(|p| read_court(&p.content).filter(|r| r.date.is_some()))
}

pub(crate) fn fill_date(fields: &mut crate::model::Fields, date: CourtReading) {
    fields.year = fields.year.take().or(date.year);
    fields.month = fields.month.take().or(date.month);
    fields.day = fields.day.take().or(date.day);
}

/// Dates and history links. Registry court selection is owned by classification.
pub fn attach(text: &str, citations: &mut [Citation]) {
    let need_md_has_digit = |p: &Parenthetical| {
        matches!(p.kind, ParentheticalKind::Court | ParentheticalKind::Date)
            && p.content.bytes().any(|b| b.is_ascii_alphabetic()) && p.content.bytes().any(|b| b.is_ascii_digit())
    };
    for citation in citations.iter_mut() {
        let need_md = citation.fields.month.is_none() || citation.fields.day.is_none();
        if citation.fields.year.is_none() || (need_md && citation.parentheticals.iter().any(need_md_has_digit)) {
            if let Some(date) = parenthetical_date(citation) { fill_date(&mut citation.fields, date); }
        }
        if citation.authority.is_legislation() {
            if let Some(pub_caps) = citation.parentheticals.iter().find_map(|p| LAW_PUBLICATION.captures(&p.content)) {
                for (name, field) in [
                    ("publisher", &mut citation.fields.publisher), ("month", &mut citation.fields.month),
                    ("day", &mut citation.fields.day), ("year", &mut citation.fields.year),
                ] {
                    if field.is_none() { *field = pub_caps.name(name).map(|v| v.as_str().to_owned()); }
                }
            }
        }
    }
    for index in 0..citations.len() {
        let citation = &citations[index];
        let from = citation.parentheticals.last().map_or(citation.full_span.end, |p| citation.full_span.end.max(p.span.end));
        let (to, next) = citations.get(index + 1).map_or((text.len(), None), |n|
            (n.signal.as_ref().map_or(n.full_span.start, |s| s.start), Some(n.index)));
        if from <= to {
            if let Some((mut entry, reaches_next)) = history(text, from, to) {
                if reaches_next { entry.target = next; }
                citations[index].history.push(entry);
            }
        }
    }
    // A short form after a history chain attaches to the principal decision unless it names the history citation.
    let shares_word = |a: &str, b: &str| a.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 2).any(|aw| {
        b.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 2).any(|w| crate::text::equal_fold(aw, w))});
    for position in (0..citations.len()).rev() {
        let Some(short) = citations[position].explicit_short_name.as_deref() else { continue };
        let index = citations[position].index;
        let Some(principal) = citations.iter().position(|other| other.history.iter().any(|item| item.target == Some(index)))
            .filter(|&p| citations[p].explicit_short_name.is_none() && !shares_word(short, &citations[position].span.text))
        else { continue };
        let full = &citations[position].full_span;
        let Some(bracket) = full.text.rfind('[') else { continue };
        let end = full.start + full.text[..bracket].trim_end_matches(javascript_whitespace).len();
        citations[position].full_span = span(text, full.start..end);
        // A history citation written without a name was known by the bracket alone.
        if citations[position].short_name == citations[position].explicit_short_name {
            let name = citations[position].short_name.take();
            citations[principal].short_name = citations[principal].short_name.take().or(name);
        }
        citations[principal].explicit_short_name = citations[position].explicit_short_name.take();
        citations[position].reasons.retain(|reason| reason != "short_form_suffix");
        citations[principal].reasons.push("short_form_suffix".to_owned());
    }
}

pub(crate) fn warm() {
    warm_grammars();
    crate::warm_statics!(OF_TITLE);
}

/// Skip an inline judicial attribution (`", per Atkin LJ "`, `" per Barwick CJ, "`) only when
/// a valid pinpoint immediately follows on the same line.
fn skip_per_judge_before_pin(text: &str, cursor: usize, limit: usize, result: &mut Tail) -> Option<usize> {
    let cap = crate::text::line_window_end(text, cursor, 96).min(limit);
    let after_per = cursor + grammar_re!("metadata.per-judge").captures(text.get(cursor..cap)?)?.name("judge")?.end();
    let has_page = result.pin_cite_kind == Some(PinpointKind::Page);
    if after_per >= limit || (result.pin_cite.is_some() && !has_page) { return None; }
    let clean_after = if has_page { after_per }
        else { after_per + lead_len(&text[after_per..limit], |c| c == ',' || c.is_whitespace()) };
    if clean_after >= limit { return None; }
    let prev_phrase = has_page.then(|| result.pin_cite.as_ref().map(|p| p.start)).flatten();
    let end = result.read_group(text, clean_after, limit, has_page)?;
    if let Some((ps, phrase)) = prev_phrase.zip(result.pin_cite.as_mut()) { *phrase = span(text, ps..end); }
    Some(end)
}
