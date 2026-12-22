//! Match citation forms declared by the grammar corpus and reconcile overlapping spans.

mod index;
use index::*;

use super::{
    authored_work_above, case_style_start_above, matched_style_above, statute_style_start_above,
    styled_floor, work_style_start_above, Anchor, CaseFloors, Hit, ACCESS_DATE, CHARTER,
    JOURNAL_PATTERN, LINK_LEAD, ONLINE_SOURCE, QUOTED_WORK,
};
use crate::metadata;
use crate::model::Authority;
use crate::prefilter::{backtracking, linear, CompiledRegex};
use crate::text::{
    count_digits, ends_digit, has_year_bytes, in_word_list, is_ascii_word_byte, is_year_bytes,
    javascript_whitespace, line_window, line_window_end, line_window_start, next_ascii_word,
    skip_ascii_ws as skip_ws, skip_ascii_ws_back, skip_hws, skip_hws_back, starts_digit,
    trim_hws_end, window_end, window_start, word_list, ByteCursor,
};
use crate::CitationStyle;
use legal_grammar::{CompiledEcmascriptGrammar, CompiledGrammar};
use std::cell::OnceCell;
use std::sync::{LazyLock, OnceLock};

#[inline]
fn is_19_20_year(bytes: &[u8], at: usize) -> bool {
    bytes.get(at..at + 4).is_some_and(|y| matches!(&y[..2], b"19" | b"20") && y[2].is_ascii_digit() && y[3].is_ascii_digit())
}
#[inline] fn alpha_clear_before(bytes: &[u8], at: usize) -> bool { at == 0 || !bytes[at - 1].is_ascii_alphabetic() }
#[inline] fn alpha_clear_after(bytes: &[u8], at: usize) -> bool { !bytes.get(at).is_some_and(u8::is_ascii_alphabetic) }
#[inline] fn is_word_byte_at(bytes: &[u8], at: usize, valid: bool) -> bool { valid && bytes.get(at).is_some_and(|&b| is_ascii_word_byte(b)) }
#[inline] fn anchor_with(span: Hit, family: Family, reading: crate::classify::Reading) -> Anchor {
    Anchor { reading: Some(Box::new(reading)), ..Anchor::new(span, family) }
}
#[inline] fn is_link_sep(c: char) -> bool { javascript_whitespace(c) || matches!(c, '.' | ',' | ';' | ':' | '\\' | '[' | '<' | '(') }
#[inline] pub(super) fn slice_after(bytes: &[u8], at: usize, len: usize) -> &[u8] { &bytes[at..(at + len).min(bytes.len())] }
#[inline] pub(super) fn slice_before(bytes: &[u8], at: usize, len: usize) -> &[u8] { &bytes[at.saturating_sub(len)..at] }
#[inline] fn has_digit_or(bytes: &[u8], start: usize, len: usize, extra: u8) -> bool {
    slice_after(bytes, start, len).iter().any(|&c| c.is_ascii_digit() || c == extra)
}

struct CapturingRe { re: regex::Regex, named: Vec<(usize, &'static str)>, look: Option<usize> }

impl CapturingRe {
    fn from_entry(id: &str, unicode: bool, group_names: &'static [&'static str]) -> Self {
        let (pat, _) = legal_grammar::rust_table_entry_source(id).expect("forms grammar entry");
        let re = linear_re(&pat, unicode);
        let (mut named, mut look) = (Vec::with_capacity(group_names.len()), None);
        for (idx, n) in re.capture_names().enumerate().filter_map(|(i, o)| o.map(|n| (i, n))) {
            if n == "__look" { look = Some(idx); }
            else if let Some(&s) = group_names.iter().find(|&&gn| gn == n) { named.push((idx, s)); }
        }
        Self { re, named, look }
    }
    fn group_idx(&self, name: &str) -> usize { self.re.capture_names().position(|n| n == Some(name)).expect(name) }
    fn read(&self, locs: &regex::CaptureLocations, base: usize) -> FormHit {
        let (ms, me) = locs.get(0).unwrap();
        let end = self.look.and_then(|idx| locs.get(idx)).map_or(me, |(ls, _)| ls);
        let groups = self.named.iter().filter_map(|&(i, n)| locs.get(i).map(|(s, e)| (n, base + s..base + e))).collect();
        (base + ms..base + end, groups)
    }
    fn try_read(&self, ok: bool, locs: &mut regex::CaptureLocations, slice: &str, base: usize) -> Option<FormHit> {
        (ok && self.re.captures_read(locs, slice).is_some()).then(|| self.read(locs, base))
    }
}

#[inline] fn is_ordinal_bytes(b: &[u8]) -> bool {
    matches!(b.len(), 3 | 4) && b[..b.len() - 2].iter().all(u8::is_ascii_digit)
        && matches!(&b[b.len() - 2..], b"st" | b"nd" | b"rd" | b"th")
}
#[inline] fn shift_match(hit: &mut Hit, groups: &mut [(&'static str, Hit)], offset: usize) {
    (hit.start, hit.end) = (hit.start + offset, hit.end + offset);
    for (_, g) in groups { (g.start, g.end) = (g.start + offset, g.end + offset); }
}
#[inline] fn has_group(groups: &[(&str, Hit)], key: &str) -> bool { groups.iter().any(|(g, _)| *g == key) }
#[inline] fn group_span(groups: &[(&str, Hit)], key: &str) -> Option<Hit> {
    groups.iter().find(|(g, _)| *g == key).map(|(_, r)| r.clone())
}
#[inline] fn word_end_at(bytes: &[u8], start: usize) -> usize {
    start + bytes[start..].iter().take_while(|&&b| is_ascii_word_byte(b)).count()
}
#[inline] fn caps_field(caps: &regex::Captures<'_>, base: usize, key: &str) -> Option<Hit> {
    caps.name(key).map(|m| base + m.start()..base + m.end())
}

/// Only an instrument word followed by a year, jurisdiction or definition needs the title grammars.
fn instrument_windows(value: &str, words: &[(usize, usize)]) -> Vec<Hit> {
    let bytes = value.as_bytes();
    let mut hits = Vec::new();
    for &(s, e) in words {
        if is_word_byte_at(bytes, s.wrapping_sub(1), s > 0) || is_word_byte_at(bytes, e, true) { continue; }
        let max_end = (e + 96).min(bytes.len());
        let line_end = memchr::memchr(b'\n', &bytes[e..max_end]).map_or(max_end, |n| e + n);
        let tail = &bytes[e..line_end];
        let mut found_end = None;
        for (k, &b) in tail.iter().enumerate() {
            if tail[k..].get(..4).is_some_and(is_year_bytes) {
                found_end = Some(e + k + 4);
                break;
            }
            if matches!(b, b'[' | b'(')
                && tail.get(k + 1).is_some_and(|c| c.is_ascii_uppercase() || matches!(c, b'h' | b't' | b'"' | b'\'' | 0xe2))
            {
                let close = if b == b'(' { b')' } else { b']' };
                found_end = memchr::memchr(close, &tail[k + 1..]).map(|p| e + k + 2 + p);
                if found_end.is_some() { break; }
            }
        }
        if let Some(end) = found_end { hits.push(s..end); }
    }
    hits
}

/// Family and reason pair: `(Authority::Case, "reporter_grammar")`.
pub(super) type Family = (Authority, &'static str);

/// Runtime fields for a grammar corpus entry. Compile its matcher on first use.
struct CitationForm {
    id: &'static str, authority: Authority, source: &'static legal_grammar::SourceForm,
    guides: Vec<CitationStyle>, grammar: OnceLock<CompiledRegex>,
}

impl CitationForm {
    fn grammar(&'static self) -> &'static CompiledRegex {
        self.grammar.get_or_init(|| {
            if self.source.linear {
                CompiledRegex::Linear(linear(self.id))
            } else if let Ok(re) = legal_grammar::compile_ecmascript_table_entry(self.id) {
                CompiledRegex::Linear(re)
            } else { CompiledRegex::Backtracking(backtracking(self.id)) }
        })
    }

    fn matches(&'static self, text: &str) -> Vec<FormHit> {
        self.grammar().form_matches(text, self.source.captures)
    }
}

static FORMS: LazyLock<Vec<CitationForm>> = LazyLock::new(|| {
    fn named<T: serde::de::DeserializeOwned>(name: &str) -> T {
        serde_json::from_value(name.into()).unwrap_or_else(|error| panic!("citation form {name}: {error}"))
    }
    legal_grammar::load_tables().expect("grammar corpus").values().filter_map(|table| {
        let form = table.entry.source.as_ref()?;
        Some(CitationForm {
            id: &table.entry.id, authority: named(&form.authority), source: form,
            guides: form.guides.iter().map(|guide| named(guide)).collect(),
            grammar: OnceLock::new(),
        })
    }).collect()});

/// Classify an already recognized form without compiling its matcher.
pub(crate) fn form_for_reason(reason: &str) -> Option<(&'static str, Authority, bool)> {
    let form = FORMS.iter().find(|form| form.source.reason == reason)?;
    Some((&form.source.reason, form.authority, form.source.relaxed))
}

fn grammar_for(id: &str) -> &'static CompiledRegex {
    FORMS.iter().find(|form| form.id == id).unwrap_or_else(|| panic!("no citation form {id}")).grammar()
}

pub(super) fn backtracking_form(id: &str) -> &'static CompiledGrammar {
    match grammar_for(id) { CompiledRegex::Backtracking(g) => g, CompiledRegex::Linear(_) => panic!("{id} is read linearly") }
}
/// A linear citation form's grammar, which classification reads cores by too.
pub(crate) fn linear_form(id: &str) -> &'static CompiledEcmascriptGrammar {
    match grammar_for(id) { CompiledRegex::Linear(g) => g, CompiledRegex::Backtracking(_) => panic!("{id} is read backtracking") }
}

/// Reject letterhead/counsel contact lines (phone, fax, suite/postal, or lone label).
pub(super) fn contact_line(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() { return false; }
    if trimmed.ends_with(':') && !trimmed[..trimmed.len() - 1].contains(char::is_whitespace) { return true; }
    if !trimmed.bytes().any(|b| b.is_ascii_digit()) { return false; }
    let postal = trimmed.as_bytes().windows(7).any(|c| c[0].is_ascii_uppercase() && c[1].is_ascii_digit()
        && c[2].is_ascii_uppercase() && c[3] == b' ' && c[4].is_ascii_digit() && c[5].is_ascii_uppercase() && c[6].is_ascii_digit());
    let mut prev = "";
    if postal || trimmed.split_whitespace().any(|w| { let hit = prev == "Suite" && starts_digit(w); prev = w; hit }) { return true; }
    text.match_indices(|c: char| c.is_ascii_uppercase()).any(|(at, _)| {
        let word = next_ascii_word(&text[at..]);
        let rest = &text[at + word.len()..];
        let num = if word.len() == 1 { rest.strip_prefix(": ") } else {
            Some(rest.trim_start_matches(['.', ':', ' '])).filter(|n| n.len() < rest.len())
        };
        matches!(word, "Tel" | "Telephone" | "Phone" | "Fax" | "Facsimile" | "Ph" | "T" | "F")
            && !text[..at].chars().next_back().is_some_and(char::is_alphanumeric)
            && num.is_some_and(|n| starts_digit(n) || n.starts_with('('))
    })
}

/// One of each run of overlapping hits: the earliest, the longest of those that start there, the first of those as long.
pub(super) fn resolve<T>(mut found: Vec<T>, span: impl Fn(&T) -> &Hit) -> Vec<T> {
    found.sort_by(|left, right| span(left).start.cmp(&span(right).start).then_with(|| span(right).end.cmp(&span(left).end)));
    let mut resolved: Vec<T> = Vec::new();
    for hit in found {
        if !resolved.last().is_some_and(|previous| span(&hit).start < span(previous).end) { resolved.push(hit); }
    }
    resolved
}

/// Whether a form holds the case citation it opens with or contains: an article, a treaty series block, a gazette page.
pub(super) fn holds_case(reason: &str) -> bool {
    matches!(reason, "article_grammar" | "treaty_grammar" | "securities_grammar")
}

pub(super) fn has_closing_quote_before(before: &str) -> bool {
    matches!(before.trim_end().chars().next_back(), Some('\u{201d}' | '"' | '\u{00bb}' | '\u{2019}' | '\''))
}

fn has_trailing_pinpoint(after: &str) -> bool {
    let rest = after.trim_start_matches([' ', '\t', ',']);
    let s = ["pp.", "p.", "para.", "§"].into_iter().find_map(|k| rest.strip_prefix(k))
        .or_else(|| rest.strip_prefix("at").or_else(|| rest.strip_prefix("para"))
            .filter(|s| s.starts_with([' ', '\t', '\u{00a0}'])));
    s.is_some_and(|s| {
        let t = s.trim_start_matches([' ', '\t', '\u{00a0}']);
        starts_digit(t) || t.starts_with("XXX")
    })
}

fn follows_online(after: &str) -> bool {
    let bytes = after.as_bytes();
    let end = bytes.iter().take(64).position(|&b| b == b';' || b == b'\n').unwrap_or(bytes.len().min(64));
    bytes[..end].windows(8).any(|w| w.eq_ignore_ascii_case(b", online") || w.eq_ignore_ascii_case(b" online:") || w.eq_ignore_ascii_case(b" online "))
}

use super::merge_ranges as merge_windows;

fn title_year_follows(after: &str) -> bool {
    let after = after.strip_prefix(',').unwrap_or(after);
    let trimmed = after.trim_start();
    if trimmed.len() == after.len() { return false; }
    let after_of = ["of", "L.F.N.", "LFN"].into_iter().find_map(|p| {
        trimmed.strip_prefix(p).and_then(|r| {
            let t = r.trim_start();
            (t.len() < r.len()).then_some(t)
        })
    }).unwrap_or(trimmed);
    after_of.as_bytes().get(..4).is_some_and(is_year_bytes)
        && after_of[4..].chars().next().is_none_or(|c| !c.is_alphanumeric() && c != '_')
}

fn retain_mask<T>(items: &mut Vec<T>, keep: Vec<bool>) {
    if keep.iter().any(|&k| !k) {
        let mut it = keep.into_iter();
        items.retain(|_| it.next().unwrap_or(true));
    }
}

/// Extend matches whose grammar stops before trailing series/ECLI/court suffixes.
fn extend_form_hit(value: &str, id: &str, hit: &mut Hit, groups: &mut Vec<(&'static str, Hit)>) {
    match id {
        "cite.statute.cap" => {
            let tail = value.get(hit.end..line_window_end(value, hit.end, 96)).unwrap_or("");
            let caps = match tail.bytes().find(|b| b.is_ascii_alphabetic()) {
                Some(b'R' | b'r') => form_re!("forms.cap-statute.re").captures(tail),
                Some(b'L' | b'l' | b'O' | b'o') => form_re!("forms.cap-statute.lfn").captures(tail),
                _ => None,
            };
            if let Some(c) = caps {
                if let Some(m) = c.get(0) {
                    groups.extend(caps_field(&c, hit.end, "year").map(|y| ("year", y)));
                    hit.end += m.end();
                }
            }
        }
        "cite.foreign.eu-case" | "cite.foreign.eu-case-extra" =>
            if let Some(ext) = extend_eu_case_ecli(value, hit) { *hit = ext; },
        "cite.za.reports-compact" => if let Some((start, after)) = tail_after_ws(value, hit.end, 16, false) {
            let za = word_list("za_court_codes");
            let ext = match after.strip_prefix('(') {
                Some(in_) => match_code(in_, za, true).filter(|c| in_[c.len()..].starts_with(')')).map(|c| start + c.len() + 2),
                None => match_code(after, za, false).map(|c| start + c.len()),
            };
            if let Some(e) = ext { hit.end = e; }
        },
        "cite.foreign.eu" => if let Some(m) = form_re!("forms.eu-tail")
            .find(value.get(hit.end..line_window_end(value, hit.end, 72)).unwrap_or("")) { hit.end += m.end(); },
        "cite.treaty" => extend_treaty_span(value, hit),
        _ => {}
    }
}

fn collect_hits(
    value: &str, form: &'static CitationForm, slice: &str, base: usize,
    keep: &impl Fn(&Hit, &[(&str, Hit)]) -> bool, out: &mut Vec<FormHit>,
) {
    for (mut hit, mut gs) in form.matches(slice) {
        if base != 0 { shift_match(&mut hit, &mut gs, base); }
        extend_form_hit(value, form.id, &mut hit, &mut gs);
        if keep(&hit, &gs) { out.push((hit, gs)); }
    }
}

/// Merge windows and run `form.matches` once per merged window.
fn run_windowed(value: &str, form: &'static CitationForm, windows: Vec<Hit>, keep: &impl Fn(&Hit, &[(&str, Hit)]) -> bool)
    -> Vec<FormHit> {
    if windows.is_empty() { return Vec::new(); }
    let mut out = Vec::new();
    for w in merge_windows(windows) { collect_hits(value, form, &value[w.start..w.end], w.start, keep, &mut out); }
    out
}

#[inline]
fn char_window(value: &str, start: usize, end: usize, pre: usize, post: usize) -> Hit {
    window_start(value, start, pre)..window_end(value, end, post)
}

#[inline]
fn jur_in_scope(value: &str, jurisdictions: Option<&[String]>, code: &str, hints: &[&str]) -> bool {
    jurisdictions.is_some_and(|js| js == [code]) || hints.iter().any(|h| value.contains(h))
}

fn run_filtered<T>(
    ctx: &FormScanCtx<'_>, form: &'static CitationForm, items: impl IntoIterator<Item = T>,
    mut f: impl FnMut(T) -> Option<Hit>, keep: &impl Fn(&Hit, &[(&str, Hit)]) -> bool,
) -> Vec<FormHit> { run_windowed(ctx.value, form, items.into_iter().filter_map(&mut f).collect(), keep) }

fn run_extra_windows(
    ctx: &FormScanCtx<'_>, form: &'static CitationForm, bucket: usize, pre: usize, post: usize,
    needle: u8, mut map: impl FnMut(usize) -> Option<Hit>, keep: &impl Fn(&Hit, &[(&str, Hit)]) -> bool,
) -> Vec<FormHit> {
    let mut windows = to_windows(ctx.value, &ctx.trig_hits[bucket], pre, post);
    windows.extend(memchr::memchr_iter(needle, ctx.bytes).filter_map(&mut map));
    run_windowed(ctx.value, form, windows, keep)
}

enum Window { Line(usize, usize), Text(usize, usize) }

fn find_paren_bound(bytes: &[u8], start: usize, bound: usize, step: isize) -> Option<usize> {
    let (push, pop, mut depth, mut i) = if step < 0 { (b')', b'(', 0i32, start) } else { (b'(', b')', 0i32, start) };
    while (step < 0 && i > bound) || (step > 0 && i < bound) {
        if step < 0 { i -= 1; }
        match bytes[i] {
            b'\n' => return None,
            b if b == push => depth += 1,
            b if b == pop => if depth == 0 { return Some(if step > 0 { i + 1 } else { i }); } else { depth -= 1; },
            _ => {}
        }
        if step > 0 { i += 1; }
    }
    None
}

fn scan_trig_regex(
    value: &str, hits: impl IntoIterator<Item = (usize, usize)>, re: &regex::Regex, window: Window,
    family: Family, mut accept: impl FnMut(usize, &str) -> bool, found: &mut Vec<Anchor>,
) {
    let mut prev_end = 0usize;
    for (m_start, m_end) in hits {
        if m_start < prev_end { continue; }
        let span = match window {
            Window::Line(pre, post) => line_window(value, m_start, m_end, pre, post),
            Window::Text(pre, post) => char_window(value, m_start, m_end, pre, post),
        };
        let w_start = span.start.max(prev_end);
        if let Some(hit) = re.find(&value[w_start..span.end]) {
            let (s, e) = (w_start + hit.start(), w_start + hit.end());
            if accept(s, &value[s..e]) {
                prev_end = e;
                found.push(Anchor::new(s..e, family));
            }
        }
    }
}

fn form_prefilter_matches(id: &str, value: &str, scan: &index::TriggerScan, form_idx: usize) -> bool {
    if !index::form_matches_scan(scan, form_idx) { return false; }
    match id {
        "cite.foreign.commonwealth-parliament" => form_re!("forms.prefilter.cw-parliament").is_match(value),
        "cite.secondary.intellectual-property" => form_re!("forms.prefilter.ip").is_match(value),
        "cite.secondary.report" => form_re!("forms.prefilter.report").is_match(value),
        _ => true,
    }
}

#[inline]
fn to_windows(value: &str, spans: &[(usize, usize)], pre: usize, post: usize) -> Vec<Hit> {
    spans.iter().map(|&(s, e)| char_window(value, s, e, pre, post)).collect()
}

const BOOK_QUOTED_GROUPS: &[&str] = &[
    "publisher_imprint", "city_comma_imprint", "collection_year", "bare_ed_imprint", "bb_book_imprint", "year_press_imprint"];

type FormHit = (Hit, Vec<(&'static str, Hit)>);

struct FormScanCtx<'a> {
    value: &'a str,
    bytes: &'a [u8],
    cores: &'a [Anchor],
    trig_hits: &'a [Vec<(usize, usize)>],
    floors: CaseFloors<'a>,
    open_parens_cell: OnceCell<Vec<usize>>,
    quote_ends_cell: OnceCell<Vec<(usize, usize, bool)>>,
    cases: OnceCell<super::CitationRanges>,
    instruments: Vec<Hit>,
}

impl<'a> FormScanCtx<'a> {
    fn new(value: &'a str, cores: &'a [Anchor], trig_hits: &'a [Vec<(usize, usize)>]) -> Self {
        Self {
            value, bytes: value.as_bytes(), cores, trig_hits, floors: CaseFloors::new(value),
            open_parens_cell: OnceCell::new(), quote_ends_cell: OnceCell::new(), cases: OnceCell::new(),
            instruments: instrument_windows(value, &trig_hits[TRIG_INSTRUMENT]),
        }
    }

    #[inline]
    fn open_parens(&self) -> &[usize] {
        self.open_parens_cell.get_or_init(|| memchr::memchr_iter(b'(', self.bytes).collect())
    }

    #[inline]
    fn quote_ends(&self) -> &[(usize, usize, bool)] {
        self.quote_ends_cell.get_or_init(|| {
            let bytes = self.bytes;
            let mut out = Vec::new();
            for i in memchr::memchr3_iter(b'"', b'\'', 0xE2, bytes) {
                let (after, is_double) = match bytes[i] {
                    b'"' => (i + 1, true),
                    b'\'' => (i + 1, false),
                    0xE2 if bytes.get(i + 1..i + 3) == Some(&[0x80, 0x9D]) => (i + 3, true),
                    0xE2 if bytes.get(i + 1..i + 3) == Some(&[0x80, 0x99]) => (i + 3, false),
                    _ => continue,
                };
                if matches!(bytes.get(after), Some(b' ' | b',' | b'\t' | b'(')) { out.push((i, after, is_double)); }
            }
            out
        })
    }

    #[inline]
    fn case_ranges(&self) -> &super::CitationRanges {
        self.cases.get_or_init(|| super::CitationRanges::new(
            self.cores.iter().filter(|core| core.is_case()).map(|core| core.span.clone())
        ))
    }

    #[inline] fn in_case(&self, at: usize) -> bool { self.case_ranges().overlaps(&(at..at + 1)) }
    #[inline] fn overlaps_case(&self, start: usize, end: usize) -> bool { self.case_ranges().overlaps(&(start..end)) }

    #[inline]
    fn has_work_prefix(&self, start: usize, allow_authored: bool, allow_quoted: bool) -> bool {
        let value = self.value;
        if !allow_quoted {
            if !allow_authored { return false; }
            let lo = window_start(value, start, 310);
            if !value[lo..start].as_bytes().contains(&b',') { return false; }
        }
        let floor = styled_floor(value, 0, super::style::work_prefix_end(value, start));
        let slice = &value[floor..start];
        let authored = if allow_authored && slice.as_bytes().contains(&b',') {
            authored_work_above(value, start, floor)
        } else { start };
        let (work_start, from_quoted) = if authored < start {
            (authored, false)
        } else if allow_quoted && super::style::has_quoted_work_near_end(slice) {
            (matched_style_above(&*QUOTED_WORK, "work", value, start, floor), true)
        } else { return false; };
        if work_start == start || self.overlaps_case(work_start, start) { return false; }
        let style_start = if from_quoted
            || !value[work_start..start].contains(['"', '\u{201c}', '\u{201d}', '\u{00ab}', '\u{00bb}', '\'', '\u{2018}', '\u{2019}'])
        { work_start } else { work_style_start_above(value, start, floor) };
        value[style_start..start].chars().filter(|c| c.is_alphabetic()).nth(1).is_some()
    }

    #[inline]
    fn valid_book_hit(&self, hit: &Hit, groups: &[(&str, Hit)], check_court_date: bool) -> bool {
        let matched = &self.value[hit.clone()];
        if crate::classify::is_command_paper(matched) || ACCESS_DATE.is_match_screened(matched)
            || matched.contains("EU:") || matched.contains("ECLI:") { return false; }
        let read = |n: &str| has_group(groups, n);
        if let Some(p) = group_span(groups, "place") {
            let pl = self.value[p].trim().to_ascii_lowercase();
            let imp = group_span(groups, "imprint").map_or("", |r| &self.value[r]);
            if word_list("non_place_words").iter().any(|&w| pl == w
                || (pl.starts_with(w) && matches!(pl.as_bytes().get(w.len()), Some(b' ' | b'.'))))
                || ["Law No", "Act No", "Suit No", "Case No", "Decision No", "/PUU-"].iter().any(|m| imp.contains(m))
            { return false; }
        }
        if let Some(os) = group_span(groups, "oscola_imprint") {
            let s = &self.value[os];
            if !s.contains("edn,") && (s.as_bytes()[..s.len().saturating_sub(5)].iter().any(u8::is_ascii_digit)
                || (s.contains(" of ") && word_list("forms_book_statute_words").iter().any(|w| s.contains(w))))
            { return false; }
        }
        if matched.starts_with('(') {
            let inner = &matched[1..matched.len().min(matched.find(')').unwrap_or(matched.len()))];
            if word_list("book_paren_skip_pfx").iter().any(|p| inner.starts_with(p)) { return false; }
        }
        let allow_quoted = BOOK_QUOTED_GROUPS.iter().copied().any(read);
        if !(allow_quoted || read("oscola_imprint") || read("aglc_imprint")) { return true; }
        if check_court_date && looks_like_court_date_imprint(matched, &self.value[window_start(self.value, hit.start, 120)..hit.start]) {
            return false;
        }
        self.has_work_prefix(hit.start, true, allow_quoted)
    }

    fn keep_form_hit(&self, form: &CitationForm, hit: &Hit, groups: &[(&str, Hit)]) -> bool {
        let (value, floors, reason) = (self.value, &self.floors, form.source.reason.as_str());
        let (start, matched) = (hit.start, &value[hit.clone()]);
        let read = |name: &str| has_group(groups, name);
        let reason_ok = match reason {
            "unreported_grammar" => !self.in_case(start)
                && case_style_start_above(value, start, floors.paragraph_floor(start)) != start,
            "commonwealth_docket_grammar" => !(matched.starts_with("Petition ") && value[..start].ends_with('(')
                && self.case_ranges().previous(start).is_some_and(|e| value[e..start].trim() == "("))
                && !(form.id == "cite.carib.case" && start > 0 && value.as_bytes()[start - 1] == b'['
                    && value.as_bytes().get(hit.end) == Some(&b']')
                    && !matched.starts_with("CV ") && !matched.starts_with("SCCivApp")),
            "ph_admin_matter_grammar" => {
                let b = value[..start].trim_end();
                !matches!(b.strip_suffix('.').unwrap_or(b), s if s.ends_with("G.R") || s.ends_with("GR"))
            }
            "ph_statute_grammar" => !(matched.starts_with("C.A.") && value[hit.end..].trim_start().strip_prefix("of")
                    .is_some_and(|rest| is_19_20_year(rest.trim_start().as_bytes(), 0))),
            "ca_statute_grammar" => !(read("series") && !read("chapter") && !read("schedule_label"))
                || value[hit.end..].trim_start_matches([',', ' ']).starts_with("App")
                || statute_style_start_above(value, start, floors.paragraph_floor(start)) != start,
            "book_grammar" => self.valid_book_hit(hit, groups, true),
            "constitution_name_grammar" => !CHARTER.captures(&value[start..window_end(value, start, 256)])
                .is_some_and(|c| c.name("title").is_some_and(|t| t.start() == 0) && c.name("source").is_some()),
            "court_file_grammar" => form.id != "cite.ca.court-file" || (!(value[..start].ends_with('(') && value[hit.end..].starts_with(')'))
                && (!matched.starts_with("Court") || !value[..start].strip_suffix(' ').is_some_and(|before| {
                    let word = before.rsplit(|c: char| !c.is_alphabetic()).next().unwrap_or("");
                    !word.is_empty() && word.chars().all(char::is_lowercase)
                        && before.len() > word.len() && before[..before.len() - word.len()].ends_with(' ')
                }))),
            "book_edition_grammar" => has_work_or_prefix(value, start, "", &[])
                && (form.id != "cite.book.edition-yearless"
                    || form_re!("forms.book.edition-pin")
                        .is_match(&value[hit.end..line_window_end(value, hit.end, 32)])),
            "article_grammar" if matches!(form.id, "cite.journal.chicago-no" | "cite.journal.vol-no" | "cite.journal.bluebook")
                => !self.in_case(start),
            "news_grammar" => !value[..start].trim_end().strip_suffix(['\'', '\u{2019}']).is_some_and(|p| p.ends_with(['s', 'S'])),
            "report_grammar" => {
                let line_after = value[hit.end..].split('\n').next().unwrap_or("");
                let line_before = &value[line_window_start(value, start, start)..start];
                let in_short_brackets = value[..start].ends_with('[') && line_after.contains(']');
                let before_backref = crate::text::starts_ascii_ci(
                    line_after.trim_start_matches(|c: char| c.is_ascii_alphabetic() || c == ' '),
                    &[", supra", ", ibid", ", id"]);
                let coordinated = ["SOC", "RRA", "Request"].iter().any(|p| matched.starts_with(p))
                    && line_before.trim_end().ends_with(" and");
                let mb = matched.as_bytes();
                let treaty_series = word_list("forms_treaty_series").iter().any(|mk| {
                    matched.match_indices(mk).any(|(pos, _)| {
                        alpha_clear_before(mb, pos) && !mb.get(pos + mk.len()).is_some_and(u8::is_ascii_alphanumeric)
                    })
                });
                !in_short_brackets && !before_backref && !coordinated && !treaty_series
                    && has_work_or_prefix(value, start, matched, &["(", "SOC", "RRA", "Request", "AUC", "AER", "Budget"])
            }
            "webpage" => ONLINE_SOURCE.find_screened(matched).is_none(),
            "relaxed_article_grammar" => has_closing_quote_before(&value[..start]),
            "relaxed_unpaged_article_grammar" => has_trailing_pinpoint(&value[hit.end..]),
            "relaxed_dated_grammar" => has_closing_quote_before(&value[..start])
                && has_trailing_pinpoint(&value[hit.end..]) && !follows_online(&value[hit.end..]),
            "relaxed_book_grammar" => value[..start].trim_end().ends_with(','),
            "title_year_statute_grammar" => !(ends_digit(matched)
                && value[hit.end..].strip_prefix('/').is_some_and(starts_digit)),
            "numbered_statute_grammar" => !(matched.starts_with("Decision") && ends_digit(matched)
                && value[hit.end..].strip_prefix('/').is_some_and(|r| r.starts_with(|c: char| c.is_ascii_alphabetic()))),
            "international_case_grammar" => !(matched.len() == 9 && matched.starts_with("ECHR 20")
                && !value[hit.end..].starts_with([';', ',', '.', ')'])),
            _ => true,
        };
        reason_ok && match form.source.prefix {
            legal_grammar::PrefixGuard::None => true,
            legal_grammar::PrefixGuard::Authored => self.has_work_prefix(start, true, false),
            legal_grammar::PrefixGuard::Quoted => self.has_work_prefix(start, false, true),
            legal_grammar::PrefixGuard::Work => self.has_work_prefix(start, true, true),
        }
    }
}

fn has_work_or_prefix(value: &str, start: usize, matched: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|p| matched.starts_with(p))
        || value[work_style_start_above(value, start, styled_floor(value, 0, start))..start].chars().any(char::is_alphabetic)
}

fn linear_re(pat: &str, unicode: bool) -> regex::Regex {
    regex::RegexBuilder::new(pat).unicode(unicode).size_limit(8 << 20).build().expect("linear regex")
}
use crate::text::{build_grammar_re as rust_entry_re, grammar_re as form_re};

fn scan_form_filtered(form: &'static CitationForm, value: &str, keep: &impl Fn(&Hit, &[(&str, Hit)]) -> bool) -> Vec<FormHit> {
    let mut out = Vec::new();
    collect_hits(value, form, value, 0, keep, &mut out);
    out
}
fn push_plain(out: &mut Vec<FormHit>, hit: Hit, keep: &impl Fn(&Hit, &[(&str, Hit)]) -> bool) {
    if keep(&hit, &[]) { out.push((hit, Vec::new())); }
}
fn scan_quoted_date_form(
    ctx: &FormScanCtx<'_>, re: &regex::Regex, double_only: bool, allow_bracket: bool,
    window_len: usize, keep: &impl Fn(&Hit, &[(&str, Hit)]) -> bool,
) -> Vec<FormHit> {
    let (value, bytes, mut out) = (ctx.value, ctx.bytes, Vec::new());
    for &(_, after, is_double) in ctx.quote_ends() {
        if double_only && !is_double { continue; }
        let step = if bytes.get(after..after + 2) == Some(b", ") { 2 } else if bytes.get(after) == Some(&b' ') { 1 } else { continue };
        let next = after + step;
        let Some(&b) = bytes.get(next) else { continue };
        if !(b.is_ascii_uppercase() || b == b't' || (allow_bracket && b == b'[')) { continue; }
        let w_end = window_end(value, after, window_len);
        let tail_b = &bytes[next..w_end];
        let Some(paren_rel) = memchr::memchr(b'(', tail_b) else { continue };
        let Some(close_rel) = memchr::memchr(b')', &tail_b[paren_rel + 1..]) else { continue };
        let yr_end = paren_rel + 1 + close_rel;
        if close_rel < 4 || !is_year_bytes(&tail_b[yr_end - 4..yr_end]) { continue; }
        if let Some(m) = re.find(&value[next..w_end]) { push_plain(&mut out, next + m.start()..next + m.end(), keep); }
    }
    out
}

fn scan_us_code_section(ctx: &FormScanCtx<'_>, keep: &impl Fn(&Hit, &[(&str, Hit)]) -> bool) -> Vec<FormHit> {
    let FormScanCtx { value, bytes, trig_hits, .. } = *ctx;
    static OP: LazyLock<(CapturingRe, usize, usize)> = LazyLock::new(|| {
        let re = CapturingRe::from_entry("forms.us-code-op", true, &["volume", "series", "chapter", "section"]);
        let (is, io) = (re.group_idx("series"), re.group_idx("__op"));
        (re, is, io)
    });
    static WORD_RE: LazyLock<regex::Regex> = LazyLock::new(|| rust_entry_re("forms.us-code-word", false));
    let (mut op_wins, mut word_wins, mut out) = (Vec::new(), Vec::new(), Vec::new());
    for &(s, e) in &trig_hits[TRIG_US_CODE] {
        if matches!(&bytes[s..e], b"\xc2\xa7" | b" r." | b"\tr.") {
            let ls = line_window_start(value, s, 96);
            let semi = memchr::memrchr(b';', &bytes[ls..s]).map_or(0, |p| p + 1);
            let clause = &bytes[ls + semi..s];
            let tr = &clause[..skip_ascii_ws_back(clause, clause.len())];
            if !clause.windows(2).any(|w| w[0].is_ascii_alphabetic() && w[1] == b'.')
                || (tr.ends_with(b"Id.") && (tr.len() == 3 || !tr[tr.len() - 4].is_ascii_alphanumeric())) { continue; }
            let mut after = skip_ws(bytes, e);
            while bytes.get(after..after + 2) == Some(b"\xc2\xa7") { after += 2; }
            if bytes.get(skip_ws(bytes, after)).is_some_and(u8::is_ascii_alphanumeric) {
                op_wins.push((ls + semi)..line_window_end(value, e, 64));
            }
        } else if slice_after(bytes, e, 56).windows(3).any(|w| w.eq_ignore_ascii_case(b"sec")) {
            word_wins.push(line_window(value, s, e, 48, 80));
        }
    }
    if !op_wins.is_empty() {
        let (re, is, io) = &*OP;
        let mut locs = re.re.capture_locations();
        for w in merge_windows(op_wins) {
            let (mut pos, end) = (w.start, &value[..w.end]);
            while let Some(m) = re.re.captures_read_at(&mut locs, end, pos) {
                let ((ss, se), (os, oe)) = (locs.get(*is).unwrap(), locs.get(*io).unwrap());
                let between = &value[ss..os];
                let ok = !value[ss..se].starts_with("Id.")
                    && (&value[os..oe] != "r." || os == ss || !value[..os].ends_with(|c: char| c.is_alphanumeric() || c == '_'))
                    && !between.contains(['\n', ';', '§']) && between.as_bytes().windows(2).enumerate().any(|(di, wb)|
                        wb[0].is_ascii_alphabetic() && wb[1] == b'.' && between[..di].chars().count() <= 80
                            && between[di + 2..].chars().count() <= 80);
                if ok {
                    let (hit, gs) = re.read(&locs, 0);
                    if keep(&hit, &gs) { out.push((hit, gs)); }
                    pos = m.end().max(pos + 1);
                } else {
                    let bad = between.rfind(['\n', ';', '§']).map_or(0, |p| ss + p + value[ss + p..].chars().next().unwrap().len_utf8());
                    pos = (m.start() + value[m.start()..].chars().next().map_or(1, char::len_utf8)).max(bad);
                }
            }
        }
    }
    for w in merge_windows(word_wins) {
        for caps in WORD_RE.captures_iter(&value[w.clone()]) {
            let (m, sec) = (caps.get(0).unwrap(), caps.name("__b2_sec").unwrap());
            if value[w.start + sec.start()..w.end].split([';', '\n']).next().unwrap_or("").chars().take(30).any(|c| c.is_ascii_digit()) {
                push_plain(&mut out, w.start + m.start()..w.start + m.end(), keep);
            }
        }
    }
    out
}

fn scan_named_court_rule(ctx: &FormScanCtx<'_>, keep: &impl Fn(&Hit, &[(&str, Hit)]) -> bool) -> Vec<FormHit> {
    let FormScanCtx { value, bytes, trig_hits, .. } = *ctx;
    static NAMED_RULE_RE: LazyLock<regex::Regex> = LazyLock::new(|| rust_entry_re("forms.named-court-rule", false));
    let rule_trigs: Vec<_> = trig_hits[TRIG_US_RULE].iter().copied()
        .filter(|&(s, e)| bytes.get(s..e) == Some(b"Rule")).collect();
    if rule_trigs.is_empty() { return Vec::new(); }
    let mut out = Vec::new();
    for w in merge_windows(to_windows(value, &rule_trigs, 80, 120)) {
        let mut pos = w.start;
        while let Some(m) = NAMED_RULE_RE.find_at(&value[..w.end], pos) {
            let first = value[m.start()..m.end()].split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or("");
            if crate::text::in_word_list("named_rule_skip", first) {
                pos = m.start() + first.len();
                continue;
            }
            push_plain(&mut out, m.start()..m.end(), keep);
            pos = m.end();
        }
    }
    out
}

fn scan_journal_articles(ctx: &FormScanCtx<'_>, keep: &impl Fn(&Hit, &[(&str, Hit)]) -> bool) -> Vec<FormHit> {
    let FormScanCtx { value, bytes, trig_hits, .. } = *ctx;
    struct JournalRegexes { paren_paged: CapturingRe, paren_unpaged: CapturingRe, paren_open: CapturingRe, quote: CapturingRe, vancouver: CapturingRe }
    static ART_RE: LazyLock<JournalRegexes> = LazyLock::new(|| JournalRegexes {
        paren_paged: CapturingRe::from_entry("forms.journal.paren-paged", true, &["year", "volume", "journal", "page"]),
        paren_unpaged: CapturingRe::from_entry("forms.journal.paren-unpaged", true,
            &["unpaged_year", "unpaged_volume", "unpaged_journal"]),
        paren_open: CapturingRe::from_entry("forms.journal.paren-open", true, &["open_year", "open_volume", "open_journal"]),
        quote: CapturingRe::from_entry("forms.journal.quote", true, &[
            "bare_volume", "bare_issue", "bare_journal", "bare_page",
            "late_volume", "late_journal", "late_year", "late_page",
            "hybrid_volume", "hybrid_journal", "hybrid_page", "hybrid_year",
            "postyear_vol", "postyear_journal", "postyear_page",
        ]),
        vancouver: CapturingRe::from_entry("forms.journal.vancouver", true,
            &["vancouver_journal", "vancouver_year", "vancouver_vol", "vancouver_page"]),
    });
    let art_re = &*ART_RE;
    let mut locs = [
        art_re.paren_paged.re.capture_locations(), art_re.paren_unpaged.re.capture_locations(),
        art_re.paren_open.re.capture_locations(), art_re.quote.re.capture_locations(),
        art_re.vancouver.re.capture_locations()];
    let (mut art_hits, mut prev_paren_end) = (Vec::<FormHit>::new(), 0usize);
    for &i in ctx.open_parens() {
        if i < prev_paren_end { continue; }
        let Some(&b1) = bytes.get(i + 1) else { continue };
        let sub = slice_after(bytes, i + 1, 14);
        let y_rel = if matches!(b1, b'1' | b'2') { (sub.len() >= 4 && is_year_bytes(&sub[..4])).then_some(0) }
            else if matches!(sub.get(..3), Some(b"Jan" | b"Feb" | b"Mar" | b"Apr" | b"May" | b"Jun"
                | b"Jul" | b"Aug" | b"Sep" | b"Oct" | b"Nov" | b"Dec")) { sub.windows(4).position(is_year_bytes) }
            else { None };
        let Some(y_rel) = y_rel.filter(|&r| (r == 0 || !sub[..r].contains(&b'.'))
            && sub.get(r + 4).is_some_and(|&b| matches!(b, b')' | b'-' | 0xE2))) else { continue };
        let (w_end, y_end) = (line_window_end(value, i, 220), i + 1 + y_rel + 4);
        if y_end >= w_end { continue; }
        let paren_close = bytes[y_end..(y_end + 16).min(w_end)].iter().position(|&b| b == b')').map(|rel| y_end + rel + 1);
        let after_close = paren_close.map_or("", |c| &value[c..w_end]);
        if after_close.starts_with('.') && ctx.case_ranges().previous(i).is_some_and(|e| value[e..i].trim().is_empty()) {
            continue;
        }
        let after_b = after_close.as_bytes();
        let first_after = after_b.iter().copied().find(|&b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c | b',' | b'.'));
        if paren_close.is_some() && !(first_after.is_some_and(|b| b.is_ascii_digit() || b.is_ascii_uppercase() || b >= 0x80)
            && after_b.iter().any(|&b| b.is_ascii_digit() || b == b'[')) { continue; }
        let slice = &value[i..w_end];
        let matched = art_re.paren_paged.try_read(paren_close.is_none() || after_b.iter().any(u8::is_ascii_digit), &mut locs[0], slice, i)
            .or_else(|| art_re.paren_unpaged.try_read(after_b.contains(&b'[') || after_close.contains("at ") || after_close.contains("(no "), &mut locs[1], slice, i))
            .or_else(|| art_re.paren_open.try_read(after_b.iter().copied().find(|&b| !matches!(b, b' ' | b'\t' | b',' | b'.')).is_some_and(|b| b.is_ascii_digit()), &mut locs[2], slice, i));
        if let Some((hit, groups)) = matched.filter(|(h, g)| keep(h, g)) {
            prev_paren_end = hit.end;
            art_hits.push((hit, groups));
        }
    }
    let mut push_quote_article = |after: usize| {
        let k = after + usize::from(bytes.get(after) == Some(&b','));
        if bytes.get(k).is_some_and(|&c| c == b' ' || c == b'\t') && bytes.get(k + 1).is_some_and(u8::is_ascii_digit)
            && art_re.quote.re.captures_read(&mut locs[3], &value[k + 1..line_window_end(value, after, 220)]).is_some()
        {
            let (hit, groups) = art_re.quote.read(&locs[3], k + 1);
            if keep(&hit, &groups) { art_hits.push((hit, groups)); }
        }
    };
    for &(_, after, _) in ctx.quote_ends().iter().filter(|q| q.2) { push_quote_article(after); }
    for i in memchr::memchr_iter(0xC2, bytes).filter(|&i| bytes.get(i + 1) == Some(&0xBB)) { push_quote_article(i + 2); }
    let vanc_windows: Vec<Hit> = trig_hits[TRIG_JOURNAL].iter().filter_map(|&(i, _)| {
        let (y, semi_end) = (i + 2, (i + 38).min(bytes.len()));
        (y + 4 <= bytes.len() && bytes[y + 2].is_ascii_digit() && bytes[y + 3].is_ascii_digit() && bytes[y + 4..semi_end].contains(&b';'))
            .then(|| line_window_start(value, i, 120)..line_window_end(value, i, semi_end - i + 48))
    }).collect();
    for w in merge_windows(vanc_windows) {
        let mut pos = w.start;
        while let Some(m) = art_re.vancouver.re.captures_read_at(&mut locs[4], &value[..w.end], pos) {
            let (hit, groups) = art_re.vancouver.read(&locs[4], 0);
            if keep(&hit, &groups) { art_hits.push((hit, groups)); }
            pos = m.end().max(pos + 1);
        }
    }
    if art_hits.len() > 1 { art_hits = resolve(art_hits, |(hit, _)| hit); }
    for (hit, groups) in &mut art_hits {
        if ends_digit(&value[hit.clone()]) {
            let tail = &value[hit.end..line_window_end(value, hit.end, 12)];
            let mut cur = ByteCursor::new(tail, 0);
            let dash = cur.eat(b'-') || cur.eat_slice(&[0xE2, 0x80, 0x93]);
            if dash && (1..=5).contains(&cur.eat_max(6, |b| b.is_ascii_digit()))
                && !cur.rest().starts_with(|ch: char| ch.is_alphanumeric() || ch == '_')
            {
                let (old_end, new_end) = (hit.end, hit.end + cur.p);
                hit.end = new_end;
                for (name, span) in groups.iter_mut() {
                    if span.end == old_end && matches!(*name, "page" | "bare_page" | "postyear_page") { span.end = new_end; }
                }
            }
        }
    }
    art_hits
}

fn is_word_before(bytes: &[u8], s: usize) -> bool { s > 0 && is_ascii_word_byte(bytes[s - 1]) }

fn scan_urls(ctx: &FormScanCtx<'_>, found: &mut Vec<Anchor>) -> Vec<FormHit> {
    let FormScanCtx { value, bytes, trig_hits, .. } = *ctx;
    let mut windows = to_windows(value, &trig_hits[TRIG_URL], 4, 512);
    for i in memchr::memchr_iter(b'<', bytes) {
        let tail = slice_after(bytes, i + 1, 239);
        let line = &tail[..memchr::memchr(b'\n', tail).unwrap_or(tail.len())];
        let Some(close_rel) = memchr::memchr(b'>', line) else { continue };
        let inner = &line[..close_rel];
        let after_ws = &inner[skip_ws(inner, 0)..];
        if after_ws.is_empty() { continue; }
        if !inner.contains(&b'|') {
            if !after_ws[0].is_ascii_alphanumeric() { continue; }
            let tok = &after_ws[..after_ws.iter().position(|b| b.is_ascii_whitespace()).unwrap_or(after_ws.len())];
            if !tok.windows(3).enumerate().any(|(di, w)| {
                di > 0 && w[0] == b'.' && w[1].is_ascii_alphabetic() && w[2].is_ascii_alphabetic()
                    && tok[di - 1].is_ascii_alphanumeric()
            }) { continue; }
        }
        windows.push(i..window_end(value, i, close_rel + 2));
    }
    let mut raw: Vec<Hit> = Vec::new();
    for w in merge_windows(windows) {
        raw.extend(ONLINE_SOURCE.find_iter(&value[w.clone()]).map(|m| w.start + m.start()..w.start + m.end()));
    }
    if raw.len() > 1 { raw = resolve(raw, |r| r); }
    let (mut link_end, mut links) = (None, Vec::new());
    for matched in raw {
        let link = link_core(value, matched);
        let address = &value[link.clone()];
        let bare = address.split_once("://").map_or(address, |(_, u)| u);
        let host = bare.strip_prefix("www.").unwrap_or(bare);
        if crate::text::starts_ascii_ci(host, &["orcid.org/", "creativecommons.org/licenses/"]) { continue; }
        let doi = crate::text::starts_ascii_ci(host, &["doi.org/", "dx.doi.org/", "doi:"]);
        if doi && publication_metadata(value, link.start) { continue; }
        let alternate = link_end.is_some_and(|end| alternate_link(value, end, link.start));
        link_end = Some(link_end_with_closer(value, &link));
        if alternate { continue; }
        if let Some(start) = journal_before_doi(value, link.start, doi).filter(|&s| ctx.has_work_prefix(s, false, true)) {
            let pub_txt = value[start..link.start].trim_end_matches([' ', '\t', '.', ',', '<']);
            let mut reading = crate::classify::read(pub_txt, "article_grammar").filter(|r| r.family().0 == Authority::Journal)
                .unwrap_or_else(|| crate::classify::Reading::new(Authority::Journal, Some(crate::model::Format::Publication), "article_grammar"));
            reading.fields.url = Some(address.to_owned());
            found.push(anchor_with(start..link_end.unwrap(), (Authority::Journal, "article_grammar"), reading));
            continue;
        }
        links.push((link, Vec::new()));
    }
    links
}

fn scan_book_imprint(ctx: &FormScanCtx<'_>, form: &'static CitationForm, keep: &impl Fn(&Hit, &[(&str, Hit)]) -> bool) -> Vec<FormHit> {
    let FormScanCtx { value, bytes, trig_hits, .. } = *ctx;
    let has_yr_or_fth = |s: &[u8]| has_year_bytes(s)
        || (s.len() >= 11 && std::str::from_utf8(s).is_ok_and(|t| crate::text::contains_ascii_ci(t, b"forthcoming")));
    let has_ed_pfx = |ed: usize| {
        let we = skip_ascii_ws_back(bytes, ed);
        if we == ed { return false; }
        if we > 0 && bytes[we - 1] >= 0x80 { return true; }
        let mut ws = we;
        while ws > 0 && is_ascii_word_byte(bytes[ws - 1]) { ws -= 1; }
        matches!(&bytes[ws..we], b"rev" | b"revised" | b"2d" | b"3d" | b"new" | b"first" | b"second" | b"third")
            || is_ordinal_bytes(&bytes[ws..we])
    };
    let (mut windows, mut ed_windows, mut skip_until) = (Vec::new(), Vec::new(), 0usize);
    for &i in ctx.open_parens() {
        if i < skip_until { continue; }
        let Some(rel) = memchr::memchr3(b')', b'\n', b'(', slice_after(bytes, i + 1, 319)) else { continue };
        if bytes[i + 1 + rel] != b')' { continue; }
        let (close, inner) = (i + 2 + rel, &bytes[i + 1..i + 1 + rel]);
        skip_until = close;
        if inner.len() < 4 { continue; }
        let ed_before = i >= 3 && {
            let mut k = i;
            while k > 0 && matches!(bytes[k - 1], b' ' | b'\t' | b'.' | b',') { k -= 1; }
            k >= 2 && bytes[k - 1] == b'd' && matches!(bytes[k - 2], b'e' | b'E') && alpha_clear_before(bytes, k - 2) && has_ed_pfx(k - 2)
        };
        if ed_before {
            if has_yr_or_fth(inner) { ed_windows.push(line_window(value, i, close, 28, 12)); }
            continue;
        }
        if inner.len() < 6 { continue; }
        let b0 = inner[0];
        let colon_pos = memchr::memchr(b':', &inner[..inner.len().min(61)]);
        let is_press = b0.is_ascii_digit() && inner.ends_with(b"Press") && is_year_bytes(&inner[..4]);
        let has_edn = b0.is_ascii_digit() && !is_press && inner.windows(4).any(|w| w == b"edn,");
        if !(b0.is_ascii_uppercase() || is_press || has_edn) { continue; }
        let has_ed_dot = colon_pos.is_none() && inner.contains(&b'.') && inner.windows(4).any(|w| w == b" ed.");
        let has_year = match (colon_pos, has_ed_dot) {
            (Some(c), _) => has_yr_or_fth(&inner[c + 1..]),
            (None, true) => has_yr_or_fth(inner),
            (None, false) => inner.len() <= 165 && (is_year_bytes(&inner[inner.len() - 4..]) || is_press
                || memchr::memrchr(b';', slice_before(inner, inner.len(), 45)).is_some_and(|r| {
                    let len = skip_hws_back(inner, inner.len().saturating_sub(45) + r);
                    len >= 4 && is_year_bytes(&inner[len - 4..len])
                })),
        };
        if !has_year || word_list("book_paren_skip_pfx").iter().any(|p| inner.starts_with(p.as_bytes()))
            || (inner.contains(&b':') && (inner.windows(3).any(|w| w == b"EU:") || inner.windows(5).any(|w| w == b"ECLI:")))
        { continue; }
        if colon_pos.is_none() && !has_ed_dot {
            let para_lo = window_start(value, i, 600);
            if ctx.in_case(i) || !bytes[para_lo..i].iter().any(|&b| matches!(b, b',' | b'"' | b'\'' | 0xE2 | 0xC2))
                || looks_like_court_date_imprint(&value[i..close], &value[window_start(value, i, 120)..i])
                || ctx.case_ranges().previous(i)
                    .is_some_and(|e| i - e < 32 && value[e..i].chars().filter(|c| c.is_alphabetic()).nth(1).is_none())
            { continue; }
        }
        windows.push(i..line_window_end(value, close, 12));
    }
    let mut prev = 0usize;
    for &(i, end) in &trig_hits[TRIG_BOOK] {
        if i < prev || !has_ed_pfx(i + 1) { continue; }
        prev = end;
        let we = line_window_end(value, i, 120);
        if has_yr_or_fth(&bytes[i..we]) { ed_windows.push(line_window_start(value, i, 16)..we); }
    }
    let mut out = run_windowed(value, form, windows, &keep);
    if !ed_windows.is_empty() {
        let ed_hits = run_windowed(value, form, ed_windows, &keep);
        if !ed_hits.is_empty() {
            out.retain(|(h, _)| !ed_hits.iter().any(|(e, _)| e.start <= h.start && h.end <= e.end));
            out.extend(ed_hits);
        }
    }
    out
}

fn scan_foreign_titled_statute(ctx: &FormScanCtx<'_>, keep: &impl Fn(&Hit, &[(&str, Hit)]) -> bool) -> Vec<FormHit> {
    let (value, mut out, mut prev_end) = (ctx.value, Vec::new(), 0usize);
    static TAIL: LazyLock<regex::Regex> = LazyLock::new(|| rust_entry_re("forms.foreign-titled-statute", true));
    for a in &ctx.instruments {
        if a.start < prev_end { continue; }
        let slice = &value[a.start..line_window_end(value, a.end, 48)];
        if !slice.as_bytes().windows(2).any(|w| w[0] == b'(' && w[1].is_ascii_uppercase()) { continue; }
        let Some(c) = TAIL.captures(slice) else { continue };
        let (Some(tm), Some(nm), Some(jm)) = (c.get(0), c.name("noun"), c.name("jur_code")) else { continue };
        let (floor, act_end, hit_end) = (line_window_start(value, a.start, 200).max(prev_end), a.start + nm.end(), a.start + tm.end());
        let styled = statute_style_start_above(value, act_end, floor);
        let ts = if styled < a.start { styled } else {
            floor + super::walk_backwards_title(trim_hws_end(&value[floor..a.start]), 15, true,
                |w| w.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
                    && w.chars().all(|c| c.is_alphanumeric() || matches!(c, '\'' | '\u{2019}' | '&' | '-')),
                |w| in_word_list("forms_foreign_conns", w))
        };
        if ts < a.start {
            let hit = ts..hit_end;
            let mut gs = vec![("jur_code", a.start + jm.start()..a.start + jm.end())];
            gs.extend(["year", "chapter"].into_iter().filter_map(|k| caps_field(&c, a.start, k).map(|r| (k, r))));
            if keep(&hit, &gs) { prev_end = hit_end; out.push((hit, gs)); }
        }
    }
    out
}

fn scan_titled_instruments(ctx: &FormScanCtx<'_>, form: &'static CitationForm, keep: &impl Fn(&Hit, &[(&str, Hit)]) -> bool) -> Vec<FormHit> {
    let (value, instruments, is_ty, mut out, mut prev_end) =
        (ctx.value, &ctx.instruments, form.id == "cite.statute.title-year", Vec::new(), 0usize);
    for anchor in instruments {
        if anchor.start < prev_end { continue; }
        let word_end = word_end_at(ctx.bytes, anchor.start);
        if is_ty && !in_word_list("forms_ty_nouns", &value[anchor.start..word_end]) { continue; }
        let win_end = line_window_end(value, if is_ty { word_end } else { anchor.end }, if is_ty { 32 } else { 48 });
        if is_ty && !title_year_follows(&value[word_end..win_end]) { continue; }
        if !is_ty && form.id == "cite.statute.titled" {
            let after_noun = &value[word_end..win_end];
            let after_comma = after_noun.strip_prefix(',').unwrap_or(after_noun);
            let trimmed = after_comma.trim_start();
            let quick_ok = match trimmed.as_bytes().first() {
                Some(b'[') => trimmed.as_bytes().get(1).is_some_and(u8::is_ascii_uppercase),
                Some(b'(') => trimmed.as_bytes().get(1)
                    .is_some_and(|&b| b.is_ascii_uppercase() || matches!(b, b't' | b'h' | b'"' | b'\'' | 0xE2)),
                Some(b'1' | b'2') if trimmed.as_bytes().get(..4).is_some_and(is_year_bytes) => {
                    after_comma.len() < after_noun.len()
                        || trimmed[4..].trim_start().as_bytes().first().is_some_and(|&b| matches!(b, b'(' | b'['))
                }
                _ => false,
            };
            if !quick_ok || !form_re!("forms.statute.titled-quick-tail").is_match(after_noun) { continue; }
        }
        let raw_win_start = line_window_start(value, anchor.start, 220).max(prev_end);
        let mut win_start = value[raw_win_start..anchor.start]
            .rfind([';', ':', '"', '\u{201c}', '\u{201d}'])
            .map_or(raw_win_start, |sep| raw_win_start + sep + value[raw_win_start + sep..].chars().next().unwrap().len_utf8());
        if win_start >= win_end { continue; }
        let before = trim_hws_end(&value[win_start..anchor.start]);
        if is_ty || form.id == "cite.statute.titled" {
            if before.is_empty() || before.len() == anchor.start - win_start { continue; }
            let (mut cur, mut has_upper, mut paren_depth, mut tokens) = (before.len(), false, 0usize, 0usize);
            while cur > 0 && tokens < 18 {
                let (ws, t_start, tok) = super::style::prev_token(before, cur);
                if tok.is_empty() { break; }
                let (closes, opens) = (tok.bytes().filter(|&b| b == b')').count(), tok.bytes().filter(|&b| b == b'(').count());
                let in_paren = paren_depth > 0 || closes > 0;
                paren_depth = (paren_depth + closes).saturating_sub(opens);
                if !in_paren {
                    let b0 = tok.as_bytes()[0];
                    if tok.len() <= 2 && tok.bytes().all(|b| b.is_ascii_uppercase())
                        && before[..t_start].trim_end().as_bytes().last().is_some_and(u8::is_ascii_digit) { break; }
                    if b0.is_ascii_uppercase() || b0 >= 0x80 || b0.is_ascii_digit() || matches!(b0, b'(' | b'&' | b'\'' | b'-') {
                        has_upper |= b0.is_ascii_uppercase() || b0 >= 0x80;
                    } else {
                        let bare = tok.trim_matches(|c: char| matches!(c, ',' | '.' | '(' | ')'));
                        let is_conn = crate::text::in_word_list("title_connectors", bare)
                            || bare.starts_with("l'") || bare.starts_with("d'") || bare.starts_with("l\u{2019}") || bare.starts_with("d\u{2019}");
                        if !is_conn { break; }
                    }
                }
                tokens += 1;
                cur = ws.map_or(0, |w| before[..w].trim_end_matches(char::is_whitespace).len());
            }
            if !has_upper { continue; }
            win_start += cur;
        }
        for (mut hit, mut groups) in form.matches(&value[win_start..win_end]) {
            shift_match(&mut hit, &mut groups, win_start);
            let has_def = has_group(&groups, "title");
            let title_start = |end: usize| super::style_span_start(value, hit.start, end)
                .map(|s| super::style::statute_title_start(value, s, end));
            if let Some(title) = group_span(&groups, "title").or_else(|| group_span(&groups, "dated_title")) {
                let Some(start) = title_start(title.end) else { continue };
                let name = &value[start..title.end];
                if !name.contains(char::is_whitespace)
                    || (has_def && super::references::continues_title(name, &value[hit.end..]))
                { continue; }
                hit.start = start;
                if has_def { hit.end = group_span(&groups, "title_year").unwrap_or(title).end; }
                if let Some(term) = group_span(&groups, "term") {
                    let term = value[term].trim();
                    let label = metadata::defined_short_form(term);
                    if label.is_some_and(|label| !super::names_instrument(name, label)) { continue; }
                    let numbered = label.is_some_and(|s| s.bytes().any(|b| b.is_ascii_digit()) && s.bytes().all(|b| b.is_ascii_alphanumeric()));
                    let initials = crate::text::without_article(label.unwrap_or(term));
                    if (label.is_none() || numbered) && !super::title_initials_match(name, initials) { continue; }
                }
            } else if is_ty {
                let Some(start) = title_start(hit.end) else { continue };
                (hit.start, hit.end) = (start, extend_statute_tails(value, hit.end));
            }
            if hit.end > prev_end && keep(&hit, &groups) {
                prev_end = hit.end;
                out.push((hit, groups));
            }
        }
    }
    out
}

fn scan_post_form_passes(
    ctx: &FormScanCtx<'_>, moderate: bool, include_relaxed: bool,
    jurisdictions: Option<&[String]>, primary_jur: Option<&str>,
    authorities: Option<&[Authority]>, found: &mut Vec<Anchor>,
) {
    let reads_auth = |a: Authority| authorities.is_none_or(|list| list.contains(&a));
    let (value, trig_hits, floors, instruments, mut prev_end) = (ctx.value, ctx.trig_hits, &ctx.floors, &ctx.instruments, 0usize);
    if reads_auth(Authority::Case) {
    for &(s, e) in &trig_hits[TRIG_UNREP_WORD] {
        if s < prev_end { continue; }
        let (Some(open), Some(end)) = (
            find_paren_bound(ctx.bytes, s, window_start(value, s, 180).max(prev_end), -1),
            find_paren_bound(ctx.bytes, e, (e + 180).min(ctx.bytes.len()), 1),
        ) else { continue };
        if crate::text::has_year_bytes(&ctx.bytes[open + 1..end - 1])
            && case_style_start_above(value, open, floors.paragraph_floor(open)) != open
        {
            prev_end = end;
            found.push(Anchor::new(open..end, (Authority::Case, "unreported_grammar")));
        }
    }
    static DOCKET_RE: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| linear("cite.docket.numbered"));
    let not_in_case = |s, _: &str| !ctx.in_case(s);
    if moderate {
        scan_trig_regex(value, trig_hits[TRIG_DOCKET].iter().copied(), &DOCKET_RE, Window::Text(24, 24), (Authority::Case, "court_file_grammar"), not_in_case, found);
    } else if !trig_hits[TRIG_FED_DOCKET].is_empty() {
        scan_trig_regex(value, trig_hits[TRIG_FED_DOCKET].iter().copied(), &DOCKET_RE, Window::Line(24, 24), (Authority::Case, "court_file_grammar"), |s, matched| {
            if ctx.in_case(s) { return false; }
            if matched.contains(':') && matched.rsplit('-').next().is_some_and(|seg| (2..=4).contains(&seg.len()) && seg.bytes().all(|b| b.is_ascii_uppercase())) { return true; }
            let after = &value[s + matched.len()..line_window_end(value, s + matched.len(), 120)];
            if (matched.starts_with("Case") || matched.starts_with("No")) && after.starts_with(", ") && has_year_bytes(after.as_bytes()) { return true; }
            let t = after.trim_start_matches([' ', '\t', ',']);
            let (Some(open), Some(close)) = (t.find('(').filter(|&p| p <= 20), t.find('(').and_then(|o| t[o..].find(')'))) else { return false };
            if has_year_bytes(t[open..open + close].as_bytes()) { return true; }
            let rest = t[open + close + 1..].trim_start_matches([' ', '\t', ',']);
            close <= 14 && rest.starts_with('(') && rest.find(')').is_some_and(|c2| has_year_bytes(rest[..c2].as_bytes()))
        }, found);
    }
    }
    if reads_auth(Authority::Book) {
    scan_trig_regex(value, trig_hits[TRIG_PUB].iter().copied(),
        form_re!("forms.book.pub"),
        Window::Line(48, 28), (Authority::Book, "book_grammar"),
        |s, _| !ctx.in_case(s) && ctx.has_work_prefix(s, true, true), found);
    }
    let is_za_mw = jurisdictions.map_or_else( || matches!(primary_jur, Some("za" | "mw")),
        |js| matches!(js, [j] if matches!(j.as_str(), "za" | "mw")));
    let bytes = ctx.bytes;
    if is_za_mw {
        let re = form_re!("forms.za-mw-act");
        for act in re.captures_iter(value).filter_map(|c| c.name("act").filter(|a| !ctx.in_case(a.start()))) {
            found.push(Anchor::new(act.start()..act.end(), (Authority::Statute, "numbered_statute_grammar")));
        }
    }
    let (mut py_prev, treaty_heads) = (0usize, word_list("treaty_heads"));
    let (re_paren, re_bare) = (form_re!("forms.treaty.paren-year"), form_re!("forms.treaty.bare-year"));
    for anchor in instruments {
        if anchor.start < py_prev { continue; }
        let word_end = word_end_at(bytes, anchor.start);
        let word = &value[anchor.start..word_end];
        let treaty_like = treaty_heads.contains(&word);
        let after = slice_after(bytes, word_end, if treaty_like { 96 } else { 16 });
        let const_of_yr = word == "Constitution" && after.starts_with(b" of ");
        if !const_of_yr {
            if treaty_like {
                if !has_year_bytes(slice_after(bytes, word_end, 104)) { continue; }
            } else {
                let p = skip_hws(after, usize::from(after.first() == Some(&b',')));
                let paren_yr = p > 0 && after.first() != Some(&b',') && after.get(p) == Some(&b'(')
                    && is_year_bytes(after.get(p + 1..p + 5).unwrap_or(&[])) && after.get(p + 5) == Some(&b')');
                if !paren_yr && !(p > 0 && after.get(p..p + 2) == Some(b"Ch")) { continue; }
            }
        }
        let slice = &value[anchor.start..line_window_end(value, anchor.end, if treaty_like { 104 } else { 24 })];
        let tail_m = if const_of_yr {
            form_re!("forms.statute.const-of-yr").find(slice).map(|m| (m.end(), true))
        } else if treaty_like {
            re_paren.captures(slice).map(|c| (c.get(0).unwrap().end(), c.name("of").is_some()))
                .or_else(|| re_bare.captures(slice).and_then(|c| {
                    let m = c.get(0).unwrap();
                    (!value[anchor.start + m.end()..].starts_with('/') && c.name("of").is_some()
                        && c.name("head").unwrap().as_str() != "Constitution").then_some((m.end(), true))
                }))
        } else { form_re!("forms.statute.titled-tail").find(slice).map(|m| (m.end(), false)) };
        let Some((m_end, has_of)) = tail_m else { continue };
        let hit_end = anchor.start + m_end;
        let tail_after = value[hit_end..line_window_end(value, hit_end, 24)].trim_start_matches([' ', '\t', ',', '(']);
        if word_list("forms_cap_tails").iter().any(|p| tail_after.starts_with(p))
            || (tail_after.len() >= 11 && tail_after.as_bytes()[..4].iter().all(u8::is_ascii_digit)
                && tail_after[4..].contains("Rev Ed"))
        { continue; }
        let title_start = statute_style_start_above(value, word_end, floors.paragraph_floor(anchor.start).max(py_prev));
        if (title_start >= anchor.start && !has_of) || ctx.in_case(title_start) { continue; }
        let span_start = title_start.min(anchor.start);
        if value[anchor.start..].starts_with("Law")
            && value[span_start..anchor.start].split(|c: char| !c.is_ascii_alphabetic())
                .any(|w| in_word_list("periodical_title_words", w))
        { continue; }
        let yr_slice = value[anchor.start..hit_end].trim_end_matches([')', ' ']);
        let mut reading = crate::classify::Reading::new(Authority::Statute, None, "statute_grammar");
        if yr_slice.len() >= 4 && is_year_bytes(&yr_slice.as_bytes()[yr_slice.len() - 4..]) {
            reading.fields.year = Some(yr_slice[yr_slice.len() - 4..].to_owned());
        }
        py_prev = hit_end;
        found.push(anchor_with(span_start..hit_end, (Authority::Statute, "statute_grammar"), reading));
    }
    // Edition+year and flexible publisher-first book parentheticals.
    if reads_auth(Authority::Book) {
    scan_trig_regex(value, trig_hits[TRIG_ED_YR].iter().copied(),
        form_re!("forms.book.ed-yr"),
        Window::Line(56, 48), (Authority::Book, "book_grammar"),
        |s, matched| !ctx.in_case(s) && !looks_like_court_date_imprint(matched, &value[window_start(value, s, 120)..s]) && ctx.has_work_prefix(s, true, true),
        found);
    }
    // Harvard / APA author-year inline citations: `Zedner (2007: 262)`, `(Smith, 2019)`, `Smith et al. (2018)`.
    if moderate && reads_auth(Authority::Journal) {
        let (colon_re, et_al_re, paren_re) = (form_re!("forms.author-year.colon"), form_re!("forms.author-year.et-al"), form_re!("forms.author-year.paren"));
        let mut prev_end = 0usize;
        for &(m_start, m_end) in &trig_hits[TRIG_AUTHOR_YEAR] {
            if m_start < prev_end { continue; }
            let w_start = line_window_start(value, m_start, 48).max(prev_end);
            let slice = &value[w_start..line_window_end(value, m_end, 28)];
            let hit = if matches!(&value.as_bytes()[m_start..m_end], b"(19" | b"(20") {
                colon_re.find(slice).or_else(|| et_al_re.find(slice))
            } else if include_relaxed { paren_re.find(slice) } else { None };
            if let Some(hit) = hit {
                let (s, e) = (w_start + hit.start(), w_start + hit.end());
                let first_word = next_ascii_word(value[s..e].trim_start_matches('('));
                let ok = !crate::metadata::is_english_month(first_word, false)
                    && !in_word_list("non_author_words", first_word) && !ctx.in_case(s);
                if ok {
                    prev_end = e;
                    found.push(Anchor::new(s..e, (Authority::Journal, "article_grammar")));
                }
            }
        }
    }
}

fn absorb_trailing_urls(value: &str, found: &mut Vec<Anchor>) {
    let (mut keep, mut last) = (vec![true; found.len()], None::<usize>);
    for i in 0..found.len() {
        if found[i].family.is_some_and(|(_, r)| r == "online_grammar") {
            if let Some(p) = last.filter(|&p| found[p].span.end <= found[i].span.start) {
                let gap = &value[found[p].span.end..found[i].span.start];
                let t = gap.trim_matches(|c: char| c.is_whitespace() || matches!(c, '.' | ',' | ':' | '<' | '(' | '[' | '-'));
                if gap.len() <= 28 && !gap.contains("\n\n") && (t.is_empty()
                    || crate::text::matches_ascii_ci(t, &["available at", "doi", "doi:", "url", "url:", "retrieved from"]))
                {
                    let (url_txt, new_end) = (value[found[i].span.clone()].to_owned(), link_end_with_closer(value, &found[i].span));
                    if found[p].reading.is_none() {
                        let r = found[p].family.map_or("", |(_, r)| r);
                        found[p].reading = crate::classify::read(&value[found[p].span.clone()], r).map(Box::new);
                    }
                    found[p].span.end = new_end;
                    if let Some(rd) = &mut found[p].reading { rd.fields.url.get_or_insert(url_txt); }
                    keep[i] = false;
                    continue;
                }
            }
        }
        if matches!(found[i].family, Some((Authority::Journal | Authority::Treaty | Authority::BookChapter
            | Authority::Book | Authority::GovernmentDocument, r)) if r != "online_grammar")
        {
            if last.is_none_or(|p| found[i].span.end > found[p].span.end) { last = Some(i); }
        } else if found[i].span.start > last.map_or(0, |p| found[p].span.end) { last = None; }
    }
    retain_mask(found, keep);
}

fn merge_uk_statute_titles(value: &str, found: &mut Vec<Anchor>) {
    let mut keep_merged = vec![true; found.len()];
    for i in 1..found.len() {
        let uk_stat = found[i].family.is_some_and(|(_, r)| r == "foreign_statute_grammar")
            && found[i].reading.as_ref().is_some_and(|r| {
                r.format == Some(crate::model::Format::StatuteVolume) && r.jurisdiction.as_deref() == Some("uk")});
        let prev_title = found[i - 1].family.is_some_and(|(_, r)| {
            matches!(r, "title_year_statute_grammar" | "titled_statute_grammar")});
        if uk_stat && prev_title && found[i - 1].span.end <= found[i].span.start
            && value[found[i - 1].span.end..found[i].span.start].trim_matches(|c: char| c.is_whitespace() || c == ',') == "("
            && value[found[i].span.end..].trim_start().starts_with(')')
        {
            found[i].claimed_style = Some((found[i - 1].span.start, found[i - 1].span.end));
            keep_merged[i - 1] = false;
        }
    }
    retain_mask(found, keep_merged);
}

pub(super) fn form_anchors(
    value: &str,
    cores: &[Anchor],
    styles: Option<&[CitationStyle]>,
    include_relaxed: bool,
    jurisdictions: Option<&[String]>,
    primary_jur: Option<&str>,
    tier: crate::Tier,
    authorities: Option<&[Authority]>,
) -> Vec<Anchor> {
    let mut found = Vec::new();
    let moderate = matches!(tier, crate::Tier::Moderate | crate::Tier::Aggressive);
    let scan = index::scan(value, moderate, jurisdictions);
    let (trig_hits, dfa) = (&scan.buckets, &scan.dfa);
    let ctx = FormScanCtx::new(value, cores, trig_hits);
    let bytes = ctx.bytes;
    for (form_idx, &form) in dfa.active_forms.iter().enumerate() {
        if (form.source.relaxed && !include_relaxed) || (form.source.moderate && !moderate)
            || (form.authority != Authority::Unknown
                && authorities.is_some_and(|list| !list.contains(&form.authority)))
            || (!form.source.jurisdictions.is_empty()
                && !form.source.jurisdictions.iter().any(|code| crate::listed(jurisdictions, Some(code))))
            || !tier.allows_form_reason(&form.source.reason) || (!form.guides.is_empty()
                && styles.is_some_and(|styles| !styles.iter().any(|style| form.guides.contains(style))))
        { continue; }
        let reason = form.source.reason.as_str();
        let keep = |hit: &Hit, groups: &[(&str, Hit)]| ctx.keep_form_hit(form, hit, groups);
        if !form_prefilter_matches(form.id, value, &scan, form_idx) { continue; }
        let mut hits: Vec<FormHit> = if let Some((bucket, pre, post)) = dfa.form_window[form_idx] {
            run_windowed(value, form, to_windows(value, &trig_hits[bucket], pre as usize, post as usize), &keep)
        } else { match form.id {
            "cite.us.code-section" => scan_us_code_section(&ctx, &keep),
            "cite.us.named-court-rule" => scan_named_court_rule(&ctx, &keep),
            "cite.secondary.periodical" | "cite.secondary.news" => {
                let (re, dbl, br, win) = if form.id == "cite.secondary.periodical" {
                    (form_re!("forms.secondary.periodical"), false, true, 180)
                } else { (form_re!("forms.secondary.news"), true, false, 260) };
                scan_quoted_date_form(&ctx, re, dbl, br, win, &keep)
            }
            "cite.journal.article" => scan_journal_articles(&ctx, &keep),
            "cite.url" => scan_urls(&ctx, &mut found),
            "cite.book.imprint" => scan_book_imprint(&ctx, form, &keep),
            "cite.foreign.titled-statute" => scan_foreign_titled_statute(&ctx, &keep),
            "cite.statute.titled" | "cite.statute.title-year" | "cite.treaty.titled" =>
                scan_titled_instruments(&ctx, form, &keep),
            "cite.secondary.conference" => run_filtered(&ctx, form, ctx.open_parens().iter().copied(), |i| {
                if !is_year_bytes(bytes.get(i + 1..i + 5)?) || bytes.get(i + 5) != Some(&b')') { return None; }
                let d0 = skip_ws(bytes, i + 6);
                let d = count_digits(bytes, d0, 4);
                (d0 != i + 6 && d > 0 && !bytes.get(d0 + d).is_some_and(u8::is_ascii_digit)
                    && matches!(bytes.get(d0 + d..d0 + d + 2), Some(b"st" | b"nd" | b"rd" | b"th"))
                    && bytes.get(d0 + d + 2).is_some_and(u8::is_ascii_whitespace))
                    .then(|| i..line_window_end(value, i, 220))
            }, &keep),
            "cite.ca.charter" => form.matches(value).into_iter().filter_map(|(_, groups)| {
                let source = group_span(&groups, "source")?;
                let src = &value[source.clone()];
                (has_group(&groups, "title") || src.starts_with("Part") || src.starts_with("partie"))
                    .then_some((source, groups))
            }).collect(),
            "cite.secondary.dated" => run_filtered(&ctx, form, ctx.quote_ends().iter().copied(), |(i, after, is_double)| {
                let ac = after + 2 * usize::from(bytes.get(after..after + 2) == Some(b", "));
                let imm = bytes.get(after) == Some(&b'(') || (bytes.get(after) == Some(&b' ') && bytes.get(after + 1) == Some(&b'('))
                    || (ac > after && bytes.get(ac) == Some(&b'('));
                let w_end = window_end(value, after, 260);
                (is_double && imm && has_year_bytes(&bytes[i..w_end.min(i + 96)])).then_some(i..w_end)
            }, &keep),
            "cite.hk.articles" => {
                if !jur_in_scope(value, jurisdictions, "hk", &["Hong Kong", "HKSAR"]) { continue; }
                let comparative = value.contains("Basic Law for ") || value.contains("Grundgesetz");
                form.matches(value).into_iter().filter(|(hit, groups)| {
                    let (name, after) = (&value[hit.clone()], &value[hit.end..]);
                    let bad = (matches!(name, "BL" | "BoR" | "BOR") && !value[..hit.start].ends_with("the "))
                        || (name.ends_with("Bill of Rights") && after.trim_start_matches(']').starts_with(" Ordinance"))
                        || (name.ends_with("Basic Law")
                            && ((comparative && name == "Basic Law" && !after.trim_start().starts_with("(BL)"))
                                || [" Committee", " Drafting", " Consultative", " Reference", " Bulletin", " for "]
                                    .iter().any(|suffix| after.starts_with(suffix))));
                    !bad && keep(hit, groups)
                }).collect()
            }
            "cite.nz.numbered-rule" => if jur_in_scope(value, jurisdictions, "nz", &["New Zealand", "NZHC"]) {
                scan_form_filtered(form, value, &keep)
            } else { continue },
            "cite.journal.vol-no" => run_filtered(&ctx, form, memchr::memmem::find_iter(bytes, b"Vol"), |i| {
                let lb = skip_hws_back(bytes, i);
                (lb > 0 && bytes[lb - 1] == b',' && slice_after(bytes, i + 3, 28).windows(2).any(|w| w == b"No"))
                    .then(|| line_window_start(value, lb - 1, 140)..line_window_end(value, i + 3, 80))
            }, &keep),
            "cite.journal.chicago-no" => run_filtered(&ctx, form, memchr::memmem::find_iter(bytes, b", "), |i| {
                (matches!(bytes.get(i + 2..i + 4), Some(b"no" | b"No")) && slice_after(bytes, i + 4, 24).contains(&b'('))
                    .then(|| line_window_start(value, i, 8)..line_window_end(value, i + 4, 48))
            }, &keep),
            "cite.book.edition-yearless" => {
                let mut windows: Vec<Hit> = memchr::memmem::find_iter(bytes, b"dition")
                    .filter(|&i| i > 0 && matches!(bytes[i - 1], b'e' | b'E'))
                    .map(|i| line_window_start(value, i - 1, 12)..line_window_end(value, i + 6, 4))
                    .collect();
                windows.extend(memchr::memmem::find_iter(bytes, b"Release")
                    .filter(|&i| slice_after(bytes, i + 7, 8).iter().any(u8::is_ascii_digit))
                    .map(|i| line_window_start(value, i, 2)..line_window_end(value, i + 7, 16)));
                run_windowed(value, form, windows, &keep)
            }
            "cite.journal.colon-page" => {
                let mut prev_end = 0usize;
                run_filtered(&ctx, form, memchr::memchr_iter(b':', bytes), |c| {
                    let (r, l) = (skip_hws(bytes, c + 1), skip_hws_back(bytes, c));
                    if !bytes.get(r).is_some_and(u8::is_ascii_digit) || l < 6
                        || bytes[l - 1] != b')' || bytes[l - 6] != b'(' || !is_19_20_year(bytes, l - 5) || l - 6 < prev_end
                    { return None; }
                    let w = line_window_start(value, l - 6, 140).max(prev_end)..line_window_end(value, r + 1, 24);
                    prev_end = w.end;
                    Some(w)
                }, &keep)
            }
            "cite.database" => {
                let mut windows = to_windows(value, &trig_hits[TRIG_DATABASE], 32, 80);
                windows.extend(memchr::memchr_iter(b'[', bytes).filter_map(|i| {
                    if i + 10 >= bytes.len() || bytes[i + 5] != b']' || !is_19_20_year(bytes, i + 1) { return None; }
                    let mut c = ByteCursor::new(value, i + 6);
                    c.skip_hws();
                    if c.p == i + 6 || !c.peek().is_some_and(|b| b.is_ascii_uppercase()) { return None; }
                    c.p += 1;
                    c.eat_max(8, |b| b.is_ascii_uppercase() || b == b'.');
                    let ws = c.p;
                    c.skip_hws();
                    (c.p > ws && matches!(bytes.get(c.p..c.p + 2), Some(b"No" | b"no")))
                        .then(|| char_window(value, i, c.p + 2, 16, 48))
                }));
                let mut hits = run_windowed(value, form, windows, &keep);
                for (hit, groups) in &mut hits {
                    if let Some((_, gr_range)) = groups.iter_mut().find(|(k, _)| *k == "ph_gr") {
                        if let Some(caps) = form_re!("forms.ph-gr-tail").captures(
                            value.get(hit.end..line_window_end(value, hit.end, 72)).unwrap_or(""))
                        {
                            if let Some(full) = caps.get(0).filter(|m| !m.is_empty()) {
                                let base = hit.end;
                                gr_range.end = base + caps.name("docket").map_or(0, |m| m.end());
                                hit.end = base + full.end();
                                groups.extend(caps_field(&caps, base, "year").map(|y| ("year", y)));
                            }
                        }
                    }
                }
                hits
            }
            "cite.case.international" => run_extra_windows(&ctx, form, TRIG_INTL, 64, 160, b'/', |i| {
                let d_ok = bytes.get(i + 1..i + 3).is_some_and(|d| d[0].is_ascii_digit() && d[1].is_ascii_digit());
                let r = skip_hws(bytes, i + 3);
                if !d_ok || r == i + 3 || bytes.get(r) != Some(&b'(') { return None; }
                let (mut l, mut digits) = (i, 0usize);
                while l > 0 && digits < 6 && bytes[l - 1].is_ascii_digit() { l -= 1; digits += 1; }
                let ws_l = skip_hws_back(bytes, l);
                (digits >= 3 && ws_l < l && ws_l >= 2 && &bytes[ws_l - 2..ws_l] == b"No")
                    .then(|| char_window(value, ws_l - 2, r + 1, 48, 120))
            }, &keep),
            "cite.int.echr" | "cite.int.echr-app" => {
                let post = if form.id == "cite.int.echr" { 48 } else { 32 };
                run_extra_windows(&ctx, form, TRIG_ECHR, 4, post, b'/', |i| {
                    (i >= 3 && bytes[i - 3..i].iter().all(u8::is_ascii_digit)
                        && bytes.get(i + 1..i + 3).is_some_and(|d| d[0].is_ascii_digit() && d[1].is_ascii_digit()))
                        .then(|| char_window(value, i - 3, i + 3, 32, 64))
                }, &keep)
            }
            "cite.us.periodical" => run_filtered(&ctx, form, ctx.open_parens().iter().copied(), |i| {
                let l = skip_ascii_ws_back(bytes, i);
                let tail = bytes.get(i + 1..(i + 24).min(bytes.len())).filter(|_| l > 0 && bytes[l - 1].is_ascii_digit())?;
                let close_rel = memchr::memchr(b')', tail)?;
                (close_rel >= 4 && is_year_bytes(&tail[close_rel - 4..close_rel]))
                    .then(|| char_window(value, i, i + 2 + close_rel, 120, 4))
            }, &keep),
            "cite.case.unreported" => {
                let mut windows: Vec<Hit> = ctx.open_parens().iter().filter_map(|&i| {
                    if bytes.get(i + 1)?.is_ascii_digit() {
                        let d_end = i + 2 + usize::from(bytes.get(i + 2).is_some_and(u8::is_ascii_digit));
                        let m_at = skip_ws(bytes, d_end + 1);
                        if !bytes.get(d_end).is_some_and(u8::is_ascii_whitespace)
                            || !bytes.get(m_at).is_some_and(|c| b"JFMASOND".contains(c)) { return None; }
                        let close = m_at + memchr::memchr(b')', slice_after(bytes, m_at, 20))? + 1;
                        return slice_after(bytes, close, 120).iter()
                            .any(|&c| c.is_ascii_digit() || c == b'(').then(|| i..window_end(value, close, 160));
                    }
                    (matches!(bytes.get(i + 1..i + 3), Some(b"No")) || bytes.get(i + 1..i + 5) == Some(b"Case"))
                        .then(|| char_window(value, i, i + 3, 0, 120))
                }).collect();
                windows.extend(memchr::memchr_iter(b'-', bytes).filter(|&i| i > 0 && bytes[i - 1].is_ascii_uppercase()
                        && bytes.get(i + 1..i + 6).is_some_and(|d| d.iter().all(u8::is_ascii_digit)))
                    .map(|i| char_window(value, i, i + 6, 36, 48)));
                windows.extend(memchr::memmem::find_iter(bytes, b"Alberta Human Rights Commission")
                    .map(|s| char_window(value, s, s + 31, 8, 4)));
                run_windowed(value, form, windows, &keep)
            }
            "cite.neutral.colon" => run_filtered(&ctx, form, memchr::memchr_iter(b':', bytes), |i| {
                (i >= 4 && is_19_20_year(bytes, i - 4) && bytes.get(i + 1).is_some_and(u8::is_ascii_uppercase))
                    .then(|| char_window(value, i - 4, i + 2, 0, 32))
            }, &keep),
            "cite.neutral.numberless" => {
                let registry = crate::registry::registry();
                memchr::memchr2_iter(b'1', b'2', bytes).filter_map(|s| {
                    if !is_19_20_year(bytes, s) || is_word_before(bytes, s) { return None; }
                    let mut c = ByteCursor::new(value, s + 4);
                    c.skip_hws();
                    let c_start = c.p;
                    if c_start == s + 4 || c.eat_max(6, |b| b.is_ascii_uppercase()) < 2 { return None; }
                    c.eat_max(3, |b| b.is_ascii_uppercase() || b.is_ascii_digit());
                    if c.peek().is_some_and(is_ascii_word_byte) || !registry.has_court_surface(&value[c_start..c.p]) {
                        return None;
                    }
                    let (hit, groups) = (s..c.p, vec![("year", s..s + 4), ("court", c_start..c.p)]);
                    keep(&hit, &groups).then_some((hit, groups))
                }).collect()
            }
            "cite.uk.regnal-statute" => run_extra_windows(&ctx, form, TRIG_REGNAL, 24, 32, b'V', |i| {
                let prev_alpha = bytes[..i.saturating_sub(1)].iter().rev().find(|&&b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'));
                let ok = i >= 2 && matches!(bytes[i - 1], b' ' | b'\t' | b'\n')
                    && !bytes.get(i + 1).is_some_and(u8::is_ascii_lowercase) && prev_alpha.is_some_and(u8::is_ascii_digit)
                    && (slice_after(bytes, i + 1, 32).iter().any(|&b| b == b'c' || b == b'C')
                        || slice_before(bytes, i, 15).contains(&b'S'));
                ok.then(|| char_window(value, i - 1, i + 1, 24, 32))
            }, &keep),
            "cite.foreign.uk-instrument" => run_extra_windows(&ctx, form, TRIG_UK_INSTR, 24, 32, b'/', |i| {
                (i >= 4 && is_year_bytes(&bytes[i - 4..i]) && bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
                    .then(|| char_window(value, i, i + 1, 24, 32))
            }, &keep),
            _ => scan_form_filtered(form, value, &keep),
        } };
        if form.id == "cite.statute.numbered" {
            for (hit, groups) in &mut hits {
                if let Some(number) = group_span(groups, "designation") {
                    if statute_style_start_above(value, number.start, ctx.floors.paragraph_floor(hit.start)) < hit.start {
                        hit.start = number.start;
                    }
                }
            }
        }
        found.extend(hits.into_iter().filter(|(hit, _)| holds_case(reason) || !ctx.in_case(hit.start))
            .filter_map(|(mut hit, groups)| {
                if reason == "court_rules_grammar" && value[hit.clone()].ends_with('.')
                    && !matches!(value[..hit.end].as_bytes(), [.., b'.' | b' ', b'P' | b'E', b'.'])
                { hit.end -= 1; }
                let reading = crate::classify::from_form(
                    value, form.id, reason, form.authority, form.source.relaxed, &hit, &groups);
                if form.id == "cite.neutral.numberless" && reading.is_none() { return None; }
                Some(Anchor { relaxed: form.source.relaxed, reading: reading.map(Box::new), ..Anchor::new(hit, (form.authority, reason)) })
            }));
    }
    scan_post_form_passes(&ctx, moderate, include_relaxed, jurisdictions, primary_jur, authorities, &mut found);
    found.retain(|anchor| {
        let article_after_case = anchor.family.is_some_and(|(_, reason)| reason == "article_grammar")
            && value[anchor.span.clone()].split_once(')').is_some_and(|(_, after)| after.starts_with('.'))
            && ctx.case_ranges().previous(anchor.span.start)
                .is_some_and(|end| value[end..anchor.span.start].trim().is_empty());
        // An enactment named in another's repealed history note is not a citation.
        let repealed_note = anchor.family.is_some_and(|(a, _)| a == Authority::Statute) && {
            let before = value[..anchor.span.start].trim_end_matches([' ', ',']);
            crate::text::ends_ascii_ci(before, &["repealed"]) && {
                let prev = before[..before.len() - 8].trim_end().rsplit(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("");
                !crate::text::matches_ascii_ci(prev, &["not", "the", "a", "this", "now", "said", "formerly"])
            }
        };
        !article_after_case && !repealed_note});
    if include_relaxed {
        let proper: Vec<Hit> = found.iter().filter(|a| !a.relaxed).map(|a| a.span.clone()).collect();
        found.retain(|a| !a.relaxed || !proper.iter().any(|p| a.span.start < p.end && p.start < a.span.end));
    }
    found.sort_by_key(|a| (a.span.start, std::cmp::Reverse(a.span.end)));
    absorb_trailing_urls(value, &mut found);
    let mut found = resolve(found, |anchor| &anchor.span);
    merge_uk_statute_titles(value, &mut found);
    found
}

fn inner_looks_like_court_date(inner: &str) -> bool {
    let mut words = inner.split_whitespace().peekable();
    while let Some(word) = words.next() {
        if word.as_bytes().first().is_some_and(|b| b"JFMASOND".contains(b))
            && crate::metadata::is_english_month(word.trim_end_matches('.'), true)
            && words.peek().is_some_and(|next| starts_digit(next))
        { return true; }
    }
    (inner.as_bytes().contains(&b'.') && word_list("forms_court_markers").iter().any(|m| inner.contains(m)))
        || (inner.contains("CA")
            && inner.split_whitespace().next().and_then(|t| t.strip_prefix("CA"))
                .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit())))
}

fn looks_like_court_date_imprint(matched: &str, style_slice: &str) -> bool {
    (style_slice.contains("Case ") && style_slice.contains("-cv-"))
        || inner_looks_like_court_date(matched.trim().strip_prefix('(').and_then(|r| r.split(')').next()).unwrap_or(matched))
}

fn publication_metadata(text: &str, start: usize) -> bool {
    let before = &text[window_start(text, start, 384)..start];
    let previous = before.trim_end().rsplit('\n').next().unwrap_or_default().trim();
    const METADATA_CUES: &[&[u8]] = &[
        b"cite this article", b"suggested citation", b"published reference",
        b"recommended citation", b"article reuse guidelines", b"issn "];
    crate::text::starts_ascii_ci(previous, &["Volume "]) || previous.contains(" - Volume ")
        || METADATA_CUES.iter().any(|&cue| crate::text::contains_ascii_ci(before, cue))
        || (start <= 4096 && !previous.contains(['"', '\u{201c}', '\u{201d}', '\u{2018}', '\u{2019}'])
            && !previous.contains(". ") && previous.contains(['-', '\u{2013}'])
            && (previous.contains("Journal ") || previous.contains("Journal,")))
}

fn journal_before_doi(text: &str, at: usize, doi: bool) -> Option<usize> {
    let before = &text[window_start(text, at, 180)..at];
    let imprint = before.rsplit_once(['"', '\u{201d}', '\u{2019}', '\u{00bb}'])?.1.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
    if imprint.is_empty() || imprint.contains("://") || imprint.contains([';', '>', '\u{201c}']) { return None; }
    if !doi && (imprint.contains('\n') || imprint.len() > 140 || crate::text::contains_ascii_ci(imprint, b"online:")
        || crate::text::contains_ascii_ci(imprint, b"available at") || imprint.trim_end().ends_with('<')
        || !imprint.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '.' | ',' | ')' | ']')).ends_with(|c: char| c.is_ascii_digit()))
    { return None; }
    (imprint.chars().any(char::is_alphabetic) && imprint.bytes().any(|b| b.is_ascii_digit())).then_some(at - imprint.len())
}

fn link_core(text: &str, mut link: Hit) -> Hit {
    link.start = link.end - text[link.clone()].trim_start_matches(['<', ' ']).len();
    let bytes = text.as_bytes();
    while link.end > link.start {
        let last_b = bytes[link.end - 1];
        if last_b >= 0x80 {
            let Some(last) = text[link.clone()].chars().next_back() else { break };
            if !matches!(last, '\u{2019}' | '\u{201d}') || link.end - last.len_utf8() <= link.start { break; }
            link.end -= last.len_utf8();
            continue;
        }
        let slice = &bytes[link.start..link.end];
        let unbal = |open: u8| slice.iter().filter(|&&b| b == open).count() < slice.iter().filter(|&&b| b == last_b).count();
        let trailing = matches!(last_b, b'.' | b',' | b';' | b':' | b'!' | b'?' | b'\'' | b'"')
            || matches!(last_b, b')' if unbal(b'(')) || matches!(last_b, b']' if unbal(b'['))
            || matches!(last_b, b'}' if unbal(b'{')) || matches!(last_b, b'>' if unbal(b'<'));
        if !trailing || link.end - 1 <= link.start { break; }
        link.end -= 1;
    }
    if let Some((stem, word)) = text[link.clone()].rsplit_once('.') {
        let ext = stem.rsplit('.').next().unwrap_or("");
        if in_word_list("forms_url_exts", ext)
            && (1..=10).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_alphabetic())
            && !in_word_list("forms_url_non_exts", word)
        { link.end = link.start + stem.len(); }
    }
    link
}

/// The end of a link and of its enclosing `<...>` or `[...]`.
pub(super) fn link_end_with_closer(text: &str, link: &Hit) -> usize {
    let closer = match text[..link.start].chars().next_back() {
        Some('<') => '>', Some('[') => ']', _ => return link.end,
    };
    if text[link.end..].starts_with(closer) { link.end + closer.len_utf8() } else { link.end }
}

fn alternate_link(text: &str, end: usize, start: usize) -> bool { end <= start && text[end..start].chars().all(is_link_sep) }

/// Start of the phrase introducing a link ("(June 2006), online: <"), or `link_start`.
pub(super) fn link_lead_start(text: &str, link_start: usize, floor: usize) -> usize {
    let end = link_start - usize::from(text[..link_start].ends_with(['<', '[']));
    let from = floor.max(window_start(text, end, 200)).min(end);
    if from >= end { return link_start; }
    let slice = &text[from..end];
    if !crate::text::contains_ascii_ci(slice, b"at") && !crate::text::contains_ascii_ci(slice, b"online") { return link_start; }
    let can_start = |at: usize| {
        let b = text.as_bytes()[at];
        if b < 0x80 { matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c | b'(' | b',' | b'o' | b'O' | b'a' | b'A') }
        else { text[at..end].chars().next().is_some_and(javascript_whitespace) }
    };
    (from..end).filter(|&at| text.is_char_boundary(at) && can_start(at))
        .find(|&at| LINK_LEAD.find_screened(&text[at..end]).is_some_and(|f| f.start() == 0 && f.end() == end - at))
        .unwrap_or(link_start)
}

/// Link extent including enclosing bracket, alternate links, access date, and parenthetical.
pub(super) fn online_extent(text: &str, link: &Hit, limit: usize) -> usize {
    let (mut end, max_limit) = (link_end_with_closer(text, link), limit.max(link_end_with_closer(text, link)));
    loop {
        let rest = &text[end..max_limit];
        let gap_end = end + rest.char_indices().find(|&(_, ch)| !is_link_sep(ch)).map_or(rest.len(), |(rel, _)| rel);
        if gap_end >= max_limit { break; }
        if !text.as_bytes()[end..gap_end].contains(&b'<')
            && !matches!(text.as_bytes()[gap_end], b'h' | b'H' | b'w' | b'W' | b'p' | b'P' | b'd' | b'D')
        { break; }
        let mut scan_end = window_end(text, gap_end, 512).min(max_limit);
        while scan_end < max_limit && !text.as_bytes()[scan_end].is_ascii_whitespace() {
            scan_end = window_end(text, scan_end, 64).min(max_limit);
        }
        let Some(next) = ONLINE_SOURCE.find_all(&text[end..scan_end]).next() else { break };
        let next = link_core(text, end + next.start()..end + next.end());
        if !alternate_link(text, end, next.start) { break; }
        end = link_end_with_closer(text, &next);
    }
    let cap = limit.max(end).min(window_end(text, end, 64));
    let end = end + ACCESS_DATE.find_screened(&text[end..cap]).map_or(0, |found| found.end());
    metadata::citation_parenthetical(text, end, limit.max(end)).map_or(end, |range| range.end)
}

/// Whether the journal grammar reads all of a core.
pub(super) fn journal_core(core: &str) -> bool {
    JOURNAL_PATTERN.find_screened(core).is_some_and(|hit| hit.start() == 0 && hit.end() == core.len())
}

fn extend_statute_tails(value: &str, mut end: usize) -> usize {
    if let Some(m) = form_re!("forms.stat-instr-title").find(value.get(end..line_window_end(value, end, 140)).unwrap_or("")) {
        end += m.end();
    }
    if !value[..end].ends_with(')') {
        if let Some((start, after)) = tail_after_ws(value, end, 24, true) {
            if let Some(code) = match_code(after, word_list("statute_jur_codes"), false) {
                let two_up = code.bytes().filter(|b| b.is_ascii_alphabetic()).count() == 2
                    && code.bytes().all(|b| b.is_ascii_uppercase() || b == b'.');
                if !two_up || !after[code.len()..].trim_start_matches([' ', '\t', '\u{a0}']).starts_with(|c: char| c.is_ascii_digit()) {
                    end = start + code.len();
                }
            }
        }
    }
    end
}

fn tail_after_ws(value: &str, end: usize, max_len: usize, allow_nbsp: bool) -> Option<(usize, &str)> {
    let tail = value.get(end..line_window_end(value, end, max_len))?;
    let trimmed = tail.trim_start_matches(|c: char| matches!(c, ' ' | '\t') || (allow_nbsp && c == '\u{a0}'));
    let ws = tail.len() - trimmed.len();
    (ws > 0).then_some((end + ws, trimmed))
}

pub(super) fn match_code<'a>(s: &str, codes: &[&'a str], case_insensitive: bool) -> Option<&'a str> {
    codes.iter().copied().filter(|&c| {
        let ok = if case_insensitive { s.get(..c.len()).is_some_and(|p| p.eq_ignore_ascii_case(c)) } else { s.starts_with(c) };
        ok && !s[c.len()..].starts_with(|ch: char| ch.is_ascii_alphanumeric())
    }).max_by_key(|c| c.len())
}

/// Extend year-led CW/ZA reporter or neutral hits over a trailing court/division suffix.
pub(super) fn extend_cw_court_code(value: &str, anchor: &mut Anchor, limit: usize) {
    let (Some((_, reason)), Some(reading)) = (anchor.family, anchor.reading.as_mut()) else { return };
    if anchor.span.end >= limit { return; }
    let capped = limit.min(line_window_end(value, anchor.span.end, 16));
    let tail = &value[anchor.span.end..capped];
    if reading.format == Some(crate::Format::Neutral) {
        let Some((ws_start, after_ws)) = tail_after_ws(&value[..capped], anchor.span.end, 16, false) else { return };
        let Some(series) = reading.fields.series.clone() else { return };
        let divs = crate::text::word_list("neutral_divs");
        let (end, div) = if let Some(rest) = after_ws.strip_prefix('(') {
            let Some((inside, _)) = rest.split_once(')') else { return };
            let Some(&div) = divs.iter().find(|&&d| d == inside) else { return };
            (ws_start + 1 + inside.len() + 1, div)
        } else {
            let Some(div) = match_code(after_ws, divs, false).filter(|&d| d != "B") else { return };
            (ws_start + div.len(), div)
        };
        let divided = format!("{series} {div}");
        if crate::registry::registry().has_court_surface(&divided) {
            (anchor.span.end, reading.fields.series, reading.court) = (end, Some(divided.clone()), Some(divided));
        }
        return;
    }
    if !matches!(reason, "reporter_grammar" | "ng_part_reports_grammar") { return; }
    let rep = reading.fields.reporter_canonical.as_deref().or(reading.fields.reporter.as_deref())
        .map_or("", |s| s.split(" (").next().unwrap_or(s).trim());
    let target = crate::text::in_word_list("cw_court_reporters", rep);
    if !target || reading.court.is_some() || reading.fields.court_text.is_some() { return; }
    let no_comma = tail.trim_start_matches([' ', '\t']);
    let (after, has_comma) = no_comma.strip_prefix(',').map_or((no_comma, false), |r| (r.trim_start_matches([' ', '\t']), true));
    let ws_before = tail.len() - after.len();
    if ws_before == 0 { return; }
    let code = if has_comma {
        match_code(after, word_list("forms_cw_comma_courts"), false).or_else(|| {
            (!matches!(rep, "AC" | "WLR" | "All ER" | "QB" | "KB" | "Ch" | "IRLR" | "ICR"))
                .then(|| match_code(after, &["CA", "FC", "SC"], false)).flatten()
        })
    } else {
        match_code(after, word_list("za_court_codes"), false)
            .or_else(|| match_code(after, word_list("forms_cw_comma_courts"), false))
            .or_else(|| match_code(after, word_list("forms_cw_bare_courts"), false))
    };
    if let Some(code) = code {
        anchor.span.end += ws_before + code.len();
        reading.fields.court_text = Some(code.to_owned());
        reading.court.clone_from(&reading.fields.court_text);
    }
}

fn extend_treaty_span(value: &str, hit: &mut Hit) {
    let w_start = window_start(value, hit.start, 140);
    let before = &value[w_start..hit.start];
    let open_re = form_re!("forms.treaty.open");
    if let Some(caps) = open_re.captures(before) {
        let start = caps.name("clause").map_or_else(|| caps.get(0).unwrap().start(), |c| c.start());
        if !crate::text::has_blank_line(&before[start..]) { hit.start = w_start + start; }
    }
    if let Some(m) = form_re!("forms.treaty.in-force")
        .find(&value[hit.end..window_end(value, hit.end, 80)]) { hit.end += m.end(); }
}

fn extend_eu_case_ecli(value: &str, hit: &Hit) -> Option<Hit> {
    let (matched, mut start, mut end) = (&value[hit.clone()], hit.start, hit.end);
    if matched.starts_with("EU:") || matched.starts_with("ECLI:") {
        let ws = line_window_start(value, hit.start, 96);
        if let Some(m) = form_re!("forms.eu-case.prefix").find(&value[ws..hit.start]) {
            let ns = ws + m.start();
            start = ns - usize::from(ns > 0 && value.as_bytes()[ns - 1] == b'(' && value[ns..hit.start].contains(')'));
        }
    } else if let Some(m) = form_re!("forms.eu-case.ecli-tail").find(&value[hit.end..line_window_end(value, hit.end, 72)]) {
        end = hit.end + m.end();
        if m.as_str().starts_with(')') && !matched.contains('(') {
            if start > 0 && value.as_bytes()[start - 1] == b'(' { start -= 1; } else { end = hit.end; }
        }
    }
    let bare = matched.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("case ")) && start == hit.start && end == hit.end;
    if !bare && start > 0 && value.as_bytes().get(start - 1) == Some(&b'(') && value.as_bytes().get(end) == Some(&b')') {
        (start, end) = (start - 1, end + 1);
    }
    (start < hit.start || end > hit.end).then_some(start..end)
}

#[inline]
fn is_simple_case_routing(core: &str) -> bool {
    if !core.is_ascii() { return false; }
    let b = core.as_bytes();
    let v_end = count_digits(b, 0, usize::MAX);
    let mid_start = skip_ws(b, v_end);
    let p_len = b.iter().rev().take_while(|c| c.is_ascii_digit()).count();
    if !(1..=4).contains(&v_end) || mid_start == v_end || !(1..=7).contains(&p_len) || b.len() - p_len <= mid_start {
        return false;
    }
    let mid_end = skip_ascii_ws_back(b, b.len() - p_len);
    if mid_end == b.len() - p_len || mid_end <= mid_start || !b[mid_start].is_ascii_alphabetic() { return false; }
    let mid = &b[mid_start..mid_end];
    if !mid.iter().all(|c| c.is_ascii_alphanumeric() || matches!(*c, b'.' | b' ' | b'\t' | b'\r' | b'\n')) { return false; }
    let (mut pos, mut tok_idx, mut last_tok) = (0usize, 0usize, &[][..]);
    while let Some(c) = mid[pos..].iter().position(|b| !b.is_ascii_whitespace()) {
        pos += c;
        let start = pos;
        while pos < mid.len() && !mid[pos].is_ascii_whitespace() { pos += 1; }
        let tok = &mid[start..pos];
        if tok.iter().all(u8::is_ascii_digit)
            || (tok_idx > 0 && matches!(last_tok, b"2d" | b"3d" | b"4th" | b"2D" | b"3D" | b"4TH"))
        { return false; }
        (last_tok, tok_idx) = (tok, tok_idx + 1);
    }
    true
}

/// A core's occurrence family, not its registry identity.
pub(super) fn occurrence_family(core: &str) -> Family {
    if journal_core(core) { return (Authority::Journal, "journal_grammar"); }
    if is_simple_case_routing(core) { return (Authority::Case, "provider_routing"); }
    if let Some(c) = crate::classify::ROUTING.captures(core).filter(|c| c.get(0).is_some_and(|m| m.range() == (0..core.len()))) {
        return if c.name("ca_statute").is_some() { (Authority::Statute, "provider_statute_routing") }
            else { (Authority::Case, "provider_routing") };
    }
    if super::anchors::is_reporter_splitter_whole(core) { return (Authority::Case, "reporter_grammar"); }
    (if crate::text::contains_ascii_ci(core, b"canlii") { Authority::Case } else { Authority::Unknown }, "citation_grammar")
}

pub(super) fn warm() {
    index::warm();
    for form in FORMS.iter().filter(|f| f.id != "cite.url") { form.grammar(); }
}
