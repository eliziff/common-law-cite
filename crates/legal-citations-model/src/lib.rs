//! The citation engine's types (a citation and what it holds, a note's range, a pinpoint as a draft holds it), and the
//! engine's calls structure inference makes (`engine`). A crate that reads citations compiles against this crate alone;
//! legal-citations defines the calls, and re-exports all of it as `legal_citations::model`.
//! The typed citation model every consumer reads.
//!
//! A [`Citation`] answers two independent questions, mirroring eyecite's class
//! hierarchy without inheriting its US-only assumptions:
//!
//! * [`Form`]: how the text refers to the authority (a full citation, a short
//!   form, `supra`, `ibid`/`Id.`, a bare case-name reference).
//! * [`Authority`]: what kind of authority it is (a case, a statute, a
//!   regulation, a journal article, a book, a parliamentary paper, ...).
//!
//! Offsets are byte offsets into the text passed to `legal_citations::extract`; the
//! JSON surface converts them to the unit a caller asks for (see
//! `legal_citations::OffsetUnit`).

use serde::{Deserialize, Serialize};

/// How a citation refers to its authority.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub enum Form {
    /// A complete first reference: `R v Jordan, 2016 SCC 27`.
    Full,
    /// A reporter short form: `123 F.3d at 456`, `Jordan at para 12` is a
    /// [`Form::Reference`].
    Short,
    /// `Jordan, supra note 4`, `Jordan, above n 4`, `Jordan (n 4)`.
    Supra,
    /// `Ibid`, `Id.`, `Ibid at para 5`.
    Ibid,
    /// A bare case-name reference to an earlier full citation: `Jordan at para 12`.
    Reference,
    /// A section or paragraph reference with no identifiable authority (`§ 1983`),
    /// kept so an `Id.` never attaches to the wrong citation.
    Unknown,
}

/// What kind of authority a citation identifies.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub enum Authority {
    Case,
    Statute,
    Regulation,
    Constitution,
    CourtRule,
    Treaty,
    Bill,
    Debate,
    ParliamentaryPaper,
    GovernmentDocument,
    Journal,
    Book,
    BookChapter,
    Webpage,
    /// The grammar found a citation but could not tell what it cites.
    Unknown,
}

impl Authority {
    /// Legislation of any kind: statutes, regulations, constitutions, rules,
    /// treaties and bills.
    pub fn is_legislation(self) -> bool {
        matches!(
            self,
            Self::Statute
                | Self::Regulation
                | Self::Constitution
                | Self::CourtRule
                | Self::Treaty
                | Self::Bill
        )
    }
}

/// The surface shape of a case citation or legislative citation.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub enum Format {
    /// `2016 SCC 27`, `[2019] UKSC 5`, `2020 Comp Trib 6`.
    Neutral,
    /// `[2016] 1 SCR 631`, `(1992) 175 CLR 1`, `410 U.S. 113`.
    Reporter,
    /// `2004 CanLII 12345 (ON CA)`.
    CanLii,
    /// Commercial database identifiers: `2019 CarswellOnt 123`, `[2019] OJ No 45`,
    /// `2019 WL 123456`.
    Database,
    /// Court file or docket numbers.
    Docket,
    /// Revised or annual statute volumes: `RSC 1985, c C-46`, `SO 2006, c 21`.
    StatuteVolume,
    /// Regulation series: `SOR/2002-227`, `O Reg 191/11`, `CRC, c 870`.
    RegulationSeries,
    /// US code-style citations: `42 U.S.C. § 1983`.
    Code,
    /// A publication block: journal volume/page, book imprint, paper number.
    Publication,
    Url,
}

/// A range of the source text.
#[derive(Clone, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
#[cfg_attr(feature = "binding-types", ts(rename = "CitationSpan"))]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

/// What a pinpoint locates.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub enum PinpointKind {
    Paragraph,
    Page,
    Section,
    Subsection,
    Rule,
    Article,
    Schedule,
    Footnote,
    Clause,
}

/// One located pinpoint. A range such as `paras 62-64` is one pinpoint with
/// `first = 62` and `last = 64`; a list such as `paras 20, 23 and 25` is three.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct Pinpoint {
    pub kind: PinpointKind,
    pub span: Span,
    /// The first locator of the range, normalized (`7(2)`, `12`, `xii`).
    pub first: String,
    /// The last locator of a range; `None` for a single locator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<String>,
}

/// What a trailing parenthetical carries.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub enum ParentheticalKind {
    /// `(ON CA)`, `(HL)`, `(2d Cir. 1999)`: court and/or jurisdiction, possibly with a date.
    Court,
    /// `(1998)`: a date only.
    Date,
    /// `(holding that ...)`, `(Abella J, dissenting)`.
    Explanatory,
    /// `(QL)`, `(WL Can)`, `(CanLII)`: the database the citation comes from.
    Source,
    /// `(Transcript of hearing at 14)`, `(Factum of the Appellant at para 3)`: a
    /// document of the proceeding's record, cited in place of its decision.
    Record,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct Parenthetical {
    pub kind: ParentheticalKind,
    pub span: Span,
    /// The text inside the parentheses.
    pub content: String,
}

/// A subsequent- or prior-history relation: `aff'd`, `rev'd`, `leave to appeal
/// to SCC refused`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct History {
    /// Normalized relation: `affirmed`, `reversed`, `leave_refused`,
    /// `leave_granted`, `varied`, `overruled`, `appeal_dismissed`, ...
    pub relation: String,
    pub span: Span,
    /// Index of the citation the relation points to, when it was extracted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<usize>,
}

/// Which way a note cross-reference points.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub enum NoteDirection {
    /// `supra note 4`, `above n 4`, `(n 4)`, `op. cit. note 4`, `note 4 ci-dessus`.
    Back,
    /// `infra note 12`, `below n 12`, `note 12 ci-dessous`.
    Forward,
    /// `see footnote 7`, `see also note 7`.
    Unspecified,
}

/// A reference to another footnote by number (see legal-citations' `find::note_references`).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct NoteReference {
    pub span: Span,
    pub note: u32,
    pub direction: NoteDirection,
}

/// A court resolved against the registry.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct CourtRef {
    /// Registry id, e.g. `scc`, `onca`, `ewca-civ`, `ca9`.
    pub id: String,
    /// The surface text the court was read from.
    pub text: String,
}

/// A registry interpretation of an abbreviation shared by several authorities.
/// Alternatives remain visible even when context or a priority selects one.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct Interpretation {
    pub kind: String,
    pub id: String,
    pub canonical: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jurisdiction: Option<String>,
    pub selected: bool,
    pub reason: String,
}

/// Parsed components. Every field is optional; which fields are filled depends
/// on [`Authority`] and [`Format`].
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct Fields {
    /// Pinned source name metadata, kept separately from the document's styled extent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_case_name: Option<SourceCaseName>,
    /// Named fields from the source extractor, including unmatched optional groups.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub source_groups: std::collections::BTreeMap<String, Option<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exact_editions: Vec<SourceEdition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variation_editions: Vec<SourceEdition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_edition: Option<SourceEdition>,
    /// Additional citation text before a shared court/date parenthetical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<String>,
    /// Court surface captured with post-citation metadata, before registry resolution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub court_text: Option<String>,
    /// The written pinpoint phrase, including its locator label. Individual
    /// `Pinpoint` spans retain their value-only offsets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin_cite: Option<Span>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin_cite_kind: Option<PinpointKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explicit_short_span: Option<Span>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_reference: Option<InlineReference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<String>,
    /// Numeric year accepted by Eyecite (1600 through the current year plus one).
    /// The original year text remains in `year`, including dates outside that range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year_number: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub month: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<String>,
    /// The reporter, journal or series abbreviation as written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reporter: Option<String>,
    /// The registry's canonical abbreviation for [`Fields::reporter`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reporter_canonical: Option<String>,
    /// Stable registry reporter id, distinct from its possibly shared abbreviation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reporter_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    /// Neutral-citation or database decision number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    /// Neutral court identifier or statute/regulation series as written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chapter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regnal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regulation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bill: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docket: Option<String>,
    /// The note a `supra`/`above n` reference points to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<u32>,
    /// The title of an untitled legislation citation in a note, as the sentence the note hangs
    /// from writes it right before the note's marker ("… enacted the Good Samaritan Drug
    /// Overdose Act.¹" for "¹ SC 2017, c 4.").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_title: Option<Span>,
    /// A decision cited in a note without a style of cause, and not named by the text right before
    /// the note's marker: the one style of cause the sentence the note hangs from gives ("In R v Le,
    /// the Court held …¹"). The text may be speaking of another case; it is evidence of the case the
    /// author means, not the decision's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_mention: Option<Span>,
    /// The instrument's own name where the citation writes only where it is enacted: the
    /// Charter for "Part I of the Constitution Act, 1982, being Schedule B to the Canada Act 1982
    /// (UK), 1982, c 11".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument_title: Option<String>,
}

/// Original inline-reference token, before the broader source-resolution extent.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct InlineReference {
    pub span: Span,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<usize>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct SourceCaseName {
    #[serde(skip)]
    pub reference_form: Option<Form>,
    pub full_span_start: usize,
    pub full_span_end: Option<usize>,
    // Discovery moves these parser-local values into Citation.parties.
    #[serde(skip)]
    pub plaintiff: Option<String>,
    #[serde(skip)]
    pub defendant: Option<String>,
    #[serde(skip)]
    pub volume: Option<String>,
    pub antecedent_guess: Option<String>,
    pub year: Option<String>,
    pub pre_citation: Option<Span>,
    pub pin_cite: Option<Span>,
    pub reference_span: Option<Span>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_span: Option<Span>,
    pub pin_cite_span_end: Option<usize>,
    pub parenthetical: Option<String>,
}

/// Original reporters-db identity and dates; separate from registry corrections.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct SourceEdition {
    pub short_name: String,
    pub reporter: SourceReporter,
    pub start: Option<String>,
    pub end: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct SourceReporter {
    pub short_name: String,
    pub name: String,
    pub cite_type: String,
    pub source: String,
}

/// Parsed party names; a source may identify only one side.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct Parties {
    pub plaintiff: Option<String>,
    pub defendant: Option<String>,
}

/// One citation found in a text.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct Citation {
    /// Position in the returned list; other citations refer to it by this index.
    pub index: usize,
    pub form: Form,
    pub authority: Authority,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<Format>,
    /// The citation core: `2016 SCC 27`, `RSC 1985, c C-46`, `Ibid`.
    pub span: Span,
    /// An introductory signal in front of the citation (`See`, `See also`,
    /// `Cf`, `But see`, `Voir`), normalized to lowercase without punctuation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<Span>,
    /// Style, core, pinpoints, parentheticals and a bracketed short form.
    pub full_span: Span,
    /// The style of cause, statute title or author/title in front of the core.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<Span>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parties: Option<Parties>,
    pub fields: Fields,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub court: Option<CourtRef>,
    /// Registry jurisdiction id: `ca`, `ca-on`, `uk`, `uk-ew`, `au-nsw`, `us`, `us-ca`, ...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jurisdiction: Option<String>,
    /// `en` or `fr` when the citation form is language-specific.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinpoints: Vec<Pinpoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parentheticals: Vec<Parenthetical>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<History>,
    /// The name later references use: the observed style, or an explicit
    /// bracketed short form (`[Jordan]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explicit_short_name: Option<String>,
    /// Citations to the same decision printed side by side share a group id:
    /// the index of the group's first citation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel_group: Option<usize>,
    /// For a short form, supra, ibid or reference: the full citation it resolves to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub antecedent: Option<usize>,
    /// The versioned identity key of the authority (see `legal_citations::key`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Evidence-backed reporter parallel, without changing the written fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<AliasTarget>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interpretations: Vec<Interpretation>,
    /// Which grammar rules produced this reading, for audit and debugging.
    pub reasons: Vec<String>,
}

impl Citation {
    /// A known abbreviation has competing or contradictory readings and none
    /// was selected. Such a citation must not acquire an identity or route.
    pub fn is_ambiguous(&self) -> bool {
        self.interpretations.iter().any(|reading| {
            !self.interpretations.iter().any(|candidate| candidate.kind == reading.kind && candidate.selected)
        })
    }

    /// The index of the full citation this one ultimately refers to.
    pub fn authority_index(&self) -> usize {
        self.antecedent.unwrap_or(self.index)
    }
}

/// A footnote's byte range and number, so `supra note 4` resolves to the
/// authority first cited in note 4.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct NoteRange {
    pub number: u32,
    pub start: usize,
    pub end: usize,
    /// Numbering sequence the note belongs to. Documents that restart note
    /// numbering (per chapter, per part) repeat numbers across sequences; a
    /// reference prefers a note in its own sequence.
    #[serde(default)]
    pub sequence: u32,
    /// Where the note's marker stands in the text it annotates, when the caller knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<usize>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct AliasTarget {
    pub key: String,
    pub citation: String,
    /// Original evidence-record identifiers in registry/aliases.json.
    /// These are provenance references, never runtime lookup keys.
    pub records: Vec<String>,
}

/// A pinpoint as a draft holds it: a range as parsed ("62-64"), never inferred from the gaps between its locators; a
/// single pinpoint names its locator as the engine reads it ("110ff" locates para 110).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct PinpointValue {
    pub kind: PinpointKind,
    /// The value, or the range "first-last".
    pub text: String,
    pub first: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "binding-types", ts(optional))]
    pub last: Option<String>,
    /// In UTF-16 units.
    pub start: usize,
    pub end: usize,
}

impl PinpointValue {
    /// A parsed pinpoint, written at `start..end`.
    pub fn read(pinpoint: &Pinpoint, start: usize, end: usize) -> Self {
        let last = pinpoint.last.clone().filter(|last| !last.is_empty());
        Self { kind: pinpoint.kind, text: last.as_ref().map_or_else(|| pinpoint.first.clone(), |last| format!("{}-{last}", pinpoint.first)),
            first: pinpoint.first.clone(), last, start, end }
    }
}

/// The engine's calls a crate makes that reads citations without compiling against the engine (structure inference and
/// the readers built on it): legal-citations defines them, and every program and test binary that runs them links it
/// (`use legal_citations as _;`), so an edit to the engine recompiles none of those crates.
pub mod engine {
    use super::Citation;
    use std::ops::Range;

    extern "Rust" {
        fn __legal_citations_extract_unresolved(text: &str) -> Vec<Citation>;
        fn __legal_citations_find_occurrences(text: &str) -> Vec<Citation>;
        fn __legal_citations_find_references(text: &str) -> Vec<Citation>;
        fn __legal_citations_canadian_report_start(text: &str) -> Option<u32>;
        fn __legal_citations_is_counter_noun(word: &str) -> bool;
        fn __legal_citations_layout_has_citation_cue(text: &str) -> bool;
        fn __legal_citations_layout_is_citation_continuation(text: &str) -> bool;
        fn __legal_citations_layout_protected_spans(text: &str) -> Vec<Range<usize>>;
        fn __legal_citations_layout_has_citation_signal(text: &str) -> bool;
        fn __legal_citations_is_citation_shaped_tail(text: &str) -> bool;
    }

    // SAFETY (each call below): legal-citations defines each symbol once, with this signature (its src/linked.rs); a
    // program without it fails to link.

    /// A text's citations, unresolved, parallel citations not grouped (`legal_citations::extract`).
    pub fn extract_unresolved(text: &str) -> Vec<Citation> { unsafe { __legal_citations_extract_unresolved(text) } }
    /// Where a text's citations stand, by the engine's default options (`legal_citations::find::find_occurrences`).
    pub fn find_occurrences(text: &str) -> Vec<Citation> { unsafe { __legal_citations_find_occurrences(text) } }
    /// A text's ibids and supras (`legal_citations::find::find_references`).
    pub fn find_references(text: &str) -> Vec<Citation> { unsafe { __legal_citations_find_references(text) } }

    /// The lexical cues of citations (`legal_citations::cues`).
    pub mod cues {
        use super::*;
        pub fn canadian_report_start(text: &str) -> Option<u32> { unsafe { __legal_citations_canadian_report_start(text) } }
        pub fn is_counter_noun(word: &str) -> bool { unsafe { __legal_citations_is_counter_noun(word) } }
        pub fn layout_has_citation_cue(text: &str) -> bool { unsafe { __legal_citations_layout_has_citation_cue(text) } }
        pub fn layout_is_citation_continuation(text: &str) -> bool { unsafe { __legal_citations_layout_is_citation_continuation(text) } }
        pub fn layout_protected_spans(text: &str) -> Vec<Range<usize>> { unsafe { __legal_citations_layout_protected_spans(text) } }
        pub fn layout_has_citation_signal(text: &str) -> bool { unsafe { __legal_citations_layout_has_citation_signal(text) } }
        pub fn is_citation_shaped_tail(text: &str) -> bool { unsafe { __legal_citations_is_citation_shaped_tail(text) } }
    }
}
