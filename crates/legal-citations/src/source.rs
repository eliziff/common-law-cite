//! Deterministic source splitter. Source boundaries are independent of
//! citation extents: delimiters and prose remain part of the input document.

use crate::find::REPORTER_PATTERN as REPORTER;
use crate::screen::Screened;
use legal_grammar::CompiledGrammar;
use num_bigint::BigUint;
use serde::{Deserialize, Serialize};
use std::{collections::{BTreeMap, BTreeSet}, sync::LazyLock};

// Each with the literals its matches contain, so a text that holds none of them is passed over.
macro_rules! pattern {
    ($compiler:path; $($name:ident => $id:literal),+ $(,)?) => {$(
        static $name: LazyLock<Screened<CompiledGrammar>> = LazyLock::new(|| $compiler($id));
    )+};
    ($($name:ident => $id:literal),+ $(,)?) => {
        pattern!(Screened::backtracking; $($name => $id),+);
    };
}
pattern! {
    URL => "cite.url", ONLINE_ADDRESS => "cite.url.online-unbracketed", NEUTRAL => "cite.neutral",
    STATUTE => "cite.statute.splitter",
    JOURNAL => "cite.journal.splitter", BOOK => "frame.book",
    REFERENCE => "ref.token", PURE_REFERENCE => "ref.pure.splitter", LINK => "attach.link",
    SIGNAL => "signal.prefix.splitter", SOURCE_SIGNAL => "signal.source",
    AUTHOR => "ref.quoted-work-author", SHORT_FORM => "shortform.splitter",
    PARAGRAPH => "pinpoint.para.splitter", SECTION => "pinpoint.section.splitter",
    PAGE => "pinpoint.page.splitter", EDITORIAL => "bracket.editorial",
    SENTENCE => "boundary.sentence.splitter", AGGRESSIVE_SIGNAL => "signal.aggressive",
    CASE_START => "boundary.case.splitter", CROSS_REFERENCE => "ref.cross-reference",
    QUOTED => "cite.quoted", SECONDARY => "cite.secondary", LEGAL_TITLE => "title.legal.splitter",
    NAMED_CODE => "title.named-code", CONJUNCTION => "boundary.conjunction",
    NOTE_START => "ref.note-reference", EMBEDDED => "signal.embedded.splitter",
    ABBREVIATION => "boundary.abbreviation.splitter", COMPANY => "boundary.company.splitter",
    VERSUS => "party.versus-leading", SHORT_SIGNAL => "signal.short-form.splitter",
    CONJOINED_SHORT => "ref.conjoined-short-form", CONJUNCTION_END => "boundary.conjunction-ending",
    PROVISION_START => "provision.source-leading", PIN_SEPARATOR => "pinpoint.list-separator",
    PIN_NUMBER => "pinpoint.number.splitter", PROVISION_VALUE => "pinpoint.provision-value",
    ESSAY => "title.essay-collection", IBID => "ref.ibid.splitter",
    AUTHORS => "ref.author-separator.comma", CONTINUATION => "pinpoint.continuation.splitter",
}

/// A citation the finder read: from its style to the end of its core, its core, and the anchor its authority makes.
pub(crate) type Cited = (usize, usize, usize, &'static str);

/// The finder's citations as the splitter takes them: a part holding one is of its kind, and no cut falls inside one.
pub(crate) fn cited_extents(citations: &[crate::Citation]) -> Vec<Cited> {
    use crate::model::{Authority, Form};
    // A supra, ibid or short form names a source cited before; it is none of its own.
    citations.iter().filter(|citation| citation.form == Form::Full).filter_map(|citation| {
        let kind = match citation.authority {
            Authority::Case => "reporter",
            Authority::Statute | Authority::Regulation | Authority::Constitution => "statute",
            // A periodical's volume; a dated report or news item is no journal article.
            Authority::Journal if citation.fields.volume.is_some() => "journal",
            Authority::Book | Authority::BookChapter => "book",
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
pattern! { Screened::python;
    BARE_ADMIN => "format.bare.administrative-tail", BARE_REFERENCE => "format.bare.reference",
    BARE_CASE => "format.bare.case", BARE_STATUTE => "format.bare.statute",
    BARE_SIGNAL => "format.bare.signal", BARE_SHORT => "format.bare.short-form",
    BARE_COMMENTARY => "format.bare.commentary", BARE_SENTENCE => "format.bare.sentence",
}

// The pure-reference prefilter is narrower than the splitter grammar:
// subsection parentheses, extra signal verbs, and mixed citing clauses must
// continue through the ordinary recall splitter.
static ALR_PURE_REFERENCE: LazyLock<regex::Regex> = LazyLock::new(|| {
    let number = r"\d+(?:\.\d+)?[a-z]?(?:\s*[-–]\s*\d+(?:\.\d+)?[a-z]?)?";
    let numbers = format!(r"{number}(?:\s*(?:,|and|&)\s*{number})*");
    let provision = r"(?:ss?\.?|sections?|arts?\.?|articles?)";
    let rule = r"(?:rr?\.?|rules?)";
    let rule_number = r"\d+(?:\.\d+){0,3}[a-z]?";
    let rule_numbers = format!(r"{rule_number}(?:\s*(?:,|and|&)\s*{rule_number})*");
    let pin = format!(r"(?:at\s+(?:(?:{rule})\s+{rule_numbers}|(?:(?:paras?\.?|pp?\.?|pages?|{provision})\s+)?{numbers})(?:ff)?|(?:paras?\.?|{provision})\s+{numbers}(?:ff)?|(?:{rule})\s+{rule_numbers}(?:ff)?)");
    regex::Regex::new(&format!(r"(?i)^\s*(?:(?:see(?:,?\s+e\.?g\.?,?)?(?:\s+also)?|but\s+see|contra|compare|cf\.?|see\s+generally)\s+)?(?:ibid\.?|(?:[^,;.]{{1,60}}\s*,\s*)?supra(?:\s+(?:note|nn?\.?)\s+\d+)?)(?:\s*,)?(?:\s+{pin})?\s*[.;]?\s*$")).expect("pure-reference prefilter")
});

/// One clause of a note made only of ibid/supra references (the pure-reference prefilter).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct PureReferenceClause {
    pub text: String,
    /// The short form written before "supra", empty for ibid.
    pub name: String,
    pub pinpoint_fragments: Vec<String>,
    pub page_pinpoints: Vec<u32>,
}

static PURE_CLAUSE: LazyLock<regex::Regex> = LazyLock::new(|| {
    let number = r"\d+(?:\.\d+)?[a-z]?(?:\s*[-–]\s*\d+(?:\.\d+)?[a-z]?)?";
    let numbers = format!(r"{number}(?:\s*(?:,|and|&)\s*{number})*");
    let provision = r"(?:ss?\.?|sections?|arts?\.?|articles?)";
    let rule = r"(?:rr?\.?|rules?)";
    let rule_number = r"\d+(?:\.\d+){0,3}[a-z]?";
    let rule_numbers = format!(r"{rule_number}(?:\s*(?:,|and|&)\s*{rule_number})*");
    let pin = format!(r"(?:at\s+(?:{rule}\s+{rule_numbers}|(?:(?:paras?\.?|pp?\.?|pages?|{provision})\s+)?{numbers})(?:ff)?|(?:paras?\.?|{provision})\s+{numbers}(?:ff)?|{rule}\s+{rule_numbers}(?:ff)?)");
    regex::Regex::new(&format!(r"(?i)^\s*(?:(?:see(?:,?\s+e\.?g\.?,?)?(?:\s+also)?|but\s+see|contra|compare|cf\.?|see\s+generally)\s+)?(?:ibid\.?|(?:(?P<name>[^,;.]{{1,60}})\s*,\s*)?supra(?:\s+(?:note|nn?\.?)\s+\d+)?)(?:\s*,)?(?:\s+(?P<pin>{pin}))?\s*[.;]?\s*$")).expect("pure reference clause")
});
static PURE_TOKEN: LazyLock<regex::Regex> = LazyLock::new(||
    regex::Regex::new(r"(?i)\b(?:supra|ibid)\b").expect("reference token"));
static PURE_PIN_NUMBER: LazyLock<regex::Regex> = LazyLock::new(||
    regex::Regex::new(r"(\d+(?:\.\d+)?)[a-z]?(?:\s*[-–]\s*(\d+(?:\.\d+)?)[a-z]?)?").expect("pin number"));
static PURE_PIN_PARAGRAPH: LazyLock<regex::Regex> = LazyLock::new(||
    regex::Regex::new(r"^(?:at\s+)?paras?\b").expect("paragraph pin"));
static PURE_PIN_PROVISION: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(
    r"^(?:at\s+)?(?:s\b|ss\b|s\.|ss\.|sections?\b|arts?\.?\b|articles?\b|rr?\.?\b|rules?\b)").expect("provision pin"));
static PURE_PIN_PAGE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^at\b").expect("page pin"));

/// One part per semicolon clause when every clause is a
/// mechanical ibid/supra reference, None when any clause needs the ordinary splitter.
pub fn pure_reference_clauses(note: &str) -> Option<Vec<PureReferenceClause>> {
    let text = note.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() || text.chars().count() > 400 || !PURE_TOKEN.is_match(&text) { return None; }
    let clauses = text.split(';').map(str::trim).collect::<Vec<_>>();
    if !(1..=4).contains(&clauses.len()) || clauses.iter().any(|clause| clause.is_empty()) { return None; }
    clauses.into_iter().map(|clause| {
        let found = PURE_CLAUSE.captures(clause)?;
        let pin = found.name("pin").map_or("", |pin| pin.as_str());
        let head = pin.trim_start().to_lowercase();
        let mut numbers = Vec::new();
        for value in PURE_PIN_NUMBER.captures_iter(pin) {
            let first = value[1].to_owned();
            numbers.push(first.clone());
            if let Some(second) = value.get(2) {
                let mut second = second.as_str().to_owned();
                let (first_whole, second_whole) = (first.split('.').next().unwrap_or(""), second.split('.').next().unwrap_or("").to_owned());
                if !second.contains('.') && second_whole.len() < first_whole.len()
                    && second_whole.parse::<u64>().ok() < first_whole.parse::<u64>().ok() {
                    second = format!("{}{second_whole}", &first_whole[..first_whole.len() - second_whole.len()]);
                }
                numbers.push(second);
            }
        }
        let (mut fragments, mut pages) = (Vec::new(), Vec::new());
        if PURE_PIN_PARAGRAPH.is_match(&head) {
            fragments = numbers.iter().filter(|n| !n.contains('.')).map(|n| format!("par{n}")).collect();
        } else if PURE_PIN_PROVISION.is_match(&head) {
            fragments = numbers.iter().map(|n| format!("sec{n}")).collect();
        } else if PURE_PIN_PAGE.is_match(&head) {
            pages = numbers.iter().filter(|n| !n.contains('.')).filter_map(|n| n.parse().ok()).collect();
        }
        Some(PureReferenceClause { text: clause.to_owned(),
            name: found.name("name").map_or("", |name| name.as_str()).trim().to_owned(),
            pinpoint_fragments: fragments, page_pinpoints: pages })
    }).collect()
}

static DOUBLE_QUOTED_TITLE: LazyLock<regex::Regex> = LazyLock::new(||
    regex::Regex::new("[\"\u{201c}]([^\"\u{201c}\u{201d}]+?)[\"\u{201d}]").expect("double-quoted title"));
static SINGLE_QUOTED_TITLE: LazyLock<regex::Regex> = LazyLock::new(||
    regex::Regex::new("['\u{2018}]([^'\u{2018}\u{2019}]+?)['\u{2019}]").expect("single-quoted title"));

/// The quoted titles a secondary-source citation writes, double-quoted first, each once.
pub fn quoted_titles(text: &str) -> Vec<String> {
    let key = |value: &str| value.to_lowercase().chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace() || *c == '_')
        .collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    let mut seen = BTreeSet::new();
    [&*DOUBLE_QUOTED_TITLE, &*SINGLE_QUOTED_TITLE].into_iter()
        .flat_map(|pattern| pattern.captures_iter(text).map(|found| found[1].trim().to_owned()).collect::<Vec<_>>())
        .filter(|title| !title.is_empty() && !key(title).is_empty() && seen.insert(key(title)))
        .collect()
}

/// Administrative-tail removal, also used before retrieval normalization.
pub(crate) fn strip_administrative_tail(text: &str) -> String {
    BARE_ADMIN.replace_all(text, "").trim_matches(crate::text::python_whitespace).to_owned()
}

/// The bare citation of a part. The splitter's fields retain their original
/// source surfaces; this operation removes commentary for authority lookup.
pub(crate) fn derive_bare_citation(text: &str, kind: &str) -> String {
    let trim = |text: &str| text.trim_matches(crate::text::python_whitespace).to_owned();
    let mut value = trim(text);
    for _ in 0..3 {
        let next = BARE_SIGNAL.replace_all(&value, "").into_owned();
        if next == value { break; }
        value = next;
    }
    value = trim(&BARE_SHORT.replace_all(&value, ""));
    for _ in 0..2 {
        let next = trim(&BARE_COMMENTARY.replace_all(&value, ""));
        if next == value { break; }
        value = next;
    }
    let finish = |text: &str| {
        let text = strip_administrative_tail(text);
        let text = BARE_SHORT.replace_all(&text, "");
        trim(text.trim_end_matches('.'))
    };
    if matches(&BARE_REFERENCE, &value) { return finish(&value); }
    if matches!(kind, "case" | "unreported") {
        if let Some(core) = BARE_CASE.find(&value).expect("bare case citation") {
            let mut text = &value[core.start()..];
            if let Some(sentence) = BARE_SENTENCE.find(text).expect("bare citation sentence") {
                let rest = &text[sentence.end()..];
                if rest.chars().count() > 20 && !matches(&BARE_CASE, rest) {
                    text = &text[..sentence.start()];
                }
            }
            return finish(text);
        }
    }
    if matches!(kind, "statute" | "gazette") {
        if let Some(core) = BARE_STATUTE.find(&value).expect("bare statute citation") {
            return finish(&value[core.start()..]);
        }
    }
    finish(&value)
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

    /// The part's fields, once its text, anchors and jurisdictions are settled.
    fn read_fields(&mut self) { self.fields = extract_fields(&self.text, &self.anchors, self.us_forms()); }
}

/// The fields of each part a host named without them (no status: no split read it), read as it enters.
pub(crate) fn read_host_fields(parts: &mut [SourcePart]) {
    for part in parts.iter_mut().filter(|part| part.fields.status.is_empty()) { part.read_fields(); }
}

fn source_priority(us: bool) -> Vec<String> {
    if us { vec!["us".into()] } else { default_jurisdiction_priority() }
}

/// Split supplied note text in its original document coordinates. The
/// splitter's part boundaries are independent of citation extents. With a
/// `tier` ([`crate::SplitTier`]) the splitter also keeps whole what split
/// rows keep whole: a semicolon inside brackets or quotes, a sentence that
/// cites nothing with what follows it, and a supra with its name; and a row
/// begins with the words that lead into its source ("and …", "as added by …").
pub fn split_notes(text: &str, notes: &[crate::NoteRange], tier: Option<crate::SplitTier>,
    citations: &[crate::Citation], jurisdiction_priority: &[String]) -> Vec<SourcePart> {
    let cited = cited_extents(citations);
    let mut parts = Vec::new();
    let mut preceding_ibid_without_source = false;
    for note in notes {
        if note.start > note.end || !text.is_char_boundary(note.start)
            || !text.is_char_boundary(note.end) || note.end > text.len() { continue; }
        // The pure-reference prefilter keeps each semicolon clause intact;
        // recall splitting applies to notes with other source material.
        let value = &text[note.start..note.end];
        let clauses = value.split(';').collect::<Vec<_>>();
        let leading_ibid = value.trim_start().to_ascii_lowercase().starts_with("ibid");
        let pure = value.split_whitespace().collect::<Vec<_>>().join(" ").chars().count() <= 400
            && matches(&REFERENCE, value) && clauses.len() <= 4
            && !(leading_ibid && preceding_ibid_without_source)
            && clauses.iter().all(|clause| !clause.trim().is_empty()
                && ALR_PURE_REFERENCE.is_match(clause));
        let selected = if pure {
            let mut cursor = 0;
            clauses.into_iter().filter_map(|clause| {
                let start = cursor;
                cursor += clause.len() + 1;
                let trimmed = clause.trim();
                if trimmed.is_empty() { return None; }
                let start = start + clause.len() - clause.trim_start().len();
                Some(SourcePart { start, end: start + trimmed.len(), text: trimmed.into(),
                    anchors: vec!["reference".into()], resolved_url: None,
                    jurisdiction_priority: default_jurisdiction_priority(), anchor_spans: Vec::new(), fields: SourceFields::default() })
            }).collect()
        } else {
            let within = cited.iter().filter(|&&(from, _, end, _)| note.start <= from && end <= note.end)
                .map(|&(from, start, end, kind)| (from - note.start, start - note.start, end - note.start, kind)).collect::<Vec<_>>();
            split_with(value, true, us_jurisdiction(jurisdiction_priority), tier.is_some(), &within).parts
        };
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
        // A preceding ibid has no independent source in Phase 1. The splitter declines
        // the pure-reference shortcut for the next leading ibid in that case.
        preceding_ibid_without_source = leading_ibid;
    }
    parts.sort_by_key(|part| (part.start, part.end));
    if tier.is_some() { merge_split_citations(text, notes, &mut parts, citations); }
    for part in &mut parts { part.read_fields(); }
    parts
}

/// Extraction first splits consecutive ibids conservatively; the caller can
/// merge a continuation once its predecessor has an identified antecedent.
pub(crate) fn linked_ibid_candidates(text: &str, notes: &[crate::NoteRange], parts: &[SourcePart]) -> Vec<usize> {
    notes.iter().enumerate().skip(1).filter_map(|(index, note)| {
        let previous = &notes[index - 1];
        let prior = text.get(previous.start..previous.end)?;
        let value = text.get(note.start..note.end)?;
        let starts_ibid = |value: &str| value.trim_start().to_ascii_lowercase().starts_with("ibid");
        (starts_ibid(prior) && starts_ibid(value) && !value.contains(';')
            && ALR_PURE_REFERENCE.is_match(value)
            && parts.iter().filter(|part| note.start <= part.start && part.end <= note.end).count() > 1)
            .then_some(index)
    }).collect()
}

pub(crate) fn merge_linked_ibids(text: &str, notes: &[crate::NoteRange], parts: &mut Vec<SourcePart>,
    linked: &[usize]) {
    for &index in linked {
        let note = &notes[index];
        parts.retain(|part| !(note.start <= part.start && part.end <= note.end));
        let raw = &text[note.start..note.end];
        let value = raw.trim();
        let start = note.start + raw.len() - raw.trim_start().len();
        let mut part = SourcePart { start, end: start + value.len(), text: value.into(),
            anchors: vec!["reference".into()], resolved_url: None,
            jurisdiction_priority: default_jurisdiction_priority(), anchor_spans: Vec::new(), fields: SourceFields::default() };
        part.read_fields();
        parts.push(part);
    }
    parts.sort_by_key(|part| (part.start, part.end));
}

/// A note splitter's tiers keep a citation whole: two parts of one note are one
/// where a citation the finder found runs across the cut between them.
fn merge_split_citations(text: &str, notes: &[crate::NoteRange], parts: &mut Vec<SourcePart>,
    citations: &[crate::Citation]) {
    let mut index = 1;
    while index < parts.len() {
        let (left, right) = (&parts[index - 1], &parts[index]);
        let same_note = notes.iter().any(|note| note.start <= left.start && right.end <= note.end);
        if same_note && citations.iter().any(|citation| citation.span.start < left.end && right.start < citation.span.end) {
            let right = parts.remove(index);
            let left = &mut parts[index - 1];
            left.end = right.end;
            left.text = text[left.start..left.end].into();
            for anchor in right.anchors { if !left.anchors.contains(&anchor) { left.anchors.push(anchor); } }
            left.anchor_spans.extend(right.anchor_spans);
            for place in right.jurisdiction_priority {
                if !left.jurisdiction_priority.contains(&place) { left.jurisdiction_priority.push(place); }
            }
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

/// The passage a fragment names, as the fragments are written ("par" or "sec", then the label, on one line); none for
/// another fragment (a page's, or an anchor of another kind).
pub fn fragment_locator(fragment: &str) -> Option<FragmentLocator> {
    let (kind, label) = fragment.strip_prefix("par").map(|label| ("paragraph", label))
        .or_else(|| fragment.strip_prefix("sec").map(|label| ("section", label)))?;
    (!label.is_empty() && !label.contains(['\n', '\r', '\u{2028}', '\u{2029}']))
        .then(|| FragmentLocator { kind, label: label.to_owned() })
}

type Anchor = (usize, usize, &'static str);
type Boundary = (usize, usize, &'static str);

fn matches(pattern: &Screened<CompiledGrammar>, text: &str) -> bool {
    pattern.may_match(text) && pattern.is_match(text).expect("source grammar match")
}

fn full_match(pattern: &Screened<CompiledGrammar>, text: &str) -> bool {
    pattern.may_match(text) && pattern.find(text).expect("source grammar match")
        .is_some_and(|found| found.start() == 0 && found.end() == text.len())
}

#[cfg(not(feature = "us"))]
fn us_matches(_: &str) -> Vec<Anchor> {
    Vec::new()
}

#[cfg(feature = "us")]
fn us_matches(text: &str) -> Vec<Anchor> {
    let named = crate::find::named_reports(text, &crate::find::named_selection(None, true, false, true), true);
    crate::us::find(text, true, &named, None).into_iter().map(|found| {
        // Preserve the source-routing precedence independently of the
        // authority classification: laws, journals, then case reporters.
        let editions = found.fields.exact_editions.iter().chain(&found.fields.variation_editions);
        let kind = if editions.clone().any(|edition| edition.reporter.source == "laws") { "statute" }
            else if editions.clone().any(|edition| edition.reporter.source == "journals") { "journal" }
            else { "reporter" };
        (found.span.start, found.span.end, kind)
    }).collect()
}

fn anchors(text: &str, extended_us: bool) -> Vec<Anchor> {
    let mut found = Vec::new();
    for (kind, pattern) in [("neutral", &*NEUTRAL), ("reporter", &*REPORTER),
        ("statute", &*STATUTE),
        ("journal", &*JOURNAL), ("book", &*BOOK), ("url", &*URL)] {
        found.extend(pattern.find_all(text).map(|found| {
            let found = found.expect("source anchor match");
            (found.start(), found.end(), kind)
        }));
    }
    if extended_us {
        found.extend(us_matches(text));
        found.sort_by_key(|&(start, end, kind)| (start, end, match kind {
            "statute" => 0, "journal" => 1, "reporter" => 2, "neutral" => 3, _ => 4,
        }));
    } else { found.sort_unstable(); }
    let mut deduped: Vec<Anchor> = Vec::new();
    for item in found {
        if let Some(previous) = deduped.last_mut().filter(|previous| item.0 < previous.1) {
            if item.1 - item.0 > previous.1 - previous.0 { *previous = item; }
        } else { deduped.push(item); }
    }
    deduped
}

/// Whether `text` holds a source anchor: whether [`anchors`] finds any.
fn has_anchor(text: &str, extended_us: bool) -> bool {
    [&*NEUTRAL, &*REPORTER, &*STATUTE, &*JOURNAL, &*BOOK, &*URL].into_iter().any(|pattern| matches(pattern, text))
        || extended_us && !us_matches(text).is_empty()
}

/// Exact source-grammar anchors for connecting a discovered full citation to
/// a split part. This does not alter the splitter's boundary decisions.
fn anchor_spans(text: &str, found: &[Anchor]) -> Vec<(usize, usize)> {
    let mut spans = found.iter().map(|&(start, end, _)| (start, end)).collect::<Vec<_>>();
    for pattern in [&*SECONDARY, &*QUOTED] {
        spans.extend(pattern.find_all(text).map(|found| {
            let found = found.expect("source citation anchor");
            (found.start(), found.end())
        }));
    }
    spans.sort_unstable();
    spans.dedup();
    spans
}

fn part(text: &str, start: usize, end: usize, strict: bool, extended_us: bool, cited: &[Cited]) -> Option<SourcePart> {
    let raw = &text[start..end];
    let value = raw.trim();
    if value.is_empty() { return None; }
    let start = start + raw.len() - raw.trim_start().len();
    let pure_reference = full_match(&PURE_REFERENCE, value);
    let mut found = if pure_reference { Vec::new() } else { anchors(value, extended_us) };
    // A core the finder read where the splitter's own grammar reads none ("Roe v Ash, 88 F 4th 525 (2023)").
    if !pure_reference {
        for &(_, core_start, core_end, kind) in cited {
            if start <= core_start && core_end <= start + value.len() {
                let (left, right) = (core_start - start, core_end - start);
                if !found.iter().any(|&(other_left, other_right, _)| left < other_right && other_left < right) {
                    found.push((left, right, kind));
                }
            }
        }
        found.sort_unstable();
    }
    let kinds = if pure_reference { vec!["reference".into()] } else {
        if strict && (found.is_empty() || found.windows(2).any(|pair| {
            let gap = &value[pair[0].1..pair[1].0];
            gap.trim() != "," && !(pair[1].2 == "url" && full_match(&LINK, gap))
        })) { return None; }
        found.iter().map(|(_, _, kind)| (*kind).to_owned()).collect()
    };
    let anchor_spans = anchor_spans(value, &found).into_iter().map(|(left, right)|
        (start + left, start + right)).collect();
    Some(SourcePart { start, end: start + value.len(), text: value.into(), anchors: kinds,
        jurisdiction_priority: source_priority(extended_us), anchor_spans, resolved_url: None, fields: SourceFields::default() })
}

fn inside_quotes(text: &str, position: usize) -> bool {
    let mut inside = false;
    for character in text[..position].chars() {
        match character { '“' => inside = true, '”' => inside = false, '"' => inside = !inside, _ => {} }
    }
    inside
}

fn evidence(text: &str, extended_us: bool) -> bool {
    has_anchor(text, extended_us) || [&*CROSS_REFERENCE, &*QUOTED, &*SECONDARY, &*LEGAL_TITLE,
        &*NAMED_CODE, &*PROVISION_START].into_iter().any(|pattern| matches(pattern, text))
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
fn cites(text: &str, extended_us: bool) -> bool {
    text.contains(|character: char| character.is_ascii_digit())
        || evidence(text, extended_us) || [&*CASE_START, &*REFERENCE, &*PARAGRAPH, &*SECTION, &*PAGE, &*SIGNAL]
        .into_iter().any(|pattern| matches(pattern, text))
}

/// Text that names a source, not only a cross-reference or a title: a source anchor, a case name or an ibid/supra.
fn cites_source(text: &str, extended_us: bool) -> bool {
    has_anchor(text, extended_us) || matches(&CASE_START, text) || matches(&REFERENCE, text)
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
fn tier_semicolon(text: &str, position: usize, extended_us: bool) -> bool {
    enclosure(text, position).is_none_or(|(open, close)| {
        let left = text[open..position].rsplit(';').next().unwrap_or("");
        let right = text[position + 1..close].split(';').next().unwrap_or("");
        cites_source(left, extended_us) && cites_source(right, extended_us)
    })
}

/// `tiered`: a note splitter's tier ([`split_notes`]): only a semicolon outside
/// brackets and quotes divides, a sentence that cites nothing stays with the
/// source that follows it, and a note reference starts a frame only at a
/// capitalized name ("Jordan, supra note 2", not "supra note 2").
fn recall_boundaries(text: &str, extended_us: bool, whole_anchors: &[Anchor], tiered: bool) -> Vec<Boundary> {
    let mut boundaries = text.match_indices(';').filter(|(index, _)| !tiered || tier_semicolon(text, *index, extended_us))
        .map(|(index, _)| (index, index + 1, "semicolon")).collect::<Vec<_>>();
    let sentences = SENTENCE.find_all(text).map(|found| found.expect("sentence boundary"))
        .filter(|found| !inside_quotes(text, found.start()))
        .filter(|found| {
            let prefix = &text[..found.start() + 1];
            !matches(&ABBREVIATION, prefix)
                && !(matches(&COMPANY, prefix) && VERSUS.find(&text[found.end()..])
                    .expect("leading versus").is_some_and(|matched| matched.start() == 0))
        }).map(|found| found.end()).collect::<Vec<_>>();
    for (&start, end) in sentences.iter().zip(sentences.iter().copied().skip(1).chain([text.len()])) {
        if extended_us && whole_anchors.iter().any(|&(left, right, _)| left < start && start < right) { continue; }
        // A book's publication facts belong to the title before them, whatever it ends with ("eds, Is Two-Tier
        // Health Care the Future? (Ottawa: University of Ottawa Press, 2020)").
        if whole_anchors.iter().any(|&(left, _, kind)| left == start && kind == "book") { continue; }
        let previous = boundaries.iter().map(|&(_, right, _)| right).filter(|&right| right <= start).max().unwrap_or(0);
        if !text[..start].trim().is_empty() && evidence(&text[start..end], extended_us)
            && !(tiered && !cites(&text[previous..start], extended_us) && cites_source(&text[start..end], extended_us)) {
            boundaries.push((start, start, "new_citation_sentence"));
        }
    }
    let hard = boundaries.iter().flat_map(|&(left, right, _)| [left, right])
        .chain([0, text.len()]).collect::<BTreeSet<_>>();
    for found in AGGRESSIVE_SIGNAL.find_all(text) {
        let found = found.expect("source signal");
        if inside_quotes(text, found.start()) { continue; }
        let left = *hard.range(..=found.start()).next_back().unwrap();
        let right = *hard.range(found.end()..).next().unwrap();
        if evidence(&text[left..found.start()], extended_us) && evidence(&text[found.start()..right], extended_us) {
            boundaries.push((found.start(), found.start(), "source_signal"));
        }
    }
    for (pattern, reason) in [(&*CASE_START, "new_case_frame"), (&*AUTHOR, "new_author_title_frame"),
        (&*NOTE_START, "new_note_reference")] {
        // A text's first frame starts it, but a case's may follow a source cited before it ("Criminal Code, RSC
        // 1985, c C-46, s 33.1: R v Brown, 2022 SCC 18"); the evidence on both sides decides.
        for found in pattern.find_all(text).skip(usize::from(reason != "new_case_frame")) {
            let found = found.expect("source frame");
            let mut position = found.start();
            // An author comes before a title's opening quote, not its closing one ("…the Regulation of Private Care" in …).
            if reason == "new_author_title_frame" && text[found.end()..].starts_with('"') && inside_quotes(text, found.end()) { continue; }
            // A tier's note reference starts at the name a supra follows ("…at para 145, | Tsilhqot’in, supra
            // note 2"), never between the name and its supra.
            if tiered && reason == "new_note_reference" && text[position..].starts_with(|c: char| c.is_lowercase()) {
                let Some(name) = text[..position].trim_end().strip_suffix(',') else { continue };
                let start = name.rfind(',').map_or(0, |comma| comma + 1);
                let start = start + name[start..].len() - name[start..].trim_start().len();
                if start <= segment_start(&boundaries, position) || !name[start..].starts_with(|c: char| c.is_uppercase()) { continue; }
                position = start;
            }
            if reason == "new_case_frame" {
                // A case named in a title's words starts no source ("“Last Among Equals: …, R v Brown, and …”").
                if inside_quotes(text, position) { continue; }
                let prefix = &text[..position];
                let tail = prefix.char_indices().rev().nth(11).map_or(prefix, |(start, _)| &prefix[start..]);
                if prefix.ends_with('(') || matches(&CONJUNCTION_END, tail) { continue; }
            }
            let start = segment_start(&boundaries, position);
            let end = segment_end(&boundaries, position, text.len());
            if evidence(&text[start..position], extended_us) && (reason == "new_note_reference" || evidence(&text[position..end], extended_us)) {
                boundaries.push((position, position, reason));
            }
        }
    }
    if whole_anchors.is_empty() && matches(&SHORT_SIGNAL, text) {
        if let Some(found) = CONJOINED_SHORT.find(text).expect("conjoined short form") {
            boundaries.push((found.start(), found.start(), "conjoined_short_form"));
        }
    }
    for found in CONJUNCTION.find_all(text) {
        let found = found.expect("conjoined citation");
        let position = found.start();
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
        if !text[position..].starts_with('&') && !text[found.end()..].starts_with("the ") && words.clone().next().is_some_and(name_word) {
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
            if lead.is_some_and(|word| word.chars().all(|c| c.is_lowercase())) && name > start
                && evidence(&text[start..name], extended_us) && evidence(&text[name..segment_end(&boundaries, position, text.len())], extended_us) {
                boundaries.push((name, name, "conjoined_citation"));
            }
            continue;
        }
        // An "&" joins names (authors, editors, a journal's or a firm's) unless a citation ends just before it, at
        // most its court after it ("2018 BCCA 408 & Cassandro v Glass", "1995 CanLII 9050 (ABKB) & Heritage …").
        if text[position..].starts_with('&') && !whole_anchors.iter().any(|&(left, right, _)| start <= left && right <= position && {
            let tail = text[right..position].trim_matches([' ', ',', '\u{a0}']);
            tail.is_empty() || tail.len() > 1 && tail.starts_with('(') && tail.ends_with(')')
                && !tail[1..tail.len() - 1].contains(['(', ')'].as_slice())
        }) { continue; }
        // An "and" inside a style of cause ("Singh v Minister of Employment and Immigration, [1985] 1 SCR 177") is
        // the name's: no citation reaches between the case's "v" and it. A statute's chapter ("7 Vict c 12") is no
        // style of cause: the party after its "v" or "c" starts with a capital.
        let case = CASE_START.find_all(&text[start..position]).map(|found| found.expect("source frame"))
            .filter(|found| text[start + found.end()..].starts_with(char::is_uppercase)).last()
            .map(|found| start + found.end());
        if case.is_some_and(|after| !whole_anchors.iter().any(|&(left, right, _)| left < position && after < right)) { continue; }
        let end = segment_end(&boundaries, position, text.len());
        // Before a book's publication facts, a conjunction is its title's ("eds, Dialogues About Human Rights and Legal
        // Pluralism (Dordrecht: Springer, 2013)") unless a citation is complete before it: an anchor or a supra with no
        // new title after.
        let first = whole_anchors.iter().filter(|&&(left, _, _)| position <= left && left < end).min();
        if first.is_some_and(|&(_, _, kind)| kind == "book") && whole_anchors.iter()
            .filter(|&&(left, right, _)| start <= left && right <= position).map(|&(_, right, _)| right)
            .chain(REFERENCE.find_all(&text[start..position]).map(|found| start + found.expect("source reference").end())).max()
            .is_none_or(|right| text[right..position].contains(['"', '“'].as_slice())) { continue; }
        if evidence(&text[start..position], extended_us) && evidence(&text[position..end], extended_us) {
            boundaries.push((position, position, "conjoined_citation"));
        }
    }
    let legal = LEGAL_TITLE.find_all(text).map(|found| found.expect("legal title").start())
        .filter(|&position| !inside_quotes(text, position) && text[..position].rfind('[') <= text[..position].rfind(']'))
        .collect::<Vec<_>>();
    for &position in &legal {
        let start = segment_start(&boundaries, position);
        if !legal.iter().any(|&prior| start <= prior && prior < position) { continue; }
        let end = segment_end(&boundaries, position, text.len());
        if evidence(&text[start..position], extended_us) && evidence(&text[position..end], extended_us) {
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
    let us = us_jurisdiction(jurisdiction_priority);
    let mut result = if recall_first {
        let options = crate::Options { jurisdiction_priority: jurisdiction_priority.to_vec(), ..Default::default() };
        let cited = cited_extents(&crate::find::find(text, &options));
        split_with(text, true, us, false, &cited)
    } else { split_with(text, false, us, false, &[]) };
    for part in &mut result.parts {
        part.jurisdiction_priority = jurisdiction_priority.to_vec();
        part.read_fields();
    }
    result
}

/// With a note splitter's tier rules when `tiered` ([`recall_boundaries`]); `cited`, the finder's citations, only
/// in a recall-first split.
fn split_with(text: &str, recall_first: bool, extended_us: bool, tiered: bool, cited: &[Cited]) -> SourceSplit {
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
        let mut boundaries = recall_boundaries(text, extended_us, &anchors(text, extended_us), tiered).into_iter()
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
            if part(text, start, position, true, extended_us, &[]).is_some() && part(text, position, end, true, extended_us, &[]).is_some() {
                boundaries.push((position, position, "explicit_source_signal"));
            }
        }
        boundaries.sort_unstable();
        if boundaries.is_empty() {
            return if full_match(&PURE_REFERENCE, text) {
                SourceSplit { status: "deterministic_complete", parts: vec![part(text, 0, text.len(), true, extended_us, &[]).unwrap()],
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
    for (start, end) in starts.zip(ends) {
        match part(text, start, end, !recall_first, extended_us, cited) {
            Some(part) => parts.push(part),
            None if !recall_first => return abstain("unconsumed_or_ambiguous_clause"),
            None => {},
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
                let right = parts.remove(index);
                let left = &mut parts[index - 1];
                left.end = right.end;
                left.text = text[left.start..left.end].into();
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

fn strip_signals(text: &str) -> String {
    let mut value = text.trim().to_owned();
    for _ in 0..3 {
        let stripped = SIGNAL.replace_all(&value, "");
        if stripped == value { break; }
        value = stripped.trim().to_owned();
    }
    value
}

fn short_form(text: &str, kind: &str) -> String {
    if let Some(bracket) = SHORT_FORM.captures(text).expect("source short form") {
        let value = bracket.name("short").unwrap().as_str().trim();
        if !value.chars().all(|c| c.is_numeric()) && !matches(&EDITORIAL, value) { return value.into(); }
    }
    if matches(&REFERENCE, text) {
        if matches(&IBID, text) { return "Ibid".into(); }
        let value = strip_signals(text);
        let end = crate::short_forms::supra_position(&value).unwrap_or(value.len());
        return value[..end].trim_matches([' ', ',', ';', ':', '.']).into();
    }
    if matches!(kind, "journal" | "book" | "essay_collection" | "report") {
        let prefix = if let Some(position) = text.find(['"', '“']) {
            let prefix = text[..position].trim_matches([' ', ',']);
            prefix.rsplit_once(':').map_or(prefix, |(_, tail)| tail.trim())
        } else { text.split(',').next().unwrap_or(text).trim() };
        let prefix = strip_signals(prefix);
        return AUTHORS.split(&prefix).map(|name| name.expect("author separator"))
            .filter_map(crate::short_forms::surname).collect::<Vec<_>>().join(" and ");
    }
    String::new()
}

fn pin_values(value: &str, expand_ranges: bool) -> Vec<String> {
    let mut values = Vec::new();
    for item in PIN_SEPARATOR.split(value) {
        let item = item.expect("pinpoint list separator");
        let numbers = PIN_NUMBER.find_all(item).map(|found| found.expect("pinpoint number").as_str()).collect::<Vec<_>>();
        let Some(first) = numbers.first() else { continue; };
        values.push((*first).to_owned());
        if expand_ranges && numbers.len() > 1 && !first.contains('.') && !numbers[1].contains('.') {
            let start: BigUint = first.parse().expect("decimal pinpoint");
            let mut end: BigUint = numbers[1].parse().expect("decimal pinpoint");
            if numbers[1].len() < first.len() {
                let magnitude = BigUint::from(10u8).pow(numbers[1].len() as u32);
                end += &start - (&start % &magnitude);
                if end < start { end += magnitude; }
            }
            if end > start && &end - &start <= BigUint::from(100u8) {
                let mut number = start + 1u8;
                while number <= end { values.push(number.to_string()); number += 1u8; }
            }
        }
    }
    values
}

fn pinpoints(text: &str, kind: &str, extended_us: bool) -> (Vec<String>, Vec<String>) {
    let case = matches!(kind, "case" | "unreported");
    let law = matches!(kind, "statute" | "regulation" | "legislation");
    let unresolved = matches!(kind, "" | "other");
    if case || unresolved {
        if let Some(found) = PARAGRAPH.captures(text).expect("paragraph pinpoint") {
            return (pin_values(&found["values"], false).into_iter().map(|value| format!("par{value}")).collect(), Vec::new());
        }
    }
    if law || unresolved {
        let mut reporters = REPORTER.find_all(text).map(|found| {
            let found = found.expect("reporter span"); found.start()..found.end()
        }).collect::<Vec<_>>();
        if extended_us { reporters.extend(us_matches(text).into_iter().filter(|(_, _, kind)| *kind == "reporter").map(|(start, end, _)| start..end)); }
        let provision = SECTION.captures_all(text).map(|found| found.expect("provision pinpoint"))
            .find(|found| !reporters.iter().any(|span| span.contains(&found.get(0).unwrap().start())));
        if let Some(provision) = provision {
            let mut values = Vec::new();
            for item in PIN_SEPARATOR.split(&provision["values"]) {
                if let Some(found) = PROVISION_VALUE.find(item.expect("provision separator")).expect("provision value") {
                    values.push(format!("sec{}", found.as_str().chars().filter(|c| !c.is_whitespace()).collect::<String>().replace('–', "-")));
                }
            }
            return (values, Vec::new());
        }
    }
    if !law {
        if let Some(found) = PAGE.captures(text).expect("page pinpoint") {
            return (Vec::new(), pin_values(&found["values"], true).into_iter().filter(|value| value.bytes().all(|c| c.is_ascii_digit()))
                .map(|value| value.parse::<BigUint>().expect("decimal pinpoint").to_string()).collect());
        }
    }
    (Vec::new(), Vec::new())
}

fn kind(text: &str, anchors: &[String], extended_us: bool) -> &'static str {
    if full_match(&PURE_REFERENCE, text) { return "other"; }
    if matches(&BOOK, text) { return if matches(&ESSAY, text) { "essay_collection" } else { "book" }; }
    if (if extended_us { anchors.iter().any(|kind| kind == "journal") } else { matches(&JOURNAL, text) })
        && text.contains(['"', '“']) { return "journal"; }
    if anchors.iter().any(|kind| kind == "statute") { return "statute"; }
    if anchors.iter().any(|kind| matches!(kind.as_str(), "neutral" | "reporter")) { return "case"; }
    if anchors.iter().any(|kind| kind == "journal") { return "journal"; }
    "other"
}

fn bare_citation(text: &str, kind: &str, extended_us: bool) -> String {
    let stripped = SHORT_FORM.replace_all(text, "");
    let value = stripped.trim().trim_end_matches('.').trim();
    if matches(&REFERENCE, value) { return value.into(); }
    let mut start = match kind {
        "case" => [&*NEUTRAL, &*REPORTER].into_iter().flat_map(|pattern| pattern.find_all(value))
            .map(|found| found.expect("case core").start()).min(),
        "statute" => STATUTE.find(value).expect("statute core").map(|found| found.start()),
        "journal" => JOURNAL.find(value).expect("journal core").map(|found| found.start()),
        _ => None,
    };
    if extended_us {
        let family = if kind == "case" { "reporter" } else { kind };
        let us = us_matches(value).into_iter().find(|(_, _, kind)| *kind == family).map(|(start, _, _)| start);
        start = if kind == "case" { start.into_iter().chain(us).min() } else { start.or(us) };
    }
    value[start.unwrap_or(0)..].into()
}

fn embedded_source(text: &str, extended_us: bool) -> bool {
    for signal in EMBEDDED.find_all(text) {
        let signal = signal.expect("embedded source signal");
        if text[..signal.start()].chars().count() < 3 { continue; }
        let tail = text[signal.end()..].chars().take(320).collect::<String>();
        if [&*REFERENCE, &*NEUTRAL, &*REPORTER, &*STATUTE, &*JOURNAL, &*BOOK]
            .into_iter().any(|pattern| matches(pattern, &tail)) || (extended_us && !us_matches(&tail).is_empty()) { return true; }
    }
    false
}

/// A link without the brackets that enclose it or the punctuation after it ("[perma.cc/KN7T-FJ4C].").
fn bare_link(found: &str) -> &str {
    found.trim_matches(['<', '>', '[', ']', '.', ',', ';', ' '])
}

/// The path an address runs on with after a stray space that broke it mid-word ("…/rights-for-nature-ho
/// w-granting-a-river-personhood-could-help-protect-it-157117/"): one space, then a lowercase word holding a "/".
fn broken_address_tail<'a>(text: &'a str, end: usize, raw: &str) -> Option<&'a str> {
    if !raw.ends_with(|c: char| c.is_ascii_alphanumeric()) { return None; }
    let rest = text[end..].strip_prefix(' ')?;
    if !rest.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit()) { return None; }
    let word = rest.split(char::is_whitespace).next().unwrap_or("");
    let word = word.trim_end_matches(['.', ',', ';', ':', ')', ']', '>']);
    word.contains('/').then_some(word)
}

/// Whether the broken pieces join unmistakably: both sides of the space lie inside hyphenated slug words and the
/// rest holds only the characters of a lowercase path.
fn rejoins(link: &str, tail: &str) -> bool {
    link.rsplit('/').next().is_some_and(|segment| segment.contains('-'))
        && tail.split('/').next().is_some_and(|segment| segment.contains('-'))
        && tail.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-/_%.#?=&~".contains(c))
}

/// A typeset space in a citation ("Int\u{2009}J", a no-break space) read as the space the source
/// grammars match.
pub(crate) fn spaced(text: &str) -> String {
    text.replace(typeset_space, " ")
}

fn typeset_space(character: char) -> bool {
    character != ' ' && character.is_whitespace() && !character.is_control()
}

/// The offset in `text` of the byte at `offset` in its [`spaced`] reading.
#[cfg(feature = "canada")]
pub(crate) fn unspaced_offset(text: &str, offset: usize) -> usize {
    let mut at = 0;
    for (index, character) in text.char_indices() {
        if at >= offset { return index; }
        at += if typeset_space(character) { 1 } else { character.len_utf8() };
    }
    text.len()
}

/// The fields of a source written `text`, with the splitter's `anchors` in it.
fn extract_fields(text: &str, anchors: &[String], extended_us: bool) -> SourceFields {
    // The fields are text, with no offsets to keep.
    let spaced = spaced(text.trim());
    let text = spaced.as_str();
    let kind = kind(text, anchors, extended_us);
    let styled = strip_signals(text);
    let (fragments, pages) = pinpoints(&styled, kind, extended_us);
    // An address written after "online:" without its scheme or brackets is read when no other is written.
    let found = URL.find(text).expect("source URL").map(|found| (found.as_str(), found.end(), false))
        .or_else(|| ONLINE_ADDRESS.captures(text).expect("unbracketed online address")
            .map(|found| { let address = found.name("address").unwrap(); (address.as_str(), address.end(), true) }));
    // A site's name written before the address it stands for ("<publications.gc.ca>
    // [https://publications.gc.ca/collections/…pdf]") gives way to that address.
    let found = found.map(|(raw, end, unbracketed)| {
        let site = |link: &str| link.split_once("://").map_or(link, |(_, rest)| rest).trim_start_matches("www.").to_owned();
        let domain = site(bare_link(raw));
        let full = (!domain.contains('/')).then(|| URL.find(&text[end..]).expect("source URL")).flatten()
            .filter(|next| site(bare_link(next.as_str())).strip_prefix(domain.as_str()).is_some_and(|path| path.starts_with('/')));
        full.map_or((raw, end, unbracketed), |next| (next.as_str(), end + next.end(), false))
    });
    let link = found.map_or_else(|| "other".to_owned(), |(raw, end, unbracketed)| {
        let link = bare_link(raw);
        match broken_address_tail(text, end, raw) {
            Some(tail) if rejoins(link, tail) => format!("{link}{tail}"),
            // An unbracketed address a space visibly breaks, past mending, is no address to link.
            Some(_) if unbracketed => "other".to_owned(),
            _ => link.to_owned(),
        }
    });
    let mut reasons = Vec::new();
    if embedded_source(&styled, extended_us) { reasons.push("embedded_second_source"); }
    if styled.is_empty() { reasons.push("missing_citation_surface"); }
    let bare = bare_citation(&styled, kind, extended_us);
    if bare.is_empty() { reasons.push("missing_bare_citation"); }
    SourceFields { status: if reasons.is_empty() { "complete" } else { "partial" }.into(),
        corrected: text.into(), kind: kind.into(), link_candidate: link.into(), pinpoint_fragments: fragments,
        page_pinpoints: pages, bare_citation: bare, short_form: short_form(&styled, kind),
        citation_with_style: styled, reasons: reasons.into_iter().map(String::from).collect() }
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

/// Authority references, built on the note split: only the parts that cite one of `kinds`
/// (every kind when absent), as the guides in `styles` write them (every guide when absent).
/// `citations` share the parts' offsets, and each part is searched
/// without them; `measure` counts a prefix of a part's text in those offsets.
pub fn references(parts: &[SourcePart], citations: Option<&[crate::Citation]>, kinds: Option<&[crate::Authority]>,
    styles: Option<&[crate::CitationStyle]>, measure: impl Fn(&str) -> usize) -> Vec<ReferencePart> {
    use crate::Authority;
    let link_in = |text: &str| URL.find(text).expect("source URL").map(|found| bare_link(found.as_str()).to_owned());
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
            None => crate::extract(&part.text, &crate::Options { resolve: false, styles: styles.map(<[_]>::to_vec), ..Default::default() }).iter()
                .filter(|citation| citation.form != crate::Form::Unknown)
                .map(|citation| cited(citation, at(citation.span.start), at(citation.span.end), None)).collect(),
        };
        // A source the finder misses cites through its grammar anchors: its bare citation,
        // or its link when a link is all it has, else the anchors' own extent.
        if references.is_empty() && !part.anchors.is_empty() {
            let fields = &part.fields;
            let linked = part.anchors.iter().all(|anchor| anchor == "url");
            let core = if linked { fields.link_candidate.clone() } else { derive_bare_citation(&part.text, &fields.kind) };
            let span = part.text.find(core.as_str()).filter(|_| !core.is_empty())
                .map(|start| (start, start + core.len())).or_else(|| {
                    let found = anchors(&part.text, part.us_forms());
                    Some((found.first()?.0, found.iter().map(|anchor| anchor.1).max()?))
                });
            let authority = match fields.kind.as_str() {
                "case" | "unreported" => Authority::Case,
                "statute" => Authority::Statute,
                "regulation" => Authority::Regulation,
                "journal" | "article" => Authority::Journal,
                "book" | "essay_collection" => Authority::Book,
                _ if linked => Authority::Webpage,
                _ => Authority::Unknown,
            };
            references.extend(span.map(|(start, end)| Reference { start: at(start), end: at(end),
                text: part.text[start..end].into(), form: if linked { "link" } else { "bare" }, authority,
                link: (fields.link_candidate != "other").then(|| fields.link_candidate.clone()), citation: None }));
        }
        references.retain(|reference| kinds.is_none_or(|kinds| kinds.contains(&reference.authority)));
        (!references.is_empty()).then(|| ReferencePart { part: part.clone(), references })
    }).collect()
}

pub fn extract_text_fields(text: &str, extended_us: bool) -> SourceFields {
    let value = text.trim();
    let anchors = anchors(value, extended_us).into_iter().map(|(_, _, kind)| kind.to_owned()).collect::<Vec<_>>();
    extract_fields(value, &anchors, extended_us)
}

/// Build this module's lazily built statics now ([`crate::warm`]).
pub(crate) fn warm() {
    crate::warm_statics!(
        ALR_PURE_REFERENCE, PURE_CLAUSE, PURE_TOKEN, PURE_PIN_NUMBER, PURE_PIN_PARAGRAPH,
        PURE_PIN_PROVISION, PURE_PIN_PAGE, DOUBLE_QUOTED_TITLE, SINGLE_QUOTED_TITLE;
        screened
        URL, ONLINE_ADDRESS, NEUTRAL, REPORTER, STATUTE, JOURNAL, BOOK, REFERENCE, PURE_REFERENCE, LINK, SIGNAL,
        SOURCE_SIGNAL, AUTHOR, SHORT_FORM, PARAGRAPH, SECTION, PAGE, EDITORIAL, SENTENCE,
        AGGRESSIVE_SIGNAL, CASE_START, CROSS_REFERENCE, QUOTED, SECONDARY, LEGAL_TITLE,
        NAMED_CODE, CONJUNCTION, NOTE_START, EMBEDDED, ABBREVIATION, COMPANY, VERSUS,
        SHORT_SIGNAL, CONJOINED_SHORT, CONJUNCTION_END, PROVISION_START, PIN_SEPARATOR,
        PIN_NUMBER, PROVISION_VALUE, ESSAY, IBID, AUTHORS, BARE_ADMIN, BARE_REFERENCE,
        BARE_CASE, BARE_STATUTE, BARE_SIGNAL, BARE_SHORT, BARE_COMMENTARY, BARE_SENTENCE
    );
}
