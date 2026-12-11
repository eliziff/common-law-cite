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
use std::ops::Range;
use std::sync::LazyLock;

use crate::prefilter::{backtracking, linear};

/// Each phrase matched only where the text it is given begins ([`pinpoint_phrase`]).
static PINPOINT_PHRASES: LazyLock<[(PinpointKind, CompiledEcmascriptGrammar); 3]> = LazyLock::new(|| [
    (PinpointKind::Paragraph, anchored("pinpoint.para.toa")),
    (PinpointKind::Section, anchored("pinpoint.section.toa")),
    (PinpointKind::Page, anchored("pinpoint.page.toa")),
]);

fn anchored(id: &str) -> CompiledEcmascriptGrammar {
    legal_grammar::compile_ecmascript_table_entry_anchored(id).unwrap_or_else(|error| panic!("{error}"))
}

/// The first eligible pinpoint group, with its original tie ordering: each phrase's first match after the citation,
/// where only commas, spaces and "at" come before it (`pinpoint.bridge`). A phrase opens on a word (`\b` and its
/// keyword), so such a match starts at the first word after the commas and spaces, or at the word after "at": each
/// phrase is read there alone, never searched for through the text after.
fn pinpoint_phrase(text: &str, start: usize, limit: usize) -> Option<(PinpointKind, crate::Span)> {
    let cap = crate::text::window_end(text, start, 128).min(limit);
    let tail = &text[start..cap];
    let first = tail.len() - tail.trim_start_matches(|character: char| character.is_whitespace() || character == ',').len();
    if !locator_word_can_start(&tail[first..], false) {
        return None;
    }
    let after_at = tail[first..].get(..2).filter(|word| word.eq_ignore_ascii_case("at"))
        .map(|_| first + 2).filter(|&at| tail[at..].starts_with(char::is_whitespace))
        .map(|at| tail.len() - tail[at..].trim_start().len());
    let (kind, _, end) = PINPOINT_PHRASES.iter().filter_map(|(kind, pattern)| [Some(first), after_at].into_iter().flatten()
        .find_map(|at| pattern.find(&tail[at..]).map(|matched| (*kind, at, at + matched.end()))))
        .min_by_key(|&(_, from, _)| from)?;
    Some((kind, clean_pin_cite(text, start..start + end)?))
}

/// Eyecite helpers.clean_pin_cite, retaining the cleaned text's source offsets.
pub(crate) fn clean_pin_cite(text: &str, range: Range<usize>) -> Option<crate::Span> {
    let raw = &text[range.clone()];
    let trimmed = raw.trim_matches([',', ' ']);
    let start = range.start + raw.len() - raw.trim_start_matches([',', ' ']).len();
    (!trimmed.is_empty()).then(|| span(text, start..start + trimmed.len()))
}
static SHORT_FORM_SUFFIX: LazyLock<CompiledEcmascriptGrammar> =
    LazyLock::new(|| linear("shortform.splitter"));
static DEFINED_TERM: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| linear("attach.defined-term"));
static SOURCE: LazyLock<CompiledEcmascriptGrammar> =
    LazyLock::new(|| linear("parenthetical.source"));
static REMARK: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| linear("parenthetical.remark"));
static RECORD: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| linear("parenthetical.record"));
static COURT: LazyLock<CompiledGrammar> = LazyLock::new(|| backtracking("parenthetical.court"));
static LAW_PUBLICATION: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| linear("parenthetical.law"));
static POST_CITATION: LazyLock<[CompiledGrammar; 3]> = LazyLock::new(|| {
    ["parenthetical.us.post-full", "parenthetical.us.post-law",
        "parenthetical.us.post-journal"].map(|id|
        legal_grammar::compile_python_table_entry(id).expect("pinned post-citation grammar"))
});
static HISTORY: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| linear("ref.history"));
static BRACKETED_PARAGRAPH: LazyLock<CompiledEcmascriptGrammar> =
    LazyLock::new(|| linear("pinpoint.bracketed-paragraph"));
static EDITORIAL: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| linear("bracket.editorial"));

/// The end of an editorial bracket that closes a citation ("[unpublished]", "[emphasis added]").
fn editorial_bracket(text: &str, start: usize, limit: usize) -> Option<usize> {
    let rest = &text[start..limit];
    let open = rest.len() - rest.trim_start().len();
    let body = rest[open..].strip_prefix('[')?;
    let close = body.find(']')?;
    is_editorial(body[..close].trim_start()).then_some(start + open + close + 2)
}

pub(crate) fn is_editorial(text: &str) -> bool {
    EDITORIAL.is_match(text)
}

pub(crate) fn is_date_bracket(text: &str) -> bool {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.len() > 4 {
        return false;
    }
    let has_year = words.iter().any(|word| {
        let w = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        w.len() == 4
            && w.bytes().all(|b| b.is_ascii_digit())
            && matches!(&w.as_bytes()[..2], b"16" | b"17" | b"18" | b"19" | b"20")
    });
    let has_day = words.iter().any(|word| {
        let w = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        (1..=2).contains(&w.len()) && w.bytes().all(|b| b.is_ascii_digit())
    });
    let has_month = words.iter().any(|word| {
        let lower = word
            .trim_matches(|c: char| !c.is_alphabetic())
            .to_lowercase();
        matches!(
            lower.as_str(),
            "january"
                | "jan"
                | "february"
                | "feb"
                | "march"
                | "mar"
                | "april"
                | "apr"
                | "may"
                | "june"
                | "jun"
                | "july"
                | "jul"
                | "august"
                | "aug"
                | "september"
                | "sep"
                | "sept"
                | "october"
                | "oct"
                | "november"
                | "nov"
                | "december"
                | "dec"
                | "janvier"
                | "févr"
                | "février"
                | "fevrier"
                | "mars"
                | "avril"
                | "mai"
                | "juin"
                | "juillet"
                | "août"
                | "aout"
                | "septembre"
                | "octobre"
                | "novembre"
                | "décembre"
                | "decembre"
        )
    });
    has_year && has_day && has_month
}

pub(crate) fn explicit_short_form_label(text: &str) -> Option<&str> {
    SHORT_FORM_SUFFIX.captures(text)?.name("short").map(|matched| matched.as_str().trim())
}

pub(crate) fn defined_short_form(text: &str) -> Option<&str> {
    let captures = DEFINED_TERM.captures(text.trim())?;
    ["short", "single_short", "bare_short", "unquoted_short"]
        .into_iter()
        .find_map(|name| captures.name(name))
        .map(|matched| matched.as_str().trim())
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
    /// Eyecite pinpoints preceding the citation token.
    pub inner: Option<(usize, usize)>,
}

/// The pinpoints, parentheticals and bracketed short form after a core.
#[derive(Default)]
pub(crate) struct Tail {
    pub extra: Option<String>,
    pub publisher: Option<String>,
    pub court_date: Option<CourtReading>,
    pub pinpoints: Vec<Pinpoint>,
    pub pin_cite: Option<crate::Span>,
    pub pin_cite_kind: Option<PinpointKind>,
    pub parentheticals: Vec<Parenthetical>,
    pub short: Option<String>,
    pub short_span: Option<crate::Span>,
    pub end: usize,
}

fn pinpoint_kind(keyword: Option<&str>) -> PinpointKind {
    let Some(keyword) = keyword else {
        return PinpointKind::Page;
    };
    let word = keyword.trim_end_matches('.').to_lowercase();
    match word.as_str() {
        "¶" | "¶¶" | "para" | "paras" | "paragraph" | "paragraphs" | "par" | "pars" => {
            PinpointKind::Paragraph
        }
        "p" | "pp" | "page" | "pages" => PinpointKind::Page,
        "sub" | "subs" | "subsection" | "subsections" => PinpointKind::Subsection,
        "art" | "arts" | "article" | "articles" => PinpointKind::Article,
        "r" | "rr" | "rule" | "rules" => PinpointKind::Rule,
        "n" | "nn" | "note" | "notes" | "fn" | "fns" | "footnote" | "footnotes" => {
            PinpointKind::Footnote
        }
        "cl" | "cls" | "clause" | "clauses" => PinpointKind::Clause,
        _ if word.starts_with("sch") || word.starts_with("annexe") => PinpointKind::Schedule,
        _ => PinpointKind::Section,
    }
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

/// Match optional `[\s,]*(?:(at|au|aux|à\s+la|à)\s+|à\s+l['’])?`, returning `(end, led, has_comma)`.
fn parse_locator_lead(s: &str) -> (usize, bool, bool) {
    let mut pos = 0usize;
    let mut has_comma = false;
    for (at, ch) in s.char_indices() {
        if ch == ',' {
            has_comma = true;
        } else if !ch.is_whitespace() {
            pos = at;
            break;
        }
        pos = at + ch.len_utf8();
    }
    let rest = &s[pos..];
    for word in ["aux", "au", "at"] {
        if let Some(after) = rest.strip_prefix(word) {
            let ws = after.len() - after.trim_start_matches(char::is_whitespace).len();
            if ws > 0 {
                return (pos + word.len() + ws, true, has_comma);
            }
        }
    }
    if let Some(after_a) = rest.strip_prefix('à') {
        let ws1 = after_a.len() - after_a.trim_start_matches(char::is_whitespace).len();
        if ws1 > 0 {
            let after_ws1 = &after_a[ws1..];
            if let Some(after_la) = after_ws1.strip_prefix("la") {
                let ws2 = after_la.len() - after_la.trim_start_matches(char::is_whitespace).len();
                if ws2 > 0 {
                    return (pos + 'à'.len_utf8() + ws1 + 2 + ws2, true, has_comma);
                }
            }
            if let Some(after_l) = after_ws1.strip_prefix("l'").or_else(|| after_ws1.strip_prefix("l\u{2019}")) {
                return (pos + rest.len() - after_l.len(), true, has_comma);
            }
            return (pos + 'à'.len_utf8() + ws1, true, has_comma);
        }
    }
    (pos, false, has_comma)
}

/// Match `pinpoint.locator`'s keyword alternation at the start of `s`.
fn parse_locator_keyword(s: &str) -> Option<&str> {
    let b = s.as_bytes();
    let &first = b.first()?;
    if !first.is_ascii() {
        for sym in ["¶¶", "¶", "§§", "§"] {
            if s.starts_with(sym) {
                return Some(&s[..sym.len()]);
            }
        }
        return None;
    }
    let tail = &s[1..];
    let match_any = |pats: &[&str]| -> Option<usize> {
        pats.iter().find(|&&p| tail.starts_with(p)).map(|p| 1 + p.len())
    };
    let len = match first {
        b'P' | b'p' => {
            if let Some(n) = match_any(&["aragraphs", "aragraph", "aras.", "aras", "ara.", "ara"]) {
                n
            } else if b.get(1).is_some_and(|c| matches!(c, b'A' | b'a'))
                && b.get(2).is_some_and(|c| matches!(c, b'R' | b'r'))
            {
                let mut k = 3;
                if b.get(k).is_some_and(|c| matches!(c, b'S' | b's')) { k += 1; }
                if b.get(k) == Some(&b'.') { k += 1; }
                k
            } else {
                match_any(&["ages", "age", "p.", "p", "."]).unwrap_or(1)
            }
        }
        b'S' | b's' => {
            if let Some(n) = match_any(&[
                "ubsections", "ubsection", "ubs.", "ubs", "ub.", "ub",
                "ections", "ection", "ecs.", "ecs", "ec.", "ec",
            ]) {
                n
            } else if let Some(after_ch) = tail.strip_prefix("ch") {
                let mut k = 3;
                if after_ch.starts_with("edule") { k += 5; }
                else if after_ch.starts_with("ed") { k += 2; }
                if b.get(k) == Some(&b's') { k += 1; }
                if b.get(k) == Some(&b'.') { k += 1; }
                k
            } else {
                match_any(&["s.", "s", "."]).unwrap_or(1)
            }
        }
        b'A' | b'a' => match_any(&["rticles", "rticle", "rts.", "rts", "rt.", "rt", "nnexes", "nnexe"])?,
        b'R' | b'r' => match_any(&["ules", "ule", "r.", "r", "."]).unwrap_or(1),
        b'F' | b'f' => match_any(&["ootnotes", "ootnote", "ns.", "ns", "n.", "n"])?,
        b'N' | b'n' => match_any(&["otes", "ote", "n.", "n", "."]).unwrap_or(1),
        b'C' | b'c' => match_any(&["lauses", "lause", "ls.", "ls", "l.", "l"])?,
        _ => return None,
    };
    Some(&s[..len])
}

/// Match `(?:\([A-Za-z0-9.]{1,5}\))+` at start of `s`, returning consumed bytes.
fn parse_paren_subs(s: &str) -> usize {
    let b = s.as_bytes();
    let mut pos = 0usize;
    while b.get(pos) == Some(&b'(') {
        let mut inner = 0usize;
        while inner < 5 {
            let Some(&ch) = b.get(pos + 1 + inner) else { break };
            if ch.is_ascii_alphanumeric() || ch == b'.' {
                inner += 1;
            } else {
                break;
            }
        }
        if inner >= 1 && b.get(pos + 1 + inner) == Some(&b')') {
            pos += 2 + inner;
        } else {
            break;
        }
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

/// Match one pinpoint value atom (digit-led or Roman page numeral).
fn parse_locator_atom(s: &str) -> Option<(usize, bool)> {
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
        if b.get(pos).is_some_and(u8::is_ascii_lowercase)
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
        pos += parse_paren_subs(&s[pos..]);
        return Some((pos, false));
    }
    parse_roman_page(s).map(|len| (len, true))
}

#[inline]
fn skip_ws(s: &str) -> usize {
    s.len() - s.trim_start_matches(char::is_whitespace).len()
}

fn match_range_sep(s: &str) -> Option<usize> {
    if let Some(c) = s.chars().next().filter(|c| matches!(c, '-' | '–' | '—')) {
        return Some(c.len_utf8());
    }
    if s.starts_with("to") {
        return Some(2);
    }
    s.starts_with('à').then_some('à'.len_utf8())
}

fn match_list_sep(s: &str) -> Option<usize> {
    if let Some(after_comma) = s.strip_prefix(',') {
        let ws = skip_ws(after_comma);
        let rest = &after_comma[ws..];
        let conj = ["and", "&", "et"].into_iter().find(|w| rest.starts_with(w)).map_or(0, str::len);
        return Some(1 + ws + conj);
    }
    ["and", "&", "et"].into_iter().find(|w| s.starts_with(w)).map(str::len)
}

/// One keyword-led pinpoint group at `start`: `at paras 62-64 and 70`,
/// `, s 7(2)`, `au para 23`, `at 553, 559`.
pub(crate) fn pinpoint_group(
    text: &str,
    start: usize,
    limit: usize,
    bare_page: bool,
) -> Option<(Vec<Pinpoint>, crate::Span)> {
    let cap = crate::text::window_end(text, start, 256).min(limit);
    let slice = &text[start..cap];
    let trimmed = slice.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ':'));
    if !locator_word_can_start(trimmed, bare_page) {
        return None;
    }
    let (lead_end, led, has_comma) = parse_locator_lead(slice);
    let mut cursor = lead_end;
    let mut keyword = parse_locator_keyword(&slice[cursor..]);
    if let Some(kw) = keyword {
        cursor += kw.len();
    }
    cursor += skip_ws(&slice[cursor..]);
    if keyword.is_some() && parse_locator_atom(&slice[cursor..]).is_none() {
        keyword = None;
        cursor = lead_end + skip_ws(&slice[lead_end..]);
    }
    if keyword.is_none() && !led && !(bare_page && has_comma) {
        return None;
    }
    let kind = pinpoint_kind(keyword);
    let mut pinpoints = Vec::new();
    loop {
        let item_start = cursor;
        let Some((first_len, first_roman)) = parse_locator_atom(&slice[cursor..]) else {
            break;
        };
        if first_roman && kind != PinpointKind::Page {
            break;
        }
        let first = slice[cursor..cursor + first_len].to_owned();
        cursor += first_len;
        let save_after_first = cursor;
        cursor += skip_ws(&slice[cursor..]);
        let mut last = None;
        if let Some(rsep) = match_range_sep(&slice[cursor..]) {
            cursor += rsep;
            cursor += skip_ws(&slice[cursor..]);
            let last_start = cursor;
            if let Some((last_len, _)) = parse_locator_atom(&slice[cursor..]) {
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
        let ff_ws = slice[cursor..].chars().next().filter(|c| c.is_whitespace()).map_or(0, char::len_utf8);
        if slice[cursor + ff_ws..].starts_with("ff")
            && !slice[cursor + ff_ws + 2..].chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        {
            cursor = cursor + ff_ws + 2;
        }
        pinpoints.push(Pinpoint {
            kind,
            span: span(text, start + item_start..start + cursor),
            first,
            last,
        });
        let sep_ws = skip_ws(&slice[cursor..]);
        let Some(sep_len) = match_list_sep(&slice[cursor + sep_ws..]) else {
            break;
        };
        cursor += sep_ws + sep_len;
        cursor += skip_ws(&slice[cursor..]);
    }
    let end = pinpoints.last()?.span.end;
    if keyword.is_none() && !led
        && text[end..limit].trim_start().starts_with(char::is_alphabetic)
    {
        return None;
    }
    Some((pinpoints, clean_pin_cite(text, start..end)?))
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
        if offset > MAX_PARENTHETICAL || character == '\n' {
            return None;
        }
        match character {
            value if value == opening => depth += 1,
            value if value == closing => {
                depth -= 1;
                if depth == 0 {
                    if opening == '[' {
                        let reading = read_court(&text[open + 1..open + offset])?;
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
    parenthetical_at(text, start, limit).filter(|range| !REMARK.is_match(text[range.start + 1..range.end - 1].trim()))
}

/// The court a parenthetical names, with its date.
pub(crate) struct CourtReading {
    pub court: Option<String>,
    pub date: Option<String>,
    pub year: Option<String>,
    pub month: Option<String>,
    pub day: Option<String>,
}

pub(crate) fn read_court(content: &str) -> Option<CourtReading> {
    let captures = COURT.captures(content.trim()).ok()??;
    let court = captures.name("court").map(|value| value.as_str().trim().to_owned());
    let date = captures.name("date").map(|value| value.as_str().to_owned());
    let year = captures.name("year").map(|value| value.as_str().to_owned());
    let month = captures.name("month").map(|value| value.as_str().to_owned());
    let day = captures.name("day").or_else(|| captures.name("day_before")).map(|value| value.as_str().to_owned());
    (court.as_deref().is_some_and(|court| !court.is_empty()) || date.is_some())
        .then_some(CourtReading { court, date, year, month, day })
}

fn parenthetical(text: &str, range: Range<usize>) -> Parenthetical {
    let content = text[range.start + 1..range.end - 1].trim().to_owned();
    let kind = if SOURCE.is_match(&content) {
        ParentheticalKind::Source
    } else if RECORD.is_match(&content) {
        ParentheticalKind::Record
    } else if !content.is_empty() && content.bytes().all(|byte| byte.is_ascii_digit()) {
        // A bare numbered subdivision after a pinpoint is not a court; a bare year is the decision's date.
        match read_court(&content) {
            Some(reading) if reading.year.is_some() => {
                if reading.court.is_some() { ParentheticalKind::Court } else { ParentheticalKind::Date }
            }
            _ => ParentheticalKind::Explanatory,
        }
    } else if let Some(reading) = read_court(&content) {
        if reading.court.is_some() {
            ParentheticalKind::Court
        } else {
            ParentheticalKind::Date
        }
    } else {
        ParentheticalKind::Explanatory
    };
    Parenthetical {
        kind,
        span: span(text, range),
        content,
    }
}

/// `[Hansman]` right after the pinpoints. The sentence period after the
/// bracket ends the sentence, not the citation.
fn explicit_short_form(text: &str, start: usize, limit: usize) -> Option<(String, usize)> {
    let tail = &text[start..limit];
    let end = tail.find(']')? + 1;
    let captures = SHORT_FORM_SUFFIX.captures(&tail[..end])?;
    if captures.get(0).unwrap().start() != 0 {
        return None;
    }
    let short = captures.name("short").unwrap().as_str().trim();
    if short.chars().all(|character| character.is_ascii_digit())
        || is_date_bracket(short)
        || EDITORIAL.is_match(short)
    {
        return None;
    }
    // A book's tab ("[TAB 2]", "[BOA TAB 1]", "[Monitor's BOA, Tab 16]") says where the authority
    // is filed; it names nothing.
    let words = short.split(|character: char| !character.is_alphanumeric()).collect::<Vec<_>>();
    if words.windows(2).any(|pair| pair[0].eq_ignore_ascii_case("tab") && pair[1].chars().next().is_some_and(|c| c.is_ascii_digit())) {
        return None;
    }
    Some((short.to_owned(), start + end))
}

/// OSCOLA's page pinpoint after `(n 4)`: a bare number (`Jordan (n 4) 353`).
fn oscola_page(text: &str, start: usize, limit: usize) -> Option<(Pinpoint, usize)> {
    let rest = &text[start..limit];
    let body = rest.trim_start_matches([' ', '\u{a0}']);
    let at = start + rest.len() - body.len();
    let digits = body.bytes().take_while(u8::is_ascii_digit).count();
    if at == start || digits == 0 || body[digits..].chars().next().is_some_and(char::is_alphanumeric) {
        return None;
    }
    Some((
        Pinpoint {
            kind: PinpointKind::Page,
            span: span(text, at..at + digits),
            first: body[..digits].to_owned(),
            last: None,
        },
        at + digits,
    ))
}

/// `at [87]`, `[87]-[90]`: the bracketed paragraph of UK, Australian and New
/// Zealand judgments.
fn bracketed_paragraph(text: &str, start: usize, limit: usize) -> Option<(Pinpoint, usize)> {
    let cap = crate::text::window_end(text, start, 64).min(limit);
    let slice = &text[start..cap];
    if !slice.as_bytes()[..slice.len().min(16)].contains(&b'[') {
        return None;
    }
    let captures = BRACKETED_PARAGRAPH.captures(slice)?;
    let whole = captures.get(0)?;
    let first = captures.name("first")?;
    Some((
        Pinpoint {
            kind: PinpointKind::Paragraph,
            span: span(text, start + first.start() - 1..start + whole.end()),
            first: first.as_str().to_owned(),
            last: captures.name("last").map(|last| last.as_str().to_owned()),
        },
        start + whole.end(),
    ))
}

/// Whether only the first citation's pinpoints and commas separate two
/// citation cores (`410 U.S. 113, 153, 93 S. Ct. 705`), which is how
/// parallel citations are joined.
pub(crate) fn parallel_gap(text: &str, start: usize, end: usize) -> bool {
    let mut cursor = start;
    while let Some(next) = pinpoint_group(text, cursor, end, true).map(|(_, phrase)| phrase.end)
        .or_else(|| bracketed_paragraph(text, cursor, end).map(|(_, next)| next))
        .filter(|next| *next > cursor) {
        cursor = next;
    }
    text[cursor..end].chars().all(|character| character == ',' || javascript_whitespace(character))
}

/// The native pinpoint and explicit-short-form extent, shared by both views.
pub(crate) fn native_tail(text: &str, start: usize, limit: usize) -> Tail {
    let mut result = Tail {
        end: start,
        ..Tail::default()
    };
    if let Some((kind, phrase)) = pinpoint_phrase(text, start, limit) {
        result.pin_cite = Some(phrase);
        result.pin_cite_kind = Some(kind);
    }
    let local_end = result.pin_cite.as_ref().map_or(start, |pin| pin.end);
    if let Some((short, end)) = explicit_short_form(text, local_end, limit) {
        result.short = Some(short);
        result.short_span = Some(span(text, local_end..end));
    }
    result.end = result.short_span.as_ref().map_or(local_end, |short| short.end);
    result
}

/// Walk pinpoints and parentheticals after the native extent. An explanatory
/// parenthetical can contain another citation and end beyond `limit`.
/// Exact O(1) whitelist check for whether `trimmed` (already stripped of leading whitespace, `,`, `:`)
/// can possibly open a `pinpoint.locator` or `pinpoint.*.toa` match.
#[inline]
fn locator_word_can_start(trimmed: &str, bare_page: bool) -> bool {
    let Some(&first) = trimmed.as_bytes().first() else {
        return false;
    };
    if first >= 0x80 {
        return true;
    }
    if bare_page && (first.is_ascii_digit() || first == b'*') {
        return true;
    }
    if !first.is_ascii_alphabetic() {
        return false;
    }
    let word_end = trimmed
        .bytes()
        .position(|b| !b.is_ascii_alphabetic())
        .unwrap_or(trimmed.len());
    let w = &trimmed[..word_end];
    if bare_page && w.len() <= 8 && w.bytes().all(|b| b"ivxlcIVXLC".contains(&b)) {
        return true;
    }
    w.eq_ignore_ascii_case("at")
        || w.eq_ignore_ascii_case("au")
        || w.eq_ignore_ascii_case("aux")
        || w.eq_ignore_ascii_case("p")
        || w.eq_ignore_ascii_case("pp")
        || w.eq_ignore_ascii_case("page")
        || w.eq_ignore_ascii_case("pages")
        || w.eq_ignore_ascii_case("para")
        || w.eq_ignore_ascii_case("paras")
        || w.eq_ignore_ascii_case("paragraph")
        || w.eq_ignore_ascii_case("paragraphs")
        || w.eq_ignore_ascii_case("par")
        || w.eq_ignore_ascii_case("pars")
        || w.eq_ignore_ascii_case("s")
        || w.eq_ignore_ascii_case("ss")
        || w.eq_ignore_ascii_case("sec")
        || w.eq_ignore_ascii_case("secs")
        || w.eq_ignore_ascii_case("section")
        || w.eq_ignore_ascii_case("sections")
        || w.eq_ignore_ascii_case("sub")
        || w.eq_ignore_ascii_case("subs")
        || w.eq_ignore_ascii_case("subsection")
        || w.eq_ignore_ascii_case("subsections")
        || w.eq_ignore_ascii_case("art")
        || w.eq_ignore_ascii_case("arts")
        || w.eq_ignore_ascii_case("article")
        || w.eq_ignore_ascii_case("articles")
        || w.eq_ignore_ascii_case("r")
        || w.eq_ignore_ascii_case("rr")
        || w.eq_ignore_ascii_case("rule")
        || w.eq_ignore_ascii_case("rules")
        || w.eq_ignore_ascii_case("sch")
        || w.eq_ignore_ascii_case("sched")
        || w.eq_ignore_ascii_case("schedule")
        || w.eq_ignore_ascii_case("schedules")
        || w.eq_ignore_ascii_case("annex")
        || w.eq_ignore_ascii_case("annexes")
        || w.eq_ignore_ascii_case("fn")
        || w.eq_ignore_ascii_case("fns")
        || w.eq_ignore_ascii_case("footnote")
        || w.eq_ignore_ascii_case("footnotes")
        || w.eq_ignore_ascii_case("n")
        || w.eq_ignore_ascii_case("nn")
        || w.eq_ignore_ascii_case("note")
        || w.eq_ignore_ascii_case("notes")
        || w.eq_ignore_ascii_case("cl")
        || w.eq_ignore_ascii_case("cls")
        || w.eq_ignore_ascii_case("clause")
        || w.eq_ignore_ascii_case("clauses")
}

/// Exact O(1) whitelist check for text after a citation/name that can possibly open any
/// pinpoint, parenthetical, bracketed paragraph, editorial bracket, or bracketed short form.
fn tail_cannot_start(rest: &str, bare_page: bool, oscola: bool) -> bool {
    let trimmed = rest.trim_start_matches(|c: char| javascript_whitespace(c) || matches!(c, ',' | ':'));
    let Some(&first) = trimmed.as_bytes().first() else {
        return true;
    };
    if first >= 0x80 || matches!(first, b'(' | b'[') {
        return false;
    }
    if (bare_page || oscola) && (first.is_ascii_digit() || first == b'*') {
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
    let mut result = native_tail(text, rules.core_end.unwrap_or(start), limit);
    if let Some((inner_start, inner_end)) = rules.inner {
        if let Some((pinpoints, _)) = pinpoint_group(text, inner_start, inner_end, false) {
            result.pinpoints.extend(pinpoints);
        }
    }
    let mut cursor = start;
    let mut bare_page = rules.bare_page;
    if rules.oscola {
        if let Some((pinpoint, end)) = oscola_page(text, cursor, limit) {
            result.pinpoints.push(pinpoint);
            cursor = end;
        }
    }
    while cursor < limit {
        if let Some((pinpoints, phrase)) = pinpoint_group(text, cursor, limit, bare_page) {
            let end = phrase.end;
            result.pinpoints.extend(pinpoints);
            cursor = end;
            bare_page = false;
            continue;
        }
        if let Some((pinpoint, end)) = bracketed_paragraph(text, cursor, limit) {
            result.pinpoints.push(pinpoint);
            cursor = end;
            continue;
        }
        if let Some(end) = editorial_bracket(text, cursor, limit) {
            cursor = end;
            continue;
        }
        if let Some(range) = citation_parenthetical(text, cursor, limit) {
            // The source-specific post-citation grammar below owns any
            // explanatory extent crossing the next recognized citation.
            if range.end > limit {
                break;
            }
            cursor = range.end;
            result.parentheticals.push(parenthetical(text, range));
            continue;
        }
        break;
    }
    if let Some((source, start, reach)) = rules.post_citation {
        // Full cases may span parallel citation tokens. Other source forms
        // stop at the next citation as well as the paragraph boundary.
        // A window that ends before it starts (the next citation begins first) reads nothing.
        let window = text.get(start..if source == PostCitation::Case { reach } else { reach.min(limit) }).unwrap_or_default();
        if !window.is_empty() && !matches!(window.as_bytes()[0], b';' | b'\n' | b'\r') {
        let end = window.char_indices().nth(300).map_or(window.len(), |(at, _)| at);
        let can_run = source != PostCitation::Case || window[..end].as_bytes().contains(&b'(');
        if can_run {
        if let Some(captures) = POST_CITATION[source as usize].captures(&window[..end]).expect("post-citation match") {
            if let Some(extra) = captures.name("extra") {
                let group = |name| captures.name(name).map(|value| value.as_str().to_owned());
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
                        result.parentheticals.push(parenthetical(text, range));
                    }
                }
                cursor = cursor.max(at);
            } else if source != PostCitation::Case {
                let group = |name| captures.name(name).map(|value| value.as_str().to_owned());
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
    result.end = cursor.max(result.end);
    result
}

/// Normalized relation of a history phrase.
fn relation(phrase: &str) -> &'static str {
    let lower = phrase.to_lowercase().replace('’', "'");
    let words = lower.split_whitespace().collect::<Vec<_>>();
    if lower.starts_with("leave") || lower.starts_with("autorisation") {
        return match words.last().copied() {
            Some("granted" | "allowed" | "accordée") => "leave_granted",
            _ => "leave_refused",
        };
    }
    if lower.starts_with("appeal") {
        return match words.last().copied() {
            Some("allowed") => "appeal_allowed",
            Some("quashed") => "appeal_quashed",
            Some("abandoned") => "appeal_abandoned",
            _ => "appeal_dismissed",
        };
    }
    if lower.starts_with("cert") {
        return match words.last().copied() {
            Some("granted") => "cert_granted",
            Some("dismissed") => "cert_dismissed",
            _ => "cert_denied",
        };
    }
    let stem = words.first().copied().unwrap_or_default();
    let ing = stem.ends_with('g') || stem.ends_with("ing");
    if stem.starts_with("vacat") {
        return if ing { "vacating" } else { "vacated" };
    }
    if stem.starts_with("remand") {
        return if ing { "remanding" } else { "remanded" };
    }
    if stem.starts_with("abrogat") {
        return if ing { "abrogating" } else { "abrogated" };
    }
    if stem.starts_with("supersed") {
        return if ing { "superseding" } else { "superseded" };
    }
    match stem.chars().next() {
        Some('a') if ing => "affirming",
        Some('a') => "affirmed",
        Some('c') => "affirmed",
        Some('r') if ing => "reversing",
        Some('r') | Some('i') => "reversed",
        Some('v') if ing => "varying",
        Some('v') | Some('m') => "varied",
        Some('o') if ing => "overruling",
        Some('o') => "overruled",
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
        .trim_matches(|character: char| javascript_whitespace(character) || character == ',').is_empty();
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
    let reaches_next = gap[matched.end()..]
        .trim_matches(|character: char| javascript_whitespace(character) || character == ',')
        .is_empty();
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
    let lower = style.trim_start().to_lowercase();
    ["re ", "reference re", "renvoi", "in re ", "in the matter of", "ex parte", "ex p "]
        .iter()
        .any(|lead| lower.starts_with(lead))
        || lower.ends_with("(re)")
        || lower.ends_with("(renvoi)")
}

/// Split a two-party style of cause on its last `v`/`v.`/`c.`/`vs`.
pub(crate) fn parties(style: &str) -> Option<Parties> {
    if single_party(style) {
        return None;
    }
    let trim = |value: &str| {
        value
            .trim_matches(|character: char| javascript_whitespace(character) || character == ',')
            .to_owned()
    };
    let versus = crate::find::CASE_VERSUS
        .find_all(style)
        .filter(|matched| {
            matched.start() > 0
                && style[matched.end()..]
                    .chars()
                    .next()
                    .is_some_and(|character| character.is_uppercase() || character.is_numeric())
        })
        .last()?;
    let plaintiff = trim(&style[..versus.start()]);
    let defendant = trim(&style[versus.end()..]);
    (!plaintiff.is_empty() && !defendant.is_empty()).then_some(Parties {
        plaintiff: Some(plaintiff),
        defendant: Some(defendant),
    })
}

/// O(1) check whether `&text[start..limit]` can open any pinpoint or parenthetical.
#[inline]
pub(crate) fn tail_can_have_pinpoint_or_paren(text: &str, start: usize, limit: usize) -> bool {
    if start >= limit {
        return false;
    }
    let cap = crate::text::window_end(text, start, 32).min(limit);
    let trimmed = text[start..cap].trim_start_matches(|c: char| javascript_whitespace(c) || matches!(c, ',' | ':'));
    trimmed.starts_with(['(', '[']) || locator_word_can_start(trimmed, false)
}

/// The first dated court/date parenthetical, using the same parsed fields
/// for classification and metadata attachment.
pub(crate) fn parenthetical_date(citation: &Citation) -> Option<CourtReading> {
    citation.parentheticals.iter()
        .filter(|parenthetical| {
            matches!(parenthetical.kind, ParentheticalKind::Court | ParentheticalKind::Date)
                && parenthetical.content.bytes().any(|b| b.is_ascii_digit())
        })
        .find_map(|parenthetical| {
            read_court(&parenthetical.content).filter(|reading| reading.date.is_some())
        })
}

/// Dates and history links. Registry court selection is owned by classification.
pub fn attach(text: &str, citations: &mut [Citation]) {
    for citation in citations.iter_mut() {
        if citation.fields.year.is_none() || citation.fields.month.is_none() || citation.fields.day.is_none() {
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
        let from = citations[index].full_span.end;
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
    let words = |text: &str| text.split(|c: char| !c.is_alphanumeric()).filter(|word| word.len() >= 2)
        .map(str::to_lowercase).collect::<Vec<_>>();
    for position in (0..citations.len()).rev() {
        let Some(short) = citations[position].explicit_short_name.as_deref() else { continue };
        let index = citations[position].index;
        let Some(principal) = citations.iter().position(|other| other.history.iter().any(|item| item.target == Some(index)))
            else { continue };
        let written = words(&citations[position].span.text);
        if citations[principal].explicit_short_name.is_some() || words(short).iter().any(|word| written.contains(word)) {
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
    crate::warm_statics!(
        PINPOINT_PHRASES, SHORT_FORM_SUFFIX, DEFINED_TERM,
        SOURCE, REMARK, RECORD, COURT, LAW_PUBLICATION, POST_CITATION, HISTORY,
        BRACKETED_PARAGRAPH, EDITORIAL
    );
}
