//! Discover citation cores and their styled extent: full citations, U.S.
//! short forms, `Ibid`/`Id.`, `supra`/`above n`/`(n 4)`/`précité`, bare
//! case-name references, bare section symbols, and the introductory signal in
//! front of each. Classification and metadata happen in later stages.
//!
//! Full spans can overlap when an explanatory parenthetical contains another
//! citation. Document splitting owns source boundaries independently.

use crate::metadata::{self, TailRules};
use crate::model::{
    Authority, Citation, Form, NoteDirection, NoteReference, Pinpoint, PinpointKind,
};
use crate::prefilter::{Screen, Screened};
use crate::text::javascript_whitespace;
use crate::Options;
use legal_grammar::{CompiledEcmascriptGrammar, CompiledGrammar, StartGrammar};
use regex::Regex;
use std::ops::Range;

mod anchors;
mod postprocess;
mod references;
mod secondary;
mod style;

use postprocess::{commented_work, join_legislation, join_links};
pub(crate) use postprocess::{
    anchor_titles, authority_list_citations, demote_repeat_reporter_short_forms, filter_citations,
    ocr_twins, titled_chapters,
};
pub(crate) use references::{
    bare_locator_reference, is_non_statute_acronym, note_at_ibids, short_form_references,
};
use references::case_name_references;
use anchors::{citation_anchors, Anchor};
pub(crate) use anchors::citation_hits;
use secondary::{contact_line, link_end_with_closer, link_lead_start, online_extent};
pub(crate) use secondary::{linear_form, secondary_form};
use style::{
    antecedent_name, case_style_start, case_style_start_above, matched_style_above, scope_floor,
    signal, statute_style_start, statute_style_start_above, style_span_start, treaty_style_start,
    trim_style_end, work_style_start, work_style_start_above, CaseFloors, StyledFloors,
};
pub(crate) use style::{span, styled_floor, top_level};

pub(crate) type Hit = Range<usize>;

use crate::prefilter::linear;

crate::prefilter::grammars! {
    pub(super) built CROWN: CompiledEcmascriptGrammar = linear("party.crown");
    pub(super) built GENERIC_PARTY: CompiledEcmascriptGrammar = linear("party.generic");
    pub(super) built PARTICLE: CompiledEcmascriptGrammar = linear("party.particle");
    built COMPANY_FORM: CompiledEcmascriptGrammar = linear("party.company-form");
    pub(super) built INSTRUMENT_WORD: CompiledEcmascriptGrammar = linear("title.instrument-word");
    pub(super) screened CITATION_PATTERN: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.in-text");
    pub(super) screened REPORTER_MONTH: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.reporter.month");
    pub(super) screened REPORTER_WORD: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.reporter.word");
    // These styles use native Unicode regex semantics.
    screened CASE_NAME: Screened<Regex> = Screened::linear("style.case-name");
    screened SIGNAL_PREFIX: Screened<CompiledEcmascriptGrammar> = Screened::linear("signal.prefix.toa").unscreened();
    screened INTRODUCTORY_SIGNAL: Screened<CompiledEcmascriptGrammar> = Screened::linear("signal.introductory");
    screened INTRODUCTORY_PREFIX: Screened<CompiledEcmascriptGrammar> = Screened::linear("signal.introductory.prefix");
    // Précité ends in a non-ASCII letter, so its word boundary needs the Unicode
    // (backtracking) dialect.
    screened BACK_REFERENCE: Screened<CompiledGrammar> = Screened::backtracking("ref.back");
    screened INLINE_REFERENCE: Screened<CompiledEcmascriptGrammar> = Screened::linear("ref.inline.toa");
    screened INLINE_NOTE: Screened<CompiledEcmascriptGrammar> = Screened::linear("ref.supra-note.linking");
    screened NOTE_CROSS_REFERENCE: Screened<CompiledGrammar> = Screened::backtracking("ref.note-cross");
    screened ANTECEDENT_NAME: Screened<CompiledEcmascriptGrammar> = Screened::linear("ref.antecedent-name");
    screened SECTION_SYMBOL: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.section-symbol");
    // Complete existing cores. The permissive splitter does not discover anchors.
    pub(crate) screened REPORTER_PATTERN: Screened<CompiledGrammar> = Screened::backtracking("cite.reporter.splitter");
    pub(super) screened JOURNAL_PATTERN: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.journal.toa");
    pub(crate) built REPORTER_PARTS: CompiledEcmascriptGrammar = linear("cite.reporter.parts");
    pub(crate) built JOURNAL_CUE: CompiledEcmascriptGrammar = linear("cite.journal.title-cue");
    pub(super) screened LAW_SUBDIVISION: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.us.law.subdivision");
    // Article without a first page ("… (2020) The Journal of Value Inquiry at 1")
    // needs a lookahead so the pinpoint stays outside the core, which is the
    // backtracking dialect rather than the linear one.
    pub(crate) screened JOURNAL_ARTICLE: Screened<CompiledGrammar> = Screened::backtracking("cite.journal.article");
    pub(super) screened ONLINE_SOURCE: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.url");
    // Which of the forms can match a text.
    pub(super) built SECONDARY_SCREEN: Screen = Screen::new(&secondary::secondary_screen_ids());
    pub(super) screened CHARTER: Screened<CompiledGrammar> = Screened::backtracking("cite.ca.charter");
    pub(super) screened CASE_FLOOR: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.case-floor");
    // A document's own list or table of authorities: its heading, and the heading that ends it.
    screened AUTHORITY_LIST: Screened<CompiledEcmascriptGrammar> = Screened::linear("section.authority-list");
    screened AUTHORITY_LIST_END: Screened<CompiledEcmascriptGrammar> = Screened::linear("section.authority-list.end");
    // "In the Matter of ...": a proceeding a court file names when no style of cause does.
    screened MATTER_STYLE: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.matter");
    // ", Order of Madam Justice Ash": which order of which judge the matter before it names.
    screened ORDER_OF: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.order-lead");
    screened ACCESS_DATE: Screened<CompiledEcmascriptGrammar> = Screened::linear("attach.access-date");
    pub(super) screened SUPRA_AFTER: Screened<Regex> = Screened::linear("ref.supra-follows");
    screened GOVERNMENT_AUTHOR: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.government-author");
    screened LEGISLATIVE_TITLE: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.legislative-title");
    // The parties' own versus grammar (metadata splits a style on it): "v", "v.", "c.", "vs." and "versus".
    pub(crate) screened CASE_VERSUS: Screened<Regex> = Screened::linear("party.versus");
    // A balanced, uppercase-first parenthetical ("Quebec (Attorney General)")
    // counts as one party token; "(1998)", "(2d)" and "(see below)" do not.
    // Its automaton's states outgrow the default room, and rebuilding them on every name costs about
    // eight times what keeping them does.
    screened CASE_LEFT: Screened<Regex> = Screened::linear_with_dfa_size("style.case-left", 8 << 20);
    // What can open a numbered paragraph ahead of its first case: the paragraph's
    // own label ("12.", "[12]", "(a)") and a leading "In". Neither is part of a
    // party name, although the party grammar accepts numbers and capitals.
    screened CASE_LEAD_IN: Screened<Regex> = Screened::linear("style.case-lead-in");
    // The hard delimiters between two authorities in one footnote: a semicolon,
    // or a sentence period that is not an abbreviation or an initial. No styled
    // span reaches back across one, so widening a span can never swallow the
    // boundary the next authority is split on.
    screened STYLED_FLOOR: Screened<Regex> = Screened::linear("style.floor");
    // "Reference re Secession of Quebec" / "Re Residential Tenancies Act" /
    // "Renvoi relatif à la sécession du Québec" / "Moore (Re)": a style of cause
    // with one party instead of two.
    screened CASE_RE_STYLE: Screened<StartGrammar> = Screened::start("style.case-single-party");
    // The title a statute or treaty citation is styled with, ending in the
    // instrument word and optionally carrying its own regnal year and jurisdiction.
    screened STATUTE_TITLE: Screened<StartGrammar> = Screened::start("style.statute-title");
    // The Part or Division of an Act a title names before the Act's own: "Division I of Part III of the".
    screened STATUTE_PART: Screened<Regex> = Screened::linear("style.statute-part");
    screened TRAILING_DATE: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.trailing-date");
    pub(super) screened BLANK_REPORT: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.blank-report");
    // "Author, \u{201c}Article Title\u{201d}" (and any "in Editor, ed," lead-in):
    // the styled part of a secondary source sitting in front of its publication
    // block.
    pub(super) screened QUOTED_WORK: Screened<StartGrammar> = Screened::start("style.quoted-work");
    // An unsigned work that opens with its quoted title.
    screened QUOTED_TITLE: Screened<StartGrammar> = Screened::start("style.quoted-title");
    // "Author, Title" when the title is written in sentence case or holds a
    // parenthesis or an identifier.
    screened AUTHORED_WORK: Screened<Regex> = Screened::linear("style.authored-work");
    // The same styled part when the work carries no quoted title: a monograph, a
    // debate record, a dictionary.
    screened PLAIN_WORK: Screened<Regex> = Screened::linear("style.plain-work");
    // "…", Case Comment on <decision>: the words that make a citation the subject
    // of the commentary cited after it.
    pub(super) screened COMMENTED_SUBJECT: Screened<CompiledEcmascriptGrammar> = Screened::linear("attach.commented-subject");
    screened REPRINT: Screened<CompiledGrammar> = Screened::backtracking("ref.reprint");
    screened REPRINT_LOCATION: Screened<CompiledGrammar> = Screened::backtracking("ref.reprint.location");
    // The words that introduce a work's link: "(June 2006), online: <".
    screened LINK_LEAD: Screened<CompiledEcmascriptGrammar> = Screened::linear("attach.link");
}
pub(crate) fn reporter_parts(core: &str) -> Option<regex::Captures<'_>> {
    REPORTER_PARTS.captures(core)
}

/// A party that names no case of its own: the Crown, a state or people prosecuting, an attorney general,
/// a geographic/country name, or a court/government institution.
pub(crate) fn generic_party(name: &str) -> bool {
    let folded = legal_text::folded_words(name).join(" ");
    crown(name)
        || GENERIC_PARTY.is_match(&folded)
        || is_geographic_party(&folded)
        || is_institutional_party(&folded)
}

fn is_institutional_party(folded: &str) -> bool {
    matches!(
        folded,
        "hksar" | "united kingdom" | "great britain" | "northern ireland" | "european union"
            | "european commission" | "european parliament" | "republic of south africa"
            | "republic of kenya" | "republic of singapore" | "republic of the philippines"
            | "federal republic of nigeria" | "government of malaysia" | "union of india"
            | "state of" | "public prosecutor" | "director of public prosecutions"
            | "office of the ombudsman" | "ombudsman" | "solicitor general" | "advocate general"
            | "prosecutor general" | "registrar of" | "court of justice" | "court of appeal"
            | "court of appeals" | "supreme court" | "high court" | "federal court"
            | "district court" | "circuit court" | "constitutional court" | "sandiganbayan"
            | "privy council" | "house of lords" | "commissioner of" | "secretary of state"
            | "minister of" | "ministry of" | "department of" | "internal revenue"
            | "securities and exchange commission" | "federal trade commission"
    ) || folded.starts_with("office of the ")
        || folded.starts_with("court of ")
        || folded.ends_with(" court")
        || folded.ends_with(" tribunal")
        || folded.starts_with("ministry of ")
        || folded.starts_with("department of ")
        || folded.starts_with("director of ")
        || folded.starts_with("commissioner of ")
        || folded.starts_with("secretary of ")
        || folded.starts_with("minister of ")
        || folded.starts_with("minister for ")
}

fn is_geographic_party(folded: &str) -> bool {
    matches!(
        folded,
        "alabama" | "alaska" | "arizona" | "arkansas" | "california" | "colorado"
            | "connecticut" | "delaware" | "florida" | "georgia" | "hawaii" | "idaho"
            | "illinois" | "indiana" | "iowa" | "kansas" | "kentucky" | "louisiana"
            | "maine" | "maryland" | "massachusetts" | "michigan" | "minnesota"
            | "mississippi" | "missouri" | "montana" | "nebraska" | "nevada"
            | "new hampshire" | "new jersey" | "new mexico" | "new york"
            | "north carolina" | "north dakota" | "ohio" | "oklahoma" | "oregon"
            | "pennsylvania" | "rhode island" | "south carolina" | "south dakota"
            | "tennessee" | "texas" | "utah" | "vermont" | "virginia" | "washington"
            | "west virginia" | "wisconsin" | "wyoming"
            | "alberta" | "british columbia" | "manitoba" | "new brunswick"
            | "newfoundland" | "nova scotia" | "ontario" | "quebec" | "saskatchewan"
            | "canada" | "united states" | "america" | "england" | "wales" | "scotland"
            | "ireland" | "france" | "germany" | "spain" | "italy" | "australia"
            | "new zealand" | "india" | "singapore" | "hong kong" | "malaysia"
            | "philippines" | "kenya" | "nigeria" | "south africa"
            | "belize" | "guyana" | "barbados" | "jamaica" | "trinidad" | "tobago"
            | "dominica" | "grenada" | "bahamas" | "suriname" | "london" | "paris"
    )
}

/// The Crown as a party writes it ("R", "Regina", "Her Majesty the Queen in right of Ontario", "Sa Majesté le Roi").
pub(crate) fn crown(name: &str) -> bool {
    CROWN.is_match(&legal_text::folded_words(name).join(" "))
}

/// A back reference: `Ibid` or a supra (`supra note 4`, `above n 4`, `(n 4)`, `précité`), the note it numbers, and
/// whether it is OSCOLA's or French.
struct BackReference {
    form: Form,
    note: Option<u32>,
    oscola: bool,
    french: bool,
}

enum Core {
    Full(Box<Anchor>),
    Back(Hit, BackReference),
    /// A bare section symbol and its section.
    Unknown(Hit, String),
}

impl Core {
    fn span(&self) -> &Hit {
        match self {
            Core::Full(anchor) => &anchor.span,
            Core::Back(span, _) | Core::Unknown(span, _) => span,
        }
    }
}

pub(super) fn blank_citation(text: &str, form: Form, authority: Authority, core: Hit, reason: &str) -> Citation {
    Citation { form, authority, span: span(text, core.clone()), full_span: span(text, core), reasons: vec![reason.to_owned()],
        ..Citation::default() }
}

/// Puts what a tail read after a core on its citation: its pinpoints (and the reason that it read some), its
/// parentheticals and its pinpoint phrase.
pub(super) fn apply_tail(citation: &mut Citation, tail: &mut metadata::Tail) {
    if !tail.pinpoints.is_empty() || tail.pin_cite_kind.is_some() {
        citation.reasons.push("pinpoint_grammar".to_owned());
    }
    citation.pinpoints = std::mem::take(&mut tail.pinpoints);
    citation.parentheticals = std::mem::take(&mut tail.parentheticals);
    citation.fields.pin_cite = tail.pin_cite.take();
    citation.fields.pin_cite_kind = tail.pin_cite_kind.take();
}

/// A reference may inspect the same citation boundaries many times.
pub(crate) struct CitationRanges {
    starts: Vec<usize>,
    ends: Vec<usize>,
}

impl CitationRanges {
    pub(crate) fn new(ranges: impl Iterator<Item = Hit>) -> Self {
        let (mut starts, mut ends): (Vec<_>, Vec<_>) = ranges.map(|range| (range.start, range.end)).unzip();
        starts.sort_unstable();
        ends.sort_unstable();
        Self { starts, ends }
    }

    pub(crate) fn overlaps(&self, range: &Hit) -> bool {
        self.starts.partition_point(|start| *start < range.end)
            > self.ends.partition_point(|end| *end <= range.start)
    }

    /// The furthest end of a range that ends by `start`.
    fn previous(&self, start: usize) -> Option<usize> {
        self.ends.partition_point(|end| *end <= start).checked_sub(1).map(|index| self.ends[index])
    }

    pub(super) fn previous_end(&self, start: usize) -> usize {
        self.previous(start).unwrap_or(0)
    }

    pub(super) fn next_start(&self, end: usize, text_end: usize) -> usize {
        self.starts.get(self.starts.partition_point(|start| *start < end)).copied().unwrap_or(text_end)
    }

    fn push(&mut self, range: Hit) {
        if self.starts.last().is_none_or(|&last| last <= range.start) {
            self.starts.push(range.start);
        } else {
            self.starts.insert(self.starts.partition_point(|start| *start < range.start), range.start);
        }
        if self.ends.last().is_none_or(|&last| last <= range.end) {
            self.ends.push(range.end);
        } else {
            self.ends.insert(self.ends.partition_point(|end| *end < range.end), range.end);
        }
    }
}

fn open_range(start: usize, end: usize, taken: &CitationRanges) -> Option<Hit> {
    let range = start..end;
    (!taken.overlaps(&range)).then_some(range)
}

/// Whether an `id.` match sits inside an early reporter ditto citation (`84 id. 157`)
/// rather than a standalone `Id.` / `id.` back-reference.
pub(super) fn ditto_reporter_id(text: &str, start: usize, end: usize) -> bool {
    let before = &text[..start];
    let ws_before = before.trim_end_matches([' ', '\t']);
    if ws_before.len() == before.len() {
        return false;
    }
    let vol_start = ws_before.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let vol_len = ws_before.len() - vol_start;
    if !(1..=4).contains(&vol_len) || ws_before[..vol_start].ends_with(|c: char| c.is_alphanumeric()) {
        return false;
    }
    let after = &text[end..];
    let ws_after = after.trim_start_matches([' ', '\t']);
    if ws_after.len() == after.len() {
        return false;
    }
    let page_len = ws_after.len() - ws_after.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if !(1..=6).contains(&page_len) || ws_after[page_len..].starts_with(|c: char| c.is_alphanumeric()) {
        return false;
    }
    let line_prefix = ws_before[..vol_start].rsplit('\n').next().unwrap_or("");
    text[start..end].starts_with('i') || !line_prefix.trim().is_empty()
}

/// `Ibid`, `Id.`, `supra`, `above n`, `(n 4)`, `précité` and `op. cit.`
/// tokens outside every full citation core.
fn back_reference_cores(text: &str, taken: &CitationRanges) -> Vec<Core> {
    BACK_REFERENCE.captures_all(text).flatten().filter_map(|captures| {
        let whole = captures.get(0).unwrap();
        if captures.name("ibid").is_some()
            && (whole.as_str().starts_with("ID") || ditto_reporter_id(text, whole.start(), whole.end()))
        {
            return None;
        }
        if captures.name("ibid").is_some()
            && whole.as_str().to_ascii_lowercase().starts_with("as above")
        {
            let before = text[..whole.start()].trim_end();
            let boundary_ok = before.is_empty()
                || before.ends_with(['.', ';', '\n', '(', '['])
                || before.bytes().last().is_some_and(|b| b.is_ascii_digit());
            if !whole.as_str().starts_with('A') || !boundary_ok {
                return None;
            }
        }
        if captures.name("cited_above").is_some()
            && !text[..whole.start()].trim_end().ends_with([',', '('])
        {
            return None;
        }
        let range = open_range(whole.start(), whole.end(), taken)?;
        let note = ["supra_note", "above_note", "note_above", "oscola_note", "etal_note", "precite_note", "opcit_note"]
            .iter()
            .find_map(|name| captures.name(name))
            .and_then(|value| value.as_str().parse().ok());
        Some(Core::Back(range, BackReference {
            form: if captures.name("ibid").is_some() { Form::Ibid } else { Form::Supra },
            note,
            oscola: captures.name("oscola").is_some(),
            french: captures.name("precite").is_some(),
        }))
    }).collect()
}

/// eyecite's unknown citation: a bare `§ 1983` that is neither inside a
/// citation nor the pinpoint of the reference right in front of it.
fn unknown_cores(text: &str, cores: &[Core]) -> Vec<Core> {
    // Eyecite's tokenizer suppresses a section token inside a citation token,
    // even when the native occurrence extent ends earlier than that source token.
    let taken = CitationRanges::new(cores.iter().flat_map(|core| {
        std::iter::once(core.span().clone()).chain(match core {
            Core::Full(anchor) => anchor.source_span.clone(),
            _ => None,
        })
    }));
    SECTION_SYMBOL.captures_all(text)
        .filter_map(|captures| {
            let whole = captures.get(0).unwrap();
            let range = open_range(whole.start(), whole.end(), &taken)?;
            if taken.previous(range.start).is_some_and(|end| {
                let gap = text[end..range.start].trim_start_matches(|character: char| {
                    javascript_whitespace(character) || character == ','
                });
                gap.is_empty() || gap.trim_end_matches(javascript_whitespace) == "at"
            }) {
                return None;
            }
            Some(Core::Unknown(range, captures["section"].to_owned()))
        })
        .collect()
}

fn full_citation(
    text: &str,
    anchor: &Anchor,
    previous_end: usize,
    limit: usize,
    reach: usize,
    options: Option<&Options>,
) -> Citation {
    let mut core = anchor.span.clone();
    let source_core = anchor.source_span.as_ref().unwrap_or(&anchor.span);
    let (kind, kind_reason) = anchor.family.unwrap_or((Authority::Unknown, "citation_grammar"));
    // A treaty series the in-text grammar found first is still styled by the treaty's title.
    let kind = if anchor.reading.as_ref().is_some_and(|reading| reading.family().0 == Authority::Treaty) { Authority::Treaty } else { kind };
    // A year, volume, series and page written after a style of cause with two parties is a report,
    // however its series reads ("Gowan v. Christie (1873) LR 273").
    // An article's quoted title naming a case ("“R v Fir and the Rest” (2032) …", "« Comment on Fen v Ash » (2022) …")
    // is no style of cause, nor is any title before a journal the registry knows and no reporter is named as ("A Comment
    // on Fen Ltd v Ash (1986-87) 12 Can Bus LJ 43").
    let registry = crate::registry::registry();
    let journal_named = anchor.reading.as_ref().and_then(|reading| reading.fields.reporter.as_deref()).is_some_and(|surface|
        registry.any_journal_by_surface(surface, |journal| journal.verified()) && !registry.has_reporter_surface(surface));
    let reported = (kind == Authority::Journal && !journal_named).then(|| case_style_start(text, core.start, previous_end))
        .filter(|start| {
            let cs_start = previous_end.max(crate::text::window_start(text, *start, 48));
            *start < core.start
                && CASE_VERSUS.is_match_screened(&text[*start..core.start])
                && !text[*start..core.start].contains(['\u{201c}', '\u{201d}', '"', '\u{ab}', '\u{bb}'])
                && COMMENTED_SUBJECT.find_screened(&text[cs_start..*start]).is_none()
        });
    let kind = if reported.is_some() { Authority::Case } else { kind };
    let has_section = anchor.reading.as_ref().is_some_and(crate::classify::Reading::has_section);
    // Parentheses inside a section identifier (1.401(a)-1) are not a
    // subdivision: the section's suffix is part of its core and its section.
    // A next citation that begins before this one's core ends leaves nothing to read after it.
    let section_suffix = if has_section && source_core.end < limit {
        let mut cap = limit.min(source_core.end + 64);
        while cap < limit && !text.is_char_boundary(cap) { cap += 1; }
        LAW_SUBDIVISION.captures_screened(text.get(source_core.end..cap).unwrap_or_default())
            .and_then(|captures| captures.name("section_suffix"))
            .map(|suffix| source_core.end..source_core.end + suffix.end())
    } else { None };
    if let Some(suffix) = &section_suffix {
        core.end = core.end.max(suffix.end);
    }
    // Read actual subdivisions here so `(a)` is never a parenthetical.
    let subdivision_start = section_suffix.as_ref().map_or(source_core.end, |suffix| suffix.end);
    let subdivision = (has_section && subdivision_start < limit)
        .then(|| {
            let mut cap = limit.min(subdivision_start + 64);
            while cap < limit && !text.is_char_boundary(cap) { cap += 1; }
            LAW_SUBDIVISION.find_screened(text.get(subdivision_start..cap).unwrap_or_default())
        })
        .flatten()
        .map(|matched| subdivision_start..subdivision_start + matched.end());
    let core_text = &text[core.clone()];
    // The Charter's title and the pinpoint written between it and its enacting instrument.
    let charter = (kind_reason == "charter_grammar").then(|| CHARTER.captures_all(&text[previous_end..core.end]).flatten()
        .filter(|captures| captures.name("source").is_some_and(|source| previous_end + source.end() == core.end))
        .last().and_then(|captures| captures.name("title").map(|title| (previous_end + title.start(), previous_end + title.end(),
            captures.name("pin").map(|pin| previous_end + pin.start()..previous_end + pin.end()))))).flatten();
    // An unreported order's style of cause written before its date, place and court: "Fen Mills
    // Inc. (Re) (4 May 2036), Toronto, Ont Sup Ct J [Commercial List] CV-36-00712345-00CL".
    // So is one written before the order it names: "Re Fen Ltd, Order of Madam Justice Ash dated
    // July 21, 2036, Court File No. CV-36-11363-00CL".
    let dated_style = (kind_reason == "court_file_grammar").then(|| {
        let window = &text[previous_end..core.start];
        // The date or the order nearest the file number, in the paragraph that cites it.
        let at = previous_end + window.match_indices(" (").map(|(at, _)| at)
            .filter(|at| window[at + 2..].starts_with(|character: char| character.is_ascii_digit()))
            // An order's words may open the citation itself ("…, Order of Madam Justice Ash dated …, No. S-1").
            .chain(ORDER_OF.find_all(&text[previous_end..core.end]).map(|found| found.start())
                .filter(|at| previous_end + at < core.start)).max()?;
        let floor = text[previous_end..at].rfind("\n\n").map_or(previous_end, |blank| previous_end + blank + 2);
        Some((case_style_start(text, at, floor), at)).filter(|(start, _)| *start < at)
    }).flatten();
    let styled_start = match kind {
        _ if charter.is_some() => charter.as_ref().unwrap().0,
        // An order or endorsement known by its file number is named by the matter its clause
        // opens with when it has no style of cause ("In the Matter of the Compromise or
        // Arrangement of Ash Ltd, Court File No 2601-04417").
        Authority::Case if kind_reason == "court_file_grammar" => dated_style.map(|(start, _)| start)
            .or_else(|| Some(case_style_start(text, core.start, previous_end)).filter(|start| *start < core.start)).or_else(|| {
                let floor = styled_floor(text, previous_end, core.start);
                let blank = text[floor..core.start].len() - text[floor..core.start].trim_start_matches(javascript_whitespace).len();
                style_span_start(text, floor + blank, core.start)
                    .filter(|start| MATTER_STYLE.is_match_screened(&text[*start..core.start]))
            }).unwrap_or(core.start),
        Authority::Case => match anchor.claimed_style {
            Some((cached_floor, cached_start))
                if cached_floor == previous_end
                    || (cached_floor <= previous_end
                        && previous_end <= cached_start
                        && cached_start <= core.start) =>
            {
                cached_start
            }
            _ => case_style_start(text, core.start, previous_end),
        },
        Authority::Statute => statute_style_start(text, core.start, previous_end),
        Authority::Treaty => treaty_style_start(text, core.start, previous_end),
        // A dictionary or encyclopedia entry opens with its own title.
        _ if matches!(kind_reason, "dictionary_grammar" | "encyclopedia_grammar") => core.start,
        Authority::Journal | Authority::Book | Authority::ParliamentaryPaper | Authority::GovernmentDocument =>
            work_style_start(text, core.start, previous_end),
        Authority::Webpage if kind_reason == "webpage" => work_style_start(text, core.start, previous_end),
        _ if matches!(kind_reason, "correspondence_grammar" | "archival_grammar") => work_style_start(text, core.start, previous_end),
        // An online-only source is styled with the publisher and title in
        // front of the link; every other unclassified span carries no
        // styled prefix.
        _ if kind_reason == "online_grammar" => {
            let lead = link_lead_start(text, core.start, previous_end);
            Some(work_style_start(text, lead, previous_end)).filter(|start| *start < lead).unwrap_or(core.start)
        }
        _ => core.start,
    };
    // A name runs over at most three lines of a page and a few hundred characters: one longer
    // took in a letterhead, an index or a record's prose ("Canada (AG) v. Northrop Grumman
    // Overseas ⏎ ss. 50, 18.2 Rule 398 ⏎ 13, 14, 214, …"), and the citation has no name. So
    // does one that holds a telephone or fax number or an address, which is a letterhead's, and
    // a lone label before a link ("French: https://…").
    // A bill's citation holds its own title ("Bill C-9, An Act to …"): what comes before it is
    // no name of it.
    let styled_start = if charter.is_none() && (text[styled_start..core.start].matches("\n\n").count() > 2
        || text[styled_start..core.start].chars().count() > 250
        || contact_line(&text[styled_start..core.start])
        || core_text.starts_with("Bill ") && core_text.contains(',')) { core.start } else { styled_start };
    let short_pin = anchor.reading.as_ref().and_then(|reading| reading.short_at).map(|at| source_core.start + at);
    let short_form = short_pin.is_some();
    // A bare comma-page pinpoint follows a reported case or journal (", 153", ", 580", ", 15 [32]").
    let bare_page = matches!(kind, Authority::Case | Authority::Journal)
        && anchor.reading.as_ref().is_some_and(|reading| reading.fields.reporter.is_some());
    let mut tail = if options.is_none() {
        metadata::native_tail(text, core.end, limit)
    } else { metadata::tail(
        text,
        short_pin.unwrap_or_else(|| subdivision.as_ref().map_or(core.end, |range| range.end)),
        limit,
        TailRules {
            core_end: Some(core.end),
            post_citation: anchor.reading.as_ref().filter(|reading| options.is_some() && reading.source_captured() && !short_form).map(|reading| {
                let source = match reading.family().0 {
                        Authority::Case => metadata::PostCitation::Case,
                        Authority::Journal => metadata::PostCitation::Journal,
                        _ => metadata::PostCitation::Law,
                };
                (source, source_core.end, reach)
            }),
            bare_page,
            oscola: false,
            // An online work's pinpoint precedes its link: "(2022) at 2, 13 online: <...>".
            inner: (kind_reason == "online_grammar").then(|| text[styled_start..core.start]
                .rfind(" at ").map(|at| (styled_start + at + 1, core.start))).flatten(),
        },
    ) };
    if let Some(pin) = charter.as_ref().and_then(|(_, _, pin)| pin.clone()) {
        let written = text[pin.clone()].trim_start_matches(|character: char| character == ',' || javascript_whitespace(character));
        let start = pin.end - written.len();
        let first = written.trim_start_matches(|character: char| !character.is_ascii_digit());
        let first = first.split(|character: char| !(character.is_ascii_alphanumeric() || character == '.')).next().unwrap_or("");
        // The French Charter numbers its articles ("art 7").
        let kind = if written.starts_with("art") { PinpointKind::Article } else { PinpointKind::Section };
        tail.pinpoints.insert(0, Pinpoint { kind, first: first.to_owned(),
            span: span(text, start..pin.end), last: None });
    }
    if let Some(range) = subdivision {
        tail.pinpoints.insert(
            0,
            Pinpoint {
                kind: PinpointKind::Subsection,
                first: text[range.clone()].to_owned(),
                span: span(text, range),
                last: None,
            },
        );
    }
    // An online work's name and title end where the words that introduce its link, or its
    // pinpoint, begin: “Title” (22 October 2024) online: [...], “Title” (2022) at 2, 13 online: <...>.
    let name_end = if let Some((_, title_end, _)) = &charter { *title_end }
        else if let Some(end) = dated_style.filter(|(start, _)| *start == styled_start).map(|(_, end)| end) { end }
        else if kind_reason == "online_grammar" {
        let lead = link_lead_start(text, core.start, styled_start);
        text[styled_start..lead].rfind(" at ").filter(|at| text[styled_start + at + 4..].starts_with(|c: char| c.is_ascii_digit()))
            .map_or(lead, |at| styled_start + at)
    } else { core.start };
    let style_end = trim_style_end(text, styled_start, name_end);
    // A report left blank for a later volume, and the year before it, close a case's style ("Bean v. State, — Nev. —,
    // 398 P.2d 251"); the year is the decision's.
    let blank = (kind == Authority::Case && styled_start < style_end)
        .then(|| BLANK_REPORT.captures_screened(&text[styled_start..style_end]))
        .flatten();
    let blank_year = blank.as_ref().and_then(|captures| captures.name("year")).map(|year| year.as_str().to_owned());
    let style_end = blank.map_or(style_end, |captures| trim_style_end(text, styled_start, styled_start + captures.get(0).unwrap().start()));
    let observed_name = text[styled_start..style_end].trim_matches(|character: char| {
        javascript_whitespace(character) || ",;:.".contains(character)
    });
    let observed_name = if kind == Authority::Treaty {
        TRAILING_DATE.find_screened(observed_name)
            .map_or(observed_name, |date| observed_name[..date.start()].trim())
    } else {
        observed_name
    };
    let short_name = if observed_name.is_empty() {
        tail.short.clone()
    } else {
        Some(observed_name.to_owned())
    };
    let authority = if kind_reason == "online_grammar" { Authority::Webpage } else { kind };
    let mut citation = blank_citation(
        text,
        if short_form { Form::Short } else { Form::Full },
        authority,
        core.clone(),
        kind_reason,
    );
    if styled_start < core.start {
        citation.reasons.push("same_text_style".to_owned());
        let mut style_end = style_end;
        // A treaty's signature date sits between its title and its series.
        if kind == Authority::Treaty {
            if let Some(date) = TRAILING_DATE.find_screened(&text[styled_start..core.start]) {
                style_end = trim_style_end(text, styled_start, styled_start + date.start());
            }
        }
        citation.style = Some(span(text, styled_start..style_end));
    }
    apply_tail(&mut citation, &mut tail);
    if tail.short.is_some() {
        citation.reasons.push("short_form_suffix".to_owned());
    }
    if authority == Authority::Unknown && kind_reason == "citation_grammar" {
        citation.reasons.push("kind_unclassified".to_owned());
    }
    if kind_reason == "online_grammar" {
        citation.reasons.push("webpage".to_owned());
    }
    if short_form {
        citation.reasons.push("short_form".to_owned());
    }
    citation.short_name = short_name;
    let mut full_start = styled_start;
    // A short form's case name written in front of it ("Roe, 410 U.S. at 160").
    if short_form && styled_start == core.start {
        if let Some(name) = antecedent_name(text, core.start, previous_end) {
            citation.short_name = Some(text[name.clone()].to_owned());
            citation.style = Some(span(text, name.clone()));
            full_start = name.start;
        }
    }
    if kind_reason == "online_grammar" {
        tail.end = tail.end.max(online_extent(text, &core, limit));
        // An unstyled link keeps the bracket that encloses it whole.
        if styled_start == core.start && link_end_with_closer(text, &core) > core.end {
            full_start -= 1;
        }
    }
    citation.full_span = span(text, full_start..tail.end);
    citation.explicit_short_name = tail.short;
    citation.fields.explicit_short_span = tail.short_span;
    if let Some(date) = tail.court_date {
        citation.fields.court_text = date.court;
        citation.fields.year = date.year;
        citation.fields.month = date.month;
        citation.fields.day = date.day;
    }
    citation.fields.year = citation.fields.year.take().or(blank_year);
    if let Some((options, reading)) = options.zip(anchor.reading.clone()) {
        crate::classify::apply(&mut citation, reading, options);
        // A work a government body wrote is a government document, and a link whose title
        // names an enactment or a treaty cites that enactment or treaty.
        let style = citation.style.as_ref().map_or("", |style| style.text.as_str());
        citation.authority = match citation.authority {
            Authority::Book | Authority::Journal if GOVERNMENT_AUTHOR.is_match_screened(style) =>
                Authority::GovernmentDocument,
            Authority::Journal if reported.is_some() => Authority::Case,
            Authority::Webpage if LEGISLATIVE_TITLE.is_match_screened(style) =>
                if ["Treaty", "Agreement", "Convention", "Accord", "Covenant", "Protocol"].iter().any(|word| style.contains(word)) {
                    Authority::Treaty
                } else { Authority::Statute },
            authority => authority,
        };
        if let Some(suffix) = section_suffix {
            if let Some(section) = &mut citation.fields.section {
                section.push_str(&text[suffix]);
            }
        }
    }
    // Occurrence-only reading stops at the native occurrence fields.
    // Registry identity and source metadata belong to the full citation API.
    if options.is_none() { return citation; }
    if citation.form == Form::Full && citation.authority.is_legislation() {
        if let Some((loc_start, mut pins)) =
            references::pre_of_locator(text, previous_end, citation.full_span.start)
        {
            citation.full_span = span(text, loc_start..citation.full_span.end);
            if !pins.is_empty() {
                pins.append(&mut citation.pinpoints);
                citation.pinpoints = pins;
                if !citation.reasons.iter().any(|r| r == "pinpoint_grammar") {
                    citation.reasons.push("pinpoint_grammar".to_owned());
                }
            }
        }
    }
    citation.fields.extra = tail.extra;
    citation.fields.publisher = citation.fields.publisher.or(tail.publisher);
    citation.parties = citation.style.as_ref().filter(|_| citation.authority == Authority::Case)
        .and_then(|style| metadata::parties(&style.text));
    // Part I of the Constitution Act, 1982 is the Charter, by the name McGill gives it, whether or
    // not the citation writes that name before it.
    if kind_reason == "charter_grammar" && citation.style.is_none() {
        citation.fields.instrument_title = Some(if core_text.starts_with("partie") {
            "Charte canadienne des droits et libertés" } else { "Canadian Charter of Rights and Freedoms" }.to_owned());
    }
    if citation.explicit_short_name.is_none() {
        if citation.authority == Authority::Case {
            if let Some(short) = citation
                .style
                .as_ref()
                .and_then(|style| style_parenthetical_short_name(&style.text))
            {
                citation.explicit_short_name = Some(short);
            }
        } else if let Some((short, short_span)) = acronym_short_name(text, &citation) {
            citation.explicit_short_name = Some(short);
            citation.fields.explicit_short_span = Some(short_span);
        }
    }
    citation
}

fn acronym_short_name(text: &str, citation: &Citation) -> Option<(String, crate::model::Span)> {
    const SKIP: &[&str] = &[
        "UK", "NZ", "US", "USA", "EU", "UN", "CA", "CAN", "AUS", "CTH", "NSW", "VIC", "QLD",
        "WA", "SA", "TAS", "NT", "ACT", "IMP", "SCOT", "NI", "QC", "ON", "BC", "AB", "MB", "SK",
        "NB", "NS", "PE", "NL", "YT", "NU", "HL", "PC", "SC", "HC", "FC", "CF", "ED", "EDS",
        "SUPRA", "INFRA", "IBID", "ID", "EN", "FR", "CC", "SCA",
    ];
    for part in &citation.parentheticals {
        if !matches!(
            part.kind,
            crate::model::ParentheticalKind::Explanatory | crate::model::ParentheticalKind::Court
        ) {
            continue;
        }
        let raw = part.content.trim();
        let head = [" Act", " Code", " Law", " Rules", " Order", " Regulation"]
            .iter()
            .find_map(|suffix| raw.strip_suffix(suffix))
            .unwrap_or(raw)
            .trim();
        if !(2..=10).contains(&head.len())
            || !head.chars().all(|character| character.is_ascii_uppercase() || character.is_ascii_digit())
            || head.chars().filter(char::is_ascii_uppercase).count() < 2
            || SKIP.contains(&head)
            || head.chars().all(|character| matches!(character, 'I' | 'V' | 'X'))
        {
            continue;
        }
        let prefix = text.get(citation.full_span.start..part.span.start)?;
        let initials: Vec<char> = prefix
            .split(|character: char| !character.is_alphanumeric())
            .filter_map(|word| word.chars().next().filter(char::is_ascii_alphabetic))
            .map(|character| character.to_ascii_uppercase())
            .collect();
        let mut cursor = 0usize;
        let matches_initials = head
            .chars()
            .filter(char::is_ascii_uppercase)
            .all(|needed| {
                if let Some(rel) = initials[cursor..].iter().position(|&initial| initial == needed) {
                    cursor += rel + 1;
                    true
                } else {
                    false
                }
            });
        if matches_initials {
            return Some((raw.to_owned(), part.span.clone()));
        }
    }
    None
}

fn style_parenthetical_short_name(style: &str) -> Option<String> {
    let trimmed = style.trim_end();
    if !trimmed.ends_with(')') {
        return None;
    }
    let inner_end = trimmed.len() - 1;
    let mut depth = 1i32;
    let open = trimmed[..inner_end].char_indices().rev().find_map(|(at, ch)| {
        depth += match ch {
            ')' => 1,
            '(' => -1,
            _ => 0,
        };
        (depth == 0).then_some(at)
    })?;
    let inner = trimmed[open + 1..inner_end].trim();
    if let Some(defined) = metadata::defined_short_form(inner) {
        return Some(defined.to_owned());
    }
    let rest = inner.strip_prefix("The ")?;
    if !rest.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        || inner.split_whitespace().count() < 2
        || inner.len() > 60
        || matches!(inner, "The King" | "The Queen" | "The Crown")
    {
        return None;
    }
    Some(inner.to_owned())
}

fn back_citation(text: &str, core: &Hit, back: &BackReference, previous_end: usize, limit: usize) -> Citation {
    let inline_reference = INLINE_REFERENCE.find_screened(&text[core.clone()]).map(|matched| crate::InlineReference {
        span: span(text, core.start + matched.start()..core.start + matched.end()),
        note: INLINE_NOTE.captures_screened(matched.as_str()).and_then(|captures|
            captures.name("note").and_then(|note| note.as_str().parse().ok())),
    });
    let mut tail = metadata::tail(text, core.end, limit, TailRules {
        core_end: inline_reference.as_ref().map(|reference| reference.span.end),
        oscola: back.oscola,
        ..TailRules::default()
    });
    let mut citation = blank_citation(text, back.form, Authority::Unknown, core.clone(), "reference_grammar");
    citation.fields.note = back.note;
    citation.fields.inline_reference = inline_reference;
    if back.french {
        citation.language = Some("fr".to_owned());
    }
    let name = (back.form == Form::Supra).then(|| antecedent_name(text, core.start, previous_end)).flatten();
    // A supra that opens a parenthesis opens with it ("(supra note 6 at 679)").
    let opened = back.form == Form::Supra && text[..core.start].ends_with('(');
    let start = name.as_ref().map_or(core.start - usize::from(opened), |name| name.start);
    if let Some(name) = name {
        citation.reasons.push("same_text_style".to_owned());
        citation.short_name = Some(text[name.clone()].to_owned());
        citation.style = Some(span(text, name));
    }
    apply_tail(&mut citation, &mut tail);
    citation.full_span = span(text, start..tail.end);
    citation
}

/// Every core in document order: full anchors, back references, then bare
/// section symbols, never overlapping.
fn cores(text: &str, options: &Options, scopes: &[usize], enrich: bool) -> Vec<Core> {
    let Some(notes) = &options.notes else { return cores_in(text, options, scopes, enrich); };
    // Notes are supplied separately; a joined document must preserve those
    // input boundaries before competing discovery matches suppress each other.
    let mut boundaries = notes.iter().flat_map(|note| [note.start, note.end])
        .chain([0, text.len()]).collect::<Vec<_>>();
    boundaries.sort_unstable();
    boundaries.dedup();
    // Each input is read on its own, so they are read at once.
    let ranges = boundaries.windows(2).map(|range| (range[0], range[1])).collect::<Vec<_>>();
    let (text, options): (std::sync::Arc<str>, Options) = (text.into(), options.clone());
    crate::read_each(ranges, move |&(start, end)| {
        let shift = |range: &mut Hit| *range = range.start + start..range.end + start;
        cores_in(&text[start..end], &options, &[], enrich).into_iter().map(move |mut core| {
            match &mut core {
                Core::Full(anchor) => {
                    shift(&mut anchor.span);
                    if let Some(source) = &mut anchor.source_span { shift(source); }
                }
                Core::Back(span, _) | Core::Unknown(span, _) => shift(span),
            }
            core
        }).collect::<Vec<_>>()
    }).into_iter().flatten().collect()
}

fn cores_in(text: &str, options: &Options, scopes: &[usize], enrich: bool) -> Vec<Core> {
    let mut cores = citation_anchors(text, options, scopes, enrich).into_iter().map(|anchor| Core::Full(Box::new(anchor))).collect::<Vec<_>>();
    if !enrich { return cores; }
    let taken = CitationRanges::new(cores.iter().map(|core| core.span().clone()));
    let back = crate::prof::measure(&crate::prof::BACK_REFS_NS, || back_reference_cores(text, &taken));
    cores.extend(back);
    cores.sort_by_key(|core| core.span().start);
    let unknown = unknown_cores(text, &cores);
    cores.extend(unknown);
    cores.sort_by_key(|core| core.span().start);
    cores
}

/// Every citation in document order, numbered by position.
pub fn find(text: &str, options: &Options) -> Vec<Citation> {
    discover(text, options, true)
}

/// Native citation occurrences, without source-only discoveries or identity and
/// name-reference metadata that the occurrence projection does not consume.
pub fn find_occurrences(text: &str, options: &Options) -> Vec<Citation> {
    discover(text, options, false)
}

/// Reference occurrences use the same discovery, written names and pinpoint
/// extents as citation occurrences. The inline marker remains a separate span.
pub fn find_references(text: &str) -> Vec<Citation> {
    discover(text, &Options::default(), true).into_iter()
        .filter(|citation| citation.fields.inline_reference.is_some()).collect()
}

pub(crate) fn discover(text: &str, options: &Options, enrich: bool) -> Vec<Citation> {
    let mut scopes = options.notes.iter().flatten()
        .flat_map(|note| [note.start, note.end]).collect::<Vec<_>>();
    scopes.sort_unstable();
    let mut cores = cores(text, options, &scopes, enrich);
    if cores.is_empty() {
        if !enrich {
            return Vec::new();
        }
        let mut refs = case_name_references(
            text,
            &[],
            options.early_references,
            options.units.as_deref(),
            options.split_tier,
        );
        refs.sort_by_key(|citation| citation.span.start);
        postprocess::trim_outer_whitespace(text, &mut refs);
        for (index, citation) in refs.iter_mut().enumerate() {
            citation.index = index;
        }
        return refs;
    }
    // A parenthetical short-form definition immediately after a core ("CPR Pt 35.6 (“CPR PD 35”)")
    // belongs to that citation rather than spawning a duplicate nested full citation.
    let mut keep = vec![true; cores.len()];
    let mut prev_idx = 0usize;
    for i in 1..cores.len() {
        let prev_end = cores[prev_idx].span().end;
        let cur = cores[i].span();
        let between = text.get(prev_end..cur.start).unwrap_or("");
        if let Some(open_rel) = between.find('(') {
            if !between[..open_rel].contains(['.', ';', '\n']) {
                let open = prev_end + open_rel;
                if let Some(close_rel) = text.get(cur.end..).and_then(|after| after.find(')')) {
                    let close = cur.end + close_rel;
                    if !text[cur.end..close].contains(['(', '.', ';', '\n'])
                        && text.get(open + 1..close).is_some_and(|inner| metadata::defined_short_form(inner).is_some())
                    {
                        keep[i] = false;
                        continue;
                    }
                }
            }
        }
        prev_idx = i;
    }
    if keep.iter().any(|&k| !k) {
        let mut iter = keep.into_iter();
        cores.retain(|_| iter.next().unwrap_or(true));
    }
    // Paragraph tokens inside a recognized citation are suppressed by the
    // source tokenizer's overlap rule; keep those newlines inside its token.
    let source_spans: Vec<_> = cores.iter().filter_map(|core| match core {
        Core::Full(anchor) if anchor.reading.as_ref().is_some_and(crate::classify::Reading::source_captured) =>
            Some(anchor.source_span.as_ref().unwrap_or(&anchor.span)),
        _ => None,
    }).collect();
    let paragraphs: Vec<_> = text.match_indices('\n').map(|(at, _)| at).filter(|at| {
        let next = source_spans.partition_point(|span| span.end <= *at);
        source_spans.get(next).is_none_or(|span| *at < span.start)
    }).collect();
    let mut citations = Vec::with_capacity(cores.len());
    let mut floors = Vec::with_capacity(cores.len());
    let mut previous_end = 0;
    // Whether the text between each core and the next is a parallel's gap, read once whatever core reaches past it.
    let gaps: Vec<std::cell::OnceCell<bool>> = (1..cores.len()).map(|_| std::cell::OnceCell::new()).collect();
    let gap = |at: usize| *gaps[at].get_or_init(|| metadata::parallel_gap(text,
        cores[at].span().end.min(cores[at + 1].span().start), cores[at + 1].span().start));
    crate::prof::measure(&crate::prof::DISCOVER_LOOP_NS, || {
    for (index, core) in cores.iter().enumerate() {
        let core_span = core.span();
        let scope_end = if options.notes.is_some() {
            scopes.get(scopes.partition_point(|at| *at <= core_span.start)).copied().unwrap_or(text.len())
        } else { text.len() };
        let limit = cores.get(index + 1).map_or(text.len(), |next| next.span().start).min(scope_end);
        let floor = previous_end.min(core_span.start).max(scope_floor(&scopes, core_span.start));
        // A full case's trailing court/date may follow its parallels, never
        // a later citation with other text in between ("..., at para 162.
        // The ... R v Fontaine, [2004] 1 SCR 702": that bracketed year is
        // Fontaine's, not Stone's).
        let paragraph_end = paragraphs.get(paragraphs.partition_point(|at| *at < core_span.end)).copied()
            .unwrap_or(text.len()).min(scope_end);
        let reach = (index..cores.len() - 1)
            .find(|&at| cores[at + 1].span().start >= paragraph_end || !gap(at))
            .map_or(paragraph_end, |at| cores[at + 1].span().start.min(paragraph_end));
        let mut citation = match core {
            Core::Full(anchor) => full_citation(text, anchor, floor, limit, reach, enrich.then_some(options)),
            Core::Back(span, back) => {
                // Never match hyphenated compound words like "supra-national" or "supra-constitutional".
                if back.form == Form::Supra
                    && text[span.end..].starts_with(['-', '\u{2013}', '\u{2014}'])
                {
                    continue;
                }
                let c = back_citation(text, span, back, floor, limit);
                // Bare prose `"supra"` with no authority name, no note number, no pinpoint,
                // no inline reference, and no enclosing parenthesis (e.g. "as discussed supra")
                // is an internal prose cross-reference rather than an authority citation.
                if c.form == Form::Supra {
                    if c.style.is_none()
                        && c.fields.note.is_none()
                        && c.pinpoints.is_empty()
                        && c.fields.inline_reference.is_none()
                        && !back.oscola
                        && !text[..span.start].ends_with('(')
                    {
                        continue;
                    }
                    // Internal prose cross-references ("See supra note 57 and accompanying text",
                    // "(supra, at para. 94 of these reasons)") point to this document, not an authority.
                    let after_end = (c.full_span.end + 48).min(text.len());
                    let mut after_end = after_end;
                    while after_end < text.len() && !text.is_char_boundary(after_end) {
                        after_end += 1;
                    }
                    let tail_after = text[c.span.end..after_end]
                        .split('\n')
                        .next()
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if [
                        "and accompanying text",
                        "text accompanying",
                        "of these reasons",
                        "of this judgment",
                        "of this opinion",
                        "of this decision",
                    ]
                    .iter()
                    .any(|p| tail_after.contains(p))
                    {
                        continue;
                    }
                }
                c
            }
            Core::Unknown(span, section) => {
                let mut citation = blank_citation(text, Form::Unknown, Authority::Unknown, span.clone(), "section_symbol");
                citation.fields.section = Some(section.clone());
                citation
            }
        };
        // A short form written right after a supra ("Kaiser Foundation, supra, 13 Cal.App.5th at 1146") is named by it:
        // the supra is the short form's name, no reference of its own.
        if citation.form == Form::Short && citations.last().is_some_and(|supra: &Citation| supra.form == Form::Supra
            && supra.style.is_some() && text[supra.full_span.end.min(core_span.start)..core_span.start]
                .trim_matches(|character: char| character == ',' || javascript_whitespace(character)).is_empty()) {
            let supra = citations.pop().expect("the supra");
            floors.pop();
            citation.full_span = span(text, supra.full_span.start..citation.full_span.end);
            citation.short_name = supra.short_name;
            citation.style = supra.style;
        }
        if enrich {
            if let Some(subject) = commented_work(text, &mut citation, &citations, &floors) {
                citations.truncate(subject);
                floors.truncate(subject);
            }
            citation.signal = signal(text, floor, citation.full_span.start);
        }
        // The style floor follows the native pinpoint/short-form suffix;
        // source parentheticals retain their independent full extent. Every
        // citation is a floor, so a style never reaches back into a preceding
        // supra/ibid pinpoint ("supra note 3 at para 43. R v Lukacs").
        previous_end = citation.fields.explicit_short_span.as_ref().or(citation.fields.pin_cite.as_ref())
            .map_or(core_span.end, |suffix| suffix.end.max(core_span.end));
        citations.push(citation);
        floors.push(floor);
    }
    });
    let mut citations = join_links(text, join_legislation(text, citations));
    citations = postprocess::expand_ditto_reporter_id(text, citations);
    if enrich {
        let references = crate::prof::measure(&crate::prof::CASE_NAME_REFS_NS, || {
            case_name_references(
                text,
                &citations,
                options.early_references,
                options.units.as_deref(),
                options.split_tier,
            )
        });
        citations.extend(references);
    }
    citations.sort_by_key(|citation| citation.span.start);
    postprocess::trim_outer_whitespace(text, &mut citations);
    for (index, citation) in citations.iter_mut().enumerate() {
        citation.index = index;
    }
    citations
}

/// Note cross-references (`supra note 4`, `infra note 12`, `see footnote 7`,
/// `above n 4`, `(n 4)`, `note 4 ci-dessus`) with the direction they point.
pub fn note_references(text: &str) -> Vec<NoteReference> {
    NOTE_CROSS_REFERENCE.captures_all(text)
        .flatten()
        .filter_map(|captures| {
            let whole = captures.get(0)?;
            let (note, direction) = if let Some(note) = captures.name("note") {
                let direction = if captures.name("back").is_some() {
                    NoteDirection::Back
                } else if captures.name("forward").is_some() {
                    NoteDirection::Forward
                } else {
                    NoteDirection::Unspecified
                };
                (note, direction)
            } else if let Some(note) = captures.name("oscola_note") {
                (note, NoteDirection::Back)
            } else {
                let direction = if captures.name("fr_back").is_some() {
                    NoteDirection::Back
                } else {
                    NoteDirection::Forward
                };
                (captures.name("fr_note")?, direction)
            };
            Some(NoteReference {
                span: span(text, whole.start()..whole.end()),
                note: note.as_str().parse().ok()?,
                direction,
            })
        })
        .collect()
}

/// Whether `text` holds a citation core or a two-party case name.
pub fn has_citation(text: &str) -> bool {
    !citation_hits(text).is_empty() || CASE_NAME.is_match_screened(text)
}

/// Build this module's lazily built statics now ([`crate::warm`]).
pub(crate) fn warm() {
    warm_grammars();
    secondary::warm();
}
