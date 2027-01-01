//! Typed citation model and link-time engine hooks (`engine`).
//! Re-exported from `common-law-cite` as `common_law_cite::model`.
//! Offsets are byte offsets into the input text.

use serde::{Deserialize, Serialize};

macro_rules! model_enum {
    ($($(#[$meta:meta])* pub enum $name:ident { $($body:tt)* })*) => {$(
        #[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
        #[serde(rename_all = "snake_case")]
        #[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
        $(#[$meta])*
        pub enum $name { $($body)* }
    )*};
}

macro_rules! model_struct {
    ($($(#[$meta:meta])* pub struct $name:ident { $($body:tt)* })*) => {$(
        #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
        #[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
        $(#[$meta])*
        pub struct $name { $($body)* }
    )*};
}

model_enum! {
    #[derive(Default)]
    pub enum Form {
        #[default]
        Full, Short, Supra, Ibid, Reference, Unknown,
    }

    /// What kind of authority a citation identifies.
    #[derive(Default)]
    pub enum Authority {
        Case, Statute, Regulation, Constitution, CourtRule, Treaty, Bill, Debate,
        ParliamentaryPaper, GovernmentDocument, Journal, Book, BookChapter, Webpage,
        /// The grammar found a citation but could not tell what it cites.
        #[default]
        Unknown,
    }

    /// Surface shape of a case or legislative citation.
    pub enum Format {
        Neutral, Reporter, CanLii, Database, Docket,
        StatuteVolume, RegulationSeries, Code, Publication, Url,
    }

    /// What a pinpoint locates.
    pub enum PinpointKind {
        Paragraph, Page, Section, Subsection, Rule, Article, Schedule, Footnote,
        Clause, Part, Chapter, Division, Order, Regulation, Recital, Item, Preamble,
    }

    pub enum ParentheticalKind { Court, Date, Explanatory, Source, Record }

    pub enum NoteDirection { Back, Forward, Unspecified }

    /// Normalized introductory or treatment signal carried on a citation mention (fits in 5 bits).
    #[repr(u8)]
    #[derive(Default, Ord, PartialOrd)]
    pub enum SignalKind {
        #[default]
        None = 0,
        See = 1,
        SeeAlso = 2,
        SeeGenerally = 3,
        Cf = 4,
        Compare = 5,
        Accord = 6,
        Contra = 7,
        ButSee = 8,
        ButCf = 9,
        Eg = 10,
        SeeEg = 11,
        Cite = 12,
        Distinguishing = 13,
        Following = 14,
        NotFollowing = 15,
        Overruling = 16,
        Affirming = 17,
        Reversing = 18,
        Quoting = 19,
        Citing = 20,
        Other = 21,
    }
}

impl SignalKind {
    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        match raw {
            0 => Self::None,
            1 => Self::See,
            2 => Self::SeeAlso,
            3 => Self::SeeGenerally,
            4 => Self::Cf,
            5 => Self::Compare,
            6 => Self::Accord,
            7 => Self::Contra,
            8 => Self::ButSee,
            9 => Self::ButCf,
            10 => Self::Eg,
            11 => Self::SeeEg,
            12 => Self::Cite,
            13 => Self::Distinguishing,
            14 => Self::Following,
            15 => Self::NotFollowing,
            16 => Self::Overruling,
            17 => Self::Affirming,
            18 => Self::Reversing,
            19 => Self::Quoting,
            20 => Self::Citing,
            _ => Self::Other,
        }
    }

    /// Classify a surface introductory or treatment signal string (zero heap allocation).
    pub fn parse_surface(raw: &str) -> Self {
        let trimmed = raw.trim().trim_end_matches([':', ',', '.']).trim();
        if trimmed.is_empty() { return Self::None; }
        let mut buf = [0u8; 32];
        let mut n = 0usize;
        let mut prev_sp = false;
        for &b in trimmed.as_bytes() {
            if b.is_ascii_alphabetic() {
                if n < buf.len() { buf[n] = b.to_ascii_lowercase(); n += 1; }
                prev_sp = false;
            } else if (b.is_ascii_whitespace() || b == b',' || b == b'.') && !prev_sp && n > 0 {
                if n < buf.len() { buf[n] = b' '; n += 1; }
                prev_sp = true;
            }
        }
        while n > 0 && buf[n - 1] == b' ' { n -= 1; }
        match &buf[..n] {
            b"see" | b"voir" | b"v" => Self::See,
            b"see also" | b"voir aussi" | b"voir egalement" => Self::SeeAlso,
            b"see generally" | b"voir en general" => Self::SeeGenerally,
            b"cf" | b"c f" | b"confer" => Self::Cf,
            b"compare" | b"comp" | b"comparer" => Self::Compare,
            b"accord" => Self::Accord,
            b"contra" => Self::Contra,
            b"but see" | b"mais voir" => Self::ButSee,
            b"but cf" => Self::ButCf,
            b"e g" | b"eg" | b"par exemple" => Self::Eg,
            b"see e g" | b"see eg" => Self::SeeEg,
            b"cite" => Self::Cite,
            b"distinguishing" | b"distinguished" | b"dist" => Self::Distinguishing,
            b"following" | b"followed" | b"folld" | b"applying" | b"applied" => Self::Following,
            b"not following" | b"not followed" | b"refusing to follow" | b"declining to follow" => Self::NotFollowing,
            b"overruling" | b"overruled" => Self::Overruling,
            b"affirming" | b"affirmed" | b"affd" | b"aff d" => Self::Affirming,
            b"reversing" | b"reversed" | b"revd" | b"rev d" => Self::Reversing,
            b"quoting" | b"quoted" | b"quoted in" => Self::Quoting,
            b"citing" | b"cited" | b"cited in" => Self::Citing,
            _ => Self::Other,
        }
    }

    /// Single-bit mask for fast signal-set filtering (`1u32 << (self as u8)`).
    #[inline]
    pub const fn bit(self) -> u32 { 1u32 << (self as u8) }
}

model_struct! {
    /// A range of the source text.
    #[derive(Default, Hash)]
    #[cfg_attr(feature = "binding-types", ts(rename = "CitationSpan"))]
    pub struct Span { pub start: usize, pub end: usize, pub text: String }

    pub struct Pinpoint {
        pub kind: PinpointKind,
        pub span: Span,
        pub first: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub last: Option<String>,
    }

    pub struct Parenthetical {
        pub kind: ParentheticalKind,
        pub span: Span,
        /// The text inside the parentheses.
        pub content: String,
    }

    pub struct History {
        pub relation: String,
        pub span: Span,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub target: Option<usize>,
    }

    /// A reference to another footnote by number (see common-law-cite' `find::note_references`).
    pub struct NoteReference { pub span: Span, pub note: u32, pub direction: NoteDirection }

    /// A court resolved against the registry.
    pub struct CourtRef {
        /// Registry id, e.g. `scc`, `onca`, `ewca-civ`, `ca9`.
        pub id: String,
        /// The surface text the court was read from.
        pub text: String,
    }

    /// A registry interpretation of an abbreviation shared by several authorities.
    /// Alternatives remain visible even when context or a priority selects one.
    #[serde(rename_all = "camelCase")]
    pub struct Interpretation {
        pub kind: String,
        pub id: String,
        pub canonical: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub jurisdiction: Option<String>,
        pub selected: bool,
        pub reason: String,
    }

    /// Original inline-reference token, before the broader source-resolution extent.
    pub struct InlineReference {
        pub span: Span,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub note: Option<usize>,
    }

    /// Original reporters-db identity and dates; separate from registry corrections.
    pub struct SourceEdition {
        pub short_name: String,
        pub reporter: SourceReporter,
        pub start: Option<String>,
        pub end: Option<String>,
    }

    pub struct SourceReporter { pub short_name: String, pub name: String, pub cite_type: String, pub source: String }

    /// Parsed party names; a source may identify only one side.
    pub struct Parties { pub plaintiff: Option<String>, pub defendant: Option<String> }

    /// Footnote byte range and number.
    pub struct NoteRange {
        pub number: u32,
        pub start: usize,
        pub end: usize,
        #[serde(default)]
        pub sequence: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub anchor: Option<usize>,
    }

    /// Pinpoint formatted for drafts (UTF-16 offsets).
    #[serde(rename_all = "camelCase")]
    pub struct PinpointValue {
        pub kind: PinpointKind,
        pub text: String,
        pub first: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "binding-types", ts(optional))]
        pub last: Option<String>,
        pub start: usize,
        pub end: usize,
    }
}

impl Authority {
    /// Legislation of any kind: statutes, regulations, constitutions, rules,
    /// treaties and bills.
    pub fn is_legislation(self) -> bool {
        matches!(self, Self::Statute | Self::Regulation | Self::Constitution | Self::CourtRule | Self::Treaty | Self::Bill)
    }
}

impl PinpointKind {
    /// Read the leading locator label, returning its byte length. A value
    /// can immediately follow a label, as in "s.24" or "Art.3".
    pub fn read_label(s: &str) -> Option<(Self, usize)> {
        if s.starts_with(['\u{a7}', '\u{b6}']) {
            let (symbol, rest) = s.split_at(2);
            let len = if rest.starts_with(symbol) { 4 } else { 2 };
            return Self::from_label(symbol).map(|k| (k, len));
        }
        let len = s.bytes().take(16).take_while(|b| b.is_ascii_alphabetic() || *b == b'-').count();
        if len == 0 { return None; }
        let word = &s[..len];
        if word.eq_ignore_ascii_case("sub") && s[len..].starts_with(char::is_whitespace) {
            let rest = s[len..].trim_start();
            let noun = rest.split(|c: char| !c.is_ascii_alphabetic()).next()?;
            let dot = usize::from(rest[noun.len()..].starts_with('.'));
            let kind = match Self::from_label(noun) {
                Some(Self::Section) => Self::Subsection,
                Some(k @ (Self::Clause | Self::Paragraph | Self::Rule | Self::Regulation)) => k,
                _ => return Some((Self::Subsection, len)),
            };
            return Some((kind, s.len() - rest.len() + noun.len() + dot));
        }
        let dot_len = if s[len..].starts_with('.') {
            1
        } else if s[len..].starts_with(" .")
            && s[len + 2..].trim_start_matches([' ', '\t']).starts_with(|c: char| c.is_ascii_digit())
            && Self::parse_label(word, true).is_some()
        {
            2
        } else {
            0
        };
        // A full stop before a new paragraph or a superscript flattened to
        // digits ends a sentence ("regulations.\n(6)", "rule.36"). A
        // genuine abbreviation can wrap or touch its value ("Art.\n3").
        let abbreviation_only = dot_len > 0 && (!s[len + dot_len..].starts_with([' ', '\t'])
                || s[len + dot_len..].trim_start_matches([' ', '\t']).starts_with(['\r', '\n']));
        Self::parse_label(word, abbreviation_only).map(|k| (k, len + dot_len))
            .or_else(|| {
                let (head, tail) = word.split_once('-')?;
                if tail.is_empty() {
                    let next_byte = s[len..].trim_start_matches([' ', '\t']).as_bytes().first().copied();
                    if head.eq_ignore_ascii_case("Part")
                        && next_byte.is_some_and(|b| b.is_ascii_digit() || matches!(b, b'I' | b'V' | b'X' | b'A'..=b'Z'))
                    {
                        return Some((Self::Part, head.len() + 1));
                    }
                    if head.len() >= 3 && next_byte.is_some_and(|b| b.is_ascii_digit()) {
                        let k = Self::parse_label(head, false)?;
                        if matches!(k, Self::Paragraph | Self::Section | Self::Article | Self::Rule | Self::Clause | Self::Division) {
                            return Some((k, head.len() + 1));
                        }
                    }
                    return None;
                }
                let next_ok = (1..=4).contains(&tail.len())
                    && tail.bytes().all(|b| matches!(b, b'I' | b'V' | b'X') || b.is_ascii_uppercase());
                (head.eq_ignore_ascii_case("Part") && next_ok).then_some((Self::Part, head.len() + 1))
            })
    }

    /// The kind explicitly written before a locator value. No defaults for
    /// unlabelled numbers. Keep the original spelling and offsets in the span.
    pub fn from_label(label: &str) -> Option<Self> { Self::parse_label(label.strip_suffix('.').unwrap_or(label), false) }

    fn parse_label(label: &str, abbreviation_only: bool) -> Option<Self> {
        let mut buf = [0; 15];
        let word = buf.get_mut(..label.len())?;
        word.copy_from_slice(label.as_bytes());
        word.make_ascii_lowercase();
        Some(match &*word {
            b"para" | b"paras" | b"par" | b"pars" | b"subpara" | b"subparas" | b"sub-para" | b"sub-paras"
            | b"\xc2\xb6" | b"\xc2\xb6\xc2\xb6" => Self::Paragraph,
            b"p" | b"pp" => Self::Page,
            b"s" | b"ss" | b"sec" | b"secs" | b"\xc2\xa7" | b"\xc2\xa7\xc2\xa7" => Self::Section,
            b"sub" | b"subs" | b"subsec" | b"subsecs" | b"sub-s" | b"sub-ss" | b"sub-sec" | b"sub-secs" => Self::Subsection,
            b"art" | b"arts" | b"subart" | b"subarts" | b"sub-art" | b"sub-arts" | b"amend" | b"amends" => Self::Article,
            b"r" | b"rr" => Self::Rule,
            b"n" | b"nn" | b"fn" | b"fns" => Self::Footnote,
            b"cl" | b"cls" | b"sub-cl" | b"sub-cls" => Self::Clause,
            b"sch" | b"schs" | b"sched" | b"scheds" => Self::Schedule,
            b"pt" | b"pts" => Self::Part,
            b"ch" | b"chs" => Self::Chapter,
            b"div" | b"divs" => Self::Division,
            b"o" | b"ord" => Self::Order,
            b"reg" | b"regs" | b"subreg" | b"subregs" | b"sub-reg" | b"sub-regs" => Self::Regulation,
            _ if abbreviation_only => return None,
            b"paragraph" | b"paragraphs" | b"subparagraph" | b"subparagraphs" | b"sub-paragraph" | b"sub-paragraphs" => Self::Paragraph,
            b"page" | b"pages" => Self::Page,
            b"section" | b"sections" => Self::Section,
            b"subsection" | b"subsections" | b"sub-section" | b"sub-sections" => Self::Subsection,
            b"article" | b"articles" | b"subarticle" | b"subarticles" | b"sub-article" | b"sub-articles" => Self::Article,
            b"rule" | b"rules" | b"subrule" | b"subrules" | b"sub-rule" | b"sub-rules"
            | b"by-law" | b"by-laws" | b"bylaw" | b"bylaws" => Self::Rule,
            b"note" | b"notes" | b"footnote" | b"footnotes" => Self::Footnote,
            b"clause" | b"clauses" | b"subclause" | b"subclauses" | b"sub-clause" | b"sub-clauses" => Self::Clause,
            b"schedule" | b"schedules" | b"annex" | b"annexe" | b"annexes" | b"appendix" | b"appendices" => Self::Schedule,
            b"part" | b"parts" => Self::Part,
            b"chapter" | b"chapters" | b"title" | b"titles" => Self::Chapter,
            b"division" | b"divisions" => Self::Division,
            b"order" | b"orders" => Self::Order,
            b"regulation" | b"regulations" | b"subregulation" | b"subregulations" | b"sub-regulation" | b"sub-regulations" => Self::Regulation,
            b"recital" | b"recitals" => Self::Recital,
            b"item" | b"items" => Self::Item,
            _ => return None,
        })
    }
}

macro_rules! opt_fields {
    ($(#[$meta:meta])* pub struct $name:ident {
        $($(#[$fmeta:meta])* pub $field:ident: $ty:ty,)*
    }) => {
        $(#[$meta])*
        #[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
        #[serde(rename_all = "camelCase")]
        #[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
        pub struct $name {
            /// Named fields from the source extractor, including unmatched optional groups.
            #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
            pub source_groups: std::collections::BTreeMap<String, Option<String>>,
            #[serde(default, skip_serializing_if = "Vec::is_empty")]
            pub exact_editions: Vec<SourceEdition>,
            #[serde(default, skip_serializing_if = "Vec::is_empty")]
            pub variation_editions: Vec<SourceEdition>,
            $($(#[$fmeta])* #[serde(default, skip_serializing_if = "Option::is_none")] pub $field: Option<$ty>,)*
        }
    };
}

opt_fields! {
/// Parsed citation components populated according to [`Authority`] and [`Format`].
pub struct Fields {
    pub source_edition: SourceEdition,
    pub extra: String,
    pub court_text: String,
    pub pin_cite_kind: PinpointKind,
    pub inline_reference: InlineReference,
    pub year: String,
    /// Numeric year in `1600..=current_year+1`; raw text stays in `year`.
    pub year_number: i32,
    pub month: String,
    pub day: String,
    pub volume: String,
    pub reporter: String,
    pub reporter_canonical: String,
    pub reporter_id: String,
    pub page: String,
    pub number: String,
    pub series: String,
    pub chapter: String,
    pub schedule: String,
    pub section: String,
    pub regnal: String,
    pub regulation: String,
    pub edition: String,
    pub place: String,
    pub publisher: String,
    pub bill: String,
    pub session: String,
    pub body: String,
    pub url: String,
    pub docket: String,
    pub note: u32,
    /// Title before a note's body marker for an untitled note legislation citation.
    pub anchor_title: Span,
    /// Unique style of cause from the sentence carrying an untitled note case citation.
    pub anchor_mention: Span,
    /// Full name for a conventional abbreviation or enacting statute (e.g. Charter).
    pub instrument_title: String,
}
}

/// One citation found in a text.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct Citation {
    pub index: usize,
    pub form: Form,
    pub authority: Authority,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<Format>,
    /// Complete written extent of this citation mention in the source text
    /// (encloses `name`, `cite`, `pin`, `short_def`, and all `pinpoints`).
    pub extent: Span,
    /// Introductory or treatment signal preceding the mention (`See`, `Cf.`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<Span>,
    /// Authority name, style of cause, statute title, or author/title written on this mention.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<Span>,
    /// Locator, reporter/neutral/statute identifier, imprint, URL, or inline reference token
    /// (`2016 SCC 27`, `34 of 2005`, `Ibid`). `None` for name-only and pin-only mentions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cite: Option<Span>,
    /// Written pinpoint phrase including its locator label (`at para 5`, `s. 47(2)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<Span>,
    /// Written short-form definition (`("NCA")`, `(the "2001 Act")`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_def: Option<Span>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parties: Option<Parties>,
    pub fields: Fields,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub court: Option<CourtRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jurisdiction: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinpoints: Vec<Pinpoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parentheticals: Vec<Parenthetical>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<History>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explicit_short_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel_group: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub antecedent: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<AliasTarget>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interpretations: Vec<Interpretation>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub relaxed: bool,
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

    /// Primary identifying span of this citation: `cite` if present, else `name`, else `pin`, else `extent`.
    pub fn core(&self) -> &Span {
        self.cite.as_ref().or(self.name.as_ref()).or(self.pin.as_ref()).unwrap_or(&self.extent)
    }

    /// The index of the full citation this one ultimately refers to.
    pub fn authority_index(&self) -> usize { self.antecedent.unwrap_or(self.index) }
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

impl PinpointValue {
    /// A parsed pinpoint, written at `start..end`.
    pub fn read(pinpoint: &Pinpoint, start: usize, end: usize) -> Self {
        let last = pinpoint.last.clone().filter(|last| !last.is_empty());
        Self { kind: pinpoint.kind, text: last.as_ref().map_or_else(|| pinpoint.first.clone(), |last| format!("{}-{last}", pinpoint.first)),
            first: pinpoint.first.clone(), last, start, end }
    }
}

/// Link-time calls implemented by `common-law-cite/src/linked.rs`.
pub mod engine {
    use super::Citation;
    use std::ops::Range;

    extern "Rust" {
        fn __common_law_cite_extract_unresolved(text: &str) -> Vec<Citation>;
        fn __common_law_cite_find_occurrence_spans(text: &str) -> Vec<(Range<usize>, Range<usize>)>;
        fn __common_law_cite_find_references(text: &str) -> Vec<Citation>;
        fn __common_law_cite_canadian_report_start(text: &str) -> Option<u32>;
        fn __common_law_cite_is_counter_noun(word: &str) -> bool;
        fn __common_law_cite_layout_has_citation_cue(text: &str) -> bool;
        fn __common_law_cite_layout_is_citation_continuation(text: &str) -> bool;
        fn __common_law_cite_layout_protected_spans(text: &str) -> Vec<Range<usize>>;
        fn __common_law_cite_layout_has_citation_signal(text: &str) -> bool;
        fn __common_law_cite_is_citation_shaped_tail(text: &str) -> bool;
    }

    // SAFETY (each call below): common-law-cite defines each symbol once, with this signature (its src/linked.rs); a
    // program without it fails to link.
    macro_rules! engine_call {
        ($($(#[$m:meta])* pub fn $name:ident($($arg:ident: $ty:ty),*) -> $ret:ty => $sym:ident;)*) => {
            $($(#[$m])* pub fn $name($($arg: $ty),*) -> $ret { unsafe { $sym($($arg),*) } })*
        };
    }
    engine_call! {
        /// A text's citations, unresolved, parallel citations not grouped (`common_law_cite::extract`).
        pub fn extract_unresolved(text: &str) -> Vec<Citation> => __common_law_cite_extract_unresolved;
        /// `(full_span, core_span)` byte ranges of a text's citations.
        pub fn find_occurrence_spans(text: &str) -> Vec<(Range<usize>, Range<usize>)> => __common_law_cite_find_occurrence_spans;
        /// A text's ibids and supras (`common_law_cite::find::find_references`).
        pub fn find_references(text: &str) -> Vec<Citation> => __common_law_cite_find_references;
    }

    /// The lexical cues of citations (`common_law_cite::cues`).
    pub mod cues {
        use super::*;
        engine_call! {
            pub fn canadian_report_start(text: &str) -> Option<u32> => __common_law_cite_canadian_report_start;
            pub fn is_counter_noun(word: &str) -> bool => __common_law_cite_is_counter_noun;
            pub fn layout_has_citation_cue(text: &str) -> bool => __common_law_cite_layout_has_citation_cue;
            pub fn layout_is_citation_continuation(text: &str) -> bool => __common_law_cite_layout_is_citation_continuation;
            pub fn layout_protected_spans(text: &str) -> Vec<Range<usize>> => __common_law_cite_layout_protected_spans;
            pub fn layout_has_citation_signal(text: &str) -> bool => __common_law_cite_layout_has_citation_signal;
            pub fn is_citation_shaped_tail(text: &str) -> bool => __common_law_cite_is_citation_shaped_tail;
        }
    }
}
