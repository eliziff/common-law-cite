//! Deterministic source splitter preserving document delimiters and prose.

use crate::find::{LINK_LEAD as LINK, ONLINE_SOURCE as URL};
use crate::prefilter::Screened;
use crate::text;
use legal_grammar::{CompiledEcmascriptGrammar, CompiledGrammar};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, sync::LazyLock};

mod fields;

pub(crate) use fields::kind_authority;
use fields::{bare_link, extract_fields};

macro_rules! pattern {
    (linear; $($name:ident => $id:literal),+ $(,)?) => {
        $(pub(super) static $name: LazyLock<Screened<CompiledEcmascriptGrammar>> = LazyLock::new(|| Screened::linear($id));)+
    };
    ($($name:ident => $id:literal),+ $(,)?) => {
        $(pub(super) static $name: LazyLock<Screened<CompiledGrammar>> = LazyLock::new(|| Screened::backtracking($id));)+
    };
}
pattern! {
    linear;
    ONLINE_ADDRESS => "cite.url.online-unbracketed", PURE_REFERENCE => "ref.pure.splitter",
    SIGNAL => "signal.prefix.splitter", PARAGRAPH => "pinpoint.para.splitter",
    SECTION => "pinpoint.section.splitter", PAGE => "pinpoint.page.splitter",
    AGGRESSIVE_SIGNAL => "signal.aggressive", CROSS_REFERENCE => "ref.cross-reference",
    QUOTED => "cite.quoted", NAMED_CODE => "title.named-code", EMBEDDED => "signal.embedded.splitter",
    VERSUS => "party.versus-leading", SHORT_SIGNAL => "signal.short-form.splitter",
    CONJOINED_SHORT => "ref.conjoined-short-form", CONJUNCTION_END => "boundary.conjunction-ending",
    PROVISION_START => "provision.source-leading", PIN_SEPARATOR => "pinpoint.list-separator",
    PIN_NUMBER => "pinpoint.number.splitter", PROVISION_VALUE => "pinpoint.provision-value",
    ESSAY => "title.essay-collection", IBID => "ref.ibid.splitter",
    AUTHORS => "ref.author-separator.comma", CONTINUATION => "pinpoint.continuation.splitter",
    ABBREV_END => "boundary.abbreviation.splitter", COMPANY_END => "boundary.company.splitter",
}
static CASE_START_RE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(concat!(
    r"(?:^|[^0-9A-Za-z_])(?:R\.?[ \t\r\n\x{00a0}]+v\.?|Reference[ \t\r\n\x{00a0}]+re|In[ \t\r\n\x{00a0}]+re",
    r"|[A-Z][A-Za-z'\x{2019}().& -]{1,70}[ \t\r\n\x{00a0}]+(?:v\.?|c))[ \t\r\n\x{00a0}]+"
)).expect("case start regex"));
static LEGAL_TITLE_RE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(concat!(
    r"(?:^|[^A-Za-z0-9_])(?:(?:and\s+)?the\s+)?[A-Z][A-Za-z\x{2019}'() -]{1,100}",
    r"\s+(?:Act|Code|Rules?|Regulations?|Convention|Treaty)(?:[^A-Za-z0-9_]|$)"
)).expect("legal title regex"));
pattern! {
    SOURCE_SIGNAL => "signal.source", SENTENCE => "boundary.sentence.splitter",
    CONJUNCTION => "boundary.conjunction",
    NOTE_REF => "ref.note-reference", QUOTED_AUTHOR => "ref.quoted-work-author",
}

pub(crate) type Cited = (usize, usize, usize, &'static str);

/// The finder's citations as the splitter takes them: a part holding one is of its kind, and no cut falls inside one.
pub(crate) fn cited_extents(citations: &[crate::Citation]) -> Vec<Cited> {
    use crate::model::{Authority, Form, Format};
    // A supra, ibid or short form names a source cited before; it is none of its own.
    citations.iter().filter(|citation| citation.form == Form::Full).filter_map(|citation| {
        let kind = match citation.authority {
            Authority::Case => if citation.format == Some(Format::Neutral) { "neutral" } else { "reporter" },
            Authority::Statute | Authority::Regulation | Authority::Constitution
            | Authority::CourtRule | Authority::Treaty | Authority::Bill => "statute",
            // A periodical's volume, or a volumeless secondary work (working paper, dated work, manuscript).
            Authority::Journal => "journal",
            Authority::Book | Authority::BookChapter | Authority::ParliamentaryPaper
            | Authority::GovernmentDocument | Authority::Debate => "book",
            Authority::Webpage => "url",
            _ => return None,
        };
        let from = citation.style.as_ref().map_or(citation.span.start, |style| style.start.min(citation.span.start));
        Some((from, citation.span.start, citation.span.end, kind))
    }).scan(0, |previous_end, (from, start, end, kind)| {
        // A title never reaches back over the citation before it.
        let from = from.max((*previous_end).min(start));
        *previous_end = end;
        Some((from, start, end, kind))
    }).collect()
}
// A clause made only of an ibid or supra and its pinpoint; narrower than the splitter grammar, so subsection
// parentheses, extra signal verbs and mixed citing clauses continue through the ordinary recall splitter.
static PURE_CLAUSE: LazyLock<regex::Regex> = LazyLock::new(||
    legal_grammar::compile_rust_table_entry("source.pure-reference-clause").expect("pure reference clause"));

fn collapsed_chars_gt(text: &str, max_chars: usize) -> bool {
    let (mut count, mut in_ws) = (0usize, true);
    for ch in text.chars() {
        let ws = text::javascript_whitespace(ch);
        if !ws || !in_ws {
            count += 1;
            if count > max_chars { return true; }
        }
        in_ws = ws;
    }
    false
}

/// Up to four pure ibid/supra clauses in <= 400 chars, or `None` to fall back to the recall splitter.
pub fn pure_reference_parts(note: &str) -> Option<Vec<SourcePart>> {
    if collapsed_chars_gt(note, 400) || !crate::short_forms::is_reference(note) { return None; }
    let mut cursor = 0;
    let clauses = note.split(';').map(|clause| {
        let start = cursor + clause.len() - clause.trim_start().len();
        cursor += clause.len() + 1;
        let trimmed = clause.trim();
        (!trimmed.is_empty() && PURE_CLAUSE.is_match(clause)).then(|| SourcePart::reference(start, trimmed))
    }).collect::<Option<Vec<_>>>()?;
    (clauses.len() <= 4).then_some(clauses)
}

static DOUBLE_QUOTED_TITLE: LazyLock<regex::Regex> = LazyLock::new(||
    legal_grammar::compile_rust_table_entry("source.title.double-quoted").expect("double-quoted title"));
static SINGLE_QUOTED_TITLE: LazyLock<regex::Regex> = LazyLock::new(||
    legal_grammar::compile_rust_table_entry("source.title.single-quoted").expect("single-quoted title"));

/// The quoted titles a secondary-source citation writes, double-quoted first, each once.
pub fn quoted_titles(text: &str) -> Vec<String> {
    let key = |value: &str| legal_text::folded_words(value).join(" ");
    let mut seen = BTreeSet::new();
    [&*DOUBLE_QUOTED_TITLE, &*SINGLE_QUOTED_TITLE].into_iter()
        .flat_map(|pattern| pattern.captures_iter(text).map(|found| found[1].trim().to_owned()))
        .filter(|title| !title.is_empty() && !key(title).is_empty() && seen.insert(key(title)))
        .collect()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct SourcePart {
    pub start: usize,
    pub end: usize,
    pub text: String,
    #[serde(default)]
    #[cfg_attr(feature = "binding-types", ts(as = "Option<Vec<String>>", optional))]
    pub anchors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_url: Option<String>,
    #[serde(default = "default_jurisdiction_priority")]
    #[cfg_attr(feature = "binding-types", ts(as = "Option<Vec<String>>", optional))]
    pub jurisdiction_priority: Vec<String>,
    #[serde(default)]
    #[cfg_attr(feature = "binding-types", ts(as = "Option<Vec<(usize, usize)>>", optional))]
    pub anchor_spans: Vec<(usize, usize)>,
    #[serde(default)]
    pub fields: SourceFields,
}

pub(crate) fn default_jurisdiction_priority() -> Vec<String> { vec!["ca".into()] }

pub(crate) fn us_jurisdiction(priority: &[String]) -> bool {
    priority.iter().any(|place| place == "us" || place.starts_with("us-") || place.starts_with("us:"))
}

impl SourcePart {
    /// Whether the part is read with the US forms: its jurisdiction priority names the US.
    pub fn us_forms(&self) -> bool { us_jurisdiction(&self.jurisdiction_priority) }

    /// A reference part written `text` at `start`, its jurisdictions its note's.
    fn new(start: usize, text: &str, anchors: Vec<String>, anchor_spans: Vec<(usize, usize)>) -> Self {
        Self { start, end: start + text.len(), text: text.into(), anchors, resolved_url: None,
            jurisdiction_priority: Vec::new(), anchor_spans, fields: SourceFields::default() }
    }

    fn reference(start: usize, text: &str) -> Self { Self::new(start, text, vec!["reference".into()], Vec::new()) }

    /// The part's fields, read from `citations` inside the part.
    fn read_fields(&mut self, citations: &[crate::Citation], sorted_cites: bool, full_fields: bool) {
        let slice = if sorted_cites { &citations[citations.partition_point(|c| c.span.start < self.start)..] } else { citations };
        let cited: Vec<_> = slice.iter().take_while(|c| !sorted_cites || c.span.start <= self.end)
            .filter(|c| c.form != crate::Form::Unknown && self.start <= c.span.start && c.span.end <= self.end).collect();
        self.fields = fields::extract_fields_inner(&self.text, &self.anchors, &cited, full_fields);
    }
}

/// The fields of each part a host named without them (no status: no split read it), read as it enters.
pub(crate) fn read_host_fields(parts: &mut [SourcePart]) {
    for part in parts.iter_mut().filter(|part| part.fields.status.is_empty()) {
        let priority = if part.jurisdiction_priority.is_empty() { default_jurisdiction_priority() } else { part.jurisdiction_priority.clone() };
        let citations = crate::find::find(&part.text, &crate::Options { jurisdiction_priority: priority, relaxed: true, ..Default::default() });
        let cited = citations.iter().filter(|citation| citation.form != crate::Form::Unknown).collect::<Vec<_>>();
        part.fields = extract_fields(&part.text, &part.anchors, &cited);
    }
}

/// Split supplied note text in document coordinates.
pub fn split_notes(text: &str, notes: &[crate::NoteRange],
    citations: &[crate::Citation], jurisdiction_priority: &[String]) -> Vec<SourcePart> {
    split_notes_inner(text, notes, citations, jurisdiction_priority, true)
}

pub(crate) fn split_notes_inner(text: &str, notes: &[crate::NoteRange],
    citations: &[crate::Citation], jurisdiction_priority: &[String], include_anchor_spans: bool) -> Vec<SourcePart> {
    if notes.is_empty() { return Vec::new(); }
    let mut cited = cited_extents(citations);
    cited.sort_unstable_by_key(|c| (c.0, c.1, c.2));
    let mut parts = Vec::new();
    let leads_with_ibid = |note: &crate::NoteRange| text.get(note.start..note.end)
        .is_some_and(|value| value.trim_start().to_ascii_lowercase().starts_with("ibid"));
    for (index, note) in notes.iter().enumerate() {
        if note.start > note.end || !text.is_char_boundary(note.start)
            || !text.is_char_boundary(note.end) || note.end > text.len() { continue; }
        // Only the recall splitter runs here; pure-reference notes skip unless immediately after another ibid.
        let value = &text[note.start..note.end];
        let after_ibid = index > 0 && leads_with_ibid(note) && leads_with_ibid(&notes[index - 1]);
        let selected = if after_ibid { None } else { pure_reference_parts(value) }.unwrap_or_else(|| {
            let lo = cited.partition_point(|&(from, _, _, _)| from < note.start);
            let within: Vec<_> = cited[lo..].iter().take_while(|&&(from, _, _, _)| from <= note.end)
                .filter(|&&(_, _, end, _)| end <= note.end)
                .map(|&(from, start, end, kind)| (from - note.start, start - note.start, end - note.start, kind))
                .collect();
            split_with(value, true, us_jurisdiction(jurisdiction_priority), true, &within, include_anchor_spans).parts});
        for mut part in selected {
            part.jurisdiction_priority = jurisdiction_priority.to_vec();
            (part.start, part.end) = (part.start + note.start, part.end + note.start);
            for (s, e) in &mut part.anchor_spans { (*s, *e) = (*s + note.start, *e + note.start); }
            parts.push(part);
        }
    }
    parts.sort_by_key(|part| (part.start, part.end));
    let sorted_cites = citations.windows(2).all(|w| w[0].span.start <= w[1].span.start);
    merge_split_citations(text, notes, &mut parts, citations, sorted_cites);
    for part in &mut parts { part.read_fields(citations, sorted_cites, include_anchor_spans); }
    parts
}

/// A note splitter's tiers keep a citation whole: two parts of one note are one
/// where a citation the finder found runs across the cut between them.
/// `parts[at]` running on through the part after it, with that part's anchors and jurisdictions.
fn join_next(text: &str, parts: &mut Vec<SourcePart>, at: usize) {
    let right = parts.remove(at + 1);
    let left = &mut parts[at];
    left.end = right.end;
    left.text = text[left.start..left.end].into();
    for anchor in right.anchors { if !left.anchors.contains(&anchor) { left.anchors.push(anchor); } }
    left.anchor_spans.extend(right.anchor_spans);
    for place in right.jurisdiction_priority {
        if !left.jurisdiction_priority.contains(&place) { left.jurisdiction_priority.push(place); }
    }
}

struct PrefixMax<'a, T> {
    items: &'a [T],
    max_ends: Vec<usize>,
}

impl<'a, T> PrefixMax<'a, T> {
    fn new(items: &'a [T], sorted: bool, end: impl Fn(&T) -> usize) -> Self {
        let mut mx = 0usize;
        let max_ends = if sorted { items.iter().map(|x| { mx = mx.max(end(x)); mx }).collect() } else { Vec::new() };
        Self { items, max_ends }
    }

    fn find_crossing(&self, start_lt: usize, end_gt: usize, last: bool,
        start: impl Fn(&T) -> usize, end: impl Fn(&T) -> usize) -> Option<&'a T> {
        if self.max_ends.is_empty() {
            let mut it = self.items.iter().filter(|x| start(x) < start_lt && end(x) > end_gt);
            return if last { it.next_back() } else { it.next() };
        }
        let (mut k, mut best) = (self.items.partition_point(|x| start(x) < start_lt), None);
        while k > 0 && self.max_ends[k - 1] > end_gt {
            k -= 1;
            if end(&self.items[k]) > end_gt {
                if !last { return Some(&self.items[k]); }
                best = Some(&self.items[k]);
            }
        }
        best
    }
}

fn merge_split_citations(text: &str, notes: &[crate::NoteRange], parts: &mut Vec<SourcePart>,
    citations: &[crate::Citation], sorted_cites: bool) {
    let disjoint_sorted_notes = notes.windows(2).all(|w| w[0].end <= w[1].start);
    let cite_idx = PrefixMax::new(citations, sorted_cites, |c| c.span.end);
    let mut index = 1;
    while index < parts.len() {
        let (left, right) = (&parts[index - 1], &parts[index]);
        let same_note = if disjoint_sorted_notes {
            let k = notes.partition_point(|note| note.end < right.end);
            notes.get(k).is_some_and(|note| note.start <= left.start && right.end <= note.end)
        } else {
            notes.iter().any(|note| note.start <= left.start && right.end <= note.end)
        };
        let crosses_cite = same_note && cite_idx
            .find_crossing(left.end, right.start, false, |c| c.span.start, |c| c.span.end).is_some();
        if crosses_cite {
            join_next(text, parts, index - 1);
        } else { index += 1; }
    }
}

#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct SourceSplit {
    pub status: &'static str,
    pub parts: Vec<SourcePart>,
    pub delimiters: Vec<(usize, usize, String)>,
    pub reasons: Vec<&'static str>,
}

/// A part's extracted fields (empty when omitted by a host).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
#[serde(default)]
pub struct SourceFields {
    #[cfg_attr(feature = "binding-types", ts(as = "Option<String>", optional))]
    pub status: String,
    pub corrected: String,
    pub kind: String,
    #[cfg_attr(feature = "binding-types", ts(as = "Option<String>", optional))]
    pub link_candidate: String,
    pub pinpoint_fragments: Vec<String>,
    pub page_pinpoints: Vec<String>,
    pub bare_citation: String,
    pub citation_with_style: String,
    pub short_form: String,
    #[cfg_attr(feature = "binding-types", ts(as = "Option<Vec<String>>", optional))]
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct FragmentLocator {
    #[cfg_attr(feature = "binding-types", ts(type = "\"paragraph\" | \"section\""))]
    pub kind: &'static str,
    pub label: String,
}

/// Parse `par12` / `sec6(1)(c)` / `sec6subsec1` fragment locators.
pub fn fragment_locator(fragment: &str) -> Option<FragmentLocator> {
    let fragment = &fragment[..fragment.find([':', '&', '#', '?']).unwrap_or(fragment.len())];
    let (kind, label) = fragment.strip_prefix("par").map(|label| ("paragraph", label.to_owned()))
        .or_else(|| fragment.strip_prefix("sec").map(|label| ("section", match label.split_once("subsec") {
            Some((section, subsection)) => format!("{section}({subsection})"),
            None => label.to_owned(),
        })))?;
    (!label.is_empty() && !label.contains(['\n', '\r', '\u{2028}', '\u{2029}'])).then_some(FragmentLocator { kind, label })
}

type Anchor = (usize, usize, &'static str);
type Boundary = (usize, usize, &'static str);

pub(super) fn matches(pattern: &Screened<CompiledEcmascriptGrammar>, text: &str) -> bool { pattern.is_match_screened(text) }

pub(super) fn full_match(pattern: &Screened<CompiledEcmascriptGrammar>, text: &str) -> bool {
    pattern.find_screened(text).is_some_and(|found| found.start() == 0 && found.end() == text.len())
}

fn anchors_in(start: usize, end: usize, cited: &[Cited]) -> Vec<Anchor> {
    let mut deduped: Vec<Anchor> = Vec::new();
    for &(_, left, right, kind) in cited {
        if start <= left && right <= end {
            let item = (left - start, right - start, kind);
            if let Some(previous) = deduped.last_mut().filter(|previous| item.0 < previous.1) {
                if item.1 - item.0 > previous.1 - previous.0 { *previous = item; }
            } else { deduped.push(item); }
        }
    }
    deduped
}

/// Whether `text[start..end]` holds a source anchor from `cited`.
fn has_anchor_in(start: usize, end: usize, cited: &[Cited]) -> bool {
    if cited.len() > 8 && cited.windows(2).all(|w| w[0].1 <= w[1].1) {
        let lo = cited.partition_point(|&(_, left, _, _)| left < start);
        return cited[lo..].iter().take_while(|&&(_, left, _, _)| left <= end).any(|&(_, _, right, _)| right <= end);
    }
    cited.iter().any(|&(_, left, right, _)| start <= left && right <= end)
}

#[inline]
fn is_word_char_before(text: &str, pos: usize) -> bool {
    if pos == 0 { return false; }
    let b = text.as_bytes()[pos - 1];
    if b < 0x80 { is_ascii_word_byte(b) }
    else { text[..pos].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_') }
}

use crate::text::{is_ascii_word_byte, is_recent_year_bytes, skip_ws_bytes as skip_source_ws};

fn bt_spans(p: &Screened<CompiledGrammar>, text: &str) -> Vec<(usize, usize)> {
    if !p.may_match(text) { return Vec::new(); }
    p.find_iter(text).filter_map(|r| r.ok()).map(|m| (m.start(), m.end())).collect()
}

const LEGAL_TITLES: &[&str] = &["Act", "Code", "Rule", "Regulation", "Convention", "Treaty"];

fn trim_lead_boundary(text: &str, mut s: usize, e: usize) -> usize {
    if s < e && !text[s..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
        s += text[s..].chars().next().map_or(0, char::len_utf8);
    }
    s
}

fn has_case_cue(text: &str) -> bool {
    [" v", " c", "\tv", "\tc", "\nv", "\nc", "\u{a0}v", "\u{a0}c", " re", "\tre", "\nre", "\u{a0}re"]
        .iter().any(|k| text.contains(k))
}

fn find_case_starts_linear(text: &str) -> Vec<(usize, usize)> {
    if !has_case_cue(text) { return Vec::new(); }
    let (mut out, mut pos) = (Vec::new(), 0);
    while let Some(m) = CASE_START_RE.find_at(text, pos) {
        let s = trim_lead_boundary(text, m.start(), m.end());
        out.push((s, m.end()));
        pos = m.end().max(pos + 1);
    }
    out
}

fn has_case_start_linear(text: &str) -> bool {
    has_case_cue(text) && CASE_START_RE.is_match(text)
}

fn scan_legal_titles(text: &str, first_only: bool) -> Vec<(usize, usize)> {
    if !LEGAL_TITLES.iter().any(|k| text.contains(k)) { return Vec::new(); }
    let trim_bounds = |s: &str, mut a: usize, mut b: usize| {
        if a < b && !s[a..].starts_with(|c: char| c.is_ascii_alphabetic()) {
            a += s[a..].chars().next().map_or(0, char::len_utf8);
        }
        if a < b && !s[..b].ends_with(|c: char| c.is_ascii_alphabetic()) {
            b -= s[..b].chars().next_back().map_or(0, char::len_utf8);
        }
        (a, b)
    };
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(m) = LEGAL_TITLE_RE.find_at(text, pos) {
        let (s, e) = trim_bounds(text, m.start(), m.end());
        if s < e {
            out.push((s, e));
            if first_only { return out; }
        }
        pos = e.max(pos + 1);
    }
    out
}

/// Pure-Rust scanner matching secondary citations `(Title (…YYYY),/./;/at)`.
fn scan_secondary(text: &str, first_only: bool) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let (mut out, mut min_start) = (Vec::new(), 0usize);
    for close in memchr::memchr_iter(b')', bytes) {
        if close < 5 || !is_recent_year_bytes(bytes, close - 4) { continue; }
        let mut end = close + 1;
        let ws = skip_source_ws(bytes, end);
        if bytes.get(ws) == Some(&b'[') {
            if let Some(rel) = memchr::memchr(b']', &bytes[ws + 1..]).filter(|&r| r >= 1) { end = ws + 2 + rel; }
        }
        let wt = skip_source_ws(bytes, end);
        let tail_end = if wt >= bytes.len() { bytes.len() }
            else if matches!(bytes[wt], b',' | b'.' | b';') { wt + 1 }
            else if wt > end && bytes.get(wt..wt + 2) == Some(b"at")
                && !bytes.get(wt + 2).is_some_and(|&b| is_ascii_word_byte(b)) { wt + 2 }
            else { continue };
        let (mut p, mut items, mut open) = (close - 4, 0usize, None);
        while p > min_start && items <= 160 {
            let pb = bytes[p - 1];
            if pb == b'(' { open = Some(p - 1); break; }
            if pb == b')' {
                let Some(io) = (min_start..p - 1).rev().take_while(|&k| bytes[k] != b')').find(|&k| bytes[k] == b'(') else { break };
                p = io;
            } else { p -= if pb < 0x80 { 1 } else { text[..p].chars().next_back().unwrap().len_utf8() }; }
            items += 1;
        }
        let Some(open) = open else { continue };
        let (mut q, mut chars, mut best) = (open, 0usize, None);
        while q > min_start && chars < 221 {
            let pb = bytes[q - 1];
            let (ch, step) = if pb < 0x80 { (pb as char, 1) } else {
                let c = text[..q].chars().next_back().unwrap();
                (c, c.len_utf8())
            };
            if matches!(ch, '.' | ';') { break; }
            q -= step;
            chars += 1;
            if ch.is_ascii_uppercase() && chars >= 3 && !is_word_char_before(text, q) { best = Some(q); }
        }
        if let Some(s) = best {
            out.push((s, tail_end));
            if first_only { return out; }
            min_start = tail_end;
        }
    }
    out
}

fn has_secondary_pre(text: &str) -> bool {
    text.as_bytes().contains(&b')') && text.as_bytes().contains(&b'(') && text::has_year_bytes(text.as_bytes())
}

/// Exact source-grammar anchors for connecting a discovered full citation to
/// a split part. This does not alter the splitter's boundary decisions.
fn anchor_spans(text: &str, found: &[Anchor]) -> Vec<(usize, usize)> {
    let mut spans = found.iter().map(|&(start, end, _)| (start, end)).collect::<Vec<_>>();
    if has_secondary_pre(text) { spans.extend(scan_secondary(text, false)); }
    if text.as_bytes().contains(&b'"') || text.contains('\u{201c}') {
        spans.extend(QUOTED.find_all(text).map(|f| (f.start(), f.end())));
    }
    spans.sort_unstable();
    spans.dedup();
    spans
}

fn part(text: &str, start: usize, end: usize, strict: bool, cited: &[Cited], include_anchor_spans: bool) -> Option<SourcePart> {
    let raw = &text[start..end];
    let value = raw.trim();
    if value.is_empty() { return None; }
    let start = start + raw.len() - raw.trim_start().len();
    let pure_reference = (text::contains_ascii_ci(value, b"ibid") || text::contains_ascii_ci(value, b"supra"))
        && full_match(&PURE_REFERENCE, value);
    let found = if pure_reference { Vec::new() } else { anchors_in(start, start + value.len(), cited) };
    let kinds = if pure_reference { vec!["reference".into()] } else {
        if strict && (found.is_empty() || found.windows(2).any(|pair| {
            let gap = &value[pair[0].1..pair[1].0];
            gap.trim() != "," && !(pair[1].2 == "url" && full_match(&LINK, gap))
        })) { return None; }
        found.iter().map(|(_, _, kind)| (*kind).to_owned()).collect()
    };
    let anchor_spans = if include_anchor_spans {
        anchor_spans(value, &found).into_iter().map(|(left, right)| (start + left, start + right)).collect()
    } else { Vec::new() };
    Some(SourcePart::new(start, value, kinds, anchor_spans))
}

fn quote_ranges(text: &str) -> Vec<(usize, usize)> {
    let (bytes, mut spans, mut open) = (text.as_bytes(), Vec::new(), None);
    for pos in memchr::memchr2_iter(b'"', 0xE2, bytes) {
        let next = match bytes[pos] {
            b'"' => open.is_none(),
            0xE2 if bytes.get(pos + 1..pos + 3) == Some(&[0x80, 0x9C]) => true,
            0xE2 if bytes.get(pos + 1..pos + 3) == Some(&[0x80, 0x9D]) => false,
            _ => continue,
        };
        if next && open.is_none() { open = Some(pos); }
        else if !next { if let Some(s) = open.take() { spans.push((s, pos)); } }
    }
    if let Some(s) = open { spans.push((s, text.len())); }
    spans
}

fn dot_matches(pattern: &Screened<CompiledEcmascriptGrammar>, text: &str, dot_pos: usize) -> bool {
    text.as_bytes().get(dot_pos) == Some(&b'.') && matches(pattern, &text[..=dot_pos])
}

/// Single-pass O(N) computation of innermost enclosing `(open, close)` for every `;` in `text`.
fn semicolon_enclosures(text: &str) -> Vec<(usize, Option<(usize, usize)>)> {
    let bytes = text.as_bytes();
    let (mut semis, mut pairs, mut straight_open) = (Vec::new(), Vec::new(), None::<usize>);
    let mut stacks: [Vec<usize>; 3] = Default::default(); // 0: (), 1: [], 2: “”
    fn push_pair(pairs: &mut Vec<(usize, Option<usize>)>, open: usize) -> usize {
        pairs.push((open, None));
        pairs.len() - 1
    }
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b';' => semis.push((i, [stacks[0].last().copied(), stacks[1].last().copied(), stacks[2].last().copied(), straight_open])),
            b'(' | b'[' => stacks[usize::from(b == b'[')].push(push_pair(&mut pairs, i + 1)),
            b')' | b']' => if let Some(id) = stacks[usize::from(b == b']')].pop() { pairs[id].1 = Some(i); },
            b'"' => match straight_open.take() {
                Some(id) => pairs[id].1 = Some(i),
                None => straight_open = Some(push_pair(&mut pairs, i + 1)),
            },
            0xE2 if bytes.get(i + 1..i + 3) == Some(&[0x80, 0x9C]) => stacks[2].push(push_pair(&mut pairs, i + 3)),
            0xE2 if bytes.get(i + 1..i + 3) == Some(&[0x80, 0x9D]) => if let Some(id) = stacks[2].pop() { pairs[id].1 = Some(i); },
            _ => {}
        }
    }
    semis.into_iter().map(|(pos, ids)| {
        let best = ids.into_iter().flatten()
            .filter_map(|id| pairs[id].1.map(|close| (pairs[id].0, close)))
            .max_by_key(|&(open, _)| open);
        (pos, best)
    }).collect()
}

struct NoteHints {
    has_digit: bool, has_quote: bool, has_squote: bool, has_year: bool, has_legal_title: bool, has_secondary: bool,
    first_supra: std::cell::Cell<Option<usize>>, has_ref: bool, has_cross_ref: bool, has_named_code: bool, has_case_start: bool,
}

impl NoteHints {
    fn new(text: &str, has_case_start: bool) -> Self {
        let bytes = text.as_bytes();
        let has_digit = bytes.iter().any(u8::is_ascii_digit);
        let has_quote = memchr::memchr(b'"', bytes).is_some() || memchr::memmem::find(bytes, "\u{201c}".as_bytes()).is_some();
        let has_squote = memchr::memchr(b'\'', bytes).is_some()
            || memchr::memmem::find(bytes, "\u{2018}".as_bytes()).is_some();
        let has_year = has_digit && crate::short_forms::names_year(text);
        let has_legal_title = LEGAL_TITLES.iter().any(|k| text.contains(k));
        let has_secondary = has_year && memchr::memchr(b')', bytes).is_some() && memchr::memchr(b'(', bytes).is_some();
        let has_supra_or_ibid = crate::text::contains_ascii_ci(text, b"supra") || crate::text::contains_ascii_ci(text, b"ibid");
        let has_cross_ref = (has_supra_or_ibid || crate::text::contains_ascii_ci(text, b"note"))
            && matches(&CROSS_REFERENCE, text);
        let has_named_code = (crate::text::contains_ascii_ci(text, b"code") || crate::text::contains_ascii_ci(text, b"rule"))
            && matches(&NAMED_CODE, text);
        Self {
            has_digit, has_quote, has_squote, has_year, has_legal_title, has_secondary,
            first_supra: std::cell::Cell::new(None), has_ref: has_supra_or_ibid, has_cross_ref, has_named_code, has_case_start,
        }
    }

    #[inline]
    fn may_have_supra(&self, text: &str, end: usize) -> bool {
        let first = self.first_supra.get().unwrap_or_else(|| {
            let val = crate::short_forms::supra_position(text).unwrap_or(usize::MAX);
            self.first_supra.set(Some(val));
            val});
        first < end
    }
}

struct RecallCtx<'a> { text: &'a str, cited: &'a [Cited], hints: NoteHints }

impl<'a> RecallCtx<'a> {
    fn evidence(&self, start: usize, end: usize) -> bool {
        let (slice, h) = (&self.text[start..end], &self.hints);
        has_anchor_in(start, end, self.cited) || (h.has_cross_ref && matches(&CROSS_REFERENCE, slice))
            || (h.may_have_supra(self.text, end) && crate::short_forms::supra_position(slice).is_some())
            || (h.has_quote && (slice.contains('"') || slice.contains('\u{201c}')) && matches(&QUOTED, slice))
            || (h.has_squote && slice.contains(',') && (slice.contains('\'') || slice.contains('\u{2018}'))
                && SINGLE_QUOTED_TITLE.captures_iter(slice).any(|found|
                    slice[..found.get(0).unwrap().start()].trim_end().ends_with(',')
                        && found[1].split_whitespace().count() >= 2))
            || (h.has_year && crate::short_forms::names_year(slice)
                && ((h.has_case_start && has_case_start_linear(slice)) || (slice.contains(',') && matches(&PAGE, slice))))
            || (h.has_secondary && has_secondary_pre(slice) && !scan_secondary(slice, true).is_empty())
            || (h.has_legal_title && LEGAL_TITLES.iter().any(|k| slice.contains(k)) && !scan_legal_titles(slice, true).is_empty())
            || (h.has_named_code && matches(&NAMED_CODE, slice)) || (h.has_digit
                && matches!(slice.trim_start().as_bytes().first(), Some(b's' | b'S' | b'r' | b'R' | b'a' | b'A'))
                && matches(&PROVISION_START, slice))
    }

    /// Text that may cite: a source anchor or other evidence, a case name, an ibid/supra, a pinpoint, a leading
    /// signal, or any number (a year, volume, page or provision that a source the grammar does not know writes).
    fn cites(&self, start: usize, end: usize) -> bool {
        let (slice, h) = (&self.text[start..end], &self.hints);
        (h.has_digit && slice.bytes().any(|b| b.is_ascii_digit())) || self.evidence(start, end)
            || (h.has_ref && crate::short_forms::is_reference(slice))
            || (h.has_case_start && has_case_start_linear(slice))
            || (h.has_digit && (matches(&PARAGRAPH, slice) || matches(&SECTION, slice) || matches(&PAGE, slice)))
            || matches(&SIGNAL, slice)
    }

    /// Text that names a source, not only a cross-reference or a title: a source anchor, a case name or an ibid/supra.
    fn cites_source(&self, start: usize, end: usize) -> bool {
        has_anchor_in(start, end, self.cited) || (self.hints.has_case_start && has_case_start_linear(&self.text[start..end]))
            || (self.hints.has_ref && crate::short_forms::is_reference(&self.text[start..end]))
    }

    /// A semicolon divides a note splitter's tier rows where it stands outside brackets and quotes, or
    /// inside them between two sources ("(Lafrance c Nicol, 2017 QCCQ 11602; Prudhomme c Prudhomme, 2019 QCCS 64)").
    fn tier_semicolon(&self, position: usize, enc: Option<(usize, usize)>) -> bool {
        enc.is_none_or(|(open, close)| {
            let left_start = self.text[open..position].rfind(';').map_or(open, |semi| open + semi + 1);
            let right_end = self.text[position + 1..close].find(';').map_or(close, |semi| position + 1 + semi);
            self.cites_source(left_start, position) && self.cites_source(position + 1, right_end)
        })
    }

    fn push_evidenced(&self, boundaries: &mut Vec<Boundary>, pos: usize, reason: &'static str) {
        let (start, end) = (segment_start(boundaries, pos, false), segment_end(boundaries, pos, self.text.len(), false));
        if self.evidence(start, pos) && self.evidence(pos, end) { boundaries.push((pos, pos, reason)); }
    }
}

fn segment_start(boundaries: &[Boundary], position: usize, inclusive: bool) -> usize {
    boundaries.iter().filter(|(l, r, _)| (if inclusive { *l <= position } else { *l < position }) && *r <= position)
        .map(|(_, r, _)| *r).max().unwrap_or(0)
}

fn segment_end(boundaries: &[Boundary], position: usize, length: usize, inclusive: bool) -> usize {
    boundaries.iter().filter(|(l, _, _)| if inclusive { *l >= position } else { *l > position })
        .map(|(l, _, _)| *l).min().unwrap_or(length)
}

/// Where the lowercase words standing before a position begin, when other text precedes them ("…109-116
/// and |" → "…109-116 |and"); the position itself when none do.
fn connective_start(text: &str, position: usize) -> usize {
    let mut start = position;
    loop {
        let before = text[..start].trim_end_matches([' ', '\u{a0}']);
        let word = before.rfind(|c: char| !(c.is_lowercase() || c == '’' || c == '\'')).map_or(0, |index|
            index + before[index..].chars().next().map_or(0, char::len_utf8));
        if word == before.len() || !before[..word].ends_with([' ', '\u{a0}']) || before[..word].trim().is_empty() { return start; }
        start = word;
    }
}

/// `tiered`: a note splitter's tier ([`split_notes`]): only a semicolon outside
/// brackets and quotes divides, a sentence that cites nothing stays with the
/// source that follows it, and a note reference starts a frame only at a
/// capitalized name ("Jordan, supra note 2", not "supra note 2").
fn recall_boundaries(text: &str, extended_us: bool, cited: &[Cited], tiered: bool) -> Vec<Boundary> {
    let case_starts = find_case_starts_linear(text);
    let ctx = RecallCtx { text, cited, hints: NoteHints::new(text, !case_starts.is_empty()) };
    let quote_spans = quote_ranges(text);
    let in_quotes = |pos: usize| {
        let idx = quote_spans.partition_point(|&(_, e)| e < pos);
        idx < quote_spans.len() && quote_spans[idx].0 < pos
    };
    let mut boundaries: Vec<Boundary> = if memchr::memchr(b';', text.as_bytes()).is_none() {
        Vec::new()
    } else if tiered {
        semicolon_enclosures(text).into_iter().filter(|&(index, enc)| ctx.tier_semicolon(index, enc))
            .map(|(index, _)| (index, index + 1, "semicolon")).collect()
    } else {
        memchr::memchr_iter(b';', text.as_bytes()).map(|i| (i, i + 1, "semicolon")).collect()
    };
    let sentences = bt_spans(&SENTENCE, text).into_iter().filter(|&(start, _)| !in_quotes(start))
        .filter(|&(start, end)| {
            !dot_matches(&ABBREV_END, text, start)
                && !(dot_matches(&COMPANY_END, text, start) && VERSUS.find_screened(&text[end..text::window_end(text, end, 24)])
                    .is_some_and(|matched| matched.start() == 0))
        }).map(|(_, end)| end).collect::<Vec<_>>();
    let cited_by_left = cited.len() > 8 && cited.windows(2).all(|w| w[0].1 <= w[1].1);
    let left_idx = PrefixMax::new(cited, cited_by_left, |c| c.2);
    let cited_slice_from = |pos: usize| {
        if cited_by_left { &cited[cited.partition_point(|&(_, l, _, _)| l < pos)..] } else { cited }
    };
    let cited_starts_book = |pos: usize| cited_slice_from(pos).iter()
        .take_while(|&&(_, left, _, _)| !cited_by_left || left == pos)
        .any(|&(_, left, _, kind)| left == pos && kind == "book");
    for (&start, end) in sentences.iter().zip(sentences.iter().copied().skip(1).chain([text.len()])) {
        if extended_us && left_idx.find_crossing(start, start, false, |c| c.1, |c| c.2).is_some() { continue; }
        // A book's publication facts belong to the title before them, whatever it ends with ("eds, Is Two-Tier
        // Health Care the Future? (Ottawa: University of Ottawa Press, 2020)").
        if cited_starts_book(start) { continue; }
        let previous = boundaries.iter().map(|&(_, right, _)| right).filter(|&right| right <= start).max().unwrap_or(0);
        if !text[..start].trim().is_empty() && ctx.evidence(start, end)
            && !(tiered && !ctx.cites(previous, start) && ctx.cites_source(start, end)) {
            boundaries.push((start, start, "new_citation_sentence"));
        }
    }
    let mut hard: Vec<usize> = boundaries.iter().flat_map(|&(left, right, _)| [left, right]).chain([0, text.len()]).collect();
    hard.sort_unstable();
    hard.dedup();
    for found in AGGRESSIVE_SIGNAL.find_all(text) {
        if in_quotes(found.start()) { continue; }
        let left = hard[hard.partition_point(|&p| p <= found.start()) - 1];
        let right = hard[hard.partition_point(|&p| p < found.end())];
        let before = &text[left..found.start()];
        let continues = before.trim_start().starts_with("At [") || (ctx.hints.has_digit && matches(&SECTION, before));
        if (continues || ctx.evidence(left, found.start()) || (ctx.hints.has_year && crate::short_forms::names_year(before)))
            && (ctx.evidence(found.start(), right)
                || (before.trim_end().ends_with('(') && ctx.hints.has_digit && matches(&PAGE, &text[found.start()..right]))) {
            boundaries.push((found.start(), found.start(), "source_signal"));
        }
    }
    for &(position, _) in &case_starts {
        if in_quotes(position) { continue; }
        let prefix = &text[..position];
        let tail = prefix.char_indices().rev().nth(11).map_or(prefix, |(start, _)| &prefix[start..]);
        if prefix.ends_with('(') || matches(&CONJUNCTION_END, tail) { continue; }
        ctx.push_evidenced(&mut boundaries, position, "new_case_frame");
    }
    if ctx.hints.has_quote {
        for (position, f_end) in bt_spans(&QUOTED_AUTHOR, text).into_iter().skip(1) {
            if text[f_end..].starts_with('"') && in_quotes(f_end) { continue; }
            ctx.push_evidenced(&mut boundaries, position, "new_author_title_frame");
        }
    }
    if ctx.hints.has_digit && text::contains_ascii_ci(text, b"note") {
        for (mut position, _) in bt_spans(&NOTE_REF, text).into_iter().skip(1) {
            if tiered && text[position..].starts_with(|c: char| c.is_lowercase()) {
                let Some(name) = text[..position].trim_end().strip_suffix(',') else { continue };
                let start = name.rfind(',').map_or(0, |comma| comma + 1);
                let start = start + name[start..].len() - name[start..].trim_start().len();
                if start <= segment_start(&boundaries, position, false)
                    || !name[start..].starts_with(|c: char| c.is_uppercase())
                { continue; }
                position = start;
            }
            if ctx.evidence(segment_start(&boundaries, position, false), position) {
                boundaries.push((position, position, "new_note_reference"));
            }
        }
    }
    if cited.is_empty() && matches(&SHORT_SIGNAL, text) {
        if let Some(found) = CONJOINED_SHORT.find_screened(text) {
            boundaries.push((found.start(), found.start(), "conjoined_short_form"));
        }
    }
    for (position, conj_end) in bt_spans(&CONJUNCTION, text) {
        if in_quotes(position) { continue; }
        let start = segment_start(&boundaries, position, false);
        let name_word = |word: &str| word.starts_with(char::is_uppercase)
            && (word.chars().all(|c| c.is_alphabetic() || "'’-".contains(c))
                || word.len() <= 3 && word.ends_with('.') && word[..word.len() - 1].chars().all(char::is_uppercase));
        let mut words = text[start..position].trim_end().rsplit(char::is_whitespace);
        if !text[position..].starts_with('&') && !text[conj_end..].starts_with("the ") && words.clone().next().is_some_and(name_word) {
            let (mut name, mut lead) = (position, None);
            for word in words.by_ref().filter(|w| !w.is_empty()) {
                if !name_word(word) { lead = Some(word); break; }
                name = word.as_ptr() as usize - text.as_ptr() as usize;
            }
            if let Some(article) = lead.filter(|word| matches!(*word, "the" | "a" | "an")) {
                name = article.as_ptr() as usize - text.as_ptr() as usize;
            }
            let end = segment_end(&boundaries, position, text.len(), false);
            if lead.is_some_and(|word| word.chars().all(char::is_lowercase)) && name > start
                && ctx.evidence(start, name) && ctx.evidence(name, end)
            {
                boundaries.push((name, name, "conjoined_citation"));
            }
            continue;
        }
        if text[position..].starts_with('&') && !cited.iter().any(|&(_, left, right, _)| start <= left && right <= position && {
            let tail = text[right..position].trim_matches([' ', ',', '\u{a0}']);
            tail.is_empty() || tail.len() > 1 && tail.starts_with('(') && tail.ends_with(')')
                && !tail[1..tail.len() - 1].contains(['(', ')'].as_slice())
        }) { continue; }
        let case = if start == 0 || !text.as_bytes()[start - 1].is_ascii_alphanumeric() {
            case_starts.iter().rev()
                .find(|&&(cs, ce)| start <= cs && ce <= position && text[ce..].starts_with(char::is_uppercase))
                .map(|&(_, ce)| ce)
        } else {
            find_case_starts_linear(&text[start..position]).into_iter()
                .filter(|&(_, end)| text[start + end..].starts_with(char::is_uppercase)).last().map(|(_, end)| start + end)
        };
        if case.is_some_and(|after| !cited.iter().any(|&(_, left, right, _)| left < position && after < right)) { continue; }
        let end = segment_end(&boundaries, position, text.len(), false);
        let first = if cited_by_left {
            cited_slice_from(position).iter().take_while(|&&(_, left, _, _)| left < end).next()
        } else {
            cited.iter().filter(|&&(_, left, _, _)| position <= left && left < end).min_by_key(|&&(_, left, _, _)| left)
        };
        if first.is_some_and(|&(_, _, _, kind)| kind == "book") && cited.iter()
            .filter(|&&(_, left, right, _)| start <= left && right <= position).map(|&(_, _, right, _)| right)
            .chain(crate::short_forms::reference_ends(&text[start..position]).map(|end| start + end)).max()
            .is_none_or(|right| text[right..position].contains(['"', '“'].as_slice())) { continue; }
        if ctx.evidence(start, position) && ctx.evidence(position, end) {
            boundaries.push((position, position, "conjoined_citation"));
        }
    }
    let legal: Vec<usize> = if ctx.hints.has_legal_title {
        scan_legal_titles(text, false).into_iter().map(|(p, _)| p)
            .filter(|&p| !in_quotes(p) && text[..p].rfind('[') <= text[..p].rfind(']')).collect()
    } else { Vec::new() };
    for &position in &legal {
        let start = segment_start(&boundaries, position, false);
        if legal.iter().any(|&prior| start <= prior && prior < position) {
            ctx.push_evidenced(&mut boundaries, position, "new_legal_source_frame");
        }
    }
    if !boundaries.is_empty() {
        let mut semicolons: Vec<usize> = boundaries.iter().filter(|(l, r, _)| r > l).map(|(l, _, _)| *l).collect();
        semicolons.sort_unstable();
        semicolons.dedup();
        boundaries.sort_unstable();
        if !semicolons.is_empty() {
            boundaries.retain(|&(l, r, _)| l != r || (semicolons.binary_search(&l).is_err()
                && l.checked_sub(1).is_none_or(|p| semicolons.binary_search(&p).is_err())));
        }
        boundaries.dedup_by(|next, cur| next.0 == cur.0 && next.1 == cur.1);
    }
    boundaries
}

/// The recall-first split also reads the text's citations with the finder ([`cited_extents`]).
pub fn split(text: &str, recall_first: bool, jurisdiction_priority: &[String]) -> SourceSplit {
    let citations = crate::find::find(text, &crate::Options { jurisdiction_priority: jurisdiction_priority.to_vec(), relaxed: true, ..Default::default() });
    split_cited(text, recall_first, jurisdiction_priority, &citations)
}

/// [`split`] on the citations read in `text` already.
pub(crate) fn split_cited(text: &str, recall_first: bool, jurisdiction_priority: &[String], citations: &[crate::Citation]) -> SourceSplit {
    let mut result = split_with(text, recall_first, us_jurisdiction(jurisdiction_priority), false, &cited_extents(citations), true);
    let sorted_cites = citations.windows(2).all(|w| w[0].span.start <= w[1].span.start);
    for part in &mut result.parts {
        part.jurisdiction_priority = jurisdiction_priority.to_vec();
        part.read_fields(citations, sorted_cites, true);
    }
    result
}

/// With a note splitter's tier rules when `tiered` ([`recall_boundaries`]); `cited`, the finder's citations.
fn split_with(text: &str, recall_first: bool, extended_us: bool, tiered: bool, cited: &[Cited], include_anchor_spans: bool) -> SourceSplit {
    let abstain = |reason| SourceSplit { status: "abstain", parts: Vec::new(), delimiters: Vec::new(), reasons: vec![reason] };
    if text.trim().is_empty() { return abstain("empty"); }
    let boundaries = if recall_first {
        // A citation the finder read whole is one source: a cut between its style and its core's end moves to where
        // it begins ("…section 112 of the | Mines and Minerals Act, RSA 2000, c M-17").
        // Listed after a comma, the words leading into it go with it ("…, c O-6, | the Oil Sands Conservation Act").
        let begins = |from: usize| {
            let lead = connective_start(text, from);
            if text[..lead].trim_end().ends_with(',') && text[lead..from].split_whitespace().count() <= 2 { lead } else { from }
        };
        let cited_sorted_from = cited.len() > 8 && cited.windows(2).all(|w| w[0].0 <= w[1].0);
        let from_idx = PrefixMax::new(cited, cited_sorted_from, |c| c.2);
        let mut boundaries = recall_boundaries(text, extended_us, cited, tiered).into_iter().map(|(left, right, reason)| {
                if left == right {
                    if let Some(&(from, ..)) = from_idx.find_crossing(left, left, cited_sorted_from, |c| c.0, |c| c.2) {
                        let b = begins(from);
                        return (b, b, reason);
                    }
                }
                (left, right, reason)
            }).collect::<Vec<_>>();
        // A statute with its own title after another, with nothing dividing them, is a source of its own.
        for pair in cited.windows(2) {
            let (&(_, _, previous_end, previous), &(from, start, _, kind)) = (&pair[0], &pair[1]);
            if previous == "statute" && kind == "statute" && from < start
                && !boundaries.iter().any(|&(left, _, _)| previous_end <= left && left <= from) {
                boundaries.push((begins(from), begins(from), "new_cited_source"));
            }
        }
        boundaries.sort_unstable();
        boundaries.dedup_by_key(|&mut (left, right, _)| (left, right));
        boundaries
    } else {
        let top = crate::find::top_level(text);
        let mut boundaries = text.match_indices(';').filter(|(position, _)| top[*position])
            .map(|(position, _)| (position, position + 1, "top_level_semicolon")).collect::<Vec<_>>();
        for found in SOURCE_SIGNAL.captures_all(text) {
            let found = found.expect("source signal");
            let position = found.name("sentence").or_else(|| found.name("inline")).unwrap().start();
            if !top[position] { continue; }
            let (start, end) = (segment_start(&boundaries, position, true), segment_end(&boundaries, position, text.len(), true));
            if part(text, start, position, true, cited, false).is_some() && part(text, position, end, true, cited, false).is_some() {
                boundaries.push((position, position, "explicit_source_signal"));
            }
        }
        boundaries.sort_unstable();
        if boundaries.is_empty() {
            return if full_match(&PURE_REFERENCE, text) {
                SourceSplit { status: "deterministic_complete", parts: vec![part(text, 0, text.len(), true, cited, include_anchor_spans).unwrap()],
                    delimiters: Vec::new(), reasons: vec!["pure_reference"] }
            } else { abstain("no_supported_boundary") };
        }
        boundaries
    };
    // A tier's row begins with the words that lead into its source ("and Riley Olstead, …", "as added by
    // Justice Statute Amendments Act, …"), not after them.
    let boundaries = if tiered {
        boundaries.into_iter().map(|(l, r, reason)| {
            if l == r { let p = connective_start(text, l); (p, p, reason) } else { (l, r, reason) }
        }).collect()
    } else { boundaries };
    let starts = std::iter::once(0).chain(boundaries.iter().map(|(_, right, _)| *right));
    let ends = boundaries.iter().map(|(left, _, _)| *left).chain([text.len()]);
    let mut parts = Vec::new();
    for (start, end) in starts.zip(ends) {
        match part(text, start, end, !recall_first, cited, include_anchor_spans) {
            Some(part) => parts.push(part),
            None if !recall_first => return abstain("unconsumed_or_ambiguous_clause"),
            None => {}
        }
    }
    if parts.is_empty() { return abstain("empty_parts"); }
    // Pinpoints written after a semicolon, with or without the short form, are the citation's before them
    // ("2031 ONSC 42 at paras 9–11; 15 [Alder]").
    if recall_first {
        let mut index = 1;
        while index < parts.len() {
            let (left, right) = (&parts[index - 1], &parts[index]);
            if text[left.end..right.start].trim() == ";" && matches(&CONTINUATION, &right.text)
                && left.anchors.iter().any(|kind| matches!(kind.as_str(), "neutral" | "reporter" | "statute" | "journal" | "book")) {
                join_next(text, &mut parts, index - 1);
            } else { index += 1; }
        }
    }
    let delimiters = parts.windows(2).map(|p| (p[0].end, p[1].start, text[p[0].end..p[1].start].to_owned())).collect();
    let reasons: Vec<&'static str> = if recall_first {
        let mut r = Vec::new();
        for (_, _, reason) in boundaries { if !r.contains(&reason) { r.push(reason); } }
        if r.is_empty() { r.push("single_citation_or_prose"); }
        r
    } else {
        ["top_level_semicolon", "explicit_source_signal"].into_iter()
            .filter(|&r| boundaries.iter().any(|(_, _, used)| *used == r)).collect()
    };
    SourceSplit { status: "deterministic_complete", parts, delimiters, reasons }
}


/// What a part cites, in the caller's offsets: a recognized "citation", or the "bare"
/// citation or "link" of a source the finder does not recognize. Prose is never one.
/// `link` is the URL the citation writes, when it writes one; `citation` is the index of a
/// citation the caller supplied.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct Reference {
    pub start: usize,
    pub end: usize,
    pub text: String,
    pub form: &'static str,
    pub authority: crate::Authority,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "binding-types", ts(optional))]
    pub link: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "binding-types", ts(optional))]
    pub citation: Option<usize>,
}

/// A split part that cites, with what it cites.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct ReferencePart { pub part: SourcePart, pub references: Vec<Reference> }

/// Authority references, built on the note split: the parts that cite. `citations` share the parts' offsets; without them
/// each part is read on its own, and `measure` counts a prefix of a part's text in those offsets.
pub fn references(parts: &[SourcePart], citations: Option<&[crate::Citation]>, measure: impl Fn(&str) -> usize) -> Vec<ReferencePart> {
    use crate::Authority;
    let link_in = |text: &str| URL.find_screened(text).map(|found| bare_link(found.as_str()).to_owned());
    parts.iter().filter_map(|part| {
        let at = |byte: usize| part.start + measure(&part.text[..byte]);
        let cited = |citation: &crate::Citation, start, end, index| Reference { start, end,
            text: citation.span.text.clone(), form: "citation", authority: citation.authority,
            link: citation.fields.url.clone().or_else(|| link_in(&citation.full_span.text)), citation: index };
        let mut references = match citations {
            Some(citations) => citations.iter().filter(|citation| citation.form != crate::Form::Unknown
                && citation.span.start < part.end && part.start < citation.span.end)
                .map(|citation| cited(citation, citation.span.start, citation.span.end, Some(citation.index)))
                .collect::<Vec<_>>(),
            None => crate::extract(&part.text, &crate::Options { resolve: false, relaxed: true, ..Default::default() }).iter()
                .filter(|citation| citation.form != crate::Form::Unknown)
                .map(|citation| cited(citation, at(citation.span.start), at(citation.span.end), None)).collect(),
        };
        // A source the finder misses cites through its grammar anchors: its bare citation,
        // or its link when a link is all it has, else the anchors' own extent.
        if references.is_empty() && !part.anchors.is_empty() {
            let fields = &part.fields;
            let linked = part.anchors.iter().all(|anchor| anchor == "url");
            let core = if linked { fields.link_candidate.clone() } else { fields.bare_citation.clone() };
            let span = part.text.find(core.as_str()).filter(|_| !core.is_empty())
                .map(|start| (start, start + core.len())).or_else(|| {
                    let &(first, _) = part.anchor_spans.first()?;
                    let last = part.anchor_spans.iter().map(|&(_, end)| end).max()?;
                    Some((first.saturating_sub(part.start), last.saturating_sub(part.start)))});
            let authority = kind_authority(&fields.kind).unwrap_or(if linked { Authority::Webpage } else { Authority::Unknown });
            references.extend(span.map(|(start, end)| Reference { start: at(start), end: at(end),
                text: part.text[start..end].into(), form: if linked { "link" } else { "bare" }, authority,
                link: (fields.link_candidate != "other").then(|| fields.link_candidate.clone()), citation: None }));
        }
        (!references.is_empty()).then(|| ReferencePart { part: part.clone(), references })
    }).collect()
}

pub fn extract_text_fields(text: &str, extended_us: bool) -> SourceFields {
    let value = text.trim();
    let priority = if extended_us { vec!["us".into()] } else { default_jurisdiction_priority() };
    let citations = crate::find::find(value, &crate::Options { jurisdiction_priority: priority, relaxed: true, ..Default::default() });
    let anchors = cited_extents(&citations).into_iter().map(|(_, _, _, kind)| kind.to_owned()).collect::<Vec<_>>();
    let refs = citations.iter().filter(|citation| citation.form != crate::Form::Unknown).collect::<Vec<_>>();
    extract_fields(value, &anchors, &refs)
}

/// Whether a span of prose between two citations names an intervening unparsed authority
/// (case style, secondary work, or legal title) using the same grammars as the note splitter.
pub(crate) fn has_intervening_authority(text: &str) -> bool {
    has_case_start_linear(text) || (has_secondary_pre(text) && !scan_secondary(text, true).is_empty())
        || (LEGAL_TITLES.iter().any(|k| text.contains(k)) && !scan_legal_titles(text, true).is_empty())
}

pub(crate) fn warm() {
    crate::warm_statics!(
        PURE_CLAUSE, DOUBLE_QUOTED_TITLE, SINGLE_QUOTED_TITLE;
        screened
        URL, ONLINE_ADDRESS, PURE_REFERENCE, LINK, SIGNAL, SOURCE_SIGNAL, PARAGRAPH, SECTION, PAGE,
        AGGRESSIVE_SIGNAL, CROSS_REFERENCE, QUOTED, NAMED_CODE, EMBEDDED, VERSUS, SHORT_SIGNAL,
        CONJOINED_SHORT, CONJUNCTION_END, PROVISION_START, PIN_SEPARATOR, PIN_NUMBER, PROVISION_VALUE,
        ESSAY, IBID, AUTHORS, SENTENCE, CONJUNCTION, ABBREV_END, COMPANY_END, NOTE_REF, QUOTED_AUTHOR);
    LazyLock::force(&CASE_START_RE);
    LazyLock::force(&LEGAL_TITLE_RE);
}
