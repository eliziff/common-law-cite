//! Deterministic source splitter. Source boundaries are independent of
//! citation extents: delimiters and prose remain part of the input document.

use crate::find::{LINK_LEAD as LINK, ONLINE_SOURCE as URL};
use crate::prefilter::Screened;
use legal_grammar::{CompiledEcmascriptGrammar, CompiledGrammar};
use serde::{Deserialize, Serialize};
use std::{collections::{BTreeMap, BTreeSet}, sync::LazyLock};

mod fields;

pub(crate) use fields::kind_authority;
use fields::{bare_link, extract_fields};

// Each with the literals its matches contain, so a text that holds none of them is passed over.
macro_rules! pattern {
    (linear; $($name:ident => $id:literal),+ $(,)?) => {$(
        pub(super) static $name: LazyLock<Screened<CompiledEcmascriptGrammar>> =
            LazyLock::new(|| Screened::linear($id));
    )+};
    ($($name:ident => $id:literal),+ $(,)?) => {$(
        pub(super) static $name: LazyLock<Screened<CompiledGrammar>> =
            LazyLock::new(|| Screened::backtracking($id));
    )+};
}
pattern! {
    linear;
    ONLINE_ADDRESS => "cite.url.online-unbracketed",
    PURE_REFERENCE => "ref.pure.splitter",
    SIGNAL => "signal.prefix.splitter",
    PARAGRAPH => "pinpoint.para.splitter",
    SECTION => "pinpoint.section.splitter",
    PAGE => "pinpoint.page.splitter",
    AGGRESSIVE_SIGNAL => "signal.aggressive",
    CROSS_REFERENCE => "ref.cross-reference",
    QUOTED => "cite.quoted",
    NAMED_CODE => "title.named-code",
    EMBEDDED => "signal.embedded.splitter",
    ABBREVIATION => "boundary.abbreviation.splitter",
    COMPANY => "boundary.company.splitter",
    VERSUS => "party.versus-leading",
    SHORT_SIGNAL => "signal.short-form.splitter",
    CONJOINED_SHORT => "ref.conjoined-short-form",
    CONJUNCTION_END => "boundary.conjunction-ending",
    PROVISION_START => "provision.source-leading",
    PIN_SEPARATOR => "pinpoint.list-separator",
    PIN_NUMBER => "pinpoint.number.splitter",
    PROVISION_VALUE => "pinpoint.provision-value",
    ESSAY => "title.essay-collection",
    IBID => "ref.ibid.splitter",
    AUTHORS => "ref.author-separator.comma",
    CONTINUATION => "pinpoint.continuation.splitter",
}
pattern! {
    SOURCE_SIGNAL => "signal.source",
}

/// A citation the finder read: from its style to the end of its core, its core, and the anchor its authority makes.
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
    }).collect::<Vec<_>>().into_iter().scan(0, |previous_end, (from, start, end, kind)| {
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
        let ws = crate::text::javascript_whitespace(ch);
        if !ws || !in_ws {
            count += 1;
            if count > max_chars { return true; }
        }
        in_ws = ws;
    }
    false
}

/// A note made only of ibid/supra references, at most four semicolon clauses in at most 400 characters, as one
/// reference part per clause (in the note's offsets); none when any clause needs the ordinary splitter.
pub fn pure_reference_parts(note: &str) -> Option<Vec<SourcePart>> {
    if collapsed_chars_gt(note, 400) || !crate::short_forms::is_reference(note) { return None; }
    let mut cursor = 0;
    let clauses = note.split(';').map(|clause| {
        let start = cursor + clause.len() - clause.trim_start().len();
        cursor += clause.len() + 1;
        (!clause.trim().is_empty() && PURE_CLAUSE.is_match(clause)).then(|| SourcePart::reference(start, clause.trim()))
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
        .flat_map(|pattern| pattern.captures_iter(text).map(|found| found[1].trim().to_owned()).collect::<Vec<_>>())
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
    /// The part's link after host retrieval, before reference resolution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_url: Option<String>,
    #[serde(default = "default_jurisdiction_priority")]
    #[cfg_attr(feature = "binding-types", ts(as = "Option<Vec<String>>", optional))]
    pub jurisdiction_priority: Vec<String>,
    /// Exact source-grammar anchors in the same coordinate system as start/end.
    #[serde(default)]
    #[cfg_attr(feature = "binding-types", ts(as = "Option<Vec<(usize, usize)>>", optional))]
    pub anchor_spans: Vec<(usize, usize)>,
    /// The part's fields, read once its text is settled, where the split makes it; a part a host names itself
    /// without them has them read where it enters ([`read_host_fields`]).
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
    fn reference(start: usize, text: &str) -> Self {
        SourcePart { start, end: start + text.len(), text: text.into(), anchors: vec!["reference".into()], resolved_url: None,
            jurisdiction_priority: Vec::new(), anchor_spans: Vec::new(), fields: SourceFields::default() }
    }

    /// The part's fields, once its text, anchors and jurisdictions are settled. Those fields read the finder's
    /// `citations` inside the part.
    fn read_fields(&mut self, citations: &[crate::Citation], sorted_cites: bool, full_fields: bool) {
        let slice = if sorted_cites {
            let start_idx = citations.partition_point(|citation| citation.span.start < self.start);
            &citations[start_idx..]
        } else {
            citations
        };
        let cited = slice
            .iter()
            .take_while(|citation| !sorted_cites || citation.span.start <= self.end)
            .filter(|citation| {
                citation.form != crate::Form::Unknown
                    && self.start <= citation.span.start
                    && citation.span.end <= self.end
            })
            .collect::<Vec<_>>();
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

/// Split supplied note text in its original document coordinates. The splitter's part boundaries are independent of
/// citation extents; it keeps whole what split rows keep whole: a semicolon inside brackets or quotes, a sentence that
/// cites nothing with what follows it, and a supra with its name; and a row begins with the words that lead into its
/// source ("and …", "as added by …").
pub fn split_notes(text: &str, notes: &[crate::NoteRange],
    citations: &[crate::Citation], jurisdiction_priority: &[String]) -> Vec<SourcePart> {
    split_notes_inner(text, notes, citations, jurisdiction_priority, true)
}

pub(crate) fn split_notes_inner(text: &str, notes: &[crate::NoteRange],
    citations: &[crate::Citation], jurisdiction_priority: &[String], include_anchor_spans: bool) -> Vec<SourcePart> {
    let mut cited = cited_extents(citations);
    cited.sort_unstable_by_key(|c| (c.0, c.1, c.2));
    let mut parts = Vec::new();
    let leads_with_ibid = |note: &crate::NoteRange| text.get(note.start..note.end)
        .is_some_and(|value| value.trim_start().to_ascii_lowercase().starts_with("ibid"));
    for (index, note) in notes.iter().enumerate() {
        if note.start > note.end || !text.is_char_boundary(note.start)
            || !text.is_char_boundary(note.end) || note.end > text.len() { continue; }
        // The pure-reference prefilter keeps each semicolon clause intact;
        // recall splitting applies to notes with other source material.
        let value = &text[note.start..note.end];
        // A leading ibid right after another's note is read by the recall splitter, not the pure-reference shortcut: it may
        // cite on ("Ibid citing St-Cloud, supra note 53 at para 65"), and its rows split so.
        let after_ibid = index > 0 && leads_with_ibid(note) && leads_with_ibid(&notes[index - 1]);
        let pure = if after_ibid { None } else { pure_reference_parts(value) };
        let selected = pure.unwrap_or_else(|| {
            let lo = cited.partition_point(|&(from, _, _, _)| from < note.start);
            let within = cited[lo..]
                .iter()
                .take_while(|&&(from, _, _, _)| from <= note.end)
                .filter(|&&(_, _, end, _)| end <= note.end)
                .map(|&(from, start, end, kind)| (from - note.start, start - note.start, end - note.start, kind))
                .collect::<Vec<_>>();
            split_with(value, true, us_jurisdiction(jurisdiction_priority), true, &within, include_anchor_spans).parts
        });
        for mut part in selected {
            part.jurisdiction_priority = jurisdiction_priority.to_vec();
            part.start += note.start;
            part.end += note.start;
            for (start, end) in &mut part.anchor_spans {
                *start += note.start;
                *end += note.start;
            }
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

fn merge_split_citations(text: &str, notes: &[crate::NoteRange], parts: &mut Vec<SourcePart>,
    citations: &[crate::Citation], sorted_cites: bool) {
    let disjoint_sorted_notes = notes.windows(2).all(|w| w[0].end <= w[1].start);
    let max_cite_end: Vec<usize> = if sorted_cites {
        let mut max_end = 0usize;
        citations.iter().map(|c| { max_end = max_end.max(c.span.end); max_end }).collect()
    } else {
        Vec::new()
    };
    let mut index = 1;
    while index < parts.len() {
        let (left, right) = (&parts[index - 1], &parts[index]);
        let same_note = if disjoint_sorted_notes {
            let k = notes.partition_point(|note| note.end < right.end);
            notes.get(k).is_some_and(|note| note.start <= left.start && right.end <= note.end)
        } else {
            notes.iter().any(|note| note.start <= left.start && right.end <= note.end)
        };
        let crosses_cite = same_note && if sorted_cites {
            let hi = citations.partition_point(|citation| citation.span.start < left.end);
            let mut k = hi;
            let mut found = false;
            while k > 0 && max_cite_end[k - 1] > right.start {
                k -= 1;
                if citations[k].span.end > right.start {
                    found = true;
                    break;
                }
            }
            found
        } else {
            citations.iter().any(|citation| citation.span.start < left.end && right.start < citation.span.end)
        };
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

/// A part's fields as the splitter reads them, kept with the part where it was read (a draft's note parts) and read back
/// from there; a field left out is empty.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
#[serde(default)]
pub struct SourceFields {
    /// Empty for a part a host names without its fields, which are then read where it enters.
    #[cfg_attr(feature = "binding-types", ts(as = "Option<String>", optional))]
    pub status: String,
    pub corrected: String,
    pub kind: String,
    #[cfg_attr(feature = "binding-types", ts(as = "Option<String>", optional))]
    pub link_candidate: String,
    pub pinpoint_fragments: Vec<String>,
    /// Decimal strings retain Python's unbounded integer representation.
    pub page_pinpoints: Vec<String>,
    pub bare_citation: String,
    pub citation_with_style: String,
    pub short_form: String,
    #[cfg_attr(feature = "binding-types", ts(as = "Option<Vec<String>>", optional))]
    pub reasons: Vec<String>,
}

/// The passage a pinpoint fragment ([`SourceFields::pinpoint_fragments`]) names: a paragraph ("par12" names paragraph
/// 12) or a provision ("sec6(1)(c)" names section 6(1)(c)).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct FragmentLocator {
    #[cfg_attr(feature = "binding-types", ts(type = "\"paragraph\" | \"section\""))]
    pub kind: &'static str,
    pub label: String,
}

/// The passage a fragment or a link's anchor names: `par` or `sec`, then the label, on one line, up to a text fragment,
/// a query or another anchor (`par12`; `sec6(1)(c)`; CanLII's `sec6subsec1`, provision `6(1)`); none for another
/// fragment (a page's, or an anchor of another kind).
pub fn fragment_locator(fragment: &str) -> Option<FragmentLocator> {
    let fragment = &fragment[..fragment.find([':', '&', '#', '?']).unwrap_or(fragment.len())];
    let (kind, label) = fragment.strip_prefix("par").map(|label| ("paragraph", label.to_owned()))
        .or_else(|| fragment.strip_prefix("sec").map(|label| ("section", match label.split_once("subsec") {
            Some((section, subsection)) => format!("{section}({subsection})"),
            None => label.to_owned(),
        })))?;
    (!label.is_empty() && !label.contains(['\n', '\r', '\u{2028}', '\u{2029}']))
        .then_some(FragmentLocator { kind, label })
}

type Anchor = (usize, usize, &'static str);
type Boundary = (usize, usize, &'static str);

pub(super) trait SourceMatcher {
    fn is_matched(&self, text: &str) -> bool;
    fn is_full_matched(&self, text: &str) -> bool;
}

impl SourceMatcher for Screened<CompiledGrammar> {
    fn is_matched(&self, text: &str) -> bool {
        self.may_match(text) && self.is_match(text).expect("source grammar match")
    }
    fn is_full_matched(&self, text: &str) -> bool {
        self.may_match(text) && self.find(text).expect("source grammar match")
            .is_some_and(|found| found.start() == 0 && found.end() == text.len())
    }
}

impl SourceMatcher for Screened<CompiledEcmascriptGrammar> {
    fn is_matched(&self, text: &str) -> bool {
        self.is_match_screened(text)
    }
    fn is_full_matched(&self, text: &str) -> bool {
        self.find_screened(text)
            .is_some_and(|found| found.start() == 0 && found.end() == text.len())
    }
}

impl<T: SourceMatcher> SourceMatcher for LazyLock<T> {
    fn is_matched(&self, text: &str) -> bool {
        (**self).is_matched(text)
    }
    fn is_full_matched(&self, text: &str) -> bool {
        (**self).is_full_matched(text)
    }
}

pub(super) fn matches(pattern: &impl SourceMatcher, text: &str) -> bool {
    pattern.is_matched(text)
}

pub(super) fn full_match(pattern: &impl SourceMatcher, text: &str) -> bool {
    pattern.is_full_matched(text)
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
    cited.iter().any(|&(_, left, right, _)| start <= left && right <= end)
}

/// Fast linear/screened helpers for the source splitter's hot boundary and evidence patterns
/// (replaces `fancy_regex` backtracking in `recall_boundaries`, `evidence`, and `anchor_spans`).
fn is_word_char_before(text: &str, pos: usize) -> bool {
    text[..pos].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_')
}

#[inline]
fn skip_source_ws(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() {
        match bytes[pos] {
            b' ' | b'\t' | b'\r' | b'\n' => pos += 1,
            0xC2 if bytes.get(pos + 1) == Some(&0xA0) => pos += 2,
            _ => break,
        }
    }
    pos
}

fn find_sentences_linear(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    for pos in memchr::memchr3_iter(b'.', b'!', b'?', bytes) {
        let end = skip_source_ws(bytes, pos + 1);
        if end == pos + 1 { continue; }
        let after = text[end..].trim_start_matches(['(', '[', '"', '\'', '\u{2018}', '\u{201c}']);
        if after.as_bytes().first().is_some_and(u8::is_ascii_uppercase) {
            out.push((pos, end));
        }
    }
    out
}

fn find_conjunctions_linear(text: &str) -> Vec<(usize, usize)> {
    #[inline]
    fn is_word_b(b: u8) -> bool {
        b.is_ascii_alphanumeric() || b == b'_'
    }
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    for pos in memchr::memchr_iter(b'&', bytes) {
        let end = skip_source_ws(bytes, pos + 1);
        if end > pos + 1 && bytes.get(end).is_some_and(u8::is_ascii_uppercase) {
            out.push((pos, end));
        }
    }
    for kw in [b"and".as_slice(), b"or".as_slice()] {
        for pos in memchr::memmem::find_iter(bytes, kw) {
            if pos > 0 && is_word_b(bytes[pos - 1]) { continue; }
            let kw_end = pos + kw.len();
            if bytes.get(kw_end).is_some_and(|&b| is_word_b(b)) { continue; }
            let end = skip_source_ws(bytes, kw_end);
            if end == kw_end { continue; }
            let after = &text[end..];
            let next = after
                .strip_prefix("the")
                .filter(|r| r.starts_with(char::is_whitespace))
                .map_or(after, str::trim_start);
            if next.as_bytes().first().is_some_and(u8::is_ascii_uppercase) {
                out.push((pos, end));
            }
        }
    }
    if out.len() > 1 {
        out.sort_unstable_by_key(|&(s, _)| s);
    }
    out
}

static CASE_START_PRE: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
    aho_corasick::AhoCorasick::new([" v ", " v.", " v\t", " c ", " c\t", "Reference", "In re"])
        .expect("case start prefilter")
});

fn find_case_starts_linear(text: &str) -> Vec<(usize, usize)> {
    if !CASE_START_PRE.is_match(text) {
        return Vec::new();
    }
    let re = crate::text::re_static!(
        r"(?:R\.?[ \t\r\n\u{00a0}]+v\.?|Reference[ \t\r\n\u{00a0}]+re|In[ \t\r\n\u{00a0}]+re|[A-Z][A-Za-z'\u{2019}().& -]{1,70}[ \t\r\n\u{00a0}]+(?:v\.?|c))[ \t\r\n\u{00a0}]+"
    );
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < text.len() {
        let Some(m) = re.find_at(text, pos) else { break };
        if !is_word_char_before(text, m.start()) {
            out.push((m.start(), m.end()));
            pos = m.end();
        } else {
            let step = text[m.start()..].chars().next().map_or(1, char::len_utf8);
            pos = m.start() + step;
        }
    }
    out
}

fn has_case_start_linear(text: &str) -> bool {
    if !CASE_START_PRE.is_match(text) {
        return false;
    }
    let re = crate::text::re_static!(
        r"(?:R\.?[ \t\r\n\u{00a0}]+v\.?|Reference[ \t\r\n\u{00a0}]+re|In[ \t\r\n\u{00a0}]+re|[A-Z][A-Za-z'\u{2019}().& -]{1,70}[ \t\r\n\u{00a0}]+(?:v\.?|c))[ \t\r\n\u{00a0}]+"
    );
    let mut pos = 0usize;
    while pos < text.len() {
        let Some(m) = re.find_at(text, pos) else { return false };
        if !is_word_char_before(text, m.start()) {
            return true;
        }
        let step = text[m.start()..].chars().next().map_or(1, char::len_utf8);
        pos = m.start() + step;
    }
    false
}

fn has_legal_title_pre(text: &str) -> bool {
    static PRE: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
        aho_corasick::AhoCorasick::new(["Act", "Code", "Rule", "Regulation", "Convention", "Treaty"])
            .expect("legal title prefilter")
    });
    PRE.is_match(text)
}

fn find_word_boundary_linear(re: &regex::Regex, text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < text.len() {
        let Some(m) = re.find_at(text, pos) else { break };
        if !is_word_char_before(text, m.start()) {
            out.push((m.start(), m.end()));
            pos = m.end();
        } else {
            let step = text[m.start()..].chars().next().map_or(1, char::len_utf8);
            pos = m.start() + step;
        }
    }
    out
}

fn has_word_boundary_linear(re: &regex::Regex, text: &str) -> bool {
    let mut pos = 0usize;
    while pos < text.len() {
        let Some(m) = re.find_at(text, pos) else { return false };
        if !is_word_char_before(text, m.start()) {
            return true;
        }
        let step = text[m.start()..].chars().next().map_or(1, char::len_utf8);
        pos = m.start() + step;
    }
    false
}

fn secondary_re() -> &'static regex::Regex {
    crate::text::re_static!(
        r"[A-Z][^.;]{2,220}\((?:[^()]|\([^()]*\)){0,160}(?:17|18|19|20)[0-9]{2}\)(?:[ \t\r\n\u{00a0}]*\[[^\]]+\])?(?:[ \t\r\n\u{00a0}]+at(?-u:\b)|[ \t\r\n\u{00a0}]*[,.;]|[ \t\r\n\u{00a0}]*$)"
    )
}

fn legal_title_re() -> &'static regex::Regex {
    crate::text::re_static!(
        r"(?:(?:and[ \t\r\n\u{00a0}]+)?the[ \t\r\n\u{00a0}]+)?[A-Z][A-Za-z'\u{2019}() -]{1,100}?[ \t\r\n\u{00a0}]+(?:Act|Code|Rules?|Regulations?|Convention|Treaty)(?-u:\b)"
    )
}

fn find_author_linear(text: &str) -> Vec<(usize, usize)> {
    let re = crate::text::re_static!(
        r#"[A-Z][A-Za-zÀ-ÖØ-öø-ÿ\u{0300}-\u{036f}.'\u{2019}\-]*(?:[ \t\r\n\u{00a0}]+(?:&|and|et[ \t\r\n\u{00a0}]+al|[A-Z][A-Za-zÀ-ÖØ-öø-ÿ\u{0300}-\u{036f}.'\u{2019}\-]*)){1,8}[ \t\r\n\u{00a0}]*,?[ \t\r\n\u{00a0}]*["\u{201c}]"#
    );
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < text.len() {
        let Some(m) = re.find_at(text, pos) else { break };
        let qlen = text[..m.end()].chars().next_back().map_or(1, char::len_utf8);
        let end = m.end() - qlen;
        if !is_word_char_before(text, m.start()) {
            out.push((m.start(), end));
            pos = m.end();
        } else {
            let step = text[m.start()..].chars().next().map_or(1, char::len_utf8);
            pos = m.start() + step;
        }
    }
    out
}

fn find_note_start_linear(text: &str) -> Vec<(usize, usize)> {
    let re = crate::text::re_static!(
        r"[A-Za-z][A-Za-zÀ-ÖØ-öø-ÿ\u{0300}-\u{036f}.'\u{2019}\-]*(?:[ \t\r\n\u{00a0}]+(?:[eE][tT][ \t\r\n\u{00a0}]+[aA][lL]|&|[aA][nN][dD]|[A-Za-z][A-Za-zÀ-ÖØ-öø-ÿ\u{0300}-\u{036f}.'\u{2019}\-]*)){0,6}[ \t\r\n\u{00a0}]+[nN][oO][tT][eE][ \t\r\n\u{00a0}]+[0-9]+(?-u:\b)"
    );
    find_word_boundary_linear(re, text)
}

fn has_secondary_pre(text: &str) -> bool {
    text.as_bytes().contains(&b'(') && text.as_bytes().contains(&b')') && crate::text::has_year_bytes(text.as_bytes())
}

/// Exact source-grammar anchors for connecting a discovered full citation to
/// a split part. This does not alter the splitter's boundary decisions.
fn anchor_spans(text: &str, found: &[Anchor]) -> Vec<(usize, usize)> {
    let mut spans = found.iter().map(|&(start, end, _)| (start, end)).collect::<Vec<_>>();
    if has_secondary_pre(text) {
        spans.extend(find_word_boundary_linear(secondary_re(), text));
    }
    if text.as_bytes().contains(&b'"') || text.contains('\u{201c}') {
        spans.extend(QUOTED.find_all(text).map(|found| (found.start(), found.end())));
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
    let pure_reference = (crate::text::contains_ascii_ci(value, b"ibid")
        || crate::text::contains_ascii_ci(value, b"supra")
        || crate::text::contains_ascii_ci(value, b"id.")
        || crate::text::contains_ascii_ci(value, b"id ")
        || crate::text::contains_ascii_ci(value, b"above")
        || crate::text::contains_ascii_ci(value, b"note")
        || value.as_bytes().windows(2).any(|w| matches!(w, b"(n" | b"(N")))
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
    } else {
        Vec::new()
    };
    Some(SourcePart { start, end: start + value.len(), text: value.into(), anchors: kinds,
        jurisdiction_priority: Vec::new(), anchor_spans, resolved_url: None, fields: SourceFields::default() })
}

fn inside_quotes(text: &str, position: usize) -> bool {
    let mut inside = false;
    for character in text[..position].chars() {
        match character { '“' => inside = true, '”' => inside = false, '"' => inside = !inside, _ => {} }
    }
    inside
}

fn evidence(text: &str, start: usize, end: usize, cited: &[Cited]) -> bool {
    let slice = &text[start..end];
    has_anchor_in(start, end, cited)
        || matches(&CROSS_REFERENCE, slice)
        || crate::short_forms::supra_position(slice).is_some()
        || ((slice.contains('"') || slice.contains('\u{201c}')) && matches(&QUOTED, slice))
        || (slice.contains(',') && (slice.contains('\'') || slice.contains('\u{2018}')) && SINGLE_QUOTED_TITLE.captures_iter(slice).any(|found|
            slice[..found.get(0).unwrap().start()].trim_end().ends_with(',') && found[1].split_whitespace().count() >= 2))
        || ((has_case_start_linear(slice) || (slice.contains(',') && matches(&PAGE, slice)))
            && crate::short_forms::names_year(slice))
        || (has_secondary_pre(slice) && has_word_boundary_linear(secondary_re(), slice))
        || (has_legal_title_pre(slice) && has_word_boundary_linear(legal_title_re(), slice))
        || matches(&NAMED_CODE, slice)
        || matches(&PROVISION_START, slice)
}

fn segment_start(boundaries: &[Boundary], position: usize) -> usize {
    boundaries.iter().filter(|(left, right, _)| *left < position && *right <= position)
        .map(|(_, right, _)| *right).max().unwrap_or(0)
}

fn segment_end(boundaries: &[Boundary], position: usize, length: usize) -> usize {
    boundaries.iter().filter(|(left, _, _)| *left > position).map(|(left, _, _)| *left).min().unwrap_or(length)
}

/// Text that may cite: a source anchor or other evidence, a case name, an ibid/supra, a pinpoint, a leading
/// signal, or any number (a year, volume, page or provision that a source the grammar does not know writes).
fn cites(text: &str, start: usize, end: usize, cited: &[Cited]) -> bool {
    let slice = &text[start..end];
    slice.contains(|character: char| character.is_ascii_digit())
        || evidence(text, start, end, cited)
        || crate::short_forms::is_reference(slice)
        || has_case_start_linear(slice)
        || matches(&PARAGRAPH, slice)
        || matches(&SECTION, slice)
        || matches(&PAGE, slice)
        || matches(&SIGNAL, slice)
}

/// Text that names a source, not only a cross-reference or a title: a source anchor, a case name or an ibid/supra.
fn cites_source(text: &str, start: usize, end: usize, cited: &[Cited]) -> bool {
    has_anchor_in(start, end, cited)
        || has_case_start_linear(&text[start..end])
        || crate::short_forms::is_reference(&text[start..end])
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

/// The innermost bracket or quotation around a position that closes after it: the
/// offsets just inside its opening mark and at its closing mark.
fn enclosure(text: &str, position: usize) -> Option<(usize, usize)> {
    let (before, after) = text.split_at(position);
    let pair = |opening: char, closing: char| {
        let mut depth = 0;
        let open = before.char_indices().rev().find(|&(_, character)| {
            if character == closing { depth += 1; } else if character == opening { if depth == 0 { return true; } depth -= 1; }
            false
        })?.0 + opening.len_utf8();
        depth = 0;
        let close = position + after.char_indices().find(|&(_, character)| {
            if character == opening { depth += 1; } else if character == closing { if depth == 0 { return true; } depth -= 1; }
            false
        })?.0;
        Some((open, close))
    };
    let straight = || (before.matches('"').count() % 2 == 1).then(|| Some((before.rfind('"')? + 1, position + after.find('"')?)))?;
    [pair('(', ')'), pair('[', ']'), pair('“', '”'), straight()].into_iter().flatten().max_by_key(|&(open, _)| open)
}

/// A semicolon divides a note splitter's tier rows where it stands outside brackets and quotes, or
/// inside them between two sources ("(Lafrance c Nicol, 2017 QCCQ 11602; Prudhomme c Prudhomme, 2019 QCCS 64)").
fn tier_semicolon(text: &str, position: usize, cited: &[Cited]) -> bool {
    enclosure(text, position).is_none_or(|(open, close)| {
        let left_start = text[open..position].rfind(';').map_or(open, |semi| open + semi + 1);
        let right_end = text[position + 1..close].find(';').map_or(close, |semi| position + 1 + semi);
        cites_source(text, left_start, position, cited) && cites_source(text, position + 1, right_end, cited)
    })
}

/// `tiered`: a note splitter's tier ([`split_notes`]): only a semicolon outside
/// brackets and quotes divides, a sentence that cites nothing stays with the
/// source that follows it, and a note reference starts a frame only at a
/// capitalized name ("Jordan, supra note 2", not "supra note 2").
fn recall_boundaries(text: &str, extended_us: bool, cited: &[Cited], tiered: bool) -> Vec<Boundary> {
    let mut boundaries = text.match_indices(';').filter(|(index, _)| !tiered || tier_semicolon(text, *index, cited))
        .map(|(index, _)| (index, index + 1, "semicolon")).collect::<Vec<_>>();
    let sentences = find_sentences_linear(text).into_iter()
        .filter(|&(start, _)| !inside_quotes(text, start))
        .filter(|&(start, end)| {
            let prefix = &text[..start + 1];
            !matches(&ABBREVIATION, prefix)
                && !(matches(&COMPANY, prefix) && VERSUS.find_screened(&text[end..crate::text::window_end(text, end, 24)])
                    .is_some_and(|matched| matched.start() == 0))
        }).map(|(_, end)| end).collect::<Vec<_>>();
    for (&start, end) in sentences.iter().zip(sentences.iter().copied().skip(1).chain([text.len()])) {
        if extended_us && cited.iter().any(|&(_, left, right, _)| left < start && start < right) { continue; }
        // A book's publication facts belong to the title before them, whatever it ends with ("eds, Is Two-Tier
        // Health Care the Future? (Ottawa: University of Ottawa Press, 2020)").
        if cited.iter().any(|&(_, left, _, kind)| left == start && kind == "book") { continue; }
        let previous = boundaries.iter().map(|&(_, right, _)| right).filter(|&right| right <= start).max().unwrap_or(0);
        if !text[..start].trim().is_empty() && evidence(text, start, end, cited)
            && !(tiered && !cites(text, previous, start, cited) && cites_source(text, start, end, cited)) {
            boundaries.push((start, start, "new_citation_sentence"));
        }
    }
    let hard = boundaries.iter().flat_map(|&(left, right, _)| [left, right])
        .chain([0, text.len()]).collect::<BTreeSet<_>>();
    for found in AGGRESSIVE_SIGNAL.find_all(text) {
        if inside_quotes(text, found.start()) { continue; }
        let left = *hard.range(..=found.start()).next_back().unwrap();
        let right = *hard.range(found.end()..).next().unwrap();
        let before = &text[left..found.start()];
        let continues = before.trim_start().starts_with("At [") || matches(&SECTION, before);
        if (continues || evidence(text, left, found.start(), cited) || crate::short_forms::names_year(before))
            && (evidence(text, found.start(), right, cited)
                || (before.trim_end().ends_with('(') && matches(&PAGE, &text[found.start()..right]))) {
            boundaries.push((found.start(), found.start(), "source_signal"));
        }
    }
    for (f_start, _) in find_case_starts_linear(text) {
        let position = f_start;
        if inside_quotes(text, position) { continue; }
        let prefix = &text[..position];
        let tail = prefix.char_indices().rev().nth(11).map_or(prefix, |(start, _)| &prefix[start..]);
        if prefix.ends_with('(') || matches(&CONJUNCTION_END, tail) { continue; }
        let start = segment_start(&boundaries, position);
        let end = segment_end(&boundaries, position, text.len());
        if evidence(text, start, position, cited) && evidence(text, position, end, cited) {
            boundaries.push((position, position, "new_case_frame"));
        }
    }
    if text.as_bytes().contains(&b'"') || text.contains('\u{201c}') {
        for (position, f_end) in find_author_linear(text).into_iter().skip(1) {
            if text[f_end..].starts_with('"') && inside_quotes(text, f_end) { continue; }
            let start = segment_start(&boundaries, position);
            let end = segment_end(&boundaries, position, text.len());
            if evidence(text, start, position, cited) && evidence(text, position, end, cited) {
                boundaries.push((position, position, "new_author_title_frame"));
            }
        }
    }
    if crate::text::contains_ascii_ci(text, b"note") {
        for (mut position, _) in find_note_start_linear(text).into_iter().skip(1) {
            if tiered && text[position..].starts_with(|c: char| c.is_lowercase()) {
                let Some(name) = text[..position].trim_end().strip_suffix(',') else { continue };
                let start = name.rfind(',').map_or(0, |comma| comma + 1);
                let start = start + name[start..].len() - name[start..].trim_start().len();
                if start <= segment_start(&boundaries, position) || !name[start..].starts_with(|c: char| c.is_uppercase()) { continue; }
                position = start;
            }
            let start = segment_start(&boundaries, position);
            if evidence(text, start, position, cited) {
                boundaries.push((position, position, "new_note_reference"));
            }
        }
    }
    if cited.is_empty() && matches(&SHORT_SIGNAL, text) {
        if let Some(found) = CONJOINED_SHORT.find_screened(text) {
            boundaries.push((found.start(), found.start(), "conjoined_short_form"));
        }
    }
    for (position, conj_end) in find_conjunctions_linear(text) {
        if inside_quotes(text, position) { continue; }
        let start = segment_start(&boundaries, position);
        // An "and" between two capitalized words joins one name's, a body's or its authors' ("Parliamentary Research
        // Branch: Political and Social Affairs Division", "Kerri A Froc and Elizabeth Sheehy"): a citation ends with
        // a number, a bracket or a parenthesis, never such a word. Where prose leads into the name ("… as well as
        // Kerri A Froc and …"), a new source starts with it.
        let name_word = |word: &str| word.starts_with(char::is_uppercase)
            && (word.chars().all(|c| c.is_alphabetic() || "'’-".contains(c))
                || word.len() <= 3 && word.ends_with('.') && word[..word.len() - 1].chars().all(char::is_uppercase));
        let mut words = text[start..position].trim_end().rsplit(char::is_whitespace);
        if !text[position..].starts_with('&') && !text[conj_end..].starts_with("the ") && words.clone().next().is_some_and(name_word) {
            let mut name = position;
            let mut lead = None;
            for word in words.by_ref() {
                if word.is_empty() { continue; }
                if !name_word(word) { lead = Some(word); break; }
                name = word.as_ptr() as usize - text.as_ptr() as usize;
            }
            // An article opens the name it leads ("…, the Marsh and Bog Protection Act, RSA 2031, c M-9").
            if let Some(article) = lead.filter(|word| matches!(*word, "the" | "a" | "an")) {
                name = article.as_ptr() as usize - text.as_ptr() as usize;
            }
            let end = segment_end(&boundaries, position, text.len());
            if lead.is_some_and(|word| word.chars().all(char::is_lowercase)) && name > start
                && evidence(text, start, name, cited) && evidence(text, name, end, cited) {
                boundaries.push((name, name, "conjoined_citation"));
            }
            continue;
        }
        // An "&" joins names (authors, editors, a journal's or a firm's) unless a citation ends just before it, at
        // most its court after it ("2018 BCCA 408 & Cassandro v Glass", "1995 CanLII 9050 (ABKB) & Heritage …").
        if text[position..].starts_with('&') && !cited.iter().any(|&(_, left, right, _)| start <= left && right <= position && {
            let tail = text[right..position].trim_matches([' ', ',', '\u{a0}']);
            tail.is_empty() || tail.len() > 1 && tail.starts_with('(') && tail.ends_with(')')
                && !tail[1..tail.len() - 1].contains(['(', ')'].as_slice())
        }) { continue; }
        // An "and" inside a style of cause ("Singh v Minister of Employment and Immigration, [1985] 1 SCR 177") is
        // the name's: no citation reaches between the case's "v" and it. A statute's chapter ("7 Vict c 12") is no
        // style of cause: the party after its "v" or "c" starts with a capital.
        let case = find_case_starts_linear(&text[start..position]).into_iter()
            .filter(|&(_, end)| text[start + end..].starts_with(char::is_uppercase)).last()
            .map(|(_, end)| start + end);
        if case.is_some_and(|after| !cited.iter().any(|&(_, left, right, _)| left < position && after < right)) { continue; }
        let end = segment_end(&boundaries, position, text.len());
        // Before a book's publication facts, a conjunction is its title's ("eds, Dialogues About Human Rights and Legal
        // Pluralism (Dordrecht: Springer, 2013)") unless a citation is complete before it: an anchor or a supra with no
        // new title after.
        let first = cited.iter().filter(|&&(_, left, _, _)| position <= left && left < end)
            .min_by_key(|&&(_, left, _, _)| left);
        if first.is_some_and(|&(_, _, _, kind)| kind == "book") && cited.iter()
            .filter(|&&(_, left, right, _)| start <= left && right <= position).map(|&(_, _, right, _)| right)
            .chain(crate::short_forms::reference_ends(&text[start..position]).map(|end| start + end)).max()
            .is_none_or(|right| text[right..position].contains(['"', '“'].as_slice())) { continue; }
        if evidence(text, start, position, cited) && evidence(text, position, end, cited) {
            boundaries.push((position, position, "conjoined_citation"));
        }
    }
    let legal = if has_legal_title_pre(text) {
        find_word_boundary_linear(legal_title_re(), text)
            .into_iter()
            .map(|(position, _)| position)
            .filter(|&position| !inside_quotes(text, position) && text[..position].rfind('[') <= text[..position].rfind(']'))
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    for &position in &legal {
        let start = segment_start(&boundaries, position);
        if !legal.iter().any(|&prior| start <= prior && prior < position) { continue; }
        let end = segment_end(&boundaries, position, text.len());
        if evidence(text, start, position, cited) && evidence(text, position, end, cited) {
            boundaries.push((position, position, "new_legal_source_frame"));
        }
    }
    let semicolons = boundaries.iter().filter(|(left, right, _)| right > left)
        .map(|(left, _, _)| *left).collect::<BTreeSet<_>>();
    boundaries.sort_unstable();
    let mut deduped = BTreeMap::new();
    for (left, right, reason) in boundaries {
        if left == right && (semicolons.contains(&left) || left.checked_sub(1).is_some_and(|p| semicolons.contains(&p))) { continue; }
        deduped.entry((left, right)).or_insert(reason);
    }
    deduped.into_iter().map(|((left, right), reason)| (left, right, reason)).collect()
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
        let mut boundaries = recall_boundaries(text, extended_us, cited, tiered).into_iter()
            .map(|(left, right, reason)| match cited.iter().find(|&&(from, _, end, _)| from < left && left < end) {
                Some(&(from, ..)) if left == right => (begins(from), begins(from), reason),
                _ => (left, right, reason),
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
            let start = boundaries.iter().filter(|(_, right, _)| *right <= position).map(|(_, right, _)| *right).max().unwrap_or(0);
            let end = boundaries.iter().filter(|(left, _, _)| *left >= position).map(|(left, _, _)| *left).min().unwrap_or(text.len());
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
        boundaries.into_iter().map(|(left, right, reason)| if left == right {
            let position = connective_start(text, left);
            (position, position, reason)
        } else { (left, right, reason) }).collect()
    } else { boundaries };
    let starts = std::iter::once(0).chain(boundaries.iter().map(|(_, right, _)| *right));
    let ends = boundaries.iter().map(|(left, _, _)| *left).chain([text.len()]);
    let mut parts = Vec::new();
    let mut aborted = false;
    for (start, end) in starts.zip(ends) {
        match part(text, start, end, !recall_first, cited, include_anchor_spans) {
            Some(part) => parts.push(part),
            None if !recall_first => { aborted = true; break; }
            None => {},
        }
    }
    if aborted { return abstain("unconsumed_or_ambiguous_clause"); }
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
    let delimiters = parts.windows(2).map(|pair| (pair[0].end, pair[1].start,
        text[pair[0].end..pair[1].start].to_owned())).collect();
    let mut reasons = Vec::new();
    if recall_first {
        for (_, _, reason) in boundaries { if !reasons.contains(&reason) { reasons.push(reason); } }
        if reasons.is_empty() { reasons.push("single_citation_or_prose"); }
    } else {
        for reason in ["top_level_semicolon", "explicit_source_signal"] {
            if boundaries.iter().any(|(_, _, used)| *used == reason) { reasons.push(reason); }
        }
    }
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
                    Some((first.saturating_sub(part.start), last.saturating_sub(part.start)))
                });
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
    has_case_start_linear(text)
        || (has_secondary_pre(text) && has_word_boundary_linear(secondary_re(), text))
        || (has_legal_title_pre(text) && has_word_boundary_linear(legal_title_re(), text))
}

/// Build this module's lazily built statics now ([`crate::warm`]).
pub(crate) fn warm() {
    crate::warm_statics!(
        PURE_CLAUSE, DOUBLE_QUOTED_TITLE, SINGLE_QUOTED_TITLE;
        screened
        URL, ONLINE_ADDRESS, PURE_REFERENCE, LINK, SIGNAL,
        SOURCE_SIGNAL, PARAGRAPH, SECTION, PAGE,
        AGGRESSIVE_SIGNAL, CROSS_REFERENCE, QUOTED,
        NAMED_CODE, EMBEDDED, ABBREVIATION, COMPANY, VERSUS,
        SHORT_SIGNAL, CONJOINED_SHORT, CONJUNCTION_END, PROVISION_START, PIN_SEPARATOR,
        PIN_NUMBER, PROVISION_VALUE, ESSAY, IBID, AUTHORS
    );
}
