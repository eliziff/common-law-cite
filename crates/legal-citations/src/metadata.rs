//! Pinpoint ranges, parentheticals, subsequent history, parties and court.
//!
//! [`crate::find`] walks the text after each core with [`tail`] to fix the
//! citation's extent; [`attach`] then reads what the extent holds: the court a
//! parenthetical names, the history phrase that links a decision to the next
//! citation, and the parties of a style of cause.

use crate::find::span;
use crate::model::{
    Citation, History, Parenthetical, ParentheticalKind, Parties, Pinpoint,
    PinpointKind,
};
use crate::text::javascript_whitespace;
use legal_grammar::{CompiledEcmascriptGrammar, CompiledGrammar};
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

use crate::prefilter::linear;

/// Eyecite helpers.clean_pin_cite, retaining the cleaned text's source offsets.
fn clean_pin_cite(text: &str, range: Range<usize>) -> Option<Range<usize>> {
    let raw = &text[range.clone()];
    let trim = |c: char| c == ',' || c.is_whitespace();
    let trimmed = raw.trim_matches(trim);
    let start = range.start + raw.len() - raw.trim_start_matches(trim).len();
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
    built POST_CITATION: [CompiledGrammar; 3] = ["parenthetical.us.post-full", "parenthetical.us.post-law",
        "parenthetical.us.post-journal"].map(|id|
        legal_grammar::compile_python_table_entry(id).expect("pinned post-citation grammar"));
    built HISTORY: CompiledEcmascriptGrammar = linear("ref.history");
    built EDITORIAL: CompiledEcmascriptGrammar = linear("bracket.editorial");
}
static COURT_DATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?P<date>(?:(?:(?P<day_before>1er|\d{1,2})\s+)?(?P<month>(?:Jan(?:uary)?|Feb(?:ruary)?|Mar(?:ch)?|Apr(?:il)?|May|June?|July?|Aug(?:ust)?|Sept?(?:ember)?|Oct(?:ober)?|Nov(?:ember)?|Dec(?:ember)?)\.?|(?:janvier|février|fevrier|mars|avril|mai|juin|juillet|août|aout|septembre|octobre|novembre|décembre|decembre))\s+(?:(?P<day>\d{1,2}),\s+)?)?(?P<year>(?:1[6-9]|20)\d{2})(?:-\d{2,4})?)$",
    )
    .expect("court date regex")
});

/// The end of an editorial bracket that closes a citation ("[unpublished]", "[emphasis added]").
fn editorial_bracket(text: &str, start: usize, limit: usize) -> Option<usize> {
    let rest = &text[start..limit];
    let open = skip_ws(rest);
    let body = rest[open..].strip_prefix('[')?;
    let close = body.find(']')?;
    is_editorial(body[..close].trim_start()).then_some(start + open + close + 2)
}

pub(crate) fn is_editorial(text: &str) -> bool {
    EDITORIAL.is_match(text)
}

pub(crate) fn is_explanation(text: &str) -> bool {
    EXPLANATION.is_match(text)
}

const EN_MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June",
    "July", "August", "September", "October", "November", "December",
];
const EN_MONTH_ABBREVS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "Jun", "Jul", "Aug", "Sep", "Sept", "Oct", "Nov", "Dec",
];

pub(crate) fn is_english_month(word: &str, allow_abbrev: bool) -> bool {
    EN_MONTHS.contains(&word) || (allow_abbrev && EN_MONTH_ABBREVS.contains(&word))
}

pub(crate) fn is_date_bracket(text: &str) -> bool {
    const FR_MONTHS: &[&str] = &[
        "janvier", "févr", "février", "fevrier", "mars", "avril", "mai", "juin",
        "juillet", "août", "aout", "septembre", "octobre", "novembre", "décembre", "decembre",
    ];
    let (mut count, mut has_year, mut has_day, mut has_month) = (0usize, false, false, false);
    for raw in text.split_whitespace() {
        count += 1;
        if count > 4 { return false; }
        let alnum = raw.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        has_year |= crate::text::is_year_bytes(alnum.as_bytes());
        has_day |= (1..=2).contains(&alnum.len()) && alnum.bytes().all(|b| b.is_ascii_digit());
        let alpha = raw.trim_matches(|c: char| !c.is_alphabetic());
        has_month |= EN_MONTHS.iter().chain(&EN_MONTH_ABBREVS).chain(FR_MONTHS).any(|&m| {
            if alpha.is_ascii() { alpha.eq_ignore_ascii_case(m) } else { alpha.to_lowercase() == m }
        });
    }
    has_year && has_day && has_month
}

pub(crate) fn explicit_short_form_label(text: &str) -> Option<&str> {
    SHORT_FORM_SUFFIX.captures(text)?.name("short").map(|matched| matched.as_str().trim())
}

pub(crate) fn defined_short_form(text: &str) -> Option<&str> {
    let text = text.trim();
    // "hereinafter the X or Y (Z) ..." defines X first, and the whole
    // parenthetical remains the printed definition.
    let primary = if crate::text::starts_ascii_ci(text, &["hereinafter ", "hereafter ", "referred to as ", "cited as "]) {
        text.split_once(" or ").map_or(text, |(first, _)| first)
    } else {
        text
    };
    fn read(candidate: &str) -> Option<&str> {
        let captures = DEFINED_TERM.captures(candidate)?;
        ["short", "single_short", "bare_short", "unquoted_short"]
            .into_iter()
            .find_map(|name| captures.name(name))
            .map(|matched| matched.as_str().trim())
    }
    read(primary).or_else(|| {
        let (left, right) = text.split_once(" or ")?;
        let is_quoted = |s: &str| s.starts_with(['"', '\'', '\u{2018}', '\u{201c}']);
        let left = left.trim();
        let right = right.trim();
        (is_quoted(left)).then(|| read(left)).flatten()
            .or_else(|| is_quoted(right).then(|| read(right)).flatten().filter(|s| {
                let bare = crate::text::without_article(s);
                bare.contains(char::is_whitespace) || bare.bytes().all(|b| b.is_ascii_uppercase())
            }))
    })
}

pub(crate) fn defined_short_form_suffix(text: &str) -> Option<&str> {
    let trimmed = text.trim_end().trim_end_matches('.');
    let close = trimmed.strip_suffix(')')?;
    let mut depth = 1i32;
    let open = close.char_indices().rev().find_map(|(at, ch)| {
        depth += match ch { ')' => 1, '(' => -1, _ => 0 };
        (depth == 0).then_some(at)
    })?;
    defined_short_form(&close[open + 1..])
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

/// A parenthetical may hold nested parentheses but never runs on for pages.
const MAX_PARENTHETICAL: usize = 600;

#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum PostCitation { Case, Law, Journal }

/// What [`tail`] may read after a core.
#[derive(Clone, Copy, Default)]
pub(crate) struct TailRules {
    /// Native core boundary when the source locator starts inside that core.
    pub core_end: Option<usize>,
    /// Pinned metadata grammar, source token end and the farthest point a
    /// full case's date may follow: the paragraph boundary or the first later
    /// citation not joined to it as a parallel. Only a full case's date can
    /// follow tokens beyond the next core boundary.
    pub post_citation: Option<(PostCitation, usize, usize)>,
    /// A Bluebook pinpoint with no keyword: `410 U.S. 113, 153`.
    pub bare_page: bool,
    /// OSCOLA pinpoints after `(n 4)`: a bare page (`353`) or a bracketed
    /// paragraph (`[12]`).
    pub oscola: bool,
    /// Allow `(section 89a)`, `(Article 9)` parenthesized pinpoints on legislation citations.
    pub leg_parens: bool,
    /// Eyecite pinpoints preceding the citation token.
    pub inner: Option<(usize, usize)>,
}

/// The pinpoints, parentheticals and bracketed short form after a core.
#[derive(Default)]
pub(crate) struct Tail {
    pub extra: Option<String>,
    pub publisher: Option<String>,
    pub court_date: Option<CourtReading>,
    pub paren_date: Option<CourtReading>,
    pub pinpoints: Vec<Pinpoint>,
    pub pin_cite: Option<crate::Span>,
    pub pin_cite_kind: Option<PinpointKind>,
    pub parentheticals: Vec<Parenthetical>,
    pub short: Option<String>,
    pub short_span: Option<crate::Span>,
    pub end: usize,
}

/// `7(2)` and `(4)` → `7(4)`; `191` and `92` → `192`; otherwise `last` as written.
fn range_end(first: &str, last: &str) -> String {
    if last.starts_with('(') {
        let base = first.find('(').map_or(first, |at| &first[..at]);
        return format!("{base}{last}");
    }
    let digits = |value: &str| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit());
    if digits(first) && digits(last) && last.len() < first.len() {
        let expanded = format!("{}{last}", &first[..first.len() - last.len()]);
        if expanded.parse::<u64>().ok() > first.parse::<u64>().ok() {
            return expanded;
        }
    }
    last.to_owned()
}

/// Length of an `@ [ (sic) ] <digit>` locator introducer at the start of `s`.
fn at_pin_lead(s: &str) -> Option<usize> {
    let mut n = 1 + skip_ws(s.strip_prefix('@')?);
    if crate::text::starts_ascii_ci(&s[n..], &["(sic)", "[sic]"]) {
        n += 5 + skip_ws(&s[n + 5..]);
    }
    s[n..].starts_with(|c: char| c.is_ascii_digit()).then_some(n)
}

fn parse_locator_lead(s: &str) -> (usize, bool, bool) {
    let mut pos = 0usize;
    let mut has_comma = false;
    for (at, ch) in s.char_indices() {
        if ch == ',' { has_comma = true; } else if !ch.is_whitespace() { pos = at; break; }
        pos = at + ch.len_utf8();
    }
    let rest = &s[pos..];
    if (pos > 0 || has_comma) && rest.starts_with('@') {
        if let Some(len) = at_pin_lead(rest) { return (pos + len, true, has_comma); }
    }
    for word in ["aux", "au", "at"] {
        if let Some(after) = rest.get(..word.len()).filter(|h| h.eq_ignore_ascii_case(word)).map(|_| &rest[word.len()..]) {
            let ws = skip_ws(after);
            if ws > 0 || (word == "at" && (pos > 0 || has_comma) && after.starts_with(|c: char| c.is_ascii_digit())) {
                return (pos + word.len() + ws, true, has_comma);
            }
        }
    }
    if rest.get(..2).is_some_and(|h| h.eq_ignore_ascii_case("op")) {
        let ws = skip_ws(&rest[2..]);
        if ws > 0 && rest[2 + ws..].starts_with(|c: char| c.is_ascii_digit()) {
            return (pos + 2 + ws, true, has_comma);
        }
    }
    if let Some(after_a) = rest.strip_prefix('à') {
        let ws1 = skip_ws(after_a);
        if ws1 > 0 {
            let after_ws1 = &after_a[ws1..];
            if let Some(after_la) = after_ws1.strip_prefix("la") {
                let ws2 = skip_ws(after_la);
                if ws2 > 0 { return (pos + 'à'.len_utf8() + ws1 + 2 + ws2, true, has_comma); }
            }
            if let Some(after_l) = after_ws1.strip_prefix("l'").or_else(|| after_ws1.strip_prefix("l\u{2019}")) {
                return (pos + rest.len() - after_l.len(), true, has_comma);
            }
            return (pos + 'à'.len_utf8() + ws1, true, has_comma);
        }
    }
    (pos, false, has_comma)
}

/// Match `(?:\(\s*[A-Za-z0-9.]{1,5}\s*\))+` at start of `s`, returning consumed bytes.
/// Horizontal whitespace inside parentheses is allowed (e.g. EU `(a )`), never newlines.
fn parse_paren_subs(s: &str) -> usize {
    let b = s.as_bytes();
    let mut pos = 0usize;
    while b.get(pos) == Some(&b'(') {
        let mut cursor = pos + 1 + skip_horiz_ws(&s[pos + 1..]);
        let tok_len = b[cursor..].iter().take(5).take_while(|c| c.is_ascii_alphanumeric() || **c == b'.').count();
        cursor += tok_len + skip_horiz_ws(&s[cursor + tok_len..]);
        if tok_len >= 1 && b.get(cursor) == Some(&b')') { pos = cursor + 1; } else { break; }
    }
    pos
}

/// Match a lowercase Roman page number (`i..clv`) with `(?![A-Za-z])`.
fn parse_roman_page(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let max = b
        .iter()
        .take(12)
        .take_while(|c| matches!(c, b'i' | b'v' | b'x' | b'l' | b'c'))
        .count();
    if max == 0 || b.get(max).is_some_and(u8::is_ascii_alphabetic) {
        return None;
    }
    let cand = &b[..max];
    let match_units = |u: &[u8], require_nonempty: bool| -> bool {
        if u == b"ix" || u == b"iv" {
            return true;
        }
        let rest = if let Some(after) = u.strip_prefix(b"v") { after } else { u };
        rest.len() <= 3 && rest.iter().all(|&c| c == b'i') && (!require_nonempty || !u.is_empty())
    };
    if matches!(cand, b"lv" | b"cv" | b"cl" | b"clv") {
        return Some(max);
    }
    let mut i = usize::from(cand.first() == Some(&b'c'));
    let mut ok = false;
    if let Some(after) = cand.get(i..).and_then(|r| r.strip_prefix(b"xc").or_else(|| r.strip_prefix(b"xl"))) {
        ok = match_units(after, false);
    } else {
        let mut j = i + usize::from(cand.get(i) == Some(&b'l'));
        let x_start = j;
        while cand.get(j) == Some(&b'x') && j - x_start < 3 {
            j += 1;
        }
        if j > x_start && match_units(&cand[j..], false) {
            ok = true;
        }
    }
    if ok {
        return Some(max);
    }
    if cand.get(i) == Some(&b'l') {
        i += 1;
    }
    match_units(&cand[i..], true).then_some(max)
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
        let digits_ok = ((1..=3).contains(&len)
            && b[0].is_ascii_digit()
            && item.bytes().all(|c| c.is_ascii_digit() || (parens && c.is_ascii_uppercase()))
            && (parens || (len <= 2 && item.parse::<u16>().is_ok_and(|n| (1..=19).contains(&n)))))
            || (parens
                && (3..=5).contains(&len)
                && item.split_once('.').is_some_and(|(a, c)| {
                    !a.is_empty() && !c.is_empty()
                        && a.bytes().all(|x| x.is_ascii_digit())
                        && c.bytes().all(|x| x.is_ascii_digit())
                }));
        if !(digits_ok
            || len == 1 && b[0].is_ascii_alphabetic()
            || (parens && len == 2 && b[0].is_ascii_lowercase() && (b[0] == b[1] || (b[0] == b'z' && b[1].is_ascii_lowercase())))
            || !item.is_empty() && (!parens && len <= 3 || parens) && parse_roman_page(item) == Some(len))
        {
            break;
        }
        rest = &inner[end + 1..];
    }
    s.len() - rest.len()
}

/// Match one pinpoint value atom (digit-led or Roman page numeral).
fn parse_locator_atom(s: &str, provision: bool) -> Option<(usize, bool)> {
    let b = s.as_bytes();
    let parse_seg = |mut pos: usize| -> Option<usize> {
        if b.get(pos) == Some(&b'*') {
            pos += 1;
        }
        let d_start = pos;
        while b.get(pos).is_some_and(u8::is_ascii_digit) {
            pos += 1;
        }
        if pos == d_start {
            return None;
        }
        // A provision can have a suffix before its subdivisions (189A(13),
        // 139ZI(1), 164-A, or spaced 36 A before `(`, punctuation, or `of`/`to`/`and`/`or`).
        // A lowercase sentence word glued to a number is prose.
        let hyphen = usize::from(provision && b.get(pos) == Some(&b'-'));
        if b.get(pos + hyphen).is_some_and(u8::is_ascii_uppercase) {
            let letters = b[pos + hyphen..].iter().take_while(|c| c.is_ascii_uppercase()).count();
            if !b.get(pos + hyphen + letters).is_some_and(u8::is_ascii_alphabetic) {
                pos += hyphen + letters;
            }
        } else if provision && b.get(pos) == Some(&b' ') && b.get(pos + 1).is_some_and(u8::is_ascii_uppercase) {
            let letters = b[pos + 1..].iter().take_while(|c| c.is_ascii_uppercase()).count();
            if (1..=2).contains(&letters) && !b.get(pos + 1 + letters).is_some_and(u8::is_ascii_alphabetic) {
                let end = pos + 1 + letters;
                let suf = &s[pos + 1..end];
                let after = &s[end..];
                let ok_after = after.is_empty()
                    || after.starts_with(['(', ',', ';', '.', ')', ']'])
                    || (after.starts_with([' ', '\t']) && {
                        let tail = after.trim_start_matches([' ', '\t']);
                        tail.starts_with('(') || ["of", "to", "and", "or"].into_iter().any(|w| {
                            tail.get(..w.len()).is_some_and(|h| h.eq_ignore_ascii_case(w))
                                && !tail[w.len()..].starts_with(|c: char| c.is_ascii_alphanumeric())
                        })
                    });
                if ok_after && (suf != "I" || after.starts_with('(')) {
                    pos = end;
                }
            }
        } else if b.get(pos).is_some_and(u8::is_ascii_lowercase)
            && !b.get(pos + 1).is_some_and(u8::is_ascii_alphabetic)
        {
            pos += 1;
        }
        Some(pos)
    };
    if let Some(mut pos) = parse_seg(0) {
        while b.get(pos).is_some_and(|c| matches!(c, b'.' | b':')) {
            let Some(next) = parse_seg(pos + 1) else { break };
            pos = next;
        }
        // Multi-segment hyphenated code provisions (e.g. `Article 706-53-5`) have 2+ `-seg` parts, never a range.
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
            // Latin ordinal provision modifiers ("Article 270 quater 1", "Art. 43 bis (2)").
            let ws = skip_horiz_ws(&s[pos..]);
            if ws > 0 {
                let tail = &s[pos + ws..];
                if let Some(ord) = ["bis", "ter", "quater", "quinquies", "sexies", "septies", "octies"]
                    .into_iter()
                    .find(|w| tail.get(..w.len()).is_some_and(|h| h.eq_ignore_ascii_case(w))
                        && !tail[w.len()..].starts_with(|c: char| c.is_ascii_alphabetic()))
                {
                    pos += ws + ord.len();
                    let sub_ws = skip_horiz_ws(&s[pos..]);
                    if sub_ws > 0 {
                        if let Some(sub_end) = parse_seg(pos + sub_ws) {
                            pos = sub_end;
                        }
                    }
                    pos += parse_paren_subs(&s[pos..]);
                }
            }
            pos += spaced_subdivisions(&s[pos..]);
        }
        if b.get(pos) == Some(&b'%') {
            return None;
        }
        return Some((pos, false));
    }
    parse_roman_page(s).map(|len| (len, true))
}

#[inline]
fn skip_ws(s: &str) -> usize {
    s.len() - s.trim_start_matches(char::is_whitespace).len()
}

#[inline]
fn skip_horiz_ws(s: &str) -> usize {
    s.bytes().take_while(|&c| matches!(c, b' ' | b'\t')).count()
}

fn match_range_sep(s: &str) -> Option<usize> {
    if let Some(c) = s.chars().next().filter(|c| matches!(c, '-' | '–' | '—')) {
        return Some(c.len_utf8());
    }
    if s.starts_with("to") {
        return Some(2);
    }
    if s.starts_with("through ") {
        return Some(7);
    }
    s.starts_with('à').then_some('à'.len_utf8())
}

fn match_list_sep(s: &str) -> Option<usize> {
    let conjunction = |text: &str| {
        if let Some(len) = [
            "as well as", "read together with", "read with", "in conjunction with",
            "combined with", "together with", "along with", "r/w",
        ].into_iter().find_map(|word| {
            let head = text.get(..word.len())?;
            (head.eq_ignore_ascii_case(word)
                && !text[word.len()..].starts_with(|c: char| c.is_ascii_alphabetic()))
            .then_some(word.len())
        }) {
            return Some(len);
        }
        ["and/or", "and", "or", "&", "et"].into_iter()
            .find(|word| text.strip_prefix(word).is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphabetic())))
            .map(str::len)
    };
    if let Some(after_comma) = s.strip_prefix(',') {
        let ws = skip_ws(after_comma);
        return Some(1 + ws + conjunction(&after_comma[ws..]).unwrap_or(0));
    }
    conjunction(s)
}

/// One keyword-led pinpoint group at `start`: `at paras 62-64 and 70`,
/// `, s 7(2)`, `au para 23`, `at 553, 559`.
pub(crate) fn pinpoint_group(
    text: &str,
    start: usize,
    limit: usize,
    bare_page: bool,
) -> Option<(Vec<Pinpoint>, Range<usize>)> {
    let cap = crate::text::window_end(text, start, 256).min(limit);
    let slice = &text[start..cap];
    let trimmed = slice.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ':'));
    if !locator_word_can_start(trimmed, bare_page) {
        return None;
    }
    let (lead_end, led, has_comma) = parse_locator_lead(slice);
    let rest = &slice[lead_end..];
    let keyword = if rest.get(..8).is_some_and(|word| word.eq_ignore_ascii_case("preamble"))
        && !rest[8..].starts_with(char::is_alphanumeric)
    {
        Some((PinpointKind::Preamble, 0))
    } else {
        PinpointKind::read_label(rest)
    };
    if keyword.is_none() && !led && !(bare_page && has_comma) {
        return None;
    }
    let (kind, len) = keyword.unwrap_or((PinpointKind::Page, 0));
    let cursor = lead_end + len;
    let cursor = cursor + skip_ws(&slice[cursor..]);
    // An isolated heading followed by a numbered paragraph begins a new
    // block ("Article 2\n\n(2) In certain circumstances ..."). In running
    // text keep allowing wrapped numbers ("under section 81\n\n(2) (b)").
    let slice = if (start == 0 || text[..start].ends_with('\n')) && keyword.is_some() {
        slice.split_once("\n\n(").filter(|(head, rest)| {
            head.len() > cursor && head[cursor..].bytes().all(|c| c.is_ascii_digit())
                && rest.split_once(") ").is_some_and(|(n, prose)| {
                    !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()) && prose.starts_with(char::is_uppercase)
                })
        }).map_or(slice, |(head, _)| head)
    } else { slice };
    let pinpoints = locator_values(slice, text, start, cursor, kind);
    let mut end = pinpoints.last()?.span.end;
    if !bare_page && pinpoints.first().is_some_and(|p| p.kind == PinpointKind::Article) {
        if let Some(gloss_end) = echr_art_gloss_end(text, end, limit) {
            end = gloss_end;
        }
    }
    if keyword.is_none() && !led
        && text[end..limit].trim_start().starts_with(char::is_alphabetic)
        && !starts_with_per_judge(&text[end..limit])
        && !starts_with_judge_title(&text[end..limit])
        && !bare_multi_before_prose(&pinpoints, text[end..limit].trim_start_matches([' ', '\t']))
    {
        return None;
    }
    Some((pinpoints, clean_pin_cite(text, start..end)?))
}

/// Attach an ECHR cross-reference parenthetical (`(art. 5-4)`, `(art. 5-1, art. 5-2, art. 5-4)`)
/// immediately after an `Article` pinpoint so `pin_cite` and following `of the Convention` attach.
fn echr_art_gloss_end(text: &str, end: usize, limit: usize) -> Option<usize> {
    let tail = text.get(end..crate::text::window_end(text, end, 96).min(limit))?;
    let after = tail.trim_start_matches([' ', '\t']).strip_prefix('(')?;
    if !after.get(..4).is_some_and(|h| h.eq_ignore_ascii_case("art."))
        || !after[4..].trim_start_matches([' ', '\t']).starts_with(|c: char| c.is_ascii_digit())
    {
        return None;
    }
    let close = after.find(')')?;
    (!after[..close].contains(['\n', '('])
        && after[..close].split(|c: char| !c.is_alphabetic())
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
    {
        return Some(1 + spaced_subdivisions(&s[1..]));
    }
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
        return (after.starts_with(|c: char| c.is_ascii_digit()))
            .then(|| parse_locator_atom(after, false))
            .flatten()
            .filter(|&(len, _)| len <= 20 && after[len..].starts_with(']'))
            .map(|(len, _)| len + 2);
    }
    if s.starts_with(['(', '[']) && !matches!(kind, Page | Footnote) {
        let len = spaced_subdivisions(s);
        return (len > 0).then_some(len);
    }
    let (len, roman) = parse_locator_atom(s, provision)?;
    if roman && !matches!(kind, Page | Part | Chapter | Division | Schedule | Article | Order) {
        return None;
    }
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
    if name.ends_with("Rules") && crate::text::modern_year(rest) {
        return None;
    }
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
        | PinpointKind::Regulation | PinpointKind::Clause | PinpointKind::Paragraph)
        .then(|| s.strip_prefix('/'))??;
    let rest = &after[skip_ws(after)..];
    let n = locator_value(rest, kind)?;
    let tok = &rest[..n];
    (!rest[n..].starts_with('/') && !(crate::text::is_year_bytes(tok.as_bytes()) && !tok.starts_with("16")))
        .then_some(1)
}

// (title, unambiguous_multi_letter_title)
const JUDGE_TITLES: &[(&str, bool)] = &[
    ("JJ", true), ("CJ", true), ("ACJ", true), ("LJ", true), ("LJJ", true),
    ("JA", true), ("JJA", true), ("JSC", true), ("JJSC", true), ("DCJ", true),
    ("C.J.", true), ("L.J.", true), ("L.JJ.", true),
    ("J", false), ("MR", false), ("VC", false), ("P", false), ("CB", false),
    ("J.", false), ("JJ.", false),
];

/// Match capitalized judge name list ending at a judicial title (`Kiefel CJ, Bell and Keane JJ`,
/// `Vaughan Williams L J`), calling `accept(end, multi_letter)` at each title boundary.
fn scan_judge_names(win: &str, mut accept: impl FnMut(usize, bool) -> bool) -> Option<usize> {
    if !win.starts_with(|c: char| c.is_ascii_uppercase()) {
        return None;
    }
    let (mut pos, mut words, mut prev) = (0usize, 0usize, "");
    while pos < win.len() && words < 10 {
        let tok_len = win[pos..].find(|c: char| matches!(c, ' ' | '\t')).unwrap_or(win.len() - pos);
        let tok = win[pos..pos + tok_len].trim_end_matches([',', ':']);
        if tok.is_empty()
            || tok.contains(|c: char| c.is_ascii_digit() || matches!(c, ';' | '(' | ')' | '[' | ']'))
            || matches!(tok, "v" | "v." | "vs" | "vs.")
            || !(tok.starts_with(|c: char| c.is_ascii_uppercase())
                || matches!(tok, "and" | "&" | "of" | "the" | "de" | "la" | "van" | "von"))
        {
            return None;
        }
        words += 1;
        pos += tok_len;
        let ws = skip_horiz_ws(&win[pos..]);
        pos += ws;
        if words >= 2 {
            let multi = if tok == "J" && prev == "L" {
                Some(true)
            } else {
                JUDGE_TITLES.iter().find(|&&(t, _)| t == tok).map(|&(_, m)| m)
            };
            if multi.is_some_and(|m| accept(pos, m)) {
                return Some(pos);
            }
        }
        prev = tok;
        if ws == 0 {
            break;
        }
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
    if !matches!(kind, PinpointKind::Paragraph | PinpointKind::Page) {
        return None;
    }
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
            .then_some((l2_at + 1, &rest[l2_at..l2_at + 1]))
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
    slice: &str,
    cursor: usize,
    sep_len: Option<usize>,
    kind: PinpointKind,
    need_judge: impl FnOnce(&str) -> bool,
) -> Option<usize> {
    if !matches!(kind, PinpointKind::Paragraph | PinpointKind::Page) {
        return None;
    }
    let sep_len = sep_len.or_else(|| slice[cursor..].starts_with(':').then_some(1))?;
    let next = cursor + sep_len + skip_ws(&slice[cursor + sep_len..]);
    if need_judge(&slice[next..]) {
        judge_prefix_len(&slice[next..], kind).map(|jlen| next + jlen)
    } else {
        None
    }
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
                first = next_first;
                last = Some(l2.to_owned());
                cursor = save_after_first + consumed;
            }
        }
        if last.is_none() {
            if let Some(rsep) = match_range_sep(&slice[cursor..]) {
                cursor += rsep;
                cursor += skip_ws(&slice[cursor..]);
                if let Some((_, rlen)) = PinpointKind::read_label(&slice[cursor..]).filter(|(k, _)| *k == kind) {
                    cursor += rlen;
                    cursor += skip_ws(&slice[cursor..]);
                }
                let last_start = cursor;
                if let Some(last_len) = locator_value(&slice[cursor..], kind) {
                    cursor += last_len;
                    last = Some(range_end(&first, &slice[last_start..cursor]));
                } else {
                    let parens = parse_paren_subs(&slice[cursor..]);
                    if parens > 0 {
                        cursor += parens;
                        last = Some(range_end(&first, &slice[last_start..cursor]));
                    } else {
                        cursor = save_after_first;
                    }
                }
            } else {
                cursor = save_after_first;
            }
        }
        let suf_ws = skip_ws(&slice[cursor..]);
        let after_ws = &slice[cursor + suf_ws..];
        if after_ws.starts_with("ff")
            && !after_ws[2..].starts_with(|c: char| c.is_ascii_alphabetic())
        {
            cursor = cursor + suf_ws + 2;
            if slice.as_bytes().get(cursor) == Some(&b'.')
                && slice.as_bytes().get(cursor + 1).is_some_and(|&b| matches!(b, b',' | b';' | b')' | b']'))
            {
                cursor += 1;
            }
        } else if suf_ws > 0
            && after_ws.get(..2).is_some_and(|h| h.eq_ignore_ascii_case("et"))
        {
            let mid = skip_ws(&after_ws[2..]);
            if mid > 0
                && after_ws[2 + mid..].get(..3).is_some_and(|h| h.eq_ignore_ascii_case("seq"))
                && !after_ws[2 + mid + 3..].starts_with(|c: char| c.is_ascii_alphabetic())
            {
                cursor = cursor + suf_ws + 2 + mid + 3;
                if slice.as_bytes().get(cursor) == Some(&b'.') {
                    cursor += 1;
                }
            }
        }
        pinpoints.push(Pinpoint {
            kind,
            span: span(text, start + item_start..start + cursor),
            first,
            last,
        });
        let sep_ws = skip_ws(&slice[cursor..]);
        let separator = cursor + sep_ws;
        // "Clause (a) of subsection (1) of section 26" is a single
        // locator. Stop before "of" introducing the name of the instrument.
        let of = slice[separator..].strip_prefix("of").is_some_and(|s| s.starts_with(char::is_whitespace))
            && !matches!(kind, PinpointKind::Page | PinpointKind::Footnote);
        let len = if of { Some(2) } else { match_slash_sep(&slice[separator..], kind).or_else(|| match_list_sep(&slice[separator..])) };
        if len.is_none() {
            if let Some(after_judge) = step_sep_and_judge(slice, separator, None, kind, |_| true) {
                cursor = after_judge;
                continue;
            }
            if slice[separator..].starts_with(':') { break; }
        }
        let next = separator + len.unwrap_or(0);
        let next = next + skip_ws(&slice[next..]);
        let label = PinpointKind::read_label(&slice[next..]);
        // Don't swallow the English pronoun `I` after a numeric provision ("Article 706-53-9, I consider").
        if label.is_none()
            && pinpoints.last().is_some_and(|p| p.first.starts_with(|c: char| c.is_ascii_digit()))
            && slice[next..].starts_with('I')
            && !slice[next + 1..].starts_with(|c: char| c.is_ascii_alphabetic())
        {
            break;
        }
        // In "BL 26 and Article 21 of the BoR" the label begins
        // another citation. "BL 26 and 27" is one locator list.
        if implicit && label.is_some() { break; }
        if of && label.is_none() { break; }
        // O 46 r 6 / Pt 40 rr 9 and 10 / 315 n.1 / 706 para 13 / s 304 Part I / Art 6 § 1 / para 28 Sched 6 / Annex VIII, Art. 11(2) / Ch. III, Art. 12.
        use PinpointKind as PK;
        let at_led = text[..start].ends_with("at ") || text[..start].ends_with("At ")
            || crate::text::starts_ascii_ci(slice.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ':')), &["at ", "au "]);
        let nested = label.is_some_and(|(k, _)| matches!(
            (kind, k),
            (PK::Order, PK::Rule)
                | (PK::Page, PK::Footnote | PK::Paragraph)
                | (PK::Section, PK::Part)
                | (PK::Paragraph, PK::Schedule)
                | (PK::Part, PK::Division | PK::Section | PK::Rule | PK::Regulation | PK::Clause)
                | (PK::Division, PK::Section | PK::Rule | PK::Regulation | PK::Clause)
                | (PK::Article, PK::Paragraph | PK::Subsection | PK::Section | PK::Clause)
                | (PK::Schedule, PK::Article | PK::Section | PK::Paragraph | PK::Rule | PK::Regulation | PK::Clause | PK::Part | PK::Item)
                | (PK::Chapter, PK::Article | PK::Section | PK::Part | PK::Division | PK::Rule | PK::Clause | PK::Paragraph)
        ) || (!at_led && (len.is_none() || slice[separator..next].trim() == ",") && matches!(
            (kind, k),
            (PK::Section, PK::Article | PK::Rule | PK::Chapter | PK::Schedule | PK::Division)
                | (PK::Subsection, PK::Section | PK::Article)
                | (PK::Rule, PK::Section | PK::Order | PK::Part | PK::Schedule)
                | (PK::Clause, PK::Article | PK::Section | PK::Schedule | PK::Part)
                | (PK::Paragraph, PK::Section | PK::Article | PK::Rule)
        )));
        let is_unit = |k: PK| matches!(k, PK::Section | PK::Subsection | PK::Article | PK::Clause | PK::Regulation | PK::Rule);
        let is_struct = |k: PK| matches!(k, PK::Schedule | PK::Part | PK::Division | PK::Chapter | PK::Preamble);
        let conj_leg_pair = !at_led && !of && len.is_some() && slice[separator..next].trim() != ","
            && label.is_some_and(|(k, _)| (is_unit(kind) && is_struct(k)) || (is_struct(kind) && is_unit(k)) || (is_struct(kind) && is_struct(k)));
        if label.is_some() && slice[separator..next].trim() == ","
            && !nested
            && !matches!(kind, PinpointKind::Order | PinpointKind::Part | PinpointKind::Division | PinpointKind::Preamble)
            && !(matches!(pinpoints[0].kind, PinpointKind::Order | PinpointKind::Part | PinpointKind::Division)
                && matches!(kind, PinpointKind::Rule | PinpointKind::Section | PinpointKind::Regulation | PinpointKind::Clause)
                && label.is_some_and(|(k, _)| k == kind || k == pinpoints[0].kind))
        {
            break;
        }
        if len.is_none() && !nested { break; }
        if label.is_none() {
            if let Some(jlen) = judge_prefix_len(&slice[next..], kind) {
                cursor = next + jlen;
                continue;
            }
        }
        cursor = next;
        if let Some((next_kind, length)) = label.filter(|(k, _)| {
            *k == kind
                || nested
                || conj_leg_pair
                || of
                || kind == PinpointKind::Preamble
                || (*k == pinpoints[0].kind && matches!(pinpoints[0].kind, PinpointKind::Order | PinpointKind::Part | PinpointKind::Division))
        }) {
            kind = next_kind;
            cursor += length;
            cursor += skip_ws(&slice[cursor..]);
        }
    }
    pinpoints
}

/// A balanced parenthetical opening after optional spaces and a comma.
fn parenthetical_at(text: &str, start: usize, limit: usize) -> Option<Range<usize>> {
    // No parenthetical opens in an empty stretch, as a citation ending past the next one's start leaves.
    if start >= limit { return None; }
    let rest = &text[start..limit];
    let open = start + rest.len()
        - rest
            .trim_start_matches(|character: char| javascript_whitespace(character) || character == ',')
            .len();
    let opening = text[open..limit].chars().next()?;
    let closing = match opening { '(' => ')', '[' => ']', _ => return None };
    let mut depth = 0usize;
    // A following core may itself be cited inside this parenthetical.
    // `limit` constrains where a trailing component starts, not where an
    // already-open parenthetical closes (eyecite.process_parenthetical).
    for (offset, character) in text[open..].char_indices() {
        if offset > MAX_PARENTHETICAL || character == '\n'
            && !(opening == '(' && !text[open + offset + 1..].starts_with('\n'))
        {
            return None;
        }
        match character {
            value if value == opening => depth += 1,
            value if value == closing => {
                depth -= 1;
                if depth == 0 {
                    let body = &text[open + 1..open + offset];
                    if body.contains('\n') && defined_short_form(body).is_none() { return None; }
                    if opening == '[' {
                        let reading = read_court(body)?;
                        // [NDA 1952] can define a particular revision. A
                        // year alone does not turn initials into a court.
                        if let Some((abbr, year)) = body.split_once(' ') {
                            if abbr.len() >= 2 && abbr.bytes().all(|c| c.is_ascii_uppercase())
                                && crate::text::is_year_bytes(year.as_bytes())
                                && !crate::registry::registry().has_court_surface(abbr)
                            {
                                return None;
                            }
                        }
                        if reading.date.is_none() && reading.court.as_deref().is_none_or(|court|
                            !crate::registry::registry().has_court_surface(court)) {
                            return None;
                        }
                    }
                    return Some(open..open + offset + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// A parenthetical that belongs to the citation: the author's own sentence
/// after it ("(Mr. Moss did not argue the point)") ends the citation.
pub(crate) fn citation_parenthetical(text: &str, start: usize, limit: usize) -> Option<Range<usize>> {
    parenthetical_at(text, start, limit).filter(|range| {
        let content = text[range.start + 1..range.end - 1].trim();
        // A renumbered provision is a separate citation, not a gloss on
        // the old number. It can refer to a different version of the Act.
        !REMARK.is_match(content) && !content.split_once(char::is_whitespace).is_some_and(|(lead, rest)| {
            matches!(lead, "now" | "formerly" | "previously") && PinpointKind::read_label(rest.trim_start()).is_some()
        })
    })
}

/// The court a parenthetical names, with its date.
#[derive(Clone, Default)]
pub(crate) struct CourtReading {
    pub court: Option<String>,
    pub date: Option<String>,
    pub year: Option<String>,
    pub month: Option<String>,
    pub day: Option<String>,
}

impl CourtReading {
    fn year_only(year: String) -> Self {
        Self { date: Some(year.clone()), year: Some(year), ..Self::default() }
    }
}

fn is_valid_court_token(tok: &str, idx: usize) -> bool {
    if tok.is_empty() {
        return false;
    }
    if idx > 0 && matches!(tok, "of" | "&") {
        return true;
    }
    let b = tok.as_bytes();
    if idx == 0 && crate::text::is_year_bytes(tok.as_bytes()) {
        return false;
    }
    // `[A-Z][A-Za-z]*\.`
    if b[0].is_ascii_uppercase()
        && b.ends_with(b".")
        && b[1..b.len() - 1].iter().all(u8::is_ascii_alphabetic)
    {
        return true;
    }
    // `[A-Z][A-Z.&]{1,11}`
    if (2..=12).contains(&b.len())
        && b[0].is_ascii_uppercase()
        && b[1..]
            .iter()
            .all(|&c| c.is_ascii_uppercase() || c == b'.' || c == b'&')
    {
        return true;
    }
    // `[A-Z0-9][A-Za-z0-9'&-]{0,5}\.?`
    let core = tok.strip_suffix('.').unwrap_or(tok).as_bytes();
    !core.is_empty()
        && core.len() <= 6
        && core[0].is_ascii_alphanumeric()
        && !core[0].is_ascii_lowercase()
        && core[1..]
            .iter()
            .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'\'' | b'&' | b'-'))
}

fn is_valid_court(court: &str) -> bool {
    if court.is_empty() {
        return false;
    }
    let mut rest = court;
    let mut count = 0usize;
    while !rest.is_empty() {
        if count >= 6 {
            return false;
        }
        let ws_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let chunk = &rest[..ws_end];
        let tok_len = if is_valid_court_token(chunk, count) {
            ws_end
        } else if let Some(dot) = chunk.find('.') {
            let prefix = &chunk[..=dot];
            if !is_valid_court_token(prefix, count) {
                return false;
            }
            dot + 1
        } else {
            return false;
        };
        count += 1;
        rest = &rest[tok_len..];
        if tok_len == ws_end {
            rest = rest.trim_start();
        }
    }
    count > 0
}
pub(crate) fn read_court(content: &str) -> Option<CourtReading> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return None;
    }
    if crate::text::is_year_bytes(trimmed.as_bytes()) {
        return Some(CourtReading::year_only(trimmed.to_owned()));
    }
    if trimmed.as_bytes().last().is_some_and(u8::is_ascii_digit) {
        if let Some(captures) = COURT_DATE.captures(trimmed) {
            let whole = captures.get(0).unwrap();
            let d_start = whole.start();
            let before = &trimmed[..d_start];
            if d_start == 0 || before.ends_with(['.', ',']) || before.ends_with(char::is_whitespace) {
                let court_raw = before.trim_end().trim_end_matches(',').trim_end();
                if court_raw.is_empty() || is_valid_court(court_raw) {
                    let cap = |k| captures.name(k).map(|v| v.as_str().to_owned());
                    let court = (!court_raw.is_empty()).then(|| court_raw.to_owned());
                    let date = cap("date");
                    if court.is_some() || date.is_some() {
                        return Some(CourtReading { court, date, year: cap("year"), month: cap("month"), day: cap("day").or_else(|| cap("day_before")) });
                    }
                }
            }
        }
    }
    is_valid_court(trimmed).then(|| CourtReading { court: Some(trimmed.to_owned()), ..CourtReading::default() })
}

fn parenthetical(text: &str, range: Range<usize>) -> (Parenthetical, Option<CourtReading>) {
    let content = text[range.start + 1..range.end - 1].trim().to_owned();
    let mut paren_date = None;
    let kind = if SOURCE.is_match(&content) {
        ParentheticalKind::Source
    } else if RECORD.is_match(&content) {
        ParentheticalKind::Record
    } else if !content.is_empty() && content.bytes().all(|byte| byte.is_ascii_digit()) {
        // A bare numbered subdivision after a pinpoint is not a court; a bare year is the decision's date.
        if crate::text::is_year_bytes(content.as_bytes()) {
            paren_date = Some(CourtReading::year_only(content.clone()));
            ParentheticalKind::Date
        } else {
            ParentheticalKind::Explanatory
        }
    } else if let Some(reading) = read_court(&content) {
        let kind = if reading.court.is_some() {
            ParentheticalKind::Court
        } else {
            ParentheticalKind::Date
        };
        if reading.date.is_some() {
            paren_date = Some(reading);
        }
        kind
    } else {
        ParentheticalKind::Explanatory
    };
    (
        Parenthetical {
            kind,
            span: span(text, range),
            content,
        },
        paren_date,
    )
}

/// `[Hansman]` right after the pinpoints. The sentence period after the
/// bracket ends the sentence, not the citation.
fn explicit_short_form(text: &str, start: usize, limit: usize) -> Option<(String, crate::Span)> {
    let tail = text.get(start..limit)?;
    let bracket = tail.trim_start();
    if !bracket.starts_with('[') { return None; }
    // The label grammar allows 60 Unicode scalars between the brackets.
    let window = &bracket[..crate::text::window_end(bracket, 0, 2 + 60 * 4)];
    let end = tail.len() - bracket.len() + window.find(']')? + 1;
    let captures = SHORT_FORM_SUFFIX.captures(&tail[..end])?;
    if captures.get(0).unwrap().start() != 0 {
        return None;
    }
    let label = captures.name("short").unwrap();
    let short = label.as_str().trim();
    if short.chars().all(|character| character.is_ascii_digit())
        || is_date_bracket(short)
        || EDITORIAL.is_match(short)
    {
        return None;
    }
    // A book's tab ("[TAB 2]", "[BOA TAB 1]", "[Monitor's BOA, Tab 16]") says where the authority
    // is filed; it names nothing.
    let mut prev_tab = false;
    for word in short.split(|character: char| !character.is_alphanumeric()) {
        if prev_tab && word.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return None;
        }
        prev_tab = word.eq_ignore_ascii_case("tab");
    }
    // The grammar consumes the whitespace before the opening bracket.
    Some((short.to_owned(), span(text, start + label.start() - 1..start + end)))
}

/// An unlabelled page after "Ibid" or "(n 4)" needs horizontal space.
fn bare_pages(text: &str, start: usize, limit: usize) -> Option<(Vec<Pinpoint>, usize)> {
    let rest = &text[start..limit];
    let body = rest.trim_start_matches([' ', '\t', '\u{a0}']);
    let at = start + rest.len() - body.len();
    if at == start || !body.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    // A bare transcript location ("id. 119:12-14") is not a page of
    // the report. Require a page without a line number here.
    if body.trim_start_matches(|c: char| c.is_ascii_digit()).starts_with(':') {
        return None;
    }
    let pins = locator_values(body, text, at, 0, PinpointKind::Page);
    let end = pins.last()?.span.end;
    (!text[end..limit].starts_with(char::is_alphanumeric)).then_some((pins, end))
}

/// The typed value excludes brackets. The span includes the printed
/// brackets in both body and note citations, even across a range.
fn bracketed_paragraphs(text: &str, start: usize, limit: usize) -> Option<(Vec<Pinpoint>, usize)> {
    let slice = text.get(start..limit)?;
    let (mut cursor, _, _) = parse_locator_lead(slice);
    let read = |at: usize| {
        let after = slice.get(at..)?.strip_prefix('[')?;
        if !after.starts_with(|c: char| c.is_ascii_digit()) { return None; }
        let (len, _) = parse_locator_atom(after, false)?;
        let first = &after[..len];
        let mut cur = len + skip_ws(&after[len..]);
        let mut inner_last = None;
        if let Some(dash) = match_range_sep(&after[cur..]).filter(|_| !crate::text::is_year_bytes(first.as_bytes())) {
            let after_dash = cur + dash + skip_ws(&after[cur + dash..]);
            if let Some((len2, _)) = parse_locator_atom(&after[after_dash..], false) {
                inner_last = Some(range_end(first, &after[after_dash..after_dash + len2]));
                cur = after_dash + len2;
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
                if let Some((value, None, close)) = read(at + skip_ws(&slice[at..])) {
                    last = Some(value.to_owned());
                    cursor = close;
                }
            }
        }
        pins.push(Pinpoint {
            kind: PinpointKind::Paragraph,
            span: span(text, start + open..start + cursor),
            first: first.to_owned(),
            last,
        });
        cursor += skip_ws(&slice[cursor..]);
        let list_len = match_list_sep(&slice[cursor..]);
        if let Some(next) = step_sep_and_judge(&slice[cursor..], 0, list_len, PinpointKind::Paragraph, |s| !s.starts_with('[')) {
            cursor += next;
        } else if let Some(len) = list_len {
            cursor += len;
            cursor += skip_ws(&slice[cursor..]);
        } else {
            break;
        }
    }
    let end = pins.last()?.span.end;
    Some((pins, end))
}

#[inline]
fn ends_with_pre_of_connector(before: &str) -> bool {
    if before.ends_with("l'") || before.ends_with("l\u{2019}") {
        return true;
    }
    let trimmed = before.trim_end();
    if trimmed.len() == before.len() {
        return false;
    }
    let bytes = trimmed.as_bytes();
    let check = |w: &[u8]| {
        bytes.len() >= w.len()
            && bytes[bytes.len() - w.len()..].eq_ignore_ascii_case(w)
            && (bytes.len() == w.len() || !bytes[bytes.len() - w.len() - 1].is_ascii_alphanumeric())
    };
    [
        "of", "the", "its", "our", "their", "same", "amended", "said", "former", "repealed",
        "principal", "relevant", "applicable", "governing", "revised", "current", "old", "new",
        "present", "impugned", "commonwealth", "federal", "provincial", "state", "national",
        "territorial", "municipal", "to", "under", "du", "des", "de", "la", "le",
    ]
        .iter()
        .any(|w| check(w.as_bytes()))
}

pub(crate) static PROVISION_CUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:(?-u:\b)(?:[Ss]ub(?:[- \t]?(?:[Ss]ections?|[Ss]ecs?|[Ss]s?|[Cc]l(?:ause)?s?|[Rr]ules?|[Rr]eg(?:ulation)?s?|[Pp]ara(?:graph)?s?|[Aa]rt(?:icle)?s?))?|[Ss]ections?|[Ss]ecs?|[Ss]s?|[Aa]rticles?|ARTICLES?|[Aa]rts?|[Aa]mends?|[Rr]egulations?|[Rr]egs?|[Rr]ules?|[Rr]r?|[Bb]y-?[Ll]aws?|[Cc]lauses?|[Cc]ls?|[Ss]ch(?:edules?)?|[Aa]nnex(?:es?)?|[Aa]ppendi(?:x|ces)|[Pp]arts?|[Pp]ts?|[Cc]hapters?|[Cc]hs?|[Tt]itles?|[Oo](?:rd(?:ers?)?)?|[Pp]ar(?:a(?:graph)?)?s?|PAR(?:A(?:GRAPH)?)?S?|[Rr]ecitals?|[Dd]ivisions?|[Ii]tems?)\.?|\u{00a7}\u{00a7}?|\u{00b6}\u{00b6}?)[ \t\r\n]*(?:[0-9]|\(|[IVXLCD]+(?-u:\b))|(?-u:\b)[Pp]reamble(?-u:\b)|\)[ \t\r\n]+of[ \t\r\n]+"
    ).expect("provision cue regex")
});

static OF_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:,\s*|\s+)(?:\[\s*)?(?:in\s+the\s+|(?:of|to|under|du|des|de\s+la|de\s+l['\u{2019}]|de)\s*(?:(?:the|its|our|their|la|le)\s+)?)(?:(?:same|amended|said|former|repealed|principal|relevant|applicable|governing|revised|current|old|new|present|impugned|commonwealth|federal|provincial|state|national|territorial|municipal)\s+)?(?:l['\u{2019}])?$")
        .expect("instrument connector")
});

/// Walk backward across chained ordinal/point/proviso provision prefixes immediately before a locator:
/// `second paragraph of Article 8`, `first and second paragraphs of Article 2110`,
/// `point (c) of the first paragraph of Article 79`, `proviso to section 83(1)`.
pub(crate) fn leading_provision_prefix(text: &str, floor: usize, mut start: usize) -> usize {
    static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)(?:^|[^\p{L}\p{N}])(?P<head>(?:(?:first|second|third|fourth|fifth|sixth|last|final)(?:[ \t]+(?:and|or)[ \t]+(?:first|second|third|fourth|fifth|sixth|last|final))?[ \t]+(?:sub-?)?(?:paragraph|subparagraph|sentence|clause|limb|indent|part|recital|item)s?|points?[ \t]+(?:\([A-Za-z0-9]{1,5}\)|[a-z0-9]{1,3})(?:[ \t]*(?:,|and|or)[ \t]*(?:\([A-Za-z0-9]{1,5}\)|[a-z0-9]{1,3}))*))[ \t]+of[ \t]+(?:the[ \t]+)?$|(?:^|[^\p{L}\p{N}])(?P<proviso>(?:(?:first|second|third|fourth|fifth|last|final)[ \t]+)?(?:proviso|explanation))[ \t]+to[ \t]+(?:the[ \t]+)?$"
        ).expect("leading provision prefix")
    });
    for _ in 0..3 {
        let base = floor.max(crate::text::line_window_start(text, start, 96));
        let Some(before) = text.get(base..start) else { break };
        if !crate::text::ends_ascii_ci(before.trim_end_matches([' ', '\t']), &["of", "to", "the"]) {
            break;
        }
        let Some(head) = PREFIX.captures(before).and_then(|c| c.name("head").or_else(|| c.name("proviso"))) else { break };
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
    ((1..=2).contains(&letters) && prev.is_some_and(|c| c.is_ascii_digit()))
        || ((1..=5).contains(&letters)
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
        let Some(m) = OF_TITLE.find(before) else { return None };
        if crate::text::has_blank_line(&before[m.start()..]) { return None; }
        (m.start(), false)
    } else if allow_direct {
        let trimmed = before.trim_end_matches([' ', '\t', '\u{a0}']);
        if trimmed.len() == before.len() || !ends_like_locator_value(trimmed) { return None; }
        (trimmed.len(), true)
    } else {
        return None;
    };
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
        if cue.as_str().starts_with(')') { return None; }
        let (pins, mut phrase) = pinpoint_group(text, base + cue.start(), base + end, false)?;
        if phrase.end != base + end { return None; }
        if direct && pins.first().is_some_and(|p| matches!(p.kind, PinpointKind::Page | PinpointKind::Paragraph | PinpointKind::Footnote)) {
            return None;
        }
        phrase.start = leading_provision_prefix(text, floor, phrase.start);
        let before_pin = text[floor..phrase.start].trim_end_matches([' ', '\t']);
        if before_pin.len() < phrase.start - floor {
            if let Some(pre) = before_pin.strip_suffix("at").or_else(|| before_pin.strip_suffix("At")) {
                if pre.trim_end_matches([' ', '\t']).ends_with([',', ';', '(', '[', '\n']) {
                    phrase.start = floor + pre.len();
                }
            }
        }
        Some((phrase, pins))
    })
}

pub(crate) fn pre_of_locator(text: &str, floor: usize, start: usize) -> Option<(Range<usize>, Vec<Pinpoint>)> {
    pre_locator(text, floor, start, false)
}

pub(crate) fn parenthesized_pinpoints(
    text: &str,
    part: &Parenthetical,
    strict_tail: bool,
    allow_leg: bool,
) -> Option<(Range<usize>, Vec<Pinpoint>, usize)> {
    let inner_start = part.span.start + 1;
    let inner_end = part.span.end.saturating_sub(1);
    let inner = text.get(inner_start..inner_end)?;
    let trimmed = inner.trim_start();
    let tail_ok = crate::text::starts_ascii_ci(trimmed, &["at ", "p ", "p.", "pp ", "pp.", "para", "§", "¶"])
        || (trimmed.starts_with('[') && !trimmed[1..].as_bytes().get(..4).is_some_and(crate::text::is_year_bytes))
        || (allow_leg
            && (crate::text::starts_ascii_ci(trimmed, &["preamble"])
                || PinpointKind::read_label(trimmed).is_some()));
    let any_ok = tail_ok || (!strict_tail && crate::text::starts_ascii_ci(trimmed, &["s ", "ss ", "sec", "art", "[", "see [", "see at "]));
    if !any_ok {
        return None;
    }
    let trimmed_start = inner_start + (inner.len() - trimmed.len());
    let saw_see = crate::text::starts_ascii_ci(trimmed, &["see "]);
    let lead = if saw_see { 3 } else if crate::text::starts_ascii_ci(trimmed, &["at "]) { 2 } else { 0 };
    let scan_start = trimmed_start + lead;
    let (pinpoints, phrase_start, end) = pinpoint_group(text, scan_start, inner_end, true)
        .map(|(pins, phrase)| (pins, if saw_see { phrase.start } else { trimmed_start }, phrase.end))
        .or_else(|| {
            let clean = scan_start + skip_ws(&text[scan_start..inner_end]);
            let (pins, end) = bracketed_paragraphs(text, clean, inner_end)?;
            Some((pins, if saw_see { clean } else { trimmed_start }, end))
        })?;
    if pinpoints.is_empty() || end + 1 < inner_end.saturating_sub(1) {
        return None;
    }
    Some((clean_pin_cite(text, phrase_start..end)?, pinpoints, part.span.end))
}

pub(crate) fn note_at_locator(text: &str, start: usize, limit: usize) -> Option<(Vec<Pinpoint>, usize)> {
    let slice = text.get(start..limit)?;
    if slice.starts_with('[') {
        return bracketed_paragraphs(text, start, limit);
    }
    if let Some((pinpoints, phrase)) = pinpoint_group(text, start, limit, false) {
        if !pinpoints.is_empty() && phrase.start == start {
            return Some((pinpoints, phrase.end));
        }
    }
    if slice.starts_with(|c: char| c.is_ascii_digit()) {
        let pins = locator_values(slice, text, start, 0, PinpointKind::Page);
        let end = pins.last()?.span.end;
        let tail = text[end..limit].trim_start_matches([' ', '\t']);
        let valid_after = tail.is_empty()
            || bare_multi_before_prose(&pins, tail)
            || tail.starts_with(['.', ',', ';', ')', ':', '(', '['])
            || ["per ", "citing ", "quoting ", "referring ", "above", "below", "at ", "see "]
                .iter()
                .any(|kw| tail.starts_with(kw));
        if valid_after {
            return Some((pins, end));
        }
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
        let (pins, end) = pinpoint_group(text, start, limit, bare_page)
            .map(|(pins, phrase)| (pins, phrase.end))
            .or_else(|| bracketed_paragraphs(text, start, limit))?;
        // "BL 80, Article 14(1) of the ICCPR": the next provision
        // explicitly names its own instrument.
        if matches!(pins.first()?.kind, PinpointKind::Article | PinpointKind::Rule | PinpointKind::Section)
            && instrument_after(text[end..].trim_start()).is_some_and(|rest| {
                crate::text::without_article(rest.trim_start()).starts_with(char::is_uppercase)
            })
        {
            return None;
        }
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
    while let Some(end) = result.read_group(text, result.end, limit, false) {
        result.end = end;
    }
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
    if first == b'@' { return at_pin_lead(trimmed).is_some(); }
    if !first.is_ascii_alphabetic() { return false; }
    let word = trimmed.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or_default();
    (bare_page && word.len() <= 8 && word.bytes().all(|b| b"ivxlcIVXLC".contains(&b)))
        || crate::text::matches_ascii_ci(word, &["at", "au", "aux", "preamble"])
        || (word.eq_ignore_ascii_case("op") && trimmed[2..].trim_start().starts_with(|c: char| c.is_ascii_digit()))
        || PinpointKind::read_label(trimmed).is_some()
}

/// Exact O(1) whitelist check for text after a citation/name that can possibly open any
/// pinpoint, parenthetical, bracketed paragraph, editorial bracket, or bracketed short form.
fn tail_cannot_start(rest: &str, bare_page: bool, oscola: bool) -> bool {
    let trimmed = rest.trim_start_matches(|c: char| javascript_whitespace(c) || matches!(c, ',' | ':'));
    let Some(&first) = trimmed.as_bytes().first() else { return true };
    if first >= 0x80 || matches!(first, b'(' | b'[' | b'@')
        || ((bare_page || oscola) && (first.is_ascii_digit() || first == b'*'))
        || trimmed.split(|c: char| !c.is_ascii_alphabetic()).next().is_some_and(|w| crate::text::matches_ascii_ci(w, &["per", "coram"]))
    {
        return false;
    }
    !locator_word_can_start(trimmed, bare_page)
}

pub(crate) fn tail(text: &str, start: usize, limit: usize, rules: TailRules) -> Tail {
    // Fast O(1) exit when no pinpoint, parenthetical, short form, or history can possibly begin here.
    if rules.inner.is_none()
        && rules.core_end.is_none_or(|ce| ce == start)
        && rules.post_citation.is_none()
    {
        let rest = text.get(start..limit).unwrap_or("");
        if rest.is_empty() || tail_cannot_start(rest, rules.bare_page, rules.oscola) {
            return Tail {
                end: start,
                ..Tail::default()
            };
        }
    }
    let mut result = Tail { end: start, ..Tail::default() };
    let push_paren = |result: &mut Tail, range: Range<usize>| {
        let (part, paren_date) = parenthetical(text, range);
        if result.paren_date.is_none() { result.paren_date = paren_date; }
        result.parentheticals.push(part);
    };
    if let Some(core) = rules.core_end.filter(|&core| core < start) {
        // An inline reference can end inside the citation token.
        result = native_tail(text, core, start);
        result.end = start;
    }
    if let Some((inner_start, inner_end)) = rules.inner {
        if let Some((pinpoints, phrase)) = pinpoint_group(text, inner_start, inner_end, false) {
            result.append_group(text, inner_start, pinpoints, phrase.end);
        }
    }
    let mut cursor = start;
    let mut bare_page = rules.bare_page;
    if rules.oscola {
        if let Some((pinpoints, end)) = bare_pages(text, cursor, limit) {
            result.append_group(text, cursor, pinpoints, end);
            cursor = end;
        }
    }
    let mut judge_pin_parens = 0usize;
    while cursor < limit {
        let bare_page_now = bare_page
            || (result.pin_cite_kind == Some(PinpointKind::Page)
                && result.pinpoints.last().is_some_and(|p| p.kind == PinpointKind::Paragraph));
        if judge_pin_parens == 0 || result.pin_cite_kind == Some(PinpointKind::Page) {
            let prev_len = result.pin_cite.as_ref().map(|p| (p.clone(), result.pinpoints.len()));
            if let Some(end) = result.read_group(text, cursor, limit, bare_page_now) {
                if judge_pin_parens > 0 {
                    // Absorb intermediate judge parentheticals (e.g. `(Kiefel CJ, Bell and Keane JJ)`) into `pin_cite`.
                    let drain_from = result.parentheticals.len().saturating_sub(judge_pin_parens);
                    result.parentheticals.drain(drain_from..);
                    judge_pin_parens = 0;
                }
                cursor = end;
                bare_page = false;
                continue;
            }
            if judge_pin_parens > 0 {
                if let Some((phrase, count)) = prev_len {
                    result.pin_cite = Some(phrase);
                    result.pinpoints.truncate(count);
                }
                break;
            }
        }
        if let Some(end) = editorial_bracket(text, cursor, limit) {
            cursor = end;
            continue;
        }
        let next_paren = citation_parenthetical(text, cursor, limit).or_else(|| {
            // Skip a newline-wrapped footnote callout (`(\n4\n)`) directly before a short-form definition (`(‘the GDPR’)`).
            let rest = text.get(cursor..limit)?;
            let trimmed = rest.trim_start_matches([' ', '\t']);
            let after_open = trimmed.strip_prefix('(')?;
            let close = after_open.find(')')?;
            let inside = &after_open[..close];
            let num = inside.trim();
            if !inside.contains('\n') || !(1..=3).contains(&num.len()) || !num.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let after_callout = cursor + (rest.len() - trimmed.len()) + 1 + close + 1;
            citation_parenthetical(text, after_callout, limit)
                .filter(|r| defined_short_form(&text[r.start + 1..r.end - 1]).is_some())
        });
        if let Some(range) = next_paren {
            // The source-specific post-citation grammar below owns any
            // explanatory extent crossing the next recognized citation.
            if range.end > limit {
                break;
            }
            cursor = range.end;
            let (part, paren_date) = parenthetical(text, range);
            if result.pinpoints.is_empty() && part.kind == crate::ParentheticalKind::Explanatory {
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
        // The label may follow a court or precede a pinpoint:
        // "429 (CA) [Appeal] at [51]". Read it once, where it occurs.
        if result.short.is_none() {
            if let Some((short, extent)) = explicit_short_form(text, cursor, limit) {
                (result.short, result.short_span) = (Some(short), Some(extent));
            }
        }
        if let Some(label) = &result.short_span {
            if cursor <= label.start && text[cursor..label.start].trim().is_empty() {
                cursor = label.end;
                bare_page = false;
                continue;
            }
        }
        if let Some(next_cursor) = skip_per_judge_before_pin(text, cursor, limit, &mut result) {
            cursor = next_cursor;
            bare_page = false;
            continue;
        }
        break;
    }
    if let Some((source, start, reach)) = rules.post_citation {
        // Full cases may span parallel citation tokens. Other source forms
        // stop at the next citation as well as the paragraph boundary.
        // A window that ends before it starts (the next citation begins first) reads nothing.
        let window = text.get(start..if source == PostCitation::Case { reach } else { reach.min(limit) }).unwrap_or_default();
        let end = window.char_indices().nth(300).map_or(window.len(), |(at, _)| at);
        let can_run = !window.is_empty()
            && !matches!(window.as_bytes()[0], b';' | b'\n' | b'\r')
            && (source != PostCitation::Case || window.as_bytes()[..end].contains(&b'('));
        if can_run {
            if let Some(captures) = POST_CITATION[source as usize].captures(&window[..end]).expect("post-citation match") {
                let group = |name| captures.name(name).map(|value| value.as_str().to_owned());
                if let Some(extra) = captures.name("extra") {
                    result.court_date = Some(CourtReading {
                        court: group("court").map(|value| value.trim().to_owned()).filter(|value| !value.is_empty()),
                        date: group("year_2"), year: group("year_3"),
                        month: group("month_3"), day: group("day"),
                    });
                    let extra_text = extra.as_str().trim_matches(crate::text::python_whitespace);
                    result.extra = (!extra_text.is_empty()).then(|| extra_text.to_owned());
                    let matched_end = start + captures.get(0).unwrap().end();
                    let mut at = start + extra.end();
                    // The source grammar has a court/date parenthetical and at
                    // most one following explanation. Reuse the shared balanced
                    // extent reader so an explanation can contain another cite.
                    for _ in 0..2 {
                        let Some(range) = citation_parenthetical(text, at, matched_end) else { break };
                        at = range.end;
                        if !result.parentheticals.iter().any(|part| part.span.start == range.start) {
                            push_paren(&mut result, range);
                        }
                    }
                    cursor = cursor.max(at);
                } else if source != PostCitation::Case {
                    result.publisher = group("publisher");
                    result.court_date = Some(CourtReading {
                        court: None, date: group("year"), year: group("year"),
                        month: group("month"), day: group("day"),
                    });
                    cursor = cursor.max(start + captures.get(0).unwrap().end());
                }
            }
        }
    }
    // A parenthetical that defines the short name the document uses for the citation
    // ("(“Century Services”)", "(the “CCAA”)", "('Sadler')", "(hereafter the Fanti case)")
    // is its explicit short form, as a bracket is.
    if result.short.is_none() {
        if let Some((short, span)) = result.parentheticals.iter().find_map(|part| {
            defined_short_form(&part.content).map(|short| (short.to_owned(), part.span.clone()))
        }) {
            result.short = Some(short);
            result.short_span = Some(span);
        }
    }
    // Explanatory is also the fallback for unclassified parentheticals.
    // Only exclude recognized prose, keeping its metadata and any earlier
    // court, date, locator or defined name in the citation.
    for part in result.parentheticals.iter().rev() {
        if part.span.end != cursor
            || part.kind != ParentheticalKind::Explanatory
            || part.span.start < start
            || result.short_span.as_ref().is_some_and(|s| s.end == cursor)
            || !EXPLANATION.is_match(&part.content)
        {
            break;
        }
        cursor = start + text[start..part.span.start]
            .trim_end_matches(|ch: char| javascript_whitespace(ch) || ch == ',').len();
    }
    result.end = cursor.max(result.end);
    result
}

/// Normalized relation of a history phrase.
fn relation(phrase: &str) -> &'static str {
    let trimmed = phrase.trim();
    let first = trimmed.split_whitespace().next().unwrap_or_default();
    let last = trimmed.split_whitespace().next_back().unwrap_or_default();
    if crate::text::starts_ascii_ci(trimmed, &["leave", "autorisation"]) {
        return if crate::text::matches_ascii_ci(last, &["granted", "allowed"]) || last == "accordée" { "leave_granted" } else { "leave_refused" };
    }
    if crate::text::starts_ascii_ci(trimmed, &["appeal"]) {
        return [("allowed", "appeal_allowed"), ("quashed", "appeal_quashed"), ("abandoned", "appeal_abandoned")]
            .into_iter().find_map(|(w, r)| last.eq_ignore_ascii_case(w).then_some(r)).unwrap_or("appeal_dismissed");
    }
    if crate::text::starts_ascii_ci(trimmed, &["cert", "writ of cert"]) {
        return [("granted", "cert_granted"), ("dismissed", "cert_dismissed")]
            .into_iter().find_map(|(w, r)| last.eq_ignore_ascii_case(w).then_some(r)).unwrap_or("cert_denied");
    }
    if crate::text::starts_ascii_ci(trimmed, &["reh"]) {
        return if last.eq_ignore_ascii_case("granted") { "rehearing_granted" } else { "rehearing_denied" };
    }
    for (prefixes, result) in [
        (&["on appeal"][..], "on_appeal"),
        (&["set aside", "quashed", "overturned"][..], "reversed"),
        (&["upheld"][..], "affirmed"),
        (&["disapproved"][..], "disapproved"),
    ] {
        if crate::text::starts_ascii_ci(trimmed, prefixes) { return result; }
    }
    let ing = first.as_bytes().last().is_some_and(|b| matches!(b, b'g' | b'G'));
    for &(prefix, active, passive) in &[
        ("vacat", "vacating", "vacated"), ("remand", "remanding", "remanded"),
        ("abrogat", "abrogating", "abrogated"), ("supersed", "superseding", "superseded"),
    ] {
        if crate::text::starts_ascii_ci(first, &[prefix]) { return if ing { active } else { passive }; }
    }
    match first.as_bytes().first().map(u8::to_ascii_lowercase) {
        Some(b'a') => if ing { "affirming" } else { "affirmed" },
        Some(b'c') => "affirmed",
        Some(b'r') => if ing { "reversing" } else { "reversed" },
        Some(b'i') => "reversed",
        Some(b'v') => if ing { "varying" } else { "varied" },
        Some(b'm') => "varied",
        Some(b'o') => if ing { "overruling" } else { "overruled" },
        _ => "related",
    }
}

/// The history phrase at the start of the gap after `citation`, and whether
/// the gap holds nothing else before `next_start`.
fn history(text: &str, from: usize, to: usize) -> Option<(History, bool)> {
    let whole = &text[from..to];
    if whole.is_empty() {
        return None;
    }
    let reaches = |gap: &str, end: usize| gap[end..]
        .trim_matches(|character: char| javascript_whitespace(character) || matches!(character, ',' | ':' | '(')).is_empty();
    let head_end = crate::text::window_end(whole, 0, 160);
    // A phrase may also follow the citation's pinpoint, a book tab or an opening parenthesis, as
    // long as it introduces the next citation: "…at para 32, BOA TAB 8, aff'd in 2010 ABCA 191",
    // "…at para 42 (leave to appeal to MBCA ref'd, 2009 MBCA 110)".
    let from = if HISTORY.find(&whole[..head_end]).is_some() {
        from
    } else {
        // Because `reaches` requires the history phrase to reach `to`, only delimiters in the
        // trailing 160 bytes before `to` can possibly match.
        let tail_start = crate::text::window_start(whole, whole.len(), 160);
        let tail = &whole[tail_start..];
        from + tail_start
            + tail
                .char_indices()
                .filter(|&(_, character)| character == ',' || character == '(' || character == ';')
                .map(|(at, character)| at + character.len_utf8())
                .find(|&at| {
                    let sub = &tail[at..];
                    sub.trim_start_matches([' ', '\t'])
                        .as_bytes()
                        .first()
                        .is_some_and(u8::is_ascii_alphabetic)
                        && HISTORY
                            .find(sub)
                            .is_some_and(|matched| reaches(sub, matched.end()))
                })?
    };
    let gap = &text[from..to];
    let cap_end = crate::text::window_end(gap, 0, 160);
    let captures = HISTORY.captures(&gap[..cap_end])?;
    let matched = captures.get(0)?;
    let phrase = captures.name("relation")?;
    let end = captures
        .name("court")
        .map(|court| court.end() + 1)
        .or_else(|| captures.name("qualifier").map(|qualifier| qualifier.end()))
        .unwrap_or(phrase.end());
    let reaches_next = reaches(gap, matched.end());
    Some((
        History {
            relation: relation(phrase.as_str()).to_owned(),
            span: span(text, from + phrase.start()..from + end.min(gap.len())),
            target: None,
        },
        reaches_next,
    ))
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
    let versus = crate::find::CASE_VERSUS.find_all(style).filter(|m| {
        m.start() > 0 && style[m.end()..].chars().next().is_some_and(|c| c.is_uppercase() || c.is_numeric())
    }).last()?;
    let (plaintiff, defendant) = (trim(&style[..versus.start()]), trim(&style[versus.end()..]));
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

/// Dates and history links. Registry court selection is owned by classification.
pub fn attach(text: &str, citations: &mut [Citation]) {
    for citation in citations.iter_mut() {
        let need_year = citation.fields.year.is_none();
        let need_md = citation.fields.month.is_none() || citation.fields.day.is_none();
        if need_year
            || (need_md
                && citation.parentheticals.iter().any(|p| {
                    matches!(p.kind, ParentheticalKind::Court | ParentheticalKind::Date)
                        && p.content.bytes().any(|b| b.is_ascii_alphabetic())
                        && p.content.bytes().any(|b| b.is_ascii_digit())
                }))
        {
            if let Some(date) = parenthetical_date(citation) {
                citation.fields.year = citation.fields.year.take().or(date.year);
                citation.fields.month = citation.fields.month.take().or(date.month);
                citation.fields.day = citation.fields.day.take().or(date.day);
            }
        }
        if citation.authority.is_legislation() {
            if let Some(publication) = citation.parentheticals.iter().find_map(|parenthetical|
                LAW_PUBLICATION.captures(&parenthetical.content)) {
                for (name, field) in [("publisher", &mut citation.fields.publisher),
                    ("month", &mut citation.fields.month), ("day", &mut citation.fields.day),
                    ("year", &mut citation.fields.year)] {
                    if field.is_none() { *field = publication.name(name).map(|value| value.as_str().to_owned()); }
                }
            }
        }
    }
    for index in 0..citations.len() {
        // History follows any explanation even when it is outside full_span.
        let citation = &citations[index];
        let from = citation.parentheticals.last().map_or(citation.full_span.end, |part| {
            citation.full_span.end.max(part.span.end)
        });
        let (to, next) = match citations.get(index + 1) {
            Some(next) => (
                next.signal.as_ref().map_or(next.full_span.start, |signal| signal.start),
                Some(next.index),
            ),
            None => (text.len(), None),
        };
        if from > to {
            continue;
        }
        if let Some((mut entry, reaches_next)) = history(text, from, to) {
            if reaches_next {
                entry.target = next;
            }
            citations[index].history.push(entry);
        }
    }
    // A short form bracketed after a decision's subsequent history is the decision's ("2023 SCC 14, rev'g 2021 BCCA 222
    // [Hansman]"), unless it names a word of the history's citation ("2019 QCCA 123 [Hak QCCA]"); the history's citation
    // then ends before it. Taken from the last citation back, a chain of history hands it to the decision that heads it.
    let shares_word = |a: &str, b: &str| a.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 2).any(|aw| {
        b.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 2)
            .any(|w| if aw.is_ascii() && w.is_ascii() { aw.eq_ignore_ascii_case(w) } else { aw.to_lowercase() == w.to_lowercase() })
    });
    for position in (0..citations.len()).rev() {
        let Some(short) = citations[position].explicit_short_name.as_deref() else { continue };
        let index = citations[position].index;
        let Some(principal) = citations.iter().position(|other| other.history.iter().any(|item| item.target == Some(index)))
            else { continue };
        if citations[principal].explicit_short_name.is_some() || shares_word(short, &citations[position].span.text) {
            continue;
        }
        let full = &citations[position].full_span;
        let before = full.text.rfind('[').map(|bracket|
            full.start..full.start + full.text[..bracket].trim_end_matches(javascript_whitespace).len());
        if let Some(before) = before { citations[position].full_span = span(text, before); }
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

/// Build this module's lazily built statics now ([`crate::warm`]).
pub(crate) fn warm() {
    warm_grammars();
    crate::warm_statics!(COURT_DATE, PROVISION_CUE, OF_TITLE);
}

/// Skip an inline judicial attribution (`", per Atkin LJ "`, `" per Barwick CJ, "`) only when
/// a valid pinpoint immediately follows on the same line.
fn skip_per_judge_before_pin(text: &str, cursor: usize, limit: usize, result: &mut Tail) -> Option<usize> {
    let per_judge = crate::text::re_static!(
        r"^(?P<judge>(?:,[ \t]*|[ \t]+)(?:per|coram)[ \t]+(?:the[ \t]+)?[A-Z][\p{L}'’.-]+(?:(?:[ \t]*,[ \t]+|[ \t]+)(?:of|the|in|and|&|[A-Z][\p{L}'’.-]*)){0,6})(?:[ \t]*,|[ \t]+(?:at\b|pp?\.|pages?\b|paras?\.|\[))"
    );
    let cap = crate::text::line_window_end(text, cursor, 96).min(limit);
    let after_per = cursor + per_judge.captures(text.get(cursor..cap)?)?.name("judge")?.end();
    let has_page = result.pin_cite_kind == Some(PinpointKind::Page);
    if after_per >= limit || (result.pin_cite.is_some() && !has_page) { return None; }
    let clean_after = if has_page { after_per } else {
        after_per + text[after_per..limit].len() - text[after_per..limit].trim_start_matches(|c: char| c == ',' || c.is_whitespace()).len()
    };
    if clean_after >= limit { return None; }
    let prev_phrase = has_page.then(|| result.pin_cite.as_ref().map(|p| p.start)).flatten();
    let end = result.read_group(text, clean_after, limit, has_page)?;
    if let (Some(ps), Some(phrase)) = (prev_phrase, &mut result.pin_cite) {
        *phrase = span(text, ps..end);
    }
    Some(end)
}
