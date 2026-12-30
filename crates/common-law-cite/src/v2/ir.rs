//! Compact, zero-allocation typed internal IR for the v2 engine.
//!
//! All spans are `ByteSpan { start: u32, end: u32 }` indexing directly into the source `&str`.
//! Public `common_law_cite_model::Citation` DTOs are allocated only once at the boundary (`project.rs`).

use crate::model::{Authority, NoteDirection, ParentheticalKind, PinpointKind};
use std::ops::Range;

/// Compact 8-byte UTF-8 byte range into the source document.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct ByteSpan { pub start: u32, pub end: u32 }

impl ByteSpan {
    #[inline] pub const fn new(start: usize, end: usize) -> Self { Self { start: start as u32, end: end as u32 } }
    #[inline] pub const fn len(self) -> usize { (self.end - self.start) as usize }
    #[inline] pub const fn is_empty(self) -> bool { self.start == self.end }
    #[inline] pub const fn range(self) -> Range<usize> { self.start as usize..self.end as usize }
    #[inline] pub fn slice(self, text: &str) -> &str { &text[self.start as usize..self.end as usize] }
    #[inline] pub const fn overlaps(self, other: Self) -> bool { self.start < other.end && other.start < self.end }
    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self {
            start: if self.start < other.start { self.start } else { other.start },
            end: if self.end > other.end { self.end } else { other.end },
        }
    }
}

/// Stable 4-byte citation index within a single document extraction.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct CiteId(pub u32);

/// Structured case citation parsed once at discovery time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaseCite {
    Neutral { year: ByteSpan, court: ByteSpan, division: Option<ByteSpan>, number: ByteSpan, bracketed: bool },
    Reporter { year: Option<ByteSpan>, volume: Option<ByteSpan>, reporter: ByteSpan, division: Option<ByteSpan>, page: ByteSpan, bracketed: bool },
    CanLii { year: ByteSpan, number: ByteSpan },
    Database { service: ByteSpan, year: Option<ByteSpan>, court: Option<ByteSpan>, number: ByteSpan, bracketed: bool },
    Docket { docket: ByteSpan, year: Option<ByteSpan>, month: Option<ByteSpan>, day: Option<ByteSpan>, court: Option<ByteSpan> },
    Unreported { court: Option<ByteSpan>, year: Option<ByteSpan>, month: Option<ByteSpan>, day: Option<ByteSpan> },
}

/// Structured legislative citation parsed once at discovery time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LegCite {
    Titled { year: Option<ByteSpan>, jur_paren: Option<ByteSpan>, authority: Authority },
    Numbered { number: ByteSpan, year: Option<ByteSpan>, authority: Authority },
    ChapterSeries { series: ByteSpan, year: Option<ByteSpan>, chapter: Option<ByteSpan>, schedule: Option<ByteSpan>, authority: Authority },
    Code { volume: Option<ByteSpan>, series: ByteSpan, section: ByteSpan, authority: Authority },
    Cap { chapter: ByteSpan, year: Option<ByteSpan>, authority: Authority },
    Subsidiary { series: ByteSpan, number: ByteSpan, year: Option<ByteSpan>, authority: Authority },
    Regnal { regnal: ByteSpan, chapter: Option<ByteSpan> },
    Eu { series: ByteSpan, number: ByteSpan, authority: Authority },
    Treaty { series: Option<ByteSpan>, volume: Option<ByteSpan>, number: Option<ByteSpan>, year: Option<ByteSpan> },
    Constitution { year: Option<ByteSpan> },
    Bill { bill: ByteSpan, session: Option<ByteSpan>, year: Option<ByteSpan> },
}

/// Structured secondary/web citation parsed once at discovery time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SecCite {
    Journal { volume: Option<ByteSpan>, year: Option<ByteSpan>, journal: ByteSpan, issue: Option<ByteSpan>, page: Option<ByteSpan>, bracketed: bool },
    Book { edition: Option<ByteSpan>, place: Option<ByteSpan>, publisher: Option<ByteSpan>, year: Option<ByteSpan>, page: Option<ByteSpan>, chapter: bool },
    Report { body: Option<ByteSpan>, number: Option<ByteSpan>, year: Option<ByteSpan>, authority: Authority },
    Url { url: ByteSpan, bare: bool },
}

/// Structured non-full reference parsed once at discovery time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefCite {
    Ibid,
    Supra { note: Option<u32>, direction: NoteDirection },
    ShortReporter { volume: Option<ByteSpan>, reporter: ByteSpan, page: ByteSpan },
    PreOfNamed { authority: Authority },
    BareProvision,
    BareAct,
    CaseName,
    DefinedInstrument { authority: Authority },
    BareLocator,
}

/// Exhaustive internal citation kind — replaces stringly-typed `reasons` dispatch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CiteKind { Case(CaseCite), Leg(LegCite), Sec(SecCite), Ref(RefCite) }

impl CiteKind {
    #[inline]
    pub fn authority(self) -> Authority {
        match self {
            Self::Case(_) => Authority::Case,
            Self::Leg(l) => match l {
                LegCite::Titled { authority, .. } | LegCite::Numbered { authority, .. }
                | LegCite::ChapterSeries { authority, .. } | LegCite::Code { authority, .. }
                | LegCite::Cap { authority, .. } | LegCite::Subsidiary { authority, .. }
                | LegCite::Eu { authority, .. } => authority,
                LegCite::Regnal { .. } => Authority::Statute,
                LegCite::Treaty { .. } => Authority::Treaty,
                LegCite::Constitution { .. } => Authority::Constitution,
                LegCite::Bill { .. } => Authority::Bill,
            },
            Self::Sec(s) => match s {
                SecCite::Journal { .. } => Authority::Journal,
                SecCite::Book { chapter: true, .. } => Authority::BookChapter,
                SecCite::Book { chapter: false, .. } => Authority::Book,
                SecCite::Report { authority, .. } => authority,
                SecCite::Url { .. } => Authority::Webpage,
            },
            Self::Ref(r) => match r {
                RefCite::ShortReporter { .. } | RefCite::CaseName => Authority::Case,
                RefCite::PreOfNamed { authority } | RefCite::DefinedInstrument { authority } => authority,
                RefCite::BareProvision | RefCite::BareAct => Authority::Statute,
                RefCite::Ibid | RefCite::Supra { .. } | RefCite::BareLocator => Authority::Unknown,
            },
        }
    }

    /// Explicit precedence rank used during overlap reconciliation (higher wins on equal/overlapping span).
    #[inline]
    pub fn precedence(self) -> u8 {
        match self {
            Self::Case(CaseCite::Neutral { .. } | CaseCite::CanLii { .. }) => 90,
            Self::Leg(LegCite::Constitution { .. }) => 88,
            Self::Leg(LegCite::Regnal { .. }) => 86,
            Self::Case(CaseCite::Reporter { .. } | CaseCite::Database { .. }) => 85,
            Self::Ref(RefCite::ShortReporter { .. }) => 83,
            Self::Leg(LegCite::Code { .. } | LegCite::ChapterSeries { .. } | LegCite::Eu { .. }) => 80,
            Self::Leg(LegCite::Cap { .. } | LegCite::Subsidiary { .. }) => 75,
            Self::Case(CaseCite::Docket { .. }) => 70,
            Self::Sec(SecCite::Journal { .. } | SecCite::Url { .. }) => 65,
            Self::Leg(LegCite::Numbered { .. } | LegCite::Titled { .. } | LegCite::Treaty { .. } | LegCite::Bill { .. }) => 60,
            Self::Case(CaseCite::Unreported { .. }) => 55,
            Self::Sec(SecCite::Book { .. } | SecCite::Report { .. }) => 50,
            Self::Ref(RefCite::Ibid | RefCite::Supra { .. }) => 45,
            Self::Ref(_) => 30,
        }
    }
}

/// Compact pinpoint attachment (zero heap allocation).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ParsedPin { pub kind: PinpointKind, pub span: ByteSpan, pub first: ByteSpan, pub last: Option<ByteSpan> }

/// Compact parenthetical attachment.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ParsedParen { pub kind: ParentheticalKind, pub span: ByteSpan, pub content: ByteSpan }

/// Compact parsed citation node stored flat in a `Vec<ParsedCite>`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ParsedCite {
    pub span: ByteSpan,
    pub full_span: ByteSpan,
    pub style: Option<ByteSpan>,
    pub signal: Option<ByteSpan>,
    pub kind: CiteKind,
    pub year_num: Option<i32>,
    /// Range into the document-level flat `pinpoints` arena (`start..end`).
    pub pins_start: u32,
    pub pins_len: u16,
    /// Full written pinpoint phrase span (e.g. `"at para 105"`, `"section 6"`).
    pub pin_cite_span: Option<ByteSpan>,
    /// Range into the document-level flat `parens` arena.
    pub parens_start: u32,
    pub parens_len: u16,
    pub explicit_short: Option<ByteSpan>,
    pub url_span: Option<ByteSpan>,
    pub diagnostic_reason: &'static str,
}

impl ParsedCite {
    #[inline]
    pub const fn new(span: ByteSpan, kind: CiteKind, year_num: Option<i32>, diagnostic_reason: &'static str) -> Self {
        Self {
            span, full_span: span, style: None, signal: None, kind, year_num,
            pins_start: 0, pins_len: 0, pin_cite_span: None, parens_start: 0, parens_len: 0,
            explicit_short: None, url_span: None, diagnostic_reason,
        }
    }
}
